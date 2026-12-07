//! Test-only allocator that counts heap allocations, frees and reallocations made by the
//! current thread while it is marked real-time. The audio callback must do none of them
//! (docs/ENGINEERING.md, "The audio callback"): `forbid_alloc` runs a closure the way the
//! callback runs `render_cue` and reports what it did.
//!
//! Only test builds install it (main.rs), so release builds keep the system allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

pub struct CountingAlloc;

thread_local! {
    // `const` initialisation: reading these never allocates, so the allocator can use them.
    static REALTIME: Cell<bool> = const { Cell::new(false) };
    static EVENTS: Cell<usize> = const { Cell::new(0) };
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
        // SAFETY: forwarded unchanged; the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note();
        // SAFETY: `ptr` came from this allocator, which got it from `System` with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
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
