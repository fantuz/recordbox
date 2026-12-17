//! Local evidence for two readings of a pulse. Shared by Beatgrid Studio and
//! Recordbox. The scores describe bass attack support, not musical correctness.

pub const LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct Summary {
    pub a: usize,
    pub b: usize,
    pub valid: usize,
    pub active: usize,
    // One entry per interval. 0 unavailable, 1 current, 2 midpoint, 3 abstain.
    pub votes: [u8; LIMIT],
}

impl Summary {
    fn record(&mut self, i: usize, active: bool, vote: u8) {
        self.valid += 1;
        self.active += usize::from(active);
        self.votes[i] = vote;
        self.a += usize::from(vote == 1);
        self.b += usize::from(vote == 2);
    }

    pub fn confident(&self) -> bool {
        self.valid >= 8 && self.active >= 4
    }

    pub fn percent(&self, hits: usize) -> usize {
        (100 * hits + self.valid / 2) / self.valid.max(1)
    }

    pub fn preferred(&self) -> Option<u8> {
        if !self.confident()
            || self.a.max(self.b) * 2 < self.valid
            || self.a.abs_diff(self.b) * 4 < self.valid
        {
            None
        } else if self.a > self.b {
            Some(1)
        } else {
            Some(2)
        }
    }

    pub fn verdict(&self) -> &'static str {
        if self.valid < 8 {
            return "Too few complete intervals";
        }
        if self.active < 4 {
            return "Too few bass attacks";
        }
        match (self.preferred(), self.a.max(self.b) * 4 >= self.valid * 3) {
            (Some(1), true) => "Strong support for A",
            (Some(2), true) => "Strong support for B",
            (Some(1), false) => "More support for A",
            (Some(2), false) => "More support for B",
            _ => "No clear preference",
        }
    }
}

/// Local spacing only. Reject implausible tempos and isolated gaps (e.g. a
/// missed beat between two regular steps). Never extrapolate past a marker.
pub fn interval(times: &[f64], i: usize) -> Option<f64> {
    let &t = times.get(i)?;
    let dt = times.get(i + 1)? - t;
    if t < 0.0 || !(0.25..=1.10).contains(&dt) {
        return None;
    }
    let left = i > 0 && dt > 1.5 * (t - times[i - 1]);
    let right = i + 2 < times.len() && dt > 1.5 * (times[i + 2] - times[i + 1]);
    if (left && (right || i + 2 == times.len())) || (right && i == 0) {
        return None;
    }
    Some(dt)
}

/// Each side of the target spans 32 two-millisecond bins.
pub fn radius(rate: usize) -> usize {
    32 * ((rate + 250) / 500)
}

#[derive(Clone, Copy, Default)]
pub struct Attack {
    rise: f64,
    recovered: bool,
    falling: bool,
    sustained: bool,
}

// On a sine wave, the negative second difference is proportional to
// 2 - 2 cos(angular frequency). Estimate this factor independently of level
// and DC offset. A kick often drops in pitch as its body rings out.
fn curvature(samples: &[f64]) -> f64 {
    let dc = samples.iter().sum::<f64>() / samples.len() as f64;
    let (mut sum, mut weight) = (0.0, 0.0);
    for w in samples.windows(3) {
        let x = w[1] - dc;
        sum += x * (2.0 * w[1] - w[0] - w[2]);
        weight += x * x;
    }
    if weight > 0.0 {
        sum / weight
    } else {
        0.0
    }
}

fn power_vote(a: f64, b: f64) -> u8 {
    if a > 2.25 * b {
        1
    } else if b > 2.25 * a {
        2
    } else {
        3
    }
}

// With bass on both phases, favor a distinct downward sweep. A sustained
// competing tone alone cannot win by being louder. Mark only intervals
// that contain new evidence for the whole-window recurrence check.
fn alternative(a: Attack, b: Attack) -> Option<u8> {
    if a.rise > 0.0 && b.rise > 0.0 {
        if a.falling != b.falling {
            return Some(if a.falling { 1 } else { 2 });
        }
        if a.sustained || b.sustained {
            return Some(3);
        }
    }
    (a.recovered || b.recovered).then(|| power_vote(a.rise, b.rise))
}

// Compare the variance of short block averages on either side of an attack.
// Removing DC and requiring a low-frequency component suppresses sustained
// notes and bright hi-hats. Both phases use precisely the same measurement.
pub fn attack(pcm: &[f32], stride: usize, rate: usize) -> Option<Attack> {
    let width = radius(rate) / 32;
    let mut bins = [0.0; 64];
    let variance = |slice: &[f64]| {
        let n = slice.len() as f64;
        let mean = slice.iter().sum::<f64>() / n;
        let squares = slice.iter().map(|x| x * x).sum::<f64>();
        (squares / n - mean * mean).max(0.0)
    };
    let energy = |start: usize, slice: &mut [f64]| {
        let mut power = 0.0;
        for (i, mean) in slice.iter_mut().enumerate() {
            let bin = start + i;
            let mut block = 0.0;
            for j in bin * width..(bin + 1) * width {
                let x = f64::from(pcm[j * stride]);
                block += x;
                power += x * x;
            }
            *mean = block / width as f64;
        }
        (variance(slice), power / (slice.len() * width) as f64)
    };
    let (mut before, prior) = energy(4, &mut bins[4..28]);
    let (after, power) = energy(28, &mut bins[28..52]);
    if !prior.is_finite() || !power.is_finite() {
        return None;
    }
    if after <= 1e-6 || after <= 0.2 * power {
        return Some(Attack::default());
    }
    // At fast tempos a previous note can extend into the baseline. Check
    // whether the last 24 ms before the attack are independently quiet.
    let recovered = after <= 2.0 * before;
    if recovered {
        before = variance(&bins[16..28]);
    }
    if after <= 2.0 * before {
        return Some(Attack::default());
    }
    // The existing 128 ms snippet holds two 32 ms windows after the marker.
    let (late, power) = energy(52, &mut bins[52..]);
    let head = curvature(&bins[32..48]);
    let body = curvature(&bins[48..]);
    power.is_finite().then_some(Attack {
        rise: after - before,
        recovered,
        falling: body > 0.0 && 1.5 * body < head,
        sustained: 2.0 * late >= after,
    })
}

/// Pass a slot index so the browser can supply short, packed PCM windows.
/// The paired denominator includes quiet and tied events.
pub fn evaluate(times: &[f64], mut read: impl FnMut(usize, f64) -> Option<Attack>) -> Summary {
    let mut power = Summary::default();
    let mut candidate = Summary::default();
    let mut evidence = 0;
    for i in 0..LIMIT.min(times.len()) {
        let Some(dt) = interval(times, i) else {
            continue;
        };
        let Some(a) = read(2 * i, times[i]) else {
            continue;
        };
        let Some(b) = read(2 * i + 1, times[i] + dt * 0.5) else {
            continue;
        };
        let base_a = if a.recovered { 0.0 } else { a.rise };
        let base_b = if b.recovered { 0.0 } else { b.rise };
        let vote = power_vote(base_a, base_b);
        power.record(i, base_a > 0.0 || base_b > 0.0, vote);
        let alt = alternative(a, b);
        evidence += usize::from(alt.is_some());
        candidate.record(i, a.rise > 0.0 || b.rise > 0.0, alt.unwrap_or(vote));
    }
    // A syncopation or a single pitch bend can tip an otherwise tied window.
    // Require the same coverage as a preference before changing its votes.
    if candidate.confident() && evidence * 2 >= candidate.valid {
        candidate
    } else {
        power
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn compare(times: &[f64], samples: &[f32], rate: usize, channels: usize) -> Summary {
    if !(8000..=192000).contains(&rate) || !(1..=2).contains(&channels) {
        return Summary::default();
    }
    let r = radius(rate);
    evaluate(times, |_, t| {
        let at = (t * rate as f64 + 0.5) as usize;
        if at < r || at > (samples.len() / channels).saturating_sub(r) {
            return None;
        }
        attack(
            &samples[(at - r) * channels..(at + r) * channels],
            channels,
            rate,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loop_pcm(rate: usize, a: f32, b: f32) -> (Vec<f64>, Vec<f32>) {
        let times: Vec<_> = (0..17).map(|i| 0.25 + i as f64 * 0.5).collect();
        let mut audio = vec![0.0; 9 * rate];
        for &t in &times {
            for (offset, level) in [(0.0, a), (0.25, b)] {
                let start = ((t + offset) * rate as f64) as usize;
                for j in 0..rate / 20 {
                    audio[start + j] = level * (400.0 * j as f32 / rate as f32).sin();
                }
            }
        }
        (times, audio)
    }

    #[test]
    fn pulse_comparison_distinguishes_both_phases_at_native_rates() {
        for rate in [24000, 44100, 48000] {
            for (a, b, winner) in [(1.0, 0.1, 1), (0.1, 1.0, 2)] {
                let (t, x) = loop_pcm(rate, a, b);
                let stereo: Vec<_> = x.iter().flat_map(|&v| [v, -v]).collect();
                let s = compare(&t, &stereo, rate, 2);
                assert_eq!(s.valid, LIMIT);
                assert_eq!(s.preferred(), Some(winner));
                assert_eq!(s.percent(s.a.max(s.b)), 100);
                assert_eq!(s.votes, [winner; LIMIT]);
            }
        }
    }

    #[test]
    fn pulse_comparison_checks_pitch_when_both_phases_have_bass() {
        for rate in [8000, 24000, 44100, 48000] {
            let (times, mut audio) = loop_pcm(rate, 0.0, 0.0);
            for (kick, long) in [(1, false), (2, false), (1, true), (2, true), (0, false)] {
                for &t in times.iter().take(LIMIT) {
                    for side in [1, 2] {
                        let offset = if side == 1 { 0.0 } else { 0.25 };
                        let start = ((t + offset) * rate as f64) as usize;
                        let (level, hz, decay, sweep) = if side == kick {
                            (0.16, 60.0, if long { 0.14 } else { 0.04 }, 1.2)
                        } else {
                            (
                                if side == 1 { 0.80 } else { 0.42 },
                                80.0,
                                if long { 0.04 } else { 0.12 },
                                0.0,
                            )
                        };
                        for j in 0..rate / 10 {
                            let s = j as f32 / rate as f32;
                            let cycles = hz * s + sweep * (1.0 - (-s / 0.015).exp());
                            audio[start + j] = level
                                * (core::f32::consts::TAU * cycles).sin()
                                * (-s / decay).exp();
                        }
                    }
                }
                let result = compare(&times, &audio, rate, 1);
                assert_eq!((result.valid, result.active), (LIMIT, LIMIT));
                assert_eq!(result.preferred().unwrap_or(0), kick);
                if kick == 0 {
                    assert_eq!(result.votes, [3; LIMIT]);
                }
            }
        }
    }

    #[test]
    fn pulse_comparison_handles_a_previous_note_in_the_baseline() {
        let rate = 24000;
        let mut pcm = vec![0.0; 2 * radius(rate)];
        for (i, x) in pcm.iter_mut().enumerate() {
            let s = (i as f32 - radius(rate) as f32) / rate as f32;
            // A loud note ends 40 ms before a quiet kick.
            if s < -0.04 {
                *x = (core::f32::consts::TAU * 90.0 * s).sin();
            } else if s >= 0.0 {
                let cycles = 58.0 * s + 1.3 * (1.0 - (-s / 0.015).exp());
                *x = 0.2 * (core::f32::consts::TAU * cycles).sin() * (-s / 0.04).exp();
            }
        }
        let kick = attack(&pcm, 1, rate).unwrap();
        assert!(kick.rise > 0.0 && kick.falling);
        *pcm.last_mut().unwrap() = f32::NAN;
        assert!(attack(&pcm, 1, rate).is_none());
    }

    #[test]
    fn pulse_comparison_abstains_on_ties_silence_and_short_grids() {
        let (t, x) = loop_pcm(8000, 0.8, 0.8);
        let s = compare(&t, &x, 8000, 1);
        assert_eq!((s.valid, s.active, s.a, s.b), (16, 16, 0, 0));
        assert_eq!(s.verdict(), "No clear preference");
        assert!(!compare(&t[..8], &x, 8000, 1).confident());
        assert!(!compare(&t, &vec![0.0; x.len()], 8000, 1).confident());
        assert_eq!(compare(&t, &x, 0, 0).valid, 0);
        assert_eq!(compare(&t, &[f32::NAN; 8], 8000, 1).valid, 0);
        assert_eq!(interval(&[0.0, 0.5, 1.5, 2.0], 1), None);
        assert_eq!(interval(&[0.0, 0.5, 1.1, 1.7], 1), Some(1.1 - 0.5));
        assert_eq!(interval(&[0.5, f64::NAN], 0), None);
    }

    #[test]
    fn pulse_comparison_ignores_isolated_sweeps_and_baseline_recoveries() {
        let times: Vec<_> = (0..17).map(|i| i as f64 * 0.5).collect();
        for recovered in [false, true] {
            let s = evaluate(&times, |slot, _| {
                let side_b = slot % 2 == 1;
                let pair = slot / 2;
                let contested = pair == 0 || pair == 8;
                let present = if contested {
                    side_b || !recovered
                } else {
                    !side_b
                };
                Some(Attack {
                    rise: if present { 1.0 } else { 0.0 },
                    recovered: contested && recovered && side_b,
                    falling: contested && !recovered && side_b,
                    sustained: false,
                })
            });
            assert_eq!((s.a, s.b), (14, 0));
            assert_eq!(s.active, if recovered { 14 } else { 16 });
            assert_eq!(s.votes[0], 3);
            assert_eq!(s.votes[8], 3);
        }
    }

    #[test]
    fn pulse_comparison_counts_ties_in_the_denominator() {
        let times: Vec<_> = (0..17).map(|v| v as f64 * 0.5).collect();
        let s = evaluate(&times, |slot, _| {
            let rise = if slot % 2 == 0 || slot >= 16 {
                1.0
            } else {
                0.0
            };
            Some(Attack {
                rise,
                ..Attack::default()
            })
        });
        assert_eq!((s.percent(s.a), s.percent(s.b)), (50, 0));
        assert_eq!(s.verdict(), "More support for A");
    }
}
