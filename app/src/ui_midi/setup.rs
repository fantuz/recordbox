use crate::{app::App, midi, midi_csv::TrialProfile};
use eframe::egui;
use std::{path::PathBuf, sync::mpsc};

type Inventory = Result<Vec<midi::setup::FolderEntry>, String>;

#[derive(Default)]
pub(super) struct State {
    pub(super) open: bool,
    requested: Option<PathBuf>,
    choice_error: Option<String>,
    pending: Option<mpsc::Receiver<Inventory>>,
    result: Option<Inventory>,
}

impl State {
    fn scan(&mut self, path: Option<PathBuf>, ctx: &egui::Context) {
        self.requested = path.clone();
        self.pending = None;
        self.result = None;
        let Some(path) = path else { return };
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("midi-mapping-inventory".into())
            .spawn(move || {
                let _ = tx.send(midi::setup::inspect_folder(&path).map_err(|e| e.to_string()));
                ctx.request_repaint();
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(e) => self.result = Some(Err(e.to_string())),
        }
    }
}

pub(super) fn window(app: &mut App, ctx: &egui::Context) {
    let state = &mut app.midi.win.setup;
    if !state.open {
        return;
    }
    let prefs = &mut app.prefs.midi;
    if state.requested != prefs.mapping_folder {
        state.scan(prefs.mapping_folder.clone(), ctx);
    }
    if let Some(rx) = &state.pending {
        match rx.try_recv() {
            Ok(result) => {
                state.result = Some(result);
                state.pending = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.result = Some(Err("The inventory stopped. Choose Rescan folder to try again.".into()));
                state.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    let mut changed = false;
    let mut open = true;
    egui::Window::new("Controller setup").id(egui::Id::new("recordbox_controller_setup"))
        .open(&mut open).default_width(550.0).resizable(true).vscroll(true).order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            ui.label("recordbox matches the primary MIDI input when a controller connects. Reconnect the controller to apply setup changes. Your saved MIDI Learn assignments take priority.");
            ui.separator();
            ui.strong("Mapping folder");
            if let Some(path) = &prefs.mapping_folder { ui.label(path.display().to_string()); }
            else { ui.label("Using installed mappings."); }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Choose folder…").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().set_title("Folder containing .midi.csv mappings").pick_folder() {
                        let user_dir = app.midi.hub.as_ref().map(|h| h.user_dir.clone())
                            .unwrap_or_else(|| crate::db::data_dir().join("MidiMappings"));
                        match midi::setup::check_folder_choice(&folder, &user_dir) {
                            Ok(folder) => {
                                prefs.mapping_folder = Some(folder);
                                state.choice_error = None;
                                state.scan(prefs.mapping_folder.clone(), ctx);
                                changed = true;
                            }
                            Err(e) => state.choice_error = Some(e.to_string()),
                        }
                    }
                }
                if prefs.mapping_folder.is_some() {
                    if ui.button("Rescan folder").clicked() { state.scan(prefs.mapping_folder.clone(), ctx); }
                    if ui.button("Forget folder").clicked() {
                        prefs.mapping_folder = None; state.scan(None, ctx); changed = true;
                    }
                }
            });
            if let Some(error) = &state.choice_error { ui.label(error); }
            if state.pending.is_some() { ui.label("Reading MIDI mapping headers…"); }
            match &state.result {
                Some(Ok(rows)) => {
                    let usable = rows.iter().filter(|r| r.usable).count();
                    ui.collapsing(format!("{usable} usable of {} .midi.csv files", rows.len()), |ui| {
                        for row in rows { ui.label(format!("{} · {}", row.filename, row.description)); }
                    });
                }
                Some(Err(message)) => { ui.label(format!("Unable to read the mapping folder. {message}")); }
                None => {}
            }
            ui.label("A matching file in this folder takes priority over an installed factory mapping. recordbox reads the files in place.");
            ui.separator();
            changed |= ui.checkbox(&mut prefs.auto_profile, "Use a built-in test profile when a factory mapping is unavailable").changed();
            ui.collapsing("Available built-in profiles", |ui| {
                for profile in TrialProfile::all() {
                    let tip = match profile.provenance() {
                        Some((source, licence)) => format!("{}\n\nSource: {source}. Licence: {licence}.", profile.setup_tip()),
                        None => profile.setup_tip().to_owned(),
                    };
                    let name = if profile.is_template() { format!("{} · template", profile.template_menu_label()) } else { profile.model().to_owned() };
                    ui.label(name).on_hover_text(tip);
                }
            });
            ui.separator();
            ui.strong("Connected inputs");
            if let Some(hub) = &app.midi.hub {
                if ui.button("Retry MIDI ports").on_hover_text("Try unavailable inputs and feedback outputs now.").clicked() {
                    hub.retry_midi_ports();
                }
                let devices = hub.devices.lock().clone();
                if devices.is_empty() { ui.label("No MIDI controllers connected."); }
                for dev in devices {
                    ui.label(&dev.name);
                    ui.label(dev.mapping_summary());
                    if dev.needs_auth { ui.label("The native application uses a hardware handshake. Consult the controller manual for generic MIDI operation."); }
                }
                for name in &app.midi.paused_inputs { ui.label(format!("{name} · paused because multiple inputs share this name")); }
            } else { ui.label("MIDI input is inactive."); }
        });
    state.open = open;
    if changed {
        if let Some(hub) = &app.midi.hub {
            hub.set_auto_setup(&app.prefs.midi);
        }
        app.save_prefs();
    }
}
