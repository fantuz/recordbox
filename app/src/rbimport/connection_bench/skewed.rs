//! Generated row counts from the anonymous 10 December inventory in #197.
//! Titles, paths, cue placement, distribution and dirty flags are invented.
use super::{counter, generated_collection, number, read_library};
use anyhow::{ensure, Result};
use rusqlite::{ffi, Connection, StatementStatus};
use serde_json::{json, Value};
use std::{path::Path, time::Instant};

const TRACKS: usize = 39_278;
const FILES: i64 = 176_828;

pub(super) fn fixture(source: &Path) -> Result<Connection> {
    let db = generated_collection(source, TRACKS)?;
    // Both join keys get the same affinity as djmdContent.ID in the generated
    // schema. Giving only ContentID integer affinity can disable track_id.
    db.execute_batch(
        "CREATE UNIQUE INDEX track_id ON djmdContent(ID);
         INSERT INTO djmdCue(ContentID,InMsec,OutMsec,Kind,rb_local_deleted)
            SELECT ID,1000,-1,1,0 FROM djmdContent WHERE ID<=26000
            UNION ALL SELECT ID,2000,-1,2,0 FROM djmdContent WHERE ID<=26000
            UNION ALL SELECT ID,3000,-1,3,0 FROM djmdContent WHERE ID<=13254;
         CREATE INDEX cue_content ON djmdCue(ContentID);
         CREATE INDEX cue_deleted ON djmdCue(rb_local_deleted);
         INSERT INTO djmdPlaylist(ID,Seq,Name,Attribute,ParentID,rb_local_deleted)
            VALUES(1,1,'Missing WAL',0,'root',0),(2,2,'Short',0,'root',0);
         INSERT INTO djmdSongPlaylist(PlaylistID,ContentID,TrackNo,rb_local_deleted)
            SELECT 1,ID,-ID,0 FROM djmdContent
            UNION ALL SELECT 2,ID,ID,0 FROM djmdContent WHERE ID<=128;
         CREATE INDEX members ON djmdSongPlaylist(PlaylistID,TrackNo);
         CREATE TABLE contentFile(ID INTEGER PRIMARY KEY,ContentID,
            rb_local_deleted INTEGER,rb_file_hash_dirty INTEGER,rb_file_size_dirty INTEGER);",
    )?;
    db.execute(
        "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
         INSERT INTO contentFile SELECT n,1+(n*104729)%?2,0,n%997=0,n%1453=0 FROM ids",
        [FILES, TRACKS as i64],
    )?;
    db.execute_batch(
        "CREATE INDEX by_hash ON contentFile(rb_file_hash_dirty);
         CREATE INDEX by_size ON contentFile(rb_file_size_dirty);
         CREATE INDEX by_file_content ON contentFile(ContentID);
         CREATE INDEX content_file_rb_local_deleted ON contentFile(rb_local_deleted);
         COMMIT; PRAGMA wal_checkpoint(TRUNCATE);
         UPDATE djmdPlaylist SET Name='Committed WAL' WHERE ID=1;",
    )?;
    ensure!(number(&db, "SELECT count(*) FROM djmdCue")? == 65_254);
    ensure!(number(&db, "SELECT count(*) FROM contentFile")? == FILES);
    ensure!(source.join("master.db-wal").metadata()?.len() > 32);
    Ok(db)
}

// The timer includes the production reader but excludes comparison with the
// independent row generator. A faster incomplete result is a failed run.
pub(super) fn read(db: &Connection, source: &Path) -> Result<Value> {
    ensure!(db.is_readonly("main")?);
    let hits = counter(db, ffi::SQLITE_DBSTATUS_CACHE_HIT)?;
    let misses = counter(db, ffi::SQLITE_DBSTATUS_CACHE_MISS)?;
    let start = Instant::now();
    let library = read_library(db, &source.join("share"))?;
    let elapsed = start.elapsed().as_micros();
    ensure!(library.tracks.len() == TRACKS && library.not_local == 0);
    let mut seen = vec![false; TRACKS];
    for track in &library.tracks {
        let id: usize = track.rb_id.parse()?;
        ensure!((1..=TRACKS).contains(&id) && !seen[id - 1]);
        seen[id - 1] = true;
        ensure!(track.xt.track.title == format!("Track {id}"));
        let count = match id {
            1..=13254 => 3,
            13255..=26000 => 2,
            _ => 0,
        };
        ensure!(track.xt.cues.len() == count);
        for (i, cue) in track.xt.cues.iter().enumerate() {
            ensure!(cue.start == (i + 1) as f64 && cue.end.is_none());
        }
    }
    ensure!(library.playlists.len() == 2);
    for (list, title, n, reverse) in [
        (&library.playlists[0], "Committed WAL", TRACKS, true),
        (&library.playlists[1], "Short", 128, false),
    ] {
        ensure!(list.name == title && list.track_keys.len() == n);
        for (i, id) in list.track_keys.iter().enumerate() {
            let expected = if reverse { n - i } else { i + 1 };
            ensure!(id == &expected.to_string());
        }
    }
    Ok(json!({
        "read_library_us":elapsed,
        "cache_bytes":counter(db, ffi::SQLITE_DBSTATUS_CACHE_USED)?,
        "hits":counter(db, ffi::SQLITE_DBSTATUS_CACHE_HIT)?-hits,
        "misses":counter(db, ffi::SQLITE_DBSTATUS_CACHE_MISS)?-misses,
    }))
}

fn explain(db: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut st = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    let plan = st
        .query_map([], |r| r.get::<_, String>(3))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(plan)
}

// The flag controls distinguish a full walk of a broad index from a point
// lookup even if both report zero full table scans. No index hints ship.
pub(super) fn queries(db: &Connection) -> Result<Value> {
    let mut result = json!({});
    for (name, col, every, hint) in [
        ("hash_dirty", "rb_file_hash_dirty", 997, ""),
        ("size_dirty", "rb_file_size_dirty", 1453, ""),
        (
            "broad",
            "rb_file_hash_dirty",
            997,
            "INDEXED BY content_file_rb_local_deleted",
        ),
        ("selective", "rb_file_hash_dirty", 997, "INDEXED BY by_hash"),
    ] {
        let sql = format!(
            "SELECT ID FROM contentFile {hint} WHERE rb_local_deleted=0 AND {col}=1 ORDER BY rowid"
        );
        let mut stmt = db.prepare(&sql)?;
        let start = Instant::now();
        let ids = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let elapsed = start.elapsed().as_micros();
        ensure!(ids
            .iter()
            .copied()
            .eq((1..=FILES / every).map(|i| i * every)));
        let steps = stmt.get_status(StatementStatus::VmStep);
        let sorts = stmt.get_status(StatementStatus::Sort);
        match name {
            "broad" => ensure!(steps > 100_000),
            "selective" => ensure!((1..10_000).contains(&steps) && sorts == 0),
            _ => {}
        }
        result[name] = json!({"rows":ids.len(), "vm_steps":steps,"sorts":sorts,
            "elapsed_us":elapsed,"plan":explain(db,&sql)?});
    }
    let sql = "SELECT count(*),sum(f.ID) FROM contentFile f JOIN djmdContent c ON c.ID=f.ContentID
               WHERE f.rb_local_deleted=0 AND c.rb_local_deleted=0";
    let mut stmt = db.prepare(sql)?;
    let now = Instant::now();
    let pair: (i64, i64) = stmt.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let elapsed = now.elapsed().as_micros();
    ensure!(pair == (FILES, FILES * (FILES + 1) / 2));
    result["file_join"] = json!({"rows":pair.0,"elapsed_us":elapsed,"plan":explain(db,sql)?,
        "vm_steps":stmt.get_status(StatementStatus::VmStep)});
    Ok(result)
}
