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
    let slot = SlotParams {
        on,
        level: LEVEL,
        ..SlotParams::new(kind)
    };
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
    drop(lock_prepared_at(
        &shared,
        [unit, UnitParams::new()],
        [false; 4],
        [PadSet::NONE; 4],
        false,
        false,
        RATE,
    ));
    let mut rack = shared.into_inner().expect("a prepared rack");
    rack.enabled = true;
    rack.units[0].params = unit;
    rack
}

fn slot_of(unit: &mut UnitParams) -> &mut SlotParams {
    if unit.single {
        &mut unit.one
    } else {
        &mut unit.slots[0]
    }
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
    let carrier = stereo(
        (0..total).map(|i| CARRIER.1 * (TAU * CARRIER.0 * i as f64 / f64::from(RATE)).sin()),
    );
    let mut applied = Vec::new();
    let mut out = Vec::with_capacity(carrier.len());
    for (b, chunk) in carrier.chunks(BLOCK * 2).enumerate() {
        for &(event, frame) in &at {
            if frame == b * BLOCK {
                let ok = match event {
                    Event::On => {
                        slot_of(&mut unit).on = true;
                        true
                    }
                    Event::Level => {
                        slot_of(&mut unit).level = 0.85;
                        true
                    }
                    Event::Time => {
                        let (table, def, _) = beat_table(kind);
                        if !table.is_empty() {
                            slot_of(&mut unit).value = table[if def + 1 < table.len() {
                                def + 1
                            } else {
                                def - 1
                            }];
                        }
                        !table.is_empty()
                    }
                    Event::Knob => {
                        if unit.single {
                            unit.one.knob[0] = 0.8;
                        }
                        unit.single
                    }
                    Event::BypassIn => {
                        unit.assign[0] = false;
                        true
                    }
                    Event::BypassOut => {
                        unit.assign[0] = true;
                        true
                    }
                    Event::Off => {
                        slot_of(&mut unit).on = false;
                        true
                    }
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
            (
                event,
                ok.then(|| Step {
                    step: rel(max_step(&out, e, e + w)),
                    before: rel(max_step(&out, e - w, e)),
                    settled: rel(max_step(&out, e + settle, e + settle + w)),
                }),
            )
        })
        .collect();
    (rows, out)
}

fn step_at(rows: &[(Event, Option<Step>)], event: Event) -> Step {
    rows.iter()
        .find(|(e, _)| *e == event)
        .and_then(|(_, s)| *s)
        .expect("the event applies")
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
        println!(
            "{kind:?} parity {parity} {event:?}: {s:?}, stands out {:.2} dB",
            s.excess()
        );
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
    // over about 300 ms.
    assert_quiet_with(Kind::EnigmaJet, Event::BypassOut, &[false]);
    let (rows, _) = events(Kind::EnigmaJet, true);
    let s = step_at(&rows, Event::BypassOut);
    println!(
        "ENIGMA JET parity true BypassOut: {s:?}, stands out {:.2} dB (rekordbox's swell)",
        s.excess()
    );
    assert!(
        s.excess() >= 6.0,
        "rekordbox parity no longer reproduces the jet's swell: {s:?}"
    );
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
        println!(
            "ENIGMA JET parity {parity}: peak {:.2} dBFS, {overs} samples over",
            db(f64::from(peak))
        );
        assert_eq!(
            overs,
            0,
            "ENIGMA JET (parity {parity}) peaks at {:.2} dBFS",
            db(f64::from(peak))
        );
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
    let rms = |x: &[f32]| {
        (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len().max(1) as f64)
            .sqrt()
    };
    let reference = rms(&out[(off_at - frames(500.0)) * 2..off_at * 2]);
    let floor = reference * 0.01;
    let windows: Vec<f64> = out[off_at * 2..]
        .chunks(frames(10.0) * 2)
        .map(rms)
        .collect();
    windows
        .iter()
        .rposition(|&e| e >= floor && e > 0.0)
        .map_or(0.0, |last| (last + 1) as f64 * 10.0)
}

#[test]
fn echo_and_reverb_tails_ring_out_after_off() {
    // These cut their tail within 10 ms of OFF; the echoes and REVERB already rang out
    // (#156). The tail is the effect's own decay, whichever parity setting.
    use Kind::*;
    let mut short = Vec::new();
    for (kind, at_least_ms) in [
        (UpEcho, 1000.0),
        (DownEcho, 1000.0),
        (BpfEcho, 500.0),
        (HpfEcho, 500.0),
        (LpfEcho, 500.0),
        (CrushEcho, 500.0),
        (ReverbUp, 200.0),
        (ReverbDown, 200.0),
        (Helix, 200.0),
    ] {
        for parity in [false, true] {
            let tail = tail_after_off(kind, parity);
            println!("{kind:?} parity {parity}: tail {tail} ms after OFF");
            if tail < at_least_ms {
                short.push(format!(
                    "{kind:?} (parity {parity}): {tail} ms < {at_least_ms} ms"
                ));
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

// ---- #261's transition measure (third review of #258) ----
//
// PR #261's FX sound report gives each event a 3 s transition window (the longest RELEASE FX
// at 120 BPM and a 1 s margin), then 500 ms of the effect's steady sound, and measures the
// step crest: each sample step against the RMS of the steps within 2.5 ms on either side, the
// largest of these. A clean sine reads about 3 dB at any level, a hard cut about 23 dB. An
// event "stands out" by its transition's crest over the effect's own texture: the window
// before it when the effect leaves (OFF, bypass), the one after it when it arrives (ON,
// bypass end), the spikier of the two for a parameter step.

const WINDOW_MS: f64 = 3000.0;
const TEXTURE_MS: f64 = 500.0;
const CREST_HALF: usize = 120;

/// The largest step crest (dB) over frames `from..to`, both channels; `None` for near silence.
fn step_crest_db(x: &[f32], from: usize, to: usize, floor: f64) -> Option<f64> {
    let frames = x.len() / 2;
    let (from, to) = (from.max(1), to.min(frames));
    if from >= to {
        return None;
    }
    let (lo, hi) = (
        from.saturating_sub(CREST_HALF).max(1),
        (to + CREST_HALF).min(frames),
    );
    let mut worst: Option<f64> = None;
    for c in 0..2 {
        let step = |i: usize| f64::from(x[i * 2 + c]) - f64::from(x[(i - 1) * 2 + c]);
        let mut energy = vec![0.0];
        let mut sum = 0.0;
        for i in lo..hi {
            sum += step(i).powi(2);
            energy.push(sum);
        }
        for i in from..to {
            let (a, b) = (
                i.saturating_sub(CREST_HALF).max(lo),
                (i + CREST_HALF + 1).min(hi),
            );
            let rms = ((energy[b - lo] - energy[a - lo]).max(0.0) / (b - a) as f64).sqrt();
            if rms > 0.0 && rms >= floor {
                let v = db(step(i).abs() / rms);
                worst = Some(worst.map_or(v, |w| w.max(v)));
            }
        }
    }
    worst
}

/// A silent window counts as a clean sine (3 dB).
fn crest_or_sine(v: Option<f64>) -> f64 {
    v.unwrap_or(3.0)
}

#[derive(Debug, Clone, Copy)]
struct Crest {
    transition: Option<f64>,
    before: Option<f64>,
    settled: Option<f64>,
}

impl Crest {
    fn excess(&self, event: Event) -> f64 {
        let (b, s) = (crest_or_sine(self.before), crest_or_sine(self.settled));
        let texture = match event {
            Event::Off | Event::BypassIn => b,
            Event::On | Event::BypassOut => s,
            _ => b.max(s),
        };
        crest_or_sine(self.transition) - texture
    }
}

/// #261's event sequence with its windows: each event's crest figures (`None` where the kind
/// has no such control).
fn crest_events(kind: Kind, parity: bool) -> Vec<(Event, Option<Crest>)> {
    let _fp = ab_shipped_fp();
    let mut unit = unit_for(kind, parity, false);
    let mut rack = rack_for(unit);
    let (window, texture) = (frames(WINDOW_MS), frames(TEXTURE_MS));
    let first = texture.div_ceil(BLOCK) * BLOCK;
    let spacing = (window + texture).div_ceil(BLOCK) * BLOCK;
    let order = [
        Event::On,
        Event::Level,
        Event::Time,
        Event::Knob,
        Event::BypassIn,
        Event::BypassOut,
        Event::Off,
    ];
    let at: Vec<(Event, usize)> = order
        .iter()
        .enumerate()
        .map(|(k, &e)| (e, first + k * spacing))
        .collect();
    let total = first + order.len() * spacing;
    let carrier = stereo(
        (0..total).map(|i| CARRIER.1 * (TAU * CARRIER.0 * i as f64 / f64::from(RATE)).sin()),
    );
    let mut applied = Vec::new();
    let mut out = Vec::with_capacity(carrier.len());
    for (b, chunk) in carrier.chunks(BLOCK * 2).enumerate() {
        for &(event, frame) in &at {
            if frame == b * BLOCK {
                applied.push(apply_event(event, &mut unit, kind));
                rack.units[0].params = unit;
            }
        }
        run(&mut rack, chunk, &mut out);
    }
    assert!(out.iter().all(|v| v.is_finite()));
    let floor = f64::from(max_step(&carrier, 1, total)) * 1e-5;
    at.iter()
        .zip(applied)
        .map(|(&(event, e), ok)| {
            (
                event,
                ok.then(|| Crest {
                    transition: step_crest_db(&out, e, e + window, floor),
                    before: step_crest_db(&out, e - texture, e, floor),
                    settled: step_crest_db(&out, e + window, e + window + texture, floor),
                }),
            )
        })
        .collect()
}

fn apply_event(event: Event, unit: &mut UnitParams, kind: Kind) -> bool {
    match event {
        Event::On => {
            slot_of(unit).on = true;
            true
        }
        Event::Level => {
            slot_of(unit).level = 0.85;
            true
        }
        Event::Time => {
            let (table, def, _) = beat_table(kind);
            if !table.is_empty() {
                slot_of(unit).value = table[if def + 1 < table.len() {
                    def + 1
                } else {
                    def - 1
                }];
            }
            !table.is_empty()
        }
        Event::Knob => {
            if unit.single {
                unit.one.knob[0] = 0.8;
            }
            unit.single
        }
        Event::BypassIn => {
            unit.assign[0] = false;
            true
        }
        Event::BypassOut => {
            unit.assign[0] = true;
            true
        }
        Event::Off => {
            slot_of(unit).on = false;
            true
        }
    }
}

/// The table in PR #258: these switching events stand out at most 3 dB above the effect's own
/// texture, with rekordbox parity off and on (main: +6.7 to +18.9 dB).
fn assert_texture(kind: Kind, events: &[Event], parities: &[bool]) {
    let mut loud = Vec::new();
    for &parity in parities {
        let rows = crest_events(kind, parity);
        for &event in events {
            let c = rows
                .iter()
                .find(|(e, _)| *e == event)
                .and_then(|(_, c)| *c)
                .expect("the event applies");
            println!(
                "{kind:?} parity {parity} {event:?}: {c:?}, over its texture {:+.2} dB",
                c.excess(event)
            );
            if c.excess(event) > STANDS_OUT_DB {
                loud.push(format!(
                    "{kind:?} (parity {parity}) {event:?}: {:+.1} dB over its texture ({c:?})",
                    c.excess(event)
                ));
            }
        }
    }
    assert!(loud.is_empty(), "{}", loud.join("\n"));
}

const SWITCHES: [Event; 3] = [Event::BypassIn, Event::BypassOut, Event::Off];

#[test]
fn delay_switches_within_its_texture() {
    assert_texture(Kind::Delay, &SWITCHES, &[false, true]);
}

#[test]
fn mt_delay_switches_within_its_texture() {
    assert_texture(Kind::MtDelay, &SWITCHES, &[false, true]);
}

#[test]
fn echo_switches_within_its_texture() {
    assert_texture(Kind::Echo, &SWITCHES, &[false, true]);
}

#[test]
fn ping_pong_switches_within_its_texture() {
    assert_texture(Kind::PingPong, &SWITCHES, &[false, true]);
}

#[test]
fn low_cut_echo_switches_within_its_texture() {
    assert_texture(Kind::LowCutEcho, &SWITCHES, &[false, true]);
}

#[test]
fn reverb_up_switches_within_its_texture() {
    assert_texture(Kind::ReverbUp, &SWITCHES, &[false, true]);
}

#[test]
fn pitch_echo_vinyl_brake_reverb_and_helix_switch_within_their_texture() {
    for kind in [Kind::PitchEcho, Kind::Reverb, Kind::Helix] {
        assert_texture(kind, &SWITCHES, &[false, true]);
    }
    // (VINYL BRAKE's bypass end, +4.0 dB as on main, is its brake starting again: the slowing
    // sound's own steps, not a cut.)
    assert_texture(
        Kind::VinylBrake,
        &[Event::BypassIn, Event::Off],
        &[false, true],
    );
    // ENIGMA JET: parity off only; parity on keeps rekordbox's swell at the turn-on. Its bypass
    // end reads +3.0 dB (main +7.5), so it gets half a dB more room.
    assert_texture(Kind::EnigmaJet, &[Event::BypassIn, Event::Off], &[false]);
    let rows = crest_events(Kind::EnigmaJet, false);
    let c = rows
        .iter()
        .find(|(e, _)| *e == Event::BypassOut)
        .and_then(|(_, c)| *c)
        .unwrap();
    assert!(
        c.excess(Event::BypassOut) <= STANDS_OUT_DB + 0.5,
        "ENIGMA JET's bypass end: {c:?}"
    );
    let rows = crest_events(Kind::EnigmaJet, true);
    let c = rows
        .iter()
        .find(|(e, _)| *e == Event::BypassOut)
        .and_then(|(_, c)| *c)
        .unwrap();
    assert!(
        c.excess(Event::BypassOut) >= 5.0,
        "parity no longer reproduces rekordbox's swell: {c:?}"
    );
}

// ---- Knob and LEVEL moves, and the end of a bypass, with rekordbox parity off ----
//
// The FX sound report's committed reference (2026-12-20) had these events standing out above
// the effect's own texture with rekordbox parity off: REVERB's ROOM SIZE knob +12.7 dB,
// REVERB UP's LEVEL +8.4, REVERB DOWN's LEVEL +3.5, PHASER's bypass end +7.2 and FILTER's
// +3.3 (#173). LPF ECHO's ECHO MIX (+6.3 there) was fixed since by the per-sample MIX ramp;
// its test keeps it so. rekordbox parity keeps rekordbox's interval reads, stepped input
// gain, restart gate and range glide.

#[test]
fn reverb_room_size_moves_within_its_texture() {
    assert_texture(Kind::Reverb, &[Event::Knob], &[false]);
}

#[test]
fn reverb_up_level_moves_within_its_texture() {
    assert_texture(Kind::ReverbUp, &[Event::Level], &[false]);
}

#[test]
fn reverb_down_level_moves_within_its_texture() {
    assert_texture(Kind::ReverbDown, &[Event::Level], &[false]);
}

#[test]
fn lpf_echo_mix_moves_within_its_texture() {
    assert_texture(Kind::LpfEcho, &[Event::Knob], &[false]);
}

// (The end of a bypass makes FILTER and PHASER again, since their sound was over, as a new ON
// does.)

#[test]
fn filter_returns_quietly_after_a_bypass() {
    assert_texture(Kind::Filter, &[Event::BypassOut, Event::On], &[false]);
}

#[test]
fn phaser_returns_quietly_after_a_bypass() {
    assert_texture(Kind::Phaser, &[Event::BypassOut, Event::On], &[false]);
    // rekordbox parity keeps the restart gate and the range glide from 100 Hz, whose steps
    // stand out at a high FEEDBACK.
    let rows = crest_events(Kind::Phaser, true);
    let c = rows
        .iter()
        .find(|(e, _)| *e == Event::BypassOut)
        .and_then(|(_, c)| *c)
        .unwrap();
    println!(
        "PHASER parity true BypassOut: over its texture {:+.2} dB",
        c.excess(Event::BypassOut)
    );
    assert!(
        c.excess(Event::BypassOut) >= 5.0,
        "parity no longer reproduces rekordbox's PHASER start: {c:?}"
    );
}

/// A tone through `kind` (switched on for `on_ms`), then `change` applied after a block of
/// `odd` frames, so the switch falls inside a block and no event spacing lines up with the
/// delay. Returns the switch's crest over the texture before it and the render.
fn switch_mid_block(
    kind: Kind,
    setup: impl Fn(&mut UnitParams),
    on_ms: f64,
    odd: usize,
    change: impl Fn(&mut UnitParams),
    after_ms: f64,
) -> (f64, Vec<f32>, usize) {
    let _fp = ab_shipped_fp();
    let mut unit = unit_for(kind, false, true);
    setup(&mut unit);
    let mut rack = rack_for(unit);
    let total = frames(on_ms) + odd + frames(after_ms);
    let carrier = stereo(
        (0..total).map(|i| CARRIER.1 * (TAU * CARRIER.0 * i as f64 / f64::from(RATE)).sin()),
    );
    let at = frames(on_ms) + odd;
    let mut out = Vec::new();
    run(&mut rack, &carrier[..frames(on_ms) * 2], &mut out);
    run(&mut rack, &carrier[frames(on_ms) * 2..at * 2], &mut out);
    change(&mut unit);
    rack.units[0].params = unit;
    run(&mut rack, &carrier[at * 2..], &mut out);
    assert!(out.iter().all(|v| v.is_finite()));
    let floor = f64::from(max_step(&carrier, 1, total)) * 1e-5;
    let before = crest_or_sine(step_crest_db(&out, at - frames(TEXTURE_MS), at, floor));
    let transition = crest_or_sine(step_crest_db(&out, at, total, floor));
    (transition - before, out, at)
}

#[test]
fn echo_off_puts_no_step_into_the_line_whatever_the_spacing() {
    // Third review of #258: the delayed-send step (the input cut on one sample at OFF, which
    // comes back a delay later) was only covered because a bypass end fell one beat after
    // its start. Here OFF falls 101 frames into a block, at three-quarter and dotted beat
    // values, and the 2.5 s after it hold several repeats.
    let mut loud = Vec::new();
    for kind in [
        Kind::Echo,
        Kind::PingPong,
        Kind::Delay,
        Kind::LowCutEcho,
        Kind::PitchEcho,
        Kind::MtDelay,
    ] {
        for value in [0.75, 1.0] {
            let (excess, _, _) = switch_mid_block(
                kind,
                |u| slot_of(u).value = value,
                2000.0,
                101,
                |u| slot_of(u).on = false,
                2500.0,
            );
            println!("{kind:?} at {value} beats: OFF {excess:+.2} dB over its texture");
            if excess > STANDS_OUT_DB {
                loud.push(format!("{kind:?} at {value} beats: {excess:+.1} dB"));
            }
        }
    }
    assert!(
        loud.is_empty(),
        "OFF left a step in the line:\n{}",
        loud.join("\n")
    );
}

#[test]
fn choosing_another_effect_during_a_ring_out_fades_the_tail() {
    // Third review of #258: selecting another effect called `clear()` and dropped the gate
    // on one sample. Turning an echo off, letting it ring and picking the next effect is a
    // common move; so is turning the selector with the effect on.
    let mut loud = Vec::new();
    for (name, next_on) in [("off, ringing", false), ("on", true)] {
        for (kind, next) in [
            (Kind::Echo, Kind::Filter),
            (Kind::Reverb, Kind::Flanger),
            (Kind::Spiral, Kind::Echo),
        ] {
            let (excess, _, _) = switch_mid_block(
                kind,
                |_| {},
                2000.0,
                101,
                |u| {
                    if !next_on {
                        slot_of(u).on = false;
                    }
                    let (on, level) = (slot_of(u).on, slot_of(u).level);
                    *slot_of(u) = SlotParams {
                        on,
                        level,
                        ..SlotParams::new(next)
                    };
                },
                600.0,
            );
            println!("{kind:?} -> {next:?} ({name}): {excess:+.2} dB over its texture");
            if excess > STANDS_OUT_DB {
                loud.push(format!("{kind:?} -> {next:?} ({name}): {excess:+.1} dB"));
            }
        }
    }
    assert!(
        loud.is_empty(),
        "the selection cut the old effect:\n{}",
        loud.join("\n")
    );
}

/// Noise into `kind` (on, with `setup`), then OFF and the deck unassigned at once, then
/// silence until the rack goes idle (at most `limit_s`). Returns whether it went idle, the
/// output and the frame where OFF fell.
fn ring_out(kind: Kind, setup: impl Fn(&mut UnitParams), limit_s: f64) -> (bool, Vec<f32>, usize) {
    let _fp = ab_shipped_fp();
    let mut unit = unit_for(kind, false, true);
    setup(&mut unit);
    let mut rack = rack_for(unit);
    let n = frames(1000.0);
    let mut seed = 0x2545_f491u32;
    let noise = stereo((0..n).map(|_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        0.2 * (f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0)
    }));
    let mut out = Vec::new();
    run(&mut rack, &noise, &mut out);
    let off_at = out.len() / 2;
    slot_of(&mut unit).on = false;
    unit.assign[0] = false;
    rack.units[0].params = unit;
    let silence = vec![0.0f32; BLOCK * 2];
    let mut idle = false;
    for _ in 0..(limit_s * f64::from(RATE) / BLOCK as f64) as usize {
        run(&mut rack, &silence, &mut out);
        if !rack.active() {
            idle = true;
            break;
        }
    }
    assert!(out.iter().all(|v| v.is_finite()));
    (idle, out, off_at)
}

/// The ring-out ends quietly: its last 5 ms are 60 dB under the sound before OFF, or 20 dB
/// under its level 100 ms before the end (faded, not cut).
fn ends_quietly(out: &[f32], off_at: usize) -> Result<(), String> {
    let rms = |x: &[f32]| {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    };
    let reference = rms(&out[(off_at - frames(500.0)) * 2..off_at * 2]);
    let Some(end) = out.iter().rposition(|v| *v != 0.0).map(|i| i / 2 + 1) else {
        return Ok(());
    };
    let (w, back) = (frames(5.0), frames(100.0));
    if end < off_at + back + w {
        return Ok(());
    }
    let last = rms(&out[(end - w) * 2..end * 2]);
    let earlier = rms(&out[(end - back - w) * 2..(end - back) * 2]);
    if last <= reference * 1e-3 || last <= earlier * 0.1 {
        Ok(())
    } else {
        Err(format!("cut at {:.1} dB re the sound before OFF, {:.2} s after OFF ({:.1} dB re 100 ms earlier)", db(last / reference), (end - off_at) as f64 / f64::from(RATE), db(last / earlier)))
    }
}

fn assert_rings_out_quietly(cases: &[(&str, Kind, fn(&mut UnitParams))]) {
    let mut bad = Vec::new();
    for &(name, kind, setup) in cases {
        let (idle, out, off_at) = ring_out(kind, setup, 40.0);
        let end = out
            .iter()
            .rposition(|v| *v != 0.0)
            .map_or(off_at, |i| i / 2 + 1);
        println!(
            "{name}: rang {:.2} s, idle {idle}",
            (end.max(off_at) - off_at) as f64 / f64::from(RATE)
        );
        if !idle {
            bad.push(format!("{name}: the rack never went idle"));
        }
        if let Err(e) = ends_quietly(&out, off_at) {
            bad.push(format!("{name}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn echoes_ring_out_quietly_at_any_feedback() {
    // Third review of #258: a ring-out that hits its time cap dropped the gate over 3.3 ms
    // while the tail was still loud. FEEDBACK at its top is 1.0 once switched off.
    assert_rings_out_quietly(&[
        ("ECHO, FEEDBACK 1.0", Kind::Echo, |u| u.one.knob[0] = 1.0),
        ("ECHO, FEEDBACK 0.8", Kind::Echo, |u| u.one.knob[0] = 0.8),
        ("PING PONG, FEEDBACK 1.0", Kind::PingPong, |u| {
            u.one.knob[0] = 1.0
        }),
        ("LOW CUT ECHO, FEEDBACK 1.0", Kind::LowCutEcho, |u| {
            u.one.knob[0] = 1.0
        }),
        ("PITCH ECHO, FEEDBACK 1.0", Kind::PitchEcho, |u| {
            u.one.knob[0] = 1.0
        }),
        ("DELAY", Kind::Delay, |_| {}),
        ("MT DELAY", Kind::MtDelay, |_| {}),
        ("SPIRAL, FEEDBACK 1.0", Kind::Spiral, |u| {
            u.one.knob[0] = 1.0
        }),
    ]);
}

#[test]
fn up_and_down_echo_ring_out_quietly_at_long_beat_values() {
    // UP / DOWN ECHO at 8 and 16 beats were cut at about -11 dB; UP ECHO at LEVEL 1 also
    // rises 16.7 % a repeat and passes Nyquist after about 26 repeats.
    assert_rings_out_quietly(&[
        ("UP ECHO, 16 beats", Kind::UpEcho, |u| {
            slot_of(u).value = 16.0
        }),
        ("DOWN ECHO, 16 beats", Kind::DownEcho, |u| {
            slot_of(u).value = 16.0
        }),
        ("UP ECHO, LEVEL 1", Kind::UpEcho, |u| slot_of(u).level = 1.0),
    ]);
}

#[test]
fn up_echo_ends_its_ring_out_before_its_repeats_pass_four_octaves() {
    // At LEVEL 1 each repeat is 16.7 % higher: four octaves after 18 repeats, 9 s at one
    // beat. Its ring-out ends by then (faded), instead of rising past Nyquist.
    let (_, out, off_at) = ring_out(Kind::UpEcho, |u| slot_of(u).level = 1.0, 40.0);
    let end = out
        .iter()
        .rposition(|v| *v != 0.0)
        .map_or(off_at, |i| i / 2 + 1);
    let rang = (end.max(off_at) - off_at) as f64 / f64::from(RATE);
    assert!(rang <= 9.5, "UP ECHO rang {rang:.1} s after OFF");
}

#[test]
fn reverbs_and_helix_ring_out_quietly() {
    // REVERB UP / DOWN always stopped at 8 s, though their decay can need about 50 s to fall
    // 60 dB; HELIX with a 4 s loop was cut at about -12 dB.
    assert_rings_out_quietly(&[
        ("REVERB, DECAY 1.0", Kind::Reverb, |u| u.one.knob[1] = 1.0),
        ("REVERB UP, TIME 1.0", Kind::ReverbUp, |u| {
            u.one.knob[0] = 1.0
        }),
        ("REVERB DOWN, TIME 1.0", Kind::ReverbDown, |u| {
            u.one.knob[0] = 1.0
        }),
        ("HELIX, a 4 s loop", Kind::Helix, |u| slot_of(u).value = 8.0),
    ]);
}

#[test]
fn fx_plus_echoes_ring_out_quietly() {
    assert_rings_out_quietly(&[
        ("BPF ECHO", Kind::BpfEcho, |_| {}),
        ("HPF ECHO", Kind::HpfEcho, |_| {}),
        ("LPF ECHO", Kind::LpfEcho, |_| {}),
        ("CRUSH ECHO", Kind::CrushEcho, |_| {}),
    ]);
}

#[test]
fn echo_release_at_each_device_rate_is_finite_and_allocation_free() {
    use Kind::*;
    let _fp = ab_shipped_fp();
    for kind in [Echo, PingPong] {
        for parity in [false, true] {
            for rate in [44_100, 48_000, 96_000, 192_000] {
                let unit = unit_for(kind, parity, true);
                let shared = Mutex::new(None);
                drop(lock_prepared_at(
                    &shared,
                    [unit, UnitParams::new()],
                    [false; 4],
                    [PadSet::NONE; 4],
                    false,
                    false,
                    rate,
                ));
                let mut rack = shared.into_inner().expect("a prepared live rack");
                rack.enabled = true;
                rack.units[0].params = unit;
                let mut buf = [0.0; BLOCK * 2];
                let mut peak = 0.0_f32;
                let mut wet = 0.0_f32;
                let mut heap = 0;
                // Run past the first half-second repeat, release the route and
                // reassign it while the tail is playing. No render calls before
                // we start counting allocations.
                let blocks = |ms: usize| (ms * rate as usize).div_ceil(1000 * BLOCK);
                let off = blocks(750);
                let back = off + blocks(125);
                let stop = back + blocks(30);
                for b in 0..stop {
                    rack.units[0].params.assign[0] = b < off || b >= back;
                    for (i, frame) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        let time = (b * BLOCK + i) as f64 / f64::from(rate);
                        let v = 0.125 * (TAU * 440.0 * time).sin() as f32;
                        frame.copy_from_slice(&[v, 0.9 * v]);
                    }
                    let dry = buf;
                    let ((), calls) =
                        crate::rt_guard::forbid_alloc(|| rack.process(0, &mut buf, rate));
                    heap += calls;
                    for (&sample, original) in buf.iter().zip(dry) {
                        assert!(sample.is_finite(), "{kind:?} at {rate}, parity {parity}");
                        peak = peak.max(sample.abs());
                        wet = wet.max((sample - original).abs());
                    }
                }
                assert_eq!(heap, 0, "{kind:?} at {rate}, parity {parity}");
                assert!(
                    peak <= 1.0,
                    "{kind:?} at {rate}, parity {parity}, peak {peak}"
                );
                assert!(
                    wet > 1e-5,
                    "did not engage {kind:?} at {rate}, parity {parity}"
                );
                // Also render the complete release at the report's rate. Inactive
                // routes return the input unchanged and let the rack go to sleep.
                if rate == RATE {
                    rack.units[0].params.assign[0] = false;
                    let dry = [0.0625_f32; BLOCK * 2];
                    for _ in 0..blocks(33_000) {
                        if !rack.active() {
                            break;
                        }
                        buf = dry;
                        let ((), calls) =
                            crate::rt_guard::forbid_alloc(|| rack.process(0, &mut buf, rate));
                        assert_eq!(calls, 0);
                        assert!(buf.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
                    }
                    assert!(
                        !rack.active(),
                        "{kind:?} stayed active after OFF, parity {parity}"
                    );
                    buf = dry;
                    rack.process(0, &mut buf, rate);
                    assert_eq!(buf, dry, "{kind:?} changed the bypass signal");
                }
            }
        }
    }
}

#[test]
fn echo_build_up_over_full_scale_stays_where_it_was_accepted() {
    // A held tone in step with the delay builds towards input / (1 - feedback). Since #180
    // kept the decay at any LEVEL, ECHO and PING PONG at FEEDBACK 0.8 and LEVEL 0.85 pass full
    // scale at the effect's output, for the master, headphone and recorder limiters to catch
    // (the user's decision in the third review of #258: keep the build-up). This keeps it from
    // getting worse, and checks the limited output stays within full scale.
    let mut worse = Vec::new();
    for kind in [Kind::Echo, Kind::PingPong] {
        for parity in [false, true] {
            let _fp = ab_shipped_fp();
            let mut unit = unit_for(kind, parity, true);
            slot_of(&mut unit).level = 0.85;
            unit.one.knob[0] = 0.8;
            let mut rack = rack_for(unit);
            let carrier = stereo(
                (0..frames(8000.0))
                    .map(|i| CARRIER.1 * (TAU * CARRIER.0 * i as f64 / f64::from(RATE)).sin()),
            );
            let mut out = Vec::new();
            run(&mut rack, &carrier, &mut out);
            assert!(out.iter().all(|v| v.is_finite()));
            let peak = db(f64::from(out.iter().fold(0.0f32, |m, v| m.max(v.abs()))));
            let overs = out.iter().filter(|v| v.abs() > 1.0).count();
            // What the master (and the headphone and recorder) limiter makes of it.
            let mut limited = out.clone();
            let mut limiter = crate::mixer::Limiter::new();
            for block in limited.chunks_mut(BLOCK * 2) {
                limiter.process(block, 2, RATE, true);
            }
            let limited_peak = db(f64::from(
                limited.iter().fold(0.0f32, |m, v| m.max(v.abs())),
            ));
            let limited_overs = limited.iter().filter(|v| v.abs() > 1.0).count();
            println!("{kind:?} parity {parity}: peak {peak:+.2} dBFS, {overs} samples over; limited {limited_peak:+.2} dBFS, {limited_overs} over");
            if peak > ACCEPTED_ECHO_PEAK_DBFS {
                worse.push(format!("{kind:?} (parity {parity}) peaks at {peak:+.2} dBFS, accepted {ACCEPTED_ECHO_PEAK_DBFS:+.2}"));
            }
            if limited_overs != 0 {
                worse.push(format!("{kind:?} (parity {parity}): the output limiter let {limited_overs} samples over full scale ({limited_peak:+.2} dBFS)"));
            }
        }
    }
    assert!(worse.is_empty(), "{}", worse.join("\n"));
}

/// The accepted build-up (see above): ECHO measured +3.43 dBFS here, plus 0.2 dB.
const ACCEPTED_ECHO_PEAK_DBFS: f64 = 3.65;
