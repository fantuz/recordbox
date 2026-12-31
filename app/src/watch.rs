//! Watch folders (#83): new audio files that appear under chosen folders are imported
//! automatically, at launch and every ten minutes, or on request.
//!
//! The folders are a preference (`Prefs::watch_folders`). Which files a scan has already
//! seen is stored per library (setting `watch_seen`), so a track removed from the
//! collection is not imported again while its file stays where it was. The first scan of a
//! folder imports every file that is not in the collection yet.
//!
//! Scanning polls the file system on a background thread instead of subscribing to OS
//! file events: it behaves the same on network shares, external disks and cloud folders.
use crate::app::App;
use crate::ui_kit::WorkspaceWindow as _;
use crossbeam_channel::{bounded, Receiver};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const INTERVAL: Duration = Duration::from_secs(600);
const SETTING: &str = "watch_seen";

/// What earlier scans recorded for this library.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// Folders scanned at least once.
    pub folders: BTreeSet<String>,
    /// Audio files found under them at their last scan.
    pub files: HashSet<String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Files to import, sorted.
    pub new: Vec<String>,
    pub seen: Seen,
    /// Folders that could not be read (disconnected drive, removed folder).
    pub unavailable: Vec<String>,
}

fn under(path: &str, folder: &str) -> bool {
    Path::new(path).starts_with(folder)
}

/// Decide what to import. `listing` returns a folder's audio files, or None when the folder
/// can't be read; an unreadable folder keeps what was recorded for it.
pub fn plan(
    folders: &[String],
    before: &Seen,
    known: &HashSet<String>,
    mut listing: impl FnMut(&str) -> Option<Vec<String>>,
) -> Outcome {
    let mut out = Outcome::default();
    let mut scanned: Vec<&str> = Vec::new();
    let mut found: HashSet<String> = HashSet::new();
    let mut new: BTreeSet<String> = BTreeSet::new();
    for folder in folders {
        let Some(files) = listing(folder) else {
            out.unavailable.push(folder.clone());
            continue;
        };
        let first = !before.folders.contains(folder);
        for f in files {
            if !known.contains(&f) && (first || !before.files.contains(&f)) {
                new.insert(f.clone());
            }
            found.insert(f);
        }
        scanned.push(folder);
    }
    // Keep entries of folders that weren't scanned this time; replace the rest.
    out.seen.files = before
        .files
        .iter()
        .filter(|f| !scanned.iter().any(|d| under(f, d)))
        .cloned()
        .chain(found)
        .collect();
    out.seen.folders = before
        .folders
        .iter()
        .filter(|d| folders.contains(d))
        .cloned()
        .chain(scanned.iter().map(|d| d.to_string()))
        .collect();
    out.new = new.into_iter().collect();
    out
}

fn list_folder(folder: &str) -> Option<Vec<String>> {
    let dir = Path::new(folder);
    if !dir.is_dir() {
        return None;
    }
    let files = crate::importer::collect_audio(&[dir.to_path_buf()]);
    Some(
        files
            .into_iter()
            .filter(|p| {
                // Online-only cloud placeholders would be downloaded by the import's tag read.
                std::fs::metadata(p)
                    .is_ok_and(|m| !crate::rbimport::discovery::cloud::is_online_only_metadata(&m))
            })
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    )
}

#[derive(Default)]
pub struct WatchState {
    pub open: bool,
    rx: Option<Receiver<Outcome>>,
    next: Option<Instant>,
    /// Found by a scan while another import was running.
    pending: Vec<PathBuf>,
    /// The last scan was asked for: report when nothing is new.
    manual: bool,
    pub last_report: Option<String>,
}

impl WatchState {
    pub fn scanning(&self) -> bool {
        self.rx.is_some()
    }
}

/// Ask for a scan on the next frame.
pub fn scan_now(app: &mut App) {
    app.ext.watch.next = Some(Instant::now());
    app.ext.watch.manual = true;
}

fn load_seen(app: &App) -> Seen {
    app.db
        .setting(SETTING)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Called once per frame.
pub fn poll(app: &mut App) {
    if let Some(rx) = &app.ext.watch.rx {
        let Ok(out) = rx.try_recv() else { return };
        app.ext.watch.rx = None;
        if let Ok(json) = serde_json::to_string(&out.seen) {
            crate::db::logged(app.db.set_setting_checked(SETTING, &json), "watch_seen");
        }
        let n = out.new.len();
        let mut report = if n == 0 {
            "No new audio files in the watch folders.".to_string()
        } else {
            format!("{n} new audio file(s) found in the watch folders.")
        };
        if !out.unavailable.is_empty() {
            report.push_str(&format!(" Not available: {}.", out.unavailable.join(", ")));
        }
        if app.ext.watch.manual || !out.unavailable.is_empty() {
            app.toast(report.clone());
        }
        app.ext.watch.last_report = Some(report);
        app.ext.watch.manual = false;
        app.ext
            .watch
            .pending
            .extend(out.new.into_iter().map(PathBuf::from));
    }
    if !app.ext.watch.pending.is_empty() && app.importing.is_none() {
        if app.prefs.rb.library_protection {
            // import_paths would refuse; keep them for when protection is lifted.
            return;
        }
        let paths = std::mem::take(&mut app.ext.watch.pending);
        app.import_paths(paths, None);
        return;
    }
    if app.prefs.watch_folders.is_empty() || app.ext.watch.rx.is_some() {
        return;
    }
    let now = Instant::now();
    let due = app.ext.watch.next.is_none_or(|t| now >= t);
    if !due || app.importing.is_some() || app.prefs.rb.library_protection {
        return;
    }
    app.ext.watch.next = Some(now + INTERVAL);
    let folders = app.prefs.watch_folders.clone();
    let before = load_seen(app);
    let known: HashSet<String> = app.tracks.iter().map(|t| t.path.clone()).collect();
    let ctx = app.ctx.clone();
    let (tx, rx) = bounded(1);
    let spawned = std::thread::Builder::new()
        .name("rb-watch-scan".into())
        .spawn(move || {
            let out = plan(&folders, &before, &known, list_folder);
            let _ = tx.send(out);
            ctx.request_repaint();
        });
    match spawned {
        Ok(_) => app.ext.watch.rx = Some(rx),
        Err(e) => app.toast_err(format!("Could not scan the watch folders: {e}")),
    }
}

/// Library > Watch Folders… window.
pub fn window(app: &mut App, ctx: &eframe::egui::Context) {
    use eframe::egui;
    if !app.ext.watch.open {
        return;
    }
    let mut open = true;
    crate::ui_kit::dialog(ctx, "Watch Folders").open(&mut open).resizable(true).scroll([true, true]).show_workspace(ctx, "watch_folders", |ui| {
        crate::ui_kit::apply_style(ui);
        ui.set_width(460.0);
        ui.label("New audio files in these folders are added to the collection at launch and every 10 minutes. Removing a track from the collection doesn't bring it back while its file stays put.");
        ui.add_space(6.0);
        if app.prefs.watch_folders.is_empty() {
            ui.weak("No watch folders.");
        }
        let mut remove = None;
        for (i, f) in app.prefs.watch_folders.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
                let label = egui::RichText::new(f);
                ui.label(if Path::new(f).is_dir() { label } else { label.color(crate::theme::CAUTION_TX) });
            });
        }
        if let Some(i) = remove {
            app.prefs.watch_folders.remove(i);
            app.save_prefs();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Add Folder…").clicked() {
                if let Some(d) = rfd::FileDialog::new().set_title("Add Watch Folder").pick_folder() {
                    let s = d.to_string_lossy().to_string();
                    if !app.prefs.watch_folders.contains(&s) {
                        app.prefs.watch_folders.push(s);
                        app.save_prefs();
                        scan_now(app);
                    }
                }
            }
            let busy = app.ext.watch.scanning();
            if ui.add_enabled(!busy && !app.prefs.watch_folders.is_empty(), egui::Button::new(if busy { "Scanning…" } else { "Scan Now" })).clicked() {
                scan_now(app);
            }
        });
        if let Some(r) = &app.ext.watch.last_report {
            ui.add_space(4.0);
            ui.weak(r);
        }
    });
    if !open {
        app.ext.watch.open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn first_scan_imports_everything_not_in_the_collection() {
        let known: HashSet<String> = s(&["/m/new/a.mp3"]).into_iter().collect();
        let out = plan(&s(&["/m/new"]), &Seen::default(), &known, |_| {
            Some(s(&["/m/new/a.mp3", "/m/new/b.mp3"]))
        });
        assert_eq!(out.new, s(&["/m/new/b.mp3"]));
        assert!(out.seen.folders.contains("/m/new"));
        assert_eq!(out.seen.files.len(), 2);
    }

    #[test]
    fn removed_tracks_stay_removed_and_new_files_arrive() {
        let first = plan(&s(&["/m/new"]), &Seen::default(), &HashSet::new(), |_| {
            Some(s(&["/m/new/a.mp3"]))
        });
        // a.mp3 was imported, then removed from the collection: known is empty again.
        let second = plan(&s(&["/m/new"]), &first.seen, &HashSet::new(), |_| {
            Some(s(&["/m/new/a.mp3", "/m/new/c.flac"]))
        });
        assert_eq!(second.new, s(&["/m/new/c.flac"]));
    }

    #[test]
    fn an_unavailable_folder_keeps_its_record() {
        let mut lists: HashMap<&str, Vec<String>> = HashMap::new();
        lists.insert("/a", s(&["/a/1.mp3"]));
        lists.insert("/b", s(&["/b/2.mp3"]));
        let first = plan(&s(&["/a", "/b"]), &Seen::default(), &HashSet::new(), |d| {
            lists.get(d).cloned()
        });
        // /b's drive is disconnected.
        let second = plan(&s(&["/a", "/b"]), &first.seen, &HashSet::new(), |d| {
            (d == "/a").then(|| s(&["/a/1.mp3"]))
        });
        assert!(second.new.is_empty());
        assert_eq!(second.unavailable, s(&["/b"]));
        assert!(second.seen.files.contains("/b/2.mp3"));
        assert!(second.seen.folders.contains("/b"));
        // Reconnected: still nothing new.
        let third = plan(&s(&["/a", "/b"]), &second.seen, &HashSet::new(), |d| {
            lists.get(d).cloned()
        });
        assert!(third.new.is_empty());
    }

    #[test]
    fn a_removed_watch_folder_is_forgotten() {
        let first = plan(&s(&["/a"]), &Seen::default(), &HashSet::new(), |_| {
            Some(s(&["/a/1.mp3"]))
        });
        let second = plan(&[], &first.seen, &HashSet::new(), |_| None);
        assert!(second.seen.folders.is_empty());
        // Added back later: a first scan again.
        let third = plan(&s(&["/a"]), &second.seen, &HashSet::new(), |_| {
            Some(s(&["/a/1.mp3"]))
        });
        assert_eq!(third.new, s(&["/a/1.mp3"]));
    }

    #[test]
    fn lists_audio_on_disk() {
        let dir = std::env::temp_dir().join(format!("rb-watch-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/x.mp3"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        std::fs::write(dir.join(".hidden.mp3"), b"").unwrap();
        let got = list_folder(&dir.to_string_lossy()).unwrap();
        assert_eq!(
            got,
            vec![dir.join("sub/x.mp3").to_string_lossy().into_owned()]
        );
        assert!(list_folder(&dir.join("absent").to_string_lossy()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
