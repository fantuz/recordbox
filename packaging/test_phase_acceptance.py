"""Tests of the phase comparison metrics independent of any optional model."""
import unittest

import phase_acceptance as phase


class Comparison(unittest.TestCase):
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
