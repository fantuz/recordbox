//! Inspect, verify and optimize a rekordbox 6/7 `master.db` without changing its tables.
//!
//! By default `optimize` compacts a copy and preserves planner statistics. Experimental
//! statistics profiles can make Cloud Library Sync slower even when a benchmark improves.
//!
//! Every command that only reads works on a private copy or opens the file immutable,
//! so the live library is never locked or written while inspecting it.

use rusqlite::{types::ValueRef, Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// The SQLCipher passphrase of rekordbox 6/7 `master.db` (the same value recordbox uses).
pub const MASTER_DB_KEY: &str = "402fd482c38817c35ffa8ffb8c7d93143b749e7d315df7a81732a1ff43608497";

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn fail<T>(msg: impl Into<String>) -> Result<T> {
    Err(msg.into().into())
}

// ---------------------------------------------------------------------------------------
// Opening

/// A `file:` URI for `path`, so SQLite options such as `immutable=1` can be passed.
pub fn file_uri(path: &Path, query: &str) -> Result<String> {
    let abs = fs::canonicalize(path)?;
    let path = abs.to_str().ok_or("database path is not valid UTF-8")?;
    #[cfg(windows)]
    let normalized = path.replace('\\', "/");
    #[cfg(windows)]
    let path = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let mut out = String::from("file:");
    if path.as_bytes().get(1) == Some(&b':') {
        out.push('/');
    }
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out.push('?');
    out.push_str(query);
    Ok(out)
}

fn keyed(conn: Connection) -> Result<Connection> {
    conn.pragma_update(None, "key", MASTER_DB_KEY)?;
    // Fails here, not later, when the key or the file is wrong.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(conn)
}

/// Read-only and immutable: no locks, no `-wal`/`-shm` files created next to `path`.
/// Only for files nothing else is writing (copies, backups, a library whose program is closed).
pub fn open_immutable(path: &Path) -> Result<Connection> {
    let uri = file_uri(path, "mode=ro&immutable=1")?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    keyed(Connection::open_with_flags(uri, flags)?)
}

/// Read-write, for working copies only.
pub fn open_rw(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    keyed(Connection::open_with_flags(path, flags)?)
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Sidecars that exist or whose absence could not be verified.
pub fn sidecars(path: &Path) -> Vec<PathBuf> {
    ["-wal", "-shm", "-journal"]
        .iter()
        .map(|s| sidecar(path, s))
        .filter(|p| p.try_exists().unwrap_or(true))
        .collect()
}

/// Copies a stable database/WAL pair to an empty, private directory. Reject a
/// changing source instead of interpreting pages from two different revisions.
pub fn snapshot(src: &Path, dir: &Path) -> Result<PathBuf> {
    Ok(snapshot_with_sizes(src, dir)?.path)
}

/// File sizes from the same verified revision, before SQLite can fold the
/// private WAL into its database. A missing WAL differs from a zero-byte WAL.
pub struct Snapshot {
    pub path: PathBuf,
    pub main_bytes: u64,
    pub wal_bytes: Option<u64>,
}

pub fn snapshot_with_sizes(src: &Path, dir: &Path) -> Result<Snapshot> {
    fs::create_dir_all(dir)?;
    let dst = dir.join("master.db");
    if dst.try_exists()? || !sidecars(&dst).is_empty() {
        return fail("snapshot directory already contains a database or sidecars");
    }
    let wal = sidecar(src, "-wal");
    let copy_wal = sidecar(&dst, "-wal");
    let fingerprint = || -> Result<_> {
        if sidecar(src, "-journal").try_exists()? {
            return fail("rollback journal present, close rekordbox before retrying");
        }
        Ok((
            sha256_file(src)?,
            wal.try_exists()?.then(|| sha256_file(&wal)).transpose()?,
        ))
    };
    let before = fingerprint()?;
    let main_bytes = fs::copy(src, &dst)?;
    let wal_bytes = before
        .1
        .is_some()
        .then(|| fs::copy(&wal, &copy_wal))
        .transpose()?;
    if fingerprint()? != before
        || sha256_file(&dst)? != before.0
        || (before.1.is_some() && Some(sha256_file(&copy_wal)?) != before.1)
    {
        return fail("library changed during the snapshot, close rekordbox before retrying");
    }
    if before.1.is_some() {
        let c = open_rw(&dst)?;
        checkpoint(&c)?;
    }
    Ok(Snapshot {
        path: dst,
        main_bytes,
        wal_bytes,
    })
}

/// The usual location of `master.db` for the current user, when there is one.
pub fn default_master_db() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| {
            PathBuf::from(a)
                .join("Pioneer")
                .join("rekordbox")
                .join("master.db")
        })
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Pioneer/rekordbox/master.db"))
    } else {
        None
    }
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The first 16 bytes of an SQLCipher file: its key-derivation salt.
pub fn salt(path: &Path) -> Result<[u8; 16]> {
    let mut s = [0u8; 16];
    fs::File::open(path)?.read_exact(&mut s)?;
    Ok(s)
}

// ---------------------------------------------------------------------------------------
// Inspection

fn text(c: &Connection, sql: &str) -> String {
    c.query_row(sql, [], |r| {
        Ok(match r.get_ref(0)? {
            ValueRef::Null => String::new(),
            ValueRef::Integer(i) => i.to_string(),
            ValueRef::Real(f) => f.to_string(),
            ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
            ValueRef::Blob(b) => hex(b),
        })
    })
    .unwrap_or_default()
}

/// An integer result; SQLCipher answers some pragmas (`page_size`, ...) as text.
fn int(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| {
        Ok(match r.get_ref(0)? {
            ValueRef::Integer(i) => i,
            ValueRef::Text(t) => String::from_utf8_lossy(t).trim().parse().unwrap_or(-1),
            ValueRef::Real(f) => f as i64,
            _ => -1,
        })
    })
    .unwrap_or(-1)
}

fn strings(c: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut st = c.prepare(sql)?;
    let v = st
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(v)
}

/// Encryption parameters that must stay identical, or rekordbox cannot open the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CipherSettings {
    pub page_size: String,
    pub kdf_iter: String,
    pub hmac: String,
    pub kdf: String,
}

pub fn cipher_settings(c: &Connection) -> CipherSettings {
    CipherSettings {
        page_size: text(c, "PRAGMA cipher_page_size"),
        kdf_iter: text(c, "PRAGMA kdf_iter"),
        hmac: text(c, "PRAGMA cipher_hmac_algorithm"),
        kdf: text(c, "PRAGMA cipher_kdf_algorithm"),
    }
}

#[derive(Debug)]
pub struct Inventory {
    pub page_size: i64,
    pub page_count: i64,
    pub freelist: i64,
    pub journal_mode: String,
    /// The build's reported default. Unsupported pragmas return no row.
    pub default_cache_size: Option<i64>,
    pub tables: i64,
    pub indexes: i64,
    pub stats_tables: Vec<String>,
    pub stat1_rows: i64,
    pub stat4_rows: i64,
    pub tracks: i64,
    pub cipher: CipherSettings,
}

pub fn inventory(c: &Connection) -> Result<Inventory> {
    let stats_tables = strings(
        c,
        "SELECT name FROM sqlite_master WHERE type='table' AND name GLOB 'sqlite_stat[0-9]*' ORDER BY name",
    )?;
    // -1 means absent, as for stat1 in earlier reports. A real empty table
    // has zero rows. Propagate errors when a present table cannot be read.
    let count = |table: &str, sql: &str| -> rusqlite::Result<i64> {
        if stats_tables.iter().any(|name| name == table) {
            c.query_row(sql, [], |r| r.get(0))
        } else {
            Ok(-1)
        }
    };
    Ok(Inventory {
        page_size: int(c, "PRAGMA page_size"),
        page_count: int(c, "PRAGMA page_count"),
        freelist: int(c, "PRAGMA freelist_count"),
        journal_mode: text(c, "PRAGMA journal_mode"),
        default_cache_size: c
            .query_row("PRAGMA default_cache_size", [], |r| r.get(0))
            .optional()?,
        tables: int(
            c,
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        ),
        indexes: int(c, "SELECT count(*) FROM sqlite_master WHERE type='index'"),
        stat1_rows: count("sqlite_stat1", "SELECT count(*) FROM sqlite_stat1")?,
        stat4_rows: count("sqlite_stat4", "SELECT count(*) FROM sqlite_stat4")?,
        stats_tables,
        tracks: int(
            c,
            "SELECT count(*) FROM djmdContent WHERE rb_local_deleted = 0",
        ),
        cipher: cipher_settings(c),
    })
}

/// Most distinct values a leading index column may hold and still count as a flag.
/// Real lookup columns (IDs, UUIDs, artist IDs) have thousands.
pub const FLAG_MAX_VALUES: i64 = 20;

/// Indexes whose leading column holds at most [`FLAG_MAX_VALUES`] distinct values, measured
/// directly (no statistics needed). Low selectivity alone does not predict performance.
pub fn unselective_indexes(c: &Connection) -> Result<Vec<(String, String, i64, i64)>> {
    let mut out = vec![];
    let idx: Vec<(String, String)> = {
        let mut st = c.prepare("SELECT name, tbl_name FROM sqlite_master WHERE type='index' AND name NOT LIKE 'sqlite_autoindex_%'")?;
        let v = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        v
    };
    for (name, table) in idx {
        let col: Option<String> = c
            .query_row(
                &format!(
                    "SELECT name FROM pragma_index_info('{}') ORDER BY seqno LIMIT 1",
                    name.replace('\'', "''")
                ),
                [],
                |r| r.get(0),
            )
            .ok();
        let Some(col) = col else { continue };
        let rows = int(c, &format!("SELECT count(*) FROM \"{table}\""));
        if rows < 100 {
            continue;
        }
        let distinct = int(
            c,
            &format!("SELECT count(DISTINCT \"{col}\") FROM \"{table}\""),
        );
        if (0..=FLAG_MAX_VALUES).contains(&distinct) {
            out.push((table, name, rows, distinct));
        }
    }
    Ok(out)
}

/// A digest of every user table's rows and of the user schema. Two files with the same
/// digest hold the same rekordbox data, whatever their page layout or planner statistics.
pub fn logical_digest(c: &Connection) -> Result<String> {
    digest_tables(c, false)
}

fn digest_tables(c: &Connection, include_statistics: bool) -> Result<String> {
    let tables = strings(
        c,
        if include_statistics {
            "SELECT name FROM sqlite_master WHERE type='table' AND (name NOT GLOB 'sqlite_*' OR name GLOB 'sqlite_stat[1-4]') ORDER BY name"
        } else {
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT GLOB 'sqlite_*' ORDER BY name"
        },
    )?;
    let mut all = Sha256::new();
    for name in tables {
        let cols = strings(
            c,
            &format!(
                "SELECT name FROM pragma_table_info('{}') ORDER BY cid",
                name.replace('\'', "''")
            ),
        )?;
        let order: Vec<String> = cols
            .iter()
            .map(|c| format!("\"{}\"", c.replace('"', "\"\"")))
            .collect();
        let mut st = c.prepare(&format!(
            "SELECT * FROM \"{}\" ORDER BY {}",
            name.replace('"', "\"\""),
            order.join(",")
        ))?;
        let n = st.column_count();
        let mut q = st.query([])?;
        let mut h = Sha256::new();
        let mut count = 0u64;
        while let Some(r) = q.next()? {
            count += 1;
            for i in 0..n {
                match r.get_ref(i)? {
                    ValueRef::Null => h.update([0u8]),
                    ValueRef::Integer(v) => {
                        h.update([1u8]);
                        h.update(v.to_le_bytes())
                    }
                    ValueRef::Real(v) => {
                        h.update([2u8]);
                        h.update(v.to_le_bytes())
                    }
                    ValueRef::Text(v) => {
                        h.update([3u8]);
                        h.update((v.len() as u64).to_le_bytes());
                        h.update(v)
                    }
                    ValueRef::Blob(v) => {
                        h.update([4u8]);
                        h.update((v.len() as u64).to_le_bytes());
                        h.update(v)
                    }
                }
            }
        }
        all.update(name.as_bytes());
        all.update(count.to_le_bytes());
        all.update(h.finalize());
    }
    for s in strings(c, "SELECT type || '|' || name || '|' || coalesce(sql,'') FROM sqlite_master WHERE name NOT GLOB 'sqlite_*' ORDER BY type, name")? {
        all.update(s.as_bytes());
    }
    Ok(hex(&all.finalize()))
}

pub struct Checks {
    pub integrity: Vec<String>,
    pub cipher_integrity: Vec<String>,
    pub millis: u128,
}

/// `full`: `integrity_check` plus `cipher_integrity_check`. Otherwise `quick_check` only.
pub fn checks(c: &Connection, full: bool) -> Result<Checks> {
    let t = Instant::now();
    let integrity = strings(
        c,
        if full {
            "PRAGMA integrity_check"
        } else {
            "PRAGMA quick_check"
        },
    )?;
    let cipher_integrity = if full {
        strings(c, "PRAGMA cipher_integrity_check")?
    } else {
        vec![]
    };
    Ok(Checks {
        integrity,
        cipher_integrity,
        millis: t.elapsed().as_millis(),
    })
}

impl Checks {
    pub fn ok(&self) -> bool {
        self.integrity == ["ok"] && self.cipher_integrity.is_empty()
    }
}

// ---------------------------------------------------------------------------------------
// Optimizing

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Experimental statistics for the five indexes in [`TARGETED_INDEXES`] only, then
    /// compaction. Every other index keeps SQLite's default estimates.
    Targeted,
    /// Experimental statistics for flag indexes only, then compaction.
    Flags,
    /// Experimental statistics for every index (`sqlite_stat1` only), then compaction.
    Full,
    /// Compact without creating, deleting or refreshing planner statistics.
    #[default]
    VacuumOnly,
}

impl Profile {
    pub fn parse(s: &str) -> Option<Profile> {
        match s {
            "targeted" => Some(Profile::Targeted),
            "flags" => Some(Profile::Flags),
            "full" => Some(Profile::Full),
            "vacuum" => Some(Profile::VacuumOnly),
            _ => None,
        }
    }
}

/// The indexes that `--profile targeted` describes. Without statistics, SQLite 3.33 (the
/// version rekordboxAgent 3.3.0 bundles) joins `contentCue` to `djmdContent` through the
/// `rb_local_deleted` flag index instead of `UUID`, which walks every active track for every
/// cue. These rows tell the planner that the flags match about 100 rows per value and
/// that `UUID` is unique.
pub const TARGETED_INDEXES: [&str; 5] = [
    "content_cue_rb_local_deleted",
    "content_file_rb_local_deleted",
    "content_file_rb_local_deleted_rb_in_progress_rb_local_file_status_rb_process_type_rb_priority",
    "djmd_content__u_u_i_d",
    "djmd_content_rb_local_deleted",
];

/// The targeted indexes this library lacks. `--profile targeted` refuses unless it is empty.
pub fn missing_targeted_indexes(c: &Connection) -> Result<Vec<&'static str>> {
    let mut missing = vec![];
    for idx in TARGETED_INDEXES {
        let n: i64 = c.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
            [idx],
            |r| r.get(0),
        )?;
        if n == 0 {
            missing.push(idx);
        }
    }
    Ok(missing)
}

/// Whether the library already holds exactly what `--profile targeted` writes: one
/// `sqlite_stat1` row for each of the five indexes in the tuned shape, no other rows and no
/// `sqlite_stat4`. Anything else (no statistics, full `ANALYZE` output, older experiments)
/// counts as not in place.
pub fn targeted_statistics_in_place(c: &Connection) -> Result<bool> {
    let exists = |name: &str| -> Result<bool> {
        let n: i64 = c.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    };
    if !exists("sqlite_stat1")? || exists("sqlite_stat4")? {
        return Ok(false);
    }
    let rows: Vec<(Option<String>, String)> = c
        .prepare("SELECT idx, stat FROM sqlite_stat1")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    if rows.len() != TARGETED_INDEXES.len() {
        return Ok(false);
    }
    let mut seen = [false; 5];
    for (idx, stat) in rows {
        let Some(pos) = idx
            .as_deref()
            .and_then(|i| TARGETED_INDEXES.iter().position(|t| *t == i))
        else {
            return Ok(false);
        };
        let Ok(nums) = stat
            .split_whitespace()
            .map(str::parse::<i64>)
            .collect::<std::result::Result<Vec<_>, _>>()
        else {
            return Ok(false);
        };
        let Some(&n) = nums.first() else {
            return Ok(false);
        };
        let cap = |k: i64| n.min(k);
        let expected = match pos {
            0 | 1 | 4 => vec![n, cap(100)],
            2 => vec![n, cap(100), cap(100), cap(100), cap(100), cap(50)],
            // The UUID row keeps whatever ANALYZE measured; only its shape is fixed.
            _ => {
                if nums.len() != 2 {
                    return Ok(false);
                }
                nums.clone()
            }
        };
        if seen[pos] || nums != expected {
            return Ok(false);
        }
        seen[pos] = true;
    }
    Ok(true)
}

fn checkpoint(c: &Connection) -> Result<()> {
    let busy: i64 = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy != 0 {
        return fail("could not checkpoint the working copy");
    }
    Ok(())
}

/// Applies `profile` to a working copy opened read-write.
pub fn apply_profile(c: &Connection, profile: Profile) -> Result<()> {
    if profile == Profile::Targeted {
        let missing = missing_targeted_indexes(c)?;
        if !missing.is_empty() {
            return fail(format!(
                "this library lacks {}; the targeted profile was measured on rekordbox 7.3.0's schema. Nothing was changed",
                missing.join(", ")
            ));
        }
    }
    if profile != Profile::VacuumOnly {
        // stat4 is left out on purpose: rekordbox's own SQLite build may ignore it, and
        // the measurements behind this tool were taken with stat1 alone.
        c.execute_batch("ANALYZE; DROP TABLE IF EXISTS sqlite_stat4;")?;
        if profile == Profile::Targeted {
            let list = TARGETED_INDEXES
                .iter()
                .map(|i| format!("'{i}'"))
                .collect::<Vec<_>>()
                .join(", ");
            c.execute_batch(&format!(
                "DELETE FROM sqlite_stat1 WHERE idx IS NULL OR idx NOT IN ({list});"
            ))?;
            // ANALYZE says each flag value matches half the table. That is true, but it
            // also turns plans that walk a flag index (GROUP BY UUID, whole-table joins)
            // into slower full-index scans. Recording about 100 rows per flag value keeps
            // the flags just less attractive than an unanalyzed index (SQLite assumes 10),
            // which is all the agent's queries need, and leaves those other plans alone.
            c.execute_batch(&format!(
                "UPDATE sqlite_stat1 SET stat = CAST(stat AS INTEGER) || ' ' || min(100, CAST(stat AS INTEGER)) \
                 WHERE idx IN ('{}', '{}', '{}'); \
                 UPDATE sqlite_stat1 SET stat = CAST(stat AS INTEGER) || ' ' || min(100, CAST(stat AS INTEGER)) || ' ' || \
                 min(100, CAST(stat AS INTEGER)) || ' ' || min(100, CAST(stat AS INTEGER)) || ' ' || \
                 min(100, CAST(stat AS INTEGER)) || ' ' || min(50, CAST(stat AS INTEGER)) WHERE idx = '{}';",
                TARGETED_INDEXES[0], TARGETED_INDEXES[1], TARGETED_INDEXES[4], TARGETED_INDEXES[2]
            ))?;
            // ANALYZE emits no index rows for empty tables. Never replace the library
            // with a result that the next scheduled check would immediately rewrite.
            if !targeted_statistics_in_place(c)? {
                return fail("could not produce all five targeted statistics. A target table may be empty. Nothing was changed");
            }
        }
        if profile == Profile::Flags {
            c.execute_batch(
                "WITH p AS (SELECT rowid r, CAST(stat AS INTEGER) n, \
                 CAST(substr(stat, instr(stat, ' ') + 1) AS INTEGER) k FROM sqlite_stat1 WHERE idx IS NOT NULL) \
                 DELETE FROM sqlite_stat1 WHERE rowid IN (SELECT r FROM p WHERE k * 20 < n);",
            )?;
        }
    }
    c.execute_batch("VACUUM;")?;
    checkpoint(c)
}

#[derive(Debug, Default, Clone)]
pub struct Options {
    pub profile: Option<Profile>,
    pub dry_run: bool,
    /// Tests turn this off; real runs always refuse while rekordbox or recordbox runs.
    pub skip_process_check: bool,
}

#[derive(Debug)]
pub struct OptimizeReport {
    pub before_sha256: String,
    pub after_sha256: String,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub digest: String,
    pub stat1_rows: i64,
    pub backup: Option<PathBuf>,
    pub integrity_millis: u128,
    pub replaced: bool,
}

/// Names of running programs that may hold the library open (this helper excluded).
pub fn library_programs_running() -> Result<Vec<String>> {
    let me = std::process::id().to_string();
    let out = if cfg!(windows) {
        Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .output()
    } else {
        Command::new("ps").args(["-A", "-o", "pid=,comm="]).output()
    };
    let out = out?;
    if !out.status.success() || out.stdout.is_empty() {
        return fail("could not check whether rekordbox is running");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut found: Vec<String> = text
        .lines()
        .filter_map(|l| {
            // tasklist: "name.exe","1234",...   ps: "1234 /path/to/name"
            let (name, pid) = if cfg!(windows) {
                let f = csv_fields(l.trim());
                (f.first()?.clone(), f.get(1)?.clone())
            } else {
                let (pid, name) = l.trim().split_once(char::is_whitespace)?;
                (name.trim().to_string(), pid.to_string())
            };
            let name = name.rsplit(['/', '\\']).next().unwrap_or("").to_string();
            let lower = name.to_ascii_lowercase();
            ((lower.starts_with("rekordbox") || lower.starts_with("recordbox")) && pid != me)
                .then_some(name)
        })
        .collect();
    found.sort();
    found.dedup();
    Ok(found)
}

fn guard(live: &Path, opts: &Options) -> Result<()> {
    if !opts.skip_process_check {
        let running = library_programs_running()?;
        if !running.is_empty() {
            return fail(format!(
                "close these first (rekordboxAgent too, from the tray): {}",
                running.join(", ")
            ));
        }
    }
    let side = sidecars(live);
    if !side.is_empty() {
        return fail(format!(
            "{} exists or cannot be checked. Close rekordbox and check file permissions before retrying.",
            side[0].display()
        ));
    }
    Ok(())
}

// SQLite's integrity checks alone can accept an empty file or an unrelated
// database. Check for the track table and its key columns even in an empty library.
fn require_library(c: &Connection) -> Result<()> {
    c.prepare("SELECT ID, FolderPath FROM main.djmdContent LIMIT 0")
        .map_err(|_| "expected a rekordbox master.db with a djmdContent track table")?;
    Ok(())
}

/// `dir/base`, or `dir/base-2`, `-3`, ... so an existing backup is never overwritten.
pub fn unused_name(dir: &Path, base: &str) -> PathBuf {
    let mut p = dir.join(base);
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base}-{n}"));
        n += 1;
    }
    p
}

// Keep a disposable copy's backups separate from those of master.db in the same folder.
fn optimize_backup_prefix(live: &Path) -> Result<String> {
    let name = live
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("expected a UTF-8 database filename")?;
    Ok(format!("{name}.before-optimize-"))
}

/// Sort matching backup names by UTC stamp and numeric suffix.
fn optimize_backup_key(name: &str, prefix: &str) -> Option<(String, u32)> {
    let rest = name.strip_prefix(prefix)?;
    let (stamp, n) = match rest.get(15..) {
        Some("") => (rest, 1),
        Some(tail) => {
            let suffix = tail.strip_prefix('-')?;
            let n = suffix.parse::<u32>().ok()?;
            if n < 2 || n.to_string() != suffix {
                return None;
            }
            (&rest[..15], n)
        }
        None => return None,
    };
    let b = stamp.as_bytes();
    let shape = b.len() == 15
        && b[8] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 8 || c.is_ascii_digit());
    shape.then(|| (stamp.to_string(), n))
}

/// Keep this operation's rollback copy even if the clock went backwards, plus the
/// newest `keep - 1` matching backups of this database. Return the deleted paths.
pub fn prune_optimize_backups(live: &Path, fresh: &Path, keep: usize) -> Result<Vec<PathBuf>> {
    if keep == 0 {
        return fail("keep at least one backup");
    }
    let dir = live.parent().ok_or("master.db has no parent folder")?;
    let prefix = optimize_backup_prefix(live)?;
    let mut found_fresh = false;
    let mut backups = vec![];
    for entry in fs::read_dir(dir.join("."))? {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(key) = name.to_str().and_then(|s| optimize_backup_key(s, &prefix)) {
            if !entry.file_type()?.is_file() {
                continue;
            }
            if fresh.parent() == Some(dir) && fresh.file_name() == Some(name.as_os_str()) {
                found_fresh = true;
            } else {
                backups.push((key, entry.path()));
            }
        }
    }
    if !found_fresh {
        return fail("could not confirm the new backup. No backups were removed");
    }
    backups.sort();
    let excess = backups.len().saturating_sub(keep - 1);
    let mut removed = vec![];
    for (_, path) in backups.into_iter().take(excess) {
        fs::remove_file(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

/// A UTC timestamp `YYYYMMDD-HHMMSS` for backup names.
pub fn stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Optimizes `live` in place: copy, change the copy, prove it holds the same data with the
/// same encryption, back up the original, then swap. Nothing touches `live` before the swap,
/// and the swap only happens if `live` is still byte-identical to what was copied.
pub fn optimize(live: &Path, opts: &Options) -> Result<OptimizeReport> {
    let profile = opts.profile.unwrap_or_default();
    let preserve_statistics = profile == Profile::VacuumOnly;
    guard(live, opts)?;
    let dir = live.parent().ok_or("master.db has no parent folder")?;
    let before_sha256 = sha256_file(live)?;
    let before_bytes = fs::metadata(live)?.len();

    let scratch = tempfile::tempdir_in(dir)?;
    let work = scratch.path().join("master.db");
    fs::copy(live, &work)?;
    if sha256_file(&work)? != before_sha256 {
        return fail("the copy does not match master.db; nothing was changed");
    }

    // Original content and settings, read from the untouched copy before changing it.
    let (digest, cipher, salt_before) = {
        let c = open_immutable(&work)?;
        require_library(&c)?;
        let pre = checks(&c, false)?;
        if !pre.ok() {
            return fail(format!(
                "master.db fails quick_check ({:?}); not optimizing a damaged library",
                pre.integrity
            ));
        }
        (
            digest_tables(&c, preserve_statistics)?,
            cipher_settings(&c),
            salt(&work)?,
        )
    };

    {
        let c = open_rw(&work)?;
        let mode = text(&c, "PRAGMA journal_mode");
        apply_profile(&c, profile)?;
        if text(&c, "PRAGMA journal_mode") != mode {
            return fail(format!(
                "journal mode changed from {mode}; nothing was changed"
            ));
        }
    }

    let (stat1_rows, integrity_millis) = {
        let c = open_immutable(&work)?;
        let ck = checks(&c, true)?;
        if !ck.ok() {
            return fail(format!(
                "optimized copy failed its checks: {:?} {:?}",
                ck.integrity, ck.cipher_integrity
            ));
        }
        if digest_tables(&c, preserve_statistics)? != digest {
            return fail("optimized copy holds different data; nothing was changed");
        }
        if cipher_settings(&c) != cipher || salt(&work)? != salt_before {
            return fail("optimized copy has different encryption settings; nothing was changed");
        }
        (int(&c, "SELECT count(*) FROM sqlite_stat1"), ck.millis)
    };
    let after_sha256 = sha256_file(&work)?;
    let after_bytes = fs::metadata(&work)?.len();

    if opts.dry_run {
        return Ok(OptimizeReport {
            before_sha256,
            after_sha256,
            before_bytes,
            after_bytes,
            digest,
            stat1_rows,
            backup: None,
            integrity_millis,
            replaced: false,
        });
    }

    guard(live, opts)?;
    let backup = unused_name(
        dir,
        &format!("{}{}", optimize_backup_prefix(live)?, stamp()),
    );
    let mut staged_backup = tempfile::NamedTempFile::new_in(dir)?;
    io::copy(&mut fs::File::open(live)?, &mut staged_backup)?;
    staged_backup.as_file().sync_all()?;
    if sha256_file(staged_backup.path())? != before_sha256 {
        return fail("the backup does not match the original, nothing was replaced");
    }
    // A second invocation must never overwrite an existing backup.
    staged_backup.into_temp_path().persist_noclobber(&backup)?;
    if sha256_file(live)? != before_sha256 {
        return fail("master.db changed during backup, nothing was replaced");
    }
    guard(live, opts)?;
    fs::rename(&work, live)?;
    if sha256_file(live).as_ref().ok() != Some(&after_sha256) {
        // A different writer may already have changed the file. Never
        // truncate that version by copying the original back over it.
        return fail(format!(
            "could not verify master.db after replacement. Preserve both files for review. Original backup: {}",
            backup.display()
        ));
    }
    Ok(OptimizeReport {
        before_sha256,
        after_sha256,
        before_bytes,
        after_bytes,
        digest,
        stat1_rows,
        backup: Some(backup),
        integrity_millis,
        replaced: true,
    })
}

/// Puts `backup` back in place of `live`.
pub fn restore(live: &Path, backup: &Path, opts: &Options) -> Result<String> {
    guard(live, opts)?;
    let live_hash = || -> Result<_> { live.try_exists()?.then(|| sha256_file(live)).transpose() };
    let before = live_hash()?;
    if !sidecars(backup).is_empty() {
        return fail("the backup must be a standalone file without sidecars");
    }
    let sha = sha256_file(backup)?;
    let dir = live.parent().ok_or("master.db has no parent folder")?;
    let scratch = tempfile::tempdir_in(dir)?;
    let staged = scratch.path().join("restore");
    fs::copy(backup, &staged)?;
    if sha256_file(&staged)? != sha {
        return fail("the staged copy of the backup does not match it");
    }
    {
        let c = open_immutable(&staged)?;
        require_library(&c)?;
        if !checks(&c, true)?.ok() {
            return fail("the staged backup failed database or encryption integrity checks");
        }
    }
    if sha256_file(backup)? != sha || !sidecars(backup).is_empty() || live_hash()? != before {
        return fail("the backup or library changed during restore, nothing was replaced");
    }
    guard(live, opts)?;
    fs::rename(&staged, live)?;
    if sha256_file(live)? != sha {
        return fail("the restored file does not match the backup; the backup itself is intact");
    }
    Ok(sha)
}

// ---------------------------------------------------------------------------------------
// Measuring

/// `(name, sql)` pairs from a file of `-- name` headers followed by one statement each.
pub fn parse_queries(text: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut name: Option<String> = None;
    let mut sql = String::new();
    let mut flush = |name: &mut Option<String>, sql: &mut String| {
        if let Some(n) = name.take() {
            let s = sql.trim().trim_end_matches(';').trim().to_string();
            if !s.is_empty() {
                out.push((n, s));
            }
        }
        sql.clear();
    };
    for line in text.lines() {
        if let Some(n) = line.strip_prefix("-- ") {
            flush(&mut name, &mut sql);
            name = Some(n.trim().to_string());
        } else {
            sql.push_str(line);
            sql.push('\n');
        }
    }
    flush(&mut name, &mut sql);
    out
}

pub fn run_query(c: &Connection, sql: &str) -> Result<usize> {
    let mut st = c.prepare(sql)?;
    let n = st.column_count();
    let mut q = st.query([])?;
    let mut rows = 0;
    while let Some(r) = q.next()? {
        for i in 0..n {
            let _ = r.get_ref(i)?;
        }
        rows += 1;
    }
    Ok(rows)
}

pub fn query_plan(c: &Connection, sql: &str) -> Result<String> {
    let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let v = st
        .query_map([], |r| r.get::<_, String>(3))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(v.join(" ; "))
}

/// Median milliseconds of each query on a fresh connection, `reps` times.
pub fn bench(
    db: &Path,
    queries: &[(String, String)],
    reps: usize,
) -> Result<Vec<(String, f64, usize)>> {
    let mut out = vec![];
    for (name, sql) in queries {
        let mut times = vec![];
        let mut rows = 0;
        for _ in 0..reps.max(1) {
            let c = open_immutable(db)?;
            let t = Instant::now();
            rows = run_query(&c, sql)?;
            times.push(t.elapsed().as_secs_f64() * 1e3);
        }
        times.sort_by(|a, b| a.total_cmp(b));
        out.push((name.clone(), times[times.len() / 2], rows));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Process Monitor traces

/// Splits one CSV line with double-quoted fields.
pub fn csv_fields(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out
}

/// `Offset: 1,234,567, Length: 4,096` from a Process Monitor Detail column.
pub fn offset_length(detail: &str) -> Option<(u64, u64)> {
    let num = |key: &str| -> Option<u64> {
        let start = detail.find(key)? + key.len();
        let digits: String = detail[start..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',' || *c == '.' || *c == '\'')
            .filter(|c| c.is_ascii_digit())
            .collect();
        digits.parse().ok()
    };
    Some((num("Offset:")?, num("Length:")?))
}

#[derive(Debug, Default)]
pub struct PageMap {
    /// Pages read per table or index of the main file, most first.
    pub objects: Vec<(String, u64)>,
    pub main_reads: u64,
    pub wal_reads: u64,
    pub unknown_pages: u64,
}

/// Attributes every `ReadFile` on `master.db` in a Process Monitor CSV export to the table
/// or index that owns the page, using `dbstat` on `db` (which must be the same file version
/// the trace was taken on). Reads of `master.db-wal` are counted but not attributed.
pub fn pagemap(db: &Path, trace: &str) -> Result<PageMap> {
    let c = open_immutable(db)?;
    let page_size = int(&c, "PRAGMA page_size").max(512) as u64;
    let mut owner: HashMap<u64, String> = HashMap::new();
    {
        let mut st = c.prepare("SELECT pageno, name FROM dbstat")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            owner.insert(r.get::<_, i64>(0)? as u64, r.get(1)?);
        }
    }
    let mut lines = trace.lines();
    let header = csv_fields(lines.next().unwrap_or("").trim_start_matches('\u{feff}'));
    let col = |n: &str| header.iter().position(|h| h.eq_ignore_ascii_case(n));
    let result = col("Result");
    let (op, path, detail) = match (col("Operation"), col("Path"), col("Detail")) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return fail("the trace needs Operation, Path and Detail columns (Process Monitor: File > Save > CSV)"),
    };
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut pm = PageMap::default();
    for line in lines {
        let f = csv_fields(line);
        let (Some(o), Some(p), Some(d)) = (f.get(op), f.get(path), f.get(detail)) else {
            continue;
        };
        if o != "ReadFile"
            || result.is_some_and(|i| f.get(i).is_none_or(|s| !s.eq_ignore_ascii_case("SUCCESS")))
        {
            continue;
        }
        let file = p.rsplit(['/', '\\']).next().unwrap_or_default();
        if file.eq_ignore_ascii_case("master.db-wal") {
            pm.wal_reads += 1;
            continue;
        }
        if !file.eq_ignore_ascii_case("master.db") {
            continue;
        }
        let Some((off, len)) = offset_length(d) else {
            continue;
        };
        if len == 0 {
            continue;
        }
        let end = off.checked_add(len - 1).ok_or("invalid ReadFile range")?;
        let first = off / page_size + 1;
        let last = end / page_size + 1;
        if len > u32::MAX as u64 {
            return fail("invalid ReadFile length");
        }
        pm.main_reads += 1;
        for page in first..=last {
            match owner.get(&page) {
                Some(n) => *counts.entry(n.clone()).or_default() += 1,
                None => pm.unknown_pages += 1,
            }
        }
    }
    let mut v: Vec<(String, u64)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    pm.objects = v;
    Ok(pm)
}

// ---------------------------------------------------------------------------------------
// Track locations

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Cloud,
    Present,
    /// Missing at its path, but the same file exists after applying a `--remap`.
    FoundAt(String),
    Missing,
}

/// Replace whole directory prefixes, matching ASCII case-insensitively.
fn candidates<'a>(path: &str, remaps: &'a [(String, String)]) -> impl Iterator<Item = String> + 'a {
    let path = path.replace('\\', "/");
    remaps.iter().filter_map(move |(from, to)| {
        if from.is_empty() || to.is_empty() {
            return None;
        }
        let from = from.replace('\\', "/");
        let from = from.trim_end_matches('/');
        let prefix = path.get(..from.len())?;
        if !prefix.eq_ignore_ascii_case(from) {
            return None;
        }
        let rest = path[from.len()..].strip_prefix('/')?;
        let to = to.replace('\\', "/");
        Some(format!("{}/{}", to.trim_end_matches('/'), rest))
    })
}

pub fn remap(path: &str, remaps: &[(String, String)]) -> Option<String> {
    candidates(path, remaps).next()
}

pub fn locate(path: &str, cloud: bool, remaps: &[(String, String)]) -> Location {
    if cloud {
        return Location::Cloud;
    }
    if !path.is_empty() && Path::new(path).is_file() {
        return Location::Present;
    }
    match candidates(path, remaps).find(|alt| Path::new(alt).is_file()) {
        Some(alt) => Location::FoundAt(alt),
        _ => Location::Missing,
    }
}

/// `(id, title, artist, path, location)` for one collection entry.
pub type LocationRow = (String, String, String, String, Location);

/// One row per active collection entry.
pub fn locations(db: &Path, remaps: &[(String, String)]) -> Result<Vec<LocationRow>> {
    let c = open_immutable(db)?;
    let mut st = c.prepare(
        "SELECT c.ID, coalesce(c.Title,''), coalesce(a.Name,''), coalesce(c.FolderPath,''), coalesce(c.ServiceID,0) \
         FROM djmdContent c LEFT JOIN djmdArtist a ON a.ID = c.ArtistID WHERE coalesce(c.rb_local_deleted,0) = 0 ORDER BY c.Title",
    )?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(id, t, a, p, svc)| {
            let loc = locate(&p, svc == 2, remaps);
            (id, t, a, p, loc)
        })
        .collect())
}

pub fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Removes a scratch directory, ignoring a missing one.
pub fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
