//! Contain non-finite audio at effect bus boundaries without modifying any effect algorithm.
//!
//! Only the mixer callback processes buses. The interface may clear quarantine
//! after replacing damaged state under the existing rack mutex. No callback allocation,
//! log output or additional lock is needed.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// One atomic owns both the fault generation and its bypass bit. A separate
/// counter and boolean would let a reset erase a newer callback fault.
pub(crate) struct FxPanicLatch(AtomicU64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PanicEpoch(u64);

impl FxPanicLatch {
    const BYPASSED: u64 = 1;

    pub(crate) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    pub(crate) fn load(&self, ordering: Ordering) -> bool {
        self.0.load(ordering) & Self::BYPASSED != 0
    }

    pub(crate) fn record_fault(&self) {
        let mut seen = self.0.load(Ordering::Relaxed);
        loop {
            let next = seen.wrapping_add(2) | Self::BYPASSED;
            match self
                .0
                .compare_exchange_weak(seen, next, Ordering::Release, Ordering::Relaxed)
            {
                Ok(_) => return,
                Err(current) => seen = current,
            }
        }
    }

    pub(crate) fn pending(&self) -> Option<PanicEpoch> {
        let state = self.0.load(Ordering::Acquire);
        (state & Self::BYPASSED != 0).then_some(PanicEpoch(state))
    }

    /// Caller holds the rack lock; only a freshly prepared replacement should
    /// be supplied. Return the obsolete rack (or the unused replacement) so
    /// its destruction can happen after the lock is released.
    pub(crate) fn publish_rebuilt<T>(
        &self,
        epoch: PanicEpoch,
        rack: &mut Option<T>,
        fresh: T,
    ) -> (bool, Option<T>) {
        if self.pending() != Some(epoch) {
            return (false, Some(fresh));
        }
        let displaced = rack.replace(fresh);
        // Race with newly faulting native streams: if a new fault won, the new
        // rack may be installed but continues to be bypassed until retried.
        let cleared = self
            .0
            .compare_exchange(
                epoch.0,
                epoch.0 & !Self::BYPASSED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok();
        (cleared, displaced)
    }
}

pub(crate) static RACK_HEALTH: FxHealth = FxHealth::new();
/// Panics kept inside one effect bus (see `FxHealth::process_bus`).
pub(crate) static FX_PANICS: AtomicU64 = AtomicU64::new(0);

/// What the interface should do about an FX fault this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recovery {
    /// Nothing is faulted.
    Idle,
    /// A fault is settling; check again on a later frame.
    Wait,
    /// Rebuild the rack now. Report a successful rebuild with `AutoRecovery::rebuilt`.
    Rebuild,
    /// Too many faults in a short time: stop rebuilding and tell the DJ (once).
    GaveUp,
    /// Still given up; only a manual reset brings the effects back.
    Exhausted,
}

/// Bring the effects back on their own after a fault (a callback panic or a quarantined
/// bus) instead of leaving them bypassed for the rest of the set (#128, #227).
///
/// - Recovery installs freshly prepared bus state. A callback-wide panic
///   requires replacing the entire rack, including its scratch buffers.
/// - It waits `SETTLE` after a fault, so a burst of faults leads to one rebuild.
/// - After `LIMIT` rebuilds within `WINDOW` it gives up and stays bypassed until the DJ
///   resets the rack by hand: a persistent fault stays contained instead of toggling the
///   effects on and off.
#[derive(Default)]
pub(crate) struct AutoRecovery {
    fault_since: Option<Instant>,
    rebuilds: [Option<Instant>; AutoRecovery::LIMIT],
    gave_up: bool,
}

impl AutoRecovery {
    pub(crate) const SETTLE: Duration = Duration::from_secs(1);
    pub(crate) const WINDOW: Duration = Duration::from_secs(60);
    pub(crate) const LIMIT: usize = 3;

    pub(crate) fn poll(&mut self, faulted: bool, now: Instant) -> Recovery {
        if !faulted {
            self.fault_since = None;
            if self.gave_up {
                // Only a manual reset clears a fault while recovery has given up.
                self.gave_up = false;
                self.rebuilds = [None; Self::LIMIT];
            }
            return Recovery::Idle;
        }
        if self.gave_up {
            return Recovery::Exhausted;
        }
        let since = *self.fault_since.get_or_insert(now);
        if now.saturating_duration_since(since) < Self::SETTLE {
            return Recovery::Wait;
        }
        let recent = self
            .rebuilds
            .iter()
            .flatten()
            .filter(|at| now.saturating_duration_since(**at) < Self::WINDOW)
            .count();
        if recent >= Self::LIMIT {
            self.gave_up = true;
            return Recovery::GaveUp;
        }
        Recovery::Rebuild
    }

    /// A rebuild could not be prepared or published (no memory, the rack busy). It counts
    /// toward the limit and the next attempt waits `SETTLE` again, so a failing rebuild
    /// neither retries nor reports on every frame.
    pub(crate) fn failed(&mut self, now: Instant) {
        self.record(now);
        self.fault_since = Some(now);
    }

    /// A rebuild was published.
    pub(crate) fn rebuilt(&mut self, now: Instant) {
        self.fault_since = None;
        self.record(now);
    }

    fn record(&mut self, now: Instant) {
        // An empty slot first, otherwise the oldest rebuild.
        let slot = self
            .rebuilds
            .iter()
            .position(Option::is_none)
            .or_else(|| (0..Self::LIMIT).min_by_key(|&i| self.rebuilds[i]))
            .unwrap_or(0);
        self.rebuilds[slot] = Some(now);
    }
}

pub(crate) struct FxHealth {
    quarantined: AtomicU8,
    unreported: AtomicU8,
}

impl FxHealth {
    pub(crate) const fn new() -> Self {
        Self {
            quarantined: AtomicU8::new(0),
            unreported: AtomicU8::new(0),
        }
    }

    /// A bad effect result is silenced sample by sample in the failing block.
    /// Following blocks keep that bus dry until the interface replaces its state.
    /// Bad upstream samples are silenced, but do not by themselves blame the rack.
    /// A panic inside the bus's effects is kept here too: it quarantines only this bus,
    /// instead of unwinding through the mix and bypassing every effect (#128).
    /// Returns the number of non-finite input and output samples replaced.
    pub(crate) fn process_bus(
        &self,
        bus: usize,
        samples: &mut [f32],
        process: impl FnOnce(&mut [f32]),
    ) -> u64 {
        let input_faults = sanitize(samples);
        if bus >= u8::BITS as usize {
            return input_faults;
        }
        let bit = 1_u8 << bus;
        if self.quarantined.load(Ordering::Acquire) & bit != 0 {
            return input_faults;
        }
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process(&mut *samples)))
            .is_ok();
        if !ran {
            FX_PANICS.fetch_add(1, Ordering::Relaxed);
        }
        let effect_faults = sanitize(samples);
        if effect_faults != 0 || !ran {
            self.quarantined.fetch_or(bit, Ordering::Release);
            self.unreported.fetch_or(bit, Ordering::Release);
        }
        input_faults + effect_faults
    }

    /// Each newly quarantined bus is reported at most once per reset.
    pub(crate) fn take_new_faults(&self) -> u8 {
        self.unreported.swap(0, Ordering::AcqRel)
    }

    pub(crate) fn quarantined(&self) -> u8 {
        self.quarantined.load(Ordering::Acquire)
    }

    /// The caller holds the rack lock and has replaced precisely these buses.
    /// Leave any other bus's fault and its pending UI notification untouched.
    pub(crate) fn clear_repaired(&self, mask: u8) {
        self.unreported.fetch_and(!mask, Ordering::AcqRel);
        self.quarantined.fetch_and(!mask, Ordering::AcqRel);
    }

    // Caller has detached the old rack while holding the rack mutex. No bus can
    // be processing old effect history while these flags are cleared.
    pub(crate) fn clear_after_rack_detached(&self) {
        self.unreported.store(0, Ordering::Release);
        self.quarantined.store(0, Ordering::Release);
    }
}

#[inline]
pub(crate) fn sanitize(samples: &mut [f32]) -> u64 {
    let mut invalid = 0;
    for sample in samples {
        if !sample.is_finite() {
            *sample = 0.0;
            invalid += 1;
        } else if sample.is_subnormal() {
            // Depending on platform, denormals entering a feedback loop can
            // take a slow path. They are well below audible range and are not
            // evidence of a failed bus.
            *sample = sample.signum() * 0.0;
        }
    }
    invalid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_successful_fresh_rack_publication_clears_a_panic() {
        let latch = FxPanicLatch::new();
        assert!(latch.pending().is_none());
        latch.record_fault();
        let epoch = latch.pending().unwrap();
        let mut rack = Some(Vec::<f32>::new()); // missing scratch after unwinding
        assert!(latch.load(Ordering::Acquire));
        assert!(rack.as_ref().unwrap().is_empty()); // failed preparation didn't publish
        let (cleared, displaced) = latch.publish_rebuilt(epoch, &mut rack, vec![0.0; 4]);
        assert!(cleared);
        assert!(displaced.unwrap().is_empty());
        assert_eq!(rack, Some(vec![0.0; 4]));
        assert!(!latch.load(Ordering::Acquire));
        assert!(!latch.publish_rebuilt(epoch, &mut rack, vec![1.0; 4]).0);
        assert_eq!(rack, Some(vec![0.0; 4]), "reset permits are single use");
    }

    #[test]
    fn an_older_rebuild_cannot_clear_a_new_fault() {
        let latch = FxPanicLatch::new();
        latch.record_fault();
        let prior = latch.pending().unwrap();
        latch.record_fault();
        let current = latch.pending().unwrap();
        let mut rack = Some("old scratch");
        assert_eq!(
            latch.publish_rebuilt(prior, &mut rack, "first rebuild"),
            (false, Some("first rebuild"))
        );
        assert_eq!(rack, Some("old scratch"));
        assert_eq!(latch.pending().map(|epoch| epoch.0), Some(current.0));
        assert_eq!(
            latch.publish_rebuilt(current, &mut rack, "second rebuild"),
            (true, Some("old scratch"))
        );
        latch.record_fault();
        assert!(
            latch.pending().is_some(),
            "a subsequent panic still enables bypass"
        );
    }

    #[test]
    fn automatic_recovery_waits_rebuilds_and_gives_up_on_a_persistent_fault() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut auto = AutoRecovery::default();
        assert_eq!(auto.poll(false, at(0)), Recovery::Idle);
        // A fault settles for a second before the first rebuild.
        assert_eq!(auto.poll(true, at(0)), Recovery::Wait);
        assert_eq!(auto.poll(true, at(999)), Recovery::Wait);
        assert_eq!(auto.poll(true, at(1_000)), Recovery::Rebuild);
        // A rebuild that could not be published (rack busy) is retried, not counted.
        assert_eq!(auto.poll(true, at(1_016)), Recovery::Rebuild);
        auto.rebuilt(at(1_016));
        assert_eq!(auto.poll(false, at(1_032)), Recovery::Idle);
        // Two more faults within the minute are rebuilt too...
        for start in [5_000, 9_000] {
            assert_eq!(auto.poll(true, at(start)), Recovery::Wait);
            assert_eq!(auto.poll(true, at(start + 1_000)), Recovery::Rebuild);
            auto.rebuilt(at(start + 1_000));
            assert_eq!(auto.poll(false, at(start + 1_016)), Recovery::Idle);
        }
        // ...but a fourth gives up once, and then stays bypassed: no toggling.
        assert_eq!(auto.poll(true, at(12_000)), Recovery::Wait);
        assert_eq!(auto.poll(true, at(13_000)), Recovery::GaveUp);
        for ms in [13_016, 30_000, 200_000] {
            assert_eq!(auto.poll(true, at(ms)), Recovery::Exhausted);
        }
        // A manual reset clears the fault, and recovery is armed again.
        assert_eq!(auto.poll(false, at(200_016)), Recovery::Idle);
        assert_eq!(auto.poll(true, at(300_000)), Recovery::Wait);
        assert_eq!(auto.poll(true, at(301_000)), Recovery::Rebuild);
    }

    #[test]
    fn failed_rebuilds_wait_count_toward_the_limit_and_then_give_up() {
        // Review of #258: a rebuild that could not be prepared was retried, and toasted,
        // on every frame, and never counted toward the three-a-minute limit.
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut auto = AutoRecovery::default();
        assert_eq!(auto.poll(true, at(0)), Recovery::Wait);
        let mut attempts = Vec::new();
        for frame in 0..600u64 {
            let now = at(1_000 + frame * 16);
            match auto.poll(true, now) {
                Recovery::Rebuild => {
                    attempts.push(now);
                    auto.failed(now);
                }
                Recovery::GaveUp => break,
                Recovery::Wait | Recovery::Exhausted | Recovery::Idle => {}
            }
        }
        assert_eq!(
            attempts.len(),
            AutoRecovery::LIMIT,
            "{} attempts",
            attempts.len()
        );
        assert!(
            attempts
                .windows(2)
                .all(|w| w[1] - w[0] >= AutoRecovery::SETTLE),
            "attempts were not spaced by the settle time"
        );
        assert_eq!(auto.poll(true, at(20_000)), Recovery::Exhausted);
    }

    #[test]
    fn faults_spread_over_minutes_are_always_rebuilt() {
        let t0 = Instant::now();
        let mut auto = AutoRecovery::default();
        for n in 0..10u64 {
            let start = t0 + Duration::from_secs(n * 61);
            assert_eq!(auto.poll(true, start), Recovery::Wait);
            assert_eq!(
                auto.poll(true, start + AutoRecovery::SETTLE),
                Recovery::Rebuild,
                "fault {n}"
            );
            auto.rebuilt(start + AutoRecovery::SETTLE);
            assert_eq!(
                auto.poll(false, start + Duration::from_secs(2)),
                Recovery::Idle
            );
        }
    }

    #[test]
    fn a_panicking_effect_quarantines_only_its_bus() {
        // #128: a panic inside one bus's effects must not unwind through the mix, which
        // would silence every deck and bypass the whole rack.
        let health = FxHealth::new();
        let mut samples = [0.5f32, -0.5, 0.25, -0.25];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            health.process_bus(2, &mut samples, |s| {
                s[0] = f32::NAN;
                panic!("effect bug");
            })
        }));
        assert!(result.is_ok(), "an effect panic escaped its bus");
        assert!(samples.iter().all(|v| v.is_finite()));
        assert_eq!(health.quarantined(), 1 << 2);
        assert_eq!(health.take_new_faults(), 1 << 2);
        let mut other = [0.125f32];
        health.process_bus(3, &mut other, |s| s[0] *= 2.0);
        assert_eq!(other, [0.25], "other buses keep their effects");
    }

    #[test]
    fn subnormal_samples_do_not_enter_feedback_or_quarantine_the_bus() {
        let tiny = f32::from_bits(1);
        let mut samples = [tiny, -tiny, f32::MIN_POSITIVE, -0.0];
        let health = FxHealth::new();
        assert_eq!(
            health.process_bus(0, &mut samples, |out| {
                assert_eq!(out[0].to_bits(), 0);
                assert_eq!(out[1].to_bits(), (-0.0f32).to_bits());
                out[0] = tiny;
            }),
            0
        );
        assert_eq!(
            samples.map(f32::to_bits),
            [
                0,
                (-0.0f32).to_bits(),
                f32::MIN_POSITIVE.to_bits(),
                (-0.0f32).to_bits()
            ]
        );
        assert_eq!(health.quarantined(), 0);
    }

    #[test]
    fn dirty_input_is_cleaned_before_it_enters_the_rack_without_blame() {
        let health = FxHealth::new();
        let mut samples = [0.25, f32::NAN, -0.5, f32::INFINITY, f32::NEG_INFINITY, -0.0];
        let count = health.process_bus(0, &mut samples, |frames| {
            assert_eq!(frames, [0.25, 0.0, -0.5, 0.0, 0.0, -0.0]);
            assert!(frames[5].is_sign_negative());
        });
        assert_eq!(count, 3);
        assert_eq!(health.quarantined(), 0);
        assert_eq!(health.take_new_faults(), 0);
    }

    #[test]
    fn first_fault_cannot_poison_the_sum_and_only_its_bus_is_skipped() {
        let health = FxHealth::new();
        let mut channel_with_fault = [0.5, 0.5, 0.1, f32::INFINITY];
        let count = health.process_bus(1, &mut channel_with_fault, |frames| {
            frames[0] = f32::NAN;
            frames[2] = f32::NEG_INFINITY;
        });
        assert_eq!(count, 3);
        assert_eq!(channel_with_fault, [0.0, 0.5, 0.0, 0.0]);
        assert_eq!(health.quarantined(), 0b10);
        assert_eq!(health.take_new_faults(), 0b10);
        assert_eq!(health.take_new_faults(), 0);

        let mut clean_bus = [0.25, -0.25, 0.5, -0.5];
        health.process_bus(5, &mut clean_bus, |frames| {
            frames.iter_mut().for_each(|v| *v *= 2.0);
        });
        let mix: Vec<_> = channel_with_fault
            .iter()
            .zip(clean_bus)
            .map(|(a, b)| a + b)
            .collect();
        assert_eq!(mix, [0.5, 0.0, 1.0, -1.0]);

        let mut next = [-0.8, f32::NAN];
        let count = health.process_bus(1, &mut next, |_| panic!("poisoned history was used again"));
        assert_eq!(count, 1);
        assert_eq!(next, [-0.8, 0.0]);
        assert_eq!(health.take_new_faults(), 0);
    }

    #[test]
    fn replacing_the_rack_unmutes_effects_and_can_report_a_new_fault() {
        let health = FxHealth::new();
        let mut sample = [0.5];
        health.process_bus(4, &mut sample, |frames| frames[0] = f32::INFINITY);
        health.clear_after_rack_detached();
        assert_eq!(health.take_new_faults(), 0);
        assert_eq!(health.quarantined(), 0);
        sample[0] = 0.25;
        health.process_bus(4, &mut sample, |frames| frames[0] += 0.25);
        assert_eq!(sample, [0.5]);
        health.process_bus(4, &mut sample, |frames| frames[0] = f32::NAN);
        assert_eq!(health.take_new_faults(), 1 << 4);
    }
}
