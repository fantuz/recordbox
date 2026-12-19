//! Realtime scheduling for the Linux audio callback and controller workers (#131).
//!
//! Windows registers the callback with MMCSS "Pro Audio" (audio.rs) and macOS's CoreAudio I/O
//! thread is time-constrained already. On Linux, CPAL's ALSA worker runs at normal priority.
//!
//! - On its **first callback** the audio thread asks for `SCHED_FIFO` itself: one system call,
//!   no allocation, no logging. That succeeds where an rtprio limit (the `audio` group on most
//!   distributions) or `CAP_SYS_NICE` allows it.
//! - Otherwise a helper thread asks **RealtimeKit** (rtkit, the service PipeWire's own clients
//!   use) over the system D-Bus, within rtkit's priority and CPU-time limits.
//! - Controller workers keep their `nice(-5)` request, and fall back to rtkit's high-priority
//!   call when the niceness limit refuses it.
//!
//! Every refusal leaves the thread at its normal priority and is logged once. Set
//! `RECORDBOX_NO_REALTIME=1` to skip all of it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The priority asked for directly: within the user's rtprio limit, and never above 70, the
/// conventional ceiling for audio below the kernel's interrupt threads.
pub(crate) fn fifo_priority(limit: Option<u64>) -> i32 {
    match limit {
        // CAP_SYS_NICE or an unlimited allowance.
        None => 70,
        // No allowance: only CAP_SYS_NICE can grant it; ask for rtkit's usual ceiling.
        Some(0) => 20,
        Some(limit) => limit.min(70) as i32,
    }
}

/// What the audio callback's first request did. Published as one word so the callback never
/// allocates or locks: state in the top byte, priority in the next, thread id below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Waiting,
    Disabled,
    Granted { priority: i32 },
    Refused { tid: u32, priority: i32 },
}

impl Request {
    fn encode(self) -> u64 {
        let (state, priority, tid) = match self {
            Self::Waiting => (0, 0, 0),
            Self::Disabled => (1, 0, 0),
            Self::Granted { priority } => (2, priority, 0),
            Self::Refused { tid, priority } => (3, priority, tid),
        };
        (state << 56) | (u64::from(priority.clamp(0, 99) as u8) << 48) | u64::from(tid)
    }

    fn decode(word: u64) -> Self {
        let priority = i32::from((word >> 48) as u8);
        match word >> 56 {
            1 => Self::Disabled,
            2 => Self::Granted { priority },
            3 => Self::Refused {
                tid: word as u32,
                priority,
            },
            _ => Self::Waiting,
        }
    }
}

static REQUEST: AtomicU64 = AtomicU64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static LAST_LOGGED: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

fn disabled() -> bool {
    std::env::var_os("RECORDBOX_NO_REALTIME").is_some_and(|value| value != "0")
}

fn rtprio_limit() -> Option<u64> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes only into `limit`.
    if unsafe { libc::getrlimit(libc::RLIMIT_RTPRIO, &mut limit) } != 0 {
        return Some(0);
    }
    (limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur)
}

/// Held by the output callback. Built with the stream, off the callback; [`AudioRealtime::promote`]
/// then runs on the callback's thread.
pub(crate) struct AudioRealtime {
    attempted: bool,
    enabled: bool,
    priority: i32,
}

impl AudioRealtime {
    /// Called where the stream is built: reads the environment and limits, resets the
    /// published request and starts the helper that reports (and, if needed, asks rtkit).
    pub(crate) fn for_stream() -> Self {
        let enabled = !disabled();
        REQUEST.store(Request::Waiting.encode(), Ordering::Release);
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = std::thread::Builder::new()
            .name("audio-rt".into())
            .spawn(move || follow_up(generation));
        Self {
            attempted: false,
            enabled,
            priority: fifo_priority(rtprio_limit()),
        }
    }

    /// Real-time safe: at most one `sched_setscheduler` call per stream, and an atomic store.
    #[inline]
    pub(crate) fn promote(&mut self) {
        if self.attempted {
            return;
        }
        self.attempted = true;
        REQUEST.store(
            request_fifo(self.enabled, self.priority).encode(),
            Ordering::Release,
        );
    }
}

/// Asks for SCHED_FIFO for the calling thread. Its children do not inherit it.
fn request_fifo(enabled: bool, priority: i32) -> Request {
    if !enabled {
        return Request::Disabled;
    }
    let param = libc::sched_param {
        sched_priority: priority,
    };
    // SAFETY: changes only the calling thread's policy (pid 0); `param` is valid.
    if unsafe { libc::sched_setscheduler(0, libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK, &param) }
        == 0
    {
        return Request::Granted { priority };
    }
    // SAFETY: gettid has no preconditions.
    let tid = unsafe { libc::gettid() };
    Request::Refused {
        tid: u32::try_from(tid).unwrap_or(0),
        priority,
    }
}

/// The message for an outcome, and the rtkit attempt where the direct request was refused.
pub(crate) fn settle(
    request: Request,
    rtkit: impl FnOnce(u32, i32) -> Result<i32, String>,
) -> Option<String> {
    Some(match request {
        Request::Waiting => return None,
        Request::Disabled => "Audio thread realtime priority skipped (RECORDBOX_NO_REALTIME)".to_owned(),
        Request::Granted { priority } => format!("Audio thread realtime priority: SCHED_FIFO {priority}"),
        Request::Refused { tid, priority } => match rtkit(tid, priority) {
            Ok(granted) => format!("Audio thread realtime priority: SCHED_FIFO {granted} through RealtimeKit"),
            Err(why) => format!("Audio thread realtime priority not permitted ({why}); playback continues at normal priority. An rtprio limit for your user (for example the audio group) or a running rtkit-daemon allows it."),
        },
    })
}

fn follow_up(generation: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let request = loop {
        let request = Request::decode(REQUEST.load(Ordering::Acquire));
        if GENERATION.load(Ordering::Acquire) != generation {
            return;
        }
        if request != Request::Waiting {
            break request;
        }
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if let Some(message) = settle(request, rtkit::make_realtime) {
        log_once(message);
    }
}

fn log_once(message: String) {
    let mut last = LAST_LOGGED.lock();
    if last.as_deref() != Some(message.as_str()) {
        crate::applog::try_info(message.clone());
        *last = Some(message);
    }
}

/// `nice(-5)` for a controller worker, with rtkit as the fallback when the niceness limit
/// refuses it. Never blocks the worker: rtkit is asked from a helper thread.
pub(crate) fn raise_control_thread() {
    if disabled() {
        return;
    }
    // SAFETY: errno is thread-local; `nice` changes only the calling thread on Linux.
    let refused = unsafe {
        *libc::__errno_location() = 0;
        libc::nice(-5) == -1 && *libc::__errno_location() != 0
    };
    if !refused {
        return;
    }
    // SAFETY: gettid has no preconditions.
    let tid = unsafe { libc::gettid() };
    let Ok(tid) = u32::try_from(tid) else { return };
    let _ = std::thread::Builder::new().name("control-rt".into()).spawn(move || {
        if let Err(why) = rtkit::make_high_priority(tid, -5) {
            log_once(format!("Controller thread priority unchanged ({why}); controllers keep working at normal priority."));
        }
    });
}

mod rtkit {
    //! org.freedesktop.RealtimeKit1 on the system bus.
    const NAME: &str = "org.freedesktop.RealtimeKit1";
    const PATH: &str = "/org/freedesktop/RealtimeKit1";

    fn proxy(
        connection: &zbus::blocking::Connection,
    ) -> zbus::Result<zbus::blocking::Proxy<'static>> {
        zbus::blocking::Proxy::new(connection, NAME, PATH, NAME)
    }

    /// rtkit refuses a process without a CPU-time limit for its realtime threads. Lower the
    /// limit to rtkit's maximum when it is higher (or unlimited). A realtime thread that runs
    /// that long without blocking is then stopped by the kernel instead of freezing the system.
    fn limit_rttime(max_us: u64) -> Result<(), String> {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit/setrlimit read and write only `limit`.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_RTTIME, &mut limit) != 0 {
                return Err("cannot read RLIMIT_RTTIME".into());
            }
            if limit.rlim_max != libc::RLIM_INFINITY
                && limit.rlim_max <= max_us
                && limit.rlim_cur <= max_us
            {
                return Ok(());
            }
            let wanted = libc::rlimit {
                rlim_cur: max_us,
                rlim_max: max_us,
            };
            if libc::setrlimit(libc::RLIMIT_RTTIME, &wanted) != 0 {
                return Err("cannot set RLIMIT_RTTIME".into());
            }
        }
        Ok(())
    }

    pub(super) fn make_realtime(tid: u32, wanted: i32) -> Result<i32, String> {
        let connection =
            zbus::blocking::Connection::system().map_err(|e| format!("no system D-Bus: {e}"))?;
        let rtkit = proxy(&connection).map_err(|e| format!("RealtimeKit unavailable: {e}"))?;
        let max_priority: i32 = rtkit.get_property("MaxRealtimePriority").unwrap_or(20);
        let max_rttime: i64 = rtkit.get_property("RTTimeUSecMax").unwrap_or(200_000);
        limit_rttime(u64::try_from(max_rttime).unwrap_or(200_000))?;
        let priority = wanted.clamp(1, max_priority.max(1));
        connection
            .call_method(
                Some(NAME),
                PATH,
                Some(NAME),
                "MakeThreadRealtime",
                &(u64::from(tid), priority as u32),
            )
            .map_err(|e| format!("RealtimeKit refused: {e}"))?;
        Ok(priority)
    }

    pub(super) fn make_high_priority(tid: u32, nice: i32) -> Result<(), String> {
        let connection =
            zbus::blocking::Connection::system().map_err(|e| format!("no system D-Bus: {e}"))?;
        let rtkit = proxy(&connection).map_err(|e| format!("RealtimeKit unavailable: {e}"))?;
        let min_nice: i32 = rtkit.get_property("MinNiceLevel").unwrap_or(-15);
        connection
            .call_method(
                Some(NAME),
                PATH,
                Some(NAME),
                "MakeThreadHighPriority",
                &(u64::from(tid), nice.max(min_nice)),
            )
            .map_err(|e| format!("RealtimeKit refused: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_priority_stays_within_the_rtprio_limit() {
        assert_eq!(fifo_priority(None), 70);
        assert_eq!(fifo_priority(Some(0)), 20);
        assert_eq!(fifo_priority(Some(1)), 1);
        assert_eq!(fifo_priority(Some(40)), 40);
        assert_eq!(fifo_priority(Some(95)), 70);
    }

    #[test]
    fn requests_survive_the_callbacks_single_word() {
        for request in [
            Request::Waiting,
            Request::Disabled,
            Request::Granted { priority: 70 },
            Request::Refused {
                tid: 123_456,
                priority: 20,
            },
            Request::Refused {
                tid: u32::MAX,
                priority: 99,
            },
        ] {
            assert_eq!(Request::decode(request.encode()), request);
        }
    }

    #[test]
    fn a_refused_request_falls_back_to_rtkit_then_to_normal_priority() {
        let refused = Request::Refused {
            tid: 42,
            priority: 70,
        };
        let via = settle(refused, |tid, priority| {
            assert_eq!((tid, priority), (42, 70));
            Ok(20)
        })
        .unwrap();
        assert_eq!(
            via,
            "Audio thread realtime priority: SCHED_FIFO 20 through RealtimeKit"
        );
        let normal = settle(refused, |_, _| Err("RealtimeKit unavailable".into())).unwrap();
        assert!(
            normal.contains("not permitted (RealtimeKit unavailable)")
                && normal.contains("normal priority"),
            "{normal}"
        );
        assert_eq!(
            settle(Request::Granted { priority: 40 }, |_, _| panic!(
                "no rtkit when granted"
            ))
            .unwrap(),
            "Audio thread realtime priority: SCHED_FIFO 40"
        );
        assert!(
            settle(Request::Disabled, |_, _| panic!("no rtkit when disabled"))
                .unwrap()
                .contains("skipped")
        );
        assert_eq!(
            settle(Request::Waiting, |_, _| panic!("nothing to settle")),
            None
        );
    }

    #[test]
    fn the_callbacks_request_matches_the_threads_actual_policy() {
        // Granted where this environment allows realtime (root with CAP_SYS_NICE, an audio
        // group limit), refused otherwise. Either way the thread keeps running.
        let (request, policy) = std::thread::spawn(|| {
            let request = request_fifo(true, fifo_priority(rtprio_limit()));
            // SAFETY: queries the calling thread's policy.
            (
                request,
                unsafe { libc::sched_getscheduler(0) } & !libc::SCHED_RESET_ON_FORK,
            )
        })
        .join()
        .unwrap();
        match request {
            Request::Granted { .. } => assert_eq!(policy, libc::SCHED_FIFO),
            Request::Refused { tid, .. } => {
                assert_ne!(tid, 0);
                assert_eq!(policy, libc::SCHED_OTHER);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(request_fifo(false, 70), Request::Disabled);
    }

    #[test]
    fn promoting_twice_makes_one_request_and_never_allocates() {
        let mut rt = AudioRealtime {
            attempted: false,
            enabled: false,
            priority: 70,
        };
        let ((), heap_calls) = crate::rt_guard::forbid_alloc(|| {
            rt.promote();
            rt.promote();
        });
        assert_eq!(heap_calls, 0);
        assert!(rt.attempted);
    }

    #[test]
    fn a_refused_controller_niceness_never_stops_the_worker() {
        std::thread::spawn(raise_control_thread).join().unwrap();
    }
}
