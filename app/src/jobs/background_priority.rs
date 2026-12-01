//! Best-effort scheduling for dedicated analysis threads. Audio and UI threads keep their priority.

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

#[cfg(target_os = "linux")]
pub(crate) fn lower_background_priority() {
    // Linux niceness belongs to the calling thread. A positive increment also respects a
    // worker that inherited a lower priority from its parent.
    unsafe { libc::nice(5) };
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn lower_background_priority() {}
