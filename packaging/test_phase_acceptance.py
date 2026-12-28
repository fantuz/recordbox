"""Tests of the phase comparison metrics independent of any optional model."""
from pathlib import Path
import tempfile
import unittest

import phase_acceptance as phase


class Comparison(unittest.TestCase):
    def test_rejects_a_different_local_recording_before_decoding(self):
        with tempfile.TemporaryDirectory() as work:
            radio = Path(work) / "radio.ogg"
            radio.write_bytes(b"not the pinned recording")
            with self.assertRaisesRegex(ValueError, "fixture digest"):
                list(phase.broadcast(radio))

    def test_ordered_count_never_credits_duplicates_or_hides_bar_errors(self):
        labels = [(0, 1), (500_000, 2), (1_000_000, 3)]
        rows = [(0, 1, 12000), (200, 1, 12000), (505_001, 4, 12000)]
        self.assertEqual(phase.score(labels, rows, 5000, 1, 2),
                         dict(matches=1, extras=2, misses=2, bar_errors=0,
                              displaced_matches=0, restored_matches=0))
        self.assertEqual(phase.score(labels, rows, 50000, 1, 2),
                         dict(matches=2, extras=1, misses=1, bar_errors=1,
                              displaced_matches=1, restored_matches=0))

    def test_shift_and_return_are_scored_separately(self):
        labels = [(0, 1), (630_000, 2), (1_000_000, 3)]
        old = [(0, 1, 12000), (500_000, 2, 12000), (1_000_000, 3, 12000)]
        new = [old[0], (630_000, 2, 12000), old[2]]
        pair = {"baseline": {"beats": old}, "current": {"beats": new}}
        report, problems = phase.compare(pair, labels, 1, 2, False)
        self.assertFalse(problems)
        self.assertTrue(report["prefix_unchanged"] and report["return_unchanged"])
        self.assertEqual(report["within_5ms"]["current"]["restored_matches"], 1)
        self.assertTrue(phase.compare(pair, labels, 1, 2, True)[1])
        pair["baseline"], pair["current"] = pair["current"], pair["baseline"]
        self.assertTrue(phase.compare(pair, labels, 1, 2, False)[1])

    def test_section_timing_distinguishes_clock_offset_from_drift_and_missing_endpoints(self):
        labels = [(i * 500_000, i % 4 + 1) for i in range(9)]
        offsets = [2000, 2000, 2000, -4000, 0, 4000, 0, -300, 6000]
        old = [(at, bar, 12000) for at, bar in labels]
        new = [(at + offset, bar, bpm) for (at, bar, bpm), offset in zip(old, offsets)]
        new[4] = (new[4][0], 4, 12000)
        pair = {"baseline": {"beats": old}, "current": {"beats": new}}
        report, problems = phase.compare(pair, labels, 3, 6, False)
        self.assertTrue(problems)
        narrow = report["within_5ms"]["current"]["sections"]
        self.assertEqual(narrow["prefix"], dict(programmed=3, matches=3, misses=0, bar_errors=0,
                                                median_signed_us=2000, max_abs_us=2000, drift_us=0))
        self.assertEqual(narrow["displaced"], dict(programmed=3, matches=3, misses=0, bar_errors=1,
                                                   median_signed_us=0, max_abs_us=4000, drift_us=8000))
        self.assertEqual(narrow["restored"]["misses"], 1)
        self.assertIsNone(narrow["restored"]["drift_us"])
        self.assertEqual(report["within_50ms"]["current"]["sections"]["restored"]["drift_us"], 6000)

    def test_section_without_matches_never_implies_zero_timing_error(self):
        labels = [(0, 1), (500_000, 2)]
        rows = [(125_000, 1, 12000)]
        report, problems = phase.compare({"baseline": {"beats": rows}, "current": {"beats": rows}},
                                         labels, 0, 2, False)
        self.assertFalse(problems)
        self.assertEqual(report["within_50ms"]["current"]["sections"], {
            "displaced": dict(programmed=2, matches=0, misses=2, bar_errors=0,
                              median_signed_us=None, max_abs_us=None, drift_us=None)})

    def test_middle_gains_cannot_hide_lost_prefix_or_return_labels(self):
        labels = [(i * 500_000, i % 4 + 1) for i in range(5)]
        old = [(at, n, 12000) for at, n in (labels[0], labels[4])]
        new = [(at, n, 12000) for at, n in labels[1:4]] + [(2_000_000, 4, 12000)]
        pair = {"baseline": {"beats": old}, "current": {"beats": new}}
        report, problems = phase.compare(pair, labels, 1, 4, False)
        self.assertTrue(problems)
        self.assertEqual(report["within_5ms"]["lost_outside_edit"], [0])
        self.assertEqual(report["within_50ms"]["lost_correct_bars"], [0, 4])

    def test_a_fallback_or_a_no_op_cannot_earn_full_model_credit(self):
        labels = [(0, 1), (630_000, 2)]
        old = [(0, 1, 12000), (500_000, 2, 12000)]
        new = [old[0], (630_000, 2, 12000)]
        for applied, beats, expected in ((False, new, ([], [])), (True, old, (["x"], [])),
                                         (True, new, (["x"], ["x"]))):
            pair = {"baseline": {"beats": old, "applied": True},
                    "current": {"beats": beats, "applied": applied}}
            report, _ = phase.compare(pair, labels, 1, 2, False)
            self.assertEqual(phase.full_model_gains({"x": {"auto": report}}), expected)

    def test_broadcast_never_generates_accuracy_claims(self):
        rows = [(1200, 1, 11480)]
        pair = {"baseline": {"beats": rows}, "current": {"beats": rows}}
        report, problems = phase.compare(pair, None, 0, 0, True)
        self.assertFalse(problems)
        self.assertNotIn("within_50ms", report)
        pair["current"] = {"beats": [(1200, 2, 11480)]}
        self.assertTrue(phase.compare(pair, None, 0, 0, True)[1])

    def test_independent_edits_have_unshifted_counterparts(self):
        programs = list(phase.programs())
        controls = {p[0] for p in programs if p[-1]}
        for name, *_, control in programs:
            if not control:
                self.assertIn(name[:-2] + "+0", controls)
        self.assertEqual(len(programs), len(set(p[0] for p in programs)))
