"""Summarise the Windows performance kit's results (packaging/perf-kit, #330).

    python3 -I packaging/perf-kit/analyze_kit.py OUT_DIR [OUT_DIR ...] [--json FILE] [--brief]

Run it from a Recordbox checkout: it uses packaging/memory_growth.py for the memory growth and
memory per drawn frame, and packaging/analyze_frame_stats.py for frame pacing. For every run under
OUT_DIR/runs it reads run.json, frame-stats.csv and memory.csv and prints one Markdown table:
the kind of run (idle, paced, forced or normal), frame intervals, update and frame CPU
(prev_cpu_ms, which includes tessellation), audio counters, the idle probe's own line, startup
time, private memory, its growth in MB/s and KB per drawn frame, page faults and CPU. Then, unless
--brief, analyze_frame_stats.py's report per run with the options docs/FRAME-TIMING.md gives
(idle limit 2 updates/s, gap spacing and breakdown, each joining pair against its default).

Compare KB per frame only between runs of the same kind, renderer and GPU: a forced run redraws
as fast as the driver allows, a paced run only on the app's own schedule, and a run minimised by
-MinimizeAfterS (kind "paced, minimised at N s") draws few frames; its memory is measured from
two seconds after it was minimised. Standard library only; nothing leaves the machine, and the
results folders are not modified.
"""
from __future__ import annotations

import argparse
import contextlib
import csv
import io
import json
import math
import re
import sys
import tempfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent.parent
# The repository's own tools, by explicit path (python -I does not add the script's folder).
sys.path.insert(0, str(PACKAGING))
try:
    import analyze_frame_stats  # noqa: E402
    import memory_growth  # noqa: E402
except ImportError as error:  # pragma: no cover - only outside a checkout
    raise SystemExit(f"Run analyze_kit.py from a Recordbox checkout (packaging/perf-kit): {error}")

# Recordbox accepts PREPDECK_IDLE_PROBE from 0 to 60 s (app/src/feel_selftest.rs) and ignores
# anything else, so a run asking for more redrew every frame like the bench.
IDLE_PROBE_MAX_S = 60.0
# The idle probe starts at frame 150; screenshot mode forces the frames before it.
PROBE_START_FRAME = 150
# Memory samples from the first seconds include startup, analysis and the first upload.
MEMORY_SKIP_S = 15.0
# After -MinimizeAfterS minimised the window, the samples from this much later on.
MINIMIZED_SETTLE_S = 2.0
# Below this many frames a second, memory per frame says more about time than about frames.
MIN_FRAMES_PER_S_FOR_KB = 1.0
KINDS = ("idle", "paced", "forced", "normal")

_PRIVATE = (
    (re.compile(r"(?i)\b([A-Z]:\\+Users\\+)[^\\/:*?\"<>|\r\n]+"), r"\1<user>"),
    (re.compile(r"(?i)\b([A-Z]:/Users/)[^\\/:*?\"<>|\r\n]+"), r"\1<user>"),
    (re.compile(r"(?<![A-Za-z0-9_.-])(/home/|/Users/)[^/\s\"']+"), r"\1<user>"),
)


def scrub(value):
    """`value` with user folders (`C:\\Users\\<name>`, `/home/<name>`, `/Users/<name>`) replaced."""
    if isinstance(value, str):
        for pattern, replacement in _PRIVATE:
            value = pattern.sub(replacement, value)
        return value
    if isinstance(value, dict):
        return {scrub(k): scrub(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [scrub(v) for v in value]
    return value


def read_text(path: Path) -> str:
    """Windows PowerShell 5.1 writes ANSI (cp1252) by default; the app writes UTF-8."""
    data = path.read_bytes()
    for encoding in ("utf-8-sig", "cp1252"):
        try:
            return data.decode(encoding)
        except UnicodeDecodeError:
            continue
    return data.decode("utf-8", errors="replace")


def read_json(path: Path) -> dict:
    if not path.exists():
        return {}
    try:
        value = json.loads(read_text(path))
    except ValueError:
        return {}
    return value if isinstance(value, dict) else {}


def fnum(x, digits=2):
    if x is None:
        return "-"
    if isinstance(x, float):
        return f"{x:.{digits}f}"
    return str(x)


def run_kind(name: str, run: dict) -> str:
    """idle, paced, forced or normal: what drew the frames of this run.

    The kit records the kind; for older results it follows from the variables. A paced run whose
    idle probe Recordbox ignores (outside 0-60 s) is reported as forced."""
    variables = run.get("vars") or {}
    if run.get("screenshot_mode") is False:
        return "normal"
    probe = variables.get("PREPDECK_IDLE_PROBE")
    if probe is not None:
        try:
            seconds = float(probe)
        except (TypeError, ValueError):
            seconds = math.nan
        if not (math.isfinite(seconds) and 0 <= seconds <= IDLE_PROBE_MAX_S):
            return "forced (idle probe ignored)"
    recorded = run.get("kind")
    if recorded in KINDS:
        return recorded
    if probe is None:
        return "forced"
    if name.startswith("idle") or variables.get("PREPDECK_SHOT_TRACK") == "zz-no-such-track":
        return "idle"
    return "paced"


def frame_summary(path: Path) -> dict:
    if not path.exists():
        return {}
    text = path.read_text(encoding="utf-8-sig", errors="replace")
    rows = [r for r in csv.DictReader(io.StringIO(text)) if r.get("t_s") and None not in r.values()]
    if not rows:
        return {"rows": 0}
    playing = [r for r in rows if r.get("transport_running") == "1"]
    # Skip the first and last two seconds of playback: the start and the final picture.
    if playing:
        t0, t1 = float(playing[0]["t_s"]) + 2, float(playing[-1]["t_s"]) - 2
        steady = [r for r in playing if t0 <= float(r["t_s"]) <= t1] or playing
    else:
        steady = rows[1:]

    def col(name, selection=steady):
        out = []
        for r in selection:
            try:
                if r.get(name) not in (None, ""):
                    value = float(r[name])
                    if math.isfinite(value):
                        out.append(value)
            except ValueError:
                pass
        return out

    def pcts(name):
        values = col(name)
        return analyze_frame_stats.percentiles(values) if values else (None, None, None, None)

    def total(name):
        return int(sum(col(name, rows)))

    intervals = pcts("interval_ms")
    update, cpu, audio = pcts("update_ms"), pcts("prev_cpu_ms"), pcts("audio_load_pct")
    res = {
        "rows": len(rows),
        "playing_rows": len(playing),
        "steady_rows": len(steady),
        "interval_p50": intervals[0], "interval_p95": intervals[1], "interval_p99": intervals[2],
        "interval_max": intervals[3],
        "gaps_over_40ms": sum(1 for v in col("interval_ms") if v > 40),
        "update_p50": update[0], "update_p95": update[1],
        "cpu_p50": cpu[0], "cpu_p95": cpu[1],
        "audio_load_p95": audio[1], "audio_load_max": audio[3],
        "over_budget": total("audio_over_budget"), "lock_timeouts": total("audio_timeouts"),
        "deck_timeouts": total("deck_timeouts"), "contended": total("audio_contended"),
        "skipped_rows": total("skipped_rows"),
        "callback_frames": sorted({r["audio_callback_frames"] for r in rows if r.get("audio_callback_frames")}),
        "sample_rate": sorted({r["audio_sample_rate_hz"] for r in rows if r.get("audio_sample_rate_hz")}),
        "redraw_fps": sorted({r["playback_redraw_fps"] for r in rows if r.get("playback_redraw_fps")}),
        "rows_after_probe_start": max(0, len(rows) - (PROBE_START_FRAME + 1)),
    }
    if len(steady) > 1:
        span = float(steady[-1]["t_s"]) - float(steady[0]["t_s"])
        res["steady_updates_per_s"] = (len(steady) - 1) / span if span > 0 else None
    res["_csv_text"] = text
    return res


def memory_summary(path: Path, skip_s: float = MEMORY_SKIP_S) -> dict:
    if not path.exists():
        return {}
    with path.open(newline="", encoding="utf-8-sig", errors="replace") as f:
        rows = list(csv.DictReader(f))
    samples = []
    for r in rows:
        try:
            faults = float(r["page_faults"]) if r.get("page_faults") else None
            samples.append((float(r["t_s"]), float(r["private_mb"]), float(r["working_set_mb"]), faults,
                            float(r["cpu_s"])))
        except (KeyError, TypeError, ValueError):
            continue
    if len(samples) < 3:
        return {"samples": len(samples)}
    steady = [s for s in samples if s[0] >= skip_s] or samples
    res = {"samples": len(samples), "private_mb_last": samples[-1][1], "private_mb_max": max(s[1] for s in samples),
           "working_set_mb_last": samples[-1][2]}
    try:
        growth = memory_growth.slope([(t, mb * 1024 ** 2) for t, mb, *_ in steady])
        res["private_growth_bytes_per_s"] = growth
        res["private_growth_mb_per_s"] = growth / 1024 ** 2
    except memory_growth.CheckError:
        pass
    span = steady[-1][0] - steady[0][0]
    if span > 0:
        res["window_s"] = span
        if steady[0][3] is not None and steady[-1][3] is not None:
            res["page_faults_per_s"] = (steady[-1][3] - steady[0][3]) / span
        res["cpu_pct_one_core"] = 100 * (steady[-1][4] - steady[0][4]) / span
    return res


def kb_per_frame(frames: dict, memory: dict, kind: str) -> tuple[float | None, float | None]:
    """(frames per second, KB kept per drawn frame), as packaging/memory_growth.py computes them:
    the frame rate over the memory window from the app's frame statistics, skipped rows included.
    Only for paced and forced runs: an idle or normal run draws too few frames, or draws them for
    other reasons (startup, import), for memory per frame to mean anything."""
    growth = memory.get("private_growth_bytes_per_s")
    window = memory.get("window_s")
    rate = None
    if frames.get("_csv_text") and window:
        rate = memory_growth.frame_rate(frames["_csv_text"], window)
    if rate is None:
        rate = frames.get("steady_updates_per_s")
    if growth is None or not rate or rate < MIN_FRAMES_PER_S_FOR_KB or not kind.startswith(("paced", "forced")):
        return rate, None
    verdict = memory_growth.verdict(growth, rate, memory_growth.DEFAULT_MAX_KB_PER_FRAME)
    return rate, verdict["kb_per_frame"]


def app_lines(run: dict) -> dict:
    out = {}
    for line in run.get("app_lines") or []:
        # Windows PowerShell 5.1 can serialise Get-Content lines as objects that carry the text
        # under "value" plus provider properties.
        if isinstance(line, dict):
            line = line.get("value") or ""
        line = str(line)
        m = re.match(r"bench: ready to draw (\d+) ms after launch", line)
        if m:
            out["startup_ms"] = int(m.group(1))
        m = re.match(r"idle: (\d+) frames drawn in ([\d.]+) s", line)
        if m:
            out["idle_frames"] = int(m.group(1))
            out["idle_s"] = float(m.group(2))
        if line.startswith("renderer:"):
            out.setdefault("renderer", line[len("renderer:"):].strip())
        if line.startswith("graphics:"):
            out.setdefault("graphics", line.strip())
    return out


def log_lines(run_dir: Path) -> dict:
    out = {}
    log = run_dir / "logs" / "recordbox.log"
    if not log.exists():
        return out
    for line in read_text(log).splitlines():
        if "renderer:" in line and "renderer" not in out:
            out["renderer"] = line.split("renderer:", 1)[1].strip()
        if "mesh joining" in line and "joining" not in out:
            out["joining"] = line.strip()[-80:]
        if "Performance mode power" in line and "power" not in out:
            out["power"] = line.strip()[-120:]
    return out


def trimmed_after_probe(text: str) -> str | None:
    """The header and the rows from frame 150 on, for analyze_frame_stats --max-idle-fps: without
    trimming it counts screenshot mode's own forced frames as idle and reports a false failure."""
    lines = text.splitlines()
    if len(lines) < PROBE_START_FRAME + 2:
        return None
    return "\n".join([lines[0]] + lines[PROBE_START_FRAME + 1:]) + "\n"


def frame_analysis(argv: list[str]) -> tuple[str, int]:
    """Run analyze_frame_stats.py in this process; its report and exit status."""
    output = io.StringIO()
    code = 0
    with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
        try:
            analyze_frame_stats.main(argv)
        except SystemExit as stop:
            code = stop.code if isinstance(stop.code, int) else 1
    return output.getvalue().strip(), code


def analysis_args(name: str, kind: str, csv_path: Path, runs_dir: Path, scratch: Path) -> list[str] | None:
    args = [str(csv_path), "--repaint-causes"]
    if kind.startswith("idle"):
        trimmed = trimmed_after_probe(csv_path.read_text(encoding="utf-8-sig", errors="replace"))
        if trimmed is None:
            return None
        trimmed_path = scratch / f"{name}.after-probe.csv"
        trimmed_path.write_text(trimmed, encoding="utf-8")
        args = [str(trimmed_path), "--repaint-causes", "--max-idle-fps", "2"]
    elif kind.startswith("normal"):
        args += ["--max-idle-fps", "2"]
    else:
        args += ["--gap-spacing", "--gap-breakdown"]
    for suffix in ("-joined", "-nobatch"):
        if name.endswith(suffix):
            base = runs_dir / name[: -len(suffix)] / "frame-stats.csv"
            if base.exists():
                args += ["--baseline", str(base)]
    return args


def minimised_at(run: dict) -> float | None:
    """When -MinimizeAfterS minimised the run's window (seconds after its start), if it did."""
    value = run.get("minimized_s")
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or value < 0:
        return None
    return float(value)


def summarize_run(run_dir: Path) -> dict:
    run = read_json(run_dir / "run.json")
    frames = frame_summary(run_dir / "frame-stats.csv")
    kind = run_kind(run_dir.name, run)
    minimised = minimised_at(run)
    skip_s = MEMORY_SKIP_S
    if minimised is not None:
        # Minimised growth (few frames) is not comparable with growth while the window is shown,
        # and the seconds before the window was minimised must not dilute it (#97).
        kind += f", minimised at {minimised:.0f} s"
        skip_s = max(skip_s, minimised + MINIMIZED_SETTLE_S)
    elif isinstance(run.get("minimize_after_s"), (int, float)) and run["minimize_after_s"] > 0:
        kind += ", not minimised"
    memory = memory_summary(run_dir / "memory.csv", skip_s)
    rate, kb = kb_per_frame(frames, memory, kind)
    memory["frames_per_s"] = rate
    memory["kb_per_frame"] = kb
    frames.pop("_csv_text", None)
    return {"kind": kind, "run": run, "frames": frames, "memory": memory,
            "app": app_lines(run), "log": log_lines(run_dir)}


TABLE_HEADER = (
    "| run | kind | exit | renderer | startup ms | intervals p50/p95/max ms | >40 ms | update p95 | frame CPU p50/p95 "
    "| idle | audio load p95 | over budget / lock timeouts | private MB | growth MB/s | frames/s | KB/frame "
    "| faults/s | CPU % |\n"
    "|---|---|---|---|---:|---|---:|---:|---|---|---:|---|---:|---:|---:|---:|---:|---:|"
)


def table_row(name: str, r: dict) -> str:
    run, fr, mem, al, lg = r["run"], r["frames"], r["memory"], r["app"], r["log"]
    renderer = al.get("renderer") or lg.get("renderer") or "?"
    short = renderer.split("|")[1].strip() if renderer.count("|") >= 1 else renderer
    idle = f"{al['idle_frames']} in {al['idle_s']:.0f} s" if "idle_frames" in al else "-"
    if "idle_frames" not in al and (run.get("vars") or {}).get("PREPDECK_IDLE_PROBE") and fr:
        # The probe exits the process without a final flush; count the CSV instead.
        idle = f"~{fr.get('rows_after_probe_start', 0)} rows after frame {PROBE_START_FRAME}"
    return (f"| {name} | {r['kind']} | {run.get('exit_code', '?')} | {short[:40]} | {al.get('startup_ms', '-')} | "
            f"{fnum(fr.get('interval_p50'))}/{fnum(fr.get('interval_p95'))}/{fnum(fr.get('interval_max'), 0)} | "
            f"{fr.get('gaps_over_40ms', '-')} | {fnum(fr.get('update_p95'))} | "
            f"{fnum(fr.get('cpu_p50'))}/{fnum(fr.get('cpu_p95'))} | {idle} | {fnum(fr.get('audio_load_p95'), 1)} | "
            f"{fr.get('over_budget', '-')} / {fr.get('lock_timeouts', '-')} | {fnum(mem.get('private_mb_last'), 0)} | "
            f"{fnum(mem.get('private_growth_mb_per_s'), 3)} | {fnum(mem.get('frames_per_s'), 1)} | "
            f"{fnum(mem.get('kb_per_frame'), 1)} | {fnum(mem.get('page_faults_per_s'), 0)} | "
            f"{fnum(mem.get('cpu_pct_one_core'), 0)} |")


def report(out_dirs: list[Path], brief: bool = False) -> tuple[str, dict]:
    """The Markdown report and the JSON summary for these results folders, user folders scrubbed."""
    lines: list[str] = []
    everything = {}
    for out in out_dirs:
        system = read_json(out / "system.json")
        system.pop("exe", None)  # A path on the measuring PC.
        label = out.resolve().name
        if label in everything:  # The same folder name from two PCs.
            label = f"{label} ({len(everything) + 1})"
        lines += ["", f"## {label}", ""]
        for key in ("version", "source_commit", "zip", "zip_check", "os", "cpu", "memory_gb", "gpus"):
            if key in system:
                lines.append(f"- {key}: {system[key]}")
        done = out / "done.txt"
        lines.append(f"- done.txt: {read_text(done).strip() if done.exists() else 'MISSING'}")
        lines += ["", TABLE_HEADER]
        runs = {}
        runs_dir = out / "runs"
        for run_dir in sorted(runs_dir.glob("*")) if runs_dir.is_dir() else []:
            if run_dir.is_dir():
                runs[run_dir.name] = summarize_run(run_dir)
                lines.append(table_row(run_dir.name, runs[run_dir.name]))
        for name, r in runs.items():
            notes = [r["log"].get(k) for k in ("renderer", "joining", "power") if r["log"].get(k)]
            if notes:
                lines += ["", f"{name}: " + " | ".join(notes)]
        if not brief:
            with tempfile.TemporaryDirectory() as scratch:
                for name, r in runs.items():
                    csv_path = runs_dir / name / "frame-stats.csv"
                    if not csv_path.exists():
                        continue
                    args = analysis_args(name, r["kind"], csv_path, runs_dir, Path(scratch))
                    if args is None:
                        continue
                    text, code = frame_analysis(args)
                    text = text.replace(scratch, "<trimmed>")
                    r["frame_analysis_exit"] = code
                    lines += ["", f"### analyze_frame_stats: {name}", "```", text[:6000], f"(exit {code})", "```"]
        everything[label] = {"system": system, "runs": runs}
    return scrub("\n".join(lines)), scrub(everything)


def main(argv=None) -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out_dirs", nargs="+", type=Path, help="out-sandbox, out-host, out-host-nvgl, ...")
    ap.add_argument("--json", type=Path, help="write the summary as JSON")
    ap.add_argument("--brief", action="store_true", help="the table only, without analyze_frame_stats per run")
    args = ap.parse_args(argv)
    missing = [str(out) for out in args.out_dirs if not out.is_dir()]
    if missing:
        ap.error("not a results folder: " + ", ".join(missing))
    text, summary = report(args.out_dirs, brief=args.brief)
    print(text)
    if args.json:
        args.json.write_text(json.dumps(summary, indent=1, default=str), encoding="utf-8")


if __name__ == "__main__":
    main()
