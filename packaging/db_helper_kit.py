#!/usr/bin/env python3
"""Assemble the self-contained rekordbox-db-helper folder.

The same folder goes into every Recordbox release archive under `extras/rekordbox-db-helper`
and, zipped, into the helper's own CI download. It holds the helper, the libraries it needs
that the system does not provide, its guide, the stand-in queries and, on Windows and macOS,
the script that schedules the targeted-statistics check.
"""
from __future__ import annotations

import argparse
from pathlib import Path
import re
import subprocess
import sys
import zipfile

KIT_DIR = "rekordbox-db-helper"
TOOL = Path("tools/rekordbox-db-helper")
WINDOWS_ARM = ("windows", "arm64")
TARGETS = (("macos", "arm64"), ("macos", "x86_64"), ("windows", "x86_64"), ("linux", "x86_64"), WINDOWS_ARM)
# Releases before this version were published without helper ZIPs; keep them reproducible.
FIRST_RELEASE = (0, 11, 4)
# v0.11.6 shipped four helper ZIPs. Its Windows Arm64 app had no standalone helper.
FIRST_WINDOWS_ARM_RELEASE = (0, 11, 7)


def released(version: str, target: tuple[str, str] | None = None) -> bool:
    """Whether release `version` carries standalone rekordbox-db-helper ZIPs."""
    base = re.split(r"[-+]", version, maxsplit=1)[0]
    if not re.fullmatch(r"\d+\.\d+\.\d+", base):
        raise ValueError(f"Not a release version: {version}")
    if target is not None and target not in TARGETS:
        raise ValueError(f"Unknown helper target: {target}")
    minimum = FIRST_WINDOWS_ARM_RELEASE if target == WINDOWS_ARM else FIRST_RELEASE
    return tuple(int(part) for part in base.split(".")) >= minimum


def archive_name(platform: str, architecture: str, version: str | None = None) -> str:
    return f"{KIT_DIR}-{version}-{platform}-{architecture}.zip" if version else f"{KIT_DIR}-{platform}-{architecture}.zip"


def release_assets(version: str):
    """(platform, architecture, name) of every helper ZIP that release `version` publishes."""
    for platform, architecture in TARGETS:
        if released(version, (platform, architecture)):
            yield platform, architecture, archive_name(platform, architecture, version)


def executable_name(platform: str) -> str:
    return "rekordbox-db-helper.exe" if platform == "windows" else "rekordbox-db-helper"


def schedule_script(platform: str) -> str | None:
    return {"windows": "schedule-windows.ps1", "macos": "schedule-macos.sh"}.get(platform)


def start_here(platform: str) -> str:
    lines = [
        "rekordbox-db-helper",
        "===================",
        "",
        "An independent command line for AlphaTheta rekordbox 6/7's master.db: it checks the",
        "library, reports missing audio files and can compact it or add planner statistics.",
        "Close rekordbox before any command that changes the library. README.md has the details,",
        "the measurements and how to undo a change.",
        "",
        "Look first (read-only):",
    ]
    exe = executable_name(platform)
    prefix = ".\\" if platform == "windows" else "./"
    lines += [f"    {prefix}{exe} status", ""]
    if platform == "linux":
        lines += [
            "rekordbox does not run on Linux, so this build is for checking or measuring copies of a",
            "library. Pass the path to the copy as the last argument.",
        ]
    else:
        lines += [
            "Run it once, with rekordbox closed. It prints 'already in place' when there is",
            "nothing to do; otherwise it keeps a backup beside master.db and prints how to undo:",
            f"    {prefix}{exe} optimize --profile targeted --if-needed --keep-backups 3",
            "Add --dry-run to check the change on a copy without replacing anything.",
            "",
            "Keep it applied: install the scheduled check. It skips without reading anything while",
            "rekordbox runs, changes nothing while the rows are in place and keeps the latest rollback",
            "copy plus up to two earlier backups.",
        ]
        if platform == "windows":
            lines.append("    powershell -NoProfile -ExecutionPolicy Bypass -File .\\schedule-windows.ps1 -Install")
            lines.append("    (-Status shows it, -RunNow runs it once now, -Uninstall removes it)")
        else:
            lines.append("The first check starts immediately when you install the macOS agent.")
            lines.append("    ./schedule-macos.sh install")
            lines.append("    (status shows it, run runs it once now, uninstall removes it)")
            # A Developer ID release signs the helper with the same bytes as its notarized app; an
            # ad-hoc build is the case Gatekeeper blocks (#315). Not yet checked on a Mac either way.
            lines += ["", "If macOS blocks the helper (ad-hoc signed builds; Developer ID releases are signed),",
                      "run once:  xattr -d com.apple.quarantine rekordbox-db-helper"]
    return "\n".join(lines) + "\n"


def kit_files(source_root: Path, platform: str) -> dict[str, tuple[Path | None, int]]:
    """Every file in the folder except the executable and its libraries: name -> (source, mode).

    A source of None means generated text (START-HERE.txt).
    """
    files: dict[str, tuple[Path | None, int]] = {
        "README.md": (source_root / "docs/REKORDBOX-DB-HELPER.md", 0o644),
        "rekordbox-like.sql": (source_root / TOOL / "queries/rekordbox-like.sql", 0o644),
        "LICENSE.txt": (source_root / "LICENSE", 0o644),
        "START-HERE.txt": (None, 0o644),
    }
    script = schedule_script(platform)
    if script:
        files[script] = (source_root / TOOL / "scripts" / script, 0o755 if platform == "macos" else 0o644)
    return files


def write(path: Path, data: bytes, mode: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(mode)


def assemble(target: Path, binary: Path, libraries: dict[str, Path], source_root: Path, platform: str) -> list[str]:
    """Write the folder into `target`, which must not exist yet. Returns the file names."""
    if platform not in {"windows", "macos", "linux"}:
        raise ValueError("Unsupported platform")
    if target.exists() or target.is_symlink():
        raise ValueError(f"{target} already exists")
    if binary.is_symlink() or not binary.is_file() or not binary.stat().st_size:
        raise ValueError("The helper executable must be a nonempty regular file")
    if platform != "windows" and libraries:
        raise ValueError("Only the Windows helper carries its own libraries")
    names = [executable_name(platform)]
    write(target / names[0], binary.read_bytes(), 0o755)
    for name, path in sorted(libraries.items()):
        if path.is_symlink() or not path.is_file() or not name.lower().endswith(".dll"):
            raise ValueError(f"Invalid helper library: {name}")
        write(target / name, path.read_bytes(), 0o644)
        names.append(name)
    for name, (source, mode) in kit_files(source_root, platform).items():
        if source is None:
            data = start_here(platform).encode()
        else:
            if source.is_symlink() or not source.is_file():
                raise ValueError(f"Missing helper kit source: {source}")
            data = source.read_bytes()
            if name.endswith((".ps1", ".sh")) and b"\r\n" in data and platform == "macos":
                raise ValueError(f"{name} must use LF line endings")
        write(target / name, data, mode)
        names.append(name)
    return names


def mode_of(name: str, platform: str) -> int:
    """The POSIX mode a kit file has in every archive, whatever the build OS reports."""
    return 0o755 if name == executable_name(platform) or name.endswith(".sh") else 0o644


def zip_folder(folder: Path, archive: Path, platform: str) -> None:
    """A reproducible ZIP whose single top-level folder is `folder`'s name, with POSIX modes."""
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as out:
        for path in [folder, *sorted(folder.rglob("*"))]:
            name = path.relative_to(folder.parent).as_posix() + ("/" if path.is_dir() else "")
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            mode = 0o755 if path.is_dir() else mode_of(path.name, platform)
            info.external_attr = ((0o040000 if path.is_dir() else 0o100000) | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            out.writestr(info, b"" if path.is_dir() else path.read_bytes())


def main() -> int:
    if len(sys.argv) == 5 and sys.argv[1] == "--released":
        print("yes" if released(sys.argv[2], (sys.argv[3], sys.argv[4])) else "no")
        return 0
    if len(sys.argv) == 3 and sys.argv[1] == "--released":
        # Exit 0 when this release version publishes helper ZIPs, 1 when it does not.
        return 0 if released(sys.argv[2]) else 1
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--platform", choices=["windows", "macos", "linux"], required=True)
    parser.add_argument("--arch", choices=["x86_64", "arm64"], required=True)
    parser.add_argument("--source-root", type=Path, default=Path("."))
    parser.add_argument("--runtime-dir", type=Path, action="append", default=[],
                        help="Windows: folders holding the DLLs the helper links (OpenSSL, VC++ runtime)")
    parser.add_argument("--output", type=Path, required=True, help="Folder to create the kit in")
    parser.add_argument("--zip", action="store_true", help="Also write rekordbox-db-helper[-VERSION]-PLATFORM-ARCH.zip and its .sha256 beside it")
    parser.add_argument("--version", help="Put this release version in the ZIP name")
    parser.add_argument("--macos-ad-hoc-sign", action="store_true", help="Ad-hoc sign the macOS helper in the folder")
    args = parser.parse_args()
    # Embedded Python and -I omit the script directory. Import only from this kit.
    if __name__ == "__main__" and sys.flags.safe_path:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
    import build_archive  # Same folder; imported here so build_archive can import this module.

    candidates = build_archive.library_candidates([], args.runtime_dir, args.platform)
    _, bundled, _, _ = build_archive.runtime_closure(args.binary, args.platform, args.arch, candidates)
    args.output.mkdir(parents=True, exist_ok=True)
    folder = args.output / KIT_DIR
    assemble(folder, args.binary, bundled, args.source_root, args.platform)
    if args.macos_ad_hoc_sign:
        if args.platform != "macos":
            parser.error("--macos-ad-hoc-sign needs --platform macos")
        exe = str(folder / executable_name("macos"))
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--timestamp=none", exe], check=True)
        subprocess.run(["/usr/bin/codesign", "--verify", "--strict", exe], check=True)
    print(folder)
    if args.zip:
        archive = args.output / archive_name(args.platform, args.arch, args.version)
        zip_folder(folder, archive, args.platform)
        checksum = build_archive.sha256(archive)
        (args.output / (archive.name + ".sha256")).write_text(f"{checksum}  {archive.name}\n", encoding="utf-8", newline="\n")
        print(archive)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
