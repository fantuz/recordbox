from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import shutil
import tempfile
import unittest
from unittest.mock import patch

import build


class InstallerTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.archive = self.root / "Recordbox-0.10.1-windows-x86_64.zip"
        self.archive.write_bytes(b"standard payload fixture")
        self.output = self.root / "dist"
        self.smoke = self.root / "smoke"
        self.commit = "a" * 40

    def build(self, digest=None):
        return build.build(self.archive, self.smoke, self.commit, "0.10.1",
                           digest or build.sha256(self.archive), self.output, None)

    def test_checks_exact_archive_and_rejects_wrong_variant_before_extraction(self):
        with patch.object(build.prepare_release, "verify_package") as package:
            with self.assertRaisesRegex(build.PackageError, "archive checksum"):
                self.build("0" * 64)
            self.archive = self.root / "Recordbox-0.10.1-windows-x86_64-cuda12.zip"
            self.archive.write_bytes(b"wrong target")
            with self.assertRaisesRegex(build.PackageError, "standard Windows x64"):
                self.build()
            package.assert_not_called()

    def test_smoke_mismatch_stops_before_compilation(self):
        with patch.object(build.prepare_release, "verify_package", return_value={}), \
                patch.object(build.prepare_release, "verify_smoke", side_effect=build.PackageError("wrong native smoke")), \
                patch.object(build.subprocess, "run") as compile_setup:
            with self.assertRaisesRegex(build.PackageError, "wrong native smoke"):
                self.build()
            compile_setup.assert_not_called()

    def test_exact_files_and_spaces_are_preserved(self):
        fixture = {
            "recordbox.exe": b"sample exe",
            "runtime-manifest.json": b"manifest",
            "controller-profiles/mixxx/MIDI profile.csv": b"licensed profile",
            "runtime-notices/Mixxx-controller-profiles/GPL2.txt": b"license",
        }

        def verify(archive, destination, source, version, commit, platform, arch):
            self.assertEqual((archive, source, version, commit, platform, arch),
                             (self.archive, build.ROOT, "0.10.1", self.commit, "windows", "x86_64"))
            for name, data in fixture.items():
                path = destination / archive.stem / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            return {"files": [{"path": name} for name in fixture if name != "runtime-manifest.json"]}

        def compile_nsis(command, cwd, check, timeout):
            self.assertEqual(command[0], "test-makensis")
            self.assertEqual(command[-1], "setup.nsi")
            self.assertTrue(check)
            self.assertGreater(timeout, 0)
            contents = (cwd / "setup.nsi").read_text()
            self.assertIn("RequestExecutionLevel user", contents)
            self.assertIn('SetShellVarContext current', contents)
            source = Path("payload", "controller-profiles", "mixxx", "MIDI profile.csv")
            self.assertIn(f'  File "{source}"', contents)
            self.assertNotIn("RMDir /r", contents)
            self.assertNotIn("HKLM", contents)
            self.assertNotIn("APPDATA\\Recordbox", contents.replace("LOCALAPPDATA", "LOCAL"))
            self.assertLess(contents.index('Delete "$INSTDIR\\recordbox.exe"'),
                            contents.index('Delete "$INSTDIR\\runtime-manifest.json"'))
            self.assertEqual({name: (cwd / "payload" / name).read_bytes() for name in fixture}, fixture)
            (cwd / "Recordbox-setup.exe").write_bytes(b"MZfake test compiler")

        with patch.object(build.prepare_release, "verify_package", side_effect=verify), \
                patch.object(build.prepare_release, "verify_smoke") as tested, \
                patch.object(build, "compiler", return_value="test-makensis"), \
                patch.object(build.subprocess, "run", side_effect=compile_nsis):
            result = self.build()
            self.assertEqual(result.name, "Recordbox-0.10.1-windows-x86_64-setup.exe")
            self.assertEqual(result.with_suffix(".exe.sha256").read_text(),
                             f"{build.sha256(result)}  {result.name}\n")
            tested.assert_called_once()
            with self.assertRaisesRegex(build.PackageError, "already exists"):
                self.build()

    FIXTURE = {
        "recordbox.exe": b"sample exe",
        "runtime-manifest.json": b"manifest",
        "controller-profiles/mixxx/MIDI profile.csv": b"licensed profile",
    }

    def staged_script(self, **kwargs):
        """Build with a stand-in compiler and return the generated NSIS script and the result."""
        scripts = {}

        def verify(archive, destination, *args):
            for name, data in self.FIXTURE.items():
                path = destination / archive.stem / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            return {"files": [{"path": n} for n in self.FIXTURE if n != "runtime-manifest.json"]}

        def compile_nsis(command, cwd, check, timeout):
            scripts["script"] = (cwd / "setup.nsi").read_text()
            scripts["payload"] = {p.relative_to(cwd / "payload").as_posix(): p.read_bytes()
                                  for p in (cwd / "payload").rglob("*") if p.is_file()}
            (cwd / "Recordbox-setup.exe").write_bytes(b"MZfake test compiler")

        with patch.object(build.prepare_release, "verify_package", side_effect=verify), \
                patch.object(build.prepare_release, "verify_smoke"), \
                patch.object(build, "compiler", return_value="test-makensis"), \
                patch.object(build.subprocess, "run", side_effect=compile_nsis):
            result = build.build(self.archive, self.smoke, self.commit, "0.10.1",
                                 build.sha256(self.archive), self.output, None, **kwargs)
        return scripts["script"], scripts["payload"], result

    def test_setup_upgrades_in_place_and_refuses_older_versions(self):
        script, payload, result = self.staged_script()
        self.assertEqual(result.name, "Recordbox-0.10.1-windows-x86_64-setup.exe")
        self.assertIn('!define VERSION "0.10.1"', script)
        # One fixed per-user folder, so pins, firewall rules and shortcuts survive upgrades.
        self.assertIn('InstallDir "${ROOT}"', script)
        self.assertIn('StrCpy $INSTDIR "${ROOT}"', script)
        self.assertNotIn("${ROOT}\\${VERSION}", script)
        self.assertIn('StrCmp $INSTDIR "${ROOT}" safe_path', script)
        # An older registered version is removed by its own uninstaller, in place and awaited.
        self.assertIn('${VersionCompare} "$PreviousVersion" "${VERSION}" $1', script)
        self.assertIn("ExecWait '\"$Previous\\Uninstall.exe\" /S _?=$Previous' $0", script)
        self.assertLess(script.index("ExecWait"), script.index("WriteUninstaller"))
        # A newer registered version stops Setup with its own exit code before any change.
        refusal = script[script.index("newer_installed:"):]
        self.assertIn("SetErrorLevel 3", refusal[:refusal.index("Abort")])
        self.assertLess(script.index("newer_installed:"), script.index('Section "Install"'))
        # An installer preview (versioned folder) must be removed by the user first.
        self.assertIn('StrCmp $0 "${ROOT}\\$PreviousVersion" preview_installed', script)
        # Registration precedes the payload so an interrupted install can be repaired or removed.
        self.assertLess(script.index('WriteRegStr HKCU "${REG}" "InstallLocation" "$INSTDIR"'),
                        script.index('  File "'))
        self.assertIn("SetOverwrite on", script)
        self.assertNotIn("SetOverwrite off", script)
        # The uninstaller run in place by Setup leaves itself for Setup to replace.
        self.assertIn("StrCmp $EXEDIR $INSTDIR uninstalled", script)
        self.assertNotIn("RMDir /r", script)
        self.assertNotIn("HKLM", script)
        self.assertNotIn(build.UPGRADE_TEST_FILE, script)
        self.assertNotIn(build.UPGRADE_TEST_FILE, payload)

    def test_upgrade_check_setup_registers_an_older_version_with_one_extra_file(self):
        script, payload, result = self.staged_script(upgrade_test=True)
        self.assertEqual(result.name, "Recordbox-0.10.0-upgrade-test-setup.exe")
        self.assertIn('!define VERSION "0.10.0"', script)
        self.assertIn(f'  File "{Path("payload", build.UPGRADE_TEST_FILE)}"', script)
        self.assertIn(f'  Delete "$INSTDIR\\{build.UPGRADE_TEST_FILE}"', script)
        self.assertEqual({n: d for n, d in payload.items() if n != build.UPGRADE_TEST_FILE}, self.FIXTURE)
        self.assertNotEqual(result.name, "Recordbox-0.10.1-windows-x86_64-setup.exe")

    def test_previous_version_for_the_upgrade_check(self):
        for version, previous in (("0.11.5", "0.11.4"), ("0.12.0", "0.11.0"), ("1.0.0", "0.0.0"), ("2.3.10", "2.3.9")):
            with self.subTest(version=version):
                self.assertEqual(build.previous_version(version), previous)
        with self.assertRaises(build.PackageError):
            build.previous_version("0.0.0")

    @unittest.skipUnless(shutil.which("makensis"), "NSIS is not installed")
    def test_generated_script_compiles_with_nsis(self):
        for upgrade_test in (False, True):
            with self.subTest(upgrade_test=upgrade_test):
                output = self.output / ("upgrade" if upgrade_test else "release")

                def verify(archive, destination, *args):
                    for name, data in self.FIXTURE.items():
                        path = destination / archive.stem / name
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_bytes(data)
                    return {"files": [{"path": n} for n in self.FIXTURE if n != "runtime-manifest.json"]}

                with patch.object(build.prepare_release, "verify_package", side_effect=verify), \
                        patch.object(build.prepare_release, "verify_smoke"):
                    result = build.build(self.archive, self.smoke, self.commit, "0.10.1", build.sha256(self.archive),
                                         output, None, upgrade_test=upgrade_test)
                data = result.read_bytes()
                self.assertEqual(data[:2], b"MZ")
                self.assertIn(b"\xef\xbe\xad\xdeNullsoftInst", data)

    def test_smoke_evidence_reports_exactly_what_release_verification_requires(self):
        import installers
        smoke = Path(build.__file__).with_name("smoke.ps1").read_text()
        block = smoke.split("checks = [ordered]@{", 1)[1].split("}", 1)[0]
        self.assertEqual(sorted(re.findall(r"^\s*(\w+) = \$true$", block, re.M)), sorted(installers.CHECKS["windows"]))
        for field in ("schema = 1", f"kind = '{installers.KINDS['windows']}'", "installer = $setupName",
                      "installer_sha256 = ", "archive = ", "archive_sha256 = ", "source_commit = ", "version = $Version",
                      "platform = 'windows'; architecture = 'x86_64'", "New-Object Text.UTF8Encoding $false"):
            self.assertIn(field, smoke)
        # The downgrade refusal's exit code is the one the script sets.
        self.assertIn("if ($code -ne 3)", smoke)
        self.assertIn("SetErrorLevel 3", Path(build.__file__).with_name("installer.nsi").read_text())
        self.assertIn(build.UPGRADE_TEST_FILE, smoke)

    def test_compiler_source_paths_use_host_separators(self):
        for name in ("runtime-manifest.json", "controller-profiles/mixxx/MIDI profile.csv"):
            with self.subTest(name=name):
                path = PurePosixPath(name)
                self.assertEqual(build.compiler_file_source(path, PureWindowsPath),
                                 "payload\\" + name.replace("/", "\\"))
                self.assertEqual(build.compiler_file_source(path, PurePosixPath),
                                 "payload/" + name)

    def test_payload_disallows_special_and_reserved_paths(self):
        for path in ('../settings', 'file:ads', 'foo$bar', 'foo"bar',
                     'runtime-manifest.JSON', 'UniNstall.exe', 'x /file', '/random'):
            with self.subTest(path=path), self.assertRaises(build.PackageError):
                build.payload_paths({"files": [{"path": path}]})


if __name__ == "__main__":
    unittest.main()
