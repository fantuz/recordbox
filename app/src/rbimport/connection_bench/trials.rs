//! Cross-platform validation-cache trials. Only a verified main file and WAL
//! pair can carry previous samples across a pause. No handles are retained.
use super::{
    authenticate, distribution, file_digests, fingerprints, maintenance, metadata, number,
    open_checked_snapshot, skewed, snapshot, string, writer_probe, SnapshotTimings,
};
use anyhow::{ensure, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const PAIR: [&str; 2] = ["master.db", "master.db-wal"];

pub(super) fn check_stop() -> Result<()> {
    if let Some(dir) = std::env::var_os("RECORDBOX_SQL_REPORT_DIR") {
        let dir = PathBuf::from(dir);
        ensure!(dir.is_absolute(), "report directory must be absolute");
        ensure!(!dir.join("STOP").try_exists()?, "snapshot trial cancelled");
    }
    Ok(())
}

fn identity(db: &Connection) -> Result<Value> {
    Ok(json!({
        "sqlite_source_id":string(db,"SELECT sqlite_source_id()")?,
        "sqlcipher":string(db,"PRAGMA cipher_version")?,
        "journal":string(db,"PRAGMA journal_mode")?,
        "cache_size":number(db,"PRAGMA cache_size")?,
        "temp_store":number(db,"PRAGMA temp_store")?,
    }))
}

fn inventory(db: &Connection) -> Result<Value> {
    let hint: Option<i64> = db
        .query_row("PRAGMA default_cache_size", [], |r| r.get(0))
        .optional()?;
    Ok(json!({
        "cache_hint":hint,
        "tables":number(db,"SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*'")?,
        "indexes":number(db,"SELECT count(*) FROM sqlite_schema WHERE type='index'")?,
        "stat1":number(db,"SELECT count(*) FROM sqlite_schema WHERE name='sqlite_stat1'")?==1,
        "stat4":number(db,"SELECT count(*) FROM sqlite_schema WHERE name='sqlite_stat4'")?==1,
        "content_files":number(db,"SELECT count(*) FROM contentFile")?,
    }))
}

// Step a real statement before cancelling. Interrupting an idle connection
// does nothing. A partially consumed result must never qualify as a sample.
fn interrupt_read(db: &Connection) -> Result<()> {
    let mut st = db.prepare("SELECT ID FROM djmdContent ORDER BY rowid")?;
    let mut rows = st.query([])?;
    ensure!(rows.next()?.is_some());
    db.get_interrupt_handle().interrupt();
    loop {
        match rows.next() {
            Ok(Some(_)) => continue,
            Ok(None) => anyhow::bail!("interruption did not reach the reader"),
            Err(err) => {
                ensure!(err.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted));
                return Ok(());
            }
        }
    }
}

#[cfg(unix)]
fn peak_bytes() -> Result<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the supplied structure on success.
    ensure!(unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0);
    // SAFETY: only reached after a successful getrusage.
    let value = u64::try_from(unsafe { usage.assume_init() }.ru_maxrss)?;
    #[cfg(target_os = "macos")]
    return Ok(value);
    #[cfg(not(target_os = "macos"))]
    Ok(value * 1024)
}

#[cfg(windows)]
use super::peak_bytes;

struct Checkpoint {
    source: Vec<[u8; 32]>,
    engine: Value,
}

impl Checkpoint {
    fn verify_pair(&self, dir: &Path) -> Result<()> {
        ensure!(
            file_digests(dir, &PAIR)? == self.source[..2],
            "snapshot changed, restart the baseline"
        );
        Ok(())
    }

    fn trial(
        &self,
        source: &Path,
        copies: &Path,
        extra: bool,
        interrupt: bool,
    ) -> Result<Option<Value>> {
        check_stop()?;
        let start = Instant::now();
        let copy = snapshot(source, copies)?;
        let copy_us = start.elapsed().as_micros();
        self.verify_pair(copy.path())?;
        check_stop()?;
        let mut t = SnapshotTimings::default();
        let db = open_checked_snapshot(&copy.path().join("master.db"), true, extra, Some(&mut t))?;
        let effective = t
            .effective_cache
            .ok_or_else(|| anyhow::anyhow!("missing validation setting"))?;
        ensure!(
            identity(&db)? == self.engine,
            "connection defaults or engine changed"
        );
        let restored = number(&db, "PRAGMA cache_size")?;
        ensure!(effective == if extra { -32768 } else { restored });
        check_stop()?;
        if interrupt {
            interrupt_read(&db)?;
            return Ok(None);
        }
        let first = skewed::read(&db, source)?;
        check_stop()?;
        let warm = skewed::read(&db, source)?;
        check_stop()?;
        let start = Instant::now();
        authenticate(&db)?;
        let auth_us = start.elapsed().as_micros();
        db.close().map_err(|(_, err)| err)?;
        self.verify_pair(copy.path())?;
        copy.close()?;
        Ok(Some(json!({
            "validation_cache":effective, "restored_cache":restored, "copy_us":copy_us,
            "first_encrypted_read_us":t.first_read.as_micros(),
            "integrity_check_us":t.integrity.as_micros(), "schema_us":t.schema.as_micros(),
            "cipher_integrity_check_us":auth_us, "first":first, "warm":warm,
            "process_peak_bytes":peak_bytes()?,
        })))
    }
}

pub(super) fn run() -> Result<Value> {
    check_stop()?;
    let root = tempfile::tempdir()?;
    let source = root.path().join("desktop");
    let copies = root.path().join("copies");
    let owner = skewed::fixture(&source)?;
    let mut report = metadata(&source, &owner)?;
    report["platform"] = json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH});
    report["inventory"] = inventory(&owner)?;
    let checkpoint = Checkpoint {
        engine: identity(&owner)?,
        source: fingerprints(&source)?,
    };
    let mut trials = Vec::new();
    let mut times = [Vec::new(), Vec::new()];
    for (i, extra) in [false, true, false, true, false, true]
        .into_iter()
        .enumerate()
    {
        if i == 1 {
            // Pause on the candidate and retry from the same sealed reference.
            ensure!(checkpoint.trial(&source, &copies, true, true)?.is_none());
            ensure!(
                fs::read_dir(&copies)?.next().is_none(),
                "interrupted copy was retained"
            );
            ensure!(checkpoint.source == fingerprints(&source)?);
        }
        let trial = checkpoint
            .trial(&source, &copies, extra, false)?
            .ok_or_else(|| anyhow::anyhow!("trial interrupted"))?;
        times[usize::from(extra)].push(u128::from(
            trial["integrity_check_us"]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("missing integrity time"))?,
        ));
        trials.push(trial);
    }
    report["trials"] = Value::Array(trials);
    let [normal, larger] = times;
    report["validation_us"] = json!({"default":distribution(normal),"32_mib":distribution(larger)});
    report["interrupted_then_retried"] = json!(true);
    check_stop()?;
    report["ui_lock"] = writer_probe()?;
    // Run file-maintenance experiments separately from connection trials.
    // The 50 MB Linux matrix also runs these cases on the other distribution.
    report["maintenance"] =
        maintenance::compare(&source, &copies, maintenance::Workload::Inventory)?;
    ensure!(
        checkpoint.source == fingerprints(&source)?,
        "reference files changed"
    );
    ensure!(
        fs::read_dir(&copies)?.next().is_none(),
        "working copies were retained"
    );
    check_stop()?;
    Ok(report)
}

#[test]
fn changed_or_missing_wal_invalidates_a_checkpoint_before_resume() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let main = dir.path().join("master.db");
    let wal = dir.path().join("master.db-wal");
    // Stand-ins of equal length exercise byte comparison, not decoding.
    fs::write(&main, b"base-a")?;
    fs::write(&wal, b"commit-a")?;
    let checkpoint = Checkpoint {
        source: file_digests(dir.path(), &PAIR)?,
        engine: Value::Null,
    };
    checkpoint.verify_pair(dir.path())?;
    fs::write(&wal, b"commit-b")?;
    ensure!(checkpoint.verify_pair(dir.path()).is_err());
    fs::write(&wal, b"commit-a")?;
    fs::write(&main, b"base-b")?;
    ensure!(checkpoint.verify_pair(dir.path()).is_err());
    let missing = tempfile::tempdir()?;
    fs::write(missing.path().join("master.db"), b"base-a")?;
    ensure!(checkpoint.verify_pair(missing.path()).is_err());
    Ok(())
}

#[test]
fn cancelled_cursor_releases_its_read_transaction() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE djmdContent(ID INTEGER PRIMARY KEY);
        WITH RECURSIVE r(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM r WHERE n<1024)
        INSERT INTO djmdContent SELECT n FROM r;",
    )?;
    interrupt_read(&db)?;
    ensure!(db.is_autocommit());
    ensure!(number(&db, "SELECT sum(ID) FROM djmdContent")? == 1024 * 1025 / 2);
    Ok(())
}
