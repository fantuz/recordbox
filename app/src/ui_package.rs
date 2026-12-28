//! The download recommendation: a small window after startup when another download (or a
//! driver or runtime) would serve this computer better, and a card in Preferences → STEMS.

use crate::app::App;
use crate::package_advice::{Action, Advice, Package};
use eframe::egui;
use egui::{Context, RichText, Ui};

/// Open the window once the background check has an answer the user has not dismissed.
pub fn notice(app: &mut App, ctx: &Context) {
    let Some(advice) = crate::package_advice::advice() else {
        return;
    };
    let wanted = advice.needs_attention() && app.prefs.package_notice_dismissed != advice.key();
    let open = *app.dialogs.package_notice.get_or_insert(wanted);
    if !open {
        return;
    }
    let mut keep_open = true;
    let mut dismiss = false;
    let title = if advice.action == Action::CheckMacLocation {
        "Check where macOS opened Recordbox"
    } else if advice.urgent {
        "This download cannot use its GPU here"
    } else {
        "A better download for this computer"
    };
    egui::Window::new(title)
        .id(egui::Id::new("package_notice"))
        .collapsible(false)
        .resizable(true)
        .scroll([true, true])
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .open(&mut keep_open)
        .show(ctx, |ui| {
            body(ui, advice);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if let Some(target) = advice.target() {
                    if ui
                        .button(format!("Get the {} download", target.label()))
                        .clicked()
                    {
                        ui.ctx()
                            .open_url(egui::OpenUrl::new_tab(Package::release_page()));
                    }
                }
                if ui.button("Remind me next time").clicked() {
                    app.dialogs.package_notice = Some(false);
                }
                if ui.button("Don't show again for this version").clicked() {
                    dismiss = true;
                }
            });
        });
    if dismiss {
        app.prefs.package_notice_dismissed = advice.key();
        app.save_prefs();
        app.dialogs.package_notice = Some(false);
    } else if !keep_open {
        app.dialogs.package_notice = Some(false);
    }
}

fn body(ui: &mut Ui, advice: &Advice) {
    ui.label(RichText::new(&advice.headline).strong());
    ui.add_space(4.0);
    for reason in &advice.reasons {
        ui.label(reason);
    }
    if let Some(target) = advice.target() {
        ui.add_space(4.0);
        let asset = target.asset().unwrap_or_default();
        let lead = if matches!(advice.action, Action::Switch(_)) {
            "Download"
        } else {
            "Or download"
        };
        ui.label(format!("{lead} {asset} from the release page, check it against SHA256SUMS and extract it into its own folder. Your library, settings and stems cache stay where they are."));
    }
    ui.add_space(2.0);
    ui.label(RichText::new(format!("You have the {} download.", advice.current.label())).weak());
}

/// Preferences → Extensions → STEMS: which download this is and what fits this computer.
pub fn prefs_card(app: &mut App, ui: &mut Ui) {
    ui.group(|ui| {
        ui.label(RichText::new("Download for this computer").strong());
        let Some(advice) = crate::package_advice::advice() else {
            ui.label(format!(
                "{} · checking this computer…",
                Package::current().label()
            ));
            return;
        };
        ui.label(format!("This is the {} download.", advice.current.label()));
        body(ui, advice);
        egui::CollapsingHeader::new("What recordbox found")
            .id_salt("package_findings")
            .show(ui, |ui| {
                for line in &advice.findings {
                    ui.label(RichText::new(line).weak());
                }
            });
        ui.horizontal(|ui| {
            if ui.button("Open the release page").clicked() {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(Package::release_page()));
            }
            if ui.button("Copy report").clicked() {
                ui.ctx().copy_text(advice.report());
            }
            if advice.needs_attention()
                && app.prefs.package_notice_dismissed == advice.key()
                && ui.button("Show the reminder again").clicked()
            {
                app.prefs.package_notice_dismissed.clear();
                app.save_prefs();
            }
        });
    });
}
