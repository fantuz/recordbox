"""Exercise the scheduling scripts with fake helpers, homes and schedulers."""

import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parents[1] / "tools/rekordbox-db-helper/scripts"


class ScheduleTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        # Windows may supply an 8.3 temp path while PowerShell expands $PWD.
        self.home = Path(temp.name).resolve()
        self.kit = self.home / "kit"
        self.kit.mkdir()
        self.calls = self.home / "calls"

    @unittest.skipUnless(os.name == "posix", "requires a POSIX shell")
    def test_macos_run_preserves_target_and_dry_run(self):
        script = shutil.copy(SCRIPTS / "schedule-macos.sh", self.kit)
        helper = self.kit / "rekordbox-db-helper"
        helper.write_text('#!/bin/sh\nprintf "%s\\n" "$@" > "$HOME/calls"\n')
        helper.chmod(0o755)

        def run(*args, fail=False):
            # Source the script with $0 set so mock functions always shadow system tools.
            result = subprocess.run(["sh", "-c", """
                export HOME="$PWD"
                xattr() { :; }
                plutil() { :; }
                launchctl() { echo "$*" >> "$HOME/jobs"; test ! -f "$HOME/fail"; }
                . "$0"
            """, script, *args], cwd=self.home, capture_output=True, text=True)
            self.assertEqual(result.returncode != 0, fail, result.stderr)

        run("install", "--library", "", fail=True)
        run("install", "--library", "my & copy/master.db", "--keep-backups", "2")
        plist, = (self.home / "Library/LaunchAgents").glob("*.plist")
        args = plistlib.loads(plist.read_bytes())["ProgramArguments"]
        self.assertTrue(args[2].startswith("/"))
        self.assertTrue(args[2].endswith("/my & copy/master.db"))
        self.assertEqual(args[-2:], ["--keep-backups", "2"])
        self.calls.unlink()
        run("run")
        jobs = self.home / "jobs"
        self.assertIn("kickstart", jobs.read_text())
        self.assertFalse(self.calls.exists())
        before = jobs.read_text()
        run("run", "--dry-run")
        self.assertEqual(self.calls.read_text().splitlines()[-1], "--dry-run")
        run("run", "explicit copy/master.db", "--dry-run")
        self.assertEqual(self.calls.read_text().splitlines()[-2:], ["explicit copy/master.db", "--dry-run"])
        self.assertEqual(jobs.read_text(), before)
        self.calls.unlink()
        (self.home / "fail").touch()
        run("run", fail=True)
        self.assertFalse(self.calls.exists())

    @unittest.skipUnless(os.name == "nt", "requires Windows PowerShell")
    def test_windows_run_preserves_installed_settings(self):
        shutil.copy(SCRIPTS / "schedule-windows.ps1", self.kit)
        (self.kit / "rekordbox-db-helper.exe").touch()

        def run(command, fail=False):
            result = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive",
                                     "-ExecutionPolicy", "RemoteSigned", "-Command", r"""
                $ErrorActionPreference = 'Stop'
                $env:APPDATA = $env:LOCALAPPDATA = $PWD.Path
                function Invoke-Stub { $args | Set-Content calls -Encoding UTF8; $global:LASTEXITCODE = 0; 'ok' }
                Set-Alias (Join-Path $PWD 'kit\rekordbox-db-helper.exe') Invoke-Stub
                Set-Alias (Join-Path $PWD 'Programs\rekordbox-db-helper\rekordbox-db-helper.exe') Invoke-Stub
                function New-ScheduledTaskAction($Argument) { Set-Content action $Argument -Encoding UTF8 }
                function New-ScheduledTaskTrigger {}
                function New-ScheduledTaskSettingsSet {}
                function New-ScheduledTaskPrincipal {}
                function Register-ScheduledTask {}
                function Start-ScheduledTask($TaskName) {
                    Set-Content jobs $TaskName
                    if (Test-Path fail) { throw 'Cannot start' }
                }
                & .\kit\schedule-windows.ps1 """ + command], cwd=self.home, capture_output=True, text=True)
            self.assertEqual(result.returncode != 0, fail, result.stderr)

        run("-Install -Library '' -NoLogonRun", fail=True)
        run("-Install -NoLogonRun")
        default = self.home / "Pioneer/rekordbox/master.db"
        action = self.home / "action"
        self.assertIn(f'-RunNow -KeepBackups 3 -Library "{default}"', action.read_text(encoding="utf-8-sig"))
        run(r"-Install -Library '.\my copy\master.db' -KeepBackups 2 -NoLogonRun")
        library = self.home / "my copy/master.db"
        self.assertIn(f'-RunNow -KeepBackups 2 -Library "{library}"', action.read_text(encoding="utf-8-sig"))
        self.calls.unlink()
        run("-RunNow")
        self.assertEqual((self.home / "jobs").read_text().strip(), "rekordbox statistics check")
        (self.home / "fail").touch()
        run("-RunNow", fail=True)
        run("-RunNow -KeepBackups 1", fail=True)
        self.assertFalse(self.calls.exists())
        run(r"-RunNow -Library '.\my copy\master.db' -KeepBackups 2")
        args = self.calls.read_text(encoding="utf-8-sig").splitlines()
        self.assertEqual(args[:2], ["optimize", str(library)])
        self.assertEqual(args[-2:], ["--keep-backups", "2"])
