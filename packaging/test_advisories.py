"""Offline tests for the audit gate; no provider, Rust toolchain or network needed."""

import contextlib
import copy
import io
import json
from pathlib import Path
import tempfile
import unittest

import check_advisories as gate


def row(advisory="RUSTSEC-2026-0001", package="example", version="1.2.3", kind="vulnerability"):
    value = {"advisory": {"id": advisory, "package": package, "title": "Example advisory",
                          "informational": None if kind == "vulnerability" else kind},
             "package": {"name": package, "version": version,
                         "source": "registry+https://github.com/rust-lang/crates.io-index"}}
    if kind != "vulnerability":
        value["kind"] = kind
    return value


def yanked():
    value = row(package="serde", version="1.0.229")
    value.update(kind="yanked", advisory=None, affected=None, versions=None)
    return value


def report(rows=None, warnings=None):
    rows = [] if rows is None else rows
    return {"database": {"last-commit": "a" * 40}, "lockfile": {"dependency-count": 620},
            "settings": {"ignore": [], "target_arch": [], "target_os": [], "severity": None,
                         "informational_warnings": ["unmaintained", "unsound", "notice"]},
            "vulnerabilities": {"found": bool(rows), "count": len(rows), "list": rows},
            "warnings": {} if warnings is None else warnings}


class AdvisoryGateTests(unittest.TestCase):
    def setUp(self):
        # Tests exercise baseline semantics independently of the live baseline,
        # which shrinks as real advisories are resolved.
        self.baseline = {"schema_version": 1, "findings": [
            {"advisory_id": f"RUSTSEC-2000-{i:04}", "package": "fixture",
             "version": "0.30.0",
             "source": "registry+https://github.com/rust-lang/crates.io-index",
             "reason": "Synthetic test fixture only"}
            for i in (1, 2)
        ]}
        self.rows = [row(v["advisory_id"], v["package"], v["version"]) for v in self.baseline["findings"]]
        self.audit = report(self.rows)

    def test_exact_baseline_passes_and_reports_unresolved_findings(self):
        result = gate.assess(self.audit, self.baseline, 1)
        self.assertEqual(len(result["known"]), len(self.baseline["findings"]))
        self.assertFalse(result["new"] or result["stale"])
        rendered = gate.render(result)
        self.assertIn(f"{len(self.baseline['findings'])} existing blocking findings remain unresolved", rendered)
        for finding in self.baseline["findings"]:
            self.assertIn(finding["advisory_id"], rendered)

    def test_new_vulnerability_and_each_changed_identity_component_fail(self):
        result = gate.assess(report(self.rows + [row()]), self.baseline, 1)
        self.assertEqual(len(result["new"]), 1)
        for key, value in (("advisory_id", "RUSTSEC-2026-9999"), ("package", "different"),
                           ("version", "0.30.1"), ("source", "git+https://example.com/repo")):
            with self.subTest(key=key):
                rows = copy.deepcopy(self.rows)
                extra = rows[0]
                if key == "advisory_id":
                    extra["advisory"]["id"] = value
                elif key == "package":
                    extra["package"]["name"] = extra["advisory"]["package"] = value
                else:
                    extra["package"][key] = value
                result = gate.assess(report(rows), self.baseline, 1)
                self.assertEqual(len(result["new"]), 1)
                self.assertEqual(len(result["stale"]), 1)

    def test_removed_findings_make_baseline_stale(self):
        for i in range(len(self.baseline["findings"])):
            result = gate.assess(report(self.rows[:i] + self.rows[i + 1:]), self.baseline, 1)
            self.assertEqual([v["advisory_id"] for v in result["stale"]],
                             [self.baseline["findings"][i]["advisory_id"]])

    def test_unsound_blocks_even_when_cargo_audit_exits_zero(self):
        result = gate.assess(report(warnings={"unsound": [row(kind="unsound")]}),
                             {"schema_version": 1, "findings": []}, 0)
        self.assertEqual(result["new"][0]["kind"], "unsound")

    def test_yanked_is_always_blocking_without_a_rustsec_advisory(self):
        audit = report(warnings={"yanked": [yanked()]})
        baseline = {"schema_version": 1, "findings": []}
        for status in (0, 1):
            result = gate.assess(audit, baseline, status)
            self.assertTrue(gate.fails(result))
            self.assertFalse(result["known"] or result["informational"])
            rendered = gate.render(result)
            self.assertIn("gate: FAIL", rendered)
            self.assertIn("| — | serde | 1.0.229 | yanked |", rendered)
        # A matching package/version/source in the advisory baseline cannot mask a yank.
        baseline["findings"].append({"advisory_id": "RUSTSEC-2026-9999",
                                    "package": "serde", "version": "1.0.229",
                                    "source": yanked()["package"]["source"], "reason": "Fixture"})
        result = gate.assess(audit, baseline, 0)
        self.assertTrue(result["yanked"] and result["stale"])
        self.assertFalse(result["known"])

    def test_invalid_or_duplicate_yanked_rows_fail_closed(self):
        baseline = {"schema_version": 1, "findings": []}
        invalid = [[yanked(), yanked()], [None], {}]
        for key in ("advisory", "affected", "versions", "package"):
            missing = yanked()
            del missing[key]
            invalid.append([missing])
        for key in ("advisory", "affected", "versions"):
            invalid.append([{**yanked(), key: {}}])
        for key, value in (("name", ""), ("version", "unknown"),
                           ("source", "git+https://example.org/package")):
            bad_package = yanked()
            bad_package["package"][key] = value
            invalid.append([bad_package])
        invalid.append([{**yanked(), "kind": "unmaintained"}])
        for entries in invalid:
            with self.subTest(entries=entries), self.assertRaises(ValueError):
                gate.assess(report(warnings={"yanked": entries}), baseline, 0)

    def test_unmaintained_and_notice_remain_visible(self):
        warnings = {kind: [row(advisory=f"RUSTSEC-2026-{i:04}", kind=kind)]
                    for i, kind in enumerate(("unmaintained", "notice"), 10)}
        result = gate.assess(report(self.rows, warnings), self.baseline, 1)
        self.assertFalse(result["new"] or result["stale"])
        self.assertEqual(len(result["informational"]), 2)
        self.assertIn("RUSTSEC-2026-0010", gate.render(result))

    def test_bad_exit_status_and_inconsistent_success_fail_closed(self):
        for status in (-9, 2, 101, True):
            with self.subTest(status=status), self.assertRaises(ValueError):
                gate.assess(self.audit, self.baseline, status)
        with self.assertRaises(ValueError):
            gate.assess(self.audit, self.baseline, 0)
        with self.assertRaises(ValueError):
            gate.assess(report(), {"schema_version": 1, "findings": []}, 1)

    def test_malformed_and_filtered_reports_fail_closed(self):
        invalid = [None, [], {}, {**self.audit, "error": "fetch failed"}]
        for section in ("database", "lockfile", "settings", "vulnerabilities", "warnings"):
            invalid.append({**self.audit, section: None})
        for key, value in (("count", True), ("count", 4), ("found", False), ("list", None)):
            v = copy.deepcopy(self.audit)
            v["vulnerabilities"][key] = value
            invalid.append(v)
        for key, value in (("ignore", ["RUSTSEC-2026-0459"]), ("target_os", ["linux"]),
                           ("target_arch", ["x86_64"]), ("severity", "high"),
                           ("informational_warnings", ["unmaintained"])):
            v = copy.deepcopy(self.audit)
            v["settings"][key] = value
            invalid.append(v)
        for v in invalid:
            with self.subTest(value=v), self.assertRaises(ValueError):
                gate.assess(v, self.baseline, 1)

    def test_duplicate_and_malformed_findings_fail_closed(self):
        invalid = [report(self.rows + [self.rows[0]])]
        for section, key, value in (("package", "version", ""), ("package", "source", None),
                                    ("advisory", "package", "other"), ("advisory", "id", "*")):
            rows = copy.deepcopy(self.rows)
            rows[0][section][key] = value
            invalid.append(report(rows))
        invalid.append(report(self.rows, {"future-category": []}))
        bad_warning = row(kind="unmaintained")
        invalid.append(report(self.rows, {"unsound": [bad_warning]}))
        for v in invalid:
            with self.subTest(value=v), self.assertRaises(ValueError):
                gate.assess(v, self.baseline, 1)
        bad = copy.deepcopy(self.baseline)
        bad["findings"].append(bad["findings"][0])
        with self.assertRaises(ValueError):
            gate.assess(self.audit, bad, 1)

    def test_invalid_baseline_cannot_widen_the_allowance(self):
        invalid = [None, [], {}, {"schema_version": True, "findings": []},
                   {"schema_version": 1, "findings": None}]
        for key in ("advisory_id", "package", "version", "source", "reason"):
            value = copy.deepcopy(self.baseline)
            del value["findings"][0][key]
            invalid.append(value)
        for value in invalid:
            with self.subTest(value=value), self.assertRaises(ValueError):
                gate.assess(self.audit, value, 1)

    def test_cli_preserves_report_on_success_failure_and_invalid_json(self):
        with tempfile.TemporaryDirectory() as directory:
            audit, output = Path(directory) / "audit.json", Path(directory) / "summary.md"
            baseline = Path(directory) / "baseline.json"
            baseline.write_text(json.dumps(self.baseline), encoding="utf-8")
            for data, expected in ((json.dumps(self.audit), 0),
                                   (json.dumps(report(self.rows + [row()])), 1), ("{", 2)):
                audit.write_text(data, encoding="utf-8")
                with contextlib.redirect_stdout(io.StringIO()):
                    status = gate.main(["--audit", str(audit), "--audit-exit-code", "1",
                                        "--baseline", str(baseline), "--report", str(output)])
                self.assertEqual(status, expected)
                self.assertIn(("PASS", "FAIL", "ERROR")[expected], output.read_text(encoding="utf-8"))

    def test_empty_baseline_passes_clean_report_and_rejects_first_finding(self):
        baseline = {"schema_version": 1, "findings": []}
        clean = gate.assess(report(), baseline, 0)
        self.assertFalse(clean["new"] or clean["known"] or clean["stale"])
        result = gate.assess(report([row()]), baseline, 1)
        self.assertEqual(len(result["new"]), 1)
        self.assertFalse(result["known"])

    def test_cli_execution_error_is_not_tolerated_with_valid_baseline(self):
        with tempfile.TemporaryDirectory() as directory:
            audit, output = Path(directory) / "audit.json", Path(directory) / "summary.md"
            audit.write_text(json.dumps(self.audit), encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()):
                status = gate.main(["--audit", str(audit), "--audit-exit-code", "2", "--report", str(output)])
            self.assertEqual(status, 2)
            self.assertIn("No trustworthy audit result", output.read_text(encoding="utf-8"))

    def test_duplicate_json_keys_and_non_json_constants_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "bad.json"
            for data in ('{"warnings": {}, "warnings": {}}', '{"count": NaN}'):
                path.write_text(data, encoding="utf-8")
                with self.assertRaises(ValueError):
                    gate.load_json(path)


if __name__ == "__main__":
    unittest.main()
