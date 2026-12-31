//! Preferences > Audio > Memory, "Keep loaded tracks in memory" (#110).
//!
//! Best effort: after a deck track or a sampler pad is decoded, and before it can play, its PCM
//! is locked in RAM so the operating system cannot page it out under memory pressure, which would
//! make the output callback fault in the middle of a set.
//!
//! - Linux: `mlock`, within `RLIMIT_MEMLOCK` (the soft limit is raised to the hard limit once).
//! - Windows: the process's working-set minimum is raised by the track's size
//!   (`SetProcessWorkingSetSizeEx`), then the pages are locked (`VirtualLock`).
//! - macOS: nothing more. The decoder has written every page, so they are resident.
//!
//! In all, at most a quarter of installed memory is locked. A refusal is logged once and never
//! stops or delays a load beyond the call itself. A locked range is unlocked before its memory
//! is freed: `Decoded`'s `Drop` calls `release`.

use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const GIB: u64 = 1 << 30;

static ENABLED: AtomicBool = AtomicBool::new(false);
/// Bytes locked now, in `REGIONS`.
static PINNED: AtomicU64 = AtomicU64::new(0);
static REFUSAL_LOGGED: AtomicBool = AtomicBool::new(false);
static REGIONS: Mutex<Vec<Region>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    addr: usize,
    bytes: usize,
}

/// "Keep loaded tracks in memory" when the user has not chosen: off for now. The Windows calls
/// have not run on a Windows machine, and a large lock holds `REGIONS` while a deck unload may
/// wait for it. Once measured, "16 GB" computers (13 GiB reported, allowing for integrated
/// graphics) are the intended default. A saved choice is kept either way.
pub(crate) fn on_by_default(installed: Option<u64>) -> bool {
    let _ = installed;
    false
}

/// The preference, applied to loads from now on. Switching it off unlocks the decks it locked.
pub(crate) fn set_enabled(on: bool) {
    if ENABLED.swap(on, Relaxed) && !on {
        let mut regions = REGIONS.lock();
        for region in regions.drain(..) {
            os::unlock(region.addr, region.bytes);
            PINNED.fetch_sub(region.bytes as u64, Relaxed);
        }
    }
}

/// Whether loads are being kept in memory now.
pub(crate) fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Bytes of deck and sampler audio locked in RAM now.
pub(crate) fn pinned_bytes() -> u64 {
    PINNED.load(Relaxed)
}

/// The most that is locked in all: a quarter of installed memory.
fn limit() -> u64 {
    crate::memory_budget::installed_memory().map_or(0, |ram| ram / 4)
}

/// Keep a deck's or a sampler pad's decoded audio in RAM, if the preference is on (their load
/// workers, after the decode). Returns whether it is locked.
pub(crate) fn pin(samples: &[f32]) -> bool {
    enabled() && pin_within(samples, limit())
}

/// Lock `samples` if the total stays within `limit`, whatever the preference.
pub(crate) fn pin_within(samples: &[f32], limit: u64) -> bool {
    if samples.is_empty() {
        return false;
    }
    let region = Region {
        addr: samples.as_ptr() as usize,
        bytes: std::mem::size_of_val(samples),
    };
    let mut regions = REGIONS.lock();
    if regions.iter().any(|r| r.addr == region.addr) {
        return true;
    }
    let pinned = PINNED.load(Relaxed);
    if pinned.saturating_add(region.bytes as u64) > limit {
        refused(&format!(
            "{} more would exceed the {} Recordbox locks at most (a quarter of installed memory)",
            crate::memory_budget::size(region.bytes as u64),
            crate::memory_budget::size(limit)
        ));
        return false;
    }
    match os::lock(region.addr, region.bytes) {
        Ok(()) => {
            regions.push(region);
            PINNED.fetch_add(region.bytes as u64, Relaxed);
            true
        }
        Err(reason) => {
            refused(&reason);
            false
        }
    }
}

/// Unlock the range starting at `addr` if it is locked: `Decoded` calls this before its
/// samples are freed. Nothing locked costs one atomic load.
pub(crate) fn release(addr: usize) {
    if PINNED.load(Relaxed) == 0 {
        return;
    }
    // Decks are never freed on the output thread (the deck state keeps its reference while a
    // callback reads it). Should a pinned buffer end there all the same, never wait.
    let mut regions = if crate::audio::in_output_callback() {
        match REGIONS.try_lock() {
            Some(regions) => regions,
            None => return,
        }
    } else {
        REGIONS.lock()
    };
    if let Some(i) = regions.iter().position(|r| r.addr == addr) {
        let region = regions.swap_remove(i);
        os::unlock(region.addr, region.bytes);
        PINNED.fetch_sub(region.bytes as u64, Relaxed);
    }
}

fn refused(reason: &str) {
    if !REFUSAL_LOGGED.swap(true, Relaxed) {
        crate::applog::info(format!(
            "Keep loaded tracks in memory: not locked ({reason}). Tracks load and play as usual; this is logged once."
        ));
    }
}

#[cfg(target_os = "linux")]
mod os {
    pub(super) fn lock(addr: usize, bytes: usize) -> Result<(), String> {
        static RAISED: std::sync::Once = std::sync::Once::new();
        RAISED.call_once(|| {
            // SAFETY: getrlimit/setrlimit read and write the plain struct they are given.
            unsafe {
                let mut limit: libc::rlimit = std::mem::zeroed();
                if libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut limit) == 0
                    && limit.rlim_cur < limit.rlim_max
                {
                    limit.rlim_cur = limit.rlim_max;
                    libc::setrlimit(libc::RLIMIT_MEMLOCK, &limit);
                }
            }
        });
        // SAFETY: the range is a live allocation of the caller's; mlock only changes how the
        // kernel keeps its pages.
        if unsafe { libc::mlock(addr as *const libc::c_void, bytes) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        // SAFETY: as above.
        let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
        let allowed = if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut limit) } == 0
            && limit.rlim_cur != libc::RLIM_INFINITY
        {
            format!(
                "; the system lets it lock {} (RLIMIT_MEMLOCK)",
                crate::memory_budget::size(limit.rlim_cur)
            )
        } else {
            String::new()
        };
        Err(format!("mlock: {error}{allowed}"))
    }

    pub(super) fn unlock(addr: usize, bytes: usize) {
        // SAFETY: the range was locked by `lock` and is still allocated (called before free).
        unsafe { libc::munlock(addr as *const libc::c_void, bytes) };
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::Memory::{
        GetProcessWorkingSetSizeEx, SetProcessWorkingSetSizeEx, VirtualLock, VirtualUnlock,
        QUOTA_LIMITS_HARDWS_MAX_DISABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// Soft limits: the minimum is a guarantee the memory manager honours, not a hard cap.
    const SOFT: u32 = QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE;

    fn working_set() -> Option<(usize, usize)> {
        let (mut min, mut max, mut flags) = (0usize, 0usize, 0u32);
        // SAFETY: the three out-pointers are valid locals; the pseudo handle needs no closing.
        (unsafe { GetProcessWorkingSetSizeEx(GetCurrentProcess(), &mut min, &mut max, &mut flags) }
            != 0)
            .then_some((min, max))
    }

    fn set_working_set(min: usize, max: usize) -> bool {
        // SAFETY: plain values; the pseudo handle needs no closing.
        unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), min, max.max(min), SOFT) != 0 }
    }

    fn last_error(call: &str) -> String {
        format!("{call}: {}", std::io::Error::last_os_error())
    }

    pub(super) fn lock(addr: usize, bytes: usize) -> Result<(), String> {
        // VirtualLock can lock no more than the working-set minimum allows: raise it first.
        let (min, max) = working_set().ok_or_else(|| last_error("GetProcessWorkingSetSizeEx"))?;
        let wanted = min.saturating_add(bytes);
        if !set_working_set(wanted, max.max(wanted.saturating_add(64 << 20))) {
            return Err(last_error("SetProcessWorkingSetSizeEx"));
        }
        // SAFETY: the range is a live, committed allocation of the caller's.
        if unsafe { VirtualLock(addr as *const core::ffi::c_void, bytes) } == 0 {
            let error = last_error("VirtualLock");
            set_working_set(min, max);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn unlock(addr: usize, bytes: usize) {
        // SAFETY: the range was locked by `lock` and is still allocated (called before free).
        unsafe { VirtualUnlock(addr as *const core::ffi::c_void, bytes) };
        if let Some((min, max)) = working_set() {
            set_working_set(min.saturating_sub(bytes), max);
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod os {
    // macOS: the decoder has touched every page; there is no unprivileged way to keep them.
    pub(super) fn lock(_addr: usize, _bytes: usize) -> Result<(), String> {
        Err("this system keeps decoded audio in memory without locking it".into())
    }

    pub(super) fn unlock(_addr: usize, _bytes: usize) {}
}

/// Tests that lock memory run one at a time: they read the process's locked total.
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

/// The process's locked memory (`VmLck`), in bytes.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn locked_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let kib = status
                .lines()
                .find_map(|line| line.strip_prefix("VmLck:"))?;
            kib.split_whitespace().next()?.parse::<u64>().ok()
        })
        .unwrap_or(0)
        * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_until_it_has_run_on_windows() {
        // 0.11.11 ships it opt-in: the Windows calls are compiled by CI but have not run on a
        // Windows machine, and a large lock holds `REGIONS` while a deck unload may wait for it.
        for installed in [
            None,
            Some(8 * GIB),
            Some(13 * GIB + GIB / 2),
            Some(32 * GIB),
            Some(128 * GIB),
        ] {
            assert!(!on_by_default(installed), "{installed:?}");
        }
    }

    #[test]
    fn a_refusal_over_the_limit_locks_nothing_and_the_load_goes_on() {
        let _serial = TEST_SERIAL.lock();
        let before = pinned_bytes();
        let audio = crate::audio::Decoded {
            sr: 48_000,
            samples: vec![0.25; 64 * 1024],
            raw_frames: 32 * 1024,
            damaged: 0,
            truncated: false,
        };
        assert!(!pin_within(&audio.samples, 1024), "over a 1 KiB limit");
        assert_eq!(pinned_bytes(), before);
        assert!(!pin_within(&[], u64::MAX), "nothing to lock");
        drop(audio);
        assert_eq!(pinned_bytes(), before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pinned_deck_is_locked_until_its_audio_is_freed() {
        let _serial = TEST_SERIAL.lock();
        // 2 MiB, inside the usual 8 MiB RLIMIT_MEMLOCK of an unprivileged process.
        let frames = 256 * 1024;
        let audio = std::sync::Arc::new(crate::audio::Decoded {
            sr: 48_000,
            samples: vec![0.25; frames * 2],
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        });
        let bytes = (frames * 2 * 4) as u64;
        let (locked, pinned) = (locked_bytes(), pinned_bytes());
        assert!(
            pin_within(&audio.samples, u64::MAX),
            "mlock of 2 MiB within RLIMIT_MEMLOCK"
        );
        assert!(
            pin_within(&audio.samples, u64::MAX),
            "pinning twice is one lock"
        );
        assert_eq!(pinned_bytes(), pinned + bytes);
        assert!(
            locked_bytes() >= locked + bytes,
            "VmLck {} after locking {bytes} more than {locked}",
            locked_bytes()
        );
        let shared = std::sync::Arc::clone(&audio);
        drop(audio);
        assert!(
            locked_bytes() >= locked + bytes,
            "a deck sharing the audio keeps it locked"
        );
        drop(shared);
        assert_eq!(
            pinned_bytes(),
            pinned,
            "unlocked when the last reference went"
        );
        assert!(
            locked_bytes() <= locked + 8192,
            "VmLck {} back to {locked}",
            locked_bytes()
        );
    }
}
