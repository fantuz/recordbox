"""Contract tests for the macOS DMG builder; do not mount anything."""
import hashlib
import json
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile
import unittest
import zipfile

import build_macos_dmg as dmg
import installers


class DMGTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.app = self.root / "Recordbox.app"
        executable = self.app / "Contents" / "MacOS" / "recordbox"
        executable.parent.mkdir(parents=True)
        executable.write_bytes(b"already-sealed executable")
        executable.chmod(0o755)
        (self.app / "sample-link").symlink_to("Contents/MacOS/recordbox")
        self.output = self.root / "Recordbox-0.10.8-macos-arm64.dmg"
        self.commands = []
        self.on_attach = lambda mount: None

    def fake_runner(self, command):
        self.commands.append(command)
        if command[0] == dmg.DITTO:
            shutil.copytree(command[-2], command[-1], symlinks=True)
        if command[:2] == (dmg.HDIUTIL, "create"):
            self.staging = Path(command[command.index("-srcfolder") + 1])
            Path(command[-1]).write_bytes(b"verified image")
        if command[:2] == (dmg.HDIUTIL, "attach"):
            mount = Path(command[command.index("-mountpoint") + 1])
            shutil.copytree(self.staging, mount, dirs_exist_ok=True, symlinks=True)
            self.on_attach(mount)

    def build(self):
        dmg.build_dmg(self.app, self.output, runner=self.fake_runner, platform="darwin")

    def test_checks_both_seals_and_publishes_verified_read_only_image(self):
        before = dmg.bundle_inventory(self.app)
        self.build()
        self.assertEqual(before, dmg.bundle_inventory(self.app))
        self.assertEqual(self.output.read_bytes(), b"verified image")
        self.assertEqual([command[:2] for command in self.commands], [
            (dmg.CODESIGN, "--verify"), (dmg.DITTO, "--rsrc"),
            (dmg.HDIUTIL, "create"), (dmg.HDIUTIL, "verify"),
            (dmg.HDIUTIL, "attach"), (dmg.CODESIGN, "--verify"),
            (dmg.HDIUTIL, "detach"),
        ])
        self.assertIn("UDZO", self.commands[2])
        self.assertIn("-readonly", self.commands[4])
        self.assertIn("-nobrowse", self.commands[4])
        self.assertTrue(all("--deep" in self.commands[i] and "--strict" in self.commands[i] for i in (0, 5)))
        self.assertIn("/mount/Recordbox.app", self.commands[5][-1])
        self.assertFalse(list(self.root.glob(".recordbox-dmg-*")))

    def test_rejects_changed_bundle_or_missing_applications_link(self):
        def change(mount):
            (mount / self.app.name / "Contents/MacOS/recordbox").write_bytes(b"changed")

        self.on_attach = change
        with self.assertRaisesRegex(ValueError, "differs from its input"):
            self.build()
        self.assertEqual(self.commands[-1][:2], (dmg.HDIUTIL, "detach"))
        self.assertFalse(self.output.exists())

        self.on_attach = lambda mount: (mount / "Applications").unlink()
        with self.assertRaisesRegex(ValueError, "Applications symlink"):
            self.build()
        self.assertEqual(self.commands[-1][:2], (dmg.HDIUTIL, "detach"))
        self.assertFalse(self.output.exists())

    def test_does_not_overwrite_even_if_a_file_arrives_during_validation(self):
        self.on_attach = lambda mount: self.output.write_bytes(b"earlier asset")
        with self.assertRaises(FileExistsError):
            self.build()
        self.assertEqual(self.output.read_bytes(), b"earlier asset")

    def test_rejects_unsealed_source_before_mounting(self):
        def unsealed(command):
            self.commands.append(command)
            raise subprocess.CalledProcessError(1, command)

        with self.assertRaises(subprocess.CalledProcessError):
            dmg.build_dmg(self.app, self.output, runner=unsealed, platform="darwin")
        self.assertEqual(self.commands, [(dmg.CODESIGN, "--verify", "--deep", "--strict", str(self.app.resolve()))])
        self.assertFalse(self.output.exists())

    def test_rejects_nonmac_and_preexisting_output_without_tools(self):
        with self.assertRaisesRegex(ValueError, "requires macOS"):
            dmg.build_dmg(self.app, self.output, runner=self.fake_runner, platform="linux")
        self.output.write_bytes(b"do not overwrite")
        with self.assertRaisesRegex(ValueError, "new .dmg path"):
            self.build()
        self.assertFalse(self.commands)
        self.assertEqual(self.output.read_bytes(), b"do not overwrite")

    def test_failed_detach_does_not_publish_or_traverse_staging(self):
        def detach_fails(command):
            self.fake_runner(command)
            if command[:2] == (dmg.HDIUTIL, "detach"):
                raise subprocess.CalledProcessError(1, command)

        with self.assertRaisesRegex(OSError, "Could not detach"):
            dmg.build_dmg(self.app, self.output, runner=detach_fails, platform="darwin")
        self.assertFalse(self.output.exists())
        self.assertEqual(len(list(self.root.glob(".recordbox-dmg-*"))), 1)


class DMGEvidenceTests(DMGTests):
    """The DMG built from a release ZIP's app, with native evidence for release verification."""

    def setUp(self):
        super().setUp()
        (self.app / "sample-link").unlink()  # release archives contain no links
        resources = self.app / "Contents" / "Resources"
        resources.mkdir()
        manifest = {"schema": 1, "product": "Recordbox", "version": "0.10.8",
                    "source": {"commit": "a" * 40}, "target": {"platform": "macos", "architecture": "arm64"}}
        (resources / "runtime-manifest.json").write_text(json.dumps(manifest))
        self.archive = self.root / "Recordbox-0.10.8-macos-arm64.zip"
        self.zip_app()
        self.evidence = self.root / "installer.json"

    def zip_app(self, change=None):
        with zipfile.ZipFile(self.archive, "w") as target:
            for path in sorted(self.app.rglob("*")):
                name = path.relative_to(self.root).as_posix() + ("/" if path.is_dir() else "")
                info = zipfile.ZipInfo(name)
                info.external_attr = (stat.S_IFDIR | 0o755 if path.is_dir() else stat.S_IFREG | stat.S_IMODE(path.stat().st_mode)) << 16
                data = b"" if path.is_dir() else path.read_bytes()
                target.writestr(info, change(name, data) if change and not path.is_dir() else data)

    def build(self):
        dmg.build_dmg(self.app, self.output, runner=self.fake_runner, platform="darwin",
                      archive=self.archive, evidence=self.evidence)

    def test_evidence_binds_the_verified_image_to_the_archive(self):
        self.build()
        report = json.loads(self.evidence.read_text())
        self.assertEqual(report["installer"], self.output.name)
        self.assertEqual(report["installer_sha256"], hashlib.sha256(self.output.read_bytes()).hexdigest())
        self.assertEqual((report["archive"], report["archive_sha256"]),
                         (self.archive.name, hashlib.sha256(self.archive.read_bytes()).hexdigest()))
        self.assertEqual((report["version"], report["source_commit"], report["target"]),
                         ("0.10.8", "a" * 40, {"platform": "macos", "architecture": "arm64"}))
        self.assertEqual(report["payload_sha256"], installers.zip_payload_digest(self.archive, "Recordbox.app"))
        self.assertEqual(report["checks"], {check: True for check in installers.CHECKS["macos"]})
        installers.verify_evidence(self.evidence, self.output, self.archive, "a" * 40, "0.10.8", "macos", "arm64")

    def test_a_plain_image_is_refused_where_the_developer_id_is_required(self):
        # #315: release verification checks the disk image's signature evidence, not only the ZIP's.
        self.build()
        report = json.loads(self.evidence.read_text())
        self.assertEqual(report["signature"], "unsigned")
        self.assertNotIn("notarization", report)
        with self.assertRaisesRegex(ValueError, "no Developer ID signature with an accepted, stapled notarization"):
            installers.verify_evidence(self.evidence, self.output, self.archive, "a" * 40, "0.10.8", "macos", "arm64",
                                       require_macos_developer_id=True)

    def test_a_notarized_image_records_its_submission(self):
        submission = "2f8f6a4e-7a7e-4c1b-9a0e-3d6c1f1b2a77"
        finalized = []
        dmg.build_dmg(self.app, self.output, runner=self.fake_runner, platform="darwin", archive=self.archive,
                      evidence=self.evidence, finalize=lambda image: finalized.append(image) or submission)
        self.assertEqual(len(finalized), 1)
        report = json.loads(self.evidence.read_text())
        self.assertEqual(report["signature"], "developer-id")
        self.assertEqual(report["notarization"], {"status": "Accepted", "id": submission, "stapled": True})
        installers.verify_evidence(self.evidence, self.output, self.archive, "a" * 40, "0.10.8", "macos", "arm64",
                                   require_macos_developer_id=True)
        # An ad-hoc release must not carry signature evidence it did not ask for.
        with self.assertRaisesRegex(ValueError, "Unexpected signature evidence"):
            installers.verify_evidence(self.evidence, self.output, self.archive, "a" * 40, "0.10.8", "macos", "arm64")
        for change in ({"stapled": False}, {"status": "Invalid"}, {"id": "not-a-uuid"}):
            with self.subTest(change=change):
                broken = dict(report, notarization={**report["notarization"], **change})
                self.evidence.write_text(json.dumps(broken))
                with self.assertRaisesRegex(ValueError, "accepted, stapled notarization"):
                    installers.verify_evidence(self.evidence, self.output, self.archive, "a" * 40, "0.10.8",
                                               "macos", "arm64", require_macos_developer_id=True)

    def test_mounted_app_must_equal_the_archive(self):
        self.zip_app(lambda name, data: data + b"changed" if name.endswith("MacOS/recordbox") else data)
        with self.assertRaisesRegex(ValueError, "differs from Recordbox-0.10.8-macos-arm64.zip"):
            self.build()
        self.assertEqual(self.commands[-1][:2], (dmg.HDIUTIL, "detach"))
        self.assertFalse(self.output.exists())
        self.assertFalse(self.evidence.exists())

    def test_existing_evidence_is_never_overwritten(self):
        self.evidence.write_text("earlier evidence")
        with self.assertRaisesRegex(ValueError, "new evidence path"):
            self.build()
        self.assertFalse(self.commands)
        self.assertEqual(self.evidence.read_text(), "earlier evidence")


if __name__ == "__main__":
    unittest.main()
