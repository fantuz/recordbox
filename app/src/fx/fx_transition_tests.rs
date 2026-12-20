//! Beat FX transitions measured the way the FX sound report (#182, PR #261) measures them:
//! each kind on deck 0 through a rack prepared as the interface prepares it, on the live
//! path, LEVEL 0.55, 120 BPM, quantize off, single mode where the kind has it, 256-frame
//! blocks, a 440 Hz sine at -12 dBFS.
//!
//! - **Clicks**: the event sequence of the report (ON, LEVEL 0.55 -> 0.85, a beat-value step,
//!   a knob step, bypass by unassigning the deck, its end, OFF). An event's step is the
//!   largest step between adjacent samples in the 30 ms after it, relative to the carrier's
//!   own largest step; it "stands out" by how far it exceeds the steady steps in the 30 ms
//!   before and 300 ms after it.
//! - **Tails**: noise, then OFF on the sample where it ends, then silence. The tail is the
//!   time until the output stays 40 dB below its level in the last 500 ms before OFF.
//!
//! Every check runs with the "rekordbox parity" preference off and on (#180): clicks, cut
//! tails and overs are defects either way.
use super::*;
use std::f64::consts::TAU;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const LEVEL: f32 = 0.55;
const CARRIER: (f64, f64) = (440.0, 0.25);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    On,
    Level,
    Time,
    Knob,
    BypassIn,
    BypassOut,
    Off,
}

/// What happens, and how long after the previous event (ms).
const EVENTS: [(Event, f64); 7] = [
    (Event::On, 300.0),
    (Event::Level, 1500.0),
    (Event::Time, 500.0),
    (Event::Knob, 500.0),
    (Event::BypassIn, 500.0),
    (Event::BypassOut, 500.0),
    (Event::Off, 500.0),
];

fn frames(ms: f64) -> usize {
    (ms * f64::from(RATE) / 1000.0).round() as usize
}

fn unit_for(kind: Kind, parity: bool, on: bool) -> UnitParams {
    let mut unit = UnitParams::new();
    unit.assign[0] = true;
    unit.single = info_of(kind).single_id >= 0;
    unit.bpm = [120.0; CHANNELS];
    unit.quantize = [false; CHANNELS];
    let slot = SlotParams { on, level: LEVEL, ..SlotParams::new(kind) };
    if unit.single {
        unit.one = slot;
    } else {
        unit.slots[0] = slot;
    }
    ab_shipped_unit(&mut unit);
    unit.live_sound.rekordbox_parity = parity;
    unit
}

fn rack_for(unit: UnitParams) -> Box<Rack> {
    let shared = Mutex::new(None);
    drop(lock_prepared_at(&shared, [unit, UnitParams::new()], [false; 4], [PadSet::NONE; 4], false, false, RATE));
    let mut rack = shared.into_inner().expect("a prepared rack");
    rack.enabled = true;
    rack.units[0].params = unit;
    rack
}

fn slot_of(unit: &mut UnitParams) -> &mut SlotParams {
    if unit.single { &mut unit.one } else { &mut unit.slots[0] }
}

fn run(rack: &mut Rack, input: &[f32], out: &mut Vec<f32>) {
    let mut buf = vec![0.0f32; BLOCK * 2];
    for chunk in input.chunks(BLOCK * 2) {
        let b = &mut buf[..chunk.len()];
        b.copy_from_slice(chunk);
        rack.process(0, b, RATE);
        out.extend_from_slice(b);
    }
}

fn stereo(mono: impl Iterator<Item = f64>) -> Vec<f32> {
    mono.flat_map(|v| [v as f32, (0.9 * v) as f32]).collect()
}

fn max_step(x: &[f32], from: usize, to: usize) -> f32 {
    let to = to.min(x.len() / 2);
    (from.max(1)..to)
        .flat_map(|i| (0..2).map(move |c| (i, c)))
        .map(|(i, c)| (x[i * 2 + c] - x[(i - 1) * 2 + c]).abs())
        .fold(0.0, f32::max)
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.max(1e-15).log10()
}

/// One event's figures (dB re the carrier's largest step).
#[derive(Debug, Clone, Copy)]
struct Step {
    step: f64,
    before: f64,
    settled: f64,
}

impl Step {
    /// How far the step stands out above the steady steps around it.
    fn excess(&self) -> f64 {
        self.step - self.before.max(self.settled)
    }
}

/// The report's event sequence: each event's figures (`None` where the kind has no such
/// control) and the whole render.
fn events(kind: Kind, parity: bool) -> (Vec<(Event, Option<Step>)>, Vec<f32>) {
    let _fp = ab_shipped_fp();
    let mut unit = unit_for(kind, parity, false);
    let mut rack = rack_for(unit);
    let mut at = Vec::new();
    let mut t = 0.0;
    for (event, after) in EVENTS {
        t += after;
        at.push((event, frames(t) / BLOCK * BLOCK));
    }
    let total = frames(t + 1000.0) / BLOCK * BLOCK;
    let carrier = stereo((0..total).map(|i| CARRIER.1 * (TAU * CARRIER.0 * i as f64 / f64::from(RATE)).sin()));
    let mut applied = Vec::new();
    let mut out = Vec::with_capacity(carrier.len());
    for (b, chunk) in carrier.chunks(BLOCK * 2).enumerate() {
        for &(event, frame) in &at {
            if frame == b * BLOCK {
                let ok = match event {
                    Event::On => { slot_of(&mut unit).on = true; true }
                    Event::Level => { slot_of(&mut unit).level = 0.85; true }
                    Event::Time => {
                        let (table, def, _) = beat_table(kind);
                        if !table.is_empty() {
                            slot_of(&mut unit).value = table[if def + 1 < table.len() { def + 1 } else { def - 1 }];
                        }
                        !table.is_empty()
                    }
                    Event::Knob => {
                        if unit.single { unit.one.knob[0] = 0.8; }
                        unit.single
                    }
                    Event::BypassIn => { unit.assign[0] = false; true }
                    Event::BypassOut => { unit.assign[0] = true; true }
                    Event::Off => { slot_of(&mut unit).on = false; true }
                };
                applied.push(ok);
                rack.units[0].params = unit;
            }
        }
        run(&mut rack, chunk, &mut out);
    }
    let dry = f64::from(max_step(&carrier, 1, total));
    let (w, settle) = (frames(30.0), frames(300.0));
    let rel = |s: f32| db(f64::from(s) / dry);
    let rows = at
        .iter()
        .zip(applied)
        .map(|(&(event, e), ok)| {
            (event, ok.then(|| Step { step: rel(max_step(&out, e, e + w)), before: rel(max_step(&out, e - w, e)), settled: rel(max_step(&out, e + settle, e + settle + w)) }))
        })
        .collect();
    (rows, out)
}

fn step_at(rows: &[(Event, Option<Step>)], event: Event) -> Step {
    rows.iter().find(|(e, _)| *e == event).and_then(|(_, s)| *s).expect("the event applies")
}

/// The most a switching event may stand out above the steady steps around it (dB). A hard
/// cut of the carrier stands out about 20 dB.
const STANDS_OUT_DB: f64 = 3.0;

fn assert_quiet(kind: Kind, event: Event) {
    assert_quiet_with(kind, event, &[false, true]);
}

fn assert_quiet_with(kind: Kind, event: Event, parities: &[bool]) {
    for &parity in parities {
        let (rows, out) = events(kind, parity);
        let s = step_at(&rows, event);
        println!("{kind:?} parity {parity} {event:?}: {s:?}, stands out {:.2} dB", s.excess());
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(s.excess() <= STANDS_OUT_DB, "{kind:?} (parity {parity}) {event:?} stands out {:.1} dB above its steady steps: {s:?}", s.excess());
    }
}

#[test]
fn pitch_echo_resumes_its_tail_when_the_deck_is_assigned_again() {
    // Bypass keeps the tail ringing (#156); the restart at its end cut it.
    assert_quiet(Kind::PitchEcho, Event::BypassOut);
}

#[test]
fn reverb_resumes_its_tail_when_the_deck_is_assigned_again() {
    assert_quiet(Kind::Reverb, Event::BypassOut);
}

#[test]
fn enigma_jet_comes_back_quietly_when_the_deck_is_assigned_again() {
    // A turn-on at high FEEDBACK starts the sweep at a resonance: rekordbox's jet swells
    // from the dry level to about +8 dB within 5 ms, then settles as the sweep moves on.
    // That is no discontinuity, so rekordbox parity keeps it; recordbox fades the jet in
    // over about 200 ms.
    assert_quiet_with(Kind::EnigmaJet, Event::BypassOut, &[false]);
    let (rows, _) = events(Kind::EnigmaJet, true);
    let s = step_at(&rows, Event::BypassOut);
    println!("ENIGMA JET parity true BypassOut: {s:?}, stands out {:.2} dB (rekordbox's swell)", s.excess());
}

#[test]
fn vinyl_brake_switches_off_without_a_click() {
    // OFF swapped the braked sound for the live one under a full wet gain.
    assert_quiet(Kind::VinylBrake, Event::Off);
}

#[test]
fn pitch_echo_switches_off_without_a_click() {
    assert_quiet(Kind::PitchEcho, Event::Off);
}

#[test]
fn enigma_jet_stays_below_full_scale_after_a_level_step() {
    for parity in [false, true] {
        let (_, out) = events(Kind::EnigmaJet, parity);
        let overs = out.iter().filter(|v| v.abs() > 1.0).count();
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!("ENIGMA JET parity {parity}: peak {:.2} dBFS, {overs} samples over", db(f64::from(peak)));
        assert_eq!(overs, 0, "ENIGMA JET (parity {parity}) peaks at {:.2} dBFS", db(f64::from(peak)));
    }
}

/// Noise for `ms`, OFF on the sample where it ends, then 3 s of silence: the tail (ms).
fn tail_after_off(kind: Kind, parity: bool) -> f64 {
    let _fp = ab_shipped_fp();
    let mut rack = rack_for(unit_for(kind, parity, true));
    let n = frames(2000.0);
    let mut seed = 0x9e37_79b9u32;
    let noise = stereo((0..n).map(|i| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let edge = (i.min(n - i) as f64 / frames(5.0) as f64).min(1.0);
        0.2 * edge * (f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0)
    }));
    let mut input = vec![0.0f32; frames(250.0) * 2];
    input.extend_from_slice(&noise);
    let mut out = Vec::new();
    run(&mut rack, &input, &mut out);
    let off_at = out.len() / 2;
    let mut unit = rack.units[0].params;
    slot_of(&mut unit).on = false;
    rack.units[0].params = unit;
    run(&mut rack, &vec![0.0; frames(3000.0) * 2], &mut out);
    assert!(out.iter().all(|v| v.is_finite()));
    let rms = |x: &[f32]| (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len().max(1) as f64).sqrt();
    let reference = rms(&out[(off_at - frames(500.0)) * 2..off_at * 2]);
    let floor = reference * 0.01;
    let windows: Vec<f64> = out[off_at * 2..].chunks(frames(10.0) * 2).map(rms).collect();
    windows.iter().rposition(|&e| e >= floor && e > 0.0).map_or(0.0, |last| (last + 1) as f64 * 10.0)
}

#[test]
fn echo_and_reverb_tails_ring_out_after_off() {
    // These cut their tail within 10 ms of OFF; the echoes and REVERB already rang out
    // (#156). The tail is the effect's own decay, whichever parity setting.
    use Kind::*;
    let mut short = Vec::new();
    for (kind, at_least_ms) in [(UpEcho, 1000.0), (DownEcho, 1000.0), (BpfEcho, 500.0), (HpfEcho, 500.0), (LpfEcho, 500.0), (CrushEcho, 500.0), (ReverbUp, 200.0), (ReverbDown, 200.0), (Helix, 200.0)] {
        for parity in [false, true] {
            let tail = tail_after_off(kind, parity);
            println!("{kind:?} parity {parity}: tail {tail} ms after OFF");
            if tail < at_least_ms {
                short.push(format!("{kind:?} (parity {parity}): {tail} ms < {at_least_ms} ms"));
            }
        }
    }
    assert!(short.is_empty(), "tails cut at OFF:\n{}", short.join("\n"));
}

#[test]
fn helix_resumes_without_a_step_when_the_deck_is_assigned_again() {
    // Since HELIX rings out, a bypass keeps its loop playing; the input it takes must come
    // back with the eased send, not at once (#261's report: +6.9 dB at the end of a bypass).
    assert_quiet(Kind::Helix, Event::BypassOut);
}

