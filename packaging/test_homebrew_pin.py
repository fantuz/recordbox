import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import homebrew_pin as pin


class TriggerTests(unittest.TestCase):
    def test_publish_completion_and_tag_builds_share_the_release_queue(self):
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/homebrew-pin.yml").read_text(encoding="utf-8")
        self.assertIn("workflows: ['Publish a validated release bundle', 'Build and package']", workflow)
        prepare = workflow.split("  prepare:\n    if: >-\n", 1)[1].split("\n    runs-on:", 1)[0]
        gate = " ".join(prepare.split())
        queue = " ".join(workflow.split("  group: >-\n", 1)[1].split("\n  cancel-in-progress:", 1)[0].split())
        self.assertIn("(" + gate + ") && 'recordbox-published-homebrew' || github.run_id", queue)
        for clause in [
            "github.event.workflow_run.conclusion == 'success'",
            "github.event.workflow_run.head_repository.full_name == github.repository",
            "name == 'Publish a validated release bundle' && github.event.workflow_run.head_branch == github.event.repository.default_branch",
            "name == 'Build and package' && github.event.workflow_run.event == 'push' && github.event.workflow_run.head_branch != github.event.repository.default_branch && startsWith(github.event.workflow_run.head_branch, 'v')",
        ]:
            self.assertIn(clause, gate)


class PinTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.origin = self.root / "origin.git"
        self.work = self.root / "work"
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", self.origin], check=True)
        subprocess.run(["git", "init", "-q", "-b", "main", self.work], check=True)
        cwd = Path.cwd()
        self.addCleanup(os.chdir, cwd)
        os.chdir(self.work)
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("remote", "add", "origin", str(self.origin))
        self.tag = "v1.2.3"
        self.formula = Path(pin.FORMULA)
        self.formula.parent.mkdir()
        self.original = ('class Recordbox < Formula\n  url "https://github.com/fantuz/recordbox.git",\n'
                         '      tag:      "v1.2.0",\n      revision: "' + "1" * 40 + '"\nend\n')
        self.formula.write_text(self.original)
        Path("VERSION").write_text("1.2.3\n")
        self.git("add", ".")
        self.git("commit", "-qm", "Publish source")
        self.src = self.git("rev-parse", "HEAD")
        self.git("tag", "-a", self.tag, "-m", self.tag)
        self.git("push", "origin", "main", self.tag)
        self.release = {"tag_name":self.tag, "draft":False, "prerelease":False, "published_at":"today",
                        "target_commitish":self.src, "body":f"<!-- recordbox-release-source: {self.src} -->"}
        subjects = ([n for _, _, _, n in pin.release_archives(self.tag[1:])]
                    + [n for *_, n in pin.db_helper_kit.release_assets(self.tag[1:])]
                    + [n for *_, n in pin.installers.release_assets(self.tag[1:])] + ["COMMIT-LOG.txt"])
        # The cask pins the Mac ZIPs only: the disk images get digests of their own.
        digests = {name: ("d" if name.endswith((".dmg", ".exe")) else "b" if "-macos-arm64." in name
                          else "c" if "-macos-x86_64." in name else "a") * 64
                   for name in subjects}
        self.manifest = "".join(f"{digests[name]}  {name}\n" for name in subjects).encode()
        self.release["assets"] = [
            {"name": name, "state": "uploaded", "size": 10, "digest": "sha256:" + digests[name]} for name in subjects
        ] + [{"name": "SHA256SUMS", "state": "uploaded", "size": len(self.manifest),
              "digest": "sha256:" + hashlib.sha256(self.manifest).hexdigest()}]
        self.enterContext(patch.object(pin, "checksum_manifest", side_effect=lambda asset: self.manifest))
        self.listed = [self.tag, "v1.1.0", "v1.2.4-rc1", "v1.2.2"]
        real = pin.command

        def command(*args, **kwargs):
            if args[0] == "gh":
                if "--paginate" in args:
                    return "\n".join(self.listed)
                return json.dumps(self.release)
            return real(*args, **kwargs)

        self.mock = patch.object(pin, "command", side_effect=command)
        self.mock.start()
        self.addCleanup(self.mock.stop)
        # Fake digests: the Mac archives' own signature is tested in MacosDistributionTests.
        self.notarized = False
        self.enterContext(patch.object(pin, "macos_notarized", side_effect=lambda tag, checksums: self.notarized))
        self.messages = io.StringIO()
        self.enterContext(contextlib.redirect_stdout(self.messages))

    @staticmethod
    def git(*args):
        return subprocess.check_output(["git", *args], text=True, stderr=subprocess.PIPE).strip()

    def staged(self):
        self.branch = pin.branch_for(self.tag, self.src)
        pin.reconcile("prepare", "main")
        return self.git("rev-parse", "HEAD")

    def test_verified_annotation_replay_and_exact_tap_promotion(self):
        candidate = self.staged()
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/main").split()[0], self.src)
        self.assertEqual(self.staged(), candidate, "retry must reuse the identical candidate")
        pin.reconcile("promote", "main", self.src, candidate, self.tag)
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/main").split()[0], candidate)
        self.assertFalse(self.git("ls-remote", "origin", "refs/heads/" + self.branch))
        self.assertEqual(set(self.git("diff", "--name-only", self.src, candidate).splitlines()),
                         {pin.FORMULA, pin.CASK})
        cask = pin.cask_at(candidate)
        self.assertIn('cask "recordbox-app"', cask)
        self.assertIn('version "1.2.3"', cask)
        self.assertIn(f'arm:   "{"b" * 64}"', cask)
        self.assertIn(f'intel: "{"c" * 64}"', cask)
        self.assertIn('  depends_on macos: ">= :big_sur"\n', cask)
        self.assertIn("    strategy :github_latest\n", cask)
        self.assertIn('    "~/Library/Application Support/Recordbox",\n', cask)
        self.assertNotIn("no-quarantine", cask)
        self.assertEqual(pin.formula_at(candidate), pin.with_pin(self.original, self.tag, self.src))
        pin.reconcile("prepare", "main")
        self.assertIn("already pins", self.messages.getvalue())

    def test_bootstrap_adds_only_cask_if_formula_already_pinned(self):
        self.formula.write_text(pin.with_pin(self.original, self.tag, self.src))
        self.git("commit", "-qam", "Formula already pinned")
        base = self.git("rev-parse", "HEAD")
        self.git("push", "origin", "main")
        candidate = self.staged()
        self.assertEqual(self.git("diff", "--name-only", base, candidate), pin.CASK)
        pin.reconcile("promote", "main", base, candidate, self.tag)
        self.assertIn('app "Recordbox.app"', pin.cask_at(candidate))

    def test_minor_rollover_pins_two_verified_archives(self):
        old, new = "v0.10.99", "v0.11.0"
        self.assertGreater(pin.version(new), pin.version(old))
        with self.assertRaises(pin.PinError):
            pin.version("v0.11.00")

        def digests(tag):
            return {name: "sha256:" + ("b" if architecture == "arm64" else "c") * 64
                    for platform, architecture, variant, name in pin.release_archives(tag[1:])
                    if platform == "macos" and not variant}

        previous = pin.render_cask(old, digests(old))
        cask = pin.render_cask(new, digests(new), previous)
        self.assertIn('version "0.11.0"', cask)
        self.assertIn(f'arm:   "{"b" * 64}"', cask)
        self.assertIn(f'intel: "{"c" * 64}"', cask)
        with self.assertRaisesRegex(pin.PinError, "digest for arm64"):
            pin.render_cask(new, {k: v for k, v in digests(new).items() if "arm64" not in k}, previous)
        current_formula = pin.with_pin(self.original.replace("v1.2.0", old), new, self.src)
        self.assertIn('tag:      "v0.11.0"', current_formula)

    def test_the_cask_says_what_the_release_archives_carry(self):
        candidate = self.staged()
        self.assertIn('caveats "Recordbox is ad-hoc signed and not notarized.', self.git("show", f"{candidate}:{pin.CASK}"))
        tag, _, checksums = pin.latest()
        notarized = pin.render_cask(tag, checksums, notarized=True)
        self.assertNotIn("caveats", notarized)
        self.assertNotIn("ad-hoc", notarized)
        # The same version never changes its cask, whatever the archives say.
        with self.assertRaisesRegex(pin.PinError, "contents differ"):
            pin.render_cask(tag, checksums, pin.render_cask(tag, checksums), notarized=True)

    def test_older_release_does_not_bootstrap_a_cask(self):
        self.assertIsNone(pin.render_cask("v0.10.5", {}))
        with patch.object(pin, "FIRST_BINARY_CASK", "v1.2.4"):
            candidate = self.staged()
            self.assertIsNone(pin.cask_at(candidate))
            self.assertEqual(self.git("diff", "--name-only", self.src, candidate), pin.FORMULA)

    def test_missing_architecture_and_changed_same_version_are_refused(self):
        tag, _, checksums = pin.latest()
        cask = pin.render_cask(tag, checksums)
        with self.assertRaisesRegex(pin.PinError, "contents differ"):
            pin.render_cask(tag, checksums, cask.replace("b" * 64, "d" * 64, 1))
        with self.assertRaisesRegex(pin.PinError, "downgrade"):
            pin.render_cask(tag, checksums, cask.replace('version "1.2.3"', 'version "1.2.4"'))
        missing = {name: sha for name, sha in checksums.items() if "-macos-arm64." not in name}
        with self.assertRaisesRegex(pin.PinError, "digest for arm64"):
            pin.render_cask(tag, missing)
        candidate = self.staged()
        self.git("checkout", "--detach", candidate)
        Path(pin.CASK).write_text(cask.replace("b" * 64, "d" * 64, 1))
        self.git("commit", "--amend", "--no-edit", "-aq")
        tampered = self.git("rev-parse", "HEAD")
        with self.assertRaisesRegex(pin.PinError, "tap-only"):
            pin.check_candidate(self.src, tampered, {
                pin.FORMULA: pin.with_pin(self.original, tag, self.src), pin.CASK: cask,
            })

    def test_moved_tag_or_published_commit_or_version_refused(self):
        candidate = self.staged()
        self.git("tag", "-fa", self.tag, "-m", "moved", candidate)
        self.git("push", "--force", "origin", "refs/tags/" + self.tag)
        with self.assertRaisesRegex(pin.PinError, "does not resolve"):
            pin.reconcile("promote", "main", self.src, candidate, self.tag)
        self.release["target_commitish"] = candidate
        with self.assertRaisesRegex(pin.PinError, "one exact source"):
            pin.reconcile("prepare", "main")
        self.release["target_commitish"] = self.src
        for key in ("draft", "prerelease"):
            with patch.dict(self.release, {key: True}):
                with self.assertRaises(pin.PinError):
                    pin.latest()

    def test_independent_change_or_changed_candidate_is_never_promoted(self):
        candidate = self.staged()
        Path("unrelated").write_text("independent\n")
        self.git("add", "unrelated")
        self.git("commit", "-qm", "Other change")
        moved = self.git("rev-parse", "HEAD")
        self.git("push", "origin", "HEAD:refs/heads/" + self.branch)
        with self.assertRaisesRegex(pin.PinError, "was moved"):
            pin.reconcile("promote", "main", self.src, candidate, self.tag)
        with self.assertRaisesRegex(pin.PinError, "tap-only"):
            pin.reconcile("promote", "main", self.src, moved, self.tag)
        with self.assertRaisesRegex(pin.PinError, "left untouched"):
            self.staged()
        self.git("checkout", "main")
        self.git("commit", "--allow-empty", "-qm", "Main moved")
        self.git("push", "origin", "main")
        latest_main = self.git("rev-parse", "HEAD")
        pin.reconcile("promote", "main", self.src, candidate, self.tag)
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/main").split()[0], latest_main)
        self.assertIn("Default branch advanced", self.messages.getvalue())

    def test_later_release_and_tampered_formula_block_earlier_promotion(self):
        candidate = self.staged()
        pin.reconcile("promote", "main", self.src, candidate, "v1.2.2")
        self.assertIn("newer release", self.messages.getvalue())
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/main").split()[0], self.src)
        self.git("checkout", "--detach", self.src)
        self.formula.write_text(pin.with_pin(self.original, self.tag, self.src) + "# unrelated change\n")
        self.git("commit", "-qam", "Other formula change")
        with self.assertRaisesRegex(pin.PinError, "tap-only"):
            pin.check_candidate(self.src, self.git("rev-parse", "HEAD"),
                                {pin.FORMULA: pin.with_pin(self.original, self.tag, self.src)})

    def test_incomplete_or_corrupt_release_is_never_pinned(self):
        with patch.dict(self.release, {"assets": []}):
            with self.assertRaisesRegex(pin.PinError, "missing"):
                pin.reconcile("prepare", "main")
        with patch.dict(self.release["assets"][0], {"digest": "sha256:" + "d" * 64}):
            with self.assertRaisesRegex(pin.PinError, "differs"):
                pin.reconcile("prepare", "main")
        self.manifest += b" "
        with self.assertRaisesRegex(pin.PinError, "checksum manifest digest"):
            pin.reconcile("prepare", "main")

    def test_release_without_its_helper_zips_is_never_pinned(self):
        helper = [a for a in self.release["assets"] if a["name"].startswith("rekordbox-db-helper-")]
        self.assertEqual({a["name"] for a in helper}, {
            f"rekordbox-db-helper-{self.tag[1:]}-{target}.zip"
            for target in ("macos-arm64", "macos-x86_64", "linux-x86_64", "windows-x86_64", "windows-arm64")
        })
        for missing in helper:
            with self.subTest(missing=missing["name"]), patch.dict(
                    self.release, {"assets": [a for a in self.release["assets"] if a is not missing]}):
                with self.assertRaisesRegex(pin.PinError, "missing"):
                    pin.reconcile("prepare", "main")

    def test_release_without_its_installers_is_never_pinned(self):
        setups = [a for a in self.release["assets"] if a["name"].endswith((".dmg", "-setup.exe"))]
        self.assertEqual(len(setups), 3)
        for missing in setups:
            with self.subTest(missing=missing["name"]), patch.dict(
                    self.release, {"assets": [a for a in self.release["assets"] if a is not missing]}):
                with self.assertRaisesRegex(pin.PinError, "missing"):
                    pin.reconcile("prepare", "main")

    def test_promote_cannot_recreate_a_deleted_default_branch(self):
        candidate = self.staged()
        trusted = pin.command

        def race(*args, **kwargs):
            if args[:2] == ("git", "push"):
                self.git("--git-dir", str(self.origin), "update-ref", "-d", "refs/heads/main")
            return trusted(*args, **kwargs)

        with patch.object(pin, "command", side_effect=race):
            with self.assertRaises(pin.PinError):
                pin.reconcile("promote", "main", self.src, candidate, self.tag)
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/main"), "")
        self.assertIn("Review the tested tap update", self.messages.getvalue())

    def test_no_downgrade_or_digest_replacement(self):
        with self.assertRaisesRegex(pin.PinError, "newer"):
            pin.with_pin(self.original, "v1.1.0", self.src)
        with self.assertRaisesRegex(pin.PinError, "another commit"):
            pin.with_pin(self.original, "v1.2.0", self.src)
        with self.assertRaisesRegex(pin.PinError, "one official"):
            pin.with_pin(self.original.replace("fantuz/recordbox", "other/project"), self.tag, self.src)
        with self.assertRaisesRegex(pin.PinError, "one official"):
            pin.with_pin(self.original * 2, self.tag, self.src)


class MacosDistributionTests(unittest.TestCase):
    """#80: the cask follows the signature recorded inside both verified Mac archives."""

    TAG = "v1.2.3"

    def archives(self, work, distributions, tamper=None):
        files, checksums = {}, {}
        for platform, architecture, variant, name in pin.release_archives(self.TAG[1:]):
            if platform != "macos" or variant:
                continue
            path = work / "source" / name
            path.parent.mkdir(exist_ok=True)
            manifest = {"schema": 1, "product": "Recordbox", "distribution": distributions[architecture]}
            with zipfile.ZipFile(path, "w") as archive:
                archive.writestr("Recordbox.app/Contents/Resources/runtime-manifest.json", json.dumps(manifest))
            files[name] = path
            checksums[name] = "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
            if tamper == architecture:
                checksums[name] = "sha256:" + "0" * 64
        return files, checksums

    def notarized(self, distributions, tamper=None):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            files, checksums = self.archives(work, distributions, tamper)
            fetched = []

            def download(tag, name, directory):
                fetched.append((tag, name))
                target = directory / name
                target.write_bytes(files[name].read_bytes())
                return target

            result = pin.macos_notarized(self.TAG, checksums, download=download)
            self.assertEqual(sorted(name for _, name in fetched), sorted(files))
            return result

    def test_both_developer_id_archives_mean_notarized(self):
        signed = pin.build_archive.MACOS_DEVELOPER_ID_DISTRIBUTION
        self.assertTrue(self.notarized({"arm64": signed, "x86_64": signed}))

    def test_both_ad_hoc_archives_keep_the_caveat(self):
        ad_hoc = pin.build_archive.MACOS_AD_HOC_DISTRIBUTION
        self.assertFalse(self.notarized({"arm64": ad_hoc, "x86_64": ad_hoc}))

    def test_mixed_unknown_or_changed_archives_are_refused(self):
        signed, ad_hoc = pin.build_archive.MACOS_DEVELOPER_ID_DISTRIBUTION, pin.build_archive.MACOS_AD_HOC_DISTRIBUTION
        with self.assertRaisesRegex(pin.PinError, "one known signature"):
            self.notarized({"arm64": signed, "x86_64": ad_hoc})
        with self.assertRaisesRegex(pin.PinError, "one known signature"):
            self.notarized({"arm64": {"signature": "something"}, "x86_64": {"signature": "something"}})
        with self.assertRaisesRegex(pin.PinError, "differs from the checksum manifest"):
            self.notarized({"arm64": signed, "x86_64": signed}, tamper="x86_64")


if __name__ == "__main__":
    unittest.main()
