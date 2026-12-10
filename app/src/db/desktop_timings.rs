//! Opt-in, local-only measurements of successful desktop-library operations.

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

const HISTORY_LIMIT: i64 = 128;

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    ImportRead,
    WriteReview,
    WriteBack,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::ImportRead => "import_read",
            Self::WriteReview => "write_review",
            Self::WriteBack => "write_back",
        }
    }
}

pub(crate) fn enabled() -> bool {
    std::env::var("PREPDECK_DESKTOP_DB_TIMINGS").as_deref() == Ok("1")
        || std::env::var("PREPDECK_IMPORT_DB_TIMINGS").as_deref() == Ok("1")
}

#[derive(Default)]
pub(crate) struct SnapshotTimings {
    pub(crate) copy: Duration,
    pub(crate) first_read: Duration,
    pub(crate) integrity: Duration,
    pub(crate) schema: Duration,
    pub(crate) extract: Duration,
    pub(crate) effective_cache: Option<i64>,
}

pub(crate) struct WriteTimings {
    pub(crate) guarded_apply: Duration,
    pub(crate) native_mutations: Duration,
    pub(crate) native_commit: Duration,
    pub(crate) local_acknowledge: Duration,
    pub(crate) retained_backup: bool,
}

fn micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

impl SnapshotTimings {
    fn phases(&self) -> serde_json::Value {
        serde_json::json!({
            "copy_us": micros(self.copy),
            "first_read_us": micros(self.first_read),
            "integrity_us": micros(self.integrity),
            "schema_us": micros(self.schema),
            "extract_us": micros(self.extract),
            "integrity_cache_size": self.effective_cache,
        })
    }

    pub(crate) fn record(
        &self,
        local: Option<&Path>,
        native: &Path,
        op: Operation,
        count: usize,
        elapsed: Duration,
    ) {
        record(local, native, op, count, elapsed, self.phases());
    }
}

impl WriteTimings {
    pub(crate) fn record(&self, local: &Path, native: &Path, count: usize, elapsed: Duration) {
        let phases = serde_json::json!({
            "guarded_apply_us": micros(self.guarded_apply),
            "native_mutations_us": micros(self.native_mutations),
            "native_commit_us": micros(self.native_commit),
            "local_acknowledge_us": micros(self.local_acknowledge),
            "retained_backup": self.retained_backup,
        });
        record(
            Some(local),
            native,
            Operation::WriteBack,
            count,
            elapsed,
            phases,
        );
    }
}

fn record(
    local: Option<&Path>,
    native: &Path,
    op: Operation,
    count: usize,
    elapsed: Duration,
    phases: serde_json::Value,
) {
    let count = i64::try_from(count).unwrap_or(i64::MAX);
    let save = local.map(|path| store_local(path, native, op, count, elapsed, &phases));
    let status = match save {
        Some(Ok(())) => "saved",
        Some(Err(_)) => "unavailable",
        None => "no_local_library",
    };
    // Record only after the measured operation; never wait for the local writer.
    // No paths, track IDs, user metadata, raw SQL or error details are persisted.
    crate::applog::try_info(format!(
        "Desktop library database timings: operation={} items={count} total_us={} sqlite={} history={status} phases={phases}",
        op.name(), micros(elapsed), rusqlite::version(),
    ));
}

fn store_local(
    local: &Path,
    native: &Path,
    op: Operation,
    count: i64,
    elapsed: Duration,
    phases: &serde_json::Value,
) -> Result<()> {
    let local = local.canonicalize()?;
    let native = native.canonicalize()?;
    ensure!(
        local != native,
        "Desktop timings require a distinct local catalog"
    );
    // No create, schema migration or key on this path. Open only the existing,
    // captured Recordbox catalog, then verify its own schema before writing.
    let conn = Connection::open_with_flags(
        &local,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::ZERO)?;
    let catalog: bool = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM main.sqlite_schema
                  WHERE type='table' AND name IN ('tracks','settings','desktop_db_timings'))=3
                AND NOT EXISTS(SELECT 1 FROM main.sqlite_schema
                               WHERE type='table' AND name='djmdContent' COLLATE NOCASE)",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        catalog,
        "Desktop timings belong only in the private Recordbox catalog"
    );
    super::atomic_edit(&conn, || {
        conn.execute(
            "INSERT INTO main.desktop_db_timings
                 (recorded_utc_ms,operation,item_count,elapsed_us,sqlite_version,phases_json)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                chrono::Utc::now().timestamp_millis(),
                op.name(),
                count,
                micros(elapsed),
                rusqlite::version(),
                phases.to_string(),
            ],
        )?;
        conn.execute(
            "DELETE FROM main.desktop_db_timings WHERE id <=
                (SELECT id FROM main.desktop_db_timings ORDER BY id DESC LIMIT 1 OFFSET ?1)",
            [HISTORY_LIMIT],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_timing_history_is_bounded_and_never_created_in_the_native_catalog() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = root.path().join("library.db");
        let native = root.path().join("master.db");
        let source = Connection::open(&native)?;
        source
            .execute_batch("CREATE TABLE djmdContent(ID); INSERT INTO djmdContent VALUES(17);")?;
        let before = std::fs::read(&native)?;
        let db = crate::db::Db::open(&local)?;
        let phases = serde_json::json!({"native_commit_us": 27});
        assert!(store_local(
            &native,
            &native,
            Operation::WriteBack,
            1,
            Duration::ZERO,
            &phases
        )
        .is_err());
        for n in 0..HISTORY_LIMIT + 2 {
            store_local(
                &local,
                &native,
                Operation::WriteBack,
                n,
                Duration::from_micros(42),
                &phases,
            )?;
        }
        let (rows, first, latest): (i64, i64, i64) = db.conn.query_row(
            "SELECT COUNT(*),MIN(item_count),MAX(item_count) FROM desktop_db_timings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!((rows, first, latest), (HISTORY_LIMIT, 2, HISTORY_LIMIT + 1));
        assert_eq!(before, std::fs::read(native)?);
        Ok(())
    }

    #[test]
    fn desktop_timing_storage_never_waits_for_the_local_writer() -> Result<()> {
        let root = tempfile::tempdir()?;
        let local = root.path().join("library.db");
        let native = root.path().join("master.db");
        Connection::open(&native)?.execute_batch("CREATE TABLE djmdContent(ID)")?;
        let db = crate::db::Db::open(&local)?;
        db.conn.execute_batch("BEGIN IMMEDIATE")?;
        let start = std::time::Instant::now();
        assert!(store_local(
            &local,
            &native,
            Operation::ImportRead,
            1,
            Duration::ZERO,
            &serde_json::json!({}),
        )
        .is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        db.conn.execute_batch("ROLLBACK")?;
        assert_eq!(
            db.conn
                .query_row("SELECT COUNT(*) FROM desktop_db_timings", [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
}
