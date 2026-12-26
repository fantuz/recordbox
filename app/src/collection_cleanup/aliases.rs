//! Explicit spelling migration of the private catalogue. Audio is never opened for writing.
use super::{paths::PathInspector, store, windows_spelling_key, PathFinding, PathStatus};
use crate::db::Db;
use crate::model::{CueKind, Track};
use crate::rbimport::writeback::{reviewed_file_id, ReviewedFileId};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, types::Value, Connection, OpenFlags};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_normalization::UnicodeNormalization;

// Retain the same idle connection for data_version. No read or write
// transaction stays open while the DJ reviews the proposed changes.
pub(super) struct Review {
    db: Db,
    version: i64,
    path: PathBuf,
    identity: ReviewedFileId,
    pub groups: Vec<Group>,
    pub blocked: Vec<String>,
}

pub(super) struct Group {
    pub paths: Vec<(i64, String)>,
    pub keeper: i64,
    pub destination: String,
    pub cues: usize,
    pub plays: i64,
    pub history: i64,
    pub playlists: i64,
    pub locked: bool,
    evidence: Vec<(PathFinding, ReviewedFileId)>,
    values: Vec<Value>,
}

pub(super) struct Merged {
    pub removed: Vec<i64>,
    pub track: Track,
    pub counts: (usize, usize),
    pub hot: Vec<(f64, i32, u8)>,
    pub tags: HashSet<i64>,
}

fn key(path: &str) -> Option<String> {
    windows_spelling_key(path).or_else(|| {
        (path.starts_with('/') && !path.is_ascii() && !path.starts_with("//"))
            .then(|| path.nfc().collect())
    })
}

// Old XML imports sometimes kept the slash introducing a DOS drive in
// file://localhost/C:/... . No other prefix, case, or component is removed.
fn local_name(path: &str) -> &str {
    if windows_spelling_key(path).is_some() && !path.starts_with("//") {
        path.strip_prefix('/').unwrap_or(path)
    } else {
        path
    }
}

fn verify_file(
    paths: &[(i64, String)],
    inspect: &impl Fn(&str) -> PathFinding,
) -> Result<Vec<(PathFinding, ReviewedFileId)>> {
    let mut evidence: Vec<(PathFinding, ReviewedFileId)> = Vec::new();
    for (_, path) in paths {
        let f = inspect(local_name(path));
        ensure!(
            f.status == PathStatus::Present
                && f.local_identity.is_some()
                && f.bytes.is_some_and(|n| n > 0)
                && f.modified.is_some(),
            "Only regular, verified local Music files can be merged"
        );
        // A macOS filesystem can preserve the caller's Unicode spelling
        // even when both names refer to the same inode.
        let id = reviewed_file_id(f.local_identity.as_deref().context("Missing local file")?)?;
        if let Some((first, first_id)) = evidence.first() {
            ensure!(
                first_id == &id && first.bytes == f.bytes && first.modified == f.modified,
                "The spellings did not resolve to the same local file"
            );
        }
        evidence.push((f, id));
    }
    Ok(evidence)
}

pub(super) fn scan(library: &Path, cancelled: &AtomicBool) -> Result<Review> {
    ensure!(
        cfg!(any(windows, target_os = "macos")),
        "Review only on this system."
    );
    let path = active_path(library)?;
    let expected = reviewed_file_id(&path)?;
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA query_only=ON;")?;
    let inspector = PathInspector::current();
    let review = scan_with(Db { conn }, path, cancelled, |p| {
        inspector.inspect(p, false)
    })?;
    ensure!(
        review.identity == expected,
        "The library file changed. Scan again."
    );
    Ok(review)
}

fn active_path(library: &Path) -> Result<PathBuf> {
    let active = crate::db::data_dir_for_inspection().join("library.db");
    ensure!(
        fs::symlink_metadata(&active)?.is_file()
            && active.canonicalize()? == library.canonicalize()?,
        "The active private library changed. Scan again."
    );
    Ok(active.canonicalize()?)
}

fn scan_with(
    db: Db,
    path: PathBuf,
    cancelled: &AtomicBool,
    inspect: impl Fn(&str) -> PathFinding,
) -> Result<Review> {
    let identity = reviewed_file_id(&path)?;
    store::check_schema(&db)?;
    let version = store::data_version(&db)?;
    let mut linked = store::linked_tracks(&db)?;
    linked.0.extend(linked.1);
    let mut by_path: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
    {
        let mut s = db.conn.prepare("SELECT id,path FROM tracks ORDER BY id")?;
        let mut rows = s.query([])?;
        while let Some(row) = rows.next()? {
            ensure!(!cancelled.load(Ordering::Relaxed), "Scan cancelled");
            let path: String = row.get(1)?;
            if let Some(k) = key(&path) {
                by_path.entry(k).or_default().push((row.get(0)?, path));
            }
        }
    }
    let mut groups = Vec::new();
    let mut blocked = Vec::new();
    for (key, paths) in by_path.into_iter().filter(|(_, g)| g.len() > 1) {
        ensure!(!cancelled.load(Ordering::Relaxed), "Scan cancelled");
        match plan(&db, paths, &linked.0, &inspect) {
            Ok(g) => groups.push(g),
            Err(reason) => blocked.push(format!("{key} · {reason}")),
        }
    }
    store::check_data_version(&db, version)?;
    Ok(Review {
        db,
        version,
        path,
        identity,
        groups,
        blocked,
    })
}

// Keep analysis and any locked grid under their original ID. A second
// analysis, lock, native binding, or ambiguous hot cue needs manual review.
fn plan(
    db: &Db,
    paths: Vec<(i64, String)>,
    linked: &HashSet<i64>,
    inspect: &impl Fn(&str) -> PathFinding,
) -> Result<Group> {
    ensure!(
        paths.len() <= store::MAX_SELECTION,
        "Too many spellings to review together"
    );
    let evidence = verify_file(&paths, inspect)?;
    let destination = paths
        .iter()
        .map(|(_, p)| p)
        .find(|p| local_name(p) == p.as_str())
        .context("No usable path spelling to keep")?
        .clone();
    let mut keeper = 0;
    let mut best = None;
    let (mut analyses, mut slots, mut active, mut xml, mut tagged) =
        (0, HashSet::new(), false, 0, 0);
    let (mut history, mut playlists, mut cues, mut locked) = (0i64, 0i64, 0usize, false);
    for (id, path) in &paths {
        ensure!(
            *id > 0 && !linked.contains(id),
            "Linked native, sampler, cue bank or derived track"
        );
        let t = db.track(*id).context("Cannot read a track")?;
        ensure!(
            t.analyzed != 3 && (t.file_size == 0 || evidence[0].0.bytes == Some(t.file_size)),
            "Analysis in progress or the file size changed"
        );
        let (blocked, prepared, extra, tag, n_history, n_playlists) = db
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM native_edit_baseline WHERE track_id=?1
                UNION ALL SELECT 1 FROM match_enrichment WHERE track_id=?1
                UNION ALL SELECT 1 FROM match_enrichment_sources WHERE track_id=?1
                UNION ALL SELECT 1 FROM file_rating_history WHERE track_id=?1
                UNION ALL SELECT 1 FROM track_matches WHERE a=?1 OR b=?1),
             EXISTS(SELECT 1 FROM grids WHERE track_id=?1
                UNION ALL SELECT 1 FROM waves WHERE track_id=?1
                UNION ALL SELECT 1 FROM wave_owners WHERE track_id=?1
                UNION ALL SELECT 1 FROM wave_previews WHERE track_id=?1
                UNION ALL SELECT 1 FROM vocals WHERE track_id=?1
                UNION ALL SELECT 1 FROM peaks WHERE track_id=?1
                UNION ALL SELECT 1 FROM media_stamps WHERE track_id=?1
                UNION ALL SELECT 1 FROM settings WHERE key='phrase_edit:'||?1),
             EXISTS(SELECT 1 FROM xml_extra WHERE track_id=?1),
             EXISTS(SELECT 1 FROM tag_list WHERE track_id=?1),
             (SELECT count(*) FROM history_entries WHERE track_id=?1),
             (SELECT count(*) FROM playlist_tracks WHERE track_id=?1)",
            )?
            .query_row([id], |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, i32>(2)?,
                    row.get::<_, i32>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
        ensure!(
            !blocked,
            "Native identity, matching or rating evidence is linked to this track"
        );
        let analyzed = prepared || t.grid_locked || t.analyzed != 0;
        analyses += i32::from(analyzed);
        xml += extra;
        tagged += tag;
        ensure!(
            analyses <= 1 && xml <= 1 && tagged <= 1,
            "Competing analyses, XML records or tag-list positions"
        );
        let points = db.cues(*id)?;
        for cue in &points {
            ensure!(
                cue.kind != CueKind::Hot || slots.insert(cue.slot),
                "Conflicting hot cue slot"
            );
            ensure!(!active || !cue.active_loop, "Conflicting active loops");
            active |= cue.active_loop;
        }
        cues += points.len();
        history += n_history;
        playlists += n_playlists;
        locked |= t.grid_locked;
        let rank = (
            analyzed,
            points.len(),
            n_history,
            t.play_count,
            local_name(path) == path,
        );
        if best.is_none_or(|previous| rank > previous) {
            best = Some(rank);
            keeper = *id;
        }
    }
    let (values, plays) = merge_fields(db, &paths, keeper, &destination)?;
    Ok(Group {
        paths,
        keeper,
        destination,
        cues,
        plays,
        history,
        playlists,
        locked,
        evidence,
        values,
    })
}

fn vacant(field: &str, value: &Value) -> bool {
    match value {
        Value::Text(s) => s.is_empty(),
        Value::Integer(n) => match field {
            "key" => *n == -1,
            "autoload_hotcue" => false,
            _ => *n == 0,
        },
        Value::Real(x) => *x == 0.0 && field != "gain_db",
        _ => false,
    }
}

// Retain the exact SQLite values, including NULL gain, without a conversion
// through the display model. Refuse incompatible non-empty metadata.
fn merge_fields(
    db: &Db,
    paths: &[(i64, String)],
    keeper: i64,
    destination: &str,
) -> Result<(Vec<Value>, i64)> {
    let mut stmt = db.conn.prepare_cached(&format!(
        "SELECT {} FROM tracks WHERE id=?1",
        crate::db::TRACK_COLS
    ))?;
    let names: Vec<_> = crate::db::TRACK_COLS.split(',').collect();
    let mut fields = vec![Value::Null; names.len()];
    let mut plays = 0i64;
    for (id, _) in paths {
        let mut rows = stmt.query([id])?;
        let row = rows.next()?.context("Track disappeared")?;
        for (i, &name) in names.iter().enumerate() {
            let next = row.get::<_, Value>(i)?;
            let value = &mut fields[i];
            match name {
                "id" => *value = Value::Integer(keeper),
                "path" => *value = Value::Text(destination.into()),
                "play_count" => {
                    plays += i64::from(row.get::<_, u32>(i)?);
                    ensure!(plays <= i64::from(u32::MAX), "Play count overflow");
                    *value = Value::Integer(plays);
                }
                _ if paths.first().is_some_and(|(first, _)| first == id) => *value = next,
                _ if *value == next || vacant(name, &next) => {}
                _ if vacant(name, value) => *value = next,
                "date_added" => {
                    let (Value::Text(a), Value::Text(b)) = (value, next) else {
                        anyhow::bail!("Invalid date added");
                    };
                    if b < *a {
                        *a = b;
                    }
                }
                _ => anyhow::bail!("Different saved values for {name}"),
            }
        }
    }
    Ok((fields, plays))
}

impl Review {
    pub fn apply(
        self,
        selected: BTreeSet<usize>,
        confirmed: bool,
        phrase: &str,
    ) -> Result<(PathBuf, Vec<Merged>)> {
        ensure!(
            active_path(&self.path)? == self.path,
            "The private library changed"
        );
        let inspector = PathInspector::current();
        self.apply_with(selected, confirmed, phrase, |p| inspector.inspect(p, false))
    }

    fn apply_with(
        self,
        selected: BTreeSet<usize>,
        confirmed: bool,
        phrase: &str,
        inspect: impl Fn(&str) -> PathFinding,
    ) -> Result<(PathBuf, Vec<Merged>)> {
        let groups: Vec<_> = selected
            .iter()
            .map(|i| self.groups.get(*i).context("Unknown selection"))
            .collect::<Result<_>>()?;
        let count: usize = groups.iter().map(|g| g.paths.len()).sum();
        ensure!(
            confirmed
                && !groups.is_empty()
                && count <= store::MAX_SELECTION
                && phrase == format!("MERGE {count}"),
            "Confirm this exact selection and its local files"
        );
        let db = &self.db;
        // An extension must not silently lose a dependent row via ON DELETE CASCADE.
        ensure!(!db.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f
              WHERE m.type='table' AND f.[table]='tracks' COLLATE NOCASE AND m.name NOT IN
                ('direct_file_imports','playlist_tracks','history_entries','tag_list','track_tags',
                 'track_matches','grids','waves','wave_owners','wave_previews','cues','vocals','peaks','xml_extra',
                 'media_stamps','match_enrichment','match_enrichment_sources','native_edit_baseline',
                 'file_rating_history'))", [], |r| r.get::<_,bool>(0))?, "Unrecognized library links");
        let fields: i64 = db.conn.query_row(
            "SELECT count(*) FROM pragma_table_xinfo('tracks')",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            usize::try_from(fields)? == crate::db::TRACK_COLS.split(',').count(),
            "Unrecognized library fields"
        );
        db.conn.execute_batch("PRAGMA query_only=OFF;")?;
        store::change_with_backup(
            db,
            &self.path,
            || {
                ensure!(
                    reviewed_file_id(&self.path)? == self.identity,
                    "The library file changed. Scan again."
                );
                store::check_data_version(db, self.version)?;
                for group in &groups {
                    ensure!(
                        group.evidence == verify_file(&group.paths, &inspect)?,
                        "Source changed. Scan again."
                    );
                }
                Ok(())
            },
            store::write_cleanup_backup,
            || {
                let mut merged = Vec::new();
                for group in &groups {
                    merged.push(merge(db, group)?);
                }
                Ok(merged)
            },
        )
    }
}

fn merge(db: &Db, group: &Group) -> Result<Merged> {
    let keep = group.keeper;
    let mut removed = Vec::new();
    for &(other, _) in &group.paths {
        if other == keep {
            continue;
        }
        for table in [
            "playlist_tracks",
            "history_entries",
            "cues",
            "xml_extra",
            "tag_list",
        ] {
            db.conn.execute(
                &format!("UPDATE {table} SET track_id=?1 WHERE track_id=?2"),
                params![keep, other],
            )?;
            ensure!(
                !db.conn
                    .prepare_cached(&format!("SELECT 1 FROM {table} WHERE track_id=?1"))?
                    .exists([other])?,
                "Could not transfer {table}"
            );
        }
        db.conn.execute(
            "INSERT OR IGNORE INTO track_tags(track_id,tag_id)
            SELECT ?1,tag_id FROM track_tags WHERE track_id=?2",
            params![keep, other],
        )?;
        ensure!(
            !db.conn
                .prepare_cached(
                    "SELECT tag_id FROM track_tags WHERE track_id=?2
            EXCEPT SELECT tag_id FROM track_tags WHERE track_id=?1"
                )?
                .exists(params![keep, other])?,
            "Could not transfer My Tags"
        );
        ensure!(
            db.conn.execute("DELETE FROM tracks WHERE id=?1", [other])? == 1,
            "Could not retire redundant track #{other}"
        );
        removed.push(other);
    }
    let assignments = crate::db::TRACK_COLS
        .split(',')
        .enumerate()
        .skip(1)
        .map(|(i, name)| format!("{name}=?{}", i + 1))
        .collect::<Vec<_>>()
        .join(",");
    ensure!(
        db.conn.execute(
            &format!("UPDATE tracks SET {assignments} WHERE id=?1"),
            rusqlite::params_from_iter(&group.values)
        )? == 1,
        "Could not save the merged track"
    );
    let track = db.track(keep).context("Missing keeper after merge")?;
    ensure!(
        track.path == group.destination
            && i64::from(track.play_count) == group.plays
            && track.grid_locked == group.locked,
        "The merged track did not match the review"
    );
    let cues = db.cues(keep)?;
    ensure!(cues.len() == group.cues, "Could not retain all cue points");
    for (table, n) in [
        ("history_entries", group.history),
        ("playlist_tracks", group.playlists),
    ] {
        ensure!(
            db.conn.query_row(
                &format!("SELECT count(*) FROM {table} WHERE track_id=?1"),
                [keep],
                |r| r.get::<_, i64>(0)
            )? == n,
            "Could not retain {table} entries"
        );
    }
    let hot: Vec<_> = cues
        .iter()
        .filter(|cue| cue.kind == CueKind::Hot)
        .map(|cue| (cue.start, cue.slot, cue.color))
        .collect();
    let mut stmt = db
        .conn
        .prepare_cached("SELECT tag_id FROM track_tags WHERE track_id=?1")?;
    let tags = stmt
        .query_map([keep], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(Merged {
        removed,
        track,
        counts: (hot.len(), cues.len() - hot.len()),
        hot,
        tags,
    })
}

#[cfg(test)]
mod tests;
