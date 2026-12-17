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

// Compare the variance of short block averages on either side of an attack.
// Removing DC and requiring a low-frequency component suppresses sustained
// notes and bright hi-hats. Both phases use precisely the same measurement.
pub fn attack(pcm: &[f32], stride: usize, rate: usize) -> Option<f64> {
    let width = radius(rate) / 32;
    let energy = |start| {
        let (mut sum, mut squares, mut power) = (0.0, 0.0, 0.0);
        for bin in start..start + 24 {
            let mut block = 0.0;
            for j in bin * width..(bin + 1) * width {
                let x = f64::from(pcm[j * stride]);
                block += x;
                power += x * x;
            }
            let mean = block / width as f64;
            sum += mean;
            squares += mean * mean;
        }
        (
            (squares / 24.0 - (sum / 24.0) * (sum / 24.0)).max(0.0),
            power / (24 * width) as f64,
        )
    };
    let (before, prior) = energy(4);
    let (after, power) = energy(28);
    if !prior.is_finite() || !power.is_finite() {
        return None;
    }
    Some(
        if after > 1e-6 && after > 2.0 * before && after > 0.2 * power {
            after - before
        } else {
            0.0
        },
    )
}

/// Pass a slot index so the browser can supply short, packed PCM windows.
/// The paired denominator includes quiet and tied events.
pub fn evaluate(times: &[f64], mut read: impl FnMut(usize, f64) -> Option<f64>) -> Summary {
    let mut result = Summary::default();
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
        result.valid += 1;
        result.active += usize::from(a > 0.0 || b > 0.0);
        result.votes[i] = if a > 2.25 * b {
            result.a += 1;
            1
        } else if b > 2.25 * a {
            result.b += 1;
            2
        } else {
            3
        };
    }
    result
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
    fn pulse_comparison_counts_ties_in_the_denominator() {
        let times: Vec<_> = (0..17).map(|v| v as f64 * 0.5).collect();
        let s = evaluate(&times, |slot, _| {
            Some(if slot % 2 == 0 || slot >= 16 {
                1.0
            } else {
                0.0
            })
        });
        assert_eq!((s.percent(s.a), s.percent(s.b)), (50, 0));
        assert_eq!(s.verdict(), "More support for A");
    }
}
