use super::super::{recover, Uba};
use super::*;

fn ordered(want: &[Beat], got: &[Beat], tolerance: i32) -> [usize; 4] {
    let (mut next, mut matched, mut bars) = (0, 0, 0);
    for &(at, number, _) in want {
        while next < got.len() && got[next].0 < at - tolerance {
            next += 1;
        }
        if next < got.len() && got[next].0 <= at + tolerance {
            matched += 1;
            bars += usize::from(got[next].1 != number);
            next += 1;
        }
    }
    [matched, got.len() - matched, want.len() - matched, bars]
}

// No labels are assumed for recordings. A correction requires one or
// two isolated breaks. Rule out even that necessary condition across
// every accepted centi-BPM, independently of the model's bar choice.
#[test]
#[ignore = "requires a directory of comparison recordings"]
fn recorded_controls_have_no_rescue_clock() {
    let path = std::env::var_os("RECORDBOX_PHASE_CONTROLS").unwrap();
    let mut checked = 0;
    for entry in std::fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let audio = crate::audio::decode_prefix(path.to_str().unwrap(), 180).unwrap();
        assert!(matches!(audio.sr, 44100 | 48000));
        let env = Uba::from_audio(audio.sr, &audio.samples);
        let hits = super::super::attacks(&env, &|| false).unwrap();
        let rate = f64::from(audio.sr);
        let candidates = (6000..=20000)
            .filter(|&bpm| {
                hits.len() >= 2 * SUPPORT
                    && sections(&hits, 6000.0 * rate / f64::from(bpm), rate * 0.006).is_some()
            })
            .count();
        checked += 1;
        println!(
            "Recording {checked}, {} frames, {} attacks, {candidates} candidate clocks",
            env.total,
            hits.len()
        );
        assert_eq!(candidates, 0);
    }
    assert!(checked >= 2);
}

// Generate audio independently of the candidate clock. Every fourth hit
// has an accent. Changing model timing never changes the PCM or the labels.
#[test]
fn issue_251_ordered_recovery_and_grid_replay() {
    for sr in [44_100, 48_000] {
        let rate = f64::from(sr);
        for (tempo, estimate, cut, n, jump, restore) in [
            (10735, 10735, 57, 114, 1.0 / 3.0, 114),
            (10735, 10735, 57, 114, -1.0 / 3.0, 114),
            (13860, 13872, 71, 147, 0.5, 147),
            (13860, 13872, 71, 147, -0.5, 147),
            (11983, 11983, 41, 125, 0.25, 83),
            (15107, 15120, 50, 151, -0.36, 102),
        ] {
            let period = rate * 6000.0 / f64::from(tempo);
            let modeled = rate * 6000.0 / f64::from(estimate);
            let offset = if tempo == 10735 {
                0.259 * rate
            } else {
                0.38 * period
            };
            let offbeat = if tempo == estimate { 0.5 * period } else { 0.0 };
            let original: Vec<Beat> = (0..n)
                .map(|i| {
                    (
                        (offset + offbeat + i as f64 * modeled).round() as i32,
                        1 + (i % 4) as i32,
                        estimate,
                    )
                })
                .collect();
            for shift in [0.0, jump] {
                let want: Vec<Beat> = (0..n)
                    .map(|i| {
                        let jitter = if tempo == estimate {
                            0.0
                        } else {
                            ((i * 29 + 7) % 11) as f64 * 0.00025 - 0.00125
                        };
                        let delta = if (cut..restore).contains(&i) {
                            shift
                        } else {
                            0.0
                        };
                        let frame = offset + period * (i as f64 + delta) + rate * jitter;
                        (frame.round() as i32, 1 + (i % 4) as i32, tempo)
                    })
                    .collect();
                let frames = want.last().unwrap().0 as usize + (0.94 * period) as usize;
                let mut pcm = vec![0i16; frames * 2];
                for &(at, bar, _) in &want {
                    for (j, pair) in pcm[2 * at as usize..]
                        .chunks_exact_mut(2)
                        .take(sr as usize / 24)
                        .enumerate()
                    {
                        let t = j as f64 / rate;
                        let x = if tempo == 10735 {
                            // A repeatable, bright brush transient.
                            (j as u32).wrapping_mul(2_654_435_761) as i32 as f64 / i32::MAX as f64
                        } else {
                            (std::f64::consts::TAU * 96.0 * t).sin()
                        };
                        pair.fill(
                            (x * (-55.0 * t).exp() * if bar == 1 { 20_000.0 } else { 12_000.0 })
                                as i16,
                        );
                    }
                }
                let env = Uba::new(sr, &pcm);
                let mut got = original.clone();
                let changed = recover(&env, sr as u32, &mut got, frames, true, &|| false);
                if tempo == 10735 {
                    let mut dynamic = original.clone();
                    assert!(!recover(
                        &env,
                        sr as u32,
                        &mut dynamic,
                        frames,
                        false,
                        &|| false
                    ));
                    assert_eq!(dynamic, original);
                }
                if shift == 0.0 {
                    assert!(
                        !changed && got == original,
                        "unchanged control {tempo} at {sr}"
                    );
                    continue;
                }
                assert!(changed, "{tempo} {shift} at {sr}");
                let prefix = got[..cut]
                    .iter()
                    .zip(&original[..cut])
                    .filter(|(a, b)| a == b)
                    .count();
                let restored = got[restore..]
                    .iter()
                    .zip(&original[restore..])
                    .filter(|(a, b)| a == b)
                    .count();
                assert!(got
                    .iter()
                    .zip(&original)
                    .all(|(a, b)| a.1 == b.1 && a.2 == b.2));
                for ms in [5, 50] {
                    let before = ordered(&want, &original, ms * sr / 1000);
                    let after = ordered(&want, &got, ms * sr / 1000);
                    println!("{sr} Hz {tempo} jump {shift:.4} at {ms} ms [matches, extra, missed, bar errors] {before:?} -> {after:?}, exact prefix {prefix}/{cut}, exact return {restored}/{}", n-restore);
                    assert_eq!(after, [n, 0, 0, 0]);
                }
                let grid = super::super::super::grid_from_list(&got, sr as u32, frames);
                assert!(super::super::super::grid_replays(
                    &grid, &got, sr as u32, frames
                ));
            }
        }
    }
}

#[test]
fn issue_251_abstains_on_subdivisions_fills_ties_and_tempo_changes() {
    let sr = 48_000;
    let mut hits: Vec<_> = (0..96)
        .map(|i| Attack {
            frame: 6000 + i * 24000 + if (32..64).contains(&i) { 8000 } else { 0 },
            level: if i % 4 == 0 { 1.4 } else { 1.0 },
            bass: 0.4,
            treble: 0.2,
        })
        .collect();
    let beats: Vec<Beat> = (0..96)
        .map(|i| (18000 + i * 24000, 1 + i % 4, 12000))
        .collect();
    let fit = |h: &[Attack]| positions(h, &beats, sr, 24000.0, 96 * 24000);
    assert!(fit(&hits).is_some());
    // Reversing just one accent still leaves a convincing section mean.
    for first in [4usize, 36, 68] {
        let mut h = hits.clone();
        h[first].level = 1.0;
        h[first + 1].level = 1.4;
        assert!(fit(&h).is_none(), "contradictory bar at hit {first}");
    }
    for case in 0..8 {
        let mut h = hits.clone();
        match case {
            0 => {
                h.remove(46);
            }
            1 => {
                let mut offbeat = h[10];
                offbeat.frame += 12000;
                offbeat.bass = 0.9;
                h.insert(11, offbeat);
            }
            2 => {
                for x in &mut h[38..64] {
                    x.frame -= 8000;
                }
            }
            3 => {
                for (i, x) in h[32..].iter_mut().enumerate() {
                    x.frame += i as i32 * 100;
                }
            }
            4 => {
                for x in &mut h {
                    x.level = 1.0;
                }
            }
            5 => {
                for x in &mut h[32..64] {
                    x.bass = 0.8;
                }
            }
            6 => {
                for x in &mut h[64..] {
                    x.frame -= 4000;
                }
            }
            _ => {
                h[53].frame += 12000;
            }
        }
        assert!(fit(&h).is_none(), "unsafe correction for control {case}");
    }
    // No isolated interval change. A consistent offbeat alone isn't an edit.
    for h in &mut hits[32..64] {
        h.frame -= 8000;
    }
    assert!(fit(&hits).is_none());
}
