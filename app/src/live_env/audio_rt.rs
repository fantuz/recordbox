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
//! Only outputs that CPAL itself would promote are asked for: hardware-like ALSA PCMs. A
//! `default` routed through PulseAudio or PipeWire (an ioplug), `null`, `plug`, `rate` and the
//! other plugin types stay at normal priority (see [`eligible_pcm_type`]).
//!
//! Every refusal leaves the thread at its normal priority and is logged once. Set
//! `RECORDBOX_NO_REALTIME=1` to skip both the audio thread's request and the controller
//! workers' `nice(-5)` and rtkit requests.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// ALSA PCM types (`snd_pcm_type_t`, values from alsa-sys 0.4 / alsa/pcm.h).
#[allow(dead_code)]
mod pcm_type {
    pub(super) const HW: u32 = 0;
    pub(super) const HOOKS: u32 = 1;
    pub(super) const NULL: u32 = 4;
    pub(super) const COPY: u32 = 7;
    pub(super) const LINEAR: u32 = 8;
    pub(super) const ALAW: u32 = 9;
    pub(super) const MULAW: u32 = 10;
    pub(super) const ADPCM: u32 = 11;
    pub(super) const RATE: u32 = 12;
    pub(super) const ROUTE: u32 = 13;
    pub(super) const PLUG: u32 = 14;
    pub(super) const LINEAR_FLOAT: u32 = 20;
    pub(super) const DMIX: u32 = 22;
    pub(super) const IEC958: u32 = 26;
    pub(super) const SOFTVOL: u32 = 27;
    pub(super) const IOPLUG: u32 = 28;
    pub(super) const EXTPLUG: u32 = 29;
}

/// The PCM types CPAL 0.18.2 promotes to realtime (`is_rt_eligible` in its ALSA host):
/// hardware and simple sample conversions on top of it. `null` polls as always ready and would
/// spin until the realtime CPU limit; ioplug and extplug can route to PulseAudio or PipeWire,
/// inverting priority; hooks, softvol, plug, rate, route and copy can chain to either.
pub(crate) fn eligible_pcm_type(kind: u32) -> bool {
    use pcm_type::*;
    matches!(
        kind,
        HW | LINEAR | ALAW | MULAW | ADPCM | LINEAR_FLOAT | IEC958
    )
}

mod alsa_ffi {
    use std::ffi::{c_char, c_int, c_uint, c_void};
    // libasound is linked through the alsa crate already.
    extern "C" {
        pub(super) fn snd_pcm_open(
            pcm: *mut *mut c_void,
            name: *const c_char,
            stream: c_uint,
            mode: c_int,
        ) -> c_int;
        pub(super) fn snd_pcm_type(pcm: *mut c_void) -> c_uint;
        pub(super) fn snd_pcm_close(pcm: *mut c_void) -> c_int;
    }
    pub(super) const SND_PCM_STREAM_PLAYBACK: c_uint = 0;
    pub(super) const SND_PCM_NONBLOCK: c_int = 1;
}

/// The type of the ALSA playback PCM `name`, opened without blocking just long enough to ask.
pub(crate) fn alsa_pcm_type(name: &str) -> Option<u32> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut pcm = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; a successfully opened handle is closed below.
    unsafe {
        if alsa_ffi::snd_pcm_open(
            &mut pcm,
            name.as_ptr(),
            alsa_ffi::SND_PCM_STREAM_PLAYBACK,
            alsa_ffi::SND_PCM_NONBLOCK,
        ) != 0
            || pcm.is_null()
        {
            return None;
        }
        let kind = alsa_ffi::snd_pcm_type(pcm);
        alsa_ffi::snd_pcm_close(pcm);
        Some(kind)
    }
}

/// ALSA PCM opens made to read a type, so tests can see each output inspected once.
static PCM_PROBES: AtomicU64 = AtomicU64::new(0);

/// Each output's PCM type by name, as inspected for the session (None: not inspectable).
static PCM_TYPES: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Option<u32>>>,
> = std::sync::LazyLock::new(Default::default);

/// The PCM type of an output, inspected once per name for the session. The lock also keeps
/// Recordbox's own probes from overlapping, as some ALSA plugins are not reentrant. CPAL's
/// opens take CPAL's private lock, which Recordbox cannot share; the one-time probe runs just
/// before the stream is built, on the thread that builds it.
fn cached_pcm_type(name: &str) -> Option<u32> {
    let mut types = PCM_TYPES.lock();
    if let Some(&kind) = types.get(name) {
        return kind;
    }
    PCM_PROBES.fetch_add(1, Ordering::AcqRel);
    let kind = alsa_pcm_type(name);
    types.insert(name.to_owned(), kind);
    kind
}

/// Whether the output `name` is an ioplug (PipeWire, PulseAudio and other sound servers), as
/// inspected when it opened as the performance output. Never opens the PCM and never waits for
/// a probe: None until an open inspected it, while a probe runs, or when it could not be
/// inspected. Preferences → Audio reads it for the buffer hint (#296); scheduling is unchanged.
pub(crate) fn inspected_ioplug(name: &str) -> Option<bool> {
    let kind = (*PCM_TYPES.try_lock()?.get(name)?)?;
    Some(kind == pcm_type::IOPLUG)
}

/// Whether the output's callback may ask for realtime, or why not.
pub(crate) fn device_eligible(device: &cpal::Device) -> Result<(), String> {
    use cpal::traits::DeviceTrait;
    let id = device.id().map_err(|e| e.to_string())?;
    #[cfg(test)]
    if id.id() == TEST_ELIGIBLE_OUTPUT {
        return Ok(());
    }
    if id.host() != cpal::HostId::Alsa {
        return Err(format!("{} output", id.host().name()));
    }
    match cached_pcm_type(id.id()) {
        Some(kind) if eligible_pcm_type(kind) => Ok(()),
        Some(kind) => Err(format!(
            "ALSA output '{}' is a plugin (PCM type {kind}), not hardware",
            id.id()
        )),
        None => Err(format!("ALSA output '{}' could not be inspected", id.id())),
    }
}

/// A scripted output id that tests treat as hardware.
#[cfg(test)]
pub(crate) const TEST_ELIGIBLE_OUTPUT: &str = "{rt-eligible-test-output}";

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
/// The audio thread made realtime, for the SIGXCPU handler (0: none).
static RT_TID: AtomicI32 = AtomicI32::new(0);
/// Set by the SIGXCPU handler; reported once from a normal thread.
static DEMOTED: AtomicBool = AtomicBool::new(false);
/// The generation of an `AudioRealtime` built directly by a unit test, not by a stream.
#[cfg(test)]
const UNTRACKED: u64 = u64::MAX - 1;
/// Promotions attempted by output callbacks, so tests can see the master callback ask.
#[cfg(test)]
pub(crate) static PROMOTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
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
    generation: u64,
    /// The callback thread, once it has asked (0 before).
    tid: i32,
}

impl AudioRealtime {
    /// For the performance output on `device`: `None` (logged once) when CPAL would not
    /// promote that kind of output either.
    pub(crate) fn for_device(device: &cpal::Device) -> Option<Self> {
        match device_eligible(device) {
            Ok(()) => Some(Self::for_stream()),
            Err(why) => {
                // The current output can keep playing if this replacement cannot open.
                // Only the owner unregisters its callback, in Drop.
                log_once(format!(
                    "Audio thread realtime priority not requested: {why}."
                ));
                None
            }
        }
    }

    /// Called where the stream is built: reads the environment and limits, installs the
    /// SIGXCPU handler, resets the published request and starts the helper that reports (and,
    /// if needed, asks rtkit).
    pub(crate) fn for_stream() -> Self {
        let enabled = !disabled();
        if enabled {
            install_sigxcpu_handler();
        }
        REQUEST.store(Request::Waiting.encode(), Ordering::Release);
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = std::thread::Builder::new()
            .name("audio-rt".into())
            .spawn(move || follow_up(generation));
        Self {
            attempted: false,
            enabled,
            priority: fifo_priority(rtprio_limit()),
            generation,
            tid: 0,
        }
    }

    /// Real-time safe: at most one `sched_setscheduler` and one `gettid` call per stream, and
    /// atomic stores.
    #[inline]
    pub(crate) fn promote(&mut self) {
        if self.attempted {
            return;
        }
        self.attempted = true;
        #[cfg(test)]
        if self.generation != UNTRACKED {
            PROMOTIONS.fetch_add(1, Ordering::Relaxed);
        }
        let (request, tid) = request_fifo(self.enabled, self.priority);
        self.tid = tid;
        REQUEST.store(request.encode(), Ordering::Release);
    }
}

impl Drop for AudioRealtime {
    /// The stream is gone: its helper stops waiting, unless a newer stream took over.
    fn drop(&mut self) {
        // Its thread is gone: a later SIGXCPU must not reach a dead or reused thread id.
        if self.tid != 0 {
            let _ = RT_TID.compare_exchange(self.tid, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        let _ = GENERATION.compare_exchange(
            self.generation,
            self.generation + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Asks for SCHED_FIFO for the calling thread (its children do not inherit it), and returns
/// the outcome with the thread's id. The thread is registered for the SIGXCPU handler only
/// where a realtime CPU-time limit can send one.
fn request_fifo(enabled: bool, priority: i32) -> (Request, i32) {
    if !enabled {
        return (Request::Disabled, 0);
    }
    let param = libc::sched_param {
        sched_priority: priority,
    };
    // SAFETY: changes only the calling thread's policy (pid 0); `param` is valid.
    let granted = unsafe {
        libc::sched_setscheduler(0, libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK, &param)
    } == 0;
    // SAFETY: gettid has no preconditions.
    let tid = unsafe { libc::gettid() };
    if granted {
        if rttime_limited() {
            RT_TID.store(tid, Ordering::Release);
        }
        return (Request::Granted { priority }, tid);
    }
    let refused = Request::Refused {
        tid: u32::try_from(tid).unwrap_or(0),
        priority,
    };
    (refused, tid)
}

/// Whether RLIMIT_RTTIME can send SIGXCPU to this process (a finite soft limit).
fn rttime_limited() -> bool {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes only into `limit`.
    unsafe {
        libc::getrlimit(libc::RLIMIT_RTTIME, &mut limit) == 0
            && limit.rlim_cur != libc::RLIM_INFINITY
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

/// Waits for the stream's first callback for as long as the stream is the current one, then
/// reports the outcome and asks rtkit if the direct request was refused.
fn follow_up(generation: u64) {
    let started = Instant::now();
    let request = loop {
        let request = Request::decode(REQUEST.load(Ordering::Acquire));
        if GENERATION.load(Ordering::Acquire) != generation {
            return;
        }
        if request != Request::Waiting {
            break request;
        }
        let pause = if started.elapsed() < Duration::from_secs(5) {
            50
        } else {
            500
        };
        std::thread::sleep(Duration::from_millis(pause));
    };
    if let Some(message) = settle(request, |tid, priority| {
        let granted = rtkit::make_realtime(tid, priority)?;
        // rtkit set RLIMIT_RTTIME: register the thread, unless its stream already ended.
        if GENERATION.load(Ordering::Acquire) == generation {
            RT_TID.store(tid as i32, Ordering::Release);
        }
        Ok(granted)
    }) {
        log_once(message);
    }
}

/// Whether the SIGXCPU handler demoted the audio thread since the last call. Called from a
/// normal thread, which logs it.
pub(crate) fn take_demotion() -> bool {
    DEMOTED.swap(false, Ordering::AcqRel)
}

/// Async-signal-safe: atomics, errno and raw system calls. The kernel sends SIGXCPU to the
/// process when its realtime thread has run for the soft RLIMIT_RTTIME without blocking; this
/// puts the audio thread back to normal priority before the hard limit, where the kernel would
/// kill the whole process. Both promotions set SCHED_RESET_ON_FORK, and only CAP_SYS_NICE may
/// clear it, so the demotion keeps it. A SIGXCPU with no realtime thread registered (for
/// example RLIMIT_CPU's soft limit) gets the default action, as without this handler.
extern "C" fn on_sigxcpu(_: libc::c_int) {
    // SAFETY: errno is thread-local and restored below; the rest are raw system calls with
    // arguments on the handler's stack.
    unsafe {
        let errno = *libc::__errno_location();
        let tid = RT_TID.swap(0, Ordering::AcqRel);
        if tid == 0 {
            libc::signal(libc::SIGXCPU, libc::SIG_DFL);
            libc::raise(libc::SIGXCPU);
        } else {
            let param = libc::sched_param { sched_priority: 0 };
            let policy = libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK;
            if libc::syscall(
                libc::SYS_sched_setscheduler,
                libc::c_long::from(tid),
                libc::c_long::from(policy),
                &param as *const libc::sched_param,
            ) == 0
            {
                DEMOTED.store(true, Ordering::Release);
            }
        }
        *libc::__errno_location() = errno;
    }
}

/// Installs [`on_sigxcpu`] once, where SIGXCPU still has its default action. Returns whether
/// Recordbox handles SIGXCPU: an inherited SIG_IGN (the hard limit's SIGKILL then comes without
/// a demotion) or another program's handler counts as not handled, and rtkit is not asked.
pub(crate) fn install_sigxcpu_handler() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(install_sigxcpu_handler_now)
}

/// The installation itself, without remembering the outcome. Async-signal-safe.
fn install_sigxcpu_handler_now() -> bool {
    {
        // SAFETY: sigaction with zeroed, fully initialized structures.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGXCPU, std::ptr::null(), &mut old) != 0 {
                return false;
            }
            if old.sa_sigaction != libc::SIG_DFL {
                return false;
            }
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_sigxcpu as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(libc::SIGXCPU, &action, std::ptr::null_mut()) == 0
        }
    }
}

/// The RLIMIT_RTTIME to set for rtkit, from the current (soft, hard) limits and rtkit's
/// maximum, in microseconds. rtkit requires the hard limit at most its maximum. The soft limit
/// stays below it, so the kernel first sends SIGXCPU (handled: the audio thread is demoted)
/// instead of reaching the hard limit, where it kills the process. `None`: keep the current.
pub(crate) fn rttime_limits(current: (u64, u64), max_us: u64) -> Option<(u64, u64)> {
    let (soft, hard) = current;
    let hard_ok = hard != libc::RLIM_INFINITY && hard <= max_us;
    if hard_ok && soft < hard {
        return None;
    }
    let hard = if hard_ok { hard } else { max_us };
    // Half the hard limit; 0 for a 1 µs hard limit, which still reaches SIGXCPU first.
    Some((hard / 2, hard))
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

    async fn proxy(connection: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
        zbus::Proxy::new(connection, NAME, PATH, NAME).await
    }

    /// rtkit refuses a process without a CPU-time limit for its realtime threads, so lower the
    /// limit to rtkit's maximum when it is higher (or unlimited). This applies to the whole
    /// process: at the hard limit the kernel kills Recordbox, not just the thread. The soft
    /// limit is therefore set lower ([`super::rttime_limits`]) and SIGXCPU must be handled
    /// first ([`super::install_sigxcpu_handler`]), which demotes the audio thread instead.
    fn limit_rttime(max_us: u64) -> Result<(), String> {
        if !super::install_sigxcpu_handler() {
            return Err("cannot handle SIGXCPU, so a CPU-time limit could end the program".into());
        }
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit/setrlimit read and write only `limit`.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_RTTIME, &mut limit) != 0 {
                return Err("cannot read RLIMIT_RTTIME".into());
            }
            let Some((soft, hard)) = super::rttime_limits((limit.rlim_cur, limit.rlim_max), max_us)
            else {
                return Ok(());
            };
            let wanted = libc::rlimit {
                rlim_cur: soft,
                rlim_max: hard,
            };
            if libc::setrlimit(libc::RLIMIT_RTTIME, &wanted) != 0 {
                return Err("cannot set RLIMIT_RTTIME".into());
            }
        }
        Ok(())
    }

    pub(super) fn make_realtime(tid: u32, wanted: i32) -> Result<i32, String> {
        zbus::block_on(async {
            let connection = zbus::Connection::system()
                .await
                .map_err(|e| format!("no system D-Bus: {e}"))?;
            let rtkit = proxy(&connection)
                .await
                .map_err(|e| format!("RealtimeKit unavailable: {e}"))?;
            let max_priority: i32 = rtkit
                .get_property("MaxRealtimePriority")
                .await
                .unwrap_or(20);
            let max_rttime: i64 = rtkit.get_property("RTTimeUSecMax").await.unwrap_or(200_000);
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
                .await
                .map_err(|e| format!("RealtimeKit refused: {e}"))?;
            Ok(priority)
        })
    }

    pub(super) fn make_high_priority(tid: u32, nice: i32) -> Result<(), String> {
        zbus::block_on(async {
            let connection = zbus::Connection::system()
                .await
                .map_err(|e| format!("no system D-Bus: {e}"))?;
            let rtkit = proxy(&connection)
                .await
                .map_err(|e| format!("RealtimeKit unavailable: {e}"))?;
            let min_nice: i32 = rtkit.get_property("MinNiceLevel").await.unwrap_or(-15);
            connection
                .call_method(
                    Some(NAME),
                    PATH,
                    Some(NAME),
                    "MakeThreadHighPriority",
                    &(u64::from(tid), nice.max(min_nice)),
                )
                .await
                .map_err(|e| format!("RealtimeKit refused: {e}"))?;
            Ok(())
        })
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
        let _signals = SIGNALS.lock();
        // Granted where this environment allows realtime (root with CAP_SYS_NICE, an audio
        // group limit), refused otherwise. Either way the thread keeps running.
        let (request, policy) = std::thread::spawn(|| {
            let (request, _) = request_fifo(true, fifo_priority(rtprio_limit()));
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
        assert_eq!(request_fifo(false, 70), (Request::Disabled, 0));
    }

    #[test]
    fn promoting_twice_makes_one_request_and_never_allocates() {
        let _signals = SIGNALS.lock();
        for enabled in [false, true] {
            // On its own thread: where realtime is permitted, the promotion lasts only as long
            // as the thread.
            let (heap_calls, attempted) = std::thread::spawn(move || {
                let mut rt = AudioRealtime {
                    attempted: false,
                    enabled,
                    priority: fifo_priority(rtprio_limit()),
                    generation: UNTRACKED,
                    tid: 0,
                };
                let ((), heap_calls) = crate::rt_guard::forbid_alloc(|| {
                    rt.promote();
                    rt.promote();
                });
                (heap_calls, rt.attempted)
            })
            .join()
            .unwrap();
            assert_eq!(heap_calls, 0, "enabled: {enabled}");
            assert!(attempted);
        }
    }

    #[test]
    fn only_hardware_like_alsa_pcms_are_promoted() {
        use super::pcm_type::*;
        for kind in [HW, LINEAR, ALAW, MULAW, ADPCM, LINEAR_FLOAT, IEC958] {
            assert!(eligible_pcm_type(kind), "{kind}");
        }
        // null spins; ioplug/extplug (PulseAudio, PipeWire) invert priority; the rest can
        // chain to either. dmix is left out as CPAL leaves it out.
        for kind in [
            NULL, IOPLUG, EXTPLUG, PLUG, RATE, ROUTE, COPY, HOOKS, SOFTVOL, DMIX,
        ] {
            assert!(!eligible_pcm_type(kind), "{kind}");
        }
        // The always-defined `null` PCM, where this system's ALSA configuration has it.
        if let Some(kind) = alsa_pcm_type("null") {
            assert_eq!(kind, NULL);
        }
        assert!(alsa_pcm_type("no-such-recordbox-pcm").is_none());
    }

    #[test]
    fn rtkit_limits_keep_the_soft_limit_below_the_hard_one() {
        let inf = libc::RLIM_INFINITY;
        assert_eq!(rttime_limits((inf, inf), 200_000), Some((100_000, 200_000)));
        assert_eq!(
            rttime_limits((300_000, 300_000), 200_000),
            Some((100_000, 200_000))
        );
        // rtkit's own soft = hard setting would reach SIGKILL without a SIGXCPU first.
        assert_eq!(
            rttime_limits((200_000, 200_000), 200_000),
            Some((100_000, 200_000))
        );
        assert_eq!(
            rttime_limits((100_000, 100_000), 200_000),
            Some((50_000, 100_000))
        );
        // Already below rtkit's maximum with a lower soft limit: unchanged.
        assert_eq!(rttime_limits((50_000, 150_000), 200_000), None);
        for current in [(inf, inf), (1, 1), (10, 500_000)] {
            let (soft, hard) = rttime_limits(current, 200_000).unwrap_or(current);
            assert!(soft < hard && hard <= 200_000, "{current:?}");
        }
    }

    /// The SIGXCPU tests share RT_TID, DEMOTED and the process's signal disposition.
    static SIGNALS: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    /// Drops CAP_SYS_NICE from the calling thread's effective set, so a thread of a root test
    /// run behaves like an unprivileged one (capabilities are per thread on Linux).
    fn drop_sys_nice_on_this_thread() {
        #[repr(C)]
        struct Header {
            version: u32,
            pid: i32,
        }
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Data {
            effective: u32,
            permitted: u32,
            inheritable: u32,
        }
        const VERSION_3: u32 = 0x2008_0522;
        const CAP_SYS_NICE: u32 = 23;
        let mut header = Header {
            version: VERSION_3,
            pid: 0,
        };
        let mut data = [Data::default(); 2];
        // SAFETY: capget/capset on the calling thread with version-3 structures.
        unsafe {
            assert_eq!(
                libc::syscall(
                    libc::SYS_capget,
                    &mut header as *mut Header,
                    data.as_mut_ptr()
                ),
                0
            );
            data[0].effective &= !(1 << CAP_SYS_NICE);
            assert_eq!(
                libc::syscall(libc::SYS_capset, &mut header as *mut Header, data.as_ptr()),
                0
            );
        }
    }

    #[test]
    fn sigxcpu_demotes_the_registered_audio_thread_instead_of_ending_the_process() {
        let _signals = SIGNALS.lock();
        assert!(
            install_sigxcpu_handler(),
            "SIGXCPU must be handled before any RLIMIT_RTTIME"
        );
        let (policy, errno) = std::thread::spawn(|| {
            drop_sys_nice_on_this_thread();
            // SCHED_BATCH with SCHED_RESET_ON_FORK stands in for SCHED_FIFO with it, as both
            // promotion paths set it: an unprivileged thread may set the flag, never clear it.
            let param = libc::sched_param { sched_priority: 0 };
            // SAFETY: calling-thread scheduling calls, errno and a thread-directed signal.
            unsafe {
                assert_eq!(
                    libc::sched_setscheduler(
                        0,
                        libc::SCHED_BATCH | libc::SCHED_RESET_ON_FORK,
                        &param
                    ),
                    0
                );
                RT_TID.store(libc::gettid(), Ordering::Release);
                *libc::__errno_location() = 4242;
                libc::raise(libc::SIGXCPU);
                (libc::sched_getscheduler(0), *libc::__errno_location())
            }
        })
        .join()
        .unwrap();
        assert_eq!(
            policy,
            libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK,
            "demoted, keeping the flag it may not clear"
        );
        assert_eq!(errno, 4242, "the handler leaves errno as it found it");
        assert!(take_demotion());
        assert!(!take_demotion(), "reported once");
        assert_eq!(RT_TID.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_failed_demotion_is_not_reported_and_keeps_errno() {
        let _signals = SIGNALS.lock();
        assert!(install_sigxcpu_handler());
        let _ = take_demotion();
        let errno = std::thread::spawn(|| {
            // No such thread: the kernel refuses the change.
            RT_TID.store(i32::MAX, Ordering::Release);
            // SAFETY: errno and a thread-directed signal.
            unsafe {
                *libc::__errno_location() = 4242;
                libc::raise(libc::SIGXCPU);
                *libc::__errno_location()
            }
        })
        .join()
        .unwrap();
        assert_eq!(errno, 4242);
        assert!(!take_demotion(), "nothing was demoted");
    }

    /// Runs `child` in a forked process and returns its wait status. The child may only use
    /// async-signal-safe calls.
    fn in_child(child: fn() -> i32) -> i32 {
        // SAFETY: fork; the child calls only async-signal-safe functions and _exit.
        unsafe {
            let pid = libc::fork();
            assert!(pid >= 0);
            if pid == 0 {
                let no_core = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                libc::setrlimit(libc::RLIMIT_CORE, &no_core);
                libc::_exit(child());
            }
            let mut status = 0;
            assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
            status
        }
    }

    #[test]
    fn a_sigxcpu_without_a_realtime_thread_keeps_its_default_action() {
        let _signals = SIGNALS.lock();
        assert!(install_sigxcpu_handler());
        // For example RLIMIT_CPU's soft limit: the process must still end, as by default.
        let status = in_child(|| {
            RT_TID.store(0, Ordering::Release);
            // SAFETY: async-signal-safe raise in the child.
            unsafe { libc::raise(libc::SIGXCPU) };
            0
        });
        assert!(
            libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGXCPU,
            "status {status:#x}"
        );
    }

    #[test]
    fn an_ignored_or_foreign_sigxcpu_counts_as_not_handled() {
        let _signals = SIGNALS.lock();
        extern "C" fn foreign(_: libc::c_int) {}
        let ignored = in_child(|| {
            // SAFETY: async-signal-safe disposition changes in the child.
            unsafe { libc::signal(libc::SIGXCPU, libc::SIG_IGN) };
            i32::from(install_sigxcpu_handler_now())
        });
        let other = in_child(|| {
            // SAFETY: as above.
            unsafe {
                libc::signal(
                    libc::SIGXCPU,
                    foreign as extern "C" fn(libc::c_int) as libc::sighandler_t,
                )
            };
            i32::from(install_sigxcpu_handler_now())
        });
        let default = in_child(|| {
            // SAFETY: as above.
            unsafe { libc::signal(libc::SIGXCPU, libc::SIG_DFL) };
            i32::from(install_sigxcpu_handler_now())
        });
        for (status, expected, what) in [
            (ignored, 0, "SIG_IGN"),
            (other, 0, "another handler"),
            (default, 1, "default"),
        ] {
            assert!(libc::WIFEXITED(status), "{what}: {status:#x}");
            assert_eq!(libc::WEXITSTATUS(status), expected, "{what}");
        }
    }

    #[test]
    fn only_the_owning_stream_unregisters_its_realtime_thread() {
        let _signals = SIGNALS.lock();
        let rt = AudioRealtime {
            attempted: true,
            enabled: true,
            priority: 20,
            generation: UNTRACKED,
            tid: 777_001,
        };
        RT_TID.store(777_001, Ordering::Release);
        drop(rt);
        assert_eq!(RT_TID.load(Ordering::Acquire), 0);
        // Another stream's thread stays registered.
        let rt = AudioRealtime {
            attempted: true,
            enabled: true,
            priority: 20,
            generation: UNTRACKED,
            tid: 777_002,
        };
        RT_TID.store(777_003, Ordering::Release);
        drop(rt);
        assert_eq!(RT_TID.load(Ordering::Acquire), 777_003);
        // A replacement is probed before the old stream is retired. If opening the new
        // output fails, SIGXCPU must still be able to demote the old callback.
        assert!(AudioRealtime::for_device(
            &crate::audio::exclusive::tests_support::scripted_device("{plain-test-output}")
        )
        .is_none());
        assert_eq!(RT_TID.swap(0, Ordering::AcqRel), 777_003);
    }

    #[test]
    fn the_buffer_hint_reads_inspected_types_without_probing() {
        assert_eq!(inspected_ioplug("{never-opened-output}"), None);
        assert!(
            !PCM_TYPES.lock().contains_key("{never-opened-output}"),
            "reading never probes"
        );
        PCM_TYPES
            .lock()
            .insert("{ioplug-test-output}".into(), Some(pcm_type::IOPLUG));
        PCM_TYPES
            .lock()
            .insert("{hw-test-output}".into(), Some(pcm_type::HW));
        PCM_TYPES
            .lock()
            .insert("{uninspectable-test-output}".into(), None);
        assert_eq!(inspected_ioplug("{ioplug-test-output}"), Some(true));
        assert_eq!(inspected_ioplug("{hw-test-output}"), Some(false));
        assert_eq!(inspected_ioplug("{uninspectable-test-output}"), None);
        // A probe holding the lock is never waited for.
        let held = PCM_TYPES.lock();
        assert_eq!(inspected_ioplug("{ioplug-test-output}"), None);
        drop(held);
    }

    #[test]
    fn each_alsa_output_is_inspected_once() {
        let name = "no-such-recordbox-pcm-cached";
        let before = PCM_PROBES.load(Ordering::Acquire);
        assert_eq!(cached_pcm_type(name), None);
        assert_eq!(cached_pcm_type(name), None);
        assert_eq!(PCM_PROBES.load(Ordering::Acquire) - before, 1);
    }

    #[test]
    fn only_eligible_outputs_get_a_realtime_request() {
        use cpal::traits::DeviceTrait;
        let scripted = |id: &str| -> cpal::Device {
            let device = crate::audio::exclusive::tests_support::scripted_device(id);
            assert_eq!(device.id().unwrap().id(), id);
            device
        };
        assert!(device_eligible(&scripted(TEST_ELIGIBLE_OUTPUT)).is_ok());
        let other = device_eligible(&scripted("{plain-test-output}")).unwrap_err();
        assert!(other.contains("output"), "{other}");
        assert!(AudioRealtime::for_device(&scripted("{plain-test-output}")).is_none());
    }

    #[test]
    fn a_refused_controller_niceness_never_stops_the_worker() {
        // SAFETY: getpriority reads the calling thread's niceness on Linux.
        let (before, after, worked) = std::thread::spawn(|| unsafe {
            *libc::__errno_location() = 0;
            let before = libc::getpriority(libc::PRIO_PROCESS, 0);
            raise_control_thread();
            let after = libc::getpriority(libc::PRIO_PROCESS, 0);
            (before, after, (1..=10).sum::<i32>())
        })
        .join()
        .unwrap();
        assert_eq!(worked, 55, "the worker carries on after the request");
        if disabled() {
            assert_eq!(after, before);
        } else {
            // Granted directly, or refused (rtkit may still raise it later, from its helper).
            assert!(
                after == before || after == (before - 5).max(-20),
                "{before} -> {after}"
            );
        }
    }
}
