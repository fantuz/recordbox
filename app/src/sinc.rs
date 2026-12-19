//! Band-limited interpolation for the decks' source reads (#123).
//!
//! The decks read decoded audio at fractional positions, at any rate: a file at another sample
//! rate than the device, a tempo or key change, a pitch bend. A 4-point cubic did this before,
//! with no filtering: a 16 kHz tone in a 44.1 kHz file on a 48 kHz output left an image at
//! 19.9 kHz only 13.8 dB down, and a 96 kHz file on a 48 kHz output folded a 30 kHz tone to
//! 18 kHz at full level.
//!
//! `read` uses a Kaiser-windowed sinc (β = 10, 32 zero crossings each side, about 100 dB of
//! stopband) from polyphase tables (512 phases, interpolated linearly). Its cutoff
//! follows the read rate: the source's Nyquist frequency when the deck reads at most one
//! source frame per output frame, and the output's (in source terms, the source's Nyquist
//! divided by the rate) when it reads faster. The transition band spans 10 % either side of
//! the cutoff, so images and aliases are at least 90 dB down except where they land in the
//! top tenth of the band below the lower Nyquist frequency (above 19.8 kHz for a 44.1 kHz
//! file, above 21.6 kHz on a 48 kHz output for a faster read). The kernel widens as the cutoff
//! falls, up to `MIN_CUT`; faster reads (fast search, scratching) keep that width and alias
//! more rather than costing more. Cutoffs below the source's Nyquist are tabulated in steps
//! of 1/32 of it, and a read takes the step at or below its own.
//!
//! The whole track is in memory, so the kernel is centred on the read position: no latency.
//! Reading whole frames at exactly one source frame per output frame returns the samples
//! unchanged. `read` uses no heap and no locks; `warm` builds the tables, and the audio side
//! calls it before any output stream starts (until then `read` uses the cubic).

use std::f64::consts::PI;
use std::sync::OnceLock;

/// Zero crossings on each side at full cutoff.
pub const HALF: usize = 32;
const BETA: f64 = 10.0;
/// Cutoff steps: the kernel is tabulated for cutoffs of `LEVEL / STEPS` of the source's
/// Nyquist frequency, and a read uses the step at or below its own cutoff.
const STEPS: usize = 32;
/// The lowest cutoff step (a quarter of the source's Nyquist): reads up to four source frames
/// per output frame are filtered fully.
const MIN_LEVEL: usize = 8;
pub const MIN_CUT: f64 = MIN_LEVEL as f64 / STEPS as f64;
/// Kernel phases per source frame; the weights are interpolated linearly between them.
const PHASES: usize = 512;
/// Points per zero crossing of the prototype the tables are built from.
const PROTO_RES: usize = 4096;

/// Polyphase tables, one per cutoff step: `PHASES + 1` rows of `2 * reach` weights for the
/// frames `i - reach + 1 ..= i + reach` around a read between frames `i` and `i + 1`.
struct Tables {
    levels: Vec<Level>,
}

struct Level {
    reach: usize,
    weights: Vec<f32>,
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

fn build() -> Tables {
    // One side of the Kaiser-windowed sinc, finely sampled.
    let norm = bessel_i0(BETA);
    let proto: Vec<f64> = (0..=HALF * PROTO_RES + 1)
        .map(|i| {
            let x = i as f64 / PROTO_RES as f64;
            if x >= HALF as f64 {
                return 0.0;
            }
            let sinc = if i == 0 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            let r = x / HALF as f64;
            sinc * bessel_i0(BETA * (1.0 - r * r).max(0.0).sqrt()) / norm
        })
        .collect();
    let h = |x: f64| {
        let u = x.abs() * PROTO_RES as f64;
        let at = u as usize;
        if at >= HALF * PROTO_RES {
            return 0.0;
        }
        proto[at] + (u - at as f64) * (proto[at + 1] - proto[at])
    };
    let levels = (0..=STEPS)
        .map(|level| {
            if level < MIN_LEVEL {
                return Level {
                    reach: 0,
                    weights: Vec::new(),
                };
            }
            let c = level as f64 / STEPS as f64;
            let reach = (HALF as f64 / c).ceil() as usize;
            let mut weights = Vec::with_capacity((PHASES + 1) * 2 * reach);
            for phase in 0..=PHASES {
                let fr = phase as f64 / PHASES as f64;
                let row: Vec<f64> = (0..2 * reach)
                    .map(|j| c * h(c * (j as f64 + 1.0 - reach as f64 - fr)))
                    .collect();
                // Unity gain at DC for every phase (the windowed sinc's own is off by up to
                // a few parts per million).
                let sum: f64 = row.iter().sum();
                weights.extend(row.iter().map(|w| (w / sum) as f32));
            }
            Level { reach, weights }
        })
        .collect();
    Tables { levels }
}

static TABLES: OnceLock<Tables> = OnceLock::new();

/// Build the kernel tables (about 6 MB, some 20 ms) now, off the audio thread.
/// `audio::build_output_stream` calls this before any stream starts. `read` never builds
/// them: before this has run it reads with the 4-point cubic.
pub fn warm() {
    TABLES.get_or_init(build);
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
/// read at `rate` source frames per output frame. Positions outside the audio
/// read its first or last frame, as the cubic did.
#[inline]
pub fn read(samples: &[f32], frames: usize, p: f64, rate: f64) -> (f32, f32) {
    let p = if p.is_finite() { p.max(0.0) } else { 0.0 };
    let i = p as usize;
    let fr = p - i as f64;
    let c = cutoff(rate);
    if frames == 0 {
        return (0.0, 0.0);
    }
    let last = frames as isize - 1;
    if fr == 0.0 && c == 1.0 {
        let k = (i as isize).min(last) as usize * 2;
        return (samples[k], samples[k + 1]);
    }
    // The audio thread never builds the tables: until `warm` has run, read as the cubic did.
    let Some(tables) = TABLES.get() else {
        let at = |k: isize, ch: usize| samples[k.clamp(0, last) as usize * 2 + ch];
        let (ii, t) = (i as isize, fr as f32);
        return (
            cubic(at(ii - 1, 0), at(ii, 0), at(ii + 1, 0), at(ii + 2, 0), t),
            cubic(at(ii - 1, 1), at(ii, 1), at(ii + 1, 1), at(ii + 2, 1), t),
        );
    };
    let level = &tables.levels[((c * STEPS as f64) as usize).clamp(MIN_LEVEL, STEPS)];
    let taps = 2 * level.reach;
    let x = fr * PHASES as f64;
    let phase = (x as usize).min(PHASES - 1);
    let f = (x - phase as f64) as f32;
    let row0 = &level.weights[phase * taps..(phase + 1) * taps];
    let row1 = &level.weights[(phase + 1) * taps..(phase + 2) * taps];
    let first = i as isize + 1 - level.reach as isize;
    // Filter the differences from frame i and add it back: the rows sum to one, and a
    // constant (or DC) reads back exactly instead of within the weights' rounding.
    let centre = (i as isize).min(last) as usize * 2;
    let (cl, cr) = (samples[centre], samples[centre + 1]);
    let (mut l, mut r) = (0.0f32, 0.0f32);
    if first >= 0 && first + taps as isize <= frames as isize {
        let s = &samples[first as usize * 2..(first as usize + taps) * 2];
        for ((frame, &a), &b) in s.as_chunks::<2>().0.iter().zip(row0).zip(row1) {
            let w = a + f * (b - a);
            l += (frame[0] - cl) * w;
            r += (frame[1] - cr) * w;
        }
    } else {
        for (k, (&a, &b)) in row0.iter().zip(row1).enumerate() {
            let w = a + f * (b - a);
            let at = (first + k as isize).clamp(0, last) as usize * 2;
            l += (samples[at] - cl) * w;
            r += (samples[at + 1] - cr) * w;
        }
    }
    (cl + l, cr + r)
}

/// Tone measurements for this module's tests and the deck and recorder tests that use it as
/// their oracle (the same as the sound report's, #182).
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
                let (l, r) = read(&samples, n, k as f64 * rate, rate);
                assert!((r + 0.5 * l).abs() < 1e-6, "channels are read alike");
                f64::from(l)
            })
            .collect()
    }

    #[test]
    fn whole_frames_at_unit_rate_are_the_samples() {
        warm();
        let samples: Vec<f32> = (0..200).map(|i| (i as f32 * 0.37).sin()).collect();
        for i in 0..100 {
            assert_eq!(
                read(&samples, 100, i as f64, 1.0),
                (samples[i * 2], samples[i * 2 + 1])
            );
        }
        // Past the ends: the first or last frame.
        assert_eq!(
            read(&samples, 100, 500.0, 1.0),
            (samples[198], samples[199])
        );
        let near_end = read(&samples, 100, 98.5, 1.03);
        assert!(near_end.0.is_finite() && near_end.1.is_finite());
    }

    #[test]
    fn a_44k1_file_on_48k_keeps_16khz_and_leaves_no_image() {
        for tempo in [0.84, 0.94, 1.0, 1.06, 1.16] {
            let x = resample(44_100.0, 48_000.0, tempo, 16_000.0);
            let played = 16_000.0 * tempo;
            let image = fold((44_100.0 - 16_000.0) * tempo, 48_000.0);
            let gain = db(fit(&x, 48_000.0, played).0 / 0.5);
            let spur = db(tone_level(&x, 48_000.0, image) / 0.5);
            assert!(gain.abs() < 0.1, "tempo {tempo}: 16 kHz at {gain:.2} dB");
            assert!(
                spur < -90.0,
                "tempo {tempo}: image at {image} Hz is {spur:.1} dB"
            );
        }
    }

    #[test]
    fn a_96k_file_on_48k_does_not_fold_30khz_back() {
        for tempo in [0.94, 1.0, 1.06, 1.16, 1.5] {
            let x = resample(96_000.0, 48_000.0, tempo, 30_000.0);
            let alias = fold(30_000.0 * tempo, 48_000.0);
            let spur = db(tone_level(&x, 48_000.0, alias) / 0.5);
            assert!(
                spur < -90.0,
                "tempo {tempo}: alias at {alias} Hz is {spur:.1} dB"
            );
        }
        // The transition band is the top tenth of the output's band: at -16 % the tone plays
        // at 25.2 kHz, just above 24 kHz, and folds to 22.8 kHz, inside it, partly filtered.
        let x = resample(96_000.0, 48_000.0, 0.84, 30_000.0);
        let spur = db(tone_level(&x, 48_000.0, 22_800.0) / 0.5);
        assert!(
            spur < -20.0,
            "a fold into the transition band: {spur:.1} dB"
        );
        // And a 1 kHz tone in the same file passes untouched.
        let x = resample(96_000.0, 48_000.0, 1.06, 997.0);
        assert!(thdn_db(&x, 48_000.0, 997.0 * 1.06) < -100.0);
    }

    #[test]
    fn a_tone_reads_cleanly_at_any_tempo_and_rate() {
        for (file, out) in [
            (44_100.0, 48_000.0),
            (48_000.0, 48_000.0),
            (44_100.0, 192_000.0),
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
            ] {
                assert_eq!(
                    read(&samples, 4000, p, rate),
                    (value, value),
                    "{value} at {p}, rate {rate}"
                );
            }
        }
    }

    #[test]
    fn the_cutoff_follows_the_read_rate_down_to_its_limit() {
        assert_eq!(cutoff(1.0), 1.0);
        assert_eq!(cutoff(0.5), 1.0);
        assert_eq!(cutoff(-2.0), 0.5);
        assert_eq!(cutoff(16.0), MIN_CUT);
        assert_eq!(cutoff(f64::NAN), 1.0);
    }
}
