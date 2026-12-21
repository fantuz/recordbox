//! Opt-in native SQLCipher measurements (#187, #197, #198). No source path accepted.
//! See docs/SQLITE-MEASUREMENTS.md for interpretation and report limits.
use super::{
    open_checked_snapshot, read_library, snapshot, SnapshotTimings, MASTER_DB_KEY, REQUIRED_SCHEMA,
};
use anyhow::{ensure, Result};
use rusqlite::{ffi, Connection, OpenFlags, StatementStatus};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};

mod maintenance;
mod public;
mod skewed;
mod trials;

const TRACKS: usize = 10_000;

fn number(c: &Connection, sql: &str) -> rusqlite::Result<i64> {
    c.query_row(sql, [], |r| r.get(0))
}

// SQLCipher aliases PRAGMA page_size to cipher_page_size (decimal text).
// Keep the benchmark and the library health report on the same decoder.
fn page_size(db: &Connection) -> Result<i64> {
    let bytes = super::audit::health::page_counter(db, "PRAGMA page_size")?;
    ensure!((512..=65_536).contains(&bytes) && bytes.is_power_of_two());
    Ok(bytes as i64)
}

fn string(c: &Connection, sql: &str) -> rusqlite::Result<String> {
    c.query_row(sql, [], |r| r.get(0))
}

fn publish(name: &str, report: Value) -> Result<()> {
    let output = serde_json::to_string_pretty(&report)?;
    if let Some(path) = std::env::var_os("RECORDBOX_SQL_REPORT_DIR") {
        let dir = PathBuf::from(path);
        ensure!(dir.is_absolute(), "report directory must be absolute");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(format!("{name}.json")), output)?;
    } else {
        println!("{output}");
    }
    Ok(())
}

// Both generators finish populating this transaction before sealing the reference.
fn generated_collection(source: &Path, tracks: usize) -> Result<Connection> {
    fs::create_dir_all(source.join("share"))?;
    let audio = source.join("song.wav");
    fs::write(&audio, b"fixture")?;
    let db = Connection::open(source.join("master.db"))?;
    db.pragma_update(None, "key", MASTER_DB_KEY)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; BEGIN;")?;
    for (table, columns) in REQUIRED_SCHEMA {
        db.execute(
            &format!("CREATE TABLE {table} ({})", columns.join(", ")),
            [],
        )?;
    }
    for table in ["djmdArtist", "djmdAlbum", "djmdGenre", "djmdLabel"] {
        db.execute(
            &format!("CREATE TABLE {table}(ID, Name, rb_local_deleted)"),
            [],
        )?;
    }
    db.execute_batch("ALTER TABLE djmdContent ADD COLUMN Title;")?;
    db.execute(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
         INSERT INTO djmdContent(ID,FolderPath,Title,rb_local_deleted)
         SELECT n,?2,printf('Track %d',n),0 FROM ids",
        rusqlite::params![tracks as i64, audio.to_string_lossy().as_ref()],
    )?;
    Ok(db)
}

// Keep the creator alive, idle, with one committed playlist rename only in WAL.
// Every copy must see that rename. The source is never opened by a measured reader.
fn fixture(source: &Path, target_mb: i64) -> Result<Connection> {
    let db = generated_collection(source, TRACKS)?;
    db.execute_batch(
        "INSERT INTO djmdCue(ContentID,InMsec,OutMsec,Kind,rb_local_deleted)
             SELECT ID,1000,-1,1,0 FROM djmdContent;
         INSERT INTO djmdCue(ContentID,InMsec,OutMsec,Kind,rb_local_deleted)
             SELECT ID,2000,-1,2,0 FROM djmdContent;
         INSERT INTO djmdPlaylist(ID,Seq,Name,Attribute,ParentID,rb_local_deleted)
             VALUES(1,1,'Uncheckpointed change missing',0,'root',0);
         INSERT INTO djmdSongPlaylist(PlaylistID,ContentID,TrackNo,rb_local_deleted)
             SELECT 1,ID,-ID,0 FROM djmdContent;
         CREATE INDEX cue_content ON djmdCue(ContentID);
         CREATE INDEX cue_deleted ON djmdCue(rb_local_deleted);
         CREATE INDEX members ON djmdSongPlaylist(PlaylistID,TrackNo);
         CREATE TABLE payload(data BLOB);",
    )?;
    // Hold the import workload constant while increasing the pages scanned for validation.
    let page = page_size(&db)?;
    let target = target_mb * 1_000_000;
    let extra = (target + page - 1) / page - number(&db, "PRAGMA page_count")?;
    if extra > 0 {
        db.execute(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
             INSERT INTO payload SELECT zeroblob(?2) FROM ids",
            [extra, page - 256],
        )?;
    }
    db.execute_batch(
        "COMMIT; PRAGMA wal_checkpoint(TRUNCATE);
                      UPDATE djmdPlaylist SET Name='Committed WAL';",
    )?;
    let size = source.join("master.db").metadata()?.len() as i64;
    ensure!(
        target == 0 || (target..=target * 102 / 100).contains(&size),
        "unexpected fixture size {size}"
    );
    ensure!(source.join("master.db-wal").metadata()?.len() > 32);
    Ok(db)
}

fn fingerprints(source: &Path) -> Result<Vec<[u8; 32]>> {
    file_digests(source, &["master.db", "master.db-wal", "master.db-shm"])
}

fn file_digests(source: &Path, files: &[&str]) -> Result<Vec<[u8; 32]>> {
    let mut hashes = Vec::new();
    let mut buf = vec![0; 64 * 1024];
    for file in files {
        let mut reader = fs::File::open(source.join(file))?;
        let mut digest = Sha256::new();
        loop {
            let count = reader.read(&mut buf)?;
            if count == 0 {
                break;
            }
            digest.update(&buf[..count]);
        }
        hashes.push(digest.finalize().into());
    }
    Ok(hashes)
}

fn metadata(source: &Path, c: &Connection) -> Result<Value> {
    Ok(json!({
        "sqlite_source_id": string(c,"SELECT sqlite_source_id()")?,
        "sqlcipher": string(c,"PRAGMA cipher_version")?,
        "journal":string(c,"PRAGMA journal_mode")?,
        "temp_store":number(c,"PRAGMA temp_store")?,
        "page_size":page_size(c)?,
        "page_count":number(c,"PRAGMA page_count")?,
        "free_pages":number(c,"PRAGMA freelist_count")?,
        "db_bytes":source.join("master.db").metadata()?.len(),
        "wal_bytes":source.join("master.db-wal").metadata()?.len(),
        "tracks":number(c,"SELECT count(*) FROM djmdContent")?,
        "cues":number(c,"SELECT count(*) FROM djmdCue")?,
        "members":number(c,"SELECT count(*) FROM djmdSongPlaylist")?,
    }))
}

fn counter(db: &Connection, op: i32) -> Result<i32> {
    let (mut value, mut high) = (0, 0);
    // SAFETY: the handle is live, used only on this thread and both outputs are valid.
    let rc = unsafe { ffi::sqlite3_db_status(db.handle(), op, &mut value, &mut high, 0) };
    ensure!(rc == ffi::SQLITE_OK);
    Ok(value)
}

fn extract(db: &Connection, source: &Path) -> Result<Value> {
    ensure!(db.is_readonly("main")?);
    let hits = counter(db, ffi::SQLITE_DBSTATUS_CACHE_HIT)?;
    let misses = counter(db, ffi::SQLITE_DBSTATUS_CACHE_MISS)?;
    let start = Instant::now();
    let library = read_library(db, &source.join("share"))?;
    let elapsed = start.elapsed().as_micros();
    ensure!(library.not_local == 0 && library.tracks.len() == TRACKS);
    ensure!(library.playlists.len() == 1);
    let list = &library.playlists[0];
    ensure!(list.name == "Committed WAL" && list.track_keys.len() == TRACKS);
    let mut seen = vec![false; TRACKS];
    for (i, track) in library.tracks.iter().enumerate() {
        let id: usize = track.rb_id.parse()?;
        ensure!((1..=TRACKS).contains(&id) && !seen[id - 1]);
        seen[id - 1] = true;
        ensure!(track.xt.track.title == format!("Track {id}"));
        ensure!(
            track.xt.cues.len() == 2
                && track.xt.cues[0].start == 1.0
                && track.xt.cues[1].start == 2.0
        );
        ensure!(list.track_keys[i] == (TRACKS - i).to_string());
    }
    Ok(json!({
        "read_library_us":elapsed, "hits":counter(db, ffi::SQLITE_DBSTATUS_CACHE_HIT)? - hits,
        "misses":counter(db, ffi::SQLITE_DBSTATUS_CACHE_MISS)? - misses,
        "cache_bytes":counter(db, ffi::SQLITE_DBSTATUS_CACHE_USED)?,
    }))
}

fn checked_copy(
    source: &Path,
    copies: &Path,
    extra: bool,
) -> Result<(tempfile::TempDir, Connection, Value)> {
    let start = Instant::now();
    let copy = snapshot(source, copies)?;
    let copy_us = start.elapsed().as_micros();
    let mut t = SnapshotTimings::default();
    let c = open_checked_snapshot(&copy.path().join("master.db"), true, extra, Some(&mut t))?;
    let default_cache = number(&c, "PRAGMA cache_size")?;
    ensure!(t.effective_cache == Some(if extra { -32768 } else { default_cache }));
    let phases = json!({
        "copy_us":copy_us, "first_encrypted_read_us":t.first_read.as_micros(),
        "integrity_check_us":t.integrity.as_micros(), "schema_us":t.schema.as_micros(),
        "validation_cache":t.effective_cache, "restored_cache":default_cache,
    });
    Ok((copy, c, phases))
}

fn writer_probe() -> Result<Value> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("library.db");
    let ui = crate::db::Db::open(&path)?;
    let other = Connection::open(path)?;
    let db = &ui.conn;
    let previous = number(db, "PRAGMA busy_timeout")?;
    other.execute_batch(
        "CREATE TABLE sample(value); BEGIN IMMEDIATE; INSERT INTO sample VALUES(1);",
    )?;
    let start = Instant::now();
    let err = crate::db::try_ui_write(db, || {
        ensure!(number(db, "PRAGMA busy_timeout")? == 0);
        db.execute_batch("BEGIN IMMEDIATE")?;
        Ok(())
    })
    .expect_err("second writer acquired the lock");
    let wait = start.elapsed();
    ensure!(
        err.downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code())
            == Some(rusqlite::ErrorCode::DatabaseBusy)
    );
    ensure!(number(db, "PRAGMA busy_timeout")? == previous);
    other.execute_batch("COMMIT")?;
    let start = Instant::now();
    db.execute_batch("BEGIN IMMEDIATE; INSERT INTO sample VALUES(2)")?;
    let work = start.elapsed();
    let start = Instant::now();
    db.execute_batch("COMMIT")?;
    let commit = start.elapsed();
    ensure!(
        number(&other, "SELECT count(*) FROM sample")? == 2
            && number(&other, "SELECT sum(value) FROM sample")? == 3
    );
    Ok(
        json!({"busy_wait_us":wait.as_micros(),"retry_work_us":work.as_micros(),"commit_us":commit.as_micros()}),
    )
}

fn distribution(mut us: Vec<u128>) -> Value {
    us.sort_unstable();
    let rank = |percent: usize| us[(us.len() * percent).div_ceil(100) - 1];
    json!({"p50_us":rank(50),"p95_us":rank(95),"sorted_us":us})
}

// Two unrelated, newly created test files. Neither key is a desktop credential.
// Measure the documented input modes independently, without converting files or keys.
fn open_modes() -> Result<Value> {
    let root = tempfile::tempdir()?;
    let generator = Connection::open_in_memory()?;
    let mut results = json!({});
    for mode in ["passphrase", "raw"] {
        let seed = string(&generator, "SELECT hex(randomblob(32))")?;
        let key = if mode == "raw" {
            format!("x'{seed}'")
        } else {
            seed
        };
        let path = root.path().join(mode);
        let c = Connection::open(&path)?;
        c.pragma_update(None, "key", &key)?;
        c.execute_batch("CREATE TABLE sample(n); INSERT INTO sample VALUES(17);")?;
        drop(c);
        let mut us = Vec::new();
        for _ in 0..7 {
            let start = Instant::now();
            let c = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            c.pragma_update(None, "key", &key)?;
            ensure!(number(&c, "SELECT n FROM sample")? == 17);
            us.push(start.elapsed().as_micros());
        }
        results[mode] = distribution(us);
    }
    Ok(results)
}

// A broad index can scan every active row with zero reported full table scans.
// Only the deliberately indexed controls have plan budgets, never exact EQP text.
fn planner_controls(db: &Connection) -> Result<Value> {
    let mut controls = json!({});
    for (label, index) in [
        ("unforced", ""),
        ("selective", "INDEXED BY cue_content"),
        ("broad", "INDEXED BY cue_deleted"),
    ] {
        let sql=format!("SELECT InMsec FROM djmdCue {index} WHERE ContentID=?1 AND rb_local_deleted=0 ORDER BY rowid");
        let mut stmt = db.prepare(&sql)?;
        for n in 0..24 {
            let times = stmt
                .query_map([1 + (1231 + 1619 * n) % TRACKS as i32], |r| {
                    r.get::<_, i64>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(times == [1000, 2000]);
        }
        let steps = stmt.get_status(StatementStatus::VmStep);
        let sorts = stmt.get_status(StatementStatus::Sort);
        if label == "selective" {
            ensure!((1..5000).contains(&steps) && sorts == 0);
        }
        if label == "broad" {
            ensure!(steps > 100_000);
        }
        let plan = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
            .query_map([1], |r| r.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        controls[label] = json!({"vm_steps":steps,"sorts":sorts,"plan":plan});
    }
    let sql = "SELECT ContentID FROM djmdSongPlaylist WHERE PlaylistID=1 ORDER BY TrackNo";
    let mut stmt = db.prepare(sql)?;
    let ids = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(ids.into_iter().eq((1..=TRACKS as i64).rev()));
    let steps = stmt.get_status(StatementStatus::VmStep);
    let sorts = stmt.get_status(StatementStatus::Sort);
    ensure!((1..300_000).contains(&steps) && sorts == 0);
    let plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
        .query_map([], |r| r.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    controls["ordered_playlist"] = json!({"vm_steps":steps,"sorts":sorts,"plan":plan});
    Ok(controls)
}

fn imports(path: &Path, source: &Path, default: i64) -> Result<Value> {
    let mut trials = Vec::new();
    let mut summary = json!({});
    for mib in [0, 16, 32, 64, 0] {
        let mut fresh = Vec::new();
        let mut warm = Vec::new();
        for _ in 0..3 {
            let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            c.pragma_update(None, "key", MASTER_DB_KEY)?;
            ensure!(number(&c, "PRAGMA cache_size")? == default);
            if mib != 0 {
                c.pragma_update(None, "cache_size", -1024 * mib)?;
            }
            let effective = number(&c, "PRAGMA cache_size")?;
            ensure!(effective == if mib == 0 { default } else { -1024 * mib });
            let first = extract(&c, source)?;
            let second = extract(&c, source)?;
            fresh.push(first["read_library_us"].as_u64().unwrap() as u128);
            warm.push(second["read_library_us"].as_u64().unwrap() as u128);
            trials.push(json!({"cache_size":effective,"first":first,"warm":second}));
        }
        let label = if mib == 0 && summary.get("default").is_some() {
            "restored".into()
        } else if mib == 0 {
            "default".into()
        } else {
            format!("{mib}_mib")
        };
        summary[label] = json!({"fresh":distribution(fresh),"warm":distribution(warm)});
    }
    Ok(json!({"summary":summary, "runs":trials}))
}

fn authenticate(db: &Connection) -> Result<()> {
    let mut check = db.prepare("PRAGMA cipher_integrity_check")?;
    ensure!(
        check.column_count() == 1,
        "missing SQLCipher authentication check"
    );
    ensure!(
        check.query([])?.next()?.is_none(),
        "SQLCipher page authentication failed"
    );
    Ok(())
}

fn measure_size(mb: i64) -> Result<Value> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("desktop");
    let copies = root.path().join("copies");
    let owner = fixture(&source, mb)?;
    let mut report = metadata(&source, &owner)?;
    // A read on the creator itself can advance its WAL shared-memory read mark.
    let before = fingerprints(&source)?;
    let (dir, db, baseline) = checked_copy(&source, &copies, false)?;
    let start = Instant::now();
    authenticate(&db)?;
    let cipher = start.elapsed();
    let start = Instant::now();
    ensure!(string(&db, "PRAGMA quick_check")? == "ok");
    let quick = start.elapsed();
    report["checks"] =
        json!({"cipher_integrity_check_us":cipher.as_micros(),"quick_check_us":quick.as_micros()});
    let mut validation = vec![baseline];
    let default = number(&db, "PRAGMA cache_size")?;
    if mb == 50 {
        // Complete A-B-A and B-A-B with fresh, independently validated copies.
        for extra in [true, false, true, false, true] {
            let (_copy, c, phases) = checked_copy(&source, &copies, extra)?;
            ensure!(number(&c, "PRAGMA cache_size")? == default);
            validation.push(phases);
        }
        report["maintenance"] =
            maintenance::compare(&source, &copies, maintenance::Workload::Uniform)?;
    }
    report["validation"] = json!(validation);
    report["imports"] = imports(&dir.path().join("master.db"), &source, default)?;
    ensure!(before == fingerprints(&source)?, "reference files changed");
    #[cfg(target_os = "linux")]
    {
        let proc = fs::read_to_string("/proc/self/status")?;
        report["process_peak_rss_kib"] = json!(proc
            .lines()
            .find_map(|l| l.strip_prefix("VmHWM:"))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<u64>().ok()));
    }
    Ok(report)
}

#[test]
#[ignore = "full encrypted A-B-A and B-A-B on the second generated collection"]
fn cross_platform_snapshot_trials() -> Result<()> {
    let report = trials::run()?;
    publish("snapshot-trials", report)
}

#[test]
#[ignore = "generated 50/200/500 MB encrypted copies, run separately on a native CI worker"]
fn encrypted_size_matrix() -> Result<()> {
    let mut sizes = Vec::new();
    for mb in [50, 200, 500] {
        println!("Measuring {mb} MB encrypted fixture");
        sizes.push(measure_size(mb)?);
    }
    publish(
        "encrypted-size-matrix",
        json!({"fixtures":sizes,"open_modes":open_modes()?,"ui_lock":writer_probe()?}),
    )
}

#[cfg(windows)]
fn peak_bytes() -> Result<usize> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    // SAFETY: the structure contains only integers. The pseudo-handle needs no close.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let bytes = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    counters.cb = bytes;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, bytes) };
    ensure!(ok != 0, "working set counters unavailable");
    Ok(counters.PeakWorkingSetSize)
}

#[cfg(windows)]
fn overlap_case(mode: &str) -> Result<Value> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("desktop");
    let copies = root.path().join("copies");
    let owner = fixture(&source, 0)?;
    let mut report = metadata(&source, &owner)?;
    // SQLCipher logging is process-global. Only this child sees or enables it.
    // The parent discards raw logs and emits counts only when the sink is confirmed.
    owner.execute_batch("PRAGMA cipher_log_level='INFO'; PRAGMA cipher_log='stderr';")?;
    let before = fingerprints(&source)?;
    let import = || -> Result<Value> {
        let (_dir, c, mut phases) = checked_copy(&source, &copies, false)?;
        phases["import"] = extract(&c, &source)?;
        Ok(phases)
    };
    let start = Instant::now();
    let runs = match mode {
        "single" => vec![import()?],
        "serial" => vec![import()?, import()?],
        "overlap" => {
            let gate = std::sync::Barrier::new(2);
            let job = || {
                gate.wait();
                import()
            };
            std::thread::scope(|scope| -> Result<Vec<Value>> {
                let worker = scope.spawn(job);
                let second = job()?;
                Ok(vec![
                    worker.join().expect("reader thread panicked")?,
                    second,
                ])
            })?
        }
        _ => anyhow::bail!("unknown test mode"),
    };
    report["elapsed_us"] = json!(start.elapsed().as_micros());
    report["process_peak_working_set_bytes"] = json!(peak_bytes()?);
    report["runs"] = json!(runs);
    ensure!(before == fingerprints(&source)?, "reference files changed");
    Ok(report)
}

#[cfg(windows)]
#[test]
#[ignore = "compares single, serial and overlapping native Windows readers in isolated processes"]
fn windows_overlap_readers() -> Result<()> {
    use anyhow::Context;
    const CASE: &str = "RECORDBOX_TEST_SQL_CHILD";
    if let Ok(mode) = std::env::var(CASE) {
        println!("\nSQL_REPORT={}", overlap_case(&mode)?);
        return Ok(());
    }
    let mut result = json!({});
    for mode in ["single", "serial", "overlap"] {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "--test-threads=1",
                "--nocapture",
                "rbimport::connection_bench::windows_overlap_readers",
            ])
            .env(CASE, mode)
            .output()?;
        ensure!(
            output.status.success(),
            "Windows {mode} reader failed ({}), {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .find(|line| line.starts_with("Error:"))
                .unwrap_or("no test diagnostic")
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stdout
            .lines()
            .find_map(|s| s.strip_prefix("SQL_REPORT="))
            .context("missing reader report")?;
        let mut report: Value = serde_json::from_str(line)?;
        let observed = stderr.contains("sqlcipher_set_log: set log to stderr");
        let failed = stderr
            .lines()
            .filter(|l| l.contains("sqlcipher_mlock: VirtualLock"));
        report["diagnostics_confirmed"] = json!(observed);
        report["virtual_lock_failures"] = json!(observed.then(|| failed.clone().count()));
        report["virtual_lock_1453"] =
            json!(observed.then(|| failed.filter(|l| l.contains("LastError=1453")).count()));
        result[mode] = report;
    }
    result["ui_lock"] = writer_probe()?;
    publish("windows-overlap-readers", result)
}
