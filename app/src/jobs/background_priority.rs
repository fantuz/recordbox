//! Best-effort scheduling for background threads. Audio and UI threads keep their priority.
//!
//! - [`lower_background_priority`] is for I/O workers (database saves, the recordings list).
//! - [`lower_compute_priority`] is for CPU-heavy analysis and STEMS threads, including the
//!   shared Rayon pool and Candle's workers. It does the same and, on Windows, also turns on
//!   EcoQoS (execution-speed power throttling), which places the thread on efficiency cores
//!   of a hybrid CPU and lowers its clock. Database writers stay out of EcoQoS: SQLCipher
//!   encrypts pages on the CPU while it holds the write lock.
//! - A separation started from a deck is waited for by the DJ. Its thread holds
//!   [`deck_compute`]: it and the threads it starts keep the lowered priority without EcoQoS,
//!   as before 0.11.10, and while any deck separation runs the shared Rayon and Candle workers
//!   leave EcoQoS too. Analysis and other background work keep EcoQoS.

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

/// Who is waiting for CPU-heavy work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ComputeOrigin {
    /// Analysis, key and vocal detection and other work nobody watches: EcoQoS on Windows.
    #[default]
    Background,
    /// A separation started from a deck: lowered priority without EcoQoS.
    Deck,
}

impl ComputeOrigin {
    /// Whether threads doing this work ask Windows for EcoQoS.
    pub(crate) fn eco_qos(self) -> bool {
        self == Self::Background
    }
}

thread_local! {
    static ORIGIN: std::cell::Cell<ComputeOrigin> = const { std::cell::Cell::new(ComputeOrigin::Background) };
}

/// The work the calling thread does. Threads it starts must be given this with
/// [`enter_compute`]: thread-locals are not inherited.
pub(crate) fn compute_origin() -> ComputeOrigin {
    ORIGIN.with(std::cell::Cell::get)
}

/// Analysis and STEMS threads: [`lower_background_priority`], plus EcoQoS on Windows unless
/// the calling thread works for a deck.
pub(crate) fn lower_compute_priority() {
    lower_compute_priority_for(compute_origin());
}

/// A thread started for work of `origin`, such as an STFT helper of a deck separation:
/// remember the origin for the threads it starts and lower its priority accordingly.
pub(crate) fn enter_compute(origin: ComputeOrigin) {
    ORIGIN.with(|o| o.set(origin));
    lower_compute_priority_for(origin);
}

pub(crate) fn lower_compute_priority_for(origin: ComputeOrigin) {
    lower_background_priority();
    #[cfg(windows)]
    set_eco_qos(origin.eco_qos());
    #[cfg(not(windows))]
    let _ = origin;
}

/// Deck separations running now. The shared separation threads leave EcoQoS while any runs.
#[derive(Debug, Default)]
pub(crate) struct DeckSeparations {
    active: usize,
}

impl DeckSeparations {
    /// Count one more. True when the shared threads must leave EcoQoS.
    pub(crate) fn begin(&mut self) -> bool {
        self.active += 1;
        self.active == 1
    }

    /// Count one fewer. True when the shared threads can return to EcoQoS.
    pub(crate) fn end(&mut self) -> bool {
        let last = self.active == 1;
        self.active = self.active.saturating_sub(1);
        last
    }

    pub(crate) fn origin(&self) -> ComputeOrigin {
        if self.active > 0 {
            ComputeOrigin::Deck
        } else {
            ComputeOrigin::Background
        }
    }
}

static DECK_SEPARATIONS: parking_lot::Mutex<DeckSeparations> =
    parking_lot::Mutex::new(DeckSeparations { active: 0 });

/// The origin the shared Rayon and Candle workers serve now.
pub(crate) fn shared_compute_origin() -> ComputeOrigin {
    DECK_SEPARATIONS.lock().origin()
}

/// Held by the thread of a deck separation for as long as it runs.
#[must_use = "the deck separation ends when this is dropped"]
pub(crate) struct DeckCompute {
    previous: ComputeOrigin,
}

/// Mark the calling thread as a deck separation and lower it without EcoQoS. The first
/// one takes the shared workers out of EcoQoS until the last one ends.
pub(crate) fn deck_compute() -> DeckCompute {
    let previous = compute_origin();
    enter_compute(ComputeOrigin::Deck);
    let first = DECK_SEPARATIONS.lock().begin();
    if first {
        super::compute_pool::apply_shared_origin();
    }
    DeckCompute { previous }
}

impl Drop for DeckCompute {
    fn drop(&mut self) {
        let last = DECK_SEPARATIONS.lock().end();
        if last {
            super::compute_pool::apply_shared_origin();
        }
        ORIGIN.with(|o| o.set(self.previous));
    }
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

/// No control bits: Windows manages the thread's power throttling itself, as for any thread
/// that never asked. This undoes [`ECO_QOS`] without asking for HighQoS.
#[cfg(any(windows, test))]
const SYSTEM_QOS: PowerThrottling = PowerThrottling {
    version: 1,
    control: 0,
    state: 0,
};

#[cfg(any(windows, test))]
fn power_throttling(eco: bool) -> PowerThrottling {
    if eco {
        ECO_QOS
    } else {
        SYSTEM_QOS
    }
}

/// EcoQoS for the calling thread, or back to Windows' own choice
/// (`SetThreadInformation(ThreadPowerThrottling)`). Windows may refuse it on older builds; the
/// thread then keeps only its lowered priority.
#[cfg(windows)]
fn set_eco_qos(eco: bool) -> bool {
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
    let wanted = power_throttling(eco);
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: wanted.version,
        ControlMask: wanted.control,
        StateMask: wanted.state,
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

    /// Tests that start deck separations share one counter: run them one at a time.
    pub(crate) static DECK_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    /// `THREAD_POWER_THROTTLING_EXECUTION_SPEED` and `THREAD_POWER_THROTTLING_CURRENT_VERSION`
    /// in windows-sys 0.101 (`Win32::System::Threading`).
    const EXECUTION_SPEED: u32 = 1;

    #[test]
    fn deck_separations_skip_eco_qos_and_background_work_keeps_it() {
        assert!(ComputeOrigin::Background.eco_qos());
        assert!(!ComputeOrigin::Deck.eco_qos());
        assert_eq!(ComputeOrigin::default(), ComputeOrigin::Background);
        // Leaving EcoQoS hands the thread back to Windows; it does not ask for HighQoS.
        assert_eq!(power_throttling(true), ECO_QOS);
        assert_eq!(
            power_throttling(false),
            PowerThrottling {
                version: 1,
                control: 0,
                state: 0
            }
        );
    }

    #[test]
    fn shared_workers_follow_the_running_deck_separations() {
        let mut running = DeckSeparations::default();
        assert_eq!(running.origin(), ComputeOrigin::Background);
        assert!(
            running.begin(),
            "the first deck separation switches the shared workers"
        );
        assert!(!running.begin(), "a second one changes nothing");
        assert_eq!(running.origin(), ComputeOrigin::Deck);
        assert!(!running.end());
        assert_eq!(running.origin(), ComputeOrigin::Deck);
        assert!(running.end(), "the last one switches them back");
        assert_eq!(running.origin(), ComputeOrigin::Background);
        assert!(!running.end(), "an extra end is ignored");
        assert_eq!(running.origin(), ComputeOrigin::Background);
    }

    /// The thread of a deck separation and the helpers it starts work for the deck until the
    /// guard is dropped. Other threads keep their background origin.
    #[test]
    fn deck_compute_marks_its_thread_and_the_helpers_it_starts() {
        let _serial = DECK_TEST_LOCK.lock();
        let (inside, helper, shared, after) = std::thread::spawn(|| {
            assert_eq!(compute_origin(), ComputeOrigin::Background);
            let guard = deck_compute();
            let inside = compute_origin();
            let origin = compute_origin();
            let helper = std::thread::spawn(move || {
                enter_compute(origin);
                compute_origin()
            })
            .join()
            .unwrap();
            let shared = shared_compute_origin();
            drop(guard);
            (inside, helper, shared, compute_origin())
        })
        .join()
        .unwrap();
        assert_eq!(
            (inside, helper, shared, after),
            (
                ComputeOrigin::Deck,
                ComputeOrigin::Deck,
                ComputeOrigin::Deck,
                ComputeOrigin::Background
            )
        );
        let other = std::thread::spawn(compute_origin).join().unwrap();
        assert_eq!(other, ComputeOrigin::Background);
    }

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

    /// A deck separation keeps the background niceness: only EcoQoS is left out.
    #[cfg(target_os = "linux")]
    #[test]
    fn deck_separations_keep_the_lowered_priority() {
        let _serial = DECK_TEST_LOCK.lock();
        let expected = (main_thread_nice() + 5).min(19);
        let nice = std::thread::spawn(|| {
            let _deck = deck_compute();
            thread_nice()
        })
        .join()
        .unwrap();
        assert_eq!(nice, expected);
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
            let eco = set_eco_qos(true);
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

    /// The calling thread's power throttling, if Windows reports it.
    #[cfg(windows)]
    fn throttling() -> Option<(u32, u32)> {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadInformation, ThreadPowerThrottling,
            THREAD_POWER_THROTTLING_STATE,
        };
        let mut state = THREAD_POWER_THROTTLING_STATE {
            Version: ECO_QOS.version,
            ControlMask: 0,
            StateMask: 0,
        };
        // SAFETY: the pseudo-handle of the calling thread is always valid, and `state` is a
        // live THREAD_POWER_THROTTLING_STATE whose exact size is passed.
        let ok = unsafe {
            GetThreadInformation(
                GetCurrentThread(),
                ThreadPowerThrottling,
                std::ptr::from_mut(&mut state).cast(),
                std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
            )
        } != 0;
        ok.then_some((state.ControlMask, state.StateMask))
    }

    /// Windows CI: a deck separation runs below normal without EcoQoS, background work with it
    /// where Windows accepts it, and a thread leaving EcoQoS has no control bits left.
    #[cfg(windows)]
    #[test]
    fn deck_separations_run_below_normal_without_eco_qos() {
        let _serial = DECK_TEST_LOCK.lock();
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let (deck_priority, deck, background, eco, released) = std::thread::spawn(|| {
            lower_compute_priority();
            let background = throttling();
            let eco = set_eco_qos(true);
            let guard = deck_compute();
            // SAFETY: the pseudo-handle of the calling thread is always valid.
            let deck_priority = unsafe { GetThreadPriority(GetCurrentThread()) };
            let deck = throttling();
            drop(guard);
            let _ = set_eco_qos(false);
            (deck_priority, deck, background, eco, throttling())
        })
        .join()
        .unwrap();
        println!("background {background:?}, deck {deck:?}, released {released:?}, EcoQoS accepted: {eco}");
        assert_eq!(deck_priority, THREAD_PRIORITY_BELOW_NORMAL);
        if let Some((control, _)) = deck {
            assert_eq!(control, 0, "a deck separation must not keep EcoQoS");
        }
        if let (true, Some(background)) = (eco, background) {
            assert_eq!(background, (ECO_QOS.control, ECO_QOS.state));
        }
        if let Some((control, _)) = released {
            assert_eq!(control, 0);
        }
    }
}
