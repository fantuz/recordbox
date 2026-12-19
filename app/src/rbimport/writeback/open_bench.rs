//! Opt-in measurement of native open costs on a synthetic 30,000-track library
//! (#198, #187). It prints a table and checks nothing about speed:
//!
//! ```sh
//! cargo test --locked --bin recordbox writeback::open_bench -- --ignored --nocapture --test-threads=1
//! ```
use super::storage::{self, RecoveryCopy};
use crate::rbimport::{cipher_key, MASTER_DB_KEY, REQUIRED_SCHEMA};
use anyhow::Result;
use rusqlite::{params, Connection, OpenFlags};
use std::path::Path;
use std::time::{Duration, Instant};

const TRACKS: i64 = 30_000;

/// Roughly the shape of the measured 39,278-track library in #197, scaled to
/// 30,000 tracks: 1.66 cues and 4.5 registered files per track, a JSON cue
/// mirror per track and the low-cardinality flag indexes rekordbox creates.
fn build(source: &Path) -> Result<()> {
    std::fs::create_dir_all(source.join("share"))?;
    let db = Connection::open(source.join("master.db"))?;
    db.pragma_update(None, "key", MASTER_DB_KEY)?;
    db.execute_batch("PRAGMA journal_mode=WAL;")?;
    for (table, cols) in REQUIRED_SCHEMA {
        let extra = match *table {
            "djmdContent" => ", UUID, Title, ArtistName, AlbumName, Commnt, OrgFolderPath, KeyID, Length, rb_local_usn, usn, updated_at",
            "djmdCue" => ", ID, UUID, InFrame, rb_local_usn, usn",
            _ => "",
        };
        db.execute(
            &format!("CREATE TABLE {table} ({}{extra})", cols.join(", ")),
            [],
        )?;
    }
    db.execute_batch(
        "CREATE TABLE contentFile(ID, ContentID, Path, Hash, Size, rb_local_path, rb_local_deleted, rb_local_usn, usn, updated_at);
         CREATE TABLE contentCue(ID, ContentID, Cues, rb_cue_count, rb_local_deleted, rb_local_usn, usn, updated_at);
         CREATE TABLE agentRegistry(registry_id TEXT PRIMARY KEY, int_1 INTEGER, updated_at TEXT);
         INSERT INTO agentRegistry VALUES ('localUpdateCount', 400000, 'now');
         BEGIN;",
    )?;
    let mut content = db.prepare(
        "INSERT INTO djmdContent(ID,FolderPath,AnalysisDataPath,FileType,Rating,ColorID,DJPlayCount,BPM,rb_local_deleted,
            UUID,Title,ArtistName,AlbumName,Commnt,OrgFolderPath,KeyID,Length,rb_local_usn,usn,updated_at)
         VALUES (?1,?2,?3,1,?4,0,?5,12800,0,?6,?7,?8,?9,'',?2,?10,300,?1,?1,'2026-12-19 10:00:00.000 +00:00')",
    )?;
    let mut cue = db.prepare(
        "INSERT INTO djmdCue(ID,UUID,ContentID,InMsec,InFrame,OutMsec,Kind,Color,ActiveLoop,Comment,updated_at,rb_local_deleted,rb_local_usn,usn)
         VALUES (?1,?2,?3,?4,?4*3/20,-1,?5,-1,0,?6,'2026-12-19',0,?1,?1)",
    )?;
    let mut file = db.prepare(
        "INSERT INTO contentFile VALUES (?1,?2,?3,'0123456789abcdef0123456789abcdef',4096,?3,0,?1,?1,'2026-12-19')",
    )?;
    let mut mirror =
        db.prepare("INSERT INTO contentCue VALUES (?1,?1,?2,?3,0,?1,?1,'2026-12-19')")?;
    let (mut cue_id, mut file_id) = (1i64, 1i64);
    for id in 1..=TRACKS {
        let dir = format!("/PIONEER/USBANLZ/P{:03X}/{:08X}", id % 4096, id);
        content.execute(params![
            id,
            format!(
                "C:/Users/dj/Music/Artist {}/Album {}/Track {id} (Extended Mix).flac",
                id % 997,
                id % 3001
            ),
            format!("{dir}/ANLZ0000.DAT"),
            id % 6,
            id % 40,
            format!("{:08x}-0000-4000-8000-{:012x}", id, id),
            format!("Track {id} (Extended Mix)"),
            format!("Artist {}", id % 997),
            format!("Album {}", id % 3001),
            id % 24 + 1
        ])?;
        let cues = 1 + (id * 2) % 3 / 2 + i64::from(id % 3 == 0);
        let mut entries = Vec::new();
        for n in 0..cues {
            let ms = 1000 * (n + 1) + id % 997;
            cue.execute(params![
                cue_id,
                format!("cue-{cue_id}"),
                id,
                ms,
                n + 1,
                if n == 0 { "1.1Bars" } else { "" }
            ])?;
            entries.push(format!(
                "{{\"ID\":\"{cue_id}\",\"ContentID\":\"{id}\",\"InMsec\":{ms},\"Kind\":{}}}",
                n + 1
            ));
            cue_id += 1;
        }
        mirror.execute(params![id, format!("[{}]", entries.join(",")), cues])?;
        for ext in ["DAT", "EXT", "2EX", "3EX"]
            .iter()
            .take(if id % 2 == 0 { 4 } else { 3 })
        {
            file.execute(params![file_id, id, format!("{dir}/ANLZ0000.{ext}")])?;
            file_id += 1;
        }
        file.execute(params![
            file_id,
            id,
            format!("/PIONEER/Artwork/{:05}/a{id}.jpg", id % 1000)
        ])?;
        file_id += 1;
    }
    drop((content, cue, file, mirror));
    db.execute_batch(
        "COMMIT;
         CREATE INDEX content_deleted ON djmdContent(rb_local_deleted);
         CREATE INDEX content_path ON djmdContent(FolderPath);
         CREATE INDEX cue_content ON djmdCue(ContentID);
         CREATE INDEX cue_deleted ON djmdCue(rb_local_deleted);
         CREATE INDEX file_content ON contentFile(ContentID);
         CREATE INDEX file_deleted ON contentFile(rb_local_deleted);
         CREATE INDEX file_usn ON contentFile(rb_local_usn);
         CREATE INDEX mirror_content ON contentCue(ContentID);
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    Ok(())
}

fn median(mut samples: Vec<Duration>) -> String {
    samples.sort();
    let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
    format!(
        "{:.1} ms (range {:.1}–{:.1}, n={})",
        ms(&samples[samples.len() / 2]),
        ms(&samples[0]),
        ms(samples.last().unwrap()),
        samples.len()
    )
}

fn timed(f: impl FnOnce() -> Result<()>) -> Result<Duration> {
    let start = Instant::now();
    f()?;
    Ok(start.elapsed())
}

#[test]
#[ignore = "measurement: builds a 30,000-track encrypted library and prints timings"]
fn native_open_and_write_back_costs_on_a_30k_track_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let base = root.path().canonicalize()?;
    let source = base.join("desktop");
    let backups = base.join("recovery");
    let built = timed(|| build(&source))?;
    let master = source.join("master.db");
    let size = std::fs::metadata(&master)?.len();
    let open_read = |raw: bool| -> Result<Duration> {
        cipher_key::use_raw_keys(raw);
        timed(|| {
            let c = cipher_key::open(&master, OpenFlags::SQLITE_OPEN_READ_ONLY, |_| Ok(()))?;
            c.query_row("SELECT count(*) FROM djmdContent", [], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok(())
        })
    };
    // The first raw-key open includes the one derivation for this salt.
    let first_raw = open_read(true)?;
    let (mut kdf_each_open, mut derived_once) = (vec![], vec![]);
    for _ in 0..7 {
        kdf_each_open.push(open_read(false)?);
        derived_once.push(open_read(true)?);
    }
    cipher_key::use_raw_keys(true);
    let c = cipher_key::open(&master, OpenFlags::SQLITE_OPEN_READ_ONLY, |_| Ok(()))?;
    let mut checks = vec![];
    for pragma in ["integrity_check", "quick_check", "cipher_integrity_check"] {
        let mut samples = vec![];
        for _ in 0..3 {
            samples.push(timed(|| {
                let mut st = c.prepare(&format!("PRAGMA {pragma}"))?;
                let mut rows = st.query([])?;
                while rows.next()?.is_some() {}
                Ok(())
            })?);
        }
        checks.push((pragma, median(samples)));
    }
    // #187's first candidate: a 32 MiB page cache for the snapshot validation only.
    c.pragma_update(None, "cache_size", -32_768_i64)?;
    let mut samples = vec![];
    for _ in 0..3 {
        samples.push(timed(|| {
            c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?;
            Ok(())
        })?);
    }
    checks.push(("integrity_check with cache_size=-32768", median(samples)));
    drop(c);
    // A one-field write-back through the real writer: lock, integrity check,
    // verified recovery copy, update, commit. Alternate the two ways of opening.
    let mut rating = 0;
    let mut write = |raw: bool| -> Result<Duration> {
        cipher_key::use_raw_keys(raw);
        rating = (rating + 1) % 6;
        timed(|| {
            storage::apply_with_policy(&source, &backups, RecoveryCopy::Keep, |db| {
                db.execute("UPDATE djmdContent SET Rating=?1 WHERE ID=15000", [rating])?;
                Ok(((), vec![]))
            })?;
            Ok(())
        })
    };
    let (mut writes_kdf_each_open, mut writes_derived_once) = (vec![], vec![]);
    for _ in 0..3 {
        writes_kdf_each_open.push(write(false)?);
        writes_derived_once.push(write(true)?);
    }
    cipher_key::use_raw_keys(true);
    println!(
        "\n### Native opens on a synthetic {TRACKS}-track library ({:.1} MB, built in {:.1} s)\n",
        size as f64 / 1e6,
        built.as_secs_f64()
    );
    println!("| Measurement | Result |\n| --- | --- |");
    println!(
        "| Open + first read, passphrase (PBKDF2 in SQLCipher each time) | {} |",
        median(kdf_each_open)
    );
    println!(
        "| Open + first read, raw key (derived once) | {} |",
        median(derived_once)
    );
    println!(
        "| First raw-key open, including the one derivation | {:.1} ms |",
        first_raw.as_secs_f64() * 1000.0
    );
    for (pragma, result) in checks {
        println!("| PRAGMA {pragma} | {result} |");
    }
    println!(
        "| One-field write-back with recovery copy, passphrase | {} |",
        median(writes_kdf_each_open)
    );
    println!(
        "| One-field write-back with recovery copy, raw key | {} |",
        median(writes_derived_once)
    );
    Ok(())
}
