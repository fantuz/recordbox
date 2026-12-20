//! Playback and recorder sound report (#123), the second half of the sound report (#182).
//!
//! - **Deck resampling** (key lock off): a 997 Hz tone and a high tone (16 kHz, or 30 kHz for
//!   96 kHz files) through `render_deck` at tempo -50 % to +50 %, for 44.1, 48 and 96 kHz
//!   files on a 48 kHz output and for 44.1 kHz files on 96 and 192 kHz outputs. Reported:
//!   THD+N (everything but the tone, relative to it), the tone's gain, and the strongest
//!   predicted spur: the first image of the high tone, `(file rate - tone) x tempo` folded
//!   at the output rate, or, when the pitched tone itself is above the output's Nyquist,
//!   its alias.
//! - **Key lock**: a 997 Hz tone at tempo -50 % to +50 % with Master Tempo on, and key shifts of
//!   -12, -1, +1 and +12 semitones at the original tempo: THD+N over one second, and per
//!   100 ms window the median and worst THD+N and the spread of the tone's level.
//! - **Recorder conversion**: 997 Hz tones through the WAV writer’s `Pcm16` quantizer,
//!   with fresh state per tone. Compare with rounding and TPDF references at both 16 and
//!   24 bits, plus the JUCE 24-bit conversion. Report the error’s DC offset in
//!   LSB, the error's RMS (the noise floor, dBFS), the harmonics left in the output and the
//!   tone's gain (a tone below one LSB can vanish).
//! - **Recorder resampler at high device rates**: 48, 96 and 192 kHz into the 44.1 kHz file:
//!   997 Hz THD+N, 18 and 20 kHz retention and an ultrasonic tone's alias.
//!
//! `playback_sound_report` is ignored (a measurement job); the "FX sound report" CI step runs
//! it with `RECORDBOX_FX_RENDER_REPORT_DIR` set, and `packaging/fx_sound_report.py` puts the
//! numbers in the same summary as the FX report. See docs/FX-SOUND-REPORT.md.

use super::{render_deck, Arc, Decoded, PlayState};
use crate::recorder::{to_i16, Pcm16, Resampler, REC_RATE};
use crate::sound_measure::{self as m, round_to};
use serde::Serialize;
use std::f64::consts::TAU;

const SCHEMA: &str = "recordbox-playback-sound-v1";
const TEMPOS: [i32; 7] = [-50, -16, -6, 0, 6, 16, 50];
const KEYLOCK_TEMPOS: [i32; 6] = [-50, -16, -6, 6, 16, 50];
const KEY_SHIFTS: [f32; 4] = [-12.0, -1.0, 1.0, 12.0];
const RATE_PAIRS: [(u32, u32); 5] = [
    (44_100, 48_000),
    (48_000, 48_000),
    (96_000, 48_000),
    (44_100, 96_000),
    (44_100, 192_000),
];
const AMPLITUDE: f64 = 0.5;
/// The low test tone: 997 Hz rather than 1 kHz, so its period is no whole number of samples
/// and grain or interpolation patterns can't line up with it by luck.
const TONE_HZ: f64 = 997.0;
/// Output analysed: from 200 ms (after interpolation and grain alignment start) for 1 s.
const SKIP_MS: f64 = 200.0;
const MEASURE_MS: f64 = 1000.0;

fn frames(ms: f64, rate: u32) -> usize {
    (ms * f64::from(rate) / 1000.0).round() as usize
}

/// A deck playing a generated tone (left; right is -0.5 x left).
fn deck(file_rate: u32, hz: f64, tempo: f64, keylock: bool, key_shift: f32) -> PlayState {
    // The headless report skips output startup. Prepare the same interpolation tables.
    crate::sinc::warm();
    // Enough file for the analysed output at the fastest tempo, with room to spare.
    let n = frames((SKIP_MS + MEASURE_MS) * 1.6 + 500.0, file_rate);
    let samples = (0..n)
        .flat_map(|i| {
            let x = (AMPLITUDE * (TAU * hz * i as f64 / f64::from(file_rate)).sin()) as f32;
            [x, -0.5 * x]
        })
        .collect();
    PlayState {
        audio: Some(Arc::new(Decoded {
            sr: file_rate,
            samples,
            raw_frames: n,
            damaged: 0,
            truncated: false,
        })),
        playing: true,
        volume: 1.0,
        gain: 1.0,
        tempo,
        master_tempo: keylock,
        key_shift,
        ..Default::default()
    }
}

/// Play the deck at `out_rate` in 256-frame buffers; the analysed window of the left channel.
fn play(mut deck: PlayState, out_rate: u32) -> Vec<f64> {
    let total = frames(SKIP_MS + MEASURE_MS, out_rate);
    let mut out = vec![0.0f32; total * 2];
    for block in out.chunks_mut(2 * 256) {
        render_deck(&mut deck, block, 2, out_rate);
    }
    assert!(out.iter().all(|v| v.is_finite()));
    m::channel(&out, 0)[frames(SKIP_MS, out_rate)..].to_vec()
}

#[derive(Serialize, Clone, Debug)]
struct ResampleRow {
    file_rate: u32,
    output_rate: u32,
    tempo_pct: i32,
    thdn_tone_db: f64,
    gain_tone_db: f64,
    hf_hz: f64,
    hf_played_hz: f64,
    hf_in_band: bool,
    hf_gain_db: Option<f64>,
    hf_thdn_db: Option<f64>,
    spur: &'static str,
    spur_hz: f64,
    spur_db: Option<f64>,
}

fn resample_row(file_rate: u32, output_rate: u32, tempo_pct: i32) -> ResampleRow {
    let t = 1.0 + f64::from(tempo_pct) / 100.0;
    let low = play(deck(file_rate, TONE_HZ, t, false, 0.0), output_rate);
    let fit = m::fit_tone(&low, output_rate, TONE_HZ * t);
    let hf = if file_rate > 50_000 {
        30_000.0
    } else {
        16_000.0
    };
    let played = hf * t;
    let nyquist = f64::from(output_rate) / 2.0;
    let high = play(deck(file_rate, hf, t, false, 0.0), output_rate);
    let in_band = played < nyquist * 0.98;
    let (spur, spur_hz) = if in_band {
        (
            "image",
            m::fold((f64::from(file_rate) - hf) * t, output_rate),
        )
    } else {
        ("alias", m::fold(played, output_rate))
    };
    // A spur within 100 Hz of the tone, or of DC or Nyquist, can't be read.
    let readable = spur_hz > 200.0
        && spur_hz < nyquist - 200.0
        && (!in_band || (spur_hz - played).abs() > 100.0);
    let spur_db = readable.then(|| {
        round_to(
            m::db(m::tone_level(&high, output_rate, spur_hz) / AMPLITUDE),
            0.01,
        )
    });
    let hf_fit = m::fit_tone(&high, output_rate, played);
    ResampleRow {
        file_rate,
        output_rate,
        tempo_pct,
        thdn_tone_db: round_to(m::thdn_db(&low, output_rate, TONE_HZ * t), 0.01),
        gain_tone_db: round_to(m::db(fit.amplitude / AMPLITUDE), 0.001),
        hf_hz: hf,
        hf_played_hz: round_to(played, 0.1),
        hf_in_band: in_band,
        hf_gain_db: in_band.then(|| round_to(m::db(hf_fit.amplitude / AMPLITUDE), 0.001)),
        hf_thdn_db: in_band.then(|| round_to(m::thdn_db(&high, output_rate, played), 0.01)),
        spur,
        spur_hz: round_to(spur_hz, 0.1),
        spur_db,
    }
}

#[derive(Serialize, Clone, Debug)]
struct KeylockRow {
    tempo_pct: i32,
    key_shift: f32,
    tone_hz: f64,
    thdn_db: f64,
    window_thdn_median_db: f64,
    window_thdn_worst_db: f64,
    level_spread_db: f64,
}

fn keylock_row(tempo_pct: i32, key_shift: f32) -> KeylockRow {
    let rate = 48_000;
    let t = 1.0 + f64::from(tempo_pct) / 100.0;
    let hz = TONE_HZ * 2f64.powf(f64::from(key_shift) / 12.0);
    let x = play(deck(rate, TONE_HZ, t, true, key_shift), rate);
    let mut windows: Vec<(f64, f64)> = x
        .chunks_exact(frames(100.0, rate))
        .map(|w| {
            let fit = m::fit_tone(w, rate, hz);
            (
                m::db(fit.residual_rms / (fit.amplitude / 2f64.sqrt()).max(1e-300)),
                fit.amplitude,
            )
        })
        .collect();
    let levels: Vec<f64> = windows.iter().map(|w| w.1).collect();
    windows.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (lo, hi) = levels
        .iter()
        .fold((f64::MAX, 0.0f64), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    KeylockRow {
        tempo_pct,
        key_shift,
        tone_hz: round_to(hz, 0.01),
        thdn_db: round_to(m::thdn_db(&x, rate, hz), 0.01),
        window_thdn_median_db: round_to(windows[windows.len() / 2].0, 0.01),
        window_thdn_worst_db: round_to(windows[windows.len() - 1].0, 0.01),
        level_spread_db: round_to(m::db(hi / lo.max(1e-300)), 0.01),
    }
}

#[derive(Serialize, Clone, Debug)]
struct DitherRow {
    quantizer: &'static str,
    bits: u32,
    shipped: bool,
    level_dbfs: Option<f64>,
    dc_lsb: f64,
    error_dbfs: f64,
    harmonics_db: Option<f64>,
    tone_gain_db: Option<f64>,
}

/// One writer per tone. The reference RNG uses its own seed for comparable results.
struct QuantizerState {
    writer: Pcm16,
    reference: m::Xorshift,
}

/// A float-to-PCM conversion under test: returns the decoded value (full scale = 1.0).
type Quantizer = fn(f32, &mut QuantizerState) -> f64;

fn q_recorder_16(x: f32, state: &mut QuantizerState) -> f64 {
    f64::from(state.writer.convert(x)) / 32_768.0
}
fn q_to_i16(x: f32, _: &mut QuantizerState) -> f64 {
    f64::from(to_i16(x)) / 32_768.0
}
fn q_round_16(x: f32, _: &mut QuantizerState) -> f64 {
    (f64::from(x) * 32_768.0).round().clamp(-32_768.0, 32_767.0) / 32_768.0
}
fn q_tpdf_16(x: f32, state: &mut QuantizerState) -> f64 {
    (f64::from(x) * 32_768.0 + state.reference.uniform() - state.reference.uniform())
        .round()
        .clamp(-32_768.0, 32_767.0)
        / 32_768.0
}
fn q_juce_24(x: f32, _: &mut QuantizerState) -> f64 {
    f64::from(((f64::from(x.clamp(-1.0, 1.0)) * 2_147_483_647.0).round() as i32) >> 8) / 8_388_608.0
}
fn q_round_24(x: f32, _: &mut QuantizerState) -> f64 {
    (f64::from(x) * 8_388_608.0)
        .round()
        .clamp(-8_388_608.0, 8_388_607.0)
        / 8_388_608.0
}
fn q_tpdf_24(x: f32, state: &mut QuantizerState) -> f64 {
    (f64::from(x) * 8_388_608.0 + state.reference.uniform() - state.reference.uniform())
        .round()
        .clamp(-8_388_608.0, 8_388_607.0)
        / 8_388_608.0
}

const QUANTIZERS: [(&str, u32, bool, Quantizer); 7] = [
    ("recorder_pcm16", 16, true, q_recorder_16),
    ("recorder_to_i16", 16, false, q_to_i16),
    ("round_16", 16, false, q_round_16),
    ("tpdf_16", 16, false, q_tpdf_16),
    ("juce_24", 24, false, q_juce_24),
    ("round_24", 24, false, q_round_24),
    ("tpdf_24", 24, false, q_tpdf_24),
];

/// Tone levels per bit depth: well above, about one LSB and below one LSB; `None` is silence.
fn dither_levels(bits: u32) -> [Option<f64>; 4] {
    if bits == 16 {
        [Some(-60.0), Some(-90.0), Some(-100.0), None]
    } else {
        [Some(-60.0), Some(-138.0), Some(-150.0), None]
    }
}

fn dither_row(
    name: &'static str,
    bits: u32,
    shipped: bool,
    quantize: Quantizer,
    level_dbfs: Option<f64>,
) -> DitherRow {
    let rate = REC_RATE;
    let amplitude = level_dbfs.map_or(0.0, |l| 10f64.powf(l / 20.0));
    let mut state = QuantizerState {
        writer: Pcm16::new(),
        reference: m::Xorshift(0x92b8_76e1),
    };
    let lsb = 1.0 / f64::from(1u32 << (bits - 1));
    let (mut input, mut output) = (Vec::new(), Vec::new());
    for i in 0..rate as usize {
        let x = (amplitude * (TAU * TONE_HZ * i as f64 / f64::from(rate)).sin()) as f32;
        input.push(f64::from(x));
        output.push(quantize(x, &mut state));
    }
    let error: Vec<f64> = output.iter().zip(&input).map(|(q, x)| q - x).collect();
    let dc = error.iter().sum::<f64>() / error.len() as f64;
    let error_rms = (error.iter().map(|e| e * e).sum::<f64>() / error.len() as f64).sqrt();
    let fit = (amplitude > 0.0).then(|| m::fit_tone(&output, rate, TONE_HZ));
    DitherRow {
        quantizer: name,
        bits,
        shipped,
        level_dbfs,
        dc_lsb: round_to(dc / lsb, 0.001),
        error_dbfs: round_to(m::db(error_rms), 0.01),
        harmonics_db: fit
            .filter(|f| f.amplitude > 0.0)
            .map(|_| round_to(m::harmonics_db(&output, rate, TONE_HZ, 9), 0.01)),
        tone_gain_db: fit.map(|f| round_to(m::db(f.amplitude / amplitude), 0.01)),
    }
}

#[derive(Serialize, Clone, Debug)]
struct RecorderRateRow {
    device_rate: u32,
    file_rate: u32,
    thdn_tone_db: f64,
    gain_18k_db: f64,
    gain_20k_db: f64,
    ultrasonic_hz: f64,
    alias_hz: f64,
    alias_db: f64,
}

/// A tone (left only) through the recorder's resampler; the analysed window of the left output.
fn record(device_rate: u32, hz: f64) -> Vec<f64> {
    let input: Vec<f32> = (0..device_rate as usize)
        .flat_map(|i| {
            [
                (AMPLITUDE * (TAU * hz * i as f64 / f64::from(device_rate)).sin()) as f32,
                0.0,
            ]
        })
        .collect();
    let mut converter = Resampler::new(device_rate, REC_RATE);
    let mut out = Vec::new();
    for part in input.chunks(512 * 2) {
        converter.process(part, &mut out);
    }
    let left = m::channel(&out, 0);
    left[frames(100.0, REC_RATE)..frames(600.0, REC_RATE)].to_vec()
}

fn recorder_rate_row(device_rate: u32) -> RecorderRateRow {
    let ultrasonic = if device_rate < 60_000 {
        23_000.0
    } else {
        30_000.0
    };
    let alias_hz = m::fold(ultrasonic, REC_RATE);
    let gain = |hz: f64| {
        round_to(
            m::db(m::tone_level(&record(device_rate, hz), REC_RATE, hz) / AMPLITUDE),
            0.001,
        )
    };
    RecorderRateRow {
        device_rate,
        file_rate: REC_RATE,
        thdn_tone_db: round_to(
            m::thdn_db(&record(device_rate, TONE_HZ), REC_RATE, TONE_HZ),
            0.01,
        ),
        gain_18k_db: gain(18_000.0),
        gain_20k_db: gain(20_000.0),
        ultrasonic_hz: ultrasonic,
        alias_hz,
        alias_db: round_to(
            m::db(m::tone_level(&record(device_rate, ultrasonic), REC_RATE, alias_hz) / AMPLITUDE),
            0.01,
        ),
    }
}

#[derive(Serialize)]
struct Report {
    schema: &'static str,
    tone_dbfs: f64,
    resampling: Vec<ResampleRow>,
    keylock: Vec<KeylockRow>,
    dither: Vec<DitherRow>,
    recorder_rates: Vec<RecorderRateRow>,
}

#[test]
fn the_playback_report_measures_the_band_limited_deck() {
    let row = resample_row(96_000, 48_000, 0);
    assert_eq!(row.spur, "alias");
    assert!(row.spur_db.unwrap() < -90.0, "{row:?}");
}

#[test]
fn the_playback_report_measures_the_recorders_dither_and_preserves_silence() {
    let mut writers = QUANTIZERS.into_iter().filter(|q| q.2);
    let (name, bits, shipped, quantize) = writers.next().unwrap();
    assert_eq!(name, "recorder_pcm16");
    assert!(writers.next().is_none());
    let plain = QUANTIZERS
        .into_iter()
        .find(|q| q.0 == "recorder_to_i16")
        .unwrap();
    let reference = dither_row(plain.0, plain.1, plain.2, plain.3, Some(-100.0));
    assert_eq!(reference.tone_gain_db, Some(-300.0), "{reference:?}");
    let tone = dither_row(name, bits, shipped, quantize, Some(-100.0));
    assert!(tone.tone_gain_db.unwrap().abs() < 0.5, "{tone:?}");
    let quiet = dither_row(name, bits, shipped, quantize, None);
    assert_eq!(quiet.error_dbfs, -300.0, "{quiet:?}");
}

#[test]
fn the_playback_measures_read_a_clean_deck_and_a_flooring_quantizer() {
    // Same rate, no tempo change: the deck passes samples through, so the measures read clean.
    let row = resample_row(48_000, 48_000, 0);
    assert!(
        row.thdn_tone_db < -120.0 && row.gain_tone_db.abs() < 0.001,
        "{row:?}"
    );
    assert!(row.hf_thdn_db.unwrap() < -120.0, "{row:?}");
    // A quantizer that floors is half an LSB low on average; rounding is not; TPDF dither
    // leaves no harmonics a sub-LSB tone could be heard through.
    fn floor16(x: f32, _: &mut QuantizerState) -> f64 {
        (f64::from(x) * 32_768.0).floor() / 32_768.0
    }
    let floored = dither_row("floor", 16, false, floor16, Some(-60.0));
    assert!((floored.dc_lsb + 0.5).abs() < 0.02, "{floored:?}");
    let rounded = dither_row("round", 16, false, q_round_16, Some(-60.0));
    assert!(rounded.dc_lsb.abs() < 0.02, "{rounded:?}");
    let plain = dither_row("round", 16, false, q_round_16, Some(-90.0));
    let dithered = dither_row("tpdf", 16, false, q_tpdf_16, Some(-90.0));
    assert!(
        dithered.harmonics_db.unwrap() < plain.harmonics_db.unwrap() - 10.0,
        "{plain:?} {dithered:?}"
    );
    // Noise floor of plain 16-bit rounding: LSB / sqrt(12), about -101 dBFS.
    assert!((rounded.error_dbfs + 101.1).abs() < 0.5, "{rounded:?}");
    let silent = dither_row("tpdf", 16, false, q_tpdf_16, None);
    assert!(
        silent.tone_gain_db.is_none() && (silent.error_dbfs + 96.3).abs() < 0.5,
        "{silent:?}"
    );
}

#[test]
#[ignore = "measurement job: the FX sound report CI step runs it"]
fn playback_sound_report() {
    let mut resampling = Vec::new();
    for (file_rate, output_rate) in RATE_PAIRS {
        for tempo in TEMPOS {
            let row = resample_row(file_rate, output_rate, tempo);
            println!("PLAYSOUND resample {file_rate}->{output_rate} tempo={tempo:+}% thdn_1k={:.1} dB spur({})={:?} dB", row.thdn_tone_db, row.spur, row.spur_db);
            resampling.push(row);
        }
    }
    let mut keylock = Vec::new();
    for tempo in KEYLOCK_TEMPOS {
        keylock.push(keylock_row(tempo, 0.0));
    }
    for shift in KEY_SHIFTS {
        keylock.push(keylock_row(0, shift));
    }
    for row in &keylock {
        println!(
            "PLAYSOUND keylock tempo={:+}% key={:+} thdn={:.1} dB worst window {:.1} dB",
            row.tempo_pct, row.key_shift, row.thdn_db, row.window_thdn_worst_db
        );
    }
    let mut dither = Vec::new();
    for (name, bits, shipped, quantize) in QUANTIZERS {
        for level in dither_levels(bits) {
            dither.push(dither_row(name, bits, shipped, quantize, level));
        }
    }
    let recorder_rates: Vec<_> = [48_000, 96_000, 192_000]
        .into_iter()
        .map(recorder_rate_row)
        .collect();
    let r = Report {
        schema: SCHEMA,
        tone_dbfs: round_to(m::db(AMPLITUDE), 0.01),
        resampling,
        keylock,
        dither,
        recorder_rates,
    };
    assert_eq!(r.resampling.len(), RATE_PAIRS.len() * TEMPOS.len());
    if let Some(dir) = m::report_dir() {
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("playback-sound.json");
        std::fs::write(&path, serde_json::to_string_pretty(&r).unwrap() + "\n").unwrap();
        println!("PLAYSOUND wrote {}", path.display());
    }
}
