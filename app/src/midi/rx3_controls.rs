//! The RX3's published performance banks. All four MIDI decks use the same pad
//! legends. The normal and SHIFT messages for a physical pad can have different notes.
use super::{
    hot_cue_led, Act, App, Device, Event, Hub, InClass, Led, Routing, Tab, Val, T_BUTTON, T_PAD,
    T_VALUE,
};
use crate::audio::{Decoded, PlayState};
use crate::deck::{grid_pos, grid_time, on_frame};
use crate::model::{Beat, CueKind};
use crate::pads::PadMode;
use std::sync::{atomic::Ordering::Relaxed, Arc, Weak};

const LOOPS: [[f64; 8]; 2] = [
    [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0],
    [0.75, 1.0, 1.5, 3.0, 5.0, 6.0, 7.0, 9.0],
];
const JUMPS: [[f64; 8]; 2] = [
    [-1.0, 1.0, -2.0, 2.0, -4.0, 4.0, -8.0, 8.0],
    [-0.5, 0.5, -2.0, 2.0, -4.0, 4.0, -16.0, 16.0],
];
const SLIP: [f64; 8] = [0.0625, 0.125, 0.25, 0.5, 1.0, 2.0, 1.0 / 3.0, 0.75];
const BANKS: [&str; 8] = [
    "HotCue",
    "BeatLoop",
    "SlipLoop",
    "BeatJump",
    "GateCue",
    "BeatLoop2",
    "ReleaseFX",
    "BeatJump2",
];

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Action {
    Mode(u8),
    Loop(u8, u8),
    Jump(u8, u8),
    Slip(u8),
    Gate(u8),
    Release(u8, bool),
    TimeMode,
    Needle,
    FxTarget(u8),
    Slider,
    Beat,
    DeckLayer,
    SoftwareControl,
}

pub(super) enum Transition {
    PadUp(u8, u8, usize),
    Bank(u8),
    Deck(u8),
}

impl Transition {
    /// A shifted or already unassigned pad can still deliver the physical release.
    /// Recognize the RX3's two published channel blocks even when lookup misses.
    pub(super) fn from_wire(
        map: &super::MidiMap,
        msg: [u8; 3],
        event: Option<Event>,
    ) -> Option<Self> {
        let [status, key, value] = msg;
        let native = map.rx3_layout? == crate::midi_map::Rx3Layout::Native;
        if key > 127 || value > 127 {
            return None;
        }
        match (status, key, value) {
            (0x85..=0x88, _, _) | (0x95..=0x98, _, 0) => Some(Self::PadUp(
                (status & 0xf) - 4,
                key % 8,
                event.map_or(usize::MAX, |e| e.entry),
            )),
            (0x90..=0x93, 0x22..=0x29, 127) if native && event.is_some() => {
                Some(Self::Bank((status & 3) + 1))
            }
            (0xb0..=0xb3, 0x66, 0 | 127) if native && event.is_some() => {
                let deck = status & 3;
                Some(Self::Deck((if value == 0 { deck } else { deck ^ 2 }) + 1))
            }
            _ => None,
        }
    }

    pub(super) fn apply(self, hub: &Hub, route: &mut Routing, device: &Arc<Device>) {
        match self {
            Self::PadUp(deck, slot, entry) => {
                hub.release_rx3_pads(route, device, deck, Some((slot, entry)))
            }
            Self::Bank(deck) => hub.release_rx3_pads(route, device, deck, None),
            Self::Deck(deck) => hub.release_controller_deck(route, device, deck),
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    bank: [u8; 4],
    release_bank: [Option<Origin>; 4],
    fx_target: Option<FxSelection>,
    release: [Option<Release>; 4],
    release_used: [bool; 4],
    audio: [Weak<Decoded>; 4],
    track_generation: [u64; 4],
    next_press: u64,
}

/// Connection and mapping generation at the time the MIDI worker accepted the
/// packet. A delayed press cannot start a latch on a later connection or map.
#[derive(Clone)]
pub struct Origin {
    port: Weak<Device>,
    epoch: u64,
}

impl Origin {
    pub(super) fn capture(port: &Arc<Device>) -> Self {
        Self {
            port: Arc::downgrade(port),
            epoch: port.input_epoch.load(Relaxed),
        }
    }
    pub(super) fn current(&self) -> bool {
        self.port
            .upgrade()
            .is_some_and(|d| d.alive.load(Relaxed) && d.input_epoch.load(Relaxed) == self.epoch)
    }
    fn owns(&self, other: &Origin) -> bool {
        self.epoch == other.epoch && self.port.ptr_eq(&other.port)
    }
}

/// A user can replace or delete a latched pad after the physical release. Its
/// binding is then absent from the held-button ledger. Compare these rows on edit.
pub(super) fn latch_bindings(
    map: &super::MidiMap,
) -> impl Iterator<Item = (u16, u8, u32, super::Kind)> + '_ {
    map.live_inputs().filter_map(|input| {
        let action = super::registry().get(input.tag)?.act;
        matches!(action, Act::Rx3(Action::Release(..) | Action::FxTarget(_))).then_some((
            input.e.code,
            input.e.deck,
            input.tag,
            input.e.kind,
        ))
    })
}

struct FxSelection {
    target: u8,
    mask: [bool; crate::fx::CHANNELS],
    source: Origin,
}

struct Release {
    slot: u8,
    latched: bool,
    audio: Weak<Decoded>,
    source: Origin,
    press: u64,
}

impl Release {
    fn current(&self, audio: Option<&Arc<Decoded>>) -> bool {
        audio.is_some_and(|a| self.audio.as_ptr() == Arc::as_ptr(a)) && self.source.current()
    }
}

/// These durations are this profile's short and long settings. E1 defines the
/// switches; the operating manual describes the two lengths without giving times.
pub(super) fn release_effect(slot: u8) -> Option<(u8, f32)> {
    match slot {
        0 => Some((0, 0.5)), // vinyl brake
        1 => Some((2, 0.5)), // backspin
        2 => Some((1, 1.0)), // one-beat echo out
        4 => Some((0, 4.0)),
        5 => Some((2, 4.0)),
        _ => None,
    }
}

/// Merge the hardware pad into the existing per-deck FX unit. Leave it alive
/// after release so an echo tail and the short mute ramp can finish.
pub(crate) fn release_fx(app: &mut App, wanted: &mut [bool; 4], sets: &mut [crate::fx::PadSet; 4]) {
    let count = if app.performance() && !app.deck_options.disable_play {
        usize::from(app.deck_count())
    } else {
        0
    };
    for i in 0..4 {
        if i >= count {
            app.midi.rx3.release[i] = None;
            app.midi.rx3.release_bank[i] = None;
            continue;
        }
        let state = &app.midi.rx3;
        let record = state.release_bank[i].as_ref().is_some_and(Origin::current);
        if !state.release_used[i] && !record {
            continue;
        }
        let audio = app
            .deck_of(i as u8)
            .audio
            .as_ref()
            .map(Arc::downgrade)
            .unwrap_or_default();
        let loaded = audio.strong_count() != 0;
        let state = &mut app.midi.rx3;
        if !state.audio[i].ptr_eq(&audio) {
            state.track_generation[i] = state.track_generation[i].wrapping_add(1).max(1);
            state.audio[i] = audio;
        }
        if !record {
            state.release_bank[i] = None;
        }
        wanted[i] |= state.release_used[i] || record && loaded;
        sets[i].rx3_input.track = state.track_generation[i];
        sets[i].rx3_input.record = record && loaded;
        let Some(effect) = state.release[i].as_ref() else {
            continue;
        };
        if !loaded || !effect.audio.ptr_eq(&state.audio[i]) || !effect.source.current() {
            state.release[i] = None;
            continue;
        }
        sets[i].rx3_input.press = effect.press;
        use crate::fx::rx3_release::Effect;
        match effect.slot {
            3 => sets[i].rx3 = Some(Effect::Mute),
            6 => sets[i].rx3 = Some(Effect::BuildUp),
            7 => sets[i].rx3 = Some(Effect::Ducking),
            slot => sets[i].release = release_effect(slot),
        }
    }
}

/// The track and loop which own the temporary return. A later load or manual
/// loop edit must never receive the old pad's release.
pub(crate) struct HeldSlipLoop {
    audio: Weak<Decoded>,
    slot: u8,
    range: (f64, f64),
}

impl HeldSlipLoop {
    fn owns(&self, state: &PlayState) -> bool {
        state
            .audio
            .as_ref()
            .is_some_and(|audio| self.audio.as_ptr() == Arc::as_ptr(audio))
            && state.loop_range == Some(self.range)
    }
}

impl PlayState {
    pub(crate) fn slip_loop_held(&mut self) -> bool {
        let Some(hold) = &self.held_slip_loop else {
            return false;
        };
        if hold.owns(self) {
            return true;
        }
        self.held_slip_loop = None;
        if !self.slip && !(self.dk.reverse && self.dk.slip_reverse) {
            self.slip_pos = None;
            self.dk.slip_return = false;
        }
        false
    }

    /// Discard a temporary return and any background cursor belonging to it when
    /// ejecting or replacing a track, including an asynchronous replacement.
    pub(crate) fn clear_held_slip_loop(&mut self) {
        if self.held_slip_loop.take().is_some() {
            self.slip_pos = None;
            self.dk.slip_return = false;
        }
    }

    pub(super) fn press_slip_loop(
        &mut self,
        slot: u8,
        grid: &[Beat],
        quantize: bool,
        beat_secs: f64,
    ) {
        let Some(audio) = self.audio.as_ref() else {
            return;
        };
        if !self.playing || audio.sr == 0 || audio.frames() < 3 {
            return;
        }
        let beats = SLIP[usize::from(slot)];
        let sr = audio.sr;
        let position = self.pos / f64::from(sr);
        let end_of_track = audio.frames().saturating_sub(1) as f64 / f64::from(sr);
        let mut start = position;
        let mut end = position + beats * beat_secs;
        if quantize {
            if let Some(p) = grid_pos(grid, position) {
                // A fractional loop starts on its subdivision of the current beat.
                // A longer one begins on the current beat, including through a tempo change.
                let unit = beats.min(1.0);
                let anchor = ((p + 1e-9) / unit).floor() * unit;
                start = grid_time(grid, anchor).unwrap_or(start);
                end = grid_time(grid, anchor + beats).unwrap_or(start + beats * beat_secs);
            }
        }
        let range = (
            on_frame(start.max(0.0), sr),
            on_frame(end.min(end_of_track), sr),
        );
        if range.1 - range.0 < crate::deck::MIN_LOOP_SECS {
            return;
        }
        if self.slip_pos.is_none() {
            self.slip_pos = Some(self.pos);
        }
        self.held_slip_loop = Some(HeldSlipLoop {
            audio: Arc::downgrade(audio),
            slot,
            range,
        });
        self.dk.slip_return = true;
        self.dk.arm_loop = None;
        self.dk.warp = None;
        self.loop_range = Some(range);
    }

    pub(super) fn release_slip_loop(&mut self, slot: u8) {
        if self
            .held_slip_loop
            .as_ref()
            .is_none_or(|held| held.slot != slot)
        {
            return;
        }
        if self.slip_loop_held() {
            self.held_slip_loop = None;
            self.loop_range = None;
        }
    }
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    let mut register = |name: String, action, ty| {
        let (tab, label) = match action {
            Action::Mode(bank) => (Tab::Pad, format!("RX3 {} mode", BANKS[usize::from(bank)])),
            Action::Loop(bank, slot) => (
                Tab::Pad,
                format!("RX3 Beat Loop {} · pad {}", bank + 1, slot + 1),
            ),
            Action::Jump(bank, slot) => (
                Tab::Pad,
                format!("RX3 Beat Jump {} · pad {}", bank + 1, slot + 1),
            ),
            Action::Gate(slot) => (Tab::Pad, format!("RX3 Gate Cue {}", slot + 1)),
            Action::Slip(slot) => (Tab::Pad, format!("RX3 Slip Loop {}", slot + 1)),
            Action::Release(slot, latch) => {
                let label = [
                    "Vinyl Brake Short",
                    "Backspin Short",
                    "Echo Out",
                    "Mute",
                    "Vinyl Brake Long",
                    "Backspin Long",
                    "Build Up",
                    "Ducking",
                ][usize::from(slot)];
                (
                    Tab::Pad,
                    format!("RX3 {label}{}", if latch { " (latch)" } else { "" }),
                )
            }
            Action::TimeMode => (Tab::Deck, "Time Mode".to_string()),
            _ => (Tab::None, String::new()),
        };
        add(tab, "XDJ-RX3", &label, &name, ty, true, Act::Rx3(action));
    };
    for (bank, name) in BANKS.iter().enumerate() {
        register(format!("RX3{name}Mode"), Action::Mode(bank as u8), T_BUTTON);
    }
    for slot in 0..8 {
        let n = slot + 1;
        for (name, action) in [
            ("BeatLoop", Action::Loop(0, slot)),
            ("BeatLoop2", Action::Loop(1, slot)),
            ("BeatJump", Action::Jump(0, slot)),
            ("BeatJump2", Action::Jump(1, slot)),
            ("SlipLoop", Action::Slip(slot)),
            ("GateCue", Action::Gate(slot)),
        ] {
            register(format!("PAD{n}_RX3{name}"), action, T_PAD);
        }
    }
    for slot in 0..8 {
        for (suffix, latch) in [("", false), ("+Shift", true)] {
            register(
                format!("PAD{}_RX3ReleaseFX{suffix}", slot + 1),
                Action::Release(slot, latch),
                T_PAD,
            );
        }
    }
    register("RX3NeedlePosition".to_string(), Action::Needle, T_VALUE);
    for (name, action) in [
        ("TimeMode", Action::TimeMode),
        ("RX3DeckLayer", Action::DeckLayer),
        ("RX3SoftwareControl", Action::SoftwareControl),
    ] {
        register(name.to_string(), action, T_BUTTON);
    }
    for (name, action) in [
        ("RX3XPadSlider", Action::Slider),
        ("RX3XPadBeat", Action::Beat),
    ] {
        add(
            Tab::None,
            "",
            "",
            name,
            super::T_KNOB7,
            false,
            Act::Rx3(action),
        );
    }
    for (i, name) in ["CFA", "CFB", "MIC", "AUX", "CH1", "CH2", "MASTER"]
        .iter()
        .enumerate()
    {
        add(
            Tab::None,
            "",
            "",
            &format!("RX3FXTarget.{name}"),
            T_BUTTON,
            false,
            Act::Rx3(Action::FxTarget(i as u8)),
        );
    }
}

/// E1 carries independent position and ON/OFF packets. Position never changes
/// the latch. Use the same slot as TIME and leave other multi-FX slots alone.
pub(super) fn xpad(unit: &mut crate::ui_fx::FxUi, mode: Action, position: f32) {
    use crate::fx::{beat_table, Kind};
    let single = unit.params.single;
    let slot = if single {
        &mut unit.params.one
    } else {
        &mut unit.params.slots[0]
    };
    let range = super::opus_controls::time_range(slot.kind);
    if range.is_none() && slot.kind != Kind::Pitch {
        // The hardware's Reverb X-PAD controls cutoff. Neither room size nor
        // decay is an equivalent control in the software effect.
        return;
    }
    let p = position.clamp(0.0, 1.0);
    if mode == Action::Beat {
        let len = beat_table(slot.kind).0.len();
        if single && slot.kind == Kind::Pitch {
            slot.knob[0] = 0.5;
        }
        unit.set_index(if single { 3 } else { 0 }, (p * len as f32) as usize);
    } else if let Some((min, max)) = range {
        slot.time_ms = Some((min + (max - min) * p).round());
    } else {
        // Keep the midpoint at unison across the asymmetric pitch range.
        let pitch = ((p - 0.5) * if p < 0.5 { 100.0 } else { 200.0 }).round();
        // The panel and the next BEAT step use the table index, while the
        // audio processor uses the unquantized slider percentage.
        let nearest = beat_table(Kind::Pitch)
            .0
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (**a - pitch).abs().total_cmp(&(**b - pitch).abs()))
            .map_or(0, |(i, _)| i);
        unit.set_index(if single { 3 } else { 0 }, nearest);
        if single {
            unit.params.one.knob[0] = 0.5;
            unit.params.one.value = pitch;
        } else {
            unit.params.slots[0].value = pitch;
        }
    }
}

pub(super) fn fx_mask(target: u8, sides: [u8; 4]) -> [bool; crate::fx::CHANNELS] {
    let mut mask = [false; crate::fx::CHANNELS];
    match target {
        0 | 1 => {
            for (i, side) in sides.into_iter().enumerate() {
                mask[i] = side == target + 1;
            }
        }
        3 => mask[crate::fx::SAMPLER] = true, // AUX trim controls the software sampler.
        4 | 5 => mask[usize::from(target - 4)] = true,
        6 => mask[crate::fx::MASTER] = true,
        _ => {} // The microphone signal stays in the hardware.
    }
    mask
}

/// Crossfader A/B grouping follows the software mixer. A subsequent manual FX
/// routing edit takes ownership until the hardware selector moves again.
pub(super) fn refresh_fx(app: &mut App) {
    let Some(selection) = app.midi.rx3.fx_target.as_mut() else {
        return;
    };
    if app.px.fx[0].params.assign != selection.mask {
        app.midi.rx3.fx_target = None;
    } else if !selection.source.current() {
        app.px.fx[0].params.assign = [false; crate::fx::CHANNELS];
        app.midi.rx3.fx_target = None;
    } else if selection.target < 2 {
        let mask = fx_mask(
            selection.target,
            std::array::from_fn(|i| app.px.mix[i].assign),
        );
        app.px.fx[0].params.assign = mask;
        selection.mask = mask;
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct PadLights {
    loop_beats: Option<f64>,
    held: Option<u8>,
}

/// What the pad lights need from a deck, copied while its lock is held. The beat-grid work
/// happens after the lock is released (#60).
#[derive(Default, Clone, Copy)]
pub(super) struct PadInput {
    range: Option<(f64, f64)>,
    held: Option<u8>,
}

impl PadInput {
    pub(super) fn capture(state: &PlayState) -> Self {
        Self {
            range: state.loop_range.or(state.dk.arm_loop),
            held: state
                .held_slip_loop
                .as_ref()
                .filter(|hold| hold.owns(state))
                .map(|hold| hold.slot),
        }
    }
}

impl PadLights {
    #[allow(dead_code)] // Kept for callers that already hold the deck.
    pub(super) fn read(app: &App, n: u8, state: &PlayState) -> Self {
        Self::from_input(app, n, PadInput::capture(state))
    }

    pub(super) fn from_input(app: &App, n: u8, input: PadInput) -> Self {
        let deck = app.deck_of(n);
        let range = input.range;
        let loop_beats =
            range.map(
                |(a, b)| match (grid_pos(&deck.beats, a), grid_pos(&deck.beats, b)) {
                    (Some(start), Some(end)) => end - start,
                    _ => {
                        let bpm = deck
                            .track
                            .and_then(|id| app.track(id))
                            .map(|t| t.bpm)
                            .filter(|bpm| *bpm > 0.0)
                            .unwrap_or(120.0);
                        (b - a) * bpm / 60.0
                    }
                },
            );
        Self {
            loop_beats,
            held: input.held,
        }
    }
}

impl Action {
    pub(crate) fn hint(self) -> Option<&'static str> {
        match self {
            Self::Release(6, _) => Some("Recordbox interpretation of Build Up. The loop halves on each beat from one beat to a sixteenth."),
            Self::Release(7, _) => Some("Recordbox interpretation of Ducking. The level dips on each beat and fades to silence over four beats."),
            _ => None,
        }
    }

    pub(super) fn accepts(self, class: InClass) -> bool {
        if matches!(self, Self::Needle | Self::Slider | Self::Beat) {
            class == InClass::Abs
        } else {
            class == InClass::Press
        }
    }

    pub(super) fn handle_report(
        self,
        app: &mut App,
        source: Option<&Origin>,
        deck: u8,
        val: Val,
    ) -> bool {
        if !matches!(self, Self::DeckLayer | Self::SoftwareControl) {
            return false;
        }
        let (Some(n @ 0..=3), Val::On(selected, _)) = (deck.checked_sub(1), val) else {
            return true;
        };
        if self == Self::DeckLayer {
            clear_release(app, if selected { n ^ 2 } else { n }, source);
            if selected && app.performance() && n < app.deck_count() {
                app.activate_deck(n);
            }
        } else if !selected {
            clear_release(app, n, source);
        }
        true
    }

    pub(super) fn has_led(self) -> bool {
        matches!(
            self,
            Self::Mode(_)
                | Self::Loop(..)
                | Self::Jump(..)
                | Self::Slip(_)
                | Self::Gate(_)
                | Self::Release(..)
        )
    }

    pub(super) fn momentary(self) -> bool {
        matches!(
            self,
            Self::Slip(_) | Self::Gate(_) | Self::Release(..) | Self::FxTarget(_)
        )
    }

    pub(super) fn led(self, app: &App, n: u8, loaded: bool, pads: PadLights) -> Led {
        let ni = usize::from(n);
        let on = |available| if available { Led::On } else { Led::Off };
        match self {
            Self::Mode(bank) => on(app.midi.rx3.bank[ni] == bank),
            Self::Loop(bank, slot) if loaded => {
                let length = LOOPS[usize::from(bank)][usize::from(slot)];
                if pads
                    .loop_beats
                    .is_some_and(|b| (b / length - 1.0).abs() < 0.02)
                {
                    Led::Blink
                } else {
                    Led::On
                }
            }
            Self::Slip(slot) if pads.held == Some(slot) => Led::Blink,
            Self::Slip(_) | Self::Jump(..) => on(loaded),
            Self::Release(slot, _) if loaded => {
                if app.midi.rx3.release[ni]
                    .as_ref()
                    .is_some_and(|r| r.slot == slot && r.current(app.deck_of(n).audio.as_ref()))
                {
                    Led::Blink
                } else {
                    Led::On
                }
            }
            Self::Gate(slot) => {
                let cue = app
                    .deck_of(n)
                    .cues
                    .iter()
                    .find(|cue| cue.kind == CueKind::Hot && cue.slot == i32::from(slot));
                cue.map_or(Led::Off, |cue| {
                    Led::Value(hot_cue_led(
                        cue.color,
                        i32::from(slot),
                        cue.end.is_some(),
                        app.prefs.pads.hot_cue_color,
                    ))
                })
            }
            _ => Led::Off,
        }
    }

    /// Layer and bank changes can consume a release on the hardware. End only the
    /// holds from this connection and the deck or pad bank that lost control.
    pub(super) fn route(
        self,
        hub: &Hub,
        route: &mut Routing,
        device: &Arc<Device>,
        event: &mut Event,
    ) -> bool {
        if !(1..=4).contains(&event.deck) {
            return !matches!(self, Self::DeckLayer | Self::SoftwareControl);
        }
        match (self, event.val) {
            (Self::Needle, Val::Raw(value @ 1..=127)) => {
                let Some(n) = hub.deck_ix(event.deck) else {
                    return false;
                };
                event.deck = n as u8 + 1;
                let step = (u16::from(value - 1) * 400 + 63) / 126;
                event.val = Val::Needle {
                    step,
                    held: route.jog_held(event.deck),
                };
                true
            }
            (Self::Needle, _) => false, // zero is the RX3's finger-off message.
            (Self::DeckLayer, Val::On(selected, _)) => {
                let lost = if selected {
                    ((event.deck - 1) ^ 2) + 1
                } else {
                    event.deck
                };
                hub.release_controller_deck(route, device, lost);
                true
            }
            (Self::SoftwareControl, Val::On(false, _)) => {
                hub.release_controller_deck(route, device, event.deck);
                true
            }
            (Self::SoftwareControl | Self::DeckLayer, _) => false,
            (Self::Mode(_), Val::On(true, _)) => {
                hub.release_rx3_pads(route, device, event.deck, None);
                true
            }
            _ => true,
        }
    }

    pub(super) fn apply(
        self,
        app: &mut App,
        hub: &Hub,
        source: Option<&Origin>,
        n: u8,
        val: Val,
        fast_done: bool,
    ) {
        if let (Self::Needle, Val::Needle { step, held }) = (self, val) {
            let lock = app.prefs.midi.needle_lock;
            app.with_deck(n, |a| a.needle_at_step(step, lock, held));
            return;
        }
        if matches!(self, Self::Slider | Self::Beat) {
            if let Some(position) = val.unit() {
                xpad(&mut app.px.fx[0], self, position);
            }
            return;
        }
        let Val::On(down, _) = val else { return };
        let ni = usize::from(n);
        match self {
            Self::Release(slot, latch) => {
                let Some(source) = source else {
                    return;
                };
                let Some(audio) = app.deck_of(n).audio.as_ref().map(Arc::downgrade) else {
                    return;
                };
                let active = &mut app.midi.rx3.release[ni];
                let same = active
                    .as_ref()
                    .is_some_and(|r| r.slot == slot && r.source.owns(source));
                if down && !app.deck_options.disable_play {
                    if latch && same && active.as_ref().is_some_and(|r| r.latched) {
                        *active = None;
                    } else {
                        app.midi.rx3.next_press = app.midi.rx3.next_press.wrapping_add(1).max(1);
                        app.midi.rx3.release_bank[ni] = Some(source.clone());
                        *active = Some(Release {
                            slot,
                            latched: latch,
                            audio,
                            source: source.clone(),
                            press: app.midi.rx3.next_press,
                        });
                        app.midi.rx3.release_used[ni] = true;
                    }
                } else if !down && !latch && same && active.as_ref().is_some_and(|r| !r.latched) {
                    *active = None;
                }
            }
            Self::FxTarget(target) => {
                let Some(source) = source else { return };
                if down {
                    let mask = fx_mask(target, std::array::from_fn(|i| app.px.mix[i].assign));
                    app.px.fx[0].params.assign = mask;
                    app.midi.rx3.fx_target = Some(FxSelection {
                        target,
                        mask,
                        source: source.clone(),
                    });
                } else if let Some(selection) = &app.midi.rx3.fx_target {
                    if selection.target == target && selection.source.owns(source) {
                        if app.px.fx[0].params.assign == selection.mask {
                            app.px.fx[0].params.assign = [false; crate::fx::CHANNELS];
                        }
                        app.midi.rx3.fx_target = None;
                    }
                }
            }
            Self::Mode(bank) if down => {
                clear_release(app, n, source);
                if bank == 6 {
                    app.midi.rx3.release_bank[ni] = source.cloned();
                }
                app.midi.rx3.bank[usize::from(n)] = bank;
                let mode = match bank {
                    0 | 4 => PadMode::HotCue,
                    1 | 2 | 5 => PadMode::BeatLoop,
                    3 | 7 => PadMode::BeatJump,
                    _ => PadMode::PadFx,
                };
                app.with_deck(n, |a| a.set_pad_mode(mode));
            }
            Self::Gate(slot) if !fast_done => {
                hub.hot_cue_mode(usize::from(n), usize::from(slot), down, true);
            }
            Self::Slip(slot) if down && !app.deck_options.disable_play => app.with_deck(n, |a| {
                let beat = a.beat_len();
                a.player
                    .state
                    .lock()
                    .press_slip_loop(slot, &a.deck.beats, a.prefs.quantize, beat);
            }),
            Self::Slip(slot) if !down => app.player.decks[usize::from(n)]
                .lock()
                .release_slip_loop(slot),
            Self::Loop(bank, slot) if down => app.with_deck(n, |a| {
                let beats = LOOPS[usize::from(bank)][usize::from(slot)];
                let state = a.player.state.lock();
                let lights = PadLights::read(a, n, &state);
                drop(state);
                if lights
                    .loop_beats
                    .is_some_and(|b| (b / beats - 1.0).abs() < 0.02)
                {
                    a.loop_exit();
                } else {
                    a.auto_loop(beats);
                }
            }),
            Self::Jump(bank, slot) if down => {
                app.with_deck(n, |a| {
                    a.loop_jump(JUMPS[usize::from(bank)][usize::from(slot)])
                });
            }
            Self::TimeMode if down => app.with_deck(n, |a| a.time_mode_toggle()),
            _ => {}
        }
    }
}

fn clear_release(app: &mut App, n: u8, source: Option<&Origin>) {
    let Some(source) = source else { return };
    let active = &mut app.midi.rx3.release[usize::from(n)];
    if active.as_ref().is_some_and(|r| r.source.owns(source)) {
        *active = None;
    }
    let bank = &mut app.midi.rx3.release_bank[usize::from(n)];
    if bank.as_ref().is_some_and(|owner| owner.owns(source)) {
        *bank = None;
    }
}
