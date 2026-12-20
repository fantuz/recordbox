//! A separate, read-only review for the complete set of edited cue tracks.
use super::*;
use crate::rbimport::writeback::cue_xml as exchange;

pub(super) fn start(review: &mut Review, ctx: &Context) {
    let Outbound::Preview { plan, .. } = std::mem::replace(&mut review.outbound, Outbound::Ready)
    else {
        return;
    };
    review.start(
        ctx,
        "Checking cue XML locations and native metadata…",
        false,
        move |local, desktop| {
            verify_standard_source(desktop)?;
            exchange::review(local, desktop, plan).map(ResultView::CueXml)
        },
    );
}

pub(super) fn show(review: &mut Review, ui: &mut Ui) {
    let Outbound::CueXml(xml) = &review.outbound else {
        return;
    };
    let output = &xml.output;
    ui.strong(format!(
        "Cue XML · {} included · {} skipped",
        output.included.len(),
        output.skipped.len()
    ));
    ui.label("This file includes all eligible changed cue sets. It keeps the current desktop rating, key, BPM, play count and native beats. Saving it leaves both libraries unchanged.");
    ui.colored_label(ui.visuals().warn_fg_color, "Import To Collection replaces whole cue sets and can rewrite analysis. Pause sync, back up first and verify a test import before using this file. Refresh if the library changes.");
    for line in &output.skipped {
        ui.colored_label(ui.visuals().warn_fg_color, format!("Skipped · {line}"));
    }
    for line in &output.included {
        ui.label(format!("Include · {line}"));
    }
    if output.included.is_empty() || !ui.add(btn("Save cue XML…")).clicked() {
        return;
    }
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save to a new XML file")
        .set_file_name("recordbox-cue-changes.xml")
        .add_filter("XML", &["xml"])
        .save_file()
    else {
        return;
    };
    let Outbound::CueXml(xml) = std::mem::replace(&mut review.outbound, Outbound::Ready) else {
        return;
    };
    review.start(
        ui.ctx(),
        "Rechecking the libraries and saving cue XML…",
        true,
        move |local, desktop| {
            verify_standard_source(desktop)?;
            exchange::save(local, desktop, xml, &path)?;
            Ok(ResultView::SavedXml(path))
        },
    );
}
