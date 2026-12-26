"""Exercise Debian wrapping with a synthetic, provenance-checked Linux archive."""
import io
import json
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import build_archive as archive
import build_debian_package as package
from test_release import executable, png


@unittest.skipUnless(shutil.which("dpkg-deb"), "dpkg-deb is required")
class DebianPackageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="recordbox-debian-test-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.commit = "ab" * 20
        self.source = self.root / "source"
        self.output = self.root / "output"
        files = {
            "VERSION": b"0.10.8\n",
            "app/Cargo.toml": b'[package]\nname="recordbox"\nversion="0.10.8"\n',
            "app/Cargo.lock": b'version=4\n[[package]]\nname="recordbox"\nversion="0.10.8"\n',
            "LICENSE": b"MIT fixture\n",
            "docs/VULKAN.md": b"Vulkan fixture\n",
            "app/assets/fonts/README.txt": b"Font fixture\n",
            "app/assets/brand/recordbox-icon-512.png": png(),
            "app/src/stems/vulkan/linear.wgsl": b"Vulkan projection shader fixture\n",
            "app/src/midi/profiles/mixxx/Example Profile.csv": b"@file,1,Fixture\n",
            "app/src/midi/profiles/mixxx/NOTICE.md": b"Profile fixture notice\n",
            "app/src/midi/profiles/mixxx/GPL-2.0.txt": b"Profile fixture licence\n",
            "packaging/Inter-OFL.txt": b"Inter fixture licence\n",
            archive.LINUX_AUDIO_CHECK: b"#!/usr/bin/env bash\necho 'audio check fixture'\n",
            archive.LINUX_LATENCY_GUIDE: b"# Linux low-latency guide fixture\n",
        }
        for name, content in files.items():
            path = self.source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
        binary = self.root / "recordbox"
        binary.write_bytes(executable("linux", "x86_64") + files["app/src/stems/vulkan/linear.wgsl"])
        binary.chmod(0o755)
        sonames = ("libc.so.6", "libasound.so.2", "libcrypto.so.3", "libgcc_s.so.1")
        info = archive.BinaryInfo("x86_64", {n: f"/usr/lib/{n}" for n in sonames},
                                  abi_versions={"GLIBC": "2.35"})
        with patch.object(archive, "inspect_binary", return_value=info), \
             patch.object(archive, "bundle_mp3_sources"):
            result = archive.build_archive(binary, self.source, self.root / "archive", "linux",
                                           "x86_64", self.commit, vulkan=True)
        self.bundle = Path(result["bundle"])
        self.archive = Path(result["archive"])

    def build(self, *, digest=None, commit=None):
        return package.build_debian_package(self.archive, self.source, commit or self.commit,
                                            digest or archive.sha256(self.archive), self.output)

    def test_real_deb_metadata_and_exact_payload(self):
        deb, checksum = self.build()
        fields = subprocess.check_output(["dpkg-deb", "--field", deb], text=True)
        self.assertIn("Package: recordbox\n", fields)
        self.assertIn("Version: 0.10.8\n", fields)
        self.assertIn("Architecture: amd64\n", fields)
        self.assertIn("Depends: libc6 (>= 2.35), libasound2t64 | libasound2, libgcc-s1, libssl3t64 | libssl3\n", fields)
        self.assertEqual(checksum.read_text(), f"{archive.sha256(deb)}  {deb.name}\n")
        self.assertFalse(deb.is_symlink())
        staged = self.root / "extracted"
        subprocess.run(["dpkg-deb", "-R", deb, staged], check=True)
        self.assertEqual({p.name for p in (staged / "DEBIAN").iterdir()}, {"control"})
        installed = staged / "usr/lib/recordbox"
        self.assertEqual(
            {p.relative_to(installed) for p in installed.rglob("*") if p.is_file()},
            {p.relative_to(self.bundle) for p in self.bundle.rglob("*") if p.is_file()},
        )
        for original in self.bundle.rglob("*"):
            if original.is_file():
                path = installed / original.relative_to(self.bundle)
                self.assertEqual(path.read_bytes(), original.read_bytes(), path.name)
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), stat.S_IMODE(original.stat().st_mode))
        check = installed / "tools/recordbox-linux-audio-check.sh"
        self.assertEqual(check.read_bytes(), (self.source / archive.LINUX_AUDIO_CHECK).read_bytes())
        self.assertEqual(stat.S_IMODE(check.stat().st_mode), 0o755)
        self.assertEqual((installed / "LINUX-LOW-LATENCY.md").read_bytes(),
                         (self.source / archive.LINUX_LATENCY_GUIDE).read_bytes())
        launcher = staged / "usr/bin/recordbox"
        self.assertIn(b'exec /usr/lib/recordbox/recordbox "$@"', launcher.read_bytes())
        self.assertEqual(stat.S_IMODE(launcher.stat().st_mode), 0o755)
        desktop = staged / "usr/share/applications/recordbox.desktop"
        self.assertIn("Exec=/usr/bin/recordbox\nIcon=recordbox\n", desktop.read_text())
        if shutil.which("desktop-file-validate"):
            subprocess.run(["desktop-file-validate", desktop], check=True)
        members = subprocess.check_output(["dpkg-deb", "--contents", deb], text=True)
        self.assertTrue(all("root/root" in row for row in members.splitlines()))

    def test_rejects_digest_and_commit_mismatches(self):
        with self.assertRaisesRegex(archive.PackageError, "SHA-256"):
            self.build(digest="0" * 64)
        with self.assertRaisesRegex(archive.PackageError, "source or target provenance"):
            self.build(commit="a" * 40)
        self.assertFalse(list(self.output.glob("*.deb")))

    def test_rejects_cuda_variant_and_unsafe_archive_entries(self):
        standard = self.archive
        self.archive = standard.with_name(standard.name.replace(".tar.gz", "-cuda12.tar.gz"))
        standard.rename(self.archive)
        with self.assertRaisesRegex(archive.PackageError, "non-CUDA"):
            self.build()
        self.archive.rename(standard)
        self.archive = standard
        with tarfile.open(self.archive, "w:gz") as bad:
            blob = tarfile.TarInfo("../escape")
            blob.size = 5
            bad.addfile(blob, io.BytesIO(b"wrong"))
        with self.assertRaisesRegex(archive.PackageError, "Unsafe artifact path"):
            self.build()
        self.assertFalse((self.root / "escape").exists())

    def test_rejects_unreviewed_runtime_dependencies_and_abi(self):
        metadata = self.bundle / "runtime-manifest.json"
        original = json.loads(metadata.read_bytes())
        for leaf, key, value, error in (
            ("target", "abi_versions", {"GLIBC": "2.36"}, "supported glibc"),
            ("runtime", "system_dependencies", ["libmystery.so.42"], "unreviewed Linux system"),
            ("target", "stems", "cuda12-sm61", "Wrong STEMS build variant"),
        ):
            with self.subTest(leaf=leaf, key=key):
                changed = {**original, leaf: {**original[leaf], key: value}}
                metadata.write_text(json.dumps(changed))
                archive.archive_bundle(self.bundle, self.archive, "linux")
                with self.assertRaisesRegex(archive.PackageError, error):
                    self.build()
                self.assertFalse(list(self.output.glob("*.deb")))

    def test_does_not_overwrite_existing_output(self):
        self.output.mkdir()
        existing = self.output / "Recordbox-0.10.8-linux-amd64.deb"
        existing.write_bytes(b"retained")
        with self.assertRaisesRegex(archive.PackageError, "already exists"):
            self.build()
        self.assertEqual(existing.read_bytes(), b"retained")


if __name__ == "__main__":
    unittest.main()
