//! Experimental legacy player-source sharing. A private, bounded snapshot;
//! the live library directory and user data are never passed to the helper.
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

fn read_readiness(mut input: impl Read, mut on_ready: impl FnMut()) {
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
                if candidate && seen >= READY_LINE.len() {
                    on_ready();
                    reported = true;
                    break;
                }
                seen = 0;
                candidate = true;
            } else if candidate {
                candidate = READY_LINE
                    .get(seen)
                    .is_some_and(|&expected| expected == byte)
                    || (seen == READY_LINE.len() && byte == b'\r');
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
}

struct Session {
    child: Child,
    snapshot: Snapshot,
    #[cfg(windows)]
    stop_marker: tempfile::TempDir,
    output: Arc<Mutex<Output>>,
    started: Instant,
    stopping: Option<Instant>,
    forced_stop: bool,
    interface: String,
}

impl Session {
    fn spawn(tool: &Path, snapshot: Snapshot, interface: &str, cdj3000: bool) -> io::Result<Self> {
        let mut command = Command::new(tool);
        command
            .args(["serve", "--interface", interface, "--usb"])
            .arg(snapshot.dir.path());
        if cdj3000 {
            command.args(["--generation", "100"]);
        }
        #[cfg(windows)]
        let stop_marker = {
            use std::os::windows::process::CommandExt;
            let dir = tempfile::Builder::new()
                .prefix("recordbox-link-stop-")
                .tempdir()?;
            command.arg("--stop-file").arg(dir.path().join("stop"));
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            dir
        };
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let output = Arc::new(Mutex::new(Output::default()));
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let ready = Arc::clone(&output);
        std::thread::spawn(move || {
            read_readiness(stdout, || {
                if let Ok(mut out) = ready.lock() {
                    out.ready = true;
                }
            });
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
        if let Ok(None) = self.child.try_wait() {
            #[cfg(windows)]
            let _ = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.stop_marker.path().join("stop"));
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
    cdj3000: bool,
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
            let mut startup_timeout = false;
            if session.stopping.is_none()
                && !session.ready()
                && session.started.elapsed() > READY_WAIT
            {
                session.signal_stop();
                self.message = "The LINK helper didn’t become ready. Check the selected adapter and that UDP 111 and TCP 12523 are available.".into();
                startup_timeout = true;
            }
            if !session.forced_stop && session.stopping.is_some_and(|t| t.elapsed() >= STOP_WAIT) {
                session.forced_stop = session.child.kill().is_ok();
            }
            if let Ok(Some(status)) = session.child.try_wait() {
                let stopped = session.stopping.is_some();
                self.message = if startup_timeout
                    || (stopped && self.message.contains("didn’t become ready"))
                {
                    self.message.clone()
                } else if session.forced_stop {
                    "The helper stopped responding and was closed. Check that the USB source disappeared on each CDJ.".into()
                } else if stopped && status.success() {
                    "Sharing stopped.".into()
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
                    format!("Share didn’t stay active: {reason}\nCheck the selected adapter and availability of UDP 111 and TCP 12523. Recordbox does not elevate privileges.")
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
    ) {
        ui.separator();
        ui.strong("3. Share a test export");
        if let Some(session) = self.running.as_mut() {
            ui.label(if session.stopping.is_some() {
                "Stopping and ejecting media…"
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
        ui.label("Use Device Sync to export a small test playlist to an empty folder. Only the exported tracks and referenced assets are copied to the share.");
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
                ui.label(format!("Ethernet adapter: {iface}"));
            } else {
                ui.label("Select the isolated LINK Ethernet adapter above.");
            }
            ui.checkbox(&mut self.cdj3000, "CDJ-3000 compatibility mode");
            ui.checkbox(
                &mut self.accepted,
                "I’ve checked this test export and this is an isolated DJ network.",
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
                    match Session::spawn(tool, snapshot, interface, self.cdj3000) {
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
        read_readiness(&output[..], || milestones += 1);
        assert_eq!(milestones, 1);
        read_readiness(READY_LINE, || {
            panic!("an incomplete line cannot signal readiness")
        });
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
        let mut session = Session::spawn(&helper, snapshot, "test-only", false)?;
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
