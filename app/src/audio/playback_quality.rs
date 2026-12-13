//! Generated-tone checks for the deck resampler and key lock. Run with
//! `cargo test --locked --manifest-path app/Cargo.toml playback_quality -- --nocapture`.
//! Report baseline measurements without assuming a preferred resampler or stretch algorithm.

use super::{render_deck, Arc, Decoded, PlayState};
use std::f64::consts::TAU;

const OUTPUT: u32 = 48_000;

fn render(input: u32, frequency: f64, tempo: f64, keylock: bool) -> Vec<f32> {
    let n = input as usize * 2;
    let samples = (0..n)
        .flat_map(|i| {
            let x = (0.5 * (TAU * frequency * i as f64 / f64::from(input)).sin()) as f32;
            [x, -0.5 * x]
        })
        .collect();
    let mut deck = PlayState {
        audio: Some(Arc::new(Decoded {
            sr: input,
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
        ..Default::default()
    };
    let mut out = vec![0.0; 2 * OUTPUT as usize];
    for block in out.chunks_mut(2 * 256) {
        render_deck(&mut deck, block, 2, OUTPUT);
    }
    assert!(deck.playing);
    assert!(out.iter().all(|x| x.is_finite()));
    assert!(out
        .chunks_exact(2)
        .all(|p| (p[1] + 0.5 * p[0]).abs() < 1e-6));
    out.into_iter().step_by(2).collect()
}

/// Estimate the coherent component and RMS of everything left after subtracting
/// the best-fitting sine/cosine pair. Each test window contains whole cycles.
fn measure(audio: &[f32], frequency: f64) -> (f64, f64) {
    let phase = |i| (TAU * frequency * i as f64 / f64::from(OUTPUT)).sin_cos();
    let n = audio.len() as f64;
    let (mut x, mut y) = (0.0, 0.0);
    for (i, &sample) in audio.iter().enumerate() {
        let (sin, cos) = phase(i);
        x += f64::from(sample) * sin;
        y += f64::from(sample) * cos;
    }
    x *= 2.0 / n;
    y *= 2.0 / n;
    let energy: f64 = audio
        .iter()
        .enumerate()
        .map(|(i, &sample)| {
            let (sin, cos) = phase(i);
            (f64::from(sample) - x * sin - y * cos).powi(2)
        })
        .sum();
    (x.hypot(y), (energy / n).sqrt())
}

#[test]
fn playback_quality_resampling_reports_treble_and_folded_ultrasonics() {
    for (input, tone, probe) in [
        (48_000, 16_000.0, 16_000.0),
        (44_100, 16_000.0, 16_000.0),
        (96_000, 32_000.0, 16_000.0),
    ] {
        let audio = render(input, tone, 1.0, false);
        let (peak, residual) = measure(&audio, probe);
        println!("resample {input} to {OUTPUT}, tone_hz={tone}, probe_hz={probe}, peak={peak:.8}, residual_rms={residual:.8}");
        if input == OUTPUT {
            assert!((peak - 0.5).abs() < 1e-6 && residual < 1e-6);
        } else if tone == probe {
            assert!(peak > 0.1, "lost the in-band test tone");
        }
    }
}

#[test]
fn playback_quality_keylock_holds_a_tone_at_six_tempo_offsets() {
    for offset in [-50, -16, -6, 6, 16, 50] {
        let audio = render(OUTPUT, 440.0, 1.0 + f64::from(offset) / 100.0, true);
        // Exclude the first 100 ms of grain alignment.
        let (peak, residual) = measure(&audio[OUTPUT as usize / 10..], 440.0);
        println!("keylock tempo_pct={offset}, peak_440_hz={peak:.8}, residual_rms={residual:.8}");
        assert!(peak > 0.2, "lost 440 Hz at {offset}%");
    }
}
