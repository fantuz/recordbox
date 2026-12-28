//! Read-only cue exchange with an already imported native library (#211).
//! XML Import To Collection resolves Location, regardless of TrackID. Never
//! fall back to Recordbox metadata or guess a target for a shared path.
use super::*;
use crate::model::CueKind;
use crate::xmlexport::{cue_location, esc, track_children};
use chrono::{DateTime, FixedOffset};
use rusqlite::types::ValueRef;
use std::io::Write;

pub(crate) struct Review {
    plan: Plan,
    pub output: Output,
}

#[derive(Default, PartialEq)]
pub(crate) struct Output {
    pub included: Vec<String>,
    pub skipped: Vec<String>,
    xml: String,
}

#[derive(Clone)]
struct Candidate {
    id: String,
    created: Option<DateTime<FixedOffset>>,
    cloud: bool,
    active: bool,
}

/// Query once for all changed cue paths. Each entry counts at most once per
/// Location even when FolderPath and OrgFolderPath have the same spelling.
fn targets(c: &Connection, rows: &[Row]) -> Result<HashMap<String, Vec<Candidate>>> {
    let mut paths: HashMap<_, Vec<_>> = rows
        .iter()
        .map(|row| (path_key(&row.baseline.path), Vec::new()))
        .collect();
    let probe = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let col = |name: &'static str| probe.column_index(name).map(|_| name).unwrap_or("NULL");
    let sql = format!(
        "SELECT CAST(ID AS TEXT), FolderPath, {}, {}, CAST(ServiceID AS TEXT), CAST({} AS TEXT),
                CASE WHEN typeof(rb_local_deleted)='integer' AND rb_local_deleted=0 THEN 1 ELSE 0 END
         FROM djmdContent WHERE typeof(rb_local_deleted)!='integer' OR rb_local_deleted!=1 ORDER BY ID",
        col("OrgFolderPath"),
        col("created_at"),
        col("CloudID")
    );
    let mut st = c.prepare(&sql)?;
    let mut entries = st.query([])?;
    while let Some(r) = entries.next()? {
        let path = r.get::<_, Option<String>>(1)?.unwrap_or_default();
        let original: Option<String> = r.get(2)?;
        let first = path_key(&path);
        let other = original
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(path_key)
            .filter(|s| s != &first);
        for key in std::iter::once(first).chain(other) {
            let Some(matches) = paths.get_mut(&key) else {
                continue;
            };
            let created = r.get::<_, Option<String>>(3).ok().flatten().and_then(|s| {
                DateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M:%S%.f %:z")
                    .or_else(|_| DateTime::parse_from_rfc3339(s.trim()))
                    .ok()
            });
            let service = |i: usize| -> rusqlite::Result<bool> {
                Ok(!matches!(
                    r.get::<_, Option<String>>(i)?.as_deref(),
                    None | Some("" | "0")
                ))
            };
            matches.push(Candidate {
                id: r.get(0)?,
                created,
                cloud: cloud_path(&path, original.as_deref()) || service(4)? || service(5)?,
                active: r.get(6)?,
            });
        }
    }
    Ok(paths)
}

fn unique(matches: &[Candidate], expected: &str) -> Result<()> {
    if let Some(unknown) = matches.iter().find(|m| !m.active) {
        bail!(
            "Matching native entry ID {} has an unknown deletion flag",
            unknown.id
        );
    }
    match matches {
        [] => bail!("No active native entry matches"),
        [one] => {
            ensure!(
                one.id == expected,
                "The matching entry changed to ID {}",
                one.id
            );
            ensure!(!one.cloud, "Cloud or service entry");
            Ok(())
        }
        many => {
            let ids = many
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            // A missing or tied earliest timestamp makes a prediction unsafe.
            if let Some(oldest) = many.iter().min_by_key(|m| m.created) {
                if oldest.created.is_some()
                    && many.iter().filter(|m| m.created == oldest.created).count() == 1
                {
                    let kind = if oldest.cloud {
                        "cloud/service"
                    } else {
                        "local"
                    };
                    bail!("Multiple matches (IDs {ids}). Import To Collection would likely update the oldest entry, {kind} ID {}", oldest.id);
                }
            }
            bail!("Multiple matches (IDs {ids}). The oldest entry is uncertain")
        }
    }
}

fn render(
    local: &Db,
    c: &Connection,
    owners: &Owners,
    source: &Source,
    row: &Row,
) -> Result<String> {
    let b = &row.baseline;
    let track = local
        .track_at_path(&b.path)?
        .context("Local track is missing")?;
    let cues = local.cues(track.id)?;
    ensure!(
        track.id == b.local_id
            && !cues.is_empty()
            && row.desired != b.field
            && Edit::Cues(cues::local(&cues)?) == row.desired,
        "Local cues changed or are empty"
    );
    let same: bool = local.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_edit_baseline WHERE track_id=?1 AND field='Cues'
         AND source=?2 AND native_id=?3 AND uuid=?4 AND path=?5 AND value=?6 AND proof=?7)",
        params![
            b.local_id,
            serde_json::to_string(source)?,
            b.id,
            b.uuid,
            b.path,
            b.stored_value,
            b.proof
        ],
        |r| r.get(0),
    )?;
    ensure!(same, "The import baseline changed");
    // Import To Collection replaces the full set. The active-row reader
    // below cannot detect a newly added cue or mirror with an unknown flag.
    let unknown: bool = c
        .prepare_cached(
            "SELECT EXISTS(
            SELECT 1 FROM djmdCue WHERE ContentID=?1
              AND (typeof(rb_local_deleted)!='integer' OR rb_local_deleted NOT IN (0,1))
            UNION ALL
            SELECT 1 FROM contentCue WHERE ContentID=?1
              AND (typeof(rb_local_deleted)!='integer' OR rb_local_deleted NOT IN (0,1))
         )",
        )?
        .query_row([&b.id], |r| r.get(0))?;
    ensure!(
        !unknown,
        "A native cue or mirror has an unknown deletion flag"
    );
    let native = cues::read(c, &b.id)?;
    ensure!(
        at_baseline(&Edit::Cues(native.view()), native.identity(), b),
        "Native cues changed since import"
    );
    let mut st = c.prepare_cached("SELECT * FROM djmdContent WHERE ID=? AND rb_local_deleted=0")?;
    let mut records = st.query([&b.id])?;
    let r = records.next()?.context("Missing native track")?;
    let analysis: String = r.get("AnalysisDataPath")?;
    ensure!(
        r.get::<_, String>("FolderPath")? == b.path
            && r.get::<_, String>("UUID")? == b.uuid
            && !owners.duplicate_ids.contains(&b.uuid.to_ascii_lowercase())
            && !owners.shared_analysis.contains(&analysis_key(&analysis)),
        "Native path, identity or analysis is ambiguous or changed"
    );
    ensure!(!analysis.is_empty(), "Missing native grid");
    for (field, mask) in [("AnalysisLock", -1_i64), ("Analysed", 128)] {
        if r.as_ref().column_index(field).is_ok() {
            ensure!(
                r.get::<_, Option<i64>>(field)?.unwrap_or_default() & mask == 0,
                "Native analysis is locked"
            );
        }
    }
    let bpm: i64 = r.get("BPM")?;
    let rating: i64 = r.get("Rating")?;
    let plays: i64 = r.get("DJPlayCount")?;
    let length: i64 = r.get("Length")?;
    ensure!(
        (1..=65535).contains(&bpm) && (0..=5).contains(&rating) && plays >= 0 && length > 0,
        "Invalid native BPM, rating, play count or duration"
    );
    // The display reader treats blobs as empty text. In a replacement XML
    // that would silently clear a key whose representation we cannot read.
    let key_id = match r.get_ref("KeyID")? {
        ValueRef::Null => String::new(),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)?.to_owned(),
        ValueRef::Integer(id) if id >= 0 => id.to_string(),
        _ => bail!("Unsupported native KeyID"),
    };
    let key: String = if key_id.is_empty() || key_id == "0" {
        String::new()
    } else {
        let label: String = c.query_row(
            "SELECT ScaleName FROM djmdKey WHERE ID=? AND rb_local_deleted=0",
            [key_id],
            |r| r.get(0),
        )?;
        ensure!(!label.trim().is_empty(), "Native key label is empty");
        label
    };
    for cue in &cues {
        ensure!(
            !cue.active_loop
                && match cue.kind {
                    CueKind::Hot => (0..8).contains(&cue.slot),
                    CueKind::Memory => cue.color == 0,
                },
            "XML cannot preserve this cue slot, memory colour or active loop"
        );
        ensure!(
            (cue.start * 1000.0).round() < length as f64 * 1000.0
                && cue
                    .end
                    .is_none_or(|end| (end * 1000.0).round() <= length as f64 * 1000.0),
            "Cue or loop exceeds the native track length"
        );
    }
    let title = r.get::<_, Option<String>>("Title")?.unwrap_or_default();
    let uri = cue_location(&b.path).context("XML cannot represent this file location safely")?;
    let mut xml = format!("    <TRACK TrackID=\"{}\" Name=\"{}\" Location=\"{}\" AverageBpm=\"{:.2}\" Tonality=\"{}\" PlayCount=\"{}\" Rating=\"{}\" TotalTime=\"{}\">\n",
        esc(&b.id), esc(&title), esc(&uri), bpm as f64 / 100.0, esc(&key), plays, rating * 51, length);
    for (beat, tempo, ms) in grid::xml_beats(&source.folder.join("share"), &analysis, &b.path)? {
        xml.push_str(&format!(
            "      <TEMPO Inizio=\"{:.3}\" Bpm=\"{:.2}\" Metro=\"4/4\" Battito=\"{beat}\"/>\n",
            ms as f64 / 1000.0,
            tempo as f64 / 100.0
        ));
    }
    xml.push_str(&track_children(&track, &Default::default(), None, cues));
    xml.push_str("    </TRACK>\n");
    ensure!(
        !xml.chars()
            .any(|c| (c < ' ' && !matches!(c, '\t' | '\r' | '\n'))
                || matches!(c, '\u{fffe}' | '\u{ffff}')),
        "Invalid XML character"
    );
    Ok(xml)
}

fn build(local: &Path, desktop: &Path, plan: &Plan) -> Result<Output> {
    location::verify(desktop)?;
    ensure!(
        !storage::pending(desktop),
        "Recover the interrupted write-back first"
    );
    ensure!(
        local.canonicalize()? == plan.local_library,
        "Recordbox library changed"
    );
    let db = local_db(local, false)?;
    let _read = db.conn.unchecked_transaction()?;
    let staging = tempfile::tempdir()?;
    let snapshot = super::super::snapshot(desktop, staging.path())?;
    let c =
        super::super::open_checked_snapshot(&snapshot.path().join("master.db"), true, false, None)?;
    ensure!(
        Source::read(&c, desktop)? == plan.source,
        "Desktop library changed"
    );
    let paths = targets(&c, &plan.rows)?;
    let owners = Owners::read(&c)?;
    let mut result = Output::default();
    let mut tracks = String::new();
    for row in &plan.rows {
        let b = &row.baseline;
        let label = format!("{} (ID {})", b.path, b.id);
        match unique(&paths[&path_key(&b.path)], &b.id)
            .and_then(|_| render(&db, &c, &owners, &plan.source, row))
        {
            Ok(xml) => {
                ensure!(
                    tracks.len().saturating_add(xml.len()) <= 128 * 1024 * 1024,
                    "Cue XML would exceed 128 MiB"
                );
                tracks.push_str(&xml);
                result.included.push(label);
            }
            Err(e) => result.skipped.push(format!("{label} — {e:#}")),
        }
    }
    result.xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<DJ_PLAYLISTS Version=\"1.0.0\">\n  <PRODUCT Name=\"recordbox\" Version=\"1.0\" Company=\"\"/>\n  <COLLECTION Entries=\"{}\">\n{tracks}  </COLLECTION>\n  <PLAYLISTS><NODE Type=\"0\" Name=\"ROOT\" Count=\"0\"/></PLAYLISTS>\n</DJ_PLAYLISTS>\n",
        result.included.len()).replace('\n', "\r\n");
    Ok(result)
}

pub(crate) fn review(local: &Path, desktop: &Path, mut plan: Plan) -> Result<Review> {
    plan.rows.retain(|r| r.field == Field::Cues);
    Ok(Review {
        output: build(local, desktop, &plan)?,
        plan,
    })
}

pub(crate) fn save(local: &Path, desktop: &Path, reviewed: Review, path: &Path) -> Result<()> {
    ensure!(
        !reviewed.output.included.is_empty(),
        "No unambiguous tracks to save"
    );
    ensure!(
        path.extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("xml")),
        "Choose a new .xml file"
    );
    let parent = path
        .parent()
        .context("Missing output folder")?
        .canonicalize()?;
    ensure!(
        !parent.starts_with(&reviewed.plan.source.folder),
        "Save outside the native library folder"
    );
    ensure!(
        build(local, desktop, &reviewed.plan)? == reviewed.output,
        "Library data changed. Refresh the preview and review the cue XML again"
    );
    let mut temp = tempfile::NamedTempFile::new_in(&parent)?;
    temp.write_all(reviewed.output.xml.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(parent.join(path.file_name().context("Missing file name")?))
        .context("Choose a new file name. Existing files are never replaced")?;
    Ok(())
}
