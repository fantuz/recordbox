//! OpenGL debug output for the window's context (#97).
//!
//! NVIDIA's Windows OpenGL driver (nvoglv64.dll) keeps host memory for buffer uploads on
//! workstation GPUs (reported on the RTX A2000 Laptop, RTX A1000, Quadro P4000 and P620, from
//! driver 572.83 on) unless GL debug output is enabled or the context is a debug context
//! (<https://forums.developer.nvidia.com/t/quadro-card-memory-leak-under-per-frame-vbo-churn/349313>).
//! egui re-specifies its vertex and index buffers for every mesh, about 300 uploads and
//! 0.9 MiB a frame with the demo library at 1280 x 960. The A2000 laptop in #97 grew by
//! 35 MB/s while drawing, and not at all while paused or with the Intel GPU.
//!
//! Enabling debug output is the reported workaround. It is turned on for NVIDIA's OpenGL driver
//! on Windows; `RECORDBOX_GL_DEBUG_OUTPUT=0` turns it off and `=1` turns it on anywhere, for
//! comparison measurements (`packaging/memory_growth.py`). Notifications are disabled, so the
//! driver only reports errors, undefined behaviour and performance warnings, which the
//! callback counts. The app log reports new counts once a minute.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

const ENV: &str = "RECORDBOX_GL_DEBUG_OUTPUT";

const DEBUG_SEVERITY_HIGH: u32 = 0x9146;
const DEBUG_SEVERITY_MEDIUM: u32 = 0x9147;
const DEBUG_SEVERITY_LOW: u32 = 0x9148;
const DEBUG_SEVERITY_NOTIFICATION: u32 = 0x826B;
const DONT_CARE: u32 = 0x1100;
const DEBUG_OUTPUT: u32 = 0x92E0;

/// Messages by severity: high, medium, low. Written by the driver's callback (any thread).
static MESSAGES: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
/// The id of the most recent high-severity message, for the log.
static LAST_HIGH_ID: AtomicU32 = AtomicU32::new(0);
/// Counts the app log has already reported.
static REPORTED: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// Whether this context should have debug output: NVIDIA's driver on Windows, unless the
/// environment says otherwise. `vendor` is GL_VENDOR.
pub(crate) fn wanted(windows: bool, vendor: &str, setting: Option<&str>) -> bool {
    match setting.map(str::trim) {
        Some("0" | "off" | "false") => false,
        Some("1" | "on" | "true") => true,
        _ => windows && vendor.to_ascii_lowercase().contains("nvidia"),
    }
}

/// KHR_debug: core in OpenGL 4.3 and OpenGL ES 3.2, or the extension.
pub(crate) fn supported(major: u32, minor: u32, embedded: bool, extension: bool) -> bool {
    let core = if embedded {
        (major, minor) >= (3, 2)
    } else {
        (major, minor) >= (4, 3)
    };
    core || extension
}

/// GLDEBUGPROC. The driver can call it on any of its threads, so it only counts: no
/// allocation, locks, logging or unwinding.
extern "system" fn on_message(
    _source: u32,
    _kind: u32,
    id: u32,
    severity: u32,
    _length: i32,
    _message: *const std::ffi::c_char,
    _user: *mut std::ffi::c_void,
) {
    let slot = match severity {
        DEBUG_SEVERITY_HIGH => {
            LAST_HIGH_ID.store(id, Relaxed);
            0
        }
        DEBUG_SEVERITY_MEDIUM => 1,
        DEBUG_SEVERITY_LOW => 2,
        _ => return,
    };
    MESSAGES[slot].fetch_add(1, Relaxed);
}

type DebugCallback =
    extern "system" fn(u32, u32, u32, u32, i32, *const std::ffi::c_char, *mut std::ffi::c_void);
type DebugMessageCallback =
    unsafe extern "system" fn(Option<DebugCallback>, *const std::ffi::c_void);
type DebugMessageControl = unsafe extern "system" fn(u32, u32, u32, i32, *const u32, u8);

/// Turns debug output on for the window's OpenGL context when `wanted` says so, and returns
/// the line for stderr and the app log. eframe makes the context current before it creates
/// the app, so this runs on the thread that owns it.
pub(crate) fn install(cc: &eframe::CreationContext<'_>) -> Option<String> {
    use eframe::glow::HasContext;
    let gl = cc.gl.as_ref()?;
    // SAFETY: the context is current (see above); GL_VENDOR is an OpenGL 1.1 string query.
    let vendor = unsafe { gl.get_parameter_string(eframe::glow::VENDOR) };
    if !wanted(cfg!(windows), &vendor, std::env::var(ENV).ok().as_deref()) {
        return None;
    }
    let version = gl.version();
    let extension = gl.supported_extensions().contains("GL_KHR_debug");
    if !supported(version.major, version.minor, version.is_embedded, extension) {
        return Some(format!("renderer: OpenGL debug output unavailable (OpenGL {}.{}, no KHR_debug); NVIDIA host memory may grow while drawing (#97)", version.major, version.minor));
    }
    let lookup = |name: &std::ffi::CStr| {
        cc.get_proc_address
            .map_or(std::ptr::null(), |get| get(name))
    };
    let (callback, control) = if version.is_embedded && !(version.major, version.minor).ge(&(3, 2))
    {
        (
            lookup(c"glDebugMessageCallbackKHR"),
            lookup(c"glDebugMessageControlKHR"),
        )
    } else {
        (
            lookup(c"glDebugMessageCallback"),
            lookup(c"glDebugMessageControl"),
        )
    };
    // SAFETY: as above; DEBUG_OUTPUT is a capability of KHR_debug, checked just before.
    unsafe { gl.enable(DEBUG_OUTPUT) };
    let mut installed = false;
    if !callback.is_null() && !control.is_null() {
        // SAFETY: both pointers come from the context's own loader for the KHR_debug entry
        // points, whose C signatures these types match. The callback is a plain function
        // that lives for the whole process and ignores the (null) user pointer.
        unsafe {
            let control: DebugMessageControl = std::mem::transmute(control);
            control(
                DONT_CARE,
                DONT_CARE,
                DEBUG_SEVERITY_NOTIFICATION,
                0,
                std::ptr::null(),
                0,
            );
            let callback: DebugMessageCallback = std::mem::transmute(callback);
            callback(Some(on_message), std::ptr::null());
        }
        installed = true;
    }
    Some(format!(
        "renderer: OpenGL debug output on ({}; notifications off) to keep NVIDIA's driver from holding memory for every frame (#97); {ENV}=0 turns it off",
        if installed { "errors and warnings counted" } else { "no callback entry point" },
    ))
}

/// New driver messages since the last call, as a line for the app log.
pub(crate) fn take_report() -> Option<String> {
    let mut new = [0u64; 3];
    for (slot, count) in new.iter_mut().enumerate() {
        let now = MESSAGES[slot].load(Relaxed);
        *count = now.saturating_sub(REPORTED[slot].swap(now, Relaxed));
    }
    if new == [0; 3] {
        return None;
    }
    Some(format!(
        "renderer: OpenGL driver reported {} error(s) (last id {:#x}), {} warning(s), {} low-severity message(s) since the last report",
        new[0], LAST_HIGH_ID.load(Relaxed), new[1], new[2],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_is_for_nvidia_on_windows_unless_the_environment_says_otherwise() {
        assert!(wanted(true, "NVIDIA Corporation", None));
        assert!(!wanted(true, "Intel", None));
        assert!(!wanted(true, "ATI Technologies Inc.", None));
        assert!(
            !wanted(false, "NVIDIA Corporation", None),
            "the leak is in the Windows driver"
        );
        assert!(!wanted(true, "NVIDIA Corporation", Some("0")));
        assert!(!wanted(true, "NVIDIA Corporation", Some(" off ")));
        assert!(
            wanted(false, "Mesa", Some("1")),
            "comparison runs on any driver"
        );
        assert!(
            wanted(true, "nvidia", Some("")),
            "an empty setting keeps the default"
        );
    }

    #[test]
    fn khr_debug_needs_opengl_4_3_es_3_2_or_the_extension() {
        assert!(supported(4, 6, false, false));
        assert!(supported(4, 3, false, false));
        assert!(
            !supported(4, 1, false, false),
            "macOS's OpenGL 4.1 has no debug output"
        );
        assert!(supported(4, 1, false, true));
        assert!(supported(3, 2, true, false));
        assert!(!supported(3, 0, true, false));
        assert!(supported(2, 0, true, true));
    }

    #[test]
    fn the_callback_counts_by_severity_without_touching_the_heap() {
        let before: Vec<u64> = MESSAGES.iter().map(|m| m.load(Relaxed)).collect();
        let message = c"synthetic";
        let ((), heap) = crate::rt_guard::forbid_alloc(|| {
            on_message(
                0,
                0,
                0x501,
                DEBUG_SEVERITY_HIGH,
                9,
                message.as_ptr(),
                std::ptr::null_mut(),
            );
            on_message(
                0,
                0,
                7,
                DEBUG_SEVERITY_MEDIUM,
                9,
                message.as_ptr(),
                std::ptr::null_mut(),
            );
            on_message(
                0,
                0,
                7,
                DEBUG_SEVERITY_MEDIUM,
                9,
                message.as_ptr(),
                std::ptr::null_mut(),
            );
            on_message(
                0,
                0,
                8,
                DEBUG_SEVERITY_NOTIFICATION,
                9,
                message.as_ptr(),
                std::ptr::null_mut(),
            );
            on_message(0, 0, 9, 0, 9, message.as_ptr(), std::ptr::null_mut());
        });
        assert_eq!(heap, 0, "the driver may call it on a real-time path");
        let after: Vec<u64> = MESSAGES.iter().map(|m| m.load(Relaxed)).collect();
        assert_eq!(
            [
                after[0] - before[0],
                after[1] - before[1],
                after[2] - before[2]
            ],
            [1, 2, 0]
        );
        assert_eq!(LAST_HIGH_ID.load(Relaxed), 0x501);
        let report = take_report().expect("new messages are reported");
        assert!(
            report.contains("1 error(s) (last id 0x501), 2 warning(s), 0 low-severity"),
            "{report}"
        );
        assert_eq!(take_report(), None, "each message is reported once");
    }
}
