//! Secondary clock fit for an offbeat start or small cumulative model error.
//! Keep the first pass authoritative. Only one-to-one, bar-accented pulse
//! trains qualify here. A separate long-drift check requires a unique bar
//! phase across the entire recording before a fresh estimate can rotate.
use super::{around, Attack, Beat, SUPPORT};

const LONG_SUPPORT: usize = 9 * 4;

pub(super) struct Clock {
    start: usize,
    origin: f64,
    pub(super) step: f64,
}

impl Clock {
    pub(super) fn at(&self, i: usize) -> f64 {
        self.origin + (i as f64 - self.start as f64) * self.step
    }

    fn explains(&self, section: &[Attack], tolerance: f64) -> bool {
        section
            .iter()
            .enumerate()
            .all(|(i, h)| (self.at(self.start + i) - f64::from(h.frame)).abs() <= tolerance)
    }

    // Look for actual competing attacks, including ones outside the proposed
    // assignment. A shift of exactly half a beat is not evidence on its own.
    fn supported(&self, hits: &[Attack], start: usize, tolerance: f64) -> bool {
        (start..start + SUPPORT).all(|i| {
            let at = self.at(i);
            around(hits, at.round() as i32, tolerance.ceil() as i32)
                .iter()
                .any(|h| (f64::from(h.frame) - at).abs() <= tolerance)
        })
    }

    // Fit each section independently so a tempo change cannot be hidden by
    // forcing both sides to share a period. Center the fit on the section.
    pub(super) fn fit(hits: &[Attack], start: usize, tolerance: f64) -> Option<Self> {
        if hits.len() < SUPPORT {
            return None;
        }
        let n = hits.len() as f64;
        let mid = (n - 1.0) * 0.5;
        let mean = hits.iter().map(|h| f64::from(h.frame)).sum::<f64>() / n;
        let covariance = hits
            .iter()
            .enumerate()
            .map(|(i, h)| (i as f64 - mid) * (f64::from(h.frame) - mean))
            .sum::<f64>();
        let step = covariance * 12.0 / (n * (n * n - 1.0));
        let clock = Self {
            start,
            origin: mean - mid * step,
            step,
        };
        clock.explains(hits, tolerance).then_some(clock)
    }
}

// Compare free section tempos with an offset-only model. Centering within
// each section removes its intercept. The remaining least-squares slope is
// weighted by sum((i - mean(i))²) = n(n² - 1)/12, independent of the jump.
fn common_period(
    hits: &[Attack],
    clocks: &mut [Clock],
    ends: &[usize],
    step: f64,
    tolerance: f64,
) -> Option<()> {
    let first = &clocks[0];
    let mut sum = 0.0;
    let mut weight = 0.0;
    for (clock, &end) in clocks.iter().zip(ends) {
        let n = (end - clock.start) as f64;
        let difference = (clock.step - first.step).abs();
        // Even a small sustained tempo difference can move the far end
        // beyond the uncertainty of both clocks. Abstain on mixed edits.
        if difference > step * 0.0007 || difference * (n - 1.0) > 2.0 * tolerance {
            return None;
        }
        let w = n * (n * n - 1.0);
        sum += clock.step * w;
        weight += w;
    }
    let pooled = sum / weight;
    for (clock, &end) in clocks.iter_mut().zip(ends) {
        let mid = (end - clock.start - 1) as f64 * 0.5;
        clock.origin += mid * (clock.step - pooled);
        clock.step = pooled;
        if !clock.explains(&hits[clock.start..end], tolerance) {
            return None;
        }
    }
    Some(())
}

fn unambiguous_edit(hits: &[Attack], clocks: &[Clock], step: f64, tolerance: f64) -> bool {
    for pair in clocks.windows(2) {
        let (prev, next) = (&pair[0], &pair[1]);
        let shift = (next.origin - prev.at(next.start)).abs();
        // If the old pulse continues, or the new one already sounded as
        // a subdivision before the cut, the boundary is ambiguous.
        if prev.supported(hits, next.start, tolerance)
            || next.supported(hits, next.start - SUPPORT, tolerance)
            || shift < step / 8.0
            || shift > step / 2.0 + tolerance
        {
            return false;
        }
    }
    clocks.len() != 3 || (clocks[2].origin - clocks[0].at(clocks[2].start)).abs() <= 2.0 * tolerance
}

fn sections(hits: &[Attack], step: f64, tolerance: f64) -> Option<Vec<usize>> {
    let mut cuts = vec![0];
    for (i, pair) in hits.windows(2).enumerate() {
        let error = (f64::from(pair[1].frame - pair[0].frame) - step).abs();
        if error <= 2.0 * tolerance + 0.0015 * step {
            continue;
        }
        if error < step / 8.0 - tolerance || error > step / 2.0 + 2.0 * tolerance || cuts.len() >= 3
        {
            return None;
        }
        cuts.push(i + 1);
    }
    if cuts.len() == 1 {
        return None;
    }
    cuts.push(hits.len());
    Some(cuts)
}

/// The model quantizes positions to quarter-rate samples. Check the
/// endpoints against rounded metadata, then every interior point against
/// the resulting line. A local tempo edit cannot qualify as rounding.
pub(super) fn straight_period(beats: &[Beat], sr: u32) -> Option<f64> {
    let first = beats.first()?;
    let step = f64::from(beats.last()?.0 - first.0) / (beats.len() - 1) as f64;
    if step <= 0.0 || (6000.0 * f64::from(sr) / step).round() != f64::from(first.2) {
        return None;
    }
    beats
        .iter()
        .enumerate()
        .all(|(i, b)| (f64::from(b.0 - first.0) - i as f64 * step).abs() <= 4.0)
        .then_some(step)
}

// Require one and the same beat to stand out in every sliding group,
// including the groups spanning the cut and any partial closing bar.
fn accent_phase(hits: &[Attack]) -> Option<usize> {
    (0..4).find(|&phase| {
        hits.windows(4).enumerate().all(|(i, group)| {
            let j = (phase + 4 - i % 4) % 4;
            group
                .iter()
                .enumerate()
                .all(|(k, h)| k == j || group[j].level > 1.5 * h.level)
        })
    })
}

/// A wrong initial pulse can also put the downbeat on the wrong marker.
/// Admit only one sustained jump. Require a single accent phase above
/// every other hit by 50% in every group of four, including across the cut.
/// Unlike the ordinary fit, the model must converge on the opening pulse
/// before the cut and then lose that pulse for the entire edited section.
pub(super) fn long_drift(
    hits: &[Attack],
    beats: &[Beat],
    sr: u32,
    step: f64,
    frames: usize,
) -> Option<Vec<Beat>> {
    if hits.len() < 2 * LONG_SUPPORT || !(hits.len()..=hits.len() + 1).contains(&beats.len()) {
        return None;
    }
    let tolerance = f64::from(sr) * 0.006;
    let cuts = sections(hits, step, tolerance)?;
    if cuts.len() != 3 || cuts[1] < LONG_SUPPORT || hits.len() - cuts[1] < LONG_SUPPORT {
        return None;
    }
    let cut = cuts[1];
    let first = Clock::fit(&hits[..cut], 0, tolerance)?;
    let last = Clock::fit(&hits[cut..], cut, tolerance)?;
    let error = |i| (first.at(i) - f64::from(beats[i].0)).abs();
    if error(0) > step * 0.25
        || error(0) < error(cut - 1) + 2.0 * tolerance
        || error(cut - 1) > 2.0 * tolerance
        || (cut..hits.len()).any(|i| (last.at(i) - f64::from(beats[i].0)).abs() < step / 8.0)
    {
        return None;
    }
    // A positive shift can move one final expected onset beyond EOF.
    // An interior omission, pickup or another on-time ending is ambiguous.
    if beats.len() > hits.len()
        && (last.origin <= first.at(cut) || last.at(hits.len()) <= frames as f64 + tolerance)
    {
        return None;
    }
    let winner = accent_phase(hits)?;
    let mut candidate = beats[..hits.len()].to_vec();
    for (i, b) in candidate.iter_mut().enumerate() {
        b.1 = ((i + 4 - winner) % 4 + 1) as i32;
    }
    let positions = fit_positions(hits, &candidate, sr, step, frames, true)?;
    for (beat, at) in candidate.iter_mut().zip(positions) {
        beat.0 = at;
    }
    Some(candidate)
}

/// A late offbeat estimate can end one marker short after a sustained
/// advance. Test a complete beat sequence, never insert at an interior gap.
/// The original bar labels must already identify every recurring accent.
pub(super) fn offbeat_advance(
    hits: &[Attack],
    beats: &[Beat],
    sr: u32,
    step: f64,
    frames: usize,
) -> Option<Vec<Beat>> {
    if hits.len() != beats.len() + 1 || hits.len() < 2 * LONG_SUPPORT {
        return None;
    }
    let tolerance = f64::from(sr) * 0.006;
    let cuts = sections(hits, step, tolerance)?;
    let &[_, cut, _] = cuts.as_slice() else {
        return None;
    };
    if cut < LONG_SUPPORT || hits.len() - cut < LONG_SUPPORT {
        return None;
    }
    let first = Clock::fit(&hits[..cut], 0, tolerance)?;
    let last = Clock::fit(&hits[cut..], cut, tolerance)?;
    let late = f64::from(beats[0].0) - first.origin;
    let advance = first.at(cut) - last.origin;
    let &(at, bar, bpm) = beats.last()?;
    let projected = f64::from(at) + step;
    // Both predictions must account for their boundaries. Reject either
    // interpretation near a half-beat cut. A single attack within 50 ms
    // of an original marker is evidence against moving the whole grid.
    if f64::from(beats[0].0) - step >= -tolerance
        || projected <= frames as f64 + tolerance
        || last.at(hits.len()) <= frames as f64 + tolerance
        || (late - step * 0.5).abs() > step * 0.08
        || advance <= step / 8.0 + 2.0 * tolerance
        || advance >= step / 2.0 - 2.0 * tolerance
        || beats
            .iter()
            .any(|b| !around(hits, b.0, sr as i32 / 20).is_empty())
        || accent_phase(hits)? != (5 - beats[0].1) as usize % 4
    {
        return None;
    }
    let mut candidate = beats.to_vec();
    candidate.push((projected.round() as i32, bar % 4 + 1, bpm));
    // The projected marker is outside the audio. Only return a candidate
    // after both the free and common-period fits support the final attack.
    let fitted = positions(hits, &candidate, sr, step, frames)?;
    for (beat, at) in candidate.iter_mut().zip(fitted) {
        beat.0 = at;
    }
    Some(candidate)
}

/// A varying model can spread a sharp change over several intervals.
/// Require a direct match everywhere except the first two beats at
/// each cut. A loud recurring accent is evidence for continuity only:
/// it could be a backbeat, so never change the bar sequence here.
pub(super) fn smoothed_edit(
    hits: &[Attack],
    beats: &[Beat],
    sr: i32,
    frames: i32,
) -> Option<Vec<Beat>> {
    if beats.len() < 2 * LONG_SUPPORT
        || beats.len() != hits.len()
        || beats.iter().all(|b| b.2 == beats[0].2)
        || hits
            .iter()
            .enumerate()
            .skip(4)
            .any(|(i, h)| !h.resembles(hits[i % 4]))
    {
        return None;
    }
    let rate = f64::from(sr);
    let period = |b: &Beat| 6000.0 * rate / f64::from(b.2);
    let step = period(&beats[0]);
    let tolerance = rate * 0.002; // one detector bin
    if f64::from(hits[0].frame) >= step - tolerance
        || f64::from(frames - hits.last()?.frame) >= step - tolerance
        || beats.iter().any(|b| (period(b) - step).abs() > 0.05 * step)
    {
        return None;
    }
    let cuts = sections(hits, step, tolerance)?;
    let mut clocks = Vec::new();
    for section in cuts.windows(2) {
        let (a, b) = (section[0], section[1]);
        if b - a < LONG_SUPPORT {
            return None;
        }
        let clock = Clock::fit(&hits[a..b], a, tolerance)?;
        if (clock.step - step).abs() > 0.0015 * step {
            return None;
        }
        clocks.push(clock);
    }
    accent_phase(hits)?;
    if !unambiguous_edit(hits, &clocks, step, tolerance) {
        return None;
    }
    common_period(hits, &mut clocks, &cuts[1..], step, tolerance)?;
    if !unambiguous_edit(hits, &clocks, step, tolerance) {
        return None;
    }

    let mut updated = beats.to_vec();
    let mut changed = false;
    for (k, (clock, &end)) in clocks.iter().zip(&cuts[1..]).enumerate() {
        let jump = if k == 0 {
            0.0
        } else {
            clock.origin - clocks[k - 1].at(clock.start)
        };
        let margin = 0.012 * rate;
        if k > 0 && (jump.abs() <= step / 8.0 + margin || jump.abs() >= step / 2.0 - margin) {
            return None;
        }
        let mut previous = jump.abs();
        for i in clock.start..end {
            let error = clock.at(i) - f64::from(beats[i].0);
            let displaced = error.abs() > rate * 0.020;
            if k > 0 && i == clock.start && !displaced {
                return None;
            }
            if displaced {
                // Require the model to follow the same jump and converge
                // back onto the measured pulse within one more beat.
                if k == 0
                    || i >= clock.start + 2
                    || error.signum() != jump.signum()
                    || error.abs() >= 0.25 * step
                    || error.abs() + margin >= previous
                {
                    return None;
                }
                // Preserve every existing 50 ms match, allowing one bin
                // of uncertainty in the fitted position.
                if error.abs() > rate * 0.050 + tolerance {
                    updated[i].0 = clock.at(i).round() as i32;
                    changed = true;
                }
            }
            previous = error.abs();
        }
    }
    changed.then_some(updated)
}

pub(super) fn positions(
    hits: &[Attack],
    beats: &[Beat],
    sr: u32,
    step: f64,
    frames: usize,
) -> Option<Vec<i32>> {
    fit_positions(hits, beats, sr, step, frames, false)
}

fn fit_positions(
    hits: &[Attack],
    beats: &[Beat],
    sr: u32,
    step: f64,
    frames: usize,
    long_drift: bool,
) -> Option<Vec<i32>> {
    // An extra subdivision, missing kick or incomplete opening/closing bar
    // can change the indexing. Never guess which end should lose a beat.
    if hits.len() != beats.len()
        || hits.len() < 2 * SUPPORT
        || f64::from(hits[0].frame) >= step
        || frames as f64 - f64::from(hits.last()?.frame) >= step
    {
        return None;
    }
    let tolerance = f64::from(sr) * 0.006;
    let cuts = sections(hits, step, tolerance)?;
    // On a half-beat edit a continuing subdivision and the new pulse can
    // otherwise tie. Require the same clear downbeat on every complete bar
    // on BOTH sides and consistent spectrum at each position in the bar.
    for (i, h) in hits.iter().enumerate().skip(4) {
        if !h.resembles(hits[i % 4]) {
            return None;
        }
    }
    const ACCENT_MARGIN: f64 = 1.15;
    let mut clocks = Vec::new();
    for section in cuts.windows(2) {
        let (a, b) = (section[0], section[1]);
        let mut levels = [0.0_f64; 4];
        let mut count = [0_u32; 4];
        let clock = Clock::fit(&hits[a..b], a, tolerance)?;
        let relative_limit = if long_drift { 0.0025 } else { 0.0015 };
        if (clock.step - step).abs() > relative_limit * step {
            return None;
        }
        for i in a..b {
            let k = (beats[i].1 - 1) as usize;
            // A strong section average can hide a contradictory bar. Do
            // not compare a pickup or a partial bar across a clock cut.
            if k == 0
                && i + 4 <= b
                && hits[i + 1..i + 4]
                    .iter()
                    .any(|h| f64::from(h.level) * ACCENT_MARGIN >= f64::from(hits[i].level))
            {
                return None;
            }
            levels[k] += f64::from(hits[i].level);
            count[k] += 1;
        }
        for (v, n) in levels.iter_mut().zip(count) {
            *v /= f64::from(n);
        }
        if levels[1..].iter().any(|v| v * ACCENT_MARGIN >= levels[0]) {
            return None;
        }
        clocks.push(clock);
    }
    let first = &clocks[0];
    let initial = (first.origin - f64::from(beats[0].0)).abs();
    let offbeat = (initial - step * 0.5).abs() <= step * 0.08;
    let drifts = (first.step - step).abs() * hits.len() as f64 > tolerance * 2.0;
    if !long_drift && !offbeat && (!drifts || initial > tolerance * 2.0) {
        return None;
    }
    if !unambiguous_edit(hits, &clocks, step, tolerance) {
        return None;
    }
    common_period(hits, &mut clocks, &cuts[1..], step, tolerance)?;
    // A pooled fit must still describe the same edit and any return.
    if !unambiguous_edit(hits, &clocks, step, tolerance) {
        return None;
    }
    let mut positions: Vec<_> = beats.iter().map(|b| b.0).collect();
    for (clock, &end) in clocks.iter().zip(&cuts[1..]) {
        // Preserve every already aligned section sample-for-sample. Fit a
        // straight clock elsewhere instead of copying the drummer's jitter.
        if (clock.start..end).all(|i| (clock.at(i) - f64::from(beats[i].0)).abs() <= tolerance) {
            continue;
        }
        for (i, frame) in positions.iter_mut().enumerate().take(end).skip(clock.start) {
            *frame = clock.at(i).round() as i32;
        }
    }
    if positions[0] < 0
        || *positions.last()? as usize > frames
        || positions.windows(2).any(|p| p[0] >= p[1])
    {
        return None;
    }
    Some(positions)
}

#[cfg(test)]
#[path = "rb_hp_phase_rescue_tests.rs"]
mod tests;
