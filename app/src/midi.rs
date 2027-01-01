//! MIDI controllers in PERFORMANCE mode: the functions recordbox can be told to do by a
//! controller (the registry), the MIDI ports (CoreMIDI through `midir`), the worker of each
//! port, LED feedback, and what a mapped message does to the decks, the mixer, the FX units,
//! the sampler and the browser. After rekordbox 7.2.19 (`checks/re-7.2.19/controllers-midi.md`).
//!
//! Threads: the port's callback only queues the message; a worker per port looks it up in the
//! device's map (`midi_map.rs`). Rows with the `Fast` option (transport, pads, faders) and the
//! jog wheel act on the audio engine from the worker at once. The interface thread
//! (`poll`) mirrors the resulting changes and does everything
//! else. An output thread per port sends LED messages one per `MidiOutInterval`, highest
//! priority first, and blinks.
//!
//! Function names are rekordbox's (the `Name` column of its mapping files and the names its
//! MIDI Learn window shows), so that mapping files move between the two. The list below is
//! recordbox's own: what it implements. The factory mappings and rekordbox's Learn catalogue
//! are AlphaTheta's and are not part of recordbox; factory mappings are read from the
//! installed rekordbox when a controller is connected.
//!
//! Not here on purpose: any hardware authentication handshake (controllers that need one
//! stay unsupported), HID players and PRO DJ LINK.

use crate::app::*;
use crate::audio::lock_for_control;
use crate::audio::PlayState;
use crate::midi_csv::{Entry, Kind};
use crate::midi_map::*;
use crate::model::*;
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub(crate) mod clock_out;
mod ddj_mixer;
pub(crate) mod diagnostics;
mod feedback;
pub(crate) mod hercules;
pub(crate) mod input_check;
pub(crate) mod numark;
pub(crate) mod numark_fx;
#[cfg(test)]
mod numark_party;
pub(crate) mod numark_static;
mod ports;
pub(crate) mod trace;
pub(crate) use ports::is_test_input;
#[cfg(test)]
mod browser_transport_tests;
#[cfg(test)]
mod cdj_units_tests;
mod controller_controls;
#[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
mod direct_reader;
mod flx_controls;
mod fx_switch;
pub(crate) use fx_switch::fx_switches_sent;
mod grid_jog;
#[cfg(test)]
mod grv6_groove_tests;
pub(crate) mod headphones;
#[cfg(test)]
mod hidden_order_tests;
#[cfg(test)]
mod hidden_replay_tests;
mod keyboard;
mod led_thread;
mod mixer_mirror;
mod opus_controls;
#[cfg(test)]
mod opus_tests;
mod performance;
#[cfg(test)]
mod pioneer_usb_tests;
#[cfg(test)]
mod profile_depth_tests;
#[cfg(any(feature = "rmx-hid", feature = "x1-usb", test))]
mod reader_retry;
#[cfg(feature = "rmx-hid")]
pub(crate) mod rmx_hid;
mod routing;
pub(crate) mod rx3_controls;
#[cfg(test)]
mod rx3_tests;
pub(crate) mod setup;
#[cfg(test)]
mod setup_ui_tests;
#[cfg(test)]
mod tempo_tests;
#[cfg(test)]
mod universal_tests;
mod wake;
#[cfg(test)]
mod worker_actions_tests;
#[cfg(test)]
mod x1_fx_tests;
#[cfg(feature = "x1-usb")]
pub(crate) mod x1_usb;
#[cfg(test)]
mod xdj_rr_rx2_tests;
pub(crate) use routing::change_mode;
use routing::{JogInput, Platter, Routing};

// ---------------------------------------------------------------------- settings

/// Direct X1 MK1 SHIFT layer. Persist names even in builds without the USB reader.
/// A future, unknown assignment must not trigger an unexpected effect.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum X1Button {
    #[default]
    Fx,
    Vocal,
    Inst,
    Drums,
    Bass,
    #[serde(other)]
    Off,
}

/// Direct MK1 wheel turns. Pressing either wheel keeps its original action.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum X1Browse {
    #[default]
    Selected,
    Side,
    ShiftSelected,
    ShiftSide,
    #[serde(other)]
    Beat,
}

/// The preferences that belong to controllers (a field of `Prefs`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct MidiPrefs {
    /// rekordbox's TakeoverEqPartIso ("Takeover when switching to EQ/STEM ISO"), default off.
    pub takeover_eq_iso: bool,
    /// rekordbox's DeckNeedleLock (Lock by default): the needle strip does not seek while
    /// the deck plays.
    pub needle_lock: bool,
    /// JOG Rotation Speed: 45 rpm instead of 33 1/3.
    pub jog_45rpm: bool,
    /// Optional read-only collection of factory MIDI mappings.
    pub mapping_folder: Option<PathBuf>,
    pub auto_profile: bool,
    /// Opt-in direct readers. Keep preferences across builds without the feature.
    pub rmx_hid: bool,
    pub x1_usb: bool,
    /// Left and right FX banks, in physical ON, 1, 2, 3 order.
    pub x1_shift: [[X1Button; 4]; 2],
    pub x1_browse: X1Browse,
    /// The device last picked in the MIDI setting window.
    pub device: String,
    /// MIDI clock output (#318), off by default.
    pub clock: clock_out::ClockPrefs,
}

impl Default for MidiPrefs {
    fn default() -> MidiPrefs {
        MidiPrefs {
            takeover_eq_iso: false,
            needle_lock: true,
            jog_45rpm: false,
            mapping_folder: None,
            auto_profile: true,
            rmx_hid: false,
            x1_usb: false,
            x1_shift: Default::default(),
            x1_browse: Default::default(),
            device: String::new(),
            clock: clock_out::ClockPrefs::default(),
        }
    }
}

// ---------------------------------------------------------------------- the registry

/// The MIDI setting window's tabs (rekordbox's order). VIDEO and LIGHTING are out of
/// recordbox's scope and have no functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Deck,
    Pad,
    Fx,
    Sampler,
    Mixer,
    Browse,
    Other,
    Video,
    Lighting,
    MixPointLink,
    /// Not offered by MIDI Learn; includes the original factory jog and Shift actions.
    None,
}

pub const TABS: [(Tab, &str); 10] = [
    (Tab::Deck, "DECK"),
    (Tab::Pad, "PAD"),
    (Tab::Fx, "FX"),
    (Tab::Sampler, "SAMPLER"),
    (Tab::Mixer, "MIXER"),
    (Tab::Browse, "BROWSE"),
    (Tab::Other, "OTHER"),
    (Tab::Video, "VIDEO"),
    (Tab::Lighting, "LIGHTING"),
    (Tab::MixPointLink, "MIXPOINTLINK"),
];

/// The Learn window’s control types; 9 and 10 are Recordbox extensions.
pub const T_BUTTON: u8 = 1;
pub const T_ROTARY: u8 = 2;
pub const T_KNOB7: u8 = 3;
pub const T_KNOB14: u8 = 4;
pub const T_INDICATOR: u8 = 5;
pub const T_PAD: u8 = 6;
pub const T_VALUE: u8 = 7;
pub const T_BUTTON_PAD: u8 = 8;
pub const T_JOG_ROTATE: u8 = 9;
pub const T_JOG_TOUCH: u8 = 10;

pub fn type_text(t: u8) -> &'static str {
    match t {
        T_BUTTON => "Button",
        T_ROTARY => "Rotary",
        T_KNOB7 => "Knob/Slider(0h-7Fh)",
        T_KNOB14 => "Knob/Slider(0h-3FFFh)",
        T_INDICATOR => "Indicator",
        T_PAD => "Pad",
        T_VALUE => "Value",
        T_BUTTON_PAD => "Button(for Pad)",
        T_JOG_ROTATE => "Jog rotation",
        T_JOG_TOUCH => "Platter touch",
        _ => "",
    }
}

/// The types the Type list offers together: Button with Button(for Pad), 7-bit with 14-bit.
pub fn type_choices(t: u8) -> &'static [u8] {
    match t {
        T_BUTTON | T_BUTTON_PAD => &[T_BUTTON, T_BUTTON_PAD],
        T_KNOB7 | T_KNOB14 => &[T_KNOB7, T_KNOB14],
        T_ROTARY => &[T_ROTARY],
        T_INDICATOR => &[T_INDICATOR],
        T_PAD => &[T_PAD],
        T_VALUE => &[T_VALUE],
        T_JOG_ROTATE => &[T_JOG_ROTATE],
        T_JOG_TOUCH => &[T_JOG_TOUCH],
        _ => &[],
    }
}

/// The mapping-file type of a Learn type.
pub fn kind_of_type(t: u8) -> Kind {
    match t {
        T_ROTARY => Kind::Rotary,
        T_KNOB7 => Kind::KnobSlider,
        T_KNOB14 => Kind::KnobSliderHiRes,
        T_INDICATOR => Kind::Indicator,
        T_PAD => Kind::Pad(crate::midi_csv::PadType::ByDevice),
        T_VALUE => Kind::Value,
        T_JOG_ROTATE => Kind::JogRotate,
        T_JOG_TOUCH => Kind::JogTouch,
        _ => Kind::Button,
    }
}

/// The Learn type a mapping entry is shown as (`addMidiLearnTableData`).
pub fn type_of_entry(e: &Entry) -> u8 {
    match e.kind {
        Kind::Button => {
            if e.opts.min == -1 && e.opts.max == -1 {
                T_BUTTON
            } else {
                T_BUTTON_PAD
            }
        }
        Kind::KnobSlider => T_KNOB7,
        Kind::KnobSliderHiRes | Kind::Slider | Kind::Knob => T_KNOB14,
        Kind::Rotary => T_ROTARY,
        Kind::Value => T_VALUE,
        Kind::JogRotate | Kind::Difference | Kind::JogRotateAbsPos => T_JOG_ROTATE,
        Kind::JogTouch => T_JOG_TOUCH,
        Kind::Indicator | Kind::IndicatorHiRes | Kind::JogIndicator | Kind::JogIndicatorHiRes => {
            T_INDICATOR
        }
        Kind::Pad(_) => T_PAD,
        _ => T_BUTTON,
    }
}

/// What a row of a mapping-file type gives its function: a press / release, an absolute
/// position, relative steps, jog counts, or a device parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InClass {
    Press,
    Abs,
    Rel,
    Jog,
    Param,
}

/// The value class of an input row's type (None: output only).
pub fn in_class(k: Kind) -> Option<InClass> {
    Some(match k {
        Kind::Button | Kind::Toggle | Kind::Pad(_) | Kind::JogTouch => InClass::Press,
        Kind::KnobSlider
        | Kind::KnobSliderHiRes
        | Kind::Slider
        | Kind::Knob
        | Kind::Value
        | Kind::RawValue
        | Kind::RotaryAsKnob => InClass::Abs,
        Kind::Rotary => InClass::Rel,
        Kind::JogRotate | Kind::JogRotateAbsPos | Kind::Difference | Kind::JogTimestamp => {
            InClass::Jog
        }
        Kind::Parameter => InClass::Param,
        Kind::Indicator | Kind::IndicatorHiRes | Kind::JogIndicator | Kind::JogIndicatorHiRes => {
            return None
        }
    })
}

/// The device parameters (`Parameter` rows) recordbox uses: the output pacing and the jog
/// indicator's update interval. (`JogRatency`: rekordbox's files call it "unused", and it is
/// read but not used here either.)
pub const PARAMS: [&str; 2] = ["MidiOutInterval", "JogIndicatorInterval"];

/// Outputs that follow the engine and are sent by row name (`Hub::engine_outputs`).
pub const NAMED_OUTPUTS: [&str; 13] = [
    "JogPlayPauseIndicator",
    "JogPlayPauseIndicatorShort",
    "JogCueMarker",
    "ChannelLevel",
    "LoadedIndicator",
    "LoadIllumination",
    "GetLoopActive",
    "SlipStateForFlashing",
    "PlayingState",
    "TempoResetIndicator",
    "ReverseIndicator",
    "FX1BeatMultiplier",
    // The track end warning (#322): steady while it lasts.
    "EndWarningIndicator",
];

/// Segmented controller meters use the louder channel's pre-fader linear peak
/// as a percentage of full scale. Each light stays on above its own threshold.
fn channel_segment_threshold(name: &str) -> Option<u8> {
    match name {
        "ChannelLevel.1" => Some(10),
        "ChannelLevel.2" => Some(30),
        "ChannelLevel.3" => Some(50),
        "ChannelLevel.4" => Some(70),
        "ChannelLevel.5" => Some(90),
        _ => None,
    }
}

fn channel_meter_value(entry: &Entry, level: f32) -> u16 {
    let level = level.clamp(0.0, 1.0);
    let percent = (level * 100.0) as u8;
    match channel_segment_threshold(&entry.name) {
        Some(threshold) if percent < threshold => 0,
        Some(_) if entry.kind == Kind::IndicatorHiRes => 16383,
        Some(_) => 127,
        None if entry.kind == Kind::IndicatorHiRes => (level * 16383.0).round() as u16,
        None => u16::from(percent),
    }
}

/// recordbox acts on an input row of this function and type.
pub fn input_acts(name: &str, kind: Kind) -> bool {
    if kind == Kind::JogTimestamp {
        return true;
    }
    if kind == Kind::Toggle {
        return false;
    }
    let Some(c) = in_class(kind) else {
        return false;
    };
    if c == InClass::Param {
        return PARAMS.contains(&name);
    }
    registry()
        .by_name(name)
        .map(|f| act_accepts(f.act, c))
        .unwrap_or(false)
}

/// recordbox drives an output row of this function (a light, a meter, the jog ring).
pub fn output_source(name: &str) -> bool {
    name == "JogCurrentCueIndicator"
        || NAMED_OUTPUTS.contains(&name)
        || channel_segment_threshold(name).is_some()
        || registry()
            .by_name(name)
            .map(|f| act_has_led(f.act) || echo_led(f.act))
            .unwrap_or(false)
}

/// An explicitly mapped output row with a source in the running application.
pub fn output_acts(name: &str, kind: Kind) -> bool {
    if matches!(name, "JogCueMarker" | "JogCurrentCueIndicator") {
        return matches!(kind, Kind::JogIndicator | Kind::JogIndicatorHiRes);
    }
    if matches!(
        name,
        "FX1BeatMultiplier" | "LoadIllumination" | "TempoResetIndicator" | "ReverseIndicator"
    ) {
        return kind == Kind::Indicator;
    }
    if channel_segment_threshold(name).is_some() {
        return matches!(kind, Kind::Indicator | Kind::IndicatorHiRes);
    }
    // Imported maps may attach an output code to a knob or a rotary. Learn only
    // offers Lights for a subset of those types, but their mapped feedback works.
    !matches!(kind, Kind::Parameter | Kind::JogTimestamp) && output_source(name)
}

fn imported_action(device: &str, entry: &Entry) -> Option<&'static str> {
    controller_controls::color_alias(device, entry)
        .or_else(|| ddj_mixer::alias(crate::midi_csv::imported_model(device), entry))
}

pub(crate) fn mapped_input_acts(device: &str, row: &crate::midi_csv::Row) -> bool {
    if let Some(tag) = flx_controls::layout_for(device).and_then(|l| l.tag(registry(), &row.name)) {
        return registry()
            .get(tag)
            .is_some_and(|f| input_acts(&f.name, row.kind));
    }
    if input_acts(&row.name, row.kind) {
        return true;
    }
    let (entries, _) = crate::midi_csv::entries(row, false);
    !entries.is_empty()
        && entries
            .iter()
            .all(|e| imported_action(device, e).is_some_and(|name| input_acts(name, e.kind)))
}

/// A numbered pad row (`PAD7_PadMode7+Shift`) whose mode, as assigned by default, has no
/// function on it in rekordbox: recordbox binds nothing to it on purpose.
pub(crate) fn numbered_row_unassigned(device: &str, name: &str) -> bool {
    flx_controls::layout_for(device).and_then(|l| l.tag(registry(), name)) == Some(0)
}

pub(crate) fn mapped_output_acts(device: &str, row: &crate::midi_csv::Row) -> bool {
    if let Some(tag) = flx_controls::layout_for(device).and_then(|l| l.tag(registry(), &row.name)) {
        return registry()
            .get(tag)
            .is_some_and(|f| output_acts(&f.name, row.kind));
    }
    let codec = feedback::Codec::for_port(device);
    crate::midi_csv::entries(row, false)
        .1
        .iter()
        .all(|e| mapped_entry_output(device, codec, e))
}

fn output_alias(device: &str, codec: feedback::Codec, e: &Entry) -> Option<&'static str> {
    (codec == feedback::Codec::OpusQuad)
        .then(|| opus_controls::native_alias(e))
        .flatten()
        .or_else(|| imported_action(device, e))
}

fn mapped_entry_output(device: &str, codec: feedback::Codec, e: &Entry) -> bool {
    // A numbered pad row lights as the action its bank's default mode resolves it to.
    if let Some(tag) = flx_controls::layout_for(device).and_then(|l| l.tag(registry(), &e.name)) {
        return registry()
            .get(tag)
            .is_some_and(|f| output_acts(&f.name, e.kind));
    }
    match output_alias(device, codec, e) {
        Some(name) => output_acts(name, e.kind),
        None => codec.supports(e),
    }
}

/// Which value classes an action does something with (`apply`, `Hub::fast`).
pub fn act_accepts(a: Act, c: InClass) -> bool {
    use Act as A;
    match a {
        A::Controller(action) => action.accepts(c),
        A::Performance(action) => action.accepts(c),
        A::Opus(action) => action.accepts(c),
        A::NumarkFx(action) => action.accepts(c),
        A::Rx3(action) => action.accepts(c),
        A::SamplerVolume | A::FxUnitBeatRot(_) => matches!(c, InClass::Abs | InClass::Rel),
        A::Needle
        | A::Tempo
        | A::FxLevel(..)
        | A::CfxColor(_)
        | A::SamplerGain
        | A::Trim
        | A::Eq(_)
        | A::StemIsoKnob(_)
        | A::ChFader
        | A::HpMix
        | A::HpLevel
        | A::CrossFader
        | A::MasterLevel => c == InClass::Abs,
        A::LoopSize
        | A::FxReleaseType(_)
        | A::Browse
        | A::Zoom
        | A::LoopMoveRot
        | A::DrumCaptureLengthStep => c == InClass::Rel,
        A::FxSelect(..) => matches!(c, InClass::Press | InClass::Rel),
        A::VinylAdjust(_) | A::XfAssignKnob | A::DrumGain => c == InClass::Abs,
        A::Jog(_) | A::JogSearch | A::JogSeek => c == InClass::Jog,
        A::TempoLed(_) => false,
        A::Stub(Stub::VinylBrake(_)) => c == InClass::Abs,
        _ => c == InClass::Press,
    }
}

/// Buttons whose light shows the button held (they have no state to show).
pub fn echo_led(a: Act) -> bool {
    act_accepts(a, InClass::Press)
        && !matches!(a, Act::Controller(action) if action.reports())
        && !act_has_led(a)
        && !matches!(
            a,
            Act::Shift
                | Act::JogTouch
                | Act::DrumRelease
                | Act::DrumReleaseSelect
                | Act::SequenceSamplerPad(_)
                | Act::Stub(Stub::Reverse)
        )
}

/// The actions whose state `leds` sends to an output row.
pub fn act_has_led(a: Act) -> bool {
    use crate::sampler_ext::SmpAct;
    use Act as A;
    if matches!(
        a,
        A::Flx(
            flx_controls::Action::ScratchPad(_)
                | flx_controls::Action::SamplerShift(_)
                | flx_controls::Action::PadSelect
        ) | A::Stub(Stub::PadFxMode(_))
    ) {
        return true;
    }
    if let A::Controller(action) = a {
        return action.shows_state();
    }
    if let A::Performance(action) = a {
        return action.has_led();
    }
    if let A::Opus(action) = a {
        return matches!(
            action,
            opus_controls::Action::DeckSelect | opus_controls::Action::LoopToggle
        );
    }
    if let A::Rx3(action) = a {
        return action.has_led();
    }
    if matches!(a, A::Keyboard(_)) {
        return true;
    }
    matches!(
        a,
        A::PlayPause
            | A::Cue
            | A::Search(_)
            | A::Slip
            | A::Quantize
            | A::QuantizeAll
            | A::HerculesScratch
            | A::MasterTempo
            | A::Sync
            | A::Master
            | A::KeySync
            | A::TempoLed(_)
            | A::AutoLoop
            | A::Loop4
            | A::Reloop
            | A::LoopIn
            | A::LoopOut
            | A::PitchBend(_)
            | A::PadMode(_)
            | A::HotCue(_)
            | A::HotCueDelete(_)
            | A::BeatJumpPad(_)
            | A::BeatLoopPad(_)
            | A::StemPart(_)
            | A::StemFx(_)
            | A::StemSolo
            | A::DrumSwap(_)
            | A::DrumBank(_)
            | A::DrumMulti(_)
            | A::DrumBeat(_)
            | A::DrumCapture
            | A::DrumCaptureLength
            | A::FxOn(..)
            | A::FxMode(_)
            | A::FxAuto(_)
            | A::FxTap(_)
            | A::FxReleaseOn(_)
            | A::FxAssign(..)
            | A::SamplerPad(..)
            | A::SamplerPadStop(_)
            | A::Smp(
                SmpAct::Sync | SmpAct::Master | SmpAct::Quantize | SmpAct::SeqPlay | SmpAct::SeqRec
            )
            | A::SamplerCue
            | A::SeqCall(..)
            | A::HeadCue
            | A::XfAssign(_)
            | A::StemIso
            | A::Panel(_)
            | A::Related
            | A::Stub(Stub::Vinyl)
            | A::Stub(Stub::Reverse)
    )
}

/// Features other parts of recordbox are building: the registry has their commands, and
/// `stub` is the one place to connect them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stub {
    RecPanel,
    AutoMixStartStop,
    /// MIX POINT LINK: 0 panel, 1 cue select next, 2 back, 3 set, 4 exit, 5 deck select, 6 silent.
    MixPointLink(u8),
    /// PAD FX: banks 1 and 2, or the controller's combination bank (3).
    PadFxMode(u8),
    PadFx(u8, u8),
    PadFxBeat(u8, i32),
    /// Slicer: loop variant.
    SlicerMode(bool),
    SlicerPad(bool, u8),
    SlicerShift(bool, i32),
    SlicerRoll(bool, i32),
    SlicerLength(bool, i32),
    SlicerCapture,
    Reverse,
    SlipReverse,
    /// The DIRECTION lever (`DirectionFwdRev`, `DirectionSlipRev`): reverse while it is out of
    /// FWD, as slip reverse when `true`; back to forward when it returns.
    Direction(bool),
    /// Vinyl mode on / off (the jog's own vinyl switch follows it here already).
    Vinyl,
    VinylBrake(u8),
    AutoCue,
    LoopMove(i32),
    ActiveLoop,
    SyncRate,
}

/// What a function does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Flx(flx_controls::Action),
    Performance(performance::Action),
    Controller(controller_controls::Action),
    Keyboard(keyboard::Action),
    Opus(opus_controls::Action),
    NumarkFx(numark_fx::Action),
    SamplerFixedStop(u8),
    Rx3(rx3_controls::Action),
    PlayPause,
    DeckStop,
    Cue,
    TrackStart,
    Track(i32),
    Search(i32),
    Needle,
    Slip,
    Quantize,
    QuantizeAll,
    HerculesScratch,
    TimeModeAll,
    AutoCueAll,
    MasterTempo,
    Tempo,
    TempoRange,
    /// The takeover direction LEDs: -1 TempoDown, +1 TempoUp.
    TempoLed(i32),
    TempoReset,
    Sync,
    Master,
    TapBpm,
    PitchBend(i32),
    AutoLoop,
    Loop4,
    CdjFourBeatOrCut,
    LoopResize(f64),
    LoopSize,
    LoopIn,
    LoopOut,
    Reloop,
    ReTrigger,
    BeatLoop(f64),
    GridHalfDouble(bool),
    /// GRID ADJUST or GRID SLIDE held: the jog edits the beat grid (#321, `grid_jog`).
    GridJog(grid_jog::GridEdit),
    KeyShift(i32),
    KeySync,
    KeyReset,
    StemSolo,
    PadMode(u8),
    HotCue(u8),
    HotCueDelete(u8),
    MemoryStep(i32),
    MemorySet,
    MemoryDelete,
    BeatJumpPad(u8),
    BeatJumpFixed(f64),
    BeatJumpPage(i32),
    BeatLoopPad(u8),
    StemPart(u8),
    StemFx(u8),
    DrumSwap(u8),
    DrumBank(u8),
    DrumMulti(bool),
    DrumBeat(crate::groove::DrumBeat),
    DrumCapture,
    DrumCaptureLength,
    DrumCaptureLengthStep,
    DrumRelease,
    DrumReleaseSelect,
    DrumGain,
    FxLevel(u8, u8),
    FxOn(u8, u8),
    FxSelect(u8, u8, i32),
    FxBeat(u8, u8, i32),
    FxMode(u8),
    FxUnitBeat(u8, i32),
    FxUnitBeatRot(u8),
    FxAuto(u8),
    FxTap(u8),
    FxReleaseType(u8),
    FxReleaseBeat(u8, i32),
    FxReleaseOn(u8),
    FxAssign(u8, u8),
    FxSelectTarget(u8),
    CfxColor(u8),
    CfxSelect(i32),
    SamplerPad(u8, bool),
    SequenceSamplerPad(u8),
    SamplerPadStop(u8),
    SamplerBank(i32),
    SamplerGain,
    SamplerVolume,
    Smp(crate::sampler_ext::SmpAct),
    SamplerCue,
    SeqCall(u8, bool),
    Trim,
    Eq(u8),
    HeadCue,
    ChFader,
    HpMix,
    HpLevel,
    CrossFader,
    XfAssign(u8),
    MasterLevel,
    StemIso,
    StemIsoKnob(u8),
    Browse,
    BrowseRefresh,
    BrowseStep(i32),
    Forward,
    Back,
    TagList,
    Related,
    Area,
    Load,
    InstDoubles,
    Sort(Col),
    Panel(u8),
    Zoom,
    /// Jog rows: true = the platter top (scratch), false = the outer ring (bend).
    Jog(bool),
    JogSearch,
    JogSeek,
    JogTouch,
    Shift,
    /// Loop Move as an encoder: one move right or left per message (`deviceLoop(int)`).
    LoopMoveRot,
    /// The top bar's panels in turn: FX, SAMPLER, MIXER, REC, none.
    PanelStep(i32),
    /// The Browse layout and back (`MainComponent::switchActiveWindow`).
    BrowseView,
    CallStep(i32),
    /// Vinyl Speed Adjust: 0 brake, 1 start, 2 both.
    VinylAdjust(u8),
    FxTapLong(u8),
    FxAssignHold(u8, u8),
    /// A hardware selector reports the current assignment, including an initial OFF.
    FxAssignState(u8, u8),
    XfAssignKnob,
    CfxCenter(u8),
    /// An FX slot's effect by its place in `fx::INFO`.
    FxSelectKind(u8, u8, u8),
    Stub(Stub),
}

/// One function recordbox can be mapped to.
pub struct Func {
    /// rekordbox's `Name` of its mapping files.
    pub name: String,
    /// rekordbox's name for it in the MIDI setting window.
    pub display: String,
    pub tab: Tab,
    /// The ADD menu's submenu ("" = none).
    pub category: &'static str,
    pub ty: u8,
    pub per_deck: bool,
    pub act: Act,
}

impl Func {
    /// The physical mixer owns these controls. Keep dedicated STEM ISO and
    /// transport controls usable. A held FX control still owes its release.
    fn internal_mixer_only(&self, val: Val) -> bool {
        // An absolute OFF is a mixer edit, not a release owed by a held button.
        if matches!(self.act, Act::FxAssignState(..)) {
            return true;
        }
        if matches!(val, Val::On(false, _))
            || matches!(self.act, Act::StemIso | Act::StemIsoKnob(_) | Act::Panel(_))
        {
            return false;
        }
        matches!(self.tab, Tab::Mixer | Tab::Fx)
            || matches!(
                self.act,
                Act::XfAssignKnob
                    | Act::CfxCenter(_)
                    | Act::FxTapLong(_)
                    | Act::FxAssignHold(..)
                    | Act::FxSelectKind(..)
                    | Act::FxSelectTarget(_)
                    | Act::Rx3(
                        rx3_controls::Action::FxTarget(_)
                            | rx3_controls::Action::Slider
                            | rx3_controls::Action::Beat
                            | rx3_controls::Action::Release(..)
                    )
            )
    }
}

pub struct Registry {
    pub funcs: Vec<Func>,
    by_name: HashMap<String, u32>,
}

impl Registry {
    /// The tag of a name (index + 1), 0 when recordbox has no such function.
    pub fn tag(&self, name: &str) -> u32 {
        self.by_name.get(name).copied().unwrap_or(0)
    }
    pub fn get(&self, tag: u32) -> Option<&Func> {
        self.funcs.get((tag as usize).wrapping_sub(1))
    }
    pub fn by_name(&self, name: &str) -> Option<&Func> {
        self.get(self.tag(name))
    }
    /// The name is one of the MIDI setting window's commands.
    pub fn learnable(&self, name: &str) -> bool {
        self.by_name(name)
            .map(|f| f.tab != Tab::None)
            .unwrap_or(false)
    }
    /// The commands of a tab in ADD-menu order.
    pub fn of_tab(&self, tab: Tab) -> impl Iterator<Item = &Func> {
        self.funcs.iter().filter(move |f| f.tab == tab)
    }
}

pub fn registry() -> &'static Registry {
    static R: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        let funcs = build_registry();
        let mut by_name = HashMap::new();
        for (i, f) in funcs.iter().enumerate() {
            by_name.entry(f.name.clone()).or_insert(i as u32 + 1);
        }
        Registry { funcs, by_name }
    })
}

fn build_registry() -> Vec<Func> {
    use crate::sampler_ext::SmpAct;
    use Act as A;
    let mut v: Vec<Func> = vec![];
    let mut add = |tab: Tab,
                   category: &'static str,
                   display: &str,
                   name: &str,
                   ty: u8,
                   per_deck: bool,
                   act: Act| {
        v.push(Func {
            name: name.to_string(),
            display: display.to_string(),
            tab,
            category,
            ty,
            per_deck,
            act,
        })
    };
    let (b, rot, k7, ind, pad, val) = (T_BUTTON, T_ROTARY, T_KNOB7, T_INDICATOR, T_PAD, T_VALUE);

    // ---- DECK
    let t = Tab::Deck;
    add(t, "", "PlayPause", "PlayPause", b, true, A::PlayPause);
    add(t, "", "Stop", "DeckStop", b, true, A::DeckStop);
    add(t, "", "Cue", "Cue", b, true, A::Cue);
    add(
        t,
        "",
        "JumpToTrackStart",
        "JumpToTrackStart",
        b,
        true,
        A::TrackStart,
    );
    add(t, "", "TrackSearch Next", "TrackNext", b, true, A::Track(1));
    add(
        t,
        "",
        "TrackSearch Back",
        "TrackPrev",
        b,
        true,
        A::Track(-1),
    );
    add(t, "", "Search Forward", "SearchFwd", b, true, A::Search(1));
    add(t, "", "Search Reverse", "SearchRev", b, true, A::Search(-1));
    add(t, "", "NeedleSearch", "NeedleSearch", val, true, A::Needle);
    add(t, "", "Slip", "Slip", b, true, A::Slip);
    add(t, "", "Quantize", "Quantize", b, true, A::Quantize);
    add(t, "", "Reverse", "Reverse", b, true, A::Stub(Stub::Reverse));
    add(
        t,
        "",
        "SlipReverse",
        "SlipReverse",
        b,
        true,
        A::Stub(Stub::SlipReverse),
    );
    add(
        t,
        "",
        "Direction Reverse",
        "DirectionFwdRev",
        b,
        true,
        A::Stub(Stub::Direction(false)),
    );
    add(
        t,
        "",
        "Direction Slip Reverse",
        "DirectionSlipRev",
        b,
        true,
        A::Stub(Stub::Direction(true)),
    );
    add(t, "", "Vinyl", "Vinyl", b, true, A::Stub(Stub::Vinyl));
    add(
        t,
        "Jog Wheel",
        "Rotation (40h centre)",
        "LearnJogCentered",
        T_JOG_ROTATE,
        true,
        A::Jog(true),
    );
    add(
        t,
        "Jog Wheel",
        "Rotation (signed 7-bit)",
        "LearnJogSigned",
        T_JOG_ROTATE,
        true,
        A::Jog(true),
    );
    add(
        t,
        "Jog Wheel",
        "Seek (40h centre)",
        "LearnJogSeekCentered",
        T_JOG_ROTATE,
        true,
        A::JogSeek,
    );
    add(
        t,
        "Jog Wheel",
        "Seek (signed 7-bit)",
        "LearnJogSeekSigned",
        T_JOG_ROTATE,
        true,
        A::JogSeek,
    );
    add(
        t,
        "Jog Wheel",
        "Platter touch",
        "LearnJogTouch",
        T_JOG_TOUCH,
        true,
        A::JogTouch,
    );
    add(
        t,
        "",
        "Instinct P8 Scratch",
        "HerculesScratch",
        b,
        false,
        A::HerculesScratch,
    );
    add(
        t,
        "",
        "VinylBrakeSpeed LeftDeck",
        "VinylAdjustBrake.Left",
        k7,
        false,
        A::Stub(Stub::VinylBrake(0)),
    );
    add(
        t,
        "",
        "VinylBrakeSpeed RightDeck",
        "VinylAdjustBrake.Right",
        k7,
        false,
        A::Stub(Stub::VinylBrake(1)),
    );
    add(
        t,
        "",
        "Quantize All Decks",
        "Quantize4",
        b,
        false,
        A::QuantizeAll,
    );
    add(
        t,
        "",
        "Time Mode All Decks",
        "TimeMode4",
        b,
        false,
        A::TimeModeAll,
    );
    add(
        t,
        "",
        "Auto Cue All Decks",
        "AutoCue4",
        b,
        false,
        A::AutoCueAll,
    );
    add(t, "", "AutoCue", "AutoCue", b, true, A::Stub(Stub::AutoCue));
    add(
        t,
        "Tempo",
        "MasterTempo",
        "MasterTempo",
        b,
        true,
        A::MasterTempo,
    );
    add(t, "Tempo", "Tempo", "TempoSlider", k7, true, A::Tempo);
    add(
        t,
        "Tempo",
        "TempoRange",
        "TempoRange",
        b,
        true,
        A::TempoRange,
    );
    add(
        t,
        "Tempo",
        "TempoTakeOverLED Down",
        "TempoDown",
        ind,
        true,
        A::TempoLed(-1),
    );
    add(
        t,
        "Tempo",
        "TempoTakeOverLED Up",
        "TempoUp",
        ind,
        true,
        A::TempoLed(1),
    );
    add(
        t,
        "Tempo",
        "TempoReset",
        "TempoReset",
        b,
        true,
        A::TempoReset,
    );
    add(t, "Tempo", "Sync", "Sync", b, true, A::Sync);
    add(
        t,
        "Tempo",
        "SyncRate",
        "SyncRate",
        b,
        true,
        A::Stub(Stub::SyncRate),
    );
    add(t, "Tempo", "Master", "Master", b, true, A::Master);
    add(t, "Tempo", "TapBpm", "TapBpm", b, true, A::TapBpm);
    add(
        t,
        "Tempo",
        "PitchBend Up",
        "PitchBendUp",
        b,
        true,
        A::PitchBend(1),
    );
    add(
        t,
        "Tempo",
        "PitchBend Down",
        "PitchBendDown",
        b,
        true,
        A::PitchBend(-1),
    );
    add(t, "Loop", "AutoLoop", "AutoLoop", b, true, A::AutoLoop);
    add(t, "Loop", "4BeatLoop", "4BeatLoop", b, true, A::Loop4);
    add(
        t,
        "Loop",
        "CDJ four-beat loop / cut",
        "CdjFourBeatOrCut",
        b,
        true,
        A::CdjFourBeatOrCut,
    );
    add(
        t,
        "Loop",
        "ActiveLoop",
        "ActiveLoop",
        b,
        true,
        A::Stub(Stub::ActiveLoop),
    );
    add(
        t,
        "Loop",
        "Loop Half",
        "LoopHalf",
        b,
        true,
        A::LoopResize(0.5),
    );
    add(
        t,
        "Loop",
        "Loop Double",
        "LoopDouble",
        b,
        true,
        A::LoopResize(2.0),
    );
    add(
        t,
        "Loop",
        "Loop Size",
        "LoopHalfDouble",
        rot,
        true,
        A::LoopSize,
    );
    add(
        t,
        "Loop",
        "LoopMove Right",
        "LoopMoveRight",
        b,
        true,
        A::Stub(Stub::LoopMove(1)),
    );
    add(
        t,
        "Loop",
        "LoopMove Left",
        "LoopMoveLeft",
        b,
        true,
        A::Stub(Stub::LoopMove(-1)),
    );
    add(
        t,
        "Loop",
        "Loop Move",
        "LoopMove",
        rot,
        true,
        A::LoopMoveRot,
    );
    add(t, "Loop", "Loop In", "LoopIn", b, true, A::LoopIn);
    add(
        t,
        "Loop",
        "Loop ReTrigger",
        "ReTrigger",
        b,
        true,
        A::ReTrigger,
    );
    add(t, "Loop", "Loop Out", "LoopOut", b, true, A::LoopOut);
    add(t, "Loop", "ReloopExit", "ReloopExit", b, true, A::Reloop);
    for (i, beats) in crate::player_ext::LOOP_SIZES.iter().enumerate() {
        let label = [
            "1/64", "1/32", "1/16", "1/8", "1/4", "1/2", "1", "2", "4", "8", "16", "32", "64",
            "128", "256", "512",
        ][i];
        add(
            t,
            "Loop",
            &format!("AutoBeatLoop {label}"),
            &format!("BeatLoop{}", label.replace('/', "_")),
            b,
            true,
            A::BeatLoop(*beats),
        );
    }
    for (label, beats) in [
        ("1/3", 1.0 / 3.0),
        ("3/4", 0.75),
        ("3/2", 1.5),
        ("3", 3.0),
        ("5", 5.0),
        ("6", 6.0),
        ("7", 7.0),
        ("9", 9.0),
    ] {
        add(
            t,
            "Loop",
            &format!("AutoBeatLoop {label}"),
            &format!("BeatLoop{}", label.replace('/', "_")),
            b,
            true,
            A::BeatLoop(beats),
        );
    }
    for (label, beats) in [
        ("1_2", 0.5),
        ("1", 1.0),
        ("2", 2.0),
        ("4", 4.0),
        ("8", 8.0),
        ("16", 16.0),
        ("32", 32.0),
        ("64", 64.0),
    ] {
        for (direction, sign) in [("Forward", 1.0), ("Back", -1.0)] {
            add(
                t,
                "Beat Jump",
                &format!("Beat Jump {direction} {}", label.replace('_', "/")),
                &format!("BeatJumpFixed{direction}{label}"),
                b,
                true,
                A::BeatJumpFixed(sign * beats),
            );
        }
    }
    add(
        t,
        "Grid",
        "GridAdjust Half",
        "GridAdjustHalf",
        b,
        true,
        A::GridHalfDouble(false),
    );
    add(
        t,
        "Grid",
        "GridAdjust Double",
        "GridAdjustDouble",
        b,
        true,
        A::GridHalfDouble(true),
    );
    add(
        t,
        "Capture",
        "SlicerCapture",
        "SlicerCapture",
        b,
        true,
        A::Stub(Stub::SlicerCapture),
    );
    add(
        t,
        "KeyShift",
        "Semitone Up",
        "SemitoneUp",
        b,
        true,
        A::KeyShift(1),
    );
    add(
        t,
        "KeyShift",
        "Semitone Down",
        "SemitoneDown",
        b,
        true,
        A::KeyShift(-1),
    );
    add(t, "KeyShift", "KeySync", "KeySync", b, true, A::KeySync);
    add(t, "KeyShift", "KeyReset", "KeyReset", b, true, A::KeyReset);
    add(
        t,
        "STEMS",
        "ActiveStem Mute/Solo",
        "ActivePartMuteSolo",
        b,
        false,
        A::StemSolo,
    );

    for slot in 0..crate::groove::ROWS as u8 {
        let number = slot + 1;
        add(
            t,
            "STEMS",
            &format!("Drum Swap {number} Play/Stop"),
            &format!("DrumSwap{number}"),
            b,
            true,
            A::DrumSwap(slot),
        );
    }
    add(
        t,
        "STEMS",
        "Drum Capture On/Off",
        "DrumSwapCapture",
        b,
        true,
        A::DrumCapture,
    );
    add(
        t,
        "STEMS",
        "Drum Capture Length",
        "DrumSwapCaptureLength",
        b,
        true,
        A::DrumCaptureLength,
    );
    add(
        t,
        "STEMS",
        "Drum Capture Length Step",
        "DrumSwapCaptureLengthStep",
        rot,
        true,
        A::DrumCaptureLengthStep,
    );
    add(
        t,
        "STEMS",
        "Drum Swap Bank A",
        "DrumSwapBankA",
        b,
        true,
        A::DrumBank(0),
    );
    add(
        t,
        "STEMS",
        "Drum Swap Bank B",
        "DrumSwapBankB",
        b,
        true,
        A::DrumBank(1),
    );
    add(
        t,
        "STEMS",
        "Drum Swap Single",
        "DrumSwapSingle",
        b,
        true,
        A::DrumMulti(false),
    );
    add(
        t,
        "STEMS",
        "Drum Swap Multi",
        "DrumSwapMulti",
        b,
        true,
        A::DrumMulti(true),
    );
    for (denominator, suffix, label) in [
        (8, "1_8", "1/8"),
        (4, "1_4", "1/4"),
        (2, "1_2", "1/2"),
        (1, "1", "1"),
    ] {
        for (name, beat) in [
            ("Roll", crate::groove::DrumBeat::Roll(denominator)),
            ("Trans", crate::groove::DrumBeat::Trans(denominator)),
        ] {
            add(
                t,
                "STEMS",
                &format!("Drum {name} {label}"),
                &format!("Drum{name}{suffix}"),
                b,
                true,
                A::DrumBeat(beat),
            );
        }
    }
    add(
        t,
        "STEMS",
        "Drum Swap Gain",
        "DrumSwapGain",
        T_KNOB14,
        true,
        A::DrumGain,
    );

    // ---- PAD
    let t = Tab::Pad;
    add(t, "HotCue", "HotCueMode", "HotCue", b, true, A::PadMode(0));
    for n in 1..=16u8 {
        add(
            t,
            "HotCue",
            &format!("HotCue{n}"),
            &format!("PAD{n}_HotCue"),
            pad,
            true,
            A::HotCue(n - 1),
        );
    }
    for n in 1..=16u8 {
        add(
            t,
            "HotCue",
            &format!("HotCue{n} Delete"),
            &format!("PAD{n}_HotCue+Shift"),
            pad,
            true,
            A::HotCueDelete(n - 1),
        );
    }
    add(
        t,
        "MemoryCue",
        "MemoryCueCall Next",
        "Parameter1Right_HotCue",
        b,
        true,
        A::MemoryStep(1),
    );
    add(
        t,
        "MemoryCue",
        "MemoryCueCall Back",
        "Parameter1Left_HotCue",
        b,
        true,
        A::MemoryStep(-1),
    );
    add(
        t,
        "MemoryCue",
        "MemoryCue Set",
        "Memory",
        b,
        true,
        A::MemorySet,
    );
    add(
        t,
        "MemoryCue",
        "MemoryCue Delete",
        "Delete",
        b,
        true,
        A::MemoryDelete,
    );
    for bank in 1..=2u8 {
        add(
            t,
            "PadFX",
            &format!("PadFX{bank}Mode"),
            &format!("PadFx{bank}"),
            b,
            true,
            A::Stub(Stub::PadFxMode(bank)),
        );
        for n in 1..=16u8 {
            add(
                t,
                "PadFX",
                &format!("PadFX{bank} Pad{n}"),
                &format!("PAD{n}_PadFx{bank}"),
                pad,
                true,
                A::Stub(Stub::PadFx(bank, n - 1)),
            );
        }
        add(
            t,
            "PadFX",
            &format!("PadFX{bank}Beat Up"),
            &format!("Parameter1Right_PadFx{bank}"),
            b,
            true,
            A::Stub(Stub::PadFxBeat(bank, 1)),
        );
        add(
            t,
            "PadFX",
            &format!("PadFX{bank}Beat Down"),
            &format!("Parameter1Left_PadFx{bank}"),
            b,
            true,
            A::Stub(Stub::PadFxBeat(bank, -1)),
        );
    }
    for n in 1..=16u8 {
        add(
            t,
            "PadFX",
            &format!("PadFXCombination Pad{n}"),
            &format!("PAD{n}_PadFxCombination"),
            pad,
            true,
            A::Stub(Stub::PadFx(3, n - 1)),
        );
    }
    for (lp, mode) in [(false, "Slicer"), (true, "SlicerLoop")] {
        add(
            t,
            "Slicer",
            &format!("{mode}Mode"),
            mode,
            b,
            true,
            A::Stub(Stub::SlicerMode(lp)),
        );
        for n in 1..=8u8 {
            add(
                t,
                "Slicer",
                &format!("{mode} Pad{n}"),
                &format!("PAD{n}_{mode}"),
                pad,
                true,
                A::Stub(Stub::SlicerPad(lp, n - 1)),
            );
        }
    }
    for (lp, mode) in [(false, "Slicer"), (true, "SlicerLoop")] {
        add(
            t,
            "Slicer",
            &format!("{mode}Shift Left"),
            &format!("PAD5_{mode}+Shift"),
            pad,
            true,
            A::Stub(Stub::SlicerShift(lp, -1)),
        );
        add(
            t,
            "Slicer",
            &format!("{mode}Shift Right"),
            &format!("PAD6_{mode}+Shift"),
            pad,
            true,
            A::Stub(Stub::SlicerShift(lp, 1)),
        );
    }
    for (lp, mode) in [(false, "Slicer"), (true, "SlicerLoop")] {
        add(
            t,
            "Slicer",
            &format!("{mode}Roll Up"),
            &format!("Parameter1Right_{mode}"),
            b,
            true,
            A::Stub(Stub::SlicerRoll(lp, 1)),
        );
        add(
            t,
            "Slicer",
            &format!("{mode}Roll Down"),
            &format!("Parameter1Left_{mode}"),
            b,
            true,
            A::Stub(Stub::SlicerRoll(lp, -1)),
        );
    }
    for (lp, mode) in [(false, "Slicer"), (true, "SlicerLoop")] {
        add(
            t,
            "Slicer",
            &format!("{mode}Length Up"),
            &format!("Parameter2Right_{mode}"),
            b,
            true,
            A::Stub(Stub::SlicerLength(lp, 1)),
        );
        add(
            t,
            "Slicer",
            &format!("{mode}Length Down"),
            &format!("Parameter2Left_{mode}"),
            b,
            true,
            A::Stub(Stub::SlicerLength(lp, -1)),
        );
    }
    add(
        t,
        "BeatJump",
        "BeatJumpMode",
        "BeatJump",
        b,
        true,
        A::PadMode(2),
    );
    for n in 1..=16u8 {
        add(
            t,
            "BeatJump",
            &format!("BeatJump Pad{n}"),
            &format!("PAD{n}_BeatJump"),
            pad,
            true,
            A::BeatJumpPad(n - 1),
        );
    }
    add(
        t,
        "BeatJump",
        "BeatJump Page Right",
        "Parameter1Right_BeatJump",
        b,
        true,
        A::BeatJumpPage(1),
    );
    add(
        t,
        "BeatJump",
        "BeatJump Page Left",
        "Parameter1Left_BeatJump",
        b,
        true,
        A::BeatJumpPage(-1),
    );
    add(
        t,
        "BeatLoop",
        "BeatLoopMode",
        "BeatLoop",
        b,
        true,
        A::PadMode(3),
    );
    for n in 1..=16u8 {
        add(
            t,
            "BeatLoop",
            &format!("BeatLoop Pad{n}"),
            &format!("PAD{n}_BeatLoop"),
            pad,
            true,
            A::BeatLoopPad(n - 1),
        );
    }
    add(t, "STEMS", "StemsMode", "Stems", b, true, A::PadMode(1));
    // (Sources in the engine's order: 0 drums, 1 bass, 2 other, 3 vocals; FX rows as on screen.)
    add(
        t,
        "STEMS",
        "ActiveStem Inst",
        "ActivePartInst",
        pad,
        true,
        A::StemPart(2),
    );
    add(
        t,
        "STEMS",
        "ActiveStem Bass",
        "ActivePartBass",
        pad,
        true,
        A::StemPart(1),
    );
    add(
        t,
        "STEMS",
        "ActiveStem Vocal",
        "ActivePartVocal",
        pad,
        true,
        A::StemPart(3),
    );
    add(
        t,
        "STEMS",
        "ActiveStem Drums",
        "ActivePartDrums",
        pad,
        true,
        A::StemPart(0),
    );
    add(
        t,
        "STEMS",
        "ActiveStem FX Inst",
        "FXPartSelectInstOn",
        pad,
        false,
        A::StemFx(1),
    );
    add(
        t,
        "STEMS",
        "ActiveStem FX Bass",
        "FXPartSelectBassOn",
        pad,
        false,
        A::StemFx(2),
    );
    add(
        t,
        "STEMS",
        "ActiveStem FX Vocal",
        "FXPartSelectVocalOn",
        pad,
        false,
        A::StemFx(0),
    );
    add(
        t,
        "STEMS",
        "ActiveStem FX Drums",
        "FXPartSelectDrumsOn",
        pad,
        false,
        A::StemFx(3),
    );

    // ---- FX
    let t = Tab::Fx;
    add(
        t,
        "STEMS",
        "Drum Release FX",
        "DrumReleaseFx",
        b,
        true,
        A::DrumRelease,
    );
    add(
        t,
        "STEMS",
        "Select Drum Release FX",
        "DrumReleaseFxSelect",
        b,
        true,
        A::DrumReleaseSelect,
    );
    for u in 0..2u8 {
        let cat: &'static str = if u == 0 { "FX1" } else { "FX2" };
        for s in 0..3u8 {
            let p = format!("{cat}-{}", s + 1);
            add(
                t,
                cat,
                &format!("{p} LevelDepth"),
                &p,
                k7,
                false,
                A::FxLevel(u, s),
            );
            add(
                t,
                cat,
                &format!("{p} On"),
                &format!("{p}On"),
                b,
                false,
                A::FxOn(u, s),
            );
            add(
                t,
                cat,
                &format!("{p} Select Next"),
                &format!("{p}Select"),
                b,
                false,
                A::FxSelect(u, s, 1),
            );
            add(
                t,
                cat,
                &format!("{p} Select Back"),
                &format!("{p}SelectBack"),
                b,
                false,
                A::FxSelect(u, s, -1),
            );
            add(
                t,
                cat,
                &format!("{p} Beat Up"),
                &format!("{p}BeatUp"),
                b,
                false,
                A::FxBeat(u, s, 1),
            );
            add(
                t,
                cat,
                &format!("{p} Beat Down"),
                &format!("{p}BeatDown"),
                b,
                false,
                A::FxBeat(u, s, -1),
            );
        }
        add(
            t,
            cat,
            &format!("{cat} Multi/Single Toggle"),
            &format!("{cat}FXMode"),
            b,
            false,
            A::FxMode(u),
        );
        add(
            t,
            cat,
            &format!("{cat} Beat Up"),
            &format!("{cat}BeatUp"),
            b,
            false,
            A::FxUnitBeat(u, 1),
        );
        add(
            t,
            cat,
            &format!("{cat} Beat Down"),
            &format!("{cat}BeatDown"),
            b,
            false,
            A::FxUnitBeat(u, -1),
        );
        add(
            t,
            cat,
            &format!("{cat} BeatSize"),
            &format!("{cat}BeatUpDown"),
            rot,
            false,
            A::FxUnitBeatRot(u),
        );
        add(
            t,
            cat,
            &format!("{cat} BPM AutoMode"),
            &format!("{cat}AutoBeat"),
            b,
            false,
            A::FxAuto(u),
        );
        add(
            t,
            cat,
            &format!("{cat} BPM TapMode/TapBpm"),
            &format!("{cat}TapBeat"),
            b,
            false,
            A::FxTap(u),
        );
        add(
            t,
            cat,
            &format!("{cat} ReleaseFX Select"),
            &format!("{cat}ReleaseFXType"),
            rot,
            false,
            A::FxReleaseType(u),
        );
        add(
            t,
            cat,
            &format!("{cat} ReleaseFX Beat Up"),
            &format!("{cat}ReleaseFXBeatUp"),
            b,
            false,
            A::FxReleaseBeat(u, 1),
        );
        add(
            t,
            cat,
            &format!("{cat} ReleaseFX Beat Down"),
            &format!("{cat}ReleaseFXBeatDown"),
            b,
            false,
            A::FxReleaseBeat(u, -1),
        );
        add(
            t,
            cat,
            &format!("{cat} ReleaseFX On"),
            &format!("{cat}ReleaseFXOn"),
            b,
            false,
            A::FxReleaseOn(u),
        );
        for d in 0..4u8 {
            add(
                t,
                cat,
                &format!("{cat} AssignDeck{}", d + 1),
                &format!("{cat}Assign{}", d + 1),
                b,
                false,
                A::FxAssign(u, d),
            );
        }
    }
    for (i, ch) in ["CH1", "CH2", "CH3", "CH4", "Master", "Sampler"]
        .iter()
        .enumerate()
    {
        add(
            t,
            "CFX",
            &format!("CFX Parameter{ch}"),
            &format!("CFXParameter{ch}"),
            k7,
            false,
            A::CfxColor(i as u8),
        );
    }
    add(
        t,
        "CFX",
        "CFX Select Next",
        "CFXSelect",
        b,
        false,
        A::CfxSelect(1),
    );
    add(
        t,
        "CFX",
        "CFX Select Back",
        "CFXSelectBack",
        b,
        false,
        A::CfxSelect(-1),
    );

    // ---- SAMPLER
    let t = Tab::Sampler;
    add(
        t,
        "Sampler",
        "SamplerMode",
        "Sampler",
        b,
        true,
        A::PadMode(crate::ui_perf::PAD_SAMPLER),
    );
    for n in 1..=8u8 {
        add(
            t,
            "Sampler",
            &format!("Sampler{n} Play"),
            &format!("PAD{n}_Sampler"),
            pad,
            true,
            A::SamplerPad(n - 1, false),
        );
    }
    for n in 1..=8u8 {
        add(
            t,
            "Sampler",
            &format!("Sampler{n} Stop"),
            &format!("PAD{n}_Sampler+Shift"),
            pad,
            true,
            A::SamplerPadStop(n - 1),
        );
    }
    add(
        t,
        "VelocitySampler",
        "VelocitySamplerMode",
        "VelocitySampler",
        b,
        true,
        A::PadMode(crate::ui_perf::PAD_SAMPLER),
    );
    for n in 1..=8u8 {
        add(
            t,
            "VelocitySampler",
            &format!("VelocitySampler{n} Play"),
            &format!("PAD{n}_VelocitySampler"),
            pad,
            true,
            A::SamplerPad(n - 1, true),
        );
    }
    for n in 1..=8u8 {
        add(
            t,
            "VelocitySampler",
            &format!("VelocitySampler{n} Stop"),
            &format!("PAD{n}_VelocitySampler+Shift"),
            pad,
            true,
            A::SamplerPadStop(n - 1),
        );
    }
    add(
        t,
        "Bank",
        "SamplerBank Up/SeqEraseMode",
        "Parameter1Right_Sampler",
        b,
        true,
        A::SamplerBank(1),
    );
    add(
        t,
        "Bank",
        "SamplerBank Down/SeqMuteMode",
        "Parameter1Left_Sampler",
        b,
        true,
        A::SamplerBank(-1),
    );
    add(
        t,
        "",
        "SamplerGain",
        "SamplerGain",
        k7,
        false,
        A::SamplerGain,
    );
    add(
        t,
        "",
        "SamplerVolume",
        "SamplerVolume",
        k7,
        false,
        A::SamplerVolume,
    );
    add(
        t,
        "",
        "SamplerSync",
        "SamplerSync",
        b,
        false,
        A::Smp(SmpAct::Sync),
    );
    add(
        t,
        "",
        "SamplerMaster",
        "SamplerMaster",
        b,
        false,
        A::Smp(SmpAct::Master),
    );
    add(t, "", "SamplerCue", "SamplerCue", b, false, A::SamplerCue);
    add(
        t,
        "",
        "SamplerQuantize",
        "SamplerQuantize",
        b,
        false,
        A::Smp(SmpAct::Quantize),
    );
    add(
        t,
        "Sequence",
        "SequencerRec",
        "SequencerRec",
        b,
        true,
        A::Smp(SmpAct::SeqRec),
    );
    add(
        t,
        "Sequence",
        "SequencerStart",
        "SequencerStart",
        b,
        true,
        A::Smp(SmpAct::SeqPlay),
    );
    add(
        t,
        "Sequence",
        "SequencerSave",
        "SaveSequence",
        b,
        true,
        A::Smp(SmpAct::SeqSave),
    );
    add(
        t,
        "Sequence",
        "SequencerSlotSelect Next",
        "SelectSlot",
        b,
        true,
        A::Smp(SmpAct::SeqStep(1)),
    );
    add(
        t,
        "Sequence",
        "SequenceLoad",
        "SequenceLoad",
        b,
        true,
        A::Smp(SmpAct::SeqLoad(255)),
    );
    add(
        t,
        "Sequence",
        "SequenceCallMode",
        "SequenceCall",
        b,
        true,
        A::PadMode(crate::ui_perf::PAD_SEQ_CALL),
    );
    for n in 1..=8u8 {
        add(
            t,
            "Sequence",
            &format!("SequenceCall{n} Play"),
            &format!("PAD{n}_SequenceCall"),
            pad,
            true,
            A::SeqCall(n - 1, false),
        );
    }
    for n in 1..=8u8 {
        add(
            t,
            "Sequence",
            &format!("SequenceCall{n} Stop"),
            &format!("PAD{n}_SequenceCall+Shift"),
            pad,
            true,
            A::SeqCall(n - 1, true),
        );
    }

    // ---- MIXER
    let t = Tab::Mixer;
    add(t, "", "Gain", "Gain", k7, true, A::Trim);
    add(t, "", "EQ High", "EQHigh", k7, true, A::Eq(2));
    add(t, "", "EQ Mid", "EQMid", k7, true, A::Eq(1));
    add(t, "", "EQ Low", "EQLow", k7, true, A::Eq(0));
    add(t, "", "HeadphoneCue", "HeadphoneCue", b, true, A::HeadCue);
    add(t, "", "ChannelFader", "ChannelFader", k7, true, A::ChFader);
    add(t, "", "HeadphonesMix", "HeadphonesMix", k7, false, A::HpMix);
    add(
        t,
        "",
        "HeadphonesVolume",
        "HeadphonesVolume",
        k7,
        false,
        A::HpLevel,
    );
    add(t, "", "CrossFader", "CrossFader", k7, false, A::CrossFader);
    add(
        t,
        "",
        "CrossfaderAssignA",
        "CrossfaderAssign.A",
        b,
        true,
        A::XfAssign(1),
    );
    add(
        t,
        "",
        "CrossfaderAssignB",
        "CrossfaderAssign.B",
        b,
        true,
        A::XfAssign(2),
    );
    add(
        t,
        "",
        "CrossfaderAssignThru",
        "CrossfaderAssign.Thru",
        b,
        true,
        A::XfAssign(0),
    );
    add(
        t,
        "",
        "MasterLevel",
        "MasterLevel",
        k7,
        false,
        A::MasterLevel,
    );
    add(t, "", "Mixer Panel", "MixerPanel", b, false, A::Panel(2));
    add(
        t,
        "STEMS",
        "StemISO Mode",
        "PartIsolator",
        b,
        true,
        A::StemIso,
    );
    add(
        t,
        "STEMS",
        "StemISO Inst/Bass",
        "PartIsolatorInst",
        k7,
        true,
        A::StemIsoKnob(1),
    );
    add(
        t,
        "STEMS",
        "StemISO Vocal",
        "PartIsolatorVocal",
        k7,
        true,
        A::StemIsoKnob(2),
    );
    add(
        t,
        "STEMS",
        "StemISO Drums",
        "PartIsolatorDrums",
        k7,
        true,
        A::StemIsoKnob(0),
    );

    // ---- BROWSE
    let t = Tab::Browse;
    add(t, "", "Browse", "Browse", rot, false, A::Browse);
    add(
        t,
        "",
        "Refresh Browser",
        "BrowseRefresh",
        b,
        false,
        A::BrowseRefresh,
    );
    add(t, "", "Browse Up", "BrowseUp", b, false, A::BrowseStep(-1));
    add(
        t,
        "",
        "Browse Down",
        "BrowseDown",
        b,
        false,
        A::BrowseStep(1),
    );
    add(t, "", "BrowseForward", "Forward", b, false, A::Forward);
    add(t, "", "BrowseBack", "Back", b, false, A::Back);
    add(
        t,
        "",
        "Browse Jump Up",
        "BrowseJumpUp",
        b,
        false,
        A::BrowseStep(-10),
    );
    add(
        t,
        "",
        "Browse Jump Down",
        "BrowseJumpDown",
        b,
        false,
        A::BrowseStep(10),
    );
    add(t, "", "AddToTagList", "AddToTagList", b, false, A::TagList);
    add(
        t,
        "",
        "RelatedTracks",
        "RelatedTracks",
        b,
        false,
        A::Related,
    );
    add(t, "", "Area", "Area", b, false, A::Area);
    add(t, "", "Area Right", "AreaRight", b, false, A::Forward);
    add(t, "", "Area Left", "AreaLeft", b, false, A::Back);
    add(t, "", "Load", "Load", b, true, A::Load);
    add(
        t,
        "",
        "InstantDoubles",
        "InstDoubles",
        b,
        true,
        A::InstDoubles,
    );
    add(t, "", "SortBPM", "SortBPM", b, false, A::Sort(Col::Bpm));
    add(t, "", "SortSONG", "SortSONG", b, false, A::Sort(Col::Title));
    add(
        t,
        "",
        "SortTRACK",
        "SortTRACK",
        b,
        false,
        A::Sort(Col::TrackNumber),
    );
    add(
        t,
        "",
        "SortARTIST",
        "SortARTIST",
        b,
        false,
        A::Sort(Col::Artist),
    );
    add(t, "", "SortKEY", "SortKEY", b, false, A::Sort(Col::Key));

    // ---- OTHER
    let t = Tab::Other;
    add(t, "", "FXPanel", "FxPanel", b, false, A::Panel(0));
    add(t, "", "SamplerPanel", "SamplerPanel", b, false, A::Panel(1));
    add(
        t,
        "",
        "RecPanel",
        "RecPanel",
        b,
        false,
        A::Stub(Stub::RecPanel),
    );
    add(t, "", "WaveZoom", "Zoom", rot, false, A::Zoom);
    add(
        t,
        "",
        "AutoMix StartStop",
        "AutoMixStartStop",
        b,
        false,
        A::Stub(Stub::AutoMixStartStop),
    );
    add(
        t,
        "",
        "PanelSelect Next",
        "PanelForward",
        b,
        false,
        A::PanelStep(1),
    );
    add(
        t,
        "",
        "PanelSelect Back",
        "PanelBack",
        b,
        false,
        A::PanelStep(-1),
    );
    add(
        t,
        "",
        "BrowseView",
        "SwitchActiveWindow",
        b,
        false,
        A::BrowseView,
    );

    // ---- MIXPOINTLINK
    let t = Tab::MixPointLink;
    for (i, (d, n, pd)) in [
        ("MixPointLinkPanel", "MixPointLinkPanel", false),
        ("MixPointLink CueSelect Next", "MixPointSelectNext", true),
        ("MixPointLink CueSelect Back", "MixPointSelectPrev", true),
        ("MixPointLink Set", "MixPointLink", true),
        ("MixPointLink Exit", "MixPointLinkExit", true),
        ("MixPointLink Deck Select", "MixPointLinkDeck", true),
        ("MixPointLink Silent", "MixPointLinkSilent", true),
    ]
    .iter()
    .enumerate()
    {
        add(t, "", d, n, b, *pd, A::Stub(Stub::MixPointLink(i as u8)));
    }

    // ---- factory mappings only: MIDI Learn does not offer these
    let t = Tab::None;
    add(t, "", "", "JogScratch", b, true, A::Jog(true));
    add(t, "", "", "JogPitchBend", b, true, A::Jog(false));
    add(t, "", "", "WheelPitchBend", b, true, A::Jog(false));
    add(t, "", "", "JogSearch", b, true, A::JogSearch);
    add(t, "", "", "WheelSearch", b, true, A::JogSearch);
    add(t, "", "", "JogTouch", b, true, A::JogTouch);
    // Held with the jog: the beat grid's interval or position (#321, `grid_jog`).
    add(
        t,
        "",
        "",
        "GridAdjust",
        b,
        true,
        A::GridJog(grid_jog::GridEdit::Adjust),
    );
    add(
        t,
        "",
        "",
        "GridSlide",
        b,
        true,
        A::GridJog(grid_jog::GridEdit::Slide),
    );
    add(t, "", "", "Shift", b, true, A::Shift);
    // Hardware can report a long press of LOOP IN as its own 4-beat loop code.
    add(t, "", "", "4BeatLoopLongPress", b, true, A::Loop4);
    // Crossfader assign as a knob: A at 0x00, THRU at 0x40, B at 0x7F.
    add(t, "", "", "CrossfaderAssign", k7, true, A::XfAssignKnob);
    for ch in 0..4u8 {
        // (The CFX knob's centre click: the knob back to the middle.)
        add(
            t,
            "",
            "",
            &format!("CFXParameterCH{}Center", ch + 1),
            b,
            false,
            A::CfxCenter(ch),
        );
    }
    // CDJ-style CALL buttons step through memory cues or resize the running loop.
    add(t, "", "", "CallNext", b, true, A::CallStep(1));
    add(t, "", "", "CallPrev", b, true, A::CallStep(-1));
    // (Vinyl Speed Adjust knobs of a deck: brake, start, or both. `deviceVinylAdjust`.)
    add(t, "", "", "VinylAdjustBrake", k7, true, A::VinylAdjust(0));
    add(t, "", "", "VinylAdjustStart", k7, true, A::VinylAdjust(1));
    add(
        t,
        "",
        "",
        "VinylAdjustTouchRelease",
        k7,
        true,
        A::VinylAdjust(2),
    );
    for u in 0..2u8 {
        let cat = if u == 0 { "FX1" } else { "FX2" };
        // TAP pressed: a tap; held for a second: back to AUTO (`RbxBpmPanelDeviceComponent`).
        add(
            t,
            "",
            "",
            &format!("{cat}TapBeatWithLongPress"),
            b,
            false,
            A::FxTapLong(u),
        );
        // A channel switch's positions: the assign follows the switch (on while its code is
        // held, off when released; `RbxFxDeviceComponent::eventOnChanged` $_1 with "set").
        for (i, ch) in ["CH1", "CH2", "CH3", "CH4"].iter().enumerate() {
            add(
                t,
                "",
                "",
                &format!("{cat}Assign.{ch}"),
                b,
                false,
                A::FxAssignHold(u, i as u8),
            );
        }
        add(
            t,
            "",
            "",
            &format!("{cat}Assign.SAMPLER"),
            b,
            false,
            A::FxAssignHold(u, crate::fx::SAMPLER as u8),
        );
        // A slot's effect chosen by name (`FX1-1Select.ECHO`): rekordbox's effect names in
        // capitals without spaces or brackets.
        for sl in 0..3u8 {
            for (i, info) in crate::fx::INFO.iter().enumerate() {
                let key: String = info
                    .name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_uppercase();
                add(
                    t,
                    "",
                    "",
                    &format!("{cat}-{}Select.{key}", sl + 1),
                    b,
                    false,
                    A::FxSelectKind(u, sl, i as u8),
                );
            }
        }
        add(
            t,
            "",
            "",
            &format!("{cat}Assign.MASTER"),
            b,
            false,
            A::FxAssignHold(u, crate::fx::MASTER as u8),
        );
        for ch in (0..4u8).chain([crate::fx::MASTER as u8]) {
            add(
                t,
                "",
                "",
                &format!("FlxAssignState{u}_{ch}"),
                b,
                false,
                A::FxAssignState(u, ch),
            );
        }
    }
    for (_, name, target) in GRV6_FX_SELECTOR {
        add(t, "", "", name, b, false, A::FxSelectTarget(target));
    }
    for (slot, division) in [16, 8, 4, 2].into_iter().enumerate() {
        add(
            Tab::Pad,
            "Hercules",
            &format!("Roll 1/{division}"),
            &format!("HerculesRoll1_{division}"),
            pad,
            true,
            A::Rx3(rx3_controls::Action::Slip(slot as u8)),
        );
    }
    rx3_controls::register(&mut add);
    controller_controls::register(&mut add);
    performance::register(&mut add);
    flx_controls::register(&mut add);
    keyboard::register(&mut add);
    opus_controls::register(&mut add);
    numark_fx::register(&mut add);
    // Transport-free, fixed sampler slots for the input-only sequencer template.
    for slot in 0..crate::sampler::PADS {
        add(
            Tab::None,
            "",
            "",
            &format!("SequenceSamplerPad{}", slot + 1),
            b,
            false,
            A::SequenceSamplerPad(slot as u8),
        );
        add(
            Tab::None,
            "",
            "",
            &format!("SamplerFixedStop{}", slot + 1),
            b,
            false,
            A::SamplerFixedStop(slot as u8),
        );
    }
    v
}

// ---------------------------------------------------------------------- shared state

/// A light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Led {
    Off,
    On,
    /// Blinking in the row's `Blink=` cycle (500 ms without one).
    Blink,
    /// Transport feedback sets its own blink interval in milliseconds.
    BlinkMs(u16),
    Value(u8),
}

/// What the workers need to know about a deck, refreshed by the interface every frame.
#[derive(Clone, Copy, Debug)]
pub struct DeckSnap {
    pub loaded: bool,
    pub ui_preview: bool,
    pub cue_point: f64,
    /// Hot cues A to P: start and, for a loop, its end (seconds).
    pub hot: [Option<(f64, Option<f64>)>; 16],
    /// The effective Hot Cue lattice for this deck (including parked deck Q).
    pub hot_quantize: Option<(crate::deck::QType, f64)>,
    pub smart_cue: bool,
    pub beat_jump_page: u8,
    /// The tempo range as a fraction (0.10 = +-10 %).
    pub range: f64,
    pub follower: bool,
    pub stem_iso_on: bool,
    #[cfg(feature = "x1-usb")]
    pub channel_fader: f32,
    /// Crossfader side: 0 THRU, 1 A, 2 B.
    pub assign: u8,
    /// The on-screen position of the knob a pick-up compares with (LOW, MID, HIGH).
    pub eq: [f32; 3],
    pub stem_iso: [f32; 3],
    /// What loop, Beat Jump and sync presses read on the worker (#117).
    pub inputs: crate::deck_actions::DeckInputs,
    pub loops: crate::deck_actions::LoopMemory,
    /// BEAT SYNC state. `bpm` is unused (the worker reads it at the playhead) and
    /// `bpm_only` is MIX POINT LINK's BPM-only switch before BEAT SYNC gates it.
    pub sync: crate::deck_actions::SyncDeck,
    /// The deck's COLOR knob reaches its filter (Performance, not bypassed or held off).
    pub colour_passes: bool,
}

impl Default for DeckSnap {
    fn default() -> DeckSnap {
        DeckSnap {
            loaded: false,
            ui_preview: false,
            cue_point: 0.0,
            hot: [None; 16],
            hot_quantize: None,
            smart_cue: false,
            beat_jump_page: 1,
            range: 0.10,
            follower: false,
            stem_iso_on: false,
            #[cfg(feature = "x1-usb")]
            channel_fader: 1.0,
            assign: 0,
            eq: [0.5; 3],
            stem_iso: [0.5; 3],
            inputs: Default::default(),
            loops: Default::default(),
            sync: Default::default(),
            colour_passes: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub perf: bool,
    pub count: u8,
    pub active: u8,
    pub decks: [DeckSnap; 4],
    pub curve: u8,
    pub hardware_crossfader: Option<crate::audio::HardwareCrossfader>,
    pub performance_crossfader_curve: u8,
    /// The sampler: the bank, how many pads it has, which are loaded, and whether pads play
    /// (the sequencer's MUTE / ERASE modes give them another meaning).
    pub bank: u8,
    pub smp_pads: u8,
    pub smp_loaded: u16,
    pub smp_plain: bool,
    pub velocity_curve: u8,
    pub takeover_eq_iso: bool,
    pub rpm45: bool,
    /// BEAT SYNC's rules, with the master limited to the decks shown.
    pub sync: crate::deck_actions::SyncRules,
    /// MASTER as set (`px.master`, unlimited).
    pub master: u8,
    pub sampler_bpm: f64,
    /// The loop size (Preferences) and AUTO BEAT LOOP's length.
    pub loop_beats: f64,
    pub auto_loop_beats: f64,
    /// The newest worker change (`WorkerState`) the interface had taken over when it made
    /// this snapshot. Newer worker changes take precedence over its values.
    pub worker_seq: u64,
    /// Per Beat FX unit, whether it is in single mode, where the worker may ride its LEVEL
    /// knobs (#117): Performance with the internal mixer, and no other controller routing it.
    pub fx_single: [Option<bool>; 2],
    /// Per Beat FX unit, the multi slot a controller's beat target selector chose for the unit
    /// BEAT buttons and rotary (`fx_beat_targets`), which the switch owner applies (#117).
    pub fx_beat_target: [Option<u8>; 2],
    /// Track end warning, seconds before the end (0 = off; `DeckPrefs::end_warning_secs`).
    pub end_warning_secs: u16,
}

impl Default for Snapshot {
    fn default() -> Snapshot {
        Snapshot {
            perf: true,
            count: 2,
            active: 0,
            decks: [DeckSnap::default(); 4],
            curve: 1,
            hardware_crossfader: None,
            performance_crossfader_curve: 16,
            bank: 0,
            smp_pads: 16,
            smp_loaded: 0,
            smp_plain: true,
            velocity_curve: 3,
            takeover_eq_iso: false,
            rpm45: false,
            sync: crate::deck_actions::SyncRules {
                perf: true,
                two: true,
                master: 0,
                smp_master: false,
                multi: true,
                beat: true,
                limited: false,
            },
            master: 0,
            sampler_bpm: 120.0,
            loop_beats: 4.0,
            auto_loop_beats: 4.0,
            worker_seq: 0,
            fx_single: [None; 2],
            fx_beat_target: [None; 2],
            end_warning_secs: 0,
        }
    }
}

/// An engine value a worker set ahead of the interface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Param {
    ChFader,
    Trim,
    Eq(u8),
    CrossFader,
    Tempo,
    /// A deck channel's Sound Color FX knob (#117).
    CfxColor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingParam {
    deck: u8,
    param: Param,
    value: f32,
    seq: u64,
    stem_iso: bool,
}

/// What a worker loop or jump press leaves for the interface besides its loop points.
#[derive(Default)]
struct PressEffect {
    /// A stopped deck's new cue point.
    cue_point: Option<f64>,
    /// The interface saves a changed loop size (LOOP 1/2 and x2 do; BEAT LOOP does not).
    save_loop_size: bool,
}

/// After this long without an interface frame, presses stop waiting for it (#117): an
/// earlier interface-only press no longer holds back a worker press, the hidden-window drain
/// runs and BEAT SYNC followers are refreshed on the worker.
const HIDDEN_DRAIN_MS: u64 = 50;

/// What reaches the interface thread.
pub enum UiEvent {
    /// One position in the current ordered set of fast mixer mirrors.
    Mixer,
    /// One notification for the latest headphone controls, regardless of sweep length.
    Headphones,
    Control {
        device: Arc<str>,
        tag: u32,
        deck: u8,
        val: Val,
        fast_done: bool,
        seq: u64,
        rx3: Option<rx3_controls::Origin>,
        expires: Option<Instant>,
        transport_origin: Option<TransportOrigin>,
        capture_at: Option<crate::groove::capture::Edge>,
    },
    /// A message seen while LEARN is armed.
    Learn {
        device: std::sync::Weak<Device>,
        input_epoch: u64,
        msg: [u8; 3],
    },
    /// A device came or went.
    Ports {
        removed: Vec<String>,
        paused: Vec<String>,
    },
}

// Time-sensitive presses and relative moves refer to the sound at the time of
// the gesture. Keep their releases, persistent switch positions and the UI
// mirrors of actions already applied by the engine, even after a long UI pause.
const DEFERRED_TRANSPORT_MAX_AGE: Duration = Duration::from_millis(500);

fn deferred_transport_deadline(
    act: Act,
    value: Val,
    fast_done: bool,
    clock: impl FnOnce() -> Instant,
) -> Option<Instant> {
    use rx3_controls::Action as Rx3;
    let pending = match value {
        Val::On(true, _) => matches!(
            act,
            Act::AutoLoop | Act::Loop4 | Act::CdjFourBeatOrCut | Act::LoopIn | Act::LoopOut | Act::Reloop | Act::ReTrigger
            | Act::BeatLoop(_) | Act::BeatLoopPad(_) | Act::BeatJumpPad(_) | Act::BeatJumpFixed(_)
            | Act::LoopResize(_) | Act::Stub(Stub::LoopMove(_)) | Act::Sync | Act::Master | Act::KeySync
            | Act::KeyShift(_) | Act::KeyReset | Act::TapBpm | Act::Search(_) | Act::PitchBend(_)
            | Act::FxOn(..) | Act::FxSelect(..) | Act::FxBeat(..) | Act::CfxSelect(_)
            | Act::FxUnitBeat(..) | Act::FxTap(_) | Act::FxTapLong(_)
            | Act::FxReleaseBeat(..) | Act::FxReleaseOn(_)
            | Act::NumarkFx(numark_fx::Action::Select(..) | numark_fx::Action::Paddle)
            | Act::Rx3(Rx3::Loop(..) | Rx3::Jump(..) | Rx3::Gate(_) | Rx3::Slip(_) | Rx3::Release(..))
            | Act::Stub(Stub::PadFx(..) | Stub::PadFxBeat(..) | Stub::Reverse | Stub::SlipReverse
                | Stub::SlicerPad(..) | Stub::SlicerShift(..) | Stub::SlicerRoll(..) | Stub::SlicerLength(..))
            | Act::Performance(performance::Action::Jump(_) | performance::Action::KeyPad(_) | performance::Action::JumpBank(_))
            // Switches and steps that only the interface applies (#117 review): pressed
            // while no frame runs, they expire instead of replaying when frames resume.
            | Act::BeatJumpPage(_) | Act::Quantize | Act::QuantizeAll | Act::Slip | Act::MasterTempo
            | Act::TempoReset | Act::TempoRange | Act::MemoryStep(_) | Act::MemorySet | Act::MemoryDelete
            | Act::HotCueDelete(_) | Act::Load | Act::Track(_) | Act::TrackStart | Act::PadMode(_)
            | Act::GridHalfDouble(_) | Act::StemPart(_) | Act::StemFx(_) | Act::StemSolo
            | Act::FxMode(_) | Act::FxAuto(_) | Act::FxAssign(..)
        ),
        Val::Rel(delta) => {
            delta != 0
                && matches!(
                    act,
                    Act::LoopSize
                        | Act::LoopMoveRot
                        | Act::FxSelect(..)
                        | Act::FxUnitBeatRot(_)
                        | Act::FxReleaseType(_)
                        | Act::Opus(opus_controls::Action::FxTime(_))
                        | Act::NumarkFx(numark_fx::Action::Beat)
                )
        }
        // X-PAD is touch-relative to the effect selected at that instant. Unlike
        // a physical fader, a finger position does not persist after release.
        Val::Abs { .. } | Val::Raw(_) => matches!(act, Act::Rx3(Rx3::Slider | Rx3::Beat)),
        _ => false,
    };
    (!fast_done && pending).then(|| clock() + DEFERRED_TRANSPORT_MAX_AGE)
}

pub struct TransportOrigin {
    device: std::sync::Weak<Device>,
    epoch: u64,
}

impl TransportOrigin {
    fn capture(device: &Arc<Device>) -> Self {
        Self {
            device: Arc::downgrade(device),
            epoch: device.input_epoch.load(Relaxed),
        }
    }

    fn current(&self) -> bool {
        self.device.upgrade().is_some_and(|dev| {
            dev.alive.load(Relaxed) && self.epoch == dev.input_epoch.load(Relaxed)
        })
    }
}

fn deferred_transport_expired(expires: Option<Instant>, now: Instant) -> bool {
    expires.is_some_and(|deadline| now >= deadline)
}

/// Controls the worker applies whatever the row's Fast option (#117).
fn worker_press(act: Act) -> bool {
    matches!(
        act,
        Act::LoopIn
            | Act::LoopOut
            | Act::Reloop
            | Act::ReTrigger
            | Act::AutoLoop
            | Act::Loop4
            | Act::CdjFourBeatOrCut
            | Act::LoopResize(_)
            | Act::LoopSize
            | Act::BeatLoop(_)
            | Act::BeatLoopPad(_)
            | Act::BeatJumpPad(_)
            | Act::BeatJumpFixed(_)
            | Act::Sync
            | Act::Master
            | Act::GridJog(_)
            | Act::CfxColor(_)
            | Act::FxLevel(..)
            | Act::FxOn(..)
            | Act::FxSelect(..)
            | Act::FxBeat(..)
            | Act::FxUnitBeat(..)
            | Act::FxUnitBeatRot(_)
            | Act::FxMode(_)
            | Act::FxSelectKind(..)
            | Act::BeatJumpPage(_)
            | Act::Performance(performance::Action::JumpBank(_))
    )
}

/// Interface presses that change what worker presses on their deck read: Q, SLIP, REVERSE,
/// TEMPO RESET (sync), a memory cue's loop and, when the worker cannot apply it, the Beat
/// Jump page. While one waits for the interface, the deck's worker presses wait behind it,
/// with or without frames (#117 review).
fn changes_worker_input(act: Act) -> bool {
    matches!(
        act,
        Act::Quantize
            | Act::QuantizeAll
            | Act::Slip
            | Act::Stub(Stub::Reverse | Stub::SlipReverse)
            | Act::TempoReset
            | Act::MemoryStep(_)
            | Act::BeatJumpPage(_)
            | Act::Performance(performance::Action::JumpBank(_))
    )
}

fn beat_jump_page_action(act: Act) -> bool {
    matches!(
        act,
        Act::BeatJumpPage(_) | Act::Performance(performance::Action::JumpBank(_))
    )
}

#[derive(Default)]
struct NamedRows {
    entries: HashMap<(&'static str, u8), Vec<Entry>>,
    last: HashMap<u16, u16>,
    jog_interval: Duration,
    last_ring: [Option<Instant>; 5],
    loads: [feedback::LoadPulse; 5],
}

impl NamedRows {
    fn due(&mut self, deck: u8, now: Instant) -> bool {
        let last = &mut self.last_ring[deck as usize];
        if last.is_some_and(|seen| now.saturating_duration_since(seen) < self.jog_interval) {
            return false;
        }
        *last = Some(now);
        true
    }
}

struct OutState {
    queue: OutQueue,
    blink: Blinker,
    /// Blinking codes: the entry to light and its priority.
    blinking: HashMap<u16, (Entry, i32)>,
    /// Neutral packets for the native lamps/displays this connection actually drove.
    /// Retain an old profile's rows until the connected output has been released.
    clear_on_close: std::collections::BTreeMap<u16, feedback::Packets>,
    link: ports::FeedbackLink,
}

impl OutState {
    fn feedback(&mut self, codec: feedback::Codec, entry: &Entry, value: u16, neutral: u16) {
        if let Some((first, second)) = codec.messages(entry, value) {
            if codec.native() && value != neutral {
                if let Some(offs) = codec.messages(entry, neutral) {
                    self.clear_on_close.insert(entry.code, offs);
                }
            }
            self.queue.push(first, entry.opts.priority);
            if let Some(low) = second {
                self.queue.push(low, entry.opts.priority);
            }
        }
    }

    fn led(&mut self, codec: feedback::Codec, map: &MidiMap, entry: &Entry, value: u8) {
        let value = if entry.kind == Kind::IndicatorHiRes {
            u16::from(value) * 129
        } else {
            u16::from(map.led_message(entry, value)[2])
        };
        self.feedback(codec, entry, value, u16::from(map.led_message(entry, 0)[2]));
    }
}

#[derive(Default)]
struct MappingSource {
    builtin: Option<crate::midi_csv::TrialProfile>,
    factory: Option<PathBuf>,
    user: Option<(PathBuf, bool)>, // path and whether it came from AlphaTheta rekordbox
}

/// One connected controller.
pub struct Device {
    pub name: String,
    /// Queued events outlive an unplugged port. Allocate their label only once.
    ui_name: Arc<str>,
    input_id: String,
    feedback: feedback::Codec,
    flx_layout: Option<Mutex<flx_controls::Layout>>,
    pitch_straight: Option<bool>,
    flx_selecting: [AtomicBool; 4],
    pub map: Mutex<MidiMap>,
    /// A trial temporarily replaces only this connected port's map.
    profile_original: Mutex<Option<MidiMap>>,
    /// The rekordbox installed here has a factory mapping for it.
    pub factory: bool,
    source: Mutex<MappingSource>,
    /// rekordbox runs a hardware handshake with this model before it treats it as started.
    /// The ordinary MIDI port can still receive and send its documented messages
    /// when the controller offers a separate generic MIDI mode.
    pub needs_auth: bool,
    output_ready: AtomicBool,
    pub learning: AtomicBool,
    input_epoch: Arc<AtomicU64>,
    pub alive: AtomicBool,
    out_index: Mutex<HashMap<(u32, u8), Vec<Entry>>>,
    leds: Mutex<HashMap<(u32, u8), Led>>,
    /// Named indicator rows are indexed once when a mapping changes.
    named: Mutex<NamedRows>,
    out: Mutex<OutState>,
    out_cv: Condvar,
    interval_ms: AtomicU64,
    rmx_jog: bool,
    jog: Mutex<[Platter; 4]>,
    scan: Mutex<[Scan; 4]>,
    /// Last Load press per deck (the DDJ-400 family's double press = Instant Doubles).
    load_at: Mutex<[Option<Instant>; 4]>,
    controller_reports: Mutex<controller_controls::Reports>,
    /// Current physical layer on each OPUS side, 1/3 left and 2/4 right.
    opus_layers: [AtomicU8; 2],
    in_conn: Mutex<Option<midir::MidiInputConnection<()>>>,
    pub received: AtomicU64,
    input_check: input_check::InputCheck,
    panic_log_after_ms: AtomicU64,
    /// Suppress this controller's lamp calculation briefly after a panic (#128).
    feedback_retry_ms: AtomicU64,
    pub sent: AtomicU64,
}

impl Device {
    pub(crate) fn start_input_check(&self) {
        self.input_check.start(&self.map.lock());
    }

    pub(crate) fn stop_input_check(&self) {
        self.input_check.stop();
    }

    pub(crate) fn input_check_report(&self) -> input_check::Report {
        self.input_check.report()
    }

    /// The direct USB reader behind this device, if any. Its fixed map cannot be edited.
    pub(crate) fn direct_transport(&self) -> Option<&'static str> {
        #[cfg(feature = "rmx-hid")]
        if rmx_hid::is_device(self) {
            return Some("direct HID input");
        }
        #[cfg(feature = "x1-usb")]
        if x1_usb::is_device(self) {
            return Some("direct USB input (built-in Traktor Kontrol X1 map)");
        }
        None
    }

    pub(crate) fn uses_direct_hid(&self) -> bool {
        self.direct_transport().is_some()
    }

    /// Queued packets captured before selecting a different Learn row or typing a cell
    /// must not become assignments for the new target.
    pub(crate) fn change_learn_target(&self) {
        self.input_epoch.fetch_add(1, Relaxed);
    }

    fn learning_at(&self, epoch: u64) -> bool {
        self.alive.load(Relaxed)
            && self.learning.load(Relaxed)
            && self.input_epoch.load(Relaxed) == epoch
    }

    fn mapped(
        name: &str,
        input_id: String,
        map: MidiMap,
        factory: bool,
        source: Option<MappingSource>,
    ) -> Arc<Self> {
        let cpr = jog_counts(name);
        let dev = Arc::new(Self {
            name: name.to_string(),
            ui_name: Arc::from(name),
            input_id,
            feedback: feedback::Codec::for_port(name),
            flx_layout: flx_controls::layout_for(name).map(Mutex::new),
            pitch_straight: keyboard::port_scale(name),
            flx_selecting: Default::default(),
            map: Mutex::new(map),
            profile_original: Mutex::new(None),
            factory,
            source: Mutex::new(source.unwrap_or_default()),
            needs_auth: needs_auth(name),
            output_ready: AtomicBool::new(false),
            learning: AtomicBool::new(false),
            input_epoch: Arc::default(),
            alive: AtomicBool::new(true),
            out_index: Mutex::new(HashMap::new()),
            leds: Mutex::new(HashMap::new()),
            named: Mutex::new(NamedRows::default()),
            out: Mutex::new(OutState {
                queue: OutQueue::default(),
                blink: Blinker::default(),
                blinking: HashMap::new(),
                clear_on_close: Default::default(),
                link: ports::FeedbackLink::Idle,
            }),
            out_cv: Condvar::new(),
            interval_ms: AtomicU64::new(1),
            rmx_jog: crate::midi_csv::trial_profile(name)
                == Some(crate::midi_csv::TrialProfile::ConsoleRmx),
            jog: Mutex::new(std::array::from_fn(|_| Platter::new(cpr))),
            scan: Mutex::new(Default::default()),
            load_at: Mutex::new([None; 4]),
            controller_reports: Mutex::new(Default::default()),
            opus_layers: [AtomicU8::new(1), AtomicU8::new(2)],
            in_conn: Mutex::new(None),
            received: AtomicU64::new(0),
            input_check: input_check::InputCheck::default(),
            panic_log_after_ms: AtomicU64::new(0),
            feedback_retry_ms: AtomicU64::new(0),
            sent: AtomicU64::new(0),
        });
        dev.reindex();
        dev
    }

    /// After the map changed: mark the functions recordbox knows, index the outputs and
    /// forget what the LEDs were sent, so that they are all sent again.
    pub fn reindex(&self) {
        self.reindex_map(&mut self.map.lock(), &[]);
    }

    fn reindex_map(&self, m: &mut MidiMap, offs: &[([u8; 3], i32)]) {
        let reg = registry();
        let flx = self.flx_layout.as_ref().map(|l| *l.lock());
        m.tag_inputs(|name| {
            flx.and_then(|l| l.tag(reg, name))
                .unwrap_or_else(|| reg.tag(name))
        });
        for input in m.inputs.iter_mut().flatten().filter(|input| input.tag == 0) {
            if let Some(alias) = imported_action(&self.name, &input.e) {
                input.tag = reg.tag(alias);
            }
        }
        let opus = crate::midi_csv::trial_profile(&self.name)
            == Some(crate::midi_csv::TrialProfile::OpusQuad);
        if opus {
            for input in m.inputs.iter_mut().flatten() {
                if let Some(name) = opus_controls::native_alias(&input.e) {
                    input.tag = reg.tag(name);
                }
            }
        }
        if matches!(self.feedback, feedback::Codec::Flx4 | feedback::Codec::Flx6) {
            // FLX4 FX CH SELECT and FLX6 BFX CH SELECT report absolute 00/7F states.
            // Keep Learn and other assignment buttons on the usual press/release path.
            for input in m
                .inputs
                .iter_mut()
                .flatten()
                .filter(|i| !i.e.user && i.e.kind == Kind::Button && i.e.deck == 0)
            {
                let Some(Act::FxAssignHold(u, ch)) = reg.get(input.tag).map(|f| f.act) else {
                    continue;
                };
                let code = match (self.feedback, u, ch) {
                    (feedback::Codec::Flx4, 0, 0) => 0x9410,
                    (feedback::Codec::Flx4, 0, 1) => 0x9511,
                    (feedback::Codec::Flx6, 0..=1, 0..=3) => {
                        0x941c + (u16::from(u) << 8) + u16::from(ch)
                    }
                    (feedback::Codec::Flx6, 0..=1, _) if ch == crate::fx::MASTER as u8 => {
                        0x9414 + (u16::from(u) << 8)
                    }
                    _ => continue,
                };
                if input.e.code == code {
                    input.tag = reg.tag(&format!("FlxAssignState{u}_{ch}"));
                }
            }
        }
        if matches!(
            self.feedback,
            feedback::Codec::Grv6 | feedback::Codec::Ddj800 | feedback::Codec::Ddj1000
        ) {
            // These native files name their rotary selector positions like momentary buttons.
            // A learned button on a different wire keeps its original action.
            for input in m
                .inputs
                .iter_mut()
                .flatten()
                .filter(|i| i.e.kind == Kind::Button && i.e.deck == 0)
            {
                if let Some(&(_, name, _)) = GRV6_FX_SELECTOR.iter().find(|&&(code, _, target)| {
                    code == input.e.code
                        && reg
                            .get(input.tag)
                            .is_some_and(|f| f.act == Act::FxAssignHold(0, target))
                }) {
                    input.tag = reg.tag(name);
                }
            }
        }
        let mut idx: HashMap<(u32, u8), Vec<Entry>> = HashMap::new();
        let mut named = NamedRows::default();
        if let Some(ms) = m
            .params
            .get("JogIndicatorInterval")
            .copied()
            .filter(|ms| (1..=1000).contains(ms))
            .or_else(|| self.feedback.native().then_some(16))
        {
            named.jog_interval = Duration::from_millis(ms as u64);
        }
        for o in &m.outputs {
            let alias = output_alias(&self.name, self.feedback, o);
            let flx_tag = flx.and_then(|l| l.tag(reg, &o.name));
            let tag = flx_tag.unwrap_or_else(|| reg.tag(alias.unwrap_or(&o.name)));
            if flx_tag.is_some() {
                if !reg.get(tag).is_some_and(|f| output_acts(&f.name, o.kind)) {
                    continue;
                }
            } else if !alias.map_or_else(
                || self.feedback.supports(o),
                |name| output_acts(name, o.kind),
            ) {
                continue;
            }
            // A deck's segmented and continuous meters share one update and queue lock.
            let group = if channel_segment_threshold(&o.name).is_some() {
                Some("ChannelLevel")
            } else {
                self.feedback
                    .named_alias(o)
                    .or_else(|| NAMED_OUTPUTS.iter().copied().find(|&name| o.name == name))
            };
            if let Some(name) = group {
                named
                    .entries
                    .entry((name, o.deck))
                    .or_default()
                    .push(o.clone());
            } else if tag != 0 {
                idx.entry((tag, o.deck)).or_default().push(o.clone());
            }
        }
        self.interval_ms.store(m.out_interval_ms(), Relaxed);
        *self.out_index.lock() = idx;
        *self.named.lock() = named;
        self.leds.lock().clear();
        let mut out = self.out.lock();
        out.blink = Blinker::default();
        out.blinking.clear();
        out.queue = OutQueue::default();
        for &(packet, priority) in offs {
            out.queue.push(packet, priority);
        }
        if !offs.is_empty() {
            self.out_cv.notify_one();
        }
    }

    pub(crate) fn automatic_profile(&self) -> Option<crate::midi_csv::TrialProfile> {
        self.source.lock().builtin
    }

    pub fn profile_trial_active(&self) -> bool {
        self.profile_original.lock().is_some()
    }

    /// Whether the selected user delta came from the installed AlphaTheta application.
    pub fn from_rekordbox(&self) -> bool {
        self.source
            .lock()
            .user
            .as_ref()
            .is_some_and(|(_, native)| *native)
    }

    pub fn has_output(&self) -> bool {
        self.output_ready.load(Relaxed)
    }

    /// Describes the files accepted by the loader and the current effective mapping.
    pub fn mapping_summary(&self) -> String {
        let source = self.source.lock();
        let mut origins = Vec::new();
        if let Some(transport) = self.direct_transport() {
            origins.push(transport.into());
        }
        if let Some(profile) = source.builtin {
            origins.push(format!("built-in {}", profile.model()));
        }
        if let Some(path) = &source.factory {
            origins.push(format!("factory {}", path.display()));
        }
        if let Some((path, native)) = &source.user {
            origins.push(format!(
                "{} {}",
                if *native {
                    "AlphaTheta rekordbox"
                } else {
                    "recordbox override"
                },
                path.display()
            ));
        }
        drop(source);
        if self.profile_trial_active() {
            origins.push("temporary controller profile".into());
        }
        if origins.is_empty() {
            origins.push("MIDI Learn only".into());
        }
        let reports = self.controller_reports.lock().summary();
        if !reports.is_empty() {
            origins.push(reports);
        }
        let map = self.map.lock();
        format!(
            "{}; {} input codes, {} output rows, {} rejected",
            origins.join(" + "),
            map.live_inputs().count(),
            map.outputs.len(),
            map.rejected
        )
    }

    pub fn out_keys(&self) -> Vec<(u32, u8)> {
        self.out_index.lock().keys().copied().collect()
    }

    fn clear_button_feedback(&self) {
        let held: Vec<_> = self
            .leds
            .lock()
            .iter()
            .filter(|((tag, _), value)| {
                **value == Led::On && registry().get(*tag).is_some_and(|f| echo_led(f.act))
            })
            .map(|(key, _)| *key)
            .collect();
        for (tag, deck) in held {
            self.set_led(tag, deck, Led::Off);
        }
    }

    /// Set the light of a function (for a deck). Sends only when it changed.
    pub fn set_led(&self, tag: u32, deck: u8, led: Led) {
        if self.leds.lock().get(&(tag, deck)) == Some(&led) {
            return;
        }
        // The meter worker can publish transport feedback while the UI
        // switches profiles. Resolve the output and queue it under one map.
        let map = self.map.lock();
        if self.leds.lock().insert((tag, deck), led) == Some(led) {
            return;
        }
        let entries = self
            .out_index
            .lock()
            .get(&(tag, deck))
            .cloned()
            .unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let mut out = self.out.lock();
        for e in entries {
            out.blink.stop(e.code);
            out.blinking.remove(&e.code);
            match led {
                Led::Blink | Led::BlinkMs(_) => {
                    let interval = if let Led::BlinkMs(ms) = led {
                        i32::from(ms)
                    } else {
                        0
                    };
                    out.blink.start(e.code, e.opts.blink, interval);
                    out.blinking.insert(e.code, (e.clone(), e.opts.priority));
                }
                Led::On => out.led(self.feedback, &map, &e, 127),
                Led::Off => out.led(self.feedback, &map, &e, 0),
                Led::Value(v) => out.led(self.feedback, &map, &e, v),
            }
        }
        drop(out);
        self.out_cv.notify_one();
    }

    /// Send a value to the outputs of a row by its name (rows the function registry does
    /// not have: the jog ring, the channel level meters, the loaded indicator). `value` gets
    /// the row and returns the value to send; a value equal to the last one sent is not sent.
    /// 14-bit rows queue both CCs using the destination device's protocol.
    fn set_named(&self, name: &'static str, deck: u8, value: impl Fn(&Entry) -> u16) {
        self.send_named(&mut self.named.lock(), name, deck, value);
    }

    fn send_named(
        &self,
        named: &mut NamedRows,
        name: &'static str,
        deck: u8,
        value: impl Fn(&Entry) -> u16,
    ) {
        let NamedRows { entries, last, .. } = named;
        let Some(rows) = entries.get(&(name, deck)) else {
            return;
        };
        let mut out = self.out.lock();
        let mut sent = false;
        for entry in rows {
            let value = value(entry);
            if last.get(&entry.code) != Some(&value) {
                out.feedback(self.feedback, entry, value, self.feedback.idle_value(entry));
                last.insert(entry.code, value);
                sent = true;
            }
        }
        if sent {
            self.out_cv.notify_one();
        }
    }

    fn load_illumination(&self, deck: u8, visible: bool, state: &feedback::Deck, now: Instant) {
        let mut named = self.named.lock();
        if !named.entries.contains_key(&("LoadIllumination", deck)) {
            return;
        }
        if let Some(value) =
            named.loads[usize::from(deck)].update(visible, state.audio.as_ref(), now)
        {
            self.send_named(&mut named, "LoadIllumination", deck, |_| value);
        }
    }

    /// Forget destination-specific output state while preserving current input holds and
    /// MIDI Learn. Start each echo-only lamp from this controller's last physical state.
    fn seed_output(&self, endpoint: ports::Endpoint) {
        let map = self.map.lock();
        let index = self.out_index.lock();
        let mut leds = self.leds.lock();
        let mut named = self.named.lock();
        let mut out = self.out.lock();
        named.last.clear();
        named.last_ring = [None; 5];
        named.loads = Default::default();
        out.blink = Blinker::default();
        out.blinking.clear();
        out.queue = OutQueue::default();
        out.clear_on_close.clear();
        let echoes = |tag| registry().get(tag).is_some_and(|f| echo_led(f.act));
        leds.retain(|(tag, _), _| echoes(*tag));
        for (key, rows) in index.iter().filter(|((tag, _), _)| echoes(*tag)) {
            let state = *leds.entry(*key).or_insert(Led::Off);
            for row in rows {
                out.led(
                    self.feedback,
                    &map,
                    row,
                    if state == Led::On { 127 } else { 0 },
                );
            }
        }
        out.link = ports::FeedbackLink::Open(endpoint);
        self.output_ready.store(true, Relaxed);
    }

    fn output_closed(&self) {
        let mut out = self.out.lock();
        self.output_ready.store(false, Relaxed);
        out.link = ports::FeedbackLink::Idle;
    }

    fn follow_output(
        self: &Arc<Self>,
        desired: Option<(&ports::Endpoint, &midir::MidiOutputPort)>,
        scan: &mut ports::ScanState,
    ) {
        {
            let mut out = self.out.lock();
            if out.link.retire_if_changed(desired.map(|(key, _)| key)) {
                self.output_ready.store(false, Relaxed);
                self.out_cv.notify_all();
                trace::record(|| {
                    format!(
                        "PORT [{}] feedback destination disconnected or changed",
                        self.name
                    )
                });
            }
            if !matches!(out.link, ports::FeedbackLink::Idle) {
                return;
            }
        }
        let Some((key, port)) = desired else { return };
        if !scan.output_retries.ready(key, Instant::now()) {
            return;
        }
        let Some(lease) = scan.outputs.acquire(key) else {
            return;
        };
        let connection = midir::MidiOutput::new("recordbox")
            .map_err(|error| error.to_string())
            .and_then(|output| {
                output
                    .connect(port, "recordbox-out")
                    .map_err(|error| error.to_string())
            });
        let mut conn = match connection {
            Ok(conn) => conn,
            Err(error) => {
                if scan.output_retries.failed(key.clone(), Instant::now()) {
                    trace::record(|| {
                        format!(
                            "PORT [{}] feedback destination [{}] could not open: {error}; retrying",
                            self.name, key.name
                        )
                    });
                }
                return;
            }
        };
        self.seed_output(key.clone());
        let device = self.clone();
        let thread = std::thread::Builder::new()
            .name(format!("midi-out {}", self.name))
            .spawn(move || {
                crate::live_env::raise_control_priority();
                let mut send = move |packet: &[u8; 3]| conn.send(packet);
                device.guard_feedback(|| device.run_output(&mut send), std::thread::sleep);
                drop(send); // Drops the old handle before releasing the lease.
                drop(lease);
                device.output_closed();
            });
        if let Err(error) = thread {
            self.output_closed();
            if scan.output_retries.failed(key.clone(), Instant::now()) {
                trace::record(|| {
                    format!(
                        "PORT [{}] feedback worker unavailable: {error}; retrying",
                        self.name
                    )
                });
            }
        } else {
            scan.output_retries.clear(key);
            trace::record(|| {
                format!(
                    "PORT [{}] feedback destination [{}] id {}",
                    self.name, key.name, key.id
                )
            });
        }
    }

    // Keep both the MIDI wire and direct USB lamp workers alive after a bad
    // packet. A send may already have reached the device. Never replay it.
    fn guard_feedback(&self, mut run: impl FnMut(), mut wait: impl FnMut(Duration)) {
        for attempt in 1..=8 {
            if !crate::applog::catch_controller_panic(&mut run) {
                return;
            }
            CONTROLLER_PANICS.fetch_add(1, Relaxed);
            if !self.alive.load(Relaxed) {
                return;
            }
            if attempt == 8 {
                FEEDBACK_STOPPED.store(true, Relaxed);
                return;
            }
            wait(Duration::from_millis(50));
        }
    }

    /// Wire MIDI output: one message per `MidiOutInterval`, and the 50 ms blink tick.
    fn run_output(&self, send: impl FnMut(&[u8; 3]) -> Result<(), midir::SendError>) {
        self.run_output_with_pacing(send, std::thread::sleep);
    }

    fn run_output_with_pacing(
        &self,
        mut send: impl FnMut(&[u8; 3]) -> Result<(), midir::SendError>,
        mut pace: impl FnMut(Duration),
    ) {
        let tick = Duration::from_millis(50);
        let mut next_tick = Instant::now() + tick;
        loop {
            let mut out = self.out.lock();
            if !self.alive.load(Relaxed) || !matches!(out.link, ports::FeedbackLink::Open(_)) {
                let clear = std::mem::take(&mut out.clear_on_close);
                drop(out);
                // Only this retiring output owns this handle and its lease. A physical
                // unplug can already have invalidated it; never retry on a replacement.
                for (first, second) in clear.into_values() {
                    for packet in std::iter::once(first).chain(second) {
                        if send(&packet).is_err() {
                            return;
                        }
                        self.sent.fetch_add(1, Relaxed);
                        pace(Duration::from_millis(
                            self.interval_ms.load(Relaxed).clamp(1, 16),
                        ));
                    }
                }
                return;
            }
            if Instant::now() >= next_tick {
                next_tick = Instant::now() + tick;
                let changes = out.blink.tick();
                if !changes.is_empty() {
                    if let Some(map) = self.map.try_lock() {
                        for (code, on) in changes {
                            if let Some((e, _)) = out.blinking.get(&code).cloned() {
                                out.led(self.feedback, &map, &e, if on { 127 } else { 0 });
                            }
                        }
                    }
                }
            }
            match out.queue.pop() {
                Some(msg) => {
                    // Reserve both halves before unlocking. A newer jog position can
                    // replace the next pair while the output worker is pacing this one.
                    let low = self
                        .feedback
                        .paired_lsb(msg)
                        .and_then(|cc| out.queue.pop_if_address(msg[0], cc));
                    drop(out);
                    for msg in std::iter::once(msg).chain(low) {
                        if let Err(error) = send(&msg) {
                            trace::record(|| {
                                format!("PORT [{}] feedback send failed: {error}", self.name)
                            });
                            return;
                        }
                        self.sent.fetch_add(1, Relaxed);
                        trace::record(|| {
                            format!(
                                "OUT [{}] {:02X} {:02X} {:02X}",
                                self.name, msg[0], msg[1], msg[2]
                            )
                        });
                        pace(Duration::from_millis(
                            self.interval_ms.load(Relaxed).clamp(1, 16),
                        ));
                    }
                }
                None if out.blinking.is_empty() => {
                    self.out_cv.wait(&mut out);
                }
                None => {
                    self.out_cv.wait_for(
                        &mut out,
                        next_tick.saturating_duration_since(Instant::now()),
                    );
                }
            }
        }
    }
}

/// The value a hot cue pad's light gets (`UiPlayer::deviceUpdateHotCueLed` 0x10202af74): the
/// cue's colour code when it has one, else the colour of its slot in the HOT CUE colour set
/// (`rekordbox::hotCueColorIndex*`; 36 for a loop). Pad rows then map it for their family
/// (`midi_map::pad_led`), button rows light for it. Codes above 64 are not sent (0).
pub fn hot_cue_led(color: u8, slot: i32, is_loop: bool, set: u8) -> u8 {
    let v = if color != 0 {
        color
    } else {
        crate::pads::hot_cue_set_color(set, slot, is_loop)
    };
    if v <= 64 {
        v
    } else {
        0
    }
}

/// `PREPDECK_MIDI_PROBE=<port name>` (with `PREPDECK_SHOT_PLAYER=midiprobe`): a real
/// controller's input port is opened for `secs` seconds and every message is logged
/// ("midiprobe:" lines on stderr). Its output port is never opened, so nothing at all is sent
/// to the device. Afterwards each message goes through MIDI Learn's filter
/// (`LearnFilter`): the code Learn would write is checked against an empty mapping (it binds
/// to a learnable command) and looked up, read-only, in the user mapping rekordbox keeps for
/// the port (`~/Library/Application Support/Pioneer/rekordbox6/MidiMappings/<port>.midi.csv`),
/// to name the function rekordbox would run.
pub fn probe(port: &str, secs: f64) {
    if let Err(error) = diagnostics::duration(secs).and_then(|duration| read_input(port, duration))
    {
        eprintln!("midiprobe: {error}");
    }
}

fn read_input(port: &str, duration: Duration) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    let say = |s: String| eprintln!("midiprobe: {s}");
    let mut input = midir::MidiInput::new("recordbox-probe")?;
    input.ignore(midir::Ignore::None);
    let matches: Vec<_> = input
        .ports()
        .into_iter()
        .filter(|p| input.port_name(p).is_ok_and(|name| name == port))
        .collect();
    ensure!(
        matches.len() == 1,
        "{port}: found {} matching inputs. Run --midi-ports to see available names.",
        matches.len()
    );
    // Only three-byte channel messages can reach a recordbox mapping. Cap the capture so a
    // busy controller cannot grow the buffer indefinitely while the listener is asleep.
    let (tx, rx) = crossbeam_channel::bounded(8192);
    let dropped = Arc::new(AtomicU64::new(0));
    let overflow = dropped.clone();
    let conn = input
        .connect(
            &matches[0],
            "recordbox-probe-in",
            move |us, msg, _| {
                // Time the probe on the same thread priority as a connected controller.
                #[cfg(target_os = "linux")]
                crate::live_env::raise_control_priority_once();
                if let &[status @ 0x80..=0xef, key, value] = msg {
                    if tx.try_send((us, [status, key, value])).is_err() {
                        overflow.fetch_add(1, Relaxed);
                    }
                }
            },
            (),
        )
        .map_err(|e| anyhow!("{port}: {e}"))?;
    say(format!(
        "{port}: listening for {:.2} s (input only)",
        duration.as_secs_f64()
    ));
    std::thread::sleep(duration);
    drop(conn);
    let mut raw = Vec::<Vec<u8>>::new();
    let mut first = None;
    for (us, bytes) in rx.try_iter() {
        let elapsed = us.saturating_sub(*first.get_or_insert(us));
        say(format!(
            "{:>8.1} ms  {:02X} {:02X} {:02X}",
            elapsed as f64 / 1000.0,
            bytes[0],
            bytes[1],
            bytes[2]
        ));
        raw.push(bytes.to_vec());
    }
    say(format!(
        "{} channel messages captured, {} dropped",
        raw.len(),
        dropped.load(Relaxed)
    ));
    // rekordbox's own mapping for the port (read only).
    let rb_user = crate::midi_csv::native_user_files(&crate::midi_csv::native_user_dirs(), port)
        .into_iter()
        .find(|p| p.is_file());
    let rb_map = rb_user
        .as_ref()
        .and_then(|f| crate::midi_csv::read_file(f).ok())
        .and_then(|b| MidiMap::load(port, None, Some(&b)).ok());
    say(format!(
        "rekordbox's user mapping for the port: {}",
        match (&rb_user, &rb_map) {
            (Some(f), Some(m)) => format!("{} ({} output rows)", f.display(), m.outputs.len()),
            _ => "none".into(),
        }
    ));
    let factory = crate::midi_csv::factory_dirs()
        .iter()
        .find_map(|dir| crate::midi_csv::factory_file(dir, port));
    say(format!(
        "factory mapping in the installed rekordbox: {}",
        factory
            .map(|f| f.display().to_string())
            .unwrap_or_else(|| "none".into())
    ));
    let learned = probe_learn(port, &raw, rb_map.as_ref());
    for (c, ok, in_rb) in &learned {
        say(format!(
            "Learn code {c:04X}: binds {ok} | rekordbox's mapping: {in_rb}"
        ));
    }
    say(format!(
        "{} distinct controls accepted by the Learn filter; {} mapped in this probe",
        learned.len(),
        learned.iter().filter(|(_, bound, _)| *bound).count()
    ));
    Ok(())
}

/// MIDI Learn on received messages: the codes its filter passes, whether each binds to a
/// learnable command (PlayPause, deck 1) of an empty mapping, and what `rb` (rekordbox's
/// mapping for the port, when there is one) runs for it.
pub fn probe_learn(port: &str, msgs: &[Vec<u8>], rb: Option<&MidiMap>) -> Vec<(u16, bool, String)> {
    let mut filter = LearnFilter::default();
    let mut seen = std::collections::HashSet::new();
    let reg = registry();
    let mut map = MidiMap::new(port);
    let row = LearnEntry {
        name: "PlayPause".into(),
        deck: 1,
        kind: Kind::Button,
        min: -1,
        max: -1,
        comment: String::new(),
    };
    msgs.iter()
        .filter_map(|m| filter.feed(m))
        .filter(|c| seen.insert(*c))
        .map(|c| {
            let ok = map
                .change_input(&row, None, Some(c), &|n: &str| reg.learnable(n))
                .is_ok()
                && map.input_at(c).is_some();
            let in_rb = rb
                .and_then(|m| m.input_at(c))
                .map(|e| format!("{} (deck {})", e.name, e.deck))
                .unwrap_or_else(|| "-".into());
            (c, ok, in_rb)
        })
        .collect()
}

/// The models whose MIDI side rekordbox authenticates (`getDeviceAuth` overrides).
pub fn needs_auth(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    [
        "DDJ-1000",
        "DDJ-800",
        "DDJ-400",
        "DDJ-200",
        "DDJ-RB",
        "DDJ-RR",
        "DDJ-RZ",
        "DDJ-WEGO4",
        "DDJ-FLX6",
        "DDJ-XP1",
        "DDJ-XP2",
        "DJM-250MK2",
        "DJM-450",
        "DJM-900NXS2",
        "DJM-TOUR1",
        "DJM-A9",
        "DJM-V10",
        "DJM-V5",
        "XDJ-RX",
        "XDJ-RR",
        "XDJ-XZ",
    ]
    .iter()
    .any(|d| n.contains(d))
        && !n.contains("XDJ-RX3")
}

/// Everything the port threads and the interface share.
pub struct Hub {
    #[cfg(feature = "rmx-hid")]
    pub(crate) rmx: Arc<direct_reader::Control>,
    #[cfg(feature = "x1-usb")]
    pub(crate) x1: Arc<direct_reader::Control>,
    #[cfg(feature = "x1-usb")]
    x1_shift: AtomicU64,
    #[cfg(feature = "x1-usb")]
    x1_browse: AtomicU8,
    playback_enabled: bool,
    routing: Mutex<Routing>,
    paused_input_names: Mutex<Vec<String>>,
    scan_ports: Mutex<ports::ScanState>,
    port_scan_requests: OnceLock<crossbeam_channel::Sender<()>>,
    mode_epoch: Arc<AtomicU64>,
    pub devices: Mutex<Vec<Arc<Device>>>,
    pub decks: [Arc<Mutex<PlayState>>; 4],
    pub snap: Mutex<Snapshot>,
    // One latest update per physical UI parameter; chronological by sequence.
    // A worker holds this from its engine write through recording the pending value.
    // The UI holds it through publishing one deck. Both take the deck lock second.
    overlay: Mutex<VecDeque<PendingParam>>,
    mixer_mirror: Mutex<mixer_mirror::Queue>,
    headphones: Mutex<headphones::Monitor>,
    /// GRID ADJUST and GRID SLIDE: the held mode and the jog's turn per deck (#321).
    grid_jogs: Mutex<grid_jog::GridJogs>,
    seq: AtomicU64,
    ui_transport_ack: AtomicU64,
    /// The newest handled message whose Beat FX switch edits the interface has sent to their
    /// owner: a worker FX press waits behind a queued FX unit press until then (#324).
    fx_ack: AtomicU64,
    /// This hub among the session's hubs, for the Beat FX LEVEL rides (#117).
    id: u16,
    tx: crossbeam_channel::Sender<UiEvent>,
    ui_wake: wake::UiWake,
    /// Where the user's mappings are kept: `<data folder>/MidiMappings`.
    pub user_dir: PathBuf,
    factory_dirs: Vec<PathBuf>,
    setup: Mutex<setup::AutoSetup>,
    native_user_dirs: Vec<PathBuf>,
    /// A physical release belongs to the audio loaded at the time of the press.
    cue_preview: [Mutex<Option<Preview>>; 4],
    hot_preview: [Mutex<Option<Preview>>; 4],
    /// Each deck's audio as last read under its lock, to name the callback's published sample.
    feedback_audio: [Mutex<Option<std::sync::Weak<crate::audio::Decoded>>>; 4],
    /// Pads held, per deck (for the on-screen pads, which end a hold when no pointer is down).
    pub pads_down: [AtomicU8; 4],
    takeover: Mutex<[TempoTakeover; 4]>,
    pickup: Mutex<[[Pickup; 3]; 4]>,
    /// Jog vinyl mode per deck (on by default, as in rekordbox).
    pub vinyl: [AtomicBool; 4],
    pub shift: [AtomicBool; 4],
    /// Ports recordbox opened itself, by name: never taken as controllers.
    pub ignore: Mutex<Vec<String>>,
    /// When set, only these ports are opened (tests and the hardware scripted run: a real
    /// controller on the machine is then neither opened nor sent anything).
    pub only: Mutex<Option<Vec<String>>>,
    /// Last interface MIDI poll in milliseconds since the hub was made. While a poll is
    /// running its timestamp keeps the hidden drain away. A failed poll restores the last
    /// successful timestamp so the hub can resume hidden work during recovery.
    pub ui_seen_ms: AtomicU64,
    pub born: Instant,
    /// Interface state that loop, jump and sync presses changed on the worker (#117).
    worker: Mutex<WorkerState>,
    /// Held by whoever drains the interface queue: the interface, or the hidden-window drain.
    ui_queue: Mutex<()>,
}

/// One value a worker action set for the interface, with the press's sequence number.
type Changed<T> = Option<(T, u64)>;

/// Interface-owned values that loop, Beat Jump and sync presses changed on the controller
/// worker, until the interface takes them over (`absorb_worker_state`). Until then the
/// worker reads its own newer values instead of the snapshot's (#117).
#[derive(Clone, Default)]
struct WorkerState {
    decks: [WorkerDeck; 4],
    /// The loop size and whether the interface saves it (as `select_loop_steps` does).
    loop_beats: Changed<(f64, bool)>,
    master: Changed<u8>,
    /// Beat Jump pages (a preference per deck, not per track).
    pages: [Changed<u8>; 4],
}

#[derive(Clone, Default)]
struct WorkerDeck {
    /// The audio these changes belong to: none of them crosses a track load.
    audio: std::sync::Weak<crate::audio::Decoded>,
    loops: Changed<crate::deck_actions::LoopMemory>,
    cue_point: Changed<f64>,
    /// BEAT SYNC on, and the tempo the deck keeps.
    sync: Changed<(bool, f64)>,
}

impl WorkerDeck {
    /// The changes for `audio`, forgetting any made for an earlier track.
    fn of(&mut self, audio: &Arc<crate::audio::Decoded>) -> &mut Self {
        if !self.belongs_to(Some(audio)) {
            *self = WorkerDeck {
                audio: Arc::downgrade(audio),
                ..Default::default()
            };
        }
        self
    }

    // The live Weak keeps its allocation, so a match is never a reused address.
    fn belongs_to(&self, audio: Option<&Arc<crate::audio::Decoded>>) -> bool {
        audio.is_some_and(|audio| std::ptr::eq(self.audio.as_ptr(), Arc::as_ptr(audio)))
    }
}

impl WorkerState {
    fn newest(&self) -> u64 {
        let deck = |d: &WorkerDeck| {
            [
                d.loops.map(|v| v.1),
                d.cue_point.map(|v| v.1),
                d.sync.map(|v| v.1),
            ]
        };
        self.decks
            .iter()
            .flat_map(deck)
            .chain([self.loop_beats.map(|v| v.1), self.master.map(|v| v.1)])
            .chain(self.pages.map(|page| page.map(|v| v.1)))
            .flatten()
            .max()
            .unwrap_or(0)
    }
}

/// A worker value newer than the snapshot, else the snapshot's.
fn newer<T: Copy>(changed: Changed<T>, snapshot: T, worker_seq: u64) -> T {
    match changed {
        Some((value, seq)) if seq > worker_seq => value,
        _ => snapshot,
    }
}

struct Preview {
    gate_latch: bool,
    audio: std::sync::Weak<crate::audio::Decoded>,
    return_frame: Option<f64>,
    /// A short SLIP press released before this pad's scheduled jump should not jump later.
    slip_warp: Option<(f64, f64)>,
}

struct EngineFeedback {
    deck: feedback::Deck,
    transport: (Led, Led),
}

/// What PLAY and CUE feedback needs of a deck, copied under its lock so the preview locks are
/// taken after the deck lock is released (#60).
struct TransportView {
    audio: Option<std::sync::Weak<crate::audio::Decoded>>,
    seconds: f64,
    at_end: bool,
    playing: bool,
}

impl TransportView {
    fn of(state: &PlayState) -> Self {
        let audio = state.audio.as_ref();
        TransportView {
            audio: audio.map(Arc::downgrade),
            seconds: audio.map_or(0.0, |a| state.pos / a.sr.max(1) as f64),
            at_end: audio.is_some_and(|a| state.pos >= a.frames().saturating_sub(1) as f64),
            playing: state.playing,
        }
    }
}

impl Preview {
    fn belongs_to(&self, state: &PlayState) -> bool {
        state
            .audio
            .as_ref()
            .is_some_and(|a| self.audio.ptr_eq(&Arc::downgrade(a)))
    }
}

impl Hub {
    pub(crate) fn replace_display(&self, ctx: &eframe::egui::Context) {
        self.ui_wake.replace_display(ctx);
    }

    pub fn new(
        decks: [Arc<Mutex<PlayState>>; 4],
        user_dir: PathBuf,
        playback_enabled: bool,
    ) -> (Arc<Hub>, crossbeam_channel::Receiver<UiEvent>) {
        Self::with_ui_wake(decks, user_dir, playback_enabled, wake::UiWake::default())
    }

    fn with_ui_wake(
        decks: [Arc<Mutex<PlayState>>; 4],
        user_dir: PathBuf,
        playback_enabled: bool,
        ui_wake: wake::UiWake,
    ) -> (Arc<Hub>, crossbeam_channel::Receiver<UiEvent>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let hub = Hub {
            #[cfg(feature = "rmx-hid")]
            rmx: Default::default(),
            #[cfg(feature = "x1-usb")]
            x1: Default::default(),
            #[cfg(feature = "x1-usb")]
            x1_shift: AtomicU64::new(0),
            #[cfg(feature = "x1-usb")]
            x1_browse: AtomicU8::new(X1Browse::default() as u8),
            playback_enabled,
            routing: Mutex::new(Routing::default()),
            paused_input_names: Default::default(),
            scan_ports: Default::default(),
            port_scan_requests: Default::default(),
            mode_epoch: Arc::default(),
            devices: Mutex::new(vec![]),
            decks,
            snap: Mutex::new(Snapshot::default()),
            overlay: Mutex::new(VecDeque::new()),
            mixer_mirror: Default::default(),
            headphones: Default::default(),
            seq: AtomicU64::new(1),
            ui_transport_ack: AtomicU64::new(0),
            fx_ack: AtomicU64::new(0),
            id: {
                static HUBS: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(1);
                HUBS.fetch_add(1, Relaxed).max(1)
            },
            tx,
            ui_wake,
            user_dir,
            factory_dirs: crate::midi_csv::factory_dirs(),
            setup: Default::default(),
            native_user_dirs: crate::midi_csv::native_user_dirs(),
            cue_preview: Default::default(),
            hot_preview: Default::default(),
            feedback_audio: Default::default(),
            pads_down: std::array::from_fn(|_| AtomicU8::new(0)),
            takeover: Mutex::new([TempoTakeover::default(); 4]),
            pickup: Mutex::new([[Pickup::default(); 3]; 4]),
            vinyl: std::array::from_fn(|_| AtomicBool::new(true)),
            shift: std::array::from_fn(|_| AtomicBool::new(false)),
            ignore: Mutex::new(vec![]),
            only: Mutex::new(None),
            ui_seen_ms: AtomicU64::new(0),
            born: Instant::now(),
            worker: Mutex::new(WorkerState::default()),
            ui_queue: Mutex::new(()),
            grid_jogs: Mutex::default(),
        };
        (Arc::new(hub), rx)
    }

    fn deliver_ui(&self, event: UiEvent, priority: wake::Priority) {
        // Seal a sweep before any other event, including hotplug and Learn
        // notifications from outside the routing lock.
        let sent = {
            let mut mirror = self.mixer_mirror.lock();
            mirror.seal();
            self.tx.send(event).is_ok()
        };
        if sent {
            self.ui_wake.request(priority);
        }
    }

    pub(crate) fn set_playback_fps(&self, fps: u8) {
        self.ui_wake.set_playback_fps(fps);
    }

    pub fn device(&self, name: &str) -> Option<Arc<Device>> {
        self.devices.lock().iter().find(|d| d.name == name).cloned()
    }

    pub fn user_file(&self, device: &str) -> PathBuf {
        crate::midi_csv::local_file(&self.user_dir, device)
    }

    fn factory_mapping(&self, device: &str) -> Option<(PathBuf, Vec<u8>)> {
        let folder = self.setup.lock().folder.clone();
        let find = |dir: &PathBuf, selected: bool| {
            let path = crate::midi_csv::factory_file(dir, device)?;
            let bytes = crate::midi_csv::read_file(&path).ok()?;
            let csv = if selected {
                crate::midi_csv::parse_mapping(&bytes).ok()?
            } else {
                // The installed application may have additional row kinds. Keep loading
                // its recognized entries, as we did before the optional folder existed.
                crate::midi_csv::CsvFile::parse(&bytes).ok()?
            };
            crate::midi_csv::factory_matches(device, &csv.device).then_some((path, bytes))
        };
        folder
            .as_ref()
            .and_then(|dir| find(dir, true))
            .or_else(|| self.factory_dirs.iter().find_map(|dir| find(dir, false)))
    }

    /// Factory rows plus one user delta. A first connection never creates a local file.
    /// Earlier versions wrote a header before loading and thereby hid the native delta.
    pub fn load_map(&self, device: &str) -> (MidiMap, bool) {
        let (map, source) = self.load_map_source(device);
        (map, source.factory.is_some())
    }

    fn load_map_source(&self, device: &str) -> (MidiMap, MappingSource) {
        let (factory_path, factory) = self.factory_mapping(device).unzip();
        let builtin = if factory.is_none() && self.setup.lock().use_builtin {
            crate::midi_csv::trial_profile(device).filter(|p| p.has_data())
        } else {
            None
        };
        let base = factory.as_deref().or_else(|| builtin.map(|p| p.csv()));
        let mut source = MappingSource {
            builtin,
            factory: factory_path,
            user: None,
        };
        let local = self.user_file(device);
        let legacy =
            || crate::midi_csv::legacy_file(&self.user_dir, device).filter(|path| *path != local);
        let native = || crate::midi_csv::native_user_files(&self.native_user_dirs, device);
        let inputs = std::iter::once((local.clone(), true))
            .chain(std::iter::once_with(legacy).flatten().map(|p| (p, true)))
            .chain(std::iter::once_with(native).flatten().map(|p| (p, false)));
        for (path, own) in inputs {
            if let Ok(data) = crate::midi_csv::read_file(&path) {
                let Ok(csv) = crate::midi_csv::validate_import(device, &data) else {
                    continue;
                };
                if own && crate::midi_csv::bare_header(&csv) {
                    continue;
                }
                if let Ok(map) = MidiMap::load(device, base, Some(&data)) {
                    source.user = Some((path, !own));
                    return (map, source);
                }
            }
        }
        (
            MidiMap::load(device, base, None).unwrap_or_else(|_| MidiMap::new(device)),
            source,
        )
    }

    pub fn export_file(&self, device: &str, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        crate::midi_csv::validate_export(device, bytes)?;
        let folder = self.setup.lock().folder.clone();
        crate::midi_csv::atomic_write(
            path,
            bytes,
            false,
            folder
                .iter()
                .chain(&self.factory_dirs)
                .chain(&self.native_user_dirs),
        )
    }

    pub fn write_override(&self, device: &str, bytes: &[u8]) -> std::io::Result<()> {
        let controller = self.device(device);
        if controller.as_ref().is_some_and(|d| d.uses_direct_hid()) {
            return Err(std::io::Error::other(
                "Direct USB input uses a fixed mapping.",
            ));
        }
        let original = controller.as_ref().map(|d| d.profile_original.lock());
        if original.as_ref().is_some_and(|saved| saved.is_some()) {
            return Err(std::io::Error::other(
                "Stop the controller profile trial before changing a mapping.",
            ));
        }
        let csv = crate::midi_csv::validate_import(device, bytes)?;
        let path = self.user_file(device);
        // Distinguish an explicit empty reset/import from an old automatic placeholder.
        let mut saved = bytes.to_vec();
        if crate::midi_csv::bare_header(&csv) {
            if !saved.ends_with(b"\n") {
                saved.extend_from_slice(b"\r\n");
            }
            saved.extend_from_slice(b"# recordbox local override\r\n");
        }
        let folder = self.setup.lock().folder.clone();
        crate::midi_csv::atomic_write(
            &path,
            &saved,
            true,
            folder
                .iter()
                .chain(&self.factory_dirs)
                .chain(&self.native_user_dirs),
        )?;
        if let Some(controller) = controller.as_ref() {
            controller.source.lock().user = Some((path, false));
        }
        Ok(())
    }

    pub fn save_map(&self, dev: &Device) -> std::io::Result<()> {
        if dev.uses_direct_hid() {
            return Err(std::io::Error::other(
                "Direct USB input uses a fixed mapping.",
            ));
        }
        let text = {
            let original = dev.profile_original.lock();
            if original.is_some() {
                return Err(std::io::Error::other(
                    "Stop the controller profile trial before saving a mapping.",
                ));
            }
            dev.map.lock().save_text()
        };
        self.write_override(&dev.name, text.as_bytes())
    }

    /// Ask the scanner to try unavailable endpoints immediately without waiting for the driver.
    pub(crate) fn retry_midi_ports(&self) {
        if let Some(requests) = self.port_scan_requests.get() {
            let _ = requests.try_send(());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn link_output_enabled(&self) -> bool {
        self.only.lock().is_none() && std::env::var("PREPDECK_MIDI_NO_OUT").as_deref() != Ok("1")
    }

    /// USB Link Export needs the RX3's output exclusively on WinMM. Retire just
    /// that lamp worker and claim its endpoint using the scanner's normal rules.
    /// The next scan resumes feedback once the caller drops the claim.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    pub(crate) fn claim_link_output(&self, name: String, id: String) -> std::io::Result<Arc<()>> {
        let key = ports::Endpoint { name, id };
        let mut scan = self
            .scan_ports
            .try_lock_for(Duration::from_secs(1))
            .ok_or_else(|| std::io::Error::other("MIDI discovery is busy. Try again."))?;
        let devices = self.devices.lock().clone();
        for device in devices {
            let mut out = device.out.lock();
            if matches!(&out.link, ports::FeedbackLink::Open(current) if current == &key) {
                out.link.retire_if_changed(None);
                device.output_ready.store(false, Relaxed);
                device.out_cv.notify_all();
            }
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(claim) = scan.outputs.acquire(&key) {
                return Ok(claim);
            }
            if Instant::now() >= deadline {
                return Err(std::io::Error::other(
                    "The RX3 MIDI feedback port is still busy.",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Connect controllers that appeared and drop those that left.
    fn scan(self: &Arc<Self>, retry_now: bool) {
        // One inventory at a time, including ownership of destinations on retiring devices.
        let Some(mut scan) = self.scan_ports.try_lock() else {
            return;
        };
        if retry_now {
            let now = Instant::now();
            scan.input_retries.allow_now(now);
            scan.output_retries.allow_now(now);
        }
        let Ok(mut input) = midir::MidiInput::new("recordbox") else {
            return;
        };
        input.ignore(midir::Ignore::None);
        let ignore = self.ignore.lock().clone();
        let only = self.only.lock().clone();
        let ports: Vec<_> = input
            .ports()
            .into_iter()
            .filter_map(|port| {
                let name = input.port_name(&port).ok()?;
                if name.is_empty() || name == "<error>" || name == "Arduino Leonardo" {
                    return None;
                }
                #[cfg(feature = "rmx-hid")]
                if only.is_none() && self.rmx.enabled() && rmx_hid::shadows_midi(&name) {
                    return None;
                }
                Some((name, port.id(), port))
            })
            .collect();
        let visible = ports::Inputs::inspect(
            ports
                .iter()
                .filter(|(name, _, _)| ports::allowed_input(name, &ignore, only.as_deref()))
                .map(|(name, id, _)| (name.as_str(), id.as_str())),
        );
        scan.input_retries
            .retain(|key| visible.contains(&key.name, &key.id));
        // Exclude MIDI Learn only while publishing the input identity change.
        // Opening or closing a driver and reading the CSVs can take much longer.
        let (mut changed, gone) = {
            let mut previous = self.paused_input_names.lock();
            let changed = *previous != visible.paused;
            if changed {
                previous.clone_from(&visible.paused);
            }
            let gone: Vec<_> = self
                .devices
                .lock()
                .extract_if(.., |d| {
                    // Direct USB devices come and go with their own reader.
                    if d.uses_direct_hid() {
                        return false;
                    }
                    !visible.contains(&d.name, &d.input_id)
                })
                .collect();
            for device in &gone {
                device.alive.store(false, Relaxed);
            }
            (changed, gone)
        };
        let mut removed = Vec::new();
        for device in gone {
            {
                let _out = device.out.lock();
                device.out_cv.notify_all();
            }
            device.in_conn.lock().take();
            self.release_device(&device);
            trace::record(|| {
                format!(
                    "PORT [{}] input disconnected (id {})",
                    device.name, device.input_id
                )
            });
            crate::applog::try_info(format!("MIDI input disconnected: {}", device.name));
            removed.push(device.name.clone());
            changed = true;
        }
        let mut opened = Vec::new();
        for (name, id, port) in &ports {
            if !visible.contains(name, id) || self.device(name).is_some() {
                continue;
            }
            let endpoint = ports::Endpoint {
                name: name.clone(),
                id: id.clone(),
            };
            if !scan.input_retries.ready(&endpoint, Instant::now()) {
                continue;
            }
            match self.connect(name, id.clone(), port) {
                Ok(device) => {
                    scan.input_retries.clear(&endpoint);
                    opened.push(device);
                    changed = true;
                }
                Err(error) => {
                    if scan.input_retries.failed(endpoint, Instant::now()) {
                        trace::record(|| {
                            format!(
                                "PORT [{name}] input could not open (id {id}): {error}; retrying"
                            )
                        });
                    }
                }
            }
        }
        if changed {
            self.deliver_ui(
                UiEvent::Ports {
                    removed,
                    paused: visible.paused,
                },
                wake::Priority::Urgent,
            );
        }
        // Direct USB devices drive their own lamps.
        let devices: Vec<_> = self
            .devices
            .lock()
            .iter()
            .filter(|d| !d.uses_direct_hid())
            .cloned()
            .collect();
        if !devices.is_empty() && std::env::var("PREPDECK_MIDI_NO_OUT").as_deref() != Ok("1") {
            let inputs: Vec<_> = ports.into_iter().map(|(name, _, _)| name).collect();
            if let Ok(output) = midir::MidiOutput::new("recordbox") {
                let outputs: Vec<_> = output
                    .ports()
                    .into_iter()
                    .filter_map(|p| {
                        Some((
                            ports::Endpoint {
                                name: output.port_name(&p).ok()?,
                                id: p.id(),
                            },
                            p,
                        ))
                    })
                    .collect();
                scan.output_retries
                    .retain(|key| outputs.iter().any(|(visible, _)| visible == key));
                let names = outputs
                    .iter()
                    .map(|(key, _)| key.name.clone())
                    .collect::<Vec<_>>();
                let pairs = ports::paired_outputs(&inputs, &names);
                for device in devices {
                    let target = inputs
                        .iter()
                        .position(|n| n == &device.name)
                        .and_then(|i| pairs[i])
                        .map(|i| (&outputs[i].0, &outputs[i].1));
                    device.follow_output(target, &mut scan);
                }
            }
        } else {
            scan.output_retries.retain(|_| false);
            for device in devices {
                device.follow_output(None, &mut scan);
            }
        }
        for dev in opened {
            let summary = dev.mapping_summary();
            eprintln!("### MIDI:open success [{}] {summary}", dev.name);
            crate::applog::try_info(format!(
                "MIDI input connected: {} · feedback {}",
                dev.name,
                if dev.has_output() {
                    "open"
                } else {
                    "unavailable"
                }
            ));
            trace::record(|| {
                format!(
                    "PORT [{}] input connected (id {}); {summary}; feedback {}",
                    dev.name,
                    dev.input_id,
                    if dev.has_output() {
                        "open"
                    } else {
                        "unavailable"
                    }
                )
            });
        }
    }

    fn connect(
        self: &Arc<Self>,
        name: &str,
        input_id: String,
        port: &midir::MidiInputPort,
    ) -> Result<Arc<Device>, String> {
        // Open before reading mapping files. A busy port may remain visible indefinitely.
        let (tx, rx) = crossbeam_channel::unbounded();
        let accepting = Arc::new(std::sync::OnceLock::<Arc<AtomicU64>>::new());
        let callback_epoch = accepting.clone();
        let mode_epoch = self.mode_epoch.clone();
        let mut input = midir::MidiInput::new("recordbox").map_err(|error| error.to_string())?;
        input.ignore(midir::Ignore::None);
        let conn = input
            .connect(
                port,
                "recordbox-in",
                move |t, msg, _| {
                    // midir's ALSA backend calls back on its own input thread; raise it like the
                    // `midi-in` worker, once (#297).
                    #[cfg(target_os = "linux")]
                    crate::live_env::raise_control_priority_once();
                    // The driver can call back during mapping I/O. Start delivery when the
                    // worker and its mapping are ready, using the same epoch as MIDI Learn.
                    let Some(device_epoch) = callback_epoch.get() else {
                        return;
                    };
                    // Only channel messages with two data bytes can address a mapping or be learned.
                    if let &[status @ 0x80..=0xef, data1, data2] = msg {
                        let _ = tx.send((
                            t,
                            [status, data1, data2],
                            mode_epoch.load(Relaxed),
                            device_epoch.load(Relaxed),
                        ));
                    }
                },
                (),
            )
            .map_err(|error| error.to_string())?;
        let (map, source) = self.load_map_source(name);
        let dev = Device::mapped(name, input_id, map, source.factory.is_some(), Some(source));
        *dev.in_conn.lock() = Some(conn);
        let (h, d) = (self.clone(), dev.clone());
        std::thread::Builder::new()
            .name(format!("midi-in {name}"))
            .spawn(move || h.run_input(d, rx))
            .map_err(|error| error.to_string())?;
        self.devices.lock().push(dev.clone());
        let _ = accepting.set(dev.input_epoch.clone());
        Ok(dev)
    }

    /// The worker of a port (rekordbox's `DeviceMidi::run`).
    fn run_input(
        self: Arc<Self>,
        dev: Arc<Device>,
        rx: crossbeam_channel::Receiver<(u64, [u8; 3], u64, u64)>,
    ) {
        crate::live_env::raise_control_priority();
        while dev.alive.load(Relaxed) {
            // An idle controller sleeps until an input or disconnect. Continuous fader
            // traffic must never starve a deadline set by a previous platter movement.
            let deadline = dev.jog.lock().iter().filter_map(Platter::deadline).min();
            let packet = match deadline {
                Some(when) if when <= Instant::now() => {
                    self.contained(&dev, || self.idle_jogs(&dev, Instant::now()));
                    continue;
                }
                Some(when) => rx.recv_deadline(when),
                None => rx
                    .recv()
                    .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
            };
            match packet {
                Ok((t, msg, mode_epoch, device_epoch)) => {
                    self.input_message_contained(
                        &dev,
                        msg,
                        t as f64 / 1000.0,
                        mode_epoch,
                        device_epoch,
                    );
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    self.contained(&dev, || self.idle_jogs(&dev, Instant::now()))
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
        }
        self.release_device(&dev);
    }

    /// Runs one step of a controller worker and keeps the worker alive if it panics (#128):
    /// the message is dropped, the panic counted and logged, and the controller keeps
    /// working. parking_lot locks are released by the unwind and are not poisoned.
    pub(crate) fn contained(&self, dev: &Device, work: impl FnOnce()) {
        if crate::applog::catch_controller_panic(work) {
            CONTROLLER_PANICS.fetch_add(1, Relaxed);
            let now = self
                .born
                .elapsed()
                .as_millis()
                .min((u64::MAX - 5_000) as u128) as u64;
            if allow_controller_panic_log(&dev.panic_log_after_ms, now) {
                crate::applog::try_info(format!("controller {}: dropped a message after an internal error; the controller keeps working", dev.name));
            }
        }
    }

    /// `input_message` for the port and HID workers, which must outlive any one message.
    pub(crate) fn input_message_contained(
        &self,
        dev: &Arc<Device>,
        msg: [u8; 3],
        t_ms: f64,
        mode_epoch: u64,
        device_epoch: u64,
    ) {
        self.contained(dev, || {
            self.input_message(dev, msg, t_ms, mode_epoch, device_epoch)
        });
    }

    fn input_message(
        &self,
        dev: &Arc<Device>,
        msg: [u8; 3],
        t_ms: f64,
        mode_epoch: u64,
        device_epoch: u64,
    ) {
        self.mapped_message(dev, msg, t_ms, mode_epoch, device_epoch, None);
    }

    // Direct readers use the fixed map for addressing but can supply a finer
    // absolute position than fits in its MIDI data byte. Never create an event
    // without a matching input, or reinterpret a relative control or button.
    fn mapped_message(
        &self,
        dev: &Arc<Device>,
        msg: [u8; 3],
        t_ms: f64,
        mode_epoch: u64,
        device_epoch: u64,
        position: Option<Val>,
    ) {
        let mut route = self.routing.lock();
        // A physical press queued before a mode or Learn transition belongs to the old mapping.
        if !dev.alive.load(Relaxed)
            || self.mode_epoch.load(Relaxed) != mode_epoch
            || dev.input_epoch.load(Relaxed) != device_epoch
        {
            return;
        }
        dev.received.fetch_add(1, Relaxed);
        if dev.learning.load(Relaxed) {
            trace::record(|| {
                format!(
                    "LEARN [{}] {:02X} {:02X} {:02X}",
                    dev.name, msg[0], msg[1], msg[2]
                )
            });
            self.deliver_ui(
                UiEvent::Learn {
                    device: Arc::downgrade(dev),
                    input_epoch: device_epoch,
                    msg,
                },
                wake::Priority::Urgent,
            );
            return;
        }
        let (event, peer, rx3_transition) = {
            let mut map = dev.map.lock();
            let mut event = map.handle(&msg, t_ms);
            if let (Some(event), Some(position @ Val::Abs { .. })) = (&mut event, position) {
                if matches!(event.val, Val::Abs { .. }) {
                    event.val = position;
                }
            }
            dev.input_check.observe(event);
            trace::record(|| {
                let [status, key, value] = msg;
                let row = event.and_then(|ev| map.inputs.get(ev.entry)?.as_ref().map(|i| &i.e));
                let name = row.map(|r| r.name.as_str()).unwrap_or("no decoded event");
                let deck = row.map(|r| r.deck).unwrap_or_default();
                format!("IN [{}] {status:02X} {key:02X} {value:02X} -> {name} deck {deck} backend_ms={t_ms:.3}", dev.name)
            });
            let rx3 = rx3_controls::Transition::from_wire(&map, msg, event);
            let peer = event.and_then(|event| map.dual_event(&event));
            (event, peer, rx3)
        };
        if let Some(transition) = rx3_transition {
            transition.apply(self, &mut route, dev);
        }
        let Some(event) = event else { return };
        #[cfg(feature = "x1-usb")]
        let Some(event) = x1_usb::wheel_event(self, dev, msg, event) else {
            return;
        };
        self.dispatch(&mut route, dev, event);
        if let Some(peer) = peer {
            self.dispatch(&mut route, dev, peer);
        }
    }

    fn dispatch(&self, route: &mut Routing, dev: &Arc<Device>, mut ev: Event) {
        let Some(mut f) = registry().get(ev.tag) else {
            return;
        };
        if !route.performance && !routing::browsing(f.act) {
            return;
        }
        if matches!(ev.val, Val::On(true, _)) {
            if let Some(name) =
                opus_controls::shifted(f.act).filter(|_| route.opus_shift(dev, ev.deck))
            {
                ev.tag = registry().tag(name);
                f = registry().get(ev.tag).expect("registered OPUS modifier");
            }
        }
        // Before Fast can update the engine or enqueue a pending fader position.
        if route.external_mixer && f.internal_mixer_only(ev.val) {
            return;
        }
        // A stateless button echoes its press on the originating controller. Other
        // controllers may hold the same button and release it independently.
        if echo_led(f.act) {
            if let Val::On(pressed, _) = ev.val {
                dev.set_led(ev.tag, ev.deck, if pressed { Led::On } else { Led::Off });
            }
        }
        if f.act == Act::Tempo {
            let Some(n) = self.deck_ix(ev.deck) else {
                return;
            };
            let port = Arc::downgrade(dev);
            // A shared fader can now address another deck; returning to the first
            // must pick up again. Dedicated faders retain their independent states.
            for (deck, source) in route.tempo_sources.iter_mut().enumerate() {
                let same = source
                    .as_ref()
                    .is_some_and(|(old, entry)| old.ptr_eq(&port) && *entry == ev.entry);
                if (deck == n && !same) || (deck != n && same) {
                    *source = (deck == n).then(|| (port.clone(), ev.entry));
                    route.tempo_since[deck] = self.seq.load(Relaxed);
                    self.takeover.lock()[deck] = TempoTakeover::default();
                }
            }
            ev.deck = n as u8 + 1;
        }
        if f.act == Act::Needle {
            let Some(n) = self.deck_ix(ev.deck) else {
                return;
            };
            let Some(step) = ev.val.needle_step() else {
                return;
            };
            ev.deck = n as u8 + 1;
            ev.val = Val::Needle {
                step,
                held: route.jog_held(ev.deck),
            };
        }
        if let Act::Rx3(action) = f.act {
            if !action.route(self, route, dev, &mut ev) {
                return;
            }
        }
        if let Act::Opus(action) = f.act {
            if !action.route(self, route, dev, &mut ev) {
                return;
            }
        }
        // Page changes are ordered with the same physical deck's next Beat Jump.
        if beat_jump_page_action(f.act) && matches!(ev.val, Val::On(true, _)) {
            let Some(n) = self.deck_ix(ev.deck) else {
                return;
            };
            ev.deck = n as u8 + 1;
        }
        // Authored CDJ/XDJ rows for dedicated jump buttons predate Fast.
        // A half-beat fixed jump uses the UI's current BPM, unlike a pad.
        if matches!(f.act, Act::BeatJumpFixed(beats) if beats.fract() == 0.0) {
            ev.fast = true;
        }
        if routing::momentary(f.act) {
            if !f.per_deck {
                // The FX unit is shared by all decks and physical ports.
                ev.deck = 0;
            } else if !matches!(ev.val, Val::On(false, _)) {
                let Some(n) = self.deck_ix(ev.deck) else {
                    return;
                };
                ev.deck = n as u8 + 1;
            }
            if !route.hold(dev, &mut ev) {
                return;
            }
        }
        self.deliver(route, dev, ev);
    }

    fn deliver(&self, route: &mut Routing, dev: &Arc<Device>, mut ev: Event) {
        let seq = self.seq.fetch_add(1, Relaxed);
        let func = registry().get(ev.tag);
        if let Some(Act::SequenceSamplerPad(pad)) = func.map(|f| f.act) {
            let pad = usize::from(pad);
            let bank = if matches!(ev.val, Val::On(true, _)) {
                let snap = *self.snap.lock();
                (self.playback_enabled && snap.perf && pad < usize::from(snap.smp_pads))
                    .then_some(usize::from(snap.bank))
            } else {
                None
            };
            if route.sequence_sample_edge(
                crate::sampler::SAMPLER.lock().as_deref_mut(),
                pad,
                bank,
                ev.val,
            ) {
                self.ui_wake.request(wake::Priority::Fast);
            }
            return;
        }
        // Factory maps do not consistently mark the monitor knobs Fast. They
        // use the same mixer gate as other controls, ahead of this dispatch.
        let monitor = func.is_some_and(|f| headphones::handle(self, f.act, ev.deck, ev.val));
        // Loop, jump, sync and COLOR controls apply on the worker with or without the row's
        // Fast option (#117): the result is the interface's own, only sooner.
        let done = monitor
            || func.is_some_and(|f| {
                (ev.fast || worker_press(f.act)) && self.fast(route, dev, f, ev.deck, ev.val, seq)
            });
        trace::record(|| {
            let name = registry()
                .get(ev.tag)
                .map(|f| f.name.as_str())
                .unwrap_or("unknown");
            format!(
                "ROUTE [{}] #{seq} {name} deck {} {:?} fast={done}",
                dev.name, ev.deck, ev.val
            )
        });
        if monitor {
            return;
        }
        if done
            && func.is_some_and(|f| {
                matches!(
                    f.act,
                    Act::ChFader | Act::Trim | Act::Eq(_) | Act::CrossFader
                )
            })
            && self.tx.len() >= wake::UI_EVENT_LIMIT
        {
            self.queue_mixer_mirror(dev, ev, seq);
            return;
        }
        // An engine-only jog, touch or master-level update has no UI-side action. Keep
        // a coalesced wake for paused playheads, without allocating and queueing
        // thousands of no-op control messages while a window is hidden.
        if done
            && func.is_some_and(|f| {
                matches!(
                    f.act,
                    Act::Jog(_) | Act::JogSearch | Act::JogSeek | Act::JogTouch | Act::MasterLevel
                )
            })
        {
            self.ui_wake.request(wake::Priority::Fast);
            return;
        }
        let rx3 = func
            .filter(|f| matches!(f.act, Act::Rx3(_)))
            .map(|_| rx3_controls::Origin::capture(dev));
        let priority = if done {
            wake::Priority::Fast
        } else {
            wake::Priority::Urgent
        };
        let expires =
            func.and_then(|f| deferred_transport_deadline(f.act, ev.val, done, Instant::now));
        let transport_origin = expires.map(|_| TransportOrigin::capture(dev));
        let pending_deck = expires.is_some() && func.is_some_and(|f| f.per_deck);
        // A shared deck button targets the deck selected at the physical press.
        // A global FX unit has no deck owner and must not delay a fast beat jump.
        if pending_deck
            || (!done
                && func.is_some_and(|f| {
                    beat_jump_page_action(f.act) && matches!(ev.val, Val::On(true, _))
                }))
        {
            let Some(deck) = self.deck_ix(ev.deck) else {
                return;
            };
            ev.deck = deck as u8 + 1;
            route.deferred_transport[deck] = seq;
        }
        if !done
            && matches!(ev.val, Val::On(true, _))
            && func.is_some_and(|f| changes_worker_input(f.act))
        {
            if func.is_some_and(|f| f.act == Act::QuantizeAll) {
                route.input_hold = [seq; 4];
            } else if let Some(deck) = self.deck_ix(ev.deck) {
                route.input_hold[deck] = seq;
            }
        }
        // An FX unit press the interface applies holds that unit's later worker FX presses
        // until the owner has what it changed (#324).
        if let Some(f) = func.filter(|_| !done) {
            Self::hold_fx(route, f.act, ev.val, seq);
        }
        let capture_at = if matches!(ev.val, Val::On(true, _))
            && func.is_some_and(|f| f.act == Act::DrumCapture)
        {
            self.deck_ix(ev.deck).and_then(|deck| {
                let player = self.decks[deck].try_lock()?;
                crate::groove::capture::Edge::read(deck, &player)
            })
        } else {
            None
        };
        self.deliver_ui(
            UiEvent::Control {
                device: dev.ui_name.clone(),
                tag: ev.tag,
                deck: ev.deck,
                val: ev.val,
                fast_done: done,
                seq,
                rx3,
                expires,
                transport_origin,
                capture_at,
            },
            priority,
        );
    }

    fn pending_param(&self, n: u8, p: Param, seq: u64) -> Option<PendingParam> {
        self.overlay.lock().iter().copied().find(|entry| {
            (p == Param::CrossFader || entry.deck == n) && entry.param == p && entry.seq == seq
        })
    }

    fn acknowledge_overlay(&self, seq: u64) {
        let mut pending = self.overlay.lock();
        while pending.front().is_some_and(|entry| entry.seq <= seq) {
            pending.pop_front();
        }
    }

    /// The deck a mapping's deck number means: 1..4, or the active deck for a row without one.
    pub fn deck_ix(&self, deck: u8) -> Option<usize> {
        let s = self.snap.lock();
        let n = if deck == 0 {
            s.active as usize
        } else {
            deck as usize - 1
        };
        (n < s.count as usize && n < 4).then_some(n)
    }

    // ------------------------------------------------------------------ transport

    /// PLAY/PAUSE. A cue preview that is running becomes normal play.
    pub fn play_pause(&self, n: usize) {
        if !self.playback_enabled {
            return;
        }
        let mut s = lock_for_control(&self.decks[n]);
        if s.audio.is_none() {
            return;
        }
        if self.cue_preview[n]
            .lock()
            .take()
            .is_some_and(|p| p.belongs_to(&s))
        {
            return;
        }
        if let Some(preview) = self.hot_preview[n]
            .lock()
            .as_mut()
            .filter(|p| p.belongs_to(&s))
        {
            if preview.gate_latch && preview.return_frame.take().is_some() {
                return;
            }
        }
        s.playing = !s.playing;
    }

    /// Halt at the current position and retire any MIDI preview that would seek
    /// back to its cue on release. Keep the cue and loop points intact.
    fn stop_deck(&self, n: usize) {
        let mut s = lock_for_control(&self.decks[n]);
        s.playing = false;
        s.search = 0.0;
        s.dk.jog = crate::deck::Jog::None;
        s.dk.jog_left = None;
        s.dk.warp = None;
        s.dk.arm_loop = None;
        s.slip_hold = false;
        s.slip_pos = None;
        self.cue_preview[n].lock().take();
        self.hot_preview[n].lock().take();
        self.pads_down[n].store(0, Relaxed);
    }

    /// CUE pressed or released. False: the deck stands away from the cue point, so the press
    /// sets the cue point there (the interface does that, with quantize).
    pub fn cue(&self, n: usize, down: bool) -> bool {
        let cue = self.snap.lock().decks[n].cue_point;
        let mut s = lock_for_control(&self.decks[n]);
        let mut preview = self.cue_preview[n].lock();
        if !down {
            if let Some(frame) = preview
                .take()
                .filter(|p| p.belongs_to(&s))
                .and_then(|p| p.return_frame)
            {
                s.playing = false;
                s.pos = frame;
            }
            return true;
        }
        let Some(audio) = s.audio.as_ref() else {
            return true;
        };
        let sr = audio.sr as f64;
        if s.playing {
            if !preview.as_ref().is_some_and(|p| p.belongs_to(&s)) {
                s.playing = false;
                s.pos = cue * sr;
                s.loop_range = None;
                s.dk.warp = None;
                s.dk.arm_loop = None;
            }
            true
        } else if (s.pos / sr - cue).abs() < 0.01 {
            if !self.playback_enabled {
                return true;
            }
            *preview = Some(Preview {
                gate_latch: false,
                audio: Arc::downgrade(audio),
                return_frame: Some(cue * sr),
                slip_warp: None,
            });
            s.playing = true;
            true
        } else {
            false
        }
    }

    /// A hot cue pad pressed or released. False: the slot is empty, so the press stores a
    /// hot cue (the interface does that).
    pub fn hot_cue(&self, n: usize, slot: usize, down: bool) -> bool {
        self.hot_cue_mode(n, slot, down, false)
    }

    fn hot_cue_mode(&self, n: usize, slot: usize, down: bool, force_gate: bool) -> bool {
        let deck_snapshot = self.snap.lock().decks[n];
        let hot = deck_snapshot.hot.get(slot).copied().flatten();
        let mut s = lock_for_control(&self.decks[n]);
        let mut preview = self.hot_preview[n].lock();
        if !down {
            self.pads_down[n].store(0, Relaxed);
            if let Some(held) = preview.take().filter(|p| p.belongs_to(&s)) {
                s.slip_hold = false;
                if held.slip_warp.is_some() && s.dk.warp == held.slip_warp {
                    s.dk.warp = None;
                }
                if let Some(frame) = held.return_frame {
                    s.playing = false;
                    s.loop_range = None;
                    s.pos = frame;
                }
            }
            return true;
        }
        let Some(audio) = s.audio.as_ref() else {
            return true;
        };
        let Some((start, end)) = hot else {
            return false;
        };
        let sr = audio.sr.max(1) as f64;
        let max_frame = audio.frames() as f64;
        if !preview.as_ref().is_some_and(|p| p.belongs_to(&s)) {
            *preview = Some(Preview {
                gate_latch: force_gate,
                audio: Arc::downgrade(audio),
                return_frame: None,
                slip_warp: None,
            });
        }
        self.pads_down[n].store(1, Relaxed);
        // SLIP on a playing deck: the cue sounds while the pad is held.
        if s.slip && s.playing && s.slip_pos.is_none() {
            s.slip_pos = Some(s.pos);
        }
        s.slip_hold = s.slip && s.playing;
        let at = s.pos / sr;
        let exit = if s.playing && !s.dk.reverse && end.is_none() && !force_gate {
            deck_snapshot.hot_quantize.and_then(|(kind, unit)| {
                let grid = s.grid.as_deref()?.as_slice();
                (grid.len() >= 2).then(|| crate::deck::quantize_beat_times(grid, at, kind, unit))
            })
        } else {
            None
        };
        let mut slip_warp = None;
        if let Some(exit) = exit.filter(|exit| *exit > at) {
            let warp = ((exit * sr).round(), (start * sr).round());
            s.dk.warp = Some(warp);
            s.dk.arm_loop = None;
            slip_warp = s.slip_hold.then_some(warp);
        } else {
            // Match the UI's existing late-but-within-threshold phase alignment.
            let overshoot = exit.map_or(0.0, |exit| (at - exit).max(0.0));
            s.pos = ((start + overshoot) * sr).clamp(0.0, max_frame);
            s.dk.warp = None;
            s.dk.arm_loop = None;
            if s.dk.jog_left.is_some() {
                s.dk.jog_left = Some(0.0);
                s.dk.jog = crate::deck::Jog::Speed(0.0);
            }
        }
        if let Some(held) = preview.as_mut() {
            held.slip_warp = slip_warp;
        }
        if let Some(e) = end.filter(|e| *e > start) {
            s.loop_range = Some((start, e));
        }
        if self.playback_enabled && !s.playing {
            // (Gate Cue: held, it plays and returns; off, it plays on.)
            if force_gate || crate::prefs_bridge::GATE_CUE.load(Relaxed) {
                if let Some(held) = preview.as_mut() {
                    held.return_frame = Some(start * sr);
                }
            }
            s.playing = true;
        }
        if deck_snapshot.smart_cue && !force_gate {
            drop(preview);
            drop(s);
            self.snap.lock().decks[n].cue_point = start;
        }
        true
    }

    // ------------------------------------------------------------------ presses without a frame (#117)

    /// No interface frame has drained the queue for `HIDDEN_DRAIN_MS`: the window is hidden,
    /// covered or stalled.
    fn ui_absent(&self) -> bool {
        let now = self.born.elapsed().as_millis() as u64;
        now.saturating_sub(self.ui_seen_ms.load(Relaxed)) > HIDDEN_DRAIN_MS
    }

    /// An earlier press for deck `n` still waits for the interface. A later press keeps that
    /// order. With no frame for a while it stops waiting (it would expire unheard), except
    /// behind a press that changes what it reads (`changes_worker_input`).
    fn transport_blocked(&self, route: &Routing, n: usize) -> bool {
        let ack = self
            .ui_transport_ack
            .load(std::sync::atomic::Ordering::Acquire);
        route.input_hold[n] > ack || (route.deferred_transport[n] > ack && !self.ui_absent())
    }

    /// Run a loop or Beat Jump press on deck `n` with the interface's published inputs and the
    /// worker's own newer loop values, through the functions the interface calls. False: the
    /// interface applies the press (outside Performance, nothing loaded, a one-beat grid the
    /// engine does not hold, or a BPM the engine lacks when `needs_bpm`).
    fn deck_press(
        &self,
        n: usize,
        seq: u64,
        needs_bpm: bool,
        press: impl FnOnce(
            &Snapshot,
            &crate::deck_actions::DeckView,
            &mut PlayState,
            &mut crate::deck_actions::LoopMemory,
            &mut f64,
        ) -> Option<PressEffect>,
    ) -> bool {
        let snap = *self.snap.lock();
        let d = snap.decks[n];
        if !snap.perf || !d.inputs.loaded || d.inputs.beats == 1 {
            return false;
        }
        let mut worker = self.worker.lock();
        let mut s = lock_for_control(&self.decks[n]);
        let Some(audio) = s.audio.clone() else {
            return false;
        };
        let (grid, bpm) = (s.grid.clone(), s.grid_bpm.clone());
        let view = d.inputs.view(
            grid.as_deref().map_or(&[][..], Vec::as_slice),
            bpm.as_deref().map_or(&[][..], Vec::as_slice),
        );
        // The engine grid must be the interface's grid, and BPM-dependent results exact.
        if (d.inputs.beats >= 2 && view.grid.len() != d.inputs.beats)
            || (needs_bpm && !view.bpm_known())
        {
            return false;
        }
        let ours = worker.decks[n].belongs_to(Some(&audio));
        let loops = if ours {
            newer(worker.decks[n].loops, d.loops, snap.worker_seq)
        } else {
            d.loops
        };
        let (size, pending_save) =
            newer(worker.loop_beats, (snap.loop_beats, false), snap.worker_seq);
        let (mut loops_now, mut size_now) = (loops, size);
        let Some(effect) = press(&snap, &view, &mut s, &mut loops_now, &mut size_now) else {
            return false;
        };
        drop(s);
        let deck = worker.decks[n].of(&audio);
        if loops_now != loops {
            deck.loops = Some((loops_now, seq));
        }
        if let Some(cue) = effect.cue_point {
            deck.cue_point = Some((cue, seq));
        }
        if size_now != size {
            worker.loop_beats = Some(((size_now, effect.save_loop_size || pending_save), seq));
        }
        drop(grid);
        drop(bpm);
        true
    }

    /// LOOP IN, LOOP OUT, RELOOP/EXIT, RE-TRIGGER, the auto and beat loops and loop
    /// halve/double, as `apply_event` applies them.
    fn loop_press(&self, n: usize, act: Act, val: Val, seq: u64) -> bool {
        use crate::deck_actions as shared;
        let rel = if let Val::Rel(rel) = val { rel } else { 0 };
        // Only a beat loop compares a running loop with the beat length at the playhead.
        let needs_bpm = matches!(act, Act::BeatLoop(_) | Act::BeatLoopPad(_));
        self.deck_press(n, seq, needs_bpm, |snap, v, s, loops, size| {
            let mut effect = PressEffect::default();
            let mut step = |s: &mut PlayState,
                            loops: &mut crate::deck_actions::LoopMemory,
                            size: &mut f64,
                            steps: i32| {
                *size = shared::select_loop_steps(v, s, loops, *size, steps, true);
                effect.save_loop_size = true;
            };
            match act {
                Act::LoopIn => {
                    if !shared::loop_in_pressed(v, s, loops) {
                        return None;
                    }
                }
                Act::LoopOut => {
                    if !shared::loop_out_pressed(v, s, loops) {
                        return None;
                    }
                }
                Act::Reloop => shared::exit_reloop(v, s, loops),
                Act::ReTrigger => shared::retrigger(v, s, loops),
                Act::AutoLoop | Act::Loop4 => {
                    if s.loop_range.is_some() {
                        shared::loop_exit(s);
                    } else {
                        shared::auto_loop(
                            v,
                            s,
                            loops,
                            if act == Act::Loop4 {
                                4.0
                            } else {
                                snap.auto_loop_beats
                            },
                        );
                    }
                }
                Act::CdjFourBeatOrCut => {
                    if s.loop_range.is_some() {
                        step(s, loops, size, -1)
                    } else {
                        shared::auto_loop(v, s, loops, 4.0)
                    }
                }
                Act::LoopResize(x) => step(s, loops, size, if x > 1.0 { 1 } else { -1 }),
                Act::LoopSize => step(s, loops, size, if rel > 0 { 1 } else { -1 }),
                Act::BeatLoop(beats) => *size = shared::beat_loop(v, s, loops, *size, beats),
                Act::BeatLoopPad(i) => {
                    *size = shared::beat_loop(
                        v,
                        s,
                        loops,
                        *size,
                        crate::player_ext::LOOP_SIZES[usize::from(i).min(15)],
                    )
                }
                _ => return None,
            }
            Some(effect)
        })
    }

    /// A Beat Jump pad or fixed jump, playing or stopped, with or without a running loop.
    fn jump_press(&self, n: usize, act: Act, seq: u64) -> bool {
        use crate::deck_actions as shared;
        let (pad, fixed) = match act {
            Act::BeatJumpPad(pad) => {
                let page = self.jump_page(n);
                let id = crate::pads::jump_page_first(page) + pad;
                if id >= 24 {
                    return true;
                }
                (Some(id), None)
            }
            Act::BeatJumpFixed(beats) => (None, Some(beats)),
            _ => return false,
        };
        // A part of a beat on a fixed jump is measured with the BPM, unlike a pad.
        let needs_bpm = fixed.is_some_and(|beats| beats.fract() != 0.0);
        self.deck_press(n, seq, needs_bpm, |_, v, s, loops, _| {
            // A scheduled hot cue or loop entry keeps the ordered interface path.
            if s.dk.arm_loop.is_some() || s.dk.warp.is_some() {
                return None;
            }
            let cue_point = match (pad, fixed) {
                (Some(id), _) => shared::pad_beat_jump(v, s, loops, id),
                (None, Some(beats)) => shared::beat_jump(v, s, beats),
                _ => return None,
            };
            Some(PressEffect {
                cue_point,
                ..Default::default()
            })
        })
    }

    /// Deck `n`'s Beat Jump page: the worker's newer change, else the snapshot's.
    fn jump_page(&self, n: usize) -> u8 {
        let snap = *self.snap.lock();
        newer(
            self.worker.lock().pages[n],
            snap.decks[n].beat_jump_page,
            snap.worker_seq,
        )
    }

    /// BEAT JUMP PAGE and the bank buttons on the worker (#117 review), so the deck's next
    /// pad uses the new page without a frame. The interface takes the page over.
    fn page_press(&self, n: usize, act: Act, seq: u64) -> bool {
        let (up, shift) = match act {
            Act::BeatJumpPage(dir) => (dir > 0, false),
            Act::Performance(performance::Action::JumpBank(right)) => (right, true),
            _ => return false,
        };
        let snap = *self.snap.lock();
        if !snap.perf {
            return false;
        }
        let mut worker = self.worker.lock();
        let page = newer(
            worker.pages[n],
            snap.decks[n].beat_jump_page,
            snap.worker_seq,
        );
        let page = crate::pads::jump_page_step(page, up, shift);
        worker.pages[n] = Some((page, seq));
        drop(worker);
        self.snap.lock().decks[n].beat_jump_page = page;
        true
    }

    /// BEAT SYNC state of deck `k`: the snapshot's, or the worker's newer change for the same
    /// track.
    fn sync_state(
        snap: &Snapshot,
        worker: &WorkerState,
        k: usize,
        audio: Option<&Arc<crate::audio::Decoded>>,
    ) -> crate::deck_actions::SyncDeck {
        let mut d = snap.decks[k].sync;
        if worker.decks[k].belongs_to(audio) {
            if let Some((on, tempo_adj)) = worker.decks[k]
                .sync
                .filter(|c| c.1 > snap.worker_seq)
                .map(|c| c.0)
            {
                (d.beat_sync, d.tempo_adj, d.sync_rate, d.beat_lost) = (on, tempo_adj, None, false);
            }
        }
        d
    }

    /// Recompute the engine tempo and beat follow of `targets` as `publish_deck_controls`
    /// would, from published state, the worker's newer changes and `master` or `changed`
    /// overrides (#117). Followers then keep the master's tempo with no window frame. False:
    /// a BPM the engine lacks; nothing was written.
    fn sync_engine(
        &self,
        snap: &Snapshot,
        worker: &WorkerState,
        master: Option<u8>,
        changed: Option<(usize, crate::deck_actions::SyncDeck)>,
        targets: impl Fn(&crate::deck_actions::SyncRules, usize, &crate::deck_actions::SyncDeck) -> bool,
    ) -> bool {
        use crate::deck_actions as shared;
        let count = usize::from(snap.count).min(4);
        let master_set =
            master.or_else(|| worker.master.filter(|c| c.1 > snap.worker_seq).map(|c| c.0));
        let mut rules = snap.sync;
        if let Some(m) = master_set {
            // As `set_master`: the sampler stops being the master.
            rules.master = m.min((count as u8).saturating_sub(1));
            rules.smp_master = false;
        }
        let pending: [Option<f32>; 4] = {
            let overlay = self.overlay.lock();
            std::array::from_fn(|k| {
                overlay
                    .iter()
                    .rev()
                    .find(|e| usize::from(e.deck) == k && e.param == Param::Tempo)
                    .map(|e| e.value)
            })
        };
        let mut decks = [shared::SyncDeck::default(); 4];
        for (k, deck) in decks.iter_mut().enumerate().take(count) {
            let s = lock_for_control(&self.decks[k]);
            let mut d = Self::sync_state(snap, worker, k, s.audio.as_ref());
            if let Some((_, c)) = changed.filter(|(n, _)| *n == k) {
                d = c;
            }
            let grid = s.grid.as_deref().map_or(&[][..], Vec::as_slice);
            let bpm = s.grid_bpm.as_deref().map_or(&[][..], Vec::as_slice);
            if bpm.len() != grid.len() {
                return false;
            }
            let at = s.audio.as_ref().map_or(0.0, |a| s.pos / f64::from(a.sr));
            d.bpm = shared::beat_bpm(grid, bpm, snap.decks[k].inputs.track_bpm, at);
            d.bpm_only &= d.beat_sync;
            *deck = d;
        }
        let m = usize::from(rules.master);
        let master_deck = shared::SyncDeck {
            tempo_adj: pending[m].map_or(decks[m].tempo_adj, f64::from),
            ..decks[m]
        };
        let master_bpm = shared::master_bpm(&rules, &master_deck, snap.sampler_bpm);
        for (k, d) in decks.iter().enumerate().take(count) {
            if !targets(&rules, k, d) {
                continue;
            }
            let engine = shared::engine_sync(&rules, k as u8, d, master_bpm);
            let (tempo, follow) = shared::deck_tempo(&rules, k as u8, d, master_bpm, engine.sync);
            let mut s = lock_for_control(&self.decks[k]);
            s.tempo = pending[k].map_or(tempo, |value| 1.0 + f64::from(value));
            s.sync_follow = follow;
            if let Some((_, _, rate)) = engine.sync {
                s.dk.sync_rate = rate;
            }
        }
        if master_set.is_some() {
            crate::audio::MASTER_DECK
                .store(if rules.smp_master { 255 } else { rules.master }, Relaxed);
        }
        true
    }

    /// The tempo pickup follows a deck that became or stopped being a follower, or took a new
    /// tempo, as `refresh_tempo_pickups` does at the next frame.
    fn rearm_follower(
        &self,
        route: &mut Routing,
        snap: &Snapshot,
        n: usize,
        follower: bool,
        tempo_adj: f64,
    ) {
        let d = snap.decks[n];
        if d.follower == follower && d.sync.tempo_adj == tempo_adj {
            return;
        }
        let target = TempoTarget {
            tempo: tempo_adj,
            range: d.range,
            track: None,
            loaded: d.loaded,
            follower,
        };
        self.rearm_takeover_locked(route, n, target);
    }

    /// BEAT SYNC pressed on deck `n`: the switch, the follower's tempo and its jump onto the
    /// master's beat, as `toggle_beat_sync` gives them.
    fn sync_press(&self, route: &mut Routing, n: usize, seq: u64) -> bool {
        use crate::deck_actions as shared;
        let snap = *self.snap.lock();
        let d = snap.decks[n];
        if !snap.perf || !d.inputs.loaded || d.inputs.beats == 1 {
            return false;
        }
        let mut worker = self.worker.lock();
        let (audio, speed) = {
            let s = lock_for_control(&self.decks[n]);
            let Some(audio) = s.audio.clone() else {
                return false;
            };
            (audio, s.tempo)
        };
        let master = newer(worker.master, snap.master, snap.worker_seq);
        // MASTER pressed on the worker also took the master role from the sampler.
        let smp_master =
            snap.sync.smp_master && !worker.master.is_some_and(|c| c.1 > snap.worker_seq);
        let before = Self::sync_state(&snap, &worker, n, Some(&audio));
        let (on, tempo_adj) = shared::sync_toggled(&before, n as u8 == master, speed);
        let changed = shared::SyncDeck {
            beat_sync: on,
            tempo_adj,
            sync_rate: None,
            beat_lost: false,
            ..before
        };
        if !self.sync_engine(&snap, &worker, None, Some((n, changed)), |_, k, _| k == n) {
            return false;
        }
        worker.decks[n].of(&audio).sync = Some(((on, tempo_adj), seq));
        drop(worker);
        let follower = snap.sync.two && on && (n as u8 != master || smp_master);
        if on && follower && !smp_master {
            self.align_follower(&snap, n, master);
        }
        self.rearm_follower(route, &snap, n, follower, tempo_adj);
        true
    }

    /// `sync_align` without a frame: a playing follower jumps by less than a beat so that its
    /// beats fall on the master's. Never holds two deck locks.
    fn align_follower(&self, snap: &Snapshot, n: usize, master: u8) {
        let (pm, gm, playing) = {
            let m = lock_for_control(&self.decks[usize::from(master.min(3))]);
            (
                m.audio.as_ref().map(|a| m.pos / f64::from(a.sr)),
                m.grid.clone(),
                m.playing,
            )
        };
        let mut f = lock_for_control(&self.decks[n]);
        let pf = f.audio.as_ref().map(|a| f.pos / f64::from(a.sr));
        let (Some(pf), Some(pm), Some(gf), Some(gm), true) =
            (pf, pm, f.grid.clone(), gm, playing && f.playing)
        else {
            return;
        };
        let bpm = f.grid_bpm.clone();
        let view = snap.decks[n]
            .inputs
            .view(&gf, bpm.as_deref().map_or(&[][..], Vec::as_slice));
        if let Some(t) = crate::deck_actions::sync_align(&gf, pf, &gm, pm, view.beat_len(pf)) {
            crate::deck_actions::seek(&mut f, t, snap.decks[n].inputs.duration);
        }
    }

    /// MASTER pressed on deck `n` (`set_master`): every deck follows its new master at once.
    fn master_press(&self, route: &mut Routing, n: usize, seq: u64) -> bool {
        let snap = *self.snap.lock();
        if !snap.perf {
            return false;
        }
        let mut worker = self.worker.lock();
        if !self.sync_engine(&snap, &worker, Some(n as u8), None, |_, _, _| true) {
            return false;
        }
        worker.master = Some((n as u8, seq));
        // With MASTER on deck `n` (and not the sampler), every other synced deck follows.
        let targets: [(bool, f64); 4] = std::array::from_fn(|k| {
            let s = lock_for_control(&self.decks[k]);
            let d = Self::sync_state(&snap, &worker, k, s.audio.as_ref());
            (snap.sync.two && d.beat_sync && k != n, d.tempo_adj)
        });
        drop(worker);
        for (k, (follower, tempo_adj)) in targets
            .into_iter()
            .enumerate()
            .take(usize::from(snap.count).min(4))
        {
            self.rearm_follower(route, &snap, k, follower, tempo_adj);
        }
        true
    }

    /// Followers take a new master tempo without a frame: after the master's tempo fader
    /// moves, and while no frame is drawn (#117).
    pub(crate) fn refresh_followers(&self) {
        let snap = *self.snap.lock();
        if !snap.perf || !snap.sync.two {
            return;
        }
        let worker = self.worker.lock();
        self.sync_engine(&snap, &worker, None, None, |rules, k, d| {
            d.beat_sync && (k as u8 != rules.master || rules.smp_master)
        });
    }

    /// A deck channel's COLOR knob reaches the engine at once. The interface mirrors it, and
    /// until then publishes this value instead of its own.
    /// A Beat FX LEVEL/DEPTH knob (#117): the next audio period plays it, as the interface's
    /// own handling would set it (in single mode only the first knob counts), and the
    /// interface mirrors it when it next runs.
    fn fx_level_ride(&self, unit: u8, slot: u8, val: Val, seq: u64) -> bool {
        let Some(level) = val.unit() else {
            return false;
        };
        let unit = usize::from(unit) % 2;
        let Some(single) = self.snap.lock().fx_single[unit] else {
            return false;
        };
        // FX MODE reaches the switch owner without a frame: follow its mode.
        let single = crate::fx::switches::SWITCHES.single(unit).unwrap_or(single);
        let row = match (single, slot) {
            (true, 0) => 3,
            (true, _) => return true,
            (false, slot) => usize::from(slot) % 3,
        };
        let from = crate::audio::live_fx_controls::Handled { hub: self.id, seq };
        crate::audio::live_fx_controls::CONTROLS.ride(4 * unit + row, level, from);
        true
    }

    /// Beat FX ON, effect select, beat select and the unit's BEAT buttons and rotary (#117):
    /// sent to the switch owner, which composes and submits the route, so the next audio period
    /// plays it without a frame. The interface then only mirrors the owner's state. Refused
    /// (the interface applies the press as before) outside Performance, with an external mixer,
    /// while a Numark controller routes FX1, behind an FX unit press of the same unit that has
    /// not reached the owner yet (#324), or when the owner cannot take it.
    fn fx_switch(&self, route: &Routing, unit: u8, op: crate::fx::switches::Op) -> bool {
        let unit = usize::from(unit) % 2;
        if self.snap.lock().fx_single[unit].is_none() || self.fx_blocked(route, unit) {
            return false;
        }
        crate::fx::switches::SWITCHES.press(unit, op)
    }

    fn colour_press(&self, ch: u8, val: Val, seq: u64) -> bool {
        let ch = usize::from(ch);
        let Some(p) = val.unit() else { return false };
        if ch >= usize::from(self.snap.lock().count).min(4) {
            return false;
        }
        self.set_pending_param(ch, Param::CfxColor, p, seq)
    }

    /// The interface queue while no frame drains it (#117), on the hub's own thread. In order:
    /// a worker press that waited behind an earlier interface press for its deck is applied
    /// here while it is still fresh, as `transport_blocked` lets a new press through once
    /// no frame runs (it then reaches the interface as a mirror); a stale press is dropped as
    /// the interface would drop it; superseded fader and knob positions are coalesced to the
    /// newest. Everything else stays queued, in order, for the interface. Returns how many
    /// events it applied, dropped or coalesced.
    pub(crate) fn drain_hidden(&self, queue: &crossbeam_channel::Receiver<UiEvent>) -> usize {
        if !self.ui_absent() || queue.is_empty() {
            return 0;
        }
        // The interface's own drain takes `ui_queue` first, then the routing lock.
        let _order = self.ui_queue.lock();
        let mut route = self.routing.lock();
        let now = Instant::now();
        let pending = queue.len();
        let mut kept = Vec::with_capacity(pending);
        let mut changed = 0;
        // Kept, unapplied presses per deck: they hold later presses once frames resume. A
        // worker press the worker refused here also holds the deck's later worker presses.
        let mut holds = [0u64; 4];
        let mut refused = [false; 4];
        // A kept press that changes what the deck's worker presses read holds them here too.
        let mut input_holds = [0u64; 4];
        // FX unit holds are rebuilt from the kept presses, in order, so a worker FX press is
        // retried here only behind presses still queued (#324). A press the interface has
        // applied but whose switch edits it has not sent yet keeps its hold.
        let applied = self
            .ui_transport_ack
            .load(std::sync::atomic::Ordering::Acquire);
        route.fx_hold = route
            .fx_hold
            .map(|hold| if hold <= applied { hold } else { 0 });
        for _ in 0..pending {
            let Ok(event) = queue.try_recv() else { break };
            let UiEvent::Control {
                device,
                tag,
                deck,
                val,
                fast_done,
                seq,
                rx3,
                expires,
                transport_origin,
                capture_at,
            } = event
            else {
                kept.push(event);
                continue;
            };
            if deferred_transport_expired(expires, now)
                || !transport_origin
                    .as_ref()
                    .is_none_or(TransportOrigin::current)
            {
                changed += 1;
                continue;
            }
            let func = registry().get(tag);
            let held = (1..=4).contains(&deck)
                && (refused[usize::from(deck - 1)] || input_holds[usize::from(deck - 1)] != 0);
            if !fast_done && expires.is_some() && !held && func.is_some_and(|f| worker_press(f.act))
            {
                let origin = transport_origin.as_ref().and_then(|o| o.device.upgrade());
                if let (Some(f), Some(dev)) = (func, origin) {
                    if self.fast(&mut route, &dev, f, deck, val, seq) {
                        changed += 1;
                        kept.push(UiEvent::Control {
                            device,
                            tag,
                            deck,
                            val,
                            fast_done: true,
                            seq,
                            rx3,
                            expires: None,
                            transport_origin: None,
                            capture_at,
                        });
                        continue;
                    }
                }
                if (1..=4).contains(&deck) {
                    refused[usize::from(deck - 1)] = true;
                }
            }
            let holds_deck = !fast_done
                && (1..=4).contains(&deck)
                && func.is_some_and(|f| {
                    (expires.is_some() && f.per_deck)
                        || (beat_jump_page_action(f.act) && matches!(val, Val::On(true, _)))
                });
            if holds_deck {
                holds[usize::from(deck - 1)] = seq;
            }
            if !fast_done
                && matches!(val, Val::On(true, _))
                && func.is_some_and(|f| changes_worker_input(f.act))
            {
                if func.is_some_and(|f| f.act == Act::QuantizeAll) {
                    input_holds = [seq; 4];
                } else if (1..=4).contains(&deck) {
                    input_holds[usize::from(deck - 1)] = seq;
                }
            }
            if let Some(f) = func.filter(|_| !fast_done) {
                Self::hold_fx(&mut route, f.act, val, seq);
            }
            kept.push(UiEvent::Control {
                device,
                tag,
                deck,
                val,
                fast_done,
                seq,
                rx3,
                expires,
                transport_origin,
                capture_at,
            });
        }
        // Only the newest position of a continuous control matters: the mirrors of worker
        // tempo and COLOR moves, and FX levels. A software tempo pickup needs every step.
        let mut superseded = vec![false; kept.len()];
        let mut newest: Vec<(u32, u8, Arc<str>)> = Vec::new();
        for (i, event) in kept.iter().enumerate().rev() {
            let UiEvent::Control {
                device,
                tag,
                deck,
                val: Val::Abs { .. } | Val::Raw(_),
                fast_done,
                ..
            } = event
            else {
                continue;
            };
            let coalesce = registry().get(*tag).is_some_and(|f| {
                (f.act == Act::Tempo && *fast_done)
                    || matches!(f.act, Act::CfxColor(_) | Act::FxLevel(..))
            });
            if !coalesce {
                continue;
            }
            let key = (*tag, *deck, device.clone());
            if newest.contains(&key) {
                superseded[i] = true;
            } else {
                newest.push(key);
            }
        }
        let mut index = 0;
        kept.retain(|_| {
            index += 1;
            !superseded[index - 1]
        });
        changed += superseded.iter().filter(|s| **s).count();
        // Keep the order guard exact: only kept, unapplied presses hold a deck.
        route.deferred_transport = holds;
        route.input_hold = input_holds;
        // Requeue before releasing the routing lock: a press routed meanwhile goes behind.
        let notify = !kept.is_empty() && changed != 0;
        for event in kept {
            let _ = self.tx.send(event);
        }
        drop(route);
        if notify {
            self.ui_wake.request(wake::Priority::Fast);
        }
        changed
    }

    /// A pad is being held on deck `n` by a controller.
    pub fn pad_held(&self, n: usize) -> bool {
        self.pads_down[n.min(3)].load(Relaxed) != 0
    }

    // ------------------------------------------------------------------ absolute controls

    /// Put a mixer or tempo value into the engine. Returns false when it was not applied (a
    /// pick-up is waiting, or the control does not exist in the layout showing).
    fn set_param(&self, n: usize, p: Param, pos: f32, snap: &Snapshot) -> bool {
        if !snap.perf {
            return false;
        }
        match p {
            Param::ChFader => {
                lock_for_control(&self.decks[n]).ch_fader =
                    crate::mixer::channel_fader_gain(pos, snap.curve)
            }
            Param::Trim => {
                let gain = crate::mixer::trim_gain(pos);
                let mut s = lock_for_control(&self.decks[n]);
                s.trim = gain * s.trim_headroom;
            }
            Param::Eq(b) => {
                let b = (b as usize).min(2);
                let d = &snap.decks[n];
                // Pick-up after the knobs changed their meaning (EQ / STEM ISO).
                let sw = if d.stem_iso_on {
                    d.stem_iso[b]
                } else {
                    d.eq[b]
                };
                if !self.pickup.lock()[n][b].feed(pos, sw) {
                    return false;
                }
                let mut s = lock_for_control(&self.decks[n]);
                if d.stem_iso_on {
                    let g = crate::audio::stem_iso_gain(pos);
                    match b {
                        0 => s.stem_iso[0] = g,
                        1 => {
                            s.stem_iso[1] = g;
                            s.stem_iso[2] = g;
                        }
                        _ => s.stem_iso[3] = g,
                    }
                } else {
                    s.eq_pos[b] = pos;
                }
            }
            Param::CrossFader => {
                let g = crate::audio::performance_crossfader_gains(pos, snap.hardware_crossfader);
                let routed = crate::audio::routed_crossfader_gains(
                    pos,
                    snap.hardware_crossfader,
                    snap.performance_crossfader_curve,
                );
                for i in 0..(snap.count as usize).min(4) {
                    let mut s = lock_for_control(&self.decks[i]);
                    if s.dk.route != 255 {
                        s.dk.xf = [routed.0, routed.1];
                    }
                    s.fader = match snap.decks[i].assign {
                        1 => g.0,
                        2 => g.1,
                        _ => 1.0,
                    };
                }
            }
            Param::Tempo => lock_for_control(&self.decks[n]).tempo = 1.0 + pos as f64,
            // A hardware COLOR knob: its own position when the channel passes it (#117).
            Param::CfxColor => {
                lock_for_control(&self.decks[n]).cfx_color = if snap.decks[n].colour_passes {
                    pos
                } else {
                    0.5
                }
            }
        }
        true
    }

    fn set_pending_param(&self, n: usize, param: Param, pos: f32, seq: u64) -> bool {
        let mut overlay = self.overlay.lock();
        let snap = *self.snap.lock();
        // The interface still mirrors an accepted custom tempo fader outside Performance.
        let applied = self.set_param(n, param, pos, &snap);
        if !applied && param != Param::Tempo {
            return false;
        }
        let update = PendingParam {
            deck: n as u8,
            param,
            value: pos,
            seq,
            stem_iso: matches!(param, Param::Eq(_)) && snap.decks[n].stem_iso_on,
        };
        // Only the latest engine value for each physical UI parameter is needed.
        // EQ and stem ISO keep separate values across a layout switch.
        overlay.retain(|old| !old.same_control(update));
        overlay.push_back(update);
        applied
    }

    /// Serialize controller and UI edits without ever holding two deck
    /// locks at once. An interleaved pair could leave decks at different levels.
    pub(crate) fn set_master_volume(&self, volume: f32) {
        let _guard = self.overlay.lock();
        for deck in &self.decks {
            lock_for_control(deck).volume = volume;
        }
    }

    /// The tempo slider at `raw` (0..16383): through the soft takeover. The tempo change to
    /// set (a fraction), when the slider has the deck.
    pub fn tempo_slider(&self, n: usize, raw: i32) -> Option<f64> {
        let d = self.snap.lock().decks[n];
        let deck_pct = (lock_for_control(&self.decks[n]).tempo - 1.0) * 100.0;
        self.takeover.lock()[n]
            .position(raw, deck_pct, d.loaded, d.follower, d.range * 100.0)
            .map(|p| p / 100.0)
    }

    pub fn takeover_state(&self, n: usize) -> TempoTakeover {
        self.takeover.lock()[n.min(3)]
    }

    fn rearm_takeover(&self, n: usize, target: TempoTarget) {
        // Serialize with a fast fader move, including the engine write and its
        // queued UI mirror. A reset must win over the fader value it supersedes.
        let mut route = self.routing.lock();
        self.rearm_takeover_locked(&mut route, n, target);
    }

    fn rearm_takeover_locked(&self, route: &mut Routing, n: usize, target: TempoTarget) {
        route.tempo_since[n] = self.seq.load(Relaxed);
        {
            let mut snap = self.snap.lock();
            let d = &mut snap.decks[n];
            d.range = target.range;
            d.loaded = target.loaded;
            d.follower = target.follower;
        }
        self.overlay
            .lock()
            .retain(|entry| usize::from(entry.deck) != n || entry.param != Param::Tempo);
        if !target.follower {
            // Establish the new pickup target under the same lock used to dispatch
            // a fader packet. A later packet that picks up keeps priority until
            // the UI receives its event.
            lock_for_control(&self.decks[n]).tempo = 1.0 + target.tempo;
        }
        self.takeover.lock()[n].rearm(
            target.tempo * 100.0,
            target.loaded,
            target.follower,
            target.range * 100.0,
        );
    }

    pub fn start_pickup(&self, n: usize) {
        for p in self.pickup.lock()[n.min(3)].iter_mut() {
            p.start();
        }
    }

    // ------------------------------------------------------------------ jog

    fn jog_out(&self, n: usize, out: JogOut, input: JogInput) {
        if !self.playback_enabled {
            return;
        }
        match out {
            JogOut::Nothing => {}
            JogOut::Bend(b) => {
                let mut deck = lock_for_control(&self.decks[n]);
                deck.midi_jog_bend = b;
                deck.bend = deck.ui_bend + b;
            }
            other => jog_scratch(self, n, other, input),
        }
    }

    // ------------------------------------------------------------------ the fast path

    /// What a `Fast` row (or the jog) does from the worker. True when the engine side is done
    /// and the interface only has to follow.
    fn fast(
        &self,
        route: &mut Routing,
        dev: &Arc<Device>,
        f: &Func,
        deck: u8,
        val: Val,
        seq: u64,
    ) -> bool {
        let n = match (val, deck) {
            (Val::On(false, _), 1..=4) => deck as usize - 1,
            _ => {
                let Some(n) = self.deck_ix(deck) else {
                    return false;
                };
                n
            }
        };
        let press = matches!(val, Val::On(true, _));
        let release = matches!(val, Val::On(false, _));
        match f.act {
            #[cfg(feature = "x1-usb")]
            Act::StemPart(src) if x1_usb::is_device(dev) => {
                if !press {
                    return true;
                }
                if !self.playback_enabled || self.transport_blocked(route, n) {
                    return false;
                }
                let mut state = lock_for_control(&self.decks[n]);
                if state.audio.is_none() || !state.has_playable_stems() {
                    // Only the interface can request separation for a new track.
                    return false;
                }
                state.stem_on = crate::prefs_ext::stem_click(state.stem_on, &[src as usize], false);
                true
            }
            Act::DrumBeat(beat) if self.playback_enabled && (press || release) => {
                crate::groove::midi_hold(
                    n,
                    crate::groove::DrumHold::Beat(beat),
                    press,
                    (self.born, seq),
                )
            }
            Act::DrumRelease if self.playback_enabled && (press || release) => {
                crate::groove::midi_hold(
                    n,
                    crate::groove::DrumHold::Release,
                    press,
                    (self.born, seq),
                )
            }
            Act::PlayPause => {
                if press {
                    self.play_pause(n);
                    self.transport_leds(n);
                }
                true
            }
            Act::DeckStop => {
                if press {
                    self.stop_deck(n);
                    self.transport_leds(n);
                }
                true
            }
            Act::Cue => {
                let done = if press || release {
                    self.cue(n, press)
                } else {
                    true
                };
                self.transport_leds(n);
                done
            }
            Act::Rx3(rx3_controls::Action::Gate(slot)) => {
                if press || release {
                    self.hot_cue_mode(n, usize::from(slot), press, true);
                }
                true
            }
            Act::HotCue(slot) => {
                if press || release {
                    self.hot_cue(n, slot as usize, press)
                } else {
                    true
                }
            }
            // Loops, Beat Jump, BEAT SYNC and MASTER apply here with the interface's results
            // (#117). An earlier press for the deck that waits for a frame keeps its order.
            Act::BeatJumpPad(_) | Act::BeatJumpFixed(_) => {
                if !press {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.jump_press(n, f.act, seq)
            }
            Act::BeatJumpPage(_) | Act::Performance(performance::Action::JumpBank(_)) => {
                if !press {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.page_press(n, f.act, seq)
            }
            Act::LoopIn
            | Act::LoopOut
            | Act::Reloop
            | Act::ReTrigger
            | Act::AutoLoop
            | Act::Loop4
            | Act::CdjFourBeatOrCut
            | Act::LoopResize(_)
            | Act::BeatLoop(_)
            | Act::BeatLoopPad(_) => {
                if !press {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.loop_press(n, f.act, val, seq)
            }
            Act::LoopSize => {
                if !matches!(val, Val::Rel(rel) if rel != 0) {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.loop_press(n, f.act, val, seq)
            }
            Act::Sync => {
                if !press {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.sync_press(route, n, seq)
            }
            Act::Master => {
                if !press {
                    return true;
                }
                if self.transport_blocked(route, n) {
                    return false;
                }
                self.master_press(route, n, seq)
            }
            // GRID ADJUST and GRID SLIDE hold the jog (#321): always the worker's.
            Act::GridJog(edit) => {
                self.grid_hold(route, n, edit, val);
                true
            }
            Act::CfxColor(ch) => self.colour_press(ch, val, seq),
            Act::FxLevel(unit, slot) => self.fx_level_ride(unit, slot, val, seq),
            Act::FxOn(unit, slot) if matches!(val, Val::On(true, _)) => {
                self.fx_switch(route, unit, crate::fx::switches::Op::On(slot))
            }
            Act::FxSelect(unit, slot, dir) => {
                let rel = if let Val::Rel(n) = val { n } else { 0 };
                let dir = if rel != 0 { rel.signum() } else { dir };
                (matches!(val, Val::On(true, _)) || rel != 0)
                    && self.fx_switch(route, unit, crate::fx::switches::Op::Select(slot, dir))
            }
            Act::FxBeat(unit, slot, dir) if matches!(val, Val::On(true, _)) => {
                self.fx_switch(route, unit, crate::fx::switches::Op::Beat(slot, dir))
            }
            Act::FxUnitBeat(..) | Act::FxUnitBeatRot(_) => self.fx_unit_beat(route, f.act, val),
            Act::FxMode(unit) if press => {
                self.fx_switch(route, unit, crate::fx::switches::Op::Mode)
            }
            Act::FxSelectKind(unit, slot, index) if press => {
                self.fx_switch(route, unit, crate::fx::switches::Op::Kind { slot, index })
            }
            Act::SamplerPad(pad, velocity) => {
                if !self.playback_enabled {
                    return true;
                }
                let snap = *self.snap.lock();
                if !snap.perf || !snap.smp_plain {
                    return false;
                }
                // Decks 2 and 4 play the second eight when the sampler has sixteen slots.
                let pad = pad as usize
                    + if n % 2 == 1 && snap.smp_pads > 8 {
                        8
                    } else {
                        0
                    };
                if pad >= snap.smp_pads as usize || snap.smp_loaded & (1 << pad) == 0 {
                    return press;
                }
                let Val::On(on, v) = val else { return true };
                if let Some(e) = crate::sampler::SAMPLER.lock().as_mut() {
                    if on {
                        let gain = if velocity {
                            crate::sampler_ext::velocity_gain(snap.velocity_curve, v)
                        } else {
                            1.0
                        };
                        // (A loop sample pressed while the sequencer records is refused; the
                        // interface says so.)
                        if e.launch(pad, snap.bank as usize, gain) {
                            return false;
                        }
                    } else {
                        e.stop(pad, snap.bank as usize, false);
                    }
                }
                true
            }
            Act::ChFader | Act::Trim | Act::Eq(_) | Act::CrossFader => {
                let pos = match val {
                    #[cfg(feature = "x1-usb")]
                    Val::Rel(delta) if f.act == Act::ChFader && x1_usb::is_device(dev) => {
                        // Dispatch is serialized. Use the latest unmirrored controller
                        // position before the UI's value, even across several quick turns.
                        let pending = self.overlay.lock();
                        let base = pending
                            .iter()
                            .rev()
                            .find(|p| p.deck as usize == n && p.param == Param::ChFader)
                            .map(|p| p.value)
                            .unwrap_or_else(|| self.snap.lock().decks[n].channel_fader);
                        (base + delta as f32 * 0.02).clamp(0.0, 1.0)
                    }
                    _ => {
                        let Some(pos) = val.unit() else { return false };
                        pos
                    }
                };
                let p = match f.act {
                    Act::ChFader => Param::ChFader,
                    Act::Trim => Param::Trim,
                    Act::Eq(b) => Param::Eq(b),
                    _ => Param::CrossFader,
                };
                if self.set_pending_param(n, p, pos, seq) {
                    true
                } else {
                    // A pick-up is waiting: the interface has nothing to do either.
                    matches!(p, Param::Eq(_))
                }
            }
            Act::Tempo => {
                let Some(raw) = val.position14() else {
                    return false;
                };
                match self.tempo_slider(n, raw) {
                    Some(adj) => {
                        self.set_pending_param(n, Param::Tempo, adj as f32, seq);
                        // BEAT SYNC followers take the master's new tempo now (#117).
                        let snap = *self.snap.lock();
                        let master = newer(self.worker.lock().master, snap.master, snap.worker_seq);
                        if snap.sync.two && usize::from(master) == n && !snap.sync.smp_master {
                            self.refresh_followers();
                        }
                        true
                    }
                    // Not picked up yet (the direction LEDs show which way to go).
                    None => true,
                }
            }
            Act::MasterLevel => {
                let Some(pos) = val.unit() else { return false };
                self.set_master_volume(pos);
                true
            }
            Act::JogTouch => {
                if self.grid_turn(dev, n, val) {
                    return true;
                }
                let Val::On(on, _) = val else { return true };
                let playing = lock_for_control(&self.decks[n]).playing;
                let snap = *self.snap.lock();
                let out = {
                    let mut j = dev.jog.lock();
                    j[n].jog.vinyl = self.vinyl[n].load(Relaxed);
                    j[n].jog.rpm = if snap.rpm45 { 45.0 } else { 100.0 / 3.0 };
                    j[n].jog.touch(on, playing)
                };
                self.routed_jog(route, dev, n, out, JogInput::Touch);
                true
            }
            Act::Jog(scratch_row) => {
                if self.grid_turn(dev, n, val) {
                    return true;
                }
                if let Val::JogSpeed { speed, t_ms } = val {
                    if !self.playback_enabled {
                        return true;
                    }
                    let (out, distance_ms) =
                        dev.jog.lock()[n].report_speed(speed, t_ms, scratch_row, Instant::now());
                    if !scratch_row && distance_ms != 0.0 {
                        let mut deck = lock_for_control(&self.decks[n]);
                        if !deck.playing {
                            // Rim movement can position a stopped deck, but must not
                            // take a scratch already owned by a pointer or platter.
                            if deck.dk.jog == crate::deck::Jog::None && deck.search == 0.0 {
                                if let Some(audio) = &deck.audio {
                                    deck.pos = (deck.pos
                                        + distance_ms * f64::from(audio.sr) / 1000.0)
                                        .clamp(0.0, audio.frames() as f64);
                                }
                            }
                            return true;
                        }
                    }
                    self.routed_jog(route, dev, n, out, JogInput::Rotation(distance_ms));
                    return true;
                }
                let Val::Jog { delta, t_ms } = val else {
                    return true;
                };
                if !self.playback_enabled {
                    return true;
                }
                let responsive =
                    dev.rmx_jog || matches!(f.name.as_str(), "LearnJogCentered" | "LearnJogSigned");
                if responsive && delta == 0 {
                    return true;
                }
                if responsive {
                    let (touched, distance_ms) = {
                        let jog = &dev.jog.lock()[n].jog;
                        (jog.touched(), jog.k() * f64::from(delta))
                    };
                    if !touched {
                        let paused = {
                            let mut deck = lock_for_control(&self.decks[n]);
                            if deck.playing {
                                false
                            } else {
                                // This is cue positioning, not PLAY/CUE, a scratch,
                                // or a permanent tempo change. Respect existing
                                // platter and SEARCH ownership.
                                if deck.dk.jog == crate::deck::Jog::None && deck.search == 0.0 {
                                    if let Some(a) = &deck.audio {
                                        let target =
                                            deck.pos + distance_ms * f64::from(a.sr) / 1000.0;
                                        deck.pos = target.clamp(0.0, a.frames() as f64);
                                    }
                                }
                                true
                            }
                        };
                        if paused {
                            dev.jog.lock()[n].clear_motion();
                            self.routed_jog(route, dev, n, JogOut::Bend(0.0), JogInput::Idle);
                            return true;
                        }
                    }
                }
                let (out, distance_ms) = {
                    let mut platters = dev.jog.lock();
                    let p = &mut platters[n];
                    (
                        p.rotate_with_nudge(delta, t_ms, scratch_row, Instant::now(), responsive),
                        p.jog.k() * f64::from(delta),
                    )
                };
                self.routed_jog(route, dev, n, out, JogInput::Rotation(distance_ms));
                true
            }
            Act::JogSeek => {
                let Val::Jog { delta, .. } = val else {
                    return true;
                };
                if !self.playback_enabled || delta == 0 {
                    return true;
                }
                let rpm = if self.snap.lock().rpm45 {
                    45.0
                } else {
                    crate::deck::RPM_33
                };
                let distance_ms = {
                    let jog = &dev.jog.lock()[n].jog;
                    if jog.touched() {
                        return true;
                    }
                    jog.k_at(rpm) * f64::from(delta)
                };
                let mut s = lock_for_control(&self.decks[n]);
                if s.dk.jog == crate::deck::Jog::None && s.search == 0.0 {
                    if let Some(a) = &s.audio {
                        let position = (s.pos + distance_ms * f64::from(a.sr) / 1000.0)
                            .clamp(0.0, a.frames() as f64);
                        s.pos = position;
                    }
                }
                true
            }
            Act::JogSearch => {
                let Val::Jog { delta, t_ms } = val else {
                    return true;
                };
                if !self.playback_enabled {
                    return true;
                }
                let k = dev.jog.lock()[n].jog.k();
                let Some(secs) = dev.scan.lock()[n].value(delta, t_ms, k) else {
                    return true;
                };
                let mut s = lock_for_control(&self.decks[n]);
                if let Some(a) = s.audio.clone() {
                    s.pos = (s.pos + secs * a.sr as f64).clamp(0.0, a.frames() as f64);
                }
                true
            }
            _ => false,
        }
    }

    /// Refresh engine feedback when the interface is hidden. Feedback never waits for a busy
    /// deck. Its last values stay on the controller until another refresh succeeds.
    pub fn engine_outputs(&self) {
        let devs: Vec<Arc<Device>> = self
            .devices
            .lock()
            .iter()
            .filter(|d| d.has_output())
            .cloned()
            .collect();
        if devs.is_empty() {
            return;
        }
        let snap = *self.snap.lock();
        Self::send_engine_outputs(&devs, &snap, |n| {
            // The callback's published state first; otherwise copy under the deck lock and work
            // out the lamps after releasing it (#60).
            let copied = match self.published_feedback(n, &snap) {
                Some(copied) => copied,
                None => self.locked_feedback(&*self.decks[n].try_lock()?, &snap, n),
            };
            Some(self.engine_feedback(n, copied, &snap))
        });
    }

    /// Engine feedback from the audio callback's published sample, without the deck lock (#60).
    /// `None` when the callback has not rendered the deck recently, or when its audio changed
    /// since the last locked read; the caller then takes the lock.
    fn published_feedback(
        &self,
        n: usize,
        snap: &Snapshot,
    ) -> Option<(feedback::Deck, TransportView)> {
        let sample = crate::audio::DECK_FEEDBACK
            .get(n)?
            .read(Duration::from_millis(100))?;
        self.feedback_from_sample(n, snap, &sample)
    }

    fn feedback_from_sample(
        &self,
        n: usize,
        snap: &Snapshot,
        sample: &crate::audio::FeedbackSample,
    ) -> Option<(feedback::Deck, TransportView)> {
        if sample.audio == 0 {
            let view = TransportView {
                audio: None,
                seconds: 0.0,
                at_end: false,
                playing: sample.playing,
            };
            return Some((feedback::Deck::default(), view));
        }
        // The cached Weak keeps its allocation, so an equal address is the same audio.
        let weak = self
            .feedback_audio
            .get(n)?
            .lock()
            .clone()
            .filter(|w| w.as_ptr() as usize == sample.audio)?;
        let (frames, sr) = weak
            .upgrade()
            .map(|audio| (audio.frames(), f64::from(audio.sr.max(1))))?;
        let view = TransportView {
            audio: Some(weak.clone()),
            seconds: sample.seconds,
            at_end: sample.seconds * sr >= frames.saturating_sub(1) as f64,
            playing: sample.playing,
        };
        let mut deck = feedback::Deck::from_sample(sample, weak, snap.decks[n], snap.rpm45);
        // The track end warning from the published position (#322).
        deck.end_warning = crate::deck::end_warning(
            sample.playing,
            sample.seconds,
            frames as f64 / sr,
            snap.end_warning_secs,
        );
        Some((deck, view))
    }

    /// `copy_engine_feedback` under the deck lock, remembering the deck's audio for
    /// `published_feedback`.
    fn locked_feedback(
        &self,
        state: &PlayState,
        snap: &Snapshot,
        n: usize,
    ) -> (feedback::Deck, TransportView) {
        if let Some(cache) = self.feedback_audio.get(n) {
            *cache.lock() = state.audio.as_ref().map(Arc::downgrade);
        }
        Self::copy_engine_feedback(state, snap, n)
    }

    /// What engine feedback needs of a deck, copied while its lock is held.
    fn copy_engine_feedback(
        state: &PlayState,
        snap: &Snapshot,
        n: usize,
    ) -> (feedback::Deck, TransportView) {
        let mut deck = feedback::Deck::read(state, snap.decks[n], snap.rpm45);
        if let Some(audio) = &state.audio {
            let sr = f64::from(audio.sr.max(1));
            deck.end_warning = crate::deck::end_warning(
                state.playing,
                state.pos / sr,
                audio.frames() as f64 / sr,
                snap.end_warning_secs,
            );
        }
        (deck, TransportView::of(state))
    }

    /// Engine feedback from a copy, worked out after the deck lock is released: the preview
    /// locks it takes never lengthen the audio callback's wait for the deck (#60).
    fn engine_feedback(
        &self,
        n: usize,
        (deck, view): (feedback::Deck, TransportView),
        snap: &Snapshot,
    ) -> EngineFeedback {
        EngineFeedback {
            deck,
            transport: self.read_transport_leds(n, &view, snap.decks[n]),
        }
    }

    /// Send transport, jog, meter and status feedback after releasing the deck locks.
    fn send_engine_outputs(
        devs: &[Arc<Device>],
        snap: &Snapshot,
        mut read: impl FnMut(usize) -> Option<EngineFeedback>,
    ) {
        let now = Instant::now();
        for n in 0..4 {
            let visible = n < usize::from(snap.count);
            let state = if visible {
                let Some(sample) = read(n) else { continue };
                Self::send_transport_leds(devs, n, usize::from(snap.active), sample.transport);
                sample.deck
            } else {
                feedback::Deck::default()
            };
            refresh_feedback(devs, |d| {
                if !visible && !d.feedback.native() {
                    return;
                }
                if d.feedback.native() {
                    d.load_illumination(n as u8 + 1, visible, &state, now);
                }
                for deck in [n as u8 + 1, if n as u8 == snap.active { 0 } else { 255 }] {
                    if deck == 255 {
                        continue;
                    }
                    if !state.loaded || d.named.lock().due(deck, now) {
                        for (name, pos) in [
                            ("JogPlayPauseIndicator", state.angle),
                            ("JogPlayPauseIndicatorShort", state.angle),
                            ("JogCueMarker", state.cue_angle),
                        ] {
                            d.set_named(name, deck, |e| d.feedback.jog(e, pos));
                        }
                    }
                    d.set_named("ChannelLevel", deck, |e| d.feedback.meter(e, state.level));
                    for (name, on) in [
                        ("LoadedIndicator", state.loaded),
                        ("GetLoopActive", state.looping),
                        ("SlipStateForFlashing", state.slipping),
                        ("PlayingState", state.playing),
                        ("TempoResetIndicator", state.original_tempo),
                        ("ReverseIndicator", state.reverse),
                        ("EndWarningIndicator", state.end_warning),
                    ] {
                        d.set_named(name, deck, |e| d.feedback.switch(e, on));
                    }
                }
            });
        }
    }

    /// PLAY and CUE feedback from the live transport, including momentary previews. A deck the
    /// audio callback is rendering is not waited for: the next engine refresh sets its lamps
    /// (#60).
    pub fn transport_leds(&self, n: usize) {
        let snap = *self.snap.lock();
        let published = self.published_feedback(n, &snap).map(|(_, view)| view);
        let Some(view) = published.or_else(|| {
            self.decks[n]
                .try_lock()
                .map(|state| TransportView::of(&state))
        }) else {
            return;
        };
        let leds = self.read_transport_leds(n, &view, snap.decks[n]);
        Self::send_transport_leds(&self.devices.lock(), n, usize::from(snap.active), leds);
    }

    fn read_transport_leds(&self, n: usize, view: &TransportView, deck: DeckSnap) -> (Led, Led) {
        let Some(audio) = view.audio.as_ref() else {
            return (Led::Off, Led::Off);
        };
        let held = |p: &Preview| p.return_frame.is_some() && p.audio.ptr_eq(audio);
        let preview = deck.ui_preview
            || self.cue_preview[n].lock().as_ref().is_some_and(held)
            || self.hot_preview[n].lock().as_ref().is_some_and(held);
        let at_cue = (view.seconds - deck.cue_point).abs() < 0.01;
        let play = if view.playing && !preview {
            Led::On
        } else {
            Led::BlinkMs(1000)
        };
        let cue = if view.at_end {
            Led::Off
        } else if view.playing || at_cue || preview {
            Led::On
        } else {
            Led::BlinkMs(500)
        };
        (play, cue)
    }

    fn send_transport_leds(devs: &[Arc<Device>], n: usize, active: usize, (pl, cl): (Led, Led)) {
        let reg = registry();
        let (play, cue) = (reg.tag("PlayPause"), reg.tag("Cue"));
        refresh_feedback(devs, |d| {
            d.set_led(play, n as u8 + 1, pl);
            d.set_led(cue, n as u8 + 1, cl);
            if n == active {
                d.set_led(play, 0, pl);
                d.set_led(cue, 0, cl);
            }
        });
    }
}

// All three lamp paths share the cooldown, including redraws and the background
// refresh. A bad mapping must not skip any later controller or stop transport input.
fn refresh_feedback(devs: &[Arc<Device>], refresh: impl FnMut(&Arc<Device>)) {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    let errors = refresh_feedback_at(devs, now, refresh);
    if errors != 0 {
        CONTROLLER_PANICS.fetch_add(errors, Relaxed);
    }
}

fn refresh_feedback_at(
    devs: &[Arc<Device>],
    now: u64,
    mut refresh: impl FnMut(&Arc<Device>),
) -> u64 {
    let mut errors = 0;
    for dev in devs {
        if now < dev.feedback_retry_ms.load(Relaxed) {
            continue;
        }
        if crate::applog::catch_controller_panic(|| refresh(dev)) {
            dev.feedback_retry_ms
                .fetch_max(now.saturating_add(1_000), Relaxed);
            errors += 1;
            crate::applog::try_info(format!(
                "controller {}: feedback failed, retrying in one second",
                dev.name
            ));
        }
    }
    errors
}

/// The platter has the record: scratch, let go, or spin on.
///
/// The deck engine's jog (deck.rs) does the work: `Scratch(speed)` holds the record at the
/// platter's speed (negative = backwards), `Release` gives it back to normal play. A platter
/// let go while spinning (`Spin`) is treated as a release: the worker gets no further speeds
/// to follow the spin down with.
fn jog_scratch(hub: &Hub, n: usize, out: JogOut, input: JogInput) {
    use crate::deck::Jog;
    let mut s = lock_for_control(&hub.decks[n]);
    // Pointer takeovers, late worker deadlines and MIDI input share this state lock.
    if s.dk.jog != Jog::None && s.dk.jog_left.is_none() {
        return;
    }
    s.midi_jog_bend = 0.0;
    s.bend = s.ui_bend;
    match out {
        JogOut::Scratch(speed) => {
            let left = match input {
                JogInput::Touch => 0.0,
                JogInput::Rotation(ms) => {
                    let Some(audio) = s.audio.as_ref() else {
                        return;
                    };
                    let sr = f64::from(audio.sr);
                    // At the 8x speed cap the worker carries at most one additional
                    // 56 ms packet. Bound backlog the same way if the audio stalls.
                    let limit = 8.0 * 0.112 * sr;
                    (s.dk.jog_left.unwrap_or(0.0) + ms * sr / 1000.0).clamp(-limit, limit)
                }
                JogInput::Cancel => return,
                JogInput::Idle => {
                    let Some(left) = s.dk.jog_left else { return };
                    left
                }
            };
            // A deadline can precede the next output buffer. Finish the remaining
            // counts even when the controller has already reported a stop.
            let speed = if speed == 0.0 && left != 0.0 {
                match s.dk.jog {
                    Jog::Speed(v) => v,
                    _ => 0.0,
                }
            } else {
                speed
            };
            s.dk.jog = Jog::Speed(if left == 0.0 {
                0.0
            } else {
                speed.abs().copysign(left)
            });
            s.dk.jog_left = Some(left);
        }
        JogOut::Release | JogOut::Spin(_) => {
            // A touch, a turn and a release can all arrive between two callbacks.
            // Resume at the counted position, including any active loop wrap. A
            // routing reset discards pending input when one device replaces another.
            if let (JogInput::Touch, Some(left), Some(audio)) =
                (input, s.dk.jog_left, s.audio.as_ref())
            {
                if left != 0.0 {
                    let mut end = s.pos + left;
                    if let Some((a, b)) = s.loop_range {
                        let sr = f64::from(audio.sr);
                        let (a, b) = ((a * sr).round(), (b * sr).round());
                        if b > a && ((left > 0.0 && end >= b) || (left < 0.0 && end < a)) {
                            end = a + (end - a).rem_euclid(b - a);
                        }
                    }
                    s.pos = end.clamp(0.0, audio.frames().saturating_sub(2) as f64);
                }
            }
            s.dk.jog = Jog::None;
            s.dk.jog_left = None;
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------- the app's side

/// MIDI state of the app (a field of `App`).
pub struct MidiState {
    pub(crate) numark_fx: numark_fx::State,
    flx: flx_controls::State,
    controller: controller_controls::State,
    pub hub: Option<Arc<Hub>>,
    rx: Option<crossbeam_channel::Receiver<UiEvent>>,
    /// The CoreMIDI client made on the main thread, kept so that port changes are noticed.
    _keeper: Option<midir::MidiInput>,
    midi_keeper_pending: bool,
    pub win: crate::ui_midi::Win,
    /// Device names, as the MIDI setting window lists them.
    pub devices: Vec<String>,
    pub paused_inputs: Vec<String>,
    /// Instant Doubles asked for: (deck, source deck), waiting for the track to be read.
    pending_double: Option<(u8, u8)>,
    opus_called_memory: [Option<(i64, i64)>; 4],
    /// What the stubs were last asked (for the features other parts are building).
    pub stub_log: Vec<String>,
    /// Software targets that the physical faders have already been compared with.
    tempo_targets: [Option<TempoTarget>; 4],
    last_iso: [bool; 4],
    started: bool,
    /// Messages that were mapped, for the scripted check.
    pub handled: u64,
    /// Old queued Keyboard presses cannot cross a track or pad bank change.
    pub(crate) keyboard_pressed_since: [u64; 4],
    /// Physical Drum Release levers, independent of each deck's on-screen button.
    pub(crate) drum_release: [bool; crate::groove::DECKS],
    /// FX1 / FX2 TapBeatWithLongPress held since (a second makes it AUTO).
    tap_held: [Option<Instant>; 2],
    sampler_tap: crate::fx::Tap,
    fx_beat_targets: [Option<usize>; 2],
    rx3: rx3_controls::State,
    /// The newest controller worker change taken over into the decks (#117).
    worker_seq: u64,
    /// MIDI clock output (#318).
    pub(crate) clock: clock_out::Service,
}

impl Default for MidiState {
    fn default() -> MidiState {
        MidiState {
            numark_fx: Default::default(),
            flx: Default::default(),
            controller: Default::default(),
            hub: None,
            rx: None,
            _keeper: None,
            midi_keeper_pending: false,
            win: Default::default(),
            devices: vec![],
            paused_inputs: vec![],
            pending_double: None,
            opus_called_memory: [None; 4],
            stub_log: vec![],
            tempo_targets: [None; 4],
            last_iso: [false; 4],
            started: false,
            handled: 0,
            keyboard_pressed_since: [0; 4],
            drum_release: [false; crate::groove::DECKS],
            tap_held: [None; 2],
            sampler_tap: crate::fx::Tap::new(),
            fx_beat_targets: [None; 2],
            rx3: Default::default(),
            worker_seq: 0,
            clock: Default::default(),
        }
    }
}

impl MidiState {
    pub(crate) fn set_external_mixer(&self, external: bool) {
        if let Some(hub) = &self.hub {
            let mut route = hub.routing.lock();
            route.external_mixer = external;
            if external {
                hub.headphones.lock().cancel();
            }
        }
    }

    /// A controller holds a pad of deck `n` (0 = deck 1).
    pub fn pad_held(&self, n: u8) -> bool {
        self.hub
            .as_ref()
            .map(|h| h.pad_held(n as usize))
            .unwrap_or(false)
    }
    pub fn connected(&self) -> bool {
        !self.devices.is_empty()
    }
}

fn start(app: &mut App, midi_ready: bool) {
    trace::init();
    app.midi.started = true;
    if std::env::var("PREPDECK_MIDI")
        .map(|v| v == "off")
        .unwrap_or(false)
    {
        return;
    }
    let ui_wake = wake::UiWake::start(app.ctx.clone());
    let (hub, rx) = Hub::with_ui_wake(
        app.player.decks.clone(),
        crate::db::data_dir().join("MidiMappings"),
        !app.deck_options.disable_play,
        ui_wake,
    );
    hub.set_auto_setup(&app.prefs.midi);
    hub.routing.lock().performance = app.performance();
    hub.routing.lock().external_mixer = app.prefs.rb.mixer_external;
    *hub.snap.lock() = snapshot(app);
    hub.headphones.lock().refresh(app);
    // The hardware probe (`probe`) has the port to itself: the hub opens nothing.
    if std::env::var("PREPDECK_MIDI_PROBE").is_ok() {
        *hub.only.lock() = Some(vec![]);
    }
    // The window's scripted runs use their own virtual controller only: a real controller on
    // the machine is not opened by them.
    if std::env::var("PREPDECK_SHOT_PLAYER")
        .map(|v| v.split(',').any(|x| x.trim() == "miditest"))
        .unwrap_or(false)
        || std::env::var("PREPDECK_SHOT_MIDI").is_ok()
    {
        *hub.only.lock() = Some(vec![crate::ui_midi::TEST_NAME.to_string()]);
    }
    #[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
    hub.configure_direct(&app.prefs.midi);
    app.midi.clock.attach(&hub, &app.prefs.midi.clock);
    // The run loop on this thread delivers CoreMIDI's device change notices.
    // Direct USB input can start while the MIDI server is still warming up.
    if midi_ready {
        app.midi._keeper = midir::MidiInput::new("recordbox").ok();
    } else {
        app.midi.midi_keeper_pending = true;
    }
    let h = Arc::downgrade(&hub);
    let (requests, wait) = crossbeam_channel::bounded(1);
    let scanner = std::thread::Builder::new()
        .name("midi-ports".into())
        .spawn(move || {
            let mut retry_now = false;
            while let Some(hub) = h.upgrade() {
                if crate::applog::catch_controller_panic(|| hub.scan(retry_now)) {
                    CONTROLLER_PANICS.fetch_add(1, Relaxed);
                    crate::applog::try_info(
                        "MIDI port scan failed, retrying on the next scan".to_owned(),
                    );
                }
                drop(hub);
                retry_now = match wait.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) => true,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => false,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                };
            }
        });
    if scanner.is_ok() {
        let _ = hub.port_scan_requests.set(requests);
    }
    // Engine lamps at about 30 Hz without a frame, presses without a frame, and the FX lamps
    // following the Beat FX switch owner (#117, #128).
    let _ = led_thread::spawn(&hub, rx.clone());
    app.midi.hub = Some(hub);
    app.midi.rx = Some(rx);
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TempoTarget {
    tempo: f64,
    range: f64,
    track: Option<i64>,
    loaded: bool,
    follower: bool,
}

impl TempoTarget {
    fn read(app: &App, n: u8) -> Self {
        let d = app.deck_of(n);
        let range = if app.performance() {
            crate::player_ext::TEMPO_RANGES[(d.x.tempo_range as usize + 1) % 4] / 100.0
        } else {
            crate::player_ext::TEMPO_RANGE
        };
        let follower =
            app.two_players() && d.x.beat_sync && (n != app.px.master || app.sampler_is_master());
        Self {
            tempo: d.x.tempo_adj,
            range,
            track: d.track,
            loaded: d.audio.is_some(),
            follower,
        }
    }
}

/// A physical fader stays caught while it is driving the tempo. Software edits,
/// a new track or a change of master/range require pickup against the new target.
fn refresh_tempo_pickups(app: &mut App, hub: &Hub) {
    for n in 0..4 {
        let next = (app.performance() && n < app.deck_count()).then(|| TempoTarget::read(app, n));
        let old = std::mem::replace(&mut app.midi.tempo_targets[n as usize], next);
        if let Some(target) = next.filter(|t| old.as_ref() != Some(t)) {
            hub.rearm_takeover(n as usize, target);
        }
    }
}

fn snapshot(app: &App) -> Snapshot {
    let count = app.deck_count();
    let mut decks = [DeckSnap::default(); 4];
    for n in 0..count.min(4) {
        let d = app.deck_of(n);
        let mut hot = [None; 16];
        for c in d
            .cues
            .iter()
            .filter(|c| c.kind == CueKind::Hot && (0..16).contains(&c.slot))
        {
            hot[c.slot as usize] = Some((c.start, c.end));
        }
        let m = app.px.mix[n as usize];
        let target = TempoTarget::read(app, n);
        let q = if n == app.px.active {
            app.prefs.quantize
        } else {
            app.px.parked_quantize[n as usize]
        };
        let q_type = crate::deck::QType::HotCue;
        let hot_quantize = (app.performance() && q)
            .then(|| crate::prefs_bridge::quantize_kind_for(&app.prefs.rb, q_type))
            .flatten()
            .map(|kind| {
                (
                    kind,
                    crate::deck::unit_beats(app.prefs.deck.quantize_units[q_type as usize]),
                )
            });
        let sync = crate::deck_actions::SyncDeck {
            beat_sync: d.x.beat_sync,
            track: d.track.is_some(),
            bpm: 0.0,
            tempo_adj: d.x.tempo_adj,
            sync_rate: d.x.dk.sync_rate,
            beat_lost: d.x.dk.beat_lost,
            bpm_only: app.mixx.mpl.bpm_sync[n as usize],
        };
        decks[n as usize] = DeckSnap {
            loaded: target.loaded,
            ui_preview: d.cue_preview || d.hot_preview.is_some(),
            cue_point: d.cue_point,
            hot,
            hot_quantize,
            smart_cue: app.prefs.rb.smart_cue,
            beat_jump_page: app.prefs.pads.beat_jump_page[n as usize],
            range: target.range,
            follower: target.follower,
            stem_iso_on: m.stem_iso_on,
            #[cfg(feature = "x1-usb")]
            channel_fader: m.fader,
            assign: m.assign,
            eq: m.eq,
            stem_iso: m.stem_iso,
            inputs: app.deck_inputs(n),
            loops: crate::deck_actions::LoopMemory {
                loop_in: d.loop_in,
                last_loop: d.last_loop,
                adjust: d.x.loop_adjust,
            },
            sync,
            colour_passes: crate::ui_fx::colour_passes(app, n as usize),
        };
    }
    let bank = app.prefs.sampler.bank.min(3);
    let pads = app.sampler_pads().min(16);
    let mut loaded = 0u16;
    for p in 0..pads {
        if app.sampler_loaded(bank as usize * 16 + p)
            && app.px.sampler.ready(bank as usize * 16 + p)
        {
            loaded |= 1 << p;
        }
    }
    Snapshot {
        perf: app.performance(),
        count,
        active: app.px.active,
        decks,
        curve: app.prefs.ch_fader_curve,
        hardware_crossfader: app.px.hardware_crossfader,
        performance_crossfader_curve: crate::automix::curve_override(app)
            .unwrap_or(app.prefs.deck.crossfader_curve),
        bank,
        smp_pads: pads as u8,
        smp_loaded: loaded,
        smp_plain: app.px.sampler.seq_mode == 0,
        velocity_curve: app.prefs.sampler.velocity_curve,
        takeover_eq_iso: app.prefs.midi.takeover_eq_iso,
        rpm45: app.prefs.midi.jog_45rpm,
        sync: app.sync_rules(app.px.master.min(count.saturating_sub(1))),
        master: app.px.master,
        sampler_bpm: app.prefs.sampler.bpm.clamp(40.0, 499.0) as f64,
        loop_beats: app.prefs.loop_beats,
        auto_loop_beats: crate::prefs_bridge::auto_beat_loop_beats(&app.prefs),
        worker_seq: app.midi.worker_seq,
        fx_single: std::array::from_fn(|unit| {
            let routed = unit == 0 && app.midi.numark_fx.active().is_some();
            (app.performance() && !app.prefs.rb.mixer_external && !routed)
                .then_some(app.px.fx[unit].params.single)
        }),
        fx_beat_target: app.midi.fx_beat_targets.map(|t| t.map(|slot| slot as u8)),
        end_warning_secs: app.prefs.deck.end_warning_secs,
    }
}

/// The first connection to the system's MIDI server takes about half a second. It is made
/// on a helper thread first, so the main thread's own client (needed there for port-change
/// notices) is created quickly once the server is up, without holding up the first frames.
fn midi_server_ready() -> bool {
    use std::sync::atomic::AtomicU8;
    static STATE: AtomicU8 = AtomicU8::new(0);
    match STATE.load(Relaxed) {
        0 => {
            STATE.store(1, Relaxed);
            let spawned = std::thread::Builder::new()
                .name("midi-warmup".into())
                .spawn(|| {
                    let _ = midir::MidiInput::new("recordbox warm-up").map(|c| c.port_count());
                    STATE.store(2, Relaxed);
                });
            if spawned.is_err() {
                STATE.store(2, Relaxed);
            }
            false
        }
        1 => false,
        _ => true,
    }
}

impl MidiState {
    pub(crate) fn reset_tempo_pickup(&mut self, n: u8) {
        self.tempo_targets[usize::from(n)] = None;
    }

    /// A physical search button may remain held when the app loses keyboard focus.
    pub(crate) fn search_held(&self, deck: u8) -> bool {
        self.hub
            .as_ref()
            .is_some_and(|hub| hub.routing.lock().search_held(deck))
    }
}

/// The command line enables a reader for this session without rewriting preferences.
fn direct_requested(_prefs: &MidiPrefs) -> bool {
    #[cfg(feature = "rmx-hid")]
    if _prefs.rmx_hid || rmx_hid::requested() {
        return true;
    }
    #[cfg(feature = "x1-usb")]
    if _prefs.x1_usb || x1_usb::requested() {
        return true;
    }
    false
}

// Count every fault, but log at most once every five seconds per device.
fn allow_controller_panic_log(next: &AtomicU64, now: u64) -> bool {
    next.try_update(Relaxed, Relaxed, |after| {
        (now >= after).then(|| now.saturating_add(5_000))
    })
    .is_ok()
}

/// Deliver controller events and refresh their feedback once per frame.
/// Controller messages whose handling panicked and was contained (#128), and how many of
/// them the interface has reported.
pub(crate) static CONTROLLER_PANICS: AtomicU64 = AtomicU64::new(0);
static FEEDBACK_STOPPED: AtomicBool = AtomicBool::new(false);
static CONTROLLER_PANICS_SHOWN: AtomicU64 = AtomicU64::new(0);

/// Keep the active-frame timestamp during the poll, including while waiting for the queue.
/// If that frame panics, hidden work can act on the age of the last completed poll (#338).
struct UiPollHeartbeat<'a> {
    stamp: &'a AtomicU64,
    previous: u64,
}

impl<'a> UiPollHeartbeat<'a> {
    fn start(hub: &'a Hub) -> Self {
        let stamp = &hub.ui_seen_ms;
        let previous = stamp.swap(hub.born.elapsed().as_millis() as u64, Relaxed);
        Self { stamp, previous }
    }
}

impl Drop for UiPollHeartbeat<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.stamp.store(self.previous, Relaxed);
        }
    }
}

pub fn poll(app: &mut App) {
    let panics = CONTROLLER_PANICS.load(Relaxed);
    let changed = CONTROLLER_PANICS_SHOWN.swap(panics, Relaxed) != panics;
    if FEEDBACK_STOPPED.swap(false, Relaxed) {
        app.toast_err("Controller feedback stopped after repeated errors. Reconnect the controller to restart its lights.");
    } else if changed {
        app.toast_err("A controller operation failed and was skipped. The controller service is still running.");
    }
    rx3_controls::refresh_fx(app);
    if !app.midi.started {
        if app.screenshot.is_some() {
            let shot = std::env::var("PREPDECK_SHOT_MIDI").unwrap_or_default();
            if shot == "template" {
                // In-memory controller only. No OS MIDI client, USB enumeration or scan thread.
                let name = crate::ui_midi::TEST_NAME;
                let (hub, rx) = Hub::new(
                    app.player.decks.clone(),
                    crate::db::data_dir().join("MidiMappings"),
                    false,
                );
                *hub.only.lock() = Some(Vec::new());
                hub.devices.lock().push(Device::mapped(
                    name,
                    "gallery".into(),
                    MidiMap::new(name),
                    false,
                    None,
                ));
                app.midi.devices = vec![name.into()];
                app.midi.hub = Some(hub);
                app.midi.rx = Some(rx);
                app.midi.started = true;
                return;
            }
            if shot.is_empty()
                && !std::env::var("PREPDECK_SHOT_PLAYER")
                    .unwrap_or_default()
                    .split(',')
                    .any(|v| v.trim() == "miditest")
            {
                app.midi.started = true;
                return;
            }
        }
        if std::env::var("PREPDECK_MIDI").as_deref() == Ok("off") {
            app.midi.started = true;
            return;
        }
        let midi_ready = midi_server_ready();
        if !midi_ready && !direct_requested(&app.prefs.midi) {
            return;
        }
        start(app, midi_ready);
    }
    if app.midi.midi_keeper_pending && midi_server_ready() {
        app.midi.midi_keeper_pending = false;
        app.midi._keeper = midir::MidiInput::new("recordbox").ok();
    }
    let Some(hub) = app.midi.hub.clone() else {
        return;
    };
    poll_connected(app, &hub, leds);
}

fn poll_connected(app: &mut App, hub: &Arc<Hub>, refresh_lamps: impl FnOnce(&mut App, &Arc<Hub>)) {
    flx_controls::sync_layouts(&app.prefs.pads, hub);
    let _heartbeat = UiPollHeartbeat::start(hub);
    let have = !hub.devices.lock().is_empty();
    let pending = app.midi.rx.as_ref().map(|r| !r.is_empty()).unwrap_or(false);
    if !have && !pending {
        if !app.midi.devices.is_empty() {
            app.midi.devices.clear();
        }
        return;
    }
    absorb_worker_state(app, hub);
    let next = snapshot(app);
    let previous = std::mem::replace(&mut *hub.snap.lock(), next);
    if next.count < previous.count {
        hub.release_hidden_decks(next.count);
    }
    refresh_tempo_pickups(app, hub);
    // The EQ knobs wait for a pick-up when they switch between EQ and STEM ISO.
    for n in 0..app.deck_count().min(4) as usize {
        let iso = app.px.mix[n].stem_iso_on;
        if iso != app.midi.last_iso[n] && app.prefs.midi.takeover_eq_iso {
            hub.start_pickup(n);
        }
        app.midi.last_iso[n] = iso;
    }
    apply_pending(app, hub);
    grid_jog::apply(app, hub);
    flx_controls::finish_scratch(app);
    for n in 0..app.deck_count().min(4) as usize {
        if hub.takeover.lock()[n].take_notice() {
            tempo_status(app, "Move Tempo Slider to the current BPM value.", false);
        }
    }
    finish_double(app);
    for (u, held) in app.midi.tap_held.iter_mut().enumerate() {
        if held.is_some_and(|t| t.elapsed() >= Duration::from_secs(1)) {
            *held = None;
            app.px.fx[u].auto = true;
        }
    }
    if have {
        *hub.snap.lock() = snapshot(app);
        refresh_lamps(app, hub);
    }
}

fn apply_pending(app: &mut App, hub: &Arc<Hub>) {
    // Tests check the rack right after a frame: let the Beat FX switch owner finish the
    // controller presses it was sent first (#117). A real frame never waits for it.
    #[cfg(test)]
    crate::fx::switches::SWITCHES.settle();
    let Some(queue) = app.midi.rx.clone() else {
        return;
    };
    trace::observe_ui_backlog(|| queue.len());
    // Never alongside the hidden-window drain, which keeps the queue's order (#117).
    let _order = hub.ui_queue.lock();
    hub.ui_seen_ms
        .store(hub.born.elapsed().as_millis() as u64, Relaxed);
    hub.ui_wake.drain(&queue, |ev| {
        match ev {
            UiEvent::Mixer => {
                let update = hub.mixer_mirror.lock().pop();
                if let Some(update) = update {
                    update.apply(app, hub);
                }
            }
            UiEvent::Headphones => hub.headphones.lock().mirror(app),
            UiEvent::Ports { removed, paused } => {
                if paused.iter().any(|name| !app.midi.paused_inputs.contains(name)) {
                    app.toast_err(format!("MIDI input paused for controllers with conflicting port names ({}). Disconnect one or give their inputs distinct names.", paused.join(", ")));
                }
                if app.midi.controller.curve_source.as_ref().is_some_and(|name| removed.contains(name)) {
                    app.px.hardware_crossfader = None;
                    app.midi.controller.curve_source = None;
                }
                app.midi.paused_inputs = paused;
                app.midi.devices = hub.devices.lock().iter().map(|d| d.name.clone()).collect();
                crate::ui_midi::devices_changed(app, &removed);
            }
            UiEvent::Learn { device, input_epoch, msg } => {
                // Keep a same-name hotplug from replacing the selected device while its
                // physical input is being committed to the map.
                let _scan = hub.paused_input_names.lock();
                if let Some(d) = device.upgrade().filter(|d| d.learning_at(input_epoch)) {
                    crate::ui_midi::learn_message(app, &d.name, msg);
                }
            }
            UiEvent::Control { device, tag, deck, val, fast_done, seq, rx3, expires, transport_origin, capture_at } => {
                if !deferred_transport_expired(expires, Instant::now())
                    && transport_origin.as_ref().is_none_or(TransportOrigin::current)
                {
                    if let Some(f) = registry().get(tag) {
                        app.midi.handled += 1;
                        apply_event(app, hub, &device, f, deck, val, fast_done, seq, rx3.as_ref(), capture_at.as_ref(), true, transport_origin.as_ref());
                    }
                }
                hub.ui_transport_ack.fetch_max(seq, std::sync::atomic::Ordering::Release);
            }
        }
    });
}

/// The newest controller message the interface has handled, for the Beat FX settings it
/// publishes: a worker LEVEL ride after it still plays on top of them (#117).
pub(crate) fn handled_message(app: &App) -> crate::audio::live_fx_controls::Handled {
    app.midi.hub.as_ref().map_or_else(Default::default, |hub| {
        crate::audio::live_fx_controls::Handled {
            hub: hub.id,
            seq: hub
                .ui_transport_ack
                .load(std::sync::atomic::Ordering::Acquire),
        }
    })
}

/// Publish software tempo targets before changing the engine or replaying fast controls.
pub(crate) fn before_push(app: &mut App) {
    if let Some(hub) = app.midi.hub.clone() {
        absorb_worker_state(app, &hub);
        refresh_tempo_pickups(app, &hub);
    }
}

/// `absorb_worker_state` for the deck control publisher, before it reads MASTER.
pub(crate) fn take_worker_changes(app: &mut App) {
    if let Some(hub) = app.midi.hub.clone() {
        absorb_worker_state(app, &hub);
    }
}

/// Take over the interface state that controller presses changed on the worker (#117):
/// loop points, the loop size, a stopped deck's cue point, BEAT SYNC and MASTER. This runs
/// before the interface publishes deck controls or snapshots its decks, so a window frame
/// never puts back a value a press replaced. Each change is taken over once, and never onto
/// a deck that has loaded another track since.
fn absorb_worker_state(app: &mut App, hub: &Hub) {
    let mark = app.midi.worker_seq;
    let state = {
        let worker = hub.worker.lock();
        if worker.newest() <= mark {
            return;
        }
        worker.clone()
    };
    let fresh = |seq: u64| seq > mark;
    for n in 0..app.deck_count().min(4) {
        let changes = &state.decks[usize::from(n)];
        if !changes.belongs_to(app.deck_of(n).audio.as_ref()) {
            continue;
        }
        let d = app.deck_of_mut(n);
        if let Some((loops, _)) = changes.loops.filter(|c| fresh(c.1)) {
            d.loop_in = loops.loop_in;
            d.last_loop = loops.last_loop;
            d.x.loop_adjust = loops.adjust;
        }
        if let Some((cue, _)) = changes.cue_point.filter(|c| fresh(c.1)) {
            d.cue_point = cue;
        }
        if let Some(((on, tempo_adj), _)) = changes.sync.filter(|c| fresh(c.1)) {
            // As `toggle_beat_sync`: a new SYNC starts on rekordbox's own rate and on the beat.
            d.x.beat_sync = on;
            d.x.tempo_adj = tempo_adj;
            d.x.dk.sync_rate = None;
            d.x.dk.beat_lost = false;
            d.x.dk.out_of_range = false;
            app.prefs.deck.player_sync[usize::from(n)] = on;
        }
    }
    if let Some(((size, save), _)) = state.loop_beats.filter(|c| fresh(c.1)) {
        if size != app.prefs.loop_beats {
            app.prefs.loop_beats = size;
            if save {
                app.save_prefs();
            }
        }
    }
    if let Some((master, _)) = state.master.filter(|c| fresh(c.1)) {
        app.px.master = master;
        app.px.sampler.master = false;
    }
    let mut pages = false;
    for (n, page) in state.pages.iter().enumerate() {
        if let Some((page, _)) = page.filter(|c| fresh(c.1)) {
            pages |= app.prefs.pads.beat_jump_page[n] != page;
            app.prefs.pads.beat_jump_page[n] = page;
        }
    }
    if pages {
        app.save_prefs();
    }
    app.midi.worker_seq = state.newest();
}

/// Latest accepted hardware positions the UI has yet to mirror.
#[derive(Default)]
pub(crate) struct PendingDeckControls {
    pub(crate) cue_gain: Option<f32>,
    pub(crate) channel_fader: Option<f32>,
    pub(crate) trim: Option<f32>,
    pub(crate) eq: [Option<f32>; 3],
    pub(crate) crossfader: Option<f32>,
    pub(crate) tempo: Option<f32>,
    pub(crate) cfx_color: Option<f32>,
}

impl MidiState {
    /// The newest tempo a controller's fader gave deck `n` that the interface has yet to
    /// mirror (#117: followers take it at once).
    pub(crate) fn pending_tempo(&self, n: u8) -> Option<f32> {
        let hub = self.hub.as_ref()?;
        let pending = hub.overlay.lock();
        pending
            .iter()
            .rev()
            .find(|entry| entry.deck == n && entry.param == Param::Tempo)
            .map(|entry| entry.value)
    }

    pub(crate) fn with_pending_deck_controls(
        &self,
        n: u8,
        performance: bool,
        stem_iso_on: bool,
        publish: impl FnOnce(PendingDeckControls),
    ) {
        let mut controls = PendingDeckControls::default();
        let Some(hub) = self.hub.as_ref() else {
            publish(controls);
            return;
        };
        // Keep the worker from overtaking the snapshot while the UI waits for the deck.
        let pending = hub.overlay.lock();
        let headphones = hub.headphones.lock();
        if performance {
            controls.cue_gain = headphones.deck_gain(usize::from(n));
            for entry in pending.iter().rev() {
                let target = match entry.param {
                    Param::CrossFader => &mut controls.crossfader,
                    _ if entry.deck != n => continue,
                    Param::ChFader => &mut controls.channel_fader,
                    Param::Trim => &mut controls.trim,
                    Param::Eq(band) if entry.stem_iso == stem_iso_on => {
                        &mut controls.eq[usize::from(band).min(2)]
                    }
                    Param::Eq(_) => continue,
                    Param::Tempo => &mut controls.tempo,
                    Param::CfxColor => &mut controls.cfx_color,
                };
                target.get_or_insert(entry.value);
            }
        }
        publish(controls);
        drop(headphones);
        drop(pending);
    }
}

/// An out-of-range tempo can remain after sync is released. Select the
/// narrowest reachable range without rescaling the tempo playing on this deck.
fn pickup_range(tempo: f64, range: f64) -> Option<u8> {
    let required = tempo.abs() * 100.0 * 0.99999;
    if required <= range * 100.0 {
        return None;
    }
    crate::player_ext::TEMPO_RANGES
        .iter()
        .position(|r| *r >= required)
        .map(|idx| ((idx + 3) % 4) as u8)
}

fn tempo_status(app: &mut App, text: &str, error: bool) {
    if let Some(t) = app.toasts.iter_mut().rev().find(|t| t.text == text) {
        t.until = Instant::now() + Duration::from_secs(if error { 8 } else { 5 });
    } else if error {
        app.toast_err(text);
    } else {
        app.toast(text);
    }
}

/// The app's deck for a mapping's deck number.
fn deck_of(app: &App, deck: u8) -> Option<u8> {
    let n = if deck == 0 { app.px.active } else { deck - 1 };
    (n < app.deck_count()).then_some(n)
}

/// BrowseBasicView groups rapid track-list turns into whole row steps. Compute the final
/// selection once so one packet never rebuilds the tree or selects a track repeatedly.
fn browse_step(app: &mut App, value: i32, encoder: bool) {
    if value == 0 {
        if encoder {
            crate::prefs_ext::focus_browser_tree(app, false);
        }
        return;
    }
    if app.dialogs.ext.focus_tree {
        crate::prefs_ext::tree_step(app, value.clamp(-50, 50));
        return;
    }
    if app.list_dirty {
        app.rebuild_list();
    }
    if app.list.is_empty() {
        return;
    }
    let groups = if encoder {
        match value.unsigned_abs() {
            0..=3 => 1,
            4..=11 => 2,
            12..=23 => 3,
            24..=63 => 8,
            _ => 12,
        }
    } else {
        1
    };
    let step = i64::from(value / groups);
    // The first group establishes the selection at row zero if there was no anchor.
    let next = match app.anchor {
        Some(cur) => cur as i64 + step * i64::from(groups),
        None => step * i64::from(groups - 1),
    }
    .clamp(0, app.list.len() as i64 - 1) as usize;
    select_browse_row(app, next);
}

fn select_browse_row(app: &mut App, row: usize) {
    app.set_anchor(row);
    app.selected.clear();
    app.selected.insert(app.list[row]);
    app.scroll_to_selected = true;
}

fn load_from_browser(app: &mut App, hub: &Hub, device: &str, n: u8, instant_doubles: bool) {
    if app.deck_options.disable_load {
        return;
    }
    let double = instant_doubles
        && hub.device(device).is_some_and(|dev| {
            let mut at = dev.load_at.lock();
            let previous = &mut at[usize::from(n)];
            let hit = previous.is_some_and(|t| t.elapsed() < Duration::from_millis(300));
            *previous = if hit { None } else { Some(Instant::now()) };
            hit
        });
    if double {
        inst_doubles(app, n);
    } else if let Some(id) = controller_controls::selected(app) {
        app.with_deck(n, |a| a.load_track_here(id));
    }
}

fn tree_forward(app: &mut App) -> bool {
    let View::Playlist(id) = app.view else {
        return false;
    };
    let filter = crate::browser_ext::PlaylistTreeFilter::new(app);
    if filter.searching()
        || !app.node(id).is_some_and(|n| n.kind == NodeKind::Folder)
        || !app.expanded.insert(id)
    {
        return false;
    }
    if let Some(first) = filter.first_child(&app.nodes, id) {
        app.set_view(View::Playlist(first));
    }
    true
}

fn tree_back(app: &mut App) {
    let View::Playlist(id) = app.view else { return };
    let Some(node) = app.node(id) else { return };
    let (folder, parent) = (node.kind == NodeKind::Folder, node.parent);
    if folder && app.expanded.remove(&id) {
        return;
    }
    if parent != 0 {
        app.expanded.remove(&parent);
        app.set_view(View::Playlist(parent));
    }
}

/// Instant Doubles: the track of another deck comes onto this one at the same place.
fn inst_doubles(app: &mut App, n: u8) {
    if app.deck_options.disable_load {
        return;
    }
    let count = app.deck_count();
    let playing = |app: &App, k: u8| app.player.decks[k as usize].lock().playing;
    let src = (0..count)
        .filter(|k| *k != n && app.deck_of(*k).track.is_some())
        .max_by_key(|k| playing(app, *k));
    let Some(src) = src else { return };
    let Some(id) = app.deck_of(src).track else {
        return;
    };
    app.with_deck(n, |a| a.load_track_here(id));
    app.midi.pending_double = Some((n, src));
}

fn finish_double(app: &mut App) {
    let Some((n, src)) = app.midi.pending_double else {
        return;
    };
    if app.deck_of(n).loading.is_some() {
        return;
    }
    app.midi.pending_double = None;
    if app.deck_of(n).audio.is_none() || app.deck_of(n).track != app.deck_of(src).track {
        return;
    }
    let (pos, playing) = {
        let o = app.player.decks[src as usize].lock();
        (o.pos, o.playing)
    };
    let (adj, mt) = (
        app.deck_of(src).x.tempo_adj,
        app.deck_of(src).x.master_tempo,
    );
    let d = app.deck_of_mut(n);
    d.x.tempo_adj = adj;
    d.x.master_tempo = mt;
    {
        let mut s = app.player.decks[n as usize].lock();
        s.pos = pos;
        s.playing = playing && !app.deck_options.disable_play;
    }
    app.push_deck_controls();
}

/// What a mapped message does, on the interface thread. `fast_done`: the worker already did
/// the engine side.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    app: &mut App,
    hub: &Arc<Hub>,
    device: &str,
    f: &Func,
    deck: u8,
    val: Val,
    fast_done: bool,
    seq: u64,
) {
    let origin = if matches!(f.act, Act::Rx3(_)) {
        hub.device(device)
            .as_ref()
            .map(rx3_controls::Origin::capture)
    } else {
        None
    };
    apply_event(
        app,
        hub,
        device,
        f,
        deck,
        val,
        fast_done,
        seq,
        origin.as_ref(),
        None,
        false,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_event(
    app: &mut App,
    hub: &Arc<Hub>,
    device: &str,
    f: &Func,
    deck: u8,
    val: Val,
    fast_done: bool,
    seq: u64,
    rx3: Option<&rx3_controls::Origin>,
    capture_at: Option<&crate::groove::capture::Edge>,
    from_midi: bool,
    _transport_origin: Option<&TransportOrigin>,
) {
    // Also guard queued UI events that crossed a mixer switch.
    if app.prefs.rb.mixer_external && f.internal_mixer_only(val) {
        if fast_done {
            hub.acknowledge_overlay(seq);
        }
        return;
    }
    if let Act::Rx3(action) = f.act {
        if !matches!(val, Val::On(false, _)) && rx3.is_some_and(|source| !source.current()) {
            return;
        }
        if action.handle_report(app, rx3, deck, val) {
            return;
        }
    }
    let press = matches!(val, Val::On(true, _));
    let release = matches!(val, Val::On(false, _));
    let rel = if let Val::Rel(n) = val { n } else { 0 };
    let unit = val.unit();
    // A lever's release belongs to its original deck, even after a layout change
    // hides that deck or the user closes the Groove Circuit panel.
    if release && (1..=4).contains(&deck) {
        let n = usize::from(deck - 1);
        match f.act {
            Act::DrumRelease => {
                app.midi.drum_release[n] = false;
                if !fast_done {
                    crate::groove::midi_hold(
                        n,
                        crate::groove::DrumHold::Release,
                        false,
                        (hub.born, seq),
                    );
                }
                return;
            }
            Act::DrumBeat(beat) => {
                if !fast_done {
                    crate::groove::midi_hold(
                        n,
                        crate::groove::DrumHold::Beat(beat),
                        false,
                        (hub.born, seq),
                    );
                }
                return;
            }
            Act::DrumCaptureLength => {
                app.gc.capture_length_held[n] = false;
                return;
            }
            _ => {}
        }
    }
    if let Act::Controller(action) = f.act {
        if action.reports() {
            action.record(hub, device, deck, val);
            if !app.performance() {
                return;
            }
        }
    }
    // Controllers act in PERFORMANCE mode; browsing works in both.
    if !app.performance() && !routing::browsing(f.act) {
        return;
    }
    // The routing ledger delivers the final release to the deck that owned
    // the press, including a deck parked by a four-to-two layout change.
    let n = if release && routing::momentary(f.act) && (1..=4).contains(&deck) {
        deck - 1
    } else {
        let Some(n) = deck_of(app, deck) else { return };
        n
    };
    let ni = n as usize;
    if press {
        flx_controls::selected(hub, device, n, f.act);
    }
    match f.act {
        Act::Flx(action) => action.apply(app, hub, device, n, val),
        Act::Controller(action) => action.apply(app, device, n, val),
        // A bank press the worker applied is only mirrored (`absorb_worker_state`).
        Act::Performance(_) if fast_done && beat_jump_page_action(f.act) => {}
        Act::Performance(action) => {
            action.apply(app, hub, n, val, device);
            if press && beat_jump_page_action(f.act) {
                hub.snap.lock().decks[ni].beat_jump_page = app.prefs.pads.beat_jump_page[ni];
            }
        }
        Act::Keyboard(action) => {
            if !from_midi
                || !press
                || !matches!(action, keyboard::Action::Pad(_))
                || seq >= app.midi.keyboard_pressed_since[ni]
            {
                action.apply(app, n, val, device);
            }
        }
        Act::Opus(action) => action.apply(app, n, val),
        Act::NumarkFx(action) => action.apply(app, n, val),
        Act::Rx3(action) => action.apply(app, hub, rx3, n, val, fast_done),
        Act::PlayPause => {
            if press {
                if fast_done {
                    app.with_deck(n, |a| {
                        a.deck.cue_preview = false;
                        if a.playing() {
                            a.sync_align();
                        }
                    });
                } else {
                    hub.play_pause(ni);
                    app.with_deck(n, |a| {
                        if a.playing() {
                            a.sync_align()
                        }
                    });
                }
            }
        }
        Act::DeckStop => {
            if press {
                if !fast_done {
                    hub.stop_deck(ni);
                }
                app.with_deck(n, |a| {
                    a.deck.cue_preview = false;
                    a.deck.hot_preview = None;
                    a.search(0);
                });
            }
        }
        Act::Cue => {
            if (press || release) && (fast_done || hub.cue(ni, press)) {
                return;
            }
            if press {
                // The deck stands away from the cue point: the cue point is set here.
                app.with_deck(n, |a| {
                    if a.deck.audio.is_some() && !a.playing() {
                        let q = a.quantized(a.pos());
                        a.deck.cue_point = q;
                        a.seek(q);
                    }
                });
            }
        }
        Act::HotCue(slot) => {
            if (press || release) && !fast_done && !hub.hot_cue(ni, slot as usize, press) && press {
                // An empty slot: the hot cue (or the running loop) is stored there.
                app.with_deck(n, |a| a.hot_cue_down(slot as i32));
            } else if press {
                // (The loop a hot loop started is the deck's last loop.)
                if let Some(c) = app
                    .deck_of(n)
                    .cues
                    .iter()
                    .find(|c| c.kind == CueKind::Hot && c.slot == slot as i32)
                    .cloned()
                {
                    if app.prefs.rb.smart_cue && app.deck_of(n).audio.is_some() {
                        app.deck_of_mut(n).cue_point = c.start;
                    }
                    if let Some(e) = c.end.filter(|e| *e > c.start) {
                        app.deck_of_mut(n).last_loop = Some((c.start, e));
                    }
                }
            }
        }
        Act::HotCueDelete(slot) => {
            if press {
                app.with_deck(n, |a| {
                    if let Some(id) = a
                        .deck
                        .cues
                        .iter()
                        .find(|c| c.kind == CueKind::Hot && c.slot == slot as i32)
                        .map(|c| c.id)
                    {
                        a.delete_cue(id);
                    }
                });
            }
        }
        Act::TrackStart => {
            if press {
                app.with_deck(n, |a| a.seek(0.0));
            }
        }
        Act::Track(dir) => {
            if press {
                app.with_deck(n, |a| {
                    if dir > 0 {
                        a.load_adjacent(1)
                    } else {
                        a.previous_track()
                    }
                });
            }
        }
        Act::Search(dir) => {
            if press {
                app.with_deck(n, |a| a.search(dir));
            } else if release {
                app.with_deck(n, |a| {
                    if a.searching() == dir {
                        a.search(0)
                    }
                });
            }
        }
        Act::Needle => {
            let (step, held) = match val {
                Val::Needle { step, held } => (step, held),
                // Commands injected without a physical controller still honour Needle Lock.
                _ => match val.needle_step() {
                    Some(step) => (step, false),
                    None => return,
                },
            };
            let lock = app.prefs.midi.needle_lock;
            app.with_deck(n, |a| a.needle_at_step(step, lock, held));
        }
        Act::Slip => {
            if press {
                app.with_deck(n, |a| a.toggle_slip());
            }
        }
        Act::Quantize => {
            if press {
                app.with_deck(n, |a| a.prefs.quantize = !a.prefs.quantize);
                app.save_prefs();
            }
        }
        Act::HerculesScratch => {
            if press {
                let enabled = !hub.vinyl[..2].iter().all(|state| state.load(Relaxed));
                for state in &hub.vinyl[..2] {
                    state.store(enabled, Relaxed);
                }
            }
        }
        Act::QuantizeAll => {
            if press {
                let on = !app.prefs.quantize;
                app.prefs.quantize = on;
                app.px.parked_quantize = [on; 4];
                app.save_prefs();
            }
        }
        Act::TimeModeAll if press => {
            let mode = u8::from(app.prefs.deck.player_time_mode[ni] == 0);
            app.prefs.deck.player_time_mode.fill(mode);
            app.save_prefs();
        }
        Act::AutoCueAll if press => {
            let on = !crate::prefs_bridge::auto_cue_on(app, n);
            app.prefs.rb.auto_cue_deck.fill(on);
            app.save_prefs();
            app.toast(if on { "AUTO CUE ON" } else { "AUTO CUE OFF" });
        }
        Act::TimeModeAll | Act::AutoCueAll => {}
        Act::MasterTempo => {
            if press {
                app.with_deck(n, |a| a.toggle_master_tempo());
            }
        }
        Act::Tempo => {
            let Some(raw) = val.position14() else { return };
            // A custom non-Fast mapping has waited for this frame. A different
            // physical fader or a software reset can have taken its place meanwhile.
            if !fast_done && seq != 0 && seq < hub.routing.lock().tempo_since[ni] {
                return;
            }
            let target = TempoTarget::read(app, n);
            let adj = if fast_done {
                // The engine can already have received the next controller event. Mirror
                // exactly this event, unless a newer software edit invalidated its value.
                hub.pending_param(n, Param::Tempo, seq)
                    .map(|entry| f64::from(entry.value))
            } else {
                hub.tempo_slider(ni, raw)
            };
            if let Some(adj) = adj.filter(|_| !target.follower) {
                app.deck_of_mut(n).x.tempo_adj = adj;
                if let Some(t) = &mut app.midi.tempo_targets[ni] {
                    t.tempo = adj;
                }
                if !fast_done {
                    app.push_deck_controls();
                }
            }
            hub.acknowledge_overlay(seq);
            if target.loaded && target.follower {
                tempo_status(app, "Invalid operation. In Sync mode, Tempo Slider is only available for Master Deck.", true);
            } else if target.loaded && hub.takeover_state(ni).state != 5 {
                if let Some(range) = pickup_range(target.tempo, target.range) {
                    app.deck_of_mut(n).x.tempo_range = range;
                    app.push_deck_controls();
                    hub.takeover.lock()[ni].take_notice();
                    tempo_status(
                        app,
                        "Tempo Range has been changed. Move Tempo Slider to the current BPM value.",
                        false,
                    );
                }
            }
        }
        Act::TempoRange => {
            if press {
                app.with_deck(n, |a| a.tempo_range_next());
            }
        }
        Act::TempoReset => {
            if press {
                app.with_deck(n, |a| a.tempo_reset());
            }
        }
        Act::TempoLed(_) => {}
        // The worker applied these with the interface's own result and the decks have taken
        // its changes over (`absorb_worker_state`). Only messages remain (#117).
        Act::Sync => {
            if press && fast_done {
                let d = app.deck_of(n);
                if d.x.beat_sync && n != app.px.master && d.track.is_some() && d.beats.len() < 2 {
                    app.toast_err(
                        "Beat Sync is unavailable. The track has no beat grid information.",
                    );
                }
            } else if press {
                app.with_deck(n, |a| a.toggle_beat_sync());
            }
        }
        Act::Master => {
            if press && !fast_done {
                app.with_deck(n, |a| a.set_master());
            }
        }
        Act::TapBpm => {
            if press {
                app.with_deck(n, |a| a.grid_tap());
            }
        }
        Act::PitchBend(dir) => {
            if press {
                app.with_deck(n, |a| a.pitch_bend(dir));
            } else if release {
                app.with_deck(n, |a| a.pitch_bend(0));
            }
        }
        Act::AutoLoop | Act::Loop4 => {
            if press && !fast_done {
                app.with_deck(n, |a| {
                    if a.loop_active().is_some() {
                        a.loop_exit();
                    } else {
                        let b = if f.act == Act::Loop4 {
                            4.0
                        } else {
                            crate::prefs_bridge::auto_beat_loop_beats(&a.prefs)
                        };
                        a.auto_loop(b);
                    }
                });
            }
        }
        Act::CdjFourBeatOrCut => {
            if press && !fast_done {
                app.with_deck(n, |a| {
                    if a.loop_active().is_some() {
                        a.resize_loop(0.5);
                    } else {
                        a.auto_loop(4.0);
                    }
                });
            }
        }
        Act::LoopResize(x) => {
            if press && !fast_done {
                app.with_deck(n, |a| a.resize_loop(x));
            }
        }
        Act::LoopSize => {
            if rel != 0 && !fast_done {
                app.with_deck(n, |a| a.resize_loop(if rel > 0 { 2.0 } else { 0.5 }));
            }
        }
        Act::LoopIn => {
            if press && !fast_done {
                app.with_deck(n, |a| a.loop_in_pressed());
            }
        }
        Act::LoopOut => {
            if press && !fast_done {
                app.with_deck(n, |a| a.loop_out_pressed());
            }
        }
        Act::Reloop => {
            if press && !fast_done {
                app.with_deck(n, |a| a.exit_reloop());
            }
        }
        Act::ReTrigger => {
            if press && !fast_done {
                app.with_deck(n, |a| match a.loop_active() {
                    Some((s, _)) => a.seek(s),
                    None => a.reloop(),
                });
            }
        }
        Act::BeatLoop(beats) => {
            if press && !fast_done {
                app.with_deck(n, |a| beat_loop(a, beats));
            }
        }
        Act::BeatLoopPad(i) => {
            if press && !fast_done {
                let beats = crate::player_ext::LOOP_SIZES[(i as usize).min(15)];
                app.with_deck(n, |a| beat_loop(a, beats));
            }
        }
        Act::GridHalfDouble(double) => {
            if press {
                app.with_deck(n, |a| a.grid_double_half(double));
            }
        }
        Act::KeyShift(dir) => {
            if press {
                app.with_deck(n, |a| a.key_shift_step(dir));
            }
        }
        Act::KeySync => {
            if press {
                app.with_deck(n, |a| a.toggle_key_sync());
            }
        }
        Act::KeyReset => {
            if press {
                app.with_deck(n, |a| a.key_reset());
            }
        }
        Act::StemSolo => {
            if press {
                app.prefs.stem_solo = !app.prefs.stem_solo;
                app.save_prefs();
            }
        }
        Act::PadMode(m) => {
            if press {
                app.with_deck(n, |a| a.switch_pad_mode_code(m));
            }
        }
        Act::MemoryStep(dir) => {
            if press {
                app.with_deck(n, |a| a.memory_jump(dir));
            }
        }
        Act::MemorySet => {
            if press {
                app.with_deck(n, |a| a.memory_set());
            }
        }
        Act::MemoryDelete => {
            if press {
                app.with_deck(n, |a| a.memory_delete_current());
            }
        }
        Act::BeatJumpFixed(beats) => {
            if press && !fast_done {
                app.with_deck(n, |a| a.beat_jump(beats));
            }
        }
        Act::BeatJumpPad(i) => {
            if press && !fast_done {
                let id = crate::pads::jump_page_first(app.prefs.pads.beat_jump_page[ni]) + i;
                if id < 24 {
                    app.with_deck(n, |a| a.pad_beat_jump(id));
                }
            }
        }
        Act::BeatJumpPage(dir) => {
            if press && !fast_done {
                let page = app.prefs.pads.beat_jump_page[ni];
                let page = crate::pads::jump_page_step(page, dir > 0, false);
                app.prefs.pads.beat_jump_page[ni] = page;
                hub.snap.lock().decks[ni].beat_jump_page = page;
                app.save_prefs();
            }
        }
        Act::DrumSwap(row) => {
            if press && app.groove_visible() && !app.deck_options.disable_play {
                let bank = usize::from(app.gc.set.decks[ni].bank.min(1));
                let slot = bank * crate::groove::ROWS + usize::from(row);
                if crate::groove::capture::target(
                    app.gc.capture_on,
                    n,
                    app.prefs.groove.midi_capture_across_decks,
                ) {
                    // This writes a capture. A refused capture must not toggle playback.
                    if !app.deck_options.disable_load {
                        app.groove_capture(ni, slot);
                    }
                } else {
                    // Another deck can be armed; its source never writes into this slot.
                    app.groove_slot_play(ni, slot);
                }
            }
        }
        Act::DrumCapture => {
            if press
                && app.groove_visible()
                && !app.deck_options.disable_load
                && !app.deck_options.disable_play
            {
                let deck = capture_at.map_or(n, |edge| edge.deck);
                app.groove_capture_toggle_at(deck, capture_at);
            }
        }
        Act::DrumBank(bank) => {
            if press && app.groove_visible() && !app.deck_options.disable_play {
                app.groove_set_bank(ni, bank);
            }
        }
        Act::DrumMulti(multi) => {
            if press && app.groove_visible() && !app.deck_options.disable_play {
                app.groove_set_multi(ni, multi);
            }
        }
        Act::DrumBeat(beat) => {
            if press && !fast_done && app.groove_visible() && !app.deck_options.disable_play {
                app.groove_midi_press(ni, crate::groove::DrumHold::Beat(beat), (hub.born, seq));
            }
        }
        Act::DrumCaptureLength => {
            if press
                && app.groove_visible()
                && !app.deck_options.disable_play
                && !app.deck_options.disable_load
            {
                app.groove_capture_length_next();
                app.gc.capture_length_held[ni] = true;
            }
        }
        Act::DrumCaptureLengthStep => {
            if rel != 0
                && app.groove_visible()
                && !app.deck_options.disable_play
                && !app.deck_options.disable_load
            {
                app.groove_capture_length_step(rel.signum());
            }
        }
        Act::DrumReleaseSelect => {
            if press && app.groove_visible() && !app.deck_options.disable_play {
                let next = (app.gc.set.decks[ni].fx_type.min(2) + 1)
                    % crate::groove::RFX_NAMES.len() as u8;
                app.groove_select_fx(ni, next);
            }
        }
        Act::DrumRelease => {
            if press && app.groove_visible() && !app.deck_options.disable_play {
                app.midi.drum_release[ni] = true;
                if !fast_done {
                    app.groove_midi_press(ni, crate::groove::DrumHold::Release, (hub.born, seq));
                }
            }
        }
        Act::DrumGain => {
            if app.groove_visible() {
                if let Some(p) = unit {
                    app.groove_set_deck_gain(ni, p * 100.0);
                }
            }
        }
        Act::StemPart(src) => {
            if press && !fast_done {
                #[cfg(feature = "x1-usb")]
                if _transport_origin
                    .and_then(|origin| origin.device.upgrade())
                    .is_some_and(|dev| x1_usb::is_device(&dev))
                {
                    app.with_deck(n, |a| {
                        if a.deck.track.is_some() {
                            crate::prefs_ext::stem_part_click_mode(a, &[src as usize], false);
                        }
                    });
                    return;
                }
                // (With three parts shown, INST stands for INST and BASS, as on screen.)
                let srcs: Vec<usize> = if app.prefs.stem_parts == 3 && src == 2 {
                    vec![2, 1]
                } else {
                    vec![src as usize]
                };
                app.with_deck(n, |a| {
                    if a.deck.track.is_some() {
                        crate::prefs_ext::stem_part_click(a, &srcs);
                    }
                });
            }
        }
        Act::StemFx(row) => {
            if press {
                let r = (row as usize).min(3);
                // The FLX10 has three FX buttons even when the software shows
                // four parts. INST owns bass too. A learned Bass button, the UI
                // and other controllers can still change it independently.
                let grouped = r == 1
                    && f.name == "FXPartSelectInst"
                    && hub
                        .device(device)
                        .is_some_and(|dev| dev.feedback == feedback::Codec::Flx10);
                if grouped {
                    let next =
                        !(app.px.stem_fx[1] && (app.prefs.stem_parts == 3 || app.px.stem_fx[2]));
                    app.px.stem_fx[1..=2].fill(next);
                } else {
                    app.px.stem_fx[r] = !app.px.stem_fx[r];
                }
            }
        }
        Act::FxLevel(u, s) => {
            if let Some(p) = unit {
                // (In the mode the sound has: a controller's FX MODE may have reached the
                // switch owner ahead of this frame, #117.)
                let single = crate::ui_fx::switch_view(app)[u as usize % 2].params.single;
                let fx = &mut app.px.fx[u as usize % 2];
                if single {
                    if s == 0 {
                        fx.params.one.level = p;
                    }
                } else {
                    fx.params.slots[s as usize % 3].level = p;
                }
            }
        }
        // (The worker sends these to the Beat FX switch owner when it can, #117; the interface
        // then only mirrors the owner's state and must not apply the press again.)
        Act::FxOn(u, s) => {
            if press && !fast_done {
                let fx = &mut app.px.fx[u as usize % 2];
                let mut core = fx.core();
                core.toggle(s, from_midi);
                fx.store(&core);
            }
        }
        Act::FxSelect(u, s, dir) => {
            // (A Rotary row steps the list by its direction, one effect per message.)
            let dir = if rel != 0 { rel.signum() } else { dir };
            if (press || rel != 0) && !fast_done {
                let fx = &mut app.px.fx[u as usize % 2];
                let mut core = fx.core();
                core.select(s, dir);
                fx.store(&core);
            }
        }
        Act::FxBeat(u, s, dir) => {
            if press && !fast_done {
                fx_beat(&mut app.px.fx[u as usize % 2], Some(s as usize), dir);
            }
        }
        // (The worker sends these to the switch owner too when it can, #117: one code path,
        // `FxCore::unit_beat_step` and `unit_beat_at`.)
        Act::FxUnitBeat(u, dir) => {
            if press && !fast_done {
                let unit = usize::from(u) % 2;
                let target = app.midi.fx_beat_targets[unit].map(|slot| slot as u8);
                let fx = &mut app.px.fx[unit];
                let mut core = fx.core();
                core.unit_beat_step(target, dir);
                fx.store(&core);
            }
        }
        Act::FxUnitBeatRot(u) => {
            if !fast_done && (rel != 0 || unit.is_some()) {
                let fx_unit = usize::from(u) % 2;
                let target = app.midi.fx_beat_targets[fx_unit].map(|slot| slot as u8);
                let fx = &mut app.px.fx[fx_unit];
                let mut core = fx.core();
                match unit.filter(|_| rel == 0) {
                    Some(p) => core.unit_beat_at(target, p),
                    None => core.unit_beat_step(target, rel.signum()),
                }
                fx.store(&core);
            }
        }
        // (Also sent to the switch owner by the worker when it can, #117.)
        Act::FxMode(u) => {
            if press && !fast_done {
                let fx = &mut app.px.fx[u as usize % 2];
                let mut core = fx.core();
                core.toggle_mode();
                fx.store(&core);
            }
        }
        Act::FxAuto(u) => {
            if press {
                app.px.fx[u as usize % 2].auto = true;
            }
        }
        Act::FxTap(u) => {
            if press {
                let now = app.ctx.input(|i| i.time);
                let fx = &mut app.px.fx[u as usize % 2];
                fx.auto = false;
                if let Some(bpm) = fx.tap.tap(now) {
                    fx.tap_bpm = bpm;
                }
            }
        }
        Act::FxReleaseType(u) => {
            if rel != 0 {
                let fx = &mut app.px.fx[u as usize % 2];
                fx.release_kind = (fx.release_kind as i32 + rel.signum()).rem_euclid(3) as u8;
            }
        }
        Act::FxReleaseBeat(u, dir) => {
            if press {
                let fx = &mut app.px.fx[u as usize % 2];
                let k = fx.release_kind as usize % 3;
                fx.release_idx[k] = (fx.release_idx[k] as i32 + dir)
                    .clamp(0, crate::fx::RELEASE_BEATS.len() as i32 - 1)
                    as usize;
            }
        }
        Act::FxReleaseOn(u) => {
            if press || release {
                let fx = &mut app.px.fx[u as usize % 2];
                let k = fx.release_kind as usize % 3;
                fx.params.release = press.then_some((
                    k as u8,
                    crate::fx::RELEASE_BEATS
                        [fx.release_idx[k].min(crate::fx::RELEASE_BEATS.len() - 1)],
                ));
                if from_midi {
                    fx.hardware_release = fx.params.release;
                }
            }
        }
        Act::FxSelectTarget(target) => {
            if press {
                app.px.fx[0].params.assign = std::array::from_fn(|i| i == usize::from(target));
            }
        }
        Act::FxAssign(u, ch) => {
            if press {
                fx_assign_toggle(&mut app.px.fx[u as usize % 2].params.assign, ch as usize);
            }
        }
        Act::CfxColor(ch) => {
            if let Some(p) = unit {
                app.px.fxx.hardware_color[ch as usize] = from_midi && p != 0.5;
                app.px.fxx.touch_colour(usize::from(ch));
                if ch as usize == crate::fx::SAMPLER {
                    app.px.sampler.cfx_color = p;
                } else {
                    app.px.cfx_color[(ch as usize).min(4)] = p;
                }
            }
            // The deck already plays this position (#117); stop overriding the mirror.
            if fast_done {
                hub.acknowledge_overlay(seq);
            }
        }
        Act::CfxSelect(dir) => {
            if press {
                app.px.fxx.cfx_bypassed = false;
                let list: Vec<u8> = crate::cfx::LIST.iter().filter_map(|x| x.1).collect();
                let cur = if app.px.cfx_user { app.px.cfx_kind } else { 0 };
                let i = list.iter().position(|k| *k == cur).unwrap_or(0) as i32;
                let k = list[(i + dir).rem_euclid(list.len() as i32) as usize];
                app.px.cfx_user = true;
                app.px.cfx_kind = k;
                app.px.cfx_param = app.px.fxx.cfx_params[k as usize % 9];
            }
        }
        Act::SamplerPad(pad, velocity) => {
            let Val::On(on, v) = val else { return };
            if !fast_done {
                let pad = pad as usize
                    + if n % 2 == 1 && app.sampler_pads() > 8 {
                        8
                    } else {
                        0
                    };
                if on {
                    let gain = if velocity {
                        crate::sampler_ext::velocity_gain(app.prefs.sampler.velocity_curve, v)
                    } else {
                        1.0
                    };
                    app.sampler_pad_down(pad, gain, false, false);
                } else {
                    app.sampler_pad_up(pad);
                }
            }
        }
        Act::SequenceSamplerPad(_) => {} // handled at MIDI delivery, never by the UI
        Act::SamplerFixedStop(pad) => {
            if press && usize::from(pad) < app.sampler_pads() {
                app.sampler_pad_down(usize::from(pad), 1.0, true, true);
            }
        }
        Act::SamplerPadStop(pad) => {
            if press {
                let pad = pad as usize
                    + if n % 2 == 1 && app.sampler_pads() > 8 {
                        8
                    } else {
                        0
                    };
                app.sampler_pad_down(pad, 1.0, true, false);
            }
        }
        Act::SamplerBank(dir) => {
            if press {
                let b = (app.prefs.sampler.bank as i32 + dir).clamp(0, 3) as u8;
                app.sampler_action(crate::sampler_ext::SmpAct::Bank(b));
            }
        }
        Act::SamplerGain => {
            if let Some(p) = unit {
                app.prefs.sampler.gain = p * 100.0;
            }
        }
        Act::SamplerVolume => {
            if let Some(p) = unit {
                app.prefs.sampler.volume = p * 100.0;
            } else if rel != 0 {
                // (An encoder, as the DDJ-ERGO has: one percent a step; not traced.)
                app.prefs.sampler.volume =
                    (app.prefs.sampler.volume + rel as f32).clamp(0.0, 100.0);
            }
        }
        Act::SamplerCue => {
            if press {
                app.prefs.sampler.cue = !app.prefs.sampler.cue;
            }
        }
        Act::Smp(a) => {
            if press {
                let a = match a {
                    crate::sampler_ext::SmpAct::SeqLoad(_) => {
                        crate::sampler_ext::SmpAct::SeqLoad(n)
                    }
                    a => a,
                };
                app.sampler_action(a);
            }
        }
        Act::SeqCall(slot, stop) => {
            if press {
                app.sampler_seq_call(slot as usize, stop);
            }
        }
        Act::Trim => {
            let value = if fast_done {
                hub.pending_param(n, Param::Trim, seq)
                    .map(|entry| entry.value)
            } else {
                unit
            };
            if let Some(p) = value {
                app.px.mix[ni].trim = p;
            }
            hub.acknowledge_overlay(seq);
        }
        Act::Eq(b) => {
            if let Some(p) = unit {
                let b = (b as usize).min(2);
                let param = Param::Eq(b as u8);
                let stem_iso = if fast_done {
                    // An accepted event keeps the knob meaning it had when the worker applied it.
                    hub.pending_param(n, param, seq).map(|entry| entry.stem_iso)
                } else {
                    let snap = *hub.snap.lock();
                    hub.set_param(ni, param, p, &snap)
                        .then_some(snap.decks[ni].stem_iso_on)
                };
                if let Some(stem_iso) = stem_iso {
                    let m = &mut app.px.mix[ni];
                    if stem_iso {
                        m.stem_iso[b] = p
                    } else {
                        m.eq[b] = p
                    }
                }
            }
            hub.acknowledge_overlay(seq);
        }
        Act::StemIsoKnob(i) => {
            if let Some(p) = unit {
                app.px.mix[ni].stem_iso[(i as usize).min(2)] = p;
            }
        }
        Act::HeadCue => {
            if press {
                app.px.mix[ni].cue = !app.px.mix[ni].cue;
            }
        }
        Act::ChFader => {
            let value = if fast_done {
                hub.pending_param(n, Param::ChFader, seq)
                    .map(|entry| entry.value)
            } else {
                unit
            };
            if let Some(p) = value {
                app.px.mix[ni].fader = p;
                // A turn between this acknowledgement and the next frame must
                // start at the position we just mirrored.
                #[cfg(feature = "x1-usb")]
                {
                    hub.snap.lock().decks[ni].channel_fader = p;
                }
            }
            hub.acknowledge_overlay(seq);
        }
        Act::HpMix => {
            if let Some(p) = unit {
                app.px.hp_mix = p;
            }
        }
        Act::HpLevel => {
            if let Some(p) = unit {
                app.px.hp_level = p;
            }
        }
        Act::CrossFader => {
            let value = if fast_done {
                hub.pending_param(n, Param::CrossFader, seq)
                    .map(|entry| entry.value)
            } else {
                unit
            };
            if let Some(p) = value {
                app.px.crossfader = p;
            }
            hub.acknowledge_overlay(seq);
        }
        Act::XfAssign(side) => {
            if press {
                app.px.mix[ni].assign = side;
            }
        }
        Act::MasterLevel => {
            if let (Some(p), false) = (unit, fast_done) {
                app.set_master_volume(p);
            }
        }
        Act::StemIso => {
            if press {
                app.px.mix[ni].stem_iso_on = !app.px.mix[ni].stem_iso_on;
            }
        }
        Act::Browse => {
            if let Val::Rel(value) = val {
                browse_step(app, value, true);
            }
        }
        Act::BrowseRefresh => {
            if press {
                app.rebuild_list();
            }
        }
        Act::BrowseStep(d) => {
            if press {
                browse_step(app, d, false);
            }
        }
        Act::Forward => {
            if press && !(app.dialogs.ext.focus_tree && tree_forward(app)) {
                crate::prefs_ext::focus_browser_tree(app, false);
            }
        }
        Act::Back => {
            if press {
                if app.dialogs.ext.focus_tree {
                    tree_back(app);
                }
                crate::prefs_ext::focus_browser_tree(app, true);
            }
        }
        Act::Area => {
            if press {
                crate::prefs_ext::focus_browser_tree(app, !app.dialogs.ext.focus_tree);
            }
        }
        Act::TagList => {
            if press {
                if app.list_dirty {
                    app.rebuild_list();
                }
                if let Some(id) = app.anchor_id.filter(|id| app.list.contains(id)) {
                    app.tag_list_add(&[id]);
                }
            }
        }
        Act::Related => {
            if press {
                let v = if app.view == View::Related {
                    View::Collection
                } else {
                    View::Related
                };
                app.set_view(v);
            }
        }
        Act::Sort(col) => {
            if press {
                if app.prefs.sort_col == col {
                    app.prefs.sort_asc = !app.prefs.sort_asc;
                } else {
                    app.prefs.sort_col = col;
                    app.prefs.sort_asc = true;
                }
                app.list_dirty = true;
                app.save_prefs();
            }
        }
        Act::Load => {
            if press {
                // These controllers use a second LOAD press on the same deck for Instant Doubles.
                let double = matches!(
                    crate::midi_csv::imported_model(device),
                    Some("DDJ-400" | "DDJ-FLX4" | "XDJ-RR" | "XDJ-RX2")
                ) || matches!(
                    crate::midi_csv::trial_profile(device),
                    Some(
                        crate::midi_csv::TrialProfile::Grv6
                            | crate::midi_csv::TrialProfile::OpusQuad
                    )
                );
                load_from_browser(app, hub, device, n, double);
            }
        }
        Act::InstDoubles => {
            if press {
                inst_doubles(app, n);
            }
        }
        Act::Panel(p) => {
            if press {
                match p {
                    0 => app.prefs.perf_fx = !app.prefs.perf_fx,
                    1 => app.prefs.perf_sampler = !app.prefs.perf_sampler,
                    _ => {
                        crate::ui_perf_layouts::toggle_mixer(app);
                        return;
                    }
                }
                app.save_prefs();
            }
        }
        Act::Zoom => {
            if rel != 0 && app.performance() {
                crate::ui_perf_layouts::zoom_step(app, rel.saturating_neg());
            }
        }
        Act::Shift => {
            if press || release {
                hub.shift[ni].store(press, Relaxed);
            }
        }
        // The jog is the worker's alone; so are the grid buttons that hold it (`grid_jog`).
        Act::Jog(_) | Act::JogSearch | Act::JogSeek | Act::JogTouch | Act::GridJog(_) => {}
        Act::LoopMoveRot => {
            if rel != 0 {
                app.with_deck(n, |a| a.loop_move(rel.signum()));
            }
        }
        Act::PanelStep(dir) => {
            if press {
                panel_step(app, dir);
            }
        }
        Act::BrowseView => {
            if press && app.performance() {
                if app.prefs.perf_lay.browse {
                    app.prefs.perf_lay.browse = false;
                    app.poll_decks();
                    app.save_prefs();
                } else {
                    crate::ui_perf_layouts::set_row(app, 4);
                }
            }
        }
        Act::CallStep(dir) => {
            if press {
                app.with_deck(n, |a| {
                    if a.loop_active().is_some() {
                        a.resize_loop(if dir > 0 { 2.0 } else { 0.5 });
                    } else {
                        a.memory_jump(dir);
                    }
                });
            }
        }
        Act::VinylAdjust(which) => {
            if let Some(p) = unit {
                vinyl_adjust(app, ni % 2, which, (p * 16383.0).round() as i32);
            }
        }
        Act::FxTapLong(u) => {
            let u = u as usize % 2;
            if press {
                let now = app.ctx.input(|i| i.time);
                let fx = &mut app.px.fx[u];
                fx.auto = false;
                if let Some(bpm) = fx.tap.tap(now) {
                    fx.tap_bpm = bpm;
                }
                app.midi.tap_held[u] = Some(Instant::now());
                app.ctx.request_repaint_after(Duration::from_secs(1));
            } else if release {
                app.midi.tap_held[u] = None;
            }
        }
        // (Also sent to the switch owner by the worker when it can, #117.)
        Act::FxSelectKind(u, sl, i) => {
            if press && !fast_done {
                let fx = &mut app.px.fx[u as usize % 2];
                let mut core = fx.core();
                core.select_kind(sl, i);
                fx.store(&core);
            }
        }
        Act::XfAssignKnob => {
            if let Some(p) = unit {
                app.px.mix[ni].assign = if p < 0.25 {
                    1
                } else if p > 0.75 {
                    2
                } else {
                    0
                };
            }
        }
        Act::CfxCenter(ch) => {
            if press {
                app.px.fxx.hardware_color[ch as usize] = false;
                app.px.cfx_color[(ch as usize).min(4)] = 0.5;
            }
        }
        Act::FxAssignState(u, ch) => {
            if matches!(val, Val::On(false, 0) | Val::On(true, 127)) {
                fx_assign_set(
                    &mut app.px.fx[u as usize % 2].params.assign,
                    ch as usize,
                    press,
                );
            }
        }
        Act::FxAssignHold(u, ch) => {
            if press || release {
                fx_assign_set(
                    &mut app.px.fx[u as usize % 2].params.assign,
                    ch as usize,
                    press,
                );
            }
        }
        Act::Stub(s) => stub(app, hub, s, n, val),
    }
}

/// PanelSelect Next / Back (`MainComponent::eventOnChanged`, PanelForward / PanelBack): the
/// panels in rekordbox's order FX, SAMPLER, MIXER, REC (VIDEO is not in recordbox), then
/// none; the one after (or before) the last one showing is shown alone. Panels the layout
/// does not have are left as they are and passed over.
fn panel_step(app: &mut App, dir: i32) {
    use crate::ui_perf_layouts::{mixer_shown, panel_enabled};
    // (Tile numbers of `panel_enabled`: 0 FX, 2 Sampler, 3 Mixer, 4 Rec.)
    let tiles = [0usize, 2, 3, 4];
    let on = [
        app.prefs.perf_fx,
        app.prefs.perf_sampler,
        mixer_shown(app),
        app.prefs.rec.panel,
    ];
    let enabled: [bool; 4] = std::array::from_fn(|i| panel_enabled(app, tiles[i]));
    let pick = panel_next(on, enabled, dir);
    let want = |i: usize| pick == Some(i);
    if enabled[0] {
        app.prefs.perf_fx = want(0);
    }
    if enabled[1] {
        app.prefs.perf_sampler = want(1);
    }
    if enabled[2] && mixer_shown(app) != want(2) {
        crate::ui_perf_layouts::toggle_mixer(app);
    }
    if enabled[3] {
        app.prefs.rec.panel = want(3);
    }
    app.save_prefs();
}

/// The panel PanelForward (`dir` 1) or PanelBack (-1) shows next, of FX, SAMPLER, MIXER,
/// REC (None: none). The current one is the last one lit.
pub fn panel_next(on: [bool; 4], enabled: [bool; 4], dir: i32) -> Option<usize> {
    let cur = (0..4).rev().find(|i| on[*i] && enabled[*i]);
    if dir == 0 {
        return cur;
    }
    let mut next: i32 = match (dir > 0, cur) {
        (true, Some(c)) => c as i32 + 1,
        (true, None) => 0,
        (false, Some(c)) => c as i32 - 1,
        (false, None) => 3,
    };
    while (0..4).contains(&next) && !enabled[next as usize] {
        next += dir.signum();
    }
    (0..4).contains(&next).then_some(next as usize)
}

/// The speed table index a Vinyl Speed Adjust knob position (0..16383) gives.
pub fn vinyl_index(v: i32) -> u8 {
    (((v.max(0) as f64) * 0.0155649149) as i32).clamp(0, 255) as u8
}

/// A Vinyl Speed Adjust knob (`UiPlayer::deviceVinylAdjust` 0x102029430): the knob's 14-bit
/// position times 0.0155649149 (0..255) is the speed table index; 0 sets Touch/Brake, 1
/// Release/Start, 2 both. Kept per side, as Preferences keeps them.
fn vinyl_adjust(app: &mut App, side: usize, which: u8, v: i32) {
    let idx = vinyl_index(v);
    let side = side.min(1);
    if which != 1 {
        app.prefs.rb.brake[side] = idx;
        app.prefs.deck.vinyl_brake[side] = idx;
    }
    if which != 0 {
        app.prefs.rb.start[side] = idx;
        app.prefs.deck.vinyl_start[side] = idx;
    }
    app.push_deck_controls();
}

// E1 F6. CH SELECT reports the new position; its release leaves that position selected.
const GRV6_FX_SELECTOR: [(u16, &str, u8); 6] = [
    (0x9410, "FX1SelectTarget.CH1", 0),
    (0x9411, "FX1SelectTarget.CH2", 1),
    (0x9412, "FX1SelectTarget.CH3", 2),
    (0x9413, "FX1SelectTarget.CH4", 3),
    (0x9414, "FX1SelectTarget.MASTER", crate::fx::MASTER as u8),
    (0x9416, "FX1SelectTarget.SAMPLER", crate::fx::SAMPLER as u8),
];

/// An FX assign set to on or off as the on-screen button does it when it is clicked: the
/// master alone, or channels without the master.
pub fn fx_assign_set(a: &mut [bool; crate::fx::CHANNELS], c: usize, on: bool) {
    let c = c.min(crate::fx::CHANNELS - 1);
    if a[c] == on {
        return;
    }
    a[c] = on;
    if on {
        if c == crate::fx::MASTER {
            for (i, d) in a.iter_mut().enumerate() {
                if i != crate::fx::MASTER {
                    *d = false;
                }
            }
        } else {
            a[crate::fx::MASTER] = false;
        }
    }
}

/// A mapped FX assign button: toggle channel `c` through `fx_assign_set`, as the panel and
/// the keyboard do, so Master never stays assigned together with a deck.
pub(crate) fn fx_assign_toggle(a: &mut [bool; crate::fx::CHANNELS], c: usize) {
    let c = c.min(crate::fx::CHANNELS - 1);
    let on = !a[c];
    fx_assign_set(a, c, on);
}

#[cfg(test)]
#[test]
fn mapped_fx_assign_keeps_master_exclusive_of_the_decks() {
    use crate::fx::{CHANNELS, MASTER};
    let mut a = [false; CHANNELS];
    fx_assign_toggle(&mut a, 0);
    fx_assign_toggle(&mut a, 1);
    assert_eq!((a[0], a[1], a[MASTER]), (true, true, false));
    // Master clears every deck...
    fx_assign_toggle(&mut a, MASTER);
    assert!(a[MASTER] && a.iter().enumerate().all(|(i, on)| i == MASTER || !on));
    // ...and a deck clears Master.
    fx_assign_toggle(&mut a, 2);
    assert_eq!((a[2], a[MASTER]), (true, false));
    // A second press only turns the deck off.
    fx_assign_toggle(&mut a, 2);
    assert!(a.iter().all(|on| !on));
    // Out-of-range channels act on the last one, as before.
    fx_assign_toggle(&mut a, 99);
    assert!(a[CHANNELS - 1]);
}

fn beat_loop(a: &mut App, beats: f64) {
    // Shared with the controller worker (#117).
    let current = a.prefs.loop_beats;
    a.prefs.loop_beats =
        a.deck_action(|v, s, mem| crate::deck_actions::beat_loop(v, s, mem, current, beats));
}

/// Beat value one step up or down: of a slot, or of the unit (single mode: its effect; multi
/// mode: all three slots).
fn fx_beat(fx: &mut crate::ui_fx::FxUi, slot: Option<usize>, dir: i32) {
    let mut core = fx.core();
    core.beat_step(slot, dir);
    fx.store(&core);
}

/// The one place where the commands of features built elsewhere arrive.
/// A short per-session log records the most recent control changes.
pub fn stub(app: &mut App, hub: &Arc<Hub>, s: Stub, deck: u8, val: Val) {
    let press = matches!(val, Val::On(true, _));
    let release = matches!(val, Val::On(false, _));
    if !(press || release || val.unit().is_some() || matches!(val, Val::Rel(_))) {
        return;
    }
    let note = |app: &mut App, what: String| {
        app.midi.stub_log.push(what);
        let n = app.midi.stub_log.len();
        if n > 64 {
            app.midi.stub_log.drain(..n - 64);
        }
    };
    match s {
        // Recording: show / hide the REC panel.
        Stub::RecPanel => {
            if press {
                app.rec_toggle_panel();
                note(app, "RecPanel".into());
            }
        }
        // Automix: start / stop.
        Stub::AutoMixStartStop => {
            if press {
                app.automix_start_stop();
                note(app, "AutoMixStartStop".into());
            }
        }
        // MIX POINT LINK: 0 panel, 1 cue select next, 2 back, 3 set, 4 exit, 5 deck select, 6 silent.
        Stub::MixPointLink(cmd) => {
            if press {
                match cmd {
                    0 => app.mpl_toggle_panel(),
                    1 => app.mpl_select_cue(1),
                    2 => app.mpl_select_cue(-1),
                    3 => app.mpl_request_link(),
                    4 => {
                        for d in 0..4 {
                            app.mpl_cancel(d, 3);
                        }
                    }
                    5 => {
                        // Deck select: the deck's playhead becomes the point of the current mode.
                        let t = app.with_deck(deck, |a| a.pos());
                        app.mpl_wave_click(deck as usize, t, false);
                    }
                    _ => app.mpl_toggle_silent(),
                }
                note(app, format!("MixPointLink {cmd} deck {}", deck + 1));
            }
        }
        // PAD FX: pad mode of bank 1 / 2; a pad held; beat value up / down.
        Stub::PadFxMode(bank) => {
            if press {
                app.with_deck(deck, |a| {
                    if a.set_pad_mode(crate::pads::PadMode::PadFx) {
                        let ni = usize::from(deck);
                        let selected = bank.saturating_sub(1).min(1);
                        if a.prefs.fx.padfx.bank[ni] != selected {
                            crate::ui_padfx::stop_deck(a, ni);
                            a.prefs.fx.padfx.bank[ni] = selected;
                            a.save_prefs();
                        }
                    }
                });
                note(app, format!("PadFxMode {bank} deck {}", deck + 1));
            }
        }
        Stub::PadFx(bank, pad) => {
            // (Pads 1..16 of a bank; the second bank's pads follow the first's.)
            let idx = ((bank.max(1) - 1) as u8) * 16 + pad as u8;
            if press {
                app.with_deck(deck, |a| crate::ui_padfx::pad_down(a, deck as usize, idx));
            } else if release {
                app.with_deck(deck, |a| crate::ui_padfx::pad_up(a, deck as usize, idx));
            }
            if press || release {
                note(
                    app,
                    format!(
                        "PadFx {bank} pad {} {} deck {}",
                        pad + 1,
                        if press { "on" } else { "off" },
                        deck + 1
                    ),
                );
            }
        }
        Stub::PadFxBeat(bank, dir) => {
            if press {
                app.with_deck(deck, |a| {
                    crate::ui_padfx::beat_shift(a, deck as usize, dir < 0)
                });
                note(app, format!("PadFxBeat {bank} {dir:+} deck {}", deck + 1));
            }
        }
        // Slicer / Slicer Loop: pad mode, a section pad, shift, roll, length, capture.
        Stub::SlicerMode(lp) => {
            if press {
                app.with_deck(deck, |a| {
                    if a.set_pad_mode(crate::pads::PadMode::Slicer) && a.slicer_now().1 != lp {
                        a.slicer_toggle_loop();
                    }
                });
                note(app, format!("SlicerMode loop={lp} deck {}", deck + 1));
            }
        }
        Stub::SlicerPad(lp, pad) => {
            if press || release {
                app.with_deck(deck, |a| a.slicer_pad(pad as u8, press));
                note(
                    app,
                    format!(
                        "SlicerPad loop={lp} pad {} {} deck {}",
                        pad + 1,
                        if press { "on" } else { "off" },
                        deck + 1
                    ),
                );
            }
        }
        Stub::SlicerShift(lp, dir) | Stub::SlicerRoll(lp, dir) | Stub::SlicerLength(lp, dir) => {
            if press {
                let n = (deck as usize).min(3);
                match s {
                    Stub::SlicerShift(..) => app.with_deck(deck, |a| a.slicer_shift(dir > 0)),
                    Stub::SlicerRoll(..) => {
                        let ri = (app.prefs.pads.slicer_roll[n] as i32 + dir.signum() as i32).max(0)
                            as usize;
                        app.with_deck(deck, |a| a.slicer_set_roll(ri));
                    }
                    _ => {
                        let li = (app.prefs.pads.slicer_length[n] as i32 + dir.signum() as i32)
                            .clamp(0, 3) as usize;
                        app.with_deck(deck, |a| a.slicer_set_length(li));
                    }
                }
                note(app, format!("{s:?} loop={lp} {dir:+} deck {}", deck + 1));
            }
        }
        Stub::SlicerCapture => {
            if press {
                app.with_deck(deck, |a| {
                    a.slicer_capture();
                });
                note(app, format!("SlicerCapture deck {}", deck + 1));
            }
        }
        // Reverse (toggle) and Slip Reverse (while held).
        Stub::Reverse => {
            if press {
                app.with_deck(deck, |a| a.reverse_toggle(false));
                note(app, format!("Reverse deck {}", deck + 1));
            }
        }
        Stub::SlipReverse => {
            if press {
                app.with_deck(deck, |a| a.reverse_toggle(true));
            } else if release {
                app.with_deck(deck, |a| a.reverse_off());
            }
            if press || release {
                note(
                    app,
                    format!(
                        "SlipReverse {} deck {}",
                        if press { "on" } else { "off" },
                        deck + 1
                    ),
                );
            }
        }
        // The DIRECTION lever reports where it is, not a toggle: moving it out of FWD turns
        // reverse on (unless the REVERSE button already did), returning it turns reverse off
        // and drops a reverse still waiting for its quantized beat (#71).
        Stub::Direction(slip) => {
            if press {
                app.with_deck(deck, |a| {
                    if !a.reversed() {
                        a.reverse_toggle(slip);
                    }
                });
            } else if release {
                app.with_deck(deck, |a| {
                    a.wiring.reverse_at[(a.px.active as usize).min(3)] = None;
                    a.reverse_off();
                });
            }
            if press || release {
                note(
                    app,
                    format!(
                        "Direction {} {} deck {}",
                        if slip { "slip reverse" } else { "reverse" },
                        if press { "on" } else { "off" },
                        deck + 1
                    ),
                );
            }
        }
        // Vinyl mode: the jog's switch follows already; the deck's VINYL button should too.
        Stub::Vinyl => {
            if press {
                let v = &hub.vinyl[(deck as usize).min(3)];
                v.store(!v.load(Relaxed), Relaxed);
                note(
                    app,
                    format!(
                        "Vinyl {} deck {}",
                        if v.load(Relaxed) { "on" } else { "off" },
                        deck + 1
                    ),
                );
            }
        }
        // Vinyl Speed Adjust (Touch/Brake) of the left / right decks: 0..1.
        Stub::VinylBrake(side) => {
            if let Some(p) = val.unit() {
                vinyl_adjust(app, side as usize, 0, (p * 16383.0).round() as i32);
                note(app, format!("VinylBrake side {side} {p:.3}"));
            }
        }
        Stub::AutoCue => {
            if press {
                crate::prefs_bridge::toggle_auto_cue(app, deck);
                note(app, format!("AutoCue deck {}", deck + 1));
            }
        }
        // Move the running loop one beat.
        Stub::LoopMove(dir) => {
            if press {
                let moved = app.with_deck(deck, |a| {
                    let had = a.loop_active().is_some();
                    a.loop_move(dir as i32);
                    had
                });
                note(
                    app,
                    format!(
                        "LoopMove {dir:+} deck {} ({})",
                        deck + 1,
                        if moved { "moved" } else { "no loop" }
                    ),
                );
            }
        }
        // The memory loop at the cue point is made an active loop or not (`eventActiveLoop`).
        Stub::ActiveLoop => {
            if press {
                app.with_deck(deck, |a| a.toggle_cue_point_active_loop());
                note(app, format!("ActiveLoop deck {}", deck + 1));
            }
        }
        Stub::SyncRate => {
            if press {
                app.with_deck(deck, |a| a.sync_rate_toggle());
                note(app, format!("SyncRate deck {}", deck + 1));
            }
        }
    }
}

fn drum_slot_lights(
    engine: Option<&crate::groove::Engine>,
    bank: u8,
) -> [Led; crate::groove::ROWS] {
    std::array::from_fn(|row| {
        if engine.is_some_and(|e| e.is_played(row, usize::from(bank.min(1)))) {
            Led::On
        } else {
            Led::Off
        }
    })
}

fn drum_capture_light(armed: Option<u8>, deck: u8) -> Led {
    if armed == Some(deck) {
        Led::On
    } else {
        Led::Off
    }
}

/// The lights of every connected controller, from the app's state.
fn leds(app: &mut App, hub: &Arc<Hub>) {
    let devs: Vec<Arc<Device>> = hub
        .devices
        .lock()
        .iter()
        .filter(|d| d.has_output())
        .cloned()
        .collect();
    if devs.is_empty() {
        return;
    }
    let reg = registry();
    let mut snap = *hub.snap.lock();
    snap.count = app.deck_count();
    snap.active = app.px.active;
    // Capture all feedback together and keep the previous LEDs if the deck is busy.
    struct D {
        loaded: bool,
        looping: bool,
        slip: bool,
        searching: i32,
        reverse: bool,
        stem_on: [bool; 4],
        rx3: rx3_controls::PadInput,
    }
    let mut ds: [Option<D>; 4] = std::array::from_fn(|_| None);
    Hub::send_engine_outputs(&devs, &snap, |n| {
        // Ordinary playback can draw all lamps from one callback sample. Only
        // trust the current track. A stopped deck or a pad that needs exact
        // loop boundaries still gets a nonblocking live read below (#60).
        let recent = crate::audio::DECK_FEEDBACK[n]
            .read(Duration::from_millis(100))
            .filter(|s| {
                s.playing
                    && !s.pad_detail
                    && app
                        .deck_of(n as u8)
                        .audio
                        .as_ref()
                        .is_some_and(|a| Arc::as_ptr(a) as usize == s.audio)
            });
        if let Some(sample) = recent {
            if let Some(copied) = hub.feedback_from_sample(n, &snap, &sample) {
                ds[n] = Some(D {
                    loaded: true,
                    looping: sample.looping,
                    slip: sample.slip_enabled,
                    searching: sample.searching,
                    reverse: sample.reverse,
                    stem_on: sample.stem_on,
                    rx3: Default::default(),
                });
                return Some(hub.engine_feedback(n, copied, &snap));
            }
        }
        // Copy under the deck lock and work out the lamps after releasing it (#60).
        let copied = {
            let state = hub.decks[n].try_lock()?;
            ds[n] = Some(D {
                loaded: state.audio.is_some(),
                looping: state.loop_range.is_some(),
                slip: state.slip,
                searching: if state.search > 0.0 {
                    1
                } else if state.search < 0.0 {
                    -1
                } else {
                    0
                },
                reverse: state.dk.reverse,
                stem_on: state.stem_on,
                rx3: rx3_controls::PadInput::capture(&state),
            });
            hub.locked_feedback(&state, &snap, n)
        };
        Some(hub.engine_feedback(n, copied, &snap))
    });
    let on = |b: bool| if b { Led::On } else { Led::Off };
    // Pad lights from the copied loop and slip state, worked out once per deck after the
    // deck locks are released (#60).
    let rx3_lights: [std::cell::OnceCell<rx3_controls::PadLights>; 4] = Default::default();
    let groove_enabled = app.groove_visible() && !app.deck_options.disable_play;
    // Read each mapped Groove deck once, without waiting on its audio callback.
    let drum_slots: [_; crate::groove::DECKS] = std::array::from_fn(|_| std::cell::OnceCell::new());
    let drum_beats: [_; crate::groove::DECKS] = std::array::from_fn(|_| std::cell::OnceCell::new());
    let (seq_playing, seq_rec, seq_cur) = crate::sampler::SAMPLER
        .try_lock()
        .and_then(|g| {
            g.as_ref()
                .map(|e| (e.seq.playing, e.seq.rec, e.seq.current()))
        })
        .unwrap_or((false, false, 0));
    let hercules_samples = std::cell::OnceCell::new();
    let switches = crate::ui_fx::switch_view(app);
    refresh_feedback(&devs, |dev| {
        let pitch_straight = dev.pitch_straight.unwrap_or_else(|| app.key_scale1());
        let hercules = hercules::Model::from_profile(crate::midi_csv::trial_profile(&dev.name));
        dev.set_named("FX1BeatMultiplier", 0, |_| {
            feedback::grv6_fx_beat(&switches[0].params)
        });
        for (tag, deck) in dev.out_keys() {
            let Some(f) = reg.get(tag) else { continue };
            let Some(n) = deck_of(app, deck) else {
                dev.set_led(tag, deck, Led::Off);
                continue;
            };
            let ni = n as usize;
            let Some(d) = &ds[ni] else { continue };
            let dk = app.deck_of(n);
            let m = app.px.mix[ni];
            let pad_mode = app.px.pad_mode[ni];
            let led = match f.act {
                Act::Flx(action) => match action.led(app, &dev, n) {
                    Some(lit) => lit,
                    None => continue,
                },
                Act::Stub(Stub::PadFxMode(bank)) => on(pad_mode
                    == crate::pads::PadMode::PadFx.code()
                    && app.prefs.fx.padfx.bank[ni].min(1) + 1 == bank),
                Act::Controller(action) if action.shows_state() => on(action.led(app, n)),
                Act::Performance(performance::Action::KeyPad(slot)) => on(keyboard::key_shift_lit(
                    app,
                    n,
                    slot,
                    pitch_straight,
                    d.loaded,
                )),
                Act::Performance(action) => match action.led(app, hub, n, d.loaded) {
                    Some(lit) => on(lit),
                    None => continue,
                },
                Act::Keyboard(action) => action.led(app, n, d.loaded, pitch_straight),
                Act::Opus(opus_controls::Action::DeckSelect) => {
                    on(dev.opus_layers[ni % 2].load(Relaxed) == n + 1)
                }
                Act::Opus(opus_controls::Action::LoopToggle) => on(d.looping),
                // The engine owns transport feedback, including held previews and track end.
                Act::PlayPause | Act::Cue => continue,
                Act::Search(dir) => on(d.searching == dir),
                Act::Slip => on(d.slip),
                Act::Quantize => on(if n == app.px.active {
                    app.prefs.quantize
                } else {
                    app.px.parked_quantize[ni]
                }),
                Act::QuantizeAll => on(app.prefs.quantize),
                Act::HerculesScratch => on(hub.vinyl[..2].iter().all(|state| state.load(Relaxed))),
                Act::MasterTempo => on(dk.x.master_tempo),
                Act::Sync => on(dk.x.beat_sync),
                Act::Master => on(app.px.master == n && !app.sampler_is_master()),
                Act::KeySync => on(dk.x.key_sync),
                Act::TempoLed(dir) => {
                    let (down, up) = hub.takeover_state(ni).leds();
                    on(if dir < 0 { down } else { up })
                }
                Act::AutoLoop | Act::Loop4 | Act::Reloop | Act::LoopIn | Act::LoopOut => {
                    on(d.looping)
                }
                Act::PitchBend(dir) => on(dk.x.bend == dir),
                Act::PadMode(mode) => on(pad_mode == mode),
                Act::Rx3(action) => action.led(
                    app,
                    n,
                    d.loaded,
                    *rx3_lights[ni]
                        .get_or_init(|| rx3_controls::PadLights::from_input(app, n, d.rx3)),
                ),
                Act::HotCue(slot) | Act::HotCueDelete(slot) => match dk
                    .cues
                    .iter()
                    .find(|c| c.kind == CueKind::Hot && c.slot == slot as i32)
                {
                    Some(_) if hercules.is_some() => Led::On,
                    Some(c) => Led::Value(hot_cue_led(
                        c.color,
                        slot as i32,
                        c.end.is_some(),
                        app.prefs.pads.hot_cue_color,
                    )),
                    None => Led::Off,
                },
                Act::BeatJumpPad(_) | Act::BeatLoopPad(_) => on(d.loaded),
                Act::DrumCapture if groove_enabled && !app.deck_options.disable_load => {
                    drum_capture_light(app.gc.capture_on, n)
                }
                Act::DrumCaptureLength => on(groove_enabled
                    && !app.deck_options.disable_load
                    && app.gc.capture_length_held[ni]),
                Act::DrumBank(bank) => on(groove_enabled && app.gc.set.decks[ni].bank == bank),
                Act::DrumMulti(multi) => on(groove_enabled && app.gc.set.decks[ni].multi == multi),
                Act::DrumBeat(beat) if groove_enabled => {
                    let state = drum_beats[ni].get_or_init(|| {
                        crate::groove::ENGINES[ni]
                            .try_lock()
                            .map(|e| e.as_deref().and_then(crate::groove::Engine::beat_fx))
                    });
                    let Some(active) = state else { continue };
                    on(*active == Some(beat))
                }
                Act::DrumSwap(row) if groove_enabled => {
                    let state = drum_slots[ni].get_or_init(|| {
                        crate::groove::ENGINES[ni]
                            .try_lock()
                            .map(|e| drum_slot_lights(e.as_deref(), app.gc.set.decks[ni].bank))
                    });
                    let Some(lights) = state else { continue };
                    lights[usize::from(row)]
                }
                Act::DrumSwap(_) | Act::DrumCapture | Act::DrumBeat(_) => Led::Off,
                #[cfg(feature = "x1-usb")]
                Act::StemPart(_) if !d.loaded && x1_usb::is_device(dev) => Led::Off,
                Act::StemPart(src) => on(d.stem_on[usize::from(src).min(3)]),
                Act::StemFx(1)
                    if dev.feedback == feedback::Codec::Flx10 && f.name == "FXPartSelectInst" =>
                {
                    on(app.px.stem_fx[1] && (app.prefs.stem_parts == 3 || app.px.stem_fx[2]))
                }
                Act::StemFx(row) => on(app.px.stem_fx[(row as usize).min(3)]),
                Act::StemSolo => on(app.prefs.stem_solo),
                // The switch owner's state, which the sound follows (#117).
                Act::FxOn(u, s) => on(fx_switch::fx_on_lit(&switches[u as usize % 2], s)),
                Act::FxMode(u) => on(switches[u as usize % 2].params.single),
                Act::FxAuto(u) => on(app.px.fx[u as usize % 2].auto),
                Act::FxTap(u) => on(!app.px.fx[u as usize % 2].auto),
                Act::FxReleaseOn(u) => on(app.px.fx[u as usize % 2].params.release.is_some()),
                Act::FxAssign(u, ch) => on(app.px.fx[u as usize % 2].params.assign
                    [(ch as usize).min(crate::fx::CHANNELS - 1)]),
                Act::SamplerPad(pad, _) | Act::SamplerPadStop(pad) => {
                    let p = pad as usize
                        + if n % 2 == 1 && app.sampler_pads() > 8 {
                            8
                        } else {
                            0
                        };
                    let bank = usize::from(app.prefs.sampler.bank.min(3));
                    let loaded = app.sampler_loaded(bank * 16 + p);
                    if let Some(model) = hercules {
                        let Some(states) = hercules_samples.get_or_init(|| {
                            crate::sampler::SAMPLER.try_lock().map(|g| {
                                std::array::from_fn::<_, 16, _>(|pad| {
                                    g.as_ref().map_or((false, false), |e| {
                                        (e.slot_state(pad, bank).0, e.slot_pending(pad, bank))
                                    })
                                })
                            })
                        }) else {
                            continue;
                        };
                        model.sampler_led(loaded, states[p])
                    } else {
                        on(loaded)
                    }
                }
                Act::Smp(crate::sampler_ext::SmpAct::Sync) => on(app.prefs.sampler.sync),
                Act::Smp(crate::sampler_ext::SmpAct::Master) => on(app.px.sampler.master),
                Act::Smp(crate::sampler_ext::SmpAct::Quantize) => on(app.prefs.sampler.quantize),
                Act::Smp(crate::sampler_ext::SmpAct::SeqPlay) => on(seq_playing),
                Act::Smp(crate::sampler_ext::SmpAct::SeqRec) => {
                    if seq_rec && seq_playing {
                        Led::On
                    } else if seq_rec {
                        Led::Blink
                    } else {
                        Led::Off
                    }
                }
                Act::SamplerCue => on(app.prefs.sampler.cue),
                Act::SeqCall(slot, _) => on(seq_playing && seq_cur == slot as usize),
                Act::HeadCue => on(m.cue),
                Act::XfAssign(side) => on(m.assign == side),
                Act::StemIso => on(m.stem_iso_on),
                Act::Panel(p) => on(match p {
                    0 => app.prefs.perf_fx,
                    1 => app.prefs.perf_sampler,
                    _ => crate::ui_perf_layouts::mixer_shown(app),
                }),
                Act::Related => on(app.view == View::Related),
                Act::Stub(Stub::Vinyl) => on(hub.vinyl[ni].load(Relaxed)),
                // (Blinking while the deck plays backwards: `deviceUpdateLed` 0x10202a7f4.)
                Act::Stub(Stub::Reverse) => {
                    if d.reverse {
                        Led::Blink
                    } else {
                        Led::Off
                    }
                }
                _ => continue,
            };
            dev.set_led(tag, deck, led);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learn_binds_what_a_controller_sends_and_names_rekordboxs_function() {
        // A button pressed and let go (Note On, then velocity 0), and a 14-bit fader (MSB, LSB).
        let msgs = vec![
            vec![0x90, 0x0B, 0x7F],
            vec![0x90, 0x0B, 0x00],
            vec![0xB0, 0x13, 0x40],
            vec![0xB0, 0x33, 0x00],
        ];
        let rb = MidiMap::load(
            "TEST",
            None,
            Some(b"@file,1,TEST\r\nPlayPause,,Button,,900B,910B,,,,,,,,,Play\r\n"),
        )
        .ok();
        let got = probe_learn("TEST", &msgs, rb.as_ref());
        // The release and the LSB are passed over, as rekordbox's Learn does.
        assert_eq!(
            got.iter().map(|g| g.0).collect::<Vec<_>>(),
            vec![0x900B, 0xB013]
        );
        assert!(got.iter().all(|g| g.1), "both bind");
        assert_eq!(got[0].2, "PlayPause (deck 1)");
        assert_eq!(got[1].2, "-");
    }

    #[test]
    fn hot_cue_pad_lights_take_the_cue_colour_or_the_colour_set() {
        // A cue with a colour: that code.
        assert_eq!(hot_cue_led(42, 0, false, 4), 42);
        // Without one: the slot's colour in the set (COLORFUL A = 43, C = 23; CDJ I = 26).
        assert_eq!(hot_cue_led(0, 0, false, 4), 43);
        assert_eq!(hot_cue_led(0, 2, false, 4), 23);
        assert_eq!(hot_cue_led(0, 8, false, 1), 26);
        // A loop without a colour: rekordbox's loop entry (index 16 of the tables, 36).
        assert_eq!(
            hot_cue_led(0, 3, true, 2),
            crate::model::HOTCUE_LOOP_DEFAULT
        );
        // Codes above 64 are not sent.
        assert_eq!(hot_cue_led(70, 0, false, 4), 0);
    }

    #[test]
    fn registry_names_are_unique_per_tab_and_typed() {
        let r = registry();
        assert!(r.funcs.len() > 300, "{}", r.funcs.len());
        let mut seen = std::collections::HashSet::new();
        for f in &r.funcs {
            assert!(seen.insert(f.name.clone()), "{} twice", f.name);
            if f.tab != Tab::None {
                assert!(!f.display.is_empty(), "{}", f.name);
                assert!((T_BUTTON..=T_JOG_TOUCH).contains(&f.ty));
                // Pad rows are pads; pads of the catalogue are named PAD<n>_ or are stem parts.
                if is_pad_name(&f.name) {
                    assert_eq!(f.ty, T_PAD, "{}", f.name);
                }
            }
        }
        // rekordbox's names for a few of them.
        assert_eq!(r.by_name("TrackNext").unwrap().display, "TrackSearch Next");
        assert_eq!(
            r.by_name("PAD1_HotCue+Shift").unwrap().display,
            "HotCue1 Delete"
        );
        assert_eq!(
            r.by_name("BeatLoop1_64").unwrap().display,
            "AutoBeatLoop 1/64"
        );
        assert_eq!(
            r.by_name("FX2-3SelectBack").unwrap().display,
            "FX2-3 Select Back"
        );
        assert_eq!(
            r.by_name("CrossfaderAssign.Thru").unwrap().act,
            Act::XfAssign(0)
        );
        assert!(
            r.by_name("TempoSlider").unwrap().per_deck
                && !r.by_name("CrossFader").unwrap().per_deck
        );
        // Factory jog and shift rows stay protected; the explicit Recordbox jog rows are separate.
        assert!(!r.learnable("JogScratch") && !r.learnable("Shift") && !r.learnable("Nonsense"));
        assert!(r.learnable("PlayPause") && r.learnable("MixPointLink"));
        assert!([
            "LearnJogCentered",
            "LearnJogSigned",
            "LearnJogSeekCentered",
            "LearnJogSeekSigned",
            "LearnJogTouch"
        ]
        .into_iter()
        .all(|n| r.learnable(n)));
        for name in ["LearnJogSeekCentered", "LearnJogSeekSigned"] {
            assert!(matches!(r.by_name(name).unwrap().act, Act::JogSeek));
        }
        // The tabs that have commands.
        for (tab, name) in TABS {
            let n = r.of_tab(tab).count();
            assert_eq!(
                n == 0,
                matches!(tab, Tab::Video | Tab::Lighting),
                "{name}: {n}"
            );
        }
        // Types and their families.
        assert_eq!(type_choices(T_BUTTON), &[T_BUTTON, T_BUTTON_PAD]);
        assert_eq!(type_choices(T_KNOB14), &[T_KNOB7, T_KNOB14]);
        assert_eq!(type_choices(T_PAD), &[T_PAD]);
        assert_eq!(type_text(T_KNOB14), "Knob/Slider(0h-3FFFh)");
        assert_eq!(kind_of_type(T_KNOB14), Kind::KnobSliderHiRes);
    }

    #[test]
    fn devices_that_need_the_hardware_handshake_are_known() {
        for d in [
            "DDJ-400",
            "DDJ-1000",
            "DDJ-FLX6",
            "DJM-A9",
            "XDJ-XZ (1)",
            "Pioneer DJ XDJ-RX2",
            "PIONEER XDJ-RX",
        ] {
            assert!(needs_auth(d), "{d}");
        }
        for d in [
            "DDJ-FLX4",
            "DDJ-FLX2",
            "DDJ-GRV6",
            "DDJ-REV5",
            "DDJ-FLX10",
            "XDJ-RX3",
            "PIONEER DDJ-SX2",
            "Launchpad Mini",
        ] {
            assert!(!needs_auth(d), "{d}");
        }
    }

    #[test]
    fn browsing_and_closing_midi_learn_preserves_native_updates_and_empty_devices() {
        let temp = tempfile::tempdir().unwrap();
        let native = temp.path().join("native");
        let local = temp.path().join("recordbox");
        std::fs::create_dir(&native).unwrap();
        let contents =
            |code| format!("@file,1,Deck\r\nPlayPause,PlayPause,Button,{code:04X},,,,,,,,,,,\r\n");
        let native_file = native.join("Deck.midi.csv");
        std::fs::write(&native_file, contents(0x9010)).unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (mut hub, _) = Hub::new(decks, local.clone(), true);
        let h = Arc::get_mut(&mut hub).unwrap();
        h.native_user_dirs = vec![native];
        h.factory_dirs.clear();
        for device in ["Deck", "Empty"] {
            let (map, factory) = h.load_map(device);
            h.devices
                .lock()
                .push(Device::mapped(device, device.into(), map, factory, None));
        }
        let mut midi = MidiState {
            hub: Some(hub.clone()),
            ..Default::default()
        };
        midi.win.open = true;
        crate::ui_midi::select_device(&mut midi, "Deck");
        crate::ui_midi::select_device(&mut midi, "Empty");
        crate::ui_midi::close(&mut midi);
        assert!(
            !local.exists(),
            "read-only navigation must never create a delta"
        );
        std::fs::write(native_file, contents(0x9011)).unwrap();
        let updated = hub.load_map("Deck").0;
        assert_eq!(
            updated.live_inputs().map(|i| i.e.code).collect::<Vec<_>>(),
            [0x9011]
        );
    }

    #[test]
    fn rx3_trial_preserves_native_and_intentional_local_overrides_on_reconnect() {
        check_trial_overrides("XDJ-RX3");
    }

    #[test]
    fn grv6_trial_preserves_native_and_intentional_local_overrides_on_reconnect() {
        check_trial_overrides("DDJ-GRV6");
    }

    fn check_trial_overrides(model: &str) {
        let temp = tempfile::tempdir().unwrap();
        let factory_dir = temp.path().join("factory");
        let native_dir = temp.path().join("native");
        let local_dir = temp.path().join("local");
        std::fs::create_dir(&factory_dir).unwrap();
        std::fs::create_dir(&native_dir).unwrap();
        let port = format!("MIDIIN ({model})");
        let name = port.as_str();
        let csv = |code| format!("@file,1,{model}\nPlayPause,,Button,,{code:04X},,,,,,,,,Fast;,\n");
        let filename = format!("{model}.midi.csv");
        let factory_path = factory_dir.join(&filename);
        let native_path = native_dir.join(&filename);
        std::fs::write(&factory_path, csv(0x9010)).unwrap();
        std::fs::write(&native_path, csv(0x9011)).unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (mut hub, _) = Hub::new(decks, local_dir.clone(), true);
        let h = Arc::get_mut(&mut hub).unwrap();
        h.factory_dirs = vec![factory_dir];
        h.native_user_dirs = vec![native_dir];
        let connect = || {
            let (map, source) = hub.load_map_source(name);
            let dev = Device::mapped(
                name,
                name.into(),
                map,
                source.factory.is_some(),
                Some(source),
            );
            hub.devices.lock().push(dev.clone());
            dev
        };
        let native = connect();
        assert!(native.from_rekordbox() && native.factory);
        let summary = native.mapping_summary();
        assert!(summary.contains(&format!("factory {}", factory_path.display())));
        assert!(summary.contains(&format!("AlphaTheta rekordbox {}", native_path.display())));
        assert!(summary.contains("2 input codes"));
        assert_eq!(native.map.lock().live_inputs().count(), 2);
        hub.set_profile_trial(&native, true);
        hub.set_learning(&native, true);
        assert!(!native.learning.load(Relaxed));
        assert!(hub
            .try_edit_mapping(&native, |_| panic!("trial must be read-only"))
            .is_err());
        assert!(hub.save_map(&native).is_err());
        assert!(hub.write_override(name, csv(0x9022).as_bytes()).is_err());
        let mut midi = MidiState {
            hub: Some(hub.clone()),
            ..Default::default()
        };
        crate::ui_midi::select_device(&mut midi, name);
        crate::ui_midi::close(&mut midi);
        assert!(
            native.profile_trial_active(),
            "closing settings keeps the session trial"
        );
        assert!(native
            .mapping_summary()
            .contains("temporary controller profile"));
        hub.set_profile_trial(&native, false);
        assert!(native.from_rekordbox());
        let codes = |d: &Device| {
            d.map
                .lock()
                .live_inputs()
                .map(|i| i.e.code)
                .collect::<Vec<_>>()
        };
        assert_eq!(codes(&native), [0x9010, 0x9011]);
        assert!(!local_dir.exists());
        hub.write_override(name, crate::midi_csv::empty_user_file(name).as_bytes())
            .unwrap();
        let local_path = hub.user_file(name);
        let saved_empty = std::fs::read(&local_path).unwrap();
        hub.devices.lock().clear();
        let reset = connect();
        assert!(!reset.from_rekordbox());
        assert!(reset
            .mapping_summary()
            .contains(&format!("recordbox override {}", local_path.display())));
        assert!(!reset.mapping_summary().contains("AlphaTheta rekordbox"));
        assert_eq!(codes(&reset), [0x9010]);
        hub.set_profile_trial(&reset, true);
        assert!(reset.profile_trial_active());
        hub.devices.lock().clear();
        let reconnected = connect();
        assert!(!reconnected.profile_trial_active());
        assert_eq!(codes(&reconnected), [0x9010]);
        assert_eq!(std::fs::read(local_path).unwrap(), saved_empty);
        assert_eq!(std::fs::read_to_string(factory_path).unwrap(), csv(0x9010));
        assert_eq!(std::fs::read_to_string(native_path).unwrap(), csv(0x9011));
    }

    #[test]
    fn controller_panic_logging_is_bounded_per_device() {
        let first = AtomicU64::new(0);
        let second = AtomicU64::new(0);
        assert!(allow_controller_panic_log(&first, 0));
        assert!(!allow_controller_panic_log(&first, 4_999));
        assert!(allow_controller_panic_log(&second, 4_999));
        assert!(allow_controller_panic_log(&first, 5_000));
    }

    pub(super) fn isolated_performance(test: &str) -> Option<(App, Arc<Hub>)> {
        const CHILD: &str = "RECORDBOX_PERFORMANCE_REPLAY";
        if std::env::var_os(CHILD).is_none() {
            let profile = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, "1")
                .env("PREPDECK_DATA", profile.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return None;
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        app.prefs.app_mode = 1;
        let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), true);
        app.midi.hub = Some(hub.clone());
        app.midi.rx = Some(rx);
        *hub.snap.lock() = snapshot(&app);
        hub.routing.lock().performance = true;
        Some((app, hub))
    }

    fn beat_jump_fixture(test: &str) -> Option<(App, Arc<Hub>, f64)> {
        let (mut app, hub) = isolated_performance(test)?;
        app.prefs.pads.beat_jump_page[0] = 5;
        let audio = tone(6.0);
        let sr = f64::from(audio.sr);
        app.deck.audio = Some(audio.clone());
        app.deck.duration = audio.duration();
        *hub.snap.lock() = snapshot(&app);
        {
            let mut s = hub.decks[0].lock();
            s.audio = Some(audio);
            s.grid = Some(Arc::new(vec![0.0, 0.5, 1.0, 1.6, 2.3, 2.8, 3.6]));
            s.pos = 1.3 * sr;
            s.playing = true;
        }
        Some((app, hub, sr))
    }

    #[test]
    fn master_edits_reach_active_and_parked_decks_without_polling() {
        const TEST: &str =
            "midi::tests::master_edits_reach_active_and_parked_decks_without_polling";
        let Some((mut app, hub)) = isolated_performance(TEST) else {
            return;
        };
        let check = |level, muted| {
            for deck in &hub.decks {
                let state = deck.lock();
                assert_eq!((state.volume, state.muted), (level, muted));
            }
        };
        app.set_master_volume(0.25);
        app.activate_deck(1);
        crate::prefs_ext::run_action(&mut app, crate::prefs_ext::Act::Volume(0.25));
        check(0.5, false);
        app.toggle_mute();
        check(0.5, true);
        let dev = Device::mapped("Test", "port".into(), MidiMap::new("Test"), false, None);
        let mut event = Event {
            entry: 0,
            tag: registry().tag("MasterLevel"),
            deck: 0,
            fast: false,
            val: Val::Abs {
                v: 127,
                lo: 0,
                mid: 64,
                hi: 127,
            },
        };
        hub.dispatch(&mut hub.routing.lock(), &dev, event);
        apply_pending(&mut app, &hub);
        check(1.0, true);
        event.fast = true;
        event.val = Val::Abs {
            v: 0,
            lo: 0,
            mid: 64,
            hi: 127,
        };
        hub.dispatch(&mut hub.routing.lock(), &dev, event);
        check(0.0, true);
        app.toggle_mute();
        check(0.0, false);
        app.midi.hub = None;
        app.set_master_volume(0.75);
        check(0.75, false);
    }

    // A preference write during a page change can use the entire 2 ms UI
    // budget. Simulate subsequent frames, requiring progress on every drain.
    fn drain_jump_replay(app: &mut App, hub: &Arc<Hub>) {
        let queue = app.midi.rx.as_ref().unwrap().clone();
        while !queue.is_empty() {
            let before = queue.len();
            apply_pending(app, hub);
            assert!(queue.len() < before);
        }
    }

    #[test]
    fn xdj_jumps_and_slip_reach_the_playhead_on_a_variable_grid() {
        const TEST: &str = "midi::tests::xdj_jumps_and_slip_reach_the_playhead_on_a_variable_grid";
        let Some((mut app, hub, sr)) = beat_jump_fixture(TEST) else {
            return;
        };
        app.deck.beats = [0.0, 0.5, 1.0, 1.6, 2.3, 2.8, 3.6]
            .into_iter()
            .enumerate()
            .map(|(index, time)| crate::model::Beat {
                time,
                bpm: 120.0,
                beat: 1,
                index,
            })
            .collect();
        // Start halfway through beat 3. A fixed jump keeps that fraction
        // even when the destination beat has a different duration.
        for (model, at_39, at_3a, slip) in [
            ("XDJ-700", 1.3, 1.3, false),
            ("XDJ-1000", 2.55, 4.0, false),
            ("XDJ-1000MK2", 0.75, 1.3, true),
        ] {
            let profile = crate::midi_csv::trial_profile(model).unwrap();
            let map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
            let dev = Device::mapped(model, model.into(), map, true, None);
            for (note, expected) in [(0x39, at_39), (0x3a, at_3a)] {
                hub.decks[0].lock().pos = 1.3 * sr;
                for velocity in [127, 0] {
                    hub.input_message(&dev, [0x90, note, velocity], 1.0, 0, 0);
                    if model == "XDJ-1000" && velocity == 127 {
                        // A dedicated whole-beat jump lands before a UI frame.
                        // Repeated down packets must not cause a second seek.
                        hub.input_message(&dev, [0x90, note, velocity], 1.1, 0, 0);
                        let live = hub.decks[0].lock().pos / sr;
                        assert!(
                            (live - expected).abs() < 1e-9,
                            "{model} {note:02x} before UI at {live}"
                        );
                    }
                    drain_jump_replay(&mut app, &hub);
                    let pos = hub.decks[0].lock().pos / sr;
                    assert!((pos - expected).abs() < 1e-9, "{model} {note:02x} at {pos}");
                    assert_eq!(app.deck.x.slip, slip && note == 0x3a);
                }
            }
        }
    }

    #[test]
    fn beat_jump_replay_moves_the_engine_during_ui_stall_without_duplicate_press_or_ui_replay() {
        const TEST: &str = "midi::tests::beat_jump_replay_moves_the_engine_during_ui_stall_without_duplicate_press_or_ui_replay";
        let Some((mut app, hub, sr)) = beat_jump_fixture(TEST) else {
            return;
        };
        let mut map = MidiMap::new("Test");
        for (name, note) in [("PAD2_BeatJump", 0x12), ("Parameter1Right_BeatJump", 0x13)] {
            let row = crate::midi_csv::Row::new(
                name,
                "",
                Kind::Button,
                [None, Some(0x9000 | note), None, None, None],
                [None; 5],
                crate::midi_csv::Opts {
                    fast: true,
                    ..Default::default()
                },
                "",
            );
            map.add_row(&row, true, false);
        }
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let send = |packet, time| hub.input_message(&dev, packet, time, 0, 0);
        let pos = || hub.decks[0].lock().pos / sr;
        let close =
            |expected: f64| assert!((pos() - expected).abs() < 1e-9, "{} != {expected}", pos());

        send([0x90, 0x12, 127], 1.0);
        close(1.95); // Halfway through the new beat, despite the tempo change.
        send([0x90, 0x12, 127], 2.0);
        close(1.95); // A repeated down packet with no release cannot replay the jump.
        send([0x80, 0x12, 64], 3.0);
        close(1.95);
        send([0x90, 0x12, 127], 4.0);
        close(2.55); // The release re-arms exactly one new jump.
        send([0x90, 0x12, 0], 5.0);
        std::thread::sleep(DEFERRED_TRANSPORT_MAX_AGE + Duration::from_millis(20));
        drain_jump_replay(&mut app, &hub);
        close(2.55);
        assert_eq!(
            app.midi.handled, 4,
            "two genuine presses and two releases, with no duplicate"
        );

        // A page change applies on the worker too (#117 review): the next pad uses the new
        // page at once, and the interface takes the page over at its next frame.
        hub.decks[0].lock().pos = 1.3 * sr;
        app.deck.beats = [0.0, 0.5, 1.0, 1.6, 2.3, 2.8, 3.6]
            .into_iter()
            .enumerate()
            .map(|(index, time)| crate::model::Beat {
                time,
                bpm: 120.0,
                beat: 1,
                index,
            })
            .collect();
        send([0x90, 0x13, 127], 6.0);
        send([0x90, 0x12, 127], 7.0);
        send([0x90, 0x12, 0], 8.0);
        close(2.55);
        drain_jump_replay(&mut app, &hub);
        app.push_deck_controls();
        assert_eq!(app.prefs.pads.beat_jump_page[0], 6);
        close(2.55);
        send([0x90, 0x12, 127], 9.0);
        close(4.0); // The next fast press uses the acknowledged page.
    }

    #[test]
    fn stale_deferred_transport_presses_expire_but_fast_actions_and_releases_do_not() {
        use rx3_controls::Action as Rx3;
        let at = Instant::now();
        for act in [
            Act::AutoLoop,
            Act::LoopIn,
            Act::LoopOut,
            Act::Reloop,
            Act::BeatLoop(4.0),
            Act::BeatJumpPad(0),
            Act::Sync,
            Act::Master,
            Act::KeySync,
            Act::LoopResize(0.5),
            Act::Stub(Stub::LoopMove(1)),
            Act::KeyShift(1),
            Act::KeyReset,
            Act::Performance(performance::Action::KeyPad(1)),
            Act::Performance(performance::Action::Jump(-4)),
            Act::NumarkFx(numark_fx::Action::Paddle),
            Act::NumarkFx(numark_fx::Action::Select(crate::fx::Kind::Echo, false)),
            Act::Rx3(Rx3::Loop(1, 0)),
            Act::Rx3(Rx3::Jump(0, 1)),
            Act::Rx3(Rx3::Gate(0)),
            Act::Rx3(Rx3::Slip(1)),
            Act::Rx3(Rx3::Release(2, false)),
            Act::Rx3(Rx3::Release(6, true)),
            Act::FxOn(0, 1),
            Act::FxSelect(0, 0, 1),
            Act::CfxSelect(-1),
            Act::TapBpm,
            Act::Search(-1),
            Act::PitchBend(1),
            Act::Stub(Stub::Reverse),
            Act::Stub(Stub::SlipReverse),
            Act::FxUnitBeat(0, -1),
            Act::FxTap(0),
            Act::FxTapLong(1),
            Act::FxReleaseBeat(0, 1),
            Act::FxReleaseOn(1),
            Act::Stub(Stub::PadFxBeat(1, 1)),
            Act::Stub(Stub::SlicerShift(true, -1)),
            Act::Stub(Stub::SlicerRoll(false, 1)),
            Act::Stub(Stub::SlicerLength(true, -1)),
            Act::Stub(Stub::PadFx(1, 0)),
            Act::Stub(Stub::SlicerPad(false, 0)),
        ] {
            let press = Val::On(true, 127);
            let release = Val::On(false, 0);
            let deadline = deferred_transport_deadline(act, press, false, || at);
            assert!(!deferred_transport_expired(
                deadline,
                at + Duration::from_millis(499)
            ));
            assert!(deferred_transport_expired(
                deadline,
                at + Duration::from_millis(500)
            ));
            assert_eq!(
                deferred_transport_deadline(act, release, false, || at),
                None
            );
            assert_eq!(deferred_transport_deadline(act, press, true, || at), None);
        }
        assert_eq!(
            deferred_transport_deadline(Act::Cue, Val::On(true, 127), false, || at),
            None
        );
        for act in [
            Act::Stub(Stub::Direction(true)),
            Act::FxAssignState(0, 1),
            Act::FxAssignHold(0, 1),
        ] {
            assert_eq!(
                deferred_transport_deadline(act, Val::On(true, 127), false, || at),
                None
            );
        }
        for act in [
            Act::Tempo,
            Act::FxUnitBeatRot(0),
            Act::CfxColor(0),
            Act::HpLevel,
        ] {
            assert_eq!(
                deferred_transport_deadline(
                    act,
                    Val::Abs {
                        v: 127,
                        lo: 0,
                        mid: 64,
                        hi: 127
                    },
                    false,
                    || at
                ),
                None
            );
        }
    }

    #[test]
    fn stale_loop_and_effect_turns_expire_without_affecting_browser_rotaries() {
        let at = Instant::now();
        for act in [
            Act::LoopSize,
            Act::LoopMoveRot,
            Act::FxSelect(0, 0, 1),
            Act::FxUnitBeatRot(0),
            Act::FxReleaseType(1),
            Act::NumarkFx(numark_fx::Action::Beat),
            Act::Opus(opus_controls::Action::FxTime(0)),
            Act::Opus(opus_controls::Action::FxTime(1)),
        ] {
            for delta in [-1, 1] {
                let turn = Val::Rel(delta);
                let deadline = deferred_transport_deadline(act, turn, false, || at);
                assert_eq!(deadline, Some(at + DEFERRED_TRANSPORT_MAX_AGE));
                assert_eq!(deferred_transport_deadline(act, turn, true, || at), None);
            }
            assert_eq!(
                deferred_transport_deadline(act, Val::Rel(0), false, || at),
                None
            );
        }
        assert_eq!(
            deferred_transport_deadline(Act::Browse, Val::Rel(1), false, || at),
            None
        );
    }

    #[test]
    fn stale_release_fx_cannot_start_or_block_a_fast_deck_jump() {
        const TEST: &str = "midi::tests::stale_release_fx_cannot_start_or_block_a_fast_deck_jump";
        let Some((mut app, hub, sr)) = beat_jump_fixture(TEST) else {
            return;
        };
        let mut map = MidiMap::new("Test");
        for (name, code, column) in [("FX1ReleaseFXOn", 0x9012, 0), ("PAD2_BeatJump", 0x9013, 1)] {
            let mut input = [None; 5];
            input[column] = Some(code);
            let row = crate::midi_csv::Row::new(
                name,
                "",
                Kind::Button,
                input,
                [None; 5],
                crate::midi_csv::Opts {
                    fast: true,
                    ..Default::default()
                },
                "",
            );
            map.add_row(&row, true, false);
        }
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let send = |note, velocity| hub.input_message(&dev, [0x90, note, velocity], 1.0, 0, 0);
        send(0x12, 127);
        // Age the one queued press without sleeping or changing its originating device.
        let queue = app.midi.rx.as_ref().unwrap().clone();
        let mut event = queue.try_recv().unwrap();
        let UiEvent::Control { deck, expires, .. } = &mut event else {
            panic!("expected Release FX")
        };
        assert_eq!(*deck, 0, "the FX unit is shared");
        assert!(expires.is_some());
        *expires = Some(Instant::now());
        hub.deliver_ui(event, wake::Priority::Urgent);
        send(0x13, 127);
        assert!(
            (hub.decks[0].lock().pos / sr - 1.95).abs() < 1e-9,
            "jump is immediate"
        );
        drain_jump_replay(&mut app, &hub);
        assert!(
            app.px.fx[0].params.release.is_none(),
            "the old press must not engage the effect"
        );
        send(0x13, 0);
        send(0x12, 0);
        send(0x12, 127);
        drain_jump_replay(&mut app, &hub);
        assert!(
            app.px.fx[0].params.release.is_some(),
            "a fresh press can engage the effect"
        );
        send(0x12, 0);
        drain_jump_replay(&mut app, &hub);
        assert!(app.px.fx[0].params.release.is_none());
    }

    #[test]
    fn midi_backlog_expires_a_deferred_press_but_consumes_its_release_in_order() {
        const CHILD: &str = "RECORDBOX_MIDI_DRAIN_REPLAY";
        const TEST: &str =
            "midi::tests::midi_backlog_expires_a_deferred_press_but_consumes_its_release_in_order";
        if std::env::var_os(CHILD).is_none() {
            let profile = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(CHILD, "1")
                .env("PREPDECK_DATA", profile.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), true);
        app.midi.rx = Some(rx);
        *hub.snap.lock() = snapshot(&app);
        let sampler_gain = registry().tag("SamplerGain");
        let loop_in = registry().tag("LoopIn");
        assert!(sampler_gain != 0 && loop_in != 0);
        let send = |seq, tag, val, expires| {
            hub.deliver_ui(
                UiEvent::Control {
                    device: "test controller".into(),
                    tag,
                    deck: 1,
                    val,
                    fast_done: false,
                    seq,
                    rx3: None,
                    expires,
                    transport_origin: None,
                    capture_at: None,
                },
                wake::Priority::Urgent,
            );
        };
        let flood = 384;
        for seq in 1..=flood {
            send(
                seq,
                sampler_gain,
                Val::Abs {
                    v: 64,
                    lo: 0,
                    mid: 64,
                    hi: 127,
                },
                None,
            );
        }
        let press = Val::On(true, 127);
        let deadline = deferred_transport_deadline(Act::LoopIn, press, false, || {
            Instant::now() - Duration::from_secs(1)
        });
        assert!(deadline.is_some());
        send(flood + 1, loop_in, press, deadline);
        send(flood + 2, loop_in, Val::On(false, 0), None);

        apply_pending(&mut app, &hub);
        assert!(app.midi.handled > 0 && app.midi.handled < flood);
        assert_eq!(hub.ui_transport_ack.load(Relaxed), app.midi.handled);
        for _ in 0..=flood + 2 {
            if app.midi.rx.as_ref().unwrap().is_empty() {
                break;
            }
            apply_pending(&mut app, &hub);
        }
        assert!(app.midi.rx.as_ref().unwrap().is_empty());
        assert_eq!(
            app.midi.handled,
            flood + 1,
            "release retained but stale press not replayed"
        );
        assert_eq!(
            hub.ui_transport_ack.load(Relaxed),
            flood + 2,
            "even the expired event advances the FIFO acknowledgement"
        );
    }

    #[test]
    fn a_panicking_controller_message_is_contained_and_the_worker_continues() {
        let temp = tempfile::tempdir().unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, temp.path().join("owned"), true);
        let name = "Contained test controller";
        let (map, source) = hub.load_map_source(name);
        let dev = Device::mapped(name, name.into(), map, false, Some(source));
        let before = CONTROLLER_PANICS.load(Relaxed);
        hub.contained(&dev, || panic!("injected controller fault"));
        assert_eq!(
            CONTROLLER_PANICS.load(Relaxed),
            before + 1,
            "counted for the interface's notice"
        );
        // A panic while holding the routing lock releases it; the next message is handled.
        hub.contained(&dev, || {
            let _routing = hub.routing.lock();
            panic!("injected fault under the routing lock");
        });
        assert!(
            hub.routing.try_lock().is_some(),
            "the routing lock is free again"
        );
        let mut handled = false;
        hub.contained(&dev, || handled = true);
        assert!(handled, "the worker keeps handling messages");
        hub.input_message_contained(&dev, [0x90, 0x10, 127], 0.0, 0, 0);
        assert_eq!(CONTROLLER_PANICS.load(Relaxed), before + 2);
    }

    #[test]
    fn a_template_applies_to_one_connection_and_restores_the_mapping() {
        let temp = tempfile::tempdir().unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, temp.path().join("owned"), true);
        let name = "nanoKONTROL2 SLIDER/KNOB";
        let (map, source) = hub.load_map_source(name);
        assert!(
            source.builtin.is_none(),
            "a generic surface is never matched by name"
        );
        let dev = Device::mapped(name, name.into(), map, false, Some(source));
        hub.devices.lock().push(dev.clone());
        let before = dev.map.lock().live_inputs().count();
        let other_name = "MIDI Keyboard";
        let (other_map, other_source) = hub.load_map_source(other_name);
        let other = Device::mapped(
            other_name,
            other_name.into(),
            other_map,
            false,
            Some(other_source),
        );
        hub.devices.lock().push(other.clone());
        let other_before = other.map.lock().live_inputs().count();
        let template = crate::midi_csv::TrialProfile::templates()
            .find(|p| p.model() == "Korg nanoKONTROL2")
            .expect("nanoKONTROL2 template");
        hub.set_session_profile(&dev, Some(template));
        assert!(dev.profile_trial_active());
        assert_eq!(dev.map.lock().live_inputs().count(), 27);
        assert!(!other.profile_trial_active());
        assert_eq!(other.map.lock().live_inputs().count(), other_before);
        assert!(hub.save_map(&dev).is_err(), "a template is read-only");
        hub.set_session_profile(&dev, None);
        assert!(!dev.profile_trial_active());
        assert_eq!(dev.map.lock().live_inputs().count(), before);
        assert!(!temp.path().join("owned").exists());
    }

    #[test]
    fn first_connection_reads_native_mappings_without_writing_and_local_edits_take_precedence() {
        let temp = tempfile::tempdir().unwrap();
        let native = temp.path().join("native");
        let factory = temp.path().join("factory");
        let local = temp.path().join("recordbox");
        std::fs::create_dir(&native).unwrap();
        std::fs::create_dir(&factory).unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (mut hub, _) = Hub::new(decks, local.clone(), true);
        let h = Arc::get_mut(&mut hub).unwrap();
        h.native_user_dirs = vec![native.clone()];
        h.factory_dirs = vec![factory.clone()];
        let port = "Deck";
        let name = "Deck.midi.csv";
        let data =
            |code| format!("@file,1,Deck\r\nPlayPause,PlayPause,Button,{code:04X},,,,,,,,,,,\r\n");
        let original = data(0x9011);
        std::fs::write(native.join(name), &original).unwrap();
        std::fs::write(factory.join(name), data(0x9001)).unwrap();
        let inputs = || {
            h.load_map(port)
                .0
                .live_inputs()
                .map(|e| e.e.code)
                .collect::<Vec<_>>()
        };
        assert_eq!(inputs(), [0x9001, 0x9011]);
        assert!(
            !local.exists(),
            "opening a device must not create a local mapping"
        );
        std::fs::create_dir(&local).unwrap();
        std::fs::write(local.join(name), crate::midi_csv::empty_user_file(port)).unwrap();
        assert_eq!(
            inputs(),
            [0x9001, 0x9011],
            "legacy empty artifact must not hide native edits"
        );
        let edited = data(0x9022);
        h.write_override(port, edited.as_bytes()).unwrap();
        assert_eq!(inputs(), [0x9001, 0x9022]);
        assert!(h.write_override(port, b"invalid").is_err());
        assert!(h.write_override(port, b"@file,1,Wrong").is_err());
        assert!(h.write_override(port, b"@file,1,Deck\nbroken row").is_err());
        assert_eq!(std::fs::read(local.join(name)).unwrap(), edited.as_bytes());
        let expected_export = h.load_map(port).0.save_text();
        assert!(h
            .export_file(port, &native.join(name), expected_export.as_bytes())
            .is_err());
        assert!(h
            .export_file(port, &factory.join(name), expected_export.as_bytes())
            .is_err());
        let exported = temp.path().join("export.csv");
        h.export_file(port, &exported, expected_export.as_bytes())
            .unwrap();
        assert!(h
            .export_file("Wrong", &exported, expected_export.as_bytes())
            .is_err());
        assert!(h
            .export_file(port, &exported, b"@file,1,Deck,Extra\r\n")
            .is_err());
        assert_eq!(std::fs::read(exported).unwrap(), expected_export.as_bytes());
        h.write_override(port, crate::midi_csv::empty_user_file(port).as_bytes())
            .unwrap();
        assert_eq!(
            inputs(),
            [0x9001],
            "explicit reset keeps only factory bindings across reconnects"
        );
        assert_eq!(
            std::fs::read(native.join(name)).unwrap(),
            original.as_bytes()
        );
    }

    #[test]
    fn alsa_reconnect_reads_previous_assignment_and_only_saves_to_stable_file() {
        let temp = tempfile::tempdir().unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (mut hub, _) = Hub::new(decks, temp.path().to_owned(), true);
        let h = Arc::get_mut(&mut hub).unwrap();
        h.factory_dirs.clear();
        h.native_user_dirs.clear();
        let original = "Deck:Deck MIDI 1 24:0";
        let reconnected = "Deck:Deck MIDI 1 42:0";
        let csv = |port, code| {
            format!("@file,1,{port}\r\nPlayPause,PlayPause,Button,{code:04X},,,,,,,,,,,\r\n")
        };
        let old_path = temp.path().join(format!(
            "{}.midi.csv",
            crate::midi_csv::legacy_stem(original)
        ));
        let old_mapping = csv(original, 0x9012);
        std::fs::write(&old_path, &old_mapping).unwrap();
        let codes = |port| {
            h.load_map(port)
                .0
                .live_inputs()
                .map(|i| i.e.code)
                .collect::<Vec<_>>()
        };
        assert_eq!(codes(reconnected), [0x9012]);
        assert!(codes("Deck:Deck MIDI 1 42:1").is_empty());
        assert!(!h.user_file(reconnected).exists());
        h.write_override(reconnected, csv(reconnected, 0x9013).as_bytes())
            .unwrap();
        assert_eq!(codes("Deck:Deck MIDI 1 51:0"), [0x9013]);
        assert_eq!(std::fs::read(old_path).unwrap(), old_mapping.as_bytes());
    }

    #[test]
    fn hires_feedback_keeps_controller_and_low_byte_order_and_resends_after_remap() {
        let csv = b"@file,1,Test\nJogPlayPauseIndicator,Jog,JogIndicatorHiRes,,,,,,,BB00,BB01,,,RO;Max=16383;,\nPlayPause,Play,IndicatorHiRes,,,,,,,B209,B309,,,,\n";
        let map = MidiMap::load("Test", None, Some(csv)).unwrap();
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let angle = |e: &Entry| crate::midi_map::jog_ring14(180, &e.opts);
        dev.set_named("JogPlayPauseIndicator", 1, angle);
        dev.set_named("JogPlayPauseIndicator", 1, angle);
        let mut out = dev.out.lock();
        assert_eq!(out.queue.pop(), Some([0xBB, 0, 63]));
        assert_eq!(out.queue.pop(), Some([0xBB, 0x10, 127]));
        assert_eq!(out.queue.pop(), None);
        drop(out);
        dev.reindex();
        dev.set_named("JogPlayPauseIndicator", 1, angle);
        assert_eq!(dev.out.lock().queue.len(), 2);
        let tag = registry().tag("PlayPause");
        dev.set_led(tag, 1, Led::On);
        let mut out = dev.out.lock();
        let packets: Vec<_> = std::iter::from_fn(|| out.queue.pop()).collect();
        assert_eq!(&packets[2..], &[[0xB2, 9, 127], [0xB2, 0x19, 127]]);
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn link_export_claim_pauses_only_the_selected_feedback_destination() {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, PathBuf::new(), false);
        let key = ports::Endpoint {
            name: "XDJ-RX3".into(),
            id: "out-1".into(),
        };
        let other = ports::Endpoint {
            name: "Other".into(),
            id: "out-2".into(),
        };
        let add = |port: &ports::Endpoint| {
            let device = Device::mapped(
                &port.name,
                port.id.clone(),
                MidiMap::new(&port.name),
                false,
                None,
            );
            device.seed_output(port.clone());
            hub.devices.lock().push(device.clone());
            device
        };
        let rx3 = add(&key);
        let second = add(&other);
        let lease = hub
            .claim_link_output(key.name.clone(), key.id.clone())
            .unwrap();
        assert!(!rx3.has_output());
        assert!(second.has_output());
        assert!(hub.scan_ports.lock().outputs.acquire(&key).is_none());
        drop(lease);
        assert!(hub.scan_ports.lock().outputs.acquire(&key).is_some());
    }

    #[test]
    fn output_replacement_replays_held_buttons_and_current_meters_without_restarting_input() {
        let csv = b"@file,1,Test
Load,Load,Button,,9046,,,,,9046,,,,,
ChannelLevel,ChannelLevel,Indicator,,,,,,,B002,,,,RO;,
";
        let map = MidiMap::load("Test", None, Some(csv)).unwrap();
        let dev = Device::mapped("Test", "input-1".into(), map, false, None);
        let endpoint = |id: &str| ports::Endpoint {
            name: "Test out".into(),
            id: id.into(),
        };
        let drain = || {
            let mut out = dev.out.lock();
            std::iter::from_fn(|| out.queue.pop()).collect::<Vec<_>>()
        };
        dev.seed_output(endpoint("out-1"));
        assert_eq!(drain(), [[0x90, 0x46, 0]]);
        let load = registry().tag("Load");
        dev.set_led(load, 1, Led::On);
        dev.set_named("ChannelLevel", 1, |_| 64);
        assert_eq!(drain().len(), 2);
        dev.output_closed();
        dev.learning.store(true, Relaxed);
        let epoch = dev.input_epoch.load(Relaxed);
        dev.seed_output(endpoint("out-2"));
        assert_eq!(drain(), [[0x90, 0x46, 127]]);
        dev.set_named("ChannelLevel", 1, |_| 64);
        dev.set_named("ChannelLevel", 1, |_| 64);
        assert_eq!(drain(), [[0xB0, 0x02, 64]]);
        assert!(dev.has_output() && dev.learning_at(epoch));
        assert_eq!(dev.input_id, "input-1");
        dev.output_closed();
        dev.clear_button_feedback();
        dev.seed_output(endpoint("out-3"));
        assert_eq!(drain(), [[0x90, 0x46, 0]]);
    }

    #[test]
    fn channel_meter_segments_emit_only_threshold_changes_on_the_mapped_deck() {
        let mut csv = String::from("@file,1,Test\n");
        for segment in 1..=5 {
            csv.push_str(&format!(
                "ChannelLevel.{segment},ChannelLevel,Indicator,,,,,,90{:02X},0,1,,,RO;,\n",
                0x27 + segment
            ));
        }
        csv.push_str("ChannelLevel.5,ChannelLevel,IndicatorHiRes,,,,,,B004,0,1,,,RO;,\n");
        csv.push_str("ChannelLevel,ChannelLevel,Indicator,,,,,,B003,0,1,,,RO;,\n");
        let map = MidiMap::load("Test", None, Some(csv.as_bytes())).unwrap();
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        dev.output_ready.store(true, Relaxed);
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, PathBuf::new(), false);
        hub.devices.lock().push(dev.clone());
        let read = || {
            hub.engine_outputs();
            let mut out = dev.out.lock();
            let mut messages = std::iter::from_fn(|| out.queue.pop()).collect::<Vec<_>>();
            messages.sort_unstable();
            messages
        };
        let idle = read();
        assert_eq!(idle.len(), 16); // Two decks, five lights, a 14-bit light and the whole meter.
        assert!(idle.iter().all(|message| message[2] == 0));
        assert!(read().is_empty());
        for deck in 0..2u8 {
            let note = 0x90 + deck;
            let cc = 0xB0 + deck;
            let state = &hub.decks[usize::from(deck)];
            state.lock().audio = Some(tone(0.01));
            let set = |level: f32| {
                // Use opposite stereo channels so both sides of the peak meter are exercised.
                state.lock().peak = if deck == 0 {
                    [0.0, level]
                } else {
                    [level, 0.0]
                };
            };
            for (segment, threshold) in [10u8, 30, 50, 70, 90].into_iter().enumerate() {
                set((f32::from(threshold) - 0.25) / 100.0);
                assert_eq!(read(), [[cc, 3, threshold - 1]]);
                set(f32::from(threshold) / 100.0);
                let mut expected = vec![[note, 0x28 + segment as u8, 127], [cc, 3, threshold]];
                if threshold == 90 {
                    expected.extend([[cc, 4, 127], [cc, 0x14, 127]]);
                }
                assert_eq!(read(), expected);
                assert!(read().is_empty());
            }
            state.lock().audio = None;
            let cleared = read();
            assert_eq!(cleared.len(), 8);
            assert!(cleared
                .iter()
                .all(|&[status, _, value]| (status == note || status == cc) && value == 0));
        }
        assert!(!output_acts("ChannelLevel.5", Kind::Rotary));
        assert!(!output_acts("ChannelLevel.6", Kind::Indicator));
    }

    #[test]
    fn indicator_cadence_is_per_destination_deck_and_preserves_other_outputs() {
        let mut rows = NamedRows {
            jog_interval: Duration::from_millis(80),
            ..Default::default()
        };
        let now = Instant::now();
        assert!(rows.due(1, now));
        assert!(!rows.due(1, now + Duration::from_millis(79)));
        assert!(rows.due(2, now));
        assert!(rows.due(1, now + Duration::from_millis(80)));
    }

    #[test]
    fn the_new_functions_follow_rekordboxs_rules() {
        // Vinyl Speed Adjust: knob position x 0.0155649149.
        assert_eq!(
            (vinyl_index(0), vinyl_index(8192), vinyl_index(16383)),
            (0, 127, 255)
        );
        // FX assign following a switch: master alone.
        let mut a = [true, false, false, false, false, false];
        fx_assign_set(&mut a, crate::fx::MASTER, true);
        assert_eq!(a, [false, false, false, false, true, false]);
        fx_assign_set(&mut a, 1, true);
        assert_eq!(a, [false, true, false, false, false, false]);
        fx_assign_set(&mut a, 1, false);
        assert_eq!(a, [false; 6]);
        // PanelSelect: FX, SAMPLER, MIXER, REC, none, in turn; back the other way.
        let all = [true; 4];
        assert_eq!(panel_next([false; 4], all, 1), Some(0));
        assert_eq!(panel_next([true, false, false, false], all, 1), Some(1));
        assert_eq!(panel_next([true, true, true, false], all, 1), Some(3));
        assert_eq!(panel_next([false, false, false, true], all, 1), None);
        assert_eq!(panel_next([false; 4], all, -1), Some(3));
        assert_eq!(panel_next([true, false, false, false], all, -1), None);
        // A panel the layout does not have is passed over.
        assert_eq!(
            panel_next([true, false, false, false], [true, false, true, true], 1),
            Some(2)
        );
        // Lights: a button with no state of its own is lit while held; REVERSE blinks.
        assert!(
            echo_led(Act::Load)
                && echo_led(Act::CallStep(1))
                && echo_led(Act::Stub(Stub::SlipReverse))
        );
        assert!(!echo_led(Act::Sync) && act_has_led(Act::Stub(Stub::Reverse)));
    }

    fn tone(secs: f64) -> Arc<crate::audio::Decoded> {
        let n = (44100.0 * secs) as usize;
        Arc::new(crate::audio::Decoded {
            sr: 44100,
            samples: vec![0.0; n * 2],
            raw_frames: n,
            damaged: 0,
            truncated: false,
        })
    }

    #[test]
    fn external_mixer_filters_fast_controls_but_keeps_deck_transport_and_stems() {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _rx) = Hub::new(decks, PathBuf::new(), true);
        let dev = Device::mapped("Test", "port".into(), MidiMap::new("Test"), false, None);
        hub.decks[0].lock().audio = Some(tone(1.0));
        let mut route = hub.routing.lock();
        route.performance = true;
        route.external_mixer = true;
        let event = |name, val| Event {
            entry: 0,
            deck: 1,
            val,
            fast: true,
            tag: registry().tag(name),
        };
        let zero = Val::Abs {
            v: 0,
            lo: 0,
            mid: 64,
            hi: 127,
        };
        for name in [
            "ChannelFader",
            "EQLow",
            "CrossFader",
            "MasterLevel",
            "CFXParameterCH1",
            "RX3XPadBeat",
            "FX1-1Select.ECHO",
        ] {
            assert!(registry().by_name(name).unwrap().internal_mixer_only(zero));
            hub.dispatch(&mut route, &dev, event(name, zero));
        }
        assert!(hub.overlay.lock().is_empty());
        assert_eq!(hub.decks[0].lock().ch_fader, 1.0);
        assert!(!registry()
            .by_name("PartIsolatorInst")
            .unwrap()
            .internal_mixer_only(zero));
        hub.dispatch(&mut route, &dev, event("PlayPause", Val::On(true, 127)));
        assert!(hub.decks[0].lock().playing);
        route.external_mixer = false;
        hub.dispatch(&mut route, &dev, event("ChannelFader", zero));
        assert_eq!(hub.decks[0].lock().ch_fader, 0.0);
    }

    #[test]
    fn learned_seek_moves_by_signed_counts_without_factory_scan_acceleration() {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, PathBuf::new(), true);
        hub.routing.lock().performance = true;
        let mut map = MidiMap::new("Test");
        let centered = crate::midi_csv::Row::new(
            "LearnJogSeekCentered",
            "Seek",
            Kind::JogRotate,
            [None, Some(0xb012), Some(0xb113), None, None],
            [None; 5],
            Default::default(),
            "",
        );
        let signed = crate::midi_csv::Row::new(
            "LearnJogSeekSigned",
            "Seek",
            Kind::JogRotate,
            [None, Some(0xb014), None, None, None],
            [None; 5],
            crate::midi_csv::Opts {
                jog_signed: true,
                ..Default::default()
            },
            "",
        );
        map.add_row(&centered, true, false);
        map.add_row(&signed, true, false);
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let audio = tone(10.0);
        let sr = f64::from(audio.sr);
        let k = dev.jog.lock()[0].jog.k() * sr / 1000.0;
        for (i, deck) in hub.decks[..2].iter().enumerate() {
            let mut s = deck.lock();
            s.audio = Some(audio.clone());
            s.pos = 5.0 * sr;
            s.playing = i == 1;
        }
        let send = |packet, time| hub.input_message(&dev, packet, time, 0, 0);
        send([0xb0, 0x12, 65], 1.0);
        send([0xb0, 0x12, 65], 1.0);
        send([0xb0, 0x12, 63], 2.0);
        send([0xb0, 0x14, 127], 2.0);
        send([0xb0, 0x12, 65], 2.0);
        send([0xb1, 0x13, 62], 2.0);
        let a = hub.decks[0].lock();
        let b = hub.decks[1].lock();
        assert!((a.pos - (5.0 * sr + k)).abs() < 1e-6 && !a.playing && a.tempo == 1.0);
        assert!((b.pos - (5.0 * sr - 2.0 * k)).abs() < 1e-6 && b.playing && b.tempo == 1.0);
    }

    #[test]
    fn controller_hot_cue_uses_grid_and_does_not_require_a_ui_frame() {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, PathBuf::new(), true);
        hub.routing.lock().performance = true;
        let mut map = MidiMap::new("Test");
        let hot = crate::midi_csv::Row::new(
            "PAD1_HotCue",
            "HotCue",
            Kind::Button,
            [None, Some(0x9012), None, None, None],
            [None; 5],
            crate::midi_csv::Opts {
                fast: true,
                ..Default::default()
            },
            "",
        );
        map.add_row(&hot, true, false);
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let audio = tone(6.0);
        let sr = f64::from(audio.sr);
        let reset = |position, slip, reverse| {
            let mut s = hub.decks[0].lock();
            s.audio = Some(audio.clone());
            s.grid = Some(Arc::new(vec![0.0, 0.5, 1.0, 1.6, 2.3, 2.8]));
            s.pos = position * sr;
            s.playing = true;
            s.slip = slip;
            s.slip_pos = None;
            s.slip_hold = false;
            s.dk.reverse = reverse;
            s.dk.warp = None;
        };
        {
            let mut snap = hub.snap.lock();
            snap.decks[0].hot[0] = Some((3.0, None));
            snap.decks[0].hot_quantize = Some((crate::deck::QType::HotCue, 1.0));
            snap.decks[0].smart_cue = true;
        }
        let press = || hub.input_message(&dev, [0x90, 0x12, 127], 0.0, 0, 0);
        let release = || hub.input_message(&dev, [0x90, 0x12, 0], 1.0, 0, 0);
        reset(1.2, false, false);
        press();
        release();
        {
            let s = hub.decks[0].lock();
            assert_eq!(s.pos, 1.2 * sr);
            assert_eq!(s.dk.warp, Some(((1.6 * sr).round(), 3.0 * sr)));
        }
        assert_eq!(hub.snap.lock().decks[0].cue_point, 3.0);
        reset(1.01, false, false);
        press();
        release();
        {
            let s = hub.decks[0].lock();
            assert!(
                (s.pos - 3.01 * sr).abs() < 1e-6,
                "a just-passed beat keeps phase"
            );
            assert!(s.dk.warp.is_none());
        }
        reset(1.2, true, false);
        press();
        {
            let s = hub.decks[0].lock();
            assert!(s.slip_hold && s.dk.warp.is_some());
        }
        release();
        {
            let s = hub.decks[0].lock();
            assert!(
                !s.slip_hold && s.dk.warp.is_none(),
                "short SLIP should not fire a jump after release"
            );
        }
        reset(1.2, false, true);
        press();
        release();
        {
            let s = hub.decks[0].lock();
            assert_eq!(s.pos, 3.0 * sr);
            assert!(
                s.dk.warp.is_none(),
                "reverse retains the UI's immediate behavior"
            );
        }
        reset(1.2, false, false);
        hub.decks[0].lock().grid = None;
        press();
        release();
        assert_eq!(hub.decks[0].lock().pos, 3.0 * sr);
        reset(1.2, false, false);
        press();
        release();
        assert!(hub.decks[0].lock().dk.warp.is_some());
        hub.stop_deck(0);
        assert!(
            hub.decks[0].lock().dk.warp.is_none(),
            "stopping cannot leave a surprise jump armed"
        );

        // The Hot Cue preference supports sub-beat steps (not bars). Check it
        // independently of a window frame on the same nonuniform grid.
        hub.snap.lock().decks[0].hot_quantize = Some((crate::deck::QType::HotCue, 0.5));
        reset(1.2, false, false);
        press();
        release();
        {
            let s = hub.decks[0].lock();
            assert_eq!(s.pos, 1.2 * sr);
            assert_eq!(s.dk.warp, Some(((1.3 * sr).round(), 3.0 * sr)));
        }
    }

    #[test]
    fn disabled_play_still_allows_seeking_to_a_hot_cue() {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _) = Hub::new(decks, PathBuf::new(), false);
        let audio = tone(1.0);
        let sr = audio.sr as f64;
        hub.decks[0].lock().audio = Some(audio);
        hub.snap.lock().decks[0].hot[0] = Some((0.25, None));
        hub.play_pause(0);
        assert!(!hub.decks[0].lock().playing);
        assert!(hub.cue(0, true));
        assert!(!hub.decks[0].lock().playing);
        assert!(hub.hot_cue(0, 0, true));
        let deck = hub.decks[0].lock();
        assert_eq!(deck.pos, sr * 0.25);
        assert!(!deck.playing);
    }

    #[cfg(target_os = "macos")]
    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let t0 = Instant::now();
        while !ok() {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn virtual_controller_mapping(name: &str) -> String {
        // The controller's mapping, as a user file in rekordbox's format.
        format!(
            "@file,1,{name}\r\n\
             MidiOutInterval,MidiOutInterval,Parameter,FFF3,,,,,,,,,,Value=2;,\r\n\
             PlayPause,PlayPause,Button,,900B,910B,,,,900B,910B,,,Fast;Blink=1000;Priority=50;,\r\n\
             Cue,Cue,Button,,900C,910C,,,,900C,910C,,,Fast;Blink=500;Priority=50;,\r\n\
             PAD1_HotCue,PAD1_HotCue,Pad,,9700,9900,,,,9700,9900,,,Fast;,\r\n\
             ChannelFader,ChannelFader,KnobSliderHiRes,,B013,B113,,,,,,,,Fast;,\r\n\
             CrossFader,CrossFader,KnobSlider,B61F,,,,,,,,,,Fast;,\r\n\
             EQLow,EQLow,KnobSlider,,B00F,B10F,,,,,,,,Fast;,\r\n\
             TempoSlider,TempoSlider,KnobSliderHiRes,,B000,B100,,,,,,,,Fast;,\r\n\
             JogPitchBend,JogPitchBend,JogRotate,,B023,B123,,,,,,,,RO;,\r\n\
             Sync,Sync,Button,,9058,9158,,,,9058,9158,,,,\r\n\
             JogPlayPauseIndicatorShort,JogPlayPauseIndicatorShort,JogIndicator,,,,,,,BB00,BB01,,,RO;Min=1;Max=72;Priority=100;,\r\n\
             ChannelLevel,ChannelLevel,Indicator,,,,,,B002,0,1,,,RO;Priority=50;,\r\n"
        )
    }

    /// End to end over CoreMIDI: a virtual controller (a source that sends, a destination
    /// that receives the LEDs) is found by name, its user mapping is loaded, notes and CCs
    /// change the decks and the mixer in the engine without any interface frame, and the
    /// LED messages come back out.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_virtual_controller_plays_a_deck_moves_the_mixer_and_gets_its_leds() {
        use midir::ext::{VirtualInput, VirtualOutput};
        let name = format!("recordbox test ctl {}", std::process::id());
        let dir = std::env::temp_dir().join(format!("recordbox-midi-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{name}.midi.csv")),
            virtual_controller_mapping(&name),
        )
        .unwrap();

        // The virtual controller: its source (what it sends) and its destination (its LEDs).
        let mut ctl_out = match midir::MidiOutput::new("test-controller")
            .map_err(|e| e.to_string())
            .and_then(|o| o.create_virtual(&name).map_err(|e| e.to_string()))
        {
            Ok(port) => port,
            Err(error) => {
                assert!(
                    std::env::var("RECORDBOX_REQUIRE_MIDI_LOOPBACK").as_deref() != Ok("1"),
                    "the required virtual MIDI output could not be opened: {error}"
                );
                eprintln!("virtual MIDI exchange skipped: {error}");
                return;
            }
        };
        let leds: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(vec![]));
        let l2 = leds.clone();
        let _ctl_in = midir::MidiInput::new("test-controller")
            .unwrap()
            .create_virtual(&name, move |_, m, _| l2.lock().push(m.to_vec()), ())
            .unwrap();

        let decks: [Arc<Mutex<PlayState>>; 4] =
            std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        for d in &decks[..2] {
            d.lock().audio = Some(tone(60.0));
        }
        let (hub, rx) = Hub::new(decks.clone(), dir.clone(), true);
        // Only this test's own port: a real controller on the machine (a DDJ-S1 was) is not
        // opened, so nothing is sent to it.
        hub.routing.lock().performance = true;
        hub.snap.lock().perf = true;
        *hub.only.lock() = Some(vec![name.clone()]);
        {
            let mut s = hub.snap.lock();
            s.decks[0].loaded = true;
            s.decks[1].loaded = true;
            s.decks[0].cue_point = 1.0;
            s.decks[0].hot[0] = Some((12.0, None));
            s.decks[0].assign = 1;
            s.decks[1].assign = 2;
        }
        hub.scan(false);
        let dev = hub
            .device(&name)
            .expect("the virtual controller is found by its port name");
        assert!(dev.has_output() && !dev.factory && !dev.needs_auth);
        assert_eq!(dev.interval_ms.load(Relaxed), 2);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Ports { .. })));
        // A second scan does not connect it twice.
        hub.scan(false);
        assert_eq!(
            hub.devices.lock().iter().filter(|d| d.name == name).count(),
            1
        );
        assert_eq!(hub.devices.lock().len(), 1, "no other port was opened");

        // The outputs that follow the engine: deck 1 half a turn in (0.9 s at 33 1/3 rpm =
        // 180 degrees: ring step 1 + 72 * 180 / 360 = 37), its level at 0.5 (50).
        {
            let mut d = decks[0].lock();
            d.pos = 0.9 * 44100.0;
            d.peak = [0.5, 0.4];
        }
        hub.engine_outputs();
        wait("the jog ring and the level meter", || {
            let l = leds.lock();
            l.iter().any(|m| m == &[0xBB, 0x00, 37]) && l.iter().any(|m| m == &[0xB0, 0x02, 50])
        });
        {
            let mut d = decks[0].lock();
            d.pos = 0.0;
            d.peak = [0.0, 0.0];
        }
        // PLAY on deck 1: the engine plays, and the PLAY LED goes on (it was not lit).
        ctl_out.send(&[0x90, 0x0B, 0x7F]).unwrap();
        wait("deck 1 playing", || decks[0].lock().playing);
        ctl_out.send(&[0x90, 0x0B, 0x00]).unwrap();
        wait("the PLAY LED", || {
            leds.lock().iter().any(|m| m == &[0x90, 0x0B, 0x7F])
        });
        // The interface is told, and that the engine side is done.
        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        match ev {
            UiEvent::Control {
                tag,
                deck,
                val,
                fast_done,
                ..
            } => {
                assert_eq!(
                    (
                        registry().get(tag).unwrap().name.as_str(),
                        deck,
                        val,
                        fast_done
                    ),
                    ("PlayPause", 1, Val::On(true, 127), true)
                );
            }
            _ => panic!("not a control event"),
        }
        // CUE while playing: back to the cue point, stopped; its LED lights (on the cue point).
        ctl_out.send(&[0x90, 0x0C, 0x7F]).unwrap();
        wait("deck 1 back on its cue point", || {
            let s = decks[0].lock();
            !s.playing && (s.pos - 44100.0).abs() < 1.0
        });
        wait("the CUE LED", || {
            leds.lock().iter().any(|m| m == &[0x90, 0x0C, 0x7F])
        });
        // The stopped deck's PLAY LED blinks in its 1000 ms cycle: off and on arrive.
        leds.lock().clear();
        wait("PLAY blinking", || {
            let l = leds.lock();
            l.iter().any(|m| m == &[0x90, 0x0B, 0x00]) && l.iter().any(|m| m == &[0x90, 0x0B, 0x7F])
        });
        ctl_out.send(&[0x90, 0x0C, 0x00]).unwrap();
        // Hot cue A held on the stopped deck with Gate Cue on (Preferences > Controller > Deck
        // > HOT CUE): plays from 12 s; released: back there, stopped.
        crate::prefs_bridge::GATE_CUE.store(true, std::sync::atomic::Ordering::Relaxed);
        ctl_out.send(&[0x97, 0x00, 0x7F]).unwrap();
        wait("hot cue A playing", || {
            let s = decks[0].lock();
            s.playing && s.pos >= 12.0 * 44100.0
        });
        assert!(hub.pad_held(0));
        ctl_out.send(&[0x97, 0x00, 0x00]).unwrap();
        wait("hot cue A released", || {
            let s = decks[0].lock();
            !s.playing && (s.pos - 12.0 * 44100.0).abs() < 1.0
        });
        assert!(!hub.pad_held(0));
        // Deck 2's channel fader, 14-bit: half way.
        ctl_out.send(&[0xB1, 0x13, 0x40]).unwrap();
        ctl_out.send(&[0xB1, 0x33, 0x00]).unwrap();
        let half = crate::mixer::channel_fader_gain(0.5, 1);
        wait("deck 2's fader", || {
            (decks[1].lock().ch_fader - half).abs() < 1e-6
        });
        // The crossfader hard to B: deck 1 (side A) is silent, deck 2 at full level.
        ctl_out.send(&[0xB6, 0x1F, 0x7F]).unwrap();
        wait("the crossfader", || {
            decks[0].lock().fader.abs() < 1e-6 && (decks[1].lock().fader - 1.0).abs() < 1e-6
        });
        // EQ LOW of deck 1 fully down.
        ctl_out.send(&[0xB0, 0x0F, 0x00]).unwrap();
        wait("EQ LOW", || decks[0].lock().eq_pos[0] == 0.0);
        // The tempo slider: armed and 6 % off the deck's tempo, it waits; once brought to
        // the deck's tempo it has the deck.
        ctl_out.send(&[0xB0, 0x00, 0x66]).unwrap();
        ctl_out.send(&[0xB0, 0x20, 0x00]).unwrap();
        wait("the takeover to notice", || {
            hub.takeover_state(0).state == 3
        });
        assert_eq!(decks[0].lock().tempo, 1.0);
        ctl_out.send(&[0xB0, 0x00, 0x40]).unwrap();
        ctl_out.send(&[0xB0, 0x20, 0x00]).unwrap();
        wait("the takeover to match", || hub.takeover_state(0).state == 5);
        ctl_out.send(&[0xB0, 0x00, 0x60]).unwrap();
        ctl_out.send(&[0xB0, 0x20, 0x00]).unwrap();
        wait("the tempo", || {
            (decks[0].lock().tempo - (1.0 + 0.10 * 4096.0 / 8191.0)).abs() < 1e-6
        });
        // One +63-count movement crosses this platter's deadband. Observe the
        // bend while sending, even if the runner pauses between MIDI callbacks.
        assert_eq!(
            dev.map
                .lock()
                .input_at(0xB023)
                .map(|e| (e.name.as_str(), e.deck, e.kind)),
            Some(("JogPitchBend", 1, crate::midi_csv::Kind::JogRotate))
        );
        let until = Instant::now() + Duration::from_secs(5);
        let received_before = dev.received.load(Relaxed);
        loop {
            ctl_out.send(&[0xB0, 0x23, 0x7F]).unwrap();
            // Jog packets now stay off the UI queue; observe the actual engine.
            std::thread::sleep(Duration::from_millis(3));
            if decks[0].lock().bend > 0.0 {
                break;
            }
            assert!(
                Instant::now() < until,
                "no positive jog bend, {} MIDI packets received",
                dev.received.load(Relaxed) - received_before
            );
        }
        wait("the bend to end", || decks[0].lock().bend == 0.0);
        // A row without Fast (SYNC) is left to the interface.
        while rx.try_recv().is_ok() {}
        ctl_out.send(&[0x90, 0x58, 0x7F]).unwrap();
        loop {
            match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                UiEvent::Control { tag, fast_done, .. }
                    if registry()
                        .get(tag)
                        .map(|f| f.name == "Sync")
                        .unwrap_or(false) =>
                {
                    assert!(!fast_done);
                    break;
                }
                _ => {}
            }
        }
        // LEDs set from the app's side arrive in priority order, the newest value per code.
        leds.lock().clear();
        let sync = registry().tag("Sync");
        dev.set_led(sync, 1, Led::On);
        dev.set_led(sync, 2, Led::On);
        dev.set_led(sync, 2, Led::Off);
        wait("the SYNC LEDs", || {
            let l = leds.lock();
            l.iter().any(|m| m == &[0x90, 0x58, 0x7F]) && l.iter().any(|m| m == &[0x91, 0x58, 0x00])
        });
        assert!(dev.received.load(Relaxed) >= 18 && dev.sent.load(Relaxed) >= 6);

        // LEARN captures the message without running its previous mapping.
        hub.set_learning(&dev, true);
        while rx.try_recv().is_ok() {}
        ctl_out.send(&[0x90, 0x0B, 0x7F]).unwrap();
        let mut learned = false;
        for _ in 0..4 {
            if let Ok(UiEvent::Learn { msg, .. }) = rx.recv_timeout(Duration::from_secs(2)) {
                assert_eq!(msg, [0x90, 0x0B, 0x7F]);
                learned = true;
                break;
            }
        }
        assert!(learned);
        assert!(!decks[0].lock().playing, "LEARN must not play the deck");

        // Losing only the feedback port must preserve the input, its Learn state and mapping.
        drop(_ctl_in);
        wait("the old feedback destination to close", || {
            hub.scan(false);
            !dev.has_output()
        });
        let replacement_leds = Arc::new(Mutex::new(Vec::new()));
        let sink = replacement_leds.clone();
        let replacement = midir::MidiInput::new("test-controller")
            .unwrap()
            .create_virtual(
                &name,
                move |_, bytes, _| sink.lock().push(bytes.to_vec()),
                (),
            )
            .unwrap();
        wait("the replacement feedback destination", || {
            hub.scan(false);
            dev.has_output()
        });
        assert!(Arc::ptr_eq(&dev, &hub.device(&name).unwrap()));
        assert!(dev.learning.load(Relaxed));
        dev.set_led(sync, 1, Led::On);
        wait("feedback on the new destination", || {
            replacement_leds
                .lock()
                .iter()
                .any(|m| m == &[0x90, 0x58, 127])
        });
        // Unplugged: the device goes at the next scan.
        drop(ctl_out);
        drop(replacement);
        wait("the device to go", || {
            hub.scan(false);
            hub.devices.lock().is_empty()
        });
        assert!(!dev.alive.load(Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
