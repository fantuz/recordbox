//! Record the ordered local copy in the same SQLite transaction as its plays.
//! Only a matching receipt, playlist and freshly read device can authorize automatic removal.
use super::{history_key, legacy_imported};
use crate::db::Db;
use crate::export::usb::{self, DevHistory, DeviceLibrary};
use crate::model::NodeKind;
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Serialize, Deserialize, PartialEq)]
struct Play {
    device_id: u32,
    device_file: String,
    local_id: i64,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    removed: bool,
    playlist: i64,
    plays: Vec<Play>,
}

fn resolve(
    db: &Db,
    lib: &DeviceLibrary,
    h: &DevHistory,
    exact_only: bool,
) -> Result<Option<(Vec<Play>, Vec<bool>)>> {
    if h.entries.is_empty() {
        return Ok(None);
    }
    let mut exact_path = db
        .conn
        .prepare_cached("SELECT id FROM tracks WHERE path=?1")?;
    let mut by_credit = db.conn.prepare_cached(
        "SELECT id FROM tracks WHERE title=?1 COLLATE NOCASE
        AND artist=?2 COLLATE NOCASE AND COALESCE(mix_name,'')=?3 COLLATE NOCASE LIMIT 2",
    )?;
    let mut plays = Vec::with_capacity(h.entries.len());
    let mut exact = Vec::with_capacity(h.entries.len());
    for &device_id in &h.entries {
        let Some(t) = lib.tracks.get(&device_id) else {
            return Ok(None);
        };
        if t.file_path.is_empty() {
            return Ok(None);
        }
        let source = if t.source.is_empty() {
            None
        } else {
            exact_path
                .query_row([&t.source], |r| r.get::<_, i64>(0))
                .optional()?
        };
        let id = match source {
            Some(id) => id,
            None if exact_only || t.artist.trim().is_empty() || t.title.trim().is_empty() => {
                return Ok(None)
            }
            None => {
                let mut rows = by_credit.query(params![t.title, t.artist, t.mix_name])?;
                let Some(row) = rows.next()? else {
                    return Ok(None);
                };
                let id = row.get(0)?;
                if rows.next()?.is_some() {
                    return Ok(None);
                }
                id
            }
        };
        plays.push(Play {
            device_id,
            device_file: t.file_path.clone(),
            local_id: id,
        });
        exact.push(source.is_some());
    }
    Ok(Some((plays, exact)))
}

fn receipt_key(name: &str, lib: &DeviceLibrary, history: &DevHistory) -> Option<String> {
    let first_file = &lib.tracks.get(history.entries.first()?)?.file_path;
    if first_file.is_empty() {
        return None;
    }
    // JSON keeps names and paths with delimiters distinct.
    Some(format!(
        "device_history_v1:{}",
        serde_json::json!([name, history.name, first_file])
    ))
}

fn receipts(db: &Db, key: &str) -> Result<HashMap<u32, Receipt>> {
    Ok(db
        .setting_checked(key)?
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default())
}

fn named_node(db: &Db, parent: i64, name: &str, kind: i64) -> Result<Option<i64>> {
    let mut st = db.conn.prepare_cached(
        "SELECT id FROM playlists WHERE parent=?1 AND name=?2 AND kind=?3 LIMIT 2",
    )?;
    let mut rows = st.query(params![parent, name, kind])?;
    let id = rows.next()?.map(|r| r.get(0)).transpose()?;
    ensure!(
        rows.next()?.is_none(),
        "Several playlists or folders have the same history name"
    );
    Ok(id)
}

pub(super) fn import(
    db: &Db,
    device: &str,
    lib: &DeviceLibrary,
    h: &DevHistory,
) -> Result<Option<Vec<i64>>> {
    let Some(key) = receipt_key(device, lib, h) else {
        return Ok(None);
    };
    let tx = db.conn.unchecked_transaction()?;
    let mut saved = receipts(db, &key)?;
    let first_import = saved.is_empty();
    let previous = saved.remove(&h.id).filter(|r| !r.removed);
    // An existing history can only gain new plays at the end. Ordinary rescans
    // do not need to resolve every old track or deserialize all legacy counters.
    if previous
        .as_ref()
        .is_some_and(|r| r.plays.len() >= h.entries.len())
    {
        return Ok(None);
    }
    let Some((plays, exact)) = resolve(db, lib, h, false)? else {
        return Ok(None);
    };
    let ids: Vec<_> = plays.iter().map(|p| p.local_id).collect();
    let old_key = history_key(device, &h.name, &plays[0].device_file);
    let mut counts: HashMap<String, usize> = db
        .setting_checked("imported_history_counts")?
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default();
    let (playlist, done) = if let Some(previous) = previous {
        // A player can reuse a history name. Preserve an independently edited local list.
        if !plays.starts_with(&previous.plays) {
            return Ok(None);
        }
        let copied = db.playlist_tracks(previous.playlist)?;
        if !copied
            .iter()
            .copied()
            .eq(previous.plays.iter().map(|p| p.local_id))
        {
            return Ok(None);
        }
        (previous.playlist, previous.plays.len())
    } else {
        let old: HashSet<String> = db
            .setting_checked("imported_histories")?
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default();
        let done = if first_import {
            counts
                .get(&old_key)
                .copied()
                .or_else(|| legacy_imported(&old, device, &h.name, &h.entries))
                .unwrap_or(0)
        } else {
            0
        };
        if done > plays.len() {
            return Ok(None);
        }
        let folder = match named_node(db, 0, "Histories", 1)? {
            Some(id) => id,
            None => db.create_node(0, "Histories", NodeKind::Folder, None)?,
        };
        let name = format!("{} ({device})", h.name);
        let playlist = match named_node(db, folder, &name, 0)? {
            Some(id) if done > 0 && db.playlist_tracks(id)? == ids[..done] => id,
            Some(_) => {
                // A legacy counter can describe missing plays. Keep the old or personal
                // playlist intact; the receipt identifies the new copy by ID on future scans.
                db.create_node(
                    folder,
                    &format!("{name} (verified import)"),
                    NodeKind::Playlist,
                    None,
                )?
            }
            None => db.create_node(folder, &name, NodeKind::Playlist, None)?,
        };
        (playlist, done)
    };
    db.set_playlist_tracks(playlist, &ids)?;
    let mut changed = Vec::new();
    for (&id, &from_source) in ids[done..].iter().zip(&exact[done..]) {
        if from_source {
            ensure!(
                db.conn.execute(
                    "UPDATE tracks SET play_count=MIN(play_count+1,4294967295) WHERE id=?1",
                    [id]
                )? == 1,
                "A track disappeared during history import"
            );
            changed.push(id);
        }
    }
    saved.insert(
        h.id,
        Receipt {
            playlist,
            plays,
            removed: false,
        },
    );
    db.set_setting_checked(&key, &serde_json::to_string(&saved)?)?;
    counts.insert(old_key, ids.len());
    db.set_setting_checked("imported_history_counts", &serde_json::to_string(&counts)?)?;
    tx.commit()?;
    Ok(Some(changed))
}

pub(crate) fn delete_verified(
    db: &Db,
    root: &Path,
    device: &str,
    scanned: &DeviceLibrary,
    h: &DevHistory,
) -> Result<bool> {
    let Some(key) = receipt_key(device, scanned, h) else {
        return Ok(false);
    };
    if !db.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM settings WHERE key=?1)",
        [&key],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(false);
    }
    // Prevent another running instance from editing the local copy during removal.
    let tx = Transaction::new_unchecked(&db.conn, TransactionBehavior::Immediate)?;
    let Some((plays, _)) = resolve(db, scanned, h, true)? else {
        return Ok(false);
    };
    let mut family = receipts(db, &key)?;
    let Some(saved) = family.get_mut(&h.id).filter(|r| !r.removed) else {
        return Ok(false);
    };
    if saved.plays != plays
        || !db
            .playlist_tracks(saved.playlist)?
            .into_iter()
            .eq(plays.iter().map(|p| p.local_id))
    {
        return Ok(false);
    }
    usb::change_device(root, |live| {
        let current = live
            .histories
            .iter()
            .filter(|item| item.id == h.id)
            .collect::<Vec<_>>();
        ensure!(
            matches!(current.as_slice(), [item] if item.name == h.name && item.entries == h.entries)
                && scanned.device_name == live.device_name,
            "The device history changed after scanning"
        );
        ensure!(
            h.entries.iter().all(|id| {
                scanned
                    .tracks
                    .get(id)
                    .zip(live.tracks.get(id))
                    .is_some_and(|(before, after)| {
                        before.title == after.title
                            && before.artist == after.artist
                            && before.mix_name == after.mix_name
                            && before.file_size == after.file_size
                            && before.duration == after.duration
                    })
            }),
            "The device track metadata changed after scanning"
        );
        let verified = resolve(db, live, h, true)?;
        ensure!(
            verified.is_some_and(|(current, _)| current == plays),
            "The device tracks changed after scanning"
        );
        live.histories.retain(|item| item.id != h.id);
        Ok(vec![])
    })?;
    saved.removed = true;
    db.set_setting_checked(&key, &serde_json::to_string(&family)?)?;
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::usb::DevTrack;
    use crate::model::Track;

    fn fixture() -> DeviceLibrary {
        let mut lib = DeviceLibrary::default();
        for n in 1..=2 {
            lib.tracks.insert(
                n,
                DevTrack {
                    id: n,
                    source: format!("/local/{n}.mp3"),
                    file_path: format!("/Contents/{n}.mp3"),
                    title: format!("Song {n}"),
                    artist: "Artist".into(),
                    ..Default::default()
                },
            );
        }
        lib.histories.push(DevHistory {
            id: 11,
            name: "HISTORY 002".into(),
            entries: vec![1, 2, 1],
        });
        lib
    }
    fn add(db: &Db, n: u32, path: &str) -> Result<i64> {
        db.insert_track(&Track {
            path: path.to_owned(),
            title: format!("Song {n}"),
            artist: "Artist".into(),
            ..Default::default()
        })
    }

    #[test]
    fn counter_unmatched_or_ambiguous_credit_cannot_remove_any_history() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Db::open(&tmp.path().join("library.db"))?;
        let lib = fixture();
        let h = &lib.histories[0];
        let key = history_key("Drive", &h.name, "/Contents/1.mp3");
        db.set_setting_checked(
            "imported_history_counts",
            &serde_json::to_string(&HashMap::from([(key, 3)]))?,
        )?;
        add(&db, 1, "/local/1.mp3")?;
        assert!(import(&db, "Drive", &lib, h)?.is_none());
        assert!(!delete_verified(&db, tmp.path(), "Drive", &lib, h)?);
        assert!(db.playlists()?.is_empty());
        add(&db, 2, "/a/copy.mp3")?;
        let duplicate = add(&db, 2, "/b/copy.mp3")?;
        assert!(import(&db, "Drive", &lib, h)?.is_none());
        db.conn
            .execute("DELETE FROM tracks WHERE id=?1", [duplicate])?;
        assert_eq!(import(&db, "Drive", &lib, h)?, Some(vec![]));
        assert!(!delete_verified(&db, tmp.path(), "Drive", &lib, h)?);
        Ok(())
    }

    #[test]
    fn different_sessions_with_the_same_name_and_first_song_have_independent_playlists(
    ) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Db::open(&tmp.path().join("library.db"))?;
        let mut lib = fixture();
        let mut other = lib.histories[0].clone();
        other.id += 1;
        lib.histories.push(other);
        let a = add(&db, 1, "/local/1.mp3")?;
        let b = add(&db, 2, "/local/2.mp3")?;
        for h in &lib.histories {
            assert_eq!(import(&db, "Drive", &lib, h)?, Some(vec![a, b, a]));
        }
        assert_eq!(
            db.playlists()?
                .iter()
                .filter(|p| p.kind == NodeKind::Playlist)
                .count(),
            2
        );
        assert_eq!(db.track(a).unwrap().play_count, 4);
        for h in &lib.histories {
            assert!(import(&db, "Drive", &lib, h)?.is_none());
        }
        Ok(())
    }

    #[test]
    fn committed_plays_keep_order_rollback_together_and_eject_only_the_verified_copy() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("usb");
        std::fs::create_dir(&root)?;
        usb::change_device(&root, |lib| {
            *lib = fixture();
            Ok(vec![])
        })?;
        let db = Db::open(&tmp.path().join("library.db"))?;
        let a = add(&db, 1, "/local/1.mp3")?;
        let b = add(&db, 2, "/local/2.mp3")?;
        let foreign = usb::read_device(&root)?;
        assert!(resolve(&db, &foreign, &foreign.histories[0], true)?.is_none());
        // Only a recordbox export carries the local source paths in device.json.
        let sources: HashMap<_, _> = fixture()
            .tracks
            .into_values()
            .map(|t| (t.file_path, t.source))
            .collect();
        std::fs::write(
            root.join(".Recordbox/device.json"),
            serde_json::to_vec(&sources)?,
        )?;
        let lib = usb::read_device(&root)?;
        let h = &lib.histories[0];
        db.conn.execute_batch("CREATE TRIGGER fail_receipt BEFORE INSERT ON settings
            WHEN NEW.key LIKE 'device_history_v1:%' BEGIN SELECT RAISE(ABORT,'simulated write failure'); END")?;
        assert!(import(&db, "Drive", &lib, h).is_err());
        assert!(db.playlists()?.is_empty());
        assert_eq!(db.track(a).unwrap().play_count, 0);
        assert!(!delete_verified(&db, &root, "Drive", &lib, h)?);
        db.conn.execute_batch("DROP TRIGGER fail_receipt")?;
        assert_eq!(import(&db, "Drive", &lib, h)?, Some(vec![a, b, a]));
        assert_eq!(db.track(a).unwrap().play_count, 2);
        assert!(import(&db, "Drive", &lib, h)?.is_none());
        let pl = db
            .playlists()?
            .into_iter()
            .find(|p| p.kind == NodeKind::Playlist)
            .unwrap()
            .id;
        assert_eq!(db.playlist_tracks(pl)?, [a, b, a]);
        db.set_playlist_tracks(pl, &[a, a, b])?;
        assert!(!delete_verified(&db, &root, "Drive", &lib, h)?);
        db.set_playlist_tracks(pl, &[a, b, a])?;
        usb::change_device(&root, |live| {
            live.histories[0].entries.push(2);
            Ok(vec![])
        })?;
        assert!(delete_verified(&db, &root, "Drive", &lib, h).is_err());
        let live = usb::read_device(&root)?;
        assert_eq!(live.histories[0].entries, [1, 2, 1, 2]);
        assert_eq!(
            import(&db, "Drive", &live, &live.histories[0])?,
            Some(vec![b])
        );
        assert!(delete_verified(
            &db,
            &root,
            "Drive",
            &live,
            &live.histories[0]
        )?);
        assert!(usb::read_device(&root)?.histories.is_empty());
        assert_eq!(db.playlist_tracks(pl)?, [a, b, a, b]);
        // The player can reuse the same name, numeric ID and first song after removal.
        usb::change_device(&root, |device| {
            device.histories = fixture().histories;
            Ok(vec![])
        })?;
        let next = usb::read_device(&root)?;
        assert!(!delete_verified(
            &db,
            &root,
            "Drive",
            &next,
            &next.histories[0]
        )?);
        assert_eq!(
            import(&db, "Drive", &next, &next.histories[0])?,
            Some(vec![a, b, a])
        );
        assert_eq!(db.playlist_tracks(pl)?, [a, b, a, b]);
        Ok(())
    }
}
