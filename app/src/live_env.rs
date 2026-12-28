//! The operating-system settings a live set needs (#131).
//!
//! - **Controller threads above normal priority.** MIDI and HID workers take locks the audio
//!   callback also needs. At normal priority a busy machine can preempt one while it holds
//!   such a lock, and the callback then skips that deck for a buffer.
//! - **Request idle-sleep inhibition in Performance mode.** Controller input does not reset the
//!   operating system's idle timer, so a DJ working only from the controller could otherwise
//!   see the screen lock or the computer sleep mid-set.
//! - **Power state (#297).** On entering Performance mode a worker logs AC or battery and the
//!   power plan, profile or Low Power Mode. Windows also opts the process out of power
//!   throttling until Performance mode ends; macOS watches Low Power Mode and the thermal state
//!   (`power_state.rs` and one module per OS).
//!
//! - **Desktop screen locks and App Nap.** On Linux the request also asks the desktop's
//!   `org.freedesktop.ScreenSaver` service (GNOME, KDE) not to blank or lock the screen; on
//!   macOS it also begins a latency-critical `NSProcessInfo` activity so App Nap cannot slow
//!   controller handling while the window is hidden.
//!
//! - **Opt-in performance power profile (Linux).** With the preference on, Performance mode
//!   asks power-profiles-daemon to hold its "performance" profile and releases it on leaving
//!   (#296; `power_profile.rs`).
//!
//! All of it is best effort: a refused request leaves the default behaviour.

use parking_lot::Mutex;

#[cfg(target_os = "linux")]
pub(crate) mod audio_rt;
#[cfg(any(target_os = "linux", test))]
mod power_linux;
#[cfg(any(target_os = "macos", test))]
mod power_macos;
#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
mod power_state;
#[cfg(any(windows, test))]
mod power_windows;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod helper;
#[cfg(any(target_os = "linux", test))]
mod power_profile;
#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
mod requests;

/// Raises the calling thread above normal priority, below the audio thread's. Call it at
/// the start of a controller input or output worker.
pub(crate) fn raise_control_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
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

/// [`raise_control_priority`] once per thread, from a callback that a driver library runs on
/// a thread of its own. midir's ALSA backend delivers each input port's messages on its
/// "ALSA input handler" thread before Recordbox's raised `midi-in` worker sees them, so a
/// busy machine could otherwise delay a jog or fader message there. Same policy as the other
/// controller workers (`nice -5`, or rtkit's high-priority call), never a realtime class, and
/// `RECORDBOX_NO_REALTIME=1` skips it. Only a flag check after the first call.
#[cfg(target_os = "linux")]
pub(crate) fn raise_control_priority_once() {
    thread_local! { static RAISED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    once_per_thread(&RAISED, raise_control_priority);
}

/// Runs `raise` the first time the calling thread passes `flag`. Linux niceness changes are
/// relative, so a second `nice -5` on the same thread would lower it to `-10`.
#[cfg(any(target_os = "linux", test))]
fn once_per_thread(
    flag: &'static std::thread::LocalKey<std::cell::Cell<bool>>,
    raise: impl FnOnce(),
) {
    if !flag.replace(true) {
        raise();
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

#[derive(Default)]
struct Hold {
    on: bool,
    #[cfg(target_os = "macos")]
    activity: Option<app_nap::Activity>,
}

static HOLD: Mutex<Hold> = Mutex::new(Hold {
    on: false,
    #[cfg(target_os = "macos")]
    activity: None,
});

/// A notice the interface shows once during Performance mode, such as macOS Low Power Mode
/// being on (#297). Called every frame; it only reads two flags.
pub(crate) fn take_power_notice() -> Option<&'static str> {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    if power_state::NOTICE.take() {
        return Some(power_state::LOW_POWER_NOTICE);
    }
    None
}

/// Called on the interface thread. The Windows state belongs to this thread.
/// Separate workers own Unix helper processes and desktop bus operations.
pub(crate) fn keep_awake(on: bool) {
    if cfg!(test) {
        return;
    }
    let status = {
        let mut hold = HOLD.lock();
        if hold.on == on {
            return;
        }
        hold.on = on;
        #[cfg(target_os = "macos")]
        app_nap::transition(&mut hold.activity, on);
        #[cfg(target_os = "linux")]
        screensaver::request(on);
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        power_state::transition(on);
        apply(&mut hold, on)
    };
    if let Some(status) = status {
        crate::applog::try_info(status.message().into());
    }
}

/// Holds power-profiles-daemon's "performance" profile while `on` is true: Performance mode
/// with "Use the performance power profile in Performance mode" switched on (Linux, #296).
/// Called on the interface thread every frame; it returns at once and a worker talks to the
/// system bus. Elsewhere, and in test builds, it does nothing.
pub(crate) fn hold_power_profile(on: bool) {
    #[cfg(target_os = "linux")]
    if !cfg!(test) {
        power_profile::request(on);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = on;
}

/// At quit: releases a held power profile, waiting at most a quarter of a second for the
/// daemon. Without that the daemon still drops the hold when the process ends.
pub(crate) fn release_power_profile_at_exit() {
    #[cfg(target_os = "linux")]
    if !cfg!(test) {
        power_profile::release_at_exit(std::time::Duration::from_millis(250));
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
fn serve_inhibit<I: Inhibitor>(
    inhibitor: &mut I,
    requests: &requests::Receiver,
    mut report: impl FnMut(String),
) {
    let mut held: Option<I::Held> = None;
    while let Ok(Some(on)) = requests.wait(None) {
        match (on, held.take()) {
            (true, Some(kept)) => held = Some(kept),
            (true, None) => match inhibitor.inhibit() {
                Ok(kept) => {
                    held = Some(kept);
                    report("Performance mode: desktop screen saver inhibited".into());
                }
                Err(why) => report(format!(
                    "Performance mode: desktop screen-saver inhibit unavailable ({why})"
                )),
            },
            (false, Some(kept)) => match inhibitor.release(kept) {
                Ok(()) => {
                    report("Performance mode ended: desktop screen-saver inhibit released".into())
                }
                Err(why) => report(format!(
                    "Performance mode ended: desktop screen-saver release unconfirmed ({why})"
                )),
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
        type Held = (zbus::Connection, u32);

        fn inhibit(&mut self) -> Result<Self::Held, String> {
            zbus::block_on(async {
                let connection = zbus::Connection::session()
                    .await
                    .map_err(|e| format!("no session D-Bus: {e}"))?;
                let reply = connection
                    .call_method(
                        Some(NAME),
                        PATH,
                        Some(NAME),
                        "Inhibit",
                        &("Recordbox", "Performance mode"),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let cookie: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
                Ok((connection, cookie))
            })
        }

        fn release(&mut self, (connection, cookie): Self::Held) -> Result<(), String> {
            zbus::block_on(connection.call_method(
                Some(NAME),
                PATH,
                Some(NAME),
                "UnInhibit",
                &(cookie,),
            ))
            .map(drop)
            .map_err(|e| e.to_string())
        }
    }

    pub(super) fn request(on: bool) {
        static WORKER: OnceLock<Option<super::requests::Sender>> = OnceLock::new();
        let worker = WORKER.get_or_init(|| {
            let (tx, rx) = super::requests::channel();
            std::thread::Builder::new()
                .name("screensaver-inhibit".into())
                .spawn(move || super::serve_inhibit(&mut SessionBus, &rx, crate::applog::try_info))
                .ok()
                .map(|_| tx)
        });
        if !worker.as_ref().is_some_and(|tx| tx.send(on).is_ok()) {
            crate::applog::try_info("Desktop screen-saver worker unavailable".into());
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
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    let flags = if on {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: takes only flags. The state belongs to the calling (interface) thread, which
    // lives as long as the window; the system clears it when the process ends.
    let accepted = unsafe { SetThreadExecutionState(flags) } != 0;
    Some(execution_state_status(on, accepted))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn apply(_: &mut Hold, on: bool) -> Option<AwakeStatus> {
    if helper::request(on) {
        None
    } else if on {
        Some(AwakeStatus::Unavailable)
    } else {
        Some(AwakeStatus::ReleaseUnconfirmed)
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn apply(_: &mut Hold, on: bool) -> Option<AwakeStatus> {
    on.then_some(AwakeStatus::Unavailable)
}

#[cfg(test)]
mod tests {
    #[test]
    fn controller_raise_runs_once_per_driver_thread() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        thread_local! { static RAISED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        // One driver thread delivering three messages, as midir's ALSA input handler does.
        let deliver = || {
            for _ in 0..3 {
                super::once_per_thread(&RAISED, || {
                    CALLS.fetch_add(1, Relaxed);
                });
            }
        };
        std::thread::spawn(deliver).join().unwrap();
        assert_eq!(CALLS.load(Relaxed), 1);
        // A reconnected port gets a new handler thread, which is raised again.
        std::thread::spawn(deliver).join().unwrap();
        assert_eq!(CALLS.load(Relaxed), 2);
    }

    #[test]
    fn raising_a_worker_priority_never_fails_the_thread() {
        // Best effort: without permission the call is refused and the thread carries on.
        std::thread::spawn(super::raise_control_priority)
            .join()
            .unwrap();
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
        let (tx, rx) = super::requests::channel();
        for on in [true, false, true] {
            tx.send(on).unwrap();
        }
        drop(tx);
        let mut fake = Fake::default();
        let mut reports = Vec::new();
        serve_inhibit(&mut fake, &rx, |m| reports.push(m));
        assert_eq!(
            fake.calls,
            ["inhibit", "release"],
            "coalesced to one hold, released at exit"
        );
        assert_eq!(
            reports,
            ["Performance mode: desktop screen saver inhibited"]
        );

        // On, then off as a separate request: one inhibit and one reported release.
        let (tx, rx) = super::requests::channel();
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let worker = std::thread::spawn(move || {
            let mut fake = Fake::default();
            serve_inhibit(&mut fake, &rx, |m| report_tx.send(m).unwrap());
            fake.calls
        });
        let wait = || {
            reports
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
        };
        tx.send(true).unwrap();
        assert_eq!(wait(), "Performance mode: desktop screen saver inhibited");
        tx.send(true).unwrap();
        tx.send(false).unwrap();
        assert_eq!(
            wait(),
            "Performance mode ended: desktop screen-saver inhibit released"
        );
        drop(tx);
        assert_eq!(worker.join().unwrap(), ["inhibit", "release"]);

        let (tx, rx) = super::requests::channel();
        let mut refusing = Fake {
            refuse: true,
            ..Default::default()
        };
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
    fn test_builds_never_hold_a_power_profile_and_the_preference_is_off_by_default() {
        super::hold_power_profile(true);
        super::release_power_profile_at_exit();
        #[cfg(target_os = "linux")]
        assert!(
            !super::power_profile::started(),
            "no worker and no system bus in tests"
        );
        assert!(!crate::app::Prefs::default().perf_power_profile);
        // Saved preferences from before the setting existed keep it off.
        let saved: crate::app::Prefs = serde_json::from_str("{\"app_mode\": 1}").unwrap();
        assert!(!saved.perf_power_profile);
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
}
