//! Non-elevated, opt-in diagnostics from the separately packaged prolink CLI.
use std::{
    io::{self, Read},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: u64 = 16 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(9);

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

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Interfaces,
    Scan,
    Capture,
}

fn interface_rows(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut tokens = line.split_ascii_whitespace();
            let name = tokens.next()?;
            let address = tokens.next()?.parse::<Ipv4Addr>().ok()?;
            // Do not present loopback or adapters outside the isolated default
            // LINK subnet as safe choices. No fallback to automatic binding.
            address
                .is_link_local()
                .then(|| (name.to_owned(), address.to_string()))
        })
        .take(64)
        .collect()
}

fn capture(reader: impl Read + Send + 'static) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        reader.take(OUTPUT_LIMIT).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn run_tool(
    path: Option<&Path>,
    action: Action,
    interface: &str,
    capture_path: Option<PathBuf>,
) -> io::Result<String> {
    #[cfg(windows)]
    match action {
        Action::Interfaces => return crate::pro_link_windows::adapter_list(),
        Action::Scan => return crate::pro_link_windows::discover(interface),
        Action::Capture => {}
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
            let file = capture_path.ok_or_else(|| io::Error::other("No capture selected"))?;
            cmd.args(["pcap", "--"]).arg(file);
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
    let stdout = capture(child.stdout.take().expect("stdout was piped"));
    let stderr = capture(child.stderr.take().expect("stderr was piped"));
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "LINK tool did not finish",
                ))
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
    if status.success() {
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    } else {
        Err(io::Error::other(format!(
            "LINK tool exited with {status}: {}",
            String::from_utf8_lossy(&err).trim()
        )))
    }
}

#[derive(Default)]
pub(crate) struct ToolPanel {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    share: crate::pro_link_share::SharePanel,
    interfaces: Vec<(String, String)>,
    selected: Option<String>,
    pending: Option<(Action, Receiver<io::Result<String>>)>,
    message: String,
}

impl ToolPanel {
    pub(crate) fn tick(&mut self, ctx: &eframe::egui::Context) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.share.tick(ctx);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = ctx;
    }

    pub(crate) fn stop_share(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.share.stop();
    }

    fn start(&mut self, action: Action, capture_path: Option<PathBuf>) {
        if self.pending.is_some() {
            return;
        }
        let path = packaged_tool();
        if path.is_none() && (!cfg!(windows) || action == Action::Capture) {
            self.message = "The standalone LINK tool is not in this build.".into();
            return;
        }
        let interface = self.selected.clone().unwrap_or_default();
        if action == Action::Scan && !self.interfaces.iter().any(|(name, _)| name == &interface) {
            return;
        }
        let (send, receive) = mpsc::channel();
        match std::thread::Builder::new()
            .name("link-tool".into())
            .spawn(move || {
                let _ = send.send(run_tool(path.as_deref(), action, &interface, capture_path));
            }) {
            Ok(_) => {
                self.pending = Some((action, receive));
                self.message = match action {
                    Action::Interfaces => "Checking adapters…",
                    Action::Scan => "Listening for CDJs…",
                    Action::Capture => "Reading capture offline…",
                }
                .into();
            }
            Err(err) => self.message = err.to_string(),
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut eframe::egui::Ui) {
        use eframe::egui;
        ui.separator();
        ui.strong("PRO DJ LINK tools");

        let tool = packaged_tool();
        if tool.is_none() && !cfg!(windows) {
            ui.label("The standalone LINK tool is not included in this build.");
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            self.share.ui(ui, None, None, false);
            return;
        }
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
            self.message = match result {
                Ok(out) if action == Action::Interfaces => {
                    #[cfg(windows)]
                    {
                        self.interfaces = out
                            .lines()
                            .filter_map(|line| line.split_once('\t'))
                            .take(64)
                            .map(|(key, label)| (key.to_owned(), label.to_owned()))
                            .collect();
                    }
                    #[cfg(not(windows))]
                    {
                        self.interfaces = interface_rows(&out);
                    }
                    if self.interfaces.is_empty() {
                        "No adapter has a 169.254.x.x address. Check the cable and the dedicated adapter's IPv4 link-local setting.".into()
                    } else {
                        "Choose the Ethernet adapter connected to the CDJs.".into()
                    }
                }
                Ok(out) if out.is_empty() => "No devices reported.".into(),
                Ok(out) => out,
                Err(err) => err.to_string(),
            };
        }
        let idle = self.pending.is_none();
        if cfg!(windows) {
            ui.label("Windows can find decks on a selected wired adapter. Sharing is not enabled.");
        }
        {
            ui.label("Connect the CDJs and this computer to the same isolated Ethernet switch. Finding decks does not share a library.");
            if ui
                .add_enabled(idle, egui::Button::new("Find network adapters"))
                .clicked()
            {
                self.start(Action::Interfaces, None);
            }
            ui.add_enabled_ui(idle, |ui| {
                egui::ComboBox::from_id_salt("prolink-explicit-interface")
                    .selected_text(
                        self.selected
                            .as_ref()
                            .and_then(|key| self.interfaces.iter().find(|(id, _)| id == key))
                            .map(|(id, detail)| {
                                if cfg!(windows) {
                                    detail.clone()
                                } else {
                                    format!("{id} ({detail})")
                                }
                            })
                            .unwrap_or_else(|| "Select LINK Ethernet adapter".into()),
                    )
                    .show_ui(ui, |ui| {
                        for (name, ip) in &self.interfaces {
                            ui.selectable_value(
                                &mut self.selected,
                                Some(name.clone()),
                                if cfg!(windows) {
                                    ip.clone()
                                } else {
                                    format!("{name} ({ip})")
                                },
                            );
                        }
                    });
            });
            if ui
                .add_enabled(
                    idle && self.selected.is_some(),
                    egui::Button::new("Find decks (listen only)"),
                )
                .clicked()
            {
                self.start(Action::Scan, None);
            }
        }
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
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.share
            .ui(ui, tool.as_deref(), self.selected.as_deref(), idle);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = tool;
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_link_local_rows_are_choices() {
        let input = "NAME ADDRESS BROADCAST MAC\nen7 169.254.8.2 x y\nlo 127.0.0.1 x y\nwlan0 192.168.1.2 x y";
        assert_eq!(
            interface_rows(input),
            vec![("en7".into(), "169.254.8.2".into())]
        );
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
