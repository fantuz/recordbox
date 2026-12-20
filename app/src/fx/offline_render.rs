//! Device-free signal regression via the real, prepared Performance Beat FX rack.
//! This does not measure device latency or model parity. For artifacts, set
//! RECORDBOX_FX_RENDER_REPORT_DIR to a dedicated output directory.

use super::{lock_prepared_at, Kind, LiveDepthLimit, PadSet, SlotParams, UnitParams};
use parking_lot::Mutex;
use serde::Serialize;
use std::{f64::consts::TAU, io, path::Path};

const RATES: [u32; 3] = [48_000, 96_000, 192_000];
const BLOCKS: [usize; 2] = [64, 512];
const SIGNALS: [&str; 4] = ["impulse", "sine_440", "log_sweep", "pink_noise"];
const EFFECTS: [(&str, Kind); 7] = [
    ("echo", Kind::Echo),
    ("reverb_up", Kind::ReverbUp),
    ("trans", Kind::Trans),
    ("flanger", Kind::Flanger),
    ("filter", Kind::Filter),
    ("phaser", Kind::Phaser),
    ("reverb", Kind::Reverb),
];

#[derive(Serialize)]
struct RenderReport {
    schema_version: u8,
    processor: &'static str,
    cases: Vec<Metrics>,
    block_comparisons: Vec<BlockComparison>,
}

#[derive(Serialize)]
struct Metrics {
    effect: &'static str,
    signal: &'static str,
    sample_rate_hz: u32,
    block_frames: usize,
    frames: usize,
    on_until_frame: usize,
    input_peak: f64,
    output_peak: f64,
    input_rms: f64,
    output_rms: f64,
    difference_rms: f64,
    tail_rms: f64,
    off_boundary_wet_step: f64,
    max_adjacent_wet_step: f64,
}

#[derive(Serialize)]
struct BlockComparison {
    effect: &'static str,
    signal: &'static str,
    sample_rate_hz: u32,
    block_frames: [usize; 2],
    max_sample_difference: f64,
    rms_sample_difference: f64,
}

struct PinkNoise {
    seed: u32,
    rows: [f64; 12],
}

impl PinkNoise {
    fn next(&mut self, frame: usize) -> f64 {
        // Voss-McCartney: octaves update at progressively slower rates.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let row = (frame + 1).trailing_zeros() as usize;
        if let Some(value) = self.rows.get_mut(row) {
            *value = 2.0 * f64::from(self.seed) / f64::from(u32::MAX) - 1.0;
        }
        self.rows.iter().sum::<f64>() / self.rows.len() as f64
    }
}

fn input(rate: u32, signal: &str, on_until: usize) -> Vec<f32> {
    let hz = f64::from(rate);
    let mut noise = PinkNoise {
        seed: 0xb86c_2991,
        rows: [0.0; 12],
    };
    let fade_in = (hz * 0.01) as usize;
    let fade_out = (hz * 0.02) as usize;
    let sweep_k = (160.0_f64).ln() / (on_until as f64 / hz); // 50 Hz to 8 kHz
    (0..2 * on_until)
        .flat_map(|frame| {
            let seconds = frame as f64 / hz;
            let envelope = (frame as f64 / fade_in as f64)
                .min(on_until.saturating_sub(frame) as f64 / fade_out as f64)
                .min(1.0);
            let value = match signal {
                "impulse" => {
                    if frame == on_until / 3 {
                        0.25
                    } else {
                        0.0
                    }
                }
                "sine_440" => 0.2 * envelope * (TAU * 440.0 * seconds).sin(),
                "log_sweep" => {
                    let phase = TAU * 50.0 * (sweep_k * seconds).exp_m1() / sweep_k;
                    0.2 * envelope * phase.sin()
                }
                "pink_noise" => 0.24 * envelope * noise.next(frame),
                _ => unreachable!(),
            } as f32;
            [value, -0.625 * value]
        })
        .collect()
}

fn render(
    dry: &[f32],
    rate: u32,
    block_frames: usize,
    on_until: usize,
    effect: Option<Kind>,
) -> Vec<f32> {
    let shared = Mutex::new(None);
    let mut units = [UnitParams::new(), UnitParams::new()];
    if let Some(kind) = effect {
        units[0].assign[0] = true;
        units[0].single = true;
        units[0].live_depth = Some(LiveDepthLimit::Full);
        units[0].quantize[0] = false;
        units[0].one = SlotParams {
            on: true,
            level: 0.55,
            time_ms: (kind == Kind::Echo).then_some(125.0),
            ..SlotParams::new(kind)
        };
    }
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
        "matrix expects the requested preparation rate"
    );
    rack.enabled = true;
    rack.units[0].params = units[0];
    let mut out = dry.to_vec();
    let (signal, silence) = out.split_at_mut(2 * on_until);
    for block in signal.chunks_mut(2 * block_frames) {
        rack.process(0, block, rate);
    }
    rack.units[0].params.one.on = false;
    for block in silence.chunks_mut(2 * block_frames) {
        rack.process(0, block, rate);
    }
    out
}

fn summarize(
    effect: &'static str,
    signal: &'static str,
    rate: u32,
    block_frames: usize,
    on_until: usize,
    dry: &[f32],
    out: &[f32],
) -> Metrics {
    let peak = |v: &[f32]| v.iter().map(|v| f64::from(v.abs())).fold(0.0, f64::max);
    let rms =
        |v: &[f32]| (v.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
    let wet = |i| f64::from(out[i]) - f64::from(dry[i]);
    let mut max_adjacent_wet_step = 0.0_f64;
    for i in 2..out.len() {
        max_adjacent_wet_step = max_adjacent_wet_step.max((wet(i) - wet(i - 2)).abs());
    }
    let i = on_until * 2;
    Metrics {
        effect,
        signal,
        sample_rate_hz: rate,
        block_frames,
        frames: out.len() / 2,
        on_until_frame: on_until,
        input_peak: peak(dry),
        output_peak: peak(out),
        input_rms: rms(dry),
        output_rms: rms(out),
        difference_rms: ((0..out.len()).map(|i| wet(i).powi(2)).sum::<f64>() / out.len() as f64)
            .sqrt(),
        tail_rms: rms(&out[i..]),
        off_boundary_wet_step: (wet(i) - wet(i - 2))
            .abs()
            .max((wet(i + 1) - wet(i - 1)).abs()),
        max_adjacent_wet_step,
    }
}

fn write_wav(path: &Path, rate: u32, samples: &[f32]) -> io::Result<()> {
    use std::io::Write;
    // IEEE float WAV keeps unclamped levels available for inspection.
    let data_len = u32::try_from(samples.len() * 4).unwrap();
    let mut out = io::BufWriter::new(std::fs::File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(data_len + 48).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16_u32.to_le_bytes())?;
    out.write_all(&3_u16.to_le_bytes())?;
    out.write_all(&2_u16.to_le_bytes())?;
    out.write_all(&rate.to_le_bytes())?;
    out.write_all(&(8 * rate).to_le_bytes())?;
    out.write_all(&8_u16.to_le_bytes())?;
    out.write_all(&32_u16.to_le_bytes())?;
    out.write_all(b"fact")?;
    out.write_all(&4_u32.to_le_bytes())?;
    out.write_all(&(data_len / 8).to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    for &sample in samples {
        out.write_all(&sample.to_le_bytes())?;
    }
    out.flush()
}

#[test]
fn fx_render_signal_matrix() {
    // The audio callback runs flushed (rt_fp); render the same way.
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let mut report = RenderReport {
        schema_version: 1,
        processor: "performance_beat_fx_deck_1",
        cases: Vec::new(),
        block_comparisons: Vec::new(),
    };
    let dir = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        std::fs::create_dir_all(dir).unwrap();
    }
    for rate in RATES {
        let on_until = 3 * rate as usize / 4;
        for signal in SIGNALS {
            let dry = input(rate, signal, on_until);
            for (name, effect) in std::iter::once(("dry", None))
                .chain(EFFECTS.iter().map(|&(name, kind)| (name, Some(kind))))
            {
                let [a, b] = BLOCKS.map(|block| render(&dry, rate, block, on_until, effect));
                let mut max = 0.0_f64;
                let mut energy = 0.0;
                for (&a, &b) in a.iter().zip(&b) {
                    let d = f64::from(a) - f64::from(b);
                    max = max.max(d.abs());
                    energy += d * d;
                }
                // Fixed-time echo and the dry control promise identical partitioning.
                // Other processors may intentionally change with the callback quantum.
                if matches!(name, "dry" | "echo") {
                    assert_eq!(max, 0.0, "chunk dependence: {name}/{signal}/{rate}");
                }
                report.block_comparisons.push(BlockComparison {
                    effect: name,
                    signal,
                    sample_rate_hz: rate,
                    block_frames: BLOCKS,
                    max_sample_difference: max,
                    rms_sample_difference: (energy / a.len() as f64).sqrt(),
                });
                for (block, out) in BLOCKS.into_iter().zip([&a, &b]) {
                    let label = (name, signal, rate, block);
                    assert!(
                        out.iter().all(|s| s.is_finite()),
                        "nonfinite audio: {label:?}"
                    );
                    let row = summarize(name, signal, rate, block, on_until, &dry, out);
                    // This bound catches runaway feedback, not intended transient shape.
                    assert!(
                        row.output_peak < 2.0,
                        "runaway signal: {label:?} peak={}",
                        row.output_peak
                    );
                    if effect.is_none() {
                        assert_eq!(row.difference_rms, 0.0, "dry signal altered: {label:?}");
                    }
                    if signal == "sine_440" && effect.is_some() {
                        assert!(
                            row.difference_rms > 0.001,
                            "effect did not engage: {label:?}"
                        );
                    }
                    if signal == "impulse" && name == "echo" {
                        let at = on_until / 3 * 2;
                        let first_repeat = at + rate as usize / 8 * 2;
                        assert_eq!(
                            &out[at..at + 2],
                            &dry[at..at + 2],
                            "dry impulse gain: {label:?}"
                        );
                        assert!(
                            out[at + 2..first_repeat].iter().all(|&v| v == 0.0),
                            "early echo: {label:?}"
                        );
                        assert!(
                            out[first_repeat] > 0.01 && out[first_repeat + 1] < -0.005,
                            "125 ms stereo echo missing: {label:?}"
                        );
                        assert!(
                            row.tail_rms > 1e-8,
                            "echo stopped abruptly at OFF: {label:?}"
                        );
                    }
                    if signal == "impulse" && name == "reverb_up" {
                        assert!(row.tail_rms > 1e-8, "reverb tail missing: {label:?}");
                    }
                    if signal == "impulse" && name == "trans" {
                        assert_eq!(
                            row.tail_rms, 0.0,
                            "gate emitted sound in silence: {label:?}"
                        );
                    }
                    report.cases.push(row);
                }
                if signal == "impulse" && rate == 48_000 {
                    if let Some(dir) = &dir {
                        write_wav(&dir.join(format!("{name}-48000-64-impulse.wav")), rate, &a)
                            .unwrap();
                    }
                }
            }
        }
    }
    let comparisons = RATES.len() * SIGNALS.len() * (1 + EFFECTS.len());
    assert_eq!(report.block_comparisons.len(), comparisons);
    assert_eq!(report.cases.len(), comparisons * BLOCKS.len());
    if let Some(dir) = dir {
        let mut file = tempfile::NamedTempFile::new_in(&dir).unwrap();
        serde_json::to_writer_pretty(file.as_file_mut(), &report).unwrap();
        file.persist(dir.join("fx-render-v1.json")).unwrap();
    }
}

fn routed_test_rack(
    effect: SlotParams,
    rate: u32,
    bus: usize,
    single: bool,
    limit: LiveDepthLimit,
) -> Box<super::Rack> {
    let shared = Mutex::new(None);
    let mut units = [UnitParams::new(); 2];
    let unit = &mut units[0];
    unit.assign[bus] = true;
    unit.single = single;
    unit.live_depth = Some(limit);
    unit.quantize.fill(false);
    unit.one = effect;
    unit.slots[0] = effect;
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
            "insufficient DSP capacity for the test"
        );
        rack.enabled = true;
        rack.units[0].params = units[0];
    }
    shared.into_inner().unwrap()
}

fn process_on_bus(rack: &mut super::Rack, bus: usize, rate: u32, buffer: &mut [f32]) {
    for block in buffer.chunks_mut(256) {
        rack.process(bus, block, rate);
    }
}

#[test]
fn routed_additive_fx_keep_the_dry_transient_at_three_device_rates() {
    // The audio callback runs flushed (rt_fp); render the same way.
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let effects = [
        Kind::Delay,
        Kind::RevDelay,
        Kind::MtDelay,
        Kind::Echo,
        Kind::PitchEcho,
        Kind::LowCutEcho,
        Kind::PingPong,
        Kind::Reverb,
    ];
    let controls = [
        (44_100, 0.35, LiveDepthLimit::Quarter),
        (96_000, 0.7, LiveDepthLimit::Half),
        (192_000, 1.0, LiveDepthLimit::Full),
    ];
    for (row, (rate, level, limit)) in controls.into_iter().enumerate() {
        for (i, kind) in effects.into_iter().enumerate() {
            for single in [false, true] {
                if kind == Kind::PitchEcho && !single {
                    continue;
                }
                let bus = (i + row + usize::from(single)) % super::CHANNELS;
                let effect = SlotParams {
                    on: true,
                    level,
                    time_ms: Some(25.0),
                    value: if kind == Kind::Reverb { 25.0 } else { 1.0 },
                    ..SlotParams::new(kind)
                };
                let mut rack = routed_test_rack(effect, rate, bus, single, limit);
                let at = rate as usize * 2 / 5;
                let mut buf = vec![0.0; 2 * (at + rate as usize / 2)];
                buf[2 * at..2 * at + 2].copy_from_slice(&[0.25, -0.125]);
                let mut bypass = buf.clone();
                process_on_bus(&mut rack, (bus + 1) % super::CHANNELS, rate, &mut bypass);
                assert_eq!(bypass, buf, "another bus must not process the assignment");
                process_on_bus(&mut rack, bus, rate, &mut buf);

                for (&actual, expected) in buf[2 * at..2 * at + 2].iter().zip([0.25, -0.125]) {
                    assert!((actual - expected).abs() < 1e-6,
                        "{kind:?}, {rate}, {level}, {limit:?}, {single}, bus {bus}: {actual} != {expected}");
                }
                assert!(
                    buf[2 * at + 2..].iter().any(|&v| v.abs() > 1e-6),
                    "{kind:?}, {rate}, {level}, {limit:?}, {single}, bus {bus}: no wet response"
                );
                assert!(buf.iter().all(|v| v.is_finite()));
            }
        }
    }
}

#[test]
fn routed_freeze_and_trans_retain_their_intentional_dry_reduction() {
    // The audio callback runs flushed (rt_fp); render the same way.
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    for rate in [44_100, 96_000, 192_000] {
        let bus = super::MASTER;
        let freeze = SlotParams {
            on: true,
            level: 1.0,
            btn: [false, true],
            time_ms: Some(25.0),
            ..SlotParams::new(Kind::Echo)
        };
        let mut rack = routed_test_rack(freeze, rate, bus, true, LiveDepthLimit::Full);
        let at = rate as usize / 4;
        let mut pulse = vec![0.0; 2 * (at + rate as usize / 20)];
        pulse[2 * at..2 * at + 2].copy_from_slice(&[0.25, -0.125]);
        process_on_bus(&mut rack, bus, rate, &mut pulse);
        assert!(
            pulse[2 * at].abs() < 0.05,
            "{rate}: Echo Freeze did not suppress dry"
        );
        assert!(pulse.iter().all(|v| v.is_finite()));

        let trans = SlotParams {
            on: true,
            level: 1.0,
            time_ms: Some(125.0),
            ..SlotParams::new(Kind::Trans)
        };
        let mut rack = routed_test_rack(trans, rate, bus, false, LiveDepthLimit::Full);
        let mut tone = vec![0.25; rate as usize / 2];
        process_on_bus(&mut rack, bus, rate, &mut tone);
        // The later, settled part of the period has both an open and closed section.
        let stable = &tone[rate as usize / 4..];
        assert!(
            stable.iter().any(|&v| v > 0.20),
            "{rate}: Trans never opens"
        );
        assert!(
            stable.iter().any(|&v| v.abs() < 0.05),
            "{rate}: Trans never closes"
        );
    }
}

#[derive(Serialize)]
struct ReleaseEchoReport {
    schema_version: u8,
    processor: &'static str,
    fixture: &'static str,
    cases: Vec<ReleaseEchoMetrics>,
}

#[derive(Serialize)]
struct ReleaseEchoMetrics {
    sample_rate_hz: u32,
    block_frames: usize,
    press_frame: usize,
    release_frame: usize,
    period_frames: usize,
    first_repeat_max_sample_step: f32,
    second_repeat_max_sample_step: f32,
    switch_off_max_sample_step: f32,
    repeat_probe_left: [f32; 2],
    prefix_dry_max_error: f32,
    block_comparison_max_error: f32,
}

fn master_release_echo(
    rate: u32,
    block: usize,
    input: &[f32],
    press: usize,
    off: usize,
) -> Vec<f32> {
    let shared = Mutex::new(None);
    let mut rack = lock_prepared_at(
        &shared,
        [UnitParams::new(), UnitParams::new()],
        [false; 4],
        [PadSet::NONE; 4],
        true,
        false,
        rate,
    );
    assert_eq!(rack.limited_capacity(), None);
    rack.enabled = true;
    rack.master_bpm = 120.0;
    let mut out = input.to_vec();
    for (start, end, command) in [
        (0, press, None),
        (press, off, Some((1, 0.25))),
        (off, out.len() / 2, None),
    ] {
        rack.master_release = command;
        // Split at button boundaries so both partitions get the same event timeline.
        for chunk in out[start * 2..end * 2].chunks_mut(block * 2) {
            rack.process(super::MASTER, chunk, rate);
        }
    }
    out
}

/// Peak second difference in each channel. Start two frames before an event
/// so the first and second samples after it cannot hide a step or a kink.
fn transition_db(dry: &[f32], out: &[f32], at: usize, rate: u32) -> [f32; 2] {
    let window = rate as usize * 30 / 1000;
    [0, 1].map(|c| {
        let peak = |audio: &[f32]| {
            audio
                .windows(6)
                .step_by(2)
                .map(|w| (w[c + 4] - 2.0 * w[c + 2] + w[c]).abs())
                .fold(0.0_f32, f32::max)
        };
        let reference = peak(&dry[..2 * (rate as usize / 10)]);
        let event = peak(&out[2 * (at - 2)..2 * (at + window)]);
        assert!(reference > 0.0);
        20.0 * (event / reference).max(1e-9).log10()
    })
}

#[test]
fn transition_meter_catches_a_right_only_step_on_the_first_frame() {
    let dry: Vec<_> = (0..9600)
        .flat_map(|i| {
            let x = (i as f64 * 440.0 * TAU / 48_000.0).sin() as f32;
            [x, x]
        })
        .collect();
    let mut out = dry.clone();
    for frame in out[9600..].chunks_exact_mut(2) {
        frame[1] += 0.1;
    }
    let [left, right] = transition_db(&dry, &out, 4800, 48_000);
    assert!(left.abs() < 0.01 && right > 20.0, "{left}, {right}");
}

#[test]
fn fx_render_stereo_transition_peaks() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let mut cases = Vec::new();
    // Reproduce #235 and fx_quality with both channels and the boundary
    // included, using the same 48 kHz fixture and the shipped live controls.
    let rate = 48_000;
    let (on, step, off) = (4800, 124_800, 148_800);
    let dry: Vec<_> = (0..off + 14_400)
        .flat_map(|i| {
            let t = i as f32 / rate as f32;
            let x = 0.25 * (t * 440.0 * std::f32::consts::TAU).sin();
            [x, 0.9 * x]
        })
        .collect();
    for kind in [Kind::Reverb, Kind::Helix] {
        for block in [64, 257, 512] {
            let slot = SlotParams {
                on: false,
                level: 0.55,
                ..SlotParams::new(kind)
            };
            let mut rack = routed_test_rack(slot, rate, 0, true, LiveDepthLimit::Full);
            rack.units[0].params.quantize[0] = true;
            let mut out = dry.clone();
            for (start, end, enabled, level) in [
                (0, on, false, 0.55),
                (on, step, true, 0.55),
                (step, off, true, 0.85),
                (off, out.len() / 2, false, 0.85),
            ] {
                let slot = &mut rack.units[0].params.one;
                slot.on = enabled;
                slot.level = level;
                for chunk in out[2 * start..2 * end].chunks_mut(2 * block) {
                    rack.process(0, chunk, rate);
                }
            }
            assert!(out.iter().all(|x| x.is_finite()));
            let level_db = transition_db(&dry, &out, step, rate);
            let off_db = transition_db(&dry, &out, off, rate);
            let wet = |start: usize, end: usize| {
                let energy = (2 * start..2 * end)
                    .map(|i| f64::from(out[i] - dry[i]).powi(2))
                    .sum::<f64>();
                (energy / (2 * (end - start)) as f64).sqrt()
            };
            let before = wet(step - rate as usize, step);
            assert!(before > 1e-4, "{kind:?} inactive");
            let tail_db = 20.0 * (wet(off, out.len() / 2) / before).max(1e-9).log10();
            let case = serde_json::json!({
                "effect": format!("{kind:?}"), "sample_rate_hz": rate, "block_frames": block,
                "live_sound": rack.units[0].params.live_sound,
                "level_step_db": level_db, "off_db": off_db, "tail_db": tail_db,
            });
            assert!(off_db.iter().all(|&db| db <= 6.0), "{case}");
            if kind == Kind::Helix {
                assert!(level_db.iter().all(|&db| db <= 6.0), "{case}");
            } else {
                assert!(tail_db > 7.2, "REVERB tail cut short: {case}");
            }
            cases.push(case);
        }
    }
    // Release ECHO uses the same seam as HELIX. A tone crossing zero
    // exposes a lost slope even when the value at the join barely changes.
    for rate in RATES {
        let period = rate as usize / 8;
        let (press, off) = (period, 4 * period);
        let dry: Vec<_> = (0..off + period)
            .flat_map(|i| {
                let x = 0.25 * (i as f64 * TAU * 440.0 / f64::from(rate)).sin() as f32;
                [x, -0.5 * x]
            })
            .collect();
        for block in BLOCKS {
            let out = master_release_echo(rate, block, &dry, press, off);
            assert!(out.iter().all(|x| x.is_finite()));
            let repeats = [1, 2].map(|i| transition_db(&dry, &out, press + i * period, rate));
            let case = serde_json::json!({
                "effect": "Release Echo", "sample_rate_hz": rate, "block_frames": block,
                "repeat_db": repeats,
            });
            assert!(repeats.iter().flatten().all(|&db| db <= 6.0), "{case}");
            cases.push(case);
        }
    }
    if let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let report = serde_json::json!({
            "schema_version": 1, "tone_hz": 440, "window_ms": 30,
            "channels": ["left", "right"], "cases": cases,
        });
        std::fs::write(
            dir.join("fx-transitions-v1.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn fx_render_master_release_echo_seams() {
    // The audio callback runs flushed (rt_fp); render the same way.
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let mut report = ReleaseEchoReport {
        schema_version: 1,
        processor: "performance_master_release_echo",
        fixture: "stereo_capture_ramp_with_hard_loop_edge",
        cases: Vec::new(),
    };
    let dir = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &dir {
        std::fs::create_dir_all(dir).unwrap();
    }
    for rate in RATES {
        let period = rate as usize / 8; // 1/4 beat at 120 BPM
        let press = period + 37; // explicitly off callback-block alignment
        let off = press + 3 * period + period / 4;
        let input: Vec<_> = (0..off + period)
            .flat_map(|i| {
                let left = if i < press {
                    0.1875
                } else if i < press + period {
                    // A ramp from +0.25 to -0.25: an unspliced wrap would make a large step.
                    0.25 - 0.5 * (i - press) as f32 / (period - 1) as f32
                } else {
                    0.0
                };
                [left, -0.5 * left]
            })
            .collect();
        let [a, b] = BLOCKS.map(|block| master_release_echo(rate, block, &input, press, off));
        let max_error = |x: &[f32], y: &[f32]| {
            x.iter()
                .zip(y)
                .map(|(&a, &b)| (a - b).abs())
                .fold(0.0_f32, f32::max)
        };
        let partition_error = max_error(&a, &b);
        assert_eq!(
            partition_error, 0.0,
            "{rate}: Release Echo depends on block size"
        );
        for (block, output) in BLOCKS.into_iter().zip([&a, &b]) {
            let label = (rate, block);
            assert!(output.iter().all(|v| v.is_finite()), "{label:?}: nonfinite");
            let dry_error = max_error(&input[..press * 2], &output[..press * 2]);
            assert_eq!(dry_error, 0.0, "{label:?}: pre-press dry changed");
            let first_capture_end = (press + period) * 2;
            assert!(
                max_error(
                    &input[press * 2..first_capture_end],
                    &output[press * 2..first_capture_end]
                ) < 1e-7,
                "{label:?}: capture changed before its first repeat"
            );
            let max_step = |frame: usize| {
                let n = super::splice_frames(rate as f32, period) + 2; // include the first unspliced samples
                let lo = (frame - 1) * 2;
                let hi = (frame + n) * 2;
                max_error(&output[lo..hi - 2], &output[lo + 2..hi])
            };
            let first_repeat_max_sample_step = max_step(press + period);
            let second_repeat_max_sample_step = max_step(press + 2 * period);
            let switch_off_max_sample_step = max_step(off);
            assert!(
                output[(off - 1) * 2].abs() > 0.04,
                "{label:?}: switch-off fixture must still have meaningful wet signal"
            );
            // 0.012 is generous for the worst (48 kHz) slew, but far below the
            // fixture's immediate hard-wrap step (>= 0.29) at either repeat.
            for step in [
                first_repeat_max_sample_step,
                second_repeat_max_sample_step,
                switch_off_max_sample_step,
            ] {
                assert!(step < 0.012, "{label:?}: echo seam step {step}");
            }
            let source_at = press + period / 4;
            let repeat_probe_left = [1, 2].map(|turn| output[(source_at + turn * period) * 2]);
            for (i, &v) in repeat_probe_left.iter().enumerate() {
                let expected = input[source_at * 2] * 0.7_f32.powi((i + 1) as i32);
                assert_eq!(
                    v.to_bits(),
                    expected.to_bits(),
                    "{label:?}: repeat timing/level"
                );
            }
            assert!(
                output[(off + rate as usize / 250) * 2..]
                    .iter()
                    .all(|&v| v == 0.0),
                "{label:?}: output did not return to the dry path after OFF"
            );
            report.cases.push(ReleaseEchoMetrics {
                sample_rate_hz: rate,
                block_frames: block,
                press_frame: press,
                release_frame: off,
                period_frames: period,
                first_repeat_max_sample_step,
                second_repeat_max_sample_step,
                switch_off_max_sample_step,
                repeat_probe_left,
                prefix_dry_max_error: dry_error,
                block_comparison_max_error: partition_error,
            });
        }
        if rate == 48_000 {
            if let Some(dir) = &dir {
                write_wav(
                    &dir.join("master-release-echo-48000-64-seams.wav"),
                    rate,
                    &a,
                )
                .unwrap();
            }
        }
    }
    if let Some(dir) = dir {
        let mut file = tempfile::NamedTempFile::new_in(&dir).unwrap();
        serde_json::to_writer_pretty(file.as_file_mut(), &report).unwrap();
        file.persist(dir.join("fx-release-render-v1.json")).unwrap();
    }
}
