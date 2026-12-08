"""Repackage a validated standard Linux x86-64 Recordbox archive as a .deb."""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile

from build_archive import PackageError, read_release_version, sha256, version_tuple
from prepare_release import require, verify_package

ROOT = Path(__file__).resolve().parents[1]
GLIBC_BASELINE = "2.35"  # Same as the standard Ubuntu 22.04 archive build.
SYSTEM_LIBRARIES = {
    "ld-linux-x86-64.so.2": "libc6",
    "libc.so.6": "libc6",
    "libdl.so.2": "libc6",
    "libm.so.6": "libc6",
    "libpthread.so.0": "libc6",
    "librt.so.1": "libc6",
    "libgcc_s.so.1": "libgcc-s1",
    "libasound.so.2": "libasound2t64 | libasound2",
    "libcrypto.so.3": "libssl3t64 | libssl3",
    "libssl.so.3": "libssl3t64 | libssl3",
    "libudev.so.1": "libudev1",
}
# These libraries are loaded at runtime, depending on the desktop/backend.
RECOMMENDS = (
    "libgl1", "libegl1", "libx11-6", "libx11-xcb1", "libxcursor1", "libxi6",
    "libxkbcommon0", "libxkbcommon-x11-0", "libwayland-client0", "libwayland-cursor0",
    "libwayland-egl1", "libvulkan1", "xdg-desktop-portal",
)
LAUNCHER = b'#!/bin/sh\nexec /usr/lib/recordbox/recordbox "$@"\n'
DESKTOP_ENTRY = b"""[Desktop Entry]
Type=Application
Name=Recordbox
Comment=Local DJ library and set preparation
Exec=/usr/bin/recordbox
Icon=recordbox
Terminal=false
Categories=AudioVideo;Audio;
"""


def package_dependencies(manifest):
    runtime = manifest.get("runtime")
    abi = manifest["target"].get("abi_versions")
    require(isinstance(runtime, dict) and isinstance(abi, dict),
            "Missing audited Linux runtime requirements")
    require(set(abi) == {"GLIBC"} and isinstance(abi["GLIBC"], str)
            and re.fullmatch(r"[0-9]+(?:\.[0-9]+)+", abi["GLIBC"])
            and version_tuple(abi["GLIBC"]) <= version_tuple(GLIBC_BASELINE),
            f"Archive does not fit the supported glibc {GLIBC_BASELINE} Linux ABI")
    libraries = runtime.get("system_dependencies")
    require(isinstance(libraries, list) and libraries
            and all(isinstance(name, str) and name in SYSTEM_LIBRARIES for name in libraries),
            "Archive has missing or unreviewed Linux system libraries")
    dependencies = sorted({SYSTEM_LIBRARIES[name] for name in libraries} - {"libc6"})
    return ", ".join([f"libc6 (>= {GLIBC_BASELINE})", *dependencies])


def write_file(path: Path, content: bytes, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as output:
        output.write(content)
    path.chmod(mode)


def build_debian_package(archive: Path, source: Path, source_commit: str,
                         archive_sha256: str, output: Path) -> tuple[Path, Path]:
    version = read_release_version(source)
    require(re.fullmatch(r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}", version),
            "Debian package requires a stable three-part VERSION")
    require(re.fullmatch(r"[0-9a-f]{40}", source_commit), "Expected a full source commit SHA")
    require(re.fullmatch(r"[0-9a-f]{64}", archive_sha256), "Expected the validated archive SHA-256")
    bundle_name = f"Recordbox-{version}-linux-x86_64"
    require(archive.name == f"{bundle_name}.tar.gz" and archive.is_file() and not archive.is_symlink(),
            "Expected the standard (non-CUDA) Linux x86_64 TAR.GZ archive")
    require(0 < archive.stat().st_size <= 1024**3, "Input archive is empty or oversized")

    output.mkdir(parents=True, exist_ok=True)
    deb = output / f"Recordbox-{version}-linux-amd64.deb"
    checksum = output / f"{deb.name}.sha256"
    require(not (deb.exists() or deb.is_symlink() or checksum.exists() or checksum.is_symlink()),
            "Output already exists; use a fresh output directory")
    with tempfile.TemporaryDirectory(prefix=".recordbox-deb-", dir=output) as temporary:
        work = Path(temporary)
        # Take a private snapshot before opening it for verification and extraction.
        staged_archive = work / archive.name
        shutil.copyfile(archive, staged_archive)
        require(sha256(staged_archive) == archive_sha256, "Archive SHA-256 does not match the validated input")
        extracted = work / "archive"
        # Use the release's full provenance, member/type/mode, runtime file hash,
        # and CPU architecture verifier. It never executes the packaged binary.
        manifest = verify_package(staged_archive, extracted, source, version, source_commit, "linux", "x86_64")
        require(manifest["target"].get("stems") == "vulkan", "Expected the standard Vulkan/CPU build")
        dependencies = package_dependencies(manifest)

        stage = work / "stage"
        bundled = stage / "usr/lib/recordbox"
        bundled.parent.mkdir(parents=True)
        (extracted / bundle_name).rename(bundled)
        write_file(stage / "usr/bin/recordbox", LAUNCHER, 0o755)
        write_file(stage / "usr/share/applications/recordbox.desktop", DESKTOP_ENTRY)
        icon = source / "app/assets/brand/recordbox-icon-512.png"
        write_file(stage / "usr/share/icons/hicolor/512x512/apps/recordbox.png", icon.read_bytes())
        write_file(
            stage / "usr/share/doc/recordbox/copyright",
            b"Recordbox application source license:\n\n"
            + (bundled / "LICENSE.txt").read_bytes()
            + b"\n\nAdditional component notices and licenses are shipped in /usr/lib/recordbox.\n",
        )
        installed_bytes = sum(p.stat().st_size for p in (stage / "usr").rglob("*") if p.is_file())
        control = (
            "Package: recordbox\n"
            f"Version: {version}\n"
            "Section: sound\n"
            "Priority: optional\n"
            "Architecture: amd64\n"
            "Maintainer: Recordbox project <7545138+fantuz@users.noreply.github.com>\n"
            f"Installed-Size: {(installed_bytes + 1023) // 1024}\n"
            f"Depends: {dependencies}\n"
            f"Recommends: {', '.join(RECOMMENDS)}\n"
            "Homepage: https://github.com/fantuz/recordbox\n"
            "Description: local DJ library and set preparation\n"
            " Organize and analyze local tracks, prepare DJ sets, and export to compatible USB libraries.\n"
        )
        write_file(stage / "DEBIAN/control", control.encode())
        # Independent of umask, preserve the archive's executable/file modes and
        # make directories publicly accessible in the installed package.
        for directory in [stage, *(p for p in stage.rglob("*") if p.is_dir())]:
            directory.chmod(0o755)
        candidate = work / deb.name
        if shutil.which("dpkg-deb") is None:
            raise PackageError("dpkg-deb is required to build a Debian package")
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(stage), str(candidate)],
                       check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=180)
        candidate.chmod(0o644)
        candidate_checksum = work / checksum.name
        write_file(candidate_checksum, f"{sha256(candidate)}  {deb.name}\n".encode())
        # An atomic, no-clobber link exposes only finished files to the caller.
        os.link(candidate, deb)
        try:
            os.link(candidate_checksum, checksum)
        except OSError:
            deb.unlink()
            raise
    return deb, checksum


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--source-root", type=Path, default=ROOT,
                        help="Checkout corresponding to the validated archive")
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--sha256", required=True, help="SHA-256 from trusted release validation")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        paths = build_debian_package(args.archive, args.source_root, args.source_commit, args.sha256, args.output)
    except subprocess.CalledProcessError as exc:
        parser.exit(1, f"Debian package failed: {exc.stderr.decode(errors='replace')}\n")
    except (OSError, ValueError, tarfile.TarError, subprocess.TimeoutExpired) as exc:
        parser.exit(1, f"Debian package failed: {exc}\n")
    for path in paths:
        print(path)


if __name__ == "__main__":
    main()
