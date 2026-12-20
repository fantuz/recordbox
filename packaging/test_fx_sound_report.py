import contextlib
import copy
import io
import json
import tempfile
import unittest
from pathlib import Path

import fx_sound_report

EVENT_NAMES = ("on", "level", "time", "knob", "bypass_in", "bypass_out", "off")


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
            for event in EVENT_NAMES:
                applied = not (kind == "FILTER" and event == "knob")
                value = lambda v: v if applied else None
                events.append({
                    "kind": kind, "parity": p, "rate": 48000, "event": event, "applied": applied,
                    "step_db": value(2.0), "before_db": value(0.0), "settled_db": value(1.0),
                    "crest_db": value(4.0), "before_crest_db": value(3.01),
                    "settled_crest_db": value(3.5),
                })
            renders.append({"kind": kind, "parity": p, "finite": True, "peak_dbfs": -10.0, "overs": 0})
            for rate in (48000, 192000):
                cpu.append({"kind": kind, "parity": p, "rate": rate, "block_frames": 512,
                            "p50_us": 50.0, "p99_us": 80.0, "max_us": 120.0,
                            "p50_pct": 0.47, "p99_pct": 0.75, "max_pct": 1.12})
    return {
        "schema": "recordbox-fx-sound-v2", "parity_switch": len(parity) > 1, "parity": list(parity),
        "rate": 48000, "high_rates": [96000, 192000],
        "settings": {"level": 0.55, "bpm": 120.0, "block_frames": 256, "cpu_block_frames": 512,
                     "drop_db": 40.0, "carrier_hz": 440.0, "carrier_dbfs": -12.04,
                     "release_window_ms": 3000.0, "texture_ms": 500.0, "crest_window_ms": 5.0},
        "dry": [{"rate": 48000, "signal": "noise", "peak_dbfs": -8.0, "rms_dbfs": -26.6,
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


def run(args):
    """main(args) with its output captured: (exit code, stdout + stderr)."""
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        code = fx_sound_report.main(args)
    return code, out.getvalue()


class GateTest(unittest.TestCase):
    def setUp(self):
        self.fx, self.playback = fx_report(), playback_report()
        self.baseline = fx_sound_report.baseline_from(self.fx, self.playback)

    def check(self, fx=None, playback=None):
        return fx_sound_report.compare(
            fx_sound_report.baseline_from(fx or self.fx, playback or self.playback), self.baseline)

    def test_an_unchanged_report_passes_with_nothing_to_say(self):
        result = self.check()
        self.assertEqual((result.failures, result.changes, result.notes, result.improved),
                         ([], [], [], []))

    def test_the_baseline_keeps_every_step_and_crest_figure_of_an_event(self):
        entry = self.baseline["fx"]["events"]["ECHO|off|off"]
        self.assertEqual(set(entry), {"step_db", "before_db", "settled_db", "crest_db",
                                      "before_crest_db", "settled_crest_db"})
        self.assertNotIn("FILTER|off|knob", self.baseline["fx"]["events"], "not applied")

    def test_a_spikier_event_fails_beyond_the_tolerance_only(self):
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="off")["crest_db"] = 4.0 + 1.4
        self.assertEqual(self.check(fx).failures, [])
        find(fx["events"], kind="ECHO", event="off")["crest_db"] = 4.0 + 3.0
        failures = self.check(fx).failures
        self.assertEqual(len(failures), 1)
        self.assertIn("ECHO|off|off", failures[0])
        for window in ("before_crest_db", "settled_crest_db"):
            fx = copy.deepcopy(self.fx)
            find(fx["events"], kind="FILTER", event="level")[window] += 3.0
            self.assertEqual(len(self.check(fx).failures), 1, window)

    def test_scenario_1_a_new_hard_cut_of_the_echo_tail_at_off_fails_and_its_step_move_is_listed(self):
        # The echo's own repeats make big steps before OFF (21.8 dB over the carrier), so the
        # cut's step (5.0 -> 18 dB) stays below them. Against the steps around it, the cut
        # stands out whatever the level: the crest rises.
        row = find(self.fx["events"], kind="ECHO", event="off")
        row.update(step_db=5.0, before_db=21.8, settled_db=0.0,
                   crest_db=4.2, before_crest_db=4.0, settled_crest_db=3.01)
        self.baseline = fx_sound_report.baseline_from(self.fx, self.playback)
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="off").update(step_db=18.0, crest_db=22.5)
        result = self.check(fx)
        self.assertEqual(len(result.failures), 1, result.failures)
        self.assertIn("ECHO|off|off", result.failures[0])
        self.assertTrue(any("ECHO|off|off step_db: 5 -> 18" in c for c in result.changes),
                        result.changes)

    def test_scenario_2_a_steady_zipper_fails_although_the_steps_around_it_rise_too(self):
        # Every FILTER step +12 dB, the steady windows too: the old gate saw no event standing
        # out. A zipper's steps are spiky against the carrier's, in every window.
        fx = copy.deepcopy(self.fx)
        for row in fx["events"]:
            if row["kind"] == "FILTER" and row["applied"]:
                for name in ("step_db", "before_db", "settled_db"):
                    row[name] += 12.0
                for name in ("crest_db", "before_crest_db", "settled_crest_db"):
                    row[name] = 14.0
        result = self.check(fx)
        applied = [e for e in EVENT_NAMES if e != "knob"]
        for event in applied:
            self.assertTrue(any(f"FILTER|off|{event} " in f for f in result.failures), event)
            for name in ("step_db", "before_db", "settled_db"):
                self.assertTrue(any(f"FILTER|off|{event} {name}:" in c for c in result.changes),
                                (event, name))
        self.assertFalse(any("ECHO" in f for f in result.failures))

    def test_a_louder_effect_is_a_level_change_listed_but_not_failed(self):
        # Louder echo repeats raise every step with the level; the crest doesn't move.
        fx = copy.deepcopy(self.fx)
        for row in fx["events"]:
            if row["kind"] == "ECHO":
                for name in ("step_db", "before_db", "settled_db"):
                    row[name] += 6.0
        result = self.check(fx)
        self.assertEqual(result.failures, [])
        self.assertEqual(len([c for c in result.changes if c.startswith("fx events ECHO")]), 3 * 7)

    def test_every_step_move_over_the_tolerance_is_listed(self):
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="time")["step_db"] = 2.0 + 1.4
        self.assertEqual(self.check(fx).changes, [])
        find(fx["events"], kind="ECHO", event="time")["step_db"] = 2.0 - 1.6
        find(fx["events"], kind="ECHO", event="level")["settled_db"] = 1.0 + 1.6
        changes = self.check(fx).changes
        self.assertEqual(len(changes), 2, changes)
        self.assertTrue(any("ECHO|off|time step_db: 2 -> 0.4" in c for c in changes), changes)

    def test_a_cleaner_event_passes_and_is_noted_as_an_improvement(self):
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="on")["crest_db"] = 4.0 - 1.6
        result = self.check(fx)
        self.assertEqual(result.failures, [])
        self.assertEqual(len(result.improved), 1)
        self.assertIn("ECHO|off|on", result.improved[0])

    def test_a_silent_window_counts_as_a_clean_sine(self):
        row = find(self.fx["events"], kind="ECHO", event="off")
        row["before_crest_db"] = None
        self.baseline = fx_sound_report.baseline_from(self.fx, self.playback)
        fx = copy.deepcopy(self.fx)
        find(fx["events"], kind="ECHO", event="off")["before_crest_db"] = 3.5
        self.assertEqual(self.check(fx).failures, [])
        find(fx["events"], kind="ECHO", event="off")["before_crest_db"] = 9.0
        self.assertEqual(len(self.check(fx).failures), 1)

    def test_any_new_over_fails_even_at_the_same_peak(self):
        row = find(self.fx["events_renders"], kind="ECHO")
        row.update(overs=264, peak_dbfs=0.31)
        self.baseline = fx_sound_report.baseline_from(self.fx, self.playback)
        for overs in (265, 5000):
            fx = copy.deepcopy(self.fx)
            find(fx["events_renders"], kind="ECHO")["overs"] = overs
            failures = self.check(fx).failures
            self.assertEqual(len(failures), 1, overs)
            self.assertIn("overs", failures[0])
        fx = copy.deepcopy(self.fx)
        sweep = find(fx["signals"], kind="FILTER", signal="sweep", rate=48000)
        sweep["overs"] = 1
        self.assertTrue(any("FILTER" in f and "overs" in f for f in self.check(fx).failures))
        fx = copy.deepcopy(self.fx)
        find(fx["events_renders"], kind="ECHO")["overs"] = 200
        result = self.check(fx)
        self.assertEqual(result.failures, [])
        self.assertTrue(any("overs" in i and "264" in i for i in result.improved), result.improved)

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

    def test_a_section_the_baseline_lacks_or_holds_as_null_fails(self):
        now = fx_sound_report.baseline_from(self.fx, self.playback)
        for top in ("fx", "playback"):
            for base in ({**self.baseline, top: None},
                         {k: v for k, v in self.baseline.items() if k != top}):
                failures = fx_sound_report.compare(now, base).failures
                self.assertEqual(len(failures), 1, (top, failures))
                self.assertIn(top, failures[0])
        base = copy.deepcopy(self.baseline)
        del base["fx"]["events"]
        del base["playback"]["keylock"]
        failures = fx_sound_report.compare(now, base).failures
        self.assertTrue(any("events" in f for f in failures), failures)
        self.assertTrue(any("keylock" in f for f in failures), failures)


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
        self.assertIn("3000 ms", text, "the measured release window")
        self.assertNotIn("| Parity |", text)
        both = fx_report(parity=("off", "on"))
        text = fx_sound_report.markdown(both, None, result, title="FX sound report")
        self.assertIn("Parity", text)
        self.assertIn("| ECHO | on |", text)

    def test_the_worst_transient_is_measured_against_the_effects_own_texture(self):
        fx = fx_report()
        # OFF: the effect's texture is before it, even when what follows is spikier.
        find(fx["events"], kind="ECHO", event="off").update(
            crest_db=20.0, before_crest_db=3.0, settled_crest_db=19.0)
        # ON: the texture is after it; the dry carrier before it doesn't count.
        find(fx["events"], kind="ECHO", event="on").update(
            crest_db=10.0, before_crest_db=3.01, settled_crest_db=9.0)
        self.assertEqual(fx_sound_report.worst_transient(fx["events"], "ECHO", "off"), ("off", 17.0))
        self.assertEqual(fx_sound_report.excess(find(fx["events"], kind="ECHO", event="on")), 1.0)
        result = fx_sound_report.compare(fx_sound_report.baseline_from(fx, None),
                                         fx_sound_report.baseline_from(fx, None))
        text = fx_sound_report.markdown(fx, None, result)
        self.assertIn("Worst transient", text)
        echo = next(line for line in text.splitlines() if line.startswith("| ECHO |"))
        self.assertIn("off +17.0", echo)

    def test_the_summary_lists_improvements_to_lock_in(self):
        fx = fx_report()
        base = fx_sound_report.baseline_from(fx, None)
        find(fx["events"], kind="FILTER", event="off")["crest_db"] = 1.0
        result = fx_sound_report.compare(fx_sound_report.baseline_from(fx, None), base)
        text = fx_sound_report.markdown(fx, None, result)
        self.assertIn("improved", text)
        self.assertIn("FILTER|off|off", text)
        self.assertIn("--write-baseline", text)

    def write_reports(self, tmp, fx, playback):
        (tmp / "fx.json").write_text(json.dumps(fx))
        (tmp / "pb.json").write_text(json.dumps(playback))
        return ["--fx", str(tmp / "fx.json"), "--playback", str(tmp / "pb.json")]

    def test_main_writes_the_baseline_then_passes_and_fails_with_exit_codes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            args = self.write_reports(tmp, fx, playback)
            base = tmp / "baseline.json"
            self.assertEqual(run(args + ["--write-baseline", str(base)])[0], 0)
            written = base.read_text()
            self.assertNotIn("p99", written)
            out = args + ["--baseline", str(base), "--json", str(tmp / "r.json"),
                          "--markdown", str(tmp / "r.md")]
            self.assertEqual(run(out)[0], 0)
            self.assertIn("passed", (tmp / "r.md").read_text())
            find(fx["events"], kind="FILTER", event="on")["crest_db"] = 30.0
            self.write_reports(tmp, fx, playback)
            code, text = run(out)
            self.assertEqual(code, 1)
            self.assertIn("REGRESSION", text)
            self.assertIn("FAILED", (tmp / "r.md").read_text())
            report = json.loads((tmp / "r.json").read_text())
            self.assertEqual(len(report["gate"]["failures"]), 1)
            self.assertEqual(report["fx"]["schema"], "recordbox-fx-sound-v2")

    def test_rewriting_the_baseline_refuses_to_bless_a_regression_unless_accepted(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            args = self.write_reports(tmp, fx, playback)
            base = tmp / "baseline.json"
            self.assertEqual(run(args + ["--write-baseline", str(base)])[0], 0)
            before = base.read_text()
            find(fx["events"], kind="ECHO", event="off")["crest_db"] = 23.0
            find(fx["events_renders"], kind="FILTER")["overs"] = 5
            self.write_reports(tmp, fx, playback)
            code, text = run(args + ["--write-baseline", str(base)])
            self.assertEqual(code, 1)
            self.assertEqual(base.read_text(), before, "nothing written")
            self.assertIn("ECHO|off|off", text)
            self.assertIn("overs", text)
            self.assertIn("--accept-regressions", text)
            code, text = run(args + ["--write-baseline", str(base), "--accept-regressions"])
            self.assertEqual(code, 0)
            self.assertIn("BLESSING", text)
            self.assertIn("ECHO|off|off", text)
            self.assertEqual(json.loads(base.read_text())["fx"]["events"]["ECHO|off|off"]["crest_db"], 23.0)

    def test_rewriting_the_baseline_tightens_improvements_so_they_cannot_regress_unnoticed(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            find(fx["events"], kind="ECHO", event="off")["crest_db"] = 23.0
            args = self.write_reports(tmp, fx, playback)
            base = tmp / "baseline.json"
            self.assertEqual(run(args + ["--write-baseline", str(base)])[0], 0)
            find(fx["events"], kind="ECHO", event="off")["crest_db"] = 4.0  # fixed
            self.write_reports(tmp, fx, playback)
            code, text = run(args + ["--baseline", str(base)])
            self.assertEqual(code, 0)
            self.assertIn("IMPROVED", text)
            code, text = run(args + ["--write-baseline", str(base)])
            self.assertEqual(code, 0)
            self.assertIn("TIGHTENED", text)
            self.assertIn("ECHO|off|off", text)
            find(fx["events"], kind="ECHO", event="off")["crest_db"] = 23.0  # back again
            self.write_reports(tmp, fx, playback)
            self.assertEqual(run(args + ["--baseline", str(base)])[0], 1)

    def test_rewriting_the_baseline_keeps_a_section_the_reports_do_not_cover(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            fx, playback = fx_report(), playback_report()
            args = self.write_reports(tmp, fx, playback)
            base = tmp / "baseline.json"
            self.assertEqual(run(args + ["--write-baseline", str(base)])[0], 0)
            code, text = run(["--fx", str(tmp / "fx.json"), "--write-baseline", str(base)])
            self.assertEqual(code, 0)
            self.assertIn("playback", text)
            self.assertIsNotNone(json.loads(base.read_text())["playback"])

    def test_rewriting_the_baseline_adds_a_section_it_lacked_without_the_flag(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            args = self.write_reports(tmp, fx_report(), playback_report())
            base = tmp / "baseline.json"
            self.assertEqual(run(["--fx", str(tmp / "fx.json"), "--write-baseline", str(base)])[0], 0)
            self.assertIsNone(json.loads(base.read_text())["playback"])
            self.assertEqual(run(args + ["--baseline", str(base)])[0], 1, "the gate fails on it")
            code, text = run(args + ["--write-baseline", str(base)])
            self.assertEqual(code, 0, text)
            self.assertIn("added playback", text)
            self.assertEqual(run(args + ["--baseline", str(base)])[0], 0)

    def test_replacing_an_unreadable_or_older_baseline_needs_the_flag(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            args = self.write_reports(tmp, fx_report(), playback_report())
            base = tmp / "baseline.json"
            base.write_text(json.dumps({"schema": "recordbox-sound-baseline-v1", "fx": None,
                                        "playback": None}))
            code, text = run(args + ["--write-baseline", str(base)])
            self.assertEqual(code, 2)
            self.assertIn("--accept-regressions", text)
            self.assertIn("v1", base.read_text())
            self.assertEqual(run(args + ["--write-baseline", str(base), "--accept-regressions"])[0], 0)
            self.assertIn("v2", base.read_text())

    def test_the_gate_writes_the_combined_report_even_when_the_baseline_is_unusable(self):
        # CI uploads sound-report.json; the documented way to regenerate a baseline reads it.
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            args = self.write_reports(tmp, fx_report(), playback_report())
            base = tmp / "baseline.json"
            base.write_text(json.dumps({"schema": "recordbox-sound-baseline-v1"}))
            code, text = run(args + ["--baseline", str(base), "--json", str(tmp / "ci.json"),
                                     "--markdown", str(tmp / "ci.md")])
            self.assertEqual(code, 2)
            self.assertIn("baseline", text)
            report = json.loads((tmp / "ci.json").read_text())
            self.assertEqual(report["fx"]["schema"], "recordbox-fx-sound-v2")
            self.assertTrue(report["gate"]["failures"])
            self.assertIn("FAILED", (tmp / "ci.md").read_text())
            self.assertEqual(run(["--report", str(tmp / "ci.json"), "--write-baseline",
                                  str(tmp / "new.json")])[0], 0)

    def test_a_combined_report_from_ci_regenerates_the_same_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            args = self.write_reports(tmp, fx_report(), playback_report())
            self.assertEqual(run(args + ["--json", str(tmp / "ci.json")])[0], 0)
            self.assertEqual(run(args + ["--write-baseline", str(tmp / "a.json")])[0], 0)
            self.assertEqual(run(["--report", str(tmp / "ci.json"),
                                  "--write-baseline", str(tmp / "b.json")])[0], 0)
            self.assertEqual((tmp / "a.json").read_text(), (tmp / "b.json").read_text())

    def test_a_ci_job_log_regenerates_the_same_baseline_as_the_artifact(self):
        # The CI step prints sound-report.json gzipped and base64-encoded between markers, so
        # a baseline can be regenerated from the job log when the artifact can't be fetched.
        import base64
        import gzip
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            args = self.write_reports(tmp, fx_report(), playback_report())
            self.assertEqual(run(args + ["--json", str(tmp / "ci.json"),
                                         "--write-baseline", str(tmp / "a.json")])[0], 0)
            self.assertEqual(run(args + ["--json", str(tmp / "ci.json")])[0], 0)
            blob = base64.b64encode(gzip.compress((tmp / "ci.json").read_bytes())).decode()
            lines = [blob[i:i + 120] for i in range(0, len(blob), 120)]
            body = [fx_sound_report.LOG_BEGIN] + lines + [fx_sound_report.LOG_END]
            # The raw job log prefixes a timestamp; `gh run view --log` adds job and step too.
            raw = ["2026-12-19T21:47:33.0000000Z running"] + [f"2026-12-19T21:47:33.1000000Z {l}" for l in body]
            view = [f"Tests and lint report\tFX sound report\t2026-12-19T21:47:33.1Z {l}" for l in body]
            for name, log in (("raw.log", raw), ("view.log", view)):
                (tmp / name).write_text("\n".join(log) + "\n")
                out = tmp / f"{name}.json"
                code, text = run(["--report", str(tmp / name), "--write-baseline", str(out)])
                self.assertEqual(code, 0, text)
                self.assertEqual(out.read_text(), (tmp / "a.json").read_text(), name)
            (tmp / "cut.log").write_text("\n".join(raw[:-3]) + "\n")
            self.assertEqual(run(["--report", str(tmp / "cut.log"), "--write-baseline",
                                  str(tmp / "c.json")])[0], 2)
            (tmp / "none.log").write_text("2026-12-19T21:47:33Z nothing here\n")
            code, text = run(["--report", str(tmp / "none.log")])
            self.assertEqual(code, 2)
            self.assertIn(fx_sound_report.LOG_BEGIN, text)

    def test_a_wrong_schema_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "fx.json")
            path.write_text(json.dumps({"schema": "something-else"}))
            self.assertEqual(run(["--fx", str(path)])[0], 2)
            path.write_text(json.dumps({**fx_report(), "schema": "recordbox-fx-sound-v1"}))
            self.assertEqual(run(["--fx", str(path)])[0], 2)


if __name__ == "__main__":
    unittest.main()
