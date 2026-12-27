//! The NVIDIA OpenGL memory workaround: GL debug output on the window's context (#97).
//!
//! NVIDIA's forum reports that its Windows OpenGL driver (nvoglv64.dll) keeps host memory for
//! buffer uploads on some workstation GPUs (RTX A2000 Laptop, RTX A1000, Quadro P4000 and P620,
//! from driver 572.83 on), and that a debug context or enabling debug output stops it
//! (<https://forums.developer.nvidia.com/t/quadro-card-memory-leak-under-per-frame-vbo-churn/349313>).
//! egui re-specifies its vertex and index buffers for every mesh: about 300 uploads and
//! 0.9 MiB a frame with the demo library at 1280 x 960. Whether this explains #97 is open: a
//! standalone WGL program with egui's uploads kept nothing on the A2000's driver, and the
//! window grew by 24 MB/s while minimised at about 4 frames a second.
//!
//! On TIM-N683's Quadro P2000 with driver 582.99 (27 Dec 2026), neither mode changed the
//! growth: about 28 KB a frame with it off, unfiltered or muted, and 137 KB a frame with mesh
//! joining off, while Direct3D 12 on the same GPU stayed flat. A first start on NVIDIA's OpenGL
//! driver therefore arms a Direct3D 12 trial for the next start (`renderer`).
//!
//! So it is off by default. Preferences → View → Graphics (or `RECORDBOX_GL_DEBUG_OUTPUT`)
//! chooses, from the next start, between off, debug output as the forum describes it
//! (enabled, nothing filtered, no callback), and debug output with notifications muted and a
//! callback that counts errors and warnings, which the app log reports once a minute. The
//! two modes let the A2000 measurement tell them apart.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

const ENV: &str = "RECORDBOX_GL_DEBUG_OUTPUT";
/// The saved choice, beside the library like the renderer's: it is read before the window opens.
const FILE: &str = "gl-workaround.txt";

/// What the workaround does to the window's OpenGL context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    /// Debug output enabled, nothing filtered, no callback: what the forum reports.
    Unfiltered,
    /// Debug output enabled, notifications muted, errors and warnings counted.
    Muted,
}

impl Mode {
    pub(crate) const ALL: [Mode; 3] = [Mode::Off, Mode::Unfiltered, Mode::Muted];

    fn key(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Unfiltered => "unfiltered",
            Mode::Muted => "muted",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Unfiltered => "Debug output, unfiltered",
            Mode::Muted => "Debug output, notifications muted",
        }
    }

    /// A saved or environment value, in any case. `1`/`on` mean the forum's setup.
    pub(crate) fn parse(value: &str) -> Option<Mode> {
        match value.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" => Some(Mode::Off),
            "1" | "on" | "true" | "yes" | "unfiltered" => Some(Mode::Unfiltered),
            "muted" => Some(Mode::Muted),
            _ => None,
        }
    }
}

/// The mode saved in Preferences (what the next start uses).
pub(crate) fn saved(data: &std::path::Path) -> Mode {
    std::fs::read_to_string(data.join(FILE))
        .ok()
        .and_then(|value| Mode::parse(&value))
        .unwrap_or(Mode::Off)
}

/// Save the mode for the next start.
pub(crate) fn save(data: &std::path::Path, mode: Mode) {
    if let Err(error) =
        std::fs::create_dir_all(data).and_then(|()| std::fs::write(data.join(FILE), mode.key()))
    {
        crate::applog::warn(format!(
            "renderer: could not save the NVIDIA OpenGL workaround choice: {error}"
        ));
    }
}

/// This start's mode: the environment, if it names one, overrides the saved choice for this
/// session without changing it.
pub(crate) fn for_this_start(saved: Mode, env: Option<&str>) -> Mode {
    env.and_then(Mode::parse).unwrap_or(saved)
}

/// The environment's value, for `for_this_start`.
pub(crate) fn env_setting() -> Option<String> {
    std::env::var(ENV).ok()
}

/// The Preferences note when the environment chooses the mode for this session.
pub(crate) fn env_note(env: Option<&str>) -> Option<String> {
    let mode = env.and_then(Mode::parse)?;
    Some(format!("Set by {ENV} for this session: {}", mode.label()))
}

/// CI only: apply a chosen mode on any driver, so the debug-output setup runs on Mesa.
const ANY_DRIVER_ENV: &str = "RECORDBOX_GL_WORKAROUND_ANY_DRIVER";

/// Whether a driver gets the workaround: NVIDIA's (by GL_VENDOR or GL_RENDERER), unless
/// `any_driver` is set for a CI check.
pub(crate) fn applies(vendor: &str, renderer: &str, any_driver: bool) -> bool {
    any_driver
        || [vendor, renderer]
            .iter()
            .any(|name| name.to_ascii_lowercase().contains("nvidia"))
}

/// NVIDIA's driver draws the window with OpenGL in this session.
static NVIDIA_OPENGL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The workaround is on in this session.
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether NVIDIA's OpenGL driver draws the current window (set by `install`).
pub(crate) fn nvidia_opengl() -> bool {
    NVIDIA_OPENGL.load(Relaxed)
}

/// The toast when Recordbox's memory grows quickly: on NVIDIA's OpenGL driver without the
/// workaround, it points to the switch.
pub(crate) fn growth_toast(nvidia_opengl: bool, active: bool) -> &'static str {
    if nvidia_opengl && !active {
        "Recordbox memory is growing quickly. Pause playback and save your work. With NVIDIA's OpenGL driver, try the NVIDIA OpenGL memory workaround or Direct3D 12 in Preferences → View → Graphics (from the next start)."
    } else {
        "Recordbox memory is growing quickly. Pause playback and save your work."
    }
}

/// `growth_toast` for this session.
pub(crate) fn growth_toast_now() -> &'static str {
    // The switch is in Windows's Preferences, where the driver in question runs.
    growth_toast(
        cfg!(windows) && NVIDIA_OPENGL.load(Relaxed),
        ACTIVE.load(Relaxed),
    )
}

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

/// Applies `mode` to the window's OpenGL context and returns the line for stderr and the app
/// log. eframe makes the context current before it creates the app, so this runs on the thread
/// that owns it.
pub(crate) fn install(cc: &eframe::CreationContext<'_>, mode: Mode) -> Option<String> {
    use eframe::glow::HasContext;
    // A replacement window may switch to Direct3D 12 in this process.
    ACTIVE.store(false, Relaxed);
    NVIDIA_OPENGL.store(false, Relaxed);
    let gl = cc.gl.as_ref()?;
    // SAFETY: the context is current (see above); GL_VENDOR is an OpenGL 1.1 string query.
    let (vendor, renderer) = unsafe {
        (
            gl.get_parameter_string(eframe::glow::VENDOR),
            gl.get_parameter_string(eframe::glow::RENDERER),
        )
    };
    let nvidia = applies(&vendor, &renderer, false);
    NVIDIA_OPENGL.store(nvidia, Relaxed);
    if mode == Mode::Off {
        return None;
    }
    if !applies(
        &vendor,
        &renderer,
        std::env::var_os(ANY_DRIVER_ENV).is_some(),
    ) {
        return Some(format!(
            "renderer: the NVIDIA OpenGL memory workaround ({}) is not applied: this driver is not NVIDIA's",
            mode.key()
        ));
    }
    let version = gl.version();
    let extension = gl.supported_extensions().contains("GL_KHR_debug");
    if !supported(version.major, version.minor, version.is_embedded, extension) {
        return Some(format!(
            "renderer: OpenGL debug output unavailable (OpenGL {}.{}, no KHR_debug); the NVIDIA OpenGL memory workaround is not applied",
            version.major, version.minor
        ));
    }
    // SAFETY: as above; DEBUG_OUTPUT is a capability of KHR_debug, checked just before.
    unsafe { gl.enable(DEBUG_OUTPUT) };
    ACTIVE.store(true, Relaxed);
    if mode == Mode::Unfiltered {
        return Some(format!("renderer: NVIDIA OpenGL memory workaround on: debug output enabled, unfiltered, no callback (#97); {ENV}=off turns it off"));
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
    let status = if installed {
        "notifications muted, errors and warnings counted"
    } else {
        "callback or message control unavailable, notification settings unchanged"
    };
    Some(format!(
        "renderer: NVIDIA OpenGL memory workaround on: debug output enabled, {status} (#97); {ENV}=off turns it off"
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
    fn the_workaround_is_off_unless_preferences_or_the_environment_choose_a_mode() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            saved(dir.path()),
            Mode::Off,
            "off by default, on every driver"
        );
        save(dir.path(), Mode::Muted);
        assert_eq!(saved(dir.path()), Mode::Muted);
        save(dir.path(), Mode::Unfiltered);
        assert_eq!(saved(dir.path()), Mode::Unfiltered);
        std::fs::write(dir.path().join(FILE), "garbage").unwrap();
        assert_eq!(saved(dir.path()), Mode::Off);

        assert_eq!(for_this_start(Mode::Muted, None), Mode::Muted);
        assert_eq!(for_this_start(Mode::Muted, Some("OFF")), Mode::Off);
        assert_eq!(
            for_this_start(Mode::Off, Some(" Unfiltered ")),
            Mode::Unfiltered
        );
        assert_eq!(
            for_this_start(Mode::Off, Some("TRUE")),
            Mode::Unfiltered,
            "1/on/true is the forum's setup"
        );
        assert_eq!(for_this_start(Mode::Off, Some("1")), Mode::Unfiltered);
        assert_eq!(for_this_start(Mode::Off, Some("Muted")), Mode::Muted);
        assert_eq!(for_this_start(Mode::Unfiltered, Some("No")), Mode::Off);
        assert_eq!(
            for_this_start(Mode::Muted, Some("maybe")),
            Mode::Muted,
            "an unknown value keeps the saved one"
        );
        assert_eq!(for_this_start(Mode::Muted, Some("")), Mode::Muted);
    }

    #[test]
    fn the_workaround_applies_only_to_nvidia_unless_a_ci_check_asks() {
        assert!(applies(
            "NVIDIA Corporation",
            "NVIDIA RTX A2000 Laptop GPU/PCIe/SSE2",
            false
        ));
        assert!(
            applies(
                "Microsoft Corporation",
                "NVIDIA GeForce RTX 4060 (via GDI)",
                false
            ),
            "renderer names it"
        );
        assert!(!applies("Intel", "Intel(R) UHD Graphics", false));
        assert!(!applies("Mesa", "llvmpipe (LLVM 20.1.2, 256 bits)", false));
        assert!(!applies("ATI Technologies Inc.", "AMD Radeon", false));
        assert!(
            applies("Mesa", "llvmpipe", true),
            "CI exercises the setup on Mesa"
        );
    }

    #[test]
    fn preferences_show_when_the_environment_sets_the_mode() {
        let note = env_note(Some("MUTED")).expect("a recognised value overrides");
        assert!(
            note.contains("Set by RECORDBOX_GL_DEBUG_OUTPUT for this session"),
            "{note}"
        );
        assert!(note.contains("notifications muted"), "{note}");
        assert!(env_note(Some("off")).unwrap().contains("Off"));
        assert_eq!(
            env_note(Some("maybe")),
            None,
            "an unknown value does not override"
        );
        assert_eq!(env_note(None), None);
    }

    #[test]
    fn the_growth_toast_points_to_the_switch_on_nvidia_opengl_without_the_workaround() {
        let plain = growth_toast(false, false);
        assert!(
            plain.starts_with("Recordbox memory is growing quickly") && !plain.contains("NVIDIA"),
            "{plain}"
        );
        let nvidia = growth_toast(true, false);
        assert!(
            nvidia.contains("NVIDIA OpenGL memory workaround"),
            "{nvidia}"
        );
        assert!(nvidia.contains("Preferences → View → Graphics"), "{nvidia}");
        assert_eq!(
            growth_toast(true, true),
            plain,
            "already on: nothing to suggest"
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
