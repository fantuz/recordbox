//! Imported FLX performance controls. The FLX10 sends numbered banks. Its
//! manual lists their defaults, and the Pad Editor can reassign each bank.
use super::{Act, App, Hub, Led, Registry, Tab, Val, T_BUTTON, T_PAD};
use crate::pads::{PadMode, PadsPrefs};
use crate::ui_sampler::SlotPrefs;
use std::sync::{atomic::AtomicBool, Arc};

const DEFAULTS: [&str; 8] = ["HotCue", "PadFx1", "BeatJump", "Sampler", "Keyboard", "PadFx2", "BeatLoop", "KeyShift"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout([Option<&'static str>; 8]);

impl Default for Layout {
    fn default() -> Self { Self(DEFAULTS.map(Some)) }
}

impl Layout {
    fn from_prefs(prefs: &PadsPrefs) -> Self {
        let assigned = prefs.editor_modes.get(usize::from(prefs.editor_assign.min(1)));
        Self(std::array::from_fn(|i| match assigned.and_then(|a| a.get(i)).map(String::as_str) {
            None | Some("") => Some(DEFAULTS[i]),
            Some(name) => DEFAULTS.iter().copied().find(|known| name.eq_ignore_ascii_case(known)),
        }))
    }

    // The outer None identifies ordinary, non-numbered rows. A zero tag on a
    // numbered row keeps an unassigned/undocumented control inactive.
    pub(super) fn tag(self, reg: &Registry, name: &str) -> Option<u32> {
        let (name, shift) = name.strip_suffix("+Shift").map_or((name, false), |n| (n, true));
        let (command, suffix) = name.rsplit_once("PadMode")?;
        let [number @ b'1'..=b'8'] = *suffix.as_bytes() else { return None };
        let Some(mode) = self.0[usize::from(number - b'1')] else { return Some(0) };
        if command.is_empty() { return Some(if shift { 0 } else { reg.tag(mode) }); }
        if let Some(pad) = command.strip_prefix("PAD").and_then(|n| n.strip_suffix('_')).and_then(|n| n.parse::<u8>().ok()) {
            let limit = if matches!(mode, "Sampler" | "Keyboard" | "KeyShift" | "BeatJump") { 8 } else { 16 };
            // FLX10 documents shift for Hot Cue deletion and Sampler stop/load.
            // The Keyboard delete gestures published for GRV6 are model-specific.
            if !(1..=limit).contains(&pad) || shift && !matches!(mode, "HotCue" | "Sampler") { return Some(0); }
            let modifier = if shift { "+Shift" } else { "" };
            return Some(reg.tag(&format!("PAD{pad}_{mode}{modifier}")));
        }
        let side = match command {
            "PageLeft_" if !shift => "Left",
            "PageRight_" if !shift => "Right",
            _ => return None,
        };
        let action = match mode {
            "HotCue" | "BeatLoop" => format!("Flx{side}{mode}Page"),
            "PadFx1" | "PadFx2" => format!("Page{side}_{mode}"),
            _ => format!("Parameter1{side}_{mode}"),
        };
        Some(reg.tag(&action))
    }
}

pub(super) fn layout_for(port: &str) -> Option<Layout> {
    (crate::midi_csv::imported_model(port) == Some("DDJ-FLX10")).then(Layout::default)
}

pub(super) fn sync_layouts(prefs: &PadsPrefs, hub: &Hub) {
    let devices = hub.devices.lock();
    if !devices.iter().any(|d| d.flx_layout.is_some()) { return; }
    let next = Layout::from_prefs(prefs);
    let changed: Vec<_> = devices.iter().filter(|d| d.flx_layout.as_ref().is_some_and(|layout| *layout.lock() != next)).cloned().collect();
    drop(devices);
    for dev in changed {
        // Reuse the mapping editor's held-action release when a bank changes.
        hub.edit_mapping(&dev, |_| *dev.flx_layout.as_ref().unwrap().lock() = next);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Page(PadMode, bool),
    PadSelect,
    ScratchPad(u8),
    ScratchUnload,
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    for (family, mode) in [("HotCue", PadMode::HotCue), ("BeatLoop", PadMode::BeatLoop)] {
        for (side, right) in [("Left", false), ("Right", true)] {
            add(Tab::None, "", "", &format!("Flx{side}{family}Page"), T_BUTTON, true, Act::Flx(Action::Page(mode, right)));
        }
    }
    add(Tab::Pad, "Sampler", "Sample Scratch Mode", "SampleScratch", T_BUTTON, true, Act::PadMode(PadMode::SamplerScratch.code()));
    for i in 0..8 {
        let n = i + 1;
        add(Tab::Pad, "Sampler", &format!("Sample Scratch {n}"), &format!("PAD{n}_SampleScratch"), T_PAD, true, Act::Flx(Action::ScratchPad(i)));
        add(Tab::None, "", "", &format!("PAD{n}_SampleScratch+Shift"), T_PAD, true, Act::Flx(Action::ScratchUnload));
    }
    add(Tab::None, "", "", "PadModeSelect", T_BUTTON, true, Act::Flx(Action::PadSelect));
}

struct Launch {
    pad: u8,
    slot: SlotPrefs,
    load: Arc<AtomicBool>,
    started: bool,
}

#[derive(Default)]
pub(super) struct State {
    selecting: [bool; 4],
    scratch: [Option<Launch>; 4],
}

fn slot_index(app: &App, deck: u8, pad: u8) -> usize {
    usize::from(app.prefs.sampler.bank.min(3)) * 16 + usize::from(pad) + if deck % 2 == 1 && app.prefs.sampler.slots16 { 8 } else { 0 }
}

pub(super) fn selected(app: &mut App, device: &str, n: u8, act: Act) {
    if matches!(act, Act::PadMode(_) | Act::Stub(super::Stub::PadFxMode(_))) && crate::midi_csv::imported_model(device) == Some("DDJ-FLX2") {
        app.midi.flx.selecting[usize::from(n)] = false;
    }
}

impl Action {
    pub(super) fn apply(self, app: &mut App, n: u8, value: Val) {
        let Val::On(down, _) = value else { return };
        let ni = usize::from(n);
        match self {
            Self::ScratchPad(pad) if !down => {
                let pending = &mut app.midi.flx.scratch[ni];
                if pending.as_ref().is_some_and(|p| p.pad == pad && p.slot.gate) {
                    let launch = pending.take().unwrap();
                    if launch.started && Arc::ptr_eq(&launch.load, &app.deck_of(n).cancel_work) {
                        app.with_deck(n, |a| a.cue_up());
                    }
                }
            }
            _ if !down => {}
            Self::Page(mode, right) => {
                app.with_deck(n, |a| a.deck.x.pad_page = u8::from(right));
                app.pads.deck[ni].scroll[usize::from(mode.value())] = Some(if right { 1.0 } else { 0.0 });
            }
            Self::PadSelect => { app.midi.flx.selecting[ni] = !app.midi.flx.selecting[ni]; }
            Self::ScratchUnload => app.with_deck(n, |a| {
                if a.deck_options.disable_load || a.prefs.deck_load_lock && a.playing() && a.pos() < a.deck.duration - 0.05 { return; }
                a.midi.flx.scratch[ni] = None;
                a.unload_track();
            }),
            Self::ScratchPad(pad) => {
                let Some(slot) = app.prefs.sampler.slots.get(slot_index(app, n, pad)).cloned().flatten() else { return };
                if slot.track <= 0 || app.deck_options.disable_load { return; }
                let before = app.deck_of(n).cancel_work.clone();
                app.with_deck(n, |a| a.load_track_here(slot.track));
                let deck = app.deck_of(n);
                if deck.track == Some(slot.track) && !Arc::ptr_eq(&before, &deck.cancel_work) {
                    app.midi.flx.scratch[ni] = Some(Launch { pad, slot, load: deck.cancel_work.clone(), started: false });
                }
            }
        }
    }

    pub(super) fn led(self, app: &App, n: u8) -> Option<Led> {
        let selected = match self {
            Self::PadSelect => app.midi.flx.selecting[usize::from(n)],
            Self::ScratchPad(pad) => app.prefs.sampler.slots.get(slot_index(app, n, pad)).is_some_and(|s| s.as_ref().is_some_and(|s| s.track > 0)),
            _ => return None,
        };
        Some(if selected { Led::On } else { Led::Off })
    }
}

// Loading is asynchronous. Use the deck's unique load token even on a reload
// of the same track, so a later GUI load cannot be started by an earlier pad.
pub(super) fn finish_scratch(app: &mut App) {
    for n in 0..4u8 {
        let ni = usize::from(n);
        let Some(mut launch) = app.midi.flx.scratch[ni].take() else { continue };
        let deck = app.deck_of(n);
        if !Arc::ptr_eq(&launch.load, &deck.cancel_work) || deck.track != Some(launch.slot.track)
            || !app.performance() || n >= app.deck_count() || app.deck_options.disable_play { continue; }
        if launch.started || deck.loading.is_some() {
            app.midi.flx.scratch[ni] = Some(launch);
            continue;
        }
        if deck.audio.is_none() { continue; }
        app.with_deck(n, |a| {
            let start = if launch.slot.looped { 0.0 } else { f64::from(launch.slot.offset_ms) / 1000.0 }.clamp(0.0, a.deck.duration);
            a.seek(start);
            a.deck.cue_point = start;
            if a.deck.x.beat_sync != launch.slot.sync { a.toggle_beat_sync(); }
            if launch.slot.looped && a.deck.duration > start {
                let range = (start, a.deck.duration);
                a.deck.last_loop = Some(range);
                a.player.state.lock().loop_range = Some(range);
            }
            if launch.slot.gate { a.deck.cue_preview = true; }
            a.set_playing(true);
        });
        if launch.slot.gate {
            launch.started = true;
            app.midi.flx.scratch[ni] = Some(launch);
        }
    }
}
