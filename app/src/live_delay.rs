//! Independently authored, opt-in master stereo Delay preview.
//! This is not a replacement for the existing Beat, Color, Pad, Merge, or Release FX.
//! SPDX-License-Identifier: MIT

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use parking_lot::Mutex;

mod core;
use self::core::SafetyDelay;

const MIN_MS: u16 = 10;
const MAX_MS: u16 = 4_000;
const MAX_FEEDBACK: u8 = 90;
const FADE_SECONDS: f32 = 0.005;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub(crate) enum Timing {
    Fixed,
    Quarter,
    #[default]
    Half,
    One,
    Two,
    Four,
}

impl Timing {
    pub(crate) const OPTIONS: [(Self, &'static str); 6] = [
        (Self::Fixed, "Fixed ms"),
        (Self::Quarter, "¼ beat"),
        (Self::Half, "½ beat"),
        (Self::One, "1 beat"),
        (Self::Two, "2 beats"),
        (Self::Four, "4 beats"),
    ];

    fn beats(self) -> Option<f32> {
        match self {
            Self::Fixed => None,
            Self::Quarter => Some(0.25),
            Self::Half => Some(0.5),
            Self::One => Some(1.0),
            Self::Two => Some(2.0),
            Self::Four => Some(4.0),
        }
    }
}

/// Session-local controls. A restart never arms the effect.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Controls {
    pub(crate) enabled: bool,
    pub(crate) timing: Timing,
    pub(crate) time_ms: u16,
    pub(crate) mix_pct: u8,
    pub(crate) feedback_pct: u8,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            enabled: false,
            timing: Timing::Half,
            time_ms: 250,
            mix_pct: 25,
            feedback_pct: 30,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Snapshot {
    active: bool,
    seconds: f32,
    mix_pct: u8,
    feedback_pct: u8,
}

impl Controls {
    pub(crate) const TIME_RANGE: std::ops::RangeInclusive<u16> = MIN_MS..=MAX_MS;
    pub(crate) const FEEDBACK_RANGE: std::ops::RangeInclusive<u8> = 0..=MAX_FEEDBACK;

    fn snapshot(self, performance: bool, master_bpm: Option<f32>) -> Snapshot {
        let bpm = master_bpm
            .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
            .unwrap_or(120.0);
        let seconds = match self.timing.beats() {
            Some(beats) => {
                (beats * 60.0 / bpm).clamp(f32::from(MIN_MS) / 1_000., f32::from(MAX_MS) / 1_000.)
            }
            None => f32::from(self.time_ms.clamp(MIN_MS, MAX_MS)) / 1_000.0,
        };
        Snapshot {
            active: self.enabled && performance,
            seconds,
            mix_pct: self.mix_pct.min(100),
            feedback_pct: self.feedback_pct.min(MAX_FEEDBACK),
        }
    }

    /// Publish one coherent block-boundary update, not separate parameter atomics.
    pub(crate) fn publish(self, performance: bool, master_bpm: Option<f32>) {
        let p = self.snapshot(performance, master_bpm);
        // A disallowed mode is a hard bypass, distinct from the intentional off ramp.
        REQUEST.store(if performance { p.pack() } else { 0 }, Relaxed);
        if p.active && p.mix_pct != 0 {
            // UI side: do not hold the slot lock while reserving the history.
            let pending = PREPARATION.lock().take();
            if let Some((rate, tx)) = pending {
                let _ = tx.try_send(SafetyDelay::new(rate, rate));
            }
        }
    }
}

impl Snapshot {
    fn pack(self) -> u64 {
        u64::from(self.seconds.to_bits())
            | (u64::from(self.mix_pct) << 32)
            | (u64::from(self.feedback_pct) << 40)
            | (u64::from(self.active) << 48)
    }

    fn unpack(bits: u64) -> Self {
        Self {
            active: bits & (1 << 48) != 0,
            seconds: f32::from_bits(bits as u32),
            mix_pct: ((bits >> 32) as u8).min(100),
            feedback_pct: ((bits >> 40) as u8).min(MAX_FEEDBACK),
        }
    }
}

static REQUEST: AtomicU64 = AtomicU64::new(0);
static STATUS: AtomicU8 = AtomicU8::new(0);
type Prepared = Option<SafetyDelay>;
// Updated only during stream setup and by the UI, never locked by audio.
static PREPARATION: Mutex<Option<(u32, Sender<Prepared>)>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub(crate) enum Status {
    Off = 0,
    Active,
    LegacyRackBusy,
    Bypassed,
    Unavailable,
    Preparing,
}

pub(crate) fn status() -> Status {
    match STATUS.load(Relaxed) {
        1 => Status::Active,
        2 => Status::LegacyRackBusy,
        3 => Status::Bypassed,
        4 => Status::Unavailable,
        5 => Status::Preparing,
        _ => Status::Off,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    Ready,
    LegacyRackBusy,
    RackUnobserved,
    Bypassed,
}

impl Route {
    /// The legacy rack has no public per-slot insertion point. Do not double
    /// process, reorder its effects, or assume it is quiet after a failed lock.
    pub(crate) fn select(
        stereo: bool,
        rack_observed: bool,
        legacy_active: bool,
        safety_bypass: bool,
    ) -> Self {
        if !stereo || safety_bypass {
            Self::Bypassed
        } else if !rack_observed {
            Self::RackUnobserved
        } else if legacy_active {
            Self::LegacyRackBusy
        } else {
            Self::Ready
        }
    }
}

pub(crate) struct MasterDelay {
    core: Prepared,
    prepared: Option<Receiver<Prepared>>,
    preparation_done: bool,
    mix: f32,
    feedback: f32,
    paused_once: bool,
    rate: u32,
}

impl MasterDelay {
    /// Stream setup creates one small mailbox, not the history buffer.
    /// A newly opened stream cannot receive the previous stream's state.
    pub(crate) fn for_stream(rate: u32) -> Self {
        let (tx, rx) = crossbeam_channel::bounded(1);
        *PREPARATION.lock() = Some((rate, tx));
        Self {
            core: None,
            prepared: Some(rx),
            preparation_done: false,
            mix: 0.0,
            feedback: 0.0,
            paused_once: false,
            rate,
        }
    }

    #[cfg(test)]
    fn new(rate: u32) -> Self {
        Self {
            core: SafetyDelay::new(rate, rate),
            prepared: None,
            preparation_done: true,
            mix: 0.0,
            feedback: 0.0,
            paused_once: false,
            rate,
        }
    }

    pub(crate) fn wants_route(&self) -> bool {
        REQUEST.load(Relaxed) & (1 << 48) != 0 || self.mix != 0.0 || self.paused_once
    }

    fn clear(&mut self) {
        if self.mix != 0.0 || self.feedback != 0.0 || self.paused_once {
            if let Some(c) = &mut self.core {
                c.clear();
            }
        }
        self.mix = 0.0;
        self.feedback = 0.0;
        self.paused_once = false;
    }

    pub(crate) fn apply(&mut self, route: Route, rate: u32, buf: &mut [f32]) {
        let bits = REQUEST.load(Relaxed);
        let p = Snapshot::unpack(bits);
        let status = self.process(p, bits != 0, route, rate, buf);
        // Avoid needless writes in steady state. There is one load per callback, not per sample.
        if STATUS.load(Relaxed) != status as u8 {
            STATUS.store(status as u8, Relaxed);
        }
    }

    fn process(
        &mut self,
        p: Snapshot,
        performance: bool,
        route: Route,
        rate: u32,
        buf: &mut [f32],
    ) -> Status {
        // A missed mixer lock cannot run the delay safely. Pause one period,
        // then fade in on the next safe period. Longer gaps discard the tail.
        if performance
            && p.active
            && p.mix_pct > 0
            && rate == self.rate
            && buf.len().is_multiple_of(2)
            && route == Route::RackUnobserved
            && !self.paused_once
            && self.mix > 0.0
        {
            self.paused_once = true;
            self.mix = 0.0;
            return Status::Bypassed;
        }
        if !performance
            || route != Route::Ready
            || rate != self.rate
            || !buf.len().is_multiple_of(2)
        {
            self.clear();
            return if !p.active {
                Status::Off
            } else if route == Route::LegacyRackBusy {
                Status::LegacyRackBusy
            } else {
                Status::Bypassed
            };
        }
        let target = if p.active {
            f32::from(p.mix_pct) / 100.0
        } else {
            0.0
        };
        if target == 0.0 && self.mix == 0.0 {
            self.clear();
            return if p.active {
                Status::Active
            } else {
                Status::Off
            };
        }
        self.paused_once = false;
        if !self.preparation_done {
            if let Some(rx) = &self.prepared {
                match rx.try_recv() {
                    Ok(core) => {
                        self.core = core;
                        self.preparation_done = true;
                    }
                    Err(TryRecvError::Empty) => return Status::Preparing,
                    Err(TryRecvError::Disconnected) => self.preparation_done = true,
                }
                // Keep the receiver in the stream; freeing the channel here is forbidden.
            }
        }
        let Some(c) = &mut self.core else {
            return Status::Unavailable;
        };
        if target > 0.0 {
            c.set_time(p.seconds);
        }
        let feedback_target = if target > 0.0 {
            f32::from(p.feedback_pct) / 100.0
        } else {
            0.0
        };
        let step = 1.0 / (rate as f32 * FADE_SECONDS).max(1.0);
        for pair in buf.chunks_exact_mut(2) {
            self.mix = move_to(self.mix, target, step);
            self.feedback = move_to(self.feedback, feedback_target, step);
            if self.mix == 0.0 && target == 0.0 {
                c.clear(); // Old tails must never reappear after a full bypass.
                self.feedback = 0.0;
                break;
            }
            let dry = [pair[0], pair[1]];
            let wet = c.process(dry, self.feedback);
            for i in 0..2 {
                let dry = if dry[i].is_finite() { dry[i] } else { 0.0 };
                pair[i] = dry + wet[i] * self.mix;
            }
        }
        if p.active {
            Status::Active
        } else {
            Status::Off
        }
    }
}

#[inline]
fn move_to(current: f32, target: f32, step: f32) -> f32 {
    let change = target - current;
    if change.abs() <= step {
        target
    } else {
        current + step.copysign(change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(active: bool, mix_pct: u8, feedback_pct: u8) -> Snapshot {
        Snapshot {
            active,
            seconds: 0.25,
            mix_pct,
            feedback_pct,
        }
    }

    #[test]
    fn defaults_are_dry_and_controls_have_one_exact_snapshot() {
        assert!(!Controls::default().snapshot(true, None).active);
        let c = Controls {
            enabled: true,
            timing: Timing::Half,
            mix_pct: 27,
            feedback_pct: 30,
            ..Default::default()
        };
        let got = Snapshot::unpack(c.snapshot(true, Some(120.0)).pack());
        assert!(got.active);
        assert_eq!((got.seconds, got.mix_pct, got.feedback_pct), (0.25, 27, 30));
        assert_eq!(c.snapshot(true, Some(f32::NAN)).seconds, 0.25);
        assert!(!c.snapshot(false, Some(120.)).active);
        assert_eq!(
            Controls {
                timing: Timing::Fixed,
                time_ms: 0,
                ..c
            }
            .snapshot(true, None)
            .seconds,
            0.010
        );
        assert_eq!(
            Controls {
                timing: Timing::Four,
                ..c
            }
            .snapshot(true, Some(1.0))
            .seconds,
            4.0
        );
    }

    #[test]
    fn dry_route_preserves_bits_and_blockers_leave_existing_chain_untouched() {
        let mut d = MasterDelay::new(48_000);
        let dry = [-0.0f32, 0.125, -2., f32::from_bits(0x7fc00012)];
        for (s, performance, route, rate) in [
            (p(false, 100, 90), true, Route::Ready, 48_000),
            (p(true, 0, 90), true, Route::Ready, 48_000),
            (p(true, 100, 90), true, Route::LegacyRackBusy, 48_000),
            (p(true, 100, 90), true, Route::Bypassed, 48_000),
            (p(true, 100, 90), false, Route::Ready, 48_000),
            (p(true, 100, 90), true, Route::Ready, 44_100),
        ] {
            let mut actual = dry;
            d.process(s, performance, route, rate, &mut actual);
            assert_eq!(actual.map(f32::to_bits), dry.map(f32::to_bits));
        }
        assert_eq!(
            Route::select(true, false, false, false),
            Route::RackUnobserved
        );
        assert_eq!(Route::select(false, true, false, false), Route::Bypassed);
        assert_eq!(Route::select(true, true, false, true), Route::Bypassed);
        assert_eq!(
            Route::select(true, true, true, false),
            Route::LegacyRackBusy
        );
        assert_eq!(Route::select(true, true, false, false), Route::Ready);
    }

    #[test]
    fn half_beat_timing_wet_depth_and_feedback_are_independent_at_two_rates() {
        for r in [44_100, 48_000] {
            let mut d = MasterDelay::new(r);
            let len = r as usize / 4;
            let start = r as usize / 10;
            let mut out = vec![0.; (start + len * 3) * 2];
            out[start * 2] = 0.5;
            out[start * 2 + 1] = -0.25;
            // Keep control initialisation and processing chunked as in the real callback.
            for b in out.chunks_mut(882) {
                d.process(p(true, 50, 40), true, Route::Ready, r, b);
            }
            let frame = |i: usize| &out[i * 2..i * 2 + 2];
            assert_eq!(frame(start), &[0.5, -0.25]);
            assert_eq!(frame(start + len - 1), &[0., 0.]);
            assert_eq!(frame(start + len), &[0.25, -0.125]);
            assert_eq!(frame(start + 2 * len), &[0.1, -0.05]);
        }
    }

    #[test]
    fn a_single_missed_rack_lock_preserves_the_tail_and_passes_dry() {
        let mut d = MasterDelay::new(48_000);
        let p = p(true, 50, 0);
        let mut input = vec![0.; 48_000];
        input[1000] = 0.5;
        d.process(p, true, Route::Ready, 48_000, &mut input[..2000]);
        let mut dry = [0.125; 16];
        d.process(p, true, Route::RackUnobserved, 48_000, &mut dry);
        assert_eq!(dry, [0.125; 16]);
        d.process(p, true, Route::Ready, 48_000, &mut input[2000..]);
        assert_eq!(input[25_000], 0.25);
    }

    #[test]
    fn disabling_during_single_period_pause_discards_zero_feedback_history() {
        let mut d = MasterDelay::new(48_000);
        let mut x = vec![0.; 48_000];
        x[1000] = 0.5;
        d.process(p(true, 50, 0), true, Route::Ready, 48_000, &mut x[..2000]);
        d.process(p(true, 50, 0), true, Route::RackUnobserved, 48_000, &mut []);
        d.process(p(false, 50, 0), true, Route::Ready, 48_000, &mut []);
        d.process(p(true, 50, 0), true, Route::Ready, 48_000, &mut x[2000..]);
        assert!(x[2000..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn bypass_and_stream_reconstruction_cannot_replay_old_history() {
        let mut d = MasterDelay::new(48_000);
        let mut x = [1.0; 600];
        d.process(p(true, 100, 90), true, Route::Ready, 48_000, &mut x);
        let mut silence = vec![0.; 48_000];
        d.process(
            p(true, 100, 90),
            true,
            Route::LegacyRackBusy,
            48_000,
            &mut silence[..8],
        );
        d.process(p(true, 100, 90), true, Route::Ready, 48_000, &mut silence);
        assert!(silence.iter().all(|x| *x == 0.));
        let mut bad_input = [f32::NAN, f32::INFINITY];
        d.process(p(true, 50, 90), true, Route::Ready, 48_000, &mut bad_input);
        assert_eq!(bad_input, [0.0, 0.0]);
        d = MasterDelay::new(96_000);
        d.process(p(true, 100, 90), true, Route::Ready, 96_000, &mut silence);
        assert!(silence.iter().all(|x| *x == 0.));

        let mut failed = MasterDelay::new(192_001);
        let mut dry = [0.125, -0.125];
        assert!(matches!(
            failed.process(p(true, 100, 90), true, Route::Ready, 192_001, &mut dry),
            Status::Unavailable
        ));
        assert_eq!(dry, [0.125, -0.125]);
    }

    #[test]
    fn no_callback_heap_traffic_when_bypassed_swept_or_disabled() {
        let mut d = MasterDelay::new(48_000);
        let mut buf = [0.125; 882];
        let (_, n) = crate::rt_guard::forbid_alloc(|| {
            for (i, route) in [
                Route::Ready,
                Route::Ready,
                Route::LegacyRackBusy,
                Route::Ready,
                Route::Ready,
            ]
            .into_iter()
            .enumerate()
            {
                let mut control = p(i < 4, 50, 70);
                control.seconds = 0.125 * (i + 1) as f32;
                d.process(control, true, route, 48_000, &mut buf);
            }
        });
        assert_eq!(n, 0);
    }
}
