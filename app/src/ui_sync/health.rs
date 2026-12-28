//! Read-only rekordbox library health and file locations (#200, #201).
//!
//! The selected source, the import's music folder mapping and the panel's
//! folders stay fixed while a check runs. Changing the mapping clears the
//! result; changing the folders marks it out of date. No control here writes
//! to the library: a report goes to a file the user chooses outside the
//! library folders, written by a worker.
use super::*;
use crate::rbimport::audit::locations::{self, Class, Filter, Progress, Remap, Row, Stage};
use crate::rbimport::audit::{
    self,
    health::{text as t, Database, Report, SyncFacts, Uploads},
};
use std::sync::Arc;

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    /// A running check. `discard` is set when the source or mapping changed
    /// during the run: the worker is asked to stop and its result is dropped.
    Working {
        rx: Receiver<anyhow::Result<View>>,
        progress: Arc<Progress>,
        discard: bool,
    },
    Done(Box<View>),
    Failed(String),
}

#[derive(Clone, Copy)]
enum Format {
    Csv,
    Json,
}

/// A finished check, with the list filter. Built on the worker, so the
/// interface never lowercases tens of thousands of rows in one frame.
pub(super) struct View {
    report: Arc<Report>,
    search: Vec<String>,
    song_order: Vec<usize>,
    group_songs: bool,
    filter: Filter,
    shown: Vec<usize>,
    export: Option<Receiver<Result<PathBuf, String>>>,
    message: Option<Result<String, String>>,
}

impl View {
    pub(super) fn new(report: Report) -> Self {
        let search = report.locations.rows.iter().map(Row::search_text).collect();
        // Advisory ordering only. Never use song metadata to identify a
        // write-back row. Build the sort keys on the health worker.
        use unicode_normalization::UnicodeNormalization;
        let rows = &report.locations.rows;
        let mut song_order: Vec<_> = (0..rows.len()).collect();
        song_order.sort_by_cached_key(|&i| {
            let row = &rows[i];
            let e = &row.entry;
            let fold = |s: &str| s.trim().nfc().collect::<String>().to_lowercase();
            (
                fold(&e.artist),
                fold(&e.title),
                e.size,
                row.class != Class::Present || row.online_only,
            )
        });
        let mut view = Self {
            song_order,
            group_songs: false,
            report: Arc::new(report),
            search,
            filter: Filter::default(),
            shown: Vec::new(),
            export: None,
            message: None,
        };
        view.refilter();
        view
    }

    fn refilter(&mut self) {
        let rows = &self.report.locations.rows;
        let matches = self.filter.matcher();
        self.shown = (0..rows.len())
            .map(|i| {
                if self.group_songs {
                    self.song_order[i]
                } else {
                    i
                }
            })
            .filter(|&i| matches(&rows[i], &self.search[i]))
            .collect();
    }

    fn poll_export(&mut self) {
        let Some(rx) = &self.export else { return };
        let result = match rx.try_recv() {
            Ok(result) => result.map(|path| format!("{} {}", t::EXPORT_SAVED, path.display())),
            Err(crossbeam_channel::TryRecvError::Disconnected) => Err(t::EXPORT_STOPPED.into()),
            Err(crossbeam_channel::TryRecvError::Empty) => return,
        };
        self.message = Some(result);
        self.export = None;
    }

    fn export(&mut self, ctx: &Context, format: Format, source: &Candidate) {
        let (name, label, extension) = match format {
            Format::Csv => ("rekordbox-locations.csv", "CSV", "csv"),
            Format::Json => ("rekordbox-locations.json", "JSON", "json"),
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(t::EXPORT_TITLE)
            .set_file_name(name)
            .add_filter(label, &[extension])
            .save_file()
        else {
            return;
        };
        let report = Arc::clone(&self.report);
        let shown = self.shown.clone();
        let protected = [source.dir.clone(), source.share.clone()];
        let ctx = ctx.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let worker = std::thread::Builder::new()
            .name("rb-health-export".into())
            .spawn(move || {
                let audit = &report.locations;
                let rows = shown.iter().map(|&i| &audit.rows[i]);
                let result = (|| -> anyhow::Result<()> {
                    let bytes = match format {
                        Format::Csv => locations::to_csv(rows).into_bytes(),
                        Format::Json => locations::to_json(audit, rows)?.into_bytes(),
                    };
                    let protected: Vec<&Path> = protected.iter().map(PathBuf::as_path).collect();
                    locations::write_report(&path, &bytes, &protected)
                })();
                let _ = tx.send(
                    result
                        .map(|()| path)
                        .map_err(|e| format!("{} {e:#}", t::EXPORT_FAILED)),
                );
                ctx.request_repaint();
            });
        match worker {
            Ok(_) => {
                self.export = Some(rx);
                self.message = None;
            }
            Err(e) => self.message = Some(Err(format!("{} {e}", t::EXPORT_FAILED))),
        }
    }

    fn show(&mut self, ui: &mut Ui, source: &Candidate, look_under: &mut Option<String>) {
        let report = Arc::clone(&self.report);
        egui::CollapsingHeader::new(t::DATABASE)
            .default_open(true)
            .show(ui, |ui| database(ui, &report.database));
        egui::CollapsingHeader::new(t::SYNC)
            .default_open(true)
            .show(ui, |ui| sync(ui, &report.sync));
        egui::CollapsingHeader::new(t::ANALYSIS)
            .default_open(true)
            .show(ui, |ui| {
                let a = &report.analysis;
                for (n, label) in [
                    (a.not_analysed, t::NOT_ANALYSED),
                    (a.missing_files, t::ANALYSIS_MISSING),
                    (a.not_read, t::NOT_READ),
                ] {
                    ui.label(format!("{} {label}", grouped(n)));
                }
            });
        egui::CollapsingHeader::new(t::LOCATIONS)
            .default_open(true)
            .show(ui, |ui| self.locations(ui, source, look_under));
        egui::CollapsingHeader::new(t::MAINTENANCE).show(ui, |ui| {
            ui.add(egui::Label::new(t::MAINTENANCE_NOTE).wrap());
            ui.hyperlink_to(t::HELPER_GUIDE, t::HELPER_URL);
        });
    }

    fn locations(&mut self, ui: &mut Ui, source: &Candidate, look_under: &mut Option<String>) {
        let report = Arc::clone(&self.report);
        let audit = &report.locations;
        ui.label(format!(
            "{} {} · {} {} ({} {}, {} {}) · {} {}",
            grouped(audit.rows.len()),
            t::ACTIVE_ENTRIES,
            grouped(audit.twins.pairs),
            t::TWIN_PAIRS,
            grouped(audit.twins.cloud_older),
            t::CLOUD_OLDER,
            grouped(audit.twins.local_older),
            t::LOCAL_OLDER,
            grouped(audit.shared_paths),
            t::SHARED_PATHS,
        ));
        ui.add(egui::Label::new(RichText::new(t::LOCATIONS_NOTE).weak()).wrap());
        let mut changed = ui.checkbox(&mut self.group_songs, "Group by artist, title and size · local files first")
            .on_hover_text("Similar metadata suggests possible copies. It does not establish that two recordings are identical.")
            .changed();
        ui.horizontal_wrapped(|ui| {
            let all = format!("{} ({})", t::ALL, grouped(audit.rows.len()));
            if ui
                .selectable_label(self.filter.classes.is_empty(), all)
                .clicked()
            {
                self.filter.classes.clear();
                changed = true;
            }
            for class in Class::ALL {
                let n = audit.count(class);
                if n == 0 {
                    continue;
                }
                let on = self.filter.classes.contains(&class);
                let chip = ui
                    .selectable_label(on, format!("{} ({})", class.label(), grouped(n)))
                    .on_hover_text(class.help());
                if chip.clicked() {
                    if on {
                        self.filter.classes.remove(&class);
                    } else {
                        self.filter.classes.insert(class);
                    }
                    changed = true;
                }
            }
        });
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.filter.text)
                    .hint_text(t::FILTER_HINT)
                    .desired_width(360.0),
            )
            .changed();
        if changed {
            self.refilter();
        }
        ui.label(format!(
            "{} {} {}",
            grouped(self.shown.len()),
            t::SHOWN_OF,
            grouped(audit.rows.len())
        ));
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_salt("rb_health_locations")
            .max_height(260.0)
            .auto_shrink([false, true])
            .show_rows(ui, height, self.shown.len(), |ui, range| {
                for &i in &self.shown[range] {
                    let row = &audit.rows[i];
                    let line = line(row);
                    ui.add_sized(
                        [ui.available_width(), height],
                        egui::Label::new(line).selectable(true).truncate(),
                    )
                    .on_hover_text(details(row));
                }
            });
        self.poll_export();
        ui.horizontal_wrapped(|ui| {
            let ready = !self.shown.is_empty() && self.export.is_none();
            let n = grouped(self.shown.len());
            if ui
                .add_enabled(ready, btn(format!("{} ({n})", t::EXPORT_CSV)))
                .clicked()
            {
                self.export(ui.ctx(), Format::Csv, source);
            }
            if ui
                .add_enabled(ready, btn(format!("{} ({n})", t::EXPORT_JSON)))
                .clicked()
            {
                self.export(ui.ctx(), Format::Json, source);
            }
            if self.export.is_some() {
                ui.spinner();
            }
        });
        ui.label(RichText::new(t::EXPORT_PRIVATE).weak());
        match &self.message {
            Some(Ok(saved)) => {
                ui.add(egui::Label::new(saved.as_str()).selectable(true).wrap());
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error.as_str());
            }
            None => {}
        }
        if !audit.unresolved_roots.is_empty() {
            ui.label(RichText::new(t::UNRESOLVED).strong());
            for root in audit.unresolved_roots.iter().take(24) {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Label::new(format!(
                            "{} · {} · {}",
                            root.root,
                            grouped(root.entries),
                            root.state.label()
                        ))
                        .selectable(true),
                    );
                    if root.root != locations::text::ROOT_UNPARSED
                        && ui
                            .small_button(t::LOOK_UNDER)
                            .on_hover_text(t::LOOK_UNDER_HOVER)
                            .clicked()
                    {
                        *look_under = Some(root.root.clone());
                    }
                });
            }
        }
    }
}

fn line(row: &Row) -> String {
    let e = &row.entry;
    let mut line = format!(
        "#{} · {} · {} – {} · {}",
        e.id,
        if row.class == Class::Present && !row.online_only {
            "Present here · available local file"
        } else {
            row.class.label()
        },
        e.artist,
        e.title,
        e.path
    );
    if let Some(found) = &row.found {
        line.push_str(" → ");
        line.push_str(found);
    }
    for flag in row.flags() {
        line.push_str(" · ");
        line.push_str(flag);
    }
    line
}

fn details(row: &Row) -> String {
    let e = &row.entry;
    let mut lines = vec![format!("{}: {}", row.class.label(), row.class.help())];
    if let Some(form) = row.cloud {
        lines.push(form.label().to_owned());
    }
    lines.push(e.path.clone());
    if !e.original.is_empty() {
        lines.push(format!("{} {}", t::ORIGINAL, e.original));
    }
    if let Some(found) = &row.found {
        lines.push(format!("{} {found}", t::FOUND));
    }
    if let Some(twin) = &row.twin {
        lines.push(format!("{} #{twin}", t::TWIN_ENTRY));
    }
    lines.push(format!(
        "{} {} · {} {} · {} {}",
        t::ROOT,
        row.root,
        t::DEVICE,
        e.device,
        t::DATABASE_ID,
        e.database
    ));
    lines.extend(row.flags().into_iter().map(str::to_owned));
    lines.join("\n")
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn duration(time: std::time::Duration) -> String {
    let ms = time.as_secs_f64() * 1000.0;
    if ms < 10.0 {
        format!("{ms:.1} ms")
    } else if ms < 10_000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

fn size(bytes: u64) -> String {
    const MIB: f64 = 1_048_576.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else {
        format!("{} {}", grouped(bytes as usize), t::BYTES)
    }
}

fn database(ui: &mut Ui, db: &Database) {
    ui.label(t::SNAPSHOT);
    ui.label(format!(
        "master.db {} · {} {}",
        size(db.file_bytes),
        t::WAL,
        size(db.wal_bytes)
    ));
    ui.label(format!(
        "{} {} × {} {} · {} {} ({})",
        grouped(db.pages as usize),
        t::PAGES,
        db.page_size,
        t::BYTES,
        grouped(db.free_pages as usize),
        t::FREE_PAGES,
        size(db.reclaimable())
    ));
    ui.add(egui::Label::new(RichText::new(t::VACUUM).weak()).wrap());
    ui.label(format!("{}: {}", t::INTEGRITY, duration(db.integrity_time)));
    let check = format!(
        "{}: {} · {}",
        t::QUICK_CHECK_WARM,
        db.quick_check,
        duration(db.quick_check_time)
    );
    if db.quick_check == "ok" {
        ui.label(check);
    } else {
        ui.colored_label(ui.visuals().error_fg_color, check);
    }
    match &db.cipher {
        Some(cipher) if db.encrypted => {
            ui.label(format!(
                "{} · {} {} · {} · {} {} · {}",
                t::ENCRYPTED,
                t::PAGE,
                cipher.page_size,
                cipher.kdf,
                cipher.kdf_iter,
                t::ITERATIONS,
                cipher.hmac
            ));
        }
        _ => {
            ui.label(t::UNENCRYPTED);
        }
    }
    let s = &db.statistics;
    if s.tables.is_empty() {
        ui.label(format!(
            "{} · {} {}",
            t::STATISTICS_ABSENT,
            s.flag_indexes.len(),
            t::FLAG_INDEXES
        ));
    } else {
        ui.label(format!(
            "{} ({}) · {} {} · {} {}, {} {} · {}/5 {}",
            t::STATISTICS_PRESENT,
            s.tables.join(", "),
            s.described,
            t::INDEXES_DESCRIBED,
            s.flag_indexes.len(),
            t::FLAG_INDEXES,
            s.described_flags,
            t::DESCRIBED,
            s.targeted,
            t::TARGETED
        ));
    }
    if !s.index_rows.is_empty() {
        ui.collapsing(t::INDEX_DETAILS, |ui| {
            let height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical()
                .id_salt("health-index-coverage")
                .max_height(180.0)
                .show_rows(ui, height, s.index_rows.len(), |ui, range| {
                    for line in &s.index_rows[range] {
                        ui.add(egui::Label::new(line.as_str()).selectable(true).truncate())
                            .on_hover_text(line.as_str());
                    }
                });
        });
    }
    ui.add(egui::Label::new(RichText::new(t::STATISTICS_NOTE).weak()).wrap());
}

fn sync(ui: &mut Ui, s: &SyncFacts) {
    let count = |v: Option<i64>| v.map_or_else(|| t::NOT_RECORDED.to_owned(), |n| n.to_string());
    let e = &s.evidence;
    if e.last_sync.is_some() || e.received.is_some() {
        ui.label(format!(
            "{} · {} {}",
            t::SYNC_RECORDED,
            t::LAST_SYNC,
            e.last_sync.as_deref().unwrap_or(t::NOT_RECORDED)
        ));
    }
    match s.uploads {
        Uploads::NotRecorded => ui.label(t::SYNC_NONE),
        Uploads::Unknown => ui.add(egui::Label::new(t::SYNC_UNKNOWN).wrap()),
        Uploads::Pending(n) => ui.label(format!("{} · {n}", t::SYNC_ROWS)),
    };
    ui.label(format!(
        "{} {} · {} {}",
        t::RECEIVED,
        count(e.received),
        t::LOCAL_COUNTER,
        count(e.local)
    ));
    let devices = if e.devices.is_empty() {
        t::NOT_RECORDED.to_owned()
    } else {
        e.devices.join(", ")
    };
    ui.label(format!("{}: {devices}", t::DEVICES));
    if !s.owners.is_empty() {
        let owners: Vec<String> = s
            .owners
            .iter()
            .map(|o| {
                let name = o
                    .name
                    .as_deref()
                    .map_or_else(|| o.device.clone(), |n| format!("{n} ({})", o.device));
                let mine = if o.this_device {
                    format!(" ({})", t::THIS_DEVICE)
                } else {
                    String::new()
                };
                format!("{name}{mine} {}", grouped(o.entries))
            })
            .collect();
        ui.add(egui::Label::new(format!("{}: {}", t::OWNERS, owners.join(" · "))).wrap());
    }
    if !s.services.is_empty() {
        let services: Vec<String> = s
            .services
            .iter()
            .map(|(id, n)| match SyncFacts::service_label(id) {
                Some(label) => format!("{label} {}", grouped(*n)),
                None => format!("{} {id} {}", t::SERVICE, grouped(*n)),
            })
            .collect();
        ui.label(format!("{}: {}", t::SERVICES, services.join(" · ")));
    }
    ui.label(format!("{} {}", grouped(s.removed), t::REMOVED));
    ui.add(egui::Label::new(RichText::new(t::SYNC_LIMIT).weak()).wrap());
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) state: State,
    remaps: Vec<Remap>,
    recorded: String,
    remap_error: Option<String>,
    /// The folders changed after the shown result was made.
    stale: bool,
}

impl Panel {
    pub(super) fn reviewed_remaps(&self) -> Option<&[Remap]> {
        (!self.stale
            && !self.remaps.is_empty()
            && matches!(&self.state, State::Done(view) if view.export.is_none()))
        .then_some(self.remaps.as_slice())
    }

    pub(super) fn running(&self) -> bool {
        matches!(self.state, State::Working { .. })
    }

    /// The source or the import's mapping changed. The panel's folders stay.
    /// A running check is asked to stop and stays "running" until its worker
    /// ends, so a second worker never starts beside it.
    pub(super) fn invalidate(&mut self) {
        match &mut self.state {
            State::Working {
                progress, discard, ..
            } => {
                progress.cancel();
                *discard = true;
            }
            state => *state = State::Idle,
        }
        self.stale = false;
    }

    pub(super) fn poll(&mut self) {
        if let State::Done(view) = &mut self.state {
            view.poll_export();
        }
        let State::Working {
            rx,
            progress,
            discard,
        } = &self.state
        else {
            return;
        };
        let (discard, cancelled) = (*discard, progress.cancelled());
        self.state = match rx.try_recv() {
            Ok(_) if discard => State::Idle,
            Ok(Err(_)) if cancelled => State::Failed(locations::text::CANCELLED.into()),
            Err(crossbeam_channel::TryRecvError::Disconnected) if discard => State::Idle,
            Ok(Ok(view)) => State::Done(Box::new(view)),
            Ok(Err(error)) => State::Failed(format!("{} {error:#}", t::FAILED)),
            Err(crossbeam_channel::TryRecvError::Disconnected) => State::Failed(t::STOPPED.into()),
            Err(crossbeam_channel::TryRecvError::Empty) => return,
        };
    }

    fn start(&mut self, ctx: &Context, source: &Candidate, mapping: Option<&MediaMapping>) {
        let (dir, share) = (source.dir.clone(), source.share.clone());
        let mapping = mapping.cloned();
        let remaps = self.remaps.clone();
        let ctx = ctx.clone();
        let progress = Arc::new(Progress::default());
        let shared = Arc::clone(&progress);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let worker = std::thread::Builder::new()
            .name("rb-snapshot-check".into())
            .spawn(move || {
                let result =
                    audit::inspect(&dir, &share, mapping.as_ref(), &remaps, &shared).map(View::new);
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        self.stale = false;
        self.state = match worker {
            Ok(_) => State::Working {
                rx,
                progress,
                discard: false,
            },
            Err(e) => State::Failed(format!("{} {e}", t::NOT_STARTED)),
        };
    }

    fn changed(&mut self) {
        if matches!(self.state, State::Done(_)) {
            self.stale = true;
        }
    }

    /// Ask for the local folder that holds the files recorded under `recorded`.
    fn pick(&mut self, recorded: &str) {
        let Some(folder) = rfd::FileDialog::new()
            .set_title(t::REMAP_CHOOSE)
            .pick_folder()
        else {
            return;
        };
        // The folder itself is checked by the worker when the check starts.
        match Remap::parse(recorded, folder) {
            Ok(remap) => {
                self.remaps.retain(|r| r.recorded != remap.recorded);
                self.remaps.push(remap);
                self.recorded.clear();
                self.remap_error = None;
                self.changed();
            }
            Err(error) => self.remap_error = Some(format!("{error:#}")),
        }
    }

    fn remaps(&mut self, ui: &mut Ui, enabled: bool) {
        ui.add(egui::Label::new(locations::text::REMAP_FORMAT).wrap());
        let mut remove = None;
        for (i, remap) in self.remaps.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Label::new(format!("{} → {}", remap.recorded, remap.local.display()))
                        .selectable(true),
                );
                if ui.add_enabled(enabled, btn(t::REMAP_REMOVE)).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.remaps.remove(i);
            self.changed();
        }
        let mut choose = false;
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.recorded)
                    .hint_text(t::REMAPS_HINT)
                    .desired_width(240.0),
            );
            choose = ui
                .add_enabled(
                    enabled && !self.recorded.trim().is_empty(),
                    btn(t::REMAP_CHOOSE),
                )
                .clicked();
        });
        if choose {
            let recorded = self.recorded.clone();
            self.pick(&recorded);
        }
        if let Some(error) = &self.remap_error {
            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        enabled: bool,
        source: &Candidate,
        mapping: Option<&MediaMapping>,
    ) {
        if ui
            .add_enabled(enabled && !self.running(), btn(t::BUTTON))
            .on_hover_text(t::BUTTON_HOVER)
            .clicked()
        {
            self.start(ui.ctx(), source, mapping);
        }
        egui::CollapsingHeader::new(t::REMAPS)
            .default_open(!self.remaps.is_empty())
            .show(ui, |ui| self.remaps(ui, enabled && !self.running()));
        let mut look_under = None;
        match &mut self.state {
            State::Idle => {}
            State::Working {
                progress, discard, ..
            } => {
                let (stage, done, total) = progress.get();
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    if *discard || progress.cancelled() {
                        ui.label(t::CANCELLING);
                        return;
                    }
                    ui.label(match stage {
                        Stage::Copying => t::COPYING.to_owned(),
                        Stage::Checking => t::CHECKING.to_owned(),
                        Stage::Locating => {
                            format!("{} {} / {}", t::LOCATING, grouped(done), grouped(total))
                        }
                    });
                    if ui.small_button(t::CANCEL).clicked() {
                        progress.cancel();
                    }
                });
                // The worker repaints when it ends; progress needs a slow tick.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            State::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.as_str());
            }
            State::Done(view) => {
                if self.stale {
                    ui.colored_label(ui.visuals().warn_fg_color, t::STALE);
                }
                view.show(ui, source, &mut look_under);
            }
        }
        if let Some(recorded) = look_under.filter(|_| enabled) {
            self.pick(&recorded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped_and_sizes_readable() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(39_278), "39,278");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(size(512), "512 bytes");
        assert_eq!(size(346_555_392), "330.5 MiB");
    }

    #[test]
    fn the_panel_has_no_control_that_writes_to_the_library() {
        // Every label a button can show. None of them offers a write.
        for label in [
            t::BUTTON,
            t::EXPORT_CSV,
            t::EXPORT_JSON,
            t::LOOK_UNDER,
            t::REMAP_CHOOSE,
            t::REMAP_REMOVE,
        ] {
            let lower = label.to_lowercase();
            for verb in [
                "optimiz",
                "vacuum",
                "restore",
                "relocate",
                "delete",
                "remove from",
                "apply",
                "fix",
            ] {
                assert!(!lower.contains(verb), "{label}");
            }
        }
    }

    fn texts(ctx: &Context, panel: &mut Panel, source: &Candidate) -> Vec<String> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 2400.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| panel.show(ui, true, source, None));
        });
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_finished_check_shows_counts_chips_roots_and_exports_but_no_write() {
        let mut report = Report::default();
        report.locations.rows.push(row("1", Class::Present));
        report.locations.rows.push(row("2", Class::Missing));
        report.locations.counts.insert(Class::Present, 1);
        report.locations.counts.insert(Class::Missing, 1);
        report
            .locations
            .unresolved_roots
            .push(locations::UnresolvedRoot {
                root: "D:".into(),
                entries: 1,
                state: locations::RootState::NotConnected,
            });
        let mut panel = Panel {
            state: State::Done(Box::new(View::new(report))),
            ..Panel::default()
        };
        let source = Candidate {
            dir: "/library".into(),
            share: "/library/share".into(),
            origin: String::new(),
        };
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let mut shown = vec![];
        for _ in 0..3 {
            shown = texts(&ctx, &mut panel, &source);
        }
        for expected in [
            t::BUTTON.to_owned(),
            format!("{} (2)", t::ALL),
            format!("{} (1)", Class::Present.label()),
            format!("{} (1)", Class::Missing.label()),
            format!("{} (2)", t::EXPORT_CSV),
            format!("{} (2)", t::EXPORT_JSON),
            format!("D: · 1 · {}", locations::text::ROOT_NOT_CONNECTED),
            t::LOOK_UNDER.to_owned(),
            t::MAINTENANCE.to_owned(),
        ] {
            assert!(shown.contains(&expected), "{expected:?} not in {shown:?}");
        }
        assert!(shown.iter().any(|s| s.starts_with("#2 · ")));
        assert!(!shown.iter().any(|s| {
            let s = s.to_lowercase();
            s.starts_with("optimi") || s.starts_with("vacuum") || s.starts_with("restore")
        }));
    }

    fn row(id: &str, class: Class) -> Row {
        Row {
            entry: locations::Entry {
                id: id.into(),
                path: format!("/Music/{id}.wav"),
                ..Default::default()
            },
            class,
            cloud: None,
            found: None,
            found_entry: None,
            ambiguous: false,
            twin: None,
            shared_path: false,
            sampler_slot: false,
            sampler_capture: false,
            sampler_match: None,
            online_only: false,
            size_unchecked: false,
            root: "/Music".into(),
        }
    }

    fn working() -> (
        Panel,
        crossbeam_channel::Sender<anyhow::Result<View>>,
        Arc<Progress>,
    ) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let progress = Arc::new(Progress::default());
        let panel = Panel {
            state: State::Working {
                rx,
                progress: Arc::clone(&progress),
                discard: false,
            },
            ..Panel::default()
        };
        (panel, tx, progress)
    }

    #[test]
    fn invalidating_a_running_check_stops_it_without_starting_another() {
        let (mut panel, tx, progress) = working();
        panel.invalidate();
        assert!(progress.cancelled(), "the worker is asked to stop");
        assert!(panel.running(), "no second check can start until it ends");
        panel.poll();
        assert!(panel.running());
        tx.send(Ok(View::new(Report::default()))).unwrap();
        panel.poll();
        assert!(matches!(panel.state, State::Idle), "its result is dropped");
    }

    #[test]
    fn a_cancelled_check_says_so() {
        let (mut panel, tx, progress) = working();
        progress.cancel();
        tx.send(Err(anyhow::anyhow!(locations::text::CANCELLED)))
            .unwrap();
        panel.poll();
        assert!(
            matches!(&panel.state, State::Failed(m) if m == locations::text::CANCELLED),
            "{}",
            match &panel.state {
                State::Failed(m) => m.as_str(),
                _ => "not failed",
            }
        );
    }

    #[test]
    fn grouping_ranks_a_present_local_copy_first_without_choosing_it_for_write_back() {
        let mut report = Report::default();
        for (id, class) in [
            ("1", Class::CloudOnly),
            ("2", Class::Missing),
            ("3", Class::Present),
        ] {
            let mut record = row(id, class);
            record.entry.title = "Track".into();
            record.entry.size = 123;
            report.locations.rows.push(record);
        }
        let mut view = View::new(report);
        view.group_songs = true;
        view.refilter();
        assert_eq!(view.shown, [2, 0, 1]);
        let mut panel = Panel {
            state: State::Done(Box::new(view)),
            ..Default::default()
        };
        assert!(panel.reviewed_remaps().is_none());
        panel
            .remaps
            .push(Remap::parse("/old", PathBuf::from("new")).unwrap());
        assert!(panel.reviewed_remaps().is_some());
        panel.changed();
        assert!(panel.reviewed_remaps().is_none());
    }

    #[test]
    fn filtering_rebuilds_the_shown_rows_only_on_change() {
        let mut report = Report::default();
        for (id, class) in [
            ("1", Class::Present),
            ("2", Class::Missing),
            ("3", Class::Missing),
        ] {
            report.locations.rows.push(row(id, class));
        }
        let mut view = View::new(report);
        assert_eq!(view.shown, [0, 1, 2]);
        view.filter.classes.insert(Class::Missing);
        view.refilter();
        assert_eq!(view.shown, [1, 2]);
        view.filter.text = "3.WAV".into();
        view.refilter();
        assert_eq!(view.shown, [2]);
    }
}
