"""Runner fallback in the GitHub workflows.

The hosted runners read these files, so the tests check the text that GitHub evaluates.
"""
from __future__ import annotations

from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"


def job(workflow: str, name: str) -> str:
    return re.split(r"(?m)^  [a-z_]+:\n", workflow.split(f"\n  {name}:\n", 1)[1], maxsplit=1)[0]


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

if __name__ == "__main__":
    unittest.main()
