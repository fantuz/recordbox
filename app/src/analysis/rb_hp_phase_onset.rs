//! Refine clean Auto onsets. Keep a consistent early offset separate from
//! local errors when a varying model smooths a sharp change in phase.
use super::{
    attacks,
    rescue::{self, Clock},
    Attack, Beat, Uba, SUPPORT,
};

fn quiet_before(env: &Uba, frame: i32) -> bool {
    let end = frame as usize / 4;
    let width = env.sr4 as usize / 50;
    // Require a quiet 20 ms lead-in at both boundaries. Most mixed music
    // can be rejected here before we scan for additional attacks.
    end >= width
        && end <= env.all.len()
        && env.all[end - width..end]
            .iter()
            .map(|&x| i32::from(x))
            .sum::<i32>()
            < 160 * width as i32
}

fn candidate(beats: &[Beat], hits: &[Attack], sr: i32) -> Option<Vec<Beat>> {
    let n = beats.len();
    // Reject extra subdivisions and changes of instrument. A rest can
    // leave some existing model markers without an audible counterpart.
    if hits.len() > n
        || n - hits.len() > SUPPORT
        || hits
            .iter()
            .enumerate()
            .any(|(i, h)| h.bass < 0.40 || h.treble > 0.35 || (i >= 4 && !h.resembles(hits[i - 4])))
    {
        return None;
    }

    // At each end, require both the measured attack and its independent
    // fitted position to follow the marker by 6–20 ms. A 2 ms fit limit
    // allows for the attack detector's quantization, not for tempo drift.
    let early = (6 * sr + 999) / 1000..=sr / 50;
    let tolerance = f64::from(sr) * 0.002;
    let prefix = beats
        .iter()
        .zip(hits)
        .take_while(|(b, h)| early.contains(&(h.frame - b.0)))
        .count();
    let first = Clock::fit(&hits[..prefix], 0, tolerance)?;
    let mut fitted = beats.to_vec();
    for (i, beat) in fitted[..prefix].iter_mut().enumerate() {
        beat.0 = first.at(i).round() as i32;
    }
    if prefix < n {
        // Admit a single tempo step, possibly across a rest. Fit *all*
        // remaining attacks to the new clock. Only the uninterrupted
        // support running backward from the last marker may move.
        let after = &hits[prefix..];
        let suffix = beats[prefix..]
            .iter()
            .rev()
            .zip(after.iter().rev())
            .take_while(|(b, h)| early.contains(&(h.frame - b.0)))
            .count();
        if suffix < SUPPORT || n - prefix - suffix > SUPPORT {
            return None;
        }
        let second = Clock::fit(after, 0, tolerance)?;
        let boundary = f64::from(after[0].frame - hits[prefix - 1].frame);
        if (first.step - second.step).abs() < 0.05 * first.step
            || boundary < 0.95 * first.step.min(second.step)
        {
            return None;
        }
        for (i, beat) in fitted[n - suffix..].iter_mut().enumerate() {
            beat.0 = second.at(after.len() - suffix + i).round() as i32;
        }
    }
    if fitted
        .iter()
        .zip(beats)
        .any(|(new, old)| new.0 != old.0 && !early.contains(&(new.0 - old.0)))
    {
        return None;
    }
    Some(fitted)
}

pub fn refine(env: &Uba, beats: &mut [Beat], cancelled: &dyn Fn() -> bool) -> bool {
    let sr = 4 * env.sr4;
    if !matches!(sr, 44_100 | 48_000)
        || env.all.len() != env.low.len()
        || env.all.len() != env.high.len()
        || beats.len() < 2 * SUPPORT
        || cancelled()
        || !quiet_before(env, beats[0].0)
        || !quiet_before(env, beats[beats.len() - 1].0)
        || beats.iter().any(|b| !(6000..=20000).contains(&b.2))
        || beats.windows(2).any(|w| {
            w[1].1 != w[0].1 % 4 + 1 || !(sr / 4..=sr * 11 / 10).contains(&(w[1].0 - w[0].0))
        })
    {
        return false;
    }
    let Some(hits) = attacks(env, cancelled) else {
        return false;
    };
    let Some(updated) = candidate(beats, &hits, sr).or_else(|| {
        // Reuse the same scan. A partial attack at either boundary
        // makes one-to-one matching ambiguous.
        let width = sr as usize / 100;
        if cancelled()
            || env
                .all
                .iter()
                .take(width)
                .chain(env.all.iter().rev().take(width))
                .any(|&v| v > 32)
        {
            return None;
        }
        rescue::smoothed_edit(&hits, beats, sr, env.total)
    }) else {
        return false;
    };
    if cancelled() {
        return false;
    }
    beats.copy_from_slice(&updated);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::rb_hp::{grid_from_list, grid_replays};

    // Decaying tones with a different attack shape from the release probes.
    // The model markers have different signed errors even on a steady clock.
    fn fixture(sr: u32, step: bool, rest: bool) -> (Uba, Vec<Beat>, Vec<i32>) {
        let mut pcm = vec![0.0_f32; 2 * sr as usize * 36];
        let mut at = 0.317_f64;
        let mut beats = Vec::new();
        let mut target = Vec::new();
        for i in 0..56 {
            let bpm = if step && i >= 28 { 10550 } else { 12770 };
            let onset = (at * f64::from(sr)).round() as i32;
            if !(rest && (26..30).contains(&i)) {
                let level = if i % 4 == 0 { 0.69 } else { 0.52 };
                for (j, frame) in pcm[2 * onset as usize..]
                    .chunks_exact_mut(2)
                    .take(sr as usize / 10)
                    .enumerate()
                {
                    let s = j as f64 / f64::from(sr);
                    let drum = (std::f64::consts::TAU * 82.0 * s).sin() * (-42.0 * s).exp();
                    frame.fill((level * drum) as f32);
                }
            }
            let error_ms = if step && i == 28 { 38 } else { -9 - i % 7 };
            let error = (f64::from(error_ms) * f64::from(sr) / 1000.0).round() as i32;
            beats.push((onset + error, (i + 2) % 4 + 1, bpm));
            target.push(onset);
            at += 6000.0 / f64::from(bpm);
        }
        (Uba::from_audio(sr, &pcm), beats, target)
    }

    #[test]
    fn fractional_clock_and_step_preserve_labels_tempo_and_unsupported_markers() {
        for sr in [44_100, 48_000] {
            for (step, rest) in [(false, false), (true, false), (true, true)] {
                let (env, original, target) = fixture(sr, step, rest);
                let mut actual = original.clone();
                assert!(refine(&env, &mut actual, &|| false));
                for (i, &(at, label, bpm)) in actual.iter().enumerate() {
                    let old = original[i];
                    if (rest && (26..30).contains(&i)) || (step && i == 28) {
                        assert_eq!(actual[i], old);
                    } else {
                        assert!((old.0 - target[i]).abs() > sr as i32 / 200);
                        assert!((at - target[i]).abs() < sr as i32 / 500);
                        assert_eq!((label, bpm), (old.1, old.2));
                    }
                }
                let frames = env.total as usize;
                let grid = grid_from_list(&actual, sr, frames);
                assert!(grid_replays(&grid, &actual, sr, frames));
                let refined = actual.clone();
                assert!(!refine(&env, &mut actual, &|| false));
                assert_eq!(actual, refined);
            }
        }
    }

    #[test]
    fn aligned_late_conflicting_and_noisy_clocks_stay_unchanged() {
        let sr = 48_000;
        let (mut env, original, target) = fixture(sr, false, false);
        let hits = attacks(&env, &|| false).unwrap();
        assert!(candidate(&original, &hits, sr as i32).is_some());
        for ms in [-30, -3, 0, 12] {
            let mut beats = original.clone();
            for (beat, pos) in beats.iter_mut().zip(&target) {
                beat.0 = *pos + ms * sr as i32 / 1000;
            }
            let saved = beats.clone();
            assert!(!refine(&env, &mut beats, &|| false));
            assert_eq!(beats, saved);
        }
        for case in 0..5 {
            let mut h = hits.clone();
            match case {
                0 => {
                    h.remove(17);
                }
                1 => {
                    h.insert(17, hits[17]);
                }
                2 => h[17].treble = 0.85,
                3 => h[17].frame += sr as i32 / 100,
                _ => h[17].level *= 0.25,
            }
            assert!(candidate(&original, &h, sr as i32).is_none(), "case {case}");
        }
        let mut actual = original.clone();
        let calls = std::cell::Cell::new(0);
        assert!(!refine(&env, &mut actual, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 1
        }));
        assert_eq!(actual, original);
        let edge = original[0].0 as usize / 4;
        env.all[edge - 100..edge].fill(4000);
        assert!(!refine(&env, &mut actual, &|| false));
        assert_eq!(actual, original);
    }
}
