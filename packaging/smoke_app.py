"""Extract and smoke-test a native archive using only temporary synthetic data."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
import zlib

# Isolated interpreters omit this script's directory from the import path.
if __name__ == "__main__" and sys.flags.safe_path:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from linux_desktop import desktop_arg
from build_archive import (MACOS_ENTRYPOINT, PackageError, distribution_signature_files, library_candidates, runtime_closure, sha256,
                           verify_macos_signature)


def relative_path(name: str) -> PurePosixPath:
    path = PurePosixPath(name)
    if not name or path.is_absolute() or ".." in path.parts or "\\" in name or ":" in name:
        raise PackageError(f"Unsafe archive pathname: {name!r}")
    return path


def extract_archive(archive: Path, destination: Path) -> Path:
    names = set()
    def extract(name, size, directory, mode, stream):
        path = relative_path(name)
        if path.as_posix() in names or size > 1024**3:
            raise PackageError("Duplicate archive member or unexpectedly large file")
        names.add(path.as_posix()); target = destination.joinpath(*path.parts)
        if directory:
            target.mkdir(parents=True, exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as output: shutil.copyfileobj(stream, output)
            target.chmod(mode & 0o777)
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as source:
            for entry in source.infolist():
                mode = entry.external_attr >> 16
                if stat.S_ISLNK(mode): raise PackageError("Archive symlinks are not supported")
                with source.open(entry) as stream:
                    extract(entry.filename, entry.file_size, entry.is_dir(), mode or 0o644, stream)
    else:
        with tarfile.open(archive, "r:gz") as source:
            for entry in source:
                if not (entry.isfile() or entry.isdir()): raise PackageError("Archive links/devices are not supported")
                extract(entry.name, entry.size, entry.isdir(), entry.mode, source.extractfile(entry) if entry.isfile() else None)
    roots = {relative_path(name).parts[0] for name in names}
    if len(roots) != 1: raise PackageError("Expected one application directory in the archive")
    return destination / roots.pop()


def png_dimensions(path: Path, *, scanlines: bytearray | None = None) -> tuple[int, int]:
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n": raise PackageError("Smoke output is not a PNG")
    offset = 8; dimensions = None; image_data = False
    while offset + 12 <= len(data):
        size = struct.unpack_from(">I", data, offset)[0]; end = offset + 12 + size
        if end > len(data): raise PackageError("Truncated smoke PNG")
        kind = data[offset + 4:offset + 8]; payload = data[offset + 8:end - 4]
        if zlib.crc32(kind + payload) != struct.unpack_from(">I", data, end - 4)[0]:
            raise PackageError("Invalid smoke PNG checksum")
        if kind == b"IHDR" and offset == 8 and size == 13:
            dimensions = struct.unpack_from(">II", payload)
            if scanlines is not None and payload[8:] != bytes((8, 6, 0, 0, 0)):
                raise PackageError("UI review requires a non-interlaced RGBA8 screenshot")
        if kind == b"IDAT":
            image_data = True
            if scanlines is not None:
                scanlines.extend(payload)
        if kind == b"IEND":
            if end == len(data) and dimensions and min(dimensions) > 0 and image_data and size == 0:
                return dimensions
            break
        offset = end
    raise PackageError("Smoke PNG is incomplete")


def review_rows(compressed: bytes | bytearray, size: tuple[int, int]) -> bytes:
    width, height = size
    stride = 1 + 4 * width
    expected = stride * height
    stream = zlib.decompressobj()
    try:
        rows = stream.decompress(compressed, expected + 1)
    except zlib.error as error:
        raise PackageError("Invalid UI review PNG data") from error
    if len(rows) != expected or not stream.eof or stream.unused_data:
        raise PackageError("Incomplete or oversized UI review PNG data")
    if any(kind > 4 for kind in rows[::stride]):
        raise PackageError("Unknown UI review PNG filter")
    return rows


def review_fingerprint(compressed: bytes | bytearray, size: tuple[int, int]) -> bytes:
    """Check the app's filtered RGBA rows, ignoring metadata and compression level."""
    width, _ = size
    stride = 1 + 4 * width
    rows = review_rows(compressed, size)

    # A solid frame has exactly one encoding for each of the five PNG row
    # filters. On the first row the missing Up and upper-left pixels are zero.
    pixel = rows[1:5]
    residual = bytes(c - c // 2 for c in pixel)
    zero = bytes(4 * width)
    sub = pixel + zero[4:]
    raw = pixel * width
    first = (raw, sub, raw, pixel + residual * (width - 1), sub)
    later = (raw, sub, zero, residual + zero[4:], zero)
    solid = True
    for offset in range(0, len(rows), stride):
        kind = rows[offset]
        if solid and rows[offset + 1:offset + stride] != (later if offset else first)[kind]:
            solid = False
    if solid:
        raise PackageError("UI review capture is a single solid color")
    return hashlib.sha256(rows).digest()


# Only the static interior of the synthetic MIDI window. The player clock,
# waveforms and browser dates are outside this mask at both display scales.
MIDI_REGION = (108, 134, 1090, 726)
MIDI_REFERENCES = Path(__file__).with_name("ui-reference")
MIDI_RENDERER = (b"renderer: OpenGL 4.5 (Core Profile) Mesa 23.2.1-1ubuntu3.1~22.04.4"
                 b" | Mesa | llvmpipe (LLVM 15.0.7, 256 bits)")


def midi_reference_runner(env, log):
    """Identify the reviewed renderer. A version change must never disable the PR check."""
    return (env.get("RUNNER_OS") == "Linux" and env.get("RUNNER_ARCH") == "X64"
            and env.get("GITHUB_EVENT_NAME") == "pull_request"
            and env.get("LIBGL_ALWAYS_SOFTWARE") == "1" and MIDI_RENDERER in log.splitlines())


def review_region(compressed, size, region):
    """Undo PNG's five row filters up to the bottom-right corner of an RGBA crop."""
    x0, y0, x1, y1 = region
    width, height = size
    if not (0 <= x0 < x1 <= width and 0 <= y0 < y1 <= height):
        raise PackageError("UI review region outside the screenshot")
    data = review_rows(compressed, size)
    prev = bytearray(4 * x1)
    pixels = bytearray()
    for y in range(y1):
        start = y * (4 * width + 1)
        kind = data[start]
        line = bytearray(data[start + 1:start + 1 + 4 * x1])
        if kind:
            for i, value in enumerate(line):
                left = line[i - 4] if i >= 4 else 0
                up = prev[i]
                if kind == 1:
                    predictor = left
                elif kind == 2:
                    predictor = up
                elif kind == 3:
                    predictor = (left + up) // 2
                else:  # Paeth
                    corner = prev[i - 4] if i >= 4 else 0
                    p = left + up - corner
                    a, b, c = abs(p - left), abs(p - up), abs(p - corner)
                    predictor = left if a <= b and a <= c else up if b <= c else corner
                line[i] = (value + predictor) & 255
        if y >= y0:
            pixels.extend(line[4 * x0:])
        prev = line
    return pixels


def review_png(size, pixels):
    """Encode an unfiltered RGBA8 diagnostic image for the gallery artifact."""
    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))

    width, height = size
    stride = 4 * width
    rows = b"".join(b"\0" + pixels[i:i + stride] for i in range(0, height * stride, stride))
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def compare_midi_template(shot, compressed, size, scale):
    """Leave all three review crops beside the full screenshot on a mismatch."""
    box = tuple(round(v * float(scale)) for v in MIDI_REGION)
    crop_size = (box[2] - box[0], box[3] - box[1])
    reference = MIDI_REFERENCES / f"midi-template-{round(100 * float(scale))}pct.png"
    encoded = bytearray()
    if png_dimensions(reference, scanlines=encoded) != crop_size:
        raise PackageError(f"Wrong MIDI review reference dimensions in {reference.name}")
    expected = review_region(encoded, crop_size, (0, 0, *crop_size))
    actual = review_region(compressed, size, box)
    digest = hashlib.sha256(actual).hexdigest()
    if expected == actual:
        return digest
    diff = bytearray(b"\0\0\0\xff") * (len(expected) // 4)
    changed = 0
    for i in range(0, len(diff), 4):
        if any(abs(expected[j] - actual[j]) > 8 for j in range(i, i + 4)):
            diff[i] = 255
            changed += 1
    if changed >= 4:
        shutil.copyfile(reference, shot.with_suffix(".expected.png"))
        shot.with_suffix(".actual.png").write_bytes(review_png(crop_size, actual))
        shot.with_suffix(".diff.png").write_bytes(review_png(crop_size, diff))
        raise PackageError(f"MIDI Template review differs in {changed} pixels for {shot.name}")
    return digest


def windows_dll_preflight(bundle: Path, names: list[str], environment: dict, output: Path) -> None:
    # DLLs loaded by ctypes remain process-loaded on Windows. Use a child so
    # its exit releases file locks before the temporary bundle is removed.
    check = "import ctypes,os,sys\nwith os.add_dll_directory(sys.argv[1]):\n for path in sys.argv[2:]: ctypes.WinDLL(path)\n"
    with (output / "dll-preflight.log").open("wb") as log:
        result = subprocess.run([sys.executable, "-c", check, str(bundle), *(str(bundle / name) for name in names)],
                                env=environment, stdout=log, stderr=subprocess.STDOUT, timeout=30, check=False)
    if result.returncode: raise PackageError("Bundled DLL loading failed; inspect dll-preflight.log")


def windows_opengl_override(bundle: Path, directory: Path, architecture: str) -> dict:
    """A test driver goes into the verified temporary copy, never the archive."""
    if architecture != "x86_64": raise PackageError("The Windows software-OpenGL test driver requires x86_64")
    candidates = library_candidates([], [directory], "windows")
    selected = {}; system = set()
    # Gallium may also be loaded dynamically, so validate both documented roots.
    for name in ("opengl32.dll", "libgallium_wgl.dll"):
        if name not in candidates: raise PackageError(f"Missing Windows software-OpenGL driver: {name}")
        _, dependencies, required_system, _ = runtime_closure(candidates[name], "windows", "x86_64", candidates)
        selected[name] = candidates[name]; selected.update(dependencies); system.update(required_system)
    # Validate the entire closure/collisions before copying anything. In particular,
    # opengl32 is intentionally selected even though it is normally an OS DLL.
    for name, path in selected.items():
        destination = bundle / name
        if destination.exists() and sha256(destination) != sha256(path):
            raise PackageError(f"Test driver would replace a verified application file: {name}")
    files = []
    for name, path in sorted(selected.items()):
        destination = bundle / name
        if not destination.exists(): shutil.copyfile(path, destination)
        files.append({"name": name, "sha256": sha256(destination), "size": destination.stat().st_size})
    return {"temporary_override": True, "requested_renderer": "Mesa llvmpipe", "files": files, "system_dependencies": sorted(system)}


# The workflow's 2048×1200 Xvfb screen can hold 1280×800 logical pixels at
# 150%, i.e. 1920×1200 framebuffer pixels. Keep its scale local to each capture.
UI_REVIEW_GEOMETRIES = (
    ((1280, 800), "1", (1280, 800)),
    ((1920, 1080), "1", (1920, 1080)),
    ((1280, 800), "1.5", (1920, 1200)),
)
UI_REVIEW_VIEWS = (
    ("export", ""),
    ("performance", "performance"),
    ("preferences", "prefs"),
    ("notice", "about"),
    ("midi-template", "performance"),
    ("midi-template-repeat", "performance"),
)


def capture_ui_review(executable: Path, output: Path, root: Path, env: dict, timeout: int) -> dict:
    shots = {}
    differences = []
    for logical, scale, expected in UI_REVIEW_GEOMETRIES:
        size = f"{logical[0]}x{logical[1]}"
        suffix = "-150pct" if scale == "1.5" else ""
        hashes = {}
        for name, view in UI_REVIEW_VIEWS:
            template = name in ("midi-template", "midi-template-repeat")
            stem = f"{name}-{size}{suffix}"
            shot = output / f"{stem}.png"
            if shot.exists():
                raise PackageError(f"UI review capture {stem} would overwrite an existing PNG")
            profile = root / f"profile-{stem}"
            variables = dict(env, PREPDECK_DATA=str(profile), PREPDECK_SHOT_SIZE=size,
                             PREPDECK_SHOT_VIEW=view, WINIT_X11_SCALE_FACTOR=scale, PREPDECK_MIDI="off")
            if template:
                variables["PREPDECK_SHOT_MIDI"] = "template"
            for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
                variables.pop(key, None)
            with (output / f"{stem}.log").open("wb") as log:
                try:
                    result = subprocess.run([str(executable), "--screenshot", str(shot)], cwd=root,
                                            env=variables, stdout=log, stderr=subprocess.STDOUT,
                                            timeout=timeout, check=False)
                except subprocess.TimeoutExpired as exc:
                    raise PackageError(f"UI review capture {stem} exceeded {timeout} seconds") from exc
            if result.returncode != 0 or not (profile / "library.db").is_file():
                raise PackageError(f"UI review capture {stem} did not finish with a synthetic profile")
            if template:
                log_data = (output / f"{stem}.log").read_bytes()
                if b"MIDI gallery: Template menu open" not in log_data:
                    raise PackageError(f"UI review capture {stem} did not open the Template menu")
            compressed = bytearray()
            actual = png_dimensions(shot, scanlines=compressed)
            if actual != expected:
                raise PackageError(f"UI review capture {stem} has size {actual}; expected {expected}")
            fingerprint = review_fingerprint(compressed, expected)
            # Only the second independent capture of the same menu may repeat a view.
            if fingerprint in hashes and not (name == "midi-template-repeat" and hashes[fingerprint] == "midi-template"):
                raise PackageError(f"UI review capture {stem} duplicates an earlier view")
            hashes[fingerprint] = name
            shots[stem] = {"width": actual[0], "height": actual[1], "sha256": sha256(shot),
                           "logical_size": list(logical), "x11_scale_factor": float(scale)}
            if template:
                if variables.get("GITHUB_EVENT_NAME") == "pull_request":
                    reviewed = midi_reference_runner(variables, log_data)
                    shots[stem]["reviewed_renderer"] = reviewed
                    if not reviewed:
                        print(f"::warning::{stem} renderer changed. Checking the original reference and tolerance.")
                    try:
                        shots[stem]["crop_rgba_sha256"] = compare_midi_template(shot, compressed, actual, scale)
                        shots[stem]["reference"] = "passed"
                    except PackageError as error:
                        # Keep collecting every scale for the same review artifact.
                        differences.append(str(error))
                else:
                    shots[stem]["reference"] = "skipped outside pull request"
                    print(f"::warning::{stem} captured outside PR CI. Review the gallery manually.")
    if differences:
        raise PackageError("\n".join(differences))
    return shots


def smoke_linux_menu(executable, root, output, env, timeout):
    """Run the archive's launcher through the desktop parser with synthetic data."""
    home = root / "menu home"
    data = home / ".local/share"
    profile = home / "profile"
    shot = home / "menu screenshot.png"
    home.mkdir()
    env = dict(env, HOME=str(home), XDG_DATA_HOME=str(data), PREPDECK_DATA=str(profile),
               XDG_CONFIG_HOME=str(home / ".config"), XDG_CACHE_HOME=str(home / ".cache"))
    entry = data / "applications/com.github.fantuz.recordbox.desktop"
    # Keep the strict smoke file set shared by packaging and release verification.
    with (output / "application.log").open("ab") as log:
        log.write(b"\n--- Linux menu launch ---\n")
        log.flush()
        def run(*args):
            try:
                subprocess.run(args, env=env, cwd=home, stdout=log, stderr=subprocess.STDOUT,
                               check=True, timeout=timeout)
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                raise PackageError("Linux menu command failed; inspect application.log") from error

        run(executable, "--install-desktop-entry")
        run("desktop-file-validate", entry)
        contents = entry.read_text(encoding="utf-8")
        # Preserve the installed Exec token verbatim. Only the disposable copy
        # receives screenshot arguments so the GUI exits without user input.
        lines = contents.splitlines()
        command, = [line for line in lines if line.startswith("Exec=")]
        launch = home / "review.desktop"
        launch.write_text(contents.replace(command, command + " --screenshot " + desktop_arg(str(shot))),
                          encoding="utf-8")
        run("gio", "launch", launch)
        # GIO returns when the application starts. Wait for the PNG end chunk.
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if shot.exists() and shot.stat().st_size >= 12:
                with shot.open("rb") as stream:
                    stream.seek(-12, 2)
                    if stream.read() == b"\0\0\0\0IEND\xaeB\x60\x82":
                        break
            time.sleep(0.1)
        else:
            raise PackageError("Linux menu launch produced no complete screenshot; inspect application.log")
        width, height = png_dimensions(shot)
        if not (profile / "library.db").is_file():
            raise PackageError("Linux menu launch did not create the synthetic library")
        run(executable, "--remove-desktop-entry")
        if entry.exists() or not (profile / "library.db").is_file():
            raise PackageError("Removing the launcher must preserve the synthetic library")
        return {"gio": "passed", "width": width, "height": height, "profile_preserved": True}


def smoke(archive: Path, output: Path, timeout: int, windows_opengl_dir: Path | None = None,
          *, ui_review: bool = False, linux_menu: bool = False) -> dict:
    output.mkdir(parents=True, exist_ok=True)
    report = {"archive": archive.name, "archive_sha256": sha256(archive), "status": "failed", "synthetic_data_only": True}
    started = time.monotonic()
    try:
        with tempfile.TemporaryDirectory(prefix="recordbox smoke ") as temporary:
            root = Path(temporary); bundle = extract_archive(archive, root / "unpacked application")
            manifests = list(bundle.rglob("runtime-manifest.json"))
            if len(manifests) != 1: raise PackageError("Expected one runtime manifest")
            manifest = json.loads(manifests[0].read_text(encoding="utf-8"))
            expected_platform = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")
            if manifest["target"]["platform"] != expected_platform:
                raise PackageError("Run the smoke test on the archive's native operating system")
            if windows_opengl_dir is not None and expected_platform != "windows":
                raise PackageError("--windows-opengl-dir is only supported for native Windows smoke tests")
            signature_files = distribution_signature_files(manifest["distribution"], expected_platform)
            listed = {entry["path"] for entry in manifest["files"]}
            if listed & signature_files:
                raise PackageError("The runtime manifest cannot hash its own macOS signature files")
            expected_files = listed | signature_files | {manifests[0].relative_to(bundle).as_posix()}
            if {path.relative_to(bundle).as_posix() for path in bundle.rglob("*") if path.is_file()} != expected_files:
                raise PackageError("Archive contains files outside its runtime manifest")
            for entry in manifest["files"]:
                path = bundle.joinpath(*relative_path(entry["path"]).parts)
                if path.stat().st_size != entry["size"] or sha256(path) != entry["sha256"]:
                    raise PackageError(f"Packaged file does not match its manifest: {entry['path']}")
            executable = bundle.joinpath(*relative_path(manifest["entrypoint"]).parts)
            if signature_files:
                if manifest["entrypoint"] != MACOS_ENTRYPOINT:
                    raise PackageError("Unexpected signed macOS executable path")
                # Ad-hoc, or Developer ID with a stapled ticket: as the manifest says it was packaged.
                signature, cdhash = verify_macos_signature(bundle)
                if signature != manifest["distribution"].get("signature"):
                    raise PackageError(f"The macOS bundle has a {signature} signature; its manifest records another")
                executable_sha256 = sha256(executable)
            screenshot = root / "synthetic-window.png"
            # In screenshot mode the existing app skips library sync and model
            # downloads unless one of these inherited research flags opts in.
            environment = {key: value for key, value in os.environ.items() if not key.startswith("PREPDECK_")}
            for key in ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"):
                environment.pop(key, None)
            if expected_platform == "windows":
                system_root = Path(os.environ["SystemRoot"])
                environment["PATH"] = os.pathsep.join(map(str, (system_root / "System32", system_root)))
                dlls = list(manifest["runtime"]["bundled_libraries"])
                if windows_opengl_dir is not None:
                    driver = windows_opengl_override(bundle, windows_opengl_dir, manifest["target"]["architecture"])
                    report["windows_opengl_test_driver"] = driver
                    dlls.extend(entry["name"] for entry in driver["files"])
                    environment.update(GALLIUM_DRIVER="llvmpipe", LIBGL_ALWAYS_SOFTWARE="1")
                windows_dll_preflight(bundle, sorted(set(dlls)), environment, output)
                report["bundled_dll_load_preflight"] = "passed"
            if linux_menu and (expected_platform != "linux" or ui_review):
                raise PackageError("Menu verification requires a regular Linux smoke test")
            if ui_review:
                if expected_platform != "linux":
                    raise PackageError("UI review captures require the fixed-scale Linux Xvfb runner")
                report.update(ui_review=capture_ui_review(executable, output, root, environment, timeout),
                              status="passed", source_commit=manifest["source"]["commit"], target=manifest["target"])
                return report
            environment["PREPDECK_DATA"] = str(root / "synthetic-data")
            with (output / "application.log").open("wb") as log:
                try:
                    result = subprocess.run([str(executable), "--screenshot", str(screenshot)], cwd=root, env=environment,
                                            stdout=log, stderr=subprocess.STDOUT, timeout=timeout, check=False)
                except subprocess.TimeoutExpired as error:
                    raise PackageError(f"Native screenshot smoke exceeded {timeout} seconds") from error
            profile = Path(environment["PREPDECK_DATA"])
            report.update(process_returncode=result.returncode, profile_created=profile.is_dir(), database_created=(profile / "library.db").is_file())
            if result.returncode: raise PackageError(f"Native screenshot smoke exited {result.returncode}; inspect application.log")
            if signature_files:
                # Launch must leave the sealed app unchanged.
                if verify_macos_signature(bundle) != (signature, cdhash) or sha256(executable) != executable_sha256:
                    raise PackageError("The signed macOS executable changed during the smoke test")
                report.update(macos_bundle_signature=signature, macos_cdhash=cdhash,
                              macos_executable_sha256=executable_sha256)
            width, height = png_dimensions(screenshot)
            shutil.copyfile(screenshot, output / "synthetic-window.png")
            if linux_menu:
                report["desktop_entry"] = smoke_linux_menu(executable, root, output, environment, timeout)
            report.update(status="passed", source_commit=manifest["source"]["commit"], target=manifest["target"], screenshot={"width": width, "height": height})
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        report["elapsed_seconds"] = round(time.monotonic() - started, 2)
        (output / "smoke.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True); parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--windows-opengl-dir", type=Path, help="Pinned x64 Mesa driver directory; temporary smoke copy only")
    parser.add_argument("--linux-menu", action="store_true", default=os.getenv("RECORDBOX_TEST_LINUX_MENU") == "1",
                        help="Install, launch via GIO and remove a temporary menu entry")
    parser.add_argument("--ui-review", action="store_true", help="Collect fixed Linux Xvfb views for pull-request review")
    parser.add_argument("--timeout", type=int, default=180); args = parser.parse_args()
    if args.timeout < 1: parser.error("--timeout must be positive")
    try: result = smoke(args.archive.resolve(), args.output.resolve(), args.timeout, args.windows_opengl_dir, ui_review=args.ui_review, linux_menu=args.linux_menu)
    except (PackageError, OSError, KeyError, ValueError) as error: parser.exit(1, f"Smoke failed: {error}\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__": main()
