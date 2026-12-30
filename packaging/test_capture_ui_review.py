"""#328: the local UI review capture driver, without a display or a recordbox build."""
from __future__ import annotations

import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

import capture_ui_review as driver
import smoke_app


class Workspace:
    """A fake executable, an output folder and a Mixxx folder with one CSV."""

    def __init__(self, root: Path):
        self.executable = root / "recordbox"
        self.executable.write_text("#!/bin/sh\nexit 0\n")
        self.executable.chmod(0o755)
        self.output = root / "review"
        self.mixxx = root / "mixxx"
        self.mixxx.mkdir()
        (self.mixxx / "Some Controller.csv").write_text("device\n")

    def argv(self, *extra: str) -> list[str]:
        return ["--executable", str(self.executable), "--output", str(self.output),
                "--mixxx-profiles", str(self.mixxx), *extra]


class ArgumentTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Workspace(Path(self.temp.name))

    def refused(self, argv: list[str]) -> str:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as stopped:
            driver.parse(argv)
        self.assertEqual(stopped.exception.code, 2)
        return stderr.getvalue()

    def test_defaults_follow_the_gallery(self):
        args = driver.parse(["--executable", str(self.work.executable), "--output", str(self.work.output)])
        self.assertEqual(args.mixxx_profiles, driver.ROOT / "app/src/midi/profiles/mixxx")
        self.assertTrue(args.mixxx_profiles.is_dir(), "the checkout's Mixxx profiles are the default")
        self.assertEqual(args.timeout, 45)
        self.assertFalse(args.compare)
        self.assertFalse(args.current_display)
        self.assertTrue(args.executable.is_absolute() and args.output.is_absolute())
        self.assertIn("--timeout 45 --ui-review", (driver.ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8"))

    def test_the_screen_is_the_gallery_screen(self):
        build = (driver.ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8")
        self.assertIn(f"xvfb-run -a -s '{driver.XVFB_SCREEN}' python packaging/smoke_app.py", build)
        self.assertEqual(driver.XVFB_SCREEN, "-screen 0 2048x1200x24 -dpi 96")

    def test_refuses_what_cannot_be_captured(self):
        missing = Path(self.temp.name) / "missing"
        self.assertIn("not an executable", self.refused(["--executable", str(missing), "--output", str(self.work.output)]))
        plain = Path(self.temp.name) / "plain"
        plain.write_text("")
        plain.chmod(0o644)
        self.assertIn("not an executable", self.refused(["--executable", str(plain), "--output", str(self.work.output)]))
        self.work.output.mkdir()
        (self.work.output / "performance-1280x800.png").write_bytes(b"")
        self.assertIn("new or empty folder", self.refused(self.work.argv()))
        (self.work.output / "performance-1280x800.png").unlink()
        driver.parse(self.work.argv())  # an empty folder is fine
        empty = Path(self.temp.name) / "empty"
        empty.mkdir()
        self.assertIn("no Mixxx CSV profiles", self.refused(self.work.argv("--mixxx-profiles", str(empty))))
        self.assertIn("--timeout must be positive", self.refused(self.work.argv("--timeout", "0")))


class EnvironmentTests(unittest.TestCase):
    BASE = {"PATH": "/usr/bin", "DISPLAY": ":99", "PREPDECK_DATA": "/home/dj/real profile", "PREPDECK_MIDI": "on",
            "GITHUB_EVENT_NAME": "pull_request", driver.NESTED: "1", "LIBGL_ALWAYS_SOFTWARE": "0"}

    def test_compare_turns_on_the_comparison_with_this_checkouts_profiles(self):
        env = driver.environment(self.BASE, Path("/src/mixxx"), compare=True)
        self.assertEqual(env["GITHUB_EVENT_NAME"], "pull_request")
        self.assertEqual(env["RECORDBOX_MIXXX_PROFILES"], "/src/mixxx")
        self.assertEqual(env["LIBGL_ALWAYS_SOFTWARE"], "1")
        self.assertEqual(env["WINIT_X11_SCALE_FACTOR"], "1")
        self.assertEqual((env["PATH"], env["DISPLAY"]), ("/usr/bin", ":99"))
        self.assertFalse([key for key in env if key.startswith("PREPDECK_")], "no real profile or MIDI setting leaks in")
        self.assertNotIn(driver.NESTED, env)
        self.assertEqual(self.BASE["PREPDECK_DATA"], "/home/dj/real profile", "the caller's mapping is unchanged")

    def test_without_compare_an_inherited_event_name_is_dropped(self):
        env = driver.environment(self.BASE, Path("/src/mixxx"), compare=False)
        self.assertNotIn("GITHUB_EVENT_NAME", env)


class MainTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Workspace(Path(self.temp.name))

    def test_starts_itself_again_under_the_gallery_screen(self):
        calls = []

        def run(command, env, check):
            calls.append((command, env))
            return subprocess.CompletedProcess(command, 3)

        code = driver.main(self.work.argv("--compare"), run=run, which=lambda name: "/usr/bin/xvfb-run",
                           capture=lambda *a: self.fail("no capture outside Xvfb"))
        self.assertEqual(code, 3, "the nested run's exit status")
        (command, env), = calls
        self.assertEqual(command[:4], ["xvfb-run", "-a", "-s", "-screen 0 2048x1200x24 -dpi 96"])
        self.assertEqual(command[5:], [str(Path(driver.__file__).resolve()), *self.work.argv("--compare"), "--current-display"])
        self.assertEqual(env[driver.NESTED], "1")
        self.assertFalse(self.work.output.exists(), "nothing is written before the nested run")

    def test_without_xvfb_it_says_what_to_install(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            code = driver.main(self.work.argv(), run=lambda *a, **k: self.fail("not started"), which=lambda name: None)
        self.assertEqual(code, 2)
        self.assertIn("xvfb-run is missing", stderr.getvalue())

    def test_the_current_display_must_be_set(self):
        stderr = io.StringIO()
        with mock.patch.dict(os.environ, {"DISPLAY": ""}), contextlib.redirect_stderr(stderr):
            code = driver.main(self.work.argv("--current-display"), capture=lambda *a: self.fail("no display"))
        self.assertEqual(code, 2)
        self.assertIn("DISPLAY", stderr.getvalue())

    def run_capture(self, capture, *extra):
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"DISPLAY": ":99", driver.NESTED: "1", "PREPDECK_DATA": "/real"}), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = driver.main(self.work.argv("--current-display", *extra), capture=capture)
        return code, json.loads((self.work.output / "capture.json").read_text()), out.getvalue()

    def test_captures_into_the_output_with_a_disposable_root(self):
        seen = {}

        def capture(executable, output, root, env, timeout):
            seen.update(executable=executable, output=output, root=root, env=env, timeout=timeout)
            self.assertTrue(root.is_dir() and output.is_dir())
            return {"midi-template-1280x800": {"reference": "passed", "reviewed_renderer": False}}

        code, report, out = self.run_capture(capture, "--compare")
        self.assertEqual(code, 0)
        self.assertEqual(seen["executable"], self.work.executable)
        self.assertEqual(seen["output"], self.work.output.resolve())
        self.assertEqual(seen["timeout"], 45)
        self.assertFalse(seen["root"].exists(), "the synthetic profiles are removed afterwards")
        self.assertEqual(seen["env"]["GITHUB_EVENT_NAME"], "pull_request")
        self.assertEqual(seen["env"]["RECORDBOX_MIXXX_PROFILES"], str(self.work.mixxx))
        self.assertNotIn("PREPDECK_DATA", seen["env"])
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["xvfb_screen"], driver.XVFB_SCREEN)
        self.assertEqual(report["ui_review"]["midi-template-1280x800"]["reference"], "passed")
        self.assertIn("the next CI gallery must pass before merge", out)

    def test_a_failed_comparison_is_reported_and_fails(self):
        def capture(*args):
            raise smoke_app.PackageError("midi-template-1280x800: 6042 pixels differ")

        code, report, _ = self.run_capture(capture, "--compare")
        self.assertEqual(code, 1)
        self.assertEqual(report["status"], "failed")
        self.assertIn("6042 pixels differ", report["error"])


if __name__ == "__main__":
    unittest.main()
