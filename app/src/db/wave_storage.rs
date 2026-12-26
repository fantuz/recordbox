//! Schema 6. The two foreign keys identify exactly one current owner. Moving
//! that small row keeps both blobs in place. A permanent deletion cascades
//! through the owner to its payload, including expiry and ordinary track deletes.

use super::atomic_edit;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn initialize(db: &Connection, version: i64) -> Result<()> {
    if version < 6 {
        // A v5 app may already have the file open. Recompiling its cached
        // save, remove and restore statements must fail before they can
        // shadow or delete a v6 waveform. This is a metadata
        // rename only. Existing inline bytes stay on their original pages.
        if db.prepare("SELECT legacy_data FROM waves LIMIT 0").is_err() {
            db.execute_batch("ALTER TABLE waves RENAME COLUMN data TO legacy_data")?;
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS wave_owners(
                id INTEGER PRIMARY KEY,
                track_id INTEGER UNIQUE REFERENCES tracks(id) ON DELETE CASCADE,
                trash_id INTEGER UNIQUE REFERENCES trash(id) ON DELETE CASCADE,
                CHECK ((track_id IS NULL) != (trash_id IS NULL)));
             CREATE TABLE IF NOT EXISTS wave_payloads(
                id INTEGER PRIMARY KEY REFERENCES wave_owners(id) ON DELETE CASCADE,
                preview BLOB NOT NULL, data BLOB NOT NULL);",
        )?;
    }
    // Reject incompatible names during upgrade and missing v6 tables on
    // reopen. Recreating an empty owner table would strand existing bytes.
    db.prepare("SELECT legacy_data FROM waves LIMIT 0")?;
    db.prepare(
        "SELECT o.track_id,o.trash_id,p.preview,p.data FROM wave_owners o
                JOIN wave_payloads p ON p.id=o.id LIMIT 0",
    )?;
    // foreign_key_check cannot report a missing constraint. A purged
    // owner's row could follow a reused trash ID onto a different track.
    for (table, column, parent) in [
        ("wave_owners", "track_id", "tracks"),
        ("wave_owners", "trash_id", "trash"),
        ("wave_payloads", "id", "wave_owners"),
    ] {
        let cascade: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_list(?1)
             WHERE [from]=?2 AND [table]=?3 AND [to]='id' AND on_delete='CASCADE')",
            params![table, column, parent],
            |row| row.get(0),
        )?;
        ensure!(
            cascade,
            "Missing waveform cleanup constraint for {table}.{column}"
        );
    }
    Ok(())
}

fn new_owner(db: &Connection, track: i64) -> Result<i64> {
    let added = db
        .prepare_cached("INSERT INTO wave_owners(track_id) VALUES(?1)")?
        .execute([track])?;
    ensure!(added == 1, "Could not assign waveform to track {track}");
    Ok(db.last_insert_rowid())
}

fn refresh_preview(db: &Connection, track: i64) -> Result<()> {
    // The preview precedes the large detail blob, so reading it does not
    // traverse the detail pages. Only live tracks belong in the browser.
    let changed = db
        .prepare_cached(
            "INSERT OR REPLACE INTO wave_previews(track_id,preview)
             SELECT o.track_id,p.preview FROM wave_owners o JOIN wave_payloads p ON p.id=o.id
             WHERE o.track_id=?1",
        )?
        .execute([track])?;
    ensure!(changed == 1, "Missing waveform for track {track}");
    Ok(())
}

pub(super) fn save(db: &Connection, track: i64, data: &[u8], preview: &[u8]) -> Result<()> {
    atomic_edit(db, || {
        db.prepare_cached("DELETE FROM waves WHERE track_id=?1")?
            .execute([track])?;
        db.prepare_cached("DELETE FROM wave_owners WHERE track_id=?1")?
            .execute([track])?;
        let owner = new_owner(db, track)?;
        db.prepare_cached("INSERT INTO wave_payloads(id,preview,data) VALUES(?1,?2,?3)")?
            .execute(params![owner, preview, data])?;
        refresh_preview(db, track)
    })
}

/// The v5 FK deletes inline waves with their track. Adopt each legacy row
/// once on first removal instead of rewriting the entire library at startup.
/// The caller's savepoint covers the copy, ownership transfer and track delete.
pub(super) fn adopt_legacy(db: &Connection, track: i64) -> Result<()> {
    let inline: bool = db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM waves WHERE track_id=?1)")?
        .query_row([track], |r| r.get(0))?;
    if inline {
        let owner = new_owner(db, track)?;
        let copied = db.prepare_cached(
            "INSERT INTO wave_payloads(id,preview,data) SELECT ?1,preview,legacy_data FROM waves WHERE track_id=?2",
        )?.execute(params![owner, track])?;
        ensure!(copied == 1, "Missing legacy waveform for track {track}");
    }
    Ok(())
}

pub(super) fn remove(db: &Connection, track: i64, trash: i64) -> Result<()> {
    let owner: Option<i64> = db
        .prepare_cached("SELECT id FROM wave_owners WHERE track_id=?1")?
        .query_row([track], |r| r.get(0))
        .optional()?;
    if let Some(owner) = owner {
        let moved = db
            .prepare_cached(
                "UPDATE wave_owners SET track_id=NULL,trash_id=?1
                 WHERE id=?2 AND EXISTS(SELECT 1 FROM wave_payloads WHERE id=?2)",
            )?
            .execute([trash, owner])?;
        ensure!(moved == 1, "Could not retain waveform for track {track}");
    }
    Ok(())
}

pub(super) fn restore(db: &Connection, track: i64, trash: i64) -> Result<()> {
    let owner: Option<i64> = db
        .prepare_cached("SELECT id FROM wave_owners WHERE trash_id=?1")?
        .query_row([trash], |r| r.get(0))
        .optional()?;
    if let Some(owner) = owner {
        let moved = db
            .prepare_cached("UPDATE wave_owners SET track_id=?1,trash_id=NULL WHERE id=?2")?
            .execute([track, owner])?;
        ensure!(moved == 1, "Could not restore waveform for track {track}");
    } else {
        // An older Removed Tracks entry may still contain the bytes inline.
        // Keep an incomplete pair in Trash rather than silently discarding it.
        let inline: bool = db
            .prepare_cached(
                "SELECT wave IS NOT NULL OR preview IS NOT NULL FROM trash WHERE id=?1",
            )?
            .query_row([trash], |r| r.get(0))?;
        if !inline {
            return Ok(());
        }
        let owner = new_owner(db, track)?;
        db.prepare_cached(
            "INSERT INTO wave_payloads(id,preview,data) SELECT ?1,preview,wave FROM trash WHERE id=?2",
        )?.execute(params![owner, trash])?;
    }
    refresh_preview(db, track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::model::{Track, Waveform};

    fn add(db: &Db, path: &str) -> Result<i64> {
        db.insert_track(&Track {
            path: path.into(),
            ..Default::default()
        })
    }

    fn counts(db: &Db) -> Result<(i64, i64)> {
        let result = db.conn.query_row(
            "SELECT (SELECT count(*) FROM wave_owners), (SELECT count(*) FROM wave_payloads)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert!(!db.conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
        Ok(result)
    }

    #[test]
    fn remove_and_restore_never_rewrite_payloads_even_when_the_track_id_is_taken() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let id = add(&db, "song.wav")?;
        let waveform = Waveform {
            frames: vec![[17; 8]; 65_536],
        };
        let preview = vec![24u8; 3072];
        db.save_wave(id, &waveform, &preview)?;
        db.conn.execute_batch(
            "CREATE TRIGGER no_copy BEFORE INSERT ON wave_payloads BEGIN SELECT RAISE(ABORT, 'copy'); END;
             CREATE TRIGGER no_edit BEFORE UPDATE ON wave_payloads BEGIN SELECT RAISE(ABORT, 'edit'); END;
             CREATE TRIGGER no_drop BEFORE DELETE ON wave_payloads BEGIN SELECT RAISE(ABORT, 'drop'); END;",
        )?;
        db.trash_track(id)?;
        let trash = db.trash_list()?[0].0;
        assert_eq!(db.conn.last_insert_rowid(), trash);
        assert!(!db.has_wave(id)? && db.wave(id).is_none() && db.previews()?.is_empty());
        assert_eq!(counts(&db)?, (1, 1));
        drop(db);
        let db = Db::open(&path)?;
        db.conn.execute(
            "INSERT INTO tracks(id,path) VALUES(?1,'different.wav')",
            [id],
        )?;
        let restored = db.restore_trash(trash)?.expect("restored under a fresh ID");
        assert_ne!(restored, id);
        assert!(!db.has_wave(id)?);
        assert_eq!(db.wave(restored).unwrap().frames, waveform.frames);
        assert_eq!(db.previews()?.get(&restored), Some(&preview));
        assert_eq!(counts(&db)?, (1, 1));
        Ok(())
    }

    #[test]
    fn rollback_preserves_bytes_and_purge_reclaims_only_selected_payloads() -> Result<()> {
        let db = Db::open(std::path::Path::new(":memory:"))?;
        let a = add(&db, "a.wav")?;
        let b = add(&db, "b.wav")?;
        let wave = Waveform {
            frames: vec![[7; 8]; 8],
        };
        db.save_wave(a, &wave, &[1])?;
        db.save_wave(b, &wave, &[2])?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER refused BEFORE INSERT ON wave_payloads BEGIN SELECT RAISE(ABORT, 'refused'); END;
             CREATE TEMP TRIGGER ignored BEFORE UPDATE ON wave_owners BEGIN SELECT RAISE(IGNORE); END;",
        )?;
        assert!(db.save_wave(a, &Waveform::default(), &[3]).is_err());
        assert!(db.trash_track(a).is_err());
        assert!(db.trash_list()?.is_empty());
        assert_eq!(db.wave(a).unwrap().frames, wave.frames);
        assert_eq!(db.previews()?[&a], [1]);
        db.conn
            .execute_batch("DROP TRIGGER refused; DROP TRIGGER ignored;")?;
        db.save_wave(a, &wave, &[3])?;
        assert_eq!(counts(&db)?, (2, 2));
        db.trash_track(a)?;
        db.conn.execute("UPDATE trash SET removed_at=1", [])?;
        db.trash_track(b)?;
        assert_eq!(db.purge_trash(Some(2))?, 1);
        assert_eq!(counts(&db)?, (1, 1));
        let trash = db.trash_list()?[0].0;
        assert_eq!(db.restore_trash(trash)?, Some(b));
        assert_eq!(db.previews()?[&b], [2]);
        db.trash_track(b)?;
        let reviewed = db.trash_list()?;
        db.forget_removed(&reviewed, &[reviewed[0].0].into_iter().collect())?;
        assert_eq!(counts(&db)?, (0, 0));
        Ok(())
    }

    #[test]
    fn incompatible_table_rolls_back_the_version_six_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let id = add(&db, "before.wav")?;
        db.conn
            .execute("INSERT INTO waves VALUES(?1,x'02',x'04')", [id])?;
        db.conn.execute_batch(
            "ALTER TABLE waves RENAME COLUMN legacy_data TO data;
             DROP TABLE wave_payloads; DROP TABLE wave_owners;
             CREATE TABLE wave_payloads(unrelated INTEGER); PRAGMA user_version=5;",
        )?;
        drop(db);
        assert!(Db::open(&path).is_err());
        let old = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            5
        );
        assert!(!old
            .prepare("SELECT 1 FROM sqlite_master WHERE name='wave_owners'")?
            .exists([])?);
        assert!(old
            .prepare("SELECT 1 FROM waves WHERE data=x'02' AND preview=x'04'")?
            .exists([])?);
        Ok(())
    }

    #[test]
    fn matching_column_names_cannot_hide_missing_waveform_cascades() -> Result<()> {
        for version in [5, 6] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("library.db");
            let db = Db::open(&path)?;
            db.conn.execute_batch(
                "DROP TABLE wave_payloads; DROP TABLE wave_owners;
                 CREATE TABLE wave_owners(id INTEGER PRIMARY KEY, track_id INTEGER UNIQUE, trash_id INTEGER UNIQUE);
                 CREATE TABLE wave_payloads(id INTEGER PRIMARY KEY REFERENCES wave_owners(id) ON DELETE CASCADE,
                     preview BLOB NOT NULL, data BLOB NOT NULL);",
            )?;
            if version == 5 {
                db.conn.execute_batch(
                    "ALTER TABLE waves RENAME COLUMN legacy_data TO data; PRAGMA user_version=5;",
                )?;
            }
            assert!(!db.conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
            drop(db);
            assert!(Db::open(&path).is_err());
            let old =
                Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            assert_eq!(
                old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                version
            );
            if version == 5 {
                old.prepare("SELECT data FROM waves")?;
            }
        }
        Ok(())
    }

    #[test]
    fn an_already_open_version_five_connection_cannot_shadow_or_discard_a_payload() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let old = Db::open(&path)?;
        let id = add(&old, "live.wav")?;
        old.conn.execute_batch(
            "ALTER TABLE waves RENAME COLUMN legacy_data TO data;
             DROP TABLE wave_payloads; DROP TABLE wave_owners; PRAGMA user_version=5",
        )?;
        let writes = [
            "INSERT OR REPLACE INTO waves(track_id,data,preview) VALUES(?1,x'00',x'01')",
            "INSERT INTO trash(track_id,path,title,artist,removed_at,json,wave,preview)
             SELECT ?1,'live.wav','','',0,'{}',w.data,w.preview
             FROM (SELECT ?1 AS track_id) input LEFT JOIN waves w USING(track_id)",
            "INSERT OR REPLACE INTO waves(track_id,data,preview)
             SELECT ?1,wave,preview FROM trash WHERE wave IS NOT NULL AND preview IS NOT NULL",
        ];
        for sql in writes {
            drop(old.conn.prepare_cached(sql)?);
        }
        let db = Db::open(&path)?;
        db.save_wave(id, &Waveform::default(), &[9])?;
        for sql in writes {
            assert!(old
                .conn
                .prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute([id]))
                .is_err());
        }
        assert!(db.trash_list()?.is_empty());
        assert_eq!(counts(&db)?, (1, 1));
        assert_eq!(db.previews()?[&id], [9]);
        Ok(())
    }

    #[test]
    fn version_five_backup_keeps_inline_waveforms_until_their_first_move() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let active = add(&db, "live.wav")?;
        let removed = add(&db, "removed.wav")?;
        db.trash_track(removed)?;
        let trash = db.trash_list()?[0].0;
        let wave = Waveform {
            frames: vec![[99; 8]; 256],
        };
        db.conn.execute(
            "INSERT INTO waves VALUES(?1,?2,x'01')",
            params![active, wave.to_bytes()],
        )?;
        db.conn
            .execute("UPDATE trash SET wave=?1,preview=x'02'", [wave.to_bytes()])?;
        db.conn.execute_batch(
            "ALTER TABLE waves RENAME COLUMN legacy_data TO data;
             DROP TABLE wave_payloads; DROP TABLE wave_owners; PRAGMA user_version=5",
        )?;
        drop(db);
        let db = Db::open(&path)?;
        assert_eq!(counts(&db)?, (0, 0));
        assert_eq!(db.wave(active).unwrap().frames, wave.frames);
        assert_eq!(db.restore_trash(trash)?, Some(removed));
        assert_eq!(db.wave(removed).unwrap().frames, wave.frames);
        db.trash_track(active)?;
        assert_eq!(db.restore_trash(db.trash_list()?[0].0)?, Some(active));
        assert_eq!(counts(&db)?, (2, 2));
        assert_eq!(db.previews()?[&active], [1]);
        assert_eq!(db.previews()?[&removed], [2]);
        let backup = std::fs::read_dir(dir.path())?
            .flatten()
            .find(|f| f.file_name().to_string_lossy().starts_with("library.v5-"))
            .expect("upgrade backup");
        let old =
            Connection::open_with_flags(backup.path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            5
        );
        assert_eq!(
            old.query_row("SELECT data FROM waves", [], |r| r.get::<_, Vec<u8>>(0))?,
            wave.to_bytes()
        );
        assert_eq!(
            old.query_row("SELECT wave FROM trash", [], |r| r.get::<_, Vec<u8>>(0))?,
            wave.to_bytes()
        );
        Ok(())
    }
}
