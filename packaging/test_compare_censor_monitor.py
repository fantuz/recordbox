import math
from pathlib import Path
import struct
import tempfile
import unittest
import wave

from compare_censor_monitor import RATE, compare, make_probe, read_take


class CensorReferenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        root = Path(folder.name)
        cls.probe = root / "probe.wav"
        make_probe(cls.probe)
        with wave.open(str(cls.probe), "rb") as wav:
            source = wav.readframes(20 * RATE)
        cls.master, cls.cue = root / "master.wav", root / "cue.wav"
        cls.bytes_per_second = RATE * 4
        cls.source = source
        # Synthetic controls, independent of Recordbox and rekordbox.
        cls.wet = bytearray(source)
        n = cls.bytes_per_second
        cls.wet[12 * n:16 * n] = bytes(4 * n)
        for i in range(RATE // 2):
            t = i / RATE
            gain = 4096 * (1 - 2 * t)
            for channel, hz in enumerate((400, 600)):
                sample = round(gain * math.sin(math.tau * hz * (t - t * t)))
                struct.pack_into("<h", cls.wet, 12 * n + 4 * i + 2 * channel, sample)
        cls.master_data = cls.wet[:]
        cls.master_data[3 * n:6 * n] = bytes(3 * n)
        cls.cue_data = cls.wet[:]
        cls.cue_data[7 * n:10 * n] = bytes(3 * n)
        cls.dry = bytearray(source)
        cls.dry[7 * n:10 * n] = bytes(3 * n)
        cls.save(cls.master, cls.master_data)

    @staticmethod
    def save(path, data):
        with wave.open(str(path), "wb") as wav:
            wav.setparams((2, 2, RATE, 0, "NONE", "not compressed"))
            wav.writeframes(data)
        return path

    def check(self, data):
        return compare(self.master, self.save(self.cue, data))

    def test_probe_has_markers_and_never_replaces_a_file(self):
        samples = read_take(self.probe)
        self.assertEqual(len(samples), 40 * RATE)
        self.assertEqual(max(samples[:RATE // 3]), 0)
        self.assertGreater(max(samples[RATE // 2:RATE]), 4000)
        with self.assertRaises(FileExistsError):
            make_probe(self.probe)

    def test_classifies_both_paths_and_never_infers_the_meter(self):
        for data, expected in ((self.cue_data, "processed"), (self.dry, "dry")):
            report = self.check(data)
            self.assertEqual(report["cue"], expected, report)
            self.assertEqual(report["meter"], "unobserved")

    def test_rejects_copied_master_source_and_unconfirmed_effect(self):
        for data in (self.master_data, self.source, self.wet):
            self.assertEqual(self.check(data)["cue"], "inconclusive")
        dry_master = bytearray(self.source)
        n = self.bytes_per_second
        dry_master[3 * n:6 * n] = bytes(3 * n)
        self.save(self.cue, dry_master)
        self.assertIn("master did not confirm", compare(self.cue, self.master)["reason"])

    def test_rejects_missing_truncated_and_misaligned_audio(self):
        self.assertEqual(compare(self.master, self.master.with_suffix(".absent"))["cue"],
                         "inconclusive")
        self.assertEqual(self.check(self.cue_data[:-4])["cue"], "inconclusive")
        shift = self.bytes_per_second // 10
        delayed = bytes(shift) + self.cue_data[:-shift]
        self.assertIn("alignment", self.check(delayed)["reason"])

    def test_rejects_muting_one_sided_or_partial_changes(self):
        n = self.bytes_per_second
        mute = self.cue_data[:]
        mute[12 * n:16 * n] = bytes(4 * n)
        self.assertIn("transition", self.check(mute)["reason"])
        split = self.cue_data[:]
        for i in (0, 1):
            split[i::4] = self.dry[i::4]
        self.assertIn("disagree", self.check(split)["reason"])
        partial = self.cue_data[:]
        partial[14 * n:15 * n] = self.source[14 * n:15 * n]
        self.assertIn("ambiguous", self.check(partial)["reason"])


if __name__ == "__main__":
    unittest.main()
