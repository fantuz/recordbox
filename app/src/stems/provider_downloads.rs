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
/// A provider that needs a download, identified as the user approves it (#87).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub name: String,
    pub version: String,
    /// The MSIX package family it would be installed from.
    pub package_family: String,
}

impl Pending {
    /// What the prompt shows: name and version.
    pub fn label(&self) -> String {
        format!("{} {}", self.name, self.version).trim().to_owned()
    }
}

/// A provider an approved download did not install, and why (#88).
#[allow(dead_code)] // Constructed by the Windows ML build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub provider: Pending,
    pub reason: String,
    /// An install or network failure that Download now may retry. A provider that is no longer
    /// certified, or no longer offered with the approved identity, is not retried.
    pub retry: bool,
}

/// What one approved download did with each provider (#88).
#[allow(dead_code)] // Constructed by the Windows ML build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub installed: Vec<Pending>,
    pub failed: Vec<Failure>,
}

/// Providers the last device check skipped because they need a download.
static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());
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
pub(super) fn record_pending(provider: Pending) {
    let mut pending = lock(&PENDING);
    if !pending.contains(&provider) {
        pending.push(provider);
    }
}

pub fn pending() -> Vec<Pending> {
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
pub fn start_download(ctx: &eframe::egui::Context, shown: Vec<Pending>) {
    let names = approved(shown, &pending());
    if names.is_empty() || RUNNING.swap(true, Relaxed) {
        return;
    }
    *lock(&STATUS) = Some("Downloading from Microsoft…".into());
    #[cfg(all(windows, feature = "winml"))]
    {
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("stems-winml-download".into())
            .spawn(move || {
                let message = match super::directml::download_providers(&names) {
                    Ok(outcome) => {
                        settle(&mut lock(&PENDING), &outcome);
                        report(&outcome)
                    }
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

/// Forget the providers a download installed or can never install; failures worth retrying
/// stay listed for Download now (#88).
#[allow(dead_code)] // Only the Windows ML build downloads.
fn settle(pending: &mut Vec<Pending>, outcome: &Outcome) {
    pending.retain(|p| {
        !outcome.installed.contains(p)
            && !outcome.failed.iter().any(|f| &f.provider == p && !f.retry)
    });
}

/// The status line after a download: every provider's outcome, with the reason for each failure.
#[allow(dead_code)] // Only the Windows ML build downloads.
fn report(outcome: &Outcome) -> String {
    let mut parts = Vec::new();
    if !outcome.installed.is_empty() {
        let labels: Vec<String> = outcome.installed.iter().map(Pending::label).collect();
        parts.push(format!(
            "Downloaded {}. Restart recordbox to use it for STEMS.",
            labels.join(", ")
        ));
    }
    if !outcome.failed.is_empty() {
        let reasons: Vec<String> = outcome
            .failed
            .iter()
            .map(|f| format!("{} ({})", f.provider.label(), f.reason))
            .collect();
        let lead = if outcome.installed.is_empty() {
            "Download failed"
        } else {
            "Not installed"
        };
        parts.push(format!("{lead}: {}.", reasons.join("; ")));
        if outcome.failed.iter().any(|f| f.retry) {
            parts.push("Download now tries again.".into());
        }
    }
    if parts.is_empty() {
        return "Nothing was downloaded.".into();
    }
    parts.join(" ")
}

/// The providers a click approves: those the user saw that are still pending.
fn approved(shown: Vec<Pending>, pending: &[Pending]) -> Vec<Pending> {
    shown.into_iter().filter(|p| pending.contains(p)).collect()
}

/// What the prompt and Preferences say about these pending providers.
pub fn describe(listed: &[Pending]) -> String {
    let labels: Vec<String> = listed.iter().map(Pending::label).collect();
    format!(
        "Windows ML can download {} from Microsoft to accelerate STEMS on this computer's GPU. Nothing is downloaded without your permission. Until then STEMS uses what is already installed, or the CPU.",
        labels.join(", ")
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
        let p = |name: &str, version: &str, family: &str| Pending {
            name: name.into(),
            version: version.into(),
            package_family: family.into(),
        };
        let migraphx = p(
            "MIGraphXExecutionProvider",
            "1.2",
            "AMD.MIGraphX_8wekyb3d8bbwe",
        );
        record_pending(migraphx.clone());
        record_pending(migraphx.clone());
        assert_eq!(pending(), [migraphx.clone()]);
        assert_eq!(migraphx.label(), "MIGraphXExecutionProvider 1.2");
        // A provider recorded after the prompt was drawn is not approved by that click, one that
        // stopped being pending is not downloaded, and a different package with the same name
        // and version is a different provider.
        let now = vec![
            migraphx.clone(),
            p("OpenVINOExecutionProvider", "2.0", "Intel.OpenVINO_x"),
        ];
        let impostor = p("MIGraphXExecutionProvider", "1.2", "Someone.Else_y");
        assert_eq!(
            approved(
                vec![migraphx.clone(), p("Gone", "1", "z"), impostor.clone()],
                &now
            ),
            [migraphx]
        );
        assert!(approved(vec![impostor], &now).is_empty());
        lock(&PENDING).clear();
    }

    #[test]
    fn partial_installs_report_every_provider_and_keep_retryable_failures() {
        let p = |name: &str| Pending {
            name: name.into(),
            version: "1".into(),
            package_family: format!("{name}_x"),
        };
        let (installed, flaky, withdrawn) = (p("MIGraphX"), p("OpenVINO"), p("TensorRT"));
        let mut pending = vec![installed.clone(), flaky.clone(), withdrawn.clone()];
        let outcome = Outcome {
            installed: vec![installed],
            failed: vec![
                Failure {
                    provider: flaky.clone(),
                    reason: "network timeout".into(),
                    retry: true,
                },
                Failure {
                    provider: withdrawn,
                    reason: "no longer certified".into(),
                    retry: false,
                },
            ],
        };
        // The retryable failure stays listed for Download now; the others leave the list.
        settle(&mut pending, &outcome);
        assert_eq!(pending, [flaky]);
        let message = report(&outcome);
        assert!(
            message.starts_with("Downloaded MIGraphX 1. Restart recordbox"),
            "{message}"
        );
        assert!(
            message.contains(
                "Not installed: OpenVINO 1 (network timeout); TensorRT 1 (no longer certified)."
            ),
            "{message}"
        );
        assert!(message.ends_with("Download now tries again."), "{message}");
        let failed_only = Outcome {
            installed: Vec::new(),
            failed: vec![outcome.failed[1].clone()],
        };
        assert_eq!(
            report(&failed_only),
            "Download failed: TensorRT 1 (no longer certified)."
        );
        assert_eq!(report(&Outcome::default()), "Nothing was downloaded.");
    }
}

static DISMISSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn decide(app: &mut crate::app::App, value: u8) {
    app.prefs.winml_provider_downloads = value;
    set_consent(value);
    app.save_prefs();
}

/// A one-off approval for the providers the user saw; the saved choice is unchanged.
fn download_listed(app: &mut crate::app::App, shown: Vec<Pending>) {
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
    crate::ui_kit::dialog(ctx, "Download a STEMS accelerator?")
        .resizable(true)
        .scroll([true, true])
        .collapsible(false)
        .show(ctx, |ui| {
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
        if ui
            .add_enabled(can, eframe::egui::Button::new("Download now"))
            .clicked()
        {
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
