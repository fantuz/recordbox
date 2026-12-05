"""Author a recordbox MIDI profile from an AlphaTheta/Pioneer DJ "List of MIDI messages" PDF.

AlphaTheta publishes a MIDI message list for its controllers so other DJ software can map them.
Most DDJ and XDJ models share one numbering scheme (PLAY/PAUSE is note 0x0B on each deck's
channel, the jog platter is CC 0x22/0x23, the channel fader is CC 0x13, and so on). This tool
starts from that scheme and keeps a row only when the model's own list confirms it: the same
MIDI channels, NOTE/CC type and number, the SHIFT state, and the control's name printed beside
the row. Rows the list doesn't confirm are left out rather than guessed.

    python -I tools/controllers/pioneer_profile.py LIST.pdf MODEL [--check PROFILE.csv] [--write OUT.csv]

``--check`` compares the result with an existing profile and reports every disagreement.
"""
import argparse
import re
import subprocess
import sys
from pathlib import Path

KIND = re.compile(r"(?<![\w/])(?P<ch>\d{1,2}(?:\s?/\s?\d{1,2})*)\s+(?P<kind>NOTE|Note|CC)\b\s+(?P<dec>\d{1,3}|[-－])")
MSB = re.compile(r"(?:0x)?([0-9A-F]{2})\s+MSB")
PAIR = re.compile(r"^\s*(\d{1,3})\s{3,}(?:0x)?([0-9A-F]{2})\s*(?:MSB)?\s*$")

# name, label, kind, NOTE/CC, data 1 candidates, shift, name pattern, output, options
DECK = [
    ("PlayPause", "Play / pause", "Button", "NOTE", [11], False, r"PLAY", True, "Fast;"),
    ("Cue", "Deck cue", "Button", "NOTE", [12], False, r"\bCUE\b", True, "Fast;"),
    ("Sync", "Beat sync", "Button", "NOTE", [88, 93], False, r"SYNC", True, ""),
    ("Shift", "Shift", "Button", "NOTE", [63], False, r"SHIFT", False, ""),
    ("JogTouch", "Touch platter", "JogTouch", "NOTE", [54], False, r"JOG|Platter|PLATTER", False, ""),
    ("JogScratch", "Vinyl platter", "JogRotate", "CC", [34], False, r"JOG|Platter|Vinyl", False, ""),
    ("JogPitchBend", "CDJ platter", "JogRotate", "CC", [35], False, r"JOG|Platter|Vinyl", False, ""),
    ("WheelPitchBend", "Jog edge", "JogRotate", "CC", [33], False, r"JOG|[Ww]heel|WHEEL", False, ""),
    ("JogSearch", "Shift + platter", "JogRotate", "CC", [41, 31], True, r"JOG|Platter|PLATTER", False, ""),
    ("TempoSlider", "Tempo", "KnobSliderHiRes", "CC", [0], False, r"(?i)tempo", False, "Fast;"),
    ("Gain", "Trim", "KnobSliderHiRes", "CC", [4], False, r"TRIM", False, ""),
    ("EQHigh", "High", "KnobSliderHiRes", "CC", [7], False, r"(?i)\bhi(gh)?\b", False, "Fast;"),
    ("EQMid", "Mid", "KnobSliderHiRes", "CC", [11], False, r"(?i)\bmid\b", False, "Fast;"),
    ("EQLow", "Low", "KnobSliderHiRes", "CC", [15], False, r"(?i)\blow\b", False, "Fast;"),
    ("ChannelFader", "Channel fader", "KnobSliderHiRes", "CC", [19], False, r"FADER", False, "Fast;"),
    ("HeadphoneCue", "Channel cue", "Button", "NOTE", [84], False, r"CUE|PHONE", True, ""),
    ("LoopIn", "Loop in", "Button", "NOTE", [16], False, r"\bIN\b", True, ""),
    ("LoopOut", "Loop out", "Button", "NOTE", [17], False, r"OUT", True, ""),
    ("ReloopExit", "Reloop / exit", "Button", "NOTE", [77], False, r"RELOOP|EXIT", True, ""),
]
GLOBAL = [
    ("CFXParameterCH1", "Channel 1 filter", "KnobSliderHiRes", "CC", [23], False, r"FILTER|COLOR|CFX", False, ""),
    ("CFXParameterCH2", "Channel 2 filter", "KnobSliderHiRes", "CC", [24], False, r"FILTER|COLOR|CFX", False, ""),
    ("CFXParameterCH3", "Channel 3 filter", "KnobSliderHiRes", "CC", [25], False, r"FILTER|COLOR|CFX", False, ""),
    ("CFXParameterCH4", "Channel 4 filter", "KnobSliderHiRes", "CC", [26], False, r"FILTER|COLOR|CFX", False, ""),
    ("CrossFader", "Crossfader", "KnobSliderHiRes", "CC", [31], False, r"CROSS", False, "Fast;"),
    ("MasterLevel", "Master level", "KnobSliderHiRes", "CC", [8], False, r"MASTER|MAIN", False, ""),
    ("MasterCue", "Master cue", "Button", "NOTE", [99], False, r"CUE", True, ""),
    ("HeadphonesMix", "Headphones mix", "KnobSliderHiRes", "CC", [12], False, r"MIX", False, ""),
    ("HeadphonesVolume", "Headphones level", "KnobSliderHiRes", "CC", [13], False, r"LEVEL|VOL", False, ""),
    ("Browse", "Turn browser", "Rotary", "CC", [64], False, r"BROWSE|Rotary|ROTARY|SELECT", False, ""),
    ("Forward", "Press browser", "Button", "NOTE", [65], False, r"BROWSE|Rotary|ROTARY|SELECT", False, ""),
    ("Back", "Back", "Button", "NOTE", [101], False, r"BACK", False, ""),
]
LOAD = [70, 71, 72, 73]
GLOBAL_CHANNEL = 7


def text_of(pdf):
    return subprocess.run(["pdftotext", "-layout", str(pdf), "-"], capture_output=True, text=True, check=True).stdout


def split_number(lines, i):
    """Data 1 of a 14-bit row whose number is printed on the MSB line above or beside it.

    Accepted only when the decimal and hex columns agree (``0 ... 00``, ``19 ... 13``) or the
    hex value carries an MSB label."""
    for j in (i - 1, i, i + 1):
        if not 0 <= j < len(lines):
            continue
        m = MSB.search(lines[j])
        if m:
            return int(m[1], 16)
        for a, b in PAIR.findall(lines[j]):
            if int(a) == int(b, 16):
                return int(a)
    return None


def parse(text):
    """Every NOTE/CC row of the list: channels, kind, data 1, SHIFT, name text around it, LED output."""
    lines = text.splitlines()
    rows = []
    for i, line in enumerate(lines):
        for m in KIND.finditer(line):
            channels = tuple(int(c) for c in re.split(r"\s?/\s?", m["ch"]))
            if not all(1 <= c <= 16 for c in channels):
                continue
            dec = m["dec"]
            if dec.isdigit():
                d1 = int(dec)
            else:
                d1 = split_number(lines, i)
                if d1 is None:
                    continue
            if d1 > 127:
                continue
            before = line[:m.start()]
            context = "  ".join(lines[max(0, i - 6):i + 7])
            shift = "+SHIFT" in before or re.search(r"\bYes\b", before) is not None
            out = "Same as MIDI-IN" in line or len(re.findall(r"0x[9B][0-9A-F]", line)) >= 2
            rows.append({"line": i, "channels": channels, "kind": m["kind"].upper(), "d1": d1,
                         "shift": shift, "context": context, "near": "  ".join(lines[max(0, i - 2):i + 2]), "out": out})
    return rows


def find(rows, kind, d1s, shift, pattern, channels):
    """The first candidate number the list confirms on every one of these channels, with the
    control's name printed nearby. A list may give one row per channel or one row for all."""
    for d1 in d1s:
        hits = [r for r in rows if (r["kind"], r["d1"], r["shift"]) == (kind, d1, shift)
                and re.search(pattern, r["context"])]
        covered = {c for r in hits for c in r["channels"]}
        if hits and set(channels) <= covered:
            return {**hits[0], "out": all(r["out"] for r in hits if set(r["channels"]) & set(channels))}
    return None


def deck_channels(rows):
    return sorted({c for x in rows if (x["kind"], x["d1"], x["shift"]) == ("NOTE", 11, False)
                   and re.search("PLAY", x["context"]) for c in x["channels"] if c <= 4})


def pad_channels(rows, decks):
    """MIDI channels per deck for the hot cue pads, and for the pads with SHIFT where the list
    gives them their own channels, from rows for pads 1-8 in HOT CUE mode."""
    def complete(shift):
        notes = {}
        for r in rows:
            if r["kind"] != "NOTE" or r["shift"] != shift or r["d1"] > 7 or not re.search(r"HOT\s?CUE", r["near"]):
                continue
            for c in r["channels"]:
                if c not in decks and c != GLOBAL_CHANNEL:
                    notes.setdefault(c, set()).add(r["d1"])
        return sorted(c for c, v in notes.items() if v == set(range(8)))
    plain, shifted = complete(False), complete(True)
    if shifted and len(plain) == len(decks) and len(shifted) == len(decks):
        return plain, shifted
    if len(plain) == 2 * len(decks) and not shifted:
        # Lists that give the SHIFT layer its own channel without marking the row +SHIFT
        # (DDJ-400: deck 1 pads on 8, with SHIFT on 9).
        return plain[::2], plain[1::2]
    if len(plain) == len(decks):
        return plain, []
    return [], []


def cell(code):
    return f"{code:04X}"


def build(pdf, model):
    rows = parse(text_of(pdf))
    decks = deck_channels(rows)
    if len(decks) < 2:
        raise SystemExit(f"{model}: no PLAY/PAUSE rows on deck channels; not a DDJ-style list")
    out, missing = [], []

    def line(name, label, kind, codes, led, opts, global_code=None):
        c = [""] * 15
        c[0], c[1], c[2] = name, label, kind
        if global_code is not None:
            c[3] = cell(global_code)
            if led:
                c[8] = cell(global_code)
        else:
            for i, v in enumerate(codes):
                c[4 + i] = cell(v)
                if led:
                    c[9 + i] = cell(v)
        c[13] = opts
        out.append(",".join(c))

    for name, label, kind, mk, d1s, shift, pat, led, opts in DECK:
        r = find(rows, mk, d1s, shift, pat, decks)
        if r is None:
            missing.append(name)
            continue
        status = 0x90 if mk == "NOTE" else 0xB0
        if kind == "KnobSliderHiRes" and not find(rows, "CC", [r["d1"] + 32], shift, r".", decks) \
                and "LSB" not in r["near"]:
            kind = "KnobSlider"
        line(name, label, kind, [((status | (c - 1)) << 8) | r["d1"] for c in decks], led and r["out"], opts)
    for name, label, kind, mk, d1s, shift, pat, led, opts in GLOBAL:
        if name.startswith("CFXParameterCH") and int(name[-1]) > len(decks):
            continue
        r = find(rows, mk, d1s, shift, pat, [GLOBAL_CHANNEL])
        if r is None:
            missing.append(name)
            continue
        status = (0x90 if mk == "NOTE" else 0xB0) | (GLOBAL_CHANNEL - 1)
        if kind == "KnobSliderHiRes" and "LSB" not in r["near"] and not find(rows, "CC", [r["d1"] + 32], False, r".", [GLOBAL_CHANNEL]):
            kind = "KnobSlider"
        line(name, label, kind, [], led and r["out"], opts, global_code=(status << 8) | r["d1"])
    loads = [find(rows, "NOTE", [d1], False, r".", [GLOBAL_CHANNEL]) for d1 in LOAD[:len(decks)]]
    if all(loads) and re.search(r"LOAD", "\n".join(r["context"] for r in loads)):
        line("Load", "Load selected track", "Button", [0x9600 | d1 for d1 in LOAD[:len(decks)]], False, "")
    else:
        missing.append("Load")
    pads, shifted = pad_channels(rows, decks)
    if pads:
        for p in range(8):
            line(f"PAD{p + 1}_HotCue", f"Hot cue {'ABCDEFGH'[p]}", "Pad", [((0x90 | (c - 1)) << 8) | p for c in pads], True, "Fast;")
            if shifted:
                line(f"PAD{p + 1}_HotCue+Shift", f"Clear {'ABCDEFGH'[p]}", "Pad",
                     [((0x90 | (c - 1)) << 8) | p for c in shifted], True, "Fast;")
    else:
        missing.append("hot cue pads")
    return decks, pads, shifted, out, missing


def check(rows, profile):
    """Disagreements between generated rows and an existing profile with the same control names."""
    theirs = {}
    for raw in Path(profile).read_text(encoding="utf-8-sig").splitlines():
        if raw and not raw.startswith(("#", "@")):
            c = raw.split(",")
            theirs.setdefault(c[0], []).append([x.upper() for x in c[3:8]])
    problems, compared = [], 0
    for raw in rows:
        c = raw.split(",")
        if c[0] not in theirs:
            continue
        compared += 1
        ours = [x.upper() for x in c[3:8]]
        if ours not in theirs[c[0]]:
            problems.append(f"{c[0]}: generated {ours}, profile {theirs[c[0]]}")
    return compared, problems


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("pdf")
    ap.add_argument("model")
    ap.add_argument("--check")
    ap.add_argument("--write")
    ap.add_argument("--source", default="")
    a = ap.parse_args()
    decks, pads, shifted, rows, missing = build(a.pdf, a.model)
    print(f"{a.model}: decks on MIDI channels {decks}, pads {pads or '-'} / shift {shifted or '-'}, "
          f"{len(rows)} rows; not confirmed: {', '.join(missing) or 'none'}")
    if a.check:
        compared, problems = check(rows, a.check)
        print(f"  compared {compared} rows with {Path(a.check).name}: {len(problems)} disagreements")
        for p in problems:
            print("   ", p)
    if a.write:
        header = [f"@file,1,{a.model}",
                  f"# {len(decks)}-deck USB MIDI mapping by recordbox, authored from public MIDI commands.",
                  f"# Source: AlphaTheta {a.model} List of MIDI messages{(' ' + a.source) if a.source else ''}.",
                  "# Generated by tools/controllers/pioneer_profile.py: each row is confirmed by the list."]
        Path(a.write).write_bytes(("\r\n".join(header + rows) + "\r\n").encode())
    return 0 if len(rows) >= 20 else 1


if __name__ == "__main__":
    sys.exit(main())
