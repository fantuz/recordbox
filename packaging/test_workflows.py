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
    """Evaluate the GitHub runner expression on the attempt's final digit.

    Only this shape is accepted, so a rewrite of the expression has to update the test too.
    """
    suffix_check = r"endsWith\(github\.run_attempt, '[0-9]'\)"
    match = re.fullmatch(
        rf"\(({suffix_check}(?: \|\| {suffix_check})+)\)( && !inputs\.revision)?"
        r" && matrix\.(\w+) \|\| matrix\.(\w+)", expression)
    if not match:
        raise AssertionError(f"Unexpected runner expression: {expression}")
    checks, guard, retry, original = match.groups()
    suffixes = re.findall(r"'([0-9])'", checks)
    left = attempt.endswith(tuple(suffixes)) and (not guard or not revision) and matrix.get(retry)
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

    def test_apple_silicon_packages_alternate_queues_on_every_attempt(self):
        packages = job(self.build, "packages")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", packages).group(1)
        cache = re.search(r"shared-key: package-\$\{\{ (.+?) \}\}-\$\{\{ matrix\.arch \}\}", packages).group(1)
        # The Rust cache follows the image the job actually runs on.
        self.assertEqual(cache, runs_on)
        self.assertIn("{os: macos-26, retry_os: macos-15, platform: macos, arch: arm64", packages)
        arm = {"os": "macos-26", "retry_os": "macos-15"}
        windows = {"os": "windows-2022"}
        for attempt in range(1, 32):
            with self.subTest(attempt=attempt):
                self.assertEqual(evaluate_fallback(runs_on, str(attempt), arm),
                                 "macos-15" if attempt % 2 == 0 else "macos-26")
                self.assertEqual(evaluate_fallback(runs_on, str(attempt), windows), "windows-2022")

    def test_homebrew_alternates_queues_and_tap_promotion_keeps_its_runners(self):
        install = job(self.homebrew, "install")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", install).group(1)
        title = re.search(r"(?m)^    name: Install and test the formula \(\$\{\{ (.+) \}\}\)$", install).group(1)
        self.assertEqual(title, runs_on)
        arm = {"runner": "macos-26", "retry_runner": "macos-15"}
        intel = {"runner": "macos-26-intel", "retry_runner": "macos-15-intel"}
        for attempt in range(1, 32):
            with self.subTest(attempt=attempt):
                os_version = "macos-15" if attempt % 2 == 0 else "macos-26"
                self.assertEqual(evaluate_fallback(runs_on, str(attempt), arm), os_version)
                self.assertEqual(evaluate_fallback(runs_on, str(attempt), intel), f"{os_version}-intel")
                self.assertEqual(evaluate_fallback(runs_on, str(attempt), arm, revision="a" * 40),
                                 "macos-26")


class AudioFixtureWorkflowTests(unittest.TestCase):
    def test_package_jobs_exercise_lan_mix_and_generated_audio(self):
        packages = job((WORKFLOWS / "build.yml").read_text(encoding="utf-8"), "packages")
        self.assertIn(" lan_mix ", packages)
        self.assertIn("python packaging/run_music_fx.py --generated", packages)
        self.assertNotIn("librosa/data", packages)

    def test_phase_comparison_uses_the_generated_programs(self):
        phase = job((WORKFLOWS / "compare-grids.yml").read_text(encoding="utf-8"), "full-model-phase")
        self.assertIn("python packaging/phase_acceptance.py baseline harness phase-acceptance.json", phase)
        self.assertNotIn("--radio", phase)


class RerunConcurrencyTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")
        cls.version = job(cls.build, "version")

    def test_reruns_queue_apart_from_first_attempts_and_tags_never_cancel(self):
        block = self.build.split("\nconcurrency:\n", 1)[1].split("\n\n", 1)[0]
        # A first attempt shares the ref's group, so a new push cancels the older run. A rerun gets a
        # group of its own (per head SHA), so rerunning an obsolete run cannot cancel the current one.
        self.assertIn("group: build-${{ github.workflow }}-${{ github.ref }}${{ github.run_attempt != '1' && "
                      "format('-rerun-{0}', github.event.pull_request.head.sha || github.sha) || '' }}", block)
        # cancel-in-progress stays true for reruns: with false, GitHub cancelled the rerun of #299's
        # macOS arm64 package itself ("a higher priority waiting request ... exists", 27 Dec).
        self.assertIn("cancel-in-progress: ${{ !startsWith(github.ref, 'refs/tags/') }}", block)
        self.assertNotIn("run_attempt == '1'", block)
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


class DeveloperIdWorkflowTests(unittest.TestCase):
    """#80: Developer ID signing only with all seven Apple secrets, otherwise today's ad-hoc seal."""

    SECRETS = ("APPLE_CERTIFICATE_P12", "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGN_ID", "APPLE_TEAM_ID",
               "APPLE_API_ISSUER", "APPLE_API_KEY_ID", "APPLE_API_KEY_P8")

    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")
        cls.packages = job(cls.build, "packages")
        cls.choose = step(cls.packages, "Choose the macOS signature")

    def run_choice(self, wanted: str, secrets: str):
        """`secrets` marks each of SECRETS present (1) or missing (0), in order."""
        script = textwrap.dedent(self.choose.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as work:
            output = Path(work) / "output"
            output.touch()
            presence = {f"HAS_{name}": "true" if flag == "1" else "false" for name, flag in zip(self.SECRETS, secrets)}
            environment = {**os.environ, "WANTED": wanted, "GITHUB_OUTPUT": str(output), **presence}
            result = subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            return output.read_text(), result.stdout

    def test_only_pushes_or_an_explicit_request_with_every_secret_sign(self):
        # Pushes sign only after the owner has also set the opt-in variable, so adding the secrets
        # alone cannot switch every main build to a signing path that has not been tried yet.
        self.assertIn("WANTED: ${{ (github.event_name == 'push' && vars.RECORDBOX_MACOS_DEVELOPER_ID == 'true') || "
                      "(github.event_name == 'workflow_dispatch' && inputs.macos_developer_id) }}",
                      self.choose)
        for name in self.SECRETS:
            self.assertIn(f"HAS_{name}: ${{{{ secrets.{name} != '' }}}}", self.choose)
        self.assertEqual(self.run_choice("true", "1111111")[0], "signature=developer-id\n")
        for wanted, secrets in (("false", "1111111"), ("true", "0000000"), ("false", "0000000")):
            with self.subTest(wanted=wanted, secrets=secrets):
                self.assertEqual(self.run_choice(wanted, secrets)[0], "signature=ad-hoc\n")
        output, log = self.run_choice("true", "1111101")
        self.assertEqual(output, "signature=ad-hoc\n")
        self.assertIn("::warning::Apple signing secrets missing: APPLE_API_KEY_ID.", log)

    def test_secrets_reach_only_the_keychain_step(self):
        keychain = step(self.packages, "Import the Developer ID identity into a temporary keychain")
        self.assertIn("if: steps.macos-signature.outputs.signature == 'developer-id'", keychain)
        self.assertIn("run: bash packaging/macos_keychain.sh setup", keychain)
        for name in self.SECRETS:
            self.assertIn(f"{name}: ${{{{ secrets.{name} }}}}", keychain)
            # Elsewhere a secret is only tested for presence, never handed to a command.
            self.assertEqual(self.build.count(f"${{{{ secrets.{name} }}}}"), 1, name)

    def test_signed_steps_are_gated_and_ad_hoc_stays_the_default(self):
        notarize = step(self.packages, "Notarize the macOS app and staple its ticket")
        self.assertIn("if: steps.macos-signature.outputs.signature == 'developer-id'", notarize)
        self.assertIn("python packaging/macos_signing.py notarize dist", notarize)
        cleanup = step(self.packages, "Delete the temporary Developer ID keychain")
        self.assertIn("if: always() && steps.macos-signature.outputs.signature == 'developer-id'", cleanup)
        seal = step(self.packages, "Create and seal the macOS app bundle")
        self.assertIn("seal=(--macos-ad-hoc-sign)", seal)
        self.assertIn('if [ "$MACOS_SIGNATURE" = developer-id ]; then', seal)
        helper = step(self.packages, "Build rekordbox-db-helper and its standalone ZIP")
        self.assertIn('python packaging/macos_signing.py sign "$bin"', helper)
        self.assertIn("args+=(--macos-ad-hoc-sign)", helper)
        names = [line.strip()[len("- name: "):] for line in self.packages.splitlines() if line.startswith("      - name: ")]
        order = [names.index(n) for n in ("Choose the macOS signature", "Import the Developer ID identity into a temporary keychain",
                                           "Build rekordbox-db-helper and its standalone ZIP", "Create and seal the macOS app bundle",
                                           "Notarize the macOS app and staple its ticket", "Smoke-test the extracted macOS archive",
                                           "Preserve smoke evidence", "Delete the temporary Developer ID keychain")]
        self.assertEqual(order, sorted(order))
        release = job(self.build, "release_assets")
        self.assertIn("--require-macos-signature", release)
        self.assertNotIn("--require-macos-ad-hoc-signature", self.build)

    def test_pull_requests_cannot_request_signing(self):
        self.assertIn("      macos_developer_id:\n        description:", self.build.split("\npermissions:", 1)[0])
        self.assertNotIn("pull_request", self.choose.split("WANTED:", 1)[1].split("\n", 1)[0])


if __name__ == "__main__":
    unittest.main()
