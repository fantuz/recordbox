import json
import math
import tempfile
import unittest
from pathlib import Path

import fx_ab_rekordbox as ab

RATE = 8000  # small, so the tests stay quick; the procedure uses 48 and 96 kHz


def delayed(samples, frames, gain_db):
    g = 10 ** (gain_db / 20)
    return [0.0] * frames + [s * g for s in samples]


def echo(samples, rate, seconds=0.5, feedback=0.5):
    out, d = list(samples), int(rate * seconds)
    for i in range(d, len(out)):
        out[i] += feedback * out[i - d]
    return out


class SignalTest(unittest.TestCase):
    def test_the_signal_and_its_timeline_are_reproducible(self):
        a, timeline = ab.make_signal(RATE)
        b, _ = ab.make_signal(RATE)
        self.assertEqual(a, b)
        self.assertEqual(len(a), int(timeline["beats"] * 60 / timeline["bpm"] * RATE))
        names = [s["name"] for s in timeline["sections"]]
        for name in ("marker", "impulse", "impulses", "sine", "sweep", "noise", "drums", "end_marker"):
            self.assertIn(name, names)
        ends = [(s["start_s"], s["end_s"]) for s in timeline["sections"]]
        self.assertEqual(ends, sorted(ends))
        self.assertTrue(all(e1 <= s2 for (_, e1), (s2, _) in zip(ends, ends[1:])), "sections overlap")
        self.assertLessEqual(max(abs(v) for v in a), 0.5)

    def test_the_cli_writes_a_24_bit_wav_and_a_timeline_with_its_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(ab.main(["signal", "--out", tmp, "--rate", "44100"]), 0)
            wav = Path(tmp, "fx-ab-signal-v1-44100.wav")
            timeline = json.loads(Path(tmp, "fx-ab-signal-v1-44100.json").read_text())
            rate, channels, data = ab.read_wav(wav)
            self.assertEqual((rate, len(channels)), (44100, 2))
            self.assertEqual(timeline["sha256"], ab.sha256(wav))
            self.assertEqual(timeline["format"], "recordbox-fx-ab-signal-v1")
            self.assertEqual(len(channels[0]), data)


    def test_float_and_extensible_wav_captures_are_read(self):
        import struct
        with tempfile.TemporaryDirectory() as tmp:
            values = [0.5, -0.25, 1.25, 0.0]
            data = struct.pack("<4f", *values)
            path = Path(tmp, "float.wav")
            fmt = struct.pack("<HHIIHH", 0xFFFE, 2, 48000, 48000 * 8, 8, 32) + struct.pack("<HHI", 22, 32, 3)
            fmt += struct.pack("<H", 3) + bytes(14)
            path.write_bytes(b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + len(data)) + b"WAVE"
                             + b"fmt " + struct.pack("<I", len(fmt)) + fmt
                             + b"data" + struct.pack("<I", len(data)) + data)
            rate, channels, frames = ab.read_wav(path)
            self.assertEqual((rate, frames), (48000, 2))
            self.assertEqual(channels, [[0.5, 1.25], [-0.25, 0.0]])

    def test_a_short_fmt_chunk_or_a_zero_block_align_is_a_clear_error_not_a_traceback(self):
        import struct

        def wav(fmt, data=b"\x00\x00\x00\x00"):
            return (b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + len(data)) + b"WAVE"
                    + b"fmt " + struct.pack("<I", len(fmt)) + fmt
                    + b"data" + struct.pack("<I", len(data)) + data)

        cases = {
            "short fmt": wav(struct.pack("<HHI", 1, 2, 48000)),
            "zero block align": wav(struct.pack("<HHIIHH", 1, 2, 48000, 0, 0, 16)),
            "zero channels": wav(struct.pack("<HHIIHH", 1, 0, 48000, 0, 4, 16)),
        }
        with tempfile.TemporaryDirectory() as tmp:
            for name, raw in cases.items():
                path = Path(tmp, name.replace(" ", "-") + ".wav")
                path.write_bytes(raw)
                with self.assertRaises(ab.CaptureError, msg=name) as caught:
                    ab.read_wav(path)
                self.assertIn(path.name, str(caught.exception))
            # Through the command line: an error line and exit 2.
            signal, timeline = ab.make_signal(RATE)
            Path(tmp, "timeline.json").write_text(json.dumps(timeline))
            Path(tmp, "dry.wav").write_bytes(cases["zero block align"])
            Path(tmp, "manifest.json").write_text(json.dumps({
                "format": "recordbox-fx-ab-capture-v1", "app": "rekordbox", "sample_rate_hz": RATE,
                "timeline": "timeline.json", "takes": [{"file": "dry.wav", "effect": None}]}))
            import contextlib
            import io
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                self.assertEqual(ab.main(["analyse", str(Path(tmp, "manifest.json"))]), 2)
            self.assertIn("error:", err.getvalue())
            self.assertIn("block", err.getvalue())


class AnalyseTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.signal, cls.timeline = ab.make_signal(RATE)
        cls.dry = delayed(cls.signal, 777, -3.0)

    def test_a_dry_take_is_aligned_and_gain_matched_and_reads_unity(self):
        take = ab.analyse_take(self.dry, RATE, self.timeline, self.signal)
        self.assertEqual(take["offset_frames"], 777)
        self.assertAlmostEqual(take["chain_gain_db"], -3.0, delta=0.05)
        self.assertEqual(take["drift_frames"], 0)
        sections = take["sections"]
        self.assertAlmostEqual(sections["sine"]["level_db"], 0.0, delta=0.05)
        self.assertLess(sections["sine"]["step_excess_db"], 1.0)
        self.assertIsNone(sections["noise"]["tail_cut_ms"])
        self.assertEqual(take["overs"], 0)

    def test_an_echo_shows_its_repeats_decay_and_tail(self):
        dry = ab.analyse_take(self.dry, RATE, self.timeline, self.signal)
        wet = delayed(echo(self.signal, RATE), 777, -3.0)
        take = ab.analyse_take(wet, RATE, self.timeline, self.signal, chain_gain_db=dry["chain_gain_db"])
        repeats = take["sections"]["impulse"]["repeats"]
        self.assertGreaterEqual(len(repeats), 4)
        gaps = [b["ms"] - a["ms"] for a, b in zip(repeats, repeats[1:])]
        for gap in gaps[:3]:
            self.assertAlmostEqual(gap, 500.0, delta=2.0)
        self.assertAlmostEqual(repeats[1]["db"] - repeats[0]["db"], -6.02, delta=0.3)
        self.assertGreater(take["sections"]["impulse"]["decay_ms"], 2500)
        self.assertGreater(take["sections"]["noise"]["tail_ms"], 1000)

    def test_a_click_in_the_sine_and_a_cut_tail_are_found(self):
        wet = echo(self.signal, RATE)
        sine = ab.section(self.timeline, "sine")
        at = int((sine["start_s"] + 2.0) * RATE)
        for i in range(at, int(sine["end_s"] * RATE)):
            wet[i] += 0.5
        noise = ab.section(self.timeline, "noise")
        cut = int((noise["end_s"] + 0.3) * RATE)
        for i in range(cut, int(noise["tail_end_s"] * RATE)):
            wet[i] = 0.0
        take = ab.analyse_take(delayed(wet, 100, 0.0), RATE, self.timeline, self.signal)
        self.assertGreater(take["sections"]["sine"]["step_excess_db"], 6.0)
        self.assertAlmostEqual(take["sections"]["sine"]["worst_step_s"], 2.0, delta=0.01)
        self.assertAlmostEqual(take["sections"]["noise"]["tail_cut_ms"], 300.0, delta=15.0)

    def test_the_sweep_band_response_reads_a_gain_change(self):
        quiet = [s * 0.5 for s in self.signal]
        take = ab.analyse_take(delayed(quiet, 0, 0.0), RATE, self.timeline, self.signal, chain_gain_db=0.0)
        bands = take["sections"]["sweep"]["bands_db"]
        self.assertGreater(len(bands), 10)
        for band in bands.values():
            self.assertAlmostEqual(band, -6.02, delta=0.3)


class OffTest(unittest.TestCase):
    def setUp(self):
        self.rate = 1000
        self.timeline = {"sections": [{"name": "noise", "end_s": 40}]}
        self.ref, self.cand = self.session("rekordbox"), self.session("recordbox")

    def session(self, app):
        manifest = ab.template(app, self.rate, off=True)
        manifest.update(audio_device="interface", driver="driver")
        manifest["capture"].update(route="loopback", recorder="recorder")
        session = dict(app=app, app_version=manifest["app_version"] or "0.12.0",
                       setup=manifest, takes=manifest["takes"], _aligned={})
        for take in session["takes"]:
            take["analysis"] = dict(overs=0, drift_frames=0, marker_gain_db=0, chain_gain_db=0)
            samples = [0.] * 42000
            if take["effect"]:
                samples[39000:41300] = [.1] * 2300
                if take.get("switching") == "manual":
                    take["off_ms"] = 40000
                    value = 0 if app == "rekordbox" else .01
                    samples[40000:41300] = [value] * 1300
            session["_aligned"][ab.take_key(take), take.get("parity")] = samples
        return session

    def measure(self):
        return ab.off_measurements(self.ref, self.cand, self.timeline, self.rate)

    def test_cut_and_released_tails_keep_their_own_controls(self):
        result = self.measure()
        for effect in ("ECHO", "REVERB"):
            pair = result[effect]
            self.assertEqual(pair["reference"]["manual"]["early_dbfs"], -300)
            self.assertEqual(pair["candidate"]["manual"]["late_dbfs"], -40)
            self.assertEqual(pair["candidate"]["steady"]["late_dbfs"], -20)
        report = dict(reference=dict(app="rekordbox", version="7.3.0"),
                      candidate=dict(app="recordbox", version="test"), rate=self.rate,
                      effects={}, off=result)
        self.assertIn("ECHO | candidate | 40000 | manual | -20.0 | -40.0", ab.markdown_compare(report))
        self.assertEqual(ab.take_key(dict(effect="ECHO", level_pct=50, switching="ramp")), "ECHO|50|ramp")

    def test_inconclusive_measurements_are_refused(self):
        for mutate in (
            lambda s: s["takes"].pop(0),
            lambda s: s["takes"].pop(),
            lambda s: s["takes"].append(s["takes"][-1]),
            lambda s: s["takes"][-1].update(off_ms=None),
            lambda s: s["takes"][-1].update(off_ms=39900),
            lambda s: s["takes"][1]["analysis"].update(overs=1),
            lambda s: s["takes"][0]["analysis"].update(drift_frames=None),
            lambda s: s["setup"].update(buffer_frames=512),
            lambda s: s["setup"]["capture"].update(route="other"),
            lambda s: s["_aligned"].update({("ECHO|50|manual", "off"): [0.] * 42000}),
            lambda s: s["_aligned"].update({("ECHO|50|manual", "off"): s["_aligned"]["ECHO|50", "off"]}),
        ):
            self.cand = self.session("recordbox")
            mutate(self.cand)
            with self.assertRaises(ab.CaptureError):
                self.measure()


class CompareTest(unittest.TestCase):
    def write_session(self, root, app, takes):
        root.mkdir()
        signal, timeline = ab.make_signal(RATE)
        (root / "timeline.json").write_text(json.dumps(timeline))
        manifest = {"format": "recordbox-fx-ab-capture-v1", "app": app, "app_version": "test",
                    "sample_rate_hz": RATE, "buffer_frames": 256, "timeline": "timeline.json",
                    "takes": []}
        for name, effect, samples in takes:
            ab.write_wav(root / f"{name}.wav", RATE, [samples, samples], bits=24)
            manifest["takes"].append({"file": f"{name}.wav", "effect": effect, "level_pct": 50})
        (root / "manifest.json").write_text(json.dumps(manifest))
        return root / "manifest.json", signal

    def test_identical_takes_null_and_different_effects_are_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            signal, _ = ab.make_signal(RATE)
            dry = delayed(signal, 50, -1.0)
            wet = delayed(echo(signal, RATE), 50, -1.0)
            other = delayed(echo(signal, RATE, feedback=0.3), 90, -2.0)
            ref, _ = self.write_session(Path(tmp, "rb"), "rekordbox",
                                        [("dry", None, dry), ("echo", "ECHO", wet)])
            same, _ = self.write_session(Path(tmp, "same"), "recordbox", [("dry", None, delayed(signal, 10, -2.0)), ("echo", "ECHO", delayed(echo(signal, RATE), 10, -2.0))])
            diff, _ = self.write_session(Path(tmp, "diff"), "recordbox", [("dry", None, delayed(signal, 90, -2.0)), ("echo", "ECHO", other)])
            result = ab.compare_sessions(ab.analyse_session(ref), ab.analyse_session(same))
            row = result["effects"]["ECHO|50"]
            self.assertLess(row["null_db"]["impulse"], -60.0)
            self.assertAlmostEqual(row["delta"]["noise_level_db"], 0.0, delta=0.1)
            result = ab.compare_sessions(ab.analyse_session(ref), ab.analyse_session(diff))
            row = result["effects"]["ECHO|50"]
            self.assertGreater(row["null_db"]["impulse"], -20.0)
            self.assertLess(row["delta"]["noise_level_db"], -0.5)
            out = Path(tmp, "out")
            self.assertEqual(ab.main(["compare", str(ref), str(diff), "--json", str(out) + ".json",
                                      "--markdown", str(out) + ".md"]), 0)
            text = Path(str(out) + ".md").read_text()
            self.assertIn("| ECHO 50 % |", text)
            self.assertIn("| dry |", text)
            self.assertIn("rekordbox", text)
            self.assertIn("dry", result["effects"])

    def test_aligned_takes_are_kept_as_compact_double_arrays(self):
        # A 60 s take at 48 kHz is 2.9 M samples: about 92 MB as a list of Python floats, 23 MB
        # as array("d"). Every take of a session is kept until the comparison.
        import array
        import sys
        with tempfile.TemporaryDirectory() as tmp:
            signal, _ = ab.make_signal(RATE)
            path, _ = self.write_session(Path(tmp, "rb"), "rekordbox",
                                         [("dry", None, delayed(signal, 50, -1.0)),
                                          ("echo", "ECHO", delayed(echo(signal, RATE), 50, -1.0))])
            session = ab.analyse_session(path)
            self.assertEqual(len(session["_aligned"]), 2)
            for aligned in session["_aligned"].values():
                self.assertIsInstance(aligned, array.array)
                self.assertEqual(aligned.typecode, "d")
                self.assertEqual(len(aligned), len(signal))
                self.assertLess(sys.getsizeof(aligned), 8 * len(signal) + 1024)

    def test_a_manifest_without_a_dry_take_or_with_a_wrong_format_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            signal, _ = ab.make_signal(RATE)
            path, _ = self.write_session(Path(tmp, "rb"), "rekordbox", [("echo", "ECHO", echo(signal, RATE))])
            with self.assertRaises(ab.CaptureError):
                ab.analyse_session(path)
            data = json.loads(path.read_text())
            data["format"] = "other"
            path.write_text(json.dumps(data))
            self.assertEqual(ab.main(["analyse", str(path)]), 2)


if __name__ == "__main__":
    unittest.main()
