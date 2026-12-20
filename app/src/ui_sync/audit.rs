//! Recorded devices, sync progress and track owners for the write-back
//! review. The library health panel is in `health.rs`.
use super::*;
use crate::rbimport::audit::Evidence;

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
