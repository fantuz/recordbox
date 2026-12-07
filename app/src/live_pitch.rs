//! Independently authored stereo pitch color effect.
//!
//! A variable delay changes the read speed without changing the output frame count. Two
//! read heads sweep one delay window, half a cycle apart; complementary smoothstep
//! windows hide each head's wrap. Both channels share the read positions and gains.
//! This is a short granular effect, not a formant-preserving studio pitch shifter.
//! The window and control laws below are chosen for Recordbox, not taken from another
//! program. No vendor code, extracted tables, or third-party DSP are used.

const MAX_RATE: u32 = 192_000;
const WINDOW_SECS: f32 = 0.036;
const CROSSFADE_SECS: f32 = 0.006;
const RATIO_GLIDE_SECS: f32 = 0.012;
const MIN_DELAY: f32 = 2.0;
const CENTER_ZONE: f32 = 0.024;
// Power of two makes ring addressing bounded and needs no division in the sample loop.
const HISTORY_SIZE: usize = 8192;
const MASK: usize = HISTORY_SIZE - 1;

pub(crate) struct LivePitch {
    history: Box<[[f32; 2]]>,
    write: usize,
    written: usize,
    history_needed: usize,
    rate: u32,
    window: f32,
    fade_step: f32,
    ratio_step: f32,
    phase: f32,
    mix: f32,
    ratio: f32,
    target_ratio: f32,
    target_mix: f32,
    controls: Option<(u32, u32)>,
}

impl LivePitch {
    /// Allocate on the host thread, not in the audio callback.
    pub(crate) fn new() -> Self {
        Self {
            history: vec![[0.0; 2]; HISTORY_SIZE].into_boxed_slice(),
            write: 0,
            written: 0,
            history_needed: 1,
            rate: 0,
            window: 1.0,
            fade_step: 1.0,
            ratio_step: 1.0,
            phase: 0.0,
            mix: 0.0,
            ratio: 1.0,
            target_ratio: 1.0,
            target_mix: 0.0,
            controls: None,
        }
    }

    /// Invalidate history on deck changes or deselection without clearing/allocating a buffer.
    pub(crate) fn reset(&mut self) {
        self.written = 0;
        self.phase = 0.0;
        self.mix = 0.0;
        self.ratio = 1.0;
    }

    fn set_rate(&mut self, rate: u32) {
        // We cannot promise the time or memory budget outside the supported range.
        self.rate = rate;
        self.reset();
        let rate = rate.max(1) as f32;
        self.window = (WINDOW_SECS * rate).max(1.0);
        self.history_needed = self.window.ceil() as usize + MIN_DELAY as usize + 2;
        self.fade_step = (CROSSFADE_SECS * rate).recip().min(1.0);
        self.ratio_step = (RATIO_GLIDE_SECS * rate).recip().min(1.0);
    }

    fn update_controls(&mut self, color: f32, parameter: f32) {
        let key = (color.to_bits(), parameter.to_bits());
        if self.controls == Some(key) {
            return;
        }
        self.controls = Some(key);
        // The dead zone also accepts either middle code of a 7-bit MIDI control.
        let position = if color.is_finite() {
            2.0 * color.clamp(0.0, 1.0) - 1.0
        } else {
            0.0
        };
        let amount = ((position.abs() - CENTER_ZONE) / (1.0 - CENTER_ZONE)).max(0.0);
        let range = 2.0
            + 10.0
                * if parameter.is_finite() {
                    parameter.clamp(0.0, 1.0)
                } else {
                    0.5
                };
        let semitones = position.signum() * amount * range;
        self.target_ratio = (semitones / 12.0).exp2();
        // Below a quarter-semitone do not insert a full-strength delayed signal abruptly.
        self.target_mix = (semitones.abs() * 4.0).min(1.0);
    }

    fn read(&self, phase: f32) -> [f32; 2] {
        let delay = MIN_DELAY + self.window * phase;
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let near = self.history[self.write.wrapping_sub(whole) & MASK];
        let far = self.history[self.write.wrapping_sub(whole + 1) & MASK];
        [
            near[0] + (far[0] - near[0]) * frac,
            near[1] + (far[1] - near[1]) * frac,
        ]
    }

    /// Process precisely one stereo frame. The deck supplies its dry input while selected,
    /// including at center, so history is ready when the knob is turned again.
    pub(crate) fn process(
        &mut self,
        dry: [f32; 2],
        color: f32,
        parameter: f32,
        rate: u32,
    ) -> [f32; 2] {
        if rate != self.rate {
            self.set_rate(rate);
        }
        if rate == 0 || rate > MAX_RATE {
            return dry;
        }
        self.update_controls(color, parameter);
        let dry = dry.map(|x| if x.is_finite() { x } else { 0.0 });
        self.history[self.write] = dry;
        self.written = (self.written + 1).min(self.history_needed);
        let target_mix = if self.written == self.history_needed {
            self.target_mix
        } else {
            0.0
        };
        self.mix = move_to(self.mix, target_mix, self.fade_step);
        let out = if self.mix == 0.0 {
            // Do not color or delay the settled dry center.
            dry
        } else {
            // While fading dry, preserve the last pitch rather than sweep it back to unity.
            if target_mix > 0.0 {
                self.ratio = move_to(self.ratio, self.target_ratio, self.ratio_step);
            }
            let p2 = (self.phase + 0.5).fract();
            let a = self.read(self.phase);
            let b = self.read(p2);
            let triangle = 1.0 - (2.0 * self.phase - 1.0).abs();
            let weight = triangle * triangle * (3.0 - 2.0 * triangle);
            // Delay slope = 1 - desired read speed. Wrap at either edge.
            let next = self.phase + (1.0 - self.ratio) / self.window;
            self.phase = next - next.floor();
            let blend = |ch: usize| {
                let wet = b[ch] + (a[ch] - b[ch]) * weight;
                dry[ch] + (wet - dry[ch]) * self.mix
            };
            [blend(0), blend(1)]
        };
        self.write = (self.write + 1) & MASK;
        out
    }
}

fn move_to(current: f32, target: f32, step: f32) -> f32 {
    if current < target {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(n: usize, rate: u32, freq: f32) -> f32 {
        (n as f32 * freq * TAU / rate as f32).sin() * 0.25
    }

    fn crossings(out: &[f32]) -> usize {
        out.windows(2).filter(|a| a[0] <= 0.0 && a[1] > 0.0).count()
    }

    #[test]
    fn direction_and_octaves_at_common_rates() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for (color, expect) in [(0.0, 220), (1.0, 880)] {
                let mut fx = LivePitch::new();
                let y: Vec<_> = (0..rate as usize * 2)
                    .map(|n| {
                        let x = tone(n, rate, 440.0);
                        let [l, r] = fx.process([x, -x], color, 1.0, rate);
                        assert_eq!(l, -r, "stereo phase must stay locked");
                        assert!(l.is_finite() && l.abs() <= 0.25001);
                        l
                    })
                    .collect();
                let got = crossings(&y[rate as usize..]);
                assert!(
                    got.abs_diff(expect) < 15,
                    "{rate}/{color}: observed {got} vs {expect}"
                );
            }
        }
    }

    #[test]
    fn dry_center_is_bit_exact_and_transitions_stay_bounded() {
        for rate in [48_000, 96_000, 192_000] {
            let mut fx = LivePitch::new();
            let samples = rate as usize / 10;
            let mut x_prev = 0.0_f32;
            let mut max_step = 0.0_f32;
            for n in 0..samples * 4 {
                let x = tone(n, rate, 330.0);
                let color = if n < samples {
                    64.0 / 127.0
                } else if n < samples * 2 {
                    1.0
                } else if n < samples * 3 {
                    0.0
                } else {
                    63.0 / 127.0
                };
                let y = fx.process([x, -x], color, 1.0, rate)[0];
                max_step = max_step.max((y - x_prev).abs());
                x_prev = y;
                if n < samples || n >= (samples * 7) / 2 {
                    assert_eq!(x.to_bits(), y.to_bits());
                }
            }
            assert!(max_step < 0.035, "{rate}: {max_step}");
        }
    }

    #[test]
    fn reset_and_rate_change_cannot_replay_history() {
        let mut fx = LivePitch::new();
        for n in 0..20_000 {
            fx.process([tone(n, 48_000, 440.0); 2], 1.0, 1.0, 48_000);
        }
        fx.reset();
        for _ in 0..20_000 {
            assert_eq!(fx.process([0.0; 2], 1.0, 1.0, 48_000), [0.0; 2]);
        }
        for n in 0..20_000 {
            fx.process([tone(n, 48_000, 440.0); 2], 1.0, 1.0, 48_000);
        }
        for _ in 0..20_000 {
            assert_eq!(fx.process([0.0; 2], 0.0, 1.0, 192_000), [0.0; 2]);
        }
    }

    #[test]
    fn cold_wet_path_waits_for_fresh_samples_and_nonfinite_input_cannot_poison_history() {
        let mut fx = LivePitch::new();
        let rate = 48_000;
        // No zero-padded or stale history is mixed while the wet line fills.
        for n in 0..(WINDOW_SECS * rate as f32) as usize {
            let x = [tone(n, rate, 440.0), tone(n, rate, 330.0)];
            assert_eq!(fx.process(x, 1.0, 1.0, rate), x);
        }
        fx.reset();
        for n in 0..rate as usize {
            let x = [
                if n == 500 {
                    f32::NAN
                } else {
                    tone(n, rate, 440.0)
                },
                0.0,
            ];
            let [l, r] = fx.process(x, 1.0, 1.0, rate);
            assert!(l.is_finite());
            assert_eq!(
                r, 0.0,
                "invalid left channel must not affect the right channel"
            );
        }
    }

    #[test]
    #[ignore = "optional standalone timing measurement"]
    fn four_deck_cost() {
        use std::hint::black_box;
        let mut decks: [_; 4] = std::array::from_fn(|_| LivePitch::new());
        let rate = 48_000;
        let frames = 2_400_000;
        let start = std::time::Instant::now();
        for n in 0..frames {
            let x = [(n % 37) as f32 * 0.01; 2];
            for deck in &mut decks {
                black_box(deck.process(black_box(x), 0.8, 0.5, rate));
            }
        }
        eprintln!(
            "{:.3} ns/frame/deck",
            start.elapsed().as_secs_f64() * 1e9 / (frames * 4) as f64
        );
    }
}
