import contextlib
import errno
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import check_macos_launch as launch


class FinderLaunchTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve() / "private name"
        self.app = self.root / "Applications" / "Recordbox.app"
        self.direct = self.binary(self.app)
        self.other = self.binary(self.root / "Downloads" / self.app.name)
        self.mount = self.binary(self.root / "AppTranslocation" / "private-id" / "d" / self.app.name)
        self.archive = self.root / "browser.dmg"
        self.archive.write_bytes(b"the original image")
        self.command = ["--pid", "123", "--download", str(self.archive),
                        "--app", str(self.app), "--sha256", launch.sha256(self.archive),
                        "--cdhash", "A" * 40]
        self.pid = self.enterContext(patch.object(launch, "executable", return_value=self.direct))
        self.seal = self.enterContext(patch.object(launch, "verify_macos_signature", return_value=("ad-hoc", "a" * 40)))
        self.enterContext(patch.object(launch.platform, "mac_ver", return_value=("15.8.4", (), "")))
        self.enterContext(patch.object(launch.sys, "platform", "darwin"))
        self.xattr = self.enterContext(patch.object(launch.os, "getxattr", create=True, return_value=b"private metadata"))

    @staticmethod
    def binary(app):
        path = app / launch.MACOS_ENTRYPOINT
        path.parent.mkdir(parents=True)
        path.write_bytes(b"signed executable")
        return path

    def test_identical_signed_copies_do_not_imply_an_installed_launch(self):
        for exe, expected in [(self.direct, "installed"), (self.mount, "translocated"),
                              (self.other, "different_copy")]:
            self.pid.return_value = exe
            with self.subTest(expected=expected), contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(launch.main(self.command), 0 if expected == "installed" else 1)
                self.assertNotIn("private", out.getvalue())
                report = json.loads(out.getvalue())
                self.assertEqual(report["location"], expected)
                self.assertEqual(report["quarantine"], dict(download=True, installed=True, running=True))
                self.assertEqual(report["executable_sha256"], launch.sha256(self.direct))
        ordinary = self.root / "AppTranslocation" / "Recordbox.app" / launch.MACOS_ENTRYPOINT
        self.assertEqual(launch.launch_location(ordinary, self.direct), "different_copy")

    def test_missing_quarantine_and_access_denied_are_distinct(self):
        self.xattr.side_effect = OSError(getattr(errno, "ENOATTR", getattr(errno, "ENODATA", -1)), "absent")
        self.assertIs(launch.quarantined(self.app), False)
        self.xattr.side_effect = PermissionError(errno.EACCES, "denied")
        self.assertIsNone(launch.quarantined(self.app))

    def failure(self, expected):
        with contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as raised:
            launch.main(self.command)
        self.assertEqual(raised.exception.code, 2)
        self.assertIn(expected, err.getvalue())
        self.assertNotIn("private", err.getvalue())

    def test_fails_closed_on_wrong_archive_identity_seal_or_executable(self):
        self.archive.write_bytes(b"different")
        self.failure("SHA-256")
        self.pid.assert_not_called()
        self.archive.write_bytes(b"the original image")
        self.pid.return_value = self.mount
        self.seal.return_value = ("ad-hoc", "b" * 40)
        self.failure("CDHash")
        self.seal.return_value = ("ad-hoc", "a" * 40)
        self.mount.write_bytes(b"replacement")
        self.failure("different SHA-256")
        self.seal.side_effect = launch.PackageError("private signing output")
        self.failure("bundle seal")

    def test_reports_which_signature_both_copies_carry(self):
        # #80: notarized releases carry a Developer ID seal; earlier ones an ad-hoc seal.
        for kind in ("ad-hoc", "developer-id"):
            self.seal.return_value = (kind, "a" * 40)
            with self.subTest(kind=kind), contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(launch.main(self.command), 0)
                report = json.loads(out.getvalue())
                self.assertEqual((report["signature"], report["seals_verified"]), (kind, True))
        self.pid.return_value = self.mount
        self.seal.side_effect = lambda bundle: ("developer-id" if bundle == self.app else "ad-hoc", "a" * 40)
        self.failure("different signatures")

    def test_rejects_other_processes_and_exits_during_inspection(self):
        self.pid.return_value = self.archive
        self.failure("PID")
        self.pid.side_effect = [self.direct, self.mount]
        self.failure("changed")
        self.pid.side_effect = FileNotFoundError("private filename")
        self.failure("Cannot read")


if __name__ == "__main__":
    unittest.main()
