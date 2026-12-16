"""Turn the FX benchmark's `FXAB` lines into a Markdown table and a JSON file.

The benchmark is the ignored test `fx::fx_quality::fx_ab_bench` (app/src/fx/fx_quality.rs).
Its lines may follow other text on the same line (cargo prints the test name first).
"""

import argparse
import json
import re
import sys

COLUMNS = [
    ("cpu_on_p50_ns", "CPU playing p50 (ns/frame)"),
    ("cpu_on_p99_ns", "p99"),
    ("cpu_silent_on_p50_ns", "CPU on silence, effect on (ns/frame)"),
    ("cpu_off_p50_ns", "CPU after OFF (ns/frame)"),
    ("on_click_db", "ON click (dB)"),
    ("level_step_db", "LEVEL step (dB)"),
    ("off_click_db", "OFF click (dB)"),
    ("tail_db", "Tail (dB)"),
    ("block_diff", "64 vs 512 frames"),
]


def parse(text):
    rows = []
    for match in re.finditer(r"FXAB (.*)", text):
        fields = dict(item.split("=", 1) for item in match.group(1).split() if "=" in item)
        if "name" not in fields:
            raise ValueError(f"FXAB line without a name: {match.group(0)!r}")
        rows.append(fields)
    names = [row["name"] for row in rows]
    if len(names) != len(set(names)):
        raise ValueError("duplicate effect in the benchmark output")
    return rows


def markdown(rows):
    head = "| Effect | " + " | ".join(title for _, title in COLUMNS) + " |"
    rule = "|---|" + "---|" * len(COLUMNS)
    body = [
        "| " + row["name"].replace("_", " ") + " | "
        + " | ".join(row.get(key, "") for key, _ in COLUMNS) + " |"
        for row in rows
    ]
    return "\n".join([head, rule, *body]) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log")
    parser.add_argument("--json", required=True)
    parser.add_argument("--markdown", required=True)
    parser.add_argument("--expect", type=int, default=0, help="Fail unless this many effects were measured")
    args = parser.parse_args(argv)
    with open(args.log, encoding="utf-8", errors="replace") as stream:
        rows = parse(stream.read())
    if args.expect and len(rows) != args.expect:
        print(f"Expected {args.expect} effects in the benchmark output, found {len(rows)}", file=sys.stderr)
        return 1
    with open(args.json, "w", encoding="utf-8") as stream:
        json.dump(rows, stream, indent=1)
    with open(args.markdown, "w", encoding="utf-8") as stream:
        stream.write(markdown(rows))
    return 0


if __name__ == "__main__":
    sys.exit(main())
