//! An explicit, inbound-only translation between one recorded folder and this computer.
use super::discovery::{cloud, plain_entry};
use anyhow::{ensure, Context, Result};
use std::borrow::Cow;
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

impl MediaMapping {
    pub(crate) fn new(recorded_prefix: &str, local_root: PathBuf) -> Result<Self> {
        let prefix = recorded_prefix.trim_end_matches(['/', '\\']);
        let (recorded, windows) = source_path(prefix)
            .context("Enter a recorded folder such as C:\\Users\\Old\\Dropbox or /Music. A drive or / alone is too broad.")?;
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

    fn translate(&self, raw: &str, expected_bytes: u64) -> Option<PathBuf> {
        let (candidate, windows) = source_path(raw)?;
        if windows != self.windows {
            return None;
        }
        let head = candidate.get(..self.recorded.len())?;
        let matches = if windows {
            head.eq_ignore_ascii_case(&self.recorded)
        } else {
            head == self.recorded
        };
        if !matches {
            return None;
        }
        let suffix = candidate[self.recorded.len()..].strip_prefix('/')?;
        let mut path = self.local.clone();
        for part in suffix.split('/') {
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

fn windows_filename(s: &str) -> bool {
    if s.ends_with(['.', ' ']) || s.contains(['<', '>', '"', '|', '?', '*']) {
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
fn corroborates(current: &str, previous: &str) -> bool {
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

pub(crate) fn resolve(
    recorded: &str,
    original: Option<&str>,
    expected_bytes: u64,
    mapping: Option<&MediaMapping>,
) -> Option<ResolvedMedia> {
    let native = Path::new(recorded);
    if native.is_absolute()
        && !native.components().any(|c| c == Component::ParentDir)
        && cloud::local_drive(native)
    {
        // Preserve the source spelling used as the existing collection's key.
        // Local Unix symlinks are common in music libraries; also check the
        // resolved target for online-only files before allowing a later read.
        let available = cloud::is_local_file(native);
        #[cfg(unix)]
        let available = available
            || (!cloud::online_only(native)
                && native
                    .canonicalize()
                    .is_ok_and(|p| p != native && cloud::is_local_file(&p)));
        if available {
            return Some(ResolvedMedia {
                path: native.to_owned(),
                remapped: false,
            });
        }
    }
    let mapping = mapping?;
    let path = mapping.translate(recorded, expected_bytes).or_else(|| {
        let previous = original.filter(|p| corroborates(recorded, p))?;
        mapping.translate(previous, expected_bytes)
    })?;
    Some(ResolvedMedia {
        path,
        remapped: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
        Ok(())
    }
}
