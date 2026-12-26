//! Rayon's global pool and Candle's own workers, which run CPU STEMS separation.
//!
//! Candle 0.11 splits CPU work three ways. Matrix products (gemm), convolutions and sorts
//! run on Rayon's **global** pool, and gemm cuts each product into as many pieces as
//! `candle_core::utils::get_num_threads()` returns (`RAYON_NUM_THREADS`, otherwise the
//! physical core count, or the performance cores on Apple silicon). Large element-wise
//! operations run on Candle's **barrier pool** (`candle-bp-N` threads, sized from
//! `CANDLE_NUM_THREADS`, otherwise the same count), which spins briefly between operations.
//! Candle's private Rayon pool is used only through `Device::with_context`, which Recordbox
//! does not call.
//!
//! Without this module Rayon builds its global pool on first use with one thread per logical
//! CPU, at normal priority on Windows and at whatever priority the first caller had elsewhere.
//! Candle's barrier workers start at normal priority on Windows and raise themselves to
//! `QOS_CLASS_USER_INTERACTIVE` on macOS. A deck separating on the CPU then competes with the
//! audio callback and the interface on every core.
//!
//! [`init_compute_pool`] runs first in `main`. It builds the global pool once, with a bounded
//! size ([`compute_pool_threads`]) and the background compute priority on each thread, and sets
//! `RAYON_NUM_THREADS` to the same size so gemm's split and the barrier pool match it.
//! [`lower_candle_workers_once`] lowers the barrier workers before the first separation.
//! Track analysis keeps its own pool (`rb-analysis-N`); its `rayon::join` runs there.
//!
//! Both kinds of worker serve whichever separation runs. They ask for EcoQoS on Windows while
//! only background work (key detection) uses them, and leave it while a deck separation runs
//! ([`apply_shared_origin`]).

use super::background_priority::{lower_compute_priority_for, shared_compute_origin};
use std::sync::OnceLock;

/// The compute priority for the origin the shared workers serve now.
fn lower_shared_worker() {
    lower_compute_priority_for(shared_compute_origin());
}

/// Bring the shared workers in line with [`shared_compute_origin`] after a deck separation
/// started or ended. Each worker reads the origin when it runs the update, so updates that
/// arrive late or out of order still leave the latest state.
pub(crate) fn apply_shared_origin() {
    #[cfg(test)]
    SHARED_UPDATES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Only Windows has a per-origin difference (EcoQoS); elsewhere the priority is the same.
    #[cfg(windows)]
    {
        if compute_pool().is_some_and(|pool| pool.built) {
            rayon::spawn_broadcast(|_| lower_shared_worker());
        }
        if CANDLE_LOWERED.is_completed() {
            // Waits for an element-wise operation of another separation to finish, if any.
            candle_core::utils::barrier_pool().execute(|_| lower_shared_worker());
        }
    }
}

#[cfg(test)]
pub(crate) static SHARED_UPDATES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The pool as configured at startup, for `--stems-status` and the playback soak.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ComputePool {
    pub threads: usize,
    pub logical: usize,
    /// What Candle would have used: physical (or performance) cores, or `RAYON_NUM_THREADS`.
    pub candle_default: usize,
    /// `RAYON_NUM_THREADS` was already set, and is kept.
    pub user_override: bool,
    /// False when something started Rayon's global pool first; it then keeps Rayon's defaults.
    pub built: bool,
}

static POOL: OnceLock<ComputePool> = OnceLock::new();

/// Threads for Rayon's global pool and Candle's split of each operation.
///
/// Leave one logical CPU free on machines with up to four (the audio callback), and two on
/// larger ones (the audio callback and the interface thread, which also draws the waveforms).
/// Never exceed Candle's own default, the physical or performance core count, because SMT
/// siblings add little to gemm and only widen the contention. Never below one. An explicit
/// `RAYON_NUM_THREADS` is the user's choice and is kept as is.
pub(crate) fn compute_pool_threads(
    logical: usize,
    candle_default: usize,
    user: Option<usize>,
) -> usize {
    if let Some(threads) = user {
        return threads.max(1);
    }
    let reserve = if logical > 4 { 2 } else { 1 };
    logical.saturating_sub(reserve).min(candle_default).max(1)
}

/// Worker threads named `rb-compute-N`, each lowered to the background compute priority
/// before it takes any work.
pub(crate) fn compute_pool_builder(threads: usize) -> rayon::ThreadPoolBuilder {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("rb-compute-{i}"))
        .start_handler(|_| lower_shared_worker())
}

/// Configure the global pool. Call it first in `main`, before any other thread starts: it
/// sets `RAYON_NUM_THREADS` for the process (Candle reads it on every matrix product).
pub(crate) fn init_compute_pool() -> ComputePool {
    let user = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&n| n > 0);
    let logical = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    // Read before the variable is set below.
    let candle_default = candle_core::utils::get_num_threads();
    let threads = compute_pool_threads(logical, candle_default, user);
    if user.is_none() {
        std::env::set_var("RAYON_NUM_THREADS", threads.to_string());
    }
    let built = compute_pool_builder(threads).build_global().is_ok();
    *POOL.get_or_init(|| ComputePool {
        threads,
        logical,
        candle_default,
        user_override: user.is_some(),
        built,
    })
}

pub(crate) fn compute_pool() -> Option<ComputePool> {
    POOL.get().copied()
}

/// One line for `--stems-status`.
pub(crate) fn compute_pool_summary() -> String {
    match compute_pool() {
        Some(pool) if pool.built => format!(
            "CPU separation threads: {} of {} logical CPUs, below normal priority{} (Candle default {})",
            pool.threads, pool.logical,
            if pool.user_override { ", set by RAYON_NUM_THREADS" } else { "" },
            pool.candle_default,
        ),
        Some(pool) => format!("CPU separation threads: Rayon's defaults; the global pool started before Recordbox could size it ({} requested)", pool.threads),
        None => "CPU separation threads: Rayon's defaults (pool not configured)".into(),
    }
}

/// Run the shared compute priority on every Candle barrier worker. The calling thread takes
/// part too, so call it from a separation thread that is already lowered.
pub(crate) fn lower_candle_workers() {
    // Every worker runs the closure once per call, and so does the calling thread.
    candle_core::utils::barrier_pool().execute(|_| lower_shared_worker());
}

static CANDLE_LOWERED: std::sync::Once = std::sync::Once::new();

/// [`lower_candle_workers`] once per process, before the first CPU separation.
pub(crate) fn lower_candle_workers_once() {
    CANDLE_LOWERED.call_once(lower_candle_workers);
}

#[cfg(test)]
mod tests {
    use super::super::background_priority::{deck_compute, lower_compute_priority};
    use super::*;

    #[test]
    fn pool_size_leaves_cores_for_audio_and_interface() {
        let cases = [
            // (logical, Candle default, RAYON_NUM_THREADS) -> threads
            ((1, 1, None), 1),
            ((2, 2, None), 1),
            ((2, 1, None), 1),
            ((4, 2, None), 2),
            ((4, 4, None), 3),
            ((6, 6, None), 4),
            ((8, 4, None), 4),
            ((8, 8, None), 6),
            ((16, 8, None), 8),
            // A hybrid laptop: 2 performance cores with SMT and 8 efficiency cores.
            ((12, 10, None), 10),
            // A container limited to two CPUs on an eight-core host.
            ((2, 8, None), 1),
            ((0, 0, None), 1),
            ((8, 4, Some(8)), 8),
            ((2, 2, Some(16)), 16),
        ];
        for ((logical, candle, user), expected) in cases {
            assert_eq!(
                compute_pool_threads(logical, candle, user),
                expected,
                "logical {logical}, Candle {candle}, user {user:?}"
            );
        }
    }

    fn thread_name() -> String {
        std::thread::current().name().unwrap_or_default().to_owned()
    }

    #[test]
    fn compute_pool_threads_are_named_and_lowered() {
        let pool = compute_pool_builder(2).build().unwrap();
        let seen = pool.broadcast(|_| (thread_name(), priority()));
        assert_eq!(seen.len(), 2);
        for (name, priority) in seen {
            assert!(name.starts_with("rb-compute-"), "{name}");
            assert_eq!(priority, expected_priority(), "{name}");
        }
    }

    /// Candle's barrier workers are created by whichever thread runs the first large
    /// element-wise operation. Created by an ordinary thread here, they must still end up at
    /// the compute priority.
    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn candle_barrier_workers_run_at_the_compute_priority() {
        let pool = candle_core::utils::barrier_pool();
        std::thread::spawn(|| {
            lower_compute_priority();
            lower_candle_workers();
        })
        .join()
        .unwrap();
        let seen = std::thread::spawn(move || {
            lower_compute_priority();
            let seen = parking_lot::Mutex::new(Vec::new());
            pool.execute(|tid| seen.lock().push((tid, priority())));
            seen.into_inner()
        })
        .join()
        .unwrap();
        assert_eq!(seen.len(), pool.n_workers() + 1);
        for (tid, priority) in seen {
            assert_eq!(priority, expected_priority(), "barrier worker {tid}");
        }
    }

    #[cfg(target_os = "linux")]
    fn priority() -> i32 {
        super::super::background_priority::tests::thread_nice()
    }

    #[cfg(target_os = "linux")]
    fn expected_priority() -> i32 {
        (super::super::background_priority::tests::main_thread_nice() + 5).min(19)
    }

    #[cfg(windows)]
    fn priority() -> i32 {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};
        // SAFETY: the pseudo-handle of the calling thread is always valid.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    #[cfg(windows)]
    fn expected_priority() -> i32 {
        windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL
    }

    // macOS QoS classes are not compared here; the names and count still are.
    #[cfg(not(any(target_os = "linux", windows)))]
    fn priority() -> i32 {
        0
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn expected_priority() -> i32 {
        0
    }

    /// The first deck separation and the end of the last one each update the shared workers
    /// once; nested or overlapping ones do not.
    #[test]
    fn deck_separations_update_the_shared_workers_at_the_edges() {
        use std::sync::atomic::Ordering::Relaxed;
        let _serial = super::super::background_priority::tests::DECK_TEST_LOCK.lock();
        let before = SHARED_UPDATES.load(Relaxed);
        std::thread::spawn(move || {
            let first = deck_compute();
            assert_eq!(SHARED_UPDATES.load(Relaxed), before + 1);
            let second = deck_compute();
            drop(second);
            assert_eq!(SHARED_UPDATES.load(Relaxed), before + 1);
            drop(first);
            assert_eq!(SHARED_UPDATES.load(Relaxed), before + 2);
        })
        .join()
        .unwrap();
    }
}
