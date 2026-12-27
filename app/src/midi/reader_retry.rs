//! How long a direct HID or USB reader waits before it looks for its controller again.
//!
//! A controller that is not plugged in is looked for with growing gaps (3, 6, 12, 24, 48,
//! then 60 s) instead of every 3 s forever; each look enumerates the bus. A controller that
//! was connected and went away is looked for again after 3 s, so a replug is picked up quickly.

use std::time::Duration;

const FIRST: Duration = Duration::from_secs(3);
const LONGEST: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Retry {
    absent: u32,
}

impl Retry {
    /// The controller was found and used: the next look comes quickly.
    pub(super) fn connected(&mut self) {
        self.absent = 0;
    }

    /// The gap before the next look. Each call without `connected()` in between counts as
    /// another look that found nothing.
    pub(super) fn delay(&mut self) -> Duration {
        let wait = FIRST
            .saturating_mul(1u32 << self.absent.min(5))
            .min(LONGEST);
        self.absent = self.absent.saturating_add(1);
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_controller_is_looked_for_less_and_less_often() {
        let mut retry = Retry::default();
        let secs: Vec<u64> = (0..8).map(|_| retry.delay().as_secs()).collect();
        assert_eq!(secs, [3, 6, 12, 24, 48, 60, 60, 60]);
        // 10 minutes absent: a handful of looks, not 200.
        let (mut total, mut looks) = (Duration::ZERO, 0);
        let mut retry = Retry::default();
        while total < Duration::from_secs(600) {
            total += retry.delay();
            looks += 1;
        }
        assert!(looks <= 14, "{looks} looks in 10 minutes");
    }

    #[test]
    fn a_controller_that_was_connected_is_looked_for_again_after_three_seconds() {
        let mut retry = Retry::default();
        for _ in 0..6 {
            retry.delay();
        }
        retry.connected();
        assert_eq!(retry.delay(), Duration::from_secs(3));
    }
}
