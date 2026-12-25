//! Read-only rekordbox library health (#201).
//!
//! Facts about one private snapshot of `master.db`: file size and free pages,
//! planner statistics, encryption settings, SQLite's quick check, Cloud
//! Library Sync bookkeeping, owning devices, analysis and the location audit
//! (#200). The live library is copied, never locked or opened, and nothing
//! here writes to it. Optimizing and restoring stay with
//! `rekordbox-db-helper`, run with rekordbox, its agent and Recordbox closed.
//!
//! Planner statistics are a fact about the file, never a finding: in a
//! measured test, statistics for every flag index made rekordbox slower
//! (#197). The panel does not suggest optimizing.
use super::{
    locations::{self, Audit, Progress, Remap, Stage},
    Evidence,
};
use crate::rbimport::media::MediaMapping;
use anyhow::{bail, ensure, Context as _, Result};
use rusqlite::{types::Value, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// Recordbox's interface is in English. The panel's user-facing words live
/// here so a later translation has one place to start.
pub(crate) mod text {
    pub const BUTTON: &str = "Check library health and file locations";
    pub const BUTTON_HOVER: &str = "Read a private snapshot and file metadata. Nothing is imported, relocated, optimized or written.";
    pub const FAILED: &str = "Library check failed.";
    pub const STOPPED: &str = "Library check stopped early.";
    pub const NOT_STARTED: &str = "Could not start library check.";
    pub const RECOVER_FIRST: &str = "Recover the interrupted write-back first.";

    pub const DATABASE: &str = "Database file";
    pub const SNAPSHOT: &str = "Read from a private snapshot. The integrity check passed.";
    pub const ENCRYPTED: &str = "Decrypted with rekordbox's SQLCipher 4 settings (a file with other settings would not open)";
    pub const INTEGRITY: &str = "integrity_check on the copy";
    pub const QUICK_CHECK_WARM: &str = "quick_check, run after it with the pages cached";
    pub const COPYING: &str = "Copying the library and its write-ahead log…";
    pub const CHECKING: &str = "Checking the copy's integrity…";
    pub const LOCATING: &str = "Checking file locations…";
    pub const CANCEL: &str = "Cancel";
    pub const CANCELLING: &str = "Stopping the check…";
    pub const UNENCRYPTED: &str =
        "Unencrypted SQLite file. rekordbox's own master.db is encrypted.";
    pub const VACUUM: &str = "A VACUUM would reclaim the free pages. It makes the file smaller and does not change how rekordbox plans its queries.";
    pub const STATISTICS_PRESENT: &str = "Planner statistics present";
    pub const STATISTICS_ABSENT: &str = "No planner statistics";
    pub const STATISTICS_NOTE: &str = "A fact about the file, not a problem. A flag index has at most 20 distinct leading values on a table of 100 rows or more. In measured tests, statistics for every flag index made rekordbox slower, and five targeted rows made rekordboxAgent read less. The database helper guide has the measurements.";

    pub const SYNC: &str = "Cloud Library Sync and computers";
    pub const SYNC_RECORDED: &str = "Cloud Library Sync bookkeeping is recorded";
    pub const SYNC_NONE: &str = "This library records no Cloud Library Sync.";
    pub const SYNC_UNKNOWN: &str = "The snapshot cannot establish how many rows are pending. Check Cloud Library Sync in rekordbox.";
    pub const SYNC_ROWS: &str = "Rows above the received sync counter, including removed rows";
    pub const SYNC_LIMIT: &str = "A snapshot cannot show whether sync is running now. A computer set up as a clone of another shares its identifiers.";
    pub const NOT_RECORDED: &str = "not recorded";
    pub const THIS_DEVICE: &str = "this library's device";
    pub const SERVICE_LOCAL: &str = "local files";
    pub const SERVICE_DROPBOX: &str = "rekordbox cloud (Dropbox)";

    pub const ANALYSIS: &str = "Analysis";
    pub const NOT_ANALYSED: &str = "entries without rekordbox analysis (Sampler captures excluded)";
    pub const ANALYSIS_MISSING: &str =
        "entries whose analysis file is not in this library's analysis folder";
    pub const NOT_READ: &str = "entries rekordbox never read (file type 0, no length). The file may be empty, cut short or not audio.";

    pub const LOCATIONS: &str = "File locations";
    pub const LOCATIONS_NOTE: &str = "File metadata only. Nothing is moved, relocated, downloaded or removed, and rekordbox's cloud entries are left as they are. A move suggestion rests on the relative path and the recorded size only: it is advice, not proof that two files hold the same audio.";
    pub const FILTER_HINT: &str = "Filter by title, artist, path or flag";
    pub const ALL: &str = "All";
    pub const EXPORT_TITLE: &str = "Save the location report";
    pub const EXPORT_PRIVATE: &str =
        "Reports hold your library's titles and paths. Keep them private.";
    pub const EXPORT_FAILED: &str = "Could not save the report.";
    pub const EXPORT_STOPPED: &str = "Saving the report stopped early.";
    pub const UNRESOLVED: &str =
        "Missing, unverified and other computers' entries by recorded location";
    pub const LOOK_UNDER: &str = "Look under a folder…";
    pub const LOOK_UNDER_HOVER: &str =
        "Choose the folder on this computer that holds the same files. Only file metadata is read.";
    pub const REMAPS: &str = "Also look under these folders";
    pub const REMAPS_HINT: &str = r"D:, \\NAS\Music or /Volumes/Music";
    pub const REMAP_CHOOSE: &str = "Choose local folder…";
    pub const REMAP_REMOVE: &str = "Remove";
    pub const STALE: &str = "The folders changed. Check again to use them.";

    pub const MAINTENANCE: &str = "Maintenance";
    pub const MAINTENANCE_NOTE: &str = "Recordbox never optimizes, vacuums or restores rekordbox's database. rekordbox-db-helper does that as a separate command, after a backup. It refuses while rekordbox, its agent or Recordbox holds the library.";
    pub const HELPER_GUIDE: &str = "Database helper guide";
    pub const HELPER_URL: &str =
        "https://github.com/fantuz/recordbox/blob/main/docs/REKORDBOX-DB-HELPER.md";

    pub const BYTES: &str = "bytes";
    pub const WAL: &str = "write-ahead log";
    pub const PAGES: &str = "pages";
    pub const FREE_PAGES: &str = "free pages";
    pub const PAGE: &str = "page";
    pub const ITERATIONS: &str = "iterations";
    pub const INDEX_DETAILS: &str = "Show index coverage";
    pub const INDEX_PRESENT: &str = "sqlite_stat1 present";
    pub const INDEX_ABSENT: &str = "sqlite_stat1 absent";
    pub const FLAG_INDEX: &str = "flag index";
    pub const FLAG_INDEXES: &str = "flag indexes";
    pub const INDEXES_DESCRIBED: &str = "indexes described";
    pub const DESCRIBED: &str = "described";
    pub const TARGETED: &str = "of the helper's targeted indexes described";
    pub const LAST_SYNC: &str = "last sync";
    pub const RECEIVED: &str = "Highest cloud change received (lastUpdateCount)";
    pub const LOCAL_COUNTER: &str = "local change counter (localUpdateCount)";
    pub const DEVICES: &str = "Recorded devices";
    pub const OWNERS: &str = "Entries by owning device";
    pub const SERVICES: &str = "Entries by service";
    pub const SERVICE: &str = "service";
    pub const REMOVED: &str = "removed entries kept as Cloud Library Sync tombstones";
    pub const ACTIVE_ENTRIES: &str = "active entries";
    pub const TWIN_PAIRS: &str = "cloud twins";
    pub const CLOUD_OLDER: &str = "cloud entry older";
    pub const LOCAL_OLDER: &str = "local entry older";
    pub const SHARED_PATHS: &str = "paths that more than one entry answers to";
    pub const SHOWN_OF: &str = "shown of";
    pub const EXPORT_CSV: &str = "Export as CSV…";
    pub const EXPORT_JSON: &str = "Export as JSON…";
    pub const EXPORT_SAVED: &str = "Saved";
    pub const ORIGINAL: &str = "Original:";
    pub const FOUND: &str = "Found:";
    pub const TWIN_ENTRY: &str = "Twin entry";
    pub const ROOT: &str = "Recorded location";
    pub const DEVICE: &str = "device";
    pub const DATABASE_ID: &str = "database";
}

/// Indexes that `rekordbox-db-helper optimize --profile targeted` describes.
const TARGETED_INDEXES: [&str; 5] = [
    "content_cue_rb_local_deleted",
    "content_file_rb_local_deleted",
    "content_file_rb_local_deleted_rb_in_progress_rb_local_file_status_rb_process_type_rb_priority",
    "djmd_content__u_u_i_d",
    "djmd_content_rb_local_deleted",
];

/// The SQLCipher settings the copy was opened with. They are the
/// connection's settings: a file written with other settings would not have
/// opened, so they also describe the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cipher {
    pub page_size: String,
    pub kdf: String,
    pub kdf_iter: String,
    pub hmac: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Statistics {
    /// `sqlite_stat1`, `sqlite_stat4` and the like.
    pub tables: Vec<String>,
    /// Rows formatted once on the snapshot worker, in table and index order.
    pub index_rows: Vec<String>,
    /// Explicit indexes with a matching `sqlite_stat1` row.
    pub described: usize,
    /// `table.index` with at most 20 distinct leading values on 100+ rows,
    /// measured directly.
    pub flag_indexes: Vec<String>,
    pub described_flags: usize,
    /// How many of the helper's five targeted indexes have a row.
    pub targeted: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Database {
    pub encrypted: bool,
    pub file_bytes: u64,
    pub wal_bytes: u64,
    pub page_size: u64,
    pub pages: u64,
    pub free_pages: u64,
    pub cipher: Option<Cipher>,
    /// The full `integrity_check`, run first on the cold copy.
    pub integrity_time: Duration,
    pub quick_check: String,
    /// Run after the integrity check, so its pages are cached.
    pub quick_check_time: Duration,
    pub statistics: Statistics,
}

impl Database {
    pub(crate) fn reclaimable(&self) -> u64 {
        self.free_pages.saturating_mul(self.page_size)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Owner {
    pub device: String,
    pub name: Option<String>,
    pub entries: usize,
    pub this_device: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Uploads {
    #[default]
    Unknown,
    NotRecorded,
    Pending(i64),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SyncFacts {
    pub evidence: Evidence,
    pub uploads: Uploads,
    /// `ServiceID` and its number of active entries. `0` is local, `2` Dropbox.
    pub services: Vec<(String, usize)>,
    pub owners: Vec<Owner>,
    /// Removed entries that Cloud Library Sync keeps as tombstones.
    pub removed: usize,
}

impl SyncFacts {
    pub(crate) fn service_label(id: &str) -> Option<&'static str> {
        match id {
            "" | "0" => Some(text::SERVICE_LOCAL),
            "2" => Some(text::SERVICE_DROPBOX),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Analysis {
    pub not_analysed: usize,
    pub missing_files: usize,
    pub not_read: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub database: Database,
    pub sync: SyncFacts,
    pub analysis: Analysis,
    pub locations: Audit,
}

// SQLCipher can answer PRAGMA page_size with a decimal string, whereas
// ordinary SQLite returns an integer. Reject invalid counts in either form.
pub(in crate::rbimport) fn page_counter(c: &Connection, sql: &str) -> Result<u64> {
    match c.query_row(sql, [], |r| r.get::<_, Value>(0))? {
        Value::Integer(n) => Ok(n.try_into()?),
        Value::Text(s) => Ok(s.trim().parse()?),
        _ => bail!("Invalid snapshot page counter"),
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn strings(c: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut st = c.prepare(sql)?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Planner statistics as recorded, and flag indexes measured directly, as
/// `rekordbox-db-helper status` does.
fn statistics(c: &Connection) -> Result<Statistics> {
    let tables = strings(
        c,
        "SELECT name FROM sqlite_master WHERE type='table' AND name GLOB 'sqlite_stat*' ORDER BY name",
    )?;
    let mut described: HashSet<(String, String)> = HashSet::new();
    if tables.iter().any(|t| t == "sqlite_stat1") {
        let mut st = c.prepare("SELECT tbl, idx FROM sqlite_stat1 WHERE idx IS NOT NULL AND lower(tbl) <> 'agentregistry'")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        described = rows.collect::<rusqlite::Result<_>>()?;
    }
    let indexes: Vec<(String, String)> = {
        let mut st = c.prepare(
            "SELECT tbl_name, name FROM sqlite_master
             WHERE type='index' AND name NOT LIKE 'sqlite_autoindex%'
               AND lower(tbl_name) <> 'agentregistry' ORDER BY tbl_name, name",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut rows_in: HashMap<String, i64> = HashMap::new();
    let mut flag_indexes = Vec::new();
    let mut described_flags = 0;
    let mut index_rows = Vec::with_capacity(indexes.len());
    let mut covered = 0;
    let mut targeted = 0;
    for key @ (table, index) in &indexes {
        let present = described.contains(key);
        covered += usize::from(present);
        // Orphaned rows and names attached to a different table are not coverage.
        targeted += usize::from(present && TARGETED_INDEXES.contains(&index.as_str()));
        let status = if present {
            text::INDEX_PRESENT
        } else {
            text::INDEX_ABSENT
        };
        index_rows.push(format!("{status} · {table}.{index}"));
        // An expression index has no column name.
        let column: Option<String> = c
            .query_row(
                "SELECT name FROM pragma_index_info(?1) ORDER BY seqno LIMIT 1",
                [index],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(column) = column else { continue };
        let rows = match rows_in.get(table) {
            Some(&n) => n,
            None => {
                let n = c.query_row(
                    &format!("SELECT count(*) FROM {}", quoted(table)),
                    [],
                    |r| r.get::<_, i64>(0),
                )?;
                rows_in.insert(table.clone(), n);
                n
            }
        };
        if rows < 100 {
            continue;
        }
        let distinct: i64 = c.query_row(
            &format!(
                "SELECT count(*) FROM (SELECT DISTINCT {col} FROM {table}
                 WHERE {col} IS NOT NULL LIMIT 21)",
                col = quoted(&column),
                table = quoted(table)
            ),
            [],
            |r| r.get(0),
        )?;
        if distinct <= 20 {
            flag_indexes.push(format!("{table}.{index}"));
            if let Some(row) = index_rows.last_mut() {
                row.push_str(" · ");
                row.push_str(text::FLAG_INDEX);
            }
            if present {
                described_flags += 1;
            }
        }
    }
    Ok(Statistics {
        tables,
        index_rows,
        described: covered,
        flag_indexes,
        described_flags,
        targeted,
    })
}

fn database(c: &Connection, encrypted: bool) -> Result<Database> {
    let start = Instant::now();
    let quick_check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    let quick_check_time = start.elapsed();
    let page_size = page_counter(c, "PRAGMA page_size")?;
    ensure!(page_size > 0, "Invalid snapshot page size.");
    let setting = |sql: &str| {
        c.query_row(sql, [], |r| r.get::<_, Value>(0))
            .ok()
            .map(crate::rbimport::text)
            .unwrap_or_default()
    };
    let cipher = encrypted.then(|| Cipher {
        page_size: setting("PRAGMA cipher_page_size"),
        kdf: setting("PRAGMA cipher_kdf_algorithm"),
        kdf_iter: setting("PRAGMA kdf_iter"),
        hmac: setting("PRAGMA cipher_hmac_algorithm"),
    });
    Ok(Database {
        encrypted,
        page_size,
        pages: page_counter(c, "PRAGMA page_count")?,
        free_pages: page_counter(c, "PRAGMA freelist_count")?,
        cipher,
        quick_check,
        quick_check_time,
        statistics: statistics(c)?,
        ..Database::default()
    })
}

/// `column` of `djmdContent` when this schema has it, otherwise NULL.
fn content_column(c: &Connection, column: &'static str) -> Result<&'static str> {
    let probe = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    Ok(if probe.column_index(column).is_ok() {
        column
    } else {
        "NULL"
    })
}

const ACTIVE: &str = "(rb_local_deleted = 0 OR rb_local_deleted IS NULL)";

fn sync(c: &Connection, evidence: Evidence) -> Result<SyncFacts> {
    let counted = |sql: String| -> Result<Vec<(String, usize)>> {
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, Value>(0).map(crate::rbimport::text)?,
                r.get::<_, i64>(1)?.max(0) as usize,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let by = |column: &'static str| -> Result<Vec<(String, usize)>> {
        let column = content_column(c, column)?;
        let mut rows = counted(format!(
            "SELECT {column}, count(*) FROM djmdContent WHERE {ACTIVE} GROUP BY 1"
        ))?;
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(rows)
    };
    let names: HashMap<String, String> = (|| -> Result<HashMap<String, String>> {
        let mut st = c.prepare("SELECT ID, Name FROM djmdDevice")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, Value>(0).map(crate::rbimport::text)?,
                r.get::<_, Value>(1).map(crate::rbimport::text)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })()
    .unwrap_or_default();
    let owners = if content_column(c, "DeviceID")? == "NULL" {
        Vec::new()
    } else {
        by("DeviceID")?
            .into_iter()
            .map(|(device, entries)| Owner {
                name: names.get(&device).filter(|n| !n.is_empty()).cloned(),
                this_device: evidence.device.as_deref() == Some(device.as_str()),
                device,
                entries,
            })
            .collect()
    };
    let services = if content_column(c, "ServiceID")? == "NULL" {
        Vec::new()
    } else {
        by("ServiceID")?
    };
    let removed: i64 = c.query_row(
        "SELECT count(*) FROM djmdContent WHERE rb_local_deleted = 1",
        [],
        |r| r.get(0),
    )?;
    let uploads = match crate::rbimport::writeback::preflight::snapshot_pending(c, &evidence) {
        Ok(Some(rows)) => Uploads::Pending(rows),
        Ok(None) => Uploads::NotRecorded,
        Err(_) => Uploads::Unknown,
    };
    Ok(SyncFacts {
        evidence,
        uploads,
        services,
        owners,
        removed: removed.max(0) as usize,
    })
}

/// `AnalysisDataPath`, `FileType` and `Length` of active entries.
fn analysis_rows(c: &Connection) -> Result<Vec<(String, String, i64)>> {
    let length = content_column(c, "Length")?;
    let mut st = c.prepare(&format!(
        "SELECT AnalysisDataPath, FileType, {length} FROM djmdContent WHERE {ACTIVE}"
    ))?;
    let rows = st.query_map([], |r| {
        let text = |i: usize| r.get::<_, Value>(i).map(crate::rbimport::text);
        Ok((
            text(0)?,
            text(1)?.trim().to_owned(),
            text(2)?.trim().parse::<f64>().unwrap_or(0.0) as i64,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The importer's analysis check: the recorded analysis file must be a local
/// file in this library's analysis folder. Sampler captures (`FileType` 64)
/// are never analysed, so they are left out of the first count.
fn analysis(rows: &[(String, String, i64)], share: &Path, progress: &Progress) -> Option<Analysis> {
    let mut out = Analysis::default();
    for (i, (path, file_type, length)) in rows.iter().enumerate() {
        if i % 256 == 0 && progress.cancelled() {
            return None;
        }
        let capture = file_type == "64";
        if path.trim().is_empty() {
            if !capture {
                out.not_analysed += 1;
            }
        } else if crate::rbimport::catalog_asset(share, path).is_none() {
            out.missing_files += 1;
        }
        if !capture && matches!(file_type.as_str(), "" | "0") && *length <= 0 {
            out.not_read += 1;
        }
    }
    Some(out)
}

/// Check the library in `dir`, whose analysis folder is `share`. `mapping`
/// is the import's music folder mapping; `remaps` are the panel's folders.
/// Runs on a worker: it copies the library and reads file metadata. A cancel
/// request is honoured between steps; the copy and its integrity check run
/// to their end first.
pub(super) fn inspect(
    dir: &Path,
    share: &Path,
    mapping: Option<&MediaMapping>,
    remaps: &[Remap],
    progress: &Progress,
) -> Result<Report> {
    let stop = || -> Result<()> {
        ensure!(!progress.cancelled(), locations::text::CANCELLED);
        Ok(())
    };
    ensure!(
        !crate::rbimport::writeback::pending(dir)?,
        text::RECOVER_FIRST
    );
    for remap in remaps {
        remap.verify()?;
    }
    progress.set_stage(Stage::Copying);
    let root = tempfile::tempdir()?;
    let snapshot = crate::rbimport::snapshot(dir, root.path())?;
    stop()?;
    progress.set_stage(Stage::Checking);
    let file = snapshot.path().join("master.db");
    let file_bytes = file.metadata()?.len();
    let wal_bytes = std::fs::metadata(snapshot.path().join("master.db-wal")).map_or(0, |m| m.len());
    let encrypted = crate::rbimport::snapshot_cipher_salt(&file)?.is_some();
    let mut timings = crate::db::desktop_timings::SnapshotTimings::default();
    let c = crate::rbimport::open_checked_snapshot(&file, encrypted, false, Some(&mut timings))?;
    stop()?;
    let database = Database {
        file_bytes,
        wal_bytes,
        integrity_time: timings.integrity,
        ..database(&c, encrypted)?
    };
    let sync = sync(&c, Evidence::read(&c))?;
    let analysis_rows = analysis_rows(&c)?;
    let entries = locations::read_entries(&c)?;
    let sampler_slots = locations::read_sampler_slots(&c);
    drop(c);
    // The copy is removed before any audio or analysis file is looked at.
    snapshot.close()?;
    drop(root);
    let analysis = analysis(&analysis_rows, share, progress).context(locations::text::CANCELLED)?;
    let probe = locations::HostProbe::new(mapping.cloned());
    let cx = locations::Context {
        dbid: sync.evidence.dbid.as_deref(),
        device: sync.evidence.device.as_deref(),
        sampler_slots: &sampler_slots,
        remaps,
    };
    let locations = locations::classify_with(entries, &cx, &probe, progress)
        .context(locations::text::CANCELLED)?;
    Ok(Report {
        database,
        sync,
        analysis,
        locations,
    })
}

#[cfg(test)]
mod tests;
