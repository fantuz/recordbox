"""Tests for tools/controllers/pioneer_profile.py, on excerpts in the two layouts AlphaTheta uses."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools/controllers"))
import pioneer_profile as pp  # noqa: E402

# One row for all decks, the number printed in decimal and hex (DDJ-SX3 style).
SHARED = """
                                                                        1/2/3/4     NOTE           11           B-1         9n          0B     hh   ← Same as MIDI-IN
                  1            PLAY/PAUSE                            press
                                                    +SHIFT          1/2/3/4     NOTE           71           B4          9n          47     hh
                                                                    1/2/3/4    CC     19       -        Bn      13     MSB
                                                                    1/2/3/4    CC     51       -        Bn      33     LSB
          9      CH FADER                slide
"""
# One row per deck, with the 14-bit number on the MSB line above (DDJ-FLX6 style).
PER_DECK = """
1. DECK         1-1L                                      No                                                          1            Note          11               B-1    0x90        0x0B           dd    0x90     0x0B        dd
                       PLAY/PAUSE L
                1-1R                                      No                                                          2            Note          11               B-1    0x91        0x0B           dd    0x91     0x0B        dd
                       PLAY/PAUSE R
             3-9                          No                                                                                                  0x13       MSB
                    CH FADER (CH1)       No           Slide   Deck 1      -           1         CC          -           -       0xB0
                                                                                                                                              0x33       LSB
             3-9                          No                                                                                                  0x13       MSB
                    CH FADER (CH2)       No           Slide   Deck 2      -           2         CC          -           -       0xB1
"""


class PioneerProfileTest(unittest.TestCase):
    def test_shared_rows(self):
        rows = pp.parse(SHARED)
        self.assertEqual(pp.deck_channels(rows), [1, 2, 3, 4])
        play = pp.find(rows, "NOTE", [11], False, "PLAY", [1, 2, 3, 4])
        self.assertTrue(play and play["out"])
        self.assertTrue(pp.find(rows, "NOTE", [71], True, "PLAY", [1, 2, 3, 4]))
        self.assertTrue(pp.find(rows, "CC", [19], False, "FADER", [1, 2, 3, 4]))
        self.assertIsNone(pp.find(rows, "NOTE", [71], False, "PLAY", [1, 2, 3, 4]), "SHIFT row taken as plain")

    def test_rows_per_deck_and_split_numbers(self):
        rows = pp.parse(PER_DECK)
        self.assertEqual(pp.deck_channels(rows), [1, 2])
        self.assertTrue(pp.find(rows, "CC", [19], False, "FADER", [1, 2]))
        self.assertIsNone(pp.find(rows, "CC", [19], False, "FADER", [1, 2, 3]), "deck 3 is not in the list")

    def test_name_must_be_printed_beside_the_row(self):
        rows = pp.parse(SHARED)
        self.assertIsNone(pp.find(rows, "CC", [19], False, "CROSS", [1, 2, 3, 4]))


def ddj_row(ch, d1, shift=False, before="", after="← Same as MIDI-IN"):
    """A synthetic DDJ-layout row: channel, NOTE, decimal, scale, status, hex."""
    return f"{before:<40}{'+SHIFT' if shift else '':<10}{ch:>10}   NOTE   {d1:>3}   C-1   9n   {d1:02X}   hh   {after}"


def pad_bank(label, base, shift_base=None, pads=8, channels="8/9/10/11", label_line=True):
    """Rows for one pad mode in the RR layout: plain row, "in X mode" label, SHIFT row."""
    lines = []
    for n in range(pads):
        lines.append(ddj_row(channels, base + n))
        if label_line:
            lines.append(f"{'':<24}in {label} mode")
        if shift_base is not None:
            lines.append(ddj_row(channels, shift_base + n, shift=True))
        lines.append("")
    return "\n".join(lines)


class GeneratorGroupsTest(unittest.TestCase):
    def test_a_hex_column_that_disagrees_drops_the_row(self):
        good = "      PLAY/PAUSE                     1/2/3/4   NOTE   11   B-1   9n   0B   hh"
        bad = "      PLAY/PAUSE                     1/2/3/4   NOTE   11   B-1   9n   0C   hh"
        self.assertEqual([r["d1"] for r in pp.parse(good)], [11])
        self.assertEqual(pp.parse(bad), [])

    def test_xdj_column_order_and_hex_channel_lists(self):
        rows = pp.parse("   3[L,R]   MASTER TEMPO   press        1/2/3/4   NOTE   9n   17   11   hh\n"
                        "   4[L,R]   TEMPO RANGE    press        1/2/3/4   NOTE   9n   16   11   hh\n"
                        "                                        8/9/A/B   NOTE   9   C-1   9p   09   hh")
        self.assertEqual([(r["channels"], r["d1"], r["xdj"]) for r in rows],
                         [((1, 2, 3, 4), 17, True), ((8, 9, 10, 11), 9, False)])

    def test_long_press_beside_or_above_the_row(self):
        beside = pp.parse("   LOOP IN   long press      1/2/3/4   NOTE   69   A4   9n   45   hh")
        above = pp.parse("        long\n                      1/2/3/4   NOTE   28   E1   9n   1C   hh\n        press")
        plain = pp.parse("   LOOP IN   press           1/2/3/4   NOTE   16   E0   9n   10   hh")
        self.assertTrue(beside[0]["long"] and above[0]["long"])
        self.assertFalse(plain[0]["long"])

    def test_pad_banks_need_the_printed_mode_and_every_pad(self):
        text = pad_bank("HOT CUE", 0, 8) + "\n" + pad_bank("SLICER", 32, 40) + "\n" + pad_bank("ROLL", 16, 24)
        rows = pp.parse(text)
        banks = pp.pad_banks(rows, [8, 9, 10, 11], [])
        self.assertIn(("HotCue", False, 0), banks)
        self.assertIn(("HotCue", True, 8), banks)
        self.assertIn(("Slicer", False, 32), banks)
        self.assertFalse([b for b in banks if b[2] in (16, 24)], "ROLL has no recordbox function")
        incomplete = pp.parse(pad_bank("SAMPLER", 48, pads=7))
        self.assertEqual(pp.pad_banks(incomplete, [8, 9, 10, 11], []), [])
        unlabelled = pp.parse(pad_bank("SAMPLER", 48, label_line=False))
        self.assertEqual(pp.pad_banks(unlabelled, [8, 9, 10, 11], []), [])

    def test_a_mode_named_in_the_details_column_is_not_a_label(self):
        row = ddj_row("8/9/10/11", 48)
        rows = pp.parse(row + "\n" + " " * (len(row) + 4) + "In VELOCITY SAMPLER mode, pressure")
        self.assertIsNone(rows[0]["mode"])

    def test_xdj_mode_name_with_mode_printed_below(self):
        rows = pp.parse("                        HOT CUE      6/7/8/9   NOTE   9n   0   0   hh\n"
                        "                         mode        +SHIFT  6/7/8/9   NOTE   9n   8   8   hh")
        self.assertEqual([r["mode"] for r in rows], ["HotCue", "HotCue"])

    def test_sixteen_pad_banks_are_numbered_by_position(self):
        lines = []
        for mode, base in (("HOT CUE", 0), ("BEAT JUMP", 32)):
            for n in range(16):
                lines += [ddj_row("8/10/12/14", base + n, before=f"   {mode}"), "      press",
                          ddj_row("9/11/13/15", base + n, shift=True, before="   mode"), ""]
        rows = pp.parse("\n".join(lines))
        banks = pp.pad_banks(rows, [8, 10, 12, 14], [9, 11, 13, 15], 16, numbered=True)
        self.assertEqual(sorted(banks), [("PadMode1", False, 0), ("PadMode1", True, 0),
                                         ("PadMode3", False, 32), ("PadMode3", True, 32)])

    def test_load_buttons_are_confirmed_as_a_group(self):
        row = "      7   NOTE   %d   A#4   96   %02X   hh"
        # Other controls on the browser channel use the same numbers earlier in the list.
        decoys = [row % (71, 71), "      SAMPLER", row % (72, 72)] + [""] * 10
        lines = []
        for d1 in (70, 71, 72, 73):
            lines += [row % (d1, d1), "      press", "", "", ""]
        lines[7] = "                 LOAD"
        rows = pp.parse("\n".join(decoys + lines))
        group = pp.load_rows(rows, [70, 71, 72, 73])
        self.assertEqual([r["line"] for r in group], [13, 18, 23, 28])
        self.assertIsNone(pp.load_rows(pp.parse("\n".join(decoys + [l for l in lines if "LOAD" not in l])),
                                       [70, 71, 72, 73]))

    def test_merge_adds_only_missing_functions_on_free_codes(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "X.csv"
            path.write_bytes(b"@file,1,X\r\nPlayPause,Play,Button,,900B,910B,,,,,,,,,\r\n")
            rows = ["PlayPause,Play,Button,,900B,910B,,,,,,,,,",       # already named
                    "HotCue,Mode,Button,,900B,,,,,,,,,,",              # code already bound
                    "Slip,Slip,Button,,9040,9140,,,,,,,,,",            # new
                    "PAD1_PadMode2,Pad,Pad,,9710,9910,,,,,,,,,"]       # numbered bank: not merged
            merged, added = pp.merge(rows, path, "a list")
            self.assertEqual(added, rows[2:3])
            self.assertTrue(merged.startswith("@file,1,X\r\nPlayPause,Play,Button,,900B,910B,,,,,,,,,\r\n# Rows below"))
            self.assertTrue(merged.endswith("Slip,Slip,Button,,9040,9140,,,,,,,,,\r\n"))

    def test_only_routed_shift_pads_are_kept(self):
        self.assertTrue(pp.shift_pad_routed("HotCue", 7))
        self.assertTrue(pp.shift_pad_routed("Slicer", 4))
        self.assertFalse(pp.shift_pad_routed("Slicer", 0))
        self.assertFalse(pp.shift_pad_routed("BeatJump", 0))


class BatchTest(unittest.TestCase):
    def test_every_generated_library_profile_has_a_batch_job(self):
        import json
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools/controllers"))
        import pioneer_batch
        root = Path(__file__).resolve().parents[1] / "app/src/midi/profiles"
        manifest = json.loads((root / "library.json").read_text(encoding="utf-8"))["profiles"]
        generated = {p["file"] for p in manifest if "generated from AlphaTheta" in p["source"]}
        written = {target for _, _, action, target, _ in pioneer_batch.JOBS if action == "write"}
        merged = {target for _, _, action, target, _ in pioneer_batch.JOBS if action == "merge"}
        self.assertTrue(written)
        self.assertLessEqual(written, generated)
        self.assertLessEqual(generated, written | merged)
        for _, _, action, target, checks in pioneer_batch.JOBS:
            for path in ([target] if target and action == "merge" else []) + checks:
                self.assertTrue((root / path).is_file(), path)


if __name__ == "__main__":
    unittest.main()
