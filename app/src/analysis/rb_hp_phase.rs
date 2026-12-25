//! Repair an abrupt displacement on a rigid clock, or a sustained hat lock
//! on an Auto grid with changing periods. Gaps and ambiguous competing
//! pulses leave the model's grid alone. This is a Recordbox post-processing
//! step, separate from the reconstruction of the model itself.

use super::uba::Uba;

#[path = "rb_hp_phase_hats.rs"]
mod hats;
#[path = "rb_hp_phase_onset.rs"]
pub(super) mod onset;
#[path = "rb_hp_phase_rescue.rs"]
mod rescue;

type Beat = (i32, i32, i32);
const SUPPORT: usize = 12; // three full bars on each side

#[derive(Clone, Copy, Debug)]
struct Attack {
    frame: i32,
    level: f32,
    bass: f32,
    treble: f32,
}

impl Attack {
    fn resembles(self, other: Self) -> bool {
        // Compare the same position in the bar. A bass note on the offbeat
        // can be louder than a kick. Level alone is insufficient evidence.
        self.level.min(other.level) * 1.8 >= self.level.max(other.level)
            && (self.bass - other.bass).abs() <= 0.15
            && (self.treble - other.treble).abs() <= 0.15
    }
}

fn attacks(env: &Uba, cancelled: &dyn Fn() -> bool) -> Option<Vec<Attack>> {
    // At quarter rate, sum nonoverlapping 2 ms bins once. Require a
    // threefold increase across the onset and a level above about -46 dBFS.
    let step = (env.sr4 as usize + 250) / 500;
    let sum = |v: &[i16]| v.iter().map(|&a| i32::from(a)).sum::<i32>();
    let mut bins = Vec::with_capacity(env.all.len() / step);
    for (i, chunk) in env.all.chunks_exact(step).enumerate() {
        if i % 4096 == 0 && cancelled() {
            return None;
        }
        bins.push(sum(chunk));
    }
    let mut peaks: Vec<(usize, i32)> = Vec::new();
    for i in 6..bins.len().saturating_sub(20) {
        if i % 4096 == 0 && cancelled() {
            return None;
        }
        let before: i32 = bins[i - 6..i].iter().sum();
        let after: i32 = bins[i..i + 6].iter().sum();
        if after < 160 * step as i32 * 6 || after < 3 * before {
            continue;
        }
        let rise = after - before;
        if let Some(last) = peaks.last_mut() {
            if i - last.0 < 12 {
                if rise > last.1 {
                    *last = (i, rise);
                }
                continue;
            }
        }
        peaks.push((i, rise));
    }
    let mut hits = Vec::with_capacity(peaks.len());
    for (i, _) in peaks {
        let band = |samples: &[i16]| sum(&samples[i * step..(i + 20) * step]) as f32;
        let level = band(&env.all);
        hits.push(Attack {
            frame: (4 * i * step) as i32,
            level,
            bass: band(&env.low) / level,
            treble: band(&env.high) / level,
        });
    }
    Some(hits)
}

fn around(hits: &[Attack], frame: i32, radius: i32) -> &[Attack] {
    let from = hits.partition_point(|hit| hit.frame < frame - radius);
    let to = hits.partition_point(|hit| hit.frame <= frame + radius);
    &hits[from..to]
}

struct Repair {
    start: usize,
    end: usize,
    shift: i32,
    trim: bool,
}

fn find_repair(
    hits: &[Attack],
    beats: &[Beat],
    rate: i32,
    period: i32,
    frames: i32,
) -> Option<Repair> {
    let tolerance = rate / 200; // 5 ms, including onset quantization
    let aligned = |i: usize| around(hits, beats[i].0, rate / 50);

    // Require a single uninterrupted loss of support. Keep gaps, fades,
    // complicated arrangements and tracks with multiple changes untouched.
    let start = (0..beats.len()).find(|&i| aligned(i).is_empty())?;
    let end = (start..beats.len())
        .find(|&i| !aligned(i).is_empty())
        .unwrap_or(beats.len());
    if start < SUPPORT || end - start < SUPPORT {
        return None;
    }
    if end < beats.len()
        && (beats.len() - end < SUPPORT || (end..beats.len()).any(|i| aligned(i).is_empty()))
    {
        return None;
    }

    // Learn timing and instrumentation from the preceding three bars. Keep
    // the detector's existing onset-to-marker delay on the repaired stretch.
    let mut residuals = [0; SUPPORT];
    let mut pattern = Vec::new();
    for (j, r) in residuals.iter_mut().enumerate() {
        let i = start - SUPPORT + j;
        let [hit] = aligned(i) else { return None };
        if j >= 4 && !hit.resembles(pattern[j % 4]) {
            return None;
        }
        if j < 4 {
            pattern.push(*hit);
        }
        *r = hit.frame - beats[i].0;
    }
    residuals.sort_unstable();
    let delay = residuals[SUPPORT / 2];
    if residuals.iter().any(|r| (r - delay).abs() > tolerance) {
        return None;
    }

    let mut result = None;
    let center = beats[start].0 + delay;
    for hit in around(hits, center, period / 2 + tolerance) {
        let shift = hit.frame - center;
        if shift.abs() < period / 8 || !hit.resembles(pattern[0]) {
            continue;
        }
        let at = |i: usize| around(hits, beats[i].0 + delay + shift, tolerance);
        // A continuing offbeat must not be promoted when the original beat
        // drops away. This also distinguishes +1/2 from -1/2 by the first hit.
        if (start - SUPPORT..start).any(|i| !at(i).is_empty()) {
            continue;
        }
        if end < beats.len()
            && (end..end + SUPPORT).any(|i| {
                let [h] = aligned(i) else { return true };
                !at(i).is_empty()
                    || (h.frame - beats[i].0 - delay).abs() > tolerance
                    || !h.resembles(pattern[(i - start) % 4])
            })
        {
            continue;
        }

        // A late jump may move one final attack beyond the recording. Do
        // not retain an extrapolated boundary marker with no audible onset.
        let trim = end == beats.len()
            && shift > 0
            && beats[end - 1].0 + delay + shift >= frames - tolerance;
        let limit = end - usize::from(trim);
        if limit - start < SUPPORT {
            continue;
        }
        let mut shifts = Vec::new();
        for i in start..limit {
            let [h] = at(i) else { break };
            if !h.resembles(pattern[(i - start) % 4]) {
                break;
            }
            shifts.push(h.frame - beats[i].0 - delay);
        }
        if shifts.len() != limit - start {
            continue;
        }
        shifts.sort_unstable();
        let shift = shifts[shifts.len() / 2];
        if shifts.iter().any(|s| (s - shift).abs() > tolerance)
            || beats[limit - 1].0 + shift >= frames
        {
            continue;
        }
        // Multiple independently supported positions are ambiguous.
        if result.is_some() {
            return None;
        }
        result = Some(Repair {
            start,
            end: limit,
            shift,
            trim,
        });
    }
    result
}

/// Positions are in analysis frames. Keep the rigid-clock repairs separate
/// from the Auto-only check for a changing-tempo grid.
pub(super) fn recover(
    env: &Uba,
    sr: u32,
    beats: &mut Vec<Beat>,
    frames: usize,
    auto: bool,
    cancelled: &dyn Fn() -> bool,
) -> bool {
    if !matches!(sr, 44100 | 48000)
        || env.sr4 != (sr / 4) as i32
        || frames > 900 * sr as usize
        || env.total as usize != frames
        || beats.len() < 2 * SUPPORT
        || cancelled()
        || env.all.len() != env.low.len()
        || env.all.len() != env.high.len()
    {
        return false;
    }
    let (first, number, tempo) = beats[0];
    if !(6000..=20000).contains(&tempo) || !(1..=4).contains(&number) {
        return false;
    }
    let step = 6000.0 * f64::from(sr) / f64::from(tempo);
    let mut nominal = true;
    let mut varying = false;
    for (i, &(pos, bar, bpm)) in beats.iter().enumerate() {
        if pos < 0
            || pos as usize > frames
            || !(6000..=20000).contains(&bpm)
            || bar != (number - 1 + i as i32) % 4 + 1
        {
            return false;
        }
        varying |= bpm != tempo;
        nominal &= (f64::from(pos - first) - i as f64 * step).abs() <= f64::from(sr) / 500.0;
    }
    if varying {
        return auto && hats::recover(env, beats, cancelled);
    }
    // Centi-BPM metadata is rounded. A perfectly straight model clock
    // can accumulate more than 2 ms against it. Never broaden the primary
    // correction or Dynamic mode to admit such a result.
    let measured = auto.then(|| rescue::straight_period(beats, sr)).flatten();
    if !nominal && measured.is_none() {
        return false;
    }
    let Some(hits) = attacks(env, cancelled) else {
        return false;
    };
    let change = nominal
        .then(|| find_repair(&hits, beats, sr as i32, step.round() as i32, frames as i32))
        .flatten();
    let Some(change) = change else {
        // The original correction needs an already aligned prefix. Do not
        // broaden its tolerance for an entire track to rescue a drifting one.
        if !auto {
            return false;
        }
        if nominal {
            if let Some(positions) = rescue::positions(&hits, beats, sr, step, frames) {
                if cancelled() {
                    return false;
                }
                for (beat, frame) in beats.iter_mut().zip(positions) {
                    beat.0 = frame;
                }
                return true;
            }
        }
        let Some(period) = measured else { return false };
        let Some(candidate) = rescue::long_drift(&hits, beats, sr, period, frames)
            .or_else(|| rescue::offbeat_advance(&hits, beats, sr, period, frames))
        else {
            return false;
        };
        // At quarter rate these bookends cover 40 ms each. Changing the
        // count must not turn a clipped attack into an apparent boundary.
        if cancelled()
            || (candidate.len() > beats.len()
                && env.all.iter().take(sr as usize / 100).any(|&a| a > 32))
            || (candidate.len() != beats.len()
                && env
                    .all
                    .iter()
                    .rev()
                    .take(sr as usize / 100)
                    .any(|&a| a > 32))
        {
            return false;
        }
        *beats = candidate;
        return true;
    };
    // The attack detector needs 40 ms of context. If there is any signal
    // above -60 dBFS at the cut we cannot rule out a partial final attack.
    if change.trim
        && env
            .all
            .iter()
            .rev()
            .take(sr as usize / 100)
            .any(|&a| a > 32)
    {
        return false;
    }
    if cancelled() {
        return false;
    }
    for b in &mut beats[change.start..change.end] {
        b.0 += change.shift;
    }
    if change.trim {
        beats.pop();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(period: i32) -> Vec<Beat> {
        (0..48)
            .map(|i| (period / 2 + period * i, 1 + (i + 2) % 4, 12500))
            .collect()
    }

    fn drum_track(sr: i32, shift: i32) -> Uba {
        let period = sr * 60 / 125;
        let mut pcm = vec![0i16; 2 * 48 * period as usize];
        for (i, (pos, _, _)) in grid(period).iter().enumerate() {
            let at = pos + if i < 17 { 0 } else { shift };
            for (j, frame) in pcm[2 * at as usize..]
                .chunks_exact_mut(2)
                .take(sr as usize / 20)
                .enumerate()
            {
                let t = j as f64 / f64::from(sr);
                let x = (2.0 * std::f64::consts::PI * 96.0 * t).sin() * (-60.0 * t).exp();
                frame.fill((x * if i % 4 == 0 { 18000.0 } else { 12000.0 }) as i16);
            }
        }
        Uba::new(sr, &pcm)
    }

    #[test]
    fn repairs_sustained_early_and_late_attacks_without_rephasing_the_bar() {
        for sr in [44100, 48000] {
            let period = sr * 60 / 125;
            for shift in [-period / 2, period / 2, period / 3] {
                let env = drum_track(sr, shift);
                let mut original = grid(period);
                // The model can consistently lead the audible attack.
                for b in &mut original {
                    b.0 -= sr / 100;
                }
                let mut beats = original.clone();
                assert!(recover(
                    &env,
                    sr as u32,
                    &mut beats,
                    env.total as usize,
                    true,
                    &|| false
                ));
                assert_eq!(beats.len(), if shift == period / 2 { 47 } else { 48 });
                assert_eq!(beats[..17], original[..17]);
                for (&(pos, bar, tempo), &(old, b, t)) in beats[17..].iter().zip(&original[17..]) {
                    assert!((pos - old - shift).abs() < sr / 200);
                    assert_eq!((bar, tempo), (b, t));
                }
                assert!(beats.windows(2).all(|w| w[0].0 < w[1].0));
            }
        }
    }

    #[test]
    fn ambiguous_and_unsupported_changes_are_ignored() {
        let sr = 48000;
        let period = sr * 60 / 125;
        let beats = grid(period);
        let hit = |frame| Attack {
            frame,
            level: 1.0,
            bass: 0.5,
            treble: 0.1,
        };
        let repair = |hits: &[Attack]| find_repair(hits, &beats, sr, period, period * 48);
        let pulses = |end| {
            beats
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    hit(b.0
                        + if (16..end).contains(&i) {
                            period / 4
                        } else {
                            0
                        })
                })
                .collect::<Vec<_>>()
        };
        let section = pulses(32);
        let r = repair(&section).unwrap();
        assert_eq!((r.start, r.end, r.shift), (16, 32, period / 4));
        assert!(repair(&pulses(22)).is_none()); // brief fill
        let mut missing = section.clone();
        missing.remove(23);
        assert!(repair(&missing).is_none());
        let mut competing = section.clone();
        competing.extend(beats[16..32].iter().map(|b| hit(b.0 - period / 4)));
        competing.sort_unstable_by_key(|h| h.frame);
        assert!(repair(&competing).is_none());
        let mut offbeat = section.clone();
        offbeat.extend(beats[..16].iter().map(|b| hit(b.0 + period / 4)));
        offbeat.sort_unstable_by_key(|h| h.frame);
        assert!(repair(&offbeat).is_none()); // a continuing subdivision
        let mut different = section.clone();
        for h in &mut different[16..32] {
            h.bass = 0.9;
        }
        assert!(repair(&different).is_none());
        let mut drift = section;
        for (j, h) in drift[16..32].iter_mut().enumerate() {
            h.frame += j as i32 * sr / 1000;
        }
        assert!(repair(&drift).is_none());
    }

    #[test]
    fn cancellation_variable_tempo_and_audible_tail_leave_the_grid_intact() {
        let sr = 48000;
        let period = sr * 60 / 125;
        let mut env = drum_track(sr, period / 2);
        let original = grid(period);
        let mut beats = original.clone();
        let calls = std::cell::Cell::new(0);
        assert!(!recover(
            &env,
            sr as u32,
            &mut beats,
            env.total as usize,
            true,
            &|| {
                calls.set(calls.get() + 1);
                calls.get() > 1
            }
        ));
        assert_eq!(beats, original);
        let mut varied = original.clone();
        varied[12].2 += 1;
        let mut beats = varied.clone();
        assert!(!recover(
            &env,
            sr as u32,
            &mut beats,
            env.total as usize,
            true,
            &|| false
        ));
        assert_eq!(beats, varied);
        *env.all.last_mut().unwrap() = 10000;
        let mut beats = original.clone();
        assert!(!recover(
            &env,
            sr as u32,
            &mut beats,
            env.total as usize,
            true,
            &|| false
        ));
        assert_eq!(beats, original);
    }
}
