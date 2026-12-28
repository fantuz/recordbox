//! One collection import at a time. The worker owns its connection and drops
//! the parsed source, artwork and file metadata before notifying the display.
use super::{media_stamp, App, Db, Deck};
use anyhow::{ensure, Context, Result};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) type Media = HashMap<String, Option<(i64, i64)>>;

pub(super) fn observe(path: &str) -> Option<(i64, i64)> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| !crate::rbimport::discovery::cloud::is_online_only_metadata(m))
        .map(|m| media_stamp(&m))
}

fn scan_media(db: &Db) -> Result<Media> {
    // Finalize the query before touching removable or network drives. A
    // missing file is an observation too, not a reason to retry on the UI.
    let mut snapshot = Media::new();
    {
        let mut paths = db.conn.prepare("SELECT path FROM tracks")?;
        for path in paths.query_map([], |r| r.get::<_, String>(0))? {
            snapshot.insert(path?, None);
        }
    }
    for (path, stamp) in &mut snapshot {
        *stamp = observe(path);
    }
    Ok(snapshot)
}

struct Report {
    message: String,
    locations: String,
    // XML retains its existing auto-analysis policy for all unanalysed tracks.
    // A desktop sync only schedules newly added tracks.
    desktop_added: Option<Vec<i64>>,
}

pub struct DesktopImport {
    data_version: i64,
    desktop_source: Option<String>,
    result: crossbeam_channel::Receiver<Result<(Report, Media)>>,
}

impl DesktopImport {
    pub(crate) fn status(&self) -> &'static str {
        if self.desktop_source.is_some() {
            "Importing the AlphaTheta Rekordbox library…"
        } else {
            "Importing the XML collection…"
        }
    }
}

fn import_xml(db: &Db, path: &Path) -> Result<Report> {
    const LIMIT: u64 = 1 << 30;
    let file = std::fs::File::open(path).context("Could not open the XML file")?;
    ensure!(
        file.metadata()?.len() <= LIMIT,
        "This collection file is larger than 1 GB."
    );
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .context("Could not read the XML file")?;
    ensure!(
        (text.len() as u64) <= LIMIT,
        "This collection file is larger than 1 GB."
    );
    let crate::importer::XmlLibrary {
        tracks,
        playlists,
        mut warnings,
    } = crate::importer::parse_rekordbox_xml(&text)
        .context("This is not a readable collection file")?;
    drop(text);
    let (added, missing_refs) = crate::importer::xml_collection::import(db, tracks, &playlists)
        .context("The collection could not be imported. Nothing was changed")?;
    if missing_refs > 0 {
        warnings.push(format!("{missing_refs} playlist entr{} referred to tracks not in the collection and were left out", if missing_refs == 1 { "y" } else { "ies" }));
    }
    let extra = if warnings.is_empty() {
        String::new()
    } else {
        format!(" Note: {}.", warnings.join("; "))
    };
    Ok(Report {
        message: format!("Imported {added} new track(s) with their cues, grids and playlists. Original files were not changed.{extra}"),
        locations: String::new(),
        desktop_added: None,
    })
}

fn merge_desktop(db: &Db, lib: crate::rbimport::RbLibrary) -> Result<Report> {
    let locations = if lib.missing_examples.is_empty() {
        String::new()
    } else {
        format!(
            "\nUnavailable recorded locations\n{}",
            lib.missing_examples.join("\n")
        )
    };
    let result = crate::rbimport::merge::apply(db, &lib)
        .map_err(|e| anyhow::anyhow!("Import into the recordbox collection: {e:#}{locations}"))?;
    let active = lib.tracks.len() + lib.not_local;
    let mut message = format!(
        "{active} active tracks in the source, {} with locally available audio. {} added, {} updated in recordbox.",
        lib.tracks.len(), result.added, result.updated
    );
    if lib.not_local > 0 {
        message.push_str(&format!(
            " {} unavailable. Review the recorded music locations in desktop library sync.",
            lib.not_local
        ));
    }
    if result.first && lib.smart_lists > 0 {
        message.push_str(&format!(
            " {} intelligent playlists use an unsupported condition and were skipped.",
            lib.smart_lists
        ));
    }
    if lib.remapped > 0 {
        message.push_str(&format!(
            " {} matched using the selected music folder.",
            lib.remapped
        ));
    }
    Ok(Report {
        message,
        locations,
        desktop_added: Some(result.added_ids),
    })
}

impl App {
    // Compare this value only on the same UI connection. An error can follow
    // a successful commit, including a media scan failure or worker panic.
    fn import_data_version(&self) -> rusqlite::Result<i64> {
        self.db
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))
    }

    pub(super) fn import_edits_held(&mut self) -> bool {
        self.import_refresh_required && self.track_edit_blocked()
    }

    /// The worker can have committed while still checking media. A cached
    /// full-row save would silently overwrite the newly imported fields even
    /// though SQLite is already accepting writes again.
    pub(crate) fn track_edit_blocked(&mut self) -> bool {
        let message = if self.import_refresh_required {
            "Track changes were not saved. Reload or reopen the imported library before editing."
        } else if self.rb_job.is_some() {
            "Track changes were not saved. Wait for the collection import to finish and try again."
        } else {
            return false;
        };
        let now = std::time::Instant::now();
        if !self
            .toasts
            .iter()
            .any(|t| t.error && t.text == message && t.until > now)
        {
            self.toast_err(message);
        }
        true
    }

    /// A few controls optimistically change the visible row before saving.
    /// Restore its persisted fields without creating an Undo entry or losing
    /// transient state that only exists on the display thread.
    pub(super) fn restore_unsaved_track(&mut self, id: i64) {
        match self.db.track_checked(id) {
            Ok(Some(mut saved)) => {
                if let Some(row) = self.track_mut(id) {
                    saved.missing = row.missing;
                    if row.analyzed == 3 {
                        saved.analyzed = 3;
                    }
                    *row = saved;
                }
            }
            Ok(None) => {}
            Err(e) => self.toast_err(format!("Could not reload the saved track. {e}")),
        }
        self.list_dirty = true;
    }

    /// Source files are only copied. All writes target the already-open private library.
    pub fn start_rekordbox_sync(
        &mut self,
        source: crate::rbimport::discovery::Candidate,
        mapping: Option<crate::rbimport::media::MediaMapping>,
    ) {
        let label = crate::ui_sync::display_library_path(&source.dir.join("master.db"));
        let dest = crate::db::data_dir().join("rekordbox-copy");
        self.start_collection_import(Some(label), move |db, path| {
            let lib =
                crate::rbimport::load_selected_into(&source, &dest, mapping.as_ref(), Some(path))?;
            merge_desktop(db, lib)
        });
    }

    pub fn import_xml(&mut self, path: &Path) {
        let path = path.to_owned();
        self.start_collection_import(None, move |db, _| import_xml(db, &path));
    }

    fn import_target(&self) -> Result<PathBuf> {
        ensure!(
            self.can_review_library_sync()
                && self.importing.is_none()
                && self.library_write_pause.is_none()
                && !self.has_pending_library_edits()
                && !self
                    .dialogs
                    .library_sync_review
                    .as_ref()
                    .is_some_and(|r| r.status().is_some()),
            "Wait for the current library operation to finish before importing."
        );
        let conn = &self.db.conn;
        let query_only: bool = conn.query_row("PRAGMA query_only", [], |r| r.get(0))?;
        ensure!(
            !query_only && !conn.is_readonly("main")? && conn.is_autocommit(),
            "The active library is read-only or busy. Reopen it before importing."
        );
        Ok(PathBuf::from(
            conn.path()
                .filter(|s| !s.is_empty())
                .context("A saved recordbox library is required for collection import")?,
        ))
    }

    fn start_collection_import(
        &mut self,
        desktop_source: Option<String>,
        task: impl FnOnce(&Db, &Path) -> Result<Report> + Send + 'static,
    ) {
        if crate::prefs_bridge::import_protected(self) {
            return;
        }
        let path = match self.import_target() {
            Ok(path) => path,
            Err(e) => return self.toast_err(format!("Could not start import. {e:#}")),
        };
        let data_version = match self.import_data_version() {
            Ok(version) => version,
            Err(e) => {
                return self.toast_err(format!("Could not check the library before import. {e}"))
            }
        };
        // Pause analysis and pending edit retry clocks before giving the worker
        // a chance to acquire a write lock. Never block playback on that lock.
        if let Err(e) = self.set_library_writer(true, std::time::Instant::now()) {
            return self.toast_err(format!("Could not prepare the library for import. {e}"));
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = self.ctx.clone();
        let worker = std::thread::Builder::new().name("rb-library-sync".into()).spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<_> {
                let db = Db::open_import_worker(&path)?;
                let report = task(&db, &path)?;
                let media = scan_media(&db).context("Import saved, but the library could not be read. Reopen the library to see the changes")?;
                Ok((report, media))
            })).unwrap_or_else(|_| Err(anyhow::anyhow!(
                "The import worker stopped unexpectedly. Reopen the library to check its contents before retrying."
            )));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        if let Err(error) = worker {
            self.refresh_library_writer();
            return self.toast_err(format!("Could not start collection import. {error}"));
        }
        if let Some(label) = &desktop_source {
            self.rb_import_report = Some(format!("Reading {label} …"));
        }
        self.rb_job = Some(DesktopImport {
            data_version,
            desktop_source,
            result: rx,
        });
    }

    pub fn poll_rekordbox_sync(&mut self) {
        let Some(job) = &self.rb_job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "The import stopped. Reopen the library to check its contents before retrying."
            )),
        };
        let source = job.desktop_source.clone();
        // A confirmed rollback leaves working Undo history intact. After a
        // commit old whole-row and cue snapshots could undo the import itself.
        if result.is_ok() || self.import_data_version().ok() != Some(job.data_version) {
            self.import_refresh_required = true;
            // A stale drag would also prevent queued cue edits from draining.
            for deck in std::iter::once(&mut self.deck).chain(&mut self.px.parked) {
                if let Some((_, before, _)) = deck.cue_drag.take() {
                    deck.cues = before;
                }
                deck.editing_comment = None;
            }
            self.undo.clear();
            self.redo.clear();
        }
        self.rb_job = None;
        self.refresh_library_writer();
        match result.and_then(|(report, media)| self.finish_import(report, &media)) {
            Ok(report) => {
                if let Some(label) = source {
                    self.rb_import_report =
                        Some(format!("{label}\n{}{}", report.message, report.locations));
                }
                self.toast(report.message);
            }
            Err(error) => {
                let error = if self.import_refresh_required {
                    error.context("The library changed. Reload or reopen it before editing")
                } else {
                    error
                };
                if let Some(label) = source {
                    self.rb_import_report = Some(format!("{label}\n{error:#}"));
                    self.toast_err(format!("Desktop import: {error:#}"));
                } else {
                    self.toast_err(format!("XML import: {error:#}"));
                }
            }
        }
    }

    /// Stage all reads first. Cue IDs are reused on replacement, including
    /// across tracks. Refresh every loaded deck and every failed-load backup.
    pub(super) fn refresh_import_decks(&mut self) -> Result<()> {
        let mut snapshots = HashMap::new();
        let backups = self
            .deck_backup
            .iter()
            .chain(self.px.parked_backup.iter().flatten());
        for id in (0..4)
            .filter_map(|n| self.deck_of(n).track)
            .chain(backups.filter_map(|(deck, _, _)| deck.track))
        {
            if let std::collections::hash_map::Entry::Vacant(entry) = snapshots.entry(id) {
                let cues = self.db.cues(id).context("Could not read imported cues")?;
                let grid = self
                    .db
                    .grid_checked(id)
                    .context("Could not read the imported grid")?;
                entry.insert((cues, grid));
            }
        }
        let refresh = |deck: &mut Deck| -> Option<crate::model::BeatGrid> {
            let id = deck.track?;
            let (cues, grid) = snapshots.get(&id)?;
            // Cancel gestures against row IDs that may now name another cue.
            deck.cue_drag = None;
            deck.editing_comment = None;
            deck.cues.clone_from(cues);
            deck.grid_undo.clear();
            deck.grid_redo.clear();
            grid.clone()
        };
        for n in 0..4 {
            if let Some(grid) = refresh(self.deck_of_mut(n)) {
                self.with_deck(n, |app| app.set_deck_grid(grid, false));
            }
        }
        for (deck, _, _) in self
            .deck_backup
            .iter_mut()
            .chain(self.px.parked_backup.iter_mut().flatten())
        {
            if let Some(grid) = refresh(deck) {
                let duration = deck.duration;
                if Self::assign_deck_grid(deck, grid, duration) {
                    deck.phrases = None;
                    deck.phrase_job = None;
                }
            }
        }
        Ok(())
    }

    fn finish_import(&mut self, mut report: Report, media: &Media) -> Result<Report> {
        ensure!(self.reload_with_media(Some(media)),
            "The import was saved to recordbox, but the collection view could not be refreshed. Reopen the library to see the saved changes.");
        if self.prefs.auto_analysis {
            let todo: Vec<_> = match report.desktop_added.take() {
                Some(ids) => ids
                    .into_iter()
                    .filter(|id| {
                        self.index.get(id).is_some_and(|&i| {
                            self.tracks[i].analyzed == 0 && !self.tracks[i].missing
                        })
                    })
                    .collect(),
                None => self
                    .tracks
                    .iter()
                    .filter(|t| t.analyzed == 0 && !t.missing)
                    .map(|t| t.id)
                    .collect(),
            };
            if !todo.is_empty() {
                self.analyze(&todo, false);
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::super::hot_cue_persistence_tests::isolated;
    use super::*;
    use std::time::{Duration, Instant};

    fn complete(app: &mut App) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(app.rb_job.is_some());
        while app.rb_job.is_some() {
            ensure!(Instant::now() < deadline, "import worker timed out");
            app.poll_rekordbox_sync();
            std::thread::yield_now();
        }
        assert!(app.library_write_pause.is_none());
        Ok(())
    }

    #[test]
    fn writer_failure_releases_the_ui_and_the_next_import_can_commit() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::writer_failure_releases_the_ui_and_the_next_import_can_commit"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                app.prefs.auto_analysis = false;
                app.db.conn.busy_timeout(Duration::from_millis(432))?;
                let worker_name = Some("fixture".to_owned());
                let ui = std::thread::current().id();
                let (started, ready) = crossbeam_channel::bounded(1);
                let (resume, wait) = crossbeam_channel::bounded(1);
                app.start_collection_import(worker_name.clone(), move |db, _| {
                    assert_ne!(ui, std::thread::current().id());
                    let tx = db.conn.unchecked_transaction()?;
                    tx.execute(
                        "INSERT INTO settings(key,value) VALUES('worker_test','uncommitted')",
                        [],
                    )?;
                    started.send(())?;
                    wait.recv_timeout(Duration::from_secs(10))?;
                    panic!("injected failure during import");
                });
                ready.recv_timeout(Duration::from_secs(10))?;
                assert!(app.library_write_pause.is_some());
                assert!(!app.can_review_library_sync());
                assert_eq!(app.db.setting_checked("worker_test")?, None);
                app.import_xml(&dir.join("second.xml"));
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("Wait")));
                app.refresh_library_writer();
                assert!(app.library_write_pause.is_some());
                resume.send(())?;
                complete(&mut app)?;
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("stopped unexpectedly")));
                assert!(app
                    .rb_import_report
                    .as_deref()
                    .is_some_and(|s| s.contains("stopped unexpectedly")));
                assert_eq!(app.db.setting_checked("worker_test")?, None);
                assert!(!app.import_refresh_required);
                assert_eq!(
                    app.db
                        .conn
                        .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0))?,
                    432
                );

                let audio = dir.join("import.wav");
                std::fs::write(&audio, b"fixture")?;
                let path = audio.to_string_lossy().into_owned();
                let imported = path.clone();
                app.start_collection_import(worker_name, move |db, _| {
                    let id = db.insert_track(&crate::model::Track {
                        path: imported,
                        ..Default::default()
                    })?;
                    Ok(Report {
                        message: "Imported fixture".into(),
                        locations: String::new(),
                        desktop_added: Some(vec![id]),
                    })
                });
                complete(&mut app)?;
                let id = app
                    .db
                    .track_by_path_checked(&path)?
                    .context("missing imported track")?;
                assert!(app.track(id).is_some_and(|t| !t.missing));
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| !t.error && t.text == "Imported fixture"));
                assert_eq!(
                    app.rb_import_report.as_deref(),
                    Some("fixture\nImported fixture")
                );

                app.db.conn.execute_batch("PRAGMA query_only=ON;")?;
                app.import_xml(&dir.join("read-only.xml"));
                assert!(app.rb_job.is_none() && app.library_write_pause.is_none());
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("read-only")));
                app.db.conn.execute_batch("PRAGMA query_only=OFF;")?;
                Ok(())
            },
        )
    }

    #[test]
    fn stale_row_edits_cannot_overwrite_a_commit_before_import_refresh() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::stale_row_edits_cannot_overwrite_a_commit_before_import_refresh"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                app.prefs.auto_analysis = false;
                let id = app.db.insert_track(&crate::model::Track {
                    path: dir.join("missing.wav").to_string_lossy().into_owned(),
                    title: "Before import".into(),
                    ..Default::default()
                })?;
                assert!(app.reload_all());
                let undo = app.undo_len();
                let (signal, ready) = crossbeam_channel::bounded(1);
                let (resume, wait) = crossbeam_channel::bounded(1);
                app.start_collection_import(Some("fixture".into()), move |db, _| {
                    let tx = db.conn.unchecked_transaction()?;
                    tx.execute("UPDATE tracks SET title='Imported title' WHERE id=?1", [id])?;
                    signal.send(())?;
                    wait.recv_timeout(Duration::from_secs(10))?;
                    tx.commit()?;
                    signal.send(())?;
                    wait.recv_timeout(Duration::from_secs(10))?;
                    Ok(Report {
                        message: "Saved".into(),
                        locations: String::new(),
                        desktop_added: Some(vec![]),
                    })
                });

                // While SQLite is locked the UI still sees the previous snapshot.
                ready.recv_timeout(Duration::from_secs(10))?;
                app.track_mut(id).unwrap().grid_locked = true;
                app.save_track(id);
                assert!(!app.track(id).unwrap().grid_locked);
                assert!(app.track(id).unwrap().missing);
                assert_eq!(app.undo_len(), undo);
                resume.send(())?;

                // The writer has committed but the display is still stale. A
                // whole-row UPDATE would now succeed and erase the imported title.
                ready.recv_timeout(Duration::from_secs(10))?;
                assert_eq!(app.track(id).unwrap().title, "Before import");
                app.track_mut(id).unwrap().grid_locked = true;
                app.save_track(id);
                assert_eq!(app.track(id).unwrap().title, "Imported title");
                assert!(!app.track(id).unwrap().grid_locked);
                app.track_mut(id).unwrap().comment = "stale".into();
                app.save_track_quiet(id);
                assert!(app.track(id).unwrap().comment.is_empty());
                let original_grid = app.deck.grid.clone();
                app.set_deck_grid(crate::model::BeatGrid::constant(0.0, 128.0, 1), true);
                assert_eq!(app.deck.grid, original_grid);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("not saved")));
                assert_eq!(app.undo_len(), undo);
                let saved = app.db.track_checked(id)?.unwrap();
                assert_eq!(saved.title, "Imported title");
                assert!(!saved.grid_locked && saved.comment.is_empty());
                resume.send(())?;
                complete(&mut app)?;
                app.track_mut(id).unwrap().grid_locked = true;
                app.save_track(id);
                assert!(app.db.track_checked(id)?.unwrap().grid_locked);
                assert_eq!(app.undo_len(), undo + 1);
                Ok(())
            },
        )
    }

    #[test]
    fn post_commit_failure_holds_stale_edits_until_full_reload() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::post_commit_failure_holds_stale_edits_until_full_reload"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                app.prefs.auto_analysis = false;
                let id = app.db.insert_track(&crate::model::Track {
                    path: dir.join("original.wav").to_string_lossy().into_owned(),
                    title: "Old title".into(),
                    ..Default::default()
                })?;
                assert!(app.reload_all());
                app.start_collection_import(None, move |db, _| {
                    db.conn
                        .execute("UPDATE tracks SET title='Imported' WHERE id=?1", [id])?;
                    anyhow::bail!("simulated failure after commit")
                });
                complete(&mut app)?;
                assert!(app.import_refresh_required);
                assert_eq!(app.track(id).unwrap().title, "Old title");
                app.track_mut(id).unwrap().grid_locked = true;
                app.save_track(id);
                let saved = app.db.track_checked(id)?.unwrap();
                assert_eq!(saved.title, "Imported");
                assert!(!saved.grid_locked);
                assert!(!app.can_review_library_sync());

                // A failed deck read must not unlock the otherwise refreshed list.
                app.deck_of_mut(1).track = Some(id);
                app.db.conn.execute(
                    "INSERT OR REPLACE INTO grids(track_id,json) VALUES(?1,'{')",
                    [id],
                )?;
                assert!(!app.reload_all());
                app.track_mut(id).unwrap().title = "Stale".into();
                app.save_track_quiet(id);
                assert_eq!(app.db.track_checked(id)?.unwrap().title, "Imported");
                app.db
                    .save_grid(id, &crate::model::BeatGrid::constant(0.25, 125.0, 1))?;
                assert!(app.reload_all());
                assert!(app.can_review_library_sync());
                app.track_mut(id).unwrap().grid_locked = true;
                app.save_track(id);
                let reopened = Db::open_import_worker(Path::new(app.db.conn.path().unwrap()))?;
                let current = reopened.track_checked(id)?.unwrap();
                assert!(current.grid_locked);
                assert_eq!(current.title, "Imported");
                Ok(())
            },
        )
    }

    #[test]
    fn import_refreshes_parked_decks_and_backups_before_undo_or_cue_edits() -> Result<()> {
        use crate::model::{BeatGrid, Cue, CueKind, Track};
        isolated(
            concat!(
                module_path!(),
                "::import_refreshes_parked_decks_and_backups_before_undo_or_cue_edits"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                app.prefs.auto_analysis = false;
                let insert = |file: &str| {
                    app.db.insert_track(&Track {
                        path: dir.join(file).to_string_lossy().into_owned(),
                        duration: 60.0,
                        ..Default::default()
                    })
                };
                let b = insert("b.wav")?;
                let c = insert("c.wav")?;
                let memory = |start| Cue {
                    id: 0,
                    track_id: 0,
                    kind: CueKind::Memory,
                    slot: -1,
                    start,
                    end: None,
                    color: 0,
                    comment: String::new(),
                    active_loop: false,
                };
                app.db.replace_cues(b, &[memory(1.0), memory(2.0)])?;
                assert!(app.reload_all());
                let old = app.db.cues(b)?;
                let stale_id = old[1].id;
                let old_grid = BeatGrid::constant(0.0, 120.0, 1);
                let parked = app.deck_of_mut(1);
                parked.track = Some(b);
                parked.cues = old.clone();
                parked.cue_drag = Some((stale_id, old, 0.0));
                parked.grid_undo.push(old_grid.clone());
                parked.grid_redo.push(old_grid);
                let backup = Deck {
                    track: Some(c),
                    duration: 60.0,
                    ..Default::default()
                };
                app.px.parked_backup[1] = Some((backup, 0.0, 1.0));
                app.track_mut(b).unwrap().comment = "Before".into();
                app.save_track(b);
                app.track_mut(b).unwrap().comment = "Second edit".into();
                app.save_track(b);
                app.undo_edit();
                assert!(!app.undo.is_empty() && !app.redo.is_empty());
                let imported = BeatGrid::constant(0.25, 126.0, 3);
                let grid = imported.clone();
                app.start_collection_import(None, move |db, _| {
                    let tx = db.conn.unchecked_transaction()?;
                    db.conn
                        .execute("UPDATE tracks SET title='Imported' WHERE id=?1", [b])?;
                    db.replace_cues(b, &[memory(4.0)])?;
                    db.replace_cues(c, &[memory(7.0)])?;
                    db.save_grid(b, &grid)?;
                    db.save_grid(c, &grid)?;
                    tx.commit()?;
                    Ok(Report {
                        message: "Imported".into(),
                        locations: String::new(),
                        desktop_added: None,
                    })
                });
                complete(&mut app)?;
                assert!(!app.import_refresh_required);
                assert!(app.undo.is_empty() && app.redo.is_empty());
                app.undo_edit();
                app.redo_edit();
                assert_eq!(app.db.track_checked(b)?.unwrap().title, "Imported");
                let c_cues = app.db.cues(c)?;
                assert_eq!(c_cues[0].id, stale_id);
                let backup = &app.px.parked_backup[1].as_ref().unwrap().0;
                assert_eq!(backup.cues, c_cues);
                assert_eq!(backup.grid, imported);
                app.activate_deck(1);
                assert!(app.deck.cue_drag.is_none());
                assert!(app.deck.grid_undo.is_empty() && app.deck.grid_redo.is_empty());
                assert_eq!(app.deck.grid, imported);
                assert_eq!(app.deck.cues, app.db.cues(b)?);
                app.delete_cue(stale_id);
                assert_eq!(app.db.cues(c)?, c_cues);
                Ok(())
            },
        )
    }

    #[test]
    fn worker_never_creates_or_migrates_a_library_and_preserves_connection_guards() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("worker.db");
        assert!(Db::open_import_worker(&path).is_err());
        assert!(!path.exists());
        let app_db = Db::open(&path)?;
        let worker = Db::open_import_worker(&path)?;
        assert!(worker
            .conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?);
        assert_eq!(
            worker
                .conn
                .query_row("PRAGMA journal_size_limit", [], |r| r.get::<_, i64>(0))?,
            crate::db::WAL_SIZE_LIMIT
        );
        assert_eq!(
            worker
                .conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))?,
            0
        );
        drop(worker);
        app_db.conn.execute_batch("PRAGMA user_version=2;")?;
        assert!(Db::open_import_worker(&path).is_err());
        assert_eq!(
            app_db
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            2
        );
        Ok(())
    }
}
