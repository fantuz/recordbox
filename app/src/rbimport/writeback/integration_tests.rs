//! Exercise the two desktop sync directions against a real encrypted, disposable database.
use super::*;
use crate::{db::Db, model::parse_key, rbimport};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

pub(super) struct Libraries {
    _root: tempfile::TempDir,
    pub(super) local: PathBuf,
    pub(super) source: PathBuf,
    pub(super) audio: String,
}

fn native(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    db.pragma_update(None, "key", rbimport::MASTER_DB_KEY)?;
    Ok(db)
}

impl Libraries {
    pub(super) fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        let source = dir.join("desktop");
        let profile = dir.join("profile");
        let audio = dir.join("music.wav");
        std::fs::create_dir_all(source.join("share"))?;
        std::fs::create_dir(&profile)?;
        std::fs::write(&audio, b"opaque audio content")?;
        let audio = audio.to_string_lossy().into_owned();
        let local = profile.join("library.db");
        let db = native(&source.join("master.db"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE djmdContent(
                ID TEXT PRIMARY KEY, UUID TEXT, FolderPath TEXT, Title TEXT, Rating INTEGER,
                FileType INTEGER DEFAULT 1, ColorID INTEGER DEFAULT 0, DJPlayCount INTEGER DEFAULT 0,
                BPM INTEGER, KeyID TEXT, Length INTEGER DEFAULT 12, SampleRate INTEGER DEFAULT 44100,
                AnalysisDataPath TEXT DEFAULT '', AnalysisUpdated TEXT DEFAULT '1', CueUpdated INTEGER DEFAULT 0,
                ServiceID INTEGER DEFAULT 0, CloudID TEXT, rb_local_deleted INTEGER DEFAULT 0,
                rb_local_usn INTEGER DEFAULT 1, rb_local_synced INTEGER DEFAULT 1, updated_at TEXT DEFAULT 'first');
             CREATE TABLE djmdCue(ID TEXT PRIMARY KEY, UUID TEXT, ContentID TEXT, ContentUUID TEXT,
                InMsec INTEGER, OutMsec INTEGER, Kind INTEGER, Color INTEGER, ActiveLoop INTEGER, Comment TEXT,
                rb_local_synced INTEGER, rb_local_usn INTEGER, updated_at TEXT, rb_local_deleted INTEGER);
             CREATE TABLE contentCue(ID TEXT PRIMARY KEY, UUID TEXT, ContentID TEXT, Cues TEXT,
                rb_cue_count INTEGER, rb_local_deleted INTEGER, updated_at TEXT, rb_local_synced INTEGER, rb_local_usn INTEGER);
             CREATE TABLE contentFile(ID TEXT PRIMARY KEY, ContentID TEXT, Path TEXT, Hash TEXT, Size INTEGER,
                rb_local_path TEXT, rb_local_deleted INTEGER, updated_at TEXT, rb_local_synced INTEGER, rb_local_usn INTEGER,
                rb_insync_hash, rb_insync_local_usn, rb_file_hash_dirty, rb_local_file_status, rb_in_progress,
                rb_process_type, rb_temp_path, rb_file_size_dirty, rb_data_status, rb_local_data_status, usn);
             CREATE TABLE djmdKey(ID TEXT PRIMARY KEY, ScaleName TEXT, rb_local_deleted INTEGER DEFAULT 0);
             INSERT INTO djmdKey(ID,ScaleName) VALUES ('1','Am'),('2','Gm');
             CREATE TABLE agentRegistry(registry_id TEXT PRIMARY KEY, int_1 INTEGER, updated_at TEXT);
             INSERT INTO agentRegistry VALUES ('localUpdateCount',1,'first');
             CREATE TABLE djmdMyTag(ID,Name,ParentID,Seq,Attribute,rb_local_deleted);
             CREATE TABLE djmdSongMyTag(ContentID,MyTagID,rb_local_deleted);
             CREATE TABLE djmdPlaylist(ID,Seq,Name,Attribute,ParentID,SmartList,rb_local_deleted);
             CREATE TABLE djmdSongPlaylist(PlaylistID,ContentID,TrackNo,rb_local_deleted);",
        )?;
        for table in ["djmdArtist", "djmdAlbum", "djmdGenre", "djmdLabel"] {
            db.execute(
                &format!("CREATE TABLE {table}(ID,Name,rb_local_deleted)"),
                [],
            )?;
        }
        db.execute(
            "INSERT INTO djmdContent(ID,UUID,FolderPath,Title,Rating,BPM,KeyID)
             VALUES('10','f0214d3b-d66c-46a1-8927-04de39519c39',?1,'Original',2,12000,'1')",
            [&audio],
        )?;
        drop(db);
        let rb = Db::open(&local)?;
        let imported = rbimport::load_from(&source, &profile)?;
        rbimport::merge::apply(&rb, &imported)?;
        Ok(Self {
            _root: root,
            local,
            source,
            audio,
        })
    }

    fn edit(&self) -> Result<()> {
        let rb = Db::open(&self.local)?;
        let mut track = rb.track_at_path(&self.audio)?.unwrap();
        track.rating = 4;
        track.bpm = 127.25;
        track.set_key(parse_key("Gm"));
        track.key_manual = true;
        rb.update_track(&track)?;
        Ok(())
    }

    fn state(&self, file: &Path) -> Result<(i64, i64, String, String, i64)> {
        Ok(native(file)?.query_row(
            "SELECT Rating,BPM,KeyID,Title,(SELECT int_1 FROM agentRegistry WHERE registry_id='localUpdateCount')
             FROM djmdContent WHERE ID='10'", [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))
        )?)
    }
}

#[test]
fn equivalent_key_relabel_and_cue_revision_are_noise_but_review_is_pinned() -> Result<()> {
    let f = Libraries::new()?;
    let master = f.source.join("master.db");
    native(&master)?.execute_batch(
        "ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT DEFAULT '';
         INSERT INTO djmdKey(ID,ScaleName) VALUES ('3','8A'),('4','Bm');
         UPDATE djmdContent SET KeyID='3', CueUpdated=2, OrgFolderPath=NULL;",
    )?;
    assert!(preview(&f.local, &f.source)?.rows.is_empty());
    f.edit()?;
    let plan = preview(&f.local, &f.source)?;
    let key = plan
        .rows
        .iter()
        .position(|r| r.field == Field::Key)
        .unwrap();
    assert_eq!(plan.rows[key].reason, None);
    native(&master)?.execute("UPDATE djmdContent SET KeyID='1'", [])?;
    assert!(apply(&f.local, &f.source, &plan, &[key]).is_err());
    assert_eq!(f.state(&master)?.2, "1");
    native(&master)?.execute("UPDATE djmdContent SET KeyID='4'", [])?;
    assert!(preview(&f.local, &f.source)?.rows.iter().any(|r| {
        r.field == Field::Key && r.reason.as_deref().is_some_and(|s| s.contains("Conflict"))
    }));
    Ok(())
}

pub(crate) fn review_fixture() -> Result<Plan> {
    let libraries = Libraries::new()?;
    libraries.edit()?;
    preview(&libraries.local, &libraries.source)
}

#[test]
fn preview_shows_owner_twin_and_only_allowlisted_sync_evidence() -> Result<()> {
    let f = Libraries::new()?;
    f.edit()?;
    let master = f.source.join("master.db");
    let db = native(&master)?;
    db.execute_batch(
        "
        ALTER TABLE djmdContent ADD COLUMN DeviceID;
        ALTER TABLE djmdContent ADD COLUMN MasterDBID;
        ALTER TABLE djmdContent ADD COLUMN OrgFolderPath;
        CREATE TABLE djmdDevice (ID, Name);
        INSERT INTO djmdDevice VALUES (1,'Studio'),(2,'Laptop');
        CREATE TABLE djmdProperty (DBID,DeviceID);
        INSERT INTO djmdProperty VALUES (42,1);
        UPDATE djmdContent SET DeviceID=2, MasterDBID=24 WHERE ID='10';
        INSERT INTO djmdContent(ID,UUID,FolderPath,OrgFolderPath,ServiceID)
            SELECT '20','f0214d3b-d66c-46a1-8927-04de39519c40','/album/song.wav',FolderPath,2
            FROM djmdContent WHERE ID='10';
        ALTER TABLE agentRegistry ADD COLUMN date_1 TEXT;
        INSERT INTO agentRegistry(registry_id,int_1,date_1) VALUES
            ('lastSyncTime',NULL,'2026-12-13'),('lastUpdateCount',250,NULL),
            ('agentCredentials',98392,'fixture-value-never-display');
    ",
    )?;
    drop(db);
    let before = std::fs::read(&master)?;
    let plan = preview(&f.local, &f.source)?;
    assert_eq!(std::fs::read(&master)?, before);
    assert_eq!(plan.sync.last_sync.as_deref(), Some("2026-12-13"));
    assert_eq!((plan.sync.received, plan.sync.local), (Some(250), Some(1)));
    assert_eq!(plan.sync.devices, ["Studio (1)", "Laptop (2)"]);
    assert!(!format!("{plan:?}").contains("fixture-value-never-display"));
    let row = plan.rows.iter().find(|r| r.field == Field::Rating).unwrap();
    assert!(row.owner.contains("Owned by another device"));
    assert!(row.owner.contains("Created in another database"));
    assert!(row.owner.contains("ambiguous path"));
    Ok(())
}

#[test]
fn desktop_read_and_confirmed_write_timings_stay_in_recordbox_only() -> Result<()> {
    let f = Libraries::new()?;
    let master = f.source.join("master.db");
    let before_file = std::fs::read(&master)?;
    let before_state = f.state(&master)?;
    let schema = || -> Result<Vec<(String, String)>> {
        let db = native(&master)?;
        let mut stmt =
            db.prepare("SELECT name, COALESCE(sql,'') FROM sqlite_schema ORDER BY name")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    };
    let before_schema = schema()?;
    let local = Db::open(&f.local)?;
    let count = || {
        local
            .conn
            .query_row("SELECT COUNT(*) FROM desktop_db_timings", [], |r| {
                r.get::<_, i64>(0)
            })
    };
    assert_eq!(
        count()?,
        0,
        "the unprofiled fixture import must not record timing"
    );
    let observed = rbimport::read_source(
        &f.source,
        &f.source.join("share"),
        f.local.parent().unwrap(),
        None,
        Some(&f.local),
        true,
    )?;
    assert_eq!(observed.tracks.len(), 1);
    assert_eq!(count()?, 1);
    assert_eq!(
        before_file,
        std::fs::read(&master)?,
        "profiled reads may not change native bytes"
    );
    f.edit()?;
    let plan = preview_with_timings(&f.local, &f.source, true)?;
    let rating = plan
        .rows
        .iter()
        .position(|row| row.field == Field::Rating && row.reason.is_none())
        .unwrap();
    assert_eq!(f.state(&master)?, before_state, "review remains read-only");
    assert_eq!(count()?, 2);
    assert!(apply_with_timings(&f.local, &f.source, &plan, &[], true, false, false, true).is_err());
    assert_eq!(count()?, 2, "a rejected write has no successful timing row");

    let receipt = apply_with_timings(
        &f.local,
        &f.source,
        &plan,
        &[rating],
        true,
        false,
        false,
        true,
    )?;
    assert_eq!(receipt.applied, 1);
    let after = f.state(&master)?;
    assert_eq!(
        after,
        (
            4,
            before_state.1,
            before_state.2,
            before_state.3,
            before_state.4 + 1
        )
    );
    assert_eq!(
        schema()?,
        before_schema,
        "only the reviewed native value and its existing counters may change"
    );
    let mut st = local.conn.prepare(
        "SELECT operation,item_count,elapsed_us,phases_json FROM desktop_db_timings ORDER BY id",
    )?;
    let entries = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        entries.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
        ["import_read", "write_review", "write_back"]
    );
    for (op, count, total, phases) in entries {
        assert_eq!(count, 1);
        assert!(!phases.contains(&f.audio) && !phases.contains("Original"));
        let phases: serde_json::Value = serde_json::from_str(&phases)?;
        let fields: &[&str] = if op == "write_back" {
            assert_eq!(phases["retained_backup"], true);
            &[
                "guarded_apply_us",
                "native_mutations_us",
                "native_commit_us",
                "local_acknowledge_us",
            ]
        } else {
            assert!(phases["integrity_cache_size"].is_i64());
            &[
                "copy_us",
                "first_read_us",
                "integrity_us",
                "schema_us",
                "extract_us",
            ]
        };
        for field in fields {
            assert!(
                phases[*field]
                    .as_i64()
                    .is_some_and(|v| (0..=total).contains(&v)),
                "{op} {field}"
            );
        }
    }
    Ok(())
}

#[test]
fn timing_sink_failure_does_not_turn_a_confirmed_write_into_an_error() -> Result<()> {
    let f = Libraries::new()?;
    f.edit()?;
    let plan = preview_with_timings(&f.local, &f.source, false)?;
    let rating = plan
        .rows
        .iter()
        .position(|row| row.field == Field::Rating && row.reason.is_none())
        .unwrap();
    let local = Db::open(&f.local)?;
    local.conn.execute_batch(
        "CREATE TRIGGER block_timing_row BEFORE INSERT ON desktop_db_timings
         BEGIN SELECT RAISE(ABORT,'diagnostics unavailable'); END;",
    )?;
    let receipt = apply_with_timings(
        &f.local,
        &f.source,
        &plan,
        &[rating],
        false,
        false,
        false,
        true,
    )?;
    assert_eq!(receipt.applied, 1);
    assert_eq!(f.state(&f.source.join("master.db"))?.0, 4);
    assert_eq!(
        local
            .conn
            .query_row("SELECT COUNT(*) FROM desktop_db_timings", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn native_catalog_only_opt_out_applies_reviewed_delta_without_a_recovery_copy() -> Result<()> {
    let f = Libraries::new()?;
    f.edit()?;
    let plan = preview(&f.local, &f.source)?;
    let row = plan
        .rows
        .iter()
        .position(|r| r.reason.is_none() && r.field == Field::Rating)
        .unwrap();
    let receipt = apply_with_backup(&f.local, &f.source, &plan, &[row], false, false, false)?;
    assert_eq!(receipt.applied, 1);
    assert!(receipt.backup.is_none() && !backup_root(&f.local)?.exists());
    assert_eq!(f.state(&f.source.join("master.db"))?.0, 4);
    assert_eq!(std::fs::read(&f.audio)?, b"opaque audio content");
    let next = preview(&f.local, &f.source)?;
    assert!(!next
        .rows
        .iter()
        .any(|r| r.field == Field::Rating && r.reason.is_none()));
    Ok(())
}

#[test]
fn local_write_contention_is_reported_before_native_backup_and_preserves_other_edits() -> Result<()>
{
    let f = Libraries::new()?;
    f.edit()?;
    let plan = preview(&f.local, &f.source)?;
    let row = plan
        .rows
        .iter()
        .position(|r| r.reason.is_none() && r.field == Field::Rating)
        .unwrap();
    let master = f.source.join("master.db");
    let before = f.state(&master)?;

    let mut writer = Connection::open(&f.local)?;
    let locked = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    locked.execute("UPDATE tracks SET title='Concurrent local edit'", [])?;
    let error = apply_with_backup(&f.local, &f.source, &plan, &[row], true, false, false)
        .err()
        .expect("a held writer must block admission");
    assert!(error
        .to_string()
        .contains("library is busy. No selected edits were applied"));
    assert_eq!(f.state(&master)?, before);
    assert!(!backup_root(&f.local)?.exists());
    assert!(!storage::pending(&f.source));
    locked.commit()?;

    let refreshed = preview(&f.local, &f.source)?;
    let row = refreshed
        .rows
        .iter()
        .position(|r| r.reason.is_none() && r.field == Field::Rating)
        .unwrap();
    let receipt = apply_with_backup(&f.local, &f.source, &refreshed, &[row], true, false, false)?;
    assert_eq!(receipt.applied, 1);
    assert_eq!(f.state(&master)?.0, 4);
    assert_eq!(f.state(&receipt.backup.unwrap().join("master.db"))?, before);
    let title: String = writer.query_row("SELECT title FROM tracks", [], |r| r.get(0))?;
    assert_eq!(title, "Concurrent local edit");
    Ok(())
}

#[test]
fn import_preview_and_write_selected_native_fields_once() -> Result<()> {
    let f = Libraries::new()?;
    let master = f.source.join("master.db");
    let before = f.state(&master)?;
    f.edit()?;
    let plan = preview(&f.local, &f.source)?;
    assert_eq!(
        f.state(&master)?,
        before,
        "a preview must leave the desktop data untouched"
    );
    let selected: Vec<_> = plan
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| row.reason.is_none().then_some(i))
        .collect();
    assert_eq!(
        selected.len(),
        3,
        "rating, BPM and key should have independently reviewable changes"
    );
    let receipt = apply(&f.local, &f.source, &plan, &selected)?;
    assert_eq!(receipt.applied, 3);
    assert_eq!(
        f.state(
            &receipt
                .backup
                .as_ref()
                .expect("retained by default")
                .join("master.db")
        )?,
        before
    );
    let (rating, bpm, key, title, usn) = f.state(&master)?;
    assert_eq!(
        (rating, bpm, key.as_str(), title.as_str()),
        (4, 12725, "2", "Original")
    );
    assert!(usn > before.4);
    assert!(!preview(&f.local, &f.source)?
        .rows
        .iter()
        .any(|row| row.reason.is_none()));
    assert_eq!(std::fs::read(&f.audio)?, b"opaque audio content");
    Ok(())
}

#[test]
fn a_desktop_change_after_review_aborts_the_selected_batch() -> Result<()> {
    let f = Libraries::new()?;
    let master = f.source.join("master.db");
    f.edit()?;
    let plan = preview(&f.local, &f.source)?;
    let selected: Vec<_> = plan
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| row.reason.is_none().then_some(i))
        .collect();
    assert_eq!(selected.len(), 3);
    native(&master)?.execute(
        "UPDATE djmdContent SET Rating=?1 WHERE ID=?2",
        params![5, "10"],
    )?;
    let now = f.state(&master)?;
    assert!(apply(&f.local, &f.source, &plan, &selected).is_err());
    assert_eq!(f.state(&master)?, now);
    Ok(())
}

#[test]
fn registered_grid_nudge_rechecks_ownership_and_backs_up_both_tables() -> Result<()> {
    use crate::{export::anlz, model::Beat};
    use md5::{Digest, Md5};

    let f = Libraries::new()?;
    let analysis = "/PIONEER/USBANLZ/P001/ANLZ0000.DAT";
    let share = f.source.join("share");
    let dat = share.join(analysis.trim_start_matches('/'));
    std::fs::create_dir_all(dat.parent().unwrap())?;
    let master = f.source.join("master.db");
    let db = native(&master)?;
    db.execute(
        "UPDATE djmdContent SET AnalysisDataPath=? WHERE ID='10'",
        [analysis],
    )?;
    let beats: Vec<_> = (0..4)
        .map(|index| Beat {
            index,
            beat: index as u8 + 1,
            time: 31.946 + 0.5 * index as f64,
            bpm: if index < 2 { 120.00 } else { 120.01 },
        })
        .collect();
    let mut files = anlz::build(&f.audio, &beats, &Default::default(), &[], 0, 44100);
    let rev = files.ext.windows(4).position(|tag| tag == b"PQT2").unwrap() + 16;
    files.ext[rev..rev + 4].copy_from_slice(&0x0200_0002u32.to_be_bytes());
    let siblings = [
        ("DAT", files.dat),
        ("EXT", files.ext),
        ("2EX", files.ex2),
        ("3EX", embedding::test_embedding(b"0")),
    ];
    for (ext, bytes) in &siblings {
        std::fs::write(dat.with_extension(ext), bytes)?;
        db.execute(
            "INSERT INTO contentFile(ID,ContentID,Path,Hash,Size,rb_local_deleted,rb_local_synced)
            VALUES(?1,'10',?2,?3,?4,0,0)",
            params![
                ext,
                format!("/PIONEER/USBANLZ/P001/ANLZ0000.{ext}"),
                crate::digest_hex::hex_lower(&Md5::digest(bytes)),
                i64::try_from(bytes.len())?
            ],
        )?;
    }
    drop(db);
    let rb = Db::open(&f.local)?;
    rbimport::merge::apply(
        &rb,
        &rbimport::load_from(&f.source, f.local.parent().unwrap())?,
    )?;
    let id = rb.track_at_path(&f.audio)?.unwrap().id;
    let mut grid = rb.grid_checked(id)?.context("expected an imported grid")?;
    assert_eq!(grid.anchors.len(), 2);
    for anchor in &mut grid.anchors {
        anchor.time += 0.001;
    }
    rb.save_grid(id, &grid)?;
    // A valid persisted JSON representation can differ from its reserialization.
    rb.conn.execute(
        "UPDATE native_edit_baseline SET value=' '||value WHERE track_id=? AND field='Beat grid'",
        [id],
    )?;
    drop(rb);
    let plan = preview(&f.local, &f.source)?;
    let i = plan
        .rows
        .iter()
        .position(|r| r.field == Field::Grid)
        .unwrap();
    assert_eq!(plan.rows[i].reason, None);

    // The 2EX registration is part of the reviewed set even when only DAT and EXT
    // would be written. A later native file operation also invalidates the old plan.
    native(&master)?.execute("UPDATE contentFile SET rb_in_progress=1 WHERE ID='2EX'", [])?;
    let held = preview(&f.local, &f.source)?;
    let held_grid = held.rows.iter().find(|r| r.field == Field::Grid).unwrap();
    let reason = held_grid.reason.as_deref().expect("the grid must be held");
    assert!(
        reason.contains("ANLZ0000.2EX") && reason.contains("rb_in_progress=1"),
        "{reason}"
    );
    let error = apply(&f.local, &f.source, &plan, &[i])
        .err()
        .expect("stale review must be refused");
    assert!(
        format!("{error:#}").contains("rb_in_progress=1"),
        "{error:#}"
    );
    assert!(crate::app::grids_match(
        &Db::open(&f.local)?.grid_checked(id)?.unwrap(),
        &grid
    ));
    for (ext, original) in &siblings {
        assert_eq!(&std::fs::read(dat.with_extension(ext))?, original);
    }
    native(&master)?.execute("UPDATE contentFile SET rb_in_progress=0 WHERE ID='2EX'", [])?;
    assert!(preview(&f.local, &f.source)?
        .rows
        .iter()
        .any(|r| r.field == Field::Grid && r.reason.is_none()));

    // Another owner claiming the unassigned embedding between review and apply
    // invalidates the selected changes, even when its bytes still match.
    native(&master)?.execute(
        "INSERT INTO contentFile(ID,ContentID,Path,rb_local_deleted)
        SELECT 'second','20',Path,0 FROM contentFile WHERE ID='3EX'",
        [],
    )?;
    assert!(apply(&f.local, &f.source, &plan, &[i]).is_err());
    for (ext, original) in &siblings {
        assert_eq!(&std::fs::read(dat.with_extension(ext))?, original);
    }
    native(&master)?.execute("DELETE FROM contentFile WHERE ID='second'", [])?;
    let receipt = apply(&f.local, &f.source, &plan, &[i])?;
    assert_eq!(receipt.applied, 1);
    let backups = [
        std::fs::read(
            receipt
                .backup
                .as_ref()
                .expect("retained by default")
                .join("0.original"),
        )?,
        std::fs::read(
            receipt
                .backup
                .as_ref()
                .expect("retained by default")
                .join("1.original"),
        )?,
    ];
    let current = native(&master)?;
    let old = native(
        &receipt
            .backup
            .as_ref()
            .expect("retained by default")
            .join("master.db"),
    )?;
    for (ext, original) in &siblings {
        let actual = std::fs::read(dat.with_extension(ext))?;
        let registered = |c: &Connection| {
            c.query_row(
                "SELECT Hash,Size FROM contentFile WHERE ID=?",
                [ext],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
        };
        assert_eq!(
            registered(&current)?,
            (
                crate::digest_hex::hex_lower(&Md5::digest(&actual)),
                actual.len() as i64
            )
        );
        assert_eq!(
            registered(&old)?,
            (
                crate::digest_hex::hex_lower(&Md5::digest(original)),
                original.len() as i64
            )
        );
        if matches!(*ext, "DAT" | "EXT") {
            assert_ne!(&actual, original);
            assert!(backups.contains(original));
        } else {
            assert_eq!(&actual, original);
        }
    }
    assert!(crate::app::grids_match(
        &grid::inspect(&share, analysis)?.grid,
        &grid
    ));
    assert!(preview(&f.local, &f.source)?.rows.is_empty());

    // Simulate the native change being saved before Recordbox acknowledges it.
    // The floating-point sum 31.946 + 0.001 differs from native 31947/1000.
    let base = &plan.rows[i].baseline;
    Db::open(&f.local)?.conn.execute(
        "UPDATE native_edit_baseline SET value=?1, proof=?2 WHERE track_id=?3 AND field='Beat grid'",
        params![base.stored_value, base.proof, id],
    )?;
    let repeated = preview(&f.local, &f.source)?;
    assert_eq!(repeated.rows.len(), 1);
    assert_eq!(repeated.rows[0].reason.as_deref(), Some("Already applied"));
    Ok(())
}

/// Optional round trip using pyrekordbox's public v6 catalog and matching analysis bytes.
/// All path changes, media placeholders and writes are confined to a new temporary directory.
#[test]
#[ignore = "set RECORDBOX_TEST_PYREKORDBOX to a checkout containing its public rekordbox 6 fixture"]
fn published_v6_catalog_keeps_native_anlz_registrations_in_sync() -> Result<()> {
    use md5::{Digest, Md5};
    let checkout = PathBuf::from(
        std::env::var_os("RECORDBOX_TEST_PYREKORDBOX").context("fixture checkout missing")?,
    );
    let original = checkout.join(".testdata/rekordbox 6");
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("desktop");
    let profile = root.join("profile");
    std::fs::create_dir(&source)?;
    std::fs::create_dir(&profile)?;
    let active = source.join("master.db");
    std::fs::copy(original.join("master_locked.db"), &active)?;
    let db = native(&active)?;
    // The public backup has different folder IDs from its example database.
    // Match each sidecar by its original, registered digest.
    let mut by_md5 = HashMap::new();
    for entry in walkdir::WalkDir::new(original.join("backup/share")) {
        let entry = entry?;
        if entry.file_type().is_file() {
            let bytes = std::fs::read(entry.path())?;
            by_md5.insert(
                crate::digest_hex::hex_lower(&Md5::digest(&bytes)),
                entry.into_path(),
            );
        }
    }
    let records: Vec<(String,String,String,String)> = db.prepare(
        "SELECT ID,ContentID,Path,Hash FROM contentFile WHERE rb_local_deleted=0 ORDER BY ContentID,Path"
    )?.query_map([],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?
      .collect::<rusqlite::Result<_>>()?;
    let owner = records
        .iter()
        .map(|r| r.1.as_str())
        .find(|id| {
            let group = records.iter().filter(|r| r.1 == *id).collect::<Vec<_>>();
            group.len() == 3
                && group.iter().all(|r| by_md5.contains_key(&r.3))
                && group.iter().any(|r| {
                    r.2.ends_with(".DAT")
                        && rbimport::read_pqtz_grid(&by_md5[&r.3]).is_some_and(|g| !g.is_empty())
                })
        })
        .context("fixture lacks a complete registered analysis set")?
        .to_owned();
    for (id, _, path, hash) in records.iter().filter(|r| r.1 == owner) {
        let target = source.join("share").join(path.trim_start_matches('/'));
        std::fs::create_dir_all(target.parent().unwrap())?;
        std::fs::copy(&by_md5[hash], &target)?;
        db.execute(
            "UPDATE contentFile SET rb_local_path=?1 WHERE ID=?2",
            params![target.to_string_lossy().as_ref(), id],
        )?;
    }
    let media = root.join("fixture.mp3");
    // The registered files being verified are analysis sidecars. The import
    // needs a local media path, with no audio decoding in this round trip.
    std::fs::write(&media, b"opaque audio content")?;
    let path = media.to_str().unwrap();
    db.execute(
        "UPDATE djmdContent SET FolderPath=?1 WHERE ID=?2",
        params![path, owner],
    )?;
    let dat: String = db.query_row(
        "SELECT AnalysisDataPath FROM djmdContent WHERE ID=?",
        [&owner],
        |r| r.get(0),
    )?;
    drop(db);

    let dest = profile.join("library.db");
    let rb = Db::open(&dest)?;
    rbimport::merge::apply(&rb, &rbimport::load_from(&source, &profile)?)?;
    let mut t = rb
        .track_at_path(path)?
        .context("fixture track was not imported")?;
    t.rating = 4;
    rb.update_track(&t)?;
    let mut desired = rb.grid_checked(t.id)?.context("missing source grid")?;
    for a in &mut desired.anchors {
        a.time += 0.010;
        a.beat = (a.beat % 4) + 1;
    }
    rb.save_grid(t.id, &desired)?;
    let reviewed = preview(&dest, &source)?;
    let chosen: Vec<_> = reviewed
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            (r.reason.is_none() && matches!(r.field, Field::Grid | Field::Rating)).then_some(i)
        })
        .collect();
    assert_eq!(chosen.len(), 2, "{:#?}", reviewed.rows);
    // The public catalog records sync or more than one device, so the preflight
    // asks for the linked-computer confirmation before it writes (#212).
    assert!(
        reviewed.preflight.needs_confirmation(),
        "{:?}",
        reviewed.preflight
    );
    let refused = apply(&dest, &source, &reviewed, &chosen)
        .err()
        .context("an unconfirmed write must stop")?;
    assert!(
        format!("{refused:#}").contains("Confirm that AlphaTheta Rekordbox is closed"),
        "{refused:#}"
    );
    assert_eq!(
        native(&active)?.query_row("SELECT Rating FROM djmdContent WHERE ID=?", [&owner], |r| r
            .get::<_, i64>(0))?,
        0
    );
    let receipt = apply_with_backup(&dest, &source, &reviewed, &chosen, true, true, false)?;
    assert_eq!(receipt.applied, 2);
    assert!(crate::app::grids_match(
        &grid::inspect(&source.join("share"), &dat)?.grid,
        &desired
    ));
    let db = native(&active)?;
    let old = native(
        &receipt
            .backup
            .as_ref()
            .expect("retained by default")
            .join("master.db"),
    )?;
    assert_eq!(
        db.query_row("SELECT Rating FROM djmdContent WHERE ID=?", [&owner], |r| r
            .get::<_, i64>(0))?,
        4
    );
    assert_eq!(
        old.query_row("SELECT Rating FROM djmdContent WHERE ID=?", [&owner], |r| r
            .get::<_, i64>(0))?,
        0
    );
    let mut changed = 0;
    for (id, _, path, old_hash) in records.iter().filter(|r| r.1 == owner) {
        let (hash, size): (String, i64) =
            db.query_row("SELECT Hash,Size FROM contentFile WHERE ID=?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let bytes = std::fs::read(source.join("share").join(path.trim_start_matches('/')))?;
        assert_eq!(hash, crate::digest_hex::hex_lower(&Md5::digest(&bytes)));
        assert_eq!(size, i64::try_from(bytes.len())?);
        changed += usize::from(hash != *old_hash);
    }
    assert_eq!(
        changed, 2,
        "Both DAT and EXT registrations should reflect the rotated beat numbering"
    );
    Ok(())
}

fn accept_reviewed_audio_stars(f: &Libraries, rb: &Db, native_baseline: bool) -> Result<i64> {
    use crate::file_ratings as ratings;
    let audio = Path::new(&f.audio);
    ratings::tests::waveform(audio)?;
    ratings::tests::write_popm(audio, 204)?;
    let track = rb.track_at_path(&f.audio)?.unwrap();
    assert_eq!(
        ratings::has_native_rating_baseline(&rb.conn, track.id, &track.path)?,
        native_baseline
    );
    let proposed = ratings::scan(ratings::Target {
        id: track.id,
        path: track.path,
        title: track.title,
        before: track.rating,
        native_baseline,
    })
    .map_err(|(_, e)| anyhow::anyhow!("{e}"))?;
    ratings::apply(&rb.conn, &ratings::validate(vec![proposed])?)?;
    Ok(track.id)
}

#[test]
fn reviewed_file_ratings_survive_native_metadata_changes_and_hold_native_rating_conflicts(
) -> Result<()> {
    let f = Libraries::new()?;
    let rb = Db::open(&f.local)?;
    let master = f.source.join("master.db");
    let id = accept_reviewed_audio_stars(&f, &rb, true)?;

    native(&master)?.execute(
        "UPDATE djmdContent SET Title='New title',updated_at='title edit' WHERE ID='10'",
        [],
    )?;
    rbimport::merge::apply(
        &rb,
        &rbimport::load_from(&f.source, f.local.parent().unwrap())?,
    )?;
    let track = rb.track(id).unwrap();
    assert_eq!((track.title.as_str(), track.rating), ("New title", 4));
    let plan = preview(&f.local, &f.source)?;
    let ready = plan.rows.iter().find(|r| r.field == Field::Rating).unwrap();
    assert_eq!(
        (
            ready.current.as_str(),
            ready.proposed.as_str(),
            &ready.reason
        ),
        ("2/5", "4/5", &None)
    );

    native(&master)?.execute(
        "UPDATE djmdContent SET Rating=5,updated_at='independent stars' WHERE ID='10'",
        [],
    )?;
    rbimport::merge::apply(
        &rb,
        &rbimport::load_from(&f.source, f.local.parent().unwrap())?,
    )?;
    assert_eq!(rb.track(id).unwrap().rating, 4);
    let plan = preview(&f.local, &f.source)?;
    let (index, held) = plan
        .rows
        .iter()
        .enumerate()
        .find(|(_, r)| r.field == Field::Rating)
        .unwrap();
    assert_eq!(
        (held.current.as_str(), held.proposed.as_str()),
        ("5/5", "4/5")
    );
    assert!(held
        .reason
        .as_deref()
        .unwrap()
        .contains("native field changed since import"));
    assert!(apply(&f.local, &f.source, &plan, &[index]).is_err());
    assert_eq!(f.state(&master)?.0, 5);
    Ok(())
}

#[test]
fn reviewed_file_ratings_without_a_baseline_stay_local() -> Result<()> {
    let f = Libraries::new()?;
    let rb = Db::open(&f.local)?;
    rb.conn
        .execute("DELETE FROM native_edit_baseline WHERE field='Rating'", [])?;
    let id = accept_reviewed_audio_stars(&f, &rb, false)?;

    let master = f.source.join("master.db");
    native(&master)?.execute(
        "UPDATE djmdContent SET Title='New title',updated_at='another revision' WHERE ID='10'",
        [],
    )?;
    rbimport::merge::apply(
        &rb,
        &rbimport::load_from(&f.source, f.local.parent().unwrap())?,
    )?;
    assert_eq!(rb.track(id).unwrap().rating, 4);
    assert!(!crate::file_ratings::has_native_rating_baseline(
        &rb.conn, id, &f.audio
    )?);
    assert!(!preview(&f.local, &f.source)?
        .rows
        .iter()
        .any(|r| r.field == Field::Rating));
    assert_eq!(f.state(&master)?.0, 2);
    Ok(())
}
