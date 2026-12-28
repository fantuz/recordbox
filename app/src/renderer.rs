//! Which graphics API draws the window (#97, #93).
//!
//! OpenGL is the default everywhere. On Windows, Direct3D 12 (through wgpu) is the
//! alternative: NVIDIA's Windows OpenGL driver keeps memory for every frame drawn, which
//! Direct3D 12 does not share. The choice lives in a small file in the data folder because it
//! must be known before the window, and with it the library, opens.
//!
//! The driver is only known once the OpenGL window exists, so a first start that finds
//! NVIDIA's OpenGL driver, with no renderer ever chosen, arms a Direct3D 12 trial for the
//! next start (#97; measured on a Quadro P2000, where OpenGL kept 28 KB a frame, Direct3D 12
//! nothing, and debug output did not help).
//!
//! A saved Direct3D 12 choice starts as a trial. An interrupted trial or a reported
//! window failure schedules a fallback to OpenGL on the next normal start.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    OpenGl,
    Direct3D12,
}

impl Renderer {
    /// eframe 0.31 defaults to wgpu when both painters are enabled. A Windows
    /// fallback must explicitly select Glow or it can reopen the failed API.
    pub(crate) fn options(self, viewport: eframe::egui::ViewportBuilder) -> eframe::NativeOptions {
        let options = eframe::NativeOptions {
            viewport,
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        };
        #[cfg(windows)]
        if self == Self::Direct3D12 {
            let mut options = options;
            options.renderer = eframe::Renderer::Wgpu;
            let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::default();
            setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
            options.wgpu_options.wgpu_setup = eframe::egui_wgpu::WgpuSetup::CreateNew(setup);
            return options;
        }
        options
    }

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
    /// No renderer was ever chosen or forced: OpenGL by default, which a first start on
    /// NVIDIA's OpenGL driver may replace with a Direct3D 12 trial for the next start.
    Unchosen,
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

    /// NVIDIA's OpenGL driver drew this window. If no renderer was ever chosen and this start
    /// was not forced to one, arm a Direct3D 12 trial for the next start (#97).
    pub fn arm_direct3d12_after_nvidia_opengl(self, data: &Path) -> bool {
        // Read again: Preferences may have saved a choice while this window was open.
        if self.preference != Preference::Unchosen
            || self.renderer != Renderer::OpenGl
            || !read(data).is_empty()
        {
            return false;
        }
        write(data, D3D12_TRIAL);
        crate::applog::info("renderer: NVIDIA's OpenGL driver draws this window and no renderer was chosen; Direct3D 12 starts as a trial from the next start (#97)");
        true
    }

    pub fn finish(self, data: &Path, window_error: bool) {
        if matches!(
            self.preference,
            Preference::LeaveAlone | Preference::Unchosen
        ) {
            return;
        }
        match (self.preference, window_error, read(data).as_str()) {
            (_, true, D3D12) | (Preference::ArmedTrial, true, D3D12_STARTING) => {
                write(data, D3D12_FAILED)
            }
            // A clean early close did not prove this renderer failed or worked.
            (Preference::ArmedTrial, false, D3D12_STARTING) => write(data, D3D12_TRIAL),
            _ => {} // Respect a new preference saved while the window was open.
        }
    }
}

/// Each attempt gets its own fault flag. A late notification from the
/// previous device must not close its replacement (#130).
#[derive(Default)]
pub(crate) struct Attempt {
    pub fault: Arc<AtomicBool>,
    pub can_reopen: bool,
    pub reopened: bool,
    pub restart_requested: bool,
    pub quitting: bool,
    /// Set only after successful application creation and outside callbacks.
    pub in_renderer: bool,
}

/// Replacement windows in a row before a failing display ends the session (#130).
const REOPENS: usize = 3;
/// A window that stayed up this long before failing resets that count: a graphics reset
/// during a long set must not use up the replacements for the rest of the night.
const STABLE_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);

/// Recovery attempts. eframe's run-and-return mode reuses the main thread's event loop. The
/// caller owns the live session (audio, MIDI, recorder) across every window.
pub(crate) fn run_windows(
    data: &Path,
    first: Start,
    allow_retry: bool,
    open: impl FnMut(Start, &mut Attempt) -> eframe::Result<()>,
) -> eframe::Result<()> {
    run_windows_timed(data, first, allow_retry, std::time::Instant::now, open)
}

fn run_windows_timed(
    data: &Path,
    first: Start,
    allow_retry: bool,
    mut now: impl FnMut() -> std::time::Instant,
    mut open: impl FnMut(Start, &mut Attempt) -> eframe::Result<()>,
) -> eframe::Result<()> {
    let mut start = first;
    let mut reopens = 0usize;
    let mut reopened = false;
    loop {
        let mut attempt = Attempt {
            can_reopen: allow_retry && reopens < REOPENS,
            reopened,
            ..Default::default()
        };
        let opened = now();
        // Windows winit resets its runner before propagating a renderer panic.
        // Never replay App::new, an application callback or an exit after a panic.
        let result = if cfg!(windows) && attempt.can_reopen {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                open(start, &mut attempt)
            })) {
                Ok(result) => result,
                Err(payload) if attempt.in_renderer && !attempt.quitting => {
                    crate::applog::error(
                        "renderer panicked outside the app, restarting the display",
                    );
                    attempt.restart_requested = true;
                    drop(payload);
                    Ok(())
                }
                Err(payload) => std::panic::resume_unwind(payload),
            }
        } else {
            open(start, &mut attempt)
        };
        start.finish(
            data,
            result.is_err() || attempt.restart_requested || attempt.fault.load(Relaxed),
        );
        if let Err(error) = &result {
            crate::applog::error(format!(
                "renderer: {} window returned an error: {error}",
                start.renderer.label()
            ));
        }
        if !attempt.can_reopen
            || attempt.quitting
            || matches!(&result, Err(eframe::Error::AppCreation(_)))
            || (result.is_ok() && !attempt.restart_requested)
        {
            return result;
        }
        if now().saturating_duration_since(opened) >= STABLE_WINDOW {
            reopens = 0;
        }
        reopens += 1;
        reopened = true;
        // Try the other painter where there is one: a driver fault often stays with its API.
        let renderer = if direct3d12_available() && start.renderer == Renderer::OpenGl {
            Renderer::Direct3D12
        } else {
            Renderer::OpenGl
        };
        start = Start {
            renderer,
            preference: Preference::LeaveAlone,
        };
        crate::applog::warn(format!(
            "renderer: trying a replacement window with {} ({reopens} of {REOPENS})",
            renderer.label()
        ));
    }
}

/// What the window's graphics device reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(windows, test))]
pub(crate) enum WindowFault {
    DeviceLost,
    OutOfMemory,
    Validation,
    Internal,
}

#[cfg(any(windows, test))]
impl WindowFault {
    /// Only a lost or exhausted device justifies starting with OpenGL next time: OpenGL
    /// brings back the NVIDIA memory growth of #97, and a validation or internal error is
    /// logged while drawing goes on.
    pub(crate) fn needs_another_renderer(self) -> bool {
        matches!(self, WindowFault::DeviceLost | WindowFault::OutOfMemory)
    }
}

/// Record a window fault; only device-loss-class faults change the next start.
#[cfg(any(windows, test))]
pub(crate) fn note_window_fault(flag: &AtomicBool, fault: WindowFault) {
    if fault.needs_another_renderer() {
        flag.store(true, Relaxed);
    }
}

/// Whether this build can draw with Direct3D 12.
pub const fn direct3d12_available() -> bool {
    cfg!(windows)
}

fn read(data: &Path) -> String {
    std::fs::read_to_string(data.join(FILE))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn write(data: &Path, value: &str) {
    if let Err(error) =
        std::fs::create_dir_all(data).and_then(|_| std::fs::write(data.join(FILE), value))
    {
        crate::applog::warn(format!(
            "renderer: could not save the choice {value}: {error}"
        ));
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
            if read(data) != D3D12 {
                write(data, D3D12_TRIAL);
            }
        }
        _ => write(data, OPENGL),
    }
}

/// What this start uses, and a note when a saved Direct3D 12 run needs fallback.
/// `--renderer opengl|d3d12` (or `RECORDBOX_RENDERER`) overrides the saved choice for one
/// session without changing it, even if that session succeeds or fails.
pub fn for_this_start(data: &Path, args: &[String]) -> (Start, Option<String>) {
    for_platform_start(
        data,
        args,
        std::env::var("RECORDBOX_RENDERER").ok(),
        direct3d12_available(),
    )
}

fn for_platform_start(
    data: &Path,
    args: &[String],
    env_override: Option<String>,
    d3d12_available: bool,
) -> (Start, Option<String>) {
    let requested = args
        .iter()
        .position(|a| a == "--renderer")
        .and_then(|i| args.get(i + 1).cloned())
        .or(env_override);
    let opengl = Start {
        renderer: Renderer::OpenGl,
        preference: Preference::LeaveAlone,
    };
    let direct3d = |preference| Start {
        renderer: Renderer::Direct3D12,
        preference,
    };
    if let Some(name) = requested {
        return match name.trim().to_ascii_lowercase().as_str() {
            "d3d12" | "dx12" | "direct3d12" if d3d12_available => {
                (direct3d(Preference::LeaveAlone), None)
            }
            _ => (opengl, None),
        };
    }
    if !d3d12_available {
        return (opengl, None);
    }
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
        "" => (
            Start {
                renderer: Renderer::OpenGl,
                preference: Preference::Unchosen,
            },
            None,
        ),
        _ => (opengl, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opengl_selects_glow_even_in_builds_with_both_painters() {
        let options = Renderer::OpenGl.options(Default::default());
        assert!(matches!(options.renderer, eframe::Renderer::Glow));
        #[cfg(windows)]
        {
            let options = Renderer::Direct3D12.options(Default::default());
            assert!(matches!(options.renderer, eframe::Renderer::Wgpu));
            let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = options.wgpu_options.wgpu_setup
            else {
                panic!("Direct3D 12 must use its own device");
            };
            assert_eq!(
                setup.instance_descriptor.backends,
                eframe::wgpu::Backends::DX12
            );
        }
    }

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
    fn replacing_a_lost_device_is_bounded_and_preserves_new_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        write(data, D3D12);
        let first = default_windows(data).0;
        let mut devices = Vec::new();
        let result = run_windows(data, first, true, |start, attempt| {
            if !attempt.reopened {
                assert_eq!(start.renderer, Renderer::Direct3D12);
                write(data, D3D12_TRIAL); // The DJ changed the choice while playing.
                note_window_fault(&attempt.fault, WindowFault::DeviceLost);
                attempt.restart_requested = true;
            } else {
                assert_eq!(start.renderer, Renderer::OpenGl);
                assert!(
                    attempt.can_reopen,
                    "a second failure can still be replaced (#130)"
                );
                assert!(!attempt.fault.load(Relaxed));
            }
            devices.push(attempt.fault.clone());
            // The replacement closes normally: no further window.
            Ok(())
        });
        assert!(result.is_ok());
        assert_eq!(devices.len(), 2);
        assert!(!Arc::ptr_eq(&devices[0], &devices[1]));
        assert_eq!(read(data), D3D12_TRIAL);
    }

    #[test]
    fn a_set_gets_a_bounded_number_of_replacement_windows_and_a_stable_window_resets_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let start = default_windows(data).0;
        // Every window fails at once: three replacements, then the session ends.
        let clock = std::cell::Cell::new(std::time::Instant::now());
        let mut windows = 0;
        let result = run_windows_timed(
            data,
            start,
            true,
            || clock.get(),
            |_, attempt| {
                windows += 1;
                assert_eq!(attempt.reopened, windows > 1);
                assert_eq!(attempt.can_reopen, windows <= REOPENS);
                attempt.restart_requested = true;
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert_eq!(windows, REOPENS + 1);
        // Windows that each stay up longer than STABLE_WINDOW keep the count at one.
        let mut windows = 0;
        let result = run_windows_timed(
            data,
            start,
            true,
            || clock.get(),
            |_, attempt| {
                windows += 1;
                assert!(attempt.can_reopen);
                clock.set(clock.get() + STABLE_WINDOW);
                if windows < 6 {
                    attempt.restart_requested = true;
                    Ok(())
                } else {
                    // The DJ quits: an error on the way out never opens another window.
                    attempt.quitting = true;
                    Err(eframe::Error::WinitEventLoop(
                        winit::error::EventLoopError::ExitFailure(1),
                    ))
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(
            windows, 6,
            "a long-running window must not use up the replacements"
        );
        // Without retries (macOS, screenshots) one window is all there is.
        let mut windows = 0;
        let _ = run_windows_timed(
            data,
            start,
            false,
            || clock.get(),
            |_, attempt| {
                windows += 1;
                attempt.restart_requested = true;
                Ok(())
            },
        );
        assert_eq!(windows, 1);
    }

    #[test]
    fn an_ordinary_quit_or_shutdown_error_cannot_reopen_the_window() {
        let dir = tempfile::tempdir().unwrap();
        for (retry, quitting, fail) in [
            (true, false, false),
            (true, true, true),
            (false, false, true),
        ] {
            let mut calls = 0;
            let result = run_windows(
                dir.path(),
                default_windows(dir.path()).0,
                retry,
                |_, attempt| {
                    calls += 1;
                    attempt.quitting = quitting;
                    if fail {
                        Err(eframe::Error::WinitEventLoop(
                            winit::error::EventLoopError::ExitFailure(1),
                        ))
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(calls, 1);
            assert_eq!(result.is_err(), fail);
        }
    }

    #[test]
    fn application_creation_errors_never_repeat_startup() {
        let dir = tempfile::tempdir().unwrap();
        let mut calls = 0;
        let result = run_windows(dir.path(), default_windows(dir.path()).0, true, |_, _| {
            calls += 1;
            Err(eframe::Error::AppCreation(
                "application initialisation failed".into(),
            ))
        });
        assert_eq!(calls, 1);
        assert!(matches!(result, Err(eframe::Error::AppCreation(_))));
    }

    #[cfg(windows)]
    #[test]
    fn windows_only_retries_an_unwind_from_the_renderer() {
        let dir = tempfile::tempdir().unwrap();
        let start = default_windows(dir.path()).0;
        let mut calls = 0;
        run_windows(dir.path(), start, true, |next, attempt| {
            calls += 1;
            if !attempt.reopened {
                attempt.in_renderer = true;
                panic!("simulated renderer failure");
            }
            assert_eq!(next.renderer, Renderer::Direct3D12);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 2);

        let panic = std::panic::catch_unwind(|| {
            let _ = run_windows(dir.path(), start, true, |_, attempt| {
                if !attempt.reopened {
                    panic!("application startup failure");
                }
                Ok(())
            });
        });
        assert!(panic.is_err(), "application startup panic must propagate");
    }

    #[test]
    fn a_first_start_on_nvidias_opengl_driver_arms_a_direct3d12_trial_for_the_next_start() {
        // TIM-N683, Quadro P2000, driver 582.99: OpenGL grew 1.6 MB/s (28 KB a frame) while
        // drawing, Direct3D 12 stayed flat, and the debug-output workaround changed nothing.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let first = default_windows(data).0;
        assert_eq!(first.renderer, Renderer::OpenGl);
        assert!(
            first.arm_direct3d12_after_nvidia_opengl(data),
            "nothing chosen yet: arm the trial"
        );
        assert_eq!(read(data), D3D12_TRIAL);
        let next = default_windows(data).0;
        assert_eq!(next.renderer, Renderer::Direct3D12);
        // The trial keeps its fallback: an interrupted one starts with OpenGL and says why.
        let (fallback, note) = default_windows(data);
        assert_eq!(fallback.renderer, Renderer::OpenGl);
        assert!(note.unwrap().contains("trial was interrupted"));
        // ...and after that fallback the OpenGL choice stands: no second automatic trial.
        assert!(!default_windows(data)
            .0
            .arm_direct3d12_after_nvidia_opengl(data));
        assert_eq!(read(data), OPENGL);
    }

    #[test]
    fn a_chosen_or_forced_renderer_is_never_replaced_after_nvidia_opengl() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        // Chosen in Preferences.
        save(data, Renderer::OpenGl);
        assert!(!default_windows(data)
            .0
            .arm_direct3d12_after_nvidia_opengl(data));
        assert_eq!(read(data), OPENGL);
        // Forced for one session (benchmarks, --renderer opengl, RECORDBOX_RENDERER).
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let args = ["--renderer".to_owned(), "opengl".to_owned()];
        assert!(!for_platform_start(data, &args, None, true)
            .0
            .arm_direct3d12_after_nvidia_opengl(data));
        assert!(!for_platform_start(data, &[], Some("opengl".into()), true)
            .0
            .arm_direct3d12_after_nvidia_opengl(data));
        assert_eq!(read(data), "");
        // A build without Direct3D 12 has nothing to switch to.
        assert!(!for_platform_start(data, &[], None, false)
            .0
            .arm_direct3d12_after_nvidia_opengl(data));
        assert_eq!(read(data), "");
        // A replacement window after a graphics error is not a choice either.
        let replacement = Start {
            renderer: Renderer::OpenGl,
            preference: Preference::LeaveAlone,
        };
        assert!(!replacement.arm_direct3d12_after_nvidia_opengl(data));
        assert_eq!(read(data), "");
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
                let args = if is_cli {
                    vec!["--renderer".into(), "d3d12".into()]
                } else {
                    vec![]
                };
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
