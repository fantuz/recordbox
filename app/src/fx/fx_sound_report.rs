//! FX sound report (#182): every Beat FX at fixed parameters, from synthetic signals.
//!
//! Each kind runs on deck 0 through a rack prepared the way the interface prepares it
//! (`lock_prepared_at`), on the live path (`ab_shipped_unit`) and in the callback's
//! floating-point mode (`ab_shipped_fp`), at LEVEL 0.55, 120 BPM, default beat value and
//! knobs, quantize off. Single mode where the kind has one, as `fx_quality` does.
//!
//! - **Signals** (48 kHz): a band-limited impulse (-6 dBFS peak), a log sine sweep (20 Hz to 20 kHz), pink noise and a
//!   click track at 120 BPM. Each is preceded by 250 ms of silence with the effect already
//!   ON. The impulse is followed by 5 s with the effect still ON (the effect's own decay);
//!   the others are switched OFF on the sample where they end, then 3 s of silence (the
//!   tail after OFF). Reported: peak, RMS and integrated loudness, overs (samples above full
//!   scale), the decay time (impulse) and the tail time (the others), both to -40 dB.
//! - **High rates**: the impulse and the sweep again at 96 and 192 kHz.
//! - **Events** (48 kHz) on a 440 Hz sine at -12 dBFS: switch-on, a LEVEL step 0.55 -> 0.85,
//!   a beat-value step, a knob-1 step (single mode), bypass (the deck unassigned from the
//!   unit with the effect ON) and its end, and switch-off. Each event has its whole
//!   transition to itself: 3 s (the longest RELEASE FX at 120 BPM, BACK SPIN's 2 s, and a
//!   1 s margin, so a release's end, a repeat of a click or a cut tail falls inside), then
//!   500 ms of the effect's steady sound, which is also the window before the next event.
//!   For each, over the transition, the 500 ms before it and the 500 ms after it: the
//!   largest step between adjacent samples, in dB relative to the clean carrier's largest
//!   step (0 dB: nothing stands out; a hard cut of the carrier reads about +20 dB), which
//!   grows with the level; and the step crest (`sound_measure::step_crest_db`: each step
//!   against the RMS of the steps within 2.5 ms), which doesn't, and which the gate reads.
//! - **CPU**: the time `Rack::process` takes per 512-frame buffer on pink noise with the
//!   effect ON, at 48 and 192 kHz: median, p99 and maximum, also as a share of the buffer
//!   period. Timing depends on the machine; it is reported, never compared.
//! - **rekordbox parity** (#180): render every signal, event and CPU sample with
//!   `LiveSound::rekordbox_parity` off and on.
//!
//! `fx_sound_report` is ignored (a measurement job, about a minute): the "FX sound report"
//! CI step runs it with `RECORDBOX_FX_RENDER_REPORT_DIR` set, and
//! `packaging/fx_sound_report.py` writes the summary and compares the numbers with
//! `packaging/fx_sound_baseline.json`, failing on new clicks or overs. See
//! docs/FX-SOUND-REPORT.md.
use super::*;
use crate::sound_measure::{self as m, round_to};
use serde::Serialize;
use std::f64::consts::TAU;
use std::time::Instant;

const SCHEMA: &str = "recordbox-fx-sound-v2";
const RATE: u32 = 48_000;
const HIGH_RATES: [u32; 2] = [96_000, 192_000];
const CPU_RATES: [u32; 2] = [48_000, 192_000];
const BLOCK: usize = 256;
const CPU_BLOCK: usize = 512;
const CPU_WARM: usize = 40;
const CPU_BUFFERS: usize = 300;
const LEVEL: f32 = 0.55;
const LEVEL_STEP: f32 = 0.85;
const KNOB_STEP: f32 = 0.8;
const BPM: f32 = 120.0;
const DROP_DB: f64 = 40.0;
const PRE_MS: f64 = 250.0;
const SIGNAL_MS: f64 = 2000.0;
const IMPULSE_MS: f64 = 5000.0;
const TAIL_MS: f64 = 3000.0;
const TAIL_REFERENCE_MS: f64 = 500.0;
/// Added to the longest release for an event's transition window (`release_window_ms`).
const RELEASE_MARGIN_MS: f64 = 1000.0;
/// The effect's steady sound around an event: before it, and after its transition.
const TEXTURE_MS: f64 = 500.0;
/// The step crest compares each step with the steps this far on either side.
const CREST_HALF_MS: f64 = 2.5;
const CARRIER_HZ: f64 = 440.0;
const CARRIER_AMPLITUDE: f64 = 0.25;

/// One setting of the "rekordbox parity" preference (#180).
struct Parity {
    label: &'static str,
    apply: fn(&mut UnitParams),
}

const PARITY: [Parity; 2] = [
    Parity {
        label: "off",
        apply: |unit| unit.live_sound.rekordbox_parity = false,
    },
    Parity {
        label: "on",
        apply: |unit| unit.live_sound.rekordbox_parity = true,
    },
];
const PARITY_SWITCH: bool = true;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Signal {
    Impulse,
    Sweep,
    Noise,
    Clicks,
}

impl Signal {
    const ALL: [Signal; 4] = [
        Signal::Impulse,
        Signal::Sweep,
        Signal::Noise,
        Signal::Clicks,
    ];
    fn name(self) -> &'static str {
        match self {
            Signal::Impulse => "impulse",
            Signal::Sweep => "sweep",
            Signal::Noise => "noise",
            Signal::Clicks => "clicks",
        }
    }
}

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

/// The event sequence, one transition window and one steady window apart.
const EVENTS: [Event; 7] = [
    Event::On,
    Event::Level,
    Event::Time,
    Event::Knob,
    Event::BypassIn,
    Event::BypassOut,
    Event::Off,
];

/// The longest RELEASE FX at the report's tempo: BACK SPIN's default, 4 beats, 2 s at 120 BPM
/// (VINYL BRAKE 3/4 beat, ECHO 1 beat).
fn longest_release_ms() -> f64 {
    let beats = RELEASE
        .iter()
        .map(|&(_, i)| RELEASE_BEATS[i])
        .fold(0.0f32, f32::max);
    f64::from(beats) * 60_000.0 / f64::from(BPM)
}

/// How long an event's transition is measured: the longest release and a margin.
fn release_window_ms() -> f64 {
    longest_release_ms() + RELEASE_MARGIN_MS
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Event::On => "on",
            Event::Level => "level",
            Event::Time => "time",
            Event::Knob => "knob",
            Event::BypassIn => "bypass_in",
            Event::BypassOut => "bypass_out",
            Event::Off => "off",
        }
    }
}

fn frames(ms: f64, rate: u32) -> usize {
    (ms * f64::from(rate) / 1000.0).round() as usize
}

fn stereo(mono: &[f64]) -> Vec<f32> {
    mono.iter()
        .flat_map(|&v| [v as f32, (0.9 * v) as f32])
        .collect()
}

/// Voss-McCartney pink noise, seeded, about -26 dBFS RMS (0.3 x the mean of 12 uniform rows).
fn pink(n: usize) -> Vec<f64> {
    let mut rng = m::Xorshift(0xb86c_2991);
    let mut rows = [0.0f64; 12];
    (0..n)
        .map(|i| {
            let row = (i + 1).trailing_zeros() as usize;
            if let Some(r) = rows.get_mut(row) {
                *r = 2.0 * rng.uniform() - 1.0;
            }
            0.3 * rows.iter().sum::<f64>() / rows.len() as f64
        })
        .collect()
}

/// The dry signal, mono, at `rate`.
fn source(signal: Signal, rate: u32) -> Vec<f64> {
    let hz = f64::from(rate);
    let n = frames(
        if signal == Signal::Impulse {
            IMPULSE_MS
        } else {
            SIGNAL_MS
        },
        rate,
    );
    let edge = 0.005 * hz;
    let fade = |i: usize| (i as f64 / edge).min((n - i) as f64 / edge).min(1.0);
    match signal {
        Signal::Impulse => {
            // A band-limited impulse (sinc to 20 kHz, Hann-windowed over +/-2 ms) peaking 2 ms
            // in: the same continuous-time signal at every rate, so decays compare across
            // rates (a lone sample carries a quarter of the energy at 192 kHz).
            let half = frames(2.0, rate);
            let fc = 20_000.0f64.min(0.45 * hz);
            let mut v = vec![0.0; n];
            for (i, value) in v.iter_mut().enumerate().take(2 * half + 1) {
                let k = i as f64 - half as f64;
                let x = 2.0 * fc * k / hz;
                let sinc = if k == 0.0 {
                    1.0
                } else {
                    (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
                };
                let window = 0.5 + 0.5 * (std::f64::consts::PI * k / (half as f64 + 1.0)).cos();
                *value = 0.5 * sinc * window;
            }
            v
        }
        Signal::Sweep => {
            let (f0, f1) = (20.0, 20_000.0f64.min(0.45 * hz));
            let (t, k) = (n as f64 / hz, (f1 / f0).ln());
            (0..n)
                .map(|i| {
                    let s = i as f64 / hz;
                    0.25 * fade(i) * (TAU * f0 * t / k * ((s / t * k).exp() - 1.0)).sin()
                })
                .collect()
        }
        Signal::Noise => pink(n)
            .iter()
            .enumerate()
            .map(|(i, v)| v * fade(i))
            .collect(),
        Signal::Clicks => {
            // A 3 ms Hann-windowed 2 kHz click on every beat at 120 BPM.
            let (beat, click) = (frames(500.0, rate), frames(3.0, rate));
            (0..n)
                .map(|i| {
                    let j = i % beat;
                    if j < click {
                        let w = 0.5 - 0.5 * (TAU * j as f64 / click as f64).cos();
                        0.5 * w * (TAU * 2000.0 * j as f64 / hz).sin()
                    } else {
                        0.0
                    }
                })
                .collect()
        }
    }
}

fn unit_for(kind: Kind, parity: &Parity, on: bool) -> UnitParams {
    let mut unit = UnitParams::new();
    unit.assign[0] = true;
    unit.single = info_of(kind).single_id >= 0;
    unit.bpm = [BPM; CHANNELS];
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
    (parity.apply)(&mut unit);
    unit
}

/// A rack prepared for `rate` the way the interface prepares it, with `unit` on FX1.
fn rack_at(unit: UnitParams, rate: u32) -> Box<Rack> {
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
    let mut rack = shared.into_inner().expect("a prepared rack");
    assert_eq!(
        rack.limited_capacity(),
        None,
        "the report needs full capacity at {rate} Hz"
    );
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

/// Run `input` through deck 0 in `block`-frame calls, appending the output.
fn process(rack: &mut Rack, rate: u32, block: usize, input: &[f32], out: &mut Vec<f32>) {
    let mut buf = vec![0.0f32; block * 2];
    for chunk in input.chunks(block * 2) {
        let b = &mut buf[..chunk.len()];
        b.copy_from_slice(chunk);
        rack.process(0, b, rate);
        out.extend_from_slice(b);
    }
}

fn opt(v: Option<f64>, step: f64) -> Option<f64> {
    v.map(|v| round_to(v, step))
}

#[derive(Serialize, Clone, Debug)]
struct SignalRow {
    kind: &'static str,
    parity: &'static str,
    rate: u32,
    signal: &'static str,
    finite: bool,
    peak_dbfs: f64,
    overs: usize,
    rms_dbfs: f64,
    loudness_lufs: Option<f64>,
    decay_ms: Option<f64>,
    decay_capped: bool,
    tail_ms: Option<f64>,
    tail_capped: bool,
}

#[derive(Serialize, Clone, Debug)]
struct DryRow {
    rate: u32,
    signal: &'static str,
    peak_dbfs: f64,
    rms_dbfs: f64,
    loudness_lufs: Option<f64>,
}

#[derive(Serialize, Clone, Debug)]
struct EventRow {
    kind: &'static str,
    parity: &'static str,
    rate: u32,
    event: &'static str,
    applied: bool,
    /// Largest step over the transition, the steady window before and the one after it, in
    /// dB relative to the clean carrier's largest step.
    step_db: Option<f64>,
    before_db: Option<f64>,
    settled_db: Option<f64>,
    /// Step crest (`m::step_crest_db`) over the same windows; `None` for near silence.
    crest_db: Option<f64>,
    before_crest_db: Option<f64>,
    settled_crest_db: Option<f64>,
}

#[derive(Serialize, Clone, Debug)]
struct EventsRender {
    kind: &'static str,
    parity: &'static str,
    finite: bool,
    peak_dbfs: f64,
    overs: usize,
}

#[derive(Serialize, Clone, Debug)]
struct CpuRow {
    kind: &'static str,
    parity: &'static str,
    rate: u32,
    block_frames: usize,
    p50_us: f64,
    p99_us: f64,
    max_us: f64,
    p50_pct: f64,
    p99_pct: f64,
    max_pct: f64,
}

#[derive(Serialize)]
struct Settings {
    level: f32,
    level_step: f32,
    knob_step: f32,
    bpm: f32,
    path: &'static str,
    denormals: &'static str,
    block_frames: usize,
    cpu_block_frames: usize,
    drop_db: f64,
    carrier_hz: f64,
    carrier_dbfs: f64,
    release_window_ms: f64,
    texture_ms: f64,
    crest_window_ms: f64,
}

#[derive(Serialize)]
struct Report {
    schema: &'static str,
    parity_switch: bool,
    parity: Vec<&'static str>,
    rate: u32,
    high_rates: Vec<u32>,
    settings: Settings,
    dry: Vec<DryRow>,
    signals: Vec<SignalRow>,
    events_renders: Vec<EventsRender>,
    events: Vec<EventRow>,
    cpu: Vec<CpuRow>,
}

fn dry_row(signal: Signal, rate: u32) -> DryRow {
    let x = stereo(&source(signal, rate));
    DryRow {
        rate,
        signal: signal.name(),
        peak_dbfs: round_to(m::db(f64::from(m::peak(&x))), 0.01),
        rms_dbfs: round_to(m::db(m::rms(&x)), 0.01),
        loudness_lufs: opt(m::loudness_lufs(&x, rate), 0.01),
    }
}

fn render_signal(info: &Info, parity: &Parity, rate: u32, signal: Signal) -> SignalRow {
    let mut rack = rack_at(unit_for(info.kind, parity, true), rate);
    let src = stereo(&source(signal, rate));
    let pre = frames(PRE_MS, rate);
    let mut input = vec![0.0f32; pre * 2];
    input.extend_from_slice(&src);
    let mut out = Vec::with_capacity(input.len() + frames(TAIL_MS, rate) * 2);
    process(&mut rack, rate, BLOCK, &input, &mut out);
    let off_at = out.len() / 2;
    if signal != Signal::Impulse {
        // OFF on the sample where the signal ends, then listen to what is left.
        let mut unit = rack.units[0].params;
        slot_of(&mut unit).on = false;
        rack.units[0].params = unit;
        process(
            &mut rack,
            rate,
            BLOCK,
            &vec![0.0; frames(TAIL_MS, rate) * 2],
            &mut out,
        );
    }
    let body = &out[pre * 2..];
    let (decay, decay_capped) = if signal == Signal::Impulse {
        m::decay_ms(&out, rate, pre, DROP_DB)
    } else {
        (None, false)
    };
    let (tail, tail_capped) = if signal == Signal::Impulse {
        (None, false)
    } else {
        let reference = m::rms(&out[(off_at - frames(TAIL_REFERENCE_MS, rate)) * 2..off_at * 2]);
        let (t, c) = m::tail_ms(&out, rate, off_at, reference, DROP_DB);
        (Some(t), c)
    };
    SignalRow {
        kind: info.name,
        parity: parity.label,
        rate,
        signal: signal.name(),
        finite: out.iter().all(|v| v.is_finite()),
        peak_dbfs: round_to(m::db(f64::from(m::peak(body))), 0.01),
        overs: m::overs(body),
        rms_dbfs: round_to(m::db(m::rms(&out[pre * 2..off_at * 2])), 0.01),
        loudness_lufs: opt(m::loudness_lufs(body, rate), 0.01),
        decay_ms: opt(decay, 1.0),
        decay_capped,
        tail_ms: opt(tail, 1.0),
        tail_capped,
    }
}

/// Apply one event to the unit; false when the kind has no such control.
fn apply(event: Event, unit: &mut UnitParams, kind: Kind) -> bool {
    match event {
        Event::On => slot_of(unit).on = true,
        Event::Level => slot_of(unit).level = LEVEL_STEP,
        Event::Time => {
            let (table, def, _) = beat_table(kind);
            if table.is_empty() {
                return false;
            }
            let i = if def + 1 < table.len() {
                def + 1
            } else {
                def - 1
            };
            slot_of(unit).value = table[i];
        }
        Event::Knob => {
            if !unit.single {
                return false;
            }
            unit.one.knob[0] = KNOB_STEP;
        }
        Event::BypassIn => unit.assign[0] = false,
        Event::BypassOut => unit.assign[0] = true,
        Event::Off => slot_of(unit).on = false,
    }
    true
}

fn render_events(info: &Info, parity: &Parity) -> (EventsRender, Vec<EventRow>) {
    let rate = RATE;
    let mut unit = unit_for(info.kind, parity, false);
    let mut rack = rack_at(unit, rate);
    // Each event has its transition to itself (`window`), then the effect's steady sound
    // (`texture`), which is also the steady window before the next event. Positions on block
    // boundaries, so every block size would see the same samples.
    let window = frames(release_window_ms(), rate);
    let texture = frames(TEXTURE_MS, rate);
    let first = texture.div_ceil(BLOCK) * BLOCK;
    let spacing = (window + texture).div_ceil(BLOCK) * BLOCK;
    let at: Vec<(Event, usize)> = EVENTS
        .iter()
        .enumerate()
        .map(|(k, &event)| (event, first + k * spacing))
        .collect();
    let total = first + EVENTS.len() * spacing;
    let carrier: Vec<f64> = (0..total)
        .map(|i| CARRIER_AMPLITUDE * (TAU * CARRIER_HZ * i as f64 / f64::from(rate)).sin())
        .collect();
    let carrier = stereo(&carrier);
    let mut applied = Vec::new();
    let mut out = Vec::with_capacity(carrier.len());
    for (b, chunk) in carrier.chunks(BLOCK * 2).enumerate() {
        for &(event, frame) in &at {
            if frame == b * BLOCK {
                applied.push(apply(event, &mut unit, info.kind));
                rack.units[0].params = unit;
            }
        }
        process(&mut rack, rate, BLOCK, chunk, &mut out);
    }
    let dry_step = f64::from(m::max_step(&carrier, 1, total));
    let rel = |s: f32| round_to(m::db(f64::from(s) / dry_step), 0.01);
    let half = frames(CREST_HALF_MS, rate);
    // Near silence (100 dB under the carrier's steps) has no texture to compare a step with.
    let floor = dry_step * 1e-5;
    let crest = |from: usize, to: usize| {
        m::step_crest_db(&out, from, to, half, floor).map(|v| round_to(v, 0.01))
    };
    let rows = at
        .iter()
        .zip(&applied)
        .map(|(&(event, e), &ok)| {
            let (before, after, settled) = (e - texture, e + window, e + window + texture);
            EventRow {
                kind: info.name,
                parity: parity.label,
                rate,
                event: event.name(),
                applied: ok,
                step_db: ok.then(|| rel(m::max_step(&out, e, after))),
                before_db: ok.then(|| rel(m::max_step(&out, before, e))),
                settled_db: ok.then(|| rel(m::max_step(&out, after, settled))),
                crest_db: if ok { crest(e, after) } else { None },
                before_crest_db: if ok { crest(before, e) } else { None },
                settled_crest_db: if ok { crest(after, settled) } else { None },
            }
        })
        .collect();
    let render = EventsRender {
        kind: info.name,
        parity: parity.label,
        finite: out.iter().all(|v| v.is_finite()),
        peak_dbfs: round_to(m::db(f64::from(m::peak(&out))), 0.01),
        overs: m::overs(&out),
    };
    (render, rows)
}

fn cpu(info: &Info, parity: &Parity, rate: u32) -> CpuRow {
    let mut rack = rack_at(unit_for(info.kind, parity, true), rate);
    let noise = stereo(&pink((CPU_WARM + CPU_BUFFERS) * CPU_BLOCK));
    let mut buf = vec![0.0f32; CPU_BLOCK * 2];
    let mut times = Vec::with_capacity(CPU_BUFFERS);
    for (i, chunk) in noise.chunks(CPU_BLOCK * 2).enumerate() {
        buf.copy_from_slice(chunk);
        let start = Instant::now();
        rack.process(0, std::hint::black_box(&mut buf), rate);
        let elapsed = start.elapsed().as_secs_f64() * 1e6;
        std::hint::black_box(&buf);
        if i >= CPU_WARM {
            times.push(elapsed);
        }
    }
    times.sort_by(f64::total_cmp);
    let period_us = CPU_BLOCK as f64 / f64::from(rate) * 1e6;
    let (p50, p99, max) = (
        times[times.len() / 2],
        times[times.len() * 99 / 100],
        times[times.len() - 1],
    );
    let pct = |v: f64| round_to(100.0 * v / period_us, 0.01);
    CpuRow {
        kind: info.name,
        parity: parity.label,
        rate,
        block_frames: CPU_BLOCK,
        p50_us: round_to(p50, 0.1),
        p99_us: round_to(p99, 0.1),
        max_us: round_to(max, 0.1),
        p50_pct: pct(p50),
        p99_pct: pct(p99),
        max_pct: pct(max),
    }
}

fn report(kinds: &[&Info]) -> Report {
    let _fp = ab_shipped_fp();
    let mut dry = Vec::new();
    for signal in Signal::ALL {
        dry.push(dry_row(signal, RATE));
    }
    for rate in HIGH_RATES {
        for signal in [Signal::Impulse, Signal::Sweep] {
            dry.push(dry_row(signal, rate));
        }
    }
    let (mut signals, mut events_renders, mut events, mut cpus) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for info in kinds {
        for parity in &PARITY {
            for signal in Signal::ALL {
                signals.push(render_signal(info, parity, RATE, signal));
            }
            for rate in HIGH_RATES {
                for signal in [Signal::Impulse, Signal::Sweep] {
                    signals.push(render_signal(info, parity, rate, signal));
                }
            }
            let (render, rows) = render_events(info, parity);
            events_renders.push(render);
            events.extend(rows);
            for rate in CPU_RATES {
                cpus.push(cpu(info, parity, rate));
            }
        }
    }
    Report {
        schema: SCHEMA,
        parity_switch: PARITY_SWITCH,
        parity: PARITY.iter().map(|p| p.label).collect(),
        rate: RATE,
        high_rates: HIGH_RATES.to_vec(),
        settings: Settings {
            level: LEVEL,
            level_step: LEVEL_STEP,
            knob_step: KNOB_STEP,
            bpm: BPM,
            path: "live (ab_shipped_unit)",
            denormals: "flushed (ab_shipped_fp)",
            block_frames: BLOCK,
            cpu_block_frames: CPU_BLOCK,
            drop_db: DROP_DB,
            carrier_hz: CARRIER_HZ,
            carrier_dbfs: round_to(m::db(CARRIER_AMPLITUDE), 0.01),
            release_window_ms: release_window_ms(),
            texture_ms: TEXTURE_MS,
            crest_window_ms: 2.0 * CREST_HALF_MS,
        },
        dry,
        signals,
        events_renders,
        events,
        cpu: cpus,
    }
}

#[test]
fn the_sound_report_applies_both_live_parity_settings() {
    let rows = report(&[info_of(Kind::Echo)]);
    assert!(rows.parity_switch);
    assert_eq!(rows.parity, ["off", "on"]);
    for setting in &PARITY {
        let unit = unit_for(Kind::Echo, setting, true);
        assert_eq!(unit.live_sound.rekordbox_parity, setting.label == "on");
        assert!(rows.signals.iter().any(|s| s.parity == setting.label));
        assert!(rows.events.iter().any(|e| e.parity == setting.label));
        assert!(rows.cpu.iter().any(|c| c.parity == setting.label));
    }
}

#[test]
fn the_sound_report_measures_echo_tails_and_quiet_switching() {
    let echo = info_of(Kind::Echo);
    let r = report(&[echo]);
    assert_eq!(
        r.signals.len(),
        PARITY.len() * (Signal::ALL.len() + 2 * HIGH_RATES.len())
    );
    assert_eq!(r.events.len(), PARITY.len() * EVENTS.len());
    assert_eq!(r.cpu.len(), PARITY.len() * CPU_RATES.len());
    assert!(r.signals.iter().all(|s| s.finite) && r.events_renders.iter().all(|e| e.finite));
    let noise = r.signals.iter().find(|s| s.signal == "noise").unwrap();
    // ECHO keeps its repeats after OFF (#156): the tail lasts beyond one 500 ms beat.
    assert!(noise.tail_ms.unwrap() > 500.0, "{noise:?}");
    let impulse = r
        .signals
        .iter()
        .find(|s| s.signal == "impulse" && s.rate == RATE)
        .unwrap();
    assert!(impulse.decay_ms.unwrap() > 1000.0, "{impulse:?}");
    // Each event's transition window covers the longest release, BACK SPIN's 4 beats.
    assert_eq!(longest_release_ms(), 2000.0);
    assert_eq!(r.settings.release_window_ms, 3000.0);
    let on = r.events.iter().find(|e| e.event == "on").unwrap();
    // Before ON only the carrier plays: its own step, 0 dB, and a sine's step crest.
    assert!(on.before_db.unwrap().abs() < 0.1, "{on:?}");
    assert!((on.before_crest_db.unwrap() - 2.87).abs() < 0.15, "{on:?}");
    assert!(
        r.events.iter().all(|e| e.crest_db.is_some()),
        "ECHO is never silent on the carrier: {:?}",
        r.events
    );
    let knob = r.events.iter().find(|e| e.event == "knob").unwrap();
    assert!(knob.applied, "ECHO is a single-mode kind with knobs");
    let up_echo = report(&[info_of(Kind::UpEcho)]);
    let knob = up_echo.events.iter().find(|e| e.event == "knob").unwrap();
    assert!(
        !knob.applied && knob.step_db.is_none(),
        "UP ECHO has no knobs (multi only)"
    );
}

#[test]
#[ignore = "measurement job (about a minute): the FX sound report CI step runs it"]
fn fx_sound_report() {
    let kinds: Vec<&Info> = INFO.iter().collect();
    let started = Instant::now();
    let r = report(&kinds);
    let broken: Vec<String> = r
        .signals
        .iter()
        .filter(|s| !s.finite)
        .map(|s| format!("{} {} {} Hz {}", s.kind, s.parity, s.rate, s.signal))
        .chain(
            r.events_renders
                .iter()
                .filter(|e| !e.finite)
                .map(|e| format!("{} {} events", e.kind, e.parity)),
        )
        .collect();
    for info in &kinds {
        for parity in &r.parity {
            let worst = r
                .events
                .iter()
                .filter(|e| e.kind == info.name && e.parity == *parity)
                .filter_map(|e| e.step_db.map(|s| (s, e.event)))
                .fold((f64::MIN, ""), |a, b| if b.0 > a.0 { b } else { a });
            let cpu = r
                .cpu
                .iter()
                .find(|c| c.kind == info.name && c.rate == RATE && c.parity == *parity)
                .unwrap();
            println!(
                "FXSOUND {} parity={parity} worst_step_db={:.1} ({}) cpu_p99_pct_48k={:.2}",
                info.name.replace(' ', "_"),
                worst.0,
                worst.1,
                cpu.p99_pct
            );
        }
    }
    println!(
        "FXSOUND rendered {} signals and {} events in {:.1} s",
        r.signals.len(),
        r.events.len(),
        started.elapsed().as_secs_f64()
    );
    assert_eq!(
        r.signals.len(),
        INFO.len() * PARITY.len() * (Signal::ALL.len() + 2 * HIGH_RATES.len())
    );
    if let Some(dir) = m::report_dir() {
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fx-sound.json");
        std::fs::write(&path, serde_json::to_string_pretty(&r).unwrap() + "\n").unwrap();
        println!("FXSOUND wrote {}", path.display());
    }
    assert!(broken.is_empty(), "non-finite output: {broken:#?}");
}
