"""Small fixtures exercise packaging/extraction without compiling Rust or opening a GUI."""
from contextlib import nullcontext
from pathlib import Path
import json
import os
import plistlib
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile
import zlib

import build_archive as package
import smoke_app


def png(width=1, height=1, red=255, *, marker=False):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    row = bytes([red, 0, 0, 255]) * width
    if marker:
        row = bytes([0, 255, 0, 255]) + row[4:]
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress((b"\0" + row) * height)) + chunk(b"IEND", b"")


def add_linux_audio_check(source):
    """The tools, guide and notices carried in each Linux archive."""
    script = source / package.LINUX_AUDIO_CHECK
    script.parent.mkdir(parents=True, exist_ok=True)
    script.write_bytes(b"#!/usr/bin/env bash\necho 'audio check fixture'\n")
    script.chmod(0o644)  # The packager sets the executable bit itself.
    guide = source / package.LINUX_LATENCY_GUIDE
    guide.parent.mkdir(parents=True, exist_ok=True)
    guide.write_text("# Linux low-latency guide fixture\n", encoding="utf-8")
    accesskit = source / "app/vendor/accesskit"
    accesskit.mkdir(parents=True, exist_ok=True)
    (accesskit / "ZBUS-LICENSE-MIT").write_text("zbus fixture license\n", encoding="utf-8")
    (accesskit / "LICENSE-MIT").write_text("AccessKit fixture license\n", encoding="utf-8")
    (accesskit / "LICENSE.chromium").write_text("Chromium fixture license\n", encoding="utf-8")
    (accesskit / "RECORD_BOX_PATCH.md").write_text("AccessKit adapter patch notice\n", encoding="utf-8")


class Archives(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="recordbox-package-test-")
        self.addCleanup(self.temporary.cleanup); self.root = Path(self.temporary.name)
        self.source = self.root / "source with spaces 日本"; self.source.mkdir()
        (self.source / "app/assets/fonts").mkdir(parents=True)
        (self.source / "VERSION").write_text("0.1.0\n")
        (self.source / "app/Cargo.toml").write_text('[package]\nname="recordbox"\nversion="0.1.0"\n', encoding="utf-8")
        (self.source / "app/Cargo.lock").write_text('version = 4\n[[package]]\nname="recordbox"\nversion="0.1.0"\n')
        (self.source / "LICENSE").write_text("MIT fixture license\n")
        (self.source / "app/assets/fonts/README.txt").write_text("Inter fixture font notice\n")
        (self.source / "packaging").mkdir(); (self.source / "packaging/Inter-OFL.txt").write_text("SIL Open Font License fixture\n")
        # Nothing except the explicit binary/notices may enter an archive.
        for name in ("master.db", "personal-song.mp3", "checkpoint.th", "private-token.txt"):
            (self.source / name).write_text("private fixture - exclude\n")
        self.binary = self.source / "recordbox"; self.binary.write_bytes(b"native executable fixture"); self.binary.chmod(0o755)
        self.output = self.root / "output"; self.commit = "a" * 40
        add_linux_audio_check(self.source)

    def build(self, platform="macos", architecture="arm64", inspector=None, **kwargs):
        info = package.BinaryInfo(architecture, {"/usr/lib/libSystem.B.dylib": "/usr/lib/libSystem.B.dylib"}, "11.0") if platform == "macos" else package.BinaryInfo(architecture)
        with patch.object(package, "inspect_binary", side_effect=inspector or (lambda *_: info)), \
             patch.object(package, "encode_macos_plist", side_effect=plistlib.dumps):
            return package.build_archive(self.binary, self.source, self.output, platform, architecture, self.commit, **kwargs)

    def test_linux_prolink_companion_is_standalone_and_manifested(self):
        companion = self.root / "prolink-build"
        companion.mkdir()
        for name in package.PROLINK_FILES:
            (companion / name).write_bytes(name.encode())
        result = self.build(platform="linux", architecture="x86_64", prolink_companion=companion)
        files = {entry["path"]: entry for entry in result["manifest"]["files"]}
        with tarfile.open(result["archive"], "r:gz") as archive:
            for name, mode in package.PROLINK_FILES.items():
                relative = f"extras/prolink/{name}"
                member = archive.getmember(f"{Path(result['bundle']).name}/{relative}")
                self.assertEqual(member.mode, mode)
                self.assertEqual(archive.extractfile(member).read(), name.encode())
                self.assertEqual(files[relative]["mode"], f"{mode:04o}")

    def test_linux_archives_ship_the_audio_check_and_required_notices(self):
        script = self.source / package.LINUX_AUDIO_CHECK
        guide = self.source / package.LINUX_LATENCY_GUIDE
        accesskit = self.source / "app/vendor/accesskit"
        notices = {
            "runtime-notices/zbus/LICENSE-MIT.txt": accesskit / "ZBUS-LICENSE-MIT",
            "runtime-notices/accesskit/LICENSE-MIT.txt": accesskit / "LICENSE-MIT",
            "runtime-notices/accesskit/LICENSE.chromium": accesskit / "LICENSE.chromium",
            "runtime-notices/accesskit/RECORD_BOX_PATCH.md": accesskit / "RECORD_BOX_PATCH.md",
        }
        result = self.build(platform="linux", architecture="x86_64")
        files = {entry["path"]: entry for entry in result["manifest"]["files"]}
        for relative, source in notices.items():
            self.assertEqual(files[relative]["sha256"], package.sha256(source))
            self.assertEqual(files[relative]["mode"], "0644")
        prefix = f"{Path(result['bundle']).name}/"
        with tarfile.open(result["archive"], "r:gz") as archive:
            for relative, (original, mode, _) in package.LINUX_TOOLS.items():
                source = self.source / original
                member = archive.getmember(prefix + relative)
                self.assertTrue(member.isfile(), relative)
                self.assertEqual(member.mode, mode, relative)
                self.assertEqual(archive.extractfile(member).read(), source.read_bytes(), relative)
                self.assertEqual(files[relative]["mode"], f"{mode:04o}")
                self.assertEqual(files[relative]["sha256"], package.sha256(source))
        self.assertTrue(os.access(Path(result["bundle"]) / "tools/recordbox-linux-audio-check.sh", os.X_OK))
        # macOS and Windows archives leave them out.
        for platform, architecture in (("macos", "arm64"), ("windows", "x86_64")):
            self.output = self.root / f"output-{platform}"
            inspect = (lambda *_: package.BinaryInfo("x86_64", {"kernel32.dll": None})) if platform == "windows" else None
            paths = {entry["path"] for entry in self.build(platform, architecture, inspect)["manifest"]["files"]}
            self.assertTrue(paths.isdisjoint(package.LINUX_TOOLS), platform)
        # A Linux archive without them is refused.
        for missing in (script, guide, *notices.values()):
            with self.subTest(missing=missing.name):
                kept = missing.read_bytes(); missing.unlink()
                self.output = self.root / f"output-without-{missing.name}"
                with self.assertRaisesRegex(package.PackageError, "The Linux archive needs"):
                    self.build(platform="linux", architecture="x86_64")
                missing.write_bytes(kept)

    def add_db_helper_sources(self):
        (self.source / "docs").mkdir(exist_ok=True)
        (self.source / "docs/REKORDBOX-DB-HELPER.md").write_text("# helper guide\n")
        tool = self.source / "tools/rekordbox-db-helper"
        (tool / "queries").mkdir(parents=True); (tool / "scripts").mkdir()
        (tool / "queries/rekordbox-like.sql").write_text("-- stand-in\nSELECT 1;\n")
        (tool / "scripts/schedule-windows.ps1").write_text("param()\n")
        (tool / "scripts/schedule-macos.sh").write_bytes(b"#!/bin/sh\n")
        helper = self.root / "helper-build" / "rekordbox-db-helper"
        helper.parent.mkdir(); helper.write_bytes(b"helper executable fixture")
        return helper

    def test_linux_db_helper_kit_is_manifested_without_a_schedule_script(self):
        helper = self.add_db_helper_sources()
        result = self.build(platform="linux", architecture="x86_64", db_helper=helper)
        files = {entry["path"]: entry for entry in result["manifest"]["files"]}
        expected = {"rekordbox-db-helper": 0o755, "README.md": 0o644, "rekordbox-like.sql": 0o644,
                    "LICENSE.txt": 0o644, "START-HERE.txt": 0o644}
        listed = {path.split("/", 2)[2] for path in files if path.startswith("extras/rekordbox-db-helper/")}
        self.assertEqual(listed, set(expected))
        with tarfile.open(result["archive"], "r:gz") as archive:
            for name, mode in expected.items():
                member = archive.getmember(f"{Path(result['bundle']).name}/extras/rekordbox-db-helper/{name}")
                self.assertEqual(member.mode, mode, name)
                self.assertEqual(files[f"extras/rekordbox-db-helper/{name}"]["mode"], f"{mode:04o}")
            start = archive.extractfile(f"{Path(result['bundle']).name}/extras/rekordbox-db-helper/START-HERE.txt").read().decode()
            self.assertIn("rekordbox does not run on Linux", start)
            self.assertEqual(archive.extractfile(f"{Path(result['bundle']).name}/extras/rekordbox-db-helper/rekordbox-db-helper").read(),
                             b"helper executable fixture")

    def test_windows_arm_helper_requires_arm_dependencies_in_its_own_folder(self):
        helper = self.add_db_helper_sources().rename(self.root / "helper-build/rekordbox-db-helper.exe")
        runtime = self.root / "arm runtime"
        runtime.mkdir()
        dll = runtime / "libcrypto-3-arm64.dll"
        dll.write_bytes(b"arm dependency")

        def inspect(path, platform, dll_arch="arm64"):
            if path.name == helper.name:
                return package.BinaryInfo("arm64", {dll.name: None, "kernel32.dll": None})
            return package.BinaryInfo(dll_arch if path.name == dll.name else "arm64")

        args = dict(platform="windows", architecture="arm64", db_helper=helper, runtime_dirs=[runtime])
        result = self.build(inspector=inspect, **args)
        paths = {entry["path"] for entry in result["manifest"]["files"]}
        self.assertIn(f"extras/rekordbox-db-helper/{dll.name}", paths)
        self.assertIn(f"extras/rekordbox-db-helper/{helper.name}", paths)
        self.assertNotIn(dll.name, paths)
        self.output = self.root / "mixed architecture"
        with self.assertRaisesRegex(package.PackageError, "Architecture mismatch"):
            self.build(inspector=lambda path, platform: inspect(path, platform, "x86_64"), **args)

    def test_windows_db_helper_kit_carries_its_own_libraries_and_script(self):
        helper = self.add_db_helper_sources().rename(self.root / "helper-build/rekordbox-db-helper.exe")
        runtime = self.root / "runtime"; runtime.mkdir()
        (runtime / "libcrypto-3-x64.dll").write_bytes(b"crypto")
        (runtime / "unused.dll").write_bytes(b"unused")

        def inspector(path, _platform, arch="x86_64"):
            if path.name == "rekordbox-db-helper.exe":
                return package.BinaryInfo(arch, {"libcrypto-3-x64.dll": None, "kernel32.dll": None})
            return package.BinaryInfo("x86_64")
        result = self.build(platform="windows", architecture="x86_64", db_helper=helper, runtime_dirs=[runtime], inspector=inspector)
        files = {entry["path"]: entry["mode"] for entry in result["manifest"]["files"]}
        folder = "extras/rekordbox-db-helper/"
        self.assertEqual({p[len(folder):] for p in files if p.startswith(folder)},
                         {"rekordbox-db-helper.exe", "libcrypto-3-x64.dll", "README.md", "rekordbox-like.sql",
                          "LICENSE.txt", "START-HERE.txt", "schedule-windows.ps1"})
        self.assertEqual(files[folder + "rekordbox-db-helper.exe"], "0755")
        self.assertNotIn("unused.dll", {Path(p).name for p in files})
        with zipfile.ZipFile(result["archive"]) as archive:
            start = next(n for n in archive.namelist() if n.endswith(folder + "START-HERE.txt"))
            self.assertIn("schedule-windows.ps1 -Install", archive.read(start).decode())

        shutil.rmtree(self.output)
        with self.assertRaisesRegex(package.PackageError, "Architecture mismatch"):
            self.build(platform="windows", architecture="x86_64", db_helper=helper, runtime_dirs=[runtime],
                       inspector=lambda path, platform: inspector(path, platform, "arm64"))
        (runtime / "libcrypto-3-x64.dll").unlink()
        with self.assertRaisesRegex(package.PackageError, "Unresolved/non-system dependency"):
            self.build(platform="windows", architecture="x86_64", db_helper=helper, runtime_dirs=[runtime], inspector=inspector)

    def test_db_helper_kit_refuses_unsigned_macos_and_missing_sources(self):
        helper = self.add_db_helper_sources()
        with self.assertRaisesRegex(package.PackageError, "requires ad-hoc signing"):
            self.build(platform="macos", architecture="arm64", db_helper=helper)
        (self.source / "docs/REKORDBOX-DB-HELPER.md").unlink()
        with self.assertRaisesRegex(package.PackageError, "Missing helper kit source"):
            self.build(platform="linux", architecture="x86_64", db_helper=helper)

    def test_cuda12_archives_leave_the_helper_to_the_standalone_zip(self):
        # #238: the helper has no GPU code, so CUDA 12 users take the standalone ZIP.
        helper = self.add_db_helper_sources()
        for platform in ("linux", "windows"):
            with self.subTest(platform=platform), \
                 self.assertRaisesRegex(package.PackageError, "Only standard archives embed rekordbox-db-helper"):
                self.build(platform=platform, architecture="x86_64", cuda12=True, db_helper=helper)
        self.assertFalse(self.output.exists())

    def test_db_helper_standalone_zip_keeps_one_folder_and_modes(self):
        import db_helper_kit
        helper = self.add_db_helper_sources()
        folder = self.root / "kit" / db_helper_kit.KIT_DIR
        names = db_helper_kit.assemble(folder, helper, {}, self.source, "macos")
        self.assertIn("schedule-macos.sh", names)
        with self.assertRaises(ValueError):
            db_helper_kit.assemble(folder, helper, {}, self.source, "macos")
        with self.assertRaises(ValueError):
            db_helper_kit.assemble(self.root / "other", helper, {"x.dll": helper}, self.source, "linux")
        archive = self.root / "kit.zip"
        db_helper_kit.zip_folder(folder, archive, "macos")
        with zipfile.ZipFile(archive) as zipped:
            self.assertEqual({n.split("/")[0] for n in zipped.namelist()}, {db_helper_kit.KIT_DIR})
            modes = {n.split("/", 1)[1]: (i.external_attr >> 16) & 0o777 for i in zipped.infolist() for n in [i.filename] if not n.endswith("/")}
        self.assertEqual(modes["rekordbox-db-helper"], 0o755)
        self.assertEqual(modes["schedule-macos.sh"], 0o755)
        self.assertEqual(modes["README.md"], 0o644)

    def test_prolink_companion_rejects_missing_source_and_unexpected_or_linked_files(self):
        companion = self.root / "prolink-build"
        companion.mkdir()
        for name in package.PROLINK_FILES.keys() - {"prolink-source.tar.gz"}:
            (companion / name).write_text(name)
        with self.assertRaisesRegex(package.PackageError, "Incomplete"):
            package.copy_prolink_companion(companion, self.root / "staged")
        link = companion / "prolink-source.tar.gz"
        check_link = nullcontext()
        try:
            link.symlink_to(self.binary)
        except OSError as error:
            if getattr(error, "winerror", None) != 1314:
                raise
            # Windows without symlink privilege. Keep a valid, nonempty file
            # so only the link check can cause the expected rejection.
            link.write_bytes(b"source")
            is_link = Path.is_symlink
            check_link = patch.object(Path, "is_symlink", lambda path: path == link or is_link(path))
        with check_link, self.assertRaisesRegex(package.PackageError, "Invalid prolink companion file"):
            package.copy_prolink_companion(companion, self.root / "staged")
        self.assertFalse((self.root / "staged").exists())
        link.unlink()
        link.write_bytes(b"source")
        (companion / "other.txt").write_bytes(b"unrelated")
        with self.assertRaisesRegex(package.PackageError, "unexpected"):
            package.copy_prolink_companion(companion, self.root / "staged")
        with self.assertRaisesRegex(package.PackageError, "requires both binaries to be signed"):
            self.build(prolink_companion=companion)
        with self.assertRaisesRegex(package.PackageError, "unavailable for this platform"):
            self.build(platform="linux", architecture="arm64", prolink_companion=companion)

    def test_windows_prolink_companion_has_both_binaries_and_matches_machine(self):
        companion = self.root / "prolink-build"
        companion.mkdir()
        for name in package.PROLINK_FILES:
            actual = "prolink-offline.exe" if name == "prolink" else name
            (companion / actual).write_bytes(actual.encode())
        with self.assertRaisesRegex(package.PackageError, "unexpected prolink"):
            self.build(platform="windows", architecture="x86_64", prolink_companion=companion)
        (companion / "prolink.exe").write_bytes(b"wired")
        for mismatched in ("prolink.exe", "prolink-offline.exe"):
            with self.subTest(mismatched=mismatched), self.assertRaisesRegex(package.PackageError, "wrong Windows architecture"):
                self.build(platform="windows", architecture="x86_64", prolink_companion=companion,
                           inspector=lambda path, _platform: package.BinaryInfo("arm64" if path.name == mismatched else "x86_64"))
        result = self.build(platform="windows", architecture="x86_64", prolink_companion=companion)
        with zipfile.ZipFile(result["archive"]) as archive:
            paths = {Path(name).name for name in archive.namelist()}
            self.assertIn("prolink-offline.exe", paths)
            self.assertIn("prolink.exe", paths)
            self.assertIn("prolink-source.tar.gz", paths)

    def test_macos_prolink_companion_rejects_mismatched_deployment_floor(self):
        companion = self.root / "prolink-build"
        companion.mkdir()
        for name in package.PROLINK_FILES:
            (companion / name).write_bytes(name.encode())
        def inspect(path, _platform):
            return package.BinaryInfo("arm64", {"/usr/lib/libSystem.B.dylib": "/usr/lib/libSystem.B.dylib"},
                                      "15.0" if path.name == "prolink" else "11.0")
        with self.assertRaisesRegex(package.PackageError, "deployment target does not match"):
            self.build(prolink_companion=companion, macos_ad_hoc_sign=True,
                       macos_minimum="11.0", inspector=inspect)

    def test_macos_bundle_zip_manifest_permissions_and_exclusions(self):
        result = self.build(); bundle = Path(result["bundle"])
        plist = plistlib.loads((bundle / "Contents/Info.plist").read_bytes())
        self.assertEqual((plist["CFBundleExecutable"], plist["LSMinimumSystemVersion"], plist["CFBundleShortVersionString"]), ("recordbox", "11.0", "0.1.0"))
        manifest = json.loads((bundle / "Contents/Resources/runtime-manifest.json").read_text())
        self.assertEqual(manifest["source"]["commit"], self.commit)
        self.assertFalse(manifest["distribution"]["signing_performed"])
        self.assertFalse(manifest["distribution"]["notarization_performed"])
        self.assertEqual((bundle / "Contents/MacOS/recordbox").read_bytes(), self.binary.read_bytes())
        with zipfile.ZipFile(result["archive"]) as archive:
            self.assertEqual(archive.testzip(), None)
            self.assertEqual(stat.S_IMODE(archive.getinfo("Recordbox.app/Contents/MacOS/recordbox").external_attr >> 16), 0o755)
            self.assertEqual(stat.S_IMODE(archive.getinfo("Recordbox.app/Contents/Info.plist").external_attr >> 16), 0o644)
            self.assertTrue(all(name.startswith("Recordbox.app/") for name in archive.namelist()))
            self.assertFalse(any(private in name for name in archive.namelist() for private in ("master.db", ".mp3", ".th", "token", "target")))
        self.assertEqual(package.sha256(Path(result["archive"])), result["sha256"])

    def test_macos_minimum_must_match_the_pinned_deployment_target(self):
        with self.assertRaisesRegex(package.PackageError, "requires macOS 11.0; the build pinned 10.12"):
            self.build(macos_minimum="10.12")
        with self.assertRaisesRegex(package.PackageError, "needs a macOS package"):
            self.build(platform="linux", architecture="x86_64", macos_minimum="11.0")
        self.assertTrue(package.same_version("11.0", "11") and package.same_version("10.12", "10.12.0"))
        self.assertFalse(package.same_version("11.0", "11.1") or package.same_version(None, "11.0"))
        result = self.build(macos_minimum="11")
        plist = plistlib.loads((Path(result["bundle"]) / "Contents/Info.plist").read_bytes())
        self.assertEqual(plist["LSMinimumSystemVersion"], "11.0")

    def test_macos_plist_encoding_uses_the_native_converter(self):
        values = {"CFBundleName": "Recordbox", "CFBundleVersion": "0.1.0", "NSHighResolutionCapable": True}
        converted = plistlib.dumps(values)
        with patch.object(package, "run_tool", return_value=converted.decode()) as run:
            self.assertEqual(package.encode_macos_plist(values), converted)
        self.assertEqual(run.call_args.args, ("/usr/bin/plutil", "-convert", "xml1", "-o", "-", "-"))
        self.assertEqual(json.loads(run.call_args.kwargs["input"]), values)

    def test_packager_starts_and_encodes_plist_without_python_expat(self):
        script = """
import sys

class MissingExpat:
    def find_spec(self, name, *args):
        if name == "pyexpat":
            raise ImportError("system libexpat has no required symbol")

sys.meta_path.insert(0, MissingExpat())
sys.path.insert(0, sys.argv[1])
import build_archive

build_archive.run_tool = lambda *args, **kwargs: "<plist/>"
assert build_archive.encode_macos_plist({"CFBundleName": "Recordbox"}) == b"<plist/>"
sys.argv = ["build_archive.py", "--source-root", sys.argv[2], "--check-version"]
build_archive.main()
"""
        result = subprocess.run([sys.executable, "-B", "-c", script, str(Path(package.__file__).parent), str(self.source)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["version"], "0.1.0")

    def test_macos_bundle_signature_seals_manifest_and_survives_launch(self):
        verified = []
        cdhash = "a1" * 20
        def native_tool(tool, command, *args):
            self.assertEqual(tool, "/usr/bin/codesign")
            bundle = Path(args[-1])
            seal = bundle / package.MACOS_SEAL
            manifest = bundle / "Contents/Resources/runtime-manifest.json"
            if command == "--force":
                self.assertEqual(args[:-1], ("--sign", "-", "--timestamp=none"))
                seal.parent.mkdir()
                seal.write_text(package.sha256(manifest))
                with (bundle / package.MACOS_ENTRYPOINT).open("ab") as binary:
                    binary.write(b"ad-hoc fixture")
            elif command == "--verify":
                self.assertIn("--strict", args)
                if seal.read_text() != package.sha256(manifest):
                    raise package.PackageError("A sealed resource changed")
                verified.append(bundle)
            else:
                self.assertEqual(command, "--display")
                return f"CandidateCDHash sha256={cdhash}\nCDHash={cdhash.upper()}\nSignature=adhoc\n"
            return ""

        def run(command, **kwargs):
            profile = Path(kwargs["env"]["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            Path(command[2]).write_bytes(png())
            return subprocess.CompletedProcess(command, 0)

        def change_manifest_after_launch(command, **kwargs):
            result = run(command, **kwargs)
            bundle = Path(command[0]).parents[2]
            (bundle / "Contents/Resources/runtime-manifest.json").write_text("launch changed sealed data")
            return result

        def change_executable_after_launch(command, **kwargs):
            result = run(command, **kwargs)
            with Path(command[0]).open("ab") as executable:
                executable.write(b"changed executable")
            return result

        with patch.object(package, "run_tool", side_effect=native_tool):
            result = self.build(macos_ad_hoc_sign=True)
            archive = Path(result["archive"])
            with patch.object(smoke_app.sys, "platform", "darwin"):
                with patch.object(smoke_app.subprocess, "run", side_effect=run):
                    report = smoke_app.smoke(archive, self.root / "signed-smoke", 20)
                self.assertEqual(len(verified), 3)
                self.assertNotEqual(verified[0], verified[1])
                self.assertEqual(verified[1], verified[2])
                self.assertEqual(verified[1].parent.name, "unpacked application")

                failed = self.root / "modified-smoke"
                with patch.object(smoke_app.subprocess, "run", side_effect=change_manifest_after_launch):
                    with self.assertRaisesRegex(package.PackageError, "A sealed resource changed"):
                        smoke_app.smoke(archive, failed, 20)
                with patch.object(smoke_app.subprocess, "run", side_effect=change_executable_after_launch):
                    with self.assertRaisesRegex(package.PackageError, "executable changed"):
                        smoke_app.smoke(archive, self.root / "changed-executable", 20)

        failed_report = json.loads((failed / "smoke.json").read_text())
        self.assertEqual(failed_report["process_returncode"], 0)
        self.assertEqual(failed_report["status"], "failed")
        self.assertNotIn("macos_bundle_signature", failed_report)

        bundle = Path(result["bundle"])
        manifest = result["manifest"]
        self.assertEqual(manifest["distribution"], package.MACOS_AD_HOC_DISTRIBUTION)
        self.assertTrue(package.MACOS_SIGNATURE_FILES.isdisjoint(row["path"] for row in manifest["files"]))
        self.assertEqual((bundle / package.MACOS_ENTRYPOINT).read_bytes(), self.binary.read_bytes() + b"ad-hoc fixture")
        self.assertEqual(report["macos_bundle_signature"], "ad-hoc")
        self.assertEqual(report["macos_cdhash"], cdhash)
        self.assertEqual(report["macos_executable_sha256"], package.sha256(bundle / package.MACOS_ENTRYPOINT))

    def test_macos_signature_verification_requires_a_resource_seal_and_ad_hoc_identity(self):
        bundle = self.root / "Recordbox.app"
        with patch.object(package, "run_tool") as run:
            with self.assertRaisesRegex(package.PackageError, "no resource seal"):
                package.verify_macos_ad_hoc_signature(bundle)
            run.assert_not_called()
        seal = bundle / package.MACOS_SEAL
        seal.parent.mkdir(parents=True)
        seal.touch()
        with patch.object(package, "run_tool", side_effect=["", "Authority=Example"]):
            with self.assertRaisesRegex(package.PackageError, "Expected an ad-hoc"):
                package.verify_macos_ad_hoc_signature(bundle)
        for identity in ("", "CDHash=123", "CDHash=" + "g" * 40, ("CDHash=" + "a" * 40 + "\n") * 2):
            with self.subTest(identity=identity), patch.object(package, "run_tool", side_effect=["", f"Signature=adhoc\n{identity}"]):
                with self.assertRaisesRegex(package.PackageError, "one CDHash"):
                    package.verify_macos_ad_hoc_signature(bundle)

    def test_locked_mp3_codec_sources_licenses_and_rebuild_instructions_ship_offline(self):
        sources = self.source / "packaging/lame"
        shutil.copytree(Path(package.__file__).parent / "lame", sources)
        archives = sorted(sources.glob("*.crate"))
        self.assertEqual(len(archives), 2)
        with (self.source / "app/Cargo.lock").open("a", encoding="utf-8") as lock:
            for archive in archives:
                name, version = archive.stem.rsplit("-", 1)
                lock.write(f'\n[[package]]\nname="{name}"\nversion="{version}"\n'
                           f'source="registry+https://github.com/rust-lang/crates.io-index"\nchecksum="{package.sha256(archive)}"\n')
        result = self.build()
        with zipfile.ZipFile(result["archive"]) as package_zip:
            location = "Recordbox.app/Contents/Resources/runtime-notices/LAME/"
            self.assertEqual(package_zip.read(location + "recordbox-source.txt").decode().strip(),
                             f"https://github.com/fantuz/recordbox/archive/{self.commit}.tar.gz")
            for archive in archives:
                self.assertEqual(package_zip.read(location + archive.name), archive.read_bytes())
            for notice in ("GPL-3.0.txt", "LGPL-3.0.txt", "LAME-COPYING.txt", "LAME-LICENSE.txt", "README.md"):
                self.assertTrue(package_zip.read(location + notice))
        archives[0].write_bytes(b"fixture substituted after compiling")
        self.output = self.root / "bad-output"
        with self.assertRaisesRegex(package.PackageError, "mismatched locked codec source"):
            self.build()
        self.assertEqual(Path(result["archive"] + ".sha256").read_text(), result["sha256"] + "  Recordbox-0.1.0-macos-arm64.zip\n")

    def test_macos_x86_64_is_a_separate_archive(self):
        result = self.build(architecture="x86_64")
        self.assertTrue(result["archive"].endswith("macos-x86_64.zip"))
        self.assertEqual(result["manifest"]["target"]["architecture"], "x86_64")

    def test_windows_bundles_only_recursive_required_dlls_and_notice(self):
        runtime = self.root / "vcpkg"; runtime.mkdir()
        for name in ("libcrypto-3-x64.dll", "vcruntime140.dll", "libssl-3-x64.dll", "secret.mp3"):
            (runtime / name).write_bytes(name.encode())
        notice = self.root / "OpenSSL.txt"; notice.write_text("OpenSSL fixture notice")
        def inspect(path, _):
            dependencies = {"libcrypto-3-x64.dll": None, "kernel32.dll": None} if path == self.binary else {"vcruntime140.dll": None} if path.name.startswith("libcrypto") else {"api-ms-win-crt-runtime-l1-1-0.dll": None}
            return package.BinaryInfo("x86_64", dependencies)
        result = self.build("windows", "x86_64", inspect, runtime_dirs=[runtime], runtime_notices=[notice])
        bundle = Path(result["bundle"])
        self.assertEqual(result["manifest"]["runtime"]["bundled_libraries"], ["libcrypto-3-x64.dll", "vcruntime140.dll"])
        self.assertTrue((bundle / "runtime-notices/1-OpenSSL.txt").is_file())
        self.assertFalse((bundle / "libssl-3-x64.dll").exists())
        self.assertFalse((bundle / "secret.mp3").exists())

    def test_windows_missing_dll_fails_instead_of_using_path(self):
        with self.assertRaisesRegex(package.PackageError, "libcrypto"):
            self.build("windows", "x86_64", lambda *_: package.BinaryInfo("x86_64", {"libcrypto-3-x64.dll": None}))

    def test_windows_reported_modes_are_normalized_in_zip_and_manifest(self):
        library = self.root / "libcrypto-3-x64.dll"; library.write_bytes(b"native DLL fixture")
        original_stat = Path.stat
        def windows_stat(path, *, follow_symlinks=True):
            result = original_stat(path, follow_symlinks=follow_symlinks); fields = list(result)
            kind = stat.S_IFMT(result.st_mode)
            reported = 0o777 if stat.S_ISDIR(result.st_mode) or path.name.lower() in {"recordbox", "recordbox.exe"} else 0o666
            fields[stat.ST_MODE] = kind | reported
            return os.stat_result(fields)
        def inspect(path, _):
            return package.BinaryInfo("x86_64", {library.name: None} if path == self.binary else {"kernel32.dll": None})
        with patch.object(Path, "stat", windows_stat):
            result = self.build("windows", "x86_64", inspect, runtime_files=[library])
        for entry in result["manifest"]["files"]:
            self.assertEqual(entry["mode"], "0755" if entry["path"] == "recordbox.exe" else "0644")
        with zipfile.ZipFile(result["archive"]) as archive:
            for entry in archive.infolist():
                expected = 0o755 if entry.is_dir() or Path(entry.filename).name == "recordbox.exe" else 0o644
                self.assertEqual(stat.S_IMODE(entry.external_attr >> 16), expected, entry.filename)

    def test_windows_staging_uses_exact_target_paths_for_posix_execute_bits(self):
        with patch.object(package.sys, "platform", "win32"):
            for target, executables in (
                ("linux", ("recordbox", "bin/recordbox", "extras/prolink/prolink",
                           "extras/rekordbox-db-helper/rekordbox-db-helper",
                           "tools/recordbox-linux-audio-check.sh")),
                ("macos", ("Contents/MacOS/recordbox", "Contents/Resources/extras/prolink/prolink",
                           "Contents/Resources/extras/rekordbox-db-helper/rekordbox-db-helper",
                           "Contents/Resources/extras/rekordbox-db-helper/schedule-macos.sh")),
            ):
                bundle = self.root / target
                bundle.mkdir()
                for name in (*executables, "docs/recordbox", "docs/prolink", "runtime-manifest.json",
                             "docs/rekordbox-db-helper", "docs/schedule-macos.sh",
                             "docs/recordbox-linux-audio-check.sh", "LINUX-LOW-LATENCY.md"):
                    path = bundle / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b"fixture")
                    path.chmod(0o666)
                    expected = 0o755 if name in executables else 0o644
                    self.assertEqual(package.distribution_mode(path, target, bundle), expected, name)

    @unittest.skipIf(os.name == "nt", "POSIX filesystem permission semantics")
    def test_non_windows_distribution_mode_preserves_file_permissions(self):
        self.binary.chmod(0o640)
        self.assertEqual(package.distribution_mode(self.binary, "macos", self.source), 0o640)
        self.assertEqual(package.distribution_mode(self.binary, "linux", self.source), 0o640)

    def test_runtime_library_architecture_must_match(self):
        library = self.root / "custom.dll"; library.write_bytes(b"fixture")
        def inspect(path, _):
            return package.BinaryInfo("x86_64", {"custom.dll": None}) if path == self.binary else package.BinaryInfo("arm64")
        with self.assertRaisesRegex(package.PackageError, "Architecture mismatch"):
            self.build("windows", "x86_64", inspect, runtime_files=[library])

    def test_windows_on_arm_and_asio_archives_have_distinct_names_and_stay_standard_builds(self):
        windows = lambda architecture: lambda *_: package.BinaryInfo(architecture, {"kernel32.dll": None})
        result = self.build("windows", "arm64", windows("arm64"))
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.1.0-windows-arm64.zip")
        self.assertNotIn("audio", result["manifest"]["target"])
        gpl = self.root / "COPYING-GPL-3.0.txt"; gpl.write_text("GPLv3 fixture\n")
        with self.assertRaisesRegex(package.PackageError, "GPLv3 text"):
            self.build("windows", "x86_64", windows("x86_64"), asio=True)
        result = self.build("windows", "x86_64", windows("x86_64"), runtime_notices=[gpl], asio=True)
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.1.0-windows-x86_64-asio.zip")
        self.assertEqual(Path(result["bundle"]).name, "Recordbox-0.1.0-windows-x86_64-asio")
        self.assertEqual(result["manifest"]["target"]["audio"], "asio")
        self.assertEqual((Path(result["bundle"]) / "runtime-notices/1-COPYING-GPL-3.0.txt").read_bytes(), gpl.read_bytes())
        self.assertNotIn("audio", self.build("windows", "x86_64", windows("x86_64"))["manifest"]["target"])
        for platform, architecture, options in (("windows", "arm64", {}), ("linux", "x86_64", {}),
                                                ("windows", "x86_64", {"cuda12": True}), ("windows", "x86_64", {"vulkan": True})):
            with self.subTest(platform=platform, architecture=architecture, options=options), \
                 self.assertRaisesRegex(package.PackageError, "standard Windows x86_64 build"):
                self.build(platform, architecture, runtime_notices=[gpl], asio=True, **options)
        self.assertFalse(any(variant == "asio" or platform == "windows" and architecture == "arm64"
                             for platform, architecture, variant, _ in package.release_archives("0.9.20")))

    def set_version(self, version):
        (self.source / "VERSION").write_text(f"{version}\n")
        (self.source / "app/Cargo.toml").write_text(f'[package]\nname="recordbox"\nversion="{version}"\n', encoding="utf-8")
        (self.source / "app/Cargo.lock").write_text(f'version = 4\n[[package]]\nname="recordbox"\nversion="{version}"\n')

    def test_consolidated_archives_carry_every_feature_without_variant_suffixes(self):
        self.set_version("0.10.0")
        self.assertEqual([name for *_, name in package.release_archives("0.10.0")], [
            "Recordbox-0.10.0-macos-arm64.zip", "Recordbox-0.10.0-macos-x86_64.zip", "Recordbox-0.10.0-windows-x86_64.zip",
            "Recordbox-0.10.0-linux-x86_64.tar.gz", "Recordbox-0.10.0-windows-x86_64-cuda12.zip",
            "Recordbox-0.10.0-linux-x86_64-cuda12.tar.gz", "Recordbox-0.10.0-windows-arm64.zip"])
        windows = lambda *_: package.BinaryInfo("x86_64", {"kernel32.dll": None})
        gpl = self.root / "COPYING-GPL-3.0.txt"; gpl.write_text("GPLv3 fixture\n")
        with self.assertRaisesRegex(package.PackageError, "every Windows x64 archive includes ASIO"):
            self.build("windows", "x86_64", windows)
        with self.assertRaisesRegex(package.PackageError, "includes the Windows ML runtime"):
            self.build("windows", "x86_64", windows, runtime_notices=[gpl], asio=True)
        runtime = self.root / "winml"; runtime.mkdir()
        with patch.object(package.winml_runtime, "verify", return_value=None), \
             patch.dict(package.winml_runtime.FILES, {}, clear=True), patch.object(package.winml_runtime, "LIBRARIES", ()):
            (self.source / "docs").mkdir(exist_ok=True)
            for guide in ("WINML.md", "DIRECTML.md"): (self.source / "docs" / guide).write_text("guide fixture\n")
            self.binary.write_bytes(self.binary.read_bytes() + b"recordbox_htdemucs")
            result = self.build("windows", "x86_64", windows, runtime_notices=[gpl], asio=True, winml=runtime)
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.10.0-windows-x86_64.zip")
        self.assertEqual((result["manifest"]["target"]["stems"], result["manifest"]["target"]["audio"]), ("windows-ml", "asio"))
        self.assertTrue((Path(result["bundle"]) / "WINML.md").is_file())
        # The CUDA archive includes ASIO too and must delay-load NVIDIA's libraries.
        cuda = lambda *_: package.BinaryInfo("x86_64", {"kernel32.dll": None, "nvcuda.dll": None, "cublas64_12.dll": None})
        self.binary.write_bytes(self.binary.read_bytes() + b".target sm_61 .entry conv1d_f32( .entry softmax_f32(")
        eager = "  Image has the following dependencies:\n\n    nvcuda.dll\n    cublas64_12.dll\n"
        delayed = "  Image has the following dependencies:\n\n    kernel32.dll\n\n  Image has the following delay load dependencies:\n\n    nvcuda.dll\n    cublas64_12.dll\n"
        with patch.object(package, "run_tool", return_value=eager + delayed[delayed.index("\n  Image has the following delay"):]), \
             self.assertRaisesRegex(package.PackageError, "no NVIDIA library at startup"):
            self.build("windows", "x86_64", cuda, runtime_notices=[gpl], asio=True, cuda12=True)
        (self.source / "docs/CUDA12.md").write_text("CUDA fixture\n")
        with patch.object(package, "run_tool", return_value=eager), self.assertRaisesRegex(package.PackageError, "delay-load"):
            self.build("windows", "x86_64", cuda, runtime_notices=[gpl], asio=True, cuda12=True)
        with patch.object(package, "run_tool", return_value=delayed):
            result = self.build("windows", "x86_64", cuda, runtime_notices=[gpl], asio=True, cuda12=True)
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.10.0-windows-x86_64-cuda12.zip")
        # Linux x64 carries Vulkan without a suffix.
        with self.assertRaisesRegex(package.PackageError, "includes Vulkan STEMS"):
            self.build("linux", "x86_64")
        shader = self.source / "app/src/stems/vulkan/linear.wgsl"; shader.parent.mkdir(parents=True)
        shader.write_bytes(b"@compute fn fixture_projection() {}"); (self.source / "docs/VULKAN.md").write_text("Vulkan fixture\n")
        self.binary.write_bytes(self.binary.read_bytes() + shader.read_bytes())
        result = self.build("linux", "x86_64", vulkan=True)
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.10.0-linux-x86_64.tar.gz")

    def test_mixxx_profile_notices_ship_in_every_archive(self):
        mixxx = self.source / "app/src/midi/profiles/mixxx"; mixxx.mkdir(parents=True)
        (mixxx / "NOTICE.md").write_text("Mixxx attributions fixture\n"); (mixxx / "GPL-2.0.txt").write_text("GPL fixture\n")
        mapping = b"@file,1,fixture\r\n# separate data fixture\r\n"
        (mixxx / "fixture.csv").write_bytes(mapping)
        result = self.build()
        root = Path(result["bundle"])
        resources = root / "Contents/Resources"
        notices = resources / "runtime-notices/Mixxx-controller-profiles"
        data = resources / "controller-profiles/mixxx"
        for name in ("NOTICE.md", "GPL-2.0.txt"):
            self.assertEqual((notices / name).read_bytes(), (mixxx / name).read_bytes())
            self.assertEqual((data / name).read_bytes(), (mixxx / name).read_bytes())
        self.assertEqual((data / "fixture.csv").read_bytes(), mapping)
        self.assertNotIn(mapping, (root / "Contents/MacOS/recordbox").read_bytes())
        indexed = {f["path"] for f in result["manifest"]["files"]}
        self.assertIn("Contents/Resources/controller-profiles/mixxx/fixture.csv", indexed)
        self.output = self.root / "embedded"
        self.binary.write_bytes(self.binary.read_bytes() + mapping)
        with self.assertRaisesRegex(package.PackageError, "compiled-in Mixxx profile"):
            self.build()
        (mixxx / "NOTICE.md").unlink()
        with self.assertRaisesRegex(package.PackageError, "attribution and licence files"):
            self.build()

    def test_archive_carries_project_and_third_party_licence_guide(self):
        docs = self.source / "docs"; docs.mkdir(exist_ok=True)
        guide = docs / "LICENSING-AND-CREDITS.md"
        guide.write_text("Licence scope and credits fixture\n", encoding="utf-8")
        result = self.build()
        path = Path(result["bundle"]) / "Contents/Resources"
        self.assertEqual((path / guide.name).read_bytes(), guide.read_bytes())
        self.assertTrue((path / "LICENSE.txt").is_file())

    def test_linux_tar_launcher_modes_runtime_and_abi(self):
        library = self.root / "libcustom.so.1"; library.write_bytes(b"custom native library")
        def inspect(path, _):
            if path == self.binary:
                return package.BinaryInfo("x86_64", {"libcustom.so.1": str(library), "libc.so.6": "/lib/x86_64-linux-gnu/libc.so.6"}, abi_versions={"GLIBC": "2.31"})
            return package.BinaryInfo("x86_64", {"libc.so.6": "/lib/x86_64-linux-gnu/libc.so.6"}, abi_versions={"GLIBC": "2.35"})
        result = self.build("linux", "x86_64", inspect, runtime_files=[library])
        self.assertEqual(result["manifest"]["target"]["abi_versions"], {"GLIBC": "2.35"})
        with tarfile.open(result["archive"]) as archive:
            prefix = "Recordbox-0.1.0-linux-x86_64/"
            self.assertEqual(archive.getmember(prefix + "recordbox").mode, 0o755)
            self.assertEqual(archive.getmember(prefix + "bin/recordbox").mode, 0o755)
            self.assertEqual(archive.getmember(prefix + "lib/libcustom.so.1").mode, 0o644)
            self.assertTrue(all(entry.uid == entry.gid == entry.mtime == 0 for entry in archive))
            self.assertTrue(all(entry.isfile() or entry.isdir() for entry in archive))
        self.assertIn(b'"$bundle_dir/bin/recordbox" "$@"', (Path(result["bundle"]) / "recordbox").read_bytes())

    def test_linux_vulkan_preview_has_distinct_name_shader_and_guide(self):
        (self.source / "docs").mkdir(exist_ok=True)
        guide = self.source / "docs/VULKAN.md"
        guide.write_text("Vulkan preview fixture\n")
        shader = self.source / "app/src/stems/vulkan/linear.wgsl"
        shader.parent.mkdir(parents=True)
        shader.write_bytes(b"@compute fn fixture_projection() {}")
        with self.assertRaisesRegex(package.PackageError, "must contain the HTDemucs projection shader"):
            self.build("linux", "x86_64", vulkan=True)
        self.binary.write_bytes(self.binary.read_bytes() + shader.read_bytes())
        result = self.build("linux", "x86_64", vulkan=True)
        archive_name = Path(result["archive"]).name
        self.assertEqual(archive_name, "Recordbox-0.1.0-linux-x86_64-vulkan.tar.gz")
        self.assertEqual(result["manifest"]["target"]["stems"], "vulkan")
        self.assertEqual((Path(result["bundle"]) / "VULKAN.md").read_bytes(), guide.read_bytes())
        self.assertFalse(any(variant == "vulkan" for _, _, variant, _ in package.release_archives("0.5.8")))

    def test_vulkan_preview_rejects_other_targets_and_mixed_backends(self):
        for platform, architecture, options in (("macos", "arm64", {}), ("windows", "x86_64", {}),
                                                ("linux", "arm64", {}), ("linux", "x86_64", {"cuda12": True}),
                                                ("linux", "x86_64", {"directml": self.root})):
            with self.subTest(platform=platform, architecture=architecture, options=options):
                with self.assertRaisesRegex(package.PackageError, "separate Linux x86_64 build"):
                    self.build(platform, architecture, vulkan=True, **options)

    def test_non_system_dependency_is_rejected(self):
        for platform, dependency in (("macos", "/opt/homebrew/opt/openssl/lib/libcrypto.3.dylib"), ("macos", "@rpath/libcrypto.3.dylib"), ("linux", "/home/builder/libcustom.so")):
            with self.subTest(platform=platform, dependency=dependency), self.assertRaises(package.PackageError):
                self.build(platform, "arm64", lambda *_: package.BinaryInfo("arm64", {dependency: dependency}, "11.0"))

    def test_false_system_path_is_rejected(self):
        self.assertFalse(package.system_dependency("bad", "/usr/lib/../local/libevil.dylib", "macos"))
        self.assertFalse(package.system_dependency("vcruntime140.dll", None, "windows"))

    def test_unsafe_version_and_short_commit_are_rejected(self):
        (self.source / "app/Cargo.toml").write_text('[package]\nversion="../../private"\n')
        with self.assertRaisesRegex(package.PackageError, "safe release version"): self.build()
        self.commit = "abc123"
        with self.assertRaisesRegex(package.PackageError, "full Git source commit"): self.build()
        self.assertFalse(self.output.exists())

    def test_version_mismatch_fails_before_inspection_or_output_creation(self):
        (self.source / "VERSION").write_text("0.5.0\n")
        with patch.object(package, "inspect_binary") as inspect, self.assertRaisesRegex(package.PackageError, "does not match Cargo.toml"):
            package.build_archive(self.binary, self.source, self.output, "macos", "arm64", self.commit)
        inspect.assert_not_called(); self.assertFalse(self.output.exists())
        (self.source / "VERSION").write_text("0.1.0\n")
        (self.source / "app/Cargo.lock").write_text('[[package]]\nname="recordbox"\nversion="0.5.0"\n')
        with self.assertRaisesRegex(package.PackageError, "Cargo.lock recordbox version"):
            package.read_release_version(self.source)

    def test_version_reader_requires_one_local_lock_entry_and_marker(self):
        lock = self.source / "app/Cargo.lock"
        entry = '[[package]]\nname="recordbox"\nversion="0.1.0"\n'
        for contents in ("", entry + entry, entry + 'source="registry+https://example.invalid"\n'):
            lock.write_text(contents)
            with self.subTest(contents=contents), self.assertRaisesRegex(package.PackageError, "exactly one local recordbox"):
                package.read_release_version(self.source)
        lock.write_text(entry); (self.source / "VERSION").unlink()
        with self.assertRaisesRegex(package.PackageError, "Missing or invalid release version metadata"):
            package.read_release_version(self.source)

    def test_semver_rejects_unsafe_names_empty_identifiers_and_leading_zeros(self):
        for version in ("../0.5.0", "01.5.0", "0.5.0-", "0.5.0-rc..1", "0.5.0-01", "0.5.0+build..x"):
            (self.source / "app/Cargo.toml").write_text(f'[package]\nname="recordbox"\nversion="{version}"\n')
            with self.subTest(version=version), self.assertRaisesRegex(package.PackageError, "safe release version"):
                package.read_release_version(self.source)

    def test_release_050_archive_plist_and_manifest_use_checked_version(self):
        (self.source / "VERSION").write_text("0.5.0\n")
        (self.source / "app/Cargo.toml").write_text('[package]\nname="recordbox"\nversion="0.5.0"\n')
        (self.source / "app/Cargo.lock").write_text('[[package]]\nname="recordbox"\nversion="0.5.0"\n')
        result = self.build()
        self.assertEqual(Path(result["archive"]).name, "Recordbox-0.5.0-macos-arm64.zip")
        self.assertEqual(result["manifest"]["version"], "0.5.0")
        plist = plistlib.loads((Path(result["bundle"]) / "Contents/Info.plist").read_bytes())
        self.assertEqual(plist["CFBundleShortVersionString"], "0.5.0")
        self.assertEqual(plist["CFBundleVersion"], "0.5.0")

    def test_check_version_cli_runs_without_native_tools_and_rejects_wrong_tag(self):
        command = [sys.executable, str(Path(package.__file__)), "--source-root", str(self.source), "--check-version"]
        result = subprocess.run([*command, "--tag", "v0.1.0"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["version"], "0.1.0")
        for tag in ("v0.5.0", "0.1.0", "refs/tags/v0.1.0", "v0.1.0\n"):
            result = subprocess.run([*command, "--tag", tag], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Release tag must be v0.1.0", result.stderr)
        self.assertFalse(self.output.exists())

    def test_isolated_packaging_clis_load_siblings_outside_the_checkout(self):
        for name in ("directml_runtime", "winml_runtime", "build_archive", "db_helper_kit"):
            (self.source / f"{name}.py").write_text("raise AssertionError('imported from source root')\n")
        for module, args in ((package, ["--source-root", ".", "--check-version"]), (smoke_app, ["--help"])):
            with self.subTest(script=module.__name__):
                result = subprocess.run(
                    [sys.executable, "-I", "-B", str(Path(module.__file__).resolve()), *args],
                    cwd=self.source, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                if module is package:
                    self.assertEqual(json.loads(result.stdout)["version"], "0.1.0")
                else:
                    self.assertIn("--archive", result.stdout)
        # A missing runtime directory exercises the helper's lazy sibling import
        # before any native tool or executable can run.
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(Path(package.db_helper_kit.__file__).resolve()),
             "--platform", "windows", "--arch", "x86_64", "--binary", "helper.exe",
             "--runtime-dir", "missing", "--output", "out"],
            cwd=self.source, capture_output=True, text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Runtime directory does not exist", result.stderr)

    def test_existing_output_is_preserved(self):
        result = self.build(); digest = package.sha256(Path(result["archive"]))
        with self.assertRaisesRegex(package.PackageError, "Output already exists"): self.build()
        self.assertEqual(package.sha256(Path(result["archive"])), digest)

    def test_repeated_packaging_is_reproducible(self):
        first = self.build(); self.output = self.root / "output-two"; second = self.build()
        self.assertEqual(first["sha256"], second["sha256"])

    def test_inspection_output_parsers(self):
        mac = package.parse_macos("arm64\n", "recordbox:\n\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1345.120.2)\n", "    cmd LC_BUILD_VERSION\n    minos 11.0\n")
        self.assertEqual((mac.architecture, mac.minimum_macos), ("arm64", "11.0"))
        with self.assertRaises(package.PackageError): package.parse_macos("arm64 x86_64", "", "")
        win = package.parse_windows(" 8664 machine (x64)\n", "    KERNEL32.dll\n    libcrypto-3-x64.dll\n")
        self.assertEqual(set(win.dependencies), {"kernel32.dll", "libcrypto-3-x64.dll"})
        linux = package.parse_linux(" Machine: Advanced Micro Devices X86-64\n", " libasound.so.2 => /lib/x86_64-linux-gnu/libasound.so.2 (0x1)\n libcustom.so => not found\n", "Name: GLIBC_2.9\nName: GLIBC_2.35\nName: GLIBCXX_3.4.29")
        self.assertEqual(linux.abi_versions, {"GLIBC": "2.35", "GLIBCXX": "3.4.29"})
        self.assertIsNone(linux.dependencies["libcustom.so"])

    def test_native_tool_failure_has_actionable_message(self):
        with patch.object(package.subprocess, "run", side_effect=FileNotFoundError), self.assertRaisesRegex(package.PackageError, "Required native inspection tool"):
            package.run_tool("missing-inspector", "fixture")

    def test_extraction_refuses_traversal_and_symlinks(self):
        for name, mode in (("../private", stat.S_IFREG | 0o644), ("safe/link", stat.S_IFLNK | 0o777)):
            archive = self.root / "malformed.zip"
            with zipfile.ZipFile(archive, "w") as output:
                entry = zipfile.ZipInfo(name); entry.create_system = 3; entry.external_attr = mode << 16
                output.writestr(entry, b"outside")
            with self.assertRaises(package.PackageError): smoke_app.extract_archive(archive, self.root / "unpacked")
        self.assertFalse((self.root / "private").exists())

    def test_png_requires_complete_image_and_valid_crc(self):
        image = self.root / "image.png"; image.write_bytes(png())
        self.assertEqual(smoke_app.png_dimensions(image), (1, 1))
        image.write_bytes(png()[:-4])
        with self.assertRaises(package.PackageError): smoke_app.png_dimensions(image)
        data = bytearray(png()); data[30] ^= 1; image.write_bytes(data)
        with self.assertRaises(package.PackageError): smoke_app.png_dimensions(image)

    def test_windows_dll_preflight_uses_a_short_lived_process(self):
        environment = {"PATH": "system-only"}
        with patch.object(smoke_app.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)) as run:
            smoke_app.windows_dll_preflight(self.source, ["libcrypto-3-x64.dll"], environment, self.root)
        command = run.call_args.args[0]
        self.assertEqual(command[:2], [sys.executable, "-c"])
        self.assertIn("ctypes.WinDLL", command[2])
        self.assertEqual(command[-1], str(self.source / "libcrypto-3-x64.dll"))
        self.assertEqual(run.call_args.kwargs["env"], environment)
        with patch.object(smoke_app.subprocess, "run", return_value=subprocess.CompletedProcess([], 1)), self.assertRaisesRegex(package.PackageError, "Bundled DLL loading failed"):
            smoke_app.windows_dll_preflight(self.source, ["missing.dll"], environment, self.root)

    def driver_fixture(self):
        directory = self.root / "Mesa x64"; directory.mkdir()
        for name in ("opengl32.dll", "libgallium_wgl.dll", "driverbridge.dll", "unused.dll"):
            (directory / name).write_bytes(("test driver " + name).encode())
        def inspect(path, _):
            dependencies = {"libgallium_wgl.dll": None} if path.name == "opengl32.dll" else {"driverbridge.dll": None} if path.name == "libgallium_wgl.dll" else {"kernel32.dll": None}
            return package.BinaryInfo("x86_64", dependencies)
        return directory, inspect

    def test_windows_software_gl_only_changes_the_temporary_smoke_copy(self):
        result = self.build("windows", "x86_64"); archive = Path(result["archive"])
        before = archive.read_bytes(); product = Path(result["bundle"])
        original_manifest = (product / "runtime-manifest.json").read_bytes()
        driver, inspect = self.driver_fixture(); launches = []
        def run(command, **kwargs):
            bundle = Path(command[0]).parent; launches.append(bundle)
            self.assertEqual(kwargs["env"]["GALLIUM_DRIVER"], "llvmpipe")
            self.assertEqual(kwargs["env"]["LIBGL_ALWAYS_SOFTWARE"], "1")
            self.assertEqual((bundle / "opengl32.dll").read_bytes(), (driver / "opengl32.dll").read_bytes())
            self.assertFalse((bundle / "unused.dll").exists())
            self.assertEqual((bundle / "runtime-manifest.json").read_bytes(), original_manifest)
            profile = Path(kwargs["env"]["PREPDECK_DATA"]); profile.mkdir(); (profile / "library.db").write_bytes(b"synthetic fixture")
            Path(command[2]).write_bytes(png())
            return subprocess.CompletedProcess(command, 0)
        with patch.object(smoke_app.sys, "platform", "win32"), patch.dict(os.environ, {"SystemRoot": str(self.root / "Windows")}), \
             patch.object(package, "inspect_binary", side_effect=inspect), patch.object(smoke_app, "windows_dll_preflight") as preflight, \
             patch.object(smoke_app.subprocess, "run", side_effect=run):
            report = smoke_app.smoke(archive, self.root / "driver-smoke", 20, driver)
        self.assertEqual(report["status"], "passed")
        self.assertTrue(report["profile_created"] and report["database_created"])
        self.assertEqual(report["process_returncode"], 0)
        self.assertTrue(report["windows_opengl_test_driver"]["temporary_override"])
        self.assertEqual({entry["name"] for entry in report["windows_opengl_test_driver"]["files"]}, {"opengl32.dll", "libgallium_wgl.dll", "driverbridge.dll"})
        self.assertIn("opengl32.dll", preflight.call_args.args[1])
        self.assertEqual(archive.read_bytes(), before)
        self.assertEqual((product / "runtime-manifest.json").read_bytes(), original_manifest)
        self.assertFalse((product / "opengl32.dll").exists())
        self.assertFalse(launches[0].exists())

    def test_windows_software_gl_refuses_wrong_architecture_and_missing_dependency(self):
        driver, inspect = self.driver_fixture(); bundle = self.root / "verified bundle"; bundle.mkdir()
        def wrong_arch(path, platform):
            info = inspect(path, platform)
            if path.name == "driverbridge.dll": info.architecture = "arm64"
            return info
        with patch.object(package, "inspect_binary", side_effect=wrong_arch), self.assertRaisesRegex(package.PackageError, "Architecture mismatch"):
            smoke_app.windows_opengl_override(bundle, driver, "x86_64")
        self.assertEqual(list(bundle.iterdir()), [])
        (driver / "driverbridge.dll").unlink()
        with patch.object(package, "inspect_binary", side_effect=inspect), self.assertRaisesRegex(package.PackageError, "Unresolved/non-system dependency"):
            smoke_app.windows_opengl_override(bundle, driver, "x86_64")
        self.assertEqual(list(bundle.iterdir()), [])

    def test_windows_software_gl_does_not_replace_verified_product_dll(self):
        driver, inspect = self.driver_fixture(); bundle = self.root / "verified bundle"; bundle.mkdir()
        (bundle / "driverbridge.dll").write_bytes(b"verified product runtime")
        with patch.object(package, "inspect_binary", side_effect=inspect), self.assertRaisesRegex(package.PackageError, "replace a verified application file"):
            smoke_app.windows_opengl_override(bundle, driver, "x86_64")
        self.assertEqual((bundle / "driverbridge.dll").read_bytes(), b"verified product runtime")
        self.assertFalse((bundle / "opengl32.dll").exists())

    def test_early_exit_without_png_preserves_startup_diagnostics(self):
        result = self.build("windows", "x86_64"); output = self.root / "early-exit"
        with patch.object(smoke_app.sys, "platform", "win32"), patch.dict(os.environ, {"SystemRoot": str(self.root / "Windows")}), \
             patch.object(smoke_app, "windows_dll_preflight"), \
             patch.object(smoke_app.subprocess, "run", return_value=subprocess.CompletedProcess([], 0)), self.assertRaises(FileNotFoundError):
            smoke_app.smoke(Path(result["archive"]), output, 20)
        report = json.loads((output / "smoke.json").read_text())
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["process_returncode"], 0)
        self.assertFalse(report["profile_created"])
        self.assertFalse(report["database_created"])

    def test_ui_review_rejects_a_closed_template_menu(self):
        self.output.mkdir()

        def render(argv, *, env, **kwargs):
            profile = Path(env["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            Path(argv[-1]).write_bytes(png(1280, 800, red=42, marker=True))
            return subprocess.CompletedProcess(argv, 0)

        with patch.object(smoke_app, "UI_REVIEW_VIEWS", (("midi-template", "performance"),)), \
             patch.object(smoke_app.subprocess, "run", side_effect=render), \
             self.assertRaisesRegex(package.PackageError, "did not open the Template menu"):
            smoke_app.capture_ui_review(self.binary, self.output, self.root, {}, 45)

    def test_ui_review_uses_distinct_profiles_and_fixed_hidpi_geometry(self):
        self.output.mkdir()
        calls = []

        def render(argv, *, cwd, env, **kwargs):
            shot = Path(argv[-1])
            self.assertEqual(cwd, self.root)
            profile = Path(env["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            size = tuple(map(int, env["PREPDECK_SHOT_SIZE"].split("x")))
            view, scale = env["PREPDECK_SHOT_VIEW"], float(env["WINIT_X11_SCALE_FACTOR"])
            self.assertEqual(env["PREPDECK_MIDI"], "off")
            if shot.name.startswith("midi-template-"):
                self.assertEqual(view, "performance")
                self.assertEqual(env["PREPDECK_SHOT_MIDI"], "template")
                renderer = smoke_app.MIDI_RENDERER
                if "repeat" in shot.name:
                    renderer = renderer.replace(b"23.2.1", b"24.0.0")
                kwargs["stdout"].write(renderer + b"\nMIDI gallery: Template menu open\n")
                view = "midi-template"
            self.assertNotIn("WAYLAND_DISPLAY", env)
            self.assertNotIn("WAYLAND_SOCKET", env)
            calls.append((size, view, scale, profile))
            value = 100 if view == "midi-template" else len(calls)
            shot.write_bytes(png(*(round(dimension * scale) for dimension in size), red=value, marker=True))
            return subprocess.CompletedProcess(argv, 0)

        inherited = {"WINIT_X11_SCALE_FACTOR": "2", "WAYLAND_DISPLAY": "wayland-0", "WAYLAND_SOCKET": "8",
                     "RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "GITHUB_EVENT_NAME": "pull_request",
                     "LIBGL_ALWAYS_SOFTWARE": "1"}
        with patch.object(smoke_app.subprocess, "run", side_effect=render), \
             patch("builtins.print") as warning, \
             patch.object(smoke_app, "compare_midi_template", return_value="rgba-hash") as compare:
            shots = smoke_app.capture_ui_review(self.binary, self.output, self.root, inherited, 45)
        self.assertEqual(warning.call_count, 3)
        self.assertEqual([(c.args[0].stem, c.args[3]) for c in compare.call_args_list],
                         [(f"{view}-{size}", scale)
                          for size, scale in (("1280x800", "1"), ("1920x1080", "1"), ("1280x800-150pct", "1.5"))
                          for view in ("midi-template", "midi-template-repeat")])
        self.assertEqual([(size, view, scale) for size, view, scale, _ in calls],
                         [(size, view, scale) for size, scale in (((1280, 800), 1), ((1920, 1080), 1), ((1280, 800), 1.5))
                          for view in ("", "performance", "prefs", "about", "midi-template", "midi-template")])
        self.assertEqual(len({profile for _, _, _, profile in calls}), 18)
        self.assertEqual(shots["preferences-1280x800"]["width"], 1280)
        self.assertEqual(shots["performance-1920x1080"]["height"], 1080)
        self.assertEqual(shots["midi-template-1280x800-150pct"]["reference"], "passed")
        self.assertTrue(shots["midi-template-1280x800-150pct"]["reviewed_renderer"])
        repeat = shots["midi-template-repeat-1280x800-150pct"]
        self.assertFalse(repeat["reviewed_renderer"])
        self.assertEqual(repeat["reference"], "passed")
        self.assertEqual(repeat["crop_rgba_sha256"], "rgba-hash")
        hidpi = shots["performance-1280x800-150pct"]
        self.assertEqual((hidpi["width"], hidpi["height"]), (1920, 1200))
        self.assertEqual(hidpi["logical_size"], [1280, 800])
        self.assertEqual(hidpi["x11_scale_factor"], 1.5)
        self.assertEqual(len(list(self.output.glob("*.log"))), 18)
        with self.assertRaisesRegex(package.PackageError, "overwrite"):
            smoke_app.capture_ui_review(self.binary, self.output, self.root, {}, 45)

    def test_template_reference_requires_the_reviewed_software_renderer(self):
        env = {"RUNNER_OS": "Linux", "RUNNER_ARCH": "X64", "GITHUB_EVENT_NAME": "pull_request",
               "LIBGL_ALWAYS_SOFTWARE": "1"}
        self.assertTrue(smoke_app.midi_reference_runner(env, smoke_app.MIDI_RENDERER))
        self.assertFalse(smoke_app.midi_reference_runner(env, b"renderer: OpenGL | hardware"))
        for key in env:
            self.assertFalse(smoke_app.midi_reference_runner({**env, key: ""}, smoke_app.MIDI_RENDERER))

    def test_template_region_ignores_timers_but_rejects_a_clipped_label(self):
        reference = smoke_app.MIDI_REFERENCES / "midi-template-100pct.png"
        region = smoke_app.MIDI_REGION
        encoded = bytearray()
        size = smoke_app.png_dimensions(reference, scanlines=encoded)
        crop = smoke_app.review_region(encoded, size, (0, 0, *size))
        width, height = 1280, 800
        rows = bytearray((4 * width + 1) * height)
        for y in range(size[1]):
            i = (4 * width + 1) * (region[1] + y) + 1 + 4 * region[0]
            rows[i:i + 4 * size[0]] = crop[y * 4 * size[0]:(y + 1) * 4 * size[0]]
        shot = self.root / "menu.png"
        for clock in (80, 180):
            rows[1] = clock
            smoke_app.compare_midi_template(shot, zlib.compress(rows), (width, height), "1")
        self.assertFalse(shot.with_suffix(".diff.png").exists())
        # Hide the end of the first template label with the menu background.
        for y in range(202, 219):
            i = (4 * width + 1) * y + 1 + 4 * 535
            rows[i:i + 4 * 32] = b"\x21\x21\x21\xff" * 32
        with self.assertRaisesRegex(package.PackageError, "MIDI Template review differs"):
            smoke_app.compare_midi_template(shot, zlib.compress(rows), (width, height), "1")
        for kind in ("expected", "actual", "diff"):
            self.assertEqual(smoke_app.png_dimensions(shot.with_suffix(f".{kind}.png")), size)
        self.assertEqual(shot.with_suffix(".expected.png").read_bytes(), reference.read_bytes())

    def test_ui_review_keeps_every_diff_even_if_the_renderer_changed(self):
        self.output.mkdir()

        def render(argv, *, env, stdout, **kwargs):
            profile = Path(env["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            stdout.write(b"renderer: OpenGL software update\nMIDI gallery: Template menu open\n")
            Path(argv[-1]).write_bytes(png(1280, 800, red=42, marker=True))
            return subprocess.CompletedProcess(argv, 0)

        views = (("midi-template", "performance"), ("midi-template-repeat", "performance"))
        with patch.object(smoke_app, "UI_REVIEW_VIEWS", views), \
             patch("builtins.print"), \
             patch.object(smoke_app, "UI_REVIEW_GEOMETRIES", smoke_app.UI_REVIEW_GEOMETRIES[:1]), \
             patch.object(smoke_app.subprocess, "run", side_effect=render), \
             self.assertRaisesRegex(package.PackageError, "MIDI Template review differs") as failure:
            smoke_app.capture_ui_review(self.binary, self.output, self.root, {"GITHUB_EVENT_NAME": "pull_request"}, 45)
        for view, _ in views:
            self.assertIn(f"{view}-1280x800.png", str(failure.exception))
            for kind in ("expected", "actual", "diff"):
                self.assertTrue((self.output / f"{view}-1280x800.{kind}.png").is_file())

    def test_review_region_undoes_each_png_filter_before_cropping(self):
        # Two grayscale pixels per row. Sub, Up, Average and Paeth need
        # unfiltered neighbours outside the requested right-hand column.
        rows = b"".join(bytes([kind]) + bytes([left]) * 4 + bytes([right]) * 4
                        for kind, left, right in [(0, 10, 20), (1, 30, 10), (2, 20, 20),
                                                  (3, 45, 15), (4, 20, 10)])
        crop = smoke_app.review_region(zlib.compress(rows), (2, 5), (1, 0, 2, 5))
        self.assertEqual(crop, b"".join(bytes([p]) * 4 for p in (20, 40, 60, 80, 100)))

    @unittest.skipUnless(sys.platform.startswith("linux"), "The packaged launcher needs a Linux shell")
    def test_opt_in_linux_runtime_check_never_launches_the_binary(self):
        launcher = self.root / "recordbox"
        launcher.write_bytes(package.linux_launcher())
        launcher.chmod(0o755)
        (self.root / "bin").mkdir()
        executable = self.root / "bin/recordbox"
        executable.write_text("#!/bin/sh\nexit 42\n")
        executable.chmod(0o755)
        tools = self.root / "tools"
        tools.mkdir()
        ldd = tools / "ldd"
        uname = tools / "uname"
        uname.write_text("#!/bin/sh\necho x86_64\n")
        uname.chmod(0o755)
        env = dict(os.environ, PATH=os.pathsep.join((str(tools), os.defpath)))
        for key in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
            env.pop(key, None)
        def invoke(*args):
            return subprocess.run([str(launcher), *args], capture_output=True, text=True, check=False, env=env)
        ldd.write_text("#!/bin/sh\nprintf 'libasound.so.2 => not found\\n'\n")
        ldd.chmod(0o755)
        result = invoke("--linux-runtime-check")
        self.assertEqual(result.returncode, 1)
        self.assertIn("libasound.so.2 => not found", result.stderr)
        self.assertEqual(invoke("--version").returncode, 42)
        ldd.write_text("#!/bin/sh\nprintf 'loader rejected the ABI\\n' >&2\nexit 1\n")
        self.assertIn("loader rejected the ABI", invoke("--linux-runtime-check").stderr)
        ldd.write_text("#!/bin/sh\nexit 0\n")
        self.assertIn("no X11/Wayland", invoke("--linux-runtime-check").stderr)
        env["WAYLAND_DISPLAY"] = "wayland-test"
        result = invoke("--linux-runtime-check")
        self.assertEqual(result.returncode, 0)
        self.assertIn("graphics and audio are not probed", result.stdout)
        uname.write_text("#!/bin/sh\necho aarch64\n")
        self.assertIn("this package is for x86_64", invoke("--linux-runtime-check").stderr)

    def test_ui_review_rejects_blank_corrupt_and_incomplete_frames(self):
        pixel = bytes([33, 54, 77, 255])
        solid = b"\1" + pixel + bytes(4) + b"\2" + bytes(8)
        for data in (solid, b"\0" + pixel * 2, solid + b"!", b"\5" + solid[1:]):
            with self.assertRaises(package.PackageError):
                smoke_app.review_fingerprint(zlib.compress(data), (2, 2))
        visible = solid[:-1] + b"\1"
        fingerprints = [smoke_app.review_fingerprint(zlib.compress(visible, level), (2, 2))
                        for level in (0, 9)]
        self.assertEqual(*fingerprints)

    def test_ui_review_rejects_wrong_size(self):
        self.output.mkdir()

        def render(argv, *, env, **kwargs):
            profile = Path(env["PREPDECK_DATA"])
            profile.mkdir()
            (profile / "library.db").touch()
            Path(argv[-1]).write_bytes(png())
            return subprocess.CompletedProcess(argv, 0)

        with patch.object(smoke_app.subprocess, "run", side_effect=render):
            with self.assertRaisesRegex(package.PackageError, "expected"):
                smoke_app.capture_ui_review(self.binary, self.output, self.root, {}, 45)

    def test_smoke_rejects_wrong_platform_before_launch(self):
        other = "linux" if sys.platform == "win32" else "windows"
        result = self.build(other, "x86_64")
        with patch.object(smoke_app.subprocess, "run") as launch:
            with self.assertRaisesRegex(package.PackageError, "native operating system"):
                smoke_app.smoke(Path(result["archive"]), self.root / "wrong-host", 20)
            launch.assert_not_called()

    def test_smoke_runs_extracted_entrypoint_with_isolated_data(self):
        self.binary.write_text(f"""#!/usr/bin/env python3
import os, sys
from pathlib import Path
assert sys.argv[1] == "--screenshot"
assert "PREPDECK_SHOT_SYNC" not in os.environ
assert "PREPDECK_SHOT_STEMS" not in os.environ
# Windows can give the child a short (8.3) spelling of the temporary root.
root = Path.cwd().resolve()
assert Path(__file__).resolve().is_relative_to(root / "unpacked application")
profile = Path(os.environ["PREPDECK_DATA"])
assert profile.resolve() == root / "synthetic-data"
profile.mkdir()
(profile / "library.db").write_text("fixture")
Path(sys.argv[2]).write_bytes({png()!r})
""", encoding="utf-8", newline="\n")
        host = {"win32": "windows", "darwin": "macos"}.get(sys.platform, "linux")
        result = self.build(host, "x86_64")
        private = self.root / "private-data"; private.mkdir(); sentinel = private / "library.db"; sentinel.write_text("keep")
        run = subprocess.run

        def run_fixture(argv, **kwargs):
            # Windows cannot execute a shebang. Run the extracted script in
            # a real child and leave the separate DLL preflight unchanged.
            if Path(argv[0]).name == "recordbox.exe":
                argv = [sys.executable, "-I", "-B", *argv]
            return run(argv, **kwargs)

        launcher = patch.object(smoke_app.subprocess, "run", run_fixture) if host == "windows" else nullcontext()
        output = self.root / "smoke"
        with launcher, patch.dict(os.environ, {"PREPDECK_DATA": str(private), "PREPDECK_SHOT_SYNC": "1", "PREPDECK_SHOT_STEMS": "1"}):
            try:
                report = smoke_app.smoke(Path(result["archive"]), output, 20)
            except package.PackageError as error:
                log = output / "application.log"
                if log.is_file():
                    error.add_note(log.read_text(encoding="utf-8", errors="replace"))
                raise
        self.assertEqual(report["status"], "passed")
        self.assertTrue(report["database_created"])
        self.assertEqual((output / "synthetic-window.png").read_bytes(), png())
        if host == "windows":
            self.assertEqual(report["bundled_dll_load_preflight"], "passed")
        self.assertEqual(sentinel.read_text(), "keep")
        self.assertEqual(list(private.iterdir()), [sentinel])


if __name__ == "__main__": unittest.main()
