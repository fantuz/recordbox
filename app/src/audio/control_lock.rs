//! Watch UI and controller critical sections in debug builds (#60). The audio
//! callback has its own bounded lock and must never run this diagnostic.

use super::{Mutex, PlayState};

#[inline]
#[cfg_attr(debug_assertions, track_caller)]
pub(crate) fn lock_for_control(
    deck: &Mutex<PlayState>,
) -> impl std::ops::DerefMut<Target = PlayState> + '_ {
    let state = deck.lock();
    #[cfg(debug_assertions)]
    let state = debug::Guard::new(state);
    state
}

#[cfg(debug_assertions)]
mod debug {
    use super::PlayState;
    use parking_lot::MutexGuard;
    use std::ops::{Deref, DerefMut};
    use std::panic::Location;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::{Duration, Instant};

    pub(super) struct Guard<'a> {
        // Fields drop in declaration order. Unlock before checking elapsed
        // time, formatting a warning or touching the logging channel.
        state: MutexGuard<'a, PlayState>,
        _timer: Timer,
    }

    impl<'a> Guard<'a> {
        #[track_caller]
        pub(super) fn new(state: MutexGuard<'a, PlayState>) -> Self {
            Self {
                state,
                _timer: Timer {
                    acquired: Instant::now(),
                    caller: Location::caller(),
                },
            }
        }
    }

    impl Deref for Guard<'_> {
        type Target = PlayState;
        fn deref(&self) -> &PlayState {
            &self.state
        }
    }

    impl DerefMut for Guard<'_> {
        fn deref_mut(&mut self) -> &mut PlayState {
            &mut self.state
        }
    }

    struct Timer {
        acquired: Instant,
        caller: &'static Location<'static>,
    }

    fn slow_hold(elapsed: Duration, count: &AtomicU64) -> Option<u64> {
        if elapsed <= Duration::from_micros(100) {
            return None;
        }
        let n = count.fetch_add(1, Relaxed).wrapping_add(1);
        n.is_power_of_two().then_some(n)
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            let elapsed = self.acquired.elapsed();
            if let Some(n) = slow_hold(elapsed, &COUNT) {
                crate::applog::try_info(format!(
                    "Slow deck control lock at {} held for {} µs ({} over 100 µs)",
                    self.caller,
                    elapsed.as_micros(),
                    n
                ));
            }
        }
    }

    #[test]
    fn slow_control_holds_are_counted_and_rate_limited() {
        let count = AtomicU64::new(0);
        let observations = [99, 100, 101, 500, 102, 103, 500]
            .map(|us| slow_hold(Duration::from_micros(us), &count));
        assert_eq!(
            observations,
            [None, None, Some(1), Some(2), None, Some(4), None]
        );
        assert_eq!(count.load(Relaxed), 5);
    }
}
