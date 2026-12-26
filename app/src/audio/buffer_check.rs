//! The guided buffer check in Preferences → Audio (#296), and the Audio page's buffer advice.
//!
//! The check steps the output buffer down from the current size, through the sizes the device
//! accepts, while the DJ plays as usual. A step is clean when the output has no new driver
//! XRUNs, no callback over its time budget and a peak callback load under [`LOAD_LIMIT_PCT`].
//! The check stops at the first step that is not clean and recommends the smallest clean size
//! plus one step of margin.
//!
//! Everything here is pure: the Audio page (`ui_prefs::buffer_card`) reopens the output and
//! hands in readings, and nothing applies until the DJ presses Apply.

use std::time::{Duration, Instant};

/// How long each size is measured. Long enough for a mix with an FX sweep, a track load and
/// a phrase change at the DJ's busiest layout; short enough that five steps take about five
/// minutes.
pub(crate) const STEP_TIME: Duration = Duration::from_secs(60);

/// Left out after each reopen: a fresh stream's first callbacks run with cold caches, and a
/// device can report an XRUN while it starts. Neither says anything about the size.
pub(crate) const SETTLE_TIME: Duration = Duration::from_secs(2);

/// A step whose busiest callback used this much of its period, or more, is not clean.
///
/// The XRUN and over-budget counters only see periods that were already missed. The load is
/// Recordbox's own time in the callback; the rest of the period also has to absorb the
/// scheduler's wake-up delay (often a millisecond or more on a desktop kernel without
/// realtime priority), the driver's or sound server's own work in the same cycle, and a busier
/// moment than the practice run, such as a STEMS separation or a track decoding. Keeping 30 %
/// free (1.6 ms of a 256-frame period at 48 kHz) is the usual margin for a live audio
/// callback; above it, one late wake-up or page fault is enough to miss the deadline.
pub(crate) const LOAD_LIMIT_PCT: f32 = 70.0;

/// The buffer size a new Linux or macOS install starts at (#296, #297); Windows keeps the
/// device's own. Through PipeWire's ALSA plugin, "device default" leaves the period to the
/// graph's default quantum, usually 1024 frames (21 ms at 48 kHz); an explicit size becomes
/// the plugin's `node.latency`.
pub(crate) const NEW_INSTALL_FRAMES: u32 = 256;

/// The sizes the check and the advice use on an output that accepts `range` (None: it does
/// not say), smallest first: the Audio page slider's sizes.
pub(crate) fn accepted_sizes(range: Option<(u32, u32)>) -> Vec<u32> {
    crate::prefs_ext::SLIDER_BUFFERS
        .iter()
        .copied()
        .filter(|frames| range.is_none_or(|(lo, hi)| (lo..=hi).contains(frames)))
        .collect()
}

/// Driver XRUNs and over-budget callbacks since the output opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) xruns: u64,
    pub(crate) over_budget: u64,
}

/// One reading of the open output, taken by the Audio page about every frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reading {
    /// The fixed size the open output was asked for (None: the device's own).
    pub(crate) open_frames: Option<u32>,
    pub(crate) counters: Counters,
    /// The busiest callback since the previous reading, in percent of its period.
    pub(crate) peak_load_pct: f32,
    /// The size of the latest callback the output delivered (None: none yet).
    pub(crate) delivered: Option<u32>,
}

/// The output when the check starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Start {
    /// Preferences → Audio → Buffer size (0: the device's setting).
    pub(crate) setting: u32,
    /// The fixed size the open output was asked for (None: the device's own).
    pub(crate) open_frames: Option<u32>,
    /// The largest callback the open output has delivered.
    pub(crate) delivered: Option<u32>,
    /// The buffer sizes the device accepts, when it says.
    pub(crate) range: Option<(u32, u32)>,
}

/// Why the check cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CannotStart {
    /// The output leaves the size to the device and has not delivered a callback yet.
    NoOutput,
    /// The device accepts none of the slider's sizes.
    NoSizes,
}

/// What one step measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Step {
    pub(crate) frames: u32,
    pub(crate) xruns: u64,
    pub(crate) over_budget: u64,
    pub(crate) peak_load_pct: f32,
    /// How long it ran after settling (less than [`STEP_TIME`] when it stopped early).
    pub(crate) measured: Duration,
    /// The output did not open at this size.
    pub(crate) refused: bool,
    /// The largest callback the output delivered while the step was measured.
    pub(crate) delivered: Option<u32>,
}

impl Step {
    /// The output ran with larger callbacks than the step's size: the sound server or driver
    /// keeps its own period, so the size did not take effect. A step with driver XRUNs counts
    /// as those, since ALSA can hand over a larger block while it recovers from one.
    pub(crate) fn undelivered(&self) -> bool {
        self.xruns == 0
            && self
                .delivered
                .is_some_and(|delivered| delivered > self.frames)
    }

    pub(crate) fn clean(&self) -> bool {
        !self.refused
            && !self.undelivered()
            && self.xruns == 0
            && self.over_budget == 0
            && self.peak_load_pct < LOAD_LIMIT_PCT
    }
}

/// Why a check ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// The DJ pressed Cancel.
    Cancelled,
    /// The output changed under the check: another setting, another device, a lost output.
    OutputChanged,
    /// The window was minimised or stopped drawing frames, which the check needs to advance.
    WindowHidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Waiting for the Audio page to open the output at the step's size.
    Reopen,
    Settling {
        since: Instant,
    },
    Measuring {
        since: Instant,
        baseline: Counters,
    },
    Finished,
    Stopped(Stopped),
}

/// What the Audio page does after a reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Wait,
    /// Reopen the output at this size the way the slider does, then call
    /// [`BufferCheck::opened`]. Asked again until then (while a recording runs, for example).
    Open(u32),
    /// Reopen the output with the settings Preferences holds, then call
    /// [`BufferCheck::restored`]. Asked again until then.
    Restore,
}

/// The result of a finished check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Recommendation {
    /// The size to apply (0: the device's setting).
    pub(crate) frames: u32,
    /// The smallest size that stayed clean (None: not even the first step did).
    pub(crate) smallest_clean: Option<u32>,
}

/// A guided buffer check in progress or finished.
#[derive(Clone, Debug)]
pub(crate) struct BufferCheck {
    setting: u32,
    /// The steps' sizes, largest (the current size) first.
    sizes: Vec<u32>,
    accepted: Vec<u32>,
    index: usize,
    phase: Phase,
    peak: f32,
    /// The largest callback delivered while the current step was measured.
    delivered: Option<u32>,
    steps: Vec<Step>,
    /// The check has reopened the output, so it has to be put back at the end.
    reopened: bool,
    restore_pending: bool,
}

impl BufferCheck {
    /// Plans a check from the open output. The first step is the size it runs at now (for
    /// "device default", the smallest accepted size that holds its callbacks).
    pub(crate) fn plan(start: Start, now: Instant) -> Result<Self, CannotStart> {
        let accepted = accepted_sizes(start.range);
        let Some(&largest) = accepted.last() else {
            return Err(CannotStart::NoSizes);
        };
        let first = match start.open_frames {
            Some(frames) => frames,
            None => {
                let delivered = start.delivered.ok_or(CannotStart::NoOutput)?;
                accepted
                    .iter()
                    .copied()
                    .find(|frames| *frames >= delivered)
                    .unwrap_or(largest)
            }
        };
        let mut sizes = vec![first];
        sizes.extend(
            accepted
                .iter()
                .rev()
                .copied()
                .filter(|frames| *frames < first),
        );
        // The output already runs at a fixed first size: measure it as it is.
        let phase = if start.open_frames == Some(first) {
            Phase::Settling { since: now }
        } else {
            Phase::Reopen
        };
        Ok(Self {
            setting: start.setting,
            sizes,
            accepted,
            index: 0,
            phase,
            peak: 0.0,
            delivered: None,
            steps: Vec::new(),
            reopened: false,
            restore_pending: false,
        })
    }

    /// The steps' sizes, largest first.
    pub(crate) fn sizes(&self) -> &[u32] {
        &self.sizes
    }

    /// The steps measured so far.
    pub(crate) fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The size being measured, or about to be.
    pub(crate) fn current(&self) -> Option<u32> {
        if self.over() {
            None
        } else {
            self.sizes.get(self.index).copied()
        }
    }

    /// Time left in the current step (None while reopening or after the end).
    pub(crate) fn remaining(&self, now: Instant) -> Option<Duration> {
        match self.phase {
            Phase::Settling { since } => {
                Some((SETTLE_TIME + STEP_TIME).saturating_sub(now.saturating_duration_since(since)))
            }
            Phase::Measuring { since, .. } => {
                Some(STEP_TIME.saturating_sub(now.saturating_duration_since(since)))
            }
            _ => None,
        }
    }

    /// No more steps will run.
    pub(crate) fn over(&self) -> bool {
        matches!(self.phase, Phase::Finished | Phase::Stopped(_))
    }

    /// Why it ended early, if it did.
    pub(crate) fn stopped(&self) -> Option<Stopped> {
        match self.phase {
            Phase::Stopped(why) => Some(why),
            _ => None,
        }
    }

    /// The output still has to be put back as Preferences has it.
    pub(crate) fn restore_pending(&self) -> bool {
        self.restore_pending
    }

    /// Takes a reading (None: no output) and says what to do.
    pub(crate) fn tick(&mut self, now: Instant, reading: Option<Reading>) -> Action {
        let frames = self.sizes.get(self.index).copied().unwrap_or_default();
        match self.phase {
            Phase::Finished | Phase::Stopped(_) => {}
            Phase::Reopen => return Action::Open(frames),
            Phase::Settling { since } => match reading {
                Some(reading) if reading.open_frames == Some(frames) => {
                    if now.saturating_duration_since(since) >= SETTLE_TIME {
                        // The peak, counters and callbacks from settling stay out of the step.
                        self.peak = 0.0;
                        self.delivered = None;
                        self.phase = Phase::Measuring {
                            since: now,
                            baseline: reading.counters,
                        };
                    }
                }
                _ => self.interrupt(),
            },
            Phase::Measuring { since, baseline } => match reading {
                // Counters below the baseline mean the output reopened at the same size.
                Some(reading)
                    if reading.open_frames == Some(frames)
                        && reading.counters.xruns >= baseline.xruns
                        && reading.counters.over_budget >= baseline.over_budget =>
                {
                    self.peak = self.peak.max(reading.peak_load_pct);
                    // Larger callbacks than the step's size mean the sound server or driver
                    // kept its own period: the size did not take effect, so it is no result.
                    self.delivered = self.delivered.max(reading.delivered);
                    let step = Step {
                        frames,
                        xruns: reading.counters.xruns - baseline.xruns,
                        over_budget: reading.counters.over_budget - baseline.over_budget,
                        peak_load_pct: self.peak,
                        measured: now.saturating_duration_since(since).min(STEP_TIME),
                        refused: false,
                        delivered: self.delivered,
                    };
                    if !step.clean() {
                        // The first sign of trouble decides; no need to wait out the minute.
                        self.steps.push(step);
                        self.finish();
                    } else if step.measured >= STEP_TIME {
                        self.steps.push(step);
                        self.index += 1;
                        match self.sizes.get(self.index) {
                            Some(&next) => {
                                self.phase = Phase::Reopen;
                                return Action::Open(next);
                            }
                            None => self.finish(),
                        }
                    }
                }
                _ => self.interrupt(),
            },
        }
        if self.restore_pending {
            Action::Restore
        } else {
            Action::Wait
        }
    }

    /// The Audio page reopened the output for [`Action::Open`]; `accepted` is false when the
    /// device refused the size or opened at another one.
    pub(crate) fn opened(&mut self, now: Instant, accepted: bool) {
        if self.phase != Phase::Reopen {
            return;
        }
        self.reopened = true;
        if accepted {
            self.phase = Phase::Settling { since: now };
            return;
        }
        let frames = self.sizes.get(self.index).copied().unwrap_or_default();
        self.steps.push(Step {
            frames,
            xruns: 0,
            over_budget: 0,
            peak_load_pct: 0.0,
            measured: Duration::ZERO,
            refused: true,
            delivered: None,
        });
        self.finish();
    }

    /// The Audio page put the output back for [`Action::Restore`].
    pub(crate) fn restored(&mut self) {
        self.restore_pending = false;
    }

    /// The DJ pressed Cancel: the steps so far stay, the output goes back.
    pub(crate) fn cancel(&mut self) {
        if !self.over() {
            self.phase = Phase::Stopped(Stopped::Cancelled);
            self.restore_pending = self.reopened;
        }
    }

    /// The window was minimised or stopped drawing frames: stop, and put the output back.
    pub(crate) fn window_hidden(&mut self) {
        if !self.over() {
            self.phase = Phase::Stopped(Stopped::WindowHidden);
            self.restore_pending = self.reopened;
        }
    }

    /// The output changed under the check (another setting or device, a lost output): stop
    /// without reopening anything, so the new choice stays.
    pub(crate) fn interrupt(&mut self) {
        if !self.over() {
            self.phase = Phase::Stopped(Stopped::OutputChanged);
        }
        self.restore_pending = false;
    }

    fn finish(&mut self) {
        self.phase = Phase::Finished;
        self.restore_pending = self.reopened;
    }

    /// What to apply, once the check finished.
    pub(crate) fn recommendation(&self) -> Option<Recommendation> {
        if self.phase != Phase::Finished {
            return None;
        }
        let smallest_clean = self
            .steps
            .iter()
            .take_while(|step| step.clean())
            .last()
            .map(|step| step.frames);
        let frames = match smallest_clean {
            // Not even the first step: the setting stays as it is.
            None => self.setting,
            Some(smallest) => self
                .accepted
                .iter()
                .copied()
                .find(|frames| *frames > smallest)
                .unwrap_or(smallest),
        };
        Some(Recommendation {
            frames,
            smallest_clean,
        })
    }
}

/// The ALSA PCMs that reach the card through a sound server (PipeWire, PulseAudio) or ALSA's
/// own shared mixer, which pick a large period themselves when the size is left to them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const SHARED_PCMS: [&str; 4] = ["default", "pipewire", "pulse", "sysdefault"];

/// Whether the ALSA output `pcm` goes through a sound server: one of [`SHARED_PCMS`] (with or
/// without a `:CARD=…` argument), or any PCM inspected as an ioplug (`ioplug`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn through_sound_server(pcm: &str, ioplug: Option<bool>) -> bool {
    let base = pcm.split(':').next().unwrap_or(pcm);
    SHARED_PCMS.contains(&base) || ioplug == Some(true)
}

/// The sound-server hint under Buffer size, in one sentence.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn sound_server_hint(delivered: Option<u32>, rate: u32) -> String {
    let here = match delivered {
        Some(frames) if rate > 0 => format!(
            ", here {frames} frames ({:.1} ms),",
            1000.0 * f64::from(frames) / f64::from(rate)
        ),
        _ => String::new(),
    };
    format!(
        "This output goes through the sound server, which picks its own, often large buffer{here} while Recordbox \
         leaves the size to the device; {NEW_INSTALL_FRAMES} frames reacts sooner and suits most computers."
    )
}

/// One size up from what the output runs at, after it has seen driver XRUNs: the next
/// accepted size above its fixed size, or above its delivered callbacks for "device default".
/// None without XRUNs, without a known size, or at the largest size.
pub(crate) fn one_size_up(
    xruns: u64,
    open_frames: Option<u32>,
    delivered: Option<u32>,
    range: Option<(u32, u32)>,
) -> Option<u32> {
    if xruns == 0 {
        return None;
    }
    let running = open_frames.or(delivered)?;
    accepted_sizes(range)
        .into_iter()
        .find(|frames| *frames > running)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn start(
        setting: u32,
        open_frames: Option<u32>,
        delivered: Option<u32>,
        range: Option<(u32, u32)>,
    ) -> Start {
        Start {
            setting,
            open_frames,
            delivered,
            range,
        }
    }

    fn fixed(frames: u32) -> Start {
        start(frames, Some(frames), Some(frames), None)
    }

    /// A reading of an output open at `frames`, with these totals since it opened.
    fn at(frames: u32, xruns: u64, over_budget: u64, peak: f32) -> Option<Reading> {
        Some(Reading {
            open_frames: Some(frames),
            counters: Counters { xruns, over_budget },
            peak_load_pct: peak,
            delivered: Some(frames),
        })
    }

    /// Settles and then measures the current step for `secs` seconds, one reading a second,
    /// with `load` as each second's peak; `trouble` (seconds into the measurement, totals)
    /// raises the counters from then on. Returns the last action.
    fn measure(
        check: &mut BufferCheck,
        now: &mut Instant,
        secs: u64,
        load: f32,
        trouble: Option<(u64, Counters)>,
    ) -> Action {
        let frames = check.current().expect("a step to measure");
        // A startup XRUN and a slow first callback while settling are not held against it.
        assert_eq!(check.tick(*now, at(frames, 1, 1, 150.0)), Action::Wait);
        *now += SETTLE_TIME;
        assert_eq!(check.tick(*now, at(frames, 1, 1, 20.0)), Action::Wait);
        let mut action = Action::Wait;
        for s in 1..=secs {
            *now += S;
            let counters = match trouble {
                Some((from, extra)) if s >= from => Counters {
                    xruns: 1 + extra.xruns,
                    over_budget: 1 + extra.over_budget,
                },
                _ => Counters {
                    xruns: 1,
                    over_budget: 1,
                },
            };
            action = check.tick(
                *now,
                Some(Reading {
                    open_frames: Some(frames),
                    counters,
                    peak_load_pct: load,
                    delivered: Some(frames),
                }),
            );
            if action != Action::Wait || check.over() {
                break;
            }
        }
        action
    }

    /// Reopens as asked: the output opened at `frames`.
    fn open(check: &mut BufferCheck, now: Instant, action: Action) -> u32 {
        let Action::Open(frames) = action else {
            panic!("expected a reopen, got {action:?}")
        };
        check.opened(now, true);
        frames
    }

    #[test]
    fn the_check_takes_its_own_peak_and_leaves_the_output_peak_alone() {
        use std::sync::atomic::Ordering::Relaxed;
        let timing = super::super::CallbackTiming::default();
        let take = || f32::from_bits(timing.window_peak.swap(0, Relaxed));
        // 8 ms of a 10 ms period (480 frames at 48 kHz), then 2 ms.
        timing.record(Duration::from_millis(8), 480, 48_000, None);
        assert_eq!(take(), 80.0);
        assert_eq!(take(), 0.0, "taken");
        timing.record(Duration::from_millis(2), 480, 48_000, None);
        assert_eq!(take(), 20.0);
        // The Performance header's "peak since the output opened" is untouched.
        assert_eq!(f32::from_bits(timing.peak.load(Relaxed)), 80.0);
    }

    #[test]
    fn sizes_follow_the_slider_within_the_device_range() {
        assert_eq!(accepted_sizes(None), vec![64, 128, 256, 512, 1024, 2048]);
        assert_eq!(accepted_sizes(Some((128, 1024))), vec![128, 256, 512, 1024]);
        assert_eq!(accepted_sizes(Some((100, 300))), vec![128, 256]);
        assert!(accepted_sizes(Some((4096, 8192))).is_empty());
    }

    #[test]
    fn a_clean_run_steps_down_to_the_smallest_size_and_adds_one_step_of_margin() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        assert_eq!(check.sizes(), &[512, 256, 128, 64]);
        // The current size runs already: no reopen for the first step.
        assert_eq!(check.current(), Some(512));
        let mut action = measure(&mut check, &mut now, 60, 30.0, None);
        for expected in [256, 128, 64] {
            assert_eq!(open(&mut check, now, action), expected);
            assert_eq!(check.current(), Some(expected));
            action = measure(&mut check, &mut now, 60, 30.0, None);
        }
        assert!(check.over());
        assert_eq!(check.stopped(), None);
        assert_eq!(check.steps().len(), 4);
        assert!(check.steps().iter().all(Step::clean));
        assert!(check
            .steps()
            .iter()
            .all(|s| s.measured == STEP_TIME && s.xruns == 0 && s.over_budget == 0));
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 128,
                smallest_clean: Some(64)
            })
        );
        // The output runs at 64 frames: it goes back to 512 until the DJ applies.
        assert_eq!(action, Action::Restore);
        assert!(check.restore_pending());
        assert_eq!(
            check.tick(now, at(64, 0, 0, 10.0)),
            Action::Restore,
            "asked again until done"
        );
        check.restored();
        assert!(!check.restore_pending());
        assert_eq!(check.tick(now, at(512, 0, 0, 10.0)), Action::Wait);
    }

    #[test]
    fn an_xrun_in_the_first_step_keeps_the_current_size_without_reopening() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(256), now).unwrap();
        let action = measure(
            &mut check,
            &mut now,
            60,
            30.0,
            Some((
                20,
                Counters {
                    xruns: 1,
                    over_budget: 0,
                },
            )),
        );
        assert!(check.over());
        assert_eq!(
            action,
            Action::Wait,
            "nothing was reopened, so nothing to put back"
        );
        assert!(!check.restore_pending());
        let [step] = check.steps() else {
            panic!("{:?}", check.steps())
        };
        assert_eq!((step.frames, step.xruns, step.over_budget), (256, 1, 0));
        assert!(!step.clean());
        assert_eq!(
            step.measured,
            20 * S,
            "it stops at the first XRUN, not after the full minute"
        );
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 256,
                smallest_clean: None
            })
        );
        assert_eq!(check.tick(now + 120 * S, at(256, 9, 9, 99.0)), Action::Wait);
    }

    #[test]
    fn an_over_budget_callback_ends_the_check_at_that_step() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(1024), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 40.0, None);
        assert_eq!(open(&mut check, now, action), 512);
        let action = measure(
            &mut check,
            &mut now,
            60,
            40.0,
            Some((
                5,
                Counters {
                    xruns: 0,
                    over_budget: 2,
                },
            )),
        );
        assert_eq!(action, Action::Restore);
        assert_eq!(
            check.steps().iter().map(Step::clean).collect::<Vec<_>>(),
            vec![true, false]
        );
        assert_eq!(check.steps()[1].over_budget, 2);
        // 1024 was the smallest clean size; one step of margin above it is 2048.
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 2048,
                smallest_clean: Some(1024)
            })
        );
    }

    #[test]
    fn the_load_threshold_is_exclusive_at_seventy_percent() {
        let clean = Step {
            frames: 256,
            xruns: 0,
            over_budget: 0,
            peak_load_pct: 69.9,
            measured: STEP_TIME,
            refused: false,
            delivered: Some(256),
        };
        assert!(clean.clean());
        assert!(!Step {
            peak_load_pct: LOAD_LIMIT_PCT,
            ..clean
        }
        .clean());
        assert!(!Step { xruns: 1, ..clean }.clean());
        assert!(!Step {
            over_budget: 1,
            ..clean
        }
        .clean());
        assert!(!Step {
            refused: true,
            ..clean
        }
        .clean());

        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 69.0, None);
        assert_eq!(open(&mut check, now, action), 256);
        // One busy second at 75 % is enough, with no XRUN and nothing over budget.
        assert_eq!(check.tick(now, at(256, 0, 0, 99.0)), Action::Wait);
        now += SETTLE_TIME;
        assert_eq!(check.tick(now, at(256, 0, 0, 10.0)), Action::Wait);
        now += S;
        assert_eq!(check.tick(now, at(256, 0, 0, 40.0)), Action::Wait);
        now += S;
        assert_eq!(check.tick(now, at(256, 0, 0, 75.0)), Action::Restore);
        let last = check.steps().last().unwrap();
        assert_eq!(
            (last.frames, last.peak_load_pct, last.measured),
            (256, 75.0, 2 * S)
        );
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 1024,
                smallest_clean: Some(512)
            })
        );
    }

    #[test]
    fn cancel_keeps_the_steps_so_far_and_puts_the_output_back() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(open(&mut check, now, action), 256);
        measure(&mut check, &mut now, 30, 30.0, None);
        assert_eq!(check.remaining(now), Some(30 * S));
        check.cancel();
        assert!(check.over());
        assert_eq!(check.stopped(), Some(Stopped::Cancelled));
        assert_eq!(
            check.recommendation(),
            None,
            "a cancelled check applies nothing"
        );
        assert_eq!(check.steps().len(), 1, "the unfinished step is left out");
        assert_eq!(check.tick(now, at(256, 0, 0, 30.0)), Action::Restore);
        check.restored();
        assert_eq!(check.tick(now, at(512, 0, 0, 30.0)), Action::Wait);
        check.cancel();
        assert_eq!(check.stopped(), Some(Stopped::Cancelled));
        assert!(!check.restore_pending(), "a second Cancel does nothing");
    }

    #[test]
    fn cancel_before_anything_reopened_has_nothing_to_put_back() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        measure(&mut check, &mut now, 10, 30.0, None);
        check.cancel();
        assert!(!check.restore_pending());
        assert_eq!(check.tick(now, at(512, 0, 0, 30.0)), Action::Wait);
    }

    #[test]
    fn a_reopen_waits_and_its_clock_does_not_run_until_the_page_can_reopen() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(action, Action::Open(256));
        // A recording started: the page does not reopen, and is asked again.
        for _ in 0..5 {
            now += 60 * S;
            assert_eq!(check.tick(now, at(512, 0, 0, 30.0)), Action::Open(256));
            assert_eq!(check.remaining(now), None);
        }
        check.opened(now, true);
        assert_eq!(check.remaining(now), Some(STEP_TIME + SETTLE_TIME));
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(action, Action::Open(128));
        assert_eq!(check.steps().len(), 2);
    }

    #[test]
    fn the_device_range_limits_the_steps_and_the_margin() {
        let range = Some((128, 1024));
        let now = Instant::now();
        let check = BufferCheck::plan(start(1024, Some(1024), Some(1024), range), now).unwrap();
        assert_eq!(check.sizes(), &[1024, 512, 256, 128]);

        // The margin never goes past what the device accepts.
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(start(1024, Some(1024), Some(1024), range), now).unwrap();
        measure(&mut check, &mut now, 60, 90.0, None);
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 1024,
                smallest_clean: None
            })
        );
        let mut check = BufferCheck::plan(start(1024, Some(1024), Some(1024), range), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 10.0, None);
        open(&mut check, now, action);
        measure(&mut check, &mut now, 60, 90.0, None);
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 1024,
                smallest_clean: Some(1024)
            })
        );

        let mut check = BufferCheck::plan(start(256, Some(256), Some(256), range), now).unwrap();
        assert_eq!(check.sizes(), &[256, 128]);
        let action = measure(&mut check, &mut now, 60, 10.0, None);
        open(&mut check, now, action);
        measure(&mut check, &mut now, 60, 10.0, None);
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 256,
                smallest_clean: Some(128)
            })
        );

        assert_eq!(
            BufferCheck::plan(start(512, None, Some(512), Some((4096, 8192))), now).err(),
            Some(CannotStart::NoSizes)
        );
    }

    #[test]
    fn a_refused_size_ends_the_check_with_the_steps_before_it() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(256), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(action, Action::Open(128));
        check.opened(now, false);
        assert!(check.over());
        let last = check.steps().last().unwrap();
        assert!(last.refused && !last.clean());
        assert_eq!(last.frames, 128);
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 512,
                smallest_clean: Some(256)
            })
        );
        assert_eq!(
            check.tick(now, at(256, 0, 0, 10.0)),
            Action::Restore,
            "the refusal may have left another size"
        );
    }

    #[test]
    fn already_at_sixty_four_frames_the_check_verifies_that_size_alone() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(64), now).unwrap();
        assert_eq!(check.sizes(), &[64]);
        assert_eq!(measure(&mut check, &mut now, 60, 30.0, None), Action::Wait);
        assert!(check.over());
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 128,
                smallest_clean: Some(64)
            })
        );

        let mut check = BufferCheck::plan(fixed(64), now).unwrap();
        measure(&mut check, &mut now, 60, 80.0, None);
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 64,
                smallest_clean: None
            })
        );

        // The same at the smallest size a device accepts.
        let check =
            BufferCheck::plan(start(128, Some(128), Some(128), Some((128, 2048))), now).unwrap();
        assert_eq!(check.sizes(), &[128]);
    }

    #[test]
    fn device_default_starts_at_the_size_that_holds_its_callbacks() {
        let mut now = Instant::now();
        // PipeWire's default quantum: the first step asks for 1024 explicitly.
        let mut check = BufferCheck::plan(start(0, None, Some(1024), None), now).unwrap();
        assert_eq!(check.sizes(), &[1024, 512, 256, 128, 64]);
        assert_eq!(check.current(), Some(1024));
        let device_default = Reading {
            open_frames: None,
            counters: Counters::default(),
            peak_load_pct: 5.0,
            delivered: Some(1024),
        };
        assert_eq!(check.tick(now, Some(device_default)), Action::Open(1024));
        check.opened(now, true);
        measure(&mut check, &mut now, 60, 90.0, None);
        // Not even the first step was clean: the device's own setting stays.
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 0,
                smallest_clean: None
            })
        );
        assert!(check.restore_pending());

        // WASAPI shared mode delivers 480-frame blocks: the first step is 512.
        let check = BufferCheck::plan(start(0, None, Some(480), None), now).unwrap();
        assert_eq!(check.sizes(), &[512, 256, 128, 64]);
        // Larger than any slider size: the largest accepted one.
        let check = BufferCheck::plan(start(0, None, Some(8192), Some((64, 1024))), now).unwrap();
        assert_eq!(check.sizes(), &[1024, 512, 256, 128, 64]);
        // A saved size outside the device's range opened at the device's own size.
        let check = BufferCheck::plan(start(32, None, Some(256), None), now).unwrap();
        assert_eq!(check.sizes(), &[256, 128, 64]);
        // Nothing delivered yet: the size is unknown.
        assert_eq!(
            BufferCheck::plan(start(0, None, None, None), now).err(),
            Some(CannotStart::NoOutput)
        );
        // A fixed size larger than the slider's starts there.
        let check = BufferCheck::plan(start(4096, Some(4096), Some(4096), None), now).unwrap();
        assert_eq!(check.sizes(), &[4096, 2048, 1024, 512, 256, 128, 64]);
    }

    #[test]
    fn a_changed_or_lost_output_stops_the_check_without_reopening() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        open(&mut check, now, action);
        measure(&mut check, &mut now, 10, 30.0, None);
        // Recovery reopened the output at another size.
        assert_eq!(check.tick(now, at(1024, 0, 0, 30.0)), Action::Wait);
        assert_eq!(check.stopped(), Some(Stopped::OutputChanged));
        assert!(!check.restore_pending());
        assert_eq!(check.recommendation(), None);

        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        measure(&mut check, &mut now, 10, 30.0, None);
        assert_eq!(check.tick(now, None), Action::Wait);
        assert_eq!(check.stopped(), Some(Stopped::OutputChanged));

        // Counters that went back mean the output reopened at the same size.
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        measure(&mut check, &mut now, 10, 30.0, None);
        assert_eq!(check.tick(now, at(512, 0, 0, 30.0)), Action::Wait);
        assert_eq!(check.stopped(), Some(Stopped::OutputChanged));

        // The page saw another setting chosen.
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        open(&mut check, now, action);
        check.interrupt();
        assert_eq!(check.stopped(), Some(Stopped::OutputChanged));
        assert!(!check.restore_pending(), "the DJ's new choice stays");
        assert_eq!(check.tick(now, at(256, 0, 0, 30.0)), Action::Wait);
    }

    #[test]
    fn remaining_time_counts_the_settling_and_the_step() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(256), now).unwrap();
        assert_eq!(check.remaining(now), Some(STEP_TIME + SETTLE_TIME));
        measure(&mut check, &mut now, 15, 10.0, None);
        assert_eq!(check.remaining(now), Some(45 * S));
        // A late frame never shows a negative time.
        assert_eq!(check.remaining(now + 10 * STEP_TIME), Some(Duration::ZERO));
    }

    #[test]
    fn sound_server_outputs_are_recognised_by_name_or_ioplug() {
        for pcm in [
            "default",
            "pipewire",
            "pulse",
            "sysdefault",
            "sysdefault:CARD=PCH",
            "default:CARD=Generic",
        ] {
            assert!(through_sound_server(pcm, None), "{pcm}");
            assert!(through_sound_server(pcm, Some(false)), "{pcm}");
        }
        for pcm in [
            "hw:CARD=PCH,DEV=0",
            "plughw:CARD=USB,DEV=0",
            "front:CARD=PCH,DEV=0",
            "null",
            "defaults",
            "pipewire2",
        ] {
            assert!(!through_sound_server(pcm, None), "{pcm}");
            assert!(!through_sound_server(pcm, Some(false)), "{pcm}");
        }
        // Another ioplug, such as a JACK or a custom PipeWire PCM.
        assert!(through_sound_server("jack", Some(true)));
        assert!(through_sound_server("my_pipewire_sink", Some(true)));
    }

    #[test]
    fn the_hint_is_one_plain_sentence_with_the_delivered_size() {
        let hint = sound_server_hint(Some(1024), 48_000);
        assert!(hint.contains("1024 frames (21.3 ms)"), "{hint}");
        assert!(hint.contains("256"), "{hint}");
        assert_eq!(hint.matches(". ").count(), 0, "{hint}");
        assert!(hint.ends_with('.'));
        let unknown = sound_server_hint(None, 48_000);
        assert!(!unknown.contains("ms)"), "{unknown}");
        assert!(unknown.ends_with('.'));
    }

    #[test]
    fn xruns_suggest_one_size_up() {
        assert_eq!(one_size_up(0, Some(256), Some(256), None), None);
        assert_eq!(one_size_up(3, Some(256), Some(256), None), Some(512));
        assert_eq!(one_size_up(1, Some(64), Some(64), None), Some(128));
        // Device default: above what it delivers.
        assert_eq!(one_size_up(2, None, Some(1024), None), Some(2048));
        assert_eq!(one_size_up(2, None, Some(480), None), Some(512));
        assert_eq!(one_size_up(2, None, None, None), None);
        // At the top of the slider or of the device's range there is nothing larger to offer.
        assert_eq!(one_size_up(5, Some(2048), Some(2048), None), None);
        assert_eq!(one_size_up(5, Some(512), Some(512), Some((64, 512))), None);
        assert_eq!(
            one_size_up(5, Some(100), Some(100), Some((64, 512))),
            Some(128)
        );
    }

    #[test]
    fn new_linux_and_macos_installs_start_at_256_frames_and_saved_preferences_keep_theirs() {
        let fresh = crate::app::Prefs::default();
        let expected = if cfg!(any(target_os = "linux", target_os = "macos")) {
            256
        } else {
            0
        };
        assert_eq!(fresh.audio_buffer, expected);
        assert_eq!(NEW_INSTALL_FRAMES, 256);
        // An explicit "device default" saved by an older version stays.
        let old: crate::app::Prefs =
            serde_json::from_str(r#"{"audio_buffer":0,"audio_rate":0}"#).unwrap();
        assert_eq!(old.audio_buffer, 0);
        // So does a size chosen earlier.
        let chosen: crate::app::Prefs = serde_json::from_str(r#"{"audio_buffer":512}"#).unwrap();
        assert_eq!(chosen.audio_buffer, 512);
        // Preferences saved before Buffer size existed ran at the device's own size: they keep it.
        let older: crate::app::Prefs = serde_json::from_str(r#"{"key_alnum":true}"#).unwrap();
        assert_eq!(older.audio_buffer, 0);
        // A round trip keeps each.
        for prefs in [fresh, old, chosen, older] {
            let again: crate::app::Prefs =
                serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
            assert_eq!(again.audio_buffer, prefs.audio_buffer);
        }
    }

    /// A clean reading at the step's size whose latest callback had `delivered` frames.
    fn delivering(frames: u32, delivered: u32) -> Option<Reading> {
        Some(Reading {
            open_frames: Some(frames),
            counters: Counters::default(),
            peak_load_pct: 20.0,
            delivered: Some(delivered),
        })
    }

    /// Settles the current step, then gives one measured reading with `delivered` frames.
    fn settle_then(check: &mut BufferCheck, now: &mut Instant, delivered: u32) -> Action {
        let frames = check.current().expect("a step to measure");
        assert_eq!(
            check.tick(*now, delivering(frames, delivered)),
            Action::Wait
        );
        *now += SETTLE_TIME;
        assert_eq!(
            check.tick(*now, delivering(frames, delivered)),
            Action::Wait
        );
        *now += S;
        check.tick(*now, delivering(frames, delivered))
    }

    #[test]
    fn a_size_the_output_does_not_deliver_ends_the_check_and_is_not_recommended() {
        // PipeWire with clock.force-quantum=1024 opens every size but keeps 1024-frame
        // callbacks: 256 frames never takes effect.
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(open(&mut check, now, action), 256);
        assert_eq!(settle_then(&mut check, &mut now, 1024), Action::Restore);
        assert!(check.over());
        let last = *check.steps().last().unwrap();
        assert_eq!((last.frames, last.delivered), (256, Some(1024)));
        assert!(last.undelivered() && !last.clean());
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 1024,
                smallest_clean: Some(512)
            }),
            "only delivered sizes count"
        );
    }

    #[test]
    fn callbacks_up_to_the_size_count_as_delivered() {
        // Standard shared WASAPI: 480-frame engine blocks hold a 512-frame request but not a
        // 256-frame one.
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let mut action = settle_then(&mut check, &mut now, 480);
        for _ in 1..60 {
            now += S;
            action = check.tick(now, delivering(512, 480));
        }
        assert_eq!(action, Action::Open(256));
        assert!(check.steps()[0].clean());
        assert_eq!(check.steps()[0].delivered, Some(480));
        check.opened(now, true);
        assert_eq!(settle_then(&mut check, &mut now, 480), Action::Restore);
        assert!(check.steps()[1].undelivered());
        assert_eq!(check.recommendation().unwrap().smallest_clean, Some(512));
    }

    #[test]
    fn an_output_held_at_a_larger_period_keeps_the_setting() {
        // The first size is not delivered either: nothing smaller can be measured.
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(256), now).unwrap();
        assert_eq!(settle_then(&mut check, &mut now, 1024), Action::Wait);
        assert!(check.over());
        assert!(check.steps()[0].undelivered());
        assert_eq!(
            check.recommendation(),
            Some(Recommendation {
                frames: 256,
                smallest_clean: None
            })
        );
        assert!(!check.restore_pending(), "nothing was reopened");
    }

    #[test]
    fn hiding_the_window_cancels_the_check_and_puts_the_starting_size_back() {
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        let action = measure(&mut check, &mut now, 60, 30.0, None);
        assert_eq!(open(&mut check, now, action), 256);
        check.window_hidden();
        assert_eq!(check.stopped(), Some(Stopped::WindowHidden));
        assert!(check.restore_pending());
        assert_eq!(check.recommendation(), None);
        assert_eq!(check.tick(now, at(256, 0, 0, 10.0)), Action::Restore);
        check.restored();
        // Before anything reopened there is nothing to put back.
        let mut check = BufferCheck::plan(fixed(512), now).unwrap();
        check.window_hidden();
        assert_eq!(check.stopped(), Some(Stopped::WindowHidden));
        assert!(!check.restore_pending());
    }
}
