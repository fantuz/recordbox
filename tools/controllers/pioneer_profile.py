"""Author a recordbox MIDI profile from an AlphaTheta/Pioneer DJ "List of MIDI messages" PDF.

AlphaTheta publishes a MIDI message list for its controllers so other DJ software can map them.
Models share a few numbering schemes. On DDJ controllers and the DJM-S battle mixers PLAY/PAUSE
is note 0x0B on each deck's channel, the jog platter is CC 0x22/0x23, the channel fader is CC
0x13, the FX units use channels 5 and 6, the browser channel 7 and the performance pads channels
8 to 15. On XDJ all-in-one units PLAY/PAUSE is note 0x00, the mixer and effects use channel 5 and
the pads channels 6 to 9. This tool starts from those schemes and keeps a row only when the
model's own list confirms it: the same MIDI channels, NOTE/CC type and number, the SHIFT state,
and the control's name printed beside the row. Where the list prints the decimal and the hex
value of a number both must agree. Pad rows also need the pad mode printed beside them and all
pads of the bank at the scheme's numbers. Rows the list doesn't confirm are left out rather than
guessed, and so are controls whose function the list doesn't name, such as most SHIFT layers.

    python -I tools/controllers/pioneer_profile.py LIST.pdf MODEL [--check PROFILE.csv] [--write OUT.csv]

``--check`` compares the result with an existing profile and reports every disagreement.
"""
import argparse
import re
import subprocess
import sys
from pathlib import Path

# A list of channels such as "1/2/3/4", "8/9/10/11" or "8/9/A/B".
CH = r"(?:\d{1,2}|[A-F])(?:\s?/\s?(?:\d{1,2}|[A-F]))*"
# DDJ layout: channel, NOTE/CC, then the decimal number (or a dash when the 14-bit number is
# printed on the MSB/LSB lines around the row).
KIND = re.compile(rf"(?<![\w/])(?P<ch>{CH})\s+(?P<kind>NOTE|Note|CC)\b\s+(?P<dec>\d{{1,3}}|[-－])(?=\s|$)")
# XDJ layout: channel, NOTE/CC, status, then the decimal and hex numbers.
KIND_XDJ = re.compile(rf"(?<![\w/])(?P<ch>{CH})\s+(?P<kind>NOTE|Note|CC)\s+(?P<st>[89AB][0-9A-Fn])\s+"
                      r"(?P<dec>\d{1,3})\s+(?P<hex>[0-9A-F]{1,2})(?=\s|$)")
# XDJ layout, 14-bit rows: "CC Bn 0 0 MSB" with the channel list alone on the line between the MSB
# and LSB lines.
KIND_XDJ_MSB = re.compile(r"(?<![\w/])(?P<kind>CC)\s+(?P<st>B[0-9A-Fn])\s+(?P<dec>\d{1,3})\s+(?P<hex>[0-9A-F]{1,2})\s+MSB\b")
LONE_CH = re.compile(rf"(?<![\w/])(?P<ch>{CH})\s{{3,}}(?!NOTE|Note|CC)")
# What follows the decimal number in the DDJ layout: English scale, status, hex number.
HEX_AFTER = re.compile(r"^\s+(?:[A-G]#?-?\d{1,2}|[-－])\s+(?:[89AB][0-9A-Fnmp]|0x[89AB][0-9A-F])\s+(?:0x)?([0-9A-F]{2})\b")
MSB = re.compile(r"(?:0x)?([0-9A-F]{2})\s+MSB")
PAIR = re.compile(r"^\s*(\d{1,3})\s{3,}(?:0x)?([0-9A-F]{2})\s*(?:MSB)?\s*$")
STATUS = re.compile(r"0x[9B][0-9A-F]")
MSB_COLUMN = 110  # numbers right of this are in the details column

# Pad mode labels printed beside pad rows ("in HOT CUE mode"), in the order they must be tried.
# Modes without a recordbox function (ROLL, CUE LOOP, SAVED LOOP ...) are listed so that their
# rows are recognised and left out instead of being taken for a neighbouring mode.
MODES = [
    (r"VELOCITY\s+SAMPLER", "VelocitySampler"), (r"SLICER\s+LOOP", "SlicerLoop"), (r"SLICER", "Slicer"),
    (r"SAMPLER", "Sampler"), (r"HOT\s?CUE", "HotCue"), (r"PAD\s?FX\s?1", "PadFx1"), (r"PAD\s?FX\s?2", "PadFx2"),
    (r"BEAT\s+JUMP", "BeatJump"), (r"(?:CALL\s+SEQUENCE|SEQUENCE\s+CALL)", "SequenceCall"),
    (r"KEYBOARD", "Keyboard"), (r"KEY\s+SHIFT", "KeyShift"),
    (r"BEAT\s+LOOP", None), (r"SLIP\s+LOOP", None), (r"ROLL", None), (r"CUE\s+LOOP", None),
    (r"SAVED\s+LOOP", None), (r"EXTENSION\s?\d", None), (r"FADE\s+MIX", None), (r"PAD\s+SCRATCH", None),
    (r"GROOVE", None), (r"TRANS", None), (r"PAD\s?FX", None), (r"KEY\s+CUE", None), (r"USER", None),
    (r"PAD\s+MODE\s+[1-8]", None),
]
MODE_LABEL = re.compile(r"(?i)(?:^|\s)in\s+(" + "|".join(p for p, _ in MODES) + r")\b")
# DDJ-XP2: banks printed by number ("PAD MODE 3").
PADMODE_LABEL = re.compile(r"(?:^|\s)(PAD\s+MODE\s+[1-8])\b")
MODE_LABEL_XDJ = re.compile(r"(?:^|\s)(" + "|".join(p for p, _ in MODES) + r")(?=\s|$)")


def mode_function(label):
    for pattern, function in MODES:
        if re.fullmatch(pattern, label.upper()):
            return function
    return None


# Rows: name, label, kind, NOTE/CC, data 1 candidates, shift, name pattern (case-insensitive,
# searched in the six lines around the row unless "near" is set: then the two lines), output,
# options, flags. Flags: "long" = long press, "near" = tight name window.
DDJ_DECK = [
    ("PlayPause", "Play / pause", "Button", "NOTE", [11], False, r"PLAY", True, "Fast;", "cs"),
    ("Cue", "Deck cue", "Button", "NOTE", [12], False, r"\bCUE\b", True, "Fast;", "cs"),
    ("Sync", "Beat sync", "Button", "NOTE", [88, 93], False, r"SYNC", True, "", "cs"),
    ("Shift", "Shift", "Button", "NOTE", [63], False, r"SHIFT", False, "", "cs"),
    ("JogTouch", "Touch platter", "JogTouch", "NOTE", [54], False, r"JOG|Platter|PLATTER", False, "", "cs"),
    ("JogScratch", "Vinyl platter", "JogRotate", "CC", [34], False, r"JOG|Platter|Vinyl", False, "", "cs"),
    ("JogPitchBend", "CDJ platter", "JogRotate", "CC", [35], False, r"JOG|Platter|Vinyl", False, "", "cs"),
    ("WheelPitchBend", "Jog edge", "JogRotate", "CC", [33], False, r"JOG|[Ww]heel|WHEEL", False, "", "cs"),
    ("JogSearch", "Shift + platter", "JogRotate", "CC", [41, 31], True, r"JOG|Platter|PLATTER", False, "", "cs"),
    ("TempoSlider", "Tempo", "KnobSliderHiRes", "CC", [0], False, r"(?i)tempo", False, "Fast;", ""),
    ("Gain", "Trim", "KnobSliderHiRes", "CC", [4], False, r"TRIM|Trim", False, "", "cs"),
    ("EQHigh", "High", "KnobSliderHiRes", "CC", [7], False, r"(?i)\bhi(gh)?\b", False, "Fast;", ""),
    ("EQMid", "Mid", "KnobSliderHiRes", "CC", [11], False, r"(?i)\bmid\b", False, "Fast;", ""),
    ("EQLow", "Low", "KnobSliderHiRes", "CC", [15], False, r"(?i)\blow\b", False, "Fast;", ""),
    ("ChannelFader", "Channel fader", "KnobSliderHiRes", "CC", [19], False, r"FADER|[Ff]ader", False, "Fast;", "cs"),
    ("HeadphoneCue", "Channel cue", "Button", "NOTE", [84], False, r"CUE|PHONE", True, "", "cs"),
    ("LoopIn", "Loop in", "Button", "NOTE", [16], False, r"LOOP\s*IN\b|(?<![-/\w])IN\b", True, "", "cs"),
    ("LoopOut", "Loop out", "Button", "NOTE", [17], False, r"LOOP\s*OUT\b|(?<![-/\w])OUT\b", True, "", "cs"),
    ("4BeatLoopLongPress", "Hold loop in for four beats", "Button", "NOTE", [69], False, r"LOOP\s+IN|\bIN\b", True, "", "near long cs"),
    ("ReloopExit", "Reloop / exit", "Button", "NOTE", [77], False, r"RELOOP|EXIT", True, "", "cs"),
    ("AutoLoop", "Auto beat loop", "Button", "NOTE", [20], False, r"AUTO\s*(BEAT\s*)?LOOP|AUTO\s+BEAT", True, "", "near"),
    ("LoopHalf", "Halve loop", "Button", "NOTE", [18], False, r"LOOP\s*(1/2\s*X|HALF)", True, "", "near"),
    ("LoopDouble", "Double loop", "Button", "NOTE", [19], False, r"LOOP\s*(2\s*X|DOUBLE)", True, "", "near"),
    ("MasterTempo", "Master tempo", "Button", "NOTE", [26, 28], False, r"MASTER\s+TEMPO|KEY\s?LOCK", True, "", "near"),
    ("Slip", "Slip", "Button", "NOTE", [64], False, r"\bSLIP\b(?!\s*(REV|LOOP))", True, "", "near"),
    ("SlipReverse", "Slip reverse", "Button", "NOTE", [21], False, r"SLIP\s+REVERSE", True, "", "near"),
    ("Quantize", "Quantize", "Button", "NOTE", [53], False, r"QUANTIZE", True, "", "near"),
    ("KeySync", "Key sync", "Button", "NOTE", [101], False, r"KEY\s+SYNC", True, "", "near"),
    ("HotCue", "Hot cue mode", "Button", "NOTE", [27], False, r"HOT\s?CUE", True, "", "near"),
    ("PadFx1", "Pad FX 1 mode", "Button", "NOTE", [30], False, r"PAD\s?FX\s?1", True, "", "near"),
    ("Slicer", "Slicer mode", "Button", "NOTE", [32], False, r"SLICER(?!\s+LOOP)", True, "", "near"),
    ("Sampler", "Sampler mode", "Button", "NOTE", [34], False, r"(?<!VELOCITY )SAMPLER(?!\s+(VOL|SYNC|CUE))", True, "", "near"),
]
DDJ_GLOBAL = [
    ("CFXParameterCH1", "Channel 1 filter", "KnobSliderHiRes", "CC", [23], False, r"FILTER|COLOR|CFX|Filter|Color", False, "", "cs"),
    ("CFXParameterCH2", "Channel 2 filter", "KnobSliderHiRes", "CC", [24], False, r"FILTER|COLOR|CFX|Filter|Color", False, "", "cs"),
    ("CFXParameterCH3", "Channel 3 filter", "KnobSliderHiRes", "CC", [25], False, r"FILTER|COLOR|CFX|Filter|Color", False, "", "cs"),
    ("CFXParameterCH4", "Channel 4 filter", "KnobSliderHiRes", "CC", [26], False, r"FILTER|COLOR|CFX|Filter|Color", False, "", "cs"),
    ("CrossFader", "Crossfader", "KnobSliderHiRes", "CC", [31], False, r"CROSS|Cross", False, "Fast;", "cs"),
    ("MasterLevel", "Master level", "KnobSliderHiRes", "CC", [8], False, r"MASTER|MAIN|Master", False, "", "cs"),
    ("MasterCue", "Master cue", "Button", "NOTE", [99], False, r"CUE", True, "", "cs"),
    ("HeadphonesMix", "Headphones mix", "KnobSliderHiRes", "CC", [12], False, r"MIX|[Mm]ix", False, "", "cs"),
    ("HeadphonesVolume", "Headphones level", "KnobSliderHiRes", "CC", [13], False, r"LEVEL|VOL|[Ll]evel", False, "", "cs"),
    ("Browse", "Turn browser", "Rotary", "CC", [64], False, r"BROWSE|Rotary|ROTARY|SELECT", False, "", "cs"),
    ("Forward", "Press browser", "Button", "NOTE", [65], False, r"BROWSE|Rotary|ROTARY|SELECT", False, "", "cs"),
    ("Back", "Back", "Button", "NOTE", [101], False, r"BACK", False, "", "cs"),
    ("SamplerVolume", "Sampler volume", "KnobSliderHiRes", "CC", [3], False, r"SAMPLER", False, "", ""),
    ("SamplerCue", "Sampler cue", "Button", "NOTE", [105], False, r"SAMPLER|\bCUE\b", True, "", "near"),
    ("AddToTagList", "Tag track", "Button", "NOTE", [103], False, r"TAG\s+TRACK|TAG\s+LIST", False, "", "near"),
]
# FX unit 1 on channel 5, unit 2 on channel 6 ("FX1-1", "FX2-3 ON", "FX1 BEAT DOWN" ...).
DDJ_FX = [
    ("FX{u}-1", "FX {u} knob 1", "KnobSliderHiRes", "CC", [2], False, r"FX{u}-1(?!\s*ON)", False, "", ""),
    ("FX{u}-2", "FX {u} knob 2", "KnobSliderHiRes", "CC", [4], False, r"FX{u}-2(?!\s*ON)", False, "", ""),
    ("FX{u}-3", "FX {u} knob 3", "KnobSliderHiRes", "CC", [6], False, r"FX{u}-3(?!\s*ON)", False, "", ""),
    ("FX{u}-1On", "FX {u} button 1", "Button", "NOTE", [71], False, r"FX{u}-1\s*ON", True, "", "near"),
    ("FX{u}-2On", "FX {u} button 2", "Button", "NOTE", [72], False, r"FX{u}-2\s*ON", True, "", "near"),
    ("FX{u}-3On", "FX {u} button 3", "Button", "NOTE", [73], False, r"FX{u}-3\s*ON", True, "", "near"),
    ("FX{u}BeatDown", "FX {u} beat down", "Button", "NOTE", [74], False, r"FX\s?{u}\s+BEAT|BEAT\s*(DOWN|LEFT)", True, "", "near"),
    ("FX{u}BeatUp", "FX {u} beat up", "Button", "NOTE", [75], False, r"FX\s?{u}\s+BEAT|BEAT\s*(UP|RIGHT)", True, "", "near"),
    ("FX{u}TapBeat", "FX {u} tap", "Button", "NOTE", [76], False, r"FX\s?{u}\s+TAP|\bTAP\b", True, "", "near"),
]
LOAD = [70, 71, 72, 73]
GLOBAL_CHANNEL = 7

# XDJ all-in-one units: decks on channels 1-4 (CDJ numbering), browser and shared buttons on
# channel 1, mixer and effects on channel 5, pads on channels 6-9.
XDJ_DECK = [
    ("PlayPause", "Play / pause", "Button", "NOTE", [0], False, r"PLAY", True, "Fast;", "near"),
    ("Cue", "Deck cue", "Button", "NOTE", [1], False, r"(?<!/)\bCUE\b(?!/)", True, "Fast;", "near"),
    ("SearchFwd", "Search forward", "Button", "NOTE", [2], False, r"(?<!TRACK )SEARCH\s+FWD", False, "", "near"),
    ("SearchRev", "Search back", "Button", "NOTE", [3], False, r"(?<!TRACK )SEARCH\s+REV", False, "", "near"),
    ("TrackNext", "Next track", "Button", "NOTE", [4], False, r"TRACK\s+SEARCH\s+FWD", False, "", "near"),
    ("TrackPrev", "Previous track", "Button", "NOTE", [5], False, r"TRACK\s+SEARCH\s+REV", False, "", "near"),
    ("LoopIn", "Loop in", "Button", "NOTE", [6], False, r"LOOP\s+IN", True, "", "near"),
    ("4BeatLoopLongPress", "Hold loop in for four beats", "Button", "NOTE", [69], False, r"LOOP\s+IN", True, "", "near long"),
    ("LoopOut", "Loop out", "Button", "NOTE", [7], False, r"LOOP\s+OUT", True, "", "near"),
    ("ReloopExit", "Reloop / exit", "Button", "NOTE", [8], False, r"RELOOP", True, "", "near"),
    ("Memory", "Store memory cue", "Button", "NOTE", [10], False, r"MEMORY", False, "", "near"),
    ("CallNext", "Next cue or loop", "Button", "NOTE", [11], False, r"CALL\s+NEXT", False, "", "near"),
    ("CallPrev", "Previous cue or loop", "Button", "NOTE", [12], False, r"CALL\s+PREV", False, "", "near"),
    ("Delete", "Delete memory cue", "Button", "NOTE", [13], False, r"DELETE", False, "", "near"),
    ("TempoRange", "Tempo range", "Button", "NOTE", [16], False, r"TEMPO\s+RANGE", False, "", "near"),
    ("MasterTempo", "Master tempo", "Button", "NOTE", [17], False, r"MASTER\s+TEMPO", True, "", "near"),
    ("Vinyl", "Jog mode", "Button", "NOTE", [18], False, r"JOG\s+MODE|VINYL\s+MODE", True, "", "near"),
    ("TempoReset", "Tempo reset", "Button", "NOTE", [19], False, r"TEMPO\s+RESET", False, "", "near"),
    ("Master", "Sync master", "Button", "NOTE", [30], False, r"\bMASTER\b(?!\s+(TEMPO|LEVEL))", True, "", "near"),
    ("Sync", "Beat sync", "Button", "NOTE", [31], False, r"SYNC", True, "", "near"),
    ("JogTouch", "Touch platter", "JogTouch", "NOTE", [32], False, r"touch|Jog|Platter", False, "", ""),
    ("Reverse", "Reverse", "Button", "NOTE", [33], False, r"REVERSE", True, "", "near"),
    ("Slip", "Slip", "Button", "NOTE", [44], False, r"\bSLIP\b(?!\s+(LOOP|REV))", True, "", "near"),
    ("Shift", "Shift", "Button", "NOTE", [63], False, r"SHIFT", False, "", "near"),
    ("Load", "Load selected track", "Button", "NOTE", [81], False, r"LOAD", False, "", "near"),
    ("HotCue", "Hot cue mode", "Button", "NOTE", [34], False, r"HOT\s?CUE", True, "", "near"),
    ("BeatJump", "Beat jump mode", "Button", "NOTE", [37], False, r"BEAT\s+JUMP", True, "", "near"),
    ("DeckState", "Deck selection", "Button", "CC", [102], False, r"DECK\s?1\s?/\s?[23]", False, "", "near"),
    ("JogScratch", "Platter", "JogRotate", "CC", [34], False, r"Jog|Platter", False, "", ""),
    ("WheelPitchBend", "Jog edge", "JogRotate", "CC", [33], False, r"Wheel", False, "", ""),
    ("TempoSlider", "Tempo fader", "KnobSliderHiRes", "CC", [0], False, r"TEMPO", False, "Fast;", ""),
]
XDJ_BROWSER = [
    ("Browse", "Turn browser", "Rotary", "CC", [79], False, r"ROTARY|BROWSE", False, "Value=0;", ""),
    ("Forward", "Press browser", "Button", "NOTE", [51], False, r"ROTARY|BROWSE", False, "", ""),
    ("Back", "Browser back", "Button", "NOTE", [50], False, r"BACK", False, "", "near"),
    ("AddToTagList", "Tag track", "Button", "NOTE", [48], False, r"TAG\s+TRACK", False, "", "near"),
    ("TrackFilter", "Track filter", "Button", "NOTE", [49], False, r"TRACK\s+FILTER", False, "", "near"),
    ("Quantize4", "Quantize", "Button", "NOTE", [9], False, r"QUANTIZE", True, "", "near"),
    ("TimeMode4", "Time mode", "Button", "NOTE", [14], False, r"TIME\s+MODE", False, "", "near"),
    ("AutoCue4", "Hold time mode for Auto Cue", "Button", "NOTE", [15], False, r"TIME\s+MODE", False, "", "near long"),
]
# Mixer rows on channel 5. Per-deck controls are printed once per deck ("Deck 1" ... "Deck 4").
XDJ_MIXER_DECK = [
    ("Gain", "Trim", "KnobSlider", r"TRIM", ""),
    ("EQHigh", "High EQ", "KnobSlider", r"(?<!MIC )EQ\s+HI", "Fast;"),
    ("EQMid", "Mid EQ", "KnobSlider", r"(?<!MIC )EQ\s+MID", "Fast;"),
    ("EQLow", "Low EQ", "KnobSlider", r"(?<!MIC )EQ\s+LOW", "Fast;"),
    ("ChannelFader", "Channel fader", "KnobSlider", r"CH\s+FADER", "Fast;"),
    ("HeadphoneCue", "Channel cue", "Button", r"CH\s+CUE", ""),
    ("CFXParameterCH{d}", "Color FX", "KnobSlider", r"COLOR", ""),
]
# CH SELECT is a rotary switch whose positions send ON while selected and OFF when left: the
# FX1Assign functions follow such a switch (FX1SelectTarget suits buttons).
XDJ_MIXER = [
    ("CrossFader", "Crossfader", "KnobSlider", "CC", [11], False, r"CROSS\s?FADER(?!\s+ASSIGN)", False, "Fast;", "near"),
    ("MasterLevel", "Master level", "KnobSlider", "CC", [24], False, r"MASTER\s+LEVEL", False, "", "near"),
    ("HeadphonesVolume", "Headphones level", "KnobSlider", "CC", [26], False, r"HEADPHONES?\s+LEVEL", False, "", "near"),
    ("HeadphonesMix", "Headphones mix", "KnobSlider", "CC", [27], False, r"HEADPHONES?\s+MIX", False, "", "near"),
    ("FX1BeatDown", "Beat FX beat left", "Button", "CC", [76], False, r"BEAT\s+LEFT", False, "", "near"),
    ("FX1BeatUp", "Beat FX beat right", "Button", "CC", [77], False, r"BEAT\s+RIGHT", False, "", "near"),
    ("FX1TapBeat", "Beat FX tap", "Button", "CC", [78], False, r"\bTAP\b", True, "", "near"),
    ("FX1-1", "Beat FX level / depth", "KnobSlider", "CC", [91], False, r"LEVEL\s*/?\s*DEPTH", False, "", "near"),
    ("FX1-1On", "Beat FX on", "Button", "CC", [64], False, r"BEAT\s+EFFECT\s+ON|FX\s+ON", True, "", "near"),
    ("FX1Assign.CH1", "Beat FX channel 1", "Button", "CC", [34], False, r"CH\s+SELECT\s+CH\s?1", False, "", "near"),
    ("FX1Assign.CH2", "Beat FX channel 2", "Button", "CC", [35], False, r"CH\s+SELECT\s+CH\s?2", False, "", "near"),
    ("FX1Assign.MASTER", "Beat FX master", "Button", "CC", [41], False, r"CH\s+SELECT\s+MASTER", False, "", "near"),
]
XDJ_PAD_CHANNELS = [6, 7, 8, 9]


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
    # Some lists print the MSB line two or three lines below the row (DDJ-RX crossfader): accept
    # it only when the same number is also printed in decimal on its own in those lines.
    window = lines[max(0, i - 1):i + 4]
    for line in window:
        m = MSB.search(line)
        if m and any(re.search(rf"(?<![\w.]){int(m[1], 16)}(?![\w.])", x[:MSB_COLUMN]) for x in window
                     if not MSB.search(x) or x is line):
            return int(m[1], 16)
    return None


def channels_of(text):
    """MIDI channels of a "1/2/3/4" or "8/9/A/B" list; None when it isn't a channel list."""
    tokens = re.split(r"\s?/\s?", text)
    letters = [t for t in tokens if not t.isdigit()]
    if letters and (len(tokens) < 2 or len(letters) == len(tokens)):
        return None
    channels = tuple(int(t) if t.isdigit() else int(t, 16) for t in tokens)
    return channels if all(1 <= c <= 16 for c in channels) else None


def parse(text):
    """Every NOTE/CC row of the list: channels, kind, data 1, SHIFT, long press, name text around
    it, LED output and the deck it is printed for (XDJ mixer rows)."""
    lines = text.splitlines()
    rows = []
    for i, line in enumerate(lines):
        matches = [(m, False) for m in KIND.finditer(line)] + [(m, True) for m in KIND_XDJ.finditer(line)]
        lone = {}
        if not matches:
            for m in KIND_XDJ_MSB.finditer(line):
                for j in (i + 1, i - 1):
                    c = LONE_CH.search(lines[j]) if 0 <= j < len(lines) else None
                    if c and m.start() - 25 < c.start() < m.start():
                        matches.append((m, True))
                        lone[m.start()] = c["ch"]
                        break
        for m, xdj in matches:
            channels = channels_of(lone.get(m.start()) or m["ch"])
            if channels is None:
                continue
            dec = m["dec"]
            if dec.isdigit():
                d1 = int(dec)
                if xdj and int(m["hex"], 16) != d1:
                    continue
                if not xdj:
                    h = HEX_AFTER.match(line[m.end():])
                    if h and int(h[1], 16) != d1:
                        continue
            else:
                d1 = split_number(lines, i)
                if d1 is None:
                    continue
            if d1 > 127:
                continue
            before = line[:m.start()]
            context = "  ".join(lines[max(0, i - 6):i + 7])
            shift = "+SHIFT" in before or re.search(r"\bYes\b", before) is not None
            # "long press" beside the row, or "long" alone in the trigger column just above it
            # with "press" below (DDJ-SZ).
            above = lines[i - 1][:m.start()] if i else ""
            long = re.search(r"\bLong\b|long\s+press", before) is not None or (
                re.fullmatch(r"\s*long\s*", above) is not None and not KIND.search(lines[i - 1]))
            out = "Same as MIDI-IN" in line or "same as MIDI IN" in line or len(STATUS.findall(line)) >= 2
            deck = re.search(r"\bDeck\s*([1-4])\b", before)
            rows.append({"line": i, "col": m.start(), "channels": channels, "kind": m["kind"].upper(),
                         "d1": d1, "shift": shift, "long": long, "context": context,
                         "near": "  ".join(lines[max(0, i - 2):i + 4]), "out": out,
                         "deck": int(deck[1]) if deck else None, "xdj": xdj})
    label_modes(rows, lines)
    return rows


def label_modes(rows, lines):
    """The pad mode printed beside each row ("in SLICER mode", or "SLICER" over "mode" in the XDJ
    layout). Only text to the left of the row's channel column counts: the details column repeats
    mode names in prose. A plain row takes the nearest label on its line or below, a SHIFT row the
    nearest on its line or above, because the lists print a mode's plain row, then its label, then
    its SHIFT row, or the label beside the plain row."""
    labels = []
    for j, line in enumerate(lines):
        found = [(m.start(1), m[1]) for m in MODE_LABEL.finditer(line)]
        found += [(m.start(1), m[1]) for m in PADMODE_LABEL.finditer(line)]
        if not found and j + 1 < len(lines):
            # XDJ layout: the mode name, with "mode" printed under it on the next line.
            below = [m.start() for k in (j + 1, j + 2) if k < len(lines)
                     for m in re.finditer(r"\bmode\b", lines[k])]
            for m in MODE_LABEL_XDJ.finditer(line):
                if any(abs(b - m.start(1)) <= 12 for b in below):
                    found.append((m.start(1), m[1]))
        labels += [(j, col, label) for col, label in found]
    for r in rows:
        best = None
        for j, col, label in labels:
            d = j - r["line"]
            if col >= r["col"] or abs(d) > 2:
                continue
            if (r["shift"] and d > 0) or (not r["shift"] and d < 0 and best is not None):
                continue
            key = (abs(d), d < 0)
            if best is None or key < best[0]:
                best = (key, label)
        r["mode"] = mode_function(best[1]) if best else None
        r["mode_label"] = best[1] if best else None


def find(rows, kind, d1s, shift, pattern, channels, near=False, long=False):
    """The first candidate number the list confirms on every one of these channels, with the
    control's name printed nearby. A list may give one row per channel or one row for all."""
    for d1 in d1s:
        hits = [r for r in rows if (r["kind"], r["d1"], r["shift"]) == (kind, d1, shift)
                and r.get("long", False) == long
                and re.search(pattern, r["near"] if near else r["context"])]
        covered = {c for r in hits for c in r["channels"]}
        if hits and set(channels) <= covered:
            return {**hits[0], "out": all(r["out"] for r in hits if set(r["channels"]) & set(channels))}
    return None


def ci(pattern, flags=""):
    """Names match case-insensitively unless the row keeps the original case-sensitive pattern."""
    return pattern if "cs" in flags.split() or pattern.startswith("(?") else "(?i)" + pattern


def deck_channels(rows):
    return sorted({c for x in rows if (x["kind"], x["d1"], x["shift"]) == ("NOTE", 11, False)
                   and re.search("PLAY", x["context"]) for c in x["channels"] if c <= 4})


def mixer_channels(rows):
    """Deck channels of a DDJ-style mixer without transport (DJM-S): the channel fader rows."""
    return sorted({c for x in rows if (x["kind"], x["d1"], x["shift"]) == ("CC", 19, False)
                   and re.search("(?i)fader", x["context"]) for c in x["channels"] if c <= 4})


def pad_controller_channels(rows):
    """Deck channels of a pad controller without transport or mixer (DDJ-SP1, DDJ-XP1/XP2): the
    channel list its deck buttons are printed for, when its pad banks confirm as many decks."""
    common = {}
    for r in rows:
        if len(r["channels"]) >= 2 and max(r["channels"]) <= 4:
            common[r["channels"]] = common.get(r["channels"], 0) + 1
    if not common:
        return []
    channels, n = max(common.items(), key=lambda kv: kv[1])
    decks = sorted(channels)
    return decks if n >= 10 and pad_channels(rows, decks)[0] else []


def xdj_channels(rows, layout=True):
    """Deck channels of a list with CDJ numbering (PLAY/PAUSE = note 0). ``layout`` requires the
    XDJ column order, so that a DDJ list is never taken for one."""
    return sorted({c for x in rows if (x["kind"], x["d1"], x["shift"]) == ("NOTE", 0, False)
                   and (x["xdj"] or not layout) and re.search("PLAY", x["near"]) for c in x["channels"] if c <= 4})


def pad_channels(rows, decks):
    """MIDI channels per deck for the hot cue pads, and for the pads with SHIFT where the list
    gives them their own channels, from rows for pads 1-8 in HOT CUE mode."""
    def complete(shift):
        notes = {}
        for r in rows:
            first = re.search(r"HOT\s?CUE", r["near"]) or re.fullmatch(r"PAD\s+MODE\s+1", r.get("mode_label") or "")
            if r["kind"] != "NOTE" or r["shift"] != shift or r["d1"] > 7 or not first:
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


def pad_banks(rows, pads, shifted, count=8, numbered=False):
    """(mode, SHIFT, base number) of every complete pad bank: a pad mode printed beside rows for
    pads 1..count at base..base+count-1 (base a multiple of count) on every pad channel.
    ``numbered`` names a bank by its position, PadMode1 to PadMode8, as rekordbox names the
    banks of controllers whose pad modes the Pad Editor assigns; any printed mode label counts."""
    banks = {}
    for r in rows:
        key = r["mode_label"] if numbered else r["mode"]
        if r["kind"] != "NOTE" or not key:
            continue
        chans = set(r["channels"])
        if shifted and chans <= set(shifted):
            layer, need = True, shifted
        elif chans & set(pads):
            layer, need = r["shift"], pads
        else:
            continue
        base = r["d1"] - r["d1"] % count
        mode = f"PadMode{base // count + 1}" if numbered else key
        if numbered and (base // count > 7 or (r["shift"] and not shifted)):
            continue
        banks.setdefault((mode, layer, base), {}).setdefault(r["d1"] - base, set()).update(chans & set(need))
    done = []
    for (mode, layer, base), pads_seen in sorted(banks.items(), key=lambda kv: (kv[0][2], kv[0][1])):
        need = set(shifted if layer and shifted else pads)
        if set(pads_seen) == set(range(count)) and all(need <= v for v in pads_seen.values()):
            done.append((mode, layer, base))
    # A mode belongs to one bank per SHIFT layer; drop ambiguous ones.
    seen = {}
    for mode, layer, base in done:
        seen.setdefault((mode, layer), []).append(base)
    return [(m, l, b) for m, l, b in done if len(seen[(m, l)]) == 1]


def velocity_banks(rows, pads):
    """Base numbers of the CC banks printed in VELOCITY SAMPLER mode (pad pressure)."""
    seen = {}
    for r in rows:
        if r["kind"] == "CC" and r["mode"] == "VelocitySampler" and not r["shift"] and set(pads) <= set(r["channels"]):
            seen.setdefault(r["d1"] - r["d1"] % 8, set()).add(r["d1"] % 8)
    return [b for b, v in seen.items() if v == set(range(8))]


MODE_NAMES = {"HotCue": "Hot cue", "PadFx1": "Pad FX 1", "PadFx2": "Pad FX 2", "Slicer": "Slicer",
              "SlicerLoop": "Slicer loop", "Sampler": "Sampler", "VelocitySampler": "Velocity sampler",
              "BeatJump": "Beat jump", "SequenceCall": "Sequence call", "Keyboard": "Keyboard",
              "KeyShift": "Key shift"}


# The SHIFT pad functions recordbox routes (midi.rs registry). The list confirms SHIFT rows for
# other modes too (Pad FX, Beat Jump ...); those are left for MIDI Learn until they are routed.
SHIFT_PADS = {"HotCue": range(8), "Sampler": range(8), "VelocitySampler": range(8),
              "SequenceCall": range(8), "Slicer": (4, 5), "SlicerLoop": (4, 5)}


def shift_pad_routed(mode, n):
    return n in SHIFT_PADS.get(mode, ())


def pad_label(mode, layer, n):
    if mode.startswith("PadMode"):
        return f"{'Shift + ' if layer else ''}Pad {n + 1} in pad mode {mode[7:]}"
    if mode == "HotCue":
        return f"{'Clear' if layer else 'Hot cue'} {'ABCDEFGH'[n]}"
    return f"{'Shift + ' if layer else ''}{MODE_NAMES[mode]} pad {n + 1}"


def load_rows(rows, numbers):
    """The per-deck LOAD buttons on the browser channel: one plain row for each number, printed
    together (within 30 lines) with LOAD written among them."""
    def at(d1):
        return [r for r in rows if r["kind"] == "NOTE" and r["d1"] == d1 and not r["shift"]
                and r["channels"] == (GLOBAL_CHANNEL,)]
    for first in at(numbers[0]):
        group = [first]
        for d1 in numbers[1:]:
            near = [r for r in at(d1) if 0 < r["line"] - first["line"] <= 30]
            if not near:
                break
            group.append(near[0])
        if len(group) == len(numbers) and re.search(r"LOAD", "\n".join(r["context"] for r in group)):
            return group
    return None


def cell(code):
    return f"{code:04X}"


class Profile:
    def __init__(self):
        self.out, self.missing, self.names = [], [], set()

    def line(self, name, label, kind, codes, led, opts, global_code=None, outputs=None):
        c = [""] * 15
        c[0], c[1], c[2] = name, label, kind
        if global_code is not None:
            c[3] = cell(global_code)
            if led:
                c[8] = cell(global_code)
        else:
            for i, v in enumerate(codes):
                if v is not None:
                    c[4 + i] = cell(v)
                    if led:
                        c[9 + i] = cell(v)
        for i, v in enumerate(outputs or []):
            c[9 + i] = cell(v)
        c[13] = opts
        self.out.append(",".join(c))
        self.names.add(name)


def hires(kind, rows, r, shift, channels):
    if kind == "KnobSliderHiRes" and not find(rows, "CC", [r["d1"] + 32], shift, r".", channels) and "LSB" not in r["near"]:
        return "KnobSlider"
    return kind


def table_rows(p, rows, table, channels, status_for, per_deck, unit=None):
    for name, label, kind, mk, d1s, shift, pat, led, opts, flags in table:
        if unit is not None:
            name, label, pat = name.format(u=unit), label.format(u=unit), pat.format(u=unit)
        if name in p.names:
            continue
        r = find(rows, mk, d1s, shift, ci(pat, flags), channels, near="near" in flags.split(), long="long" in flags.split())
        if r is None:
            p.missing.append(name)
            continue
        status = 0x90 if mk == "NOTE" else 0xB0
        kind = hires(kind, rows, r, shift, channels)
        if per_deck:
            p.line(name, label, kind, [((status | (c - 1)) << 8) | r["d1"] for c in channels], led and r["out"], opts)
        else:
            p.line(name, label, kind, [], led and r["out"], opts, global_code=((status | (channels[0] - 1)) << 8) | r["d1"])


def build_ddj(rows, decks, mixer, lines=()):
    p = Profile()
    table_rows(p, rows, DDJ_DECK, decks, None, True)
    for name, label, kind, mk, d1s, shift, pat, led, opts, flags in DDJ_GLOBAL:
        if name.startswith("CFXParameterCH") and int(name[-1]) > len(decks):
            continue
        table_rows(p, rows, [(name, label, kind, mk, d1s, shift, pat, led, opts, flags)], [GLOBAL_CHANNEL], None, False)
    for unit, channel in ((1, 5), (2, 6)):
        table_rows(p, rows, DDJ_FX, [channel], None, False, unit=unit)
    if load_rows(rows, LOAD[:len(decks)]):
        p.line("Load", "Load selected track", "Button", [0x9600 | d1 for d1 in LOAD[:len(decks)]], False, "")
    elif not mixer:
        p.missing.append("Load")
    pads, shifted = pad_channels(rows, decks)
    if not pads:
        p.missing.append("hot cue pads")
        if mixer:
            # Mode buttons without mapped pads would only change the on-screen pad mode.
            p.out = [raw for raw in p.out if raw.split(",", 1)[0] not in ("HotCue", "PadFx1", "Slicer", "Sampler")]
        return p, pads, shifted
    count = 16 if any((r["mode"] == "HotCue" or re.fullmatch(r"PAD\s+MODE\s+1", r["mode_label"] or ""))
                      and 8 <= r["d1"] < 16 and set(r["channels"]) & set(pads) and not r["shift"]
                      for r in rows if r["kind"] == "NOTE") else 8
    banks = pad_banks(rows, pads, shifted, count, numbered=count == 16)
    # pad_channels() already confirmed HOT CUE pads 1-8 at notes 0-7 on these channels (and their
    # SHIFT layer on the shifted channels); keep them where the layout hides the mode labels.
    if count == 8 and not mixer:
        if not any(m == "HotCue" and not layer for m, layer, _ in banks):
            banks.insert(0, ("HotCue", False, 0))
        if shifted and not any(m == "HotCue" and layer for m, layer, _ in banks):
            banks.insert(1, ("HotCue", True, 0))
    # Pads are numbered in note order (pad n sends base + n - 1), as on every DDJ. On the
    # DDJ-XP2 that order differs from the printed pad numbers.
    numbers = {n: n + 1 for n in range(count)}
    if count == 16:
        mode_buttons(p, rows, banks)
    for mode, layer, base in banks:
        chans = shifted if layer and shifted else pads
        for n in sorted(range(count), key=lambda o: numbers[o]):
            name = f"PAD{numbers[n]}_{mode}" + ("+Shift" if layer else "")
            if layer and count == 8 and not shift_pad_routed(mode, n):
                continue
            p.line(name, pad_label(mode, layer, numbers[n] - 1), "Pad",
                   [((0x90 | (c - 1)) << 8) | (base + n) for c in chans], True, "Fast;")
    for base in velocity_banks(rows, pads):
        for n in range(8):
            p.line(f"PAD{n + 1}_VelocitySampler+Velocity", f"Velocity sampler pad {n + 1} pressure", "Value",
                   [((0xB0 | (c - 1)) << 8) | (base + n) for c in pads], False, "Fast;")
    return p, pads, shifted


def mode_buttons(p, rows, banks):
    """On a controller with numbered pad banks a mode button selects PadMode1..8: rename the mode
    button rows to the bank that carries the same printed mode name, or drop them."""
    index = {}
    for r in rows:
        if r["kind"] == "NOTE" and r["mode"] and r["d1"] < 128:
            for mode, layer, base in banks:
                if not layer and base <= r["d1"] < base + 16 and mode.startswith("PadMode"):
                    index.setdefault(r["mode"], set()).add(mode)
    out = []
    for raw in p.out:
        name = raw.split(",", 1)[0]
        if name in ("HotCue", "PadFx1", "Slicer", "Sampler"):
            target = index.get(name, set())
            if len(target) != 1:
                continue
            raw = next(iter(target)) + raw[len(name):]
        out.append(raw)
    p.out = out


def build_xdj(rows, decks, lines):
    p = Profile()
    table_rows(p, rows, XDJ_DECK, decks, None, True)
    table_rows(p, rows, XDJ_BROWSER, [1], None, False)
    # Mixer: one row per deck on channel 5, printed beside "Deck N", and the control's name once
    # in the middle of the block. Each row belongs to the nearest printed name.
    labels = [(j, name) for j, line in enumerate(lines) for name, _, _, pat, _ in XDJ_MIXER_DECK
              if re.search(ci(pat), line[:90])]
    found = {}
    for r in rows:
        if not (r["xdj"] and r["channels"] == (5,) and r["deck"] and not r["shift"] and r["kind"] == "CC"):
            continue
        near = [(abs(j - r["line"]), name) for j, name in labels if abs(j - r["line"]) <= 3]
        if near:
            d, name = min(near)
            if [n for dd, n in near if dd == d] == [name]:
                found.setdefault(name, {}).setdefault(r["deck"], set()).add(r["d1"])
    for name, label, kind, pat, opts in XDJ_MIXER_DECK:
        per = found.get(name, {})
        codes = [next(iter(per[d])) if len(per.get(d, ())) == 1 else None for d in decks]
        if all(c is not None for c in codes):
            if "{d}" in name:
                for d, c in zip(decks, codes):
                    p.line(name.format(d=d), f"{label} deck {d}", kind, [], False, opts, global_code=0xB400 | c)
            else:
                p.line(name, label, kind, [0xB400 | c for c in codes], False, opts)
        else:
            p.missing.append(name.format(d=""))
    table_rows(p, rows, XDJ_MIXER, [5], None, False)
    pads = XDJ_PAD_CHANNELS[:len(decks)]
    count = max((r["d1"] % 8 for r in rows if r["kind"] == "NOTE" and r["mode"] == "HotCue"
                 and set(pads) <= set(r["channels"]) and not r["shift"]), default=-1) + 1
    count = 8 if count > 4 else 4
    for mode, layer, base in xdj_pad_banks(rows, pads, count):
        for n in range(count):
            name = f"PAD{n + 1}_{mode}" + ("+Shift" if layer else "")
            if layer and not shift_pad_routed(mode, n):
                continue
            p.line(name, pad_label(mode, layer, n), "Pad", [((0x90 | (c - 1)) << 8) | (base + n) for c in pads], True, "Fast;")
    loaded = [find(rows, "NOTE", [d - 1], False, r"(?i)LOAD", [12]) for d in decks]
    if all(loaded):
        p.line("LoadedIndicator", "Load lamp", "Indicator", [], False, "", outputs=[0x9B00 | (d - 1) for d in decks])
    return p, pads, []


def xdj_pad_banks(rows, pads, count):
    """Pad banks in the XDJ layout: the bank number steps by 16, SHIFT adds 8, pads 1..count."""
    banks = {}
    for r in rows:
        if r["kind"] != "NOTE" or not r["mode"] or not set(pads) <= set(r["channels"]):
            continue
        base = r["d1"] - r["d1"] % 8
        banks.setdefault((r["mode"], r["shift"], base), set()).add(r["d1"] % 8)
    return sorted([(m, s, b) for (m, s, b), v in banks.items() if set(range(count)) <= v
                   and (b % 16 == (8 if s else 0))], key=lambda x: (x[2], x[1]))


def build(pdf, model):
    text = text_of(pdf)
    rows = parse(text)
    if model.startswith("DJM-"):
        # Battle mixers: the decks are the mixer channels; transport rows on other channels
        # (DJM-S11 touch display) do not define them.
        mdecks = mixer_channels(rows)
        if len(mdecks) < 2:
            raise SystemExit(f"{model}: no channel fader rows on deck channels")
        p, pads, shifted = build_ddj(rows, mdecks, mixer=True, lines=text.splitlines())
        return mdecks, pads, shifted, p.out, p.missing
    xdecks = xdj_channels(rows)
    if len(xdecks) >= 2:
        p, pads, shifted = build_xdj(rows, xdecks, text.splitlines())
        return xdecks, pads, shifted, p.out, p.missing
    decks = deck_channels(rows)
    if len(decks) >= 2:
        p, pads, shifted = build_ddj(rows, decks, mixer=False, lines=text.splitlines())
        return decks, pads, shifted, p.out, p.missing
    xdecks = xdj_channels(rows, layout=False)
    if len(xdecks) >= 2:
        p, pads, shifted = build_xdj(rows, xdecks, text.splitlines())
        return xdecks, pads, shifted, p.out, p.missing
    mdecks = mixer_channels(rows)
    if len(mdecks) >= 2:
        p, pads, shifted = build_ddj(rows, mdecks, mixer=True, lines=text.splitlines())
        return mdecks, pads, shifted, p.out, p.missing
    pdecks = pad_controller_channels(rows)
    if len(pdecks) >= 2:
        p, pads, shifted = build_ddj(rows, pdecks, mixer=True, lines=text.splitlines())
        return pdecks, pads, shifted, p.out, p.missing
    raise SystemExit(f"{model}: no PLAY/PAUSE or channel fader rows on deck channels; not a supported list")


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
        ours = [x.upper() for x in c[3:8]]
        if not any(ours):
            continue  # output-only rows have nothing to compare
        compared += 1
        if ours not in theirs[c[0]]:
            problems.append(f"{c[0]}: generated {ours}, profile {theirs[c[0]]}")
    return compared, problems


def merge(rows, profile, source):
    """The existing profile with the generated rows it lacks appended: rows whose function it
    doesn't name and whose MIDI input codes it doesn't already bind. The profile's own lines are
    kept byte for byte."""
    raw = Path(profile).read_bytes().decode("utf-8-sig")
    lines = raw.splitlines()
    names, codes = set(), set()
    for line in lines:
        if line and not line.startswith(("#", "@")):
            c = line.split(",")
            names.add(c[0])
            codes.update(x.upper() for x in c[3:8] if x)
    added = []
    for row in rows:
        c = row.split(",")
        ins = {x.upper() for x in c[3:8] if x}
        # Hand-made profiles name their pads by function (PADn_HotCue ...); numbered banks
        # (PADn_PadModeM) belong to a different pad scheme and are not merged into them.
        if c[0] in names or ins & codes or re.search(r"_PadMode\d", c[0]):
            continue
        added.append(row)
        names.add(c[0])
        codes.update(ins)
    if not added:
        return raw, []
    eol = "\r\n" if "\r\n" in raw else "\n"
    note = [f"# Rows below: generated by tools/controllers/pioneer_profile.py from {source}; each is confirmed by the list."]
    body = raw.rstrip("\r\n").split(eol) if eol in raw else lines
    return eol.join(body + note + added) + eol, added


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("pdf")
    ap.add_argument("model")
    ap.add_argument("--check", action="append", default=[])
    ap.add_argument("--write")
    ap.add_argument("--merge", help="append the generated rows this existing profile lacks (in place)")
    ap.add_argument("--source", default="")
    a = ap.parse_args()
    decks, pads, shifted, rows, missing = build(a.pdf, a.model)
    print(f"{a.model}: decks on MIDI channels {decks}, pads {pads or '-'} / shift {shifted or '-'}, "
          f"{len(rows)} rows; not confirmed: {', '.join(missing) or 'none'}")
    failed = False
    for profile in a.check:
        compared, problems = check(rows, profile)
        print(f"  compared {compared} rows with {Path(profile).name}: {len(problems)} disagreements")
        for problem in problems:
            print("   ", problem)
        failed |= bool(problems)
    if a.merge:
        if failed:
            raise SystemExit(f"{a.merge}: not merged, the generated rows disagree with a checked profile")
        merged, added = merge(rows, a.merge, f"AlphaTheta's {a.model} List of MIDI messages{(' ' + a.source) if a.source else ''}")
        Path(a.merge).write_bytes(merged.encode())
        print(f"  merged {len(added)} rows into {Path(a.merge).name}")
    if a.write:
        header = [f"@file,1,{a.model}",
                  f"# {len(decks)}-deck USB MIDI mapping by recordbox, authored from public MIDI commands.",
                  f"# Source: AlphaTheta {a.model} List of MIDI messages{(' ' + a.source) if a.source else ''}.",
                  "# Generated by tools/controllers/pioneer_profile.py: each row is confirmed by the list."]
        Path(a.write).write_bytes(("\r\n".join(header + rows) + "\r\n").encode())
    if len(rows) < 10:
        print(f"  only {len(rows)} rows: not a useful profile", file=sys.stderr)
        return 2
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
