"""Check anonymous import timings or an operator's four-way desktop trial.

This accepts JSON only. It cannot open a library, verify a device or apply tuning.
"""

import argparse
import json
from pathlib import Path
import re
import sys

PHASES = ("copy_us", "first_read_us", "integrity_us", "schema_us", "extract_us")
VARIANTS = ("untreated", "analyze", "vacuum", "both")
OPERATIONS = ("startup_ms", "playlist_ms", "search_ms")
SAFETY = ("integrity_ok", "page_authentication_ok", "edit_reopened", "usb_export_verified")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def fields(obj, names, label):
    require(type(obj) is dict and set(obj) == set(names), f"Check {label} fields")


def unique(items):
    obj = dict(items)
    require(len(obj) == len(items), "Duplicate fields")
    return obj


def read(path):
    with path.open("rb") as file:
        data = file.read(65_537)
    require(len(data) <= 65_536, "Expected a small JSON report")
    return json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique)


def version(value):
    require(isinstance(value, str) and re.fullmatch(r"[0-9]{1,5}(?:\.[0-9]{1,5}){1,3}", value),
            "Expected a numeric application or SQLite version")


def integer(value, minimum=0):
    require(type(value) is int and minimum <= value < 2**63, "Invalid count or duration")
    return value


def imports(rows):
    """Compare six consecutive successful reads in A-B-A then B-A-B order."""
    require(type(rows) is list and len(rows) == 6, "Expected six consecutive import rows")
    samples = []
    for row in rows:
        fields(row, ("operation", "item_count", "elapsed_us", "sqlite_version", "phases_json"), "import")
        require(row["operation"] == "import_read", "Expected import reads")
        version(row["sqlite_version"])
        integer(row["item_count"], 1)
        require((row["item_count"], row["sqlite_version"]) ==
                (rows[0]["item_count"], rows[0]["sqlite_version"]), "Count or engine changed")
        phases = row["phases_json"]
        if isinstance(phases, str):
            phases = json.loads(phases, object_pairs_hook=unique)
        fields(phases, (*PHASES, "integrity_cache_size"), "read phase")
        require(type(phases["integrity_cache_size"]) is int, "Missing cache readback")
        sample = {key: integer(phases[key]) for key in PHASES}
        sample["elapsed_us"] = integer(row["elapsed_us"], 1)
        require(sample["integrity_us"] > 0, "Missing integrity time")
        samples.append((phases["integrity_cache_size"], sample))
    baseline = samples[0][0]
    require(baseline != -32768 and [c for c, _ in samples] == [baseline, -32768] * 3,
            "Expected default, 32 MiB, default, 32 MiB, default, 32 MiB")

    def describe(trials):
        result = {}
        for key in (*PHASES, "elapsed_us"):
            a, b, c = sorted(sample[key] for sample in trials)
            result[key] = {"min": a, "p50": b, "p95": c}
        return result

    return {
        "scope": "Reported import timings only. Independently verify the source pair and results.",
        "items": rows[0]["item_count"], "sqlite_version": rows[0]["sqlite_version"],
        "effective_default": baseline,
        "default": describe([s for _, s in samples[::2]]),
        "32_mib": describe([s for _, s in samples[1::2]]),
    }


def template():
    return {
        "app_version": None, "backup_preserved": None, "same_source_verified": None,
        "sync_used": None, "sync_restored": None,
        "variants": {name: dict.fromkeys((*OPERATIONS, *SAFETY, "sync_ok", "paused_ms"))
                     for name in VARIANTS},
    }


def desktop(report):
    """Summarize a recorded observation, with safety checks independent of speed."""
    blank = template()
    fields(report, blank, "desktop comparison")
    version(report["app_version"])
    require(report["backup_preserved"] is True and report["same_source_verified"] is True,
            "Missing backup or reference confirmation")
    sync = report["sync_used"]
    require(type(sync) is bool, "Specify whether this test profile already used sync")
    require(report["sync_restored"] is (True if sync else None), "Check final sync state")
    variants = report["variants"]
    fields(variants, VARIANTS, "four variants")
    result = {"scope": "Operator-reported observations only. No hardware or app was accessed.",
              "app_version": report["app_version"], "sync_used": sync, "delta_ms": {}}
    for name in VARIANTS:
        row = variants[name]
        fields(row, blank["variants"][name], name)
        for key in SAFETY:
            require(row[key] is True, f"Missing or failed {name} {key}")
        require(row["sync_ok"] is (True if sync else None), f"Check {name} sync result")
        if sync:
            fields(row["paused_ms"], OPERATIONS, f"{name} paused sync")
        else:
            require(row["paused_ms"] is None, "Unexpected paused timings without sync")
        delta = {k: integer(row[k], 1) - variants["untreated"][k] for k in OPERATIONS}
        if sync:
            delta["paused_minus_running"] = {k: integer(row["paused_ms"][k], 1) - row[k]
                                              for k in OPERATIONS}
        result["delta_ms"][name] = delta
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--imports", type=Path)
    group.add_argument("--desktop", type=Path)
    group.add_argument("--desktop-template", action="store_true")
    args = parser.parse_args()
    try:
        if args.imports:
            report = imports(read(args.imports))
        elif args.desktop:
            report = desktop(read(args.desktop))
        else:
            report = template()
    except (OSError, UnicodeError, json.JSONDecodeError, RecursionError):
        print("Cannot read the anonymous JSON report.", file=sys.stderr)
        return 1
    except ValueError as exc:
        print(exc, file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
