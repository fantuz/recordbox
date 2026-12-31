//! Non-elevated, opt-in diagnostics from the separately packaged prolink CLI.
use crate::ui_kit::WorkspaceWindow as _;
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use crate::export::usb_readiness::{self, ClassicAudio, Readiness};

const OUTPUT_LIMIT: u64 = 16 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(9);
const INTEGRITY_OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;
const INTEGRITY_TIMEOUT: Duration = Duration::from_secs(90);

fn companion_path(exe: &Path, mac: bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if mac {
        if dir.file_name()? != "MacOS" || dir.parent()?.file_name()? != "Contents" {
            return None;
        }
        Some(dir.parent()?.join("Resources/extras/prolink/prolink"))
    } else {
        let name = if cfg!(windows) {
            "prolink-offline.exe"
        } else {
            "prolink"
        };
        // Linux archives keep the real app in bin/, the launcher at root.
        let root = if dir.file_name()? == "bin" {
            dir.parent()?
        } else {
            dir
        };
        Some(root.join("extras/prolink").join(name))
    }
}

fn packaged_tool() -> Option<PathBuf> {
    let path = companion_path(&std::env::current_exe().ok()?, cfg!(target_os = "macos"))?;
    path.symlink_metadata().ok()?.is_file().then_some(path)
}

fn packaged_live_tool() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let path =
            companion_path(&std::env::current_exe().ok()?, false)?.with_file_name("prolink.exe");
        path.symlink_metadata().ok()?.is_file().then_some(path)
    }
    #[cfg(not(windows))]
    packaged_tool()
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Interfaces,
    Scan,
    Capture,
    Doctor,
}

impl Action {
    fn uses_companion(self) -> bool {
        !cfg!(windows) || matches!(self, Self::Capture | Self::Doctor)
    }
}

enum ToolOutput {
    Text(String),
    Integrity(IntegrityReport),
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExportFormat {
    Classic,
    OneLibrary,
    Both,
    None,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum FindingSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, serde::Deserialize)]
struct IntegrityFinding {
    severity: FindingSeverity,
    #[serde(default)]
    code: String,
    message: String,
    track_id: Option<u32>,
    playlist_id: Option<u32>,
    position: Option<usize>,
    relative_path: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct IntegrityCounts {
    errors: usize,
    warnings: usize,
    information: usize,
    omitted_findings: usize,
}

#[derive(Debug, serde::Deserialize)]
struct IntegrityReport {
    schema_version: u8,
    format: ExportFormat,
    classic_inspected: bool,
    one_library_detected: bool,
    analysis_validation_requested: bool,
    analysis_validation_budget_exhausted: bool,
    tracks: usize,
    playlists: usize,
    counts: IntegrityCounts,
    findings: Vec<IntegrityFinding>,
    // Retain the exact validated helper response so JSON export keeps codes
    // and any additive v1 metadata this UI does not render.
    #[serde(skip)]
    original_json: Vec<u8>,
    #[serde(skip)]
    readiness: Option<Readiness>,
}

fn integrity_report(code: Option<i32>, out: &[u8]) -> io::Result<IntegrityReport> {
    if code == Some(2) {
        return Err(io::Error::other(
            "This standalone LINK tool does not recognize the export integrity check. Install a current Recordbox package.",
        ));
    }
    if !matches!(code, Some(0 | 1)) {
        return Err(io::Error::other(
            "The export integrity checker did not finish normally.",
        ));
    }
    // Exit 1 is a report with blocking findings, not an execution error.
    let mut report: IntegrityReport = serde_json::from_slice(out).map_err(|_| {
        io::Error::other("The LINK tool did not return a valid export integrity report.")
    })?;
    let classic_present = matches!(report.format, ExportFormat::Classic | ExportFormat::Both);
    let one_library_present =
        matches!(report.format, ExportFormat::OneLibrary | ExportFormat::Both);
    let blocked = !report.classic_inspected || report.counts.errors != 0;
    let total = report
        .counts
        .errors
        .checked_add(report.counts.warnings)
        .and_then(|n| n.checked_add(report.counts.information));
    let mut shown = [0usize; 3];
    for finding in &report.findings {
        shown[match finding.severity {
            FindingSeverity::Error => 0,
            FindingSeverity::Warning => 1,
            FindingSeverity::Info => 2,
        }] += 1;
    }
    let displayed_total = report
        .findings
        .len()
        .checked_add(report.counts.omitted_findings);
    if report.schema_version != 1
        || report.classic_inspected && !classic_present
        || report.one_library_detected != one_library_present
        || blocked != (code == Some(1))
        || !report.analysis_validation_requested
        || report.analysis_validation_budget_exhausted && !report.classic_inspected
        || shown[0] > report.counts.errors
        || shown[1] > report.counts.warnings
        || shown[2] > report.counts.information
        || report.findings.len() > 500
        || total.is_none()
        || total != displayed_total
    {
        return Err(io::Error::other(
            "The LINK tool returned an unsupported or inconsistent export integrity report.",
        ));
    }
    report.original_json = out.to_vec();
    Ok(report)
}

impl IntegrityReport {
    fn check_readiness(&mut self, root: &Path) {
        let classic_present = matches!(self.format, ExportFormat::Classic | ExportFormat::Both);
        let classic_audio = self.classic_inspected.then(|| {
            let mut problems = std::collections::HashSet::new();
            let mut incomplete = false;
            for finding in &self.findings {
                if finding.code.starts_with("audio_") {
                    if let Some(id) = finding.track_id {
                        problems.insert(id);
                    } else {
                        incomplete = true;
                    }
                } else if matches!(finding.severity, FindingSeverity::Error)
                    && finding.code.is_empty()
                {
                    incomplete = true;
                }
            }
            let reported_issues = problems.len();
            let complete =
                !incomplete && (self.counts.omitted_findings == 0 || self.counts.errors == 0);
            ClassicAudio {
                tracks: self.tracks,
                reported_issues,
                readable_nonempty: complete
                    .then(|| self.tracks.checked_sub(reported_issues))
                    .flatten(),
            }
        });
        self.readiness = Some(Readiness::check(
            root,
            classic_present,
            self.one_library_detected,
            classic_audio,
            true,
        ));
    }

    fn summary(&self) -> String {
        let format = match self.format {
            ExportFormat::Classic => "Classic Device Library",
            ExportFormat::OneLibrary => "OneLibrary only",
            ExportFormat::Both => "Classic Device Library and OneLibrary",
            ExportFormat::None => "No supported export catalog",
        };
        // Never interpolate finding text, track names, paths, IDs or helper
        // metadata into this clipboard-safe variant.
        let classic = if self.classic_inspected {
            format!("{} tracks, {} playlists", self.tracks, self.playlists)
        } else {
            "not inspected".into()
        };
        let one_library = if self.one_library_detected && self.readiness.is_none() {
            "OneLibrary: detected only; contents not checked\n"
        } else {
            ""
        };
        let mut summary = format!(
            "USB export integrity\nFormat: {format}\nClassic catalog: {classic}\n{one_library}Errors: {} | Warnings: {} | Notices: {} | Not listed: {}",
            self.counts.errors,
            self.counts.warnings,
            self.counts.information,
            self.counts.omitted_findings
        );
        if let Some(readiness) = &self.readiness {
            summary.push('\n');
            summary.push_str(&readiness.lines().join("\n"));
            summary.push_str("\nCatalog compatibility only; physical playback not tested.");
        }
        summary
    }

    fn save_json(&self, destination: &Path) -> io::Result<()> {
        let folder = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        // Write a complete local sibling before exposing the final name. Do
        // not trust every native dialog/backend to prevent overwriting.
        let mut pending = tempfile::NamedTempFile::new_in(folder)?;
        if let Some(readiness) = &self.readiness {
            let mut original: serde_json::Value = serde_json::from_slice(&self.original_json)?;
            let object = original
                .as_object_mut()
                .ok_or_else(|| io::Error::other("Not a report object"))?;
            let supplement = serde_json::to_value(readiness)?;
            for (key, value) in supplement.as_object().expect("readiness is a struct") {
                // Respect the helper's wire schema. New app evidence is additive.
                object.entry(key.clone()).or_insert_with(|| value.clone());
            }
            serde_json::to_writer(&mut pending, &original)?;
        } else {
            pending.write_all(&self.original_json)?;
        }
        pending
            .persist_noclobber(destination)
            .map_err(|err| err.error)?;
        Ok(())
    }

    fn ui(&self, ui: &mut eframe::egui::Ui) {
        ui.strong(match self.format {
            ExportFormat::Classic => "Classic Device Library found",
            ExportFormat::OneLibrary => "OneLibrary found; no classic Device Library",
            ExportFormat::Both => "Classic Device Library and OneLibrary found",
            ExportFormat::None => "No supported export catalog found",
        });
        if self.classic_inspected {
            ui.label(format!(
                "Classic catalog: {} tracks, {} playlists.",
                self.tracks, self.playlists
            ));
        } else {
            ui.label("The classic catalog could not be checked.");
        }
        if let Some(readiness) = &self.readiness {
            ui.separator();
            ui.strong("Which decks can read this USB catalog?");
            for line in readiness.lines() {
                ui.label(line);
            }
            ui.hyperlink_to("AlphaTheta USB compatibility table", usb_readiness::SOURCE);
            ui.weak("Catalog format only. This does not test firmware, drive formatting, codecs or playback on a deck.");
            ui.separator();
        } else if self.one_library_detected {
            ui.label("OneLibrary was detected by filename only. Its contents were not checked.");
        }
        ui.label(format!(
            "{} errors · {} warnings",
            self.counts.errors, self.counts.warnings
        ));
        if self.analysis_validation_budget_exhausted {
            ui.label("Some analysis files were not checked because the read limit was reached.");
        }
        if self.counts.omitted_findings != 0 {
            ui.label(format!(
                "{} additional findings are not listed.",
                self.counts.omitted_findings
            ));
        }
        if !self.findings.is_empty() {
            crate::ui_dialogs::dialog_list(ui, 3)
                .id_salt("prolink-export-integrity-findings")
                .show(ui, |ui| {
                    for finding in &self.findings {
                        let level = match finding.severity {
                            FindingSeverity::Error => "Error",
                            FindingSeverity::Warning => "Warning",
                            FindingSeverity::Info => "Info",
                        };
                        let mut details = Vec::new();
                        if let Some(id) = finding.track_id {
                            details.push(format!("track #{id}"));
                        }
                        if let Some(id) = finding.playlist_id {
                            details.push(format!("playlist #{id}"));
                        }
                        if let Some(position) = finding.position {
                            details.push(format!("entry {position}"));
                        }
                        ui.label(format!("{level}: {}", finding.message));
                        if !details.is_empty() {
                            ui.weak(details.join(" · "));
                        }
                        if let Some(path) = &finding.relative_path {
                            ui.weak(path);
                        }
                    }
                });
        }
        ui.weak("This file check does not verify audio decoding or physical deck compatibility.");
    }
}

fn interface_rows(text: &str) -> Vec<(String, String)> {
    let mut by_name = BTreeMap::new();
    for (name, address) in text.lines().filter_map(|line| {
        let line = line.trim();
        let line = line
            .strip_suffix("link-local — probably this one")
            .or_else(|| line.strip_suffix("link-local"))
            .unwrap_or(line);
        let (rest, _) = line.trim_end().rsplit_once(char::is_whitespace)?;
        let (rest, _) = rest.trim_end().rsplit_once(char::is_whitespace)?;
        let (name, address) = rest.trim_end().rsplit_once(char::is_whitespace)?;
        let name = name.trim();
        let address = address.parse::<Ipv4Addr>().ok()?;
        // Do not present loopback or adapters outside the isolated default
        // LINK subnet as safe choices. No fallback to automatic binding.
        (address.is_link_local() && !name.is_empty() && !name.chars().any(char::is_control))
            .then(|| (name.to_owned(), address))
    }) {
        // The helper takes a name, not an address; do not offer a choice it
        // cannot bind unambiguously. Identical repeated rows are harmless.
        by_name
            .entry(name)
            .and_modify(|candidate: &mut Option<Ipv4Addr>| {
                if *candidate != Some(address) {
                    *candidate = None;
                }
            })
            .or_insert(Some(address));
    }
    by_name
        .into_iter()
        .filter_map(|(name, ip)| ip.map(|ip| (name, ip.to_string())))
        .take(64)
        .collect()
}

fn capture(
    reader: impl Read + Send + 'static,
    limit: u64,
) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut reader = reader;
        // Keep bounded evidence, but keep draining so a verbose helper
        // neither blocks on a full pipe nor dies from a broken pipe.
        reader.by_ref().take(limit + 1).read_to_end(&mut bytes)?;
        io::copy(&mut reader, &mut io::sink())?;
        Ok(bytes)
    })
}

fn run_tool(
    path: Option<&Path>,
    action: Action,
    interface: &str,
    selection: Option<PathBuf>,
) -> io::Result<ToolOutput> {
    #[cfg(windows)]
    if path.is_none() {
        match action {
            Action::Interfaces => {
                return crate::pro_link_windows::adapter_list().map(ToolOutput::Text)
            }
            Action::Scan => {
                return crate::pro_link_windows::discover(interface).map(ToolOutput::Text)
            }
            Action::Capture | Action::Doctor => {}
        }
    }
    let path = path.ok_or_else(|| io::Error::other("The standalone LINK tool is not included"))?;
    let mut cmd = Command::new(path);
    match action {
        Action::Interfaces => {
            cmd.arg("interfaces");
        }
        Action::Scan => {
            // Separate argv values; never invoke a shell, sudo, serve, or announce.
            cmd.args(["devices", "--interface", interface, "--seconds", "5"]);
        }
        Action::Capture => {
            let file = selection
                .as_deref()
                .ok_or_else(|| io::Error::other("No capture selected"))?;
            cmd.args(["pcap", "--"]).arg(file);
        }
        Action::Doctor => {
            let root = selection
                .as_deref()
                .ok_or_else(|| io::Error::other("No export folder selected"))?;
            cmd.args(["doctor", "--json", "--check-analysis", "--"])
                .arg(root);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (stdout_limit, timeout) = if action == Action::Doctor {
        (INTEGRITY_OUTPUT_LIMIT, INTEGRITY_TIMEOUT)
    } else {
        (OUTPUT_LIMIT, COMMAND_TIMEOUT)
    };
    let stdout = capture(child.stdout.take().expect("stdout was piped"), stdout_limit);
    let stderr = capture(child.stderr.take().expect("stderr was piped"), OUTPUT_LIMIT);
    let deadline = Instant::now() + timeout;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "LINK tool did not finish",
                ));
            }
            Err(err) => break Err(err),
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = result?;
    let read = |handle: std::thread::JoinHandle<io::Result<Vec<u8>>>| {
        handle
            .join()
            .map_err(|_| io::Error::other("LINK tool output reader stopped"))?
    };
    let out = read(stdout)?;
    let err = read(stderr)?;
    if action == Action::Doctor {
        if out.len() as u64 > INTEGRITY_OUTPUT_LIMIT {
            return Err(io::Error::other(
                "The export integrity report exceeded the output limit.",
            ));
        }
        let mut report = integrity_report(status.code(), &out)?;
        if let Some(root) = &selection {
            report.check_readiness(root);
        }
        Ok(ToolOutput::Integrity(report))
    } else if status.success() && out.len() as u64 > OUTPUT_LIMIT {
        Err(io::Error::other(
            "The LINK tool output exceeded the display limit.",
        ))
    } else if status.success() {
        Ok(ToolOutput::Text(
            String::from_utf8_lossy(&out).trim().to_owned(),
        ))
    } else {
        Err(io::Error::other(format!(
            "LINK tool exited with {status}: {}",
            String::from_utf8_lossy(&err[..err.len().min(OUTPUT_LIMIT as usize)]).trim()
        )))
    }
}

#[derive(Default)]
pub(crate) struct ToolPanel {
    window_open: bool,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    share: crate::pro_link_share::SharePanel,
    interfaces: Vec<(String, String)>,
    selected: Option<String>,
    selected_from_live_tool: bool,
    pending: Option<(Action, Receiver<io::Result<ToolOutput>>)>,
    integrity: Option<IntegrityReport>,
    integrity_root: Option<PathBuf>,
    integrity_open: bool,
    integrity_message: String,
    message: String,
    scan_message: String,
}

impl ToolPanel {
    /// Opening the console is UI-only: no helper, scan or share starts here.
    pub(crate) fn open_window(&mut self) {
        self.window_open = true;
    }

    pub(crate) fn sharing_in_progress(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            self.share.is_running()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            false
        }
    }

    pub(crate) fn window(
        &mut self,
        ctx: &eframe::egui::Context,
        exporting: bool,
        hub: Option<&std::sync::Arc<crate::midi::Hub>>,
    ) {
        if !self.window_open {
            return;
        }
        let mut open = self.window_open;
        eframe::egui::Window::new("PRO DJ LINK")
            .id(eframe::egui::Id::new("pro-dj-link-console"))
            .open(&mut open)
            .default_width(540.0)
            .resizable(true)
            .scroll([false, true])
            .show_workspace(ctx, "link_console", |ui| {
                ui.label("Share a prepared Device Library export with CDJs or an XDJ-RX3 for playback on the decks.");
                ui.weak("Closing this window does not stop sharing. Reopen it and use Stop Sharing before disconnecting.");
                self.ui(ui, exporting, hub);
            });
        self.window_open = open;
    }

    pub(crate) fn tick(&mut self, ctx: &eframe::egui::Context) {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.share.tick(ctx);
        self.poll_result();
        if self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub(crate) fn stop_share(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.share.stop();
    }

    fn start(&mut self, action: Action, selection: Option<PathBuf>) {
        if self.pending.is_some() {
            return;
        }
        let path = if matches!(action, Action::Interfaces | Action::Scan) {
            packaged_live_tool()
        } else {
            packaged_tool()
        };
        if path.is_none() && action.uses_companion() {
            *self.message_for(action) = "The standalone LINK tool is not in this build.".into();
            return;
        }
        if action == Action::Scan && self.selected_from_live_tool != path.is_some() {
            self.message = "The LINK helper changed. Refresh adapters and choose one again.".into();
            return;
        }
        if action == Action::Interfaces {
            self.selected_from_live_tool = path.is_some();
            self.interfaces.clear();
            self.selected = None;
            self.scan_message.clear();
        }
        let interface = self.selected.clone().unwrap_or_default();
        if action == Action::Scan && !self.interfaces.iter().any(|(name, _)| name == &interface) {
            return;
        }
        let (send, receive) = mpsc::channel();
        match std::thread::Builder::new()
            .name("link-tool".into())
            .spawn(move || {
                let _ = send.send(run_tool(path.as_deref(), action, &interface, selection));
            }) {
            Ok(_) => {
                self.pending = Some((action, receive));
                *self.message_for(action) = match action {
                    Action::Interfaces => "Checking adapters…",
                    Action::Scan => "Listening for CDJs…",
                    Action::Capture => "Reading capture offline…",
                    Action::Doctor => "Checking the export offline…",
                }
                .into();
            }
            Err(err) => *self.message_for(action) = err.to_string(),
        }
    }

    fn message_for(&mut self, action: Action) -> &mut String {
        match action {
            Action::Doctor => &mut self.integrity_message,
            Action::Scan => &mut self.scan_message,
            _ => &mut self.message,
        }
    }

    fn open_integrity(&mut self, root: PathBuf) {
        if self.pending.is_some() {
            return;
        }
        self.integrity_root = Some(root.clone());
        self.integrity_open = true;
        self.integrity = None;
        self.start(Action::Doctor, Some(root));
    }

    /// Entry point for the selected device's context menu and Sync Manager.
    /// A read-only check does not depend on whether that device can be written.
    pub(crate) fn device_integrity_button(
        &mut self,
        ui: &mut eframe::egui::Ui,
        root: &Path,
        exporting: bool,
    ) -> bool {
        use eframe::egui;
        let disabled = if exporting {
            Some("Wait for the export to finish before checking a device.")
        } else if self.pending.is_some() {
            Some("Wait for the current LINK tool operation to finish.")
        } else if packaged_tool().is_none() {
            Some("The standalone LINK tool is not included in this build.")
        } else {
            None
        };
        let response = ui
            .add_enabled(
                disabled.is_none(),
                egui::Button::new("Check USB export integrity…"),
            )
            .on_disabled_hover_text(disabled.unwrap_or_default())
            .on_hover_text("Check this device without sharing or changing its export.");
        if response.clicked() {
            self.open_integrity(root.to_path_buf());
            ui.ctx().request_repaint();
            return true;
        }
        false
    }

    pub(crate) fn integrity_window(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui;
        if !self.integrity_open {
            return;
        }
        egui::Window::new("USB export integrity")
            .id(egui::Id::new("prolink-export-integrity"))
            .open(&mut self.integrity_open)
            .collapsible(false)
            .resizable(true)
            .default_size([520.0, 560.0])
            .show_workspace(ctx, "export_integrity", |ui| {
                egui::ScrollArea::both()
                    .id_salt("integrity-report")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        if let Some(root) = &self.integrity_root {
                            ui.label(root.display().to_string());
                        }
                        if !self.integrity_message.is_empty() {
                            ui.label(&self.integrity_message);
                        }
                        if let Some(report) = &self.integrity {
                            report.ui(ui);
                            ui.horizontal(|ui| {
                                if ui
                                    .button("Copy Summary")
                                    .on_hover_text("Copy counts and format only, without paths or finding details.")
                                    .clicked()
                                {
                                    ui.ctx().copy_text(report.summary());
                                    self.integrity_message = "Summary copied without paths or finding details.".into();
                                }
                                if ui
                                    .button("Save JSON…")
                                    .on_hover_text("Save the full report, which can contain track paths. Existing files are not replaced.")
                                    .clicked()
                                {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .set_title("Save USB export integrity report")
                                        .set_file_name("usb-export-integrity.json")
                                        .add_filter("JSON report", &["json"])
                                        .save_file()
                                    {
                                        self.integrity_message = match report.save_json(&path) {
                                            Ok(()) => "Full JSON report saved.".into(),
                                            Err(err) if err.kind() == io::ErrorKind::AlreadyExists =>
                                                "That file already exists. Choose a new name to save the report.".into(),
                                            Err(err) => format!("Could not save the report: {err}"),
                                        };
                                    }
                                }
                            });
                            ui.weak("The full JSON can contain track paths. Review it before sharing.");
                        }
                        if matches!(self.pending, Some((Action::Doctor, _))) {
                            ui.ctx().request_repaint_after(Duration::from_millis(100));
                        }
                    });
            });
    }

    fn poll_result(&mut self) {
        let result = self
            .pending
            .as_ref()
            .and_then(|(action, rx)| match rx.try_recv() {
                Ok(result) => Some((*action, result)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some((*action, Err(io::Error::other("LINK tool stopped"))))
                }
            });
        if let Some((action, result)) = result {
            self.pending = None;
            if action == Action::Interfaces {
                self.interfaces.clear();
                self.selected = None; // always require a fresh explicit choice
            }
            let message = match result {
                Ok(ToolOutput::Text(out)) if action == Action::Interfaces => {
                    self.interfaces = if self.selected_from_live_tool {
                        interface_rows(&out)
                    } else {
                        out.lines()
                            .filter_map(|line| line.split_once('\t'))
                            .take(64)
                            .map(|(key, label)| (key.to_owned(), label.to_owned()))
                            .collect()
                    };
                    if self.interfaces.is_empty() {
                        "No adapter has a 169.254.x.x address. Check the cable and the dedicated adapter's IPv4 link-local setting.".into()
                    } else {
                        "Choose the isolated CDJ Ethernet adapter or the RX3 USB network adapter."
                            .into()
                    }
                }
                Ok(ToolOutput::Text(out)) if out.is_empty() => "No devices reported.".into(),
                Ok(ToolOutput::Text(out)) => out,
                Ok(ToolOutput::Integrity(report)) => {
                    self.integrity = Some(report);
                    String::new()
                }
                Err(err) => err.to_string(),
            };
            *self.message_for(action) = message;
        }
    }

    fn ui(
        &mut self,
        ui: &mut eframe::egui::Ui,
        exporting: bool,
        hub: Option<&std::sync::Arc<crate::midi::Hub>>,
    ) {
        use eframe::egui;
        ui.separator();
        ui.hyperlink_to(
            "ProLink 0.8.4 standalone downloads",
            "https://github.com/fantuz/prolink/releases/tag/v0.8.4",
        );
        ui.strong("1. Select a LINK adapter");

        let tool = packaged_tool();
        if tool.is_none() && !cfg!(windows) {
            ui.label("The standalone LINK tool is not included in this build.");
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            self.share.ui(ui, None, None, false, hub);
            return;
        }
        let idle = self.pending.is_none();
        let live = packaged_live_tool();
        if cfg!(windows) && live.is_none() {
            ui.label("This build can find decks on a selected wired adapter, but does not include the sharing helper.");
        }
        {
            ui.label("Use an isolated Ethernet switch for CDJs. For RX3 USB Link Export, install the Link Export driver if needed and connect the rear USB-B port. Finding adapters does not start sharing.");
            let can_scan = idle && !self.sharing_in_progress();
            if ui
                .add_enabled(can_scan, egui::Button::new("Find network adapters"))
                .clicked()
            {
                self.start(Action::Interfaces, None);
            }
            let before = self.selected.clone();
            ui.add_enabled_ui(can_scan, |ui| {
                egui::ComboBox::from_id_salt("prolink-explicit-interface")
                    .selected_text(
                        self.selected
                            .as_ref()
                            .and_then(|key| self.interfaces.iter().find(|(id, _)| id == key))
                            .map(|(id, detail)| {
                                if !self.selected_from_live_tool {
                                    detail.clone()
                                } else {
                                    format!("{id} ({detail})")
                                }
                            })
                            .unwrap_or_else(|| "Select LINK adapter".into()),
                    )
                    .show_ui(ui, |ui| {
                        for (name, ip) in &self.interfaces {
                            ui.selectable_value(
                                &mut self.selected,
                                Some(name.clone()),
                                if !self.selected_from_live_tool {
                                    ip.clone()
                                } else {
                                    format!("{name} ({ip})")
                                },
                            );
                        }
                    });
            });
            if before != self.selected {
                self.scan_message.clear();
            }
            if ui
                .add_enabled(
                    can_scan && self.selected.is_some(),
                    egui::Button::new("Find CDJs (optional, listen only)"),
                )
                .clicked()
            {
                self.start(Action::Scan, None);
            }
            if !self.scan_message.is_empty() {
                ui.label(&self.scan_message);
            }
        }
        ui.separator();
        ui.strong("2. Check the export or inspect a capture (optional)");
        if ui
            .add_enabled(
                idle && tool.is_some(),
                egui::Button::new("Inspect capture offline…"),
            )
            .clicked()
        {
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("LINK capture", &["pcap", "pcapng"])
                .pick_file()
            {
                self.start(Action::Capture, Some(file));
            }
        }
        if ui
            .add_enabled(
                idle && tool.is_some() && !exporting,
                egui::Button::new("Check USB export integrity…"),
            )
            .on_disabled_hover_text(if exporting {
                "Wait for the export to finish before checking a device."
            } else {
                "The standalone LINK tool must be available and idle."
            })
            .on_hover_text(
                "Choose the folder containing PIONEER. This check does not share or modify it.",
            )
            .clicked()
        {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Choose the USB export root")
                .pick_folder()
            {
                self.open_integrity(folder);
            }
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        self.share.ui(
            ui,
            live.as_deref(),
            self.selected
                .as_deref()
                .filter(|_| self.selected_from_live_tool),
            idle && !exporting,
            hub,
        );
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let _ = (tool, hub);
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_link_console_does_not_scan_or_share() {
        let mut panel = ToolPanel::default();
        panel.open_window();
        let ctx = eframe::egui::Context::default();
        let output = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            panel.window(ctx, false, None)
        });
        assert!(!output.shapes.is_empty());
        assert!(panel.window_open);
        assert!(panel.pending.is_none());
        assert!(panel.selected.is_none());
        assert!(!panel.sharing_in_progress());
    }

    #[test]
    fn only_link_local_rows_are_choices() {
        let input = "NAME ADDRESS BROADCAST MAC\nen7 169.254.8.2 x y\nEthernet 2 169.254.8.3 x y link-local\nlo 127.0.0.1 x y\nwlan0 192.168.1.2 x y";
        assert_eq!(
            interface_rows(input),
            vec![
                ("Ethernet 2".into(), "169.254.8.3".into()),
                ("en7".into(), "169.254.8.2".into())
            ]
        );
    }

    #[test]
    fn adapter_options_deduplicate_and_refuse_ambiguous_names() {
        let text = "en0 169.254.1.1 x y\nen0 169.254.1.2 x y\nen1 169.254.2.1 x y\nen1 169.254.2.1 x y\nnot\tvalid 169.254.3.1 x y";
        assert_eq!(
            interface_rows(text),
            vec![("en1".into(), "169.254.2.1".into())]
        );
    }

    #[test]
    fn tool_capture_drains_and_retains_a_single_overflow_byte() {
        let contents = vec![42; 64 * 1024];
        let out = capture(std::io::Cursor::new(contents), 32)
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(out, vec![42; 33]);
    }

    #[test]
    fn checker_rejects_inconsistent_severities_and_uninspected_budgets() {
        let mut report = example_report("classic", true, 0);
        report["counts"]["warnings"] = serde_json::json!(1);
        report["findings"] = serde_json::json!([{"severity": "error", "message": "fixture"}]);
        assert!(integrity_report(Some(0), report.to_string().as_bytes()).is_err());
        let mut report = example_report("one_library", false, 1);
        report["analysis_validation_budget_exhausted"] = serde_json::json!(true);
        assert!(integrity_report(Some(1), report.to_string().as_bytes()).is_err());
    }

    #[test]
    fn scan_and_capture_results_do_not_replace_each_other() {
        let mut panel = ToolPanel::default();
        *panel.message_for(Action::Scan) = "deck on en0".into();
        *panel.message_for(Action::Capture) = "capture".into();
        assert_eq!(panel.scan_message, "deck on en0");
        assert_eq!(panel.message, "capture");
    }

    fn example_report(format: &str, inspected: bool, errors: u8) -> serde_json::Value {
        use serde_json::json;

        json!({
            "schema_version": 1,
            "format": format,
            "classic_inspected": inspected,
            "one_library_detected": matches!(format, "both" | "one_library"),
            "analysis_validation_requested": true,
            "analysis_validation_budget_exhausted": false,
            "tracks": 0,
            "playlists": 0,
            "counts": { "errors": errors, "warnings": 0, "information": 0, "omitted_findings": errors },
            "findings": []
        })
    }

    #[test]
    fn checker_preserves_nonzero_reports_and_detects_old_helper() {
        let both = example_report("both", true, 0);
        let both = integrity_report(Some(0), both.to_string().as_bytes()).unwrap();
        assert!(both.classic_inspected && both.one_library_detected);

        let one = example_report("one_library", false, 1).to_string();
        let result = integrity_report(Some(1), one.as_bytes()).unwrap();
        assert!(!result.classic_inspected && result.one_library_detected);
        assert!(matches!(result.format, ExportFormat::OneLibrary));

        let fallback = integrity_report(Some(2), b"unrecognized subcommand").unwrap_err();
        assert!(fallback
            .to_string()
            .contains("Install a current Recordbox package"));
    }

    #[test]
    fn copy_summary_never_contains_findings_or_metadata_but_json_preserves_them() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let destination = temp.path().join("USB report.json");
        let mut report = example_report("both", true, 0);
        report["tracks"] = serde_json::json!(1);
        report["playlists"] = serde_json::json!(3);
        report["counts"]["warnings"] = serde_json::json!(1);
        report["future_field"] = serde_json::json!("private performer");
        report["findings"] = serde_json::json!([{
            "severity": "warning",
            "code": "analysis_missing",
            "message": "Private diagnosis for Café DJ",
            "track_id": 33,
            "playlist_id": 44,
            "position": 3,
            "relative_path": "Contents/Café DJ.mp3",
            "future_detail": { "marker": "private note" },
        }]);
        let raw = serde_json::to_vec_pretty(&report).unwrap();
        let validated = integrity_report(Some(0), &raw)?;
        assert_eq!(
            validated.summary(),
            "USB export integrity\nFormat: Classic Device Library and OneLibrary\nClassic catalog: 1 tracks, 3 playlists\nOneLibrary: detected only; contents not checked\nErrors: 0 | Warnings: 1 | Notices: 0 | Not listed: 0"
        );
        validated.save_json(&destination)?;
        assert_eq!(std::fs::read(&destination)?, raw);
        Ok(())
    }

    #[test]
    fn usb_readiness_adds_model_and_file_evidence_without_altering_helper_fields() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let mut original = example_report("both", true, 0);
        original["tracks"] = serde_json::json!(2);
        original["counts"]["errors"] = serde_json::json!(1);
        original["findings"] = serde_json::json!([{
            "severity": "error", "code": "audio_missing", "track_id": 2,
            "message": "private title", "relative_path": "/Contents/Café.mp3"
        }]);
        let mut result = integrity_report(Some(1), original.to_string().as_bytes())?;
        result.readiness = Some(Readiness::check(
            temp.path(),
            true,
            true,
            Some(ClassicAudio {
                tracks: 2,
                reported_issues: 1,
                readable_nonempty: Some(1),
            }),
            false,
        ));
        let destination = temp.path().join("report.json");
        result.save_json(&destination)?;
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(destination)?)?;
        assert_eq!(
            saved["deck_compatibility"]["classic"]["status"],
            "inspected"
        );
        assert_eq!(
            saved["deck_compatibility"]["one_library"]["status"],
            "present_unchecked"
        );
        assert_eq!(
            saved["deck_compatibility"]["hardware_playback_verified"],
            false
        );
        assert_eq!(
            saved["file_evidence"]["classic_audio"]["readable_nonempty"],
            1
        );
        assert!(saved["file_evidence"]["one_library_audio"].is_null());
        for (key, value) in original.as_object().unwrap() {
            assert_eq!(saved[key], *value);
        }
        let summary = result.summary();
        assert!(summary.contains("CDJ-3000X") && summary.contains("1/2 referenced files"));
        assert!(!summary.contains("private title") && !summary.contains("Café"));
        Ok(())
    }

    #[test]
    fn save_json_does_not_replace_an_existing_file() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let destination = temp.path().join("report.json");
        std::fs::write(&destination, b"original contents")?;
        let raw = example_report("classic", true, 0).to_string();
        let report = integrity_report(Some(0), raw.as_bytes())?;
        let error = report.save_json(&destination).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(destination)?, b"original contents");
        assert_eq!(std::fs::read_dir(temp.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn checker_rejects_bad_schema_invalid_format_and_contradictory_status() {
        let mut report = example_report("classic", true, 0);
        assert!(integrity_report(Some(1), report.to_string().as_bytes()).is_err());
        report["schema_version"] = serde_json::json!(2);
        assert!(integrity_report(Some(0), report.to_string().as_bytes()).is_err());
        report["schema_version"] = serde_json::json!(1);
        report["one_library_detected"] = serde_json::json!(true);
        assert!(integrity_report(Some(0), report.to_string().as_bytes()).is_err());
        assert!(integrity_report(Some(0), b"ordinary help text").is_err());
    }

    #[test]
    fn render_report_in_shared_panel_without_opening_a_window() {
        let mut report = example_report("both", true, 0);
        report["counts"]["warnings"] = serde_json::json!(1);
        report["findings"] = serde_json::json!([{
            "severity": "warning",
            "message": "No analysis file found",
            "track_id": 7,
            "relative_path": "Contents/Café track.mp3",
        }]);
        let report = integrity_report(Some(0), report.to_string().as_bytes()).unwrap();
        let ctx = eframe::egui::Context::default();
        let output = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            eframe::egui::CentralPanel::default().show(ctx, |ui| report.ui(ui));
        });
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn device_checker_finishes_and_renders_without_preferences() {
        let (send, receive) = mpsc::channel();
        let root = PathBuf::from("selected USB");
        let mut panel = ToolPanel {
            pending: Some((Action::Doctor, receive)),
            integrity_root: Some(root.clone()),
            integrity_open: true,
            integrity_message: "Checking the export offline…".into(),
            ..Default::default()
        };
        // Another menu invocation must not swap the selected drive mid-check.
        panel.open_integrity(PathBuf::from("another USB"));
        assert_eq!(panel.integrity_root.as_ref(), Some(&root));
        let payload = example_report("both", true, 0).to_string();
        let report = integrity_report(Some(0), payload.as_bytes()).unwrap();
        assert!(send.send(Ok(ToolOutput::Integrity(report))).is_ok());

        let ctx = eframe::egui::Context::default();
        let output = ctx.run(eframe::egui::RawInput::default(), |ctx| {
            panel.tick(ctx);
            panel.integrity_window(ctx);
        });
        assert!(panel.pending.is_none());
        assert!(panel.integrity_message.is_empty());
        assert!(panel.integrity.as_ref().unwrap().one_library_detected);
        assert!(!output.shapes.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn checker_uses_separate_literal_arguments_and_accepts_exit_one() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("Café USB ; do not interpret");
        std::fs::create_dir(&root)?;
        let helper = temp.path().join("fake-prolink");
        let report = example_report("one_library", false, 1);
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = doctor ] && [ \"$2\" = --json ] && [ \"$3\" = --check-analysis ] && [ \"$4\" = -- ] && [ \"$5\" = \"$(dirname \"$0\")/Café USB ; do not interpret\" ] && [ \"$#\" = 5 ] || exit 2\nprintf '%s' '{}'\nexit 1\n",
            report
        );
        std::fs::write(&helper, script)?;
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))?;
        match run_tool(Some(&helper), Action::Doctor, "", Some(root))? {
            ToolOutput::Integrity(report) => assert!(report.one_library_detected),
            ToolOutput::Text(_) => panic!("checker returned unstructured output"),
        }
        Ok(())
    }

    #[test]
    fn lookup_uses_the_package_layout_and_not_path() {
        let mac = Path::new("/Apps/Recordbox.app/Contents/MacOS/recordbox");
        assert_eq!(
            companion_path(mac, true).unwrap(),
            Path::new("/Apps/Recordbox.app/Contents/Resources/extras/prolink/prolink")
        );
        assert!(companion_path(Path::new("/tmp/recordbox"), true).is_none());
        let expected = if cfg!(windows) {
            "/app/extras/prolink/prolink-offline.exe"
        } else {
            "/app/extras/prolink/prolink"
        };
        assert_eq!(
            companion_path(Path::new("/app/bin/recordbox"), false).unwrap(),
            Path::new(expected)
        );
    }
}
