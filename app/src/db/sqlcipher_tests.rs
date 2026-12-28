//! Synthetic compatibility checks for the bundled SQLite/SQLCipher engine.
use rusqlite::{backup::Backup, Connection, OpenFlags};
use std::time::Duration;

const TEST_KEY: &str = "generated test data, never a user credential";

fn key(conn: &Connection, value: &str) -> rusqlite::Result<()> {
    conn.pragma_update(None, "key", value)?;
    conn.pragma_update(None, "cipher_compatibility", 4)
}

#[test]
fn bundled_engine_contains_the_sqlite_wal_fix_and_sqlcipher() -> rusqlite::Result<()> {
    // RUSTSEC-2026-0459: the bundled-sqlcipher feature needs its own fixed engine,
    // even when cargo-audit considers the libsqlite3-sys package version patched.
    assert!(rusqlite::version_number() >= 3_054_000);
    let conn = Connection::open_in_memory()?;
    let cipher_version: String = conn.query_row("PRAGMA cipher_version", [], |row| row.get(0))?;
    assert!(!cipher_version.is_empty());
    Ok(())
}

#[test]
fn mixed_path_index_supports_untrusted_schema_and_indexed_lookups() -> rusqlite::Result<()> {
    let conn = Connection::open_in_memory()?;
    key(&conn, TEST_KEY)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    conn.execute_batch("CREATE TABLE tracks(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL);")?;
    conn.execute("INSERT INTO tracks VALUES(1,?1)", [r"d:\Music/files/x.wav"])?;
    conn.execute_batch(super::MIXED_PATH_INDEX)?;
    conn.execute("INSERT INTO tracks VALUES(2,?1)", [r"d:\Music\files/y.wav"])?;
    let args = [
        "D:/Music/files/x.wav",
        "d:/Music/files/x.wav",
        "/D:/Music/files/x.wav",
        "/d:/Music/files/x.wav",
    ];
    let plan = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", super::MIXED_PATH_LOOKUP))?
        .query_map(args, |row| row.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        plan.iter()
            .any(|s| s.contains("SEARCH") && s.contains("tracks_mixed_path")),
        "{plan:?}"
    );
    let lookup = || conn.query_row(super::MIXED_PATH_LOOKUP, args, |r| r.get::<_, i64>(0));
    assert_eq!(lookup()?, 1);
    conn.execute(
        "UPDATE tracks SET path=?1 WHERE id=1",
        [r"d:\Music\files\x.wav"],
    )?;
    assert!(matches!(
        lookup(),
        Err(rusqlite::Error::QueryReturnedNoRows)
    ));
    Ok(())
}

#[test]
fn mixed_legacy_drive_and_unc_rows_are_found_before_import_or_relink() -> anyhow::Result<()> {
    use super::Db;
    use crate::model::Track;
    let item = |path: &str| Track {
        path: path.into(),
        ..Default::default()
    };
    for (stored, xml, desktop, second, malformed) in [
        (
            r"d:\Music/Straße/x.wav",
            "file://localhost/D:/Music/Stra%C3%9Fe/x.wav",
            "D:/Music/Straße/x.wav",
            r"/D:\Music\Straße\x.wav",
            r"\D:/Music/Straße/x.wav",
        ),
        (
            r"//NAS/Music\Straße/x.wav",
            "file://NAS/Music/Stra%C3%9Fe/x.wav",
            "//NAS/Music/Straße/x.wav",
            r"\\NAS\Music/Straße\x.wav",
            r"/\NAS/Music/Straße/x.wav",
        ),
    ] {
        let db = Db::open(std::path::Path::new(":memory:"))?;
        let seed = |path: &str| db.insert_track_for_platform(&item(path), false);
        let find = |path: &str| db.track_by_path_for_platform(path, true);
        let xml = crate::importer::decode_location(xml);
        let invalid = seed(malformed)?;
        assert_eq!(find(desktop)?, None);
        assert_eq!(find(malformed)?, Some(invalid));
        let first = seed(stored)?;
        assert_eq!(find(&xml)?, Some(first));
        assert_eq!(find(desktop)?, Some(first));
        assert_eq!(db.track_by_path_for_platform(desktop, false)?, None);
        assert_eq!(find(&desktop.replace("Straße", "STRASSE"))?, None);
        assert!(db.insert_track_for_platform(&item(&xml), true).is_err());
        assert!(db
            .set_track_path_for_platform(invalid, desktop, true)
            .is_err());
        db.set_track_path_for_platform(first, second, true)?;
        assert_eq!(find(desktop)?, Some(first));
        let other = seed(stored)?;
        assert_eq!(find(second)?, Some(first));
        assert_eq!(find(stored)?, Some(other));
        assert!(find(desktop).is_err());
        assert!(db.set_track_path_for_platform(first, &xml, true).is_err());
        assert_eq!(db.track(first).unwrap().path, second);
        assert_eq!(db.track(other).unwrap().path, stored);
        assert_eq!(db.track(invalid).unwrap().path, malformed);
    }
    Ok(())
}

#[test]
fn encrypted_wal_reads_backup_reopen_and_wrong_key() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("encrypted.db");
    let writer = Connection::open(&path)?;
    key(&writer, TEST_KEY)?;
    writer.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
         CREATE TABLE tracks(id INTEGER PRIMARY KEY, title TEXT NOT NULL);
         INSERT INTO tracks VALUES(1, 'Synthetic \u{266b} track');",
    )?;
    let journal: String = writer.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    assert_eq!(journal, "wal");
    assert!(std::fs::metadata(dir.path().join("encrypted.db-wal"))?.len() > 0);
    assert_ne!(&std::fs::read(&path)?[..16], b"SQLite format 3\0");

    // A second connection must see committed rows that still reside in the WAL.
    let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    key(&reader, TEST_KEY)?;
    let title: String =
        reader.query_row("SELECT title FROM tracks WHERE id=1", [], |row| row.get(0))?;
    assert_eq!(title, "Synthetic \u{266b} track");
    assert!(Connection::open(&path)?
        .query_row("SELECT title FROM tracks", [], |row| row
            .get::<_, String>(0))
        .is_err());
    let wrong_key = Connection::open(&path)?;
    key(&wrong_key, "a different generated key")?;
    assert!(wrong_key
        .query_row("SELECT title FROM tracks", [], |row| row
            .get::<_, String>(0))
        .is_err());
    drop(wrong_key);

    let backup_path = dir.path().join("encrypted-backup.db");
    let mut destination = Connection::open(&backup_path)?;
    key(&destination, TEST_KEY)?;
    {
        let backup = Backup::new(&reader, &mut destination)?;
        backup.run_to_completion(5, Duration::from_millis(1), None)?;
    }
    drop(destination);
    drop(reader);
    writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    drop(writer);
    for file in [&path, &backup_path] {
        let reopened = Connection::open(file)?;
        key(&reopened, TEST_KEY)?;
        assert_eq!(
            reopened.query_row("SELECT title FROM tracks WHERE id=1", [], |row| row
                .get::<_, String>(0))?,
            title
        );
        assert_eq!(
            reopened.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))?,
            "ok"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn unicode_alias_requires_file_identity_before_reusing_a_track() -> anyhow::Result<()> {
    use crate::model::Track;
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let db = super::Db::open(&root.join("library.db"))?;
    let composed = root.join("Caf\u{e9}.wav");
    let decomposed = root.join("Cafe\u{301}.wav");
    let name = composed.to_str().unwrap();
    let alias = decomposed.to_str().unwrap();
    let id = db.insert_track(&Track {
        path: name.into(),
        ..Default::default()
    })?;
    assert_eq!(db.mac_spelling(alias)?, None);
    std::fs::write(&composed, b"fixture")?;
    if !decomposed.exists() {
        std::fs::write(&decomposed, b"fixture")?;
        assert_eq!(
            db.mac_spelling(alias)?,
            None,
            "equal bytes in a different file"
        );
        std::fs::remove_file(&decomposed)?;
        std::fs::hard_link(&composed, &decomposed)?;
    }
    assert_eq!(db.mac_spelling(alias)?, Some(id));
    assert_eq!(db.mac_spelling(&alias.to_uppercase())?, None);
    #[cfg(target_os = "macos")]
    {
        let xml = format!("file://localhost{}/Cafe%CC%81.wav", root.display());
        let decoded = crate::importer::decode_location(&xml);
        assert_eq!(db.track_by_path_checked(&decoded)?, Some(id));
        assert_eq!(db.track_at_path(alias)?.unwrap().id, id);
        assert!(db
            .insert_track(&Track {
                path: decoded,
                ..Default::default()
            })
            .is_err());
        assert_eq!(db.all_tracks()?.len(), 1);
    }
    Ok(())
}
