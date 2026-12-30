"""Convert Mixxx controller mappings (``*.midi.xml``) into recordbox built-in profiles.

Mixxx (https://mixxx.org) is free software under the GNU General Public License, version 2
or later. Its controller mappings are part of it, so every profile this tool writes is a
derivative of a Mixxx file and is distributed under the same licence. Each output file names
its source file, authors and the Mixxx commit, and the profiles folder carries the GPL text.

Only plain MIDI bindings convert: a Mixxx control bound to a ``[ChannelN] play`` key becomes a
recordbox ``PlayPause`` row for deck N, and so on. Selected jog bindings have an explicit, source-checked translation. Other
JavaScript bindings are not generally portable and are listed as not converted.

Usage:
    python tools/controllers/mixxx_import.py MIXXX_CHECKOUT --commit SHA
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
PROFILES = ROOT / "app/src/midi/profiles"
OUT = PROFILES / "mixxx"
MANIFEST = PROFILES / "library.json"

# See mixxxdj/mixxx#17757. The original and MK2 can advertise the same
# primary input. Only the user can tell us which loop layout to use.
MK2_XML = "Hercules_DJControl_Inpulse_300mk2.midi.xml"
MK2_MODEL = "DJControl Inpulse 300 MK2"
MK2_REVISION = "d7e9600d97f1e5ee61b5d5ab198662716be63564"
MK2_SHA256 = "ac62b5388bfb85a1b4f0bee55f54dbd52dbb2e0b813f2c776d22f39a488e5643"
INPULSE_TIP = ("This map uses the original Inpulse 300 loop buttons. The MK2 can show the same port name. "
               "For that layout, select the DJControl Inpulse 300 MK2 template. Use MIDI Learn for jogs.")

# Deck controls: Mixxx key -> (recordbox function, label, kind). Kinds: B = button, P = pad,
# K = continuous knob or fader.
DECK = {
    "play": ("PlayPause", "Play / pause", "B"),
    "cue_default": ("Cue", "Cue", "B"),
    "stop": ("DeckStop", "Stop", "B"),
    "sync_enabled": ("Sync", "Sync", "B"),
    "beatsync": ("Sync", "Sync", "B"),
    "keylock": ("MasterTempo", "Key lock", "B"),
    "pfl": ("HeadphoneCue", "Headphones cue", "B"),
    "volume": ("ChannelFader", "Channel fader", "K"),
    "pregain": ("Gain", "Gain", "K"),
    "filterLow": ("EQLow", "Low EQ", "K"),
    "filterMid": ("EQMid", "Mid EQ", "K"),
    "filterHigh": ("EQHigh", "High EQ", "K"),
    "rate": ("TempoSlider", "Tempo", "K"),
    "rate_temp_up": ("PitchBendUp", "Pitch bend up", "B"),
    "rate_temp_down": ("PitchBendDown", "Pitch bend down", "B"),
    "fwd": ("SearchFwd", "Search forward", "B"),
    "back": ("SearchRev", "Search back", "B"),
    "reverse": ("Reverse", "Reverse", "B"),
    "slip_enabled": ("Slip", "Slip", "B"),
    "quantize": ("Quantize", "Quantize", "B"),
    "LoadSelectedTrack": ("Load", "Load selected track", "B"),
    "loop_in": ("LoopIn", "Loop in", "B"),
    "loop_out": ("LoopOut", "Loop out", "B"),
    "reloop_exit": ("ReloopExit", "Reloop / exit", "B"),
    "reloop_toggle": ("ReloopExit", "Reloop / exit", "B"),
    "loop_halve": ("LoopHalf", "Loop 1/2", "B"),
    "loop_double": ("LoopDouble", "Loop x2", "B"),
    "beatloop_4_activate": ("4BeatLoop", "4-beat loop", "B"),
    "beatloop_4_toggle": ("4BeatLoop", "4-beat loop", "B"),
    "beatloop_activate": ("AutoLoop", "Auto loop", "B"),
    "start": ("JumpToTrackStart", "Jump to track start", "B"),
}
for n in range(1, 9):
    DECK[f"hotcue_{n}_activate"] = (f"PAD{n}_HotCue", f"Hot cue {n}", "P")
    DECK[f"hotcue_{n}_clear"] = (f"PAD{n}_HotCue+Shift", f"Delete hot cue {n}", "P")

EQ = {"parameter1": ("EQLow", "Low EQ"), "parameter2": ("EQMid", "Mid EQ"), "parameter3": ("EQHigh", "High EQ")}

# Controls without a deck: (group, key) -> (function, label, kind). R = relative encoder.
GLOBAL = {
    ("[Master]", "crossfader"): ("CrossFader", "Crossfader", "K"),
    ("[Master]", "gain"): ("MasterLevel", "Master level", "K"),
    ("[Master]", "headGain"): ("HeadphonesVolume", "Headphones volume", "K"),
    ("[Master]", "headMix"): ("HeadphonesMix", "Headphones mix", "K"),
    ("[Playlist]", "SelectTrackKnob"): ("Browse", "Browse", "R"),
    ("[Library]", "MoveVertical"): ("Browse", "Browse", "R"),
    ("[Playlist]", "SelectNextTrack"): ("BrowseDown", "Browse down", "B"),
    ("[Playlist]", "SelectPrevTrack"): ("BrowseUp", "Browse up", "B"),
    ("[Library]", "MoveDown"): ("BrowseDown", "Browse down", "B"),
    ("[Library]", "MoveUp"): ("BrowseUp", "Browse up", "B"),
    ("[Library]", "GoToItem"): ("Forward", "Open / enter", "B"),
}

# Deck outputs: Mixxx key -> recordbox function that lights.
OUTPUTS = {
    "play_indicator": "PlayPause", "play": "PlayPause", "cue_indicator": "Cue", "sync_enabled": "Sync",
    "pfl": "HeadphoneCue", "keylock": "MasterTempo", "slip_enabled": "Slip", "quantize": "Quantize",
    "reverse": "Reverse",
}
for n in range(1, 9):
    OUTPUTS[f"hotcue_{n}_enabled"] = f"PAD{n}_HotCue"
    OUTPUTS[f"hotcue_{n}_status"] = f"PAD{n}_HotCue"

FAST = {"PlayPause", "Cue", "TempoSlider", "ChannelFader", "CrossFader", "Gain", "EQLow", "EQMid", "EQHigh",
        "LoopIn", "LoopOut", "ReloopExit", "4BeatLoop", "LoopHalf", "LoopDouble"}
GLOBAL_FUNCTIONS = {"CrossFader", "MasterLevel", "HeadphonesVolume", "HeadphonesMix", "Browse", "BrowseUp",
                    "BrowseDown", "Forward"}

VENDORS = ["Allen and Heath", "American Audio", "Native Instruments", "DJ TechTools", "DJ-Tech", "MixVibes",
           "M-Audio", "Numark", "Hercules", "Pioneer", "Denon", "Reloop", "Vestax", "Stanton", "Behringer",
           "Akai", "Korg", "Novation", "Roland", "Gemini", "Ion", "Icon", "Rane", "Traktor"]

# recordbox already has its own profile for these, or reads them another way. compare_profiles.py
# converts them anyway to list what the Mixxx mapping covers that the hand-made one does not.
HANDMADE = re.compile(r"DDJ-200|DDJ-400|Inpulse.200|Mixtrack Pro FX|Kontrol X1|DJ Console RMX$", re.I)
# Generic surfaces, apps and keyboards: their port names would claim devices people use for other
# things, so they become templates that are applied by hand and never chosen automatically.
GENERIC = re.compile(r"MIDI.Keyboard|Wireless DJ App|MPD24|nanoKONTROL|nanoPAD|Launchpad|QuNeo|Midi.for.light"
                     r"|MidiControl|iControls|P1Nano|BCR2000|Tweaker|TEK2|joyMIDI|KeyLab|SMK|SMC|TrakProDJ", re.I)
# Templates need fewer rows: a pad grid or knob box rarely has two full decks.
TEMPLATE_MIN_ROWS = 6


def port_labels(name: str, model: str) -> list[str]:
    """MIDI port names the profile claims: the model without its vendor, the full name, and
    each member of a "2/4" family. OS notes in brackets are dropped."""
    labels = set()
    for base in (model, name):
        base = re.sub(r"\s*\((?:Linux|OS X|Windows|macOS)\)", "", base).strip()
        variants = {base}
        optional = re.fullmatch(r"(.*?)\s*\((\w+)\)\s*(.*)", base)  # "MixTrack (Pro) 3"
        if optional:
            variants = {re.sub(r"\s+", " ", f"{optional[1]} {optional[3]}").strip(),
                        re.sub(r"\s+", " ", f"{optional[1]} {optional[2]} {optional[3]}").strip()}
        for variant in variants:
            m = re.fullmatch(r"(.*?)(\d+(?:\.\d+)?)/(\d+(?:\.\d+)?)(.*)", variant)
            if m:
                labels.update({f"{m[1]}{m[2]}{m[4]}".strip(), f"{m[1]}{m[3]}{m[4]}".strip()})
            else:
                labels.add(variant)
    return sorted(label for label in labels if len(label) >= 4)


# Component names (lower case, "Button" dropped) of Mixxx Components-style scripts -> Mixxx key.
COMPONENTS = {
    "play": "play", "cue": "cue_default", "sync": "sync_enabled", "keylock": "keylock", "pfl": "pfl",
    "headphonecue": "pfl", "load": "LoadSelectedTrack", "slip": "slip_enabled", "quantize": "quantize",
    "volume": "volume", "channelfader": "volume", "volumefader": "volume", "gain": "pregain", "pregain": "pregain",
    "trim": "pregain", "tempofader": "rate", "pitchfader": "rate", "rate": "rate", "loopin": "loop_in",
    "loopout": "loop_out", "reloop": "reloop_exit", "loophalve": "loop_halve", "loopdouble": "loop_double",
}


def component_function(group: str, key: str) -> str | None:
    if not deck_of(group):
        return None
    parts = [p for p in re.split(r"\.", key) if p]
    # The component is the part before .input / .inputMSB (or the last part).
    while parts and parts[-1].lower() in {"input", "inputmsb", "press", "onpress"}:
        parts.pop()
    if not parts or parts[-1].lower() == "inputlsb":
        return None
    name = re.sub(r"\[\d+\]$", "", parts[-1])
    hot = re.fullmatch(r"hotcues?(?:button|pad)?\[(\d)\]", parts[-1], re.I)
    if hot and 1 <= int(hot[1]) <= 8:
        return f"hotcue_{hot[1]}_activate"
    name = re.sub(r"(?i)button$", "", name).lower()
    return COMPONENTS.get(name)


@dataclass
class Row:
    name: str
    label: str
    kind: str
    inputs: dict = field(default_factory=dict)   # deck (0 = none) -> code
    outputs: dict = field(default_factory=dict)
    options: str = ""


def code(status: str, midino: str) -> int:
    return (int(status, 16) & 0xFF) << 8 | (int(midino, 16) & 0x7F)


def text(element, tag):
    found = element.find(tag)
    return (found.text or "").strip() if found is not None and found.text else ""


def deck_of(group: str) -> int | None:
    m = re.fullmatch(r"\[Channel([1-4])\]", group)
    return int(m[1]) if m else None


# Source XML supplies addresses and deck assignments. These exact source/key
# allowlists reflect the matching Mixxx scripts at the source commit in NOTICE.
# Do not infer jog MIDI encoding from a callback name, a brand, or a USB driver.
# The second group is the separate ring/off-platter rotation on the SB2.
JOG_PROFILES = {
    "Denon MC4000.midi.xml": (
        (".jogWheel", 0x06, "JogScratch", "J", "JogSigned;"),
        (".platterTouch", 0x06, "JogTouch", "T", "JogTouchAny;"),
    ),
    "Denon-MC7000.midi.xml": (
        (".wheelTurn", 0x06, "JogScratch", "J", "JogSignedSplit=100;"),
        (".wheelTouch", 0x06, "JogTouch", "T", ""),
        (".vinylModeToggle", 0x07, "Vinyl", "B", ""),
    ),
    "Numark Mixtrack Platinum FX.midi.xml": (
        (".wheelTurn", 0x06, "JogScratch", "J", "JogSigned;"),
        (".wheelTouch", 0x06, "JogTouch", "T", ""),
    ),
    "Roland_DJ-505.midi.xml": (
        (".wheelTurn", 0x06, "JogScratch", "J", ""),
        (".wheelTouch", 0x06, "JogTouch", "T", ""),
    ),
    "Hercules_DJControl_Inpulse_500.midi.xml": (
        (".jogWheel.inputWheel", 0x0A, "JogScratch", "J", "JogSigned;"),
        (".jogWheel.inputWheel", 0x09, "JogPitchBend", "J", "JogSigned;"),
        (".jogWheel.inputTouch", 0x08, "JogTouch", "T", ""),
    ),
    # DJCStarlight.scratchWheel / bendWheel turn 0x01 (clockwise) or 0x7F into +1/-1 and
    # scratch at 248 counts per turn; wheelTouch enables scratching. Deck = wire channel.
    "Hercules DJControl Starlight.midi.xml": (
        (".scratchWheel", 0x0A, "JogScratch", "J", "JogSigned;"),
        (".bendWheel", 0x09, "JogPitchBend", "J", "JogSigned;"),
        (".wheelTouch", 0x08, "JogTouch", "T", ""),
    ),
    "Pioneer-DDJ-SB2.midi.xml": (
        (".jogPlatterTick", 0x22, "JogScratch", "J", ""),
        (".jogRingTick", 0x21, "JogPitchBend", "J", ""),
        (".jogTouch", 0x36, "JogTouch", "T", "JogTouchAny;"),
    ),
}

JOG_LABELS = {"JogScratch": "Jog platter", "JogPitchBend": "Jog ring", "JogTouch": "Platter touch", "Vinyl": "Vinyl mode"}


def jog_binding(source, key, status, midino, deck, names):
    if deck is None or "script-binding" not in names:
        return None
    wire = int(status, 16)
    if source == "Denon-MC7000.midi.xml" and (
        (wire & 0x0f) != deck - 1 or not key.startswith("MC7000.")
    ):
        return None  # The four decks use distinct, unshifted channels.
    if source in ("Hercules_DJControl_Inpulse_500.midi.xml", "Hercules DJControl Starlight.midi.xml") \
            and (wire & 0x0f) != deck:
        return None  # The unshifted left/right ports use channels 1/2 on the wire.
    for suffix, number, function, kind, options in JOG_PROFILES.get(source, ()):
        if source == "Denon-MC7000.midi.xml" and key != f"MC7000{suffix}":
            continue
        if key.endswith(suffix) and int(midino, 16) == number and (
            wire & 0xF0
        ) == (0xB0 if kind == "J" else 0x90):
            return function, JOG_LABELS[function], kind, options
    return None


def convert(path: Path, commit: str, handmade: bool = False) -> dict | None:
    try:
        tree = ET.parse(path)
    except ET.ParseError:
        return None
    root = tree.getroot()
    info = root.find("info")
    name = text(info, "name") if info is not None else ""
    authors = text(info, "author") if info is not None else ""
    if not name or HANDMADE.search(name) and not handmade:
        return None
    template = path.name == MK2_XML or GENERIC.search(name) is not None
    rows: dict[str, Row] = {}
    skipped: dict[str, int] = {}
    inferred_count = [0]
    used: set[int] = set()
    hires_lsb = set()
    controls = root.findall("./controller/controls/control")
    for c in controls:
        opts = c.find("options")
        names = {o.tag.lower() for o in opts} if opts is not None else set()
        if "fourteen-bit-lsb" in names:
            hires_lsb.add((text(c, "group"), text(c, "key")))
    for c in controls:
        group, key, status, midino = text(c, "group"), text(c, "key"), text(c, "status"), text(c, "midino")
        opts = c.find("options")
        names = {o.tag.lower() for o in opts} if opts is not None else set()
        if not status or not midino:
            continue
        deck = deck_of(group)
        jog = jog_binding(path.name, key, status, midino, deck, names)
        if jog is None and ("script-binding" in names or "." in key):
            # A script binding still names its MIDI message and, in Components-style mappings,
            # the deck component it drives ("deck[0].playButton.input"). Unambiguous component
            # names are mapped; everything else stays with the script.
            guess = component_function(group, key)
            if guess is None:
                skipped["script"] = skipped.get("script", 0) + 1
                continue
            key = guess
            inferred_count[0] += 1
        if "invert" in names or "fourteen-bit-lsb" in names:
            continue
        hi = int(status, 16) & 0xF0
        target = None
        options = ""
        if jog is not None:
            target, options = jog[:3], jog[3]
        elif deck and key in DECK:
            target = DECK[key]
        elif (m := re.fullmatch(r"\[EqualizerRack1_\[Channel([1-4])\]_Effect1\]", group)) and key in EQ:
            deck = int(m[1]); target = (*EQ[key], "K")
        elif (m := re.fullmatch(r"\[QuickEffectRack1_\[Channel([1-4])\]\]", group)) and key == "super1":
            target = (f"CFXParameterCH{m[1]}", f"Deck {m[1]} color knob", "K"); deck = 0
        elif (group, key) in GLOBAL:
            target = GLOBAL[(group, key)]; deck = 0
        if target is None:
            skipped["unmapped"] = skipped.get("unmapped", 0) + 1
            continue
        function, label, kind = target
        if function in GLOBAL_FUNCTIONS:
            deck = 0
        if kind in "BP" and hi not in (0x80, 0x90, 0xB0):
            continue
        if kind == "K" and hi != 0xB0:
            continue
        if kind == "R" and (hi != 0xB0 or "selectknob" not in names):
            continue
        existing = rows.get(function)
        if existing and deck in existing.inputs:
            continue
        status_byte = int(status, 16)
        if hi == 0x80:  # Mixxx binds note-off separately; recordbox reads both from the note-on code.
            status_byte = 0x90 | (status_byte & 0x0F)
        message = (status_byte << 8) | (int(midino, 16) & 0x7F)
        if message in used:  # One message drives one function; the first binding wins.
            continue
        used.add(message)
        row = rows.setdefault(function, Row(function, label, kind, options=options))
        row.inputs[deck] = message
        if kind == "K" and "fourteen-bit-msb" in names and (group, key) in hires_lsb:
            row.kind = "H"
    for o in root.findall("./controller/outputs/output"):
        group, key, status, midino = text(o, "group"), text(o, "key"), text(o, "status"), text(o, "midino")
        deck = deck_of(group)
        if not deck or key not in OUTPUTS or not status or not midino:
            continue
        row = rows.get(OUTPUTS[key])
        if row and deck in row.inputs and deck not in row.outputs:
            row.outputs[deck] = code(status, midino)
    decks_with = lambda f: len(rows[f].inputs) if f in rows else 0
    if template:
        if len(rows) < TEMPLATE_MIN_ROWS:
            return None
    elif decks_with("PlayPause") < 2 or decks_with("Cue") < 2 or len(rows) < 8:
        return None
    model = name
    for vendor in sorted(VENDORS, key=len, reverse=True):
        if model.lower().startswith(vendor.lower() + " ") or model.lower().startswith(vendor.lower() + "-"):
            model = model[len(vendor) + 1:].strip()
            break
    model = re.sub(r"\s*\((?:Linux|OS X|Windows|macOS)\)", "", model.replace("_", " ")).strip()
    if path.name == MK2_XML:
        model = MK2_MODEL
    kinds = {"B": "Button", "P": "Pad", "K": "KnobSlider", "H": "KnobSliderHiRes", "R": "Rotary",
             "J": "JogRotate", "T": "JogTouch"}
    lines = [f"@file,1,{model}",
             f"# Converted by recordbox from the Mixxx mapping \"{path.name}\" ({name}).",
             f"# Mixxx mapping authors: {authors or 'see the Mixxx file'}. Mixxx commit {commit}.",
             "# GNU General Public License, version 2 or later: see GPL-2.0.txt and NOTICE.md in this folder.",
             f"# Script bindings mapped by their component name: {inferred_count[0]}. Not converted: {skipped.get('script', 0)} other script bindings (jog wheels, shift layers, LED scripts).",
             ""]
    for row in rows.values():
        cells = [""] * 15
        cells[0], cells[1], cells[2] = row.name, row.label, kinds[row.kind]
        for d, c in row.inputs.items():
            cells[3 + d] = f"{c:04X}"
        for d, c in row.outputs.items():
            cells[8 + d] = f"{c:04X}"
        options = "Fast;" if row.name in FAST or row.name.startswith("PAD") else ""
        options += row.options
        if row.kind == "R":
            options += "Value=0;"
        cells[13] = options
        lines.append(",".join(cells))
    return {"model": model, "name": name, "source": path.name, "authors": authors,
            "csv": "\r\n".join(lines) + "\r\n", "rows": len(rows), "script": skipped.get("script", 0),
            "template": template, "jog": "JogScratch" in rows}


def mk2_template(path: Path) -> tuple[dict, bytes]:
    """Convert only the pinned XML. No scripts or device connections are needed."""
    if path.name != MK2_XML or hashlib.sha256(path.read_bytes()).hexdigest() != MK2_SHA256:
        raise ValueError(f"Expected the original {MK2_XML} from Mixxx {MK2_REVISION}")
    result = convert(path, MK2_REVISION)
    if not result or not result["template"]:
        raise ValueError("Expected the manually selected Inpulse 300 MK2 template")
    return {
        "model": MK2_MODEL, "labels": [], "template": True, "file": f"mixxx/{MK2_MODEL}.csv",
        "origin": "mixxx", "licence": "GPL-2.0-or-later", "source_revision": MK2_REVISION,
        "source": f"Mixxx {MK2_XML} by {result['authors']}",
        "tip": ("Select the MK2 layout for this connection. Test Auto Loop, 4-Beat Loop and "
                "Reloop/Exit on both decks. Use MIDI Learn for jogs and script-only controls."),
    }, result["csv"].encode("utf-8")


def write_notices(mixxx: Path, commit: str, converted: list[dict]) -> None:
    """The GPL text (version 2, from Mixxx's own LICENSE file) and one attribution line per
    converted profile. build_archive.py ships both in every package."""
    licence = (mixxx / "LICENSE").read_text(encoding="utf-8").splitlines()
    start = next(i for i, line in enumerate(licence) if line.strip() == "GNU GENERAL PUBLIC LICENSE")
    terms_end = next(i for i, line in enumerate(licence) if i > start and "END OF TERMS AND CONDITIONS" in line)
    # The GPL's appendix runs until the next licence in the file: a heading underlined with "="
    # or the LGPL.
    end = next((i for i in range(terms_end + 1, len(licence) - 1)
                if re.fullmatch(r"=+", licence[i + 1].strip()) or "GNU LESSER GENERAL PUBLIC LICENSE" in licence[i]),
               len(licence))
    (OUT / "GPL-2.0.txt").write_text("\n".join(licence[start:end]).rstrip() + "\n", encoding="utf-8")
    (OUT / "NOTICE.md").write_text(render_notice(commit, converted), encoding="utf-8")


def render_notice(commit: str, converted: list[dict]) -> str:
    base = f"https://github.com/mixxxdj/mixxx/blob/{commit}"
    lines = ["# Controller profiles converted from Mixxx", "",
             "Copyright (C) 2001-2026 Mixxx Development Team and the mapping authors below.",
             f"See the pinned upstream [LICENSE]({base}/LICENSE) and [COPYING]({base}/COPYING).",
             "Mixxx's LICENSE offers GNU GPL version 2 or (at your option) any later version.",
             "The converted profiles retain that licence. See the accompanying GPL-2.0.txt.",
             "Recordbox distributes the converted profiles as separate CSV files. The MIT notice for",
             "Recordbox application source does not replace the licence of these mappings.",
             "[Distribution notes and open review](https://github.com/fantuz/recordbox/blob/main/docs/LICENSING-AND-CREDITS.md).", "",
             f"Default source revision: `{commit}`. Conversion: [mixxx_import.py](https://github.com/fantuz/recordbox/blob/main/tools/controllers/mixxx_import.py).",
             "Author credits below come from the upstream mapping metadata; collective credit is used when it names no author.", "",
             "| Profile | Mixxx mapping (pinned source) | Authors |", "| --- | --- | --- |"]
    for p in converted:
        source = p["source"].removeprefix("Mixxx ")
        file, _, authors = source.partition(" by ")
        shown = authors.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("|", r"\|")
        revision = p.get("source_revision", commit)
        lines.append(f"| {p['model']} | [{file}](https://github.com/mixxxdj/mixxx/blob/{revision}/res/controllers/{quote(file, safe='')}) | {shown} |")
    return "\n".join(lines) + "\n"


# These converted profiles have additional controls implemented by Recordbox.
# Preserve their setup hints when refreshing the external CSV data.
NUMARK_TIPS = {
    "MIXTRACK": "Use USB and two decks. Try jog touch, Vinyl, pitch and browse. Choose the audio device separately.",
    "MixTrack Pro": "Use USB and two decks. Try jog touch, pitch, browse, Load and the first three hot cues.",
    "MixTrack (Pro) II": "Use two decks and multi FX. The pads control cues, samples and FX slots. Hold Shift with FX or Tap for loops.",
    "Mixtrack Platinum FX": "Choose four decks for all layers. Try Pad Mode and both paddles. The jog display remains unverified.",
    "Mixtrack (Pro) 3": "Choose two decks. Try the four pads per side. Assign multi FX1 and FX2 to decks 1 and 2 for the FX buttons.",
    "Party Mix": "Use the original Party Mix on USB. Pad Mode selects cues, loops, samples or Pad FX. Party Mix II has its own profile.",
    "DJ2GO2 Touch": "Choose two decks. Use Pad Mode for cues, loops or samples. Check the separate headphone output before playback.",
    "N4": "Select the Numark N4 USB input and four decks for all layers. Check the mixer source switches and channel order at low volume.",
    "Mixstream Pro": "Open Control Center, select Source and switch to Computer Mode. Use the pads and FX paddles on two decks. Display transfer is unavailable.",
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("mixxx", type=Path, help="A Mixxx source checkout")
    parser.add_argument("--commit", required=True, help="The Mixxx commit the files come from")
    parser.add_argument("--inpulse-300-mk2", type=Path, help="Regenerate the separately pinned Mixxx #17757 template from this XML")
    args = parser.parse_args()
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8")) if MANIFEST.is_file() else {"profiles": []}
    # Refreshing the base checkout must preserve the independently sourced template.
    extras = [p for p in manifest["profiles"] if p.get("source_revision") == MK2_REVISION]
    if args.inpulse_300_mk2:
        entry, data = mk2_template(args.inpulse_300_mk2)
        extras = [entry]
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.csv"):
        if old.name != f"{MK2_MODEL}.csv":
            old.unlink()
    if args.inpulse_300_mk2:
        (OUT / f"{MK2_MODEL}.csv").write_bytes(data)
    kept = [p for p in manifest["profiles"] if p.get("origin") != "mixxx"]
    taken = {p["model"].lower() for p in kept + extras}
    converted = []
    for path in sorted((args.mixxx / "res/controllers").glob("*.midi.xml")):
        if path.name == MK2_XML:
            continue
        result = convert(path, args.commit)
        if not result or result["model"].lower() in taken:
            continue
        taken.add(result["model"].lower())
        file = re.sub(r"[^A-Za-z0-9 ._-]", "_", result["model"]) + ".csv"
        (OUT / file).write_bytes(result["csv"].encode("utf-8"))
        entry = {"model": result["model"], "labels": port_labels(result["name"], result["model"]),
                 "file": f"mixxx/{file}", "origin": "mixxx", "licence": "GPL-2.0-or-later",
                 "source": f"Mixxx {result['source']} by {result['authors'] or 'the Mixxx contributors'}",
                 "tip": f"Connect the {result['name']} by USB. Converted from Mixxx: buttons, faders and lamps are mapped; "
                        + ("jog and platter touch are mapped; not all Shift/mode layers are included."
                           if result["jog"] else "jog wheels and controls Mixxx drives by script need MIDI Learn.")}
        if result["model"] == "DJControl Inpulse 300":
            entry["tip"] = INPULSE_TIP
        if result["model"] in NUMARK_TIPS:
            entry["tip"] = NUMARK_TIPS[result["model"]]
        if result["model"].startswith("DDJ-"):
            brand = "Pioneer DJ " + result["model"]
            if brand not in entry["labels"]:
                entry["labels"].append(brand)
        if result["template"]:
            entry.update(labels=[], template=True,
                         tip=f"Template from Mixxx's {result['name']} mapping. It is never chosen automatically: "
                             "select the controller in the MIDI window and choose Template. Controls Mixxx drives "
                             "by script need MIDI Learn.")
        converted.append(entry)
        print(f"{result['model']}: {result['rows']} functions, {result['script']} script bindings not converted")
    converted.extend(extras)
    write_notices(args.mixxx, args.commit, converted)
    manifest["profiles"] = kept + converted
    MANIFEST.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{len(converted)} Mixxx mappings converted")
    return 0


if __name__ == "__main__":
    sys.exit(main())
