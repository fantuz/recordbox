"""Wrap the exact tested standard Windows x64 ZIP in a per-user NSIS installer."""
from __future__ import annotations

import argparse
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))

import prepare_release
from build_archive import PackageError, sha256

# Only the CI upgrade check's simulated earlier Setup installs this file. A newer Setup
# must remove it, as it would remove any file a later release no longer ships.
UPGRADE_TEST_FILE = "upgrade-test-previous-only.txt"


def compiler(explicit):
    if explicit is not None:
        if not explicit.is_file():
            raise PackageError("Explicit makensis path is not a file")
        return str(explicit.resolve())
    found = shutil.which("makensis")
    if found:
        return str(Path(found).resolve())
    for env in ("ProgramFiles(x86)", "ProgramFiles"):
        if os.environ.get(env):
            found = Path(os.environ[env]) / "NSIS" / "makensis.exe"
            if found.is_file():
                return str(found.resolve())
    raise PackageError("NSIS is required; install it or supply --makensis")


def check_version(version):
    if (not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)
            or any(int(part) > 65535 for part in version.split("."))
            or len(version) > 17 or any(str(int(part)) != part for part in version.split("."))):
        raise PackageError("Expected a stable Windows-compatible MAJOR.MINOR.PATCH version")


def previous_version(version):
    """An earlier version for the CI upgrade check: the previous patch, minor or major."""
    check_version(version)
    major, minor, patch = (int(part) for part in version.split("."))
    if patch:
        return f"{major}.{minor}.{patch - 1}"
    if minor:
        return f"{major}.{minor - 1}.0"
    if major:
        return f"{major - 1}.0.0"
    raise PackageError("0.0.0 has no earlier version")


def payload_paths(manifest):
    found = set()
    for row in manifest["files"]:
        value = row["path"]
        if not isinstance(value, str):
            raise PackageError("Invalid installer payload path")
        path = PurePosixPath(value)
        if (str(path) != value or path.is_absolute()
                or not path.parts or any(
                    not re.fullmatch(r"[A-Za-z0-9_.+ -]+", part)
                    or part in {".", ".."} or part.endswith((" ", "."))
                    for part in path.parts)
                or value.casefold() in {"uninstall.exe", "runtime-manifest.json"}
                or value.casefold() in found):
            raise PackageError("Unsafe or reserved installer payload path")
        found.add(value.casefold())
    return ["runtime-manifest.json", *(row["path"] for row in manifest["files"])]


def compiler_file_source(path, path_type=Path):
    # The NSIS compiler reads host paths. Installation destinations below are
    # Windows paths even when makensis itself is running on another OS.
    return str(path_type("payload").joinpath(*path.parts))


def stage_script(directory, bundle, manifest, version, extra=None):
    files = payload_paths(manifest)
    # Copy packaged bytes as-is, including all redistribution notices.
    payload = directory / "payload"
    shutil.copytree(bundle, payload)
    for name, data in (extra or {}).items():
        if name.casefold() in {f.casefold() for f in files} or "/" in name:
            raise PackageError("Extra upgrade-check file collides with the payload")
        (payload / name).write_bytes(data)
        files.append(name)
    folders = sorted(
        {parent.as_posix() for name in files for parent in PurePosixPath(name).parents if parent.parts},
        key=lambda value: (value.count("/"), value),
    )
    install_lines = []
    for name in files:
        p = PurePosixPath(name)
        parent = "" if not p.parent.parts else "\\" + str(p.parent).replace("/", "\\")
        install_lines += [
            f'  SetOutPath "$INSTDIR{parent}"',
            f'  File "{compiler_file_source(p)}"',
            '  IfErrors install_failed',
        ]
    uninstall_guard = [f'  !insertmacro CheckNoReparse "$INSTDIR\\{folder.replace("/", chr(92))}" unsafe_install'
                       for folder in folders]
    uninstall_lines = []
    # Fail on an in-use executable before deleting its DLLs or notices.
    remove = ["recordbox.exe", *(name for name in files if name != "recordbox.exe")]
    for name in remove:
        target = "$INSTDIR\\" + name.replace("/", "\\")
        uninstall_lines += [f'  Delete "{target}"', '  IfErrors uninstall_failed']
    uninstall_lines += [
        f'  RMDir "$INSTDIR\\{folder.replace("/", chr(92))}"' for folder in reversed(folders)
    ]
    template = (Path(__file__).with_name("installer.nsi")).read_text(encoding="utf-8")
    script = directory / "setup.nsi"
    script.write_text(template.replace("@VERSION@", version)
                      .replace("@INSTALL_FILES@", "\n".join(install_lines))
                      .replace("@UNINSTALL_GUARD@", "\n".join(uninstall_guard))
                      .replace("@UNINSTALL_FILES@", "\n".join(uninstall_lines)), encoding="utf-8")
    return script


def build(archive, smoke, commit, version, digest, output, makensis, upgrade_test=False):
    """Build the release Setup, or with upgrade_test the CI upgrade check's earlier Setup.

    The upgrade-check Setup registers as previous_version(version) and installs one extra
    file. It wraps the same verified payload and is never a release asset."""
    check_version(version)
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise PackageError("Expected a full source commit and SHA-256")
    if archive.name != f"Recordbox-{version}-windows-x86_64.zip" or sha256(archive) != digest:
        raise PackageError("Wrong standard Windows x64 ZIP or archive checksum")
    output.mkdir(parents=True, exist_ok=True)
    installed = previous_version(version) if upgrade_test else version
    extra = {UPGRADE_TEST_FILE: f"Installed by the Recordbox {installed} upgrade-check Setup.\n".encode()} if upgrade_test else None
    target = output / (f"Recordbox-{installed}-upgrade-test-setup.exe" if upgrade_test
                       else f"Recordbox-{version}-windows-x86_64-setup.exe")
    checksum = target.with_name(target.name + ".sha256")
    if any(p.exists() or p.is_symlink() for p in (target, checksum)):
        raise PackageError("Installer output already exists")
    with tempfile.TemporaryDirectory(prefix=".recordbox-setup-", dir=output) as staging:
        stage = Path(staging).resolve()
        manifest = prepare_release.verify_package(archive, stage / "archive", ROOT,
                                                  version, commit, "windows", "x86_64")
        prepare_release.verify_smoke(smoke, archive, manifest, commit, "windows")
        stage_script(stage, stage / "archive" / archive.stem, manifest, installed, extra)
        verbosity = "/V2" if os.name == "nt" else "-V2"
        subprocess.run([compiler(makensis), verbosity, "setup.nsi"], cwd=stage, check=True, timeout=600)
        setup = stage / "Recordbox-setup.exe"
        with setup.open("rb") as f:
            if f.read(2) != b"MZ":
                raise PackageError("NSIS did not produce a Windows executable")
        expected = sha256(setup)
        # Do not truncate existing output even if another build starts concurrently.
        with setup.open("rb") as source, target.open("xb") as result:
            shutil.copyfileobj(source, result)
        with checksum.open("x", encoding="utf-8", newline="\n") as result:
            result.write(f"{expected}  {target.name}\n")
    return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--smoke-dir", type=Path, required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--archive-sha256", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--makensis", type=Path)
    parser.add_argument("--upgrade-test", action="store_true",
                        help="Build the CI upgrade check's earlier Setup (previous version, one extra file), not a release asset")
    args = parser.parse_args()
    try:
        result = build(args.archive, args.smoke_dir, args.source_commit, args.version,
                       args.archive_sha256, args.output, args.makensis, args.upgrade_test)
    except (OSError, ValueError, PackageError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Installer not built: {error}\n")
    print(result)


if __name__ == "__main__":
    main()
