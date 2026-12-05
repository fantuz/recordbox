"""Measure the memory recordbox keeps for every frame it draws (#97).

Starts recordbox in its screenshot benchmark on a new, empty data folder. That mode draws a new
frame every frame without any input. After a warm-up the check samples the process's private
memory, fits a line through the samples, and divides the growth by the frame rate from the app's
own frame statistics. More than --max-kb-per-frame fails the check.

On one Windows laptop NVIDIA's OpenGL driver (nvoglv64.dll) kept about 115 KB per frame with an
empty library, and Intel's driver on the same laptop kept none. Use --env to choose a GPU, for
example --env SHIM_MCCOMPAT=0x800000001 for the NVIDIA GPU of an Optimus laptop.
"""
from __future__ import annotations

import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

DEFAULT_MAX_KB_PER_FRAME = 32.0
# The screenshot benchmark ends after 120 frames plus this many (PREPDECK_BENCH's maximum).
BENCH_FRAMES = 36000
REPORT = "memory-growth.json"


class CheckError(Exception):
    pass


def parse_assignments(values: list[str]) -> dict[str, str]:
    environment = {}
    for value in values:
        name, separator, setting = value.partition("=")
        if not separator or not name or "\0" in value:
            raise CheckError(f"Expected NAME=VALUE, got {value!r}")
        environment[name] = setting
    return environment


def run_environment(base: dict[str, str], data: Path, frame_stats: Path, extra: dict[str, str]) -> dict[str, str]:
    """The benchmark's environment: no inherited research flags, a new data folder, no MIDI."""
    def reserved(name: str) -> bool:
        key = name.upper()
        return key.startswith("PREPDECK_") or key == "RECORDBOX_FRAME_STATS"

    if any(reserved(key) for key in extra):
        raise CheckError("Benchmark data, frame statistics, and research options are set by the benchmark.")
    environment = {key: value for key, value in base.items() if not reserved(key)}
    environment.update(extra)
    environment.update(PREPDECK_DATA=str(data), PREPDECK_BENCH=str(BENCH_FRAMES), PREPDECK_MIDI="off",
                       RECORDBOX_FRAME_STATS=str(frame_stats))
    return environment


def memory_reader(process: subprocess.Popen):
    """A function returning the process's private memory in bytes, and what it measures."""
    if sys.platform == "win32":
        import ctypes
        from ctypes import wintypes

        class Counters(ctypes.Structure):  # PROCESS_MEMORY_COUNTERS_EX
            _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in (
                    "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
                    "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
                    "PrivateUsage")]

        query = ctypes.WinDLL("kernel32", use_last_error=True).K32GetProcessMemoryInfo
        query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
        query.restype = wintypes.BOOL
        # The handle CreateProcess returned to subprocess has full access to the child.
        handle = wintypes.HANDLE(int(process._handle))

        def private_bytes() -> int:
            counters = Counters()
            counters.cb = ctypes.sizeof(Counters)
            if not query(handle, ctypes.byref(counters), counters.cb):
                raise OSError(f"GetProcessMemoryInfo failed with error {ctypes.get_last_error()}")
            return counters.PrivateUsage
        return private_bytes, "private bytes (commit charge)"
    if sys.platform.startswith("linux"):
        status = Path(f"/proc/{process.pid}/status")

        def anonymous_bytes() -> int:
            fields = dict(line.split(":", 1) for line in status.read_text().splitlines() if ":" in line)
            return sum(int(fields.get(name, "0 kB").split()[0]) for name in ("RssAnon", "VmSwap")) * 1024
        return anonymous_bytes, "anonymous resident and swapped bytes"

    def resident_bytes() -> int:
        result = subprocess.run(["ps", "-o", "rss=", "-p", str(process.pid)], capture_output=True, text=True, check=True)
        return int(result.stdout.strip()) * 1024
    return resident_bytes, "resident bytes"


def slope(samples: list[tuple[float, int]]) -> float:
    """Least-squares growth of (seconds, bytes) samples, in bytes per second."""
    if len(samples) < 3:
        raise CheckError(f"Too few memory samples ({len(samples)})")
    count = len(samples)
    mean_t = sum(t for t, _ in samples) / count
    mean_bytes = sum(value for _, value in samples) / count
    spread = sum((t - mean_t) ** 2 for t, _ in samples)
    if spread <= 0:
        raise CheckError("The memory samples share one timestamp")
    return sum((t - mean_t) * (value - mean_bytes) for t, value in samples) / spread


def frame_rate(csv_text: str, window: float) -> float | None:
    """Frames per second over the last `window` seconds of the app's frame statistics CSV."""
    lines = csv_text.splitlines()
    if not lines:
        return None
    header = lines[0].split(",")
    skipped_at = header.index("skipped_rows") if "skipped_rows" in header else None
    rows = []
    for line in lines[1:]:
        cells = line.split(",")
        try:
            skipped = int(cells[skipped_at] or 0) if skipped_at is not None else 0
            rows.append((float(cells[0]), skipped))
        except (ValueError, IndexError):
            continue  # The row being written when the process stopped.
    if not rows:
        return None
    last = rows[-1][0]
    recent = [row for row in rows if row[0] >= last - window]
    if len(recent) < 10 or recent[-1][0] <= recent[0][0]:
        return None
    # Rows the stats writer had to drop still were frames.
    frames = len(recent) - 1 + sum(skipped for _, skipped in recent[1:])
    return frames / (recent[-1][0] - recent[0][0])


def verdict(growth_bytes_per_s: float, frames_per_s: float, max_kb_per_frame: float) -> dict:
    kb_per_frame = growth_bytes_per_s / 1024 / frames_per_s
    return {"growth_mb_per_s": round(growth_bytes_per_s / 1024**2, 3), "frames_per_s": round(frames_per_s, 1),
            "kb_per_frame": round(kb_per_frame, 3), "max_kb_per_frame": max_kb_per_frame,
            "passed": kb_per_frame <= max_kb_per_frame}


def renderer_line(log_text: str) -> str | None:
    """The OpenGL driver recordbox printed at startup, if it did."""
    for line in log_text.splitlines():
        if line.startswith("renderer: "):
            return line[len("renderer: "):].strip()
    return None


def stop(process: subprocess.Popen) -> None:
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def measure(command: list[str], output: Path, *, warmup: float, measure_s: float, interval: float,
            max_kb_per_frame: float, extra_env: dict[str, str], max_growth_mib: float = 512.0) -> dict:
    """Runs `command --screenshot <png>` and returns the report it also writes to `output`."""
    output.mkdir(parents=True, exist_ok=True)
    report = {"status": "failed", "warmup_s": warmup, "measure_s": measure_s, "extra_env": extra_env,
              "max_growth_mib": max_growth_mib}
    incomplete = None
    try:
        with tempfile.TemporaryDirectory(prefix="recordbox memory ", ignore_cleanup_errors=True) as temporary:
            root = Path(temporary)
            frame_stats = root / "frame-stats.csv"
            environment = run_environment(dict(os.environ), root / "data", frame_stats, extra_env)
            log_path = output / "application.log"
            samples: list[tuple[float, int]] = []
            with log_path.open("wb") as log:
                process = subprocess.Popen(command + ["--screenshot", str(root / "window.png")], cwd=root,
                                           env=environment, stdout=log, stderr=subprocess.STDOUT)
                try:
                    read, metric = memory_reader(process)
                    report["metric"] = metric
                    started = time.monotonic()
                    baseline = None
                    while process.poll() is None:
                        elapsed = time.monotonic() - started
                        try:
                            used = read()
                        except (OSError, ValueError, subprocess.CalledProcessError) as error:
                            incomplete = f"Could not sample the application: {error}"
                            break
                        if baseline is None:
                            baseline = used
                        grew_mib = (used - baseline) / 1024**2
                        if grew_mib >= max_growth_mib:
                            report["stopped_at_growth_mib"] = round(grew_mib, 1)
                            incomplete = f"Stopped at the {max_growth_mib:g} MiB growth limit"
                            break
                        if elapsed >= warmup:
                            samples.append((elapsed - warmup, used))
                        if elapsed >= warmup + measure_s:
                            break
                        time.sleep(interval)
                    ended = process.poll() is not None
                    report["ended_before_measurement"] = ended
                    if ended and incomplete is None:
                        incomplete = f"recordbox exited early with code {process.returncode}; see application.log"
                finally:
                    stop(process)
            csv_text = frame_stats.read_text(encoding="utf-8", errors="replace") if frame_stats.exists() else ""
        if csv_text:
            (output / "frame-stats.csv").write_text(csv_text, encoding="utf-8")
        report["renderer"] = renderer_line(log_path.read_text(encoding="utf-8", errors="replace"))
        report["samples"] = len(samples)
        if samples:
            report["observed_measure_s"] = round(samples[-1][0] - samples[0][0], 3)
            report["first_mb"] = round(samples[0][1] / 1024**2, 1)
            report["last_mb"] = round(samples[-1][1] / 1024**2, 1)
        if incomplete:
            raise CheckError(incomplete)
        growth = slope(samples)
        fps = frame_rate(csv_text, measure_s)
        if not fps:
            raise CheckError("recordbox wrote no frame statistics")
        report.update(verdict(growth, fps, max_kb_per_frame))
        report["status"] = "passed" if report["passed"] else "failed"
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        (output / REPORT).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--executable", type=Path, required=True, help="recordbox executable (extracted package or build)")
    parser.add_argument("--output", type=Path, required=True, help=f"folder for {REPORT} and application.log")
    parser.add_argument("--warmup", type=float, default=15.0, help="seconds before sampling (default 15)")
    parser.add_argument("--measure", type=float, default=30.0, help="seconds of sampling (default 30)")
    parser.add_argument("--interval", type=float, default=1.0, help="seconds between samples (default 1)")
    parser.add_argument("--max-kb-per-frame", type=float, default=DEFAULT_MAX_KB_PER_FRAME,
                        help=f"growth that fails the check (default {DEFAULT_MAX_KB_PER_FRAME:g})")
    parser.add_argument("--max-growth-mib", type=float, default=512.0,
                        help="stop the test when process memory grows by this many MiB (default 512)")
    parser.add_argument("--env", action="append", default=[], metavar="NAME=VALUE", help="extra environment for recordbox")
    args = parser.parse_args()
    if (not all(map(math.isfinite, (args.warmup, args.measure, args.interval)))
            or args.warmup < 0 or args.measure <= 0 or args.interval <= 0):
        parser.error("Use finite times, nonnegative --warmup, positive --measure and --interval")
    if not math.isfinite(args.max_growth_mib) or args.max_growth_mib <= 0:
        parser.error("--max-growth-mib must be finite and positive")
    try:
        report = measure([str(args.executable.resolve())], args.output.resolve(), warmup=args.warmup,
                         measure_s=args.measure, interval=args.interval, max_kb_per_frame=args.max_kb_per_frame,
                         extra_env=parse_assignments(args.env), max_growth_mib=args.max_growth_mib)
    except (CheckError, OSError) as error:
        parser.exit(2, f"Memory check did not complete: {error}\n")
    print(json.dumps(report, indent=2))
    if not report["passed"]:
        parser.exit(1, f"recordbox kept {report['kb_per_frame']} KB per frame (limit {report['max_kb_per_frame']:g})\n")


if __name__ == "__main__":
    main()
