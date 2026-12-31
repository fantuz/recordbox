//! The FX panel of PERFORMANCE mode: FX1 and FX2, each with its assign buttons, multi mode
//! (three effect slots: name = on/off, list, LEVEL/DEPTH, `<` value `>`) or single mode (one
//! effect with LEVEL/DEPTH, `<` value `>`, two knobs, two buttons and a snapshot), RELEASE FX
//! (press and hold) and the FX tempo (AUTO / TAP); under it the CFX row in single or multi
//! mode. Positions measured on rekordbox 7.2.19 at 1512 pt
//! (`rekordbox-reference/performance/06-fx.jpg`): the row is 52 pt tall, a unit 756 pt wide.
//! That reference shows multi mode and CFX single mode; the single-mode slot and the CFX
//! multi-mode row are laid out here without a reference.
//!
//! The panel's choices are kept between sessions (`FxSaved`, in recordbox's own settings),
//! holding what rekordbox keeps in its FxUnitSettings file.

use crate::app::*;
use crate::audio::live_fx_controls::Knobs;
use crate::fx::live::{Overlay, Route, MAIL};
use crate::fx::switches::{FrameInputs, FxCore, Pending, SWITCHES};
use crate::fx::{self, Kind, LiveDepthLimit, UnitParams};
use crate::theme::*;
use crate::ui_player::{lighten, tip};
use eframe::egui;
use egui::{pos2, vec2, Align2, FontId, Rect, Sense, Stroke, Ui};
use serde::{Deserialize, Serialize};

/// Height of the FX panel: the Beat FX row (52 pt) and the CFX row (26 pt).
pub const FX_H: f32 = 78.0;
/// MERGE FX takes a 24 pt row and the 3 pt gap above it.
pub const MFX_ROW_H: f32 = 27.0;

/// Both performance layouts reserve one trailing point outside the painted panel.
/// Position MERGE from the bottom of the last visible row in every layout.
fn fx_rows_height((beat, color): (bool, bool), merge: bool) -> f32 {
    let base = match (beat, color) {
        (true, true) => FX_H,
        (true, false) => FX_H - 27.0,
        _ => FX_H - 53.0,
    };
    if merge {
        base + MFX_ROW_H
    } else {
        base
    }
}

pub fn fx_h(app: &App) -> f32 {
    fx_rows_height(app.prefs.rb.fx_rows(), app.prefs.fx.mfx.enabled)
}

fn merge_row(panel: Rect) -> Rect {
    Rect::from_min_max(pos2(panel.left(), panel.bottom() - 24.0), panel.max)
}

#[test]
fn merge_fx_has_an_independent_row_and_locks_its_deck_while_on() {
    for (rows, last_bottom) in [
        ((true, true), 77.0),
        ((true, false), 50.0),
        ((false, true), 24.0),
    ] {
        let height = fx_rows_height(rows, false);
        assert_eq!(height, last_bottom + 1.0);
        let panel = Rect::from_min_size(
            pos2(30.0, 17.0),
            vec2(1280.0, fx_rows_height(rows, true) - 1.0),
        );
        let row = merge_row(panel);
        assert_eq!(row.top(), panel.top() + last_bottom + 3.0);
        assert_eq!(row.height(), 24.0);
        assert_eq!(row.bottom(), panel.bottom());
    }
    for four in [true, false] {
        for upper in [true, false] {
            let mut unit = crate::mfx::UnitUi::default();
            assert_eq!(crate::mfx::can_assign(&unit, upper, four), !upper || four);
            unit.on = true;
            assert!(!crate::mfx::can_assign(&unit, upper, four));
            unit.on = false;
            unit.phase_on = true;
            assert!(!crate::mfx::can_assign(&unit, upper, four));
        }
    }
}

#[test]
fn merge_controls_take_pointer_input_in_every_layout_and_keep_the_drop_on_its_deck(
) -> anyhow::Result<()> {
    const TEST: &str =
        "ui_fx::merge_controls_take_pointer_input_in_every_layout_and_keep_the_drop_on_its_deck";
    const PROFILE: &str = "RECORDBOX_MERGE_PANEL_TEST";
    if std::env::var_os(PROFILE).is_none() {
        let dir = tempfile::tempdir()?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", TEST, "--nocapture"])
            .env(PROFILE, dir.path())
            .env("PREPDECK_DATA", dir.path())
            .output()?;
        let stdout = String::from_utf8_lossy(&child.stdout);
        anyhow::ensure!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return Ok(());
    }
    assert_eq!(std::env::var_os(PROFILE), std::env::var_os("PREPDECK_DATA"));
    let ctx = egui::Context::default();
    let mut app = App::open_library(
        &ctx,
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    app.prefs.app_mode = 1;
    app.prefs.fx.mfx.enabled = true;
    app.deck_options.disable_play = false;
    for (layout, width) in [(1, 960.0), (2, 1110.0), (3, 1512.0)] {
        app.prefs.rb.fx_panel_layout = layout;
        let full = Rect::from_min_size(pos2(10.0, 28.0), vec2(width, fx_h(&app) - 1.0));
        let click = |app: &mut App, x: f32| {
            let pos = pos2(full.left() + x * width / 1280.0, full.bottom() - 12.0);
            for press in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width + 20.0, 700.0),
                    )),
                    ..Default::default()
                };
                input.events.push(egui::Event::PointerMoved(pos));
                if let Some(pressed) = press {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    });
                }
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| panel(app, ui, full));
                });
            }
        };
        for u in 0..2 {
            let x = u as f32 * 400.0;
            app.prefs.perf_four = true;
            click(&mut app, x + 93.0);
            assert_eq!(app.prefs.fx.mfx.deck(u), u + 2, "layout {layout}");
            click(&mut app, x + 234.0);
            assert!(app.px.fxx.mfx.units[u].on);
            click(&mut app, x + 73.0);
            assert_eq!(app.prefs.fx.mfx.deck(u), u + 2);
            app.px.fxx.mfx.units[u].phase_on = true;
            app.prefs.perf_four = false;
            click(&mut app, x + 234.0);
            assert!(!app.px.fxx.mfx.units[u].on, "OFF remains available");
            click(&mut app, x + 73.0);
            assert_eq!(
                app.prefs.fx.mfx.deck(u),
                u + 2,
                "release still owns the deck"
            );
            app.px.fxx.mfx.units[u].phase_on = false;
            click(&mut app, x + 234.0);
            assert!(!app.px.fxx.mfx.units[u].on, "cannot start on a parked deck");
            click(&mut app, x + 73.0);
            assert_eq!(app.prefs.fx.mfx.deck(u), u);
        }
    }
    Ok(())
}

const BEAT_H: f32 = 52.0;

/// A single-mode snapshot: knob 1, knob 2, button 1, button 2.
pub type Snap = (f32, f32, bool, bool);

/// One FX unit as the interface holds it.
pub struct FxUi {
    pub params: UnitParams,
    /// Explicit hardware ON commands remain audible when the panel is collapsed.
    /// Slots 0–2 are Multi and slot 3 is Single. These are session state.
    pub(crate) hardware_slots: [bool; 4],
    pub(crate) hardware_release: Option<(u8, f32)>,
    /// RELEASE FX held from the computer keyboard (press to key-up), merged like
    /// `hardware_release` so the next interface frame cannot drop it.
    pub(crate) key_release: Option<(u8, f32)>,
    /// Index into each multi slot's beat table, and single mode's.
    pub idx: [usize; 3],
    pub one_idx: usize,
    /// The beat index each effect was left at (by its place in `fx::INFO`): the three multi
    /// slots, then single mode.
    pub beats: [[u8; 36]; 4],
    /// Single mode's snapshot of each effect.
    pub snaps: [Option<Snap>; 36],
    pub release_kind: u8,
    /// Index into the RELEASE FX beat table, kept per RELEASE FX.
    pub release_idx: [usize; 3],
    /// FX tempo: AUTO (the decks' own) or TAP.
    pub auto: bool,
    pub tap: fx::Tap,
    pub tap_bpm: f32,
}

fn pos(k: Kind) -> usize {
    fx::INFO.iter().position(|i| i.kind == k).unwrap_or(0)
}

impl FxUi {
    pub fn new() -> FxUi {
        let params = UnitParams::new();
        let defaults: [u8; 36] = std::array::from_fn(|i| fx::INFO[i].def as u8);
        let idx = [
            fx::beat_table(params.slots[0].kind).1,
            fx::beat_table(params.slots[1].kind).1,
            fx::beat_table(params.slots[2].kind).1,
        ];
        FxUi {
            params,
            hardware_slots: [false; 4],
            hardware_release: None,
            key_release: None,
            idx,
            one_idx: fx::beat_table(params.one.kind).1,
            beats: [defaults; 4],
            snaps: [None; 36],
            release_kind: 0,
            release_idx: [fx::RELEASE[0].1, fx::RELEASE[1].1, fx::RELEASE[2].1],
            auto: true,
            tap: fx::Tap::new(),
            tap_bpm: 120.0,
        }
    }

    /// Put effect `k` in slot `s` (0..2 = the multi slots, 3 = single mode): switched off,
    /// at the beat value it was left at; single mode takes the effect's snapshot.
    pub fn set_kind(&mut self, s: usize, k: Kind) {
        let mut core = self.core();
        core.set_kind(s, k);
        self.store(&core);
    }

    pub fn set_index(&mut self, s: usize, idx: usize) {
        let mut core = self.core();
        core.set_index(s, idx);
        self.store(&core);
    }

    /// The part the Beat FX switch owner holds (#117).
    pub(crate) fn core(&self) -> FxCore {
        FxCore {
            params: self.params,
            hardware_slots: self.hardware_slots,
            idx: self.idx,
            one_idx: self.one_idx,
            beats: self.beats,
            snaps: self.snaps,
        }
    }

    pub(crate) fn store(&mut self, core: &FxCore) {
        self.params = core.params;
        self.hardware_slots = core.hardware_slots;
        self.idx = core.idx;
        self.one_idx = core.one_idx;
        self.beats = core.beats;
        self.snaps = core.snaps;
    }

    /// Take the owner's switches; LEVEL and the other interface fields stay.
    fn absorb(&mut self, owned: &FxCore) {
        let mut core = self.core();
        core.merge(owned, crate::fx::switches::ALL);
        self.store(&core);
    }

    /// Settings sent to the audio graph. Hidden GUI-only slots and their
    /// channel assignments must stay bypassed when another unit is armed.
    fn routed(&self, panel: bool, master_release: bool, depth_limit: LiveDepthLimit) -> UnitParams {
        crate::fx::switches::route_unit(
            self.params,
            self.hardware_slots,
            self.hardware_release.or(self.key_release),
            panel,
            master_release,
            depth_limit,
        )
    }

    /// What is kept between sessions.
    pub fn saved(&self) -> UnitSaved {
        let mut saved = UnitSaved {
            single_shown: false,
            single_fx: 0,
            single_beat: Vec::new(),
            multi_fx: [0; 3],
            multi_beat: Default::default(),
            release_fx: 0,
            release_beat: [0; 3],
            snapshots: Vec::new(),
        };
        self.sync_saved(&mut saved);
        saved
    }

    /// Compare in engine-ID order without allocating fresh preferences on each UI frame.
    fn sync_saved(&self, saved: &mut UnitSaved) -> bool {
        let mut single = [0; 34];
        let mut snapshots = [None; 34];
        let mut multi = [[0; 35]; 3];
        for (i, info) in fx::INFO.iter().enumerate() {
            if info.single_id >= 0 {
                single[info.single_id as usize] = self.beats[3][i];
                snapshots[info.single_id as usize] = self.snaps[i];
            }
            if info.multi_id >= 0 {
                for (slot, values) in multi.iter_mut().enumerate() {
                    values[info.multi_id as usize] = self.beats[slot][i];
                }
            }
        }
        let mut changed = sync_list(&mut saved.single_beat, &single);
        changed |= sync_list(&mut saved.snapshots, &snapshots);
        for (values, current) in saved.multi_beat.iter_mut().zip(&multi) {
            changed |= sync_list(values, current);
        }
        changed |= update_value(&mut saved.single_shown, self.params.single);
        changed |= update_value(
            &mut saved.single_fx,
            fx::info_of(self.params.one.kind).single_id,
        );
        changed |= update_value(
            &mut saved.multi_fx,
            self.params
                .slots
                .map(|slot| fx::info_of(slot.kind).multi_id),
        );
        changed |= update_value(&mut saved.release_fx, self.release_kind);
        changed |= update_value(&mut saved.release_beat, self.release_idx.map(|i| i as u8));
        changed
    }

    pub fn load(&mut self, s: &UnitSaved) {
        for (slot, single, list) in [
            (0, false, &s.multi_beat[0]),
            (1, false, &s.multi_beat[1]),
            (2, false, &s.multi_beat[2]),
            (3, true, &s.single_beat),
        ] {
            for (id, b) in list.iter().enumerate() {
                if let Some(k) = fx::from_id(id as i64, single) {
                    let n = fx::beat_table(k).0.len();
                    self.beats[slot][pos(k)] = (*b as usize).min(n.saturating_sub(1)) as u8;
                }
            }
        }
        for (id, snap) in s.snapshots.iter().enumerate() {
            if let Some(k) = fx::from_id(id as i64, true) {
                self.snaps[pos(k)] =
                    snap.map(|(a, b, c, d)| (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0), c, d));
            }
        }
        // (An id that is no effect leaves the slot's effect as it is.)
        for slot in 0..3 {
            self.set_kind(
                slot,
                fx::from_id(s.multi_fx[slot] as i64, false).unwrap_or(self.params.slots[slot].kind),
            );
        }
        self.set_kind(
            3,
            fx::from_id(s.single_fx as i64, true).unwrap_or(self.params.one.kind),
        );
        self.params.single = s.single_shown;
        self.release_kind = s.release_fx.min(2);
        for i in 0..3 {
            self.release_idx[i] = (s.release_beat[i] as usize).min(fx::RELEASE_BEATS.len() - 1);
        }
    }
}

/// One unit's kept choices, as rekordbox's FxUnitSettings holds them: the mode, the effects
/// by engine id, the beat-table index of every effect by engine id (per multi slot and for
/// single mode), the RELEASE FX and its beat indices, and single mode's snapshots. Not kept,
/// as in rekordbox: on/off, LEVEL/DEPTH, the assign buttons, AUTO / TAP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UnitSaved {
    pub single_shown: bool,
    pub single_fx: i8,
    pub single_beat: Vec<u8>,
    pub multi_fx: [i8; 3],
    pub multi_beat: [Vec<u8>; 3],
    pub release_fx: u8,
    pub release_beat: [u8; 3],
    pub snapshots: Vec<Option<Snap>>,
}

impl Default for UnitSaved {
    fn default() -> Self {
        FxUi::new().saved()
    }
}

/// The CFX row's kept choices: the mode, DEFAULT / USER, the USER effect, PARAM per effect,
/// and multi mode's effect per channel (decks 1 to 4, master, sampler).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CfxSaved {
    pub multi_shown: bool,
    pub user: bool,
    pub user_fx: u8,
    pub params: [f32; 9],
    pub multi_fx: [u8; 6],
}

impl Default for CfxSaved {
    fn default() -> Self {
        CfxSaved {
            multi_shown: false,
            user: false,
            user_fx: 0,
            params: [0.5; 9],
            multi_fx: [0; 6],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FxSaved {
    pub units: [UnitSaved; 2],
    pub cfx: CfxSaved,
    /// The PAD FX pads, the MERGE FX settings and Preferences > Controller > Effect.
    pub padfx: crate::ui_padfx::PadFxPrefs,
    pub mfx: crate::mfx::MfxPrefs,
    #[serde(default = "EffectPrefs::saved_default")]
    pub effect: EffectPrefs,
}

/// Preferences > Controller > Effect > RELEASE FX (rekordbox's `ReleaseFxUnitNum`, default 2,
/// and `ReleaseFxOnCfx`, default off), plus recordbox's Beat FX intensity limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectPrefs {
    pub release_units: u8,
    pub release_on_cfx: bool,
    /// New preferences start at `LiveDepthLimit::NEW_SETTINGS` (#107). Preferences saved
    /// without this field ran at 100% and keep it.
    #[serde(default = "LiveDepthLimit::saved_default")]
    pub live_depth_limit: LiveDepthLimit,
    /// #180: echo decay follows LEVEL (off: rekordbox) and rekordbox parity (off: improved).
    pub live_sound: fx::LiveSound,
}

impl Default for EffectPrefs {
    fn default() -> Self {
        EffectPrefs {
            release_units: 2,
            release_on_cfx: false,
            live_depth_limit: LiveDepthLimit::NEW_SETTINGS,
            live_sound: fx::LiveSound::default(),
        }
    }
}

impl EffectPrefs {
    /// What saved preferences without an `effect` section ran with: the limit at 100%.
    fn saved_default() -> Self {
        EffectPrefs {
            live_depth_limit: LiveDepthLimit::saved_default(),
            ..Self::default()
        }
    }
}

impl FxSaved {
    /// What saved preferences without an `fx` section ran with: the limit at 100%.
    pub fn saved_default() -> Self {
        FxSaved {
            effect: EffectPrefs::saved_default(),
            ..Self::default()
        }
    }
}

/// The FX panel's state outside the two units.
pub struct FxExtra {
    /// The kept choices have been put in place (once, at the first frame).
    pub loaded: bool,
    /// A change waits to be written.
    pub pending: Option<std::time::Instant>,
    logged_beat_fx: [Option<BeatFxLogState>; 2],
    independent_delay: crate::live_delay::Controls,
    limited_fx_capacity: Option<fx::CapacityReduction>,
    panic_reset: Option<crate::fx_health::PanicEpoch>,
    /// Rebuilds the rack on its own after an FX fault, a bounded number of times (#128).
    auto_recovery: crate::fx_health::AutoRecovery,
    /// The pending `panic_reset` came from automatic recovery, not the Reset button.
    auto_rebuild: bool,
    rack_sync: RackSyncCache,
    /// The controller hub the live Beat FX settings were last published for (#117).
    rides_hub: u16,
    /// The Beat FX switches as last taken from their owner (#117), this interface's own
    /// edits it may not have taken yet, and their numbering.
    switch_base: Option<[FxCore; 2]>,
    switch_pending: Vec<Pending>,
    switch_seq: u64,
    switch_sent: u64,
    switch_session: u64,
    /// The inputs last stored with an idle route, so the owner composes from current ones.
    idle_inputs: Option<FrameInputs>,
    /// MERGE FX samples a busy submission handed back, sent with the next one.
    stashed_samples: Option<crate::mfx::SampleUpdates>,
    transport: [FxTransport; 4],
    /// CFX multi mode: an effect and an on/off per channel (decks 1 to 4, master, sampler).
    pub cfx_multi: bool,
    pub cfx_bypassed: bool,
    pub(crate) hardware_color: [bool; fx::CHANNELS],
    pub cfx_multi_kind: [u8; 6],
    pub cfx_multi_on: [bool; 6],
    /// Multi mode's last touched effect. Single mode keeps its own USER selection.
    cfx_focus: u8,
    /// PARAM of each CFX effect.
    pub cfx_params: [f32; 9],
    /// PAD FX as it is being played, and MERGE FX.
    pub pad: crate::ui_padfx::PadFxState,
    pub mfx: crate::mfx::MfxState,
}

impl Default for FxExtra {
    fn default() -> Self {
        FxExtra {
            loaded: false,
            pending: None,
            logged_beat_fx: [None; 2],
            independent_delay: Default::default(),
            limited_fx_capacity: None,
            panic_reset: None,
            auto_recovery: Default::default(),
            auto_rebuild: false,
            rack_sync: RackSyncCache::default(),
            rides_hub: 0,
            switch_base: None,
            switch_pending: Vec::new(),
            switch_seq: 0,
            switch_sent: 0,
            switch_session: {
                static SESSIONS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            idle_inputs: None,
            stashed_samples: None,
            transport: Default::default(),
            cfx_bypassed: false,
            hardware_color: [false; fx::CHANNELS],
            cfx_multi: false,
            cfx_multi_kind: [0; 6],
            cfx_multi_on: [true; 6],
            cfx_focus: crate::cfx::DEFAULT_LIST[0],
            cfx_params: [0.5; 9],
            pad: Default::default(),
            mfx: Default::default(),
        }
    }
}

impl FxExtra {
    pub(crate) fn touch_colour(&mut self, channel: usize) {
        if self.cfx_multi {
            if let Some(&kind) = self.cfx_multi_kind.get(channel) {
                self.cfx_focus = kind;
            }
        }
    }
}

pub(crate) fn single_cfx_index(app: &App) -> usize {
    let kind = if app.px.cfx_user {
        app.px.cfx_kind
    } else {
        crate::cfx::DEFAULT_LIST[0]
    };
    usize::from(kind) % app.px.fxx.cfx_params.len()
}

fn cfx_param_index(app: &App) -> usize {
    let x = &app.px.fxx;
    if x.cfx_multi {
        usize::from(x.cfx_focus) % x.cfx_params.len()
    } else {
        single_cfx_index(app)
    }
}

/// The panel and hardware share one PARAM value per effect, even across mode changes.
pub(crate) fn set_cfx_param(app: &mut App, value: f32) {
    if !value.is_finite() {
        return;
    }
    let index = cfx_param_index(app);
    let value = value.clamp(0.0, 1.0);
    app.px.fxx.cfx_params[index] = value;
    if index == single_cfx_index(app) {
        app.px.cfx_param = value;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BeatFxLogValue {
    None,
    BeatSetting(f32),
    Milliseconds(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BeatFxLogSlot {
    kind: Kind,
    high_pass: bool,
    on: bool,
    value: BeatFxLogValue,
}

impl From<fx::SlotParams> for BeatFxLogSlot {
    fn from(slot: fx::SlotParams) -> Self {
        let value = if let Some(ms) = slot.time_ms.filter(|ms| ms.is_finite()) {
            BeatFxLogValue::Milliseconds(ms)
        } else if slot.value.is_finite() {
            BeatFxLogValue::BeatSetting(slot.value)
        } else {
            BeatFxLogValue::None
        };
        Self {
            kind: slot.kind,
            high_pass: slot.kind == Kind::Filter && slot.btn[0],
            on: slot.on,
            value,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BeatFxLogMode {
    Single(BeatFxLogSlot),
    Multi([BeatFxLogSlot; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BeatFxLogState {
    routes: [bool; fx::CHANNELS],
    mode: BeatFxLogMode,
}

impl BeatFxLogState {
    fn from_routed(unit: &UnitParams) -> Self {
        let mode = if unit.single {
            BeatFxLogMode::Single(unit.one.into())
        } else {
            BeatFxLogMode::Multi(unit.slots.map(BeatFxLogSlot::from))
        };
        Self {
            routes: unit.assign,
            mode,
        }
    }

    fn message(&self, unit: usize) -> String {
        let (single, slots) = match &self.mode {
            BeatFxLogMode::Single(slot) => (true, std::slice::from_ref(slot)),
            BeatFxLogMode::Multi(slots) => (false, &slots[..]),
        };
        let channels = ["deck 1", "deck 2", "deck 3", "deck 4", "master", "sampler"];
        let routes = channels
            .into_iter()
            .zip(self.routes)
            .filter_map(|(name, assigned)| assigned.then_some(name))
            .collect::<Vec<_>>();
        let mode = if single { "single" } else { "multi" };
        let mut line = format!(
            "Beat FX unit {unit} {mode} · routes [{}]",
            routes.join(", ")
        );
        for (i, slot) in slots.iter().enumerate() {
            use std::fmt::Write;
            let info = fx::info_of(slot.kind);
            let id = if single {
                info.single_id
            } else {
                info.multi_id
            };
            let enabled = if slot.on { "on" } else { "off" };
            let setting = match slot.value {
                BeatFxLogValue::None => "-".to_owned(),
                BeatFxLogValue::BeatSetting(value) => fx::value_text(slot.kind, value),
                BeatFxLogValue::Milliseconds(ms) => format!("{ms} ms"),
            };
            let _ = write!(
                line,
                " · slot {} {} (id {id}) {enabled}, setting {setting}",
                i + 1,
                info.name
            );
            if single && slot.kind == Kind::Filter {
                line.push_str(if slot.high_pass { " HPF" } else { " LPF" });
            }
        }
        line
    }
}

fn beat_fx_changes(
    prior: &mut [Option<BeatFxLogState>; 2],
    units: &[UnitParams; 2],
    mut emit: impl FnMut(usize, BeatFxLogState),
) {
    for (i, (previous, unit)) in prior.iter_mut().zip(units).enumerate() {
        let next = BeatFxLogState::from_routed(unit);
        if *previous != Some(next) {
            *previous = Some(next);
            emit(i + 1, next);
        }
    }
}

fn cfx_ok(k: u8) -> u8 {
    if crate::cfx::LIST.iter().any(|x| x.1 == Some(k)) {
        k
    } else {
        0
    }
}

/// The kept choices as they stand now.
pub fn snapshot(app: &App) -> FxSaved {
    FxSaved {
        units: [app.px.fx[0].saved(), app.px.fx[1].saved()],
        cfx: saved_cfx(app),
        padfx: app.prefs.fx.padfx.clone(),
        mfx: app.prefs.fx.mfx.clone(),
        effect: app.prefs.fx.effect.clone(),
    }
}

fn saved_cfx(app: &App) -> CfxSaved {
    let x = &app.px.fxx;
    CfxSaved {
        multi_shown: x.cfx_multi,
        user: app.px.cfx_user,
        user_fx: app.px.cfx_kind,
        params: x.cfx_params,
        multi_fx: x.cfx_multi_kind,
    }
}

fn update_value<T: PartialEq>(saved: &mut T, value: T) -> bool {
    if *saved == value {
        return false;
    }
    *saved = value;
    true
}

fn sync_list<T: Copy + PartialEq>(saved: &mut Vec<T>, values: &[T]) -> bool {
    if saved.as_slice() == values {
        return false;
    }
    saved.clear();
    saved.extend_from_slice(values);
    true
}

/// Put kept choices in place.
pub fn restore(app: &mut App, s: &FxSaved) {
    for (u, saved) in app.px.fx.iter_mut().zip(&s.units) {
        u.load(saved);
    }
    let x = &mut app.px.fxx;
    x.cfx_multi = s.cfx.multi_shown;
    x.cfx_multi_kind = s.cfx.multi_fx.map(cfx_ok);
    x.cfx_focus = crate::cfx::DEFAULT_LIST[0];
    x.cfx_params = s.cfx.params.map(|p| {
        if p.is_finite() {
            p.clamp(0.0, 1.0)
        } else {
            0.5
        }
    });
    app.px.cfx_user = s.cfx.user;
    app.px.cfx_kind = cfx_ok(s.cfx.user_fx);
    app.px.cfx_param = app.px.fxx.cfx_params[single_cfx_index(app)];
}

/// The Sound Color FX of a channel (0..3 = decks 1 to 4, 4 = master, 5 = sampler): effect,
/// COLOR, PARAM. Single mode: one effect for every channel; multi mode: the channel's own,
/// out of the path while its button is off.
// "Apply RELEASE FX on CFX": a held RELEASE FX switches the channel's CFX off too.
fn colour_held_off(app: &App, ch: usize) -> bool {
    app.px.fxx.cfx_bypassed
        || (app.prefs.fx.effect.release_on_cfx
            && app
                .px
                .fx
                .iter()
                .any(|f| f.params.release.is_some() && f.params.assign[ch.min(5)]))
}

/// A hardware COLOR knob on channel `ch` reaches its filter: `routed_color` gives the knob's
/// own position when this holds, else the centre. The controller worker applies a deck's
/// COLOR knob with it before the interface mirrors the knob (#117).
pub(crate) fn colour_passes(app: &App, ch: usize) -> bool {
    let x = &app.px.fxx;
    app.performance() && !colour_held_off(app, ch) && (!x.cfx_multi || x.cfx_multi_on[ch.min(5)])
}

pub fn cfx_for(app: &App, ch: usize) -> (u8, f32, f32) {
    let x = &app.px.fxx;
    let mut color = if ch == fx::SAMPLER {
        app.px.sampler.cfx_color
    } else {
        app.px.cfx_color[ch.min(4)]
    };
    if colour_held_off(app, ch) {
        color = 0.5;
    }
    if x.cfx_multi {
        let k = x.cfx_multi_kind[ch.min(5)];
        (
            k,
            if x.cfx_multi_on[ch.min(5)] {
                color
            } else {
                0.5
            },
            x.cfx_params[k as usize % 9],
        )
    } else {
        (
            if app.px.cfx_user { app.px.cfx_kind } else { 0 },
            color,
            app.px.cfx_param,
        )
    }
}

/// Hardware COLOR knobs own their individual strips until centered or edited on screen.
pub(crate) fn routed_color(app: &App, ch: usize) -> (u8, f32, f32) {
    let (kind, color, param) = cfx_for(app, ch);
    let audible = app.performance() && (app.prefs.perf_fx || app.px.fxx.hardware_color[ch]);
    (kind, if audible { color } else { 0.5 }, param)
}

fn fx_bus_names(mask: u8) -> String {
    ["Deck 1", "Deck 2", "Deck 3", "Deck 4", "Master", "Sampler"]
        .into_iter()
        .enumerate()
        .filter_map(|(bus, name)| (mask & (1 << bus) != 0).then_some(name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Bring faulted effects back without the DJ opening Preferences (#128, #227). A panic is
/// answered with a freshly prepared rack (the `panic_reset` path in `sync`); a quarantined
/// bus by swapping only its DSP and affected MERGE units. Healthy buses
/// keep running. `AutoRecovery` stops after repeated faults.
fn recover_faulted_fx(app: &mut App) {
    use crate::fx_health::Recovery;
    let panic = crate::audio::FX_BYPASSED.pending();
    let quarantined = crate::fx_health::RACK_HEALTH.quarantined();
    let now = std::time::Instant::now();
    match app
        .px
        .fxx
        .auto_recovery
        .poll(panic.is_some() || quarantined != 0, now)
    {
        Recovery::Rebuild => {
            if let Some(epoch) = panic {
                if app.px.fxx.panic_reset.is_none() {
                    app.px.fxx.panic_reset = Some(epoch);
                    app.px.fxx.auto_rebuild = true;
                }
            } else if !fx::repair_quarantined(
                &fx::RACK,
                &crate::fx_health::RACK_HEALTH,
                quarantined,
            ) {
                // Busy rack, failed preparation or new fault. Retry after settling.
                app.px.fxx.auto_recovery.failed(now);
            } else {
                app.px.fxx.auto_recovery.rebuilt(now);
                app.px.fxx.rack_sync.applied(None);
                let buses = fx_bus_names(quarantined);
                crate::applog::try_info(format!("FX reset automatically after a fault on {buses}"));
                app.toast(format!(
                    "FX restored on {buses}. The affected tails were cleared."
                ));
            }
        }
        Recovery::GaveUp => {
            crate::applog::try_info(
                "FX stay bypassed after repeated faults; automatic recovery stopped".to_string(),
            );
            app.toast_err("Affected FX stay bypassed after repeated internal errors. Reset them in Preferences → Controller → Effect, or restart Recordbox.");
        }
        Recovery::Idle | Recovery::Wait | Recovery::Exhausted => {}
    }
}

/// Discard possibly damaged live FX state; the next settings sync builds a fresh rack.
/// Tails are intentionally lost, but routing and controls still come from the app.
fn reset_faulted_rack() -> bool {
    let Some(mut rack) = fx::RACK.try_lock() else {
        return false;
    };
    MAIL.repaired(None);
    let old = rack.take();
    crate::fx_health::RACK_HEALTH.clear_after_rack_detached();
    drop(rack);
    drop(old);
    true
}

/// `quiet`: an automatic attempt, whose failures are counted by `AutoRecovery` and only
/// reported when it gives up, instead of a toast on every retry.
fn rebuild_panicked_rack(
    app: &mut App,
    epoch: crate::fx_health::PanicEpoch,
    fresh: Option<Box<fx::Rack>>,
    quiet: bool,
) -> bool {
    let Some(fresh) = fresh else {
        if !quiet {
            app.toast_err("Could not prepare a new FX rack. FX are still bypassed; close unused apps or restart Recordbox.");
        }
        return false;
    };
    let Some(mut published) = fx::RACK.try_lock() else {
        if !quiet {
            app.toast_err("FX rack is busy. FX are still bypassed; try resetting again.");
        }
        return false;
    };
    let (recovered, discard) =
        crate::audio::FX_BYPASSED.publish_rebuilt(epoch, &mut published, fresh);
    if recovered {
        MAIL.repaired(published.as_deref());
        app.px.fxx.mfx.invalidate_media();
        crate::fx_health::RACK_HEALTH.clear_after_rack_detached();
    }
    drop(published);
    drop(discard);
    if recovered {
        app.toast("FX rack rebuilt. Interrupted FX tails were cleared.");
    } else if !quiet {
        app.toast_err("Another audio fault arrived. FX are still bypassed; try resetting again.");
    }
    recovered
}

// Cache pure mixer/Beat FX updates only after all requested DSP is prepared.
// Held Release FX, Pad FX and Merge FX still follow their dynamic paths.
#[derive(Clone, Copy, PartialEq)]
enum RackUiState {
    Idle {
        performance: bool,
        rate: u32,
        decks: u8,
    },
    Mixer {
        rate: u32,
        decks: u8,
        master_bpm: f32,
        prepare_master_release: bool,
        units: [UnitParams; 2],
        color: [(u8, f32, f32); 2],
    },
}

impl RackUiState {
    #[allow(clippy::too_many_arguments)]
    fn mixer(
        rate: u32,
        decks: u8,
        master_bpm: f32,
        units: [UnitParams; 2],
        color: [(u8, f32, f32); 2],
        prepare_master_release: bool,
        release_held: bool,
        pad_active: bool,
        merge: bool,
    ) -> Option<Self> {
        if release_held || pad_active || merge || units.iter().any(|unit| unit.release.is_some()) {
            return None;
        }
        // Tempo is published every frame through `fx::TEMPO` without the rack lock, so a
        // tempo ride alone must not count as a change (#171).
        let _ = master_bpm;
        let units = units.map(|mut unit| {
            unit.bpm = [0.0; fx::CHANNELS];
            unit
        });
        Some(Self::Mixer {
            rate,
            decks,
            master_bpm: 0.0,
            prepare_master_release,
            units,
            color,
        })
    }
}

#[derive(Default)]
struct RackSyncCache(Option<RackUiState>);

impl RackSyncCache {
    fn matches(&self, state: Option<RackUiState>) -> bool {
        state.is_some() && self.0 == state
    }

    /// Only continuous controls may change without preparing the rack. Replay
    /// exactly what audio would receive against the last prepared state, then
    /// compare everything, including newly added routing or DSP fields.
    fn controls_only(&self, state: Option<RackUiState>) -> Option<Knobs> {
        let mut prior = self.0?;
        let next = state?;
        let (RackUiState::Mixer { units: old, .. }, RackUiState::Mixer { units, .. }) =
            (&mut prior, next)
        else {
            return None;
        };
        let knobs = Knobs::read(&units);
        for (i, unit) in old.iter_mut().enumerate() {
            knobs.update(unit, i);
        }
        (prior == next).then_some(knobs)
    }

    fn applied(&mut self, state: Option<RackUiState>) {
        self.0 = state;
    }
}

// Keep a coherent reading through contention only for this exact decode.
// Weak identity prevents address reuse without retaining the track samples.
#[derive(Default)]
struct FxTransport {
    audio: std::sync::Weak<crate::audio::Decoded>,
    last: Option<(f64, f64, bool)>,
}

impl FxTransport {
    fn update(
        &mut self,
        audio: Option<&std::sync::Arc<crate::audio::Decoded>>,
        sample: Option<(f64, f64, bool)>,
    ) -> (f64, f64, bool) {
        let neutral = (0.0, 1.0, false);
        let Some(audio) = audio else {
            *self = Self::default();
            return neutral;
        };
        if self.audio.as_ptr() != std::sync::Arc::as_ptr(audio) {
            self.audio = std::sync::Arc::downgrade(audio);
            self.last = None;
        }
        self.last = sample.or(self.last);
        self.last.unwrap_or(neutral)
    }
}

// Shared by the independent delay preview and the live rack. The preview
// also runs when the rack is idle, so take a reading only when requested.
fn fx_reading(app: &mut App, n: u8) -> (Option<f32>, bool) {
    let i = n as usize;
    let audio = app.deck_of(n).audio.clone();
    let sample = audio
        .as_ref()
        .and_then(|a| crate::audio::DECK_FEEDBACK[i].fx_transport(&app.player.decks[i], a));
    let (seconds, speed, playing) = app.px.fxx.transport[i].update(audio.as_ref(), sample);
    let deck = app.deck_of(n);
    let bpm = deck.track.map(|id| {
        let base = if deck.beats.is_empty() {
            app.track(id).map_or(0.0, |track| track.bpm)
        } else {
            crate::player_ext::bpm_at(&deck.beats, seconds)
        };
        (base * speed) as f32
    });
    (bpm, playing)
}

#[cfg(test)]
mod rack_sync_tests {
    use super::*;

    #[test]
    fn a_missing_fx_sample_only_keeps_the_current_decode_running() {
        let decoded = || {
            std::sync::Arc::new(crate::audio::Decoded {
                sr: 48_000,
                samples: Vec::new(),
                raw_frames: 0,
                damaged: 0,
                truncated: false,
            })
        };
        let mut cache = FxTransport::default();
        let first = decoded();
        let reading = (10.0, 1.125, true);
        assert_eq!(cache.update(Some(&first), Some(reading)), reading);
        assert_eq!(cache.update(Some(&first), None), reading);
        assert_eq!(std::sync::Arc::strong_count(&first), 1);
        drop(first);
        assert_eq!(cache.update(Some(&decoded()), None), (0.0, 1.0, false));
        assert_eq!(cache.update(None, None), (0.0, 1.0, false));
    }

    fn mixer(units: [UnitParams; 2], bpm: f32, rate: u32) -> Option<RackUiState> {
        RackUiState::mixer(
            rate,
            2,
            bpm,
            units,
            [(0, 0.75, 0.5); 2],
            false,
            false,
            false,
            false,
        )
    }

    fn color(bpm: f32, rate: u32) -> Option<RackUiState> {
        let mut p = UnitParams::new();
        p.bpm[0] = bpm;
        mixer([p; 2], bpm, rate)
    }

    #[test]
    fn duplicate_rack_updates_do_not_take_another_lock_but_edits_do() {
        let mut cache = RackSyncCache::default();
        let shared = std::sync::Mutex::new(());
        let mut acquisitions = 0;
        let idle = Some(RackUiState::Idle {
            performance: false,
            rate: 48_000,
            decks: 2,
        });
        let mut attempt = |state| {
            if !cache.matches(state) {
                if let Ok(_lock) = shared.try_lock() {
                    acquisitions += 1;
                    cache.applied(state);
                }
            }
        };
        let held = shared.lock().unwrap();
        attempt(idle); // failed acquisition: the identical next request must retry
        drop(held);
        // A tempo change alone is published without the lock (#171).
        for state in [
            idle,
            color(120.0, 48_000),
            color(128.0, 48_000),
            color(128.0, 96_000),
        ] {
            for _ in 0..1000 {
                attempt(state);
            }
        }
        for _ in 0..5 {
            attempt(None);
        } // dynamic paths always apply, including unchanged settings
        for _ in 0..1000 {
            attempt(color(128.0, 96_000));
        }
        assert_eq!(acquisitions, 9);
    }

    #[test]
    fn a_tempo_ride_alone_does_not_take_the_rack_lock() {
        // #171: tempo is published to the audio thread without the rack lock, so riding a
        // tempo fader must not turn every frame into a blocking rack update.
        let mut p = UnitParams::new();
        p.assign[0] = true;
        p.one.on = true;
        let mut faster = p;
        faster.bpm = [121.5; fx::CHANNELS];
        let mut cache = RackSyncCache::default();
        cache.applied(mixer([p, UnitParams::new()], 120.0, 48_000));
        assert!(cache.matches(mixer([faster, UnitParams::new()], 121.5, 48_000)));
        let mut edited = faster;
        edited.one.level = 0.3;
        assert!(
            !cache.matches(mixer([edited, UnitParams::new()], 121.5, 48_000)),
            "other edits still apply"
        );
    }

    #[test]
    fn only_control_edits_on_prepared_units_can_skip_the_rack_lock() {
        let mut units = [UnitParams::new(); 2];
        units[0].assign[0] = true;
        units[0].slots[2].on = true;
        units[1].single = true;
        units[1].assign[1] = true;
        units[1].one.on = true;
        units[1].one.time_ms = Some(50.0);
        let snapshot = |settings| mixer(settings, 120.0, 48_000);
        let mut cache = RackSyncCache::default();
        assert!(cache.controls_only(snapshot(units)).is_none());
        cache.applied(snapshot(units));
        let mut edited = units;
        edited[0].slots[2].level = 0.8;
        edited[0].slots[2].value = 0.75;
        edited[1].one.time_ms = Some(75.0);
        edited[1].one.knob = [0.1, 0.9];
        let knobs = cache.controls_only(snapshot(edited)).unwrap();
        for (i, unit) in units.iter_mut().enumerate() {
            knobs.update(unit, i);
        }
        assert!(units == edited);
        assert!(cache.controls_only(mixer(edited, 120.0, 96_000)).is_none());
        assert!(cache.controls_only(None).is_none());
        let edges: [fn(&mut UnitParams); 8] = [
            |p| p.one.time_ms = None,
            |p| p.one.on = false,
            |p| p.one.btn[0] = true,
            |p| p.one.kind = Kind::CrushEcho,
            |p| p.single = false,
            |p| p.assign[2] = true,
            |p| p.quantize[1] = !p.quantize[1],
            |p| p.release = Some((0, 1.0)),
        ];
        for change in edges {
            let mut next = edited;
            change(&mut next[1]);
            assert!(next != edited, "edge case must change the initial settings");
            assert!(cache.controls_only(snapshot(next)).is_none());
        }
    }

    #[test]
    fn assigned_beat_fx_reuses_only_a_fully_prepared_snapshot() {
        let mut p = UnitParams::new();
        p.assign[0] = true;
        p.single = true;
        p.one = fx::SlotParams::new(Kind::PitchEcho);
        p.one.on = true;
        let settings = [p, UnitParams::new()];
        let snapshot = mixer(settings, 120.0, 48_000);
        let shared = parking_lot::Mutex::new(None);
        let mut cache = RackSyncCache::default();
        assert!(!fx::Rack::new().beat_fx_prepared(&settings));
        assert!(!cache.matches(snapshot));
        let rack = fx::lock_prepared(
            &shared,
            settings,
            [false; 4],
            [fx::PadSet::NONE; 4],
            false,
            false,
        );
        let mut different = settings;
        different[0].one.kind = Kind::CrushEcho;
        assert!(
            !rack.beat_fx_prepared(&different),
            "an allocated channel can still lack the selected core"
        );
        assert!(rack.beat_fx_prepared(&settings));
        cache.applied(snapshot);
        // This is the same readiness and comparison used by sync. An
        // unchanged repaint can return even while the audio holds the rack.
        for _ in 0..1000 {
            assert!(cache.matches(snapshot));
            assert!(shared.try_lock().is_none());
        }
        let changes: [fn(&mut UnitParams); 3] = [
            |p: &mut UnitParams| p.one.level = 0.23,
            |p: &mut UnitParams| p.assign[1] = true,
            |p: &mut UnitParams| p.quantize[0] = !p.quantize[0],
        ];
        for change in changes {
            let mut changed = settings;
            change(&mut changed[0]);
            assert!(!cache.matches(mixer(changed, 120.0, 48_000)));
        }
        // Tempo goes through fx::TEMPO instead of the lock (#171).
        assert!(cache.matches(mixer(settings, 121.0, 48_000)));
        assert!(!cache.matches(mixer(settings, 120.0, 96_000)));
        cache.applied(None);
        assert!(!cache.matches(snapshot));
    }

    #[test]
    fn prepared_master_release_skips_idle_repaints_but_never_hides_a_press_or_release() {
        let shared = parking_lot::Mutex::new(None);
        let units = [UnitParams::new(); 2];
        let state = |prepare, held| {
            RackUiState::mixer(
                48_000,
                2,
                120.0,
                units,
                [(0, 0.5, 0.5); 2],
                prepare,
                held,
                false,
                false,
            )
        };
        let idle = state(true, false);
        let mut cache = RackSyncCache(state(false, false));
        assert!(
            !cache.matches(idle),
            "changing the preference requires preparation"
        );
        assert!(!fx::Rack::new().master_release_prepared());
        let rack = fx::lock_prepared(
            &shared,
            units,
            [false; 4],
            [fx::PadSet::NONE; 4],
            true,
            false,
        );
        assert!(rack.master_release_prepared());
        cache.applied(idle);
        for _ in 0..1000 {
            assert!(cache.matches(idle));
            assert!(shared.try_lock().is_none());
        }
        assert!(!cache.matches(state(true, true)));
        cache.applied(state(true, true));
        assert!(!cache.matches(idle), "the falling edge must reach the rack");
    }

    #[test]
    fn transient_effects_are_not_cached() {
        let mut p = UnitParams::new();
        p.release = Some((0, 1.0));
        assert!(mixer([p; 2], 120.0, 48_000).is_none());
        for (release, pad, merge) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(RackUiState::mixer(
                48_000,
                2,
                120.0,
                [UnitParams::new(); 2],
                [(0, 0.5, 0.5); 2],
                release,
                release,
                pad,
                merge
            )
            .is_none());
        }
    }
}

/// Hand the active controller or panel settings and channel tempos to the audio thread.
/// Send this frame's edits of the Beat FX switches to their owner, in order, and take its state
/// (#117). Edits the owner has not taken yet stay on top, so the interface never shows or
/// submits an older value than its own. Returns the switches as this frame sees them.
fn exchange(app: &mut App) -> [FxCore; 2] {
    // Every controller message the interface has handled so far is in its state now.
    let handled = crate::midi::handled_message(app).seq;
    let current = app.px.fx.each_ref().map(FxUi::core);
    let x = &mut app.px.fxx;
    let snapshot = SWITCHES.snapshot();
    if snapshot.is_some_and(|s| s.session != x.switch_session) && x.switch_pending.len() > 64 {
        // Another interface instance took the owner over (tests open several), so it ignores
        // this one's partial edits: send the whole state again, as the first frame does. With
        // one interface this never happens: its backlog stays bounded (below).
        x.switch_base = None;
        x.switch_pending.clear();
    }
    for unit in 0..2 {
        let mask = match &x.switch_base {
            None => crate::fx::switches::ALL,
            Some(base) => current[unit].changes(&base[unit]),
        };
        if mask == 0 {
            continue;
        }
        // An edit of this unit that the owner's channel has not accepted yet takes this one
        // in, as if both had been sent together. So while the owner is busy or gone the backlog
        // is what the channel holds plus one edit per unit, and an edit still carries only the
        // fields the interface changed: a controller press queued ahead of it keeps its own
        // (#324). A whole-state edit replacing the backlog would put the interface's older
        // view over such a press.
        let sent = x.switch_sent;
        match x
            .switch_pending
            .iter_mut()
            .find(|p| p.seq > sent && p.unit == unit)
        {
            Some(waiting) => {
                waiting.core.merge(&current[unit], mask);
                waiting.mask |= mask;
            }
            None => {
                x.switch_seq += 1;
                x.switch_pending.push(Pending {
                    session: x.switch_session,
                    seq: x.switch_seq,
                    unit,
                    mask,
                    core: current[unit],
                });
            }
        }
    }
    let snapshot = snapshot.filter(|s| s.session == x.switch_session);
    if let Some(s) = &snapshot {
        x.switch_pending.retain(|p| p.seq > s.ui_seq);
    }
    let start = x.switch_sent;
    let mut sent = start;
    for edit in x.switch_pending.iter().filter(|p| p.seq > start) {
        // In order: a refused edit waits for the next frame with everything after it.
        if !SWITCHES.edit(*edit) {
            break;
        }
        sent = edit.seq;
    }
    x.switch_sent = sent;
    let all_sent = x.switch_pending.last().is_none_or(|p| p.seq <= sent);
    let local = match &snapshot {
        Some(s) => s.with(&x.switch_pending),
        None => current,
    };
    for (unit, owned) in app.px.fx.iter_mut().zip(&local) {
        unit.absorb(owned);
    }
    app.px.fxx.switch_base = Some(local);
    if all_sent {
        // What the interface's FX unit presses changed has reached the owner's channel: a
        // controller's FX press that waited behind one may go to the owner again (#324).
        crate::midi::fx_switches_sent(app, handled);
    }
    local
}

/// The Beat FX switches as the interface shows them now (#117): the owner's latest state, with
/// this interface's edits it has not taken yet, and those made since the frame's `exchange`,
/// on top. Controller lamps read this, so a frame never puts back a lamp the owner changed
/// while the window was hidden.
pub(crate) fn switch_view(app: &App) -> [FxCore; 2] {
    let x = &app.px.fxx;
    let current = app.px.fx.each_ref().map(FxUi::core);
    let snapshot = SWITCHES
        .snapshot()
        .filter(|s| s.session == x.switch_session);
    let (Some(base), Some(snapshot)) = (&x.switch_base, snapshot) else {
        return current;
    };
    let mut view = snapshot.with(&x.switch_pending);
    for (unit, view) in view.iter_mut().enumerate() {
        view.merge(&current[unit], current[unit].changes(&base[unit]));
    }
    view
}

pub fn sync(app: &mut App) {
    MAIL.collect();
    let faults = crate::fx_health::RACK_HEALTH.take_new_faults();
    if faults != 0 {
        app.px.fxx.rack_sync.applied(None);
        let buses = fx_bus_names(faults);
        crate::applog::try_info(format!("Bypassed FX after an effect fault on {buses}"));
        app.toast_err(format!("FX bypassed on {buses} after an internal error."));
    }
    recover_faulted_fx(app);
    if !app.px.fxx.loaded {
        app.px.fxx.loaded = true;
        let s = app.prefs.fx.clone();
        restore(app, &s);
        // Screenshot switches (PREPDECK_SHOT_FX=single,cfxmulti,mfx,padfx,user).
        if let Ok(v) = std::env::var("PREPDECK_SHOT_FX") {
            for w in v.split(',') {
                match w.trim() {
                    "single" => app.px.fx.iter_mut().for_each(|f| f.params.single = true),
                    "cfxmulti" => app.px.fxx.cfx_multi = true,
                    "user" => app.px.cfx_user = true,
                    "mfx" => {
                        app.prefs.fx.mfx.enabled = true;
                    }
                    "padfx" => app.px.pad_mode = [crate::ui_padfx::PAD_FX; 4],
                    _ => {}
                }
            }
        }
    }
    // Keep the choices: written within half a second of a change.
    let cfx = saved_cfx(app);
    let mut changed = update_value(&mut app.prefs.fx.cfx, cfx);
    for (unit, saved) in app.px.fx.iter().zip(&mut app.prefs.fx.units) {
        changed |= unit.sync_saved(saved);
    }
    if changed {
        // (Timed from the first change, so a run of changes cannot put the write off.)
        app.px
            .fxx
            .pending
            .get_or_insert_with(std::time::Instant::now);
    }
    if app
        .px
        .fxx
        .pending
        .map(|t| t.elapsed().as_millis() > 500)
        .unwrap_or(false)
    {
        app.px.fxx.pending = None;
        app.save_prefs();
    }
    let perf = app.performance();
    if !perf {
        // Switching away disarms the preview instead of silently re-arming it on return.
        app.px.fxx.independent_delay.enabled = false;
    }
    let preview_delay = app.px.fxx.independent_delay;
    let mut readings = [None; 4];
    let preview_bpm =
        if preview_delay.enabled && preview_delay.timing != crate::live_delay::Timing::Fixed {
            let master = app.px.master.min(app.deck_count().saturating_sub(1));
            let reading = fx_reading(app, master);
            readings[master as usize] = Some(reading);
            reading.0
        } else {
            None
        };
    preview_delay.publish(perf, preview_bpm);
    let panel = perf && app.prefs.perf_fx;
    if !perf {
        for unit in &mut app.px.fx {
            unit.hardware_slots = [false; 4];
            if unit.hardware_release.take().is_some() {
                unit.params.release = None;
            }
            if unit.key_release.take().is_some() {
                unit.params.release = None;
            }
        }
        app.px.fxx.hardware_color.fill(false);
    }
    // A single Release FX belongs to the master bus, independently of the unit's assigns.
    let master_release = app.prefs.fx.effect.release_units == 1;
    // Either unit's RELEASE (hardware, keyboard or its panel button) drives it, so FX2's
    // controls are not dead in one-unit mode.
    let release = if master_release && perf {
        let held = |u: &FxUi| {
            u.hardware_release
                .or(u.key_release)
                .or(if panel { u.params.release } else { None })
        };
        held(&app.px.fx[0]).or_else(|| held(&app.px.fx[1]))
    } else {
        None
    };
    let depth_limit = app.prefs.fx.effect.live_depth_limit;
    let live_sound = app.prefs.fx.effect.live_sound;
    // The switches (ON, effect, beat) come from their owner, with this frame's own edits.
    let owned = exchange(app);
    let mut inputs = FrameInputs {
        raw: app.px.fx.each_ref().map(|unit| unit.params),
        held_release: app
            .px
            .fx
            .each_ref()
            .map(|unit| unit.hardware_release.or(unit.key_release)),
        panel,
        perf,
        master_release,
        depth_limit,
        live_sound,
        numark: app.midi.numark_fx.routing(),
        bpm: app.px.fx.each_ref().map(|unit| unit.params.bpm),
        quantize: app.px.fx[0].params.quantize,
        enabled_base: false,
    };
    let (settings, _) = crate::fx::switches::compose(&inputs, &owned);
    // This uses the same routed settings as the audio rack. Sending a
    // changed snapshot is best-effort and does not wait for disk or the rack.
    beat_fx_changes(&mut app.px.fxx.logged_beat_fx, &settings, |unit, state| {
        crate::applog::try_info(state.message(unit));
    });
    let master_cfx = routed_color(app, fx::MASTER);
    let mut sampler_cfx = routed_color(app, fx::SAMPLER);
    if !app.prefs.sampler.cfx_on_sampler {
        sampler_cfx.1 = 0.5;
    }
    inputs.enabled_base = panel
        || (perf
            && (release.is_some()
                || (master_cfx.1 - 0.5).abs() > 0.011
                || (sampler_cfx.1 - 0.5).abs() > 0.011));
    let on = inputs.enabled_base
        || (perf
            && settings
                .iter()
                .any(|p| p.assign.iter().any(|&assigned| assigned)));
    // A deck that left PAD FX (or Performance mode) lets go of everything its pads held.
    for d in 0..4usize {
        let p = &app.px.fxx.pad.decks[d];
        // (A USER pad holding a PAD FX pad is PAD FX too: pads_ext.rs.)
        let user_fx = matches!(
            app.pads.deck[d].user_held,
            Some(crate::pads_ext::UserHeld::PadFx(_))
        );
        if (!perf || app.px.pad_mode[d] != crate::ui_padfx::PAD_FX)
            && !user_fx
            && (!p.held.is_empty() || p.release.is_some() || p.slip.is_some() || p.edit)
        {
            app.px.fxx.pad.decks[d].edit = false;
            if (d as u8) < app.deck_count() {
                app.with_deck(d as u8, |a| crate::ui_padfx::stop_deck(a, d));
            } else {
                app.px.fxx.pad.decks[d].stop();
            }
        }
    }
    // PAD FX and MERGE FX work with the FX panel hidden too; outside Performance mode
    // nothing does.
    let mut pad_wanted = if perf {
        app.px.fxx.pad.wanted()
    } else {
        [false; 4]
    };
    let mut pad_sets = if perf {
        app.px.fxx.pad.sets(&app.prefs.fx.padfx)
    } else {
        [fx::PadSet::NONE; 4]
    };
    crate::midi::rx3_controls::release_fx(app, &mut pad_wanted, &mut pad_sets);
    let merge = perf && app.prefs.fx.mfx.enabled && app.px.fxx.mfx.may_prepare();
    let panic_reset = app.px.fxx.panic_reset.take();
    let pad_active = pad_wanted.iter().any(|w| *w);
    let rate = app.player.device_rate;
    let decks = app.deck_count();
    // Tempo per channel: each deck's own, and the master deck's for the master. Beat FX
    // quantize follows each deck's Q.
    let mut bpm = [120.0f32; fx::CHANNELS];
    let mut quantize = [false; fx::CHANNELS];
    for n in 0..app.deck_count() {
        let i = n as usize;
        let (tempo, playing) = readings[i].unwrap_or_else(|| fx_reading(app, n));
        if merge {
            app.px.fxx.mfx.playing[i] = playing;
        }
        if let Some(b) = tempo.filter(|b| b.is_finite() && *b > 0.0) {
            bpm[i] = b;
        }
        quantize[n as usize] = if n == app.px.active {
            app.prefs.quantize
        } else {
            app.px.parked_quantize[n as usize]
        };
    }
    let m = app.px.master.min(3) as usize;
    bpm[fx::MASTER] = bpm[m];
    quantize[fx::MASTER] = quantize[m];
    bpm[fx::SAMPLER] = app.prefs.sampler.bpm.clamp(40.0, 499.0);
    let prepare_master_release = panel && master_release || release.is_some();
    if let Some(epoch) = panic_reset {
        app.px.fxx.rack_sync.applied(None);
        let automatic = std::mem::take(&mut app.px.fxx.auto_rebuild);
        if !rebuild_panicked_rack(
            app,
            epoch,
            fx::prepare_recovery_at(
                settings,
                pad_wanted,
                pad_sets,
                prepare_master_release,
                merge,
                app.player.device_rate,
            ),
            automatic,
        ) {
            if automatic {
                app.px.fxx.auto_recovery.failed(std::time::Instant::now());
            }
            return;
        }
        if automatic {
            app.px.fxx.auto_recovery.rebuilt(std::time::Instant::now());
        }
    }
    let settings = std::array::from_fn(|i| {
        let mut params = settings[i];
        let ui = &app.px.fx[i];
        params.bpm = if ui.auto {
            bpm
        } else {
            [ui.tap_bpm; fx::CHANNELS]
        };
        params.quantize = quantize;
        params
    });
    let master_bpm = if app.px.fx[0].auto {
        bpm[fx::MASTER]
    } else {
        app.px.fx[0].tap_bpm
    };
    let mut pad_bpm = [120.0f32; 4];
    pad_bpm.copy_from_slice(&bpm[..4]);
    fx::TEMPO.publish(settings.map(|p| p.bpm), master_bpm, pad_bpm);
    inputs.bpm = settings.map(|p| p.bpm);
    inputs.quantize = quantize;
    let session = app.px.fxx.switch_session;
    if panic_reset.is_none() && !on && !merge && !pad_active {
        let state = Some(RackUiState::Idle {
            performance: perf,
            rate,
            decks,
        });
        // Compare first, lock only for a change (#324): the tempo reaches the callback through
        // `fx::TEMPO` above, so a nudged or pitch-bent deck does not send idle again.
        if app.px.fxx.rack_sync.matches(state)
            && app
                .px
                .fxx
                .idle_inputs
                .is_some_and(|last| last.same_but_tempo(&inputs))
        {
            return;
        }
        if !app.prefs.fx.mfx.enabled {
            app.px.fxx.mfx.prepared(true);
        }
        let cancel = app.px.fxx.mfx.stop(MAIL.status().and_then(|s| s.merge));
        // The route this frame would send, so the switch owner can bring a unit in without a
        // frame (a controller's Beat FX ON with the panel hidden, #117).
        let route = Route {
            settings,
            enabled: false,
            performance: perf,
            color: [master_cfx, sampler_cfx],
            release,
            master_bpm,
            pads: pad_sets,
            pad_bpm,
            pad_quantize: std::array::from_fn(|i| quantize[i]),
            merge: None,
            cancel,
            absorbed: crate::midi::handled_message(app),
        };
        let overlay = Overlay {
            session,
            inputs,
            pending: &app.px.fxx.switch_pending,
            local: owned,
        };
        let sent = MAIL.idle(
            perf,
            cancel,
            Some((route, overlay, pad_wanted, prepare_master_release, rate)),
        );
        if !sent {
            // The switch owner was submitting: try again with the next frame.
            app.px.fxx.rack_sync.applied(None);
            return;
        }
        app.player.apply_offline_fx();
        app.px.fxx.rack_sync.applied(state);
        app.px.fxx.idle_inputs = Some(inputs);
        return;
    }
    app.px.fxx.idle_inputs = None;
    let state = if panic_reset.is_none() {
        RackUiState::mixer(
            rate,
            decks,
            master_bpm,
            settings,
            [master_cfx, sampler_cfx],
            prepare_master_release,
            release.is_some(),
            pad_active,
            merge,
        )
    } else {
        None
    };
    // Controller LEVEL rides up to the last message handled are in these settings (#117).
    // Rides apply only on top of settings published for their own hub: a new hub (the first,
    // or a restarted one) has the settings published again.
    let absorbed = crate::midi::handled_message(app);
    if absorbed.hub != app.px.fxx.rides_hub {
        app.px.fxx.rides_hub = absorbed.hub;
        app.px.fxx.rack_sync.applied(None);
    }
    if app.px.fxx.rack_sync.matches(state) {
        return;
    }
    if let Some(knobs) = app.px.fxx.rack_sync.controls_only(state) {
        let overlay = Overlay {
            session,
            inputs,
            pending: &app.px.fxx.switch_pending,
            local: owned,
        };
        if !MAIL.knobs(knobs, Some(overlay), absorbed) {
            return;
        }
        app.player.apply_offline_fx();
        app.px.fxx.rack_sync.applied(state);
        return;
    }
    app.px.fxx.rack_sync.applied(None);
    let mut samples = if merge {
        crate::mfx::prepare_samples(app)
    } else {
        Default::default()
    };
    if let Some(mut stashed) = app.px.fxx.stashed_samples.take() {
        stashed.collect(samples);
        samples = stashed;
    }
    let last = MAIL.status().and_then(|s| s.merge);
    let (commands, stop) = if merge {
        let (cmd, stop) = crate::mfx::commands(app, last, &bpm);
        (Some(cmd), stop)
    } else {
        if !app.prefs.fx.mfx.enabled {
            app.px.fxx.mfx.prepared(true);
        }
        app.px.fxx.mfx.stop(last);
        (None, Vec::new())
    };
    let route = Route {
        settings,
        enabled: on,
        performance: perf,
        color: [master_cfx, sampler_cfx],
        release,
        master_bpm,
        pads: pad_sets,
        pad_bpm,
        pad_quantize: std::array::from_fn(|i| quantize[i]),
        merge: commands,
        cancel: app.px.fxx.mfx.units.map(|u| u.cancel),
        absorbed,
    };
    let overlay = Overlay {
        session,
        inputs,
        pending: &app.px.fxx.switch_pending,
        local: owned,
    };
    let prepared = match MAIL.submit(
        route,
        Some(overlay),
        pad_wanted,
        prepare_master_release,
        rate,
        samples,
    ) {
        Ok(prepared) => prepared,
        Err(samples) => {
            // The switch owner was submitting: keep the samples and send with the next frame.
            // `commands` has already taken the drop, so its deck stop happens now.
            app.px.fxx.stashed_samples = Some(samples);
            stop_after_merge(app, stop);
            return;
        }
    };
    app.player.apply_offline_fx();
    app.px.fxx.limited_fx_capacity = prepared.reduced;
    if merge {
        app.px.fxx.mfx.prepared(prepared.merge);
    }
    if prepared.complete && prepared.reduced.is_none() && !app.px.fxx.mfx.is_unavailable() {
        app.px.fxx.rack_sync.applied(state);
    }
    stop_after_merge(app, stop);
}

/// MERGE FX has dropped: "Stop playing the operating deck after MERGE FX finishes".
fn stop_after_merge(app: &mut App, stop: Vec<usize>) {
    for d in stop {
        if (d as u8) < app.deck_count() {
            app.with_deck(d as u8, |a| {
                if a.player.state.lock().playing {
                    a.play_pause();
                }
            });
        }
    }
}

/// rekordbox lays the FX panel out in design units, 1280 across (`EffectPanelLayout`,
/// `SimpleMultiFxUnitLayout`, `SimpleSingleFxUnitLayout`, `SimpleReleaseFxLayout`,
/// `SimpleBPMController`, `SingleCFXDefaultSimple`, `MultiCFXSimple`, `MultiCfxControlSimple`):
/// x and width are scaled with the panel's width, y and height are not.
#[derive(Clone, Copy)]
struct Lay {
    x0: f32,
    y0: f32,
    k: f32,
}

impl Lay {
    /// A control's rectangle, as rekordbox's `resized` functions round it: the left edge down
    /// and the right edge up to whole points.
    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_max(
            pos2(self.x0 + (x * self.k).floor(), self.y0 + y),
            pos2(self.x0 + ((x + w) * self.k).ceil(), self.y0 + y + h),
        )
    }

    /// A panel inside this one (`x`, `w` in this panel's units): its own controls are scaled
    /// by its rounded width over its design width.
    fn sub(&self, x: f32, w: f32) -> Lay {
        let r = self.r(x, 0.0, w, 0.0);
        Lay {
            x0: r.min.x,
            y0: self.y0,
            k: r.width() / w,
        }
    }
}

/// The colour of the panel's `<` `>` arrows (measured on reference performance/06).
const ARROW: egui::Color32 = hex(0x888888);
const ARROW_OFF: egui::Color32 = hex(0x464646);
/// The outline of the buttons that are not lit (RELEASE FX, TAP, USER).
const OUTLINE: egui::Color32 = hex(0x646464);

fn small(
    ui: &mut Ui,
    r: Rect,
    id: impl std::hash::Hash,
    label: &str,
    lit: bool,
    enabled: bool,
) -> egui::Response {
    let resp = ui.interact(
        r,
        ui.id().with(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter();
    let fill = match (lit, enabled) {
        (true, true) => BLUE.c(),
        (true, false) => BLUE.c().gamma_multiply(0.45),
        (false, _) => crate::ui_feel::hl_if(&resp, enabled, gy(0x282828), lighten(BTN.c())),
    };
    p.rect_filled(r, 2.0, fill);
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        caps(9.0),
        if enabled { WHITE.c() } else { OFF.c() },
    );
    resp
}

/// A button with an outline when it is not the chosen one (AUTO / TAP, DEFAULT / USER).
fn choice(
    ui: &mut Ui,
    r: Rect,
    id: impl std::hash::Hash,
    label: &str,
    lit: bool,
) -> egui::Response {
    let resp = ui.interact(r, ui.id().with(id), Sense::click());
    let p = ui.painter();
    p.rect_filled(
        r,
        2.0,
        if lit {
            BLUE.c()
        } else {
            crate::ui_feel::hl(&resp, gy(0x1E1E1E), lighten(BTN.c()))
        },
    );
    if !lit {
        p.rect_stroke(
            r,
            2.0,
            Stroke::new(1.0_f32, OUTLINE),
            egui::StrokeKind::Inside,
        );
    }
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        caps(9.0),
        WHITE.c(),
    );
    resp
}

/// The FX panel's knob, as rekordbox draws it (measured on reference performance/06): a ring
/// 17.5 pt across (`rad` 7.6), open at the bottom, blue from its start to the value
/// (`bipolar`: from the centre to the value), and a white mark at the value. Drag up or down
/// to turn (a full sweep over 150 pt), double click for `reset`. Returns the new value when
/// it changed.
fn fx_knob_r(
    ui: &mut Ui,
    c: egui::Pos2,
    rad: f32,
    id: impl std::hash::Hash,
    value: f32,
    reset: f32,
    bipolar: bool,
) -> (Option<f32>, bool) {
    let p = ui.painter().clone();
    let resp = ui.interact(
        Rect::from_center_size(c, vec2(rad * 2.0 + 7.0, rad * 2.0 + 7.0)),
        ui.id().with(id),
        Sense::click_and_drag(),
    );
    let mut out = None;
    if resp.double_clicked() {
        out = Some(reset);
    } else if resp.dragged() {
        let dy = crate::ui_feel::knob_dy(ui, &resp);
        if dy != 0.0 {
            out = Some((value - dy / 150.0).clamp(0.0, 1.0));
        }
    }
    let v = out.unwrap_or(value);
    crate::ui_feel::grab_cursor(&resp);
    crate::ui_feel::knob_readout(
        ui,
        &resp,
        egui::pos2(c.x, c.y - rad + 6.0),
        v,
        if bipolar { 0.5 } else { -1.0 },
    );
    let v = crate::ui_feel::knob_shown(&resp, v);
    let ang = |x: f32| (-225.0 + 270.0 * x).to_radians();
    let arc = |a: f32, b: f32| -> Vec<egui::Pos2> {
        (0..=32)
            .map(|i| {
                let t = ang(a + (b - a) * i as f32 / 32.0);
                c + vec2(t.cos(), t.sin()) * rad
            })
            .collect()
    };
    let active = resp.hovered() || resp.dragged();
    p.add(egui::Shape::line(
        arc(0.0, 1.0),
        Stroke::new(
            2.4_f32,
            crate::ui_feel::hot_col(&resp, gy(0x323232), gy(0x464646)),
        ),
    ));
    let from = if bipolar { 0.5 } else { 0.0 };
    if (v - from).abs() > 0.012 {
        p.add(egui::Shape::line(arc(from, v), Stroke::new(2.4_f32, BLUE)));
    }
    let a = ang(v);
    p.line_segment(
        [
            c + vec2(a.cos(), a.sin()) * (rad - 2.4),
            c + vec2(a.cos(), a.sin()) * (rad + 2.0),
        ],
        Stroke::new(2.0_f32, WHITE),
    );
    (out, active)
}

fn fx_knob(
    ui: &mut Ui,
    c: egui::Pos2,
    id: impl std::hash::Hash,
    value: f32,
    reset: f32,
    bipolar: bool,
) -> Option<f32> {
    fx_knob_r(ui, c, 7.6, id, value, reset, bipolar).0
}

/// A mode button: three dots (multi) or one (single), lit for the mode in use.
fn mode_button(
    ui: &mut Ui,
    r: Rect,
    id: impl std::hash::Hash,
    dots: i32,
    lit: bool,
    tooltip: &str,
) -> bool {
    let resp = ui.interact(r, ui.id().with(id), Sense::click());
    let p = ui.painter();
    if lit {
        p.rect_filled(r, 2.0, BLUE);
    } else {
        p.rect_filled(
            r,
            2.0,
            crate::ui_feel::hl(&resp, gy(0x181818), lighten(BTN.c())),
        );
        p.rect_stroke(
            r,
            2.0,
            Stroke::new(1.0_f32, gy(0x646464)),
            egui::StrokeKind::Inside,
        );
    }
    for k in 0..dots {
        p.circle_filled(
            r.center() + vec2((k as f32 - (dots - 1) as f32 / 2.0) * 5.3, 0.0),
            1.8,
            WHITE,
        );
    }
    let clicked = resp.clicked();
    let _ = resp.on_hover_text(tooltip);
    clicked
}

/// The read-out of a single-mode knob (rekordbox: most are the position as 0..100; PITCH
/// runs -100..+100 with a dead zone around 0; STAGE is the number of stages).
pub fn knob_text(label: &str, v: f32) -> String {
    match label {
        "PITCH" => {
            let x = ((v - 0.5) * 200.0).round();
            if x.abs() < 2.5 {
                "0".into()
            } else {
                format!("{x:+.0}")
            }
        }
        "STAGE" => format!("{}", {
            let (l, r) = fx::phaser_stages(v);
            l.max(r)
        }),
        _ => format!("{:.0}", v * 100.0),
    }
}

/// The effect's name (on/off), its list, LEVEL/DEPTH and `<` value `>`: a multi slot
/// (`s` 0..2, `dx` its offset in design units) or single mode's effect (`s` 3).
fn slot(app: &mut App, ui: &mut Ui, u: usize, s: usize, l: Lay, dx: f32) {
    let p = ui.painter().clone();
    // (The slots are laid out inside the unit's effect panel, 283 wide from 157.)
    let l = l.sub(157.0, 283.0);
    let l = Lay {
        x0: l.x0 - 157.0 * l.k,
        ..l
    };
    let single = s == 3;
    let sp = if single {
        app.px.fx[u].params.one
    } else {
        app.px.fx[u].params.slots[s]
    };
    let mut name_r = l.r(163.0 + dx, 2.0, 70.0, 18.0);
    name_r.max.x -= 2.0;
    let nresp = ui.interact(name_r, ui.id().with(("fxname", u, s)), Sense::click());
    p.rect_filled(
        name_r,
        2.0,
        if sp.on {
            BLUE.c()
        } else {
            crate::ui_feel::hl(&nresp, BTN.c(), lighten(BTN.c()))
        },
    );
    p.text(
        name_r.center(),
        Align2::CENTER_CENTER,
        fx::name(sp.kind),
        caps(8.75),
        WHITE.c(),
    );
    if tip(nresp, app, "Turns the effect on/off.").clicked() {
        app.px.fx[u].hardware_slots[s] = false;
        let f = &mut app.px.fx[u].params;
        if single {
            f.one.on = !sp.on
        } else {
            f.slots[s].on = !sp.on
        }
    }
    let list_r = l.r(233.0 + dx, 2.0, 16.0, 18.0);
    let lresp = ui.interact(list_r, ui.id().with(("fxlist", u, s)), Sense::click());
    p.rect_filled(
        list_r,
        2.0,
        crate::ui_feel::hl(&lresp, BTN.c(), lighten(BTN.c())),
    );
    crate::icons_player::chevron_down(&p, list_r.center() + vec2(0.0, 0.0), 0.85, WHITE.c());
    crate::ui_browser::dropdown(ui, &lresp, &format!("fxpop{u}{s}"), |ui| {
        egui::ScrollArea::vertical()
            .max_height(420.0)
            .show(ui, |ui| {
                // (rekordbox draws a line before the last nine, its "FX+ pack".)
                let n = fx::list(single).count();
                for (i, info) in fx::list(single).enumerate() {
                    if i + 9 == n {
                        ui.separator();
                    }
                    if ui
                        .selectable_label(sp.kind == info.kind, info.name)
                        .clicked()
                    {
                        app.px.fx[u].set_kind(s, info.kind);
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
    });
    // LEVEL/DEPTH, then `<` value `>`.
    if let Some(v) = fx_knob(
        ui,
        l.r(167.0 + dx, 25.0, 20.0, 20.0).center(),
        ("fxlevel", u, s),
        sp.level,
        0.5,
        false,
    ) {
        let f = &mut app.px.fx[u].params;
        if single {
            f.one.level = v
        } else {
            f.slots[s].level = v
        }
    }
    let table = fx::beat_table(sp.kind).0;
    let idx = if single {
        app.px.fx[u].one_idx
    } else {
        app.px.fx[u].idx[s]
    }
    .min(table.len().saturating_sub(1));
    let (can_down, can_up) = (idx > 0, idx + 1 < table.len());
    let down = ui.interact(
        l.r(190.0 + dx, 29.0, 15.0, 16.0),
        ui.id().with(("fxdown", u, s)),
        Sense::click(),
    );
    crate::icons_player::chevron_left(
        &p,
        pos2(down.rect.min.x + 8.5, down.rect.center().y),
        1.15,
        if can_down { ARROW } else { ARROW_OFF },
    );
    if down.clicked() && can_down {
        app.px.fx[u].set_index(s, idx - 1);
    }
    p.text(
        l.r(192.0 + dx, 29.0, 56.0, 16.0).center(),
        Align2::CENTER_CENTER,
        sp.time_ms.map_or_else(
            || fx::value_text(sp.kind, sp.value),
            |ms| format!("{ms:.0} ms"),
        ),
        bold(9.0),
        if table.is_empty() { OFF.c() } else { WHITE.c() },
    );
    let up = ui.interact(
        l.r(235.0 + dx, 29.0, 15.0, 16.0),
        ui.id().with(("fxup", u, s)),
        Sense::click(),
    );
    crate::icons_player::chevron_right(
        &p,
        pos2(up.rect.min.x + 6.0, up.rect.center().y),
        1.15,
        if can_up { ARROW } else { ARROW_OFF },
    );
    if up.clicked() && can_up {
        app.px.fx[u].set_index(s, idx + 1);
    }
}

/// Single mode's own controls at rekordbox's places: for each of the two parameters a label,
/// a small knob under it and its button beside the knob; the snapshot button at the right.
/// While a knob is under the pointer its label shows the value.
fn single_controls(app: &mut App, ui: &mut Ui, u: usize, l: Lay) {
    let p = ui.painter().clone();
    let l = l.sub(157.0, 283.0);
    let l = Lay {
        x0: l.x0 - 157.0 * l.k,
        ..l
    };
    let sp = app.px.fx[u].params.one;
    let labels = fx::info_of(sp.kind).labels;
    for k in 0..2usize {
        let dx = k as f32 * 88.0;
        let label = labels[k];
        let kc = l.r(267.0 + dx, 29.0, 16.0, 16.0).center();
        let lr = l.r(249.0 + dx, 14.0, 56.0, 11.0);
        if label.is_empty() {
            p.circle_stroke(kc, 6.0, Stroke::new(2.4_f32, gy(0x282828)));
        } else {
            // (PITCH, FILTER and the like rest at their centre: the blue runs from there.)
            let bipolar = matches!(
                label,
                "PITCH" | "FILTER" | "SWING" | "LR RATIO" | "LOW / HI CUT" | "SPEED" | "TIME"
            );
            let (v, active) = fx_knob_r(ui, kc, 6.0, ("fxknob", u, k), sp.knob[k], 0.5, bipolar);
            if let Some(v) = v {
                app.px.fx[u].params.one.knob[k] = v;
            }
            let shown = v.unwrap_or(sp.knob[k]);
            p.text(
                lr.center(),
                Align2::CENTER_CENTER,
                if active {
                    fx::single_knob_text(sp.kind, k, shown)
                } else {
                    label.to_string()
                },
                caps(8.0),
                WHITE.c(),
            );
        }
        let label = labels[2 + k];
        if label.is_empty() {
            continue;
        }
        let mut r = l.r(
            287.0 + dx + if k == 1 { 5.0 } else { 0.0 },
            28.0 - k as f32,
            50.0,
            18.0,
        );
        r.max.x -= 2.0;
        let resp = ui.interact(r, ui.id().with(("fxbtn", u, k)), Sense::click());
        p.rect_filled(
            r,
            2.0,
            if sp.btn[k] {
                BLUE.c()
            } else {
                crate::ui_feel::hl(&resp, BTN.c(), lighten(BTN.c()))
            },
        );
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            label,
            caps(8.0),
            WHITE.c(),
        );
        if resp.clicked() {
            app.px.fx[u].params.one.btn[k] = !sp.btn[k];
        }
    }
    // Snapshot: keeps the two knobs and the two buttons for this effect (LEVEL/DEPTH is not
    // kept, as in rekordbox). Lit while the controls are as saved.
    let r = l.r(415.0, 2.0, 20.0, 18.0);
    let now: Snap = (sp.knob[0], sp.knob[1], sp.btn[0], sp.btn[1]);
    let saved = app.px.fx[u].snaps[pos(sp.kind)] == Some(now);
    let resp = ui.interact(r, ui.id().with(("fxsnap", u)), Sense::click());
    p.rect_filled(r, 2.0, crate::ui_feel::hl(&resp, BTN.c(), lighten(BTN.c())));
    let c = if saved { hex(0x3C8CFF) } else { WHITE.c() };
    let body = Rect::from_center_size(r.center() + vec2(0.0, 0.5), vec2(12.0, 8.0));
    p.rect_stroke(body, 1.5, Stroke::new(1.0_f32, c), egui::StrokeKind::Inside);
    p.circle_stroke(body.center(), 2.0, Stroke::new(1.0_f32, c));
    p.rect_filled(
        Rect::from_min_size(pos2(body.min.x + 2.0, body.min.y - 1.5), vec2(4.0, 1.5)),
        0.0,
        c,
    );
    if resp.clicked() {
        app.px.fx[u].snaps[pos(sp.kind)] = Some(now);
    }
    let _ = resp
        .on_hover_text("Snapshot: saves the positions of the knobs and buttons for this effect.");
}

/// The FX row: FX1 in the left half of `r`, FX2 in the right half; under it the CFX row and,
/// when MERGE FX is enabled (and `r` is `fx_h` tall), MERGE FX's row.
pub fn panel(app: &mut App, ui: &mut Ui, r: Rect) {
    let p = ui.painter().clone();
    let full = r;
    // (rekordbox: 3 pt of black above the Beat FX row and between it and the CFX row.)
    // (Measured on the reference: 1 pt of black, the 49 pt Beat FX row, 3 pt of black, the
    // 24 pt CFX row at 53.)
    p.rect_filled(full, 0.0, BG);
    let r = Rect::from_min_max(pos2(r.min.x, r.min.y + 1.0), pos2(r.max.x, r.min.y + 50.0));
    // (View > Layout > Effect Panel: BEAT FX, SOUND COLOR FX or both rows.)
    let (beat_row, color_row) = app.prefs.rb.fx_rows();
    let top = if beat_row { 53.0 } else { 0.0 };
    let bottom = Rect::from_min_max(
        pos2(full.min.x, full.min.y + top),
        pos2(full.max.x, full.min.y + top + 24.0),
    );
    if color_row {
        cfx_row(app, ui, bottom);
    }
    if app.prefs.fx.mfx.enabled {
        mfx_row(app, ui, merge_row(full));
    }
    if !beat_row {
        return;
    }
    p.rect_filled(r, 0.0, gy(0x1E1E1E));
    let whole = Lay {
        x0: full.min.x,
        y0: full.min.y + 1.0,
        k: full.width() / 1280.0,
    };
    let k = whole.k;
    p.rect_filled(
        Rect::from_min_max(
            pos2(whole.r(0.0, 0.0, 639.0, 0.0).max.x, full.min.y),
            pos2(whole.r(641.0, 0.0, 1.0, 0.0).min.x, full.min.y + 50.0),
        ),
        0.0,
        BG,
    );
    let master_release = app.prefs.fx.effect.release_units == 1;
    for u in 0..2usize {
        let l = whole.sub(if u == 0 { 0.0 } else { 641.0 }, 639.0);
        let _ = k;
        p.text(
            pos2(l.x0 + 10.5, l.y0 + 12.0),
            Align2::LEFT_CENTER,
            format!("FX{}", u + 1),
            bold(12.5),
            gy(0x8C8C8C),
        );
        if u == 0 {
            if let Some((name, decks)) = app.midi.numark_fx.active() {
                let badge = l.r(4.0, 25.0, 56.0, 17.0);
                p.rect_filled(badge, 2.0, BLUE.c());
                p.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    name,
                    caps(8.75 * l.k.min(1.0)),
                    WHITE.c(),
                );
                let _ = ui
                    .interact(badge, ui.id().with("numark_fx"), Sense::hover())
                    .on_hover_ui(|ui| {
                        let targets = decks
                            .iter()
                            .enumerate()
                            .filter(|(_, on)| **on)
                            .map(|(i, _)| (i + 1).to_string())
                            .collect::<Vec<_>>();
                        ui.label(format!("Mixtrack {name} on deck {}", targets.join(" + ")));
                        ui.label("Centre both paddles to restore the FX1 panel settings.");
                    });
            }
        }
        // Assign: decks, the sampler (S) and the master (M alone, as in rekordbox: lighting M
        // clears the others, lighting another clears M). Decks 3 and 4 exist in the 4-deck
        // layout.
        let four = app.deck_count() == 4;
        let labels = [
            ("1", Some(0usize)),
            ("2", Some(1)),
            ("S", Some(fx::SAMPLER)),
            ("3", if four { Some(2) } else { None }),
            ("4", if four { Some(3) } else { None }),
            ("M", Some(fx::MASTER)),
        ];
        for (i, (label, ch)) in labels.iter().enumerate() {
            let br = l.r(
                65.0 + (i % 3) as f32 * 18.0,
                8.0 + (i / 3) as f32 * 18.0,
                17.0,
                17.0,
            );
            let lit = ch.map(|c| app.px.fx[u].params.assign[c]).unwrap_or(false);
            let resp = small(ui, br, ("fxassign", u, i), label, lit, ch.is_some());
            if let Some(c) = ch {
                if resp.clicked() {
                    let a = &mut app.px.fx[u].params.assign;
                    a[*c] = !a[*c];
                    if a[*c] {
                        if *c == fx::MASTER {
                            for (i, d) in a.iter_mut().enumerate() {
                                if i != fx::MASTER {
                                    *d = false;
                                }
                            }
                        } else {
                            a[fx::MASTER] = false;
                        }
                    }
                }
            } else {
                let _ = resp.on_hover_text("Decks 3 and 4 are in the 4Deck layout.");
            }
        }
        // Mode: multi (three effects) or single (one effect with five parameters).
        let single = app.px.fx[u].params.single;
        if mode_button(
            ui,
            l.r(134.0, 5.0, 20.0, 20.0).shrink(0.75),
            ("fxmulti", u),
            3,
            !single,
            "Beat FX multi-mode:\nThis mode allows to use up to three effects simultaneously.",
        ) {
            app.px.fx[u].params.single = false;
        }
        if mode_button(
            ui,
            l.r(134.0, 25.0, 20.0, 20.0).shrink(0.75),
            ("fxsingle", u),
            1,
            single,
            "Beat FX single-mode:\nThis mode allows to use one effect with five parameters.",
        ) {
            app.px.fx[u].params.single = true;
        }
        if single {
            slot(app, ui, u, 3, l, 0.0);
            single_controls(app, ui, u, l);
        } else {
            for (s, dx) in [0.0, 95.0, 188.0].into_iter().enumerate() {
                slot(app, ui, u, s, l, dx);
            }
        }

        // RELEASE FX: held while the name is pressed. With Unit Number 1 there is one, the
        // master's, in FX1.
        let rl = l.sub(441.0, 99.0);
        if master_release && u == 1 {
            app.px.fx[u].params.release = None;
        } else {
            let rk = app.px.fx[u].release_kind.min(2) as usize;
            let rel_r = rl.r(15.0, 4.0, 66.0, 18.0).shrink2(vec2(0.5, 0.0));
            let rresp = ui.interact(rel_r, ui.id().with(("fxrel", u)), Sense::click_and_drag());
            let held = rresp.is_pointer_button_down_on();
            p.rect_filled(rel_r, 2.0, gy(0x1E1E1E));
            let press = crate::ui_feel::press(&rresp);
            p.rect_stroke(
                rel_r,
                2.0,
                Stroke::new(1.0_f32, crate::motion::mix(OUTLINE.into(), BLUE.c(), press)),
                egui::StrokeKind::Inside,
            );
            p.text(
                rel_r.center(),
                Align2::CENTER_CENTER,
                fx::RELEASE[rk].0,
                caps(8.75),
                crate::motion::mix(WHITE.c(), hex(0x3C8CFF), press),
            );
            let ridx = app.px.fx[u].release_idx[rk].min(fx::RELEASE_BEATS.len() - 1);
            app.px.fx[u].params.release = if held {
                Some((rk as u8, fx::RELEASE_BEATS[ridx]))
            } else {
                app.px.fx[u].hardware_release.or(app.px.fx[u].key_release)
            };
            if held {
                ui.ctx().request_repaint();
            }
            let _ = rresp.on_hover_text(if master_release {
                "MASTER RELEASE FX: on while the button is held."
            } else {
                "RELEASE FX: on while the button is held."
            });
            let mut lr = rl.r(81.0, 4.0, 16.0, 18.0).shrink2(vec2(0.0, 0.5));
            lr.min.x += 1.5;
            let rlresp = ui.interact(lr, ui.id().with(("fxrellist", u)), Sense::click());
            p.rect_filled(
                lr,
                2.0,
                crate::ui_feel::hl(&rlresp, BTN.c(), lighten(BTN.c())),
            );
            crate::icons_player::chevron_down(&p, lr.center(), 0.85, WHITE.c());
            crate::ui_browser::dropdown(ui, &rlresp, &format!("fxrelpop{u}"), |ui| {
                for (i, (name, _)) in fx::RELEASE.iter().enumerate() {
                    if ui.selectable_label(rk == i, *name).clicked() {
                        app.px.fx[u].release_kind = i as u8;
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
            let rd = ui.interact(
                rl.r(20.0, 26.0, 15.0, 16.0),
                ui.id().with(("fxreldown", u)),
                Sense::click(),
            );
            crate::icons_player::chevron_left(
                &p,
                pos2(rd.rect.min.x + 8.5, rd.rect.center().y),
                1.15,
                if ridx > 0 { ARROW } else { ARROW_OFF },
            );
            if rd.clicked() && ridx > 0 {
                app.px.fx[u].release_idx[rk] = ridx - 1;
            }
            p.text(
                rl.r(22.0, 26.0, 56.0, 16.0).center() - vec2(0.0, 0.5),
                Align2::CENTER_CENTER,
                fx::beat_text(fx::RELEASE_BEATS[ridx], false),
                bold(8.5),
                WHITE.c(),
            );
            let ru = ui.interact(
                rl.r(65.0, 26.0, 15.0, 16.0),
                ui.id().with(("fxrelup", u)),
                Sense::click(),
            );
            crate::icons_player::chevron_right(
                &p,
                pos2(ru.rect.min.x + 6.0, ru.rect.center().y),
                1.15,
                if ridx + 1 < fx::RELEASE_BEATS.len() {
                    ARROW
                } else {
                    ARROW_OFF
                },
            );
            if ru.clicked() && ridx + 1 < fx::RELEASE_BEATS.len() {
                app.px.fx[u].release_idx[rk] = ridx + 1;
            }
        }

        // FX tempo: AUTO (each channel's own tempo) or TAP.
        let bl = l.sub(540.0, 99.0);
        let auto = app.px.fx[u].auto;
        let mut ar = bl.r(6.0, 3.5, 88.0, 18.0).shrink2(vec2(0.5, 1.0));
        ar.max.x -= 0.75;
        if choice(ui, ar, ("fxauto", u), "AUTO", auto).clicked() {
            app.px.fx[u].auto = true;
        }
        let label = if auto {
            "TAP".to_string()
        } else {
            format!("TAP  {:.1}", app.px.fx[u].tap_bpm)
        };
        let mut tr = bl.r(6.0, 25.0, 88.0, 18.0).shrink2(vec2(0.5, 1.0));
        tr.max.x -= 0.75;
        let tresp = choice(ui, tr, ("fxtap", u), &label, !auto);
        if crate::ui_player::press_fired(ui, &tresp) {
            let now = ui.input(|i| i.time);
            let f = &mut app.px.fx[u];
            if f.auto {
                f.auto = false;
            }
            if let Some(b) = f.tap.tap(now) {
                f.tap_bpm = b;
            }
        }
    }
}

/// A COLOR knob (centre = off, with a small catch so it comes to rest there).
fn color_knob(app: &mut App, ui: &mut Ui, kc: egui::Pos2, c: usize) {
    let v = if c == fx::SAMPLER {
        app.px.sampler.cfx_color
    } else {
        app.px.cfx_color[c]
    };
    if let Some(nv) = fx_knob(ui, kc, ("cfxcolor", c), v, 0.5, true) {
        app.px.fxx.hardware_color[c] = false;
        app.px.fxx.touch_colour(c);
        let nv = if (nv - 0.5).abs() < 0.015 { 0.5 } else { nv };
        if c == fx::SAMPLER {
            app.px.sampler.cfx_color = nv;
        } else {
            app.px.cfx_color[c] = nv;
        }
    }
}

/// The CFX row at rekordbox's places. Single mode: DEFAULT / USER, the effect, PARAM, and a
/// COLOR knob per channel in the order S, 3, 1, 2, 4, M. Multi mode: PARAM, then per channel
/// its label, its effect (name = on/off, list) and its COLOR knob.
fn cfx_row(app: &mut App, ui: &mut Ui, r: Rect) {
    let p = ui.painter().clone();
    p.rect_filled(r, 0.0, gy(0x1E1E1E));
    let l = Lay {
        x0: r.min.x,
        y0: r.center().y - 12.0,
        k: r.width() / 1280.0,
    };
    let cy = r.center().y;
    p.text(
        pos2(r.min.x + 10.5, cy - 0.5),
        Align2::LEFT_CENTER,
        "CFX",
        bold(12.5),
        gy(0x8C8C8C),
    );
    let multi = app.px.fxx.cfx_multi;
    // (rekordbox's multi layout has the two mode buttons 26 x 24 at 70 and 101; the single
    // layout 18 x 18 at 70 and 90.)
    let (m1, m2) = if multi {
        (l.r(70.0, 3.0, 26.0, 18.0), l.r(101.0, 3.0, 26.0, 18.0))
    } else {
        (l.r(70.0, 3.0, 18.0, 18.0), l.r(90.0, 3.0, 18.0, 18.0))
    };
    if mode_button(
        ui,
        m1.shrink2(vec2(0.5, 0.0)),
        "cfxmulti",
        3,
        multi,
        "CFX multi-mode: an effect for each channel.",
    ) {
        app.px.fxx.cfx_multi = true;
    }
    if mode_button(
        ui,
        m2.shrink2(vec2(0.5, 0.0)),
        "cfxsingle",
        1,
        !multi,
        "CFX single-mode: one effect for all channels.",
    ) {
        app.px.fxx.cfx_multi = false;
    }
    // S (the sampler deck) is live when "Apply CFX to Sampler" is ticked in Preferences >
    // Controller > Effect; decks 3 and 4 in the 4-deck layout.
    let four = app.deck_count() == 4;
    let smp = if app.prefs.sampler.cfx_on_sampler {
        Some(fx::SAMPLER)
    } else {
        None
    };
    let channels = [
        ("S", smp),
        ("3", if four { Some(2usize) } else { None }),
        ("1", Some(0)),
        ("2", Some(1)),
        ("4", if four { Some(3) } else { None }),
        ("M", Some(4)),
    ];
    if multi {
        let pk = cfx_param_index(app);
        p.text(
            l.r(143.0, 1.0, 42.0, 22.0).center(),
            Align2::CENTER_CENTER,
            "PARAM",
            caps(9.0),
            WHITE.c(),
        );
        if let Some(v) = fx_knob(
            ui,
            l.r(185.0, 1.0, 22.0, 22.0).center(),
            "cfxparam",
            app.px.fxx.cfx_params[pk],
            0.5,
            false,
        ) {
            set_cfx_param(app, v);
        }
        for (i, (label, ch)) in channels.into_iter().enumerate() {
            let c = Lay {
                x0: l.x0 + [227.0, 366.0, 505.0, 644.0, 783.0, 922.0][i] * l.k,
                ..l
            };
            p.text(
                c.r(0.0, 0.0, 20.0, 24.0).center(),
                Align2::CENTER_CENTER,
                label,
                caps(10.0),
                if ch.is_some() { WHITE.c() } else { OFF.c() },
            );
            let kc = c.r(110.0, 1.0, 22.0, 22.0).center();
            let Some(ch) = ch else {
                p.circle_stroke(kc, 7.6, Stroke::new(2.4_f32, gy(0x282828)));
                continue;
            };
            let kind = app.px.fxx.cfx_multi_kind[ch];
            let on = app.px.fxx.cfx_multi_on[ch];
            let er = c.r(21.0, 3.0, 68.0, 18.0).shrink2(vec2(0.5, 0.0));
            let eresp = ui.interact(er, ui.id().with(("cfxmname", ch)), Sense::click());
            p.rect_filled(
                er,
                2.0,
                if on {
                    BLUE.c()
                } else {
                    crate::ui_feel::hl(&eresp, BTN.c(), lighten(BTN.c()))
                },
            );
            p.text(
                er.center(),
                Align2::CENTER_CENTER,
                crate::cfx::name(kind),
                caps(9.0),
                WHITE.c(),
            );
            if eresp.clicked() {
                app.px.fxx.cfx_multi_on[ch] = !on;
                app.px.fxx.touch_colour(ch);
            }
            let _ = eresp.on_hover_text("Turns the effect on/off.");
            let lr = c.r(89.0, 3.0, 18.0, 18.0).shrink2(vec2(0.5, 0.0));
            let lresp = ui.interact(lr, ui.id().with(("cfxmlist", ch)), Sense::click());
            p.rect_filled(
                lr,
                2.0,
                crate::ui_feel::hl(&lresp, BTN.c(), lighten(BTN.c())),
            );
            crate::icons_player::chevron_down(&p, lr.center() + vec2(0.0, 0.5), 1.0, WHITE.c());
            crate::ui_browser::dropdown(ui, &lresp, &format!("cfxmpop{ch}"), |ui| {
                for (name, kd) in crate::cfx::LIST {
                    let Some(kd) = kd else { continue };
                    if ui.selectable_label(kind == kd, name).clicked() {
                        app.px.fxx.cfx_multi_kind[ch] = kd;
                        app.px.fxx.cfx_bypassed = false;
                        app.px.fxx.touch_colour(ch);
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
            color_knob(app, ui, kc, ch);
        }
        return;
    }
    // DEFAULT (the mixer's effects: FILTER without hardware) / USER (the chosen effect).
    let user = app.px.cfx_user;
    if choice(
        ui,
        l.r(152.0, 3.5, 66.0, 16.0).shrink2(vec2(0.5, 0.0)),
        "cfxdefault",
        "DEFAULT",
        !user,
    )
    .clicked()
    {
        app.px.fxx.cfx_bypassed = false;
        app.px.cfx_user = false;
        app.px.cfx_param = app.px.fxx.cfx_params[crate::cfx::DEFAULT_LIST[0] as usize];
    }
    if choice(
        ui,
        l.r(220.0, 3.5, 66.0, 16.0).shrink2(vec2(0.5, 0.0)),
        "cfxuser",
        "USER",
        user,
    )
    .clicked()
    {
        app.px.fxx.cfx_bypassed = false;
        app.px.cfx_user = true;
        app.px.cfx_param = app.px.fxx.cfx_params[app.px.cfx_kind as usize % 9];
    }
    // The effect: FILTER in DEFAULT; in USER a click lists the nine types.
    let kind = if user {
        app.px.cfx_kind
    } else {
        crate::cfx::DEFAULT_LIST[0]
    };
    let mut er = l.r(323.0, 4.0, 58.0, 16.0);
    er.min.x += 1.0;
    er.max.x -= 4.0;
    let eresp = ui.interact(er, ui.id().with("cfxeffect"), Sense::click());
    p.rect_filled(er, 2.0, gy(0x1E1E1E));
    p.rect_stroke(
        er,
        2.0,
        Stroke::new(0.75_f32, BLUE),
        egui::StrokeKind::Inside,
    );
    p.text(
        er.center(),
        Align2::CENTER_CENTER,
        crate::cfx::name(kind),
        caps(9.0),
        WHITE.c(),
    );
    if user {
        crate::icons_player::chevron_down(
            &p,
            l.r(381.0, 4.0, 16.0, 16.0).center() + vec2(0.0, 0.5),
            1.0,
            WHITE.c(),
        );
        let aresp = ui.interact(
            l.r(381.0, 4.0, 16.0, 16.0),
            ui.id().with("cfxeffectlist"),
            Sense::click(),
        );
        let resp = eresp.union(aresp);
        crate::ui_browser::dropdown(ui, &resp, "cfxpop", |ui| {
            for (name, kd) in crate::cfx::LIST {
                let Some(kd) = kd else { continue };
                if ui.selectable_label(kind == kd, name).clicked() {
                    app.px.cfx_kind = kd;
                    // (Each effect keeps its own PARAM.)
                    app.px.cfx_param = app.px.fxx.cfx_params[kd as usize % 9];
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        });
    }
    p.text(
        l.r(439.0, 1.0, 42.0, 22.0).center(),
        Align2::CENTER_CENTER,
        "PARAM",
        caps(9.0),
        WHITE.c(),
    );
    if let Some(v) = fx_knob(
        ui,
        l.r(481.0, 1.0, 22.0, 22.0).center(),
        "cfxparam",
        app.px.cfx_param,
        0.5,
        false,
    ) {
        set_cfx_param(app, v);
    }
    for (i, (label, ch)) in channels.into_iter().enumerate() {
        p.text(
            l.r(
                [538.0, 618.0, 698.0, 777.0, 857.0, 937.0][i],
                0.0,
                21.0,
                24.0,
            )
            .center(),
            Align2::CENTER_CENTER,
            label,
            caps(10.0),
            if ch.is_some() { WHITE.c() } else { OFF.c() },
        );
        let kc = l
            .r(
                [560.0, 640.0, 720.0, 799.0, 879.0, 959.0][i],
                1.0,
                22.0,
                22.0,
            )
            .center();
        match ch {
            Some(c) => color_knob(app, ui, kc, c),
            None => {
                p.circle_stroke(kc, 7.6, Stroke::new(2.4_f32, gy(0x282828)));
            }
        }
    }
}

/// MERGE FX's row: per unit (left for decks 1 / 3, right for decks 2 / 4) the deck buttons
/// (18 x 18 at 64 and 84), the MERGE FX selector (86 wide at 120), ON and the knob; at the
/// right end the sample volume and the settings. The first three are rekordbox's places
/// (`MFXUnitPanel::resized`); where its ON button and knob sit was not read, and there is no
/// capture of this panel.
fn mfx_row(app: &mut App, ui: &mut Ui, r: Rect) {
    use crate::mfx;
    let p = ui.painter().clone();
    p.rect_filled(r, 0.0, gy(0x1E1E1E));
    let l = Lay {
        x0: r.min.x,
        y0: r.center().y - 12.0,
        k: r.width() / 1280.0,
    };
    p.text(
        pos2(r.min.x + 10.5, r.center().y - 0.5),
        Align2::LEFT_CENTER,
        "MFX",
        bold(12.5),
        gy(0x8C8C8C),
    );
    let four = app.deck_count() == 4;
    for u in 0..2usize {
        let h = Lay {
            x0: l.x0 + u as f32 * 400.0 * l.k,
            ..l
        };
        for (i, upper) in [false, true].into_iter().enumerate() {
            let deck = u + if upper { 2 } else { 0 };
            let lit = app.prefs.fx.mfx.upper[u] == upper;
            let enabled = mfx::can_assign(&app.px.fxx.mfx.units[u], upper, four);
            let resp = small(
                ui,
                h.r(64.0 + i as f32 * 20.0, 3.0, 18.0, 18.0),
                ("mfxdeck", u, i),
                &format!("{}", deck + 1),
                lit,
                enabled,
            );
            if enabled && !lit && resp.clicked() {
                mfx::assign(app, u, upper);
            }
        }
        let sel = app.prefs.fx.mfx.select[u].min(3) as usize;
        let sr = h.r(120.0, 3.0, 86.0, 18.0);
        let sresp = ui.interact(sr, ui.id().with(("mfxsel", u)), Sense::click());
        p.rect_filled(
            sr,
            2.0,
            crate::ui_feel::hl(&sresp, BTN.c(), lighten(BTN.c())),
        );
        p.text(
            pos2(sr.min.x + 6.0, sr.center().y),
            Align2::LEFT_CENTER,
            format!("MERGE FX {}", sel + 1),
            caps(9.0),
            WHITE.c(),
        );
        crate::icons_player::chevron_down(
            &p,
            pos2(sr.max.x - 8.0, sr.center().y + 0.5),
            1.0,
            WHITE.c(),
        );
        let names: Vec<String> = (0..4)
            .map(|i| {
                format!(
                    "MERGE FX {}   {}",
                    i + 1,
                    mfx::PRESETS[app.prefs.fx.mfx.preset[i].min(7) as usize].0
                )
            })
            .collect();
        crate::ui_browser::dropdown(ui, &sresp, &format!("mfxselpop{u}"), |ui| {
            for (i, n) in names.iter().enumerate() {
                if ui.selectable_label(sel == i, n).clicked() {
                    app.prefs.fx.mfx.select[u] = i as u8;
                    app.save_prefs();
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        });
        let on = app.px.fxx.mfx.units[u].on;
        let or = h.r(212.0, 3.0, 44.0, 18.0);
        let available = mfx::can_toggle(app, u);
        let oresp = ui.interact(or, ui.id().with(("mfxon", u)), Sense::click());
        let busy = app.px.fxx.mfx.units[u].phase_on && !on;
        p.rect_filled(
            or,
            2.0,
            if on {
                BLUE.c()
            } else if busy {
                hex(0x1E468C)
            } else {
                crate::ui_feel::hl(&oresp, BTN.c(), lighten(BTN.c()))
            },
        );
        p.text(
            or.center(),
            Align2::CENTER_CENTER,
            "ON",
            caps(9.0),
            if available { WHITE.c() } else { OFF.c() },
        );
        let hint = if available {
            "MERGE FX ON/OFF (Shift + click: cancel)"
        } else {
            "Select a visible deck before starting MERGE FX. Shift + click cancels a release."
        };
        if oresp.on_hover_text(hint).clicked() {
            let shift = ui.input(|i| i.modifiers.shift);
            mfx::toggle(app, u, shift);
        }
        let kv = app.px.fxx.mfx.units[u].knob;
        if let Some(v) = fx_knob(
            ui,
            h.r(266.0, 1.0, 22.0, 22.0).center(),
            ("mfxknob", u),
            0.5 + 0.5 * kv,
            0.5,
            true,
        ) {
            if on {
                app.px.fxx.mfx.units[u].knob = (v - 0.5) * 2.0;
            }
        }
        let comps = app.prefs.fx.mfx.comps[sel];
        p.text(
            pos2(h.r(296.0, 0.0, 1.0, 24.0).min.x, r.center().y),
            Align2::LEFT_CENTER,
            format!("{} + {}", mfx::name(comps[0]), mfx::name(comps[1])),
            FontId::proportional(8.5),
            DIM2.c(),
        );
    }
    // Sample volume (-12 .. +12 dB) and the settings.
    let vol = app.prefs.fx.mfx.volume;
    p.text(
        l.r(1092.0, 0.0, 60.0, 24.0).center(),
        Align2::CENTER_CENTER,
        "SAMPLE VOL",
        caps(8.0),
        WHITE.c(),
    );
    if let Some(v) = fx_knob(
        ui,
        l.r(1160.0, 1.0, 22.0, 22.0).center(),
        "mfxvol",
        (vol + 12.0) / 24.0,
        0.5,
        true,
    ) {
        app.prefs.fx.mfx.volume = ((v * 24.0 - 12.0) * 10.0).round() / 10.0;
        app.px
            .fxx
            .pending
            .get_or_insert_with(std::time::Instant::now);
    }
    p.text(
        l.r(1186.0, 0.0, 48.0, 24.0).center(),
        Align2::CENTER_CENTER,
        format!("{vol:+.1}dB"),
        bold(8.5),
        WHITE.c(),
    );
    let gr = l.r(1251.0, 3.0, 18.0, 18.0);
    let gresp = ui.interact(gr, ui.id().with("mfxsettings"), Sense::click());
    p.rect_filled(
        gr,
        2.0,
        crate::ui_feel::hl(&gresp, BTN.c(), lighten(BTN.c())),
    );
    let c = gr.center();
    p.circle_stroke(c, 3.2, Stroke::new(1.6_f32, WHITE));
    for i in 0..6 {
        let a = i as f32 * std::f32::consts::TAU / 6.0;
        p.line_segment(
            [
                c + vec2(a.cos(), a.sin()) * 4.0,
                c + vec2(a.cos(), a.sin()) * 5.6,
            ],
            Stroke::new(1.6_f32, WHITE),
        );
    }
    crate::ui_browser::dropdown(ui, &gresp, "mfxsettingspop", |ui| {
        // "MERGE FX Settings": for each of MERGE FX 1..4 a preset and its four parts.
        ui.set_min_width(640.0);
        ui.label(egui::RichText::new("MERGE FX Settings").strong()).on_hover_text(
            "Factory sounds are read from rekordbox/Sampler/MERGE FX in your Music folder. Place the original WAV files or MERGE FX.zip there, or set RECORDBOX_MERGE_FX_ARCHIVE to a local ZIP before starting recordbox. REPEAT SAMPLE and SAMPLER use the file you choose from a sampler bank."
        );
        egui::Grid::new("mfxgrid")
            .num_columns(6)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                ui.label("PRESET");
                for (title, _) in mfx::COLUMNS {
                    ui.label(title);
                }
                ui.end_row();
                for i in 0..4usize {
                    ui.label(format!("MERGE FX {}", i + 1));
                    let cur = app.prefs.fx.mfx.preset[i].min(7) as usize;
                    let custom = app.prefs.fx.mfx.comps[i] != mfx::PRESETS[cur].1;
                    egui::ComboBox::from_id_salt(("mfxpreset", i))
                        .width(110.0)
                        .selected_text(if custom {
                            format!("{} *", mfx::PRESETS[cur].0)
                        } else {
                            mfx::PRESETS[cur].0.to_string()
                        })
                        .show_ui(ui, |ui| {
                            for (k, (name, comps)) in mfx::PRESETS.iter().enumerate() {
                                if ui.selectable_label(cur == k && !custom, *name).clicked() {
                                    app.prefs.fx.mfx.preset[i] = k as u8;
                                    app.prefs.fx.mfx.comps[i] = *comps;
                                    app.prefs.fx.mfx.paths[i] = Default::default();
                                    app.save_prefs();
                                }
                            }
                        });
                    for (col, (_, ids)) in mfx::COLUMNS.iter().enumerate() {
                        let id = app.prefs.fx.mfx.comps[i][col];
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt(("mfxcomp", i, col))
                                .width(120.0)
                                .selected_text(mfx::name(id))
                                .show_ui(ui, |ui| {
                                    for k in ids.iter() {
                                        if ui.selectable_label(id == *k, mfx::name(*k)).clicked() {
                                            app.prefs.fx.mfx.comps[i][col] = *k;
                                            app.save_prefs();
                                        }
                                    }
                                });
                            // BUILD SAMPLE and DROP SAMPLE: the file of REPEAT SAMPLE / SAMPLER, from
                            // the sampler's slots (rekordbox's sample button and its menu).
                            if col == 1 || col == 3 {
                                mfx_sample_button(app, ui, i, col / 2, mfx::path_selectable(id));
                            }
                        });
                    }
                    if ui.button("RESET").clicked() {
                        app.prefs.fx.mfx.comps[i] = mfx::PRESETS[cur].1;
                        app.prefs.fx.mfx.paths[i] = Default::default();
                        app.save_prefs();
                    }
                    ui.end_row();
                }
            });
    });
}

/// The sample button beside a MERGE FX column: lit while a file is chosen, enabled for
/// REPEAT SAMPLE / REPEAT UP SAMPLE / SAMPLER; its menu lists the file in use, then BANK 1..4
/// with the sampler's slots, the chosen one ticked (`PresetComponent::showSampleSelectionAt`).
fn mfx_sample_button(app: &mut App, ui: &mut Ui, i: usize, slot: usize, enabled: bool) {
    let path = app.prefs.fx.mfx.paths[i][slot].clone();
    let stem = |p: &str| {
        std::path::Path::new(p)
            .file_stem()
            .map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let lit = !path.is_empty();
    let resp = ui
        .add_enabled(
            enabled,
            egui::Button::new(egui::RichText::new("SAMPLE").size(9.0)).selected(lit),
        )
        .on_hover_text(if lit {
            stem(&path)
        } else {
            "No sample selected".into()
        });
    let mut pick = None;
    crate::ui_browser::dropdown(ui, &resp, &format!("mfxsample{i}{slot}"), |ui| {
        let banks = crate::mfx::sample_menu(&app.prefs.sampler.slots);
        ui.set_min_width(180.0);
        if lit {
            ui.add_enabled(false, egui::Button::new(stem(&path)).frame(false));
            ui.separator();
        }
        for (b, list) in banks.iter().enumerate() {
            ui.menu_button(format!("BANK {}", b + 1), |ui| {
                for (name, p) in list {
                    if ui.selectable_label(*p == path, name).clicked() {
                        pick = Some(p.clone());
                        ui.close_menu();
                    }
                }
            });
        }
    });
    if let Some(p) = pick {
        app.prefs.fx.mfx.paths[i][slot] = p;
        app.save_prefs();
    }
}

/// Preferences > Controller > Effect, after rekordbox 7.2.19 (reference preferences/09):
/// RELEASE FX (Unit Number 1 / 2, Apply RELEASE FX on CFX) and MERGE FX (Enable MERGE FX,
/// Stop playing the operating deck after MERGE FX finishes). The CFX card after them is the
/// row rekordbox shows with hardware that has a MIC COLOR knob; recordbox has that knob on
/// screen (S in the CFX row).
pub fn prefs_effect_page(app: &mut App, ui: &mut Ui) {
    use crate::ui_kit as kit;
    let mut changed = false;
    let faults = crate::fx_health::RACK_HEALTH.quarantined();
    let panicked = crate::audio::FX_BYPASSED.pending();
    if faults != 0 || panicked.is_some() {
        kit::card(ui, "FX recovery", |ui| {
            if panicked.is_some() {
                ui.label("FX bypassed after an audio callback fault.");
            }
            if faults != 0 {
                ui.label(format!(
                    "Bypassed after invalid output: {}",
                    fx_bus_names(faults)
                ));
            }
            kit::note(ui, "Reset recreates the FX rack and clears its live tails. Your routing and settings are kept.");
            if ui.button("Reset FX rack").clicked() {
                app.px.fxx.rack_sync.applied(None);
                if let Some(epoch) = panicked {
                    app.px.fxx.panic_reset = Some(epoch);
                    app.ctx.request_repaint();
                } else if reset_faulted_rack() {
                    app.px.fxx.mfx.invalidate_media();
                    app.px.fxx.limited_fx_capacity = None;
                    app.toast("FX rack reset. Any interrupted FX tails were cleared.");
                } else {
                    app.toast_err("FX rack is busy. Please try resetting again.");
                }
            }
        });
    }
    if let Some(capacity) = app.px.fxx.limited_fx_capacity {
        kit::card(ui, "FX buffer capacity", |ui| {
            kit::note(ui, &format!(
                "Most limited FX buffer: {} Hz requested, {} Hz prepared. Long effect times may be shorter; your audio device sample rate has not changed.",
                capacity.requested, capacity.prepared
            ));
        });
    }
    if app.px.fxx.mfx.is_unavailable() {
        kit::card(ui, "MERGE FX", |ui| {
            kit::note(ui, "MERGE FX is off: the FX memory budget has no room for its engine at this output rate. It tries again every few seconds; a lower output rate or fewer assigned FX channels frees room.");
        });
    }
    kit::card(ui, "Beat FX intensity limit", |ui| {
        let limit = &mut app.prefs.fx.effect.live_depth_limit;
        ui.horizontal_wrapped(|ui| {
            for (value, label) in LiveDepthLimit::OPTIONS {
                changed |= ui.selectable_value(limit, value, label).changed();
            }
        });
        kit::note(ui, "Caps each effect in FX1 and FX2, including controller input. New settings start at 25%; 100% gives the full response. Pad, Merge, Release and Color FX are unchanged.");
    });
    kit::card(ui, "Beat FX sound", |ui| {
        let sound = &mut app.prefs.fx.effect.live_sound;
        changed |= kit::toggle(
            ui,
            &mut sound.echo_decay_follows_level,
            "LEVEL also shortens echo repeats",
        );
        kit::note(ui, "Off, as in rekordbox: LEVEL sets how much echo you hear and the repeats keep their decay. On: lower LEVEL also shortens the repeats (earlier recordbox response). SPIRAL's LEVEL sets its mix and feedback either way.");
        changed |= kit::toggle(ui, &mut sound.rekordbox_parity, "rekordbox parity");
        kit::note(ui, "Off: recordbox's smoother transitions. On: effects keep rekordbox's own numbers where recordbox has improved on them. Clicks, cut tails and clipping stay fixed either way.");
    });
    kit::card(ui, "Independent Master Delay (experimental)", |ui| {
        use crate::live_delay::{Controls, Status, Timing};
        let performance = app.performance();
        let delay = &mut app.px.fxx.independent_delay;
        ui.add_enabled_ui(performance, |ui| {
            kit::toggle(
                ui,
                &mut delay.enabled,
                "Enable for this Performance session",
            );
            ui.horizontal_wrapped(|ui| {
                for (value, label) in Timing::OPTIONS {
                    ui.selectable_value(&mut delay.timing, value, label);
                }
            });
            if delay.timing == Timing::Fixed {
                ui.add(
                    egui::Slider::new(&mut delay.time_ms, Controls::TIME_RANGE)
                        .text("Time")
                        .suffix(" ms"),
                );
            }
            ui.add(
                egui::Slider::new(&mut delay.mix_pct, 0..=100)
                    .text("Wet amount")
                    .suffix("%"),
            );
            ui.add(
                egui::Slider::new(&mut delay.feedback_pct, Controls::FEEDBACK_RANGE)
                    .text("Feedback")
                    .suffix("%"),
            );
        });
        if !performance {
            kit::note(ui, "Available in Performance mode only.");
        } else if delay.enabled {
            kit::note(ui, match crate::live_delay::status() {
                Status::Active => "Echo is added to the dry master mix. Deck CUE is unchanged.",
                Status::LegacyRackBusy => "Bypassed while the existing rack is in use. Clear FX assignments or let existing effects finish.",
                Status::Bypassed => "Bypassed while the audio route is unavailable or FX safety is active.",
                Status::Unavailable => "Delay storage is unavailable for this output stream; dry audio is unchanged.",
                Status::Preparing => "Preparing history; dry audio passes unchanged until it is ready.",
                Status::Off => "Waiting for the output stream.",
            });
        }
        kit::note(ui, "Separate preview, not the DELAY in FX1/FX2. Beat time follows BPM, not grid phase; no hardware binding. Turning it off clears its tail after a short fade.");
    });
    kit::card(ui, "RELEASE FX", |ui| {
        kit::sub_help(ui, "Unit Number", Some("1: one RELEASE FX, applied to the master output (MASTER RELEASE FX).\n2: a RELEASE FX in each of FX1 and FX2, applied to the channels the unit is assigned to."));
        for n in [1u8, 2] {
            if kit::radio(ui, app.prefs.fx.effect.release_units == n, &n.to_string()) {
                app.prefs.fx.effect.release_units = n;
                changed = true;
            }
        }
        kit::separator(ui);
        // (This switch stays at the radios' indent, as in the reference.)
        kit::indent(ui, 84.0);
        changed |= kit::toggle(
            ui,
            &mut app.prefs.fx.effect.release_on_cfx,
            "Apply RELEASE FX on CFX",
        );
        // (Measured on the reference: this card is 196 pt high, the next one 140 pt.)
        ui.add_space(-4.5);
    });
    kit::card(ui, "MERGE FX", |ui| {
        changed |= kit::toggle(ui, &mut app.prefs.fx.mfx.enabled, "Enable MERGE FX");
        kit::separator(ui);
        changed |= kit::toggle(
            ui,
            &mut app.prefs.fx.mfx.stop_deck,
            "Stop playing the operating deck after MERGE FX finishes",
        );
        ui.add_space(-0.5);
    });
    kit::card(ui, "CFX", |ui| {
        changed |= kit::toggle(
            ui,
            &mut app.prefs.sampler.cfx_on_sampler,
            "Apply CFX to Sampler using MIC COLOR control knob.",
        );
        kit::note(
            ui,
            "The S knob of the CFX row in the FX panel then acts on the sampler deck.",
        );
    });
    if changed {
        app.save_prefs();
    }
}

/// The scripted run of the FX panel (`PREPDECK_SHOT_VIEW=perffx2` with
/// `PREPDECK_SHOT_PLAYER=perftest`): single mode, CFX multi mode, MERGE FX and the PAD FX
/// pads, with real pointer events at the places the controls are drawn (1512 pt wide).
pub fn selftest_steps(app: &App) -> Vec<(&'static str, egui::Pos2, egui::Pos2)> {
    let k = 1512.0 / 1280.0;
    let top = 28.0 + 3.0;
    let (y1, y2, ya, cy) = (top + 11.0, top + 37.0, top + 16.0, 28.0 + 66.0);
    // This script enables MERGE later. Aim at the new row in every layout.
    let my = 28.0 + fx_rows_height(app.prefs.rb.fx_rows(), true) - 1.0 - 12.0;
    let p = |x: f32, y: f32| (pos2(x * k, y), pos2(x * k, y));
    let st = |n: &'static str, (a, b): (egui::Pos2, egui::Pos2)| (n, a, b);
    let pad = |i: usize| {
        let c = app.px.fxx.pad.rects[0][i].center();
        (c, c)
    };
    vec![
        st("FX1 assign deck 1", p(73.0, ya)),
        st("FX1 single mode", p(144.0, top + 35.0)),
        st("FX1 single effect on (DELAY)", p(198.0, y1)),
        (
            "FX1 single knob 1 up",
            pos2(275.0 * k, y2),
            pos2(275.0 * k, y2 - 30.0),
        ),
        st("FX1 single button 1 (LOW CUT)", p(312.0, y2)),
        st("FX1 single beat up", p(242.5, y2)),
        st("FX1 snapshot", p(425.0, y1)),
        st("FX1 multi mode", p(144.0, top + 15.0)),
        st("FX1 slot 3 (SPIRAL) on", p(163.0 + 188.0 + 35.0, y1)),
        st("FX1 slot 3 beat down", p(190.0 + 188.0 + 7.5, y2)),
        st("FX2 single mode", p(641.0 + 144.0, top + 35.0)),
        st("CFX multi mode", p(79.0, cy)),
        st("CFX multi: deck 1's effect off", p(505.0 + 55.0, cy)),
        st("CFX multi: deck 1's effect on", p(505.0 + 55.0, cy)),
        (
            "CFX multi: deck 1's COLOR to the right",
            pos2((505.0 + 121.0) * k, cy),
            pos2((505.0 + 121.0) * k, cy - 40.0),
        ),
        st("CFX single mode", p(114.0, cy)),
        st("CFX multi mode again (deck 1 keeps its COLOR)", p(79.0, cy)),
        (
            "CFX multi: deck 1's COLOR back to the centre",
            pos2((505.0 + 121.0) * k, cy),
            pos2((505.0 + 121.0) * k, cy + 40.0),
        ),
        st(
            "FX1 single mode again (snapshot kept)",
            p(144.0, top + 35.0),
        ),
        st("FX1 single effect off", p(198.0, y1)),
        // PAD FX on deck 1 (standard preset, PAD FX1): pad 5 ECHO 1/4, pad 4 V.BRAKE.
        st("FXCALL:padfx deck 1 shows PAD FX", p(0.0, 0.0)),
        st("PAD FX pad 5 (ECHO 1/4) held", pad(4)),
        st("PAD FX pad 1 (ROLL 1/2) held", pad(0)),
        st("PAD FX pad 4 (V.BRAKE 3/4, release) held", pad(3)),
        st("PAD FX bank 2", pad(9)),
        st("PAD FX pad 5 of bank 2 (REV ROLL 1/16) held", pad(4)),
        st("PAD FX edit mode on", pad(10)),
        st("PAD FX edit mode off", pad(10)),
        st("PAD FX bank 1", pad(8)),
        st("PAD FX page 9 - 16", pad(11)),
        st("PAD FX pad 9 (TRANS 1/2) held", pad(0)),
        st("PAD FX page 1 - 8", pad(11)),
        // MERGE FX: enabled in Preferences, its row shown; unit 1 (deck 1, MERGE FX 1 = SNARE
        // RISER) on, the knob up, off again: release (2.5 s), drop, deck 1 stops.
        st("FXCALL:mfx enabled and its row shown", p(0.0, 0.0)),
        st("MERGE FX unit 1 ON", p(234.0, my)),
        (
            "MERGE FX unit 1 knob to the right",
            pos2(277.0 * k, my),
            pos2(277.0 * k, my - 50.0),
        ),
        st("FXCALL:wait while it builds", p(0.0, 0.0)),
        st("PAD FX pad 5 while MERGE FX is on (refused)", pad(4)),
        st("MERGE FX unit 1 OFF (release starts)", p(234.0, my)),
        st("FXCALL:wait 1 (release)", p(0.0, 0.0)),
        st("FXCALL:wait 2 (release)", p(0.0, 0.0)),
        st("FXCALL:wait 3 (release)", p(0.0, 0.0)),
        st("FXCALL:wait 4 (drop: deck 1 stopped)", p(0.0, 0.0)),
        st("FXCALL:wait 5 (at rest)", p(0.0, 0.0)),
        st("FXCALL:play deck 1 again", p(0.0, 0.0)),
        st("MERGE FX unit 1 ON again", p(234.0, my)),
        st("FXCALL:cancel unit 1 (Shift + ON)", p(0.0, 0.0)),
        st("FXCALL:wait 6 (cancelled: no drop)", p(0.0, 0.0)),
    ]
}

/// A step of the scripted run that is not a pointer event.
pub fn selftest_call(app: &mut App, name: &str, f: u32, raw: &mut egui::RawInput) {
    if name.contains("wait") {
        // (About 0.65 s a step, so the audio, which runs in real time, gets somewhere.)
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    if f == 0 {
        raw.events
            .push(egui::Event::PointerMoved(pos2(700.0, 500.0)));
    }
    if f == 3 {
        if name.contains("padfx deck 1") {
            app.px.pad_mode[0] = crate::ui_padfx::PAD_FX;
        } else if name.contains("mfx enabled") {
            app.prefs.fx.mfx.enabled = true;
        } else if name.contains("play deck 1") {
            app.with_deck(0, |a| {
                if !a.player.state.lock().playing {
                    a.play_pause();
                }
            });
        } else if name.contains("cancel unit 1") {
            crate::mfx::toggle(app, 0, true);
        }
    }
    if f == 30 {
        eprintln!("perftest: {name}: {}", selftest_state(app));
    }
}

/// PAD FX and MERGE FX as the interface and the audio thread hold them.
pub fn selftest_state(app: &App) -> String {
    let d = &app.px.fxx.pad.decks[0];
    let m = &app.px.fxx.mfx.units[0];
    let audio = match MAIL.status() {
        Some(r) => {
            let s = r.pad;
            format!(
                "pad unit made {} beat {:?} colour {:?} release {:?} | merge {} | rack in use {}",
                r.has_pad,
                s.beat
                    .map(|b| (fx::name(b.kind), b.value, (b.level * 100.0).round())),
                s.color,
                s.release,
                r.merge
                    .as_ref()
                    .map(|e| format!("{:?} knob {:.2} drops {}", e.phase[0], e.knob, e.dropped[0]))
                    .unwrap_or("not made".into()),
                r.active
            )
        }
        None => "no rack".into(),
    };
    format!(
        "PAD FX deck 1: mode {} bank {} page {} edit {} held {:?} lit beat {:?} colour {:?} release {:?} slip {:?} | MERGE FX: enabled {} unit 1 on {} knob {:.2} busy {} | deck 1 playing {} | audio: {audio} | toast {:?}",
        app.px.pad_mode[0] == crate::ui_padfx::PAD_FX,
        app.prefs.fx.padfx.bank[0] + 1,
        app.deck_of(0).x.pad_page + 1,
        d.edit,
        d.held,
        d.beat,
        d.color,
        d.release,
        d.slip,
        app.prefs.fx.mfx.enabled,
        m.on,
        m.knob,
        m.phase_on,
        app.player.decks[0].lock().playing,
        app.toasts.last().map(|t| t.text.clone())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_release_hold_survives_the_panel_and_its_absence() {
        let mut unit = FxUi::new();
        unit.params.assign[0] = true;
        // The panel button's frame writes `params.release` from what is held; a keyboard
        // hold is merged there and in both routes, like a hardware one.
        unit.key_release = Some((1, 2.0));
        unit.params.release = unit.hardware_release.or(unit.key_release);
        assert_eq!(
            unit.routed(true, false, LiveDepthLimit::Full).release,
            Some((1, 2.0))
        );
        unit.params.release = None;
        assert_eq!(
            unit.routed(true, false, LiveDepthLimit::Full).release,
            Some((1, 2.0)),
            "a frame without the panel button keeps the hold"
        );
        assert_eq!(
            unit.routed(false, false, LiveDepthLimit::Full).release,
            Some((1, 2.0)),
            "the collapsed panel keeps the hold"
        );
        let hidden = unit.routed(false, false, LiveDepthLimit::Full);
        assert!(
            hidden.assign[0],
            "a held RELEASE keeps the collapsed unit routed"
        );
        // In one-unit mode the master bus takes it instead of the unit.
        assert_eq!(unit.routed(true, true, LiveDepthLimit::Full).release, None);
        // Hardware wins over the keyboard; key-up leaves nothing held.
        unit.hardware_release = Some((0, 1.0));
        assert_eq!(
            unit.routed(false, false, LiveDepthLimit::Full).release,
            Some((0, 1.0))
        );
        unit.hardware_release = None;
        unit.key_release = None;
        assert_eq!(
            unit.routed(false, false, LiveDepthLimit::Full).release,
            None
        );
    }

    #[test]
    fn beat_fx_limit_is_persisted_and_reaches_visible_and_hidden_hardware_routes() {
        let mut saved: FxSaved = serde_json::from_str(r#"{"effect":{"release_units":1}}"#).unwrap();
        assert_eq!(saved.effect.release_units, 1);
        assert_eq!(saved.effect.live_depth_limit, LiveDepthLimit::Full);
        saved.effect.live_depth_limit = LiveDepthLimit::Quarter;
        let saved: FxSaved = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(saved.effect.live_depth_limit, LiveDepthLimit::Quarter);

        let mut unit = FxUi::new();
        unit.params.assign[0] = true;
        unit.params.slots[0].on = true;
        unit.params.slots[0].level = 95.0 / 127.0;
        let visible = unit.routed(true, false, saved.effect.live_depth_limit);
        assert_eq!(visible.live_depth, Some(LiveDepthLimit::Quarter));
        assert_eq!(visible.slots[0].level, 95.0 / 127.0);
        assert!(visible.slots[0].on && visible.assign[0]);

        assert!(
            !unit
                .routed(false, false, saved.effect.live_depth_limit)
                .assign[0]
        );
        unit.hardware_slots[0] = true;
        let hardware = unit.routed(false, false, saved.effect.live_depth_limit);
        assert_eq!(hardware.live_depth, visible.live_depth);
        assert_eq!(hardware.slots[0].level, visible.slots[0].level);
        assert!(hardware.slots[0].on && hardware.assign[0]);

        unit.params.single = true;
        unit.params.one.on = true;
        unit.hardware_slots[3] = true;
        let single = unit.routed(false, false, saved.effect.live_depth_limit);
        assert!(single.single && single.one.on && single.assign[0]);
        assert_eq!(single.live_depth, visible.live_depth);
    }

    #[test]
    fn new_preferences_cap_beat_fx_at_a_quarter_and_saved_ones_keep_their_limit() {
        // #107: "about 20-25% of today's scale at most". New preferences start at 25%.
        assert_eq!(LiveDepthLimit::NEW_SETTINGS, LiveDepthLimit::Quarter);
        assert_eq!(
            crate::app::Prefs::default().fx.effect.live_depth_limit,
            LiveDepthLimit::Quarter
        );
        assert_eq!(
            EffectPrefs::default().live_depth_limit,
            LiveDepthLimit::Quarter
        );
        // Preferences saved before the limit existed ran at 100%, wherever the field is
        // missing: no fx section, no effect section, or an effect section without it.
        for saved in [
            r#"{}"#,
            r#"{"fx":{}}"#,
            r#"{"fx":{"effect":{}}}"#,
            r#"{"fx":{"effect":{"release_units":1}}}"#,
        ] {
            let prefs: crate::app::Prefs = serde_json::from_str(saved).unwrap();
            assert_eq!(
                prefs.fx.effect.live_depth_limit,
                LiveDepthLimit::Full,
                "{saved}"
            );
        }
        // A saved choice stays as it was, whatever the new default.
        for limit in [
            LiveDepthLimit::Quarter,
            LiveDepthLimit::Half,
            LiveDepthLimit::ThreeQuarters,
            LiveDepthLimit::Full,
        ] {
            let mut prefs = crate::app::Prefs::default();
            prefs.fx.effect.live_depth_limit = limit;
            let back: crate::app::Prefs =
                serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
            assert_eq!(back.fx.effect.live_depth_limit, limit);
        }
        // Other effect choices in a saved file are kept beside the old limit.
        let prefs: crate::app::Prefs =
            serde_json::from_str(r#"{"fx":{"effect":{"release_units":1,"release_on_cfx":true}}}"#)
                .unwrap();
        assert_eq!(
            (
                prefs.fx.effect.release_units,
                prefs.fx.effect.release_on_cfx
            ),
            (1, true)
        );
    }

    #[test]
    fn beat_fx_log_only_reports_meaningful_routed_transitions() {
        let mut fx = [FxUi::new(), FxUi::new()];
        let mut prior = [None; 2];
        let memo = |prior: &mut [Option<BeatFxLogState>; 2], fx: &[FxUi; 2], panel| {
            let routed = fx
                .each_ref()
                .map(|unit| unit.routed(panel, false, LiveDepthLimit::Full));
            let mut lines = Vec::new();
            beat_fx_changes(prior, &routed, |unit, state| {
                lines.push(state.message(unit))
            });
            lines
        };
        assert_eq!(memo(&mut prior, &fx, true).len(), 2);
        assert!(memo(&mut prior, &fx, true).is_empty());
        fx[0].params.slots[0].level = 0.8;
        fx[0].params.one.on = true; // The single-mode slot is inactive in multi mode.
        assert!(memo(&mut prior, &fx, true).is_empty());

        fx[0].set_kind(0, Kind::Echo);
        fx[0].set_index(0, 2);
        fx[0].params.slots[0].on = true;
        fx[0].params.assign[1] = true;
        let change = memo(&mut prior, &fx, true);
        assert_eq!(change.len(), 1);
        assert!(change[0].starts_with("Beat FX unit 1 multi · routes [deck 2]"));
        assert!(change[0].contains("slot 1 ECHO (id 1) on, setting 1/4"));
        assert!(memo(&mut prior, &fx, true).is_empty());

        let hidden = memo(&mut prior, &fx, false);
        assert_eq!(hidden.len(), 1);
        assert!(hidden[0].contains("routes []"));
        assert!(hidden[0].contains("slot 1 ECHO (id 1) off"));
        fx[0].hardware_slots[0] = true;
        let hardware = memo(&mut prior, &fx, false);
        assert_eq!(hardware.len(), 1);
        assert!(hardware[0].contains("routes [deck 2]"));
        assert!(hardware[0].contains("slot 1 ECHO (id 1) on"));

        fx[0].params.single = true;
        fx[0].hardware_slots[3] = true;
        fx[0].params.one.time_ms = Some(125.0);
        let single = memo(&mut prior, &fx, false);
        assert_eq!(single.len(), 1);
        assert!(single[0].contains("unit 1 single"));
        assert!(single[0].contains("slot 1 DELAY (id 0) on, setting 125 ms"));
        assert!(!single[0].contains("slot 2"));

        // Both Mixtrack filter buttons use the same DSP kind and setting.
        fx[0].params.one.kind = Kind::Filter;
        fx[0].params.one.btn[0] = true;
        assert!(memo(&mut prior, &fx, false)[0].ends_with(" HPF"));
        fx[0].params.one.btn[0] = false;
        assert!(memo(&mut prior, &fx, false)[0].ends_with(" LPF"));
        assert!(memo(&mut prior, &fx, false).is_empty());
    }

    #[test]
    fn updating_fx_preferences_preserves_engine_ids_and_reuses_saved_buffers() {
        let mut unit = FxUi::new();
        let mut saved = unit.saved();
        let initial_ptr = saved.single_beat.as_ptr();
        for (i, info) in fx::INFO.iter().enumerate() {
            for (slot, values) in unit.beats.iter_mut().enumerate() {
                values[i] = (i + slot) as u8;
            }
            unit.snaps[i] = Some((i as f32 / 64.0, 0.5, true, false));
            if info.multi_id >= 0 {
                unit.set_kind(0, info.kind);
            }
        }
        saved.multi_beat[2].push(255); // Extra entries from an older or edited preferences file.
        assert!(unit.sync_saved(&mut saved));
        assert_eq!(saved.multi_beat[2].len(), 35);
        for id in 0..35 {
            let index = pos(fx::from_id(id, false).unwrap());
            for slot in 0..3 {
                assert_eq!(saved.multi_beat[slot][id as usize], unit.beats[slot][index]);
            }
        }
        for id in 0..34 {
            let index = pos(fx::from_id(id, true).unwrap());
            assert_eq!(saved.single_beat[id as usize], unit.beats[3][index]);
            assert_eq!(saved.snapshots[id as usize], unit.snaps[index]);
        }
        assert!(!unit.sync_saved(&mut saved));
        assert_eq!(saved.single_beat.as_ptr(), initial_ptr);
    }

    #[test]
    fn the_panels_choices_survive_a_round_trip() {
        // Defaults as rekordbox's file: DELAY / ECHO / SPIRAL by engine id 0 / 1 / 3, every
        // beat index at its table default, RELEASE FX 0 with 4 / 5 / 7.
        let d = UnitSaved::default();
        assert_eq!(d.multi_fx, [0, 1, 3]);
        assert_eq!((d.release_fx, d.release_beat), (0, [4, 5, 7]));
        assert_eq!(d.single_beat.len(), 34);
        assert_eq!(d.multi_beat[0].len(), 35);
        // Single ids: 0 DELAY (B, 5), 4 REVERB (P1, 3), 6 FILTER (D, 6), 26 ENIGMA JET (S, 17),
        // 32 VINYL BRAKE (C, 6), 33 STRETCH (C, 5), 12 ROBOT (P2, 3), 16 PITCH (P2, 0).
        for (id, want) in [
            (0, 5),
            (4, 3),
            (6, 6),
            (26, 17),
            (32, 6),
            (33, 5),
            (12, 3),
            (16, 0),
        ] {
            assert_eq!(d.single_beat[id], want, "single id {id}");
        }
        // Change everything that is kept, write it as JSON, read it back into a new unit.
        let mut u = FxUi::new();
        u.set_kind(0, Kind::Helix);
        u.set_index(0, 2);
        u.set_kind(1, Kind::EnigmaJet);
        u.set_index(1, 3);
        u.set_kind(2, Kind::ReverbUp);
        u.set_kind(3, Kind::PitchEcho);
        u.set_index(3, 8);
        u.params.one.knob = [0.2, 0.9];
        u.params.one.btn = [true, false];
        u.snaps[pos(Kind::PitchEcho)] = Some((0.2, 0.9, true, false));
        u.params.single = true;
        u.release_kind = 2;
        u.release_idx = [1, 2, 9];
        // Going to another effect and back keeps the first one's beat value.
        u.set_kind(0, Kind::Trans);
        u.set_kind(0, Kind::Helix);
        assert_eq!(u.idx[0], 2);
        let all = FxSaved {
            units: [u.saved(), UnitSaved::default()],
            cfx: CfxSaved {
                multi_shown: true,
                user: true,
                user_fx: 6,
                params: [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9],
                multi_fx: [0, 1, 2, 3, 4, 8],
            },
            ..FxSaved::default()
        };
        let json = serde_json::to_string(&all).unwrap();
        let back: FxSaved = serde_json::from_str(&json).unwrap();
        assert_eq!(back, all);
        let mut v = FxUi::new();
        v.load(&back.units[0]);
        assert_eq!(
            v.params.slots.map(|s| s.kind),
            [Kind::Helix, Kind::EnigmaJet, Kind::ReverbUp]
        );
        assert_eq!(v.idx, [2, 3, 0]);
        assert_eq!(v.params.slots[1].value, -8.0);
        assert!(v.params.single);
        assert_eq!(
            (v.params.one.kind, v.one_idx, v.params.one.value),
            (Kind::PitchEcho, 8, 8.0)
        );
        assert_eq!(
            (v.params.one.knob, v.params.one.btn),
            ([0.2, 0.9], [true, false])
        );
        assert_eq!((v.release_kind, v.release_idx), (2, [1, 2, 9]));
        assert_eq!(v.saved(), all.units[0]);
        // Nothing switched on by loading.
        assert!(!v.params.one.on && v.params.slots.iter().all(|s| !s.on));
        // An older settings file without the FX part, and one with a broken part, load.
        let old: FxSaved = serde_json::from_str("{}").unwrap();
        assert_eq!(old, FxSaved::saved_default());
        assert_eq!(
            old,
            FxSaved {
                effect: EffectPrefs {
                    live_depth_limit: LiveDepthLimit::Full,
                    ..EffectPrefs::default()
                },
                ..FxSaved::default()
            }
        );
        let odd: FxSaved = serde_json::from_str(
            r#"{"units":[{"single_fx":99,"multi_fx":[-1,77,5],"multi_beat":[[200],[],[]]},{}]}"#,
        )
        .unwrap();
        let mut w = FxUi::new();
        w.load(&odd.units[0]);
        assert_eq!(
            w.params.slots.map(|s| s.kind),
            [Kind::Delay, Kind::Echo, Kind::Trans]
        );
        assert_eq!(w.idx[0], 9);
    }

    #[test]
    fn single_mode_read_outs() {
        // rekordbox's read-outs (`convertSingleParamString`).
        use fx::{single_knob_text as t, Kind as K};
        assert_eq!(t(K::Echo, 0, 0.5), "0.5");
        assert_eq!(t(K::Echo, 1, 1.0), "HPF 100");
        assert_eq!(t(K::Echo, 1, 0.5), "0");
        assert_eq!(t(K::Delay, 1, 0.0), "L:100%");
        assert_eq!(t(K::Spiral, 1, 0.0), "-50%");
        assert_eq!(t(K::Spiral, 1, 1.0), "+100%");
        assert_eq!(t(K::Phaser, 1, 1.0), "R STAGE:60");
        assert_eq!(t(K::Trans, 0, 1.0), "99%");
        assert_eq!(t(K::MtDelay, 1, 0.5), "4");
        assert_eq!(t(K::VinylBrake, 1, 0.5), "NONE");
        assert_eq!(t(K::VinylBrake, 0, 1.0), "4");
        assert_eq!(t(K::Stretch, 0, 0.0), "L:100%");
        assert_eq!(knob_text("FEEDBACK", 0.5), "50");
        assert_eq!(knob_text("PITCH", 0.5), "0");
        assert_eq!(knob_text("PITCH", 0.505), "0");
        assert_eq!(knob_text("PITCH", 1.0), "+100");
        assert_eq!(knob_text("PITCH", 0.0), "-100");
        assert_eq!(knob_text("STAGE", 0.5), "6");
        assert_eq!(knob_text("STAGE", 0.0), "60");
    }
}
