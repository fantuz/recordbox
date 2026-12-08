"""Compare aligned Recordbox PCM WAV takes, without any level matching or resampling."""

import argparse
import csv
import math
import struct
import sys
import wave


def levels(data):
    total, peak, count = 0, 0, 0
    for (sample,) in struct.iter_unpack("<h", data):
        total += sample * sample
        peak = max(peak, abs(sample))
        count += 1
    return math.sqrt(total / count) / 32768, peak / 32768


def dbfs(value):
    return 20 * math.log10(value) if value > 0 else None


def display(value):
    return "" if value is None else f"{value:.3f}"


def compare(dry, wet, out, *, dry_start=0, wet_start=0, frames=None, window_ms=100):
    spec = (dry.getframerate(), dry.getnchannels(), dry.getsampwidth())
    if spec != (wet.getframerate(), wet.getnchannels(), wet.getsampwidth()):
        raise ValueError("takes must have the same sample rate, channels and bit depth")
    rate, channels, width = spec
    if width != 2 or not 1 <= channels <= 2 or not 8_000 <= rate <= 192_000:
        raise ValueError("expected mono or stereo 16-bit PCM at 8 to 192 kHz")
    if not 10 <= window_ms <= 1000 or dry_start < 0 or wet_start < 0:
        raise ValueError("use non-negative offsets and windows from 10 to 1000 ms")
    dry_left, wet_left = dry.getnframes() - dry_start, wet.getnframes() - wet_start
    if frames is None:
        if dry_left != wet_left:
            raise ValueError("take lengths differ; choose an aligned common range with --frames")
        frames = dry_left
    if not 0 < frames <= min(dry_left, wet_left, 120 * rate):
        raise ValueError("selected range must exist in both takes and be at most 120 seconds")

    dry.setpos(dry_start)
    wet.setpos(wet_start)
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(("offset_s", "frames", "dry_rms_dbfs", "wet_rms_dbfs",
                     "wet_minus_dry_db", "dry_peak_dbfs", "wet_peak_dbfs"))
    window = rate * window_ms // 1000
    for at in range(0, frames, window):
        n = min(window, frames - at)
        dry_data, wet_data = dry.readframes(n), wet.readframes(n)
        if len(dry_data) != n * channels * width or len(wet_data) != len(dry_data):
            raise ValueError("truncated PCM data in the selected range")
        dry_rms, dry_peak = map(dbfs, levels(dry_data))
        wet_rms, wet_peak = map(dbfs, levels(wet_data))
        delta = wet_rms - dry_rms if dry_rms is not None and wet_rms is not None else None
        writer.writerow((f"{at / rate:.6f}", n, display(dry_rms), display(wet_rms),
                         display(delta), display(dry_peak), display(wet_peak)))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("dry")
    p.add_argument("wet")
    p.add_argument("--dry-start", type=int, default=0, help="first dry sample frame (not bytes)")
    p.add_argument("--wet-start", type=int, default=0, help="first wet sample frame (not bytes)")
    p.add_argument("--frames", type=int, help="number of aligned frames in each take")
    p.add_argument("--window-ms", type=int, default=100)
    args = p.parse_args()
    try:
        with wave.open(args.dry, "rb") as dry, wave.open(args.wet, "rb") as wet:
            compare(dry, wet, sys.stdout, dry_start=args.dry_start, wet_start=args.wet_start,
                    frames=args.frames, window_ms=args.window_ms)
    except (OSError, EOFError, ValueError, wave.Error) as exc:
        p.error(str(exc))


if __name__ == "__main__":
    main()
