import io
import unittest
from unittest.mock import patch

import analyze_frame_stats as analyzer


def capture(*rows):
    return io.StringIO(",".join(analyzer.COLUMNS) + "\n" + "\n".join(rows) + "\n")


class FrameStatsReportTests(unittest.TestCase):
    def test_steady_playback_only_and_separate_pointer_paths(self):
        groups, excluded = analyzer.collect(capture(
            "0,,0,1,0,,0,0",
            "1.2,1200,1,1,0,30,0,0",   # Startup is not a playing freeze.
            "1.234,34,1,1,0,30,0,0",
            "1.285,51,1,1,0,30,2,0",  # Window motion
            "1.325,40,1,1,0,30,0,2",  # Only a raw event
            "1.380,55,1,1,0,30,1,1",
            "1.540,160,1,1,2,30,0,0", # A gap spanning skipped writes
            "1.574,34,1,1,0,30,0,0",
            "1.645,71,1,1,0,0,0,0",  # Redraw rate switched to display rate
            "1.661,16,1,1,0,0,0,0",
            "1.678,17,1,0,0,0,0,0",  # Mode changed even at the same rate
            "1.696,18,1,0,0,0,0,0",
            "1.761,65,1,0,0,,0,0",   # No visible scheduled playback
            "1.770,9,1,0,0,0,0,0",   # First interval after being unscheduled
            "1.786,16,0,0,0,,0,0",
        ))
        self.assertEqual(groups, {
            (True, 30, "none"): [34, 34], (True, 30, "window"): [51],
            (True, 30, "raw"): [40], (True, 30, "window+raw"): [55],
            (True, 0, "none"): [16], (False, 0, "none"): [18],
        })
        self.assertEqual(excluded, {
            "no interval": 1, "idle/transport transition": 2, "dropped-row gap": 1,
            "redraw setting changed": 2, "no visible playback schedule": 2,
        })
        report = io.StringIO()
        analyzer.print_report(groups, excluded, 40, report)
        self.assertIn("pointer=window: n=1; p50/p95/p99/max 51.00/51.00/51.00/51.00 ms; >40 ms: 1/1",
                      report.getvalue())
        self.assertIn("pointer=raw: n=1; p50/p95/p99/max 40.00/40.00/40.00/40.00 ms; >40 ms: 0/1",
                      report.getvalue())
        self.assertNotIn("1200", report.getvalue())

    def test_csv_quoting_and_future_optional_columns(self):
        stream = io.StringIO(",".join(analyzer.COLUMNS) + ",slowest_step,master_nonfinite_samples\n"
                             '0,,1,0,0,30,0,0,"step(a, ""b"")",0\n'
                             '0.034,34,1,0,0,30,1,0,"step(a, ""b"")",3\n')
        groups, _ = analyzer.collect(stream)
        self.assertEqual(groups, {(False, 30, "window"): [34.0]})

    def test_refuses_bad_or_missing_columns_and_malformed_rows(self):
        with self.assertRaisesRegex(ValueError, "missing frame-stats columns"):
            analyzer.collect(io.StringIO("t_s,interval_ms\n0,1\n"))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            analyzer.collect(io.StringIO(",".join(analyzer.COLUMNS) + ",t_s\n"))
        for row, error in [
            ("0,NaN,1,1,0,30,0,0", "finite"),
            ("0,34,1,1,0,30,-1,0", "non-negative"),
            ("0,34,yes,1,0,30,0,0", "must be 0 or 1"),
            ("0,34,1,1,0,30,0", "incomplete"),
            ("0.2,34,1,1,0,30,0,0", "backwards"),
        ]:
            with self.subTest(row=row), self.assertRaisesRegex(ValueError, "CSV line 3: .*" + error):
                analyzer.collect(capture("0.5,,1,1,0,30,0,0", row))

    def test_capture_limit_does_not_publish_a_biased_partial_report(self):
        with patch.object(analyzer, "MAX_ROWS", 1), self.assertRaisesRegex(ValueError, "exceeds"):
            analyzer.collect(capture("0,,1,1,0,30,0,0", "0.034,34,1,1,0,30,0,0"))

    def test_empty_capture_prints_no_comparable_intervals(self):
        report = io.StringIO()
        analyzer.print_report(*analyzer.collect(capture()), 40, report)
        self.assertIn("No comparable intervals.", report.getvalue())


if __name__ == "__main__":
    unittest.main()
