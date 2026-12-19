"""Summarise the FX and playback sound reports and gate them against a committed baseline.

Inputs are the JSON files the ignored Rust tests write to RECORDBOX_FX_RENDER_REPORT_DIR:
`fx-sound.json` (fx::fx_sound_report::fx_sound_report, #182) and `playback-sound.json`
(audio::playback_sound_report::playback_sound_report, #123). See docs/FX-SOUND-REPORT.md.

The gate fails (exit 1) on a regression in clicks or overs only: an event's largest sample
step more than CLICK_TOLERANCE_DB above the baseline while also standing out that much
further above the steady steps around it (so louder repeats alone are a level change, not
a click), or a render with more samples above full scale than the baseline and a higher
peak. Other figures that move beyond their
tolerance are listed as changes. CPU times are reported, never compared: they depend on the
machine. Exit 2: unreadable input or wrong schema.
"""

import argparse
import json
import sys
from dataclasses import dataclass, field

FX_SCHEMA = "recordbox-fx-sound-v1"
PLAYBACK_SCHEMA = "recordbox-playback-sound-v1"
BASELINE_SCHEMA = "recordbox-sound-baseline-v1"

CLICK_TOLERANCE_DB = 1.5
IMPROVED_DB = 3.0
PEAK_SLACK_DB = 0.1

# Changes beyond these are listed (not gated): (absolute tolerance, relative tolerance).
TOLERANCES = {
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


@dataclass
class Result:
    failures: list = field(default_factory=list)
    changes: list = field(default_factory=list)
    notes: list = field(default_factory=list)


def key(*parts):
    return "|".join(str(p) for p in parts)


def excess(event):
    """How far an event's step stands out above the steady steps 30 ms before and 300 ms
    after it (dB). Negative: it doesn't."""
    return round(event["step_db"] - max(event["before_db"], event["settled_db"]), 2)


def baseline_from(fx, playback):
    """The deterministic part of the reports, keyed for comparison (no CPU timing)."""
    out = {"schema": BASELINE_SCHEMA, "fx": None, "playback": None}
    if fx is not None:
        out["fx"] = {
            "parity": list(fx["parity"]),
            "signals": {key(r["kind"], r["parity"], r["rate"], r["signal"]):
                        {f: r[f] for f in SIGNAL_FIELDS} for r in fx["signals"]},
            "events": {key(r["kind"], r["parity"], r["event"]):
                       {"step_db": r["step_db"], "excess_db": excess(r)}
                       for r in fx["events"] if r["applied"]},
            "events_renders": {key(r["kind"], r["parity"], "events"):
                               {"peak_dbfs": r["peak_dbfs"], "overs": r["overs"]}
                               for r in fx["events_renders"]},
        }
    if playback is not None:
        out["playback"] = {
            section: {key(*(r[k] for k in keys)): {f: r[f] for f in fields} for r in playback[section]}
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


def compare_rows(where, now, base, result, gated):
    for k in sorted(set(base) - set(now)):
        result.failures.append(f"{where} {k}: in the baseline but no longer measured")
    new = sorted(set(now) - set(base))
    if new:
        result.notes.append(f"{where}: {len(new)} entries have no baseline yet (first: {new[0]})")
    for k in sorted(set(now) & set(base)):
        n, b = now[k], base[k]
        if gated and "step_db" in n:
            # A click: the step grew, and it stands out further above the steady steps around
            # it. A step that grew with the effect's level (louder repeats) is a level change.
            if (n["step_db"] > b["step_db"] + CLICK_TOLERANCE_DB
                    and n["excess_db"] > max(b["excess_db"], 0.0) + CLICK_TOLERANCE_DB):
                result.failures.append(
                    f"click: {k} step {n['step_db']:.1f} dB > baseline {b['step_db']:.1f} dB "
                    f"+ {CLICK_TOLERANCE_DB}, standing {n['excess_db']:+.1f} dB above the steady "
                    f"steps (baseline {b['excess_db']:+.1f})")
            elif n["step_db"] < b["step_db"] - IMPROVED_DB:
                result.notes.append(
                    f"{k}: step improved from {b['step_db']:.1f} to {n['step_db']:.1f} dB; "
                    "consider regenerating the baseline")
            continue
        if gated and "overs" in n:
            if n["overs"] > b["overs"] and n["peak_dbfs"] > b["peak_dbfs"] + PEAK_SLACK_DB:
                result.failures.append(
                    f"overs: {k} {n['overs']} samples above full scale (baseline {b['overs']}), "
                    f"peak {n['peak_dbfs']:.2f} dBFS (baseline {b['peak_dbfs']:.2f})")
        for name, value in n.items():
            if name in TOLERANCES and moved(name, value, b.get(name)):
                result.changes.append(f"{where} {k} {name}: {fmt(b.get(name))} -> {fmt(value)}")


def compare(now, base):
    """Compare two `baseline_from` dictionaries."""
    result = Result()
    if now["fx"] is not None and base.get("fx") is not None:
        for section in ("signals", "events", "events_renders"):
            current, committed = now["fx"][section], base["fx"][section]
            parities = set(now["fx"]["parity"]) - set(base["fx"]["parity"])
            # A parity setting the baseline never saw is new, not a regression.
            current = {k: v for k, v in current.items() if k.split("|")[1] not in parities}
            compare_rows(f"fx {section}", current, committed, result, gated=True)
        for p in sorted(set(now["fx"]["parity"]) - set(base["fx"]["parity"])):
            result.notes.append(f"rekordbox parity '{p}' has no baseline yet; regenerate it to gate it")
    elif now["fx"] is None:
        result.notes.append("no FX report given")
    if now["playback"] is not None and base.get("playback") is not None:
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
    """The event whose step most exceeds the steady steps around it (the 30 ms before and
    300 ms after), and by how much (dB): a click rather than the effect's own character."""
    best = None
    for r in events:
        if r["kind"] == kind and r["parity"] == parity and r["applied"]:
            excess = r["step_db"] - max(r["before_db"], r["settled_db"])
            if best is None or excess > best[1]:
                best = (r["event"], round(excess, 2))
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
        "Step LEVEL / time / knob (dB)", "Worst transient (dB over steady)",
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
        f"{st.get('click_window_ms', 30)} ms after the event on a {st.get('carrier_hz')} Hz "
        f"carrier at {st.get('carrier_dbfs')} dBFS, relative to the clean carrier's (0 dB: "
        "nothing stands out). Worst transient: the event whose step most exceeds the steps 30 ms "
        "before and 300 ms after it, which separates a click from an effect's own texture "
        "(CRUSH, NOISE, MOBIUS). Overs: samples above full scale in all renders. CPU: per "
        f"{st.get('cpu_block_frames')}-frame buffer on this runner; indicative only.\n")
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
               "`recorder_to_i16` is what the recorder writes; the others are reference conversions "
               "it does not offer, for comparison.\n")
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
        out.append(f"**Gate FAILED** against {baseline_name}: new clicks or overs.\n")
        out += [f"- {f}" for f in result.failures]
        out.append("")
    else:
        out.append(f"**Gate passed**: no new clicks or overs against {baseline_name} "
                   f"(clicks +{CLICK_TOLERANCE_DB} dB tolerance).\n")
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


def load_combined(path):
    try:
        with open(path, encoding="utf-8") as stream:
            data = json.load(stream)
    except (OSError, ValueError) as error:
        raise InputError(f"{path}: {error}") from error
    fx, playback = data.get("fx"), data.get("playback")
    if fx is not None and fx.get("schema") != FX_SCHEMA or playback is not None and playback.get("schema") != PLAYBACK_SCHEMA:
        raise InputError(f"{path}: not a combined sound report")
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


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fx", help="fx-sound.json from the FX sound report test")
    parser.add_argument("--playback", help="playback-sound.json from the playback sound report test")
    parser.add_argument("--report", help="a combined sound-report.json (the CI artifact) instead of --fx/--playback")
    parser.add_argument("--baseline", help="committed baseline (packaging/fx_sound_baseline.json)")
    parser.add_argument("--write-baseline", help="write the deterministic figures here and exit")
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
        now = baseline_from(fx, playback)
        if args.write_baseline:
            with open(args.write_baseline, "w", encoding="utf-8") as stream:
                stream.write(dump_baseline(now))
            print(f"wrote the sound baseline to {args.write_baseline}")
            return 0
        base = load(args.baseline, BASELINE_SCHEMA) if args.baseline else None
    except InputError as error:
        print(error, file=sys.stderr)
        return 2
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
                                "notes": result.notes}}, stream, indent=1)
            stream.write("\n")
    for line in result.failures:
        print(f"REGRESSION {line}", file=sys.stderr)
    return 1 if result.failures else 0


if __name__ == "__main__":
    sys.exit(main())
