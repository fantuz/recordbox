//! Opt-in LINK sharing from a private, bounded snapshot. The helper never
//! receives the live library directory or the user's original export path.
mod rx3;

use crate::export::usb::{parse_pdb, player_supported};
use eframe::egui;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

const CATALOG: &str = "PIONEER/rekordbox/export.pdb";
const MAX_CATALOG: u64 = 32 * 1024 * 1024;
const MAX_COPY: u64 = 1024 * 1024 * 1024;
const MAX_TRACKS: usize = 128;
const STOP_WAIT: Duration = Duration::from_secs(4);
const READY_WAIT: Duration = Duration::from_secs(20);

fn err(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn media_path(raw: &str, scope: &Path) -> io::Result<PathBuf> {
    let raw = raw.strip_prefix('/').unwrap_or(raw);
    let path = Path::new(raw);
    if raw.contains('\\')
        || raw.contains(':')
        || raw
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        || !path.starts_with(scope)
        || path == scope
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(err(
            "The export contains a reference outside its expected media folders.",
        ));
    }
    Ok(path.to_owned())
}

#[cfg(unix)]
fn open_regular(root: &Path, rel: &Path) -> io::Result<File> {
    let mut path = root.to_owned();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(err("Invalid export path"));
        };
        path.push(name);
        let ty = fs::symlink_metadata(&path)?.file_type();
        if (parts.peek().is_some() && !ty.is_dir()) || (parts.peek().is_none() && !ty.is_file()) {
            return Err(err("The export contains a link or a non-regular file."));
        }
    }
    if !path.canonicalize()?.starts_with(root) {
        return Err(err("Export path leaves the selected folder"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(err("Not a regular export file"));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_regular(root: &Path, rel: &Path) -> io::Result<File> {
    use std::os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    };
    use std::path::Prefix;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let mut components = root.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(err("Choose an absolute path on a local Windows drive."));
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(err(
            "Network and device paths are not allowed for LINK export staging.",
        ));
    };
    if components.next() != Some(Component::RootDir) {
        return Err(err("Choose an absolute path on a local Windows drive."));
    }
    let drive_path = format!(r"{}:\", char::from(letter));
    let drive: Vec<u16> = std::ffi::OsStr::new(&drive_path)
        .encode_wide()
        .chain([0])
        .collect();
    // Windows drive types: removable 2, fixed 3. Never open a network drive.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3) {
        return Err(err(
            "Choose an export on a fixed or removable local Windows drive.",
        ));
    }
    // Verbatim syntax prevents Win32 from interpreting legacy device aliases
    // in filenames such as NUL or CON.
    let mut path = PathBuf::from(format!(r"\\?\{}", drive_path));
    let mut parts = components.chain(rel.components()).peekable();
    let mut parents = Vec::new();
    while let Some(Component::Normal(name)) = parts.next() {
        let name_text = name.to_string_lossy();
        if name_text.ends_with([' ', '.']) || name_text.contains([':', '/', '\\']) {
            return Err(err("The export contains an ambiguous Windows path."));
        }
        path.push(name);
        let directory = parts.peek().is_some();
        // Keep directory handles without DELETE sharing so a checked path
        // cannot be replaced while a child is being opened.
        let file = OpenOptions::new()
            .read(true)
            .share_mode(if directory {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            } else {
                FILE_SHARE_READ
            })
            .custom_flags(
                FILE_FLAG_OPEN_REPARSE_POINT
                    | if directory {
                        FILE_FLAG_BACKUP_SEMANTICS
                    } else {
                        0
                    },
            )
            .open(&path)?;
        let metadata = file.metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (directory && !metadata.is_dir())
            || (!directory && !metadata.is_file())
        {
            return Err(err(
                "The export contains a reparse point or non-regular file.",
            ));
        }
        if !directory {
            return Ok(file);
        }
        parents.push(file);
    }
    Err(err("Invalid export path"))
}

fn copy_bounded(input: File, path: &Path, remaining: &mut u64) -> io::Result<()> {
    let initial = input.metadata()?;
    let bytes = initial.len();
    if bytes > *remaining {
        return Err(err("Test sharing is limited to a 1 GiB export."));
    }
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| err("Missing snapshot directory"))?,
    )?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut input = input;
    let copied = io::copy(&mut input.by_ref().take(bytes + 1), &mut output)?;
    let final_metadata = input.metadata()?;
    if copied != bytes
        || final_metadata.len() != bytes
        || final_metadata.modified().ok() != initial.modified().ok()
    {
        return Err(err(
            "An export file changed during preparation. Export a fresh copy.",
        ));
    }
    *remaining -= copied;
    Ok(())
}

struct Snapshot {
    dir: tempfile::TempDir,
    source: PathBuf,
    tracks: usize,
    playlists: usize,
    bytes: u64,
}

fn prepare(root: PathBuf) -> io::Result<Snapshot> {
    #[cfg(unix)]
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(err("Choose the actual export folder, not a link."));
    }
    #[cfg(unix)]
    let root = root.canonicalize()?;
    let mut catalog = Vec::new();
    open_regular(&root, Path::new(CATALOG))?
        .take(MAX_CATALOG + 1)
        .read_to_end(&mut catalog)?;
    if catalog.len() as u64 > MAX_CATALOG {
        return Err(err(
            "This Device Library catalog is too large for a test share.",
        ));
    }
    let catalog_size = catalog.len() as u64;
    let library = parse_pdb(catalog.clone())
        .map_err(|e| err(format!("Not a readable classic Device Library: {e}")))?;
    if library.tracks.is_empty() || library.tracks.len() > MAX_TRACKS {
        return Err(err(format!(
            "Export a small test playlist (1–{MAX_TRACKS} tracks) to a new folder."
        )));
    }
    let mut files = BTreeSet::new();
    let mut optional = BTreeSet::new();
    for track in library.tracks.values() {
        let audio = media_path(&track.file_path, Path::new("Contents"))?;
        if !audio
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| player_supported(&x.to_ascii_lowercase()))
        {
            return Err(err(format!(
                "The export references an unsupported audio file: {}",
                audio.display()
            )));
        }
        files.insert(audio);
        if !track.analyze_path.is_empty() {
            let scope = if track.analyze_path.starts_with("/.PIONEER/USBANLZ/")
                || track.analyze_path.starts_with(".PIONEER/USBANLZ/")
            {
                Path::new(".PIONEER/USBANLZ")
            } else {
                Path::new("PIONEER/USBANLZ")
            };
            let path = media_path(&track.analyze_path, scope)?;
            let referenced = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or_default();
            optional.extend(["DAT", "EXT", "2EX"].map(|ext| {
                if referenced.eq_ignore_ascii_case(ext) {
                    path.clone()
                } else {
                    path.with_extension(ext)
                }
            }));
        }
        if !track.artwork_path.is_empty() {
            optional.insert(media_path(
                &track.artwork_path,
                Path::new("PIONEER/Artwork"),
            )?);
        }
    }

    let dir = tempfile::Builder::new()
        .prefix("recordbox-link-")
        .tempdir()?;
    let db = dir.path().join(CATALOG);
    fs::create_dir_all(
        db.parent()
            .ok_or_else(|| err("Missing catalog directory"))?,
    )?;
    fs::write(&db, catalog)?;
    let mut available = MAX_COPY - catalog_size;
    for rel in files {
        let file = open_regular(&root, &rel)
            .map_err(|e| err(format!("Can't read export audio {}: {e}", rel.display())))?;
        if file.metadata()?.len() == 0 {
            return Err(err(format!(
                "The export audio file is empty: {}",
                rel.display()
            )));
        }
        copy_bounded(file, &dir.path().join(&rel), &mut available)?;
    }
    for rel in optional {
        match open_regular(&root, &rel) {
            Ok(input) => copy_bounded(input, &dir.path().join(&rel), &mut available)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Snapshot {
        dir,
        source: root,
        tracks: library.tracks.len(),
        playlists: library.nodes.iter().filter(|n| !n.folder).count(),
        bytes: MAX_COPY - available,
    })
}

const READY_LINE: &[u8] = b"press LINK on a CDJ; we should be listed as a source";
const RX3_READY_LINE: &[u8] = b"LINK_EXPORT_READY";

fn read_readiness(mut input: impl Read, line: &[u8], mut on_ready: impl FnMut()) {
    let mut buf = [0u8; 2048];
    let mut seen = 0;
    let mut candidate = true;
    let mut reported = false;
    while let Ok(n) = input.read(&mut buf) {
        if n == 0 {
            break;
        }
        if reported {
            continue;
        }
        for &byte in &buf[..n] {
            if byte == b'\n' {
                if candidate && seen >= line.len() {
                    on_ready();
                    reported = true;
                    break;
                }
                seen = 0;
                candidate = true;
            } else if candidate {
                candidate = line.get(seen).is_some_and(|&expected| expected == byte)
                    || (seen == line.len() && byte == b'\r');
                if candidate {
                    seen += 1;
                }
            }
        }
    }
}

#[derive(Default)]
struct Output {
    ready: bool,
    error: Vec<u8>,
    failure: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Source {
    #[default]
    Player,
    Cdj3000,
    Rx3,
}

impl Source {
    fn command(self, tool: &Path, interface: &str, root: &Path) -> Command {
        let mut cmd = Command::new(tool);
        if self == Self::Rx3 {
            cmd.args(["--interface", interface, "link-export", "--usb"])
                .arg(root)
                .arg("--stop-on-stdin-eof")
                .stdin(Stdio::piped());
        } else {
            cmd.args(["serve", "--interface", interface, "--usb"])
                .arg(root)
                .stdin(Stdio::null());
            if self == Self::Cdj3000 {
                cmd.args(["--generation", "100"]);
            }
        }
        cmd
    }
}

struct Session {
    child: Child,
    snapshot: Snapshot,
    rx3: Option<mpsc::Sender<rx3::Signal>>,
    #[cfg(windows)]
    stop_marker: Option<tempfile::TempDir>,
    output: Arc<Mutex<Output>>,
    started: Instant,
    stopping: Option<Instant>,
    forced_stop: bool,
    interface: String,
}

impl Session {
    fn spawn(
        tool: &Path,
        snapshot: Snapshot,
        interface: &str,
        source: Source,
        hub: Option<&Arc<crate::midi::Hub>>,
    ) -> io::Result<Self> {
        let target = (source == Source::Rx3)
            .then(|| rx3::Target::detect(hub))
            .transpose()?;
        let mut command = source.command(tool, interface, snapshot.dir.path());
        #[cfg(windows)]
        let stop_marker = {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            if target.is_none() {
                let dir = tempfile::Builder::new()
                    .prefix("recordbox-link-stop-")
                    .tempdir()?;
                command.arg("--stop-file").arg(dir.path().join("stop"));
                Some(dir)
            } else {
                None
            }
        };
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let output = Arc::new(Mutex::new(Output::default()));
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let ready = Arc::clone(&output);
        let rx3 = if let Some(target) = target {
            let stdin = child.stdin.take().expect("Link Export stdin was piped");
            match target.start(stdin, Arc::clone(&output)) {
                Ok(tx) => Some(tx),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            }
        } else {
            None
        };
        let signals = rx3.clone();
        std::thread::spawn(move || {
            if let Some(tx) = signals {
                read_readiness(stdout, RX3_READY_LINE, || {
                    let _ = tx.send(rx3::Signal::Ready);
                });
                // EOF also ends activation when the helper dies while the
                // application is minimised and no UI ticks are delivered.
                let _ = tx.send(rx3::Signal::Stop);
            } else {
                read_readiness(stdout, READY_LINE, || {
                    if let Ok(mut out) = ready.lock() {
                        out.ready = true;
                    }
                });
            }
        });
        let errors = Arc::clone(&output);
        std::thread::spawn(move || {
            let mut input = stderr;
            let mut buf = [0; 2048];
            while let Ok(n) = input.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut out) = errors.lock() {
                    let remaining = 8192usize.saturating_sub(out.error.len());
                    out.error.extend_from_slice(&buf[..n.min(remaining)]);
                }
            }
        });
        Ok(Self {
            child,
            snapshot,
            rx3,
            #[cfg(windows)]
            stop_marker,
            output,
            started: Instant::now(),
            stopping: None,
            forced_stop: false,
            interface: interface.to_owned(),
        })
    }

    fn signal_stop(&mut self) {
        if self.stopping.is_some() {
            return;
        }
        if let Some(tx) = &self.rx3 {
            let _ = tx.send(rx3::Signal::Stop);
        } else if let Ok(None) = self.child.try_wait() {
            #[cfg(windows)]
            if let Some(dir) = &self.stop_marker {
                let _ = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dir.path().join("stop"));
            }
            #[cfg(unix)]
            if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
                // The child has not been reaped, so its pid cannot have been reused.
                unsafe {
                    libc::kill(pid, libc::SIGINT);
                }
            }
        }
        self.stopping = Some(Instant::now());
    }

    fn ready(&self) -> bool {
        self.output.lock().map(|out| out.ready).unwrap_or(false)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.signal_stop();
        if let Some(start) = self.stopping {
            while start.elapsed() < STOP_WAIT {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        // Snapshot is deleted only after the helper exits.
    }
}

#[derive(Default)]
pub(crate) struct SharePanel {
    pending: Option<mpsc::Receiver<io::Result<Snapshot>>>,
    snapshot: Option<Snapshot>,
    running: Option<Session>,
    accepted: bool,
    accepted_interface: Option<String>,
    source: Source,
    message: String,
}

impl SharePanel {
    pub(crate) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub(crate) fn stop(&mut self) {
        if let Some(session) = self.running.as_mut() {
            session.signal_stop();
        }
    }

    pub(crate) fn tick(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending {
            let done = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(err("Export preparation stopped.")))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = done {
                self.pending = None;
                match result {
                    Ok(snapshot) => {
                        self.snapshot = Some(snapshot);
                        self.message.clear();
                    }
                    Err(e) => self.message = format!("Couldn’t prepare the export: {e}"),
                }
            }
        }
        if let Some(session) = self.running.as_mut() {
            if session.stopping.is_none()
                && !session.ready()
                && session.started.elapsed() > READY_WAIT
            {
                if let Ok(mut out) = session.output.lock() {
                    out.failure.get_or_insert_with(|| "The LINK helper didn’t become ready. Check the selected adapter, driver and ports.".into());
                }
                session.signal_stop();
            }
            if session.output.lock().is_ok_and(|out| out.failure.is_some()) {
                session.signal_stop();
            }
            if !session.forced_stop && session.stopping.is_some_and(|t| t.elapsed() >= STOP_WAIT) {
                session.forced_stop = session.child.kill().is_ok();
            }
            if let Ok(Some(status)) = session.child.try_wait() {
                let stopped = session.stopping.is_some();
                let failure = session
                    .output
                    .lock()
                    .ok()
                    .and_then(|out| out.failure.clone());
                self.message = if let Some(reason) = failure {
                    format!("Sharing stopped. {reason}")
                } else if session.forced_stop {
                    "The helper stopped responding and was closed. Check that the source disappeared on the decks.".into()
                } else if stopped && status.success() {
                    "Sharing stopped.".into()
                } else if session.rx3.is_some() && status.success() {
                    "USB Link Export ended. Check the RX3 USB connection before starting again."
                        .into()
                } else {
                    let detail = session
                        .output
                        .lock()
                        .map(|o| String::from_utf8_lossy(&o.error).trim().to_owned())
                        .unwrap_or_default();
                    let reason = if detail.is_empty() {
                        status.to_string()
                    } else {
                        detail
                    };
                    if session.rx3.is_some() {
                        format!("USB Link Export stopped. {reason}\nCheck the RX3 driver and selected USB network adapter.")
                    } else {
                        format!("Share didn’t stay active: {reason}\nCheck the selected adapter and availability of UDP 111 and TCP 12523. Recordbox does not elevate privileges.")
                    }
                };
                self.running = None;
            }
        }
        if self.pending.is_some() || self.running.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        tool: Option<&Path>,
        interface: Option<&str>,
        idle: bool,
        hub: Option<&Arc<crate::midi::Hub>>,
    ) {
        ui.separator();
        ui.strong("3. Share a test export");
        if let Some(session) = self.running.as_mut() {
            ui.label(if session.stopping.is_some() && session.rx3.is_some() {
                "Stopping USB Link Export…"
            } else if session.stopping.is_some() {
                "Stopping and ejecting media…"
            } else if session.rx3.is_some() && session.ready() {
                "USB Link Export ready. Waiting for the RX3 to select the computer under SOURCE. Verify browsing and playback on the unit."
            } else if session.rx3.is_some() {
                "Starting USB Link Export and checking RX3 MIDI…"
            } else if session.ready() {
                "Sharing as a player’s USB source. Press LINK on the deck."
            } else {
                "Starting the LINK helper…"
            });
            ui.label(format!(
                "{} tracks · {} · {}",
                session.snapshot.tracks,
                session.interface,
                session.snapshot.source.display()
            ));
            if ui
                .add_enabled(
                    session.stopping.is_none(),
                    egui::Button::new("Stop Sharing"),
                )
                .clicked()
            {
                session.signal_stop();
            }
            return;
        }
        let Some(tool) = tool else {
            return; // an already running session could still be stopped above
        };
        if self.accepted_interface.as_deref() != interface {
            self.accepted = false;
            self.accepted_interface = interface.map(str::to_owned);
        }
        let previous = self.source;
        ui.radio_value(&mut self.source, Source::Player, "CDJ player source");
        ui.radio_value(
            &mut self.source,
            Source::Cdj3000,
            "CDJ-3000 compatibility mode",
        );
        ui.radio_value(
            &mut self.source,
            Source::Rx3,
            "XDJ-RX3 USB Link Export (experimental)",
        );
        if previous != self.source {
            self.accepted = false;
            self.message.clear();
        }
        if self.source == Source::Rx3 {
            ui.label("Connect one XDJ-RX3 by rear USB-B and select its USB network adapter above. This shares music for playback on the RX3. Its MIDI output temporarily switches from lamp feedback to Link Export.");
        }
        ui.label("Use Device Sync to export a small test playlist to an empty folder. Only the catalog, referenced tracks and assets are copied to the share (up to 128 tracks and 1 GiB).");
        if ui
            .add_enabled(
                idle && self.pending.is_none(),
                egui::Button::new("Choose Device Library export…"),
            )
            .clicked()
        {
            if let Some(root) = rfd::FileDialog::new().pick_folder() {
                self.accepted = false;
                self.snapshot = None;
                self.message = "Preparing a private snapshot…".into();
                let (send, recv) = mpsc::channel();
                match std::thread::Builder::new()
                    .name("link-snapshot".into())
                    .spawn(move || {
                        let _ = send.send(prepare(root));
                    }) {
                    Ok(_) => self.pending = Some(recv),
                    Err(e) => self.message = e.to_string(),
                }
                ui.ctx().request_repaint();
            }
        }
        if let Some(snap) = &self.snapshot {
            ui.label(format!(
                "{} tracks · {} playlists · {:.1} MiB\n{}",
                snap.tracks,
                snap.playlists,
                snap.bytes as f64 / (1024.0 * 1024.0),
                snap.source.display()
            ));
            if let Some(iface) = interface {
                ui.label(format!("Selected adapter: {iface}"));
            } else {
                ui.label("Select the isolated LINK adapter above.");
            }
            ui.checkbox(
                &mut self.accepted,
                if self.source == Source::Rx3 {
                    "I’ve checked the export and selected the RX3 USB adapter. Allow RX3 MIDI activation while sharing."
                } else {
                    "I’ve checked this test export and this is an isolated DJ network."
                },
            );
            if ui
                .add_enabled(
                    idle && self.accepted && interface.is_some(),
                    egui::Button::new("Start Sharing"),
                )
                .clicked()
            {
                if let (Some(interface), Some(snapshot)) = (interface, self.snapshot.take()) {
                    self.accepted = false;
                    self.message.clear();
                    match Session::spawn(tool, snapshot, interface, self.source, hub) {
                        Ok(session) => self.running = Some(session),
                        Err(e) => self.message = format!("Couldn’t start the LINK helper: {e}"),
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_paths_refuse_parent_components_and_other_folders() {
        let scope = Path::new("Contents");
        assert_eq!(
            media_path("/Contents/café/test.wav", scope).unwrap(),
            Path::new("Contents/café/test.wav")
        );
        for raw in [
            "/Contents/../private.wav",
            "//Contents/test.wav",
            "/Contents/./test.wav",
            "C:/Contents/test.wav",
            "/Other/test.wav",
            "Contents\\test.wav",
        ] {
            assert!(media_path(raw, scope).is_err(), "{raw}");
        }
    }

    #[test]
    fn snapshot_copies_only_the_catalog_and_its_tracks() -> io::Result<()> {
        use crate::export::usb::{build_export_pdb, DevTrack, DeviceLibrary};
        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("PIONEER/rekordbox"))?;
        fs::create_dir_all(root.path().join("Contents"))?;
        fs::write(root.path().join("Contents/café mix.wav"), b"test track")?;
        fs::write(root.path().join("Contents/unlisted.wav"), b"unlisted")?;
        fs::write(root.path().join("private.txt"), b"not in export")?;
        let mut library = DeviceLibrary::default();
        library.tracks.insert(
            7,
            DevTrack {
                id: 7,
                title: "Fixture".into(),
                file_path: "/Contents/café mix.wav".into(),
                file_type: 11,
                ..Default::default()
            },
        );
        fs::write(root.path().join(CATALOG), build_export_pdb(&library))?;
        let snapshot = prepare(root.path().to_owned())?;
        assert_eq!(snapshot.tracks, 1);
        assert!(snapshot.dir.path().join(CATALOG).is_file());
        assert_eq!(
            fs::read(snapshot.dir.path().join("Contents/café mix.wav"))?,
            b"test track"
        );
        assert!(!snapshot.dir.path().join("Contents/unlisted.wav").exists());
        assert!(!snapshot.dir.path().join("private.txt").exists());
        Ok(())
    }

    #[test]
    fn readiness_reports_only_the_exact_complete_line() {
        let mut output = vec![b'x'; 64 * 1024];
        output.extend_from_slice(b"\npress LINK on a CDJ but not ready\n");
        output.extend_from_slice(READY_LINE);
        output.extend_from_slice(b"\r\n");
        output.extend_from_slice(READY_LINE);
        output.extend_from_slice(b"\n");
        let mut milestones = 0;
        read_readiness(&output[..], READY_LINE, || milestones += 1);
        assert_eq!(milestones, 1);
        read_readiness(READY_LINE, READY_LINE, || {
            panic!("an incomplete line cannot signal readiness")
        });
        read_readiness(&output[..], RX3_READY_LINE, || {
            panic!("a player is not an RX3 session")
        });
        read_readiness(
            &b"LINK_EXPORT_READY soon\nLINK_EXPORT_READY"[..],
            RX3_READY_LINE,
            || panic!("unexpected activation"),
        );
        read_readiness(
            &b"LINK_EXPORT_READY\r\nLINK_EXPORT_READY\n"[..],
            RX3_READY_LINE,
            || milestones += 1,
        );
        assert_eq!(milestones, 2);
    }

    #[test]
    fn link_export_requires_an_explicit_adapter_and_literal_snapshot_path() {
        let root = Path::new("temporary folder ; private");
        let command = Source::Rx3.command(Path::new("prolink"), "USB adapter", root);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--interface",
                "USB adapter",
                "link-export",
                "--usb",
                "temporary folder ; private",
                "--stop-on-stdin-eof"
            ]
        );
        assert!(rx3::Target::detect(None).is_err());
        let command = Source::Cdj3000.command(Path::new("prolink"), "isolated", root);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "serve",
                "--interface",
                "isolated",
                "--usb",
                "temporary folder ; private",
                "--generation",
                "100"
            ]
        );
    }

    #[test]
    fn changing_the_rx3_adapter_revokes_consent_without_starting_a_share() -> io::Result<()> {
        let mut panel = SharePanel {
            snapshot: Some(Snapshot {
                dir: tempfile::tempdir()?,
                source: PathBuf::from("Test export"),
                tracks: 1,
                playlists: 1,
                bytes: 1024,
            }),
            accepted: true,
            accepted_interface: Some("old adapter".into()),
            source: Source::Rx3,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel.ui(
                    ui,
                    Some(Path::new("prolink")),
                    Some("USB adapter"),
                    true,
                    None,
                );
            });
        });
        assert!(!output.shapes.is_empty());
        assert!(!panel.accepted);
        assert_eq!(panel.accepted_interface.as_deref(), Some("USB adapter"));
        assert!(panel.snapshot.is_some());
        assert!(!panel.is_running());
        Ok(())
    }

    #[test]
    fn snapshot_rejects_broken_playlist_and_empty_audio_but_keeps_anlz_case() -> io::Result<()> {
        use crate::export::usb::{build_export_pdb, DevNode, DevTrack, DeviceLibrary};
        let root = tempfile::tempdir()?;
        for name in ["PIONEER/rekordbox", "Contents", "PIONEER/USBANLZ"] {
            fs::create_dir_all(root.path().join(name))?;
        }
        let audio = root.path().join("Contents/test.wav");
        let analysis = ".PIONEER/USBANLZ/test.dat";
        fs::create_dir_all(root.path().join(".PIONEER/USBANLZ"))?;
        fs::write(&audio, [])?;
        fs::write(root.path().join(analysis), b"fixture analysis")?;
        let mut library = DeviceLibrary::default();
        library.tracks.insert(
            7,
            DevTrack {
                id: 7,
                title: "Fixture".into(),
                file_path: "/Contents/test.wav".into(),
                analyze_path: format!("/{analysis}"),
                file_type: 11,
                ..Default::default()
            },
        );
        library.nodes.push(DevNode {
            id: 1,
            parent: 0,
            name: "Fixture".into(),
            folder: false,
            seq: 0,
            entries: vec![17],
        });
        fs::write(root.path().join(CATALOG), build_export_pdb(&library))?;
        let failure = prepare(root.path().to_owned()).err().unwrap();
        assert!(
            failure
                .to_string()
                .contains("unavailable track or playlist"),
            "{failure}"
        );
        library.nodes[0].entries = vec![7, 7];
        fs::write(root.path().join(CATALOG), build_export_pdb(&library))?;
        let failure = prepare(root.path().to_owned()).err().unwrap();
        assert!(
            failure.to_string().contains("audio file is empty"),
            "{failure}"
        );
        fs::remove_file(&audio)?;
        let failure = prepare(root.path().to_owned()).err().unwrap();
        assert!(
            failure.to_string().contains("Contents") && failure.to_string().contains("test.wav"),
            "{failure}"
        );
        fs::write(&audio, b"fixture audio")?;
        let staged = prepare(root.path().to_owned())?;
        assert_eq!(
            fs::read(staged.dir.path().join(analysis))?,
            b"fixture analysis"
        );
        assert_eq!(staged.tracks, 1);
        assert_eq!(staged.playlists, 1);
        Ok(())
    }

    #[test]
    fn share_catalog_flags_bad_parents_and_folder_cycles_before_staging() {
        use crate::export::usb::{build_export_pdb, DevNode, DeviceLibrary};
        let mut library = DeviceLibrary::default();
        library.nodes.push(DevNode {
            id: 1,
            parent: 7,
            name: "Set".into(),
            folder: false,
            seq: 0,
            entries: vec![],
        });
        let bytes = build_export_pdb(&library);
        assert!(parse_pdb(bytes)
            .err()
            .unwrap()
            .to_string()
            .contains("parent"));
        library.nodes[0].folder = true;
        library.nodes[0].parent = 1;
        let bytes = build_export_pdb(&library);
        assert!(parse_pdb(bytes)
            .err()
            .unwrap()
            .to_string()
            .contains("cycle"));
    }

    #[cfg(windows)]
    #[test]
    fn local_snapshot_rejects_unc_and_drive_relative_without_opening_them() {
        assert!(open_regular(Path::new(r"\\not-a-server\music"), Path::new(CATALOG)).is_err());
        assert!(open_regular(Path::new(r"C:relative"), Path::new(CATALOG)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn share_helper_stops_via_interrupt_without_network() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        let helper = root.path().join("fake-prolink");
        fs::write(
            &helper,
            r#"#!/bin/sh
trap 'printf stopped > "$5/ok"; exit 0' INT
printf 'press LINK on a CDJ; we should be listed as a source\n'
while :; do sleep 0.02; done
"#,
        )?;
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700))?;
        let snapshot = Snapshot {
            dir: tempfile::tempdir()?,
            source: root.path().to_owned(),
            tracks: 1,
            playlists: 1,
            bytes: 0,
        };
        let mut session = Session::spawn(&helper, snapshot, "test-only", Source::Player, None)?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !session.ready() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(session.ready());
        session.signal_stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(status) = session.child.try_wait()? {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let path = session.snapshot.dir.path().to_owned();
        assert_eq!(fs::read(path.join("ok"))?, b"stopped");
        drop(session);
        assert!(!path.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symbolic_links() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root_path = root.path().canonicalize()?;
        fs::write(root_path.join("test.wav"), b"fixture")?;
        std::os::unix::fs::symlink("test.wav", root_path.join("link.wav"))?;
        assert!(open_regular(&root_path, Path::new("link.wav")).is_err());
        Ok(())
    }

    #[test]
    fn refuses_over_budget_copies() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let root_path = root.path().canonicalize()?;
        fs::write(root_path.join("test.wav"), b"fixture")?;
        let leaf = root_path.join("copy.wav");
        assert!(copy_bounded(
            open_regular(&root_path, Path::new("test.wav"))?,
            &leaf,
            &mut 2
        )
        .is_err());
        assert!(!leaf.exists());
        let mut remaining = 8;
        copy_bounded(
            open_regular(&root_path, Path::new("test.wav"))?,
            &leaf,
            &mut remaining,
        )?;
        assert_eq!(remaining, 1);
        assert_eq!(fs::read(&leaf)?, b"fixture");
        fs::write(root_path.join("test.wav"), b"changed")?;
        let mut remaining = 100;
        let err = copy_bounded(
            open_regular(&root_path, Path::new("test.wav"))?,
            &leaf,
            &mut remaining,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(remaining, 100);
        assert_eq!(fs::read(leaf)?, b"fixture");
        Ok(())
    }
}
