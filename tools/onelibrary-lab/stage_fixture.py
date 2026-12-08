#!/usr/bin/env python3
"""Stage a playlist change in a Recordbox lab fixture, not a real OneLibrary."""
import argparse
from contextlib import closing
import hashlib
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import tempfile

FILENAME = "recordbox-onelibrary-fixture.sqlite3"
APP_ID = 0x52424C42
VERSION = 1
LIMIT_BYTES = 16 * 1024 * 1024
SCHEMA = (
    "CREATE TABLE tracks (id INTEGER PRIMARY KEY, relative_path TEXT NOT NULL UNIQUE)",
    "CREATE TABLE playlists (id INTEGER PRIMARY KEY, folder TEXT NOT NULL, name TEXT NOT NULL, UNIQUE (folder, name))",
    "CREATE TABLE entries (playlist_id INTEGER NOT NULL REFERENCES playlists(id), position INTEGER NOT NULL, track_id INTEGER NOT NULL REFERENCES tracks(id), PRIMARY KEY (playlist_id, position))",
    "CREATE TABLE preserved (track_id INTEGER PRIMARY KEY REFERENCES tracks(id), payload TEXT NOT NULL)",
)


def canonical_artifact(folder):
    return folder / FILENAME


def create_fixture(output):
    output.mkdir()
    succeeded = False
    try:
        with closing(sqlite3.connect(canonical_artifact(output))) as db, db:
            db.execute(f"PRAGMA application_id={APP_ID}")
            db.execute(f"PRAGMA user_version={VERSION}")
            db.execute("PRAGMA foreign_keys=ON")
            for sql in SCHEMA:
                db.execute(sql)
            db.executemany("INSERT INTO tracks VALUES (?, ?)", [(1, "Contents/Café.wav"), (2, "Contents/Second.wav")])
            db.execute("INSERT INTO playlists VALUES (1, 'Set', 'Existing')")
            db.execute("INSERT INTO entries VALUES (1, 1, 2)")
            db.execute("INSERT INTO preserved VALUES (1, 'synthetic cue, analysis, and history sentinel')")
        succeeded = True
    finally:
        if not succeeded:
            canonical_artifact(output).unlink(missing_ok=True)
            output.rmdir()


def verify(db):
    version = db.execute("PRAGMA user_version").fetchone()[0]
    app = db.execute("PRAGMA application_id").fetchone()[0]
    schema = {record[0] for record in db.execute(
        "SELECT sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'"
    )}
    if app != APP_ID or version != VERSION or schema != set(SCHEMA):
        raise ValueError("Unknown or commercial catalog; only the v1 synthetic fixture is supported")
    if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        raise ValueError("Fixture failed SQLite integrity check")
    if db.execute("PRAGMA foreign_key_check").fetchone() is not None:
        raise ValueError("Fixture contains dangling references")


def validate_name(label):
    if not (label.strip() and len(label) <= 128 and label not in (".", "..")) or any(
        ord(char) < 32 or char in "/\\" for char in label
    ):
        raise ValueError("Folder and playlist names must be nonempty single labels")


def stage(source, output, folder, name, ordered_ids):
    """Validate, construct in a private directory, then expose exclusively."""
    validate_name(folder)
    validate_name(name)
    if not ordered_ids or len(ordered_ids) > 1024 or any(not (1 <= i <= 2**31 - 1) for i in ordered_ids):
        raise ValueError("Choose 1 to 1024 positive fixture track IDs")
    if source.name != FILENAME:
        raise ValueError(f"Select the synthetic {FILENAME}, never exportLibrary.db")
    st = source.lstat()
    if not stat.S_ISREG(st.st_mode) or getattr(st, "st_file_attributes", 0) & 0x400 or st.st_size > LIMIT_BYTES:
        raise ValueError("Fixture must be a small regular local file, not a link")
    for suffix in ("-wal", "-shm", "-journal"):
        if Path(str(source) + suffix).exists():
            raise ValueError("Active or interrupted fixture; close it and use a clean copy")

    with source.open("rb") as opened:
        snapshot = opened.read(LIMIT_BYTES + 1)
    if len(snapshot) > LIMIT_BYTES or not snapshot.startswith(b"SQLite format 3\0"):
        raise ValueError("Not a bounded plaintext synthetic fixture")
    with tempfile.TemporaryDirectory(prefix="rb-onelibrary-lab-") as folder_path:
        candidate = canonical_artifact(Path(folder_path))
        candidate.write_bytes(snapshot)
        with closing(sqlite3.connect(candidate)) as db:
            db.execute("PRAGMA trusted_schema=OFF")
            db.execute("PRAGMA foreign_keys=ON")
            verify(db)
            if db.execute("SELECT 1 FROM playlists WHERE folder=? AND name=?", (folder, name)).fetchone():
                raise ValueError("A playlist of that name already exists in this folder")
            with db:
                row = db.execute("INSERT INTO playlists (folder,name) VALUES (?,?)", (folder, name))
                db.executemany("INSERT INTO entries VALUES (?,?,?)", (
                    (row.lastrowid, pos, track) for pos, track in enumerate(ordered_ids, 1)
                ))
            verify(db)
        with closing(sqlite3.connect(candidate.resolve().as_uri() + "?mode=ro", uri=True)) as checked:
            verify(checked)
            rows = checked.execute(
                "SELECT entries.track_id FROM entries JOIN playlists ON entries.playlist_id=playlists.id "
                "WHERE folder=? AND name=? ORDER BY position", (folder, name)
            )
            if [row[0] for row in rows] != ordered_ids:
                raise ValueError("Reopen did not preserve the requested playlist order and repeats")
        with source.open("rb") as opened:
            unchanged = opened.read(LIMIT_BYTES + 1) == snapshot
        if not unchanged:
            raise ValueError("Source changed during staging")
        output.mkdir()
        succeeded = False
        try:
            partial = output / ".not-yet-verified"
            with candidate.open("rb") as input_file, partial.open("xb") as out:
                shutil.copyfileobj(input_file, out)
            if hashlib.sha256(partial.read_bytes()).digest() != hashlib.sha256(candidate.read_bytes()).digest():
                raise ValueError("Staged output bytes differ")
            os.link(partial, canonical_artifact(output))  # atomic, never replaces a name
            partial.unlink()
            succeeded = True
        finally:
            if not succeeded:
                partial.unlink(missing_ok=True)
                if not any(output.iterdir()):
                    output.rmdir()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    fixture = commands.add_parser("fixture", help="create a new synthetic fixture directory")
    fixture.add_argument("output", type=Path)
    writer = commands.add_parser("stage", help="write one playlist into a new lab copy")
    writer.add_argument("source", type=Path)
    writer.add_argument("output", type=Path)
    writer.add_argument("--folder", required=True)
    writer.add_argument("--name", required=True)
    writer.add_argument("--track", action="append", required=True, type=int, dest="tracks")
    args = parser.parse_args()
    try:
        if args.command == "fixture":
            create_fixture(args.output)
        else:
            stage(args.source, args.output, args.folder, args.name, args.tracks)
    except (ValueError, OSError, sqlite3.Error) as exc:
        parser.exit(1, f"fixture lab: {exc}\n")
    print(f"Lab fixture only, not usable by rekordbox or a CDJ: {canonical_artifact(args.output)}")


if __name__ == "__main__":
    main()
