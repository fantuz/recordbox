//! Four-beat accent review for the current grid (A). A recurring bass accent
//! is a listening cue. It cannot establish the intended musical downbeat.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Review {
    /// Current grid label (1..=4) of the recurring accent, or zero to abstain.
    pub beat: u8,
    /// Number of complete four-beat groups supporting that label.
    pub support: u8,
    /// Complete groups examined, including those with no clear accent.
    pub cycles: u8,
    /// Strong bass attacks for current labels 1–4, each out of four groups.
    /// All zeros when the pattern is unclear. No bar position is preferred.
    pub counts: [u8; 4],
}

#[derive(Clone, Copy, Default)]
struct Hit {
    accent: f64,
    bass: f64,
    full: f64,
}

// Use the panel's 64 two-millisecond bins. The -32..+48 ms body allows
// small timing differences. Compare low-frequency and full-band onsets.
fn hit(pcm: &[f32], channels: usize) -> Option<Hit> {
    let width = pcm.len() / 64 / channels;
    let mut low = [0.0; 64];
    let mut full = [[0.; 2]; 2];
    for (i, block) in pcm.chunks_exact(width * channels).enumerate() {
        let acc = &mut full[usize::from(i >= 16)];
        for &sample in block.iter().step_by(channels) {
            if !sample.is_finite() {
                return None;
            }
            let value = f64::from(sample);
            low[i] += value;
            if i < 56 {
                acc[0] += value;
                acc[1] += value * value;
            }
        }
        low[i] /= width as f64;
    }
    let power = |v: &[f64]| {
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / v.len() as f64
    };
    let broad = |[sum, squared]: [f64; 2], n: usize| {
        let count = (n * width) as f64;
        let mean = sum / count;
        (squared / count - mean * mean).max(0.)
    };
    let rise = |before: f64, after: f64| {
        if after > 1e-6 && after > 2. * before {
            after - before
        } else {
            0.
        }
    };
    let after = power(&low[16..56]);
    let total = broad(full[1], 40);
    // The accent test follows phase_bars.py more strictly. Compare power
    // before and after -8 ms, requiring twice the amplitude of the lead-in.
    let lead = power(&low[..28]);
    let onset = power(&low[28..]);
    Some(Hit {
        accent: if onset >= 1e-8 && onset >= 4. * lead {
            onset - lead
        } else {
            0.
        },
        bass: if after > 0.2 * total {
            rise(power(&low[..16]), after)
        } else {
            0.
        },
        full: rise(broad(full[0], 16), total),
    })
}

fn evaluate(
    times: &[f64],
    labels: &[u8],
    rate: usize,
    mut read: impl FnMut(usize, f64, usize) -> Option<Hit>,
) -> Option<Review> {
    if !(8000..=192000).contains(&rate)
        || !(13..=17).contains(&times.len())
        || labels.len() != times.len()
        || !(1..=4).contains(&labels[0])
        || times[0] < 0.0
    {
        return None;
    }
    // Respect explicit resets and never vote across a missing marker.
    let mut previous = times[1] - times[0];
    for (i, pair) in times.windows(2).enumerate() {
        let dt = pair[1] - pair[0];
        if !(0.25..=1.10).contains(&dt)
            || dt.max(previous) > 1.25 * dt.min(previous)
            || labels[i + 1] != labels[i] % 4 + 1
        {
            return None;
        }
        previous = dt;
    }

    let radius = 32 * ((rate + 250) / 500);
    let cycles = (times.len() - 1) / 4;
    let mut votes = [0u8; 4];
    let mut counts = [0u8; 4];
    let mut audible = 0;
    let mut competing = 0;
    for group in 0..cycles {
        let mut pulses = [Hit::default(); 4];
        let mut rival = 0f64;
        let mut contested = false;
        for (slot, hit) in pulses.iter_mut().enumerate() {
            let i = 4 * group + slot;
            *hit = read(2 * i, times[i], radius)?;
            let midpoint = times[i] + (times[i + 1] - times[i]) * 0.5;
            let off = read(2 * i + 1, midpoint, radius)?;
            rival = rival.max(off.bass);
            contested |= off.accent >= hit.accent;
        }
        // A distinct accent requires four audible attacks and no competing
        // midpoint. Square amplitude ratios when comparing power.
        let mut ranked = pulses.map(|x| x.accent);
        ranked.sort_unstable_by(f64::total_cmp);
        let [weakest, _, second, peak] = ranked;
        if !contested && weakest > 0.04 * peak && peak >= 1.44 * second {
            let slot = pulses.iter().position(|x| x.accent == peak)?;
            votes[(labels[4 * group + slot] - 1) as usize] += 1;
        }
        // Independently count bass attacks at or above half the strongest
        // amplitude. Require broadband context and check midpoint rivals.
        let strongest = pulses.iter().map(|x| x.bass).fold(0f64, f64::max);
        audible += usize::from(pulses.iter().filter(|x| x.full > 0.04 * strongest).count() >= 3);
        competing += usize::from(1.44 * rival >= strongest);
        for (slot, hit) in pulses.iter().enumerate() {
            if hit.bass > 0. && hit.bass >= 0.25 * strongest {
                counts[(labels[4 * group + slot] - 1) as usize] += 1;
            }
        }
    }
    // Require three agreeing groups out of three or four. A fourth may
    // abstain, but a directly conflicting vote suppresses the suggestion.
    let mut review = Review {
        cycles: cycles as u8,
        ..Review::default()
    };
    if votes.iter().filter(|&&count| count > 0).count() == 1 {
        if let Some(index) = votes.iter().position(|&count| count >= 3) {
            review.beat = index as u8 + 1;
            review.support = votes[index];
        }
    }
    // Show only reliably nonuniform activity, never a tied 2/4 count.
    if cycles == 4
        && audible >= 3
        && competing <= 1
        && !counts.contains(&2)
        && counts.iter().any(|&n| n >= 3)
        && counts.iter().any(|&n| n < 3)
    {
        review.counts = counts;
    }
    Some(review)
}

/// Seconds and current beat labels, one of each per marker including the
/// closing marker. Read channel zero of interleaved mono or stereo PCM.
#[cfg(not(target_arch = "wasm32"))]
pub fn compare(
    times: &[f64],
    labels: &[u8],
    samples: &[f32],
    rate: usize,
    channels: usize,
) -> Review {
    if !(1..=2).contains(&channels) || !samples.chunks_exact(channels).remainder().is_empty() {
        return Review::default();
    }
    evaluate(times, labels, rate, |_, time, radius| {
        let center = (time * rate as f64 + 0.5) as usize;
        let start = center.checked_sub(radius)?;
        let end = center.checked_add(radius)?;
        if end > samples.len() / channels {
            return None;
        }
        hit(&samples[start * channels..end * channels], channels)
    })
    .unwrap_or_default()
}

/// Studio's packed, alternating A/midpoint mono snippets, each 64 bins long.
#[cfg(any(target_arch = "wasm32", test))]
pub fn packed(times: &[f64], labels: &[u8], pcm: &[f32], rate: usize) -> Review {
    evaluate(times, labels, rate, |slot, _, radius| {
        let size = 2 * radius;
        hit(pcm.get(slot * size..(slot + 1) * size)?, 1)
    })
    .unwrap_or_default()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    const RATE: usize = 8000;
    const PATTERN: [f32; 4] = [0.77, 0.55, 0.55, 0.55];
    const LABELS: [u8; 17] = [1, 2, 3, 4, 1, 2, 3, 4, 1, 2, 3, 4, 1, 2, 3, 4, 1];

    fn grid() -> [f64; 17] {
        core::array::from_fn(|i| 0.25 + 0.5 * i as f64)
    }

    fn render(rate: usize, gains: impl Fn(usize) -> [f32; 2]) -> Vec<f32> {
        let mut pcm = vec![0.0; rate * 9];
        for i in 0..16 {
            for (side, gain) in gains(i).into_iter().enumerate() {
                let at = (1 + 2 * i + side) * rate / 4;
                for j in 0..rate / 12 {
                    let t = j as f32 / rate as f32;
                    let phase = 62.0 * t + 2.0 * (1.0 - (-45.0 * t).exp());
                    pcm[at + j] = gain * (core::f32::consts::TAU * phase).sin() * (-29.0 * t).exp();
                }
            }
        }
        pcm
    }

    fn pack(rate: usize, pcm: &[f32]) -> Vec<f32> {
        let radius = 32 * ((rate + 250) / 500);
        let mut packed = Vec::new();
        for slot in 1..=32 {
            let at = slot * rate / 4;
            packed.extend_from_slice(&pcm[at - radius..at + radius]);
        }
        packed
    }

    #[test]
    fn labels_follow_rotations_in_native_and_packed_windows() {
        for rate in [8000, 24000, 44100, 48000, 192000] {
            let pcm = render(rate, |i| [PATTERN[i % 4], 0.1]);
            let snippets = pack(rate, &pcm);
            let stereo: Vec<_> = pcm.iter().flat_map(|&x| [x, -x]).collect();
            for beat in 1..=4 {
                let labels = LABELS.map(|n| (n + beat - 2) % 4 + 1);
                let expected = Review {
                    beat,
                    support: 4,
                    cycles: 4,
                    counts: [0; 4],
                };
                assert_eq!(compare(&grid(), &labels, &stereo, rate, 2), expected);
                assert_eq!(packed(&grid(), &labels, &snippets, rate), expected);
            }
        }
    }

    #[test]
    fn abstains_on_weak_or_competing_patterns() {
        for pattern in [
            [0.; 4],
            [0.55; 4],
            [0.55, 0.8, 0.55, 0.8],
            [0.8, 0.55, 0.8, 0.55],
            [0.6, 0.55, 0.55, 0.55],
            [0.8, 0., 0., 0.],
            [1e-6, 5e-7, 5e-7, 5e-7],
        ] {
            let pcm = render(RATE, |i| [pattern[i % 4], 0.]);
            assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).beat, 0);
        }
        for pcm in [
            render(RATE, |i| [0., PATTERN[i % 4]]),
            render(RATE, |i| {
                [PATTERN[i % 4], if i % 4 == 2 { 0.85 } else { 0. }]
            }),
            render(RATE, |i| [if i == 1 { 0.8 } else { 0.55 }, 0.]),
            vec![0.3; RATE * 9],
        ] {
            assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).beat, 0);
        }
    }

    #[test]
    fn needs_three_groups_and_no_contradiction() {
        for groups in [2, 3] {
            let pcm = render(RATE, |i| {
                [
                    if i < groups * 4 {
                        PATTERN[(i + 2) % 4]
                    } else {
                        0.55
                    },
                    0.,
                ]
            });
            let vote = compare(&grid(), &LABELS, &pcm, RATE, 1);
            if groups == 2 {
                assert_eq!(vote.beat, 0);
            } else {
                assert_eq!(
                    vote,
                    Review {
                        beat: 3,
                        support: 3,
                        cycles: 4,
                        counts: [0; 4]
                    }
                );
                let short = compare(&grid()[..13], &LABELS[..13], &pcm, RATE, 1);
                assert_eq!(short, Review { cycles: 3, ..vote });
            }
        }
        let pcm = render(RATE, |i| {
            [PATTERN[if i >= 12 { (i + 1) % 4 } else { i % 4 }], 0.]
        });
        assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).beat, 0);
    }

    #[test]
    fn respects_resets_gaps_and_missing_labels() {
        let pcm = render(RATE, |i| [PATTERN[i % 4], 0.]);
        for n in [0, 1, 12] {
            assert_eq!(
                compare(&grid()[..n], &LABELS[..n], &pcm, RATE, 1),
                Review::default()
            );
        }
        assert_eq!(
            compare(&grid(), &LABELS[..16], &pcm, RATE, 1),
            Review::default()
        );
        for (index, value) in [(0, 0), (5, 1), (16, 4), (0, 5)] {
            let mut labels = LABELS;
            labels[index] = value;
            assert_eq!(compare(&grid(), &labels, &pcm, RATE, 1), Review::default());
        }
        for value in [f64::NAN, f64::INFINITY, 7.75, 7.5, 8.75] {
            let mut times = grid();
            times[16] = value;
            assert_eq!(compare(&times, &LABELS, &pcm, RATE, 1), Review::default());
        }
    }

    #[test]
    fn corrupt_or_missing_audio_cannot_create_a_vote() {
        let mut pcm = render(RATE, |i| [PATTERN[i % 4], 0.]);
        for (rate, channels) in [(0, 1), (usize::MAX, 1), (RATE, 0), (RATE, 3)] {
            assert_eq!(
                compare(&grid(), &LABELS, &pcm, rate, channels),
                Review::default()
            );
        }
        assert_eq!(
            compare(&grid(), &LABELS, &pcm[..RATE * 8], RATE, 1),
            Review::default()
        );
        let mut snippets = pack(RATE, &pcm);
        assert_eq!(
            packed(&grid(), &LABELS, &snippets[1..], RATE),
            Review::default()
        );
        pcm[RATE / 4] = f32::NAN;
        snippets[1024] = f32::INFINITY;
        assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1), Review::default());
        assert_eq!(packed(&grid(), &LABELS, &snippets, RATE), Review::default());
    }

    const SPARSE: [f32; 4] = [0.77, 0., 0.55, 0.55];
    #[test]
    fn counts_follow_labels_for_native_and_packed() {
        for rate in [8000, 44100, 48000, 192000] {
            let pcm = render(rate, |i| [SPARSE[i % 4], 0.0]);
            let snippets = pack(rate, &pcm);
            let stereo: Vec<_> = pcm.iter().flat_map(|&x| [x, -x]).collect();
            let mut expected = [4, 0, 4, 4];
            for offset in 0..4 {
                let labels = LABELS.map(|n| (n - 1 + offset) % 4 + 1);
                assert_eq!(compare(&grid(), &labels, &stereo, rate, 2).counts, expected);
                assert_eq!(packed(&grid(), &labels, &snippets, rate).counts, expected);
                expected.rotate_right(1);
            }
        }
    }

    #[test]
    fn no_profile_on_uniform_sparse_syncopated_or_switching_pulses() {
        for pattern in [
            [0.; 4],
            [0.5; 4],
            [0.55, 0.8, 0.55, 0.8],
            [0.8, 0.55, 0.8, 0.55],
            [0., 0.8, 0., 0.8],
            [0.8, 0., 0., 0.],
            [0.77, 0.55, 0.55, 0.55],
        ] {
            let pcm = render(RATE, |i| [pattern[i % 4], 0.]);
            assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).counts, [0; 4]);
        }
        for pcm in [
            render(RATE, |i| [SPARSE[i % 4], 0.9]),
            render(RATE, |i| {
                [
                    if i >= 8 {
                        SPARSE[(i + 1) % 4]
                    } else {
                        SPARSE[i % 4]
                    },
                    0.,
                ]
            }),
            render(RATE, |i| [0., SPARSE[i % 4]]),
            vec![0.3; RATE * 9],
        ] {
            assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).counts, [0; 4]);
        }
    }

    #[test]
    fn counts_include_a_single_irregular_group_without_filling_missing_hits() {
        let pcm = render(RATE, |i| {
            [
                if i >= 12 {
                    SPARSE[(i + 1) % 4]
                } else {
                    SPARSE[i % 4]
                },
                0.,
            ]
        });
        assert_eq!(
            compare(&grid(), &LABELS, &pcm, RATE, 1).counts,
            [3, 1, 4, 4]
        );
    }

    #[test]
    fn incomplete_audio_and_bad_numbering_hide_counts() {
        let mut pcm = render(RATE, |i| [SPARSE[i % 4], 0.]);
        let mut snippets = pack(RATE, &pcm);
        snippets[17] = f32::NAN;
        assert_eq!(packed(&grid(), &LABELS, &snippets, RATE).counts, [0; 4]);
        assert_eq!(
            packed(&grid(), &LABELS, &snippets[1..], RATE).counts,
            [0; 4]
        );
        let mut labels = LABELS;
        labels[4] = 4;
        let mut times = grid();
        times[16] += 0.5;
        assert_eq!(compare(&times, &LABELS, &pcm, RATE, 1).counts, [0; 4]);
        assert_eq!(compare(&grid(), &labels, &pcm, RATE, 1).counts, [0; 4]);
        assert_eq!(
            compare(&grid(), &LABELS[..16], &pcm, RATE, 1).counts,
            [0; 4]
        );
        assert_eq!(
            compare(&grid(), &LABELS, &pcm[..8 * RATE], RATE, 1).counts,
            [0; 4]
        );
        assert_eq!(compare(&grid(), &LABELS, &pcm, 0, 1).counts, [0; 4]);
        assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 0).counts, [0; 4]);
        pcm[RATE / 4] = f32::INFINITY;
        assert_eq!(compare(&grid(), &LABELS, &pcm, RATE, 1).counts, [0; 4]);
    }
}
