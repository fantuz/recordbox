//! Optional observations from a verified desktop snapshot. Never use these
//! hints to infer a safe write or to resolve a track identity by path. The
//! write-back preflight may use them to hold a write, never to allow one.
use super::{
    media::{self, MediaMapping},
    text,
};
use anyhow::Result;
use rusqlite::{types::Value, Connection};
use std::collections::HashSet;
use std::path::Path;

pub(crate) mod health;
pub(crate) mod locations;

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
                let id = text(r.get(0)?);
                let name = text(r.get(1)?);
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
                .map(text)
                .filter(|s| !s.is_empty()),
            device: c
                .query_row("SELECT DeviceID FROM djmdProperty LIMIT 1", [], |r| {
                    r.get(0)
                })
                .ok()
                .map(text)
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
    cloud: bool,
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
        "ServiceID",
        "CloudID",
        "DeviceID",
        "MasterDBID",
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
                || !matches!(text(3)?.as_str(), "" | "0")
                || !matches!(text(4)?.as_str(), "" | "0")
                || (!original.is_empty() && media::corroborates(&path, &original));
            Ok(Track {
                id: text(0)?,
                path,
                original,
                cloud,
                device: text(5)?,
                master: text(6)?,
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

/// The library health panel's check (#201): a private snapshot of the
/// library in `dir`, its analysis folder `share`, the import's music folder
/// `mapping` and the panel's folders to look under. `progress` reports where
/// it is and carries the cancel request. See [`health`].
pub(crate) fn inspect(
    dir: &Path,
    share: &Path,
    mapping: Option<&MediaMapping>,
    remaps: &[locations::Remap],
    progress: &locations::Progress,
) -> Result<health::Report> {
    health::inspect(dir, share, mapping, remaps, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_sync_tables_are_neutral_observations() -> Result<()> {
        let c = Connection::open_in_memory()?;
        c.execute_batch(
            "CREATE TABLE djmdContent (ID,FolderPath,rb_local_deleted);
            WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<120)
            INSERT INTO djmdContent SELECT n,'/songs/'||n,n%2 FROM t;
            PRAGMA query_only=ON;",
        )?;
        let evidence = Evidence::read(&c);
        assert!(
            evidence.last_sync.is_none() && evidence.received.is_none() && evidence.local.is_none()
        );
        assert!(evidence.devices.is_empty());
        assert_eq!(tracks(&c)?.len(), 60);
        assert!(owners(&c, &evidence, &HashSet::from(["2"]))?.is_empty());
        Ok(())
    }
}
