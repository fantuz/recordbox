//! Audio > Configuration on Linux: the opt-in performance power profile for Performance mode
//! (#296). The worker that holds it is `live_env/power_profile.rs`; the preferences window
//! saves the switch like any other setting.
use crate::app::App;
use crate::ui_kit::{card, note, toggle};
use eframe::egui::Ui;

pub(super) const LABEL: &str = "Use the performance power profile in Performance mode";
const COST: &str = "Costs battery life and heat; a hot laptop may throttle.";

pub(super) fn card_ui(app: &mut App, ui: &mut Ui) {
    card(ui, "Power profile", |ui| {
        toggle(ui, &mut app.prefs.perf_power_profile, LABEL);
        note(ui, COST);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_finds_the_switch_on_the_audio_page_in_both_modes() {
        use crate::prefs_rb::Mode;
        for mode in [Mode::Export, Mode::Performance] {
            assert_eq!(
                super::super::search_settings("power profile", mode),
                vec![(5, 0, super::LABEL.to_string())]
            );
        }
    }
}
