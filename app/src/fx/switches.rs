//! The Beat FX switches (#117): each slot's ON, effect and beat, and what they depend on, held
//! by one writer.
//!
//! A controller's Beat FX ON, effect select and beat select must act on the next audio period
//! without a window frame, also while the window is minimised or covered. The interface used
//! to be the only writer of these switches, and a route change needs preparation (channels,
//! effect cores) that may allocate. Now one owner thread holds them:
//!
//! - The MIDI and HID workers send it commands without waiting (`try_send` on a bounded,
//!   preallocated channel). If it is full or not seeded yet, the worker refuses and the
//!   interface applies the press as before.
//! - The interface sends it every edit it makes to these fields, as absolute values of the
//!   fields that changed, in order. Until the owner has taken an edit, the interface's own
//!   submissions overlay it, so its frames stay as immediate as before.
//! - After a worker command (only then) the owner recomposes the interface's last route with
//!   its switches and submits it to `fx::live::MAIL` itself, preparing whatever the new effect needs on its
//!   own thread. The audio callback receives it in its next period, as any route.
//!
//! One channel, consumed in order, gives one order: a controller edit and an interface edit
//! are both applied, in the order they were made, and neither is lost. LEVEL stays outside:
//! the interface owns it and controller rides reach the audio through `live_fx_controls`.

use super::{Kind, LiveDepthLimit, LiveSound, SlotParams, UnitParams, CHANNELS};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;

/// A single-mode snapshot: knob 1, knob 2, button 1, button 2 (`ui_fx::Snap`).
pub type Snap = (f32, f32, bool, bool);

/// What the owner holds of one unit: the slots (0..2 multi, 3 single) without their LEVEL,
/// single mode, the hardware ON marks, the beat indices and what each effect was left at.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct FxCore {
    pub params: UnitParams,
    pub hardware_slots: [bool; 4],
    pub idx: [usize; 3],
    pub one_idx: usize,
    pub beats: [[u8; 36]; 4],
    pub snaps: [Option<Snap>; 36],
}

// Field bits of a change mask: six per slot, then the unit-wide fields.
const SLOT_FIELDS: u32 = 6;
const KIND: u32 = 0;
const ON: u32 = 1;
const VALUE: u32 = 2;
const TIME: u32 = 3;
const KNOB: u32 = 4;
const BTN: u32 = 5;
const SINGLE: u32 = 24;
const HARDWARE: u32 = 25; // ..=28
const IDX: u32 = 29; // ..=31, then ONE_IDX
const ONE_IDX: u32 = 32;
const BEATS: u32 = 33; // ..=36
const SNAPS: u32 = 37;
/// Every owned field.
pub(crate) const ALL: u64 = (1 << 38) - 1;

fn bit(b: u32) -> u64 {
    1 << b
}

fn slot(p: &UnitParams, s: usize) -> &SlotParams {
    p.slots.get(s).unwrap_or(&p.one)
}

fn slot_mut(p: &mut UnitParams, s: usize) -> &mut SlotParams {
    if s < 3 {
        &mut p.slots[s]
    } else {
        &mut p.one
    }
}

fn pos(k: Kind) -> usize {
    super::INFO.iter().position(|i| i.kind == k).unwrap_or(0)
}

impl FxCore {
    /// The fields of `self` that differ from `before`.
    pub(crate) fn changes(&self, before: &FxCore) -> u64 {
        let mut mask = 0;
        for s in 0..4 {
            let (a, b) = (slot(&self.params, s), slot(&before.params, s));
            let base = s as u32 * SLOT_FIELDS;
            for (field, differs) in [
                (KIND, a.kind != b.kind),
                (ON, a.on != b.on),
                (VALUE, a.value.to_bits() != b.value.to_bits()),
                (
                    TIME,
                    a.time_ms.map(f32::to_bits) != b.time_ms.map(f32::to_bits),
                ),
                (KNOB, a.knob.map(f32::to_bits) != b.knob.map(f32::to_bits)),
                (BTN, a.btn != b.btn),
            ] {
                if differs {
                    mask |= bit(base + field);
                }
            }
            if self.hardware_slots[s] != before.hardware_slots[s] {
                mask |= bit(HARDWARE + s as u32);
            }
            if self.beats[s] != before.beats[s] {
                mask |= bit(BEATS + s as u32);
            }
        }
        if self.params.single != before.params.single {
            mask |= bit(SINGLE);
        }
        for s in 0..3 {
            if self.idx[s] != before.idx[s] {
                mask |= bit(IDX + s as u32);
            }
        }
        if self.one_idx != before.one_idx {
            mask |= bit(ONE_IDX);
        }
        if self
            .snaps
            .map(|s| s.map(|(a, b, c, d)| (a.to_bits(), b.to_bits(), c, d)))
            != before
                .snaps
                .map(|s| s.map(|(a, b, c, d)| (a.to_bits(), b.to_bits(), c, d)))
        {
            mask |= bit(SNAPS);
        }
        mask
    }

    /// Take the fields of `mask` from `from`. LEVEL is never taken.
    pub(crate) fn merge(&mut self, from: &FxCore, mask: u64) {
        for s in 0..4 {
            let base = s as u32 * SLOT_FIELDS;
            let src = *slot(&from.params, s);
            let dst = slot_mut(&mut self.params, s);
            if mask & bit(base + KIND) != 0 {
                dst.kind = src.kind;
            }
            if mask & bit(base + ON) != 0 {
                dst.on = src.on;
            }
            if mask & bit(base + VALUE) != 0 {
                dst.value = src.value;
            }
            if mask & bit(base + TIME) != 0 {
                dst.time_ms = src.time_ms;
            }
            if mask & bit(base + KNOB) != 0 {
                dst.knob = src.knob;
            }
            if mask & bit(base + BTN) != 0 {
                dst.btn = src.btn;
            }
            if mask & bit(HARDWARE + s as u32) != 0 {
                self.hardware_slots[s] = from.hardware_slots[s];
            }
            if mask & bit(BEATS + s as u32) != 0 {
                self.beats[s] = from.beats[s];
            }
        }
        if mask & bit(SINGLE) != 0 {
            self.params.single = from.params.single;
        }
        for s in 0..3 {
            if mask & bit(IDX + s as u32) != 0 {
                self.idx[s] = from.idx[s];
            }
        }
        if mask & bit(ONE_IDX) != 0 {
            self.one_idx = from.one_idx;
        }
        if mask & bit(SNAPS) != 0 {
            self.snaps = from.snaps;
        }
    }

    /// Put effect `k` in slot `s` (0..2 the multi slots, 3 single mode): switched off, at the
    /// beat value it was left at; single mode takes the effect's snapshot.
    pub(crate) fn set_kind(&mut self, s: usize, k: Kind) {
        self.hardware_slots[s] = false;
        let table = super::beat_table(k).0;
        let idx = (self.beats[s][pos(k)] as usize).min(table.len().saturating_sub(1));
        let mut sp = SlotParams::new(k);
        sp.value = table.get(idx).copied().unwrap_or(0.0);
        if s < 3 {
            sp.level = self.params.slots[s].level;
            self.params.slots[s] = sp;
            self.idx[s] = idx;
        } else {
            sp.level = self.params.one.level;
            if let Some((a, b, c, d)) = self.snaps[pos(k)] {
                sp.knob = [a, b];
                sp.btn = [c, d];
            }
            self.params.one = sp;
            self.one_idx = idx;
        }
    }

    pub(crate) fn set_index(&mut self, s: usize, idx: usize) {
        let sp = slot_mut(&mut self.params, s);
        let table = super::beat_table(sp.kind).0;
        if table.is_empty() {
            return;
        }
        let idx = idx.min(table.len() - 1);
        sp.value = table[idx];
        sp.time_ms = None;
        let kind = sp.kind;
        self.beats[s][pos(kind)] = idx as u8;
        if s < 3 {
            self.idx[s] = idx;
        } else {
            self.one_idx = idx;
        }
    }

    /// BEAT < or > on `slot` (None: every multi slot), as the interface steps it.
    pub(crate) fn beat_step(&mut self, slot: Option<usize>, dir: i32) {
        let step = |fx: &mut FxCore, s: usize| {
            let cur = if s < 3 { fx.idx[s] } else { fx.one_idx } as i32;
            fx.set_index(s, (cur + dir).max(0) as usize);
        };
        match (self.params.single, slot) {
            (true, Some(0)) | (true, None) => step(self, 3),
            (true, _) => {}
            (false, Some(s)) => step(self, s % 3),
            (false, None) => {
                for s in 0..3 {
                    step(self, s);
                }
            }
        }
    }

    /// The unit's BEAT < or > (`FxUnitBeat`, a relative BEAT rotary): `target` is the multi slot
    /// a controller's beat target selector chose, if any. Single mode steps its effect and multi
    /// mode with no target steps every slot, as the interface does.
    pub(crate) fn unit_beat_step(&mut self, target: Option<u8>, dir: i32) {
        let target = target.filter(|_| !self.params.single).map(usize::from);
        self.beat_step(target, dir);
    }

    /// An absolute BEAT rotary at `pos` (0..=1) picks the beat by position, on the same slots as
    /// `unit_beat_step`.
    pub(crate) fn unit_beat_at(&mut self, target: Option<u8>, pos: f32) {
        let slots = if self.params.single {
            3..4
        } else {
            target.map_or(0..3, |s| usize::from(s) % 3..usize::from(s) % 3 + 1)
        };
        for s in slots {
            let len = super::beat_table(slot(&self.params, s).kind).0.len();
            if len != 0 {
                self.set_index(s, ((pos as f64 * len as f64) as usize).min(len - 1));
            }
        }
    }

    /// FX MODE: single mode or the three multi slots.
    pub(crate) fn toggle_mode(&mut self) {
        self.params.single = !self.params.single;
    }

    /// An effect chosen by name for button `s` (`FX1-1Select.ECHO`, engine index `index`): only
    /// one the mode's list has, and in single mode only on the first button. It comes in
    /// switched off, at the beat it was left at.
    pub(crate) fn select_kind(&mut self, s: u8, index: u8) {
        let single = self.params.single;
        let k = super::INFO[usize::from(index).min(super::INFO.len() - 1)].kind;
        if super::list(single).any(|i| i.kind == k) && (!single || s == 0) {
            self.set_kind(if single { 3 } else { usize::from(s) % 3 }, k);
        }
    }

    /// A Beat FX ON press on button `s`. `hardware`: it came from a controller, so it stays
    /// audible with the panel collapsed.
    pub(crate) fn toggle(&mut self, s: u8, hardware: bool) {
        if self.params.single {
            if s == 0 {
                self.params.one.on = !self.params.one.on;
                self.hardware_slots[3] = hardware && self.params.one.on;
            }
        } else {
            let i = usize::from(s) % 3;
            let sl = &mut self.params.slots[i];
            sl.on = !sl.on;
            self.hardware_slots[i] = hardware && sl.on;
        }
    }

    /// The next (`dir` > 0) or previous effect in the unit's list on button `s`.
    pub(crate) fn select(&mut self, s: u8, dir: i32) {
        let single = self.params.single;
        if single && s != 0 {
            return;
        }
        let slot = if single { 3 } else { usize::from(s) % 3 };
        let cur = self::slot(&self.params, slot).kind;
        let len = super::list(single).count();
        if let Some(i) = super::list(single).position(|i| i.kind == cur) {
            let next = (i as i32 + dir).rem_euclid(len as i32) as usize;
            if let Some(info) = super::list(single).nth(next) {
                self.set_kind(slot, info.kind);
            }
        }
    }
}

/// What the interface knows of one frame and the owner does not: everything the routed
/// settings need besides the switches.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct FrameInputs {
    /// The units as the interface holds them; their switch fields are replaced.
    pub raw: [UnitParams; 2],
    /// Each unit's held RELEASE FX (hardware or keyboard).
    pub held_release: [Option<(u8, f32)>; 2],
    pub panel: bool,
    pub perf: bool,
    pub master_release: bool,
    pub depth_limit: LiveDepthLimit,
    pub live_sound: LiveSound,
    /// A Numark controller routing FX1: its decks and effect.
    pub numark: Option<([bool; 4], SlotParams)>,
    pub bpm: [[f32; CHANNELS]; 2],
    pub quantize: [bool; CHANNELS],
    /// The parts of the route's `enabled` that do not depend on the units: the panel, a held
    /// RELEASE FX or a COLOR off centre.
    pub enabled_base: bool,
}

impl FrameInputs {
    /// Equal but for the channel tempos. The callback takes those from `fx::TEMPO` every
    /// period, so a moving tempo alone is no reason to send an idle route again (#324).
    pub(crate) fn same_but_tempo(&self, other: &Self) -> bool {
        Self {
            bpm: other.bpm,
            ..*self
        } == *other
    }
}

/// The settings one unit sends to the audio graph (`FxUi::routed`). Hidden GUI-only slots
/// and their channel assignments stay bypassed when another unit is armed.
pub(crate) fn route_unit(
    params: UnitParams,
    hardware_slots: [bool; 4],
    held_release: Option<(u8, f32)>,
    panel: bool,
    master_release: bool,
    depth_limit: LiveDepthLimit,
) -> UnitParams {
    let mut p = params;
    p.live_depth = Some(depth_limit);
    if panel {
        p.release = held_release.or(p.release);
    } else {
        p.one.on &= hardware_slots[3];
        for (i, slot) in p.slots.iter_mut().enumerate() {
            slot.on &= hardware_slots[i];
        }
        p.release = held_release;
    }
    if master_release {
        p.release = None;
    }
    let active = if p.single {
        p.one.on
    } else {
        p.slots.iter().any(|s| s.on)
    };
    if !panel && !active && p.release.is_none() {
        p.assign.fill(false);
    }
    p
}

/// A unit's settings with the owner's switches in place of the interface's (LEVEL kept).
fn overlay(raw: &UnitParams, owned: &FxCore) -> UnitParams {
    let mut p = *raw;
    for s in 0..4 {
        let level = slot(&p, s).level;
        let dst = slot_mut(&mut p, s);
        *dst = *slot(&owned.params, s);
        dst.level = level;
    }
    p.single = owned.params.single;
    p
}

/// The routed settings of both units and the route's `enabled`, from one frame's inputs and
/// the switches.
pub(crate) fn compose(inputs: &FrameInputs, owned: &[FxCore; 2]) -> ([UnitParams; 2], bool) {
    let mut settings: [UnitParams; 2] = std::array::from_fn(|u| {
        let mut p = route_unit(
            overlay(&inputs.raw[u], &owned[u]),
            owned[u].hardware_slots,
            inputs.held_release[u],
            inputs.panel,
            inputs.master_release,
            inputs.depth_limit,
        );
        p.live_sound = inputs.live_sound;
        p
    });
    if inputs.perf {
        if let Some((decks, effect)) = inputs.numark {
            let unit = &mut settings[0];
            unit.assign.fill(false);
            unit.assign[..4].copy_from_slice(&decks);
            unit.single = true;
            unit.one = effect;
            unit.one.on = true;
            unit.release = None;
        }
    }
    let enabled = inputs.enabled_base
        || (inputs.perf
            && settings
                .iter()
                .any(|p| p.assign.iter().any(|&assigned| assigned)));
    for (u, p) in settings.iter_mut().enumerate() {
        p.bpm = inputs.bpm[u];
        p.quantize = inputs.quantize;
    }
    (settings, enabled)
}

/// An interface edit the owner may not have taken yet.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    /// The interface instance (one per process outside tests).
    pub session: u64,
    pub seq: u64,
    pub unit: usize,
    pub mask: u64,
    pub core: FxCore,
}

/// A worker's switch press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    On(u8),
    Select(u8, i32),
    Beat(u8, i32),
    /// The unit's BEAT buttons or a relative BEAT rotary, with the beat target the interface
    /// had published (`FxCore::unit_beat_step`).
    UnitBeat {
        target: Option<u8>,
        dir: i32,
    },
    /// An absolute BEAT rotary (`FxCore::unit_beat_at`).
    UnitBeatAt {
        target: Option<u8>,
        pos: f32,
    },
    /// FX MODE (`FxCore::toggle_mode`).
    Mode,
    /// An effect chosen by name (`FxCore::select_kind`).
    Kind {
        slot: u8,
        index: u8,
    },
}

#[derive(Clone, Copy)]
enum Cmd {
    Ui(Pending),
    Worker { unit: usize, op: Op },
}

/// What the owner publishes after each batch of commands.
#[derive(Clone, Copy)]
pub(crate) struct Published {
    pub session: u64,
    pub units: [FxCore; 2],
    /// The newest interface edit taken.
    pub ui_seq: u64,
    /// Whether the interface has sent the whole state of both units.
    pub seeded: bool,
    seeded_units: [bool; 2],
}

impl Published {
    /// The switches with the interface's edits that the owner has not taken yet on top.
    pub(crate) fn with(&self, pending: &[Pending]) -> [FxCore; 2] {
        let mut units = self.units;
        for p in pending
            .iter()
            .filter(|p| p.seq > self.ui_seq || p.session != self.session)
        {
            units[p.unit % 2].merge(&p.core, p.mask);
        }
        units
    }
}

/// The owner. Applying is separate from the thread, so tests can drive it directly.
pub(crate) struct State {
    pub published: Published,
}

impl State {
    pub(crate) fn new(initial: FxCore) -> Self {
        Self {
            published: Published {
                session: 0,
                units: [initial; 2],
                ui_seq: 0,
                seeded: false,
                seeded_units: [false; 2],
            },
        }
    }

    /// Apply one command. Returns whether it came from a worker (the owner then submits).
    fn apply(&mut self, cmd: Cmd) -> bool {
        let p = &mut self.published;
        match cmd {
            Cmd::Ui(edit) => {
                if edit.session != p.session {
                    // Another interface instance (tests open several): only its whole state
                    // starts it over.
                    if edit.mask != ALL {
                        return false;
                    }
                    p.session = edit.session;
                    p.ui_seq = 0;
                    p.seeded_units = [false; 2];
                }
                let unit = edit.unit % 2;
                p.units[unit].merge(&edit.core, edit.mask);
                p.ui_seq = p.ui_seq.max(edit.seq);
                p.seeded_units[unit] |= edit.mask == ALL;
                p.seeded = p.seeded_units == [true; 2];
                false
            }
            Cmd::Worker { unit, op } => {
                let core = &mut p.units[unit % 2];
                match op {
                    Op::On(s) => core.toggle(s, true),
                    Op::Select(s, dir) => core.select(s, dir),
                    Op::Beat(s, dir) => core.beat_step(Some(usize::from(s)), dir),
                    Op::UnitBeat { target, dir } => core.unit_beat_step(target, dir),
                    Op::UnitBeatAt { target, pos } => core.unit_beat_at(target, pos),
                    Op::Mode => core.toggle_mode(),
                    Op::Kind { slot, index } => core.select_kind(slot, index),
                }
                true
            }
        }
    }
}

const QUEUE: usize = 256;

pub(crate) struct Switches {
    tx: OnceLock<crossbeam_channel::Sender<Cmd>>,
    published: Mutex<Option<Published>>,
    seeded: AtomicBool,
    /// Each unit's mode as last published, for the MIDI worker's LEVEL rides without a lock:
    /// 0 before the owner has the interface's state, 1 multi, 2 single.
    single: [AtomicU8; 2],
    /// Batches the owner has finished, its submission included (tests wait on it).
    rounds: AtomicU64,
    /// Commands sent and not yet fully handled (submission included).
    in_flight: AtomicU64,
}

pub(crate) static SWITCHES: Switches = Switches::new();

impl Switches {
    const fn new() -> Self {
        Self {
            tx: OnceLock::new(),
            published: Mutex::new(None),
            seeded: AtomicBool::new(false),
            single: [const { AtomicU8::new(0) }; 2],
            rounds: AtomicU64::new(0),
            in_flight: AtomicU64::new(0),
        }
    }

    fn sender(&self) -> Option<&crossbeam_channel::Sender<Cmd>> {
        if let Some(tx) = self.tx.get() {
            return Some(tx);
        }
        let (tx, rx) = crossbeam_channel::bounded(QUEUE);
        let spawned = std::thread::Builder::new()
            .name("fx-switches".into())
            .spawn(move || SWITCHES.run(rx));
        if spawned.is_err() {
            return None;
        }
        // A concurrent first caller may have won: its channel is the one used.
        let _ = self.tx.set(tx);
        self.tx.get()
    }

    /// The owner's latest state, or None before the interface first sent it.
    pub(crate) fn snapshot(&self) -> Option<Published> {
        *self.published.lock()
    }

    /// Whether the owner has the interface's whole state, so a worker press can go to it.
    pub(crate) fn seeded(&self) -> bool {
        self.seeded.load(Ordering::Acquire)
    }

    /// Whether `unit` is in single mode, as the owner last published it (None before the
    /// interface has sent its state). FX MODE reaches the owner without a frame, so a LEVEL
    /// knob turned next must follow this, not the frame's snapshot.
    pub(crate) fn single(&self, unit: usize) -> Option<bool> {
        match self.single[unit % 2].load(Ordering::Acquire) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    pub(crate) fn rounds(&self) -> u64 {
        self.rounds.load(Ordering::Acquire)
    }

    /// An interface edit. False when the queue is full: the interface keeps it pending and
    /// sends it again with its next frame.
    pub(crate) fn edit(&self, edit: Pending) -> bool {
        let sent = self
            .sender()
            .is_some_and(|tx| tx.try_send(Cmd::Ui(edit)).is_ok());
        if sent {
            self.in_flight.fetch_add(1, Ordering::AcqRel);
        }
        sent
    }

    /// A worker's press: never waits. False when the owner cannot take it (not seeded, queue
    /// full), and the interface then applies the press itself.
    pub(crate) fn press(&self, unit: usize, op: Op) -> bool {
        let sent = self.seeded()
            && self
                .tx
                .get()
                .is_some_and(|tx| tx.try_send(Cmd::Worker { unit, op }).is_ok());
        if sent {
            self.in_flight.fetch_add(1, Ordering::AcqRel);
        }
        sent
    }

    /// Tests that check the rack right after a controller message: wait until the owner has
    /// handled and submitted everything sent so far.
    #[cfg(test)]
    pub(crate) fn settle(&self) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while self.in_flight.load(Ordering::Acquire) != 0 && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }

    fn run(&self, rx: crossbeam_channel::Receiver<Cmd>) {
        let mut state: Option<State> = None;
        while let Ok(first) = rx.recv() {
            let mut worker = false;
            let mut handled = 0;
            for cmd in std::iter::once(first).chain(rx.try_iter()) {
                handled += 1;
                let owner = state.get_or_insert_with(|| {
                    // The first command is the interface's whole state (`ALL`), which
                    // replaces this placeholder at once.
                    State::new(match cmd {
                        Cmd::Ui(edit) => edit.core,
                        Cmd::Worker { .. } => return_placeholder(),
                    })
                });
                worker |= owner.apply(cmd);
            }
            if let Some(owner) = &state {
                *self.published.lock() = Some(owner.published);
                self.seeded.store(owner.published.seeded, Ordering::Release);
                for (cell, unit) in self.single.iter().zip(&owner.published.units) {
                    let mode = if owner.published.seeded {
                        1 + u8::from(unit.params.single)
                    } else {
                        0
                    };
                    cell.store(mode, Ordering::Release);
                }
            }
            // Only after a controller press: the interface submits its own edits itself, and
            // the owner taking one of them never touches the mailbox (so never delays a frame).
            if worker {
                super::live::MAIL.recompose();
            }
            self.rounds.fetch_add(1, Ordering::AcqRel);
            self.in_flight.fetch_sub(handled, Ordering::AcqRel);
        }
    }
}

/// Worker presses are refused until the interface has sent its state, so the owner never
/// starts from one; this is only the type's placeholder.
fn return_placeholder() -> FxCore {
    FxCore {
        params: UnitParams::new(),
        hardware_slots: [false; 4],
        idx: [0; 3],
        one_idx: 0,
        beats: [[0; 36]; 4],
        snaps: [None; 36],
    }
}

#[cfg(test)]
pub(crate) fn apply_for_test(state: &mut State, unit: usize, op: Op) {
    state.apply(Cmd::Worker { unit, op });
}

#[cfg(test)]
pub(crate) fn edit_for_test(state: &mut State, edit: Pending) {
    state.apply(Cmd::Ui(edit));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> FxCore {
        let mut c = return_placeholder();
        c.params.single = false;
        for s in 0..3 {
            c.params.slots[s] = SlotParams::new(super::super::list(false).nth(s).unwrap().kind);
        }
        c
    }

    fn seeded() -> State {
        let mut state = State::new(core());
        for unit in 0..2 {
            edit_for_test(
                &mut state,
                Pending {
                    session: 7,
                    seq: 1 + unit as u64,
                    unit,
                    mask: ALL,
                    core: core(),
                },
            );
        }
        assert!(state.published.seeded);
        state
    }

    fn ui(state: &mut State, seq: u64, change: impl FnOnce(&mut FxCore)) {
        let before = state.published.units[0];
        let mut after = before;
        change(&mut after);
        let mask = after.changes(&before);
        assert_ne!(mask, 0);
        edit_for_test(
            state,
            Pending {
                session: 7,
                seq,
                unit: 0,
                mask,
                core: after,
            },
        );
    }

    #[test]
    fn a_merge_of_the_changes_reproduces_every_owned_field_and_keeps_level() {
        let before = core();
        let mut after = before;
        after.set_kind(1, Kind::Reverb);
        after.set_index(2, 3);
        after.toggle(0, true);
        after.params.slots[0].knob = [0.2, 0.9];
        after.params.single = true;
        after.snaps[4] = Some((0.1, 0.2, true, false));
        after.params.slots[2].level = 0.9;
        let mask = after.changes(&before);
        let mut merged = before;
        merged.merge(&after, mask);
        let mut expected = after;
        expected.params.slots[2].level = before.params.slots[2].level;
        assert!(
            merged == expected,
            "every owned field taken, LEVEL left alone"
        );
        assert_eq!(merged.changes(&expected), 0);
    }

    #[test]
    fn interface_and_controller_edits_are_both_kept_in_the_order_they_were_made() {
        // Different fields: neither is lost.
        let mut state = seeded();
        ui(&mut state, 3, |c| c.set_index(1, 2));
        apply_for_test(&mut state, 0, Op::On(0));
        let unit = state.published.units[0];
        assert!(
            unit.params.slots[0].on && unit.hardware_slots[0],
            "the controller's ON"
        );
        assert_eq!(unit.idx[1], 2, "the interface's beat");
        assert_eq!(state.published.ui_seq, 3);

        // The same field: the later edit wins, whichever side made it.
        let mut state = seeded();
        apply_for_test(&mut state, 0, Op::On(0));
        ui(&mut state, 3, |c| c.params.slots[0].on = false);
        assert!(
            !state.published.units[0].params.slots[0].on,
            "interface after controller"
        );
        let mut state = seeded();
        ui(&mut state, 3, |c| c.params.slots[0].on = true);
        apply_for_test(&mut state, 0, Op::On(0));
        assert!(
            !state.published.units[0].params.slots[0].on,
            "controller after interface"
        );

        // Effect and beat select step from the owner's state, not from a stale copy.
        let mut state = seeded();
        let first = state.published.units[0].params.slots[1].kind;
        apply_for_test(&mut state, 0, Op::Select(1, 1));
        apply_for_test(&mut state, 0, Op::Select(1, 1));
        apply_for_test(&mut state, 0, Op::Select(1, -1));
        let list: Vec<Kind> = super::super::list(false).map(|i| i.kind).collect();
        let at = list.iter().position(|k| *k == first).unwrap();
        assert_eq!(
            state.published.units[0].params.slots[1].kind,
            list[(at + 1) % list.len()]
        );
        let idx = state.published.units[0].idx[2];
        apply_for_test(&mut state, 0, Op::Beat(2, 1));
        assert_eq!(state.published.units[0].idx[2], idx + 1);
    }

    #[test]
    fn unit_beat_presses_step_the_target_slot_all_slots_or_single_mode() {
        let mut state = seeded();
        let before = state.published.units[0].idx;
        // Multi mode with a beat target: only that slot.
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeat {
                target: Some(1),
                dir: 1,
            },
        );
        let unit = state.published.units[0];
        assert_eq!(unit.idx, [before[0], before[1] + 1, before[2]]);
        // No target: every multi slot, as the interface's BEAT buttons do.
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeat {
                target: None,
                dir: 1,
            },
        );
        assert_eq!(
            state.published.units[0].idx,
            [before[0] + 1, before[1] + 2, before[2] + 1]
        );
        // Single mode ignores the target and steps its one effect.
        ui(&mut state, 3, |c| c.params.single = true);
        let one = state.published.units[0].one_idx;
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeat {
                target: Some(2),
                dir: 1,
            },
        );
        assert_eq!(state.published.units[0].one_idx, one + 1);
        assert_eq!(
            state.published.units[0].idx,
            [before[0] + 1, before[1] + 2, before[2] + 1],
            "the multi slots are left alone"
        );
        // An absolute rotary picks by position: the top of the range is the last beat.
        let kind = state.published.units[0].params.one.kind;
        let table = super::super::beat_table(kind).0;
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeatAt {
                target: None,
                pos: 1.0,
            },
        );
        let unit = state.published.units[0];
        assert_eq!(unit.one_idx, table.len() - 1);
        assert_eq!(unit.params.one.value, table[table.len() - 1]);
        // Back in multi mode, a targeted rotary at 0 sets only that slot to the first beat.
        ui(&mut state, 4, |c| c.params.single = false);
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeatAt {
                target: Some(2),
                pos: 0.0,
            },
        );
        let unit = state.published.units[0];
        assert_eq!(unit.idx, [before[0] + 1, before[1] + 2, 0]);
        // The interface steps through the same functions, so both give the same result.
        let mut local = unit;
        local.unit_beat_step(Some(0), -1);
        apply_for_test(
            &mut state,
            0,
            Op::UnitBeat {
                target: Some(0),
                dir: -1,
            },
        );
        assert!(state.published.units[0] == local);
    }

    #[test]
    fn fx_mode_and_an_effect_chosen_by_name_follow_the_modes_list() {
        let mut state = seeded();
        let info = |single: bool, n: usize| *super::super::list(single).nth(n).unwrap();
        let index = |k: Kind| super::super::INFO.iter().position(|i| i.kind == k).unwrap() as u8;
        // Multi mode: the chosen effect goes to its own slot, switched off.
        apply_for_test(&mut state, 0, Op::On(1));
        let k = info(false, 3).kind;
        apply_for_test(
            &mut state,
            0,
            Op::Kind {
                slot: 1,
                index: index(k),
            },
        );
        let unit = state.published.units[0];
        assert_eq!(unit.params.slots[1].kind, k);
        assert!(!unit.params.slots[1].on, "a new effect comes in off");
        // FX MODE: single mode, where only the first button chooses.
        apply_for_test(&mut state, 0, Op::Mode);
        assert!(state.published.units[0].params.single);
        let one = info(true, 2).kind;
        apply_for_test(
            &mut state,
            0,
            Op::Kind {
                slot: 1,
                index: index(one),
            },
        );
        assert_ne!(
            state.published.units[0].params.one.kind, one,
            "only button 1"
        );
        apply_for_test(
            &mut state,
            0,
            Op::Kind {
                slot: 0,
                index: index(one),
            },
        );
        assert_eq!(state.published.units[0].params.one.kind, one);
        // An effect the mode's list does not have changes nothing.
        if let Some(multi_only) = super::super::INFO.iter().find(|i| i.single_id < 0) {
            let before = state.published.units[0];
            apply_for_test(
                &mut state,
                0,
                Op::Kind {
                    slot: 0,
                    index: index(multi_only.kind),
                },
            );
            assert!(state.published.units[0] == before);
        }
        apply_for_test(&mut state, 0, Op::Mode);
        assert!(!state.published.units[0].params.single);
    }

    #[test]
    fn a_moving_tempo_alone_leaves_the_frame_inputs_the_same() {
        let inputs = FrameInputs {
            raw: [UnitParams::new(); 2],
            held_release: [None; 2],
            panel: false,
            perf: true,
            master_release: false,
            depth_limit: LiveDepthLimit::default(),
            live_sound: LiveSound::default(),
            numark: None,
            bpm: [[124.0; CHANNELS]; 2],
            quantize: [true; CHANNELS],
            enabled_base: false,
        };
        let mut nudged = inputs;
        nudged.bpm[0][1] = 124.37;
        assert!(nudged != inputs && nudged.same_but_tempo(&inputs));
        let mut other = nudged;
        other.quantize[1] = false;
        assert!(
            !other.same_but_tempo(&inputs),
            "any other input still counts"
        );
    }

    #[test]
    fn edits_of_another_session_or_already_taken_are_not_overlaid_twice() {
        let mut state = seeded();
        // A partial edit from another interface instance is ignored.
        edit_for_test(
            &mut state,
            Pending {
                session: 8,
                seq: 9,
                unit: 0,
                mask: bit(ON),
                core: {
                    let mut c = core();
                    c.params.slots[0].on = true;
                    c
                },
            },
        );
        assert!(!state.published.units[0].params.slots[0].on);
        assert_eq!(state.published.session, 7);
        // Only edits newer than the owner's are overlaid.
        ui(&mut state, 3, |c| c.params.slots[0].on = true);
        let mut later = core();
        later.params.slots[1].on = true;
        let pending = [
            Pending {
                session: 7,
                seq: 3,
                unit: 0,
                mask: bit(ON),
                core: core(), // already taken: must not put slot 0 back off
            },
            Pending {
                session: 7,
                seq: 4,
                unit: 0,
                mask: bit(SLOT_FIELDS + ON),
                core: later,
            },
        ];
        let units = state.published.with(&pending);
        assert!(units[0].params.slots[0].on && units[0].params.slots[1].on);
    }

    #[test]
    fn composing_matches_the_interface_routing_with_the_panel_hidden() {
        let mut owned = [core(); 2];
        owned[0].params.slots[0].on = true;
        owned[0].params.slots[1].on = true;
        owned[0].hardware_slots[0] = true; // only the controller's slot plays with no panel
        let mut raw = [owned[0].params, owned[1].params];
        raw[0].assign[0] = true;
        raw[1].assign[1] = true;
        raw[0].slots[0].on = false; // the interface's stale copy loses to the owner
        raw[0].slots[0].level = 0.3;
        let inputs = FrameInputs {
            raw,
            held_release: [None; 2],
            panel: false,
            perf: true,
            master_release: false,
            depth_limit: LiveDepthLimit::default(),
            live_sound: LiveSound::default(),
            numark: None,
            bpm: [[124.0; CHANNELS]; 2],
            quantize: [true; CHANNELS],
            enabled_base: false,
        };
        let (settings, enabled) = compose(&inputs, &owned);
        assert!(enabled);
        assert!(
            settings[0].slots[0].on && !settings[0].slots[1].on,
            "hidden GUI-only slot stays off"
        );
        assert_eq!(settings[0].slots[0].level, 0.3, "LEVEL is the interface's");
        assert!(settings[0].assign[0]);
        assert!(
            !settings[1].assign.iter().any(|a| *a),
            "an inactive unit keeps no assignment"
        );
        assert_eq!(settings[0].bpm, [124.0; CHANNELS]);
        let mut numark = inputs;
        numark.numark = Some(([false, true, false, false], SlotParams::new(Kind::Echo)));
        let (settings, _) = compose(&numark, &owned);
        assert!(settings[0].single && settings[0].one.on && settings[0].assign[1]);
    }
}
