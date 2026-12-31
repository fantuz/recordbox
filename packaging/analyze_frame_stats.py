"""Summarize continuous-playback intervals from an opt-in Recordbox CSV."""

import argparse
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
from decimal import Decimal
import json
import math
from pathlib import Path
import re
import sys


COLUMNS = ("t_s", "interval_ms", "transport_running", "performance",
           "skipped_rows", "playback_redraw_fps", "pointer_moves", "raw_mouse_moves")
ANALYSIS_COLUMNS = ("analysis_save_count", "analysis_save_max_ms", "analysis_commit_max_ms")
GAP_COLUMNS = ("update_ms", "prev_cpu_ms", "slowest_step", "slowest_step_ms",
               "audio_timeouts", "audio_over_budget")
CAUSE_COLUMNS = ("input_events", "repaint_causes")
# A source location as Recordbox writes it: `src/ui_rec.rs:1558`, `egui-0.31.1/src/context.rs:2383`,
# optionally prefixed with `library:` for the detached library window.
CAUSE_LABEL = re.compile(r"(?:library:)?(?:[A-Za-z0-9_.+-]+/){0,8}[A-Za-z0-9_.+-]+\.rs:[0-9]{1,9}")
SPECIAL_CAUSES = ("follow-up",)
# Screenshot runs (`--screenshot`) ask for every next frame from here (#317). Recordbox 0.11.14
# and earlier asked from a line of `src/main.rs` (1252 in 0.11.14): name it with --forced-cause.
SCREENSHOT_CAUSE = "src/feel_selftest.rs"
CAUSE_FILE = re.compile(r"(?:library:)?(?:[A-Za-z0-9_.+-]+/){0,8}[A-Za-z0-9_.+-]+\.rs")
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


class AnalysisSaves:
    """Associate a save with the interval after that update, not before it."""

    def __init__(self):
        self.groups = defaultdict(list)
        self.excluded_save_updates = Counter()
        self.attempts = 0
        self.save_updates = 0
        self.max_save = None
        self.max_commit = None
        self.previous_save_count = 0

    def observe(self, row, prev, current, reason):
        attempts = count(row["analysis_save_count"], "analysis_save_count")
        save = number(row["analysis_save_max_ms"], "analysis_save_max_ms")
        raw_commit = row["analysis_commit_max_ms"]
        commit = number(raw_commit, "analysis_commit_max_ms") if raw_commit else None
        if not attempts and (save or commit is not None):
            raise ValueError("analysis timing without a save attempt")
        self.attempts += attempts
        if attempts:
            self.save_updates += 1
            self.max_save = max(self.max_save or 0.0, save)
            if commit is not None:
                self.max_commit = max(self.max_commit or 0.0, commit)

        if prev is not None:
            if reason is None and prev.pointer != current.pointer:
                reason = "pointer activity changed"
            if reason is None:
                key = (prev.performance, prev.fps, prev.pointer, self.previous_save_count > 0)
                self.groups[key].append(current.interval)
            elif self.previous_save_count:
                self.excluded_save_updates[reason] += 1
        self.previous_save_count = attempts

    def report(self, long_gap_ms):
        exclusions = self.excluded_save_updates.copy()
        if self.previous_save_count:
            exclusions["no following update"] += 1
        groups = []
        for (performance, fps, pointer, saved), intervals in sorted(self.groups.items()):
            p50, p95, _, longest = percentiles(intervals)
            groups.append({
                "mode": "performance" if performance else "standard",
                "redraw_fps": fps or None,
                "pointer_activity": pointer,
                "following_save_update": saved,
                "intervals": len(intervals),
                "p50_ms": p50,
                "p95_ms": p95,
                "max_ms": longest,
                "long_gaps": sum(v > long_gap_ms for v in intervals),
            })
        return {
            "phase": "interval_following_update",
            "association_not_causation": True,
            "save_attempts": self.attempts,
            "updates_with_save_attempts": self.save_updates,
            "max_reported_save_ms": self.max_save,
            "max_reported_commit_ms": self.max_commit,
            "unpaired_save_updates": dict(sorted(exclusions.items())),
            "groups": groups,
        }


class GapGroup:
    def __init__(self):
        self.updates = []
        self.outside = []
        self.cpu = []
        self.transitions = self.timeouts = self.overruns = 0
        self.counts = Counter()
        self.maxima = defaultdict(float)

    def report(self):
        median, p95, _, longest = percentiles(self.outside)
        return {
            "long_gaps": len(self.updates),
            "pointer_transitions": self.transitions,
            "previous_update_p95_ms": percentiles(self.updates)[1],
            "previous_cpu_samples": len(self.cpu),
            "previous_cpu_p95_ms": percentiles(self.cpu)[1] if self.cpu else None,
            "outside_update_p50_ms": median,
            "outside_update_p95_ms": p95,
            "outside_update_max_ms": longest,
            "audio_timeouts": self.timeouts,
            "audio_over_budget": self.overruns,
            "slowest_step_in_previous_update": [
                {"phase": phase, "updates": n, "max_ms": self.maxima[phase]}
                for phase, n in sorted(self.counts.items())
            ],
        }


class GapBreakdown:
    """Pair each continuous long interval with the update at its start."""

    # Only publish fixed categories. A CSV can contain arbitrary step labels.
    STEPS = {
        "midi::poll(app)": "MIDI poll",
        "app.poll_rec()": "recorder poll",
        "app.poll_analysis()": "analysis poll",
        "app.poll_stems()": "STEMS poll",
        "library_panel(app, ctx)": "library",
        "library_panel(app, child)": "library",
        "ui_perf::performance(app, ui)": "performance view",
    }

    def __init__(self):
        self.previous = None
        self.groups = defaultdict(GapGroup)

    def observe(self, row, prev, current, reason, threshold):
        if any(row[key] is None for key in GAP_COLUMNS):
            raise ValueError("incomplete gap telemetry")
        update = number(row["update_ms"], "update_ms")
        step_ms = number(row["slowest_step_ms"], "slowest_step_ms")
        step = self.STEPS.get(row["slowest_step"], "other" if row["slowest_step"] else "unrecorded")
        # The current row already carries the previous frame's CPU estimate
        # and the audio counter deltas since the preceding saved row.
        cpu = number(row["prev_cpu_ms"], "prev_cpu_ms") if row["prev_cpu_ms"] else None
        timeouts = count(row["audio_timeouts"], "audio_timeouts")
        overruns = count(row["audio_over_budget"], "audio_over_budget")
        if reason is None and current.interval > threshold:
            previous_ms, phase, elapsed = self.previous
            if previous_ms > current.interval + 0.001:
                raise ValueError("previous update_ms exceeds interval_ms")
            group = self.groups[current.performance, current.fps, current.pointer]
            group.updates.append(previous_ms)
            group.outside.append(max(0.0, current.interval - previous_ms))
            if cpu is not None:
                group.cpu.append(cpu)
            group.counts[phase] += 1
            group.maxima[phase] = max(group.maxima[phase], elapsed)
            group.transitions += prev.pointer != current.pointer
            group.timeouts += timeouts
            group.overruns += overruns
        self.previous = (update, step, step_ms)

    def report(self):
        groups = []
        for (performance, fps, pointer), group in sorted(self.groups.items()):
            groups.append({
                "mode": "performance" if performance else "standard",
                "redraw_fps": fps or None,
                "pointer_activity": pointer,
                **group.report(),
            })
        return {"association_not_causation": True, "groups": groups}


def safe_label(label):
    return not any(part.strip(".") == "" for part in label.removeprefix("library:").split("/"))


def forced_cause(pattern):
    """A `file.rs:line` label, or `file.rs` for every line of that file."""
    if not ((CAUSE_LABEL.fullmatch(pattern) or CAUSE_FILE.fullmatch(pattern)) and safe_label(pattern)):
        raise ValueError(f"--forced-cause expects a source location such as src/main.rs:1252 or "
                         f"a file such as src/main.rs, not {pattern!r}")
    return pattern


def cause_labels(field):
    """Distinct published labels of one row. Anything that is not a source location is `other`."""
    labels = set()
    for token in field.split(";"):
        if not token:
            continue
        label, star, repeat = token.partition("*")
        valid = (label in SPECIAL_CAUSES or CAUSE_LABEL.fullmatch(label)) and safe_label(label)
        if not valid or (star and not (repeat.isascii() and repeat.isdecimal())):
            label = "other"
        labels.add(label)
    return labels


class RepaintCauses:
    """Count the repaint requests listed before each update, by what the app was doing.

    An update that would be idle but was asked for by a screenshot run's own request (or a
    `forced` label) is counted as `forced`: screenshot mode asks for every frame, so those
    are not the app's idle behaviour (#317)."""

    ACTIVITIES = ("idle", "input", "playing", "forced")

    def __init__(self, top=10, forced=()):
        self.top = top
        causes = (SCREENSHOT_CAUSE, *forced)
        self.forced_files = {cause for cause in causes if CAUSE_FILE.fullmatch(cause)}
        self.forced_labels = set(causes) - self.forced_files
        self.updates = Counter()
        self.milliseconds = defaultdict(float)
        self.causes = defaultdict(Counter)
        self.unattributed = Counter()
        self.gap_causes = Counter()
        self.gaps = 0
        self.threshold = None

    def observe(self, row, current, reason, threshold):
        if any(row[key] is None for key in CAUSE_COLUMNS):
            raise ValueError("incomplete repaint-cause telemetry")
        inputs = count(row["input_events"], "input_events")
        labels = cause_labels(row["repaint_causes"])
        self.threshold = threshold
        if current.interval is None or current.skipped:
            return
        if current.playing:
            activity = "playing"
        elif inputs or current.pointer != "none":
            activity = "input"
        elif any(self.is_forced(label) for label in labels):
            activity = "forced"
        else:
            activity = "idle"
        self.updates[activity] += 1
        self.milliseconds[activity] += current.interval
        self.causes[activity].update(labels)
        if not labels and not inputs:
            self.unattributed[activity] += 1
        if reason is None and current.interval > threshold:
            self.gaps += 1
            self.gap_causes.update(labels)

    def is_forced(self, label):
        return label in self.forced_labels or label.rpartition(":")[0] in self.forced_files

    def ranked(self, counts, total):
        return [{"label": label, "updates": n, "share": n / total}
                for label, n in sorted(counts.items(), key=lambda item: (-item[1], item[0]))[:self.top]]

    def report(self):
        activities = []
        for activity in self.ACTIVITIES:
            n = self.updates[activity]
            seconds = round(self.milliseconds[activity] / 1000, 6)
            activities.append({
                "activity": activity,
                "updates": n,
                "seconds": seconds,
                "updates_per_second": n / seconds if seconds else None,
                "without_request_or_input": self.unattributed[activity],
                "top_causes": self.ranked(self.causes[activity], n) if n else [],
            })
        idle = activities[0]
        return {
            "association_not_causation": True,
            "activities": activities,
            "idle_updates_per_second": idle["updates_per_second"] if idle["updates"] else None,
            "forced_updates": self.updates["forced"],
            "long_playback_gaps": {
                "threshold_ms": self.threshold,
                "gaps": self.gaps,
                "top_causes": self.ranked(self.gap_causes, self.gaps) if self.gaps else [],
            },
        }


def print_repaint_causes(label, report, output):
    print(f"{label} repaint requests listed before each update. When several are listed, the "
          "shortest delay woke the update; a request is not proof of cause.", file=output)
    for row in report["activities"]:
        if not row["updates"] and row["activity"] == "forced":
            continue
        if not row["updates"]:
            print(f"{row['activity']}: no updates.", file=output)
            continue
        rate = row["updates_per_second"]
        rate = f"{rate:.2f} per second" if rate is not None else "no elapsed time"
        top = ", ".join(f"{c['label']} ({c['updates']}, {c['share']:.1%})" for c in row["top_causes"])
        print(f"{row['activity']}: {row['updates']} updates in {row['seconds']:.2f} s ({rate}), "
              f"{row['without_request_or_input']} without a request or input. Top: {top or 'none'}",
              file=output)
    gaps = report["long_playback_gaps"]
    top = ", ".join(f"{c['label']} ({c['updates']})" for c in gaps["top_causes"])
    print(f"Continuous playback gaps over {gaps['threshold_ms']:g} ms: {gaps['gaps']}. "
          f"Requests before them: {top or 'none'}", file=output)


def collect(stream, *, gap_spacing=None, long_gap_ms=40.0, analysis_saves=None, gap_breakdown=None,
            repaint_causes=None):
    reader = csv.DictReader(stream, strict=True)
    header = reader.fieldnames or []
    required = COLUMNS + (ANALYSIS_COLUMNS if analysis_saves is not None else ())
    if gap_breakdown is not None:
        required += GAP_COLUMNS
    if repaint_causes is not None:
        required += CAUSE_COLUMNS
    missing = [key for key in required if key not in header]
    if missing:
        raise ValueError("missing frame-stats columns: " + ", ".join(missing))
    if len(header) != len(set(header)):
        raise ValueError("duplicate frame-stats column")
    groups, excluded, prev = defaultdict(list), Counter(), None
    last_gap = None
    for seen, row in enumerate(reader, 1):
        if seen > MAX_ROWS:
            raise ValueError(f"capture exceeds {MAX_ROWS:,} rows; use shorter captures")
        try:
            current = read_sample(row)
            if prev is not None and current.time < prev.time:
                raise ValueError("t_s moved backwards")
            reason = exclusion(prev, current)
            if gap_breakdown is not None:
                gap_breakdown.observe(row, prev, current, reason, long_gap_ms)
            if repaint_causes is not None:
                repaint_causes.observe(row, current, reason, long_gap_ms)
            if analysis_saves is not None:
                if any(row[key] is None for key in ANALYSIS_COLUMNS):
                    raise ValueError("incomplete analysis-save telemetry")
                analysis_saves.observe(row, prev, current, reason)
        except ValueError as exc:
            raise ValueError(f"CSV line {reader.line_num}: {exc}") from exc
        if reason is None:
            group = (current.performance, current.fps, current.pointer)
            groups[group].append(current.interval)
            if gap_spacing is not None:
                # Only compare gaps within an uninterrupted stretch of the same
                # mode, cap and observed pointer activity. t_s is app-update
                # entry time; this is not GPU presentation timing.
                if group != (prev.performance, prev.fps, prev.pointer):
                    last_gap = None
                if current.interval > long_gap_ms:
                    if last_gap is not None:
                        spacing_ms = (current.time - last_gap) * 1000.0
                        if not math.isfinite(spacing_ms):
                            raise ValueError(f"CSV line {reader.line_num}: gap spacing overflows milliseconds")
                        gap_spacing[group].append(spacing_ms)
                    last_gap = current.time
        else:
            last_gap = None
            excluded[reason] += 1
        prev = current
    return groups, excluded


def group_name(group):
    performance, fps, pointer = group
    setting = f"{fps} fps" if fps else "display rate"
    mode = "performance" if performance else "standard"
    return f"{mode}, {setting}, pointer={pointer}"


def percentiles(values):
    values = sorted(values)
    n = len(values)
    p50, p95, p99 = (values[(n * p + 99) // 100 - 1] for p in (50, 95, 99))
    return p50, p95, p99, values[-1]


def exclusions_line(excluded):
    return ", ".join(f"{reason}: {n}" for reason, n in sorted(excluded.items())) or "none"


def print_report(groups, excluded, long_gap_ms, output):
    print("Continuous playing intervals only; pointer activity is observed, not causal.", file=output)
    print("Excluded rows: " + exclusions_line(excluded), file=output)
    if not groups:
        print("No comparable intervals.", file=output)
    for group, values in sorted(groups.items()):
        n = len(values)
        p50, p95, p99, largest = percentiles(values)
        long = sum(v > long_gap_ms for v in values)
        print(f"{group_name(group)}: n={n}; "
              f"p50/p95/p99/max {p50:.2f}/{p95:.2f}/{p99:.2f}/{largest:.2f} ms; "
              f">{long_gap_ms:g} ms: {long}/{n} ({long / n:.1%})", file=output)


def print_gap_spacing(gap_spacing, long_gap_ms, output):
    print(f"Spacings between consecutive app-update gaps >{long_gap_ms:g} ms "
          "under unchanged observed conditions (not presentation timing):", file=output)
    if not gap_spacing:
        print("No repeated gaps in uninterrupted matching conditions.", file=output)
    for group, spacings in sorted(gap_spacing.items()):
        p50, p95, _, largest = percentiles(spacings)
        print(f"{group_name(group)}: n={len(spacings)}; min/p50/p95/max "
              f"{min(spacings):.2f}/{p50:.2f}/{p95:.2f}/{largest:.2f} ms", file=output)


def comparison_rows(before, after, long_gap_ms, min_rows):
    for group in sorted(before.keys() | after.keys()):
        a, b = before.get(group, ()), after.get(group, ())
        row = {"baseline_intervals": len(a), "candidate_intervals": len(b)}
        if not a or not b:
            row["status"] = "unmatched"
        elif min(len(a), len(b)) < min_rows:
            row["status"] = "insufficient_samples"
        else:
            old_p95, new_p95 = percentiles(a)[1], percentiles(b)[1]
            old_gaps = sum(v > long_gap_ms for v in a) / len(a)
            new_gaps = sum(v > long_gap_ms for v in b) / len(b)
            row.update(status="matched", baseline_p95_ms=old_p95, candidate_p95_ms=new_p95,
                       p95_delta_ms=new_p95 - old_p95, baseline_long_gap_share=old_gaps,
                       candidate_long_gap_share=new_gaps, long_gap_delta_percentage_points=100 * (new_gaps - old_gaps))
        yield group, row


def json_report(candidate, baseline, spacing, long_gap_ms, min_rows):
    def key(group):
        performance, fps, pointer = group
        return {"mode": "performance" if performance else "standard", "redraw_fps": fps or None,
                "pointer_activity": pointer}

    def describe(result):
        groups, excluded = result
        rows = []
        for group, values in sorted(groups.items()):
            p50, p95, p99, largest = percentiles(values)
            rows.append({**key(group), "intervals": len(values), "p50_ms": p50, "p95_ms": p95,
                         "p99_ms": p99, "max_ms": largest, "long_gaps": sum(v > long_gap_ms for v in values)})
        return {"excluded": dict(sorted(excluded.items())), "groups": rows}

    report = {"schema_version": 1, "measurement": "app_update_interval_ms",
              "pointer_activity_is_observational": True, "long_gap_threshold_ms": long_gap_ms,
              "candidate": describe(candidate)}
    if baseline is not None:
        report["baseline"] = describe(baseline)
        report["minimum_group_intervals"] = min_rows
        report["comparison"] = [
            {**key(group), **metrics}
            for group, metrics in comparison_rows(baseline[0], candidate[0], long_gap_ms, min_rows)
        ]
    if spacing is not None:
        report["gap_spacing"] = []
        for group, values in sorted(spacing.items()):
            p50, p95, _, largest = percentiles(values)
            report["gap_spacing"].append({**key(group), "spacings": len(values), "min_ms": min(values),
                                          "p50_ms": p50, "p95_ms": p95, "max_ms": largest})
    return report


def print_comparison(baseline, candidate, long_gap_ms, min_rows, output):
    before, before_excluded = baseline
    after, after_excluded = candidate
    print("Baseline -> candidate; matched playback mode, redraw rate and pointer activity only.",
          file=output)
    print("Control renderer, audio setup and workload separately; these results do not identify a cause.",
          file=output)
    print(f"Excluded baseline: {exclusions_line(before_excluded)}", file=output)
    print(f"Excluded candidate: {exclusions_line(after_excluded)}", file=output)
    matched = False
    for group, row in comparison_rows(before, after, long_gap_ms, min_rows):
        label = group_name(group)
        old_n, new_n = row["baseline_intervals"], row["candidate_intervals"]
        if row["status"] == "unmatched":
            print(f"{label}: unmatched (baseline n={old_n}, candidate n={new_n})", file=output)
        elif row["status"] == "insufficient_samples":
            print(f"{label}: insufficient samples (baseline n={old_n}, candidate n={new_n}, "
                  f"need {min_rows} each)", file=output)
        else:
            matched = True
            print(f"{label}: n={old_n}->{new_n}; p95 {row['baseline_p95_ms']:.2f}->{row['candidate_p95_ms']:.2f} ms "
                  f"({row['p95_delta_ms']:+.2f} ms); >{long_gap_ms:g} ms: "
                  f"{row['baseline_long_gap_share']:.1%}->{row['candidate_long_gap_share']:.1%} "
                  f"({row['long_gap_delta_percentage_points']:+.1f} pp)", file=output)
    if not matched:
        print("No comparable groups met the sample minimum.", file=output)


def print_analysis_saves(label, report, output):
    print(f"{label} analysis: {report['save_attempts']} save attempts in "
          f"{report['updates_with_save_attempts']} updates. Associations are not proof of cause.", file=output)
    def fmt(value):
        return f"{value:.2f} ms" if value is not None else "not recorded"

    print(f"Longest reported save: {fmt(report['max_reported_save_ms'])}; "
          f"commit: {fmt(report['max_reported_commit_ms'])}.", file=output)
    print("Unpaired save updates: " + exclusions_line(report["unpaired_save_updates"]), file=output)
    if not report["groups"]:
        print("No comparable following intervals.", file=output)
    for group in report["groups"]:
        kind = "after save attempt" if group["following_save_update"] else "after no save attempt"
        name = group_name((group["mode"] == "performance", group["redraw_fps"], group["pointer_activity"]))
        print(f"{name}, {kind}: n={group['intervals']}; p50/p95/max "
              f"{group['p50_ms']:.2f}/{group['p95_ms']:.2f}/{group['max_ms']:.2f} ms; "
              f"long gaps: {group['long_gaps']}", file=output)


def print_gap_breakdown(label, report, output):
    print(f"{label} long playback gaps. Time outside the preceding update includes "
          "unmeasured work and waits. These observations do not identify a cause.", file=output)
    if not report["groups"]:
        print("No continuous playback gaps above the threshold.", file=output)
    for group in report["groups"]:
        name = group_name((group["mode"] == "performance", group["redraw_fps"], group["pointer_activity"]))
        cpu = group["previous_cpu_p95_ms"]
        estimate = f"{cpu:.2f} ms" if cpu is not None else "unavailable"
        print(f"{name}, {group['long_gaps']} gaps, {group['pointer_transitions']} pointer transitions. "
              f"Previous update p95 {group['previous_update_p95_ms']:.2f} ms, "
              f"previous CPU p95 {estimate} (n={group['previous_cpu_samples']}). "
              f"Outside update p50/p95/max {group['outside_update_p50_ms']:.2f}/"
              f"{group['outside_update_p95_ms']:.2f}/{group['outside_update_max_ms']:.2f} ms. "
              f"Audio timeouts {group['audio_timeouts']}, over budget {group['audio_over_budget']}.", file=output)
        for phase in group["slowest_step_in_previous_update"]:
            print(f"  {phase['phase']} was the longest measured step in {phase['updates']} "
                  f"preceding updates (max {phase['max_ms']:.2f} ms).", file=output)


def display_report(stream, long_gap_ms):
    """Measure successive externally observed displays on one independent clock."""
    rows = csv.reader(stream, strict=True)
    header = next(rows, [])
    identified = header == ["display_time_ms", "process_id", "swap_chain"]
    if not identified and header != ["display_time_ms"]:
        raise ValueError("expected display_time_ms alone or display_time_ms,process_id,swap_chain")
    previous = identity = last_gap = None
    intervals, spacings = [], []
    threshold = Decimal(str(long_gap_ms))
    gaps = 0
    for index, row in enumerate(rows, 1):
        if index > MAX_ROWS:
            raise ValueError(f"display capture exceeds {MAX_ROWS:,} rows")
        line = f"display CSV line {rows.line_num}"
        if len(row) != len(header) or not re.fullmatch(r"[0-9]{1,20}(?:\.[0-9]{1,6})?", row[0]):
            raise ValueError(f"{line} requires one non-negative decimal display timestamp in ms")
        if identified:
            pid, chain = row[1:]
            if not re.fullmatch(r"[1-9][0-9]{0,9}", pid) or not chain.strip() or chain != chain.strip():
                raise ValueError(f"{line} requires a process ID and swap chain")
            if identity is None:
                identity = (pid, chain)
            elif identity != (pid, chain):
                raise ValueError(f"{line} changed process or swap chain")
        # Subtract before converting to float so large clock origins preserve
        # sub-millisecond differences and the strict long-gap threshold.
        current = Decimal(row[0])
        if previous is not None:
            interval = current - previous
            if interval <= 0:
                raise ValueError(f"{line} display_time_ms must increase strictly")
            intervals.append(float(interval))
            if interval > threshold:
                gaps += 1
                if last_gap is not None:
                    spacings.append(float(current - last_gap))
                last_gap = current
        previous = current
    if not intervals:
        raise ValueError("need at least two display timestamps")
    median, p95, p99, largest = percentiles(intervals)
    return {
        "stream_ids_checked": identified, "intervals": len(intervals),
        "p50_ms": median, "p95_ms": p95, "p99_ms": p99, "max_ms": largest,
        "long_gaps": gaps, "gap_spacings": len(spacings),
        "gap_spacing_p50_ms": percentiles(spacings)[0] if spacings else None,
    }


def print_display_report(label, row, threshold, output):
    print(f"{label} external display intervals, n={row['intervals']}, p50/p95/p99/max "
          f"{row['p50_ms']:.2f}/{row['p95_ms']:.2f}/{row['p99_ms']:.2f}/{row['max_ms']:.2f} ms, "
          f"{row['long_gaps']} gaps over {threshold:g} ms.", file=output)
    if row["gap_spacings"]:
        print(f"Median spacing between display gaps {row['gap_spacing_p50_ms']:.2f} ms "
              f"(n={row['gap_spacings']}).", file=output)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--long-gap-ms", type=float, default=40.0, help="report intervals over this threshold")
    parser.add_argument("--baseline", type=Path, help="compare against a second capture without pooling different conditions")
    parser.add_argument("--display-times", type=Path, help="independent CSV of displayed timestamps in milliseconds")
    parser.add_argument("--baseline-display-times", type=Path, help="separate display timestamps for the baseline")
    parser.add_argument("--min-group-rows", type=int, default=120, help="minimum intervals per comparison group in both captures")
    parser.add_argument("--gap-spacing", action="store_true", help="report recurrence of long gaps in the candidate capture")
    parser.add_argument("--gap-breakdown", action="store_true",
                        help="separate the preceding app update from the rest of each long playback interval")
    parser.add_argument("--analysis-saves", action="store_true",
                        help="summarize saves and the following app-update intervals")
    parser.add_argument("--repaint-causes", action="store_true",
                        help="count the repaint requests before each update and the idle updates per second")
    parser.add_argument("--max-idle-fps", type=float,
                        help="exit with status 1 when idle updates per second exceed this limit")
    parser.add_argument("--forced-cause", action="append", default=[], metavar="LABEL",
                        help="count idle updates that LABEL asked for as forced, not idle: a source "
                             "location (src/main.rs:1252 for a screenshot capture of 0.11.14) or a whole "
                             f"file; {SCREENSHOT_CAUSE} is always forced")
    parser.add_argument("--json", action="store_true", help="print a versioned aggregate JSON report")
    args = parser.parse_args(argv)
    if args.max_idle_fps is not None:
        if not args.repaint_causes:
            parser.error("--max-idle-fps requires --repaint-causes")
        if not math.isfinite(args.max_idle_fps) or args.max_idle_fps <= 0:
            parser.error("--max-idle-fps must be finite and positive")
    if args.forced_cause and not args.repaint_causes:
        parser.error("--forced-cause requires --repaint-causes")
    try:
        forced = [forced_cause(pattern) for pattern in args.forced_cause]
    except ValueError as exc:
        parser.error(str(exc))
    if not math.isfinite(args.long_gap_ms) or args.long_gap_ms <= 0:
        parser.error("--long-gap-ms must be finite and positive")
    if not 1 <= args.min_group_rows <= MAX_ROWS:
        parser.error(f"--min-group-rows must be in 1..{MAX_ROWS}")
    if args.baseline_display_times and not (args.baseline and args.display_times):
        parser.error("--baseline-display-times requires both --baseline and --display-times")
    spacing = defaultdict(list) if args.gap_spacing else None
    baseline = None
    saves = AnalysisSaves() if args.analysis_saves else None
    baseline_saves = AnalysisSaves() if args.analysis_saves and args.baseline else None
    gaps = GapBreakdown() if args.gap_breakdown else None
    baseline_gaps = GapBreakdown() if args.gap_breakdown and args.baseline else None
    causes = RepaintCauses(forced=forced) if args.repaint_causes else None
    baseline_causes = RepaintCauses(forced=forced) if args.repaint_causes and args.baseline else None
    displays = {}
    try:
        with args.capture.open(encoding="utf-8-sig", newline="") as stream:
            groups, excluded = collect(stream, gap_spacing=spacing, long_gap_ms=args.long_gap_ms,
                                       analysis_saves=saves, gap_breakdown=gaps, repaint_causes=causes)
        if args.baseline:
            with args.baseline.open(encoding="utf-8-sig", newline="") as stream:
                baseline = collect(stream, long_gap_ms=args.long_gap_ms, analysis_saves=baseline_saves,
                                   gap_breakdown=baseline_gaps, repaint_causes=baseline_causes)
        for label, source in (("baseline", args.baseline_display_times), ("candidate", args.display_times)):
            if source:
                with source.open(encoding="utf-8-sig", newline="") as stream:
                    displays[label] = display_report(stream, args.long_gap_ms)
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
    idle_rate = causes.report()["idle_updates_per_second"] if causes is not None else None
    forced_updates = causes.report()["forced_updates"] if causes is not None else 0
    if args.max_idle_fps is not None and idle_rate is None:
        if forced_updates:
            parser.error(f"the capture has no idle updates to check against --max-idle-fps: its "
                         f"{forced_updates} forced updates were requested by screenshot mode. Measure "
                         "idle in a normal start, or with PREPDECK_IDLE_PROBE in a screenshot run")
        parser.error("the capture has no idle updates to check against --max-idle-fps")
    if args.json:
        report = json_report((groups, excluded), baseline, spacing, args.long_gap_ms, args.min_group_rows)
        if displays:
            report["external_display"] = {"measurement": "display_interval_ms",
                                          "aligned_to_app_clock": False, **displays}
        if saves is not None:
            report["candidate"]["analysis_saves"] = saves.report(args.long_gap_ms)
        if baseline_saves is not None:
            report["baseline"]["analysis_saves"] = baseline_saves.report(args.long_gap_ms)
        if gaps is not None:
            report["candidate"]["gap_breakdown"] = gaps.report()
        if baseline_gaps is not None:
            report["baseline"]["gap_breakdown"] = baseline_gaps.report()
        if causes is not None:
            report["candidate"]["repaint_causes"] = causes.report()
        if baseline_causes is not None:
            report["baseline"]["repaint_causes"] = baseline_causes.report()
        print(json.dumps(report, indent=2, allow_nan=False))
        check_idle_limit(idle_rate, args.max_idle_fps, forced_updates, sys.stderr)
        return
    if baseline is not None:
        print_comparison(baseline, (groups, excluded), args.long_gap_ms, args.min_group_rows, sys.stdout)
    else:
        print_report(groups, excluded, args.long_gap_ms, sys.stdout)
    if spacing is not None:
        print_gap_spacing(spacing, args.long_gap_ms, sys.stdout)
    if baseline_gaps is not None:
        print_gap_breakdown("Baseline", baseline_gaps.report(), sys.stdout)
    if gaps is not None:
        print_gap_breakdown("Candidate", gaps.report(), sys.stdout)
    if baseline_saves is not None:
        print_analysis_saves("Baseline", baseline_saves.report(args.long_gap_ms), sys.stdout)
    if saves is not None:
        print_analysis_saves("Candidate", saves.report(args.long_gap_ms), sys.stdout)
    if displays:
        print("Display timestamps use an independent clock. No frame alignment or cause is inferred.")
        for label, row in displays.items():
            print_display_report(label.capitalize(), row, args.long_gap_ms, sys.stdout)
    if baseline_causes is not None:
        print_repaint_causes("Baseline", baseline_causes.report(), sys.stdout)
    if causes is not None:
        print_repaint_causes("Candidate", causes.report(), sys.stdout)
    check_idle_limit(idle_rate, args.max_idle_fps, forced_updates, sys.stdout)


def check_idle_limit(rate, limit, forced, output):
    """Keep standard output valid JSON in --json mode."""
    if limit is None:
        return
    if forced:
        print(f"{forced} forced updates (screenshot mode) are not counted as idle.", file=output)
    if rate > limit:
        print(f"{rate:.2f} idle updates per second exceed the limit of {limit:g}.", file=sys.stderr)
        sys.exit(1)
    print(f"Idle updates {rate:.2f} per second, within the limit of {limit:g}.", file=output)


if __name__ == "__main__":
    main()
