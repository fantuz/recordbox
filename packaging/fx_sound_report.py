"""Summarise the FX and playback sound reports and gate them against a committed baseline.

Inputs are the JSON files the ignored Rust tests write to RECORDBOX_FX_RENDER_REPORT_DIR:
`fx-sound.json` (fx::fx_sound_report::fx_sound_report, #182) and `playback-sound.json`
(audio::playback_sound_report::playback_sound_report, #123). See docs/FX-SOUND-REPORT.md.

The gate fails (exit 1) on a regression in clicks or overs:
- an event window (its whole transition, the steady window before it or the one after it)
  whose step crest, the largest sample step against the RMS of the steps around it, rose
  more than CLICK_TOLERANCE_DB. The crest doesn't move with the level, so louder repeats are
  no click and a hard cut of a loud wet signal is one, even when its neighbours rise too;
- any render with more samples above full scale than in the baseline;
- a kind, signal, event or report section the baseline has that is no longer measured, or a
  report section the baseline lacks.
Every step move over STEP_TOLERANCE_DB and other figures that move beyond their tolerance are
listed as changes. Gated figures that improved beyond the tolerance are listed too, as a
reminder to lock them in. CPU times are reported, never compared: they depend on the machine.
Exit 2: unreadable input or wrong schema.

`--write-baseline` compares with the baseline it replaces first: it refuses to bless a
regression without `--accept-regressions`, prints what it tightens, and keeps a section the
given reports don't cover.
"""

import argparse
import base64
import gzip
import json
import math
import os
import sys
from dataclasses import dataclass, field

FX_SCHEMA = "recordbox-fx-sound-v2"
PLAYBACK_SCHEMA = "recordbox-playback-sound-v1"
BASELINE_SCHEMA = "recordbox-sound-baseline-v2"
# The CI step prints sound-report.json, gzipped and base64-encoded, between these lines.
LOG_BEGIN = "FXSOUND-REPORT-BEGIN"
LOG_END = "FXSOUND-REPORT-END"

CLICK_TOLERANCE_DB = 1.5
STEP_TOLERANCE_DB = 1.5
# A clean sine's step crest (its peak step over their RMS, sqrt 2): a silent window counts as
# one. The 5 ms neighbourhood of the report reads a 440 Hz sine as 2.87 dB.
SINE_CREST_DB = round(20 * math.log10(math.sqrt(2)), 2)
CREST_FIELDS = ("crest_db", "before_crest_db", "settled_crest_db")
STEP_FIELDS = ("step_db", "before_db", "settled_db")
WINDOW_NAMES = {"crest_db": "its transition", "before_crest_db": "the steady window before it",
                "settled_crest_db": "the steady window after it"}

# Changes beyond these are listed (not gated): (absolute tolerance, relative tolerance).
TOLERANCES = {
    "step_db": (STEP_TOLERANCE_DB, 0.0),
    "before_db": (STEP_TOLERANCE_DB, 0.0),
    "settled_db": (STEP_TOLERANCE_DB, 0.0),
    "peak_dbfs": (1.0, 0.0),
    "rms_dbfs": (1.0, 0.0),
    "loudness_lufs": (1.0, 0.0),
    "decay_ms": (50.0, 0.2),
    "tail_ms": (50.0, 0.2),
    "thdn_tone_db": (3.0, 0.0),
    "gain_tone_db": (0.5, 0.0),
    "hf_gain_db": (0.5, 0.0),
    "hf_thdn_db": (3.0, 0.0),
    "spur_db": (3.0, 0.0),
    "thdn_db": (3.0, 0.0),
    "window_thdn_median_db": (3.0, 0.0),
    "window_thdn_worst_db": (3.0, 0.0),
    "level_spread_db": (1.0, 0.0),
    "dc_lsb": (0.05, 0.0),
    "error_dbfs": (1.0, 0.0),
    "harmonics_db": (3.0, 0.0),
    "tone_gain_db": (1.0, 0.0),
    "gain_18k_db": (0.5, 0.0),
    "gain_20k_db": (0.5, 0.0),
    "alias_db": (3.0, 0.0),
}

SIGNAL_FIELDS = ("peak_dbfs", "overs", "rms_dbfs", "loudness_lufs", "decay_ms", "tail_ms")
PLAYBACK_SECTIONS = {
    "resampling": (("file_rate", "output_rate", "tempo_pct"),
                   ("thdn_tone_db", "gain_tone_db", "hf_gain_db", "hf_thdn_db", "spur_db")),
    "keylock": (("tempo_pct", "key_shift"),
                ("thdn_db", "window_thdn_median_db", "window_thdn_worst_db", "level_spread_db")),
    "dither": (("quantizer", "level_dbfs"), ("dc_lsb", "error_dbfs", "harmonics_db", "tone_gain_db")),
    "recorder_rates": (("device_rate",), ("thdn_tone_db", "gain_18k_db", "gain_20k_db", "alias_db")),
}
EVENTS = ("on", "off", "bypass_in", "bypass_out", "level", "time", "knob")


class InputError(Exception):
    pass


FX_SECTIONS = ("signals", "events", "events_renders")


@dataclass
class Result:
    failures: list = field(default_factory=list)
    changes: list = field(default_factory=list)
    notes: list = field(default_factory=list)
    improved: list = field(default_factory=list)


def key(*parts):
    return "|".join(str(p) for p in parts)


def crest(value):
    """A step crest for comparison: a silent window (None) counts as a clean sine."""
    return SINE_CREST_DB if value is None else value


def texture(event):
    """The step crest of the effect's own sound around an event: before it when the effect
    leaves (OFF, bypass), after it when the effect arrives (ON, bypass end), and the spikier
    of the two when it plays on both sides."""
    before, settled = crest(event["before_crest_db"]), crest(event["settled_crest_db"])
    if event["event"] in ("off", "bypass_in"):
        return before
    if event["event"] in ("on", "bypass_out"):
        return settled
    return max(before, settled)


def excess(event):
    """How far an event's transition stands out above the effect's own texture, in step crest
    (dB): a click rather than the effect's character. Negative: it doesn't."""
    return round(crest(event["crest_db"]) - texture(event), 2)


def clean(value):
    """Rounded, so a regenerated baseline doesn't carry float noise (19.330000000000002)."""
    return round(value, 4) if isinstance(value, float) else value


def baseline_from(fx, playback):
    """The deterministic part of the reports, keyed for comparison (no CPU timing)."""
    out = {"schema": BASELINE_SCHEMA, "fx": None, "playback": None}
    pick = lambda row, fields: {f: clean(row[f]) for f in fields}
    if fx is not None:
        out["fx"] = {
            "parity": list(fx["parity"]),
            "signals": {key(r["kind"], r["parity"], r["rate"], r["signal"]): pick(r, SIGNAL_FIELDS)
                        for r in fx["signals"]},
            "events": {key(r["kind"], r["parity"], r["event"]): pick(r, STEP_FIELDS + CREST_FIELDS)
                       for r in fx["events"] if r["applied"]},
            "events_renders": {key(r["kind"], r["parity"], "events"): pick(r, ("peak_dbfs", "overs"))
                               for r in fx["events_renders"]},
        }
    if playback is not None:
        out["playback"] = {
            section: {key(*(r[k] for k in keys)): pick(r, fields) for r in playback[section]}
            for section, (keys, fields) in PLAYBACK_SECTIONS.items()
        }
    return out


def moved(name, now, base):
    if now is None or base is None:
        return now != base
    absolute, relative = TOLERANCES[name]
    return abs(now - base) > max(absolute, relative * abs(base))


def fmt(value):
    return "none" if value is None else f"{value:g}"


def gate_crest(k, n, b, result):
    """A click: a window's step crest rose beyond the tolerance. The crest is the largest step
    against the RMS of the steps around it, so it moves with spikiness, not with the level."""
    for name in CREST_FIELDS:
        if name not in b:
            result.failures.append(f"click: {k} has no baseline {name}; regenerate the baseline")
            continue
        now_db, base_db = crest(n[name]), crest(b[name])
        if now_db > base_db + CLICK_TOLERANCE_DB:
            result.failures.append(
                f"click: {k} {name} {now_db:.1f} dB > baseline {base_db:.1f} dB + "
                f"{CLICK_TOLERANCE_DB}: a step stands out further in {WINDOW_NAMES[name]} "
                f"(largest step {fmt(b.get('step_db'))} -> {fmt(n.get('step_db'))} dB over the carrier)")
        elif now_db < base_db - CLICK_TOLERANCE_DB:
            result.improved.append(f"{k} {name}: {base_db:.1f} -> {now_db:.1f} dB")


def gate_overs(k, n, b, result):
    """Any new sample above full scale fails: the gate runs on one pinned runner and toolchain."""
    if n["overs"] > b["overs"]:
        result.failures.append(
            f"overs: {k} {n['overs']} samples above full scale (baseline {b['overs']}), "
            f"peak {n['peak_dbfs']:.2f} dBFS (baseline {fmt(b.get('peak_dbfs'))})")
    elif n["overs"] < b["overs"]:
        result.improved.append(f"{k} overs: {b['overs']} -> {n['overs']}")


def compare_rows(where, now, base, result, gated):
    for k in sorted(set(base) - set(now)):
        result.failures.append(f"{where} {k}: in the baseline but no longer measured")
    new = sorted(set(now) - set(base))
    if new:
        result.notes.append(f"{where}: {len(new)} entries have no baseline yet (first: {new[0]})")
    for k in sorted(set(now) & set(base)):
        n, b = now[k], base[k]
        if gated and "crest_db" in n:
            gate_crest(k, n, b, result)
        if gated and "overs" in n:
            gate_overs(k, n, b, result)
        for name, value in n.items():
            if name in TOLERANCES and moved(name, value, b.get(name)):
                result.changes.append(f"{where} {k} {name}: {fmt(b.get(name))} -> {fmt(value)}")


def missing_sections(now, base, result):
    """Fail when the reports cover a section the baseline lacks: nothing would gate it."""
    present = []
    for top, sections in (("fx", FX_SECTIONS), ("playback", tuple(PLAYBACK_SECTIONS))):
        if now[top] is None:
            continue
        committed = base.get(top)
        if not isinstance(committed, dict):
            result.failures.append(
                f"the baseline has no {top} section, so the {top} report is not gated; "
                "regenerate the baseline (docs/FX-SOUND-REPORT.md)")
            continue
        gaps = [s for s in sections if not isinstance(committed.get(s), dict)]
        for s in gaps:
            result.failures.append(f"the baseline's {top} section has no {s}; regenerate the baseline")
        if not gaps:
            present.append(top)
    return present


def compare(now, base):
    """Compare two `baseline_from` dictionaries."""
    result = Result()
    present = missing_sections(now, base, result)
    if "fx" in present:
        parities = set(now["fx"]["parity"]) - set(base["fx"].get("parity", []))
        for section in FX_SECTIONS:
            # A parity setting the baseline never saw is new, not a regression.
            current = {k: v for k, v in now["fx"][section].items() if k.split("|")[1] not in parities}
            compare_rows(f"fx {section}", current, base["fx"][section], result, gated=True)
        for p in sorted(parities):
            result.notes.append(f"rekordbox parity '{p}' has no baseline yet; regenerate it to gate it")
    elif now["fx"] is None:
        result.notes.append("no FX report given")
    if "playback" in present:
        for section in PLAYBACK_SECTIONS:
            compare_rows(f"playback {section}", now["playback"][section],
                         base["playback"][section], result, gated=False)
    elif now["playback"] is None:
        result.notes.append("no playback report given; the playback section was not compared")
    return result


# ---------------------------------------------------------------------------------- Markdown

def cell(value, digits=1):
    if value is None:
        return "–"
    if isinstance(value, bool):
        return "yes" if value else "no"
    if isinstance(value, (int,)) and not isinstance(value, bool):
        return str(value)
    return f"{value:.{digits}f}"


def transient(events, kind, parity):
    worst = worst_transient(events, kind, parity)
    return "–" if worst is None else f"{worst[0]} {worst[1]:+.1f}"


def ms_cell(value, capped):
    return "–" if value is None else (f"≥{value:.0f}" if capped else f"{value:.0f}")


def table(head, rows):
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    lines += ["| " + " | ".join(row) + " |" for row in rows]
    return "\n".join(lines) + "\n"


def worst_transient(events, kind, parity):
    """The event whose transition stands out most above the effect's own texture, in step
    crest, and by how much (dB): a click rather than the effect's character (`excess`)."""
    best = None
    for r in events:
        if r["kind"] == kind and r["parity"] == parity and r["applied"]:
            value = excess(r)
            if best is None or value > best[1]:
                best = (r["event"], value)
    return best


def fx_sections(fx):
    out = []
    parities = fx["parity"]
    many = len(parities) > 1
    signals = {(r["kind"], r["parity"], r["rate"], r["signal"]): r for r in fx["signals"]}
    events = {(r["kind"], r["parity"], r["event"]): r for r in fx["events"]}
    renders = {(r["kind"], r["parity"]): r for r in fx["events_renders"]}
    cpu = {(r["kind"], r["parity"], r["rate"]): r for r in fx["cpu"]}
    kinds = list(dict.fromkeys(r["kind"] for r in fx["signals"]))
    rate = fx["rate"]
    step = lambda k, p, e: cell(events.get((k, p, e), {}).get("step_db"))
    head = ["Effect"] + (["Parity"] if many else []) + [
        "Peak dBFS sweep / noise / clicks", "Overs", "Loudness noise (LUFS)", "Decay impulse (ms)",
        "Tail after OFF noise (ms)", "Step ON / OFF / bypass in / out (dB)",
        "Step LEVEL / time / knob (dB)", "Worst transient (crest dB over its texture)",
        "CPU p99 48 / 192 kHz (% of buffer)"]
    rows = []
    for k in kinds:
        for p in parities:
            s = lambda sig, r=rate: signals.get((k, p, r, sig), {})
            overs = sum(s(sig).get("overs", 0) for sig in ("impulse", "sweep", "noise", "clicks"))
            overs += renders.get((k, p), {}).get("overs", 0)
            c48, c192 = cpu.get((k, p, 48000), {}), cpu.get((k, p, 192000), {})
            rows.append([k] + ([p] if many else []) + [
                " / ".join(cell(s(sig).get("peak_dbfs")) for sig in ("sweep", "noise", "clicks")),
                str(overs),
                cell(s("noise").get("loudness_lufs")),
                ms_cell(s("impulse").get("decay_ms"), s("impulse").get("decay_capped")),
                ms_cell(s("noise").get("tail_ms"), s("noise").get("tail_capped")),
                " / ".join(step(k, p, e) for e in ("on", "off", "bypass_in", "bypass_out")),
                " / ".join(step(k, p, e) for e in ("level", "time", "knob")),
                transient(fx["events"], k, p),
                f"{cell(c48.get('p99_pct'), 2)} / {cell(c192.get('p99_pct'), 2)}",
            ])
    st = {k: (f"{v:g}" if isinstance(v, float) else v) for k, v in fx.get("settings", {}).items()}
    out.append(f"#### Beat FX at {rate // 1000} kHz\n")
    out.append(
        f"LEVEL {st.get('level')}, {st.get('bpm')} BPM, live path, denormals flushed, "
        f"{st.get('block_frames')}-frame blocks. Decay and tail: to -{st.get('drop_db')} dB "
        "(≥: still sounding when the render ended). Steps: the largest sample step in the "
        f"{st.get('release_window_ms')} ms after the event (its whole transition: the longest "
        f"release and a margin) on a {st.get('carrier_hz')} Hz carrier at "
        f"{st.get('carrier_dbfs')} dBFS, relative to the clean carrier's (0 dB: nothing stands "
        "out); it grows with the level. Worst transient: the event whose transition stands out "
        "most above the effect's own texture (before OFF and bypass, after ON and bypass end, "
        f"in the {st.get('texture_ms')} ms clear of the transition), in step crest: each step "
        f"against the RMS of the steps in the {st.get('crest_window_ms')} ms around it (a clean "
        "sine reads about 3 dB, a hard cut about 23 dB), which doesn't move with the level and "
        "separates a click from an effect's own texture (CRUSH, NOISE, MOBIUS). The gate fails "
        "when a crest rises. Overs: samples above full "
        f"scale in all renders. CPU: per {st.get('cpu_block_frames')}-frame buffer on this "
        "runner; indicative only.\n")
    out.append(table(head, rows))
    dry = {(r["rate"], r["signal"]): r for r in fx.get("dry", [])}
    if dry:
        out.append("Dry signals: " + "; ".join(
            f"{sig} {cell(r.get('peak_dbfs'))} dBFS peak, {cell(r.get('loudness_lufs'))} LUFS"
            for (r_rate, sig), r in dry.items() if r_rate == rate) + ".\n")
    high = fx.get("high_rates", [])
    if high:
        head = ["Effect"] + (["Parity"] if many else []) + (
            [f"Sweep loudness {h // 1000} kHz (LU vs {rate // 1000})" for h in high]
            + [f"Decay {r // 1000} kHz (ms)" for r in [rate] + high]
            + [f"Peak sweep {h // 1000} kHz (dBFS)" for h in high])
        rows = []
        for k in kinds:
            for p in parities:
                base = signals.get((k, p, rate, "sweep"), {}).get("loudness_lufs")
                row = [k] + ([p] if many else [])
                for h in high:
                    now = signals.get((k, p, h, "sweep"), {}).get("loudness_lufs")
                    row.append(cell(None if now is None or base is None else now - base, 2))
                for r in [rate] + high:
                    s = signals.get((k, p, r, "impulse"), {})
                    row.append(ms_cell(s.get("decay_ms"), s.get("decay_capped")))
                for h in high:
                    row.append(cell(signals.get((k, p, h, "sweep"), {}).get("peak_dbfs")))
                rows.append(row)
        out.append("<details><summary>High rates: the impulse and sweep at "
                   + " and ".join(f"{h // 1000} kHz" for h in high) + "</summary>\n\n")
        out.append(table(head, rows))
        out.append("\n</details>\n")
    return out


def playback_sections(pb):
    out = ["#### Deck resampling (key lock off)\n",
           "THD+N: everything but the tone, relative to it. Spur: the high tone's first image, "
           "or its alias when the pitched tone is above the output's Nyquist, relative to the tone.\n"]
    rows = [[f"{r['file_rate']} → {r['output_rate']}", f"{r['tempo_pct']:+d} %", cell(r["thdn_tone_db"]),
             cell(r["gain_tone_db"], 3), f"{r['hf_hz']:.0f} → {r['hf_played_hz']:.0f}",
             cell(r["hf_gain_db"], 2), cell(r["hf_thdn_db"]), f"{r['spur']} {r['spur_hz']:.0f}",
             cell(r["spur_db"])] for r in pb["resampling"]]
    out.append(table(["File → output (Hz)", "Tempo", "THD+N 997 Hz (dB)", "Gain 997 Hz (dB)",
                      "High tone (Hz)", "Its gain (dB)", "Its THD+N (dB)", "Spur (Hz)", "Spur (dB)"], rows))
    out.append("#### Key lock (Master Tempo on, 48 kHz file and output, 997 Hz tone)\n")
    rows = [[f"{r['tempo_pct']:+d} %", f"{r['key_shift']:+g}", cell(r["thdn_db"]),
             cell(r["window_thdn_median_db"]), cell(r["window_thdn_worst_db"]),
             cell(r["level_spread_db"], 2)] for r in pb["keylock"]]
    out.append(table(["Tempo", "Key shift (semitones)", "THD+N over 1 s (dB)",
                      "100 ms windows: median (dB)", "worst (dB)", "Level spread (dB)"], rows))
    out.append("#### Recorder conversion (997 Hz at 44.1 kHz)\n"
               "Rows marked shipped measure the conversion used by the WAV writer in this build. "
               "The other rows are reference conversions.\n")
    rows = [[f"`{r['quantizer']}`" + (" (shipped)" if r["shipped"] else ""), str(r["bits"]),
             "silence" if r["level_dbfs"] is None else cell(r["level_dbfs"], 0),
             cell(r["dc_lsb"], 3), cell(r["error_dbfs"]), cell(r["harmonics_db"]),
             cell(r["tone_gain_db"], 2)] for r in pb["dither"]]
    out.append(table(["Conversion", "Bits", "Tone (dBFS)", "Error DC (LSB)", "Error RMS (dBFS)",
                      "Harmonics (dB)", "Tone gain (dB)"], rows))
    out.append("#### Recorder resampler at high device rates\n")
    rows = [[str(r["device_rate"]), str(r["file_rate"]), cell(r["thdn_tone_db"]), cell(r["gain_18k_db"], 3),
             cell(r["gain_20k_db"], 3), f"{r['ultrasonic_hz']:.0f} → {r['alias_hz']:.0f}",
             cell(r["alias_db"])] for r in pb["recorder_rates"]]
    out.append(table(["Device (Hz)", "File (Hz)", "THD+N 997 Hz (dB)", "18 kHz (dB)", "20 kHz (dB)",
                      "Ultrasonic → alias (Hz)", "Alias (dB)"], rows))
    return out


def markdown(fx, playback, result, *, title="FX sound report", baseline_name="the baseline", tree=""):
    out = [f"### {title}\n"]
    if fx is not None:
        parity = ", ".join(fx["parity"])
        switch = ("" if fx.get("parity_switch") else
                  " (this tree has no rekordbox parity switch, so only the default renders)")
        kinds = len({r["kind"] for r in fx["signals"]})
        out.append(f"{tree}{kinds} Beat FX kinds; rekordbox parity: {parity}{switch}.\n")
    if result.failures:
        out.append(f"**Gate FAILED** against {baseline_name}:\n")
        out += [f"- {f}" for f in result.failures]
        out.append("")
    else:
        out.append(f"**Gate passed**: no new clicks or overs against {baseline_name} "
                   f"(step crest +{CLICK_TOLERANCE_DB} dB tolerance; any new over fails).\n")
    if result.improved:
        out.append(f"**{len(result.improved)} gated figures improved** beyond the tolerance. "
                   "Regenerate the baseline (`--write-baseline`, docs/FX-SOUND-REPORT.md) to lock "
                   "them in, or they can regress unnoticed:\n")
        out += [f"- {i}" for i in result.improved]
        out.append("")
    if result.changes:
        out.append(f"<details><summary>{len(result.changes)} figures moved beyond their "
                   "tolerance (not gated)</summary>\n")
        out += [f"- {c}" for c in result.changes]
        out.append("\n</details>\n")
    if result.notes:
        out += [f"- {n}" for n in result.notes]
        out.append("")
    if fx is not None:
        out += fx_sections(fx)
    if playback is not None:
        out += playback_sections(playback)
    out.append("Sound figures are deterministic on one platform and toolchain; CPU times are not "
               "and are never compared. See docs/FX-SOUND-REPORT.md.\n")
    return "\n".join(out)


# ------------------------------------------------------------------------------------- files

def load(path, schema):
    try:
        with open(path, encoding="utf-8") as stream:
            data = json.load(stream)
    except (OSError, ValueError) as error:
        raise InputError(f"{path}: {error}") from error
    if not isinstance(data, dict) or data.get("schema") != schema:
        raise InputError(f"{path}: expected schema {schema}, found {data.get('schema') if isinstance(data, dict) else type(data).__name__}")
    return data


def from_job_log(path, text):
    """The combined report the CI step prints, gzipped and base64-encoded, between LOG_BEGIN
    and LOG_END. Each line's last word is taken, so the raw job log (a timestamp first) and
    `gh run view --log` (job, step and timestamp first) both work."""
    words = [line.split()[-1] if line.split() else "" for line in text.splitlines()]
    if LOG_BEGIN not in words:
        raise InputError(f"{path}: neither JSON nor a CI job log with a {LOG_BEGIN} block")
    start = words.index(LOG_BEGIN) + 1
    if LOG_END not in words[start:]:
        raise InputError(f"{path}: the {LOG_BEGIN} block has no {LOG_END}; is the log cut off?")
    blob = "".join(words[start:words.index(LOG_END, start)])
    try:
        return json.loads(gzip.decompress(base64.b64decode(blob, validate=True)))
    except (ValueError, OSError, EOFError) as error:
        raise InputError(f"{path}: unreadable {LOG_BEGIN} block: {error}") from error


def load_combined(path):
    """A combined sound-report.json (the CI artifact), or a CI job log that prints one."""
    try:
        with open(path, encoding="utf-8") as stream:
            text = stream.read()
    except (OSError, ValueError) as error:
        raise InputError(f"{path}: {error}") from error
    try:
        data = json.loads(text)
    except ValueError:
        data = from_job_log(path, text)
    if not isinstance(data, dict):
        raise InputError(f"{path}: not a combined sound report")
    fx, playback = data.get("fx"), data.get("playback")
    for name, part, schema in (("fx", fx, FX_SCHEMA), ("playback", playback, PLAYBACK_SCHEMA)):
        if part is not None and (not isinstance(part, dict) or part.get("schema") != schema):
            raise InputError(f"{path}: its {name} report is not {schema}")
    return fx, playback


def dump_baseline(data):
    """One entry per line, so a review shows which figures moved."""
    lines = ["{", f'  "schema": {json.dumps(data["schema"])},']
    parts = []
    for top in ("fx", "playback"):
        block = data[top]
        if block is None:
            parts.append(f'  "{top}": null')
            continue
        inner = []
        for name, rows in block.items():
            if not isinstance(rows, dict):
                inner.append(f'    "{name}": {json.dumps(rows)}')
                continue
            entries = [f"      {json.dumps(k)}: {json.dumps(v, sort_keys=True)}" for k, v in sorted(rows.items())]
            inner.append(f'    "{name}": {{\n' + ",\n".join(entries) + "\n    }")
        parts.append(f'  "{top}": {{\n' + ",\n".join(inner) + "\n  }")
    lines.append(",\n".join(parts))
    lines.append("}")
    return "\n".join(lines) + "\n"


def write_baseline(now, path, old_path, accept):
    """Write `now` to `path` after comparing it with the baseline it replaces (`old_path`):
    refuse to bless a regression unless `accept`, print what is tightened, and keep a section
    the given reports don't cover. Exit code."""
    old = None
    if old_path is not None and os.path.exists(old_path):
        try:
            old = load(old_path, BASELINE_SCHEMA)
        except InputError as error:
            if not accept:
                print(f"{error}\nnot written: the old baseline can't be compared, so nothing "
                      "would show what changes; pass --accept-regressions to replace it anyway",
                      file=sys.stderr)
                return 2
            print(f"replacing a baseline that can't be compared ({error})")
    if old is not None:
        compared = dict(old)
        for top, sections in (("fx", FX_SECTIONS), ("playback", tuple(PLAYBACK_SECTIONS))):
            if now[top] is None and old.get(top) is not None:
                now = {**now, top: old[top]}
                print(f"kept the baseline's {top} section: no {top} report was given")
            elif now[top] is not None:
                # A section the old baseline lacks is added, not a regression.
                had = old.get(top) if isinstance(old.get(top), dict) else {}
                gaps = [s for s in sections if not isinstance(had.get(s), dict)]
                if gaps:
                    compared[top] = {**now[top], **{s: had[s] for s in sections if s not in gaps}}
                    print(f"NOTE added {top} {', '.join(gaps)}: the old baseline had none")
        result = compare(now, compared)
        for line in result.failures:
            print(f"{'BLESSING' if accept else 'REGRESSION'} {line}", file=sys.stderr)
        if result.failures and not accept:
            print(f"not written: {len(result.failures)} regressions against {old_path}; fix them, "
                  "or pass --accept-regressions to bless them and say so in the PR", file=sys.stderr)
            return 1
        for line in result.improved:
            print(f"TIGHTENED {line}")
        for line in result.changes:
            print(f"CHANGED {line}")
        for line in result.notes:
            print(f"NOTE {line}")
    with open(path, "w", encoding="utf-8") as stream:
        stream.write(dump_baseline(now))
    print(f"wrote the sound baseline to {path}")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fx", help="fx-sound.json from the FX sound report test")
    parser.add_argument("--playback", help="playback-sound.json from the playback sound report test")
    parser.add_argument("--report", help="a combined sound-report.json (the CI artifact), or the CI job log that "
                        "prints it, instead of --fx/--playback")
    parser.add_argument("--baseline", help="committed baseline (packaging/fx_sound_baseline.json)")
    parser.add_argument("--write-baseline",
                        help="write the deterministic figures here and exit, after comparing them with "
                             "--baseline or the file being replaced")
    parser.add_argument("--accept-regressions", action="store_true",
                        help="with --write-baseline: bless the regressions it prints")
    parser.add_argument("--json", help="write the combined report and gate result here")
    parser.add_argument("--markdown", help="write the summary here")
    parser.add_argument("--title", default="FX sound report")
    parser.add_argument("--tree", default="", help="text naming the tree, put before the summary")
    args = parser.parse_args(argv)
    try:
        fx = load(args.fx, FX_SCHEMA) if args.fx else None
        playback = load(args.playback, PLAYBACK_SCHEMA) if args.playback else None
        if args.report:
            fx, playback = load_combined(args.report)
        if fx is None and playback is None:
            raise InputError("give --fx and/or --playback")
    except InputError as error:
        print(error, file=sys.stderr)
        return 2
    now = baseline_from(fx, playback)
    if args.write_baseline:
        return write_baseline(now, args.write_baseline, args.baseline or args.write_baseline,
                              args.accept_regressions)
    status = 0
    try:
        base = load(args.baseline, BASELINE_SCHEMA) if args.baseline else None
    except InputError as error:
        # Still write the report: CI uploads it, and a new baseline is generated from it.
        print(error, file=sys.stderr)
        base, status = None, 2
        result = Result(failures=[f"unusable baseline: {error}"])
    if status == 0:
        result = compare(now, base) if base is not None else Result(notes=["no baseline given; nothing was gated"])
    text = markdown(fx, playback, result, title=args.title, tree=args.tree,
                    baseline_name=f"`{args.baseline}`" if args.baseline else "no baseline")
    if args.markdown:
        with open(args.markdown, "w", encoding="utf-8") as stream:
            stream.write(text)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as stream:
            json.dump({"fx": fx, "playback": playback,
                       "gate": {"failures": result.failures, "changes": result.changes,
                                "notes": result.notes, "improved": result.improved}}, stream, indent=1)
            stream.write("\n")
    for line in result.improved:
        print(f"IMPROVED {line} (regenerate the baseline to lock it in)")
    if status:
        return status
    for line in result.failures:
        print(f"REGRESSION {line}", file=sys.stderr)
    return 1 if result.failures else 0


if __name__ == "__main__":
    sys.exit(main())
