//! Local desktop libraries can register each ANLZ file in contentFile. Verify
//! the existing native MD5 and size before replacing either value. SHA-256
//! independently binds the reviewed file to the recovery operation.
use super::storage::FileChange;
use anyhow::{bail, ensure, Context, Result};
use md5::Md5;
use rusqlite::{params, types::ValueRef, Connection, Row};
use sha2::{Digest, Sha256};
use std::path::Path;

struct Registration {
    id: String,
    hash: String,
    size: i64,
}

#[derive(Clone, Copy)]
enum IdleValue {
    Zero,
    ZeroOrNull,
    EmptyOrNull,
}

impl IdleValue {
    fn deviation(self, value: ValueRef<'_>) -> Option<String> {
        use ValueRef::*;
        match (self, value) {
            (Self::ZeroOrNull | Self::EmptyOrNull, Null)
            | (Self::Zero | Self::ZeroOrNull, Integer(0) | Real(0.0))
            | (Self::EmptyOrNull, Text(b"")) => None,
            (Self::Zero, Null) => Some("NULL".into()),
            (Self::Zero | Self::ZeroOrNull, Integer(n)) => Some(n.to_string()),
            // Temp paths and sync hashes can identify files or accounts. Never display
            // their contents, or arbitrary text/blob data from an unexpected schema.
            (Self::EmptyOrNull, Text(_)) => Some("present".into()),
            (_, v) => Some(format!("unexpected {}", v.data_type())),
        }
    }
}

fn ensure_idle(row: &Row<'_>, path: &str) -> Result<()> {
    use IdleValue::*;
    let mut reasons = Vec::new();
    let mut file_work = false;
    for (field, label, idle, may_be_working) in [
        (
            "rb_file_hash_dirty",
            "Checksum update flag",
            ZeroOrNull,
            true,
        ),
        ("rb_file_size_dirty", "Size update flag", ZeroOrNull, true),
        (
            "rb_in_progress",
            "File operation in-progress flag",
            ZeroOrNull,
            true,
        ),
        ("rb_process_type", "File operation type", ZeroOrNull, true),
        ("rb_temp_path", "Temporary file path", EmptyOrNull, true),
        (
            "rb_local_file_status",
            "Local file status",
            ZeroOrNull,
            false,
        ),
        ("rb_data_status", "Registration status", ZeroOrNull, false),
        (
            "rb_local_data_status",
            "Local registration status",
            ZeroOrNull,
            false,
        ),
        ("rb_local_synced", "Local sync flag", Zero, false),
        (
            "rb_insync_hash",
            "Recorded sync checksum",
            EmptyOrNull,
            false,
        ),
        (
            "rb_insync_local_usn",
            "Recorded sync revision",
            ZeroOrNull,
            false,
        ),
        ("usn", "Registration update sequence", ZeroOrNull, false),
    ] {
        let value = row.get_ref(field).with_context(|| {
            format!("Cannot verify {field} in the analysis file registration for {path}")
        })?;
        if let Some(detail) = idle.deviation(value) {
            reasons.push(format!("{label} ({field}={detail})"));
            file_work |= may_be_working;
        }
    }
    if !reasons.is_empty() {
        let action = if file_work {
            "Let analysis or transfers finish in AlphaTheta Rekordbox, quit it and its agent, then refresh the preview."
        } else {
            "Keep the edit in recordbox or make it directly in AlphaTheta Rekordbox."
        };
        bail!(
            "{} in the analysis file registration for {path}. {action}",
            reasons.join(", ")
        );
    }
    Ok(())
}

fn check_local_path(registered: Option<String>, target: &Path, name: &str) -> Result<()> {
    if let Some(path) = registered.filter(|p| !p.is_empty()) {
        ensure!(
            Path::new(&path).canonicalize().ok().as_ref() == Some(&target.canonicalize()?),
            "The registered local path for {name} points to a different file"
        );
    }
    Ok(())
}

/// A missing optional disk sibling is meaningful only if the native file registry
/// also has no record of it. Check the entire registered set before editing native
/// cues or a grid. Return a digest only for a .3EX that has one native registered
/// owner. Never open a path supplied by the registration.
pub(super) fn check_inventory(
    db: &Connection,
    owner: &str,
    share: &Path,
    analysis_path: &str,
) -> Result<Option<[u8; 32]>> {
    if !super::registered_files(db, owner)? {
        return Ok(None);
    }
    let relative = super::grid::analysis_relative_path(analysis_path)?;
    let base = relative
        .with_extension("")
        .to_string_lossy()
        .replace('\\', "/");
    let mut stmt =
        db.prepare("SELECT * FROM contentFile WHERE ContentID=? AND rb_local_deleted=0")?;
    let mut records = stmt.query([owner])?;
    let mut extensions = std::collections::HashSet::new();
    let mut checked = 0usize;
    let mut embedding_hash = None;
    while let Some(r) = records.next()? {
        let id: String = r.get("ID")?;
        let recorded: String = r.get("Path")?;
        let normalized = recorded.replace('\\', "/");
        let (stem, ext) = normalized
            .strip_prefix('/')
            .unwrap_or(&normalized)
            .rsplit_once('.')
            .context("Registered analysis path has no extension")?;
        ensure!(
            stem == base,
            "Native file registration {recorded} lies outside this track's known analysis set"
        );
        ensure!(
            extensions.insert(ext.to_ascii_uppercase()),
            "Duplicate native analysis registration for {recorded}"
        );
        ensure!(
            extensions.len() <= 64,
            "Too many registered analysis companions"
        );
        ensure_idle(r, &recorded)?;
        let hash: String = r.get("Hash")?;
        let size: i64 = r.get("Size")?;
        ensure!(
            hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Unsupported native file checksum for {recorded}"
        );
        let bytes = super::grid::read_companion(share, analysis_path, ext)?
            .with_context(|| format!("Registered analysis companion {recorded} is missing"))?;
        checked = checked
            .checked_add(bytes.len())
            .context("Analysis size overflow")?;
        ensure!(
            checked <= 256 * 1024 * 1024,
            "Registered analysis set exceeds the read limit"
        );
        ensure!(
            i64::try_from(bytes.len())? == size
                && hash.eq_ignore_ascii_case(&crate::digest_hex::hex_lower(&Md5::digest(&bytes))),
            "Native registration size or checksum is stale for {recorded}"
        );
        if ext.eq_ignore_ascii_case("3EX")
            && super::embedding::owner(&bytes) == Some(super::embedding::Owner::Unassigned)
        {
            // The verified row above owns this path. A second track claiming the
            // same path makes the row unsuitable as independent evidence of ownership.
            let (shared, local): (bool, Option<String>) = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM contentFile
                 WHERE ID!=?1 AND rb_local_deleted=0 AND ltrim(replace(Path,char(92),'/'),'/')=?2 COLLATE NOCASE),
                 rb_local_path FROM contentFile WHERE ID=?1",
                params![id, normalized.trim_start_matches('/')], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if !shared {
                check_local_path(local, &share.join(relative.with_extension(ext)), &recorded)?;
                embedding_hash = Some(Sha256::digest(&bytes).into());
            }
        }
    }
    Ok(embedding_hash)
}

fn registrations(
    db: &Connection,
    owner: &str,
    source: &Path,
    files: &[FileChange],
) -> Result<Vec<Registration>> {
    if files.is_empty() {
        return Ok(vec![]);
    }
    let table: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='contentFile' COLLATE NOCASE)",
        [], |r| r.get(0),
    )?;
    if !table {
        return Ok(vec![]);
    }
    let has_files: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM contentFile WHERE ContentID=? AND rb_local_deleted=0)",
        [owner],
        |r| r.get(0),
    )?;
    let mut result = Vec::new();
    for file in files {
        let relative = file.relative_path.strip_prefix("share")?;
        let path = format!(
            "/{}",
            relative
                .to_str()
                .context("Non-Unicode ANLZ registration path")?
                .replace('\\', "/")
        );
        let mut matches = db.prepare(
            "SELECT * FROM contentFile
             WHERE ltrim(replace(Path,char(92),'/'),'/')=? COLLATE NOCASE AND rb_local_deleted=0",
        )?;
        let mut candidates = matches.query([path.trim_start_matches('/')])?;
        let Some(row) = candidates.next()? else {
            ensure!(!has_files, "The desktop registration for {path} is missing");
            continue;
        };
        let id: String = row.get("ID")?;
        let registered_owner: String = row.get("ContentID")?;
        let registered_path: String = row.get("Path")?;
        let registration_state = ensure_idle(row, &path);
        let hash: String = row.get("Hash")?;
        let size: i64 = row.get("Size")?;
        let local: Option<String> = row.get("rb_local_path")?;
        ensure!(
            candidates.next()?.is_none()
                && registered_owner == owner
                && registered_path.replace('\\', "/").trim_start_matches('/')
                    == path.trim_start_matches('/'),
            "Ambiguous native file registration for {path}"
        );
        registration_state?;
        let target = source.join(&file.relative_path);
        check_local_path(local, &target, &path)?;
        let (stem, extension) = path
            .rsplit_once('.')
            .context("Missing analysis file extension")?;
        let old =
            super::grid::read_sidecar(&source.join("share"), &format!("{stem}.DAT"), extension)?
                .context("Registered analysis file is missing")?;
        let before_sha: [u8; 32] = Sha256::digest(&old).into();
        ensure!(
            before_sha == file.expected_sha256
                && i64::try_from(old.len())? == size
                && hash.eq_ignore_ascii_case(&crate::digest_hex::hex_lower(&Md5::digest(&old))),
            "Native registration size or checksum is stale for {path}"
        );
        let new_hash = crate::digest_hex::hex_lower(&Md5::digest(&file.contents));
        result.push(Registration {
            id,
            hash: if hash.bytes().any(|b| b.is_ascii_uppercase()) {
                new_hash.to_ascii_uppercase()
            } else {
                new_hash
            },
            size: i64::try_from(file.contents.len())?,
        });
    }
    Ok(result)
}

pub(super) fn check(
    db: &Connection,
    owner: &str,
    source: &Path,
    files: &[FileChange],
) -> Result<()> {
    registrations(db, owner, source, files).map(|_| ())
}

pub(super) fn update(
    db: &Connection,
    owner: &str,
    source: &Path,
    files: &[FileChange],
    usn: &mut i64,
    timestamp: &str,
) -> Result<()> {
    for registration in registrations(db, owner, source, files)? {
        *usn = usn
            .checked_add(1)
            .context("Desktop update counter overflow")?;
        ensure!(db.execute(
            "UPDATE contentFile SET Hash=?1,Size=?2,rb_local_usn=?3,updated_at=?4,rb_local_synced=0
             WHERE ID=?5 AND ContentID=?6 AND rb_local_deleted=0",
            params![registration.hash,registration.size,*usn,timestamp,registration.id,owner],
        )? == 1, "Native analysis registration changed during write-back");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_registry() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE contentFile(ID PRIMARY KEY, ContentID, Path, Hash, Size, rb_local_path,
           rb_insync_hash, rb_insync_local_usn, rb_file_hash_dirty, rb_local_file_status, rb_in_progress,
           rb_process_type, rb_temp_path, rb_file_size_dirty, rb_data_status, rb_local_data_status,
           rb_local_deleted, rb_local_synced, usn, rb_local_usn, updated_at);")?;
        Ok(db)
    }

    #[test]
    fn a_mismatched_owner_digest_or_cloud_registration_blocks_the_grid() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rel = Path::new("share/PIONEER/USBANLZ/P001/ANLZ0000.DAT");
        let target = dir.path().join(rel);
        std::fs::create_dir_all(target.parent().unwrap())?;
        let mut original = [0u8; 28];
        original[..4].copy_from_slice(b"PMAI");
        original[4..8].copy_from_slice(&28u32.to_be_bytes());
        original[8..12].copy_from_slice(&28u32.to_be_bytes());
        std::fs::write(&target, original)?;
        let db = file_registry()?;
        db.execute(
            "INSERT INTO contentFile(ID,ContentID,Path,Hash,Size,rb_local_deleted,rb_local_synced)
                    VALUES('f','1','/PIONEER/USBANLZ/P001/ANLZ0000.DAT',?1,?2,0,0)",
            params![
                crate::digest_hex::hex_lower(&Md5::digest(original)),
                original.len() as i64
            ],
        )?;
        let source = "/PIONEER/USBANLZ/P001/ANLZ0000.DAT";
        let share = dir.path().join("share");
        check_inventory(&db, "1", &share, source)?;
        db.execute("INSERT INTO contentFile(ID,ContentID,Path,Hash,Size,rb_local_deleted,rb_local_synced)
              SELECT 'missing',ContentID,replace(Path,'.DAT','.3EX'),Hash,Size,0,0 FROM contentFile WHERE ID='f'", [])?;
        assert!(check_inventory(&db, "1", &share, source)
            .unwrap_err()
            .to_string()
            .contains("missing"));
        db.execute(
            "UPDATE contentFile SET Path=replace(Path,'ANLZ0000','ANLZ0001') WHERE ID='missing'",
            [],
        )?;
        assert!(check_inventory(&db, "1", &share, source).is_err());
        db.execute(
            "UPDATE contentFile SET rb_local_deleted=1 WHERE ID='missing'",
            [],
        )?;
        let embedding = super::super::embedding::test_embedding(b"0");
        std::fs::write(target.with_extension("3EX"), &embedding)?;
        let recorded = "/PIONEER/USBANLZ/P001/ANLZ0000.3EX";
        db.execute(
            "INSERT INTO contentFile(ID,ContentID,Path,Hash,Size,rb_local_deleted,rb_local_synced)
                    VALUES('embedding','1',?1,?2,?3,0,0)",
            params![
                recorded,
                crate::digest_hex::hex_lower(&Md5::digest(&embedding)),
                i64::try_from(embedding.len())?
            ],
        )?;
        assert_eq!(
            check_inventory(&db, "1", &share, source)?,
            Some(Sha256::digest(&embedding).into())
        );
        db.execute(
            "UPDATE contentFile SET rb_local_path=?1 WHERE ID='embedding'",
            [target.to_string_lossy().as_ref()],
        )?;
        assert!(check_inventory(&db, "1", &share, source)
            .unwrap_err()
            .to_string()
            .contains("registered local path"));
        db.execute(
            "UPDATE contentFile SET rb_local_path=NULL WHERE ID='embedding'",
            [],
        )?;
        db.execute("INSERT INTO contentFile(ID,ContentID,Path,rb_local_deleted) VALUES('other owner','2',?1,0)",[recorded])?;
        assert_eq!(check_inventory(&db, "1", &share, source)?, None);
        db.execute(
            "UPDATE contentFile SET rb_local_deleted=1 WHERE ID IN ('embedding','other owner')",
            [],
        )?;
        let changes = [FileChange {
            relative_path: rel.into(),
            expected_sha256: Sha256::digest(original).into(),
            contents: b"changed".to_vec(),
        }];
        check(&db, "1", dir.path(), &changes)?;
        db.execute(
            "INSERT INTO contentFile(ID,ContentID,Path,rb_local_deleted)
                    SELECT 'alias','2',ltrim(Path,'/'),0 FROM contentFile WHERE ID='f'",
            [],
        )?;
        assert!(check(&db, "1", dir.path(), &changes).is_err());
        db.execute("DELETE FROM contentFile WHERE ID='alias'", [])?;
        assert!(check(&db, "other", dir.path(), &changes).is_err());
        db.execute("UPDATE contentFile SET rb_in_progress=1", [])?;
        let reason = check(&db, "1", dir.path(), &changes)
            .unwrap_err()
            .to_string();
        assert!(
            reason.contains("rb_in_progress=1") && reason.contains(source),
            "{reason}"
        );
        db.execute(
            "UPDATE contentFile SET rb_in_progress=0, Hash='outdated'",
            [],
        )?;
        let mut usn = 1;
        assert!(update(&db, "1", dir.path(), &changes, &mut usn, "now").is_err());
        assert_eq!(usn, 1);
        assert_eq!(std::fs::read(&target)?, original);
        Ok(())
    }

    #[test]
    fn inventory_names_each_blocking_field_and_analysis_companion() -> Result<()> {
        let db = file_registry()?;
        let dir = tempfile::tempdir()?;
        let share = dir.path().join("share");
        let source = "/PIONEER/USBANLZ/P001/ANLZ0000.DAT";
        let dat = share.join(source.trim_start_matches('/'));
        std::fs::create_dir_all(dat.parent().unwrap())?;
        for ext in ["DAT", "EXT", "2EX", "3EX"] {
            let bytes = format!("inventory fixture {ext}");
            std::fs::write(dat.with_extension(ext), &bytes)?;
            db.execute(
                "INSERT INTO contentFile(ID, ContentID, Path, Hash, Size, rb_local_deleted,
                    rb_local_synced, rb_local_usn) VALUES(?1,'track',?2,?3,?4,0,0,27)",
                params![
                    ext,
                    source.replace(".DAT", &format!(".{ext}")),
                    crate::digest_hex::hex_lower(&Md5::digest(&bytes)),
                    i64::try_from(bytes.len())?
                ],
            )?;
        }
        let inventory = |db: &Connection| check_inventory(db, "track", &share, source);
        inventory(&db)?; // Optional NULLs and a local update sequence are normal.
        db.execute_batch("UPDATE contentFile SET rb_file_hash_dirty=0, rb_file_size_dirty=0,
            rb_in_progress=0, rb_process_type=0, rb_temp_path='', rb_local_file_status=0,
            rb_data_status=0, rb_local_data_status=0, rb_insync_hash='', rb_insync_local_usn=0, usn=0")?;
        inventory(&db)?;
        for (ext, setting, reported) in [
            ("DAT", "rb_file_hash_dirty=1", "rb_file_hash_dirty=1"),
            ("EXT", "rb_file_size_dirty=1", "rb_file_size_dirty=1"),
            ("2EX", "rb_in_progress=1", "rb_in_progress=1"),
            ("3EX", "rb_process_type=7", "rb_process_type=7"),
            ("DAT", "rb_temp_path='private'", "rb_temp_path=present"),
            ("EXT", "rb_local_file_status=91", "rb_local_file_status=91"),
            ("2EX", "rb_data_status=-8", "rb_data_status=-8"),
            ("3EX", "rb_local_data_status=1", "rb_local_data_status=1"),
            ("DAT", "rb_local_synced=1", "rb_local_synced=1"),
            ("EXT", "rb_insync_hash='private'", "rb_insync_hash=present"),
            ("2EX", "rb_insync_local_usn=23", "rb_insync_local_usn=23"),
            ("3EX", "usn=46", "usn=46"),
            ("2EX", "rb_local_synced=NULL", "rb_local_synced=NULL"),
            (
                "DAT",
                "rb_process_type='private'",
                "rb_process_type=unexpected Text",
            ),
            (
                "EXT",
                "rb_insync_hash=x'0102'",
                "rb_insync_hash=unexpected Blob",
            ),
        ] {
            let trial = db.unchecked_transaction()?;
            trial.execute(
                &format!("UPDATE contentFile SET {setting} WHERE ID=?"),
                [ext],
            )?;
            let reason = inventory(&trial).unwrap_err().to_string();
            assert!(
                reason.contains(&format!("ANLZ0000.{ext}")) && reason.contains(reported),
                "{reason}"
            );
            assert!(!reason.contains("private"), "{reason}");
        }
        db.execute(
            "UPDATE contentFile SET rb_file_hash_dirty=1, rb_temp_path='private',
            rb_insync_hash='private', usn=11 WHERE ID='2EX'",
            [],
        )?;
        let reason = inventory(&db).unwrap_err().to_string();
        for detail in [
            "ANLZ0000.2EX",
            "rb_file_hash_dirty=1",
            "rb_temp_path=present",
            "rb_insync_hash=present",
            "usn=11",
            "refresh the preview",
        ] {
            assert!(reason.contains(detail), "{reason}");
        }
        assert!(
            !reason.contains("private") && !reason.contains("rb_in_progress"),
            "{reason}"
        );
        Ok(())
    }
}
