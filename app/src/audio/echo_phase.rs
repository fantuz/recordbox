//! Diagnose the sustained-tone level change against 0.11.2. Switch only the
//! #180 decay preference, keeping the current rack and mix law in both takes.
use super::*;
use crate::fx::{lock_prepared_at, Kind, LiveDepthLimit, PadSet, SlotParams, UnitParams};
use std::f64::consts::TAU;
use std::io::Write;

// The largest reported change was on deck 1 at 96 kHz, 512 frames, 75%.
// At this rate both the 125 ms tap and Ping Pong's 3/4 tap are exact frames.
const SR: usize = 96_000;
const TAPS: usize = SR / 8;
const WET: f64 = 0.75 * 0.75;
const FEEDBACK: f64 = 0.7;

fn render(dry: &[f32], kind: Kind, stack: bool, shorter: bool) -> Vec<f32> {
    let mut units = [UnitParams::new(); 2];
    let p = &mut units[0];
    p.assign[0] = true;
    p.quantize.fill(false);
    p.live_depth = Some(LiveDepthLimit::Full);
    if shorter {
        p.live_sound.echo_decay_follows_level = true;
    }
    let on = |kind| SlotParams {
        on: true,
        level: 0.75,
        time_ms: Some(125.0),
        ..SlotParams::new(kind)
    };
    p.single = !stack;
    if stack {
        p.slots[0] = on(kind);
        p.slots[1] = on(Kind::Reverb);
    } else {
        p.one = on(kind);
    }
    let local = Mutex::new(None);
    let mut rack = lock_prepared_at(
        &local,
        units,
        [false; 4],
        [PadSet::NONE; 4],
        false,
        false,
        SR as u32,
    );
    assert_eq!(rack.limited_capacity(), None);
    rack.units[0].params = units[0];
    rack.performance = true;
    rack.enabled = true;
    let mut out = dry.to_vec();
    rack.process(0, &mut [0.; 2 * 512], SR as u32);
    let ((), heap) = forbid_alloc(|| {
        for chunk in out.chunks_mut(2 * 512) {
            rack.process(0, chunk, SR as u32);
        }
    });
    assert_eq!(heap, 0);
    assert!(out.iter().all(|s| s.is_finite()));
    out
}

fn delay(kind: Kind, ch: usize) -> usize {
    if kind == Kind::PingPong && ch == 1 {
        3 * TAPS / 4
    } else {
        TAPS
    }
}

#[test]
fn decay_changes_later_repeats_without_moving_or_quieting_the_first_tap() {
    let mut dry = vec![0.; SR];
    let at = SR / 5;
    dry[2 * at..2 * at + 2].fill(0.1);
    for kind in [Kind::Echo, Kind::PingPong] {
        for shorter in [false, true] {
            let wet = render(&dry, kind, false, shorter);
            for ch in 0..2 {
                let tap = delay(kind, ch);
                let sample = |n: usize| wet[2 * (at + n * tap) + ch] as f64;
                let fb = if shorter { FEEDBACK * WET } else { FEEDBACK };
                assert!((sample(0) - 0.1).abs() < 1e-5);
                assert!((sample(1) - 0.1 * WET).abs() < 1e-5);
                assert!((sample(2) / sample(1) - fb).abs() < 1e-4);
            }
        }
    }
}

// Same steady components as packaging/run_music_fx.py. In contrast, the
// 224 Hz control makes exactly 28 and 21 cycles across the two tap lengths.
type Tones = [[(f64, f64); 2]; 2];
const STEADY: Tones = [[(223., 0.31), (2519., 0.10)], [(379., 0.26), (1009., 0.13)]];
const ALIGNED: Tones = [[(224., 0.25), (0., 0.)]; 2];

fn tone(tones: Tones) -> Vec<f32> {
    let mut dry = vec![0.; 6 * SR];
    for (i, frame) in dry.chunks_exact_mut(2).enumerate() {
        let phase = TAU * (i % SR) as f64 / SR as f64;
        for (sample, parts) in frame.iter_mut().zip(tones) {
            *sample = 0.25
                * parts
                    .into_iter()
                    .map(|(hz, a)| a * (phase * hz).sin())
                    .sum::<f64>() as f32;
        }
    }
    dry
}

// For a delay z with |z|=1, each frequency has steady gain
// 1 + wet*z/(1 - fb*z). Orthogonal tones add in power over a full second.
fn predicted(tones: Tones, kind: Kind, fb: f64) -> f64 {
    let mut dry = 0.;
    let mut wet = 0.;
    for (ch, parts) in tones.into_iter().enumerate() {
        for (hz, a) in parts {
            let cosine = (TAU * hz * delay(kind, ch) as f64 / SR as f64).cos();
            let power = |x: f64| 1. + x * x + 2. * x * cosine;
            dry += a * a;
            wet += a * a * power(WET - fb) / power(-fb);
        }
    }
    10. * (wet / dry).log10()
}

fn gain_db(dry: &[f32], wet: &[f32], start: usize) -> f64 {
    let energy = |x: &[f32]| {
        x[2 * start..]
            .iter()
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
    };
    10. * (energy(wet) / energy(dry)).log10()
}

#[test]
fn echo_level_change_depends_on_repeat_phase() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    for (aligned, tones) in [(false, STEADY), (true, ALIGNED)] {
        let dry = tone(tones);
        for (kind, stack) in [
            (Kind::Echo, false),
            (Kind::PingPong, false),
            (Kind::Echo, true),
        ] {
            let default = render(&dry, kind, stack, false);
            let shorter = render(&dry, kind, stack, true);
            if !stack {
                // Compare the final second to the asymptote, after at least
                // 16 repeats. Reverb introduces a separate transfer function.
                for (take, fb) in [(&default, FEEDBACK), (&shorter, FEEDBACK * WET)] {
                    let actual = gain_db(&dry, take, 2 * SR);
                    let expected = predicted(tones, kind, fb);
                    assert!(
                        (actual - expected).abs() < 0.04,
                        "{kind:?} {aligned} {fb}: {actual} vs {expected}"
                    );
                }
            }
            // Use the same 700..3000 ms interval as the Windows report.
            let now = gain_db(&dry, &default, 7 * SR / 10);
            let old_law = gain_db(&dry, &shorter, 7 * SR / 10);
            let delta = now - old_law;
            writeln!(std::io::stdout().lock(),
                "ECHO_PHASE kind={kind:?} reverb={stack} aligned={aligned} default_db={now:.4} shorter_db={old_law:.4} delta_db={delta:.4}").unwrap();
            assert!(if aligned { delta > 0.5 } else { delta < -0.5 });
        }
    }
}
