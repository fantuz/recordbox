"""The per-frame memory check (#97): its arithmetic, and a run against a stand-in app."""

import ctypes
import ctypes.util
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import wave

import memory_growth as check


# Draws "frames" at about 100 per second, writes recordbox's frame statistics, and keeps
# FAKE_KB_PER_FRAME kilobytes for every frame, as a leaking driver does.
FAKE_APP = r'''
import os, sys, time
assert "--screenshot" in sys.argv
keep_kb = int(os.environ.get("FAKE_KB_PER_FRAME", "0"))
# FAKE_PLAY_FROM/FAKE_PLAY_UNTIL: seconds when the transport starts and stops (none: never).
play_from = float(os.environ.get("FAKE_PLAY_FROM", "inf"))
play_until = float(os.environ.get("FAKE_PLAY_UNTIL", "inf"))
# Grows only while playing when FAKE_KEEP_WHILE_PLAYING is set, as #97's leak did.
while_playing = bool(os.environ.get("FAKE_KEEP_WHILE_PLAYING"))
print("renderer: OpenGL 4.6 | Fake vendor | fake renderer", file=sys.stderr, flush=True)
kept = []
started = time.monotonic()
with open(os.environ["RECORDBOX_FRAME_STATS"], "w") as stats:
    stats.write("t_s,interval_ms,slowest_step,transport_running,skipped_rows\n")
    for _ in range(100000):
        now = time.monotonic() - started
        playing = play_from <= now < play_until
        if keep_kb and (playing or not while_playing):
            kept.append(b"\x01" * (keep_kb * 1024))
        stats.write(f'{now:.4f},10,"step(a, b)",{int(playing)},0\n')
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

    def test_frame_rate_survives_quoted_steps_and_the_columns_after_them(self):
        # recordbox quotes slowest_step, which contains a comma; later columns must not shift.
        header = "t_s,interval_ms,update_ms,slowest_step,audio_load_pct,skipped_rows"
        rows = [f'{i / 30:.4f},33.3,1.0,"ui_player::player_panel(app, ui)",0.3,0' for i in range(30 * 30)]
        self.assertAlmostEqual(check.frame_rate("\n".join([header] + rows), 20), 30, delta=0.1)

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

    def test_growth_above_the_per_second_bound_fails_even_at_a_high_frame_rate(self):
        # 35 MB/s at 1000 fps is 35 KB per frame: just over the frame bound, far over 1 MB/s.
        leak = check.verdict(35 * 1024**2, 1000.0, 64.0, max_mb_per_s=1.0)
        self.assertFalse(leak["passed"])
        self.assertEqual(leak["max_mb_per_s"], 1.0)
        steady = check.verdict(0.2 * 1024**2, 30.0, 32.0, max_mb_per_s=1.0)
        self.assertTrue(steady["passed"])
        self.assertNotIn("max_mb_per_s", check.verdict(0.0, 30.0, 32.0))

    def test_transport_share_reads_quoted_frame_statistics(self):
        header = 't_s,interval_ms,slowest_step,transport_running,skipped_rows'
        rows = [f'{i / 10:.1f},100,"library_panel(app, ctx)",{int(i >= 50)},0' for i in range(150)]
        text = "\n".join([header] + rows)
        self.assertTrue(check.playback_started(text))
        self.assertAlmostEqual(check.transport_share(text, 9.0), 1.0)
        self.assertAlmostEqual(check.transport_share(text, 14.9), 100 / 150, delta=0.01)
        self.assertFalse(check.playback_started("\n".join([header] + rows[:50])))
        self.assertIsNone(check.transport_share("t_s,interval_ms\n0.0,1\n0.1,1", 10.0))
        self.assertFalse(check.playback_started(""))

    def test_the_playback_track_is_a_long_valid_wav_with_beats(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "Demo Tracks" / f"{check.PLAYBACK_TRACK}.wav"
            check.write_playback_track(path, 3.0)
            with wave.open(str(path), "rb") as track:
                self.assertEqual((track.getnchannels(), track.getsampwidth(), track.getframerate()), (2, 2, 44100))
                self.assertEqual(track.getnframes(), 3 * 44100)
                frames = track.readframes(track.getnframes())
            loud = sum(1 for i in range(0, len(frames), 4000) if frames[i:i + 2] not in (b"\0\0", b""))
            self.assertGreater(loud, 10, "the track is not silent")
        with self.assertRaises(check.CheckError):
            check.write_playback_track(Path("unused.wav"), 0.5)

    def test_the_paced_output_configuration_loads_the_system_configuration_first(self):
        config = check.paced_alsa_config(PurePosixPath("/tmp/x y/libasound_module_pcm_paced.so"))
        self.assertTrue(config.startswith("</usr/share/alsa/alsa.conf>"))
        self.assertIn('lib "/tmp/x y/libasound_module_pcm_paced.so"', config)
        self.assertIn("pcm.!default { type paced }", config)
        with self.assertRaises(check.CheckError):
            check.paced_alsa_config(PurePosixPath('/tmp/"quoted"/plugin.so'))
        with self.assertRaises(check.CheckError):
            check.paced_alsa_config(PurePosixPath(r"/tmp/back\slash/plugin.so"))

    def test_alsa_splits_its_configuration_path_at_spaces_and_colons(self):
        # ALSA_CONFIG_PATH is a list: a folder such as "recordbox memory x" would name three files.
        for folder in ("/tmp/recordbox memory x", "/tmp/a:b"):
            with self.subTest(folder=folder), self.assertRaises(check.CheckError):
                check.paced_alsa_environment(Path(folder))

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

    def run_playback(self, env: dict, **kwargs) -> tuple[dict, Path]:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        script = Path(temporary.name) / "fake_recordbox.py"
        script.write_text(FAKE_APP, encoding="utf-8")
        output = Path(temporary.name) / "report"
        options = dict(warmup=0.5, measure_s=2.0, interval=0.1, max_kb_per_frame=16.0,
                       extra_env=env, playback_s=60.0, start_timeout=10.0)
        options.update(kwargs)
        return check.measure([sys.executable, str(script)], output, **options), output

    def test_playback_measurement_waits_for_the_transport_and_catches_a_transport_leak(self):
        report, _ = self.run_playback({"FAKE_PLAY_FROM": "1.5", "FAKE_KB_PER_FRAME": "64",
                                       "FAKE_KEEP_WHILE_PLAYING": "1"})
        self.assertGreaterEqual(report["playback_started_s"], 1.0)
        self.assertGreaterEqual(report["transport_share"], 0.9)
        self.assertEqual(report["status"], "failed")
        self.assertGreater(report["growth_mb_per_s"], 1.0)

    def test_steady_playback_passes_and_records_the_samples(self):
        report, output = self.run_playback({"FAKE_PLAY_FROM": "0.5"}, max_mb_per_s=1.0)
        self.assertEqual(report["status"], "passed")
        self.assertGreaterEqual(len(report["series_mb"]), 10)
        self.assertTrue(all(len(point) == 2 for point in report["series_mb"]))
        self.assertEqual(json.loads((output / check.REPORT).read_text(encoding="utf-8"))["status"], "passed")

    def test_a_transport_that_never_starts_is_not_a_pass(self):
        with self.assertRaisesRegex(check.CheckError, "Playback did not start"):
            self.run_playback({}, start_timeout=2.0)

    def test_a_transport_that_stops_during_the_measurement_is_not_a_pass(self):
        with self.assertRaisesRegex(check.CheckError, "transport ran for only"):
            self.run_playback({"FAKE_PLAY_FROM": "0.3", "FAKE_PLAY_UNTIL": "1.5"}, measure_s=3.0)

    def test_the_playback_run_writes_the_long_track_into_the_new_library(self):
        seen = {}

        def fake_popen(command, cwd, env, stdout, stderr):
            data = Path(env["PREPDECK_DATA"])
            seen["track"] = (data / "Demo Tracks" / f"{check.PLAYBACK_TRACK}.wav").stat().st_size
            seen["wanted"] = env["PREPDECK_SHOT_TRACK"]
            raise OSError("stop here")

        with tempfile.TemporaryDirectory() as temporary, patch.object(check.subprocess, "Popen", fake_popen):
            with self.assertRaisesRegex(OSError, "stop here"):
                check.measure(["recordbox"], Path(temporary) / "out", warmup=0, measure_s=1, interval=1,
                              max_kb_per_frame=32, extra_env={}, playback_s=2.0)
        self.assertEqual(seen["track"], 44 + 2 * 44100 * 4)
        self.assertEqual(seen["wanted"], "Night Drive")

    def test_an_app_that_keeps_memory_for_every_frame_fails(self):
        report = self.run_stand_in(64)
        self.assertEqual(report["status"], "failed")
        self.assertGreater(report["kb_per_frame"], 32)

    def test_an_app_with_steady_memory_passes(self):
        report = self.run_stand_in(0)
        self.assertEqual(report["status"], "passed")
        self.assertLess(abs(report["kb_per_frame"]), 16)


@unittest.skipUnless(sys.platform.startswith("linux") and shutil.which("cc") and ctypes.util.find_library("asound")
                     and Path("/usr/include/alsa/pcm_external.h").exists(), "needs Linux, cc and the ALSA headers")
class PacedOutputTests(unittest.TestCase):
    def test_the_paced_output_accepts_audio_at_the_wall_clock_rate(self):
        with tempfile.TemporaryDirectory() as temporary:
            config = check.paced_alsa_environment(Path(temporary))["ALSA_CONFIG_PATH"]
            probe = r"""
import ctypes, sys, time
alsa = ctypes.CDLL("libasound.so.2")
pcm = ctypes.c_void_p()
assert alsa.snd_pcm_open(ctypes.byref(pcm), b"default", 0, 0) == 0
assert alsa.snd_pcm_set_params(pcm, 2, 3, 2, 48000, 1, 20000) == 0
block = (ctypes.c_int16 * 960)()
frames, started = 0, time.monotonic()
while time.monotonic() - started < 1.0:
    written = alsa.snd_pcm_writei(pcm, block, 480)
    frames += max(written, 0)
print(frames)
"""
            env = {"PATH": "/usr/bin:/bin", "ALSA_CONFIG_PATH": str(config)}
            result = subprocess.run([sys.executable, "-I", "-c", probe], env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            frames = int(result.stdout.strip())
            # One second at 48 kHz plus at most the first buffer: not millions, as a plain null device takes.
            self.assertGreater(frames, 40_000)
            self.assertLess(frames, 60_000)


if __name__ == "__main__":
    unittest.main()
