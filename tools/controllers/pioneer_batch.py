"""Regenerate every Pioneer DJ profile that tools/controllers/pioneer_profile.py authors from a
published "List of MIDI messages", and check each against the hand-made profiles.

    python -I tools/controllers/pioneer_batch.py "PESTRELA_DDJ/1 MIDI codes" [--dry-run]

The lists are the PDFs collected at https://github.com/pestrela/ddj (folder "1 MIDI codes").
Generated profiles are written whole. Hand-made profiles only receive the generated rows they
lack (``--merge``): rows for functions they don't name, on MIDI codes they don't already bind.
Every run checks the generated rows against every hand-made profile of the same model; one
disagreement stops the run before anything is written.
"""
import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROFILES = ROOT / "app/src/midi/profiles"
TOOL = Path(__file__).resolve().parent / "pioneer_profile.py"
SOURCE = "(pioneerdj.com; collected at github.com/pestrela/ddj)"

# model, PDF name in the collection, action, target, profiles to check against
JOBS = [
    ("DDJ-200", "DDJ-200 - MIDI Messages.pdf", "merge", "DDJ-200.csv", []),
    ("DDJ-400", "DDJ-400 - MIDI Messages.pdf", "merge", "DDJ-400.csv", []),
    ("DDJ-800", "DDJ-800 - MIDI Messages.pdf", "merge", "DDJ-800.csv", []),
    # The collection files the DDJ-1000 list (rekordbox edition) as "DDJ-1000RB".
    ("DDJ-1000", "DDJ-1000RB - MIDI Messages.pdf", "merge", "DDJ-1000.csv", []),
    ("DDJ-FLX6", "DDJ-FLX6 - MIDI Messages.pdf", "merge", "authored/DDJ-FLX6.csv", []),
    ("DDJ-FLX10", "DDJ-FLX10 - MIDI Messages.pdf", "merge", "authored/DDJ-FLX10.csv", []),
    ("DDJ-1000SRT", "DDJ-1000SRT - MIDI Messages.pdf", "write", "authored/DDJ-1000SRT.csv", []),
    ("DDJ-RR", "DDJ-RR - MIDI Messages.pdf", "write", "authored/DDJ-RR.csv", []),
    ("DDJ-RX", "DDJ-RX - MIDI Messages.pdf", "write", "authored/DDJ-RX.csv", []),
    ("DDJ-RZ", "DDJ-RZ - MIDI Messages.pdf", "write", "authored/DDJ-RZ.csv", []),
    ("DDJ-RZX", "DDJ-RZX - MIDI Messages.pdf", "write", "authored/DDJ-RZX.csv", []),
    ("DDJ-SR", "DDJ-SR1 - MIDI Messages.pdf", "write", "authored/DDJ-SR.csv", []),
    ("DDJ-SR2", "DDJ-SR2 - MIDI Messages.pdf", "write", "authored/DDJ-SR2.csv", []),
    ("DDJ-SX", "DDJ-SX1 - MIDI_Messages.pdf", "write", "authored/DDJ-SX.csv", []),
    ("DDJ-SX2", "DDJ-SX2 - MIDI Messages.pdf", "write", "authored/DDJ-SX2.csv", []),
    ("DDJ-SX3", "DDJ-SX3 - MIDI Messages.pdf", "write", "authored/DDJ-SX3.csv", []),
    ("DDJ-SZ", "DDJ-SZ1 - MIDI Messages.pdf", "write", "authored/DDJ-SZ.csv", []),
    ("DDJ-SZ2", "DDJ-SZ2 - MIDI Messages.pdf", "write", "authored/DDJ-SZ2.csv", []),
    ("DDJ-SB3", "DDJ-SB3 - MIDI Messages.pdf", "write", "authored/DDJ-SB3.csv", []),
    ("DDJ-SP1", "DDJ-SP1 - MIDI Messages.pdf", "write", "authored/DDJ-SP1.csv", []),
    ("DDJ-XP1", "DDJ-XP1 - MIDI Messages.pdf", "write", "authored/DDJ-XP1.csv", []),
    ("DDJ-XP2", "DDJ-XP2 - MIDI Messages.pdf", "write", "authored/DDJ-XP2.csv", []),
    ("DJM-S7", "DJM-S7 - MIDI Message.pdf", "write", "authored/DJM-S7.csv", []),
    ("DJM-S9", "DJM-S9 - MIDI Messages.pdf", "write", "authored/DJM-S9.csv", []),
    ("DJM-S11", "DJM-S11 - MIDI Message.pdf", "write", "authored/DJM-S11.csv", []),
    # The collection files the original XDJ-RX list as "XDJ-RX1".
    ("XDJ-RX", "XDJ-RX1 - MIDI Messages.pdf", "write", "authored/XDJ-RX.csv", []),
    ("XDJ-RX2", "XDJ-RX2 - MIDI Messages.pdf", "write", "authored/XDJ-RX2.csv", []),
    ("XDJ-RR", "XDJ-RR - MIDI Messages.pdf", "write", "authored/XDJ-RR.csv", []),
    # Checks only: the XDJ-XZ and XDJ-RX3 profiles are maintained by hand.
    ("XDJ-XZ", "XDJ-XZ - MIDI Messages.pdf", "check", None, ["authored/XDJ-XZ.csv"]),
    ("XDJ-RX3", "XDJ-RX3 - MIDI Messages.pdf", "check", None, ["XDJ-RX3.csv"]),
]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("lists", type=Path, help='the "1 MIDI codes" folder of the pestrela/ddj collection')
    ap.add_argument("--dry-run", action="store_true", help="check only; write nothing")
    a = ap.parse_args()
    failed = False
    # Check everything first, so that a disagreement leaves every file untouched.
    for model, pdf, action, target, checks in JOBS:
        against = [PROFILES / c for c in checks]
        if action == "merge":
            against.append(PROFILES / target)
        args = [sys.executable, "-I", str(TOOL), str(a.lists / pdf), model]
        for c in against:
            args += ["--check", str(c)]
        r = subprocess.run(args, capture_output=True, text=True)
        print(r.stdout.rstrip())
        if r.returncode != 0:
            print(r.stderr.rstrip(), file=sys.stderr)
            failed = True
    if failed:
        print("Disagreements found; nothing written.", file=sys.stderr)
        return 1
    if a.dry_run:
        return 0
    for model, pdf, action, target, _ in JOBS:
        if action == "check":
            continue
        args = [sys.executable, "-I", str(TOOL), str(a.lists / pdf), model, "--source", SOURCE,
                f"--{action}", str(PROFILES / target)]
        subprocess.run(args, check=True, capture_output=True, text=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
