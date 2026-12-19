//! Read-only checks before any write to the desktop `master.db` (#212).
//!
//! They read what the library records about linked computers and Cloud Library
//! Sync progress. A finding can hold a write or ask the user to confirm that
//! other computers are quiet. Nothing here ever makes a field eligible.
//!
//! `agentRegistry` also stores a sync credential. Only the three allow-listed
//! rows are read, through [`Evidence::read`].
use super::super::audit::Evidence;
use anyhow::{bail, Result};
use rusqlite::Connection;

/// Recordbox's interface is in English. The preflight's user-facing sentences
/// live here so a later translation has one place to start.
pub(crate) mod text {
    pub const SYNC_UNREADABLE: &str = "Cloud Library Sync progress cannot be read from this library. Write-back is held. Open AlphaTheta Rekordbox, let sync finish, quit it and its agent, then compare again.";
    pub const SYNC_PENDING: &str = "changed rows have not reached Cloud Library Sync yet (their usn is above lastUpdateCount). Write-back is held because sync could overwrite this change or lose it. Open AlphaTheta Rekordbox on this computer, let sync finish, quit it and its agent, then compare again.";
    pub const COUNTER_BEHIND: &str = "rekordbox's local change counter (localUpdateCount) is below a row's rb_local_usn. Write-back is held because a new change could reuse a change number. Open AlphaTheta Rekordbox once, quit it and its agent, then compare again.";
    pub const DEVICES: &str = "rekordbox recorded more than one device for this library";
    pub const SYNCED: &str = "This library uses Cloud Library Sync. Another computer can change the same tracks before it receives this write";
    pub const FOREIGN: &str =
        "tracks in this write-back were created on another computer or in another database";
    pub const CANNOT_SEE: &str = "Recordbox cannot see other computers. A computer set up as a clone of this one shares its identifiers and is not listed.";
    pub const CONFIRM: &str = "AlphaTheta Rekordbox is closed, or Cloud Library Sync is paused, on every other computer that uses this library";
    pub const NOT_CONFIRMED: &str = "Confirm that AlphaTheta Rekordbox is closed, or Cloud Library Sync is paused, on every other computer that uses this library. No selected edits were applied.";
    pub const CHANGED: &str = "The library's devices or sync state changed since the review. No selected edits were applied. Compare again.";
    pub const TWIN: &str = "This file also has a cloud entry in rekordbox (a cloud twin). A deck on the computer that holds the file opens the local entry; other computers open the cloud entry, and XML imports update the older one. Write-back is held for both entries.";
}

/// Library-wide findings, shown in the review and checked again under the
/// native writer lock before the recovery copy is made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Preflight {
    /// No write may proceed while this is set.
    pub hold: Option<String>,
    /// Facts the user must confirm before writing. Empty when the library
    /// shows no sign of another computer.
    pub linked: Vec<String>,
}

impl Preflight {
    /// `ids` are the native `djmdContent.ID` values that could be written.
    pub(super) fn read(c: &Connection, ids: &[&str]) -> Self {
        let evidence = Evidence::read(c);
        let mut out = Self {
            hold: match sync_hold(c, &evidence) {
                Ok(hold) => hold,
                Err(error) => Some(format!("{} ({error:#})", text::SYNC_UNREADABLE)),
            },
            linked: vec![],
        };
        if evidence.devices.len() > 1 {
            out.linked.push(format!(
                "{}: {}.",
                text::DEVICES,
                evidence.devices.join(", ")
            ));
        }
        if evidence.last_sync.is_some() || evidence.received.is_some() {
            let last = evidence.last_sync.as_deref().unwrap_or("time not recorded");
            out.linked
                .push(format!("{} (last sync {last}).", text::SYNCED));
        }
        match foreign(c, &evidence, ids) {
            Ok(0) => {}
            Ok(n) => out.linked.push(format!("{n} {}.", text::FOREIGN)),
            // Ownership columns differ between versions. An unreadable answer
            // asks for the same confirmation as a foreign owner.
            Err(_) => out.linked.push(format!(
                "Track owners could not be read. {}",
                text::CANNOT_SEE
            )),
        }
        if !out.linked.is_empty() {
            out.linked.push(text::CANNOT_SEE.into());
        }
        out
    }

    pub(crate) fn needs_confirmation(&self) -> bool {
        !self.linked.is_empty()
    }

    /// Called under the writer lock with the selected rows. `reviewed` is the
    /// result the user saw.
    pub(super) fn enforce(&self, reviewed: &Self, confirmed: bool) -> Result<()> {
        if let Some(hold) = &self.hold {
            bail!("{hold}");
        }
        if self.needs_confirmation() {
            if !confirmed {
                bail!(text::NOT_CONFIRMED);
            }
            if !reviewed.needs_confirmation() {
                bail!(text::CHANGED);
            }
        }
        Ok(())
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Tables that carry `column`, read from the schema rather than a fixed list,
/// so a table added by a later rekordbox release is covered too.
fn tables_with(c: &Connection, column: &str) -> Result<Vec<String>> {
    let mut names = c.prepare(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
    )?;
    let names = names
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = vec![];
    for name in names {
        if name.eq_ignore_ascii_case("agentRegistry") {
            continue;
        }
        let probe = c.prepare(&format!("SELECT * FROM {} LIMIT 0", quoted(&name)))?;
        if probe.column_index(column).is_ok() {
            out.push(name);
        }
    }
    Ok(out)
}

/// Measured on rekordbox 7.3.0: a change has reached the cloud when its row's
/// `usn` is at or below `lastUpdateCount`, and `localUpdateCount` is at or
/// above every `rb_local_usn` (#212). Tombstones count as changes.
fn sync_hold(c: &Connection, evidence: &Evidence) -> Result<Option<String>> {
    if evidence.last_sync.is_some() && evidence.received.is_none() {
        return Ok(Some(text::SYNC_UNREADABLE.into()));
    }
    if let Some(received) = evidence.received {
        let mut pending = 0i64;
        for table in tables_with(c, "usn")? {
            let sql = format!("SELECT count(*) FROM {} WHERE usn>?1", quoted(&table));
            pending += c.query_row(&sql, [received], |r| r.get::<_, i64>(0))?;
        }
        if pending > 0 {
            return Ok(Some(format!("{pending} {}", text::SYNC_PENDING)));
        }
    }
    if let Some(local) = evidence.local {
        for table in tables_with(c, "rb_local_usn")? {
            let sql = format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE typeof(rb_local_usn)='integer' AND rb_local_usn>?1)",
                quoted(&table)
            );
            if c.query_row(&sql, [local], |r| r.get::<_, bool>(0))? {
                return Ok(Some(text::COUNTER_BEHIND.into()));
            }
        }
    }
    Ok(None)
}

/// Entries recorded as owned by another device or created by another database.
fn foreign(c: &Connection, evidence: &Evidence, ids: &[&str]) -> Result<usize> {
    let (dbid, device) = evidence.identity();
    if ids.is_empty() || (dbid.is_none() && device.is_none()) {
        return Ok(0);
    }
    let probe = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let column = |name: &'static str| probe.column_index(name).map(|_| name).unwrap_or("NULL");
    let sql = format!(
        "SELECT CAST({} AS TEXT), CAST({} AS TEXT) FROM djmdContent WHERE ID=?1",
        column("DeviceID"),
        column("MasterDBID")
    );
    drop(probe);
    let mut st = c.prepare(&sql)?;
    let mut n = 0;
    for id in ids {
        let owner = st
            .query_row([id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            })
            .ok();
        let Some((row_device, row_db)) = owner else {
            continue;
        };
        let differs = |row: Option<String>, mine: Option<&str>| matches!((row.as_deref(), mine), (Some(r), Some(m)) if !r.is_empty() && r != m);
        if differs(row_device, device) || differs(row_db, dbid) {
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE djmdContent(ID TEXT, DeviceID, MasterDBID, usn INTEGER, rb_local_usn INTEGER, rb_local_deleted INTEGER);
             CREATE TABLE djmdCue(ID TEXT, usn INTEGER, rb_local_usn INTEGER);
             CREATE TABLE agentRegistry(registry_id TEXT, int_1 INTEGER, date_1 TEXT);
             INSERT INTO agentRegistry VALUES ('localUpdateCount', 40, NULL), ('agentCredentials', 7, 'secret-never-read');
             INSERT INTO djmdContent VALUES ('1', 1, 42, NULL, 10, 0);",
        )
        .unwrap();
        c
    }

    #[test]
    fn a_library_without_sync_or_other_devices_needs_nothing() {
        let c = library();
        let p = Preflight::read(&c, &["1"]);
        assert_eq!(p, Preflight::default());
        p.enforce(&p, false).unwrap();
    }

    #[test]
    fn rows_above_last_update_count_hold_every_write_including_tombstones() {
        let c = library();
        c.execute_batch(
            "INSERT INTO agentRegistry VALUES ('lastUpdateCount', 100, NULL), ('lastSyncTime', NULL, '2026-12-13 10:00:00');
             UPDATE djmdContent SET usn=100;
             INSERT INTO djmdCue VALUES ('c', 101, 12);
             INSERT INTO djmdContent VALUES ('gone', 1, 42, 102, 13, 1);",
        )
        .unwrap();
        let p = Preflight::read(&c, &["1"]);
        let hold = p.hold.as_deref().expect("sync is unfinished");
        assert!(hold.starts_with("2 changed rows"), "{hold}");
        assert!(p
            .enforce(&p, true)
            .unwrap_err()
            .to_string()
            .contains("Write-back is held"));
        c.execute(
            "UPDATE agentRegistry SET int_1=102 WHERE registry_id='lastUpdateCount'",
            [],
        )
        .unwrap();
        let p = Preflight::read(&c, &["1"]);
        assert_eq!(p.hold, None);
        assert!(
            p.needs_confirmation(),
            "a synced library still needs the linked-computer confirmation"
        );
        assert!(!format!("{p:?}").contains("secret-never-read"));
    }

    #[test]
    fn a_sync_time_without_a_readable_update_count_holds() {
        let c = library();
        c.execute(
            "INSERT INTO agentRegistry VALUES ('lastSyncTime', NULL, '2026-12-13')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO agentRegistry VALUES ('lastUpdateCount', NULL, NULL)",
            [],
        )
        .unwrap();
        assert_eq!(
            Preflight::read(&c, &[]).hold.as_deref(),
            Some(text::SYNC_UNREADABLE)
        );
    }

    #[test]
    fn a_local_counter_behind_its_rows_holds() {
        let c = library();
        c.execute("INSERT INTO djmdCue VALUES ('c', NULL, 41)", [])
            .unwrap();
        assert_eq!(
            Preflight::read(&c, &[]).hold.as_deref(),
            Some(text::COUNTER_BEHIND)
        );
    }

    #[test]
    fn linked_computers_and_foreign_owners_need_confirmation_before_writing() {
        let c = library();
        c.execute_batch(
            "CREATE TABLE djmdProperty(DBID, DeviceID); INSERT INTO djmdProperty VALUES (42, 1);
             CREATE TABLE djmdDevice(ID, Name); INSERT INTO djmdDevice VALUES (1, 'Studio');
             INSERT INTO djmdContent VALUES ('2', 2, 24, NULL, 11, 0);",
        )
        .unwrap();
        let mine = Preflight::read(&c, &["1"]);
        assert!(!mine.needs_confirmation(), "{mine:?}");
        let theirs = Preflight::read(&c, &["1", "2"]);
        assert!(theirs.linked[0]
            .starts_with("1 tracks in this write-back were created on another computer"));
        assert!(theirs
            .enforce(&theirs, false)
            .unwrap_err()
            .to_string()
            .contains("Confirm that AlphaTheta Rekordbox is closed"));
        theirs.enforce(&theirs, true).unwrap();
        // A confirmation given for a review that showed nothing does not cover a new finding.
        assert!(theirs
            .enforce(&mine, true)
            .unwrap_err()
            .to_string()
            .contains("changed since the review"));
        c.execute("INSERT INTO djmdDevice VALUES (2, 'Laptop')", [])
            .unwrap();
        let devices = Preflight::read(&c, &["1"]);
        assert!(
            devices.linked[0].contains("Studio (1), Laptop (2)"),
            "{devices:?}"
        );
        assert_eq!(
            devices.linked.last().map(String::as_str),
            Some(text::CANNOT_SEE)
        );
    }
}
