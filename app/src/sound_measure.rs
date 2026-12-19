//! Measurement helpers for the sound reports (#182, #123). Test builds only.
//!
//! The FX sound report (`fx/fx_sound_report.rs`) and the playback sound report
//! (`audio/playback_sound_report.rs`) share these. Audio is interleaved stereo `f32` unless a
//! function says mono; levels are linear amplitudes and `db` turns ratios into decibels.
//! Nothing here runs on the audio thread.

use std::f64::consts::{PI, TAU};

/// 20 log10 of an amplitude ratio, floored at -300 dB so silence stays finite in JSON.
pub fn db(ratio: f64) -> f64 {
    20.0 * ratio.max(1e-15).log10()
}

/// Round to a fixed step, so reports and baselines don't churn on the last bits.
pub fn round_to(value: f64, step: f64) -> f64 {
    (value / step).round() * step
}

/// The largest absolute sample over both channels.
pub fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Samples above full scale (|x| > 1.0): what a 16-bit file or a device would clip.
pub fn overs(x: &[f32]) -> usize {
    x.iter().filter(|v| v.abs() > 1.0).count()
}

/// RMS over all samples (both channels together).
pub fn rms(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / x.len() as f64).sqrt()
}

/// The largest step between adjacent frames on either channel, for frames `from..to` of an
/// interleaved stereo buffer (frame `from` is compared with the frame before it). A hard
/// switch or a cut shows up as a step far above what the signal itself makes.
pub fn max_step(x: &[f32], from: usize, to: usize) -> f32 {
    let frames = x.len() / 2;
    let to = to.min(frames);
    let mut worst = 0.0f32;
    for i in from.max(1)..to {
        for c in 0..2 {
            worst = worst.max((x[i * 2 + c] - x[(i - 1) * 2 + c]).abs());
        }
    }
    worst
}

/// RMS of consecutive windows of `window_ms`, from frame `from` to the end.
pub fn envelope(x: &[f32], rate: u32, from: usize, window_ms: f64) -> Vec<f64> {
    let window = ((f64::from(rate) * window_ms / 1000.0).round() as usize).max(1);
    let frames = x.len() / 2;
    x[from.min(frames) * 2..]
        .chunks(window * 2)
        .map(rms)
        .collect()
}

/// How long a sound rings: the time from frame `from` to the end of the last 10 ms window
/// within `drop_db` of the loudest window after it. `None` for silence. The flag is true
/// when that window is the last one, so the decay is at least the returned value.
pub fn decay_ms(x: &[f32], rate: u32, from: usize, drop_db: f64) -> (Option<f64>, bool) {
    let env = envelope(x, rate, from, 10.0);
    let loudest = env.iter().copied().fold(0.0, f64::max);
    if loudest <= 0.0 {
        return (None, false);
    }
    let floor = loudest * 10f64.powf(-drop_db / 20.0);
    let last = env.iter().rposition(|&e| e >= floor).unwrap_or(0);
    (Some((last + 1) as f64 * 10.0), last + 1 == env.len())
}

/// How long the output keeps sounding after frame `from` (an OFF): the end of the last 10 ms
/// window louder than `reference` lowered by `drop_db`. 0 when nothing is left; the flag is
/// true when the render ended first.
pub fn tail_ms(x: &[f32], rate: u32, from: usize, reference: f64, drop_db: f64) -> (f64, bool) {
    let env = envelope(x, rate, from, 10.0);
    let floor = reference * 10f64.powf(-drop_db / 20.0);
    match env.iter().rposition(|&e| e >= floor && e > 0.0) {
        Some(last) => ((last + 1) as f64 * 10.0, last + 1 == env.len()),
        None => (0.0, false),
    }
}

/// Integrated loudness (EBU R128 / BS.1770, the recorder's meter), or `None` below its gate.
pub fn loudness_lufs(x: &[f32], rate: u32) -> Option<f64> {
    let mut meter = crate::recorder::Loudness::new(rate);
    meter.feed(x);
    Some(meter.lufs()).filter(|l| l.is_finite())
}

/// One channel of an interleaved stereo buffer, in f64.
pub fn channel(x: &[f32], c: usize) -> Vec<f64> {
    x.iter().skip(c).step_by(2).map(|&v| f64::from(v)).collect()
}

/// The least-squares fit of `a sin + b cos + dc` at a known frequency: the tone's peak
/// amplitude and the RMS of everything else (harmonics, images, aliases and noise).
#[derive(Clone, Copy, Debug)]
pub struct ToneFit {
    pub amplitude: f64,
    pub residual_rms: f64,
    pub dc: f64,
}

pub fn fit_tone(x: &[f64], rate: u32, hz: f64) -> ToneFit {
    let w = TAU * hz / f64::from(rate);
    // Normal equations for the basis [sin, cos, 1].
    let mut m = [[0.0f64; 4]; 3];
    for (i, &v) in x.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        let basis = [s, c, 1.0];
        for r in 0..3 {
            for k in 0..3 {
                m[r][k] += basis[r] * basis[k];
            }
            m[r][3] += basis[r] * v;
        }
    }
    let [a, b, dc] = solve3(m);
    let energy: f64 = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let (s, c) = (w * i as f64).sin_cos();
            (v - a * s - b * c - dc).powi(2)
        })
        .sum();
    ToneFit {
        amplitude: a.hypot(b),
        residual_rms: (energy / x.len().max(1) as f64).sqrt(),
        dc,
    }
}

fn solve3(mut m: [[f64; 4]; 3]) -> [f64; 3] {
    for col in 0..3 {
        let pivot = (col..3)
            .max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))
            .unwrap();
        m.swap(col, pivot);
        let p = m[col][col];
        if p.abs() < 1e-300 {
            return [0.0; 3];
        }
        for v in &mut m[col][col..] {
            *v /= p;
        }
        let pivot_row = m[col];
        for (r, row) in m.iter_mut().enumerate() {
            if r != col {
                let f = row[col];
                for (v, q) in row[col..].iter_mut().zip(&pivot_row[col..]) {
                    *v -= f * q;
                }
            }
        }
    }
    [m[0][3], m[1][3], m[2][3]]
}

/// THD+N in dB: everything except the tone (and DC), relative to the tone's RMS.
pub fn thdn_db(x: &[f64], rate: u32, hz: f64) -> f64 {
    let fit = fit_tone(x, rate, hz);
    db(fit.residual_rms / (fit.amplitude / 2f64.sqrt()).max(1e-300))
}

/// The peak amplitude of the component at `hz`, from a Hann-windowed projection: small tones
/// (aliases, images, harmonics) can be read next to a much larger one a few hundred hertz away.
pub fn tone_level(x: &[f64], rate: u32, hz: f64) -> f64 {
    let n = x.len();
    if n < 2 {
        return 0.0;
    }
    let w = TAU * hz / f64::from(rate);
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

/// The harmonics 2..=`up_to` of `hz` below Nyquist, together, relative to the fundamental (dB).
pub fn harmonics_db(x: &[f64], rate: u32, hz: f64, up_to: usize) -> f64 {
    let fundamental = tone_level(x, rate, hz);
    let nyquist = f64::from(rate) / 2.0;
    let power: f64 = (2..=up_to)
        .map(|k| k as f64 * hz)
        .filter(|&f| f < nyquist * 0.98)
        .map(|f| tone_level(x, rate, f).powi(2))
        .sum();
    db(power.sqrt() / fundamental.max(1e-300))
}

/// Where a frequency lands after sampling at `rate`: folded into 0..rate/2.
pub fn fold(hz: f64, rate: u32) -> f64 {
    let r = f64::from(rate);
    let f = hz.rem_euclid(r);
    if f > r / 2.0 {
        r - f
    } else {
        f
    }
}

/// A sine's largest step between adjacent samples: what `max_step` reads on a clean tone.
pub fn sine_step(amplitude: f64, hz: f64, rate: u32) -> f64 {
    2.0 * amplitude * (PI * hz / f64::from(rate)).sin()
}

/// Where reports go: `RECORDBOX_FX_RENDER_REPORT_DIR`, as for the other FX renders.
pub fn report_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR").map(std::path::PathBuf::from)
}

/// A deterministic xorshift for test noise and dither.
#[derive(Clone)]
pub struct Xorshift(pub u32);

impl Xorshift {
    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0 >> 8) / 16_777_216.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amplitude: f64, hz: f64, rate: u32, frames: usize) -> Vec<f64> {
        (0..frames)
            .map(|i| amplitude * (TAU * hz * i as f64 / f64::from(rate)).sin())
            .collect()
    }

    fn stereo(mono: &[f64]) -> Vec<f32> {
        mono.iter()
            .flat_map(|&v| [v as f32, (0.9 * v) as f32])
            .collect()
    }

    #[test]
    fn max_step_finds_a_step_added_to_a_sine() {
        let rate = 48_000;
        let mut x = stereo(&sine(0.25, 440.0, rate, rate as usize));
        let clean = max_step(&x, 0, rate as usize);
        assert!(
            (f64::from(clean) - sine_step(0.25, 440.0, rate)).abs() < 1e-4,
            "{clean}"
        );
        for v in x[2000 * 2..].iter_mut() {
            *v += 0.1;
        }
        let at = max_step(&x, 1990, 2010);
        assert!((at - 0.1).abs() < 0.02, "a 0.1 step reads {at}");
        assert!(max_step(&x, 3000, 4000) < 0.02, "away from the step");
    }

    #[test]
    fn decay_and_tail_read_the_time_an_exponential_takes_to_fall() {
        let rate = 48_000;
        // A 1 kHz tone falling 60 dB per second: 40 dB takes about 667 ms.
        let x: Vec<f64> = (0..rate as usize * 2)
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                10f64.powf(-3.0 * t) * (TAU * 1000.0 * t).sin()
            })
            .collect();
        let x = stereo(&x);
        let (decay, capped) = decay_ms(&x, rate, 0, 40.0);
        let decay = decay.unwrap();
        assert!((decay - 667.0).abs() <= 20.0 && !capped, "{decay}");
        let (tail, capped) = tail_ms(&x, rate, 0, rms(&x[..9600]), 40.0);
        assert!((600.0..760.0).contains(&tail) && !capped, "{tail}");
        assert_eq!(decay_ms(&vec![0.0; 9600], rate, 0, 40.0), (None, false));
        assert_eq!(tail_ms(&vec![0.0; 9600], rate, 0, 0.1, 40.0), (0.0, false));
        let (_, capped) = decay_ms(&stereo(&sine(0.5, 100.0, rate, 4800)), rate, 0, 40.0);
        assert!(capped, "a steady tone never decays within the render");
    }

    #[test]
    fn loudness_of_a_full_scale_997_hz_tone_on_one_channel_is_minus_3_lufs() {
        let rate = 48_000;
        let x: Vec<f32> = sine(1.0, 997.0, rate, rate as usize * 3)
            .iter()
            .flat_map(|&v| [v as f32, 0.0])
            .collect();
        let l = loudness_lufs(&x, rate).unwrap();
        assert!((l + 3.01).abs() < 0.1, "{l}");
        assert_eq!(loudness_lufs(&vec![0.0; 96_000], rate), None);
    }

    #[test]
    fn thdn_is_tiny_for_a_clean_sine_and_reads_a_known_harmonic() {
        let rate = 48_000;
        let clean = sine(0.5, 1000.0, rate, rate as usize / 2);
        assert!(thdn_db(&clean, rate, 1000.0) < -120.0);
        let third = sine(0.005, 3000.0, rate, rate as usize / 2);
        let dirty: Vec<f64> = clean
            .iter()
            .zip(&third)
            .map(|(a, b)| a + b + 0.01)
            .collect();
        let fit = fit_tone(&dirty, rate, 1000.0);
        assert!(
            (fit.amplitude - 0.5).abs() < 1e-6 && (fit.dc - 0.01).abs() < 1e-6,
            "{fit:?}"
        );
        let thdn = thdn_db(&dirty, rate, 1000.0);
        assert!(
            (thdn + 40.0).abs() < 0.05,
            "1 % third harmonic reads {thdn}"
        );
        let h = harmonics_db(&dirty, rate, 1000.0, 9);
        assert!((h + 40.0).abs() < 0.1, "harmonics {h}");
    }

    #[test]
    fn tone_level_reads_a_small_alias_beside_a_large_tone() {
        let rate = 48_000;
        let big = sine(0.5, 1000.0, rate, rate as usize);
        let small = sine(0.5e-4, 18_000.0, rate, rate as usize);
        let x: Vec<f64> = big.iter().zip(&small).map(|(a, b)| a + b).collect();
        let rel = db(tone_level(&x, rate, 18_000.0) / 0.5);
        assert!((rel + 80.0).abs() < 0.2, "{rel}");
        assert!(db(tone_level(&x, rate, 12_345.0) / 0.5) < -140.0);
    }

    #[test]
    fn fold_maps_frequencies_into_the_first_nyquist_zone() {
        assert_eq!(fold(10_000.0, 48_000), 10_000.0);
        assert_eq!(fold(30_000.0, 48_000), 18_000.0);
        assert_eq!(fold(50_000.0, 48_000), 2_000.0);
        assert_eq!(fold(28_100.0 * 1.0, 48_000), 19_900.0);
    }
}
