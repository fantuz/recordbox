from collections import defaultdict
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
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

    def test_gap_spacing_never_bridges_dropped_rows_pointer_or_transport_changes(self):
        spacing = defaultdict(list)
        analyzer.collect(capture(
            "0,,1,1,0,0,0,0",
            ".050,50,1,1,0,0,0,0",
            ".167,16,1,1,0,0,0,0",
            ".217,50,1,1,0,0,0,0",  # 167 ms spacing
            ".334,16,1,1,0,0,0,0",
            ".384,50,1,1,0,0,0,0",  # 167 ms spacing
            ".434,50,1,1,0,0,2,0",
            ".484,50,1,1,0,0,0,0",  # A changed condition starts a new run.
            ".634,150,1,1,1,0,0,0",
            ".684,50,1,1,0,0,0,0",
            ".734,50,0,1,0,0,0,0",
            ".784,50,1,1,0,0,0,0",
            ".834,50,1,1,0,0,0,0",
        ), gap_spacing=spacing)
        report = io.StringIO()
        analyzer.print_gap_spacing(spacing, 40, report)
        self.assertIn("not presentation timing", report.getvalue())
        self.assertIn("pointer=none: n=2; min/p50/p95/max 167.00/167.00/167.00/167.00 ms", report.getvalue())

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

    def test_comparison_only_diffs_matched_well_sampled_conditions(self):
        before = ({(True, 30, "none"): [34, 34, 70], (True, 30, "raw"): [40],
                   (False, 0, "window"): [40, 50]}, {"dropped-row gap": 1})
        after = ({(True, 30, "none"): [33, 33, 34], (True, 30, "raw"): [33, 34],
                  (True, 0, "window"): [5, 6]}, {})
        report = io.StringIO()
        analyzer.print_comparison(before, after, 40, 2, report)
        text = report.getvalue()
        self.assertIn("pointer=none: n=3->3; p95 70.00->34.00 ms (-36.00 ms)", text)
        self.assertIn("33.3%->0.0% (-33.3 pp)", text)
        self.assertIn("pointer=raw: insufficient samples", text)
        self.assertEqual(text.count(": unmatched"), 2)
        self.assertIn("Excluded baseline: dropped-row gap: 1", text)
        self.assertIn("Excluded candidate: none", text)

    def test_comparison_cli_accepts_two_captures_and_preserves_one_file_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            baseline = Path(directory) / "before café.csv"
            candidate = Path(directory) / "after café.csv"
            baseline.write_text(capture("0,,1,1,0,30,0,0", ".060,60,1,1,0,30,0,0").getvalue(), encoding="utf-8")
            candidate.write_text(capture("0,,1,1,0,30,0,0", ".033,33,1,1,0,30,0,0").getvalue(), encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(candidate)]
            compared = subprocess.run(
                [*command, "--baseline", str(baseline), "--min-group-rows", "1"],
                check=True, capture_output=True, encoding="utf-8",
            )
            self.assertIn("60.00->33.00 ms", compared.stdout)
            one = subprocess.run(command, check=True, capture_output=True, encoding="utf-8")
            self.assertIn("p50/p95/p99/max 33.00/33.00/33.00/33.00", one.stdout)
            self.assertNotIn("Baseline", one.stdout)

    def test_json_cli_exposes_matched_groups_without_paths_or_raw_rows(self):
        before = capture("0,,1,1,0,0,0,0", ".060,60,1,1,0,0,0,0", ".120,60,1,1,0,0,0,0",
                         ".150,30,1,1,0,0,0,1", ".200,50,1,1,2,0,0,0").getvalue()
        after = capture("0,,1,1,0,0,0,0", ".035,35,1,1,0,0,0,0", ".085,50,1,1,0,0,0,0",
                        ".135,50,1,1,0,0,0,0", ".155,20,1,1,0,0,0,1",
                        ".175,20,1,1,0,0,0,1", ".195,20,1,1,0,0,1,0").getvalue()
        with tempfile.TemporaryDirectory() as directory:
            baseline = Path(directory) / "private baseline.csv"
            candidate = Path(directory) / "private candidate.csv"
            baseline.write_text(before, encoding="utf-8")
            candidate.write_text(after, encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(candidate), "--json", "--gap-spacing"]
            result = subprocess.run([*command, "--baseline", str(baseline), "--min-group-rows", "2"],
                                    check=True, capture_output=True, encoding="utf-8")
            self.assertNotIn("private", result.stdout)
            report = json.loads(result.stdout)
            self.assertEqual(report["schema_version"], 1)
            self.assertEqual(report["measurement"], "app_update_interval_ms")
            self.assertIs(report["pointer_activity_is_observational"], True)
            self.assertEqual(report["baseline"]["excluded"], {"dropped-row gap": 1, "no interval": 1})
            rows = {row["pointer_activity"]: row for row in report["comparison"]}
            self.assertEqual(rows["none"]["p95_delta_ms"], -10)
            self.assertIsNone(rows["none"]["redraw_fps"])
            self.assertEqual(rows["raw"]["status"], "insufficient_samples")
            self.assertEqual(rows["window"]["status"], "unmatched")
            self.assertNotIn("p95_delta_ms", rows["raw"])
            self.assertAlmostEqual(report["gap_spacing"][0]["p50_ms"], 50)
            single = json.loads(subprocess.run(command, check=True, capture_output=True, encoding="utf-8").stdout)
            self.assertNotIn("comparison", single)

    @staticmethod
    def save_capture(*rows):
        header = ",".join(analyzer.COLUMNS + analyzer.ANALYSIS_COLUMNS)
        return io.StringIO(header + "\n" + "\n".join(rows) + "\n")

    def test_analysis_saves_pair_with_the_next_valid_update_only(self):
        saves = analyzer.AnalysisSaves()
        analyzer.collect(self.save_capture(
            "0,,1,1,0,30,0,0,1,58,52",
            ".070,70,1,1,0,30,0,0,0,0,",
            ".090,20,1,1,0,30,0,0,2,18,",
            ".220,130,1,1,2,30,0,0,1,8,3",
            ".253,33,1,1,0,30,0,2,0,0,",
            ".286,33,1,1,0,30,0,2,1,4,0",
        ), analysis_saves=saves)
        report = saves.report(40)
        self.assertEqual(report["phase"], "interval_following_update")
        self.assertIs(report["association_not_causation"], True)
        self.assertEqual(report["save_attempts"], 5)
        self.assertEqual(report["updates_with_save_attempts"], 4)
        self.assertEqual(report["max_reported_save_ms"], 58)
        self.assertEqual(report["max_reported_commit_ms"], 52)
        self.assertEqual(report["unpaired_save_updates"], {
            "dropped-row gap": 1, "pointer activity changed": 1, "no following update": 1,
        })
        steady = {row["following_save_update"]: row for row in report["groups"]
                  if row["pointer_activity"] == "none"}
        self.assertEqual((steady[True]["intervals"], steady[True]["max_ms"], steady[True]["long_gaps"]), (1, 70, 1))
        self.assertEqual((steady[False]["intervals"], steady[False]["max_ms"]), (1, 20))

    def test_analysis_saves_reject_missing_malformed_and_misplaced_data(self):
        args = {"analysis_saves": analyzer.AnalysisSaves()}
        with self.assertRaisesRegex(ValueError, "missing frame-stats columns"):
            analyzer.collect(capture("0,,1,1,0,30,0,0"), **args)
        for suffix, error in [("1,NaN,", "finite"), ("0,1,", "without a save"),
                              ("0,0,5", "without a save"), ("1,1", "incomplete analysis"),
                              ("1,1,inf", "finite")]:
            with self.subTest(suffix=suffix), self.assertRaisesRegex(ValueError, error):
                analyzer.collect(self.save_capture("0,,1,1,0,30,0,0," + suffix), **args)

    def test_analysis_cli_adds_aggregate_metrics_only_when_requested(self):
        fixture = self.save_capture("0,,1,1,0,30,0,0,1,2,",
                                    ".030,30,1,1,0,30,0,0,0,0,").getvalue()
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "private-work-library.csv"
            source.write_text(fixture, encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(source), "--json"]
            options = {"check": True, "capture_output": True, "encoding": "utf-8"}
            legacy = json.loads(subprocess.run(command, **options).stdout)
            self.assertNotIn("analysis_saves", legacy["candidate"])
            result = subprocess.run([*command, "--analysis-saves", "--baseline", str(source)], **options).stdout
            self.assertNotIn("private-work-library", result)
            report = json.loads(result)
            self.assertEqual(report["schema_version"], 1)
            saves = report["candidate"]["analysis_saves"]
            self.assertEqual(saves, report["baseline"]["analysis_saves"])
            self.assertEqual(saves["max_reported_save_ms"], 2)
            self.assertIsNone(saves["max_reported_commit_ms"])
            self.assertEqual(saves["groups"][0]["p95_ms"], 30)

    def test_gap_spacing_rejects_an_unrepresentable_delta_before_reporting(self):
        with self.assertRaisesRegex(ValueError, "overflows milliseconds"):
            analyzer.collect(capture("0,,1,1,0,30,0,0", "1,41,1,1,0,30,0,0",
                                     "1e307,41,1,1,0,30,0,0"), gap_spacing=defaultdict(list))

    @staticmethod
    def gap_capture(*rows):
        header = ",".join(analyzer.COLUMNS + analyzer.GAP_COLUMNS)
        return io.StringIO(header + "\n" + "\n".join(rows) + "\n")

    def test_display_rate_gaps_use_previous_update_and_current_counter_deltas(self):
        gaps, spacing = analyzer.GapBreakdown(), defaultdict(list)
        analyzer.collect(self.gap_capture(
            "0,,1,1,0,0,0,0,3,,midi::poll(app),2,0,0",
            ".050,50,1,1,0,0,0,0,30,6,app.poll_analysis(),25,0,0",
            ".089,39,1,1,0,0,0,0,1,33,,0,10,11",
            ".128,39,1,1,0,0,0,0,1,4,,0,0,0",
            ".167,39,1,1,0,0,0,0,7,4,app.poll_rec(),5,0,0",
            ".217,50,1,1,0,0,0,0,21,,app.poll_stems(),20,2,3",
        ), gap_breakdown=gaps, gap_spacing=spacing)
        self.assertAlmostEqual(spacing[True, 0, "none"][0], 167)
        result, = gaps.report()["groups"]
        self.assertIsNone(result["redraw_fps"])
        self.assertEqual(result["long_gaps"], 2)
        self.assertEqual(result["previous_update_p95_ms"], 7)
        self.assertEqual(result["previous_cpu_samples"], 1)
        self.assertEqual(result["previous_cpu_p95_ms"], 6)
        self.assertEqual(result["outside_update_p50_ms"], 43)
        self.assertEqual(result["outside_update_p95_ms"], 47)
        self.assertEqual((result["audio_timeouts"], result["audio_over_budget"]), (2, 3))
        self.assertEqual(result["slowest_step_in_previous_update"], [
            {"phase": "MIDI poll", "updates": 1, "max_ms": 2},
            {"phase": "recorder poll", "updates": 1, "max_ms": 5},
        ])

    def test_pointer_gap_excludes_resumes_dropped_rows_changed_cap_and_threshold(self):
        gaps = analyzer.GapBreakdown()
        analyzer.collect(self.gap_capture(
            "0,,0,1,0,,0,0,1,,,0,0,0",
            "1.26,1260,1,1,0,0,0,0,1,,,0,4,5",
            "1.31,50,1,1,0,30,0,0,1,,,0,4,5",
            "1.41,100,1,1,2,30,0,0,1,,,0,4,5",
            "1.45,40,1,1,0,30,0,0,2,,,0,4,5",
            "1.50,50,1,1,0,30,3,0,4,,,0,0,0",
        ), gap_breakdown=gaps)
        group, = gaps.report()["groups"]
        self.assertEqual((group["redraw_fps"], group["pointer_activity"]), (30, "window"))
        self.assertEqual((group["long_gaps"], group["pointer_transitions"]), (1, 1))
        self.assertEqual((group["audio_timeouts"], group["audio_over_budget"]), (0, 0))
        self.assertEqual(group["outside_update_max_ms"], 48)
        self.assertIsNone(group["previous_cpu_p95_ms"])

    def test_gap_breakdown_is_opt_in_and_rejects_invalid_timings(self):
        with self.assertRaisesRegex(ValueError, "missing frame-stats columns"):
            analyzer.collect(capture(), gap_breakdown=analyzer.GapBreakdown())
        for suffix, error in [("2,,,0,0", "incomplete gap"), ("2,NaN,,0,0,0", "prev_cpu_ms"),
                              ("2,,,0,0,-1", "audio_over_budget"), ("60,,,0,0,0", "exceeds interval")]:
            with self.subTest(suffix=suffix), self.assertRaisesRegex(ValueError, error):
                analyzer.collect(self.gap_capture("0,,1,1,0,0,0,0," + suffix,
                                                  ".050,50,1,1,0,0,0,0,1,,,0,0,0"),
                                 gap_breakdown=analyzer.GapBreakdown())

    def test_gap_breakdown_cli_applies_one_threshold_and_keeps_step_names_private(self):
        with tempfile.TemporaryDirectory() as directory:
            before = Path(directory) / "private-before.csv"
            after = Path(directory) / "private-after.csv"
            for path, interval in [(before, 41), (after, 49)]:
                path.write_text(self.gap_capture(
                    '0,,1,1,0,30,0,0,2,,"private, unknown step",1,0,0',
                    f".0{interval},{interval},1,1,0,30,0,0,2,3,,0,0,0",
                ).getvalue(), encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(after), "--baseline", str(before),
                       "--long-gap-ms", "45"]
            options = {"check": True, "capture_output": True, "encoding": "utf-8"}
            legacy = json.loads(subprocess.run([*command, "--json"], **options).stdout)
            self.assertNotIn("gap_breakdown", legacy["candidate"])
            raw = subprocess.run([*command, "--gap-breakdown", "--json"], **options).stdout
            self.assertNotIn("private", raw)
            report = json.loads(raw)
            self.assertEqual(report["baseline"]["gap_breakdown"]["groups"], [])
            group, = report["candidate"]["gap_breakdown"]["groups"]
            self.assertEqual(group["outside_update_max_ms"], 47)
            self.assertEqual(group["slowest_step_in_previous_update"][0]["phase"], "other")
            text = subprocess.run([*command, "--gap-breakdown"], **options).stdout
            self.assertIn("No continuous playback gaps above the threshold", text)
            self.assertIn("Outside update p50/p95/max 47.00/47.00/47.00 ms", text)
            self.assertNotIn("private", text)

    CAUSE_ROWS = (
        "0,,0,1,0,,0,0,0,",                                  # No interval yet
        "0.5,500,0,1,0,,0,0,0,src/ui_perf.rs:873",
        '1.0,500,0,1,0,,0,0,0,"follow-up;src/ui_perf.rs:873"',
        "1.016,16,0,1,0,,0,0,0,follow-up",
        '1.5,484,0,1,0,,0,0,0,"egui-0.31.1/src/response.rs:767*2;src/ui_perf.rs:873"',
        "1.6,100,0,1,0,,3,0,3,egui-0.31.1/src/context.rs:2383",  # Input
        "1.7,100,0,1,0,,0,0,0,",                             # No request and no input
        '1.8,100,0,1,0,,0,0,0,"C:\\private\\x.rs:1;../../etc/passwd:3;src/a.rs:1*x"',
        "2.0,200,1,1,0,30,0,0,0,src/app.rs:4939",            # Playback starts
        "2.033,33,1,1,0,30,0,0,0,src/app.rs:4939",
        '2.083,50,1,1,0,30,0,0,0,"library:src/ui_browser.rs:488;src/app.rs:4939"',
        "2.116,33,1,1,1,30,0,0,0,src/app.rs:4939",            # After dropped rows
    )

    @staticmethod
    def cause_capture(*rows):
        header = ",".join(analyzer.COLUMNS + analyzer.CAUSE_COLUMNS)
        return io.StringIO(header + "\n" + "\n".join(rows) + "\n")

    def test_repaint_causes_count_idle_updates_and_requests_by_activity(self):
        causes = analyzer.RepaintCauses()
        analyzer.collect(self.cause_capture(*self.CAUSE_ROWS), repaint_causes=causes, long_gap_ms=40)
        report = causes.report()
        self.assertIs(report["association_not_causation"], True)
        idle, playing, active = (next(a for a in report["activities"] if a["activity"] == kind)
                                 for kind in ("idle", "playing", "input"))
        self.assertEqual((idle["updates"], idle["seconds"]), (6, 1.7))
        self.assertAlmostEqual(report["idle_updates_per_second"], 6 / 1.7)
        self.assertEqual(idle["without_request_or_input"], 1)
        self.assertEqual([(c["label"], c["updates"]) for c in idle["top_causes"]], [
            ("src/ui_perf.rs:873", 3), ("follow-up", 2),
            ("egui-0.31.1/src/response.rs:767", 1), ("other", 1),
        ])
        self.assertAlmostEqual(idle["top_causes"][0]["share"], 0.5)
        self.assertEqual((active["updates"], active["without_request_or_input"]), (1, 0))
        self.assertEqual((playing["updates"], round(playing["seconds"], 3)), (3, 0.283))
        self.assertEqual(playing["top_causes"][0], {"label": "src/app.rs:4939", "updates": 3, "share": 1.0})
        gaps = report["long_playback_gaps"]
        self.assertEqual((gaps["threshold_ms"], gaps["gaps"]), (40, 1))
        self.assertEqual([c["label"] for c in gaps["top_causes"]],
                         ["library:src/ui_browser.rs:488", "src/app.rs:4939"])
        text = io.StringIO()
        analyzer.print_repaint_causes("Candidate", report, text)
        self.assertIn("idle: 6 updates in 1.70 s (3.53 per second), 1 without a request or input", text.getvalue())
        self.assertIn("src/ui_perf.rs:873 (3, 50.0%)", text.getvalue())
        for private in ("private", "passwd", "*x"):
            self.assertNotIn(private, json.dumps(report) + text.getvalue())

    def test_repaint_causes_require_their_columns_and_valid_counts(self):
        with self.assertRaisesRegex(ValueError, "missing frame-stats columns: input_events, repaint_causes"):
            analyzer.collect(capture("0,,0,1,0,,0,0"), repaint_causes=analyzer.RepaintCauses())
        with self.assertRaisesRegex(ValueError, "input_events"):
            analyzer.collect(self.cause_capture("0,,0,1,0,,0,0,-1,"), repaint_causes=analyzer.RepaintCauses())
        empty = analyzer.RepaintCauses()
        analyzer.collect(self.cause_capture("0,,0,1,0,,0,0,0,"), repaint_causes=empty)
        self.assertIsNone(empty.report()["idle_updates_per_second"])

    def test_repaint_cause_cli_checks_the_idle_limit(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "private capture.csv"
            path.write_text(self.cause_capture(*self.CAUSE_ROWS).getvalue(), encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(path), "--repaint-causes"]
            options = {"capture_output": True, "encoding": "utf-8"}
            passed = subprocess.run([*command, "--max-idle-fps", "4"], check=True, **options)
            self.assertIn("Idle updates 3.53 per second, within the limit of 4", passed.stdout)
            failed = subprocess.run([*command, "--max-idle-fps", "3"], check=False, **options)
            self.assertEqual(failed.returncode, 1)
            self.assertIn("3.53 idle updates per second exceed the limit of 3", failed.stderr)
            report = json.loads(subprocess.run([*command, "--json", "--max-idle-fps", "4"],
                                               check=True, **options).stdout)
            self.assertEqual(report["candidate"]["repaint_causes"]["long_playback_gaps"]["gaps"], 1)
            self.assertNotIn("private", json.dumps(report))
            idle_free = Path(directory) / "playing.csv"
            idle_free.write_text(self.cause_capture(*self.CAUSE_ROWS[8:]).getvalue(), encoding="utf-8")
            unknown = subprocess.run([sys.executable, analyzer.__file__, str(idle_free), "--repaint-causes",
                                      "--max-idle-fps", "4"], check=False, **options)
            self.assertEqual(unknown.returncode, 2)
            self.assertIn("no idle updates to check", unknown.stderr)
            usage = subprocess.run([sys.executable, analyzer.__file__, str(path), "--max-idle-fps", "4"],
                                   check=False, **options)
            self.assertEqual(usage.returncode, 2)
            self.assertIn("--max-idle-fps requires --repaint-causes", usage.stderr)

    # A screenshot run (#317): every update asks for the next from `src/feel_selftest.rs`
    # (0.11.14 and earlier: `src/main.rs:1252`), then PREPDECK_IDLE_PROBE stops asking.
    SCREENSHOT_ROWS = (
        "0,,0,1,0,,0,0,0,",
        "0.016,16,0,1,0,,0,0,0,src/feel_selftest.rs:42",
        "0.033,17,0,1,0,,0,0,0,src/feel_selftest.rs:42",
        '0.050,17,0,1,0,,0,0,0,"src/feel_selftest.rs:42;src/ui_perf.rs:873"',
        "0.066,16,0,1,0,,0,0,0,src/feel_selftest.rs:42",
        "0.083,17,0,1,0,,0,0,0,follow-up",                    # The probe starts: idle
        "1.083,1000,0,1,0,,0,0,0,src/ui_perf.rs:873",
        "1.10,17,0,1,0,,2,0,2,src/feel_selftest.rs:42",       # Input stays input
        "2.10,1000,1,1,0,30,0,0,0,src/feel_selftest.rs:42",  # Playing stays playing
    )

    def test_screenshot_requests_are_forced_updates_not_idle(self):
        causes = analyzer.RepaintCauses()
        analyzer.collect(self.cause_capture(*self.SCREENSHOT_ROWS), repaint_causes=causes, long_gap_ms=40)
        report = causes.report()
        activity = {a["activity"]: a for a in report["activities"]}
        self.assertEqual((activity["forced"]["updates"], activity["forced"]["seconds"]), (4, 0.066))
        self.assertEqual((activity["idle"]["updates"], activity["idle"]["seconds"]), (2, 1.017))
        self.assertAlmostEqual(report["idle_updates_per_second"], 2 / 1.017)
        self.assertEqual((activity["input"]["updates"], activity["playing"]["updates"]), (1, 1))
        self.assertEqual(report["forced_updates"], 4)
        text = io.StringIO()
        analyzer.print_repaint_causes("Candidate", report, text)
        self.assertIn("forced: 4 updates", text.getvalue())
        # A normal capture reports no forced updates and prints no forced line.
        plain = analyzer.RepaintCauses()
        analyzer.collect(self.cause_capture(*self.CAUSE_ROWS), repaint_causes=plain, long_gap_ms=40)
        self.assertEqual(plain.report()["forced_updates"], 0)
        text = io.StringIO()
        analyzer.print_repaint_causes("Candidate", plain.report(), text)
        self.assertNotIn("forced", text.getvalue())
        # Older captures name the request by its line in main.rs: --forced-cause.
        old = [row.replace("src/feel_selftest.rs:42", "src/main.rs:1252") for row in self.SCREENSHOT_ROWS]
        legacy = analyzer.RepaintCauses()
        analyzer.collect(self.cause_capture(*old), repaint_causes=legacy, long_gap_ms=40)
        self.assertEqual(legacy.report()["forced_updates"], 0)
        self.assertEqual(legacy.report()["activities"][0]["updates"], 6)
        for pattern in ("src/main.rs:1252", "src/main.rs"):
            relabelled = analyzer.RepaintCauses(forced=[pattern])
            analyzer.collect(self.cause_capture(*old), repaint_causes=relabelled, long_gap_ms=40)
            self.assertEqual(relabelled.report()["forced_updates"], 4, pattern)
        other_line = analyzer.RepaintCauses(forced=["src/main.rs:12"])
        analyzer.collect(self.cause_capture(*old), repaint_causes=other_line, long_gap_ms=40)
        self.assertEqual(other_line.report()["forced_updates"], 0)

    def test_screenshot_capture_cli_checks_idle_without_forced_updates(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "shot.csv"
            path.write_text(self.cause_capture(*self.SCREENSHOT_ROWS).getvalue(), encoding="utf-8")
            command = [sys.executable, analyzer.__file__, str(path), "--repaint-causes"]
            options = {"capture_output": True, "encoding": "utf-8"}
            # Counted as idle, the forced updates alone would be 4 in 0.066 s.
            passed = subprocess.run([*command, "--max-idle-fps", "2"], check=True, **options)
            self.assertIn("Idle updates 1.97 per second, within the limit of 2", passed.stdout)
            self.assertIn("4 forced updates (screenshot mode) are not counted as idle", passed.stdout)
            report = json.loads(subprocess.run([*command, "--json", "--max-idle-fps", "2"],
                                               check=True, **options).stdout)
            self.assertEqual(report["candidate"]["repaint_causes"]["forced_updates"], 4)
            # Only forced updates: refused with the reason, not passed or failed.
            forced_only = Path(directory) / "forced.csv"
            forced_only.write_text(self.cause_capture(*self.SCREENSHOT_ROWS[:5]).getvalue(), encoding="utf-8")
            refused = subprocess.run([sys.executable, analyzer.__file__, str(forced_only), "--repaint-causes",
                                      "--max-idle-fps", "2"], check=False, **options)
            self.assertEqual(refused.returncode, 2)
            self.assertIn("no idle updates", refused.stderr)
            self.assertIn("4 forced updates", refused.stderr)
            self.assertIn("PREPDECK_IDLE_PROBE", refused.stderr)
            old = Path(directory) / "old-shot.csv"
            old.write_text(self.cause_capture(*(row.replace("src/feel_selftest.rs:42", "src/main.rs:1252")
                                                for row in self.SCREENSHOT_ROWS)).getvalue(), encoding="utf-8")
            old_command = [sys.executable, analyzer.__file__, str(old), "--repaint-causes", "--max-idle-fps", "2"]
            self.assertEqual(subprocess.run(old_command, check=False, **options).returncode, 1)
            subprocess.run([*old_command, "--forced-cause", "src/main.rs:1252"], check=True, **options)
            for bad in ("main.rs:x", "../../etc/passwd", "src/main.rs:1252;src/a.rs:1", ""):
                usage = subprocess.run([*old_command, "--forced-cause", bad], check=False, **options)
                self.assertEqual(usage.returncode, 2, bad)
                self.assertIn("--forced-cause", usage.stderr)
            usage = subprocess.run([sys.executable, analyzer.__file__, str(old), "--forced-cause", "src/main.rs"],
                                   check=False, **options)
            self.assertEqual(usage.returncode, 2)
            self.assertIn("--forced-cause requires --repaint-causes", usage.stderr)

    def test_external_display_uses_adjacent_times_and_counts_only_gaps_above_threshold(self):
        report = analyzer.display_report(io.StringIO(
            "display_time_ms\n"
            "1760000000000.000001\n1760000000040.000001\n1760000000090.000001\n"
            "1760000000129.000001\n1760000000168.000001\n1760000000207.000001\n1760000000257.000001\n"
        ), 40)
        self.assertFalse(report["stream_ids_checked"])
        self.assertEqual((report["intervals"], report["long_gaps"]), (6, 2))
        self.assertEqual((report["p50_ms"], report["p95_ms"]), (39, 50))
        self.assertEqual(report["gap_spacing_p50_ms"], 167)
        # A one-nanosecond change at a large clock origin must survive subtraction.
        fine = analyzer.display_report(io.StringIO(
            "display_time_ms\n1760000000000.000001\n1760000000040.000002\n"
        ), 40)
        self.assertEqual(fine["long_gaps"], 1)
        self.assertEqual(fine["max_ms"], 40.000001)
        self.assertIsNone(fine["gap_spacing_p50_ms"])

    def test_external_display_rejects_ambiguous_or_incomplete_streams(self):
        for rows in ("", "1", "1\n1", "1\n0", "0\n-5", "0\nNaN", "0\ninf", "0\n1e9",
                     "0\n1.0000001", "0\n\n1", "0\n1,2"):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                analyzer.display_report(io.StringIO("display_time_ms\n" + rows), 40)
        for header in ("interval_ms", "display_time_ms,display_time_ms", "display_time_ms,process_id"):
            with self.subTest(header=header), self.assertRaisesRegex(ValueError, "expected display_time_ms"):
                analyzer.display_report(io.StringIO(header + "\n0\n41"), 40)
        header = "display_time_ms,process_id,swap_chain\n0,42,primary\n"
        for row in ("17,43,primary", "17,42,secondary", "17,42,", "17,,primary"):
            with self.subTest(row=row), self.assertRaisesRegex(ValueError, "display CSV line 3"):
                analyzer.display_report(io.StringIO(header + row), 40)
        with patch.object(analyzer, "MAX_ROWS", 2), self.assertRaisesRegex(ValueError, "exceeds"):
            analyzer.display_report(io.StringIO("display_time_ms\n0\n1\n2\n"), 40)

    def test_external_display_cli_keeps_clocks_distinct_and_outputs_aggregates_only(self):
        with tempfile.TemporaryDirectory() as directory:
            app = Path(directory) / "private-app.csv"
            app.write_text(capture("0,,1,1,0,30,0,0", ".050,50,1,1,0,30,1,0").getvalue(), encoding="utf-8")
            before = Path(directory) / "private-before.csv"
            after = Path(directory) / "private-after.csv"
            before.write_text("display_time_ms\n0\n51\n", encoding="utf-8")
            after.write_text("display_time_ms,process_id,swap_chain\n"
                             "930000,654321,private-chain\n930016,654321,private-chain\n"
                             "930060,654321,private-chain\n", encoding="utf-8-sig")
            command = [sys.executable, analyzer.__file__, str(app), "--long-gap-ms", "45"]
            options = {"capture_output": True, "encoding": "utf-8"}
            legacy = json.loads(subprocess.run([*command, "--json"], check=True, **options).stdout)
            self.assertNotIn("external_display", legacy)
            invalid = subprocess.run([*command, "--baseline-display-times", str(before)], **options)
            self.assertEqual(invalid.returncode, 2)
            command.extend(["--baseline", str(app), "--display-times", str(after),
                            "--baseline-display-times", str(before)])
            raw = subprocess.run([*command, "--json"], check=True, **options).stdout
            for sensitive in ("private", "654321", "930000"):
                self.assertNotIn(sensitive, raw)
            report = json.loads(raw)
            self.assertEqual(report["candidate"], legacy["candidate"])
            display = report["external_display"]
            self.assertFalse(display["aligned_to_app_clock"])
            self.assertEqual(display["measurement"], "display_interval_ms")
            self.assertTrue(display["candidate"]["stream_ids_checked"])
            self.assertEqual(display["candidate"]["intervals"], 2)
            self.assertEqual(display["candidate"]["long_gaps"], 0)
            self.assertEqual(display["baseline"]["long_gaps"], 1)
            summary = subprocess.run(command, check=True, **options).stdout
            self.assertIn("independent clock", summary)
            self.assertIn("Candidate external display intervals, n=2", summary)
            after.write_text("display_time_ms\n2\n1", encoding="utf-8")
            invalid = subprocess.run([*command, "--json"], **options)
            self.assertEqual((invalid.returncode, invalid.stdout), (2, ""))

    def test_comparison_never_claims_result_without_minimum(self):
        stream = capture("0,,1,1,0,30,0,0", ".030,30,1,1,0,30,0,0")
        pair = analyzer.collect(stream)
        report = io.StringIO()
        analyzer.print_comparison(pair, pair, 40, 120, report)
        self.assertIn("No comparable groups met the sample minimum.", report.getvalue())
        self.assertNotIn("p95", report.getvalue())


if __name__ == "__main__":
    unittest.main()
