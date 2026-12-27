use super::*;

fn sample() -> Result<(tempfile::TempDir, PathBuf, Db)> {
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?.join("library.db");
    fs::create_dir(root.path().join("Music"))?;
    fs::write(root.path().join("Music").join("Song.wav"), [4u8; 1234])?;
    let db = Db::open(&path)?;
    // Write the old spellings directly. Current imports refuse to create this pair.
    db.conn.execute_batch(
        r"
        INSERT INTO tracks(id,path,title,play_count,date_added,comment)
            VALUES (1,'C:\Music\Song.wav','Song',2,'2025-01-01','Notes');
        INSERT INTO tracks(id,path,title,play_count,date_added,analyzed,grid_locked,rating)
            VALUES (2,'/c:/Music/Song.wav','Song',3,'2025-02-01',1,1,4);
        INSERT INTO cues(track_id,kind,slot,start) VALUES(1,1,2,1.25),(2,0,-1,2.5);
        INSERT INTO histories VALUES(1,'Show','2025-04-11');
        INSERT INTO history_entries(history_id,track_id,played_at) VALUES(1,1,114),(1,2,280);
        INSERT INTO playlists VALUES(1,0,'Playlist',1,0,NULL);
        INSERT INTO playlist_tracks VALUES(1,2,0),(1,1,1);
        INSERT INTO track_tags VALUES(1,1),(2,1),(2,2);
        INSERT INTO tag_list(track_id,seq) VALUES(1,7);
        INSERT INTO waves VALUES(2,X'1234',X'56');",
    )?;
    db.save_grid(2, &crate::model::BeatGrid::constant(0.123456, 121.0, 1))?;
    Ok((root, path, db))
}

// Substitute an isolated temporary drive for C: on all test platforms.
fn evidence(db_path: &Path) -> impl Fn(&str) -> PathFinding + '_ {
    move |path| {
        let key = windows_spelling_key(path).unwrap();
        let file = db_path.parent().unwrap().join(
            key.strip_prefix("C:/")
                .unwrap()
                .split('/')
                .collect::<PathBuf>(),
        );
        let file = file.canonicalize().unwrap();
        let metadata = fs::symlink_metadata(&file).unwrap();
        PathFinding {
            os: "Windows",
            volume: "C:".into(),
            status: PathStatus::Present,
            local_identity: Some(file),
            bytes: Some(metadata.len()),
            modified: metadata.modified().ok(),
        }
    }
}

fn review(db: Db, path: &Path) -> Result<Review> {
    db.conn.execute_batch("PRAGMA query_only=ON")?;
    scan_with(db, path.to_owned(), &AtomicBool::new(false), evidence(path))
}

#[test]
fn prepared_keeper_retains_grid_cues_tags_and_ordered_occurrences_after_reopen_and_restore(
) -> Result<()> {
    let (root, path, db) = sample()?;
    let r = review(db, &path)?;
    assert_eq!(r.groups.len(), 1, "{:?}", r.blocked);
    assert_eq!(r.groups[0].keeper, 2);
    let (archive, changes) = r.apply_with([0].into(), true, "MERGE 2", evidence(&path))?;
    assert_eq!(
        fs::read(root.path().join("Music").join("Song.wav"))?,
        vec![4u8; 1234]
    );
    let mut list = vec![7, 1, 9];
    let mut set = list.iter().copied().collect();
    crate::collection_cleanup::ui::retarget_tags(
        &mut list,
        &mut set,
        &changes[0].removed,
        changes[0].track.id,
    );
    assert_eq!(list, vec![7, 2, 9]);
    assert_eq!(set, HashSet::from([7, 2, 9]));
    assert_eq!(changes[0].removed, vec![1]);
    assert_eq!(changes[0].tags, HashSet::from([1, 2]));
    assert_eq!(changes[0].counts, (1, 1));
    assert_eq!(changes[0].hot[0].0, 1.25);
    let db = Db::open(&path)?;
    assert_eq!(db.tag_list()?, vec![2]);
    let rows = db.all_tracks()?;
    assert_eq!(rows.len(), 1);
    let k = &rows[0];
    assert_eq!(k.path, r"C:\Music\Song.wav");
    assert!(k.grid_locked && k.analyzed == 1 && k.rating == 4 && k.play_count == 5);
    assert_eq!(k.date_added, "2025-01-01");
    assert_eq!(k.comment, "Notes");
    assert_eq!(db.grid_checked(2)?.unwrap().anchors[0].time, 0.123456);
    assert!(db.conn.query_row("SELECT EXISTS(SELECT 1 FROM waves WHERE track_id=2 AND legacy_data=X'1234')
        AND EXISTS(SELECT 1 FROM wave_previews WHERE track_id=2 AND preview=X'56')
        AND EXISTS(SELECT 1 FROM retired_track_ids WHERE id=1)
        AND (SELECT group_concat(played_at) FROM (SELECT played_at FROM history_entries WHERE track_id=2 ORDER BY id))='114,280'
        AND (SELECT group_concat(seq) FROM (SELECT seq FROM playlist_tracks WHERE track_id=2 ORDER BY seq))='0,1'",
         [], |row| row.get::<_,bool>(0))?);
    assert!(!db.conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert!(review(db, &path)?.groups.is_empty());
    let restored = crate::backup::stage_restore(
        &archive,
        &root.path().join("staging"),
        &root.path().join("artwork"),
        true,
        &|_, _, _| {},
        &AtomicBool::new(false),
    )?;
    let original = Db {
        conn: Connection::open_with_flags(restored.db, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
    };
    assert_eq!(original.all_tracks()?.len(), 2);
    assert_eq!(original.tag_list()?, vec![1]);
    assert_eq!(original.cues(1)?.len(), 1);
    assert_eq!(original.cues(2)?.len(), 1);
    assert!(original.track(2).unwrap().grid_locked);
    assert_eq!(original.track(2).unwrap().path, "/c:/Music/Song.wav");
    Ok(())
}

#[test]
fn retained_waveform_prevents_a_second_analysis_from_being_merged() -> Result<()> {
    let (_root, path, db) = sample()?;
    db.save_wave(1, &crate::model::Waveform::default(), &[9])?;
    db.conn
        .execute("DELETE FROM wave_previews WHERE track_id=1", [])?;
    let r = review(db, &path)?;
    assert!(r.groups.is_empty());
    assert_eq!(r.blocked.len(), 1);
    assert!(r.db.has_wave(1)? && r.db.has_wave(2)?);
    Ok(())
}

#[test]
fn refuses_conflicts_external_bindings_and_distinct_files() -> Result<()> {
    for conflict in [
        "UPDATE tracks SET rating=3 WHERE id=1",
        "UPDATE tracks SET grid_locked=1 WHERE id=1",
        "INSERT INTO cues(track_id,kind,slot,start) VALUES(2,1,2,4.5)",
        "INSERT INTO settings VALUES('stem_of_42','1:vocals')",
        "INSERT INTO rb_anlz VALUES('C:/Music/Song.wav','ANLZ0000')",
        "INSERT INTO native_edit_baseline VALUES(1,'rating','source','ID','UUID','path','val','proof')",
    ] {
        let (_root,path,db)=sample()?;
        db.conn.execute_batch(conflict)?;
        let r=review(db,&path)?;
        assert!(r.groups.is_empty(),"{conflict}");
        assert_eq!(r.blocked.len(),1);
        assert_eq!(r.db.all_tracks()?.len(),2);
    }
    let (root, path, db) = sample()?;
    let other = root.path().join("Music").join("Other.wav");
    fs::copy(root.path().join("Music").join("Song.wav"), &other)?;
    let r = scan_with(db, path.clone(), &AtomicBool::new(false), |p| {
        let mut f = evidence(&path)(p);
        if p.starts_with("c:") {
            f.local_identity = Some(other.clone());
        }
        f
    })?;
    assert!(r.groups.is_empty());
    assert_ne!(key("C:/Music/Straße.wav"), key("C:/Music/STRASSE.wav"));
    assert_ne!(key("C:/Music/Song.wav"), key("C:/Music/song.wav"));
    assert_eq!(
        key("/Users/x/Music/Café.wav"),
        key("/Users/x/Music/Cafe\u{301}.wav")
    );
    assert_eq!(
        key("//NAS/share/Music/x.wav"),
        key(r"\\NAS\share\Music\x.wav")
    );
    Ok(())
}

#[test]
fn stale_rows_files_failed_backup_and_partial_sql_failure_leave_every_link_intact() -> Result<()> {
    for failure in [
        "confirm",
        "version",
        "file",
        "backup",
        "sql",
        "extension",
        "new_db",
        "new_audio",
    ] {
        let (root, path, db) = sample()?;
        if failure == "sql" {
            db.conn.execute_batch(
            "CREATE TRIGGER fail BEFORE UPDATE ON tracks WHEN NEW.id=2 BEGIN SELECT RAISE(ABORT,'test failure'); END;")?;
        }
        if failure == "extension" {
            db.conn.execute_batch(
            "CREATE TABLE extensions(id INTEGER REFERENCES tracks(id) ON DELETE CASCADE); INSERT INTO extensions VALUES(1);")?;
        }
        if failure == "backup" {
            fs::write(root.path().join("cleanup-backups"), b"reserved")?;
        }
        let mut r = review(db, &path)?;
        if failure == "new_db" {
            // Don't rename a live SQLite file. Point verification at a second
            // library with identical contents and the same schema instead.
            r.path = root.path().join("replacement.db");
            Connection::open(&path)?.execute("VACUUM INTO ?1", [r.path.to_str().unwrap()])?;
        }
        if failure == "new_audio" {
            let audio = root.path().join("Music").join("Song.wav");
            let old = audio.with_extension("old");
            let modified = fs::metadata(&audio)?.modified()?;
            fs::rename(&audio, &old)?;
            fs::copy(old, &audio)?;
            fs::File::options()
                .write(true)
                .open(&audio)?
                .set_modified(modified)?;
        }
        if failure == "version" {
            Connection::open(&path)?.execute("UPDATE tracks SET comment='new' WHERE id=1", [])?;
        }
        let seen = std::cell::Cell::new(0);
        let result = r.apply_with(
            [0].into(),
            true,
            if failure == "confirm" {
                "MERGE 1"
            } else {
                "MERGE 2"
            },
            |p| {
                let mut f = evidence(&path)(p);
                seen.set(seen.get() + 1);
                if failure == "file" && seen.get() > 2 {
                    f.bytes = Some(1235);
                }
                f
            },
        );
        assert!(result.is_err(), "{failure}");
        if failure == "file" {
            assert_eq!(seen.get(), 4);
        }
        if failure == "new_db" {
            assert!(result
                .as_ref()
                .err()
                .unwrap()
                .to_string()
                .contains("library file changed"));
        }
        if failure == "new_audio" {
            assert!(result
                .as_ref()
                .err()
                .unwrap()
                .to_string()
                .contains("Source changed"));
        }
        if failure == "sql" {
            assert!(result.err().unwrap().to_string().contains("test failure"));
        }
        let db = Db::open(&path)?;
        assert_eq!(db.all_tracks()?.len(), 2);
        assert_eq!(db.cues(1)?.len(), 1);
        assert_eq!(
            db.track(1).unwrap().comment,
            if failure == "version" { "new" } else { "Notes" }
        );
        assert!(db.conn.query_row("SELECT EXISTS(SELECT 1 FROM history_entries WHERE track_id=1)
            AND EXISTS(SELECT 1 FROM playlist_tracks WHERE track_id=1) AND EXISTS(SELECT 1 FROM track_tags WHERE track_id=1)",
            [],|r|r.get::<_,bool>(0))?);
    }
    Ok(())
}

#[test]
fn undo_cannot_restore_a_retired_path_or_overwrite_new_keeper_cues() {
    use crate::app::Edit;
    let mut edits = vec![
        Edit::Track {
            before: Track {
                id: 1,
                ..Default::default()
            },
        },
        Edit::Cues {
            track: 2,
            before: Vec::new(),
        },
        Edit::Grid {
            track: 2,
            before: Default::default(),
        },
        Edit::Phrases {
            track: 3,
            before: None,
        },
    ];
    crate::collection_cleanup::ui::retain_unaffected(&mut edits, &[1, 2].into());
    assert!(matches!(edits.as_slice(), [Edit::Phrases { track: 3, .. }]));
}
