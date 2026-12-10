//! Device-free Gate Comp crossover evidence. The prototype deliberately isolates
//! the split from dynamics and the compressor's extra low-pass; it is not a live option.

use super::{gate_comp_mix, GateComp};
use crate::fx_core::{bq, iir_hpf2, iir_lpf2};
use std::f64::consts::TAU;

const RATES: [u32; 4] = [44_100, 48_000, 96_000, 192_000];
const COLORS: [i32; 2] = [114, 141];
const TONES: [f64; 5] = [142.0, 220.0, 284.0, 370.0, 568.0];

fn signal(rate: u32, frequency: f64) -> Vec<f32> {
    (0..rate)
        .flat_map(|i| {
            let x = (TAU * frequency * f64::from(i) / f64::from(rate)).sin() as f32;
            [x * 0.25, 0.0]
        })
        .collect()
}

fn gain_db(input: &[f32], output: &[f32]) -> f64 {
    let start = input.len() / 2 & !1;
    let energy = |samples: &[f32]| {
        samples[start..]
            .iter()
            .step_by(2)
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
    };
    10.0 * (energy(output) / energy(input)).log10()
}

fn render_stock(input: &[f32], rate: u32, color: i32, block: usize) -> Vec<f32> {
    let mut fx = GateComp::new();
    fx.reset(color);
    let mut out = input.to_owned();
    for chunk in out.chunks_mut(block * 2) {
        fx.process(chunk, color, 128, rate);
    }
    out
}

/// Evaluate only the parallel blend's phase, with a continuously fed stereo
/// split. At alignment 0 the dry and wet branches reproduce the unaligned LR4
/// blend. At alignment 1 the dry branch matches the undynamic split's phase.
fn split_blend(
    input: &[f32],
    rate: u32,
    mix: (f32, f32),
    block: usize,
    alignment: impl Fn(usize) -> f32,
) -> Vec<f32> {
    let lp = iir_lpf2(284.0, 0.70710678, f64::from(rate));
    let hp = iir_hpf2(284.0, 0.70710678, f64::from(rate));
    let mut zl = [[[0.0; 2]; 2]; 2];
    let mut zh = [[[0.0; 2]; 2]; 2];
    let mut out = input.to_owned();
    for (block_index, chunk) in out.chunks_mut(block * 2).enumerate() {
        for (i, frame) in chunk.chunks_exact_mut(2).enumerate() {
            let align = alignment(block_index * block + i);
            for (ch, input) in frame.iter_mut().enumerate() {
                let low = bq(&lp, &mut zl[0][ch], *input);
                let low = bq(&lp, &mut zl[1][ch], low);
                let high = bq(&hp, &mut zh[0][ch], *input);
                let high = bq(&hp, &mut zh[1][ch], high);
                let split_sum = low + high;
                let dry = if align == 0.0 {
                    *input
                } else if align == 1.0 {
                    split_sum
                } else {
                    *input + (split_sum - *input) * align
                };
                *input = mix.0 * dry + mix.1 * split_sum;
            }
        }
    }
    out
}

#[test]
fn measure_stock_gate_comp_and_test_split_only_alignment_design() {
    for rate in RATES {
        for color in COLORS {
            let mut stock_gains = [0.0; TONES.len()];
            for (i, frequency) in TONES.into_iter().enumerate() {
                let input = signal(rate, frequency);
                let stock = render_stock(&input, rate, color, 256);
                assert!(stock.iter().all(|v| v.is_finite()));
                assert!(stock.iter().skip(1).step_by(2).all(|&v| v == 0.0));
                stock_gains[i] = gain_db(&input, &stock);

                let aligned = split_blend(&input, rate, gate_comp_mix(color), 127, |_| 1.0);
                let b = split_blend(&input, rate, gate_comp_mix(color), 512, |_| 1.0);
                assert_eq!(aligned, b, "aligned splitter state must span blocks");
                assert!(aligned.iter().skip(1).step_by(2).all(|&v| v == 0.0));
                assert!(
                    gain_db(&input, &aligned).abs() < 0.35,
                    "{rate}Hz, color {color}, {frequency}Hz"
                );
                if frequency == 284.0 {
                    let unaligned = split_blend(&input, rate, gate_comp_mix(color), 127, |_| 0.0);
                    assert!(
                        gain_db(&input, &unaligned) < -20.0,
                        "parallel blend cancellation"
                    );
                }
            }
            eprintln!("{rate}, color {color}: stock dB at {TONES:?}: {stock_gains:?}");
            assert!(stock_gains[2] + 3.0 < stock_gains[0].max(stock_gains[4]),
                "the production blend should reproduce a measurable near-crossover dip, not a parity claim");
        }
    }
}

#[test]
fn alignment_design_keeps_the_branches_warm_across_a_rate_scaled_switch() {
    for rate in RATES {
        let input = signal(rate, 284.0);
        let mix = gate_comp_mix(114);
        let start = rate as usize / 4;
        let frames = (rate as usize + 100) / 200; // 5 ms
        let fade = |i: usize| i.saturating_sub(start).min(frames) as f32 / frames as f32;
        let transitioned = split_blend(&input, rate, mix, 127, fade);
        let bypass = split_blend(&input, rate, mix, 512, |_| 0.0);
        let aligned = split_blend(&input, rate, mix, 512, |_| 1.0);
        assert_eq!(transitioned, split_blend(&input, rate, mix, 512, fade));
        assert_eq!(&transitioned[..2 * start + 2], &bypass[..2 * start + 2]);
        assert_eq!(
            &transitioned[2 * (start + frames)..],
            &aligned[2 * (start + frames)..]
        );
        for i in start..=start + frames {
            let step = (transitioned[2 * i] - transitioned[2 * (i - 1)]).abs();
            assert!(
                step < 0.02,
                "{rate}: unexpectedly abrupt alignment transition: {step}"
            );
        }
    }
}

#[test]
fn live_gate_comp_reduces_crossover_notch_without_stereo_bleed() {
    for rate in RATES {
        for color in COLORS {
            let input = signal(rate, 284.0);
            let stock = render_stock(&input, rate, color, 256);
            let mut gate = GateComp::new();
            gate.reset(color);
            let mut live = input.clone();
            for chunk in live.chunks_mut(256 * 2) {
                gate.process_live(chunk, color, 128, rate);
            }
            let recovery = gain_db(&input, &live) - gain_db(&input, &stock);
            assert!(recovery > 3.0, "{rate}Hz {color}: {recovery} dB");
            assert!(live.iter().all(|x| x.is_finite()));
            assert!(live.iter().skip(1).step_by(2).all(|&x| x == 0.0));
        }
    }
}

#[test]
fn live_gate_comp_returns_to_exact_dry_at_center() {
    let mut gate = GateComp::new();
    gate.reset(114);
    let mut warm = signal(48_000, 284.0);
    for chunk in warm.chunks_mut(512) {
        gate.process_live(chunk, 114, 128, 48_000);
    }
    let mut transition = vec![0.0; 1024];
    gate.process_live(&mut transition, 128, 128, 48_000);
    let dry = [0.25_f32, -0.0, -0.125, 0.5];
    let mut out = dry;
    gate.process_live(&mut out, 128, 128, 48_000);
    assert_eq!(out.map(f32::to_bits), dry.map(f32::to_bits));
}
