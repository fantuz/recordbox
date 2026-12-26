//! Windows: let a minimized window close (#96).
//!
//! eframe acts on a close request while it draws a frame, and Windows does not
//! draw a minimized window. So WM_CLOSE waited until someone restored the window:
//! "Close window" on the taskbar, a script asking politely or a sign-out seemed
//! to hang. This subclasses the main window so that a close arriving while it is
//! minimized restores it first; the request then reaches winit and eframe as
//! before, and the usual shutdown path runs.
//!
//! It also sees WM_ENDSESSION, which winit ignores: a sign-out, restart or shutdown
//! ends the process after that message, so the final save runs there (exit_request.rs).

use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GetWindowLongPtrW, IsIconic, SetWindowLongPtrW, ShowWindow,
    GWLP_WNDPROC, SW_RESTORE, WM_CLOSE, WM_NCDESTROY, WNDPROC,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window procedure ours replaced; 0 until installed.
static PREVIOUS: AtomicIsize = AtomicIsize::new(0);

/// Subclasses the main window once. Call it from the app's creation callback,
/// on the thread that owns the window.
pub fn install(cc: &eframe::CreationContext<'_>) {
    if PREVIOUS.load(Relaxed) != 0 {
        return;
    }
    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as HWND;
    let ours: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        restore_before_close;
    // SAFETY: hwnd is this process's live main window and this is its thread.
    // PREVIOUS is stored before ours goes in, so ours always has a procedure to
    // pass every message on to.
    unsafe {
        let previous = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if previous == 0 {
            return;
        }
        PREVIOUS.store(previous, Relaxed);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours as isize);
    }
}

unsafe extern "system" fn restore_before_close(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows calls this with a valid window. PREVIOUS was read from that
    // same window, so chaining to it is what Windows would have done without us.
    unsafe {
        if msg == WM_CLOSE && IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        // winit ignores the end of the Windows session, and the process is ended after
        // WM_ENDSESSION returns: save and close the session here (#94).
        if crate::exit_request::classify(msg, wparam) == crate::exit_request::SessionMessage::Ending
        {
            crate::exit_request::end_session();
        }
        let previous = std::mem::transmute::<isize, WNDPROC>(PREVIOUS.load(Relaxed));
        let result = if previous.is_some() {
            CallWindowProcW(previous, hwnd, msg, wparam, lparam)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        };
        // Last message for this HWND. A subsequent eframe window needs its own hook.
        if msg == WM_NCDESTROY {
            PREVIOUS.store(0, Relaxed);
        }
        result
    }
}
