import csv
import io
import struct
import tempfile
from pathlib import Path
import unittest
import wave

from compare_fx_levels import compare
from check_fx_level_takes import read_pair, validate_windows


def take(samples, rate=8_000):
    data = io.BytesIO()
    with wave.open(data, "wb") as wav:
        wav.setparams((1, 2, rate, 0, "NONE", "not compressed"))
        wav.writeframes(struct.pack(f"<{len(samples)}h", *samples))
    data.seek(0)
    return wave.open(data, "rb")


class FxLevelTests(unittest.TestCase):
    def run_compare(self, dry, wet, **options):
        with take(dry) as d, take(wet) as w:
            out = io.StringIO()
            compare(d, w, out, window_ms=10, **options)
            return list(csv.DictReader(io.StringIO(out.getvalue())))

    def test_reports_six_db_drop_and_separate_engagement_windows(self):
        rows = self.run_compare([8192] * 160, [4096] * 80 + [8192] * 80)
        self.assertEqual(rows[0]["wet_minus_dry_db"], "-6.021")
        self.assertEqual(rows[0]["wet_peak_dbfs"], "-18.062")
        self.assertEqual(rows[1]["offset_s"], "0.010000")
        self.assertEqual(rows[1]["wet_minus_dry_db"], "0.000")

    def test_silent_windows_do_not_claim_a_gain_change(self):
        rows = self.run_compare([0] * 80, [8192] * 80)
        self.assertEqual(rows[0]["dry_rms_dbfs"], "")
        self.assertEqual(rows[0]["wet_minus_dry_db"], "")

    def test_explicit_offset_and_short_final_window(self):
        rows = self.run_compare([8192] * 81, [0] * 8 + [8192] * 81,
                                dry_start=0, wet_start=8, frames=81)
        self.assertEqual([row["frames"] for row in rows], ["80", "1"])
        self.assertTrue(all(row["wet_minus_dry_db"] == "0.000" for row in rows))

    def test_level_matrix_confirms_quantized_takes_and_rejects_missing_or_changed_windows(self):
        with tempfile.TemporaryDirectory() as folder:
            dry, wet = Path(folder) / "dry.wav", Path(folder) / "wet.wav"
            for path, value in [(dry, 8192), (wet, 4096)]:
                with wave.open(str(path), "wb") as wav:
                    wav.setparams((2, 2, 48000, 0, "NONE", "not compressed"))
                    wav.writeframes(struct.pack("<hh", value, -value) * 48000)
            windows = read_pair(dry, wet)
        validate_windows(windows, [-6.0206] * 10)
        with self.assertRaisesRegex(ValueError, "ten"):
            validate_windows(windows[:-1], [-6.0206] * 10)
        with self.assertRaisesRegex(ValueError, "window 3"):
            validate_windows(windows, [-6.0206] * 3 + [0.0] * 7)
        windows[0]["wet_peak_dbfs"] = "nan"
        with self.assertRaisesRegex(ValueError, "peak"):
            validate_windows(windows, [-6.0206] * 10)

    def test_refuses_implicit_truncation_or_sample_rate_mismatch(self):
        with self.assertRaisesRegex(ValueError, "lengths differ"):
            self.run_compare([0] * 80, [0] * 79)
        with take([0] * 80) as dry, take([0] * 80, rate=16_000) as wet:
            with self.assertRaisesRegex(ValueError, "same sample rate"):
                compare(dry, wet, io.StringIO())


if __name__ == "__main__":
    unittest.main()
