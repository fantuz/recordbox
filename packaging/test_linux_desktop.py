import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import build_archive
import linux_desktop


class DesktopEntryTests(unittest.TestCase):
    def test_quotes_metacharacters_and_rejects_extra_lines(self):
        path = '/music & mixes/50%/"DJ"/$`/\\/recordbox'
        line = linux_desktop.entry(path).decode().splitlines()[3]
        self.assertEqual(line, r'Exec="/music & mixes/50%%/\\"DJ\\"/\\$\\`/\\\\/recordbox"')
        for invalid in ["relative", "/a=b", "/menu\nExec=/other", "/a\t/launcher"]:
            with self.assertRaises(ValueError):
                linux_desktop.entry(invalid)

    def test_register_twice_remove_twice_and_protect_other_installations(self):
        with tempfile.TemporaryDirectory() as root:
            home = Path(root)
            binary = "/opt/DJ mixes/recordbox"
            target = linux_desktop.register(home, binary, remove=True)
            self.assertFalse(target.parent.exists())
            for _ in range(2):
                linux_desktop.register(home, binary, remove=False)
                self.assertEqual(target.read_bytes(), linux_desktop.entry(binary))
            for remove in (False, True):
                with self.assertRaises(ValueError):
                    linux_desktop.register(home, "/other/recordbox", remove=remove)
            for _ in range(2):
                linux_desktop.register(home, binary, remove=True)
                self.assertFalse(target.exists())
            target.write_bytes(b"my custom launcher")
            for remove in (True, False):
                with self.assertRaises(ValueError):
                    linux_desktop.register(home, binary, remove=remove)
                self.assertEqual(target.read_bytes(), b"my custom launcher")

    def test_script_is_embedded_before_library_and_cuda_checks(self):
        for cuda in (True, False):
            script = build_archive.linux_launcher(cuda).decode()
            source = script.split("<<'RECORDBOX_DESKTOP'\n", 1)[1].split("\nRECORDBOX_DESKTOP\n", 1)[0]
            self.assertEqual(source.strip(), Path(linux_desktop.__file__).read_text(encoding="utf8").strip())
            self.assertLess(script.index("--install-desktop-entry"), script.index("export LD_LIBRARY_PATH"))
            self.assertTrue(script.rstrip().endswith('exec "$bundle_dir/bin/recordbox" "$@"'))

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux launcher")
    def test_tarball_menu_entry_does_not_start_recordbox_or_require_cuda(self):
        with tempfile.TemporaryDirectory() as root:
            bundle = Path(root) / "My DJ $mix"
            (bundle / "bin").mkdir(parents=True)
            binary = bundle / "bin/recordbox"
            binary.write_text("#!/bin/sh\nexit 42\n")
            binary.chmod(0o755)
            script = bundle / "recordbox"
            home = Path(root) / "xdg"
            env = dict(os.environ, XDG_DATA_HOME=str(home))
            for cuda in (False, True):
                script.write_bytes(build_archive.linux_launcher(cuda))
                script.chmod(0o755)
                subprocess.run([script, "--install-desktop-entry"], env=env, check=True)
                target, = (home / "applications").glob("*.desktop")
                self.assertEqual(target.read_bytes(), linux_desktop.entry(str(script)))
                subprocess.run([script, "--remove-desktop-entry"], env=env, check=True)
                self.assertFalse(target.exists())
                target.symlink_to(binary)
                result = subprocess.run([script, "--remove-desktop-entry"], env=env, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertTrue(target.is_symlink())
                target.unlink()
