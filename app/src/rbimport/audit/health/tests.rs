use super::*;
use crate::rbimport::audit::locations::Class;
use crate::rbimport::{MASTER_DB_KEY, REQUIRED_SCHEMA};
use std::path::PathBuf;

struct Fixture {
    // Keeps the WAL and its index: closing the last connection checkpoints them away.
    _db: Connection,
    _root: tempfile::TempDir,
    source: PathBuf,
    share: PathBuf,
    mirror: PathBuf,
    song: PathBuf,
}

impl Fixture {
    fn files(&self) -> [Vec<u8>; 3] {
        ["master.db", "master.db-wal", "master.db-shm"]
            .map(|name| std::fs::read(self.source.join(name)).unwrap())
    }
}

/// A synthetic library in WAL mode, encrypted as rekordbox's or plain. Its
/// last rows are in the WAL, so a reader that ignored it would miss them.
fn library(encrypted: bool) -> Result<Fixture> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let source = dir.join("desktop");
    let share = source.join("share");
    let music = dir.join("music");
    let mirror = dir.join("mirror");
    for d in [
        share.join("PIONEER").join("USBANLZ").join("aa"),
        music.clone(),
        mirror.join("Sets"),
    ] {
        std::fs::create_dir_all(d)?;
    }
    let song = music.join("song.wav");
    std::fs::write(&song, b"song")?;
    std::fs::write(mirror.join("Sets").join("moved.wav"), b"moved!")?;
    std::fs::write(
        share
            .join("PIONEER")
            .join("USBANLZ")
            .join("aa")
            .join("ANLZ0000.DAT"),
        b"analysis",
    )?;
    let db = Connection::open(source.join("master.db"))?;
    if encrypted {
        db.pragma_update(None, "key", MASTER_DB_KEY)?;
    }
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
    for (table, cols) in REQUIRED_SCHEMA {
        db.execute(&format!("CREATE TABLE {table} ({})", cols.join(", ")), [])?;
    }
    db.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath;
         ALTER TABLE djmdContent ADD COLUMN FileSize;
         ALTER TABLE djmdContent ADD COLUMN ServiceID;
         ALTER TABLE djmdContent ADD COLUMN DeviceID;
         ALTER TABLE djmdContent ADD COLUMN MasterDBID;
         ALTER TABLE djmdContent ADD COLUMN Length;
         ALTER TABLE djmdContent ADD COLUMN Title;
         ALTER TABLE djmdContent ADD COLUMN created_at;
         CREATE INDEX djmd_content_rb_local_deleted ON djmdContent(rb_local_deleted);
         CREATE INDEX djmd_content_folder ON djmdContent(FolderPath);
         CREATE TABLE djmdProperty(DBID, DeviceID);
         INSERT INTO djmdProperty VALUES (100, 1);
         CREATE TABLE djmdDevice(ID, Name, rb_local_deleted);
         INSERT INTO djmdDevice VALUES (1, 'Studio', 0), (2, 'Laptop', NULL), (3, 'Gone', 1);
         CREATE TABLE djmdSongSampler(ContentID, rb_local_deleted);
         INSERT INTO djmdSongSampler VALUES (1, 0);
         CREATE TABLE agentRegistry(registry_id VARCHAR(255) PRIMARY KEY, id_1 VARCHAR(255),
            id_2 VARCHAR(255), int_1 INTEGER, int_2 INTEGER, str_1 VARCHAR(255),
            str_2 VARCHAR(255), date_1 DATETIME, date_2 DATETIME, text_1 TEXT, text_2 TEXT,
            created_at DATETIME, updated_at DATETIME);
         INSERT INTO agentRegistry VALUES ('agentCredentials', 'secret-never-read',
            'secret-never-read', 7, 8, 'secret-never-read', 'secret-never-read',
            'secret-never-read', 'secret-never-read', 'secret-never-read', 'secret-never-read',
            'secret-never-read', 'secret-never-read');
         INSERT INTO agentRegistry(registry_id, int_1, date_1) VALUES
            ('lastSyncTime', NULL, '2026-12-13 10:00:00'),
            ('lastUpdateCount', 500, NULL), ('localUpdateCount', 900, NULL);
         WITH RECURSIVE n(i) AS (VALUES(1000) UNION ALL SELECT i+1 FROM n WHERE i < 1119)
         INSERT INTO djmdContent(ID, FolderPath, rb_local_deleted) SELECT i, '/removed/' || i, 1 FROM n;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    let song_path = song.to_string_lossy().into_owned();
    let gone = music.join("gone.wav").to_string_lossy().into_owned();
    let other = music.join("other.wav").to_string_lossy().into_owned();
    db.execute(
        "INSERT INTO djmdContent(ID, FolderPath, OrgFolderPath, FileSize, ServiceID, DeviceID,
            MasterDBID, AnalysisDataPath, FileType, Length, Title, created_at, rb_local_deleted) VALUES
         (1, ?1, NULL, 4, 0, 1, 100, '/PIONEER/USBANLZ/aa/ANLZ0000.DAT', 11, 200, 'Song', '2024-01-01', 0),
         (2, ?2, NULL, 4, 0, 1, 100, '/PIONEER/USBANLZ/bb/ANLZ0000.DAT', 0, NULL, 'Gone', '2024-01-01', NULL),
         (3, ?3, NULL, 4, 0, 2, 100, '', 11, 100, 'Other', '2024-01-01', 0),
         (4, '/old/Sets/moved.wav', NULL, 6, 0, 1, 100, NULL, 11, 100, 'Moved', '2024-01-01', 0),
         (5, '/contents_100/artist/album/song.wav', ?1, 4, 2, 1, 100, NULL, 11, 100, 'Song', '2023-01-01', 0),
         (6, '/contents_100/artist/album/lost.wav', '/nowhere/lost.wav', 4, 2, 1, 100, NULL, 11, 100, 'Lost', '2024-01-01', 0),
         (7, '/Contents/Loopmasters/UnknownAlbum/Demo Track 1.mp3', NULL, 0, 0, 1, 100, NULL, 1, 100, 'Demo', '2024-01-01', 0),
         (8, ?1, NULL, 4, 0, 1, 100, NULL, 11, 100, 'Removed', '2024-01-01', 1),
         (9, '/captures/drums.rbsc', NULL, 4, 0, 1, 100, NULL, 64, NULL, 'Capture', '2024-01-01', 0)",
        [&song_path, &gone, &other],
    )?;
    Ok(Fixture {
        _db: db,
        _root: root,
        source,
        share,
        mirror,
        song,
    })
}

#[test]
fn a_wal_library_reports_health_and_locations_without_changing_a_byte() -> Result<()> {
    for encrypted in [true, false] {
        let fx = library(encrypted)?;
        let before = fx.files();
        assert!(!before[1].is_empty(), "rows wait in the WAL");
        let remaps = [Remap::parse("/old", fx.mirror.clone())?];
        let report = inspect(&fx.source, &fx.share, None, &remaps, &Progress::default())?;
        assert_eq!(fx.files(), before, "the source library is never written");

        let db = &report.database;
        assert_eq!(db.encrypted, encrypted);
        assert_eq!(db.file_bytes, before[0].len() as u64);
        assert_eq!(db.wal_bytes, before[1].len() as u64);
        assert_eq!(db.quick_check, "ok");
        assert!(
            db.integrity_time > Duration::ZERO,
            "the cold check is timed"
        );
        assert!(db.page_size >= 512 && db.pages > 0);
        assert_eq!(db.reclaimable(), db.free_pages * db.page_size);
        match &db.cipher {
            Some(cipher) => {
                assert!(encrypted);
                // SQLCipher 4's settings, which rekordbox 6 and 7 use.
                let settings = [
                    &cipher.page_size,
                    &cipher.kdf,
                    &cipher.kdf_iter,
                    &cipher.hmac,
                ];
                assert_eq!(
                    settings.map(|s| s.trim().to_ascii_uppercase()),
                    ["4096", "PBKDF2_HMAC_SHA512", "256000", "HMAC_SHA512"]
                );
            }
            None => assert!(!encrypted),
        }
        let stats = &db.statistics;
        assert!(stats.tables.is_empty() && stats.described == 0 && stats.targeted == 0);
        assert_eq!(
            stats.flag_indexes,
            ["djmdContent.djmd_content_rb_local_deleted"]
        );
        assert_eq!(stats.described_flags, 0);

        let sync = &report.sync;
        assert_eq!(sync.uploads, Uploads::Pending(0));
        assert_eq!(
            sync.evidence.last_sync.as_deref(),
            Some("2026-12-13 10:00:00")
        );
        assert_eq!(
            (sync.evidence.received, sync.evidence.local),
            (Some(500), Some(900))
        );
        assert_eq!(sync.evidence.devices, ["Studio (1)", "Laptop (2)"]);
        assert_eq!(sync.services, [("0".to_string(), 6), ("2".to_string(), 2)]);
        assert_eq!(
            sync.owners,
            [
                Owner {
                    device: "1".into(),
                    name: Some("Studio".into()),
                    entries: 7,
                    this_device: true
                },
                Owner {
                    device: "2".into(),
                    name: Some("Laptop".into()),
                    entries: 1,
                    this_device: false
                },
            ]
        );
        assert_eq!(sync.removed, 121);

        assert_eq!(
            report.analysis,
            Analysis {
                not_analysed: 5,
                missing_files: 1,
                not_read: 1
            }
        );

        let audit = &report.locations;
        let class = |id: &str| {
            audit
                .rows
                .iter()
                .find(|r| r.entry.id == id)
                .map(|r| r.class)
        };
        assert_eq!(class("1"), Some(Class::Present));
        assert_eq!(class("2"), Some(Class::Missing));
        assert_eq!(class("3"), Some(Class::OtherComputer));
        assert_eq!(class("4"), Some(Class::Relocatable));
        assert_eq!(class("5"), Some(Class::CloudTwin));
        assert_eq!(class("6"), Some(Class::CloudOnly));
        assert_eq!(class("7"), Some(Class::Bundled));
        assert_eq!(class("8"), None, "tombstones are left out");
        assert_eq!(audit.rows.len(), 8);
        let moved = audit.rows.iter().find(|r| r.entry.id == "4").unwrap();
        assert_eq!(
            moved.found.as_deref().map(PathBuf::from),
            Some(fx.mirror.join("Sets").join("moved.wav"))
        );
        let song = audit.rows.iter().find(|r| r.entry.id == "1").unwrap();
        assert!(song.sampler_slot && song.twin.as_deref() == Some("5"));
        let upload = audit.rows.iter().find(|r| r.entry.id == "5").unwrap();
        assert!(!upload.sampler_slot);
        assert_eq!(
            upload.sampler_match,
            Some(locations::SamplerMatch::SharedPath)
        );
        assert_eq!(song.entry.path, fx.song.to_string_lossy());
        assert_eq!(audit.twins.cloud_older, 1);
        assert!(audit
            .rows
            .iter()
            .any(|r| r.entry.id == "9" && r.sampler_capture));

        let json = locations::to_json(audit, &audit.rows)?;
        for text in [format!("{report:?}"), json, locations::to_csv(&audit.rows)] {
            assert!(!text.contains("secret-never-read"));
        }
    }
    Ok(())
}

#[test]
fn pending_rows_include_tombstones_but_exclude_the_credential_table() -> Result<()> {
    let fx = library(true)?;
    fx._db.execute_batch(
        "CREATE TABLE changes(usn INTEGER, rb_local_deleted INTEGER);
         INSERT INTO changes VALUES (500,0), (501,1), (NULL,0);
         CREATE TABLE more_changes(usn INTEGER);
         INSERT INTO more_changes VALUES (502);
         ALTER TABLE agentRegistry ADD COLUMN usn INTEGER;
         UPDATE agentRegistry SET usn=999 WHERE registry_id='agentCredentials';",
    )?;
    let before = fx.files();
    let report = inspect(&fx.source, &fx.share, None, &[], &Progress::default())?;
    assert_eq!(report.sync.uploads, Uploads::Pending(2));
    assert!(!format!("{:?}", report.sync).contains("secret-never-read"));
    assert_eq!(fx.files(), before);
    Ok(())
}

#[test]
fn a_missing_sync_counter_is_distinct_from_no_sync_and_zero_pending_rows() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE djmdContent(FolderPath, rb_local_deleted, ServiceID, usn);
         INSERT INTO djmdContent VALUES ('/local/song.wav',0,0,NULL);
         CREATE TABLE agentRegistry(registry_id, int_1, date_1);",
    )?;
    let uploads = || sync(&c, Evidence::read(&c)).map(|s| s.uploads);
    assert_eq!(uploads()?, Uploads::NotRecorded);
    c.execute_batch("UPDATE djmdContent SET ServiceID=2")?;
    assert_eq!(uploads()?, Uploads::Unknown);
    c.execute_batch("UPDATE djmdContent SET ServiceID=0, usn=7")?;
    assert_eq!(uploads()?, Uploads::Unknown);
    c.execute_batch("INSERT INTO agentRegistry VALUES ('lastUpdateCount','broken',NULL)")?;
    assert_eq!(uploads()?, Uploads::Unknown);
    c.execute_batch("UPDATE agentRegistry SET int_1=7")?;
    assert_eq!(uploads()?, Uploads::Pending(0));
    c.execute_batch("UPDATE agentRegistry SET int_1=6")?;
    assert_eq!(uploads()?, Uploads::Pending(1));
    Ok(())
}

#[test]
fn statistics_are_reported_as_recorded_and_flags_are_measured() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE djmdContent (ID, FolderPath, UUID, rb_local_deleted);
         CREATE INDEX djmd_content_rb_local_deleted ON djmdContent(rb_local_deleted);
         CREATE INDEX djmd_content__u_u_i_d ON djmdContent(UUID);
         CREATE INDEX by_expression ON djmdContent(lower(FolderPath));
         CREATE TABLE agentRegistry (secret);
         CREATE INDEX private_index ON agentRegistry(secret);
         CREATE TABLE small (flag);
         CREATE INDEX small_flag ON small(flag);
         INSERT INTO small VALUES (0), (1);
         WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<120)
         INSERT INTO djmdContent SELECT n, '/songs/' || n, 'uuid-' || n, n % 2 FROM t;",
    )?;
    let before = statistics(&c)?;
    assert!(before.tables.is_empty());
    assert_eq!(
        (before.described, before.described_flags, before.targeted),
        (0, 0, 0)
    );
    assert_eq!(
        before.flag_indexes,
        ["djmdContent.djmd_content_rb_local_deleted"]
    );
    c.execute_batch("ANALYZE;")?;
    let after = statistics(&c)?;
    assert!(
        after.tables.iter().any(|t| t == "sqlite_stat1"),
        "{after:?}"
    );
    assert_eq!(before.index_rows.len(), 4);
    assert!(before
        .index_rows
        .iter()
        .all(|r| r.starts_with("sqlite_stat1 absent")));
    assert_eq!(after.described, 4);
    assert_eq!(after.index_rows.len(), 4);
    assert!(after
        .index_rows
        .iter()
        .all(|r| r.starts_with("sqlite_stat1 present")));
    assert!(after
        .index_rows
        .iter()
        .any(|r| r.ends_with("djmd_content_rb_local_deleted · flag index")));
    assert!(!after.index_rows.iter().any(|r| r.contains("private_index")));
    c.execute_batch("DELETE FROM sqlite_stat1 WHERE idx='djmd_content_rb_local_deleted';")?;
    let removed = statistics(&c)?;
    assert_eq!(
        (removed.described, removed.described_flags, removed.targeted),
        (3, 0, 1)
    );
    assert!(removed.index_rows.iter().any(
        |r| r == "sqlite_stat1 absent · djmdContent.djmd_content_rb_local_deleted · flag index"
    ));
    assert_eq!(after.flag_indexes, before.flag_indexes);
    assert_eq!((after.described_flags, after.targeted), (1, 2));
    Ok(())
}

#[test]
fn targeted_coverage_requires_the_current_table_and_index() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE djmdContent (UUID, rb_local_deleted);
         CREATE INDEX djmd_content__u_u_i_d ON djmdContent(UUID);
         CREATE INDEX djmd_content_rb_local_deleted ON djmdContent(rb_local_deleted);
         INSERT INTO djmdContent VALUES ('one', 0);
         ANALYZE;
         UPDATE sqlite_stat1 SET tbl='retired_table' WHERE idx='djmd_content__u_u_i_d';
         INSERT INTO sqlite_stat1 (tbl, idx, stat)
         VALUES ('missing_table', 'content_file_rb_local_deleted', '1 1');",
    )?;
    let report = statistics(&c)?;
    assert_eq!((report.described, report.targeted), (1, 1));
    assert_eq!(report.index_rows.len(), 2);
    // The check only reads the snapshot. It must not repair the stale rows.
    assert_eq!(page_counter(&c, "SELECT count(*) FROM sqlite_stat1")?, 3);
    Ok(())
}

#[test]
fn flag_threshold_ignores_nulls_and_stops_after_twenty_distinct_values() -> Result<()> {
    let c = Connection::open_in_memory()?;
    c.execute_batch(
        "CREATE TABLE flags (kind);
         CREATE INDEX by_kind ON flags(kind);
         WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<100)
         INSERT INTO flags SELECT CASE WHEN n<=20 THEN n END FROM t;",
    )?;
    assert_eq!(statistics(&c)?.flag_indexes, ["flags.by_kind"]);
    c.execute_batch("INSERT INTO flags VALUES (21);")?;
    assert!(statistics(&c)?.flag_indexes.is_empty());
    Ok(())
}

#[test]
fn page_counters_accept_sqlite_integers_and_sqlcipher_text() -> Result<()> {
    let c = Connection::open_in_memory()?;
    assert_eq!(page_counter(&c, "SELECT '4096'")?, 4096);
    assert_eq!(page_counter(&c, "SELECT 0")?, 0);
    for sql in [
        "SELECT -1",
        "SELECT '-1'",
        "SELECT NULL",
        "SELECT 'unknown'",
    ] {
        assert!(page_counter(&c, sql).is_err());
    }
    Ok(())
}

#[test]
fn a_folder_to_look_under_that_is_gone_stops_the_check_with_its_name() -> Result<()> {
    let fx = library(true)?;
    let before = fx.files();
    let remaps = [Remap::parse("/old", fx.mirror.join("unplugged"))?];
    let error = inspect(&fx.source, &fx.share, None, &remaps, &Progress::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(locations::text::REMAP_UNAVAILABLE) && error.contains("/old"),
        "{error}"
    );
    assert_eq!(fx.files(), before);
    Ok(())
}

#[test]
fn a_cancelled_check_ends_without_a_report_and_leaves_the_library_alone() -> Result<()> {
    let fx = library(true)?;
    let before = fx.files();
    let progress = Progress::default();
    progress.cancel();
    let error = inspect(&fx.source, &fx.share, None, &[], &progress)
        .unwrap_err()
        .to_string();
    assert!(error.contains(locations::text::CANCELLED), "{error}");
    assert_eq!(fx.files(), before);
    Ok(())
}
