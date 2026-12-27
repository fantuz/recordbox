use std::time::Duration;

// Give a second click the same grace period as before. Schedule a wake
// at the deadline rather than polling while the pending edit cannot run.
const EDIT_GRACE_S: f64 = 0.33;

pub(super) fn inline_edit_wait(started: f64, now: f64) -> Option<Duration> {
    let remaining = started + EDIT_GRACE_S - now;
    if remaining > 0.0 {
        let wait = Duration::from_secs_f64(remaining);
        if !wait.is_zero() {
            return Some(wait);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_deadline_preserves_the_double_click_grace() {
        assert_eq!(inline_edit_wait(0.0, 0.0), Some(Duration::from_millis(330)));
        assert_eq!(inline_edit_wait(0.0, 0.1), Some(Duration::from_millis(230)));
        assert_eq!(inline_edit_wait(0.0, 0.33), None);
        assert_eq!(inline_edit_wait(0.0, 0.34), None);
        assert_eq!(
            inline_edit_wait(-1.0, 0.0),
            None,
            "a deliberate double-click edit is immediate"
        );
    }
}
