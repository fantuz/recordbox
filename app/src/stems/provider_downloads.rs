//! Ask before Windows ML downloads an execution provider (#86, #87).
//!
//! Making a Windows ML provider ready can download it from Microsoft. The device check never
//! does that: it skips providers that are not installed yet, keeps going with what is present
//! (vendor providers already installed, Windows ML's DirectML for Intel and NVIDIA, the classic
//! Radeon path, then the CPU) and lists the skipped ones here. Each download is approved by
//! the user for exactly the providers listed; there is no standing permission (#87). An
//! approved download runs in the background and the provider is used from the next start.
//!
//! This module builds on every platform so the interface needs no conditional code; only the
//! Windows ML build ever records a pending provider.
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::Mutex;

/// `Prefs::winml_provider_downloads` values. 1 was "always allowed" in an early draft; it is
/// read as ASK, so no saved value can authorize a download without a click.
pub const ASK: u8 = 0;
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
    CONSENT.store(if value == DECLINE { DECLINE } else { ASK }, Relaxed);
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

/// Download, in the background, the providers the user saw listed (`shown`) that are still
/// pending. Only called from a click on "Download from Microsoft" or "Download now": that
/// click approves exactly those providers. One the device check adds after the list was drawn
/// is not included (#87).
pub fn start_download(ctx: &eframe::egui::Context, shown: Vec<String>) {
    let names = approved(shown, &pending());
    if names.is_empty() || RUNNING.swap(true, Relaxed) {
        return;
    }
    *lock(&STATUS) = Some("Downloading from Microsoft…".into());
    #[cfg(all(windows, feature = "winml"))]
    {
        let ctx = ctx.clone();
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
        let _ = (ctx, names);
        finish("Windows ML downloads are only available in the Windows ML build.".into());
    }
}

/// The providers a click approves: those the user saw that are still pending.
fn approved(shown: Vec<String>, pending: &[String]) -> Vec<String> {
    shown.into_iter().filter(|p| pending.contains(p)).collect()
}

/// What the prompt and Preferences say about these pending providers.
pub fn describe(listed: &[String]) -> String {
    format!(
        "Windows ML can download {} from Microsoft to accelerate STEMS on this computer's GPU. Nothing is downloaded without your permission. Until then STEMS uses what is already installed, or the CPU.",
        listed.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_saved_value_allows_downloads_and_pending_is_deduplicated() {
        // The early draft's "always allowed" (1) and unknown values read as ASK.
        for value in [1, 9] {
            set_consent(value);
            assert_eq!(consent(), ASK);
        }
        set_consent(DECLINE);
        assert_eq!(consent(), DECLINE);
        set_consent(ASK);
        record_pending("MIGraphXExecutionProvider 1.2".into());
        record_pending("MIGraphXExecutionProvider 1.2".into());
        assert_eq!(pending(), ["MIGraphXExecutionProvider 1.2"]);
        // A provider recorded after the prompt was drawn is not approved by that click, and
        // one that stopped being pending is not downloaded.
        let now = vec!["MIGraphXExecutionProvider 1.2".to_owned(), "OpenVINOExecutionProvider 2.0".to_owned()];
        assert_eq!(approved(vec!["MIGraphXExecutionProvider 1.2".into(), "Gone 1".into()], &now), ["MIGraphXExecutionProvider 1.2"]);
        lock(&PENDING).clear();
    }
}

static DISMISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn decide(app: &mut crate::app::App, value: u8) {
    app.prefs.winml_provider_downloads = value;
    set_consent(value);
    app.save_prefs();
}

/// A one-off approval for the providers the user saw; the saved choice is unchanged.
fn download_listed(app: &mut crate::app::App, shown: Vec<String>) {
    DISMISSED.store(true, Relaxed);
    let ctx = app.ctx.clone();
    start_download(&ctx, shown);
}

/// The one-time question, shown when a device check skipped a provider that needs a download.
pub fn window(app: &mut crate::app::App, ctx: &eframe::egui::Context) {
    let listed = pending();
    if consent() != ASK || listed.is_empty() || DISMISSED.load(Relaxed) || downloading() {
        return;
    }
    let mut answer = None;
    crate::ui_kit::dialog(ctx, "Download a STEMS accelerator?").resizable(false).collapsible(false).show(ctx, |ui| {
        crate::ui_kit::apply_style(ui);
        ui.set_width(440.0);
        ui.label(describe(&listed));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Download from Microsoft").clicked() {
                answer = Some(1);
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
        Some(1) => download_listed(app, listed),
        Some(ASK) => DISMISSED.store(true, Relaxed),
        Some(value) => {
            DISMISSED.store(true, Relaxed);
            decide(app, value);
        }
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
    let choice = if app.prefs.winml_provider_downloads == DECLINE {
        "recordbox does not ask about accelerator downloads. Use Download now to fetch a listed one."
    } else {
        "recordbox asks before each accelerator download from Microsoft."
    };
    ui.label(choice);
    let listed = pending();
    if !listed.is_empty() {
        ui.label(describe(&listed));
    }
    if let Some(status) = status() {
        ui.label(status);
    }
    ui.horizontal(|ui| {
        let can = !listed.is_empty() && !downloading();
        if ui.add_enabled(can, eframe::egui::Button::new("Download now")).clicked() {
            download_listed(app, listed.clone());
        }
        if app.prefs.winml_provider_downloads == DECLINE {
            if ui.button("Ask again from next start").clicked() {
                // Takes effect at the next start, as the label says: no prompt right now.
                DISMISSED.store(true, Relaxed);
                decide(app, ASK);
            }
        } else if ui.button("Don't ask again").clicked() {
            decide(app, DECLINE);
        }
    });
}
