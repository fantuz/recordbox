"""Developer ID signing and notarization (#80), with Apple's tools replaced by stand-ins.

Hosted CI has no Apple identity, so these tests check what the packaging scripts ask codesign,
notarytool, stapler and spctl to do, and how they react to each answer.
"""
from __future__ import annotations

import json
from pathlib import Path
import plistlib
import subprocess
import unittest
from unittest.mock import patch
import zipfile

import build_archive as package
import macos_signing
import prepare_release as release
import smoke_app
import test_archives

FINGERPRINT = "0123456789ABCDEF0123456789ABCDEF01234567"
TEAM = "ABCDE12345"
CDHASH = "c0" * 20
SUBMISSION = "2f8f6a4e-7a7e-4c1b-9a0e-3d6c1f1b2a77"


def signed_entitlements(args) -> bytes | None:
    """The entitlements file a codesign call passes, read as codesign would embed it."""
    if "--entitlements" not in args:
        return None
    return Path(args[args.index("--entitlements") + 1]).read_bytes()


def entitlements_shown(path: Path, embedded: bytes | None) -> str:
    """`codesign --display --entitlements - --xml`: the stderr line, then the XML (nothing if none)."""
    return f"Executable={path}/Contents/MacOS/recordbox\n" + (embedded.decode() if embedded else "")


class FakeApple:
    """codesign, stapler and spctl for one test, recording every call."""

    def __init__(self, *, team=TEAM, runtime=True, gatekeeper="accepted\nsource=Notarized Developer ID\n"):
        self.calls = []
        self.team, self.runtime, self.gatekeeper = team, runtime, gatekeeper
        self.entitlements = {}

    def __call__(self, tool, *args, input=None):
        self.calls.append((tool, *args))
        path = Path(args[-1])
        if tool == "/usr/bin/codesign" and args[:2] == ("--display", "--entitlements"):
            return entitlements_shown(path, self.entitlements.get(path))
        if tool == "/usr/bin/codesign" and args[0] == "--force":
            self.entitlements[path] = signed_entitlements(args)
            if path.suffix == ".app":
                seal = path / package.MACOS_SEAL
                seal.parent.mkdir(exist_ok=True)
                seal.write_text(package.sha256(path / "Contents/Resources/runtime-manifest.json"))
                path = path / package.MACOS_ENTRYPOINT
            with path.open("ab") as binary:
                binary.write(b" signed by " + args[2].encode())
            return ""
        if tool == "/usr/bin/codesign" and args[0] == "--verify":
            if path.suffix == ".app" and (path / package.MACOS_SEAL).read_text() != package.sha256(path / "Contents/Resources/runtime-manifest.json"):
                raise package.PackageError("A sealed resource changed")
            return ""
        if tool == "/usr/bin/codesign" and args[0] == "--display":
            flags = "flags=0x10000(runtime)" if self.runtime else "flags=0x0(none)"
            return (f"Executable={path}/Contents/MacOS/recordbox\nCodeDirectory v=20500 size=1 {flags} hashes=1+7\n"
                    f"CDHash={CDHASH}\nAuthority=Developer ID Application: Example Maintainer ({self.team})\n"
                    "Authority=Developer ID Certification Authority\nAuthority=Apple Root CA\n"
                    f"Timestamp=25 Dec 2026 at 10:00:00\nTeamIdentifier={self.team}\n")
        if tool == macos_signing.XCRUN and args[:2] == ("stapler", "staple"):
            (path / package.MACOS_STAPLED_TICKET).write_bytes(b"notarization ticket")
            return ""
        if tool == macos_signing.XCRUN and args[:2] == ("stapler", "validate"):
            return "The validate action worked!\n"
        if tool == "/usr/sbin/spctl":
            return f"{path}: {self.gatekeeper}"
        raise AssertionError(f"Unexpected tool call: {tool} {args}")

    def signed(self, suffix):
        """Signing calls for a path ending in `suffix` (build_archive signs in a staging folder)."""
        return [call for call in self.calls if call[:2] == ("/usr/bin/codesign", "--force")
                and Path(call[-1]).as_posix().endswith(suffix)]


def notary(status="Accepted", returncode=0):
    calls = []

    def run(command, **kwargs):
        calls.append(command)
        if command[2] == "log":
            return subprocess.CompletedProcess(command, 0, '{"issues": [{"message": "fixture"}]}')
        return subprocess.CompletedProcess(command, returncode, json.dumps({"id": SUBMISSION, "status": status}))
    return run, calls


class DeveloperIdPackagingTests(unittest.TestCase):
    setUp = test_archives.Archives.setUp
    build = test_archives.Archives.build
    add_db_helper_sources = test_archives.Archives.add_db_helper_sources

    def identity(self):
        return package.MacosIdentity(FINGERPRINT, TEAM, self.root / "signing.keychain-db")

    def companion(self):
        companion = self.root / "prolink-build"
        companion.mkdir()
        for name in package.PROLINK_FILES:
            (companion / name).write_bytes(name.encode())
        return companion

    def signed_build(self, apple):
        helper = self.add_db_helper_sources()
        with patch.object(package, "run_tool", side_effect=apple):
            result = self.build(macos_identity=self.identity(), db_helper=helper, prolink_companion=self.companion())
        return result, helper

    def test_identity_needs_a_certificate_sha1_team_and_absolute_keychain(self):
        for values in (("abc", TEAM, Path("/k")), (FINGERPRINT, "team", Path("/k")), (FINGERPRINT, TEAM, Path("k"))):
            with self.subTest(values=values), self.assertRaisesRegex(package.PackageError, "Developer ID identity"):
                package.MacosIdentity(*values)
        requirement = self.identity().requirement
        self.assertIn(f'certificate leaf = H"{FINGERPRINT}"', requirement)
        self.assertIn(f'certificate leaf[subject.OU] = "{TEAM}"', requirement)

    def test_developer_id_seals_every_executable_but_keeps_the_presigned_helper(self):
        apple = FakeApple()
        result, helper = self.signed_build(apple)
        bundle = Path(result["bundle"])
        identity = self.identity()
        expected = ("--sign", FINGERPRINT, "--keychain", str(identity.keychain), "--options", "runtime", "--timestamp")
        entitlements = ("--entitlements", str(package.MACOS_ENTITLEMENTS))
        # Only the app bundle carries the Apple Events entitlement (#315); the companion sends none.
        for suffix, extra in (("Recordbox.app/Contents/Resources/extras/prolink/prolink", ()),
                              ("/Recordbox.app", entitlements)):
            with self.subTest(path=suffix):
                [call] = apple.signed(suffix)
                self.assertEqual(call[2:-1], expected + extra)
        self.assertIn(("/usr/bin/codesign", "--display", "--entitlements", "-", "--xml", str(Path(apple.signed("/Recordbox.app")[0][-1]))),
                      apple.calls)
        # The helper was signed once before packaging; the app and the standalone ZIP share it.
        packaged_helper = bundle / "Contents/Resources/extras/rekordbox-db-helper/rekordbox-db-helper"
        self.assertEqual(apple.signed("extras/rekordbox-db-helper/rekordbox-db-helper"), [])
        self.assertEqual(packaged_helper.read_bytes(), helper.read_bytes())
        self.assertIn(("/usr/bin/codesign", "--verify", "--strict", f"-R={identity.requirement}", str(helper)), apple.calls)
        self.assertFalse(any("-" == call[3] for call in apple.calls if call[1:3] == ("--force", "--sign")))
        manifest = result["manifest"]
        self.assertEqual(manifest["distribution"], package.MACOS_DEVELOPER_ID_DISTRIBUTION)
        listed = {row["path"] for row in manifest["files"]}
        self.assertTrue(package.distribution_signature_files(manifest["distribution"], "macos").isdisjoint(listed))
        self.assertIn("Developer ID", (bundle / "Contents/Resources/DISTRIBUTION.txt").read_text())
        self.assertFalse((bundle / package.MACOS_STAPLED_TICKET).exists())

    def test_signature_choices_and_platforms_are_exclusive(self):
        with self.assertRaisesRegex(package.PackageError, "either an ad-hoc or a Developer ID"):
            self.build(macos_ad_hoc_sign=True, macos_identity=self.identity())
        with self.assertRaisesRegex(package.PackageError, "only supported on macOS"):
            self.build(platform="linux", architecture="x86_64", macos_identity=self.identity())

    def test_an_unsigned_helper_is_refused_before_anything_is_written(self):
        helper = self.add_db_helper_sources()

        def reject_helper(tool, *args, input=None):
            if args[-1] == str(helper):
                raise package.PackageError("code object is not signed at all")
            return FakeApple()(tool, *args)
        with patch.object(package, "run_tool", side_effect=reject_helper), \
             self.assertRaisesRegex(package.PackageError, "not signed"):
            self.build(macos_identity=self.identity(), db_helper=helper)
        self.assertFalse(self.output.exists())

    def test_signature_verification_names_the_kind_and_checks_the_identity(self):
        bundle = self.root / "Recordbox.app"
        (bundle / package.MACOS_SEAL).parent.mkdir(parents=True)
        (bundle / package.MACOS_SEAL).touch()
        (bundle / "Contents/Resources").mkdir()
        (bundle / "Contents/Resources/runtime-manifest.json").write_text("{}")
        (bundle / package.MACOS_SEAL).write_text(package.sha256(bundle / "Contents/Resources/runtime-manifest.json"))
        with patch.object(package, "run_tool", side_effect=FakeApple()):
            self.assertEqual(package.verify_macos_signature(bundle), ("developer-id", CDHASH))
            self.assertEqual(package.verify_macos_signature(bundle, self.identity()), ("developer-id", CDHASH))
            with self.assertRaisesRegex(package.PackageError, "Expected an ad-hoc"):
                package.verify_macos_ad_hoc_signature(bundle)
        for apple in (FakeApple(team="ZZZZZ99999"), FakeApple(runtime=False)):
            with patch.object(package, "run_tool", side_effect=apple), \
                 self.assertRaisesRegex(package.PackageError, "Developer ID one with the hardened runtime"):
                package.verify_macos_signature(bundle, self.identity())
        with patch.object(package, "run_tool", side_effect=FakeApple(runtime=False)), \
             self.assertRaisesRegex(package.PackageError, "hardened runtime"):
            package.verify_macos_signature(bundle)

    def notarize(self, apple, status="Accepted"):
        run, calls = notary(status)
        with patch.object(package, "run_tool", side_effect=apple), patch.object(macos_signing, "run_tool", side_effect=apple):
            return macos_signing.notarize_archive(self.output, self.identity(), run=run), calls

    def test_notarization_staples_the_ticket_and_rewrites_only_that_into_the_zip(self):
        apple = FakeApple()
        result, _ = self.signed_build(apple)
        archive = Path(result["archive"])
        with zipfile.ZipFile(archive) as before:
            original = {name: before.read(name) for name in before.namelist()}
        evidence, calls = self.notarize(apple)
        self.assertEqual(calls[0][:4], [macos_signing.XCRUN, "notarytool", "submit", str(archive)])
        self.assertIn("--wait", calls[0])
        self.assertEqual(evidence, {"status": "Accepted", "id": SUBMISSION, "stapled": True, "archive": archive.name,
                                    "archive_sha256": package.sha256(archive), "cdhash": CDHASH})
        self.assertEqual(Path(str(archive) + ".sha256").read_text(), f"{package.sha256(archive)}  {archive.name}\n")
        with zipfile.ZipFile(archive) as after:
            stapled = {name: after.read(name) for name in after.namelist()}
        ticket = f"Recordbox.app/{package.MACOS_STAPLED_TICKET}"
        self.assertEqual(stapled.pop(ticket), b"notarization ticket")
        self.assertEqual(stapled, original)
        # The stapled ZIP passes the smoke test's file and signature checks as a Developer ID app.
        report = self.smoke(archive, apple)
        self.assertEqual((report["macos_bundle_signature"], report["macos_cdhash"]), ("developer-id", CDHASH))

    def smoke(self, archive, apple):
        def run(command, **kwargs):
            profile = Path(kwargs["env"]["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            Path(command[2]).write_bytes(test_archives.png())
            return subprocess.CompletedProcess(command, 0)
        with patch.object(package, "run_tool", side_effect=apple), patch.object(smoke_app.sys, "platform", "darwin"), \
             patch.object(smoke_app.subprocess, "run", side_effect=run):
            self.smokes = getattr(self, "smokes", 0) + 1
            return smoke_app.smoke(archive, self.root / f"smoke-{self.smokes}", 20)

    def test_a_rejected_submission_or_gatekeeper_refusal_leaves_the_zip_unchanged(self):
        apple = FakeApple()
        result, _ = self.signed_build(apple)
        archive = Path(result["archive"])
        original = archive.read_bytes()
        with self.assertRaisesRegex(package.PackageError, f"did not accept notarization submission {SUBMISSION}"):
            self.notarize(apple, status="Invalid")
        self.assertEqual(archive.read_bytes(), original)
        self.assertFalse((Path(result["bundle"]) / package.MACOS_STAPLED_TICKET).exists())
        refused = FakeApple(gatekeeper="rejected\nsource=Unnotarized Developer ID\n")
        with self.assertRaisesRegex(package.PackageError, "Gatekeeper does not accept"):
            self.notarize(refused)
        self.assertEqual(archive.read_bytes(), original)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), sorted([archive.name, archive.name + ".sha256", "Recordbox.app"]))

    def test_an_unstapled_developer_id_zip_fails_the_smoke_test(self):
        apple = FakeApple()
        result, _ = self.signed_build(apple)
        with self.assertRaisesRegex(package.PackageError, "outside its runtime manifest"):
            self.smoke(Path(result["archive"]), apple)

    def test_an_ad_hoc_seal_can_carry_the_hardened_runtime_for_the_launch_check(self):
        # Pull requests have no Apple identity; this ad-hoc variant lets CI launch the app under the
        # hardened runtime that Developer ID builds always have (#80).
        calls = []

        embedded = {}

        def apple(tool, *args, input=None):
            calls.append((tool, *args))
            if args[:2] == ("--display", "--entitlements"):
                return entitlements_shown(Path(args[-1]), embedded.get(Path(args[-1])))
            if args[0] == "--display":
                return f"CodeDirectory v=20500 size=1 flags=0x10002(adhoc,runtime) hashes=1+7\nCDHash={CDHASH}\nSignature=adhoc\n"
            if args[0] == "--force":
                embedded[Path(args[-1])] = signed_entitlements(args)
            return ad_hoc_tool(tool, *args, input=input)

        helper = self.add_db_helper_sources()
        with patch.object(package, "run_tool", side_effect=apple):
            result = self.build(macos_ad_hoc_sign=True, macos_hardened_runtime=True, db_helper=helper,
                                prolink_companion=self.companion())
        signs = [call for call in calls if call[1:3] == ("--force", "--sign")]
        targets = [Path(call[-1]).as_posix() for call in signs]
        hardened = ("--sign", "-", "--options", "runtime", "--timestamp=none")
        for suffix, extra in (("extras/prolink/prolink", ()), ("extras/rekordbox-db-helper/rekordbox-db-helper", ()),
                              ("/Recordbox.app", ("--entitlements", str(package.MACOS_ENTITLEMENTS)))):
            [call] = [c for c, t in zip(signs, targets) if t.endswith(suffix)]
            self.assertEqual(call[2:-1], hardened + extra)
        # Still the ordinary ad-hoc package as far as release checks are concerned.
        self.assertEqual(result["manifest"]["distribution"], package.MACOS_AD_HOC_DISTRIBUTION)

    def test_the_hardened_runtime_option_needs_the_ad_hoc_seal_and_is_checked(self):
        with self.assertRaisesRegex(package.PackageError, "--macos-hardened-runtime"):
            self.build(macos_hardened_runtime=True)
        with self.assertRaisesRegex(package.PackageError, "--macos-hardened-runtime"):
            self.build(macos_hardened_runtime=True, macos_identity=self.identity())
        helper = self.add_db_helper_sources()
        # ad_hoc_tool's signature has no runtime flag: the seal is refused.
        with patch.object(package, "run_tool", side_effect=ad_hoc_tool), \
                self.assertRaisesRegex(package.PackageError, "hardened runtime"):
            self.build(macos_ad_hoc_sign=True, macos_hardened_runtime=True, db_helper=helper)

    def test_the_app_asks_for_apple_events_and_explains_why(self):
        # #315: Load iTunes asks the Music app through osascript; under the hardened runtime that
        # needs the entitlement, and macOS shows the usage string the first time it asks.
        self.assertEqual(plistlib.loads(package.MACOS_ENTITLEMENTS.read_bytes()), {package.MACOS_APPLE_EVENTS: True})
        self.assertEqual(package.macos_bundle_entitlement_options(), ("--entitlements", str(package.MACOS_ENTITLEMENTS)))
        itunes = (Path(__file__).resolve().parents[1] / "app/src/itunes.rs").read_text(encoding="utf-8")
        self.assertIn('Command::new("/usr/bin/osascript")', itunes)
        self.assertIn("Application('Music')", itunes)
        helper = self.add_db_helper_sources()
        with patch.object(package, "run_tool", side_effect=ad_hoc_tool):
            result = self.build(macos_ad_hoc_sign=True, db_helper=helper)
        info = plistlib.loads((Path(result["bundle"]) / "Contents/Info.plist").read_bytes())
        self.assertEqual(info["NSAppleEventsUsageDescription"], package.MACOS_APPLE_EVENTS_USAGE)
        self.assertIn("Music app", package.MACOS_APPLE_EVENTS_USAGE)

    def test_a_seal_without_the_entitlement_or_a_wider_file_is_refused(self):
        apple = FakeApple()
        helper = self.add_db_helper_sources()

        def dropped(tool, *args, input=None):
            if args[:2] == ("--display", "--entitlements"):
                return entitlements_shown(Path(args[-1]), None)
            return apple(tool, *args, input=input)

        with patch.object(package, "run_tool", side_effect=dropped), \
                self.assertRaisesRegex(package.PackageError, "does not carry the com.apple.security.automation.apple-events"):
            self.build(macos_identity=self.identity(), db_helper=helper, prolink_companion=self.companion())
        wider = self.root / "wider.entitlements"
        wider.write_bytes(plistlib.dumps({package.MACOS_APPLE_EVENTS: True,
                                                  "com.apple.security.cs.disable-library-validation": True}))
        with patch.object(package, "MACOS_ENTITLEMENTS", wider), \
                self.assertRaisesRegex(package.PackageError, "must grant exactly"):
            package.macos_bundle_entitlement_options()
        # The ordinary ad-hoc seal (no hardened runtime) stays as it was: no entitlements.
        plain = []
        with patch.object(package, "run_tool", side_effect=lambda tool, *a, input=None: plain.append(a) or ad_hoc_tool(tool, *a, input=input)):
            self.build(macos_ad_hoc_sign=True, db_helper=helper)
        self.assertFalse(any("--entitlements" in call for call in plain))

    def test_ad_hoc_bundles_cannot_be_notarized(self):
        helper = self.add_db_helper_sources()
        with patch.object(package, "run_tool", side_effect=ad_hoc_tool):
            self.build(macos_ad_hoc_sign=True, db_helper=helper)
        with self.assertRaisesRegex(package.PackageError, "packaged with --macos-developer-id"):
            macos_signing.notarize_archive(self.output, self.identity(), run=notary()[0])


class SigningInputTests(unittest.TestCase):
    """The tested build travels from the package job to the protected signing job unchanged (#80)."""

    COMMIT = "b" * 40

    def setUp(self):
        self.root = Path(self.enterContext(test_archives.tempfile.TemporaryDirectory()))
        self.binary = self.root / "recordbox"
        self.binary.write_bytes(b"tested recordbox")
        self.helper = self.root / "rekordbox-db-helper"
        self.helper.write_bytes(b"tested helper")
        self.companion = self.root / "prolink-companion"
        self.companion.mkdir()
        for name in package.PROLINK_FILES:
            (self.companion / name).write_bytes(name.encode())

    def pack(self, arch="arm64"):
        return macos_signing.pack_input(self.binary, self.helper, self.companion, "11.0", arch, self.COMMIT,
                                        self.root / f"input-{arch}.tar")

    def test_the_tested_build_arrives_byte_for_byte_with_its_deployment_target(self):
        archive = self.pack()
        destination, env = self.root / "unpacked", self.root / "github-env"
        macos_signing.unpack_input(archive, destination, "arm64", self.COMMIT, github_env=env)
        self.assertEqual((destination / "recordbox").read_bytes(), b"tested recordbox")
        self.assertEqual((destination / "rekordbox-db-helper").read_bytes(), b"tested helper")
        for name in package.PROLINK_FILES:
            self.assertEqual((destination / "prolink-companion" / name).read_bytes(), name.encode())
        for executable in ("recordbox", "rekordbox-db-helper", "prolink-companion/prolink"):
            self.assertTrue((destination / executable).stat().st_mode & 0o100, executable)
        self.assertEqual(env.read_text(), "MACOSX_DEPLOYMENT_TARGET=11.0\n")

    def test_another_architecture_commit_or_folder_is_refused(self):
        archive = self.pack()
        with self.assertRaisesRegex(package.PackageError, "architecture"):
            macos_signing.unpack_input(archive, self.root / "a", "x86_64", self.COMMIT)
        with self.assertRaisesRegex(package.PackageError, "commit"):
            macos_signing.unpack_input(archive, self.root / "b", "arm64", "c" * 40)
        (self.root / "taken").mkdir()
        with self.assertRaisesRegex(package.PackageError, "already exists"):
            macos_signing.unpack_input(archive, self.root / "taken", "arm64", self.COMMIT)

    def rewrite(self, archive, change):
        """Copy `archive` member by member, letting `change(info, data)` replace or add members."""
        import io
        import tarfile
        out = archive.with_name("changed.tar")
        with tarfile.open(archive) as source, tarfile.open(out, "w") as target:
            members = [(info, source.extractfile(info).read() if info.isfile() else b"") for info in source.getmembers()]
            for info, data in change(members):
                target.addfile(info, io.BytesIO(data) if info.isfile() else None)
        return out

    def test_a_changed_extra_or_unsafe_member_is_refused_before_anything_is_written(self):
        import tarfile

        def entry(name, data=b"x", kind=tarfile.REGTYPE):
            info = tarfile.TarInfo(name)
            info.size, info.type = len(data), kind
            if kind == tarfile.SYMTYPE:
                info.linkname, info.size = "/etc/passwd", 0
            return info, data

        archive = self.pack()

        def swap(members):
            for info, data in members:
                if info.name == "recordbox":
                    data = b"swapped binary"
                    info.size = len(data)
                yield info, data

        with self.assertRaisesRegex(package.PackageError, "does not match"):
            macos_signing.unpack_input(self.rewrite(archive, swap), self.root / "altered", "arm64", self.COMMIT)
        self.assertFalse((self.root / "altered").exists())
        for name, extra in (("extra", entry("notes.txt")), ("traversal", entry("../escape")),
                            ("link", entry("prolink-companion/link", kind=tarfile.SYMTYPE))):
            changed = self.rewrite(archive, lambda members, extra=extra: list(members) + [extra])
            destination = self.root / name
            with self.subTest(name), self.assertRaisesRegex(package.PackageError, "Unexpected|unsafe"):
                macos_signing.unpack_input(changed, destination, "arm64", self.COMMIT)
            self.assertFalse(destination.exists())

    def test_a_duplicate_or_hard_link_member_is_refused_before_anything_is_written(self):
        # #315: a second copy of a listed file, or a hard link standing in for one, must not
        # replace the bytes the manifest describes.
        import tarfile

        archive = self.pack()

        def duplicate(members):
            members = list(members)
            info, data = next((i, d) for i, d in members if i.name == "recordbox")
            copy = tarfile.TarInfo("recordbox")
            copy.size = len(b"second recordbox")
            return members + [(copy, b"second recordbox")]

        def same_bytes_twice(members):
            members = list(members)
            return members + [next((i, d) for i, d in members if i.name == "rekordbox-db-helper")]

        def hard_link(members):
            kept = [(i, d) for i, d in members if i.name != "rekordbox-db-helper"]
            link = tarfile.TarInfo("rekordbox-db-helper")
            link.type, link.linkname, link.size = tarfile.LNKTYPE, "recordbox", 0
            return kept + [(link, b"")]

        for name, change in (("duplicate", duplicate), ("same bytes twice", same_bytes_twice),
                             ("hard link", hard_link)):
            destination = self.root / name.replace(" ", "-")
            with self.subTest(name), self.assertRaisesRegex(package.PackageError, "Unexpected or unsafe member"):
                macos_signing.unpack_input(self.rewrite(archive, change), destination, "arm64", self.COMMIT)
            self.assertFalse(destination.exists())


def ad_hoc_tool(tool, *args, input=None):
    path = Path(args[-1])
    if args[0] == "--force" and path.suffix == ".app":
        (path / package.MACOS_SEAL).parent.mkdir(exist_ok=True)
        (path / package.MACOS_SEAL).write_text("seal")
    if args[0] == "--display":
        return f"CDHash={CDHASH}\nSignature=adhoc\n"
    return ""


class DeveloperIdReleaseTests(unittest.TestCase):
    def evidence(self, archive, **changes):
        return {"status": "Accepted", "id": SUBMISSION, "stapled": True, "archive": archive.name,
                "archive_sha256": package.sha256(archive), "cdhash": CDHASH, **changes}

    def test_release_requires_accepted_stapled_notarization_for_developer_id_smoke(self):
        root = Path(self.enterContext(test_archives.tempfile.TemporaryDirectory()))
        archive = root / "Recordbox-0.11.11-macos-arm64.zip"
        archive.write_bytes(b"zip fixture")
        executable = root / "recordbox"
        executable.write_bytes(b"signed executable")
        target = {"platform": "macos", "architecture": "arm64"}
        manifest = {"version": "0.11.11", "target": target, "distribution": package.MACOS_DEVELOPER_ID_DISTRIBUTION}
        smoke = root / "smoke-macos-arm64"
        smoke.mkdir()
        (smoke / "synthetic-window.png").write_bytes(test_archives.png())
        base = {"status": "passed", "synthetic_data_only": True, "process_returncode": 0, "profile_created": True,
                "database_created": True, "archive": archive.name, "archive_sha256": package.sha256(archive),
                "source_commit": "a" * 40, "target": target, "screenshot": {"width": 1, "height": 1},
                "macos_bundle_signature": "developer-id", "macos_cdhash": CDHASH,
                "macos_executable_sha256": package.sha256(executable)}

        def verify(report):
            (smoke / "smoke.json").write_text(json.dumps(report))
            return release.verify_smoke(smoke, archive, manifest, "a" * 40, "macos", macos_executable=executable)

        self.assertEqual(verify(base | {"macos_notarization": self.evidence(archive)}), CDHASH)
        for broken in ({}, {"macos_notarization": self.evidence(archive, status="Invalid")},
                       {"macos_notarization": self.evidence(archive, stapled=False)},
                       {"macos_notarization": self.evidence(archive, id="not-a-uuid")},
                       {"macos_notarization": self.evidence(archive, archive_sha256="0" * 64)},
                       {"macos_notarization": self.evidence(archive, cdhash="d" * 40)}):
            with self.subTest(broken=broken), self.assertRaisesRegex(package.PackageError, "accepted, stapled notarization"):
                verify(base | broken)
        with self.assertRaisesRegex(package.PackageError, "did not verify the macOS bundle signature"):
            verify(base | {"macos_bundle_signature": "ad-hoc", "macos_notarization": self.evidence(archive)})
        manifest["distribution"] = package.MACOS_AD_HOC_DISTRIBUTION
        with self.assertRaisesRegex(package.PackageError, "Unexpected notarization evidence"):
            verify(base | {"macos_bundle_signature": "ad-hoc", "macos_notarization": self.evidence(archive)})

    def test_a_release_that_asked_for_developer_id_refuses_an_ad_hoc_mac_archive(self):
        # #80: once the owner turns signing on, a missing or skipped signing job must not let the
        # ad-hoc package ship in the notarized one's place.
        developer_id = {"distribution": package.MACOS_DEVELOPER_ID_DISTRIBUTION}
        ad_hoc = {"distribution": package.MACOS_AD_HOC_DISTRIBUTION}
        release.require_macos_distribution(developer_id, "macos", require_developer_id=True)
        release.require_macos_distribution(ad_hoc, "macos", require_developer_id=False)
        release.require_macos_distribution({"distribution": package.UNSIGNED_DISTRIBUTION}, "linux",
                                           require_developer_id=True)
        for manifest in (ad_hoc, {"distribution": package.UNSIGNED_DISTRIBUTION}, {}):
            with self.subTest(manifest=manifest), self.assertRaisesRegex(package.PackageError, "requires Developer ID"):
                release.require_macos_distribution(manifest, "macos", require_developer_id=True)

    def test_release_verification_also_holds_the_disk_images_to_the_developer_id(self):
        # #315: the --require-macos-developer-id check reaches installer.json, not only the ZIPs.
        import inspect
        call = inspect.getsource(release).split("installers.verify_evidence(", 1)[1].split(")\n", 1)[0]
        self.assertIn("require_macos_developer_id=require_macos_developer_id", call)

    def test_notarized_release_notes_drop_the_gatekeeper_warning(self):
        notes = "# Recordbox 0.11.11\n"
        common = dict(has_macos_guide=True)
        ad_hoc = release.render_release_downloads(notes, "fantuz/recordbox", "v0.11.11", macos_ad_hoc_signed=True, **common)
        notarized = release.render_release_downloads(notes, "fantuz/recordbox", "v0.11.11", macos_notarized=True, **common)
        self.assertIn("ad-hoc signed and lacks Developer ID", ad_hoc)
        self.assertIn("signed with a Developer ID and notarized by Apple", notarized)
        self.assertNotIn("lacks Developer ID", notarized)
        self.assertNotIn("MACOS-FIRST-LAUNCH", notarized)
        # macOS still asks once before opening any downloaded app; notarization removes the
        # unidentified-developer block, not that confirmation (support.apple.com/en-us/102445).
        self.assertNotIn("without a Gatekeeper prompt", notarized)
        self.assertIn("asks once to confirm opening an app downloaded from the internet", notarized)


if __name__ == "__main__":
    unittest.main()
