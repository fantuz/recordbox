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


if __name__ == "__main__":
    unittest.main()
