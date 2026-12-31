//! rekordbox's reverse echoes, ported from the 7.2.19 arm64 binary: `ReverseDelayModule`
//! (0x1029914bc .. 0x1029920dc), the mono `DelayModule` (0x10298f6c0 .. 0x1029901e4) on the
//! `RingBuffer` it reads and writes (0x102987fe4 .. 0x102989808), `ReverseEchoCore`
//! (0x1029baf6c .. 0x1029bbfd4: REV DELAY, and the REV button of ECHO, LOW CUT ECHO and
//! PING PONG) and `PitchReverseEchoCore` (0x1029b9190 .. 0x1029b9d8c: PITCH ECHO's REV).
//!
//! A reverse line reads backwards from the newest frame while the input is written forwards,
//! so it plays the sound before the read point reversed. Its read gate (`SignalGate`,
//! 3.3333 ms) opens once a delay time has been written; a restart (`playHead`, from the beat
//! quantizer, or by itself every delay time when the core "runs itself") or a new delay time
//! closes the gate, jumps back to the newest frame once it is shut and opens it again; it also
//! jumps when reading on would meet the writing (`2 x read > ring - block`).
//!
//! rekordbox runs these a block at a time. A block's output only depends on what was written
//! before it (the reverse line reads behind the write point, the echo line at least a delay
//! back), so here each block is worked out when its first frame comes and the input is
//! written a frame at a time: the same numbers, driven by `crate::fx::Slot`'s frame loop.
//! Nothing here allocates after `RevFx::new`.

use crate::fx_lfo::Sf;

const EPS: f32 = 1.1920929e-7;
/// Longest reverse and forward echo delay in milliseconds.
pub const MAX_MS: f32 = 4000.0;
/// The longest block (the audio buffers are at most this long).
const BLOCK_CAP: usize = 8192;
/// The most restarts one call can hold (a delay is at least 6.6 ms).
const CHUNKS: usize = 48;

/// `(int)(float)((float)(ms * 0.001) * rate)`.
#[inline]
fn frames_of(ms: f32, rate: f32) -> i32 {
    ((ms * 0.001) * rate) as i32
}

/// Advance a silent FX+ lane's controls exactly as for audible samples.
/// Once a ramp settles, even a long block takes no further iterations.
pub(crate) fn advance_ramp(g: &mut Sf, frames: usize) {
    for _ in 0..frames.min(g.left.max(0) as usize) {
        g.take();
    }
}

/// Write the same zero history as a silent core, including after a logical
/// reset that may have left old audio in the physical ring.
fn write_silence(buf: &mut [f32], w: &mut i64, valid: &mut usize, n: usize) {
    let start = *w as usize;
    let first = n.min(buf.len() - start);
    buf[start..start + first].fill(0.0);
    buf[..n - first].fill(0.0);
    *valid = (*valid + n).min(buf.len());
    *w = ((start + n) % buf.len()) as i64;
}

/// Convert usable frames to milliseconds without letting a tap wrap to newer input.
pub(crate) fn max_line_ms(rate: f32, usable_frames: usize) -> f32 {
    MAX_MS.min(usable_frames as f32 * 1000.0 / rate.max(1.0))
}

/// `SignalGate` states (`getState` 0x102979664) on its `SmoothFloat` (0 closed, 1 open).
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Gs {
    Closed,
    Open,
    Closing,
    Opening,
}

#[inline]
pub fn gate_state(g: &Sf) -> Gs {
    if g.on {
        if g.target.abs() < EPS {
            Gs::Closing
        } else {
            Gs::Opening
        }
    } else if g.cur.abs() < EPS {
        Gs::Closed
    } else {
        Gs::Open
    }
}

/// A `SignalGate` of 3.3333 ms at `rate` (`setSmoothingTime`), shut.
pub fn new_gate(rate: f32) -> Sf {
    let mut g = Sf::new(rate);
    g.set_time(3.3333);
    g.reset(0.0);
    g
}

struct ReverseRetime {
    old_rd: i64,
    step: i32,
}

/// `ReverseDelayModule` on one channel.
pub struct RevLine {
    buf: Vec<f32>,
    // Writes restart at index zero. Until the first wrap, the remaining tail reads as silence.
    valid: usize,
    size: i64,
    w: i64,
    /// The backward read subscript (whole frames: it only ever starts on one).
    rd: i64,
    rate: f32,
    /// Delay time (ms, frames), the one waiting for the gate to shut, a jump waiting for it.
    pub ms: f32,
    frames: i32,
    pend: bool,
    p_ms: f32,
    p_frames: i32,
    jump: bool,
    retime: Option<ReverseRetime>,
    requested: Option<(f32, i32)>,
    pub gate: Sf,
    /// A delay time has been read since the clear (`f168`), the longest one (`f169`), the
    /// frames counted for those (`f172`) and read since the last jump (`f176`).
    ready: bool,
    full: bool,
    written: i32,
    count: i32,
}

impl RevLine {
    #[cfg(test)]
    fn new() -> RevLine {
        Self::try_new_at(48_000).expect("FX storage")
    }

    fn try_new_at(rate: usize) -> Option<RevLine> {
        let capacity = 8 * rate + 5000;
        Some(RevLine {
            buf: crate::fx::try_fx_buffer(capacity)?,
            valid: 0,
            size: capacity as i64,
            w: 0,
            rd: 0,
            rate: 48000.0,
            ms: 50.0,
            frames: 2400,
            pend: false,
            p_ms: 50.0,
            p_frames: 2400,
            jump: false,
            gate: new_gate(48000.0),
            ready: false,
            full: false,
            written: 0,
            count: 0,
            retime: None,
            requested: None,
        })
    }

    /// The constructor's state at `rate` (`ReverseDelayModule(rate, block, 4000)`), then `reset`.
    fn setup(&mut self, rate: f32) {
        self.rate = rate;
        self.size = ((2 * frames_of(MAX_MS, rate) + 5000) as i64).clamp(16, self.buf.len() as i64);
        self.ms = 50.0;
        self.frames = (rate * 0.05) as i32;
        self.p_ms = self.ms;
        self.p_frames = self.frames;
        self.gate = new_gate(rate);
        self.reset();
    }

    /// `reset` 0x1029919f4 (the ring is also cleared: in recordbox one line serves several
    /// effects).
    fn reset(&mut self) {
        if self.pend {
            self.ms = self.p_ms;
            self.frames = self.p_frames;
        }
        self.valid = 0;
        self.w = 0;
        self.rd = self.size - 1;
        self.count = 0;
        self.retime = None;
        self.requested = None;
        self.pend = false;
        self.jump = false;
        self.gate.reset(0.0);
        self.ready = false;
        self.full = false;
        self.written = 0;
    }

    /// The gate's smoothing time as set (whole frames).
    fn gate_ms(&self) -> f32 {
        self.gate.n as f32 * (1000.0 * (1.0 / self.rate))
    }

    /// `setDelayTime(ms, smooth)` 0x102991a68: refused over 4 s or under twice the gate time.
    pub fn set_delay(&mut self, ms: f32, smooth: bool) {
        self.requested = None;
        self.retime = None;
        if ms <= 0.0 || (ms >= MAX_MS && (ms - MAX_MS).abs() >= EPS) {
            return;
        }
        let lo = self.gate_ms() + self.gate_ms();
        if lo >= ms {
            return;
        }
        let v = ms.max(lo).min(max_line_ms(
            self.rate,
            (self.size as usize).saturating_sub(5000) / 2,
        ));
        if smooth {
            let cur = if self.pend { self.p_ms } else { self.ms };
            if (v - cur).abs() >= EPS {
                self.pend = true;
                self.p_ms = v;
                self.p_frames = frames_of(v, self.rate);
                self.gate.set_target(0.0);
                self.jump = true;
            }
        } else {
            self.pend = false;
            if (v - self.ms).abs() >= EPS {
                self.ms = v;
                self.frames = frames_of(v, self.rate);
                self.p_ms = self.ms;
                self.p_frames = self.frames;
                self.to_head();
            }
        }
    }

    fn set_live_delay(&mut self, ms: f32) {
        // A periodic restart also closes the gate. Once the old delay is
        // playable, keep using it until a longer request has enough history.
        if self.pend || (!self.ready && self.gate.target == 0.0) {
            self.set_delay(ms, true);
            return;
        }
        if !(ms > 2.0 * self.gate_ms() && ms <= MAX_MS) {
            return;
        }
        let ms = ms.min(max_line_ms(
            self.rate,
            (self.size as usize).saturating_sub(5000) / 2,
        ));
        let frames = frames_of(ms, self.rate);
        self.requested = (frames != self.frames).then_some((ms, frames));
    }

    /// A reverse repeat starts at the newest frame. Start the second head
    /// only at a piece boundary, after the previous input has been written.
    fn start_retime(&mut self) -> bool {
        let Some((ms, frames)) = self.requested else {
            return false;
        };
        if self.retime.is_some()
            || self.valid < frames as usize
            || gate_state(&self.gate) != Gs::Open
        {
            return false;
        }
        self.retime = Some(ReverseRetime {
            old_rd: self.rd,
            step: 0,
        });
        self.requested = None;
        self.ms = ms;
        self.frames = frames;
        self.to_head();
        true
    }

    /// The read point back to the newest frame (`getValidSubscriptFloat(write, -1)`).
    fn to_head(&mut self) {
        self.rd = (self.w - 1).rem_euclid(self.size);
        self.count = 0;
        self.jump = false;
    }

    /// `jumpReadingPositionToHead(smooth)` 0x102992064.
    pub fn jump_to_head(&mut self, smooth: bool) {
        if smooth {
            // A coincident beat restart is already covered by the new head.
            if self.retime.is_some() {
                return;
            }
            self.gate.set_target(0.0);
            self.jump = true;
        } else {
            self.to_head();
            if self.pend {
                self.ms = self.p_ms;
                self.frames = self.p_frames;
                self.pend = false;
            }
        }
    }

    /// `getMaxAudioCallbackBlockSize` 0x102991e58.
    fn max_block(&self) -> i32 {
        let mut n = if self.pend {
            self.frames.min(self.p_frames)
        } else {
            self.frames
        };
        if let Some(fade) = &self.retime {
            n = n.min(self.gate.n - fade.step);
        } else if let Some((_, frames)) = self.requested {
            if self.valid < frames as usize {
                n = n.min(frames - self.valid as i32);
            }
            // A pending live tap waits for the restart gate to reopen.
            // End each ramp on a piece boundary so both the restart head
            // and the new tap see the right write cursor at any buffer size.
            match gate_state(&self.gate) {
                // to_head runs before this piece is written. Feed the last
                // closing frame separately, just like one-frame processing.
                Gs::Closing => n = n.min((self.gate.left - 1).max(1)),
                Gs::Opening => n = n.min(self.gate.left),
                _ => {}
            }
        }
        n
    }

    /// `read` 0x102991e78: `out.len()` frames backwards through the gate; `block` is the
    /// audio buffer's length (`processSampleNum`).
    fn read(&mut self, out: &mut [f32], block: i32) {
        self.read_block::<false>(out, block);
    }

    fn read_block<const SILENT: bool>(&mut self, out: &mut [f32], block: i32) {
        let full_frames = frames_of(
            max_line_ms(self.rate, (self.size as usize).saturating_sub(5000) / 2),
            self.rate,
        );
        let mut o = 0usize;
        let mut left = out.len() as i32;
        while left > 0 {
            let mut c = left;
            if gate_state(&self.gate) == Gs::Closing {
                c = c.min(self.gate.left.max(1));
            }
            if SILENT {
                advance_ramp(&mut self.gate, c as usize);
                self.rd = (self.rd - i64::from(c)).rem_euclid(self.size);
            } else {
                for out in &mut out[o..o + c as usize] {
                    let k = self.rd as usize;
                    let sample = if k < self.valid { self.buf[k] } else { 0.0 };
                    *out = sample * self.gate.take();
                    self.rd = if self.rd == 0 {
                        self.size - 1
                    } else {
                        self.rd - 1
                    };
                }
            }
            self.count += c;
            if !self.full {
                self.written += c;
                self.ready = self.written >= self.frames;
                self.full = self.written >= full_frames;
            }
            if self.size - (block as i64) < 2 * self.count as i64
                && gate_state(&self.gate) != Gs::Closed
            {
                self.gate.set_target(0.0);
                self.jump = true;
            }
            if gate_state(&self.gate) == Gs::Closed {
                if self.pend {
                    self.pend = false;
                    self.ms = self.p_ms;
                    self.frames = self.p_frames;
                    self.to_head();
                } else if self.jump {
                    self.to_head();
                }
            }
            left -= c;
            if self.full || self.ready {
                if gate_state(&self.gate) != Gs::Closing {
                    self.gate.set_target(1.0);
                }
            } else {
                self.gate.set_target(0.0);
            }
            o += c as usize;
        }
        if let Some(fade) = &mut self.retime {
            if SILENT {
                fade.step += out.len() as i32;
                fade.old_rd = (fade.old_rd - out.len() as i64).rem_euclid(self.size);
            } else {
                for sample in out {
                    let i = fade.old_rd as usize;
                    let old = if i < self.valid { self.buf[i] } else { 0.0 };
                    *sample = old + (*sample - old) * (fade.step as f32 / self.gate.n as f32);
                    fade.old_rd = if fade.old_rd == 0 {
                        self.size - 1
                    } else {
                        fade.old_rd - 1
                    };
                    fade.step += 1;
                }
            }
            if fade.step >= self.gate.n {
                self.retime = None;
            }
        }
    }

    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.w as usize] = crate::fx::finite_feedback(x);
        self.valid = (self.valid + 1).min(self.size as usize);
        self.w += 1;
        if self.w == self.size {
            self.w = 0;
        }
    }
}

struct DelayRetime {
    ms: f32,
    frames: i32,
    step: i32,
}

/// rekordbox's `DelayModule` on one channel (whole frames; the read gate shuts for a new
/// delay time, the time is taken once it is shut, and it opens once a delay has been read).
pub struct DLine {
    buf: Vec<f32>,
    // Writes restart at index zero. Until the first wrap, the remaining tail reads as silence.
    valid: usize,
    size: i64,
    w: i64,
    rd: i64,
    rate: f32,
    pub ms: f32,
    frames: i32,
    pend: bool,
    p_ms: f32,
    p_frames: i32,
    pub gate: Sf,
    ready: bool,
    full: bool,
    written: i32,
    retime: Option<DelayRetime>,
    request: Option<(f32, i32)>,
    steps: i32,
    step_gain: f32,
}

impl DLine {
    #[cfg(test)]
    pub(crate) fn new() -> DLine {
        Self::try_new_at(48_000).expect("FX storage")
    }

    pub(crate) fn try_new_at(rate: usize) -> Option<DLine> {
        let capacity = 4 * rate + 2500;
        Some(DLine {
            buf: crate::fx::try_fx_buffer(capacity)?,
            valid: 0,
            size: capacity as i64,
            w: 0,
            rd: 0,
            rate: 48000.0,
            ms: 50.0,
            frames: 2400,
            pend: false,
            p_ms: 50.0,
            p_frames: 2400,
            gate: new_gate(48000.0),
            ready: false,
            full: false,
            written: 0,
            retime: None,
            request: None,
            steps: 160,
            step_gain: 1.0 / 160.0,
        })
    }

    pub(crate) fn setup(&mut self, rate: f32) {
        self.rate = rate;
        self.size = ((frames_of(MAX_MS, rate) + 2500) as i64).clamp(16, self.buf.len() as i64);
        self.ms = 50.0;
        self.frames = (rate * 0.05) as i32;
        self.p_ms = self.ms;
        self.p_frames = self.frames;
        self.gate = new_gate(rate);
        self.steps = (rate / 300.0).round().max(1.0) as i32;
        self.step_gain = 1.0 / self.steps as f32;
        self.reset();
    }

    /// `reset` 0x10298fbcc.
    pub(crate) fn reset(&mut self) {
        if self.pend {
            self.ms = self.p_ms;
            self.frames = self.p_frames;
            self.pend = false;
        }
        self.retime = None;
        self.request = None;
        self.valid = 0;
        self.w = 0;
        self.set_read_delay(self.frames as f32);
        self.gate.reset(0.0);
        self.ready = false;
        self.full = false;
        self.written = 0;
    }

    /// `setReadSubscriptByDelaySampleNumber` 0x1029882f4.
    fn set_read_delay(&mut self, d: f32) {
        let mut r = self.w as f64 - d as f64;
        if r < 0.0 {
            r += self.size as f64;
        }
        self.rd = (r as i64).rem_euclid(self.size);
    }

    pub(crate) fn has_live_taps(&self) -> bool {
        self.request.is_some() || self.retime.is_some()
    }

    /// `setDelayTime(ms, smooth)` 0x10298fc28.
    pub fn set_delay(&mut self, ms: f32, smooth: bool) {
        if !(ms > 0.0 && (ms < MAX_MS || (ms - MAX_MS).abs() < EPS)) {
            return;
        }
        // A legacy gate change supersedes both taps. Otherwise a queued
        // live time can take over later, even when returning to the old time.
        self.retime = None;
        self.request = None;
        let v = ms.max(0.0).min(max_line_ms(
            self.rate,
            (self.size as usize).saturating_sub(2500),
        ));
        if smooth {
            let cur = if self.pend { self.p_ms } else { self.ms };
            if (v - cur).abs() >= EPS {
                self.pend = true;
                self.p_ms = v;
                self.p_frames = frames_of(v, self.rate);
                self.gate.set_target(0.0);
            }
        } else {
            self.pend = false;
            if (v - self.ms).abs() >= EPS {
                self.ms = v;
                self.frames = frames_of(v, self.rate);
                self.p_ms = self.ms;
                self.p_frames = self.frames;
                self.set_read_delay((v * 0.001 * self.rate).trunc());
            }
        }
    }

    /// Do not replace the start gate when a line has yet to produce wet signal.
    /// Once it opens, coalesce updates behind one fixed, bounded tap pair.
    pub(crate) fn set_live_delay(&mut self, ms: f32) {
        if !(ms > 0.0 && (ms < MAX_MS || (ms - MAX_MS).abs() < EPS)) {
            return;
        }
        if self.pend || self.gate.target == 0.0 {
            self.set_delay(ms, true);
            return;
        }
        let ms = ms.min(max_line_ms(
            self.rate,
            (self.size as usize).saturating_sub(2500),
        ));
        let frames = frames_of(ms, self.rate).max(1);
        let target = self.retime.as_ref().map_or(self.frames, |t| t.frames);
        self.request = (frames != target).then_some((ms, frames));
    }

    /// `getMaxAudioCallbackBlockSize` 0x10298ff24.
    pub(crate) fn max_block(&self) -> i32 {
        let mut n = if self.pend {
            self.frames.min(self.p_frames)
        } else {
            self.frames
        };
        if let Some(t) = &self.retime {
            n = n.min(t.frames);
        }
        if let Some((_, frames)) = self.request {
            n = n.min(frames);
        }
        n
    }

    /// `read` 0x10298ff44: `out.len()` frames through the gate.
    pub(crate) fn read(&mut self, out: &mut [f32]) {
        self.read_block::<false>(out);
    }

    /// For a known-empty FX+ line, keep the gate, tap and write position warm.
    pub(crate) fn advance_silent(&mut self, scratch: &mut [f32]) {
        self.read_block::<true>(scratch);
        write_silence(
            &mut self.buf[..self.size as usize],
            &mut self.w,
            &mut self.valid,
            scratch.len(),
        );
    }

    fn read_block<const SILENT: bool>(&mut self, out: &mut [f32]) {
        let a3 = out.len() as i32;
        let full_frames = frames_of(
            max_line_ms(self.rate, (self.size as usize).saturating_sub(2500)),
            self.rate,
        );
        let mut left = a3;
        let mut o = 0usize;
        while left > 0 {
            let mut lim = self.frames;
            if gate_state(&self.gate) == Gs::Closing && lim >= self.gate.left {
                lim = self.gate.left;
            }
            let c = lim.min(left).max(1);
            let part = &mut out[o..o + c as usize];
            if self.retime.is_none() && self.request.is_none() {
                if SILENT {
                    advance_ramp(&mut self.gate, c as usize);
                    self.rd = (self.rd + i64::from(c)) % self.size;
                } else {
                    for out in part {
                        let k = self.rd as usize;
                        let sample = if k < self.valid { self.buf[k] } else { 0.0 };
                        *out = sample * self.gate.take();
                        self.rd += 1;
                        if self.rd == self.size {
                            self.rd = 0;
                        }
                    }
                }
            } else {
                // Even a muted line can be waiting for history or finishing
                // a crossfade. Advance both tap clocks without fetching
                // samples, mixing them or writing unused scratch output.
                if SILENT {
                    advance_ramp(&mut self.gate, c as usize);
                }
                for (j, out) in part.iter_mut().enumerate() {
                    let at = (o + j) as i64;
                    if self.retime.is_none() {
                        if let Some((ms, frames)) = self.request {
                            // The pre-read piece is no longer than either tap, so history
                            // must already exist when the new tap first becomes audible.
                            if self.valid as i64 + at >= i64::from(frames) {
                                self.request = None;
                                self.retime = Some(DelayRetime {
                                    ms,
                                    frames,
                                    step: 0,
                                });
                            }
                        }
                    }
                    let k = self.rd as usize;
                    let mut sample = if !SILENT && k < self.valid {
                        self.buf[k]
                    } else {
                        0.0
                    };
                    if let Some(t) = &mut self.retime {
                        let mut k = self.w + at - i64::from(t.frames);
                        if k < 0 {
                            k += self.size;
                        }
                        if k >= self.size {
                            k -= self.size;
                        }
                        if t.step == self.steps {
                            if !SILENT {
                                sample = self.buf[k as usize];
                            }
                            self.rd = k;
                            self.ms = t.ms;
                            self.frames = t.frames;
                            self.retime = None;
                        } else {
                            if !SILENT && t.step > 0 {
                                sample += (self.buf[k as usize] - sample)
                                    * (t.step as f32 * self.step_gain);
                            }
                            t.step += 1;
                        }
                    }
                    if !SILENT {
                        *out = sample * self.gate.take();
                    }
                    self.rd += 1;
                    if self.rd == self.size {
                        self.rd = 0;
                    }
                }
            }
            if !self.full {
                // (rekordbox counts the whole call's length here, once a piece.)
                self.written += a3;
                self.ready = self.written >= self.frames;
                if self.written >= full_frames {
                    self.full = true;
                }
            }
            left -= c;
            if self.pend && gate_state(&self.gate) == Gs::Closed {
                self.ms = self.p_ms;
                self.frames = self.p_frames;
                self.set_read_delay((left - a3 + self.p_frames) as f32);
                self.pend = false;
            }
            if self.full || self.ready {
                if gate_state(&self.gate) != Gs::Closing {
                    self.gate.set_target(1.0);
                }
            } else {
                self.gate.set_target(0.0);
            }
            o += c as usize;
        }
    }

    /// `write` of one frame, as the echo cores call it every frame: the same store without the
    /// slice loop around it.
    #[inline]
    pub(crate) fn write1(&mut self, sample: f32) {
        if self.size <= 0 {
            return;
        }
        self.valid = (self.valid + 1).min(self.size as usize);
        self.buf[self.w as usize] = crate::fx::finite_feedback(sample);
        self.w += 1;
        if self.w == self.size {
            self.w = 0;
        }
    }

    pub(crate) fn write(&mut self, mut xs: &[f32]) {
        self.valid = (self.valid + xs.len()).min(self.size as usize);
        while !xs.is_empty() {
            let end = (self.size as usize - self.w as usize).min(xs.len());
            let (part, rest) = xs.split_at(end);
            for (target, &sample) in self.buf[self.w as usize..self.w as usize + end]
                .iter_mut()
                .zip(part)
            {
                *target = crate::fx::finite_feedback(sample);
            }
            self.w += end as i64;
            if self.w == self.size {
                self.w = 0;
            }
            xs = rest;
        }
    }
}

/// One stretch of a call between restarts: start, length, restart at its start.
#[derive(Clone, Copy, Default)]
struct Chunk {
    at: u32,
    len: u32,
    jump: bool,
}

/// Which core the lines are run as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RevMode {
    /// `ReverseEchoCore` without its echo lines (REV DELAY: the reverse sound alone).
    Plain,
    /// `ReverseEchoCore` with them (ECHO, LOW CUT ECHO, PING PONG): reverse + echo, the sum
    /// fed back into the echo line at the feedback.
    Echo,
    /// `PitchReverseEchoCore` (PITCH ECHO): one time for both sides, the sum through the
    /// pitch shifter before it is fed back.
    Pitch,
}

/// The lines and state of a reverse echo core for an effect slot (about 4.7 MB, made by the
/// interface thread for the slots that can run one).
pub struct RevFx {
    pub mode: RevMode,
    rate: f32,
    pub rev: [RevLine; 2],
    pub echo: [DLine; 2],
    /// The feedback smoothers (`SmoothFloat`, 3.3333 ms; PITCH: one for both sides).
    fb: [Sf; 2],
    ps: crate::fx_core::PitchShifter,
    /// Restart asked for (`f952` / `f953`; PITCH `f528`), runs itself (`f956` / `f964`;
    /// `f532`) and frames into its own turn (`f960` / `f968`; `f536`).
    play: [bool; 2],
    run_self: [bool; 2],
    count: [i32; 2],
    /// The call being played: its stretches per side, the next one, the frames left of the
    /// current one.
    plan: [[Chunk; CHUNKS]; 2],
    nplan: [usize; 2],
    next_chunk: [usize; 2],
    chunk_left: [u32; 2],
    block: i32,
    /// The block worked out (per side), where playing is in it and its length.
    out: [Vec<f32>; 2],
    tmp: [Vec<f32>; 2],
    pos: [usize; 2],
    len: [usize; 2],
    #[cfg(test)]
    skipped_reads: usize,
}

impl RevFx {
    #[cfg(test)]
    pub fn new() -> Box<RevFx> {
        Self::try_new_at(48_000).expect("FX storage")
    }

    pub fn try_new_at(rate: usize) -> Option<Box<RevFx>> {
        let mut f = Box::new(RevFx {
            mode: RevMode::Plain,
            rate: 48000.0,
            rev: [RevLine::try_new_at(rate)?, RevLine::try_new_at(rate)?],
            echo: [DLine::try_new_at(rate)?, DLine::try_new_at(rate)?],
            fb: [Sf::new(48000.0); 2],
            ps: crate::fx_core::PitchShifter::new(48000.0),
            play: [false; 2],
            run_self: [false; 2],
            count: [0; 2],
            plan: [[Chunk::default(); CHUNKS]; 2],
            nplan: [0; 2],
            next_chunk: [0; 2],
            chunk_left: [0; 2],
            block: 512,
            out: [vec![0.0; BLOCK_CAP], vec![0.0; BLOCK_CAP]],
            tmp: [vec![0.0; BLOCK_CAP], vec![0.0; BLOCK_CAP]],
            pos: [0; 2],
            len: [0; 2],
            #[cfg(test)]
            skipped_reads: 0,
        });
        f.setup(RevMode::Plain, 48000.0);
        Some(f)
    }

    /// Made as `mode` at `rate` (the constructor), then `reset` (`onCalledMakeSelected`).
    pub fn setup(&mut self, mode: RevMode, rate: f32) {
        self.mode = mode;
        if (self.rate - rate).abs() > 0.5 {
            self.ps.prepare(rate);
        }
        self.rate = rate;
        for c in 0..2 {
            self.rev[c].setup(rate);
            self.echo[c].setup(rate);
            self.fb[c] = Sf::new(rate);
            self.fb[c].set_time(3.3333);
            self.fb[c].reset(0.0);
        }
        self.play = [false; 2];
        self.run_self = [false; 2];
        self.count = [0; 2];
        self.reset();
    }

    /// `ReverseEchoCore::reset` 0x1029bb8cc / `PitchReverseEchoCore::reset` 0x1029b9cfc.
    pub fn reset(&mut self) {
        for c in 0..2 {
            self.echo[c].reset();
            self.rev[c].jump_to_head(true);
            self.rev[c].reset();
            let t = self.fb[c].target;
            self.fb[c].reset(t);
        }
        if self.mode == RevMode::Pitch {
            self.ps.reset();
        }
        self.play = [false; 2];
        self.count = [0; 2];
        self.nplan = [0; 2];
        self.next_chunk = [0; 2];
        self.chunk_left = [0; 2];
        self.pos = [0; 2];
        self.len = [0; 2];
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// `BeatFxDelay::onCalledTurnOn` 0x1029bd6f0: `playHead(1, 1)`, both sides.
    pub fn play_head_both(&mut self) {
        self.play = [true; 2];
    }

    /// `playHead` from the effect (`BeatFxEcho::playHead` / `BeatFxDelay::playHead`: each side
    /// that does not run itself; `BeatFxPitchEcho::playHead`: unless it runs itself).
    pub fn play_head(&mut self) {
        if self.mode == RevMode::Pitch {
            if !self.run_self[0] {
                self.play[0] = true;
            }
        } else {
            self.play = [!self.run_self[0], !self.run_self[1]];
        }
    }

    #[cfg(test)]
    pub fn begin_call(
        &mut self,
        len: usize,
        block: usize,
        ms: [f32; 2],
        fb: [f32; 2],
        run_self: [bool; 2],
        shift: f32,
    ) {
        self.begin_call_mode(len, block, ms, fb, run_self, shift, false);
    }

    /// The start of a call (`processEffect` over `len` frames of an audio buffer of `block`):
    /// `setRunningSelf`, `updateAndSetParameter` with each side's delay (ms) and feedback, and
    /// (PITCH) the shift (ratio - 1); then the call's restarts are laid out as rekordbox's
    /// order gives them (the left side's whole call first, then the right's).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_call_mode(
        &mut self,
        len: usize,
        block: usize,
        ms: [f32; 2],
        fb: [f32; 2],
        run_self: [bool; 2],
        shift: f32,
        live: bool,
    ) {
        self.block = block as i32;
        let len = len.min(BLOCK_CAP * 64) as i32;
        // (A call cut short leaves nothing behind.)
        self.pos = self.len;
        self.chunk_left = [0; 2];
        self.next_chunk = [0; 2];
        match self.mode {
            RevMode::Pitch => {
                // `setRunningSelf(bool)` 0x1029b9d8c, then `updateAndSetParameter` 0x1029b9938.
                if self.run_self[0] != run_self[0] {
                    self.run_self = [run_self[0]; 2];
                    self.count[0] = 0;
                }
                if live {
                    for c in 0..2 {
                        self.echo[c].set_live_delay(ms[0]);
                        self.rev[c].set_live_delay(ms[0]);
                    }
                } else if self.needs_gated_time(0, ms[0]) {
                    for c in 0..2 {
                        self.echo[c].set_delay(ms[0], true);
                        self.rev[c].set_delay(ms[0], true);
                    }
                }
                self.fb[0].set_target(fb[0]);
                if live {
                    self.ps.set_live_shift(shift);
                } else {
                    self.ps.set_shift(shift);
                }
                // `processEffect` 0x1029b9a04: running itself, a restart every delay time
                // (the echo line's).
                let (mut at, mut left, mut n) = (0i32, len, 0usize);
                if self.run_self[0] {
                    while left > 0 {
                        let per = if live {
                            self.rev[0].frames
                        } else {
                            frames_of(self.echo[0].ms, self.rate)
                        };
                        let c = left.min(per - self.count[0]);
                        if c >= 1 {
                            self.push(0, &mut n, at, c);
                            at += c;
                            left -= c;
                            self.count[0] += c;
                            if self.count[0] != per {
                                continue;
                            }
                        }
                        self.count[0] = 0;
                        self.play[0] = true;
                    }
                } else if left > 0 {
                    self.push(0, &mut n, 0, left);
                }
                self.nplan[0] = n;
            }
            _ => {
                // `setRunningSelf(bool, bool)` 0x1029bbfd4.
                for c in 0..2 {
                    if self.run_self[c] != run_self[c] {
                        self.run_self[c] = run_self[c];
                        self.count[c] = 0;
                    }
                }
                // `updateAndSetParameter` 0x1029bb954: with echo lines a time equal to the
                // echo line's current one is not passed on.
                for c in 0..2 {
                    if live {
                        self.rev[c].set_live_delay(ms[c]);
                        if self.mode == RevMode::Echo {
                            self.echo[c].set_live_delay(ms[c]);
                        }
                    } else if self.mode == RevMode::Echo {
                        if self.needs_gated_time(c, ms[c]) {
                            self.echo[c].set_delay(ms[c], true);
                            self.rev[c].set_delay(ms[c], true);
                        }
                    } else {
                        self.rev[c].set_delay(ms[c], true);
                    }
                    self.fb[c].set_target(fb[c]);
                }
                // `processEffect` 0x1029bba90: each side running itself restarts every one of
                // its delay times (`playHead(1, 0)` for the left, `(0, 1)` for the right).
                for c in 0..2 {
                    let (mut at, mut left, mut n) = (0i32, len, 0usize);
                    if self.run_self[c] {
                        while left > 0 {
                            let per = frames_of(self.rev[c].ms, self.rate);
                            let k = left.min(per - self.count[c]);
                            if k >= 1 {
                                self.push(c, &mut n, at, k);
                                at += k;
                                left -= k;
                                self.count[c] += k;
                                if self.count[c] != per {
                                    continue;
                                }
                            }
                            self.count[c] = 0;
                            self.play[c] = true;
                            // Both live channels can end a period at this same
                            // callback boundary. Keep the other restart queued.
                            if !live {
                                self.play[1 - c] = false;
                            }
                        }
                    } else if left > 0 {
                        self.push(c, &mut n, 0, left);
                    }
                    self.nplan[c] = n;
                }
            }
        }
    }

    fn needs_gated_time(&self, c: usize, ms: f32) -> bool {
        (ms - self.echo[c].ms).abs() >= EPS
            || self.echo[c].has_live_taps()
            || self.rev[c].requested.is_some()
            || self.rev[c].retime.is_some()
    }

    /// One `processEffectInternal` call in the plan: it takes the restart asked for so far.
    fn push(&mut self, c: usize, n: &mut usize, at: i32, len: i32) {
        let jump = std::mem::replace(&mut self.play[c], false);
        if *n < CHUNKS {
            self.plan[c][*n] = Chunk {
                at: at as u32,
                len: len as u32,
                jump,
            };
            *n += 1;
        } else {
            // (More restarts than a call can hold: the last stretch runs on.)
            let p = &mut self.plan[c][CHUNKS - 1];
            p.len = (at as u32 + len as u32).saturating_sub(p.at);
            p.jump |= jump;
        }
    }

    /// A new reverse head starts a new automatic period. Replace only the
    /// unconsumed part of the call, even if the new tap became ready mid-call.
    fn restart_period(&mut self, c: usize) {
        let pending = &self.plan[c][self.next_chunk[c]..self.nplan[c]];
        let remaining = (self.chunk_left[c] + pending.iter().map(|p| p.len).sum::<u32>()) as i32;
        let period = self.rev[c].frames.max(1);
        let (mut at, mut n) = (0, 0);
        self.play[c] = false;
        while at < remaining {
            let frames = (remaining - at).min(period);
            self.push(c, &mut n, at, frames);
            at += frames;
            self.play[c] = frames == period;
        }
        self.count[c] = remaining % period;
        self.next_chunk[c] = 0;
        self.nplan[c] = n;
        self.chunk_left[c] = 0;
    }

    /// The next block of side `c` (both for PITCH).
    fn next_block<const SILENT: bool>(&mut self, c: usize, muted: bool) {
        let started = self.rev[c].start_retime();
        if self.mode == RevMode::Pitch {
            self.rev[1].start_retime();
        }
        if started && self.run_self[c] {
            self.restart_period(c);
        }
        if self.chunk_left[c] == 0 {
            if self.next_chunk[c] >= self.nplan[c] {
                // (Past the planned call: a block of one frame at a time.)
                self.chunk_left[c] = 1;
            } else {
                let ch = self.plan[c][self.next_chunk[c]];
                self.next_chunk[c] += 1;
                self.chunk_left[c] = ch.len.max(1);
                if ch.jump {
                    if self.mode == RevMode::Pitch {
                        self.rev[0].jump_to_head(true);
                        self.rev[1].jump_to_head(true);
                    } else {
                        self.rev[c].jump_to_head(true);
                    }
                }
            }
        }
        let mut n = (self.chunk_left[c] as i32).min(self.rev[c].max_block());
        if self.mode != RevMode::Plain {
            n = n.min(self.echo[c].max_block());
        }
        let n = (n.max(1) as usize).min(BLOCK_CAP);
        let block = self.block;
        // REV gates the output only. Nonzero or moving feedback can
        // reappear later, even when the fader is currently closed.
        // Use identical +0 history on both paths. Multiplying an audible
        // negative sample by zero would leave -0 behind at a later restart.
        let no_feedback = !self.fb[c].on && self.fb[c].cur == 0.0;
        let skip = muted && no_feedback;
        #[cfg(test)]
        if skip && c == 0 {
            self.skipped_reads += n;
        }
        match self.mode {
            RevMode::Plain => {
                self.rev[c].read(&mut self.out[c][..n], block);
            }
            RevMode::Echo if SILENT || skip => {
                self.rev[c].read_block::<true>(&mut self.out[c][..n], block);
                self.echo[c].advance_silent(&mut self.tmp[c][..n]);
                advance_ramp(&mut self.fb[c], n);
                if SILENT {
                    // A muted single echo instead writes the real input in frame().
                    let line = &mut self.rev[c];
                    write_silence(
                        &mut line.buf[..line.size as usize],
                        &mut line.w,
                        &mut line.valid,
                        n,
                    );
                }
            }
            RevMode::Echo if no_feedback => {
                self.rev[c].read(&mut self.out[c][..n], block);
                let line = &mut self.echo[c];
                line.read(&mut self.tmp[c][..n]);
                for (a, b) in self.out[c][..n].iter_mut().zip(&self.tmp[c][..n]) {
                    *a += *b;
                }
                write_silence(
                    &mut line.buf[..line.size as usize],
                    &mut line.w,
                    &mut line.valid,
                    n,
                );
            }
            RevMode::Echo => {
                // `ReverseEchoCore::processEffectInternal` 0x1029bbe24.
                self.rev[c].read(&mut self.out[c][..n], block);
                self.echo[c].read(&mut self.tmp[c][..n]);
                if muted && !self.fb[c].on {
                    let gain = self.fb[c].cur;
                    for (a, b) in self.out[c][..n].iter().zip(&mut self.tmp[c][..n]) {
                        *b = (*a + *b) * gain;
                    }
                } else {
                    for i in 0..n {
                        let y = self.out[c][i] + self.tmp[c][i];
                        self.out[c][i] = y;
                        self.tmp[c][i] = y * self.fb[c].take();
                    }
                }
                self.echo[c].write(&self.tmp[c][..n]);
            }
            RevMode::Pitch => {
                // `PitchReverseEchoCore::processEffectInternal` 0x1029b9b20 (the left lines'
                // block size for both).
                let (o0, o1) = self.out.split_at_mut(1);
                self.rev[0].read(&mut o0[0][..n], block);
                self.rev[1].read(&mut o1[0][..n], block);
                let (t0, t1) = self.tmp.split_at_mut(1);
                self.echo[0].read(&mut t0[0][..n]);
                self.echo[1].read(&mut t1[0][..n]);
                for i in 0..n {
                    self.out[0][i] += self.tmp[0][i];
                    self.out[1][i] += self.tmp[1][i];
                }
                // `processPitchShift` over the block (in the shifter's pieces of 512).
                let mut s = 0;
                while s < n {
                    let e = (s + crate::fx_core::PitchShifter::BLOCK).min(n);
                    let (a, b) = (&self.out[0], &self.out[1]);
                    self.ps.begin_block((s..e).map(|i| (a[i], b[i])));
                    if skip {
                        for i in s..e {
                            self.ps
                                .process_mode::<false>(self.out[0][i], self.out[1][i]);
                        }
                    } else {
                        for i in s..e {
                            let (l, r) = self.ps.process(self.out[0][i], self.out[1][i]);
                            self.out[0][i] = l;
                            self.out[1][i] = r;
                        }
                    }
                    s = e;
                }
                if no_feedback {
                    for line in &mut self.echo {
                        write_silence(
                            &mut line.buf[..line.size as usize],
                            &mut line.w,
                            &mut line.valid,
                            n,
                        );
                    }
                } else {
                    for i in 0..n {
                        let g = self.fb[0].take();
                        self.tmp[0][i] = self.out[0][i] * g;
                        self.tmp[1][i] = self.out[1][i] * g;
                    }
                    let (t0, t1) = self.tmp.split_at_mut(1);
                    self.echo[0].write(&t0[0][..n]);
                    self.echo[1].write(&t1[0][..n]);
                }
                self.pos[1] = 0;
                self.len[1] = n;
            }
        }
        self.chunk_left[c] -= n as u32;
        if self.mode == RevMode::Pitch {
            self.chunk_left[1] = self.chunk_left[0];
        }
        self.pos[c] = 0;
        self.len[c] = n;
    }

    /// After this many consecutive zero writes, even the longest reverse
    /// history is empty. Forward lines are shorter.
    pub(crate) fn history_frames(&self) -> usize {
        self.rev[0].size as usize
    }

    /// Consume a whole FX+ call known to have empty lines and zero input.
    /// Preserve restart timing and the read gates so MIX can wake the lane
    /// on any subsequent block without a fresh startup delay.
    pub(crate) fn advance_silent(&mut self, frames: usize) {
        debug_assert_eq!(self.mode, RevMode::Echo);
        for c in 0..2 {
            let mut left = frames;
            while left > 0 {
                self.next_block::<true>(c, false);
                self.pos[c] = self.len[c];
                left -= self.len[c];
            }
        }
    }

    /// One frame: the core's output for it, and its input written.
    #[inline]
    pub fn next(&mut self, l: f32, r: f32) -> (f32, f32) {
        self.frame::<true>(l, r)
    }

    /// Only when REV stays muted through the rest of this call. Feedback and pitch
    /// history must still evolve while muted or the next REV press differs.
    #[inline]
    pub(crate) fn write_muted(&mut self, l: f32, r: f32) {
        self.frame::<false>(l, r);
    }

    #[inline]
    fn frame<const AUDIBLE: bool>(&mut self, l: f32, r: f32) -> (f32, f32) {
        let mut y = [0.0f32; 2];
        if self.mode == RevMode::Pitch {
            if self.pos[0] >= self.len[0] {
                self.next_block::<false>(0, !AUDIBLE);
            }
            if AUDIBLE {
                y = [self.out[0][self.pos[0]], self.out[1][self.pos[0]]];
            }
            self.pos[0] += 1;
            self.pos[1] = self.pos[0];
        } else {
            for (c, yc) in y.iter_mut().enumerate() {
                if self.pos[c] >= self.len[c] {
                    self.next_block::<false>(c, !AUDIBLE);
                }
                if AUDIBLE {
                    *yc = self.out[c][self.pos[c]];
                }
                self.pos[c] += 1;
            }
        }
        self.rev[0].write(l);
        self.rev[1].write(r);
        (y[0], y[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_live_tap_skips_scratch_but_wakes_with_the_same_history() {
        let (mut fast, mut full) = (DLine::new(), DLine::new());
        let mut a = [7.0; 257];
        let mut b = [0.0; 257];
        let ((), events) = crate::rt_guard::forbid_alloc(|| {
            // Start with real audio in the feedback ring. Muting stops new
            // feedback but a later long tap can still reach this history.
            for line in [&mut fast, &mut full] {
                line.setup(48_000.0);
                for i in 0..16 {
                    line.read(&mut b);
                    line.write(&[i as f32 / 16.0; 257]);
                }
            }
            // First wait for enough history, then change TIME mid-fade.
            for (ms, n) in [(90.0, 257), (65.0, 67), (70.0, 257)] {
                fast.set_live_delay(ms);
                full.set_live_delay(ms);
                fast.advance_silent(&mut a[..n]);
                full.read(&mut b[..n]);
                full.write(&[0.0; 257][..n]);
                assert_eq!(a, [7.0; 257], "muted output was rendered");
                assert_eq!((fast.rd, fast.w, fast.ms), (full.rd, full.w, full.ms));
            }
            fast.read(&mut a);
            full.read(&mut b);
            assert!(b.iter().any(|&v| v != 0.0));
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
            assert_eq!(fast.ms, 70.0);
            assert!(!fast.has_live_taps());
        });
        assert_eq!(events, 0);
    }

    #[test]
    fn live_reverse_keeps_restarting_until_a_longer_tap_has_history() {
        for block in [64, 511] {
            for automatic in [false, true] {
                let mut fx = RevFx::new();
                fx.setup(RevMode::Plain, 48_000.0);
                let mut at = 0;
                let period = 3840; // 80 ms
                let ((), allocations) = crate::rt_guard::forbid_alloc(|| {
                    while at < 100_000 {
                        let offset = at % period;
                        if !automatic && offset == 0 && at < 96_000 {
                            fx.play_head_both();
                        }
                        let len = block.min(period - offset);
                        let ms = if at < 13_440 { 80.0 } else { 2_000.0 };
                        fx.begin_call_mode(len, len, [ms; 2], [0.0; 2], [automatic; 2], 0.0, true);
                        for _ in 0..len {
                            let (l, r) = fx.next(0.5, -0.5);
                            // Between restart ramps the old repeat must keep playing.
                            if at >= 15_360 && at % period == period / 2 {
                                assert!(
                                    l > 0.45 && r < -0.45,
                                    "block {block}, auto {automatic}, frame {at}: ({l}, {r})"
                                );
                            }
                            at += 1;
                        }
                        if (16_000..96_000).contains(&at) {
                            assert!(fx
                                .rev
                                .iter()
                                .all(|line| line.ms == 80.0 && line.requested.is_some()));
                        }
                    }
                });
                assert_eq!(allocations, 0);
                assert!(fx.rev.iter().all(|line| line.ms == 2_000.0
                    && line.retime.is_none()
                    && line.requested.is_none()));
            }
        }
    }

    #[test]
    fn live_reverse_time_during_a_restart_starts_on_the_first_open_frame() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let render = |block: usize| {
                let mut fx = RevFx::try_new_at(rate).unwrap();
                fx.setup(RevMode::Echo, rate as f32);
                let gate = fx.rev[0].gate.n as usize;
                let mut out = Vec::with_capacity(4 * gate);
                let ((), events) = crate::rt_guard::forbid_alloc(|| {
                    // Fill the lines, then start a beat restart 17 frames
                    // before a TIME change. Both new delays already fit.
                    for _ in 0..96 {
                        fx.begin_call_mode(128, 128, [50.0; 2], [0.0; 2], [false; 2], 0.0, true);
                        for i in 0..128 {
                            fx.next(0.25 + i as f32 / 512.0, -0.5);
                        }
                    }
                    fx.play_head_both();
                    fx.begin_call_mode(17, 17, [50.0; 2], [0.0; 2], [false; 2], 0.0, true);
                    for _ in 0..17 {
                        fx.next(0.375, -0.5);
                    }
                    assert_eq!(gate_state(&fx.rev[0].gate), Gs::Closing);
                    while out.len() < 4 * gate {
                        let n = block.min(4 * gate - out.len());
                        fx.begin_call_mode(n, n, [20.0, 30.0], [0.0; 2], [false; 2], 0.0, true);
                        for _ in 0..n {
                            let x = 0.25 + (out.len() % 101) as f32 / 512.0;
                            out.push(fx.next(x, -0.5));
                        }
                    }
                });
                assert_eq!(events, 0);
                assert_eq!([fx.rev[0].ms, fx.rev[1].ms], [20.0, 30.0]);
                assert!(out[2 * gate - 17..]
                    .iter()
                    .all(|&(l, r)| l >= 0.25 && r == -0.5));
                out
            };
            let reference = render(1);
            for block in [64, 511] {
                let actual = render(block);
                assert!(
                    reference == actual,
                    "rate={rate} block={block} first difference {:?}",
                    reference.iter().zip(actual).position(|(a, b)| *a != b)
                );
            }
        }
    }

    #[test]
    fn live_reverse_automatic_restart_uses_the_new_period_from_the_crossfade() {
        let render = |block: usize| {
            let mut fx = RevFx::new();
            fx.setup(RevMode::Plain, 48_000.0);
            for _ in 0..247 {
                fx.begin_call_mode(64, 64, [50.0; 2], [0.0; 2], [false, true], 0.0, true);
                for _ in 0..64 {
                    fx.next(0.5, -0.5);
                }
            }
            let mut out = Vec::new();
            // The old phase (1408 frames) exceeds the whole new period (960).
            for at in (0..900).step_by(block) {
                let len = block.min(900 - at);
                fx.begin_call_mode(len, len, [20.0; 2], [0.0; 2], [false, true], 0.0, true);
                for _ in 0..len {
                    out.push(fx.next(0.5, -0.5).1);
                }
            }
            out
        };
        let small = render(64);
        let large = render(511);
        assert!(
            small == large,
            "unexpected restart at {:?}",
            small.iter().zip(&large).position(|(a, b)| a != b)
        );
        assert!(small.into_iter().all(|v| v < -0.45));
    }

    #[test]
    fn gated_reverse_time_supersedes_an_unready_longer_live_tap() {
        for mode in [RevMode::Echo, RevMode::Pitch] {
            let mut f = RevFx::new();
            f.setup(mode, 48_000.0);
            for _ in 0..48 {
                f.begin_call_mode(128, 128, [50.0; 2], [0.0; 2], [false; 2], 0.0, true);
                for _ in 0..128 {
                    f.next(0.5, -0.25);
                }
            }
            // A live request for more history than exists must not take
            // effect after the caller returns to the original gated time.
            f.begin_call_mode(128, 128, [200.0; 2], [0.0; 2], [false; 2], 0.0, true);
            for _ in 0..128 {
                f.next(0.5, -0.25);
            }
            assert!(f.echo.iter().all(DLine::has_live_taps));
            assert!(f.rev.iter().all(|line| line.requested.is_some()));
            for _ in 0..64 {
                f.begin_call(128, 128, [50.0; 2], [0.0; 2], [false; 2], 0.0);
                for _ in 0..128 {
                    f.next(0.5, -0.25);
                }
            }
            assert!(f
                .echo
                .iter()
                .all(|line| !line.has_live_taps() && line.ms == 50.0));
            assert!(f
                .rev
                .iter()
                .all(|line| line.requested.is_none() && line.ms == 50.0));
        }
    }

    #[test]
    fn live_reverse_retime_keeps_both_heads_moving_across_blocks_and_rapid_updates() {
        for mode in [RevMode::Plain, RevMode::Echo] {
            let render = |block: usize| {
                let mut f = RevFx::new();
                f.setup(mode, 48_000.0);
                let mut out = Vec::with_capacity(2048);
                let mut at = 0;
                let ((), allocations) = crate::rt_guard::forbid_alloc(|| {
                    for k in 0..100 {
                        if k % 15 == 0 {
                            f.play_head_both();
                        }
                        f.begin_call_mode(128, 128, [30.0; 2], [0.25; 2], [false; 2], 0.0, true);
                        for _ in 0..128 {
                            let x = 0.9 + 0.1 * (at as f32 * 0.01).sin();
                            f.next(x, -x);
                            at += 1;
                        }
                    }
                    f.play_head_both();
                    for (ms, frames) in [(38.0, 49), (28.0, 57), (42.0, 1200)] {
                        for start in (0..frames).step_by(block) {
                            let n = block.min(frames - start);
                            f.begin_call_mode(n, n, [ms; 2], [0.25; 2], [false; 2], 0.0, true);
                            for _ in 0..n {
                                let x = 0.9 + 0.1 * (at as f32 * 0.01).sin();
                                let y = f.next(x, -x);
                                assert!(y.0 > 0.75 && y.1 < -0.75, "dip at {at}: {y:?}");
                                out.push(y);
                                at += 1;
                            }
                        }
                    }
                });
                assert_eq!(allocations, 0);
                for line in &f.rev {
                    assert_eq!(line.ms, 42.0);
                    assert!(line.retime.is_none() && line.requested.is_none());
                }
                out
            };
            let a = render(64);
            let b = render(511);
            assert!(
                a == b,
                "{mode:?} first difference: {:?}",
                a.iter().zip(&b).position(|(x, y)| x != y)
            );
        }
    }

    #[test]
    fn muted_reverse_keeps_feedback_and_pitch_history_bit_exact_on_wake() {
        for mode in [RevMode::Echo, RevMode::Pitch] {
            let (mut muted, mut full) = (RevFx::new(), RevFx::new());
            muted.setup(mode, 48_000.0);
            full.setup(mode, 48_000.0);
            let mut heard = false;
            for block in 0..300 {
                let n = [64, 257, 512][block % 3];
                for core in [&mut muted, &mut full] {
                    if block % 13 == 0 {
                        core.play_head_both();
                    }
                    core.begin_call(n, n, [22.0, 36.0], [0.63; 2], [false; 2], 0.08);
                }
                for i in 0..n {
                    let x = ((i + block) % 97) as f32 / 128.0 - 0.4;
                    let b = full.next(x, -x);
                    if block % 29 < 22 {
                        muted.write_muted(x, -x);
                    } else {
                        let a = muted.next(x, -x);
                        heard |= a != (0.0, 0.0);
                        assert_eq!(
                            [a.0.to_bits(), a.1.to_bits()],
                            [b.0.to_bits(), b.1.to_bits()]
                        );
                    }
                }
            }
            assert!(heard, "{mode:?}");
            assert_eq!(
                muted.skipped_reads, 0,
                "must keep the feedback loop running"
            );
        }
    }

    #[test]
    fn muted_reverse_skips_reads_but_keeps_retiming_and_wakes_bit_exactly() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for mode in [RevMode::Echo, RevMode::Pitch] {
                let make = || {
                    let mut core = RevFx::try_new_at(rate).unwrap();
                    core.setup(mode, rate as f32);
                    core
                };
                let (mut muted, mut full) = (make(), make());
                let mut heard = false;
                let ((), allocations) = crate::rt_guard::forbid_alloc(|| {
                    for block in 0..160 {
                        let n = [64, 257, 512][block % 3];
                        // Start with a tail, take feedback to zero while
                        // muted, retime, then bring feedback and REV back.
                        let feedback = if (35..110).contains(&block) {
                            0.0
                        } else {
                            0.61
                        };
                        let ms = if (49..98).contains(&block) {
                            31.0
                        } else {
                            22.0
                        };
                        for core in [&mut muted, &mut full] {
                            if block % 13 == 0 {
                                core.play_head_both();
                            }
                            core.begin_call_mode(
                                n,
                                n,
                                [ms, ms + 6.0],
                                [feedback; 2],
                                [false; 2],
                                0.08,
                                true,
                            );
                        }
                        for i in 0..n {
                            let x = ((i + block) % 97) as f32 / 128.0 - 0.4;
                            let b = full.next(x, -x);
                            if (24..86).contains(&block) || (101..128).contains(&block) {
                                muted.write_muted(x, -x);
                            } else {
                                let a = muted.next(x, -x);
                                heard |= (86..101).contains(&block) && a != (0.0, 0.0);
                                assert_eq!(
                                    [a.0.to_bits(), a.1.to_bits()],
                                    [b.0.to_bits(), b.1.to_bits()],
                                    "{mode:?} at {rate}, block {block}, frame {i}"
                                );
                            }
                        }
                    }
                });
                assert_eq!(allocations, 0);
                assert!(heard, "{mode:?} at {rate}: silent on wake");
                assert!(muted.skipped_reads > 10_000);
                assert_eq!(full.skipped_reads, 0);
            }
        }
    }

    const R: f32 = 48000.0;

    /// Runs `frames` of a ramp input (1, 2, 3, ...) through calls of `call` frames.
    fn run(
        f: &mut RevFx,
        frames: usize,
        call: usize,
        ms: f32,
        play_every: Option<usize>,
    ) -> Vec<f32> {
        let mut out = Vec::new();
        let mut t = 0usize;
        while t < frames {
            let n = call.min(frames - t);
            if let Some(p) = play_every {
                if t > 0 && t % p == 0 {
                    f.play_head();
                }
            }
            f.begin_call(n, call, [ms; 2], [0.0; 2], [false; 2], 0.0);
            for i in 0..n {
                let x = (t + i + 1) as f32;
                out.push(f.next(x, x).0);
            }
            t += n;
        }
        out
    }

    #[test]
    fn forward_and_reverse_line_cursors_wrap_across_short_and_oversized_blocks() {
        let mut forward = DLine::new();
        let mut reverse = RevLine::new();
        let capacity = 13;
        forward.size = capacity;
        reverse.size = capacity;
        let mut written = vec![0.0f32; capacity as usize];
        let mut w = 0;
        for n in [0, 1, 11, 1, 4, 157, 7] {
            let input: Vec<_> = (0..n).map(|i| (i + 1000 * n) as f32).collect();
            for &value in &input {
                written[w] = value;
                w = (w + 1) % written.len();
                reverse.write(value);
            }
            forward.write(&input);
            assert_eq!(forward.w, w as i64);
            assert_eq!(reverse.w, w as i64);
            assert_eq!(&forward.buf[..written.len()], &written);
            assert_eq!(&reverse.buf[..written.len()], &written);
            for backwards in [false, true] {
                let start = w as i64;
                let mut audio = vec![0.0; n];
                let end = if backwards {
                    reverse.rd = start;
                    reverse.count = 0;
                    reverse.pend = false;
                    reverse.jump = false;
                    reverse.full = true;
                    reverse.gate.reset(1.0);
                    reverse.read(&mut audio, n as i32);
                    reverse.rd
                } else {
                    forward.rd = start;
                    forward.full = true;
                    forward.gate.reset(1.0);
                    forward.read(&mut audio);
                    forward.rd
                };
                let index = |i| {
                    (if backwards {
                        start - i as i64
                    } else {
                        start + i as i64
                    })
                    .rem_euclid(capacity)
                };
                assert_eq!(end, index(n));
                for (i, &sample) in audio.iter().enumerate() {
                    assert_eq!(sample, written[index(i) as usize]);
                }
            }
        }
    }

    #[test]
    fn resetting_echo_lines_retires_the_old_turn_without_touching_its_storage() {
        let mut forward = DLine::new();
        let mut reverse = RevLine::new();
        forward.size = 16;
        reverse.size = 16;
        forward.write(&[3.0; 20]);
        for _ in 0..20 {
            reverse.write(3.0);
        }
        forward.reset();
        reverse.reset();
        assert_eq!((forward.valid, reverse.valid), (0, 0));
        assert_eq!((forward.buf[15], reverse.buf[15]), (3.0, 3.0));
        forward.write(&[5.0, 7.0]);
        reverse.write(5.0);
        reverse.write(7.0);
        forward.rd = 15;
        reverse.rd = 1;
        forward.gate.reset(1.0);
        reverse.gate.reset(1.0);
        let mut out = [0.0; 3];
        forward.read(&mut out);
        assert_eq!(out, [0.0, 5.0, 7.0]);
        reverse.read(&mut out, 3);
        assert_eq!(out, [7.0, 5.0, 0.0]);
        forward.reset();
        reverse.reset();
        assert_eq!((forward.valid, reverse.valid), (0, 0));
    }

    #[test]
    fn long_delays_at_high_output_rates_saturate_inside_the_allocated_ring() {
        let mut forward = DLine::new();
        let mut reverse = RevLine::new();
        for rate in [48000.0, 96000.0, 192000.0] {
            forward.setup(rate);
            reverse.setup(rate);
            forward.set_delay(4000.0, false);
            reverse.set_delay(4000.0, false);
            assert_eq!(forward.frames, 192000);
            assert_eq!(reverse.frames, 192000);
            assert!(i64::from(forward.frames) < forward.size);
            assert!(2 * i64::from(reverse.frames) < reverse.size);
        }
    }

    #[test]
    fn allocated_forward_and_reverse_lines_retain_full_time() {
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let mut forward = DLine::try_new_at(rate).unwrap();
            let mut reverse = RevLine::try_new_at(rate).unwrap();
            forward.setup(rate as f32);
            reverse.setup(rate as f32);
            forward.set_delay(4000.0, false);
            reverse.set_delay(4000.0, false);
            assert_eq!(forward.frames, 4 * rate as i32);
            assert_eq!(reverse.frames, 4 * rate as i32);
        }
    }

    #[test]
    fn rev_lines_are_rekordbox_sized() {
        // `RingBuffer(4 x (int)(4 s x 48000) + 10000)` keeps half: 389000 frames; the echo
        // line `RingBuffer(2 x 192000 + 5000)`: 194500.
        let f = RevFx::new();
        assert_eq!(f.rev[0].size, 389000);
        assert_eq!(f.echo[0].size, 194500);
        let mut g = RevFx::new();
        g.setup(RevMode::Plain, 44100.0);
        assert_eq!(g.rev[0].size, 2 * 176400 + 5000);
    }

    #[test]
    fn rev_delay_plays_the_last_turn_backwards_after_each_restart() {
        // REV DELAY at 100 ms (4800 frames), a restart every 4800 frames, calls of 480: the
        // line opens once 100 ms is read; from a restart at frame t0 the gate shuts over 159
        // frames (3.3333 ms at 48 kHz), the read point goes back to the newest frame, then
        // the input before that point plays backwards, the gate opening over 159 frames.
        let mut f = RevFx::new();
        let out = run(&mut f, 48000, 480, 100.0, Some(4800));
        let gn = f.rev[0].gate.n as usize;
        assert_eq!(gn, 159);
        // The restart at 4800 x 4: the gate is shut at 19200 + 159, and the read point goes
        // to the newest frame written before the block (19199, which holds 19200); from there
        // the input plays backwards, the gate opening over 159 frames.
        let j = 19200 + gn;
        for k in [gn + 5, 1000, 3000] {
            let i = j + k;
            assert!(
                (out[i] - (19200 - k) as f32).abs() < 1e-3,
                "frame {i}: {} vs {}",
                out[i],
                19200 - k
            );
        }
        // Over the shut: the gate's line down to 0 at the jump.
        assert!(out[j - 1].abs() < (j as f32) * 0.01);
    }

    #[test]
    fn rev_line_jumps_before_it_reads_into_the_writing() {
        // No restarts, 50 ms, blocks of 512: the line is cleared and its read point starts at
        // the ring's end (389000 frames at 48 kHz), so it reads silence backwards while the
        // input is written forwards. The check comes after each block: once 2 x read > 389000 -
        // 512 (after 380 blocks, 194560 frames) the gate shuts over the next 159 frames, read on
        // from where it was (by now inside what was written: 194439, then down), and the read
        // point goes to the newest frame (194559).
        let mut f = RevFx::new();
        let out = run(&mut f, 200000, 512, 50.0, None);
        let blk = 512 * 380;
        assert!(out[..blk].iter().all(|v| *v == 0.0));
        assert_eq!(out[blk], 194440.0);
        let j = blk + 159;
        assert_eq!(out[j + 200], (blk - 200) as f32);
    }

    #[test]
    fn rev_echo_feeds_the_sum_back() {
        // ECHO's reverse core at 100 ms with a restart every 100 ms, feedback 0.5: a click at
        // frame 3000 comes out of the reverse line after the restart at 4800 (gate shut at
        // 4959, read from 4799 back: frame 6758), then the echo line repeats it every 4800
        // frames at 0.5, 0.25.
        let mut f = RevFx::new();
        f.setup(RevMode::Echo, R);
        let mut out = Vec::new();
        for t in (0..36 * 480).step_by(480) {
            if t > 0 && t % 4800 == 0 {
                f.play_head();
            }
            f.begin_call(480, 480, [100.0; 2], [0.5; 2], [false; 2], 0.0);
            for i in 0..480 {
                let x = if t + i == 3000 { 1.0 } else { 0.0 };
                out.push(f.next(x, x).0);
            }
        }
        let peaks: Vec<(usize, f32)> = out
            .iter()
            .enumerate()
            .filter(|(_, v)| v.abs() > 0.01)
            .map(|(i, v)| (i, *v))
            .collect();
        assert_eq!(peaks.len(), 3, "{peaks:?}");
        assert_eq!(peaks[0], (6758, 1.0));
        assert_eq!(peaks[1].0, 6758 + 4800);
        assert!(
            (peaks[1].1 - 0.5).abs() < 1e-6 && (peaks[2].1 - 0.25).abs() < 1e-6,
            "{peaks:?}"
        );
    }
}
