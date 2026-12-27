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
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeSet;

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
    pub const OWNERS_UNKNOWN: &str = "Recordbox could not read the track owner or this library's identity (djmdProperty). These tracks may belong to another computer.";
    pub const CHANGED_SINCE_SYNC: &str = "This track changed on this computer after the last completed Cloud Library Sync, so the change has not been uploaded yet. Write-back is held for this track. Open AlphaTheta Rekordbox, let sync finish, quit it and its agent, then compare again. If Cloud Library Sync is no longer used for this library on any computer, confirm that in the review.";
    pub const SYNC_RETIRED: &str =
        "Cloud Library Sync is no longer used for this library on any computer";
    pub const STALE_ROW: &str = "Eligible after confirmation: this track changed after the last Cloud Library Sync. Let rekordbox sync first, or confirm that sync is no longer used.";
    pub const UNKNOWN_SERVICE: &str = "Some tracks record a service other than rekordbox's Dropbox cloud (ServiceID other than 0 or 2, or a CloudID). Recordbox has no evidence of how they sync.";
    pub const TWIN: &str = "This file also has a cloud entry in rekordbox (a cloud twin). A deck on the computer that holds the file opens the local entry; other computers open the cloud entry, and XML imports update the older one. Write-back is held for both entries.";
}

/// Keep both ID tokens even if one is malformed. Confirming an unreadable
/// owner must not authorize a different unreadable owner on the same track.
type Owner = (String, Option<Vec<u8>>, Option<Vec<u8>>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReviewedProgress {
    last_sync: Option<String>,
    received: Option<i64>,
    local: Option<i64>,
}

/// What the library records about other computers. Under the writer lock the
/// findings for the selected tracks must be covered by those the user reviewed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Findings {
    /// Active `djmdDevice` rows, when there is more than one.
    devices: BTreeSet<String>,
    /// Any evidence that the library has used Cloud Library Sync.
    synced: bool,
    /// Sync values shown to the user, compared again under the writer lock.
    progress: Option<ReviewedProgress>,
    /// Checked native IDs that another device or database owns.
    foreign: BTreeSet<Owner>,
    /// Owners are recorded on tracks but could not be compared.
    owners_unknown: BTreeSet<Owner>,
    /// Entries with a service other than rekordbox's Dropbox cloud.
    unknown_service: bool,
}

impl Findings {
    fn any(&self) -> bool {
        !self.devices.is_empty()
            || self.synced
            || !self.foreign.is_empty()
            || !self.owners_unknown.is_empty()
            || self.unknown_service
    }

    /// Everything here was also in `reviewed`.
    fn covered_by(&self, reviewed: &Self) -> bool {
        self.devices.is_subset(&reviewed.devices)
            && (!self.synced || reviewed.synced)
            && self.foreign.is_subset(&reviewed.foreign)
            && self.owners_unknown.is_subset(&reviewed.owners_unknown)
            && (!self.unknown_service || reviewed.unknown_service)
    }
}

/// Sync state shared with the per-track checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SyncState {
    /// `lastSyncTime`, `lastUpdateCount`, any row with a `usn`, or any cloud entry.
    pub(super) recorded: bool,
    /// `lastSyncTime` as recorded, when present.
    pub(super) last_sync: Option<String>,
    /// Entries with a service other than rekordbox's Dropbox cloud.
    pub(super) unknown_service: bool,
}

impl SyncState {
    pub(super) fn read(c: &Connection, evidence: &Evidence) -> Result<Self> {
        let mut recorded = evidence.invalid_progress
            || evidence.last_sync.is_some()
            || evidence.received.is_some();
        if !recorded {
            for table in tables_with(c, "usn")? {
                let sql = format!(
                    "SELECT EXISTS(SELECT 1 FROM {} WHERE usn IS NOT NULL)",
                    quoted(&table)
                );
                if c.query_row(&sql, [], |r| r.get::<_, bool>(0))? {
                    recorded = true;
                    break;
                }
            }
        }
        let (cloud, unknown_service) = service_entries(c)?;
        Ok(Self {
            recorded: recorded || cloud,
            last_sync: evidence.last_sync.clone(),
            unknown_service,
        })
    }

    /// A heuristic, chosen to fail safe: a local change made after the last
    /// completed sync has not been uploaded, whoever made it (an earlier
    /// Recordbox write-back included). Timestamps that cannot be compared count
    /// as changed. It assumes rekordbox writes `updated_at` and `lastSyncTime`
    /// as true UTC (both carry `+00:00` in the public catalogs).
    ///
    /// The public v6 catalog shows its limits in both directions. Rows received
    /// during a sync can carry an `updated_at` after `lastSyncTime`, which holds
    /// them until the next sync (safe). Rows before `lastSyncTime` can have no
    /// `usn` at all, perhaps content never uploaded. And a library that synced
    /// once but no longer can (a lapsed subscription) would hold every touched
    /// track for good, which is why the user can confirm that sync is no longer
    /// used; that lifts only this hold.
    pub(super) fn changed_since_sync(&self, updated_at: Option<&str>) -> bool {
        if !self.recorded {
            return false;
        }
        let parse =
            |s: &str| chrono::DateTime::parse_from_str(s.trim(), "%Y-%m-%d %H:%M:%S%.f %:z").ok();
        match (
            self.last_sync.as_deref().and_then(parse),
            updated_at.and_then(parse),
        ) {
            (Some(last), Some(row)) => row > last,
            _ => true,
        }
    }
}

/// Active entries in rekordbox's cloud: `ServiceID` 2 (Dropbox, both the
/// `/contents_…` and the Dropbox-relative path forms) or an uploaded
/// `/contents_` path. Other service values or a `CloudID` are counted apart:
/// there is no evidence of how such entries sync, so they ask for
/// confirmation instead of being read as sync state.
fn service_entries(c: &Connection) -> Result<(bool, bool)> {
    let probe = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let has = |name: &str| probe.column_index(name).is_ok();
    let service = if has("ServiceID") {
        "coalesce(CAST(ServiceID AS TEXT),'')"
    } else {
        "''"
    };
    let cloud_id = if has("CloudID") {
        "coalesce(CAST(CloudID AS TEXT),'')"
    } else {
        "''"
    };
    let active = if has("rb_local_deleted") {
        "coalesce(rb_local_deleted,0)=0 AND "
    } else {
        ""
    };
    drop(probe);
    // A NULL path must not hide an unknown service from the NOT clause.
    let cloud =
        format!("(coalesce(FolderPath,'') LIKE '/contents\\_%' ESCAPE '\\' OR {service}='2')");
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM djmdContent WHERE {active}{cloud}),
                EXISTS(SELECT 1 FROM djmdContent WHERE {active}NOT {cloud}
                       AND ({service} NOT IN ('','0') OR {cloud_id} NOT IN ('','0')))"
    );
    Ok(c.query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?)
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
    findings: Findings,
}

impl Preflight {
    /// `ids` are the native `djmdContent.ID` values that could be written.
    pub(super) fn read(c: &Connection, ids: &[&str]) -> Self {
        let evidence = Evidence::read(c);
        let mut findings = Findings::default();
        let hold = match SyncState::read(c, &evidence).and_then(|sync| {
            findings.synced = sync.recorded;
            findings.unknown_service = sync.unknown_service;
            sync_hold(c, &evidence, &sync)
        }) {
            Ok(hold) => hold,
            Err(error) => {
                findings.synced = true;
                Some(format!("{} ({error:#})", text::SYNC_UNREADABLE))
            }
        };
        if evidence.devices.len() > 1 {
            findings.devices = evidence.devices.iter().cloned().collect();
        }
        if check_owners(c, &evidence, ids, &mut findings).is_err() {
            findings
                .owners_unknown
                .extend(ids.iter().map(|id| ((*id).to_owned(), None, None)));
        }
        let mut linked = vec![];
        if !findings.devices.is_empty() {
            linked.push(format!(
                "{}: {}.",
                text::DEVICES,
                evidence.devices.join(", ")
            ));
        }
        if findings.synced {
            let last = evidence.last_sync.as_deref().unwrap_or("time not recorded");
            findings.progress = Some(ReviewedProgress {
                last_sync: evidence.last_sync.clone(),
                received: evidence.received,
                local: evidence.local,
            });
            let count =
                |v: Option<i64>| v.map_or_else(|| "unavailable".to_owned(), |n| n.to_string());
            linked.push(format!(
                "{} (last sync {last}, lastUpdateCount {}, localUpdateCount {}).",
                text::SYNCED,
                count(evidence.received),
                count(evidence.local)
            ));
        }
        if !findings.foreign.is_empty() {
            linked.push(format!("{} {}.", findings.foreign.len(), text::FOREIGN));
        }
        if !findings.owners_unknown.is_empty() {
            linked.push(text::OWNERS_UNKNOWN.into());
        }
        if findings.unknown_service {
            linked.push(text::UNKNOWN_SERVICE.into());
        }
        if findings.any() {
            linked.push(text::CANNOT_SEE.into());
        }
        Self {
            hold,
            linked,
            findings,
        }
    }

    pub(crate) fn needs_confirmation(&self) -> bool {
        self.findings.any()
    }

    /// A review that recorded sync, for interface tests.
    #[cfg(test)]
    pub(crate) fn synced_for_test(hold: Option<String>, line: &str) -> Self {
        Self {
            hold,
            linked: vec![line.into()],
            findings: Findings {
                synced: true,
                ..Findings::default()
            },
        }
    }

    /// Called under the writer lock with the selected rows. `reviewed` is the
    /// result the user saw and confirmed. A finding that the review did not
    /// show (a new device, recorded sync, or another selected track owned
    /// elsewhere) stops the write so the user can review it.
    pub(super) fn enforce(&self, reviewed: &Self, confirmed: bool) -> Result<()> {
        if let Some(hold) = &self.hold {
            bail!("{hold}");
        }
        if self.findings.progress != reviewed.findings.progress {
            bail!(text::CHANGED);
        }
        if self.needs_confirmation() {
            if !confirmed {
                bail!(text::NOT_CONFIRMED);
            }
            if !self.findings.covered_by(&reviewed.findings) {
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

/// The snapshot and the write guard count the same rows, including tombstones.
/// `tables_with` excludes agentRegistry, which contains credentials.
fn pending_rows(c: &Connection, received: i64) -> Result<i64> {
    let mut pending = 0i64;
    for table in tables_with(c, "usn")? {
        let sql = format!("SELECT count(*) FROM {} WHERE usn>?1", quoted(&table));
        pending += c.query_row(&sql, [received], |r| r.get::<_, i64>(0))?;
    }
    Ok(pending)
}

/// A missing counter on a library with sync evidence is unknown, not zero.
/// A count describes only the snapshot and never authorizes a write.
pub(in crate::rbimport) fn snapshot_pending(
    c: &Connection,
    evidence: &Evidence,
) -> Result<Option<i64>> {
    if evidence.invalid_progress {
        bail!(text::SYNC_UNREADABLE);
    }
    if !SyncState::read(c, evidence)?.recorded {
        return Ok(None);
    }
    let Some(received) = evidence.received else {
        bail!(text::SYNC_UNREADABLE);
    };
    pending_rows(c, received).map(Some)
}

/// Measured on rekordbox 7.3.0: a change has reached the cloud when its row's
/// `usn` is at or below `lastUpdateCount`, and `localUpdateCount` is at or
/// above every `rb_local_usn` (#212). Tombstones count as changes.
fn sync_hold(c: &Connection, evidence: &Evidence, sync: &SyncState) -> Result<Option<String>> {
    if evidence.invalid_progress || (sync.recorded && evidence.received.is_none()) {
        return Ok(Some(text::SYNC_UNREADABLE.into()));
    }
    if let Some(received) = evidence.received {
        let pending = pending_rows(c, received)?;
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

/// Compare every recorded dimension independently. A matching database
/// alone cannot vouch for an unreadable device, or vice versa.
fn check_owners(
    c: &Connection,
    evidence: &Evidence,
    ids: &[&str],
    findings: &mut Findings,
) -> Result<()> {
    let probe = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let recorded = |name: &'static str| probe.column_index(name).map(|_| name).ok();
    let (device_col, db_col) = (recorded("DeviceID"), recorded("MasterDBID"));
    drop(probe);
    let (dbid, device) = evidence.identity();
    if ids.is_empty() || (device_col.is_none() && db_col.is_none()) {
        return Ok(());
    }
    let unique = c
        .query_row("SELECT count(*)=1 FROM djmdProperty", [], |r| {
            r.get::<_, bool>(0)
        })
        .unwrap_or(false);
    let sql = format!(
        "SELECT CAST({} AS TEXT), CAST({} AS TEXT) FROM djmdContent WHERE ID=?1",
        device_col.unwrap_or("NULL"),
        db_col.unwrap_or("NULL")
    );
    let mut st = c.prepare(&sql)?;
    for id in ids {
        let owner = st
            .query_row([id], |r| {
                // CAST gives numeric and textual IDs the same spelling. Read
                // the bytes before decoding each dimension independently.
                Ok((
                    r.get_ref(0)?.as_bytes_or_null()?.map(<[u8]>::to_vec),
                    r.get_ref(1)?.as_bytes_or_null()?.map(<[u8]>::to_vec),
                ))
            })
            .optional();
        let (row_device, row_db) = match owner {
            Ok(Some(pair)) => pair,
            Ok(None) => continue,
            Err(_) => (None, None),
        };
        let compare = |row: Option<&[u8]>, mine: Option<&str>| {
            let token = std::str::from_utf8(row?)
                .ok()
                .filter(|s| !s.trim().is_empty())?;
            Some(token == mine.filter(|s| !s.trim().is_empty())?)
        };
        let device_match = compare(row_device.as_deref(), device);
        let db_match = compare(row_db.as_deref(), dbid);
        let owner = ((*id).to_owned(), row_device, row_db);
        if unique && (device_match == Some(false) || db_match == Some(false)) {
            findings.foreign.insert(owner.clone());
        }
        if !unique
            || (device_col.is_some() && device_match.is_none())
            || (db_col.is_some() && db_match.is_none())
        {
            findings.owners_unknown.insert(owner);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One track owned by this computer; no sync recorded.
    fn library() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE djmdContent(ID TEXT, FolderPath TEXT, ServiceID, DeviceID, MasterDBID, usn INTEGER, rb_local_usn INTEGER, rb_local_deleted INTEGER);
             CREATE TABLE djmdCue(ID TEXT, usn INTEGER, rb_local_usn INTEGER);
             CREATE TABLE agentRegistry(registry_id TEXT, int_1 INTEGER, date_1 TEXT);
             CREATE TABLE djmdProperty(DBID, DeviceID); INSERT INTO djmdProperty VALUES (42, 1);
             INSERT INTO agentRegistry VALUES ('localUpdateCount', 40, NULL), ('agentCredentials', 7, 'secret-never-read');
             INSERT INTO djmdContent VALUES ('1', 'C:/Music/one.wav', 0, 1, 42, NULL, 10, 0);",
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
            "INSERT INTO agentRegistry VALUES ('lastUpdateCount', 100, NULL), ('lastSyncTime', NULL, '2026-12-13 10:00:00.000 +00:00');
             UPDATE djmdContent SET usn=100;
             INSERT INTO djmdCue VALUES ('c', 101, 12);
             INSERT INTO djmdContent VALUES ('gone', '/x.wav', 0, 1, 42, 102, 13, 1);",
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
    fn ambiguous_progress_is_never_a_clean_snapshot_or_a_confirmable_write() -> Result<()> {
        for extra in [
            "('lastUpdateCount', 20, NULL)",
            "('lastUpdateCount', NULL, NULL)",
            "('lastUpdateCount', -1, NULL)",
            "('lastUpdateCount', 'broken', NULL)",
            "('localUpdateCount', 40, NULL)",
            "('lastSyncTime', NULL, '2026-12-11')",
        ] {
            let c = library();
            c.execute_batch(&format!(
                "INSERT INTO agentRegistry VALUES ('lastUpdateCount',100,NULL),
                 ('lastSyncTime',NULL,'2026-12-12'), {extra};"
            ))?;
            for reverse in [0, 1] {
                c.execute_batch(&format!("PRAGMA reverse_unordered_selects={reverse}"))?;
                let p = Preflight::read(&c, &["1"]);
                assert_eq!(p.hold.as_deref(), Some(text::SYNC_UNREADABLE), "{extra}");
                assert!(p.enforce(&p, true).is_err());
                assert!(snapshot_pending(&c, &Evidence::read(&c)).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn invalid_sync_time_holds_even_with_a_valid_received_counter() -> Result<()> {
        let c = library();
        c.execute_batch(
            "INSERT INTO agentRegistry VALUES ('lastUpdateCount',100,NULL), ('lastSyncTime',NULL,'broken');"
        )?;
        for date in ["broken", "2026-02-29", "2026-01-01 99:00:00", ""] {
            c.execute(
                "UPDATE agentRegistry SET date_1=? WHERE registry_id='lastSyncTime'",
                [date],
            )?;
            let p = Preflight::read(&c, &[]);
            assert_eq!(p.hold.as_deref(), Some(text::SYNC_UNREADABLE));
            assert!(snapshot_pending(&c, &Evidence::read(&c)).is_err());
        }
        for date in [
            "2026-12-13",
            "2026-12-13 09:00:00",
            "2026-12-13T09:00:00Z",
            "2026-12-13 09:00:00.124 +01:00",
        ] {
            c.execute(
                "UPDATE agentRegistry SET date_1=? WHERE registry_id='lastSyncTime'",
                [date],
            )?;
            assert_eq!(snapshot_pending(&c, &Evidence::read(&c))?, Some(0));
            assert!(Preflight::read(&c, &[]).hold.is_none());
        }
        Ok(())
    }

    #[test]
    fn sync_progress_must_still_match_the_confirmed_review() -> Result<()> {
        let c = library();
        c.execute_batch("INSERT INTO agentRegistry VALUES ('lastUpdateCount',100,NULL);")?;
        let mut reviewed = Preflight::read(&c, &["1"]);
        assert!(reviewed.linked[0].contains("lastUpdateCount 100, localUpdateCount 40"));
        for change in [
            "UPDATE agentRegistry SET int_1=101 WHERE registry_id='lastUpdateCount'",
            "UPDATE agentRegistry SET int_1=41 WHERE registry_id='localUpdateCount'",
            "INSERT INTO agentRegistry VALUES ('lastSyncTime', NULL, '2026-12-12')",
            "DELETE FROM agentRegistry WHERE registry_id!='localUpdateCount'",
        ] {
            c.execute_batch(change)?;
            let locked = Preflight::read(&c, &["1"]);
            assert_eq!(
                locked.enforce(&reviewed, true).unwrap_err().to_string(),
                text::CHANGED
            );
            locked.enforce(&locked, true)?;
            reviewed = locked;
        }
        Ok(())
    }

    #[test]
    fn a_failed_sync_query_and_a_missing_counter_both_hold_writes() -> Result<()> {
        let c = library();
        let check = || {
            let p = Preflight::read(&c, &["1"]);
            assert!(p.findings.synced);
            assert!(p
                .hold
                .as_deref()
                .is_some_and(|s| s.starts_with(text::SYNC_UNREADABLE)));
            assert!(p.enforce(&p, true).is_err());
        };
        // A failed query and a known cloud library without a received
        // counter both block writes, even with the linked-device confirmation.
        c.execute_batch("ALTER TABLE djmdContent RENAME COLUMN FolderPath TO old_path")?;
        check();
        c.execute_batch(
            "ALTER TABLE djmdContent RENAME COLUMN old_path TO FolderPath;
             UPDATE djmdContent SET ServiceID=2;",
        )?;
        check();
        Ok(())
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
    fn rows_with_a_usn_or_cloud_entries_count_as_sync_and_hold_without_an_update_count() {
        // Rows with usn 500 and 900, no sync rows in agentRegistry.
        let c = library();
        c.execute_batch(
            "UPDATE djmdContent SET usn=500; INSERT INTO djmdCue VALUES ('c', 900, 11);",
        )
        .unwrap();
        let p = Preflight::read(&c, &["1"]);
        assert_eq!(p.hold.as_deref(), Some(text::SYNC_UNREADABLE));
        assert!(p.needs_confirmation());
        // A Dropbox entry (ServiceID 2), or an uploaded /contents_ path, without any usn.
        for cloud in [
            "INSERT INTO djmdContent VALUES ('2', '/Album/two.flac', 2, 1, 42, NULL, 12, 0)",
            "INSERT INTO djmdContent VALUES ('2', '/contents_42/a/b/two.flac', NULL, 1, 42, NULL, 12, 0)",
        ] {
            let c = library();
            c.execute(cloud, []).unwrap();
            let p = Preflight::read(&c, &["1"]);
            assert_eq!(p.hold.as_deref(), Some(text::SYNC_UNREADABLE), "{cloud}");
        }
        // A removed cloud entry is not evidence.
        let c = library();
        c.execute(
            "INSERT INTO djmdContent VALUES ('2', '/contents_42/two.flac', 2, 1, 42, NULL, 12, 1)",
            [],
        )
        .unwrap();
        assert_eq!(Preflight::read(&c, &["1"]), Preflight::default());
    }

    #[test]
    fn other_services_ask_for_confirmation_without_counting_as_sync() {
        // A streaming entry (a ServiceID other than 0 or 2) or a CloudID: there
        // is no evidence of how such entries sync, so they neither hold every
        // write as unreadable sync state nor pass unremarked.
        for other in [
            "INSERT INTO djmdContent VALUES ('2', 'stream:track:9', 5, 1, 42, NULL, 12, 0)",
            "INSERT INTO djmdContent VALUES ('2', NULL, 5, 1, 42, NULL, 12, 0)",
            "ALTER TABLE djmdContent ADD COLUMN CloudID;
             INSERT INTO djmdContent VALUES ('2', NULL, 0, 1, 42, NULL, 12, 0, 'cloud-7')",
            "ALTER TABLE djmdContent ADD COLUMN CloudID;
             INSERT INTO djmdContent VALUES ('2', 'C:/Music/two.wav', 0, 1, 42, NULL, 12, 0, 'cloud-7')",
        ] {
            let c = library();
            c.execute_batch(other).unwrap();
            let p = Preflight::read(&c, &["1"]);
            assert_eq!(p.hold, None, "{other}");
            assert!(!p.findings.synced, "{other}");
            assert_eq!(p.linked.first().map(String::as_str), Some(text::UNKNOWN_SERVICE));
            assert!(p.enforce(&p, false).is_err());
            p.enforce(&p, true).unwrap();
            // The confirmation given for a review without the finding does not cover it.
            let quiet = Preflight::read(&library(), &["1"]);
            assert!(p.enforce(&quiet, true).is_err());
        }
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
            "CREATE TABLE djmdDevice(ID, Name); INSERT INTO djmdDevice VALUES (1, 'Studio');
             INSERT INTO djmdContent VALUES ('2', '/two.wav', 0, 2, 24, NULL, 11, 0);",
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

    #[test]
    fn a_finding_the_review_did_not_show_stops_a_confirmed_write() {
        let c = library();
        c.execute_batch(
            "INSERT INTO djmdContent VALUES ('2', '/two.wav', 0, 2, 24, NULL, 11, 0);
             INSERT INTO djmdContent VALUES ('3', '/three.wav', 0, 3, 33, NULL, 12, 0);",
        )
        .unwrap();
        // The review, over every row it could write, showed only track 2 owned elsewhere.
        let reviewed = Preflight::read(&c, &["1", "2"]);
        assert_eq!(reviewed.linked.len(), 2, "{reviewed:?}");
        // The same finding for the selected rows is covered by the confirmation.
        Preflight::read(&c, &["2"])
            .enforce(&reviewed, true)
            .unwrap();
        // A new device and a recorded sync appear before the write.
        c.execute_batch(
            "CREATE TABLE djmdDevice(ID, Name); INSERT INTO djmdDevice VALUES (1, 'Studio'), (2, 'Laptop');
             INSERT INTO agentRegistry VALUES ('lastUpdateCount', 0, NULL), ('lastSyncTime', NULL, '2026-12-19 10:00:00.000 +00:00');",
        )
        .unwrap();
        let locked = Preflight::read(&c, &["2"]);
        assert_eq!(locked.hold, None);
        assert!(locked
            .enforce(&reviewed, true)
            .unwrap_err()
            .to_string()
            .contains("changed since the review"));
        // Another selected track owned elsewhere, on the same IDs, is new too.
        let c = library();
        c.execute_batch(
            "INSERT INTO djmdContent VALUES ('2', '/two.wav', 0, 2, 24, NULL, 11, 0);
             INSERT INTO djmdContent VALUES ('3', '/three.wav', 0, 3, 33, NULL, 12, 0);",
        )
        .unwrap();
        let reviewed = Preflight::read(&c, &["1", "2"]);
        assert!(Preflight::read(&c, &["3"])
            .enforce(&reviewed, true)
            .unwrap_err()
            .to_string()
            .contains("changed since the review"));
    }

    #[test]
    fn confirmation_is_bound_to_the_reviewed_owner_and_track() -> Result<()> {
        let c = library();
        c.execute_batch(
            "INSERT INTO djmdContent VALUES ('2','/two.wav',0,2,24,NULL,11,0);
             INSERT INTO djmdContent VALUES ('3','/three.wav',0,NULL,42,NULL,12,0);",
        )?;
        let reviewed = Preflight::read(&c, &["1", "2", "3"]);
        let unknown = Preflight::read(&c, &["3"]);
        assert_eq!(unknown.linked[0], text::OWNERS_UNKNOWN);
        unknown.enforce(&reviewed, true)?;
        c.execute_batch(
            "UPDATE djmdContent SET DeviceID=3 WHERE ID='2';
             UPDATE djmdContent SET MasterDBID='' WHERE ID='1';",
        )?;
        for id in ["1", "2"] {
            assert!(Preflight::read(&c, &[id]).enforce(&reviewed, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn incomplete_or_ambiguous_property_identity_is_not_local() -> Result<()> {
        for sql in [
            "UPDATE djmdProperty SET DeviceID=NULL",
            "UPDATE djmdProperty SET DBID=' '",
            "INSERT INTO djmdProperty VALUES (24,2)",
        ] {
            let c = library();
            c.execute_batch(sql)?;
            assert_eq!(Preflight::read(&c, &["1"]).linked[0], text::OWNERS_UNKNOWN);
        }
        Ok(())
    }

    #[test]
    fn unreadable_owner_requires_confirmation_but_absent_rows_are_ignored() {
        let c = library();
        assert!(!Preflight::read(&c, &["missing"]).needs_confirmation());
        c.execute(
            "INSERT INTO djmdContent VALUES ('2', '/two.wav', 0, 2, 24, NULL, 11, 0)",
            [],
        )
        .unwrap();
        let reviewed = Preflight::read(&c, &["1", "2"]);
        assert!(reviewed.needs_confirmation());
        // The CAST to TEXT now yields invalid UTF-8, unlike a missing row.
        c.execute("UPDATE djmdContent SET DeviceID=X'80' WHERE ID='1'", [])
            .unwrap();
        let locked = Preflight::read(&c, &["1"]);
        assert!(locked.needs_confirmation());
        assert_eq!(locked.linked[0], text::OWNERS_UNKNOWN);
        assert!(locked.enforce(&reviewed, true).is_err());
        assert!(locked.enforce(&locked, false).is_err());
        locked.enforce(&locked, true).unwrap();
    }

    #[test]
    fn malformed_owner_tokens_do_not_hide_changes_to_either_id() -> Result<()> {
        for (bad, other) in [("DeviceID", "MasterDBID"), ("MasterDBID", "DeviceID")] {
            let c = library();
            let set = |column: &str, value: &str| {
                c.execute(
                    &format!("UPDATE djmdContent SET {column}={value} WHERE ID='1'"),
                    [],
                )
            };
            set(bad, "X'80'")?;
            let reviewed = Preflight::read(&c, &["1"]);
            assert_eq!(reviewed.linked[0], text::OWNERS_UNKNOWN);
            reviewed.enforce(&reviewed, true)?;
            set(other, "24")?;
            let foreign = Preflight::read(&c, &["1"]);
            assert_eq!(foreign.findings.foreign.len(), 1);
            assert!(foreign.enforce(&reviewed, true).is_err());
            foreign.enforce(&foreign, true)?;
            set(bad, "X'81'")?;
            assert!(Preflight::read(&c, &["1"]).enforce(&foreign, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn owners_recorded_without_a_readable_library_identity_need_confirmation() {
        let c = library();
        c.execute("DROP TABLE djmdProperty", []).unwrap();
        let p = Preflight::read(&c, &["1"]);
        assert!(p.needs_confirmation());
        assert_eq!(p.linked[0], text::OWNERS_UNKNOWN);
        // Libraries that record no owners at all have nothing to compare.
        let plain = Connection::open_in_memory().unwrap();
        plain.execute_batch("CREATE TABLE djmdContent(ID TEXT, FolderPath TEXT, rb_local_deleted INTEGER); INSERT INTO djmdContent VALUES ('1','/a.wav',0);").unwrap();
        assert!(!Preflight::read(&plain, &["1"]).needs_confirmation());
    }

    #[test]
    fn a_track_changed_after_the_last_sync_has_not_been_uploaded() {
        let off = SyncState::default();
        assert!(!off.changed_since_sync(Some("anything")));
        let on = SyncState {
            recorded: true,
            last_sync: Some("2026-12-13 10:00:00.000 +00:00".into()),
            ..SyncState::default()
        };
        assert!(!on.changed_since_sync(Some("2026-12-13 09:59:59.999 +00:00")));
        assert!(on.changed_since_sync(Some("2026-12-13 10:00:00.001 +00:00")));
        assert!(!on.changed_since_sync(Some("2026-12-13 11:00:00.000 +01:00")));
        for unknown in [None, Some("next"), Some("")] {
            assert!(on.changed_since_sync(unknown), "{unknown:?}");
        }
        let no_time = SyncState {
            recorded: true,
            ..SyncState::default()
        };
        assert!(no_time.changed_since_sync(Some("2026-12-13 09:00:00.000 +00:00")));
    }
}
