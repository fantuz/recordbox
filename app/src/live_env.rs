//! The operating-system settings a live set needs (#131).
//!
//! - **Controller threads above normal priority.** MIDI and HID workers take locks the audio
//!   callback also needs. At normal priority a busy machine can preempt one while it holds
//!   such a lock, and the callback then skips that deck for a buffer.
//! - **Request idle-sleep inhibition in Performance mode.** Controller input does not reset the
//!   operating system's idle timer, so a DJ working only from the controller could otherwise
//!   see the screen lock or the computer sleep mid-set.
//!
//! Both are best effort: a refused request leaves the default behaviour.

use parking_lot::Mutex;

/// Raises the calling thread above normal priority, below the audio thread's. Call it at
/// the start of a controller input or output worker.
pub(crate) fn raise_control_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        // SAFETY: the pseudo-handle of the calling thread is always valid for this call.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    }
    #[cfg(target_os = "macos")]
    {
        use libc::{pthread_set_qos_class_self_np, qos_class_t::QOS_CLASS_USER_INTERACTIVE};
        // SAFETY: changes only the calling thread's QoS class; no pointers are involved.
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
    }
    #[cfg(target_os = "linux")]
    {
        // A negative niceness needs CAP_SYS_NICE or an RLIMIT_NICE allowance (common for
        // audio users); without either the call fails and the thread keeps its priority.
        // SAFETY: `nice` changes only the calling thread's scheduling niceness on Linux.
        unsafe { libc::nice(-5) };
    }
}

/// Outcome of Recordbox's request, not the machine's effective power or lock policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AwakeStatus {
    #[cfg(any(windows, test))]
    Accepted,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    BestEffort,
    Unavailable,
    #[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
    Released,
    #[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
    ReleaseUnconfirmed,
}

impl AwakeStatus {
    fn message(self) -> &'static str {
        match self {
            #[cfg(any(windows, test))]
            Self::Accepted => "Performance mode: OS accepted Recordbox's idle-sleep inhibition request",
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Self::BestEffort => "Performance mode: sleep-inhibition helper running; inhibition is best effort",
            Self::Unavailable => "Performance mode: sleep inhibition unavailable; check system power and lock settings",
            #[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
            Self::Released => "Performance mode ended: Recordbox released its sleep-inhibition request",
            #[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
            Self::ReleaseUnconfirmed => "Performance mode ended: could not confirm release of Recordbox's sleep inhibition",
        }
    }
}

#[cfg(any(windows, test))]
fn execution_state_status(on: bool, accepted: bool) -> AwakeStatus {
    match (on, accepted) {
        (true, true) => AwakeStatus::Accepted,
        (true, false) => AwakeStatus::Unavailable,
        (false, true) => AwakeStatus::Released,
        (false, false) => AwakeStatus::ReleaseUnconfirmed,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
type Probe = Option<(std::process::Child, Option<std::time::Instant>)>;

#[derive(Default)]
struct Hold {
    on: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    helper: Probe,
}

static HOLD: Mutex<Hold> = Mutex::new(Hold {
    on: false,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    helper: None,
});

/// Called on the interface thread, not the audio callback. One request per transition,
/// plus a single nonblocking startup check for the existing Unix helper.
pub(crate) fn keep_awake(on: bool) {
    if cfg!(test) {
        return;
    }
    let status = {
        let mut hold = HOLD.lock();
        if hold.on == on {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                if on { poll_helper(&mut hold.helper, std::time::Instant::now()) } else { None }
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            None
        } else {
            hold.on = on;
            apply(&mut hold, on)
        }
    };
    if let Some(status) = status {
        crate::applog::try_info(status.message().into());
    }
}

#[cfg(windows)]
fn apply(_: &mut Hold, on: bool) -> Option<AwakeStatus> {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
    let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: takes only flags. The state belongs to the calling (interface) thread, which
    // lives as long as the window; the system clears it when the process ends.
    let accepted = unsafe { SetThreadExecutionState(flags) } != 0;
    Some(execution_state_status(on, accepted))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn poll_helper(helper: &mut Probe, now: std::time::Instant) -> Option<AwakeStatus> {
    let (child, due) = helper.as_mut()?;
    if now < (*due)? {
        return None;
    }
    *due = None;
    Some(match child.try_wait() {
        Ok(None) => AwakeStatus::BestEffort,
        Ok(Some(_)) => {
            *helper = None;
            AwakeStatus::Unavailable
        }
        // Keep the child handle for cleanup even if its current status is unknown.
        Err(_) => AwakeStatus::Unavailable,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn release_helper(helper: &mut Probe) -> Option<AwakeStatus> {
    let (child, _) = helper.as_mut()?;
    if !matches!(child.try_wait(), Ok(Some(_))) {
        // Preserve the existing kill/reap path on a mode change, but don't wait on a
        // child we could not signal. Keep its handle to avoid duplicate helpers.
        if child.kill().is_err() || child.wait().is_err() {
            return Some(AwakeStatus::ReleaseUnconfirmed);
        }
    }
    *helper = None;
    Some(AwakeStatus::Released)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn apply(hold: &mut Hold, on: bool) -> Option<AwakeStatus> {
    if !on {
        return release_helper(&mut hold.helper);
    }
    if let Some((_, due)) = hold.helper.as_mut() {
        // An earlier release may have failed; never start a duplicate while it is tracked.
        let now = std::time::Instant::now();
        *due = Some(now);
        let status = poll_helper(&mut hold.helper, now);
        if hold.helper.is_some() {
            return status;
        }
    }
    let pid = std::process::id().to_string();
    // Each helper exits by itself when recordbox exits, even after a crash.
    #[cfg(target_os = "macos")]
    let command = std::process::Command::new("/usr/bin/caffeinate").args(["-d", "-i", "-w", &pid]).spawn();
    #[cfg(target_os = "linux")]
    let command = std::process::Command::new("systemd-inhibit")
        .args(["--what=idle:sleep", "--who=Recordbox", "--why=Performance mode", "--mode=block", "tail", &format!("--pid={pid}"), "-f", "/dev/null"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match command {
        Ok(child) => {
            // Give the helper time to report an early exit without delaying the caller.
            hold.helper = Some((child, Some(std::time::Instant::now() + std::time::Duration::from_millis(250))));
            None
        }
        Err(_) => Some(AwakeStatus::Unavailable),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn apply(_: &mut Hold, on: bool) -> Option<AwakeStatus> {
    on.then_some(AwakeStatus::Unavailable)
}

#[cfg(test)]
mod tests {
    #[test]
    fn raising_a_worker_priority_never_fails_the_thread() {
        // Best effort: without permission the call is refused and the thread carries on.
        std::thread::spawn(super::raise_control_priority).join().unwrap();
    }

    #[test]
    fn test_builds_never_hold_the_computer_awake() {
        super::keep_awake(true);
        assert!(!super::HOLD.lock().on);
    }
    #[test]
    fn reports_only_the_outcome_of_the_os_request() {
        use super::{execution_state_status as status, AwakeStatus::*};
        assert_eq!(status(true, true), Accepted);
        assert_eq!(status(true, false), Unavailable);
        assert_eq!(status(false, true), Released);
        assert_eq!(status(false, false), ReleaseUnconfirmed);
        assert!(!Accepted.message().contains("keeping the display"));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn exited_helper_is_unavailable_after_the_single_scheduled_check() {
        use super::{poll_helper, AwakeStatus};
        use std::{process::Command, time::{Duration, Instant}};
        let mut child = Command::new("/bin/sh").args(["-c", "exit 1"]).spawn().unwrap();
        child.wait().unwrap();
        let now = Instant::now();
        let due = now + Duration::from_millis(250);
        let mut helper = Some((child, Some(due)));
        assert_eq!(poll_helper(&mut helper, now), None);
        assert_eq!(poll_helper(&mut helper, due), Some(AwakeStatus::Unavailable));
        assert!(helper.is_none());
        assert_eq!(poll_helper(&mut helper, due), None);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn running_helper_only_reports_best_effort_once_and_is_reaped_on_release() {
        use super::{poll_helper, release_helper, AwakeStatus};
        let child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let now = std::time::Instant::now();
        let mut helper = Some((child, Some(now)));
        let startup = poll_helper(&mut helper, now);
        let repeated = poll_helper(&mut helper, now);
        let release = release_helper(&mut helper);
        assert_eq!(startup, Some(AwakeStatus::BestEffort));
        assert_eq!(repeated, None);
        assert_eq!(release, Some(AwakeStatus::Released));
        assert!(helper.is_none());
    }

}
