"""Summarize continuous-playback intervals from an opt-in Recordbox CSV."""

import argparse
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
import math
from pathlib import Path
import sys


COLUMNS = ("t_s", "interval_ms", "transport_running", "performance",
           "skipped_rows", "playback_redraw_fps", "pointer_moves", "raw_mouse_moves")
MAX_ROWS = 1_000_000


@dataclass(frozen=True)
class Sample:
    time: float
    interval: float | None
    playing: bool
    performance: bool
    skipped: int
    fps: int | None
    pointer: str


def number(value, label):
    result = float(value)
    if not math.isfinite(result) or result < 0:
        raise ValueError(f"{label} must be finite and non-negative")
    return result


def count(value, label):
    if not value.isascii() or not value.isdecimal():
        raise ValueError(f"{label} must be a non-negative integer")
    return int(value)


def read_sample(row):
    if None in row or any(row[key] is None for key in COLUMNS):
        raise ValueError("incomplete or overlong CSV row")
    playing, performance = (row["transport_running"], row["performance"])
    if playing not in ("0", "1") or performance not in ("0", "1"):
        raise ValueError("transport_running and performance must be 0 or 1")
    window = count(row["pointer_moves"], "pointer_moves") > 0
    raw = count(row["raw_mouse_moves"], "raw_mouse_moves") > 0
    pointer = ("window+raw" if raw else "window") if window else ("raw" if raw else "none")
    interval, fps = row["interval_ms"], row["playback_redraw_fps"]
    return Sample(
        number(row["t_s"], "t_s"),
        number(interval, "interval_ms") if interval else None,
        playing == "1", performance == "1", count(row["skipped_rows"], "skipped_rows"),
        count(fps, "playback_redraw_fps") if fps else None, pointer,
    )


def exclusion(prev, current):
    if current.skipped:
        return "dropped-row gap"
    if prev is None or current.interval is None:
        return "no interval"
    if not prev.playing or not current.playing:
        return "idle/transport transition"
    if prev.fps is None or current.fps is None:
        return "no visible playback schedule"
    if (prev.performance, prev.fps) != (current.performance, current.fps):
        return "redraw setting changed"
    return None


def collect(stream):
    reader = csv.DictReader(stream, strict=True)
    header = reader.fieldnames or []
    missing = [key for key in COLUMNS if key not in header]
    if missing:
        raise ValueError("missing frame-stats columns: " + ", ".join(missing))
    if len(header) != len(set(header)):
        raise ValueError("duplicate frame-stats column")
    groups, excluded, prev = defaultdict(list), Counter(), None
    for seen, row in enumerate(reader, 1):
        if seen > MAX_ROWS:
            raise ValueError(f"capture exceeds {MAX_ROWS:,} rows; use shorter captures")
        try:
            current = read_sample(row)
            if prev is not None and current.time < prev.time:
                raise ValueError("t_s moved backwards")
        except ValueError as exc:
            raise ValueError(f"CSV line {reader.line_num}: {exc}") from exc
        reason = exclusion(prev, current)
        if reason is None:
            groups[(current.performance, current.fps, current.pointer)].append(current.interval)
        else:
            excluded[reason] += 1
        prev = current
    return groups, excluded


def print_report(groups, excluded, long_gap_ms, output):
    print("Continuous playing intervals only; pointer activity is observed, not causal.", file=output)
    print("Excluded rows: " + (", ".join(f"{reason}: {n}" for reason, n in sorted(excluded.items()))
                               or "none"), file=output)
    if not groups:
        print("No comparable intervals.", file=output)
    for (performance, fps, pointer), values in sorted(groups.items()):
        values.sort()
        n = len(values)
        p50, p95, p99 = (values[(n * p + 99) // 100 - 1] for p in (50, 95, 99))
        long = sum(v > long_gap_ms for v in values)
        setting = f"{fps} fps" if fps else "display rate"
        mode = "performance" if performance else "standard"
        print(f"{mode}, {setting}, pointer={pointer}: n={n}; "
              f"p50/p95/p99/max {p50:.2f}/{p95:.2f}/{p99:.2f}/{values[-1]:.2f} ms; "
              f">{long_gap_ms:g} ms: {long}/{n} ({long / n:.1%})", file=output)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--long-gap-ms", type=float, default=40.0, help="report intervals over this threshold")
    args = parser.parse_args(argv)
    if not math.isfinite(args.long_gap_ms) or args.long_gap_ms <= 0:
        parser.error("--long-gap-ms must be finite and positive")
    try:
        with args.capture.open(encoding="utf-8-sig", newline="") as stream:
            groups, excluded = collect(stream)
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
    print_report(groups, excluded, args.long_gap_ms, sys.stdout)


if __name__ == "__main__":
    main()
