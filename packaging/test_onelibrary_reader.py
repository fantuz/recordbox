"""Public API contract and conservative reporting without an optional installation."""
import importlib.util
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "onelibrary_reader", Path(__file__).resolve().parents[1] / "app/src/onelibrary_reader.py"
)
reader = importlib.util.module_from_spec(spec)
spec.loader.exec_module(reader)


class OneLibraryReaderTests(unittest.TestCase):
    def test_usb_payload_distinguishes_empty_known_and_unknown_cues(self):
        one = SimpleNamespace(
            get_properties=lambda: [SimpleNamespace(db_version=1000)],
            get_contents=lambda: [
                SimpleNamespace(id=1, path="/Contents/Café.mp3"),
                SimpleNamespace(id=2, path="/Contents/empty.mp3"),
                SimpleNamespace(id=3, path="/Contents/unknown.mp3"),
            ],
            get_cues=lambda: [
                SimpleNamespace(content_id=1, kind=0, in_usec=0, in150_frame_per_sec=None),
                SimpleNamespace(content_id=1, kind=3, in_usec=None, in150_frame_per_sec=20),
                SimpleNamespace(content_id=3, kind=None, in_usec=4, in150_frame_per_sec=None),
                SimpleNamespace(content_id=42, kind=0, in_usec=0, in150_frame_per_sec=None),
            ],
        )
        rbox = SimpleNamespace(OneLibrary=SimpleNamespace(from_path=lambda path: one))
        with patch.dict(sys.modules, rbox=rbox):
            self.assertEqual(reader.read_payload(Path("private")), {
                "tracks": [
                    {"path": "/Contents/Café.mp3", "cues": 2, "unknown_cues": 0},
                    {"path": "/Contents/empty.mp3", "cues": 0, "unknown_cues": 0},
                    {"path": "/Contents/unknown.mp3", "cues": 0, "unknown_cues": 1},
                ],
                "orphan_cues": 1,
            })

    def test_unqualified_version_declines_before_querying_playlists(self):
        for properties in ([], [SimpleNamespace(db_version=1001)],
                           [SimpleNamespace(db_version=1000), SimpleNamespace(db_version=999)]):
            one = SimpleNamespace(get_properties=lambda: properties)
            rbox = SimpleNamespace(DeviceLibrary=None, OneLibrary=SimpleNamespace(from_path=lambda path: one))
            with patch.dict(sys.modules, rbox=rbox), self.assertRaisesRegex(ValueError, "dbVersion"):
                reader.read(Path("private"), None, None)

    def test_comparison_uses_literal_paths_in_returned_order_and_preserves_duplicates(self):
        node = SimpleNamespace(id=1, parent_id=0, name="Mix", attribute=0, seq=1)
        def catalog(content_ids, paths):
            rows = [SimpleNamespace(id=id_, path=path, title="same title") for id_, path in zip(content_ids, paths)]
            return SimpleNamespace(get_playlists=lambda: [node], get_playlist_contents=lambda id_: rows,
                                   get_properties=lambda: [SimpleNamespace(db_version=1000)])
        one = catalog([3, 3, 7], ["/A", "/A", "/B"])
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "export.pdb").touch()
            for classic_paths, result in [
                (["/A", "/A", "/B"], "same_path_order"), (["/A", "/B"], "different_path_order"),
                (["/A", "/B", "/A"], "different_path_order"), (["/a", "/A", "/B"], "different_path_order"),
                (["/A", "", "/B"], "indeterminate"),
            ]:
                classic = catalog([1, 2, 8], classic_paths)
                rbox = SimpleNamespace(OneLibrary=SimpleNamespace(from_path=lambda path: one),
                                       DeviceLibrary=SimpleNamespace(from_paths=lambda path: classic))
                with patch.dict(sys.modules, rbox=rbox):
                    self.assertEqual(reader.read(folder, 1, 1)["comparison"], result)
                    with self.assertRaisesRegex(ValueError, "regular playlist"):
                        reader.read(folder, 99, None)


    def test_conflict_preview_matches_full_folder_names_not_local_ids(self):
        def node(id_, parent_id, name, kind=0):
            return dict(id=id_, parent_id=parent_id, name=name, kind=kind)

        one = [node(1, 0, "Set", 1), node(7, 1, "Warmup")]
        classic = [node(5, 0, "Set", 1), node(9, 5, "Warmup")]
        for classic_tracks, expected, first, count in [
            (["/A", "/B", "/A"], "order_only", 2, 2),
            (["/A", "/A"], "membership_or_repeats", 3, 1),
            (["/A", "/B"], "membership_or_repeats", 2, 2),
            (["/A", "/A", "/B"], "no_resolved_difference", None, 0),
            (["/A", "", "/B"], "indeterminate", None, 0),
        ]:
            with self.subTest(classic_tracks=classic_tracks):
                result = reader.preview(one, 7, classic, 9, ["/A", "/A", "/B"], classic_tracks)
                self.assertEqual(result, dict(
                    relation="same_playlist_path", difference=expected,
                    first_differing_position=first, differing_positions=count,
                    recommendation="keep_both" if count else None,
                ))

    def test_ambiguous_or_different_playlist_paths_never_recommend_reconciliation(self):
        def node(id_, parent_id, name, kind=0):
            return dict(id=id_, parent_id=parent_id, name=name, kind=kind)

        one = [node(1, 0, "Set", 1), node(7, 1, "Warmup")]
        for classic, expected in [
            ([node(9, 0, "Warmup")], "different_playlist_path"),
            ([node(5, 0, "set", 1), node(9, 5, "Warmup")], "different_playlist_path"),
            ([node(5, 0, "Set", 1), node(9, 5, "warmup")], "different_playlist_path"),
            ([node(5, 0, "Set", 1), node(9, 5, "Warmup"), node(10, 5, "Warmup")], "unresolved_playlist_path"),
            ([node(5, 0, "Set", 1), node(6, 0, "Set", 1), node(9, 5, "Warmup")], "unresolved_playlist_path"),
            ([node(9, 11, "Warmup")], "unresolved_playlist_path"),
            ([node(5, 5, "Set", 1), node(9, 5, "Warmup")], "unresolved_playlist_path"),
        ]:
            with self.subTest(classic=classic):
                result = reader.preview(one, 7, classic, 9, ["/A"], ["/B"])
                self.assertEqual(result["relation"], expected)
                self.assertEqual(result["difference"], "membership_or_repeats")
                self.assertIsNone(result["recommendation"])
