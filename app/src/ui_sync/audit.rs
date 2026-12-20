//! Explicit snapshot check for the import source. The selected source and
//! mapping stay fixed while it runs. Changing either invalidates the report.
use super::*;
use crate::rbimport::audit::{self as snapshot, Evidence, Report};

#[derive(Default)]
pub(super) enum Panel {
    #[default]
    Idle,
    Working(Receiver<anyhow::Result<Report>>),
    Done(Box<Report>),
    Failed(String),
}

impl Panel {
    pub(super) fn running(&self) -> bool {
        matches!(self, Self::Working(_))
    }

    pub(super) fn poll(&mut self) {
        let Self::Working(rx) = self else { return };
        *self = match rx.try_recv() {
            Ok(Ok(report)) => Self::Done(Box::new(report)),
            Ok(Err(error)) => Self::Failed(format!("Library check failed. {error:#}")),
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                Self::Failed("Library check stopped early.".into())
            }
            Err(crossbeam_channel::TryRecvError::Empty) => return,
        };
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        enabled: bool,
        folder: &Path,
        mapping: Option<&MediaMapping>,
    ) {
        if ui.add_enabled(enabled, btn("Check library health and file locations")).on_hover_text(
            "Read a private snapshot and check file metadata. No import, relocation or database maintenance."
        ).clicked() {
            let folder = folder.to_owned();
            let mapping = mapping.cloned();
            let ctx = ui.ctx().clone();
            let (tx, rx) = crossbeam_channel::bounded(1);
            *self = match std::thread::Builder::new().name("rb-snapshot-check".into()).spawn(move || {
                let _ = tx.send(snapshot::inspect(&folder, mapping.as_ref()));
                ctx.request_repaint();
            }) {
                Ok(_) => Self::Working(rx),
                Err(e) => Self::Failed(format!("Could not start library check. {e}")),
            };
        }
        match self {
            Self::Idle => {}
            Self::Working(_) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label("Checking the snapshot and file locations…");
                });
            }
            Self::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.as_str());
            }
            Self::Done(report) => {
                ui.strong("Read-only snapshot");
                for line in &report.health {
                    ui.label(line.as_str());
                }
                evidence(ui, &report.sync);
                let total: usize = report.groups.values().map(Vec::len).sum();
                ui.strong(format!(
                    "{total} active entries · {} cloud entries with a local twin",
                    report.cloud_twins
                ));
                ui.label("Missing means absent here. Mapping a music folder can reveal relocation candidates. No paths are changed.");
                for (&group, lines) in &report.groups {
                    ui.collapsing(format!("{group} ({})", lines.len()), |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(group)
                            .max_height(180.0)
                            .show_rows(
                                ui,
                                ui.spacing().interact_size.y,
                                lines.len(),
                                |ui, range| {
                                    for line in &lines[range] {
                                        ui.add_sized(
                                            [ui.available_width(), ui.spacing().interact_size.y],
                                            egui::Label::new(line).selectable(true).truncate(),
                                        )
                                        .on_hover_text(line);
                                    }
                                },
                            );
                    });
                }
                ui.hyperlink_to(
                    "Database helper guide",
                    "https://github.com/fantuz/recordbox/blob/main/docs/REKORDBOX-DB-HELPER.md",
                );
            }
        }
    }
}

pub(super) fn evidence(ui: &mut Ui, data: &Evidence) {
    let count = |v: Option<i64>| v.map_or_else(|| "unknown".into(), |n| n.to_string());
    let devices = if data.devices.is_empty() {
        "unknown".to_owned()
    } else {
        data.devices.join(", ")
    };
    ui.label(format!("Recorded devices · {devices}"));
    ui.label(format!(
        "Last sync · {}   Received changes · {}   Local counter · {}",
        data.last_sync.as_deref().unwrap_or("unknown"),
        count(data.received),
        count(data.local)
    ));
    ui.label("The snapshot cannot confirm current sync settings. Cloned computers may share an identifier.");
}

pub(super) fn selection(ui: &mut Ui, plan: &Plan, selected: &BTreeSet<usize>) {
    let mut seen = BTreeSet::new();
    let mut owners = selected
        .iter()
        .filter_map(|&index| plan.rows.get(index))
        .filter(|r| seen.insert(r.local_id) && !r.owner.is_empty())
        .peekable();
    if owners.peek().is_some() {
        ui.colored_label(ui.visuals().warn_fg_color,
            "Verify the owner of each track. A cloud entry and its local twin can receive different cue edits.");
        ui.collapsing("Selected track owners", |ui| {
            for row in owners {
                ui.label(format!("{} · {}", row.track, row.owner));
            }
        });
    }
}

/// One line above the change table, only when the preflight holds the write
/// or asks for a confirmation.
pub(super) fn preflight_status(data: &writeback::preflight::Preflight) -> Option<&'static str> {
    if data.hold.is_some() {
        Some("Write-back preflight: held. Open Write-back preflight above for the reason.")
    } else if data.needs_confirmation() {
        Some("Write-back preflight: other computers may use this library. You confirm before applying.")
    } else {
        None
    }
}

/// The write-back preflight (#212): a hold stops every write, linked-computer
/// findings need the user's confirmation before applying.
pub(super) fn preflight(ui: &mut Ui, data: &writeback::preflight::Preflight) {
    ui.label(RichText::new("Write-back preflight").strong());
    if let Some(hold) = &data.hold {
        ui.colored_label(ui.visuals().error_fg_color, RichText::new("Held").strong());
        ui.add(egui::Label::new(hold.as_str()).selectable(true).wrap());
    } else if data.needs_confirmation() {
        ui.colored_label(ui.visuals().warn_fg_color, "Confirm before applying");
    } else {
        ui.label("No other computer or unfinished sync recorded in this library.");
    }
    for line in &data.linked {
        ui.add(
            egui::Label::new(format!("• {line}"))
                .selectable(true)
                .wrap(),
        );
    }
}
