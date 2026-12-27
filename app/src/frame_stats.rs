//! Opt-in telemetry for main-window updates and audio callback counters.

use eframe::egui;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError},
    Arc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const QUEUE_LIMIT: usize = 1024;
const SUMMARY_LIMIT: usize = 100_000;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
const HEADER: &str = "t_s,interval_ms,update_ms,prev_cpu_ms,slowest_step,slowest_step_ms,transport_running,performance,audio_contended,audio_timeouts,deck_timeouts,sampler_timeouts,rack_timeouts,audio_over_budget,audio_load_pct,skipped_rows,audio_requested_frames,audio_callback_frames,audio_sample_rate_hz,analysis_save_count,analysis_save_total_ms,analysis_save_max_ms,analysis_commit_max_ms,playback_redraw_fps,audio_callback_min_frames,audio_callback_max_frames,pointer_moves,raw_mouse_moves,master_nonfinite_samples,input_events,repaint_causes";

#[derive(Default)]
pub struct FrameStats {
    checked_environment: bool,
    capture: Option<Capture>,
    notice: Option<Receiver<String>>,
}

pub struct Frame {
    pub update_ms: f32,
    pub prev_cpu_s: Option<f32>,
    pub slowest: Option<(&'static str, f32)>,
    pub transport_running: bool,
    pub performance: bool,
    /// Audio lock contentions, total timeouts, and timeouts by site.
    pub locks: [u64; 5],
    pub over_budget: u64,
    pub master_nonfinite_samples: u64,
    pub audio_load_pct: Option<f32>,
    pub audio_requested_frames: Option<u32>,
    pub audio_callback_frames: Option<u32>,
    pub audio_sample_rate_hz: Option<u32>,
    pub analysis_saves: AnalysisSaves,
    /// The rate scheduled for visible playing decks by this frame. Zero is display rate.
    pub playback_redraw_fps: Option<u8>,
    pub audio_callback_frame_bounds: Option<(u32, u32)>,
    pub pointer: PointerActivity,
    /// All input events delivered to this update, pointer movement included.
    pub input_events: usize,
    pub repaint: RepaintCauses,
}

/// Why an update ran, as egui records it: the source locations that requested a repaint of
/// the window since its previous update. Only `file:line` labels are kept (#297 item 4).
///
/// When several requests are listed, the one with the shortest delay woke the update. A frame
/// with input events can run without any request, and so can a frame the window system asks
/// for. `follow-up` marks egui's second update after an immediate request.
#[derive(Default)]
pub struct RepaintCauses {
    /// (detached library window, file, line)
    sites: Vec<(bool, &'static str, u32)>,
    follow_up: bool,
}

impl RepaintCauses {
    /// The requests that led to the current pass of `ctx`'s window.
    pub fn of(ctx: &egui::Context) -> Self {
        let causes = ctx.repaint_causes();
        Self {
            follow_up: causes.is_empty() && ctx.requested_repaint_last_pass(),
            sites: causes.iter().map(|c| (false, c.file, c.line)).collect(),
        }
    }

    /// The detached library is drawn inside the main window's update, and its requests wake
    /// that update. Record them with a `library:` prefix.
    pub fn add_library(&mut self, ctx: &egui::Context) {
        self.sites
            .extend(ctx.repaint_causes().iter().map(|c| (true, c.file, c.line)));
    }

    /// Sorted labels separated by `;`, with `*n` for a site that asked n times.
    pub(crate) fn labels(&self) -> String {
        let mut labels: Vec<String> = self
            .sites
            .iter()
            .map(|&(library, file, line)| {
                format!(
                    "{}{}:{line}",
                    if library { "library:" } else { "" },
                    source_label(file)
                )
            })
            .collect();
        labels.sort_unstable();
        let mut out = Vec::new();
        if self.follow_up {
            out.push("follow-up".to_owned());
        }
        for group in labels.chunk_by(|a, b| a == b) {
            out.push(match group.len() {
                1 => group[0].clone(),
                n => format!("{}*{n}", group[0]),
            });
        }
        out.join(";")
    }
}

/// A source path without the build machine's directories: `src/ui_rec.rs` for Recordbox,
/// `egui-0.31.1/src/context.rs` for a dependency, the file name otherwise.
fn source_label(file: &str) -> String {
    let path = file.replace('\\', "/");
    if let Some(at) = path.rfind("/src/") {
        let start = path[..at].rfind('/').map_or(0, |i| i + 1);
        return path[start..].to_owned();
    }
    if path.starts_with("src/") {
        return path;
    }
    path.rsplit('/').next().unwrap_or_default().to_owned()
}

/// Counts only. A timing report must not retain positions, mouse deltas or keystrokes.
#[derive(Default)]
pub struct PointerActivity {
    window: usize,
    raw: usize,
}

impl PointerActivity {
    pub fn count(events: &[egui::Event]) -> Self {
        let mut activity = Self::default();
        for event in events {
            match event {
                egui::Event::PointerMoved(_) => activity.window += 1,
                egui::Event::MouseMoved(_) => activity.raw += 1,
                _ => {}
            }
        }
        activity
    }
}

/// SQLite persistence time from the analysis jobs delivered during this update.
#[derive(Default)]
pub struct AnalysisSaves {
    count: u32,
    total_ms: f32,
    max_ms: f32,
    max_commit_ms: Option<f32>,
}

impl AnalysisSaves {
    pub(crate) fn record(&mut self, save: Duration, commit: Option<Duration>) {
        let save_ms = save.as_secs_f32() * 1000.0;
        self.count += 1;
        self.total_ms += save_ms;
        self.max_ms = self.max_ms.max(save_ms);
        if let Some(commit) = commit {
            let commit_ms = commit.as_secs_f32() * 1000.0;
            self.max_commit_ms = Some(self.max_commit_ms.unwrap_or_default().max(commit_ms));
        }
    }
}

struct Capture {
    start: Instant,
    last_row: Option<(Instant, [u64; 5], u64, u64)>,
    skipped: u64,
    dropped: Arc<AtomicU64>,
    rows: SyncSender<Row>,
}

struct Row {
    elapsed_s: f64,
    interval_ms: Option<f32>,
    lock_deltas: [u64; 5],
    over_budget_delta: u64,
    master_nonfinite_delta: u64,
    skipped: u64,
    frame: Frame,
}

impl FrameStats {
    pub fn is_recording(&self) -> bool {
        self.capture.is_some()
    }

    pub fn begin(&mut self, ctx: &egui::Context) -> Option<String> {
        let mut notice = self.poll();
        if !self.checked_environment {
            self.checked_environment = true;
            if let Some(path) = std::env::var_os("RECORDBOX_FRAME_STATS") {
                if !path.is_empty() && path != "0" {
                    notice = Some(self.start(ctx, (path != "1").then(|| PathBuf::from(path))));
                }
            }
        }
        let keys = egui::Modifiers::COMMAND | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
            let toggle = ctx.input_mut(|i| {
                let mut toggle = false;
                i.events.retain(|event| match event {
                    egui::Event::Key {
                        key: egui::Key::F12,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } if modifiers.matches_exact(keys) => {
                        toggle |= !*repeat;
                        false
                    }
                    _ => true,
                });
                toggle
            });
            if toggle {
                if self.is_recording() {
                    self.stop();
                    return Some("Saving frame stats…".into());
                }
                return Some(self.start(ctx, None));
            }
        }
        notice
    }

    fn poll(&mut self) -> Option<String> {
        let notice = match self.notice.as_ref()?.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => {
                "The frame stats writer stopped unexpectedly.".into()
            }
        };
        self.stop();
        self.notice = None;
        Some(notice)
    }

    fn start(&mut self, ctx: &egui::Context, path: Option<PathBuf>) -> String {
        if self.notice.is_some() {
            return "The previous frame stats capture is still saving.".into();
        }
        let path = path.unwrap_or_else(|| {
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            std::env::temp_dir().join(format!(
                "recordbox-frame-stats-{}-{millis}.csv",
                std::process::id()
            ))
        });
        let message = format!("Recording frame stats to {}", path.display());
        let (rows, frames) = mpsc::sync_channel(QUEUE_LIMIT);
        let (notify, notice) = mpsc::channel();
        let dropped = Arc::new(AtomicU64::new(0));
        let dropped_by_writer = Arc::clone(&dropped);
        let ctx = ctx.clone();
        let thread = std::thread::Builder::new()
            .name("rb-frame-stats".into())
            .spawn(move || {
                let message = match write_capture(&path, frames) {
                    Ok(summary) => format!(
                        "Frame stats saved ({summary}, {} skipped rows): {}",
                        dropped_by_writer.load(Relaxed),
                        path.display()
                    ),
                    Err(error) => format!("Frame stats failed for {}: {error}", path.display()),
                };
                eprintln!("{message}");
                let _ = notify.send(message);
                ctx.request_repaint();
            });
        if let Err(error) = thread {
            return format!("Could not start frame stats: {error}");
        }
        self.capture = Some(Capture {
            start: Instant::now(),
            last_row: None,
            skipped: 0,
            dropped,
            rows,
        });
        self.notice = Some(notice);
        eprintln!("{message}");
        message
    }

    pub fn record(&mut self, at: Instant, frame: Frame) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        let next = (
            at,
            frame.locks,
            frame.over_budget,
            frame.master_nonfinite_samples,
        );
        let (interval_ms, lock_deltas, over_budget_delta, master_nonfinite_delta) =
            match capture.last_row {
                Some((last, locks, over, nonfinite)) => (
                    Some(at.saturating_duration_since(last).as_secs_f32() * 1000.0),
                    std::array::from_fn(|i| frame.locks[i].saturating_sub(locks[i])),
                    frame.over_budget.saturating_sub(over),
                    frame.master_nonfinite_samples.saturating_sub(nonfinite),
                ),
                None => (None, [0; 5], 0, 0),
            };
        let row = Row {
            elapsed_s: at.saturating_duration_since(capture.start).as_secs_f64(),
            interval_ms,
            lock_deltas,
            over_budget_delta,
            master_nonfinite_delta,
            skipped: capture.skipped,
            frame,
        };
        match capture.rows.try_send(row) {
            Ok(()) => {
                capture.last_row = Some(next);
                capture.skipped = 0;
            }
            Err(TrySendError::Full(_)) => {
                capture.skipped += 1;
                capture.dropped.fetch_add(1, Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => self.stop(),
        }
    }

    pub fn stop(&mut self) {
        self.capture = None;
    }

    pub fn finish_at_exit(&mut self) {
        self.stop();
        let Some(notice) = self.notice.take() else {
            return;
        };
        // The writer already starts draining when normal shutdown begins. Give it a bounded
        // opportunity to flush at exit in case the chosen destination is slow.
        if matches!(
            notice.recv_timeout(Duration::from_millis(250)),
            Err(RecvTimeoutError::Timeout)
        ) {
            eprintln!("Frame stats were still saving at exit. The CSV may be incomplete.");
        }
    }
}

fn write_capture(path: &Path, rows: Receiver<Row>) -> io::Result<String> {
    let mut out = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(path)?);
    writeln!(out, "{HEADER}")?;
    let mut intervals = Vec::new();
    let mut updates = Vec::new();
    let mut previous_playback = None;
    let mut sampled_playback = false;
    let mut flush_at = Instant::now() + FLUSH_INTERVAL;
    loop {
        match rows.recv_timeout(flush_at.saturating_duration_since(Instant::now())) {
            Ok(row) => {
                row.write(&mut out)?;
                // Only adjacent playback frames at the same redraw setting measure the
                // visible deck cadence. A start, stop or hidden deck can span an idle gap.
                let playback = row
                    .frame
                    .playback_redraw_fps
                    .filter(|_| row.frame.transport_running)
                    .map(|fps| (row.frame.performance, fps));
                let steady = playback.is_some() && playback == previous_playback;
                previous_playback = playback;
                if let Some(interval) = row.interval_ms.filter(|_| row.skipped == 0) {
                    if steady && !sampled_playback {
                        intervals.clear();
                        updates.clear();
                        sampled_playback = true;
                    }
                    if (steady || !sampled_playback) && intervals.len() < SUMMARY_LIMIT {
                        intervals.push(interval);
                        updates.push(row.frame.update_ms);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if Instant::now() >= flush_at {
            out.flush()?;
            flush_at = Instant::now() + FLUSH_INTERVAL;
        }
    }
    out.flush()?;
    let scope = if sampled_playback {
        "steady playback"
    } else {
        "all updates"
    };
    Ok(format!(
        "{scope}: {}",
        summary(&mut intervals, &mut updates)
    ))
}

impl Row {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let (step, step_ms) = self.frame.slowest.unwrap_or(("", 0.0));
        let step = step.replace('"', "\"\"");
        let [contended, timeouts, deck, sampler, rack] = self.lock_deltas;
        let ms = |value: Option<f32>| value.map(|v| format!("{v:.3}")).unwrap_or_default();
        let count = |value: Option<u32>| value.map(|v| v.to_string()).unwrap_or_default();
        let (min_callback, max_callback) = self.frame.audio_callback_frame_bounds.unzip();
        writeln!(
            out,
            "{:.4},{},{:.3},{},\"{}\",{:.3},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.3},{:.3},{},{},{},{},{},{},{},{},\"{}\"",
            self.elapsed_s,
            ms(self.interval_ms),
            self.frame.update_ms,
            ms(self.frame.prev_cpu_s.map(|s| s * 1000.0)),
            step,
            step_ms,
            u8::from(self.frame.transport_running),
            u8::from(self.frame.performance),
            contended,
            timeouts,
            deck,
            sampler,
            rack,
            self.over_budget_delta,
            self.frame
                .audio_load_pct
                .map(|p| format!("{p:.1}"))
                .unwrap_or_default(),
            self.skipped,
            count(self.frame.audio_requested_frames),
            count(self.frame.audio_callback_frames),
            count(self.frame.audio_sample_rate_hz),
            self.frame.analysis_saves.count,
            self.frame.analysis_saves.total_ms,
            self.frame.analysis_saves.max_ms,
            ms(self.frame.analysis_saves.max_commit_ms),
            count(self.frame.playback_redraw_fps.map(u32::from)),
            count(min_callback),
            count(max_callback),
            self.frame.pointer.window,
            self.frame.pointer.raw,
            self.master_nonfinite_delta,
            self.frame.input_events,
            self.frame.repaint.labels(),
        )
    }
}

fn summary(intervals: &mut [f32], updates: &mut [f32]) -> String {
    if intervals.is_empty() {
        return "no frame intervals sampled".into();
    }
    intervals.sort_unstable_by(f32::total_cmp);
    updates.sort_unstable_by(f32::total_cmp);
    let pct = |values: &[f32], percent| values[(values.len() - 1) * percent / 100];
    format!(
        "{} sampled intervals, p50 {:.1} / p95 {:.1} / p99 {:.1} ms, update p95 {:.2} / max {:.2} ms",
        intervals.len(),
        pct(intervals, 50),
        pct(intervals, 95),
        pct(intervals, 99),
        pct(updates, 95),
        pct(updates, 100),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Frame {
        Frame {
            update_ms: 2.0,
            prev_cpu_s: Some(0.003),
            slowest: Some(("step(a, \"b\")", 1.0)),
            transport_running: true,
            performance: false,
            locks: [10, 5, 3, 1, 1],
            over_budget: 7,
            master_nonfinite_samples: 24,
            audio_load_pct: Some(45.2),
            audio_requested_frames: Some(256),
            audio_callback_frames: Some(480),
            audio_sample_rate_hz: Some(48_000),
            analysis_saves: Default::default(),
            playback_redraw_fps: Some(30),
            audio_callback_frame_bounds: Some((240, 512)),
            pointer: Default::default(),
            input_events: 0,
            repaint: Default::default(),
        }
    }

    #[test]
    fn full_queue_preserves_counters_until_the_next_recorded_row() {
        let start = Instant::now();
        let (rows, queue) = mpsc::sync_channel(1);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut stats = FrameStats {
            capture: Some(Capture {
                start,
                last_row: None,
                skipped: 0,
                dropped: Arc::clone(&dropped),
                rows,
            }),
            ..Default::default()
        };
        stats.record(start, sample());
        let mut skipped = sample();
        skipped.master_nonfinite_samples += 1;
        stats.record(start + Duration::from_millis(12), skipped);
        assert_eq!(dropped.load(Relaxed), 1);
        assert_eq!(queue.try_recv().unwrap().lock_deltas, [0; 5]);
        let mut frame = sample();
        frame.locks = [14, 7, 4, 2, 1];
        frame.over_budget = 1;
        frame.input_events = 5;
        frame.repaint = RepaintCauses {
            sites: vec![
                (false, "src/ui_rec.rs", 1558),
                (true, "src/ui_browser.rs", 488),
            ],
            follow_up: false,
        };
        frame.master_nonfinite_samples += 3;
        frame.analysis_saves.record(Duration::from_millis(3), None);
        frame
            .analysis_saves
            .record(Duration::from_millis(8), Some(Duration::from_millis(6)));
        frame
            .analysis_saves
            .record(Duration::from_millis(9), Some(Duration::from_millis(1)));
        stats.record(start + Duration::from_millis(24), frame);
        let row = queue.try_recv().unwrap();
        assert_eq!(row.interval_ms, Some(24.0));
        assert_eq!(row.lock_deltas, [4, 2, 1, 1, 0]);
        assert_eq!(row.over_budget_delta, 0);
        assert_eq!(row.master_nonfinite_delta, 3);
        assert_eq!(row.skipped, 1);
        let mut output = Vec::new();
        row.write(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains(r#""step(a, ""b"")""#));
        assert!(
            output.ends_with(",4,2,1,1,0,0,45.2,1,256,480,48000,3,20.000,9.000,6.000,30,240,512,0,0,3,5,\"library:src/ui_browser.rs:488;src/ui_rec.rs:1558\"\n"),
            "{output}"
        );
    }

    #[test]
    fn writer_preserves_existing_files_and_computes_summary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frames.csv");
        std::fs::write(&path, "keep").unwrap();
        let (rows, queue) = mpsc::sync_channel(1);
        drop(rows);
        let error = write_capture(&path, queue).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");

        let mut intervals: Vec<_> = (1..=100).rev().map(|v| v as f32).collect();
        let mut updates = intervals.clone();
        let report = summary(&mut intervals, &mut updates);
        assert!(report.contains("p50 50.0 / p95 95.0 / p99 99.0"));
        assert!(report.ends_with("max 100.00 ms"));
    }

    #[test]
    fn stopping_capture_flushes_the_csv() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frames.csv");
        let mut stats = FrameStats::default();
        let ctx = egui::Context::default();
        assert!(stats
            .start(&ctx, Some(path.clone()))
            .starts_with("Recording"));
        let at = Instant::now();
        let mut display_rate = sample();
        display_rate.playback_redraw_fps = Some(0);
        display_rate.pointer = PointerActivity::count(&[
            egui::Event::PointerMoved(egui::pos2(10.0, 20.0)),
            egui::Event::MouseMoved(egui::vec2(5.0, -3.0)),
            egui::Event::PointerGone,
            egui::Event::MouseMoved(egui::vec2(-5.0, 3.0)),
        ]);
        display_rate.input_events = 4;
        stats.record(at, display_rate);
        let mut idle = sample();
        idle.repaint = RepaintCauses {
            sites: Vec::new(),
            follow_up: true,
        };
        idle.transport_running = false;
        idle.playback_redraw_fps = None;
        idle.audio_callback_frame_bounds = None;
        stats.record(at + Duration::from_millis(16), idle);
        stats.stop();

        let result = stats
            .notice
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(
            result.contains("Frame stats saved (all updates: 1 sampled intervals"),
            "{result}"
        );
        let csv = std::fs::read_to_string(path).unwrap();
        let mut lines = csv.lines();
        assert_eq!(lines.next(), Some(HEADER));
        for suffix in [
            ",0,0.000,0.000,,0,240,512,1,2,0,4,\"\"",
            ",0,0.000,0.000,,,,,0,0,0,0,\"follow-up\"",
        ] {
            assert!(
                lines.next().unwrap().ends_with(suffix),
                "the CSV distinguishes display rate from an inactive deck schedule"
            );
        }
        assert_eq!(lines.next(), None);
    }

    #[test]
    fn playback_summary_excludes_startup_stops_and_redraw_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frames.csv");
        let (rows, queue) = mpsc::channel();
        for (interval, running, performance, fps, skipped) in [
            (None, false, false, None, 0),
            (Some(900.0), true, false, Some(30), 0),
            (Some(30.0), true, false, Some(30), 0),
            (Some(600.0), true, true, Some(30), 0),
            (Some(400.0), true, true, Some(30), 1),
            (Some(400.0), true, true, Some(0), 0),
            (Some(16.0), true, true, Some(0), 0),
            (Some(700.0), true, true, None, 0),
            (Some(600.0), true, true, None, 0),
            (Some(800.0), false, true, None, 0),
        ] {
            let mut frame = sample();
            frame.transport_running = running;
            frame.performance = performance;
            frame.playback_redraw_fps = fps;
            rows.send(Row {
                elapsed_s: 0.0,
                interval_ms: interval,
                lock_deltas: [0; 5],
                over_budget_delta: 0,
                master_nonfinite_delta: 0,
                skipped,
                frame,
            })
            .unwrap();
        }
        drop(rows);
        let result = write_capture(&path, queue).unwrap();
        assert!(
            result.starts_with("steady playback: 2 sampled intervals, p50 16.0"),
            "{result}"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap().lines().count(), 11);
    }

    #[test]
    fn repaint_causes_keep_sorted_source_locations_only() {
        let causes = RepaintCauses {
            sites: vec![
                (false, "src/ui_rec.rs", 1558),
                (false, "/root/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/egui-0.31.1/src/response.rs", 767),
                (false, "src/ui_rec.rs", 1558),
                (true, r"C:\Users\someone\.cargo\registry\src\index.crates.io-x\egui-0.31.1\src\context.rs", 2383),
                (false, "/home/someone/elsewhere/build.rs", 9),
                (false, "src/app/library_edits.rs", 298),
            ],
            follow_up: false,
        };
        assert_eq!(
            causes.labels(),
            "build.rs:9;egui-0.31.1/src/response.rs:767;library:egui-0.31.1/src/context.rs:2383;\
             src/app/library_edits.rs:298;src/ui_rec.rs:1558*2"
        );
        assert_eq!(RepaintCauses::default().labels(), "");
    }

    fn ask(ctx: &egui::Context) -> u32 {
        let line = line!() + 1;
        ctx.request_repaint();
        line
    }

    #[test]
    fn repaint_causes_name_the_request_before_each_update() {
        let ctx = egui::Context::default();
        let mut seen = Vec::new();
        let mut line = 0;
        for pass in 0..8 {
            let _ = ctx.run(Default::default(), |ctx| {
                seen.push(RepaintCauses::of(ctx).labels());
                if pass == 4 {
                    line = ask(ctx);
                }
            });
        }
        assert_eq!(seen[5], format!("src/frame_stats.rs:{line}"));
        // egui updates once more after an immediate request, with nothing new asking.
        assert_eq!(seen[6], "follow-up");
        assert_eq!(seen[7], "", "{seen:?}");
    }
}
