//! Background folder and free-space reads for the Recordings source and panel.

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError, TrySendError};
use eframe::egui;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::model::Track;

const REFRESH: Duration = Duration::from_secs(1);
const QUEUE_LIMIT: usize = 8;
const FOLDER_LIMIT: usize = 128;

type Recordings = Arc<[Arc<Recording>]>;

pub(super) struct Recording {
    pub(super) path: PathBuf,
    pub(super) track: Track,
    modified: Option<SystemTime>,
}

#[derive(Clone)]
pub(super) struct Summary {
    pub(super) folders: Arc<[PathBuf]>,
    pub(super) count: usize,
}

struct Snapshot {
    summary: Summary,
    files: Option<Recordings>,
}

enum Request {
    List {
        dir: PathBuf,
        previous: Option<Recordings>,
        include_details: bool,
        reply: Sender<io::Result<Snapshot>>,
        ctx: egui::Context,
        viewport: egui::ViewportId,
    },
    Free {
        dir: PathBuf,
        reply: Sender<Option<u64>>,
        ctx: egui::Context,
    },
}

fn queue() -> &'static Sender<Request> {
    static QUEUE: OnceLock<Sender<Request>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, requests) = bounded::<Request>(QUEUE_LIMIT);
        let _ = std::thread::Builder::new()
            .name("rb-recordings-io".into())
            .spawn(move || {
                crate::jobs::lower_background_priority();
                for request in requests {
                    match request {
                        Request::List {
                            dir,
                            previous,
                            include_details,
                            reply,
                            ctx,
                            viewport,
                        } => {
                            let result = scan(
                                &dir,
                                include_details,
                                previous.as_deref().unwrap_or_default(),
                            );
                            if reply.try_send(result).is_ok() {
                                ctx.request_repaint_of(viewport);
                            }
                        }
                        Request::Free { dir, reply, ctx } => {
                            let free = if dir.is_dir() {
                                crate::export::usb::free_space(&dir)
                            } else {
                                Some(0)
                            };
                            if reply.try_send(free).is_ok() {
                                ctx.request_repaint_of(egui::ViewportId::ROOT);
                            }
                        }
                    }
                }
            });
        send
    })
}

fn scan(dir: &Path, include_details: bool, previous: &[Arc<Recording>]) -> io::Result<Snapshot> {
    let previous: HashMap<&Path, &Arc<Recording>> =
        previous.iter().map(|r| (r.path.as_path(), r)).collect();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut count = 0;
    for entry in entries.into_iter().flatten() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        // As with Path::is_dir and Path::is_file, include symlinks to matching entries.
        let target = kind
            .is_symlink()
            .then(|| fs::metadata(&path).ok())
            .flatten();
        if kind.is_dir() || target.as_ref().is_some_and(|m| m.is_dir()) {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                folders.push(path);
            }
        } else if (kind.is_file() || target.as_ref().is_some_and(|m| m.is_file()))
            && crate::audio::has_audio_extension(&path)
        {
            count += 1;
            if include_details {
                let old = previous.get(path.as_path()).copied();
                let Some(meta) = target.or_else(|| entry.metadata().ok()) else {
                    files.extend(old.cloned());
                    continue;
                };
                let size = meta.len();
                let modified = meta.modified().ok();
                files.push(
                    match old.filter(|r| r.track.file_size == size && r.modified == modified) {
                        Some(old) => Arc::clone(old),
                        None => Arc::new(Recording {
                            track: super::row_track(&path, size, modified),
                            path,
                            modified,
                        }),
                    },
                );
            }
        }
    }
    let name = |path: &Path| path.file_name().map(|s| s.to_string_lossy().to_lowercase());
    folders.sort_by_cached_key(|p| name(p));
    files.sort_by_cached_key(|r| name(&r.path));
    Ok(Snapshot {
        summary: Summary {
            folders: folders.into(),
            count,
        },
        files: include_details.then(|| files.into()),
    })
}

struct PendingList {
    receiver: Receiver<io::Result<Snapshot>>,
    include_details: bool,
}

#[derive(Default)]
struct Listing {
    summary: Option<Summary>,
    files: Option<Recordings>,
    summary_at: Option<Instant>,
    details_at: Option<Instant>,
    pending: Option<PendingList>,
    touched: u64,
}

fn stale(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= REFRESH)
}

#[derive(Default)]
pub(super) struct State {
    folders: HashMap<PathBuf, Listing>,
    clock: u64,
    free: FreeSpace,
}

impl State {
    pub(super) fn summary(
        &mut self,
        ctx: &egui::Context,
        dir: &Path,
        include_details: bool,
    ) -> Option<Summary> {
        self.refresh(ctx, dir, include_details).summary.clone()
    }

    pub(super) fn files(&mut self, ctx: &egui::Context, dir: &Path) -> Option<Recordings> {
        self.refresh(ctx, dir, true).files.clone()
    }

    fn refresh(&mut self, ctx: &egui::Context, dir: &Path, include_details: bool) -> &mut Listing {
        if self.folders.len() >= FOLDER_LIMIT && !self.folders.contains_key(dir) {
            let oldest = self
                .folders
                .iter()
                .filter(|(_, l)| l.pending.as_ref().is_none_or(|p| !p.receiver.is_empty()))
                .min_by_key(|(_, l)| l.touched)
                .map(|(p, _)| p.clone());
            if let Some(oldest) = oldest {
                self.folders.remove(&oldest);
            }
        }
        self.clock = self.clock.wrapping_add(1);
        let listing = self.folders.entry(dir.to_path_buf()).or_default();
        listing.touched = self.clock;
        let now = Instant::now();
        if let Some(pending) = &listing.pending {
            let result = match pending.receiver.try_recv() {
                Ok(result) => result.ok(),
                Err(TryRecvError::Empty) => return listing,
                Err(TryRecvError::Disconnected) => None,
            };
            listing.summary_at = Some(now);
            if pending.include_details {
                listing.details_at = Some(now);
            }
            listing.pending = None;
            if let Some(snapshot) = result {
                listing.summary = Some(snapshot.summary);
                if let Some(files) = snapshot.files {
                    listing.files = Some(files);
                }
            }
        }
        let checked = if include_details {
            listing.details_at
        } else {
            listing.summary_at
        };
        if stale(checked, now) {
            let (reply, receiver) = bounded(1);
            let request = Request::List {
                dir: dir.to_path_buf(),
                previous: if include_details {
                    listing.files.clone()
                } else {
                    None
                },
                include_details,
                reply,
                ctx: ctx.clone(),
                viewport: ctx.viewport_id(),
            };
            match queue().try_send(request) {
                Ok(()) => {
                    listing.pending = Some(PendingList {
                        receiver,
                        include_details,
                    })
                }
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => {
                    listing.summary_at = Some(now);
                    if include_details {
                        listing.details_at = Some(now);
                    }
                }
            }
        }
        listing
    }

    pub(super) fn free_space(&mut self, ctx: &egui::Context, dir: &Path) -> Option<u64> {
        let now = Instant::now();
        self.free.poll(dir, now);
        if self.free.pending.is_none() && stale(self.free.checked_at, now) {
            let (reply, receiver) = bounded(1);
            match queue().try_send(Request::Free {
                dir: dir.to_path_buf(),
                reply,
                ctx: ctx.clone(),
            }) {
                Ok(()) => {
                    self.free.pending = Some(PendingFree {
                        dir: dir.to_path_buf(),
                        receiver,
                    })
                }
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => self.free.checked_at = Some(now),
            }
        }
        self.free.bytes
    }
}

struct PendingFree {
    dir: PathBuf,
    receiver: Receiver<Option<u64>>,
}

#[derive(Default)]
struct FreeSpace {
    current: PathBuf,
    bytes: Option<u64>,
    checked_at: Option<Instant>,
    pending: Option<PendingFree>,
}

impl FreeSpace {
    fn poll(&mut self, dir: &Path, now: Instant) {
        if self.current != dir {
            self.current = dir.to_path_buf();
            self.bytes = None;
            self.checked_at = None;
        }
        if let Some(pending) = &self.pending {
            let bytes = match pending.receiver.try_recv() {
                Ok(bytes) => bytes,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            };
            if pending.dir == self.current {
                self.bytes = bytes;
                self.checked_at = Some(now);
            }
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::{self, TagInfo, WavWriter};

    #[test]
    fn a_recording_row_is_reused_until_the_file_is_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Set.wav");
        fs::create_dir(dir.path().join("Album")).unwrap();
        fs::create_dir(dir.path().join(".hidden")).unwrap();
        fs::write(dir.path().join("Set.wav.rbrec"), b"unfinished").unwrap();
        let mut writer = WavWriter::create(&path, 44100).unwrap();
        writer.write(&[0.1; 2000]).unwrap();
        writer.finish().unwrap();

        let summary = scan(dir.path(), false, &[]).unwrap();
        assert_eq!(summary.summary.folders.as_ref(), [dir.path().join("Album")]);
        assert_eq!(summary.summary.count, 1);
        assert!(summary.files.is_none());
        let first = scan(dir.path(), true, &[]).unwrap().files.unwrap();
        let same = scan(dir.path(), true, &first).unwrap().files.unwrap();
        assert!(Arc::ptr_eq(&first[0], &same[0]));
        assert!(first[0].track.duration > 0.0);
        recorder::write_tags(
            &path,
            &TagInfo {
                title: "Warm Up".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let edited = scan(dir.path(), true, &same).unwrap().files.unwrap();
        assert!(!Arc::ptr_eq(&same[0], &edited[0]));
        assert_eq!(edited[0].track.title, "Warm Up");
    }

    #[test]
    fn recording_tags_can_follow_a_large_padded_chunk() {
        use std::io::{Seek, SeekFrom, Write};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Set.wav");
        let mut writer = WavWriter::create(&path, 44100).unwrap();
        writer.write(&[0.1; 2]).unwrap();
        writer.finish().unwrap();
        let expected = TagInfo {
            title: "Warm Up".into(),
            artist: "DJ".into(),
            album: "Launch".into(),
            track_no: 3,
        };
        recorder::write_tags(&path, &expected).unwrap();
        let (_, _, _, at, bytes) = recorder::wav_info(&path).unwrap();
        let tail_at = at + bytes;
        let small = fs::read(&path).unwrap();
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(tail_at)).unwrap();
        let junk_size = 16 * 1024 * 1024 + 1u32;
        file.write_all(b"JUNK").unwrap();
        file.write_all(&junk_size.to_le_bytes()).unwrap();
        file.seek(SeekFrom::Current(i64::from(junk_size) + 1))
            .unwrap();
        file.write_all(&small[tail_at as usize..]).unwrap();
        let length = file.stream_position().unwrap();
        file.seek(SeekFrom::Start(4)).unwrap();
        file.write_all(&((length - 8) as u32).to_le_bytes())
            .unwrap();
        drop(file);
        assert_eq!(recorder::read_tags(&path), expected);
    }

    #[test]
    fn free_space_discards_a_pending_result_for_another_folder() {
        let old = PathBuf::from("old");
        let new = PathBuf::from("new");
        let (reply, receiver) = bounded(1);
        let mut space = FreeSpace {
            current: old.clone(),
            bytes: Some(20),
            checked_at: Some(Instant::now()),
            pending: Some(PendingFree { dir: old, receiver }),
        };
        space.poll(&new, Instant::now());
        assert_eq!(space.bytes, None);
        assert!(space.pending.is_some());
        reply.send(Some(0)).unwrap();
        space.poll(&new, Instant::now());
        assert_eq!(space.bytes, None);
        assert!(space.checked_at.is_none());
        assert!(space.pending.is_none());
    }
}
