//! A live drain may finish early only after its last input and enough quiet
//! output to rule out gaps between repeats. The regular time cap still applies.

use crate::fx_echo::EchoCore;
use crate::fx_rev::{gate_state, Gs};

/// A ten-millisecond window must stay below -90 dBFS RMS. Also reject
/// isolated peaks at or above -84 dBFS, even in a long stretch of silence.
const MEAN_SQUARE_LIMIT: f64 = 1.0e-9;
const PEAK_LIMIT: f32 = 0.00006309573;

#[derive(Default)]
pub(super) struct Meter {
    energy: f64,
    window: usize,
    required: usize,
    in_window: usize,
    quiet: usize,
}

impl Meter {
    /// Count complete windows only. Changing delay, losing a tap or switching
    /// to an unsupported route invalidates any evidence collected so far.
    pub(super) fn begin(&mut self, rate: u32, horizon: usize) -> bool {
        let window = (rate as usize).div_ceil(100).max(1);
        if horizon == 0 {
            *self = Self::default();
            return false;
        }
        let required = horizon + window;
        if self.window != window || self.required != required {
            *self = Self {
                window,
                required,
                ..Self::default()
            };
        }
        true
    }

    /// Meter the unscaled wet output and the signal that can feed the next
    /// repeat. Squaring the larger channel each frame bounds either channel's
    /// RMS without cancelling opposed stereo or diluting a one-sided repeat.
    #[inline]
    pub(super) fn frame(&mut self, l: f32, r: f32, stored: f32) -> bool {
        if !(l.abs() < PEAK_LIMIT && r.abs() < PEAK_LIMIT && stored < PEAK_LIMIT) {
            self.energy = 0.0;
            self.quiet = 0;
            self.in_window = 0;
            return false;
        }
        let peak = f64::from(l.abs().max(r.abs()).max(stored));
        self.energy += peak * peak;
        self.in_window += 1;
        if self.in_window < self.window {
            return false;
        }
        if self.energy < MEAN_SQUARE_LIMIT * self.window as f64 {
            self.quiet += self.window;
        } else {
            self.quiet = 0;
        }
        self.energy = 0.0;
        self.in_window = 0;
        self.quiet >= self.required
    }
}

/// Two complete traversals of the longer tap cover both the pre-read piece
/// and the feedback it writes. A pending tap or closed gate can hide audio.
pub(super) fn echo_horizon(core: &EchoCore, times: [f32; 2]) -> usize {
    let mut longest = 0;
    for (line, time) in core.line.iter().zip(times) {
        if line.has_live_taps() || line.ms != time || gate_state(&line.gate) != Gs::Open {
            return 0;
        }
        longest = longest.max(line.max_block().max(0) as usize);
    }
    2 * longest
}
