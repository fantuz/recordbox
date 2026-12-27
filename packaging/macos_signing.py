#!/usr/bin/env python3
"""Developer ID signing and notarization for the macOS packages, when the owner has set it up.

CI uses this only after packaging/macos_keychain.sh has created a temporary keychain from the
repository's Apple secrets (docs/BUILD-AND-PACKAGING.md). Without them the packages keep their
ad-hoc seal and nothing here runs.

  sign PATH...       Developer ID sign Mach-O files in place (the helper, before it is packaged
                     twice: in the app and as the standalone ZIP, which must stay identical).
  notarize DIST      Submit the one Recordbox ZIP in DIST, staple the ticket to DIST/Recordbox.app,
                     check Gatekeeper accepts it and rewrite the ZIP and its .sha256 with the ticket.

The identity comes from --macos-developer-id/--macos-team-id/--macos-keychain or from
RECORDBOX_MACOS_SIGN_ID, RECORDBOX_MACOS_TEAM_ID and RECORDBOX_MACOS_KEYCHAIN.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid
import zipfile

import build_archive
from build_archive import MACOS_STAPLED_TICKET, MacosIdentity, PackageError, run_tool, sha256

# The notarytool credentials stored in the temporary keychain by macos_keychain.sh.
NOTARY_PROFILE = "recordbox-notary"
NOTARY_TIMEOUT_MINUTES = 30
XCRUN = "/usr/bin/xcrun"


def add_identity_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--macos-developer-id", metavar="SHA1", default=os.environ.get("RECORDBOX_MACOS_SIGN_ID"))
    parser.add_argument("--macos-team-id", default=os.environ.get("RECORDBOX_MACOS_TEAM_ID"))
    parser.add_argument("--macos-keychain", type=Path, default=os.environ.get("RECORDBOX_MACOS_KEYCHAIN"))


def identity_from(args: argparse.Namespace) -> MacosIdentity:
    if not (args.macos_developer_id and args.macos_team_id and args.macos_keychain):
        raise PackageError("A Developer ID identity, its team ID and the temporary keychain are required")
    return MacosIdentity(args.macos_developer_id, args.macos_team_id, Path(args.macos_keychain))


def submit(path: Path, identity: MacosIdentity, *, run=subprocess.run) -> str:
    """Upload `path` to Apple's notary service, wait for the verdict and return the accepted submission ID."""
    command = [XCRUN, "notarytool", "submit", str(path), "--keychain-profile", NOTARY_PROFILE,
               "--keychain", str(identity.keychain), "--wait", "--timeout", f"{NOTARY_TIMEOUT_MINUTES}m",
               "--output-format", "json"]
    # Progress goes to stderr, which stays in the job log; the verdict is JSON on stdout.
    result = run(command, stdout=subprocess.PIPE, text=True, check=False, timeout=NOTARY_TIMEOUT_MINUTES * 60 + 120)
    try:
        response = json.loads(result.stdout)
        submission = str(uuid.UUID(str(response.get("id"))))
    except (ValueError, TypeError, AttributeError):
        raise PackageError(f"notarytool returned no submission (exit {result.returncode}): {result.stdout.strip()[:500]}") from None
    if result.returncode or response.get("status") != "Accepted":
        # Apple's log names each rejected file and the reason.
        log = run([XCRUN, "notarytool", "log", submission, "--keychain-profile", NOTARY_PROFILE,
                   "--keychain", str(identity.keychain)], stdout=subprocess.PIPE, text=True, check=False, timeout=300)
        print(log.stdout, file=sys.stderr)
        raise PackageError(f"Apple did not accept notarization submission {submission}: {response.get('status')!r}")
    print(f"Apple accepted notarization submission {submission} for {path.name}", file=sys.stderr)
    return submission


def zip_entries(archive: Path) -> dict[str, tuple[int, str]]:
    with zipfile.ZipFile(archive) as source:
        return {entry.filename: (entry.external_attr >> 16, sha256_bytes(source.read(entry)))
                for entry in source.infolist()}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def notarize_archive(dist: Path, identity: MacosIdentity, *, run=subprocess.run) -> dict:
    """Notarize the Developer ID signed bundle and ZIP that build_archive.py left in `dist`."""
    archives = sorted(dist.glob("*.zip"))
    bundle = dist / "Recordbox.app"
    if len(archives) != 1 or not bundle.is_dir() or bundle.is_symlink():
        raise PackageError("Expected one macOS ZIP and its Recordbox.app in the output folder")
    archive = archives[0]
    sidecar = dist / (archive.name + ".sha256")
    if not sidecar.is_file() or sidecar.read_text(encoding="utf-8") != f"{sha256(archive)}  {archive.name}\n":
        raise PackageError("The macOS ZIP does not match its checksum file")
    manifest = json.loads((bundle / "Contents/Resources/runtime-manifest.json").read_text(encoding="utf-8"))
    if manifest.get("distribution") != build_archive.MACOS_DEVELOPER_ID_DISTRIBUTION:
        raise PackageError("Only a bundle packaged with --macos-developer-id can be notarized")
    if (bundle / MACOS_STAPLED_TICKET).exists():
        raise PackageError("The bundle already has a stapled ticket")
    before = zip_entries(archive)
    kind, cdhash = build_archive.verify_macos_signature(bundle, identity)
    if kind != "developer-id":
        raise PackageError("The bundle is not Developer ID signed")
    # The ZIP holds exactly the signed bundle, so Apple sees the bytes that ship.
    staged = archive.with_name(f".{archive.name}.check")
    build_archive.archive_bundle(bundle, staged, "macos")
    try:
        if zip_entries(staged) != before:
            raise PackageError("The macOS ZIP differs from its bundle")
    finally:
        staged.unlink(missing_ok=True)

    submission = submit(archive, identity, run=run)
    run_tool(XCRUN, "stapler", "staple", str(bundle))
    ticket_path = bundle / MACOS_STAPLED_TICKET
    if ticket_path.is_symlink() or not ticket_path.is_file():
        raise PackageError(f"stapler wrote no {MACOS_STAPLED_TICKET}")
    # The ticket is outside the seal; give it the archive's ordinary data mode.
    ticket_path.chmod(0o644)
    run_tool(XCRUN, "stapler", "validate", str(bundle))
    if build_archive.verify_macos_signature(bundle, identity) != ("developer-id", cdhash):
        raise PackageError("Stapling changed the signed executable")
    run_tool("/usr/bin/codesign", "--verify", "--deep", "--strict", str(bundle))
    assessment = run_tool("/usr/sbin/spctl", "--assess", "--type", "execute", "--verbose=4", str(bundle))
    if "source=Notarized Developer ID" not in assessment:
        raise PackageError(f"Gatekeeper does not accept the notarized app: {assessment.strip()}")

    stapled = archive.with_name(f".{archive.name}.stapled")
    build_archive.archive_bundle(bundle, stapled, "macos")
    after = zip_entries(stapled)
    ticket = f"Recordbox.app/{MACOS_STAPLED_TICKET}"
    if set(after) - set(before) != {ticket} or any(after[name] != before[name] for name in before):
        stapled.unlink(missing_ok=True)
        raise PackageError("Stapling changed more than the ticket")
    stapled.replace(archive)
    checksum = sha256(archive)
    sidecar.write_text(f"{checksum}  {archive.name}\n", encoding="utf-8", newline="\n")
    return {"status": "Accepted", "id": submission, "stapled": True, "archive": archive.name,
            "archive_sha256": checksum, "cdhash": cdhash}


def notarize_image(image: Path, identity: MacosIdentity, *, run=subprocess.run) -> str:
    """Sign, notarize and staple a disk image whose app is already notarized (build_macos_dmg.py)."""
    run_tool("/usr/bin/codesign", "--force", "--sign", identity.fingerprint, "--keychain", str(identity.keychain),
             "--timestamp", "--identifier", "io.github.adamsardo.recordbox.disk-image", str(image))
    build_archive.verify_macos_developer_id(image, identity)
    submission = submit(image, identity, run=run)
    run_tool(XCRUN, "stapler", "staple", str(image))
    run_tool(XCRUN, "stapler", "validate", str(image))
    build_archive.verify_macos_developer_id(image, identity)
    return submission


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    sign = commands.add_parser("sign", help="Developer ID sign Mach-O files in place")
    sign.add_argument("paths", nargs="+", type=Path)
    notarize = commands.add_parser("notarize", help="Notarize, staple and re-zip the packaged app")
    notarize.add_argument("dist", type=Path)
    notarize.add_argument("--evidence", type=Path, help="Write the accepted submission to this new JSON file")
    for command in (sign, notarize):
        add_identity_arguments(command)
    args = parser.parse_args(argv)
    if sys.platform != "darwin":
        parser.exit(1, "Developer ID signing needs macOS\n")
    try:
        identity = identity_from(args)
        if args.command == "sign":
            for path in args.paths:
                if path.is_symlink() or not path.is_file():
                    raise PackageError(f"Not a regular file: {path}")
                build_archive.macos_codesign(path, identity)
                print(path)
        else:
            result = notarize_archive(args.dist, identity)
            if args.evidence is not None:
                with args.evidence.open("x", encoding="utf-8", newline="\n") as stream:
                    json.dump(result, stream, indent=2)
                    stream.write("\n")
            print(json.dumps(result, indent=2))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"macOS signing failed: {error}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
