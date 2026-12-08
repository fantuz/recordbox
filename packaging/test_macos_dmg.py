"""Contract tests for the macOS DMG builder; do not mount anything."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import build_macos_dmg as dmg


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


if __name__ == "__main__":
    unittest.main()
