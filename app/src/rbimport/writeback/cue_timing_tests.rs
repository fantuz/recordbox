//! Creating and retiming cues (#210, #104), the write-back preflight (#212) and
//! cloud twins, on encrypted disposable libraries.
use super::integration_tests::Libraries;
use super::*;
use crate::model::{Beat, Cue, CueKind};
use crate::{db::Db, export::anlz, rbimport};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::json;

const OWNER: &str = "f0214d3b-d66c-46a1-8927-04de39519c39";
const ANALYSIS: &str = "/PIONEER/USBANLZ/P002/ANLZ0000.DAT";
const FLAC_SEEK: &str = "2478080,7209402,4096";

fn native(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    db.pragma_update(None, "key", rbimport::MASTER_DB_KEY)?;
    Ok(db)
}

fn rows(db: &Connection, sql: &str) -> Result<Vec<Vec<Value>>> {
    let mut st = db.prepare(sql)?;
    let n = st.column_count();
    let rows = st.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

struct Fixture {
    f: Libraries,
    master: PathBuf,
}

impl Fixture {
    /// Track 10 gets a native beat grid (120 BPM, first beat at 250 ms) and the
    /// cue columns of rekordbox 7. With `cues`, it also gets hot cue A at 500 ms
    /// and hot cue B at 8 s carrying FLAC seek info, mirrored in contentCue.
    /// Track 11, never imported, has a cue of its own that must stay untouched.
    fn new(grid: bool, cues: bool, mirror: bool) -> Result<Self> {
        Self::with_beats(
            grid.then_some(constant_beats as fn() -> Vec<Beat>),
            cues,
            mirror,
        )
    }

    /// As `new`, with the given native beat grid instead of the constant one.
    fn with_beats(beats: Option<fn() -> Vec<Beat>>, cues: bool, mirror: bool) -> Result<Self> {
        let f = Libraries::new()?;
        let master = f.source.join("master.db");
        let db = native(&master)?;
        db.execute_batch(
            "ALTER TABLE djmdCue ADD COLUMN InFrame INTEGER; ALTER TABLE djmdCue ADD COLUMN OutFrame INTEGER;
             ALTER TABLE djmdCue ADD COLUMN InMpegFrame INTEGER; ALTER TABLE djmdCue ADD COLUMN InMpegAbs INTEGER;
             ALTER TABLE djmdCue ADD COLUMN OutMpegFrame INTEGER; ALTER TABLE djmdCue ADD COLUMN OutMpegAbs INTEGER;
             ALTER TABLE djmdCue ADD COLUMN CueMicrosec INTEGER; ALTER TABLE djmdCue ADD COLUMN InPointSeekInfo TEXT;
             ALTER TABLE djmdCue ADD COLUMN OutPointSeekInfo TEXT; ALTER TABLE djmdCue ADD COLUMN ColorTableIndex INTEGER;
             ALTER TABLE djmdCue ADD COLUMN BeatLoopSize INTEGER; ALTER TABLE djmdCue ADD COLUMN created_at TEXT;
             ALTER TABLE djmdCue ADD COLUMN rb_data_status INTEGER; ALTER TABLE djmdCue ADD COLUMN rb_local_data_status INTEGER;
             ALTER TABLE djmdCue ADD COLUMN usn INTEGER;
             INSERT INTO djmdContent(ID,UUID,FolderPath,Title,Rating,BPM) VALUES
                ('11','5d3c1a0e-63a4-4f55-9a43-2f3f7d8d1e11','/elsewhere/other.wav','Other',3,12800);
             INSERT INTO djmdCue(ID,UUID,ContentID,InMsec,OutMsec,Kind,Color,ActiveLoop,Comment,rb_local_synced,
                rb_local_usn,updated_at,rb_local_deleted,InFrame,OutFrame,InMpegFrame,InMpegAbs,CueMicrosec,InPointSeekInfo)
                VALUES ('other','other-uuid','11',700,-1,1,-1,0,'Keep',1,1,'first',0,105,0,0,0,0,'');
             INSERT INTO contentCue(ID,UUID,ContentID,Cues,rb_cue_count,rb_local_deleted,updated_at,rb_local_synced,rb_local_usn)
                VALUES ('other-cache','other-mirror','11','[{\"ID\":\"other\"}]',1,0,'first',1,1);",
        )?;
        if let Some(beats) = beats {
            let dat = f
                .source
                .join("share")
                .join(ANALYSIS.trim_start_matches('/'));
            std::fs::create_dir_all(dat.parent().unwrap())?;
            std::fs::write(
                &dat,
                anlz::build(&f.audio, &beats(), &Default::default(), &[], 0, 44100).dat,
            )?;
            db.execute(
                "UPDATE djmdContent SET AnalysisDataPath=? WHERE ID='10'",
                [ANALYSIS],
            )?;
        }
        let entry = |id: &str, kind: i64, ms: i64, palette: i64, comment: &str, seek: &str| {
            json!({"ID": id, "UUID": format!("{id}-uuid"), "ContentID": "10", "ContentUUID": OWNER, "Kind": kind,
                "InMsec": ms, "InFrame": ms * 3 / 20, "InMpegFrame": 0, "InMpegAbs": 0, "OutMsec": -1, "OutFrame": 0,
                "OutMpegFrame": 0, "OutMpegAbs": 0, "Color": -1, "ColorTableIndex": palette, "ActiveLoop": 0,
                "Comment": comment, "BeatLoopSize": 0, "CueMicrosec": 0, "InPointSeekInfo": seek, "OutPointSeekInfo": "",
                "rb_local_usn": 1, "rb_local_synced": 1, "created_at": "2026-12-13T10:00:00.000+00:00",
                "updated_at": "2026-12-13T10:00:00.000+00:00"})
        };
        let mut entries = vec![];
        if cues {
            for (id, kind, ms, palette, comment, seek) in [
                ("deckcue", 1, 500, 19, "First", ""),
                ("flaccue", 2, 8000, 5, "Seek", FLAC_SEEK),
            ] {
                db.execute(
                    "INSERT INTO djmdCue(ID,UUID,ContentID,ContentUUID,InMsec,OutMsec,Kind,Color,ActiveLoop,Comment,
                        rb_local_synced,rb_local_usn,updated_at,rb_local_deleted,InFrame,OutFrame,InMpegFrame,InMpegAbs,
                        OutMpegFrame,OutMpegAbs,CueMicrosec,InPointSeekInfo,OutPointSeekInfo,ColorTableIndex,BeatLoopSize)
                     VALUES (?1,?2,'10',?3,?4,-1,?5,-1,0,?6,1,1,'2026-12-12 09:00:00.000 +00:00',0,?7,0,0,0,0,0,0,?8,'',?9,0)",
                    params![id, format!("{id}-uuid"), OWNER, ms, kind, comment, ms * 3 / 20, seek, palette],
                )?;
                entries.push(entry(id, kind, ms, palette, comment, seek));
            }
        }
        if mirror {
            db.execute(
                "INSERT INTO contentCue(ID,UUID,ContentID,Cues,rb_cue_count,rb_local_deleted,updated_at,rb_local_synced,rb_local_usn)
                 VALUES ('cache','mirror-uuid','10',?1,?2,0,'2026-12-12 09:00:00.000 +00:00',1,1)",
                params![serde_json::to_string(&entries)?, entries.len() as i64],
            )?;
        }
        // Comparable timestamps, older than the sync times some tests record. The track's
        // recorded length (whole seconds) covers its 32 s beat grid.
        db.execute(
            "UPDATE djmdContent SET updated_at='2026-12-12 09:00:00.000 +00:00', Length=40 WHERE ID='10'",
            [],
        )?;
        drop(db);
        let local = Db::open(&f.local)?;
        rbimport::merge::apply(
            &local,
            &rbimport::load_from(&f.source, f.local.parent().unwrap())?,
        )?;
        Ok(Self { f, master })
    }

    fn local(&self) -> Result<(Db, i64)> {
        let db = Db::open(&self.f.local)?;
        let id = db
            .track_at_path(&self.f.audio)?
            .context("imported track")?
            .id;
        Ok((db, id))
    }

    /// Replace the local cues of track 10 through `edit`.
    fn edit_cues(&self, edit: impl FnOnce(&mut Vec<Cue>, i64)) -> Result<()> {
        let (db, id) = self.local()?;
        let mut cues = db.cues(id)?;
        edit(&mut cues, id);
        db.replace_cues(id, &cues)?;
        Ok(())
    }

    fn cue_row(&self) -> Result<(Plan, usize)> {
        let plan = preview(&self.f.local, &self.f.source)?;
        let index = plan
            .rows
            .iter()
            .position(|r| r.field == Field::Cues)
            .context("no cue row")?;
        Ok((plan, index))
    }

    fn native_state(&self) -> Result<Vec<Vec<Value>>> {
        let db = native(&self.master)?;
        let mut all = rows(&db, "SELECT * FROM djmdCue ORDER BY ID")?;
        all.extend(rows(&db, "SELECT * FROM contentCue ORDER BY ID")?);
        all.extend(rows(&db, "SELECT * FROM djmdContent ORDER BY ID")?);
        all.extend(rows(
            &db,
            "SELECT * FROM agentRegistry ORDER BY registry_id",
        )?);
        Ok(all)
    }
}

/// 64 beats at 120 BPM, the first at 250 ms.
fn constant_beats() -> Vec<Beat> {
    (0..64)
        .map(|index| Beat {
            index,
            beat: (index % 4) as u8 + 1,
            time: 0.25 + 0.5 * index as f64,
            bpm: 120.0,
        })
        .collect()
}

/// A Dynamic grid as rekordbox's analysis writes most of them (80 % of the grids in one real
/// library): 16 beats at 120 BPM, a step to 128 BPM, then a tempo that drifts beat by beat
/// between 127.90 and 128.10, and a bar that restarts on beat 42. Times are whole
/// milliseconds, as the DAT stores them.
fn dynamic_beats() -> Vec<Beat> {
    let mut time = 0.25;
    (0..48usize)
        .map(|index| {
            let bpm = match index {
                0..=15 => 120.0,
                16..=31 => 128.0,
                _ => 128.0 + 0.1 * (index as f64 * 1.3).sin(),
            };
            let bpm = (bpm * 100.0).round() / 100.0;
            let beat = if index >= 42 {
                (index - 42) % 4 + 1
            } else {
                index % 4 + 1
            } as u8;
            let at = (time * 1000.0_f64).round() / 1000.0;
            time += 60.0 / bpm;
            Beat {
                index,
                beat,
                time: at,
                bpm,
            }
        })
        .collect()
}

fn new_cue(
    track_id: i64,
    slot: i32,
    start: f64,
    end: Option<f64>,
    color: u8,
    comment: &str,
) -> Cue {
    Cue {
        id: 0,
        track_id,
        kind: if slot < 0 {
            CueKind::Memory
        } else {
            CueKind::Hot
        },
        slot,
        start,
        end,
        color,
        comment: comment.into(),
        active_loop: false,
    }
}

fn retime(cues: &mut [Cue], slot: i32, start: f64) {
    cues.iter_mut()
        .find(|c| c.kind == CueKind::Hot && c.slot == slot)
        .unwrap()
        .start = start;
}

#[test]
fn cue_xml_preserves_current_native_fields_and_rechecks_before_save() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    let f = &fx.f;
    fx.edit_cues(|cues, _| {
        retime(cues, 1, 6.625);
        cues[0].comment = "Test & <review>".into();
    })?;
    let (plan, _) = fx.cue_row()?;
    // Changes in rekordbox after preview. Its current BPM can differ from
    // the stored grid. Preserve both independently of the local metadata.
    native(&fx.master)?.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT;
         UPDATE djmdContent SET BPM=12345, KeyID='2', Rating=4, DJPlayCount=42,
            OrgFolderPath=FolderPath, CueUpdated=7 WHERE ID='10';
         INSERT INTO djmdContent(ID,FolderPath,rb_local_deleted)
            SELECT '99', FolderPath, 1 FROM djmdContent WHERE ID='10';",
    )?;
    let before = fx.native_state()?;
    let review = || cue_xml::review(&f.local, &f.source, plan.clone());
    let approved = review()?;
    assert!(
        approved.output.skipped.is_empty(),
        "{:?}",
        approved.output.skipped
    );
    assert_eq!(approved.output.included.len(), 1);
    let path = f.local.with_file_name("cues.xml");
    cue_xml::save(&f.local, &f.source, approved, &path)?;
    let xml = std::fs::read_to_string(&path)?;
    for expected in [
        "Entries=\"1\"",
        "TrackID=\"10\"",
        "AverageBpm=\"123.45\"",
        "Tonality=\"Gm\"",
        "PlayCount=\"42\"",
        "Rating=\"204\"",
        "Inizio=\"0.250\" Bpm=\"120.00\"",
        "Start=\"6.625\"",
        "Test &amp; &lt;review&gt;",
    ] {
        assert!(xml.contains(expected), "Missing {expected} in {xml}");
    }
    assert_eq!(xml.matches("<TEMPO ").count(), 64);
    assert_eq!(xml.matches("<POSITION_MARK ").count(), 2);
    assert!(cue_xml::save(&f.local, &f.source, review()?, &path).is_err());
    assert_eq!(std::fs::read_to_string(&path)?, xml);
    assert_eq!(fx.native_state()?, before);
    let stale = review()?;
    native(&fx.master)?.execute("UPDATE djmdContent SET DJPlayCount=43 WHERE ID='10'", [])?;
    let late = path.with_file_name("late.xml");
    assert!(cue_xml::save(&f.local, &f.source, stale, &late).is_err());
    assert!(!late.exists());
    Ok(())
}

#[test]
fn cues_on_a_dynamic_grid_are_written_without_a_grid_hold() -> Result<()> {
    let x = Fixture::with_beats(Some(dynamic_beats), true, true)?;
    x.edit_cues(|cues, id| {
        // A pad moved into the 128 BPM section, and a new one in the drifting part.
        retime(cues, 0, 9.3757);
        cues.push(new_cue(id, 2, 17.5, None, 41, ""));
    })?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(
        plan.rows[row].reason, None,
        "a Dynamic grid must not read as a different grid: {:#?}",
        plan.rows
    );
    assert!(plan.rows[row].timing);
    apply(&x.f.local, &x.f.source, &plan, &[row])?;
    let db = native(&x.master)?;
    let timing = |sql: &str| -> Result<(i64, i64)> {
        Ok(db.query_row(
            &format!("SELECT InMsec,InFrame FROM djmdCue WHERE rb_local_deleted=0 AND {sql}"),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    };
    assert_eq!(timing("ID='deckcue'")?, (9376, 9376 * 3 / 20));
    assert_eq!(
        timing("ContentID='10' AND Kind=3")?,
        (17500, 17500 * 3 / 20)
    );
    Ok(())
}

#[test]
fn a_nudged_dynamic_grid_still_holds_new_cues() -> Result<()> {
    let x = Fixture::with_beats(Some(dynamic_beats), true, true)?;
    let (db, id) = x.local()?;
    let mut grid = db.grid_checked(id)?.context("imported grid")?;
    assert!(
        grid.anchors.len() > 2,
        "the import kept the tempo changes: {:?}",
        grid.anchors.len()
    );
    // The drifting section only: a grid that matches at the start but not later.
    let last = grid.anchors.len() - 1;
    grid.anchors[last].time += 0.010;
    db.save_grid(id, &grid)?;
    drop(db);
    let before = x.native_state()?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 3, 4.25, None, 12, "")))?;
    let (plan, row) = x.cue_row()?;
    let reason = plan.rows[row].reason.clone().unwrap_or_default();
    assert!(
        reason.contains(cues::text::GRID_DIFFERS),
        "expected the grid hold, got {reason:?}"
    );
    let mut forced = plan.clone();
    forced.rows[row].reason = None;
    assert!(apply(&x.f.local, &x.f.source, &forced, &[row]).is_err());
    assert_eq!(x.native_state()?, before);
    Ok(())
}

#[test]
fn a_cue_past_the_native_track_length_is_held_as_the_xml_route_refuses_it() -> Result<()> {
    // With a native Length of 12 s, a new cue at 12.5 s, or a loop ending past 12 s, would
    // point past the end of the track as rekordbox records it.
    let short = || -> Result<Fixture> {
        let x = Fixture::new(true, true, true)?;
        native(&x.master)?.execute("UPDATE djmdContent SET Length=12 WHERE ID='10'", [])?;
        Ok(x)
    };
    for (start, end) in [(12.5, None), (11.0, Some(12.5))] {
        let x = short()?;
        let before = x.native_state()?;
        x.edit_cues(|cues, id| {
            cues.push(new_cue(
                id,
                if end.is_some() { -1 } else { 3 },
                start,
                end,
                3,
                "",
            ))
        })?;
        let (plan, row) = x.cue_row()?;
        let reason = plan.rows[row].reason.clone().unwrap_or_default();
        assert!(
            reason.contains(cues::text::BEYOND_LENGTH),
            "{start} s / {end:?}: expected the length hold, got {reason:?}"
        );
        let mut forced = plan.clone();
        forced.rows[row].reason = None;
        assert!(apply(&x.f.local, &x.f.source, &forced, &[row]).is_err());
        assert_eq!(x.native_state()?, before);
    }
    // At the limit: a loop may end exactly at the recorded length.
    let x = short()?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, -1, 11.0, Some(12.0), 3, "")))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None, "{:#?}", plan.rows);
    Ok(())
}

#[test]
fn cue_xml_carries_every_tempo_of_a_dynamic_grid() -> Result<()> {
    let fx = Fixture::with_beats(Some(dynamic_beats), true, true)?;
    let f = &fx.f;
    fx.edit_cues(|cues, _| retime(cues, 1, 6.0))?;
    let (plan, _) = fx.cue_row()?;
    let approved = cue_xml::review(&f.local, &f.source, plan)?;
    assert!(
        approved.output.skipped.is_empty(),
        "{:?}",
        approved.output.skipped
    );
    let path = f.local.with_file_name("dynamic.xml");
    cue_xml::save(&f.local, &f.source, approved, &path)?;
    let xml = std::fs::read_to_string(&path)?;
    assert_eq!(
        xml.matches("<TEMPO ").count(),
        48,
        "one TEMPO per beat: {xml}"
    );
    for expected in ["Inizio=\"0.250\" Bpm=\"120.00\"", "Bpm=\"128.00\""] {
        assert!(xml.contains(expected), "Missing {expected} in {xml}");
    }
    let drift: std::collections::BTreeSet<&str> = xml
        .split("<TEMPO ")
        .skip(33)
        .filter_map(|t| t.split("Bpm=\"").nth(1)?.split('"').next())
        .collect();
    assert!(
        drift.len() >= 3,
        "the drifting tempos survive the export: {drift:?}"
    );
    Ok(())
}

#[test]
fn cue_xml_rejects_unknown_cue_and_mirror_flags_at_review_and_save() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    let f = &fx.f;
    fx.edit_cues(|cues, _| retime(cues, 1, 6.5))?;
    let (plan, _) = fx.cue_row()?;
    let review = || cue_xml::review(&f.local, &f.source, plan.clone());
    let path = f.local.with_file_name("unsafe.xml");
    for table in ["djmdCue", "contentCue"] {
        // A tombstone is unambiguous, and an unknown flag on a different
        // track must not block the chosen track.
        native(&fx.master)?.execute_batch(&format!(
            "INSERT INTO {table}(ID,ContentID,rb_local_deleted) VALUES
                ('extra','10',1),('unrelated','11',NULL);"
        ))?;
        let approved = review()?;
        assert_eq!(approved.output.included.len(), 1);
        for flag in ["NULL", "2", "'unknown'"] {
            native(&fx.master)?.execute(
                &format!("UPDATE {table} SET rb_local_deleted={flag} WHERE ID='extra'"),
                [],
            )?;
            let output = review()?.output;
            assert!(output.included.is_empty());
            assert!(output.skipped[0].contains("unknown deletion flag"));
        }
        native(&fx.master)?.execute(
            &format!("UPDATE {table} SET rb_local_deleted=NULL WHERE ID='extra'"),
            [],
        )?;
        assert!(cue_xml::save(&f.local, &f.source, approved, &path).is_err());
        assert!(!path.exists());
        native(&fx.master)?.execute(
            &format!("DELETE FROM {table} WHERE ID IN ('extra','unrelated')"),
            [],
        )?;
    }
    Ok(())
}

#[test]
fn cue_xml_never_exports_an_unreadable_key_as_unset() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    let f = &fx.f;
    fx.edit_cues(|cues, _| retime(cues, 1, 6.5))?;
    let (plan, _) = fx.cue_row()?;
    let review = || cue_xml::review(&f.local, &f.source, plan.clone());
    native(&fx.master)?.execute("UPDATE djmdContent SET KeyID=NULL WHERE ID='10'", [])?;
    let approved = review()?;
    assert_eq!(approved.output.included.len(), 1);
    native(&fx.master)?.execute("UPDATE djmdContent SET KeyID=X'80' WHERE ID='10'", [])?;
    let output = review()?.output;
    assert!(output.included.is_empty());
    assert!(output.skipped[0].contains("Unsupported native KeyID"));
    let path = f.local.with_file_name("bad-key.xml");
    assert!(cue_xml::save(&f.local, &f.source, approved, &path).is_err());
    assert!(!path.exists());
    native(&fx.master)?.execute_batch(
        "UPDATE djmdContent SET KeyID='1' WHERE ID='10';
         UPDATE djmdKey SET ScaleName=' ' WHERE ID='1';",
    )?;
    let output = review()?.output;
    assert!(output.included.is_empty());
    assert!(output.skipped[0].contains("Native key label is empty"));
    Ok(())
}

#[test]
fn cue_xml_rechecks_competing_entries_with_unknown_deletion_flags() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    let f = &fx.f;
    fx.edit_cues(|cues, _| retime(cues, 1, 5.0))?;
    let (plan, _) = fx.cue_row()?;
    let review = || cue_xml::review(&f.local, &f.source, plan.clone());
    let path = f.local.with_file_name("competing.xml");
    native(&fx.master)?.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT;
         INSERT INTO djmdContent(ID,FolderPath,OrgFolderPath,ServiceID,rb_local_deleted)
            SELECT '30','/contents_42/a.wav',FolderPath,2,1 FROM djmdContent WHERE ID='10';
         INSERT INTO djmdContent(ID,FolderPath,rb_local_deleted) VALUES ('31','/unrelated.wav',NULL);",
    )?;
    for column in ["OrgFolderPath", "FolderPath"] {
        if column == "FolderPath" {
            native(&fx.master)?.execute_batch(
                "UPDATE djmdContent SET FolderPath=OrgFolderPath,OrgFolderPath=NULL WHERE ID='30';",
            )?;
        }
        for flag in ["NULL", "2", "'unknown'"] {
            let approved = review()?;
            assert_eq!(approved.output.included.len(), 1);
            native(&fx.master)?.execute(
                &format!("UPDATE djmdContent SET rb_local_deleted={flag} WHERE ID='30'"),
                [],
            )?;
            let output = review()?.output;
            assert!(output.included.is_empty());
            assert!(output.skipped[0].contains("ID 30 has an unknown deletion flag"));
            assert!(cue_xml::save(&f.local, &f.source, approved, &path).is_err());
            assert!(!path.exists());
            native(&fx.master)?.execute(
                "UPDATE djmdContent SET rb_local_deleted=1 WHERE ID='30'",
                [],
            )?;
        }
    }
    Ok(())
}

#[test]
fn cue_xml_names_the_oldest_cloud_or_local_match_and_never_exports_twins() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    fx.edit_cues(|cues, _| retime(cues, 1, 5.0))?;
    let (plan, _) = fx.cue_row()?;
    native(&fx.master)?.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT;
         ALTER TABLE djmdContent ADD COLUMN created_at TEXT;
         UPDATE djmdContent SET created_at='2026-12-13 10:00:00.000 +00:00' WHERE ID='10';
         INSERT INTO djmdContent(ID,FolderPath,OrgFolderPath,ServiceID)
            SELECT '30','/contents_42/a.wav',FolderPath,2 FROM djmdContent WHERE ID='10';",
    )?;
    for (stamp, prediction) in [
        ("2026-12-13T10:15:00+01:00", "cloud/service ID 30"),
        ("2026-12-13T10:15:00+00:00", "local ID 10"),
        ("2026-12-13T11:00:00+01:00", "oldest entry is uncertain"),
        ("", "oldest entry is uncertain"),
    ] {
        native(&fx.master)?
            .execute("UPDATE djmdContent SET created_at=? WHERE ID='30'", [stamp])?;
        let report = cue_xml::review(&fx.f.local, &fx.f.source, plan.clone())?.output;
        assert!(report.included.is_empty());
        assert_eq!(report.skipped.len(), 1);
        assert!(
            report.skipped[0].contains(prediction),
            "{:?}",
            report.skipped
        );
    }
    Ok(())
}

#[test]
fn cue_xml_holds_unrepresentable_sets_instead_of_silently_dropping_marks() -> Result<()> {
    let fx = Fixture::new(true, true, true)?;
    // Slot 8 does not exist in XML; 40.001 s is past the track's recorded 40 s.
    for (slot, start) in [(8, 7.0), (2, 40.001)] {
        fx.edit_cues(|cues, id| *cues = vec![new_cue(id, slot, start, None, 4, "")])?;
        let report = cue_xml::review(&fx.f.local, &fx.f.source, fx.cue_row()?.0)?.output;
        assert!(report.included.is_empty());
        assert!(report.skipped[0].contains(if slot == 8 { "cue slot" } else { "length" }));
    }
    Ok(())
}

#[test]
fn new_and_moved_cues_get_seek_fields_from_the_time_and_leave_other_rows_alone() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    let native_before = native(&x.master)?;
    let other_before = rows(&native_before, "SELECT * FROM djmdCue WHERE ContentID='11'")?;
    let flac_before = rows(&native_before, "SELECT * FROM djmdCue WHERE ID='flaccue'")?;
    let track_before = rows(
        &native_before,
        "SELECT Title,Rating,BPM,KeyID,FolderPath FROM djmdContent ORDER BY ID",
    )?;
    let counter_before = read_counter(&native_before)?;
    drop(native_before);
    x.edit_cues(|cues, id| {
        retime(cues, 0, 1.2345678); // a quantized local time; rekordbox stores whole ms
        cues.push(new_cue(id, 2, 2.0004, None, 41, ""));
        cues.push(new_cue(id, -1, 3.0, Some(4.5), 3, "Drop ♫"));
    })?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None, "{:#?}", plan.rows);
    assert!(plan.rows[row].timing);
    assert_eq!(plan.preflight, preflight::Preflight::default());
    let receipt = apply(&x.f.local, &x.f.source, &plan, &[row])?;

    let db = native(&x.master)?;
    let cue = |sql: &str| -> Result<(String, i64, i64, i64, i64, i64)> {
        Ok(db.query_row(
            &format!("SELECT UUID,Kind,InMsec,InFrame,OutMsec,OutFrame FROM djmdCue WHERE rb_local_deleted=0 AND {sql}"),
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?)
    };
    // The moved pad keeps its identity; its frame is floor(1235 × 0.15).
    assert_eq!(
        cue("ID='deckcue'")?,
        ("deckcue-uuid".into(), 1, 1235, 185, -1, 0)
    );
    let (uuid, kind, start, frame, end, out) = cue("ContentID='10' AND Kind=3")?;
    assert!(
        valid_uuid(&uuid) && uuid.as_bytes()[14] == b'4',
        "a new cue needs a version 4 UUID"
    );
    assert_eq!((kind, start, frame, end, out), (3, 2000, 300, -1, 0));
    let (_, kind, start, frame, end, out) = cue("ContentID='10' AND Kind=0")?;
    assert_eq!((kind, start, frame, end, out), (0, 3000, 450, 4500, 675));
    /// MPEG frames and offsets, microseconds, seek info, owner, colors and comment.
    type Created = (
        i64,
        i64,
        i64,
        i64,
        Option<i64>,
        Option<String>,
        Option<String>,
        String,
        i64,
        Option<i64>,
        Option<String>,
    );
    let created: Vec<Created> = db
        .prepare(
            "SELECT InMpegFrame,InMpegAbs,OutMpegFrame,OutMpegAbs,CueMicrosec,InPointSeekInfo,OutPointSeekInfo,
                    ContentUUID,Color,ColorTableIndex,Comment
             FROM djmdCue WHERE ContentID='10' AND ID NOT IN ('deckcue','flaccue') ORDER BY Kind DESC",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?,
                r.get(8)?, r.get(9)?, r.get(10)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // As rekordbox's own deck cues: unassigned properties NULL, memory colour in Color.
    assert_eq!(
        created,
        [
            (
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                OWNER.into(),
                -1,
                Some(41),
                None
            ),
            (
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                OWNER.into(),
                2,
                None,
                Some("Drop ♫".into())
            ),
        ]
    );
    let ids: Vec<String> = db
        .prepare("SELECT ID FROM djmdCue WHERE ContentID='10' AND ID NOT IN ('deckcue','flaccue')")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert!(
        ids.iter()
            .all(|id| id.parse::<u32>().is_ok_and(|n| n >= 100)),
        "{ids:?}"
    );

    // The mirror lists all four cues, follows the template's properties and its ISO times.
    let native_cues = cues::read(&db, "10")?;
    assert_eq!(native_cues.view().summary().lines().count(), 4);
    let (mirror, count): (String, i64) = db.query_row(
        "SELECT Cues,rb_cue_count FROM contentCue WHERE ID='cache'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mirror: Vec<serde_json::Value> = serde_json::from_str(&mirror)?;
    assert_eq!((mirror.len(), count), (4, 4));
    let loop_entry = mirror.iter().find(|e| e["Kind"] == 0).unwrap();
    assert_eq!(
        (
            loop_entry["InFrame"].as_i64(),
            loop_entry["OutFrame"].as_i64()
        ),
        (Some(450), Some(675))
    );
    assert!(
        chrono::DateTime::parse_from_rfc3339(loop_entry["updated_at"].as_str().unwrap()).is_ok()
    );
    assert_eq!(
        mirror.iter().find(|e| e["ID"] == "deckcue").unwrap()["InFrame"],
        185
    );
    // A moved cue's loop length is cleared, in its row and in the mirror.
    let beat_loop: Option<i64> = db.query_row(
        "SELECT BeatLoopSize FROM djmdCue WHERE ID='deckcue'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(beat_loop, None);
    let moved_entry = mirror.iter().find(|e| e["ID"] == "deckcue").unwrap();
    assert!(moved_entry.get("BeatLoopSize").is_none(), "{moved_entry}");

    // Nothing else changed: the pad with seek data, the other track, track metadata.
    assert_eq!(
        rows(&db, "SELECT * FROM djmdCue WHERE ID='flaccue'")?,
        flac_before
    );
    assert_eq!(
        rows(&db, "SELECT * FROM djmdCue WHERE ContentID='11'")?,
        other_before
    );
    assert_eq!(
        rows(
            &db,
            "SELECT Title,Rating,BPM,KeyID,FolderPath FROM djmdContent ORDER BY ID"
        )?,
        track_before
    );
    assert_eq!(
        db.query_row(
            "SELECT CueUpdated FROM djmdContent WHERE ID='10'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    // One change number each for the moved cue, the mirror and the track; new rows keep rb_local_usn NULL.
    assert_eq!(read_counter(&db)?, counter_before + 3);
    let old = native(
        &receipt
            .backup
            .context("retained by default")?
            .join("master.db"),
    )?;
    assert_eq!(cues::read(&old, "10")?.view().summary().lines().count(), 2);
    // A second comparison finds nothing left to write.
    assert!(!preview(&x.f.local, &x.f.source)?
        .rows
        .iter()
        .any(|r| r.field == Field::Cues && r.reason.is_none()));
    Ok(())
}

#[test]
fn cue_timing_holds_for_seek_data_grids_types_and_missing_cue_lists() -> Result<()> {
    let held = |x: &Fixture, expected: &str| -> Result<()> {
        let before = x.native_state()?;
        let (plan, row) = x.cue_row()?;
        let reason = plan.rows[row].reason.clone().unwrap_or_default();
        assert!(
            reason.contains(expected),
            "expected {expected:?}, got {reason:?}"
        );
        // A forced selection of the held row is refused and changes nothing.
        let mut forced = plan.clone();
        forced.rows[row].reason = None;
        assert!(apply(&x.f.local, &x.f.source, &forced, &[row]).is_err());
        assert_eq!(x.native_state()?, before);
        Ok(())
    };
    // A pad with decoder seek info is not moved.
    let x = Fixture::new(true, true, true)?;
    x.edit_cues(|cues, _| retime(cues, 1, 9.0))?;
    held(&x, cues::text::SEEK_DATA)?;
    // A local grid that differs from rekordbox's would put new cues on other beats.
    let x = Fixture::new(true, true, true)?;
    let (db, id) = x.local()?;
    let mut grid = db.grid_checked(id)?.context("imported grid")?;
    grid.anchors[0].time += 0.010;
    db.save_grid(id, &grid)?;
    drop(db);
    x.edit_cues(|cues, id| cues.push(new_cue(id, 3, 4.25, None, 12, "")))?;
    held(&x, cues::text::GRID_DIFFERS)?;
    // File types whose cue rows were not measured.
    let x = Fixture::new(true, true, true)?;
    native(&x.master)?.execute("UPDATE djmdContent SET FileType=16 WHERE ID='10'", [])?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 3, 4.25, None, 12, "")))?;
    held(&x, cues::text::FILE_TYPE)?;
    // No contentCue row for the track yet.
    let x = Fixture::new(true, false, false)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 0, 1.25, None, 12, "")))?;
    held(&x, cues::text::NO_MIRROR)?;
    // No native beat grid.
    let x = Fixture::new(false, false, true)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 0, 1.25, None, 12, "")))?;
    held(&x, cues::text::NO_GRID)?;
    // An unreadable CueUpdated is held at review, before any recovery copy.
    let x = Fixture::new(true, true, true)?;
    native(&x.master)?.execute("UPDATE djmdContent SET CueUpdated='x' WHERE ID='10'", [])?;
    x.edit_cues(|cues, _| retime(cues, 0, 1.0))?;
    held(&x, "Unrecognized native CueUpdated value")?;
    Ok(())
}

#[test]
fn unfinished_sync_holds_the_write_before_any_recovery_copy() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    native(&x.master)?.execute_batch(
        "ALTER TABLE agentRegistry ADD COLUMN date_1 TEXT;
         INSERT INTO agentRegistry(registry_id,int_1,date_1) VALUES ('lastUpdateCount',40,NULL),('lastSyncTime',NULL,'2026-12-13 09:00:00.000 +00:00');
         UPDATE djmdCue SET usn=41 WHERE ID='other';",
    )?;
    // A synced library: only a move that keeps its row is written (see below).
    x.edit_cues(|cues, _| retime(cues, 0, 1.0))?;
    let before = x.native_state()?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(
        plan.rows[row].reason, None,
        "rows stay reviewable; the preflight holds the write"
    );
    let hold = plan.preflight.hold.as_deref().expect("sync is unfinished");
    assert!(
        hold.starts_with("1 changed rows have not reached Cloud Library Sync"),
        "{hold}"
    );
    let error = apply_with_backup(&x.f.local, &x.f.source, &plan, &[row], true, true, false)
        .err()
        .context("the write must be refused")?;
    assert!(
        format!("{error:#}").contains("Write-back is held"),
        "{error:#}"
    );
    assert_eq!(x.native_state()?, before);
    assert!(
        !backup_root(&x.f.local)?.exists(),
        "the refusal comes before the recovery copy"
    );

    // Once sync has caught up, the write needs the linked-computer confirmation.
    native(&x.master)?.execute(
        "UPDATE agentRegistry SET int_1=41 WHERE registry_id='lastUpdateCount'",
        [],
    )?;
    let before = x.native_state()?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.preflight.hold, None);
    assert!(plan.preflight.needs_confirmation());
    let error = apply(&x.f.local, &x.f.source, &plan, &[row])
        .err()
        .context("the write must be refused")?;
    assert!(
        format!("{error:#}").contains("Confirm that AlphaTheta Rekordbox is closed"),
        "{error:#}"
    );
    assert_eq!(x.native_state()?, before);
    // A new device recorded after the review does not slip through an earlier confirmation.
    let quiet = Fixture::new(true, true, true)?;
    quiet.edit_cues(|cues, id| cues.push(new_cue(id, 2, 2.0, None, 41, "")))?;
    let (reviewed, quiet_row) = quiet.cue_row()?;
    assert!(!reviewed.preflight.needs_confirmation());
    native(&quiet.master)?.execute_batch(
        "CREATE TABLE djmdDevice(ID,Name); INSERT INTO djmdDevice VALUES (1,'Studio'),(2,'Laptop');",
    )?;
    let error = apply_with_backup(
        &quiet.f.local,
        &quiet.f.source,
        &reviewed,
        &[quiet_row],
        true,
        true,
        false,
    )
    .err()
    .context("the write must be refused")?;
    assert!(
        format!("{error:#}").contains("changed since the review"),
        "{error:#}"
    );
    // With the confirmation the reviewed move is written, numbered as other edits.
    let receipt = apply_with_backup(&x.f.local, &x.f.source, &plan, &[row], true, true, false)?;
    assert_eq!(receipt.applied, 1);
    let moved: (i64, i64, Option<i64>) = native(&x.master)?.query_row(
        "SELECT InMsec, InFrame, rb_local_usn FROM djmdCue WHERE ID='deckcue'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!((moved.0, moved.1), (1000, 150));
    assert!(moved.2.is_some_and(|n| n > 1), "{moved:?}");
    // Until rekordbox has synced again, that write is a local change not yet
    // uploaded: the next write-back to the same track waits for a sync, or for
    // the separate confirmation that sync is no longer used.
    x.edit_cues(|cues, _| retime(cues, 0, 1.5))?;
    let (next, row) = x.cue_row()?;
    assert_eq!(next.rows[row].reason, None);
    assert!(next.rows[row].stale_since_sync);
    Ok(())
}

/// The ruling for libraries that sync across computers: how rekordbox numbers
/// the cue rows it creates there is unchecked, so new rows wait; a move that
/// keeps its row is written. This lifts once the two-PC check is done.
#[test]
fn a_synced_library_holds_new_cue_rows_but_writes_moves_that_keep_their_row() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    native(&x.master)?.execute_batch(
        "ALTER TABLE agentRegistry ADD COLUMN date_1 TEXT;
         INSERT INTO agentRegistry(registry_id,int_1,date_1) VALUES ('lastUpdateCount',0,NULL),('lastSyncTime',NULL,'2026-12-13 09:00:00.000 +00:00');",
    )?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 2, 2.0, None, 41, "")))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(
        plan.rows[row].reason.as_deref(),
        Some(cues::text::SYNCED_NEW_ROWS)
    );
    let before = x.native_state()?;
    let mut forced = plan.clone();
    forced.rows[row].reason = None;
    assert!(apply_with_backup(&x.f.local, &x.f.source, &forced, &[row], true, true, true).is_err());
    assert_eq!(x.native_state()?, before);
    // The same library takes a hot cue moved on its pad.
    x.edit_cues(|cues, _| {
        cues.retain(|c| c.slot != 2);
        retime(cues, 0, 1.25);
    })?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None, "{:#?}", plan.rows);
    apply_with_backup(&x.f.local, &x.f.source, &plan, &[row], true, true, false)?;
    let start: i64 =
        native(&x.master)?.query_row("SELECT InMsec FROM djmdCue WHERE ID='deckcue'", [], |r| {
            r.get(0)
        })?;
    assert_eq!(start, 1250);
    Ok(())
}

/// A library that synced once but no longer can (a lapsed subscription) would
/// otherwise hold every touched track for good.
#[test]
fn sync_no_longer_used_lifts_only_the_changed_since_sync_hold() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    // The last sync is older than the track's rows.
    native(&x.master)?.execute_batch(
        "ALTER TABLE agentRegistry ADD COLUMN date_1 TEXT;
         INSERT INTO agentRegistry(registry_id,int_1,date_1) VALUES ('lastUpdateCount',0,NULL),('lastSyncTime',NULL,'2026-12-11 09:00:00.000 +00:00');",
    )?;
    x.edit_cues(|cues, _| retime(cues, 0, 1.0))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None);
    assert!(plan.rows[row].stale_since_sync);
    let before = x.native_state()?;
    let refused = |linked: bool, retired: bool| -> Result<String> {
        let error = apply_with_backup(
            &x.f.local,
            &x.f.source,
            &plan,
            &[row],
            true,
            linked,
            retired,
        )
        .err()
        .context("the write must be refused")?;
        Ok(format!("{error:#}"))
    };
    assert!(refused(true, false)?.contains(preflight::text::CHANGED_SINCE_SYNC));
    // It does not stand in for the linked-computer confirmation.
    assert!(refused(false, true)?.contains("Confirm that AlphaTheta Rekordbox is closed"));
    assert_eq!(x.native_state()?, before);
    apply_with_backup(&x.f.local, &x.f.source, &plan, &[row], true, true, true)?;
    let start: i64 =
        native(&x.master)?.query_row("SELECT InMsec FROM djmdCue WHERE ID='deckcue'", [], |r| {
            r.get(0)
        })?;
    assert_eq!(start, 1000);
    Ok(())
}

#[test]
fn a_local_entry_with_a_cloud_twin_is_held_whatever_its_path_spelling() -> Result<()> {
    let f = Libraries::new()?;
    let master = f.source.join("master.db");
    let db = native(&master)?;
    // rekordbox records Windows paths with `/`; the twin's original uses `\` and another case.
    let original = f.audio.replace('/', "\\").to_uppercase();
    // A recorded, finished sync, so that only the twin stops the write.
    db.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT;
         ALTER TABLE agentRegistry ADD COLUMN date_1 TEXT;
         INSERT INTO agentRegistry(registry_id,int_1,date_1) VALUES ('lastUpdateCount',0,NULL),('lastSyncTime',NULL,'2026-12-13 09:00:00.000 +00:00');",
    )?;
    db.execute(
        "INSERT INTO djmdContent(ID,UUID,FolderPath,OrgFolderPath,ServiceID) VALUES
         ('20','f0214d3b-d66c-46a1-8927-04de39519c40','/contents_42/artist/album/music.wav',?1,2)",
        [&original],
    )?;
    drop(db);
    let rb = Db::open(&f.local)?;
    let mut track = rb.track_at_path(&f.audio)?.unwrap();
    track.rating = 5;
    rb.update_track(&track)?;
    drop(rb);
    let before = std::fs::read(&master)?;
    let plan = preview(&f.local, &f.source)?;
    let row = plan
        .rows
        .iter()
        .position(|r| r.field == Field::Rating)
        .unwrap();
    assert_eq!(
        plan.rows[row].reason.as_deref(),
        Some(preflight::text::TWIN)
    );
    let mut forced = plan.clone();
    forced.rows[row].reason = None;
    assert_eq!(plan.preflight.hold, None);
    // Neither confirmation lifts the twin hold.
    let error = apply_with_backup(&f.local, &f.source, &forced, &[row], true, true, true)
        .err()
        .context("a twin must be refused")?;
    assert!(format!("{error:#}").contains("cloud twin"));
    assert_eq!(std::fs::read(&master)?, before);
    Ok(())
}

#[test]
fn a_local_grid_changed_after_review_stops_the_cue_write_under_the_lock() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 2, 2.0, None, 41, "")))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None);
    let (db, id) = x.local()?;
    let mut grid = db.grid_checked(id)?.context("imported grid")?;
    grid.anchors[0].time += 0.010;
    db.save_grid(id, &grid)?;
    drop(db);
    let before = x.native_state()?;
    let error = apply(&x.f.local, &x.f.source, &plan, &[row])
        .err()
        .context("the write must stop")?;
    assert!(
        format!("{error:#}").contains("local beat grid changed since review"),
        "{error:#}"
    );
    assert_eq!(x.native_state()?, before);
    Ok(())
}

#[test]
fn a_native_grid_changed_after_review_stops_the_cue_write_under_the_lock() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 2, 2.0, None, 41, "")))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None);
    // rekordbox moves its grid by 10 ms before the write.
    let beats: Vec<_> = (0..64)
        .map(|index| Beat {
            index,
            beat: (index % 4) as u8 + 1,
            time: 0.26 + 0.5 * index as f64,
            bpm: 120.0,
        })
        .collect();
    let dat =
        x.f.source
            .join("share")
            .join(ANALYSIS.trim_start_matches('/'));
    std::fs::write(
        &dat,
        anlz::build(&x.f.audio, &beats, &Default::default(), &[], 0, 44100).dat,
    )?;
    let before = x.native_state()?;
    let error = apply(&x.f.local, &x.f.source, &plan, &[row])
        .err()
        .context("the write must stop")?;
    assert!(
        format!("{error:#}").contains(cues::text::GRID_DIFFERS),
        "{error:#}"
    );
    assert_eq!(x.native_state()?, before);
    Ok(())
}

#[test]
fn a_review_that_did_not_change_cue_timing_cannot_apply_one() -> Result<()> {
    let x = Fixture::new(true, true, true)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 2, 2.0, None, 41, "")))?;
    let (mut plan, row) = x.cue_row()?;
    assert!(plan.rows[row].timing);
    plan.rows[row].timing = false;
    let before = x.native_state()?;
    let error = apply(&x.f.local, &x.f.source, &plan, &[row])
        .err()
        .context("the write must stop")?;
    assert!(
        format!("{error:#}").contains("changed since review"),
        "{error:#}"
    );
    assert_eq!(x.native_state()?, before);
    Ok(())
}

#[test]
fn a_first_cue_in_an_empty_cue_list_gets_rekordboxs_sparse_entry() -> Result<()> {
    let x = Fixture::new(true, false, true)?;
    x.edit_cues(|cues, id| cues.push(new_cue(id, 1, 32.025, None, 41, "")))?;
    let (plan, row) = x.cue_row()?;
    assert_eq!(plan.rows[row].reason, None, "{:#?}", plan.rows);
    apply(&x.f.local, &x.f.source, &plan, &[row])?;
    let db = native(&x.master)?;
    let (mirror, count): (String, i64) = db.query_row(
        "SELECT Cues,rb_cue_count FROM contentCue WHERE ID='cache'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(count, 1);
    let keys: Vec<String> = db
        .prepare("SELECT key FROM json_each(json_extract(?1,'$[0]'))")?
        .query_map([&mirror], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // The keys, in order, of a deck cue rekordbox 7 wrote in the public v7 demo, plus its assigned colour.
    assert_eq!(
        keys,
        [
            "ID",
            "ContentID",
            "ContentUUID",
            "InMsec",
            "InFrame",
            "InMpegFrame",
            "InMpegAbs",
            "OutMsec",
            "OutFrame",
            "OutMpegFrame",
            "OutMpegAbs",
            "Kind",
            "Color",
            "ColorTableIndex",
            "UUID",
            "created_at",
            "updated_at"
        ]
    );
    assert!(cues::read(&db, "10").is_ok());
    Ok(())
}
