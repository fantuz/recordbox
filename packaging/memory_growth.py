"""Measure the memory recordbox keeps for every frame it draws and every second it plays (#97).

Starts recordbox in its screenshot benchmark on a new data folder. That mode loads the first demo
track, plays it muted, and draws a new frame every frame without any input. After a warm-up the
check samples the process's private memory, fits a line through the samples, and divides the
growth by the frame rate from the app's own frame statistics. More than --max-kb-per-frame (or
--max-mb-per-s) fails the check.

--playback-seconds writes a synthetic demo track of that length first, waits until the transport
runs, and requires it to keep running through the measurement: the leak in #97 followed the
transport. On a machine without a sound card, --paced-alsa (Linux) builds a test output that
takes audio at the wall-clock rate, so the output callback runs as it does on a real interface.

On one Windows laptop NVIDIA's OpenGL driver (nvoglv64.dll) kept about 115 KB per frame with an
empty library, and Intel's driver on the same laptop kept none. Use --env to choose a GPU, for
example --env SHIM_MCCOMPAT=0x800000001 for the NVIDIA GPU of an Optimus laptop.
"""
from __future__ import annotations

import argparse
import csv
import io
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import time

DEFAULT_MAX_KB_PER_FRAME = 32.0
# The screenshot benchmark ends after 120 frames plus this many (PREPDECK_BENCH's maximum).
BENCH_FRAMES = 36000
REPORT = "memory-growth.json"
# The first of recordbox's demo loops (app/src/demo.rs). The app writes it only if the file is
# missing, imports it, analyses it and loads it on deck 1 for the benchmark.
PLAYBACK_TRACK = "Demo Loop 1 - Night Drive"
PLAYBACK_TITLE = "Night Drive"
PLAYBACK_RATE = 44100
PACED_SOURCE = Path(__file__).with_name("alsa_paced_output.c")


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


def write_playback_track(path: Path, seconds: float) -> None:
    """A stereo 16-bit WAV of `seconds`: a 124 BPM kick over a chord, so analysis finds beats."""
    if not math.isfinite(seconds) or seconds < 1:
        raise CheckError("A playback track needs at least one second")
    beat = round(PLAYBACK_RATE * 60 / 124)
    one_beat = bytearray()
    for i in range(beat):
        t = i / PLAYBACK_RATE
        kick = math.sin(2 * math.pi * 55 * t) * max(0.0, 1 - t / 0.08)
        chord = 0.15 * (math.sin(2 * math.pi * 220 * t) + math.sin(2 * math.pi * 277.2 * t))
        left = int(9000 * (kick + chord))
        right = int(9000 * (0.9 * kick + chord))
        one_beat += struct.pack("<hh", left, right)
    frames = int(seconds * PLAYBACK_RATE)
    data = (bytes(one_beat) * (frames // beat + 1))[:frames * 4]
    path.parent.mkdir(parents=True, exist_ok=True)
    header = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack(
        "<IHHIIHH", 16, 1, 2, PLAYBACK_RATE, PLAYBACK_RATE * 4, 4, 16) + b"data" + struct.pack("<I", len(data))
    path.write_bytes(header + data)


def paced_alsa_config(plugin: Path) -> str:
    """An ALSA configuration whose default output is the paced test device."""
    if '"' in str(plugin) or "\\" in str(plugin):
        raise CheckError(f"Unsupported characters in the plugin path {plugin}")
    return ("</usr/share/alsa/alsa.conf>\n"
            f'pcm_type.paced {{ lib "{plugin}" }}\n'
            "pcm.!default { type paced }\n")


def build_paced_alsa(folder: Path) -> Path:
    """Compile packaging/alsa_paced_output.c (needs cc and the ALSA headers) into `folder`."""
    compiler = shutil.which("cc") or shutil.which("gcc")
    if not sys.platform.startswith("linux") or not compiler:
        raise CheckError("--paced-alsa needs Linux and a C compiler")
    plugin = folder / "libasound_module_pcm_paced.so"
    result = subprocess.run([compiler, "-O2", "-fPIC", "-DPIC", "-shared", "-o", str(plugin), str(PACED_SOURCE), "-lasound"],
                            capture_output=True, text=True)
    if result.returncode != 0:
        raise CheckError(f"Could not build the paced ALSA output: {result.stderr.strip()}")
    return plugin


def paced_alsa_environment(folder: Path) -> dict[str, str]:
    """Build the paced output in `folder` and return the environment that selects it.

    ALSA reads ALSA_CONFIG_PATH as a list split at spaces and colons, so `folder` has neither."""
    if any(c.isspace() or c == ":" for c in str(folder)):
        raise CheckError(f"ALSA cannot read a configuration under {folder!s}: it has a space or a colon")
    config = folder / "alsa-paced.conf"
    config.write_text(paced_alsa_config(build_paced_alsa(folder)), encoding="utf-8")
    return {"ALSA_CONFIG_PATH": str(config)}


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


def stats_rows(csv_text: str, column: str | None = None) -> list[tuple[float, str]]:
    """(t_s, value of `column`) for each complete row of the app's frame statistics CSV.

    The CSV quotes slowest_step, which contains commas, so it is read with the csv module."""
    reader = csv.reader(io.StringIO(csv_text))
    header = next(reader, None)
    if not header:
        return []
    at = header.index(column) if column in header else None
    rows = []
    for cells in reader:
        if len(cells) != len(header):
            continue  # The row being written when the process stopped.
        try:
            rows.append((float(cells[0]), cells[at] if at is not None else ""))
        except ValueError:
            continue
    return rows


def frame_rate(csv_text: str, window: float) -> float | None:
    """Frames per second over the last `window` seconds of the app's frame statistics CSV."""
    rows = []
    for t, skipped in stats_rows(csv_text, "skipped_rows"):
        try:
            rows.append((t, int(skipped or 0)))
        except ValueError:
            continue
    if not rows:
        return None
    last = rows[-1][0]
    recent = [row for row in rows if row[0] >= last - window]
    if len(recent) < 10 or recent[-1][0] <= recent[0][0]:
        return None
    # Rows the stats writer had to drop still were frames.
    frames = len(recent) - 1 + sum(skipped for _, skipped in recent[1:])
    return frames / (recent[-1][0] - recent[0][0])


def playback_started(csv_text: str) -> bool:
    """Whether any frame so far saw a running transport."""
    return any(value == "1" for _, value in stats_rows(csv_text, "transport_running"))


def transport_share(csv_text: str, window: float) -> float | None:
    """The share of frames in the last `window` seconds that saw a running transport."""
    rows = stats_rows(csv_text, "transport_running")
    if not rows or not any(value in ("0", "1") for _, value in rows):
        return None
    last = rows[-1][0]
    recent = [value == "1" for t, value in rows if t >= last - window]
    return sum(recent) / len(recent)


def verdict(growth_bytes_per_s: float, frames_per_s: float, max_kb_per_frame: float,
            max_mb_per_s: float | None = None) -> dict:
    kb_per_frame = growth_bytes_per_s / 1024 / frames_per_s
    mb_per_s = growth_bytes_per_s / 1024**2
    result = {"growth_mb_per_s": round(mb_per_s, 3), "frames_per_s": round(frames_per_s, 1),
              "kb_per_frame": round(kb_per_frame, 3), "max_kb_per_frame": max_kb_per_frame,
              "passed": kb_per_frame <= max_kb_per_frame}
    if max_mb_per_s is not None:
        result["max_mb_per_s"] = max_mb_per_s
        result["passed"] = result["passed"] and mb_per_s <= max_mb_per_s
    return result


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
            max_kb_per_frame: float, extra_env: dict[str, str], max_growth_mib: float = 512.0,
            playback_s: float = 0.0, start_timeout: float = 300.0, paced_alsa: bool = False,
            max_mb_per_s: float | None = None) -> dict:
    """Runs `command --screenshot <png>` and returns the report it also writes to `output`.

    With `playback_s`, the warm-up starts when the transport does, and a transport that stops
    before the measurement ends fails the run."""
    output.mkdir(parents=True, exist_ok=True)
    report = {"status": "failed", "warmup_s": warmup, "measure_s": measure_s, "extra_env": extra_env,
              "max_growth_mib": max_growth_mib}
    if playback_s:
        report.update(playback_track_s=playback_s, paced_alsa=paced_alsa)
    incomplete = None
    cleanup: list[Path] = []
    try:
        with tempfile.TemporaryDirectory(prefix="recordbox memory ", ignore_cleanup_errors=True) as temporary:
            root = Path(temporary)
            frame_stats = root / "frame-stats.csv"
            environment = run_environment(dict(os.environ), root / "data", frame_stats, extra_env)
            if playback_s:
                write_playback_track(root / "data" / "Demo Tracks" / f"{PLAYBACK_TRACK}.wav", playback_s)
                environment["PREPDECK_SHOT_TRACK"] = PLAYBACK_TITLE
            if paced_alsa:
                # Beside, not inside, the data folder: ALSA cannot read a path with spaces.
                alsa = Path(tempfile.mkdtemp(prefix="recordbox-alsa-"))
                cleanup.append(alsa)
                environment.update(paced_alsa_environment(alsa))
            log_path = output / "application.log"
            samples: list[tuple[float, int]] = []
            with log_path.open("wb") as log:
                process = subprocess.Popen(command + ["--screenshot", str(root / "window.png")], cwd=root,
                                           env=environment, stdout=log, stderr=subprocess.STDOUT)
                try:
                    read, metric = memory_reader(process)
                    report["metric"] = metric
                    launched = time.monotonic()
                    # Without playback the warm-up counts from launch; with it, from the first
                    # frame that saw the transport running.
                    started = None if playback_s else launched
                    baseline = None
                    while process.poll() is None:
                        now = time.monotonic()
                        if started is None:
                            text = frame_stats.read_text(encoding="utf-8", errors="replace") if frame_stats.exists() else ""
                            if playback_started(text):
                                started = now
                                report["playback_started_s"] = round(now - launched, 1)
                            elif now - launched >= start_timeout:
                                incomplete = f"Playback did not start within {start_timeout:g} s; see application.log"
                                break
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
                        elapsed = now - started if started is not None else -1.0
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
            report["series_mb"] = [[round(t, 1), round(used / 1024**2, 2)] for t, used in samples]
        if incomplete:
            raise CheckError(incomplete)
        if playback_s:
            share = transport_share(csv_text, measure_s)
            report["transport_share"] = None if share is None else round(share, 3)
            if share is None or share < 0.9:
                raise CheckError(f"The transport ran for only {0 if share is None else round(100 * share)} % of the "
                                 "measured frames; use a longer --playback-seconds")
        growth = slope(samples)
        fps = frame_rate(csv_text, measure_s)
        if not fps:
            raise CheckError("recordbox wrote no frame statistics")
        report.update(verdict(growth, fps, max_kb_per_frame, max_mb_per_s))
        report["status"] = "passed" if report["passed"] else "failed"
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        for folder in cleanup:
            shutil.rmtree(folder, ignore_errors=True)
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
    parser.add_argument("--max-mb-per-s", type=float, default=None,
                        help="also fail above this growth in MB per second (default: no limit)")
    parser.add_argument("--playback-seconds", type=float, default=0.0,
                        help="write a synthetic demo track this long and measure while it plays (default: the app's demos)")
    parser.add_argument("--start-timeout", type=float, default=300.0,
                        help="seconds to wait for the transport with --playback-seconds (default 300)")
    parser.add_argument("--paced-alsa", action="store_true",
                        help="Linux without a sound card: build and use a test output paced at the wall-clock rate")
    parser.add_argument("--env", action="append", default=[], metavar="NAME=VALUE", help="extra environment for recordbox")
    args = parser.parse_args()
    if (not all(map(math.isfinite, (args.warmup, args.measure, args.interval)))
            or args.warmup < 0 or args.measure <= 0 or args.interval <= 0):
        parser.error("Use finite times, nonnegative --warmup, positive --measure and --interval")
    if not math.isfinite(args.max_growth_mib) or args.max_growth_mib <= 0:
        parser.error("--max-growth-mib must be finite and positive")
    if args.max_mb_per_s is not None and not (math.isfinite(args.max_mb_per_s) and args.max_mb_per_s > 0):
        parser.error("--max-mb-per-s must be finite and positive")
    if args.playback_seconds and not (math.isfinite(args.playback_seconds) and args.playback_seconds >= args.warmup + args.measure + 60):
        parser.error("--playback-seconds must cover the warm-up, the measurement and a minute of analysis")
    if not math.isfinite(args.start_timeout) or args.start_timeout <= 0:
        parser.error("--start-timeout must be finite and positive")
    try:
        report = measure([str(args.executable.resolve())], args.output.resolve(), warmup=args.warmup,
                         measure_s=args.measure, interval=args.interval, max_kb_per_frame=args.max_kb_per_frame,
                         extra_env=parse_assignments(args.env), max_growth_mib=args.max_growth_mib,
                         playback_s=args.playback_seconds, start_timeout=args.start_timeout,
                         paced_alsa=args.paced_alsa, max_mb_per_s=args.max_mb_per_s)
    except (CheckError, OSError) as error:
        parser.exit(2, f"Memory check did not complete: {error}\n")
    print(json.dumps(report, indent=2))
    if not report["passed"]:
        limit = f", {report['max_mb_per_s']:g} MB/s" if "max_mb_per_s" in report else ""
        parser.exit(1, f"recordbox kept {report['kb_per_frame']} KB per frame, {report['growth_mb_per_s']} MB/s "
                       f"(limits {report['max_kb_per_frame']:g} KB per frame{limit})\n")


if __name__ == "__main__":
    main()
