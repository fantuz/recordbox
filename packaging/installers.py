"""The Windows x64 Setup and macOS disk images published beside the portable archives.

Each installer is built in native CI from the archive that job already smoke-tested,
then exercised natively. That job writes `installer.json` into its smoke evidence:
the installer's and archive's digests, the source commit and the checks it passed.
Release verification binds that evidence to the verified archive and the exact
installer bytes, and checks the installer's file format without running it.
"""
from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import re
import stat
import struct
import sys
import zipfile

from build_archive import PackageError, sha256
from check_advisories import load_json


# Releases before this keep exactly their published assets (archives, helper ZIPs).
FIRST_RELEASE = (0, 11, 5)
# No installer for Windows on Arm, the CUDA 12 builds or Linux (the archives remain).
TARGETS = (("windows", "x86_64"), ("macos", "arm64"), ("macos", "x86_64"))
EVIDENCE = "installer.json"
KINDS = {"windows": "windows-setup", "macos": "macos-dmg"}
# Every check the native job must report as passed, by platform.
CHECKS = {
    "windows": (
        "per_user_install",             # HKCU registration, %LOCALAPPDATA%\Programs, no elevation
        "start_menu_shortcut",          # the Start Menu entry starts the installed recordbox.exe
        "payload_matches_archive",      # every installed file equals the tested ZIP's
        "package_check",                # the installed app's --package-check diagnostics
        "upgrade_in_place",             # over a simulated earlier Setup installation
        "previous_only_file_removed",   # a file only the earlier version had is gone
        "user_data_kept",               # library and settings survive upgrade, refusal and uninstall
        "downgrade_refused",            # the earlier Setup refuses to replace this version
        "repair_reinstall",             # running the same Setup again restores the same payload
        "uninstall_keeps_unrelated_files",
    ),
    "macos": (
        "read_only_mount",              # mounted with -readonly -nobrowse
        "applications_link",            # drag-to-Applications layout
        "app_seal_verified",            # codesign --verify --deep --strict on the mounted app
        "payload_matches_archive",      # mounted app files, bytes and modes equal the ZIP's
    ),
}


def released(version: str) -> bool:
    """Whether release `version` publishes the Windows Setup and macOS disk images."""
    base = re.split(r"[-+]", version, maxsplit=1)[0]
    if not re.fullmatch(r"\d+\.\d+\.\d+", base):
        raise ValueError(f"Not a release version: {version}")
    return tuple(int(part) for part in base.split(".")) >= FIRST_RELEASE


def installer_name(platform: str, architecture: str, version: str) -> str:
    if platform == "windows":
        return f"Recordbox-{version}-windows-{architecture}-setup.exe"
    return f"Recordbox-{version}-macos-{architecture}.dmg"


def release_assets(version: str):
    """(platform, architecture, name) of every installer that release `version` publishes."""
    if released(version):
        for platform, architecture in TARGETS:
            yield platform, architecture, installer_name(platform, architecture, version)


def require(condition, message):
    if not condition:
        raise PackageError(message)


def verify_format(path: Path, platform: str) -> None:
    """Recognize the installer's container without executing or mounting it."""
    size = path.stat().st_size
    with path.open("rb") as stream:
        if platform == "macos":
            # A UDIF image ends with a 512-byte 'koly' trailer.
            require(size > 512, "Expected a UDIF disk image")
            stream.seek(size - 512)
            trailer = stream.read(512)
            require(trailer[:4] == b"koly" and struct.unpack_from(">I", trailer, 8)[0] == 512,
                    "Expected a UDIF disk image")
            return
        header = stream.read(64)
        require(len(header) == 64 and header[:2] == b"MZ", "Expected a PE executable")
        offset = struct.unpack_from("<I", header, 60)[0]
        require(64 <= offset <= size - 24, "Expected a PE executable")
        stream.seek(offset)
        pe = stream.read(24)
        machine = struct.unpack_from("<H", pe, 4)[0]
        flags = struct.unpack_from("<H", pe, 22)[0]
        require(pe[:4] == b"PE\0\0" and flags & 0x2 and not flags & 0x2000, "Expected a PE executable")
        # NSIS stubs are 32-bit x86; an x64 stub is accepted too. Never Arm.
        require(machine in {0x14C, 0x8664}, "Expected an x86 or x64 Setup executable")
        # NSIS places its first header (flags, 0xDEADBEEF, "NullsoftInst") on a 512-byte boundary.
        signature = b"\xef\xbe\xad\xdeNullsoftInst"
        position = 512
        while position + 4 + len(signature) <= size:
            stream.seek(position + 4)
            if stream.read(len(signature)) == signature:
                return
            position += 512
        raise PackageError("Expected an NSIS installer")


def _digest(rows) -> str:
    digest = hashlib.sha256()
    for row in sorted(rows):
        digest.update("\0".join(row).encode("utf-8") + b"\n")
    return digest.hexdigest()


def zip_payload_digest(archive: Path, root: str) -> str:
    """Digest of the regular files under `root` in a ZIP: relative path, mode and SHA-256."""
    rows = []
    with zipfile.ZipFile(archive) as source:
        for member in source.infolist():
            parts = PurePosixPath(member.filename).parts
            require(bool(parts) and parts[0] == root, f"Archive member outside {root}")
            if member.is_dir():
                continue
            mode = member.external_attr >> 16
            require(stat.S_ISREG(mode) or not mode, f"Unsupported archive member {member.filename}")
            digest = hashlib.sha256()
            with source.open(member) as stream:
                while chunk := stream.read(1024 * 1024):
                    digest.update(chunk)
            rows.append(("file", PurePosixPath(*parts[1:]).as_posix(), f"{stat.S_IMODE(mode) & 0o777:04o}",
                         digest.hexdigest()))
    return _digest(rows)


def tree_payload_digest(root: Path) -> str:
    """The same digest for an app folder, such as the app on a mounted disk image.

    Directories are not listed. A symlink is recorded as one, so it never equals a ZIP
    payload (release archives contain no links)."""
    rows = []
    pending = [root]
    while pending:
        directory = pending.pop()
        for path in directory.iterdir():
            member = path.relative_to(root).as_posix()
            mode = path.lstat().st_mode
            if stat.S_ISLNK(mode):
                rows.append(("link", member, "", os.readlink(path)))
            elif stat.S_ISDIR(mode):
                pending.append(path)
            elif stat.S_ISREG(mode):
                rows.append(("file", member, f"{stat.S_IMODE(mode) & 0o777:04o}", sha256(path)))
            else:
                raise PackageError(f"Unsupported file in app bundle: {member}")
    return _digest(rows)


def verify_evidence(path: Path, installer: Path, archive: Path, commit: str, version: str,
                    platform: str, architecture: str, *, require_macos_developer_id: bool = False) -> dict:
    """Bind native installer evidence to these exact installer and archive bytes.

    With `require_macos_developer_id` a disk image must also record a Developer ID signature and an
    accepted, stapled notarization (#315), as its archive must.
    """
    require(path.is_file() and not path.is_symlink(), f"Missing native installer evidence for {installer.name}")
    report = load_json(path)
    require(isinstance(report, dict) and type(report.get("schema")) is int and report["schema"] == 1
            and report.get("kind") == KINDS[platform]
            and report.get("installer") == installer.name and report.get("installer_sha256") == sha256(installer)
            and report.get("archive") == archive.name and report.get("archive_sha256") == sha256(archive)
            and report.get("source_commit") == commit and report.get("version") == version
            and report.get("target") == {"platform": platform, "architecture": architecture},
            f"Native installer evidence does not match {installer.name}, its archive or source")
    checks = report.get("checks")
    require(isinstance(checks, dict) and set(checks) == set(CHECKS[platform])
            and all(value is True for value in checks.values()),
            f"{installer.name} did not pass every native installer check")
    if platform == "macos":
        require(report.get("payload_sha256") == zip_payload_digest(archive, "Recordbox.app"),
                f"The app on the disk image differs from {archive.name}")
        notarization = report.get("notarization")
        if require_macos_developer_id:
            require(report.get("signature") == "developer-id" and isinstance(notarization, dict)
                    and notarization.get("status") == "Accepted" and notarization.get("stapled") is True
                    and isinstance(notarization.get("id"), str)
                    and re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", notarization["id"]),
                    f"{installer.name} has no Developer ID signature with an accepted, stapled notarization")
        else:
            require(notarization is None and report.get("signature") in (None, "unsigned"),
                    f"Unexpected signature evidence for {installer.name} in a release without the Developer ID")
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--released", metavar="VERSION", required=True,
                        help="Exit 0 when this release version publishes installers, 1 when it does not")
    args = parser.parse_args(argv)
    return 0 if released(args.released) else 1


if __name__ == "__main__":
    sys.exit(main())
