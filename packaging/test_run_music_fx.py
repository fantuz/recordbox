import copy
import tempfile
from pathlib import Path
import unittest
import wave

from check_fx_level_takes import read_pair, validate_windows
from run_music_fx import check_change, compare_case, fixtures, generated_fixtures, index, measurements, TRACKS


def example():
    return {"track": "strings", "start_s": 6, "effect": "SpiralDown",
            "target": "master", "sample_rate": 44100, "block_frames": 128, "level_percent": 75,
            "output": {"wet_peak_dbfs": -14, "bypass_peak_dbfs": -12,
                       "rms_delta_db_100ms": [-3.0] * 30, "settled_delta_db": -3.0}}


class MusicComparisonTests(unittest.TestCase):
    def test_preserves_intentional_loss_and_detects_an_additional_drop(self):
        old = example()
        check_change(compare_case(old, old, "output"))
        for field in ("rms_delta_db_100ms", "settled_delta_db", "bypass_peak_dbfs"):
            new = copy.deepcopy(old)
            if field == "rms_delta_db_100ms":
                new["output"][field][0] -= 1
            else:
                new["output"][field] -= 1
            with self.assertRaisesRegex(ValueError, "loss"):
                check_change(compare_case(old, new, "output"))

    def test_rejects_wrong_revision_partial_matrix_and_invalid_levels(self):
        with self.assertRaisesRegex(ValueError, "version"):
            index({"version": "0.11.3", "cases": []}, "0.11.2")
        with self.assertRaisesRegex(ValueError, "Missing"):
            index({"version": "0.11.2", "cases": [example()] * 900}, "0.11.2")
        for value in (None, float("nan"), float("inf")):
            row = example()
            row["output"]["rms_delta_db_100ms"][2] = value
            with self.assertRaisesRegex(ValueError, "Invalid"):
                measurements(row, "output")

    def test_refuses_an_unverified_recording(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / TRACKS["strings"][0]).write_bytes(b"different")
            with self.assertRaisesRegex(ValueError, "fixture"):
                fixtures(root, root)
            self.assertFalse((root / "strings.ogg").exists())

    def test_generated_inputs_have_dry_signal_through_the_measurement_windows(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            generated_fixtures(root)
            self.assertEqual({path.name for path in root.iterdir()}, {"strings.wav", "vibe.wav"})
            for track, (_, _, start) in TRACKS.items():
                path = root / f"{track}.wav"
                with wave.open(str(path), "rb") as fixture:
                    self.assertEqual((fixture.getnchannels(), fixture.getsampwidth(), fixture.getframerate()),
                                     (2, 2, 44100))
                    self.assertEqual(fixture.getnframes(), (start + 4) * 44100)
                rows = read_pair(path, path, rate=44100, seconds=start + 4)
                validate_windows(rows, [0.0] * ((start + 4) * 10), rate=44100, seconds=start + 4)

    def test_44100_pcm_checks_every_window_including_the_last(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "music.wav"
            with wave.open(str(file), "wb") as wav:
                wav.setparams((2, 2, 44100, 0, "NONE", "not compressed"))
                wav.writeframes(bytes([0, 16, 0, 8]) * 132300)
            rows = read_pair(file, file, rate=44100, seconds=3)
            validate_windows(rows, [0.0] * 30, rate=44100, seconds=3)
            with self.assertRaisesRegex(ValueError, "window 29"):
                validate_windows(rows, [0.0] * 29 + [-0.75], rate=44100, seconds=3)
