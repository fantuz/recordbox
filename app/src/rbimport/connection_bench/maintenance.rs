//! Compare file-level candidates only on disposable copies of the generated case.
use super::{authenticate, extract, number, page_size, planner_controls, skewed, string, trials};
use crate::rbimport::{open_checked_snapshot, snapshot, MASTER_DB_KEY};
use anyhow::{ensure, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::{path::Path, time::Instant};

fn schema(c: &Connection) -> Result<String> {
    Ok(string(
        c,
        "SELECT group_concat(sql, char(10)) FROM
        (SELECT sql FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*' ORDER BY name)",
    )?)
}

pub(super) fn import_plans(c: &Connection) -> Result<Value> {
    let mut plans = json!({});
    for (label,sql) in [
        ("collection","SELECT * FROM djmdContent WHERE (rb_local_deleted = 0 OR rb_local_deleted IS NULL)"),
        ("cues","SELECT ContentID, InMsec, OutMsec, Kind, Color, NULL AS palette, ActiveLoop, Comment, updated_at, rb_local_deleted FROM djmdCue WHERE (rb_local_deleted = 0 OR rb_local_deleted IS NULL) ORDER BY InMsec"),
        ("playlists","SELECT ID, Seq, Name, Attribute, ParentID, SmartList FROM djmdPlaylist WHERE (rb_local_deleted = 0 OR rb_local_deleted IS NULL) ORDER BY Seq"),
        ("members","SELECT PlaylistID, ContentID, TrackNo FROM djmdSongPlaylist WHERE (rb_local_deleted = 0 OR rb_local_deleted IS NULL)"),
    ] {
        let mut stmt=c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let plan=stmt.query_map([],|r|r.get::<_,String>(3))?.collect::<rusqlite::Result<Vec<_>>>()?;
        plans[label]=json!(plan);
    }
    Ok(plans)
}

#[derive(Clone, Copy)]
pub(super) enum Workload {
    Uniform,
    Inventory,
}

impl Workload {
    fn read(self, db: &Connection, source: &Path) -> Result<Value> {
        match self {
            Self::Uniform => extract(db, source),
            Self::Inventory => skewed::read(db, source),
        }
    }

    fn controls(self, db: &Connection) -> Result<Value> {
        match self {
            Self::Uniform => planner_controls(db),
            Self::Inventory => skewed::queries(db),
        }
    }
}

pub(super) fn compare(source: &Path, copies: &Path, workload: Workload) -> Result<Value> {
    let mut results = json!({});
    for (label, sql) in [
        ("untreated", ""),
        ("analyze", "ANALYZE;"),
        ("vacuum", "VACUUM;"),
        ("both", "ANALYZE; VACUUM;"),
    ] {
        // Recreate each case from the same reference bytes. Leave that reference
        // untouched. Create free pages without changing any imported row.
        trials::check_stop()?;
        let copy = snapshot(source, copies)?;
        let path = copy.path().join("master.db");
        let writable = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        writable.pragma_update(None, "key", MASTER_DB_KEY)?;
        writable.execute_batch(match workload {
            Workload::Uniform => "DELETE FROM payload WHERE rowid % 8 = 0;",
            Workload::Inventory => {
                "CREATE TABLE scratch AS SELECT * FROM contentFile; DROP TABLE scratch;"
            }
        })?;
        ensure!(number(&writable, "PRAGMA wal_checkpoint(TRUNCATE)")? == 0);
        let before = number(&writable, "PRAGMA freelist_count")?;
        ensure!(before > 0);
        let original_schema = schema(&writable)?;
        let initial_page_size = page_size(&writable)?;
        trials::check_stop()?;
        let start = Instant::now();
        writable.execute_batch(sql)?;
        let elapsed = start.elapsed().as_micros();
        ensure!(number(&writable, "PRAGMA wal_checkpoint(TRUNCATE)")? == 0);
        writable.close().map_err(|(_, err)| err)?;

        // The fresh, validated reader must see committed changes and persisted stats.
        trials::check_stop()?;
        let db = open_checked_snapshot(&path, true, false, None)?;
        authenticate(&db)?;
        ensure!(schema(&db)? == original_schema && page_size(&db)? == initial_page_size);
        ensure!(string(&db, "PRAGMA journal_mode")? == "wal");
        let after = number(&db, "PRAGMA freelist_count")?;
        if sql.contains("VACUUM") {
            ensure!(after < before);
        }
        let stat1 = number(
            &db,
            "SELECT count(*) FROM sqlite_schema WHERE name='sqlite_stat1'",
        )?;
        ensure!((stat1 == 1) == sql.contains("ANALYZE"));
        trials::check_stop()?;
        let first = workload.read(&db, source)?;
        trials::check_stop()?;
        let warm = workload.read(&db, source)?;
        trials::check_stop()?;
        results[label] = json!({
            "maintenance_us":elapsed,"free_pages_before":before,"free_pages_after":after,
            "page_count":number(&db,"PRAGMA page_count")?,"bytes":path.metadata()?.len(),
            "stat1":stat1==1,"stat4":number(&db,"SELECT count(*) FROM sqlite_schema WHERE name='sqlite_stat4'")?==1,
            "first":first,"warm":warm,
            "import_plans":import_plans(&db)?,"planner_controls":workload.controls(&db)?,
        });
    }
    Ok(results)
}
