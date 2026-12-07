//! The operating-system settings a live set needs (#131).
//!
//! - **Controller threads above normal priority.** MIDI and HID workers take locks the audio
//!   callback also needs. At normal priority a busy machine can preempt one while it holds
//!   such a lock, and the callback then skips that deck for a buffer.
//! - **No display or system sleep in Performance mode.** Controller input does not reset the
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

/// What keeps the computer awake while it is held.
#[derive(Default)]
struct Hold {
    on: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child: Option<std::process::Child>,
}

static HOLD: Mutex<Hold> = Mutex::new(Hold {
    on: false,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child: None,
});

/// Keeps the display and the computer awake while `on` (Performance mode), and lets them
/// sleep again when it turns off. Called every interface frame; acts only on a change.
pub(crate) fn keep_awake(on: bool) {
    if cfg!(test) {
        return;
    }
    let mut hold = HOLD.lock();
    if hold.on == on {
        return;
    }
    hold.on = on;
    apply(&mut hold, on);
    crate::applog::info(if on { "keeping the display and computer awake (Performance mode)" } else { "display and computer sleep allowed again" });
}

#[cfg(windows)]
fn apply(_: &mut Hold, on: bool) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
    let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: takes only flags. The state belongs to the calling (interface) thread, which
    // lives as long as the window; the system clears it when the process ends.
    unsafe { SetThreadExecutionState(flags) };
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn apply(hold: &mut Hold, on: bool) {
    if let Some(mut child) = hold.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if !on {
        return;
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
        Ok(child) => hold.child = Some(child),
        Err(error) => crate::applog::warn(format!("could not keep the computer awake: {error}")),
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn apply(_: &mut Hold, _: bool) {}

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
}
