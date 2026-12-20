"""Validate #148 PCM takes with the same windowed comparison used by DJs."""
import argparse
import csv
import io
import json
import math
from pathlib import Path
import wave

from compare_fx_levels import compare


def read_pair(dry_path, wet_path, *, rate=48000, seconds=1):
    result = io.StringIO()
    with wave.open(str(dry_path)) as dry, wave.open(str(wet_path)) as wet:
        if (dry.getframerate(), dry.getnchannels(), dry.getnframes()) != (rate, 2, rate * seconds):
            raise ValueError(f"Expected {seconds} s of stereo at {rate} Hz in {Path(dry_path).name}")
        compare(dry, wet, result, window_ms=100)
    result.seek(0)
    return list(csv.DictReader(result))


def validate_windows(windows, expected, *, rate=48000, seconds=1):
    count = seconds * 10
    if len(windows) != count or len(expected) != count:
        label = "ten" if count == 10 else str(count)
        raise ValueError(f"The aligned recording needs {label} 100 ms windows")
    for i, (row, delta) in enumerate(zip(windows, expected)):
        if int(row["frames"]) != rate // 10 or float(row["offset_s"]) != i / 10:
            raise ValueError("Misaligned recording")
        if not row["wet_minus_dry_db"] or delta is None or not math.isclose(
                float(row["wet_minus_dry_db"]), delta, abs_tol=0.05):
            raise ValueError(f"PCM and floating-point deltas disagree in window {i}")
        if any(not math.isfinite(float(row[key])) or float(row[key]) > 0
               for key in ("dry_peak_dbfs", "wet_peak_dbfs")):
            raise ValueError("Invalid sample peak")


EFFECTS = {"Delay", "RevDelay", "MtDelay", "Echo", "PitchEcho", "LowCutEcho",
           "PingPong", "Reverb", "UpEcho", "DownEcho", "Spiral", "SpiralUp",
           "SpiralDown", "ReverbUp", "ReverbDown", "EchoReverb"}


def check(root):
    report = json.loads((root / "beat-fx-levels.json").read_text(encoding="utf-8"))
    cases = [case for case in report["cases"] if case["target"] == "master"
             and (case["sample_rate"], case["block_frames"]) == (48000, 512)]
    expected = {(effect, depth) for effect in EFFECTS for depth in (25, 50, 75)}
    actual = {(c["effect"], c["level_percent"]) for c in cases}
    if actual != expected or len(cases) != len(expected):
        raise ValueError("Incomplete or duplicate set of master takes")
    rows = []
    for tap in ("rec", "output"):
        dry = root / f"beat-fx-levels-{tap}-bypass.wav"
        for case in cases:
            effect, depth = case["effect"], case["level_percent"]
            path = root / f"beat-fx-levels-{tap}-{effect}-{depth}.wav"
            windows = read_pair(dry, path)
            try:
                validate_windows(windows, case[tap]["rms_delta_db_100ms"])
            except ValueError as err:
                raise ValueError(f"{path.name} failed. {err}") from err
            rows.extend(dict(tap=tap, effect=effect, level_percent=depth, **w) for w in windows)
    with (root / "beat-fx-levels.csv").open("w", newline="", encoding="utf-8") as output:
        writer = csv.DictWriter(output, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)
    print(f"Compared {2 * len(cases)} stereo takes across {len(rows)} aligned windows.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    check(parser.parse_args().folder)
