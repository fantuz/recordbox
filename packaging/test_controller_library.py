"""The controller library manifest, its generated table and its files agree."""
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
PROFILES = ROOT / "app/src/midi/profiles"


class ControllerLibraryTests(unittest.TestCase):
    def setUp(self):
        self.manifest = json.loads((PROFILES / "library.json").read_text(encoding="utf-8"))["profiles"]

    def test_entries_have_files_headers_labels_and_licences(self):
        seen_labels = {}
        for p in self.manifest:
            with self.subTest(model=p["model"]):
                data = (PROFILES / p["file"]).read_bytes().decode("utf-8")
                self.assertTrue(data.startswith(f"@file,1,{p['model']}\r\n"))
                self.assertIn(p["licence"], {"MIT", "GPL-2.0-or-later"})
                self.assertTrue(p["source"] and p["tip"])
                # A template claims no port name; every other profile claims at least one.
                self.assertEqual(bool(p["labels"]), not p.get("template"))
                if p["licence"].startswith("GPL"):
                    self.assertTrue(p["file"].startswith("mixxx/"))
                    self.assertIn("GNU General Public License", data)
                for label in p["labels"]:
                    self.assertNotIn(label.lower(), seen_labels, f"{label} is claimed twice")
                    seen_labels[label.lower()] = p["model"]

    def test_generic_surfaces_are_templates_only(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        import mixxx_import
        templates = {p["model"] for p in self.manifest if p.get("template")}
        self.assertTrue(templates)
        for p in self.manifest:
            if mixxx_import.GENERIC.search(p["source"]) or mixxx_import.GENERIC.search(p["model"]):
                self.assertIn(p["model"], templates, "a generic surface would claim ports automatically")

    def test_jog_import_requires_the_reviewed_device_key_address_and_type(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import jog_binding
        match = jog_binding("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheel",
                            "0xB0", "0x06", 1, {"script-binding"})
        self.assertEqual(match, ("JogScratch", "Jog platter", "J", "JogSigned;"))
        for filename, key, status, data, deck, options in [
            ("Different.midi.xml", "MC4000.leftDeck.jogWheel", "0xB0", "0x06", 1, {"script-binding"}),
            ("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheelShift", "0xB0", "0x06", 1, {"script-binding"}),
            ("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheel", "0x90", "0x06", 1, {"script-binding"}),
            ("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheel", "0xB0", "0x07", 1, {"script-binding"}),
            ("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheel", "0xB0", "0x06", None, {"script-binding"}),
            ("Denon MC4000.midi.xml", "MC4000.leftDeck.jogWheel", "0xB0", "0x06", 1, set()),
        ]:
            with self.subTest(filename=filename, key=key, status=status, data=data, deck=deck, options=options):
                self.assertIsNone(jog_binding(filename, key, status, data, deck, options))

    def test_mc7000_accepts_only_reviewed_unshifted_channel_bindings(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import jog_binding
        source, opts = "Denon-MC7000.midi.xml", {"script-binding"}
        for channel in range(4):
            deck = channel + 1
            self.assertEqual(jog_binding(source, "MC7000.wheelTurn", f"B{channel}", "06", deck, opts)[3], "JogSignedSplit=100;")
            self.assertEqual(jog_binding(source, "MC7000.wheelTouch", f"9{channel}", "06", deck, opts)[0], "JogTouch")
            self.assertEqual(jog_binding(source, "MC7000.vinylModeToggle", f"9{channel}", "07", deck, opts)[0], "Vinyl")
            self.assertIsNone(jog_binding(source, "MC7000.wheelTurn", f"B{channel + 4}", "06", deck, opts))
            self.assertIsNone(jog_binding(source, "MC7000.other.wheelTurn", f"B{channel}", "06", deck, opts))
            self.assertIsNone(jog_binding(source, "MC7000.vinylModeToggle", f"B{channel}", "07", deck, opts))

    def test_inpulse_500_adds_only_the_unshifted_jog_channels(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import jog_binding
        source = "Hercules_DJControl_Inpulse_500.midi.xml"
        wheel = "DJCi500.deckA.jogWheel.inputWheel"
        touch = "DJCi500.deckA.jogWheel.inputTouch"
        opts = {"script-binding"}
        self.assertEqual(jog_binding(source, wheel, "B1", "09", 1, opts)[0], "JogPitchBend")
        self.assertEqual(jog_binding(source, wheel, "B1", "0A", 1, opts)[0], "JogScratch")
        self.assertEqual(jog_binding(source, touch, "91", "08", 1, opts)[0], "JogTouch")
        self.assertIsNone(jog_binding(source, touch, "94", "08", 1, opts))
        self.assertIsNone(jog_binding(source, touch, "B1", "08", 1, opts))
        self.assertIsNone(jog_binding(source, wheel, "B4", "09", 1, opts))

    def test_starlight_adds_only_the_unshifted_signed_wheels_and_touch(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import jog_binding
        source = "Hercules DJControl Starlight.midi.xml"
        opts = {"script-binding"}
        self.assertEqual(jog_binding(source, "DJCStarlight.scratchWheel", "B1", "0A", 1, opts),
                         ("JogScratch", "Jog platter", "J", "JogSigned;"))
        self.assertEqual(jog_binding(source, "DJCStarlight.bendWheel", "B2", "09", 2, opts)[0], "JogPitchBend")
        self.assertEqual(jog_binding(source, "DJCStarlight.wheelTouch", "91", "08", 1, opts)[0], "JogTouch")
        self.assertIsNone(jog_binding(source, "DJCStarlight.scratchWheelShift", "B4", "0A", 1, opts))
        self.assertIsNone(jog_binding(source, "DJCStarlight.wheelTouchShift", "94", "08", 1, opts))
        self.assertIsNone(jog_binding(source, "DJCStarlight.scratchWheel", "B4", "0A", 1, opts))
        self.assertIsNone(jog_binding(source, "DJCStarlight.scratchWheel", "91", "0A", 1, opts))
        self.assertIsNone(jog_binding(source, "DJCStarlight.bendWheel", "B1", "0A", 1, opts))

    def test_gpl_profiles_carry_their_notice_and_licence_text(self):
        mixxx = PROFILES / "mixxx"
        notice = (mixxx / "NOTICE.md").read_text(encoding="utf-8")
        self.assertIn("GNU GENERAL PUBLIC LICENSE", (mixxx / "GPL-2.0.txt").read_text(encoding="utf-8"))
        for p in self.manifest:
            if p["licence"].startswith("GPL"):
                self.assertIn(f"| {p['model']} |", notice)
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import render_notice
        converted = [p for p in self.manifest if p.get("origin") == "mixxx"]
        pin = "9021282efb1b125dc7a34a4abea3dd0a08b1bdcc"
        self.assertEqual(notice, render_notice(pin, converted))
        from mixxx_import import MK2_MODEL, MK2_REVISION
        for profile in converted:
            expected = MK2_REVISION if profile["model"] == MK2_MODEL else pin
            self.assertEqual(profile.get("source_revision", pin), expected)
            row = next(line for line in notice.splitlines() if line.startswith(f"| {profile['model']} |"))
            self.assertIn(f"https://github.com/mixxxdj/mixxx/blob/{expected}/res/controllers/", row)
        listed = {p["file"] for p in self.manifest}
        for csv in mixxx.glob("*.csv"):
            self.assertIn(f"mixxx/{csv.name}", listed, f"{csv.name} is not in library.json")

    def test_inpulse_300_mk2_is_separate_and_rejects_an_unverified_source(self):
        import tempfile
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from mixxx_import import MK2_MODEL, MK2_XML, MK2_REVISION, mk2_template
        profiles = {p["model"]: p for p in self.manifest}
        original = profiles["DJControl Inpulse 300"]
        self.assertIn("DJControl Inpulse 300", original["labels"])
        self.assertIn("MK2", original["tip"])
        mk2 = profiles[MK2_MODEL]
        self.assertEqual(mk2["labels"], [])
        self.assertTrue(mk2["template"])
        self.assertIn(MK2_REVISION, (PROFILES / mk2["file"]).read_text(encoding="utf-8"))
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / MK2_XML
            source.write_bytes(b"<MixxxMIDIPreset/>")
            with self.assertRaisesRegex(ValueError, "Expected the original"):
                mk2_template(source)

    def test_base_refresh_keeps_the_separately_pinned_template(self):
        import tempfile
        from unittest.mock import patch
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        import mixxx_import as importer

        entry = next(p for p in self.manifest if p["model"] == importer.MK2_MODEL)
        data = (PROFILES / entry["file"]).read_bytes()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "mixxx"
            out.mkdir()
            path = root / entry["file"]
            path.write_bytes(data)
            manifest = root / "library.json"
            manifest.write_text(json.dumps({"profiles": [entry]}), encoding="utf-8")
            with patch.multiple(importer, MANIFEST=manifest, OUT=out), \
                    patch.object(importer, "write_notices") as notices, \
                    patch.object(sys, "argv", ["mixxx_import.py", tmp, "--commit", "new-base"]):
                importer.main()
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(json.loads(manifest.read_text(encoding="utf-8"))["profiles"], [entry])
            notices.assert_called_once_with(root, "new-base", [entry])

    def test_generated_table_is_current(self):
        before = (PROFILES / "library.rs").read_text(encoding="utf-8")
        doc = (ROOT / "docs/CONTROLLER-LIBRARY.md").read_text(encoding="utf-8")
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        subprocess.run([sys.executable, str(ROOT / "tools/controllers/build_library.py")], check=True, capture_output=True)
        self.assertEqual((PROFILES / "library.rs").read_text(encoding="utf-8"), before, "Run tools/controllers/build_library.py")
        self.assertEqual((ROOT / "docs/CONTROLLER-LIBRARY.md").read_text(encoding="utf-8"), doc)
        self.assertEqual((ROOT / "README.md").read_text(encoding="utf-8"), readme, "Run tools/controllers/build_library.py")
        self.assertEqual(len(re.findall(r"LibraryProfile \{", before)) - 1, len(self.manifest))


    def test_inventory_counts_profiles_and_templates_separately(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from build_library import inventory_count
        self.assertEqual(inventory_count([]), "0 entries (0 device profiles and 0 templates)")
        self.assertEqual(inventory_count([{}]), "1 entry (1 device profile and 0 templates)")
        samples = [{"template": True}, {"template": False}, {}]
        self.assertEqual(inventory_count(samples), "3 entries (2 device profiles and 1 template)")
        self.assertEqual(inventory_count(samples[:-1]), "2 entries (1 device profile and 1 template)")

    def test_readme_update_is_local_and_refuses_invalid_markers(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from build_library import INVENTORY_START as start, INVENTORY_END as end, render_readme_inventory
        base = f"keep this {start}old count{end}, and this.\n"
        changed = f"keep this {start}new count{end}, and this.\n"
        self.assertEqual(render_readme_inventory(base, "new count"), changed)
        self.assertEqual(render_readme_inventory(changed, "new count"), changed)
        for invalid in ["no markers", start, end + start, start + start + end, start + end + end]:
            with self.subTest(invalid=invalid):
                with self.assertRaises(ValueError):
                    render_readme_inventory(invalid, "new count")

    def test_readme_badge_follows_the_inventory(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from build_library import render_readme_badge
        badge = '<img src="https://img.shields.io/badge/controller_library-{}_device_profiles_%C2%B7_{}_templates-365aa2" alt="x">'
        old, new = badge.format(104, 13), badge.format(105, 14)
        samples = [{"template": True}] * 14 + [{}] * 105
        self.assertEqual(render_readme_badge(f"a {old} b", samples), f"a {new} b")
        self.assertEqual(render_readme_badge(f"a {new} b", samples), f"a {new} b")
        for invalid in ["no badge", old + old]:
            with self.subTest(invalid=invalid):
                with self.assertRaises(ValueError):
                    render_readme_badge(invalid, samples)


if __name__ == "__main__":
    unittest.main()
