//! Ask before Windows ML downloads an execution provider (#86, #87).
//!
//! Making a Windows ML provider ready can download it from Microsoft. The device check never
//! does that on its own: without consent it skips providers that are not installed yet, keeps
//! going with what is present (Windows ML's DirectML, the Radeon path, then the CPU) and lists
//! the skipped ones here. The app then asks once; an allowed download runs in the background
//! and the provider is used from the next start.
//!
//! This module builds on every platform so the interface needs no conditional code; only the
//! Windows ML build ever records a pending provider.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::Mutex;

/// `Prefs::winml_provider_downloads` values.
pub const ASK: u8 = 0;
pub const ALLOW: u8 = 1;
pub const DECLINE: u8 = 2;

static CONSENT: AtomicU8 = AtomicU8::new(ASK);
/// Providers the last device check skipped because they need a download: "name version".
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Outcome of the last background download, for the interface.
static STATUS: Mutex<Option<String>> = Mutex::new(None);
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Mirror the saved preference for the device check, which runs off the UI thread.
pub fn set_consent(value: u8) {
    CONSENT.store(value.min(DECLINE), Relaxed);
}

pub fn consent() -> u8 {
    CONSENT.load(Relaxed)
}

#[allow(dead_code)] // Only the Windows ML build records providers.
pub(super) fn record_pending(provider: String) {
    let mut pending = lock(&PENDING);
    if !pending.contains(&provider) {
        pending.push(provider);
    }
}

pub fn pending() -> Vec<String> {
    lock(&PENDING).clone()
}

pub fn status() -> Option<String> {
    lock(&STATUS).clone()
}

pub fn downloading() -> bool {
    RUNNING.load(Relaxed)
}

#[allow(dead_code)]
fn finish(message: String) {
    *lock(&STATUS) = Some(message);
    RUNNING.store(false, Relaxed);
}

/// Download the pending providers in the background (only after the user allowed it).
pub fn start_download(ctx: &eframe::egui::Context) {
    if consent() != ALLOW || pending().is_empty() || RUNNING.swap(true, Relaxed) {
        return;
    }
    *lock(&STATUS) = Some("Downloading from Microsoft…".into());
    #[cfg(all(windows, feature = "winml"))]
    {
        let ctx = ctx.clone();
        let names = pending();
        let spawned = std::thread::Builder::new().name("stems-winml-download".into()).spawn(move || {
            let message = match super::directml::download_providers(&names) {
                Ok(done) if !done.is_empty() => {
                    lock(&PENDING).retain(|p| !done.contains(p));
                    format!("Downloaded {}. Restart recordbox to use it for STEMS.", done.join(", "))
                }
                Ok(_) => "Nothing was downloaded.".into(),
                Err(error) => format!("Download failed: {error:#}"),
            };
            finish(message);
            ctx.request_repaint();
        });
        if let Err(error) = spawned {
            finish(format!("Download failed: {error}"));
        }
    }
    #[cfg(not(all(windows, feature = "winml")))]
    {
        let _ = ctx;
        finish("Windows ML downloads are only available in the Windows ML build.".into());
    }
}

/// What the prompt and Preferences say about the pending providers.
pub fn describe() -> String {
    format!(
        "Windows ML can download {} from Microsoft to accelerate STEMS on this computer. Nothing is downloaded without your permission. Until then STEMS uses the drivers already installed, or the CPU.",
        pending().join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_is_clamped_and_pending_is_deduplicated() {
        set_consent(9);
        assert_eq!(consent(), DECLINE);
        set_consent(ASK);
        record_pending("MIGraphXExecutionProvider 1.2".into());
        record_pending("MIGraphXExecutionProvider 1.2".into());
        assert_eq!(pending(), ["MIGraphXExecutionProvider 1.2"]);
        lock(&PENDING).clear();
    }
}

static DISMISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn decide(app: &mut crate::app::App, value: u8) {
    app.prefs.winml_provider_downloads = value;
    set_consent(value);
    app.save_prefs();
    if value == ALLOW {
        let ctx = app.ctx.clone();
        start_download(&ctx);
    }
}

/// The one-time question, shown when a device check skipped a provider that needs a download.
pub fn window(app: &mut crate::app::App, ctx: &eframe::egui::Context) {
    if consent() != ASK || pending().is_empty() || DISMISSED.load(Relaxed) {
        return;
    }
    let mut answer = None;
    crate::ui_kit::dialog(ctx, "Download a STEMS accelerator?").resizable(false).collapsible(false).show(ctx, |ui| {
        crate::ui_kit::apply_style(ui);
        ui.set_width(440.0);
        ui.label(describe());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Download from Microsoft").clicked() {
                answer = Some(ALLOW);
            }
            if ui.button("Not now").clicked() {
                answer = Some(ASK);
            }
            if ui.button("Don't ask again").clicked() {
                answer = Some(DECLINE);
            }
        });
    });
    match answer {
        Some(ASK) => DISMISSED.store(true, Relaxed),
        Some(value) => decide(app, value),
        None => {}
    }
}

/// Preferences → Extensions → STEMS: the saved choice and any pending provider.
pub fn preferences(app: &mut crate::app::App, ui: &mut eframe::egui::Ui) {
    if !cfg!(all(windows, feature = "winml")) {
        return;
    }
    ui.add_space(4.0);
    ui.label(eframe::egui::RichText::new("Windows ML accelerators").strong());
    let choice = match app.prefs.winml_provider_downloads {
        ALLOW => "Downloads from Microsoft are allowed.",
        DECLINE => "Downloads from Microsoft are declined.",
        _ => "recordbox asks before downloading from Microsoft.",
    };
    ui.label(choice);
    if !pending().is_empty() {
        ui.label(describe());
    }
    if let Some(status) = status() {
        ui.label(status);
    }
    ui.horizontal(|ui| {
        let can = !pending().is_empty() && !downloading();
        if ui.add_enabled(can, eframe::egui::Button::new("Download now")).clicked() {
            decide(app, ALLOW);
        }
        if app.prefs.winml_provider_downloads != ASK && ui.button("Ask again next time").clicked() {
            decide(app, ASK);
            DISMISSED.store(false, Relaxed);
        }
        if app.prefs.winml_provider_downloads != DECLINE && ui.button("Never download").clicked() {
            decide(app, DECLINE);
        }
    });
}
