//! The engine period of a low-latency shared WASAPI output (#297), as the Audio page and the
//! log show it. The output itself is Windows-only (`exclusive::low_latency`); these types are
//! part of every platform's `OutputPath`, which on other platforms never carries one.
#![cfg_attr(not(any(windows, test)), allow(dead_code))]

use std::sync::Arc;

/// `frames` at `rate` in milliseconds, for messages.
pub(crate) fn ms(frames: u32, rate: u32) -> f64 {
    1000.0 * f64::from(frames) / f64::from(rate.max(1))
}

/// The periods `IAudioClient3::GetSharedModeEnginePeriod` allows for the mix format, in frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnginePeriods {
    /// The engine's period when no client asks for another, about 10 ms.
    pub(crate) default: u32,
    /// Every allowed period is a multiple of this.
    pub(crate) fundamental: u32,
    pub(crate) min: u32,
    pub(crate) max: u32,
}

/// The period an open low-latency stream got, against the one it asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnginePeriod {
    /// The Audio page's buffer size; `None` for "Device setting".
    pub(crate) requested: Option<u32>,
    /// The period asked for: `requested`, rounded and kept in range
    /// (`exclusive::low_latency::engine_period`).
    pub(crate) asked: u32,
    /// The engine's period once the stream runs (`GetCurrentSharedModeEnginePeriod`).
    pub(crate) delivered: u32,
    pub(crate) periods: EnginePeriods,
    pub(crate) rate: u32,
}

impl EnginePeriod {
    /// Whether the engine already ran at another period, set by another application's stream.
    pub(crate) fn held(&self) -> bool {
        self.delivered != self.asked
    }

    /// One line for the Audio page and the log: the period running, and what decided it.
    pub(crate) fn describe(&self) -> String {
        let base = format!(
            "Engine period {} frames ({:.2} ms)",
            self.delivered,
            ms(self.delivered, self.rate)
        );
        let EnginePeriods {
            fundamental,
            min,
            max,
            ..
        } = self.periods;
        if self.held() {
            return format!(
                "{base}, held there by another application (asked for {} frames); close it and reopen the output",
                self.asked
            );
        }
        match self.requested {
            None => format!("{base}, the driver's smallest"),
            Some(requested) if requested == self.asked => base,
            Some(requested) if requested < min => format!("{base}, the driver's smallest"),
            Some(requested) if requested > max => format!("{base}, the engine's largest"),
            Some(_) => format!("{base}, the next multiple of {fundamental} frames"),
        }
    }
}

/// Where a low-latency device leaves the period its stream got, for the Audio page.
pub(crate) type PeriodSlot = Arc<parking_lot::Mutex<Option<EnginePeriod>>>;
