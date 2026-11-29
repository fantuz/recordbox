//! Recordbox interpretations of the RX3's Build Up and Ducking pads. The manual
//! describes their musical behavior without specifying timing or DSP curves.
use super::{Kind, SlotParams, SMOOTH_SECS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Mute,
    BuildUp,
    Ducking,
}

/// The source track and individual press feeding the pad's audio history.
#[derive(Clone, Copy, Default)]
pub(crate) struct Input {
    pub(crate) track: u64,
    pub(crate) press: u64,
    pub(crate) record: bool,
}

impl Input {
    pub(crate) const NONE: Self = Self {
        track: 0,
        press: 0,
        record: false,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct Processor {
    pub(super) effect: Option<Effect>,
    beats: f64,
    gain: f32,
}

impl Default for Processor {
    fn default() -> Self {
        Self {
            effect: None,
            beats: 0.0,
            gain: 1.0,
        }
    }
}

impl Processor {
    pub(super) fn select(&mut self, effect: Option<Effect>, restart: bool) {
        if self.effect != effect || restart {
            self.effect = effect;
            self.beats = 0.0;
        }
    }

    /// Stop a DSP block on the next division change. Typical device buffers go
    /// through as one slice. Splitting also makes offline renders sample accurate.
    pub(super) fn segment(&self, frames: usize, beat_step: f64) -> usize {
        if self.effect != Some(Effect::BuildUp) || self.beats >= 4.0 {
            return frames;
        }
        let next = (self.beats + 1e-9).floor() + 1.0;
        (((next - self.beats) / beat_step - 1e-9).ceil() as usize).clamp(1, frames)
    }

    pub(super) fn roll(&self) -> Option<SlotParams> {
        if self.effect != Some(Effect::BuildUp) {
            return None;
        }
        let stage = ((self.beats + 1e-9) as usize).min(4);
        // The existing Roll engine is fully wet with this level and reads the
        // pad unit's preallocated deck history. Each step halves the repeat.
        Some(SlotParams {
            on: true,
            level: 1.0,
            value: [1.0, 0.5, 0.25, 0.125, 0.0625][stage],
            ..SlotParams::new(Kind::Roll)
        })
    }

    pub(super) fn finish(&mut self, audio: &mut [f32], step: f64, rate: u32) {
        let frames = audio.len() / 2;
        if matches!(self.effect, Some(Effect::Mute | Effect::Ducking)) || self.gain < 1.0 {
            let slew = 1.0 / (SMOOTH_SECS * rate.max(1) as f32);
            for (i, pair) in audio.chunks_exact_mut(2).enumerate() {
                let target = match self.effect {
                    Some(Effect::Mute) => 0.0,
                    Some(Effect::Ducking) => {
                        // Dip on each beat, recover over half a beat, and fade
                        // the entire signal over four beats. Gain never exceeds unity.
                        let t = self.beats + i as f64 * step;
                        let recovery = (2.0 * t.fract()).min(1.0);
                        ((0.25 + 0.75 * recovery) * (1.0 - t / 4.0).max(0.0)) as f32
                    }
                    _ => 1.0,
                };
                self.gain += (target - self.gain).clamp(-slew, slew);
                pair[0] *= self.gain;
                pair[1] *= self.gain;
            }
        }
        if matches!(self.effect, Some(Effect::BuildUp | Effect::Ducking)) {
            self.beats = (self.beats + frames as f64 * step).min(8.0);
        }
    }
}
