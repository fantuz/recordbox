//! Existing desktop cues retain their native identity and decoder-specific seek data.
//!
//! New and moved cues follow rekordbox 7's own rows (#210): every seek field
//! comes from the time alone. `InFrame = floor(InMsec × 0.15)` (frames of
//! 1/150 s), the same for `OutFrame` on loops, MPEG fields 0, and no decoder
//! seek data. Rows that already carry decoder seek data keep it and are not
//! retimed. New rows leave unassigned properties NULL, as rekordbox 7's deck
//! cues do in the public rbox v7 demo.
use crate::model::{Cue, CueKind};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, types::ValueRef, Connection, Row};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::super::{cue_slot, desktop_cue_color};

/// Reasons shown in the write-back review. Recordbox's interface is in English.
pub(crate) mod text {
    pub const SEEK_DATA: &str = "This cue carries rekordbox decoder seek data (MPEG frame, byte offset or seek info). Moving it is held until clearing that data is shown to be safe. Move it in AlphaTheta Rekordbox, or use the collection XML route";
    pub const FILE_TYPE: &str = "rekordbox's own cue rows were not measured for this file type, so new or moved cue positions are held. Set this cue in AlphaTheta Rekordbox, or use the collection XML route";
    pub const NO_MIRROR: &str = "rekordbox has no cue list (contentCue) for this track yet, so new cue positions are held. Set any cue on it in AlphaTheta Rekordbox, import again, then write back";
    pub const NO_GRID: &str = "rekordbox has no beat grid for this track, so new or moved cue positions are held. Analyse the track in AlphaTheta Rekordbox, import again, then write back";
    pub const GRID_DIFFERS: &str = "Recordbox and rekordbox hold different beat grids for this track. New or moved cues would land on different beats. Write the beat grid first (or fix it in AlphaTheta Rekordbox), import again, then write the cues";
    pub const ACTIVE_LOOP: &str = "An active loop needs a loop end";
    pub const BEYOND_LENGTH: &str = "A cue or loop lies past the end of the track as rekordbox records it (its Length). Check the position, or set this cue in AlphaTheta Rekordbox";
    pub const SYNCED_NEW_ROWS: &str = "This library uses Cloud Library Sync. Recordbox does not create new cue rows in a synced library yet: how rekordbox numbers the cue rows it creates for other computers has not been checked (the two-PC check listed in PR #256). Moving a hot cue on its pad, names, colours and removals can still be written. Set new cues in AlphaTheta Rekordbox, or use the collection XML route";
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
struct Position {
    slot: i32,
    start: i64,
    end: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Label {
    comment: String,
    color: u8,
    active_loop: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CueView(Vec<(Position, Label)>);

impl CueView {
    /// Every cue starts before, and every loop ends at or before, `length_s` seconds: the
    /// rule the collection XML route applies to rekordbox's whole-second Length (#210).
    pub(crate) fn within_length(&self, length_s: i64) -> bool {
        let limit = length_s.saturating_mul(1000);
        self.0
            .iter()
            .all(|(p, _)| p.start < limit && p.end.is_none_or(|end| end <= limit))
    }

    pub(crate) fn summary(&self) -> String {
        if self.0.is_empty() {
            return "No cues".into();
        }
        self.0
            .iter()
            .map(|(p, label)| {
                let kind = if p.slot < 0 {
                    "Memory".into()
                } else {
                    format!("Hot {}", (b'A' + p.slot as u8) as char)
                };
                let mut time = format!("{:.3}", p.start as f64 / 1000.0);
                if let Some(end) = p.end {
                    time.push_str(&format!("–{:.3}", end as f64 / 1000.0));
                }
                let color = if p.slot < 0 {
                    crate::model::COLOR_NAMES
                        .get(label.color as usize)
                        .unwrap_or(&"Unknown color")
                        .to_string()
                } else {
                    format!("pad color {}", label.color)
                };
                let active = if label.active_loop {
                    " · active loop"
                } else {
                    ""
                };
                let name = if label.comment.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", label.comment)
                };
                format!("{kind} at {time} s{name} · {color}{active}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn finish(mut entries: Vec<(Position, Label)>) -> Result<CueView> {
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    ensure!(
        !entries.windows(2).any(|w| w[0].0 == w[1].0),
        "Two cues share the same slot and times; their identities are ambiguous"
    );
    let mut pads = HashSet::new();
    ensure!(
        entries
            .iter()
            .all(|(p, _)| p.slot < 0 || pads.insert(p.slot)),
        "Multiple hot cues occupy the same pad"
    );
    Ok(CueView(entries))
}

/// rekordbox 7.3.0 stores whole milliseconds (`CueMicrosec` was 0 in all 64,047
/// measured rows), so a local time is compared and written to the nearest one.
pub(crate) fn local(cues: &[Cue]) -> Result<CueView> {
    fn millis(sec: f64) -> Result<i64> {
        let ms = (sec * 1000.0).round();
        ensure!(
            ms.is_finite() && (0.0..u32::MAX as f64).contains(&ms),
            "Cue time is outside the range rekordbox stores"
        );
        Ok(ms as i64)
    }
    let mut entries = Vec::with_capacity(cues.len());
    for cue in cues {
        let slot = if cue.kind == CueKind::Memory {
            -1
        } else {
            ensure!((0..16).contains(&cue.slot), "Unknown hot cue slot");
            cue.slot
        };
        let start = millis(cue.start)?;
        let end = cue.end.map(millis).transpose()?;
        ensure!(end.is_none_or(|e| e > start), "Invalid local loop end");
        entries.push((
            Position { slot, start, end },
            Label {
                comment: cue.comment.clone(),
                color: cue.color,
                active_loop: cue.active_loop,
            },
        ));
    }
    finish(entries)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct NativeCue {
    id: String,
    position: Position,
    label: Label,
    /// Decoder seek data, or frames that do not follow the time alone.
    seek: bool,
}

/// rekordbox's cue frame: 1/150 s, floored. Equal to `floor(ms × 0.15)` in
/// floating point for every time up to 30,000,000 ms (checked exhaustively).
pub(crate) fn frame(ms: i64) -> i64 {
    ms * 3 / 20
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Mirror {
    id: String,
    stamp: String,
    entries: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NativeCues {
    identity: String,
    cues: Vec<NativeCue>,
    mirror: Option<Mirror>,
    view: CueView,
}

impl NativeCues {
    pub(crate) fn view(&self) -> CueView {
        self.view.clone()
    }
    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }
    pub(crate) fn has_mirror(&self) -> bool {
        self.mirror.is_some()
    }
    pub(crate) fn guard(&self) -> String {
        let cache_revision = self
            .mirror
            .as_ref()
            .map_or("none", |cache| cache.stamp.as_str());
        format!("{}/{}", self.identity, cache_revision)
    }
}

// Length and SQLite storage class delimit each value. Hashing full rows also detects
// a changed UUID, a different seek record or an edit which did not update its USN.
fn hash_row(hash: &mut Sha256, row: &Row<'_>) -> Result<()> {
    for i in 0..row.as_ref().column_count() {
        let value = row.get_ref(i)?;
        let num;
        let (tag, bytes): (u8, &[u8]) = match value {
            ValueRef::Null => (0, &[]),
            ValueRef::Integer(n) => {
                num = n.to_be_bytes();
                (1, &num)
            }
            ValueRef::Real(n) => {
                num = n.to_be_bytes();
                (2, &num)
            }
            ValueRef::Text(s) => (3, s),
            ValueRef::Blob(b) => (4, b),
        };
        hash.update([tag]);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    Ok(())
}

pub(crate) fn identities(c: &Connection) -> Result<HashMap<String, String>> {
    // Import scans the native table once. There is no need to open per-track
    // analysis files or deserialize every native JSON cache for an inbound sync.
    let mut q =
        c.prepare("SELECT * FROM djmdCue WHERE rb_local_deleted=0 ORDER BY ContentID, ID")?;
    let mut rows = q.query([])?;
    let mut hashes: HashMap<String, Sha256> = HashMap::new();
    while let Some(row) = rows.next()? {
        hash_row(hashes.entry(row.get("ContentID")?).or_default(), row)?;
    }
    Ok(hashes
        .into_iter()
        .map(|(id, hash)| (id, crate::digest_hex::hex_lower(&hash.finalize())))
        .collect())
}

fn optional_column<'a>(row: &'a Row<'_>, name: &str) -> Result<ValueRef<'a>> {
    Ok(if row.as_ref().column_index(name).is_ok() {
        row.get_ref(name)?
    } else {
        ValueRef::Null
    })
}

fn json_column(row: &Row<'_>, name: &str) -> Result<Value> {
    Ok(match row.get_ref(name)? {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) => n.into(),
        ValueRef::Text(b) => std::str::from_utf8(b)?.into(),
        _ => bail!("Unsupported native cue value for {name}"),
    })
}

fn check_hot_cue_banks(c: &Connection, id: &str) -> Result<()> {
    let exists = |table: &str| -> rusqlite::Result<bool> {
        c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=? COLLATE NOCASE)", [table], |r| r.get(0))
    };
    if exists("djmdSongHotCueBanklist")? {
        let linked: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM djmdSongHotCueBanklist WHERE rb_local_deleted=0 AND
             (ContentID=?1 OR CueID IN (SELECT ID FROM djmdCue WHERE ContentID=?1 AND rb_local_deleted=0)))",
            [id], |r| r.get(0))?;
        ensure!(
            !linked,
            "A native hot cue bank uses this track; its linked cues need a coordinated update"
        );
    }
    if exists("hotCueBanklistCue")? {
        let linked: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM hotCueBanklistCue b, json_each(b.Cues) j WHERE b.rb_local_deleted=0 AND
              (json_type(b.Cues)!='array' OR j.type!='object'
               OR (json_extract(j.value,'$.ContentID') IS NULL AND json_extract(j.value,'$.CueID') IS NULL)
               OR CAST(json_extract(j.value,'$.ContentID') AS TEXT)=?1
               OR CAST(json_extract(j.value,'$.CueID') AS TEXT) IN
                    (SELECT ID FROM djmdCue WHERE ContentID=?1 AND rb_local_deleted=0)))", [id], |r| r.get(0))?;
        ensure!(
            !linked,
            "A hot cue bank mirror requires review before editing this track"
        );
    }
    Ok(())
}

pub(crate) fn read(c: &Connection, id: &str) -> Result<NativeCues> {
    check_hot_cue_banks(c, id)?;
    let mut caches =
        c.prepare("SELECT * FROM contentCue WHERE ContentID=? AND rb_local_deleted=0")?;
    for field in ["rb_local_usn", "rb_local_synced", "updated_at"] {
        caches
            .column_index(field)
            .with_context(|| format!("Unsupported contentCue schema: missing {field}"))?;
    }
    let mut cache_rows = caches.query([id])?;
    let mirror = if let Some(row) = cache_rows.next()? {
        let encoded: String = row.get("Cues")?;
        let entries: Vec<Value> =
            serde_json::from_str(&encoded).context("Unsupported native contentCue JSON")?;
        let duplicate_keys: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM json_tree(?) WHERE typeof(key)='text'
             GROUP BY parent,key HAVING count(*)>1)",
            [&encoded],
            |r| r.get(0),
        )?;
        ensure!(
            !duplicate_keys,
            "The native cue mirror contains duplicate JSON keys"
        );

        ensure!(
            row.get::<_, i64>("rb_cue_count")? == entries.len() as i64,
            "Native cue mirror count differs"
        );
        let mut stamp = Sha256::new();
        hash_row(&mut stamp, row)?;
        let cache = Mirror {
            id: row.get("ID")?,
            stamp: crate::digest_hex::hex_lower(&stamp.finalize()),
            entries,
        };
        ensure!(!cache.id.is_empty(), "Missing native cue mirror identity");
        ensure!(
            cache_rows.next()?.is_none(),
            "Multiple active contentCue mirrors for the track"
        );
        Some(cache)
    } else {
        None
    };
    let mut cached = HashMap::new();
    if let Some(m) = &mirror {
        for entry in &m.entries {
            let cue_id = entry
                .get("ID")
                .and_then(Value::as_str)
                .context("Unrecognized cue mirror identity")?;
            ensure!(
                cached.insert(cue_id, entry).is_none(),
                "Duplicate cue identity in native mirror"
            );
        }
    }
    let mut q =
        c.prepare("SELECT * FROM djmdCue WHERE ContentID=? AND rb_local_deleted=0 ORDER BY ID")?;
    for field in ["rb_local_usn", "rb_local_synced", "updated_at"] {
        q.column_index(field)
            .with_context(|| format!("Unsupported djmdCue schema: missing {field}"))?;
    }
    let owner: Option<String> = if q.column_index("ContentUUID").is_ok() {
        c.query_row(
            "SELECT UUID FROM djmdContent WHERE ID=? AND rb_local_deleted=0",
            [id],
            |r| r.get(0),
        )?
    } else {
        None
    };
    let mut rows = q.query([id])?;
    let mut cues = Vec::new();
    let mut digest = Sha256::new();
    while let Some(row) = rows.next()? {
        hash_row(&mut digest, row)?;
        let cue_id: String = row.get("ID")?;
        if let Some(owner) = &owner {
            if let Some(uuid) = row.get::<_, Option<String>>("ContentUUID")? {
                ensure!(
                    uuid == *owner,
                    "Cue belongs to a different native track UUID"
                );
            }
        }
        let entry = cached
            .remove(cue_id.as_str())
            .context("Native cue has no matching active contentCue mirror entry")?;
        // Keep mirror-only data and serialized order intact. Reject divergent native
        // identities/geometry and metadata instead of regenerating an unfamiliar mirror.
        for field in [
            "UUID",
            "ContentID",
            "Kind",
            "InMsec",
            "OutMsec",
            "ActiveLoop",
            "Comment",
            "Color",
            "ColorTableIndex",
        ] {
            let native = json_column(row, field)?;
            let agrees = match entry.get(field) {
                Some(cached) => cached == &native,
                // Genuine rekordbox 7 omits unassigned cue properties from the cache.
                None => match field {
                    "Comment" => native.is_null() || native.as_str() == Some(""),
                    "ActiveLoop" | "ColorTableIndex" => {
                        native.is_null() || native.as_i64() == Some(0)
                    }
                    _ => false,
                },
            };
            ensure!(agrees, "Cue mirror differs for {field}");
        }
        for field in [
            "ContentUUID",
            "InFrame",
            "OutFrame",
            "InMpegFrame",
            "OutMpegFrame",
            "InMpegAbs",
            "OutMpegAbs",
            "InPointSeekInfo",
            "OutPointSeekInfo",
            "BeatLoopSize",
            "CueMicrosec",
        ] {
            if let Some(value) = entry.get(field) {
                ensure!(
                    value == &json_column(row, field)?,
                    "Cue mirror has different {field}"
                );
            }
        }
        let uuid: String = row.get("UUID")?;
        ensure!(
            !cue_id.is_empty() && !uuid.is_empty(),
            "Missing native cue identity"
        );
        let kind: i64 = row.get("Kind")?;
        ensure!(
            (0..=17).contains(&kind),
            "Unrecognized native cue kind {kind}"
        );
        let slot = cue_slot(kind);
        let start: i64 = row.get("InMsec")?;
        ensure!(
            (0..u32::MAX as i64).contains(&start),
            "Invalid native cue position"
        );
        let end = row.get::<_, Option<i64>>("OutMsec")?.filter(|e| *e > start);
        ensure!(
            end.is_none_or(|ms| ms < i64::from(u32::MAX)),
            "Invalid native loop end"
        );
        let active = row.get::<_, Option<i64>>("ActiveLoop")?.unwrap_or(0);
        ensure!(
            (0..=1).contains(&active),
            "Unsupported native active-loop flag"
        );
        let color = desktop_cue_color(
            slot,
            end.is_some(),
            row.get("Color")?,
            row.get("ColorTableIndex")?,
            true,
        );
        let column = |name: &str| optional_column(row, name);
        let mut seek = false;
        for name in [
            "InMpegFrame",
            "InMpegAbs",
            "OutMpegFrame",
            "OutMpegAbs",
            "CueMicrosec",
        ] {
            seek |= !matches!(column(name)?, ValueRef::Null | ValueRef::Integer(0));
        }
        for name in ["InPointSeekInfo", "OutPointSeekInfo"] {
            seek |= !matches!(column(name)?, ValueRef::Null | ValueRef::Text(b""));
        }
        let derived = |name: &str, ms: Option<i64>| -> Result<bool> {
            Ok(match column(name)? {
                ValueRef::Null => true,
                ValueRef::Integer(n) => n == ms.map_or(0, frame),
                _ => false,
            })
        };
        seek |= !derived("InFrame", Some(start))? || !derived("OutFrame", end)?;
        cues.push(NativeCue {
            seek,
            id: cue_id,
            position: Position {
                slot: slot.unwrap_or(-1),
                start,
                end,
            },
            label: Label {
                comment: row.get::<_, Option<String>>("Comment")?.unwrap_or_default(),
                color,
                active_loop: active != 0,
            },
        });
    }
    ensure!(
        cached.is_empty(),
        "The native mirror contains additional cues"
    );
    let view = finish(
        cues.iter()
            .map(|cue| (cue.position.clone(), cue.label.clone()))
            .collect(),
    )?;
    Ok(NativeCues {
        identity: crate::digest_hex::hex_lower(&digest.finalize()),
        cues,
        mirror,
        view,
    })
}

#[derive(Debug)]
struct Edit {
    id: String,
    hot: bool,
    comment: Option<String>,
    memory_color: Option<i64>,
    hot_palette: Option<i64>,
    kind: Option<i64>,
    remove: bool,
    /// New start and end for a cue that keeps its native identity.
    retime: Option<Position>,
}

#[derive(Debug)]
pub(crate) struct CuePatch {
    edits: Vec<Edit>,
    creates: Vec<(Position, Label)>,
    desired: CueView,
}

impl CuePatch {
    /// Creates cues or moves an existing cue's start or end.
    pub(crate) fn changes_timing(&self) -> bool {
        !self.creates.is_empty() || self.edits.iter().any(|e| e.retime.is_some())
    }
    fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.creates.is_empty()
    }
    /// Inserts new djmdCue rows (a new cue, or a changed memory cue replaced).
    pub(crate) fn creates_rows(&self) -> bool {
        !self.creates.is_empty()
    }
}

fn native_kind(slot: i32) -> i64 {
    // Kind 4 is unused: hot cues A–C are 1–3, D onwards 5 and up (see cue_slot).
    match slot {
        s if s < 0 => 0,
        s if s < 3 => i64::from(s + 1),
        s => i64::from(s + 2),
    }
}

fn check_comment(comment: &str) -> Result<()> {
    ensure!(
        !comment.contains('\0') && comment.encode_utf16().count() <= 255,
        "Cue comments must fit in 255 UTF-16 units and contain no NUL"
    );
    Ok(())
}

/// Native (Color, ColorTableIndex) for a Recordbox color.
fn native_color(slot: i32, color: u8) -> Result<(i64, i64)> {
    if slot < 0 {
        ensure!(color <= 8, "Unknown memory cue color");
        Ok((if color == 0 { -1 } else { i64::from(color - 1) }, 0))
    } else {
        ensure!((1..=64).contains(&color), "Unknown hot cue palette index");
        Ok((-1, i64::from(color)))
    }
}

pub(crate) fn plan(current: &NativeCues, desired: &CueView) -> Result<CuePatch> {
    let desired_labels: BTreeMap<_, _> = desired.0.iter().map(|(p, label)| (p, label)).collect();
    let existing: HashSet<_> = current.cues.iter().map(|cue| &cue.position).collect();
    let mut unmatched: BTreeMap<_, _> = desired_labels
        .iter()
        .filter(|(p, _)| !existing.contains(**p))
        .map(|(&p, &l)| (p, l))
        .collect();
    let mut edits = Vec::new();
    let mut orphans = Vec::new();
    for cue in &current.cues {
        let mut edit = Edit {
            id: cue.id.clone(),
            hot: cue.position.slot >= 0,
            comment: None,
            memory_color: None,
            hot_palette: None,
            kind: None,
            remove: false,
            retime: None,
        };
        let mut target = desired_labels.get(&cue.position).copied();
        if target.is_none() && cue.position.slot >= 0 {
            // Moving a pad without retiming it preserves its exact native seek fields.
            // Require a unique source and destination at this loop/point geometry.
            let same_geometry = |p: &Position| {
                p.slot >= 0 && p.start == cue.position.start && p.end == cue.position.end
            };
            let mut destinations = unmatched.keys().copied().filter(|p| same_geometry(p));
            if let Some(to) = destinations.next() {
                ensure!(
                    destinations.next().is_none()
                        && current
                            .cues
                            .iter()
                            .filter(|c| !desired_labels.contains_key(&c.position)
                                && same_geometry(&c.position))
                            .count()
                            == 1,
                    "Multiple hot cues share the proposed pad's position"
                );
                edit.kind = Some(native_kind(to.slot));
                target = unmatched.remove(to);
            }
        }
        match target {
            Some(label) => label_edit(&mut edit, cue, label)?,
            None => {
                orphans.push((cue, edit));
                continue;
            }
        }
        if edit.kind.is_some()
            || edit.comment.is_some()
            || edit.memory_color.is_some()
            || edit.hot_palette.is_some()
        {
            edits.push(edit);
        }
    }
    // A hot cue that stays on its pad at a new time is a retime of the same row.
    // A memory cue has no pad to identify it, so a changed one is removed and a
    // new one created: seek data or an active-loop flag on the old row then
    // holds nothing.
    let mut seek_memory_removed = false;
    for (cue, mut edit) in orphans {
        let to = if cue.position.slot >= 0 {
            unmatched
                .keys()
                .copied()
                .find(|p| p.slot == cue.position.slot)
        } else {
            None
        };
        match to {
            Some(to) => {
                ensure!(!cue.seek, text::SEEK_DATA);
                ensure!(
                    !cue.label.active_loop || to.end.is_some(),
                    text::ACTIVE_LOOP
                );
                let label = unmatched
                    .remove(to)
                    .context("Retime destination disappeared")?;
                edit.retime = Some(to.clone());
                label_edit(&mut edit, cue, label)?;
            }
            None => {
                seek_memory_removed |= cue.seek && cue.position.slot < 0;
                edit.remove = true;
            }
        }
        edits.push(edit);
    }
    // Replacing a memory cue that carries decoder seek data would drop that data,
    // which a hot cue's move on its pad never does; hold it the same way. Only
    // removing it stays possible, as before.
    ensure!(
        !(seek_memory_removed && unmatched.keys().any(|p| p.slot < 0)),
        text::SEEK_DATA
    );
    let mut creates = Vec::with_capacity(unmatched.len());
    for (position, label) in unmatched {
        check_comment(&label.comment)?;
        native_color(position.slot, label.color)?;
        ensure!(
            !label.active_loop || position.end.is_some(),
            text::ACTIVE_LOOP
        );
        creates.push((position.clone(), label.clone()));
    }
    Ok(CuePatch {
        edits,
        creates,
        desired: desired.clone(),
    })
}

fn label_edit(edit: &mut Edit, cue: &NativeCue, label: &Label) -> Result<()> {
    if label == &cue.label && edit.kind.is_none() {
        return Ok(());
    }
    ensure!(
        label.active_loop == cue.label.active_loop,
        "Changing an active loop needs native timing metadata"
    );
    if label.comment != cue.label.comment {
        check_comment(&label.comment)?;
        edit.comment = Some(label.comment.clone());
    }
    if label.color != cue.label.color || edit.kind.is_some() {
        let (color, palette) = native_color(cue.position.slot, label.color)?;
        if cue.position.slot < 0 {
            edit.memory_color = Some(color);
        } else {
            edit.hot_palette = Some(palette);
        }
    }
    Ok(())
}

/// Framing and section extents are checked by the shared bounded reader. Inspect
/// every cue list, including repeated lists and cue data under newer suffixes.
fn check_cue_sections(bytes: &[u8], ext: &str, patch: &CuePatch) -> Result<()> {
    let mut pos = 28;
    while pos < bytes.len() {
        let rest = &bytes[pos..];
        let header = u32::from_be_bytes(rest[4..8].try_into()?) as usize;
        let total = u32::from_be_bytes(rest[8..12].try_into()?) as usize;
        let section = &rest[..total];
        match &section[..4] {
            b"PCO2" | b"PCOB" => {
                let extended = &section[..4] == b"PCO2";
                let expected = if extended { 20 } else { 24 };
                ensure!(header == expected, "Unrecognized cue-list header in {ext}");
                let group = u32::from_be_bytes(section[12..16].try_into()?);
                ensure!(group <= 1, "Unrecognized cue group in {ext}");
                let hot = group == 1;
                let count_at = if extended { 16 } else { 18 };
                let count =
                    u16::from_be_bytes(section[count_at..count_at + 2].try_into()?) as usize;
                let affected = patch.edits.iter().any(|edit| {
                    edit.hot == hot
                        && (extended || edit.remove || edit.kind.is_some() || edit.retime.is_some())
                }) || patch.creates.iter().any(|(p, _)| (p.slot >= 0) == hot);
                ensure!(count == 0 || !affected, "{ext} already mirrors this group's cue data; this change requires coordinated cue-list writes");
                let mut entries = &section[header..];
                for _ in 0..count {
                    ensure!(entries.len() >= 12, "Truncated cue entry in {ext}");
                    let len = u32::from_be_bytes(entries[8..12].try_into()?) as usize;
                    let head = u32::from_be_bytes(entries[4..8].try_into()?);
                    ensure!(len <= entries.len(), "Truncated cue data in {ext}");
                    let e = &entries[..len];
                    if extended {
                        ensure!(
                            len >= 44 && &e[..4] == b"PCP2" && head == 16 && matches!(e[16], 1 | 2),
                            "Unrecognized extended cue revision in {ext}"
                        );
                        let n = u32::from_be_bytes(e[40..44].try_into()?) as usize;
                        ensure!(
                            n % 2 == 0
                                && n <= len - 44
                                && matches!(len - n, 44 | 48 | 88)
                                && (n == 0 || e[44 + n - 2..44 + n] == [0, 0]),
                            "Unsupported extended cue payload in {ext}"
                        );
                    } else {
                        ensure!(
                            len == 56 && &e[..4] == b"PCPT" && head == 28 && matches!(e[28], 1 | 2),
                            "Unrecognized legacy cue revision in {ext}"
                        );
                    }
                    let pad = u32::from_be_bytes(e[12..16].try_into()?);
                    ensure!(
                        if hot {
                            (1..=16).contains(&pad)
                        } else {
                            pad == 0
                        },
                        "Cue entry disagrees with its group in {ext}"
                    );
                    entries = &entries[len..];
                }
                ensure!(
                    entries.is_empty(),
                    "Declared cue count disagrees with {ext} contents"
                );
            }
            b"PPTH" | b"PVBR" | b"PVB2" | b"PQTZ" | b"PQT2" | b"PWAV" | b"PWV2" | b"PWV3"
            | b"PWV4" | b"PWV5" | b"PWV6" | b"PWV7" | b"PWVC" | b"PVDI" | b"PSSI" => {}
            tag => bail!(
                "Unrecognized analysis section {} in {ext}; cue dependencies are unknown",
                String::from_utf8_lossy(tag)
            ),
        }
        pos += total;
    }
    Ok(())
}

pub(crate) fn check_sidecars(
    share: &Path,
    analysis_path: &str,
    owner: &str,
    registered_embedding: Option<[u8; 32]>,
    patch: &CuePatch,
) -> Result<()> {
    if patch.is_empty() || analysis_path.is_empty() {
        return Ok(());
    }
    for ext in ["DAT", "EXT", "2EX"] {
        if let Some(data) = super::grid::read_sidecar(share, analysis_path, ext)? {
            check_cue_sections(&data, ext, patch)?;
        } else {
            ensure!(
                ext != "DAT",
                "The registered desktop analysis file is missing"
            );
        }
    }
    for companion in super::grid::additional_sidecars(share, analysis_path)? {
        if companion.is_embedding {
            match super::embedding::owner(&companion.bytes) {
                Some(super::embedding::Owner::Track(id)) => ensure!(
                    id == owner.as_bytes(),
                    "Native .3EX embedding belongs to another track"
                ),
                Some(super::embedding::Owner::Unassigned) => {
                    ensure!(registered_embedding == Some(Sha256::digest(&companion.bytes).into()),
                        "The .3EX embedding has no track ID; cue edits need a uniquely owned native registration with matching file size and checksum");
                    ensure!(patch.edits.iter().all(|e| !e.remove && e.kind.is_none() && e.retime.is_none())
                            && patch.creates.is_empty(),
                        "An unassigned .3EX embedding with a verified registration supports cue labels and colors only");
                }
                None => bail!("Unrecognized .3EX embedding"),
            }
        } else {
            check_cue_sections(&companion.bytes, &companion.extension, patch)?;
        }
    }
    Ok(())
}

/// Time and frame columns of a new or moved cue, derived from the time alone.
fn timing_values(p: &Position) -> [(&'static str, i64); 4] {
    let (out, out_frame) = p.end.map_or((-1, 0), |end| (end, frame(end)));
    [
        ("InMsec", p.start),
        ("InFrame", frame(p.start)),
        ("OutMsec", out),
        ("OutFrame", out_frame),
    ]
}

/// A random version 4 UUID in lower-case hex, as rekordbox's rows show them.
fn uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A random decimal ID across the full 32-bit range, as rekordbox's own cue
/// rows show them (the public v7 demo has IDs above 2^31). It must be unused by
/// any djmdCue row, tombstones included, and at least 100.
fn unused_cue_id(c: &Connection, taken: &mut HashSet<String>) -> Result<String> {
    let mut exists = c.prepare_cached("SELECT EXISTS(SELECT 1 FROM djmdCue WHERE ID=?)")?;
    for _ in 0..1000 {
        let n = rand::random::<u32>();
        let id = n.to_string();
        if n < 100 || taken.contains(&id) || exists.query_row([&id], |r| r.get::<_, bool>(0))? {
            continue;
        }
        taken.insert(id.clone());
        return Ok(id);
    }
    bail!("Could not find an unused native cue ID")
}

/// The contentCue properties of a cue rekordbox 7 created in a deck, in its
/// order (public rbox v7 demo). Comment, ActiveLoop and ColorTableIndex appear
/// only when assigned.
const SPARSE_MIRROR_KEYS: [&str; 19] = [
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
    "ActiveLoop",
    "Comment",
    "UUID",
    "created_at",
    "updated_at",
];

/// A new djmdCue row shaped like the ones rekordbox 7 creates in a deck (public
/// rbox v7 demo): unassigned Comment, ActiveLoop, ColorTableIndex, BeatLoopSize,
/// CueMicrosec, seek strings and rb_local_usn are NULL; a memory cue without a
/// colour has Color -1; a hot cue keeps its colour in ColorTableIndex only.
fn new_row(
    cue_id: &str,
    content: &str,
    owner: Option<&str>,
    p: &Position,
    label: &Label,
    timestamp: &str,
) -> Result<Vec<(&'static str, rusqlite::types::Value)>> {
    use rusqlite::types::Value as V;
    let (color, palette) = if p.slot < 0 {
        ensure!(label.color <= 8, "Unknown memory cue color");
        (
            if label.color == 0 {
                -1
            } else {
                i64::from(label.color - 1)
            },
            None,
        )
    } else {
        ensure!(
            (1..=64).contains(&label.color),
            "Unknown hot cue palette index"
        );
        // Recordbox shows an unassigned rekordbox pad in its import default.
        let unassigned = label.color == crate::model::imported_hotcue_fallback(p.end.is_some());
        (-1, (!unassigned).then_some(i64::from(label.color)))
    };
    let mut row = vec![
        ("ID", V::Text(cue_id.into())),
        ("UUID", V::Text(uuid_v4())),
        ("ContentID", V::Text(content.into())),
    ];
    if let Some(owner) = owner {
        row.push(("ContentUUID", V::Text(owner.into())));
    }
    for (name, value) in timing_values(p) {
        row.push((name, V::Integer(value)));
    }
    let null_or = |v: Option<V>| v.unwrap_or(V::Null);
    row.extend([
        ("InMpegFrame", V::Integer(0)),
        ("InMpegAbs", V::Integer(0)),
        ("OutMpegFrame", V::Integer(0)),
        ("OutMpegAbs", V::Integer(0)),
        ("Kind", V::Integer(native_kind(p.slot))),
        ("Color", V::Integer(color)),
        ("ColorTableIndex", null_or(palette.map(V::Integer))),
        (
            "ActiveLoop",
            null_or(label.active_loop.then_some(V::Integer(1))),
        ),
        (
            "Comment",
            null_or((!label.comment.is_empty()).then(|| V::Text(label.comment.clone()))),
        ),
        ("BeatLoopSize", V::Null),
        ("CueMicrosec", V::Null),
        ("InPointSeekInfo", V::Null),
        ("OutPointSeekInfo", V::Null),
        ("rb_data_status", V::Integer(0)),
        ("rb_local_data_status", V::Integer(0)),
        ("rb_local_deleted", V::Integer(0)),
        ("rb_local_synced", V::Integer(0)),
        ("rb_local_usn", V::Null),
        ("created_at", V::Text(timestamp.into())),
        ("updated_at", V::Text(timestamp.into())),
    ]);
    Ok(row)
}

/// The contentCue entry for a new row, as JSON text with rekordbox's key order.
/// With the track's existing entries as a template it carries their
/// properties; without one, the sparse set rekordbox writes for a deck cue.
/// Either way an assigned Comment, ActiveLoop or ColorTableIndex is included
/// and NULL values are left out, as rekordbox omits unassigned properties.
fn mirror_entry(
    row: &[(&'static str, rusqlite::types::Value)],
    template: Option<&Map<String, Value>>,
    timestamp: &str,
) -> Result<String> {
    use rusqlite::types::Value as V;
    let iso = template.and_then(|t| t.get("updated_at")).is_none_or(|v| {
        v.as_str()
            .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
    });
    let value = |name: &str| row.iter().find(|(n, _)| *n == name).map(|(_, v)| v);
    let mut keys: Vec<&str> = SPARSE_MIRROR_KEYS.to_vec();
    if let Some(template) = template {
        let mut extra: Vec<&str> = row
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| template.contains_key(*n) && !keys.contains(n))
            .collect();
        keys.retain(|n| {
            template.contains_key(*n) || matches!(*n, "Comment" | "ActiveLoop" | "ColorTableIndex")
        });
        keys.append(&mut extra);
    }
    let mut parts = Vec::new();
    for name in keys {
        let json: Value = match value(name) {
            None | Some(V::Null) => continue,
            Some(V::Text(_)) if iso && matches!(name, "created_at" | "updated_at") => {
                chrono::DateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S%.f %:z")?
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
                    .into()
            }
            Some(V::Text(s)) => s.as_str().into(),
            Some(V::Integer(n)) => (*n).into(),
            Some(_) => continue,
        };
        parts.push(format!(
            "{}:{}",
            serde_json::to_string(name)?,
            serde_json::to_string(&json)?
        ));
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

/// Checked during review before any recovery copy, then under the writer lock before mutation.
pub(crate) fn check_cue_revision(current: rusqlite::types::Value) -> Result<()> {
    next_cue_revision(current).map(|_| ())
}

/// `CueUpdated` advances from the track's current value and keeps its storage
/// class; rekordbox 7 stores it as text ('3', '9' in the public demo) or NULL.
fn next_cue_revision(current: rusqlite::types::Value) -> Result<rusqlite::types::Value> {
    use rusqlite::types::Value as V;
    Ok(match current {
        V::Null => V::Text("1".into()),
        V::Integer(n) => V::Integer(n.checked_add(1).context("CueUpdated overflow")?),
        V::Text(s) => {
            let n: i64 = s
                .trim()
                .parse()
                .context("Unrecognized native CueUpdated value")?;
            V::Text(n.checked_add(1).context("CueUpdated overflow")?.to_string())
        }
        _ => bail!("Unrecognized native CueUpdated value"),
    })
}

fn next(usn: &mut i64) -> Result<i64> {
    *usn = usn
        .checked_add(1)
        .context("Native update counter overflow")?;
    Ok(*usn)
}

pub(crate) fn apply(
    c: &Connection,
    id: &str,
    baseline: &NativeCues,
    patch: &CuePatch,
    usn: &mut i64,
    timestamp: &str,
) -> Result<()> {
    ensure!(
        !c.is_autocommit(),
        "Cue writes require the native write transaction"
    );
    ensure!(
        &read(c, id)? == baseline,
        "Native cues changed since preview"
    );
    if patch.is_empty() {
        return Ok(());
    }
    let mirror = baseline.mirror.as_ref().context("No native cue mirror")?;
    let mut entries: Vec<_> = mirror.entries.iter().collect();
    let mut encoded: String = c.query_row(
        "SELECT Cues FROM contentCue WHERE ID=? AND ContentID=?",
        params![mirror.id, id],
        |r| r.get(0),
    )?;
    let columns: HashSet<String> = c
        .prepare("SELECT * FROM djmdCue LIMIT 0")?
        .column_names()
        .map(str::to_owned)
        .collect();
    for edit in &patch.edits {
        let revision = next(usn)?;
        let n = c.execute("UPDATE djmdCue SET Comment=coalesce(?1,Comment), Color=coalesce(?2,Color),
            ColorTableIndex=coalesce(?3,ColorTableIndex), Kind=coalesce(?4,Kind), rb_local_deleted=?5, rb_local_usn=?6, updated_at=?7, rb_local_synced=0
            WHERE ContentID=?8 AND ID=?9 AND rb_local_deleted=0",
            params![edit.comment, edit.memory_color, edit.hot_palette, edit.kind, edit.remove, revision, timestamp, id, edit.id])?;
        ensure!(n == 1, "Native cue identity disappeared");
        let timing = edit.retime.as_ref().map(timing_values);
        if let Some(values) = &timing {
            let set: Vec<_> = values
                .iter()
                .filter(|(name, _)| columns.contains(*name))
                .collect();
            let sql = format!(
                "UPDATE djmdCue SET {} WHERE ContentID=? AND ID=? AND rb_local_deleted=0",
                set.iter()
                    .map(|(name, _)| format!("{name}=?"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            // A loop's beat length no longer describes the moved cue; rekordbox
            // leaves it unset on cues it creates.
            let sql = if columns.contains("BeatLoopSize") {
                sql.replacen(" WHERE ", ",BeatLoopSize=NULL WHERE ", 1)
            } else {
                sql
            };
            let mut bound: Vec<&dyn rusqlite::ToSql> =
                set.iter().map(|(_, v)| v as &dyn rusqlite::ToSql).collect();
            bound.push(&id);
            bound.push(&edit.id);
            ensure!(
                c.execute(&sql, bound.as_slice())? == 1,
                "Native cue identity disappeared"
            );
        }
        let i = entries
            .iter()
            .position(|e| e["ID"].as_str() == Some(edit.id.as_str()))
            .context("Native cue mirror identity disappeared")?;
        let pointer = format!("$[{i}]");
        if edit.remove {
            encoded = c.query_row(
                "SELECT json_remove(?1, ?2)",
                params![encoded, pointer],
                |r| r.get(0),
            )?;
            entries.remove(i);
        } else {
            // Patch only known properties of the stored object. SQLite keeps untouched
            // JSON number tokens (including vendor values outside Rust's u64 range).
            let mut fields = Map::new();
            if let Some(v) = &edit.comment {
                fields.insert("Comment".into(), v.as_str().into());
            }
            if let Some(v) = edit.memory_color {
                fields.insert("Color".into(), v.into());
            }
            if let Some(v) = edit.kind {
                fields.insert("Kind".into(), v.into());
            }
            if let Some(v) = edit.hot_palette {
                fields.insert("ColorTableIndex".into(), v.into());
            }
            let original = entries[i];
            for (name, value) in timing.iter().flatten() {
                // The mirror carries times always and frames where rekordbox wrote them.
                if matches!(*name, "InMsec" | "OutMsec") || original.get(*name).is_some() {
                    fields.insert((*name).into(), (*value).into());
                }
            }
            if timing.is_some() && original.get("BeatLoopSize").is_some() {
                // A JSON merge patch with null removes the property; rekordbox
                // omits unset properties from the mirror.
                fields.insert("BeatLoopSize".into(), Value::Null);
            }
            if original.get("rb_local_usn").is_some() {
                fields.insert("rb_local_usn".into(), revision.into());
            }
            if original.get("rb_local_synced").is_some() {
                fields.insert("rb_local_synced".into(), 0.into());
            }
            if let Some(previous) = original.get("updated_at") {
                // Native v7 serializes ISO 8601 in JSON, while its DB column includes spaces.
                let value = if previous
                    .as_str()
                    .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
                {
                    chrono::DateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S%.f %:z")?
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, false)
                } else {
                    timestamp.to_owned()
                };
                fields.insert("updated_at".into(), value.into());
            }
            encoded = c.query_row(
                "SELECT json_set(?1,?2,json_patch(json_extract(?1,?2),?3))",
                params![encoded, pointer, serde_json::to_string(&fields)?],
                |r| r.get(0),
            )?;
        }
    }
    let template = mirror.entries.first().and_then(Value::as_object);
    let mut taken: HashSet<String> = mirror
        .entries
        .iter()
        .filter_map(|e| e.get("ID").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let owner: Option<String> = if columns.contains("ContentUUID") {
        c.query_row(
            "SELECT UUID FROM djmdContent WHERE ID=? AND rb_local_deleted=0",
            [id],
            |r| r.get(0),
        )?
    } else {
        None
    };
    for (position, label) in &patch.creates {
        // rekordbox leaves rb_local_usn NULL on cue rows it creates; the mirror
        // and the track carry this write's change numbers.
        let cue_id = unused_cue_id(c, &mut taken)?;
        let row = new_row(&cue_id, id, owner.as_deref(), position, label, timestamp)?;
        let row: Vec<_> = row
            .into_iter()
            .filter(|(name, _)| columns.contains(*name))
            .collect();
        for required in [
            "ID",
            "UUID",
            "ContentID",
            "InMsec",
            "OutMsec",
            "Kind",
            "Color",
        ] {
            ensure!(
                row.iter().any(|(name, _)| *name == required),
                "Unsupported djmdCue schema: missing {required}"
            );
        }
        let sql = format!(
            "INSERT INTO djmdCue ({}) VALUES ({})",
            row.iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(","),
            vec!["?"; row.len()].join(",")
        );
        let bound: Vec<&dyn rusqlite::ToSql> =
            row.iter().map(|(_, v)| v as &dyn rusqlite::ToSql).collect();
        c.execute(&sql, bound.as_slice())?;
        let entry = mirror_entry(&row, template, timestamp)?;
        encoded = c.query_row(
            "SELECT json_insert(?1, '$[#]', json(?2))",
            params![encoded, entry],
            |r| r.get(0),
        )?;
    }
    let count = entries.len() + patch.creates.len();
    let n = c.execute("UPDATE contentCue SET Cues=?, rb_cue_count=?, rb_local_usn=?, updated_at=?, rb_local_synced=0
        WHERE ID=? AND ContentID=? AND rb_local_deleted=0",
        params![encoded, i64::try_from(count)?, next(usn)?, timestamp, mirror.id, id])?;
    ensure!(n == 1, "Native cue mirror disappeared");
    let cue_revision = next_cue_revision(c.query_row(
        "SELECT CueUpdated FROM djmdContent WHERE ID=? AND rb_local_deleted=0",
        [id],
        |r| r.get(0),
    )?)?;
    let n = c.execute("UPDATE djmdContent SET CueUpdated=?, rb_local_usn=?, updated_at=?, rb_local_synced=0 WHERE ID=? AND rb_local_deleted=0",
        params![cue_revision, next(usn)?, timestamp, id])?;
    ensure!(n == 1, "Cue owner disappeared");
    ensure!(
        read(c, id)?.view == patch.desired,
        "Native cue verification failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> Result<Connection> {
        let c = Connection::open_in_memory()?;
        c.execute_batch("CREATE TABLE djmdContent(ID TEXT PRIMARY KEY, CueUpdated, rb_local_usn, updated_at, rb_local_synced, rb_local_deleted);
            INSERT INTO djmdContent VALUES ('song',0,1,'old',1,0);
            CREATE TABLE djmdCue(ID TEXT PRIMARY KEY, UUID TEXT, ContentID TEXT, Kind INTEGER, InMsec INTEGER, OutMsec INTEGER,
                InPointSeekInfo TEXT, ActiveLoop INTEGER, Comment TEXT, Color INTEGER, ColorTableIndex INTEGER,
                rb_local_deleted INTEGER, rb_local_usn INTEGER, updated_at TEXT, rb_local_synced INTEGER);
            INSERT INTO djmdCue VALUES('pad','native-pad','song',1,1250,-1,'original-seek',0,'Start',-1,62,0,3,'old',1);
            INSERT INTO djmdCue VALUES('mem','native-mem','song',0,8000,11000,'loop-seek',0,'Break',0,0,0,4,'old',1);
            CREATE TABLE contentCue(ID TEXT PRIMARY KEY, ContentID TEXT, Cues TEXT, rb_cue_count INTEGER, rb_local_deleted INTEGER,
                rb_local_usn INTEGER, updated_at TEXT, rb_local_synced INTEGER);")?;
        let entry = |id: &str,
                     kind: i64,
                     start: i64,
                     end: i64,
                     name: &str,
                     color: i64,
                     palette: i64| {
            json!({
                "ID":id, "UUID":format!("native-{id}"), "ContentID":"song", "Kind":kind, "InMsec":start, "OutMsec":end,
                "ActiveLoop":0, "Comment":name, "Color":color, "ColorTableIndex":palette,
                "unknown":{"fields":[1,null]}, "rb_local_synced":1
            })
        };
        let entries = vec![
            entry("pad", 1, 1250, -1, "Start", -1, 62),
            entry("mem", 0, 8000, 11000, "Break", 0, 0),
        ];
        c.execute(
            "INSERT INTO contentCue VALUES ('cache','song',?,2,0,5,'old',1)",
            [serde_json::to_string(&entries)?],
        )?;
        Ok(c)
    }

    #[test]
    fn retiming_an_active_pad_cannot_leave_a_loop_without_an_end() -> Result<()> {
        let c = fixture()?;
        c.execute_batch(
            "UPDATE djmdCue SET OutMsec=2000, ActiveLoop=1, InPointSeekInfo=NULL WHERE ID='pad';
             UPDATE contentCue SET Cues=json_set(Cues,'$[0].OutMsec',2000,'$[0].ActiveLoop',1);",
        )?;
        let base = read(&c, "song")?;
        let mut desired = base.view();
        desired.0[1].0.end = Some(3000);
        assert!(plan(&base, &desired)?.changes_timing());
        desired.0[1].0.end = None;
        let error = plan(&base, &desired)
            .err()
            .context("Active loop without an end was accepted")?;
        assert_eq!(error.to_string(), text::ACTIVE_LOOP);
        Ok(())
    }

    #[test]
    fn reject_out_of_range_native_loop_end_before_converting_frames() -> Result<()> {
        let c = fixture()?;
        c.execute_batch(
            "ALTER TABLE djmdCue ADD COLUMN OutFrame INTEGER;
             UPDATE djmdCue SET OutMsec=9223372036854775807, OutFrame=0 WHERE ID='pad';
             UPDATE contentCue SET Cues=json_set(Cues,'$[0].OutMsec',9223372036854775807);",
        )?;
        let error = read(&c, "song")
            .err()
            .context("Out-of-range loop end was accepted")?;
        assert_eq!(error.to_string(), "Invalid native loop end");
        Ok(())
    }

    #[test]
    fn hotcue_default_display_does_not_write_a_color_when_renaming() -> Result<()> {
        let c = fixture()?;
        c.execute(
            "UPDATE djmdCue SET Color=255, ColorTableIndex=0 WHERE ID='pad'",
            [],
        )?;
        c.execute(
            "UPDATE contentCue SET Cues=json_set(Cues,'$[0].Color',255,'$[0].ColorTableIndex',0)",
            [],
        )?;
        let base = read(&c, "song")?;
        let mut target = base.view();
        let (_, pad) = target
            .0
            .iter_mut()
            .find(|(position, _)| position.slot == 0)
            .unwrap();
        assert_eq!(pad.color, 22);
        pad.comment = "Named, not recoloured".into();
        let patch = plan(&base, &target)?;
        assert_eq!(patch.edits.len(), 1);
        assert_eq!(patch.edits[0].hot_palette, None);
        c.execute_batch("BEGIN IMMEDIATE")?;
        let mut usn = 5;
        apply(&c, "song", &base, &patch, &mut usn, "now")?;
        let stored: (i64, i64) = c.query_row(
            "SELECT Color, ColorTableIndex FROM djmdCue WHERE ID='pad'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(stored, (255, 0));
        assert_eq!(read(&c, "song")?.view(), target);
        c.execute_batch("ROLLBACK")?;
        Ok(())
    }

    #[test]
    fn reviewed_metadata_and_pad_reassignment_preserve_ids_and_native_data() -> Result<()> {
        let c = fixture()?;
        let opaque = "123456789012345678901234567890";
        c.execute(
            "UPDATE contentCue SET Cues=json_set(Cues,'$[0].vendorNumber',json(?))",
            [opaque],
        )?;

        let base = read(&c, "song")?;
        assert_eq!(identities(&c)?["song"], base.identity());
        let mut target = base.view();
        let (mem, hot) = target.0.split_at_mut(1);
        assert_eq!(mem[0].1.color, 1); // native 0 is pink
        assert_eq!(hot[0].1.color, 62); // hot pads use the separate palette
        mem[0].1.color = 0;
        hot[0].0.slot = 3;
        hot[0].1.color = 5;
        hot[0].1.comment = "Vocal ♫".into();
        let patch = plan(&base, &target)?;
        c.execute_batch("BEGIN IMMEDIATE")?;
        let mut usn = 5;
        apply(&c, "song", &base, &patch, &mut usn, "now")?;
        assert_eq!(usn, 9);
        let saved: String = c.query_row("SELECT Cues FROM contentCue", [], |r| r.get(0))?;
        assert!(
            saved.contains(opaque),
            "native JSON numbers retain their exact digits"
        );

        let attrs: (i64, i64, String, String) = c.query_row(
            "SELECT Kind,ColorTableIndex,InPointSeekInfo,UUID FROM djmdCue WHERE ID='pad'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(
            attrs,
            (5, 5, "original-seek".to_owned(), "native-pad".to_owned())
        );
        // "No colour" on a memory cue is -1, as rekordbox writes it.
        assert_eq!(
            c.query_row("SELECT Color FROM djmdCue WHERE ID='mem'", [], |r| r
                .get::<_, i64>(0))?,
            -1
        );
        let updated = read(&c, "song")?;
        assert_eq!(updated.view(), target);
        assert!(plan(&updated, &target)?.edits.is_empty());
        let mirror = updated.mirror.unwrap();
        assert_eq!(mirror.entries[0]["unknown"], json!({"fields":[1,null]}));
        assert_eq!(mirror.entries[0]["Comment"], "Vocal ♫");
        assert_eq!(mirror.entries[0]["Kind"], 5);
        assert_eq!(mirror.entries[0]["rb_local_synced"], 0);
        c.execute_batch("ROLLBACK")?;
        assert_eq!(read(&c, "song")?, base);
        Ok(())
    }

    #[test]
    fn pads_retime_in_place_and_changed_memory_cues_are_replaced() -> Result<()> {
        let c = fixture()?;
        c.execute("UPDATE djmdCue SET InPointSeekInfo=''", [])?;
        let base = read(&c, "song")?;
        // The view sorts memory cues (slot -1) before pads.
        let mut entries = base.view().0;
        entries[1].0.start = 1300; // pad A, later
        entries[0].0.start = 8100; // the only memory loop, later
        entries.push((
            Position {
                slot: 5,
                start: 2000,
                end: None,
            },
            Label {
                comment: "New".into(),
                color: 7,
                active_loop: false,
            },
        ));
        let target = finish(entries)?;
        let patch = plan(&base, &target)?;
        assert!(patch.changes_timing());
        assert_eq!(patch.edits.iter().filter(|e| e.retime.is_some()).count(), 1);
        assert!(
            patch.edits.iter().any(|e| e.remove && e.id == "mem"),
            "a memory cue has no pad to keep"
        );
        assert_eq!(patch.creates.len(), 2);
        c.execute_batch("BEGIN IMMEDIATE")?;
        let mut usn = 5;
        apply(
            &c,
            "song",
            &base,
            &patch,
            &mut usn,
            "2026-12-19 10:00:00.000 +00:00",
        )?;
        assert_eq!(
            usn, 9,
            "the retime, the removal, the mirror and the track; new rows keep rb_local_usn NULL"
        );
        let after = read(&c, "song")?;
        assert_eq!(after.view(), target);
        let ids: Vec<String> = after.cues.iter().map(|cue| cue.id.clone()).collect();
        assert!(
            ids.contains(&"pad".to_owned()) && !ids.contains(&"mem".to_owned()),
            "the pad keeps its row"
        );
        let created: (i64, i64, String, i64) = c.query_row(
            "SELECT Kind,InMsec,Comment,ColorTableIndex FROM djmdCue WHERE ID NOT IN ('pad','mem') AND Kind=7",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(
            created,
            (7, 2000, "New".into(), 7),
            "pad F is native kind 7"
        );
        let mirror = after.mirror.unwrap();
        assert_eq!(mirror.entries.len(), 3);
        assert_eq!(
            mirror.entries[2]["unknown"],
            Value::Null,
            "vendor properties are not copied to new entries"
        );
        assert_eq!(mirror.entries[1]["InMsec"], 8100);
        let (usn_new, cue_updated): (Option<i64>, i64) = c.query_row(
            "SELECT (SELECT rb_local_usn FROM djmdCue WHERE Kind=7), CueUpdated FROM djmdContent",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(
            (usn_new, cue_updated),
            (None, 1),
            "CueUpdated advances from 0"
        );
        c.execute_batch("ROLLBACK")?;

        // Two memory targets for one moved memory cue cannot be paired.
        let mut entries = base.view().0;
        entries[0].0.start = 8100;
        entries.push((
            Position {
                slot: -1,
                start: 9000,
                end: None,
            },
            Label {
                comment: String::new(),
                color: 0,
                active_loop: false,
            },
        ));
        let patch = plan(&base, &finish(entries)?)?;
        assert!(patch.edits.iter().any(|e| e.remove && e.id == "mem"));
        assert_eq!(patch.creates.len(), 2);
        Ok(())
    }

    #[test]
    fn new_rows_and_sparse_mirror_entries_follow_rekordboxs_deck_cues() -> Result<()> {
        use rusqlite::types::Value as V;
        let stamp = "2026-12-19 10:00:00.000 +00:00";
        let point = Position {
            slot: 1,
            start: 32025,
            end: None,
        };
        let plain = Label {
            comment: String::new(),
            color: imported_hotcue_default(),
            active_loop: false,
        };
        let row = new_row(
            "3493244151",
            "73030455",
            Some("owner"),
            &point,
            &plain,
            stamp,
        )?;
        let get = |row: &[(&str, V)], name: &str| {
            row.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone())
        };
        for null in [
            "ColorTableIndex",
            "ActiveLoop",
            "Comment",
            "BeatLoopSize",
            "CueMicrosec",
            "InPointSeekInfo",
            "OutPointSeekInfo",
            "rb_local_usn",
        ] {
            assert_eq!(get(&row, null), Some(V::Null), "{null}");
        }
        assert_eq!(
            (get(&row, "Kind"), get(&row, "Color"), get(&row, "InFrame")),
            (
                Some(V::Integer(2)),
                Some(V::Integer(-1)),
                Some(V::Integer(4803))
            )
        );
        // No template: the key set and order of rekordbox's own deck cue in the v7 demo.
        let entry = mirror_entry(&row, None, stamp)?;
        assert!(entry.starts_with(r#"{"ID":"3493244151","ContentID":"73030455","ContentUUID":"owner","InMsec":32025,"InFrame":4803,"InMpegFrame":0,"InMpegAbs":0,"OutMsec":-1,"OutFrame":0,"OutMpegFrame":0,"OutMpegAbs":0,"Kind":2,"Color":-1,"UUID":""#), "{entry}");
        assert!(entry.ends_with(r#","created_at":"2026-12-19T10:00:00.000+00:00","updated_at":"2026-12-19T10:00:00.000+00:00"}"#), "{entry}");
        // A memory cue without a colour has Color -1; assigned properties appear.
        let memory = Position {
            slot: -1,
            start: 3000,
            end: Some(4500),
        };
        let named = Label {
            comment: "Drop".into(),
            color: 0,
            active_loop: true,
        };
        let row = new_row("1", "2", None, &memory, &named, stamp)?;
        assert_eq!(
            (get(&row, "Color"), get(&row, "ActiveLoop")),
            (Some(V::Integer(-1)), Some(V::Integer(1)))
        );
        let entry: serde_json::Value = serde_json::from_str(&mirror_entry(&row, None, stamp)?)?;
        assert_eq!(
            (
                entry["Comment"].as_str(),
                entry["ActiveLoop"].as_i64(),
                entry.get("ColorTableIndex")
            ),
            (Some("Drop"), Some(1), None)
        );
        // CueUpdated advances from its current value and keeps its storage class.
        assert_eq!(
            next_cue_revision(V::Text("9".into()))?,
            V::Text("10".into())
        );
        assert_eq!(next_cue_revision(V::Null)?, V::Text("1".into()));
        assert_eq!(next_cue_revision(V::Integer(3))?, V::Integer(4));
        assert!(next_cue_revision(V::Text("x".into())).is_err());
        Ok(())
    }

    fn imported_hotcue_default() -> u8 {
        crate::model::imported_hotcue_fallback(false)
    }

    #[test]
    fn frames_follow_the_measured_floor_rule() {
        for (ms, frame_) in [
            (0, 0),
            (6, 0),
            (7, 1),
            (500, 75),
            (1235, 185),
            (436_585, 65_487),
        ] {
            assert_eq!(frame(ms), frame_);
            assert_eq!(frame(ms), (ms as f64 * 0.15).floor() as i64);
        }
        assert_eq!(
            timing_values(&Position {
                slot: 0,
                start: 1000,
                end: None
            }),
            [
                ("InMsec", 1000),
                ("InFrame", 150),
                ("OutMsec", -1),
                ("OutFrame", 0)
            ]
        );
        assert_eq!(native_kind(-1), 0);
        assert_eq!(
            (
                native_kind(0),
                native_kind(2),
                native_kind(3),
                native_kind(7)
            ),
            (1, 3, 5, 9)
        );
        for slot in -1..16 {
            assert_eq!(
                super::super::super::cue_slot(native_kind(slot)).unwrap_or(-1),
                slot
            );
        }
        let uuid = uuid_v4();
        assert!(
            super::super::valid_uuid(&uuid) && &uuid[14..15] == "4",
            "a new cue needs a version 4 UUID"
        );
    }

    #[test]
    fn sub_millisecond_local_times_compare_at_native_precision() -> Result<()> {
        let cue = |start: f64| Cue {
            id: 0,
            track_id: 1,
            kind: CueKind::Hot,
            slot: 0,
            start,
            end: None,
            color: 1,
            comment: String::new(),
            active_loop: false,
        };
        assert_eq!(local(&[cue(1.2345678)])?, local(&[cue(1.235)])?);
        assert_ne!(local(&[cue(1.2344)])?, local(&[cue(1.235)])?);
        assert!(local(&[cue(-0.001)]).is_err());
        Ok(())
    }

    #[test]
    fn a_moved_memory_cue_with_seek_data_is_held_but_can_still_be_removed() -> Result<()> {
        let c = fixture()?; // the memory loop carries seek info
        let base = read(&c, "song")?;
        let mut moved = base.view().0;
        moved[0].0.start = 8100;
        let error = plan(&base, &finish(moved)?)
            .err()
            .context("the move must be held")?;
        assert_eq!(error.to_string(), text::SEEK_DATA);
        let mut removed = base.view().0;
        removed.remove(0);
        let patch = plan(&base, &finish(removed)?)?;
        assert!(patch.edits.iter().any(|e| e.remove && e.id == "mem") && !patch.creates_rows());
        Ok(())
    }

    #[test]
    fn deletion_tombstones_only_reviewed_cue_and_keeps_mirror_in_sync() -> Result<()> {
        let c = fixture()?;
        let base = read(&c, "song")?;
        let mut target = base.view();
        target.0.remove(0);
        let patch = plan(&base, &target)?;
        c.execute_batch("BEGIN IMMEDIATE")?;
        apply(&c, "song", &base, &patch, &mut 10, "now")?;
        assert_eq!(
            c.query_row(
                "SELECT rb_local_deleted FROM djmdCue WHERE ID='mem'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(
            c.query_row("SELECT rb_local_usn FROM djmdCue WHERE ID='pad'", [], |r| r
                .get::<_, i64>(0))?,
            3
        );
        assert_eq!(read(&c, "song")?.mirror.unwrap().entries.len(), 1);
        Ok(())
    }

    #[test]
    fn refuses_new_geometry_changed_seek_or_disagreeing_json_mirror() -> Result<()> {
        let c = fixture()?;
        let base = read(&c, "song")?;
        let mut target = base.view();
        target.0[1].0.start += 1;
        assert!(plan(&base, &target).is_err());
        target = base.view();
        target.0[1].1.comment = "New".into();
        let patch = plan(&base, &target)?;
        c.execute_batch(
            "BEGIN IMMEDIATE; UPDATE djmdCue SET InPointSeekInfo='other' WHERE ID='pad'",
        )?;
        let mut usn = 10;
        assert!(apply(&c, "song", &base, &patch, &mut usn, "now").is_err());
        assert_eq!(usn, 10);
        c.execute(
            "UPDATE contentCue SET Cues=replace(Cues,'Start','Moved')",
            [],
        )?;
        assert!(read(&c, "song").is_err());
        c.execute(
            "UPDATE contentCue SET Cues=replace(Cues,'Moved','Start')",
            [],
        )?;
        let duplicate: String = c.query_row("SELECT Cues FROM contentCue", [], |r| r.get(0))?;
        let duplicate = duplicate.replacen(
            r#""Comment":"Start""#,
            r#""Comment":"Bad","Comment":"Start""#,
            1,
        );
        c.execute("UPDATE contentCue SET Cues=?", [duplicate])?;
        assert!(read(&c, "song")
            .unwrap_err()
            .to_string()
            .contains("duplicate JSON"));
        Ok(())
    }

    #[test]
    fn a_bank_or_an_orphan_bank_mirror_blocks_writeback_to_linked_cues() -> Result<()> {
        let c = fixture()?;
        c.execute_batch("CREATE TABLE djmdSongHotCueBanklist(ContentID TEXT, CueID TEXT, rb_local_deleted INTEGER);
            INSERT INTO djmdSongHotCueBanklist VALUES (NULL,'pad',0);")?;
        assert!(read(&c, "song").is_err());
        c.execute_batch(
            "UPDATE djmdSongHotCueBanklist SET rb_local_deleted=1;
            CREATE TABLE hotCueBanklistCue(Cues TEXT, rb_local_deleted INTEGER);",
        )?;
        c.execute(
            "INSERT INTO hotCueBanklistCue VALUES (?,0)",
            [r#"[{"CueID":"mem"}]"#],
        )?;
        assert!(read(&c, "song").is_err());
        c.execute(
            "UPDATE hotCueBanklistCue SET Cues=?",
            [r#"[{"ContentID":"other"}]"#],
        )?;
        read(&c, "song")?;
        Ok(())
    }

    #[test]
    fn two_way_encrypted_cue_pilot_checks_preview_and_reopens_recovery_copy() -> Result<()> {
        use crate::rbimport::writeback::{self, integration_tests::Libraries, Field};
        use crate::{db::Db, rbimport};
        let fixture = Libraries::new()?;
        let master = fixture.source.join("master.db");
        let native = |p: &Path| -> Result<Connection> {
            let db = Connection::open(p)?;
            db.pragma_update(None, "key", rbimport::MASTER_DB_KEY)?;
            Ok(db)
        };
        let owner = "f0214d3b-d66c-46a1-8927-04de39519c39";
        let initial = json!([{"ID":"deckcue","UUID":"source-cue","ContentID":"10","ContentUUID":owner,
            "Kind":1,"InMsec":500,"OutMsec":-1,"Color":-1,"ColorTableIndex":19,"ActiveLoop":0,
            "Comment":"First","InPointSeekInfo":"opaque","vendor":{"data":[1,2]}}]);
        {
            let c = native(&master)?;
            c.execute_batch(
                "ALTER TABLE djmdCue ADD COLUMN ColorTableIndex INTEGER;
                ALTER TABLE djmdCue ADD COLUMN InPointSeekInfo TEXT;",
            )?;
            c.execute("INSERT INTO djmdCue(ID,UUID,ContentID,ContentUUID,InMsec,OutMsec,Kind,Color,ActiveLoop,
                Comment,rb_local_synced,rb_local_usn,updated_at,rb_local_deleted,ColorTableIndex,InPointSeekInfo)
                VALUES('deckcue','source-cue','10',?,500,-1,1,-1,0,'First',1,1,'next',0,19,'opaque')",[owner])?;
            c.execute("INSERT INTO contentCue(ID,UUID,ContentID,Cues,rb_cue_count,rb_local_deleted,updated_at,rb_local_synced,rb_local_usn)
                VALUES('cache','mirror-uuid','10',?,1,0,'next',1,1)",[initial.to_string()])?;
        }
        let staged = rbimport::load_from(&fixture.source, fixture.local.parent().unwrap())?;
        {
            let local = Db::open(&fixture.local)?;
            rbimport::merge::apply(&local, &staged)?;
            let track = local.track_at_path(&fixture.audio)?.unwrap();
            let mut edited = local.cues(track.id)?;
            assert_eq!(edited.len(), 1);
            assert_eq!(edited[0].color, 19);
            edited[0].comment = "Refrain".into();
            edited[0].color = 41;
            local.replace_cues(track.id, &edited)?;
        }
        let select = |plan: &writeback::Plan| -> Vec<usize> {
            plan.rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.field == Field::Cues && r.reason.is_none())
                .map(|(i, _)| i)
                .collect()
        };
        let first = writeback::preview(&fixture.local, &fixture.source)?;
        assert_eq!(select(&first).len(), 1);
        let mut revised_mirror = initial;
        revised_mirror[0]["vendor"]["data"] = json!([3]);
        native(&master)?.execute("UPDATE contentCue SET Cues=?", [revised_mirror.to_string()])?;
        assert!(
            writeback::apply(&fixture.local, &fixture.source, &first, &select(&first)).is_err()
        );
        let reviewed = writeback::preview(&fixture.local, &fixture.source)?;
        assert_eq!(select(&reviewed).len(), 1);
        let receipt = writeback::apply(
            &fixture.local,
            &fixture.source,
            &reviewed,
            &select(&reviewed),
        )?;
        let copy = read(
            &native(
                &receipt
                    .backup
                    .as_ref()
                    .expect("retained by default")
                    .join("master.db"),
            )?,
            "10",
        )?;
        assert_eq!(copy.view.0[0].1.comment, "First");
        let written = read(&native(&master)?, "10")?;
        assert_eq!(written.view.0[0].1.comment, "Refrain");
        assert_eq!(written.view.0[0].1.color, 41);
        assert_eq!(
            written.mirror.unwrap().entries[0]["vendor"]["data"],
            json!([3])
        );
        assert!(select(&writeback::preview(&fixture.local, &fixture.source)?).is_empty());
        Ok(())
    }

    /// rbox's v7 demo contains six authentic cue rows across two contentCue caches.
    /// The test works on a fresh copy and gives one demo track a disposable local audio path.
    #[test]
    #[ignore = "set RECORDBOX_TEST_RBOX to the public dylanljones/rbox checkout"]
    fn published_v7_sparse_cues_and_rating_survive_encrypted_round_trip() -> Result<()> {
        use crate::rbimport::writeback::{self, Field};
        use crate::{db::Db, rbimport};
        let checkout = std::path::PathBuf::from(
            std::env::var_os("RECORDBOX_TEST_RBOX").context("rbox fixture checkout missing")?,
        );
        let public = checkout.join(".testdata/RBv7/demo/rekordbox");
        let mut embeddings = 0usize;
        for file in walkdir::WalkDir::new(public.join("share")) {
            let entry = file?;
            if entry.file_type().is_file() && entry.path().extension().is_some_and(|e| e == "3EX") {
                let b = std::fs::read(entry.path())?;
                ensure!(
                    super::super::embedding::is_known(&b),
                    "Unrecognized public v7 embedding at {}",
                    entry.path().display()
                );
                embeddings += 1;
            }
        }
        ensure!(embeddings > 0, "Public v7 fixture has no 3EX files");
        let original = public.join("master.db");
        let pristine = Sha256::digest(std::fs::read(&original)?);
        let root = tempfile::tempdir()?;
        let source = root.path().join("desktop");
        let profile = root.path().join("profile");
        std::fs::create_dir(&source)?;
        std::fs::create_dir(&profile)?;
        let master = source.join("master.db");
        std::fs::copy(&original, &master)?;
        let native = |p: &Path| -> Result<Connection> {
            let db = Connection::open(p)?;
            db.pragma_update(None, "key", rbimport::MASTER_DB_KEY)?;
            Ok(db)
        };
        let c = native(&master)?;
        let (content, dat, old_rating): (String,String,i64) = c.query_row(
            "SELECT d.ID,d.AnalysisDataPath,d.Rating FROM djmdContent d JOIN djmdCue k ON k.ContentID=d.ID
             WHERE d.rb_local_deleted=0 AND k.rb_local_deleted=0 AND k.Kind=1 ORDER BY d.ID LIMIT 1",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let baseline = read(&c, &content)?;
        let existing = baseline
            .cues
            .iter()
            .find(|cue| cue.position.slot == 0)
            .context("fixture lacks Hot A")?;
        let cue_id = existing.id.clone();
        let cache_entry = |s: &NativeCues| -> Value {
            s.mirror
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .find(|v| v["ID"].as_str() == Some(&cue_id))
                .unwrap()
                .clone()
        };
        let native_entry = cache_entry(&baseline);
        assert!(
            native_entry.get("Comment").is_none() && native_entry.get("ColorTableIndex").is_none()
        );
        let public_dir = public.join("share").join(dat.trim_start_matches('/'));
        let dest_dir = source.join("share").join(dat.trim_start_matches('/'));
        std::fs::create_dir_all(dest_dir.parent().unwrap())?;
        let mut sidecars = Vec::new();
        for item in std::fs::read_dir(public_dir.parent().unwrap())? {
            let entry = item?;
            if entry.file_type()?.is_file() {
                let bytes = std::fs::read(entry.path())?;
                let target = dest_dir.with_file_name(entry.file_name());
                std::fs::write(&target, &bytes)?;
                sidecars.push((target, Sha256::digest(bytes)));
            }
        }
        let media = root.path().join("demo.mp3");
        std::fs::write(&media, b"disposable demo track placeholder")?;
        c.execute(
            "UPDATE djmdContent SET FolderPath=?1 WHERE ID=?2",
            params![media.to_string_lossy().as_ref(), content],
        )?;
        drop(c);

        let dest = profile.join("library.db");
        let local = Db::open(&dest)?;
        rbimport::merge::apply(&local, &rbimport::load_from(&source, &profile)?)?;
        let mut track = local
            .track_at_path(media.to_str().unwrap())?
            .context("missing imported demo track")?;
        let new_rating = (old_rating + 1) % 6;
        track.rating = new_rating as u8;
        track.bpm += 1.0;
        local.update_track(&track)?;
        let mut changed = local.cues(track.id)?;
        let pad = changed
            .iter_mut()
            .find(|cue| cue.kind == CueKind::Hot && cue.slot == 0)
            .unwrap();
        pad.color = 41;
        pad.comment = "Pilot · 入".into();
        local.replace_cues(track.id, &changed)?;
        drop(local);
        let patch = plan(&baseline, &super::local(&changed)?)?;
        assert!(
            check_sidecars(&source.join("share"), &dat, "another-track", None, &patch)
                .unwrap_err()
                .to_string()
                .contains("belongs to another track")
        );
        // The same public fixture's USB export contains populated hot-cue mirrors.
        // A desktop catalog pointing into those files must not silently diverge.
        let export = checkout.join(".testdata/RBv7/demo/export");
        let mirrored = "PIONEER/USBANLZ/P053/0001D21F/ANLZ0000.DAT";
        assert!(check_sidecars(&export, mirrored, &content, None, &patch)
            .unwrap_err()
            .to_string()
            .contains("EXT already mirrors"));
        let reviewed = writeback::preview(&dest, &source)?;
        assert!(
            reviewed.rows.iter().any(|r| r.field == Field::Bpm
                && r.reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains(".3EX embedding"))),
            "{:#?}",
            reviewed.rows
        );
        let selected: Vec<_> = reviewed
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                matches!(row.field, Field::Rating | Field::Cues) && row.reason.is_none()
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(selected.len(), 2, "{:#?}", reviewed.rows);
        let receipt = writeback::apply(&dest, &source, &reviewed, &selected)?;
        let old = native(
            &receipt
                .backup
                .as_ref()
                .expect("retained by default")
                .join("master.db"),
        )?;
        assert_eq!(read(&old, &content)?, baseline);
        let rating = |db: &Connection| {
            db.query_row(
                "SELECT Rating FROM djmdContent WHERE ID=?",
                [&content],
                |r| r.get::<_, i64>(0),
            )
        };
        assert_eq!(rating(&old)?, old_rating);
        let written = native(&master)?;
        assert_eq!(rating(&written)?, new_rating);
        let edited = read(&written, &content)?;
        let updated_entry = cache_entry(&edited);
        assert_eq!(updated_entry["ColorTableIndex"], 41);
        assert_eq!(updated_entry["Comment"], "Pilot · 入");
        assert!(updated_entry.get("ActiveLoop").is_none());
        assert!(chrono::DateTime::parse_from_rfc3339(
            updated_entry["updated_at"].as_str().unwrap()
        )
        .is_ok());
        for (key, value) in native_entry.as_object().unwrap() {
            if key != "updated_at" {
                assert_eq!(&updated_entry[key], value, "native field {key}");
            }
        }
        assert_eq!(pristine, Sha256::digest(std::fs::read(&original)?));
        for (path, digest) in sidecars {
            assert_eq!(digest, Sha256::digest(std::fs::read(path)?));
        }
        assert!(writeback::preview(&dest, &source)?
            .rows
            .iter()
            .all(|r| r.reason.is_some()));
        Ok(())
    }

    /// A cue created by the writer next to the hot cues rekordbox 7 itself created
    /// in the public rbox v7 demo: the same NULLs and storage classes per column,
    /// the same mirror properties, and CueUpdated advanced as text.
    #[test]
    #[ignore = "set RECORDBOX_TEST_RBOX to the public dylanljones/rbox checkout"]
    fn published_v7_new_cue_rows_match_rekordboxs_own_rows() -> Result<()> {
        let checkout = std::path::PathBuf::from(
            std::env::var_os("RECORDBOX_TEST_RBOX").context("rbox fixture checkout missing")?,
        );
        let root = tempfile::tempdir()?;
        let master = root.path().join("master.db");
        std::fs::copy(
            checkout.join(".testdata/RBv7/demo/rekordbox/master.db"),
            &master,
        )?;
        let c = Connection::open(&master)?;
        c.pragma_update(None, "key", crate::rbimport::MASTER_DB_KEY)?;
        let (content, existing): (String, String) = c.query_row(
            "SELECT ContentID, ID FROM djmdCue WHERE Kind=2 AND rb_local_deleted=0 LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let cue_updated: String = c.query_row(
            "SELECT CueUpdated FROM djmdContent WHERE ID=?",
            [&content],
            |r| r.get(0),
        )?;
        let baseline = read(&c, &content)?;
        let mut desired = baseline.view().0;
        desired.push((
            Position {
                slot: 4,
                start: 96_025,
                end: None,
            },
            Label {
                comment: String::new(),
                color: crate::model::imported_hotcue_fallback(false),
                active_loop: false,
            },
        ));
        let patch = plan(&baseline, &finish(desired)?)?;
        assert_eq!(patch.creates.len(), 1);
        c.execute_batch("BEGIN IMMEDIATE")?;
        apply(
            &c,
            &content,
            &baseline,
            &patch,
            &mut 5000,
            "2026-12-19 10:00:00.000 +00:00",
        )?;
        let columns: Vec<String> = c
            .prepare("SELECT name FROM pragma_table_info('djmdCue')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let classes = |id: &str| -> Result<Vec<(String, String)>> {
            let sql = format!(
                "SELECT {} FROM djmdCue WHERE ID=?",
                columns
                    .iter()
                    .map(|n| format!("typeof({n})"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            Ok(c.query_row(&sql, [id], |r| {
                (0..columns.len())
                    .map(|i| r.get::<_, String>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?
            .into_iter()
            .zip(columns.iter().cloned())
            .map(|(t, n)| (n, t))
            .collect())
        };
        let new_id: String = c.query_row(
            "SELECT ID FROM djmdCue WHERE ContentID=? AND Kind=6 AND rb_local_deleted=0",
            [&content],
            |r| r.get(0),
        )?;
        assert_eq!(classes(&new_id)?, classes(&existing)?);
        let mirror = read(&c, &content)?.mirror.context("mirror")?;
        let keys = |id: &str| -> Vec<String> {
            let entry = mirror
                .entries
                .iter()
                .find(|e| e["ID"].as_str() == Some(id))
                .unwrap();
            let mut keys: Vec<String> = entry.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&new_id), keys(&existing));
        let advanced: (String, String) = c.query_row(
            "SELECT typeof(CueUpdated), CueUpdated FROM djmdContent WHERE ID=?",
            [&content],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(
            advanced,
            ("text".into(), (cue_updated.parse::<i64>()? + 1).to_string())
        );
        c.execute_batch("ROLLBACK")?;
        Ok(())
    }

    #[test]
    fn cue_pilot_inspects_new_companions_and_separates_hot_and_memory_groups() -> Result<()> {
        fn tagged(tag: &[u8; 4], header: &[u8], records: &[u8]) -> Vec<u8> {
            let h = 12 + header.len();
            let tag_size = h + records.len();
            let mut pmai = vec![0; 28];
            pmai[..4].copy_from_slice(b"PMAI");
            pmai[4..8].copy_from_slice(&28u32.to_be_bytes());
            pmai[8..12].copy_from_slice(&((28 + tag_size) as u32).to_be_bytes());
            pmai.extend(tag);
            pmai.extend((h as u32).to_be_bytes());
            pmai.extend((tag_size as u32).to_be_bytes());
            pmai.extend(header);
            pmai.extend(records);
            pmai
        }
        let c = fixture()?;
        let root = tempfile::tempdir()?;
        let source = "PIONEER/USBANLZ/ANLZ0000.DAT";
        let dat = root.path().join(source);
        std::fs::create_dir_all(dat.parent().unwrap())?;
        std::fs::write(&dat, tagged(b"PVBR", &[], &[]))?;
        let base = read(&c, "song")?;
        let mut desired = base.view();
        desired.0[1].1.comment = "Updated hot cue".into();
        let labels = plan(&base, &desired)?;
        let mut mem = [0u8; 56];
        mem[..4].copy_from_slice(b"PCPT");
        mem[4..8].copy_from_slice(&28u32.to_be_bytes());
        mem[8..12].copy_from_slice(&56u32.to_be_bytes());
        mem[28] = 1;
        let mut legacy = [0u8; 12];
        legacy[6..8].copy_from_slice(&1u16.to_be_bytes());
        let third = dat.with_extension("3EX");
        std::fs::write(&third, tagged(b"PCOB", &legacy, &mem))?;
        check_sidecars(root.path(), source, "song", None, &labels)?;
        let mut structural = base.view();
        structural.0.remove(0); // remove native memory cue
        assert!(check_sidecars(
            root.path(),
            source,
            "song",
            None,
            &plan(&base, &structural)?
        )
        .is_err());
        let mut extended = [0u8; 8];
        extended[4..6].copy_from_slice(&1u16.to_be_bytes());
        let mut pcp = [0u8; 88];
        pcp[..4].copy_from_slice(b"PCP2");
        pcp[4..8].copy_from_slice(&16u32.to_be_bytes());
        pcp[8..12].copy_from_slice(&88u32.to_be_bytes());
        pcp[16] = 1;
        std::fs::write(&third, tagged(b"PCO2", &extended, &pcp))?;
        check_sidecars(root.path(), source, "song", None, &labels)?; // only memory cues mirrored
        extended[3] = 1;
        pcp[15] = 1;
        std::fs::write(&third, tagged(b"PCO2", &extended, &pcp))?;
        assert!(check_sidecars(root.path(), source, "song", None, &labels).is_err());
        let generic = super::super::embedding::test_embedding(b"0");
        std::fs::write(&third, &generic)?;
        let proof = Some(Sha256::digest(&generic).into());
        check_sidecars(root.path(), source, "song", proof, &labels)?;
        for missing_or_stale in [None, Some([0; 32])] {
            assert!(
                check_sidecars(root.path(), source, "song", missing_or_stale, &labels)
                    .unwrap_err()
                    .to_string()
                    .contains("has no track ID")
            );
        }
        assert!(check_sidecars(
            root.path(),
            source,
            "song",
            proof,
            &plan(&base, &structural)?
        )
        .is_err());
        let foreign = super::super::embedding::test_embedding(b"123");
        std::fs::write(&third, &foreign)?;
        assert!(check_sidecars(
            root.path(),
            source,
            "456",
            Some(Sha256::digest(&foreign).into()),
            &labels
        )
        .unwrap_err()
        .to_string()
        .contains("another track"));
        std::fs::write(&third, tagged(b"PVB2", &[], &[]))?;
        check_sidecars(root.path(), source, "song", None, &labels)?;
        std::fs::write(dat.with_extension("4EX"), tagged(b"PCO3", &[], &[]))?;
        assert!(check_sidecars(root.path(), source, "song", None, &labels)
            .unwrap_err()
            .to_string()
            .contains("PCO3"));
        std::fs::write(&third, b"\x81\xa9embedding\x80")?;
        assert!(check_sidecars(root.path(), source, "song", None, &labels).is_err());
        Ok(())
    }

    #[test]
    fn cue_sidecar_checks_refuse_inconsistent_device_mirrors() -> Result<()> {
        let c = fixture()?;
        let root = tempfile::tempdir()?;
        let source = "PIONEER/USBANLZ/ANLZ0000.DAT";
        let dat = root.path().join(source);
        std::fs::create_dir_all(dat.parent().unwrap())?;
        let mut pmai = vec![0; 28];
        pmai[..4].copy_from_slice(b"PMAI");
        pmai[4..8].copy_from_slice(&28u32.to_be_bytes());
        pmai[8..12].copy_from_slice(&28u32.to_be_bytes());
        let base = read(&c, "song")?;
        let mut desired = base.view();
        desired.0[1].1.color = 42;
        let patch = plan(&base, &desired)?;
        assert!(check_sidecars(root.path(), source, "song", None, &patch).is_err());
        std::fs::write(&dat, &pmai)?;
        check_sidecars(root.path(), source, "song", None, &patch)?;
        let mut ext = pmai;
        ext.extend_from_slice(b"PCO2");
        ext.extend_from_slice(&20u32.to_be_bytes());
        ext.extend_from_slice(&20u32.to_be_bytes());
        ext.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0]);
        ext[8..12].copy_from_slice(&48u32.to_be_bytes());
        std::fs::write(dat.with_extension("EXT"), ext)?;
        assert!(check_sidecars(root.path(), source, "song", None, &patch).is_err());
        Ok(())
    }
}
