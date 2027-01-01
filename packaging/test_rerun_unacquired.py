"""#308: rerun a workflow run's failed jobs only when hosted runner capacity alone stopped them."""
from __future__ import annotations

import io
import json
import unittest
from contextlib import redirect_stdout

import rerun_unacquired as rerun

NOT_ACQUIRED = {"message": "The job was not acquired by Runner of type hosted even after multiple attempts",
                "annotation_level": "failure"}


def job(job_id, name, conclusion, runner_id=0):
    return {"id": job_id, "name": name, "status": "completed", "conclusion": conclusion, "runner_id": runner_id}


class DecisionTests(unittest.TestCase):
    def annotations(self, table):
        return lambda job_id: table.get(job_id, [])

    def test_unacquired_mac_jobs_and_the_gate_are_rerun(self):
        jobs = [job(1, "Package (macos-arm64)", "cancelled"), job(2, "Package (macos-x86_64)", "cancelled"),
                job(3, "Package (linux-x86_64)", "success", 7), job(4, "Verify release assets", "skipped"),
                job(5, "Build and security checks", "failure", 9)]
        wanted, reason = rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED], 2: [NOT_ACQUIRED]}), attempt=3)
        self.assertTrue(wanted, reason)
        self.assertIn("Package (macos-arm64)", reason)
        self.assertIn("Package (macos-x86_64)", reason)

    def test_a_real_failure_needs_a_person(self):
        jobs = [job(1, "Package (macos-arm64)", "cancelled"), job(2, "Package (windows-x86_64)", "failure", 4),
                job(5, "Build and security checks", "failure", 9)]
        wanted, reason = rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=1)
        self.assertFalse(wanted)
        self.assertIn("Package (windows-x86_64)", reason)

    def test_a_failed_gate_alone_is_not_a_runner_shortage(self):
        wanted, _ = rerun.decide([job(5, "Build and security checks", "failure", 9)], self.annotations({}), attempt=1)
        self.assertFalse(wanted)

    def test_the_draft_gate_allows_retrying_an_unacquired_windows_runner(self):
        jobs = [job(1, "Package (windows-arm64)", "cancelled"),
                job(2, "Build and security checks (draft)", "failure", 9)]
        wanted, reason = rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=1)
        self.assertTrue(wanted, reason)
        self.assertIn("Package (windows-arm64)", reason)

    def test_cancelled_runs_are_not_mistaken_for_a_shortage(self):
        cancelled = {"message": "The operation was canceled.", "annotation_level": "failure"}
        for case, jobs, table in (
                ("cancelled on a runner", [job(1, "Package (macos-arm64)", "cancelled", 12)], {1: [NOT_ACQUIRED]}),
                ("another reason", [job(1, "Package (macos-arm64)", "cancelled")], {1: [cancelled]}),
                ("no annotation", [job(1, "Package (macos-arm64)", "cancelled")], {})):
            with self.subTest(case=case):
                self.assertFalse(rerun.decide(jobs, self.annotations(table), attempt=1)[0])

    def test_a_workflow_without_a_gate_is_rerun_too(self):
        # rekordbox-db-helper (#325): a target job and a matrix, no gate. Run 52805854114's Apple
        # Silicon job got no runner on attempts 1 and 2 while Linux and Windows passed.
        jobs = [job(1, "Choose the targets", "success", 3), job(2, "Test and package (windows-x86_64)", "success", 4),
                job(3, "Test and package (linux-x86_64)", "success", 5), job(4, "Test and package (macos-arm64)", "cancelled")]
        wanted, reason = rerun.decide(jobs, self.annotations({4: [NOT_ACQUIRED]}), attempt=1)
        self.assertTrue(wanted, reason)
        self.assertIn("Test and package (macos-arm64)", reason)
        jobs[2] = job(3, "Test and package (linux-x86_64)", "failure", 5)
        wanted, reason = rerun.decide(jobs, self.annotations({4: [NOT_ACQUIRED]}), attempt=1)
        self.assertFalse(wanted)
        self.assertIn("Test and package (linux-x86_64)", reason)

    def test_the_attempts_are_capped(self):
        jobs = [job(1, "Install and test the formula (macos-26)", "cancelled")]
        self.assertTrue(rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=rerun.CAP - 1)[0])
        wanted, reason = rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=rerun.CAP)
        self.assertFalse(wanted)
        self.assertIn(str(rerun.CAP), reason)


RUN_42 = {"id": 42, "event": "pull_request", "head_sha": "a" * 40, "head_branch": "feature", "workflow_id": 9,
          "pull_requests": [{"number": 320, "head": {"sha": "a" * 40}}]}
WAITING = [job(200, "Package (macos-arm64)", "cancelled"), job(201, "Build and security checks", "failure", 5)]


class HeadTests(unittest.TestCase):
    """#315: a rerun must still build the current head."""

    def run_main(self, run, extra):
        pages = {"/repos/fantuz/recordbox/actions/runs/42": run,
                 "/repos/fantuz/recordbox/actions/runs/42/attempts/3/jobs?per_page=100&page=1": {"total_count": 2, "jobs": WAITING},
                 "/repos/fantuz/recordbox/check-runs/200/annotations?per_page=50": [NOT_ACQUIRED], **extra}
        posted = []
        with redirect_stdout(io.StringIO()) as out:
            code = rerun.main(["--repository", "fantuz/recordbox", "--run-id", "42", "--attempt", "3"],
                              get=pages.__getitem__, post=posted.append)
        return code, posted, out.getvalue()

    def test_a_pull_request_run_is_rerun_only_at_the_current_head(self):
        code, posted, out = self.run_main(RUN_42, {"/repos/fantuz/recordbox/pulls/320": {"head": {"sha": "a" * 40}}})
        self.assertEqual((code, posted), (0, ["/repos/fantuz/recordbox/actions/runs/42/rerun-failed-jobs"]))
        code, posted, out = self.run_main(RUN_42, {"/repos/fantuz/recordbox/pulls/320": {"head": {"sha": "b" * 40}}})
        self.assertEqual((code, posted), (0, []))
        self.assertIn(f"pull request #320 is now at {'b' * 40}", out)

    def test_a_branch_run_is_rerun_only_while_it_is_the_newest(self):
        push = {"id": 42, "event": "push", "head_sha": "a" * 40, "head_branch": "main", "workflow_id": 9,
                "pull_requests": []}
        latest = "/repos/fantuz/recordbox/actions/workflows/9/runs?branch=main&event=push&per_page=1"
        for label, newest, expected in (
                ("itself", {"id": 42, "head_sha": "a" * 40}, 1),
                ("a rerun-free newer run of the same commit", {"id": 43, "head_sha": "a" * 40}, 1),
                ("a newer commit", {"id": 44, "head_sha": "c" * 40}, 0)):
            with self.subTest(newest=label):
                code, posted, out = self.run_main(push, {latest: {"workflow_runs": [newest]}})
                self.assertEqual((code, len(posted)), (0, expected), out)
        # A Homebrew pin (workflow_run) or a tag build is compared the same way, on its own branch and event.
        pin = dict(push, event="workflow_run")
        code, posted, _ = self.run_main(pin, {latest.replace("event=push", "event=workflow_run"):
                                              {"workflow_runs": [{"id": 50, "head_sha": "d" * 40}]}})
        self.assertEqual((code, posted), (0, []))

    def test_a_path_filtered_workflow_compares_its_own_newest_run(self):
        # rekordbox-db-helper runs only for changes to its paths (#325). A later main commit that does
        # not touch them starts no run of it, so the newest run is still this one and the rerun builds
        # the helper's current source. A later commit that touches them starts a newer run.
        push = {"id": 42, "event": "push", "head_sha": "a" * 40, "head_branch": "main", "workflow_id": 11,
                "pull_requests": []}
        latest = "/repos/fantuz/recordbox/actions/workflows/11/runs?branch=main&event=push&per_page=1"
        code, posted, out = self.run_main(push, {latest: {"workflow_runs": [{"id": 42, "head_sha": "a" * 40}]}})
        self.assertEqual((code, len(posted)), (0, 1), out)
        code, posted, out = self.run_main(push, {latest: {"workflow_runs": [{"id": 45, "head_sha": "e" * 40}]}})
        self.assertEqual((code, posted), (0, []))
        self.assertIn(f"main has a newer push run at {'e' * 40}", out)
        # A pull request run whose pull request list GitHub has emptied (after a merge) is compared the
        # same way, on its branch and event.
        emptied = dict(RUN_42, workflow_id=11, pull_requests=[])
        latest = "/repos/fantuz/recordbox/actions/workflows/11/runs?branch=feature&event=pull_request&per_page=1"
        code, posted, out = self.run_main(emptied, {latest: {"workflow_runs": [{"id": 46, "head_sha": "f" * 40}]}})
        self.assertEqual((code, posted), (0, []))
        self.assertIn(f"feature has a newer pull_request run at {'f' * 40}", out)

    def test_an_unreadable_head_never_reruns(self):
        code, posted, _ = self.run_main(dict(RUN_42, head_sha=""), {})
        self.assertEqual((code, posted), (1, []))


class MainTests(unittest.TestCase):
    def test_reads_every_page_and_reruns_only_the_failed_jobs(self):
        first = [job(i, f"Check {i}", "success", 3) for i in range(100)]
        second = [job(200, "Package (macos-arm64)", "cancelled"), job(201, "Build and security checks", "failure", 5)]
        pages = {"/repos/fantuz/recordbox/actions/runs/42": RUN_42,
                 "/repos/fantuz/recordbox/pulls/320": {"head": {"sha": "a" * 40}},
                 "/repos/fantuz/recordbox/actions/runs/42/attempts/2/jobs?per_page=100&page=1": {"total_count": 102, "jobs": first},
                 "/repos/fantuz/recordbox/actions/runs/42/attempts/2/jobs?per_page=100&page=2": {"total_count": 102, "jobs": second},
                 "/repos/fantuz/recordbox/check-runs/200/annotations?per_page=50": [NOT_ACQUIRED],
                 "/repos/fantuz/recordbox/check-runs/201/annotations?per_page=50": []}
        read, posted = [], []

        def get(path):
            read.append(path)
            return pages[path]

        with redirect_stdout(io.StringIO()) as out:
            code = rerun.main(["--repository", "fantuz/recordbox", "--run-id", "42", "--attempt", "2"],
                              get=get, post=posted.append)
        self.assertEqual(code, 0)
        self.assertEqual(posted, ["/repos/fantuz/recordbox/actions/runs/42/rerun-failed-jobs"])
        # Annotations only for the failed jobs that do work: not for the hundred that passed, nor the gate.
        self.assertEqual([p for p in read if "annotations" in p],
                         ["/repos/fantuz/recordbox/check-runs/200/annotations?per_page=50"])
        self.assertIn("Rerunning", out.getvalue())

    def test_leaves_a_run_alone_when_a_person_is_needed(self):
        pages = {"/repos/fantuz/recordbox/actions/runs/7/attempts/1/jobs?per_page=100&page=1":
                 {"total_count": 1, "jobs": [job(1, "Package (linux-x86_64)", "failure", 3)]},
                 "/repos/fantuz/recordbox/check-runs/1/annotations?per_page=50": []}
        posted = []
        with redirect_stdout(io.StringIO()):
            code = rerun.main(["--repository", "fantuz/recordbox", "--run-id", "7", "--attempt", "1"],
                              get=pages.__getitem__, post=posted.append)
        self.assertEqual((code, posted), (0, []))

    def test_rejects_malformed_arguments(self):
        for argv in (["--repository", "fantuz", "--run-id", "1", "--attempt", "1"],
                     ["--repository", "fantuz/recordbox", "--run-id", "0", "--attempt", "1"],
                     ["--repository", "fantuz/recordbox", "--run-id", "1", "--attempt", "x"]):
            with self.subTest(argv=argv), redirect_stdout(io.StringIO()), self.assertRaises(SystemExit):
                rerun.main(argv, get=lambda path: {}, post=lambda path: None)


if __name__ == "__main__":
    unittest.main()
