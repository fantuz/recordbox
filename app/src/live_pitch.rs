//! Independently authored stereo pitch color effect.
//!
//! A variable delay changes the read speed without changing the output frame count. Two
//! read heads sweep one delay window, half a cycle apart; complementary smoothstep
//! windows hide each head's wrap. Both channels share the read positions and gains.
//! This is a short granular effect, not a formant-preserving studio pitch shifter.
//!
//! #180 item 2 ("best of both"): it keeps its click-free engage and adds the range of
//! the rekordbox Color FX PITCH, 2 to 24 semitones (PARAM's left half 2-12, right half
//! 12-24), and four-point (third-order Lagrange) reads instead of linear ones.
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
        // The four-point read reaches two frames past the window's far end.
        self.history_needed = self.window.ceil() as usize + MIN_DELAY as usize + 3;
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
        let semitones = position.signum() * amount * semitone_range(parameter);
        self.target_ratio = (semitones / 12.0).exp2();
        // Below a quarter-semitone do not insert a full-strength delayed signal abruptly.
        self.target_mix = (semitones.abs() * 4.0).min(1.0);
    }

    fn read(&self, phase: f32) -> [f32; 2] {
        let delay = MIN_DELAY + self.window * phase;
        let whole = delay as usize;
        let t = delay - whole as f32;
        // Four points around the read position: one newer (delay whole - 1, at least 1 since
        // MIN_DELAY is 2) and two older. Third-order Lagrange weights at offset t.
        let at = |d: usize| self.history[self.write.wrapping_sub(d) & MASK];
        let (newer, a, b, older) = (at(whole - 1), at(whole), at(whole + 1), at(whole + 2));
        let w = [
            -t * (t - 1.0) * (t - 2.0) / 6.0,
            (t + 1.0) * (t - 1.0) * (t - 2.0) / 2.0,
            -(t + 1.0) * t * (t - 2.0) / 2.0,
            (t + 1.0) * t * (t - 1.0) / 6.0,
        ];
        [0, 1].map(|ch| w[0] * newer[ch] + w[1] * a[ch] + w[2] * b[ch] + w[3] * older[ch])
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
        let dry = dry.map(|x| if x.is_finite() { x } else { 0.0 });
        if rate == 0 || rate > MAX_RATE {
            return dry;
        }
        self.update_controls(color, parameter);
        self.history[self.write] = dry;
        self.written = (self.written + 1).min(self.history_needed);
        let target_mix = if self.written == self.history_needed {
            self.target_mix
        } else {
            0.0
        };
        self.mix = move_to(self.mix, target_mix, self.fade_step);
        let out = if self.mix == 0.0 {
            // Once inaudible, re-arm at unity. Keep the delay line warm, but
            // never start a new downward bend at the previous upward ratio.
            self.ratio = 1.0;
            self.phase = 0.0;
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

/// The pitch error LivePitch is held to on a steady tone, in percent (#180). Its two
/// heads are crossfaded but not phase-aligned at their splices, so the spectral pitch can
/// drift by a fraction of a cycle per grain; the drift grows with the shift. Measured on a
/// 330 Hz tone at 48 kHz: -3.0 % at -24 semitones, -1.0 % at -12, +0.5 % at +12, +0.7 %
/// at +24. The rekordbox shifter's zero-crossing splices would remove it.
#[cfg(test)]
fn pitch_tolerance_pct(semitones: f32) -> f32 {
    if semitones.abs() <= 12.0 {
        1.0
    } else {
        3.5
    }
}

/// PARAM's range in semitones, after the rekordbox Color FX PITCH: 2 to 12 over the left
/// half, 12 to 24 over the right half (12 at the centre).
fn semitone_range(parameter: f32) -> f32 {
    let p = if parameter.is_finite() {
        parameter.clamp(0.0, 1.0)
    } else {
        0.5
    };
    if p <= 0.5 {
        2.0 + 20.0 * p
    } else {
        12.0 + 24.0 * (p - 0.5)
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
                        // PARAM at its centre: a 12-semitone range, as in rekordbox.
                        let [l, r] = fx.process([x, -x], color, 0.5, rate);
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
                let y = fx.process([x, -x], color, 0.5, rate)[0];
                max_step = max_step.max((y - x_prev).abs());
                x_prev = y;
                if n < samples || n >= (samples * 7) / 2 {
                    assert_eq!(x.to_bits(), y.to_bits());
                }
            }
            assert!(max_step < 0.035, "{rate}: {max_step}");
        }
    }

    /// The strongest frequency within 25 % of `want`: a 1 % scan, then 0.1 % steps around
    /// its peak (Goertzel). The window is far wider than any tolerance below, so a wrong
    /// pitch shows up as a wrong pitch, not as the edge of the search. Zero crossings
    /// miscount at wide downward shifts, where grain splices land within one period.
    fn frequency(out: &[f32], rate: u32, want: f32) -> f32 {
        let power = |f: f32| {
            let w = std::f64::consts::TAU * f as f64 / rate as f64;
            let (mut s1, mut s2) = (0.0f64, 0.0f64);
            for &x in out {
                let s0 = x as f64 + 2.0 * w.cos() * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2
        };
        let best = |candidates: &mut dyn Iterator<Item = f32>| {
            candidates
                .max_by(|a, b| power(*a).total_cmp(&power(*b)))
                .unwrap()
        };
        let coarse = best(&mut (-25..=25).map(|k| want * (1.0 + k as f32 * 0.01)));
        best(&mut (-10..=10).map(|k| coarse * (1.0 + k as f32 * 0.001)))
    }

    #[test]
    fn the_pitch_search_reaches_well_beyond_the_tolerance() {
        // Review of #258: a search of only 10 % around the target could not report an
        // error larger than the -24 semitone tolerance, so that check could never fail.
        let rate = 48_000;
        for (want, actual) in [
            (82.5f32, 66.0f32),
            (82.5, 99.0),
            (1320.0, 1056.0),
            (1320.0, 1584.0),
        ] {
            let signal: Vec<f32> = (0..rate as usize).map(|n| tone(n, rate, actual)).collect();
            let got = frequency(&signal, rate, want);
            assert!(
                (got / actual - 1.0).abs() < 0.002,
                "searching around {want}: {got} for a {actual} Hz tone"
            );
        }
    }

    /// COLOR for `semitones` with PARAM at 1.0 (the 24-semitone range).
    fn color_for(semitones: f32) -> f32 {
        let amount = semitones.abs() / 24.0;
        0.5 + 0.5 * semitones.signum() * (CENTER_ZONE + (1.0 - CENTER_ZONE) * amount)
    }

    fn render(
        fx: &mut LivePitch,
        rate: u32,
        seconds: f32,
        color: f32,
        param: f32,
        freq: f32,
    ) -> Vec<f32> {
        (0..(rate as f32 * seconds) as usize)
            .map(|n| fx.process([tone(n, rate, freq); 2], color, param, rate)[0])
            .collect()
    }

    #[test]
    fn the_range_follows_the_original_param_law_from_2_to_24_semitones() {
        // #180 item 2: the original's 2-24 semitone range. PARAM's left half covers 2-12,
        // its right half 12-24; COLOR's ends reach the whole range.
        assert_eq!(semitone_range(0.0), 2.0);
        assert_eq!(semitone_range(0.5), 12.0);
        assert_eq!(semitone_range(1.0), 24.0);
        assert!(
            (semitone_range(0.25) - 7.0).abs() < 1e-5 && (semitone_range(0.75) - 18.0).abs() < 1e-5
        );
        for rate in [48_000u32, 96_000] {
            for (color, param, semitones) in [
                (1.0, 0.0, 2.0),
                (0.0, 0.0, -2.0),
                (1.0, 1.0, 24.0),
                (0.0, 1.0, -24.0),
            ] {
                let mut fx = LivePitch::new();
                let y = render(&mut fx, rate, 2.0, color, param, 440.0);
                let ratio = (semitones / 12.0f32).exp2();
                let want = 440.0 * ratio;
                let got = frequency(&y[rate as usize..], rate, want);
                println!("PITCHRANGE {rate} Hz {semitones:+} st: {got:.1} Hz, want {want:.1}");
                assert!(
                    (got / want - 1.0).abs() * 100.0 <= pitch_tolerance_pct(semitones),
                    "{rate} Hz, {semitones:+} semitones: {got:.1} Hz, want {want:.1}"
                );
            }
        }
    }

    #[test]
    fn pitch_is_accurate_on_a_sine_across_the_range() {
        let rate = 48_000;
        for semitones in [
            -24.0f32, -19.0, -12.0, -7.0, -3.0, 3.0, 7.0, 12.0, 19.0, 24.0,
        ] {
            let mut fx = LivePitch::new();
            let y = render(&mut fx, rate, 2.5, color_for(semitones), 1.0, 330.0);
            let ratio = (semitones / 12.0f32).exp2();
            let want = 330.0 * ratio;
            let got = frequency(&y[rate as usize / 2..], rate, want);
            println!(
                "PITCHACC {semitones:+} st: {got:.2} Hz, want {want:.2} ({:+.2} %)",
                100.0 * (got / want - 1.0)
            );
            assert!(
                (got / want - 1.0).abs() * 100.0 <= pitch_tolerance_pct(semitones),
                "{semitones:+} semitones: {got:.1} Hz, want {want:.1}"
            );
        }
    }

    #[test]
    fn four_point_reads_are_exact_for_cubic_material() {
        // Lagrange interpolation through four points reproduces any cubic exactly; the
        // earlier two-point reads did not.
        let mut fx = LivePitch::new();
        fx.set_rate(48_000);
        let cubic = |k: f32| 0.001 * k * k * k - 0.02 * k * k + 0.3 * k - 0.5;
        for k in 0..64usize {
            // Delay d holds the sample written d frames ago.
            let delay = 63 - k;
            fx.history[fx.write.wrapping_sub(delay) & MASK] =
                [cubic(delay as f32), -cubic(delay as f32)];
        }
        for delay in [MIN_DELAY + 0.25, 7.5, 20.875, 40.1] {
            let phase = (delay - MIN_DELAY) / fx.window;
            let [l, r] = fx.read(phase);
            assert!(
                (l - cubic(delay)).abs() < 1e-4 && (r + cubic(delay)).abs() < 1e-4,
                "delay {delay}: {l} vs {}",
                cubic(delay)
            );
        }
    }

    #[test]
    fn engaging_and_releasing_the_widest_range_does_not_click() {
        for rate in [48_000u32, 96_000] {
            let mut fx = LivePitch::new();
            let n = rate as usize;
            let mut out = Vec::with_capacity(n * 3);
            for i in 0..n * 3 {
                let color = if (n / 2..n * 2).contains(&i) {
                    1.0
                } else {
                    0.5
                };
                out.push(fx.process([tone(i, rate, 330.0); 2], color, 1.0, rate)[0]);
            }
            let step = |a: usize, b: usize| {
                out[a..b]
                    .windows(2)
                    .map(|w| (w[1] - w[0]).abs())
                    .fold(0.0, f32::max)
            };
            let ms = rate as usize / 1000;
            let steady_dry = step(ms, n / 2 - ms);
            let steady_wet = step(n, n * 2 - ms);
            let limit = 1.25 * steady_dry.max(steady_wet);
            let engage = step(n / 2 - ms, n / 2 + 40 * ms);
            let release = step(n * 2 - ms, n * 2 + 40 * ms);
            assert!(
                engage <= limit && release <= limit,
                "{rate} Hz: engage {engage}, release {release}, steady {steady_dry}/{steady_wet}"
            );
            // Settled at the centre again: exactly dry.
            let tail = n * 2 + 100 * ms;
            assert!((tail..n * 3).all(|i| out[i] == tone(i, rate, 330.0)));
        }
    }

    #[test]
    fn a_settled_midi_center_rearms_both_directions_without_cooling_the_delay() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for (start, middle) in [(1.0, 63.0 / 127.0), (0.0, 64.0 / 127.0)] {
                let mut used = LivePitch::new();
                let mut fresh = LivePitch::new();
                let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                    let warm = rate as usize / 10;
                    for n in 0..warm {
                        let dry = [tone(n, rate, 330.0), tone(n, rate, 440.0)];
                        used.process(dry, start, 1.0, rate);
                        fresh.process(dry, middle, 1.0, rate);
                    }
                    let held = used.ratio;
                    assert_ne!(held, 1.0);
                    for n in warm..warm * 2 {
                        let dry = [tone(n, rate, 330.0), tone(n, rate, 440.0)];
                        let out = used.process(dry, middle, 1.0, rate);
                        fresh.process(dry, middle, 1.0, rate);
                        if used.mix > 0.0 {
                            assert_eq!(used.ratio, held, "no glide during fade-out");
                        } else {
                            assert_eq!(out, dry);
                        }
                    }
                    for n in warm * 2..warm * 3 {
                        let dry = [tone(n, rate, 330.0), tone(n, rate, 440.0)];
                        let actual = used.process(dry, 1.0 - start, 1.0, rate);
                        assert_eq!(actual, fresh.process(dry, 1.0 - start, 1.0, rate));
                        assert!(used.mix > 0.0);
                    }
                });
                assert_eq!(heap, 0);
            }
        }
    }

    #[test]
    fn unsupported_rates_still_sanitize_the_dry_signal() {
        let mut fx = LivePitch::new();
        for rate in [0, MAX_RATE + 1] {
            assert_eq!(fx.process([f32::NAN, -0.25], 0.0, 1.0, rate), [0.0, -0.25]);
        }
    }

    #[test]
    fn the_widest_range_runs_without_touching_the_heap() {
        let mut fx = LivePitch::new();
        let rate = 192_000;
        for n in 0..rate as usize / 10 {
            fx.process([tone(n, rate, 440.0); 2], 1.0, 1.0, rate);
        }
        let ((), heap) = crate::rt_guard::forbid_alloc(|| {
            for n in 0..rate as usize {
                let color = if n % 20_000 < 10_000 { 0.0 } else { 1.0 };
                std::hint::black_box(fx.process([tone(n, rate, 440.0); 2], color, 1.0, rate));
            }
        });
        assert_eq!(heap, 0);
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
