//! Commit a standalone XML collection without decoding audio under the writer lock.

use super::{XmlNode, XmlTrack};
use crate::{
    db::Db,
    model::{NodeKind, Track},
};
use anyhow::{ensure, Result};
use rusqlite::TransactionBehavior;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub(crate) fn import(
    db: &Db,
    tracks: Vec<XmlTrack>,
    playlists: &[XmlNode],
) -> Result<(usize, usize)> {
    import_with_reader(db, tracks, playlists, super::read_track)
}

fn import_with_reader(
    db: &Db,
    mut tracks: Vec<XmlTrack>,
    playlists: &[XmlNode],
    mut read: impl FnMut(&Path) -> Track,
) -> Result<(usize, usize)> {
    // Staging is synchronous today, but deliberate filesystem/decoder work must
    // not own a DB snapshot or the writer slot. Deduplicate repeated input paths.
    let version: i64 = db.conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    let mut inspected = HashSet::new();
    for entry in &mut tracks {
        let track = &mut entry.track;
        if inspected.contains(&track.path) || db.track_by_path_checked(&track.path)?.is_some() {
            continue;
        }
        inspected.insert(track.path.clone());
        let real = read(Path::new(&track.path));
        if real.sample_rate > 0 {
            track.sample_rate = real.sample_rate;
            track.bit_depth = real.bit_depth;
            track.artwork = real.artwork;
            if track.duration <= 0.0 {
                track.duration = real.duration;
            }
        }
        if track.date_added.is_empty() {
            track.date_added = real.date_added;
        }
    }
    // Validate exactly the database seen during staging. Abort rather than
    // overwrite newly edited cues, resurrect a removed track, or retry blindly.
    // Reject an already-held write lock instead of waiting on a staged snapshot.
    // Leave that timeout in force for all other operations and don't retry a stale scan.
    let old_wait_ms: u32 = db.conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
    db.conn.busy_timeout(std::time::Duration::ZERO)?;
    let admission = rusqlite::Transaction::new_unchecked(&db.conn, TransactionBehavior::Immediate);
    db.conn
        .busy_timeout(std::time::Duration::from_millis(u64::from(old_wait_ms)))?;
    let tx = admission.map_err(|e| match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            anyhow::anyhow!(
                "The library is busy. No XML tracks were imported; try importing again."
            )
        }
        _ => e.into(),
    })?;
    let current: i64 = tx.query_row("PRAGMA data_version", [], |r| r.get(0))?;
    ensure!(
        current == version,
        "The collection changed while audio metadata was read; import again"
    );
    let mut idmap = HashMap::new();
    let mut added = 0;
    for xt in tracks {
        let id = match db.track_by_path_checked(&xt.track.path)? {
            Some(id) => id,
            None => {
                let id = db.insert_track(&xt.track)?;
                added += 1;
                id
            }
        };
        if let Some(g) = &xt.grid {
            db.save_grid(id, g)?;
        }
        if !xt.cues.is_empty() {
            db.replace_cues(id, &xt.cues)?;
        }
        db.protect_imported_track(id)?;
        // Remember what the imported TEMPO/POSITION_MARK elements became
        // so an export can tell whether they have since been edited.
        let mut extra = xt.extra;
        extra.grid_fp = super::grid_fingerprint(&db.grid_checked(id)?);
        extra.cues_fp = super::cues_fingerprint(&db.cues(id)?);
        if xt.grid.is_none() {
            extra.tempo.clear();
        }
        if xt.cues.is_empty() {
            extra.marks.clear();
        }
        db.set_xml_extra(id, &extra)?;
        idmap.insert(xt.xml_id, id);
    }

    fn add_nodes(
        db: &Db,
        parent: i64,
        nodes: &[XmlNode],
        idmap: &HashMap<String, i64>,
        missing: &mut usize,
    ) -> anyhow::Result<()> {
        for node in nodes {
            let kind = if node.folder {
                NodeKind::Folder
            } else {
                NodeKind::Playlist
            };
            let id = db.create_node(parent, &node.name, kind, None)?;
            if node.folder {
                add_nodes(db, id, &node.children, idmap, missing)?;
            } else {
                let mut tracks = Vec::with_capacity(node.track_keys.len());
                for key in &node.track_keys {
                    let track = if node.by_location {
                        db.track_by_path_checked(key)?
                    } else {
                        idmap.get(key).copied()
                    };
                    if let Some(track) = track {
                        tracks.push(track);
                    } else {
                        *missing += 1;
                    }
                }
                db.set_playlist_tracks(id, &tracks)?;
            }
        }
        Ok(())
    }

    let mut missing = 0;
    if !playlists.is_empty() {
        let root = db.create_node(0, "Imported collection", NodeKind::Folder, None)?;
        add_nodes(db, root, playlists, &idmap, &mut missing)?;
    }
    tx.commit()?;
    Ok((added, missing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::importer::XmlExtra;

    fn track(key: &str, path: &str) -> XmlTrack {
        XmlTrack {
            xml_id: key.into(),
            track: Track {
                path: path.into(),
                ..Default::default()
            },
            grid: None,
            cues: vec![],
            extra: XmlExtra::default(),
        }
    }

    fn playlist(keys: &[&str]) -> XmlNode {
        XmlNode {
            name: "Set".into(),
            folder: false,
            children: vec![],
            track_keys: keys.iter().map(|s| (*s).into()).collect(),
            by_location: false,
            smart: None,
        }
    }

    #[test]
    fn concurrent_writer_can_commit_during_second_read_without_losing_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let writer = Db::open(&path)?;
        writer.conn.busy_timeout(std::time::Duration::ZERO)?;
        let mut edit = None;
        let mut calls = 0;
        let err = import_with_reader(
            &db,
            vec![track("1", "/one.wav"), track("2", "/two.wav")],
            &[playlist(&["1", "2"])],
            |_| {
                calls += 1;
                if calls == 2 {
                    // Before the fix the import had already inserted track one and
                    // held the writer slot while reading metadata for track two.
                    edit = Some(writer.create_node(0, "Concurrent edit", NodeKind::Playlist, None));
                }
                Track::default()
            },
        )
        .unwrap_err();
        assert_eq!(calls, 2);
        let id = edit.unwrap()?;
        assert!(err
            .to_string()
            .contains("collection changed while audio metadata was read"));
        assert!(db.track_by_path_checked("/one.wav")?.is_none());
        assert!(db.track_by_path_checked("/two.wav")?.is_none());
        assert_eq!(
            db.playlists()?.iter().map(|p| p.id).collect::<Vec<_>>(),
            [id]
        );
        assert!(db.conn.is_autocommit());
        Ok(())
    }

    #[test]
    fn held_writer_rejects_xml_import_without_waiting_or_partial_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("library.db");
        let db = Db::open(&path)?;
        let writer = Db::open(&path)?;
        db.conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let held =
            rusqlite::Transaction::new_unchecked(&writer.conn, TransactionBehavior::Immediate)?;
        let started = std::time::Instant::now();
        let err = import_with_reader(
            &db,
            vec![track("1", "/one.wav")],
            &[playlist(&["1"])],
            |_| Track::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("library is busy"));
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(db.conn.is_autocommit());
        assert_eq!(
            db.conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
            5000
        );
        assert!(db.all_tracks()?.is_empty());
        assert!(db.playlists()?.is_empty());
        held.commit()?;
        assert_eq!(
            import_with_reader(
                &db,
                vec![track("1", "/one.wav")],
                &[playlist(&["1"])],
                |_| Track::default(),
            )?,
            (1, 0)
        );
        assert_eq!(db.all_tracks()?.len(), 1);
        Ok(())
    }

    #[test]
    fn preflight_reads_new_paths_once_and_commit_preserves_playlist_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        let known = db.insert_track(&track("known", "/existing.wav").track)?;
        let mut calls = Vec::new();
        let saved = import_with_reader(
            &db,
            vec![
                track("a", "/new.wav"),
                track("known", "/existing.wav"),
                track("b", "/new.wav"),
            ],
            &[playlist(&["known", "b", "a", "missing", "known"])],
            |path| {
                calls.push(path.to_path_buf());
                Track {
                    sample_rate: 48_000,
                    bit_depth: 24,
                    duration: 123.0,
                    ..Default::default()
                }
            },
        )?;
        assert_eq!(saved, (1, 1));
        assert_eq!(calls, [Path::new("/new.wav")]);
        let id = db.track_by_path_checked("/new.wav")?.unwrap();
        let track = db.track(id).unwrap();
        assert_eq!(
            (track.sample_rate, track.bit_depth, track.duration),
            (48_000, 24, 123.0)
        );
        let target = db
            .playlists()?
            .into_iter()
            .find(|p| p.name == "Set")
            .unwrap();
        assert_eq!(db.playlist_tracks(target.id)?, [known, id, id, known]);
        Ok(())
    }

    #[test]
    fn a_playlist_failure_rolls_back_tracks_and_nodes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Db::open(&dir.path().join("library.db"))?;
        db.conn.execute_batch(
            "CREATE TEMP TRIGGER fail_membership BEFORE INSERT ON playlist_tracks
            BEGIN SELECT RAISE(ABORT, 'injected playlist failure'); END;",
        )?;
        let err = import_with_reader(
            &db,
            vec![track("1", "/one.wav")],
            &[playlist(&["1"])],
            |_| Track::default(),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("injected playlist failure"));
        assert!(db.track_by_path_checked("/one.wav")?.is_none());
        assert!(db.playlists()?.is_empty());
        assert!(db.conn.is_autocommit());
        Ok(())
    }
}
