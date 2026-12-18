//! Read-only local pulse rates. A vote describes attack recurrence over
//! two grid intervals. It cannot distinguish musical beats from subdivisions.

const LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    /// Median local grid rate, or zero when spacing is unusable.
    pub bpm: f64,
    pub half: usize,
    pub current: usize,
    pub double: usize,
    pub valid: usize,
    pub active: usize,
}

impl Summary {
    /// Coverage gate only. Conflicting evidence can still prevent a preference.
    pub fn confident(&self) -> bool {
        self.valid >= 4 && self.active >= 4
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn percent(&self, hits: usize) -> usize {
        (100 * hits + self.valid / 2) / self.valid.max(1)
    }

    /// 1 = half rate, 2 = current rate, 3 = double rate. Require the same
    /// pattern in every complete pair, counting quiet and conflicting pairs.
    /// Partial support remains visible but should not suggest a new rate.
    pub fn preferred(&self) -> Option<u8> {
        if !self.confident() {
            return None;
        }
        [self.half, self.current, self.double]
            .iter()
            .position(|&hits| hits == self.valid)
            .map(|i| i as u8 + 1)
    }
}

fn local_bpm(times: &[f64]) -> Option<f64> {
    if !(3..=LIMIT + 1).contains(&times.len()) || times[0] < 0.0 {
        return None;
    }
    let mut intervals = [0.0; LIMIT];
    let n = times.len() - 1;
    for (dt, pair) in intervals.iter_mut().zip(times.windows(2)) {
        *dt = pair[1] - pair[0];
        if !(0.25..=1.10).contains(dt) {
            return None;
        }
    }
    intervals[..n].sort_unstable_by(f64::total_cmp);
    let median = (intervals[(n - 1) / 2] + intervals[n / 2]) / 2.0;
    // A gap or a tempo change can manufacture a misleading median.
    // Withhold the hint if spacing varies by over an eighth of a period.
    if intervals[n - 1] - intervals[0] > median / 8.0 {
        return None;
    }
    Some(60.0 / median)
}

#[derive(Clone, Copy, Default)]
struct Hit {
    rise: f64,
    color: f64,
    tail: f64,
    peak: f64,
    bright: bool,
    body: bool,
}

fn variance(bins: &[f64]) -> f64 {
    let mean = bins.iter().sum::<f64>() / bins.len() as f64;
    bins.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / bins.len() as f64
}

// The same 128 ms snippets as the A/B phase comparison, averaged in 2 ms
// bins. A new low-frequency attack must rise above the previous sustain and
// carry a substantial share of the full-band energy (screen out hi-hats).
fn hit(pcm: &[f32], stride: usize) -> Option<Hit> {
    let width = pcm.len() / 64 / stride;
    let mut bins = [0.0; 64];
    let mut broad = [0.0; 16];
    let mut high = [0.0; 16];
    // First difference over approximately 1/8 ms at each native rate.
    let lag = ((width + 8) / 16) * stride;
    let mut power = 0.0;
    for (i, block) in pcm.chunks_exact(width * stride).enumerate() {
        let mut energy = 0.0;
        let mut noise = 0.0;
        let start = i * block.len();
        for j in (0..block.len()).step_by(stride) {
            let x = f64::from(block[j]);
            bins[i] += x;
            energy += x * x;
            let index = start + j;
            if index >= lag {
                let delta = x - f64::from(pcm[index - lag]);
                noise += delta * delta;
            }
        }
        if !energy.is_finite() {
            return None;
        }
        if (16..56).contains(&i) {
            power += energy;
        }
        bins[i] /= width as f64;
        broad[i / 4] += energy;
        high[i / 4] += noise;
    }
    // Drums with little bass can still produce a sharp broadband onset.
    // Compare the peak 16 ms difference energy to the preceding 32 ms.
    let peak = |p: &[f64]| p[4..15].windows(2).map(|w| w[0] + w[1]).fold(0.0, f64::max);
    let top = peak(&high);
    let level = peak(&broad);
    // Allow modest phase offsets. The outer bins measure preceding sustain
    // and how much of the hit is still audible 48–64 ms after the marker.
    let before = variance(&bins[..16]);
    let body = &bins[16..56];
    let after = variance(body);
    power /= (body.len() * width) as f64;
    let transient = Hit {
        bright: top > 1e-6 * 8.0 * width as f64
            && top > high[..4].iter().sum()
            && top >= 0.02 * level,
        peak: level,
        body: after > 1e-6 && after >= 0.05 * power,
        ..Hit::default()
    };
    if after <= 1e-6 || after <= 0.2 * power || after <= 2.0 * before {
        return Some(transient);
    }
    // Level-normalized first-difference energy compares spectral balance.
    let diff = body
        .windows(2)
        .map(|w| (w[1] - w[0]) * (w[1] - w[0]))
        .sum::<f64>();
    Some(Hit {
        rise: after - before,
        color: diff / (after * body.len() as f64),
        tail: variance(&bins[56..]) / after,
        ..transient
    })
}

#[derive(Default)]
struct Transients {
    peaks: [[f64; LIMIT]; 2],
    bodies: [usize; 2],
    half: [usize; 4],
    current: [usize; 2],
    double: usize,
}

impl Transients {
    fn record(&mut self, group: &[Hit; 4], pair: usize) {
        // A missing low attack needn't mean a missing beat. Only complete
        // four-onset pairs can support the faster reading on their own.
        self.double += usize::from(group.iter().all(|h| h.bright));
        for (j, h) in group.iter().enumerate() {
            self.peaks[j % 2][2 * pair + j / 2] = h.peak;
            if !h.bright {
                continue;
            }
            self.bodies[j % 2] += usize::from(h.body);
            // Slots 0/2 are markers and 1/3 are midpoints. Compare the
            // opposite beat separately from the other phase's total level.
            let opposite = group[j ^ 2];
            let other = group[j ^ 1].peak + group[j ^ 3].peak;
            // Two very unequal but audible attacks can be either accents
            // or separate beats. Do not let that pair vote for two rates.
            if j < 2
                && opposite.bright
                && h.peak.max(opposite.peak) < 8.0 * h.peak.min(opposite.peak)
                && h.peak + opposite.peak >= 4.0 * other
            {
                self.current[j] += 1;
            }
            if !opposite.bright
                && h.peak >= 1.2 * opposite.peak.max(group[j ^ 1].peak).max(group[j ^ 3].peak)
            {
                self.half[j] += 1;
            }
        }
    }

    // A repeated hat can fill every midpoint. Require comparable median
    // broadband levels plus lower frequencies in at least 1/4 of each
    // phase's slots before preferring the denser pulse.
    fn balanced(&mut self, pairs: usize) -> bool {
        if self.bodies.iter().any(|n| 2 * n < pairs) {
            return false;
        }
        let [a, b] = self.peaks.each_mut().map(|row| {
            row[..2 * pairs].sort_unstable_by(f64::total_cmp);
            row[pairs - 1] + row[pairs]
        });
        a.max(b) <= 4.0 * a.min(b)
    }
}

fn evaluate(times: &[f64], mut read: impl FnMut(usize, f64) -> Option<Hit>) -> Summary {
    let Some(bpm) = local_bpm(times) else {
        return Summary::default();
    };
    let mut result = Summary {
        bpm,
        ..Summary::default()
    };
    // Tally each alignment separately so scattered missing beats and changes
    // of phase can't be pooled into consistent evidence for a slower pulse.
    let mut half = [0; 4];
    let mut current = [0; 2];
    let mut all_bass = 0;
    let mut transients = Transients::default();
    'pairs: for i in (0..times.len() - 2).step_by(2) {
        let mut group = [Hit::default(); 4];
        for (j, hit) in group.iter_mut().enumerate() {
            let k = i + j / 2;
            let t = times[k] + (times[k + 1] - times[k]) * (j % 2) as f64 * 0.5;
            let Some(h) = read(2 * i + j, t) else {
                continue 'pairs;
            };
            *hit = h;
        }
        transients.record(&group, result.valid);
        result.valid += 1;
        let mut mask = 0_u8;
        for (j, hit) in group.iter().enumerate() {
            if hit.rise > 0.0 {
                mask |= 1 << j;
            }
        }
        result.active += usize::from(mask != 0 || group.iter().any(|h| h.bright));
        match mask {
            1 | 2 | 4 | 8 => half[mask.trailing_zeros() as usize] += 1,
            0b0101 => current[0] += 1,
            0b1010 => current[1] += 1,
            0b1111 => {
                all_bass += 1;
                // Four attacks may instead be a kick alternating with bass or
                // weak subdivisions. Require comparable strength and timbre.
                let similar = |get: fn(&Hit) -> f64, ratio: f64, tolerance: f64| {
                    let min = group.iter().map(get).fold(f64::INFINITY, f64::min);
                    group.iter().all(|hit| get(hit) <= ratio * min + tolerance)
                };
                if similar(|h| h.rise, 2.25, 0.0)
                    && similar(|h| h.color, 1.5, 0.0)
                    && similar(|h| h.tail, 1.0, 0.5)
                {
                    result.double += 1;
                }
            }
            _ => (),
        }
    }
    // Only suggest rates within the same supported 250–1100 ms range.
    let can_half = bpm >= 120.0 / 1.10;
    let can_double = bpm <= 120.0;
    result.half = if can_half {
        *half.iter().max().unwrap()
    } else {
        0
    };
    result.current = current[0].max(current[1]);
    if !can_double {
        result.double = 0;
    }
    if !result.confident() {
        return result;
    }
    // Keep the timbre check for consistently alternating low attacks.
    // When bass is sparse, repeated broadband onsets can disprove a slower
    // pattern before there is enough agreement for the faster one.
    if can_double
        && all_bass * 2 < result.valid
        && transients.double * 2 >= result.valid
        && transients.balanced(result.valid)
    {
        result.double = result.double.max(transients.double);
        result.half = 0;
        result.current = 0;
    } else if all_bass * 2 < result.valid
        && 4 * result.half.max(result.current).max(result.double) < 3 * result.valid
    {
        // Preserve an established bass pattern, even when it falls short
        // of the stricter threshold for displaying a preference.
        for phase in 0..2 {
            if 2 * transients.bodies[phase] < result.valid {
                continue;
            }
            let sparse = transients.half[phase].max(transients.half[phase + 2]);
            let regular = transients.current[phase];
            if can_half && sparse * 4 >= result.valid * 3 {
                result.half = sparse;
                result.current = 0;
                result.double = 0;
            } else if regular * 4 >= result.valid * 3 {
                result.current = regular;
                result.half = 0;
                result.double = 0;
            }
        }
    }
    result
}

#[cfg(not(target_arch = "wasm32"))]
pub fn compare(times: &[f64], samples: &[f32], rate: usize, channels: usize) -> Summary {
    if !(8000..=192000).contains(&rate) || !(1..=2).contains(&channels) {
        return Summary::default();
    }
    let r = 32 * ((rate + 250) / 500);
    evaluate(times, |_, t| {
        let at = (t * rate as f64 + 0.5) as usize;
        if at < r || at > (samples.len() / channels).saturating_sub(r) {
            return None;
        }
        hit(&samples[(at - r) * channels..(at + r) * channels], channels)
    })
}

/// Consecutive mono snippets at each marker and its following midpoint.
#[cfg(any(target_arch = "wasm32", test))]
pub fn packed(times: &[f64], pcm: &[f32], rate: usize) -> Summary {
    if !(8000..=192000).contains(&rate) {
        return Summary::default();
    }
    let size = 64 * ((rate + 250) / 500);
    evaluate(times, |i, _| hit(pcm.get(i * size..(i + 1) * size)?, 1))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn partial_support_is_visible_but_never_a_suggestion() {
        let mut s = Summary {
            half: 6,
            active: 8,
            valid: 8,
            ..Summary::default()
        };
        assert_eq!(s.percent(s.half), 75);
        assert_eq!(s.preferred(), None);
        s.half = 7;
        assert_eq!(s.preferred(), None);
        s.half = 8;
        assert_eq!(s.preferred(), Some(1));
    }

    #[test]
    fn strongly_accented_broadband_pairs_do_not_vote_twice() {
        let mut transients = Transients::default();
        let attack = |peak| Hit {
            peak,
            body: true,
            bright: true,
            ..Hit::default()
        };
        for pair in 0..8 {
            transients.record(
                &[attack(1.0), Hit::default(), attack(0.1), Hit::default()],
                pair,
            );
        }
        assert_eq!(transients.half, [0; 4]);
        assert_eq!(transients.current, [0; 2]);
    }

    fn times() -> Vec<f64> {
        (1..=17).map(|i| i as f64 * 0.5).collect()
    }

    // 32 slots, alternating marker and midpoint. Each slot supplies a
    // decaying sine with independent level and frequency.
    fn pattern(rate: usize, tone: impl Fn(usize) -> (f32, f32)) -> Vec<f32> {
        let mut pcm = vec![0.0; 9 * rate];
        for i in 0..32 {
            let start = (i + 2) * rate / 4;
            let (amplitude, hz) = tone(i);
            for j in 0..rate / 10 {
                let t = j as f32 / rate as f32;
                pcm[start + j] =
                    amplitude * (core::f32::consts::TAU * hz * t).sin() * (-22.0 * t).exp();
            }
        }
        pcm
    }

    #[test]
    fn broadband_onsets_resolve_missing_kicks_but_not_hats_alone() {
        let carrier = pattern(8000, |_| (0.55, 1000.0));
        let mixed = |mid: f32| {
            let low = pattern(8000, |i| (if i % 2 == 0 { 0.5 } else { mid }, 68.0));
            low.iter()
                .zip(&carrier)
                .map(|(x, y)| x + y)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            compare(&times(), &mixed(0.20), 8000, 1).preferred(),
            Some(3)
        );
        assert_eq!(compare(&times(), &mixed(0.0), 8000, 1).preferred(), Some(2));
        assert_eq!(compare(&times(), &carrier, 8000, 1).preferred(), None);
        let sparse = pattern(8000, |i| (if i % 4 == 0 { 0.55 } else { 0.0 }, 1000.0));
        let weak = pattern(8000, |i| (if i % 4 == 0 { 0.2 } else { 0.0 }, 68.0));
        let sparse: Vec<_> = sparse.iter().zip(weak).map(|(x, y)| x + y).collect();
        assert_eq!(compare(&times(), &sparse, 8000, 1).preferred(), Some(1));
    }

    #[test]
    fn competitors_outside_the_spacing_range_cannot_win() {
        let slow: Vec<_> = times().iter().map(|x| x * 1.5).collect();
        let sparse = pattern(12000, |i| (if i % 4 == 0 { 1.0 } else { 0.0 }, 70.0));
        let s = compare(&slow, &sparse, 8000, 1);
        assert_eq!((s.bpm, s.active, s.preferred()), (80.0, 8, None));
        let fast: Vec<_> = times().iter().map(|x| x * 0.75).collect();
        let dense = pattern(9000, |_| (1.0, 70.0));
        let s = compare(&fast, &dense, 12000, 1);
        assert_eq!((s.bpm, s.active, s.preferred()), (160.0, 8, None));
    }

    #[test]
    fn all_rates_and_alignments_agree_between_stereo_and_packed_pcm() {
        for rate in [8000, 44100, 48000] {
            for (spacing, code) in [(4, 1), (2, 2), (1, 3)] {
                for offset in 0..spacing {
                    let x = pattern(rate, |i| {
                        (if i % spacing == offset { 0.7 } else { 0.0 }, 68.0)
                    });
                    let stereo: Vec<_> = x.iter().flat_map(|&v| [v, -v]).collect();
                    let s = compare(&times(), &stereo, rate, 2);
                    assert_eq!(s.bpm, 120.0);
                    assert_eq!(s.valid, 8);
                    assert_eq!(s.preferred(), Some(code));
                    assert_eq!(s.percent(s.half + s.current + s.double), 100);
                    let r = 32 * ((rate + 250) / 500);
                    let mut pcm = Vec::new();
                    for i in 0..32 {
                        let at = (i + 2) * rate / 4;
                        pcm.extend_from_slice(&x[at - r..at + r]);
                    }
                    assert_eq!(packed(&times(), &pcm, rate), s);
                    pcm[2 * r] = f32::NAN;
                    let partial = packed(&times(), &pcm, rate);
                    assert_eq!(partial.valid, 7);
                    assert_eq!(partial.active, 7);
                    assert_eq!(partial.preferred(), Some(code));
                }
            }
        }
    }

    #[test]
    fn weak_subdivisions_and_competing_bass_do_not_imply_double_rate() {
        for (midpoint, expected) in [
            ((0.9, 3000.0), Some(2)), // bright offbeat
            ((0.12, 68.0), None),     // weak eighths
            ((0.65, 105.0), None),    // another bass note
            ((0.95, 80.0), None),     // louder offbeat bass
        ] {
            let x = pattern(8000, |i| if i % 2 == 0 { (0.55, 68.0) } else { midpoint });
            assert_eq!(compare(&times(), &x, 8000, 1).preferred(), expected);
        }
    }

    #[test]
    fn quiet_ties_and_changing_phase_are_not_consensus() {
        let x = pattern(8000, |i| {
            (if i % 4 == 2 * (i / 4 % 2) { 1.0 } else { 0.0 }, 65.0)
        });
        let s = compare(&times(), &x, 8000, 1);
        assert_eq!((s.valid, s.active, s.half), (8, 8, 4));
        assert_eq!(s.preferred(), None);
        let sparse = pattern(8000, |i| (if i < 12 { 1.0 } else { 0.0 }, 65.0));
        let s = compare(&times(), &sparse, 8000, 1);
        assert_eq!((s.valid, s.active, s.double), (8, 3, 3));
        assert!(!s.confident());
        let silence = compare(&times(), &vec![0.0; 9 * 8000], 8000, 1);
        assert_eq!((silence.valid, silence.active), (8, 0));
        assert_eq!(silence.preferred(), None);
    }

    #[test]
    fn gaps_steps_short_tracks_and_bad_input_withhold_the_hint() {
        let x = pattern(8000, |_| (0.8, 70.0));
        let mut gap = times();
        gap.remove(8);
        assert_eq!(compare(&gap, &x, 8000, 1), Summary::default());
        let mut step = times();
        for (i, t) in step[9..].iter_mut().enumerate() {
            *t += 0.1 * (i + 1) as f64;
        }
        assert_eq!(compare(&step, &x, 8000, 1), Summary::default());
        assert_eq!(compare(&times()[..8], &x, 8000, 1).preferred(), None);
        assert_eq!(compare(&times(), &x[..100], 8000, 1).active, 0);
        assert_eq!(packed(&times(), &[], 8000).valid, 0);
        assert_eq!(packed(&[0.1, f64::NAN, 1.1], &x, 8000), Summary::default());
        assert_eq!(compare(&times(), &x, 8000, 0), Summary::default());
        assert_eq!(packed(&times(), &x, 0), Summary::default());
    }
}
