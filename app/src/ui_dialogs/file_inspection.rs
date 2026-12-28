use crate::app::{
    edition_title,
    lookup_query::{LookupChoice, LookupOrigin, LookupQuery},
    App, LookupIdentity, MATCH_LOOKUP_LIMIT,
};
use crate::model::Track;
use crate::onetagger::file_inspection::{
    inspect_file, AudioCheck, Embedded, FileIdentity, InspectionOptions, InspectionReport,
    Recognition, RecognitionMatch,
};
use crate::ui_kit::btn;
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::SystemTime;

type RowReport = Result<InspectionReport, String>;
type RecognitionCache = HashMap<String, CachedRecognition>;

enum Event {
    Row(LookupIdentity, Box<RowReport>, bool),
    Finished(RecognitionCache),
}

#[derive(Clone, Eq, PartialEq)]
struct FileSnapshot {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    #[cfg(unix)]
    file_identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    file_identity: (u64, [u8; 16]),
}

impl FileSnapshot {
    fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file()
            || crate::rbimport::discovery::cloud::is_online_only_metadata(&metadata)
        {
            return None;
        }
        #[cfg(windows)]
        let (metadata, file_identity) = Self::windows_identity(path)?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            created: metadata.created().ok(),
            #[cfg(unix)]
            file_identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
            #[cfg(windows)]
            file_identity,
        })
    }

    #[cfg(windows)]
    fn windows_identity(path: &Path) -> Option<(std::fs::Metadata, (u64, [u8; 16]))> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem as winfs;

        // Request attributes only. Cache validation should not read or hydrate audio.
        let file = std::fs::OpenOptions::new()
            .access_mode(winfs::FILE_READ_ATTRIBUTES)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file()
            || crate::rbimport::discovery::cloud::is_online_only_metadata(&metadata)
        {
            return None;
        }
        let mut id = winfs::FILE_ID_INFO::default();
        let found = unsafe {
            winfs::GetFileInformationByHandleEx(
                file.as_raw_handle(),
                winfs::FileIdInfo,
                (&mut id as *mut winfs::FILE_ID_INFO).cast(),
                std::mem::size_of::<winfs::FILE_ID_INFO>() as u32,
            )
        };
        (found != 0).then_some((metadata, (id.VolumeSerialNumber, id.FileId.Identifier)))
    }
}

#[derive(Clone)]
struct CachedRecognition {
    snapshot: FileSnapshot,
    matched: RecognitionMatch,
}

/// Reuse only a confirmed match for a file that can still be identified locally.
/// Always run the requested tag and audio checks, and fence against edits mid-job.
fn inspect_with_recognition_cache(
    path: &str,
    options: InspectionOptions,
    cache: &mut RecognitionCache,
    inspect: impl FnOnce(InspectionOptions) -> RowReport,
) -> (RowReport, bool) {
    debug_assert!(options.recognize);
    let before = FileSnapshot::read(Path::new(path));
    if cache
        .get(path)
        .is_some_and(|hit| before.as_ref() != Some(&hit.snapshot))
    {
        cache.remove(path);
    }
    let cached = cache.get(path);
    let reused = cached.is_some();
    let mut report = match inspect(InspectionOptions {
        recognize: !reused,
        ..options
    }) {
        Ok(report) => report,
        Err(error) => return (Err(error), false),
    };
    if let Some(snapshot) = before {
        if FileSnapshot::read(Path::new(path)).as_ref() != Some(&snapshot) {
            cache.remove(path);
            return (
                Err("Audio file changed during inspection. Inspect it again.".into()),
                false,
            );
        }
        if let Some(hit) = cached {
            report.recognition = Recognition::Matched(hit.matched.clone());
        } else if let Recognition::Matched(matched) = &report.recognition {
            cache.insert(
                path.into(),
                CachedRecognition {
                    snapshot,
                    matched: matched.clone(),
                },
            );
        }
    }
    (Ok(report), reused)
}

/// Use a second worker for purely local batches. Jobs start on demand so a
/// slow file only holds up the worker assigned to it.
fn inspect_local_tracks(
    tracks: Vec<LookupIdentity>,
    parallel: bool,
    stop: &AtomicBool,
    inspect: impl Fn(LookupIdentity) + Sync,
) {
    let remaining = Mutex::new(tracks.into_iter());
    let run = || {
        while !stop.load(Ordering::Acquire) {
            let track = remaining.lock().unwrap().next();
            let Some(track) = track else {
                break;
            };
            inspect(track);
        }
    };
    if parallel {
        thread::scope(|scope| {
            let _extra = thread::Builder::new()
                .name("onetagger-local-inspection".into())
                .spawn_scoped(scope, &run);
            run();
        });
    } else {
        run();
    }
}

struct Job {
    rx: mpsc::Receiver<Event>,
    cancel: Arc<AtomicBool>,
    total: usize,
    processed: usize,
    stale: usize,
    outcomes: Outcomes,
}

impl Drop for Job {
    fn drop(&mut self) {
        // A network-mounted file or executable may be slow even to open. The worker
        // kills and reaps its child off the deck thread, including after the dialog closes.
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct Outcomes {
    errors: usize,
    unreadable_tags: usize,
    matches: usize,
    reused_recognition: usize,
    no_match: usize,
    unavailable: usize,
    decoded: usize,
    failed_decode: usize,
}

impl Outcomes {
    fn count(&mut self, result: &RowReport) {
        let Ok(report) = result else {
            self.errors += 1;
            return;
        };
        self.unreadable_tags += usize::from(matches!(report.embedded, Embedded::Unreadable));
        match &report.recognition {
            Recognition::Matched(_) => self.matches += 1,
            Recognition::NoMatch => self.no_match += 1,
            Recognition::Unavailable => self.unavailable += 1,
            Recognition::NotRequested => {}
        }
        match &report.audio {
            AudioCheck::Decoded { .. } => self.decoded += 1,
            AudioCheck::Failed { .. } => self.failed_decode += 1,
            AudioCheck::NotChecked => {}
        }
    }

    fn append_summary(&self, text: &mut String, opts: InspectionOptions) {
        if self.errors > 0 {
            text.push_str(&format!("\nInspection errors · {}", self.errors));
        }
        if self.unreadable_tags > 0 {
            text.push_str(&format!(
                "\nUnreadable file tags · {}",
                self.unreadable_tags
            ));
        }
        if opts.recognize {
            text.push_str(&format!(
                "\nShazam · {} matched · {} unmatched · {} unavailable",
                self.matches, self.no_match, self.unavailable
            ));
            if self.reused_recognition > 0 {
                text.push_str(&format!(" · {} reused", self.reused_recognition));
            }
        }
        if opts.check_audio {
            text.push_str(&format!(
                "\nWhole-file decode · {} passed · {} failed",
                self.decoded, self.failed_decode
            ));
        }
    }
}

struct Scope {
    library: String,
    ids: Vec<i64>,
    cli: Option<PathBuf>,
    supported: bool,
}

#[derive(Default)]
pub(crate) struct FileInspection {
    scope: Option<Scope>,
    options: InspectionOptions,
    job: Option<Job>,
    reports: HashMap<i64, (LookupIdentity, RowReport)>,
    recognitions: RecognitionCache,
    status: String,
}

impl FileInspection {
    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }

    fn set_scope(&mut self, library: &str, ids: &[i64], cli: Option<&Path>, supported: bool) {
        if self.scope.as_ref().is_some_and(|s| {
            s.library == library
                && s.ids == ids
                && s.cli.as_deref() == cli
                && s.supported == supported
        }) {
            return;
        }
        *self = Self {
            scope: Some(Scope {
                library: library.into(),
                ids: ids.into(),
                cli: cli.map(Path::to_owned),
                supported,
            }),
            ..Self::default()
        };
    }

    pub(super) fn controls(
        &mut self,
        app: &App,
        ui: &mut egui::Ui,
        ids: &[i64],
        cli: Option<&Path>,
        supported: bool,
    ) {
        self.set_scope(app.db.active_library_path(), ids, cli, supported);
        self.poll(app);
        ui.strong("File inspection");
        ui.label("Read embedded tags, recognize recordings with Shazam, or verify audio before choosing a lookup identity.");
        let available = supported && cli.is_some() && (1..=MATCH_LOOKUP_LIMIT).contains(&ids.len());
        ui.add_enabled_ui(available && !self.running(), |ui| {
            ui.checkbox(&mut self.options.recognize, "Recognize with Shazam (sends an audio fingerprint)")
                .on_hover_text("Shazam matches can be reused for unchanged files while this review is open.");
            ui.checkbox(&mut self.options.check_audio, "Decode each complete audio file locally and check its native checksum when available");
        });
        let start = ui
            .horizontal_wrapped(|ui| {
                let start = ui
                    .add_enabled(available && !self.running(), btn("Inspect selected files"))
                    .on_hover_text(
                        "You can start this while an approved catalog lookup is running.",
                    )
                    .clicked();
                let can_cancel = self
                    .job
                    .as_ref()
                    .is_some_and(|job| !job.cancel.load(Ordering::Acquire));
                if ui
                    .add_enabled(can_cancel, btn("Cancel file inspection"))
                    .clicked()
                {
                    if let Some(job) = &self.job {
                        job.cancel.store(true, Ordering::Release);
                    }
                }
                start
            })
            .inner;
        if start {
            if let Some(cli) = cli {
                self.start(app, ids, cli, ui.ctx());
            }
        } else if !supported || cli.is_none() {
            ui.weak("File inspection requires a selected OneTagger CLI with inspect-file support.");
        }
        if let Some(job) = &self.job {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if job.cancel.load(Ordering::Acquire) {
                    ui.label("Cancelling file inspection…");
                } else {
                    ui.label(format!(
                        "File inspection · {} of {} tracks processed",
                        job.processed, job.total
                    ));
                }
            });
        } else if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }

    fn start(&mut self, app: &App, ids: &[i64], cli: &Path, ctx: &egui::Context) {
        let tracks: Vec<_> = ids
            .iter()
            .filter_map(|&id| app.track(id).map(LookupIdentity::new))
            .collect();
        let stale = ids.len() - tracks.len();
        self.reports.clear();
        self.status.clear();
        if tracks.is_empty() {
            self.status = "The selected tracks are no longer in this library.".into();
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let cli = cli.to_owned();
        let options = self.options;
        self.recognitions
            .retain(|path, _| tracks.iter().any(|track| &track.path == path));
        let mut recognitions = self.recognitions.clone();
        let worker = thread::Builder::new()
            .name("onetagger-file-inspection".into())
            .spawn(move || {
                let repaint = || {
                    ctx.request_repaint_of(viewport);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                };
                let inspect = |path: &str, options| {
                    inspect_file(&cli, Path::new(path), options, &stop)
                        .map_err(|error| error.to_string())
                };
                let publish = |track, report, reused| {
                    if !stop.load(Ordering::Acquire)
                        && tx.send(Event::Row(track, Box::new(report), reused)).is_ok()
                    {
                        repaint();
                    }
                };
                if options.recognize {
                    for track in tracks {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let (report, reused) = inspect_with_recognition_cache(
                            &track.path,
                            options,
                            &mut recognitions,
                            |requested| inspect(&track.path, requested),
                        );
                        publish(track, report, reused);
                    }
                } else {
                    let parallel = tracks.len() > 1
                        && thread::available_parallelism().is_ok_and(|cores| cores.get() > 1);
                    inspect_local_tracks(tracks, parallel, &stop, |track| {
                        let report = inspect(&track.path, options);
                        publish(track, report, false);
                    });
                }
                let _ = tx.send(Event::Finished(recognitions));
                repaint();
            });
        match worker {
            Ok(_) => {
                self.job = Some(Job {
                    rx,
                    cancel,
                    total: ids.len(),
                    processed: stale,
                    stale,
                    outcomes: Outcomes::default(),
                })
            }
            Err(error) => self.status = format!("Could not start file inspection. {error}"),
        }
    }

    fn poll(&mut self, app: &App) {
        let Some(job) = &mut self.job else {
            return;
        };
        let end = loop {
            match job.rx.try_recv() {
                Ok(Event::Row(key, report, reused)) => {
                    job.processed += 1;
                    if app.track(key.id).is_some_and(|t| key.matches(t)) {
                        job.outcomes.count(&report);
                        job.outcomes.reused_recognition += usize::from(reused);
                        self.reports.insert(key.id, (key, *report));
                    } else {
                        job.stale += 1;
                    }
                }
                Ok(Event::Finished(recognitions)) => {
                    self.recognitions = recognitions;
                    break if job.cancel.load(Ordering::Acquire) {
                        "File inspection cancelled"
                    } else {
                        "File inspection complete"
                    };
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    break "File inspection stopped unexpectedly"
                }
            }
        };
        self.status = format!(
            "{end} · {} of {} tracks processed",
            job.processed, job.total
        );
        if job.stale != 0 {
            self.status
                .push_str(&format!(" · {} tracks changed or removed", job.stale));
        }
        job.outcomes.append_summary(&mut self.status, self.options);
        self.job = None;
    }

    /// Validate all file approvals before queueing, including tracks whose review row is collapsed.
    pub(super) fn retains_choice(&self, track: &Track, choice: &LookupChoice) -> bool {
        if !choice.applies(track) {
            return false;
        }
        let origin = choice.query.origin;
        if !matches!(origin, LookupOrigin::Embedded | LookupOrigin::Recognition) {
            return true;
        }
        self.reports.get(&track.id).is_some_and(|(key, report)| {
            key.matches(track)
                && report
                    .as_ref()
                    .ok()
                    .and_then(|r| candidate(r, origin))
                    .as_ref()
                    == Some(&choice.query)
        })
    }

    pub(super) fn row(
        &self,
        ui: &mut egui::Ui,
        track: &Track,
        approved: &mut HashMap<i64, LookupChoice>,
    ) {
        let Some((key, result)) = self.reports.get(&track.id) else {
            return;
        };
        if !key.matches(track) {
            ui.label(
                "Track details changed since file inspection. Inspect again to review this file.",
            );
            return;
        }
        ui.group(|ui| {
            let report = match result {
                Ok(report) => report,
                Err(message) => { ui.label(format!("File inspection failed. {message}")); return; }
            };
            if sources_differ(report) {
                ui.strong("Shazam and the embedded tags disagree. Check the recording and mix before choosing a lookup identity.");
            }
            ui.strong("Embedded file tags");
            match &report.embedded {
                Embedded::Unreadable => { ui.label("The embedded tags could not be read."); }
                Embedded::Read(tags) => {
                    show_identity(ui, &tags.identity);
                    for (name, value) in [("Version", &tags.version), ("BPM", &tags.bpm), ("Key", &tags.key)] {
                        if let Some(s) = populated(value) { ui.label(format!("{name} · {s}")); }
                    }
                    if tags.version_conflict {
                        ui.strong("The file contains conflicting versions. Review the edition and enter the full lookup title manually.");
                    } else {
                        approve_candidate(ui, track, candidate(report, LookupOrigin::Embedded), approved);
                    }
                }
            }
            match &report.recognition {
                Recognition::NotRequested => {}
                Recognition::NoMatch => { ui.label("Shazam returned no match."); }
                Recognition::Unavailable => { ui.label("Shazam recognition was unavailable for this file."); }
                Recognition::Matched(hit) => {
                    ui.strong("Shazam match");
                    show_identity(ui, &hit.identity);
                    if let Some(genre) = &hit.primary_genre {
                        ui.label(format!("Primary genre · {genre}"));
                    }
                    if let Some(url) = &hit.track_url {
                        ui.hyperlink_to("Open on Shazam", url);
                    }
                    approve_candidate(ui, track, candidate(report, LookupOrigin::Recognition), approved);
                }
            }
            match &report.audio {
                AudioCheck::NotChecked => { ui.weak("Whole-file audio check · Not requested"); }
                AudioCheck::Decoded { frames, sample_rate, channels, checksum_verified } => {
                    ui.label(format!("Whole file decoded · {frames} frames · {sample_rate} Hz · {channels} ch"));
                    ui.label(if *checksum_verified { "Native audio checksum verified." } else { "No native audio checksum available for verification." });
                }
                AudioCheck::Failed { detail } => {
                    ui.label("Whole-file audio check failed.");
                    if let Some(detail) = populated(detail) { ui.label(detail); }
                }
            }
        });
    }
}

fn populated(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|s| !s.trim().is_empty())
}

fn show_identity(ui: &mut egui::Ui, identity: &FileIdentity) {
    ui.label(format!(
        "Artist · {}",
        populated(&identity.artist).unwrap_or("(missing)")
    ));
    ui.label(format!(
        "Title · {}",
        populated(&identity.title).unwrap_or("(missing)")
    ));
    if let Some(isrc) = populated(&identity.isrc) {
        ui.label(format!("ISRC · {isrc}"));
    }
}

fn candidate(report: &InspectionReport, origin: LookupOrigin) -> Option<LookupQuery> {
    let (identity, version) = match origin {
        LookupOrigin::Embedded => match &report.embedded {
            Embedded::Read(tags) if !tags.version_conflict => {
                (&tags.identity, populated(&tags.version).unwrap_or_default())
            }
            _ => return None,
        },
        LookupOrigin::Recognition => match &report.recognition {
            Recognition::Matched(hit) => (&hit.identity, ""),
            _ => return None,
        },
        _ => return None,
    };
    LookupQuery::new(
        populated(&identity.artist)?,
        populated(&identity.title)?,
        version,
        origin,
    )
}

fn disagrees(a: &str, b: &str) -> bool {
    !a.trim().is_empty()
        && !b.trim().is_empty()
        && a.trim().to_lowercase() != b.trim().to_lowercase()
}

fn sources_differ(report: &InspectionReport) -> bool {
    let (Embedded::Read(tags), Recognition::Matched(hit)) = (&report.embedded, &report.recognition)
    else {
        return false;
    };
    let hit = &hit.identity;
    let title = edition_title(
        tags.identity.title.as_deref().unwrap_or_default(),
        tags.version.as_deref().unwrap_or_default(),
    );
    let isrc = |id: &FileIdentity| id.isrc.as_deref().unwrap_or_default().replace('-', "");
    disagrees(
        tags.identity.artist.as_deref().unwrap_or_default(),
        hit.artist.as_deref().unwrap_or_default(),
    ) || disagrees(&title, hit.title.as_deref().unwrap_or_default())
        || disagrees(&isrc(&tags.identity), &isrc(hit))
}

fn differs_from_library(track: &Track, query: &LookupQuery) -> bool {
    let title = edition_title(&track.title, &track.mix_name);
    disagrees(&track.artist, &query.artist)
        || disagrees(&title, &query.title)
        || (title.is_empty()
            && disagrees(&edition_title(&query.title, &track.mix_name), &query.title))
}

fn approve_candidate(
    ui: &mut egui::Ui,
    track: &Track,
    query: Option<LookupQuery>,
    approved: &mut HashMap<i64, LookupChoice>,
) {
    let Some(query) = query else {
        ui.weak("A lookup requires an artist and full title of up to 512 UTF-8 bytes each.");
        return;
    };
    if differs_from_library(track, &query) {
        ui.strong("The artist, title or mix differs from the library. Check the edition before using this identity.");
    }
    ui.label(format!(
        "Lookup artist and full title · {} · {}",
        query.artist, query.title
    ));
    let label = if query.origin == LookupOrigin::Embedded {
        "Use embedded tags for this lookup"
    } else {
        "Use Shazam match for this lookup"
    };
    let mut selected = approved
        .get(&track.id)
        .is_some_and(|c| c.applies(track) && c.query == query);
    if ui.checkbox(&mut selected, label).changed() {
        if selected {
            approved.insert(track.id, LookupChoice::new(track, query));
        } else {
            approved.remove(&track.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report() -> InspectionReport {
        serde_json::from_value(json!({"schema":1,
            "embedded":{"status":"read","artist":"A","title":"T","version":"Dub Mix","isrc":"US-ABC-26-12345"},
            "recognition":{"status":"matched","artist":"A","title":"T","isrc":"USABC2612345",
                "primary_genre":"Dance","track_url":"https://www.shazam.com/song/1234/example-track"},
            "audio":{"status":"not_checked"}})).unwrap()
    }

    #[test]
    fn reuses_only_confirmed_recognition_and_rechecks_the_whole_audio_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("track.wav");
        std::fs::write(&file, b"unchanged").unwrap();
        let path = file.to_str().unwrap();
        let options = InspectionOptions {
            recognize: true,
            check_audio: true,
        };
        let mut cache = RecognitionCache::new();

        let (first, reused) =
            inspect_with_recognition_cache(path, options, &mut cache, |requested| {
                assert_eq!(requested, options);
                let mut matched = report();
                matched.audio = AudioCheck::Decoded {
                    frames: 48_000,
                    sample_rate: 48_000,
                    channels: 2,
                    checksum_verified: true,
                };
                Ok(matched)
            });
        assert!(matches!(
            first.unwrap().recognition,
            Recognition::Matched(_)
        ));
        assert!(!reused);

        let read_local_checks = |requested: InspectionOptions| {
            assert!(!requested.recognize);
            assert!(requested.check_audio);
            let mut local = report();
            local.recognition = Recognition::NotRequested;
            local.audio = AudioCheck::Failed {
                detail: Some("invalid audio".into()),
            };
            Ok(local)
        };
        let (repeat, reused) =
            inspect_with_recognition_cache(path, options, &mut cache, read_local_checks);
        let repeat = repeat.unwrap();
        assert!(reused);
        let Recognition::Matched(hit) = repeat.recognition else {
            panic!("Missing cached Shazam match");
        };
        assert_eq!(hit.primary_genre.as_deref(), Some("Dance"));
        assert_eq!(
            hit.track_url.as_deref(),
            Some("https://www.shazam.com/song/1234/example-track")
        );
        assert!(matches!(repeat.audio, AudioCheck::Failed { .. }));

        let (changed, reused) =
            inspect_with_recognition_cache(path, options, &mut cache, |requested| {
                std::fs::write(&file, b"new audio bytes").unwrap();
                read_local_checks(requested)
            });
        assert!(changed.unwrap_err().contains("changed during inspection"));
        assert!(!reused);
        assert!(cache.is_empty());

        for missed in [Recognition::NoMatch, Recognition::Unavailable] {
            let (reply, reused) =
                inspect_with_recognition_cache(path, options, &mut cache, |requested| {
                    assert_eq!(requested, options);
                    let mut unmatched = report();
                    unmatched.recognition = missed;
                    unmatched.audio = AudioCheck::Failed { detail: None };
                    Ok(unmatched)
                });
            assert!(reply.is_ok());
            assert!(!reused);
            assert!(cache.is_empty());
        }
    }

    #[test]
    fn local_inspection_runs_two_tracks_and_stops_before_taking_more_when_cancelled() {
        use std::sync::Condvar;
        use std::time::Duration;

        let stop = AtomicBool::new(false);
        let (started, active) = mpsc::channel();
        let (gate, gate_open) = (Mutex::new(false), Condvar::new());
        let tracks = (1..=3)
            .map(|id| {
                LookupIdentity::new(&Track {
                    id,
                    ..Default::default()
                })
            })
            .collect();

        thread::scope(|scope| {
            scope.spawn(|| {
                inspect_local_tracks(tracks, true, &stop, |track| {
                    started.send(track.id).unwrap();
                    let pending = gate.lock().unwrap();
                    drop(gate_open.wait_while(pending, |open| !*open).unwrap());
                })
            });

            let first = active.recv_timeout(Duration::from_secs(2));
            let second = active.recv_timeout(Duration::from_secs(2));
            stop.store(true, Ordering::Release);
            *gate.lock().unwrap() = true;
            gate_open.notify_all();
            let mut started_ids = [first.unwrap(), second.unwrap()];
            started_ids.sort();
            assert_eq!(started_ids, [1, 2]);
        });
        assert!(active.try_recv().is_err());
    }

    #[test]
    fn preserves_file_editions_and_flags_a_different_recognition_or_catalog_mix() {
        let mut report = report();
        let file = candidate(&report, LookupOrigin::Embedded).unwrap();
        let hit = candidate(&report, LookupOrigin::Recognition).unwrap();
        assert_eq!(file.title, "T (Dub Mix)");
        assert_eq!(hit.title, "T");
        assert!(sources_differ(&report));
        let mut track = Track {
            artist: "A".into(),
            mix_name: "Dub Mix".into(),
            ..Default::default()
        };
        assert!(!differs_from_library(&track, &file));
        assert!(differs_from_library(&track, &hit));
        track.title = "T".into();
        assert!(!differs_from_library(&track, &file));
        assert!(differs_from_library(&track, &hit));
        if let Recognition::Matched(hit) = &mut report.recognition {
            hit.identity.title = Some("t (dub mix)".into());
        }
        assert!(!sources_differ(&report));
        if let Recognition::Matched(hit) = &mut report.recognition {
            hit.identity.isrc = Some("GBABC2623456".into());
        }
        assert!(sources_differ(&report));
        if let Embedded::Read(tags) = &mut report.embedded {
            tags.version_conflict = true;
        }
        assert!(candidate(&report, LookupOrigin::Embedded).is_none());
    }

    #[test]
    fn batch_summary_separates_tag_reading_recognition_and_audio_failures() {
        let opts = InspectionOptions {
            recognize: true,
            check_audio: true,
        };
        let mut tally = Outcomes::default();
        tally.count(&Err("process failed".into()));
        for (recognition, audio) in [
            (Recognition::NoMatch, AudioCheck::Failed { detail: None }),
            (
                Recognition::Unavailable,
                AudioCheck::Decoded {
                    frames: 48_000,
                    sample_rate: 48_000,
                    channels: 2,
                    checksum_verified: true,
                },
            ),
        ] {
            let mut r = report();
            r.embedded = Embedded::Unreadable;
            r.recognition = recognition;
            r.audio = audio;
            tally.count(&Ok(r));
        }
        let mut text = String::new();
        tally.append_summary(&mut text, opts);
        assert!(text.contains("Inspection errors · 1"));
        assert!(text.contains("Unreadable file tags · 2"));
        assert!(text.contains("0 matched · 1 unmatched · 1 unavailable"));
        assert!(text.contains("1 passed · 1 failed"));
    }

    #[test]
    fn scope_and_row_changes_discard_file_approvals_and_reset_recognition_consent() {
        let track = Track {
            id: 7,
            path: "audio.wav".into(),
            ..Default::default()
        };
        let cli = Some(Path::new("/selected/cli"));
        let mut files = FileInspection::default();
        for (library, exe, ids, supported) in [
            ("other", cli, vec![7], true),
            ("library", Some(Path::new("/new/cli")), vec![7], true),
            ("library", cli, vec![7, 8], true),
            ("library", cli, vec![7], false),
        ] {
            files.set_scope("library", &[7], cli, true);
            let r = report();
            let file = LookupChoice::new(&track, candidate(&r, LookupOrigin::Embedded).unwrap());
            files
                .reports
                .insert(7, (LookupIdentity::new(&track), Ok(r)));
            files.options.recognize = true;
            assert!(files.retains_choice(&track, &file));
            let mut changed = track.clone();
            for field in [
                &mut changed.path,
                &mut changed.artist,
                &mut changed.title,
                &mut changed.mix_name,
            ] {
                field.push('x');
            }
            assert!(!files.retains_choice(&changed, &file));
            files.set_scope(library, &ids, exe, supported);
            assert!(!files.retains_choice(&track, &file));
            assert!(!files.options.recognize);
        }
    }

    #[test]
    fn changing_scope_cancels_the_previous_batch_and_discards_its_pending_channel() {
        let mut files = FileInspection::default();
        files.set_scope(
            "first library",
            &[7],
            Some(Path::new("/selected/cli")),
            true,
        );
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        files.job = Some(Job {
            rx,
            cancel: cancel.clone(),
            total: 1,
            processed: 0,
            stale: 0,
            outcomes: Default::default(),
        });
        files.set_scope(
            "second library",
            &[7],
            Some(Path::new("/selected/cli")),
            true,
        );
        assert!(cancel.load(Ordering::Acquire));
        assert!(tx.send(Event::Finished(RecognitionCache::new())).is_err());
        assert!(!files.running());
    }
}
