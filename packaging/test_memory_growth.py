"""The per-frame memory check (#97): its arithmetic, and a run against a stand-in app."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import memory_growth as check


# Draws "frames" at about 100 per second, writes recordbox's frame statistics, and keeps
# FAKE_KB_PER_FRAME kilobytes for every frame, as a leaking driver does.
FAKE_APP = r'''
import os, sys, time
assert "--screenshot" in sys.argv
keep_kb = int(os.environ.get("FAKE_KB_PER_FRAME", "0"))
print("renderer: OpenGL 4.6 | Fake vendor | fake renderer", file=sys.stderr, flush=True)
kept = []
started = time.monotonic()
with open(os.environ["RECORDBOX_FRAME_STATS"], "w") as stats:
    stats.write("t_s,interval_ms,skipped_rows\n")
    for _ in range(100000):
        if keep_kb:
            kept.append(b"\x01" * (keep_kb * 1024))
        stats.write(f"{time.monotonic() - started:.4f},10,0\n")
        stats.flush()
        time.sleep(0.01)
'''


class ArithmeticTests(unittest.TestCase):
    def test_slope_of_a_steady_climb(self):
        samples = [(t, 100 * 1024**2 + t * 5 * 1024**2) for t in range(10)]
        self.assertAlmostEqual(check.slope(samples), 5 * 1024**2)
        flat = [(t, 7) for t in range(5)]
        self.assertEqual(check.slope(flat), 0)
        with self.assertRaises(check.CheckError):
            check.slope([(0, 1), (1, 2)])

    def test_frame_rate_reads_the_apps_frame_statistics(self):
        rows = "\n".join(f"{i / 60:.4f},16.7,0" for i in range(60 * 30))
        rate = check.frame_rate("t_s,interval_ms,skipped_rows\n" + rows + "\n29.9", 20)
        self.assertAlmostEqual(rate, 60, delta=0.1)
        # Rows the writer dropped still count as frames.
        rows = "\n".join(f"{i / 30:.4f},33.3,{0 if i == 0 else 1}" for i in range(30 * 30))
        self.assertAlmostEqual(check.frame_rate("t_s,interval_ms,skipped_rows\n" + rows, 20), 60, delta=0.1)

    def test_frame_rate_needs_frames(self):
        self.assertIsNone(check.frame_rate("", 20))
        self.assertIsNone(check.frame_rate("t_s,interval_ms\n0.0,1\n0.1,1", 20))

    def test_the_nvidia_measurement_fails_and_the_intel_one_passes(self):
        # Windows laptop, empty library, screenshot benchmark (#97).
        nvidia = check.verdict(63.8 * 1024**2, 559.8, check.DEFAULT_MAX_KB_PER_FRAME)
        self.assertFalse(nvidia["passed"])
        self.assertAlmostEqual(nvidia["kb_per_frame"], 116.7, delta=0.1)
        intel = check.verdict(-0.1 * 1024**2, 60.0, check.DEFAULT_MAX_KB_PER_FRAME)
        self.assertTrue(intel["passed"])

    def test_the_run_gets_a_new_data_folder_and_no_inherited_research_flags(self):
        base = {"PATH": "/bin", "PREPDECK_SHOT_TRACK": "x", "PREPDECK_DATA": "/home/library", "RECORDBOX_FRAME_STATS": "1"}
        env = check.run_environment(base, Path("/tmp/data"), Path("/tmp/frames.csv"), {"SHIM_MCCOMPAT": "0x800000001"})
        self.assertEqual(env["PATH"], "/bin")
        self.assertNotIn("PREPDECK_SHOT_TRACK", env)
        self.assertEqual(env["PREPDECK_DATA"], str(Path("/tmp/data")))
        self.assertEqual(env["RECORDBOX_FRAME_STATS"], str(Path("/tmp/frames.csv")))
        self.assertEqual((env["PREPDECK_MIDI"], env["PREPDECK_BENCH"]), ("off", str(check.BENCH_FRAMES)))
        self.assertEqual(env["SHIM_MCCOMPAT"], "0x800000001")

    def test_environment_cannot_redirect_the_benchmark_to_another_library(self):
        for name in ("PREPDECK_DATA", "prepdeck_data", "RECORDBOX_FRAME_STATS"):
            with self.subTest(name=name), self.assertRaises(check.CheckError):
                check.run_environment({}, Path("data"), Path("frames.csv"), {name: "other"})

    def test_extra_environment_is_name_equals_value(self):
        self.assertEqual(check.parse_assignments(["A=1", "B=x=y", "C="]), {"A": "1", "B": "x=y", "C": ""})
        for bad in ("A", "=1"):
            with self.assertRaises(check.CheckError):
                check.parse_assignments([bad])

    def test_renderer_line(self):
        log = "bench: ready\nrenderer: OpenGL 4.6.0 NVIDIA 621.47 | NVIDIA Corporation | NVIDIA RTX A2000 Laptop GPU/PCIe/SSE2\n"
        self.assertEqual(check.renderer_line(log), "OpenGL 4.6.0 NVIDIA 621.47 | NVIDIA Corporation | NVIDIA RTX A2000 Laptop GPU/PCIe/SSE2")
        self.assertIsNone(check.renderer_line("no driver line"))


class StandInAppTests(unittest.TestCase):
    def run_stand_in(self, keep_kb: int) -> dict:
        with tempfile.TemporaryDirectory() as temporary:
            script = Path(temporary) / "fake_recordbox.py"
            script.write_text(FAKE_APP, encoding="utf-8")
            output = Path(temporary) / "report"
            report = check.measure([sys.executable, str(script)], output, warmup=1.0, measure_s=3.0, interval=0.2,
                                   max_kb_per_frame=16.0, extra_env={"FAKE_KB_PER_FRAME": str(keep_kb)})
            self.assertEqual(json.loads((output / check.REPORT).read_text(encoding="utf-8")), report)
            self.assertEqual(report["renderer"], "OpenGL 4.6 | Fake vendor | fake renderer")
            self.assertGreaterEqual(report["samples"], 10)
            return report

    def test_the_growth_limit_stops_the_process_during_warmup(self):
        with tempfile.TemporaryDirectory() as temporary:
            script = Path(temporary) / "fake_recordbox.py"
            script.write_text(FAKE_APP, encoding="utf-8")
            output = Path(temporary) / "report"
            values = iter([100 * 1024**2, 106 * 1024**2])
            with patch.object(check, "memory_reader", return_value=(lambda: next(values), "test bytes")):
                with self.assertRaisesRegex(check.CheckError, "Stopped at the 5 MiB growth limit"):
                    check.measure([sys.executable, str(script)], output, warmup=3.0, measure_s=3.0,
                                  interval=0.2, max_kb_per_frame=16.0, extra_env={}, max_growth_mib=5.0)
            report = json.loads((output / check.REPORT).read_text(encoding="utf-8"))
            self.assertEqual(report["status"], "failed")
            self.assertEqual(report["stopped_at_growth_mib"], 6.0)
            self.assertFalse(report["ended_before_measurement"])

    def test_a_partial_measurement_cannot_pass_after_a_read_failure(self):
        with tempfile.TemporaryDirectory() as temporary:
            script = Path(temporary) / "fake_recordbox.py"
            script.write_text(FAKE_APP, encoding="utf-8")
            output = Path(temporary) / "report"
            count = 0

            def read():
                nonlocal count
                count += 1
                if count > 5:
                    raise OSError("synthetic memory counter failure")
                return 1024**2

            with patch.object(check, "memory_reader", return_value=(read, "test bytes")):
                with self.assertRaisesRegex(check.CheckError, "synthetic memory counter failure"):
                    check.measure([sys.executable, str(script)], output, warmup=0.0, measure_s=3.0,
                                  interval=0.05, max_kb_per_frame=16.0, extra_env={})
            report = json.loads((output / check.REPORT).read_text(encoding="utf-8"))
            self.assertEqual(report["status"], "failed")
            self.assertEqual(report["samples"], 5)
            self.assertNotIn("passed", report)

    def test_an_app_that_keeps_memory_for_every_frame_fails(self):
        report = self.run_stand_in(64)
        self.assertEqual(report["status"], "failed")
        self.assertGreater(report["kb_per_frame"], 32)

    def test_an_app_with_steady_memory_passes(self):
        report = self.run_stand_in(0)
        self.assertEqual(report["status"], "passed")
        self.assertLess(abs(report["kb_per_frame"]), 16)


if __name__ == "__main__":
    unittest.main()
