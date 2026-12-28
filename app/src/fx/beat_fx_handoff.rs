//! Device-free #190 spike. No code in the live renderer depends on this module.
//! One fixed Echo slot on Deck 1; the same Rack DSP and fades as Performance mode.
//! A control publisher and renderer have separate ownership. The renderer never
//! spins for a half-published snapshot, takes no control lock, and inspects at most
//! EVENTS_PER_BLOCK transitions per block.

use super::{lock_prepared_at, Kind, LiveDepthLimit, PadSet, Rack, SlotParams, UnitParams};
use parking_lot::Mutex;
use std::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};

const BUS: usize = 0;
const EVENTS_PER_BLOCK: usize = 8;
const MAX_BLOCK_FRAMES: usize = 512;
const ASSIGNED: u64 = 1;
const ENABLED: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Knobs {
    level: f32,
    beats: f32,
}

impl Knobs {
    const START: Self = Self {
        level: 0.65,
        beats: 0.125,
    };

    fn pack(self) -> u64 {
        u64::from(self.level.to_bits()) << 32 | u64::from(self.beats.to_bits())
    }

    fn unpack(bits: u64) -> Self {
        Self {
            level: f32::from_bits((bits >> 32) as u32),
            beats: f32::from_bits(bits as u32),
        }
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Assign(bool),
    Enable(bool),
    Momentary(bool),
}

impl Edge {
    fn pack(self, revision: u64) -> u64 {
        let tag = match self {
            Self::Assign(false) => 0,
            Self::Assign(true) => 1,
            Self::Enable(false) => 2,
            Self::Enable(true) => 3,
            Self::Momentary(false) => 4,
            Self::Momentary(true) => 5,
        };
        (revision << 3) | tag
    }

    fn unpack(value: u64) -> (u64, Self) {
        let value_for = value & 1 != 0;
        let edge = match value & 6 {
            0 => Self::Assign(value_for),
            2 => Self::Enable(value_for),
            _ => Self::Momentary(value_for),
        };
        (value >> 3, edge)
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct State {
    assigned: bool,
    enabled: bool,
    held: bool,
}

impl State {
    fn apply(&mut self, edge: Edge) {
        match edge {
            Edge::Assign(assigned) => {
                if self.assigned != assigned {
                    self.held = false;
                }
                self.assigned = assigned;
            }
            Edge::Enable(enabled) => self.enabled = enabled,
            Edge::Momentary(held) => self.held = self.assigned && held,
        }
    }

    fn persistent(self) -> u64 {
        u64::from(self.assigned) * ASSIGNED | u64::from(self.enabled) * ENABLED
    }

    fn reconcile(persistent: u64) -> Self {
        // A lost press must not be resurrected, and any lost release must
        // disarm the momentary gate. The next fresh press can arm it again.
        Self {
            assigned: persistent & ASSIGNED != 0,
            enabled: persistent & ENABLED != 0,
            held: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    revision: u64,
    knobs: Knobs,
    persistent: u64,
    last_loss: u64,
    losses: u64,
}

/// Single-publisher/single-renderer mailbox. The caller creates both endpoints
/// once; only the publisher writes slots/head, only the renderer writes tail.
/// SeqCst keeps the even/odd snapshot protocol coherent across atomic fields.
struct Mailbox {
    epoch: AtomicU64,
    knobs: AtomicU64,
    persistent: AtomicU64,
    last_loss: AtomicU64,
    losses: AtomicU64,
    head: AtomicUsize,
    tail: AtomicUsize,
    events: [AtomicU64; EVENTS_PER_BLOCK],
}

impl Mailbox {
    fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            knobs: AtomicU64::new(Knobs::START.pack()),
            persistent: AtomicU64::new(0),
            last_loss: AtomicU64::new(0),
            losses: AtomicU64::new(0),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            events: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    fn snapshot(&self) -> Option<Snapshot> {
        let epoch = self.epoch.load(SeqCst);
        if epoch & 1 != 0 {
            return None;
        }
        let snapshot = Snapshot {
            revision: epoch >> 1,
            knobs: Knobs::unpack(self.knobs.load(SeqCst)),
            persistent: self.persistent.load(SeqCst),
            last_loss: self.last_loss.load(SeqCst),
            losses: self.losses.load(SeqCst),
        };
        (epoch == self.epoch.load(SeqCst)).then_some(snapshot)
    }
}

struct Publisher<'a> {
    wire: &'a Mailbox,
    revision: u64,
    state: State,
}

impl<'a> Publisher<'a> {
    fn new(wire: &'a mut Mailbox) -> (Self, &'a Mailbox) {
        // Creating one pair requires exclusive access. Publisher is not Clone
        // and Renderer requires the same unique constructor below.
        let wire: &'a Mailbox = wire;
        (
            Self {
                wire,
                revision: 0,
                state: State::default(),
            },
            wire,
        )
    }

    fn begin(&mut self) -> u64 {
        // The event word has 61 revision bits (over 70,000 years even at
        // one million events per second); revision cannot wrap in a session.
        self.revision += 1;
        let epoch = self.revision << 1;
        self.wire.epoch.store(epoch - 1, SeqCst);
        epoch
    }

    fn set_knobs(&mut self, knobs: Knobs) {
        let epoch = self.begin();
        self.wire.knobs.store(knobs.pack(), SeqCst);
        self.wire.epoch.store(epoch, SeqCst);
    }

    fn push(&mut self, edge: Edge) -> bool {
        let epoch = self.begin();
        self.state.apply(edge);
        self.wire.persistent.store(self.state.persistent(), SeqCst);
        let head = self.wire.head.load(Relaxed);
        let tail = self.wire.tail.load(Acquire);
        let queued = head.wrapping_sub(tail) < EVENTS_PER_BLOCK;
        if queued {
            self.wire.events[head % EVENTS_PER_BLOCK].store(edge.pack(self.revision), Relaxed);
            self.wire.head.store(head.wrapping_add(1), Release);
        } else {
            self.wire.last_loss.store(self.revision, SeqCst);
            self.wire.losses.fetch_add(1, SeqCst);
            self.state.held = false;
        }
        self.wire.epoch.store(epoch, SeqCst);
        queued
    }
}

struct Renderer<'a> {
    wire: &'a Mailbox,
    rack: Box<Rack>,
    rate: u32,
    revision: u64,
    knobs: Knobs,
    state: State,
    losses: u64,
}

/// All DSP/history and capacity checks run before anything renders.
fn prepare(rate: u32) -> Box<Rack> {
    let shared = Mutex::new(None);
    let mut units = [UnitParams::new(); 2];
    let p = &mut units[0];
    p.assign[BUS] = true; // Reserve this bus even when controls initially bypass it.
    p.single = true;
    p.live_depth = Some(LiveDepthLimit::Full);
    p.quantize.fill(false);
    p.one = SlotParams::new(Kind::Echo);
    {
        let mut rack = lock_prepared_at(
            &shared,
            units,
            [false; 4],
            [PadSet::NONE; 4],
            false,
            false,
            rate,
        );
        assert_eq!(
            rack.limited_capacity(),
            None,
            "insufficient prepared capacity"
        );
        rack.enabled = true;
        rack.units[0].params = units[0];
    }
    shared.into_inner().unwrap()
}

fn pair(wire: &mut Mailbox, rate: u32) -> (Publisher<'_>, Renderer<'_>) {
    let (publisher, wire) = Publisher::new(wire);
    let renderer = Renderer {
        wire,
        rack: prepare(rate),
        rate,
        revision: 0,
        knobs: Knobs::START,
        state: State::default(),
        losses: 0,
    };
    (publisher, renderer)
}

impl Renderer<'_> {
    fn apply_controls(&mut self) {
        let Some(snapshot) = self.wire.snapshot() else {
            // The producer may be descheduled between field stores. Keep the
            // last complete controls and the current wet path for this block.
            return;
        };
        if snapshot.revision == self.revision {
            return;
        }

        let resync = snapshot.last_loss > self.revision;
        if resync {
            self.state = State::reconcile(snapshot.persistent);
            self.losses = snapshot.losses;
        }
        let mut tail = self.wire.tail.load(Relaxed);
        let head = self.wire.head.load(Acquire);
        for _ in 0..EVENTS_PER_BLOCK {
            if tail == head {
                break;
            }
            let (revision, edge) =
                Edge::unpack(self.wire.events[tail % EVENTS_PER_BLOCK].load(Relaxed));
            // Never consume an edge beyond the settings snapshot. On loss,
            // discard the entire uncertain prefix, not only the failed edge.
            if revision > snapshot.revision {
                break;
            }
            if !resync {
                self.state.apply(edge);
            }
            tail = tail.wrapping_add(1);
        }
        self.wire.tail.store(tail, Release);
        self.revision = snapshot.revision;
        self.knobs = snapshot.knobs;
    }

    fn render(&mut self, stereo: &mut [f32]) {
        assert!(stereo.len() % 2 == 0 && stereo.len() <= MAX_BLOCK_FRAMES * 2);
        if stereo.is_empty() {
            return;
        }
        // Edges are interpreted in order but applied to DSP at block start:
        // a press and release wholly inside a block do not invent a pulse.
        self.apply_controls();
        render_block(&mut self.rack, self.rate, self.state, self.knobs, stereo);
    }
}

fn render_block(rack: &mut Rack, rate: u32, state: State, knobs: Knobs, stereo: &mut [f32]) {
    let p = &mut rack.units[0].params;
    p.assign[BUS] = state.assigned;
    p.one.on = state.enabled || state.held;
    p.one.level = knobs.level;
    p.one.value = knobs.beats;
    // Route removal goes through the existing rack fade, not a new policy.
    rack.process(BUS, stereo, rate);
}

const RATES: [u32; 3] = [48_000, 96_000, 192_000];
const BLOCKS: [usize; 2] = [64, 512];
const ON: State = State {
    assigned: true,
    enabled: true,
    held: false,
};

fn input(block: &mut [f32], frame: usize, rate: u32) {
    for (i, pair) in block.chunks_exact_mut(2).enumerate() {
        let p = (frame + i) as f64 * (std::f64::consts::TAU * 173.0 / f64::from(rate));
        pair[0] = (p.sin() * 0.17) as f32;
        pair[1] = ((p * 1.37).cos() * 0.13) as f32;
    }
}

#[test]
fn held_legacy_control_lock_bypasses_audible_echo_but_incomplete_snapshot_keeps_wet_output() {
    for rate in RATES {
        let mut wire = Mailbox::new();
        let (mut ui, mut render) = pair(&mut wire, rate);
        let mut reference = prepare(rate);
        let shared = Mutex::new(prepare(rate));
        assert!(ui.push(Edge::Assign(true)));
        assert!(ui.push(Edge::Enable(true)));
        let mut offset = 0;
        for frames in BLOCKS {
            let mut dry = [0.0; MAX_BLOCK_FRAMES * 2];
            let mut reference_buf = dry;
            let mut voice = dry;
            let mut legacy = dry;
            for _ in 0..((rate as usize / 8) / frames + 2) {
                input(&mut dry[..frames * 2], offset, rate);
                offset += frames;
                voice.copy_from_slice(&dry);
                reference_buf.copy_from_slice(&dry);
                render.render(&mut voice[..frames * 2]);
                render_block(
                    &mut reference,
                    rate,
                    ON,
                    Knobs::START,
                    &mut reference_buf[..frames * 2],
                );
                render_block(
                    &mut shared.lock(),
                    rate,
                    ON,
                    Knobs::START,
                    &mut dry[..frames * 2],
                );
                assert_eq!(voice, reference_buf);
                assert_eq!(voice, dry, "uncontended legacy reference");
            }
            input(&mut dry[..frames * 2], offset, rate);
            offset += frames;
            voice.copy_from_slice(&dry);
            reference_buf.copy_from_slice(&dry);
            legacy.copy_from_slice(&dry);
            let epoch = ui.begin();
            ui.wire.knobs.store(
                Knobs {
                    level: 0.05,
                    beats: 0.125,
                }
                .pack(),
                SeqCst,
            );
            let timeouts = AtomicU64::new(0);
            // Hold the shared legacy rack while running a callback with no
            // remaining wait budget. The alternate publisher is also stalled
            // with an odd epoch: neither test depends on a wall-clock delay.
            {
                let _ui_has_the_rack = shared.lock();
                let mut wait = std::time::Duration::ZERO;
                if let Some(mut rack) = crate::audio::lock_for_audio(&shared, &timeouts, &mut wait)
                {
                    render_block(&mut rack, rate, ON, Knobs::START, &mut legacy[..frames * 2]);
                }
                let ((), heap) =
                    crate::rt_guard::forbid_alloc(|| render.render(&mut voice[..frames * 2]));
                assert_eq!(heap, 0, "{rate} Hz, {frames} frames");
            }
            // Finish the simulated publication without introducing a knob change.
            ui.wire.knobs.store(Knobs::START.pack(), SeqCst);
            ui.wire.epoch.store(epoch, SeqCst);
            render_block(
                &mut reference,
                rate,
                ON,
                Knobs::START,
                &mut reference_buf[..frames * 2],
            );
            assert_eq!(timeouts.load(Relaxed), 1);
            assert_eq!(legacy, dry, "the dropped legacy FX buffer was dry");
            assert_eq!(voice, reference_buf);
            assert!(voice[..frames * 2]
                .iter()
                .zip(&dry)
                .any(|(wet, dry)| (wet - dry).abs() > 1e-4));
            // Advance the held legacy reference past the simulated miss so
            // the next iteration again starts from matching histories.
            render_block(
                &mut shared.lock(),
                rate,
                ON,
                Knobs::START,
                &mut dry[..frames * 2],
            );
        }
    }
}

#[test]
fn latest_knob_pair_and_ordered_edges_match_existing_rack_with_no_heap_traffic() {
    let mut wire = Mailbox::new();
    let rate = 48_000;
    let (mut ui, mut render) = pair(&mut wire, rate);
    let mut reference = prepare(rate);
    assert!(ui.push(Edge::Assign(true)));
    assert!(ui.push(Edge::Momentary(true)));

    let mut frames = 0;
    for block in 0..48 {
        // Flood coalescible settings without consuming event-ring entries.
        let knobs = Knobs {
            level: if block < 24 { 0.75 } else { 0.2 },
            beats: 0.125,
        };
        for update in 0..20 {
            ui.set_knobs(Knobs {
                level: update as f32 * 0.025,
                beats: 0.25,
            });
        }
        ui.set_knobs(knobs);
        if block == 12 {
            assert!(ui.push(Edge::Momentary(false)));
            assert!(ui.push(Edge::Enable(true)));
        }
        if block == 24 {
            assert!(ui.push(Edge::Enable(false)));
            assert!(ui.push(Edge::Momentary(true)));
            assert!(ui.push(Edge::Assign(false)));
            assert!(ui.push(Edge::Assign(true)));
        }
        let expected = State {
            assigned: true,
            enabled: (12..24).contains(&block),
            held: block < 12,
        };
        let mut actual = [0.0; 128];
        input(&mut actual, frames, rate);
        frames += actual.len() / 2;
        let mut want = actual;
        render_block(&mut reference, rate, expected, knobs, &mut want);
        let ((), heap) = crate::rt_guard::forbid_alloc(|| render.render(&mut actual));
        assert_eq!(heap, 0);
        assert_eq!(render.knobs, knobs);
        assert_eq!(render.state, expected);
        assert_eq!(render.losses, 0);
        assert_eq!(actual, want);
    }
}

#[test]
fn queue_saturation_reports_loss_disarms_release_and_keeps_new_route_and_enable() {
    let mut wire = Mailbox::new();
    let (mut ui, mut render) = pair(&mut wire, 48_000);
    let mut stereo = [0.15; 128];
    assert!(ui.push(Edge::Assign(true)));
    assert!(ui.push(Edge::Momentary(true)));
    render.render(&mut stereo);
    assert!(render.state.held);
    for _ in 0..EVENTS_PER_BLOCK {
        assert!(ui.push(Edge::Momentary(true)));
    }
    assert!(!ui.push(Edge::Momentary(false)));
    assert!(!ui.push(Edge::Assign(false)));
    assert!(!ui.push(Edge::Enable(true)));
    assert!(!ui.push(Edge::Assign(true)));
    let ((), heap) = crate::rt_guard::forbid_alloc(|| render.render(&mut stereo));
    assert_eq!(heap, 0);
    assert_eq!(render.state, ON);
    assert_eq!(render.losses, 4);
    assert_eq!(ui.wire.head.load(Relaxed), ui.wire.tail.load(Relaxed));

    assert!(ui.push(Edge::Enable(false)));
    assert!(ui.push(Edge::Momentary(true)));
    render.render(&mut stereo);
    assert!(
        render.state.held && !render.state.enabled,
        "fresh presses work after recovery"
    );
    assert!(ui.push(Edge::Momentary(false)));
    render.render(&mut stereo);
    assert!(!render.state.held);
    assert_eq!(render.losses, 4);
}

#[test]
fn rate_change_is_a_fresh_prepared_pair_with_no_old_echo_or_pending_press() {
    let mut old_wire = Mailbox::new();
    let (mut old_ui, mut old_render) = pair(&mut old_wire, 48_000);
    assert!(old_ui.push(Edge::Assign(true)));
    assert!(old_ui.push(Edge::Momentary(true)));
    for _ in 0..96 {
        old_render.render(&mut [0.2; 128]);
    }
    assert!(old_ui.push(Edge::Momentary(false)));
    assert!(old_ui.push(Edge::Momentary(true)));
    // Stop the old endpoint and prepare its replacement on the control side:
    // this spike does not implement a live device swap or migrate tails.
    drop(old_render);
    let mut next_wire = Mailbox::new();
    let (mut next_ui, mut next_render) = pair(&mut next_wire, 96_000);
    assert!(next_ui.push(Edge::Assign(true)));
    let mut silence = [0.0; 128];
    for _ in 0..192 {
        let ((), heap) = crate::rt_guard::forbid_alloc(|| next_render.render(&mut silence));
        assert_eq!(heap, 0);
        assert_eq!(silence, [0.0; 128]);
        assert!(!next_render.state.held);
    }
}

/// Opt-in timing (use a release build on a controlled host); not a CI gate.
#[test]
#[ignore = "diagnostic timing; run in a release build on a controlled host"]
fn beat_fx_handoff_render_timing_matrix() {
    use std::time::Instant;
    const SAMPLE_COUNT: usize = 1_000;
    for rate in RATES {
        for frames in BLOCKS {
            let mut wire = Mailbox::new();
            let (mut ui, mut render) = pair(&mut wire, rate);
            assert!(ui.push(Edge::Assign(true)));
            assert!(ui.push(Edge::Enable(true)));
            let mut stereo = [0.0; MAX_BLOCK_FRAMES * 2];
            let mut samples_ns = [0u64; SAMPLE_COUNT];
            for (index, elapsed) in samples_ns.iter_mut().enumerate() {
                // Include a steady stream of versioned settings updates in
                // the render path without timing producer-side synthesis.
                ui.set_knobs(Knobs {
                    level: if index % 2 == 0 { 0.55 } else { 0.6 },
                    beats: 0.125,
                });
                input(&mut stereo[..frames * 2], index * frames, rate);
                let start = Instant::now();
                render.render(std::hint::black_box(&mut stereo[..frames * 2]));
                *elapsed = start.elapsed().as_nanos() as u64;
            }
            samples_ns.sort_unstable();
            let budget_us = 1e6 * frames as f64 / f64::from(rate);
            let p95_us = samples_ns[949] as f64 / 1e3;
            let p99_us = samples_ns[989] as f64 / 1e3;
            println!(
                "{rate} Hz / {frames} frames: p95 {p95_us:.2} us, p99 {p99_us:.2} us ({:.2}% of {budget_us:.2} us buffer)",
                100.0 * p99_us / budget_us,
            );
        }
    }
}
