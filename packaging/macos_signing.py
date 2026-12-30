#!/usr/bin/env python3
"""Developer ID signing and notarization for the macOS packages, when the owner has set it up.

CI uses this only after packaging/macos_keychain.sh has created a temporary keychain from the
repository's Apple secrets (docs/BUILD-AND-PACKAGING.md). Without them the packages keep their
ad-hoc seal and nothing here runs.

  sign PATH...       Developer ID sign Mach-O files in place (the helper, before it is packaged
                     twice: in the app and as the standalone ZIP, which must stay identical).
  notarize DIST      Submit the one Recordbox ZIP in DIST, staple the ticket to DIST/Recordbox.app,
                     check Gatekeeper accepts it and rewrite the ZIP and its .sha256 with the ticket.
  pack-input         In the package job: put the tested app binary, rekordbox-db-helper and prolink
                     companion with their SHA-256 and deployment target into one TAR for the signing job.
  unpack-input TAR DEST
                     In the protected signing job, before the keychain exists: check that TAR holds
                     exactly the files its manifest lists, intact, for this architecture and commit, and
                     unpack it into DEST. The manifest is inside the same TAR, so this proves integrity,
                     not provenance: the TAR is trusted because the job downloads this run's own artifact.

The identity comes from --macos-developer-id/--macos-team-id/--macos-keychain or from
RECORDBOX_MACOS_SIGN_ID, RECORDBOX_MACOS_TEAM_ID and RECORDBOX_MACOS_KEYCHAIN.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import uuid
import zipfile

import build_archive
from build_archive import MACOS_STAPLED_TICKET, MacosIdentity, PackageError, run_tool, sha256

# The notarytool credentials stored in the temporary keychain by macos_keychain.sh.
NOTARY_PROFILE = "recordbox-notary"
NOTARY_TIMEOUT_MINUTES = 30
XCRUN = "/usr/bin/xcrun"


# The tested build that the protected signing job repackages (#80). Nothing else may travel.
INPUT_MANIFEST = "signing-input.json"
INPUT_EXECUTABLES = ("recordbox", "rekordbox-db-helper", "prolink-companion/prolink")
INPUT_NAME = re.compile(r"recordbox|rekordbox-db-helper|prolink-companion/[A-Za-z0-9][A-Za-z0-9._-]*")


def pack_input(binary: Path, db_helper: Path, companion: Path, deployment_target: str, arch: str, commit: str,
               output: Path) -> Path:
    """Write the package job's tested macOS build into one TAR with a manifest of its SHA-256."""
    if arch not in {"arm64", "x86_64"} or not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise PackageError("pack-input needs arm64 or x86_64 and a full lowercase commit")
    if not re.fullmatch(r"\d+\.\d+(\.\d+)?", deployment_target):
        raise PackageError("The deployment target must look like 11.0")
    files = {"recordbox": binary, "rekordbox-db-helper": db_helper}
    for name in build_archive.PROLINK_FILES:
        files[f"prolink-companion/{name}"] = companion / name
    payload = {}
    for name, path in files.items():
        if path.is_symlink() or not path.is_file():
            raise PackageError(f"Missing signing input: {name}")
        payload[name] = path.read_bytes()
    manifest = {"schema": 1, "architecture": arch, "source_commit": commit, "deployment_target": deployment_target,
                "files": {name: hashlib.sha256(data).hexdigest() for name, data in sorted(payload.items())}}
    with tarfile.open(output, "x", format=tarfile.PAX_FORMAT) as archive:
        for name, data in [(INPUT_MANIFEST, (json.dumps(manifest, indent=2) + "\n").encode())] + sorted(payload.items()):
            info = tarfile.TarInfo(name)
            info.size, info.mtime, info.mode = len(data), 0, 0o755 if name in INPUT_EXECUTABLES else 0o644
            archive.addfile(info, io.BytesIO(data))
    return output


def unpack_input(archive: Path, destination: Path, arch: str, commit: str, *, github_env: Path | None = None) -> dict:
    """Check that `archive` holds exactly the files its manifest lists, intact, for `arch` and `commit`,
    then unpack it. Integrity only: the manifest travels in the same TAR (#315)."""
    if destination.exists() or destination.is_symlink():
        raise PackageError(f"{destination} already exists")
    contents = {}
    with tarfile.open(archive) as source:
        for info in source.getmembers():
            if not info.isfile() or info.name in contents or not (
                    info.name == INPUT_MANIFEST or INPUT_NAME.fullmatch(info.name)):
                raise PackageError(f"Unexpected or unsafe member in the signing input: {info.name!r}")
            contents[info.name] = source.extractfile(info).read()
    try:
        manifest = json.loads(contents.pop(INPUT_MANIFEST))
    except (KeyError, ValueError):
        raise PackageError("The signing input has no readable manifest") from None
    if not isinstance(manifest, dict) or manifest.get("schema") != 1 or not isinstance(manifest.get("files"), dict):
        raise PackageError("Unexpected signing input manifest")
    if manifest.get("architecture") != arch:
        raise PackageError(f"The signing input was built for another architecture: {manifest.get('architecture')!r}")
    if manifest.get("source_commit") != commit:
        raise PackageError("The signing input comes from another commit")
    target = manifest.get("deployment_target")
    if not isinstance(target, str) or not re.fullmatch(r"\d+\.\d+(\.\d+)?", target):
        raise PackageError("The signing input has no valid deployment target")
    expected = manifest["files"]
    required = {"recordbox", "rekordbox-db-helper"} | {f"prolink-companion/{n}" for n in build_archive.PROLINK_FILES}
    if set(expected) != required or set(contents) != required:
        raise PackageError("Unexpected or missing files in the signing input")
    for name, data in contents.items():
        if hashlib.sha256(data).hexdigest() != expected[name]:
            raise PackageError(f"{name} does not match the tested build")
    destination.mkdir(parents=True)
    for name, data in sorted(contents.items()):
        path = destination / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(data)
        path.chmod(0o755 if name in INPUT_EXECUTABLES else 0o644)
    if github_env is not None:
        with github_env.open("a", encoding="utf-8", newline="\n") as stream:
            stream.write(f"MACOSX_DEPLOYMENT_TARGET={target}\n")
    return manifest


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
    pack = commands.add_parser("pack-input", help="Keep the tested build for the protected signing job")
    pack.add_argument("--binary", type=Path, required=True)
    pack.add_argument("--db-helper", type=Path, required=True)
    pack.add_argument("--prolink-companion", type=Path, required=True)
    pack.add_argument("--deployment-target", required=True)
    pack.add_argument("--arch", required=True)
    pack.add_argument("--source-commit", required=True)
    pack.add_argument("--output", type=Path, required=True)
    unpack = commands.add_parser("unpack-input", help="Check and unpack the tested build in the signing job")
    unpack.add_argument("archive", type=Path)
    unpack.add_argument("destination", type=Path)
    unpack.add_argument("--arch", required=True)
    unpack.add_argument("--source-commit", required=True)
    unpack.add_argument("--github-env", type=Path, help="Append MACOSX_DEPLOYMENT_TARGET to this file")
    args = parser.parse_args(argv)
    try:
        if args.command == "pack-input":
            print(pack_input(args.binary, args.db_helper, args.prolink_companion, args.deployment_target, args.arch,
                             args.source_commit, args.output))
            return 0
        if args.command == "unpack-input":
            manifest = unpack_input(args.archive, args.destination, args.arch, args.source_commit,
                                    github_env=args.github_env)
            print(f"Signing input for {manifest['architecture']} at {manifest['source_commit']}: "
                  f"{len(manifest['files'])} files match the tested build")
            return 0
    except (OSError, ValueError, tarfile.TarError) as error:
        parser.exit(1, f"macOS signing input failed: {error}\n")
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
