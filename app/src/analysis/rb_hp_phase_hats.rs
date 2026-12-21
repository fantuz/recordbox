//! Detect a whole-track hat lock on an Auto grid with changing beat periods.
//! A local subdivision, missing hit or ambiguous boundary vetoes the move.

use super::{attacks, Attack, Beat, Uba, SUPPORT};

fn hat(h: &Attack) -> bool {
    h.treble >= 0.55 && h.bass <= 0.40
}

fn kick(env: &Uba, h: &Attack) -> bool {
    // Compare the next 40 ms to the onset window used by attacks(). A loud
    // sustained bass note alone must not pull the grid onto the offbeat.
    let width = (env.sr4 as usize + 250) / 500 * 20;
    let start = h.frame as usize / 4 + width;
    let Some(tail) = env.all.get(start..start + width) else {
        return false;
    };
    let late = tail.iter().map(|&v| i32::from(v)).sum::<i32>();
    h.bass >= 0.45 && h.treble <= 0.35 && (late as f32) < 0.75 * h.level
}

fn period(sr: i32, bpm: i32) -> i32 {
    6000 * sr / bpm
}

fn supported(env: &Uba, beats: &[Beat], hits: &[Attack]) -> bool {
    let sr = env.sr4 * 4;
    let tolerance = sr / 50;
    let n = beats.len();
    // After a possible pickup hat, there must be a kick in every interval,
    // followed by the hat on its right edge. At most one final kick remains.
    if !(2 * n - 2..=2 * n - 1).contains(&hits.len()) || hits.len().div_ceil(2) < 2 * SUPPORT {
        return false;
    }
    let mut floor = [f32::INFINITY; 4];
    let mut ceiling = [0.0_f32; 4];
    for (i, pair) in hits.chunks(2).enumerate() {
        let (at, _, bpm) = beats[i];
        let step = period(sr, bpm);
        let next = beats.get(i + 1).map_or(at + step, |b| b.0);
        let drum = &pair[0];
        if (drum.frame - (at + (next - at) / 2)).abs() > tolerance
            || !kick(env, drum)
            || (i >= 4 && !drum.resembles(hits[2 * (i - 4)]))
        {
            return false;
        }
        if let Some(edge) = pair.get(1) {
            if (edge.frame - next).abs() > tolerance || !hat(edge) || drum.level < 2.0 * edge.level
            {
                return false;
            }
        } else if next < env.total + tolerance {
            // The last kick should have been followed by an audible hat.
            return false;
        }
        floor[i % 4] = floor[i % 4].min(drum.treble);
        ceiling[i % 4] = ceiling[i % 4].max(drum.treble);
    }
    // Require a repeated brighter accent (e.g. snare over kick). The weakest
    // occurrence must still stand clear of a quieter slot in every bar.
    floor.into_iter().fold(0.0, f32::max) > ceiling.into_iter().fold(f32::INFINITY, f32::min) + 0.08
}

pub(super) fn recover(env: &Uba, beats: &mut Vec<Beat>, cancelled: &dyn Fn() -> bool) -> bool {
    let sr = env.sr4 * 4;
    let tolerance = sr / 50;
    // Anchor the direction at the start. A preceding kick must fall outside
    // the recording. Keep the model's local tempo through a step or ramp.
    if beats[0].0 + tolerance >= period(sr, beats[0].2) / 2
        || beats.windows(2).any(|w| {
            let step = period(sr, w[0].2);
            (w[1].0 - w[0].0 - step).abs() > step / 20
        })
    {
        return false;
    }
    let Some(hits) = attacks(env, cancelled) else {
        return false;
    };
    let hits = match hits.split_first() {
        Some((h, rest)) if (h.frame - beats[0].0).abs() <= tolerance && hat(h) => rest,
        _ => hits.as_slice(),
    };
    if !supported(env, beats, hits) {
        return false;
    }
    let count = hits.len().div_ceil(2);
    if count < beats.len() {
        // The final hat has no following kick. Only discard its model slot
        // if that kick lies past EOF and the tail is below the onset floor.
        let (at, _, bpm) = beats[count];
        let bin = (env.sr4 as usize + 250) / 500;
        if at + period(sr, bpm) / 2 <= env.total + tolerance
            || env
                .all
                .rchunks_exact(bin)
                .take(20)
                .any(|b| b.iter().map(|&v| i32::from(v)).sum::<i32>() >= 160 * bin as i32)
        {
            return false;
        }
    }
    if cancelled() {
        return false;
    }
    // Commit only after validating every pair. Do not infer a downbeat from
    // spectral contrast or change the model's per-beat tempo.
    beats.truncate(count);
    for (beat, drum) in beats.iter_mut().zip(hits.iter().step_by(2)) {
        beat.0 = drum.frame;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::recover;
    use super::{attacks, supported, Beat, Uba};
    use crate::analysis::rb_beat1::test_signals::synth;
    use crate::analysis::rb_hp::{grid_from_list, grid_replays};

    // Inject a model clock 6 ms ahead of each hat. Use the same sample
    // sequence at both rates with corresponding tempo metadata.
    fn fixture(sr: u32, trailing_hat: bool) -> (Uba, Vec<Beat>, Vec<i32>) {
        const RATE: f64 = 44_100.0;
        let tempo = |t: f64| if t < 8.0 { 120.0 } else { 126.0 };
        let mut at = 0.37;
        let mut preceding = at - 30.0 / tempo(at);
        let mut beats = Vec::new();
        let mut kicks = Vec::new();
        let mut end = 0.0;
        for i in 0..40 {
            let period = 60.0 / tempo(at);
            let bpm = (tempo(at) * f64::from(sr) / RATE * 100.0).round() as i32;
            beats.push((((preceding - 0.006) * RATE) as i32, (i + 2) % 4 + 1, bpm));
            kicks.push((at * RATE) as i32);
            preceding = at + period * 0.5;
            end = at + period * if trailing_hat { 0.75 } else { 0.30 };
            at += period;
        }
        if trailing_hat {
            beats.push((((preceding - 0.006) * RATE) as i32, 3, beats[39].2));
        }
        let pcm = synth(end, &tempo, 17, None);
        (Uba::from_audio(sr, &pcm), beats, kicks)
    }

    #[test]
    fn auto_follows_kicks_across_a_tempo_step_and_replays_the_whole_grid() {
        for sr in [44_100, 48_000] {
            for trailing_hat in [false, true] {
                let (env, model, kicks) = fixture(sr, trailing_hat);
                let frames = env.total as usize;
                let mut actual = model.clone();
                assert!(!recover(&env, sr, &mut actual, frames, false, &|| false));
                assert_eq!(actual, model, "explicit Dynamic");
                assert!(recover(&env, sr, &mut actual, frames, true, &|| false));
                assert_eq!(actual.len(), kicks.len());
                for ((beat, old), kick) in actual.iter().zip(&model).zip(kicks) {
                    assert!((beat.0 - kick).abs() <= sr as i32 / 200);
                    assert!((old.0 - kick).abs() > sr as i32 / 20);
                    assert_eq!((beat.1, beat.2), (old.1, old.2));
                }
                let grid = grid_from_list(&actual, sr, frames);
                assert!(grid_replays(&grid, &actual, sr, frames));
            }
        }
    }

    #[test]
    fn conflicting_pairs_and_unaccented_bass_do_not_win() {
        let (mut env, beats, _) = fixture(44_100, false);
        let hits = attacks(&env, &|| false).unwrap();
        assert!(supported(&env, &beats, &hits));
        for case in 0..6 {
            let mut h = hits.clone();
            match case {
                0 => {
                    h.remove(24);
                }
                1 => h[25].bass = 0.8,
                2 => h[24].frame += env.sr4 / 8,
                3 => h[24].level = h[25].level,
                4 => h.iter_mut().step_by(2).for_each(|a| a.treble = 0.02),
                _ => h[24].bass = 0.1,
            }
            assert!(!supported(&env, &beats, &h), "conflict {case}");
        }
        // Retain the strong bass attack but sustain it into the next window.
        let at = hits[24].frame as usize / 4;
        let width = (env.sr4 as usize + 250) / 500 * 20;
        env.all[at + width..at + 2 * width].fill(25_000);
        assert!(!supported(&env, &beats, &hits));
    }

    #[test]
    fn cancellation_inconsistent_period_and_audible_cut_preserve_every_marker() {
        let (mut env, model, _) = fixture(44_100, true);
        let frames = env.total as usize;
        let mut actual = model.clone();
        let calls = std::cell::Cell::new(0);
        assert!(!recover(&env, 44_100, &mut actual, frames, true, &|| {
            calls.set(calls.get() + 1);
            calls.get() > 1
        }));
        assert_eq!(actual, model);
        let mut wrong = model.clone();
        wrong[10].2 = 9000;
        actual = wrong.clone();
        assert!(!recover(&env, 44_100, &mut actual, frames, true, &|| false));
        assert_eq!(actual, wrong);
        let n = env.all.len();
        env.all[n - 100..].fill(8000);
        actual = model.clone();
        assert!(!recover(&env, 44_100, &mut actual, frames, true, &|| false));
        assert_eq!(actual, model);
    }
}
