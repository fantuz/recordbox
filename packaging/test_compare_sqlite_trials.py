"""Generated examples for the offline measurement checker."""
import json
from pathlib import Path
import tempfile
import unittest

import compare_sqlite_trials as trials


def import_rows():
    rows = []
    for cache, duration in zip([-2000, -32768] * 3, (17, 9, 8, 6, 10, 12)):
        phases = dict.fromkeys(trials.PHASES, 1)
        phases.update(integrity_cache_size=cache, integrity_us=duration)
        rows.append(dict(operation="import_read", item_count=17, elapsed_us=duration + 4,
                         sqlite_version="3.53.1", phases_json=phases))
    return rows


def observations(sync):
    report = trials.template()
    report.update(backup_preserved=True, same_source_verified=True, app_version="7.3.0",
                  sync_used=sync, sync_restored=True if sync else None)
    for index, variant in enumerate(report["variants"].values()):
        variant.update(dict.fromkeys(trials.SAFETY, True))
        variant.update(dict.fromkeys(trials.OPERATIONS, 30 - index))
        if sync:
            variant.update(sync_ok=True, paused_ms=dict.fromkeys(trials.OPERATIONS, 20))
    return report


class OfflineTrials(unittest.TestCase):
    def test_import_json_text_and_object_compute_independent_nearest_ranks(self):
        rows = import_rows()
        for row in rows[::2]:
            row["phases_json"] = json.dumps(row["phases_json"])
        out = trials.imports(rows)
        self.assertEqual(out["default"]["integrity_us"], dict(min=8, p50=10, p95=17))
        self.assertEqual(out["32_mib"]["integrity_us"], dict(min=6, p50=9, p95=12))
        self.assertEqual(out["32_mib"]["elapsed_us"]["p95"], 16)

    def test_counts_version_phase_readback_and_order_must_match(self):
        with self.assertRaises(ValueError):
            trials.imports(import_rows()[:-1])
        for key, value in (("operation", "write_back"), ("sqlite_version", "3.52.0"),
                           ("item_count", 16), ("elapsed_us", True), ("path", "private")):
            with self.subTest(key=key), self.assertRaises(ValueError):
                rows = import_rows()
                rows[2][key] = value
                trials.imports(rows)
        for key, value in (("integrity_cache_size", -32768), ("integrity_cache_size", None),
                           ("integrity_us", 0), ("extract_us", -1)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                rows = import_rows()
                rows[4]["phases_json"][key] = value
                trials.imports(rows)

    def test_four_way_delta_with_or_without_sync(self):
        for sync in (False, True):
            delta = trials.desktop(observations(sync))["delta_ms"]
            self.assertEqual(delta["both"]["playlist_ms"], -3)
            self.assertEqual("paused_minus_running" in delta["analyze"], sync)
            if sync:
                self.assertEqual(delta["analyze"]["paused_minus_running"]["search_ms"], -9)

    def test_missing_safety_confirmation_or_paused_trial_fails(self):
        for key in ("sync_restored", "backup_preserved", "same_source_verified"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                report = observations(True)
                report[key] = False
                trials.desktop(report)
        for key in (*trials.SAFETY, *trials.OPERATIONS, "paused_ms", "sync_ok"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                report = observations(True)
                report["variants"]["vacuum"][key] = None
                trials.desktop(report)
        with self.assertRaises(ValueError):
            report = observations(False)
            report["variants"]["untreated"]["sync_ok"] = True
            trials.desktop(report)

    def test_never_mix_ci_output_or_extra_identifiers_into_field_results(self):
        for record in ({"trials": []}, dict(observations(False), path="private"),
                       dict(observations(False), app_version="artist")):
            with self.assertRaises(ValueError):
                trials.desktop(record)
            with self.assertRaises(ValueError):
                trials.imports(record)

    def test_reject_duplicate_keys_and_oversize_input(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "report.json")
            for data in ('{"sync_ok":false,"sync_ok":true}', " " * 65536 + "{}"):
                path.write_text(data, encoding="utf-8")
                with self.assertRaises(ValueError):
                    trials.read(path)


if __name__ == "__main__":
    unittest.main()
