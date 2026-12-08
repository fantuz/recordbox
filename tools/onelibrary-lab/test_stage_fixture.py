"""Tests use only self-generated SQLite lab data."""
from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest

from stage_fixture import FILENAME, create_fixture, stage


class WriterTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        create_fixture(self.root / "fixture")
        self.source = self.root / "fixture" / FILENAME
        self.dest = self.root / "output"

    def test_writes_new_copy_with_order_repeats_and_prior_metadata(self):
        before = self.source.read_bytes()
        stage(self.source, self.dest, "Set", "Café √", [2, 1, 2])
        self.assertEqual(before, self.source.read_bytes())
        self.assertCountEqual([FILENAME], [file.name for file in self.dest.iterdir()])
        with closing(sqlite3.connect(self.dest / FILENAME)) as db:
            playlist = db.execute("SELECT id FROM playlists WHERE name=?", ("Café √",)).fetchone()[0]
            self.assertEqual([(2,), (1,), (2,)], db.execute(
                "SELECT track_id FROM entries WHERE playlist_id=? ORDER BY position", (playlist,)
            ).fetchall())
            self.assertEqual([(1, 1, 2)], db.execute("SELECT * FROM entries WHERE playlist_id=1").fetchall())
            self.assertEqual([(1, "synthetic cue, analysis, and history sentinel")],
                             db.execute("SELECT * FROM preserved").fetchall())

    def test_conflict_and_unresolved_reference_publish_nothing(self):
        before = self.source.read_bytes()
        with self.assertRaisesRegex(ValueError, "already exists"):
            stage(self.source, self.dest, "Set", "Existing", [1])
        with self.assertRaises(sqlite3.IntegrityError):
            stage(self.source, self.dest, "Set", "New", [1, 73, 2])
        self.assertFalse(self.dest.exists())
        self.assertEqual(before, self.source.read_bytes())

    def test_same_name_in_other_folder_allowed(self):
        stage(self.source, self.dest, "Another set", "Existing", [1])
        self.assertTrue((self.dest / FILENAME).is_file())

    def test_existing_destination_is_not_touched(self):
        self.dest.mkdir()
        sentinel = self.dest / FILENAME
        sentinel.write_bytes(b"do not replace")
        with self.assertRaises(FileExistsError):
            stage(self.source, self.dest, "Set", "New", [1])
        self.assertEqual(b"do not replace", sentinel.read_bytes())

    def test_commercial_names_and_unknown_versions_are_refused(self):
        commercial = self.root / "exportLibrary.db"
        commercial.write_bytes(self.source.read_bytes())
        with self.assertRaisesRegex(ValueError, "never exportLibrary"):
            stage(commercial, self.dest, "Set", "New", [1])
        with closing(sqlite3.connect(self.source)) as db, db:
            db.execute("PRAGMA user_version=99")
        with self.assertRaisesRegex(ValueError, "Unknown or commercial"):
            stage(self.source, self.dest, "Set", "New", [1])
        self.assertFalse(self.dest.exists())

    def test_refuses_active_or_interrupted_source(self):
        sidecar = Path(str(self.source) + "-wal")
        sidecar.write_bytes(b"sidecar")
        with self.assertRaisesRegex(ValueError, "interrupted"):
            stage(self.source, self.dest, "Set", "New", [1])
        self.assertFalse(self.dest.exists())
