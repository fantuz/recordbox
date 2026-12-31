//! Manual desktop library sync. An import is always inbound. Writing into rekordbox
//! requires its own field preview, selection and confirmation.
use crate::app::App;
use crate::db::Db;
use crate::rbimport::discovery::{self, Candidate, Discovery};
use crate::rbimport::media::MediaMapping;
use crate::rbimport::writeback::{self, Plan, Receipt, RecoveryFiles};
use crate::theme::hex;
use crate::ui_kit::WorkspaceWindow as _;
use crate::ui_kit::{self as kit, btn};
use crossbeam_channel::Receiver;
use eframe::egui::{self, Context, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};

mod audit;
mod cue_guidance;
mod cue_xml;
mod health;
mod relocation;

const DETAIL_COLUMNS_MIN_WIDTH: f32 = 700.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Import,
    WriteBack,
}

enum ResultView {
    CueXml(writeback::cue_xml::Review),
    SavedXml(PathBuf),
    Locations(writeback::relocate::Plan),
    Preview { plan: Plan, page: ReviewPage },
    Applied(Receipt),
    Recovered(RecoveryFiles),
}

enum Outbound {
    CueXml(writeback::cue_xml::Review),
    SavedXml(PathBuf),
    Locations(relocation::Selection),
    Ready,
    Working {
        label: &'static str,
        writing: bool,
        rx: Receiver<anyhow::Result<ResultView>>,
    },
    Preview {
        plan: Plan,
        selected: BTreeSet<usize>,
        page: ReviewPage,
        confirm: bool,
        retain_backup: bool,
        /// The user confirmed the preflight's linked-computer findings.
        linked_confirmed: bool,
        /// The user confirmed that Cloud Library Sync is no longer used.
        sync_retired: bool,
    },
    Applied(Receipt),
    Recovered(RecoveryFiles),
    Failed(String),
}

/// Keep the user's import choice separate from the installed library verified for writing.
#[derive(Default)]
struct ImportSources {
    discovery: Discovery,
    scan: Option<Receiver<Discovery>>,
    selected: Option<usize>,
    writeback_index: Option<usize>,
    picker_error: Option<String>,
}

impl ImportSources {
    fn new(discovery: Discovery, default: Option<&Path>) -> Self {
        let selected = discovery.selected;
        let writeback_index = selected.filter(|&index| {
            discovery
                .candidates
                .get(index)
                .zip(default)
                .is_some_and(|(source, dir)| is_standard_source(source, dir))
        });
        Self {
            discovery,
            selected,
            writeback_index,
            ..Default::default()
        }
    }

    fn searching(ctx: &Context) -> Self {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let mut sources = Self::default();
        match std::thread::Builder::new()
            .name("rb-library-discovery".into())
            .spawn(move || {
                let _ = tx.send(discovery::discover());
                ctx.request_repaint();
            }) {
            Ok(_) => sources.scan = Some(rx),
            Err(error) => {
                sources.discovery.message =
                    format!("Could not start library discovery. Choose master.db manually. {error}")
            }
        }
        sources
    }

    fn poll(&mut self, default: Option<&Path>) {
        let Some(rx) = &self.scan else { return };
        let scan = match rx.try_recv() {
            Ok(scan) => scan,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => Discovery {
                message: "Library discovery stopped early. Choose master.db manually.".into(),
                ..Default::default()
            },
        };
        let mut found = Self::new(scan, default);
        if let Some(manual) = self.source().cloned() {
            found.select(manual);
        } else if self.picker_error.is_some() {
            found.selected = None;
            found.picker_error = self.picker_error.take();
        }
        *self = found;
    }

    fn source(&self) -> Option<&Candidate> {
        self.selected.and_then(|i| self.discovery.candidates.get(i))
    }

    fn writeback_available(&self) -> bool {
        self.writeback_index.is_some() && self.selected == self.writeback_index
    }

    fn select(&mut self, candidate: Candidate) {
        // A known library may have a separate analysis root recorded by rekordboxAgent.
        let index = self
            .discovery
            .candidates
            .iter()
            .position(|known| known.dir == candidate.dir)
            .unwrap_or_else(|| {
                self.discovery.candidates.push(candidate);
                self.discovery.candidates.len() - 1
            });
        self.selected = Some(index);
        self.picker_error = None;
    }

    fn choose_file(&mut self, file: &Path) {
        let chosen = (|| -> anyhow::Result<Candidate> {
            anyhow::ensure!(file.file_name().is_some_and(|n| n.eq_ignore_ascii_case("master.db")),
                "Choose the AlphaTheta desktop database named master.db. The active recordbox collection is library.db.");
            let source = discovery::manual(file.to_owned())?;
            anyhow::ensure!(
                file.canonicalize()? == source.dir.join("master.db").canonicalize()?,
                "Choose the master.db that belongs to this collection."
            );
            Ok(source)
        })();
        match chosen {
            Ok(candidate) => self.select(candidate),
            Err(err) => {
                self.selected = None;
                self.picker_error = Some(format!("{err:#}"));
            }
        }
    }
}

/// The alias belongs to this review and is passed to the inbound worker only.
#[derive(Default)]
struct MediaFolders {
    audit: health::Panel,
    enabled: bool,
    recorded: String,
    local: Option<PathBuf>,
    mapping: Option<MediaMapping>,
    error: Option<String>,
}

impl MediaFolders {
    fn validate(&mut self) {
        self.audit.invalidate();
        self.mapping = None;
        self.error = None;
        if self.enabled {
            if let Some(local) = &self.local {
                match MediaMapping::new(&self.recorded, local.to_owned()) {
                    Ok(mapping) => self.mapping = Some(mapping),
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
        }
    }

    fn ready(&self) -> bool {
        !self.enabled || self.mapping.is_some()
    }

    fn controls(&mut self, ui: &mut Ui) {
        let mut changed = ui
            .checkbox(&mut self.enabled, "Map a music folder for this import")
            .changed();
        if self.enabled {
            ui.label("Use this when the music moved to another drive, Dropbox, or Google Drive. Choose the locally available copy of the same folder.");
            ui.label("Original music folder as recorded in AlphaTheta Rekordbox");
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut self.recorded)
                        .hint_text(r"D:\Music or /Users/dj/Music"),
                )
                .changed();
            if ui.add(btn("Choose local music folder…")).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Choose the matching local music folder")
                    .pick_folder()
                {
                    self.local = Some(path);
                    changed = true;
                }
            }
            if let Some(local) = &self.local {
                library_path(ui, "Local music folder", Some(local));
            }
        }
        if changed {
            self.validate();
        }
        if self.enabled {
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if self.mapping.is_none() {
                ui.label("Enter the original folder and choose its local counterpart to continue.");
            }
        }
    }
}

fn is_standard_source(source: &Candidate, default: &Path) -> bool {
    let Ok(default) = default.canonicalize() else {
        return false;
    };
    if !source.dir.canonicalize().is_ok_and(|dir| dir == default) {
        return false;
    }
    // The standard share may not exist yet on a library without analysis.
    let standard_share = default.join("share");
    source.share == standard_share
        || source.share == source.dir.join("share")
        || source
            .share
            .canonicalize()
            .is_ok_and(|share| standard_share.canonicalize().is_ok_and(|s| s == share))
}

fn verify_standard_source(default: &Path) -> anyhow::Result<()> {
    let current = ImportSources::new(discovery::discover_installed(), Some(default));
    anyhow::ensure!(current.writeback_available(),
        "The active AlphaTheta database or analysis folder changed or could not be verified. Reopen desktop library sync before writing.");
    Ok(())
}

pub struct Review {
    desktop: Option<PathBuf>,
    local: Option<PathBuf>,
    sources: ImportSources,
    media: MediaFolders,
    direction: Option<Direction>,
    outbound: Outbound,
    recovery: Result<bool, String>,
    confirm_recovery: bool,
}

impl Review {
    pub fn new(db: &Db, ctx: &Context) -> Self {
        let desktop = crate::rbimport::default_library_dir();
        let sources = ImportSources::searching(ctx);
        let recovery = Self::check_recovery(desktop.as_deref());
        Self {
            desktop,
            local: db.conn.path().filter(|p| !p.is_empty()).map(PathBuf::from),
            sources,
            media: MediaFolders::default(),
            direction: None,
            outbound: Outbound::Ready,
            recovery,
            confirm_recovery: false,
        }
    }

    pub(crate) fn locations(db: &Db, ctx: &Context) -> Self {
        Self {
            direction: Some(Direction::Import),
            ..Self::new(db, ctx)
        }
    }

    fn check_recovery(desktop: Option<&Path>) -> Result<bool, String> {
        match desktop {
            Some(dir) => writeback::pending(dir).map_err(|e| {
                format!("Could not check the desktop library for an interrupted write-back. {e:#}")
            }),
            None => Ok(false),
        }
    }

    pub(crate) fn writing(&self) -> bool {
        matches!(self.outbound, Outbound::Working { writing: true, .. })
    }

    pub fn status(&self) -> Option<&'static str> {
        if self.media.audit.running() {
            return Some("Checking library health and locations…");
        }
        match &self.outbound {
            Outbound::Working { label, .. } => Some(label),
            _ => None,
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        label: &'static str,
        writing: bool,
        work: impl FnOnce(&Path, &Path) -> anyhow::Result<ResultView> + Send + 'static,
    ) {
        let (Some(local), Some(desktop)) = (self.local.clone(), self.desktop.clone()) else {
            self.outbound = Outbound::Failed(
                "Could not locate both libraries. Reopen library sync to check their paths.".into(),
            );
            return;
        };
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        self.outbound = match std::thread::Builder::new()
            .name("rb-writeback".into())
            .spawn(move || {
                let _ = tx.send(work(&local, &desktop));
                ctx.request_repaint();
            }) {
            Ok(_) => Outbound::Working { label, writing, rx },
            Err(e) => Outbound::Failed(format!("Could not start the worker. {e}")),
        };
    }

    fn poll(&mut self) {
        self.sources.poll(self.desktop.as_deref());
        self.media.audit.poll();
        let Outbound::Working { rx, .. } = &self.outbound else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "The worker stopped before it could report a result. Check for pending recovery and preview again."
            )),
        };
        self.recovery = Self::check_recovery(self.desktop.as_deref());
        self.confirm_recovery = false;
        self.outbound = match result {
            Ok(ResultView::CueXml(xml)) => Outbound::CueXml(xml),
            Ok(ResultView::SavedXml(path)) => Outbound::SavedXml(path),
            Ok(ResultView::Locations(plan)) => {
                Outbound::Locations(relocation::Selection::new(plan))
            }
            Ok(ResultView::Preview { plan, page }) => Outbound::Preview {
                page,
                plan,
                selected: BTreeSet::new(),
                confirm: false,
                retain_backup: true,
                linked_confirmed: false,
                sync_retired: false,
            },
            Ok(ResultView::Applied(receipt)) => Outbound::Applied(receipt),
            Ok(ResultView::Recovered(path)) => Outbound::Recovered(path),
            Err(error) => Outbound::Failed(format!("{error:#}")),
        };
    }
}

/// Native radios and checkboxes paint their text, dot and checkmark with the widget
/// foreground. Use the window's actual fill because system theme changes can give the
/// review a light background while other controls still use the dark preferences kit.
fn review_style(ui: &mut Ui) {
    kit::apply_style(ui);
    let visuals = ui.visuals_mut();
    let surface = visuals.window_fill();
    let light = egui::Rgba::from(surface).intensity() > 0.179;
    let (ink, hover, active, disabled_tint, warning) = if light {
        (
            hex(0x17212B),
            hex(0xE2EEFA),
            hex(0xCEE2F5),
            hex(0xA0A8AD),
            hex(0xA32929),
        )
    } else {
        (
            hex(0xF2F5FA),
            hex(0x2D3E50),
            hex(0x364F66),
            hex(0x505960),
            hex(0xFF9999),
        )
    };
    // egui mixes disabled widgets halfway towards this color. Keep locked choices legible.
    visuals.widgets.noninteractive.weak_bg_fill = disabled_tint;
    visuals.error_fg_color = warning;
    let w = &mut visuals.widgets;
    for (v, fill) in [
        (&mut w.inactive, surface),
        (&mut w.hovered, hover),
        (&mut w.active, active),
        (&mut w.open, active),
    ] {
        v.fg_stroke.color = ink;
        v.bg_fill = fill;
        v.weak_bg_fill = fill;
        v.bg_stroke = egui::Stroke::new(1.5_f32, ink);
    }
}

fn direction_choices(ui: &mut Ui, direction: &mut Option<Direction>, enabled: bool) {
    ui.add_enabled_ui(enabled, |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.vertical(|ui| {
            ui.radio_value(
                direction,
                Some(Direction::Import),
                "Import · AlphaTheta Rekordbox → recordbox",
            );
            ui.radio_value(
                direction,
                Some(Direction::WriteBack),
                "Write back · recordbox → AlphaTheta Rekordbox",
            );
        });
    });
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(review) = &mut app.dialogs.library_sync_review else {
        return;
    };
    review.poll();
    let (close, import) = review_window(
        ctx,
        review,
        app.prefs.rb.library_protection,
        app.prefs.auto_analysis,
        app.rb_job.is_some(),
        app.rb_import_report.as_deref(),
    );
    let request = if import {
        review
            .sources
            .source()
            .cloned()
            .map(|source| (source, review.media.mapping.clone()))
    } else {
        None
    };
    if close {
        app.dialogs.library_sync_review = None;
    }
    if let Some((source, mapping)) = request {
        app.start_rekordbox_sync(source, mapping);
    }
    app.refresh_library_writer();
}

fn review_window(
    ctx: &Context,
    review: &mut Review,
    library_protected: bool,
    auto_analysis: bool,
    importing: bool,
    import_report: Option<&str>,
) -> (bool, bool) {
    let mut open = true;
    let mut close = false;
    let mut import = false;
    let working = importing || review.status().is_some();
    let write_back = review.direction == Some(Direction::WriteBack);
    let size = (ctx.screen_rect().size() - egui::vec2(32.0, 64.0))
        .max(egui::Vec2::splat(1.0))
        .min(egui::vec2(1040.0, 660.0));
    let mut window = egui::Window::new("Review desktop library sync")
        .id(egui::Id::new("library_sync_review"))
        .collapsible(false)
        .resizable(true)
        .default_size(size)
        .min_size(size.min(egui::vec2(340.0, 250.0)))
        .vscroll(!write_back);
    if !working {
        window = window.open(&mut open);
    }
    window.show_workspace(ctx, "sync_review", |ui| {
        review_style(ui);
        if write_back {
            let height = ui.available_height();
            // At narrow widths both the action bar and pager wrap. Keep
            // enough space for those controls before giving height to paths.
            let chrome = if ui.available_width() < 560.0 { 225.0 } else { 185.0 };
            let max_details = (height - chrome).min(height * 0.55).max(40.0);
            egui::TopBottomPanel::top("writeback_library_details")
                .frame(egui::Frame::NONE)
                .resizable(true)
                .default_height(190.0)
                .height_range(40.0..=max_details)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("library_sync_paths")
                        .min_scrolled_height(1.0).auto_shrink(false).show(ui, |ui| {
                            review_details(review, ui, library_protected, importing);
                        });
                });
            if review.direction != Some(Direction::WriteBack) {
                return;
            }
            let normal_review = matches!(review.recovery, Ok(false));
            let confirming = matches!(review.outbound, Outbound::Preview { confirm: true, .. });
            let can_refresh = normal_review && !confirming && !working
                && review.sources.writeback_available() && review.local.is_some();
            let can_review_selected = normal_review && !confirming && !library_protected && !working
                && matches!(&review.outbound, Outbound::Preview { selected, .. } if !selected.is_empty());
            let preview_label = if matches!(review.outbound, Outbound::Ready) { "Preview changes" } else { "Refresh preview" };
            let mut refresh = false;
            let mut cue_export = false;
            egui::TopBottomPanel::bottom("writeback_actions").frame(egui::Frame::NONE)
                .default_height(ui.spacing().interact_size.y).show_inside(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if matches!(review.outbound, Outbound::Locations(_)) {
                        close = ui.add_enabled(!working, btn("Close")).clicked();
                        return;
                    }
                    if ui.add_enabled(can_review_selected, btn("Review selected changes")).clicked() {
                        if let Outbound::Preview { confirm, .. } = &mut review.outbound {
                            *confirm = true;
                        }
                    }
                    if can_refresh && matches!(&review.outbound, Outbound::Preview { plan, .. }
                        if plan.rows.iter().any(|r| r.field == writeback::Field::Cues)) {
                        cue_export = ui.add(btn("Review cue XML…")).on_hover_text(
                            "Review all changed cue sets separately. This clears the write-back selection and leaves both libraries untouched."
                        ).clicked();
                    }
                    refresh = ui.add_enabled(can_refresh, btn(preview_label).min_size(egui::vec2(132.0, 22.0))).clicked();
                    close = ui.add_enabled(!working, btn("Close")).on_hover_text(
                        "Close this review. Your edits stay in the active recordbox library."
                    ).clicked();
                });
            });
            if cue_export {
                cue_xml::start(review, ctx);
            } else if refresh {
                start_preview(review, ctx);
            }
            if let Outbound::Preview { plan, selected, page, confirm: false, .. } = &mut review.outbound {
                if normal_review && !plan.rows.is_empty() {
                    preview_rows(ui, plan, selected, page);
                    return;
                }
            }
            egui::ScrollArea::vertical().id_salt("writeback_messages").auto_shrink(false)
                .show(ui, |ui| writeback_view(review, ui, library_protected));
            return;
        }

        review_details(review, ui, library_protected, importing);
        ui.separator();
        match review.direction {
            Some(Direction::Import) => {
                ui.label("Import reads a private snapshot of the desktop database and its write-ahead log, plus available analysis and audio metadata.");
                ui.label("Source changes can replace local metadata, cues, grids and My Tags. Import rebuilds the managed rekordbox playlists and histories using locally accessible tracks. Keep your own playlists outside that folder.");
                ui.add_enabled_ui(!working, |ui| review.media.controls(ui));
                let can_check = !working && review.sources.scan.is_none() && review.media.ready()
                    && matches!(review.recovery, Ok(false));
                if let Some(source) = review.sources.source() {
                    review.media.audit.show(ui, can_check, source, review.media.mapping.as_ref());
                }
                if review.media.audit.reviewed_remaps().is_some() {
                    let can_preview = can_check && review.local.is_some() && review.sources.writeback_available();
                    if ui.add_enabled(can_preview, btn("Review remapped paths in Write back…"))
                        .on_hover_text("Opens a separate preview for the installed desktop library. No path is selected or changed.")
                        .clicked()
                    {
                        relocation::start(review, ui);
                        return;
                    }
                    if !review.sources.writeback_available() {
                        ui.label("Path write-back requires the verified installed desktop library and its standard analysis folder.");
                    }
                }
                if auto_analysis {
                    ui.label("Auto Analysis is enabled. Adding tracks can queue analysis in recordbox.");
                }
                if matches!(review.recovery, Ok(true)) {
                    ui.colored_label(ui.visuals().error_fg_color, "An interrupted write-back needs review. Choose Write back to inspect recovery before importing.");
                }
                if importing {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading the selected AlphaTheta library…");
                    });
                } else {
                    import = ui.add_enabled(!library_protected && !review.media.audit.running() && review.sources.scan.is_none()
                        && review.sources.source().is_some() && review.media.ready()
                        && matches!(review.recovery, Ok(false)), btn("Import into recordbox")).clicked();
                }
            }
            Some(Direction::WriteBack) => writeback_view(review, ui, library_protected),
            None => {}
        }
        if !importing && review.direction != Some(Direction::WriteBack) {
            if let Some(report) = import_report {
                ui.separator();
                ui.label(RichText::new("Last desktop import").strong());
                ui.add(egui::Label::new(report).selectable(true).wrap());
            }
        }
        if !working && !review.media.audit.running() {
            close = ui.add(btn("Close")).clicked();
        }
    });
    (close || !open, import)
}

fn review_details(review: &mut Review, ui: &mut Ui, library_protected: bool, importing: bool) {
    ui.heading("Sync direction");
    if library_protected {
        ui.label("Library Protection is enabled. You can preview changes and review interrupted write-back recovery.");
    }
    let previous = review.direction;
    let working = review.status().is_some();
    direction_choices(ui, &mut review.direction, !working && !importing);
    if review.direction != previous {
        review.outbound = Outbound::Ready;
        review.confirm_recovery = false;
    }
    ui.separator();
    let local = review.local.as_deref();
    match review.direction {
        Some(Direction::Import) => {
            let previous = review.sources.selected;
            import_source_controls(ui, &mut review.sources, !importing && !working);
            if review.sources.selected != previous {
                review.media = MediaFolders::default();
            }
            let selected = review.sources.source();
            let file = selected.map(|c| c.dir.join("master.db"));
            library_paths(
                ui,
                ("Read from · AlphaTheta Rekordbox library", file.as_deref()),
                ("Write to · active recordbox library", local),
            );
            if let Some(source) = selected {
                ui.label(format!("Source location · {}", source.origin));
                if source.share != source.dir.join("share") {
                    library_path(ui, "Analysis folder", Some(&source.share));
                }
            }
        }
        Some(Direction::WriteBack) => {
            let standard = review.desktop.as_ref().map(|dir| dir.join("master.db"));
            if matches!(review.outbound, Outbound::Locations(_)) {
                library_path(
                    ui,
                    "Review and write · installed AlphaTheta Rekordbox library",
                    standard.as_deref(),
                );
            } else if matches!(review.outbound, Outbound::CueXml(_) | Outbound::SavedXml(_)) {
                library_paths(
                    ui,
                    ("Read from · active recordbox library", local),
                    (
                        "Read from · installed AlphaTheta Rekordbox library",
                        standard.as_deref(),
                    ),
                );
            } else {
                library_paths(
                    ui,
                    ("Read from · active recordbox library", local),
                    (
                        "Write to · original AlphaTheta Rekordbox library",
                        standard.as_deref(),
                    ),
                );
            }
            if review.sources.scan.is_some() {
                ui.label("Checking the installed desktop library…");
            } else if !review.sources.writeback_available() && !matches!(review.recovery, Ok(true))
            {
                ui.colored_label(ui.visuals().error_fg_color,
                    "Write-back requires the verified standard desktop database and its standard analysis folder. Choose Import to review the detected sources.");
            }
        }
        None => {
            let import_db = review.sources.source().map(|c| c.dir.join("master.db"));
            library_paths(
                ui,
                ("AlphaTheta Rekordbox library", import_db.as_deref()),
                ("Active recordbox library", local),
            );
            if review.sources.scan.is_some() {
                ui.label("Looking for AlphaTheta libraries…");
            } else if import_db.is_none() {
                ui.label("Choose Import to review detected locations or select master.db.");
            }
        }
    }
    if let Err(error) = &review.recovery {
        ui.colored_label(ui.visuals().error_fg_color, error);
        if ui.add(btn("Recheck recovery status")).clicked() {
            review.recovery = Review::check_recovery(review.desktop.as_deref());
        }
    }
    if let Outbound::Preview {
        plan,
        retain_backup,
        ..
    } = &mut review.outbound
    {
        if matches!(review.recovery, Ok(false)) && !plan.rows.is_empty() {
            ui.checkbox(retain_backup, "Keep a recovery backup before applying changes (recommended)")
                .on_hover_text("Keeps a verified copy of the original desktop database and any affected analysis files in your recovery folder.");
            if !*retain_backup {
                ui.colored_label(ui.visuals().error_fg_color, RichText::new(
                    "Backup disabled for this write-back. To undo completed changes, you will need your own backup."
                ).strong());
                ui.label(
                    "Beat-grid changes use temporary recovery files until the write-back finishes.",
                );
            }
        }
        ui.collapsing("Write-back preflight, devices and sync progress", |ui| {
            audit::preflight(ui, &plan.preflight);
            ui.separator();
            audit::evidence(ui, &plan.sync);
        });
    }
}

fn import_source_controls(ui: &mut Ui, sources: &mut ImportSources, enabled: bool) {
    if sources.scan.is_some() {
        ui.label("Looking for AlphaTheta libraries…");
    } else if sources.discovery.selected.is_none() && !sources.discovery.message.is_empty() {
        ui.label(&sources.discovery.message);
    }
    ui.add_enabled_ui(enabled, |ui| {
        if sources.discovery.candidates.len() > 1 || sources.selected.is_none() {
            for (i, candidate) in sources.discovery.candidates.iter().enumerate() {
                let file = display_library_path(&candidate.dir.join("master.db"));
                if ui
                    .radio_value(
                        &mut sources.selected,
                        Some(i),
                        format!("{} · {file}", candidate.origin),
                    )
                    .clicked()
                {
                    sources.picker_error = None;
                }
            }
        }
        if ui.add(btn("Choose master.db…")).clicked() {
            if let Some(file) = rfd::FileDialog::new()
                .set_title("Select the AlphaTheta desktop master.db")
                .add_filter("AlphaTheta desktop database", &["db"])
                .pick_file()
            {
                sources.choose_file(&file);
            }
        }
    });
    if let Some(error) = &sources.picker_error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
}

fn library_paths(ui: &mut Ui, read: (&str, Option<&Path>), write: (&str, Option<&Path>)) {
    if ui.available_width() >= DETAIL_COLUMNS_MIN_WIDTH {
        ui.columns(2, |columns| {
            library_path(&mut columns[0], read.0, read.1);
            library_path(&mut columns[1], write.0, write.1);
        });
    } else {
        library_path(ui, read.0, read.1);
        library_path(ui, write.0, write.1);
    }
}

fn library_path(ui: &mut Ui, label: &str, path: Option<&Path>) {
    ui.add(egui::Label::new(RichText::new(label).strong()).wrap());
    ui.add(
        egui::Label::new(
            path.map(display_library_path)
                .unwrap_or_else(|| "Path unavailable".into()),
        )
        .selectable(true)
        .wrap(),
    );
}

/// Format an absolute Windows drive or share for the path label. Keep the native path
/// for every filesystem operation, particularly when SQLite returns a verbatim path.
pub(crate) fn display_library_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let sep = |b: u8| matches!(b, b'/' | b'\\');
    let bytes = raw.as_bytes();
    let verbatim = matches!(bytes, [a, b, b'?', d, ..] if sep(*a) && sep(*b) && sep(*d));
    let rest = if verbatim { &raw[4..] } else { &raw };
    if matches!(rest.as_bytes(), [drive, b':', slash, ..] if drive.is_ascii_alphabetic() && sep(*slash))
    {
        return rest.replace('/', "\\");
    }
    let share = if verbatim
        && rest.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("UNC"))
        && rest.as_bytes().get(3).is_some_and(|b| sep(*b))
    {
        Some(&rest[4..])
    } else if !verbatim && (raw.starts_with(r"\\") || (cfg!(windows) && raw.starts_with("//"))) {
        Some(&raw[2..])
    } else {
        None
    };
    if let Some(share) = share {
        let mut parts = share.split(['/', '\\']);
        if parts
            .next()
            .is_some_and(|server| !matches!(server, "" | "?" | "."))
            && parts.next().is_some_and(|folder| !folder.is_empty())
        {
            return format!(r"\\{}", share.replace('/', "\\"));
        }
    }
    raw.into_owned()
}

fn changes(n: usize) -> String {
    format!("{n} change{}", if n == 1 { "" } else { "s" })
}

fn recovery_paths(ui: &mut Ui, backup: Option<&Path>, staging: Option<&Path>) {
    if let Some(backup) = backup {
        library_path(ui, "Recovery backup", Some(backup));
    }
    if let Some(staging) = staging {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "Some temporary recovery files could not be removed.",
        );
        library_path(ui, "Remaining recovery files", Some(staging));
    }
}

fn writeback_view(review: &mut Review, ui: &mut Ui, library_protected: bool) {
    if let Some(status) = review.status() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(status);
        });
        return;
    }
    if let Outbound::Failed(message) = &review.outbound {
        ui.colored_label(ui.visuals().error_fg_color, message);
    }
    if review.recovery.is_err() {
        return;
    }
    if matches!(review.recovery, Ok(true)) {
        ui.label(
            "An interrupted write-back has a recovery record. Close AlphaTheta Rekordbox and its agents before resolving it.",
        );
        if review.confirm_recovery {
            ui.label("Recovery keeps a verified database commit or restores the previous analysis files when the database did not commit. It stops if the files no longer match the saved recovery record.");
            ui.horizontal(|ui| {
                if ui.add(btn("Confirm recovery")).clicked() {
                    review.start(
                        ui.ctx(),
                        "Recovering the interrupted write-back…",
                        true,
                        |local, desktop| {
                            writeback::recover(local, desktop).map(ResultView::Recovered)
                        },
                    );
                }
                if ui.add(btn("Back")).clicked() {
                    review.confirm_recovery = false;
                }
            });
        } else if ui.add(btn("Review recovery…")).clicked() {
            review.confirm_recovery = true;
        }
        return;
    }
    if matches!(review.outbound, Outbound::Locations(_)) {
        return relocation::show(review, ui, library_protected);
    }
    if matches!(review.outbound, Outbound::CueXml(_)) {
        return cue_xml::show(review, ui);
    }
    let mut apply = false;
    match &mut review.outbound {
        Outbound::Preview {
            plan,
            selected,
            confirm,
            retain_backup,
            linked_confirmed,
            sync_retired,
            ..
        } => {
            if *confirm {
                let count = selected.len();
                let held = plan.preflight.hold.is_some();
                let stale = selected
                    .iter()
                    .filter_map(|&index| plan.rows.get(index))
                    .filter(|row| row.stale_since_sync)
                    .map(|row| row.local_id)
                    .collect::<BTreeSet<_>>()
                    .len();
                ui.label(format!(
                    "Apply {} to the original desktop library shown above?",
                    changes(count)
                ));
                if *retain_backup {
                    if let Some(path) = review
                        .local
                        .as_deref()
                        .and_then(|p| writeback::backup_root(p).ok())
                    {
                        library_path(ui, "Create recovery backup in", Some(&path));
                    }
                }
                ui.label("recordbox rechecks the selected fields and the preflight before writing. Close AlphaTheta Rekordbox and its agents on this computer.");
                audit::preflight(ui, &plan.preflight);
                if !held && plan.preflight.needs_confirmation() {
                    ui.checkbox(linked_confirmed, writeback::preflight::text::CONFIRM);
                }
                if !held && stale > 0 {
                    // Separate from the linked-computer tick: it lifts only the
                    // hold on tracks changed after the last recorded sync.
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "{stale} selected {} changed after the last Cloud Library Sync.",
                            if stale == 1 { "track" } else { "tracks" }
                        ),
                    );
                    ui.checkbox(sync_retired, writeback::preflight::text::SYNC_RETIRED);
                }
                audit::selection(ui, plan, selected);
                let ready = !held
                    && (*linked_confirmed || !plan.preflight.needs_confirmation())
                    && (*sync_retired || stale == 0);
                ui.horizontal_wrapped(|ui| {
                    let label = if *retain_backup {
                        format!("Back up and apply {}", changes(count))
                    } else {
                        format!("Apply {} without keeping a backup", changes(count))
                    };
                    apply = ui
                        .add_enabled(!library_protected && count > 0 && ready, btn(label))
                        .clicked();
                    if ui.add(btn("Back to selection")).clicked() {
                        *confirm = false;
                        *linked_confirmed = false;
                        *sync_retired = false;
                    }
                });
                if !apply {
                    return;
                }
            } else if plan.tracked == 0 {
                ui.label("No tracks have an import baseline for this desktop library. Import it into recordbox before editing tracks for write-back.");
            } else if plan.rows.is_empty() {
                ui.label(format!(
                    "No changes to review across {} tracked tracks.",
                    plan.tracked
                ));
            }
        }
        Outbound::Applied(receipt) => {
            ui.label(format!(
                "Applied {} to the AlphaTheta Rekordbox library.",
                changes(receipt.applied)
            ));
            recovery_paths(
                ui,
                receipt.backup.as_deref(),
                receipt.remaining_staging.as_deref(),
            );
            if receipt.backup.is_none() {
                ui.label("You chose to skip the backup for this write-back.");
            }
        }
        Outbound::Recovered(files) => {
            ui.label("Recovery completed. A fresh preview will show the current values.");
            recovery_paths(
                ui,
                files.backup.as_deref(),
                files.remaining_staging.as_deref(),
            );
            if files.backup.is_none() && files.remaining_staging.is_none() {
                ui.label("Temporary recovery files were removed.");
            }
        }
        Outbound::Ready => {
            ui.label("Compare imported ratings, cues, BPM, keys and beat grids. The preview checks sync progress and linked computers before anything can be written.");
        }
        Outbound::SavedXml(path) => {
            library_path(ui, "Saved cue XML", Some(path));
            ui.label("Both libraries are unchanged. Verify the import in a test library before using this file.");
        }
        Outbound::Failed(_)
        | Outbound::Working { .. }
        | Outbound::Locations(_)
        | Outbound::CueXml(_) => {}
    }

    if apply {
        if let Outbound::Preview {
            plan,
            selected,
            retain_backup,
            linked_confirmed,
            sync_retired,
            ..
        } = std::mem::replace(&mut review.outbound, Outbound::Ready)
        {
            let rows = selected.into_iter().collect::<Vec<_>>();
            review.start(
                ui.ctx(),
                if retain_backup {
                    "Backing up and applying the selected changes…"
                } else {
                    "Applying the selected changes…"
                },
                true,
                move |local, desktop| {
                    verify_standard_source(desktop)?;
                    writeback::apply_with_backup(
                        local,
                        desktop,
                        &plan,
                        &rows,
                        retain_backup,
                        linked_confirmed,
                        sync_retired,
                    )
                    .map(ResultView::Applied)
                },
            );
        }
    }
}

fn start_preview(review: &mut Review, ctx: &Context) {
    review.start(
        ctx,
        "Comparing recordbox edits with the desktop library…",
        false,
        |local, desktop| {
            verify_standard_source(desktop)?;
            let plan = writeback::preview(local, desktop)?;
            let page = ReviewPage::new(selection_links(&plan));
            Ok(ResultView::Preview { plan, page })
        },
    );
}

/// A row links to itself for a standalone change or to its partner for a coupled BPM/grid.
fn selection_links(plan: &Plan) -> Vec<Option<usize>> {
    let eligible: HashMap<_, _> = plan
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.reason.is_none())
        .map(|(index, r)| ((r.local_id, r.field), index))
        .collect();
    plan.rows
        .iter()
        .enumerate()
        .map(|(index, r)| {
            if r.reason.is_some() {
                return None;
            }
            match r.companion {
                Some(field) => eligible.get(&(r.local_id, field)).copied(),
                None => Some(index),
            }
        })
        .collect()
}

fn select_row(
    selected: &mut BTreeSet<usize>,
    links: &[Option<usize>],
    index: usize,
    checked: bool,
) {
    if let Some(partner) = links[index] {
        if checked {
            selected.extend([index, partner]);
        } else {
            selected.remove(&index);
            selected.remove(&partner);
        }
    }
}

struct ReviewPage {
    links: Vec<Option<usize>>,
    eligible: Vec<usize>,
    show_blocked: bool,
    index: usize,
    size: usize,
    shown: Option<(usize, usize)>,
}

impl ReviewPage {
    fn new(links: Vec<Option<usize>>) -> Self {
        let eligible = links
            .iter()
            .enumerate()
            .filter_map(|(i, link)| link.is_some().then_some(i))
            .collect();
        Self {
            links,
            eligible,
            show_blocked: true,
            index: 0,
            size: 20,
            shown: None,
        }
    }

    fn visible_count(&self) -> usize {
        if self.show_blocked {
            self.links.len()
        } else {
            self.eligible.len()
        }
    }

    fn range(&self) -> Range<usize> {
        let count = self.visible_count();
        let start = self.index * self.size;
        start..count.min(start.saturating_add(self.size))
    }

    /// Page positions map back to the original plan, which owns selection and BPM/grid links.
    fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.range().map(|position| {
            if self.show_blocked {
                position
            } else {
                self.eligible[position]
            }
        })
    }

    fn set_size(&mut self, size: usize) {
        self.index = self.range().start / size;
        self.size = size;
    }

    fn set_show_blocked(&mut self, show: bool) {
        let anchor = self.rows().next().unwrap_or(0);
        self.show_blocked = show;
        let position = if show {
            anchor
        } else {
            self.eligible.partition_point(|&index| index < anchor)
        };
        self.index = position.min(self.visible_count().saturating_sub(1)) / self.size;
        self.shown = None;
    }
}

fn preview_pager(ui: &mut Ui, selected: &mut BTreeSet<usize>, page: &mut ReviewPage) {
    // Reserve pager space before laying out the scrolling table so the
    // navigation and per-page controls stay reachable at small heights.
    egui::TopBottomPanel::bottom("writeback_pager")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .default_height(ui.spacing().interact_size.y)
        .show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.label("Items per page");
                kit::combo_plain("writeback_page_size").width(54.0).selected_text(page.size.to_string()).show_ui(ui, |ui| {
                    for size in [20, 50, 100] {
                        if ui.selectable_label(page.size == size, size.to_string()).clicked() {
                            page.set_size(size);
                        }
                    }
                });
                let pages = page.visible_count().div_ceil(page.size);
                if pages > 0 {
                    if ui.add_enabled(page.index > 0, btn("Previous")).clicked() {
                        page.index -= 1;
                    }
                    ui.label(format!("Page {} of {pages}", page.index + 1));
                    if ui.add_enabled(page.index + 1 < pages, btn("Next")).clicked() {
                        page.index += 1;
                    }
                }
                let has_eligible = page.rows().any(|i| page.links[i].is_some());
                if ui.add_enabled(has_eligible, btn("Select eligible on this page"))
                    .on_hover_text("Adds eligible changes on this page and their required BPM or beat-grid partners.")
                    .clicked() {
                    for index in page.rows() {
                        select_row(selected, &page.links, index, true);
                    }
                }
                if ui.add_enabled(!selected.is_empty(), btn("Clear selection"))
                    .on_hover_text("Clears selected changes on every page.").clicked() {
                    selected.clear();
                }
            });
        });
}

fn preview_rows(ui: &mut Ui, plan: &Plan, selected: &mut BTreeSet<usize>, page: &mut ReviewPage) {
    let blocked = plan.rows.len() - page.eligible.len();
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.strong(format!(
            "{} · {} eligible · {blocked} blocked · {} selected",
            changes(plan.rows.len()),
            page.eligible.len(),
            selected.len()
        ));
        let mut show = page.show_blocked;
        if ui.checkbox(&mut show, "Show blocked changes").changed() {
            page.set_show_blocked(show);
        }
    });
    preview_pager(ui, selected, page);
    if let Some(status) = audit::preflight_status(&plan.preflight) {
        ui.colored_label(ui.visuals().warn_fg_color, status);
    }
    if page.visible_count() == 0 {
        ui.label("All changes are blocked. Turn on Show blocked changes to review the reasons. Your edits stay in recordbox.");
        return;
    }

    // This notice sits outside the horizontally scrolling table and appears
    // only on pages showing a Cue timing block. It neither selects changes
    // nor invokes the XML export on the reviewer's behalf.
    if let Some(help) = page.rows().find_map(|index| {
        let row = &plan.rows[index];
        cue_guidance::blocked_row_help(row.field, row.reason.as_deref()?)
    }) {
        ui.add(egui::Label::new(help).selectable(true).wrap());
    }
    let reset_scroll = page.shown.replace((page.index, page.size)) != Some((page.index, page.size));
    egui::ScrollArea::horizontal()
        .id_salt("writeback_horizontal")
        .auto_shrink(false)
        .show(ui, |ui| {
            // Smaller windows can pan the entire table, including its column headings.
            let width = ui.available_width().max(620.0);
            ui.set_width(width);
            let min = [118.0, 70.0, 96.0, 86.0, 110.0];
            let extra = width
                - min.iter().sum::<f32>()
                - 4.0 * ui.spacing().item_spacing.x
                - ui.spacing().scroll.allocated_width();
            let widths_id = ui.make_persistent_id("writeback_column_proportions");
            let mut shares = ui
                .data(|d| d.get_temp::<[f32; 5]>(widths_id))
                .unwrap_or([0.30, 0.14, 0.18, 0.16, 0.22]);
            let widths: [f32; 5] = std::array::from_fn(|i| min[i] + shares[i] * extra);
            let top_left = ui.cursor().left_top();
            let spacing = ui.spacing().item_spacing.x;
            let row_height = ui.spacing().interact_size.y;
            let mut table = TableBuilder::new(ui)
                .id_salt("writeback_changes")
                .striped(true)
                .drag_to_scroll(false)
                .cell_layout(egui::Layout::top_down(egui::Align::Min))
                .auto_shrink(false)
                .min_scrolled_height(1.0);
            for width in widths {
                // Wrap tall cells to the reviewer's chosen width and let the row grow vertically.
                table = table.column(Column::exact(width).clip(false));
            }
            if reset_scroll {
                table = table.vertical_scroll_offset(0.0);
            }
            let body = table
                .header(row_height, |mut header| {
                    for text in [
                        "Track and field",
                        "At import",
                        "In AlphaTheta Rekordbox",
                        "From recordbox",
                        "Status",
                    ] {
                        header.col(|ui| {
                            ui.add(egui::Label::new(RichText::new(text).strong()).wrap());
                        });
                    }
                })
                .body(|mut body| {
                    for index in page.rows() {
                        let row = &plan.rows[index];
                        body.row(row_height, |mut cells| {
                            cells.col(|ui| {
                                ui.push_id(index, |ui| {
                                    let mut checked = selected.contains(&index);
                                    let label = format!("{} · {}", row.track, row.field.label());
                                    if ui
                                        .add_enabled(
                                            page.links[index].is_some(),
                                            egui::Checkbox::new(&mut checked, label),
                                        )
                                        .changed()
                                    {
                                        select_row(selected, &page.links, index, checked);
                                    }
                                    if !row.owner.is_empty() {
                                        ui.add(egui::Label::new(row.owner.as_str()).wrap());
                                    }
                                });
                            });
                            for value in [&row.before, &row.current, &row.proposed] {
                                cells.col(|ui| {
                                    ui.add(
                                        egui::Label::new(value.as_str()).selectable(true).wrap(),
                                    );
                                });
                            }
                            cells.col(|ui| {
                                if let Some(reason) = &row.reason {
                                    ui.add(
                                        egui::Label::new(reason.as_str()).selectable(true).wrap(),
                                    );
                                } else if let Some(field) = row.companion {
                                    if page.links[index].is_some() {
                                        ui.label(format!(
                                            "Selected together with {}",
                                            field.label()
                                        ));
                                    } else {
                                        ui.label(format!(
                                            "Requires an eligible {} change",
                                            field.label()
                                        ));
                                    }
                                } else if row.stale_since_sync {
                                    ui.add(
                                        egui::Label::new(writeback::preflight::text::STALE_ROW)
                                            .selectable(true)
                                            .wrap(),
                                    );
                                } else {
                                    ui.label("Eligible");
                                }
                            });
                        });
                    }
                });
            // Store each column's share of the extra space so the same split scales with the window.
            let mut x = top_left.x - spacing * 0.5;
            let y = top_left.y..=body.inner_rect.bottom();
            for i in 0..widths.len() - 1 {
                x += widths[i] + spacing;
                let edge = egui::Rect::from_x_y_ranges(x..=x, y.clone()).expand2(egui::vec2(
                    ui.style().interaction.resize_grab_radius_side,
                    0.0,
                ));
                let drag = ui
                    .interact(edge, widths_id.with(i), egui::Sense::drag())
                    .on_hover_and_drag_cursor(egui::CursorIcon::ResizeColumn);
                if let Some(pointer) = drag
                    .interact_pointer_pos()
                    .filter(|_| drag.dragged() && extra > 0.0)
                {
                    let delta = ((pointer.x - x) / extra).clamp(-shares[i], shares[i + 1]);
                    shares[i] += delta;
                    shares[i + 1] -= delta;
                    ui.data_mut(|d| d.insert_temp(widths_id, shares));
                }
                let stroke = if drag.hovered() || drag.dragged() {
                    ui.style().interact(&drag).bg_stroke
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke
                };
                ui.painter().vline(x, y.clone(), stroke);
            }
        });
}

#[cfg(test)]
mod layout_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, Shape};

    #[test]
    fn writeback_pager_stays_visible_on_short_narrow_views() {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let mut page = ReviewPage::new(vec![Some(0); 73]);
        page.index = 2;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 250.0));
        let mut selected = BTreeSet::new();
        // Repeat to include the measured height once narrow footer items wrap.
        for frame in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        preview_pager(ui, &mut selected, &mut page);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for _ in 0..90 {
                                ui.label("Review row");
                            }
                        });
                    });
                },
            );
            if frame == 2 {
                for label in ["Items per page", "Previous", "Page 3 of 4", "Next"] {
                    assert!(
                        output.shapes.iter().any(|clipped| match &clipped.shape {
                            Shape::Text(text) if text.galley.text() == label => {
                                let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                                screen.contains_rect(rect) && clipped.clip_rect.intersects(rect)
                            }
                            _ => false,
                        }),
                        "missing visible pager control: {label}"
                    );
                }
            }
        }
    }

    #[test]
    fn manual_import_keeps_configured_analysis_root_and_cannot_enable_writeback_to_a_copy() {
        let temp = tempfile::tempdir().unwrap();
        let standard = temp.path().join("rekordbox");
        let other = temp.path().join("archive");
        for dir in [&standard, &other] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join("master.db"), b"fixture").unwrap();
        }
        let default = discovery::manual(standard.clone()).unwrap();
        let mut archived = discovery::manual(other.clone()).unwrap();
        archived.share = temp.path().join("separate-analysis");
        let mut sources = ImportSources::new(
            Discovery {
                candidates: vec![default.clone(), archived.clone()],
                selected: Some(0),
                message: String::new(),
            },
            Some(&standard),
        );
        assert!(sources.writeback_available());
        sources.choose_file(&other.join("master.db"));
        assert_eq!(sources.source().unwrap().share, archived.share);
        assert_eq!(sources.discovery.candidates.len(), 2);
        assert!(!sources.writeback_available());
        sources.choose_file(&standard.join("library.db"));
        assert!(sources.source().is_none());
        assert!(sources
            .picker_error
            .as_deref()
            .unwrap()
            .contains("master.db"));
        sources.choose_file(&standard.join("master.db"));
        assert!(sources.writeback_available());
        let mut undecided = ImportSources::new(
            Discovery {
                candidates: vec![default],
                selected: None,
                message: "Conflicting locations".into(),
            },
            Some(&standard),
        );
        assert!(undecided.source().is_none());
        undecided.choose_file(&standard.join("master.db"));
        assert!(undecided.source().is_some());
        assert!(!undecided.writeback_available());
        let mut alternate_analysis = discovery::manual(standard.clone()).unwrap();
        alternate_analysis.share = archived.share;
        assert!(!is_standard_source(&alternate_analysis, &standard));
    }

    #[test]
    fn background_discovery_preserves_a_selection_made_in_the_file_picker() {
        let temp = tempfile::tempdir().unwrap();
        let mut candidates = Vec::new();
        for name in ["standard", "picked"] {
            let dir = temp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("master.db"), b"fixture").unwrap();
            candidates.push(discovery::manual(dir).unwrap());
        }
        let mut sources = ImportSources::default();
        let standard = candidates[0].dir.clone();
        let picked = candidates[1].dir.clone();
        let share = picked.join("custom-analysis");
        candidates[1].share = share.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        sources.scan = Some(rx);
        sources.choose_file(&picked.join("master.db"));
        assert_eq!(sources.source().unwrap().dir, picked);
        tx.send(Discovery {
            candidates,
            selected: Some(0),
            message: String::new(),
        })
        .unwrap();
        sources.poll(Some(&standard));
        let selected = sources.source().unwrap();
        assert!(sources.scan.is_none());
        assert_eq!(selected.dir, picked);
        assert_eq!(selected.share, share);
        assert!(!sources.writeback_available());
    }

    #[test]
    fn requested_audio_mapping_must_be_valid_until_explicitly_disabled() {
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("DJ Music");
        std::fs::create_dir(&local).unwrap();
        let mut folders = MediaFolders {
            enabled: true,
            ..Default::default()
        };
        folders.validate();
        assert!(!folders.ready());
        folders.local = Some(local);
        folders.validate();
        assert!(!folders.ready());
        assert!(folders.error.is_some());
        folders.recorded = r"D:\Music".into();
        folders.validate();
        assert!(folders.ready() && folders.mapping.is_some());
        let done = health::View::new(Default::default());
        folders.audit.state = health::State::Done(Box::new(done));
        folders.recorded.clear();
        folders.validate();
        assert!(matches!(folders.audit.state, health::State::Idle));
        assert!(!folders.ready());
        folders.enabled = false;
        folders.validate();
        assert!(folders.ready() && folders.mapping.is_none());
    }

    #[test]
    fn library_path_labels_format_windows_drives_and_shares_and_preserve_other_namespaces() {
        for (native, label) in [
            (r"\\?\C:\Users\DJ\master.db", r"C:\Users\DJ\master.db"),
            (r"C:/Users/DJ\library.db", r"C:\Users\DJ\library.db"),
            (r"\\?\UNC\音楽/share\master.db", r"\\音楽\share\master.db"),
            (r"//?/unc/host/share/master.db", r"\\host\share\master.db"),
            (r"\\host\share/master.db", r"\\host\share\master.db"),
            (r"\\?\Volume{abc}\master.db", r"\\?\Volume{abc}\master.db"),
            (r"\\.\pipe\local/db", r"\\.\pipe\local/db"),
            (r"\\?\UNC\missing_share", r"\\?\UNC\missing_share"),
            (
                r"/Volumes/Music/DJ\Set/library.db",
                r"/Volumes/Music/DJ\Set/library.db",
            ),
            (r"local\directory/library.db", r"local\directory/library.db"),
        ] {
            assert_eq!(display_library_path(Path::new(native)), label);
        }
        #[cfg(not(windows))]
        assert_eq!(
            display_library_path(Path::new("//server/share/master.db")),
            "//server/share/master.db"
        );
    }

    #[test]
    fn completed_writeback_only_labels_a_retained_backup_as_a_backup() {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let path = PathBuf::from(r"\\?\C:\DJ/conflict");
        for (retain, dir, expected) in [
            (true, Some(path.clone()), "Recovery backup"),
            (
                false,
                None,
                "You chose to skip the backup for this write-back.",
            ),
            (false, Some(path), "Remaining recovery files"),
        ] {
            let mut review = Review {
                desktop: None,
                local: None,
                sources: ImportSources::default(),
                media: MediaFolders::default(),
                direction: Some(Direction::WriteBack),
                outbound: Outbound::Applied(Receipt {
                    applied: 1,
                    backup: dir.clone().filter(|_| retain),
                    remaining_staging: dir.clone().filter(|_| !retain),
                }),
                recovery: Ok(false),
                confirm_recovery: false,
            };
            let output = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| writeback_view(&mut review, ui, false));
            });
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(labels.contains(&expected), "{labels:?}");
            assert_eq!(labels.contains(&"Recovery backup"), retain);
            assert_eq!(labels.contains(&r"C:\DJ\conflict"), dir.is_some());
        }
    }

    #[test]
    fn active_desktop_writes_keep_main_alive_and_allow_library_redocking() {
        let root = egui::ViewportId::ROOT;
        let child = crate::DetachedLibrary::id();
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let cancelled = |review: Option<&Review>, viewport, closing: Option<egui::ViewportId>| {
            let mut raw = egui::RawInput {
                viewport_id: viewport,
                ..Default::default()
            };
            raw.viewports.entry(child).or_default();
            if let Some(closing) = closing {
                raw.viewports
                    .get_mut(&closing)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
            let (mut editor_ok, mut recorder_ok) = (true, true);
            let output = ctx.run(raw, |ctx| {
                if ctx.viewport_id() == root {
                    ctx.show_viewport_deferred(child, Default::default(), |_, _| {});
                }
                crate::guard_library_write_close(
                    ctx,
                    review.is_some_and(Review::writing),
                    &mut editor_ok,
                    &mut recorder_ok,
                );
            });
            let cancelled = output
                .viewport_output
                .values()
                .any(|v| v.commands.contains(&egui::ViewportCommand::CancelClose));
            assert_eq!(
                (editor_ok, recorder_ok),
                (!cancelled, !cancelled),
                "a veto expires both prior quit confirmations"
            );
            cancelled
        };
        assert!(!cancelled(None, root, Some(root)));
        for (label, writing) in [("Preview", false), ("Apply", true), ("Recovery", true)] {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let mut review = Review {
                desktop: None,
                local: None,
                sources: ImportSources::default(),
                media: MediaFolders::default(),
                direction: Some(Direction::WriteBack),
                outbound: Outbound::Working { label, writing, rx },
                recovery: Ok(false),
                confirm_recovery: false,
            };
            assert!(!cancelled(Some(&review), root, None));
            assert!(!cancelled(Some(&review), root, Some(child)));
            assert!(!cancelled(Some(&review), child, Some(child)));
            assert_eq!(review.status(), Some(label));
            assert_eq!(cancelled(Some(&review), root, Some(root)), writing);
            tx.send(Err(anyhow::anyhow!("fixture finished"))).unwrap();
            review.poll();
            assert!(review.status().is_none());
            assert!(!cancelled(Some(&review), root, Some(root)));
        }
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let luminance = |c| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn painted_sync_directions_remain_legible_in_both_window_themes() {
        for palette in [egui::Visuals::light(), egui::Visuals::dark()] {
            let ctx = Context::default();
            crate::theme::apply(&ctx);
            ctx.set_visuals(palette);
            for selected in [None, Some(Direction::Import), Some(Direction::WriteBack)] {
                for enabled in [true, false] {
                    let mut direction = selected;
                    // Use the real review styles and radio widgets. Render one layout pass
                    // first, then hover the Import row to cover both hovered and idle labels.
                    let mut pointer = egui::Pos2::ZERO;
                    let mut frame = || {
                        let input = egui::RawInput {
                            events: vec![egui::Event::PointerMoved(pointer)],
                            ..Default::default()
                        };
                        ctx.run(input, |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::window(&ctx.style()).shadow(Default::default()))
                                .show(ctx, |ui| {
                                    review_style(ui);
                                    pointer = ui.cursor().min + egui::vec2(15.0, 10.0);
                                    direction_choices(ui, &mut direction, enabled);
                                });
                        })
                    };
                    frame();
                    let output = frame();
                    let mut surface = None;
                    let mut labels = Vec::new();
                    let mut rings = Vec::new();
                    let mut dot = None;
                    for clipped in &output.shapes {
                        match &clipped.shape {
                            Shape::Rect(r) if r.rect.width() > 400.0 && r.fill.a() == 255 => {
                                surface = Some(r.fill)
                            }
                            Shape::Text(_) => labels.push(clipped),
                            Shape::Circle(c) if c.stroke.width > 0.0 => rings.push(c),
                            Shape::Circle(c) => dot = Some(c),
                            _ => {}
                        }
                    }
                    let surface = surface.expect("the window surface was painted");
                    assert_eq!(labels.len(), 2);
                    assert_eq!(rings.len(), 2);
                    for clipped in labels {
                        // Tessellation resolves both the fallback text color and any disabled tint.
                        let mesh = ctx.tessellate(vec![clipped.clone()], output.pixels_per_point);
                        let egui::epaint::Primitive::Mesh(triangles) = &mesh[0].primitive else {
                            panic!("text mesh")
                        };
                        assert!(triangles
                            .vertices
                            .iter()
                            .all(|v| contrast(v.color, surface) >= 4.5));
                    }
                    for ring in &rings {
                        assert!(contrast(ring.stroke.color, surface) >= 3.0);
                        assert!(contrast(ring.stroke.color, ring.fill) >= 3.0);
                    }
                    assert_eq!(dot.is_some(), selected.is_some());
                    if let (Some(dot), Some(which)) = (dot, selected) {
                        let ring = rings[usize::from(which == Direction::WriteBack)];
                        assert_eq!(dot.center, ring.center);
                        assert!(contrast(dot.fill, ring.fill) >= 3.0);
                    }
                }
            }
        }
    }
}
