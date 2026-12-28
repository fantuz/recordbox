//! Location audit of a rekordbox collection (#200).
//!
//! Every active `djmdContent` entry gets one [`Class`]: present here,
//! relocatable, missing here, another computer's entry, unverified, a cloud
//! twin, a cloud entry with or without a local copy, or rekordbox's demo
//! content. Sampler use, shared paths and online-only placeholders are flags.
//!
//! Read-only. The audit reads a private snapshot and file metadata on this
//! computer. It never opens audio, lists a music folder, downloads an
//! online-only file, probes a network share or changes the library. It
//! reports rekordbox's cloud entries and never proposes to change them.
//!
//! Paths are compared the way rekordbox's computers spell them: a Windows
//! drive or share path ignores letter case (a simple per-character case fold
//! close to NTFS's upcase table), slash direction, a `/` before the drive
//! letter and the Unicode normalization form. A POSIX path keeps its case.
//! These keys only group entries for the report. Stored paths and identities
//! stay exact. A move suggestion rests on the relative path and the recorded
//! size only: it is advice, not proof that two files hold the same audio.
//!
//! The health panel uses the write-back preflight's sync counters. Location
//! grouping remains advisory and keeps POSIX case. Never use a suggested
//! path or the grouping key as authorization for write-back.
use super::super::{
    discovery::{self, cloud::DriveState},
    media,
};
use anyhow::{ensure, Context as _, Result};
use rusqlite::{types::Value, Connection};
use serde::Serialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use unicode_normalization::UnicodeNormalization;

/// Recordbox's interface is in English. The audit's user-facing words live
/// here so a later translation has one place to start.
pub(crate) mod text {
    pub const PRESENT: &str = "Present here";
    pub const PRESENT_HELP: &str =
        "A local entry whose file is at its recorded path on this computer.";
    pub const RELOCATABLE: &str = "Relocatable";
    pub const RELOCATABLE_HELP: &str = "A local entry whose file is not at its recorded path. A file with the same relative path exists under another drive, volume or chosen folder, with the recorded size where rekordbox recorded one. Nothing is relocated.";
    pub const MISSING: &str = "Missing here";
    pub const MISSING_HELP: &str = "A local entry of this computer whose file is not on this computer. rekordbox's File → Display All Missing Files lists this kind of entry.";
    pub const OTHER_COMPUTER: &str = "Another computer's entry";
    pub const OTHER_COMPUTER_HELP: &str = "A local entry created on another computer or in another database, whose file is not here. Decide whether it is missing on the computer that owns it.";
    pub const UNVERIFIED: &str = "Unverified";
    pub const UNVERIFIED_HELP: &str = "A path this computer cannot check, or more than one possible location. This includes paths from another operating system, network drives, links and online-only folders.";
    pub const CLOUD_TWIN: &str = "Cloud twin";
    pub const CLOUD_TWIN_HELP: &str = "A cloud entry whose original path is the path of another active local entry: two entries for one file. A deck on the computer that holds the file opens the local entry. An XML import or a removal by path reaches the older one.";
    pub const CLOUD_LOCAL_COPY: &str = "Cloud, local copy here";
    pub const CLOUD_LOCAL_COPY_HELP: &str = "A cloud entry whose original file, or the file in this computer's Dropbox folder, is on this computer.";
    pub const CLOUD_ONLY: &str = "Cloud only";
    pub const CLOUD_ONLY_HELP: &str = "A cloud entry without a local copy here. It plays from the cloud. rekordbox can analyse it only after downloading it.";
    pub const BUNDLED: &str = "rekordbox demo content";
    pub const BUNDLED_HELP: &str =
        "rekordbox's own demo tracks under /Contents/. They are not missing files.";

    pub const FORM_UPLOADED: &str = "rekordbox cloud storage";
    pub const FORM_PROVIDER: &str = "Dropbox-relative path";
    pub const FORM_SERVICE: &str = "Other service";

    pub const FLAG_TWIN: &str = "Has a cloud twin";
    pub const FLAG_SHARED: &str = "Path shared with another entry";
    pub const FLAG_SAMPLER_SLOT: &str = "Sampler slot";
    pub const FLAG_SAMPLER_PATH: &str = "Shares a path with Sampler material";
    pub const FLAG_SAMPLER_FILE: &str = "Possible Sampler copy (same name and size)";
    pub const FLAG_SAMPLER_CAPTURE: &str = "Sampler capture";
    pub const FLAG_ONLINE_ONLY: &str = "Online-only placeholder";
    pub const FLAG_SIZE_UNCHECKED: &str = "No recorded size to compare";
    pub const FLAG_COPY_HERE: &str = "A file with the same relative path is on this computer";
    pub const FLAG_FOUND_TAKEN: &str = "The file found is another entry's file";
    pub const FLAG_AMBIGUOUS: &str = "Multiple matching paths. Check the copies before relocating.";

    pub const ROOT_AVAILABLE: &str = "connected";
    pub const ROOT_NOT_CONNECTED: &str = "not connected";
    pub const ROOT_MISSING: &str = "not on this computer";
    pub const ROOT_UNKNOWN: &str = "cannot be checked here";
    pub const ROOT_UNPARSED: &str = "Unrecognised paths";

    pub const REMAP_FORMAT: &str = r"Enter a recorded drive, share or folder such as D:, \\NAS\Music, /Volumes/Music or /Users/old/Music.";
    pub const REMAP_LOCAL: &str = "Choose a folder on this computer.";
    pub const REMAP_UNAVAILABLE: &str = "A folder to look under is not available on this computer";
    pub const CANCELLED: &str = "The check was cancelled.";

    pub const REPORT_NAME: &str = "Choose a file name for the report.";
    pub const REPORT_DATABASE: &str =
        "Choose a report name that is not a database or one of its files.";
    pub const REPORT_FOLDER: &str = "The report folder does not exist.";
    pub const REPORT_LIBRARY: &str = "Save the report outside the rekordbox library folders.";
    pub const REPORT_TARGET: &str =
        "The chosen file is a database file or lies in a rekordbox library folder.";
}

/// One location class per active entry. The order is the display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Class {
    Present,
    Relocatable,
    Missing,
    OtherComputer,
    Unverified,
    CloudTwin,
    CloudLocalCopy,
    CloudOnly,
    Bundled,
}

impl Class {
    pub(crate) const ALL: [Class; 9] = [
        Class::Present,
        Class::Relocatable,
        Class::Missing,
        Class::OtherComputer,
        Class::Unverified,
        Class::CloudTwin,
        Class::CloudLocalCopy,
        Class::CloudOnly,
        Class::Bundled,
    ];

    /// Stable name for CSV and JSON.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Class::Present => "present",
            Class::Relocatable => "relocatable",
            Class::Missing => "missing",
            Class::OtherComputer => "other_computer",
            Class::Unverified => "unverified",
            Class::CloudTwin => "cloud_twin",
            Class::CloudLocalCopy => "cloud_local_copy",
            Class::CloudOnly => "cloud_only",
            Class::Bundled => "bundled",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Class::Present => text::PRESENT,
            Class::Relocatable => text::RELOCATABLE,
            Class::Missing => text::MISSING,
            Class::OtherComputer => text::OTHER_COMPUTER,
            Class::Unverified => text::UNVERIFIED,
            Class::CloudTwin => text::CLOUD_TWIN,
            Class::CloudLocalCopy => text::CLOUD_LOCAL_COPY,
            Class::CloudOnly => text::CLOUD_ONLY,
            Class::Bundled => text::BUNDLED,
        }
    }

    pub(crate) fn help(self) -> &'static str {
        match self {
            Class::Present => text::PRESENT_HELP,
            Class::Relocatable => text::RELOCATABLE_HELP,
            Class::Missing => text::MISSING_HELP,
            Class::OtherComputer => text::OTHER_COMPUTER_HELP,
            Class::Unverified => text::UNVERIFIED_HELP,
            Class::CloudTwin => text::CLOUD_TWIN_HELP,
            Class::CloudLocalCopy => text::CLOUD_LOCAL_COPY_HELP,
            Class::CloudOnly => text::CLOUD_ONLY_HELP,
            Class::Bundled => text::BUNDLED_HELP,
        }
    }

    pub(crate) fn cloud(self) -> bool {
        matches!(
            self,
            Class::CloudTwin | Class::CloudLocalCopy | Class::CloudOnly
        )
    }
}

/// How a cloud entry records its file (#200, measured on rekordbox 7.3.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CloudForm {
    /// `/contents_<DBID>/<artist>/<album>/<file>`: uploaded by rekordbox. The
    /// name is lowercased, cut to 44 characters and may carry `(2)`, `(3)`.
    Uploaded,
    /// A path relative to the Dropbox root, such as `/Album/Track.flac`, for a
    /// track added from inside the Dropbox folder. `OrgFolderPath` holds the
    /// local Dropbox path of the computer that added it.
    ProviderRelative,
    /// Any other `ServiceID` or `CloudID`.
    Service,
}

impl CloudForm {
    pub(crate) fn key(self) -> &'static str {
        match self {
            CloudForm::Uploaded => "uploaded",
            CloudForm::ProviderRelative => "provider_relative",
            CloudForm::Service => "service",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            CloudForm::Uploaded => text::FORM_UPLOADED,
            CloudForm::ProviderRelative => text::FORM_PROVIDER,
            CloudForm::Service => text::FORM_SERVICE,
        }
    }
}

/// One active `djmdContent` row, as read from the snapshot. Optional columns
/// that an older schema lacks read as empty.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Entry {
    pub id: String,
    pub title: String,
    pub artist: String,
    /// `FolderPath`, the path rekordbox opens.
    pub path: String,
    /// `OrgFolderPath`. For a cloud entry, the file it was uploaded from.
    pub original: String,
    /// `FileSize` in bytes, 0 when not recorded.
    pub size: u64,
    #[serde(skip)]
    pub service: String,
    #[serde(skip)]
    pub cloud_id: String,
    pub device: String,
    pub database: String,
    #[serde(skip)]
    pub file_type: String,
    pub created: String,
}

/// A caution when reviewing apparent duplicates. Never used for identity or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SamplerMatch {
    SharedPath,
    NameAndSize,
}

impl SamplerMatch {
    fn key(self) -> &'static str {
        match self {
            Self::SharedPath => "shared_path",
            Self::NameAndSize => "name_and_size",
        }
    }
}

fn sampler_file(entry: &Entry) -> Option<(String, u64)> {
    let name = entry.path.rsplit(['/', '\\']).next()?;
    (entry.size > 0 && !name.is_empty()).then(|| (name.to_lowercase(), entry.size))
}

/// An entry with its class and evidence.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Row {
    #[serde(flatten)]
    pub entry: Entry,
    pub class: Class,
    pub cloud: Option<CloudForm>,
    /// The file found: a relocation candidate, a cloud entry's local copy, or
    /// a copy of another computer's entry.
    pub found: Option<String>,
    /// The entry whose recorded path is the file found, when there is one.
    pub found_entry: Option<String>,
    /// More than one alternative matched. Never pick a winner by search order.
    pub ambiguous: bool,
    /// The other entry of a cloud twin pair.
    pub twin: Option<String>,
    pub shared_path: bool,
    pub sampler_slot: bool,
    pub sampler_capture: bool,
    pub sampler_match: Option<SamplerMatch>,
    pub online_only: bool,
    /// A file was found, but rekordbox recorded no size to compare.
    pub size_unchecked: bool,
    /// The recorded drive, share, volume or top folder, for grouping.
    pub root: String,
}

impl Row {
    pub(crate) fn flags(&self) -> Vec<&'static str> {
        let mut flags = vec![];
        if self.twin.is_some() && !self.class.cloud() {
            flags.push(text::FLAG_TWIN);
        }
        if self.shared_path {
            flags.push(text::FLAG_SHARED);
        }
        if self.sampler_slot {
            flags.push(text::FLAG_SAMPLER_SLOT);
        }
        if self.sampler_capture {
            flags.push(text::FLAG_SAMPLER_CAPTURE);
        }
        if let Some(evidence) = self.sampler_match {
            flags.push(match evidence {
                SamplerMatch::SharedPath => text::FLAG_SAMPLER_PATH,
                SamplerMatch::NameAndSize => text::FLAG_SAMPLER_FILE,
            });
        }
        if self.online_only {
            flags.push(text::FLAG_ONLINE_ONLY);
        }
        if self.size_unchecked {
            flags.push(text::FLAG_SIZE_UNCHECKED);
        }
        if self.class == Class::OtherComputer && self.found.is_some() {
            flags.push(text::FLAG_COPY_HERE);
        }
        if self.found_entry.is_some() {
            flags.push(text::FLAG_FOUND_TAKEN);
        }
        if self.ambiguous {
            flags.push(text::FLAG_AMBIGUOUS);
        }
        flags
    }

    /// Lower-case text that the list's filter searches.
    pub(crate) fn search_text(&self) -> String {
        let e = &self.entry;
        let mut s = format!(
            "#{} {} {} {} {} {} {}",
            e.id,
            e.artist,
            e.title,
            e.path,
            e.original,
            self.found.as_deref().unwrap_or(""),
            self.class.label()
        );
        if let Some(form) = self.cloud {
            s.push(' ');
            s.push_str(form.label());
        }
        for flag in self.flags() {
            s.push(' ');
            s.push_str(flag);
        }
        s.to_lowercase()
    }
}

/// Whether the recorded root of unresolved entries exists on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RootState {
    Available,
    /// A drive, volume or mount point that is not mounted here.
    NotConnected,
    /// A folder that does not exist here, such as another computer's account.
    Missing,
    Unknown,
}

impl RootState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            RootState::Available => text::ROOT_AVAILABLE,
            RootState::NotConnected => text::ROOT_NOT_CONNECTED,
            RootState::Missing => text::ROOT_MISSING,
            RootState::Unknown => text::ROOT_UNKNOWN,
        }
    }
}

/// Missing, other computers' and unverified entries under one recorded root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct UnresolvedRoot {
    pub root: String,
    pub entries: usize,
    pub state: RootState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct TwinStats {
    pub pairs: usize,
    pub cloud_older: usize,
    pub local_older: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Audit {
    pub counts: BTreeMap<Class, usize>,
    pub twins: TwinStats,
    /// Paths that more than one active entry answers to, by `FolderPath` or
    /// `OrgFolderPath`. An XML import or removal by path reaches only one.
    pub shared_paths: usize,
    pub unresolved_roots: Vec<UnresolvedRoot>,
    pub rows: Vec<Row>,
}

impl Audit {
    pub(crate) fn count(&self, class: Class) -> usize {
        self.counts.get(&class).copied().unwrap_or(0)
    }
}

/// What the list shows: no class selected means every class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Filter {
    pub classes: BTreeSet<Class>,
    pub text: String,
}

impl Filter {
    /// A test for many rows, with the filter text lowercased once. `search`
    /// is [`Row::search_text`] of the same row.
    pub(crate) fn matcher(&self) -> impl Fn(&Row, &str) -> bool + '_ {
        let needle = self.text.trim().to_lowercase();
        move |row, search| {
            (self.classes.is_empty() || self.classes.contains(&row.class))
                && (needle.is_empty() || search.contains(&needle))
        }
    }

    #[cfg(test)]
    pub(crate) fn matches(&self, row: &Row, search: &str) -> bool {
        self.matcher()(row, search)
    }
}

// ---------------------------------------------------------------------------
// Recorded paths

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Root {
    /// An upper-case drive letter.
    Drive(char),
    /// `\\host\share`, as recorded.
    Share(String, String),
    /// `/Volumes/<name>` on macOS.
    Volume(String),
    /// Any other absolute POSIX path.
    Unix,
}

/// A recorded absolute path split into its root and names. `.` and `..`
/// are refused, so a candidate built from it never leaves its root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordedPath {
    root: Root,
    parts: Vec<String>,
}

fn drive(s: &str) -> Option<(Root, &str)> {
    let letter = |d: &u8| Root::Drive(d.to_ascii_uppercase() as char);
    match s.as_bytes() {
        [d, b':'] if d.is_ascii_alphabetic() => Some((letter(d), "")),
        [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic() => Some((letter(d), &s[3..])),
        _ => None,
    }
}

fn share(s: &str) -> Option<(Root, &str)> {
    let mut names = s.splitn(3, ['/', '\\']);
    let host = names.next()?;
    let share = names.next()?;
    let rest = names.next().unwrap_or("");
    // `\\.\` and `\\?\` name devices, not shares.
    if host.is_empty()
        || share.is_empty()
        || matches!(host, "." | ".." | "?")
        || matches!(share, "." | "..")
    {
        return None;
    }
    Some((Root::Share(host.to_owned(), share.to_owned()), rest))
}

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// A simple case fold for Windows names: each character maps to its single
/// upper-case character, as NTFS's upcase table does. Characters whose upper
/// case is longer (`ß`) stay as they are, so `ß`, `ẞ` and `SS` stay distinct,
/// and `ς` and `σ` meet in `Σ`. Names are put in NFC first, so canonical
/// equivalents meet as well: the Kelvin sign is `K` there, which NTFS keeps
/// apart. Tables of volumes formatted by older Windows versions can differ
/// in rare letters.
fn fold(s: &str) -> String {
    nfc(s)
        .chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

/// Top folders of macOS and Linux. A recorded `//Users/…` is a POSIX path
/// with a doubled slash, not a share on a host named `Users`.
const POSIX_TOP: [&str; 16] = [
    "Users",
    "Volumes",
    "home",
    "Applications",
    "Library",
    "System",
    "private",
    "tmp",
    "var",
    "opt",
    "mnt",
    "media",
    "srv",
    "usr",
    "run",
    "etc",
];

impl RecordedPath {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw.chars().any(char::is_control) {
            return None;
        }
        let raw = match raw.strip_prefix('/') {
            Some(rest)
                if rest.starts_with('/')
                    && POSIX_TOP.contains(&rest[1..].split('/').next().unwrap_or("")) =>
            {
                rest
            }
            _ => raw,
        };
        let (root, rest) = if let Some(verbatim) = raw
            .strip_prefix(r"\\?\")
            .or_else(|| raw.strip_prefix("//?/"))
        {
            match verbatim.get(..4) {
                Some(unc)
                    if unc.eq_ignore_ascii_case(r"UNC\") || unc.eq_ignore_ascii_case("UNC/") =>
                {
                    share(&verbatim[4..])?
                }
                _ => drive(verbatim)?,
            }
        } else if raw.starts_with(r"\\") || raw.starts_with("//") {
            share(&raw[2..])?
        } else if let Some(found) = drive(raw).or_else(|| raw.strip_prefix('/').and_then(drive)) {
            found
        } else if let Some(rest) = raw.strip_prefix("/Volumes/") {
            let (name, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if name.is_empty() || matches!(name, "." | "..") {
                return None;
            }
            (Root::Volume(name.to_owned()), rest)
        } else {
            (Root::Unix, raw.strip_prefix('/')?)
        };
        let windows = matches!(root, Root::Drive(_) | Root::Share(..));
        let mut parts = Vec::new();
        // A POSIX name may contain a backslash; it separates only on Windows.
        for part in rest.split(|c| c == '/' || (windows && c == '\\')) {
            match part {
                "" => {}
                "." | ".." => return None,
                _ => parts.push(part.to_owned()),
            }
        }
        Some(Self { root, parts })
    }

    fn windows(&self) -> bool {
        matches!(self.root, Root::Drive(_) | Root::Share(..))
    }

    /// The spelling key that groups entries naming one file.
    pub(crate) fn key(&self) -> String {
        let mut out = match &self.root {
            Root::Drive(d) => format!("{d}:"),
            Root::Share(host, share) => format!("//{host}/{share}"),
            Root::Volume(name) => format!("/Volumes/{name}"),
            Root::Unix => String::new(),
        };
        for part in &self.parts {
            out.push('/');
            out.push_str(part);
        }
        if self.windows() {
            fold(&out)
        } else {
            nfc(&out)
        }
    }

    /// The recorded root and, for a user folder, the account folder.
    pub(crate) fn root_label(&self) -> String {
        let account = |users: &[&str]| match self.parts.as_slice() {
            [first, name, _, ..] if users.iter().any(|u| first.eq_ignore_ascii_case(u)) => {
                Some((first.as_str(), name.as_str()))
            }
            _ => None,
        };
        match &self.root {
            Root::Drive(d) => match account(&["Users"]) {
                Some((users, name)) => format!(r"{d}:\{users}\{name}"),
                None => format!("{d}:"),
            },
            Root::Share(host, share) => format!(r"\\{host}\{share}"),
            Root::Volume(name) => format!("/Volumes/{name}"),
            Root::Unix => match self.mount() {
                Some(depth) => format!("/{}", self.parts[..depth].join("/")),
                None => match (account(&["Users", "home"]), self.parts.first()) {
                    (Some((users, name)), _) => format!("/{users}/{name}"),
                    (None, Some(first)) => format!("/{first}"),
                    (None, None) => "/".into(),
                },
            },
        }
    }

    /// How many leading names form a Linux mount point, for `/media/<user>/<disk>`,
    /// `/run/media/<user>/<disk>` and `/mnt/<disk>` with a file below it.
    fn mount(&self) -> Option<usize> {
        let depth = match self.parts.as_slice() {
            [first, ..] if first == "media" => 3,
            [first, second, ..] if first == "run" && second == "media" => 4,
            [first, ..] if first == "mnt" => 2,
            _ => return None,
        };
        (self.parts.len() > depth).then_some(depth)
    }

    /// The file on this computer, when the path belongs to its kind of system.
    fn host_path(&self, host: Host) -> Option<PathBuf> {
        join(&self.root_path(host)?, &self.parts, host)
    }

    /// The recorded root on this computer (`D:\`, `\\NAS\Music\`, `/Volumes/X`, `/`).
    fn root_path(&self, host: Host) -> Option<PathBuf> {
        match (&self.root, host) {
            (Root::Drive(d), Host::Windows) => Some(format!(r"{d}:\").into()),
            (Root::Share(h, s), Host::Windows) => Some(format!(r"\\{h}\{s}\").into()),
            (Root::Volume(v), Host::Unix) => Some(format!("/Volumes/{v}").into()),
            (Root::Unix, Host::Unix) => Some("/".into()),
            _ => None,
        }
    }

    /// Whether the recorded root of this path is here: the drive, volume or
    /// Linux mount point, or for other POSIX paths the folder that names the
    /// group (`/Users/old`, `/srv`).
    fn root_state(&self, host: Host, probe: &dyn Probe) -> RootState {
        let (path, absent) = match (&self.root, host) {
            (Root::Drive(_), Host::Windows) | (Root::Volume(_), Host::Unix) => {
                (self.root_path(host), RootState::NotConnected)
            }
            (Root::Unix, Host::Unix) if self.mount().is_some() => (
                Some(PathBuf::from(self.root_label())),
                RootState::NotConnected,
            ),
            (Root::Unix, Host::Unix) if !self.parts.is_empty() => {
                (Some(PathBuf::from(self.root_label())), RootState::Missing)
            }
            _ => (None, RootState::Unknown),
        };
        match path.and_then(|p| probe.root(&p)) {
            Some(true) => RootState::Available,
            Some(false) => absent,
            None => RootState::Unknown,
        }
    }
}

/// `base` followed by `names`. On Windows each name must be one that Windows
/// opens as a file (no device name, stream or trailing dot), and backslashes
/// are written, so a Windows path reads the same in tests on any host.
fn join(base: &Path, names: &[String], host: Host) -> Option<PathBuf> {
    match host {
        Host::Windows => {
            if !names.iter().all(|name| media::windows_filename(name)) {
                return None;
            }
            let mut path = base.as_os_str().to_owned();
            if !path.to_string_lossy().ends_with(['\\', '/']) {
                path.push(r"\");
            }
            path.push(names.join(r"\"));
            Some(path.into())
        }
        Host::Unix => {
            // The audit can model a different host from the one running it.
            // PathBuf::push would insert the current system's separator.
            let mut path = base.as_os_str().to_owned();
            for name in names {
                if !path.as_encoded_bytes().ends_with(b"/") {
                    path.push("/");
                }
                path.push(name);
            }
            Some(path.into())
        }
    }
}

// ---------------------------------------------------------------------------
// Folders to look under

/// A recorded drive, share, volume or folder, and the folder on this computer
/// that holds the same files. The audit may use a whole drive or share as
/// the recorded root, because it only reads file metadata.
#[derive(Clone, Debug)]
pub(crate) struct Remap {
    pub recorded: String,
    pub local: PathBuf,
    prefix: RecordedPath,
}

impl Remap {
    /// Check that the local folder is a folder on this computer. This reads
    /// file metadata, so it runs on the check's worker, not in the frame.
    pub(crate) fn verify(&self) -> Result<()> {
        ensure!(
            matches!(discovery::plain_entry(&self.local), Ok(Some(m)) if m.is_dir()),
            "{} ({} → {}). {}",
            text::REMAP_UNAVAILABLE,
            self.recorded,
            self.local.display(),
            text::REMAP_LOCAL
        );
        Ok(())
    }

    /// The recorded root only, without touching the file system. The whole
    /// POSIX file system is refused.
    pub(crate) fn parse(recorded: &str, local: PathBuf) -> Result<Self> {
        let recorded = recorded.trim();
        let prefix = RecordedPath::parse(recorded).context(text::REMAP_FORMAT)?;
        ensure!(
            prefix.root != Root::Unix || !prefix.parts.is_empty(),
            text::REMAP_FORMAT
        );
        Ok(Self {
            recorded: recorded.to_owned(),
            local,
            prefix,
        })
    }

    /// The names below this root, when `path` lies under it.
    fn below<'a>(&self, path: &'a RecordedPath) -> Option<&'a [String]> {
        let prefix = &self.prefix;
        let same_root = match (&prefix.root, &path.root) {
            (Root::Drive(a), Root::Drive(b)) => a == b,
            (Root::Share(h, s), Root::Share(host, share)) => {
                fold(h) == fold(host) && fold(s) == fold(share)
            }
            (Root::Volume(a), Root::Volume(b)) => nfc(a) == nfc(b),
            (Root::Unix, Root::Unix) => true,
            _ => false,
        };
        if !same_root || path.parts.len() <= prefix.parts.len() {
            return None;
        }
        let windows = prefix.windows();
        prefix
            .parts
            .iter()
            .zip(&path.parts)
            .all(|(a, b)| {
                if windows {
                    fold(a) == fold(b)
                } else {
                    nfc(a) == nfc(b)
                }
            })
            .then(|| &path.parts[prefix.parts.len()..])
    }
}

// ---------------------------------------------------------------------------
// File system

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    Windows,
    Unix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// A file. `len` is unknown for a placeholder inside an online-only folder.
    File {
        len: Option<u64>,
        online_only: bool,
    },
    Absent,
    /// This computer cannot check the path without risk (network, linked or
    /// online-only folder) or the path is not one of its own.
    Unchecked,
}

/// File metadata on this computer. Tests answer with a fixed table, so every
/// class and the Windows spellings are checked on every platform.
pub(crate) trait Probe {
    fn host(&self) -> Host;
    fn file(&self, path: &Path) -> Lookup;
    /// Whether a recorded root (`D:\`, `/Volumes/Disk`) exists here. `None`
    /// when it cannot be checked.
    fn root(&self, path: &Path) -> Option<bool>;
    /// Local drive letters (Windows) or mounted local volumes (macOS, Linux).
    fn volumes(&self) -> &[PathBuf];
    /// This computer's Dropbox and Google Drive folders.
    fn cloud_roots(&self) -> &[PathBuf];
    /// The import's music-folder mapping, with its own rules.
    fn mapped(&self, path: &str, original: &str, size: u64) -> Option<PathBuf>;
}

/// What a path that the file-system checks refused means. On a drive letter
/// that nothing uses, or an empty card-reader slot, the file is absent: that
/// is how a disk that was `D:` and is gone looks. Anything else refused (a
/// network drive or share, a linked or online-only folder) is not checked.
/// Shared by the real probe and the tests' table, so both answer alike.
pub(crate) fn after_refusal(drive: Option<DriveState>, placeholder: Option<u64>) -> Lookup {
    if let Some(len) = placeholder {
        return Lookup::File {
            len: Some(len),
            online_only: true,
        };
    }
    match drive {
        Some(DriveState::Unused | DriveState::NoMedia) => Lookup::Absent,
        _ => Lookup::Unchecked,
    }
}

/// Whether a Windows drive root is here: an empty card-reader slot is not.
pub(crate) fn drive_root(drive: Option<DriveState>) -> Option<bool> {
    match drive? {
        DriveState::Local => Some(true),
        DriveState::Unused | DriveState::NoMedia => Some(false),
        DriveState::Other => None,
    }
}

/// A folder's verdict, cached so that each folder is checked once.
#[derive(Clone, Copy)]
enum Folder {
    /// A plain local folder: every folder above it passed the importer's checks.
    Plain,
    Absent,
    /// Refused, with what that means for the files in it.
    Refused(Lookup),
}

/// The real file system. Metadata only, checked parent-first as the importer
/// does, so an online-only folder is never listed or downloaded. Each folder
/// is checked once and its verdict reused for the files in it.
pub(crate) struct HostProbe {
    mapping: Option<media::MediaMapping>,
    volumes: Vec<PathBuf>,
    cloud_roots: Vec<PathBuf>,
    folders: RefCell<HashMap<PathBuf, Folder>>,
}

impl HostProbe {
    pub(crate) fn new(mapping: Option<media::MediaMapping>) -> Self {
        Self {
            mapping,
            volumes: discovery::cloud::local_volumes(),
            cloud_roots: discovery::cloud::roots()
                .into_iter()
                .map(|(path, _)| path)
                .collect(),
            folders: RefCell::new(HashMap::new()),
        }
    }

    fn folder(&self, path: &Path) -> Folder {
        if let Some(&verdict) = self.folders.borrow().get(path) {
            return verdict;
        }
        let verdict = match discovery::plain_entry(path) {
            Ok(Some(meta)) if meta.is_dir() => Folder::Plain,
            Ok(_) => Folder::Absent,
            // A file below a refused folder can be no placeholder of its own
            // in a resident folder, so only the drive decides.
            Err(_) => Folder::Refused(after_refusal(discovery::cloud::drive_state(path), None)),
        };
        self.folders.borrow_mut().insert(path.to_owned(), verdict);
        verdict
    }
}

/// The logical size of a file that is itself an online-only placeholder.
fn placeholder_len(meta: &std::fs::Metadata) -> Option<u64> {
    (discovery::cloud::is_online_only_metadata(meta) && meta.is_file()).then_some(meta.len())
}

fn same_root(a: &Path, b: &Path) -> bool {
    let trim = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_owned();
    if cfg!(windows) {
        trim(a).eq_ignore_ascii_case(&trim(b))
    } else {
        trim(a) == trim(b)
    }
}

/// Whether a mount-point folder (`/Volumes/X`, `/media/user/X`, `/mnt/X`)
/// has a file system mounted on it: an unmounted mount point can remain as
/// an empty folder. Network mounts are not checked.
#[cfg(unix)]
fn mounted(path: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    if !discovery::cloud::local_drive(path) {
        return None;
    }
    let parent = path.parent()?;
    match (
        std::fs::symlink_metadata(path),
        std::fs::symlink_metadata(parent),
    ) {
        (Ok(meta), Ok(above)) => Some(meta.is_dir() && meta.dev() != above.dev()),
        (Err(error), _) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

#[cfg(unix)]
fn mount_point(path: &Path) -> bool {
    let names: Vec<_> = path.iter().filter_map(|n| n.to_str()).collect();
    matches!(
        names.as_slice(),
        ["/", "Volumes", _] | ["/", "media", _, _] | ["/", "run", "media", _, _] | ["/", "mnt", _]
    )
}

impl Probe for HostProbe {
    fn host(&self) -> Host {
        if cfg!(windows) {
            Host::Windows
        } else {
            Host::Unix
        }
    }

    fn file(&self, path: &Path) -> Lookup {
        let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return Lookup::Unchecked;
        };
        if !path.is_absolute() || path.file_name().is_none() {
            return Lookup::Unchecked;
        }
        match self.folder(parent) {
            Folder::Absent => return Lookup::Absent,
            Folder::Refused(lookup) => return lookup,
            Folder::Plain => {}
        }
        // The folder passed; check the file itself as `plain_entry` would.
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Lookup::Absent,
            Err(_) => Lookup::Unchecked,
            Ok(meta) => {
                if let Some(len) = placeholder_len(&meta) {
                    Lookup::File {
                        len: Some(len),
                        online_only: true,
                    }
                } else if discovery::cloud::redirected(path, &meta) {
                    Lookup::Unchecked
                } else if meta.is_file() {
                    Lookup::File {
                        len: Some(meta.len()),
                        online_only: false,
                    }
                } else {
                    Lookup::Absent
                }
            }
        }
    }

    fn root(&self, path: &Path) -> Option<bool> {
        if !path.is_absolute() {
            return None;
        }
        if self.volumes.iter().any(|v| same_root(v, path)) {
            return Some(true);
        }
        if let Some(drive) = discovery::cloud::drive_state(path) {
            let available = drive_root(Some(drive));
            if available != Some(true) || path.parent().is_none() {
                return available;
            }
            // A local drive can be mounted even when a folder on it is
            // missing. Use the same link and cloud checks as the file probe.
            return match self.folder(path) {
                Folder::Plain => Some(true),
                Folder::Absent => Some(false),
                Folder::Refused(_) => None,
            };
        }
        #[cfg(unix)]
        {
            if mount_point(path) {
                return mounted(path);
            }
            match discovery::plain_entry(path) {
                Ok(Some(meta)) => Some(meta.is_dir()),
                Ok(None) => Some(false),
                Err(_) => None,
            }
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn volumes(&self) -> &[PathBuf] {
        &self.volumes
    }

    fn cloud_roots(&self) -> &[PathBuf] {
        &self.cloud_roots
    }

    fn mapped(&self, path: &str, original: &str, size: u64) -> Option<PathBuf> {
        let original = (!original.is_empty()).then_some(original);
        self.mapping.as_ref()?.candidate(path, original, size)
    }
}

// ---------------------------------------------------------------------------
// Reading the snapshot

fn value_text(value: Value) -> String {
    super::super::text(value)
}

/// Active entries with the columns the audit uses. Missing optional columns
/// in an older schema read as empty. Only fixed names go into the query.
pub(crate) fn read_entries(c: &Connection) -> Result<Vec<Entry>> {
    let schema = c.prepare("SELECT * FROM djmdContent LIMIT 0")?;
    let column = |name: &str| {
        if schema.column_index(name).is_ok() {
            format!("c.{name}")
        } else {
            "NULL".into()
        }
    };
    let optional = [
        "OrgFolderPath",
        "FileSize",
        "ServiceID",
        "CloudID",
        "DeviceID",
        "MasterDBID",
        "FileType",
        "Title",
        "created_at",
    ]
    .map(column);
    let artist = if schema.column_index("ArtistID").is_ok()
        && c.prepare("SELECT ID, Name FROM djmdArtist LIMIT 0").is_ok()
    {
        "(SELECT a.Name FROM djmdArtist a WHERE a.ID = c.ArtistID LIMIT 1)"
    } else {
        "NULL"
    };
    drop(schema);
    // Match the importer's treatment of an unset deletion flag.
    let sql = format!(
        "SELECT c.ID, c.FolderPath, {}, {artist} FROM djmdContent c
         WHERE c.rb_local_deleted = 0 OR c.rb_local_deleted IS NULL",
        optional.join(", ")
    );
    let mut st = c.prepare(&sql)?;
    let rows = st.query_map([], |r| {
        let text = |i: usize| r.get::<_, Value>(i).map(value_text);
        Ok(Entry {
            id: text(0)?,
            path: text(1)?,
            original: text(2)?,
            size: text(3)?.trim().parse().unwrap_or(0),
            service: text(4)?,
            cloud_id: text(5)?,
            device: text(6)?,
            database: text(7)?,
            file_type: text(8)?,
            title: text(9)?,
            created: text(10)?,
            artist: text(11)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// `djmdSongSampler` slot references.
pub(crate) fn read_sampler_slots(c: &Connection) -> HashSet<String> {
    let read = |sql: &str| -> rusqlite::Result<HashSet<String>> {
        let mut st = c.prepare(sql)?;
        let rows = st.query_map([], |r| r.get::<_, Value>(0).map(value_text))?;
        rows.collect()
    };
    read("SELECT ContentID FROM djmdSongSampler WHERE rb_local_deleted = 0 OR rb_local_deleted IS NULL")
        .or_else(|_| read("SELECT ContentID FROM djmdSongSampler"))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Classification

/// This library's identity and the user's folders to look under.
pub(crate) struct Context<'a> {
    pub dbid: Option<&'a str>,
    pub device: Option<&'a str>,
    pub sampler_slots: &'a HashSet<String>,
    pub remaps: &'a [Remap],
}

fn cloud_form(e: &Entry) -> Option<CloudForm> {
    let set = |v: &str| !matches!(v.trim(), "" | "0");
    if e.path.starts_with("/contents_") {
        return Some(CloudForm::Uploaded);
    }
    if !e.original.is_empty() && media::corroborates(&e.path, &e.original) {
        return Some(CloudForm::ProviderRelative);
    }
    if !set(&e.service) && !set(&e.cloud_id) {
        return None;
    }
    // A Dropbox entry whose path has no drive is relative to the Dropbox root.
    let posix = RecordedPath::parse(&e.path).is_some_and(|p| !p.windows());
    Some(if e.service.trim() == "2" && posix {
        CloudForm::ProviderRelative
    } else {
        CloudForm::Service
    })
}

/// How a candidate must match: at the recorded or canonical place any file
/// counts; elsewhere the recorded size must match where rekordbox has one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Exact,
    Sized,
}

struct Found {
    path: PathBuf,
    online_only: bool,
    size_unchecked: bool,
}

/// A folder mapping and a mounted volume can point at the same path.
/// Retain one candidate at most and stop on a second distinct path. Never
/// collapse different names by the looser case and Unicode grouping rules.
enum Matches {
    None,
    One(Found),
    Ambiguous,
}

impl Matches {
    fn add(&mut self, candidate: Found) {
        match self {
            Self::None => *self = Self::One(candidate),
            Self::One(first) if first.path == candidate.path => {
                first.online_only |= candidate.online_only;
                first.size_unchecked |= candidate.size_unchecked;
            }
            Self::One(_) | Self::Ambiguous => *self = Self::Ambiguous,
        }
    }
}

fn accept(probe: &dyn Probe, path: PathBuf, size: u64, check: Check) -> Option<Found> {
    let Lookup::File { len, online_only } = probe.file(&path) else {
        return None;
    };
    let size_unchecked = match (check, size, len) {
        (Check::Exact, ..) => false,
        (Check::Sized, 0, _) | (Check::Sized, _, None) => true,
        (Check::Sized, expected, Some(len)) if expected == len => false,
        _ => return None,
    };
    Some(Found {
        path,
        online_only,
        size_unchecked,
    })
}

struct Locator<'a> {
    cx: &'a Context<'a>,
    probe: &'a dyn Probe,
    host: Host,
}

impl Locator<'_> {
    /// The same names under the user's folders, then under other drives or
    /// volumes when the path was recorded on a drive or volume.
    fn elsewhere(&self, e: &Entry, recorded: Option<&RecordedPath>, mut found: Matches) -> Matches {
        if let Some(mapped) = self.mapped(e) {
            found.add(mapped);
            if matches!(found, Matches::Ambiguous) {
                return found;
            }
        }
        let Some(recorded) = recorded else {
            return found;
        };
        let size = e.size;
        for remap in self.cx.remaps {
            let Some(names) = remap.below(recorded) else {
                continue;
            };
            if let Some(candidate) = join(&remap.local, names, self.host)
                .and_then(|path| accept(self.probe, path, size, Check::Sized))
            {
                found.add(candidate);
                if matches!(found, Matches::Ambiguous) {
                    return found;
                }
            }
        }
        if !matches!(recorded.root, Root::Drive(_) | Root::Volume(_)) {
            return found;
        }
        let exact = recorded.host_path(self.host);
        for volume in self.probe.volumes() {
            let Some(path) = join(volume, &recorded.parts, self.host) else {
                continue;
            };
            if exact.as_ref() == Some(&path) {
                continue;
            }
            if let Some(candidate) = accept(self.probe, path, size, Check::Sized) {
                found.add(candidate);
                if matches!(found, Matches::Ambiguous) {
                    return found;
                }
            }
        }
        found
    }

    fn mapped(&self, e: &Entry) -> Option<Found> {
        let path = self.probe.mapped(&e.path, &e.original, e.size)?;
        Some(Found {
            path,
            online_only: false,
            size_unchecked: e.size == 0,
        })
    }

    fn other_owner(&self, e: &Entry) -> bool {
        let differs =
            |row: &str, mine: Option<&str>| !row.is_empty() && mine.is_some_and(|m| m != row);
        differs(&e.device, self.cx.device) || differs(&e.database, self.cx.dbid)
    }

    /// A local entry: present, relocatable, another computer's, missing or unverified.
    fn local(&self, e: &Entry, recorded: Option<&RecordedPath>) -> (Class, Matches) {
        let exact = recorded
            .and_then(|r| r.host_path(self.host))
            .map(|path| (self.probe.file(&path), path));
        if let Some((Lookup::File { online_only, .. }, path)) = &exact {
            let found = Found {
                path: path.clone(),
                online_only: *online_only,
                size_unchecked: false,
            };
            return (Class::Present, Matches::One(found));
        }
        let moved = self.elsewhere(e, recorded, Matches::None);
        // Missing or moved is decided on the computer that owns the entry. A
        // copy found here is only shown with it.
        if self.other_owner(e) {
            return (Class::OtherComputer, moved);
        }
        let class = match moved {
            Matches::One(_) => Class::Relocatable,
            Matches::None if matches!(exact, Some((Lookup::Absent, _))) => Class::Missing,
            _ => Class::Unverified,
        };
        (class, moved)
    }

    /// A cloud entry's local copy: its original file, the same path in this
    /// computer's Dropbox folder, the import mapping, then other folders.
    fn cloud_copy(
        &self,
        e: &Entry,
        form: CloudForm,
        recorded: Option<&RecordedPath>,
        original: Option<&RecordedPath>,
    ) -> Matches {
        if let Some(found) = original
            .and_then(|o| o.host_path(self.host))
            .and_then(|path| accept(self.probe, path, e.size, Check::Exact))
        {
            return Matches::One(found);
        }
        let mut copies = Matches::None;
        if form == CloudForm::ProviderRelative {
            if let Some(recorded) = recorded.filter(|r| !r.windows()) {
                for root in self.probe.cloud_roots() {
                    if let Some(found) = join(root, &recorded.parts, self.host)
                        .and_then(|path| accept(self.probe, path, e.size, Check::Exact))
                    {
                        copies.add(found);
                        if matches!(copies, Matches::Ambiguous) {
                            return copies;
                        }
                    }
                }
            }
        }
        self.elsewhere(e, original, copies)
    }
}

/// Where a running check is, and its cancel request. Shared with the panel.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    stage: AtomicU8,
    done: AtomicUsize,
    total: AtomicUsize,
    cancel: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Copying,
    Checking,
    Locating,
}

impl Progress {
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(crate) fn set_stage(&self, stage: Stage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    /// The stage, and entries done of the total while locating files.
    pub(crate) fn get(&self) -> (Stage, usize, usize) {
        let stage = match self.stage.load(Ordering::Relaxed) {
            0 => Stage::Copying,
            1 => Stage::Checking,
            _ => Stage::Locating,
        };
        (
            stage,
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

/// Recompute the local evidence for a separate, explicit write-back review.
/// A suggestion alone is insufficient. Require an absent source, an exact
/// size, and a unique destination produced by a user-entered folder rule.
/// Automatic drive discovery or import mappings can veto, never grant, a move.
pub(in crate::rbimport) fn explicit_destination(
    e: &Entry,
    cx: &Context,
    probe: &dyn Probe,
) -> Option<PathBuf> {
    if e.size == 0
        || e.service != "0"
        || cloud_form(e).is_some()
        || e.path.starts_with("/Contents/")
        || e.file_type.trim() == "64"
        || cx.sampler_slots.contains(&e.id)
        || cx.dbid != Some(e.database.as_str())
        || cx.device != Some(e.device.as_str())
    {
        return None;
    }
    let host = probe.host();
    let source = RecordedPath::parse(&e.path)?;
    let old = source.host_path(host)?;
    if probe.file(&old) != Lookup::Absent {
        return None;
    }
    let locator = Locator { cx, probe, host };
    let (Class::Relocatable, Matches::One(found)) = locator.local(e, Some(&source)) else {
        return None;
    };
    if found.online_only || found.size_unchecked {
        return None;
    }
    cx.remaps
        .iter()
        .filter_map(|r| join(&r.local, r.below(&source)?, host))
        .find(|path| *path == found.path)
}

/// Entries between two looks at the cancel request.
const CANCEL_EVERY: usize = 256;

#[cfg(test)]
pub(crate) fn classify(entries: Vec<Entry>, cx: &Context, probe: &dyn Probe) -> Audit {
    classify_with(entries, cx, probe, &Progress::default()).unwrap_or_default()
}

// Prefer a known instant when choosing a representative twin, then a
// calendar date, then the original row order. Only compare ages at the
// same precision. An unzoned clock time cannot establish an instant.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Created {
    Instant(chrono::DateTime<chrono::FixedOffset>),
    Day(chrono::NaiveDate),
    Unknown,
}

fn created_time(stamp: &str) -> Created {
    let stamp = stamp.trim();
    if stamp.len() == 10 && stamp.as_bytes()[4] == b'-' && stamp.as_bytes()[7] == b'-' {
        return chrono::NaiveDate::parse_from_str(stamp, "%Y-%m-%d")
            .map_or(Created::Unknown, Created::Day);
    }
    chrono::DateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.f %:z")
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(stamp))
        .map_or(Created::Unknown, Created::Instant)
}

/// Classify every entry, reporting progress and returning `None` once cancelled.
pub(crate) fn classify_with(
    entries: Vec<Entry>,
    cx: &Context,
    probe: &dyn Probe,
    progress: &Progress,
) -> Option<Audit> {
    progress.set_stage(Stage::Locating);
    progress.total.store(entries.len(), Ordering::Relaxed);
    progress.done.store(0, Ordering::Relaxed);
    let host = probe.host();
    let locator = Locator { cx, probe, host };
    let recorded: Vec<Option<RecordedPath>> = entries
        .iter()
        .map(|e| RecordedPath::parse(&e.path))
        .collect();
    let originals: Vec<Option<RecordedPath>> = entries
        .iter()
        .map(|e| RecordedPath::parse(&e.original))
        .collect();
    let forms: Vec<Option<CloudForm>> = entries.iter().map(cloud_form).collect();
    let bundled: Vec<bool> = entries
        .iter()
        .zip(&forms)
        .map(|(e, form)| form.is_none() && e.path.starts_with("/Contents/"))
        .collect();
    let local = |i: usize| forms[i].is_none() && !bundled[i];

    // Local entries by path, oldest first (an unknown creation time last).
    let mut locals: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, path) in recorded.iter().enumerate() {
        if let Some(path) = path.as_ref().filter(|_| local(i)) {
            locals.entry(path.key()).or_default().push(i);
        }
    }
    let oldest_first = |i: usize| (created_time(&entries[i].created), i);
    for list in locals.values_mut().filter(|list| list.len() > 1) {
        list.sort_by_cached_key(|&i| oldest_first(i));
    }

    // Paths an XML import or removal by path could reach: a local entry's
    // FolderPath and any entry's OrgFolderPath.
    let mut answering: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..entries.len() {
        let mut keys = BTreeSet::new();
        if let Some(path) = recorded[i].as_ref().filter(|_| local(i)) {
            keys.insert(path.key());
        }
        if let Some(original) = &originals[i] {
            keys.insert(original.key());
        }
        for key in keys {
            answering.entry(key).or_default().push(i);
        }
    }
    let is_sampler = |e: &Entry| cx.sampler_slots.contains(&e.id) || e.file_type.trim() == "64";
    let sampler_files: HashSet<_> = entries
        .iter()
        .filter(|e| is_sampler(e))
        .filter_map(sampler_file)
        .collect();
    let mut sampler_paths = vec![false; entries.len()];
    let mut shared = vec![false; entries.len()];
    let mut shared_paths = 0;
    for list in answering.values().filter(|list| list.len() > 1) {
        shared_paths += 1;
        let has_sampler = list.iter().any(|&i| is_sampler(&entries[i]));
        for &i in list {
            sampler_paths[i] |= has_sampler;
            shared[i] = true;
        }
    }

    let mut twin: Vec<Option<usize>> = vec![None; entries.len()];
    let mut twins = TwinStats::default();
    for i in (0..entries.len()).filter(|&i| forms[i].is_some()) {
        let Some(partner) = originals[i]
            .as_ref()
            .and_then(|o| locals.get(&o.key()))
            .and_then(|list| list.first().copied())
        else {
            continue;
        };
        twin[i] = Some(partner);
        if twin[partner].is_none_or(|previous| oldest_first(i) < oldest_first(previous)) {
            twin[partner] = Some(i);
        }
        twins.pairs += 1;
        let order = match (
            created_time(&entries[i].created),
            created_time(&entries[partner].created),
        ) {
            (Created::Instant(a), Created::Instant(b)) => a.cmp(&b),
            (Created::Day(a), Created::Day(b)) => a.cmp(&b),
            _ => continue,
        };
        match order {
            std::cmp::Ordering::Less => twins.cloud_older += 1,
            std::cmp::Ordering::Greater => twins.local_older += 1,
            std::cmp::Ordering::Equal => {}
        }
    }

    let mut rows = Vec::with_capacity(entries.len());
    let mut unresolved: BTreeMap<String, (usize, RootState)> = BTreeMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if i % CANCEL_EVERY == 0 {
            if progress.cancelled() {
                return None;
            }
            progress.done.store(i, Ordering::Relaxed);
        }
        let path = recorded[i].as_ref();
        let (class, found) = if let Some(form) = forms[i] {
            if twin[i].is_some() {
                (Class::CloudTwin, Matches::None)
            } else {
                match locator.cloud_copy(entry, form, path, originals[i].as_ref()) {
                    Matches::None => (Class::CloudOnly, Matches::None),
                    copies => (Class::CloudLocalCopy, copies),
                }
            }
        } else if bundled[i] {
            (Class::Bundled, Matches::None)
        } else {
            locator.local(entry, path)
        };
        let (found, ambiguous) = match found {
            Matches::None => (None, false),
            Matches::One(path) => (Some(path), false),
            Matches::Ambiguous => (None, true),
        };
        let root = path.map_or_else(|| text::ROOT_UNPARSED.to_owned(), RecordedPath::root_label);
        if matches!(
            class,
            Class::Missing | Class::OtherComputer | Class::Unverified
        ) {
            // Each root is looked at once, however many entries it holds.
            unresolved
                .entry(root.clone())
                .or_insert_with(|| {
                    let state = path.map_or(RootState::Unknown, |p| p.root_state(host, probe));
                    (0, state)
                })
                .0 += 1;
        }
        // A file found elsewhere may already be another entry's file.
        let found_entry = found
            .as_ref()
            .filter(|_| class != Class::Present)
            .and_then(|f| RecordedPath::parse(&f.path.to_string_lossy()))
            .and_then(|p| locals.get(&p.key()))
            .and_then(|list| list.iter().find(|&&j| j != i))
            .map(|&j| entries[j].id.clone());
        let (online_only, size_unchecked) = found
            .as_ref()
            .map_or((false, false), |f| (f.online_only, f.size_unchecked));
        rows.push(Row {
            class,
            cloud: forms[i],
            // Present entries are found where they are recorded.
            found: found
                .filter(|_| class != Class::Present)
                .map(|f| f.path.display().to_string()),
            found_entry,
            ambiguous,
            twin: twin[i].map(|t| entries[t].id.clone()),
            shared_path: shared[i],
            sampler_slot: cx.sampler_slots.contains(&entry.id),
            sampler_capture: entry.file_type.trim() == "64",
            sampler_match: if is_sampler(entry) {
                None
            } else if sampler_paths[i] {
                Some(SamplerMatch::SharedPath)
            } else if forms[i].is_some()
                && !sampler_files.is_empty()
                && sampler_file(entry).is_some_and(|key| sampler_files.contains(&key))
            {
                Some(SamplerMatch::NameAndSize)
            } else {
                None
            },
            online_only,
            size_unchecked,
            root,
            entry: entry.clone(),
        });
    }
    drop(entries);
    rows.sort_by(|a, b| (a.class, &a.root, &a.entry.path).cmp(&(b.class, &b.root, &b.entry.path)));
    let mut counts = BTreeMap::new();
    for row in &rows {
        *counts.entry(row.class).or_insert(0) += 1;
    }
    let mut unresolved_roots: Vec<_> = unresolved
        .into_iter()
        .map(|(root, (entries, state))| UnresolvedRoot {
            root,
            entries,
            state,
        })
        .collect();
    unresolved_roots.sort_by(|a, b| b.entries.cmp(&a.entries).then_with(|| a.root.cmp(&b.root)));
    progress.done.store(rows.len(), Ordering::Relaxed);
    Some(Audit {
        counts,
        twins,
        shared_paths,
        unresolved_roots,
        rows,
    })
}

// ---------------------------------------------------------------------------
// Export

const CSV_HEADER: [&str; 20] = [
    "ID",
    "Class",
    "Title",
    "Artist",
    "Path",
    "Original path",
    "Found at",
    "Found file's entry",
    "Cloud form",
    "Twin entry",
    "Shared path",
    "Sampler slot",
    "Sampler capture",
    "Online-only",
    "Recorded size",
    "Device",
    "Database",
    "Root",
    "Multiple matching paths",
    "Sampler match",
];

fn csv_field(s: &str) -> Cow<'_, str> {
    if s.contains([',', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", s.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(s)
    }
}

/// UTF-8 CSV (RFC 4180) with a byte-order mark, as spreadsheet applications
/// expect. Values are written as stored.
pub(crate) fn to_csv<'a>(rows: impl IntoIterator<Item = &'a Row>) -> String {
    let yes = |b: bool| if b { "yes" } else { "no" };
    let mut out = String::from("\u{feff}");
    out.push_str(&CSV_HEADER.join(","));
    out.push_str("\r\n");
    for row in rows {
        let e = &row.entry;
        let size = if e.size > 0 {
            e.size.to_string()
        } else {
            String::new()
        };
        let fields: [&str; 20] = [
            e.id.as_str(),
            row.class.key(),
            &e.title,
            &e.artist,
            &e.path,
            &e.original,
            row.found.as_deref().unwrap_or(""),
            row.found_entry.as_deref().unwrap_or(""),
            row.cloud.map_or("", CloudForm::key),
            row.twin.as_deref().unwrap_or(""),
            yes(row.shared_path),
            yes(row.sampler_slot),
            yes(row.sampler_capture),
            yes(row.online_only),
            &size,
            &e.device,
            &e.database,
            &row.root,
            yes(row.ambiguous),
            row.sampler_match.map_or("", SamplerMatch::key),
        ];
        for (i, field) in fields.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&csv_field(field));
        }
        out.push_str("\r\n");
    }
    out
}

#[derive(Serialize)]
struct JsonReport<'a> {
    report: &'static str,
    schema: u32,
    created: String,
    /// Entries in this file. Counts describe the whole audit.
    entries: usize,
    counts: BTreeMap<&'static str, usize>,
    twins: TwinStats,
    shared_paths: usize,
    unresolved_roots: &'a [UnresolvedRoot],
    rows: Vec<&'a Row>,
}

/// The audit with the given rows, as JSON.
pub(crate) fn to_json<'a>(
    audit: &'a Audit,
    rows: impl IntoIterator<Item = &'a Row>,
) -> Result<String> {
    let rows: Vec<&Row> = rows.into_iter().collect();
    let report = JsonReport {
        report: "Recordbox location audit",
        schema: 1,
        created: chrono::Utc::now().to_rfc3339(),
        entries: rows.len(),
        counts: Class::ALL
            .iter()
            .map(|&c| (c.key(), audit.count(c)))
            .collect(),
        twins: audit.twins,
        shared_paths: audit.shared_paths,
        unresolved_roots: &audit.unresolved_roots,
        rows,
    };
    Ok(serde_json::to_string_pretty(&report)?)
}

fn database_name(name: &std::ffi::OsStr) -> bool {
    let lower = name.to_string_lossy().to_lowercase();
    lower.ends_with(".db")
        || ["-wal", "-shm", "-journal"]
            .iter()
            .any(|s| lower.ends_with(s))
}

/// Write a report the user chose. Refuse the library's own folders and
/// database names, so a mistyped name can never replace `master.db` or a
/// sidecar. An existing target is judged by its resolved path too, so a link
/// or a Windows short name (`MASTER~1.DB-`) cannot reach one. The file
/// appears only when it is complete.
pub(crate) fn write_report(path: &Path, bytes: &[u8], protected: &[&Path]) -> Result<()> {
    let name = path.file_name().context(text::REPORT_NAME)?;
    ensure!(!database_name(name), text::REPORT_DATABASE);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context(text::REPORT_FOLDER)?
        .canonicalize()
        .context(text::REPORT_FOLDER)?;
    let protected: Vec<PathBuf> = protected
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    let inside = |p: &Path| protected.iter().any(|dir| p.starts_with(dir));
    ensure!(!inside(&parent), text::REPORT_LIBRARY);
    if let Ok(real) = parent.join(name).canonicalize() {
        ensure!(
            !inside(&real) && !real.file_name().is_some_and(database_name),
            text::REPORT_TARGET
        );
    }
    let mut file = tempfile::NamedTempFile::new_in(&parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(parent.join(name))?;
    Ok(())
}

#[cfg(test)]
mod tests;
