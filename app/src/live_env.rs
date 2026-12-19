//! The operating-system settings a live set needs (#131).
//!
//! - **Controller threads above normal priority.** MIDI and HID workers take locks the audio
//!   callback also needs. At normal priority a busy machine can preempt one while it holds
//!   such a lock, and the callback then skips that deck for a buffer.
//! - **Request idle-sleep inhibition in Performance mode.** Controller input does not reset the
//!   operating system's idle timer, so a DJ working only from the controller could otherwise
//!   see the screen lock or the computer sleep mid-set.
//!
//! - **Desktop screen locks and App Nap.** On Linux the request also asks the desktop's
//!   `org.freedesktop.ScreenSaver` service (GNOME, KDE) not to blank or lock the screen; on
//!   macOS it also begins a latency-critical `NSProcessInfo` activity so App Nap cannot slow
//!   controller handling while the window is hidden.
//!
//! All of it is best effort: a refused request leaves the default behaviour.

use parking_lot::Mutex;

#[cfg(target_os = "linux")]
pub(crate) mod audio_rt;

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
        // audio users); without either, RealtimeKit is asked from a helper thread, and if it
        // also refuses the thread keeps its priority (#131).
        audio_rt::raise_control_thread();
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
    #[cfg(target_os = "macos")]
    activity: Option<app_nap::Activity>,
}

static HOLD: Mutex<Hold> = Mutex::new(Hold {
    on: false,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    helper: None,
    #[cfg(target_os = "macos")]
    activity: None,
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
            #[cfg(target_os = "macos")]
            app_nap::transition(&mut hold.activity, on);
            #[cfg(target_os = "linux")]
            screensaver::request(on);
            apply(&mut hold, on)
        }
    };
    if let Some(status) = status {
        crate::applog::try_info(status.message().into());
    }
}

/// Desktop screen-saver inhibition requests are applied in order on one worker, latest wins,
/// so the interface never waits on the session bus.
#[cfg(any(target_os = "linux", test))]
trait Inhibitor {
    type Held;
    fn inhibit(&mut self) -> Result<Self::Held, String>;
    fn release(&mut self, held: Self::Held) -> Result<(), String>;
}

/// Applies each requested state that differs from the held one; reports every transition.
#[cfg(any(target_os = "linux", test))]
fn serve_inhibit<I: Inhibitor>(inhibitor: &mut I, requests: &crossbeam_channel::Receiver<bool>, mut report: impl FnMut(String)) {
    let mut held: Option<I::Held> = None;
    while let Ok(mut on) = requests.recv() {
        // Coalesce a burst of mode changes into the last one.
        while let Ok(next) = requests.try_recv() {
            on = next;
        }
        match (on, held.take()) {
            (true, Some(kept)) => held = Some(kept),
            (true, None) => match inhibitor.inhibit() {
                Ok(kept) => {
                    held = Some(kept);
                    report("Performance mode: desktop screen saver inhibited".into());
                }
                Err(why) => report(format!("Performance mode: desktop screen-saver inhibit unavailable ({why})")),
            },
            (false, Some(kept)) => match inhibitor.release(kept) {
                Ok(()) => report("Performance mode ended: desktop screen-saver inhibit released".into()),
                Err(why) => report(format!("Performance mode ended: desktop screen-saver release unconfirmed ({why})")),
            },
            (false, None) => {}
        }
    }
    if let Some(kept) = held {
        let _ = inhibitor.release(kept);
    }
}

#[cfg(target_os = "linux")]
mod screensaver {
    //! `org.freedesktop.ScreenSaver.Inhibit` on the session bus. GNOME and KDE keep the
    //! inhibition while the asking connection lives, so the worker holds it.
    use std::sync::OnceLock;

    const NAME: &str = "org.freedesktop.ScreenSaver";
    const PATH: &str = "/org/freedesktop/ScreenSaver";

    struct SessionBus;

    impl super::Inhibitor for SessionBus {
        type Held = (zbus::blocking::Connection, u32);

        fn inhibit(&mut self) -> Result<Self::Held, String> {
            let connection = zbus::blocking::Connection::session().map_err(|e| format!("no session D-Bus: {e}"))?;
            let reply = connection
                .call_method(Some(NAME), PATH, Some(NAME), "Inhibit", &("Recordbox", "Performance mode"))
                .map_err(|e| e.to_string())?;
            let cookie: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
            Ok((connection, cookie))
        }

        fn release(&mut self, (connection, cookie): Self::Held) -> Result<(), String> {
            connection.call_method(Some(NAME), PATH, Some(NAME), "UnInhibit", &(cookie,)).map(drop).map_err(|e| e.to_string())
        }
    }

    pub(super) fn request(on: bool) {
        static WORKER: OnceLock<Option<crossbeam_channel::Sender<bool>>> = OnceLock::new();
        let worker = WORKER.get_or_init(|| {
            let (tx, rx) = crossbeam_channel::unbounded();
            std::thread::Builder::new()
                .name("screensaver-inhibit".into())
                .spawn(move || super::serve_inhibit(&mut SessionBus, &rx, |message| crate::applog::try_info(message)))
                .ok()
                .map(|_| tx)
        });
        if let Some(tx) = worker {
            let _ = tx.send(on);
        }
    }
}

#[cfg(target_os = "macos")]
mod app_nap {
    //! A latency-critical, user-initiated `NSProcessInfo` activity for Performance mode, so App
    //! Nap and timer coalescing cannot delay controller handling while the window is hidden.
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    // NSProcessInfo.h: NSActivityUserInitiated | NSActivityLatencyCritical |
    // NSActivityIdleDisplaySleepDisabled.
    const USER_INITIATED: u64 = 0x00FF_FFFF | (1 << 20);
    const LATENCY_CRITICAL: u64 = 0xFF_0000_0000;
    const IDLE_DISPLAY_SLEEP_DISABLED: u64 = 1 << 40;

    pub(super) struct Activity(Retained<AnyObject>);

    // SAFETY: NSProcessInfo's activity API is thread-safe; the token is only handed back to
    // endActivity: under the HOLD lock.
    unsafe impl Send for Activity {}

    fn process_info() -> Option<Retained<AnyObject>> {
        // SAFETY: +[NSProcessInfo processInfo] returns the shared instance.
        unsafe { msg_send![class!(NSProcessInfo), processInfo] }
    }

    fn begin() -> Option<Activity> {
        let info = process_info()?;
        // SAFETY: a NUL-terminated UTF-8 literal; the activity methods take an NSString reason
        // and NSActivityOptions (uint64_t).
        unsafe {
            let reason: Option<Retained<AnyObject>> = msg_send![class!(NSString), stringWithUTF8String: c"Recordbox Performance mode".as_ptr()];
            let reason = reason?;
            let token: Option<Retained<AnyObject>> = msg_send![&*info, beginActivityWithOptions: USER_INITIATED | LATENCY_CRITICAL | IDLE_DISPLAY_SLEEP_DISABLED, reason: &*reason];
            token.map(Activity)
        }
    }

    fn end(activity: Activity) {
        if let Some(info) = process_info() {
            // SAFETY: ends the activity this process began.
            unsafe {
                let _: () = msg_send![&*info, endActivity: &*activity.0];
            }
        }
    }

    pub(super) fn transition(held: &mut Option<Activity>, on: bool) {
        match (on, held.take()) {
            (true, None) => {
                *held = begin();
                crate::applog::try_info(if held.is_some() {
                    "Performance mode: App Nap disabled (latency-critical activity)".into()
                } else {
                    "Performance mode: App Nap activity unavailable".into()
                });
            }
            (true, Some(activity)) => *held = Some(activity),
            (false, Some(activity)) => end(activity),
            (false, None) => {}
        }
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
    fn screen_saver_requests_apply_in_order_coalesce_and_release_on_exit() {
        use super::{serve_inhibit, Inhibitor};
        #[derive(Default)]
        struct Fake {
            calls: Vec<&'static str>,
            refuse: bool,
            next: u32,
        }
        impl Inhibitor for Fake {
            type Held = u32;
            fn inhibit(&mut self) -> Result<u32, String> {
                self.calls.push("inhibit");
                if self.refuse {
                    return Err("no screen saver service".into());
                }
                self.next += 1;
                Ok(self.next)
            }
            fn release(&mut self, cookie: u32) -> Result<(), String> {
                assert_eq!(cookie, self.next);
                self.calls.push("release");
                Ok(())
            }
        }
        // A burst on → off → on is one inhibit, and leaving while held releases it.
        let (tx, rx) = crossbeam_channel::unbounded();
        for on in [true, false, true] {
            tx.send(on).unwrap();
        }
        drop(tx);
        let mut fake = Fake::default();
        let mut reports = Vec::new();
        serve_inhibit(&mut fake, &rx, |m| reports.push(m));
        assert_eq!(fake.calls, ["inhibit", "release"], "coalesced to one hold, released at exit");
        assert_eq!(reports, ["Performance mode: desktop screen saver inhibited"]);

        // On, then off as a separate request: one inhibit and one reported release.
        let (tx, rx) = crossbeam_channel::unbounded();
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let worker = std::thread::spawn(move || {
            let mut fake = Fake::default();
            serve_inhibit(&mut fake, &rx, |m| report_tx.send(m).unwrap());
            fake.calls
        });
        let wait = || reports.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        tx.send(true).unwrap();
        assert_eq!(wait(), "Performance mode: desktop screen saver inhibited");
        tx.send(true).unwrap();
        tx.send(false).unwrap();
        assert_eq!(wait(), "Performance mode ended: desktop screen-saver inhibit released");
        drop(tx);
        assert_eq!(worker.join().unwrap(), ["inhibit", "release"]);

        let (tx, rx) = crossbeam_channel::unbounded();
        let mut refusing = Fake { refuse: true, ..Default::default() };
        let mut reports = Vec::new();
        tx.send(true).unwrap();
        drop(tx);
        serve_inhibit(&mut refusing, &rx, |m| reports.push(m));
        assert_eq!(refusing.calls, ["inhibit"]);
        assert_eq!(reports, ["Performance mode: desktop screen-saver inhibit unavailable (no screen saver service)"]);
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
