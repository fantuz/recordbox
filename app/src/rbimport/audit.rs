//! Optional observations from a verified desktop snapshot. Never use these
//! hints to infer a safe write or to resolve a track identity by path. The
//! write-back preflight may use them to hold a write, never to allow one.
use super::{
    discovery::plain_entry,
    media::{self, MediaMapping},
};
use anyhow::{ensure, Result};
use rusqlite::{types::Value, Connection};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Default)]
pub(crate) struct Evidence {
    pub devices: Vec<String>,
    pub last_sync: Option<String>,
    pub received: Option<i64>,
    pub local: Option<i64>,
    dbid: Option<String>,
    device: Option<String>,
}

impl Evidence {
    /// This library's `djmdProperty.DBID` and `DeviceID`, where recorded.
    pub(super) fn identity(&self) -> (Option<&str>, Option<&str>) {
        (self.dbid.as_deref(), self.device.as_deref())
    }

    pub(super) fn read(c: &Connection) -> Self {
        // This table can hold credentials. Project just the specified field
        // of each allowed key. Do not read the whole table into a map.
        let counter = |key: &str| {
            let sql =
                "SELECT int_1 FROM agentRegistry WHERE registry_id=?1 AND typeof(int_1)='integer'";
            c.query_row(sql, [key], |r| r.get::<_, i64>(0))
                .ok()
                .filter(|&n| n >= 0)
        };
        let devices = (|| -> rusqlite::Result<Vec<String>> {
            let st = c.prepare("SELECT * FROM djmdDevice LIMIT 0")?;
            let name = if st.column_index("Name").is_ok() {
                "Name"
            } else {
                "NULL"
            };
            let active = if st.column_index("rb_local_deleted").is_ok() {
                "WHERE rb_local_deleted=0 OR rb_local_deleted IS NULL"
            } else {
                ""
            };
            let sql = format!("SELECT ID,{name} FROM djmdDevice {active} ORDER BY ID");
            let mut st = c.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                let id = super::text(r.get(0)?);
                let name = super::text(r.get(1)?);
                Ok(if name.is_empty() {
                    id
                } else {
                    format!("{name} ({id})")
                })
            })?;
            rows.collect()
        })()
        .unwrap_or_default();
        Self {
            devices,
            dbid: c
                .query_row("SELECT DBID FROM djmdProperty LIMIT 1", [], |r| r.get(0))
                .ok()
                .map(super::text)
                .filter(|s| !s.is_empty()),
            device: c
                .query_row("SELECT DeviceID FROM djmdProperty LIMIT 1", [], |r| {
                    r.get(0)
                })
                .ok()
                .map(super::text)
                .filter(|s| !s.is_empty()),
            last_sync: c
                .query_row(
                    "SELECT date_1 FROM agentRegistry WHERE registry_id='lastSyncTime'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .filter(|s| !s.is_empty()),
            received: counter("lastUpdateCount"),
            local: counter("localUpdateCount"),
        }
    }
}

struct Track {
    id: String,
    path: String,
    original: String,
    bytes: u64,
    cloud: bool,
    sampler_capture: bool,
    device: String,
    master: String,
    twin: bool,
}

impl Track {
    fn foreign(&self, evidence: &Evidence) -> bool {
        !self.master.is_empty() && evidence.dbid.as_ref().is_some_and(|id| id != &self.master)
    }

    fn other_device(&self, evidence: &Evidence) -> bool {
        !self.device.is_empty()
            && evidence
                .device
                .as_ref()
                .is_some_and(|id| id != &self.device)
    }

    fn owner(&self, evidence: &Evidence) -> String {
        let mut labels = vec![];
        if !self.device.is_empty() {
            labels.push(format!("Device {}", self.device));
        }
        if !self.master.is_empty() {
            labels.push(format!("Database {}", self.master));
        }
        if self.foreign(evidence) {
            labels.push("Created in another database".into());
        }
        if self.other_device(evidence) {
            labels.push("Owned by another device".into());
        }
        if self.cloud {
            labels.push("Cloud or service entry".into());
        }
        if self.twin {
            labels.push("Cloud/local twin · ambiguous path".into());
        }
        labels.join(" · ")
    }
}

fn tracks(c: &Connection) -> Result<Vec<Track>> {
    // Only fixed names go into the query. Missing optional columns in older
    // libraries leave their observations unavailable.
    let schema = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let optional = [
        "OrgFolderPath",
        "FileSize",
        "ServiceID",
        "CloudID",
        "DeviceID",
        "MasterDBID",
        "FileType",
    ]
    .map(|name| {
        if schema.column_index(name).is_ok() {
            name
        } else {
            "NULL"
        }
    });
    // Match the inbound reader's treatment of an unset deletion flag.
    // These rows are for display only and grant no write-back eligibility.
    let sql = format!(
        "SELECT ID, FolderPath, {} FROM djmdContent WHERE rb_local_deleted=0 OR rb_local_deleted IS NULL",
        optional.join(", ")
    );
    let mut stmt = c.prepare(&sql)?;
    let mut result = stmt
        .query_map([], |row| {
            let text = |i: usize| row.get::<_, Value>(i).map(super::text);
            let path = text(1)?;
            let original = text(2)?;
            let cloud = path.starts_with("/contents_")
                || !matches!(text(4)?.as_str(), "" | "0")
                || !matches!(text(5)?.as_str(), "" | "0")
                || (!original.is_empty() && media::corroborates(&path, &original));
            Ok(Track {
                id: text(0)?,
                path,
                original,
                bytes: text(3)?.parse().unwrap_or(0),
                cloud,
                device: text(6)?,
                master: text(7)?,
                sampler_capture: text(8)? == "64",
                twin: false,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let uploaded: HashSet<_> = result
        .iter()
        .filter(|t| t.cloud && !t.original.is_empty())
        .map(|t| t.original.clone())
        .collect();
    let twins: HashSet<_> = result
        .iter()
        .filter(|t| !t.cloud && uploaded.contains(&t.path))
        .map(|t| t.path.clone())
        .collect();
    for t in &mut result {
        t.twin = twins.contains(if t.cloud { &t.original } else { &t.path });
    }
    Ok(result)
}

/// Called only from the preview worker. Optional evidence must never change
/// field eligibility or the guards compared later under the write lock.
pub(super) fn owners(
    c: &Connection,
    evidence: &Evidence,
    wanted: &HashSet<&str>,
) -> Result<std::collections::HashMap<String, String>> {
    Ok(tracks(c)?
        .into_iter()
        .filter(|t| wanted.contains(t.id.as_str()))
        .filter_map(|t| {
            let owner = t.owner(evidence);
            (!owner.is_empty()).then_some((t.id, owner))
        })
        .collect())
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub health: Vec<String>,
    pub sync: Evidence,
    pub groups: BTreeMap<&'static str, Vec<String>>,
    pub cloud_twins: usize,
}

fn location(
    track: &Track,
    evidence: &Evidence,
    mapping: Option<&MediaMapping>,
) -> (&'static str, Option<String>) {
    let mapped = || {
        mapping?
            .candidate(&track.path, Some(&track.original), track.bytes)
            .map(|p| p.display().to_string())
    };
    if track.cloud {
        return ("Cloud or service", mapped());
    }
    if track.path.starts_with("/Contents/Loopmasters/") {
        return ("Bundled content", None);
    }
    let path = Path::new(&track.path);
    // No directory walk, network shares, linked paths or placeholder hydration.
    let exact = if media::native_audio_path(path) {
        plain_entry(path).ok()
    } else {
        None
    };
    if matches!(exact, Some(Some(ref meta)) if meta.is_file()) {
        return ("Present here", None);
    }
    if let Some(candidate) = mapped() {
        return ("Relocation candidate", Some(candidate));
    }
    if track.other_device(evidence) || track.foreign(evidence) {
        return ("Other device or database", None);
    }
    if matches!(exact, Some(None)) {
        return ("Missing here", None);
    }
    ("Unverified", None)
}

fn statistics(c: &Connection) -> Result<String> {
    let exists: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sqlite_stat1')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok("Planner statistics (sqlite_stat1) absent".into());
    }
    let mut stmt = c.prepare("SELECT stat FROM sqlite_stat1 WHERE idx IS NOT NULL")?;
    let mut rows = stmt.query([])?;
    let (mut total, mut flags) = (0, 0);
    while let Some(row) = rows.next()? {
        total += 1;
        // SQLite records row count followed by average rows per leading key.
        // Estimate low cardinality without scanning every indexed column.
        let stat: String = row.get(0)?;
        let mut values = stat.split_whitespace().map(str::parse::<u64>);
        if let (Some(Ok(n)), Some(Ok(per_key))) = (values.next(), values.next()) {
            if n >= 100 && per_key > 0 && n.div_ceil(per_key) <= 20 {
                flags += 1;
            }
        }
    }
    Ok(format!("Planner statistics present · Index entries {total} · Estimated low-cardinality indexes {flags} (at most 20 distinct leading values on 100+ rows)"))
}

// SQLCipher can answer PRAGMA page_size with a decimal string, whereas
// ordinary SQLite returns an integer. Reject invalid counts in either form.
fn page_counter(c: &Connection, sql: &str) -> Result<u64> {
    match c.query_row(sql, [], |r| r.get::<_, Value>(0))? {
        Value::Integer(n) => Ok(n.try_into()?),
        Value::Text(s) => Ok(s.trim().parse()?),
        _ => anyhow::bail!("Invalid snapshot page counter"),
    }
}

pub(crate) fn inspect(source: &Path, mapping: Option<&MediaMapping>) -> Result<Report> {
    ensure!(
        !super::writeback::pending(source)?,
        "Recover the interrupted write-back first."
    );
    let root = tempfile::tempdir()?;
    let snapshot = super::snapshot(source, root.path())?;
    let file = snapshot.path().join("master.db");
    let encrypted = super::snapshot_cipher_salt(&file)?.is_some();
    let c = super::open_checked_snapshot(&file, encrypted, false, None)?;
    let start = Instant::now();
    let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    ensure!(check == "ok", "The snapshot failed quick_check.");
    let elapsed = start.elapsed().as_millis();
    let page = page_counter(&c, "PRAGMA page_size")?;
    let free = page_counter(&c, "PRAGMA freelist_count")?;
    ensure!(page > 0, "Invalid snapshot page size.");
    let size = file.metadata()?.len();
    let setting = |sql| {
        c.query_row(sql, [], |r| r.get::<_, Value>(0))
            .ok()
            .map(super::text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into())
    };
    let engine = if encrypted { "SQLCipher" } else { "SQLite" };
    let settings = if encrypted {
        format!(
            "Cipher page size {} · KDF {} · iterations {} · HMAC {}",
            setting("PRAGMA cipher_page_size"),
            setting("PRAGMA cipher_kdf_algorithm"),
            setting("PRAGMA kdf_iter"),
            setting("PRAGMA cipher_hmac_algorithm")
        )
    } else {
        format!("Unencrypted SQLite · Page size {page}")
    };
    let mut report = Report {
        health: vec![
            format!("master.db · {size} bytes · Free pages in snapshot {free} ({} bytes)", free.saturating_mul(page)),
            format!("Read-only {engine} snapshot · integrity check passed · quick_check passed in {elapsed} ms"),
            settings,
            statistics(&c)?,
        ],
        sync: Evidence::read(&c),
        ..Report::default()
    };
    let sampler_ids = super::rows(
        &c,
        "SELECT ContentID FROM djmdSongSampler WHERE rb_local_deleted=0 OR rb_local_deleted IS NULL",
    )
    .or_else(|_| super::rows(&c, "SELECT ContentID FROM djmdSongSampler"))
    .unwrap_or_default()
    .into_iter()
    .filter_map(|mut r| r.remove("ContentID").map(super::text))
    .collect::<HashSet<_>>();
    let tracks = tracks(&c)?;
    drop(c);
    snapshot.close()?;
    for t in tracks {
        let (group, candidate) = location(&t, &report.sync, mapping);
        if t.twin && t.cloud {
            report.cloud_twins += 1;
        }
        let mut line = format!("#{} · {}", t.id, t.path);
        if let Some(target) = candidate {
            line.push_str(&format!(" → {target}"));
        }
        if t.sampler_capture {
            line.push_str(" · Sampler capture");
        }
        if sampler_ids.contains(&t.id) {
            line.push_str(" · Sampler slot reference");
        }
        if t.twin {
            line.push_str(" · Cloud/local twin");
        }
        if t.cloud && !t.original.is_empty() {
            line.push_str(&format!(" · Original {}", t.original));
        }
        report.groups.entry(group).or_default().push(line);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rbimport::{MASTER_DB_KEY, REQUIRED_SCHEMA};

    #[test]
    fn page_counters_accept_sqlite_integers_and_sqlcipher_text() -> Result<()> {
        let c = Connection::open_in_memory()?;
        assert_eq!(page_counter(&c, "SELECT '4096'")?, 4096);
        assert_eq!(page_counter(&c, "SELECT 0")?, 0);
        for sql in [
            "SELECT -1",
            "SELECT '-1'",
            "SELECT NULL",
            "SELECT 'unknown'",
        ] {
            assert!(page_counter(&c, sql).is_err());
        }
        Ok(())
    }

    #[test]
    fn encrypted_wal_audit_classifies_locations_and_never_mutates_the_source() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        let source = dir.join("desktop");
        let music = dir.join("music");
        std::fs::create_dir(&source)?;
        std::fs::create_dir(&music)?;
        let song = music.join("song.wav");
        let missing = music.join("missing.wav");
        std::fs::write(&song, b"song")?;
        let db = Connection::open(source.join("master.db"))?;
        db.pragma_update(None, "key", MASTER_DB_KEY)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
        for (table, cols) in REQUIRED_SCHEMA {
            db.execute(&format!("CREATE TABLE {table} ({})", cols.join(", ")), [])?;
        }
        db.execute_batch(
            "
            ALTER TABLE djmdContent ADD COLUMN OrgFolderPath;
            ALTER TABLE djmdContent ADD COLUMN FileSize;
            ALTER TABLE djmdContent ADD COLUMN ServiceID;
            ALTER TABLE djmdContent ADD COLUMN DeviceID;
            ALTER TABLE djmdContent ADD COLUMN MasterDBID;
            CREATE TABLE djmdProperty(DBID,DeviceID);
            INSERT INTO djmdProperty VALUES (1,101);
            CREATE TABLE djmdDevice(ID,Name,rb_local_deleted);
            INSERT INTO djmdDevice VALUES (101,'Local',0),(102,'Other',NULL),(103,'Removed',1);
            CREATE TABLE djmdSongSampler(ContentID,rb_local_deleted);
            INSERT INTO djmdSongSampler VALUES (1,NULL),(3,1),(4,0);
            PRAGMA wal_checkpoint(TRUNCATE);
        ",
        )?;
        let insert = "INSERT INTO djmdContent(ID, FolderPath, OrgFolderPath, FileSize, ServiceID, DeviceID, MasterDBID, rb_local_deleted)
            VALUES (1,?1,NULL,4,0,101,1,NULL), (2,'/album/song.wav',?1,4,2,102,2,0),
            (3,?2,NULL,4,0,101,1,0), (4,'D:/old/song.wav',NULL,4,0,101,1,0),
            (5,'D:/old/song.wav',NULL,42,0,102,2,0), (6,'/contents_1/path.wav',NULL,4,NULL,101,1,0),
            (7,?1,NULL,4,0,101,1,1), (8,'/Contents/Loopmasters/Demo.wav',NULL,4,0,101,1,0)";
        db.execute(
            insert,
            [
                song.to_string_lossy().as_ref(),
                missing.to_string_lossy().as_ref(),
            ],
        )?;
        db.execute("UPDATE djmdContent SET FileType=64 WHERE ID IN (3,4)", [])?;
        let files = || {
            ["master.db", "master.db-wal", "master.db-shm"]
                .map(|name| std::fs::read(source.join(name)).unwrap())
        };
        let before = files();
        assert!(!before[1].is_empty());
        let report = inspect(&source, Some(&MediaMapping::new("D:/old", music)?))?;
        assert_eq!(files(), before);
        assert_eq!(report.groups.values().map(Vec::len).sum::<usize>(), 7);
        assert_eq!(report.groups["Cloud or service"].len(), 2);
        assert_eq!(report.cloud_twins, 1);
        assert_eq!(report.sync.devices, ["Local (101)", "Other (102)"]);
        let present = &report.groups["Present here"][0];
        assert!(present.contains("Sampler slot reference"));
        assert!(!present.contains("Sampler capture"));
        let missing = &report.groups["Missing here"][0];
        assert!(missing.contains("Sampler capture"));
        assert!(!missing.contains("Sampler slot reference"));
        let relocated = &report.groups["Relocation candidate"][0];
        assert!(
            relocated.contains("Sampler capture") && relocated.contains("Sampler slot reference")
        );
        assert!(report.groups["Relocation candidate"][0].starts_with("#4 "));
        assert!(report.groups["Missing here"][0].starts_with("#3 "));
        assert!(report.groups["Other device or database"][0].starts_with("#5 "));
        assert!(report.groups["Bundled content"][0].starts_with("#8 "));
        assert!(report
            .health
            .iter()
            .any(|s| s.contains("quick_check passed")));
        assert!(report
            .health
            .iter()
            .any(|s| s.contains("sqlite_stat1) absent")));
        Ok(())
    }

    #[test]
    fn existing_statistics_and_missing_sync_tables_are_neutral_observations() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(
            "CREATE TABLE djmdContent (ID,FolderPath,rb_local_deleted);
            CREATE INDEX flags ON djmdContent(rb_local_deleted);
            WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<120)
            INSERT INTO djmdContent SELECT n,'/songs/'||n,n%2 FROM t;
            ANALYZE; PRAGMA query_only=ON;",
        )?;
        let evidence = Evidence::read(&c);
        assert!(
            evidence.last_sync.is_none() && evidence.received.is_none() && evidence.local.is_none()
        );
        assert!(evidence.devices.is_empty());
        assert_eq!(tracks(&c)?.len(), 60);
        assert!(owners(&c, &evidence, &HashSet::from(["2"]))?.is_empty());
        assert!(statistics(&c)?.contains("Index entries 1 · Estimated low-cardinality indexes 1"));
        Ok(())
    }
}
