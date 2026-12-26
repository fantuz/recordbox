//! Best-effort scheduling for background threads. Audio and UI threads keep their priority.
//!
//! - [`lower_background_priority`] is for I/O workers (database saves, the recordings list).
//! - [`lower_compute_priority`] is for CPU-heavy analysis and STEMS threads, including the
//!   shared Rayon pool and Candle's workers. It does the same and, on Windows, also turns on
//!   EcoQoS (execution-speed power throttling), which places the thread on efficiency cores
//!   of a hybrid CPU and lowers its clock. Database writers stay out of EcoQoS: SQLCipher
//!   encrypts pages on the CPU while it holds the write lock.

#[cfg(windows)]
pub(crate) fn lower_background_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

#[cfg(target_os = "macos")]
pub(crate) fn lower_background_priority() {
    use libc::{pthread_set_qos_class_self_np, qos_class_t::QOS_CLASS_UTILITY};
    unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
}

/// Linux: five steps nicer than the main thread. Niceness belongs to each thread and new
/// threads inherit their creator's, so a fixed `nice(5)` would stack: an STFT thread started
/// by a lowered STEMS thread would end at 10 or 15. A thread that already runs at or below the
/// target (inherited, or a user's `nice`) keeps its niceness.
#[cfg(target_os = "linux")]
pub(crate) fn lower_background_priority() {
    // SAFETY: getpriority/setpriority read and change niceness only. On Linux `who == 0` is
    // the calling thread and the process id is the main thread. errno is thread-local.
    unsafe {
        *libc::__errno_location() = 0;
        let main = libc::getpriority(libc::PRIO_PROCESS, libc::getpid() as libc::id_t);
        let main_ok = *libc::__errno_location() == 0;
        let current = libc::getpriority(libc::PRIO_PROCESS, 0);
        if !main_ok || *libc::__errno_location() != 0 {
            libc::nice(BACKGROUND_NICE);
            return;
        }
        if let Some(target) = background_nice(main, current) {
            libc::setpriority(libc::PRIO_PROCESS, 0, target);
        }
    }
}

#[cfg(target_os = "linux")]
const BACKGROUND_NICE: i32 = 5;

/// The niceness to set, if any: the main thread's plus five, capped at 19, and never lower
/// (higher priority) than the thread already has.
#[cfg(target_os = "linux")]
fn background_nice(main: i32, current: i32) -> Option<i32> {
    let target = main.saturating_add(BACKGROUND_NICE).min(19);
    (current < target).then_some(target)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn lower_background_priority() {}

/// Analysis and STEMS threads: [`lower_background_priority`], plus EcoQoS on Windows.
pub(crate) fn lower_compute_priority() {
    lower_background_priority();
    #[cfg(windows)]
    request_eco_qos();
}

/// `THREAD_POWER_THROTTLING_STATE` for EcoQoS, as plain numbers so its meaning is tested on
/// every platform. The control mask selects execution-speed throttling and the state mask
/// turns it on; a zero state mask would ask for the opposite (HighQoS).
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PowerThrottling {
    version: u32,
    control: u32,
    state: u32,
}

#[cfg(any(windows, test))]
const ECO_QOS: PowerThrottling = PowerThrottling {
    version: 1, // THREAD_POWER_THROTTLING_CURRENT_VERSION
    control: 1, // THREAD_POWER_THROTTLING_EXECUTION_SPEED
    state: 1,
};

/// EcoQoS for the calling thread (`SetThreadInformation(ThreadPowerThrottling)`). Windows
/// may refuse it on older builds; the thread then keeps only its lowered priority.
#[cfg(windows)]
fn request_eco_qos() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadInformation, ThreadPowerThrottling,
        THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        THREAD_POWER_THROTTLING_STATE,
    };
    const _: () = assert!(
        ECO_QOS.version == THREAD_POWER_THROTTLING_CURRENT_VERSION
            && ECO_QOS.control == THREAD_POWER_THROTTLING_EXECUTION_SPEED
            && ECO_QOS.state == THREAD_POWER_THROTTLING_EXECUTION_SPEED
    );
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: ECO_QOS.version,
        ControlMask: ECO_QOS.control,
        StateMask: ECO_QOS.state,
    };
    // SAFETY: the pseudo-handle of the calling thread is always valid, and `state` is a live
    // THREAD_POWER_THROTTLING_STATE whose exact size is passed.
    unsafe {
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            std::ptr::from_ref(&state).cast(),
            std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        ) != 0
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// `THREAD_POWER_THROTTLING_EXECUTION_SPEED` and `THREAD_POWER_THROTTLING_CURRENT_VERSION`
    /// in windows-sys 0.101 (`Win32::System::Threading`).
    const EXECUTION_SPEED: u32 = 1;

    #[test]
    fn eco_qos_turns_execution_speed_throttling_on() {
        assert_eq!(
            ECO_QOS,
            PowerThrottling {
                version: 1,
                control: EXECUTION_SPEED,
                state: EXECUTION_SPEED
            }
        );
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn thread_nice() -> i32 {
        // SAFETY: getpriority reads the calling thread's niceness (Linux priorities are per thread).
        unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn main_thread_nice() -> i32 {
        // SAFETY: the main thread's id is the process id on Linux.
        unsafe { libc::getpriority(libc::PRIO_PROCESS, libc::getpid() as libc::id_t) }
    }

    /// A worker started by a lowered thread inherits its niceness. Lowering it again, or
    /// lowering the same thread twice, must not push it further down: STEMS starts STFT
    /// threads from its already lowered threads.
    #[cfg(target_os = "linux")]
    #[test]
    fn nested_background_threads_are_lowered_once() {
        let expected = (main_thread_nice() + 5).min(19);
        let (outer, inner, again, compute) = std::thread::spawn(|| {
            lower_background_priority();
            let outer = thread_nice();
            let inner = std::thread::spawn(|| {
                lower_background_priority();
                thread_nice()
            })
            .join()
            .unwrap();
            lower_background_priority();
            let again = thread_nice();
            lower_compute_priority();
            (outer, inner, again, thread_nice())
        })
        .join()
        .unwrap();
        assert_eq!(
            (outer, inner, again, compute),
            (expected, expected, expected, expected)
        );
    }

    /// A worker that already runs below the target (a user-chosen `nice`) is never raised.
    #[cfg(target_os = "linux")]
    #[test]
    fn background_niceness_never_raises_a_thread() {
        assert_eq!(background_nice(0, 0), Some(5));
        assert_eq!(background_nice(0, 5), None);
        assert_eq!(background_nice(0, 12), None);
        assert_eq!(background_nice(10, 10), Some(15));
        assert_eq!(background_nice(16, 16), Some(19));
        assert_eq!(background_nice(19, 19), None);
        assert_eq!(background_nice(-5, 0), None);
        assert_eq!(background_nice(-5, -5), Some(0));
    }

    #[cfg(windows)]
    #[test]
    fn compute_threads_run_below_normal_with_eco_qos_requested() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_POWER_THROTTLING_CURRENT_VERSION,
            THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_PRIORITY_BELOW_NORMAL,
        };
        assert_eq!(ECO_QOS.version, THREAD_POWER_THROTTLING_CURRENT_VERSION);
        assert_eq!(ECO_QOS.control, THREAD_POWER_THROTTLING_EXECUTION_SPEED);
        let (priority, eco) = std::thread::spawn(|| {
            let eco = request_eco_qos();
            lower_compute_priority();
            // SAFETY: the pseudo-handle of the calling thread is always valid.
            (unsafe { GetThreadPriority(GetCurrentThread()) }, eco)
        })
        .join()
        .unwrap();
        // EcoQoS is best effort (older builds can refuse it); the priority must hold either way.
        println!("EcoQoS accepted: {eco}");
        assert_eq!(priority, THREAD_PRIORITY_BELOW_NORMAL);
    }
}
