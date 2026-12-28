//! Band-limited interpolation for the decks' source reads (#123).
//!
//! The decks read decoded audio at fractional positions, at any rate: a file at another sample
//! rate than the device, a tempo or key change, a pitch bend. A 4-point cubic did this before,
//! with no filtering: a 16 kHz tone in a 44.1 kHz file on a 48 kHz output left an image at
//! 19.9 kHz only 13.8 dB down, and a 96 kHz file on a 48 kHz output folded a 30 kHz tone to
//! 18 kHz at full level.
//!
//! `read` uses a Kaiser-windowed sinc (β = 10, 32 zero crossings each side, about 100 dB of
//! stopband) from polyphase tables. Its cutoff follows the read rate: the source's Nyquist
//! frequency when the deck reads at most one source frame per output frame, and the output's
//! (in source terms, the source's Nyquist divided by the rate) when it reads faster, down to
//! an eighth of it (192 kHz files on 44.1 kHz up to +60 %). The transition band spans 10 %
//! either side of the cutoff, so images and aliases are at least 90 dB down except where they
//! land in the top tenth of the band below the lower Nyquist frequency (above 19.8 kHz for a
//! 44.1 kHz file, above 21.6 kHz on a 48 kHz output for a faster read).
//!
//! - **Cutoff steps:** the tables hold 32 cutoffs per octave. A read uses the nearest step
//!   (within 1.1 % of its own cutoff), and across the middle eighth between two steps it
//!   blends their weights, so sweeping the rate never switches the filter abruptly and the
//!   treble is not cut by rounding down.
//! - **Short kernel:** reading at most half a source frame per output frame while the file's
//!   frames still arrive at 42 kHz or more in output time (an output at least twice the
//!   file's rate, at about the file's own speed), every image lies above 21 kHz. A 34-tap
//!   kernel (β = 8, flat to 0.95 of the file's Nyquist, 75 dB down from 1.27 of it: the
//!   images of everything up to 16 kHz in a 44.1 kHz file) is enough, and costs about two
//!   thirds. Its weights blend into the full kernel's as the read rate goes from 0.47 to 0.5
//!   source frames per output frame (a 44.1 kHz file on 96 kHz reads 0.459, a 48 kHz one
//!   0.5) and as the file's frames slow from 42 to 40 kHz (a 44.1 kHz file on 96 or 192 kHz
//!   pitched down 4.8 to 9.3 %), so neither switches the filter abruptly either. A blended
//!   read costs about 1.3 times a full one (it interpolates both rows across the short one).
//! - **Exact path:** a whole frame read at most one source frame per output frame, with no
//!   share of the short kernel, is the sample itself; the decks keep their positions on whole
//!   frames when they play at the file's own rate (`audio::render_signal`), and every other
//!   read at exactly half rate is one too. A constant reads back exactly anywhere: the
//!   kernel filters the differences from the nearest frame.
//!
//! The whole track is in memory, so the kernel is centred on the read position: no latency.
//! `read` uses no heap and no locks. `warm` builds the tables (about 12 MB, 50 to 80 ms); the
//! player calls it when it starts, the output before each stream, and every decode (deck
//! loads, sampler pads, analysis) first, on its worker thread. A read before then uses the
//! cubic, as a safety net.

use std::f64::consts::PI;
use std::sync::OnceLock;

/// Zero crossings on each side at full cutoff.
pub const HALF: usize = 32;
const BETA: f64 = 10.0;
/// Cutoff steps per octave, and octaves below the source's Nyquist frequency.
const PER_OCTAVE: usize = 32;
const OCTAVES: usize = 3;
const LEVELS: usize = PER_OCTAVE * OCTAVES + 1;
/// The lowest cutoff, as a fraction of the source's Nyquist: reads up to eight source frames
/// per output frame are filtered fully.
pub const MIN_CUT: f64 = 0.125;
/// Phases per source frame at full cutoff; narrower kernels are smoother and need fewer, in
/// proportion, down to `MIN_PHASES`. The weights are interpolated linearly between phases.
const MAX_PHASES: usize = 512;
const MIN_PHASES: usize = 64;
/// The share of each cutoff step, centred on its middle, over which a read blends the two
/// neighbouring steps' weights.
const BLEND: f64 = 0.125;
/// The short kernel: zero crossings, Kaiser β and cutoff (a fraction of the source's Nyquist):
/// flat to 0.95 of the file's Nyquist, 75 dB down from 1.27 of it.
const SHORT_HALF: usize = 18;
const SHORT_BETA: f64 = 8.0;
const SHORT_CUT: f64 = 1.11;
/// The short kernel's share of a read: all of it at read rates up to `SHORT_RATE`, fading
/// to none at `SHORT_BLEND_TO` ...
pub const SHORT_RATE: f64 = 0.47;
const SHORT_BLEND_TO: f64 = 0.5;
/// ... and none unless the file's frames arrive at least `SHORT_MIN_INPUT_HZ` often in output
/// time (read rate x output rate, Hz), so that every image lies above 20 kHz, growing to all of
/// it at `SHORT_FULL_INPUT_HZ`: a slowed-down or low-rate file keeps the full kernel.
pub const SHORT_MIN_INPUT_HZ: f64 = 40_000.0;
const SHORT_FULL_INPUT_HZ: f64 = 42_000.0;
/// Points per zero crossing of the prototypes the tables are built from.
const PROTO_RES: usize = 4096;

/// Polyphase rows: `phases + 1` rows of `2 * reach` weights for the frames
/// `i - reach + 1 ..= i + reach` around a read between frames `i` and `i + 1`.
struct Level {
    reach: usize,
    phases: usize,
    weights: Vec<f32>,
}

impl Level {
    /// The two rows around fraction `fr` and the position between them.
    #[inline]
    fn rows(&self, fr: f64) -> (&[f32], &[f32], f32) {
        let taps = 2 * self.reach;
        let x = fr * self.phases as f64;
        let phase = (x as usize).min(self.phases - 1);
        let f = (x - phase as f64) as f32;
        (
            &self.weights[phase * taps..(phase + 1) * taps],
            &self.weights[(phase + 1) * taps..(phase + 2) * taps],
            f,
        )
    }
}

struct Tables {
    /// Level k has the cutoff 2^(-k / PER_OCTAVE) of the source's Nyquist.
    levels: Vec<Level>,
    short: Level,
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-14 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

/// One side of a Kaiser-windowed sinc with `half` zero crossings, finely sampled.
fn prototype(half: usize, beta: f64) -> impl Fn(f64) -> f64 {
    let norm = bessel_i0(beta);
    let proto: Vec<f64> = (0..=half * PROTO_RES + 1)
        .map(|i| {
            let x = i as f64 / PROTO_RES as f64;
            if x >= half as f64 {
                return 0.0;
            }
            let sinc = if i == 0 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            let r = x / half as f64;
            sinc * bessel_i0(beta * (1.0 - r * r).max(0.0).sqrt()) / norm
        })
        .collect();
    move |x: f64| {
        let u = x.abs() * PROTO_RES as f64;
        let at = u as usize;
        if at >= half * PROTO_RES {
            return 0.0;
        }
        proto[at] + (u - at as f64) * (proto[at + 1] - proto[at])
    }
}

fn level(h: &dyn Fn(f64) -> f64, half: usize, c: f64, phases: usize) -> Level {
    let reach = (half as f64 / c).ceil() as usize;
    let mut weights = Vec::with_capacity((phases + 1) * 2 * reach);
    for phase in 0..=phases {
        let fr = phase as f64 / phases as f64;
        let row: Vec<f64> = (0..2 * reach)
            .map(|j| c * h(c * (j as f64 + 1.0 - reach as f64 - fr)))
            .collect();
        // Unity gain at DC for every phase (the windowed sinc's own is off by up to a few
        // parts per million).
        let sum: f64 = row.iter().sum();
        weights.extend(row.iter().map(|w| (w / sum) as f32));
    }
    Level {
        reach,
        phases,
        weights,
    }
}

fn build() -> Tables {
    let full = prototype(HALF, BETA);
    let levels = (0..LEVELS)
        .map(|k| {
            let c = (-(k as f64) / PER_OCTAVE as f64).exp2();
            let phases = ((MAX_PHASES as f64 * c).round() as usize).max(MIN_PHASES);
            level(&full, HALF, c, phases)
        })
        .collect();
    let short = level(
        &prototype(SHORT_HALF, SHORT_BETA),
        SHORT_HALF,
        SHORT_CUT,
        MAX_PHASES,
    );
    Tables { levels, short }
}

static TABLES: OnceLock<Tables> = OnceLock::new();

#[cfg(test)]
#[test]
fn resampling_tables_fit_one_shared_budget_line() {
    // Measure a fresh build even when another test already warmed TABLES.
    // The prototypes are freed before the measurement ends.
    let (tables, retained) = crate::rt_guard::heap_retained(build);
    let line = crate::memory_budget::RESAMPLING_TABLES;
    let bytes = u64::try_from(retained).unwrap();
    assert_eq!(tables.levels.len(), LEVELS);
    assert!(
        bytes <= line && bytes > line - crate::memory_budget::MIB,
        "table heap {bytes}, budget {line}"
    );
}

/// Build the kernel tables now, off the audio thread. `read` never builds them.
pub fn warm() {
    #[cfg(test)]
    WARM_CALLS.with(|n| n.set(n.get() + 1));
    TABLES.get_or_init(build);
}

#[cfg(test)]
thread_local! {
    /// Reads that went through a kernel on this thread (the exact path and the cubic don't).
    pub static KERNEL_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Calls to `warm` on this thread.
    pub static WARM_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The 4-point cubic (Catmull-Rom) the decks used before, for reads before `warm`.
#[inline]
fn cubic(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c = -0.5 * y0 + 0.5 * y2;
    ((a * t + b) * t + c) * t + y1
}

/// The cutoff for reading `rate` source frames per output frame, as a fraction of the
/// source's Nyquist frequency.
#[inline]
pub fn cutoff(rate: f64) -> f64 {
    let r = rate.abs();
    if r <= 1.0 || !r.is_finite() {
        1.0
    } else {
        (1.0 / r).max(MIN_CUT)
    }
}

/// Left and right at fractional frame `p` of interleaved stereo `samples` (`frames` frames),
/// read at `rate` source frames per output frame for an output at `out_rate` Hz. Positions
/// outside the audio read as at its first or last frame.
#[inline]
pub fn read(samples: &[f32], frames: usize, p: f64, rate: f64, out_rate: u32) -> (f32, f32) {
    Read::new(frames, p, rate, out_rate).from(&Inter(samples))
}

/// How one read is made: which frames it uses and with which weights.
#[derive(Clone, Copy)]
enum Plan {
    /// No frames.
    Empty,
    /// The sample at frame i itself.
    Exact(usize),
    /// Before `warm`: the cubic between frames i and i + 1.
    Cubic(usize, f32),
    /// Kernel rows: `a` alone (t = 0), `b` alone (t = 1) or the two blended.
    Kernel {
        i: usize,
        fr: f64,
        a: &'static Level,
        b: &'static Level,
        t: f32,
    },
}

/// One read worked out once and applied to several signals of the same length and rate: the
/// separated parts of a track, stored as one plane per channel (#123). Each part is then read
/// exactly as `read` reads the original, so the instruments (the mix less the other parts)
/// keep nothing of a muted part, at any tempo or output rate.
#[derive(Clone, Copy)]
pub struct Read {
    plan: Plan,
    last: usize,
}

impl Read {
    /// A read at fractional frame `p` of a signal of `frames` frames, as `read` makes it.
    #[inline]
    pub fn new(frames: usize, p: f64, rate: f64, out_rate: u32) -> Read {
        if frames == 0 {
            return Read {
                plan: Plan::Empty,
                last: 0,
            };
        }
        let last = frames - 1;
        let p = if p.is_finite() {
            p.clamp(0.0, last as f64)
        } else if p == f64::INFINITY {
            last as f64
        } else {
            0.0
        };
        let i = p as usize;
        let fr = p - i as f64;
        let r = if rate.is_finite() { rate.abs() } else { 1.0 };
        // The short kernel's share, fading in and out continuously with both the read rate and
        // the rate the file's frames arrive at.
        let input = r * f64::from(out_rate);
        let short = ((SHORT_BLEND_TO - r) / (SHORT_BLEND_TO - SHORT_RATE)).clamp(0.0, 1.0)
            * ((input - SHORT_MIN_INPUT_HZ) / (SHORT_FULL_INPUT_HZ - SHORT_MIN_INPUT_HZ))
                .clamp(0.0, 1.0);
        if fr == 0.0 && r <= 1.0 && short == 0.0 {
            // A whole frame at full cutoff: the kernel is a unit impulse there.
            return Read {
                plan: Plan::Exact(i),
                last,
            };
        }
        let Some(tables) = TABLES.get() else {
            return Read {
                plan: Plan::Cubic(i, fr as f32),
                last,
            };
        };
        // Which tables, and how far into the next one.
        let (a, b, t) = if short > 0.0 {
            (&tables.short, &tables.levels[0], (1.0 - short) as f32)
        } else {
            // The nearest step, blending into the next across the middle of each step.
            let k = (-cutoff(r).log2() * PER_OCTAVE as f64).clamp(0.0, (LEVELS - 1) as f64);
            let k0 = (k as usize).min(LEVELS - 1);
            let next = (k0 + 1).min(LEVELS - 1);
            let t = ((k - k0 as f64 - (0.5 - BLEND / 2.0)) / BLEND).clamp(0.0, 1.0);
            (&tables.levels[k0], &tables.levels[next], t as f32)
        };
        Read {
            plan: Plan::Kernel { i, fr, a, b, t },
            last,
        }
    }

    /// The first and last frame the read uses (inclusive, within the signal).
    #[inline]
    pub fn span(&self) -> (usize, usize) {
        let last = self.last;
        match self.plan {
            Plan::Empty => (0, 0),
            Plan::Exact(i) => (i, i),
            Plan::Cubic(i, _) => (i.saturating_sub(1), (i + 2).min(last)),
            Plan::Kernel { i, a, b, t, .. } => {
                let reach = if t <= 0.0 {
                    a.reach
                } else if t >= 1.0 {
                    b.reach
                } else {
                    a.reach.max(b.reach)
                };
                ((i + 1).saturating_sub(reach), (i + reach).min(last))
            }
        }
    }

    /// Read a stereo signal stored as two planes of the whole length.
    #[inline]
    pub fn planes(&self, l: &[f32], r: &[f32]) -> (f32, f32) {
        self.from(&Planes { l, r, base: 0 })
    }

    /// Read a stereo signal of which only the frames from `base` are at hand: `l` and `r`
    /// must cover the read's `span`.
    #[inline]
    pub fn planes_from(&self, base: usize, l: &[f32], r: &[f32]) -> (f32, f32) {
        self.from(&Planes { l, r, base })
    }

    /// Read frames that are not stored in one piece, one at a time (absolute frame index).
    #[inline]
    pub fn frames(&self, at: impl Fn(usize) -> (f32, f32)) -> (f32, f32) {
        self.from(&Fun(at))
    }

    #[inline]
    fn from<L: Layout>(&self, src: &L) -> (f32, f32) {
        let last = self.last;
        match self.plan {
            Plan::Empty => (0.0, 0.0),
            Plan::Exact(i) => src.frame(i),
            Plan::Cubic(i, t) => {
                let at = |k: isize| src.frame(k.clamp(0, last as isize) as usize);
                let ii = i as isize;
                let (y0, y1, y2, y3) = (at(ii - 1), at(ii), at(ii + 1), at(ii + 2));
                (
                    cubic(y0.0, y1.0, y2.0, y3.0, t),
                    cubic(y0.1, y1.1, y2.1, y3.1, t),
                )
            }
            Plan::Kernel { i, fr, a, b, t } => {
                #[cfg(test)]
                KERNEL_READS.with(|n| n.set(n.get() + 1));
                // Filter the differences from frame i and add it back: the rows sum to one,
                // and a constant (or DC) reads back exactly instead of within the weights'
                // rounding.
                let (cl, cr) = src.frame(i);
                let (dl, dr) = if t <= 0.0 {
                    mac(src, last, i, a, fr, cl, cr)
                } else if t >= 1.0 {
                    mac(src, last, i, b, fr, cl, cr)
                } else {
                    blend(src, last, i, a, b, t, fr, cl, cr)
                };
                (cl + dl, cr + dr)
            }
        }
    }
}

/// Where a read's frames are kept. `frame` and the sums take absolute frame indices.
trait Layout {
    type Acc: Acc;
    fn frame(&self, k: usize) -> (f32, f32);
    /// Add the `x0.len()` frames from `first`, weighted `a0 * x0 + a1 * x1`.
    fn add(&self, acc: &mut Self::Acc, first: usize, x0: &[f32], x1: &[f32], a0: f32, a1: f32);
    /// Add the `x.0.len()` frames from `first`, weighted `a0 * x0 + a1 * x1 + b0 * y0 + b1 * y1`.
    fn add2(
        &self,
        acc: &mut Self::Acc,
        first: usize,
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    );
}

trait Acc {
    fn new(cl: f32, cr: f32) -> Self;
    fn total(&self) -> (f32, f32);
}

/// Interleaved stereo (left, right, left, right, ...): decoded audio.
struct Inter<'a>(&'a [f32]);

impl Layout for Inter<'_> {
    type Acc = Sums;
    #[inline(always)]
    fn frame(&self, k: usize) -> (f32, f32) {
        (self.0[k * 2], self.0[k * 2 + 1])
    }
    #[inline(always)]
    fn add(&self, acc: &mut Sums, first: usize, x0: &[f32], x1: &[f32], a0: f32, a1: f32) {
        acc.add(&self.0[first * 2..(first + x0.len()) * 2], x0, x1, a0, a1);
    }
    #[inline(always)]
    fn add2(
        &self,
        acc: &mut Sums,
        first: usize,
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        acc.add2(&self.0[first * 2..(first + x.0.len()) * 2], x, y, a, b);
    }
}

/// One plane per channel, holding the frames from `base`: separated parts.
struct Planes<'a> {
    l: &'a [f32],
    r: &'a [f32],
    base: usize,
}

impl Layout for Planes<'_> {
    type Acc = PlaneSums;
    #[inline(always)]
    fn frame(&self, k: usize) -> (f32, f32) {
        (self.l[k - self.base], self.r[k - self.base])
    }
    #[inline(always)]
    fn add(&self, acc: &mut PlaneSums, first: usize, x0: &[f32], x1: &[f32], a0: f32, a1: f32) {
        let s = first - self.base..first - self.base + x0.len();
        acc.add(&self.l[s.clone()], &self.r[s], x0, x1, a0, a1);
    }
    #[inline(always)]
    fn add2(
        &self,
        acc: &mut PlaneSums,
        first: usize,
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        let s = first - self.base..first - self.base + x.0.len();
        acc.add2(&self.l[s.clone()], &self.r[s], x, y, a, b);
    }
}

/// Frames fetched one at a time: a progressive separation's parts across two of its slabs.
struct Fun<F>(F);

impl<F: Fn(usize) -> (f32, f32)> Layout for Fun<F> {
    // The same partial sums, in the same order, as the planes: the same numbers.
    type Acc = PlaneSums;
    #[inline(always)]
    fn frame(&self, k: usize) -> (f32, f32) {
        (self.0)(k)
    }
    fn add(&self, acc: &mut PlaneSums, first: usize, x0: &[f32], x1: &[f32], a0: f32, a1: f32) {
        let full = x0.len() / 4 * 4;
        for c in (0..full).step_by(4) {
            let f: [(f32, f32); 4] = std::array::from_fn(|j| (self.0)(first + c + j));
            let w = std::array::from_fn(|j| a0 * x0[c + j] + a1 * x1[c + j]);
            acc.four(&f.map(|v| v.0), &f.map(|v| v.1), w);
        }
        for k in full..x0.len() {
            let (l, r) = (self.0)(first + k);
            acc.one(l, r, a0 * x0[k] + a1 * x1[k]);
        }
    }
    fn add2(
        &self,
        acc: &mut PlaneSums,
        first: usize,
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        let n = x.0.len();
        let weight = |k: usize| a.0 * x.0[k] + a.1 * x.1[k] + b.0 * y.0[k] + b.1 * y.1[k];
        let full = n / 4 * 4;
        for c in (0..full).step_by(4) {
            let f: [(f32, f32); 4] = std::array::from_fn(|j| (self.0)(first + c + j));
            acc.four(
                &f.map(|v| v.0),
                &f.map(|v| v.1),
                std::array::from_fn(|j| weight(c + j)),
            );
        }
        for k in full..n {
            let (l, r) = (self.0)(first + k);
            acc.one(l, r, weight(k));
        }
    }
}

/// Running sums of weighted differences from the centre frame, kept interleaved like the
/// frames (left, right, left, right, ...) in eight independent partial sums, so the compiler
/// can do four frames' sums in two vector operations.
struct Sums {
    acc: [f32; 8],
    centre: [f32; 8],
}

impl Acc for Sums {
    fn new(cl: f32, cr: f32) -> Self {
        Self {
            acc: [0.0; 8],
            centre: [cl, cr, cl, cr, cl, cr, cl, cr],
        }
    }

    fn total(&self) -> (f32, f32) {
        let a = &self.acc;
        ((a[0] + a[2]) + (a[4] + a[6]), (a[1] + a[3]) + (a[5] + a[7]))
    }
}

impl Sums {
    #[inline(always)]
    fn four(&mut self, fs: &[f32; 8], w: [f32; 4]) {
        for k in 0..8 {
            self.acc[k] += (fs[k] - self.centre[k]) * w[k / 2];
        }
    }

    #[inline(always)]
    fn one(&mut self, fs: &[f32; 2], w: f32) {
        self.acc[0] += (fs[0] - self.centre[0]) * w;
        self.acc[1] += (fs[1] - self.centre[1]) * w;
    }

    /// Add the frames of `s` (interleaved) weighted `a0 * x0 + a1 * x1`.
    #[inline(always)]
    fn add(&mut self, s: &[f32], x0: &[f32], x1: &[f32], a0: f32, a1: f32) {
        let (s4, s1) = s.as_chunks::<8>();
        let (x04, x01) = x0.as_chunks::<4>();
        let (x14, x11) = x1.as_chunks::<4>();
        for ((fs, x0), x1) in s4.iter().zip(x04).zip(x14) {
            self.four(fs, std::array::from_fn(|j| a0 * x0[j] + a1 * x1[j]));
        }
        for ((fs, &x0), &x1) in s1.as_chunks::<2>().0.iter().zip(x01).zip(x11) {
            self.one(fs, a0 * x0 + a1 * x1);
        }
    }

    /// Add the frames of `s` weighted `a0 * x0 + a1 * x1 + b0 * y0 + b1 * y1`.
    #[inline(always)]
    fn add2(
        &mut self,
        s: &[f32],
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        let (s4, s1) = s.as_chunks::<8>();
        let (x04, x01) = x.0.as_chunks::<4>();
        let (x14, x11) = x.1.as_chunks::<4>();
        let (y04, y01) = y.0.as_chunks::<4>();
        let (y14, y11) = y.1.as_chunks::<4>();
        for ((((fs, x0), x1), y0), y1) in s4.iter().zip(x04).zip(x14).zip(y04).zip(y14) {
            let w = std::array::from_fn(|j| a.0 * x0[j] + a.1 * x1[j] + b.0 * y0[j] + b.1 * y1[j]);
            self.four(fs, w);
        }
        let tail = s1
            .as_chunks::<2>()
            .0
            .iter()
            .zip(x01)
            .zip(x11)
            .zip(y01)
            .zip(y11);
        for ((((fs, &x0), &x1), &y0), &y1) in tail {
            self.one(fs, a.0 * x0 + a.1 * x1 + b.0 * y0 + b.1 * y1);
        }
    }
}

/// `Sums` for one plane per channel: four partial sums each, added in the same order as the
/// interleaved sums, so a part reads bit for bit as it would interleaved.
struct PlaneSums {
    l: [f32; 4],
    r: [f32; 4],
    cl: f32,
    cr: f32,
}

impl Acc for PlaneSums {
    fn new(cl: f32, cr: f32) -> Self {
        Self {
            l: [0.0; 4],
            r: [0.0; 4],
            cl,
            cr,
        }
    }

    fn total(&self) -> (f32, f32) {
        let (l, r) = (&self.l, &self.r);
        ((l[0] + l[1]) + (l[2] + l[3]), (r[0] + r[1]) + (r[2] + r[3]))
    }
}

impl PlaneSums {
    #[inline(always)]
    fn four(&mut self, l: &[f32; 4], r: &[f32; 4], w: [f32; 4]) {
        for j in 0..4 {
            self.l[j] += (l[j] - self.cl) * w[j];
            self.r[j] += (r[j] - self.cr) * w[j];
        }
    }

    #[inline(always)]
    fn one(&mut self, l: f32, r: f32, w: f32) {
        self.l[0] += (l - self.cl) * w;
        self.r[0] += (r - self.cr) * w;
    }

    #[inline(always)]
    fn add(&mut self, l: &[f32], r: &[f32], x0: &[f32], x1: &[f32], a0: f32, a1: f32) {
        let (l4, l1) = l.as_chunks::<4>();
        let (r4, r1) = r.as_chunks::<4>();
        let (x04, x01) = x0.as_chunks::<4>();
        let (x14, x11) = x1.as_chunks::<4>();
        for (((l, r), x0), x1) in l4.iter().zip(r4).zip(x04).zip(x14) {
            self.four(l, r, std::array::from_fn(|j| a0 * x0[j] + a1 * x1[j]));
        }
        for (((&l, &r), &x0), &x1) in l1.iter().zip(r1).zip(x01).zip(x11) {
            self.one(l, r, a0 * x0 + a1 * x1);
        }
    }

    #[inline(always)]
    fn add2(
        &mut self,
        l: &[f32],
        r: &[f32],
        x: (&[f32], &[f32]),
        y: (&[f32], &[f32]),
        a: (f32, f32),
        b: (f32, f32),
    ) {
        let (l4, l1) = l.as_chunks::<4>();
        let (r4, r1) = r.as_chunks::<4>();
        let (x04, x01) = x.0.as_chunks::<4>();
        let (x14, x11) = x.1.as_chunks::<4>();
        let (y04, y01) = y.0.as_chunks::<4>();
        let (y14, y11) = y.1.as_chunks::<4>();
        for (((((l, r), x0), x1), y0), y1) in l4.iter().zip(r4).zip(x04).zip(x14).zip(y04).zip(y14)
        {
            let w = std::array::from_fn(|j| a.0 * x0[j] + a.1 * x1[j] + b.0 * y0[j] + b.1 * y1[j]);
            self.four(l, r, w);
        }
        let tail = l1.iter().zip(r1).zip(x01).zip(x11).zip(y01).zip(y11);
        for (((((&l, &r), &x0), &x1), &y0), &y1) in tail {
            self.one(l, r, a.0 * x0 + a.1 * x1 + b.0 * y0 + b.1 * y1);
        }
    }
}

/// One level's weighted sum of the differences from (cl, cr).
#[inline]
fn mac<L: Layout>(
    src: &L,
    last: usize,
    i: usize,
    lv: &Level,
    fr: f64,
    cl: f32,
    cr: f32,
) -> (f32, f32) {
    let (row0, row1, f) = lv.rows(fr);
    let taps = 2 * lv.reach;
    let first = i as isize + 1 - lv.reach as isize;
    if first >= 0 && first as usize + taps <= last + 1 {
        let mut sums = L::Acc::new(cl, cr);
        src.add(&mut sums, first as usize, row0, row1, 1.0 - f, f);
        sums.total()
    } else {
        // Within the kernel's reach of either end of the track: clamp the positions.
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for (k, (&w0, &w1)) in row0.iter().zip(row1).enumerate() {
            let w = w0 + f * (w1 - w0);
            let (sl, sr) = src.frame((first + k as isize).clamp(0, last as isize) as usize);
            l += (sl - cl) * w;
            r += (sr - cr) * w;
        }
        (l, r)
    }
}

/// Two levels' weights blended (`t` of `b`), over the wider one's taps, in one pass and without
/// a scratch row: the wider level alone at both ends, both rows across the narrower one's taps.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn blend<L: Layout>(
    src: &L,
    last: usize,
    i: usize,
    a: &Level,
    b: &Level,
    t: f32,
    fr: f64,
    cl: f32,
    cr: f32,
) -> (f32, f32) {
    let (wide, narrow, g) = if a.reach >= b.reach {
        (a, b, t)
    } else {
        (b, a, 1.0 - t)
    };
    let h = 1.0 - g;
    let taps = 2 * wide.reach;
    let first = i as isize + 1 - wide.reach as isize;
    if first < 0 || first as usize + taps > last + 1 {
        // Within a kernel's reach of either end of the track: the two sums, weighted.
        let (wl, wr) = mac(src, last, i, wide, fr, cl, cr);
        let (nl, nr) = mac(src, last, i, narrow, fr, cl, cr);
        return (h * wl + g * nl, h * wr + g * nr);
    }
    let first = first as usize;
    let (w0, w1, f) = wide.rows(fr);
    let (n0, n1, nf) = narrow.rows(fr);
    let (m0, m1) = (wide.reach - narrow.reach, wide.reach + narrow.reach);
    // The wide row's phase interpolation and share folded into two factors, the narrow one's
    // into two more.
    let (a0, a1) = (h * (1.0 - f), h * f);
    let mut sums = L::Acc::new(cl, cr);
    src.add(&mut sums, first, &w0[..m0], &w1[..m0], a0, a1);
    src.add2(
        &mut sums,
        first + m0,
        (&w0[m0..m1], &w1[m0..m1]),
        (n0, n1),
        (a0, a1),
        (g * (1.0 - nf), g * nf),
    );
    src.add(&mut sums, first + m1, &w0[m1..], &w1[m1..], a0, a1);
    sums.total()
}

/// Tone measurements for this module's tests and the deck and recorder tests that use it as
/// their oracle. Test builds only. They repeat the sound report's `sound_measure` (#261, not on
/// main yet); merge the two once both have landed.
#[cfg(test)]
pub(crate) mod measure {
    use std::f64::consts::TAU;

    pub fn db(r: f64) -> f64 {
        20.0 * r.max(1e-15).log10()
    }

    /// Peak amplitude of the component at `hz`, Hann-windowed: a small spur can be read
    /// beside a large tone a few hundred hertz away.
    pub fn tone_level(x: &[f64], rate: f64, hz: f64) -> f64 {
        let n = x.len();
        let w = TAU * hz / rate;
        let (mut re, mut im, mut sum) = (0.0, 0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let hann = 0.5 - 0.5 * (TAU * i as f64 / (n - 1) as f64).cos();
            let (s, c) = (w * i as f64).sin_cos();
            re += hann * v * c;
            im += hann * v * s;
            sum += hann;
        }
        2.0 * re.hypot(im) / sum
    }

    /// Least-squares fit of a tone at `hz` (with DC): (amplitude, RMS of everything else).
    pub fn fit(x: &[f64], rate: f64, hz: f64) -> (f64, f64) {
        let w = TAU * hz / rate;
        let mut m = [[0.0f64; 4]; 3];
        for (i, &v) in x.iter().enumerate() {
            let (s, c) = (w * i as f64).sin_cos();
            let b = [s, c, 1.0];
            for r in 0..3 {
                for k in 0..3 {
                    m[r][k] += b[r] * b[k];
                }
                m[r][3] += b[r] * v;
            }
        }
        for col in 0..3 {
            let p = (col..3)
                .max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))
                .unwrap();
            m.swap(col, p);
            let d = m[col][col];
            let pivot = m[col].map(|v| v / d);
            m[col] = pivot;
            for (r, row) in m.iter_mut().enumerate() {
                if r != col {
                    let f = row[col];
                    for (v, q) in row.iter_mut().zip(pivot) {
                        *v -= f * q;
                    }
                }
            }
        }
        let (a, b, dc) = (m[0][3], m[1][3], m[2][3]);
        let e: f64 = x
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let (s, c) = (w * i as f64).sin_cos();
                (v - a * s - b * c - dc).powi(2)
            })
            .sum();
        (a.hypot(b), (e / x.len() as f64).sqrt())
    }

    /// THD+N (dB): everything but the tone, relative to the tone's RMS.
    pub fn thdn_db(x: &[f64], rate: f64, hz: f64) -> f64 {
        let (a, residual) = fit(x, rate, hz);
        db(residual / (a / 2f64.sqrt()))
    }

    /// Where `hz` lands at `rate`: folded into 0..rate/2.
    pub fn fold(hz: f64, rate: f64) -> f64 {
        let f = hz.rem_euclid(rate);
        if f > rate / 2.0 {
            rate - f
        } else {
            f
        }
    }
}

#[cfg(test)]
mod tests {
    use super::measure::*;
    use super::*;
    use std::f64::consts::TAU;

    /// A tone at `hz` in a `file_rate` file (left; right is -0.5 x left), read for one second
    /// of `out_rate` output at `tempo`, after 50 ms; the left channel.
    fn resample(file_rate: f64, out_rate: f64, tempo: f64, hz: f64) -> Vec<f64> {
        warm();
        let n = (file_rate * 2.5) as usize;
        let samples: Vec<f32> = (0..n)
            .flat_map(|i| {
                let x = (0.5 * (TAU * hz * i as f64 / file_rate).sin()) as f32;
                [x, -0.5 * x]
            })
            .collect();
        let rate = file_rate / out_rate * tempo;
        let skip = (out_rate * 0.05) as usize;
        (skip..skip + out_rate as usize)
            .map(|k| {
                let (l, r) = read(&samples, n, k as f64 * rate, rate, out_rate as u32);
                assert!((r + 0.5 * l).abs() < 1e-6, "channels are read alike");
                f64::from(l)
            })
            .collect()
    }

    /// The level of whatever `hz` played at `tempo` folds to on the output, against the tone.
    fn spur(file: f64, out: f64, tempo: f64, hz: f64, at: f64) -> f64 {
        db(tone_level(&resample(file, out, tempo, hz), out, at) / 0.5)
    }

    #[test]
    fn whole_frames_at_unit_rate_are_the_samples() {
        warm();
        let samples: Vec<f32> = (0..200).map(|i| (i as f32 * 0.37).sin()).collect();
        for i in 0..100 {
            assert_eq!(
                read(&samples, 100, i as f64, 1.0, 48_000),
                (samples[i * 2], samples[i * 2 + 1])
            );
        }
        // Past the ends: the first or last frame.
        assert_eq!(
            read(&samples, 100, 500.0, 1.0, 48_000),
            (samples[198], samples[199])
        );
        let near_end = read(&samples, 100, 98.5, 1.03, 48_000);
        assert!(near_end.0.is_finite() && near_end.1.is_finite());
    }

    #[test]
    fn absurd_positions_read_an_end_without_panicking() {
        // Review of #265: a position past 2^63 wrapped and panicked.
        warm();
        let samples: Vec<f32> = (0..200).map(|i| (i as f32 * 0.37).sin()).collect();
        for rate in [1.0, 0.7, 3.0, 0.3] {
            let end = read(&samples, 100, 99.0, rate, 48_000);
            let start = read(&samples, 100, 0.0, rate, 48_000);
            for p in [9.3e18, 2f64.powi(63), 1e300, f64::MAX, f64::INFINITY] {
                assert_eq!(read(&samples, 100, p, rate, 48_000), end, "{p} at {rate}");
            }
            for p in [f64::NAN, f64::NEG_INFINITY, -5.0] {
                assert_eq!(read(&samples, 100, p, rate, 48_000), start, "{p} at {rate}");
            }
        }
        assert_eq!(read(&[], 0, 3.0, 1.0, 48_000), (0.0, 0.0));
    }

    #[test]
    fn a_44k1_file_on_48k_keeps_16khz_and_leaves_no_image() {
        for tempo in [0.84, 0.94, 1.0, 1.06, 1.16] {
            let x = resample(44_100.0, 48_000.0, tempo, 16_000.0);
            let image = fold((44_100.0 - 16_000.0) * tempo, 48_000.0);
            let gain = db(fit(&x, 48_000.0, 16_000.0 * tempo).0 / 0.5);
            let level = db(tone_level(&x, 48_000.0, image) / 0.5);
            assert!(gain.abs() < 0.1, "tempo {tempo}: 16 kHz at {gain:.2} dB");
            assert!(
                level < -90.0,
                "tempo {tempo}: image at {image} Hz is {level:.1} dB"
            );
        }
    }

    #[test]
    fn a_96k_file_on_48k_does_not_fold_30khz_back() {
        for tempo in [0.94, 1.0, 1.06, 1.16, 1.5] {
            let alias = fold(30_000.0 * tempo, 48_000.0);
            let level = spur(96_000.0, 48_000.0, tempo, 30_000.0, alias);
            assert!(
                level < -90.0,
                "tempo {tempo}: alias at {alias} Hz is {level:.1} dB"
            );
        }
        // The transition band is the top tenth of the output's band: at -16 % the tone plays
        // at 25.2 kHz, just above 24 kHz, and folds to 22.8 kHz, inside it, partly filtered.
        let level = spur(96_000.0, 48_000.0, 0.84, 30_000.0, 22_800.0);
        assert!(
            level < -20.0,
            "a fold into the transition band: {level:.1} dB"
        );
        let x = resample(96_000.0, 48_000.0, 1.06, 997.0);
        assert!(thdn_db(&x, 48_000.0, 997.0 * 1.06) < -100.0);
    }

    #[test]
    fn files_of_176k_and_above_fold_nothing_back_in_normal_playback() {
        // Review of #265: past a read rate of 4 the cutoff stopped falling. A 192 kHz file
        // on 44.1 kHz at +16 % folded 22 kHz to 18.6 kHz at 0 dB.
        for (file, out, tempo, hz) in [
            (192_000.0, 44_100.0, 1.16, 22_000.0),
            (176_400.0, 44_100.0, 1.16, 30_000.0),
            (192_000.0, 48_000.0, 1.5, 30_000.0),
            (192_000.0, 44_100.0, 1.0, 30_000.0),
        ] {
            let alias = fold(hz * tempo, out);
            let level = spur(file, out, tempo, hz, alias);
            assert!(
                level < -90.0,
                "{file} on {out} at {tempo}: {hz} Hz folds to {alias:.0} Hz at {level:.1} dB"
            );
        }
        // At 0 %, 23 kHz plays 0.95 kHz above the 22.05 kHz Nyquist and folds to 21.1 kHz,
        // into the transition band, partly filtered (it was -0.8 dB).
        let level = spur(192_000.0, 44_100.0, 1.0, 23_000.0, 21_100.0);
        assert!(
            level < -20.0,
            "a fold into the transition band: {level:.1} dB"
        );
    }

    #[test]
    fn the_treble_stays_flat_to_20khz_when_the_file_is_faster_than_the_output() {
        // Review of #265: rounding the cutoff down cost 20 kHz 0.55 dB for a 96 kHz file on
        // 44.1 kHz.
        for (file, out, tempo) in [
            (96_000.0, 44_100.0, 1.0),
            (88_200.0, 44_100.0, 1.03),
            (192_000.0, 48_000.0, 1.0),
            (48_000.0, 44_100.0, 1.0),
        ] {
            let x = resample(file, out, tempo, 20_000.0 / tempo);
            let gain = db(fit(&x, out, 20_000.0).0 / 0.5);
            assert!(
                gain > -0.2,
                "{file} on {out} at {tempo}: 20 kHz at {gain:.2} dB"
            );
        }
    }

    #[test]
    fn a_tone_reads_cleanly_at_any_tempo_and_rate() {
        for (file, out) in [
            (44_100.0, 48_000.0),
            (48_000.0, 48_000.0),
            (96_000.0, 44_100.0),
            (192_000.0, 48_000.0),
        ] {
            for tempo in [0.5, 0.94, 1.06, 1.5] {
                let x = resample(file, out, tempo, 997.0);
                let thdn = thdn_db(&x, out, 997.0 * tempo);
                let gain = db(fit(&x, out, 997.0 * tempo).0 / 0.5);
                assert!(
                    thdn < -100.0 && gain.abs() < 0.01,
                    "{file} -> {out} at {tempo}: THD+N {thdn:.1} dB, gain {gain:.3} dB"
                );
            }
        }
    }

    #[test]
    fn high_output_rates_use_a_short_kernel_whose_images_are_all_ultrasonic() {
        // Reading at most half a source frame per output frame, with the file's frames arriving
        // at 42 kHz or more in output time, every image is above 22 kHz: a 34-tap kernel
        // keeps those of everything up to 16 kHz 75 dB down.
        for (out, tempo) in [
            (96_000.0, 1.0),
            (192_000.0, 0.94),
            (192_000.0, 1.5),
            (88_200.0, 1.0),
        ] {
            for hz in [997.0, 16_000.0] {
                let x = resample(44_100.0, out, tempo, hz);
                let gain = db(fit(&x, out, hz * tempo).0 / 0.5);
                let image = fold((44_100.0 - hz) * tempo, out);
                let level = db(tone_level(&x, out, image) / 0.5);
                assert!(
                    gain.abs() < 0.05,
                    "{out} at {tempo}: {hz} Hz at {gain:.3} dB"
                );
                assert!(
                    image > 22_050.0 && level < -75.0,
                    "{out} at {tempo}: image of {hz} Hz at {image:.0} Hz is {level:.1} dB"
                );
            }
        }
        // A file below 44.1 kHz has audible images: it keeps the full kernel.
        let image = fold(22_050.0 - 8_000.0, 48_000.0);
        let level = spur(22_050.0, 48_000.0, 1.0, 8_000.0, image);
        assert!(
            level < -90.0,
            "22.05 kHz file: image at {image} Hz is {level:.1} dB"
        );
    }

    #[test]
    fn the_output_changes_smoothly_as_the_rate_sweeps() {
        // ENGINEERING.md: switches cross-fade. Read one position of noise at rates a hair
        // apart across the whole range: the kernel moves between its cutoff steps and the
        // short kernel without a jump.
        warm();
        let mut seed = 0x1234_5678u32;
        let samples: Vec<f32> = (0..2 * 8000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        let mut worst = (0.0f32, 0.0);
        let mut rate = 0.3;
        while rate < 9.0 {
            let next = rate * (1.0 + 2e-5);
            let a = read(&samples, 8000, 4000.37, rate, 48_000);
            let b = read(&samples, 8000, 4000.37, next, 48_000);
            let d = (a.0 - b.0).abs().max((a.1 - b.1).abs());
            if d > worst.0 {
                worst = (d, rate);
            }
            rate = next;
        }
        assert!(
            worst.0 < 2e-3,
            "a step of {} at rate {:.5}",
            worst.0,
            worst.1
        );
    }

    #[test]
    fn the_kernel_blends_across_the_input_rate_threshold_too() {
        // Second review of #265: a 44.1 kHz file on 96 kHz with the pitch fader swept
        // through -4.8 % went from the short kernel to the full one in one sample. Sweep the
        // speed (read rate and input rate together) at a fixed position: no jump.
        warm();
        let mut seed = 0x8765_4321u32;
        let samples: Vec<f32> = (0..2 * 8000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed >> 8) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        for out in [96_000u32, 192_000] {
            let mut worst = (0.0f32, 0.0);
            let mut speed = 0.85;
            while speed < 1.05 {
                let next = speed * (1.0 + 2e-5);
                let rate = |v: f64| 44_100.0 / f64::from(out) * v;
                let a = read(&samples, 8000, 4000.37, rate(speed), out);
                let b = read(&samples, 8000, 4000.37, rate(next), out);
                let d = (a.0 - b.0).abs().max((a.1 - b.1).abs());
                if d > worst.0 {
                    worst = (d, speed);
                }
                speed = next;
            }
            assert!(
                worst.0 < 2e-3,
                "{out} Hz: a step of {} at speed {:.5}",
                worst.0,
                worst.1
            );
        }
    }

    #[test]
    fn whole_frames_at_half_rate_are_free() {
        // Second review of #265: at a read rate of exactly 0.5 (44.1 kHz on 88.2 kHz, 48 kHz
        // on 96 kHz) every other read is a whole frame, and it went through the full kernel.
        warm();
        let samples: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.37).sin()).collect();
        KERNEL_READS.with(|k| k.set(0));
        for (rate, out) in [(0.5, 88_200), (0.5, 96_000), (1.0, 48_000), (0.8, 48_000)] {
            for i in 10..900 {
                assert_eq!(
                    read(&samples, 1000, i as f64, rate, out),
                    (samples[i * 2], samples[i * 2 + 1])
                );
            }
        }
        assert_eq!(KERNEL_READS.with(|k| k.get()), 0);
    }

    #[test]
    fn a_constant_reads_back_exactly_at_any_position_and_rate() {
        // The decks', sampler's and fades' tests (and DC offsets) rely on this.
        warm();
        for value in [0.5f32, 0.75, -0.3, 0.123_456_7] {
            let samples = vec![value; 2 * 4000];
            for (p, rate) in [
                (1000.25, 0.918_75),
                (1500.7, 1.06),
                (2000.5, 2.0),
                (2.3, 3.0),
                (3998.9, 0.5),
                (2000.1, 0.23),
                (1999.9, 5.3),
                (2000.2, 0.47),
            ] {
                assert_eq!(
                    read(&samples, 4000, p, rate, 48_000),
                    (value, value),
                    "{value} at {p}, rate {rate}"
                );
            }
        }
    }

    #[test]
    fn planes_spans_and_single_frames_read_bit_for_bit_as_interleaved() {
        // #123: the separated parts are planar, and a progressive separation's slabs are read
        // in spans or frame by frame. Every layout must give the original's exact numbers.
        warm();
        let n = 3000;
        let l: Vec<f32> = (0..n)
            .map(|i| (i as f32 * 0.37).sin() * 0.6 + (i as f32 * 2.1).cos() * 0.2)
            .collect();
        let r: Vec<f32> = (0..n)
            .map(|i| (i as f32 * 0.11).cos() * 0.5 - (i as f32 * 1.7).sin() * 0.3)
            .collect();
        let inter: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
        let mut spans = 0;
        for (rate, out) in [
            (1.0, 44_100),
            (0.946, 48_000),
            (0.459, 96_000),
            (0.48, 96_000),
            (1.03, 44_100),
            (2.2, 48_000),
            (6.0, 44_100),
            (0.3, 48_000),
        ] {
            for p in [
                0.0, 0.5, 3.25, 17.0, 31.7, 100.125, 1499.5, 1500.0, 2970.3, 2998.9, 2999.0, 4000.0,
            ] {
                let want = read(&inter, n, p, rate, out);
                let one = Read::new(n, p, rate, out);
                assert_eq!(one.planes(&l, &r), want, "planes at {p}, rate {rate}");
                assert_eq!(
                    one.frames(|k| (l[k], r[k])),
                    want,
                    "frames at {p}, rate {rate}"
                );
                let (first, last) = one.span();
                assert!(first <= last && last < n);
                assert_eq!(
                    one.planes_from(first, &l[first..=last], &r[first..=last]),
                    want,
                    "span at {p}, rate {rate}"
                );
                spans += last - first + 1;
            }
        }
        assert!(
            spans > 96 * 12,
            "kernel reads cover their reach ({spans} frames)"
        );
    }

    #[test]
    fn the_cutoff_follows_the_read_rate_down_to_its_limit() {
        assert_eq!(cutoff(1.0), 1.0);
        assert_eq!(cutoff(0.5), 1.0);
        assert_eq!(cutoff(-2.0), 0.5);
        assert_eq!(cutoff(16.0), MIN_CUT);
        assert_eq!(cutoff(f64::NAN), 1.0);
        // Files at 192 kHz on 44.1 kHz at +16 % read 5 frames per output frame.
        assert_eq!(cutoff(5.05), 1.0 / 5.05);
    }
}
