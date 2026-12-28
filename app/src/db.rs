//! The app's own private library database (SQLite in ~/Library/Application Support/Recordbox).
//! It never opens or writes rekordbox's library, and never writes to audio files.

use crate::audio::{mp3_timeline, Mp3Timeline};
use crate::model::*;
use crate::smart::SmartRule;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
pub(crate) mod desktop_timings;
mod track_ids;
mod wave_storage;
pub(crate) use track_ids::visit_derived_links;

/// A reversible edit even when the caller already has a transaction. rusqlite's
/// savepoint constructor needs `&mut Connection`; UI helpers share `&Db`, so this
/// uses a private SQL name and the same rollback-on-drop contract.
pub(crate) fn atomic_edit<T, E>(
    conn: &Connection,
    edit: impl FnOnce() -> std::result::Result<T, E>,
) -> std::result::Result<T, E>
where
    E: From<rusqlite::Error>,
{
    struct Rollback<'a>(Option<&'a Connection>);
    impl Drop for Rollback<'_> {
        fn drop(&mut self) {
            if let Some(conn) = self.0 {
                let _ = conn.execute_batch(
                    "ROLLBACK TO recordbox_atomic_edit; RELEASE recordbox_atomic_edit;",
                );
            }
        }
    }
    conn.prepare_cached("SAVEPOINT recordbox_atomic_edit")?
        .execute([])?;
    let mut rollback = Rollback(Some(conn));
    let result = edit()?;
    conn.prepare_cached("RELEASE recordbox_atomic_edit")?
        .execute([])?;
    rollback.0 = None;
    Ok(result)
}

/// A one-shot UI edit should report contention rather than inheriting the
/// library connection's multi-second default wait. Limit this to the private
/// Recordbox catalog, never an AlphaTheta library or a background writer.
pub(crate) fn try_ui_write<T>(conn: &Connection, write: impl FnOnce() -> Result<T>) -> Result<T> {
    with_busy_timeout(conn, std::time::Duration::ZERO, write).map_err(|error| {
        let busy = error.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(code, _))
                    if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            )
        });
        if busy { error.context("The Recordbox library is busy. Try the edit again once the current write finishes.") }
        else { error }
    })
}

/// The shutdown worker borrows the UI connection and can return it on error.
pub(crate) fn with_busy_timeout<T>(
    conn: &Connection,
    timeout: std::time::Duration,
    write: impl FnOnce() -> Result<T>,
) -> Result<T> {
    use std::time::Duration;
    struct RestoreWait<'a>(&'a Connection, Duration);
    impl Drop for RestoreWait<'_> {
        fn drop(&mut self) {
            if let Err(error) = self.0.busy_timeout(self.1) {
                crate::applog::try_info(format!(
                    "Could not restore the library busy timeout: {error}"
                ));
            }
        }
    }
    let previous: u32 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
    conn.busy_timeout(timeout)?;
    let _guard = RestoreWait(conn, Duration::from_millis(u64::from(previous)));
    write()
}

const PLAYLIST_MEMBERSHIP_SQL: &str =
    "SELECT EXISTS(SELECT 1 FROM playlist_tracks WHERE playlist_id=?1 AND track_id=?2)";

pub(crate) struct PlaylistAppend {
    pub(crate) added: usize,
    pub(crate) total: usize,
}

fn data_locations() -> (PathBuf, Option<PathBuf>) {
    if let Ok(d) = std::env::var("PREPDECK_DATA") {
        return (PathBuf::from(d), None);
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    (base.join("Recordbox"), Some(base.join("PrepDeck")))
}

/// Locate existing files without creating or migrating the application's data directory.
pub fn shared_data_dir_for_inspection() -> PathBuf {
    let (path, legacy) = data_locations();
    legacy
        .filter(|old| !path.exists() && old.is_dir())
        .unwrap_or(path)
}

pub fn shared_data_dir() -> PathBuf {
    if mp3_timeline() == Mp3Timeline::Rekordbox {
        // An audition must not move an existing PrepDeck library to a new location.
        return shared_data_dir_for_inspection();
    }
    let (path, legacy) = data_locations();
    // The app was called PrepDeck before: its library folder moves over once, unchanged.
    if let Some(old) = legacy.filter(|old| !path.exists() && old.is_dir()) {
        let _ = std::fs::rename(old, &path);
    }
    path
}

pub(crate) fn collection_dir(base: PathBuf, timeline: Mp3Timeline) -> PathBuf {
    match timeline {
        Mp3Timeline::Legacy => base,
        Mp3Timeline::Rekordbox => base.join("mp3-timeline-rekordbox"),
    }
}

pub fn data_dir_for_inspection() -> PathBuf {
    collection_dir(shared_data_dir_for_inspection(), mp3_timeline())
}

pub fn data_dir() -> PathBuf {
    let path = collection_dir(shared_data_dir(), mp3_timeline());
    let _ = std::fs::create_dir_all(&path);
    path
}

pub fn artwork_dir() -> PathBuf {
    let p = data_dir().join("artwork");
    let _ = std::fs::create_dir_all(&p);
    p
}

#[cfg(test)]
mod mp3_timeline_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn opt_in_collection_and_backups_are_isolated() -> Result<()> {
        // Launch the other clock in a child so the test also exercises the
        // session-wide selection without changing the running test process.
        let cancel = AtomicBool::new(false);
        if std::env::var_os("RECORDBOX_TEST_MP3_TIMELINE_CHILD").is_some() {
            Mp3Timeline::Rekordbox.initialize();
            let root = PathBuf::from(std::env::var_os("PREPDECK_DATA").unwrap());
            assert_eq!(
                data_dir_for_inspection(),
                root.join("mp3-timeline-rekordbox")
            );
            assert!(!data_dir_for_inspection().exists());
            let path = data_dir().join("library.db");
            let db = Db::open(&path)?;
            let tracks: i64 = db
                .conn
                .query_row("SELECT count(*) FROM tracks", [], |r| r.get(0))?;
            assert_eq!(tracks, 0);
            assert!(Db::open(&root.join("library.db"))
                .err()
                .unwrap()
                .to_string()
                .contains("--mp3-timeline legacy"));
            assert_eq!(crate::stems::models_dir(), root.join("models"));
            assert_eq!(crate::stems::stems_dir(), data_dir().join("stems"));
            let cache = crate::stems::cache_path("same-file.flac", "htdemucs");
            let original_cache = root.join("stems").join(cache.file_name().unwrap());
            std::fs::create_dir_all(original_cache.parent().unwrap())?;
            std::fs::write(&original_cache, b"cached")?;
            assert_eq!(
                crate::stems::existing_cache_path(&cache),
                Some(original_cache.clone())
            );
            crate::stems::clear_cache()?;
            assert!(original_cache.exists());
            let work = data_dir().join("restore-work");
            let legacy = root.join("legacy.zip");
            assert!(crate::backup::stage_restore(
                &legacy,
                &work,
                &artwork_dir(),
                false,
                &|_, _, _| {},
                &cancel
            )
            .is_err());
            assert!(!work.exists());
            let archive = root.join("alternate.zip");
            crate::backup::write_backup(
                &path,
                &artwork_dir(),
                &archive,
                false,
                &|_, _, _| {},
                &cancel,
            )?;
            assert_eq!(crate::backup::read_manifest(&archive)?.format, 2);
            crate::backup::stage_restore(
                &archive,
                &work,
                &artwork_dir(),
                false,
                &|_, _, _| {},
                &cancel,
            )?;
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let legacy = Db::open(&path)?;
        legacy.conn.execute_batch(
            "INSERT INTO tracks(id,path,raw_samples) VALUES(1,'local.mp3',44100);
             INSERT INTO cues(track_id,kind,slot,start) VALUES(1,0,1,0.25);
             INSERT INTO grids(track_id,json) VALUES(1,'[]');",
        )?;
        let archive = dir.path().join("legacy.zip");
        crate::backup::write_backup(
            &path,
            &dir.path().join("artwork"),
            &archive,
            false,
            &|_, _, _| {},
            &cancel,
        )?;
        assert_eq!(crate::backup::read_manifest(&archive)?.format, 1);
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "db::mp3_timeline_tests::opt_in_collection_and_backups_are_isolated",
                "--nocapture",
            ])
            .env("PREPDECK_DATA", dir.path())
            .env("RECORDBOX_TEST_MP3_TIMELINE_CHILD", "1")
            .output()?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        let original: (i64, f64, String) = legacy.conn.query_row(
            "SELECT raw_samples,start,json FROM tracks JOIN cues ON tracks.id=cues.track_id JOIN grids ON tracks.id=grids.track_id",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        assert_eq!(original, (44100, 0.25, "[]".to_owned()));
        assert!(
            Db::open(&dir.path().join("mp3-timeline-rekordbox/library.db"))
                .err()
                .unwrap()
                .to_string()
                .contains("--mp3-timeline rekordbox")
        );
        assert!(
            crate::backup::read_manifest(&dir.path().join("alternate.zip"))
                .unwrap_err()
                .to_string()
                .contains("--mp3-timeline rekordbox")
        );
        Ok(())
    }
}

pub struct Db {
    pub conn: Connection,
}

/// Removed track ID, title, artist, path and removal time in Unix seconds.
pub(crate) type TrashRow = (i64, String, String, String, i64);

/// Write failures that call sites used to drop (`let _ = app.db.…`). Each kind is logged every
/// time and offered to the interface once per session, so a failed save is visible without a
/// stream of repeated messages (#65).
#[derive(Default)]
struct WriteErrors {
    shown: std::collections::HashSet<&'static str>,
    pending: std::collections::VecDeque<String>,
}

impl WriteErrors {
    fn report(&mut self, what: &'static str, error: &str) {
        eprintln!("library write failed ({what}): {error}");
        // Explorer launches have no visible stderr. Keep the operation in
        // the app log without copying paths or user metadata from the error.
        crate::applog::try_info(format!("Library write failed ({what})"));
        if self.shown.insert(what) {
            self.pending.push_back(format!(
                "The library could not save a change ({what}): {error}"
            ));
        }
    }
}

static WRITE_ERRORS: std::sync::Mutex<Option<WriteErrors>> = std::sync::Mutex::new(None);

/// Keep a library write's failure instead of discarding it: log it and queue a one-time
/// message for the interface. Returns the value on success.
pub fn logged<T, E: std::fmt::Display>(
    result: std::result::Result<T, E>,
    what: &'static str,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            let mut errors = WRITE_ERRORS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            errors
                .get_or_insert_with(WriteErrors::default)
                .report(what, &error.to_string());
            None
        }
    }
}

/// The next write failure the interface has not shown yet.
pub fn take_write_error() -> Option<String> {
    WRITE_ERRORS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_mut()?
        .pending
        .pop_front()
}

/// How often the background connection checkpoints the write-ahead log.
const CHECKPOINT_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Runs the library's WAL checkpoints on a second connection and thread. SQLite otherwise
/// checkpoints on the committing connection, which is the UI thread: copying the log back
/// into the database and syncing it can take tens of milliseconds on a slow or synced disk
/// (#65). The library connection's automatic checkpoint is turned off only after this
/// connection is open and its thread runs; dropping this joins the thread after one last
/// passive checkpoint.
pub struct WalCheckpointer {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The size the library's write-ahead log returns to after a completed checkpoint (64 MiB).
pub const WAL_SIZE_LIMIT: i64 = 64 * 1024 * 1024;

// A removal and restore cycle interleaves track, playlist, cue, tag and
// analysis statements. Bound the cache while keeping that working set hot.
const LIBRARY_STATEMENT_CAPACITY: usize = 48;

impl WalCheckpointer {
    pub fn start(db: &Db) -> Option<WalCheckpointer> {
        Self::start_every(db, CHECKPOINT_EVERY)
    }

    fn connection(path: &Path) -> rusqlite::Result<Connection> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Never wait for a writer or reader to release the WAL. A later tick can retry.
        conn.busy_timeout(std::time::Duration::ZERO)?;
        conn.execute_batch(&format!("PRAGMA journal_size_limit={WAL_SIZE_LIMIT};"))?;
        Ok(conn)
    }

    fn tick(
        conn: &Connection,
        wal: &Path,
        previous_version: &mut Option<i64>,
        limit: u64,
    ) -> rusqlite::Result<()> {
        let (busy, logged, copied): (i64, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        let version: i64 = conn.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        // journal_size_limit normally applies on the next write. If writes
        // stop after a large import, reclaim the excess on this worker only
        // after a quiet interval and a full checkpoint. A new reader or
        // writer racing the truncate gets priority (zero busy timeout).
        if previous_version.replace(version) == Some(version)
            && busy == 0
            && logged > 0
            && logged == copied
            && wal.metadata().is_ok_and(|info| info.len() > limit)
        {
            // SQLite reports a competing lock in column zero. Either result
            // ends this attempt, without spinning or escalating the lock.
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        }
        Ok(())
    }

    fn start_every(db: &Db, every: std::time::Duration) -> Option<WalCheckpointer> {
        let path = db.conn.path().filter(|path| !path.is_empty())?.to_owned();
        let mode: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .ok()?;
        if !mode.eq_ignore_ascii_case("wal") {
            return None;
        }
        let conn = Self::connection(Path::new(&path)).ok()?;
        let wal = PathBuf::from(format!("{path}-wal"));
        let (stop, wake) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("library-checkpoint".into())
            .spawn(move || {
                let mut version = None;
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = wake.recv_timeout(every)
                {
                    if let Err(error) = Self::tick(&conn, &wal, &mut version, WAL_SIZE_LIMIT as u64)
                    {
                        eprintln!("library checkpoint failed: {error}");
                    }
                }
                if let Err(error) = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);") {
                    eprintln!("final library checkpoint failed: {error}");
                }
            })
            .ok()?;
        let checkpointer = WalCheckpointer {
            stop: Some(stop),
            thread: Some(thread),
        };
        // (If this fails the library keeps checkpointing itself and the thread is redundant.)
        db.conn.execute_batch("PRAGMA wal_autocheckpoint=0;").ok()?;
        Some(checkpointer)
    }
}

impl Drop for WalCheckpointer {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) const TRACK_COLS: &str = "id,path,title,artist,album,album_artist,genre,label,remixer,original_artist,composer,lyricist,mix_name,comment,grouping,message,year,track_no,disc_no,release_date,duration,sample_rate,bitrate,bit_depth,file_size,file_type,bpm,key,rating,color,date_added,date_created,play_count,analyzed,grid_locked,autoload_hotcue,gain_db,artwork,raw_samples,key_manual,key_text";

/// Library schema version (SQLite user_version). Version 0 is a library from before
/// versioning. Version 6 can move waveform ownership without moving the blobs.
pub const SCHEMA_VERSION: i64 = 6;

enum LegacyAnalysisMap {
    Missing,
    Paths(std::collections::BTreeMap<String, String>),
    Malformed,
}

const UNVERIFIED_ANALYSIS_PATHS: &str =
    "Cannot verify saved native analysis paths because the legacy analysis map is unreadable";

fn legacy_analysis_map(conn: &Connection) -> rusqlite::Result<LegacyAnalysisMap> {
    use rusqlite::types::ValueRef;
    let row = conn
        .query_row("SELECT value FROM settings WHERE key='rb_anlz'", [], |r| {
            Ok(match r.get_ref(0)? {
                ValueRef::Text(json) => serde_json::from_slice(json)
                    .map_or(LegacyAnalysisMap::Malformed, LegacyAnalysisMap::Paths),
                _ => LegacyAnalysisMap::Malformed,
            })
        })
        .optional()?;
    Ok(row.unwrap_or(LegacyAnalysisMap::Missing))
}

fn migrate_rb_analysis_paths(conn: &Connection) -> Result<()> {
    let LegacyAnalysisMap::Paths(paths) = legacy_analysis_map(conn)? else {
        // Let the library open and keep the unreadable source intact. Cleanup still requires
        // proof that no native analysis path is attached to a candidate track.
        return Ok(());
    };
    let mut insert =
        conn.prepare("INSERT INTO rb_anlz(path,base) VALUES(?1,?2) ON CONFLICT(path) DO NOTHING")?;
    for (path, base) in paths {
        insert.execute(params![path, base])?;
    }
    conn.execute("DELETE FROM settings WHERE key='rb_anlz'", [])?;
    Ok(())
}

/// Keep each track's overview strip in wave_previews, apart from its detailed waveform.
/// A waves row stores the strip after about half a megabyte of detail, so reading every strip
/// from that table reads all of it: most of a large library file, on every start.
/// Retain the triggers for legacy inline rows. New analyses maintain the same preview cache.
fn ensure_wave_previews(conn: &Connection) -> Result<()> {
    let present: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='wave_previews')",
        [],
        |r| r.get(0),
    )?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS wave_previews(
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, preview BLOB NOT NULL);
         CREATE TRIGGER IF NOT EXISTS wave_preview_stored AFTER INSERT ON waves
         BEGIN
            DELETE FROM wave_previews WHERE track_id=NEW.track_id;
            INSERT INTO wave_previews(track_id,preview) VALUES(NEW.track_id,NEW.preview);
         END;
         CREATE TRIGGER IF NOT EXISTS wave_preview_changed AFTER UPDATE OF track_id, preview ON waves
         BEGIN
            DELETE FROM wave_previews WHERE track_id IN (OLD.track_id, NEW.track_id);
            INSERT INTO wave_previews(track_id,preview) VALUES(NEW.track_id,NEW.preview);
         END;
         CREATE TRIGGER IF NOT EXISTS wave_preview_removed AFTER DELETE ON waves
         BEGIN DELETE FROM wave_previews WHERE track_id=OLD.track_id; END;",
    )?;
    if !present {
        // Once per library, the last read of every waveform row. A row without a track (possible
        // only while foreign keys were off) is left out, so it cannot stop the library from opening.
        conn.execute(
            "INSERT OR REPLACE INTO wave_previews(track_id,preview)
             SELECT track_id,preview FROM waves WHERE track_id IN (SELECT id FROM tracks)
             UNION ALL SELECT o.track_id,p.preview FROM wave_owners o
             JOIN wave_payloads p ON p.id=o.id WHERE o.track_id IS NOT NULL",
            [],
        )?;
    }
    Ok(())
}

impl Db {
    /// The main database attached to this connection (including a custom library directory).
    pub fn active_library_path(&self) -> &str {
        self.conn
            .path()
            .filter(|path| !path.is_empty())
            .unwrap_or("Path unavailable")
    }

    pub fn open(path: &std::path::Path) -> Result<Db> {
        Self::open_for_timeline(path, mp3_timeline())
    }

    /// Only reopen the active private catalog. Never create, seed, upgrade or
    /// switch a database into WAL mode from an import worker.
    pub(crate) fn open_import_worker(path: &Path) -> Result<Db> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(std::time::Duration::ZERO)?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(
            version == SCHEMA_VERSION && !conn.is_readonly("main")?,
            "The active recordbox library changed or is read-only. Reopen it before importing."
        );
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key='mp3_timeline'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        anyhow::ensure!(
            marker.as_deref().unwrap_or("legacy") == mp3_timeline().name(),
            "The active library uses a different MP3 timeline. Reopen it before importing."
        );
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;
            PRAGMA journal_size_limit={WAL_SIZE_LIMIT};"
        ))?;
        conn.set_prepared_statement_cache_capacity(LIBRARY_STATEMENT_CAPACITY);
        Ok(Db { conn })
    }

    fn open_for_timeline(path: &std::path::Path, timeline: Mp3Timeline) -> Result<Db> {
        // Refuse a library from a newer Recordbox; back up an older one before upgrading it.
        let existed = path.metadata().map(|m| m.len() > 0).unwrap_or(false);
        if existed {
            let probe =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let v: i64 = probe.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            let has_tables: bool = probe
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='tracks'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map(|n| n > 0)?;
            if !has_tables {
                let native: bool = probe.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='djmdContent' COLLATE NOCASE)
                     OR (EXISTS(SELECT 1 FROM pragma_table_info('property') WHERE name='dbVersion' COLLATE NOCASE)
                         AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='content' COLLATE NOCASE))",
                    [], |r| r.get(0))?;
                anyhow::ensure!(
                    !native,
                    "An AlphaTheta catalog cannot be opened as a private recordbox library."
                );
            }
            if has_tables {
                let has_settings: bool = probe.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='settings')", [], |r| r.get(0))?;
                let marker: Option<String> = if has_settings {
                    probe
                        .query_row(
                            "SELECT value FROM settings WHERE key='mp3_timeline'",
                            [],
                            |r| r.get(0),
                        )
                        .optional()?
                } else {
                    None
                };
                let clock = marker.as_deref().unwrap_or("legacy");
                anyhow::ensure!(clock == timeline.name(),
                    "This library uses the {clock} MP3 timeline. Start recordbox with --mp3-timeline {clock} to use it.");
            }
            drop(probe);
            if v > SCHEMA_VERSION {
                anyhow::bail!("This library was written by a newer version of recordbox (schema {v}); update recordbox to open it. It was not changed.");
            }
            if v < SCHEMA_VERSION && has_tables {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let backup = path.with_file_name(format!("library.v{v}-{stamp}.bak.db"));
                // VACUUM INTO writes a consistent copy that includes the write-ahead log.
                let c = Connection::open(path)?;
                c.execute("VACUUM INTO ?1", [backup.to_string_lossy().to_string()])?;
            }
        }
        let conn = Connection::open(path)?;
        // The write-ahead log grows while a long reader (a backup, a write-back preview)
        // pins it; once a checkpoint completes, SQLite shrinks it back to this size instead
        // of keeping the largest size it ever reached (#127).
        conn.execute_batch(&format!("PRAGMA journal_size_limit={WAL_SIZE_LIMIT};"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS tracks(
                id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, title TEXT DEFAULT '', artist TEXT DEFAULT '',
                album TEXT DEFAULT '', album_artist TEXT DEFAULT '', genre TEXT DEFAULT '', label TEXT DEFAULT '',
                remixer TEXT DEFAULT '', original_artist TEXT DEFAULT '', composer TEXT DEFAULT '', lyricist TEXT DEFAULT '',
                mix_name TEXT DEFAULT '', comment TEXT DEFAULT '', grouping TEXT DEFAULT '', message TEXT DEFAULT '',
                year INTEGER DEFAULT 0, track_no INTEGER DEFAULT 0, disc_no INTEGER DEFAULT 0, release_date TEXT DEFAULT '',
                duration REAL DEFAULT 0, sample_rate INTEGER DEFAULT 0, bitrate INTEGER DEFAULT 0, bit_depth INTEGER DEFAULT 0,
                file_size INTEGER DEFAULT 0, file_type TEXT DEFAULT '', bpm REAL DEFAULT 0, key INTEGER DEFAULT -1,
                rating INTEGER DEFAULT 0, color INTEGER DEFAULT 0, date_added TEXT DEFAULT '', date_created TEXT DEFAULT '',
                play_count INTEGER DEFAULT 0, analyzed INTEGER DEFAULT 0, grid_locked INTEGER DEFAULT 0,
                autoload_hotcue INTEGER DEFAULT 1, gain_db REAL DEFAULT 0, artwork TEXT DEFAULT '');
            CREATE TABLE IF NOT EXISTS cues(
                id INTEGER PRIMARY KEY, track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                kind INTEGER NOT NULL, slot INTEGER NOT NULL, start REAL NOT NULL, end_ REAL,
                color INTEGER DEFAULT 0, comment TEXT DEFAULT '', active_loop INTEGER DEFAULT 0);
            CREATE INDEX IF NOT EXISTS cues_track ON cues(track_id);
            CREATE TABLE IF NOT EXISTS grids(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, json TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS waves(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, legacy_data BLOB NOT NULL, preview BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS playlists(id INTEGER PRIMARY KEY, parent INTEGER NOT NULL, name TEXT NOT NULL,
                kind INTEGER NOT NULL, seq INTEGER NOT NULL, smart TEXT);
            CREATE TABLE IF NOT EXISTS playlist_tracks(playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, seq INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS pt_pl ON playlist_tracks(playlist_id, seq);
            CREATE INDEX IF NOT EXISTS pt_track ON playlist_tracks(track_id);
            CREATE INDEX IF NOT EXISTS pt_membership ON playlist_tracks(playlist_id, track_id);
            CREATE TABLE IF NOT EXISTS mytags(id INTEGER PRIMARY KEY, parent INTEGER NOT NULL, name TEXT NOT NULL, seq INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS track_tags(track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                tag_id INTEGER NOT NULL REFERENCES mytags(id) ON DELETE CASCADE, PRIMARY KEY(track_id, tag_id));
            CREATE INDEX IF NOT EXISTS tt_tag ON track_tags(tag_id);
            CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS desktop_db_timings(
                id INTEGER PRIMARY KEY, recorded_utc_ms INTEGER NOT NULL,
                operation TEXT NOT NULL CHECK(operation IN ('import_read','write_review','write_back')),
                item_count INTEGER NOT NULL CHECK(item_count>=0), elapsed_us INTEGER NOT NULL CHECK(elapsed_us>=0),
                sqlite_version TEXT NOT NULL, phases_json TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS match_enrichment(
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                path TEXT NOT NULL, artist TEXT NOT NULL, title TEXT NOT NULL, mix_name TEXT NOT NULL, evidence TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS match_enrichment_sources(
                track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, provider TEXT NOT NULL,
                path TEXT NOT NULL, artist TEXT NOT NULL, title TEXT NOT NULL, mix_name TEXT NOT NULL, evidence TEXT NOT NULL,
                PRIMARY KEY(track_id,provider));
            CREATE TABLE IF NOT EXISTS file_rating_history(
                id INTEGER PRIMARY KEY, track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                path TEXT NOT NULL, previous_rating INTEGER NOT NULL CHECK(previous_rating BETWEEN 0 AND 5),
                imported_rating INTEGER NOT NULL CHECK(imported_rating BETWEEN 1 AND 5),
                source TEXT NOT NULL, raw_value INTEGER NOT NULL CHECK(raw_value BETWEEN 1 AND 255),
                other_owners INTEGER NOT NULL CHECK(other_owners IN (0,1)),
                applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
            CREATE INDEX IF NOT EXISTS frh_track ON file_rating_history(track_id,id);
            CREATE TABLE IF NOT EXISTS native_edit_baseline(
                track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, field TEXT NOT NULL,
                source TEXT NOT NULL, native_id TEXT NOT NULL, uuid TEXT NOT NULL, path TEXT NOT NULL,
                value TEXT NOT NULL, proof TEXT NOT NULL, PRIMARY KEY(track_id,field));
            CREATE TRIGGER IF NOT EXISTS forget_deleted_rekordbox_mirror AFTER DELETE ON playlists
            BEGIN DELETE FROM settings WHERE key='rb_folder_id' AND value=CAST(OLD.id AS TEXT); END;
            CREATE TABLE IF NOT EXISTS peaks(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, peak REAL NOT NULL);
            CREATE TABLE IF NOT EXISTS media_stamps(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, size INTEGER NOT NULL, mtime INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS vocals(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, data BLOB NOT NULL);
            CREATE TABLE IF NOT EXISTS xml_extra(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, json TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS trash(id INTEGER PRIMARY KEY, track_id INTEGER NOT NULL, path TEXT NOT NULL,
                title TEXT NOT NULL, artist TEXT NOT NULL, removed_at INTEGER NOT NULL, json TEXT NOT NULL, wave BLOB, preview BLOB);
            CREATE TABLE IF NOT EXISTS histories(id INTEGER PRIMARY KEY, name TEXT NOT NULL, date TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS history_entries(id INTEGER PRIMARY KEY, history_id INTEGER NOT NULL REFERENCES histories(id) ON DELETE CASCADE,
                track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, played_at INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS he_hist ON history_entries(history_id, id);
            CREATE INDEX IF NOT EXISTS he_track ON history_entries(track_id);
            CREATE TABLE IF NOT EXISTS tag_list(track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE, seq INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS track_matches(a INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                b INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, PRIMARY KEY(a, b));
            CREATE INDEX IF NOT EXISTS tm_b ON track_matches(b);",
        )?;
        #[cfg(any(windows, test))]
        conn.execute_batch(MIXED_PATH_INDEX)?;
        // Columns added after the first release, and the version stamp, in one transaction:
        // an interrupted upgrade leaves the library as it was (a backup was taken above).
        conn.execute_batch("BEGIN")?;
        let migrate = (|| -> Result<()> {
            // Older rows have no proof of origin. Deliberately leave them out.
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS direct_file_imports(
                    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE);
                 CREATE TRIGGER IF NOT EXISTS protect_changed_import AFTER UPDATE ON tracks
                 BEGIN DELETE FROM direct_file_imports WHERE track_id=OLD.id; END;
                 CREATE TABLE IF NOT EXISTS rb_anlz(
                    path TEXT PRIMARY KEY, base TEXT NOT NULL) WITHOUT ROWID;",
            )?;
            if conn
                .prepare("SELECT raw_samples FROM tracks LIMIT 0")
                .is_err()
            {
                conn.execute_batch("ALTER TABLE tracks ADD COLUMN raw_samples INTEGER DEFAULT 0;")?;
            }
            // Set when the user chose the key; analysis then never replaces it.
            if conn
                .prepare("SELECT key_manual FROM tracks LIMIT 0")
                .is_err()
            {
                conn.execute_batch("ALTER TABLE tracks ADD COLUMN key_manual INTEGER DEFAULT 0;")?;
            }
            // The key's imported spelling (shown as is).
            if conn.prepare("SELECT key_text FROM tracks LIMIT 0").is_err() {
                conn.execute_batch("ALTER TABLE tracks ADD COLUMN key_text TEXT DEFAULT '';")?;
            }
            if timeline == Mp3Timeline::Rekordbox {
                conn.execute(
                    "INSERT OR IGNORE INTO settings(key,value) VALUES('mp3_timeline', ?1)",
                    [timeline.name()],
                )?;
            }
            let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if version < 5 {
                migrate_rb_analysis_paths(&conn)?;
            }
            wave_storage::initialize(&conn, version)?;
            ensure_wave_previews(&conn)?;
            track_ids::initialize(&conn)?;
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
            Ok(())
        })();
        match migrate {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        conn.set_prepared_statement_cache_capacity(LIBRARY_STATEMENT_CAPACITY);
        let db = Db { conn };
        db.seed_mytags()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn test_schema() {}

    fn seed_mytags(&self) -> Result<()> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM mytags", [], |r| r.get(0))?;
        if n > 0 {
            return Ok(());
        }
        let cats: [(&str, &[&str]); 4] = [
            (
                "Genre",
                &[
                    "Acid House",
                    "Deep House",
                    "Techno",
                    "Nu Disco",
                    "Electro House",
                    "Bass Music",
                    "Trap",
                ],
            ),
            (
                "Components",
                &[
                    "Synth",
                    "Vocal",
                    "Beat",
                    "Sub Bass",
                    "Percussion",
                    "Piano",
                    "Dark",
                    "Upper",
                ],
            ),
            (
                "Situation",
                &[
                    "Main Floor",
                    "Second Floor",
                    "Lounge",
                    "Mid Night",
                    "Morning",
                    "Build up",
                    "Peak Time",
                    "Build down",
                ],
            ),
            ("Untitled Column", &["My Comment"]),
        ];
        for (ci, (c, tags)) in cats.iter().enumerate() {
            self.conn.execute(
                "INSERT INTO mytags(parent,name,seq) VALUES(0,?1,?2)",
                params![c, ci as i64],
            )?;
            let cid = self.conn.last_insert_rowid();
            for (ti, t) in tags.iter().enumerate() {
                self.conn.execute(
                    "INSERT INTO mytags(parent,name,seq) VALUES(?1,?2,?3)",
                    params![cid, t, ti as i64],
                )?;
            }
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.setting_checked(key).ok().flatten()
    }
    pub fn setting_checked(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .prepare_cached("SELECT value FROM settings WHERE key=?1")?
            .query_row([key], |r| r.get(0))
            .optional()
    }
    /// Resolve one imported track through the analysis path index.
    pub(crate) fn rb_analysis_base(&self, path: &str) -> Option<PathBuf> {
        self.conn
            .prepare_cached("SELECT base FROM rb_anlz WHERE path=?1")
            .ok()?
            .query_row([path], |r| r.get::<_, String>(0))
            .ok()
            .map(PathBuf::from)
    }

    pub(crate) fn set_rb_analysis_base(
        &self,
        path: &str,
        base: Option<&Path>,
    ) -> rusqlite::Result<()> {
        if let Some(base) = base {
            self.conn.prepare_cached(
                "INSERT INTO rb_anlz(path,base) VALUES(?1,?2) ON CONFLICT(path) DO UPDATE SET base=excluded.base",
            )?.execute(params![path, base.to_string_lossy().as_ref()])?;
        } else {
            self.conn
                .prepare_cached("DELETE FROM rb_anlz WHERE path=?1")?
                .execute([path])?;
        }
        Ok(())
    }

    /// Paths held by native analysis, including audio that has been removed and may be re-imported.
    pub(crate) fn rb_analysis_paths(&self) -> Result<Vec<String>> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 5 {
            // The cleanup CLI can review an older library through a read-only connection.
            return match legacy_analysis_map(&self.conn)? {
                LegacyAnalysisMap::Missing => Ok(Vec::new()),
                LegacyAnalysisMap::Paths(paths) => Ok(paths.into_keys().collect()),
                LegacyAnalysisMap::Malformed => anyhow::bail!(UNVERIFIED_ANALYSIS_PATHS),
            };
        }
        let unmigrated: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key='rb_anlz')",
            [],
            |r| r.get(0),
        )?;
        anyhow::ensure!(!unmigrated, UNVERIFIED_ANALYSIS_PATHS);
        let mut paths = self.conn.prepare("SELECT path FROM rb_anlz")?;
        let rows = paths
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn set_setting(&self, key: &str, value: &str) {
        logged(self.set_setting_checked(key, value), "set_setting");
    }
    pub fn set_setting_checked(&self, key: &str, value: &str) -> rusqlite::Result<usize> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)")?
            .execute(params![key, value])
    }

    fn row_to_track(r: &rusqlite::Row) -> rusqlite::Result<Track> {
        Ok(Track {
            id: r.get(0)?,
            path: r.get(1)?,
            title: r.get(2)?,
            artist: r.get(3)?,
            album: r.get(4)?,
            album_artist: r.get(5)?,
            genre: r.get(6)?,
            label: r.get(7)?,
            remixer: r.get(8)?,
            original_artist: r.get(9)?,
            composer: r.get(10)?,
            lyricist: r.get(11)?,
            mix_name: r.get(12)?,
            comment: r.get(13)?,
            grouping: r.get(14)?,
            message: r.get(15)?,
            year: r.get(16)?,
            track_no: r.get(17)?,
            disc_no: r.get(18)?,
            release_date: r.get(19)?,
            duration: r.get(20)?,
            sample_rate: r.get(21)?,
            bitrate: r.get(22)?,
            bit_depth: r.get(23)?,
            file_size: r.get::<_, i64>(24)? as u64,
            file_type: r.get(25)?,
            bpm: r.get(26)?,
            key: r.get(27)?,
            rating: r.get(28)?,
            color: r.get(29)?,
            date_added: r.get(30)?,
            date_created: r.get(31)?,
            play_count: r.get(32)?,
            analyzed: r.get(33)?,
            grid_locked: r.get::<_, i64>(34)? != 0,
            autoload_hotcue: r.get::<_, i64>(35)? != 0,
            gain_db: r.get::<_, Option<f32>>(36)?.unwrap_or(f32::NAN),
            artwork: r.get(37)?,
            raw_samples: r.get::<_, i64>(38)? as u64,
            key_manual: r.get::<_, Option<i64>>(39)?.unwrap_or(0) != 0,
            key_text: r.get::<_, Option<String>>(40)?.unwrap_or_default(),
            missing: false,
        })
    }

    pub fn all_tracks(&self) -> Result<Vec<Track>> {
        let mut st = self
            .conn
            .prepare(&format!("SELECT {TRACK_COLS} FROM tracks ORDER BY id"))?;
        let v = st
            .query_map([], Self::row_to_track)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    pub fn track(&self, id: i64) -> Option<Track> {
        self.track_checked(id).ok().flatten()
    }
    pub(crate) fn track_checked(&self, id: i64) -> rusqlite::Result<Option<Track>> {
        self.conn
            .prepare_cached(&format!("SELECT {TRACK_COLS} FROM tracks WHERE id=?1"))?
            .query_row([id], Self::row_to_track)
            .optional()
    }

    pub fn track_by_path(&self, path: &str) -> Option<i64> {
        self.track_by_path_checked(path).ok().flatten()
    }

    pub fn track_by_path_checked(&self, path: &str) -> rusqlite::Result<Option<i64>> {
        self.track_by_path_for_platform(path, cfg!(windows))
    }

    fn track_by_path_for_platform(
        &self,
        path: &str,
        windows: bool,
    ) -> rusqlite::Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM tracks WHERE path=?1")?;
        let exact = stmt.query_row([path], |r| r.get(0)).optional()?;
        if exact.is_some() {
            return Ok(exact);
        }
        if !windows {
            #[cfg(target_os = "macos")]
            return self.mac_spelling(path);
            #[cfg(not(target_os = "macos"))]
            return Ok(None);
        }
        let aliases = windows_path_spellings(path);
        if aliases.is_empty() {
            return Ok(None);
        }
        // A legacy /C:\... row can match both indexes. Count IDs, not hits.
        let mut found = None;
        let mut remember = |id: i64| -> rusqlite::Result<()> {
            if found.is_some_and(|other| other != id) {
                return Err(rusqlite::Error::InvalidParameterName(format!(
                    "More than one library track matches Windows path {path:?}; use an exact path to choose a track"
                )));
            }
            found = Some(id);
            Ok(())
        };
        for alias in &aliases {
            if let Some(id) = stmt.query_row([alias], |r| r.get(0)).optional()? {
                remember(id)?;
            }
        }
        // Include the input itself when it uses forward slashes. A mixed
        // stored path can normalize to it even though the exact lookup missed.
        // There are four drive keys (letter case and optional /) or one UNC key.
        let mut keys = aliases
            .iter()
            .map(String::as_str)
            .chain([path])
            .filter(|p| !p.contains('\\'));
        let mut mixed = self.conn.prepare_cached(MIXED_PATH_LOOKUP)?;
        let mut rows = mixed.query([keys.next(), keys.next(), keys.next(), keys.next()])?;
        while let Some(row) = rows.next()? {
            // Replacement alone would also accept malformed prefixes (\C:/, /\host).
            let stored: String = row.get(1)?;
            if !windows_path_spellings(&stored).is_empty() {
                remember(row.get(0)?)?;
            }
        }
        Ok(found)
    }

    // Only resolve a Unicode alias after both names have independently
    // identified the same regular file. Distinct case-sensitive or remote
    // catalogue entries must never be collapsed based on spelling alone.
    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn mac_spelling(&self, path: &str) -> rusqlite::Result<Option<i64>> {
        use std::os::unix::fs::MetadataExt;
        use unicode_normalization::UnicodeNormalization;
        if path.is_ascii() || !path.starts_with('/') || path.starts_with("//") {
            return Ok(None);
        }
        let identity = |name: &str| {
            let m = std::fs::symlink_metadata(name).ok()?;
            m.is_file().then_some((m.dev(), m.ino()))
        };
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id FROM tracks WHERE path=?1")?;
        let mut found = None;
        for alias in [path.nfc().collect::<String>(), path.nfd().collect()] {
            if alias == path {
                continue;
            }
            if let Some(id) = stmt
                .query_row([&alias], |r| r.get::<_, i64>(0))
                .optional()?
            {
                if identity(&alias).is_some_and(|file| Some(file) == identity(path)) {
                    if found.is_some_and(|other| other != id) {
                        return Err(rusqlite::Error::InvalidParameterName(
                            "Several Unicode spellings match this file. Use an exact path.".into(),
                        ));
                    }
                    found = Some(id);
                }
            }
        }
        Ok(found)
    }

    pub fn track_at_path(&self, path: &str) -> rusqlite::Result<Option<Track>> {
        let exact = self
            .conn
            .prepare_cached(&format!("SELECT {TRACK_COLS} FROM tracks WHERE path=?1"))?
            .query_row([path], Self::row_to_track)
            .optional()?;
        if exact.is_some() || !cfg!(any(windows, target_os = "macos")) {
            return Ok(exact);
        }
        let Some(id) = self.track_by_path_checked(path)? else {
            return Ok(None);
        };
        self.track_checked(id)
    }

    // Keep the alias check and write on the same SQLite snapshot. The UNIQUE
    // column alone only catches identical bytes; existing rows remain untouched.
    fn with_available_path<T>(
        &self,
        path: &str,
        owner: Option<i64>,
        windows: bool,
        write: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        if !windows && (!cfg!(target_os = "macos") || path.is_ascii()) {
            return write();
        }
        atomic_edit(&self.conn, || {
            if let Some(existing) = self.track_by_path_for_platform(path, windows)? {
                anyhow::ensure!(
                    Some(existing) == owner,
                    "That file is already in the collection under another path spelling."
                );
            }
            write()
        })
    }

    pub fn set_track_path(&self, id: i64, path: &str) -> Result<()> {
        self.set_track_path_for_platform(id, path, cfg!(windows))
    }

    fn set_track_path_for_platform(&self, id: i64, path: &str, windows: bool) -> Result<()> {
        self.with_available_path(path, Some(id), windows, || {
            let changed = self
                .conn
                .execute("UPDATE tracks SET path=?1 WHERE id=?2", params![path, id])?;
            anyhow::ensure!(changed == 1, "The track is no longer in the collection");
            Ok(())
        })
    }

    /// Insert a track; returns its new id.
    pub fn insert_track(&self, t: &Track) -> Result<i64> {
        self.insert_track_for_platform(t, cfg!(windows))
    }

    fn insert_track_for_platform(&self, t: &Track, windows: bool) -> Result<i64> {
        self.with_available_path(&t.path, None, windows, || self.insert_track_row(t))
    }

    fn insert_track_row(&self, t: &Track) -> Result<i64> {
        // Allocate inside the INSERT so concurrent importers cannot choose the same ID.
        // Only a legacy ID at SQLite's exact ceiling requires checking for a free gap.
        self.conn.prepare_cached("WITH RECURSIVE ceiling(n) AS (SELECT max(coalesce((SELECT max(id) FROM tracks),0),
                                                      coalesce((SELECT max(id) FROM retired_track_ids),0))),
             candidates(id) AS (SELECT CASE n WHEN 9223372036854775807 THEN 1+(random() & 0x3fffffffffffffff) ELSE n+1 END FROM ceiling
                                UNION ALL SELECT CASE id WHEN 9223372036854775807 THEN 1 ELSE id+1 END FROM candidates)
             INSERT INTO tracks(path,title,artist,album,album_artist,genre,label,remixer,original_artist,composer,lyricist,mix_name,comment,grouping,message,year,track_no,disc_no,release_date,duration,sample_rate,bitrate,bit_depth,file_size,file_type,bpm,key,rating,color,date_added,date_created,play_count,analyzed,grid_locked,autoload_hotcue,gain_db,artwork,raw_samples,key_manual,key_text,id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?39,?40,
                    (SELECT id FROM candidates WHERE NOT EXISTS(SELECT 1 FROM tracks t WHERE t.id=candidates.id)
                       AND NOT EXISTS(SELECT 1 FROM retired_track_ids r WHERE r.id=candidates.id) LIMIT 1))")?.execute(params![
                t.path, t.title, t.artist, t.album, t.album_artist, t.genre, t.label, t.remixer, t.original_artist, t.composer,
                t.lyricist, t.mix_name, t.comment, t.grouping, t.message, t.year, t.track_no, t.disc_no, t.release_date,
                t.duration, t.sample_rate, t.bitrate, t.bit_depth, t.file_size as i64, t.file_type, t.bpm, t.key, t.rating,
                t.color, t.date_added, t.date_created, t.play_count, t.analyzed, t.grid_locked as i64,
                t.autoload_hotcue as i64, t.gain_db, t.artwork, t.raw_samples as i64, t.key_manual as i64, t.key_text
            ])?;
        Ok(self.conn.last_insert_rowid())
    }

    /// The file importer actually read this track on this computer. Imported library rows,
    /// restored trash and preexisting collection records have no such evidence.
    pub fn insert_local_file(&self, t: &Track) -> Result<i64> {
        if t.file_size == 0 || t.sample_rate == 0 {
            // The file importer can keep an unparsed or inaccessible file by name alone.
            return self.insert_track(t);
        }
        let tx = self.conn.unchecked_transaction()?;
        let id = self.insert_track(t)?;
        anyhow::ensure!(
            self.conn.changes() == 1,
            "The file did not create a new track."
        );
        self.conn
            .prepare_cached("INSERT INTO direct_file_imports(track_id) VALUES(?1)")?
            .execute([id])?;
        tx.commit()?;
        Ok(id)
    }

    pub fn protect_imported_track(&self, id: i64) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM direct_file_imports WHERE track_id=?1")?
            .execute([id])?;
        Ok(())
    }

    pub fn update_track(&self, t: &Track) -> Result<()> {
        self.with_available_path(&t.path, Some(t.id), cfg!(windows), || {
            self.update_track_row(t)
        })
    }

    fn update_track_row(&self, t: &Track) -> Result<()> {
        let updated = self.conn.prepare_cached("UPDATE tracks SET title=?2,artist=?3,album=?4,album_artist=?5,genre=?6,label=?7,remixer=?8,original_artist=?9,composer=?10,lyricist=?11,mix_name=?12,comment=?13,grouping=?14,message=?15,year=?16,track_no=?17,disc_no=?18,release_date=?19,duration=?20,sample_rate=?21,bitrate=?22,bit_depth=?23,file_size=?24,file_type=?25,bpm=?26,key=?27,rating=?28,color=?29,date_added=?30,date_created=?31,play_count=?32,analyzed=?33,grid_locked=?34,autoload_hotcue=?35,gain_db=?36,artwork=?37,path=?38,raw_samples=?39,key_manual=?40,key_text=?41 WHERE id=?1")?.execute(params![
                t.id, t.title, t.artist, t.album, t.album_artist, t.genre, t.label, t.remixer, t.original_artist, t.composer,
                t.lyricist, t.mix_name, t.comment, t.grouping, t.message, t.year, t.track_no, t.disc_no, t.release_date,
                t.duration, t.sample_rate, t.bitrate, t.bit_depth, t.file_size as i64, t.file_type, t.bpm, t.key, t.rating,
                t.color, t.date_added, t.date_created, t.play_count, t.analyzed, t.grid_locked as i64,
                t.autoload_hotcue as i64, t.gain_db, t.artwork, t.path, t.raw_samples as i64, t.key_manual as i64, t.key_text
            ])?;
        anyhow::ensure!(updated == 1, "The library did not save track {}", t.id);
        Ok(())
    }

    pub(crate) fn set_analysis_status(&self, id: i64, analyzed: u8) -> Result<()> {
        let updated = self
            .conn
            .prepare_cached("UPDATE tracks SET analyzed=?2 WHERE id=?1")?
            .execute(params![id, analyzed])?;
        anyhow::ensure!(
            updated == 1,
            "Could not update analysis status for track {id}"
        );
        Ok(())
    }

    /// Update the columns owned by analysis without rewriting unrelated catalog metadata.
    pub(crate) fn save_analysis_metadata(&self, track: &Track) -> Result<()> {
        let updated = self.conn.prepare_cached(
            "UPDATE tracks SET duration=?2,sample_rate=?3,raw_samples=?4,gain_db=?5,bpm=?6,key=?7,key_manual=?8,key_text=?9,analyzed=?10 WHERE id=?1")?.execute(
            params![track.id, track.duration, track.sample_rate, track.raw_samples as i64, track.gain_db, track.bpm, track.key,
                track.key_manual as i64, track.key_text, track.analyzed],
        )?;
        anyhow::ensure!(
            updated == 1,
            "Could not update analysis metadata for track {}",
            track.id
        );
        Ok(())
    }

    /// Move a track to the trash: its row, cues, grid, waveform, tags and playlist positions are
    /// kept so it can be restored with [`Db::restore_trash`].
    pub fn trash_track(&self, id: i64) -> Result<()> {
        atomic_edit(&self.conn, || self.trash_track_in_savepoint(id))
    }

    fn trash_track_in_savepoint(&self, id: i64) -> Result<()> {
        let Some(track) = self.track_checked(id)? else {
            return Ok(());
        };
        // Use the same stable order as playlist_tracks, including older
        // databases where different membership rows have equal sequence values.
        let mut st = self.conn.prepare_cached(
            "SELECT p.playlist_id,
               (SELECT COUNT(*) FROM playlist_tracks q WHERE q.playlist_id=p.playlist_id AND q.seq<p.seq)
               + (SELECT COUNT(*) FROM playlist_tracks q WHERE q.playlist_id=p.playlist_id AND q.seq=p.seq AND q.rowid<p.rowid)
             FROM playlist_tracks p WHERE p.track_id=?1 ORDER BY p.playlist_id, p.seq, p.rowid",
        )?;
        let playlists = st
            .query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut st = self
            .conn
            .prepare_cached("SELECT tag_id FROM track_tags WHERE track_id=?1")?;
        let tags = st
            .query_map([id], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Only fetch this track's stamp. Loading the whole stamp table for every
        // selected row made multi-track removal scale with the entire library.
        let stamp = self
            .conn
            .prepare_cached("SELECT size, mtime FROM media_stamps WHERE track_id=?1")?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let vocal = self
            .conn
            .prepare_cached("SELECT data FROM vocals WHERE track_id=?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        let peak = self
            .conn
            .prepare_cached("SELECT peak FROM peaks WHERE track_id=?1")?
            .query_row([id], |row| row.get::<_, f64>(0))
            .optional()?
            .map(|value| value as f32);
        let extra: Option<String> = self
            .conn
            .prepare_cached("SELECT json FROM xml_extra WHERE track_id=?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        let xml_extra = extra
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        let entry = TrashEntry {
            cues: self.cues(id)?,
            grid: self.grid_checked(id)?,
            playlists,
            tags,
            xml_extra,
            vocal,
            peak,
            stamp,
            track: track.clone(),
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Adopt a legacy waveform before inserting the metadata, leaving
        // last_insert_rowid() pointing at the trash row for Collection Cleanup.
        wave_storage::adopt_legacy(&self.conn, id)?;
        let inserted = self
            .conn
            .prepare_cached(
                "INSERT INTO trash(track_id,path,title,artist,removed_at,json)
             VALUES(?1,?2,?3,?4,?5,?6)",
            )?
            .execute(params![
                id,
                track.path,
                track.display_title(),
                track.artist,
                now,
                serde_json::to_string(&entry)?
            ])?;
        anyhow::ensure!(inserted == 1, "Could not save removed track {id}");
        wave_storage::remove(&self.conn, id, self.conn.last_insert_rowid())?;
        self.delete_track(id)?;
        anyhow::ensure!(self.conn.changes() == 1, "Could not remove track {id}");
        Ok(())
    }

    /// Trashed tracks, newest first: (trash id, title, artist, path, removed at, unix seconds).
    pub fn trash_list(&self) -> Result<Vec<TrashRow>> {
        let mut st = self.conn.prepare("SELECT id, title, artist, path, removed_at FROM trash ORDER BY removed_at DESC, id DESC")?;
        let v = st
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    /// Forget only the rows the user actually reviewed. A stale selection or
    /// a failed deletion must roll the entire destructive operation back.
    pub(crate) fn forget_removed(
        &self,
        reviewed: &[TrashRow],
        selected: &std::collections::HashSet<i64>,
    ) -> Result<()> {
        try_ui_write(&self.conn, || {
            atomic_edit(&self.conn, || {
                let mut delete = self.conn.prepare_cached(
                    "DELETE FROM trash WHERE id=?1 AND path=?2 AND removed_at=?3",
                )?;
                let mut deleted = 0;
                for (id, _, _, path, at) in reviewed {
                    if selected.contains(id) {
                        deleted += delete.execute(params![id, path, at])?;
                    }
                }
                anyhow::ensure!(
                    deleted == selected.len(),
                    "The removed tracks changed. Review them again."
                );
                Ok(())
            })
        })
    }

    /// Put a trashed track back with everything it had (same id when still free). Returns the
    /// track id, or None when a track with the same file is in the collection again.
    pub fn restore_trash(&self, trash_id: i64) -> Result<Option<i64>> {
        atomic_edit(&self.conn, || -> Result<Option<i64>> {
            let json: String = self
                .conn
                .prepare_cached("SELECT json FROM trash WHERE id=?1")?
                .query_row([trash_id], |r| r.get(0))?;
            let mut e: TrashEntry = serde_json::from_str(&json)?;
            if self.track_by_path_checked(&e.track.path)?.is_some() {
                return Ok(None);
            }
            let mut id = self.insert_track(&e.track)?;
            if id != e.track.id && self.track_checked(e.track.id)?.is_none() {
                self.conn
                    .prepare_cached("UPDATE tracks SET id=?1 WHERE id=?2")?
                    .execute(params![e.track.id, id])?;
                id = e.track.id;
            }
            self.replace_cues(id, &e.cues)?;
            if let Some(g) = &e.grid {
                self.save_grid(id, g)?;
            }
            self.set_xml_extra(id, &e.xml_extra)?;
            if let Some(v) = &e.vocal {
                self.save_vocal(id, v)?;
            }
            if let Some(p) = e.peak {
                self.set_peak(id, p)?;
            }
            if let Some(st) = e.stamp {
                self.set_media_stamp(id, st)?;
            }
            wave_storage::restore(&self.conn, id, trash_id)?;
            for tag in &e.tags {
                self.conn.prepare_cached("INSERT OR IGNORE INTO track_tags(track_id,tag_id) SELECT ?1, id FROM mytags WHERE id=?2")?.execute(params![id, tag])?;
            }
            // Older trash entries can list repeats out of order. Positions are
            // offsets in the *restored* list. Merge once per playlist, even
            // when the same track occurs hundreds of times.
            e.playlists
                .sort_unstable_by_key(|&(pl, seq)| (pl, seq as usize));
            for group in e.playlists.chunk_by(|a, b| a.0 == b.0) {
                let pl = group[0].0;
                let exists: bool = self
                    .conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM playlists WHERE id=?1)")?
                    .query_row([pl], |r| r.get(0))?;
                if !exists {
                    continue;
                }
                let mut remaining = self.playlist_tracks(pl)?.into_iter();
                let mut list = Vec::new();
                list.try_reserve_exact(remaining.len() + group.len())?;
                for &(_, seq) in group {
                    // A shorter playlist may have no tracks left at this offset.
                    let gap = (seq as usize).saturating_sub(list.len());
                    list.extend(remaining.by_ref().take(gap));
                    list.push(id);
                }
                list.extend(remaining);
                self.set_playlist_tracks(pl, &list)?;
            }
            // Re-enable desktop sync for the restored path in the same
            // savepoint: a failed or invalid settings write must not report
            // a successful restore or overwrite other exclusion entries.
            if let Some(json) = self.setting_checked("rb_removed_paths")? {
                let mut removed: std::collections::BTreeSet<String> = serde_json::from_str(&json)?;
                if removed.remove(&e.track.path) {
                    self.set_setting_checked(
                        "rb_removed_paths",
                        &serde_json::to_string(&removed)?,
                    )?;
                }
            }
            let deleted = self
                .conn
                .prepare_cached("DELETE FROM trash WHERE id=?1")?
                .execute([trash_id])?;
            anyhow::ensure!(
                deleted == 1,
                "Could not finish restoring removed track {trash_id}"
            );
            Ok(Some(id))
        })
    }

    /// Permanently drop trash entries removed before `before` (unix seconds); all when None.
    pub fn purge_trash(&self, before: Option<i64>) -> Result<usize> {
        Ok(match before {
            Some(t) => self
                .conn
                .execute("DELETE FROM trash WHERE removed_at < ?1", [t])?,
            None => self.conn.execute("DELETE FROM trash", [])?,
        })
    }

    /// Sample peak measured with the track's loudness (for the optional auto-gain peak cap).
    pub fn peak(&self, track: i64) -> Option<f32> {
        self.conn
            .query_row("SELECT peak FROM peaks WHERE track_id=?1", [track], |r| {
                r.get::<_, f64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .map(|v| v as f32)
    }
    pub fn set_peak(&self, track: i64, peak: f32) -> Result<()> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO peaks(track_id,peak) VALUES(?1,?2)")?
            .execute(params![track, peak as f64])?;
        Ok(())
    }

    /// Size and modification time of each audio file when Recordbox last analysed it.
    pub fn media_stamps(&self) -> std::collections::HashMap<i64, (i64, i64)> {
        let mut m = std::collections::HashMap::new();
        if let Ok(mut st) = self
            .conn
            .prepare("SELECT track_id, size, mtime FROM media_stamps")
        {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
                ))
            }) {
                m.extend(rows.flatten());
            }
        }
        m
    }
    /// A file recordbox wrote itself (#84): keep an existing stamp current. Tracks without a
    /// stamp were never checked against one, so none is added.
    pub fn refresh_media_stamp(&self, track: i64, stamp: (i64, i64)) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE media_stamps SET size=?2, mtime=?3 WHERE track_id=?1")?
            .execute(params![track, stamp.0, stamp.1])?;
        Ok(())
    }
    pub fn set_media_stamp(&self, track: i64, stamp: (i64, i64)) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO media_stamps(track_id,size,mtime) VALUES(?1,?2,?3)",
            )?
            .execute(params![track, stamp.0, stamp.1])?;
        Ok(())
    }

    /// Recordbox's vocal detection: one level 0–4 per 2048 samples at 44.1 kHz (as PVDI).
    pub fn vocal(&self, track: i64) -> Option<Vec<u8>> {
        self.conn
            .query_row("SELECT data FROM vocals WHERE track_id=?1", [track], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }
    pub fn save_vocal(&self, track: i64, levels: &[u8]) -> Result<()> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO vocals(track_id,data) VALUES(?1,?2)")?
            .execute(params![track, levels])?;
        Ok(())
    }

    /// XML fields Recordbox doesn't model, kept from an XML import for the next XML export.
    pub fn xml_extra(&self, track: i64) -> crate::importer::XmlExtra {
        let s: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM xml_extra WHERE track_id=?1",
                [track],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        s.and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn set_xml_extra(&self, track: i64, e: &crate::importer::XmlExtra) -> Result<()> {
        if e.is_empty() {
            self.conn
                .prepare_cached("DELETE FROM xml_extra WHERE track_id=?1")?
                .execute([track])?;
        } else {
            self.conn
                .prepare_cached("INSERT OR REPLACE INTO xml_extra(track_id,json) VALUES(?1,?2)")?
                .execute(params![track, serde_json::to_string(e)?])?;
        }
        Ok(())
    }

    pub fn delete_track(&self, id: i64) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM tracks WHERE id=?1")?
            .execute([id])?;
        Ok(())
    }

    // ---- cues
    pub fn cues(&self, track: i64) -> Result<Vec<Cue>> {
        let mut st = self.conn.prepare_cached("SELECT id,track_id,kind,slot,start,end_,color,comment,active_loop FROM cues WHERE track_id=?1 ORDER BY kind, slot, start")?;
        let v = st
            .query_map([track], |r| {
                Ok(Cue {
                    id: r.get(0)?,
                    track_id: r.get(1)?,
                    kind: if r.get::<_, i64>(2)? == 1 {
                        CueKind::Hot
                    } else {
                        CueKind::Memory
                    },
                    slot: r.get(3)?,
                    start: r.get(4)?,
                    end: r.get(5)?,
                    color: r.get(6)?,
                    comment: r.get(7)?,
                    active_loop: r.get::<_, i64>(8)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
    pub fn tracks_with_cues(&self) -> Result<std::collections::HashMap<i64, (usize, usize)>> {
        let mut st = self
            .conn
            .prepare("SELECT track_id, SUM(kind=1), SUM(kind=0) FROM cues GROUP BY track_id")?;
        let mut m = std::collections::HashMap::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for r in rows.flatten() {
            m.insert(r.0, (r.1 as usize, r.2 as usize));
        }
        Ok(m)
    }
    /// Hot cue (start, slot, colour) per track, for the track list previews.
    pub fn hot_positions(&self) -> Result<std::collections::HashMap<i64, Vec<(f64, i32, u8)>>> {
        let mut st = self.conn.prepare(
            "SELECT track_id, start, slot, color FROM cues WHERE kind=1 ORDER BY track_id, slot",
        )?;
        let mut m: std::collections::HashMap<i64, Vec<(f64, i32, u8)>> =
            std::collections::HashMap::new();
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, i32>(2)?,
                r.get::<_, u8>(3)?,
            ))
        })?;
        for r in rows.flatten() {
            m.entry(r.0).or_default().push((r.1, r.2, r.3));
        }
        Ok(m)
    }
    pub fn save_cue(&self, c: &Cue) -> Result<i64> {
        let kind = if c.kind == CueKind::Hot { 1 } else { 0 };
        if c.id > 0 {
            let updated = self.conn.prepare_cached("UPDATE cues SET kind=?2,slot=?3,start=?4,end_=?5,color=?6,comment=?7,active_loop=?8 WHERE id=?1 AND track_id=?9")?.execute(params![c.id, kind, c.slot, c.start, c.end, c.color, c.comment, c.active_loop as i64, c.track_id])?;
            anyhow::ensure!(updated == 1, "The cue edit was not saved");
            Ok(c.id)
        } else {
            let inserted = self.conn.prepare_cached("INSERT INTO cues(track_id,kind,slot,start,end_,color,comment,active_loop) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")?.execute(params![c.track_id, kind, c.slot, c.start, c.end, c.color, c.comment, c.active_loop as i64])?;
            anyhow::ensure!(inserted == 1, "The cue was not added");
            Ok(self.conn.last_insert_rowid())
        }
    }
    /// An import can replace a row and reuse its integer ID while the deck
    /// still displays the previous cue. Compare and delete in one statement.
    pub(crate) fn delete_cue_if_unchanged(&self, cue: &Cue, path: &str) -> Result<()> {
        let kind = if cue.kind == CueKind::Hot { 1 } else { 0 };
        let deleted = self
            .conn
            .prepare_cached(
                "DELETE FROM cues WHERE id=?1 AND track_id=?2 AND kind=?3 AND slot=?4
             AND start=?5 AND end_ IS ?6 AND color=?7 AND comment=?8 AND active_loop=?9
             AND EXISTS(SELECT 1 FROM tracks WHERE id=?2 AND path=?10)",
            )?
            .execute(params![
                cue.id,
                cue.track_id,
                kind,
                cue.slot,
                cue.start,
                cue.end,
                cue.color,
                cue.comment,
                cue.active_loop as i64,
                path
            ])?;
        anyhow::ensure!(deleted == 1, "Track or cue changed. Reload the track.");
        Ok(())
    }
    /// Only for a row just checked or read in the caller's transaction.
    pub fn delete_cue(&self, id: i64) -> Result<()> {
        let deleted = self.conn.execute("DELETE FROM cues WHERE id=?1", [id])?;
        anyhow::ensure!(deleted == 1, "The cue was not removed");
        Ok(())
    }
    /// A hot-cue slot is one pad even when an older library contains duplicate rows.
    /// Capture Undo and replace (or clear) the slot in one transaction.
    pub fn edit_hot_cue(
        &self,
        track: i64,
        slot: i32,
        replacement: Option<&Cue>,
    ) -> Result<(Vec<Cue>, Vec<Cue>)> {
        atomic_edit(&self.conn, || {
            let before = self.cues(track)?;
            let count = before
                .iter()
                .filter(|c| c.kind == CueKind::Hot && c.slot == slot)
                .count();
            if count > 0 {
                let removed = self.conn.execute(
                    "DELETE FROM cues WHERE track_id=?1 AND kind=1 AND slot=?2",
                    params![track, slot],
                )?;
                anyhow::ensure!(removed == count, "The hot cue could not be removed");
            }
            if let Some(cue) = replacement {
                self.save_cue(cue)?;
            }
            let after = self.cues(track)?;
            anyhow::ensure!(
                after
                    .iter()
                    .filter(|c| c.kind == CueKind::Hot && c.slot == slot)
                    .count()
                    == usize::from(replacement.is_some()),
                "The hot cue could not be saved"
            );
            Ok((before, after))
        })
    }
    pub fn replace_cues(&self, track: i64, cues: &[Cue]) -> Result<()> {
        atomic_edit(&self.conn, || {
            self.conn
                .prepare_cached("DELETE FROM cues WHERE track_id=?1")?
                .execute([track])?;
            for c in cues {
                let mut c = c.clone();
                c.id = 0;
                c.track_id = track;
                self.save_cue(&c)?;
            }
            Ok(())
        })
    }

    /// Undo/Redo needs the inverse edit and the new row IDs from the same committed write.
    pub fn restore_cues(&self, track: i64, cues: &[Cue]) -> Result<(Vec<Cue>, Vec<Cue>)> {
        let tx = self.conn.unchecked_transaction()?;
        let previous = self.cues(track)?;
        self.replace_cues(track, cues)?;
        let restored = self.cues(track)?;
        anyhow::ensure!(restored.len() == cues.len(), "Could not restore every cue");
        tx.commit()?;
        Ok((previous, restored))
    }

    // ---- grid & waveform
    pub fn grid(&self, track: i64) -> Option<BeatGrid> {
        self.grid_checked(track).ok().flatten()
    }
    pub fn grid_checked(&self, track: i64) -> Result<Option<BeatGrid>> {
        let s: Option<String> = self
            .conn
            .prepare_cached("SELECT json FROM grids WHERE track_id=?1")?
            .query_row([track], |r| r.get(0))
            .optional()?;
        Ok(s.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    /// Validate only the selected grids. A damaged or empty grid still needs analysis.
    /// Stream the same anchor type as BeatGrid without allocating its full vector.
    pub(crate) fn missing_grids(&self, ids: &[i64]) -> Result<Vec<i64>> {
        #[derive(serde::Deserialize)]
        struct GridPresence {
            #[serde(default, rename = "beat_list_signature")]
            _beat_list_signature: u64,
            #[serde(deserialize_with = "read_anchors")]
            anchors: bool,
        }
        fn read_anchors<'de, D: serde::Deserializer<'de>>(
            de: D,
        ) -> std::result::Result<bool, D::Error> {
            struct Anchors;
            impl<'de> serde::de::Visitor<'de> for Anchors {
                type Value = bool;
                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("an array of beat grid anchors")
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<bool, A::Error> {
                    let mut found = false;
                    while seq.next_element::<GridAnchor>()?.is_some() {
                        found = true;
                    }
                    Ok(found)
                }
            }
            de.deserialize_seq(Anchors)
        }
        let mut missing = Vec::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT selected.value, grids.json FROM json_each(?1) AS selected
             LEFT JOIN grids ON grids.track_id=selected.value",
        )?;
        for batch in ids.chunks(256) {
            let mut rows = stmt.query([serde_json::to_string(batch)?])?;
            while let Some(row) = rows.next()? {
                let complete = match row.get_ref(1)? {
                    rusqlite::types::ValueRef::Text(json) => {
                        serde_json::from_slice::<GridPresence>(json).is_ok_and(|grid| grid.anchors)
                    }
                    _ => false,
                };
                if !complete {
                    missing.push(row.get(0)?);
                }
            }
        }
        Ok(missing)
    }
    pub fn save_grid(&self, track: i64, g: &BeatGrid) -> Result<()> {
        self.conn
            .prepare_cached("INSERT OR REPLACE INTO grids(track_id,json) VALUES(?1,?2)")?
            .execute(params![track, serde_json::to_string(g)?])?;
        Ok(())
    }
    /// Check for earlier analysis without reading a track-sized waveform blob.
    pub fn has_wave(&self, track: i64) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM wave_owners WHERE track_id=?1
             UNION ALL SELECT 1 FROM waves WHERE track_id=?1)",
            )?
            .query_row([track], |row| row.get(0))?)
    }
    pub fn wave(&self, track: i64) -> Option<Waveform> {
        let b: Option<Vec<u8>> = self.conn.query_row(
            "SELECT p.data FROM wave_owners o JOIN wave_payloads p ON p.id=o.id WHERE o.track_id=?1
             UNION ALL SELECT legacy_data FROM waves WHERE track_id=?1", [track], |r| r.get(0)).optional().ok().flatten();
        b.map(|b| Waveform::from_bytes(&b))
    }
    pub fn save_wave(&self, track: i64, w: &Waveform, preview: &[u8]) -> Result<()> {
        wave_storage::save(&self.conn, track, &w.to_bytes(), preview)
    }
    /// Overview strips for the track list, read without the detailed waveforms (see
    /// ensure_wave_previews).
    pub fn previews(&self) -> Result<std::collections::HashMap<i64, Vec<u8>>> {
        let mut st = self
            .conn
            .prepare("SELECT track_id, preview FROM wave_previews")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- playlists
    pub fn playlists(&self) -> Result<Vec<PlaylistNode>> {
        let mut st = self.conn.prepare(
            "SELECT id,parent,name,kind,seq,smart FROM playlists ORDER BY parent, seq, id",
        )?;
        let v = st
            .query_map([], |r| {
                let kind: i64 = r.get(3)?;
                let smart: Option<String> = r.get(5)?;
                Ok(PlaylistNode {
                    id: r.get(0)?,
                    parent: r.get(1)?,
                    name: r.get(2)?,
                    kind: match kind {
                        1 => NodeKind::Folder,
                        2 => NodeKind::Smart,
                        _ => NodeKind::Playlist,
                    },
                    seq: r.get(4)?,
                    smart: smart.and_then(|s| serde_json::from_str::<SmartRule>(&s).ok()),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
    pub fn create_node(
        &self,
        parent: i64,
        name: &str,
        kind: NodeKind,
        smart: Option<&SmartRule>,
    ) -> Result<i64> {
        let seq: i64 = self
            .conn
            .prepare_cached("SELECT COALESCE(MAX(seq)+1,0) FROM playlists WHERE parent=?1")?
            .query_row([parent], |r| r.get(0))?;
        let k = match kind {
            NodeKind::Playlist => 0,
            NodeKind::Folder => 1,
            NodeKind::Smart => 2,
        };
        let sj = smart.map(|s| serde_json::to_string(s).unwrap_or_default());
        self.conn
            .prepare_cached(
                "INSERT INTO playlists(parent,name,kind,seq,smart) VALUES(?1,?2,?3,?4,?5)",
            )?
            .execute(params![parent, name, k, seq, sj])?;
        Ok(self.conn.last_insert_rowid())
    }
    /// Save a new static playlist and its ordered membership together.
    pub(crate) fn create_playlist_with_tracks(
        &self,
        parent: i64,
        name: &str,
        tracks: &[i64],
    ) -> Result<i64> {
        let transaction = self.conn.unchecked_transaction()?;
        let id = self.create_node(parent, name, NodeKind::Playlist, None)?;
        self.set_playlist_tracks(id, tracks)?;
        transaction.commit()?;
        Ok(id)
    }
    pub fn rename_node(&self, id: i64, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE playlists SET name=?2 WHERE id=?1",
            params![id, name],
        )?;
        Ok(())
    }
    pub fn move_node(&self, id: i64, parent: i64, seq: i64) -> Result<()> {
        atomic_edit(&self.conn, || {
            self.conn.execute(
                "UPDATE playlists SET seq=seq+1 WHERE parent=?1 AND seq>=?2",
                params![parent, seq],
            )?;
            let updated = self.conn.execute(
                "UPDATE playlists SET parent=?2, seq=?3 WHERE id=?1",
                params![id, parent, seq],
            )?;
            anyhow::ensure!(
                updated == 1,
                "The playlist or folder is no longer in the library"
            );
            Ok(())
        })
    }
    /// Keep the destination order consistent if a tree move or its renumbering fails.
    pub(crate) fn move_node_in_order(&self, id: i64, parent: i64, seq: i64) -> Result<()> {
        let transaction = self.conn.unchecked_transaction()?;
        self.move_node(id, parent, seq)?;
        {
            let mut select = self.conn.prepare(
                "SELECT id, seq FROM playlists WHERE parent=?1 ORDER BY seq, id != ?2, id",
            )?;
            let mut update = self
                .conn
                .prepare("UPDATE playlists SET seq=?2 WHERE id=?1")?;
            let children = select
                .query_map(params![parent, id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (position, (child, previous)) in children.into_iter().enumerate() {
                if position as i64 != previous {
                    let updated = update.execute(params![child, position as i64])?;
                    anyhow::ensure!(updated == 1, "Could not preserve the playlist folder order");
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }
    pub fn set_smart(&self, id: i64, s: &SmartRule) -> Result<()> {
        self.conn.execute(
            "UPDATE playlists SET smart=?2 WHERE id=?1",
            params![id, serde_json::to_string(s)?],
        )?;
        Ok(())
    }
    pub fn delete_node(&self, id: i64) -> Result<()> {
        atomic_edit(&self.conn, || {
            let exists = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM playlists WHERE id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )?;
            if !exists {
                return Ok(());
            }
            // Validate the whole reachable subtree before deleting it, without
            // recursive stack growth on old or externally modified libraries.
            let mut select = self
                .conn
                .prepare_cached("SELECT id FROM playlists WHERE parent=?1")?;
            let mut pending = vec![id];
            let mut order = Vec::new();
            let mut seen = std::collections::HashSet::new();
            while let Some(current) = pending.pop() {
                anyhow::ensure!(
                    seen.insert(current),
                    "Cannot remove a cyclic playlist folder"
                );
                order.push(current);
                for child in select.query_map([current], |row| row.get::<_, i64>(0))? {
                    pending.push(child?);
                }
            }
            let mut delete = self
                .conn
                .prepare_cached("DELETE FROM playlists WHERE id=?1")?;
            for current in order.into_iter().rev() {
                let count = delete.execute([current])?;
                anyhow::ensure!(count == 1, "The playlist or folder could not be removed");
            }
            Ok(())
        })
    }
    pub fn playlist_tracks(&self, id: i64) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare_cached(
            "SELECT track_id FROM playlist_tracks WHERE playlist_id=?1 ORDER BY seq,rowid",
        )?;
        let v = st
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(v)
    }
    pub fn set_playlist_tracks(&self, id: i64, tracks: &[i64]) -> Result<()> {
        // Even a caller that handles the error and continues its own
        // transaction must not commit a deleted or partially replaced list.
        atomic_edit(&self.conn, || {
            self.conn
                .prepare_cached("DELETE FROM playlist_tracks WHERE playlist_id=?1")?
                .execute([id])?;
            let mut insert = self.conn.prepare_cached(
                "INSERT INTO playlist_tracks(playlist_id,track_id,seq) VALUES(?1,?2,?3)",
            )?;
            for (i, track) in tracks.iter().enumerate() {
                insert.execute(params![id, track, i as i64])?;
            }
            Ok(())
        })
    }
    fn playlist_selection_membership(&self, id: i64, tracks: &[i64]) -> Result<Vec<bool>> {
        let mut present = self.conn.prepare_cached(PLAYLIST_MEMBERSHIP_SQL)?;
        // Keep user-supplied order and repeats; the index does not scan or
        // materialize all existing entries just to answer a small selection.
        tracks
            .iter()
            .map(|&track| Ok(present.query_row(params![id, track], |r| r.get(0))?))
            .collect()
    }

    pub(crate) fn playlist_duplicate_count(&self, id: i64, tracks: &[i64]) -> Result<usize> {
        Ok(self
            .playlist_selection_membership(id, tracks)?
            .into_iter()
            .filter(|v| *v)
            .count())
    }

    /// Append instead of deleting and reinserting existing membership. For
    /// Skip, compare against the *current* playlist once in this transaction;
    /// repeated items in the new selection retain their original order.
    pub(crate) fn append_playlist_selection(
        &self,
        id: i64,
        tracks: &[i64],
        skip_existing: bool,
    ) -> Result<Option<PlaylistAppend>> {
        if tracks.is_empty() {
            return Ok(None);
        }
        try_ui_write(&self.conn, || {
            atomic_edit(&self.conn, || {
                const LIMIT: usize = 10_000;
                let kind: Option<i64> = self
                    .conn
                    .query_row("SELECT kind FROM playlists WHERE id=?1", [id], |r| r.get(0))
                    .optional()?;
                anyhow::ensure!(
                    kind == Some(0),
                    "The destination playlist is no longer available"
                );
                let existing = if skip_existing {
                    Some(self.playlist_selection_membership(id, tracks)?)
                } else {
                    None
                };
                let append = existing.as_ref().map_or(tracks.len(), |values| {
                    values.iter().filter(|v| !**v).count()
                });
                if append == 0 {
                    return Ok(None);
                }
                let (count, max_seq): (i64, Option<i64>) = self.conn.query_row(
                    "SELECT COUNT(*),MAX(seq) FROM playlist_tracks WHERE playlist_id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let count = usize::try_from(count)?;
                anyhow::ensure!(
                    append <= LIMIT.saturating_sub(count),
                    "Up to {LIMIT} tracks can be added in one playlist"
                );
                let mut seq = max_seq.unwrap_or(-1);
                anyhow::ensure!(
                    seq.checked_add(append as i64).is_some(),
                    "The playlist order cannot accept more tracks"
                );
                let mut insert = self.conn.prepare_cached(
                    "INSERT INTO playlist_tracks(playlist_id,track_id,seq) VALUES(?1,?2,?3)",
                )?;
                for (i, track) in tracks.iter().enumerate() {
                    if existing.as_ref().is_some_and(|values| values[i]) {
                        continue;
                    }
                    seq += 1;
                    insert.execute(params![id, track, seq])?;
                }
                Ok(Some(PlaylistAppend {
                    added: append,
                    total: count + append,
                }))
            })
        })
    }

    /// Append missing tracks without reordering existing entries and return the committed delta.
    pub(crate) fn append_missing_playlist_tracks(&self, id: i64, tracks: &[i64]) -> Result<usize> {
        atomic_edit(&self.conn, || {
            let mut insert = self.conn.prepare_cached(
                "INSERT INTO playlist_tracks(playlist_id,track_id,seq)
                 SELECT ?1,?2,COALESCE((SELECT MAX(seq) FROM playlist_tracks WHERE playlist_id=?1),-1)+1
                 WHERE NOT EXISTS (SELECT 1 FROM playlist_tracks WHERE playlist_id=?1 AND track_id=?2)"
            )?;
            let mut appended = 0;
            for track in tracks {
                appended += insert.execute(params![id, track])?;
            }
            Ok(appended)
        })
    }

    /// Count only the import destination; an absent playlist differs from an empty one.
    pub(crate) fn import_playlist_count(&self, id: i64) -> Result<Option<usize>> {
        let mut statement = self.conn.prepare_cached(
            "SELECT (SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id=?1)
             FROM playlists WHERE id=?1",
        )?;
        Ok(statement
            .query_row([id], |row| row.get::<_, i64>(0))
            .optional()?
            .map(|count| count as usize))
    }

    pub fn playlist_counts(&self) -> Result<std::collections::HashMap<i64, usize>> {
        let mut st = self
            .conn
            .prepare("SELECT playlist_id, COUNT(*) FROM playlist_tracks GROUP BY playlist_id")?;
        let mut m = std::collections::HashMap::new();
        for r in st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .flatten()
        {
            m.insert(r.0, r.1 as usize);
        }
        Ok(m)
    }
    pub fn playlists_containing(&self, track: i64) -> Result<Vec<i64>> {
        let mut st = self
            .conn
            .prepare("SELECT DISTINCT playlist_id FROM playlist_tracks WHERE track_id=?1")?;
        let v = st
            .query_map([track], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(v)
    }

    // ---- my tags
    pub fn mytags(&self) -> Result<Vec<MyTag>> {
        let mut st = self
            .conn
            .prepare("SELECT id,parent,name,seq FROM mytags ORDER BY parent, seq, id")?;
        let v = st
            .query_map([], |r| {
                Ok(MyTag {
                    id: r.get(0)?,
                    parent: r.get(1)?,
                    name: r.get(2)?,
                    seq: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }
    pub fn add_mytag(&self, parent: i64, name: &str) -> Result<i64> {
        let seq: i64 = self
            .conn
            .prepare_cached("SELECT COALESCE(MAX(seq)+1,0) FROM mytags WHERE parent=?1")?
            .query_row([parent], |r| r.get(0))?;
        self.conn
            .prepare_cached("INSERT INTO mytags(parent,name,seq) VALUES(?1,?2,?3)")?
            .execute(params![parent, name, seq])?;
        Ok(self.conn.last_insert_rowid())
    }
    pub fn rename_mytag(&self, id: i64, name: &str) -> Result<()> {
        self.conn
            .execute("UPDATE mytags SET name=?2 WHERE id=?1", params![id, name])?;
        Ok(())
    }
    pub fn delete_mytag(&self, id: i64) -> Result<()> {
        atomic_edit(&self.conn, || {
            self.conn
                .execute("DELETE FROM mytags WHERE parent=?1", [id])?;
            self.conn.execute("DELETE FROM mytags WHERE id=?1", [id])?;
            Ok(())
        })
    }
    pub fn track_tags(
        &self,
    ) -> Result<std::collections::HashMap<i64, std::collections::HashSet<i64>>> {
        let mut st = self
            .conn
            .prepare("SELECT track_id, tag_id FROM track_tags")?;
        let mut m: std::collections::HashMap<i64, std::collections::HashSet<i64>> =
            std::collections::HashMap::new();
        for r in st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .flatten()
        {
            m.entry(r.0).or_default().insert(r.1);
        }
        Ok(m)
    }
    pub fn set_track_tag(&self, track: i64, tag: i64, on: bool) -> Result<()> {
        if on {
            self.conn
                .prepare_cached("INSERT OR IGNORE INTO track_tags(track_id,tag_id) VALUES(?1,?2)")?
                .execute(params![track, tag])?;
        } else {
            self.conn
                .prepare_cached("DELETE FROM track_tags WHERE track_id=?1 AND tag_id=?2")?
                .execute(params![track, tag])?;
        }
        Ok(())
    }

    pub(crate) fn set_track_tag_batch(&self, tracks: &[i64], tag: i64, on: bool) -> Result<()> {
        let transaction = self.conn.unchecked_transaction()?;
        for &track in tracks {
            self.set_track_tag(track, tag, on)?;
        }
        transaction.commit()?;
        Ok(())
    }
}

/// What a trashed track had in the library.
#[derive(serde::Serialize, serde::Deserialize)]
struct TrashEntry {
    track: Track,
    cues: Vec<Cue>,
    grid: Option<BeatGrid>,
    /// (playlist id, position among its tracks when removed)
    playlists: Vec<(i64, i64)>,
    tags: Vec<i64>,
    #[serde(default)]
    xml_extra: crate::importer::XmlExtra,
    #[serde(default)]
    vocal: Option<Vec<u8>>,
    #[serde(default)]
    peak: Option<f32>,
    #[serde(default)]
    stamp: Option<(i64, i64)>,
}

// Legacy rows may mix separators anywhere in the path. Keep these uncommon
// rows in a small non-unique index so a miss never requires scanning tracks or
// generating every combination of separators. The ordinary path index still
// serves exact hits and uniform aliases. Only the private catalog gets this index.
#[cfg(any(windows, test))]
const MIXED_PATH_INDEX: &str = r"CREATE INDEX IF NOT EXISTS tracks_mixed_path
    ON tracks(replace(path,'\','/')) WHERE instr(path,'/')>0 AND instr(path,'\')>0";
const MIXED_PATH_LOOKUP: &str = r"SELECT id,path FROM tracks
    WHERE instr(path,'/')>0 AND instr(path,'\')>0 AND replace(path,'\','/') IN (?1,?2,?3,?4)";

/// Only safe Windows spelling aliases, not filesystem canonicalization. Never
/// fold directory/file case or Unicode, interpret device namespaces, or
/// resolve dot segments.
fn windows_path_spellings(path: &str) -> Vec<String> {
    if let Some(unc) = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//")) {
        let components: Vec<_> = unc.split(['/', '\\']).collect();
        // Require a server, a share and a file name. Device namespaces,
        // relative components and malformed UNC paths are not aliases.
        if components.len() < 3
            || components
                .iter()
                .any(|p| p.is_empty() || matches!(*p, "." | "..") || p.contains(['?', ':', '\0']))
        {
            return Vec::new();
        }
        let forward = format!("//{}", components.join("/"));
        let backward = format!(r"\\{}", components.join(r"\"));
        return [forward, backward]
            .into_iter()
            .filter(|alias| alias != path)
            .collect();
    }
    let drive = path.strip_prefix('/').unwrap_or(path);
    if !matches!(drive.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
    {
        return Vec::new();
    }
    let tail = &drive[2..];
    // Apply the same conservative exclusions as the UNC path and Cleanup audit.
    // An exact stored spelling still wins; never generate aliases for dot segments,
    // missing file names, extra separators or NTFS alternate data streams.
    if tail[1..]
        .split(['/', '\\'])
        .any(|p| p.is_empty() || matches!(p, "." | "..") || p.contains(['?', ':', '\0']))
    {
        return Vec::new();
    }
    let forward = tail.replace('\\', "/");
    let backward = tail.replace('/', "\\");
    let letter = drive.as_bytes()[0];
    let mut aliases = Vec::with_capacity(8);
    for letter in [letter.to_ascii_uppercase(), letter.to_ascii_lowercase()] {
        let c = char::from(letter);
        for spelling in [
            format!("{c}:{forward}"),
            format!("{c}:{backward}"),
            format!("/{c}:{forward}"),
            format!("/{c}:{backward}"),
        ] {
            if spelling != path {
                aliases.push(spelling);
            }
        }
    }
    aliases
}

#[cfg(test)]
mod sqlcipher_tests;

#[cfg(test)]
mod schema_tests {
    use super::*;

    #[test]
    fn cached_bulk_edits_reuse_the_same_programs_and_match_an_uncached_library() -> Result<()> {
        type Wave = (String, Vec<u8>, Vec<u8>);
        const STATEMENTS: [&str; 4] = [
            "UPDATE tracks SET analyzed=?2 WHERE id=?1",
            "SELECT size, mtime FROM media_stamps WHERE track_id=?1",
            "DELETE FROM tracks WHERE id=?1",
            "DELETE FROM trash WHERE id=?1",
        ];
        fn run(cached: bool, count: u8) -> Result<(Vec<Wave>, [i32; 4])> {
            let db = Db::open(Path::new(":memory:"))?;
            if !cached {
                db.conn.set_prepared_statement_cache_capacity(0);
            }
            let playlist = db.create_node(0, "Set", NodeKind::Playlist, None)?;
            let mut ids = Vec::new();
            let started = std::time::Instant::now();
            for i in 0..count {
                let id = db.insert_track(&Track {
                    path: format!("{i}.wav"),
                    ..Default::default()
                })?;
                db.set_analysis_status(id, 1)?;
                db.set_media_stamp(id, (i.into(), 42))?;
                db.save_vocal(id, &[i])?;
                db.conn.execute(
                    "INSERT INTO waves(track_id,legacy_data,preview) VALUES(?1,?2,?3)",
                    params![id, vec![i; 4096], vec![i; 32]],
                )?;
                ids.push(id);
            }
            db.set_playlist_tracks(playlist, &ids)?;
            for &id in &ids {
                db.trash_track(id)?;
            }
            let removed = db.trash_list()?;
            assert_eq!(removed.len(), ids.len());
            for row in removed {
                assert!(db.restore_trash(row.0)?.is_some());
            }
            let elapsed = started.elapsed();
            let mut runs = [0; 4];
            for (out, sql) in runs.iter_mut().zip(STATEMENTS) {
                *out = db
                    .conn
                    .prepare_cached(sql)?
                    .get_status(rusqlite::StatementStatus::Run);
            }
            eprintln!(
                "{count}-track save/remove/restore, cached={cached}: {elapsed:?}, runs={runs:?}"
            );
            assert_eq!(db.playlist_tracks(playlist)?, ids);
            assert!(db.trash_list()?.is_empty());
            let mut stmt = db.conn.prepare(
                "SELECT t.path,p.data,p.preview FROM tracks t JOIN wave_owners o ON o.track_id=t.id
                 JOIN wave_payloads p ON p.id=o.id ORDER BY t.id",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, runs))
        }
        // SQLite counts trigger subprograms in RUN, including the AFTER
        // UPDATE trigger on tracks. Calibrate each statement on the same schema.
        let (_, single) = run(true, 1)?;
        let (baseline, uncached) = run(false, 32)?;
        let (restored, cached) = run(true, 32)?;
        assert_eq!(baseline.len(), 32);
        assert_eq!(restored, baseline);
        assert_eq!(uncached, [0; 4]);
        for (i, sql) in STATEMENTS.iter().enumerate() {
            assert!(single[i] > 0, "{sql}");
            assert_eq!(cached[i], 32 * single[i], "{sql}");
        }
        Ok(())
    }

    #[test]
    fn cached_sync_statements_keep_each_tracks_bindings_separate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let tag = db.add_mytag(0, "Sync Test")?;
        let cases = [("alpha.mp3", "Alpha", 1.25), ("beta.mp3", "Beta", 3.5)];
        let mut ids = Vec::new();
        for (path, title, cue_at) in cases {
            let id = db.insert_track(&Track {
                path: path.into(),
                ..Default::default()
            })?;
            let mut track = db.track_at_path(path)?.unwrap();
            assert_eq!(id, track.id);
            track.title = title.into();
            db.update_track(&track)?;
            db.set_track_tag(id, tag, true)?;
            db.replace_cues(
                id,
                &[Cue {
                    id: 0,
                    track_id: id,
                    kind: CueKind::Memory,
                    slot: -1,
                    start: cue_at,
                    end: None,
                    color: 0,
                    comment: String::new(),
                    active_loop: false,
                }],
            )?;
            ids.push(id);
        }
        db.set_track_tag(ids[0], tag, false)?;
        for ((path, title, cue_at), id) in cases.into_iter().zip(ids.iter().copied()) {
            assert_eq!(db.track_at_path(path)?.unwrap().title, title);
            assert_eq!(db.cues(id)?[0].start, cue_at);
        }
        let tags = db.track_tags()?;
        assert!(!tags.contains_key(&ids[0]));
        assert!(tags[&ids[1]].contains(&tag));
        Ok(())
    }

    #[test]
    fn failed_playlist_replacement_can_be_caught_inside_an_outer_commit() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let make = |path: &str| {
            db.insert_track(&Track {
                path: path.into(),
                ..Default::default()
            })
        };
        let old = make("/old.wav")?;
        let first = make("/first.wav")?;
        let second = make("/second.wav")?;
        let list = db.create_node(0, "Original", NodeKind::Playlist, None)?;
        db.set_playlist_tracks(list, &[old])?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER fail_second_member BEFORE INSERT ON playlist_tracks
             WHEN new.seq=1 BEGIN SELECT RAISE(ABORT, 'second insert failed'); END;",
        )?;
        let tx = db.conn.unchecked_transaction()?;
        db.set_setting_checked("unrelated", "keep this edit")?;
        assert!(db.set_playlist_tracks(list, &[first, second]).is_err());
        tx.commit()?;
        assert_eq!(db.playlist_tracks(list)?, vec![old]);
        assert_eq!(
            db.setting_checked("unrelated")?.as_deref(),
            Some("keep this edit")
        );
        Ok(())
    }

    #[test]
    fn failed_playlist_commit_leaves_no_open_transaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let track = db.insert_track(&Track {
            path: "track.mp3".into(),
            ..Default::default()
        })?;
        let playlist = db.create_node(0, "Set", NodeKind::Playlist, None)?;
        db.set_playlist_tracks(playlist, &[track])?;

        db.conn.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        assert!(db.set_playlist_tracks(playlist, &[i64::MAX]).is_err());
        assert!(db.conn.is_autocommit());
        assert_eq!(db.playlist_tracks(playlist)?, [track]);
        Ok(())
    }

    #[test]
    fn new_playlist_and_ordered_membership_commit_together() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let first = db.insert_track(&Track {
            path: "first.mp3".into(),
            ..Default::default()
        })?;
        let second = db.insert_track(&Track {
            path: "second.mp3".into(),
            ..Default::default()
        })?;
        let parent = db.create_node(0, "Folder", NodeKind::Folder, None)?;
        let original = db.create_playlist_with_tracks(parent, "Original", &[first, second])?;

        for pragma in [
            "PRAGMA defer_foreign_keys=OFF",
            "PRAGMA defer_foreign_keys=ON",
        ] {
            db.conn.execute_batch(pragma)?;
            assert!(db
                .create_playlist_with_tracks(parent, "Broken copy", &[first, i64::MAX])
                .is_err());
            assert!(db.conn.is_autocommit());
            assert!(db
                .playlists()?
                .iter()
                .all(|node| node.name != "Broken copy"));
            assert_eq!(db.playlist_tracks(original)?, [first, second]);
            let memberships: i64 =
                db.conn
                    .query_row("SELECT COUNT(*) FROM playlist_tracks", [], |row| row.get(0))?;
            assert_eq!(memberships, 2);
        }

        let copy = db.create_playlist_with_tracks(parent, "Copy", &[second, first])?;
        assert_eq!(db.playlist_tracks(copy)?, [second, first]);
        assert_eq!(
            db.playlists()?
                .iter()
                .find(|node| node.id == copy)
                .map(|node| node.parent),
            Some(parent)
        );
        Ok(())
    }

    #[test]
    fn trash_wave_transfer_is_atomic_and_keeps_exact_bytes() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let path = "wav-audio.mp3";
        let live = db.insert_track(&Track {
            path: path.into(),
            ..Default::default()
        })?;
        let wave = vec![0x5eu8; 262_144];
        let preview = vec![0x42u8; 32_768];
        db.conn.execute(
            "INSERT INTO waves(track_id,legacy_data,preview) VALUES(?1,?2,?3)",
            params![live, wave, preview],
        )?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER fail_remove BEFORE DELETE ON tracks
            BEGIN SELECT RAISE(ABORT, 'removal failed'); END;",
        )?;
        assert!(db.trash_track(live).is_err());
        assert!(db.trash_list()?.is_empty());
        assert_eq!(db.track_by_path_checked(path)?, Some(live));

        db.conn.execute_batch("DROP TRIGGER fail_remove;")?;
        db.trash_track(live)?;
        assert_eq!(db.track_by_path_checked(path)?, None);
        let trash = db.trash_list()?[0].0;
        let removed: (Vec<u8>, Vec<u8>) = db.conn.query_row(
            "SELECT p.data,p.preview FROM trash t JOIN wave_owners o ON o.trash_id=t.id
             JOIN wave_payloads p ON p.id=o.id WHERE t.id=?1 AND t.wave IS NULL AND t.preview IS NULL",
            [trash], |r| Ok((r.get(0)?, r.get(1)?)))?;
        assert_eq!(removed, (wave.clone(), preview.clone()));

        db.conn.execute_batch(
            "BEGIN; CREATE TEMP TRIGGER fail_restore BEFORE DELETE ON trash
            BEGIN SELECT RAISE(ABORT, 'restore failed'); END;",
        )?;
        assert!(db.restore_trash(trash).is_err());
        assert!(!db.conn.is_autocommit());
        assert_eq!(db.track_by_path_checked(path)?, None);
        assert_eq!(db.trash_list()?.len(), 1);
        db.conn.execute_batch("ROLLBACK;")?;

        let restored = db.restore_trash(trash)?.expect("restored track");
        let payload: (Vec<u8>, Vec<u8>) = db.conn.query_row(
            "SELECT p.data,p.preview FROM wave_owners o JOIN wave_payloads p ON p.id=o.id WHERE o.track_id=?1",
            [restored], |r| Ok((r.get(0)?, r.get(1)?)))?;
        assert_eq!(payload, (wave, preview));
        assert!(db.trash_list()?.is_empty());
        Ok(())
    }

    #[test]
    fn restore_trash_and_sync_exclusion_are_one_edit() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let path = "/restored.wav";
        let id = db.insert_track(&Track {
            path: path.into(),
            ..Default::default()
        })?;
        db.trash_track(id)?;
        let trash = db.trash_list()?[0].0;
        let original = r#"["/restored.wav","/unrelated.wav"]"#;
        db.set_setting_checked("rb_removed_paths", original)?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER fail_clear_exclusion BEFORE INSERT ON settings
             WHEN new.key='rb_removed_paths'
             BEGIN SELECT RAISE(ABORT, 'settings unavailable'); END;",
        )?;
        assert!(db.restore_trash(trash).is_err());
        assert_eq!(db.track_by_path_checked(path)?, None);
        assert_eq!(db.trash_list()?[0].0, trash);
        assert_eq!(
            db.setting_checked("rb_removed_paths")?.as_deref(),
            Some(original)
        );
        db.conn
            .execute_batch("DROP TRIGGER fail_clear_exclusion;")?;
        assert_eq!(db.restore_trash(trash)?, Some(id));
        assert!(db.trash_list()?.is_empty());
        assert_eq!(
            db.setting_checked("rb_removed_paths")?.as_deref(),
            Some(r#"["/unrelated.wav"]"#),
        );
        Ok(())
    }

    #[test]
    fn restore_trash_does_not_replace_an_invalid_sync_exclusion_list() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let path = "/restored.wav";
        let id = db.insert_track(&Track {
            path: path.into(),
            ..Default::default()
        })?;
        db.trash_track(id)?;
        let trash = db.trash_list()?[0].0;
        db.set_setting_checked("rb_removed_paths", "invalid JSON")?;
        assert!(db.restore_trash(trash).is_err());
        assert_eq!(db.track_by_path_checked(path)?, None);
        assert_eq!(db.trash_list()?[0].0, trash);
        assert_eq!(
            db.setting_checked("rb_removed_paths")?.as_deref(),
            Some("invalid JSON"),
        );
        Ok(())
    }

    #[test]
    fn trash_restore_preserves_repeated_playlist_positions_in_sequence_order() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let add = |path: &str| {
            db.insert_track(&Track {
                path: path.into(),
                ..Default::default()
            })
        };
        let first = add("/first.wav")?;
        let repeated = add("/repeat.wav")?;
        let middle = add("/middle.wav")?;
        let last = add("/last.wav")?;
        let playlist = db.create_node(0, "Set", NodeKind::Playlist, None)?;
        // Deliberately store the later repeat first in physical row order.
        for (id, sequence) in [
            (repeated, 30),
            (first, 0),
            (middle, 20),
            (repeated, 10),
            (last, 40),
        ] {
            db.conn.execute(
                "INSERT INTO playlist_tracks(playlist_id,track_id,seq) VALUES(?1,?2,?3)",
                params![playlist, id, sequence],
            )?;
        }
        db.trash_track(repeated)?;
        let trash = db.trash_list()?[0].0;
        assert_eq!(db.restore_trash(trash)?, Some(repeated));
        assert_eq!(
            db.playlist_tracks(playlist)?,
            vec![first, repeated, middle, repeated, last]
        );
        Ok(())
    }

    #[test]
    fn forgetting_tracks_requires_the_reviewed_rows_and_undoes_partial_deletes() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        for path in ["one.wav", "two.wav"] {
            let id = db.insert_track(&Track {
                path: path.into(),
                ..Default::default()
            })?;
            db.trash_track(id)?;
        }
        let rows = db.trash_list()?;
        let selected = rows.iter().map(|row| row.0).collect();
        db.conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER reject_second BEFORE DELETE ON trash
             WHEN OLD.id={} BEGIN SELECT RAISE(ABORT, 'delete refused'); END;",
            rows[1].0
        ))?;
        assert!(db.forget_removed(&rows, &selected).is_err());
        assert_eq!(db.trash_list()?, rows);
        db.conn.execute_batch("DROP TRIGGER reject_second")?;
        let mut stale = rows.clone();
        stale[1].3.push_str(".old");
        assert!(db.forget_removed(&stale, &selected).is_err());
        assert_eq!(db.trash_list()?, rows);
        db.forget_removed(&rows, &selected)?;
        assert!(db.trash_list()?.is_empty());
        Ok(())
    }

    #[test]
    fn restoring_repeats_writes_each_playlist_once_and_rolls_back_a_late_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let add = |path: &str| {
            db.insert_track(&Track {
                path: path.into(),
                ..Default::default()
            })
        };
        let a = add("/first.wav")?;
        let b = add("/second.wav")?;
        let r = add("/repeat.wav")?;
        let first = db.create_playlist_with_tracks(0, "First", &[r, a, r, r, b, r])?;
        let second = db.create_playlist_with_tracks(0, "Second", &[b, r, a, r])?;
        db.trash_track(r)?;
        let trash = db.trash_list()?[0].0;
        // The end positions now extend beyond the shortened playlist.
        db.set_playlist_tracks(first, &[a])?;
        db.conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER reject_last BEFORE INSERT ON playlist_tracks
             WHEN NEW.playlist_id={second} AND NEW.seq=3
             BEGIN SELECT RAISE(ABORT, 'last entry refused'); END;"
        ))?;
        assert!(db.restore_trash(trash).is_err());
        assert!(db.conn.is_autocommit());
        drop(db);

        let db = Db::open(&path)?;
        assert_eq!(db.trash_list()?[0].0, trash);
        assert_eq!(db.playlist_tracks(first)?, [a]);
        assert_eq!(db.playlist_tracks(second)?, [b, a]);
        assert!(db.track(r).is_none());
        db.conn.execute_batch(
            "CREATE TEMP TABLE restored_rows(playlist INTEGER);
             CREATE TEMP TRIGGER count_restore AFTER INSERT ON playlist_tracks
             BEGIN INSERT INTO restored_rows VALUES(NEW.playlist_id); END;",
        )?;
        assert_eq!(db.restore_trash(trash)?, Some(r));
        assert_eq!(db.playlist_tracks(first)?, [r, a, r, r, r]);
        assert_eq!(db.playlist_tracks(second)?, [b, r, a, r]);
        for (pl, expected) in [(first, 5), (second, 4)] {
            let writes: i64 = db.conn.query_row(
                "SELECT count(*) FROM restored_rows WHERE playlist=?1",
                [pl],
                |row| row.get(0),
            )?;
            assert_eq!(writes, expected, "each final membership is inserted once");
        }
        Ok(())
    }

    #[test]
    fn trash_and_restore_keep_everything() {
        let dir = std::env::temp_dir().join(format!("recordbox_trash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("library.db")).unwrap();
        let mk = |p: &str| Track {
            path: p.into(),
            title: p.into(),
            artist: "X".into(),
            ..Default::default()
        };
        let a = db.insert_track(&mk("/a.mp3")).unwrap();
        let b = db.insert_track(&mk("/b.mp3")).unwrap();
        let c = db.insert_track(&mk("/c.mp3")).unwrap();
        let pl = db.create_node(0, "Set", NodeKind::Playlist, None).unwrap();
        db.set_playlist_tracks(pl, &[a, b, c]).unwrap();
        let tag = db.add_mytag(0, "Peak").unwrap();
        db.set_track_tag(b, tag, true).unwrap();
        db.save_cue(&Cue {
            id: 0,
            track_id: b,
            kind: CueKind::Hot,
            slot: 1,
            start: 3.0,
            end: None,
            color: 5,
            comment: "in".into(),
            active_loop: false,
        })
        .unwrap();
        db.save_grid(b, &BeatGrid::constant(0.2, 124.0, 1)).unwrap();
        db.trash_track(b).unwrap();
        assert!(db.track(b).is_none());
        assert_eq!(db.playlist_tracks(pl).unwrap(), vec![a, c]);
        let list = db.trash_list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(db.restore_trash(list[0].0).unwrap(), Some(b));
        assert_eq!(db.playlist_tracks(pl).unwrap(), vec![a, b, c]);
        assert_eq!(db.cues(b).unwrap()[0].comment, "in");
        assert!(db.grid(b).is_some());
        assert!(db.track_tags().unwrap()[&b].contains(&tag));
        assert!(db.trash_list().unwrap().is_empty());
        // Two removed from the middle come back in their places when restored newest first.
        db.trash_track(b).unwrap();
        db.trash_track(c).unwrap();
        assert_eq!(db.playlist_tracks(pl).unwrap(), vec![a]);
        let mut ids: Vec<i64> = db.trash_list().unwrap().into_iter().map(|e| e.0).collect();
        ids.sort_by(|x, y| y.cmp(x));
        for t in ids {
            db.restore_trash(t).unwrap();
        }
        assert_eq!(db.playlist_tracks(pl).unwrap(), vec![a, b, c]);
        // A track re-imported meanwhile is not duplicated.
        db.trash_track(a).unwrap();
        db.insert_track(&mk("/a.mp3")).unwrap();
        let t = db.trash_list().unwrap()[0].0;
        assert_eq!(db.restore_trash(t).unwrap(), None);
        assert_eq!(db.purge_trash(None).unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_gain_stays_unavailable() {
        let dir = std::env::temp_dir().join(format!("recordbox_gain_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("library.db")).unwrap();
        let id = db
            .insert_track(&Track {
                path: "/s.wav".into(),
                gain_db: f32::NAN,
                ..Default::default()
            })
            .unwrap();
        assert!(db.track(id).unwrap().gain_db.is_nan());
        // Through the trash (JSON) and back.
        db.trash_track(id).unwrap();
        let t = db.trash_list().unwrap()[0].0;
        let back = db.restore_trash(t).unwrap().unwrap();
        assert!(db.track(back).unwrap().gain_db.is_nan());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_spelling_survives_storage() {
        let dir = std::env::temp_dir().join(format!("recordbox_keytext_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("library.db")).unwrap();
        let mut t = Track {
            path: "/a.mp3".into(),
            key: crate::model::parse_key("7A"),
            key_text: "7A".into(),
            ..Default::default()
        };
        t.id = db.insert_track(&t).unwrap();
        assert_eq!(db.track(t.id).unwrap().key_text, "7A");
        t.set_key(crate::model::parse_key("Fm"));
        db.update_track(&t).unwrap();
        let back = db.track(t.id).unwrap();
        assert_eq!(
            (back.key_label(false), back.key_text.as_str()),
            ("Fm".to_string(), "")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_drive_path_lookup_preserves_exact_and_refuses_ambiguous_aliases() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let legacy = r"/C:/Music/À%20Mix.mp3";
        let native = r"c:\Music\À%20Mix.mp3";
        let legacy_id = db.insert_track(&Track {
            path: legacy.into(),
            ..Default::default()
        })?;
        let parsed =
            crate::importer::decode_location("file://localhost/C:/Music/%C3%80%2520Mix.mp3");
        assert_eq!(
            db.track_by_path_for_platform(&parsed, true)?,
            Some(legacy_id)
        );
        assert_eq!(
            db.track_by_path_for_platform(native, true)?,
            Some(legacy_id)
        );
        assert_eq!(db.track_by_path_for_platform(native, false)?, None);
        assert_eq!(
            db.track_by_path_for_platform(r"C:\Music\À Mix.mp3", true)?,
            None
        );
        assert_eq!(
            db.track_by_path_for_platform(r"C:\MUSIC\À%20Mix.mp3", true)?,
            None
        );
        for path in [
            r"\\?\C:\Music\mix.mp3",
            r"C:mix.mp3",
            "/home/Music/a.mp3",
            "file:///C:/Music/a.mp3",
        ] {
            assert!(windows_path_spellings(path).is_empty());
        }
        // Existing libraries can contain both exact spellings. New inserts are
        // guarded; seed the historical conflict directly for this lookup test.
        let native_id = db.insert_track_for_platform(
            &Track {
                path: native.into(),
                ..Default::default()
            },
            false,
        )?;
        assert_eq!(
            db.track_by_path_for_platform(native, true)?,
            Some(native_id)
        );
        assert_eq!(
            db.track_by_path_for_platform(legacy, true)?,
            Some(legacy_id)
        );
        assert!(db
            .track_by_path_for_platform("c:/Music/À%20Mix.mp3", true)
            .is_err());
        assert_eq!(db.track(legacy_id).unwrap().path, legacy);
        assert_eq!(db.track(native_id).unwrap().path, native);
        Ok(())
    }

    #[test]
    fn unc_relink_prefers_exact_spelling_and_refuses_ambiguous_aliases() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        // Simulate legacy rows without asking the host to resolve any UNC path.
        let seed = |path: &str| {
            db.insert_track_for_platform(
                &Track {
                    path: path.into(),
                    ..Default::default()
                },
                false,
            )
        };
        let native = r"\\NAS\Music\Straße\x\a.wav";
        let forward = "//NAS/Music/Straße/x/a.wav";
        let mixed = r"//NAS/Music\Straße/x/a.wav";
        let first = seed(native)?;
        assert_eq!(db.track_by_path_for_platform(mixed, true)?, Some(first));
        assert_eq!(db.track_by_path_for_platform(mixed, false)?, None);
        assert_eq!(
            db.track_by_path_for_platform("//NAS/Music/STRASSE/x/a.wav", true)?,
            None
        );
        let second = seed(forward)?;
        let distinct = seed("//NAS/Music/STRASSE/x/a.wav")?;
        assert_eq!(db.track_by_path_for_platform(native, true)?, Some(first));
        assert_eq!(db.track_by_path_for_platform(forward, true)?, Some(second));
        assert_eq!(
            db.track_by_path_for_platform(r"\\NAS\Music\STRASSE\x\a.wav", true)?,
            Some(distinct)
        );
        assert!(db.track_by_path_for_platform(mixed, true).is_err());
        assert!(db
            .set_track_path_for_platform(distinct, mixed, true)
            .is_err());
        for (id, path) in [
            (first, native),
            (second, forward),
            (distinct, "//NAS/Music/STRASSE/x/a.wav"),
        ] {
            assert_eq!(db.track(id).unwrap().path, path);
        }
        Ok(())
    }

    #[test]
    fn windows_drive_paths_with_special_components_are_exact_only() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        for (stored, alias) in [
            ("C:/Music/../sound.wav", r"c:\Music\..\sound.wav"),
            ("C:/Music/./sound.wav", r"c:\Music\.\sound.wav"),
            ("C:/Music//sound.wav", r"c:\Music\\sound.wav"),
            ("C:/Music/sound.wav:cover", r"c:\Music\sound.wav:cover"),
            ("C:/Music/", r"c:\Music\"),
            ("C:/Music/wha?t.wav", r"c:\Music\wha?t.wav"),
        ] {
            let id = db.insert_track_for_platform(
                &Track {
                    path: stored.into(),
                    ..Default::default()
                },
                false,
            )?;
            assert!(windows_path_spellings(stored).is_empty(), "{stored}");
            assert!(windows_path_spellings(alias).is_empty(), "{alias}");
            assert_eq!(db.track_by_path_for_platform(stored, true)?, Some(id));
            assert_eq!(db.track_by_path_for_platform(alias, true)?, None);
        }
        Ok(())
    }

    #[test]
    fn windows_path_writes_reject_split_identity_with_no_automatic_merge() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let item = |path: &str| Track {
            path: path.into(),
            ..Default::default()
        };
        let drive = db.insert_track_for_platform(&item(r"C:\Music\mix.wav"), true)?;
        let unc = db.insert_track_for_platform(&item(r"\\nas\Share\À%20Mix.wav"), true)?;
        let xml = crate::importer::decode_location("file://nas/Share/%C3%80%2520Mix.wav");
        assert_eq!(db.track_by_path_for_platform(&xml, true)?, Some(unc));
        assert_eq!(
            db.track_by_path_for_platform(r"//nas/Share/À%20Mix.wav", false)?,
            None
        );
        assert!(db
            .insert_track_for_platform(&item("/c:/Music/mix.wav"), true)
            .is_err());
        assert!(db.insert_track_for_platform(&item(&xml), true).is_err());
        assert!(db.set_track_path_for_platform(drive, &xml, true).is_err());
        assert_eq!(db.track(drive).unwrap().path, r"C:\Music\mix.wav");
        assert_eq!(db.track(unc).unwrap().path, r"\\nas\Share\À%20Mix.wav");
        // Re-spelling the same row is allowed, and does not replace its ID.
        db.set_track_path_for_platform(unc, "//nas/Share/À%20Mix.wav", true)?;
        assert_eq!(
            db.track_by_path_for_platform(r"\\nas\Share\À%20Mix.wav", true)?,
            Some(unc)
        );
        assert_eq!(
            db.track_by_path_for_platform("//nas/Share/À Mix.wav", true)?,
            None
        );
        assert_eq!(
            db.track_by_path_for_platform("//nas/share/À%20Mix.wav", true)?,
            None
        );
        for malformed in [
            r"\\?\UNC\nas\Share\mix.wav",
            r"\\.\Share\mix.wav",
            "//nas/share",
            r"\\nas\Share\..\file.wav",
            "///nas/share/file.wav",
        ] {
            assert!(windows_path_spellings(malformed).is_empty());
        }
        Ok(())
    }

    #[test]
    fn replace_cues_rolls_back_on_second_failed_insert_even_inside_a_transaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let track_id = db.insert_track(&Track {
            path: "/atomic-cues.wav".into(),
            ..Default::default()
        })?;
        let cue = |slot| Cue {
            id: 0,
            track_id,
            kind: CueKind::Hot,
            slot,
            start: f64::from(slot),
            end: None,
            color: 0,
            comment: String::new(),
            active_loop: false,
        };
        let original = db.save_cue(&cue(4))?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER fail_cue BEFORE INSERT ON cues WHEN NEW.slot = 2
            BEGIN SELECT RAISE(ABORT, 'second cue failed'); END;",
        )?;
        for nested in [false, true] {
            let tx = nested
                .then(|| db.conn.unchecked_transaction())
                .transpose()?;
            if nested {
                db.conn.execute(
                    "INSERT INTO settings(key,value) VALUES('unrelated','retained')",
                    [],
                )?;
            }
            assert!(db.replace_cues(track_id, &[cue(1), cue(2)]).is_err());
            let remaining = db.cues(track_id)?;
            assert_eq!(remaining.len(), 1);
            assert_eq!((remaining[0].id, remaining[0].slot), (original, 4));
            if let Some(tx) = tx {
                tx.commit()?;
            }
            assert!(db.conn.is_autocommit());
        }
        assert_eq!(
            db.conn.query_row(
                "SELECT value FROM settings WHERE key='unrelated'",
                [],
                |row| row.get::<_, String>(0)
            )?,
            "retained"
        );
        Ok(())
    }

    #[test]
    fn playlist_and_tag_delete_errors_keep_their_children() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let folder = db.create_node(0, "Folder", NodeKind::Folder, None)?;
        let child = db.create_node(folder, "Child", NodeKind::Playlist, None)?;
        let tag = db.add_mytag(0, "Tag")?;
        let tag_child = db.add_mytag(tag, "Tag child")?;
        db.conn.execute_batch(&format!(
            "CREATE TEMP TRIGGER fail_folder BEFORE DELETE ON playlists WHEN OLD.id={folder}
             BEGIN SELECT RAISE(ABORT, 'parent delete failed'); END;
             CREATE TEMP TRIGGER fail_tag BEFORE DELETE ON mytags WHEN OLD.id={tag}
             BEGIN SELECT RAISE(ABORT, 'parent delete failed'); END;"
        ))?;
        assert!(db.delete_node(folder).is_err());
        assert!(db.delete_mytag(tag).is_err());
        for (table, id) in [("playlists", child), ("mytags", tag_child)] {
            assert_eq!(
                db.conn.query_row(
                    &format!("SELECT count(*) FROM {table} WHERE id=?1"),
                    [id],
                    |row| row.get::<_, i64>(0)
                )?,
                1
            );
        }
        Ok(())
    }

    #[test]
    fn failed_nested_playlist_move_does_not_shift_destination_siblings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let folder = db.create_node(0, "Destination", NodeKind::Folder, None)?;
        let child = db.create_node(folder, "Keep order", NodeKind::Playlist, None)?;
        let outer = db.conn.unchecked_transaction()?;
        let unrelated = db.create_node(0, "Separate edit", NodeKind::Playlist, None)?;
        assert!(db.move_node(-1, folder, 0).is_err());
        outer.commit()?;
        let nodes = db.playlists()?;
        assert_eq!(nodes.iter().find(|n| n.id == child).unwrap().seq, 0);
        assert!(nodes.iter().any(|n| n.id == unrelated));
        Ok(())
    }

    #[test]
    fn trash_restore_retains_positions_when_legacy_playlist_sequences_are_tied() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let playlist = db.create_node(0, "Older order", NodeKind::Playlist, None)?;
        db.conn.execute_batch("INSERT INTO tracks(id,path) VALUES (1,'before.mp3'),(2,'removed.mp3'),(3,'after.mp3');")?;
        for track in [1, 2, 3, 2] {
            db.conn.execute(
                "INSERT INTO playlist_tracks(playlist_id,track_id,seq) VALUES(?1,?2,7)",
                params![playlist, track],
            )?;
        }
        assert_eq!(db.playlist_tracks(playlist)?, [1, 2, 3, 2]);
        db.trash_track(2)?;
        assert_eq!(db.playlist_tracks(playlist)?, [1, 3]);
        let restored = db.restore_trash(db.trash_list()?[0].0)?.unwrap();
        assert_eq!(db.playlist_tracks(playlist)?, [1, restored, 3, restored]);
        Ok(())
    }

    #[test]
    fn deleting_a_playlist_fails_safely_on_cycles_and_ignores_a_stale_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let folder = db.create_node(0, "Older folder", NodeKind::Folder, None)?;
        let nested = db.create_node(folder, "Nested", NodeKind::Folder, None)?;
        let orphan = db.create_node(999, "Keep orphan", NodeKind::Playlist, None)?;
        db.delete_node(999)?;
        let ids: std::collections::HashSet<_> = db.playlists()?.into_iter().map(|n| n.id).collect();
        assert_eq!(ids, [folder, nested, orphan].into_iter().collect());
        db.conn.execute(
            "UPDATE playlists SET parent=?2 WHERE id=?1",
            params![folder, nested],
        )?;
        assert!(db
            .delete_node(folder)
            .unwrap_err()
            .to_string()
            .contains("cyclic playlist folder"));
        assert_eq!(db.playlists()?.len(), 3);
        db.conn
            .execute("UPDATE playlists SET parent=0 WHERE id=?1", [folder])?;
        db.delete_node(folder)?;
        assert_eq!(db.playlists()?[0].id, orphan);
        assert_eq!(db.playlists()?.len(), 1);
        Ok(())
    }

    #[test]
    fn imported_tracks_append_in_order_without_rewriting_or_partly_committing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let playlist = db.create_node(0, "Import here", NodeKind::Playlist, None)?;
        db.conn.execute_batch("INSERT INTO tracks(id,path) VALUES (1,'one.mp3'),(2,'two.mp3'),(3,'three.mp3'),(4,'four.mp3');
            CREATE TEMP TRIGGER no_playlist_rewrite BEFORE DELETE ON playlist_tracks
            BEGIN SELECT RAISE(ABORT, 'retain original membership'); END;")?;
        let other = db.create_node(0, "Unaffected", NodeKind::Playlist, None)?;
        assert_eq!(db.import_playlist_count(other)?, Some(0));
        assert_eq!(db.import_playlist_count(-1)?, None);
        db.set_playlist_tracks(other, &[4])?;
        db.set_playlist_tracks(playlist, &[2, 2, 1])?;
        assert_eq!(
            db.append_missing_playlist_tracks(playlist, &[1, 3, 3, 2])?,
            1
        );
        assert_eq!(db.playlist_tracks(playlist)?, [2, 2, 1, 3]);
        assert_eq!(db.append_missing_playlist_tracks(playlist, &[1, 2, 3])?, 0);
        assert_eq!(db.append_missing_playlist_tracks(playlist, &[])?, 0);
        assert!(db
            .append_missing_playlist_tracks(playlist, &[4, 999])
            .is_err());
        assert_eq!(db.playlist_tracks(playlist)?, [2, 2, 1, 3]);
        assert_eq!(db.import_playlist_count(playlist)?, Some(4));
        assert_eq!(db.playlist_tracks(other)?, [4]);
        Ok(())
    }

    #[test]
    fn playlist_selection_appends_without_rewrites_or_stale_duplicate_decisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let playlist = db.create_node(0, "Dj set", NodeKind::Playlist, None)?;
        let folder = db.create_node(0, "Not a playlist", NodeKind::Folder, None)?;
        db.conn.execute_batch(
            "INSERT INTO tracks(id,path) VALUES (1,'one'),(2,'two'),(3,'three'),(4,'four');
            CREATE TEMP TRIGGER no_selection_rewrite BEFORE DELETE ON playlist_tracks
            BEGIN SELECT RAISE(ABORT, 'retain original membership'); END;",
        )?;
        db.conn.execute(
            "INSERT INTO playlist_tracks VALUES(?1, 1, 71),(?1, 1, 71)",
            [playlist],
        )?;
        assert_eq!(db.playlist_duplicate_count(playlist, &[1, 2, 1, 3, 3])?, 2);
        let added = db
            .append_playlist_selection(playlist, &[2], false)?
            .unwrap();
        assert_eq!((added.added, added.total), (1, 3));
        // An intervening edit makes track 2 a duplicate. Intentional incoming
        // repeats of 3 are retained exactly as on the original Skip path.
        let added = db
            .append_playlist_selection(playlist, &[1, 2, 1, 3, 3], true)?
            .unwrap();
        assert_eq!((added.added, added.total), (2, 5));
        assert_eq!(db.playlist_tracks(playlist)?, [1, 1, 2, 3, 3]);
        assert_eq!(
            db.append_playlist_selection(playlist, &[3, 1], false)?
                .unwrap()
                .added,
            2
        );
        assert_eq!(db.playlist_tracks(playlist)?, [1, 1, 2, 3, 3, 3, 1]);
        assert!(db
            .append_playlist_selection(playlist, &[4, 999], false)
            .is_err());
        assert_eq!(db.playlist_tracks(playlist)?, [1, 1, 2, 3, 3, 3, 1]);
        assert!(db.append_playlist_selection(folder, &[4], false).is_err());
        assert!(db.append_playlist_selection(-1, &[4], false).is_err());
        assert_eq!(db.playlist_duplicate_count(playlist, &[4])?, 0);
        let start: i64 = db.conn.query_row(
            "SELECT MIN(seq) FROM playlist_tracks WHERE playlist_id=?1",
            [playlist],
            |r| r.get(0),
        )?;
        assert_eq!(start, 71);
        Ok(())
    }

    #[test]
    fn skip_at_playlist_limit_counts_only_the_rows_that_would_be_appended() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let playlist = db.create_node(0, "At limit", NodeKind::Playlist, None)?;
        db.conn
            .execute_batch("INSERT INTO tracks(id,path) VALUES (1,'one'),(2,'two');")?;
        db.conn.execute(
            "WITH RECURSIVE rows(seq) AS (VALUES(1) UNION ALL SELECT seq+1 FROM rows WHERE seq<9999)
             INSERT INTO playlist_tracks SELECT ?1,1,seq FROM rows", [playlist],
        )?;
        assert!(db
            .append_playlist_selection(playlist, &[1, 2], false)
            .is_err());
        let added = db
            .append_playlist_selection(playlist, &[1, 2], true)?
            .unwrap();
        assert_eq!((added.added, added.total), (1, 10_000));
        assert!(db
            .append_playlist_selection(playlist, &[2, 1], true)?
            .is_none());
        assert_eq!(db.import_playlist_count(playlist)?, Some(10_000));
        Ok(())
    }

    #[test]
    fn duplicate_lookup_work_stays_bounded_on_a_skewed_large_playlist() -> Result<()> {
        use rusqlite::StatementStatus;
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let pl = db.create_node(0, "Large set", NodeKind::Playlist, None)?;
        db.conn.execute_batch(
            "INSERT INTO tracks(id,path) VALUES(1,'redundant'),(2,'last'),(3,'missing');",
        )?;
        db.conn.execute(
            "WITH RECURSIVE rows(seq) AS (VALUES(1) UNION ALL SELECT seq+1 FROM rows WHERE seq<10000)
             INSERT INTO playlist_tracks SELECT ?1,CASE WHEN seq=10000 THEN 2 ELSE 1 END,seq FROM rows", [pl],
        )?;
        let mut probe = db.conn.prepare(PLAYLIST_MEMBERSHIP_SQL)?;
        for (track, expected) in [(2, true), (3, false)] {
            probe.reset_status(StatementStatus::VmStep);
            probe.reset_status(StatementStatus::Sort);
            assert_eq!(
                probe.query_row(params![pl, track], |r| r.get::<_, bool>(0))?,
                expected
            );
            // A budget tests actual work rather than the planner's wording;
            // the per-playlist scan on this fixture takes tens of thousands.
            assert!(probe.get_status(StatementStatus::VmStep) < 256);
            assert_eq!(probe.get_status(StatementStatus::Sort), 0);
        }
        Ok(())
    }

    #[test]
    fn busy_playlist_edit_returns_without_waiting_and_restores_connection_timeout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let playlist = db.create_node(0, "Set", NodeKind::Playlist, None)?;
        db.conn
            .execute_batch("INSERT INTO tracks(id,path) VALUES (1,'one'),(2,'two');")?;
        db.set_playlist_tracks(playlist, &[1])?;
        db.conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let writer = Connection::open(&path)?;
        writer
            .execute_batch("BEGIN IMMEDIATE; UPDATE tracks SET title='other writer' WHERE id=1;")?;
        let start = std::time::Instant::now();
        let error = db
            .append_playlist_selection(playlist, &[2], false)
            .err()
            .expect("busy transaction");
        assert!(error.to_string().contains("library is busy"), "{error:#}");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "inherited the five-second wait"
        );
        assert_eq!(
            db.conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
            5_000
        );
        assert!(db.conn.is_autocommit());
        assert_eq!(db.playlist_tracks(playlist)?, [1]);
        writer.execute_batch("COMMIT;")?;
        assert_eq!(
            db.append_playlist_selection(playlist, &[2], false)?
                .unwrap()
                .total,
            2
        );
        assert_eq!(db.playlist_tracks(playlist)?, [1, 2]);
        assert_eq!(
            db.conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
            5_000
        );
        Ok(())
    }

    #[test]
    fn reopening_existing_library_restores_additive_reverse_lookup_indexes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        db.conn.execute_batch(
            "DROP INDEX pt_track; DROP INDEX tt_tag; DROP INDEX he_track; DROP INDEX tm_b;",
        )?;
        drop(db);
        let db = Db::open(&path)?;
        for (table, column, index) in [
            ("playlist_tracks", "track_id", "pt_track"),
            ("track_tags", "tag_id", "tt_tag"),
            ("history_entries", "track_id", "he_track"),
            ("track_matches", "b", "tm_b"),
        ] {
            let plan = db.conn.query_row(
                &format!("EXPLAIN QUERY PLAN SELECT * FROM {table} WHERE {column}=42"),
                [],
                |row| row.get::<_, String>(3),
            )?;
            assert!(plan.contains(index), "{plan}");
        }
        Ok(())
    }

    #[test]
    fn upgrades_with_backup_and_refuses_newer() {
        let dir = std::env::temp_dir().join(format!("recordbox_schema_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("library.db");
        // An old, unversioned library.
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(
                "CREATE TABLE tracks(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL);",
            )
            .unwrap();
        }
        let db = Db::open(&p).unwrap();
        let v: i64 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        drop(db);
        let backups = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".bak.db"))
            .count();
        assert_eq!(backups, 1);
        // Reopening the current version makes no new backup.
        drop(Db::open(&p).unwrap());
        assert_eq!(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".bak.db"))
                .count(),
            1
        );
        // A newer schema is refused.
        Connection::open(&p)
            .unwrap()
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
        assert!(Db::open(&p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previews_are_kept_apart_from_the_detailed_waveforms() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let a = db.insert_track(&Track {
            path: "/a.mp3".into(),
            ..Default::default()
        })?;
        let b = db.insert_track(&Track {
            path: "/b.mp3".into(),
            ..Default::default()
        })?;
        let wave = Waveform::default();
        db.save_wave(a, &wave, &[1, 2, 3])?;
        db.save_wave(b, &wave, &[4])?;
        // Analysing a track again replaces its preview.
        db.save_wave(a, &wave, &[9, 9])?;
        assert_eq!(
            db.previews()?,
            std::collections::HashMap::from([(a, vec![9u8, 9]), (b, vec![4u8])])
        );
        // A removed track takes its preview along and brings it back.
        db.trash_track(b)?;
        assert_eq!(db.previews()?.get(&b), None);
        let removed = db.trash_list()?[0].0;
        assert_eq!(db.restore_trash(removed)?, Some(b));
        assert_eq!(db.previews()?.get(&b), Some(&vec![4u8]));
        db.delete_track(a)?;
        assert_eq!(db.previews()?.get(&a), None);
        // The preview triggers still follow changes to legacy inline rows.
        let old = db.insert_track(&Track {
            path: "/old.mp3".into(),
            ..Default::default()
        })?;
        db.conn
            .execute("INSERT INTO waves VALUES(?1,x'02',x'04')", [old])?;
        db.conn
            .execute("UPDATE waves SET preview=x'0506' WHERE track_id=?1", [old])?;
        assert_eq!(db.previews()?.get(&old), Some(&vec![5u8, 6]));
        db.conn
            .execute("DELETE FROM waves WHERE track_id=?1", [old])?;
        assert_eq!(db.previews()?.get(&old), None);
        // The list is read from the side table alone, never from the waveform rows.
        db.conn
            .execute("DELETE FROM wave_previews WHERE track_id=?1", [b])?;
        assert!(db.has_wave(b)? && db.previews()?.is_empty());
        Ok(())
    }

    #[test]
    fn an_earlier_library_gets_its_previews_copied_without_a_schema_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = dir.path().join("library.db");
        let db = Db::open(&library)?;
        let a = db.insert_track(&Track {
            path: "/a.mp3".into(),
            ..Default::default()
        })?;
        db.save_wave(a, &Waveform::default(), &[7, 7, 7])?;
        // As an earlier version left it: the same schema version, no side table and no triggers.
        // A waveform row whose track is gone must not stop the library from opening.
        db.conn.execute_batch(
            "DROP TRIGGER wave_preview_stored; DROP TRIGGER wave_preview_changed;
             DROP TRIGGER wave_preview_removed; DROP TABLE wave_previews;
             PRAGMA foreign_keys=OFF;
             INSERT INTO waves(track_id,legacy_data,preview) VALUES(999,x'02',x'01');",
        )?;
        drop(db);
        let db = Db::open(&library)?;
        assert_eq!(
            db.previews()?,
            std::collections::HashMap::from([(a, vec![7u8, 7, 7])])
        );
        // The format version did not change, so no upgrade backup is written.
        let backups = std::fs::read_dir(dir.path())?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".bak.db"))
            .count();
        assert_eq!(backups, 0);
        // A later start finds the table and reads no waveform row again.
        db.conn.execute("DELETE FROM wave_previews", [])?;
        drop(db);
        assert!(Db::open(&library)?.previews()?.is_empty());
        Ok(())
    }

    fn legacy_analysis_library(path: &Path, json: &str) -> Result<Db> {
        let db = Db::open(path)?;
        db.conn
            .execute_batch("DROP TABLE rb_anlz; PRAGMA user_version = 4;")?;
        db.set_setting_checked("rb_anlz", json)?;
        Ok(db)
    }

    #[test]
    fn migrates_indexed_analysis_paths_and_keeps_the_legacy_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = dir.path().join("library.db");
        let path = r#"C:\Music\DJ's "Cut".mp3"#;
        let base = r#"C:\Library\ANLZ0000"#;
        let unmapped = "removed.mp3";
        let json = serde_json::to_string(&std::collections::BTreeMap::from([
            (path, base),
            (unmapped, "other-analysis"),
        ]))?;
        // Keep the old connection open so the backup must include the committed WAL.
        let legacy = legacy_analysis_library(&library, &json)?;
        let read_only = Db {
            conn: Connection::open_with_flags(
                &library,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?,
        };
        assert_eq!(
            read_only.rb_analysis_paths()?,
            vec![path.to_owned(), unmapped.to_owned()]
        );
        let version: i64 = read_only
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 4);
        drop(read_only);
        let db = Db::open(&library)?;
        assert_eq!(db.setting_checked("rb_anlz")?, None);
        assert_eq!(db.rb_analysis_base(path), Some(PathBuf::from(base)));
        assert_eq!(
            db.rb_analysis_base(unmapped),
            Some(PathBuf::from("other-analysis"))
        );
        let plan: String = db.conn.query_row(
            "EXPLAIN QUERY PLAN SELECT base FROM rb_anlz WHERE path=?1",
            [path],
            |r| r.get(3),
        )?;
        assert!(plan.contains("SEARCH rb_anlz USING PRIMARY KEY"), "{plan}");

        let backup = std::fs::read_dir(dir.path())?
            .filter_map(|entry| entry.ok())
            .find(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("library.v4-") && name.ends_with(".bak.db")
            })
            .expect("pre-upgrade database backup");
        let old =
            Connection::open_with_flags(backup.path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let version: i64 = old.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 4);
        let saved: String =
            old.query_row("SELECT value FROM settings WHERE key='rb_anlz'", [], |r| {
                r.get(0)
            })?;
        assert_eq!(saved, json);

        db.set_rb_analysis_base(path, Some(Path::new("replacement")))?;
        assert_eq!(
            db.rb_analysis_base(path),
            Some(PathBuf::from("replacement"))
        );
        db.set_rb_analysis_base(path, None)?;
        drop(db);
        drop(legacy);
        let reopened = Db::open(&library)?;
        assert_eq!(reopened.rb_analysis_base(path), None);
        assert_eq!(reopened.rb_analysis_paths()?, vec![unmapped.to_owned()]);
        Ok(())
    }

    #[test]
    fn keeps_an_unreadable_analysis_map_and_refuses_cleanup() -> Result<()> {
        let raw = |db: &Db| -> rusqlite::Result<(String, String)> {
            db.conn.query_row(
                "SELECT typeof(value),hex(value) FROM settings WHERE key='rb_anlz'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        };
        for malformed in [
            r#"'{"existing.mp3": []}'"#,
            "X'7B7D'",
            "CAST(X'FF' AS TEXT)",
        ] {
            let dir = tempfile::tempdir()?;
            let library = dir.path().join("library.db");
            let legacy = legacy_analysis_library(&library, "{}")?;
            legacy.conn.execute_batch(&format!(
                "UPDATE settings SET value={malformed} WHERE key='rb_anlz'"
            ))?;
            let saved = raw(&legacy)?;
            let track = legacy.insert_track(&Track {
                path: "existing.mp3".into(),
                ..Default::default()
            })?;
            assert!(legacy.rb_analysis_paths().is_err());
            drop(legacy);

            let db = Db::open(&library)?;
            assert!(db.track(track).is_some());
            assert_eq!(raw(&db)?, saved);
            assert_eq!(
                db.rb_analysis_paths().unwrap_err().to_string(),
                UNVERIFIED_ANALYSIS_PATHS
            );
            db.set_rb_analysis_base("new.mp3", Some(Path::new("new-analysis")))?;
            assert_eq!(
                db.rb_analysis_base("new.mp3"),
                Some(PathBuf::from("new-analysis"))
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod write_safety_tests {
    use super::*;

    #[test]
    fn write_errors_are_logged_each_time_and_offered_once_per_kind() {
        let mut errors = WriteErrors::default();
        errors.report("set_playlist_tracks", "disk full");
        errors.report("set_playlist_tracks", "disk full");
        errors.report("save_grid", "database is locked");
        assert_eq!(errors.pending.len(), 2);
        assert!(
            errors.pending[0].contains("set_playlist_tracks")
                && errors.pending[0].contains("disk full")
        );
        assert!(errors.pending[1].contains("save_grid"));
        assert_eq!(logged::<i64, String>(Ok(7), "insert_track"), Some(7));
    }

    #[test]
    fn the_checkpointer_takes_over_wal_checkpoints_and_stops_with_its_owner() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let autocheckpoint = |db: &Db| -> Result<i64> {
            Ok(db
                .conn
                .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))?)
        };
        assert!(autocheckpoint(&db)? > 0);
        let checkpointer = WalCheckpointer::start_every(&db, std::time::Duration::from_millis(10))
            .expect("a file library runs in WAL mode");
        assert_eq!(autocheckpoint(&db)?, 0);
        db.set_setting("checkpoint_probe", "1");
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(checkpointer);
        assert_eq!(db.setting("checkpoint_probe").as_deref(), Some("1"));
        // An in-memory library has no log to checkpoint.
        assert!(WalCheckpointer::start(&Db::open(Path::new(":memory:"))?).is_none());
        Ok(())
    }

    #[test]
    fn oversized_idle_wal_shrinks_only_after_the_reader_and_writer_release() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let wal = dir.path().join("library.db-wal");
        let db = Db::open(&path)?;
        db.conn.execute_batch(
            "PRAGMA wal_autocheckpoint=0; CREATE TABLE big(b BLOB);
             PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        let reader = Connection::open(&path)?;
        reader.execute_batch("BEGIN; SELECT count(*) FROM big;")?;
        let worker = WalCheckpointer::connection(&path)?;
        let timeout: i64 = worker.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        assert_eq!(timeout, 0);

        const LIMIT: u64 = 65_536;
        let mut version = None;
        let mut tick = || WalCheckpointer::tick(&worker, &wal, &mut version, LIMIT);
        db.conn
            .execute("INSERT INTO big VALUES(zeroblob(262144))", [])?;
        tick()?;
        tick()?;
        assert!(wal.metadata()?.len() > LIMIT);
        let visible: i64 = reader.query_row("SELECT count(*) FROM big", [], |row| row.get(0))?;
        assert_eq!(visible, 0, "the reader keeps its earlier snapshot");
        reader.execute_batch("COMMIT")?;
        db.conn.execute_batch("BEGIN IMMEDIATE")?;
        tick()?;
        assert!(wal.metadata()?.len() > LIMIT);
        db.conn.execute_batch("ROLLBACK")?;
        tick()?;
        assert_eq!(wal.metadata()?.len(), 0, "no extra write required");

        db.conn
            .execute("INSERT INTO big VALUES(zeroblob(262144))", [])?;
        tick()?;
        assert!(wal.metadata()?.len() > LIMIT, "wait for a quiet interval");
        tick()?;
        assert_eq!(wal.metadata()?.len(), 0);
        db.conn
            .execute("INSERT INTO big VALUES(zeroblob(16))", [])?;
        tick()?;
        tick()?;
        assert!(wal.metadata()?.len() > 0, "keep a small log for reuse");
        let bytes: i64 =
            reader.query_row("SELECT sum(length(b)) FROM big", [], |row| row.get(0))?;
        assert_eq!(bytes, 2 * 262_144 + 16);
        Ok(())
    }

    #[test]
    fn the_write_ahead_log_shrinks_back_after_a_large_batch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let limit: i64 = db
            .conn
            .query_row("PRAGMA journal_size_limit", [], |r| r.get(0))?;
        assert_eq!(limit, WAL_SIZE_LIMIT);
        // With a small limit on this connection, a large write grows the log, and the next
        // write after a full checkpoint truncates it to the limit.
        db.conn.execute_batch("PRAGMA journal_size_limit=65536; PRAGMA wal_autocheckpoint=0; CREATE TABLE big(b BLOB);")?;
        let blob = vec![7u8; 1 << 20];
        for _ in 0..8 {
            db.conn.execute("INSERT INTO big(b) VALUES (?1)", [&blob])?;
        }
        let wal = path.with_file_name("library.db-wal");
        let grown = std::fs::metadata(&wal)?.len();
        assert!(grown > 4 << 20, "{grown}");
        db.conn
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); INSERT INTO big(b) VALUES (x'00');")?;
        let shrunk = std::fs::metadata(&wal)?.len();
        assert!(
            shrunk <= 65_536 * 2,
            "the log returns to its limit ({shrunk} bytes)"
        );
        Ok(())
    }
}
