"""Runner fallback, rerun concurrency and the stale-rerun guard in the GitHub workflows.

The hosted runners read these files, so the tests check the text that GitHub evaluates and run the
guard's shell script with a stand-in `gh`.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest

import ci_targets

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

    def test_mac_packages_and_signing_alternate_queues_on_every_attempt(self):
        packages = job(self.build, "packages")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", packages).group(1)
        cache = re.search(r"shared-key: package-\$\{\{ (.+?) \}\}-\$\{\{ matrix\.arch \}\}", packages).group(1)
        # The Rust cache follows the image the job actually runs on.
        self.assertEqual(cache, runs_on)
        self.assertIn("include: ${{ fromJSON(needs.version.outputs.package_targets) }}", packages)
        self.assertIn({"os": "macos-26", "retry_os": "macos-15", "platform": "macos", "arch": "arm64",
                       "binary": "recordbox"}, ci_targets.PACKAGES)
        # #308: the Intel package has a second image too.
        self.assertIn({"os": "macos-15-intel", "retry_os": "macos-26-intel", "platform": "macos", "arch": "x86_64",
                       "binary": "recordbox"}, ci_targets.PACKAGES)
        sign = job(self.build, "macos_sign")
        sign_runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", sign).group(1)
        self.assertIn("{os: macos-26, retry_os: macos-15, arch: arm64}", sign)
        self.assertIn("{os: macos-15-intel, retry_os: macos-26-intel, arch: x86_64}", sign)
        arm = {"os": "macos-26", "retry_os": "macos-15"}
        intel = {"os": "macos-15-intel", "retry_os": "macos-26-intel"}
        windows = {"os": "windows-2022"}
        for attempt in range(1, 32):
            with self.subTest(attempt=attempt):
                even = attempt % 2 == 0
                for expression in (runs_on, sign_runs_on):
                    self.assertEqual(evaluate_fallback(expression, str(attempt), arm), "macos-15" if even else "macos-26")
                    self.assertEqual(evaluate_fallback(expression, str(attempt), intel),
                                     "macos-26-intel" if even else "macos-15-intel")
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
        # The event's draft flag: a rerun keeps its first attempt's event (#316).
        self.assertIn("RUN_DRAFT: ${{ github.event.pull_request.draft }}", body)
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

    def run_guard(self, gh_script: str, run_draft: str = "false"):
        body = step(self.version, STALE_STEP)
        script = textwrap.dedent(body.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as work:
            fake = Path(work) / "gh"
            fake.write_text("#!/bin/sh\n" + gh_script)
            fake.chmod(0o755)
            environment = {**os.environ, "PATH": f"{work}{os.pathsep}{os.environ['PATH']}", "GH_TOKEN": "token",
                           "GITHUB_REPOSITORY": "owner/recordbox", "GITHUB_RUN_ATTEMPT": "3",
                           "PR_NUMBER": "299", "RUN_HEAD": "a" * 40, "RUN_DRAFT": run_draft}
            return subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True)

    def test_a_rerun_of_the_current_head_goes_ahead(self):
        result = self.run_guard(f'test "$1 $2" = "api repos/owner/recordbox/pulls/299" && echo "{"a" * 40} false"\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Rerunning the current head", result.stdout)
        self.assertNotIn("::warning::", result.stdout)

    def test_a_rerun_of_an_older_head_stops(self):
        result = self.run_guard(f"echo '{'b' * 40} false'\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"pull request #299 is now at {'b' * 40}", result.stdout)
        self.assertNotIn(" false", result.stdout)

    def test_a_rerun_of_a_draft_run_points_to_the_ready_run(self):
        # #316: a rerun keeps the event of its first attempt, so a run from the draft period repeats the
        # draft subset after the pull request is marked ready. It goes ahead, with a warning.
        answers = {"a ready pull request": ("false", True), "a pull request still in draft": ("true", False)}
        for label, (draft_now, warned) in answers.items():
            with self.subTest(label):
                result = self.run_guard(
                    'case "$*" in *.draft*) ;; *) echo "no draft field asked" >&2; exit 1;; esac\n'
                    f'echo "{"a" * 40} {draft_now}"\n', run_draft="true")
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertIn("Rerunning the current head", result.stdout)
                self.assertEqual("::warning::" in result.stdout, warned, result.stdout)
                if warned:
                    self.assertIn("repeats the draft subset", result.stdout)
                    self.assertIn("ready", result.stdout)

    def test_an_unanswered_api_request_lets_the_rerun_continue(self):
        result = self.run_guard("echo 'HTTP 502' >&2\nexit 1\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("::warning::", result.stdout)


class DeveloperIdWorkflowTests(unittest.TestCase):
    """#80: the package jobs seal ad-hoc; one protected job signs, notarizes and replaces the Mac artifacts."""

    SECRETS = ("APPLE_CERTIFICATE_P12", "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGN_ID", "APPLE_TEAM_ID",
               "APPLE_API_ISSUER", "APPLE_API_KEY_ID", "APPLE_API_KEY_P8")
    SIGN_STEPS = ("Download the tested Mac build", "Check and unpack it before any secret is read",
                  "Import the Developer ID into a temporary keychain", "Sign rekordbox-db-helper and build its standalone ZIP",
                  "Seal the macOS app bundle with the Developer ID", "Notarize the macOS app and staple its ticket",
                  "Start the notarized app and build its disk image", "Delete the temporary Developer ID keychain",
                  "Add the helper ZIP and disk image to the release files", "Replace the target's archives with the signed ones",
                  "Replace the target's smoke evidence")

    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")
        cls.version = job(cls.build, "version")
        cls.packages = job(cls.build, "packages")
        cls.sign = job(cls.build, "macos_sign")
        cls.choose = step(cls.version, "Should the Mac packages get a Developer ID?")

    @staticmethod
    def step_names(body: str) -> list[str]:
        return [line.strip()[len("- name: "):] for line in body.splitlines() if line.startswith("      - name: ")]

    def test_only_main_tags_or_an_explicit_request_sign(self):
        # Pushes sign only once the owner has also set the opt-in variable after a passing manual
        # run, so adding the secrets alone cannot switch every main build to an untried path.
        self.assertIn("WANTED: ${{ (github.event_name == 'push' && (github.ref == 'refs/heads/main' || "
                      "startsWith(github.ref, 'refs/tags/v')) && vars.RECORDBOX_MACOS_DEVELOPER_ID == 'true') || "
                      "(github.event_name == 'workflow_dispatch' && inputs.macos_developer_id) }}", self.choose)
        self.assertIn("macos_developer_id: ${{ steps.signing.outputs.wanted }}", self.version)
        self.assertIn("if: needs.version.outputs.macos_developer_id == 'true'", self.sign)
        self.assertIn("environment: apple-signing", self.sign)

    def test_pull_requests_cannot_request_signing(self):
        self.assertIn("      macos_developer_id:\n        description:", self.build.split("\npermissions:", 1)[0])
        self.assertNotIn("pull_request", self.choose.split("WANTED:", 1)[1].split("\n", 1)[0])

    def test_secrets_reach_only_the_signing_job_keychain_step(self):
        keychain = step(self.sign, "Import the Developer ID into a temporary keychain")
        self.assertIn("run: bash packaging/macos_keychain.sh setup", keychain)
        for name in self.SECRETS:
            with self.subTest(secret=name):
                self.assertIn(f"{name}: ${{{{ secrets.{name} }}}}", keychain)
                self.assertEqual(self.build.count(f"secrets.{name}"), 1)
        self.assertNotIn("secrets.APPLE", self.packages)

    def test_package_jobs_seal_ad_hoc_and_check_the_hardened_runtime(self):
        for signed in ("--macos-developer-id", "macos_signing.py sign", "macos_signing.py notarize", "--notarize",
                       "macos_keychain.sh"):
            with self.subTest(signed=signed):
                self.assertNotIn(signed, self.packages)
        self.assertIn("--macos-ad-hoc-sign --macos-minimum", step(self.packages, "Create and seal the macOS app bundle"))
        self.assertIn("args+=(--macos-ad-hoc-sign)", step(self.packages, "Build rekordbox-db-helper and its standalone ZIP"))
        keep = step(self.packages, "Keep the tested Mac build for the signing job")
        self.assertIn("if: runner.os == 'macOS' && needs.version.outputs.macos_developer_id == 'true'", keep)
        self.assertIn('--binary "$RECORDBOX_STANDARD_APP"', keep)
        upload = step(self.packages, "Upload the Mac signing input")
        self.assertIn("name: macos-signing-input-${{ matrix.arch }}-${{ github.sha }}", upload)
        hardened = step(self.packages, "Start the app once more with the hardened runtime")
        self.assertIn("if: runner.os == 'macOS'\n", hardened)
        self.assertIn("--macos-ad-hoc-sign --macos-hardened-runtime", hardened)
        self.assertIn('--output "$check/dist"', hardened)
        self.assertNotRegex(hardened.split("run: |", 1)[1], r"(?m)(--output|archives=\() *dist\b")
        names = self.step_names(self.packages)
        order = [names.index(n) for n in ("Build rekordbox-db-helper and its standalone ZIP",
                                           "Keep the tested Mac build for the signing job", "Create and seal the macOS app bundle",
                                           "Smoke-test the extracted macOS archive", "Start the app once more with the hardened runtime")]
        self.assertEqual(order, sorted(order))

    def test_the_signing_job_checks_its_input_before_the_secrets_and_always_cleans_up(self):
        names = self.step_names(self.sign)
        self.assertEqual([n for n in names if n in self.SIGN_STEPS], list(self.SIGN_STEPS))
        unpack = step(self.sign, "Check and unpack it before any secret is read")
        self.assertIn('--arch ${{ matrix.arch }} --source-commit "$GITHUB_SHA" --github-env "$GITHUB_ENV"', unpack)
        self.assertIn("if: always()\n        run: bash packaging/macos_keychain.sh cleanup",
                      step(self.sign, "Delete the temporary Developer ID keychain"))
        self.assertIn("--macos-developer-id", step(self.sign, "Seal the macOS app bundle with the Developer ID"))
        self.assertIn("--notarize", step(self.sign, "Start the notarized app and build its disk image"))
        # The signed uploads take the package job's names, so release_assets and tag reuse see only them.
        for target, name in (("Replace the target's archives with the signed ones", "recordbox-macos-${{ matrix.arch }}-${{ github.sha }}"),
                             ("Replace the target's smoke evidence", "smoke-macos-${{ matrix.arch }}-${{ github.sha }}")):
            with self.subTest(upload=target):
                body = step(self.sign, target)
                self.assertIn(f"name: {name}", body)
                self.assertIn("overwrite: true", body)
                self.assertIn(name.replace("macos-${{ matrix.arch }}", "${{ matrix.platform }}-${{ matrix.arch }}"), self.packages)

    def uploads(self):
        """(job, artifact name, retention-days value) of every artifact upload in build.yml."""
        jobs = re.findall(r"(?m)^  ([a-z_]+):\n", self.build.split("\njobs:\n", 1)[1])
        found = []
        for name in jobs:
            for block in job(self.build, name).split("uses: actions/upload-artifact@")[1:]:
                block = block.split("\n      - ", 1)[0]
                artifact = re.search(r"(?m)^          name: (.+)$", block).group(1)
                retention = re.search(r"(?m)^          retention-days: (.+)$", block).group(1)
                found.append((name, artifact, retention))
        return found

    def test_what_release_verification_reads_outlasts_a_signing_approval(self):
        # #316: the apple-signing reviewer may approve up to 30 days after macos_sign is queued; release
        # verification then reads every recordbox-* and smoke-* artifact of the run. In a build that asks
        # for signing they are kept as long as the signing input; other runs keep 14 days.
        signing_input = [r for _, a, r in self.uploads() if a.startswith("macos-signing-input-")]
        self.assertEqual(signing_input, ["31"])
        release = job(self.build, "release_assets")
        self.assertIn("pattern: recordbox-*-${{ github.sha }}", release)
        self.assertIn("pattern: smoke-*-${{ github.sha }}", release)
        read = [(j, a, r) for j, a, r in self.uploads()
                if re.match(r"(recordbox|smoke)-.*-\$\{\{ github\.sha \}\}$", a) or a == "${{ matrix.artifact }}-${{ github.sha }}"]
        self.assertEqual(sorted({j for j, _, _ in read}), ["macos_sign", "packages", "windows_targets"])
        self.assertEqual(len(read), 5, read)
        for upload_job, artifact, retention in read:
            with self.subTest(job=upload_job, artifact=artifact):
                if upload_job == "macos_sign":
                    # The job runs only when signing is wanted.
                    self.assertEqual(retention, "31")
                else:
                    self.assertEqual(retention, "${{ needs.version.outputs.macos_developer_id == 'true' && 31 || 14 }}")
        # Development evidence that release verification does not read keeps 14 days, except the opt-in
        # mix-endurance test harness (#335), which is kept for one day only.
        harness = {upload[2] for upload in self.uploads() if upload[1].startswith("mix-test-")}
        self.assertEqual(harness, {"1"})
        others = {upload[2] for upload in self.uploads()
                  if upload not in read and not upload[1].startswith(("macos-signing-input-", "mix-test-"))}
        self.assertEqual(others, {"14"})

    def test_the_intel_tahoe_check_starts_what_the_release_ships(self):
        tahoe = job(self.build, "macos_intel_tahoe")
        self.assertIn("needs: [version, packages, macos_sign]", tahoe)
        self.assertIn("(needs.macos_sign.result == 'success' || needs.macos_sign.result == 'skipped')", tahoe)

    def run_gate(self, *, wanted: str, sign: str, reuse: str = "", event: str = "push", ref: str = "refs/heads/main",
                 packages: str = ""):
        required = job(self.build, "required")
        script = textwrap.dedent(required.split("        run: |\n", 1)[1])
        environment = {**os.environ, "VERSION_CHECK": "success", "TESTS": "success", "AUDIT": "success",
                       "PACKAGES": packages or ("skipped" if reuse else "success"),
                       "WINDOWS_TARGETS": "skipped" if reuse else "success",
                       "MACOS_SIGN": sign, "MACOS_DEVELOPER_ID": wanted, "RELEASE_ASSETS": "success",
                       "REUSE_RUN_ID": reuse, "GITHUB_EVENT_NAME": event, "GITHUB_REF": ref}
        return subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True).returncode

    def test_a_build_that_wanted_signing_needs_the_signed_job(self):
        self.assertEqual(self.run_gate(wanted="true", sign="success"), 0)
        self.assertEqual(self.run_gate(wanted="false", sign="skipped"), 0)
        self.assertEqual(self.run_gate(wanted="true", sign="skipped", reuse="123", ref="refs/tags/v0.11.13"), 0)
        for wanted, sign in (("true", "skipped"), ("true", "failure"), ("true", "cancelled"), ("false", "success")):
            with self.subTest(wanted=wanted, sign=sign):
                self.assertNotEqual(self.run_gate(wanted=wanted, sign=sign), 0)
        self.assertNotEqual(self.run_gate(wanted="true", sign="success", reuse="123", ref="refs/tags/v0.11.13"), 0)
        # A signed Mac build never hides a failed package job elsewhere.
        for packages in ("failure", "cancelled", "skipped"):
            with self.subTest(packages=packages):
                self.assertNotEqual(self.run_gate(wanted="true", sign="success", packages=packages), 0)
                self.assertNotEqual(self.run_gate(wanted="false", sign="skipped", packages=packages), 0)

    def test_release_assets_wait_for_signing_and_refuse_ad_hoc_mac_archives_then(self):
        release = job(self.build, "release_assets")
        self.assertIn("needs: [version, tests, audit, packages, windows_targets, macos_sign]", release)
        self.assertIn("(needs.macos_sign.result == 'skipped' && needs.version.outputs.macos_developer_id != 'true')", release)
        self.assertIn("MACOS_DEVELOPER_ID: ${{ needs.version.outputs.macos_developer_id }}", release)
        self.assertIn('if [ "$MACOS_DEVELOPER_ID" = true ]; then developer_id=(--require-macos-developer-id); fi', release)
        self.assertIn("--require-macos-signature", release)
        self.assertNotIn("--require-macos-ad-hoc-signature", self.build)

class RerunUnacquiredWorkflowTests(unittest.TestCase):
    """#308: the automatic rerun looks at a finished run with the default branch's script only."""

    @classmethod
    def setUpClass(cls):
        cls.rerun = (WORKFLOWS / "rerun-unacquired.yml").read_text(encoding="utf-8")

    def test_it_watches_the_runs_that_wait_for_mac_runners(self):
        names = set(re.findall(r"(?m)^name: (.+)$", "\n".join(p.read_text(encoding="utf-8") for p in WORKFLOWS.glob("*.yml"))))
        watched = re.search(r"workflows: \[(.+)\]", self.rerun).group(1)
        # rekordbox-db-helper's Apple Silicon job waits for the same runners (#325).
        for name in ("Build and package", "Homebrew source install", "Pin Homebrew to the published release",
                     "rekordbox-db-helper"):
            with self.subTest(workflow=name):
                self.assertIn(f"'{name}'", watched)
                self.assertIn(name, names)

    def test_it_holds_only_what_a_rerun_needs(self):
        self.assertIn("permissions: {}", self.rerun)
        self.assertIn("      actions: write\n      checks: read\n      # Read the pull request's current head: an obsolete head is "
                      "never rerun (#315).\n      pull-requests: read\n    concurrency:", self.rerun)
        self.assertIn("github.event.workflow_run.head_repository.full_name == github.repository", self.rerun)
        # The checkout is the default branch's: no ref of the run under inspection.
        self.assertNotIn("ref:", self.rerun)
        self.assertNotIn("head_sha", self.rerun)
        self.assertIn("persist-credentials: false", self.rerun)
        self.assertIn('python3 -I packaging/rerun_unacquired.py --repository "$GITHUB_REPOSITORY" '
                      '--run-id "$RUN_ID" --attempt "$ATTEMPT"', self.rerun)


# --- Draft pull requests run no macOS job ------------------------------------------------------

PR_TYPES = "types: [opened, synchronize, reopened, ready_for_review]"
DRAFT_CHECK = "github.event_name != 'pull_request' || !github.event.pull_request.draft"
STATUS_FUNCTIONS = ("success(", "failure(", "always(", "cancelled(")


def expression_tokens(text: str) -> list[str]:
    tokens = re.findall(r"\s*('(?:[^']|'')*'|&&|\|\||==|!=|[!(),]|[A-Za-z_][A-Za-z0-9_.\-]*|-?[0-9.]+)", text)
    if "".join(tokens).replace(" ", "") != re.sub(r"\s+", "", text):
        raise AssertionError(f"Unsupported expression: {text}")
    return [t.strip() for t in tokens]


def as_number(value):
    if value is None or value == "":
        return 0.0
    if isinstance(value, bool):
        return float(value)
    try:
        return float(value)
    except (TypeError, ValueError):
        return float("nan")


def loose_equal(left, right) -> bool:
    """GitHub's comparison: strings ignore case; mismatched types compare as numbers."""
    if isinstance(left, str) and isinstance(right, str):
        return left.lower() == right.lower()
    if type(left) is type(right):
        return left == right
    return as_number(left) == as_number(right)


def truthy(value) -> bool:
    return value not in (None, False, "", 0) and value == value


def evaluate_expression(text: str, contexts: dict, functions: dict):
    """A small evaluator for the job-level `if:` expressions in these workflows: literals, context
    lookups, ! == != && || (which return an operand, as on GitHub), parentheses and function calls."""
    tokens = expression_tokens(text)
    position = 0

    def peek():
        return tokens[position] if position < len(tokens) else None

    def take(expected=None):
        nonlocal position
        token = peek()
        if expected is not None and token != expected:
            raise AssertionError(f"Expected {expected} in {text}, found {token}")
        position += 1
        return token

    def either():
        value = both()
        while peek() == "||":
            take()
            right = both()
            value = value if truthy(value) else right
        return value

    def both():
        value = compare()
        while peek() == "&&":
            take()
            right = compare()
            value = right if truthy(value) else value
        return value

    def compare():
        value = unary()
        while peek() in ("==", "!="):
            operator = take()
            right = unary()
            equal = loose_equal(value, right)
            value = equal if operator == "==" else not equal
        return value

    def unary():
        if peek() == "!":
            take()
            return not truthy(unary())
        return primary()

    def primary():
        token = take()
        if token == "(":
            value = either()
            take(")")
            return value
        if token.startswith("'"):
            return token[1:-1].replace("''", "'")
        if token in ("true", "false"):
            return token == "true"
        if token == "null":
            return None
        if re.fullmatch(r"-?[0-9.]+", token):
            return float(token)
        if peek() == "(":
            take("(")
            arguments = []
            while peek() != ")":
                arguments.append(either())
                if peek() == ",":
                    take(",")
            take(")")
            return functions[token.lower()](*arguments)
        value = contexts
        for part in token.split("."):
            value = value.get(part) if isinstance(value, dict) else None
        return value

    result = either()
    if position != len(tokens):
        raise AssertionError(f"Unparsed tail in {text}: {tokens[position:]}")
    return result


def workflow_jobs(workflow: str) -> dict[str, dict]:
    """Each job's `needs` and job-level `if:` (folded scalars and ${{ }} removed)."""
    section = "\n" + workflow.split("\njobs:\n", 1)[1]
    names = re.findall(r"(?m)^  ([a-z][a-z0-9_-]*):\n", section)
    jobs = {}
    for name in names:
        body = re.split(r"(?m)^  [a-z][a-z0-9_-]*:\n", section.split(f"\n  {name}:\n", 1)[1], maxsplit=1)[0]
        needs = re.search(r"(?m)^    needs: (\[[^\]]*\]|[a-z_-]+)$", body)
        condition = None
        folded = re.search(r"(?m)^    if: >-\n((?:      .*\n)+)", body)
        if folded:
            condition = " ".join(line.strip() for line in folded.group(1).splitlines())
        else:
            single = re.search(r"(?m)^    if: (.+)$", body)
            condition = single.group(1).strip() if single else None
        if condition and condition.startswith("${{"):
            condition = condition[3:].rsplit("}}", 1)[0].strip()
        jobs[name] = {"needs": re.findall(r"[a-z_-]+", needs.group(1)) if needs else [], "if": condition, "body": body}
    return jobs


def simulate(workflow: str, github: dict, *, inputs=None, variables=None, outputs=None, fail=()) -> dict[str, str]:
    """Which jobs GitHub would run, assuming every job that runs succeeds except those in `fail`."""
    jobs = workflow_jobs(workflow)
    results: dict[str, str] = {}

    def result(name: str) -> str:
        if name in results:
            return results[name]
        info = jobs[name]
        needs = {n: {"result": result(n), "outputs": (outputs or {}).get(n, {}) if result(n) == "success" else {}}
                 for n in info["needs"]}
        functions = dict(FUNCTIONS, success=lambda: all(n["result"] == "success" for n in needs.values()),
                         failure=lambda: any(n["result"] == "failure" for n in needs.values()))
        condition = info["if"] or "success()"
        if not any(f in condition for f in STATUS_FUNCTIONS):
            condition = f"success() && ({condition})"
        contexts = {"github": github, "inputs": inputs or {}, "vars": variables or {}, "needs": needs}
        runs = truthy(evaluate_expression(condition, contexts, functions))
        results[name] = ("failure" if name in fail else "success") if runs else "skipped"
        return results[name]

    for name in jobs:
        result(name)
    return results


FUNCTIONS = {
    "always": lambda: True,
    "cancelled": lambda: False,
    "startswith": lambda a, b: str(a or "").lower().startswith(str(b or "").lower()),
    "endswith": lambda a, b: str(a or "").lower().endswith(str(b or "").lower()),
    "contains": lambda a, b: str(b or "").lower() in str(a or "").lower(),
    "fromjson": lambda text: json.loads(text),
}

# The pinned reusable grid comparison runs on ubuntu-24.04 only (rekordbox-beatgrid-reconstruction
# ffc9e56, grid-regression.yml); it cannot be read from here.
REUSABLE_RUNNERS = {("compare-grids.yml", "compare"): {"ubuntu-24.04"}}


def runners(workflow_name: str, workflow: str, results: dict, github: dict, outputs: dict) -> set[str]:
    """Every runner label the jobs that run would request, matrix entries expanded."""
    labels = set()
    for name, info in workflow_jobs(workflow).items():
        if results[name] != "success":
            continue
        body = info["body"]
        if re.search(r"(?m)^    uses: ", body):
            labels |= REUSABLE_RUNNERS[(workflow_name, name)]
            continue
        runs_on = re.search(r"(?m)^    runs-on: (.+)$", body).group(1).strip()
        include = re.search(r"(?m)^        include: \$\{\{ (.+) \}\}$", body)
        needs = {n: {"result": results[n], "outputs": outputs.get(n, {})} for n in info["needs"]}
        contexts = {"github": github, "needs": needs, "inputs": {}}
        if re.search(r"(?m)^    strategy:\n", body):
            if not include:
                raise AssertionError(f"{workflow_name} {name}: a running matrix job must take its targets from ci_targets")
            entries = evaluate_expression(include.group(1), contexts, FUNCTIONS)
        else:
            entries = [{}]
        for entry in entries:
            if runs_on.startswith("${{"):
                labels.add(evaluate_expression(runs_on[3:].rsplit("}}", 1)[0], dict(contexts, matrix=entry), FUNCTIONS))
            else:
                labels.add(runs_on)
    return labels


def apple_label(label: str) -> bool:
    return label.startswith("macos")


def pull_request(action: str, draft: bool) -> dict:
    return {"event_name": "pull_request", "ref": "refs/pull/320/merge", "run_attempt": "1",
            "event": {"action": action, "pull_request": {"draft": draft, "number": 320, "head": {"sha": "a" * 40}}}}


PUSH_MAIN = {"event_name": "push", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}
PUSH_TAG = {"event_name": "push", "ref": "refs/tags/v0.11.14", "run_attempt": "1", "event": {}}
DISPATCH = {"event_name": "workflow_dispatch", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}


def is_draft(github: dict) -> bool:
    return github["event_name"] == "pull_request" and bool(github["event"]["pull_request"]["draft"])


def job_outputs(github: dict, *, reuse: str = "", version_changed: str = "false", developer_id: str = "false") -> dict:
    targets = ci_targets.outputs(is_draft(github))
    version = {"reuse_run_id": reuse, "macos_developer_id": developer_id, "version_changed": version_changed,
               "draft": targets["draft"], "package_targets": targets["package_targets"],
               "windows_targets": targets["windows_targets"]}
    return {"version": version, "targets": {"matrix": targets["db_helper_targets"]}}


class DraftPullRequestTests(unittest.TestCase):
    """Draft pull requests run every job except the Apple ones (Linux, Windows x86_64 and Windows on Arm) and
    request no macOS runner; ready ones, pushes, tags and manual runs run everything as before."""

    PR_WORKFLOWS = ("build.yml", "compare-grids.yml", "db-helper.yml", "homebrew.yml", "practice-links.yml")
    DRAFT_RUNNERS = {"build.yml": {"ubuntu-22.04", "windows-2022", "windows-11-arm"}, "db-helper.yml": {"ubuntu-22.04", "windows-2022"},
                     "compare-grids.yml": {"ubuntu-24.04"}, "practice-links.yml": {"ubuntu-24.04"},
                     "homebrew.yml": set()}

    @classmethod
    def setUpClass(cls):
        cls.texts = {p.name: p.read_text(encoding="utf-8") for p in sorted(WORKFLOWS.glob("*.yml"))}
        cls.build = cls.texts["build.yml"]

    def test_the_evaluator_follows_github_semantics(self):
        github = {"event_name": "push", "event": {}}
        self.assertTrue(evaluate_expression(DRAFT_CHECK, {"github": github}, FUNCTIONS))
        self.assertTrue(evaluate_expression(DRAFT_CHECK, {"github": pull_request("ready_for_review", False)}, FUNCTIONS))
        self.assertFalse(evaluate_expression(DRAFT_CHECK, {"github": pull_request("synchronize", True)}, FUNCTIONS))
        self.assertTrue(evaluate_expression("needs.version.outputs.reuse_run_id == ''", {"needs": {}}, FUNCTIONS))
        self.assertEqual(evaluate_expression("'a' && 'b' || 'c'", {}, FUNCTIONS), "b")
        self.assertTrue(evaluate_expression("'Push' == 'push'", {}, FUNCTIONS))
        self.assertEqual(evaluate_expression("fromJSON('[]')", {}, FUNCTIONS), [])

    def test_the_target_tables_drop_every_apple_runner_for_drafts(self):
        for label, expected in (("macos-26", True), ("macos-15-intel", True), ("windows-11-arm", False),
                                ("ubuntu-24.04-arm", False), ("windows-2022", False), ("ubuntu-22.04", False)):
            with self.subTest(runner=label):
                self.assertEqual(ci_targets.apple({"os": label}), expected)
                self.assertEqual(apple_label(label), expected)
        self.assertTrue(ci_targets.apple({"os": "windows-2022", "retry_os": "macos-15"}))
        for name, targets in ci_targets.MATRICES.items():
            with self.subTest(matrix=name):
                self.assertEqual(ci_targets.select(targets, False), list(targets))
                kept = ci_targets.select(targets, True)
                self.assertFalse(any(ci_targets.apple(t) for t in kept))
                self.assertEqual(len(kept), sum(not ci_targets.apple(t) for t in targets))
        draft = ci_targets.outputs(True)
        self.assertEqual([t["platform"] for t in json.loads(draft["package_targets"])], ["windows", "linux"])
        self.assertEqual([t["label"] for t in json.loads(draft["windows_targets"])], ["arm64"])
        self.assertEqual([t["platform"] for t in json.loads(draft["db_helper_targets"])], ["linux", "windows"])
        script = subprocess.run([sys.executable, "-I", str(ROOT / "packaging/ci_targets.py"), "--draft", "true"],
                                capture_output=True, text=True, check=True).stdout
        self.assertEqual(script.splitlines()[0], "draft=true")
        self.assertIn(f"package_targets={draft['package_targets']}", script.splitlines())

    def test_every_pull_request_trigger_also_runs_when_a_draft_becomes_ready(self):
        found = set()
        for name, text in self.texts.items():
            on = text.split("\njobs:\n", 1)[0]
            if not re.search(r"(?m)^  pull_request:", on):
                continue
            found.add(name)
            with self.subTest(workflow=name):
                trigger = on.split("\n  pull_request:\n", 1)[1]
                trigger = re.split(r"(?m)^  [a-z_]+:", trigger, maxsplit=1)[0]
                self.assertIn(PR_TYPES, trigger)
        self.assertEqual(found, set(self.PR_WORKFLOWS))

    def test_a_draft_pull_request_requests_no_apple_runner(self):
        for name in self.PR_WORKFLOWS:
            for action in ("opened", "synchronize", "reopened"):
                with self.subTest(workflow=name, action=action):
                    github = pull_request(action, True)
                    outputs = job_outputs(github, version_changed="true")
                    results = simulate(self.texts[name], github, outputs=outputs)
                    labels = runners(name, self.texts[name], results, github, outputs)
                    self.assertEqual(labels, self.DRAFT_RUNNERS[name])

    def test_ready_pull_requests_request_every_runner_again(self):
        github = pull_request("ready_for_review", False)
        outputs = job_outputs(github)
        expected = {"build.yml": {"ubuntu-22.04", "windows-2022", "macos-26", "macos-15-intel", "windows-11-arm"},
                    "db-helper.yml": {"ubuntu-22.04", "windows-2022", "macos-15"}}
        for name, labels in expected.items():
            with self.subTest(workflow=name):
                results = simulate(self.texts[name], github, outputs=outputs)
                self.assertEqual(runners(name, self.texts[name], results, github, outputs), labels)

    def test_only_full_validation_sets_the_required_status_name(self):
        config = json.loads((ROOT / ".github/rulesets/rust-main.json").read_text(encoding="utf-8"))
        checks = next(rule["parameters"]["required_status_checks"] for rule in config["rules"]
                      if rule["type"] == "required_status_checks")
        full = "Build and security checks"
        self.assertIn({"context": full, "integration_id": 15368}, checks)
        label = re.search(r"(?m)^    name: (.+)$", job(self.build, "required")).group(1)

        # A rerun still has the original event, even when the same head is already ready.
        draft = pull_request("synchronize", True)
        rerun = {**draft, "run_attempt": "2"}
        ready = pull_request("ready_for_review", False)
        self.assertEqual(rerun["event"]["pull_request"]["head"], ready["event"]["pull_request"]["head"])
        for github, expected in ((draft, f"{full} (draft)"), (rerun, f"{full} (draft)"), (ready, full),
                                 (pull_request("synchronize", False), full), (PUSH_MAIN, full),
                                 (PUSH_TAG, full), (DISPATCH, full)):
            with self.subTest(event=github):
                actual = (evaluate_expression(label[3:-2].strip(), {"github": github}, FUNCTIONS)
                          if label.startswith("${{") else label)
                self.assertEqual(actual, expected)

    def gate(self, results: dict, *, github: dict, reuse: str = "", draft: str = "false") -> int:
        required = job(self.build, "required")
        script = textwrap.dedent(required.split("        run: |\n", 1)[1])
        environment = {**os.environ, "VERSION_CHECK": results["version"], "TESTS": results["tests"],
                       "AUDIT": results["audit"], "PACKAGES": results["packages"],
                       "WINDOWS_TARGETS": results["windows_targets"], "MACOS_SIGN": results["macos_sign"],
                       "MACOS_DEVELOPER_ID": "false", "RELEASE_ASSETS": results["release_assets"],
                       "REUSE_RUN_ID": reuse, "DRAFT": draft, "GITHUB_EVENT_NAME": github["event_name"],
                       "GITHUB_REF": github["ref"]}
        return subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True).returncode

    def test_a_draft_runs_every_job_but_the_apple_ones_and_passes_its_gate(self):
        for changed in ("false", "true"):
            with self.subTest(version_changed=changed):
                github = pull_request("synchronize", True)
                results = simulate(self.build, github, outputs=job_outputs(github, version_changed=changed))
                self.assertEqual({j for j, r in results.items() if r == "skipped"},
                                 {"macos_sign", "macos_intel_tahoe", "release_assets", "publish"})
                self.assertEqual(results["required"], "success")
                self.assertEqual(self.gate(results, github=github, draft="true"), 0)

    def test_the_draft_gate_still_fails_a_failed_linux_or_windows_job(self):
        # Windows on Arm included: a draft runs every job but the Apple ones.
        github = pull_request("synchronize", True)
        results = simulate(self.build, github, outputs=job_outputs(github))
        for broken, value in (("version", "failure"), ("tests", "failure"), ("audit", "failure"),
                              ("packages", "failure"), ("packages", "cancelled"), ("packages", "skipped"),
                              ("windows_targets", "failure"), ("windows_targets", "skipped"),
                              ("macos_sign", "success"), ("release_assets", "success")):
            with self.subTest(job=broken, result=value):
                self.assertNotEqual(self.gate({**results, broken: value}, github=github, draft="true"), 0)
        # Only a pull request takes the draft path: a push with a forged output still needs the full set.
        self.assertNotEqual(self.gate(results, github=PUSH_MAIN, draft="true"), 0)
        self.assertNotEqual(self.gate(results, github=github, draft="false"), 0)

    def test_the_build_gate_passes_for_ready_pull_requests_pushes_tags_and_manual_runs(self):
        cases = (("ready pull request", pull_request("ready_for_review", False), "", {"publish"}),
                 ("new commit on a ready pull request", pull_request("synchronize", False), "", {"publish"}),
                 ("push to main", PUSH_MAIN, "", {"publish"}),
                 ("manual run", DISPATCH, "", {"publish"}),
                 ("tag reusing a main build", PUSH_TAG, "123", {"packages", "windows_targets"}),
                 ("tag building afresh", PUSH_TAG, "", set()))
        for label, github, reuse, skipped in cases:
            with self.subTest(case=label):
                results = simulate(self.build, github, outputs=job_outputs(github, reuse=reuse))
                self.assertEqual({j for j, r in results.items() if r == "skipped"},
                                 skipped | {"macos_sign", "macos_intel_tahoe"})
                self.assertEqual(results["required"], "success")
                self.assertEqual(self.gate(results, reuse=reuse, github=github), 0)

    def test_the_gate_stays_strict_once_a_pull_request_is_ready(self):
        github = pull_request("ready_for_review", False)
        results = simulate(self.build, github, outputs=job_outputs(github))
        for broken in ("version", "tests", "audit", "packages", "windows_targets", "release_assets"):
            with self.subTest(job=broken):
                self.assertNotEqual(self.gate({**results, broken: "skipped"}, github=github), 0)

    def test_the_intel_tahoe_check_runs_for_a_ready_release_candidate_only(self):
        for github, expected in ((pull_request("synchronize", True), "skipped"),
                                 (pull_request("ready_for_review", False), "success")):
            results = simulate(self.build, github, outputs=job_outputs(github, version_changed="true"))
            self.assertEqual(results["macos_intel_tahoe"], expected)

    def test_homebrew_needs_macos_so_drafts_skip_it_and_promotion_still_installs(self):
        install = workflow_jobs(self.texts["homebrew.yml"])["install"]
        self.assertEqual(install["if"], DRAFT_CHECK)
        caller = {"event_name": "workflow_run", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}
        results = simulate(self.texts["homebrew.yml"], caller, inputs={"revision": "b" * 40})
        self.assertEqual(results, {"install": "success"})
        self.assertIn("uses: ./.github/workflows/homebrew.yml", self.texts["homebrew-pin.yml"])

    def test_the_version_job_chooses_the_targets_and_still_starts_with_the_stale_rerun_guard(self):
        version = job(self.build, "version")
        self.assertNotIn("\n    if:", version.split("    steps:\n", 1)[0])
        self.assertEqual(version.split("    steps:\n", 1)[1].splitlines()[0], f"      - name: {STALE_STEP}")
        choose = step(version, "Choose the native targets (a draft pull request runs no macOS job)")
        self.assertIn("DRAFT: ${{ github.event_name == 'pull_request' && github.event.pull_request.draft }}", choose)
        self.assertIn('python3 -I packaging/ci_targets.py --draft "$DRAFT" | tee -a "$GITHUB_OUTPUT"', choose)
        for output in ("draft", "package_targets", "windows_targets"):
            self.assertIn(f"      {output}: ${{{{ steps.targets.outputs.{output} }}}}\n", version)


class ReleaseGateEvaluationTests(unittest.TestCase):
    """#315: the signing job's needs and the release_assets condition, evaluated rather than string-matched."""

    @classmethod
    def setUpClass(cls):
        cls.build = (WORKFLOWS / "build.yml").read_text(encoding="utf-8")

    def run_build(self, github, *, developer_id="false", reuse="", fail=()):
        outputs = job_outputs(github, reuse=reuse, developer_id=developer_id)
        return simulate(self.build, github, outputs=outputs, fail=fail)

    def test_signing_waits_for_the_tests_and_the_audit(self):
        self.assertIn("    needs: [version, tests, audit, packages]\n", job(self.build, "macos_sign"))
        self.assertEqual(self.run_build(PUSH_MAIN, developer_id="true")["macos_sign"], "success")
        for failed in ("tests", "audit", "packages"):
            with self.subTest(failed=failed):
                results = self.run_build(PUSH_MAIN, developer_id="true", fail={failed})
                # No reviewer is asked to approve signing a build that has already failed.
                self.assertEqual(results["macos_sign"], "skipped")
                self.assertEqual(results["release_assets"], "skipped")
                self.assertEqual(results["required"], "success")  # it runs, and its script fails

    def test_the_release_assets_condition(self):
        tag = PUSH_TAG
        cases = (
            ("push, ad-hoc", PUSH_MAIN, "false", "", (), "success"),
            ("push, signed", PUSH_MAIN, "true", "", (), "success"),
            ("push, signing failed", PUSH_MAIN, "true", "", {"macos_sign"}, "skipped"),
            ("push, tests failed", PUSH_MAIN, "false", "", {"tests"}, "skipped"),
            ("push, audit failed", PUSH_MAIN, "false", "", {"audit"}, "skipped"),
            ("push, a package failed", PUSH_MAIN, "false", "", {"packages"}, "skipped"),
            ("push, Windows on Arm failed", PUSH_MAIN, "false", "", {"windows_targets"}, "skipped"),
            ("push, version failed", PUSH_MAIN, "false", "", {"version"}, "skipped"),
            ("tag reusing a main build", tag, "false", "123", (), "success"),
            ("tag reusing a signed main build", tag, "true", "123", (), "success"),
            ("tag building afresh", tag, "false", "", (), "success"),
            ("branch push with a reuse id", PUSH_MAIN, "false", "123", (), "skipped"),
            ("ready pull request", pull_request("ready_for_review", False), "false", "", (), "success"),
            ("draft pull request", pull_request("synchronize", True), "false", "", (), "skipped"),
        )
        for label, github, developer_id, reuse, fail, expected in cases:
            with self.subTest(case=label):
                self.assertEqual(self.run_build(github, developer_id=developer_id, reuse=reuse,
                                                fail=fail)["release_assets"], expected)


if __name__ == "__main__":
    unittest.main()
