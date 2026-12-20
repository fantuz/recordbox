"""Create or check a paired Active Censor monitoring probe. See docs/CENSOR-COMPARISON.md."""

import argparse
from array import array
import json
import math
from pathlib import Path
import struct
import sys
import wave


RATE = 48_000
FRAMES = 20 * RATE
CS = RATE // 100  # All window boundaries below are in centiseconds.


def make_probe(path):
    # A repeated 10 ms block keeps generation cheap. All tones have whole
    # periods in each block and the same peak, about -18 dBFS.
    def tone(left, right):
        return b"".join(struct.pack("<h", round(4096 * math.sin(math.tau * f * i / RATE)))
                        for i in range(CS) for f in (left, right))

    with path.open("xb") as output, wave.open(output, "wb") as wav:
        wav.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
        quiet = bytes(4 * CS)
        wav.writeframes(quiet * 20 + tone(1200, 1200) * 30 + quiet * 50
                        + tone(400, 600) * 1800
                        + quiet * 50 + tone(1600, 1600) * 30 + quiet * 20)


def read_take(path):
    if path.stat().st_size > FRAMES * 4 + 1024 * 1024:
        raise ValueError("trim each recording to the 20-second probe")
    with wave.open(str(path), "rb") as wav:
        if wav.getparams()[:4] != (2, 2, RATE, FRAMES):
            raise ValueError("expected 20 s stereo PCM16 WAV at 48 kHz")
        samples = array("h", wav.readframes(FRAMES))
    if len(samples) != 2 * FRAMES:
        raise ValueError("truncated recording")
    if sys.byteorder != "little":
        samples.byteswap()
    return samples


def rms(samples):
    return math.hypot(*samples) / math.sqrt(len(samples))


def tone_rms(samples, hz):
    # Measure the expected tone independent of phase. Equal RMS alone would
    # also accept unrelated channels or a pitch-shifted monitor as dry.
    period = RATE // hz
    folded = [sum(samples[i::period]) for i in range(period)]
    angle = math.tau / period
    amp = math.hypot(*(sum(x * fn(i * angle) for i, x in enumerate(folded))
                       for fn in (math.cos, math.sin)))
    return math.sqrt(2) * amp / len(samples)


def check_channel(samples, path, side):
    def window(a, b):
        return samples[a * CS:b * CS]

    def require(condition, reason):
        if not condition:
            raise ValueError(f"{path} {'LR'[side]}: {reason}")

    freq = (400, 600)[side]
    reference = rms(window(150, 200))
    require(reference >= 128, "missing or weak reference")
    require(max(samples) < 32767 and min(samples) > -32768, "clipped recording")

    def original(chunk, hz):
        level = rms(chunk)
        return (0.89 * reference <= level <= 1.12 * reference
                and tone_rms(chunk, hz) >= 0.98 * level)

    quiet = reference * 10 ** (-36 / 20)
    for start, end, hz in ((20, 50, 1200), (1950, 1980, 1600)):
        require(original(window(start + 2, end - 2), hz)
                and rms(window(start - 5, start - 2)) <= quiet
                and rms(window(end + 2, end + 5)) <= quiet, "check marker alignment")
    for a, b in ((150, 200), (650, 680), (1100, 1180), (1620, 1700), (1750, 1850)):
        require(original(window(a, b), freq), "check bypass, routing and recovery")
    closed, deselected = window(400, 500), window(800, 900)
    if path == "master":
        require(rms(closed) <= quiet and original(deselected, freq), "failed fader control")
    else:
        require(original(closed, freq) and rms(deselected) <= quiet, "failed CUE isolation")

    # V.BRAKE 1/16 should have stopped by now. Check every 100 ms on
    # each side rather than averaging a drop-out or leak into a verdict.
    onset = window(1200, 1220)
    blocks = [window(i, i + 10) for i in range(1300, 1580, 10)]
    peak = max(map(rms, blocks))
    if peak <= quiet:
        # Simple muting or a stalled playback cannot establish V.BRAKE.
        level = rms(onset)
        cycles = sum(a < 0 <= b for a, b in zip(onset, onset[1:]))
        require(level >= 0.1 * reference and tone_rms(onset, freq) < 0.8 * level
                and 2 <= cycles < 0.9 * freq * len(onset) / RATE,
                "missing brake transition")
        result = "processed"
    elif original(onset, freq) and all(original(block, freq) for block in blocks):
        result = "dry"
    else:
        raise ValueError(f"{path} {'LR'[side]}: ambiguous censor interval")
    return result, round(20 * math.log10(peak / reference), 2) if peak else None


def compare(master, cue):
    report = {"cue": "inconclusive", "meter": "unobserved"}
    try:
        for name, path in (("master", master), ("cue", cue)):
            samples = read_take(path)
            left, right = (check_channel(samples[i::2], name, i) for i in (0, 1))
            if left[0] != right[0]:
                raise ValueError(f"{name} channels disagree")
            if name == "master" and left[0] != "processed":
                raise ValueError("master did not confirm the effect")
            report[name] = left[0]
            report[name + "_max_rms_change_db"] = [left[1], right[1]]
    except OSError:
        report["reason"] = "missing or unreadable recording"
    except (EOFError, ValueError, wave.Error, struct.error) as error:
        report["reason"] = str(error) or "invalid WAV"
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("probe").add_argument("output", type=Path)
    check = commands.add_parser("compare")
    check.add_argument("master", type=Path)
    check.add_argument("cue", type=Path)
    check.add_argument("--expect", choices=("processed", "dry"), help="fail on a different CUE observation")
    args = parser.parse_args()
    if args.command == "probe":
        try:
            make_probe(args.output)
        except OSError as error:
            parser.error(str(error))
        return 0
    result = compare(args.master, args.cue)
    print(json.dumps(result, sort_keys=True))
    mismatch = args.expect is not None and result["cue"] != args.expect
    return int(result["cue"] == "inconclusive" or mismatch)


if __name__ == "__main__":
    sys.exit(main())
