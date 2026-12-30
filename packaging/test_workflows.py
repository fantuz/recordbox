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

    def test_mac_packages_and_signing_alternate_queues_on_every_attempt(self):
        packages = job(self.build, "packages")
        runs_on = re.search(r"(?m)^    runs-on: \$\{\{ (.+) \}\}$", packages).group(1)
        cache = re.search(r"shared-key: package-\$\{\{ (.+?) \}\}-\$\{\{ matrix\.arch \}\}", packages).group(1)
        # The Rust cache follows the image the job actually runs on.
        self.assertEqual(cache, runs_on)
        self.assertIn("{os: macos-26, retry_os: macos-15, platform: macos, arch: arm64", packages)
        # #308: the Intel package has a second image too.
        self.assertIn("{os: macos-15-intel, retry_os: macos-26-intel, platform: macos, arch: x86_64", packages)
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
        for name in ("Build and package", "Homebrew source install", "Pin Homebrew to the published release"):
            with self.subTest(workflow=name):
                self.assertIn(f"'{name}'", watched)
                self.assertIn(name, names)

    def test_it_holds_only_what_a_rerun_needs(self):
        self.assertIn("permissions: {}", self.rerun)
        self.assertIn("      actions: write\n      checks: read\n    concurrency:", self.rerun)
        self.assertIn("github.event.workflow_run.head_repository.full_name == github.repository", self.rerun)
        # The checkout is the default branch's: no ref of the run under inspection.
        self.assertNotIn("ref:", self.rerun)
        self.assertNotIn("head_sha", self.rerun)
        self.assertIn("persist-credentials: false", self.rerun)
        self.assertIn('python3 -I packaging/rerun_unacquired.py --repository "$GITHUB_REPOSITORY" '
                      '--run-id "$RUN_ID" --attempt "$ATTEMPT"', self.rerun)


# --- Draft pull requests use no runners -------------------------------------------------------------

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


def simulate(workflow: str, github: dict, *, inputs=None, variables=None, outputs=None) -> dict[str, str]:
    """Which jobs GitHub would run, assuming every job that runs succeeds."""
    jobs = workflow_jobs(workflow)
    results: dict[str, str] = {}

    def result(name: str) -> str:
        if name in results:
            return results[name]
        info = jobs[name]
        needs = {n: {"result": result(n), "outputs": (outputs or {}).get(n, {}) if result(n) == "success" else {}}
                 for n in info["needs"]}
        functions = {
            "success": lambda: all(n["result"] == "success" for n in needs.values()),
            "failure": lambda: any(n["result"] == "failure" for n in needs.values()),
            "always": lambda: True,
            "cancelled": lambda: False,
            "startswith": lambda a, b: str(a or "").lower().startswith(str(b or "").lower()),
            "endswith": lambda a, b: str(a or "").lower().endswith(str(b or "").lower()),
            "contains": lambda a, b: str(b or "").lower() in str(a or "").lower(),
        }
        condition = info["if"] or "success()"
        if not any(f in condition for f in STATUS_FUNCTIONS):
            condition = f"success() && ({condition})"
        contexts = {"github": github, "inputs": inputs or {}, "vars": variables or {}, "needs": needs}
        results[name] = "success" if truthy(evaluate_expression(condition, contexts, functions)) else "skipped"
        return results[name]

    for name in jobs:
        result(name)
    return results


def pull_request(action: str, draft: bool) -> dict:
    return {"event_name": "pull_request", "ref": "refs/pull/320/merge", "run_attempt": "1",
            "event": {"action": action, "pull_request": {"draft": draft, "number": 320, "head": {"sha": "a" * 40}}}}


PUSH_MAIN = {"event_name": "push", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}
PUSH_TAG = {"event_name": "push", "ref": "refs/tags/v0.11.14", "run_attempt": "1", "event": {}}
DISPATCH = {"event_name": "workflow_dispatch", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}


class DraftPullRequestTests(unittest.TestCase):
    """Draft pull requests start no job on any runner; ready ones, pushes, tags and manual runs run as before."""

    PR_WORKFLOWS = ("build.yml", "compare-grids.yml", "db-helper.yml", "homebrew.yml", "practice-links.yml")

    @classmethod
    def setUpClass(cls):
        cls.texts = {p.name: p.read_text(encoding="utf-8") for p in sorted(WORKFLOWS.glob("*.yml"))}
        cls.build = cls.texts["build.yml"]
        cls.version_outputs = {"version": {"reuse_run_id": "", "macos_developer_id": "false", "version_changed": "false"}}

    def test_the_evaluator_follows_github_semantics(self):
        functions = {"always": lambda: True}
        github = {"event_name": "push", "event": {}}
        self.assertTrue(evaluate_expression(DRAFT_CHECK, {"github": github}, functions))
        self.assertTrue(evaluate_expression(DRAFT_CHECK, {"github": pull_request("ready_for_review", False)}, functions))
        self.assertFalse(evaluate_expression(DRAFT_CHECK, {"github": pull_request("synchronize", True)}, functions))
        self.assertTrue(evaluate_expression("needs.version.outputs.reuse_run_id == ''", {"needs": {}}, functions))
        self.assertEqual(evaluate_expression("'a' && 'b' || 'c'", {}, functions), "b")
        self.assertTrue(evaluate_expression("'Push' == 'push'", {}, functions))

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

    def test_a_draft_pull_request_starts_no_job(self):
        for name in self.PR_WORKFLOWS:
            for action in ("opened", "synchronize", "reopened"):
                with self.subTest(workflow=name, action=action):
                    results = simulate(self.texts[name], pull_request(action, True), outputs=self.version_outputs)
                    self.assertEqual({j for j, r in results.items() if r != "skipped"}, set())

    def test_root_jobs_and_always_gates_carry_the_draft_check(self):
        # Other jobs skip because what they need skipped; the simulation above checks that.
        for name in self.PR_WORKFLOWS:
            for job_name, info in workflow_jobs(self.texts[name]).items():
                if not info["needs"] or "always()" in (info["if"] or ""):
                    with self.subTest(workflow=name, job=job_name):
                        self.assertIn(DRAFT_CHECK, info["if"] or "")

    def test_ready_pull_requests_run_every_workflow_job(self):
        for name in self.PR_WORKFLOWS:
            with self.subTest(workflow=name):
                results = simulate(self.texts[name], pull_request("ready_for_review", False), outputs=self.version_outputs)
                expected = {"build.yml": {"publish", "macos_sign", "macos_intel_tahoe"}}.get(name, set())
                self.assertEqual({j for j, r in results.items() if r == "skipped"}, expected)

    def gate(self, results: dict, *, reuse: str = "", github: dict) -> int:
        required = job(self.build, "required")
        script = textwrap.dedent(required.split("        run: |\n", 1)[1])
        environment = {**os.environ, "VERSION_CHECK": results["version"], "TESTS": results["tests"],
                       "AUDIT": results["audit"], "PACKAGES": results["packages"],
                       "WINDOWS_TARGETS": results["windows_targets"], "MACOS_SIGN": results["macos_sign"],
                       "MACOS_DEVELOPER_ID": "false", "RELEASE_ASSETS": results["release_assets"],
                       "REUSE_RUN_ID": reuse, "GITHUB_EVENT_NAME": github["event_name"], "GITHUB_REF": github["ref"]}
        return subprocess.run(["bash", "-e", "-c", script], env=environment, capture_output=True, text=True).returncode

    def test_the_build_gate_passes_for_ready_pull_requests_pushes_tags_and_manual_runs(self):
        cases = (("ready pull request", pull_request("ready_for_review", False), "", {"publish"}),
                 ("new commit on a ready pull request", pull_request("synchronize", False), "", {"publish"}),
                 ("push to main", PUSH_MAIN, "", {"publish"}),
                 ("manual run", DISPATCH, "", {"publish"}),
                 ("tag reusing a main build", PUSH_TAG, "123", {"packages", "windows_targets"}),
                 ("tag building afresh", PUSH_TAG, "", set()))
        for label, github, reuse, skipped in cases:
            with self.subTest(case=label):
                outputs = {"version": {**self.version_outputs["version"], "reuse_run_id": reuse}}
                results = simulate(self.build, github, outputs=outputs)
                self.assertEqual({j for j, r in results.items() if r == "skipped"},
                                 skipped | {"macos_sign", "macos_intel_tahoe"})
                self.assertEqual(results["required"], "success")
                self.assertEqual(self.gate(results, reuse=reuse, github=github), 0)

    def test_the_draft_check_leaves_the_gate_strict_once_it_runs(self):
        # The gate still fails a ready pull request whose jobs were skipped or failed.
        results = simulate(self.build, pull_request("ready_for_review", False), outputs=self.version_outputs)
        for broken in ("version", "tests", "audit", "packages", "windows_targets", "release_assets"):
            with self.subTest(job=broken):
                self.assertNotEqual(self.gate({**results, broken: "skipped"}, github=pull_request("ready_for_review", False)), 0)

    def test_homebrew_promotion_still_installs_through_workflow_call(self):
        caller = {"event_name": "workflow_run", "ref": "refs/heads/main", "run_attempt": "1", "event": {}}
        results = simulate(self.texts["homebrew.yml"], caller, inputs={"revision": "b" * 40})
        self.assertEqual(results, {"install": "success"})
        self.assertIn("uses: ./.github/workflows/homebrew.yml", self.texts["homebrew-pin.yml"])

    def test_the_stale_rerun_guard_is_unchanged_for_ready_pull_requests(self):
        version = job(self.build, "version")
        self.assertIn(f"    if: {DRAFT_CHECK}\n", version)
        self.assertEqual(version.split("    steps:\n", 1)[1].splitlines()[0], f"      - name: {STALE_STEP}")


if __name__ == "__main__":
    unittest.main()
