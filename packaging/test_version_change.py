"""A pull request that changes VERSION is a release candidate: it smoke-tests the Intel package on macOS Tahoe (#80)."""

from pathlib import Path
import subprocess
import tempfile
import unittest

import version_change


ROOT = Path(__file__).resolve().parents[1]


def git(work, *args):
    return subprocess.run(["git", "-C", str(work), *args], check=True, capture_output=True, text=True).stdout


class VersionChangeTests(unittest.TestCase):
    def repository(self, base_version, head_version):
        work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        git(work, "init", "-q", "-b", "main")
        git(work, "config", "user.email", "test@example.invalid")
        git(work, "config", "user.name", "Test")
        (work / "VERSION").write_text(base_version + "\n")
        git(work, "add", "VERSION")
        git(work, "commit", "-qm", "base")
        git(work, "update-ref", "refs/remotes/origin/main", "HEAD")
        git(work, "switch", "-qc", "candidate")
        (work / "VERSION").write_text(head_version + "\n")
        git(work, "commit", "-qam", "head", "--allow-empty")
        return work

    def test_a_pull_request_that_changes_version_is_a_candidate(self):
        work = self.repository("0.11.4", "0.11.5")
        self.assertTrue(version_change.version_changed("pull_request", "main", work))

    def test_a_pull_request_with_the_same_version_is_not(self):
        work = self.repository("0.11.4", "0.11.4")
        self.assertFalse(version_change.version_changed("pull_request", "main", work))

    def test_pushes_tags_and_manual_runs_are_never_candidates(self):
        # A failing or queued Tahoe runner must never hold the main build that publishes.
        work = self.repository("0.11.4", "0.11.5")
        for event in ("push", "workflow_dispatch", "schedule", ""):
            self.assertFalse(version_change.version_changed(event, "main", work), event)

    def test_an_unreadable_base_is_treated_as_a_candidate(self):
        # Fail towards running the extra check, never towards skipping it.
        work = self.repository("0.11.4", "0.11.4")
        self.assertTrue(version_change.version_changed("pull_request", "no-such-branch", work))

    def test_the_output_line_is_what_github_actions_reads(self):
        self.assertEqual(version_change.output_line(True), "version_changed=true")
        self.assertEqual(version_change.output_line(False), "version_changed=false")


class WorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = (ROOT / ".github/workflows/build.yml").read_text()
        cls.version = cls.workflow.split("\n  version:\n", 1)[1].split("\n  tests:\n", 1)[0]
        cls.tahoe = cls.workflow.split("\n  macos_intel_tahoe:\n", 1)[1].split("\n  windows_targets:\n", 1)[0]

    def test_the_version_job_publishes_the_result(self):
        self.assertIn("version_changed: ${{ steps.candidate.outputs.version_changed }}", self.version)
        self.assertIn("id: candidate", self.version)
        self.assertIn("python packaging/version_change.py", self.version)

    def test_the_tahoe_check_runs_for_release_candidates_and_on_request(self):
        # After signing (#80), so the check starts the archive a release would ship.
        self.assertIn("needs: [version, packages, macos_sign]", self.tahoe)
        self.assertIn("needs.version.outputs.version_changed == 'true'", self.tahoe)
        self.assertIn("inputs.macos_intel_tahoe", self.tahoe)


if __name__ == "__main__":
    unittest.main()
