"""Runner fallback, rerun concurrency and the stale-rerun guard in the GitHub workflows.

The hosted runners read these files, so the tests check the text that GitHub evaluates and run the
guard's shell script with a stand-in `gh`.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
STALE_STEP = "Stop a rerun of a pull request head that has moved on"


def job(workflow: str, name: str) -> str:
    return re.split(r"(?m)^  [a-z_]+:\n", workflow.split(f"\n  {name}:\n", 1)[1], maxsplit=1)[0]


def step(body: str, name: str) -> str:
    return body.split(f"      - name: {name}\n", 1)[1].split("\n      - ", 1)[0]


def evaluate_fallback(expression: str, attempt: str, matrix: dict, revision: str = "") -> str:
    """Evaluate `github.run_attempt != '1' [&& !inputs.revision] && matrix.A || matrix.B` as GitHub does.

    Only this shape is accepted, so a rewrite of the expression has to update the test too.
    """
    match = re.fullmatch(r"github\.run_attempt != '1'( && !inputs\.revision)? && matrix\.(\w+) \|\| matrix\.(\w+)",
                         expression)
    if not match:
        raise AssertionError(f"Unexpected runner expression: {expression}")
    guard, retry, original = match.groups()
    # run_attempt is a string in expressions: '1', '2', ... and never the number 1.
    left = attempt != "1" and (not guard or not revision) and matrix.get(retry)
    return left or matrix[original]


class RunnerFallbackTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")
        cls.homebrew = (WORKFLOWS / "homebrew.yml").read_text(encoding="utf-8")

    def test_no_workflow_limits_the_fallback_to_attempt_two(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            with self.subTest(workflow=path.name):
                self.assertNotRegex(path.read_text(encoding="utf-8"), r"run_attempt\s*==\s*'2'")

    def test_every_rerun_moves_apple_silicon_packages_to_the_fallback_queue(self):
        packages = job(self.build, "packages")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", packages).group(1)
        cache = re.search(r"shared-key: package-\$\{\{ (.+?) \}\}-\$\{\{ matrix\.arch \}\}", packages).group(1)
        # The Rust cache follows the image the job actually runs on.
        self.assertEqual(cache, runs_on)
        self.assertIn("{os: macos-26, retry_os: macos-15, platform: macos, arch: arm64", packages)
        arm = {"os": "macos-26", "retry_os": "macos-15"}
        windows = {"os": "windows-2022"}
        self.assertEqual(evaluate_fallback(runs_on, "1", arm), "macos-26")
        for attempt in ("2", "3", "4", "5", "12"):
            with self.subTest(attempt=attempt):
                self.assertEqual(evaluate_fallback(runs_on, attempt, arm), "macos-15")
                self.assertEqual(evaluate_fallback(runs_on, attempt, windows), "windows-2022")

    def test_homebrew_reruns_fall_back_but_tap_promotion_keeps_its_runners(self):
        install = job(self.homebrew, "install")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", install).group(1)
        title = re.search(r"(?m)^    name: Install and test the formula \(\$\{\{ (.+) \}\}\)$", install).group(1)
        self.assertEqual(title, runs_on)
        arm = {"runner": "macos-26", "retry_runner": "macos-15"}
        self.assertEqual(evaluate_fallback(runs_on, "1", arm), "macos-26")
        for attempt in ("2", "3", "5"):
            with self.subTest(attempt=attempt):
                self.assertEqual(evaluate_fallback(runs_on, attempt, arm), "macos-15")
                self.assertEqual(evaluate_fallback(runs_on, attempt, arm, revision="a" * 40), "macos-26")


class RerunConcurrencyTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")
        cls.version = job(cls.build, "version")

    def test_only_first_attempts_cancel_older_runs_and_tags_never_do(self):
        block = self.build.split("\nconcurrency:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("group: build-${{ github.workflow }}-${{ github.ref }}", block)
        self.assertIn("cancel-in-progress: ${{ !startsWith(github.ref, 'refs/tags/') && github.run_attempt == '1' }}", block)
        # Publication keeps its own queue that never cancels.
        publish = job(self.build, "publish")
        self.assertIn("group: recordbox-release-publication-${{ github.repository }}", publish)
        self.assertIn("cancel-in-progress: false", publish)

    def test_the_guard_runs_first_and_only_for_pull_request_reruns(self):
        first = self.version.split("    steps:\n", 1)[1].splitlines()[0]
        self.assertEqual(first, f"      - name: {STALE_STEP}")
        body = step(self.version, STALE_STEP)
        self.assertIn("if: github.event_name == 'pull_request' && github.run_attempt != '1'", body)
        self.assertIn("RUN_HEAD: ${{ github.event.pull_request.head.sha }}", body)
        self.assertIn("PR_NUMBER: ${{ github.event.pull_request.number }}", body)
        self.assertIn("      pull-requests: read\n", self.version)
        self.assertNotIn("write", self.version.split("    outputs:\n", 1)[0])

    def test_every_other_job_waits_for_the_version_job(self):
        jobs = re.findall(r"(?m)^  ([a-z_]+):\n", self.build.split("\njobs:\n", 1)[1])
        needs = {}
        for name in jobs:
            match = re.search(r"(?m)^    needs: (\[[^\]]*\]|[a-z_]+)$", job(self.build, name))
            needs[name] = set(re.findall(r"[a-z_]+", match.group(1))) if match else set()
        self.assertEqual(needs["version"], set())

        def reaches_version(name, seen=()):
            return "version" in needs[name] or any(reaches_version(n, seen + (name,)) for n in needs[name] if n not in seen)

        for name in jobs:
            if name != "version":
                with self.subTest(job=name):
                    self.assertTrue(reaches_version(name))

    def run_guard(self, gh_script: str):
        body = step(self.version, STALE_STEP)
        script = textwrap.dedent(body.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as work:
            fake = Path(work) / "gh"
            fake.write_text("#!/bin/sh\n" + gh_script)
            fake.chmod(0o755)
            environment = {**os.environ, "PATH": f"{work}{os.pathsep}{os.environ['PATH']}", "GH_TOKEN": "token",
                           "GITHUB_REPOSITORY": "owner/recordbox", "GITHUB_RUN_ATTEMPT": "3",
                           "PR_NUMBER": "299", "RUN_HEAD": "a" * 40}
            return subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True)

    def test_a_rerun_of_the_current_head_goes_ahead(self):
        result = self.run_guard(f'test "$1 $2" = "api repos/owner/recordbox/pulls/299" && echo {"a" * 40}\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Rerunning the current head", result.stdout)

    def test_a_rerun_of_an_older_head_stops(self):
        result = self.run_guard(f"echo {'b' * 40}\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"pull request #299 is now at {'b' * 40}", result.stdout)

    def test_an_unanswered_api_request_lets_the_rerun_continue(self):
        result = self.run_guard("echo 'HTTP 502' >&2\nexit 1\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("::warning::", result.stdout)


if __name__ == "__main__":
    unittest.main()
