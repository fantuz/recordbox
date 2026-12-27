//! Read-only scope and evidence limitations shown independently of reader availability.
use eframe::egui::Ui;

pub(super) fn scope(ui: &mut Ui) {
    ui.strong("Read-only inspection");
    ui.label("Recordbox does not change either catalog. Use AlphaTheta Rekordbox to create or update OneLibrary exports.");
    ui.label("Track comparison uses resolved paths only. Playlist links to missing tracks may be omitted, so matching paths do not verify catalog integrity or audio files.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{CentralPanel, Context, RawInput};
    #[test]
    fn scope_warns_about_missing_links_without_needing_a_reader_or_catalog() {
        let ctx = Context::default();
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, scope);
        });
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                eframe::egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("Read-only inspection"));
        assert!(text.contains("Use AlphaTheta Rekordbox to create or update OneLibrary exports"));
        assert!(text.contains("Playlist links to missing tracks may be omitted"));
        assert!(text.contains("do not verify catalog integrity or audio files"));
    }
}
