//! Recordbox's capture-only adapter. It selects already decoded audio; it
//! neither records the master bus nor waits for stem separation to publish.
use crate::audio::{Decoded, PlayState};
use crate::stems::{htdemucs::SAMPLE_RATE, Live, Stems};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

/// Deck identity and source time sampled at the MIDI press, not at the later UI poll.
#[derive(Clone)]
pub struct Edge {
    pub deck: u8,
    pub seconds: f64,
    audio: Weak<Decoded>,
}

impl Edge {
    pub(crate) fn read(deck: usize, state: &PlayState) -> Option<Self> {
        let audio = state.audio.as_ref()?;
        let seconds = anchor(state.pos, audio.sr, state.loop_range)?;
        Some(Self {
            deck: u8::try_from(deck).ok()?,
            seconds,
            audio: Arc::downgrade(audio),
        })
    }

    pub(super) fn matches(&self, audio: &Arc<Decoded>) -> bool {
        self.audio.as_ptr() == Arc::as_ptr(audio)
    }
}

pub(super) fn anchor(pos: f64, rate: u32, loop_range: Option<(f64, f64)>) -> Option<f64> {
    if rate == 0 {
        return None;
    }
    let start = loop_range
        .filter(|(start, end)| start.is_finite() && end.is_finite() && *start >= 0.0 && end > start)
        .map_or(pos / f64::from(rate), |(start, _)| start);
    (start.is_finite() && start >= 0.0).then_some(start)
}

pub(super) fn length_step(lengths: &[u32; 4], current: u32, step: i32) -> u32 {
    let i = lengths
        .iter()
        .position(|&length| length == current)
        .unwrap_or(0) as i32;
    lengths[(i + step.rem_euclid(4)).rem_euclid(4) as usize]
}

pub(crate) fn target(armed: Option<u8>, dest: u8, cross_deck: bool) -> bool {
    armed.is_some_and(|src| src == dest || cross_deck)
}

// A malformed grid may put 32 "beats" minutes or hours apart. Refuse rather
// than silently truncate the selection or allocate an unbounded audio copy.
const MAX_FRAMES: usize = 64 * 1024 * 1024 / (2 * size_of::<f32>());

fn frame_range(
    start: f64,
    end: f64,
    rate: u32,
    total: usize,
) -> Result<Range<usize>, &'static str> {
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start || rate == 0 {
        return Err("The selected capture range is invalid.");
    }
    let frames = |seconds: f64| (seconds * f64::from(rate)).round() as usize;
    let span = frames(start).min(total)..frames(end).min(total);
    if span.len() < 2 {
        return Err("There is not enough audio in this capture range.");
    }
    if span.len() > MAX_FRAMES {
        return Err("The capture range is too large. Select fewer beats or check the beat grid.");
    }
    Ok(span)
}

pub(super) fn extract(
    audio: &Decoded,
    drums: bool,
    completed: Option<&Stems>,
    live: Option<&Live>,
    start: f64,
    end: f64,
) -> Result<(u32, Vec<f32>), &'static str> {
    let oom = "There is not enough memory for this capture.";
    let mut out = Vec::new();
    if !drums {
        let span = frame_range(start, end, audio.sr, audio.frames())?;
        out.try_reserve_exact(span.len() * 2).map_err(|_| oom)?;
        out.extend_from_slice(&audio.samples[span.start * 2..span.end * 2]);
        return Ok((audio.sr, out));
    }
    if let Some(stems) = completed {
        let span = frame_range(start, end, SAMPLE_RATE, stems.len)?;
        let left = stems
            .data
            .get(span.clone())
            .ok_or("The drums stem is incomplete.")?;
        let right = stems
            .data
            .get(stems.len + span.start..stems.len + span.end)
            .ok_or("The drums stem is incomplete.")?;
        out.try_reserve_exact(span.len() * 2).map_err(|_| oom)?;
        out.extend(left.iter().zip(right).flat_map(|(&l, &r)| [l, r]));
    } else if let Some(live) = live {
        let span = frame_range(start, end, SAMPLE_RATE, live.len())?;
        if span.end > live.ready_frames() {
            return Err("The complete capture range is not ready in STEMS. Wait for separation or choose fewer beats.");
        }
        out.try_reserve_exact(span.len() * 2).map_err(|_| oom)?;
        if !live.append_stereo_span(0, span, &mut out) {
            return Err("The complete capture range is not ready in STEMS.");
        }
    } else {
        return Err("Wait for STEMS analysis before capturing the drums.");
    }
    Ok((SAMPLE_RATE, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_uses_manual_loop_in_or_the_unsnapped_playhead_and_supports_reverse_encoders() {
        assert_eq!(anchor(24_000., 48_000, None), Some(0.5));
        assert_eq!(anchor(24_000., 48_000, Some((0.23, 1.4))), Some(0.23));
        assert_eq!(anchor(24_000., 48_000, Some((f64::NAN, 1.))), Some(0.5));
        assert_eq!(anchor(f64::NAN, 48_000, None), None);
        let lengths = [4, 8, 16, 32];
        assert_eq!(length_step(&lengths, 4, -1), 32);
        assert_eq!(length_step(&lengths, 32, 1), 4);
        assert_eq!(length_step(&lengths, 4, i32::MIN), 4);
        assert!(!target(Some(0), 1, false));
        assert!(target(Some(0), 1, true));
    }

    #[test]
    fn capture_copies_stereo_drums_across_slabs_but_never_exports_an_unpublished_tail() {
        let total = 24_576;
        let mut planes = vec![0.0; total * 8];
        planes[..total].fill(0.25);
        planes[total..2 * total].fill(-0.5);
        let live = Live::test_prefix(total, &planes, 16_384);
        let audio = Decoded {
            sr: SAMPLE_RATE,
            samples: vec![0.125; total * 2],
            raw_frames: total,
            damaged: 0,
            truncated: false,
        };
        let sec = |n: i32| f64::from(n) / f64::from(SAMPLE_RATE);
        let (rate, drums) = extract(&audio, true, None, Some(&live), sec(8190), sec(8195)).unwrap();
        assert_eq!(rate, SAMPLE_RATE);
        assert_eq!(drums, [0.25, -0.5].repeat(5));
        let err = extract(&audio, true, None, Some(&live), sec(16_380), sec(16_390)).unwrap_err();
        assert!(err.contains("not ready"));
        let (_, original) =
            extract(&audio, false, None, Some(&live), sec(16_380), sec(16_390)).unwrap();
        assert_eq!(original, [0.125; 20]);
        assert!(frame_range(0.0, (MAX_FRAMES + 1) as f64, 1, MAX_FRAMES + 2).is_err());
    }
}
