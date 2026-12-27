//! Test-only allocator that counts heap allocations, frees and reallocations made by the
//! current thread while it is marked real-time. The audio callback must do none of them
//! (docs/ENGINEERING.md, "The audio callback"): `forbid_alloc` runs a closure the way the
//! callback runs `render_cue` and reports what it did.
//!
//! Only test builds install it (main.rs), so release builds keep the system allocator.
//!
//! `heap_retained` measures what a closure leaves allocated on this thread, so the memory
//! budget (memory_budget.rs, docs/MEMORY.md) can be checked against what the code allocates.
//! `minor_faults` (Linux) counts this thread's page faults, so a test can show that the
//! render path touches no new pages once playback is running (#110).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

pub struct CountingAlloc;

thread_local! {
    // `const` initialisation: reading these never allocates, so the allocator can use them.
    static REALTIME: Cell<bool> = const { Cell::new(false) };
    static EVENTS: Cell<usize> = const { Cell::new(0) };
    // Bytes allocated minus bytes freed by this thread while `heap_retained` runs.
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static NET_BYTES: Cell<isize> = const { Cell::new(0) };
}

#[inline]
fn account(delta: isize) {
    let _ = MEASURING.try_with(|on| {
        if on.get() {
            let _ = NET_BYTES.try_with(|n| n.set(n.get() + delta));
        }
    });
}

#[inline]
fn note() {
    let _ = REALTIME.try_with(|on| {
        if on.get() {
            let _ = EVENTS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: every call forwards to the system allocator with the same arguments; the only
// addition is a thread-local counter that never allocates.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        account(layout.size() as isize);
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        account(layout.size() as isize);
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note();
        account(-(layout.size() as isize));
        // SAFETY: `ptr` came from this allocator, which got it from `System` with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        account(new_size as isize - layout.size() as isize);
        // SAFETY: as for `dealloc`; `new_size` is passed on unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Runs `f` with this thread marked real-time and returns its result with the number of heap
/// allocations, frees and reallocations it made. Other threads are not counted.
pub fn forbid_alloc<R>(f: impl FnOnce() -> R) -> (R, usize) {
    EVENTS.with(|n| n.set(0));
    REALTIME.with(|on| on.set(true));
    let result = f();
    REALTIME.with(|on| on.set(false));
    (result, EVENTS.with(Cell::get))
}

#[test]
fn counts_only_the_marked_thread_and_only_heap_traffic() {
    let mut buffer = vec![0.0f32; 64];
    let ((), stack_only) = forbid_alloc(|| {
        for (i, v) in buffer.iter_mut().enumerate() {
            *v = i as f32;
        }
    });
    assert_eq!(stack_only, 0);
    let (made, heap) = forbid_alloc(|| vec![1u8; 32]);
    assert_eq!(heap, 1, "one allocation");
    let ((), freed) = forbid_alloc(|| drop(made));
    assert_eq!(freed, 1, "one free");
    let other = std::thread::spawn(|| vec![0u8; 8].len());
    let ((), unrelated) = forbid_alloc(|| std::thread::sleep(std::time::Duration::from_millis(5)));
    assert_eq!(other.join().unwrap(), 8);
    assert_eq!(unrelated, 0, "another thread's allocations are not counted");
}

/// Runs `f` and returns its result with the heap bytes it left allocated on this thread
/// (allocations minus frees). Allocations made on other threads are not counted.
pub fn heap_retained<R>(f: impl FnOnce() -> R) -> (R, isize) {
    let outer = MEASURING.with(|on| on.replace(true));
    let start = NET_BYTES.with(Cell::get);
    let result = f();
    let retained = NET_BYTES.with(Cell::get) - start;
    MEASURING.with(|on| on.set(outer));
    (result, retained)
}

/// Minor and major page faults of the calling thread so far.
#[cfg(target_os = "linux")]
pub fn page_faults() -> u64 {
    // SAFETY: getrusage only fills the struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut usage) } != 0 {
        return 0;
    }
    u64::try_from(usage.ru_minflt).unwrap_or(0) + u64::try_from(usage.ru_majflt).unwrap_or(0)
}

#[test]
fn heap_retained_counts_what_stays_allocated_on_this_thread() {
    let (kept, retained) = heap_retained(|| {
        let temporary = vec![0u8; 4096];
        drop(temporary);
        Vec::<u64>::with_capacity(1000)
    });
    assert_eq!(retained, 8000, "the temporary was freed, the result stays");
    let ((), freed) = heap_retained(|| drop(kept));
    assert_eq!(freed, -8000);
    let other = std::thread::spawn(|| vec![0u8; 1 << 20].len());
    let ((), unrelated) = heap_retained(|| {
        other.join().unwrap();
    });
    assert!(
        unrelated.abs() < 4096,
        "another thread's megabyte is not counted ({unrelated})"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn page_faults_count_this_threads_first_touches() {
    let mut pages = Vec::<u8>::with_capacity(64 << 20);
    let before = page_faults();
    // SAFETY: the capacity is reserved and u8 has no invalid values; each page is written
    // before the length covers it.
    unsafe {
        for offset in (0..pages.capacity()).step_by(4096) {
            pages.as_mut_ptr().add(offset).write(1);
        }
        pages.set_len(pages.capacity());
    }
    let touched = page_faults() - before;
    assert!(
        touched >= 1000,
        "64 MiB of fresh pages fault on first touch ({touched})"
    );
    let before = page_faults();
    let sum: u64 = pages.iter().step_by(4096).map(|&b| u64::from(b)).sum();
    assert_eq!(sum, (64 << 20) / 4096);
    assert!(
        page_faults() - before < 16,
        "touched pages do not fault again"
    );
}
