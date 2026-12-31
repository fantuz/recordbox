use crate::ui_kit::WorkspaceWindow as _;
use crate::{app::App, midi, midi_csv::TrialProfile};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::atomic::Ordering::Relaxed,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

type Inventory = Result<Vec<midi::setup::FolderEntry>, String>;

#[derive(Default)]
pub(super) struct State {
    pub(super) open: bool,
    requested: Option<PathBuf>,
    choice_error: Option<String>,
    pending: Option<mpsc::Receiver<Inventory>>,
    result: Option<Inventory>,
    checked: Option<Arc<midi::Device>>,
    return_to: Option<std::sync::Weak<midi::Device>>,
}

impl State {
    fn stop_check(&mut self) {
        if let Some(device) = self.checked.take() {
            device.stop_input_check();
            // The report scrolled the input out of sight. On reopening,
            // return to that input only if it is still the same connection.
            self.return_to = Some(Arc::downgrade(&device));
        }
    }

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

impl Drop for State {
    fn drop(&mut self) {
        self.stop_check();
    }
}

fn check_status(mapped: bool, observed: bool) -> &'static str {
    match (mapped, observed) {
        (_, true) => "Seen",
        (true, false) => "Not seen",
        (false, false) => "Not mapped",
    }
}

#[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
fn direct_switch(
    ui: &mut egui::Ui,
    saved: &mut bool,
    forced: bool,
    label: &str,
    status: Option<String>,
) -> bool {
    let mut active = forced || *saved;
    let changed = ui
        .add_enabled(!forced, egui::Checkbox::new(&mut active, label))
        .changed();
    if changed {
        *saved = active;
    }
    if forced {
        ui.small("Enabled by a command-line flag for this session.");
    }
    if active {
        ui.label(status.as_deref().unwrap_or("Controller input is inactive."));
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    changed
}

#[cfg(all(test, any(feature = "rmx-hid", feature = "x1-usb")))]
#[test]
fn direct_input_switch_honours_session_flags_without_overwriting_preferences() {
    let ctx = egui::Context::default();
    let mut saved = false;
    let mut click = |forced| {
        let mut point = egui::Pos2::ZERO;
        for press in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput::default();
            if let Some(pressed) = press {
                input.events.push(egui::Event::PointerMoved(point));
                input.events.push(egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    point = ui.next_widget_position() + egui::vec2(8.0, 8.0);
                    direct_switch(ui, &mut saved, forced, "USB", Some("Searching…".into()));
                });
            });
        }
        saved
    };
    assert!(!click(true));
    assert!(click(false));
    assert!(click(true));
    assert!(!click(false));
}

/// MIDI clock output (#318). True when a setting to save changed; the clock follows every
/// change at once.
fn clock_section(
    ui: &mut egui::Ui,
    prefs: &mut midi::clock_out::ClockPrefs,
    clock: &mut midi::clock_out::Service,
) -> bool {
    use midi::clock_out::{OFFSET_MAX_MS, OFFSET_MIN_MS};
    ui.strong("MIDI clock output");
    ui.label("Send 24 MIDI clocks per beat at the master deck’s tempo to one output, for an effects unit’s tempo-synced effects.");
    clock.want_outputs();
    let Some(view) = clock.view() else {
        ui.label("MIDI is inactive.");
        return false;
    };
    let mut save = ui.checkbox(&mut prefs.enabled, "Send MIDI clock").changed();
    ui.label("Output");
    for output in &view.outputs {
        let label = match &output.feedback_of {
            Some(controller) => format!("{} · feedback of {controller}", output.name),
            None => output.name.clone(),
        };
        if ui.radio(prefs.port == output.name, label).clicked() && prefs.port != output.name {
            prefs.port = output.name.clone();
            save = true;
        }
    }
    if view.outputs.is_empty() {
        ui.label("No MIDI outputs found.");
    }
    if !prefs.port.is_empty() && !view.outputs.iter().any(|o| o.name == prefs.port) {
        let _ = ui.radio(true, format!("{} · not connected", prefs.port));
    }
    if let Some(controller) = view
        .outputs
        .iter()
        .find(|o| o.name == prefs.port)
        .and_then(|o| o.feedback_of.as_deref())
    {
        ui.small(if cfg!(windows) {
            format!("Windows lets one connection use an output: {controller}’s lamps stay off while the clock uses it.")
        } else {
            format!("{controller}’s lamps keep working alongside the clock.")
        });
    }
    save |= ui
        .checkbox(
            &mut prefs.transport,
            "Send Start and Stop with the master deck",
        )
        .changed();
    let mut live = false;
    ui.horizontal_wrapped(|ui| {
        ui.label("Clock delay");
        let delay = ui.add(
            egui::DragValue::new(&mut prefs.offset_ms)
                .range(OFFSET_MIN_MS..=OFFSET_MAX_MS)
                .speed(0.5)
                .suffix(" ms"),
        );
        live = delay.changed();
        save |= delay.drag_stopped() || (delay.changed() && !delay.dragged());
    });
    ui.label(view.line());
    if prefs.enabled {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    if save || live {
        clock.configure(prefs);
    }
    save
}

#[cfg(feature = "x1-usb")]
pub(super) fn x1_assignments(ui: &mut egui::Ui, prefs: &mut midi::MidiPrefs) -> bool {
    use midi::X1Browse;
    use midi::X1Button::*;
    let previous = (prefs.x1_shift, prefs.x1_browse);
    ui.strong("BROWSE wheels");
    for (heading, options) in [
        (
            "Turn for volume · SHIFT to browse",
            &[
                (X1Browse::Selected, "Selected deck (default)"),
                (X1Browse::Side, "A/B by side"),
            ][..],
        ),
        (
            "Turn to browse · SHIFT for",
            &[
                (X1Browse::ShiftSelected, "Selected deck volume"),
                (X1Browse::ShiftSide, "A/B volume"),
                (X1Browse::Beat, "Beat FX"),
            ][..],
        ),
    ] {
        let row = ui.label(heading);
        ui.horizontal_wrapped(|ui| {
            for &(mode, label) in options {
                ui.selectable_value(&mut prefs.x1_browse, mode, label)
                    .labelled_by(row.id);
            }
        });
    }
    ui.small(match prefs.x1_browse {
        X1Browse::Beat => "SHIFT + turn changes the beat for FX1 on the left or FX2 on the right.",
        X1Browse::Selected | X1Browse::ShiftSelected => "Both wheels adjust the selected deck’s channel fader. External mixer mode disables volume control.",
        X1Browse::Side | X1Browse::ShiftSide => "The left wheel adjusts deck A’s channel fader and the right adjusts deck B’s. External mixer mode disables volume control.",
    });
    ui.small("Push to load. SHIFT + push still goes back or forward.");
    ui.separator();
    ui.strong("SHIFT + FX buttons");
    let layout = &mut prefs.x1_shift;
    ui.horizontal_wrapped(|ui| {
        ui.label("Both decks");
        ui.selectable_value(
            layout,
            [[Vocal, Inst, Drums, Bass]; 2],
            "Vocal · Inst · Drums · Bass",
        );
        ui.selectable_value(layout, [[Vocal, Inst, Bass, Drums]; 2], "Screen order")
            .on_hover_text("Vocal · Inst · Bass · Drums");
        ui.selectable_value(layout, [[Fx; 4]; 2], "Reset to FX");
    });
    ui.small("FX restores tap beat on ON and effect selection on 1–3. Without SHIFT the FX controls stay the same.");
    for (deck, name) in layout.iter_mut().zip(["Deck A · FX1", "Deck B · FX2"]) {
        let heading = ui.strong(name);
        for (assignment, button) in
            deck.iter_mut()
                .zip(["SHIFT + ON", "SHIFT + 1", "SHIFT + 2", "SHIFT + 3"])
        {
            ui.horizontal_wrapped(|ui| {
                let row = ui.add_sized(
                    [82.0, ui.spacing().interact_size.y],
                    egui::Label::new(button),
                );
                for (action, label) in [
                    (Fx, "FX"),
                    (Vocal, "Vocal"),
                    (Inst, "Inst"),
                    (Drums, "Drums"),
                    (Bass, "Bass"),
                    (Off, "Off"),
                ] {
                    ui.selectable_value(assignment, action, label)
                        .labelled_by(heading.id)
                        .labelled_by(row.id);
                }
            });
        }
    }
    ui.small("Hold SHIFT to mute or restore one stem at a time. A bright lamp means the part is enabled. These buttons ignore SOLO and keep bass separate from instruments.");
    (prefs.x1_shift, prefs.x1_browse) != previous
}

fn show_check(ui: &mut egui::Ui, dev: &midi::Device) {
    let report = dev.input_check_report();
    let remaining = report.remaining(Instant::now());
    let connected = dev.alive.load(Relaxed);
    ui.strong(format!("Input check · {}", dev.name));
    if !connected {
        ui.label("Input disconnected. Reconnect, then check the new connection.");
    } else if remaining.is_zero() {
        ui.label("Check ended. “Not seen” does not mean unsupported.");
    } else {
        ui.label(format!(
            "{} s left. Press Play and Cue; turn both ways; touch and lift off.",
            remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)
        ));
        ui.ctx().request_repaint_after(Duration::from_millis(150));
    }
    ui.label(format!("Input packets seen: {}", report.packets));
    if !report.decks.iter().any(|d| d.any_mapped()) {
        ui.label("The selected mapping has no supported deck transport or jog rows to check.");
        return;
    }
    for (index, d) in report
        .decks
        .into_iter()
        .enumerate()
        .filter(|(_, d)| d.any_mapped())
    {
        ui.label(format!("Deck {}", index + 1));
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Play: {}", check_status(d.play_mapped, d.play)));
            ui.label(format!("Cue: {}", check_status(d.cue_mapped, d.cue)));
            let mut show_rotation = |label: &str, motion: midi::input_check::RotationCheck| {
                ui.label(format!(
                    "{label} +: {}",
                    check_status(motion.mapped, motion.positive)
                ));
                ui.label(format!(
                    "{label} −: {}",
                    check_status(motion.mapped, motion.negative)
                ));
            };
            match (d.rim.mapped, d.platter.mapped) {
                (true, true) => {
                    show_rotation("Rim", d.rim);
                    show_rotation("Platter", d.platter);
                }
                (true, false) => show_rotation("Jog", d.rim),
                _ => show_rotation("Jog", d.platter),
            }
            ui.label(format!("Touch: {}", check_status(d.touch_mapped, d.touch)));
            ui.label(format!(
                "Release: {}",
                check_status(d.touch_mapped, d.release)
            ));
        });
    }
}

pub(super) fn window(app: &mut App, ctx: &egui::Context) {
    #[cfg(test)]
    let positions = &mut app.midi.win.at;
    let state = &mut app.midi.win.setup;
    if !state.open {
        state.stop_check();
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
                state.result = Some(Err(
                    "The inventory stopped. Choose Rescan folder to try again.".into(),
                ));
                state.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    let mut changed = false;
    let mut open = true;
    egui::Window::new("Controller setup").id(egui::Id::new("recordbox_controller_setup"))
        .open(&mut open).default_size(egui::vec2(550.0, 600.0)).resizable(true).vscroll(true).order(egui::Order::Tooltip)
        .show_workspace(ctx, "controller", |ui| {
            ui.label("recordbox matches the primary MIDI input when a controller connects. Reconnect to change MIDI mappings. Your saved MIDI Learn assignments take priority.");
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
                if !devices.is_empty() {
                    ui.label("Input checks listen without editing mappings or sending test messages. The controls still operate normally; use a stopped or empty setup.");
                }
                if devices.is_empty() { ui.label("No MIDI controllers connected."); }
                let mut focus_report = false;
                let return_to = state.return_to.take().and_then(|dev| dev.upgrade());
                for dev in devices {
                    ui.label(&dev.name);
                    ui.label(dev.mapping_summary());
                    if dev.needs_auth { ui.label("The native application uses a hardware handshake. Consult the controller manual for generic MIDI operation."); }
                    let button = ui.push_id(Arc::as_ptr(&dev), |ui| ui.button("Check this input")).inner;
                    if return_to.as_ref().is_some_and(|last| Arc::ptr_eq(last, &dev)) {
                        button.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                    }
                    #[cfg(test)]
                    positions.insert(format!("check_input:{}", dev.name), button.rect.center());
                    if button.clicked() {
                        state.stop_check();
                        state.return_to = None;
                        dev.start_input_check();
                        state.checked = Some(dev);
                        focus_report = true;
                    }
                }
                if let Some(dev) = state.checked.clone() {
                    ui.separator();
                    let report = ui.scope(|ui| show_check(ui, &dev)).response;
                    if focus_report {
                        report.scroll_to_me_animation(Some(egui::Align::Min), egui::style::ScrollAnimation::none());
                    }
                    let remaining = dev.input_check_report().remaining(Instant::now());
                    if dev.alive.load(Relaxed) && !remaining.is_zero() && ui.button("Stop check").clicked() {
                        dev.stop_input_check();
                    }
                }
                for name in &app.midi.paused_inputs { ui.label(format!("{name} · paused because multiple inputs share this name")); }
            } else { ui.label("MIDI input is inactive."); }
            #[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
            {
                ui.separator();
                ui.strong("Direct controller input");
                ui.label("Changes take effect immediately. Direct input uses a built-in map.");
                let hub = app.midi.hub.as_ref();
                #[cfg(feature = "rmx-hid")]
                {
                    changed |= direct_switch(ui, &mut prefs.rmx_hid, midi::rmx_hid::requested(),
                        "Hercules DJ Console Rmx · HID", hub.map(|h| h.rmx_status()));
                    ui.small("Enabling HID hides the original Rmx MIDI port until you switch it off.");
                }
                #[cfg(feature = "x1-usb")]
                {
                    changed |= direct_switch(ui, &mut prefs.x1_usb, midi::x1_usb::requested(),
                        "Traktor Kontrol X1 MK1 · USB", hub.map(|h| h.x1_status()));
                    #[cfg(target_os = "windows")]
                    ui.small("The original X1 requires WinUSB. Check its driver in Device Manager.");
                    ui.collapsing("X1 MK1 · Wheels and SHIFT assignments", |ui| {
                        changed |= x1_assignments(ui, prefs);
                    });
                }
            }
            ui.separator();
            changed |= clock_section(ui, &mut prefs.clock, &mut app.midi.clock);
        });
    state.open = open;
    if !open {
        state.stop_check();
    }
    if changed {
        if let Some(hub) = &app.midi.hub {
            hub.set_auto_setup(&app.prefs.midi);
            #[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
            hub.configure_direct(&app.prefs.midi);
        }
        app.save_prefs();
    }
}
