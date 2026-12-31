//! Review a local collection before moving selected references to Removed Tracks.
use super::{aliases, review_path_cancellable, store, Candidate, Report, Row};
use crate::app::App;
use crate::theme::CAUTION_TX;
use crate::ui_kit::{self as kit, btn};
use crossbeam_channel::{Receiver, TryRecvError};
use eframe::egui::{self, Context, Ui};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

enum Outcome {
    Scan(Report),
    Applied(PathBuf),
    Aliases(aliases::Review),
    Merged(PathBuf, Vec<aliases::Merged>),
}

enum Phase {
    Start,
    Working {
        applying: bool,
        result: Receiver<anyhow::Result<Outcome>>,
    },
    Browse,
    Confirm,
    Done(PathBuf),
    Aliases,
    MergeConfirm,
    Merged(PathBuf, usize),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Candidates,
    Protected,
}

pub struct Review {
    library: PathBuf,
    scope: Option<BTreeSet<i64>>,
    phase: Phase,
    report: Option<Arc<Report>>,
    aliases: Option<aliases::Review>,
    page: usize,
    os_summary: String,
    cancel_scan: Arc<AtomicBool>,
    visible: Vec<usize>,
    selected: BTreeSet<usize>,
    keepers: BTreeMap<i64, usize>,
    filter: Filter,
    volume: Option<usize>,
    compare: bool,
    confirmed_local: bool,
    confirmation: String,
}

pub fn open(app: &mut App, scope: Option<BTreeSet<i64>>) {
    if app.ext.cleanup.is_some() {
        return;
    }
    let Some(path) = app.db.conn.path().filter(|path| !path.is_empty()) else {
        return app.toast_err("Open a local recordbox library before reviewing cleanup.");
    };
    app.ext.cleanup = Some(Review {
        library: PathBuf::from(path),
        scope,
        phase: Phase::Start,
        report: None,
        aliases: None,
        page: 0,
        os_summary: String::new(),
        cancel_scan: Arc::new(AtomicBool::new(false)),
        visible: Vec::new(),
        selected: BTreeSet::new(),
        keepers: BTreeMap::new(),
        filter: Filter::All,
        volume: None,
        compare: false,
        confirmed_local: false,
        confirmation: String::new(),
    });
}

impl Review {
    fn work(
        &mut self,
        ctx: &Context,
        applying: bool,
        task: impl FnOnce() -> anyhow::Result<Outcome> + Send + 'static,
    ) {
        let (tx, result) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        self.phase = match std::thread::Builder::new()
            .name("collection-cleanup".into())
            .spawn(move || {
                let _ = tx.send(task());
                ctx.request_repaint();
            }) {
            Ok(_) => Phase::Working { applying, result },
            Err(e) => Phase::Failed(format!("Could not start the cleanup worker. {e}")),
        };
    }

    fn scan(&mut self, ctx: &Context, compare: bool) {
        self.selected.clear();
        self.clear_confirmation();
        self.volume = None;
        self.compare = compare;
        self.report = None;
        self.aliases = None;
        self.visible.clear();
        let path = self.library.clone();
        let cancel = Arc::clone(&self.cancel_scan);
        cancel.store(false, Ordering::Relaxed);
        self.work(ctx, false, move || {
            review_path_cancellable(&path, compare, &cancel).map(Outcome::Scan)
        });
    }

    fn clear_confirmation(&mut self) {
        self.confirmed_local = false;
        self.confirmation.clear();
        self.keepers.clear();
    }

    fn poll(&mut self, app: &mut App) {
        let Phase::Working { result, .. } = &self.phase else {
            return;
        };
        let done = match result.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "The cleanup worker stopped. Scan the library again."
            )),
        };
        self.phase = match done {
            Ok(Outcome::Scan(report)) => {
                self.os_summary = ["Windows", "macOS", "Unclassified"]
                    .map(|os| {
                        let count: usize = report
                            .volumes
                            .iter()
                            .filter(|v| v.os == os)
                            .map(|v| v.total)
                            .sum();
                        format!("{os} {count}")
                    })
                    .join(" · ");
                self.report = Some(Arc::new(report));
                self.refilter();
                Phase::Browse
            }
            Ok(Outcome::Aliases(aliases)) => {
                self.aliases = Some(aliases);
                self.page = 0;
                Phase::Aliases
            }
            Ok(Outcome::Applied(backup)) => {
                let report = self.report.as_ref().expect("applied reviewed selection");
                let removed = self.selected.iter().map(|i| report.rows[*i].id).collect();
                Self::remove_references(app, &removed);
                Phase::Done(backup)
            }
            Ok(Outcome::Merged(backup, changes)) => {
                let removed: BTreeSet<i64> = changes
                    .iter()
                    .flat_map(|c| c.removed.iter().copied())
                    .collect();
                // A pre-merge Undo could overwrite the transferred cues or
                // put a keeper back at its old, invalid XML spelling.
                let mut affected: BTreeSet<i64> = changes.iter().map(|c| c.track.id).collect();
                affected.extend(removed.iter().copied());
                retain_unaffected(&mut app.undo, &affected);
                retain_unaffected(&mut app.redo, &affected);
                for change in changes {
                    let id = change.track.id;
                    retarget_tags(
                        &mut app.ext.tag_list,
                        &mut app.ext.tag_set,
                        &change.removed,
                        id,
                    );
                    if let Some(t) = app.track_mut(id) {
                        *t = change.track;
                    }
                    app.cue_counts.insert(id, change.counts);
                    app.hot_positions.insert(id, change.hot);
                    app.track_tags.insert(id, change.tags);
                    app.match_audio.get_mut().remove(&id);
                }
                app.ext.panel_cache = [None, None];
                app.ext.mix_plan = None;
                app.ext.missing_sel.retain(|id| !affected.contains(id));
                Self::remove_references(app, &removed);
                Phase::Merged(backup, removed.len())
            }
            Err(e) => Phase::Failed(format!("{e:#}")),
        };
    }

    fn remove_references(app: &mut App, removed: &BTreeSet<i64>) {
        // Reloading the entire library here would stat every file and could start
        // unrelated analyses on changed audio. Only these references moved.
        app.tracks.retain(|t| !removed.contains(&t.id));
        app.index = app
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, i))
            .collect();
        app.invalidate_track_metadata();
        app.selected.retain(|id| !removed.contains(id));
        app.sub_sel.retain(|id| !removed.contains(id));
        app.previews.retain(|id, _| !removed.contains(id));
        app.match_audio
            .get_mut()
            .retain(|id, _| !removed.contains(id));
        app.cue_counts.retain(|id, _| !removed.contains(id));
        app.hot_positions.retain(|id, _| !removed.contains(id));
        app.track_tags.retain(|id, _| !removed.contains(id));
        app.list_dirty = true;
    }

    fn refilter(&mut self) {
        let Some(report) = &self.report else { return };
        let volume = self.volume.map(|i| &report.volumes[i]);
        self.visible = report
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let in_volume = volume.is_none_or(|v| v.os == row.os && v.volume == row.volume);
                let in_scope = self.scope.as_ref().is_none_or(|ids| ids.contains(&row.id));
                let matches = match self.filter {
                    Filter::All => true,
                    Filter::Candidates => row.candidate.is_some(),
                    Filter::Protected => row.protected(),
                };
                (in_volume && in_scope && matches).then_some(i)
            })
            .collect();
    }

    fn toggle_volume(&mut self, i: usize) {
        self.volume = (self.volume != Some(i)).then_some(i);
        self.refilter();
    }

    fn browse(&mut self, ui: &mut Ui) {
        let report = Arc::clone(self.report.as_ref().expect("completed scan"));
        if !report.can_apply {
            let warning = if cfg!(target_os = "linux") {
                "Review only on Linux, including mounted Windows and macOS volumes. Use the computer that owns the Music folder to apply a cleanup."
            } else {
                "Review only on this system. Cleanup requires a verified local Windows or macOS Music folder."
            };
            ui.colored_label(CAUTION_TX, warning);
        }
        ui.label(format!(
            "{} collection references · {}",
            report.rows.len(),
            self.os_summary
        ));
        if ui.available_width() < 525.0 {
            for (i, v) in report.volumes.iter().enumerate() {
                if ui
                    .selectable_label(self.volume == Some(i), format!("{} · {}", v.os, v.volume))
                    .clicked()
                {
                    self.toggle_volume(i);
                }
                ui.small(format!(
                    "Total {} · Present {} · Missing¹ {} · Protected {} · Eligible {}",
                    v.total, v.present, v.missing, v.protected, v.candidates
                ));
            }
        } else {
            egui::Grid::new("cleanup_counts")
                .striped(true)
                .show(ui, |ui| {
                    for label in [
                        "Path origin",
                        "Drive / volume",
                        "Total",
                        "Present",
                        "Missing¹",
                        "Protected",
                        "Eligible",
                    ] {
                        ui.strong(label);
                    }
                    ui.end_row();
                    for (i, v) in report.volumes.iter().enumerate() {
                        ui.label(v.os);
                        if ui
                            .selectable_label(self.volume == Some(i), &v.volume)
                            .on_hover_text("Filter tracks to this volume")
                            .clicked()
                        {
                            self.toggle_volume(i);
                        }
                        for n in [v.total, v.present, v.missing, v.protected, v.candidates] {
                            ui.label(n.to_string());
                        }
                        ui.end_row();
                    }
                });
        }
        ui.small("¹ Missing means a file was absent under a verified local parent. Unavailable drives and remote paths stay protected.");
        ui.horizontal_wrapped(|ui| {
            for (status, count) in &report.statuses {
                ui.label(format!("{} · {count}", status.label()));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (filter, name) in [(Filter::All, "All tracks"), (Filter::Candidates, "Eligible"), (Filter::Protected, "Protected")] {
                if ui.selectable_label(self.filter == filter, name).clicked() {
                    self.filter = filter;
                    self.refilter();
                }
            }
            if self.volume.is_some() && ui.add(btn("Show all volumes")).clicked() {
                self.volume = None;
                self.refilter();
            }
            if self.scope.is_some() && ui.add(btn("Show entire collection")).on_hover_text("The track list currently shows only the references chosen in Missing File Manager.").clicked() {
                self.scope = None;
                self.refilter();
            }
            ui.label(format!("{} shown", self.visible.len()));
            if report.can_apply {
                ui.label(format!("{} of {} selected", self.selected.len(), store::MAX_SELECTION));
            }
        });

        // Reserve the list in the dialog's one scroll area, painting only visible rows.
        // The drive table and records then move together on narrow or short screens.
        let step = 37.0 + ui.spacing().item_spacing.y;
        let size = egui::vec2(ui.available_width(), step * self.visible.len() as f32);
        let (_, list) = ui.allocate_space(size);
        let clip = ui.clip_rect().intersect(list);
        if !clip.is_positive() {
            return;
        }
        let first = (((clip.top() - list.top()) / step).floor() as usize).min(self.visible.len());
        let end = (((clip.bottom() - list.top()) / step).ceil() as usize).min(self.visible.len());
        for (offset, &i) in self.visible[first..end].iter().enumerate() {
            let row_top = list.top() + (first + offset) as f32 * step;
            let row_rect = egui::Rect::from_min_size(
                egui::pos2(list.left(), row_top),
                egui::vec2(list.width(), step),
            );
            let row = &report.rows[i];
            let mut on = self.selected.contains(&i);
            ui.scope_builder(
                egui::UiBuilder::new().id_salt(row.id).max_rect(row_rect),
                |ui| {
                    ui.horizontal(|ui| {
                        let enabled = report.can_apply
                            && row.candidate.is_some()
                            && (on || self.selected.len() < store::MAX_SELECTION);
                        if ui.add_enabled(enabled, kit::Check(&mut on)).changed() {
                            if on {
                                self.selected.insert(i);
                            } else {
                                self.selected.remove(&i);
                            }
                        }
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(format!(
                                    "{} · {} · #{}",
                                    row.title,
                                    reason(row),
                                    row.id
                                ))
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(egui::RichText::new(&row.path).small()).truncate(),
                            )
                            .on_hover_text(&row.path);
                        });
                    })
                },
            );
        }
    }

    fn browse_actions(&mut self, ui: &mut Ui) {
        let report = Arc::clone(self.report.as_ref().expect("completed scan"));
        ui.separator();
        if report.can_apply {
            if ui.checkbox(&mut self.compare, "My Music folder stays offline-accessible and outside cloud sync. Allow byte comparison (up to 8 GiB).").changed() && !self.compare && report.compare_bytes {
                self.scan(ui.ctx(), false);
                return;
            }
            if report.compare_bytes {
                ui.label(format!(
                    "Compared {} files · {} bytes read · {} unverified",
                    report.hashed_files, report.hashed_bytes, report.unverified_files
                ));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if report.can_apply && self.scope.is_none() && ui.add(btn("Review path spellings…"))
                .on_hover_text("Check this collection for several paths to the same local Music file. Nothing is merged during the scan.").clicked() {
                self.selected.clear();
                self.clear_confirmation();
                let path = self.library.clone();
                let cancelled = Arc::clone(&self.cancel_scan);
                cancelled.store(false, Ordering::Relaxed);
                self.work(ui.ctx(), false, move || aliases::scan(&path, &cancelled).map(Outcome::Aliases));
            } else if ui.add(btn("Scan references again")).clicked() {
                self.compare = false;
                self.scan(ui.ctx(), false);
            } else if report.can_apply && ui.add_enabled(self.compare, btn("Compare audio bytes…")).on_hover_text("Reads eligible local files with matching sizes, up to 8 GiB per scan. Clears the previous selection.").clicked() {
                self.scan(ui.ctx(), true);
            } else if ui.add_enabled(report.can_apply && !self.selected.is_empty(), btn(format!("Review {} selected…", self.selected.len()))).clicked() {
                self.clear_confirmation();
                let keep: BTreeSet<_> = self.selected.iter().filter_map(|i| match report.rows[*i].candidate {
                    Some(Candidate::Duplicate { keeper }) => Some(keeper),
                    _ => None,
                }).collect();
                if !keep.is_empty() {
                    self.keepers = report.rows.iter().enumerate().filter(|(_, r)| keep.contains(&r.id)).map(|(i, r)| (r.id, i)).collect();
                }
                if self.keepers.len() != keep.len() {
                    self.phase = Phase::Failed("A retained reference could not be found. Scan the collection again.".into());
                    return;
                }
                self.phase = Phase::Confirm;
            }
        });
    }

    fn confirm(&mut self, app: &App, ui: &mut Ui) {
        let report = Arc::clone(self.report.as_ref().expect("reviewed scan"));
        let count = self.selected.len();
        ui.colored_label(
            CAUTION_TX,
            format!("Move {count} collection reference(s) to Removed Tracks?"),
        );
        let duplicates = self
            .selected
            .iter()
            .filter(|i| {
                matches!(
                    report.rows[**i].candidate,
                    Some(Candidate::Duplicate { .. })
                )
            })
            .count();
        ui.label(format!("Selected · {} verified missing · {duplicates} exact duplicates. {} of {} references will remain.", count - duplicates, report.rows.len() - count, report.rows.len()));
        chosen_paths(ui, &report, &self.selected, &self.keepers);
        ui.label("Recordbox rechecks the selected references and verifies a recovery backup before moving them. Music files, USB exports and the AlphaTheta library stay in place.");
        if let Some(parent) = self.library.parent() {
            ui.label(format!(
                "Backup folder · {}",
                parent.join("cleanup-backups").display()
            ));
        }
        ui.label("For 30 days, right-click All in Collection and choose Restore Removed Tracks. To restore the backup, open Preferences → Advanced → Database → Restore Library.");
        ui.checkbox(&mut self.confirmed_local, "I verified these tracks were imported on this computer from this Music folder. The folder is always local and outside every sync service.");
        let phrase = format!("MOVE {count}");
        ui.label(format!("Type {phrase} to confirm."));
        ui.text_edit_singleline(&mut self.confirmation);
        let busy = app.db.conn.path().map(std::path::Path::new) != Some(self.library.as_path())
            || busy(app, &report, &self.selected);
        if busy {
            ui.label("Close this review, finish library jobs and unload any selected tracks from decks or preview, then scan again.");
        }
        if app.prefs.rb.library_protection {
            ui.label("Library Protection is enabled. Cleanup is read-only.");
        }
        ui.horizontal(|ui| {
            if ui.add(btn("Back to review")).clicked() {
                self.clear_confirmation();
                self.phase = Phase::Browse;
            } else if ui
                .add_enabled(
                    !busy
                        && !app.prefs.rb.library_protection
                        && report.can_apply
                        && count > 0
                        && count <= store::MAX_SELECTION
                        && self.confirmed_local
                        && self.confirmation == phrase,
                    btn("Move reviewed references"),
                )
                .clicked()
            {
                let ids = self.selected.iter().map(|i| report.rows[*i].id).collect();
                let path = self.library.clone();
                let confirmation = self.confirmation.clone();
                let confirmed_local = self.confirmed_local;
                self.work(ui.ctx(), true, move || {
                    store::apply(&path, &report, &ids, confirmed_local, &confirmation)
                        .map(Outcome::Applied)
                });
            }
        });
    }
}

/// Paint the entire reviewed batch in the enclosing confirmation scroll area.
pub(super) fn chosen_paths(
    ui: &mut Ui,
    report: &Report,
    selected: &BTreeSet<usize>,
    keepers: &BTreeMap<i64, usize>,
) {
    for &i in selected {
        let row = &report.rows[i];
        ui.label(format!("#{} · {} · {}", row.id, row.title, reason(row)));
        ui.add(
            egui::Label::new(egui::RichText::new(&row.path).small())
                .selectable(true)
                .wrap(),
        );
        if let Some(Candidate::Duplicate { keeper }) = row.candidate {
            let retained = &report.rows[keepers[&keeper]];
            ui.add(
                egui::Label::new(format!(
                    "Keep #{} · {} · {}",
                    retained.id, retained.title, retained.path
                ))
                .selectable(true)
                .wrap(),
            );
        }
    }
}

pub(super) fn retarget_tags(
    list: &mut Vec<i64>,
    set: &mut std::collections::HashSet<i64>,
    removed: &[i64],
    keep: i64,
) {
    for old in removed {
        if set.remove(old) {
            if set.insert(keep) {
                if let Some(tag) = list.iter_mut().find(|id| **id == *old) {
                    *tag = keep;
                }
            } else {
                list.retain(|id| id != old);
            }
        }
    }
}

pub(super) fn retain_unaffected(edits: &mut Vec<crate::app::Edit>, affected: &BTreeSet<i64>) {
    use crate::app::Edit;
    edits.retain(|edit| {
        let id = match edit {
            Edit::Cues { track, .. } | Edit::Grid { track, .. } | Edit::Phrases { track, .. } => {
                *track
            }
            Edit::Track { before } => before.id,
        };
        !affected.contains(&id)
    });
}

fn reason(row: &Row) -> String {
    match &row.candidate {
        Some(Candidate::Duplicate { keeper }) => format!("{} · keep #{keeper}", row.explanation()),
        _ if row.protected() && row.explanation() != row.status.label() => {
            format!("{} · {}", row.status.label(), row.explanation())
        }
        _ => row.explanation().to_owned(),
    }
}

fn busy(app: &App, report: &Report, selected: &BTreeSet<usize>) -> bool {
    busy_ids(app, |id| selected.iter().any(|&i| report.rows[i].id == id))
}

fn busy_ids(app: &App, selected: impl Fn(i64) -> bool) -> bool {
    let selected_track = |id: Option<i64>| id.is_some_and(&selected);
    app.has_pending_library_edits()
        || app.importing.is_some()
        || app.rb_job.is_some()
        || app.dialogs.library_sync_review.is_some()
        || app.analysis_total > 0
        || app.export_job.is_some()
        || app.key_job.is_some()
        || app.device_ui.import.is_some()
        || app.relocate_rx.is_some()
        || app.dialogs.ext.backup_job.is_some()
        || app.dialogs.ext.restore_ask.is_some()
        || (0..4).any(|d| selected_track(app.deck_of(d).track))
        || selected_track(app.ext.preview.state.lock().track)
}

pub(crate) fn applying(app: &App) -> bool {
    matches!(
        app.ext.cleanup.as_ref().map(|review| &review.phase),
        Some(Phase::Working { applying: true, .. })
    )
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut review) = app.ext.cleanup.take() else {
        return;
    };
    if matches!(review.phase, Phase::Start) {
        review.scan(ctx, false);
    }
    review.poll(app);
    let applying = matches!(review.phase, Phase::Working { applying: true, .. });
    let mut locations = false;
    let response = egui::Modal::new("collection_cleanup".into()).frame(kit::dialog_frame(ctx)).show(ctx, |ui| {
        kit::apply_style(ui);
        let zoom = ui.make_persistent_id("cleanup_zoom");
        let expanded = ui.data(|d| d.get_temp::<bool>(zoom).unwrap_or(false));
        let available = ctx.screen_rect().size() - egui::vec2(50.0, 0.0);
        ui.set_width(if expanded { available.x.max(1.0) } else { available.x.clamp(1.0, 740.0) });
        ui.horizontal_wrapped(|ui| {
            let (button, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
            if kit::expand_button(ui, button.center(), expanded, true) {
                ui.data_mut(|d| d.insert_temp(zoom, !expanded));
                ctx.request_repaint();
            }
            ui.heading("Review collection cleanup");
        });
        let browsing = matches!(review.phase, Phase::Browse);
        let confirming = matches!(review.phase, Phase::Confirm | Phase::Aliases | Phase::MergeConfirm);
        let footer = if browsing && review.report.as_ref().is_some_and(|r| r.can_apply) { 235.0 } else { 145.0 };
        let body_height = (available.y - footer).max(60.0);
        let body_height = if expanded { body_height } else { body_height.min(650.0) };
        // Give the area its final viewport immediately when the asynchronous scan returns.
        let min_height = if browsing || confirming { body_height } else { 60.0 };
        egui::ScrollArea::vertical().id_salt(("cleanup_body", confirming)).max_height(body_height).min_scrolled_height(min_height).show(ui, |ui| {
            ui.label(format!("Active recordbox library · {}", review.library.display()));
            match &review.phase {
                Phase::Start => {}
                Phase::Working { applying, .. } => {
                    ui.spinner();
                    ui.label(if *applying { "Rechecking references, verifying the backup and moving reviewed records…" } else { "Checking collection references…" });
                    if !*applying && ui.add_enabled(!review.cancel_scan.load(Ordering::Relaxed), btn("Cancel scan")).clicked() {
                        review.cancel_scan.store(true, Ordering::Relaxed);
                    }
                }
                Phase::Browse => {
                    locations = ui.add_enabled(app.dialogs.library_sync_review.is_none(),
                        btn("Review rekordbox file locations…")).clicked();
                    review.browse(ui);
                }
                Phase::Aliases => review.alias_list(ui),
                Phase::MergeConfirm => review.confirm_merge(app, ui),
                Phase::Merged(backup, count) => {
                    ui.label(format!("Merged {count} redundant path(s). Audio files were left in place."));
                    ui.label(format!("Verified recovery backup · {}", backup.display()));
                    ui.label("To undo the migration, use Preferences → Advanced → Database → Restore Library. Restoring the backup also rolls back later edits.");
                }
                Phase::Confirm => review.confirm(app, ui),
                Phase::Done(backup) => {
                    ui.label(format!("Moved {} reference(s) to Removed Tracks.", review.selected.len()));
                    ui.label(format!("Verified recovery backup · {}", backup.display()));
                    ui.label("To recover individual records, right-click All in Collection and choose Restore Removed Tracks within 30 days. To restore the backup, open Preferences → Advanced → Database → Restore Library.");
                }
                Phase::Failed(error) => {
                    ui.colored_label(CAUTION_TX, error);
                    if ui.add(btn("Rescan library")).clicked() { review.scan(ctx, false); }
                }
            }
        });
        if matches!(review.phase, Phase::Browse) {
            review.browse_actions(ui);
        }
        ui.add_enabled(!matches!(review.phase, Phase::Working { .. }), btn("Close")).clicked()
    });
    if locations && matches!(review.phase, Phase::Browse) {
        app.dialogs.library_sync_review = Some(crate::ui_sync::Review::locations(&app.db, ctx));
    } else if !response.inner || applying {
        app.ext.cleanup = Some(review);
    }
    app.refresh_library_writer();
}

// Alias migration has its own confirmation. It never shares the MOVE
// selection and always includes the keeper when checking loaded decks.
impl Review {
    fn alias_list(&mut self, ui: &mut Ui) {
        let Some(report) = self.aliases.as_ref() else {
            return;
        };
        let mut count: usize = self
            .selected
            .iter()
            .map(|i| report.groups[*i].paths.len())
            .sum();
        ui.heading("Merge path spellings");
        ui.label("Select complete groups of paths that resolve to one verified local file. Review the retained track and prepare a backup before making changes.");
        ui.label(format!(
            "{} eligible groups · {} protected groups",
            report.groups.len(),
            report.blocked.len()
        ));
        const PAGE: usize = 12;
        let pages = (report.groups.len() + report.blocked.len())
            .div_ceil(PAGE)
            .max(1);
        if pages > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.page > 0, btn("Previous")).clicked() {
                    self.page -= 1;
                }
                ui.label(format!("{} / {pages}", self.page + 1));
                if ui.add_enabled(self.page + 1 < pages, btn("Next")).clicked() {
                    self.page += 1;
                }
            });
        }
        let start = self.page * PAGE;
        for i in start..(start + PAGE).min(report.groups.len() + report.blocked.len()) {
            if let Some(g) = report.groups.get(i) {
                let n = g.paths.len();
                let mut yes = self.selected.contains(&i);
                let label = format!("Keep #{} · {n} entries · {}", g.keeper, g.destination);
                if ui
                    .add_enabled(
                        yes || count + n <= store::MAX_SELECTION,
                        egui::Checkbox::new(&mut yes, label),
                    )
                    .changed()
                {
                    if yes {
                        self.selected.insert(i);
                        count += n;
                    } else {
                        self.selected.remove(&i);
                        count -= n;
                    }
                }
            } else {
                ui.label(format!(
                    "Protected · {}",
                    report.blocked[i - report.groups.len()]
                ));
            }
        }
        ui.label(format!(
            "Selected {count} of up to {} entries, including keepers.",
            store::MAX_SELECTION
        ));
        ui.horizontal_wrapped(|ui| {
            if ui.add(btn("Back to cleanup")).clicked() {
                self.aliases = None;
                self.selected.clear();
                self.phase = Phase::Browse;
            } else if ui.add_enabled(count > 0, btn("Review merge…")).clicked() {
                self.clear_confirmation();
                self.phase = Phase::MergeConfirm;
            }
        });
    }

    fn confirm_merge(&mut self, app: &App, ui: &mut Ui) {
        let Some(report) = self.aliases.as_ref() else {
            return;
        };
        let mut ids = BTreeSet::new();
        ui.heading("Review spelling migration");
        for i in &self.selected {
            let group = &report.groups[*i];
            ui.separator();
            ui.strong(format!("Keep #{} · {}", group.keeper, group.destination));
            ui.label(format!(
                "{} cues · {} plays · {} history entries · {} playlist entries{}",
                group.cues,
                group.plays,
                group.history,
                group.playlists,
                if group.locked {
                    " · Grid stays locked"
                } else {
                    ""
                }
            ));
            for (id, path) in &group.paths {
                ids.insert(*id);
                ui.add(
                    egui::Label::new(format!("#{id} · {path}"))
                        .selectable(true)
                        .wrap(),
                );
            }
        }
        let count = ids.len();
        let phrase = format!("MERGE {count}");
        ui.label(format!("Consolidate {count} entries into {}. Keep the earliest date added, add play counts, and preserve history and playlist occurrences. Audio and the AlphaTheta library stay untouched.", self.selected.len()));
        ui.label("This removes the redundant catalogue IDs after verifying a backup. Undo history is cleared for the merged entries. Restoring the backup also rolls back later edits. Removed Tracks cannot undo a merge.");
        ui.checkbox(&mut self.confirmed_local, "These entries belong to the same local Music files on this computer, outside sync folders.");
        ui.label(format!("Type {phrase} to confirm."));
        ui.text_edit_singleline(&mut self.confirmation);
        let busy = app.db.conn.path().map(std::path::Path::new) != Some(self.library.as_path())
            || busy_ids(app, |id| ids.contains(&id));
        if busy {
            ui.label(
                "Finish pending library edits and unload every affected track, then review again.",
            );
        }
        if app.prefs.rb.library_protection {
            ui.label("Library Protection is enabled.");
        }
        if ui.add(btn("Back to path spellings")).clicked() {
            self.clear_confirmation();
            self.phase = Phase::Aliases;
        } else if ui
            .add_enabled(
                !busy
                    && !app.prefs.rb.library_protection
                    && count > 0
                    && self.confirmed_local
                    && self.confirmation == phrase,
                btn("Back up and merge reviewed entries"),
            )
            .clicked()
        {
            let Some(report) = self.aliases.take() else {
                return;
            };
            let selected = self.selected.clone();
            let confirmation = self.confirmation.clone();
            let confirmed = self.confirmed_local;
            self.work(ui.ctx(), true, move || {
                report
                    .apply(selected, confirmed, &confirmation)
                    .map(|(backup, changes)| Outcome::Merged(backup, changes))
            });
        }
    }
}
