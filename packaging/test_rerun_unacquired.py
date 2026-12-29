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

    def test_cancelled_runs_are_not_mistaken_for_a_shortage(self):
        cancelled = {"message": "The operation was canceled.", "annotation_level": "failure"}
        for case, jobs, table in (
                ("cancelled on a runner", [job(1, "Package (macos-arm64)", "cancelled", 12)], {1: [NOT_ACQUIRED]}),
                ("another reason", [job(1, "Package (macos-arm64)", "cancelled")], {1: [cancelled]}),
                ("no annotation", [job(1, "Package (macos-arm64)", "cancelled")], {})):
            with self.subTest(case=case):
                self.assertFalse(rerun.decide(jobs, self.annotations(table), attempt=1)[0])

    def test_the_attempts_are_capped(self):
        jobs = [job(1, "Install and test the formula (macos-26)", "cancelled")]
        self.assertTrue(rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=rerun.CAP - 1)[0])
        wanted, reason = rerun.decide(jobs, self.annotations({1: [NOT_ACQUIRED]}), attempt=rerun.CAP)
        self.assertFalse(wanted)
        self.assertIn(str(rerun.CAP), reason)


class MainTests(unittest.TestCase):
    def test_reads_every_page_and_reruns_only_the_failed_jobs(self):
        first = [job(i, f"Check {i}", "success", 3) for i in range(100)]
        second = [job(200, "Package (macos-arm64)", "cancelled"), job(201, "Build and security checks", "failure", 5)]
        pages = {"/repos/fantuz/recordbox/actions/runs/42/attempts/2/jobs?per_page=100&page=1": {"total_count": 102, "jobs": first},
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
