//! Which graphics API draws the window (#97, #93).
//!
//! OpenGL is the default everywhere. On Windows, Direct3D 12 (through wgpu) is the
//! alternative: NVIDIA's Windows OpenGL driver keeps memory for every frame drawn, which
//! Direct3D 12 does not share. The choice lives in a small file in the data folder because it
//! must be known before the window, and with it the library, opens.
//!
//! Switching to Direct3D 12 starts as a trial. If recordbox does not reach its first frame on
//! Direct3D 12, the next start goes back to OpenGL and says so.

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
/// Started once and not yet confirmed by a first frame.
const D3D12_STARTING: &str = "d3d12-starting";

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

/// What this start uses, and a note when an unconfirmed Direct3D 12 trial was abandoned.
/// `--renderer opengl|d3d12` (or `RECORDBOX_RENDERER`) overrides the saved choice for one
/// session without changing it.
pub fn for_this_start(data: &Path, args: &[String]) -> (Renderer, Option<String>) {
    let requested = args.iter().position(|a| a == "--renderer").and_then(|i| args.get(i + 1).cloned())
        .or_else(|| std::env::var("RECORDBOX_RENDERER").ok());
    if let Some(name) = requested {
        let renderer = match name.trim().to_ascii_lowercase().as_str() {
            "d3d12" | "dx12" | "direct3d12" if direct3d12_available() => Renderer::Direct3D12,
            _ => Renderer::OpenGl,
        };
        return (renderer, None);
    }
    if !direct3d12_available() {
        return (Renderer::OpenGl, None);
    }
    match read(data).as_str() {
        D3D12 => (Renderer::Direct3D12, None),
        D3D12_TRIAL => {
            write(data, D3D12_STARTING);
            (Renderer::Direct3D12, None)
        }
        D3D12_STARTING => {
            write(data, OPENGL);
            crate::applog::warn("renderer: the last Direct3D 12 start did not draw a frame; back to OpenGL");
            (Renderer::OpenGl, Some("Direct3D 12 did not start last time, so recordbox is drawing with OpenGL again. You can choose Direct3D 12 again in Preferences → View → Graphics.".into()))
        }
        _ => (Renderer::OpenGl, None),
    }
}

/// The first Direct3D 12 frame was drawn: keep the choice.
pub fn confirm_first_frame(data: &Path, renderer: Renderer) {
    if renderer == Renderer::Direct3D12 && read(data) == D3D12_STARTING {
        write(data, D3D12);
        crate::applog::info("renderer: Direct3D 12 confirmed by its first frame");
    }
}

/// Starting the window failed: the next start uses OpenGL.
pub fn failed_to_start(data: &Path, renderer: Renderer) {
    if renderer == Renderer::Direct3D12 {
        write(data, OPENGL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct3d12_trial_that_never_draws_returns_to_opengl() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        assert_eq!(for_this_start(data, &[]), (Renderer::OpenGl, None), "OpenGL by default");
        save(data, Renderer::Direct3D12);
        if !direct3d12_available() {
            assert_eq!(saved(data), Renderer::OpenGl);
            assert_eq!(for_this_start(data, &[]).0, Renderer::OpenGl);
            return;
        }
        assert_eq!(saved(data), Renderer::Direct3D12);
        assert_eq!(for_this_start(data, &[]), (Renderer::Direct3D12, None));
        // The trial start crashed before a frame: the next start falls back and says so.
        let (renderer, note) = for_this_start(data, &[]);
        assert_eq!(renderer, Renderer::OpenGl);
        assert!(note.unwrap().contains("Direct3D 12 did not start"));
        assert_eq!(saved(data), Renderer::OpenGl);
        // A confirmed trial sticks.
        save(data, Renderer::Direct3D12);
        assert_eq!(for_this_start(data, &[]).0, Renderer::Direct3D12);
        confirm_first_frame(data, Renderer::Direct3D12);
        assert_eq!(for_this_start(data, &[]), (Renderer::Direct3D12, None));
        assert_eq!(for_this_start(data, &[]), (Renderer::Direct3D12, None));
        failed_to_start(data, Renderer::Direct3D12);
        assert_eq!(saved(data), Renderer::OpenGl);
    }

    #[test]
    fn the_command_line_overrides_for_one_session() {
        let dir = tempfile::tempdir().unwrap();
        let args = |v: &str| vec!["--renderer".to_owned(), v.to_owned()];
        let expected = if direct3d12_available() { Renderer::Direct3D12 } else { Renderer::OpenGl };
        assert_eq!(for_this_start(dir.path(), &args("d3d12")).0, expected);
        assert_eq!(for_this_start(dir.path(), &args("opengl")).0, Renderer::OpenGl);
        assert_eq!(read(dir.path()), "", "an override is not saved");
    }
}
