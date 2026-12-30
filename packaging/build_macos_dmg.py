#!/usr/bin/env python3
"""Build a drag-to-Applications DMG from an already sealed macOS app.

The input app is never changed, and Gatekeeper settings are never altered. By default
nothing is signed or notarized. With --notarize (Developer ID builds, macos_signing.py)
the verified image is signed, notarized and stapled before it is published. With
--archive the app on the mounted image must also equal that release ZIP's app (files,
bytes and modes); --evidence then records the checks for release verification
(installers.py).
"""
from __future__ import annotations

import argparse
from collections.abc import Callable
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

import installers


Runner = Callable[[tuple[str, ...]], None]
APPLICATIONS = Path("/Applications")
DITTO = "/usr/bin/ditto"
CODESIGN = "/usr/bin/codesign"
HDIUTIL = "/usr/bin/hdiutil"


def run_native(command: tuple[str, ...]) -> None:
    subprocess.run(command, check=True)


def bundle_inventory(root: Path) -> dict[str, tuple[str, int, str]]:
    """Record file bytes, permissions and symlink targets without following links."""
    result: dict[str, tuple[str, int, str]] = {}
    pending = [root]
    while pending:
        directory = pending.pop()
        for path in directory.iterdir():
            member = path.relative_to(root).as_posix()
            mode = path.lstat().st_mode
            if stat.S_ISLNK(mode):
                result[member] = ("symlink", 0, os.readlink(path))
            elif stat.S_ISDIR(mode):
                result[member] = ("directory", stat.S_IMODE(mode), "")
                pending.append(path)
            elif stat.S_ISREG(mode):
                with path.open("rb") as stream:
                    digest = hashlib.file_digest(stream, "sha256").hexdigest()
                result[member] = ("file", stat.S_IMODE(mode), digest)
            else:
                raise ValueError(f"Unsupported file in app bundle: {member}")
    return result


def build_dmg(
    app: Path,
    output: Path,
    *,
    runner: Runner = run_native,
    platform: str = sys.platform,
    archive: Path | None = None,
    evidence: Path | None = None,
    finalize: Callable[[Path], str | None] | None = None,
) -> None:
    if evidence is not None and (archive is None or evidence.exists() or evidence.is_symlink()
                                 or not evidence.parent.is_dir()):
        raise ValueError("Evidence needs --archive and a new evidence path in an existing directory.")
    if platform != "darwin":
        raise ValueError("Building and validating a DMG requires macOS.")
    if app.suffix != ".app" or app.is_symlink() or not app.is_dir():
        raise ValueError("Input must be a real .app directory.")
    if output.suffix != ".dmg" or output.exists() or output.is_symlink():
        raise ValueError("Output must be a new .dmg path.")
    if not output.parent.is_dir():
        raise ValueError("The output directory must already exist.")
    app = app.resolve(strict=True)
    output = output.parent.resolve(strict=True) / output.name
    if output.is_relative_to(app):
        raise ValueError("The disk image cannot be written inside the input app.")

    def verify(bundle: Path) -> None:
        runner((CODESIGN, "--verify", "--deep", "--strict", str(bundle)))

    verify(app)
    expected = bundle_inventory(app)
    # The release ZIP's app as recorded in the archive itself, independent of extraction.
    expected_payload = installers.zip_payload_digest(archive, app.name) if archive is not None else None
    mounted_payload = None
    submission = None
    # The temporary output shares the destination filesystem, so publishing the
    # exact verified image with a hard link is atomic and never overwrites a file.
    tmp = Path(tempfile.mkdtemp(prefix=".recordbox-dmg-", dir=output.parent))
    safe_to_remove = True
    try:
        staging = tmp / "stage"
        staging.mkdir()
        mount = tmp / "mount"
        mount.mkdir()
        image = tmp / "validated.dmg"
        runner((DITTO, "--rsrc", "--extattr", "--acl", str(app), str(staging / app.name)))
        (staging / "Applications").symlink_to(APPLICATIONS, target_is_directory=True)
        runner((HDIUTIL, "create", "-srcfolder", str(staging), "-volname", app.stem,
                "-format", "UDZO", "-ov", str(image)))
        runner((HDIUTIL, "verify", str(image)))

        attached = False
        try:
            runner((HDIUTIL, "attach", "-readonly", "-nobrowse",
                    "-mountpoint", str(mount), str(image)))
            attached = True
            link = mount / "Applications"
            if not link.is_symlink() or link.readlink() != APPLICATIONS:
                raise ValueError("The disk image does not contain an Applications symlink.")
            bundled_app = mount / app.name
            if bundled_app.is_symlink() or not bundled_app.is_dir():
                raise ValueError("The disk image does not contain the expected app.")
            verify(bundled_app)
            if bundle_inventory(bundled_app) != expected:
                raise ValueError("The app on the disk image differs from its input bundle.")
            mounted_payload = installers.tree_payload_digest(bundled_app)
            if expected_payload is not None and mounted_payload != expected_payload:
                raise ValueError(f"The app on the disk image differs from {archive.name}.")
        finally:
            if attached or mount.is_mount():
                safe_to_remove = False
                try:
                    runner((HDIUTIL, "detach", str(mount)))
                except (OSError, subprocess.CalledProcessError) as error:
                    # Do not traverse or remove a mount that could still be active.
                    raise OSError(f"Could not detach {mount}; staging left in {tmp}.") from error
                safe_to_remove = True
        if finalize is not None:
            # Signing and stapling add to the image, not to its file system. A notarizing finalize
            # returns Apple's accepted submission ID for the evidence (#315).
            submission = finalize(image)
            runner((HDIUTIL, "verify", str(image)))
        os.link(image, output)
    finally:
        if safe_to_remove:
            shutil.rmtree(tmp)
    if evidence is not None:
        write_evidence(evidence, app, output, archive, mounted_payload, submission)


def write_evidence(evidence: Path, app: Path, image: Path, archive: Path, payload: str,
                   submission: str | None = None) -> None:
    """Record what this native run verified, for prepare_release.py. With `submission` the image was
    Developer ID signed, notarized under that accepted submission and stapled (macos_signing.notarize_image),
    which release verification requires when the build wanted the Developer ID (#315)."""
    manifest = json.loads((app / "Contents/Resources/runtime-manifest.json").read_text(encoding="utf-8"))
    report = {
        "schema": 1,
        "kind": installers.KINDS["macos"],
        "installer": image.name,
        "installer_sha256": installers.sha256(image),
        "archive": archive.name,
        "archive_sha256": installers.sha256(archive),
        "source_commit": manifest["source"]["commit"],
        "version": manifest["version"],
        "target": {"platform": manifest["target"]["platform"], "architecture": manifest["target"]["architecture"]},
        "payload_sha256": payload,
        # Each was required above before the image was published.
        "checks": {check: True for check in installers.CHECKS["macos"]},
        "signature": "developer-id" if submission else "unsigned",
    }
    if submission:
        report["notarization"] = {"status": "Accepted", "id": submission, "stapled": True}
    with evidence.open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True, help="Already sealed macOS application bundle")
    parser.add_argument("--output", type=Path, required=True, help="New .dmg output path")
    parser.add_argument("--archive", type=Path, help="Release ZIP the app was extracted from; the mounted app must equal it")
    parser.add_argument("--evidence", type=Path, help="New installer.json recording the verified checks (needs --archive)")
    parser.add_argument("--notarize", action="store_true",
                        help="Developer ID sign, notarize and staple the image (identity from RECORDBOX_MACOS_*; see macos_signing.py)")
    args = parser.parse_args(argv)
    try:
        finalize = None
        if args.notarize:
            import macos_signing  # Imports build_archive, which plain DMG builds do not need.
            identity = macos_signing.identity_from(argparse.Namespace(
                macos_developer_id=os.environ.get("RECORDBOX_MACOS_SIGN_ID"),
                macos_team_id=os.environ.get("RECORDBOX_MACOS_TEAM_ID"),
                macos_keychain=os.environ.get("RECORDBOX_MACOS_KEYCHAIN")))
            finalize = lambda image: macos_signing.notarize_image(image, identity)  # noqa: E731
        build_dmg(args.app, args.output, archive=args.archive, evidence=args.evidence, finalize=finalize)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"DMG build failed: {error}\n")
    print(args.output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
