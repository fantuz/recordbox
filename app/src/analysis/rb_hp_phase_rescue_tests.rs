use super::super::{recover, Uba};
use super::*;

fn accented(i: usize, frame: i32) -> Attack {
    Attack {
        frame,
        level: if i % 4 == 0 { 1.4 } else { 1.0 },
        bass: 0.4,
        treble: 0.2,
    }
}

#[test]
fn issue_251_distinguishes_common_timing_error_from_a_small_tempo_edit() {
    for sr in [44_100, 48_000] {
        let period = sr as i32 / 2;
        let step = f64::from(period);
        let tolerance = 0.006 * f64::from(sr);
        let cut = 32;
        let n = 128;
        let frames = n * period as usize;
        let beats: Vec<Beat> = (0..n)
            .map(|i| (period / 4 + period * i as i32, 1 + (i % 4) as i32, 12000))
            .collect();
        // A small common slope error accumulates over the whole recording.
        // Markers in the already accurate prefix should remain bit-identical.
        let hits: Vec<_> = beats
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let jump = if i < cut { 0 } else { period / 3 };
                accented(i, b.0 - 100 + 8 * i as i32 + jump)
            })
            .collect();
        let corrected = positions(&hits, &beats, sr, step, frames).unwrap();
        for (i, &frame) in corrected.iter().enumerate() {
            assert_eq!(frame, if i < cut { beats[i].0 } else { hits[i].frame });
        }

        // A change of at most 0.0625% passes the per-beat slope guard. Across
        // 96 hits the periods diverge by almost 30 ms. Both free fits are
        // exact, and a pooled fit alone would still pass the short prefix.
        let mut mixed = hits.clone();
        for (i, h) in mixed[cut..].iter_mut().enumerate() {
            h.frame += i as i32 * (period / 1600);
        }
        let a = Clock::fit(&mixed[..cut], 0, tolerance).unwrap();
        let b = Clock::fit(&mixed[cut..], cut, tolerance).unwrap();
        assert!((a.step - b.step).abs() < step * 0.0007);
        assert!(positions(&mixed, &beats, sr, step, frames).is_none());

        // A much smaller slope difference is consistent with onset noise.
        // Both sections must now use the same weighted least-squares period.
        let mut noisy = hits.clone();
        for (i, h) in noisy[..cut].iter_mut().enumerate() {
            h.frame += i as i32 * 3;
        }
        let offbeat: Vec<Beat> = beats
            .iter()
            .map(|&(f, bar, bpm)| (f + period / 2, bar, bpm))
            .collect();
        let fitted = positions(&noisy, &offbeat, sr, step, frames).unwrap();
        let weight = |len: usize| (len * (len * len - 1)) as f64;
        let expected = step + 8.0 + 3.0 * weight(cut) / (weight(cut) + weight(n - cut));
        for section in [&fitted[..cut], &fitted[cut..]] {
            let span = f64::from(section[section.len() - 1] - section[0]);
            assert!((span - (section.len() - 1) as f64 * expected).abs() <= 1.0);
        }
    }
}

#[test]
fn issue_251_requires_every_hit_to_fit_the_shared_period() {
    let beats: Vec<Beat> = (0..96)
        .map(|i| (18000 + 24000 * i, 1 + i % 4, 12000))
        .collect();
    let hits: Vec<_> = (0..96)
        .map(|i| {
            let delta = match i {
                0 | 47 => 264,
                48.. => 8000 + (i - 48) * 8,
                _ => 0,
            };
            accented(i as usize, 6000 + 24000 * i + delta)
        })
        .collect();
    // Neither free fit nor the cumulative drift bound catches the noisy
    // endpoints. The first hit falls outside 6 ms on the common slope.
    assert!(Clock::fit(&hits[..48], 0, 288.0).is_some());
    assert!(Clock::fit(&hits[48..], 48, 288.0).is_some());
    assert!(positions(&hits, &beats, 48_000, 24000.0, 96 * 24000).is_none());
}

#[test]
fn issue_251_half_beat_jump_requires_no_supported_competitor() {
    let step = 24000.0;
    let cut = 16;
    let clocks = [
        Clock {
            start: 0,
            origin: 6000.0,
            step,
        },
        Clock {
            start: cut,
            origin: 18000.0 + cut as f64 * step,
            step,
        },
    ];
    let hits: Vec<_> = (0..32)
        .map(|i| {
            let clock = &clocks[usize::from(i >= cut)];
            accented(i, clock.at(i) as i32)
        })
        .collect();
    assert!(unambiguous_edit(&hits, &clocks, step, 288.0));
    // The estimate already matches the second section within 1.5 ms.
    // Retain those markers exactly, even though a refit could move them.
    let beats: Vec<Beat> = (0..32)
        .map(|i| (clocks[1].at(i) as i32 + 72, 1 + (i % 4) as i32, 12000))
        .collect();
    let repaired = positions(&hits, &beats, 48_000, step, 32 * 24000).unwrap();
    for (i, &frame) in repaired.iter().enumerate() {
        assert_eq!(frame, if i < cut { hits[i].frame } else { beats[i].0 });
    }
    for (clock, start) in [(&clocks[0], cut), (&clocks[1], cut - SUPPORT)] {
        let mut competing = hits.clone();
        // Include ±1 ms jitter on the independent pulse. Exercise the
        // actual comparison separately from the marker-count guard.
        for i in start..start + SUPPORT {
            competing.push(accented(
                i,
                clock.at(i) as i32 + if i % 2 == 0 { 48 } else { -48 },
            ));
        }
        competing.sort_by_key(|h| h.frame);
        assert!(!unambiguous_edit(&competing, &clocks, step, 288.0));
    }
}

// The exact rounded marker intervals seen in the independent CPU probe.
// Its 138.86 BPM label is valid, but the last marker is over 2 ms away
// from an extrapolation at that rounded rate. Audio hits come from a
// different clock. The detector gets neither the edit index nor the bar.
#[test]
fn issue_251_rounded_model_drift_requires_a_unanimous_accent_and_a_real_crossing() {
    let frames = 64 * 48_000;
    let period = 48_000.0 * 60.0 / 138.60;
    let beats: Vec<Beat> = (0..148)
        .map(|i| {
            let pos = 12580 + 4 * (i as f64 * 762233.0 / 147.0).round() as i32;
            (pos, 1 + (i + 1) % 4, 13886)
        })
        .collect();
    let step = straight_period(&beats, 48_000).unwrap();
    assert!((step - 20741.034).abs() < 0.001);
    let mut bent = beats.clone();
    bent[23].0 += 12;
    assert!(straight_period(&bent, 48_000).is_none());
    for (shift, n) in [(-0.5, 148), (0.5, 147)] {
        let hits: Vec<_> = (0..n)
            .map(|i| {
                let t = i as f64 + if i < 71 { 0.0 } else { shift };
                let jitter = (i as i32 * 37 % 167) - 83;
                let mut hit = accented(i, 9888 + (period * t).round() as i32 + jitter);
                if i % 4 == 0 {
                    hit.level = 1.7;
                }
                hit
            })
            .collect();
        let run = |h: &[Attack]| long_drift(h, &beats, 48_000, step, frames);
        let actual = run(&hits).unwrap();
        assert_eq!(actual.len(), n);
        for (i, &(at, bar, tempo)) in actual.iter().enumerate() {
            assert!((at - hits[i].frame).abs() < 240);
            assert_eq!((bar, tempo), (1 + i as i32 % 4, 13886));
        }
        let grid = super::super::super::grid_from_list(&actual, 48_000, frames);
        assert!(super::super::super::grid_replays(
            &grid, &actual, 48_000, frames
        ));
        let mut tie = hits.clone();
        tie[80].level = 1.5;
        assert!(run(&tie).is_none());
        let mut missing = hits.clone();
        missing.remove(95);
        assert!(run(&missing).is_none());
        let mut parallel = hits.clone();
        for hit in &mut parallel {
            hit.frame += 1000;
        }
        assert!(run(&parallel).is_none());
        if shift > 0.0 {
            assert!(long_drift(&hits, &beats, 48_000, step, frames + 4800).is_none());
        }
    }
}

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

fn rendered_attacks(sr: i32, frames: usize, want: &[Beat], brush: bool) -> Uba {
    let rate = f64::from(sr);
    let mut pcm = vec![0i16; frames * 2];
    for &(at, bar, _) in want {
        for (j, pair) in pcm[2 * at as usize..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .take(sr as usize / 24)
            .enumerate()
        {
            let t = j as f64 / rate;
            let x = if brush {
                // A repeatable, bright brush transient.
                (j as u32).wrapping_mul(2_654_435_761) as i32 as f64 / i32::MAX as f64
            } else {
                (std::f64::consts::TAU * 96.0 * t).sin()
            };
            pair.fill((x * (-55.0 * t).exp() * if bar == 1 { 20_000.0 } else { 12_000.0 }) as i16);
        }
    }
    Uba::new(sr, &pcm)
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
                let env = rendered_attacks(sr, frames, &want, tempo == 10735);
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
        .map(|i| {
            accented(
                i as usize,
                6000 + i * 24000 + if (32..64).contains(&i) { 8000 } else { 0 },
            )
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

// Let the end of the 64-second performance determine both counts. The
// model starts half a beat late. Neither its beat count nor its tempo is
// available to the audio generator, and recovery sees no edit location.
#[test]
fn issue_251_an_advance_can_expose_one_more_complete_attack() {
    for sr in [44_100, 48_000] {
        let rate = f64::from(sr);
        let frames = sr as usize * 64;
        for (tempo, estimate, offset, cut, advance, jitter_step) in [
            (10735, 10735, 0.259, 57, 1.0 / 3.0, 0.0),
            (11983, 11983, 0.193, 41, 0.25, 0.0),
            (12726, 12720, 0.147, 49, 0.23, 0.00025),
            (13860, 13864, 0.206, 71, 0.36, 0.00025),
        ] {
            let period = 6000.0 / f64::from(tempo);
            let modeled = 6000.0 / f64::from(estimate);
            let original: Vec<Beat> = (0..)
                .map(|i| {
                    let time = offset + (i as f64 + 0.5) * modeled;
                    ((time * rate).round() as i32, 1 + i % 4, estimate)
                })
                .take_while(|b| b.0 < frames as i32)
                .collect();
            for shift in [0.0, advance] {
                let want: Vec<Beat> = (0..)
                    .map(|i| {
                        let jitter = f64::from((i * 29 + 7) % 11 - 5) * jitter_step;
                        let t = offset + period * (i as f64 - if i < cut { 0.0 } else { shift });
                        (((t + jitter) * rate).round() as i32, 1 + i % 4, tempo)
                    })
                    .take_while(|b| b.0 < frames as i32)
                    .collect();
                assert_eq!(want.len(), original.len() + 1);
                let env = rendered_attacks(sr, frames, &want, tempo == 10735);
                let mut got = original.clone();
                assert!(!recover(&env, sr as u32, &mut got, frames, false, &|| {
                    false
                }));
                assert_eq!(got, original);
                let changed = recover(&env, sr as u32, &mut got, frames, true, &|| false);
                if shift == 0.0 {
                    assert!(!changed);
                    assert_eq!(got, original);
                    continue;
                }
                for ms in [5, 50] {
                    let before = ordered(&want, &original, ms * sr / 1000);
                    let after = ordered(&want, &got, ms * sr / 1000);
                    let displaced = ordered(&want[cut as usize..], &got, ms * sr / 1000)[0];
                    println!("{sr} Hz {tempo} advance {advance:.4} at {ms} ms [matches, extra, missed, bar errors] {before:?} -> {after:?}, displaced {displaced}");
                    assert_eq!(before, [0, original.len(), want.len(), 0]);
                    assert_eq!(after, [want.len(), 0, 0, 0]);
                    assert_eq!(displaced, want.len() - cut as usize);
                }
                assert!(changed);
                assert!(got.iter().all(|b| b.2 == estimate));
                let grid = super::super::super::grid_from_list(&got, sr as u32, frames);
                assert!(super::super::super::grid_replays(
                    &grid, &got, sr as u32, frames
                ));
            }
        }
    }
}

#[test]
fn issue_251_an_extra_attack_cannot_override_a_competing_clock() {
    let beats: Vec<Beat> = (0..96)
        .map(|i| (18000 + 24000 * i, 1 + i % 4, 12000))
        .collect();
    let frames = 96 * 24000 + 6000;
    let pulse = |cut, advance| -> Vec<Attack> {
        (0..97)
            .map(|i| {
                let frame = 6000 + 24000 * i - if i >= cut { advance } else { 0 };
                let mut hit = accented(i as usize, frame);
                if i % 4 == 0 {
                    hit.level = 1.7;
                }
                hit
            })
            .collect()
    };
    let run = |hits: &[Attack]| offbeat_advance(hits, &beats, 48_000, 24000.0, frames);
    let hits = pulse(48, 6000);
    assert!(run(&hits).is_some());
    for (cut, advance) in [
        (35, 6000),
        (62, 6000), // one side lacks nine bars
        (48, 0),
        (48, -6000), // continuing pulse or reverse direction
        (48, 12000), // half-beat tie
        (48, 9600),  // a model marker still has support within 50 ms
    ] {
        assert!(run(&pulse(cut, advance)).is_none(), "{cut} {advance}");
    }
    // A real period change of less than 0.07% accumulates beyond the
    // timing uncertainty. Both section fits are exact in isolation.
    let mut mixed = hits.clone();
    for (i, h) in mixed[48..].iter_mut().enumerate() {
        h.frame += 14 * i as i32;
    }
    assert!(run(&mixed).is_none());
    // A tie in the opening, across the cut or at the last hit is enough.
    for i in [0, 48, 96] {
        let mut tie = hits.clone();
        tie[i].level = 1.5;
        assert!(run(&tie).is_none());
    }
    // A missing beat can cancel an extra subdivision in the count.
    let mut displaced = hits.clone();
    displaced.remove(54);
    displaced.insert(21, accented(21, hits[20].frame + 12000));
    assert!(run(&displaced).is_none());
    let mut competing = hits.clone();
    competing.extend((48..60).map(|i| accented(i, 6000 + 24000 * i as i32)));
    competing.sort_unstable_by_key(|h| h.frame);
    assert!(run(&competing).is_none());

    // Neither clock can run through a silent unresolved ending. The model
    // and candidate must both have their next beat beyond the audio.
    for end in [frames + 12000, frames + 18000] {
        assert!(offbeat_advance(&hits, &beats, 48_000, 24000.0, end).is_none());
    }
    let want: Vec<Beat> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| (h.frame, 1 + i as i32 % 4, 12000))
        .collect();
    let mut env = rendered_attacks(48000, frames, &want, false);
    let mut actual = beats.clone();
    assert!(recover(&env, 48000, &mut actual, frames, true, &|| false));
    for boundary in [0, env.all.len() - 1] {
        env.all[boundary] = 33;
        let mut actual = beats.clone();
        assert!(!recover(&env, 48000, &mut actual, frames, true, &|| false));
        assert_eq!(actual, beats);
        env.all[boundary] = 0;
    }
    let mut rotated: Vec<Beat> = beats
        .iter()
        .map(|&(at, bar, bpm)| (at, bar % 4 + 1, bpm))
        .collect();
    let original = rotated.clone();
    assert!(!recover(&env, 48000, &mut rotated, frames, true, &|| false));
    assert_eq!(rotated, original);
}

// Smoothing a jump can leave a short run of late markers on an advance
// and early markers on a delay. Keep even a contradictory bar phase and
// all close markers. The hit strength alone cannot establish beat one.
#[test]
fn issue_251_varying_auto_repairs_only_unsupported_markers_at_the_cut() {
    use super::super::onset::refine;
    use crate::analysis::rb_hp::{grid_from_list, grid_replays};

    for sr in [44_100, 48_000] {
        for sign in [-1, 1] {
            let frames = 60 * sr as usize;
            let want: Vec<Beat> = (0..120)
                .map(|i| {
                    let jump = if (40..80).contains(&i) {
                        sign * 3 * sr / 20
                    } else {
                        0
                    };
                    (sr / 5 + i * sr / 2 + jump, 1 + i % 4, 12000)
                })
                .collect();
            let mut env = rendered_attacks(sr, frames, &want, sign == -1);
            let model: Vec<Beat> = want
                .iter()
                .enumerate()
                .map(|(i, &(at, bar, bpm))| {
                    let error_ms = match i {
                        40 => -100 * sign,
                        41 => -60 * sign,
                        80 => 90 * sign,
                        81 => 40 * sign,
                        _ => -8,
                    };
                    let bpm = if (36..44).contains(&i) {
                        bpm - sign * 200
                    } else {
                        bpm
                    };
                    (at + error_ms * sr / 1000, bar % 4 + 1, bpm)
                })
                .collect();
            let mut got = model.clone();
            assert!(!recover(&env, sr as u32, &mut got, frames, false, &|| {
                false
            }));
            assert_eq!(got, model);
            assert!(!recover(&env, sr as u32, &mut got, frames, true, &|| false));
            assert!(!refine(&env, &mut got, &|| true));
            assert_eq!(got, model);
            for edge in [0, env.all.len() - 1] {
                env.all[edge] = 33;
                assert!(!refine(&env, &mut got, &|| false));
                assert_eq!(got, model);
                env.all[edge] = 0;
            }
            assert!(refine(&env, &mut got, &|| false), "{sr} sign {sign}");
            for (i, beat) in got.iter().enumerate() {
                if matches!(i, 40 | 41 | 80) {
                    assert!((beat.0 - want[i].0).abs() <= sr / 200);
                    assert_eq!((beat.1, beat.2), (model[i].1, model[i].2));
                } else {
                    assert_eq!(*beat, model[i]);
                }
            }
            let grid = grid_from_list(&got, sr as u32, frames);
            assert!(grid_replays(&grid, &got, sr as u32, frames));
        }
    }
}

#[test]
fn issue_251_smoothed_edit_abstains_on_conflicting_clocks_or_marker_evidence() {
    let hits: Vec<_> = (0..96)
        .map(|i| {
            let at = 12_000 + i as i32 * 24_000 - if i >= 48 { 8000 } else { 0 };
            let mut h = accented(i, at);
            if i % 4 == 0 {
                h.level = 1.75;
            }
            h
        })
        .collect();
    let model: Vec<Beat> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            (
                h.frame + if i == 48 { 4800 } else { 0 },
                1 + (i % 4) as i32,
                if i == 48 { 12_200 } else { 12_000 },
            )
        })
        .collect();
    let fit = |h: &[Attack], b: &[Beat]| smoothed_edit(h, b, 48_000, 96 * 24_000);
    let got = fit(&hits, &model).unwrap();
    assert_eq!(got[48].0, hits[48].frame);
    for case in 0..14 {
        let mut h = hits.clone();
        let mut b = model.clone();
        match case {
            0 => h[44].level = 1.0, // a single contradictory bar
            1 => h[70].bass = 0.9,
            2 => {
                h.remove(81);
            }
            3 => {
                h.insert(49, accented(49, h[48].frame + 12000));
            }
            4 => {
                for x in &mut h[48..] {
                    x.frame += 8000;
                }
            }
            5 => {
                for (i, x) in h[48..].iter_mut().enumerate() {
                    x.frame += i as i32 * 12;
                }
            }
            6 => b[48].0 = h[48].frame - 4800, // model disagrees on jump direction
            7 => b[48].0 = h[48].frame + 2400, // still supported within 50 ms
            8 => b[49].0 = h[49].frame + 5100, // farther from the pulse
            9 => b[50].0 += 3000,
            10 => b[3].0 -= 2700,
            11 => b[48].2 = 12000,
            12 => b[75].2 = 14000,
            _ => {
                for x in &mut h[48..] {
                    x.frame -= 4000;
                }
            } // ambiguous half beat
        }
        assert!(fit(&h, &b).is_none(), "control {case}");
    }
}
