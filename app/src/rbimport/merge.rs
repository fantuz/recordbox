//! Apply one validated desktop snapshot to Recordbox's private collection.
use super::{ImportSource, RbLibrary};
use crate::db::Db;
use crate::model::{NodeKind, Track};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};

pub(crate) struct Summary {
    pub added: usize,
    pub added_ids: Vec<i64>,
    pub updated: usize,
    pub first: bool,
}

fn setting_json<T: serde::de::DeserializeOwned + Default>(db: &Db, name: &str) -> Result<T> {
    match db.setting_checked(name)? {
        Some(json) => serde_json::from_str(&json).with_context(|| format!("reading {name}")),
        None => Ok(T::default()),
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct TrackFingerprint {
    path: String,
    uuid: Option<String>,
    stamp: String,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct ImportHistory {
    source: Option<ImportSource>,
    tracks: HashMap<String, TrackFingerprint>,
}

fn import_history(
    db: &Db,
    lib: &RbLibrary,
    writeback_source: Option<&str>,
) -> Result<ImportHistory> {
    let mut history = ImportHistory {
        source: lib.import_source.clone(),
        tracks: HashMap::new(),
    };
    if let Some(json) = db.setting_checked("rb_import_history")? {
        let saved: ImportHistory =
            serde_json::from_str(&json).context("reading rb_import_history")?;
        if history.source.is_some() && saved.source == history.source {
            return Ok(saved);
        }
    } else if let Some(source) = writeback_source {
        // Older versions stored content IDs without the originating database or audio
        // path. Carry over only rows whose native baseline proves that association.
        let mut legacy: HashMap<String, String> = setting_json(db, "rb_sync_fingerprints")?;
        if !legacy.is_empty() {
            let mut stmt = db.conn.prepare(
                "SELECT native_id, MIN(path), MIN(uuid) FROM native_edit_baseline WHERE source=?1
                 GROUP BY native_id HAVING COUNT(DISTINCT path)=1 AND COUNT(DISTINCT uuid)=1",
            )?;
            let rows = stmt.query_map([source], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
            })?;
            for row in rows {
                let (id, path, uuid) = row?;
                if let Some(stamp) = legacy.remove(&id) {
                    history.tracks.insert(
                        id,
                        TrackFingerprint {
                            path,
                            uuid: Some(uuid),
                            stamp,
                        },
                    );
                }
            }
        }
    }
    Ok(history)
}

// The native snapshot can omit audio dimensions. Read each new local file at
// most once without a library write transaction; remote/slow disks must not
// hold the writer lock while a decoder sniffs file tags or artwork.
fn preflight_media(
    db: &Db,
    lib: &RbLibrary,
    removed: &HashSet<String>,
    mut read: impl FnMut(&std::path::Path) -> Track,
) -> Result<HashMap<String, Track>> {
    let mut prepared = HashMap::new();
    for entry in &lib.tracks {
        let track = &entry.xt.track;
        if (track.sample_rate == 0 || track.duration <= 0.0)
            && !removed.contains(&track.path)
            && !prepared.contains_key(&track.path)
            && db.track_by_path_checked(&track.path)?.is_none()
        {
            prepared.insert(track.path.clone(), read(std::path::Path::new(&track.path)));
        }
    }
    Ok(prepared)
}

pub(crate) fn apply(db: &Db, lib: &RbLibrary) -> Result<Summary> {
    apply_with_reader(db, lib, crate::importer::read_track)
}

fn apply_with_reader(
    db: &Db,
    lib: &RbLibrary,
    read: impl FnMut(&std::path::Path) -> Track,
) -> Result<Summary> {
    if lib.tracks.is_empty() {
        if lib.not_local == 0 {
            anyhow::bail!("The selected AlphaTheta database contains 0 active tracks. Check the source master.db in desktop library sync.");
        }
        anyhow::bail!(
            "recordbox could access audio for 0 of {} active track records in the selected AlphaTheta database. Check the file locations in Rekordbox, connect the music drive or sync the cloud files locally, then import again.",
            lib.not_local
        );
    }
    let removed_before: HashSet<String> = setting_json(db, "rb_removed_paths")?;
    let mut prepared = preflight_media(db, lib, &removed_before, read)?;
    let tx = db.conn.unchecked_transaction()?;
    // Re-read the removed list inside the transaction instead of overwriting
    // a user's change that arrived while we were reading audio files.
    // Tracks the user removed from recordbox stay removed. An entirely excluded
    // snapshot must not replace the current playlist mirror with empty lists.
    let removed: HashSet<String> = setting_json(db, "rb_removed_paths")?;
    if lib
        .tracks
        .iter()
        .all(|rt| removed.contains(&rt.xt.track.path))
    {
        anyhow::bail!(
            "recordbox could access audio for {} of {} active track records in the selected AlphaTheta database. Every accessible file is on recordbox's removed list. Use Track → Restore Removed Tracks to recover them.",
            lib.tracks.len(), lib.tracks.len() + lib.not_local
        );
    }
    let source = lib.source.as_ref().map(serde_json::to_string).transpose()?;
    let mut history = import_history(db, lib, source.as_deref())?;
    let first = history.tracks.is_empty();
    // My Tag categories and tags, matched by name.
    let mut tag_id: HashMap<(String, String), i64> = HashMap::new();
    let mut rb_tag_ids: HashSet<i64> = HashSet::new();
    let existing = db.mytags()?;
    for (cat, tags) in &lib.tag_categories {
        let cid = match existing.iter().find(|t| t.parent == 0 && &t.name == cat) {
            Some(t) => t.id,
            None => db.add_mytag(0, cat)?,
        };
        for tg in tags {
            let tid = match existing.iter().find(|t| t.parent == cid && &t.name == tg) {
                Some(t) => t.id,
                None => db.add_mytag(cid, tg)?,
            };
            tag_id.insert((cat.clone(), tg.clone()), tid);
            rb_tag_ids.insert(tid);
        }
    }
    let mut added_ids = Vec::new();
    let mut updated = 0;
    let mut idmap: HashMap<String, i64> = HashMap::new();
    // Where rekordbox's own analysis of each audio file lives (used by the USB export).
    for rt in &lib.tracks {
        db.set_rb_analysis_base(&rt.xt.track.path, rt.anlz_base.as_deref())?;
    }
    let mut unique = HashSet::new();
    let duplicated: HashSet<_> = lib
        .tracks
        .iter()
        .filter_map(|r| {
            let path = r.xt.track.path.as_str();
            (!unique.insert(path)).then_some(path)
        })
        .collect();
    for rt in &lib.tracks {
        if removed.contains(&rt.xt.track.path) {
            continue;
        }
        // known: synced before; changed: rekordbox edited it since the last sync.
        let uuid = rt.native.as_ref().map(|n| n.uuid.as_str());
        let changed = history.tracks.get(&rt.rb_id).is_some_and(|previous| {
            previous.path == rt.xt.track.path
                && previous.uuid.as_deref() == uuid
                && previous.stamp != rt.fingerprint
        }) && !duplicated.contains(rt.xt.track.path.as_str());
        let mut existing = db.track_at_path(&rt.xt.track.path)?;
        // Libraries synced before the key's spelling was kept: fill it in once, where the
        // stored key is still rekordbox's own (not analysed over or chosen by the user).
        if let Some(t) = existing.as_mut() {
            let rb = &rt.xt.track;
            if t.key_text.is_empty() && !rb.key_text.is_empty() && !t.key_manual && t.key == rb.key
            {
                t.key_text = rb.key_text.clone();
                db.update_track(t)?;
            }
        }
        let (id, fresh) = match &existing {
            None => {
                let mut t = rt.xt.track.clone();
                if let Some(real) = prepared.remove(&t.path) {
                    t.sample_rate = real.sample_rate;
                    t.bit_depth = real.bit_depth;
                    if t.duration <= 0.0 {
                        t.duration = real.duration;
                    }
                    if t.artwork.is_empty() {
                        t.artwork = real.artwork;
                    }
                }
                let id = db.insert_track(&t)?;
                added_ids.push(id);
                (id, true)
            }
            Some(t) => (t.id, false),
        };
        let cur = existing;
        db.protect_imported_track(id)?;
        let locked = cur.as_ref().map(|t| t.grid_locked).unwrap_or(false);
        if changed {
            if let Some(cur) = &cur {
                let r = &rt.xt.track;
                let t = Track {
                    id,
                    analyzed: cur.analyzed,
                    grid_locked: cur.grid_locked,
                    // The desktop reader provides no values for these Recordbox fields.
                    album_artist: cur.album_artist.clone(),
                    mix_name: cur.mix_name.clone(),
                    grouping: cur.grouping.clone(),
                    message: cur.message.clone(),
                    gain_db: cur.gain_db,
                    raw_samples: cur.raw_samples,
                    missing: cur.missing,
                    // Keep a rating explicitly reviewed from the audio file. Do not
                    // claim it matches a changed native rating or move the native
                    // baseline: the existing write-back review shows that conflict.
                    rating: if cur.rating != r.rating
                        && crate::file_ratings::is_reviewed_local_rating(
                            &db.conn, id, &cur.path, cur.rating,
                        )? {
                        cur.rating
                    } else {
                        r.rating
                    },
                    artwork: if r.artwork.is_empty() {
                        cur.artwork.clone()
                    } else {
                        r.artwork.clone()
                    },
                    sample_rate: if r.sample_rate > 0 {
                        r.sample_rate
                    } else {
                        cur.sample_rate
                    },
                    bit_depth: if r.bit_depth > 0 {
                        r.bit_depth
                    } else {
                        cur.bit_depth
                    },
                    duration: if r.duration > 0.0 {
                        r.duration
                    } else {
                        cur.duration
                    },
                    // A locked grid keeps its tempo.
                    bpm: if locked { cur.bpm } else { r.bpm },
                    ..r.clone()
                };
                db.update_track(&t)?;
                updated += 1;
            }
        }
        let my_cues = if fresh { vec![] } else { db.cues(id)? };
        let my_grid = if fresh {
            None
        } else {
            db.grid_checked(id)?.filter(|g| !g.is_empty())
        };
        // Grid: new tracks and tracks without one get rekordbox's; a changed track gets it
        // unless the grid is locked.
        if let Some(g) = &rt.xt.grid {
            if fresh || my_grid.is_none() || (changed && !locked) {
                db.save_grid(id, g)?;
            }
        }
        // Cues: new tracks and tracks without cues get rekordbox's; a changed track gets
        // them only when rekordbox has some (Recordbox's are never wiped by an empty list).
        if (fresh || my_cues.is_empty() || changed)
            && !(rt.xt.cues.is_empty() && !my_cues.is_empty())
        {
            db.replace_cues(id, &rt.xt.cues)?;
        }
        // My Tags: rekordbox's are added; on a change in rekordbox, ones it removed are too.
        let mine: HashSet<i64> = rt
            .tags
            .iter()
            .filter_map(|k| tag_id.get(k).copied())
            .collect();
        for t in &rb_tag_ids {
            if mine.contains(t) {
                db.set_track_tag(id, *t, true)?;
            } else if changed {
                db.set_track_tag(id, *t, false)?;
            }
        }
        if let Some(proven_source) = source
            .as_ref()
            .filter(|_| rt.native.is_some() && !duplicated.contains(rt.xt.track.path.as_str()))
        {
            super::writeback::record_import(db, id, rt, proven_source, fresh)?;
        } else if !fresh {
            // Retire an old proof if the current source can no longer
            // establish a unique writable track.
            db.conn
                .execute("DELETE FROM native_edit_baseline WHERE track_id=?1", [id])?;
        }
        if duplicated.contains(rt.xt.track.path.as_str()) {
            history.tracks.remove(&rt.rb_id);
        } else {
            history.tracks.insert(
                rt.rb_id.clone(),
                TrackFingerprint {
                    path: rt.xt.track.path.clone(),
                    uuid: uuid.map(str::to_owned),
                    stamp: rt.fingerprint.clone(),
                },
            );
        }
        idmap.insert(rt.rb_id.clone(), id);
    }
    db.set_setting_checked("rb_import_history", &serde_json::to_string(&history)?)?;
    db.conn
        .execute("DELETE FROM settings WHERE key='rb_sync_fingerprints'", [])?;
    // Playlists: rebuild the mirrored folder.
    if let Some(old) = db.setting_checked("rb_folder_id")? {
        let old: i64 = old
            .parse()
            .context("reading the saved rekordbox mirror ID")?;
        if db.playlists()?.iter().any(|n| {
            n.id == old && n.parent == 0 && n.kind == NodeKind::Folder && n.name == "rekordbox"
        }) {
            db.delete_node(old)?;
        }
        db.conn
            .execute("DELETE FROM settings WHERE key='rb_folder_id'", [])?;
    }
    fn add_nodes(
        db: &Db,
        parent: i64,
        nodes: &[crate::importer::XmlNode],
        idmap: &HashMap<String, i64>,
        tag_id: &HashMap<(String, String), i64>,
    ) -> Result<()> {
        for n in nodes {
            if n.folder {
                let id = db.create_node(parent, &n.name, NodeKind::Folder, None)?;
                add_nodes(db, id, &n.children, idmap, tag_id)?;
            } else if let Some(rule) = &n.smart {
                // Intelligent playlist: My Tag conditions name their tag until now.
                let mut rule = rule.clone();
                let mut ok = true;
                for c in rule
                    .conditions
                    .iter_mut()
                    .filter(|c| c.field == crate::smart::Field::MyTag)
                {
                    let found = c
                        .value
                        .strip_prefix('\u{1}')
                        .and_then(|v| v.split_once('\u{1f}'))
                        .and_then(|(cat, t)| tag_id.get(&(cat.to_string(), t.to_string())));
                    match found {
                        Some(id) => c.value = id.to_string(),
                        None => ok = false,
                    }
                }
                if ok {
                    db.create_node(parent, &n.name, NodeKind::Smart, Some(&rule))?;
                }
            } else {
                let id = db.create_node(parent, &n.name, NodeKind::Playlist, None)?;
                let tr: Vec<i64> = n
                    .track_keys
                    .iter()
                    .filter_map(|k| idmap.get(k).copied())
                    .collect();
                db.set_playlist_tracks(id, &tr)?;
            }
        }
        Ok(())
    }
    if !lib.playlists.is_empty() || !lib.histories.is_empty() {
        let root = db.create_node(0, "rekordbox", NodeKind::Folder, None)?;
        db.set_setting_checked("rb_folder_id", &root.to_string())?;
        add_nodes(db, root, &lib.playlists, &idmap, &tag_id)?;
        if !lib.histories.is_empty() {
            let h = db.create_node(root, "Histories", NodeKind::Folder, None)?;
            add_nodes(db, h, &lib.histories, &idmap, &tag_id)?;
        }
    }
    tx.commit()?;
    Ok(Summary {
        added: added_ids.len(),
        added_ids,
        updated,
        first,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::importer::{XmlNode, XmlTrack};
    use crate::model::{BeatGrid, Cue, CueKind};
    use crate::rbimport::RbTrack;
    use std::path::Path;

    fn library(stamp: &str, title: &str) -> RbLibrary {
        let track = Track {
            path: "/fixture/track.wav".into(),
            title: title.into(),
            duration: 50.0,
            sample_rate: 44_100,
            bpm: 120.0,
            ..Default::default()
        };
        let cue = Cue {
            id: 0,
            track_id: 0,
            kind: CueKind::Memory,
            slot: -1,
            start: 12.0,
            end: None,
            color: 0,
            comment: "Source cue".into(),
            active_loop: false,
        };
        let xt = XmlTrack {
            xml_id: "7".into(),
            track,
            grid: Some(BeatGrid::constant(0.1, 120.0, 1)),
            cues: vec![cue],
            extra: Default::default(),
        };
        RbLibrary {
            import_source: Some(ImportSource {
                database: "/fixture/desktop/master.db".into(),
                cipher_salt: Some([1; 16]),
            }),
            source: None,
            tracks: vec![RbTrack {
                rb_id: "7".into(),
                native: None,
                fingerprint: stamp.into(),
                xt,
                tags: vec![],
                anlz_base: None,
            }],
            playlists: vec![XmlNode {
                name: title.into(),
                children: vec![],
                folder: false,
                track_keys: vec!["7".into()],
                by_location: false,
                smart: None,
            }],
            tag_categories: vec![],
            not_local: 0,
            remapped: 0,
            missing_examples: Vec::new(),
            smart_lists: 0,
            histories: vec![],
        }
    }

    #[test]
    fn desktop_sync_reads_new_audio_before_transaction_and_never_rereads_existing_rows(
    ) -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let mut backup = library("first", "Missing dimensions");
        let path = backup.tracks[0].xt.track.path.clone();
        backup.tracks[0].xt.track.sample_rate = 0;
        backup.tracks[0].xt.track.duration = 0.0;
        let mut calls = 0;
        let outcome = apply_with_reader(&db, &backup, |read_path| {
            assert!(db.conn.is_autocommit());
            assert_eq!(read_path, Path::new(&path));
            calls += 1;
            Track {
                sample_rate: 48_000,
                bit_depth: 24,
                duration: 5.0,
                ..Default::default()
            }
        })?;
        assert_eq!(calls, 1);
        assert_eq!(outcome.added, 1);
        let track = db
            .track(outcome.added_ids[0])
            .expect("the fallback track is saved");
        assert_eq!(
            (track.sample_rate, track.bit_depth, track.duration),
            (48_000, 24, 5.0)
        );
        assert_eq!(
            apply_with_reader(&db, &backup, |_| panic!(
                "existing audio must not be reread"
            ))?
            .added,
            0
        );
        Ok(())
    }

    #[test]
    fn switching_databases_establishes_a_new_baseline_for_shared_audio() -> Result<()> {
        for (other_path, other_salt, stamp) in [
            ("/other/master.db", Some([1; 16]), "v2"),
            ("/fixture/desktop/master.db", Some([2; 16]), "v2"),
            ("/other/master.db", None, "v1"),
        ] {
            let db = Db::open(Path::new(":memory:"))?;
            let mut original = library("v1", "Library A");
            if other_salt.is_none() {
                original.import_source.as_mut().unwrap().cipher_salt = None;
            }
            let first = apply(&db, &original)?;
            let id = first.added_ids[0];
            let mut local = db.track(id).unwrap();
            local.title = "My local title".into();
            db.update_track(&local)?;
            let mut cues = db.cues(id)?;
            cues[0].comment = "My local cue".into();
            db.replace_cues(id, &cues)?;
            db.save_grid(id, &BeatGrid::constant(0.75, 120.0, 1))?;

            let mut other = library(stamp, "Library B");
            other.import_source = Some(ImportSource {
                database: other_path.into(),
                cipher_salt: other_salt,
            });
            let switched = apply(&db, &other)?;
            assert!(switched.first && switched.added_ids.is_empty());
            assert_eq!(switched.updated, 0);
            assert_eq!(db.track(id).unwrap().title, "My local title");
            assert_eq!(db.cues(id)?[0].comment, "My local cue");
            assert_eq!(
                db.grid_checked(id)?.unwrap(),
                BeatGrid::constant(0.75, 120.0, 1)
            );
            other.tracks[0].fingerprint = "edited in B".into();
            assert_eq!(apply(&db, &other)?.updated, 1);
            assert_eq!(db.track(id).unwrap().title, "Library B");
            assert_eq!(apply(&db, &original)?.updated, 0);
            assert_eq!(db.track(id).unwrap().title, "Library B");
        }
        Ok(())
    }

    #[test]
    fn legacy_fingerprints_only_follow_the_proven_database_path_and_uuid() -> Result<()> {
        let new_uuid = "b75305d7-74ab-4c94-ad6d-ef535274c604";
        for (same_source, same_path, same_uuid) in [
            (true, true, true),
            (false, true, true),
            (true, false, true),
            (true, true, false),
        ] {
            let db = Db::open(Path::new(":memory:"))?;
            let mut lib = library("new", "Rekordbox edit");
            lib.source = Some(serde_json::from_value(serde_json::json!({
                "folder": "/fixture/desktop", "salt": "synthetic"
            }))?);
            lib.tracks[0].native = super::super::writeback::ImportTrack::from_row(
                &HashMap::from([("UUID".into(), rusqlite::types::Value::Text(new_uuid.into()))]),
                None,
                "",
                None,
            );
            let mut local = lib.tracks[0].xt.track.clone();
            local.title = "My edit".into();
            let id = db.insert_track(&local)?;
            let source = if same_source {
                serde_json::to_string(&lib.source)?
            } else {
                "other".into()
            };
            db.conn.execute(
                "INSERT INTO native_edit_baseline(track_id,field,source,native_id,uuid,path,value,proof)
                 VALUES (?1,'Rating',?2,'7',?3,?4,'2','2')",
                rusqlite::params![id, source, if same_uuid {new_uuid} else {"old identity"},
                    if same_path { &local.path } else { "/elsewhere.wav" }],
            )?;
            db.set_setting_checked("rb_sync_fingerprints", r#"{"7":"old"}"#)?;
            let proven = same_source && same_path && same_uuid;
            assert_eq!(apply(&db, &lib)?.updated, usize::from(proven));
            assert_eq!(
                db.track(id).unwrap().title,
                if proven { "Rekordbox edit" } else { "My edit" }
            );
            assert!(db.setting("rb_sync_fingerprints").is_none());
            lib.tracks[0].fingerprint = "newer".into();
            assert_eq!(apply(&db, &lib)?.updated, 1);
        }
        Ok(())
    }

    #[test]
    fn native_match_protects_a_previously_direct_import_without_a_writeback_baseline() -> Result<()>
    {
        let db = Db::open(Path::new(":memory:"))?;
        let mut lib = library("v1", "Source");
        lib.tracks[0].xt.track.file_size = 2048;
        lib.tracks[0].xt.cues.clear();
        lib.tracks[0].xt.grid = None;
        lib.playlists.clear();
        let id = db.insert_local_file(&lib.tracks[0].xt.track)?;
        let has_origin = || {
            db.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM direct_file_imports WHERE track_id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )
        };
        assert!(has_origin()?);
        assert_eq!(apply(&db, &lib)?.added, 0);
        assert!(!has_origin()?);
        Ok(())
    }

    #[test]
    fn import_without_native_identity_retires_a_previous_writeback_baseline() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let lib = library("v1", "Local track");
        let id = db.insert_track(&lib.tracks[0].xt.track)?;
        db.conn.execute(
            "INSERT INTO native_edit_baseline(track_id,field,source,native_id,uuid,path,value,proof)
             VALUES(?1,'Rating','old library','7','old identity',?2,'2','2')",
            rusqlite::params![id, lib.tracks[0].xt.track.path],
        )?;
        apply(&db, &lib)?;
        let proofs: i64 = db.conn.query_row(
            "SELECT count(*) FROM native_edit_baseline WHERE track_id=?1",
            [id],
            |r| r.get(0),
        )?;
        assert_eq!(proofs, 0);
        Ok(())
    }

    #[test]
    fn desktop_sync_rolls_back_tracks_mirror_and_fingerprints_on_write_failure() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        apply(&db, &library("v1", "Old"))?;
        let old_mirror = db.setting("rb_folder_id").unwrap();
        let old_lists = db.playlists()?;
        db.conn.execute_batch("CREATE TRIGGER fail_sync BEFORE INSERT ON playlist_tracks BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END;")?;
        assert!(apply(&db, &library("v2", "New")).is_err());
        assert!(db.conn.is_autocommit());
        assert_eq!(db.all_tracks()?[0].title, "Old");
        assert_eq!(
            db.setting("rb_folder_id").as_deref(),
            Some(old_mirror.as_str())
        );
        let restored = db.playlists()?;
        assert_eq!(restored.len(), old_lists.len());
        assert_eq!(restored[1].name, "Old");
        assert_eq!(
            db.playlist_tracks(restored[1].id)?,
            vec![db.all_tracks()?[0].id]
        );
        db.conn.execute_batch("DROP TRIGGER fail_sync")?;
        assert_eq!(apply(&db, &library("v2", "New"))?.updated, 1);
        assert_eq!(db.all_tracks()?[0].title, "New");
        Ok(())
    }

    #[test]
    fn sync_updates_only_analysis_paths_in_its_snapshot() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let mut snapshot = library("v1", "Set");
        let track = snapshot.tracks[0].xt.track.path.clone();
        db.set_rb_analysis_base("unrelated.mp3", Some(Path::new("elsewhere/ANLZ0000")))?;
        snapshot.tracks[0].anlz_base = Some("first/ANLZ0000".into());
        apply(&db, &snapshot)?;
        assert_eq!(
            db.rb_analysis_base(&track).as_deref(),
            Some(Path::new("first/ANLZ0000"))
        );

        snapshot.tracks[0].anlz_base = None;
        apply(&db, &snapshot)?;
        assert!(db.rb_analysis_base(&track).is_none());
        assert_eq!(
            db.rb_analysis_base("unrelated.mp3").as_deref(),
            Some(Path::new("elsewhere/ANLZ0000"))
        );
        Ok(())
    }

    #[test]
    fn zero_eligible_tracks_preserve_the_previous_sync_and_local_edits() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let initial = library("v1", "Original playlist");
        apply(&db, &initial)?;
        let mut track = db.all_tracks()?.remove(0);
        track.title = "Local edit".into();
        db.update_track(&track)?;
        let playlist = db
            .playlists()?
            .into_iter()
            .find(|p| p.name == "Original playlist")
            .unwrap();
        db.set_rb_analysis_base("existing", Some(Path::new("analysis")))?;
        let markers = || {
            [
                "rb_folder_id",
                "rb_sync_fingerprints",
                "rb_import_history",
                "rb_removed_paths",
            ]
            .map(|k| db.setting(k))
        };

        for (not_local, removed, diagnostic) in [
            (0, false, "0 active tracks"),
            (3, false, "0 of 3 active track records"),
            (2, true, "1 of 3 active track records"),
        ] {
            let mut next = library("v2", "Replacement");
            next.not_local = not_local;
            if removed {
                db.set_setting_checked(
                    "rb_removed_paths",
                    &serde_json::to_string(&[&track.path])?,
                )?;
            } else {
                next.tracks.clear();
            }
            next.tag_categories
                .push(("Replacement category".into(), vec![]));
            let before = markers();
            let error = apply(&db, &next)
                .err()
                .expect("zero eligible tracks must stop before merging");
            assert!(error.to_string().contains(diagnostic), "{error}");
            assert_eq!(markers(), before);
            assert_eq!(
                db.rb_analysis_base("existing").as_deref(),
                Some(Path::new("analysis"))
            );
            assert!(db
                .playlists()?
                .iter()
                .any(|p| p.id == playlist.id && p.name == playlist.name));
            assert_eq!(db.playlist_tracks(playlist.id)?, [track.id]);
            assert_eq!(db.track(track.id).unwrap().title, "Local edit");
            assert_eq!(db.cues(track.id)?[0].comment, "Source cue");
            assert!(!db
                .mytags()?
                .iter()
                .any(|tag| tag.name == "Replacement category"));
        }
        Ok(())
    }

    #[test]
    fn desktop_sync_preserves_user_edits_locks_and_empty_source_cues() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        assert_eq!(apply(&db, &library("v1", "Source"))?.added, 1);
        let mut t = db.all_tracks()?.remove(0);
        t.title = "Local edit".into();
        t.grouping = "My grouping".into();
        t.grid_locked = true;
        t.bpm = 121.0;
        db.update_track(&t)?;
        db.save_grid(t.id, &BeatGrid::constant(0.25, t.bpm, 1))?;
        assert_eq!(apply(&db, &library("v1", "Source"))?.updated, 0);
        assert_eq!(db.track(t.id).unwrap().title, "Local edit");
        let mut changed = library("v2", "Changed in source");
        changed.tracks[0].xt.cues.clear();
        assert_eq!(apply(&db, &changed)?.updated, 1);
        let merged = db.track(t.id).unwrap();
        assert_eq!(
            (merged.title.as_str(), merged.grouping.as_str(), merged.bpm),
            ("Changed in source", "My grouping", 121.0)
        );
        assert_eq!(db.grid(t.id).unwrap(), BeatGrid::constant(0.25, 121.0, 1));
        assert_eq!(db.cues(t.id)?[0].comment, "Source cue");
        Ok(())
    }

    #[test]
    fn desktop_sync_keeps_a_user_folder_that_reuses_the_deleted_mirror_id() -> Result<()> {
        let db = Db::open(Path::new(":memory:"))?;
        let lib = library("v1", "Fixture");
        apply(&db, &lib)?;
        let mirror: i64 = db.setting("rb_folder_id").unwrap().parse()?;
        db.delete_node(mirror)?;
        let local = db.create_node(0, "rekordbox", NodeKind::Folder, None)?;
        assert_eq!(local, mirror, "exercise SQLite's row ID reuse");
        let child = db.create_node(local, "User playlist", NodeKind::Playlist, None)?;
        apply(&db, &lib)?;
        assert!(db
            .playlists()?
            .iter()
            .any(|node| node.id == child && node.name == "User playlist"));
        assert_ne!(db.setting("rb_folder_id").unwrap(), local.to_string());
        Ok(())
    }
}
