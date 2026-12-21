"""The Windows Setup and macOS disk images as permanent, verified release assets."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import build_archive as package
import homebrew_pin
import installers
import prepare_release as release
import publish_release as publisher
import select_release_build as selector
import test_release


def setup_exe(payload=b"", machine=0x14C):
    """A minimal NSIS-shaped PE: DOS stub, PE header, then the NSIS first header at 512."""
    dos = bytearray(64); dos[:2] = b"MZ"; struct.pack_into("<I", dos, 60, 64)
    pe = b"PE\0\0" + struct.pack("<HHIIIHH", machine, 1, 0, 0, 0, 224, 0x0102)
    head = bytes(dos) + pe
    return head + bytes(512 - len(head)) + struct.pack("<I", 0) + b"\xef\xbe\xad\xdeNullsoftInst" + payload


def disk_image(payload=b"compressed image"):
    trailer = bytearray(512); trailer[:4] = b"koly"; struct.pack_into(">II", trailer, 4, 4, 512)
    return payload + bytes(trailer)


class InstallerNamesTests(unittest.TestCase):
    def test_installers_start_after_0_11_4_and_older_tags_stay_reproducible(self):
        for version in ("0.11.3", "0.11.4", "0.11.4+build.1"):
            self.assertFalse(installers.released(version), version)
            self.assertEqual(list(installers.release_assets(version)), [])
        for version in ("0.11.5", "0.11.5-rc.1", "0.12.0", "1.0.0+build.5"):
            self.assertTrue(installers.released(version), version)
        self.assertEqual(list(installers.release_assets("0.12.0")), [
            ("windows", "x86_64", "Recordbox-0.12.0-windows-x86_64-setup.exe"),
            ("macos", "arm64", "Recordbox-0.12.0-macos-arm64.dmg"),
            ("macos", "x86_64", "Recordbox-0.12.0-macos-x86_64.dmg"),
        ])
        with self.assertRaises(ValueError):
            installers.released("v0.12")

    def test_no_installer_for_windows_arm_cuda_or_linux(self):
        standard = {(p, a) for p, a, variant, _ in package.release_archives("0.12.0") if not variant}
        self.assertEqual(set(installers.TARGETS), standard - {("linux", "x86_64"), ("windows", "arm64")})
        names = [name for *_, name in installers.release_assets("0.12.0")]
        self.assertFalse(any("cuda" in n or "arm64.exe" in n or "linux" in n or n.endswith(".deb") for n in names))

    def test_command_line_reports_whether_a_version_publishes_installers(self):
        self.assertEqual(installers.main(["--released", "0.11.5"]), 0)
        self.assertEqual(installers.main(["--released", "0.11.4"]), 1)


class InstallerFormatTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)

    def write(self, name, data):
        path = self.root / name
        path.write_bytes(data)
        return path

    def test_setup_must_be_an_nsis_windows_executable(self):
        installers.verify_format(self.write("a.exe", setup_exe()), "windows")
        installers.verify_format(self.write("b.exe", setup_exe(machine=0x8664)), "windows")
        for name, data, message in (
                ("zip.exe", b"PK\3\4" + bytes(600), "PE executable"),
                ("arm.exe", setup_exe(machine=0xAA64), "x86 or x64"),
                ("plain.exe", setup_exe()[:512] + bytes(600), "NSIS installer"),
        ):
            with self.subTest(name=name), self.assertRaisesRegex(package.PackageError, message):
                installers.verify_format(self.write(name, data), "windows")
        dll = bytearray(setup_exe()); struct.pack_into("<H", dll, 64 + 22, 0x2102)
        with self.assertRaisesRegex(package.PackageError, "PE executable"):
            installers.verify_format(self.write("dll.exe", bytes(dll)), "windows")

    def test_disk_image_must_end_with_a_udif_trailer(self):
        installers.verify_format(self.write("a.dmg", disk_image()), "macos")
        for data in (b"short", disk_image()[:-1], b"x" * 1024):
            with self.subTest(size=len(data)), self.assertRaisesRegex(package.PackageError, "UDIF disk image"):
                installers.verify_format(self.write("b.dmg", data), "macos")

    def test_payload_digest_covers_paths_bytes_and_modes_of_the_app(self):
        archive = self.root / "Recordbox-0.12.0-macos-arm64.zip"

        def write(entries):
            with zipfile.ZipFile(archive, "w") as target:
                for name, mode, data in entries:
                    info = zipfile.ZipInfo(name); info.external_attr = mode << 16
                    target.writestr(info, data)
            return installers.zip_payload_digest(archive, "Recordbox.app")

        base = [("Recordbox.app/", 0o40755, b""), ("Recordbox.app/Contents/MacOS/recordbox", 0o100755, b"exe"),
                ("Recordbox.app/Contents/Info.plist", 0o100644, b"plist")]
        digest = write(base)
        self.assertRegex(digest, r"^[0-9a-f]{64}$")
        self.assertEqual(digest, write(list(reversed(base))))
        self.assertNotEqual(digest, write(base[:1] + [("Recordbox.app/Contents/MacOS/recordbox", 0o100644, b"exe")] + base[2:]))
        self.assertNotEqual(digest, write(base[:2] + [("Recordbox.app/Contents/Info.plist", 0o100644, b"other")]))
        self.assertNotEqual(digest, write(base + [("Recordbox.app/Contents/extra", 0o100644, b"")]))
        with self.assertRaisesRegex(package.PackageError, "outside"):
            write(base + [("Other.app/file", 0o100644, b"")])

        # The same digest from the files of an app folder (here: the extracted fixture).
        app = self.root / "mounted" / "Recordbox.app"
        for name, mode, data in base[1:]:
            path = self.root / "mounted" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data); path.chmod(mode & 0o777)
        self.assertEqual(installers.tree_payload_digest(app), digest)
        (app / "link").symlink_to("Contents/Info.plist")
        self.assertNotEqual(installers.tree_payload_digest(app), digest)


class InstallerReleaseTests(test_release.ReleaseTests):
    """The whole release verification, with the installer threshold moved to the fixture version."""

    def setUp(self):
        super().setUp()
        threshold = patch.object(installers, "FIRST_RELEASE", (0, 5, 0))
        threshold.start(); self.addCleanup(threshold.stop)
        self.installers = {}
        for platform, architecture, name in installers.release_assets("0.5.0"):
            self.write_installer(platform, architecture, name)

    def evidence_path(self, platform, architecture):
        return self.smoke / f"smoke-{platform}-{architecture}-{self.commit}" / installers.EVIDENCE

    def write_installer(self, platform, architecture, name, data=None, **changes):
        data = data if data is not None else (setup_exe(name.encode()) if platform == "windows" else disk_image(name.encode()))
        (self.packages / name).write_bytes(data)
        (self.packages / (name + ".sha256")).write_text(f"{package.sha256(self.packages / name)}  {name}\n")
        archive = self.packages / self.names[platform, architecture]
        report = {"schema": 1, "kind": installers.KINDS[platform], "installer": name,
                  "installer_sha256": package.sha256(self.packages / name),
                  "archive": archive.name, "archive_sha256": package.sha256(archive),
                  "source_commit": self.commit, "version": "0.5.0",
                  "target": {"platform": platform, "architecture": architecture},
                  "checks": {check: True for check in installers.CHECKS[platform]}}
        if platform == "macos":
            report["payload_sha256"] = installers.zip_payload_digest(archive, "Recordbox.app")
        report.update(changes)
        self.evidence_path(platform, architecture).write_text(json.dumps(report))
        self.installers[platform, architecture] = name

    def refresh_checksum(self, platform="macos", architecture="arm64"):
        # Archive edits in inherited tests refresh the installer evidence that names the archive.
        super().refresh_checksum(platform, architecture)
        if (platform, architecture) in getattr(self, "installers", {}):
            path = self.evidence_path(platform, architecture)
            report = json.loads(path.read_text())
            archive = self.packages / self.names[platform, architecture]
            report["archive_sha256"] = package.sha256(archive)
            if platform == "macos":
                try:
                    report["payload_sha256"] = installers.zip_payload_digest(archive, "Recordbox.app")
                except package.PackageError:
                    pass  # an unsafe fixture archive: preflight refuses it before the installers
            path.write_text(json.dumps(report))

    def refused(self, message):
        with self.assertRaisesRegex(package.PackageError, message):
            self.stage()
        self.assertFalse(self.output.exists())

    # The inherited test counts assets without installers; the next one replaces it.
    test_valid_four_platform_release_has_exact_assets_and_source_marker = None

    def test_release_publishes_checksums_and_links_the_three_installers(self):
        self.stage()
        assets = self.output / "assets"
        expected = set(self.names.values()) | set(self.installers.values()) | {"COMMIT-LOG.txt", "SHA256SUMS"}
        self.assertEqual({p.name for p in assets.iterdir()}, expected)
        sums = dict(reversed(line.split("  ")) for line in (assets / "SHA256SUMS").read_text().splitlines())
        for name in self.installers.values():
            self.assertEqual(sums[name], package.sha256(assets / name))
            self.assertEqual((assets / name).read_bytes(), (self.packages / name).read_bytes())
        body = (self.output / "body.md").read_text()
        base = "https://github.com/fixture-owner/recordbox/releases/download/v0.5.0"
        for label, name in (("Windows x64", "Recordbox-0.5.0-windows-x86_64-setup.exe"),
                            ("macOS Apple Silicon", "Recordbox-0.5.0-macos-arm64.dmg"),
                            ("macOS Intel", "Recordbox-0.5.0-macos-x86_64.dmg")):
            self.assertIn(f"| {label} | [`{name}`]({base}/{name}) |", body)
        self.assertIn("SmartScreen", body)
        self.assertIn("notarized", body)
        self.assertIn("docs/INSTALLERS.md", body)
        self.assertIn("upgraded", body)

    def test_missing_installer_or_evidence_never_stages(self):
        name = self.installers["windows", "x86_64"]
        (self.packages / name).rename(self.root / name)
        self.refused("Missing, duplicate or unexpected package files")
        (self.root / name).rename(self.packages / name)
        evidence = self.evidence_path("macos", "x86_64")
        evidence.rename(self.root / "evidence.json")
        self.refused("installer evidence")
        (self.root / "evidence.json").rename(evidence)
        self.stage()

    def test_tampered_installer_or_sidecar_never_stages(self):
        name = self.installers["macos", "arm64"]
        (self.packages / (name + ".sha256")).write_text("0" * 64 + f"  {name}\n")
        self.refused("Installer checksum sidecar mismatch")
        # A rebuilt image with a matching sidecar no longer matches the native evidence.
        data = disk_image(b"another image")
        (self.packages / name).write_bytes(data)
        (self.packages / (name + ".sha256")).write_text(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        self.refused("evidence does not match")
        self.write_installer("macos", "arm64", name, data=b"not a disk image" * 64)
        self.refused("UDIF disk image")

    def test_evidence_must_bind_the_installer_to_the_verified_archive_and_source(self):
        windows = ("windows", "x86_64", self.installers["windows", "x86_64"])
        mac = ("macos", "x86_64", self.installers["macos", "x86_64"])
        for target, changes, message in (
                (windows, {"archive_sha256": "0" * 64}, "evidence does not match"),
                (windows, {"archive": "Recordbox-0.5.0-windows-x86_64-cuda12.zip"}, "evidence does not match"),
                (windows, {"source_commit": "b" * 40}, "evidence does not match"),
                (windows, {"version": "0.4.9"}, "evidence does not match"),
                (windows, {"kind": "macos-dmg"}, "evidence does not match"),
                (windows, {"target": {"platform": "windows", "architecture": "arm64"}}, "evidence does not match"),
                (windows, {"checks": {"payload_matches_archive": True}}, "every native installer check"),
                (windows, {"checks": {**{c: True for c in installers.CHECKS["windows"]}, "downgrade_refused": False}},
                 "every native installer check"),
                (windows, {"schema": 2}, "evidence does not match"),
                (mac, {"payload_sha256": "0" * 64}, "app on the disk image differs"),
                (mac, {"checks": {**{c: True for c in installers.CHECKS["macos"]}, "app_seal_verified": "yes"}},
                 "every native installer check"),
        ):
            with self.subTest(target=target[:2], changes=changes):
                self.write_installer(*target, **changes)
                self.refused(message)
                self.write_installer(*target)
        self.stage()

    def test_installer_evidence_is_only_accepted_beside_its_installer(self):
        # Windows on Arm, CUDA and Linux have no installer: a stray report is refused.
        path = self.smoke / f"smoke-linux-x86_64-{self.commit}" / installers.EVIDENCE
        path.write_text("{}")
        self.refused("Unexpected smoke artifact files")


class InstallerVersionGateTests(test_release.ReleaseTests):
    """Before the threshold the release keeps exactly its archive assets."""

    def test_installer_files_are_unexpected_before_their_first_release(self):
        name = "Recordbox-0.5.0-windows-x86_64-setup.exe"
        (self.packages / name).write_bytes(setup_exe())
        (self.packages / (name + ".sha256")).write_text(f"{package.sha256(self.packages / name)}  {name}\n")
        with self.assertRaisesRegex(package.PackageError, "Missing, duplicate or unexpected package files"):
            self.stage()
        (self.packages / name).unlink(); (self.packages / (name + ".sha256")).unlink()
        (self.smoke / f"smoke-windows-x86_64-{self.commit}" / installers.EVIDENCE).write_text("{}")
        with self.assertRaisesRegex(package.PackageError, "Unexpected smoke artifact files"):
            self.stage()


class InstallerReleaseNotesTests(unittest.TestCase):
    def test_template_requires_one_link_per_installer_from_their_first_release(self):
        notes = "# Recordbox\n\nSummary.\n\n" + release.DOWNLOADS_START + "\n" + release.DOWNLOADS_END + "\n\n## Changes\n"
        body = release.validate_release_notes_template(notes, "owner/recordbox", "v0.11.5")
        for *_, name in installers.release_assets("0.11.5"):
            self.assertEqual(body.count(f"](https://github.com/owner/recordbox/releases/download/v0.11.5/{name})"), 1)
        older = release.validate_release_notes_template(notes, "owner/recordbox", "v0.11.4")
        self.assertNotIn("setup.exe", older)
        self.assertNotIn(".dmg", older)
        self.assertNotIn("INSTALLERS.md", older)
        real = release.render_release_downloads

        def without_disk_images(*args, **kwargs):
            return "\n".join(line for line in real(*args, **kwargs).splitlines() if ".dmg" not in line)

        with patch.object(release, "render_release_downloads", without_disk_images):
            with self.assertRaisesRegex(package.PackageError, "every expected archive"):
                release.validate_release_notes_template(notes, "owner/recordbox", "v0.11.5")


class InstallerPublicationTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.directory = Path(work.name)
        self.assets = self.directory / "assets"
        self.assets.mkdir()
        self.tag, self.source = "v0.11.5", "a" * 40
        self.names = ([n for *_, n in package.release_archives("0.11.5")]
                      + [n for *_, n in package.db_helper_kit.release_assets("0.11.5")])
        body = release.render_release_downloads("Notes", "fantuz/recordbox", self.tag)
        (self.directory / "body.md").write_text(body + f"<!-- recordbox-release-source: {self.source} -->\n",
                                                encoding="utf-8")

    def write(self, names):
        for path in self.assets.iterdir():
            path.unlink()
        for name in names:
            (self.assets / name).write_bytes(name.encode())
        (self.assets / "COMMIT-LOG.txt").write_text(f"commit {self.source}\n")
        (self.assets / "SHA256SUMS").write_text("".join(
            f"{publisher.file_digest(p)}  {p.name}\n" for p in sorted(self.assets.iterdir())))

    def test_publisher_requires_every_installer_once_they_are_expected(self):
        self.write(self.names)
        with self.assertRaisesRegex(publisher.ReleaseError, "every expected archive"):
            publisher.local_release("fantuz/recordbox", self.tag, self.source, self.directory)
        self.write(self.names + [n for *_, n in installers.release_assets("0.11.5")])
        files, _, _ = publisher.local_release("fantuz/recordbox", self.tag, self.source, self.directory)
        self.assertIn("Recordbox-0.11.5-windows-x86_64-setup.exe", files)
        self.assertIn("Recordbox-0.11.5-macos-x86_64.dmg", files)

    def test_homebrew_pin_requires_the_complete_published_set(self):
        subjects = self.names + [n for *_, n in installers.release_assets("0.11.5")] + ["COMMIT-LOG.txt"]
        manifest = "".join(f"{hashlib.sha256(n.encode()).hexdigest()}  {n}\n" for n in subjects).encode()

        def published(names):
            return {"assets": [{"name": n, "state": "uploaded", "size": 1,
                                "digest": "sha256:" + hashlib.sha256(n.encode()).hexdigest()} for n in names]
                    + [{"name": "SHA256SUMS", "state": "uploaded", "size": len(manifest), "id": 1,
                        "digest": "sha256:" + hashlib.sha256(manifest).hexdigest()}]}

        with patch.object(homebrew_pin, "checksum_manifest", return_value=manifest):
            checksums = homebrew_pin.verify_assets(published(subjects), self.tag)
            self.assertIn("Recordbox-0.11.5-macos-arm64.dmg", checksums)
            without = [n for n in subjects if not n.endswith(".dmg")]
            with self.assertRaisesRegex(homebrew_pin.PinError, "missing"):
                homebrew_pin.verify_assets(published(without), self.tag)

    def test_tag_builds_reuse_the_same_artifacts_which_now_carry_the_installers(self):
        # The Setup and DMGs travel inside each target's recordbox-* package artifact and their
        # native evidence inside its smoke-* artifact, so selection asks for the same set.
        commit = "c" * 40
        listed = []

        def read(path):
            if "/workflows/" in path:
                return {"workflow_runs": [{"id": 7, "event": "push", "head_branch": "main", "head_sha": commit,
                                           "status": "completed", "conclusion": "success",
                                           "path": ".github/workflows/build.yml",
                                           "head_repository": {"full_name": "o/r", "id": 3}}]}
            rows = [{"id": i, "name": n, "expired": False, "size_in_bytes": 1, "expires_at": "2999-01-01T00:00:00Z",
                     "workflow_run": {"id": 7, "head_sha": commit, "head_branch": "main",
                                      "repository_id": 3, "head_repository_id": 3}}
                    for i, n in enumerate(listed, 1)]
            return {"total_count": len(rows), "artifacts": rows}

        listed += [f"{kind}-{p}-{a}-{commit}" for kind in ("recordbox", "smoke") for p, a in selector.TARGETS]
        listed += [f"recordbox-windows-arm64-{commit}", f"release-bundle-{commit}"]
        self.assertIsNotNone(selector.select_build(read, "o/r", commit, "v0.11.5", "0.11.5"))
        self.assertFalse(any("installer" in name for name in listed))


class InstallerWorkflowTests(unittest.TestCase):
    """The native package job hands each installer to release verification."""

    @classmethod
    def setUpClass(cls):
        cls.root = Path(__file__).resolve().parents[1]
        cls.workflow = (cls.root / ".github/workflows/build.yml").read_text()
        cls.packages = cls.workflow.split("\n  packages:\n", 1)[1].split("\n  macos_intel_tahoe:\n", 1)[0]

    def step(self, name):
        block = self.packages.split(f"      - name: {name}\n", 1)[1].split("\n      - name: ", 1)[0]
        return block

    def run_step(self, version, files):
        script = "\n".join(line[10:] for line in self.step(
            "Add the Windows Setup or macOS disk image to the release files").split("        run: |\n", 1)[1].splitlines())
        with tempfile.TemporaryDirectory() as work:
            work = Path(work)
            (work / "packaging").symlink_to(self.root / "packaging")
            (work / "VERSION").write_text(version + "\n")
            for folder in ("installers", "dist", "smoke", "bin"):
                (work / folder).mkdir()
            for name in files:
                (work / "installers" / name).write_text(name)
            (work / "bin/python").symlink_to(sys.executable)
            environment = {**os.environ, "PATH": f"{work / 'bin'}{os.pathsep}{os.environ['PATH']}"}
            result = subprocess.run(["bash", "-e", "-c", script], cwd=work, env=environment, capture_output=True, text=True)
            listing = {folder: sorted(p.name for p in (work / folder).iterdir())
                       for folder in ("dist", "smoke", "installer-previews") if (work / folder).is_dir()}
            return result.returncode, listing

    def test_released_installer_joins_the_archives_and_its_evidence_the_smoke_report(self):
        files = ["Recordbox-0.11.5-windows-x86_64-setup.exe", "Recordbox-0.11.5-windows-x86_64-setup.exe.sha256",
                 "installer.json"]
        code, listing = self.run_step("0.11.5", files)
        self.assertEqual(code, 0)
        self.assertEqual(listing["dist"], files[:2])
        self.assertEqual(listing["smoke"], ["installer.json"])
        self.assertNotIn("installer-previews", listing)
        dmg = ["Recordbox-0.11.5-macos-arm64.dmg", "Recordbox-0.11.5-macos-arm64.dmg.sha256", "installer.json"]
        self.assertEqual(self.run_step("0.11.5", dmg)[1]["dist"], dmg[:2])

    def test_missing_installer_or_evidence_fails_the_package_job(self):
        self.assertNotEqual(self.run_step("0.11.5", ["installer.json"])[0], 0)
        self.assertNotEqual(self.run_step("0.11.5", ["Recordbox-0.11.5-macos-arm64.dmg",
                                                     "Recordbox-0.11.5-macos-arm64.dmg.sha256"])[0], 0)

    def test_earlier_versions_keep_installers_as_ci_previews(self):
        files = ["Recordbox-0.11.4-macos-x86_64.dmg", "Recordbox-0.11.4-macos-x86_64.dmg.sha256", "installer.json"]
        code, listing = self.run_step("0.11.4", files)
        self.assertEqual(code, 0)
        self.assertEqual((listing["dist"], listing["smoke"]), ([], []))
        self.assertEqual(listing["installer-previews"], sorted(files))

    def test_installers_are_built_on_every_run_and_uploaded_with_the_archives(self):
        names = [line.strip()[len("- name: "):] for line in self.packages.splitlines()
                 if line.startswith("      - name: ")]
        windows = "Build the Windows Setup from the smoke-tested ZIP and test install, upgrade, downgrade and uninstall"
        order = [names.index(n) for n in ("Smoke-test the extracted macOS archive", "Smoke-test the extracted Windows archive",
                                           windows, "Add the standalone rekordbox-db-helper ZIP to the release files",
                                           "Add the Windows Setup or macOS disk image to the release files",
                                           "Upload archives and checksums", "Preserve smoke evidence")]
        self.assertEqual(order[2:], sorted(order[2:]))
        self.assertLess(order[1], order[2])
        self.assertNotIn("refs/tags", self.step(windows))
        self.assertNotIn("refs/tags", self.step("Smoke-test the extracted macOS archive"))
        self.assertIn("--upgrade-test", self.step(windows))
        self.assertIn("-PreviousSetup", self.step(windows))
        self.assertIn("--evidence installers/installer.json", self.step("Smoke-test the extracted macOS archive"))
        self.assertIn("--archive", self.step("Smoke-test the extracted macOS archive"))
        upload = self.step("Upload archives and checksums")
        for pattern in ("dist/*.zip", "dist/*.tar.gz", "dist/*.exe", "dist/*.dmg", "dist/*.sha256"):
            self.assertIn(pattern, upload)
        self.assertIn("smoke/*.json", self.step("Preserve smoke evidence"))


if __name__ == "__main__":
    unittest.main()
