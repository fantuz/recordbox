//! Independently authored stereo delay prototype. Not wired into Recordbox.
//! SPDX-License-Identifier: MIT
//! set_time/clear/process never allocate. Construct outside the audio callback.

const MAX_RATE: u32 = 192_000;
const HISTORY_SECONDS: u32 = 4;
const LIMIT: f32 = 4.0;

pub struct SafetyDelay {
    data: Vec<[f32; 2]>,
    max_rate: u32,
    rate: u32,
    write: usize,
    valid: usize,
    active: f32,
    target: f32,
    requested: f32,
    fade_left: u32,
    fade_frames: u32,
}

#[inline]
fn bounded(value: f32) -> f32 {
    if !value.is_finite() || value.abs() < 1e-30 {
        0.0
    } else {
        value.clamp(-LIMIT, LIMIT)
    }
}

impl SafetyDelay {
    pub fn new(max_rate: u32, rate: u32) -> Option<Self> {
        if rate == 0 || rate > max_rate || max_rate > MAX_RATE {
            return None;
        }
        let cap = (max_rate * HISTORY_SECONDS + 1) as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(cap).ok()?;
        data.resize(cap, [0.0; 2]);
        Some(Self {
            data,
            max_rate,
            rate,
            write: 0,
            valid: 0,
            active: 1.0,
            target: 1.0,
            requested: 1.0,
            fade_left: 0,
            fade_frames: (rate / 200).max(1),
        })
    }

    /// Reject unsupported rates without changing current state.
    /// A real rate change discards history without clearing or reallocating the ring.
    pub fn set_rate(&mut self, rate: u32) -> bool {
        if rate == 0 || rate > self.max_rate {
            return false;
        }
        if rate != self.rate {
            self.requested = (self.requested * (rate as f32 / self.rate as f32))
                .clamp(1.0, (rate * HISTORY_SECONDS) as f32);
            self.rate = rate;
            self.fade_frames = (rate / 200).max(1);
            self.clear();
        }
        true
    }

    /// The latest request wins after any 5 ms crossfade already in progress.
    pub fn set_time(&mut self, seconds: f32) {
        if seconds.is_finite() {
            self.requested =
                (seconds.clamp(0.0, HISTORY_SECONDS as f32) * self.rate as f32).max(1.0);
            if self.valid == 0 {
                self.active = self.requested;
                self.target = self.requested;
                self.fade_left = 0;
            }
        }
    }

    pub fn clear(&mut self) {
        self.valid = 0;
        self.write = 0;
        self.active = self.requested;
        self.target = self.requested;
        self.fade_left = 0;
    }

    #[inline]
    fn history(&self, n: usize) -> [f32; 2] {
        if n > self.valid {
            return [0.0; 2];
        }
        let index = if n > self.write {
            self.data.len() - (n - self.write)
        } else {
            self.write - n
        };
        let [l, r] = self.data[index];
        [bounded(l), bounded(r)]
    }

    #[inline]
    fn tap(&self, delay: f32) -> [f32; 2] {
        let offset = delay as usize;
        let f = delay - offset as f32;
        let near = self.history(offset);
        if f == 0.0 {
            return near;
        }
        blend(near, self.history(offset + 1), f)
    }

    /// Returns the wet signal only. Routing and dry gain are outside this engine.
    /// Bounds apply per channel; invalid samples cannot contaminate future repeats.
    #[inline]
    pub fn process(&mut self, input: [f32; 2], feedback: f32) -> [f32; 2] {
        let feedback = if feedback.is_finite() {
            feedback.clamp(-0.95, 0.95)
        } else {
            0.0
        };
        if self.fade_left == 0 && self.requested != self.active {
            self.target = self.requested;
            self.fade_left = self.fade_frames;
        }
        let near = self.tap(self.active);
        let wet = if self.fade_left == 0 {
            near
        } else {
            let f = 1.0 - (self.fade_left - 1) as f32 / self.fade_frames as f32;
            let wet = blend(near, self.tap(self.target), f);
            self.fade_left -= 1;
            if self.fade_left == 0 {
                self.active = self.target;
            }
            wet
        };

        self.data[self.write] = [
            bounded(bounded(input[0]) + feedback * wet[0]),
            bounded(bounded(input[1]) + feedback * wet[1]),
        ];
        self.write += 1;
        if self.write == self.data.len() {
            self.write = 0;
        }
        self.valid = (self.valid + 1).min(self.data.len() - 1);
        wet
    }
}

#[inline]
fn blend(a: [f32; 2], b: [f32; 2], f: f32) -> [f32; 2] {
    [a[0] + f * (b[0] - a[0]), a[1] + f * (b[1] - a[1])]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn max_delay_and_three_stereo_generations_at_four_rates() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut d = SafetyDelay::new(rate, rate).unwrap();
            d.set_time(4.0);
            for i in 0..=rate * 12 {
                let y = d.process(if i == 0 { [1.0, -0.5] } else { [0.0; 2] }, 0.5);
                let g = if i > 0 && i % (rate * 4) == 0 {
                    0.5f32.powi((i / (rate * 4) - 1) as i32)
                } else {
                    0.0
                };
                assert_eq!(y, [g, -g * 0.5], "rate {rate}, frame {i}");
            }
        }
    }

    #[test]
    fn fractional_tap_preserves_independent_channels() {
        let mut d = SafetyDelay::new(48_000, 48_000).unwrap();
        d.set_time(2.5 / 48_000.0);
        let y: Vec<_> = (0..6)
            .map(|i| d.process(if i == 0 { [1.0, -0.5] } else { [0.0; 2] }, 0.0))
            .collect();
        assert_eq!(
            y,
            [
                [0.0; 2],
                [0.0; 2],
                [0.5, -0.25],
                [0.5, -0.25],
                [0.0; 2],
                [0.0; 2]
            ]
        );
    }

    #[test]
    fn invalid_history_does_not_spread_to_healthy_channel_or_future_repeats() {
        let mut d = SafetyDelay::new(48_000, 48_000).unwrap();
        d.set_time(1.0 / 48_000.0);
        d.process([0.0, 1.0], 0.5);
        d.data[0][0] = f32::NAN;
        assert_eq!(d.process([0.25, 0.0], 0.5), [0.0, 1.0]);
        assert_eq!(d.process([f32::INFINITY, 0.0], 0.5), [0.25, 0.5]);
        assert_eq!(d.process([0.0; 2], f32::NEG_INFINITY), [0.125, 0.25]);
        assert_eq!(d.process([0.0; 2], 0.5), [0.0; 2]);
    }

    #[test]
    fn nonfinite_times_and_unsupported_rates_leave_settings_unchanged() {
        assert!(SafetyDelay::new(192_001, 48_000).is_none());
        assert!(SafetyDelay::new(48_000, 0).is_none());
        let mut d = SafetyDelay::new(96_000, 48_000).unwrap();
        d.set_time(0.5);
        d.set_time(f32::NAN);
        d.set_time(f32::INFINITY);
        assert!(!d.set_rate(0));
        assert!(!d.set_rate(96_001));
        assert_eq!((d.rate, d.requested), (48_000, 24_000.0));
    }

    #[test]
    fn rate_change_preserves_seconds_and_clear_cannot_reveal_old_history() {
        let mut d = SafetyDelay::new(96_000, 48_000).unwrap();
        d.set_time(2.0 / 48_000.0);
        d.process([1.0, -1.0], 0.5);
        let ptr = d.data.as_ptr();
        assert!(d.set_rate(96_000));
        assert_eq!(d.requested, 4.0);
        for _ in 0..8 {
            assert_eq!(d.process([0.0; 2], 0.5), [0.0; 2]);
        }
        d.process([1.0, -1.0], 0.5);
        d.clear();
        for _ in 0..8 {
            assert_eq!(d.process([0.0; 2], 0.5), [0.0; 2]);
        }
        assert_eq!(ptr, d.data.as_ptr());
    }

    #[test]
    fn retargeting_finishes_first_fade_and_then_uses_latest_time() {
        let mut d = SafetyDelay::new(48_000, 48_000).unwrap();
        d.set_time(2.0 / 48_000.0);
        // A slow ramp gives the two taps a known difference independent of phase.
        let frame = |i: usize| [i as f32 / 1000.0, -(i as f32) / 2000.0];
        for i in 0..512 {
            d.process(frame(i), 0.0);
        }
        d.set_time(32.0 / 48_000.0);
        let first = d.process(frame(512), 0.0);
        near(first[0], frame(510)[0] - 0.030 / 240.0);
        d.set_time(45.0 / 48_000.0);
        d.set_time(60.0 / 48_000.0);
        for i in 513..752 {
            let y = d.process(frame(i), 0.0);
            let f = (i - 511) as f32 / 240.0;
            near(y[0], frame(i - 2)[0] - 0.030 * f);
            near(y[1], -y[0] * 0.5);
        }
        near(d.active, 32.0);
        for i in 752..992 {
            let y = d.process(frame(i), 0.0);
            near(y[0], frame(i - 32)[0] - 0.028 * (i - 751) as f32 / 240.0);
        }
        near(d.active, 60.0);
        near(d.process(frame(992), 0.0)[0], frame(932)[0]);
    }

    #[test]
    fn in_range_and_malformed_inputs_remain_bounded() {
        let mut d = SafetyDelay::new(48_000, 48_000).unwrap();
        for i in 0..100_000 {
            let input = [f32::MAX, if i % 3 == 0 { f32::NAN } else { -f32::MAX }];
            let f = if i % 2 == 0 { f32::MAX } else { -f32::MAX };
            let y = d.process(input, f);
            assert!(y.into_iter().all(|x| x.is_finite() && x.abs() <= LIMIT));
        }
    }

    #[test]
    #[ignore = "local microbenchmark; not a real-time device measurement"]
    fn benchmark_four_delays_during_rapid_tempo_changes() {
        let mut decks =
            std::array::from_fn::<_, 4, _>(|_| SafetyDelay::new(192_000, 192_000).unwrap());
        assert_eq!(
            decks.iter().map(|d| d.data.capacity() * 8).sum::<usize>(),
            24_576_032
        );
        let started = Instant::now();
        let n = 2_000_000;
        for i in 0..n {
            for (j, deck) in decks.iter_mut().enumerate() {
                if i % 128 == 0 {
                    deck.set_time(0.123_456 + ((i / 128 + j) % 32) as f32 * 0.01);
                }
                black_box(deck.process(black_box([0.005, -0.003]), black_box(0.75)));
            }
        }
        eprintln!(
            "{:.1} ns per stereo frame across four engines",
            started.elapsed().as_secs_f64() * 1e9 / n as f64
        );
    }
}
