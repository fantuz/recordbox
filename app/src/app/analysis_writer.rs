//! One queued analysis at a time, from admission through commit acknowledgement.
//! Only the private Recordbox catalog is reopened. The writer never owns App,
//! an audio handle, the UI connection or an imported collection.
use super::{keep_saved_grid, media_stamp, App, BeatGrid, Cue, CueKind, Db, Track, Waveform};
use crate::jobs::{AnalysisData, PreparedAnalysis};
use anyhow::{Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

pub(super) struct Display {
    wave: Waveform,
    vocal: Option<Vec<u8>>,
    grid: Option<BeatGrid>,
    preview: Vec<u8>,
    cues: Option<Vec<Cue>>,
}

pub(super) struct Changes {
    grid: Option<BeatGrid>,
    cues: Option<Vec<Cue>>,
}

impl Changes {
    pub(super) fn display(self, prepared: PreparedAnalysis) -> Display {
        let AnalysisData::Track { result, preview } = prepared.data else {
            unreachable!()
        };
        Display {
            wave: result.wave,
            vocal: result.vocal,
            grid: self.grid,
            preview,
            cues: self.cues,
        }
    }
}

pub(super) struct Options {
    requested_grid: Option<Option<BeatGrid>>,
    cleared_hot_slots: HashSet<i32>,
    tendency: crate::browser_ext::CueTendency,
    keep_tag_key: bool,
    auto_hot: bool,
    auto_memory: bool,
}

impl Options {
    pub(super) fn capture(app: &App, id: i64) -> Self {
        Self {
            requested_grid: app.grid_requested.get(&id).cloned(),
            cleared_hot_slots: app
                .cleared_analysis_hot_slots
                .get(&id)
                .cloned()
                .unwrap_or_default(),
            tendency: app.prefs.bx.cue_tendency.clone(),
            keep_tag_key: app.prefs.keep_tag_key,
            auto_hot: app.prefs.auto_first_downbeat_cue,
            auto_memory: app.prefs.memory_cue_first_beat,
        }
    }

    /// Both the interactive and the queued paths call this inside their own
    /// transaction. Borrow the result, so a failed commit can retry from scratch.
    pub(super) fn write(
        &self,
        db: &Db,
        t: &mut Track,
        prepared: &PreparedAnalysis,
        stamp: Option<(i64, i64)>,
        usb: bool,
    ) -> Result<Option<Changes>> {
        let id = t.id;
        // A stored waveform indicates previous analysis. An import may supply only a grid.
        let first_analysis = !db.has_wave(id)?;
        let keep_locked_analysis = t.grid_locked && !first_analysis;
        let AnalysisData::Track {
            result: res,
            preview,
        } = &prepared.data
        else {
            anyhow::bail!("Unexpected key-only result for a full analysis job");
        };
        t.analyzed = 1;
        if keep_locked_analysis {
            // Analysis Lock applies at completion, including a lock set while the job ran.
            if res.peak > 0.0 {
                db.set_peak(id, res.peak)?;
            }
            db.set_analysis_status(id, t.analyzed)?;
            return Ok(None);
        }

        let saved_grid = match db.grid_checked(id) {
            // Analysis can repair an unreadable serialized grid.
            Err(error) if error.is::<serde_json::Error>() => None,
            Err(error)
                if matches!(
                    error.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::InvalidColumnType(..))
                ) =>
            {
                None
            }
            grid => grid?,
        };
        let existing_grid = saved_grid.as_ref().filter(|g| !g.is_empty());
        let keep_grid = keep_saved_grid(
            t.grid_locked,
            existing_grid,
            self.requested_grid.as_ref(),
            res.grid.is_some(),
        );
        t.duration = res.duration;
        t.sample_rate = res.sample_rate;
        t.raw_samples = res.raw_samples;
        t.gain_db = res.gain_db;
        // USB preparation only fills an empty key. A tag may have arrived since export began.
        let replace_key = if usb {
            t.key < 0 && t.key_text.trim().is_empty()
        } else {
            t.key < 0 || (first_analysis && !keep_grid && !self.keep_tag_key)
        };
        if (0..24).contains(&res.key) && !t.grid_locked && !t.key_manual && replace_key {
            t.set_key(res.key);
        }
        let new_grid = if keep_grid {
            // A manually edited or imported collection BPM may differ from the first beat.
            if !(t.bpm.is_finite() && t.bpm > 0.0) {
                if let Some(bpm) = existing_grid
                    .map(BeatGrid::first_bpm)
                    .filter(|b| b.is_finite() && *b > 0.0)
                {
                    t.bpm = bpm;
                }
            }
            None
        } else {
            if let Some(g) = &res.grid {
                t.bpm = if res.bpm.is_finite() && res.bpm > 0.0 {
                    res.bpm
                } else {
                    g.first_bpm()
                };
            }
            res.grid.clone()
        };

        if let Some(stamp) = stamp {
            db.set_media_stamp(id, stamp)?;
        }
        if res.peak > 0.0 {
            db.set_peak(id, res.peak)?;
        }
        db.save_wave(id, &res.wave, preview)?;
        if let Some(vocal) = &res.vocal {
            db.save_vocal(id, vocal)?;
        }
        if let Some(grid) = &new_grid {
            anyhow::ensure!(
                grid.anchors
                    .iter()
                    .all(|anchor| anchor.time.is_finite() && anchor.bpm.is_finite()),
                "Analysis produced a beat grid with invalid timing",
            );
            db.save_grid(id, grid)?;
        }
        let cues = match new_grid.as_ref().filter(|_| first_analysis) {
            Some(grid) => self.save_first_analysis_cues(db, t, grid)?,
            None => None,
        };
        db.save_analysis_metadata(t)?;
        Ok(Some(Changes {
            grid: new_grid.or(saved_grid),
            cues,
        }))
    }

    /// Called inside the analysis transaction. Return the saved cue IDs for resident decks.
    fn save_first_analysis_cues(
        &self,
        db: &Db,
        track: &Track,
        grid: &BeatGrid,
    ) -> anyhow::Result<Option<Vec<Cue>>> {
        let tendency = &self.tendency;
        let cleared_hot_slots = &self.cleared_hot_slots;
        let auto_hot = self.auto_hot && !cleared_hot_slots.contains(&0);
        let auto_memory = self.auto_memory;
        if tendency.is_empty() && !auto_hot && !auto_memory {
            return Ok(None);
        }
        let existing = db.cues(track.id)?;
        let mut new = if existing.is_empty() && !tendency.is_empty() {
            crate::browser_ext::tendency_cues(tendency, track.id, grid, track.duration)
        } else {
            Vec::new()
        };
        new.retain(|cue| cue.kind != CueKind::Hot || !cleared_hot_slots.contains(&cue.slot));
        let needs_hot = auto_hot && existing.is_empty() && new.is_empty();
        let needs_memory = auto_memory
            && existing
                .iter()
                .chain(&new)
                .all(|cue| cue.kind != CueKind::Memory);
        if needs_hot || needs_memory {
            let beats = grid.beats(track.duration.max(1.0));
            if needs_hot {
                if let Some(beat) = beats.iter().find(|beat| beat.beat == 1) {
                    new.push(Cue {
                        id: 0,
                        track_id: track.id,
                        kind: CueKind::Hot,
                        slot: 0,
                        start: beat.time,
                        end: None,
                        color: 0,
                        comment: "1.1Bars".into(),
                        active_loop: false,
                    });
                }
            }
            if needs_memory {
                if let Some(beat) = beats.first() {
                    new.push(Cue {
                        id: 0,
                        track_id: track.id,
                        kind: CueKind::Memory,
                        slot: -1,
                        start: beat.time.max(0.0),
                        end: None,
                        color: 0,
                        comment: String::new(),
                        active_loop: false,
                    });
                }
            }
        }
        if new.is_empty() {
            return Ok(None);
        }
        for cue in &new {
            db.save_cue(cue)?;
        }
        let cues = db.cues(track.id)?;
        anyhow::ensure!(
            cues.len() == existing.len() + new.len(),
            "Could not save every automatic cue"
        );
        Ok(Some(cues))
    }
}

struct Request {
    id: i64,
    path: String,
    prepared: PreparedAnalysis,
    options: Options,
    reply: Sender<Ack>,
    ctx: eframe::egui::Context,
    #[cfg(test)]
    gate: Option<Gate>,
}

struct Ack {
    result: Result<Option<(Track, Option<Changes>)>>,
    prepared: PreparedAnalysis,
    elapsed: Duration,
    commit: Option<Duration>,
}

pub(super) struct InFlight {
    reply: Receiver<Ack>,
    ui_changes: u64,
}

pub(super) struct Writer {
    requests: Sender<Request>,
    cancelled: Arc<AtomicBool>,
}

#[cfg(test)]
pub(super) struct Gate {
    pub(super) reached: Sender<()>,
    pub(super) release: Receiver<()>,
}

impl Drop for Writer {
    fn drop(&mut self) {
        // No UI join. Normal quit and restore wait for the commit acknowledgement
        // while continuing to render. A forced teardown cancels uncommitted work.
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Writer {
    fn start(path: PathBuf) -> Result<Self> {
        anyhow::ensure!(
            path.file_name().is_some_and(|name| name == "library.db"),
            "Analysis requires the active Recordbox library.db"
        );
        let (requests, rx) = bounded::<Request>(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::Builder::new()
            .name("rb-analysis-save".into())
            .spawn(move || {
                crate::jobs::lower_background_priority();
                let mut db = None;
                while let Ok(job) = rx.recv() {
                    let started = Instant::now();
                    let mut committing = None;
                    let result = (|| {
                        if db.is_none() {
                            let connection = Db::open_import_worker(&path)?;
                            connection.conn.busy_timeout(Duration::from_millis(10))?;
                            db = Some(connection);
                        }
                        job.save(db.as_ref().unwrap(), &stop, &mut committing)
                    })();
                    let end = Instant::now();
                    let _ = job.reply.try_send(Ack {
                        result,
                        prepared: job.prepared,
                        elapsed: end - started,
                        commit: committing.map(|start| end - start),
                    });
                    job.ctx.request_repaint();
                }
            })?;
        Ok(Self {
            requests,
            cancelled,
        })
    }
}

impl Request {
    fn save(
        &self,
        db: &Db,
        stop: &AtomicBool,
        committing: &mut Option<Instant>,
    ) -> Result<Option<(Track, Option<Changes>)>> {
        let stale = || stop.load(Ordering::Acquire) || self.prepared.was_stopped();
        if stale() {
            return Ok(None);
        }
        // Do not hold SQLite's writer while checking a potentially removable file.
        let metadata = std::fs::metadata(&self.path)
            .context("The audio became unavailable. Retry analysis.")?;
        let current = (metadata.len(), metadata.modified()?);
        anyhow::ensure!(
            self.prepared.source_identity() == Some(current),
            "The audio changed or became unavailable. Retry analysis."
        );
        let stamp = Some(media_stamp(&metadata));
        let tx = rusqlite::Transaction::new_unchecked(
            &db.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let Some(mut track) = db.track_checked(self.id)? else {
            return Ok(None);
        };
        if stale() || track.path != self.path {
            return Ok(None);
        }
        let changes = self
            .options
            .write(db, &mut track, &self.prepared, stamp, false)?;
        #[cfg(test)]
        if let Some(gate) = &self.gate {
            gate.reached
                .send(())
                .map_err(|_| anyhow::anyhow!("missing test reader"))?;
            gate.release.recv_timeout(Duration::from_secs(10))?;
        }
        if stale() {
            return Ok(None);
        }
        *committing = Some(Instant::now());
        tx.commit()?;
        Ok(Some((track, changes)))
    }
}

impl App {
    pub(crate) fn analysis_saving(&self) -> bool {
        self.pending_analysis_save
            .as_ref()
            .is_some_and(|p| p.in_flight.is_some())
    }

    pub(super) fn saving_track(&self, id: i64) -> bool {
        self.pending_analysis_save
            .as_ref()
            .is_some_and(|p| p.id == id && p.in_flight.is_some())
    }

    // A cached full-row update between worker commit and UI acknowledgement
    // can overwrite the fresh measurement. Only guard this specific row.
    pub(super) fn analysis_edit_blocked(&mut self, id: i64) -> bool {
        if !self.saving_track(id) {
            return false;
        }
        self.toast_err("Track change was not saved. Retry after this track finishes saving.");
        true
    }

    pub(super) fn start_analysis_save(
        &mut self,
        pending: &mut super::analysis_save::Pending,
    ) -> Result<()> {
        let id = pending.id;
        let conn = &self.db.conn;
        let query_only: bool = conn.query_row("PRAGMA query_only", [], |r| r.get(0))?;
        anyhow::ensure!(
            !query_only && !conn.is_readonly("main")? && conn.is_autocommit(),
            "The active library is read-only or busy. Retry analysis once it is writable."
        );
        let options = Options::capture(self, id);
        let path = self.track(id).context("Track was removed")?.path.clone();
        if self.analysis_writer.is_none() {
            let file = self.db.conn.path().context("No active library")?;
            self.analysis_writer = Some(Writer::start(file.into())?);
        }
        let (reply, rx) = bounded(1);
        let prepared = pending.result.take().unwrap().map_err(anyhow::Error::msg)?;
        let job = Request {
            id,
            path,
            prepared,
            options,
            reply,
            ctx: self.ctx.clone(),
            #[cfg(test)]
            gate: pending.gate.take(),
        };
        let ui_changes = self.db.conn.total_changes();
        if self
            .analysis_writer
            .as_ref()
            .unwrap()
            .requests
            .try_send(job)
            .is_err()
        {
            self.analysis_writer = None;
            anyhow::bail!("The analysis writer is unavailable. Retry analysis.");
        }
        pending.in_flight = Some(InFlight {
            reply: rx,
            ui_changes,
        });
        Ok(())
    }

    /// Never wait for a disk operation. Only a completed acknowledgement can advance the batch.
    pub(super) fn poll_analysis_save(
        &mut self,
        pending: &mut super::analysis_save::Pending,
        timing: Option<&mut crate::frame_stats::AnalysisSaves>,
    ) -> Option<Result<()>> {
        let flight = pending.in_flight.as_ref()?;
        let ack = match flight.reply.try_recv() {
            Err(crossbeam_channel::TryRecvError::Empty) => {
                self.ctx.request_repaint_after(Duration::from_millis(50));
                return None;
            }
            Err(_) => {
                self.analysis_writer = None;
                return Some(Err(anyhow::anyhow!(
                    "Analysis writer stopped. Reload the library and retry."
                )));
            }
            Ok(ack) => ack,
        };
        let local_write = self.db.conn.total_changes() != flight.ui_changes;
        pending.in_flight = None;
        if let Some(timing) = timing {
            timing.record(ack.elapsed, ack.commit);
        }
        let id = pending.id;
        match ack.result {
            Err(error) => {
                pending.result = Some(Ok(ack.prepared));
                Some(Err(error))
            }
            Ok(None) => {
                self.discard_queued_analysis(id);
                Some(Ok(()))
            }
            Ok(Some((saved, changes))) => {
                let current = self
                    .track(id)
                    .is_some_and(|t| t.path == saved.path && t.analyzed == 3);
                self.discard_queued_analysis(id);
                if current {
                    let display = changes.map(|changes| changes.display(ack.prepared));
                    self.acknowledge_analysis(saved, display, local_write);
                }
                Some(Ok(()))
            }
        }
    }

    fn acknowledge_analysis(
        &mut self,
        saved: Track,
        mut display: Option<Display>,
        local_write: bool,
    ) {
        let id = saved.id;
        // A cue edit can commit after the worker but before this frame. Never
        // publish an older set of cue IDs over such edits.
        if let Some(update) = &mut display {
            if local_write && update.cues.is_some() {
                update.cues = match self.db.cues(id) {
                    Ok(cues) => Some(cues),
                    Err(err) => {
                        self.toast_err(format!("Analysis saved. Could not refresh cues. {err}"));
                        None
                    }
                };
            }
        }
        let Some(track) = self.track_mut(id) else {
            return;
        };
        track.analyzed = saved.analyzed;
        track.grid_locked = saved.grid_locked;
        if let Some(display) = display {
            track.duration = saved.duration;
            track.sample_rate = saved.sample_rate;
            track.raw_samples = saved.raw_samples;
            track.gain_db = saved.gain_db;
            track.bpm = saved.bpm;
            track.key = saved.key;
            track.key_manual = saved.key_manual;
            track.key_text = saved.key_text;
            self.publish_analysis(id, saved.duration, display);
        }
        self.list_dirty = true;
    }

    pub(super) fn publish_analysis(&mut self, id: i64, duration: f64, display: Display) {
        self.previews.insert(id, display.preview);
        self.match_audio.get_mut().remove(&id);
        if let Some(cues) = display.cues {
            self.set_track_cues(id, cues);
        }
        self.refresh_analyzed_decks(id, display.wave, duration, display.vocal, display.grid);
    }
}
