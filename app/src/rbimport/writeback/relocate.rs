//! A separate opt-in write-back for explicitly remapped local audio.
//! Never treat audit suggestions as edits to the catalogue or the media.
use super::{
    backup_root, location, path_key, preflight::Preflight, read_counter, storage, valid_uuid,
    Owners, Receipt, Source,
};
use crate::rbimport::{
    audit::locations::{self, HostProbe, Probe, Remap},
    discovery,
    media::MediaMapping,
    open_checked_snapshot, snapshot,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(PartialEq, Eq)]
pub(crate) struct Change {
    pub id: String,
    pub title: String,
    pub old: String,
    pub new: String,
    pub bytes: u64,
    uuid: String,
    device: String,
    database: String,
    updated: String,
    revision: i64,
    media: storage::NativeFileId,
    modified: SystemTime,
}

pub(crate) struct Plan {
    pub changes: Vec<Change>,
    pub preflight: Preflight,
    source: Source,
    native: storage::NativeFileId,
    local: PathBuf,
    remaps: Vec<Remap>,
    mapping: Option<MediaMapping>,
    counter: i64,
}

// Treat volume prefixes and alternate Windows path spellings conservatively
// for collision detection only. Store the actual new path in native form.
fn key(path: &str) -> String {
    #[cfg(target_os = "macos")]
    let path = match path.strip_prefix("/private") {
        Some(alias)
            if ["/var/", "/tmp/", "/etc/"]
                .iter()
                .any(|p| alias.starts_with(*p)) =>
        {
            alias
        }
        _ => path,
    };
    // RecordedPath needs the whole prefix to distinguish a verbatim UNC
    // share from a relative folder named "UNC".
    path_key(path)
}

fn in_cloud_root(path: &Path, roots: &[PathBuf]) -> bool {
    let Some(raw) = path.to_str() else {
        return true;
    };
    let candidate = key(raw);
    roots.iter().any(|root| {
        if path.starts_with(root) {
            return true;
        }
        let Some(raw) = root.to_str() else {
            return true;
        };
        let prefix = key(raw);
        candidate == prefix
            || candidate
                .strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn destination(
    path: &Path,
    probe: &HostProbe,
    bytes: u64,
) -> Option<(String, storage::NativeFileId, SystemTime)> {
    let roots = probe.cloud_roots();
    if !roots.is_empty() && in_cloud_root(path, roots) {
        return None;
    }
    let meta = discovery::plain_entry(path).ok()??;
    if !meta.is_file() || meta.len() != bytes {
        return None;
    }
    storage::local_volume(path).ok()?;
    // Registered roots are canonical. Check the resolved local file too,
    // without changing the spelling that would be stored in the library.
    if !roots.is_empty() && in_cloud_root(&path.canonicalize().ok()?, roots) {
        return None;
    }
    let file = storage::native_id(path).ok()?;
    let raw = path.to_str()?;
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/");
    #[cfg(not(windows))]
    let raw = raw.to_owned();
    Some((raw, file, meta.modified().ok()?))
}

fn candidates(
    c: &Connection,
    remaps: &[Remap],
    mapping: Option<&MediaMapping>,
) -> Result<Vec<Change>> {
    ensure!(
        !remaps.is_empty(),
        "Choose a recorded root and a local folder first"
    );
    for remap in remaps {
        remap.verify()?;
        storage::local_volume(&remap.local)?;
    }
    // Require explicit ownership, even on a library with no recorded sync.
    let mut property =
        c.prepare("SELECT CAST(DBID AS TEXT), CAST(DeviceID AS TEXT) FROM djmdProperty")?;
    let mut rows = property.query([])?;
    let row = rows.next()?.context("Missing library owner")?;
    let dbid: String = row.get(0)?;
    let device: String = row.get(1)?;
    ensure!(
        rows.next()?.is_none()
            && [&dbid, &device]
                .iter()
                .all(|s| !matches!(s.trim(), "" | "0")),
        "Cannot identify one owning library and computer"
    );
    let owners = Owners::read(c)?;
    let entries = locations::read_entries(c)?;
    let mut occupied = HashMap::<String, usize>::new();
    let mut ids = HashSet::new();
    for e in &entries {
        ensure!(ids.insert(&e.id), "Ambiguous native track ID");
        for path in [&e.path, &e.original] {
            if !path.is_empty() {
                *occupied.entry(key(path)).or_default() += 1;
            }
        }
    }
    // Missing optional sampler table is normal on some versions. An
    // unreadable table must not be confused with an empty one when writing.
    let mut sampler_slots = HashSet::new();
    if c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='djmdSongSampler' COLLATE NOCASE)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let mut st = c.prepare(
            "SELECT CAST(ContentID AS TEXT) FROM djmdSongSampler WHERE ContentID IS NOT NULL",
        )?;
        for value in st.query_map([], |r| r.get::<_, String>(0))? {
            sampler_slots.insert(value?);
        }
    }
    let probe = HostProbe::new(mapping.cloned());
    let cx = locations::Context {
        dbid: Some(&dbid),
        device: Some(&device),
        sampler_slots: &sampler_slots,
        remaps,
    };
    let mut native = c.prepare(
        "SELECT UUID,updated_at,rb_local_usn FROM djmdContent WHERE ID=?1 AND FolderPath=?2
         AND rb_local_deleted=0 AND CAST(ServiceID AS TEXT)='0'
         AND (CloudID IS NULL OR CAST(CloudID AS TEXT) IN ('','0'))
         AND (OrgFolderPath IS NULL OR OrgFolderPath='')
         AND CAST(DeviceID AS TEXT)=?3 AND CAST(MasterDBID AS TEXT)=?4
         AND FileSize>0 AND FileType IS NOT NULL AND rb_local_synced IN (0,1)",
    )?;
    let mut destinations = HashMap::<String, usize>::new();
    let mut files = HashMap::<storage::NativeFileId, usize>::new();
    let mut out = Vec::new();
    for e in &entries {
        if e.id.is_empty()
            || !e.id.bytes().all(|v| v.is_ascii_digit())
            || occupied.get(&key(&e.path)) != Some(&1)
            || !e.original.is_empty()
        {
            continue;
        }
        let Some(target) = locations::explicit_destination(e, &cx, &probe) else {
            continue;
        };
        let Some((new, media, modified)) = destination(&target, &probe, e.size) else {
            continue;
        };
        if occupied.contains_key(&key(&new)) {
            continue;
        }
        let mut rows = native.query(params![e.id, e.path, device, dbid])?;
        let Some(row) = rows.next()? else { continue };
        let (Some(uuid), Some(updated), Some(revision)) = (
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<i64>>(2)?,
        ) else {
            continue;
        };
        if !valid_uuid(&uuid)
            || owners.duplicate_ids.contains(&uuid.to_ascii_lowercase())
            || owners.sync.changed_since_sync(Some(&updated))
            || revision < 0
            || rows.next()?.is_some()
        {
            continue;
        }
        *destinations.entry(key(&new)).or_default() += 1;
        *files.entry(media.clone()).or_default() += 1;
        out.push(Change {
            id: e.id.clone(),
            title: e.title.clone(),
            old: e.path.clone(),
            new,
            bytes: e.size,
            uuid,
            device: device.clone(),
            database: dbid.clone(),
            updated,
            revision,
            media,
            modified,
        });
    }
    out.retain(|row| {
        destinations.get(&key(&row.new)) == Some(&1) && files.get(&row.media) == Some(&1)
    });
    out.sort_unstable_by(|a, b| a.old.cmp(&b.old));
    Ok(out)
}

pub(crate) fn preview(
    local: &Path,
    desktop: &Path,
    remaps: Vec<Remap>,
    mapping: Option<MediaMapping>,
) -> Result<Plan> {
    location::verify(desktop)?;
    ensure!(
        !storage::pending(desktop),
        "Recover interrupted write-back first"
    );
    let local = local.canonicalize()?;
    let native = storage::native_id(&desktop.join("master.db"))?;
    let staging = tempfile::tempdir()?;
    let snap = snapshot(desktop, staging.path())?;
    let c = open_checked_snapshot(&snap.path().join("master.db"), true, false, None)?;
    let source = Source::read(&c, desktop)?;
    let counter = read_counter(&c)?;
    let changes = candidates(&c, &remaps, mapping.as_ref())?;
    let ids: Vec<_> = changes.iter().map(|r| r.id.as_str()).collect();
    let preflight = Preflight::read(&c, &ids);
    Ok(Plan {
        changes,
        preflight,
        source,
        native,
        local,
        remaps,
        mapping,
        counter,
    })
}

pub(crate) fn apply(
    local: &Path,
    desktop: &Path,
    plan: &Plan,
    selected: &[usize],
    linked_confirmed: bool,
) -> Result<Receipt> {
    location::verify(desktop)?;
    ensure!(
        local.canonicalize()? == plan.local && desktop.canonicalize()? == plan.source.folder,
        "Library selection changed. Review the locations again."
    );
    ensure!(
        !selected.is_empty() && plan.preflight.hold.is_none(),
        "Select eligible paths after resolving any sync hold"
    );
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    for &i in selected {
        let row = plan.changes.get(i).context("Unknown location selection")?;
        ensure!(ids.insert(row.id.as_str()), "Duplicate location selection");
        rows.push(row);
    }
    let selected_ids: Vec<_> = ids.iter().copied().collect();
    let preflight = |c: &Connection| {
        ensure!(
            storage::native_id(&desktop.join("master.db"))? == plan.native
                && Source::read(c, desktop)? == plan.source
                && read_counter(c)? == plan.counter,
            "The desktop library changed. Review the locations again."
        );
        Preflight::read(c, &selected_ids).enforce(&plan.preflight, linked_confirmed)
    };
    // The recovery machinery already owns the only native writer. Do not
    // reserve the local Recordbox library or silently retarget import baselines.
    let (_, files, _) = storage::apply_with_policy(
        desktop,
        &backup_root(local)?,
        storage::RecoveryCopy::Keep,
        preflight,
        |c| {
            location::verify(desktop)?;
            // Another row can start claiming the same destination without
            // changing a selected row. Rebuild all collision counts.
            let current = candidates(c, &plan.remaps, plan.mapping.as_ref())?;
            let by_id: HashMap<_, _> = current.iter().map(|r| (r.id.as_str(), r)).collect();
            for row in &rows {
                ensure!(
                    by_id.get(row.id.as_str()) == Some(row),
                    "Entry {} or its target changed or is no longer eligible. Check file locations again.",
                    row.id
                );
            }
            let mut usn = plan.counter;
            let stamp = chrono::Utc::now()
                .format("%Y-%m-%d %H:%M:%S%.3f +00:00")
                .to_string();
            let mut update = c.prepare(
                "UPDATE djmdContent SET FolderPath=?1, rb_local_usn=?2,
            rb_local_synced=0,updated_at=?3 WHERE ID=?4 AND UUID=?5 AND FolderPath=?6
            AND rb_local_deleted=0 AND rb_local_usn=?7 AND updated_at=?8",
            )?;
            for row in &rows {
                usn = usn
                    .checked_add(1)
                    .context("Native update counter overflow")?;
                ensure!(
                    update.execute(params![
                        row.new,
                        usn,
                        stamp,
                        row.id,
                        row.uuid,
                        row.old,
                        row.revision,
                        row.updated
                    ])? == 1,
                    "Native track changed while relocating"
                );
            }
            ensure!(c.execute("UPDATE agentRegistry SET int_1=?1,updated_at=?2 WHERE registry_id='localUpdateCount' AND int_1=?3",
            params![usn,stamp,plan.counter])?==1,"Native registry changed during relocation");
            Ok(((), Vec::new()))
        },
    )?;
    Ok(Receipt {
        applied: rows.len(),
        backup: files.backup,
        remaining_staging: files.remaining_staging,
    })
}

#[cfg(test)]
pub(crate) fn preview_fixture() -> Result<Plan> {
    let (f, remap) = tests::fixture()?;
    preview(&f.local, &f.source, vec![remap], None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rbimport::{writeback::integration_tests::Libraries, MASTER_DB_KEY};
    use std::fs;

    #[test]
    fn relocation_keys_preserve_unc_authority_and_share_boundaries() {
        let ordinary = key(r"\\NAS\Music\Set A\One.wav");
        for alias in [
            r"\\?\UNC\NAS\Music\Set A\One.wav",
            r"\\?\unc\nas\MUSIC\set a\one.wav",
            "//?/UNC/NAS/Music/Set A/One.wav",
            r"//nas/Music\Set A/One.wav",
        ] {
            assert_eq!(key(alias), ordinary, "{alias}");
        }
        for other in [
            "UNC/NAS/Music/Set A/One.wav",
            "//other/Music/Set A/One.wav",
            "//nas/Other/Set A/One.wav",
        ] {
            assert_ne!(key(other), ordinary, "{other}");
        }
    }

    #[test]
    fn registered_cloud_roots_match_aliases_but_not_sibling_folders() {
        let roots = [PathBuf::from(r"\\?\C:\Sync\Music")];
        assert!(in_cloud_root(Path::new("c:/sync/music/A.wav"), &roots));
        assert!(in_cloud_root(Path::new(r"C:\SYNC\Music\A.wav"), &roots));
        assert!(!in_cloud_root(Path::new("C:/Sync/Music2/A.wav"), &roots));
        assert!(!in_cloud_root(Path::new("D:/Sync/Music/A.wav"), &roots));
    }

    fn native(file: &Path) -> Result<Connection> {
        let c = Connection::open(file)?;
        c.pragma_update(None, "key", MASTER_DB_KEY)?;
        Ok(c)
    }
    pub(super) fn fixture() -> Result<(Libraries, Remap)> {
        let f = Libraries::new()?;
        let root = f.source.parent().unwrap();
        let old = root.join("missing");
        let folder = root.join("library music");
        fs::create_dir(&folder)?;
        let remap = Remap::parse(old.to_str().unwrap(), folder.clone())?;
        let c = native(&f.source.join("master.db"))?;
        c.execute_batch(
            "ALTER TABLE djmdContent ADD COLUMN DeviceID TEXT DEFAULT '1';
            ALTER TABLE djmdContent ADD COLUMN MasterDBID TEXT DEFAULT '42';
            ALTER TABLE djmdContent ADD COLUMN OrgFolderPath TEXT;
            ALTER TABLE djmdContent ADD COLUMN FileSize INTEGER;
            CREATE TABLE djmdProperty(DBID TEXT,DeviceID TEXT);
            INSERT INTO djmdProperty VALUES('42','1');
            CREATE TABLE djmdSongSampler(ContentID TEXT);
            INSERT INTO djmdContent(ID,UUID,Title,Rating)
            VALUES('20','3a382b57-251b-4007-adc9-aabbccddeeff','Track B',4);",
        )?;
        for (id, name) in [("10", "a.wav"), ("20", "b.wav")] {
            fs::write(folder.join(name), b"fixture")?;
            c.execute(
                "UPDATE djmdContent SET FolderPath=?1, FileSize=7 WHERE ID=?2",
                params![old.join(name).to_str().unwrap(), id],
            )?;
        }
        Ok((f, remap))
    }
    fn state(c: &Connection) -> Result<Vec<(String, i64, i64, i64)>> {
        let mut st = c.prepare(
            "SELECT FolderPath,Rating,rb_local_usn,rb_local_synced FROM djmdContent ORDER BY ID",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    #[test]
    fn relocation_only_changes_reviewed_native_paths_and_retains_a_reopenable_backup() -> Result<()>
    {
        let (f, remap) = fixture()?;
        let master = f.source.join("master.db");
        let before = state(&native(&master)?)?;
        let original = fs::read(&master)?;
        let plan = preview(&f.local, &f.source, vec![remap.clone()], None)?;
        assert_eq!(plan.changes.len(), 2);
        assert_eq!(fs::read(&master)?, original);
        assert!(!backup_root(&f.local)?.exists());
        assert!(apply(&f.local, &f.source, &plan, &[], false).is_err());
        assert!(apply(&f.local, &f.source, &plan, &[0, 0], false).is_err());
        // The relocation must not depend on a free local writer.
        let busy = Connection::open(&f.local)?;
        busy.execute_batch("BEGIN IMMEDIATE")?;
        let receipt = apply(&f.local, &f.source, &plan, &[0], false)?;
        busy.execute_batch("ROLLBACK")?;
        assert_eq!(receipt.applied, 1);
        let backup = receipt.backup.unwrap();
        assert!(backup.join("backup.json").is_file());
        let saved = native(&backup.join("master.db"))?;
        assert_eq!(state(&saved)?, before);
        assert_eq!(read_counter(&saved)?, 1);
        let after = native(&master)?;
        let mut expected = before;
        expected[0] = (plan.changes[0].new.clone(), 2, 2, 0);
        assert_eq!(state(&after)?, expected);
        assert_eq!(read_counter(&after)?, 2);
        assert_eq!(fs::read(remap.local.join("a.wav"))?, b"fixture");
        assert_eq!(fs::read(remap.local.join("b.wav"))?, b"fixture");
        drop(after);
        assert!(apply(&f.local, &f.source, &plan, &[1], false).is_err());
        let next = preview(&f.local, &f.source, vec![remap], None)?;
        assert_eq!(next.changes.len(), 1);
        assert_eq!(next.changes[0].id, "20");
        Ok(())
    }

    #[test]
    fn relocation_rechecks_the_destination_identity_and_rolls_back_late_errors() -> Result<()> {
        let (f, remap) = fixture()?;
        let master = f.source.join("master.db");
        let before = state(&native(&master)?)?;
        let plan = preview(&f.local, &f.source, vec![remap.clone()], None)?;
        let audio = remap.local.join("b.wav");
        fs::rename(&audio, remap.local.join("prior.wav"))?;
        fs::write(&audio, b"changed")?;
        assert!(apply(&f.local, &f.source, &plan, &[0, 1], false).is_err());
        assert_eq!(state(&native(&master)?)?, before);
        let almost_full = i64::MAX - 1;
        native(&master)?.execute(
            "UPDATE agentRegistry SET int_1=?1 WHERE registry_id='localUpdateCount'",
            [almost_full],
        )?;
        let plan = preview(&f.local, &f.source, vec![remap], None)?;
        assert_eq!(plan.changes.len(), 2);
        let error = apply(&f.local, &f.source, &plan, &[0, 1], false)
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("counter overflow"),
            "{error:#}"
        );
        let db = native(&master)?;
        assert_eq!(
            state(&db)?,
            before,
            "the first update must have rolled back"
        );
        assert_eq!(read_counter(&db)?, almost_full);
        assert!(!storage::pending(&f.source));
        Ok(())
    }

    #[test]
    fn relocation_holds_cloud_twins_foreign_sampler_unverified_and_shared_destinations(
    ) -> Result<()> {
        let (f, remap) = fixture()?;
        let master = f.source.join("master.db");
        let before = state(&native(&master)?)?;
        let plan = preview(&f.local, &f.source, vec![remap.clone()], None)?;
        let c = native(&master)?;
        for (set, value) in [
            ("ServiceID", "2"),
            ("CloudID", "cloud"),
            ("MasterDBID", "7"),
            ("DeviceID", "2"),
            ("OrgFolderPath", "/another"),
            ("FileSize", "0"),
            ("FileSize", "8"),
            ("FileType", "64"),
        ] {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                &format!("UPDATE djmdContent SET {set}=? WHERE ID='10'"),
                [value],
            )?;
            let eligible = candidates(&tx, std::slice::from_ref(&remap), None)?;
            assert!(!eligible.iter().any(|v| v.id == "10"), "{set}");
            tx.rollback()?;
        }
        c.execute("INSERT INTO djmdSongSampler VALUES('10')", [])?;
        assert_eq!(candidates(&c, std::slice::from_ref(&remap), None)?.len(), 1);
        c.execute("DELETE FROM djmdSongSampler", [])?;
        let target = &plan.changes[0].new;
        c.execute(
            "UPDATE djmdContent SET OrgFolderPath=?1,ServiceID=2 WHERE ID='20'",
            [target],
        )?;
        assert!(candidates(&c, std::slice::from_ref(&remap), None)?.is_empty());
        c.execute(
            "UPDATE djmdContent SET OrgFolderPath=?1 WHERE ID='20'",
            [&before[0].0],
        )?;
        assert!(candidates(&c, std::slice::from_ref(&remap), None)?.is_empty());
        c.execute(
            "UPDATE djmdContent SET ServiceID=0, OrgFolderPath=NULL,FolderPath=?1 WHERE ID='20'",
            [target],
        )?;
        drop(c);
        assert!(apply(&f.local, &f.source, &plan, &[0], false).is_err());
        assert_eq!(state(&native(&master)?)?[0], before[0]);
        Ok(())
    }

    #[test]
    fn a_new_unselected_destination_claim_stops_the_whole_relocation() -> Result<()> {
        let (f, remap) = fixture()?;
        let root = f.source.parent().unwrap().join("another-old-folder");
        let other = Remap::parse(root.to_str().unwrap(), remap.local.clone())?;
        let plan = preview(&f.local, &f.source, vec![remap.clone(), other], None)?;
        assert_eq!(plan.changes.len(), 2);
        let master = f.source.join("master.db");
        native(&master)?.execute(
            "UPDATE djmdContent SET FolderPath=?1 WHERE ID='20'",
            [root.join("a.wav").to_str().unwrap()],
        )?;
        let before = state(&native(&master)?)?;
        assert!(apply(&f.local, &f.source, &plan, &[0], false).is_err());
        assert_eq!(state(&native(&master)?)?, before);
        assert_eq!(key(r"\\?\C:\MUSIC\a.wav"), key("/c:/Music/a.wav"));
        #[cfg(target_os = "macos")]
        assert_eq!(key("/private/var/a"), key("/var/a"));
        Ok(())
    }

    #[test]
    fn relocation_requires_a_fresh_explicit_mapping_and_linked_computer_confirmation() -> Result<()>
    {
        let (f, remap) = fixture()?;
        let master = f.source.join("master.db");
        native(&master)?.execute_batch(
            "CREATE TABLE djmdDevice(ID,Name);
             INSERT INTO djmdDevice VALUES (1,'Studio'),(2,'Laptop');",
        )?;
        let old = Path::new(&remap.recorded);
        let other = f.source.parent().unwrap().join("other");
        fs::create_dir(&other)?;
        fs::write(other.join("a.wav"), b"another")?;
        let other = Remap::parse(&remap.recorded, other)?;
        let check = preview(&f.local, &f.source, vec![remap.clone(), other], None)?;
        assert_eq!(check.changes.len(), 1);
        assert_eq!(check.changes[0].id, "20");
        assert!(preview(&f.local, &f.source, vec![], None).is_err());
        let plan = preview(&f.local, &f.source, vec![remap.clone()], None)?;
        assert!(plan.preflight.needs_confirmation());
        assert!(apply(&f.local, &f.source, &plan, &[0], false).is_err());
        fs::create_dir(old)?;
        fs::write(old.join("a.wav"), b"present")?;
        assert!(apply(&f.local, &f.source, &plan, &[0], true).is_err());
        assert_eq!(apply(&f.local, &f.source, &plan, &[1], true)?.applied, 1);
        Ok(())
    }
}
