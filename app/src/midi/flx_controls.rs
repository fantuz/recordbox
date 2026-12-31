//! Imported FLX performance controls, and the numbered pad banks of the controllers that
//! rekordbox's Pad Editor configures. The DDJ-FLX10, DDJ-800, DDJ-1000, DDJ-XP1, DDJ-XP2,
//! DJM-S7 and DJM-S11 name their pad rows by pad mode number (`PAD3_PadMode2`). The Pad
//! Editor assigns a mode to each of the eight numbers; the manuals list the defaults.
use super::{Act, App, Device, Hub, Led, Registry, Tab, Val, T_BUTTON, T_PAD};
use crate::pads::{PadMode, PadsPrefs};
use crate::ui_sampler::SlotPrefs;
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    Arc,
};

#[cfg(test)]
mod family_tests;
#[cfg(test)]
mod flx10_tests;
#[cfg(test)]
mod flx6_tests;
#[cfg(test)]
mod pad_editor_tests;
#[cfg(test)]
mod tests;

const DEFAULTS: [&str; 8] = [
    "HotCue", "PadFx1", "BeatJump", "Sampler", "Keyboard", "PadFx2", "BeatLoop", "KeyShift",
];

/// Pad Editor modes a numbered bank can act as, as `(Mode.pad.csv function, action family)`.
/// A number assigned to USER 1 to 8 selects that mode and its pads play the mode's items;
/// one assigned to STEMS switches the four parts with pads 1 to 4 (#323).
const MODES: [(&str, &str); 21] = [
    ("HotCue", "HotCue"),
    ("PadFx1", "PadFx1"),
    ("BeatJump", "BeatJump"),
    ("Sampler", "Sampler"),
    ("Keyboard", "Keyboard"),
    ("PadFx2", "PadFx2"),
    ("BeatLoop", "BeatLoop"),
    ("KeyShift", "KeyShift"),
    ("Slicers", "Slicer"),
    ("ActiveCensor", "ActiveCensor"),
    ("SequenceCall", "SequenceCall"),
    ("SampleScratch", "SampleScratch"),
    ("Stems", "Stems"),
    ("User1", "User1"),
    ("User2", "User2"),
    ("User3", "User3"),
    ("User4", "User4"),
    ("User5", "User5"),
    ("User6", "User6"),
    ("User7", "User7"),
    ("User8", "User8"),
];

/// STEMS pads 1 to 4: VOCAL, INST, BASS and DRUMS, the order the keyboard's STEMS pads use
/// (`keycmd::pad`).
const STEM_PADS: [&str; 4] = [
    "ActivePartVocal",
    "ActivePartInst",
    "ActivePartBass",
    "ActivePartDrums",
];

/// The USER mode (1..8) an action family names, if it names one.
fn user_number(mode: &str) -> Option<u8> {
    mode.strip_prefix("User")
        .and_then(|n| n.parse::<u8>().ok())
        .filter(|n| (1..=8).contains(n))
}

/// How a model lays out the numbered rows of a bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    /// DDJ-FLX10: eight pads per deck; the page buttons turn a page and Shift with a
    /// Sampler pad stops or loads the slot (desktop manual pp. 51–56).
    Flx10,
    /// DDJ-800, DDJ-1000, DJM-S7 and DJM-S11: eight pads per deck; the page buttons turn a
    /// page and Shift with a Sampler pad stops the slot.
    Eight,
    /// DDJ-XP1 and DDJ-XP2: sixteen pads per deck, so every hot cue and loop size has its
    /// own pad. The page buttons call the mode's first parameter instead: memory cue
    /// call, FX beat, jump range or sampler bank.
    Sixteen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    modes: [Option<&'static str>; 8],
    family: Family,
}

impl Default for Layout {
    fn default() -> Self {
        Self::of(Family::Flx10)
    }
}

impl Layout {
    const fn of(family: Family) -> Self {
        Self {
            modes: [
                Some(DEFAULTS[0]),
                Some(DEFAULTS[1]),
                Some(DEFAULTS[2]),
                Some(DEFAULTS[3]),
                Some(DEFAULTS[4]),
                Some(DEFAULTS[5]),
                Some(DEFAULTS[6]),
                Some(DEFAULTS[7]),
            ],
            family,
        }
    }

    /// The same model with the Pad Editor's current assignment.
    fn with_prefs(self, prefs: &PadsPrefs) -> Self {
        let assigned = prefs
            .editor_modes
            .get(usize::from(prefs.editor_assign.min(1)));
        Self {
            modes: std::array::from_fn(|i| {
                match assigned.and_then(|a| a.get(i)).map(String::as_str) {
                    None | Some("") => Some(DEFAULTS[i]),
                    Some(name) => MODES
                        .iter()
                        .find(|(editor, _)| name.eq_ignore_ascii_case(editor))
                        .map(|&(_, family)| family),
                }
            }),
            family: self.family,
        }
    }

    #[cfg(test)]
    fn from_prefs(prefs: &PadsPrefs) -> Self {
        Self::default().with_prefs(prefs)
    }

    // The outer None identifies ordinary, non-numbered rows. A zero tag on a
    // numbered row keeps an unassigned/undocumented control inactive.
    pub(super) fn tag(self, reg: &Registry, name: &str) -> Option<u32> {
        let (name, shift) = name
            .strip_suffix("+Shift")
            .map_or((name, false), |n| (n, true));
        let (command, suffix) = name.rsplit_once("PadMode")?;
        let [number @ b'1'..=b'8'] = *suffix.as_bytes() else {
            return None;
        };
        let Some(mode) = self.modes[usize::from(number - b'1')] else {
            return Some(0);
        };
        if command.is_empty() {
            return Some(match (shift, user_number(mode)) {
                (true, _) => 0,
                (false, Some(user)) => reg.tag(&format!("FlxUserMode{user}")),
                (false, None) => reg.tag(mode),
            });
        }
        if let Some(pad) = command
            .strip_prefix("PAD")
            .and_then(|n| n.strip_suffix('_'))
            .and_then(|n| n.parse::<u8>().ok())
        {
            return Some(self.pad_tag(reg, mode, pad, shift));
        }
        let side = match command {
            "PageLeft_" if !shift => "Left",
            "PageRight_" if !shift => "Right",
            _ => return None,
        };
        let action = match (self.family, mode) {
            // What rekordbox does with these is not verified: inactive.
            (_, "SequenceCall" | "Stems") => return Some(0),
            (_, m) if user_number(m).is_some() => return Some(0),
            (_, "SampleScratch") => format!("Parameter1{side}_Sampler"),
            // Sixteen pads show every hot cue, FX and loop size at once.
            (Family::Sixteen, "BeatLoop") => return Some(0),
            (Family::Sixteen, _) => format!("Parameter1{side}_{mode}"),
            (_, "HotCue" | "BeatLoop") => format!("Flx{side}{mode}Page"),
            (_, "PadFx1" | "PadFx2") => format!("Page{side}_{mode}"),
            _ => format!("Parameter1{side}_{mode}"),
        };
        Some(reg.tag(&action))
    }

    /// One numbered pad row. Shift follows the named rows rekordbox resolves the numbers
    /// to: in Keyboard mode Shift with pads 1 to 6 deletes that hot cue and pads 7 and 8
    /// turn the page; in Key Shift mode pads 7 and 8 turn the page; Beat Loop, Key Shift
    /// pads 1 to 6 and Slicer pads other than 5 and 6 have no shifted function.
    fn pad_tag(self, reg: &Registry, mode: &str, pad: u8, shift: bool) -> u32 {
        if !(1..=16).contains(&pad) {
            return 0;
        }
        // A USER mode has sixteen items: a pad plays the item of its number (#323). Shift
        // with it is not verified and stays inactive.
        if let Some(user) = user_number(mode) {
            return if shift {
                0
            } else {
                reg.tag(&format!("FlxUser{user}Pad{pad}"))
            };
        }
        if mode == "Stems" {
            return match (shift, pad) {
                (false, 1..=4) => reg.tag(STEM_PADS[usize::from(pad - 1)]),
                _ => 0,
            };
        }
        // E1 publishes two wire pages for all banks. These four modes change a
        // software range or bank while keeping eight pads.
        let folded = (pad - 1) % 8 + 1;
        let name = match mode {
            "Sampler" if shift && self.family == Family::Flx10 => {
                format!("FlxSamplerStopOrLoad{folded}")
            }
            "Sampler" | "BeatJump" => {
                format!("PAD{folded}_{mode}{}", if shift { "+Shift" } else { "" })
            }
            "Keyboard" | "KeyShift" if shift => match folded {
                7 => format!("Parameter1Left_{mode}"),
                8 => format!("Parameter1Right_{mode}"),
                _ if mode == "Keyboard" => format!("PAD{folded}_Keyboard+Shift"),
                _ => return 0,
            },
            "Keyboard" | "KeyShift" => format!("PAD{folded}_{mode}"),
            "BeatLoop" if shift => return 0,
            "HotCue" | "PadFx1" | "PadFx2" | "BeatLoop" => {
                format!("PAD{pad}_{mode}{}", if shift { "+Shift" } else { "" })
            }
            // Eight-item modes have no second page.
            _ if pad > 8 => return 0,
            "Slicer" if shift && !matches!(pad, 5 | 6) => return 0,
            _ => format!("PAD{pad}_{mode}{}", if shift { "+Shift" } else { "" }),
        };
        reg.tag(&name)
    }
}

/// The numbered layout of a connected primary port, or of a mapping file's header.
pub(super) fn layout_for(port: &str) -> Option<Layout> {
    const MODELS: [(&str, Family); 7] = [
        ("DDJ-FLX10", Family::Flx10),
        ("DDJ-800", Family::Eight),
        ("DDJ-1000", Family::Eight),
        ("DJM-S7", Family::Eight),
        ("DJM-S11", Family::Eight),
        ("DDJ-XP1", Family::Sixteen),
        ("DDJ-XP2", Family::Sixteen),
    ];
    MODELS
        .iter()
        .find(|(model, _)| crate::midi_csv::factory_matches(port, model))
        .map(|&(_, family)| Layout::of(family))
}

pub(super) fn remap_offs(
    dev: &Device,
    map: &crate::midi_map::MidiMap,
    old: Option<Layout>,
) -> Vec<([u8; 3], i32)> {
    let (Some(old), Some(layout)) = (old, &dev.flx_layout) else {
        return vec![];
    };
    let new = *layout.lock();
    if old == new || !dev.has_output() {
        return vec![];
    }
    let reg = super::registry();
    let mut offs = Vec::new();
    for row in &map.outputs {
        let Some(tag) = old.tag(reg, &row.name).filter(|&tag| tag != 0) else {
            continue;
        };
        if new.tag(reg, &row.name) == Some(tag) {
            continue;
        }
        let neutral = u16::from(map.led_message(row, 0)[2]);
        if let Some((first, fine)) = dev.feedback.messages(row, neutral) {
            offs.push((first, row.opts.priority));
            offs.extend(fine.map(|packet| (packet, row.opts.priority)));
        }
    }
    offs
}

pub(super) fn sync_layouts(prefs: &PadsPrefs, hub: &Hub) {
    let devices = hub.devices.lock();
    if !devices.iter().any(|d| d.flx_layout.is_some()) {
        return;
    }
    let changed: Vec<_> = devices
        .iter()
        .filter_map(|d| {
            let current = *d.flx_layout.as_ref()?.lock();
            let next = current.with_prefs(prefs);
            (current != next).then(|| (d.clone(), next))
        })
        .collect();
    drop(devices);
    for (dev, next) in changed {
        // Reuse the mapping editor's held-action release when a bank changes.
        hub.edit_mapping(&dev, |_| *dev.flx_layout.as_ref().unwrap().lock() = next);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    ForwardAndLoad,
    Page(PadMode, bool),
    PadSelect,
    SamplerShift(u8),
    ScratchPad(u8),
    ScratchUnload,
    /// A pad of a numbered bank whose number the Pad Editor assigns to a USER mode: USER
    /// `.0` (0..7), pad `.1` (0..15) (#323).
    UserPad(u8, u8),
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    add(
        Tab::Browse,
        "",
        "Forward and Load",
        "ForwardAndLoad",
        T_BUTTON,
        true,
        Act::Flx(Action::ForwardAndLoad),
    );
    for (family, mode) in [("HotCue", PadMode::HotCue), ("BeatLoop", PadMode::BeatLoop)] {
        for (side, right) in [("Left", false), ("Right", true)] {
            add(
                Tab::None,
                "",
                "",
                &format!("Flx{side}{family}Page"),
                T_BUTTON,
                true,
                Act::Flx(Action::Page(mode, right)),
            );
        }
    }
    add(
        Tab::Pad,
        "Sampler",
        "Sample Scratch Mode",
        "SampleScratch",
        T_BUTTON,
        true,
        Act::PadMode(PadMode::SamplerScratch.code()),
    );
    for i in 0..8 {
        let n = i + 1;
        add(
            Tab::None,
            "",
            "",
            &format!("FlxSamplerStopOrLoad{n}"),
            T_PAD,
            true,
            Act::Flx(Action::SamplerShift(i)),
        );
        add(
            Tab::Pad,
            "Sampler",
            &format!("Sample Scratch {n}"),
            &format!("PAD{n}_SampleScratch"),
            T_PAD,
            true,
            Act::Flx(Action::ScratchPad(i)),
        );
        add(
            Tab::None,
            "",
            "",
            &format!("PAD{n}_SampleScratch+Shift"),
            T_PAD,
            true,
            Act::Flx(Action::ScratchUnload),
        );
    }
    add(
        Tab::None,
        "",
        "",
        "PadModeSelect",
        T_BUTTON,
        true,
        Act::Flx(Action::PadSelect),
    );
    // A number assigned to USER 1 to 8 (#323): its mode button and its sixteen pads, for
    // the numbered rows only (`Layout::tag`).
    for user in 0..8u8 {
        add(
            Tab::None,
            "",
            "",
            &format!("FlxUserMode{}", user + 1),
            T_BUTTON,
            true,
            Act::PadMode(PadMode::User(user).code()),
        );
        for pad in 0..16u8 {
            add(
                Tab::None,
                "",
                "",
                &format!("FlxUser{}Pad{}", user + 1, pad + 1),
                T_PAD,
                true,
                Act::Flx(Action::UserPad(user, pad)),
            );
        }
    }
}

struct Launch {
    pad: u8,
    slot: SlotPrefs,
    load: Arc<AtomicBool>,
    started: bool,
}

#[derive(Default)]
pub(super) struct State {
    scratch: [Option<Launch>; 4],
}

fn slot_index(app: &App, deck: u8, pad: u8) -> usize {
    usize::from(app.prefs.sampler.bank.min(3)) * 16
        + usize::from(pad)
        + if deck % 2 == 1 && app.prefs.sampler.slots16 {
            8
        } else {
            0
        }
}

pub(super) fn selected(hub: &Hub, device: &str, n: u8, act: Act) {
    if matches!(act, Act::PadMode(_) | Act::Stub(super::Stub::PadFxMode(_))) {
        if let Some(dev) = hub.device(device) {
            dev.flx_selecting[usize::from(n)].store(false, Relaxed);
        }
    }
}

impl Action {
    pub(super) fn apply(self, app: &mut App, hub: &Hub, device: &str, n: u8, value: Val) {
        let Val::On(down, _) = value else { return };
        let ni = usize::from(n);
        match self {
            Self::ScratchPad(pad) if !down => {
                let pending = &mut app.midi.flx.scratch[ni];
                if pending
                    .as_ref()
                    .is_some_and(|p| p.pad == pad && p.slot.gate)
                {
                    let launch = pending.take().unwrap();
                    if launch.started && Arc::ptr_eq(&launch.load, &app.deck_of(n).cancel_work) {
                        app.with_deck(n, |a| a.cue_up());
                    }
                }
            }
            Self::UserPad(..) if !down => app.with_deck(n, |a| a.user_pad_up()),
            _ if !down => {}
            Self::ForwardAndLoad => {
                if app.dialogs.ext.focus_tree {
                    if let Some(dev) = hub.device(device) {
                        dev.load_at.lock()[ni] = None;
                    }
                    let folder = matches!(app.view, crate::app::View::Playlist(id)
                        if app.node(id).is_some_and(|node| node.kind == crate::model::NodeKind::Folder));
                    if folder {
                        super::tree_forward(app);
                    } else {
                        crate::prefs_ext::focus_browser_tree(app, false);
                    }
                } else if app.performance() {
                    super::load_from_browser(app, hub, device, n, true);
                }
            }
            Self::SamplerShift(pad) => {
                let idx = slot_index(app, n, pad);
                let bank = idx / crate::sampler::PADS;
                let pad = idx % crate::sampler::PADS;
                let active = crate::sampler::SAMPLER
                    .lock()
                    .as_ref()
                    .is_some_and(|e| e.slot_state(pad, bank).0 || e.slot_pending(pad, bank));
                if active {
                    app.sampler_pad_down(pad, 1.0, true, false);
                } else if !app.deck_options.disable_load {
                    if let Some(id) = super::controller_controls::selected(app) {
                        app.sampler_load(idx, id);
                    }
                }
            }
            Self::Page(mode, right) => {
                app.with_deck(n, |a| a.deck.x.pad_page = u8::from(right));
                app.pads.deck[ni].scroll[usize::from(mode.value())] =
                    Some(if right { 1.0 } else { 0.0 });
            }
            Self::PadSelect => {
                if let Some(dev) = hub.device(device) {
                    dev.flx_selecting[ni].fetch_xor(true, Relaxed);
                }
            }
            // The on-screen USER pads' own code (`ui_pads::user_view`).
            Self::UserPad(user, pad) => app.with_deck(n, |a| {
                let items = a.user_items(usize::from(user));
                if let Some(item) = items.get(usize::from(pad)) {
                    a.user_pad_down(item, false);
                }
            }),
            Self::ScratchUnload => app.with_deck(n, |a| {
                if a.deck_options.disable_load
                    || a.prefs.deck_load_lock && a.playing() && a.pos() < a.deck.duration - 0.05
                {
                    return;
                }
                a.midi.flx.scratch[ni] = None;
                a.unload_track();
            }),
            Self::ScratchPad(pad) => {
                let Some(mut slot) = app
                    .prefs
                    .sampler
                    .slots
                    .get(slot_index(app, n, pad))
                    .cloned()
                    .flatten()
                else {
                    return;
                };
                if slot.track <= 0 {
                    slot.track = app.db.track_by_path(&slot.path).unwrap_or(0);
                }
                if slot.track <= 0 || app.deck_options.disable_load {
                    return;
                }
                let before = app.deck_of(n).cancel_work.clone();
                app.with_deck(n, |a| a.load_track_here(slot.track));
                let deck = app.deck_of(n);
                if deck.track == Some(slot.track) && !Arc::ptr_eq(&before, &deck.cancel_work) {
                    app.midi.flx.scratch[ni] = Some(Launch {
                        pad,
                        slot,
                        load: deck.cancel_work.clone(),
                        started: false,
                    });
                }
            }
        }
    }

    pub(super) fn led(self, app: &App, dev: &Device, n: u8) -> Option<Led> {
        let selected = match self {
            Self::PadSelect => dev.flx_selecting[usize::from(n)].load(Relaxed),
            Self::ScratchPad(pad) => app
                .prefs
                .sampler
                .slots
                .get(slot_index(app, n, pad))
                .is_some_and(|s| s.as_ref().is_some_and(|s| s.track > 0)),
            Self::SamplerShift(pad) => app.sampler_loaded(slot_index(app, n, pad)),
            Self::UserPad(user, pad) => return Some(user_pad_led(app, n, user, pad)),
            _ => return None,
        };
        Some(if selected { Led::On } else { Led::Off })
    }
}

/// A USER pad's lamp shows what its pad on screen lights: a set hot cue in its colour and a
/// key item while that key plays; other items stay dark (#323).
fn user_pad_led(app: &App, n: u8, user: u8, pad: u8) -> Led {
    use crate::pads::UserAct;
    let Some(item) = app.user_item(usize::from(user), usize::from(pad)) else {
        return Led::Off;
    };
    let deck = app.deck_of(n);
    match crate::pads::user_act(&item) {
        UserAct::HotCue(slot) => deck
            .cues
            .iter()
            .find(|c| c.kind == crate::model::CueKind::Hot && c.slot == slot)
            .map_or(Led::Off, |c| {
                Led::Value(super::hot_cue_led(
                    c.color,
                    c.slot,
                    c.end.is_some(),
                    app.prefs.pads.hot_cue_color,
                ))
            }),
        UserAct::Key(k)
            if deck.track.is_some() && crate::pads::key_semis(k) == Some(deck.x.key_shift) =>
        {
            Led::On
        }
        _ => Led::Off,
    }
}

// Loading is asynchronous. Use the deck's unique load token even on a reload
// of the same track, so a later GUI load cannot be started by an earlier pad.
pub(super) fn finish_scratch(app: &mut App) {
    for n in 0..4u8 {
        let ni = usize::from(n);
        let Some(mut launch) = app.midi.flx.scratch[ni].take() else {
            continue;
        };
        let deck = app.deck_of(n);
        if !Arc::ptr_eq(&launch.load, &deck.cancel_work) || deck.track != Some(launch.slot.track) {
            continue;
        }
        if !app.performance() || n >= app.deck_count() || app.deck_options.disable_play {
            if launch.started {
                app.with_deck(n, |a| a.cue_up());
            }
            continue;
        }
        if launch.started || deck.loading.is_some() {
            app.midi.flx.scratch[ni] = Some(launch);
            continue;
        }
        if deck.audio.is_none() {
            continue;
        }
        app.with_deck(n, |a| {
            let start = if launch.slot.looped {
                0.0
            } else {
                f64::from(launch.slot.offset_ms) / 1000.0
            }
            .clamp(0.0, a.deck.duration);
            a.seek(start);
            a.deck.cue_point = start;
            if a.deck.x.beat_sync != launch.slot.sync {
                a.toggle_beat_sync();
            }
            if launch.slot.looped && a.deck.duration > start {
                let range = (start, a.deck.duration);
                a.deck.last_loop = Some(range);
                a.player.state.lock().loop_range = Some(range);
            }
            if launch.slot.gate {
                a.deck.cue_preview = true;
            }
            a.set_playing(true);
        });
        if launch.slot.gate {
            launch.started = true;
            app.midi.flx.scratch[ni] = Some(launch);
        }
    }
}
