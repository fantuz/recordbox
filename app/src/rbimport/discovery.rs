//! Read-only desktop discovery. An active preference outranks an old default.
//! Only named profile locations and the directories named by their settings are probed.
pub(crate) mod cloud;

use super::writeback::location::{agent_paths, read_optional, xml_directories, Setting};
use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub dir: PathBuf,
    pub share: PathBuf,
    pub origin: String,
}

#[derive(Default, Debug)]
pub(crate) struct Discovery {
    pub candidates: Vec<Candidate>,
    pub selected: Option<usize>,
    pub message: String,
}

impl Discovery {
    fn add(&mut self, candidate: Candidate) -> usize {
        if let Some(i) = self.candidates.iter().position(|c| c.dir == candidate.dir) {
            return i;
        }
        self.candidates.push(candidate);
        self.candidates.len() - 1
    }
}

const MISSING: &str = "No AlphaTheta desktop master.db was found. Choose the local master.db or connect its drive. For Dropbox or Google Drive, make the database and its WAL available offline first.";

const PROFILE_DIRS: [&str; 3] = ["rekordbox7", "rekordbox6", "rekordbox"];

fn local_path(path: &Path) -> Result<()> {
    let text = path.to_string_lossy();
    ensure!(
        path.is_absolute()
            && !text.chars().any(char::is_control)
            && !text.starts_with("//")
            && !path.components().any(|c| c == Component::ParentDir),
        "Expected an absolute local path without parent-directory components"
    );
    #[cfg(windows)]
    ensure!(
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))),
        "Automatic discovery does not open network or device paths"
    );
    ensure!(
        cloud::local_drive(path),
        "Choose a local or already-mounted removable drive"
    );
    Ok(())
}

// Check parents first so an offline symlink or junction is never traversed during discovery.
pub(crate) fn plain_entry(path: &Path) -> Result<Option<fs::Metadata>> {
    local_path(path)?;
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        // The drive prefix in C:\ is not itself a directory.
        #[cfg(windows)]
        if !part.is_absolute() {
            continue;
        }
        let metadata = match fs::symlink_metadata(part) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("Inspecting {}", part.display()))
            }
        };
        #[cfg(target_os = "macos")]
        if matches!(part.to_str(), Some("/var" | "/tmp" | "/etc"))
            && part.canonicalize().ok().as_deref()
                == part
                    .file_name()
                    .map(|name| Path::new("/private").join(name))
                    .as_deref()
        {
            continue;
        }
        ensure!(!cloud::is_online_only_metadata(&metadata), "Online-only file or directory at {}. Make it available offline in the cloud client first.", part.display());
        ensure!(
            !cloud::redirected(part, &metadata),
            "Linked or redirected location at {}",
            part.display()
        );
        if part == path {
            return Ok(Some(metadata));
        }
        ensure!(
            metadata.is_dir(),
            "Expected a directory at {}",
            part.display()
        );
    }
    Ok(None)
}

#[cfg(windows)]
fn profile_roots() -> Vec<PathBuf> {
    let Some(base) = dirs::data_dir() else {
        return vec![];
    };
    vec![base.join("Pioneer"), base.join("AlphaTheta")]
}

#[cfg(target_os = "macos")]
fn profile_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return vec![];
    };
    let library = home.join("Library");
    ["Pioneer", "AlphaTheta"]
        .into_iter()
        .flat_map(|vendor| {
            [
                library.join(vendor),
                library.join("Application Support").join(vendor),
            ]
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn profile_roots() -> Vec<PathBuf> {
    // Keep recordbox's historical local copied-profile convention on Linux.
    dirs::data_dir()
        .map(|base| vec![base.join("Pioneer")])
        .unwrap_or_default()
}

fn configured_path(value: &str, home: Option<&Path>) -> Result<PathBuf> {
    let value = value.trim();
    let path = if let Some(rest) = value.strip_prefix("~/") {
        let home = home.context("Could not resolve the user home directory")?;
        home.join(rest)
    } else {
        PathBuf::from(value)
    };
    local_path(&path)?;
    Ok(path)
}

fn database(dir: &Path, origin: &str) -> Result<Option<Candidate>> {
    let file = dir.join("master.db");
    let Some(metadata) = plain_entry(&file)? else {
        return Ok(None);
    };
    ensure!(
        metadata.is_file() && metadata.len() > 0,
        "{} is empty or irregular",
        file.display()
    );
    let dir = dir.canonicalize()?;
    Ok(Some(Candidate {
        share: dir.join("share"),
        dir,
        origin: origin.to_owned(),
    }))
}

/// Recheck before copying. A cloud client can free the master or its live WAL after review.
pub(crate) fn available(dir: &Path) -> Result<()> {
    for name in ["master.db", "master.db-wal", "master.db-journal"] {
        let path = dir.join(name);
        match plain_entry(&path)? {
            Some(meta) => ensure!(
                meta.is_file(),
                "Expected a regular file at {}",
                path.display()
            ),
            None if name == "master.db" => bail!("Could not find {}", path.display()),
            None => {}
        }
    }
    Ok(())
}

/// A file picker can also return a local verbatim Windows drive path.
pub(crate) fn manual(path: PathBuf) -> Result<Candidate> {
    let entry =
        plain_entry(&path)?.with_context(|| format!("Could not find {}", path.display()))?;
    let dir = if entry.is_dir() {
        path.as_path()
    } else {
        master_parent(&path)?
    };
    database(dir, "Selected manually")?
        .with_context(|| format!("Could not find master.db in {}", dir.display()))
}

// Snapshots open master.db and master.db-wal by name. On a case-sensitive disk a
// separately named Master.db must never cause us to open its lowercase sibling.
fn master_parent(file: &Path) -> Result<&Path> {
    ensure!(
        file.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("master.db")),
        "Choose the AlphaTheta master.db file"
    );
    let parent = file.parent().context("Missing database directory")?;
    let expected = parent.join("master.db");
    if file != expected {
        ensure!(
            plain_entry(file)?.is_some()
                && plain_entry(&expected)?.is_some()
                && file.canonicalize()? == expected.canonicalize()?,
            "The selected {} requires the native master.db filename on this filesystem",
            file.display()
        );
    }
    Ok(parent)
}

struct Search<'a> {
    report: Discovery,
    // Once a tier offers a library (or declares one that cannot be read), lower tiers
    // may supply manual alternatives but cannot silently replace the preferred library.
    decided: bool,
    home: Option<&'a Path>,
    clouds: &'a [(PathBuf, &'static str)],
}

impl Search<'_> {
    fn decide(&mut self, choices: &mut Vec<usize>, issues: Vec<String>) {
        if self.decided || (choices.is_empty() && issues.is_empty()) {
            return;
        }
        self.decided = true;
        choices.sort_unstable();
        choices.dedup();
        if !issues.is_empty() {
            self.report.message = format!("{} Select a source to import.", issues.join(" "));
        } else if let [i] = choices.as_slice() {
            let candidate = &self.report.candidates[*i];
            if let Some((_, provider)) = self
                .clouds
                .iter()
                .find(|(root, _)| candidate.dir.starts_with(root))
            {
                self.report.message = format!(
                    "The detected library is in {provider}. Confirm the local copy to import."
                );
            } else {
                self.report.selected = Some(*i);
                self.report.message = candidate.origin.clone();
            }
        } else {
            self.report.message =
                "Multiple AlphaTheta libraries were found. Select the collection to import.".into();
        }
    }

    fn probe(
        &mut self,
        root: &Path,
        origin: &str,
        exact_file: bool,
        share: Option<&Path>,
        choices: &mut Vec<usize>,
    ) -> Result<bool> {
        let mut found = false;
        for suffix in ["", "Master", "PIONEER/Master"] {
            let dir = if suffix.is_empty() {
                root.to_owned()
            } else {
                root.join(suffix)
            };
            if let Some(mut source) = database(&dir, origin)? {
                if let Some(share) = share {
                    if let Some(i) = self
                        .report
                        .candidates
                        .iter()
                        .position(|c| c.dir == source.dir)
                    {
                        ensure!(
                            self.report.candidates[i].share == share,
                            "Agent settings disagree about the analysis directory for {}",
                            dir.display()
                        );
                    }
                    source.share = share.to_owned();
                }
                choices.push(self.report.add(source));
                found = true;
            }
            if exact_file {
                break;
            }
        }
        Ok(found)
    }

    fn configured(
        &mut self,
        vendor: &Path,
        folder: Option<&str>,
        choices: &mut Vec<usize>,
    ) -> Result<()> {
        let relative = folder.map_or_else(
            || "rekordboxAgent/storage/options.json".to_owned(),
            |f| format!("{f}/rekordbox3.settings"),
        );
        if plain_entry(&vendor.join(&relative))?.is_none() {
            return Ok(());
        }
        let Some(text) = read_optional(vendor, &relative)? else {
            return Ok(());
        };
        let paths = if folder.is_some() {
            xml_directories(&text)?
                .into_iter()
                .map(|s| (Setting::DatabaseDirectory, s))
                .collect()
        } else {
            agent_paths(&text)?
        };
        ensure!(
            paths.len() <= 64,
            "Too many distinct location settings to inspect automatically"
        );
        let origin = format!("Location from {}", vendor.join(relative).display());
        let mut share = None;
        let mut databases = Vec::new();
        for (kind, value) in paths {
            if value.trim().is_empty() {
                continue;
            }
            let path = configured_path(&value, self.home)?;
            if matches!(kind, Setting::AnalysisRoot) {
                let entry = plain_entry(&path)?;
                ensure!(
                    entry.is_none_or(|m| m.is_dir()),
                    "Invalid analysis directory {}",
                    path.display()
                );
                let path = path.canonicalize().unwrap_or(path);
                ensure!(
                    share.as_ref().is_none_or(|s| s == &path),
                    "Conflicting Agent analysis locations"
                );
                share = Some(path);
            } else {
                databases.push(path);
            }
        }
        for path in databases {
            let exact = path
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("master.db"));
            let root = if exact { master_parent(&path)? } else { &path };
            if !self.probe(root, &origin, exact, share.as_deref(), choices)? {
                bail!(
                    "Configured AlphaTheta library unavailable at {}.",
                    path.display()
                );
            }
        }
        Ok(())
    }
}

fn discover_in(
    vendors: &[PathBuf],
    home: Option<&Path>,
    clouds: &[(PathBuf, &'static str)],
) -> Discovery {
    let mut search = Search {
        report: Discovery::default(),
        decided: false,
        home,
        clouds,
    };
    for folder in [
        None,
        Some(PROFILE_DIRS[0]),
        Some(PROFILE_DIRS[1]),
        Some(PROFILE_DIRS[2]),
    ] {
        let mut choices = Vec::new();
        let mut issues = Vec::new();
        for vendor in vendors {
            if let Err(error) = search.configured(vendor, folder, &mut choices) {
                issues.push(format!(
                    "Could not resolve {} settings. {error:#}",
                    vendor.display()
                ));
            }
        }
        search.decide(&mut choices, issues);
    }
    let mut choices = Vec::new();
    let mut issues = Vec::new();
    for vendor in vendors {
        for name in ["rekordbox", "rekordbox6", "rekordbox7"] {
            let dir = vendor.join(name);
            if let Err(error) = search.probe(
                &dir,
                "Standard AlphaTheta desktop location",
                false,
                None,
                &mut choices,
            ) {
                issues.push(format!("{error:#}"));
            }
        }
    }
    search.decide(&mut choices, issues);
    if !search.decided {
        search.report.message = MISSING.into();
    }
    search.report
}

pub(crate) fn discover_installed() -> Discovery {
    discover_in(
        &profile_roots(),
        dirs::home_dir().as_deref(),
        &cloud::roots(),
    )
}

pub(crate) fn discover() -> Discovery {
    let clouds = cloud::roots();
    let mut report = discover_in(&profile_roots(), dirs::home_dir().as_deref(), &clouds);
    let suggest_cloud_copy = report.message == MISSING;
    let scan = cloud::candidates(&clouds);
    for (path, provider) in scan.files {
        if let Some(dir) = path.parent() {
            if let Ok(Some(candidate)) = database(dir, &format!("{provider} local copy")) {
                report.add(candidate);
            }
        }
    }
    if suggest_cloud_copy && !report.candidates.is_empty() {
        report.message = "Choose the local Dropbox or Google Drive library copy to import.".into();
    }
    if scan.partial {
        report.message.push_str(" The cloud folder search reached its automatic limit. Choose master.db manually if your library is missing from the list.");
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(path: &Path) -> Result<PathBuf> {
        fs::create_dir_all(path)?;
        fs::write(path.join("master.db"), b"fixture database")?;
        Ok(path.canonicalize()?)
    }

    fn agent(vendor: &Path, value: serde_json::Value) -> Result<()> {
        let dir = vendor.join("rekordboxAgent/storage");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("options.json"), serde_json::to_vec(&value)?)?;
        Ok(())
    }

    fn settings(vendor: &Path, profile: &str, target: &Path) -> Result<()> {
        fs::create_dir_all(vendor.join(profile))?;
        let target = quick_xml::escape::escape(target.to_string_lossy());
        fs::write(
            vendor.join(profile).join("rekordbox3.settings"),
            format!("<PROPERTIES><VALUE name='masterDbDirectory' val='{target}'/></PROPERTIES>"),
        )?;
        Ok(())
    }

    #[test]
    fn agent_beats_stale_standard_and_uses_its_own_analysis_root() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let vendor = tmp.path().join("Roaming/Pioneer");
        let other = tmp.path().join("Roaming/AlphaTheta");
        let old = fixture(&vendor.join("rekordbox"))?;
        let current = fixture(&tmp.path().join("Other drive/音楽"))?;
        let assets = tmp.path().join("ANLZ assets");
        fs::create_dir(&assets)?;
        settings(&vendor, "rekordbox7", &old)?;
        agent(
            &other,
            serde_json::json!({"options":[["db-path", current.join("master.db")],["analysis-data-root-path",assets],["dp","private-device-data"]]}),
        )?;
        let result = discover_in(&[vendor, other], None, &[]);
        assert_eq!(result.candidates.len(), 2);
        let active = &result.candidates[result.selected.unwrap()];
        assert_eq!(active.dir, current);
        assert_eq!(active.share, assets.canonicalize()?);
        assert!(!format!("{result:?}").contains("private-device-data"));
        Ok(())
    }

    #[test]
    fn when_moved_library_is_unplugged_or_settings_malformed_stale_copy_stays_manual() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let vendor = tmp.path().join("Pioneer");
        let old = fixture(&vendor.join("rekordbox"))?;
        let missing = tmp.path().join("Unplugged");
        agent(
            &vendor,
            serde_json::json!({"options":{"db-path":missing.join("master.db")}}),
        )?;
        for corrupt in [false, true] {
            if corrupt {
                fs::write(vendor.join("rekordboxAgent/storage/options.json"), b"{")?;
            }
            let result = discover_in(std::slice::from_ref(&vendor), None, &[]);
            assert_eq!(result.selected, None);
            assert_eq!(result.candidates[0].dir, old);
            if !corrupt {
                assert!(result.message.contains("Unplugged"));
            }
        }
        assert!(!missing.exists());
        Ok(())
    }

    #[test]
    fn mac_profile_can_point_to_nested_master_and_ranks_newer_settings_first() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let library = tmp.path().join("Library");
        let settings_dir = library.join("Application Support/AlphaTheta");
        let old = fixture(&library.join("Pioneer/rekordbox"))?;
        let disk = tmp.path().join("Drive");
        let current = fixture(&disk.join("PIONEER/Master"))?;
        settings(&settings_dir, "rekordbox7", &disk)?;
        settings(&settings_dir, "rekordbox6", &old)?;
        let result = discover_in(&[library.join("Pioneer"), settings_dir], None, &[]);
        assert_eq!(result.candidates.len(), 2);
        assert_eq!(result.candidates[result.selected.unwrap()].dir, current);
        Ok(())
    }

    #[test]
    fn utf16_xml_locations_preserve_unicode_and_endianness() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let vendor = tmp.path().join("Pioneer");
        let current = fixture(&tmp.path().join("曲"))?;
        settings(&vendor, "rekordbox", &current)?;
        let file = vendor.join("rekordbox/rekordbox3.settings");
        let original = fs::read_to_string(&file)?;
        for little in [true, false] {
            let encoded: Vec<u8> = std::iter::once(0xfeff)
                .chain(original.encode_utf16())
                .flat_map(|ch| {
                    if little {
                        ch.to_le_bytes()
                    } else {
                        ch.to_be_bytes()
                    }
                })
                .collect();
            fs::write(&file, &encoded)?;
            let result = discover_in(std::slice::from_ref(&vendor), None, &[]);
            assert_eq!(result.candidates[result.selected.unwrap()].dir, current);
            assert_eq!(fs::read(&file)?, encoded);
        }
        Ok(())
    }

    #[test]
    fn distinct_live_profiles_need_a_choice_but_repeated_hints_do_not() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let pioneer = tmp.path().join("Pioneer");
        let alphatheta = tmp.path().join("AlphaTheta");
        let old = fixture(&pioneer.join("rekordbox"))?;
        let other = fixture(&alphatheta.join("rekordbox7"))?;
        let roots = [pioneer.clone(), alphatheta.clone()];
        assert!(discover_in(&roots, None, &[]).selected.is_none());
        for vendor in &roots {
            agent(vendor, serde_json::json!({"db-path":old.join("master.db")}))?;
        }
        let agreed = discover_in(&roots, None, &[]);
        assert_eq!(agreed.candidates[agreed.selected.unwrap()].dir, old);
        agent(
            &alphatheta,
            serde_json::json!({"db-path":other.join("master.db")}),
        )?;
        assert!(discover_in(&roots, None, &[]).selected.is_none());
        Ok(())
    }

    #[test]
    fn configured_cloud_copy_is_reviewed_before_import_even_at_a_custom_location() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let vendor = tmp.path().join("AlphaTheta");
        let cloud = tmp.path().join("DJ account");
        let db = fixture(&cloud.join("Unusual folder"))?;
        agent(&vendor, serde_json::json!({"db-path":db.join("master.db")}))?;
        let result = discover_in(&[vendor], None, &[(cloud.canonicalize()?, "Dropbox")]);
        assert!(result.selected.is_none());
        assert_eq!(result.candidates[0].dir, db);
        assert!(result.message.contains("Dropbox"));
        Ok(())
    }

    #[test]
    fn manual_picker_requires_master_and_refuses_redirected_wal() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = fixture(&tmp.path().join("Music library"))?;
        fs::write(dir.join("library.db"), b"local")?;
        assert!(manual(dir.join("library.db")).is_err());
        assert_eq!(manual(dir.join("master.db"))?.dir, dir);
        assert_eq!(manual(dir.clone())?.dir, dir);
        available(&dir)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("library.db"), dir.join("master.db-wal"))?;
            assert!(available(&dir).is_err());
        }
        Ok(())
    }
}
