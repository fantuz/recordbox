//! Explicit import suggestions for local Dropbox and Google Drive folders.
//! Provider metadata identifies directories, never the identity of a collection.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_ROOTS: usize = 24;
const MAX_CONFIG: u64 = 1_048_576;
const LIBRARY_DIRS: [&str; 8] = [
    "",
    "rekordbox",
    "rekordbox6",
    "rekordbox7",
    "Master",
    "PIONEER/Master",
    "Pioneer/rekordbox",
    "AlphaTheta/rekordbox",
];

pub(crate) fn is_online_only_metadata(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        metadata.file_attributes()
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        metadata.st_flags() & SF_DATALESS != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = metadata;
        false
    }
}

/// Inspect in parent-first order so checking an offline directory never opens its children.
pub(crate) fn online_only(path: &Path) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        if !path.is_absolute() || !local_drive(path) {
            return true;
        }
        for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if !part.is_absolute() {
                continue;
            }
            match fs::symlink_metadata(part) {
                Ok(m) if is_online_only_metadata(&m) => return true,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = path;
    false
}

pub(crate) fn is_local_file(path: &Path) -> bool {
    matches!(super::plain_entry(path), Ok(Some(m)) if m.is_file() && !is_online_only_metadata(&m))
}

#[cfg(windows)]
pub(crate) fn local_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // DRIVE_REMOVABLE / DRIVE_FIXED. A mapped network share also has a drive letter.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3)
}

#[cfg(not(windows))]
pub(crate) fn local_drive(path: &Path) -> bool {
    use std::cell::RefCell;
    thread_local! {
        static REMOTE: RefCell<Option<(Instant, Vec<PathBuf>)>> = const { RefCell::new(None) };
    }
    if path.as_os_str().as_encoded_bytes().starts_with(b"//") {
        return false;
    }
    // Read the kernel mount table without touching the prospective path. Refresh
    // once per second per importer thread rather than once per collection row.
    REMOTE.with_borrow_mut(|cache| {
        if cache
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() >= Duration::from_secs(1))
        {
            *cache = Some((Instant::now(), remote_mounts()));
        }
        !cache
            .as_ref()
            .unwrap()
            .1
            .iter()
            .any(|root| path.starts_with(root))
    })
}

#[cfg(target_os = "linux")]
fn remote_mounts() -> Vec<PathBuf> {
    fs::read("/proc/self/mounts")
        .map(|data| remote_linux_mounts(&data))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn remote_linux_mounts(table: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut mounts = Vec::new();
    for line in table.split(|&c| c == b'\n') {
        let mut fields = line.split(|&c| c == b' ');
        let (Some(path), Some(kind)) = (fields.nth(1), fields.next()) else {
            continue;
        };
        if !matches!(
            kind,
            b"nfs"
                | b"nfs4"
                | b"cifs"
                | b"smb3"
                | b"afs"
                | b"autofs"
                | b"davfs"
                | b"fuse.davfs"
                | b"fuse.sshfs"
                | b"fuse.rclone"
                | b"fuse.google-drive-ocamlfuse"
        ) {
            continue;
        }
        let mut decoded = Vec::with_capacity(path.len());
        let mut i = 0;
        while i < path.len() {
            if path[i] == b'\\' && path.len() - i >= 4 {
                let escape = &path[i + 1..i + 4];
                if let Some(byte) = match escape {
                    b"040" => Some(b' '),
                    b"011" => Some(b'\t'),
                    b"012" => Some(b'\n'),
                    b"134" => Some(b'\\'),
                    _ => None,
                } {
                    decoded.push(byte);
                    i += 4;
                    continue;
                }
            }
            decoded.push(path[i]);
            i += 1;
        }
        mounts.push(std::ffi::OsString::from_vec(decoded).into());
    }
    mounts
}

#[cfg(target_os = "macos")]
fn remote_mounts() -> Vec<PathBuf> {
    use std::{
        ffi::{CStr, OsStr},
        mem::{size_of, MaybeUninit},
        os::unix::ffi::OsStrExt,
        ptr,
    };
    // MNT_NOWAIT returns cached mount information, unlike statfs(target),
    // which would make a potentially blocked call to the network filesystem.
    let count = unsafe { libc::getfsstat(ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if !(1..=4096).contains(&count) {
        return Vec::new();
    }
    let mut entries = vec![MaybeUninit::<libc::statfs>::uninit(); count as usize + 4];
    let cap = (entries.len() * size_of::<libc::statfs>()) as i32;
    let found = unsafe { libc::getfsstat(entries.as_mut_ptr().cast(), cap, libc::MNT_NOWAIT) };
    entries
        .iter()
        .take(found.max(0) as usize)
        .filter_map(|entry| {
            // getfsstat filled these entries and NUL-terminated f_mntonname.
            let fs = unsafe { entry.assume_init_ref() };
            let name = unsafe { CStr::from_ptr(fs.f_mntonname.as_ptr()) };
            (fs.f_flags & libc::MNT_LOCAL as u32 == 0)
                .then(|| PathBuf::from(OsStr::from_bytes(name.to_bytes())))
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn remote_mounts() -> Vec<PathBuf> {
    Vec::new()
}

pub(crate) fn redirected(path: &Path, metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            Storage::FileSystem::{
                FindClose, FindFirstFileW, FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
            },
        };
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            return false;
        }
        // A locally retained Windows Cloud Files entry is a reparse point too. Examine
        // the tag without opening the file or following a junction. Reject unknown tags.
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let handle = unsafe { FindFirstFileW(name.as_ptr(), &mut found) };
        if handle == INVALID_HANDLE_VALUE {
            return true;
        }
        unsafe {
            FindClose(handle);
        }
        !cloud_reparse_tag(found.dwReserved0)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        metadata.file_type().is_symlink()
    }
}

#[cfg(any(windows, test))]
fn cloud_reparse_tag(tag: u32) -> bool {
    // IO_REPARSE_TAG_CLOUD and IO_REPARSE_TAG_CLOUD_1 through _F in winnt.h.
    tag & !0x0000_f000 == 0x9000_001a
}

fn directory(path: &Path) -> bool {
    matches!(super::plain_entry(path), Ok(Some(m)) if m.is_dir() && !is_online_only_metadata(&m))
}

fn add_root(roots: &mut Vec<(PathBuf, &'static str)>, path: &Path, provider: &'static str) {
    if roots.len() >= MAX_ROOTS || !directory(path) {
        return;
    }
    if let Ok(path) = path.canonicalize() {
        if !roots.iter().any(|(p, _)| p == &path) {
            roots.push((path, provider));
        }
    }
}

fn dropbox_accounts(roots: &mut Vec<(PathBuf, &'static str)>, config: &Path) {
    let Ok(Some(metadata)) = super::plain_entry(config) else {
        return;
    };
    if !metadata.is_file() || metadata.len() > MAX_CONFIG || is_online_only_metadata(&metadata) {
        return;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(file) = options.open(config) else {
        return;
    };
    let mut bytes = Vec::new();
    if file.take(MAX_CONFIG + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_CONFIG
    {
        return;
    }
    let Ok(serde_json::Value::Object(accounts)) =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
    else {
        return;
    };
    for account in accounts.values().take(16) {
        if let Some(path) = account.get("path").and_then(|p| p.as_str()) {
            let path = Path::new(path);
            if path.parent().is_some() {
                add_root(roots, path, "Dropbox");
            }
        }
    }
}

fn local_roots(
    home: &Path,
    configs: &[PathBuf],
    registrations: &[(PathBuf, &'static str)],
) -> Vec<(PathBuf, &'static str)> {
    let mut roots = Vec::new();
    for config in configs {
        dropbox_accounts(&mut roots, config);
    }
    for (path, provider) in registrations {
        // A bare drive is only accepted by the separate Google Drive volume-label check.
        if path.parent().is_some() {
            add_root(&mut roots, path, provider);
        }
    }
    for (name, provider) in [
        ("Dropbox", "Dropbox"),
        ("Google Drive", "Google Drive"),
        ("GoogleDrive", "Google Drive"),
    ] {
        add_root(&mut roots, &home.join(name), provider);
    }
    // Dropbox Business can use a team name when the local account file is absent.
    if directory(home) {
        if let Ok(entries) = fs::read_dir(home) {
            for entry in entries.take(128).flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.split([' ', '_', '-']).any(|part| part == "dropbox") {
                    add_root(&mut roots, &entry.path(), "Dropbox");
                }
            }
        }
    }
    // Each File Provider account gets its own directory. Keep the account path so
    // a saved database nested under it can still be recognised as cloud-managed.
    let container = home.join("Library/CloudStorage");
    if directory(&container) {
        if let Ok(entries) = fs::read_dir(&container) {
            for entry in entries.take(128).flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let provider = if name.starts_with("dropbox") {
                    "Dropbox"
                } else if name.starts_with("googledrive") {
                    "Google Drive"
                } else {
                    continue;
                };
                add_root(&mut roots, &entry.path(), provider);
            }
        }
    }
    roots
}

/// Local drive roots (Windows) or mounted local volumes (`/Volumes` on macOS,
/// `/media/$USER` and `/run/media/$USER` on Linux), for the location audit.
/// Network drives, shares and empty card-reader slots are left out. Lists at
/// most a few dozen roots.
pub(crate) fn local_volumes() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z')
            .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
            .filter(|root| drive_state(root) == Some(DriveState::Local))
            .collect()
    }
    #[cfg(not(windows))]
    {
        let mut parents = vec![PathBuf::from("/Volumes")];
        if let Some(user) = std::env::var_os("USER") {
            parents.push(Path::new("/media").join(&user));
            parents.push(Path::new("/run/media").join(&user));
        }
        let mut volumes = Vec::new();
        for parent in parents {
            let Ok(entries) = fs::read_dir(&parent) else {
                continue;
            };
            for entry in entries.flatten().take(MAX_ROOTS) {
                let path = entry.path();
                if volumes.len() < MAX_ROOTS && directory(&path) && local_drive(&path) {
                    volumes.push(path);
                }
            }
        }
        volumes.sort();
        volumes
    }
}

/// What a Windows drive letter is on this computer, for the location audit.
/// Only Windows builds construct it; every build matches on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum DriveState {
    /// No drive uses the letter, such as a disk that was `D:` and is gone.
    Unused,
    /// A removable drive without media, such as an empty card-reader slot.
    NoMedia,
    /// A fixed or removable local drive that is ready.
    Local,
    /// A network, optical or unknown drive, which the audit does not check.
    Other,
}

/// The state of the drive letter of `path`. `None` for a path without a drive
/// letter and on other systems.
pub(crate) fn drive_state(path: &Path) -> Option<DriveState> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return None;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return None;
        };
        let letter = letter.to_ascii_uppercase();
        let index = letter.checked_sub(b'A').filter(|n| *n < 26)?;
        // SAFETY: GetLogicalDrives takes no arguments and returns a bit mask.
        if unsafe { GetLogicalDrives() } & (1u32 << index) == 0 {
            return Some(DriveState::Unused);
        }
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: `root` is a NUL-terminated wide string that outlives the call.
        Some(match unsafe { GetDriveTypeW(root.as_ptr()) } {
            // DRIVE_NO_ROOT_DIR
            1 => DriveState::Unused,
            // DRIVE_REMOVABLE and DRIVE_FIXED. Only these are read, and an
            // empty slot answers ERROR_NOT_READY at once.
            2 | 3 => match fs::metadata(format!("{}:\\", letter as char)) {
                Ok(_) => DriveState::Local,
                Err(error) if error.raw_os_error() == Some(21) => DriveState::NoMedia,
                Err(_) => DriveState::Other,
            },
            _ => DriveState::Other,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

pub(in crate::rbimport) fn roots() -> Vec<(PathBuf, &'static str)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    #[cfg(windows)]
    let configs: Vec<_> = [dirs::data_dir(), dirs::data_local_dir()]
        .into_iter()
        .flatten()
        .map(|path| path.join("Dropbox/info.json"))
        .collect();
    #[cfg(not(windows))]
    let configs = [
        home.join(".dropbox/info.json"),
        home.join("Library/Application Support/Dropbox/info.json"),
    ];
    #[cfg(windows)]
    let registrations = crate::collection_cleanup::paths::desktop_cloud_registrations();
    #[cfg(not(windows))]
    let registrations = [];
    let mut roots = local_roots(&home, &configs, &registrations);
    #[cfg(windows)]
    for disk in drive_volumes() {
        add_root(&mut roots, &disk, "Google Drive");
    }
    roots.sort_by(|a, b| a.0.cmp(&b.0));
    roots
}

#[cfg(windows)]
fn drive_volumes() -> Vec<PathBuf> {
    use std::ptr;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    let mask = unsafe { GetLogicalDrives() };
    let mut result = Vec::new();
    for n in 0..26 {
        if mask & (1 << n) == 0 {
            continue;
        }
        let letter = b'A' + n;
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // GetVolumeInformationW can wait on a share or removable media. Query only fixed volumes.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
            continue;
        }
        let mut label = [0u16; 261];
        if unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            )
        } == 0
        {
            continue;
        }
        let end = label.iter().position(|&c| c == 0).unwrap_or(label.len());
        if google_volume_label(&String::from_utf16_lossy(&label[..end])) {
            result.push(PathBuf::from(format!("{}:\\", letter as char)));
        }
    }
    result
}

#[cfg(any(windows, test))]
fn google_volume_label(label: &str) -> bool {
    let label = label.trim().to_ascii_lowercase();
    ["google drive", "googledrive"].into_iter().any(|prefix| {
        label
            .strip_prefix(prefix)
            .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(' '))
    })
}

struct ScanBudget {
    deadline: Instant,
    folders_left: usize,
    entries_left: usize,
    partial: bool,
}

impl ScanBudget {
    fn new() -> Self {
        Self {
            deadline: Instant::now() + Duration::from_secs(2),
            folders_left: 128,
            entries_left: 4096,
            partial: false,
        }
    }

    fn has_time(&mut self) -> bool {
        let available = Instant::now() < self.deadline;
        self.partial |= !available;
        available
    }

    fn probe(
        &mut self,
        folder: &Path,
        provider: &'static str,
        found: &mut Vec<(PathBuf, &'static str)>,
    ) -> bool {
        if !self.has_time() || self.folders_left == 0 {
            self.partial = true;
            return false;
        }
        self.folders_left -= 1;
        if !directory(folder) {
            return true;
        }
        for layout in LIBRARY_DIRS {
            if !self.has_time() {
                return false;
            }
            let db = folder.join(layout).join("master.db");
            if !found.iter().any(|(path, _)| path == &db) && is_local_file(&db) {
                found.push((db, provider));
            }
        }
        true
    }
}

pub(super) struct CandidateScan {
    pub files: Vec<(PathBuf, &'static str)>,
    pub partial: bool,
}

/// Share a cooperative budget across all accounts, using the Workbench limits.
/// Probe fixed layouts first, then a single level of team/customer directories.
/// Opening database contents is reserved for the explicitly chosen import.
pub(super) fn candidates(roots: &[(PathBuf, &'static str)]) -> CandidateScan {
    candidates_with_budget(roots, ScanBudget::new())
}

fn candidates_with_budget(
    roots: &[(PathBuf, &'static str)],
    mut budget: ScanBudget,
) -> CandidateScan {
    let mut files = Vec::new();
    budget.partial |= roots.len() >= MAX_ROOTS;
    collect_candidates(roots, &mut budget, &mut files);
    files.sort_by(|left, right| left.0.cmp(&right.0));
    CandidateScan {
        files,
        partial: budget.partial,
    }
}

fn collect_candidates(
    roots: &[(PathBuf, &'static str)],
    budget: &mut ScanBudget,
    files: &mut Vec<(PathBuf, &'static str)>,
) {
    // A large first account must not delay fixed-layout probes in later accounts.
    for (root, provider) in roots {
        if !budget.probe(root, provider, files)
            || !budget.probe(&root.join("My Drive"), provider, files)
        {
            return;
        }
    }
    for (root, provider) in roots {
        if !budget.has_time() {
            return;
        }
        // Recheck after the first pass. An account may have been disconnected or freed.
        if !directory(root) {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let my_drive = root.join("My Drive");
        let mut teams = 0;
        for (index, entry) in entries.enumerate() {
            if !budget.has_time() || budget.entries_left == 0 {
                budget.partial = true;
                return;
            }
            if index == 128 {
                budget.partial = true;
                break;
            }
            budget.entries_left -= 1;
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(['.', '$']) || entry.path() == my_drive {
                continue;
            }
            if entry.file_type().is_ok_and(|m| m.is_dir()) {
                if teams == 24 {
                    budget.partial = true;
                    break;
                }
                teams += 1;
                if !budget.probe(&entry.path(), provider, files) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate_paths(root: &Path) -> Vec<PathBuf> {
        candidates(&[(root.to_owned(), "Test provider")])
            .files
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    fn library(root: &Path, relative: &str) -> PathBuf {
        let db = root.join(relative).join("master.db");
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        fs::write(&db, b"fixture; discovery must not open any SQL").unwrap();
        db
    }

    #[test]
    fn dropbox_config_finds_team_database_without_confusing_media_or_local_library() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        let team = home.join("Test DJ team");
        let db = library(&team, "Customer A/rekordbox");
        let deep = library(&team, "unrelated/deep/archive");
        let home_db = home.join("Dropbox/Music/library.db");
        fs::create_dir_all(home_db.parent().unwrap()).unwrap();
        fs::write(&home_db, b"recordbox destination").unwrap();
        let config = home.join("info.json");
        let mut data = b"\xef\xbb\xbf".to_vec();
        data.extend(
            serde_json::to_vec(&serde_json::json!({
                "business": {"path": team, "token": "ignored"},
                "personal": {"path": "a relative path"}
            }))
            .unwrap(),
        );
        fs::write(&config, data).unwrap();
        let roots = local_roots(&home, &[config], &[]);
        assert_eq!(
            roots
                .iter()
                .filter(|(_, provider)| *provider == "Dropbox")
                .count(),
            2
        );
        let candidates = candidate_paths(&team);
        assert_eq!(candidates, [db]);
        assert!(!candidates.contains(&deep));
        assert!(candidate_paths(&home.join("Dropbox")).is_empty());
    }

    #[test]
    fn google_file_provider_accounts_offer_separate_locations() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        let accounts = home.join("Library/CloudStorage");
        let a = accounts.join("GoogleDrive-dj");
        let b = accounts.join("GoogleDrive-studio");
        let a_db = library(&a, "My Drive/PIONEER/Master");
        let b_db = library(&b, "Pioneer/rekordbox");
        library(&accounts, "OtherProvider/archive");
        let roots = local_roots(&home, &[], &[]);
        assert_eq!(roots.len(), 2);
        assert!(roots
            .iter()
            .all(|(_, provider)| *provider == "Google Drive"));
        assert_eq!(candidate_paths(&a), [a_db]);
        assert_eq!(candidate_paths(&b), [b_db]);
    }

    #[test]
    fn registered_locations_find_custom_local_folders_and_skip_unavailable_ones() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        let mirror = home.join("Mirrored collection");
        let team = home.join("Team music");
        fs::create_dir(&mirror).unwrap();
        fs::create_dir(&team).unwrap();
        let registrations = [
            (mirror.clone(), "Google Drive"),
            (mirror.clone(), "Google Drive"),
            (team.clone(), "Dropbox"),
            (home.join("Disconnected provider"), "Dropbox"),
            (PathBuf::from("relative/provider"), "Google Drive"),
            (
                home.ancestors()
                    .find(|p| p.is_absolute() && p.parent().is_none())
                    .unwrap_or(&home)
                    .to_owned(),
                "Google Drive",
            ),
        ];
        assert_eq!(
            local_roots(&home, &[], &registrations),
            [(mirror, "Google Drive"), (team, "Dropbox")]
        );
    }

    #[test]
    fn fixed_layouts_in_all_accounts_are_probed_before_bounded_fallback() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        let dropbox = home.join("Dropbox");
        let drive = home.join("Google Drive");
        let dropbox_db = library(&dropbox, "rekordbox7");
        library(&dropbox, "Team/rekordbox");
        let drive_db = library(&drive, "My Drive/PIONEER/Master");
        let roots = [(dropbox, "Dropbox"), (drive, "Google Drive")];
        let mut budget = ScanBudget::new();
        budget.folders_left = 4;
        let scan = candidates_with_budget(&roots, budget);
        assert_eq!(
            scan.files,
            [(dropbox_db, "Dropbox"), (drive_db, "Google Drive")]
        );
        assert!(scan.partial);
    }

    #[test]
    fn shared_entry_and_time_limits_return_partial_results() {
        let case = tempfile::tempdir().unwrap();
        let root = case.path().canonicalize().unwrap().join("Dropbox");
        let direct = library(&root, "");
        library(&root, "Team/rekordbox");
        let roots = [(root, "Dropbox")];
        let mut budget = ScanBudget::new();
        budget.entries_left = 0;
        let scan = candidates_with_budget(&roots, budget);
        assert_eq!(scan.files, [(direct, "Dropbox")]);
        assert!(scan.partial);

        let mut budget = ScanBudget::new();
        budget.deadline = Instant::now();
        let scan = candidates_with_budget(&roots, budget);
        assert!(scan.files.is_empty());
        assert!(scan.partial);
    }

    #[test]
    fn fixed_drive_label_and_cloud_file_reparse_tags_are_narrowly_recognized() {
        for label in ["Google Drive", "GoogleDrive (account 2)"] {
            assert!(google_volume_label(label));
        }
        for label in ["Google DriveBackup", "NAS", "Backup Drive"] {
            assert!(!google_volume_label(label));
        }
        assert!(cloud_reparse_tag(0x9000_001a));
        assert!(cloud_reparse_tag(0x9000_f01a));
        assert!(!cloud_reparse_tag(0xa000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert!(!cloud_reparse_tag(0xa000_000c)); // IO_REPARSE_TAG_SYMLINK
    }

    #[test]
    fn malformed_or_oversize_metadata_leaves_conventional_root_available() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        library(&home, "Dropbox/rekordbox");
        let config = home.join("info.json");
        for bytes in [b"bad json".to_vec(), vec![b' '; MAX_CONFIG as usize + 1]] {
            fs::write(&config, bytes).unwrap();
            assert_eq!(
                local_roots(&home, std::slice::from_ref(&config), &[]),
                [(home.join("Dropbox"), "Dropbox")]
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn network_mounts_exclude_streams_and_keep_external_local_audio() {
        let table = br"dev / ext4 rw 0 0
server:/data /media/Music\040share nfs4 rw 0 0
stream /mnt/GoogleDrive fuse.rclone rw 0 0
/dev/sdb1 /media/DJ\040USB fuseblk rw 0 0
";
        assert_eq!(
            remote_linux_mounts(table),
            [
                Path::new("/media/Music share"),
                Path::new("/mnt/GoogleDrive")
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn skips_redirected_team_folders_and_linked_master_files() {
        let case = tempfile::tempdir().unwrap();
        let home = case.path().canonicalize().unwrap();
        let external = library(&home, "other");
        let root = home.join("Dropbox");
        fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&external, root.join("master.db")).unwrap();
        std::os::unix::fs::symlink(home.join("other"), root.join("team")).unwrap();
        assert!(candidate_paths(&root).is_empty());
    }
}
