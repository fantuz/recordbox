from pathlib import Path, PurePosixPath, PureWindowsPath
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
