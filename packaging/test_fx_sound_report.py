import copy
import json
import tempfile
import unittest
from pathlib import Path

import fx_sound_report


def fx_report(parity=("off",)):
    signals, events, renders, cpu = [], [], [], []
    for kind in ("ECHO", "FILTER"):
        for p in parity:
            for signal in ("impulse", "sweep", "noise", "clicks"):
                signals.append({
                    "kind": kind, "parity": p, "rate": 48000, "signal": signal, "finite": True,
                    "peak_dbfs": -6.0, "overs": 0, "rms_dbfs": -20.0, "loudness_lufs": -18.0,
                    "decay_ms": 1500.0 if signal == "impulse" else None, "decay_capped": False,
                    "tail_ms": None if signal == "impulse" else 800.0, "tail_capped": False,
                })
            for rate in (96000, 192000):
                for signal in ("impulse", "sweep"):
                    signals.append({
                        "kind": kind, "parity": p, "rate": rate, "signal": signal, "finite": True,
                        "peak_dbfs": -6.0, "overs": 0, "rms_dbfs": -20.0, "loudness_lufs": -18.2,
                        "decay_ms": 1510.0 if signal == "impulse" else None, "decay_capped": False,
                        "tail_ms": None if signal == "impulse" else 790.0, "tail_capped": False,
                    })
            for event in ("on", "level", "time", "knob", "bypass_in", "bypass_out", "off"):
                applied = not (kind == "FILTER" and event == "knob")
                events.append({
                    "kind": kind, "parity": p, "rate": 48000, "event": event, "applied": applied,
                    "step_db": 2.0 if applied else None, "before_db": 0.0 if applied else None,
                    "settled_db": 1.0 if applied else None,
                })
            renders.append({"kind": kind, "parity": p, "finite": True, "peak_dbfs": -10.0, "overs": 0})
            for rate in (48000, 192000):
                cpu.append({"kind": kind, "parity": p, "rate": rate, "block_frames": 512,
                            "p50_us": 50.0, "p99_us": 80.0, "max_us": 120.0,
                            "p50_pct": 0.47, "p99_pct": 0.75, "max_pct": 1.12})
    return {
        "schema": "recordbox-fx-sound-v1", "parity_switch": len(parity) > 1, "parity": list(parity),
        "rate": 48000, "high_rates": [96000, 192000],
        "settings": {"level": 0.55, "bpm": 120.0, "block_frames": 256, "cpu_block_frames": 512,
                     "drop_db": 40.0, "carrier_hz": 440.0, "carrier_dbfs": -12.04},
        "dry": [{"rate": 48000, "signal": "noise", "peak_dbfs": -8.0, "rms_dbfs": -21.0,
                 "loudness_lufs": -20.0}],
        "signals": signals, "events_renders": renders, "events": events, "cpu": cpu,
    }


def playback_report():
    return {
        "schema": "recordbox-playback-sound-v1", "tone_dbfs": -6.02,
        "resampling": [{
            "file_rate": 44100, "output_rate": 48000, "tempo_pct": 0, "thdn_tone_db": -90.0,
            "gain_tone_db": 0.0, "hf_hz": 16000.0, "hf_played_hz": 16000.0, "hf_in_band": True,
            "hf_gain_db": -1.2, "hf_thdn_db": -40.0, "spur": "image", "spur_hz": 19900.0,
            "spur_db": -45.0,
        }],
        "keylock": [{"tempo_pct": 6, "key_shift": 0.0, "tone_hz": 1000.0, "thdn_db": -30.0,
                     "window_thdn_median_db": -35.0, "window_thdn_worst_db": -25.0,
                     "level_spread_db": 1.0}],
        "dither": [{"quantizer": "recorder_to_i16", "bits": 16, "shipped": True, "level_dbfs": -60.0,
                    "dc_lsb": -0.5, "error_dbfs": -96.3, "harmonics_db": -40.0, "tone_gain_db": 0.0}],
        "recorder_rates": [{"device_rate": 96000, "file_rate": 44100, "thdn_tone_db": -110.0,
                            "gain_18k_db": 0.0, "gain_20k_db": -0.1, "ultrasonic_hz": 30000.0,
                            "alias_hz": 14100.0, "alias_db": -90.0}],
    }


def find(rows, **match):
    return next(r for r in rows if all(r[k] == v for k, v in match.items()))


class GateTest(unittest.TestCase):
    def setUp(self):
        self.fx, self.playback = fx_report(), playback_report()
        self.baseline = fx_sound_report.baseline_from(self.fx, self.playback)

    def check(self, fx=None, playback=None):
        return fx_sound_report.compare(
            fx_sound_report.baseline_from(fx or self.fx, playback or self.playback), self.baseline)

    def test_an_unchanged_report_passes_with_nothing_to_say(self):
        result = self.check()
        self.assertEqual((result.failures, result.changes, result.notes), ([], [], []))

    def test_a_louder_click_fails_beyond_the_tolerance_only(self):
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="off")["step_db"] = 2.0 + 1.4
        self.assertEqual(self.check(fx).failures, [])
        find(fx["events"], kind="ECHO", event="off")["step_db"] = 2.0 + 3.0
        failures = self.check(fx).failures
        self.assertEqual(len(failures), 1)
        self.assertIn("ECHO", failures[0])
        self.assertIn("off", failures[0])

    def test_a_step_that_grows_with_the_steady_level_is_a_level_change_not_a_click(self):
        fx = copy.deepcopy(self.fx)
        row = find(fx["events"], kind="ECHO", event="level")
        row["step_db"], row["before_db"], row["settled_db"] = 6.0, 4.0, 5.0
        self.assertEqual(self.check(fx).failures, [])
        row = find(fx["events"], kind="ECHO", event="off")
        row["step_db"], row["before_db"], row["settled_db"] = 8.0, 20.0, 0.0
        self.assertEqual(self.check(fx).failures, [], "an OFF step far below the steady steps is no click")
        row["step_db"], row["before_db"], row["settled_db"] = 8.0, 3.0, 0.0
        self.assertEqual(len(self.check(fx).failures), 1, "it is once it stands out")

    def test_a_quieter_click_passes_and_suggests_tightening_the_baseline(self):
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="on")["step_db"] = -6.0
        result = self.check(fx)
        self.assertEqual(result.failures, [])
        self.assertTrue(any("improved" in n for n in result.notes))

    def test_new_overs_fail_in_signal_and_event_renders(self):
        fx = copy.deepcopy(self.fx)
        row = find(fx["signals"], kind="FILTER", signal="sweep", rate=48000)
        row["overs"], row["peak_dbfs"] = 12, 0.8
        find(fx["events_renders"], kind="ECHO")["overs"] = 3
        find(fx["events_renders"], kind="ECHO")["peak_dbfs"] = 0.2
        failures = self.check(fx).failures
        self.assertEqual(len(failures), 2)
        self.assertTrue(any("FILTER" in f and "overs" in f for f in failures))

    def test_level_decay_and_playback_moves_are_reported_but_do_not_fail(self):
        fx, playback = copy.deepcopy(self.fx), copy.deepcopy(self.playback)
        find(fx["signals"], kind="ECHO", signal="noise", rate=48000)["loudness_lufs"] = -15.0
        find(fx["signals"], kind="ECHO", signal="impulse", rate=48000)["decay_ms"] = 3000.0
        playback["resampling"][0]["spur_db"] = -80.0
        playback["dither"][0]["dc_lsb"] = 0.0
        result = self.check(fx, playback)
        self.assertEqual(result.failures, [])
        self.assertEqual(len(result.changes), 4)

    def test_cpu_is_never_part_of_the_baseline(self):
        fx = copy.deepcopy(self.fx)
        for row in fx["cpu"]:
            row["p99_pct"] = 99.0
        self.assertNotIn("cpu", json.dumps(self.baseline["fx"]))
        self.assertEqual(self.check(fx).failures, [])

    def test_a_kind_that_stops_rendering_fails_and_a_new_parity_setting_is_noted(self):
        fx = copy.deepcopy(self.fx)
        fx["signals"] = [r for r in fx["signals"] if r["kind"] != "FILTER"]
        self.assertTrue(any("FILTER" in f and "no longer" in f for f in self.check(fx).failures))
        both = fx_report(parity=("off", "on"))
        result = self.check(both)
        self.assertEqual(result.failures, [])
        self.assertTrue(any("on" in n and "no baseline" in n for n in result.notes))

    def test_a_missing_playback_report_is_noted_not_failed(self):
        result = fx_sound_report.compare(fx_sound_report.baseline_from(self.fx, None), self.baseline)
        self.assertEqual(result.failures, [])
        self.assertTrue(any("playback" in n for n in result.notes))


class OutputTest(unittest.TestCase):
    def test_summary_has_every_section_and_the_parity_column_when_both_settings_exist(self):
        fx, playback = fx_report(), playback_report()
        result = fx_sound_report.compare(fx_sound_report.baseline_from(fx, playback),
                                         fx_sound_report.baseline_from(fx, playback))
        text = fx_sound_report.markdown(fx, playback, result, title="FX sound report")
        for heading in ("Beat FX at 48 kHz", "High rates", "Deck resampling", "Key lock",
                        "Recorder conversion", "Recorder resampler"):
            self.assertIn(heading, text)
        self.assertIn("| ECHO |", text)
        self.assertIn("no rekordbox parity switch", text)
        self.assertNotIn("| Parity |", text)
        both = fx_report(parity=("off", "on"))
        text = fx_sound_report.markdown(both, None, result, title="FX sound report")
        self.assertIn("Parity", text)
        self.assertIn("| ECHO | on |", text)

    def test_the_summary_names_each_kinds_worst_transient_over_its_steady_steps(self):
        fx = fx_report()
        row = find(fx["events"], kind="ECHO", event="off")
        row["step_db"], row["before_db"], row["settled_db"] = 20.0, 3.0, 1.0
        result = fx_sound_report.compare(fx_sound_report.baseline_from(fx, None),
                                         fx_sound_report.baseline_from(fx, None))
        text = fx_sound_report.markdown(fx, None, result)
        self.assertIn("Worst transient", text)
        echo = next(line for line in text.splitlines() if line.startswith("| ECHO |"))
        self.assertIn("off +17.0", echo)
        self.assertEqual(fx_sound_report.worst_transient(fx["events"], "ECHO", "off"), ("off", 17.0))

    def test_main_writes_the_baseline_then_passes_and_fails_with_exit_codes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            (tmp / "fx.json").write_text(json.dumps(fx))
            (tmp / "pb.json").write_text(json.dumps(playback))
            base = tmp / "baseline.json"
            args = ["--fx", str(tmp / "fx.json"), "--playback", str(tmp / "pb.json")]
            self.assertEqual(fx_sound_report.main(args + ["--write-baseline", str(base)]), 0)
            written = base.read_text()
            self.assertNotIn("p99", written)
            out = args + ["--baseline", str(base), "--json", str(tmp / "r.json"),
                          "--markdown", str(tmp / "r.md")]
            self.assertEqual(fx_sound_report.main(out), 0)
            self.assertIn("passed", (tmp / "r.md").read_text())
            find(fx["events"], kind="FILTER", event="on")["step_db"] = 30.0
            (tmp / "fx.json").write_text(json.dumps(fx))
            self.assertEqual(fx_sound_report.main(out), 1)
            self.assertIn("FAILED", (tmp / "r.md").read_text())
            report = json.loads((tmp / "r.json").read_text())
            self.assertEqual(len(report["gate"]["failures"]), 1)
            self.assertEqual(report["fx"]["schema"], "recordbox-fx-sound-v1")

    def test_a_combined_report_from_ci_regenerates_the_same_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            (tmp / "fx.json").write_text(json.dumps(fx))
            (tmp / "pb.json").write_text(json.dumps(playback))
            args = ["--fx", str(tmp / "fx.json"), "--playback", str(tmp / "pb.json")]
            self.assertEqual(fx_sound_report.main(args + ["--json", str(tmp / "ci.json")]), 0)
            self.assertEqual(fx_sound_report.main(args + ["--write-baseline", str(tmp / "a.json")]), 0)
            self.assertEqual(fx_sound_report.main(["--report", str(tmp / "ci.json"),
                                                   "--write-baseline", str(tmp / "b.json")]), 0)
            self.assertEqual((tmp / "a.json").read_text(), (tmp / "b.json").read_text())

    def test_a_wrong_schema_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "fx.json")
            path.write_text(json.dumps({"schema": "something-else"}))
            self.assertEqual(fx_sound_report.main(["--fx", str(path)]), 2)


if __name__ == "__main__":
    unittest.main()
