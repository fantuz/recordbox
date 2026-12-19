//! Which graphics API draws the window (#97, #93).
//!
//! OpenGL is the default everywhere. On Windows, Direct3D 12 (through wgpu) is the
//! alternative: NVIDIA's Windows OpenGL driver keeps memory for every frame drawn, which
//! Direct3D 12 does not share. The choice lives in a small file in the data folder because it
//! must be known before the window, and with it the library, opens.
//!
//! A saved Direct3D 12 choice starts as a trial. An interrupted trial or a reported
//! window failure schedules a fallback to OpenGL on the next normal start.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    OpenGl,
    Direct3D12,
}

impl Renderer {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenGl => "OpenGL",
            Self::Direct3D12 => "Direct3D 12",
        }
    }
}

const FILE: &str = "renderer.txt";
const OPENGL: &str = "opengl";
const D3D12: &str = "d3d12";
/// Chosen in Preferences, not started yet.
const D3D12_TRIAL: &str = "d3d12-trial";
/// Started once and not yet confirmed by early UI updates.
const D3D12_STARTING: &str = "d3d12-starting";
/// A saved Direct3D 12 run reported a window error; explain the fallback on next start.
const D3D12_FAILED: &str = "d3d12-failed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preference {
    LeaveAlone,
    SavedDirect3D,
    ArmedTrial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Start {
    pub renderer: Renderer,
    preference: Preference,
}

impl Start {
    pub fn confirm_window_updates(self, data: &Path) {
        if self.preference == Preference::ArmedTrial && read(data) == D3D12_STARTING {
            write(data, D3D12);
            crate::applog::info("renderer: Direct3D 12 confirmed after early UI updates");
        }
    }

    pub fn finish(self, data: &Path, window_error: bool) {
        if self.preference == Preference::LeaveAlone { return; }
        match (self.preference, window_error, read(data).as_str()) {
            (_, true, D3D12) | (Preference::ArmedTrial, true, D3D12_STARTING) => write(data, D3D12_FAILED),
            // A clean early close did not prove this renderer failed or worked.
            (Preference::ArmedTrial, false, D3D12_STARTING) => write(data, D3D12_TRIAL),
            _ => {} // Respect a new preference saved while the window was open.
        }
    }
}

/// The window's graphics device was lost or ran out of memory this session (#130). The
/// session keeps running; the next start falls back as after a failed window.
pub(crate) static WINDOW_RENDER_FAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the window's graphics device reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowFault {
    DeviceLost,
    OutOfMemory,
    Validation,
    Internal,
}

impl WindowFault {
    /// Only a lost or exhausted device justifies starting with OpenGL next time: OpenGL
    /// brings back the NVIDIA memory growth of #97, and a validation or internal error is
    /// logged while drawing goes on.
    pub(crate) fn needs_another_renderer(self) -> bool {
        // (Before the review fix: every reported error switched.)
        true
    }
}

/// Record a window fault; only device-loss-class faults change the next start.
pub(crate) fn note_window_fault(fault: WindowFault) {
    if fault.needs_another_renderer() {
        WINDOW_RENDER_FAULT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether this build can draw with Direct3D 12.
pub const fn direct3d12_available() -> bool {
    cfg!(windows)
}

fn read(data: &Path) -> String {
    std::fs::read_to_string(data.join(FILE)).map(|s| s.trim().to_owned()).unwrap_or_default()
}

fn write(data: &Path, value: &str) {
    if let Err(error) = std::fs::create_dir_all(data).and_then(|_| std::fs::write(data.join(FILE), value)) {
        crate::applog::warn(format!("renderer: could not save the choice {value}: {error}"));
    }
}

/// The renderer the user picked in Preferences (what the next start uses).
pub fn saved(data: &Path) -> Renderer {
    match read(data).as_str() {
        D3D12 | D3D12_TRIAL | D3D12_STARTING if direct3d12_available() => Renderer::Direct3D12,
        _ => Renderer::OpenGl,
    }
}

/// Save the choice for the next start. Direct3D 12 begins as a trial.
pub fn save(data: &Path, renderer: Renderer) {
    match renderer {
        Renderer::Direct3D12 if direct3d12_available() => {
            if read(data) != D3D12 { write(data, D3D12_TRIAL); }
        }
        _ => write(data, OPENGL),
    }
}

/// What this start uses, and a note when a saved Direct3D 12 run needs fallback.
/// `--renderer opengl|d3d12` (or `RECORDBOX_RENDERER`) overrides the saved choice for one
/// session without changing it, even if that session succeeds or fails.
pub fn for_this_start(data: &Path, args: &[String]) -> (Start, Option<String>) {
    for_platform_start(data, args, std::env::var("RECORDBOX_RENDERER").ok(), direct3d12_available())
}

fn for_platform_start(
    data: &Path, args: &[String], env_override: Option<String>, d3d12_available: bool,
) -> (Start, Option<String>) {
    let requested = args.iter().position(|a| a == "--renderer").and_then(|i| args.get(i + 1).cloned())
        .or(env_override);
    let opengl = Start { renderer: Renderer::OpenGl, preference: Preference::LeaveAlone };
    let direct3d = |preference| Start { renderer: Renderer::Direct3D12, preference };
    if let Some(name) = requested {
        return match name.trim().to_ascii_lowercase().as_str() {
            "d3d12" | "dx12" | "direct3d12" if d3d12_available => (direct3d(Preference::LeaveAlone), None),
            _ => (opengl, None),
        };
    }
    if !d3d12_available { return (opengl, None); }
    let state = read(data);
    match state.as_str() {
        D3D12 => (direct3d(Preference::SavedDirect3D), None),
        D3D12_TRIAL => {
            write(data, D3D12_STARTING);
            (direct3d(Preference::ArmedTrial), None)
        }
        D3D12_STARTING | D3D12_FAILED => {
            write(data, OPENGL);
            let reason = if state == D3D12_STARTING {
                "The last Direct3D 12 trial was interrupted"
            } else {
                "The last Direct3D 12 session reported a window error"
            };
            crate::applog::warn(format!("renderer: {reason}; falling back to OpenGL"));
            (opengl, Some(format!("{reason}, so Recordbox is drawing with OpenGL. You can try Direct3D 12 again in Preferences → View → Graphics.")))
        }
        _ => (opengl, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lost_or_exhausted_device_switches_the_next_start_to_opengl() {
        // Review of #258: any uncaptured wgpu error switched the next start to OpenGL, which
        // brings back #97's memory growth on NVIDIA. Validation and internal errors are logged.
        assert!(WindowFault::DeviceLost.needs_another_renderer());
        assert!(WindowFault::OutOfMemory.needs_another_renderer());
        assert!(!WindowFault::Validation.needs_another_renderer());
        assert!(!WindowFault::Internal.needs_another_renderer());
    }

    fn default_windows(data: &Path) -> (Start, Option<String>) {
        for_platform_start(data, &[], None, true)
    }

    #[test]
    fn interrupted_trial_falls_back_once_on_the_next_normal_start() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        assert_eq!(default_windows(data).0.renderer, Renderer::OpenGl);
        write(data, D3D12_TRIAL);
        assert_eq!(default_windows(data).0.renderer, Renderer::Direct3D12);
        assert_eq!(read(data), D3D12_STARTING);
        let (fallback, note) = default_windows(data);
        assert_eq!(fallback.renderer, Renderer::OpenGl);
        assert!(note.unwrap().contains("trial was interrupted"));
        assert_eq!(read(data), OPENGL);
        assert!(default_windows(data).1.is_none());
    }

    #[test]
    fn a_confirmed_saved_run_sticks_on_clean_close_and_explains_a_window_error() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write(data, D3D12_TRIAL);
        let run = default_windows(data).0;
        run.confirm_window_updates(data);
        run.finish(data, false);
        assert_eq!(read(data), D3D12);
        let run = default_windows(data).0;
        assert_eq!(run.renderer, Renderer::Direct3D12);
        run.finish(data, true);
        assert_eq!(read(data), D3D12_FAILED);
        let (fallback, note) = default_windows(data);
        assert_eq!(fallback.renderer, Renderer::OpenGl);
        assert!(note.unwrap().contains("reported a window error"));
    }

    #[test]
    fn early_clean_close_keeps_trial_and_errors_respect_a_new_preference() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write(data, D3D12_TRIAL);
        default_windows(data).0.finish(data, false);
        assert_eq!(read(data), D3D12_TRIAL);
        let run = default_windows(data).0;
        save(data, Renderer::OpenGl);
        run.confirm_window_updates(data);
        run.finish(data, true);
        assert_eq!(read(data), OPENGL);
        assert!(default_windows(data).1.is_none());
    }

    #[test]
    fn overrides_do_not_commit_trials_or_evict_preferences_on_any_exit() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        for state in [OPENGL, D3D12_TRIAL, D3D12_STARTING, D3D12, D3D12_FAILED] {
            write(data, state);
            for is_cli in [true, false] {
                let args = if is_cli { vec!["--renderer".into(), "d3d12".into()] } else { vec![] };
                let env = if is_cli { "opengl" } else { "d3d12" };
                let (run, note) = for_platform_start(data, &args, Some(env.into()), true);
                assert_eq!(run.renderer, Renderer::Direct3D12);
                assert!(note.is_none());
                run.confirm_window_updates(data);
                run.finish(data, false);
                run.finish(data, true);
                assert_eq!(read(data), state);
            }
        }
    }

    #[test]
    fn non_windows_leaves_direct3d_preferences_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write(data, D3D12_TRIAL);
        let (run, note) = for_platform_start(data, &[], Some("DX12".into()), false);
        assert_eq!(run.renderer, Renderer::OpenGl);
        assert!(note.is_none());
        run.confirm_window_updates(data);
        run.finish(data, true);
        assert_eq!(read(data), D3D12_TRIAL);
    }
}
