"""Verify native CI artifacts as data and stage a versioned GitHub release."""
from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import plistlib
import re
import shutil
import stat
import struct
import subprocess
import tarfile
import tempfile
from urllib.parse import quote
import zipfile

import build_archive
from build_archive import GITHUB_RELEASE_BODY_LIMIT, PackageError, sha256
import db_helper_kit
import installers
from release_links import ROOT, pin_guides, validate_links
from check_advisories import load_json
from smoke_app import extract_archive, png_dimensions


# The standard targets with native screenshot smoke evidence.
TARGETS = (("macos", "arm64"), ("macos", "x86_64"), ("windows", "x86_64"), ("linux", "x86_64"))
MACOS_FIRST_LAUNCH = "docs/MACOS-FIRST-LAUNCH.md"
DOWNLOADS_START = "<!-- recordbox-downloads:start -->"
DOWNLOADS_END = "<!-- recordbox-downloads:end -->"


def require(condition, message):
    if not condition:
        raise PackageError(message)


def safe_path(name, spaced_profiles=frozenset()):
    require(isinstance(name, str) and bool(name) and "\\" not in name and ":" not in name and "\0" not in name, "Unsafe artifact path")
    path = PurePosixPath(name)
    # A source-pinned data file may have spaces in its basename. All directory
    # components, other file types, and names supplied only by the archive remain strict.
    require(not path.is_absolute() and str(path) == name and all(
        (re.fullmatch(r"[A-Za-z0-9_.+-]+", part) or (
            i == len(path.parts) - 1 and name in spaced_profiles
            and re.fullmatch(r"[A-Za-z0-9_.+-]+(?: [A-Za-z0-9_.+-]+)+\.csv", part)))
        and part not in {".", ".."} and not part.endswith(".")
        and not re.fullmatch(r"(?:con|prn|aux|nul|com[1-9]|lpt[1-9]) *(?:\..*)?", part, re.I)
        for i, part in enumerate(path.parts)), f"Unsafe artifact path: {name}")
    return path


def preflight_archive(archive, expected_root, spaced_profiles=frozenset()):
    """Validate names/types/modes and expansion limits before using the extractor."""
    modes = {}; total = 0
    def entry(name, directory, mode, size):
        nonlocal total
        clean = name[:-1] if directory and name.endswith("/") else name
        path = safe_path(clean, spaced_profiles if not directory and mode == 0o644 else frozenset())
        require(path.parts[0] == expected_root and clean.casefold() not in modes, "Wrong archive root or duplicate/case-colliding member")
        modes[clean.casefold()] = mode
        require(mode == 0o755 if directory else mode in {0o644, 0o755}, "Unsafe archive mode")
        require(type(size) is int and 0 <= size <= 512 * 1024**2, "Invalid or oversized archive member")
        require(not directory or size == 0, "Directory members must not contain payloads")
        total += size
        require(len(modes) <= 2048 and total <= 1024**3, "Archive expansion limit exceeded")
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as source:
            for member in source.infolist():
                require(member.orig_filename == member.filename and not member.flag_bits & 1, "NUL path or encrypted ZIP entry")
                mode = member.external_attr >> 16
                require(stat.S_IFMT(mode) == (stat.S_IFDIR if member.is_dir() else stat.S_IFREG), "ZIP links/devices are not supported")
                entry(member.filename, member.is_dir(), stat.S_IMODE(mode), member.file_size)
    else:
        with tarfile.open(archive, "r:gz") as source:
            for member in source:
                require(member.type in {tarfile.REGTYPE, tarfile.AREGTYPE, tarfile.DIRTYPE} and not member.sparse, "TAR links/devices/sparse files are not supported")
                entry(member.name, member.isdir(), member.mode, member.size)
    require(expected_root.casefold() in modes, "Archive has no application root")
    return modes


def verify_machine(path, platform, architecture):
    """Check executable format/architecture; native CI already tested execution."""
    size = path.stat().st_size
    with path.open("rb") as stream:
        header = stream.read(64)
        if platform == "macos":
            require(len(header) >= 32 and header[:4] == b"\xcf\xfa\xed\xfe", "Expected a thin 64-bit Mach-O executable")
            cpu, _, kind, count, commands = struct.unpack_from("<IIIII", header, 4)
            require(cpu == {"arm64": 0x100000C, "x86_64": 0x1000007}[architecture] and kind == 2
                    and count > 0 and commands >= count * 8 and 32 + commands <= size, "Wrong Mach-O architecture/type or truncated commands")
        elif platform == "windows":
            require(len(header) == 64 and header[:2] == b"MZ", "Expected a PE executable")
            offset = struct.unpack_from("<I", header, 60)[0]
            require(64 <= offset <= size - 24, "Invalid PE header offset")
            stream.seek(offset); pe = stream.read(24)
            machine, sections = struct.unpack_from("<HH", pe, 4)
            optional, flags = struct.unpack_from("<HH", pe, 20)
            require(pe[:4] == b"PE\0\0" and machine == {"x86_64": 0x8664, "arm64": 0xAA64}[architecture] and sections > 0 and flags & 2
                    and not flags & 0x2000 and optional >= 112 and offset + 24 + optional + sections * 40 <= size
                    and stream.read(2) == b"\x0b\x02", "Wrong PE architecture/type or truncated headers")
        else:
            require(len(header) == 64 and header[:7] == b"\x7fELF\x02\x01\x01" and header[7] in {0, 3}, "Expected a little-endian ELF64 executable")
            kind, machine, version = struct.unpack_from("<HHI", header, 16)
            offset = struct.unpack_from("<Q", header, 32)[0]
            ehsize, phsize, count = struct.unpack_from("<HHH", header, 52)
            require(kind in {2, 3} and machine == 62 and version == 1 and ehsize == 64
                    and phsize == 56 and count > 0 and offset >= 64 and offset + count * phsize <= size,
                    "Wrong ELF architecture/type or truncated program headers")


def verify_db_helper(archive, destination, source, platform, architecture):
    """Check a standalone rekordbox-db-helper ZIP as data: layout, modes, sources, machine."""
    root = db_helper_kit.KIT_DIR
    modes = preflight_archive(archive, root)
    extract_archive(archive, destination)
    folder = destination / root
    exe = db_helper_kit.executable_name(platform)
    sources = db_helper_kit.kit_files(source, platform)
    files = {p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file()}
    libraries = files - set(sources) - {exe}
    require({exe, *sources} <= files and all("/" not in name for name in files)
            and all(platform == "windows" and re.fullmatch(r"[A-Za-z0-9_.+-]+\.dll", name, re.I) for name in libraries),
            "Missing or unexpected rekordbox-db-helper files")
    for name in files:
        require(modes[f"{root}/{name}".casefold()] == db_helper_kit.mode_of(name, platform), f"Wrong mode for helper file {name}")
    for name, (path, _) in sources.items():
        if path is None:
            require((folder / name).read_text(encoding="utf-8") == db_helper_kit.start_here(platform), f"Wrong helper {name}")
        else:
            require(sha256(folder / name) in source_hashes(path, platform), f"Helper {name} does not match the source")
    verify_machine(folder / exe, platform, architecture)
    for name in libraries:
        with (folder / name).open("rb") as library:
            require(library.read(2) == b"MZ", f"Helper library {name} is not a PE file")
    return {name: (sha256(folder / name), modes[f"{root}/{name}".casefold()]) for name in files}


def source_hashes(path, platform):
    data = path.read_bytes()
    hashes = {hashlib.sha256(data).hexdigest()}
    if platform == "windows":
        # checkout's core.autocrlf conversion is the only permitted source-byte variant.
        hashes.add(hashlib.sha256(data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")).hexdigest())
    return hashes


def checks_extracted_permissions():
    # Windows chmod/stat only preserve the read-only bit, not Unix execute bits.
    # Archive preflight plus the manifest still verifies those encoded modes.
    return os.name != "nt"


def require_macos_distribution(manifest, platform, *, require_developer_id):
    """A release built with Developer ID signing wanted (#80) must ship only notarized Mac archives."""
    if platform == "macos" and require_developer_id:
        require(isinstance(manifest, dict) and manifest.get("distribution") == build_archive.MACOS_DEVELOPER_ID_DISTRIBUTION,
                "This release requires Developer ID signed and notarized macOS archives")


def verify_package(archive, destination, source, version, commit, platform, architecture, variant="", *,
                   require_macos_ad_hoc_signature=False, require_macos_developer_id=False):
    root = "Recordbox.app" if platform == "macos" else f"Recordbox-{version}-{platform}-{architecture}"
    if variant:
        root += "-" + variant
    mixxx_source = source / "app/src/midi/profiles/mixxx"
    mappings = sorted(mixxx_source.glob("*.csv"))
    resource_prefix = "Contents/Resources/" if platform == "macos" else ""
    profile_paths = {
        f"{resource_prefix}controller-profiles/mixxx/{path.name}"
        for path in mappings if " " in path.name
    }
    archive_modes = preflight_archive(archive, root, {f"{root}/{path}" for path in profile_paths})
    check_extracted = checks_extracted_permissions()
    bundle = extract_archive(archive, destination)
    resource = bundle / "Contents/Resources" if platform == "macos" else bundle
    manifest_path = resource / "runtime-manifest.json"
    require(list(bundle.rglob("runtime-manifest.json")) == [manifest_path], "Expected one runtime manifest")
    manifest = load_json(manifest_path)
    require(isinstance(manifest, dict) and type(manifest.get("schema")) is int and manifest["schema"] == 1
            and manifest.get("product") == "Recordbox" and manifest.get("version") == version, "Wrong product/version manifest")
    signature_files = build_archive.distribution_signature_files(manifest.get("distribution"), platform)
    if platform == "macos" and require_macos_ad_hoc_signature:
        # Ad-hoc, or Developer ID once the owner has added the Apple secrets (BUILD-AND-PACKAGING.md).
        require(signature_files, "Missing the required macOS bundle signature (ad-hoc or Developer ID)")
    require_macos_distribution(manifest, platform, require_developer_id=require_macos_developer_id)
    provenance, target = manifest.get("source"), manifest.get("target")
    require(isinstance(provenance, dict) and provenance.get("commit") == commit and isinstance(target, dict)
            and target.get("platform") == platform and target.get("architecture") == architecture, "Mixed source or target provenance")
    for file, key in (("app/Cargo.toml", "cargo_manifest_sha256"), ("app/Cargo.lock", "cargo_lock_sha256")):
        require(provenance.get(key) in source_hashes(source / file, platform), "Source Cargo digest mismatch")
    rows = manifest.get("files"); require(isinstance(rows, list) and rows, "Missing manifest file list")
    listed = set()
    signature_paths = {name.casefold() for name in signature_files}
    for row in rows:
        require(isinstance(row, dict), "Invalid manifest file row")
        name = str(safe_path(row.get("path"), profile_paths))
        require(name.casefold() not in listed and name != manifest_path.relative_to(bundle).as_posix(), "Duplicate/self-listed manifest file")
        require(name.casefold() not in signature_paths, "The runtime manifest cannot hash its own macOS signature files")
        listed.add(name.casefold()); path = bundle / name
        require(row.get("mode") in {"0644", "0755"} and type(row.get("size")) is int and path.is_file()
                and path.stat().st_size == row["size"] and sha256(path) == row.get("sha256")
                and archive_modes.get(f"{root}/{name}".casefold()) == int(row["mode"], 8)
                and (not check_extracted or stat.S_IMODE(path.stat().st_mode) == int(row["mode"], 8)),
                f"Manifest file mismatch: {name}")
        require(path.name.lower() not in {"opengl32.dll", "libgallium_wgl.dll"}, "CI Mesa driver must not enter a product archive")
    actual = {p.relative_to(bundle).as_posix().casefold() for p in bundle.rglob("*") if p.is_file()}
    require(actual == listed | signature_paths | {manifest_path.relative_to(bundle).as_posix().casefold()}, "Unmanifested archive files or missing signature files")
    if variant:
        # Only standard archives embed the helper; the CUDA 12 builds share the standalone ZIP (#238).
        kit = f"{resource_prefix}extras/{db_helper_kit.KIT_DIR}/".casefold()
        require(not any(name.startswith(kit) for name in listed), "Only standard archives embed rekordbox-db-helper")
    executable = {"macos": build_archive.MACOS_ENTRYPOINT, "windows": "recordbox.exe", "linux": "bin/recordbox"}[platform]
    require(manifest.get("entrypoint") == ("recordbox" if platform == "linux" else executable), "Wrong product entrypoint")
    require(archive_modes.get(f"{root}/{executable}".casefold()) == 0o755
            and (not check_extracted or stat.S_IMODE((bundle / executable).stat().st_mode) == 0o755),
            "Executable permission is missing")
    verify_machine(bundle / executable, platform, architecture)
    backends = {"": None, "cuda12": "cuda12-sm61", "directml": "directml-radeon", "vulkan": "vulkan", "asio": None}
    consolidated = build_archive.consolidated(version)
    if consolidated and not variant and (platform, architecture) == ("windows", "x86_64"):
        backends[""] = "windows-ml"
    elif consolidated and not variant and (platform, architecture) == ("linux", "x86_64"):
        backends[""] = "vulkan"
    asio = variant == "asio" or (consolidated and (platform, architecture) == ("windows", "x86_64"))
    require(variant in backends and target.get("stems") == backends[variant], "Wrong STEMS build variant")
    require(target.get("audio") == ("asio" if asio else None), "Wrong audio output build variant")
    if asio:
        # The ASIO SDK's GPLv3 option makes the whole archive GPLv3, so it must carry that text.
        notices = list((resource / "runtime-notices").glob("*-COPYING-GPL-3.0.txt"))
        require(len(notices) == 1 and sha256(notices[0]) == build_archive.GPL3_SHA256, "The ASIO archive lacks the GPLv3 text")
    if target.get("stems") == "windows-ml":
        build_archive.check_directml_binary(bundle / executable)
        build_archive.winml_runtime.verify(bundle, packaged=True)
        require({n.lower() for n in build_archive.winml_runtime.LIBRARIES} <= set(manifest["runtime"]["bundled_libraries"]), "Missing Windows ML libraries")
        require(sha256(resource / "WINML.md") in source_hashes(source / "docs/WINML.md", platform), "Wrong Windows ML guide")
    if target.get("stems") == "vulkan":
        build_archive.check_vulkan_binary(bundle / executable, source)
        require(sha256(resource / "VULKAN.md") in source_hashes(source / "docs/VULKAN.md", platform), "Wrong Vulkan setup guide")
    elif variant == "directml":
        build_archive.check_directml_binary(bundle / executable)
        build_archive.directml_runtime.verify(bundle, packaged=True)
        require(set(build_archive.directml_runtime.LIBRARIES) <= set(manifest["runtime"]["bundled_libraries"]), "Missing DirectML libraries")
        require(sha256(resource / "DIRECTML.md") in source_hashes(source / "docs/DIRECTML.md", platform), "Wrong DirectML setup guide")
    elif variant == "cuda12":
        build_archive.check_cuda_binary(bundle / executable, manifest["runtime"]["system_dependencies"], platform)
        require(sha256(resource / "CUDA12.md") in source_hashes(source / "docs/CUDA12.md", platform), "Wrong CUDA setup guide")
    if platform == "linux":
        # The read-only audio check and its guide, as tagged. Older tags have neither.
        for packaged, (original, mode, label) in build_archive.LINUX_TOOLS.items():
            if (source / original).is_file():
                require((resource / packaged).is_file()
                        and sha256(resource / packaged) in source_hashes(source / original, platform)
                        and archive_modes.get(f"{root}/{packaged}".casefold()) == mode,
                        f"Missing, changed or wrongly permissioned {label}: {packaged}")
    for packaged, original in (("LICENSE.txt", "LICENSE"), ("Inter-OFL.txt", "packaging/Inter-OFL.txt"), ("Inter-NOTICE.txt", "app/assets/fonts/README.txt")):
        require(sha256(resource / packaged) in source_hashes(source / original, platform), f"Missing/mismatched license notice: {packaged}")
    if mappings:
        mixxx_package = resource / "controller-profiles/mixxx"
        required = [*mappings, mixxx_source / "NOTICE.md", mixxx_source / "GPL-2.0.txt"]
        require(mixxx_package.is_dir(), "Missing external Mixxx mapping folder")
        require({p.name for p in mixxx_package.iterdir()} == {p.name for p in required},
                "Missing or unexpected files in external Mixxx mapping folder")
        for original in required:
            require(sha256(mixxx_package / original.name) in source_hashes(original, platform),
                    f"Wrong external Mixxx mapping or notice: {original.name}")
    if platform == "macos":
        plist = plistlib.loads((bundle / "Contents/Info.plist").read_bytes())
        numeric = version.split("-", 1)[0].split("+", 1)[0]
        require(plist.get("CFBundleShortVersionString") == numeric and plist.get("CFBundleVersion") == numeric
                and plist.get("CFBundleExecutable") == "recordbox", "macOS plist version/entrypoint mismatch")
    return manifest


def verify_smoke(directory, archive, manifest, commit, platform, *, macos_executable=None):
    require(directory.is_dir() and not directory.is_symlink(), "Missing native smoke artifact")
    allowed = {"smoke.json", "synthetic-window.png", "application.log"} | ({"dll-preflight.log"} if platform == "windows" else set())
    target = manifest.get("target") or {}
    if installers.released(manifest["version"]) and (target.get("platform"), target.get("architecture")) in installers.TARGETS:
        # Native evidence for this target's Setup or disk image; prepare_release checks it.
        allowed.add(installers.EVIDENCE)
    require(all(p.is_file() and not p.is_symlink() and p.name in allowed for p in directory.iterdir()), "Unexpected smoke artifact files")
    report = load_json(directory / "smoke.json")
    require(isinstance(report, dict) and report.get("status") == "passed" and report.get("synthetic_data_only") is True
            and type(report.get("process_returncode")) is int and report["process_returncode"] == 0
            and report.get("profile_created") is True and report.get("database_created") is True,
            "Native smoke did not establish a successful isolated application launch")
    require(report.get("archive") == archive.name and report.get("archive_sha256") == sha256(archive)
            and report.get("source_commit") == commit and report.get("target") == manifest["target"], "Smoke/archive provenance mismatch")
    cdhash = report.get("macos_cdhash")
    has_identity = "macos_cdhash" in report or "macos_executable_sha256" in report
    if build_archive.distribution_signature_files(manifest["distribution"], platform):
        signature = manifest["distribution"].get("signature")
        require(report.get("macos_bundle_signature") == signature, "Native smoke did not verify the macOS bundle signature")
        notarization = report.get("macos_notarization")
        if signature == "developer-id":
            # macos_signing.py notarize: Apple accepted this exact ZIP's app and its ticket is stapled.
            require(isinstance(notarization, dict) and notarization.get("status") == "Accepted"
                    and notarization.get("stapled") is True and isinstance(notarization.get("id"), str)
                    and re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", notarization["id"])
                    and notarization.get("archive") == archive.name and notarization.get("archive_sha256") == sha256(archive)
                    and notarization.get("cdhash") == report.get("macos_cdhash"),
                    "Native smoke has no accepted, stapled notarization for this macOS archive")
        else:
            require(notarization is None, "Unexpected notarization evidence for an ad-hoc macOS archive")
        # Earlier signed releases recorded the native signature check only.
        version = re.split(r"[-+]", manifest["version"], maxsplit=1)[0]
        if has_identity or build_archive.version_tuple(version) >= (0, 9, 17):
            require(isinstance(cdhash, str) and re.fullmatch(r"[0-9a-f]{40}", cdhash),
                    "Native smoke has no valid macOS executable CDHash")
            require(macos_executable is not None and report.get("macos_executable_sha256") == sha256(macos_executable),
                    "Signed macOS executable digest differs from native smoke")
    else:
        require(not has_identity, "Unexpected macOS code identity for this archive")
    dimensions = png_dimensions(directory / "synthetic-window.png")
    screenshot = report.get("screenshot")
    require(isinstance(screenshot, dict) and all(type(screenshot.get(k)) is int for k in ("width", "height"))
            and screenshot == dict(zip(("width", "height"), dimensions)), "Smoke PNG dimensions disagree with report")
    if "windows_opengl_test_driver" in report:
        driver = report["windows_opengl_test_driver"]
        require(platform == "windows" and isinstance(driver, dict) and driver.get("temporary_override") is True, "Unexpected test-driver report")
    return cdhash


def get_commit_log(source, commit):
    head = subprocess.run(["git", "-C", str(source), "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
    require(head == commit, "Release source checkout does not match requested commit")
    return subprocess.run(["git", "-C", str(source), "log", "--reverse", "--topo-order", "--date=iso-strict",
                           "--format=commit %H%nAuthor: %an <%ae>%nDate: %ad%n%n%B", commit, "--"],
                          check=True, capture_output=True, text=True, encoding="utf-8").stdout


def render_release_downloads(notes, repository, tag, *, has_macos_guide=False, macos_ad_hoc_signed=False,
                             macos_notarized=False, source=ROOT):
    """Refresh the complete Downloads section for this repository and version."""
    require(isinstance(repository, str) and re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository),
            "Require a GitHub repository in owner/repo form")
    number = r"(?:0|[1-9][0-9]*)"; identifier = r"[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*"
    require(isinstance(tag, str) and re.fullmatch(rf"v{number}\.{number}\.{number}(?:-{identifier})?(?:\+{identifier})?", tag),
            "Require a safe v<version> release tag")
    version = tag[1:]; prerelease = version.split("+", 1)[0].partition("-")[2]
    require(not any(part.isdigit() and len(part) > 1 and part.startswith("0") for part in prerelease.split(".")),
            "Require a safe v<version> release tag")
    start, end = DOWNLOADS_START, DOWNLOADS_END
    counts = notes.count(start), notes.count(end)
    require(notes.count("recordbox-downloads:") == sum(counts) and counts in {(0, 0), (1, 1)},
            "Malformed or duplicate release download markers")
    if counts == (1, 1):
        require(notes.index(start) < notes.index(end), "Malformed release download marker order")
    base = f"https://github.com/{repository}"; download = f"{base}/releases/download/{quote(tag, safe='')}"
    notes = pin_guides(notes, repository, tag, source)
    if db_helper_kit.released(version, ("windows", "arm64")):
        docs = f"{base}/blob/{quote(tag, safe='')}/docs"
        if macos_notarized:
            macos_note = ("The app is signed with a Developer ID and notarized by Apple, so macOS only asks once to confirm "
                          "opening an app downloaded from the internet.")
        else:
            macos_note = ("The app is ad-hoc signed and lacks Developer ID signing and notarization."
                          if macos_ad_hoc_signed else "The app lacks Developer ID signing and notarization.")
            if has_macos_guide:
                macos_note += f" See [first launch and verification]({docs}/MACOS-FIRST-LAUNCH.md) if macOS blocks it."
        template = Path(__file__).with_name("release_downloads.md").read_text(encoding="utf-8")
        content = template.strip().format(download=download, version=quote(version, safe=""), docs=docs,
                                          macos_note=macos_note)
        block = f"{start}\n{content}\n{end}"
    else:
        block = legacy_downloads(version, base, download, tag, has_macos_guide, macos_ad_hoc_signed)
    if counts == (1, 1):
        return notes[:notes.index(start)] + block + notes[notes.index(end) + len(end):]
    section = re.search(r"(?m)^##[ \t]+Downloads[ \t]*\r?$", notes)
    if section:
        following = re.search(r"(?m)^##[ \t]+", notes[section.end():])
        boundary = section.end() + following.start() if following else len(notes)
        return notes[:section.start()] + block + ("\n\n" if following else "\n") + notes[boundary:]
    separator = "" if not notes or notes.endswith("\n\n") else "\n" if notes.endswith("\n") else "\n\n"
    return notes + separator + block + "\n"


def legacy_downloads(version, base, download, tag, has_macos_guide, macos_ad_hoc_signed):
    """Keep the version-gated inventories from before the five helper builds."""
    start, end = DOWNLOADS_START, DOWNLOADS_END

    def link(name):
        return f"[`{name}`]({download}/{quote(name, safe='')})"
    rows = [start, "## Downloads", ""]
    if has_macos_guide:
        signature_note = "The Mac apps carry an ad-hoc bundle signature. " if macos_ad_hoc_signed else ""
        rows.extend([
            "**First launch on macOS.** " + signature_note + "The Mac ZIPs ship without Developer ID signing or Apple notarization. "
            "Verify your ZIP against `SHA256SUMS`, extract it and open `Recordbox.app`. "
            "If macOS cannot verify the developer and you trust this copy, choose "
            "**System Settings → Privacy & Security → Open Anyway** for recordbox and confirm. "
            "If macOS reports a damaged app, use the first-launch guide's verification steps.",
            f"[recordbox first-launch guide]({base}/blob/{quote(tag, safe='')}/{MACOS_FIRST_LAUNCH}) · "
            "[Apple’s instructions](https://support.apple.com/en-us/102445)",
            "",
        ])
    rows.extend(["| Platform | Archive |", "| --- | --- |"])
    if build_archive.consolidated(version):
        names = {("macos", "arm64", ""): "macOS Apple Silicon", ("macos", "x86_64", ""): "macOS Intel",
                 ("windows", "x86_64", ""): "Windows x64 (Windows ML, DirectML, ASIO; GPLv3)",
                 ("linux", "x86_64", ""): "Linux x64 (Vulkan)",
                 ("windows", "x86_64", "cuda12"): "Windows x64, NVIDIA CUDA 12 (ASIO; GPLv3)",
                 ("linux", "x86_64", "cuda12"): "Linux x64, NVIDIA CUDA 12", ("windows", "arm64", ""): "Windows on Arm"}
        for platform, architecture, variant, name in build_archive.release_archives(version):
            rows.append(f"| {names[platform, architecture, variant]} | {link(name)} |")
        rows.extend(["", "To compare the Windows x64 builds, run `recordbox.exe --package-check`,",
                     "or see **Preferences → Extensions → STEMS → Download for this computer**."])
    labels = {("macos", "arm64"): "macOS Apple Silicon", ("macos", "x86_64"): "macOS Intel",
              ("windows", "x86_64"): "Windows x64" if build_archive.has_directml(version) else "Windows x64, experimental",
              ("linux", "x86_64"): "Linux x64, experimental", ("windows", "arm64"): "Windows on Arm"}
    for platform, architecture, variant, name in ([] if build_archive.consolidated(version) else build_archive.release_archives(version)):
        label = labels[platform, architecture]
        if variant == "cuda12":
            if not build_archive.has_directml(version):
                label = f"{platform.capitalize()} x64"
            label = f"{label}, CUDA 12 STEMS preview"
        elif variant == "directml":
            label = f"{label}, Radeon DirectML STEMS preview"
        elif variant == "vulkan":
            label = f"{label}, Vulkan + CPU STEMS"
        elif variant == "asio":
            label = f"{label}, ASIO outputs (GPLv3)"
        rows.append(f"| {label} | {link(name)} |")
    setups = list(installers.release_assets(version))
    if setups:
        installer_labels = {("windows", "x86_64"): "Windows x64", ("macos", "arm64"): "macOS Apple Silicon",
                            ("macos", "x86_64"): "macOS Intel"}
        rows.extend(["", "**Installers.** The Windows Setup installs for your user only, without administrator rights,",
                     "adds a Start Menu entry and an uninstaller, and upgrades an earlier Setup installation in place.",
                     "Your library and settings are kept. Each macOS disk image holds the same app as that Mac's ZIP:",
                     "drag Recordbox to Applications. The Setup is unsigned, so Windows SmartScreen may warn. The Mac app is",
                     "ad-hoc signed, not Developer ID signed or notarized, so macOS still asks before the first launch.",
                     f"[Installer guide]({base}/blob/{quote(tag, safe='')}/docs/INSTALLERS.md)", "",
                     "| Platform | Installer |", "| --- | --- |"])
        rows.extend(f"| {installer_labels[platform, architecture]} | {link(name)} |" for platform, architecture, name in setups)
    helpers = list(db_helper_kit.release_assets(version))
    if helpers:
        helper_labels = {("macos", "arm64"): "macOS Apple Silicon", ("macos", "x86_64"): "macOS Intel",
                         ("windows", "x86_64"): "Windows x64", ("windows", "arm64"): "Windows Arm64",
                         ("linux", "x86_64"): "Linux x64 (for library copies)"}
        rows.extend(["", "**rekordbox-db-helper.** A standalone tool for AlphaTheta rekordbox's own `master.db`: it checks the library,",
                     "reports missing files and can apply the measured `targeted` statistics, by hand or on a schedule.",
                     "Each helper below also ships in the matching standard Recordbox archive under `extras/rekordbox-db-helper`.",
                     f"[Helper guide]({base}/blob/{quote(tag, safe='')}/docs/REKORDBOX-DB-HELPER.md)", "",
                     "| Platform | rekordbox-db-helper |", "| --- | --- |"])
        rows.extend(f"| {helper_labels[platform, architecture]} | {link(name)} |" for platform, architecture, name in helpers)
    rows.extend(["", f"Download {link('SHA256SUMS')} to verify the release archives and {link('COMMIT-LOG.txt')}",
                 "for the complete source history. See the",
                 f"[build and packaging guide]({base}/blob/{quote(tag, safe='')}/docs/BUILD-AND-PACKAGING.md) for runtime requirements",
                 "and verification.", end])
    return "\n".join(rows)


def validate_release_notes_template(notes, repository, tag):
    """Preflight current source notes. The renderer still accepts historical notes."""
    lines = notes.splitlines()
    require(notes.count("recordbox-downloads:") == 2 and lines.count(DOWNLOADS_START) == 1
            and lines.count(DOWNLOADS_END) == 1,
            "Use exactly one pair of standalone release download markers")
    start, end = lines.index(DOWNLOADS_START), lines.index(DOWNLOADS_END)
    require(1 <= start < end and not any(line.strip() for line in lines[start + 1:end]),
            "Leave the release download block empty for the publisher")
    require(not lines[start - 1].strip() and (end + 1 == len(lines) or not lines[end + 1].strip()),
            "Separate the release download block with blank lines")
    intro = "\n".join(lines[:start])
    require(not re.search(r"(?m)^[ ]{0,3}(?:#{2,6}[ \t]|`{3,}|~{3,})|<!--", intro),
            "Place release download markers after the introduction, before the first section")
    require(not re.search(r"(?mi)^[ ]{0,3}#{1,6}[ \t]+downloads(?:[ \t]+#*)?[ \t]*$", notes),
            "Remove the hand-written Downloads heading; the publisher adds it")
    body = render_release_downloads(notes, repository, tag, has_macos_guide=(ROOT / MACOS_FIRST_LAUNCH).is_file())
    expected = ([name for *_, name in build_archive.release_archives(tag[1:])]
                + [name for *_, name in db_helper_kit.release_assets(tag[1:])]
                + [name for *_, name in installers.release_assets(tag[1:])] + ["SHA256SUMS", "COMMIT-LOG.txt"])
    require(body.count("\n## Downloads\n") == 1, "Expected one Downloads heading")
    pin_guides(body, repository, tag)
    validate_links(body, repository, tag, expected)
    return body


def prepare_release(input_root, output, source, commit, tag, repository, *, require_macos_ad_hoc_signature=False,
                    require_macos_developer_id=False):
    require(re.fullmatch(r"[0-9a-f]{40}", commit) is not None, "Require a full lowercase source commit SHA")
    version = build_archive.read_release_version(source)
    require(tag == "v" + version, "Tag, VERSION and Cargo versions must agree")
    require(not output.exists() and not output.is_symlink(), "Release output already exists")
    require(input_root.is_dir() and not input_root.is_symlink() and {p.name for p in input_root.iterdir()} == {"packages", "smoke"}, "Unexpected release input layout")
    archives = list(build_archive.release_archives(version))
    helpers = list(db_helper_kit.release_assets(version))
    setups = list(installers.release_assets(version))
    published = [a[-1] for a in archives] + [h[-1] for h in helpers] + [i[-1] for i in setups]
    expected = {name + suffix for name in published for suffix in ("", ".sha256")}
    packages = input_root / "packages"; smoke = input_root / "smoke"
    require(packages.is_dir() and not packages.is_symlink() and {p.name for p in packages.iterdir()} == expected
            and all(p.is_file() and not p.is_symlink() for p in packages.iterdir()), "Missing, duplicate or unexpected package files")
    require(smoke.is_dir() and not smoke.is_symlink() and {p.name for p in smoke.iterdir()} == {f"smoke-{p}-{a}-{commit}" for p, a in TARGETS}, "Missing/mixed native smoke artifacts")
    verified = {}; macos_signatures = set(); macos_cdhashes = {}
    standard_manifests = {}
    with tempfile.TemporaryDirectory(prefix="recordbox-release-verify-") as temporary:
        for platform, arch, variant, name in archives:
            archive = packages / name; checksum = sha256(archive)
            require((packages / (name + ".sha256")).read_text(encoding="utf-8") == f"{checksum}  {name}\n", "Native archive checksum sidecar mismatch")
            unpacked = Path(temporary) / name
            manifest = verify_package(archive, unpacked, source, version, commit, platform, arch, variant,
                                      require_macos_ad_hoc_signature=require_macos_ad_hoc_signature,
                                      require_macos_developer_id=require_macos_developer_id)
            if not variant:
                standard_manifests[platform, arch] = manifest
            # Windows on Arm has no screenshot smoke: its own job checks that the extracted ZIP starts.
            if not variant and (platform, arch) in TARGETS:
                executable = unpacked / "Recordbox.app" / build_archive.MACOS_ENTRYPOINT if platform == "macos" else None
                cdhash = verify_smoke(smoke / f"smoke-{platform}-{arch}-{commit}", archive, manifest, commit, platform,
                                      macos_executable=executable)
                if cdhash:
                    macos_cdhashes[arch] = cdhash
            if platform == "macos":
                macos_signatures.add(manifest["distribution"].get("signature"))
            verified[name] = checksum
        for platform, arch, name in helpers:
            archive = packages / name; checksum = sha256(archive)
            require((packages / (name + ".sha256")).read_text(encoding="utf-8") == f"{checksum}  {name}\n", "Helper archive checksum sidecar mismatch")
            standalone = verify_db_helper(archive, Path(temporary) / name, source, platform, arch)
            # Each versioned kit must also ship intact in the matching standard app.
            # verify_package already checked the manifest against the actual bytes and modes.
            prefix = ("Contents/Resources/" if platform == "macos" else "") + f"extras/{db_helper_kit.KIT_DIR}/"
            embedded = {row["path"].removeprefix(prefix): (row["sha256"], int(row["mode"], 8))
                        for row in standard_manifests[platform, arch]["files"] if row["path"].startswith(prefix)}
            require(embedded == standalone, f"Embedded rekordbox-db-helper files or modes differ from {name}")
            verified[name] = checksum
        standard = {(platform, arch): name for platform, arch, variant, name in archives if not variant}
        for platform, arch, name in setups:
            installer = packages / name; checksum = sha256(installer)
            require((packages / (name + ".sha256")).read_text(encoding="utf-8") == f"{checksum}  {name}\n",
                    "Installer checksum sidecar mismatch")
            installers.verify_format(installer, platform)
            # Built from, and natively checked against, the archive verified above.
            installers.verify_evidence(smoke / f"smoke-{platform}-{arch}-{commit}" / installers.EVIDENCE, installer,
                                       packages / standard[platform, arch], commit, version, platform, arch,
                                       require_macos_developer_id=require_macos_developer_id)
            verified[name] = checksum
    require(len(macos_signatures) == 1, "macOS archives have different bundle signature policies")
    macos_ad_hoc_signed = macos_signatures == {"ad-hoc"}
    macos_notarized = macos_signatures == {"developer-id"}
    identity_table = ""
    if macos_cdhashes:
        require(macos_cdhashes.keys() == {"arm64", "x86_64"}, "Missing macOS code identity for one architecture")
        identity_table = ("\n| macOS architecture | Signed executable CDHash |\n| --- | --- |\n"
                          + "".join(f"| {arch} | `{cdhash}` |\n" for arch, cdhash in sorted(macos_cdhashes.items())))
    notes = (source / f"docs/releases/{version}.md").read_text(encoding="utf-8").strip()
    require(bool(notes), "Release notes are empty")
    # Keep older tags reproducible and link only to a guide shipped by this release.
    has_macos_guide = (source / MACOS_FIRST_LAUNCH).is_file()
    notes = render_release_downloads(notes, repository, tag, source=source, has_macos_guide=has_macos_guide,
                                     macos_ad_hoc_signed=macos_ad_hoc_signed, macos_notarized=macos_notarized)
    signing_note = ""
    if not has_macos_guide:
        signing_note = ("The macOS apps carry ad-hoc signatures and ship without Apple notarization. " if macos_ad_hoc_signed
                        else "Archives are unsigned and macOS builds are not notarized. ")
    checks = "The four standard archives passed native screenshot checks. "
    if build_archive.consolidated(version):
        checks = ("The four standard archives for macOS, Windows x64 and Linux x64 passed native screenshot checks. "
                  "The Windows on Arm archive started from its extracted ZIP on a native runner. ")
    elif build_archive.has_windows_arm64_and_asio(version):
        checks += "The Windows on Arm and ASIO archives started from their extracted ZIPs on native runners. "
    if setups:
        checks += ("On a native runner the Windows x64 Setup upgraded a simulated earlier installation, repaired it "
                   "and uninstalled, and the earlier Setup refused to replace it. Each macOS disk image was mounted "
                   "read-only, its app seal verified and its app matched the ZIP. ")
    body = (f"{notes}\n\n<!-- recordbox-release-source: {commit} -->\n\n"
            f"Source commit: `{commit}`. {checks}"
            f"{signing_note}Verify downloads with `SHA256SUMS`.\n{identity_table}")
    require(len(body) <= GITHUB_RELEASE_BODY_LIMIT,
            f"Release description is {len(body):,} characters. GitHub allows {GITHUB_RELEASE_BODY_LIMIT:,}. "
            f"Shorten docs/releases/{version}.md.")
    validate_links(body, repository, tag, [*published, "SHA256SUMS", "COMMIT-LOG.txt"])
    log = get_commit_log(source, commit); require(bool(log.strip()), "Commit log is empty")
    output.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=".recordbox-release-", dir=output.parent))
    try:
        assets = staging / "assets"; assets.mkdir()
        for name in published:
            shutil.copyfile(packages / name, assets / name)
            require(sha256(assets / name) == verified[name], "Archive changed while staging release")
        (assets / "COMMIT-LOG.txt").write_text(log, encoding="utf-8")
        sums = "".join(f"{sha256(p)}  {p.name}\n" for p in sorted(assets.iterdir()))
        (assets / "SHA256SUMS").write_text(sums, encoding="utf-8")
        (staging / "body.md").write_text(body, encoding="utf-8")
        require(not output.exists() and not output.is_symlink(), "Release output appeared while staging")
        staging.replace(output)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", required=True, type=Path); parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--source-commit", required=True); parser.add_argument("--tag", required=True)
    parser.add_argument("--repository", required=True, help="GitHub owner/repo used for release download links")
    parser.add_argument("--source-root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--require-macos-signature", "--require-macos-ad-hoc-signature", dest="require_macos_signature",
                        action="store_true",
                        help="Require each macOS archive to carry a native-verified bundle signature: ad-hoc, or "
                             "Developer ID with an accepted, stapled notarization (the old name is kept for older workflows)")
    parser.add_argument("--require-macos-developer-id", action="store_true",
                        help="Refuse any macOS archive that is not Developer ID signed and notarized: the build asked "
                             "for Developer ID signing (#80), so an ad-hoc package must not ship in its place")
    args = parser.parse_args()
    try:
        prepare_release(args.input, args.output, args.source_root, args.source_commit, args.tag, args.repository,
                        require_macos_ad_hoc_signature=args.require_macos_signature,
                        require_macos_developer_id=args.require_macos_developer_id)
    except (OSError, ValueError, KeyError, TypeError, struct.error, zipfile.BadZipFile, tarfile.TarError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Release verification failed: {error}\n")


if __name__ == "__main__":
    main()
