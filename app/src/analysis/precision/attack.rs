//! Shared onset measurement. Mono grid fitting retains its original search.
//! The read-only pulse view requires one clear attack close to the midpoint.
use super::SEARCH_SECONDS;

pub(super) fn attack(mono: &[f32], sr: f64, predicted: f64) -> Option<f64> {
    measure::<1>(mono, sr, predicted, false)
}

/// First channel, matching the A/B evidence. Return absolute seconds. Never
/// extrapolate an attack or shift a beat by a fixed latency correction.
pub(crate) fn pulse_attack(stereo: &[f32], rate: u32, midpoint: f64) -> Option<f64> {
    let sr = f64::from(rate);
    if !(8000..=192000).contains(&rate)
        || stereo.len() % 2 != 0
        || !midpoint.is_finite()
        || midpoint < SEARCH_SECONDS
        || midpoint + SEARCH_SECONDS > (stereo.len() / 2) as f64 / sr
    {
        return None;
    }
    let t = measure::<2>(stereo, sr, midpoint, true)?;
    // Cover two 100 Hz analysis frames plus block rounding. A distant
    // transient may be a separate note. Keep the geometric midpoint then.
    ((t - midpoint).abs() <= 0.022).then_some(t)
}

// Compare the energy ahead of each half-millisecond block with the energy
// behind it. Backtrack from the steep rise to the start of the audible attack.
fn measure<const STRIDE: usize>(pcm: &[f32], sr: f64, predicted: f64, local: bool) -> Option<f64> {
    let block = (sr / 2000.0).round().max(1.0) as usize;
    let start = ((predicted - SEARCH_SECONDS).max(0.0) * sr).round() as usize;
    let end = (((predicted + SEARCH_SECONDS) * sr).round() as usize).min(pcm.len() / STRIDE);
    let samples = pcm.get(start * STRIDE..end * STRIDE)?;
    let mut energy = [0.0_f64; 192];
    let mut sum = [0.0_f64; 193];
    let n = (samples.len() / (block * STRIDE)).min(energy.len());
    for (i, chunk) in samples.chunks_exact(block * STRIDE).take(n).enumerate() {
        energy[i] = chunk
            .iter()
            .step_by(STRIDE)
            .map(|&s| f64::from(s).powi(2))
            .sum::<f64>()
            / block as f64;
        sum[i + 1] = sum[i] + energy[i];
    }
    const W: usize = 8;
    let (mut best, mut score, mut floor) = (0, 0.0, 0.0);
    for i in W..n.saturating_sub(W) {
        let before = (sum[i] - sum[i - W]) / W as f64;
        let after = (sum[i + W] - sum[i]) / W as f64;
        if after > 4.0 * before + 1e-9 && after - before > score {
            best = i;
            score = after - before;
            floor = before + 0.02 * score;
        }
    }
    if score == 0.0 {
        return None;
    }
    if local {
        // Decline quiet windows, invalid samples and competing attacks of
        // similar power separated by at least two envelope widths.
        if score < 9e-6 || !sum[n].is_finite() {
            return None;
        }
        for i in W..n.saturating_sub(W) {
            if i.abs_diff(best) < 2 * W {
                continue;
            }
            let before = (sum[i] - sum[i - W]) / W as f64;
            let after = (sum[i + W] - sum[i]) / W as f64;
            // A zero crossing inside a sustained low note is not a new
            // attack. Require the envelope to return near the noise floor.
            if before < 0.1 * score && after - before >= 0.75 * score {
                return None;
            }
        }
        // The second cycle of a bass drum can be louder than the first.
        // Prefer a clear rise entering from quiet in the preceding 16 ms.
        let first = best.saturating_sub(4 * W).max(W);
        let mut earlier = score * 0.2;
        let limit = best.saturating_sub(2 * W);
        for i in first..limit {
            let before = (sum[i] - sum[i - W]) / W as f64;
            let after = (sum[i + W] - sum[i]) / W as f64;
            if before < 0.02 * score && after - before > earlier {
                earlier = after - before;
                best = i;
                floor = before + 0.02 * earlier;
            }
        }
    }
    let mut onset = best;
    while onset > best - W && energy[onset - 1] > floor {
        onset -= 1;
    }
    while onset < best + W && energy[onset] <= floor {
        onset += 1;
    }
    Some((start + onset * block) as f64 / sr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_attack_follows_local_audio_in_both_directions() {
        for rate in [8000, 44100, 48000, 192000] {
            let sr = f64::from(rate);
            for delta in [-0.012, 0.0, 0.009, 0.016] {
                let mut pcm = vec![0.0; rate as usize * 2];
                let start = ((0.5 + delta) * sr).round() as usize;
                for i in 0..rate as usize / 20 {
                    pcm[2 * (start + i)] = (i as f32 * 400.0 / rate as f32).sin();
                }
                let t = pulse_attack(&pcm, rate, 0.5).unwrap();
                assert!((t - (0.5 + delta)).abs() < 0.002);
                let mono: Vec<_> = pcm.chunks_exact(2).map(|p| p[0]).collect();
                assert_eq!(attack(&mono, sr, 0.5), Some(t));
            }
        }
    }

    #[test]
    fn pulse_attack_finds_a_quieter_first_cycle_before_a_late_crest() {
        let mut pcm = vec![0.0; 16000];
        pcm[8000..8064].fill(0.3);
        pcm[8192..8256].fill(0.5);
        let t = pulse_attack(&pcm, 8000, 0.5).unwrap();
        assert!((t - 0.5).abs() < 0.001);
        // A separate, similarly strong attack is ambiguous.
        pcm[8000..8064].fill(0.5);
        assert!(pulse_attack(&pcm, 8000, 0.5).is_none());
    }

    #[test]
    fn pulse_attack_declines_unreliable_estimates() {
        let mut pcm = vec![0.0; 16000];
        let read = |samples: &[f32]| pulse_attack(samples, 8000, 0.5);
        assert!(read(&pcm).is_none());
        for i in 4000..4024 {
            pcm[2 * i + 1] = 1.0;
        }
        assert!(read(&pcm).is_none());
        pcm[8000..8048].fill(0.0001);
        assert!(read(&pcm).is_none());
        pcm[8480..8528].fill(0.5);
        assert!(read(&pcm).is_none());
        pcm[8480..8528].fill(0.0);
        pcm[8000..8048].fill(0.5);
        pcm[8200..8248].fill(0.5);
        assert!(read(&pcm).is_none());
        pcm[8200..8248].fill(0.0);
        pcm[8060] = f32::NAN;
        assert!(read(&pcm).is_none());
        assert!(pulse_attack(&pcm, 8000, 0.02).is_none());
        assert!(pulse_attack(&pcm, 8000, f64::NAN).is_none());
    }
}
