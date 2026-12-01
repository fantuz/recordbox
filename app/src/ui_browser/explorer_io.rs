//! Explorer directory reads, shared by the tree and file list.
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use eframe::egui;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_secs(10);
const FOLDER_LIMIT: usize = 256;
const QUEUE_LIMIT: usize = 16;
const WORKERS: usize = 2;

#[derive(Clone, Default)]
pub(super) struct Listing<T> {
    pub(super) entries: Option<Arc<[T]>>,
    pub(super) error: Option<Arc<str>>,
    checked_at: Option<Instant>,
}

impl<T> Listing<T> {
    fn is_stale(&self, now: Instant) -> bool {
        self.checked_at
            .is_none_or(|last| now.saturating_duration_since(last) >= REFRESH_INTERVAL)
    }

    fn complete(&mut self, now: Instant, result: Result<Arc<[T]>, Arc<str>>) {
        self.checked_at = Some(now);
        match result {
            Ok(entries) => {
                self.entries = Some(entries);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

type AudioFile = (PathBuf, u64);

struct Snapshot {
    folders: Arc<[PathBuf]>,
    files: Option<Arc<[AudioFile]>>,
}

type ScanResult = Result<Snapshot, Arc<str>>;

#[derive(Clone)]
struct Pending {
    result: Receiver<ScanResult>,
    include_files: bool,
}

#[derive(Clone, Default)]
struct Folder {
    folders: Listing<PathBuf>,
    files: Listing<AudioFile>,
    pending: Option<Pending>,
    touched: u64,
}

impl Folder {
    fn refresh(
        &mut self,
        ctx: &egui::Context,
        viewport: egui::ViewportId,
        jobs: &Sender<Request>,
        path: &Path,
        now: Instant,
        include_files: bool,
        force: bool,
    ) {
        if let Some(pending) = &self.pending {
            let result = match pending.result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("The folder reader stopped.".into()),
            };
            let include_files = pending.include_files;
            self.pending = None;
            match result {
                Ok(snapshot) => {
                    self.folders.complete(now, Ok(snapshot.folders));
                    if let Some(files) = snapshot.files {
                        self.files.complete(now, Ok(files));
                    }
                }
                Err(error) => self.fail(now, include_files, error),
            }
        }
        if force {
            self.folders.checked_at = None;
            if include_files {
                self.files.checked_at = None;
            }
        }
        let stale = if include_files {
            self.files.is_stale(now)
        } else {
            self.folders.is_stale(now)
        };
        if !stale {
            return;
        }
        let (reply, result) = bounded(1);
        let request = Request {
            path: path.to_path_buf(),
            include_files,
            reply,
            ctx: ctx.clone(),
            viewport,
        };
        match jobs.try_send(request) {
            Ok(()) => {
                self.pending = Some(Pending {
                    result,
                    include_files,
                })
            }
            // Active requests repaint when they finish. An overflow never blocks this frame.
            Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => self.fail(
                now,
                include_files,
                "The folder reader is unavailable.".into(),
            ),
        }
    }

    fn fail(&mut self, now: Instant, include_files: bool, error: Arc<str>) {
        self.folders.complete(now, Err(Arc::clone(&error)));
        if include_files {
            self.files.complete(now, Err(error));
        }
    }
}

struct Request {
    path: PathBuf,
    include_files: bool,
    reply: Sender<ScanResult>,
    ctx: egui::Context,
    viewport: egui::ViewportId,
}

fn worker_queue() -> &'static Sender<Request> {
    static QUEUE: OnceLock<Sender<Request>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, requests) = bounded::<Request>(QUEUE_LIMIT);
        for worker in 0..WORKERS {
            let requests = requests.clone();
            let _ = std::thread::Builder::new()
                .name(format!("rb-explorer-folders-{worker}"))
                .spawn(move || {
                    for request in requests {
                        let result = read_folder(&request.path, request.include_files)
                            .map_err(|error| Arc::<str>::from(error.to_string()));
                        let _ = request.reply.try_send(result);
                        request.ctx.request_repaint_of(request.viewport);
                        if request.viewport != egui::ViewportId::ROOT {
                            request.ctx.request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                });
        }
        send
    })
}

fn read_folder(path: &Path, include_files: bool) -> std::io::Result<Snapshot> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for entry in fs::read_dir(path)?.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                folders.push(path);
            }
        } else if include_files && super::is_audio(&path) {
            // Follow file symlinks as before. One stat gives both type and size.
            if let Ok(metadata) = fs::metadata(&path) {
                if metadata.is_file() {
                    files.push((path, metadata.len()));
                }
            }
        }
    }
    let name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    };
    folders.sort_by_cached_key(|path| name(path));
    files.sort_by_cached_key(|(path, _)| name(path));
    Ok(Snapshot {
        folders: folders.into(),
        files: include_files.then(|| files.into()),
    })
}

#[derive(Clone, Default)]
struct FolderCache {
    dirs: HashMap<PathBuf, Folder>,
    clock: u64,
}

impl FolderCache {
    fn get(&mut self, path: &Path) -> &mut Folder {
        if self.dirs.len() >= FOLDER_LIMIT && !self.dirs.contains_key(path) {
            let oldest = self
                .dirs
                .iter()
                .filter(|(_, folder)| {
                    folder
                        .pending
                        .as_ref()
                        .is_none_or(|pending| !pending.result.is_empty())
                })
                .min_by_key(|(_, folder)| folder.touched)
                .map(|(path, _)| path.clone());
            if let Some(oldest) = oldest {
                self.dirs.remove(&oldest);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        let folder = self.dirs.entry(path.to_path_buf()).or_default();
        folder.touched = self.clock;
        folder
    }
}

fn with_folder<T>(
    ctx: &egui::Context,
    path: &Path,
    include_files: bool,
    force: bool,
    get: impl FnOnce(&Folder) -> T,
) -> T {
    let viewport = ctx.viewport_id();
    let jobs = worker_queue();
    ctx.data_mut(|data| {
        let cache =
            data.get_temp_mut_or_default::<FolderCache>(egui::Id::new("explorer_folder_cache"));
        let folder = cache.get(path);
        folder.refresh(
            ctx,
            viewport,
            jobs,
            path,
            Instant::now(),
            include_files,
            force,
        );
        get(folder)
    })
}

pub(super) fn folders(ctx: &egui::Context, path: &Path, include_files: bool) -> Listing<PathBuf> {
    with_folder(ctx, path, include_files, false, |folder| {
        folder.folders.clone()
    })
}

pub(super) fn files(ctx: &egui::Context, path: &Path) -> Listing<AudioFile> {
    with_folder(ctx, path, true, false, |folder| folder.files.clone())
}

pub(super) fn refresh(ctx: &egui::Context, path: &Path, include_files: bool) {
    with_folder(ctx, path, include_files, true, |_| ());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_read_preserves_explorer_order_and_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path();
        for folder in ["Zulu", "alpha", ".private", "audio.flac"] {
            fs::create_dir(path.join(folder)).unwrap();
        }
        for (file, bytes) in [("Z.wav", 3), ("a.MP3", 5), ("notes.txt", 9)] {
            fs::write(path.join(file), vec![0; bytes]).unwrap();
        }
        let tree = read_folder(path, false).unwrap();
        assert!(tree.files.is_none());
        assert_eq!(
            &*tree.folders,
            [
                path.join("alpha"),
                path.join("audio.flac"),
                path.join("Zulu")
            ]
        );
        let full = read_folder(path, true).unwrap();
        assert_eq!(full.folders, tree.folders);
        assert_eq!(
            &*full.files.unwrap(),
            [(path.join("a.MP3"), 5), (path.join("Z.wav"), 3)]
        );
        assert!(read_folder(&path.join("missing"), true).is_err());
    }

    #[test]
    fn a_pending_refresh_is_shared_and_failure_keeps_the_last_listing() {
        let (jobs, requests) = bounded(1);
        let ctx = egui::Context::default();
        let viewport = egui::ViewportId::ROOT;
        let path = Path::new("shared");
        let now = Instant::now();
        let mut folder = Folder::default();
        let refresh = |folder: &mut Folder, include_files, force| {
            folder.refresh(&ctx, viewport, &jobs, path, now, include_files, force);
        };
        refresh(&mut folder, true, false);
        let request = requests.try_recv().unwrap();
        refresh(&mut folder, false, true);
        assert!(requests.try_recv().is_err());
        let files = Arc::<[AudioFile]>::from([(path.join("a.wav"), 4)]);
        let folders = Arc::<[PathBuf]>::from([path.join("child")]);
        assert!(request
            .reply
            .try_send(Ok(Snapshot {
                folders: Arc::clone(&folders),
                files: Some(Arc::clone(&files))
            }))
            .is_ok());
        refresh(&mut folder, true, false);
        assert!(Arc::ptr_eq(
            folder.folders.entries.as_ref().unwrap(),
            &folders
        ));
        assert!(Arc::ptr_eq(folder.files.entries.as_ref().unwrap(), &files));

        refresh(&mut folder, true, true);
        let request = requests.try_recv().unwrap();
        assert!(request.reply.try_send(Err("Missing share".into())).is_ok());
        refresh(&mut folder, true, false);
        assert_eq!(folder.files.error.as_deref(), Some("Missing share"));
        assert!(Arc::ptr_eq(folder.files.entries.as_ref().unwrap(), &files));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_full_worker_queue_does_not_leave_an_unstarted_request_pending() {
        let (jobs, requests) = bounded(1);
        let ctx = egui::Context::default();
        let viewport = egui::ViewportId::ROOT;
        let now = Instant::now();
        let mut first = Folder::default();
        let mut waiting = Folder::default();
        first.refresh(&ctx, viewport, &jobs, Path::new("first"), now, true, false);
        waiting.refresh(
            &ctx,
            viewport,
            &jobs,
            Path::new("waiting"),
            now,
            true,
            false,
        );
        assert!(waiting.pending.is_none());
        let _first = requests.try_recv().unwrap();
        waiting.refresh(
            &ctx,
            viewport,
            &jobs,
            Path::new("waiting"),
            now,
            true,
            false,
        );
        assert!(waiting.pending.is_some());
        assert_eq!(requests.try_recv().unwrap().path, Path::new("waiting"));
    }
}
