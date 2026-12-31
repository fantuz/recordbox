"""Exercise the installed Recordbox desktop app with two disposable macOS libraries."""
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
from contextlib import closing
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def _profiles(root):
    # Keep the default macOS location and an explicit PREPDECK_DATA location separate.
    return {"default": root / "home/Library/Application Support/Recordbox",
            "custom": root / "別のライブラリ é"}


def _files(directory):
    require(directory.is_dir() and not directory.is_symlink(), "Missing or linked Recordbox profile")
    files = {}
    for path in sorted(directory.rglob("*")):
        require(not path.is_symlink(), "Unexpected link in disposable Recordbox data")
        if path.is_file():
            files[path.relative_to(directory).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
    require("library.db" in files, "Missing Recordbox database")
    return files


def _launch(binary, root, name, profile, first):
    home = root / "home"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PREPDECK_", "DYLD_"))}
    output = root / ("before" if first else "after") / name
    output.mkdir(parents=True)
    image, text = output / "screen.png", output / "frame.tsv"
    env.update(HOME=str(home), CFFIXED_USER_HOME=str(home), PREPDECK_CONTRAST=str(text),
               PREPDECK_MIDI="off")
    if name == "custom":
        env["PREPDECK_DATA"] = str(profile)
    if first:
        # The app generates and analyses its demo WAVs. Its screenshot fixtures create
        # playlists, a tag list, history and persisted playlist shortcuts and palette.
        env["PREPDECK_SHOT_VIEW"] = "playlists,taglist,histories,palette"
    with (output / "launch.log").open("wb") as log:
        subprocess.run([str(binary), "--screenshot", str(image)], cwd=home, env=env, timeout=180,
                       stdout=log, stderr=subprocess.STDOUT, check=True)
    with image.open("rb") as source:
        require(source.read(8) == b"\x89PNG\r\n\x1a\n", "Desktop launch did not render a PNG")
    return text.read_text(encoding="utf-8")


def _library(profile, marker, *, prepare=False):
    # Use normal SQLite WAL recovery after the screenshot process exits. Never
    # create an empty database when a profile was lost or the path changed.
    path = profile / "library.db"
    require(path.is_file() and not path.is_symlink(), "Recordbox did not open the expected library")
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db:
        db.execute("PRAGMA foreign_keys=ON")
        if prepare:
            # Distinguish saved user changes from a newly regenerated demo library.
            with db:
                db.execute("UPDATE tracks SET title=? || id, rating=4, comment='Set 日本', grid_locked=1",
                           (marker,))
                db.execute("INSERT INTO cues(track_id,kind,slot,start,comment) "
                           "SELECT min(id),0,-1,1.25,? FROM tracks", (marker,))
                db.execute("INSERT INTO playlist_tracks(playlist_id,track_id,seq) "
                           "SELECT playlist_id,track_id,99 FROM playlist_tracks ORDER BY seq LIMIT 1")
        require(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)] and
                not db.execute("PRAGMA foreign_key_check").fetchall(), "Recordbox library integrity failure")
        tracks = db.execute("SELECT id,path,title,rating,comment,grid_locked,bpm FROM tracks ORDER BY id").fetchall()
        require(len(tracks) >= 2 and all(row[2].startswith(marker) for row in tracks), "Missing saved track titles")
        for _, filename, *_ in tracks:
            audio = Path(filename).resolve(strict=True)
            require(audio.parent.samefile(profile / "Demo Tracks") and audio.stat().st_size > 44,
                    "Expected the app's own demo files")
        prefs = json.loads(db.execute("SELECT value FROM settings WHERE key='prefs'").fetchone()[0])
        require(not db.execute("SELECT 1 FROM settings WHERE key GLOB 'prefs_unreadable_*'").fetchone(),
                "Recordbox rejected the saved preferences")
        prefs = {k: prefs[k] for k in ("palette", "shortcuts", "palette_open", "shortcuts_open", "target_lufs",
                                       "wave_color", "quantize", "analysis_threads")}
        require(prefs["palette"][0] in prefs["shortcuts"] and prefs["palette_open"], "Missing saved workspace layout")
        result = {"tracks": tracks, "prefs": prefs}
        for table, order in (("playlists", "id"), ("playlist_tracks", "playlist_id,seq"),
                             ("cues", "id"), ("grids", "track_id"), ("tag_list", "seq"),
                             ("histories", "id"), ("history_entries", "id")):
            result[table] = db.execute(f"SELECT * FROM {table} ORDER BY {order}").fetchall()
            require(result[table], "Recordbox produced no " + table)
        require(any(row[2] == "Warm Up" and row[0] == prefs["palette"][0] for row in result["playlists"])
                and any(row[3] == 2 and row[5] for row in result["playlists"]), "Missing manual or smart playlist")
        require(len(result["playlist_tracks"]) > len(tracks), "Missing repeated playlist entry")
        # Use a stable representation across the two separate CI invocations.
        return json.loads(json.dumps(result))


def seed(binary: Path, root: Path):
    root = root.resolve(strict=True)
    require(sys.platform == "darwin" and not any(root.iterdir()), "Use an empty disposable Mac test directory")
    (root / "home").mkdir()
    libraries = {}
    for name, profile in _profiles(root).items():
        _launch(binary, root, name, profile, True)
        libraries[name] = _library(profile, "RB-" + name, prepare=True)
        (profile / "Set notes 日本.txt").write_text("Recordbox " + name, encoding="utf-8")
        print(f"Seeded {name} with {len(libraries[name]['tracks'])} tracks and {len(libraries[name]['grids'])} grids")
    state = {"libraries": libraries, "files": {k: _files(p) for k, p in _profiles(root).items()}}
    (root / "expected.json").write_text(json.dumps(state), encoding="utf-8")


def reopen(binary: Path, root: Path):
    root = root.resolve(strict=True)
    require(sys.platform == "darwin", "Use a disposable Mac test directory")
    state = json.loads((root / "expected.json").read_text(encoding="utf-8"))
    # Compare both profiles before starting the new app or opening SQLite.
    for name, profile in _profiles(root).items():
        files = _files(profile)
        require(files == state["files"][name], f"Homebrew changed {name} workspace files")
        print(f"Verified {name} workspace before first launch: all {len(files)} files byte-identical")
    for name, profile in _profiles(root).items():
        text = _launch(binary, root, name, profile, False)
        marker = "RB-" + name
        require(any(row[2] in text for row in state["libraries"][name]["tracks"]),
                f"Saved {name} track title was not rendered after upgrade")
        require(_library(profile, marker) == state["libraries"][name], f"{name} saved library or settings changed")
        after = _files(profile)
        for path, digest in state["files"][name].items():
            if path.startswith(("Demo Tracks/", "Set notes ")):
                require(after.get(path) == digest, "Recordbox changed saved media or notes")
        print(f"PASS Recordbox {name}: rendered saved title, tracks, WAVs, grids, cues, ordered playlists, "
              "history, tag list, layout, settings, user notes and SQLite integrity")
