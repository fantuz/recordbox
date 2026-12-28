//! HELIX's core, rekordbox's `HelixCore` (constructor 0x1029f7f28, `processEffect`
//! 0x1029f8630, `updateParameter` 0x1029f8e40, `turnOnEffect` 0x1029f8f88, `turnOffEffect`
//! 0x1029f91c0), on two `RingBuffer`s (`getMemory` 0x1029881c0, `readByIntervalSamplesWithLerp`
//! 0x102988db8).
//!
//! States (a1+144): 0 off (the sound passes), 1 recording, 2 looping, 3 changing speed,
//! 4 re-recording at the new length.
//! - 1: the input, through a gate that opens over 3.3333 ms from the turn-on, is written to
//!   loop A until A holds TIME (whole frames, rounded); the sound passes unchanged.
//! - 2: each frame A's frame is replaced by input x IN + loop x KEEP (both `SmoothFloat`s of
//!   3.3333 ms: KEEP made at 0, IN at 1 at the turn-on), which is also the output.
//! - 3 (TIME changed: the new length goes to loop B): A is played (linear interpolation) at a
//!   speed that every (int)(fs x 0.00033333) frames (16 at 48 kHz) is multiplied by
//!   2^(+-1 / round((V x 1.78 or 1.38 + 0.01) x fs / 16)) until it reaches old / new length
//!   (V: TRACK SPEED); above twice the speed the loop is at 1 / (speed - 1), at least 0.25.
//!   Nothing is written.
//! - 4: A plays on at that speed and input x IN + loop x KEEP is written to B; once B is full,
//!   B becomes the loop at speed 1 (state 2), unless KEEP is 1 (the loop fully held), when B
//!   is recorded again.
//!
//! The two loops are the two halves of the caller's delay line.
//! Live reads above normal speed use a wider, weighted sample window unless
//! rekordbox parity is enabled. Loop lengths and speed steps stay the same.

use crate::fx::lazy_stereo::StereoLine;
use crate::fx_lfo::Sf;

#[derive(Clone, Copy)]
pub struct HelixCore {
    rate: f32,
    pub state: u8,
    /// Last TIME seen (148); each loop's TIME (ms), frames and frames written (168 .. 176,
    /// 180 .. 188).
    last_ms: f32,
    a_ms: f32,
    a_len: usize,
    a_written: usize,
    b_ms: f32,
    b_len: usize,
    b_written: usize,
    /// Which half of the line is loop A; read (a double, as `RingBuffer`'s) and write places.
    a_half: usize,
    a_r: f64,
    splice: crate::fx::RepeatSplice,
    splice_next: bool,
    a_w: usize,
    b_w: usize,
    /// Speed (152), its step factor (156), frames per step (160) and left of the step (164).
    pub speed: f32,
    mult: f32,
    mult_set: bool,
    step: i32,
    step_left: i32,
    /// KEEP (224), IN (240), the recording gate (256).
    keep: Sf,
    inp: Sf,
    gate: Sf,
    anti_alias: Sf,
    keep_v: f32,
    v: f32,
}

// Both write heads start at zero and are reset or clamped on length
// changes. The integer read head is bounded before it reaches this path.
#[inline]
fn next_index(index: usize, len: usize) -> usize {
    debug_assert!(index < len);
    if index + 1 == len {
        0
    } else {
        index + 1
    }
}

impl HelixCore {
    pub fn new(rate: f32) -> HelixCore {
        let mut h = HelixCore {
            rate,
            state: 0,
            last_ms: 10.0,
            a_ms: 10.0,
            a_len: 1,
            a_written: 0,
            b_ms: 10.0,
            b_len: 1,
            b_written: 0,
            a_half: 0,
            a_r: 0.0,
            splice: Default::default(),
            splice_next: false,
            a_w: 0,
            b_w: 0,
            speed: 1.0,
            mult: 1.0,
            mult_set: false,
            step: 16,
            step_left: 0,
            keep: Sf::new(rate),
            inp: Sf::new(rate),
            gate: crate::fx_rev::new_gate(rate),
            anti_alias: Sf::new(rate),
            keep_v: 0.0,
            v: 0.5,
        };
        h.set_rate(rate);
        h
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
        self.step = (((rate.trunc() * 0.00033333) as f64).round() as i32).max(1);
        for s in [&mut self.keep, &mut self.inp] {
            s.set_rate(rate);
            s.set_time(3.3333);
        }
        self.keep.reset(0.0);
        self.inp.reset(1.0);
        self.gate = crate::fx_rev::new_gate(rate);
        self.anti_alias.set_rate(rate);
        self.state = 0;
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// Fade a preference change only while the two reads can differ.
    pub(crate) fn set_anti_alias(&mut self, enabled: bool) {
        let target = if enabled { 1.0 } else { 0.0 };
        if matches!(self.state, 3 | 4) && self.speed > 1.0 {
            self.anti_alias.set_target(target);
        } else {
            self.anti_alias.reset(target);
        }
    }

    /// Frames for a TIME (`(ms x 0.001) x trunc(fs)`, rounded), within a half of the line.
    fn frames(&self, ms: f32, half: usize) -> usize {
        (((ms * 0.001) * self.rate.trunc()) as f64)
            .round()
            .clamp(1.0, (half - 2) as f64) as usize
    }

    /// `turnOnEffect`: recording from the start of A, both loops at TIME.
    pub fn turn_on(&mut self, ms: f32, keep: f32, inp: f32, half: usize) {
        if self.state != 0 {
            return;
        }
        self.state = 1;
        self.last_ms = ms;
        self.a_ms = ms;
        self.a_len = self.frames(ms, half);
        self.b_ms = ms;
        self.b_len = self.a_len;
        self.a_r = 0.0;
        self.splice = Default::default();
        self.splice_next = false;
        self.a_w = 0;
        self.b_w = 0;
        self.a_written = 0;
        self.b_written = 0;
        self.gate.reset(0.0);
        self.gate.set_target(1.0);
        self.keep.reset(0.0);
        self.keep.set_target(keep);
        self.inp.reset(1.0);
        self.inp.set_target(inp);
        self.step_left = 0;
        self.speed = 1.0;
    }

    /// `turnOffEffect`.
    pub fn turn_off(&mut self) {
        self.state = 0;
    }

    /// `updateParameter` at a block's start: TIME (ms), KEEP, IN and TRACK SPEED.
    pub fn begin(&mut self, ms: f32, keep: f32, inp: f32, v: f32, half: usize) {
        self.v = v;
        self.mult_set = false;
        if ms != self.last_ms {
            match self.state {
                2..=4 => {
                    // (`getMemory` on B: its places back to 0.)
                    self.b_ms = ms;
                    self.b_len = self.frames(ms, half);
                    self.b_w = 0;
                }
                1 => {
                    self.a_ms = ms;
                    self.a_len = self.frames(ms, half);
                    // (`getMemory` sets A's places to 0; the write place is put back when it is
                    // inside the new length.)
                    let w = self.a_w;
                    self.a_r = 0.0;
                    self.a_w = if w < self.a_len { w } else { 0 };
                    if self.a_len < self.a_written {
                        self.state = 2;
                    }
                }
                _ => {}
            }
            self.last_ms = ms;
        }
        self.keep_v = keep;
        self.keep.set_target(keep);
        self.inp.set_target(inp);
    }

    #[inline]
    fn read_lerp(&self, line: &StereoLine<'_>, half: usize) -> [f32; 2] {
        let i = self.a_r as usize;
        let t = (self.a_r - i as f64) as f32;
        let j = if i + 1 >= self.a_len { 0 } else { i + 1 };
        let base = self.a_half * half;
        let a = line.at(base + i.min(self.a_len - 1));
        let b = line.at(base + j);
        [a[0] - t * a[0] + b[0] * t, a[1] - t * a[1] + b[1] * t]
    }

    /// Widen the linear interpolation triangle in proportion to the number
    /// of input frames traversed per output frame. Wrap both sides inside A,
    /// including while B is being written. One TIME sweep covers up to 16x.
    #[inline]
    fn read_loop(&mut self, line: &StereoLine<'_>, half: usize) -> [f32; 2] {
        let mix = self.anti_alias.take();
        if mix == 0.0 || self.speed <= 1.0 {
            return self.read_lerp(line, half);
        }
        let width = self.speed.min(16.0);
        let base = self.a_half * half;
        let mut left = (self.a_r as usize).min(self.a_len - 1);
        let mut right = next_index(left, self.a_len);
        let frac = (self.a_r - left as f64) as f32;
        let mut sum = [0.0; 2];
        let mut weight = 0.0;
        for n in 0..width.ceil() as usize {
            let remaining = width - n as f32;
            let a = (remaining - frac).max(0.0);
            let b = (remaining - (1.0 - frac)).max(0.0);
            let x = line.at(base + left);
            let y = line.at(base + right);
            for c in 0..2 {
                sum[c] += a * x[c] + b * y[c];
            }
            weight += a + b;
            left = if left == 0 { self.a_len - 1 } else { left - 1 };
            right = next_index(right, self.a_len);
        }
        let filtered = sum.map(|x| x / weight);
        if mix == 1.0 {
            return filtered;
        }
        let direct = self.read_lerp(line, half);
        std::array::from_fn(|c| direct[c] + (filtered[c] - direct[c]) * mix)
    }

    #[inline]
    fn speed_gain(&self) -> f32 {
        if self.speed > 2.0 {
            (1.0 / (self.speed - 1.0)).max(0.25)
        } else {
            1.0
        }
    }

    /// One frame of input `x`; `last` marks the block's last frame (rekordbox checks the
    /// speed at the end of each piece it reads, also one the block cuts short). `line` is the
    /// delay line (two halves of `half` frames, stereo interleaved).
    #[inline]
    pub fn frame(
        &mut self,
        line: &mut StereoLine<'_>,
        half: usize,
        x: [f32; 2],
        last: bool,
    ) -> [f32; 2] {
        let join = std::mem::take(&mut self.splice_next);
        let next = self.frame_inner(line, half, x, last);
        let fade = if join {
            crate::fx::splice_frames(self.rate, self.a_len)
        } else {
            0
        };
        self.splice.frame(next, fade)
    }

    #[inline]
    fn frame_inner(
        &mut self,
        line: &mut StereoLine<'_>,
        half: usize,
        x: [f32; 2],
        last: bool,
    ) -> [f32; 2] {
        if half < 4 || line.frames() < half * 2 {
            return x;
        }
        if self.state == 2 && self.a_ms != self.b_ms {
            self.state = 3;
        } else if self.state == 4 && self.speed != self.a_ms / self.b_ms {
            self.state = 3;
        }
        match self.state {
            1 => {
                let g = self.gate.take();
                line.put(self.a_half * half + self.a_w, [x[0] * g, x[1] * g]);
                self.a_w = next_index(self.a_w, self.a_len);
                self.a_written += 1;
                if self.a_written >= self.a_len {
                    self.state = 2;
                    self.splice_next = true;
                }
                x
            }
            2 => {
                let (kg, ig) = (self.keep.take(), self.inp.take());
                let i = (self.a_r as usize).min(self.a_len - 1);
                let base = self.a_half * half;
                let a = line.at(base + i);
                let y = [a[0] * kg + x[0] * ig, a[1] * kg + x[1] * ig];
                line.put(base + self.a_w, y);
                self.splice_next = i + 1 == self.a_len;
                self.a_r = next_index(i, self.a_len) as f64;
                self.a_w = next_index(self.a_w, self.a_len);
                y
            }
            3 => {
                let target = self.a_ms / self.b_ms;
                if !self.mult_set {
                    self.mult_set = true;
                    if self.speed == target {
                        self.to_record_b();
                        return self.frame_inner(line, half, x, last);
                    }
                    let (dir, k) = if self.speed < target {
                        (1.0f32, 1.78f32)
                    } else {
                        (-1.0, 1.38)
                    };
                    self.mult = (dir
                        / (((self.v * k + 0.01) * self.rate.trunc()) / self.step as f32).round())
                    .exp2();
                }
                if self.step_left <= 0 {
                    self.speed *= self.mult;
                    self.step_left = self.step;
                }
                self.step_left -= 1;
                let g = self.speed_gain();
                let (kg, ig) = (self.keep.take(), self.inp.take());
                let s = self.read_loop(line, half);
                self.advance_read();
                let y = [x[0] * ig + s[0] * g * kg, x[1] * ig + s[1] * g * kg];
                if self.step_left == 0 || last {
                    let up = self.mult > 1.0;
                    if (up && target <= self.speed) || (!up && self.speed <= target) {
                        self.speed = target;
                        self.to_record_b();
                    }
                }
                y
            }
            4 => {
                let g = self.speed_gain();
                let (kg, ig) = (self.keep.take(), self.inp.take());
                let s = self.read_loop(line, half);
                self.advance_read();
                let y = [x[0] * ig + s[0] * g * kg, x[1] * ig + s[1] * g * kg];
                line.put((1 - self.a_half) * half + self.b_w, y);
                self.b_w = next_index(self.b_w, self.b_len);
                self.b_written += 1;
                if self.b_written >= self.b_len {
                    if self.keep_v == 1.0 {
                        self.b_written = 0;
                    } else {
                        // B becomes the loop, at speed 1, from its start.
                        self.a_half = 1 - self.a_half;
                        self.a_ms = self.b_ms;
                        self.a_len = self.b_len;
                        self.a_written = self.b_written;
                        self.b_written = 0;
                        self.a_r = 0.0;
                        self.splice_next = true;
                        self.a_w = 0;
                        self.b_w = 0;
                        self.speed = 1.0;
                        self.state = 2;
                    }
                }
                y
            }
            _ => x,
        }
    }

    #[cfg(test)]
    fn frame_eager(
        &mut self,
        samples: &mut [f32],
        half: usize,
        x: [f32; 2],
        last: bool,
    ) -> [f32; 2] {
        let mut backing = crate::fx::lazy_stereo::History::eager_reference();
        self.frame(
            &mut StereoLine::eager_reference(samples, &mut backing),
            half,
            x,
            last,
        )
    }

    fn to_record_b(&mut self) {
        self.b_w = 0;
        self.b_written = 0;
        self.step_left = 0;
        self.state = 4;
    }

    #[inline]
    fn advance_read(&mut self) {
        self.a_r += self.speed as f64;
        if self.a_r >= self.a_len as f64 {
            self.splice_next = true;
            self.a_r -= self.a_len as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helix_fast_reads_reduce_foldback_and_pass_the_low_tone() {
        // Two independent tones. At the output rate the left would land at
        // 3/4 cycle per frame (folds to 1/4), the right at 1/16 (in band).
        use std::f64::consts::TAU;
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let half = rate / 5;
            for speed in [2.0, 2.5, 4.0, 8.0, 16.0] {
                let mut parity = HelixCore::new(rate as f32);
                parity.turn_on(160.0, 1.0, 0.0, half);
                let mut live = parity;
                live.set_anti_alias(true);
                let mut data = vec![f32::NAN; half * 4];
                for i in 0..parity.a_len {
                    let phase = TAU * i as f64 / f64::from(speed);
                    data[2 * i] = (phase * 0.75).sin() as f32;
                    data[2 * i + 1] = (phase / 16.0).sin() as f32;
                }
                // Measure the steady recapture stage, away from the join.
                for core in [&mut live, &mut parity] {
                    core.state = 4;
                    core.speed = speed;
                    core.a_r = 128.25;
                    core.begin(160.0 / speed, 1.0, 0.0, 0.0, half);
                    core.keep.reset(1.0);
                    core.inp.reset(0.0);
                }
                let mut filtered = data.clone();
                let mut energy = [[0.0_f64; 2]; 2];
                let ((), allocs) = crate::rt_guard::forbid_alloc(|| {
                    for n in 0..256 {
                        let a = parity.frame_eager(&mut data, half, [0.0; 2], n == 255);
                        let b = live.frame_eager(&mut filtered, half, [0.0; 2], n == 255);
                        assert_eq!(live.a_r, parity.a_r);
                        for c in 0..2 {
                            energy[0][c] += f64::from(a[c]).powi(2);
                            energy[1][c] += f64::from(b[c]).powi(2);
                        }
                    }
                });
                assert_eq!(allocs, 0);
                assert_eq!(live.state, 4);
                assert!(energy[0].iter().all(|&e| e > 1.0));
                let db = |c: usize| 10.0 * (energy[1][c] / energy[0][c]).log10();
                println!(
                    "{rate} Hz {speed}x foldback {:.2} dB, in band {:.2} dB",
                    db(0),
                    db(1)
                );
                assert!(db(0) < -15.0, "{rate} Hz {speed}x");
                assert!(db(1).abs() < 0.15, "{rate} Hz {speed}x");
            }
        }
    }

    #[test]
    fn helix_filter_wraps_within_the_playing_half_and_fades_to_parity() {
        let half = 64;
        let mut samples = vec![f32::NAN; 4 * half];
        let mut backing = crate::fx::lazy_stereo::History::eager_reference();
        let mut line = StereoLine::eager_reference(&mut samples, &mut backing);
        let mut h = HelixCore::new(48_000.0);
        h.a_len = 47;
        h.set_anti_alias(true);
        for side in [0, 1] {
            h.a_half = side;
            let dc = if side == 0 {
                [0.5, -0.25]
            } else {
                [-0.25, 0.5]
            };
            for i in 0..h.a_len {
                line.put(side * half + i, dc);
            }
            for speed in [0.25, 1.0, 1.125, 2.5, 16.0, 400.0] {
                h.speed = speed;
                for pos in [0.0, 0.25, 46.875] {
                    h.a_r = pos;
                    assert_eq!(h.read_loop(&line, half), dc);
                }
            }
        }
        h.state = 4;
        h.a_r = 1.0;
        line.put(half + 1, [0.75, -0.5]);
        for speed in [0.25, 1.0] {
            h.speed = speed;
            assert_eq!(h.read_loop(&line, half), h.read_lerp(&line, half));
        }
        h.speed = 2.0;
        let original = h.read_lerp(&line, half);
        let filtered = h.read_loop(&line, half);
        assert_ne!(filtered, original);
        h.set_anti_alias(false);
        assert_eq!(h.read_loop(&line, half), filtered);
        for _ in 1..h.anti_alias.n {
            let sample = h.read_loop(&line, half);
            assert!(sample[0] > filtered[0] && sample[0] < original[0]);
        }
        assert_eq!(h.read_loop(&line, half), original);
    }

    #[test]
    fn integer_heads_match_modulo_for_all_short_loops_and_long_boundaries() {
        for len in 1..=257 {
            for i in 0..len {
                assert_eq!(next_index(i, len), (i + 1) % len);
            }
        }
        for len in [44_100, 48_000, 96_000, 4 * 192_000] {
            for i in [0, len / 2, len - 2, len - 1] {
                assert_eq!(next_index(i, len), (i + 1) % len);
            }
        }
    }

    #[test]
    fn loop_wrap_preserves_the_boundary_sample_then_reaches_the_loop_head() {
        for rate in [48_000, 96_000] {
            let mut core = HelixCore::new(rate as f32);
            let frames = rate / 100;
            let half = frames * 2;
            let mut storage = vec![0.0; half * 4];
            core.turn_on(10.0, 1.0, 0.0, half);
            let out: Vec<_> = (0..frames * 4)
                .map(|i| {
                    core.begin(10.0, 1.0, 0.0, 0.5, half);
                    let x = if i < frames / 2 {
                        0.8
                    } else if i < frames {
                        -0.8
                    } else {
                        0.0
                    };
                    core.frame_eager(&mut storage, half, [x, -x], true)
                })
                .collect();
            for at in [frames, 2 * frames, 3 * frames] {
                assert_eq!(out[at - 1], out[at], "no seam step at {at}");
            }
            let in_head = 2 * frames + crate::fx::splice_frames(rate as f32, frames) + 1;
            assert!(
                out[in_head][0] > 0.4,
                "retains a positive loop head: {:?}",
                out[in_head]
            );
        }
    }

    #[test]
    fn helix_logical_reset_matches_eager_through_recapture_and_switches() {
        for rate in [48_000.0, 192_000.0] {
            let half = rate as usize / 10;
            let mut raw = vec![f32::NAN; 4 * half];
            let mut zeroed = vec![0.0; 4 * half];
            let mut tags = crate::fx::lazy_stereo::History::try_new(half * 2).unwrap();
            let mut actual = HelixCore::new(rate);
            let mut expected = HelixCore::new(rate);
            for step in 0..2 {
                tags.reset();
                zeroed.fill(0.0);
                actual.turn_off();
                expected.turn_off();
                actual.turn_on(17.0, 0.74, 0.25, half);
                expected.turn_on(17.0, 0.74, 0.25, half);
                actual.set_anti_alias(step == 1);
                expected.set_anti_alias(step == 1);
                let mut visited = 0u8;
                for (ms, blocks) in [(17.0, 42), (11.0, 115), (21.0, 115)] {
                    for k in 0..blocks {
                        let count = [17, 65, 128, 240][k % 4];
                        actual.begin(ms, 0.74, 0.25, 0.0, half);
                        expected.begin(ms, 0.74, 0.25, 0.0, half);
                        let mut view = tags.view(&mut raw);
                        let ((), allocs) = crate::rt_guard::forbid_alloc(|| {
                            for i in 0..count {
                                let x = ((i + 11 * k + step) % 73) as f32 / 128.0;
                                let a =
                                    actual.frame(&mut view, half, [x, -0.5 * x], i + 1 == count);
                                let b = expected.frame_eager(
                                    &mut zeroed,
                                    half,
                                    [x, -0.5 * x],
                                    i + 1 == count,
                                );
                                assert_eq!(
                                    a.map(f32::to_bits),
                                    b.map(f32::to_bits),
                                    "{rate} Hz, TIME {ms}, step {step}"
                                );
                                visited |= 1 << actual.state;
                            }
                        });
                        assert_eq!(allocs, 0);
                    }
                }
                assert_eq!(
                    visited & 0x1e,
                    0x1e,
                    "cover record, loop, retime and recapture"
                );
            }
            assert!(
                raw.iter().any(|v| v.is_nan()),
                "untouched pages have not been scrubbed"
            );
        }
    }

    /// Recording passes the sound, the loop then mixes KEEP x loop + IN x input and writes it
    /// back; a new TIME plays the loop faster in 16-frame steps and records the new length.
    #[test]
    fn helix_core_records_loops_and_changes_speed_as_rekordbox() {
        let rate = 48000.0;
        let half = 48000 * 4;
        let mut line = vec![0.0f32; half * 4];
        let mut h = HelixCore::new(rate);
        assert_eq!(h.step, 16);
        // 10 ms = 480 frames.
        h.turn_on(10.0, 0.5, 0.5, half);
        let mut out = Vec::new();
        for i in 0..2000 {
            if i % 512 == 0 {
                h.begin(10.0, 0.5, 0.5, 0.5, half);
            }
            out.push(h.frame_eager(&mut line, half, [1.0, 1.0], i % 512 == 511)[0]);
            if i == 100 {
                assert!(
                    line[2] > 0.0 && line[2] < 0.01 && (line[200] - 0.625).abs() < 0.01,
                    "the gate opens from 0 over 3.3333 ms: {} {}",
                    line[2],
                    line[200]
                );
            }
        }
        assert_eq!(out[100], 1.0, "recording passes the sound");
        // First frame of the loop: KEEP from 0, IN from 1 (`take` gives the value, then steps).
        assert!(
            (out[480] - (line[0] * 0.0 + 1.0)).abs() < 0.01 || out[480] > 0.9,
            "{}",
            out[480]
        );
        assert_eq!(h.state, 2);
        // TIME 5 ms: speed up to 2 in steps; V 0.5: 2^(1 / round(0.9 x 48000 / 16)) a step.
        h.begin(5.0, 0.5, 0.5, 0.5, half);
        let m = (1.0f32 / ((0.5f32 * 1.78 + 0.01) * 48000.0 / 16.0).round()).exp2();
        h.frame_eager(&mut line, half, [0.0, 0.0], false);
        assert_eq!(h.state, 3);
        assert!(
            (h.speed - m).abs() < 1e-7,
            "first step at once: {} {}",
            h.speed,
            m
        );
        let mut n = 1;
        while h.state == 3 && n < 200000 {
            if n % 512 == 0 {
                h.begin(5.0, 0.5, 0.5, 0.5, half);
            }
            h.frame_eager(&mut line, half, [0.0, 0.0], n % 512 == 511);
            n += 1;
        }
        assert_eq!((h.state, h.speed), (4, 2.0));
        // An octave in (0.5 x 1.78 + 0.01) s = 43200 frames, in 16-frame steps.
        assert!((n as i32 - 43200).abs() <= 32, "{n}");
        for i in 0..240 {
            h.frame_eager(&mut line, half, [0.0, 0.0], i == 239);
        }
        assert_eq!(
            (h.state, h.speed, h.a_len),
            (2, 1.0, 240),
            "B is the loop at speed 1"
        );
    }
}
