"""Black-box A/B of Recordbox's effects against rekordbox 7.3.0 (#182).

No rekordbox audio is committed or downloaded. The maintainer plays one generated test track
through both applications, records each output the same way, and describes the recordings
in a manifest. This script then aligns every take on the track's marker, matches its level
with the session's dry take and compares the two applications. The capture procedure is in
docs/FX-AB-REKORDBOX.md.

    python packaging/fx_ab_rekordbox.py signal --out ab --rate 48000
    python packaging/fx_ab_rekordbox.py template --app rekordbox --rate 48000 > ab/rekordbox/manifest.json
    python packaging/fx_ab_rekordbox.py analyse ab/rekordbox/manifest.json --markdown rb.md
    python packaging/fx_ab_rekordbox.py compare ab/rekordbox/manifest.json ab/recordbox/manifest.json \
        --json ab.json --markdown ab.md

Standard library only, so it runs on the capture PC without installing anything.
"""

import argparse
import hashlib
import json
import math
import struct
import sys
from array import array
from pathlib import Path

SIGNAL_FORMAT = "recordbox-fx-ab-signal-v1"
CAPTURE_FORMAT = "recordbox-fx-ab-capture-v1"
RESULT_FORMAT = "recordbox-fx-ab-result-v1"
BPM = 120
BEATS = 120
MARKER_HZ = 1000.0
MARKER_MS = 10.0
SINE_HZ = 1000.0
SINE_AMPLITUDE = 0.25
IMPULSE_AMPLITUDE = 0.5
DROP_DB = 40.0
CUT_DB = 20.0
NULL_SECTIONS = ("impulse", "impulses", "sine", "sweep", "noise", "drums")
# Sections in beats: (name, start beat, signal length in beats or None for a single event,
# the beat where the following silence ends).
LAYOUT = (
    ("marker", 4, None, 8),
    ("impulse", 8, None, 24),
    ("impulses", 24, 4, 32),
    ("sine", 32, 16, 52),
    ("sweep", 52, 16, 72),
    ("noise", 72, 8, 88),
    ("drums", 88, 16, 112),
    ("end_marker", 112, None, 116),
)


class CaptureError(Exception):
    pass


# ------------------------------------------------------------------------------- the signal

class Xorshift:
    def __init__(self, seed):
        self.state = seed

    def uniform(self):
        s = self.state
        s ^= (s << 13) & 0xFFFFFFFF
        s ^= s >> 17
        s ^= (s << 5) & 0xFFFFFFFF
        self.state = s
        return (s >> 8) / 16777216.0


def beat_s(beat):
    return beat * 60.0 / BPM


def burst(rate, hz, ms, amplitude, edge_ms=1.0):
    n, edge = int(rate * ms / 1000), max(1, int(rate * edge_ms / 1000))
    out = []
    for i in range(n):
        w = min(1.0, i / edge, (n - 1 - i) / edge)
        w = 0.5 - 0.5 * math.cos(math.pi * max(0.0, w))
        out.append(amplitude * w * math.sin(2 * math.pi * hz * i / rate))
    return out


def sweep_band(rate, seconds):
    return 20.0, min(20000.0, 0.45 * rate), seconds


def make_signal(rate):
    """The mono test track and its timeline. Deterministic for a given rate."""
    total = int(beat_s(BEATS) * rate)
    x = [0.0] * total
    sections = []
    rng = Xorshift(0x2468ACE1)

    def place(at, samples):
        for i, v in enumerate(samples):
            x[at + i] += v

    for name, start, length, tail in LAYOUT:
        at = int(beat_s(start) * rate)
        if name in ("marker", "end_marker"):
            place(at, burst(rate, MARKER_HZ, MARKER_MS, 0.5))
            end = at + int(rate * MARKER_MS / 1000)
        elif name == "impulse":
            x[at] = IMPULSE_AMPLITUDE
            end = at + 1
        elif name == "impulses":
            for b in range(length):
                x[int(beat_s(start + b) * rate)] = IMPULSE_AMPLITUDE
            end = int(beat_s(start + length) * rate)
        else:
            end = int(beat_s(start + length) * rate)
            n, edge = end - at, rate * 0.005
            fade = [min(1.0, i / edge, (n - i) / edge) for i in range(n)]
            if name == "sine":
                place(at, [SINE_AMPLITUDE * fade[i] * math.sin(2 * math.pi * SINE_HZ * i / rate) for i in range(n)])
            elif name == "sweep":
                f0, f1, seconds = sweep_band(rate, n / rate)
                k = math.log(f1 / f0)
                place(at, [0.25 * fade[i] * math.sin(2 * math.pi * f0 * seconds / k * (math.exp(i / n * k) - 1))
                           for i in range(n)])
            elif name == "noise":
                rows, values = [0.0] * 12, []
                for i in range(n):
                    row = ((i + 1) & -(i + 1)).bit_length() - 1
                    if row < 12:
                        rows[row] = 2.0 * rng.uniform() - 1.0
                    values.append(0.3 * fade[i] * sum(rows) / 12)
                place(at, values)
            elif name == "drums":
                place(at, drums(rate, length, rng))
        sections.append({
            "name": name, "start_beat": start, "end_beat": start + (length or 0), "tail_end_beat": tail,
            "start_s": round(at / rate, 6), "end_s": round(end / rate, 6),
            "tail_end_s": round(beat_s(tail), 6),
        })
    timeline = {
        "format": SIGNAL_FORMAT, "rate": rate, "bpm": BPM, "beats": BEATS,
        "levels": {"marker": "1 kHz burst, -6 dBFS peak, 10 ms", "impulse": "single sample at -6 dBFS",
                   "sine": "1 kHz at -12 dBFS", "sweep": "20 Hz to 20 kHz exponential, -12 dBFS",
                   "noise": "pink, about -21 dBFS RMS", "drums": "synthetic kick, snare and hat"},
        "sections": sections,
    }
    return x, timeline


def drums(rate, beats, rng):
    beat = int(beat_s(1) * rate)
    out = [0.0] * (beat * beats)
    for b in range(beats):
        at = b * beat
        for i in range(int(0.15 * rate)):  # kick: 110 -> 45 Hz, 150 ms
            t = i / rate
            phase = 2 * math.pi * (45 * t + 65 * 0.03 * (1 - math.exp(-t / 0.03)))
            out[at + i] += 0.32 * math.exp(-t / 0.05) * math.sin(phase)
        if b % 2 == 1:  # snare on 2 and 4
            for i in range(int(0.12 * rate)):
                t = i / rate
                out[at + i] += math.exp(-t / 0.04) * (0.1 * math.sin(2 * math.pi * 190 * t) + 0.08 * (2 * rng.uniform() - 1))
        hat = at + beat // 2  # hat on the off-beat: differentiated noise
        last = 0.0
        for i in range(int(0.03 * rate)):
            v = 2 * rng.uniform() - 1
            out[hat + i] += 0.06 * math.exp(-i / rate / 0.008) * (v - last)
            last = v
    return out


# ------------------------------------------------------------------------------------ files

def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def write_wav(path, rate, channels, bits=24):
    """PCM WAV, 16 or 24 bits, from per-channel float lists."""
    n, count, width = len(channels[0]), len(channels), bits // 8
    scale = float(1 << (bits - 1))
    data = bytearray()
    for i in range(n):
        for c in channels:
            v = max(-scale, min(scale - 1, round(c[i] * scale)))
            data += int(v).to_bytes(width, "little", signed=True)
    with open(path, "wb") as out:
        out.write(b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt ")
        out.write(struct.pack("<IHHIIHH", 16, 1, count, rate, rate * count * width, count * width, bits))
        out.write(b"data" + struct.pack("<I", len(data)) + bytes(data))


def read_wav(path):
    """(rate, per-channel float lists, frames) for PCM 16/24/32-bit and 32-bit float WAV."""
    raw = Path(path).read_bytes()
    if raw[:4] != b"RIFF" or raw[8:12] != b"WAVE":
        raise CaptureError(f"{path}: not a WAV file")
    fmt, data, at = None, None, 12
    while at + 8 <= len(raw):
        cid, size = raw[at:at + 4], struct.unpack("<I", raw[at + 4:at + 8])[0]
        body = raw[at + 8:at + 8 + size]
        if cid == b"fmt ":
            fmt = body
        elif cid == b"data":
            data = body
        at += 8 + size + (size & 1)
    if fmt is None or data is None:
        raise CaptureError(f"{path}: missing fmt or data chunk")
    if len(fmt) < 16:
        raise CaptureError(f"{path}: the fmt chunk has {len(fmt)} bytes, a WAV needs at least 16")
    tag, count, rate, _, align, bits = struct.unpack("<HHIIHH", fmt[:16])
    if tag == 0xFFFE and len(fmt) >= 26:
        tag = struct.unpack("<H", fmt[24:26])[0]
    width = bits // 8
    if count == 0 or align == 0 or width * count != align:
        raise CaptureError(f"{path}: inconsistent block alignment ({count} channels, {bits} bits, "
                           f"block align {align})")
    frames = len(data) // align
    data = data[:frames * align]
    if tag == 3 and bits == 32:
        values = array("f", data)
    elif tag == 1 and bits == 16:
        values = [v / 32768.0 for v in array("h", data)]
    elif tag == 1 and bits == 24:
        padded = bytearray(len(data) // 3 * 4)
        padded[1::4], padded[2::4], padded[3::4] = data[0::3], data[1::3], data[2::3]
        values = [v / 2147483648.0 for v in array("i", bytes(padded))]
    elif tag == 1 and bits == 32:
        values = [v / 2147483648.0 for v in array("i", data)]
    else:
        raise CaptureError(f"{path}: unsupported WAV format {tag}, {bits} bits")
    if sys.byteorder != "little":
        raise CaptureError("this script reads WAV on little-endian machines only")
    return rate, [list(values[c::count]) for c in range(count)], frames


# --------------------------------------------------------------------------------- measures

def db(ratio):
    return 20 * math.log10(max(ratio, 1e-15))


def rms(x):
    return math.sqrt(sum(v * v for v in x) / len(x)) if x else 0.0


def section(timeline, name):
    return next(s for s in timeline["sections"] if s["name"] == name)


def envelope(x, window):
    return [rms(x[i:i + window]) for i in range(0, len(x), window)]


def fit_amplitude(x, rate, hz):
    """Least-squares amplitude of a tone (sin, cos and DC fitted together)."""
    w = 2 * math.pi * hz / rate
    m = [[0.0] * 4 for _ in range(3)]
    for i, v in enumerate(x):
        b = (math.sin(w * i), math.cos(w * i), 1.0)
        for r in range(3):
            for k in range(3):
                m[r][k] += b[r] * b[k]
            m[r][3] += b[r] * v
    for col in range(3):
        pivot = max(range(col, 3), key=lambda r: abs(m[r][col]))
        m[col], m[pivot] = m[pivot], m[col]
        if abs(m[col][col]) < 1e-300:
            return 0.0
        p = m[col][col]
        m[col] = [v / p for v in m[col]]
        for r in range(3):
            if r != col:
                f = m[r][col]
                m[r] = [a - f * b for a, b in zip(m[r], m[col])]
    return math.hypot(m[0][3], m[1][3])


def find_marker(x, template, rate, start=0, threshold=0.005):
    """Index in `x` where `template` starts: first sample above `threshold` after `start`,
    refined by cross-correlation within 10 ms."""
    onset = next((i for i in range(start, len(x)) if abs(x[i]) > threshold), None)
    if onset is None:
        raise CaptureError("no marker found: is the take silent?")
    lead = next(i for i, v in enumerate(template) if abs(v) > threshold * 0.5)
    span = int(rate * 0.01)
    best, best_at = -1.0, onset
    for lag in range(max(0, onset - lead - span), onset - lead + span):
        c = sum(t * x[lag + i] for i, t in enumerate(template) if lag + i < len(x))
        if c > best:
            best, best_at = c, lag
    return best_at


def analyse_take(samples, rate, timeline, signal, chain_gain_db=None):
    """Align one take on the marker, undo the chain gain and measure every section.
    `samples`: the take's left channel. `chain_gain_db`: the dry take's, for effect takes."""
    return align_take(samples, rate, timeline, signal, chain_gain_db)[0]


def align_take(samples, rate, timeline, signal, chain_gain_db=None):
    """`analyse_take`'s result and the aligned, level-matched take (for null tests)."""
    marker = section(timeline, "marker")
    m_at = int(round(marker["start_s"] * rate))
    m_len = int(round(rate * MARKER_MS / 1000))
    template = signal[m_at:m_at + m_len]
    found = find_marker(samples, template, rate)
    offset = found - m_at
    end = section(timeline, "end_marker")
    e_at = int(round(end["start_s"] * rate))
    drift = None
    if offset + e_at + m_len < len(samples):
        e_found = find_marker(samples, template, rate, start=offset + e_at - int(0.005 * rate))
        drift = e_found - (offset + e_at)
    core = slice(int(rate * 0.002), m_len - int(rate * 0.002))
    measured_gain = db(fit_amplitude(samples[found:found + m_len][core], rate, MARKER_HZ)
                       / max(fit_amplitude(template[core], rate, MARKER_HZ), 1e-15))
    gain_db = measured_gain if chain_gain_db is None else chain_gain_db
    g = 10 ** (-gain_db / 20)
    # array("d"): 8 bytes a sample, where a list of floats takes about 32. A session keeps
    # every take's aligned copy for the null test (60 s at 48 kHz: 23 MB instead of 92 MB).
    y = array("d", [0.0]) * len(signal)
    for i in range(max(0, -offset), min(len(signal), len(samples) - offset)):
        y[i] = samples[i + offset] * g
    full = 1.0 - 1.0 / 32768
    result = {
        "offset_frames": offset, "marker_s": round(found / rate, 6), "drift_frames": drift,
        "chain_gain_db": round(gain_db, 3), "marker_gain_db": round(measured_gain, 3),
        "peak_dbfs": round(db(max((abs(v) for v in samples), default=0.0)), 2),
        "overs": sum(1 for v in samples if abs(v) >= full),
        "sections": measure_sections(y, signal, rate, timeline),
    }
    return result, y


def window_steps(x, window):
    """The largest adjacent-sample step in each window."""
    out = []
    for i in range(0, len(x) - 1, window):
        seg = x[i:i + window + 1]
        out.append(max((abs(b - a) for a, b in zip(seg, seg[1:])), default=0.0))
    return out


def measure_sections(y, signal, rate, timeline):
    ms10 = int(rate * 0.01)
    out = {}
    cut = lambda s: (int(round(s["start_s"] * rate)), int(round(s["end_s"] * rate)), int(round(s["tail_end_s"] * rate)))

    a, _, t = cut(section(timeline, "impulse"))
    ir = y[a:t]
    env = envelope(ir, ms10)
    loudest = max(env) if env else 0.0
    decay = None
    if loudest > 0:
        floor = loudest * 10 ** (-DROP_DB / 20)
        decay = (max(i for i, e in enumerate(env) if e >= floor) + 1) * 10.0
    out["impulse"] = {"decay_ms": decay, "repeats": repeats(ir, rate), "level_db": round(db(rms(ir) / rms(signal[a:t])), 2)}

    a, e, t = cut(section(timeline, "impulses"))
    out["impulses"] = {"level_db": round(db(rms(y[a:t]) / rms(signal[a:t])), 2),
                       "peak_db": round(db(max(abs(v) for v in y[a:t]) / IMPULSE_AMPLITUDE), 2)}

    a, e, t = cut(section(timeline, "sine"))
    edge = ms10
    body = y[a + edge:e - edge]
    steps = window_steps(body, ms10)
    median = sorted(steps)[len(steps) // 2] if steps else 0.0
    worst = max(range(len(steps)), key=lambda i: steps[i]) if steps else 0
    seg = body[worst * ms10:worst * ms10 + ms10 + 1]
    worst_at = worst * ms10 + max(range(len(seg) - 1), key=lambda i: abs(seg[i + 1] - seg[i]), default=0) + 1
    carrier = 2 * SINE_AMPLITUDE * math.sin(math.pi * SINE_HZ / rate)
    amp = fit_amplitude(body[:rate // 2], rate, SINE_HZ)
    out["sine"] = {
        "level_db": round(db(rms(body) / rms(signal[a + edge:e - edge])), 2),
        "tone_gain_db": round(db(amp / SINE_AMPLITUDE), 2),
        "step_db": round(db(max(steps, default=0.0) / carrier), 2),
        "step_excess_db": round(db(max(steps, default=0.0) / max(median, 1e-15)), 2),
        "worst_step_s": round((edge + worst_at) / rate, 4),
        "tail_ms": tail(y, rate, e, t, rms(y[e - rate // 2:e])),
    }

    a, e, t = cut(section(timeline, "sweep"))
    f0, f1, seconds = sweep_band(rate, (e - a) / rate)
    k = math.log(f1 / f0)
    bands = {}
    centre = 25.0
    while centre * 2 ** (1 / 6) < f1 * 0.95:
        lo, hi = centre * 2 ** (-1 / 6), centre * 2 ** (1 / 6)
        if lo > f0:
            i0 = a + int(seconds * math.log(lo / f0) / k * rate)
            i1 = a + int(seconds * math.log(hi / f0) / k * rate)
            bands[f"{centre:.0f}"] = round(db(rms(y[i0:i1]) / max(rms(signal[i0:i1]), 1e-15)), 2)
        centre *= 2 ** (1 / 3)
    out["sweep"] = {"bands_db": bands, "level_db": round(db(rms(y[a:e]) / rms(signal[a:e])), 2)}

    a, e, t = cut(section(timeline, "noise"))
    reference = rms(y[e - rate // 2:e])
    out["noise"] = {"level_db": round(db(rms(y[a:e]) / rms(signal[a:e])), 2),
                    "tail_ms": tail(y, rate, e, t, reference),
                    "tail_cut_ms": tail_cut(y, rate, e, t, reference)}

    a, e, t = cut(section(timeline, "drums"))
    out["drums"] = {"level_db": round(db(rms(y[a:t]) / rms(signal[a:t])), 2),
                    "peak_db": round(db(max(abs(v) for v in y[a:t]) / max(abs(v) for v in signal[a:t])), 2)}
    return out


def tail(y, rate, start, stop, reference):
    env = envelope(y[start:stop], int(rate * 0.01))
    floor = reference * 10 ** (-DROP_DB / 20)
    above = [i for i, e in enumerate(env) if e >= floor and e > 0]
    return (above[-1] + 1) * 10.0 if above else 0.0


def tail_cut(y, rate, start, stop, reference):
    """Where the tail after the signal drops by more than CUT_DB from one 10 ms window to the
    next while still within 60 dB of the signal: a cut, not a decay. None if it decays."""
    env = envelope(y[start:stop], int(rate * 0.01))
    floor = reference * 10 ** (-60 / 20)
    for i in range(1, len(env)):
        if env[i - 1] > floor and db(max(env[i], 1e-15) / env[i - 1]) < -CUT_DB:
            return i * 10.0
    return None


def repeats(ir, rate, count=8):
    """The first peaks of an impulse response: time (ms) and level (dB re the impulse)."""
    window = max(1, int(rate * 0.005))
    peaks = []
    for i in range(0, len(ir), window):
        seg = ir[i:i + window]
        j = max(range(len(seg)), key=lambda n: abs(seg[n]))
        peaks.append((abs(seg[j]), i + j))
    floor = IMPULSE_AMPLITUDE * 10 ** (-60 / 20)
    out = []
    for n, (level, at) in enumerate(peaks):
        before = peaks[n - 1][0] if n else 0.0
        after = peaks[n + 1][0] if n + 1 < len(peaks) else 0.0
        if level > floor and level >= before and level > after:
            if not out or at - out[-1][1] >= int(rate * 0.02):
                out.append((level, at))
        if len(out) == count:
            break
    return [{"ms": round(at * 1000 / rate, 2), "db": round(db(level / IMPULSE_AMPLITUDE), 2)} for level, at in out]


# --------------------------------------------------------------------------------- sessions

def take_key(take):
    switching = take.get("switching", "steady")
    if switching not in ("steady", "manual", "ramp") or take.get("parity") not in (None, "off", "on"):
        raise CaptureError("invalid switching or parity setting")
    if not take.get("effect"):
        return "dry"
    if any("|" in str(take.get(k)) for k in ("effect", "level_pct")):
        raise CaptureError("unexpected separator in effect or level")
    key = f"{take['effect']}|{take.get('level_pct', '')}"
    return key if switching == "steady" else key + "|" + switching


def label(key):
    """A take key as a Markdown table cell: "ECHO 50 % (parity off)", "dry"."""
    parts = key.split("|")
    text = parts[0] + (f" {parts[1]} %" if len(parts) > 1 and parts[1] else "")
    extra = [p.replace("parity-", "parity ") for p in parts[2:]]
    return text + (f" ({', '.join(extra)})" if extra else "")


def title(app, version):
    return " ".join(p for p in (app or "", version or "") if p)


def analyse_session(manifest_path):
    path = Path(manifest_path)
    try:
        manifest = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise CaptureError(f"{path}: {error}") from error
    if manifest.get("format") != CAPTURE_FORMAT:
        raise CaptureError(f"{path}: expected format {CAPTURE_FORMAT}")
    rate = int(manifest["sample_rate_hz"])
    signal, timeline = make_signal(rate)
    if manifest.get("timeline"):
        recorded = json.loads((path.parent / manifest["timeline"]).read_text(encoding="utf-8"))
        if recorded.get("format") != SIGNAL_FORMAT or recorded.get("sections") != timeline["sections"]:
            raise CaptureError("the timeline does not match this script's signal; regenerate it")
    dry = [t for t in manifest["takes"] if not t.get("effect")]
    if len(dry) != 1:
        raise CaptureError(f"{path}: needs exactly one dry take (effect null), found {len(dry)}")
    session = {"app": manifest.get("app"), "app_version": manifest.get("app_version"),
               "setup": {k: v for k, v in manifest.items() if k not in ("takes", "format")},
               "takes": [], "_aligned": {}}
    chain_gain = None
    for take in dry + [t for t in manifest["takes"] if t.get("effect")]:
        key = (take_key(take), take.get("parity"))
        if key in session["_aligned"]:
            raise CaptureError(f"duplicate capture {key}")
        take_rate, channels, _ = read_wav(path.parent / take["file"])
        if take_rate != rate:
            raise CaptureError(f"{take['file']}: {take_rate} Hz, the session is {rate} Hz")
        result, aligned = align_take(channels[0], rate, timeline, signal, chain_gain_db=chain_gain)
        result["overs"] = sum(1 for c in channels for v in c if abs(v) >= 1.0 - 1.0 / 32768)
        if chain_gain is None:
            chain_gain = result["chain_gain_db"]
        entry = {**{k: v for k, v in take.items()}, "analysis": result}
        session["takes"].append(entry)
        session["_aligned"][key] = aligned
    return session


def null_db(a, b, timeline, rate):
    out = {}
    for name in NULL_SECTIONS:
        s = section(timeline, name)
        i0, i1 = int(round(s["start_s"] * rate)), int(round(s["tail_end_s"] * rate))
        ref = rms(a[i0:i1])
        out[name] = round(db(rms([x - y for x, y in zip(a[i0:i1], b[i0:i1])]) / max(ref, 1e-15)), 2)
    return out


def summary(analysis):
    s = analysis["sections"]
    reps = s["impulse"]["repeats"]
    return {
        "decay_ms": s["impulse"]["decay_ms"],
        "first_repeat_ms": reps[1]["ms"] if len(reps) > 1 else None,
        "first_repeat_db": reps[1]["db"] if len(reps) > 1 else None,
        "sine_level_db": s["sine"]["level_db"], "sine_step_excess_db": s["sine"]["step_excess_db"],
        "noise_level_db": s["noise"]["level_db"], "tail_ms": s["noise"]["tail_ms"],
        "tail_cut_ms": s["noise"]["tail_cut_ms"], "drums_level_db": s["drums"]["level_db"],
        "overs": analysis["overs"],
    }


def off_measurements(ref, cand, timeline, rate):
    """Measure the post-OFF signal alongside a continuous take on the same chain."""
    if (ref["app"], ref["app_version"]) != ("rekordbox", "7.3.0") or (
            cand["app"] != "recordbox" or not (cand.get("app_version") or "").strip()):
        raise CaptureError("expected rekordbox 7.3.0 and a versioned recordbox capture")
    setup = ref["setup"]
    for field in ("sample_rate_hz", "buffer_frames", "audio_device", "driver", "capture", "settings"):
        if not setup.get(field) or setup[field] != cand["setup"].get(field):
            raise CaptureError(f"missing or mismatched {field}")
    if (not isinstance(setup["capture"], dict)
            or not all(setup["capture"].get(k) for k in ("route", "recorder", "bits"))
            or setup["settings"] != template("rekordbox", rate)["settings"]):
        raise CaptureError("fill in the capture route and use the standard settings")
    end = round(section(timeline, "noise")["end_s"] * 1000)
    rows = {}
    for side, session, parity in (("reference", ref, None), ("candidate", cand, "off")):
        data = {}
        files = set()
        for take in session["takes"]:
            key = (take_key(take), take.get("parity"))
            analysis = take["analysis"]
            if (analysis["overs"] or analysis["drift_frames"] != 0 or
                    not abs(analysis["marker_gain_db"] - analysis["chain_gain_db"]) <= .5):
                raise CaptureError(f"{side} {key} clipped, drifted or changed gain")
            if take["file"] in files or key in data:
                raise CaptureError(f"{side} duplicate take")
            files.add(take["file"])
            data[key] = (take, session["_aligned"][key])
        if ("dry", None) not in data:
            raise CaptureError(f"missing {side} dry capture")
        dry = data["dry", None][1]

        for effect in ("ECHO", "REVERB"):
            key = f"{effect}|50"
            if (key, parity) not in data or (key + "|manual", parity) not in data:
                raise CaptureError(f"{side} needs steady and manual {effect} at 50%")
            steady, manual = data[key, parity], data[key + "|manual", parity]
            for take, _ in (steady, manual):
                if (take.get("mode"), take.get("beat"), take.get("knobs")) != ("single", "default", "default"):
                    raise CaptureError(f"{side} {effect} needs the default single-mode controls")
            off = manual[0].get("off_ms")
            if type(off) not in (float, int) or not abs(off - end) <= 50:
                raise CaptureError(f"record the actual {side} {effect} off_ms within 50 ms of {end} ms")

            def wet(samples, start_ms, stop_ms):
                lo, hi = (round(t * rate / 1000) for t in (start_ms, stop_ms))
                if hi > min(len(dry), len(samples)):
                    raise CaptureError("short noise capture")
                level = db(rms([a - b for a, b in zip(samples[lo:hi], dry[lo:hi])]))
                if not math.isfinite(level):
                    raise CaptureError("invalid samples in OFF measurement")
                return round(level, 2)

            # Wait for both events so a slightly early OFF cannot include dry noise.
            start = max(end, off)
            row = {"off_ms": off}
            for name, (_, samples) in (("steady", steady), ("manual", manual)):
                before = wet(samples, end - 550, end - 50)
                if before < -60:
                    raise CaptureError(f"no clear wet signal before {side} {effect} {name}")
                row[name] = {"before_dbfs": before, "early_dbfs": wet(samples, start + 10, start + 300),
                             "late_dbfs": wet(samples, start + 300, start + 1200)}
            if row["steady"]["early_dbfs"] < -60:
                raise CaptureError(f"no measurable continuous {side} {effect} tail")
            if manual[1] == steady[1]:
                raise CaptureError(f"identical manual and continuous {side} {effect} recordings")
            rows.setdefault(effect, {})[side] = row
    return rows


def compare_sessions(ref, cand, require_off=False):
    rate = int(ref["setup"]["sample_rate_hz"])
    if int(cand["setup"]["sample_rate_hz"]) != rate:
        raise CaptureError("the two sessions were recorded at different sample rates")
    _, timeline = make_signal(rate)
    refs = {take_key(t): t for t in ref["takes"]}
    if len(refs) != len(ref["takes"]):
        raise CaptureError("ambiguous reference captures")
    effects = {}
    for take in cand["takes"]:
        k = take_key(take)
        if k not in refs:
            continue
        r = refs[k]
        rs, cs = summary(r["analysis"]), summary(take["analysis"])
        delta = {name: (None if rs[name] is None or cs[name] is None else round(cs[name] - rs[name], 2))
                 for name in ("decay_ms", "first_repeat_ms", "first_repeat_db", "sine_level_db",
                              "noise_level_db", "tail_ms", "drums_level_db")}
        rb, cb = r["analysis"]["sections"]["sweep"]["bands_db"], take["analysis"]["sections"]["sweep"]["bands_db"]
        diffs = [abs(cb[b] - rb[b]) for b in rb if b in cb]
        delta["band_max_abs_db"] = round(max(diffs), 2) if diffs else None
        name = k + (f"|parity-{take['parity']}" if take.get("parity") else "")
        if name in effects:
            raise CaptureError(f"duplicate candidate capture {name}")
        effects[name] = {
            "reference": rs, "candidate": cs, "delta": delta,
            "null_db": null_db(ref["_aligned"][(k, r.get("parity"))], cand["_aligned"][(k, take.get("parity"))], timeline, rate),
        }
    off = {"off": off_measurements(ref, cand, timeline, rate)} if require_off else {}
    return {"format": RESULT_FORMAT, **off, "reference": {"app": ref["app"], "version": ref["app_version"]},
            "candidate": {"app": cand["app"], "version": cand["app_version"]}, "rate": rate,
            "effects": effects}


def public(session):
    return {k: v for k, v in session.items() if not k.startswith("_")}


def markdown_session(session):
    lines = [f"### {title(session['app'], session['app_version'])} captures\n",
             "| Take | Offset (frames) | Drift | Chain gain (dB) | Overs | Decay (ms) | First repeat (ms, dB) | "
             "Sine level / step excess (dB) | Noise level (dB) | Tail after noise (ms) | Tail cut (ms) |",
             "|---|---|---|---|---|---|---|---|---|---|---|"]
    for t in session["takes"]:
        a, s = t["analysis"], summary(t["analysis"])
        rep = "–" if s["first_repeat_ms"] is None else f"{s['first_repeat_ms']:.1f}, {s['first_repeat_db']:.1f}"
        lines.append(f"| {label(take_key(t))} | {a['offset_frames']} | {a['drift_frames']} | {a['chain_gain_db']:.2f} | "
                     f"{s['overs']} | {s['decay_ms']} | {rep} | {s['sine_level_db']:.2f} / {s['sine_step_excess_db']:.1f} | "
                     f"{s['noise_level_db']:.2f} | {s['tail_ms']:.0f} | {s['tail_cut_ms'] if s['tail_cut_ms'] is not None else '–'} |")
    return "\n".join(lines) + "\n"


def markdown_compare(result):
    ref, cand = result["reference"], result["candidate"]
    lines = [f"### {title(cand['app'], cand['version'])} against {title(ref['app'], ref['version'])}"
             f" ({result['rate']} Hz)\n",
             "Deltas are candidate minus reference. Null: the aligned, level-matched difference of the "
             "two takes relative to the reference, per section (-inf: identical; 0 dB: unrelated).\n",
             "| Effect | Decay Δ (ms) | First repeat Δ (ms / dB) | Sine level Δ (dB) | Noise level Δ (dB) | "
             "Tail Δ (ms) | Tail cut (ref / cand, ms) | Sweep bands, largest Δ (dB) | Null impulse / sine / noise / drums (dB) |",
             "|---|---|---|---|---|---|---|---|---|"]
    show = lambda v: "–" if v is None else f"{v:g}"
    for name, row in result["effects"].items():
        d, n = row["delta"], row["null_db"]
        lines.append(
            f"| {label(name)} | {show(d['decay_ms'])} | {show(d['first_repeat_ms'])} / {show(d['first_repeat_db'])} | "
            f"{show(d['sine_level_db'])} | {show(d['noise_level_db'])} | {show(d['tail_ms'])} | "
            f"{show(row['reference']['tail_cut_ms'])} / {show(row['candidate']['tail_cut_ms'])} | "
            f"{show(d['band_max_abs_db'])} | {n['impulse']} / {n['sine']} / {n['noise']} / {n['drums']} |")
    if "off" in result:
        lines.extend(["", "#### OFF at the end of the noise burst", "",
                      "Left channel minus dry, in dBFS. Compare each manual take with its steady control.", "",
                      "| Effect | Session | OFF (ms) | Take | Before | 10–300 ms | 300–1200 ms |",
                      "|---|---|---|---|---|---|---|"])
        for effect, pair in result["off"].items():
            for side, row in pair.items():
                for name in ("steady", "manual"):
                    levels = row[name]
                    when = row["off_ms"] if name == "manual" else "–"
                    lines.append(f"| {effect} | {side} | {when} | {name} | {levels['before_dbfs']} | "
                                 f"{levels['early_dbfs']} | {levels['late_dbfs']} |")
    return "\n".join(lines) + "\n"


def template(app, rate, off=False):
    """A manifest to fill in while recording (see docs/FX-AB-REKORDBOX.md)."""
    takes = [{"file": "dry.wav", "effect": None}]
    for effect in ("ECHO", "SPIRAL", "REVERB", "DELAY", "PING PONG", "HELIX", "FILTER", "FLANGER",
                   "PHASER", "TRANS", "ROLL", "PITCH"):
        for level in (50, 100):
            stem = effect.lower().replace(" ", "-")
            takes.append({"file": f"{stem}-l{level}.wav", "effect": effect, "mode": "single",
                          "level_pct": level, "beat": "default", "knobs": "default",
                          **({"parity": "off"} if app.lower() == "recordbox" else {})})
    if off:
        steady = [t for t in takes if t["effect"] in ("ECHO", "REVERB") and t["level_pct"] == 50]
        takes = [takes[0]] + steady + [
            dict(t, file=t["file"].replace(".wav", "-off.wav"), switching="manual", off_ms=None)
            for t in steady]
    return {
        "format": CAPTURE_FORMAT, "app": app, "app_version": "7.3.0" if app.lower() == "rekordbox" else "",
        "computer": "", "os": "", "audio_device": "", "driver": "", "sample_rate_hz": rate,
        "buffer_frames": 256, "capture": {"route": "", "recorder": "", "bits": 24},
        "settings": {"auto_gain": False, "trim_db": 0, "eq": "flat", "channel_fader": "top",
                     "crossfader": "thru", "master_level_db": 0, "quantize": False,
                     "beat_fx_quantize": False, "bpm": BPM},
        "timeline": f"../fx-ab-signal-v1-{rate}.json", "takes": takes,
    }


def write_outputs(args, data, text):
    if args.json:
        Path(args.json).write_text(json.dumps(data, indent=1) + "\n", encoding="utf-8")
    if args.markdown:
        Path(args.markdown).write_text(text, encoding="utf-8")
    if not args.json and not args.markdown:
        print(text)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("signal", help="write the test track and its timeline")
    p.add_argument("--out", required=True)
    p.add_argument("--rate", type=int, default=48000, choices=(44100, 48000, 96000))
    p = sub.add_parser("template", help="print a capture manifest to fill in")
    p.add_argument("--app", required=True)
    p.add_argument("--rate", type=int, default=48000)
    p.add_argument("--off", action="store_true", help="paired continuous and manual OFF recordings")
    for name in ("analyse", "compare"):
        p = sub.add_parser(name)
        p.add_argument("manifest")
        if name == "compare":
            p.add_argument("candidate")
            p.add_argument("--require-off", action="store_true", help="validate and measure paired OFF takes")
        p.add_argument("--json")
        p.add_argument("--markdown")
    args = parser.parse_args(argv)
    try:
        if args.command == "signal":
            out = Path(args.out)
            out.mkdir(parents=True, exist_ok=True)
            samples, timeline = make_signal(args.rate)
            wav = out / f"fx-ab-signal-v1-{args.rate}.wav"
            write_wav(wav, args.rate, [samples, samples], bits=24)
            timeline["file"], timeline["sha256"] = wav.name, sha256(wav)
            (out / f"fx-ab-signal-v1-{args.rate}.json").write_text(json.dumps(timeline, indent=1) + "\n", encoding="utf-8")
            print(f"wrote {wav} ({timeline['beats']} beats at {BPM} BPM)")
        elif args.command == "template":
            print(json.dumps(template(args.app, args.rate, off=args.off), indent=1))
        elif args.command == "analyse":
            session = analyse_session(args.manifest)
            write_outputs(args, public(session), markdown_session(session))
        else:
            ref, cand = analyse_session(args.manifest), analyse_session(args.candidate)
            result = compare_sessions(ref, cand, require_off=args.require_off)
            result["sessions"] = [public(ref), public(cand)]
            write_outputs(args, result, markdown_compare(result) + "\n" + markdown_session(ref) + "\n" + markdown_session(cand))
    except (CaptureError, KeyError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
