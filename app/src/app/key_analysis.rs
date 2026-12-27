//! Explicit Analyze Key requests own only the three key columns. A late
//! result cannot use another job's permission to replace a manual key.
use super::{analysis_save, guard_stem_work, manual_stems, App};
use crate::analysis::{audio_identity, valid_saved_grid};
use crate::jobs::{analysis_memory_budget, lower_compute_priority, AnalysisJob, KeyTiming};
use crate::model::Track;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(super) struct Request {
    pub(super) stems: bool,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    path: String,
    key: i32,
    manual: bool,
    text: String,
    pub(super) timing: KeyTiming,
}

impl Request {
    pub(super) fn capture(app: &App, track: &Track, stems: bool) -> anyhow::Result<Self> {
        let submitted = std::time::SystemTime::now();
        let grid = app.db.grid_checked(track.id)?.map(Arc::new);
        Ok(Self {
            stems,
            cancelled: app.pool.cancellation(),
            path: track.path.clone(),
            key: track.key,
            manual: track.key_manual,
            text: track.key_text.clone(),
            timing: KeyTiming {
                grid,
                bpm: track.bpm,
                submitted,
                source: Arc::default(),
            },
        })
    }

    fn unchanged(&self, track: &Track) -> bool {
        !track.grid_locked
            && !track.missing
            && track.path == self.path
            && track.key == self.key
            && track.key_manual == self.manual
            && track.key_text == self.text
            && track.bpm == self.timing.bpm
    }
}

impl App {
    /// A drum-free key batch runs outside the ordinary analysis pool. It still
    /// shares the Stop Analyzing token and belongs in the same progress display.
    pub(crate) fn analysis_progress(&self) -> Option<(usize, usize)> {
        let (keys, finished) = self
            .key_job
            .as_ref()
            .map_or((0, 0), |(_, total, done)| (*total, *done));
        let total = self.analysis_total + keys;
        (total > 0).then_some((self.analysis_done + finished, total))
    }

    pub fn analyze_key_tracks(&mut self, ids: &[i64]) {
        let stems = self.key_job.is_none()
            && !manual_stems()
            && crate::stems::CATALOG.iter().any(crate::stems::model_ready)
            && self.stem.gpu_available();
        self.queue_keys(ids, stems);
    }

    fn queue_keys(&mut self, ids: &[i64], stems: bool) {
        let mut jobs = Vec::new();
        let mut settings = self.analysis_settings();
        settings.do_key = true;
        settings.vocal = false;
        for &id in ids {
            let Some(t) = self.track(id) else { continue };
            if t.missing || t.analyzed == 3 || t.grid_locked || self.key_requested.contains_key(&id)
            {
                continue;
            }
            let request = match Request::capture(self, t, stems) {
                Ok(r) => r,
                Err(e) => {
                    self.toast_err(format!(
                        "Could not analyze the key of {}. {e}",
                        t.display_title()
                    ));
                    continue;
                }
            };
            if stems {
                jobs.push((id, t.path.clone(), request.timing.clone()));
            } else {
                let mut settings = settings.clone();
                if request.timing.grid.as_deref().is_some_and(valid_saved_grid) {
                    settings.do_grid = false;
                }
                self.pool.submit(AnalysisJob {
                    track_id: id,
                    path: t.path.clone(),
                    duration: t.duration,
                    sample_rate: t.sample_rate,
                    key_only: Some(request.timing.clone()),
                    settings,
                });
                self.analysis_total += 1;
            }
            self.key_requested.insert(id, request);
        }
        if jobs.is_empty() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(4);
        let ctx = self.ctx.clone();
        let cancel = self.pool.cancellation();
        let n = jobs.len();
        let worker = std::thread::Builder::new()
            .name("rb-stem-key-analysis".into())
            .spawn(move || {
                lower_compute_priority();
                let stopped = || cancel.load(Ordering::Relaxed);
                let _ = guard_stem_work("Key analysis", || {
                    for (id, path, timing) in jobs {
                        if stopped() {
                            break;
                        }
                        let key = drum_free_key(&path, &timing, &stopped).unwrap_or(-1);
                        if stopped() || tx.send((id, key)).is_err() {
                            break;
                        }
                        ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
                    }
                    Ok(())
                });
                drop(tx);
                ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
            });
        if let Err(e) = worker {
            self.key_requested.retain(|_, r| !r.stems);
            return self.toast_err(format!("Cannot start key analysis: {e}"));
        }
        self.key_job = Some((rx, n, 0));
        self.toast(format!(
            "Analyzing the key of {n} track(s) with the stem model (about a minute each)…"
        ));
    }

    pub(super) fn save_requested_key(&mut self, id: i64, key: i32) -> anyhow::Result<()> {
        let Some(request) = self.key_requested.get(&id) else {
            return Ok(());
        };
        if request.cancelled.load(Ordering::Relaxed)
            || !(0..24).contains(&key)
            || !self.track(id).is_some_and(|t| request.unchanged(t))
            || !request
                .timing
                .source
                .get()
                .is_some_and(|stamp| audio_identity(&request.path) == Some(*stamp))
        {
            return Ok(());
        }
        // Check the database again under the same write reservation as the update.
        // No waveform, cue, gain, analysis status or other track column is written.
        let busy = analysis_save::ScopedBusy::new(&self.db.conn)?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if self.db.grid_checked(id)?.as_ref() != request.timing.grid.as_deref() {
            return Ok(());
        }
        let changed = tx.execute(
            "UPDATE tracks SET key=?2, key_manual=0, key_text=''
             WHERE id=?1 AND path=?3 AND COALESCE(grid_locked,0)=0 AND key=?4
             AND COALESCE(key_manual,0)=?5 AND COALESCE(key_text,'')=?6 AND bpm=?7",
            rusqlite::params![
                id,
                key,
                request.path,
                request.key,
                request.manual,
                request.text,
                request.timing.bpm
            ],
        )?;
        tx.commit()?;
        drop(busy);
        if changed == 1 {
            if let Some(t) = self.track_mut(id) {
                t.set_key(key);
                t.key_manual = false;
            }
            self.list_dirty = true;
        }
        Ok(())
    }

    pub fn poll_key_job(&mut self) {
        // The writer's completion wakes the UI. Keep the original request
        // for the same file, timing and manual-key checks on resumption.
        if self.library_write_pause.is_some() {
            return;
        }
        let Some((rx, n, done)) = &mut self.key_job else {
            return;
        };
        let mut results = vec![];
        let disconnected = loop {
            // Avoid draining an unbounded backlog of metadata checks in one UI frame.
            if results.len() == 4 {
                self.ctx.request_repaint();
                break false;
            }
            match rx.try_recv() {
                Ok(r) => {
                    results.push(r);
                    *done += 1;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break false,
                Err(crossbeam_channel::TryRecvError::Disconnected) => break true,
            }
        };
        let completed = *done;
        let total = *n;
        for (id, key) in results {
            if let Err(e) = self.save_requested_key(id, key) {
                self.toast_err(format!("Could not save key for track {id}: {e}"));
            }
            self.key_requested.remove(&id);
        }
        if completed >= total || disconnected {
            self.key_job = None;
            self.key_requested.retain(|_, r| !r.stems);
            if completed < total {
                self.toast_err(format!("Key analysis stopped after {completed} of {total} tracks. Completed results were kept."));
            } else {
                self.toast(format!("Key analysis finished for {total} track(s)."));
            }
        }
    }
}

fn drum_free_key(path: &str, timing: &KeyTiming, stopped: &dyn Fn() -> bool) -> Option<i32> {
    timing.begin(path).ok()?;
    let d = crate::audio::decode_for_analysis(path, analysis_memory_budget(), stopped).ok()?;
    let mono = crate::stems::mono_44k(&d.samples, d.sr);
    let detect = |samples: &[f32]| match crate::analysis::saved_timing(timing.saved()) {
        Some((g, bpm)) => crate::key::detect_key_mono_with_grid(samples, 44100.0, bpm, Some(g)),
        None => crate::key::detect_key(samples, 44100.0),
    };
    if stopped() {
        return None;
    }
    if !crate::stems::gpu_active() {
        return Some(detect(&mono));
    }
    let drums = match crate::stems::separate_one(0, &d.samples, d.sr, &mut |_| !stopped()) {
        Ok(drums) => drums,
        Err(_) if !stopped() && crate::stems::backend_hold().is_some() => {
            return Some(detect(&mono))
        }
        Err(_) => return None,
    };
    if stopped() {
        return None;
    }
    let harmonic: Vec<f32> = mono.iter().zip(&drums).map(|(m, dr)| m - dr).collect();
    Some(detect(&harmonic))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::hot_cue_persistence_tests::isolated;
    use crate::model::BeatGrid;
    use std::time::{Duration, Instant};

    fn fixture(dir: &std::path::Path) -> anyhow::Result<(App, i64, BeatGrid)> {
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let path = dir.join("key-only.wav");
        let audio: Vec<_> = (0..88_200)
            .flat_map(|i| {
                let v = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 44_100.0).sin();
                [v, v]
            })
            .collect();
        crate::demo::write_wav(&path, 44_100, &audio)?;
        let id = app.db.insert_track(&Track {
            path: path.to_string_lossy().into_owned(),
            key: 3,
            key_manual: true,
            key_text: "4A".into(),
            bpm: 129.2,
            gain_db: -4.25,
            duration: 2.0,
            sample_rate: 44_100,
            ..Default::default()
        })?;
        let grid = BeatGrid::constant(0.125, 128.0, 2);
        app.db.save_grid(id, &grid)?;
        app.reload_tracks();
        Ok((app, id, grid))
    }

    #[test]
    fn finished_stem_keys_wait_for_writer_and_recheck_the_manual_key() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::finished_stem_keys_wait_for_writer_and_recheck_the_manual_key"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                let peer = rusqlite::Connection::open(dir.join("library.db"))?;
                for changed in [false, true] {
                    let t = app.track(id).unwrap();
                    let request = Request::capture(&app, t, true)?;
                    request.timing.begin(&t.path)?;
                    app.key_requested.insert(id, request);
                    let (tx, rx) = crossbeam_channel::bounded(1);
                    tx.send((id, 8)).unwrap();
                    drop(tx);
                    app.key_job = Some((rx, 1, 0));
                    peer.execute_batch("BEGIN IMMEDIATE")?;
                    app.set_library_writer(true, Instant::now())?;
                    app.poll_key_job();
                    assert_eq!(app.analysis_progress(), Some((0, 1)));
                    assert!(app.key_requested.contains_key(&id));
                    if changed {
                        peer.execute("UPDATE tracks SET key=19, key_manual=1 WHERE id=?1", [id])?;
                    }
                    peer.execute_batch("COMMIT")?;
                    app.set_library_writer(false, Instant::now())?;
                    app.poll_key_job();
                    assert!(app.key_job.is_none());
                    let saved = app.db.track(id).unwrap();
                    assert_eq!(saved.key, if changed { 19 } else { 8 });
                    assert_eq!(saved.key_manual, changed);
                }
                Ok(())
            },
        )
    }

    #[test]
    fn key_only_keeps_saved_timing_without_creating_analysis_data() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::key_only_keeps_saved_timing_without_creating_analysis_data"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                app.prefs.analyze_key = false;
                app.prefs.vocal_analysis = true;
                app.queue_keys(&[id, id], false);
                assert_eq!(app.analysis_total, 1);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                let deadline = Instant::now() + Duration::from_secs(15);
                while app.analysis_total > 0 {
                    app.poll_analysis(None);
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(app.key_requested.is_empty());
                let t = app.db.track(id).unwrap();
                assert!((0..24).contains(&t.key) && !t.key_manual && t.key_text.is_empty());
                assert_eq!(app.track(id).unwrap().key, t.key);
                assert_eq!((t.analyzed, t.bpm, t.gain_db), (0, 129.2, -4.25));
                assert_eq!(app.db.grid(id), Some(grid));
                assert!(!app.db.has_wave(id)? && !app.previews.contains_key(&id));
                assert!(app.db.peak(id).is_none() && app.db.vocal(id).is_none());
                assert!(app.db.cues(id)?.is_empty());
                Ok(())
            },
        )
    }

    #[test]
    fn late_key_results_respect_new_locks_edits_and_replaced_audio() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::late_key_results_respect_new_locks_edits_and_replaced_audio"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                let initial = app.track(id).unwrap().clone();
                app.track_mut(id).unwrap().grid_locked = true;
                app.queue_keys(&[id], false);
                assert!(app.key_requested.is_empty());
                app.track_mut(id).unwrap().grid_locked = false;
                let request = Request::capture(&app, &initial, true)?;
                request.timing.begin(&initial.path)?;
                app.key_requested.insert(id, request);
                for edit in [
                    "key", "manual", "spelling", "tempo", "missing", "locked", "path",
                ] {
                    let t = app.track_mut(id).unwrap();
                    match edit {
                        "key" => t.key = 11,
                        "manual" => t.key_manual = false,
                        "spelling" => t.key_text = "Fm".into(),
                        "tempo" => t.bpm += 1.0,
                        "missing" => t.missing = true,
                        "locked" => t.grid_locked = true,
                        _ => t.path.push_str(".moved"),
                    }
                    app.save_requested_key(id, 6)?;
                    assert_eq!(app.db.track(id).unwrap().key, initial.key, "{edit}");
                    *app.track_mut(id).unwrap() = initial.clone();
                }
                // A second writer may have changed the database without a UI reload.
                app.db
                    .conn
                    .execute("UPDATE tracks SET grid_locked=1 WHERE id=?1", [id])?;
                app.save_requested_key(id, 6)?;
                assert_eq!(app.db.track(id).unwrap().key, initial.key);
                app.db
                    .conn
                    .execute("UPDATE tracks SET grid_locked=0, key=17 WHERE id=?1", [id])?;
                app.save_requested_key(id, 6)?;
                assert_eq!(app.db.track(id).unwrap().key, 17);
                app.db
                    .conn
                    .execute("UPDATE tracks SET key=3 WHERE id=?1", [id])?;
                app.db
                    .save_grid(id, &BeatGrid::constant(0.1251, 128.0, 2))?;
                app.save_requested_key(id, 6)?;
                assert_eq!(app.db.track(id).unwrap().key, initial.key);
                app.db.save_grid(id, &grid)?;
                app.pool.stop();
                app.save_requested_key(id, 6)?;
                assert_eq!(app.db.track(id).unwrap().key, initial.key);
                let request = Request::capture(&app, &initial, true)?;
                request.timing.begin(&initial.path)?;
                app.key_requested.insert(id, request);
                std::fs::write(&initial.path, b"replaced")?;
                let (tx, rx) = crossbeam_channel::bounded(1);
                tx.send((id, 6))?;
                app.key_job = Some((rx, 1, 0));
                assert_eq!(app.analysis_progress(), Some((0, 1)));
                app.poll_key_job();
                assert_eq!(app.analysis_progress(), None);
                assert!(app.key_requested.is_empty());
                assert_eq!(app.db.track(id).unwrap().key, initial.key);
                assert_eq!(app.track(id).unwrap().key, initial.key);
                Ok(())
            },
        )
    }
}
