//! An explicit, inbound-only translation between one recorded folder and this computer.
use super::discovery::{cloud, plain_entry};
use anyhow::{ensure, Context, Result};
use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct MediaMapping {
    recorded: String,
    windows: bool,
    local: PathBuf,
}

pub(crate) struct ResolvedMedia {
    pub path: PathBuf,
    pub remapped: bool,
}

// Treat the recorded prefix according to its source OS, even on another host.
// Never reinterpret an embedded backslash in a POSIX filename as a separator.
fn source_path(input: &str) -> Option<(Cow<'_, str>, bool)> {
    let windows =
        matches!(input.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic());
    let normalized = if windows && input.contains('\\') {
        Cow::Owned(input.replace('\\', "/"))
    } else {
        Cow::Borrowed(input)
    };
    let rest = if windows {
        &normalized[3..]
    } else {
        normalized.strip_prefix('/')?
    };
    if !rest.split('/').all(|part| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && !part.contains([':', '\\'])
            && !part.chars().any(char::is_control)
    }) {
        return None;
    }
    Some((normalized, windows))
}

/// A user-selected source may name a folder below a UNC share. Treat this
/// as recorded text only. Never probe it or infer it from a cloud path.
fn mapping_source(input: &str) -> Option<(Cow<'_, str>, bool)> {
    if !input.starts_with(r"\\") && !input.starts_with("//") {
        return source_path(input);
    }
    let unc = input.replace('\\', "/");
    let mut parts = unc[2..].split('/').peekable();
    let host = parts.next()?;
    let share = parts.next()?;
    if !crate::importer::uri_file_host(host)
        || !windows_filename(host)
        || share.is_empty()
        || !windows_filename(share)
        || parts.peek().is_none()
        || !parts.all(|part| !part.is_empty() && windows_filename(part))
    {
        return None;
    }
    Some((Cow::Owned(unc), true))
}

impl MediaMapping {
    pub(crate) fn new(recorded_prefix: &str, local_root: PathBuf) -> Result<Self> {
        let prefix = recorded_prefix.trim_end_matches(['/', '\\']);
        let (recorded, windows) = mapping_source(prefix)
            .context(r"Enter a recorded folder such as C:\Users\Old\Dropbox, \\NAS\Share\Music or /Music. Choose a folder below the drive or share root.")?;
        ensure!(
            plain_entry(&local_root)?.is_some_and(|m| m.is_dir()),
            "Choose a locally available music folder"
        );
        Ok(Self {
            recorded: recorded.into_owned(),
            windows,
            local: local_root,
        })
    }

    pub(super) fn candidate(
        &self,
        recorded: &str,
        original: Option<&str>,
        expected_bytes: u64,
    ) -> Option<PathBuf> {
        self.translate(recorded, expected_bytes).or_else(|| {
            let previous = original.filter(|p| corroborates(recorded, p))?;
            self.translate(previous, expected_bytes)
        })
    }

    fn translate(&self, raw: &str, expected_bytes: u64) -> Option<PathBuf> {
        let (candidate, windows) = mapping_source(raw)?;
        if windows != self.windows {
            return None;
        }
        // Consume whole components. A byte offset from a folded prefix could
        // split a name or leave part of it in the local relative path.
        let unc = self.recorded.starts_with("//");
        let mut suffix = candidate.split('/').peekable();
        for (index, expected) in self.recorded.split('/').enumerate() {
            let actual = suffix.next()?;
            // A NAS may distinguish folder case below //host/share.
            let ascii_alias = windows && (!unc || index <= 3);
            if actual != expected && !(ascii_alias && actual.eq_ignore_ascii_case(expected)) {
                return None;
            }
        }
        suffix.peek()?;
        let mut path = self.local.clone();
        for part in suffix {
            // Windows also treats reserved DOS basenames as devices when nested
            // under an explicitly chosen folder. Never probe those names.
            if (windows || cfg!(windows)) && !windows_filename(part) {
                return None;
            }
            path.push(part);
        }
        let meta = plain_entry(&path).ok()??;
        (meta.is_file() && (expected_bytes == 0 || meta.len() == expected_bytes)).then_some(path)
    }
}

/// A name Windows opens as a file: no device name, stream or trailing dot.
pub(super) fn windows_filename(s: &str) -> bool {
    if s.ends_with(['.', ' '])
        || s.contains([':', '<', '>', '"', '|', '?', '*'])
        || s.chars().any(char::is_control)
    {
        return false;
    }
    let stem = s
        .split('.')
        .next()
        .unwrap_or(s)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// A cloud-relative FolderPath may still have its complete Dropbox / Drive path
/// in OrgFolderPath. Follow that field only when the *entire* current tail matches.
pub(super) fn corroborates(current: &str, previous: &str) -> bool {
    let Some((tail, false)) = source_path(current) else {
        return false;
    };
    if tail[1..].split('/').count() < 2 {
        return false;
    }
    let Some((older, windows)) = source_path(previous) else {
        return false;
    };
    let Some(cut) = older.len().checked_sub(tail.len()) else {
        return false;
    };
    let (Some(prefix), Some(suffix)) = (older.get(..cut), older.get(cut..)) else {
        return false;
    };
    (if windows {
        suffix.eq_ignore_ascii_case(&tail)
    } else {
        suffix == tail
    }) && prefix.split('/').any(|p| {
        let p = p.to_ascii_lowercase();
        p.contains("dropbox")
            || p.starts_with("googledrive")
            || matches!(p.as_str(), "google drive" | "my drive" | "shared drives")
    })
}

// Only an exact audio reference from the collection may touch a mounted network
// drive or UNC share. Database discovery and mapping destinations stay local.
pub(super) fn native_audio_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let mut parts = path.components();
        let Some(Component::Prefix(p)) = parts.next() else {
            return false;
        };
        let supported = match p.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => true,
            Prefix::UNC(host, share) | Prefix::VerbatimUNC(host, share) => [host, share]
                .iter()
                .all(|s| s.to_str().is_some_and(windows_filename)),
            _ => false,
        };
        supported
            && parts.all(|p| match p {
                Component::Normal(s) => s.to_str().is_some_and(windows_filename),
                Component::RootDir | Component::CurDir | Component::ParentDir => true,
                _ => false,
            })
    }
    #[cfg(not(windows))]
    {
        cloud::local_drive(path)
    }
}

// Check metadata from the volume root down. Stop at a dataless directory before
// looking up its children. Resolve ordinary symlinks first so the target and
// its ancestors receive the same checks, even when the track lives on a NAS.
fn available_native(path: &Path, links_left: u8) -> bool {
    if !native_audio_path(path) {
        return false;
    }
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !part.is_absolute() {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(part) else {
            return false;
        };
        if cloud::is_online_only_metadata(&meta) {
            return false;
        }
        if meta.file_type().is_symlink() {
            let Some(budget) = links_left.checked_sub(1) else {
                return false;
            };
            let (Ok(target), Some(parent), Ok(suffix)) =
                (fs::read_link(part), part.parent(), path.strip_prefix(part))
            else {
                return false;
            };
            let mut resolved = parent.join(target);
            if !suffix.as_os_str().is_empty() {
                resolved.push(suffix);
            }
            return available_native(&resolved, budget);
        }
        if cloud::redirected(part, &meta) {
            return false;
        }
        if part == path {
            return meta.is_file();
        }
        if !meta.is_dir() {
            return false;
        }
    }
    false
}

pub(crate) fn resolve(
    recorded: &str,
    original: Option<&str>,
    expected_bytes: u64,
    mapping: Option<&MediaMapping>,
) -> Option<ResolvedMedia> {
    let native = Path::new(recorded);
    if !native.components().any(|c| c == Component::ParentDir) && available_native(native, 16) {
        return Some(ResolvedMedia {
            path: native.to_owned(),
            remapped: false,
        });
    }
    let path = mapping?.candidate(recorded, original, expected_bytes)?;
    Some(ResolvedMedia {
        path,
        remapped: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(windows)]
    #[test]
    fn exact_network_audio_is_supported_without_scanning_a_share() {
        assert!(native_audio_path(Path::new(
            r"\\music-server\sets\House\Été.wav"
        )));
        assert!(native_audio_path(Path::new(r"Z:\House\Été.wav")));
        assert!(!native_audio_path(Path::new(r"\\.\pipe\stream")));
        assert!(!native_audio_path(Path::new(
            r"\\music-server\sets\NUL.wav"
        )));
        assert!(!native_audio_path(Path::new(r"Z:\House\Mix.wav:alternate")));
        assert!(source_path(r"\\music-server\sets\House").is_none());
    }

    #[test]
    fn maps_complete_foreign_folder_into_an_explicit_local_account() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().canonicalize()?;
        fs::create_dir(local.join("House"))?;
        let track = local.join("House").join("Café.wav");
        fs::write(&track, b"fixture")?;
        let map = MediaMapping::new(r"C:\Users\old\Dropbox (DJ team)\", local.clone())?;
        let translated = resolve(
            "c:/USERS/old/Dropbox (DJ Team)/House/Café.wav",
            None,
            0,
            Some(&map),
        )
        .unwrap();
        assert!(translated.remapped);
        assert_eq!(translated.path, track);
        let direct = resolve(track.to_str().unwrap(), None, 0, Some(&map)).unwrap();
        assert!(!direct.remapped);
        assert_eq!(direct.path, track);
        let other = r"C:\Users\old\Dropbox (DJ team) personal\House\Café.wav";
        assert!(resolve(other, None, 0, Some(&map)).is_none());
        assert!(resolve("House/Café.wav", None, 0, Some(&map)).is_none());
        Ok(())
    }

    #[test]
    fn explicit_unc_mapping_consumes_whole_components_and_keeps_unicode_distinct() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().canonicalize()?;
        for folder in ["x", "E/x", ""] {
            fs::create_dir_all(local.join(folder))?;
            fs::write(local.join(folder).join("a.wav"), b"fixture")?;
        }
        let wanted = local.join("x").join("a.wav");
        // Use the translation path directly. The recorded hosts need never exist.
        for (prefix, recorded, distinct) in [
            (
                r"\\NAS\Music\Straße",
                r"//nas/MUSIC\Straße/x\a.wav",
                "//NAS/Music/STRASSE/x/a.wav",
            ),
            (
                "//NAS/Music/STRASSE",
                r"\\NAS\Music\STRASSE\x\a.wav",
                "//NAS/Music/Straße/x/a.wav",
            ),
            ("D:/Straße", r"d:\Straße\x\a.wav", "D:/STRASSE/x/a.wav"),
            ("D:/SSSS", r"d:\SSSS\x\a.wav", "D:/ßß/x/a.wav"),
        ] {
            let map = MediaMapping::new(prefix, local.clone())?;
            assert_eq!(map.candidate(recorded, None, 7), Some(wanted.clone()));
            assert!(map.candidate(recorded, None, 8).is_none());
            assert!(map.candidate(distinct, None, 7).is_none());
        }
        let map = MediaMapping::new("//NAS/Music/Straße", local.clone())?;
        for invalid in [
            "//other/Music/Straße/x/a.wav",
            "//NAS/Musical/Straße/x/a.wav",
            "//NAS/Music/straße/x/a.wav",
            "//NAS/Music/Straßen/x/a.wav",
            "//NAS/Music/Straße/../a.wav",
            "//NAS/Music/Straße//a.wav",
            "//NAS/Music/Straße/NUL.wav",
            "//NAS/Music/Straße/file:stream",
        ] {
            assert!(map.candidate(invalid, None, 0).is_none(), "{invalid}");
        }
        for invalid in [
            r"\\?\UNC\NAS\Music\DJ",
            "//./pipe/DJ",
            "//NAS",
            "//NAS//DJ",
            "//NAS/../DJ",
        ] {
            assert!(
                MediaMapping::new(invalid, local.clone()).is_err(),
                "{invalid}"
            );
        }
        assert!(MediaMapping::new("//NAS/Music/DJ", PathBuf::from("//NAS/other/DJ")).is_err());
        Ok(())
    }

    #[test]
    fn prevents_broad_matches_traversal_and_devices() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().canonicalize()?;
        for source in ["/", r"C:\", "Music", "//server/share", "/Music/.."] {
            assert!(
                MediaMapping::new(source, local.clone()).is_err(),
                "{source}"
            );
        }
        let map = MediaMapping::new("/Music", local.clone())?;
        fs::write(local.join("song.wav"), b"fixture")?;
        assert!(map.translate("/music/song.wav", 0).is_none());
        assert_eq!(
            map.translate("/Music/song.wav", 0),
            Some(local.join("song.wav"))
        );
        for source in [
            "/Musicology/song.wav",
            "/Music//song.wav",
            "/Music/../song.wav",
            r"/Music/..\song.wav",
            "/Music/C:/song.wav",
            "/Music/file:stream",
        ] {
            assert!(map.translate(source, 0).is_none(), "{source}");
        }
        assert!(!windows_filename("con .wav"));
        assert!(!windows_filename("LPT¹.mp3"));
        Ok(())
    }

    #[test]
    fn original_cloud_path_requires_all_recorded_tail_components_and_size() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().canonicalize()?;
        fs::create_dir(local.join("rb-cloud-test-set"))?;
        let track = local.join("rb-cloud-test-set").join("Track.wav");
        fs::write(&track, b"fixture")?;
        let map = MediaMapping::new("G:/My Drive/DJ", local)?;
        let current = "/rb-cloud-test-set/Track.wav";
        let original = Some(r"G:\My Drive\DJ\rb-cloud-test-set\Track.wav");
        assert_eq!(
            resolve(current, original, 7, Some(&map)).unwrap().path,
            track
        );
        assert!(resolve(current, original, 8, Some(&map)).is_none());
        assert!(resolve("/unrelated/Track.wav", original, 7, Some(&map)).is_none());
        assert!(resolve("/Track.wav", original, 7, Some(&map)).is_none());
        assert!(resolve(current, original, 7, None).is_none());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn mapped_files_cannot_escape_through_symlinks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = temp.path().canonicalize()?;
        let local = parent.join("Dropbox");
        fs::create_dir(&local)?;
        let other = parent.join("private.wav");
        fs::write(&other, b"unrelated")?;
        let link = local.join("link.wav");
        std::os::unix::fs::symlink(&other, &link)?;
        let map = MediaMapping::new("/Music", local)?;
        assert!(map.translate("/Music/link.wav", 0).is_none());
        assert!(
            !resolve(link.to_str().unwrap(), None, 0, None)
                .unwrap()
                .remapped
        );
        let cyclic = parent.join("cyclic");
        std::os::unix::fs::symlink("cyclic", &cyclic)?;
        assert!(!available_native(&cyclic, 16));
        let linked_dir = parent.join("linked");
        std::os::unix::fs::symlink("Dropbox", &linked_dir)?;
        assert!(available_native(&linked_dir.join("link.wav"), 16));
        Ok(())
    }
}
