//! The Performance mixer's signal processing, after rekordbox 7.2.19's internal mixer
//! (`checks/re-7.2.19/mixer-fx-recording.md`): per channel TRIM, then HIGH / MID / LOW as an
//! equalizer or an isolator, then the channel fader and crossfader; on the master a peak
//! limiter. The level meters read each channel after its EQ and before its fader.
//!
//! The filter equations are rekordbox's own (traced: bilinear transform of the analog
//! prototypes below, `k = 2 F tan(pi f / F)`). Its knob and fader laws are lookup tables in the
//! original; here each is a line through a few points read off those tables, which follows
//! them to within a fraction of a dB (trim, faders) or 0.3 dB (MID gain).

/// Straight-line interpolation through `pts` (x ascending), clamped at the ends.
fn through(pts: &[(f32, f32)], x: f32) -> f32 {
    if x <= pts[0].0 {
        return pts[0].1;
    }
    for w in pts.windows(2) {
        if x <= w[1].0 {
            let t = (x - w[0].0) / (w[1].0 - w[0].0);
            return w[0].1 + t * (w[1].1 - w[0].1);
        }
    }
    pts[pts.len() - 1].1
}

fn db(x: f32) -> f32 {
    10f32.powf(x / 20.0)
}

/// TRIM knob (0 = fully left, 0.5 = centre, 1 = fully right) to a gain relative to the centre
/// position: silence at the left end, 0 dB at the centre, +8.8 dB fully right. (rekordbox
/// shows the knob as -inf .. +9 dB. How its Headroom setting scales this was not traced;
/// here the centre is unity.)
pub fn trim_gain(pos: f32) -> f32 {
    let k = pos.clamp(0.0, 1.0) * 255.0;
    if k < 0.5 {
        return 0.0;
    }
    // (knob step, dB below the top of the table)
    const PTS: [(f32, f32); 12] = [
        (1.0, -86.8),
        (4.0, -78.3),
        (8.0, -64.3),
        (16.0, -40.6),
        (32.0, -30.3),
        (64.0, -17.1),
        (96.0, -11.9),
        (127.0, -8.79),
        (160.0, -6.36),
        (192.0, -4.52),
        (224.0, -2.01),
        (255.0, 0.0),
    ];
    db(through(&PTS, k) + 8.79)
}

/// What the TRIM knob shows, in dB (-inf at the left end).
pub fn trim_db(pos: f32) -> f32 {
    let g = trim_gain(pos);
    if g <= 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * g.log10()
    }
}

/// Channel fader (0 = bottom, 1 = top) to gain. `curve`: Preferences > Controller > Mixer >
/// Channel Fader Curve, 0 Exponential, 1 Linear (the default), 2 Logarithmic.
pub fn channel_fader_gain(pos: f32, curve: u8) -> f32 {
    let p = pos.clamp(0.0, 1.0) * 1023.0;
    if p < 5.5 {
        return 0.0;
    }
    // (fader step, dB)
    const LINEAR: [(f32, f32); 13] = [
        (6.0, -100.0),
        (16.0, -87.9),
        (32.0, -82.5),
        (64.0, -72.5),
        (128.0, -55.4),
        (256.0, -31.2),
        (384.0, -17.8),
        (512.0, -12.0),
        (640.0, -8.94),
        (768.0, -5.88),
        (900.0, -2.73),
        (1000.0, -0.33),
        (1023.0, 0.0),
    ];
    const EXPONENTIAL: [(f32, f32); 8] = [
        (6.0, -100.0),
        (128.0, -54.9),
        (256.0, -33.3),
        (512.0, -19.1),
        (768.0, -9.37),
        (900.0, -4.34),
        (1000.0, -0.6),
        (1023.0, 0.0),
    ];
    const LOGARITHMIC: [(f32, f32); 8] = [
        (6.0, -100.0),
        (128.0, -28.2),
        (256.0, -16.0),
        (512.0, -7.13),
        (768.0, -2.82),
        (900.0, -1.22),
        (1000.0, -0.2),
        (1023.0, 0.0),
    ];
    db(match curve {
        0 => through(&EXPONENTIAL, p),
        2 => through(&LOGARITHMIC, p),
        _ => through(&LINEAR, p),
    })
}

/// HIGH and LOW of the equalizer: knob (0..1) to shelf gain in dB, rekordbox's formula for
/// its DJM-900NXS2 type: -26 dB fully left, flat around the centre, +6 dB fully right.
pub fn shelf_db(pos: f32) -> f32 {
    let k = (pos.clamp(0.0, 1.0) * 255.0).round();
    if k < 126.0 {
        0.45 - 20.0 * (1.15 - k / 126.0).powi(2)
    } else if k <= 129.0 {
        0.0
    } else {
        k / 21.0 - 6.142857
    }
}

/// MID of the equalizer: knob to (gain in dB, the peaking filter's Q argument).
pub fn mid_db_q(pos: f32) -> (f32, f32) {
    let k = (pos.clamp(0.0, 1.0) * 255.0).round();
    const GAIN: [(f32, f32); 13] = [
        (0.0, -26.38),
        (16.0, -17.08),
        (32.0, -11.06),
        (64.0, -4.26),
        (100.0, -1.35),
        (120.0, -0.21),
        (126.0, 0.0),
        (129.0, 0.0),
        (140.0, 0.44),
        (160.0, 1.38),
        (200.0, 3.12),
        (230.0, 4.65),
        (255.0, 6.0),
    ];
    const Q: [(f32, f32); 13] = [
        (0.0, 2.297),
        (16.0, 0.788),
        (32.0, 0.394),
        (64.0, 0.18),
        (100.0, 0.129),
        (120.0, 0.113),
        (126.0, 0.11),
        (129.0, 0.11),
        (140.0, 0.116),
        (160.0, 0.129),
        (200.0, 0.158),
        (230.0, 0.188),
        (255.0, 0.22),
    ];
    (through(&GAIN, k), through(&Q, k))
}

/// Headphones MIX knob (0 = CUE, 1 = MASTER) to the master's share; the cued decks get
/// `cue_master_balance(1 - mix)`. rekordbox's table: silent at the far end, rising in a
/// straight line to full at the centre and full from there on, so the centre has both.
pub fn cue_master_balance(mix: f32) -> f32 {
    let i = (mix.clamp(0.0, 1.0) * 255.0).round();
    if i <= 2.0 {
        0.0
    } else {
        ((i - 2.0) / 122.0).min(1.0)
    }
}

/// Headphones LEVEL knob to gain: silent at the left end, -15.7 dB at the centre, 0 dB at the
/// right end (points read off rekordbox's table).
pub fn headphones_level(pos: f32) -> f32 {
    let k = pos.clamp(0.0, 1.0) * 255.0;
    if k < 3.0 {
        return 0.0;
    }
    const PTS: [(f32, f32); 11] = [
        (3.0, -124.8),
        (8.0, -84.3),
        (16.0, -65.2),
        (32.0, -48.0),
        (64.0, -31.6),
        (96.0, -22.2),
        (127.0, -15.7),
        (160.0, -10.5),
        (191.0, -6.4),
        (224.0, -2.8),
        (255.0, 0.0),
    ];
    db(through(&PTS, k))
}

/// One second-order section, in double precision as the original, transposed direct form II.
#[derive(Clone, Copy, Default)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z: [[f64; 2]; 2],
}

impl Biquad {
    pub fn unity() -> Biquad {
        Biquad {
            b0: 1.0,
            ..Default::default()
        }
    }

    /// Coefficients from analog numerator and denominator polynomials `p0 + p1 s + p2 s^2`
    /// (bilinear transform at sample rate `rate`). The filter's history is kept.
    fn set(&mut self, rate: f64, num: [f64; 3], den: [f64; 3]) {
        let b = |p: [f64; 3]| {
            [
                p[0] / (rate * rate) + 2.0 * p[1] / rate + 4.0 * p[2],
                2.0 * p[0] / (rate * rate) - 8.0 * p[2],
                p[0] / (rate * rate) - 2.0 * p[1] / rate + 4.0 * p[2],
            ]
        };
        let (n, d) = (b(num), b(den));
        self.b0 = n[0] / d[0];
        self.b1 = n[1] / d[0];
        self.b2 = n[2] / d[0];
        self.a1 = d[1] / d[0];
        self.a2 = d[2] / d[0];
    }

    fn k(rate: f64, freq: f64) -> f64 {
        2.0 * rate * (std::f64::consts::PI * freq / rate).tan()
    }

    pub fn peaking(&mut self, rate: f64, freq: f64, gain_db: f64, q: f64) {
        let (k, a) = (Self::k(rate, freq), 10f64.powf(gain_db / 20.0));
        self.set(
            rate,
            [k * k, (k / q) * a.max(1.0), 1.0],
            [k * k, (k / q) / a.min(1.0), 1.0],
        );
    }

    pub fn high_shelf(&mut self, rate: f64, freq: f64, gain_db: f64, r: f64) {
        let (k, a) = (Self::k(rate, freq), 10f64.powf(gain_db / 20.0));
        let (kn, kd) = if a < 1.0 {
            (k / a.sqrt(), k)
        } else {
            (k, k * a.sqrt())
        };
        self.set(rate, [a * kn * kn, a * r * kn, a], [kd * kd, r * kd, 1.0]);
    }

    pub fn low_shelf(&mut self, rate: f64, freq: f64, gain_db: f64, r: f64) {
        let (k, a) = (Self::k(rate, freq), 10f64.powf(gain_db / 20.0));
        let (kn, kd) = if a < 1.0 {
            (k * a.sqrt(), k)
        } else {
            (k, k / a.sqrt())
        };
        self.set(rate, [kn * kn, r * kn, 1.0], [kd * kd, r * kd, 1.0]);
    }

    #[inline]
    pub fn run(&mut self, ch: usize, x: f32) -> f32 {
        let x = x as f64;
        let z = &mut self.z[ch];
        let y = self.b0 * x + z[0];
        let next = [self.b1 * x + z[1] - self.a1 * y, self.b2 * x - self.a2 * y];
        let sample = y as f32;
        if sample.is_finite() && next[0].is_finite() && next[1].is_finite() {
            *z = next;
            sample
        } else {
            // Don't latch a fault into the recursive filter, or discard the other channel.
            *z = [0.0; 2];
            0.0
        }
    }
}

/// The equalizer (rekordbox's default "DJM-900NXS2" type): a high shelf at 2.2 kHz, a peak at
/// 1 kHz and a low shelf at 250 Hz in series, in that order.
pub struct Eq3 {
    bands: [Biquad; 3],
    /// Knob positions the coefficients were made for (low, mid, high) and the rate.
    made: ([f32; 3], u32),
    /// Positions in use, moving toward the knobs (so a turned knob does not step).
    cur: [f32; 3],
    /// The "DJM-900NXS" EQ type: three peaking filters at 13 kHz, 1 kHz and 70 Hz.
    pub nxs: bool,
    made_nxs: bool,
}

impl Eq3 {
    /// Use the exact coefficients of the deck's EQ for a parallel signal.
    /// The histories are signal-specific and the knob ramps advance only once.
    pub(crate) fn match_response(&mut self, deck: &Self) {
        for (band, src) in self.bands.iter_mut().zip(&deck.bands) {
            *band = Biquad { z: band.z, ..*src };
        }
    }

    pub fn new() -> Eq3 {
        Eq3 {
            bands: [Biquad::unity(); 3],
            made: ([-1.0; 3], 0),
            cur: [0.5; 3],
            nxs: false,
            made_nxs: false,
        }
    }

    /// Before a block: move toward the knob positions (low, mid, high) and remake the filters
    /// if they moved. `frames`: the block's length, for the speed of the move.
    pub fn prepare(&mut self, rate: u32, knobs: [f32; 3], frames: usize) {
        // A full sweep of a knob takes about 20 ms.
        // An invalid controller/state value must not poison the smoothed knob
        // (and its filter coefficients) for every later track.
        let rate = rate.max(1);
        let step = (frames as f32 / (0.02 * rate as f32)).min(1.0);
        for (c, k) in self.cur.iter_mut().zip(knobs) {
            if !c.is_finite() {
                *c = 0.5;
            }
            if k.is_finite() {
                *c += (k.clamp(0.0, 1.0) - *c).clamp(-step, step);
            }
        }
        if self.made != (self.cur, rate) || self.made_nxs != self.nxs {
            self.made = (self.cur, rate);
            self.made_nxs = self.nxs;
            let r = rate as f64;
            if self.nxs {
                // rekordbox's `Equalizer`: high, mid, low in series, all three with the MID
                // knob's gain law; the Q argument is 0.0802 (0.1103 for MID) times the gain
                // or its inverse, whichever is over 1 (its Q tables follow that exactly).
                for (band, (freq, q0, knob)) in [
                    (13000.0, 0.0802, 2usize),
                    (1000.0, 0.1103, 1),
                    (70.0, 0.0802, 0),
                ]
                .into_iter()
                .enumerate()
                {
                    let g = mid_db_q(self.cur[knob]).0 as f64;
                    let a = 10f64.powf(g / 20.0);
                    self.bands[band].peaking(r, freq, g, q0 * a.max(1.0 / a));
                }
                return;
            }
            self.bands[0].high_shelf(r, 2200.0, shelf_db(self.cur[2]) as f64, 2.0);
            let (g, q) = mid_db_q(self.cur[1]);
            self.bands[1].peaking(r, 1000.0, g as f64, q as f64);
            self.bands[2].low_shelf(r, 250.0, shelf_db(self.cur[0]) as f64, 1.5);
        }
    }

    #[inline]
    pub fn run(&mut self, ch: usize, x: f32) -> f32 {
        let x = self.bands[0].run(ch, x);
        let x = self.bands[1].run(ch, x);
        self.bands[2].run(ch, x)
    }
}

#[cfg(test)]
#[test]
fn mixer_eq_ignores_a_nonfinite_knob_and_recovers_from_invalid_previous_state() {
    let mut eq = Eq3::new();
    let mut clean = Eq3::new();
    eq.prepare(48_000, [0.3, f32::NAN, 0.6], 1_024);
    clean.prepare(48_000, [0.3, 0.5, 0.6], 1_024);
    for i in 0..128 {
        let x = (i as f32 * 0.03125).sin();
        assert_eq!(eq.run(0, x), clean.run(0, x));
        assert_eq!(eq.run(1, -x), clean.run(1, -x));
    }
    eq.cur[1] = f32::INFINITY;
    eq.prepare(48_000, [0.3, 0.8, 0.6], 1_024);
    assert_eq!(eq.cur, [0.3, 0.8, 0.6]);
    assert!(eq.run(0, 0.4).is_finite());
}

/// The peak limiter of the master, the headphones and the recorder, after rekordbox's
/// `Limitter`: stereo-linked, sample by sample, no look-ahead. An immediate sample-peak
/// ceiling protects each overloaded frame; the slower gain envelope falls with a 3 ms time
/// constant while the output is over full scale, holds for 50 ms after the input was last
/// over, then recovers with a 600 ms time constant to unity, where the audio is untouched.
/// (rekordbox's hold restarts while the output stays within 3 dB of full scale, which kept
/// a loud passage after an over turned down indefinitely.) A non-finite sample is silence.
pub struct Limiter {
    gain: f32,
    hold: u32,
    rate: u32,
    attack: f32,
    release: f32,
    hold_len: u32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub const fn new() -> Limiter {
        Limiter {
            gain: 1.0,
            hold: 0,
            rate: 0,
            attack: 1.0,
            release: 1.0,
            hold_len: 0,
        }
    }

    fn prepare(&mut self, rate: u32) {
        if rate != self.rate {
            self.rate = rate;
            self.attack = (-1000.0 / (rate as f32 * 3.0)).exp();
            self.release = (1000.0 / (rate as f32 * 600.0)).exp();
            self.hold_len = (0.05 * rate as f32).round() as u32;
        }
    }

    pub fn process(&mut self, out: &mut [f32], channels: usize, rate: u32, enabled: bool) {
        self.prepare(rate);
        if !enabled && self.gain >= 1.0 {
            return;
        }
        for f in out.chunks_mut(channels.max(1)) {
            self.frame(f, enabled);
        }
    }

    /// One frame, in place.
    #[inline]
    fn frame(&mut self, f: &mut [f32], enabled: bool) {
        // A non-finite sample is silence here: it must not decide the frame's gain and
        // so silence the other channel.
        let mut raw = 0.0f32;
        for v in f.iter_mut() {
            if !v.is_finite() {
                *v = 0.0;
            }
            raw = raw.max(v.abs());
        }
        let mut p = 0.0f32;
        for v in f.iter_mut() {
            *v *= self.gain;
            p = p.max(v.abs());
        }
        if enabled && p > 1.0 {
            // Correct the current frame as well as updating the next frame's envelope.
            // A post-mix stereo ratio stays intact even if only one side peaks. This is
            // sample-peak protection, not a true-peak limiter or a delayed audio path.
            for v in f {
                *v /= p;
            }
            self.gain *= self.attack;
            self.hold = self.hold_len;
        } else if enabled && raw > 1.0 {
            // Still over at unity gain: keep the reduction for the hold time.
            self.hold = self.hold_len;
        } else if self.hold > 0 && enabled {
            self.hold -= 1;
        } else {
            // Under full scale at unity: return to unity, where the audio is untouched.
            // (The hold used to restart on every frame between -3 and 0 dBFS, which kept
            // a loud passage after an over turned down indefinitely.)
            self.gain = (self.gain * self.release).min(1.0);
        }
    }
}

/// The most frames the master's look-ahead delays by: 1 ms at 192 kHz, with room.
pub const LOOK_AHEAD_FRAMES: usize = 256;

/// The master limiter's look-ahead at `rate`, in frames: 1 ms (at least two frames, and
/// shorter only above 255 kHz).
pub fn look_ahead_frames(rate: u32) -> usize {
    (rate as usize)
        .div_ceil(1000)
        .clamp(2, LOOK_AHEAD_FRAMES - 1)
}

/// A stereo delay line in fixed storage: the master's look-ahead, and the identical delay of
/// the headphone bus's cued decks so they stay sample-aligned with the master they are mixed
/// with. A rate change only shortens or lengthens it in place; nothing is allocated.
pub struct Delay {
    line: [[f32; 2]; LOOK_AHEAD_FRAMES],
    at: usize,
    len: usize,
}

impl Delay {
    pub const fn new() -> Delay {
        Delay {
            line: [[0.0; 2]; LOOK_AHEAD_FRAMES],
            at: 0,
            len: 1,
        }
    }

    /// Empty the line and set its delay (frames).
    pub fn reset(&mut self, len: usize) {
        self.line = [[0.0; 2]; LOOK_AHEAD_FRAMES];
        self.at = 0;
        self.len = len.clamp(1, LOOK_AHEAD_FRAMES);
    }

    /// The frame `len` frames ago; `x` takes its place.
    #[inline]
    pub fn push(&mut self, x: [f32; 2]) -> [f32; 2] {
        let y = std::mem::replace(&mut self.line[self.at], x);
        self.at += 1;
        if self.at == self.len {
            self.at = 0;
        }
        y
    }
}

impl Default for Delay {
    fn default() -> Self {
        Self::new()
    }
}

/// A moving average of the gain envelope over a fixed window (at most half the look-ahead
/// storage), counting entries below unity so a run of unity reads exactly 1.0 again.
struct Average {
    ring: [f32; LOOK_AHEAD_FRAMES / 2 + 1],
    at: usize,
    len: usize,
    sum: f64,
    below: usize,
}

impl Average {
    const fn new() -> Average {
        Average {
            ring: [1.0; LOOK_AHEAD_FRAMES / 2 + 1],
            at: 0,
            len: 1,
            sum: 1.0,
            below: 0,
        }
    }

    fn reset(&mut self, len: usize) {
        self.ring = [1.0; LOOK_AHEAD_FRAMES / 2 + 1];
        self.at = 0;
        self.len = len.clamp(1, self.ring.len());
        self.sum = self.len as f64;
        self.below = 0;
    }

    #[inline]
    fn next(&mut self, g: f32) -> f32 {
        let old = std::mem::replace(&mut self.ring[self.at], g);
        self.at += 1;
        if self.at == self.len {
            self.at = 0;
        }
        self.below = self.below + usize::from(g < 1.0) - usize::from(old < 1.0);
        if self.below == 0 {
            // Unity throughout: exactly, whatever rounding the running sum gathered.
            self.sum = self.len as f64;
            return 1.0;
        }
        self.sum += f64::from(g) - f64::from(old);
        (self.sum / self.len as f64) as f32
    }
}

/// The master's look-ahead law (#120): the output is the input 1 ms late, and the gain for
/// each output frame is already down where an over arrives instead of catching up on it.
///
/// Each input frame asks for the gain that brings it to full scale. The envelope takes that
/// at once and holds it for 50 ms after the input was last over, then recovers towards unity
/// with a 600 ms time constant, as the rekordbox law does. Two moving averages spanning the
/// look-ahead smooth the envelope into an S-shaped ramp, applied to the delayed frame. Every
/// envelope value in the averages' window is at or below what the delayed frame needs, so no
/// sample leaves above full scale, and the over is never squared off. Below full scale the
/// output is the input, delayed, bit for bit.
pub struct LookAhead {
    delay: Delay,
    first: Average,
    second: Average,
    env: f32,
    hold: u32,
    hold_len: u32,
    release: f32,
    rate: u32,
    frames: usize,
}

impl LookAhead {
    pub const fn new() -> LookAhead {
        LookAhead {
            delay: Delay::new(),
            first: Average::new(),
            second: Average::new(),
            env: 1.0,
            hold: 0,
            hold_len: 0,
            release: 1.0,
            rate: 0,
            frames: 2,
        }
    }

    /// The delay at the current rate, in frames.
    pub fn latency(&self) -> usize {
        self.frames
    }

    fn prepare(&mut self, rate: u32) {
        if rate == self.rate {
            return;
        }
        self.rate = rate;
        self.frames = look_ahead_frames(rate);
        // The two averages together span the look-ahead and the frame itself.
        let a = (self.frames + 2) / 2;
        self.first.reset(a);
        self.second.reset(self.frames + 2 - a);
        self.delay.reset(self.frames);
        self.env = 1.0;
        self.hold = 0;
        // The hold must outlast the averages' window: 50 ms is far longer than 1 ms.
        self.hold_len = ((0.05 * rate as f32).round() as u32).max(self.frames as u32 + 2);
        self.release = (1000.0 / (rate as f32 * 600.0)).exp();
    }

    /// One stereo frame: in, and out `latency` frames later.
    #[inline]
    fn frame(&mut self, x: [f32; 2]) -> [f32; 2] {
        let x = x.map(|v| if v.is_finite() { v } else { 0.0 });
        let peak = x[0].abs().max(x[1].abs());
        if peak > 1.0 {
            self.env = self.env.min(1.0 / peak);
            self.hold = self.hold_len;
        } else if self.hold > 0 {
            self.hold -= 1;
        } else if self.env < 1.0 {
            self.env = (self.env * self.release).min(1.0);
        }
        let g = self.second.next(self.first.next(self.env));
        let y = self.delay.push(x);
        if g >= 1.0 {
            return y;
        }
        let mut y = y.map(|v| v * g);
        // The averages are exact to a few parts in 10^7; never let that rounding over.
        let p = y[0].abs().max(y[1].abs());
        if p > 1.0 {
            y = y.map(|v| v / p);
        }
        y
    }
}

impl Default for LookAhead {
    fn default() -> Self {
        Self::new()
    }
}

/// The master limiter: the look-ahead law, or rekordbox's law with no delay when rekordbox
/// parity is on (or the bus is not stereo). A change between them crossfades over 10 ms, and
/// `delay_cue` gives the headphone bus's cued decks exactly the same delay, so the master and
/// the cued decks it is mixed with in the headphones stay sample-aligned throughout.
pub struct MasterLimiter {
    law: Limiter,
    ahead: LookAhead,
    cue: Delay,
    cue_fresh: bool,
    /// The look-ahead path's share of the output: now, at the start of the last block, and
    /// where it is heading.
    mix: f32,
    block_mix: f32,
    target: f32,
    step: f32,
    rate: u32,
}

impl MasterLimiter {
    pub const fn new() -> MasterLimiter {
        MasterLimiter {
            law: Limiter::new(),
            ahead: LookAhead::new(),
            cue: Delay::new(),
            cue_fresh: false,
            mix: 0.0,
            block_mix: 0.0,
            target: 0.0,
            step: 0.0,
            rate: 0,
        }
    }

    /// The delay the master has now, in frames (0 with rekordbox's law).
    #[cfg(test)]
    pub fn latency(&self) -> usize {
        if self.mix >= 1.0 {
            self.ahead.latency()
        } else {
            0
        }
    }

    #[inline]
    fn approach(mix: f32, target: f32, step: f32) -> f32 {
        if mix < target {
            (mix + step).min(target)
        } else {
            (mix - step).max(target)
        }
    }

    /// Limit the master block `out` in place. `look_ahead`: the look-ahead law is wanted.
    pub fn process(&mut self, out: &mut [f32], channels: usize, rate: u32, look_ahead: bool) {
        let target = if look_ahead && channels == 2 {
            1.0
        } else {
            0.0
        };
        if rate != self.rate {
            // A new stream: no fade from the old one's state.
            self.rate = rate;
            self.law = Limiter::new();
            self.ahead = LookAhead::new();
            self.cue.reset(look_ahead_frames(rate));
            self.cue_fresh = false;
            self.mix = target;
        }
        self.law.prepare(rate);
        self.ahead.prepare(rate);
        if target != self.target {
            self.target = target;
            self.step = 1.0 / (0.01 * rate as f32).max(1.0);
            if target < 1.0 && self.mix >= 1.0 {
                // rekordbox's law starts fresh rather than from a stale envelope.
                self.law = Limiter::new();
                self.law.prepare(rate);
            }
        }
        self.block_mix = self.mix;
        if channels != 2 {
            self.mix = 0.0;
            self.law.process(out, channels, rate, true);
            return;
        }
        let mut mix = self.mix;
        for f in out.chunks_exact_mut(2) {
            // The look-ahead runs in both modes, so its delay is full when it takes over.
            let ahead = self.ahead.frame([f[0], f[1]]);
            mix = Self::approach(mix, self.target, self.step);
            if mix >= 1.0 {
                f.copy_from_slice(&ahead);
            } else {
                self.law.frame(f, true);
                if mix > 0.0 {
                    for (v, a) in f.iter_mut().zip(ahead) {
                        *v = mix * a + (1.0 - mix) * *v;
                    }
                }
            }
        }
        self.mix = mix;
    }

    /// Delay the headphone bus's cued decks as the last master block was: call it once after
    /// each `process`, with a block of the same length, before the master joins them.
    pub fn delay_cue(&mut self, cue: &mut [f32]) {
        if cue.is_empty() {
            // No headphones this block: the line restarts empty when they return.
            self.cue_fresh = false;
            return;
        }
        if !self.cue_fresh {
            self.cue.reset(self.ahead.latency());
            self.cue_fresh = true;
        }
        let mut mix = self.block_mix;
        if mix <= 0.0 && self.target <= 0.0 {
            // rekordbox's law: no delay. Keep the line current for a later switch.
            for f in cue.chunks_exact(2) {
                self.cue.push([f[0], f[1]]);
            }
            return;
        }
        for f in cue.chunks_exact_mut(2) {
            let late = self.cue.push([f[0], f[1]]);
            mix = Self::approach(mix, self.target, self.step);
            if mix >= 1.0 {
                f.copy_from_slice(&late);
            } else {
                for (v, l) in f.iter_mut().zip(late) {
                    *v = mix * l + (1.0 - mix) * *v;
                }
            }
        }
    }
}

impl Default for MasterLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// What a level meter shows from one reading to the next (rekordbox: read every 36 ms, a
/// higher peak shows at once, otherwise the level falls 2 dB per reading).
pub fn meter_fall(shown_db: f32, peak: f32, seconds: f32) -> f32 {
    let new = if peak > 0.0 {
        20.0 * peak.min(1.0).log10()
    } else {
        -120.0
    };
    new.max(shown_db - 2.0 * seconds / 0.036).max(-120.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(f: &mut dyn FnMut(f32) -> f32, freq: f32) -> f32 {
        let n = 48000;
        let mut acc = 0.0f64;
        for i in 0..n {
            let y = f((i as f32 * freq * std::f32::consts::TAU / 48000.0).sin());
            if i >= n / 2 {
                acc += (y * y) as f64;
            }
        }
        10.0 * ((acc / (n / 2) as f64) as f32 * 2.0).log10()
    }

    #[test]
    fn knob_and_fader_laws() {
        assert_eq!(trim_gain(0.0), 0.0);
        assert!((trim_db(0.5)).abs() < 0.1);
        assert!((trim_db(1.0) - 8.79).abs() < 0.01);
        assert!(
            (shelf_db(0.0) + 26.0).abs() < 0.01
                && shelf_db(0.5) == 0.0
                && (shelf_db(1.0) - 6.0).abs() < 0.01
        );
        assert!(
            (mid_db_q(0.0).0 + 26.38).abs() < 0.01
                && mid_db_q(0.5).0 == 0.0
                && (mid_db_q(1.0).0 - 6.0).abs() < 0.01
        );
        for curve in 0..3 {
            assert_eq!(channel_fader_gain(0.0, curve), 0.0);
            assert!((channel_fader_gain(1.0, curve) - 1.0).abs() < 1e-6);
            let mut prev = 0.0;
            for i in 0..=100 {
                let g = channel_fader_gain(i as f32 / 100.0, curve);
                assert!(g >= prev);
                prev = g;
            }
        }
        // Linear curve: -12 dB at half way; the exponential curve is lower there, the logarithmic higher.
        assert!((20.0 * channel_fader_gain(0.5, 1).log10() + 12.0).abs() < 0.2);
        assert!(
            channel_fader_gain(0.5, 0) < channel_fader_gain(0.5, 1)
                && channel_fader_gain(0.5, 2) > channel_fader_gain(0.5, 1)
        );
    }

    #[test]
    fn equalizer_is_flat_at_the_centre_and_reaches_its_gains() {
        let mut eq = Eq3::new();
        eq.prepare(48000, [0.5; 3], 48000);
        for f in [40.0, 250.0, 1000.0, 2200.0, 12000.0] {
            assert!(level(&mut |x| eq.run(0, x), f).abs() < 0.01, "{f} Hz");
        }
        let mut cut = |knobs: [f32; 3], f: f32| {
            let mut eq = Eq3::new();
            eq.prepare(48000, knobs, 48000);
            eq.prepare(48000, knobs, 48000);
            level(&mut |x| eq.run(0, x), f)
        };
        // LOW fully left: -26 dB in the bass, the top untouched. Fully right: +6 dB.
        assert!((cut([0.0, 0.5, 0.5], 30.0) + 26.0).abs() < 1.0);
        assert!(cut([0.0, 0.5, 0.5], 8000.0).abs() < 0.3);
        assert!((cut([1.0, 0.5, 0.5], 30.0) - 6.0).abs() < 0.3);
        // HIGH likewise in the treble.
        // (The shelf is gentle: 1 dB short of its full cut at 16 kHz, as the formula gives.)
        assert!((cut([0.5, 0.5, 0.0], 16000.0) + 26.0).abs() < 1.5);
        assert!(cut([0.5, 0.5, 0.0], 60.0).abs() < 0.3);
        assert!((cut([0.5, 0.5, 1.0], 16000.0) - 6.0).abs() < 0.3);
        // MID at 1 kHz.
        assert!((cut([0.5, 0.0, 0.5], 1000.0) + 26.38).abs() < 0.2);
        assert!((cut([0.5, 1.0, 0.5], 1000.0) - 6.0).abs() < 0.1);
    }

    #[test]
    fn equalizer_fault_recovers_on_the_next_clean_sample_without_resetting_the_other_channel() {
        for rate in [44100, 48000, 96000] {
            for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut actual = Eq3::new();
                let mut reference = Eq3::new();
                for eq in [&mut actual, &mut reference] {
                    eq.prepare(rate, [0.7, 0.2, 0.9], rate as usize);
                    for _ in 0..64 {
                        eq.run(1, 0.25);
                    }
                }
                assert_eq!(actual.run(0, invalid), 0.0);
                for x in [0.25, 0.0, -0.25, 0.0, 0.0] {
                    assert_eq!(actual.run(0, x), reference.run(0, x));
                    assert_eq!(actual.run(1, x), reference.run(1, x));
                }
            }
        }
    }

    #[test]
    fn biquad_checks_feedback_before_it_can_escape_on_the_next_frame() {
        let mut section = Biquad::unity();
        section.z[0][1] = f64::INFINITY;
        assert_eq!(section.run(0, 0.25), 0.0);
        assert_eq!(section.run(0, 0.25), 0.25);
        assert_eq!(section.run(1, -0.25), -0.25);
        // Finite doubles can still overflow at the actual f32 audio boundary.
        section.z[0][0] = f64::MAX;
        assert_eq!(section.run(0, 0.25), 0.0);
        assert_eq!(section.run(0, 0.25), 0.25);
    }

    #[test]
    fn limiter_holds_the_output_at_full_scale() {
        let mut lim = Limiter::new();
        let mut buf: Vec<f32> = (0..48000 * 2)
            .map(|i| ((i / 2) as f32 * 0.05).sin() * 2.0)
            .collect();
        lim.process(&mut buf, 2, 48000, true);
        // After the first few milliseconds the 6 dB overshoot is gone.
        let peak = buf[4800..].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak < 1.02, "{peak}");
        // A signal under full scale passes unchanged once the limiter has recovered.
        let mut lim = Limiter::new();
        let mut quiet: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let want = quiet.clone();
        lim.process(&mut quiet, 2, 48000, true);
        assert_eq!(quiet, want);
    }

    #[test]
    fn the_limiter_returns_to_unity_and_bit_identical_audio_after_an_over() {
        // Review of #258: the hold restarted on every frame between -3 and 0 dBFS, so after
        // a 5 ms +1 dB over a -0.5 dBFS sine stayed about 1 dB down, every sample changed.
        // That now reaches recordings, headphones and the Export master.
        for rate in [44_100u32, 48_000, 96_000] {
            let sine = |amp: f32, i: usize| {
                amp * (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin()
            };
            let over = rate as usize / 200; // 5 ms
            let n = rate as usize * 2;
            let input: Vec<f32> = (0..n)
                .flat_map(|i| {
                    let v = if i < over {
                        sine(1.122, i)
                    } else {
                        sine(0.944, i)
                    };
                    [v, -v]
                })
                .collect();
            let mut out = input.clone();
            let mut lim = Limiter::new();
            for block in out.chunks_mut(512) {
                lim.process(block, 2, rate, true);
            }
            assert!(out.iter().all(|v| v.abs() <= 1.0));
            // After the hold and release (well under a second) the audio is untouched.
            let settled = rate as usize * 2;
            let changed = out[settled..]
                .iter()
                .zip(&input[settled..])
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                changed, 0,
                "{rate} Hz: {changed} samples still changed a second after the over"
            );
        }
    }

    #[test]
    fn a_non_finite_sample_cannot_silence_the_other_channel() {
        for bad in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            let mut lim = Limiter::new();
            let mut frames = [bad, 0.5, 0.25, -0.25, 0.5, bad];
            lim.process(&mut frames, 2, 48_000, true);
            assert_eq!(frames, [0.0, 0.5, 0.25, -0.25, 0.5, 0.0], "{bad}");
        }
    }

    #[test]
    fn limiter_bounds_the_first_transient_without_extra_latency() {
        for rate in [44100, 48000, 96000] {
            let mut limiter = Limiter::new();
            let mut samples = [2.0, -0.5, 0.5, 0.25, -2.0, 0.75];
            limiter.process(&mut samples, 2, rate, true);
            assert_eq!(&samples[..2], &[1.0, -0.25]);
            assert!(samples[2] > 0.49 && samples[2] < 0.5);
            assert_eq!(samples[3], samples[2] * 0.5);
            assert_eq!(samples[4], -1.0);
            assert!((samples[5] - 0.375).abs() < 1e-6);

            let mut limiter = Limiter::new();
            let mut export = [2.0, -0.5];
            limiter.process(&mut export, 2, rate, false);
            assert_eq!(export, [2.0, -0.5]); // Export uses the independent device soft knee.
        }
    }

    /// A 1 kHz texture at -6 dBFS with two kinds of over, each 3 dB above full scale: a 1 kHz
    /// sine burst (60 ms) and a kick (a 55 Hz sine falling in pitch and level, 120 ms).
    /// Interleaved stereo (right = -0.8 x left), with the bursts' onsets.
    pub(super) fn bursts(rate: u32) -> (Vec<f32>, [usize; 2]) {
        use std::f64::consts::TAU;
        let r = f64::from(rate);
        let n = (r * 0.6) as usize;
        let (sine_at, kick_at) = ((r * 0.1) as usize, (r * 0.35) as usize);
        let over = 10f64.powf(3.0 / 20.0);
        let mut phase = 0.0f64;
        let x: Vec<f32> = (0..n)
            .flat_map(|i| {
                let t = i as f64 / r;
                let sine = if (sine_at..sine_at + (r * 0.06) as usize).contains(&i) {
                    over
                } else {
                    0.5
                };
                let mut v = sine * (TAU * 1000.0 * t).sin();
                if i >= kick_at {
                    let k = (i - kick_at) as f64 / r;
                    if k < 0.12 {
                        phase += TAU * (55.0 + 120.0 * (-k / 0.02).exp()) / r;
                        // The texture ducks under the kick, as in a mix; the kick alone is over.
                        v = 0.1 * v + over * (-k / 0.05).exp() * phase.sin();
                    }
                }
                [v as f32, (-0.8 * v) as f32]
            })
            .collect();
        (x, [sine_at, kick_at])
    }

    /// What a limiter makes of `bursts`: its highest sample, the strongest of the sine burst's
    /// 2nd to 5th harmonics in its first 10 ms (dB re its fundamental), the longest run of
    /// samples within 0.01 % of the burst's own top in either burst, the same run in the input
    /// (a sine's own top is that flat for a few samples at high rates; a squared top is far
    /// longer), and the crest factor of the sine burst's first 2 ms against the texture's (dB).
    /// `latency`: the limiter's delay in frames.
    pub(super) fn burst_report(
        rate: u32,
        latency: usize,
        mut limit: impl FnMut(&mut [f32]),
    ) -> (f32, f64, usize, usize, f64) {
        use crate::sinc::measure::{db, tone_level};
        let (x, [sine_at, kick_at]) = bursts(rate);
        let mut y = x.clone();
        for block in y.chunks_mut(2 * 256) {
            limit(block);
        }
        let left: Vec<f64> = y.chunks(2).map(|f| f64::from(f[0])).collect();
        let peak = y.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let r = rate as usize;
        let ms = |m: usize| r * m / 1000;
        let delay = latency;
        let w = &left[sine_at + delay..sine_at + delay + ms(10)];
        let f1 = tone_level(w, rate as f64, 1000.0);
        let harmonics = (2..=5)
            .map(|h| db(tone_level(w, rate as f64, 1000.0 * h as f64) / f1))
            .fold(f64::NEG_INFINITY, f64::max);
        let flat_run = |signal: &[f64], delay: usize| {
            let mut run = 0;
            for at in [sine_at, kick_at] {
                let span = &signal[at + delay..at + delay + ms(60)];
                let top = span.iter().fold(0.0f64, |a, v| a.max(v.abs()));
                let mut current = 0;
                for v in span {
                    current = if v.abs() >= top * 0.9999 {
                        current + 1
                    } else {
                        0
                    };
                    run = run.max(current);
                }
            }
            run
        };
        let run = flat_run(&left, delay);
        let natural = flat_run(&x.chunks(2).map(|f| f64::from(f[0])).collect::<Vec<_>>(), 0);
        let crest = |s: &[f64]| {
            let p = s.iter().fold(0.0f64, |a, v| a.max(v.abs()));
            let rms = (s.iter().map(|v| v * v).sum::<f64>() / s.len() as f64).sqrt();
            db(p / rms)
        };
        let step = crest(&left[sine_at + delay..sine_at + delay + ms(2)]);
        let texture = crest(&left[ms(20)..ms(22)]);
        (peak, harmonics, run, natural, step - texture)
    }

    #[test]
    fn overs_are_turned_down_smoothly_without_squared_tops() {
        // #120: the limiter divided each over frame by its own peak with no look-ahead, so the
        // first millisecond or two of every new over was squared off at full scale (rekordbox's
        // law, measured here as before: 27 to 117 samples flat, harmonics at -47 dB). The
        // master's look-ahead brings the gain down before the over arrives.
        let mut report = Vec::new();
        let mut ok = true;
        for rate in [44_100u32, 48_000, 96_000, 192_000] {
            let mut lim = MasterLimiter::new();
            let latency = look_ahead_frames(rate);
            let (peak, harmonics, run, natural, crest) =
                burst_report(rate, latency, |b| lim.process(b, 2, rate, true));
            report.push(format!("{rate} Hz: delay {} frames, peak {peak}, harmonics {harmonics:.1} dB, flat run {run} (input {natural}), step crest {crest:+.2} dB", lim.latency()));
            ok &= lim.latency() == latency
                && peak <= 1.0
                && harmonics < -50.0
                && run <= natural + 1
                && crest.abs() <= 3.0;
            // rekordbox's law, as before.
            let mut law = Limiter::new();
            let (peak, harmonics, run, natural, crest) =
                burst_report(rate, 0, |b| law.process(b, 2, rate, true));
            report.push(format!("  rekordbox law: peak {peak}, harmonics {harmonics:.1} dB, flat run {run} (input {natural}), step crest {crest:+.2} dB"));
            ok &= peak <= 1.0;
        }
        eprintln!("{}", report.join("\n"));
        assert!(ok, "{}", report.join("; "));
    }

    #[test]
    fn the_look_ahead_delays_audio_below_full_scale_bit_for_bit_and_holds_every_over() {
        for rate in [44_100u32, 48_000, 96_000, 192_000] {
            let d = look_ahead_frames(rate);
            assert_eq!(d, (rate as usize).div_ceil(1000));
            // Quiet audio: the input, d frames late, exactly.
            let quiet: Vec<f32> = (0..4000)
                .flat_map(|i| {
                    let v = (i as f32 * 0.031).sin() * 0.9;
                    [v, -v * 0.5]
                })
                .collect();
            let mut out = quiet.clone();
            let mut lim = MasterLimiter::new();
            for block in out.chunks_mut(2 * 61) {
                lim.process(block, 2, rate, true);
            }
            assert!(out[..2 * d].iter().all(|v| *v == 0.0));
            assert_eq!(&out[2 * d..], &quiet[..quiet.len() - 2 * d], "{rate} Hz");
            // Full-scale noise 12 dB over, with silences: never above full scale, and unity
            // again (bit for bit) after the hold and release.
            let mut seed = 0x2545_f491_u32;
            let mut noise = |i: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let loud = (i / 2000) % 3 == 0 && i < rate as usize;
                (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * if loud { 4.0 } else { 0.4 }
            };
            let n = 3 * rate as usize;
            let input: Vec<f32> = (0..n).flat_map(|i| [noise(i), noise(i)]).collect();
            let mut out = input.clone();
            let mut lim = MasterLimiter::new();
            for block in out.chunks_mut(2 * 256) {
                lim.process(block, 2, rate, true);
            }
            let peak = out.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            assert!(peak <= 1.0, "{rate} Hz: {peak}");
            let settled = 2 * (2 * rate as usize);
            assert_eq!(
                &out[settled..],
                &input[settled - 2 * d..input.len() - 2 * d],
                "{rate} Hz: unity after release"
            );
        }
    }

    #[test]
    fn parity_keeps_rekordbox_law_with_no_delay_and_a_switch_crossfades() {
        let rate = 48_000;
        let (x, _) = bursts(rate);
        // Parity: exactly the rekordbox law, block for block.
        let (mut master, mut law) = (MasterLimiter::new(), Limiter::new());
        let (mut a, mut b) = (x.clone(), x.clone());
        for (pa, pb) in a.chunks_mut(2 * 256).zip(b.chunks_mut(2 * 256)) {
            master.process(pa, 2, rate, false);
            law.process(pb, 2, rate, true);
        }
        assert_eq!(a, b);
        assert_eq!(master.latency(), 0);
        // A mono bus always keeps the law.
        let mut mono = MasterLimiter::new();
        let mut m = vec![2.0f32, 0.5, 0.25];
        let mut want = m.clone();
        mono.process(&mut m, 1, rate, true);
        Limiter::new().process(&mut want, 1, rate, true);
        assert_eq!(m, want);
        // Switching law mid-stream fades over 10 ms: no jump bigger than the signal's own steps.
        let tone: Vec<f32> = (0..rate as usize)
            .flat_map(|i| {
                let v = (i as f32 * std::f32::consts::TAU * 220.0 / rate as f32).sin() * 0.8;
                [v, v]
            })
            .collect();
        let mut out = tone.clone();
        let mut lim = MasterLimiter::new();
        for (i, block) in out.chunks_mut(2 * 128).enumerate() {
            lim.process(block, 2, rate, (i / 40) % 2 == 0);
        }
        let step = |s: &[f32]| {
            s.chunks(2)
                .collect::<Vec<_>>()
                .windows(2)
                .map(|w| (w[1][0] - w[0][0]).abs())
                .fold(0.0f32, f32::max)
        };
        assert!(
            step(&out) < 1.5 * step(&tone),
            "{} vs {}",
            step(&out),
            step(&tone)
        );
        assert!(out.iter().all(|v| v.abs() <= 1.0));
    }

    #[test]
    fn the_headphone_delay_follows_the_master_through_a_switch_and_allocates_nothing() {
        // The cued decks get exactly the master's delay and crossfade, frame for frame.
        for rate in [44_100u32, 96_000, 192_000] {
            let signal: Vec<f32> = (0..rate as usize / 2)
                .flat_map(|i| {
                    let v = ((i * 7919) % 1000) as f32 / 1000.0 - 0.5;
                    [v, -v]
                })
                .collect();
            let mut master = signal.clone();
            let mut cue = signal.clone();
            let mut lim = MasterLimiter::new();
            let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                for (i, (m, c)) in master
                    .chunks_mut(2 * 100)
                    .zip(cue.chunks_mut(2 * 100))
                    .enumerate()
                {
                    lim.process(m, 2, rate, (i / 30) % 2 == 0);
                    lim.delay_cue(c);
                }
            });
            assert_eq!(heap, 0);
            // Below full scale the master is the delayed input too: both buses are identical.
            assert_eq!(master, cue, "{rate} Hz");
        }
    }

    #[test]
    fn headphones_mix_and_level() {
        // MIX at the CUE end: no master. Centre: both full. MASTER end: no cue.
        assert_eq!(cue_master_balance(0.0), 0.0);
        assert_eq!(cue_master_balance(0.5), 1.0);
        assert_eq!(cue_master_balance(1.0), 1.0);
        assert!((cue_master_balance(0.25) - 0.508).abs() < 0.01);
        assert_eq!(headphones_level(0.0), 0.0);
        assert!((20.0 * headphones_level(0.5).log10() + 15.7).abs() < 0.3);
        assert!((headphones_level(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn meter_rises_at_once_and_falls_two_db_per_reading() {
        assert!((meter_fall(-40.0, 1.0, 0.036)).abs() < 1e-6);
        assert!((meter_fall(0.0, 0.0, 0.036) + 2.0).abs() < 1e-6);
        assert!((meter_fall(0.0, 0.0, 0.072) + 4.0).abs() < 1e-6);
    }
}
