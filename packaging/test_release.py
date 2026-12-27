"""Synthetic native archives exercise release verification without running code."""
import copy
import hashlib
import json
from pathlib import Path
import plistlib
import shutil
import stat
import struct
import tempfile
import unittest
from unittest.mock import patch
import zipfile
import zlib

import build_cuda12
import build_archive as package
import db_helper_kit
import prepare_release as release
from test_archives import add_linux_audio_check


class DownloadNotesTests(unittest.TestCase):
    def setUp(self):
        self.notes = (Path(release.__file__).resolve().parents[1] / "docs/releases/0.5.0.md").read_text()

    def test_current_release_links_all_six_assets_and_tagged_guide(self):
        body = release.render_release_downloads(self.notes, "fantuz/recordbox", "v0.5.0")
        names = {f"Recordbox-0.5.0-{platform}-{arch}" + (".tar.gz" if platform == "linux" else ".zip")
                 for platform, arch in release.TARGETS} | {"SHA256SUMS", "COMMIT-LOG.txt"}
        for name in names:
            self.assertIn(f"[`{name}`](https://github.com/fantuz/recordbox/releases/download/v0.5.0/{name})", body)
        self.assertIn("https://github.com/fantuz/recordbox/blob/v0.5.0/docs/BUILD-AND-PACKAGING.md", body)

    def test_preview_links_start_with_the_first_cuda_release(self):
        self.assertNotIn("-cuda12.", release.render_release_downloads(self.notes, "test/recordbox", "v0.5.4"))
        body = release.render_release_downloads(self.notes, "test/recordbox", "v0.5.5")
        for target in ("windows-x86_64-cuda12.zip", "linux-x86_64-cuda12.tar.gz"):
            self.assertIn(f"https://github.com/test/recordbox/releases/download/v0.5.5/Recordbox-0.5.5-{target}", body)

    def test_radeon_archive_and_platform_labels_follow_the_release_version(self):
        previous = release.render_release_downloads(self.notes, "test/recordbox", "v0.5.5")
        self.assertNotIn("-directml.zip", previous)
        self.assertIn("| Windows x64, experimental |", previous)
        body = release.render_release_downloads(self.notes, "test/recordbox", "v0.5.6")
        self.assertIn("| Windows x64 |", body)
        self.assertIn("| Linux x64, experimental |", body)
        self.assertNotIn("Windows x64, experimental", body)
        self.assertIn("https://github.com/test/recordbox/releases/download/v0.5.6/Recordbox-0.5.6-windows-x86_64-directml.zip", body)
        self.assertEqual(len(list(package.release_archives("0.5.6"))), 7)

    def test_linux_vulkan_download_starts_with_0_6_0(self):
        for version, expected_count in (("0.5.8", 7), ("0.6.0", 8), ("0.6.1", 8)):
            with self.subTest(version=version):
                archives = list(package.release_archives(version))
                body = release.render_release_downloads(self.notes, "test/recordbox", f"v{version}")
                self.assertEqual(len(archives), expected_count)
                name = f"Recordbox-{version}-linux-x86_64-vulkan.tar.gz"
                if version == "0.5.8":
                    self.assertNotIn(name, body)
                else:
                    self.assertIn(("linux", "x86_64", "vulkan", name), archives)
                    self.assertIn(f"| Linux x64, experimental, Vulkan + CPU STEMS | [`{name}`]"
                                  f"(https://github.com/test/recordbox/releases/download/v{version}/{name}) |", body)

    def test_windows_on_arm_and_asio_downloads_start_with_0_9_21(self):
        self.assertEqual(len(list(package.release_archives("0.9.20"))), 8)
        archives = list(package.release_archives("0.9.21"))
        self.assertEqual(len(archives), 10)
        self.assertIn(("windows", "arm64", "", "Recordbox-0.9.21-windows-arm64.zip"), archives)
        self.assertIn(("windows", "x86_64", "asio", "Recordbox-0.9.21-windows-x86_64-asio.zip"), archives)
        previous = release.render_release_downloads(self.notes, "test/recordbox", "v0.9.20")
        self.assertNotIn("Windows on Arm", previous); self.assertNotIn("-asio.zip", previous)
        body = release.render_release_downloads(self.notes, "test/recordbox", "v0.9.21")
        base = "https://github.com/test/recordbox/releases/download/v0.9.21"
        for label, name in (("Windows on Arm", "Recordbox-0.9.21-windows-arm64.zip"),
                            ("Windows x64, ASIO outputs (GPLv3)", "Recordbox-0.9.21-windows-x86_64-asio.zip")):
            self.assertIn(f"| {label} | [`{name}`]({base}/{name}) |", body)

    def test_consolidated_downloads_start_with_0_10_0(self):
        self.assertEqual(len(list(package.release_archives("0.9.23"))), 10)
        archives = list(package.release_archives("0.10.0"))
        self.assertEqual(len(archives), 7)
        self.assertFalse(any(variant in {"directml", "asio", "vulkan"} for _, _, variant, _ in archives))
        body = release.render_release_downloads(self.notes, "test/recordbox", "v0.10.0")
        base = "https://github.com/test/recordbox/releases/download/v0.10.0"
        for label, name in (("Windows x64 (Windows ML, DirectML, ASIO; GPLv3)", "Recordbox-0.10.0-windows-x86_64.zip"),
                            ("Windows x64, NVIDIA CUDA 12 (ASIO; GPLv3)", "Recordbox-0.10.0-windows-x86_64-cuda12.zip"),
                            ("Linux x64 (Vulkan)", "Recordbox-0.10.0-linux-x86_64.tar.gz"),
                            ("Windows on Arm", "Recordbox-0.10.0-windows-arm64.zip")):
            self.assertIn(f"| {label} | [`{name}`]({base}/{name}) |", body)
        self.assertIn("--package-check", body)
        block = body[body.index("<!-- recordbox-downloads:start -->"):body.index("<!-- recordbox-downloads:end -->")].lower()
        self.assertNotIn("preview", block); self.assertNotIn("experimental", block)

    def test_radeon_runtime_verification_rejects_a_missing_or_modified_file(self):
        from unittest.mock import patch
        from hashlib import sha256
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            hashes = {"onnxruntime.dll": sha256(b"runtime").hexdigest(),
                      "ort-LICENSE.txt": sha256(b"license").hexdigest()}
            with patch.dict(package.directml_runtime.FILES, hashes, clear=True):
                (root / "onnxruntime.dll").write_bytes(b"runtime")
                with self.assertRaisesRegex(ValueError, "ort-LICENSE"):
                    package.directml_runtime.verify(root, packaged=True)
                (root / "runtime-notices").mkdir()
                (root / "runtime-notices/ort-LICENSE.txt").write_bytes(b"license")
                package.directml_runtime.verify(root, packaged=True)
                (root / "onnxruntime.dll").write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "onnxruntime"):
                    package.directml_runtime.verify(root, packaged=True)

    def test_cuda_source_override_recovers_partial_cache_and_reuses_a_complete_copy(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(build_cuda12, "pascal_kernel_copy", shutil.copytree):
            root = Path(tmp)
            source = root / "upstream"
            source.mkdir()
            (source / "Cargo.toml").write_text("[package]")
            (source / "kernel.cu").write_text("compiled kernel")
            partial = root / "partial"
            partial.mkdir()
            (partial / "kernel.cu").write_text("partial")
            with build_cuda12.kernel_override(source, partial) as used:
                self.assertNotEqual(used, partial)
                self.assertEqual((used / "Cargo.toml").read_text(), "[package]")
                self.assertEqual((used / "kernel.cu").read_text(), "compiled kernel")
            self.assertEqual((partial / "kernel.cu").read_text(), "partial")
            stable = root / "stable"
            for _ in range(2):
                with build_cuda12.kernel_override(source, stable) as used:
                    self.assertEqual(used, stable)

    def test_preview_requires_both_pascal_kernels_and_nvidia_imports(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "recordbox.exe"
            imports = ["nvcuda.dll", "cublas64_12.dll"]
            binary.write_bytes(b"MZ")
            with self.assertRaises(package.PackageError):
                package.check_cuda_binary(binary, imports, "windows")
            binary.write_bytes(b".target sm_61\n.entry conv1d_f32(\n.entry softmax_f32(")
            package.check_cuda_binary(binary, imports, "windows")
            with self.assertRaises(package.PackageError):
                package.check_cuda_binary(binary, ["nvcuda.dll"], "windows")

    def test_copied_download_block_refreshes_future_version_and_repository(self):
        old = release.render_release_downloads(self.notes, "fantuz/recordbox", "v0.5.0")
        body = release.render_release_downloads(old, "adamsardo/recordbox", "v0.6.0")
        block = body.split("<!-- recordbox-downloads:start -->", 1)[1].split("<!-- recordbox-downloads:end -->", 1)[0]
        self.assertNotIn("0.5.0", block); self.assertNotIn("fantuz/recordbox", block)
        for platform, arch in release.TARGETS:
            name = f"Recordbox-0.6.0-{platform}-{arch}" + (".tar.gz" if platform == "linux" else ".zip")
            self.assertIn(f"https://github.com/adamsardo/recordbox/releases/download/v0.6.0/{name}", block)
        self.assertIn("https://github.com/adamsardo/recordbox/blob/v0.6.0/docs/BUILD-AND-PACKAGING.md", block)

    def test_semver_build_metadata_is_encoded_in_tag_and_asset_urls(self):
        body = release.render_release_downloads("# Release\n", "another/recordbox", "v0.6.0-rc.1+build.2")
        self.assertIn("/download/v0.6.0-rc.1%2Bbuild.2/Recordbox-0.6.0-rc.1%2Bbuild.2-macos-arm64.zip", body)
        self.assertIn("/blob/v0.6.0-rc.1%2Bbuild.2/docs/BUILD-AND-PACKAGING.md", body)
        self.assertIn("[`Recordbox-0.6.0-rc.1+build.2-macos-arm64.zip`]", body)

    def test_rendering_is_idempotent_without_duplicate_tables(self):
        body = release.render_release_downloads(self.notes, "fantuz/recordbox", "v0.5.0")
        self.assertEqual(release.render_release_downloads(body, "fantuz/recordbox", "v0.5.0"), body)
        for text in ("## Downloads", "| Platform | Archive |", "<!-- recordbox-downloads:start -->", "<!-- recordbox-downloads:end -->"):
            self.assertEqual(body.count(text), 1)

    def test_first_launch_links_follow_the_target_tag_and_refresh_once(self):
        tag = "v0.8.2-rc.1+build.2"
        repo = "another/recordbox"
        notes = release.render_release_downloads(self.notes, "previous/recordbox", "v0.8.2-rc.1", has_macos_guide=True)
        body = release.render_release_downloads(notes, repo, tag, has_macos_guide=True)
        self.assertEqual(body, release.render_release_downloads(body, repo, tag, has_macos_guide=True))
        self.assertNotIn("previous/recordbox", body)
        self.assertEqual(body.count("https://github.com/another/recordbox/blob/v0.8.2-rc.1%2Bbuild.2/docs/MACOS-FIRST-LAUNCH.md"), 1)
        self.assertEqual(body.count("https://support.apple.com/en-us/102445"), 1)
        self.assertIn("System Settings → Privacy & Security → Open Anyway", body)
        self.assertLess(body.index("Open Anyway"), body.index("| macOS Apple Silicon |"))
        historical = release.render_release_downloads(body, "fantuz/recordbox", "v0.5.0")
        self.assertEqual(historical, release.render_release_downloads(self.notes, "fantuz/recordbox", "v0.5.0"))

    def test_current_release_template_places_all_links_before_change_notes(self):
        root = Path(release.__file__).resolve().parents[1]
        version = (root / "VERSION").read_text().strip()
        notes = (root / "docs" / "releases" / f"{version}.md").read_text()
        repo, tag = "phantom/recordbox", f"v{version}"
        body = release.validate_release_notes_template(notes, repo, tag)
        self.assertEqual(body.count("\n## Downloads\n"), 1)
        first_section = next(line for line in body.splitlines() if line.startswith("## "))
        self.assertEqual(first_section, "## Downloads")
        assets = [name for *_, name in package.release_archives(version)] + ["SHA256SUMS", "COMMIT-LOG.txt"]
        for name in assets:
            self.assertEqual(body.count(f"](https://github.com/{repo}/releases/download/{tag}/{name})"), 1)

    def test_current_template_rejects_hidden_late_missing_or_manual_downloads(self):
        start, end = release.DOWNLOADS_START, release.DOWNLOADS_END
        intro = "# Release\n\nSummary.\n\n"
        for notes in (
            intro, intro + end + "\n" + start,
            intro + "## Changes\n\n" + start + "\n" + end,
            intro + "```markdown\n\n" + start + "\n" + end + "\n```",
            intro + start + "\nold URLs\n" + end,
            intro + start + "\n" + end + "\n\n## Downloads\n",
        ):
            with self.subTest(notes=notes), self.assertRaises(package.PackageError):
                release.validate_release_notes_template(notes, "fantuz/recordbox", "v0.10.5")

    def test_missing_downloads_section_is_appended_and_other_notes_are_unchanged(self):
        notes = "# Next release\n\n## Changes\n\nKeep these changes.\n<!-- recordbox-release-source: source -->\n"
        body = release.render_release_downloads(notes, "fantuz/recordbox", "v0.6.0")
        self.assertTrue(body.startswith(notes + "\n<!-- recordbox-downloads:start -->\n## Downloads"))

    def test_legacy_section_replacement_preserves_surrounding_notes(self):
        prefix = "# Release\n\n<!-- recordbox-release-source: source -->\n\n"
        suffix = "## Known limitations\n\nKeep this exact text.\n"
        notes = prefix + "## Downloads\n\nOld table.\n\n" + suffix
        body = release.render_release_downloads(notes, "fantuz/recordbox", "v0.6.0")
        self.assertTrue(body.startswith(prefix)); self.assertTrue(body.endswith(suffix))
        self.assertNotIn("Old table.", body)

    def test_malformed_or_duplicate_markers_are_rejected(self):
        start, end = "<!-- recordbox-downloads:start -->", "<!-- recordbox-downloads:end -->"
        for notes in (start, end, end + start, start + start + end, start + end + end,
                      "<!-- recordbox-downloads:start-->" + end):
            with self.subTest(notes=notes), self.assertRaisesRegex(package.PackageError, "marker"):
                release.render_release_downloads(notes, "fantuz/recordbox", "v0.6.0")


def executable(platform, architecture):
    if platform == "macos":
        return struct.pack("<IIIIIIII", 0xFEEDFACF, 0x100000C if architecture == "arm64" else 0x1000007,
                           0, 2, 1, 72, 0, 0) + struct.pack("<II", 0x19, 72) + bytes(64)
    if platform == "windows":
        dos = bytearray(64); dos[:2] = b"MZ"; struct.pack_into("<I", dos, 60, 64)
        return bytes(dos) + b"PE\0\0" + struct.pack("<HHIIIHH", 0xAA64 if architecture == "arm64" else 0x8664, 1, 0, 0, 0, 112, 2) + b"\x0b\x02" + bytes(110 + 40)
    return (b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHIQQQIHHHHHH", 3, 62, 1, 0x400000,
            64, 0, 0, 64, 56, 1, 0, 0, 0) + struct.pack("<IIQQQQQQ", 1, 5, 0, 0x400000, 0, 120, 120, 4096))


def png():
    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(b"\0\xff\0\0\xff")) + chunk(b"IEND", b"")


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="recordbox-release-tests-")
        self.addCleanup(temporary.cleanup); self.root = Path(temporary.name)
        self.source = self.root / "source"; (self.source / "app/assets/fonts").mkdir(parents=True)
        (self.source / "packaging").mkdir(); (self.source / "docs/releases").mkdir(parents=True)
        (self.source / "VERSION").write_text("0.5.0\n")
        # The CRLF test converts this LF source into a simulated Windows checkout.
        (self.source / "app/Cargo.toml").write_text('[package]\nname="recordbox"\nversion="0.5.0"\n', newline="\n")
        (self.source / "app/Cargo.lock").write_text('version=4\n[[package]]\nname="recordbox"\nversion="0.5.0"\n', newline="\n")
        (self.source / "LICENSE").write_text("MIT fixture license\n")
        profiles = self.source / "app/src/midi/profiles/mixxx"
        profiles.mkdir(parents=True)
        (profiles / "BCD3000 Advanced.csv").write_bytes(b"@file,1,Public test profile\n")
        (profiles / "NOTICE.md").write_text("Fixture data notice\n")
        (profiles / "GPL-2.0.txt").write_text("Fixture license notice\n")
        (self.source / "app/assets/fonts/README.txt").write_text("Inter font notice\n")
        shutil.copyfile(Path(package.__file__).parent / "Inter-OFL.txt", self.source / "packaging/Inter-OFL.txt")
        (self.source / "docs/releases/0.5.0.md").write_text("# Recordbox 0.5.0\n\nTested native archives.\n")
        add_linux_audio_check(self.source)
        self.commit = "a" * 40; self.input = self.root / "input"; self.output = self.root / "staged"
        self.packages = self.input / "packages"; self.smoke = self.input / "smoke"
        self.packages.mkdir(parents=True); self.smoke.mkdir()
        self.names = {}; self.bundles = {}
        for platform, architecture in release.TARGETS:
            binary = self.root / "binary"; binary.write_bytes(executable(platform, architecture)); binary.chmod(0o755)
            info = package.BinaryInfo(architecture, {"/usr/lib/libSystem.B.dylib": "/usr/lib/libSystem.B.dylib"}, "11.0") if platform == "macos" else package.BinaryInfo(architecture)
            with patch.object(package, "inspect_binary", return_value=info), \
                 patch.object(package, "encode_macos_plist", side_effect=plistlib.dumps):
                result = package.build_archive(binary, self.source, self.root / f"built-{platform}-{architecture}",
                                               platform, architecture, self.commit)
            archive = Path(result["archive"]); self.names[platform, architecture] = archive.name
            self.bundles[platform, architecture] = Path(result["bundle"])
            shutil.copyfile(archive, self.packages / archive.name)
            shutil.copyfile(str(archive) + ".sha256", self.packages / (archive.name + ".sha256"))
            directory = self.smoke / f"smoke-{platform}-{architecture}-{self.commit}"; directory.mkdir()
            report = {"status": "passed", "synthetic_data_only": True, "archive": archive.name,
                      "archive_sha256": result["sha256"], "source_commit": self.commit,
                      "target": result["manifest"]["target"], "process_returncode": 0,
                      "profile_created": True, "database_created": True, "screenshot": {"width": 1, "height": 1}}
            (directory / "smoke.json").write_text(json.dumps(report)); (directory / "synthetic-window.png").write_bytes(png())
            (directory / "application.log").write_text("synthetic native CI fixture\n")
        self.log = f"commit {self.commit}\nAuthor: Example <example@example.com>\nDate: 2026-11-19\n\nRelease fixtures\n"

    def stage(self, tag="v0.5.0", **kwargs):
        with patch.object(release, "get_commit_log", return_value=self.log):
            return release.prepare_release(self.input, self.output, self.source, self.commit, tag, "fixture-owner/recordbox", **kwargs)

    def test_windows_executables_must_match_the_requested_architecture(self):
        for architecture, other in (("x86_64", "arm64"), ("arm64", "x86_64")):
            with self.subTest(architecture=architecture):
                path = self.root / f"recordbox-{architecture}.exe"; path.write_bytes(executable("windows", architecture))
                release.verify_machine(path, "windows", architecture)
                with self.assertRaisesRegex(package.PackageError, "Wrong PE architecture"):
                    release.verify_machine(path, "windows", other)

    def report_path(self, platform="macos", architecture="arm64"):
        return self.smoke / f"smoke-{platform}-{architecture}-{self.commit}" / "smoke.json"

    def refresh_checksum(self, platform="macos", architecture="arm64"):
        name = self.names[platform, architecture]; checksum = package.sha256(self.packages / name)
        (self.packages / (name + ".sha256")).write_text(f"{checksum}  {name}\n")
        path = self.report_path(platform, architecture); report = json.loads(path.read_text())
        report["archive_sha256"] = checksum; path.write_text(json.dumps(report))

    def change_zip(self, change, platform="macos", architecture="arm64"):
        path = self.packages / self.names[platform, architecture]
        with zipfile.ZipFile(path) as source:
            entries = [(copy.copy(member), source.read(member)) for member in source.infolist()]
        change(entries)
        with zipfile.ZipFile(path, "w") as target:
            for member, data in entries: target.writestr(member, data)
        self.refresh_checksum(platform, architecture)

    def change_manifest(self, change, platform="macos", architecture="arm64"):
        def mutate(entries):
            for i, (member, data) in enumerate(entries):
                if member.filename.endswith("/runtime-manifest.json"):
                    manifest = json.loads(data); change(manifest)
                    entries[i] = (member, json.dumps(manifest).encode())
        self.change_zip(mutate, platform, architecture)

    def replace_product_file(self, suffix, data):
        def mutate(entries):
            name = next(member.filename for member, _ in entries if member.filename.endswith(suffix))
            for i, (member, old) in enumerate(entries):
                if member.filename == name: entries[i] = (member, data)
                elif member.filename.endswith("/runtime-manifest.json"):
                    manifest = json.loads(old)
                    row = next(r for r in manifest["files"] if name.endswith("/" + r["path"]))
                    row.update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
                    entries[i] = (member, json.dumps(manifest).encode())
        self.change_zip(mutate)

    def test_valid_four_platform_release_has_exact_assets_and_source_marker(self):
        self.log += "\n## Downloads\n<!-- recordbox-downloads:start -->\nCommit text must remain unchanged.\n"
        self.stage()
        assets = self.output / "assets"
        self.assertEqual({p.name for p in assets.iterdir()}, set(self.names.values()) | {"COMMIT-LOG.txt", "SHA256SUMS"})
        sums = (assets / "SHA256SUMS").read_text().splitlines(); self.assertEqual(len(sums), 5)
        for line in sums:
            digest, name = line.split("  "); self.assertEqual(digest, package.sha256(assets / name))
        body = (self.output / "body.md").read_text()
        self.assertNotIn("MACOS-FIRST-LAUNCH.md", body)
        self.assertNotIn("CDHash", body)
        self.assertIn(f"<!-- recordbox-release-source: {self.commit} -->", body)
        self.assertIn("Tested native archives.", body)
        self.assertEqual(body.count("<!-- recordbox-downloads:start -->"), 1)
        self.assertEqual((assets / "COMMIT-LOG.txt").read_text(), self.log)
        for name in set(self.names.values()) | {"COMMIT-LOG.txt", "SHA256SUMS"}:
            self.assertIn(f"[`{name}`](https://github.com/fixture-owner/recordbox/releases/download/v0.5.0/{name})", body)

    def test_history_larger_than_github_description_limit_remains_downloadable_in_full(self):
        self.stage()
        original_body = (self.output / "body.md").read_bytes()
        self.output = self.root / "staged-long-history"
        self.log += "Long history entry\n" * 8_000
        self.assertGreater(len(self.log), release.GITHUB_RELEASE_BODY_LIMIT)
        self.stage()
        self.assertEqual((self.output / "body.md").read_bytes(), original_body)
        assets = self.output / "assets"
        self.assertEqual((assets / "COMMIT-LOG.txt").read_text(), self.log)
        self.assertIn(f"{package.sha256(assets / 'COMMIT-LOG.txt')}  COMMIT-LOG.txt",
                      (assets / "SHA256SUMS").read_text().splitlines())

    def test_oversized_release_description_fails_before_staging(self):
        notes = self.source / "docs/releases/0.5.0.md"
        notes.write_text("x" * release.GITHUB_RELEASE_BODY_LIMIT)
        with self.assertRaisesRegex(package.PackageError, "GitHub allows 125,000"):
            self.stage()
        self.assertFalse(self.output.exists())

    def test_stage_links_to_mac_first_launch_guide_only_if_in_release_checkout(self):
        (self.source / "docs/MACOS-FIRST-LAUNCH.md").write_text("# Open recordbox on macOS\n")
        self.stage()
        body = (self.output / "body.md").read_text()
        self.assertIn("https://github.com/fixture-owner/recordbox/blob/v0.5.0/docs/MACOS-FIRST-LAUNCH.md", body)
        self.assertNotIn("Archives are unsigned", body)
        self.assertIn(f"<!-- recordbox-release-source: {self.commit} -->", body)

    def test_signed_mac_release_requires_native_signature_evidence_for_each_zip(self):
        with self.assertRaisesRegex(package.PackageError, r"required macOS bundle signature \(ad-hoc or Developer ID\)"):
            self.stage(require_macos_ad_hoc_signature=True)

        def signed_manifest(manifest):
            manifest["distribution"] = package.MACOS_AD_HOC_DISTRIBUTION
            manifest["files"] = [row for row in manifest["files"] if row["path"] not in package.MACOS_SIGNATURE_FILES]

        def signature_entry(entries):
            member = zipfile.ZipInfo("Recordbox.app/" + package.MACOS_SEAL)
            member.create_system = 3
            member.external_attr = (stat.S_IFREG | 0o644) << 16
            entries.append((member, b"signature fixture"))

        (self.source / "docs/MACOS-FIRST-LAUNCH.md").write_text("# Open recordbox on macOS\n")
        for architecture in ("arm64", "x86_64"):
            self.change_manifest(signed_manifest, "macos", architecture)
            self.change_zip(signature_entry, "macos", architecture)

        with self.assertRaisesRegex(package.PackageError, "Native smoke did not verify the macOS bundle signature"):
            self.stage(require_macos_ad_hoc_signature=True)

        for architecture in ("arm64", "x86_64"):
            path = self.report_path("macos", architecture)
            report = json.loads(path.read_text())
            report["macos_bundle_signature"] = "ad-hoc"
            path.write_text(json.dumps(report))

        # Historical signed smoke artifacts predate the executable identity.
        self.stage(require_macos_ad_hoc_signature=True)
        self.assertNotIn("CDHash", (self.output / "body.md").read_text())
        self.output = self.root / "staged-identities"
        for arch, cdhash in (("arm64", "1" * 40), ("x86_64", "2" * 40)):
            path = self.report_path("macos", arch)
            report = json.loads(path.read_text())
            report.update(macos_cdhash=cdhash, macos_executable_sha256=hashlib.sha256(executable("macos", arch)).hexdigest())
            path.write_text(json.dumps(report))
        self.stage(require_macos_ad_hoc_signature=True)
        body = (self.output / "body.md").read_text()
        self.assertIn("The Mac apps carry an ad-hoc bundle signature.", body)
        self.assertIn(f"| arm64 | `{'1' * 40}` |", body)
        self.assertIn(f"| x86_64 | `{'2' * 40}` |", body)
        self.assertNotIn("CDHash", (self.output / "assets/SHA256SUMS").read_text())

        # Repacking another executable and refreshing the archive digest still
        # cannot reuse the former native signed-executable evidence.
        def change_binary(entries):
            for i, (member, data) in enumerate(entries):
                if member.filename.endswith("/" + package.MACOS_ENTRYPOINT):
                    entries[i] = (member, data + b"repacked")
        self.change_zip(change_binary)
        self.output = self.root / "wrong-identity"
        with self.assertRaisesRegex(package.PackageError, "executable digest differs"):
            self.stage(require_macos_ad_hoc_signature=True)

    def test_new_signed_release_requires_a_valid_cdhash(self):
        path = self.report_path()
        report = json.loads(path.read_text())
        report["macos_bundle_signature"] = "ad-hoc"
        manifest = {"version": "0.9.17-rc.1", "target": report["target"], "distribution": package.MACOS_AD_HOC_DISTRIBUTION}
        archive = self.packages / report["archive"]
        for extra in ({}, {"macos_cdhash": "bad"}, {"macos_cdhash": ["a" * 40]}):
            with self.subTest(extra=extra):
                path.write_text(json.dumps(report | extra))
                with self.assertRaisesRegex(package.PackageError, "no valid macOS executable CDHash"):
                    release.verify_smoke(path.parent, archive, manifest, self.commit, "macos")
        path.write_text(json.dumps(report | {"macos_cdhash": "a" * 40}))
        with self.assertRaisesRegex(package.PackageError, "executable digest differs"):
            release.verify_smoke(path.parent, archive, manifest, self.commit, "macos", macos_executable=archive)

    def test_verify_linux_archive_binds_the_audio_check_to_the_tagged_source(self):
        archive = self.packages / self.names["linux", "x86_64"]
        def verify(directory, packaged=archive):
            return release.verify_package(packaged, self.root / directory, self.source, "0.5.0",
                                          self.commit, "linux", "x86_64")
        verify("valid")
        script = self.source / package.LINUX_AUDIO_CHECK
        original = script.read_bytes()
        script.write_bytes(original + b"# changed after the tag\n")
        with self.assertRaisesRegex(package.PackageError, "Linux audio check"):
            verify("changed-script")
        script.write_bytes(original)
        guide = self.source / package.LINUX_LATENCY_GUIDE
        guide.write_text("changed guide\n")
        with self.assertRaisesRegex(package.PackageError, "Linux low-latency guide"):
            verify("changed-guide")
        guide.unlink()
        script.unlink()
        verify("tag-before-the-check")  # Older tags have neither, so nothing to compare.
        add_linux_audio_check(self.source)
        # A copy without its executable bit is refused even when the manifest agrees.
        bundle = self.bundles["linux", "x86_64"]
        (bundle / "tools/recordbox-linux-audio-check.sh").chmod(0o644)
        manifest_path = bundle / "runtime-manifest.json"
        manifest = json.loads(manifest_path.read_text())
        for row in manifest["files"]:
            if row["path"] == "tools/recordbox-linux-audio-check.sh":
                row["mode"] = "0644"
        manifest_path.write_text(json.dumps(manifest))
        tampered = self.root / "tampered" / archive.name
        tampered.parent.mkdir()
        package.archive_bundle(bundle, tampered, "linux")
        with self.assertRaisesRegex(package.PackageError, "Linux audio check"):
            verify("not-executable", tampered)

    def test_verify_linux_vulkan_archive_against_tagged_shader_and_guide(self):
        shader = self.source / "app/src/stems/vulkan/linear.wgsl"
        shader.parent.mkdir(parents=True)
        shader.write_text("test projection shader")
        guide = self.source / "docs/VULKAN.md"
        guide.write_text("Vulkan setup guide")
        binary = self.root / "vulkan-binary"
        binary.write_bytes(executable("linux", "x86_64") + shader.read_bytes())
        with patch.object(package, "inspect_binary", return_value=package.BinaryInfo("x86_64")):
            result = package.build_archive(binary, self.source, self.root / "vulkan-bundle",
                                           "linux", "x86_64", self.commit, vulkan=True)
        def verify(directory):
            return release.verify_package(Path(result["archive"]), self.root / directory, self.source,
                                          "0.5.0", self.commit, "linux", "x86_64", "vulkan")

        self.assertEqual(verify("valid")["target"]["stems"], "vulkan")
        guide.write_text("changed guide")
        with self.assertRaisesRegex(package.PackageError, "Wrong Vulkan setup guide"):
            verify("changed-guide")
        shader.write_text("changed shader")
        with self.assertRaisesRegex(package.PackageError, "projection shader"):
            verify("changed-shader")

    def test_tag_mismatch_or_existing_output_is_refused(self):
        with self.assertRaisesRegex(package.PackageError, "Tag"): self.stage("v0.5.1")
        self.output.mkdir(); (self.output / "keep").write_text("existing")
        with self.assertRaisesRegex(package.PackageError, "already exists"): self.stage()
        self.assertEqual((self.output / "keep").read_text(), "existing")

    def test_missing_extra_and_corrupted_package_inputs_are_refused(self):
        sidecar = self.packages / (next(iter(self.names.values())) + ".sha256")
        original = sidecar.read_bytes(); sidecar.write_text("wrong checksum\n")
        with self.assertRaisesRegex(package.PackageError, "checksum"): self.stage()
        sidecar.write_bytes(original); extra = self.packages / "other.zip"; extra.write_bytes(b"unexpected")
        with self.assertRaisesRegex(package.PackageError, "package files"): self.stage()
        extra.unlink(); sidecar.unlink()
        with self.assertRaisesRegex(package.PackageError, "package files"): self.stage()
        self.assertFalse(self.output.exists())

    def test_optional_smoke_diagnostics_keep_the_release_file_set(self):
        for platform, filename, field, detail in (
            ("linux", "menu.log", "desktop_entry", {"gio": "passed", "profile_preserved": True}),
            ("macos", "stems-demo.json", "stems_demo", {"backend": "CPU", "forced_cpu": False}),
        ):
            directory = self.smoke / f"smoke-{platform}-x86_64-{self.commit}"
            extra = directory / filename
            extra.write_text(json.dumps(detail))
            with self.assertRaisesRegex(package.PackageError, "Unexpected smoke artifact files"):
                self.stage()
            self.assertFalse(self.output.exists())
            extra.unlink()
            path = directory / "smoke.json"
            report = json.loads(path.read_text())
            report[field] = detail
            path.write_text(json.dumps(report))
        self.stage()

    def test_failed_mixed_or_incomplete_smoke_never_stages(self):
        path = self.report_path(); original = json.loads(path.read_text())
        for key, value in (("status", "failed"), ("source_commit", "b" * 40), ("archive_sha256", "0" * 64),
                           ("process_returncode", False), ("profile_created", False), ("database_created", False),
                           ("screenshot", {"width": 2, "height": 1}),
                           ("windows_opengl_test_driver", {"temporary_override": True})):
            with self.subTest(key=key):
                report = dict(original); report[key] = value; path.write_text(json.dumps(report))
                with self.assertRaises(package.PackageError): self.stage()
                self.assertFalse(self.output.exists())
        path.write_text(json.dumps(original))
        (path.parent / "synthetic-window.png").write_bytes(png()[:-2])
        with self.assertRaises(package.PackageError): self.stage()

    def test_forged_manifest_source_version_and_file_list_are_refused(self):
        path = self.packages / self.names["macos", "arm64"]; original = path.read_bytes()
        changes = [lambda m: m.update(version="0.4.0"), lambda m: m["source"].update(commit="b" * 40),
                   lambda m: m["source"].update(cargo_lock_sha256="0" * 64),
                   lambda m: m["files"].append(dict(m["files"][0])),
                   lambda m: m["files"][0].update(mode="0777")]
        for change in changes:
            path.write_bytes(original); self.refresh_checksum(); self.change_manifest(change)
            with self.assertRaises(package.PackageError): self.stage()
            self.assertFalse(self.output.exists())

    def test_windows_host_uses_encoded_zip_modes_and_posix_hosts_still_check_extracted_modes(self):
        platform, arch = "windows", "x86_64"
        archive = self.packages / self.names[platform, arch]
        extract = release.extract_archive

        def non_posix_extract(*args):
            bundle = extract(*args)
            for path in bundle.rglob("*"):
                if path.is_file():
                    path.chmod(0o666)
            return bundle

        def verify(name):
            return release.verify_package(archive, self.root / name, self.source, "0.5.0",
                                          self.commit, platform, arch)

        with patch.object(release, "extract_archive", side_effect=non_posix_extract):
            with patch.object(release, "checks_extracted_permissions", return_value=True):
                with self.assertRaisesRegex(package.PackageError, "Manifest file mismatch"):
                    verify("strict")
            with patch.object(release, "checks_extracted_permissions", return_value=False):
                verify("windows-host")

                def strip_executable_mode(entries):
                    for member, _ in entries:
                        if member.filename.endswith("/recordbox.exe"):
                            member.external_attr = (stat.S_IFREG | 0o644) << 16

                self.change_zip(strip_executable_mode, platform, arch)
                with self.assertRaisesRegex(package.PackageError, "Manifest file mismatch"):
                    verify("windows-host-bad-mode")

    def test_windows_crlf_checkout_hashes_are_allowed_only_for_windows(self):
        def crlf(m):
            for name, key in (("app/Cargo.toml", "cargo_manifest_sha256"), ("app/Cargo.lock", "cargo_lock_sha256")):
                m["source"][key] = hashlib.sha256((self.source / name).read_bytes().replace(b"\n", b"\r\n")).hexdigest()
        self.change_manifest(crlf, "windows", "x86_64"); self.stage(); shutil.rmtree(self.output)
        self.change_manifest(crlf)
        with self.assertRaisesRegex(package.PackageError, "Cargo digest"): self.stage()

    def test_wrong_machine_still_fails_with_self_consistent_manifest_hashes(self):
        self.replace_product_file("/Contents/MacOS/recordbox", executable("macos", "x86_64"))
        with self.assertRaisesRegex(package.PackageError, "Mach-O"): self.stage()

    def test_changed_license_and_plist_are_refused_even_if_manifest_rehashed(self):
        path = self.packages / self.names["macos", "arm64"]; original = path.read_bytes()
        self.replace_product_file("/Inter-OFL.txt", b"abbreviated license")
        with self.assertRaisesRegex(package.PackageError, "license notice"): self.stage()
        path.write_bytes(original); self.refresh_checksum()
        plist = {"CFBundleVersion": "0.4.0", "CFBundleShortVersionString": "0.4.0", "CFBundleExecutable": "recordbox"}
        self.replace_product_file("/Contents/Info.plist", plistlib.dumps(plist))
        with self.assertRaisesRegex(package.PackageError, "plist version"): self.stage()

    def test_spaced_profiles_are_source_pinned_regular_files_only(self):
        path = self.packages / self.names["macos", "arm64"]
        original = path.read_bytes()
        prefix = "Recordbox.app/Contents/Resources/controller-profiles/mixxx/"
        known = prefix + "BCD3000 Advanced.csv"
        release.preflight_archive(path, "Recordbox.app", {known})
        for name, mode, allow_this_name in (
            (prefix + "New Profile.csv", stat.S_IFREG | 0o644, False),
            ("Recordbox.app/Contents/Other Folder/BCD3000 Advanced.csv", stat.S_IFREG | 0o644, True),
            (prefix + "BCD3000 Advanced.csv/", stat.S_IFDIR | 0o755, True),
            (prefix + "BCD3000 Advanced.csv", stat.S_IFREG | 0o755, True),
            (prefix + "CON .csv", stat.S_IFREG | 0o644, True),
            (prefix + "BCD3000 Advanced.csv ", stat.S_IFREG | 0o644, True),
        ):
            with self.subTest(name=name, mode=mode):
                path.write_bytes(original); self.refresh_checksum()
                member = zipfile.ZipInfo(name); member.create_system = 3; member.external_attr = mode << 16
                def replace(entries):
                    entries[:] = [entry for entry in entries if entry[0].filename != known]
                    entries.append((member, b"" if stat.S_ISDIR(mode) else b"test data"))
                self.change_zip(replace)
                allowed = {known, name.removesuffix("/")} if allow_this_name else {known}
                with self.assertRaisesRegex(package.PackageError, "Unsafe artifact path"):
                    release.preflight_archive(path, "Recordbox.app", allowed)

    def test_modified_spaced_profile_fails_even_with_matching_manifest_hash(self):
        self.replace_product_file("/controller-profiles/mixxx/BCD3000 Advanced.csv", b"not the tracked mapping")
        with self.assertRaisesRegex(package.PackageError, "Wrong external Mixxx mapping"):
            self.stage()

    def test_traversal_and_special_file_members_fail_before_extraction(self):
        path = self.packages / self.names["macos", "arm64"]; original = path.read_bytes()
        for name, mode in (("Recordbox.app/../escape", stat.S_IFREG | 0o644),
                           ("Recordbox.app/device", stat.S_IFCHR | 0o644),
                           ("Recordbox.app/sticky", stat.S_IFREG | 0o4755)):
            path.write_bytes(original); self.refresh_checksum()
            member = zipfile.ZipInfo(name); member.create_system = 3; member.external_attr = mode << 16
            self.change_zip(lambda entries: entries.append((member, b"unsafe")))
            with self.assertRaises(package.PackageError): self.stage()
            self.assertFalse((self.root / "escape").exists()); self.assertFalse(self.output.exists())

    def test_bad_native_headers_are_rejected_without_execution(self):
        binary = self.root / "bad"
        for platform, architecture in release.TARGETS:
            binary.write_bytes(executable(platform, architecture)[:20])
            with self.subTest(platform=platform), self.assertRaises(package.PackageError):
                release.verify_machine(binary, platform, architecture)


class DbHelperReleaseTests(ReleaseTests):
    """The standalone helper ZIPs, with the release threshold moved to the fixture version."""

    def setUp(self):
        super().setUp()
        threshold = patch.object(db_helper_kit, "FIRST_RELEASE", (0, 5, 0))
        threshold.start(); self.addCleanup(threshold.stop)
        (self.source / "docs/REKORDBOX-DB-HELPER.md").write_text("# helper guide\n")
        tool = self.source / "tools/rekordbox-db-helper"
        (tool / "queries").mkdir(parents=True); (tool / "scripts").mkdir()
        (tool / "queries/rekordbox-like.sql").write_text("-- stand-in\nSELECT 1;\n")
        (tool / "scripts/schedule-windows.ps1").write_text("param()\n")
        (tool / "scripts/schedule-macos.sh").write_bytes(b"#!/bin/sh\n")
        self.helpers = {}
        for platform, architecture, name in db_helper_kit.release_assets("0.5.0"):
            folder = self.write_helper(platform, architecture, name)
            # Keep the parent fixtures unsigned for the signature tests. Embed the kit
            # in their staged bundles and regenerate the manifest and smoke evidence.
            bundle = self.bundles[platform, architecture]
            resources = bundle / "Contents/Resources" if platform == "macos" else bundle
            embedded = shutil.copytree(folder, resources / "extras" / folder.name)
            path = resources / "runtime-manifest.json"
            manifest = json.loads(path.read_text())
            for file in embedded.iterdir():
                manifest["files"].append({"path": file.relative_to(bundle).as_posix(),
                                          "sha256": package.sha256(file), "size": file.stat().st_size,
                                          "mode": f"{package.distribution_mode(file, platform, bundle):04o}"})
            path.write_text(json.dumps(manifest))
            package.archive_bundle(bundle, self.packages / self.names[platform, architecture], platform)
            self.refresh_checksum(platform, architecture)

    def write_helper(self, platform, architecture, name, *, change=None):
        build = self.root / f"helper-{platform}-{architecture}"
        shutil.rmtree(build, ignore_errors=True); build.mkdir()
        binary = build / "binary"; binary.write_bytes(executable(platform, architecture))
        libraries = {}
        if platform == "windows":
            dll = build / "libcrypto-3-x64.dll"; dll.write_bytes(b"MZ fixture library"); libraries[dll.name] = dll
        folder = build / "kit" / db_helper_kit.KIT_DIR
        db_helper_kit.assemble(folder, binary, libraries, self.source, platform)
        if change:
            change(folder)
        db_helper_kit.zip_folder(folder, self.packages / name, platform)
        checksum = package.sha256(self.packages / name)
        (self.packages / (name + ".sha256")).write_text(f"{checksum}  {name}\n")
        self.helpers[platform, architecture] = name
        return folder

    def test_standard_archive_without_its_kit_fails_even_with_a_valid_manifest(self):
        for target, bundle in self.bundles.items():
            with self.subTest(target=target):
                archive = self.packages / self.names[target]
                original = archive.read_bytes()
                # The original unsigned fixture has no extras, with a matching manifest.
                shutil.copyfile(bundle.parent / archive.name, archive)
                self.refresh_checksum(*target)
                with self.assertRaisesRegex(package.PackageError, "Embedded rekordbox-db-helper"):
                    self.stage()
                self.assertFalse(self.output.exists())
                archive.write_bytes(original)
                self.refresh_checksum(*target)
        self.stage()

    def test_variant_archives_cannot_embed_the_helper(self):
        # The same bundle, kit included, presented as the Windows CUDA 12 archive (#238).
        bundle = self.bundles["windows", "x86_64"]
        variant = shutil.copytree(bundle, self.root / "variant" / (bundle.name + "-cuda12"))
        archive = self.root / (variant.name + ".zip")
        package.archive_bundle(variant, archive, "windows")
        with self.assertRaisesRegex(package.PackageError, "Only standard archives embed rekordbox-db-helper"):
            release.verify_package(archive, self.root / "unpacked", self.source, "0.5.0", self.commit,
                                   "windows", "x86_64", "cuda12")

    def test_rehashed_helper_binary_cannot_differ_from_the_standalone_zip(self):
        self.replace_product_file("/extras/rekordbox-db-helper/rekordbox-db-helper",
                                  executable("macos", "arm64") + b"other build")
        with self.assertRaisesRegex(package.PackageError, "Embedded rekordbox-db-helper"):
            self.stage()
        self.assertFalse(self.output.exists())

    def test_embedded_schedule_script_must_keep_its_executable_mode(self):
        def remove_execute_bit(entries):
            for member, _ in entries:
                if member.filename.endswith("/schedule-macos.sh"):
                    member.external_attr = (stat.S_IFREG | 0o644) << 16

        self.change_zip(remove_execute_bit)
        self.change_manifest(lambda m: next(row for row in m["files"]
                                            if row["path"].endswith("/schedule-macos.sh")).update(mode="0644"))
        with self.assertRaisesRegex(package.PackageError, "Embedded rekordbox-db-helper"):
            self.stage()
        self.assertFalse(self.output.exists())

    # The inherited checks all run again with helper ZIPs present; this one counts assets
    # without them, and test_release_publishes_and_links_the_four_helper_zips replaces it.
    test_valid_four_platform_release_has_exact_assets_and_source_marker = None

    def test_release_publishes_and_links_the_four_helper_zips(self):
        self.stage()
        assets = self.output / "assets"
        expected = set(self.names.values()) | set(self.helpers.values()) | {"COMMIT-LOG.txt", "SHA256SUMS"}
        self.assertEqual({p.name for p in assets.iterdir()}, expected)
        self.assertEqual(self.helpers[("windows", "x86_64")], "rekordbox-db-helper-0.5.0-windows-x86_64.zip")
        sums = dict(reversed(line.split("  ")) for line in (assets / "SHA256SUMS").read_text().splitlines())
        for name in self.helpers.values():
            self.assertEqual(sums[name], package.sha256(assets / name))
        body = (self.output / "body.md").read_text()
        for name in self.helpers.values():
            self.assertIn(f"[`{name}`](https://github.com/fixture-owner/recordbox/releases/download/v0.5.0/{name})", body)
        self.assertIn("| Linux x64 (for library copies) |", body)
        self.assertIn("docs/REKORDBOX-DB-HELPER.md", body)

    def test_missing_or_tampered_helper_zips_never_stage(self):
        name = self.helpers[("linux", "x86_64")]

        def refused(message):
            with self.assertRaisesRegex(package.PackageError, message):
                self.stage()
            self.assertFalse(self.output.exists())

        (self.packages / name).rename(self.root / name)
        refused("Missing, duplicate or unexpected package files")
        (self.root / name).rename(self.packages / name)
        (self.packages / (name + ".sha256")).write_text("0" * 64 + f"  {name}\n")
        refused("Helper archive checksum sidecar mismatch")
        for change, message in (
                (lambda f: (f / "README.md").write_text("# edited guide\n"), "README.md does not match the source"),
                (lambda f: (f / "notes.txt").write_text("extra\n"), "Missing or unexpected rekordbox-db-helper files"),
                (lambda f: (f / "rekordbox-like.sql").unlink(), "Missing or unexpected rekordbox-db-helper files"),
                (lambda f: (f / "START-HERE.txt").write_text("run anything\n"), "Wrong helper START-HERE.txt"),
                (lambda f: (f / "rekordbox-db-helper").write_bytes(executable("macos", "arm64")), "Expected a little-endian ELF64"),
        ):
            with self.subTest(message=message):
                self.write_helper("linux", "x86_64", name, change=change)
                refused(message)
        self.write_helper("linux", "x86_64", name)
        windows = self.helpers[("windows", "x86_64")]
        self.write_helper("windows", "x86_64", windows,
                          change=lambda f: (f / "rekordbox-db-helper.exe").write_bytes(executable("windows", "arm64")))
        refused("Wrong PE architecture")
        self.write_helper("windows", "x86_64", windows, change=lambda f: (f / "evil.dll").write_bytes(b"not a PE"))
        refused("is not a PE file")
        self.write_helper("windows", "x86_64", windows)
        self.stage()

    def test_helper_zip_modes_are_checked(self):
        name = self.helpers[("macos", "arm64")]
        path = self.packages / name
        with zipfile.ZipFile(path) as source:
            entries = [(copy.copy(m), source.read(m)) for m in source.infolist()]
        for member, _ in entries:
            if member.filename.endswith("/rekordbox-db-helper"):
                member.external_attr = (stat.S_IFREG | 0o644) << 16
        with zipfile.ZipFile(path, "w") as target:
            for member, data in entries:
                target.writestr(member, data)
        (self.packages / (name + ".sha256")).write_text(f"{package.sha256(path)}  {name}\n")
        with self.assertRaisesRegex(package.PackageError, "Wrong mode for helper file rekordbox-db-helper"):
            self.stage()


class DbHelperReleaseVersionTests(unittest.TestCase):
    def test_windows_arm_download_table_preserves_historical_inventory(self):
        for version, count in [("0.11.5", 0), ("0.11.6", 0), ("0.11.7", 1), ("0.12.0", 1)]:
            tag = "v" + version
            body = release.render_release_downloads("# Recordbox\n", "fantuz/recordbox", tag)
            name = f"rekordbox-db-helper-{version}-windows-arm64.zip"
            self.assertEqual(body.count(f"/download/{tag}/{name})"), count)
            self.assertEqual(body, release.render_release_downloads(body, "fantuz/recordbox", tag))

    def test_windows_arm_helper_pairs_only_with_new_standard_archives(self):
        for version in ("0.11.4", "0.11.5", "0.11.5+rebuild", "0.11.6", "0.11.6+rebuild"):
            targets = {(p, a) for p, a, _ in db_helper_kit.release_assets(version)}
            self.assertEqual(targets, set(release.TARGETS))
        for version in ("0.11.7-rc.1", "0.11.7", "0.12.0"):
            standard = {(p, a) for p, a, variant, _ in package.release_archives(version) if not variant}
            assets = list(db_helper_kit.release_assets(version))
            self.assertEqual({(p, a) for p, a, _ in assets}, standard)
            self.assertIn(("windows", "arm64", f"rekordbox-db-helper-{version}-windows-arm64.zip"), assets)

    def test_helper_zips_pair_with_standard_apps_only(self):
        archives = list(package.release_archives("0.11.4"))
        targets = {(p, a) for p, a, _ in db_helper_kit.release_assets("0.11.4")}
        self.assertEqual(targets, set(release.TARGETS))
        self.assertEqual({(p, a, variant) for p, a, variant, _ in archives
                          if variant or (p, a) not in targets},
                         {("windows", "arm64", ""), ("windows", "x86_64", "cuda12"),
                          ("linux", "x86_64", "cuda12")})

    def test_helper_zips_start_with_0_11_4_and_older_tags_stay_reproducible(self):
        self.assertFalse(db_helper_kit.released("0.11.3"))
        self.assertEqual(list(db_helper_kit.release_assets("0.11.3")), [])
        for version in ("0.11.4", "0.11.4-rc.1", "0.12.0", "1.0.0+build.5"):
            self.assertTrue(db_helper_kit.released(version), version)
        self.assertEqual([name for *_, name in db_helper_kit.release_assets("0.12.0")],
                         [f"rekordbox-db-helper-0.12.0-{p}-{a}.zip" for p, a in db_helper_kit.TARGETS])
        with self.assertRaises(ValueError):
            db_helper_kit.released("v0.12")


if __name__ == "__main__":
    unittest.main()
