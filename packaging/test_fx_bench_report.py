import json
import tempfile
import unittest
from pathlib import Path

import fx_bench_report


LOG = (
    "test fx::fx_quality::fx_ab_bench ... FXAB kind=Delay name=DELAY cpu_on_p50_ns=40.0 on_click_db=0.1\n"
    "FXAB kind=Echo name=ECHO cpu_on_p50_ns=62.3 off_click_db=8.0 block_diff=0.00e0\n"
    "ok\n"
)


class FxBenchReportTest(unittest.TestCase):
    def test_lines_after_the_test_name_are_read(self):
        rows = fx_bench_report.parse(LOG)
        self.assertEqual([row["name"] for row in rows], ["DELAY", "ECHO"])
        self.assertEqual(rows[1]["cpu_on_p50_ns"], "62.3")

    def test_markdown_has_one_row_per_effect(self):
        table = fx_bench_report.markdown(fx_bench_report.parse(LOG))
        self.assertEqual(len(table.strip().splitlines()), 4)
        self.assertIn("| ECHO | 62.3 |", table)

    def test_duplicate_or_missing_counts_fail(self):
        with self.assertRaises(ValueError):
            fx_bench_report.parse(LOG + "FXAB name=ECHO\n")
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp, "bench.txt")
            log.write_text(LOG, encoding="utf-8")
            out = [log, "--json", Path(tmp, "a.json"), "--markdown", Path(tmp, "a.md")]
            self.assertEqual(fx_bench_report.main([str(v) for v in out] + ["--expect", "3"]), 1)
            self.assertEqual(fx_bench_report.main([str(v) for v in out] + ["--expect", "2"]), 0)
            self.assertEqual(len(json.loads(Path(tmp, "a.json").read_text())), 2)


if __name__ == "__main__":
    unittest.main()
