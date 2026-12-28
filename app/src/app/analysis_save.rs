//! Admission and retry clocks for completed analysis. Full-track saves go to analysis_writer.

use crate::jobs::{AnalysisOutcome, PreparedAnalysis};
use std::time::{Duration, Instant};

pub(super) const RETRY_INTERVAL: Duration = Duration::from_millis(25);
const RETRY_WINDOW: Duration = Duration::from_millis(750);

// A review can spend seconds backing up or committing. Its completion
// already wakes the UI. Pause retry clocks only for workers we own and can
// observe, never for an arbitrary SQLite writer or a suspended repaint.
impl super::App {
    pub(crate) fn refresh_library_writer(&mut self) {
        let active = crate::collection_cleanup::ui::applying(self)
            || self.rb_job.is_some()
            || self
                .dialogs
                .ext
                .backup_job
                .as_ref()
                .is_some_and(|job| job.restore)
            || self
                .dialogs
                .library_sync_review
                .as_ref()
                .is_some_and(crate::ui_sync::Review::writing);
        if active != self.library_write_pause.is_some() {
            if let Err(error) = self.set_library_writer(active, Instant::now()) {
                self.toast_err(format!(
                    "Could not adjust the library lock timeout. {error}"
                ));
            }
        }
    }

    pub(super) fn set_library_writer(
        &mut self,
        active: bool,
        now: Instant,
    ) -> rusqlite::Result<()> {
        match (active, self.library_write_pause) {
            (true, None) => {
                let ms: u32 = self
                    .db
                    .conn
                    .query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
                self.db.conn.busy_timeout(Duration::ZERO)?;
                if let Some(pending) = self.pending_analysis_save.as_mut() {
                    pending.wait_for_cues(false, now);
                }
                self.library_write_pause = Some((now, Duration::from_millis(ms.into())));
            }
            (false, Some((start, timeout))) => {
                self.library_write_pause = None;
                let elapsed = now.saturating_duration_since(start);
                self.resume_library_edits(now, elapsed);
                if let Some(pending) = self.pending_analysis_save.as_mut() {
                    pending.next_attempt = now;
                    // Preserve only the remaining budget. Already expired
                    // results must still fail even after a maintenance cycle.
                    if let Some(deadline) = &mut pending.deadline {
                        *deadline += elapsed;
                    }
                }
                if let Some((_, deadline)) = self.prefs_retry.get() {
                    self.prefs_retry.set(Some((now, deadline + elapsed)));
                }
                self.ctx.request_repaint();
                self.db.conn.busy_timeout(timeout)?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Origin {
    Queued,
    Direct,
    /// File size and modification time checked before acquiring the library writer.
    Usb((i64, i64)),
}

/// The USB worker fills gaps in the library. A second connection may have
/// changed a key or tempo without changing the audio file or the lock.
pub(super) fn usb_target_current(
    tx: &rusqlite::Transaction<'_>,
    track: &crate::model::Track,
) -> rusqlite::Result<bool> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM tracks WHERE id=?1 AND path=?2 AND COALESCE(grid_locked,0)=0
            AND key=?3 AND COALESCE(key_manual,0)=?4 AND COALESCE(key_text,'')=?5
            AND bpm=?6 AND analyzed=?7)",
        rusqlite::params![
            track.id,
            track.path,
            track.key,
            track.key_manual,
            track.key_text,
            track.bpm,
            track.analyzed
        ],
        |row| row.get(0),
    )
}

pub(super) struct Pending {
    pub id: i64,
    pub result: Option<Result<PreparedAnalysis, String>>,
    pub next_attempt: Instant,
    pub(super) in_flight: Option<super::analysis_writer::InFlight>,
    #[cfg(test)]
    pub(super) gate: Option<super::analysis_writer::Gate>,
    deadline: Option<Instant>,
    waiting_since: Option<Instant>,
}

impl Pending {
    pub(super) fn new((id, result): AnalysisOutcome) -> Self {
        Self {
            id,
            result: Some(result),
            next_attempt: Instant::now(),
            deadline: None,
            waiting_since: None,
            in_flight: None,
            #[cfg(test)]
            gate: None,
        }
    }

    // A manual edit queued before this completion takes precedence over
    // automatically generated cues. Its wait is not another SQLite attempt.
    pub(super) fn wait_for_cues(&mut self, waiting: bool, now: Instant) {
        if waiting {
            self.waiting_since.get_or_insert(now);
        } else if let Some(start) = self.waiting_since.take() {
            if let Some(deadline) = &mut self.deadline {
                *deadline += now.saturating_duration_since(start);
            }
        }
    }

    pub(super) fn schedule_retry(&mut self, now: Instant) -> bool {
        let deadline = *self.deadline.get_or_insert_with(|| now + RETRY_WINDOW);
        self.next_attempt = now + RETRY_INTERVAL;
        self.next_attempt <= deadline
    }

    pub(super) fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now > deadline)
    }
}

pub(super) fn is_busy(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(code, _))
            if code.code == rusqlite::ErrorCode::DatabaseBusy)
}

pub(super) struct ScopedBusy<'a> {
    conn: &'a rusqlite::Connection,
    previous: Duration,
}

impl<'a> ScopedBusy<'a> {
    pub(super) fn new(conn: &'a rusqlite::Connection) -> rusqlite::Result<Self> {
        let old: u32 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        conn.busy_timeout(Duration::ZERO)?;
        Ok(Self {
            conn,
            previous: Duration::from_millis(old.into()),
        })
    }
}

impl Drop for ScopedBusy<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.conn.busy_timeout(self.previous) {
            eprintln!("Could not restore library busy timeout after analysis: {error}");
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::analysis::AnalysisResult;
    use crate::app::{hot_cue_persistence_tests::isolated, App};
    use crate::db::Db;
    use crate::model::{BeatGrid, Cue, CueKind, Track, Waveform};
    use rusqlite::Connection;
    use std::path::Path;

    fn fixture(dir: &Path) -> anyhow::Result<(App, i64, BeatGrid)> {
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let path = dir.join("test.wav");
        std::fs::write(&path, [])?;
        let id = app.db.insert_track(&Track {
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        })?;
        let grid = BeatGrid::constant(0.125, 118.0, 1);
        app.db.save_grid(id, &grid)?;
        app.reload_all();
        queue_fixture(&mut app, id, &grid);
        Ok((app, id, grid))
    }

    pub(in crate::app) fn queue_fixture(app: &mut App, id: i64, grid: &BeatGrid) {
        app.analysis_total = 1;
        app.analysis_previous_status.insert(id, 0);
        let track = app.track_mut(id).unwrap();
        track.analyzed = 3;
        let path = track.path.clone();
        let identity = crate::analysis::audio_identity(&path);
        app.grid_requested.insert(id, Some(grid.clone()));
        let prepared = PreparedAnalysis::new(measured_analysis()).with_source(
            path,
            identity,
            std::sync::Arc::default(),
            0,
        );
        app.pending_analysis_save = Some(Pending::new((id, Ok(prepared))));
    }

    fn measured_analysis() -> AnalysisResult {
        AnalysisResult {
            duration: 8.0,
            raw_samples: 352_800,
            sample_rate: 44_100,
            bpm: 126.0,
            grid: Some(BeatGrid::constant(0.375, 126.0, 1)),
            key: -1,
            wave: Waveform {
                frames: vec![[173; 8]; 1_200],
            },
            gain_db: 0.0,
            peak: 0.5,
            vocal: None,
        }
    }

    // Advance exactly one attempt, including its reply, without sleeping
    // through an automatic retry. A busy result must still be visible.
    fn attempt(app: &mut App) {
        let limit = Instant::now() + Duration::from_secs(10);
        app.poll_analysis(None);
        while app.analysis_saving() {
            assert!(
                Instant::now() < limit,
                "analysis writer did not acknowledge"
            );
            std::thread::sleep(Duration::from_millis(1));
            app.poll_analysis(None);
        }
    }

    fn timeout(c: &Connection) -> rusqlite::Result<u32> {
        c.query_row("PRAGMA busy_timeout", [], |r| r.get(0))
    }

    #[test]
    fn usb_analysis_does_not_overwrite_edits_from_another_writer() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::usb_analysis_does_not_overwrite_edits_from_another_writer"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                let path = dir.join("export.wav");
                crate::demo::write_wav(&path, 44_100, &vec![0.1; 44_100 * 2])?;
                let path = path.to_string_lossy().into_owned();
                let identity = crate::analysis::audio_identity(&path);
                let id = app.db.insert_track(&Track {
                    path: path.clone(),
                    key: -1,
                    ..Default::default()
                })?;
                assert!(app.reload_all());
                app.prefs.keep_tag_key = false;
                app.db.conn.busy_timeout(Duration::from_secs(5))?;
                let writer = Connection::open(dir.join("library.db"))?;
                let (tx, rx) = crossbeam_channel::unbounded();
                app.export_job = Some(crate::jobs::ExportJob {
                    rx,
                    cancel: Default::default(),
                    last: Default::default(),
                });
                let submit = || {
                    let result = AnalysisResult {
                        duration: 1.0,
                        raw_samples: 44_100,
                        sample_rate: 44_100,
                        bpm: 126.0,
                        grid: Some(BeatGrid::constant(0.125, 126.0, 1)),
                        key: 7,
                        wave: Waveform {
                            frames: vec![[173; 8]; 150],
                        },
                        gain_db: 0.0,
                        peak: 0.5,
                        vocal: None,
                    };
                    let event = crate::export::usb::Progress::Analyzed(
                        id,
                        path.clone(),
                        identity,
                        Box::new(Ok(result)),
                    );
                    assert!(tx.send(event).is_ok());
                };
                // One delivery while the other writer holds the reservation, then a
                // late delivery after its edit is durable but absent from our UI.
                writer.execute_batch("BEGIN IMMEDIATE")?;
                writer.execute(
                    "UPDATE tracks SET key=11,key_manual=1,key_text='12A' WHERE id=?1",
                    [id],
                )?;
                submit();
                let started = Instant::now();
                app.poll_export();
                assert!(started.elapsed() < Duration::from_secs(2));
                assert_eq!(timeout(&app.db.conn)?, 5000);
                writer.execute_batch("COMMIT")?;
                submit();
                app.poll_export();
                let edited = app.db.track(id).unwrap();
                assert_eq!(
                    (edited.key, edited.key_manual, edited.key_text.as_str()),
                    (11, true, "12A")
                );
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert!(!app.db.has_wave(id)?);

                for (key, manual, text, bpm) in [
                    (11, false, "", 0.0),
                    (-1, true, "", 0.0),
                    (-1, false, "custom", 0.0),
                    (-1, false, "", 103.0),
                ] {
                    submit();
                    writer.execute(
                        "UPDATE tracks SET key=?2,key_manual=?3,key_text=?4,bpm=?5 WHERE id=?1",
                        rusqlite::params![id, key, manual, text, bpm],
                    )?;
                    app.poll_export();
                    let saved = app.db.track(id).unwrap();
                    assert_eq!(
                        (
                            saved.key,
                            saved.key_manual,
                            saved.key_text.as_str(),
                            saved.bpm
                        ),
                        (key, manual, text, bpm)
                    );
                    assert!(!app.db.has_wave(id)?);
                    assert!(app.db.conn.is_autocommit());
                }

                // A tag already visible in both copies survives the first analysis.
                app.set_library_writer(true, Instant::now())?;
                submit();
                app.poll_export();
                assert_eq!(
                    tx.len(),
                    1,
                    "retain the USB result until maintenance completes"
                );
                app.set_library_writer(false, Instant::now())?;
                writer.execute(
                    "UPDATE tracks SET key=19,key_text='1d',bpm=0 WHERE id=?1",
                    [id],
                )?;
                assert!(app.reload_all());
                app.poll_export();
                assert!(app.db.has_wave(id)?);
                let current = app.db.track(id).unwrap();
                assert_eq!(
                    (current.key, current.key_text.as_str(), current.analyzed),
                    (19, "1d", 1)
                );
                assert_eq!(app.track(id).unwrap().key, 19);
                Ok(())
            },
        )
    }

    #[test]
    fn competing_writer_delays_analysis_without_dropping_newer_grid_or_cue() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::competing_writer_delays_analysis_without_dropping_newer_grid_or_cue"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                app.db.conn.busy_timeout(Duration::from_secs(5))?;
                let peer = Db {
                    conn: Connection::open(dir.join("library.db"))?,
                };
                peer.conn.execute_batch("CREATE TABLE analysis_saves (id INTEGER); CREATE TRIGGER count_analysis_saves AFTER INSERT ON wave_owners BEGIN INSERT INTO analysis_saves VALUES(new.track_id); END; BEGIN IMMEDIATE")?;
                let edited = BeatGrid::constant(0.75, 119.0, 3);
                peer.save_grid(id, &edited)?;
                peer.save_cue(&Cue {
                    id: 0,
                    track_id: id,
                    kind: CueKind::Hot,
                    slot: 2,
                    start: 1.3,
                    end: None,
                    color: 0,
                    comment: "Edited while waiting".into(),
                    active_loop: false,
                })?;

                let started = Instant::now();
                attempt(&mut app);
                eprintln!(
                    "analysis admission with competing writer held: {:?}",
                    started.elapsed()
                );
                // This only guards against the former five-second wait; not a benchmark.
                assert!(started.elapsed() < Duration::from_secs(2));
                assert_eq!(timeout(&app.db.conn)?, 5000);
                assert!(app.db.conn.is_autocommit());
                assert!(!app.db.has_wave(id)?);
                assert_eq!(app.analysis_done, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 3);
                assert!(app.grid_requested.contains_key(&id));

                peer.conn.execute_batch("COMMIT")?;
                app.pending_analysis_save.as_mut().unwrap().next_attempt = Instant::now();
                attempt(&mut app);
                attempt(&mut app);

                assert_eq!(timeout(&app.db.conn)?, 5000);
                assert_eq!(app.analysis_total, 0);
                assert!(app.pending_analysis_save.is_none());
                assert_eq!(app.db.track(id).unwrap().analyzed, 1);
                assert_eq!(app.track(id).unwrap().analyzed, 1);
                assert_eq!(app.db.grid(id), Some(edited));
                let cues = app.db.cues(id)?;
                assert_eq!(
                    cues.iter().find(|cue| cue.slot == 2).unwrap().comment,
                    "Edited while waiting"
                );
                assert_eq!(app.db.wave(id).unwrap().frames.len(), 1200);
                assert_eq!(app.previews[&id].len(), 400 * 8);
                assert_eq!(
                    peer.conn
                        .query_row("SELECT count(*) FROM analysis_saves", [], |r| r
                            .get::<_, u32>(0))?,
                    1
                );
                Ok(())
            },
        )
    }

    #[test]
    fn a_phase_or_bar_only_edit_survives_analysis_and_reopening() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::a_phase_or_bar_only_edit_survives_analysis_and_reopening"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                let path = dir.join("library.db");
                let peer = Db {
                    conn: Connection::open(&path)?,
                };
                for downbeat in [1, 3] {
                    let edited = BeatGrid::constant(0.375, 118.0, downbeat);
                    // The queued estimate sees the old anchors. Neither the track
                    // path nor the tempo changes when the DJ corrects the bar.
                    peer.save_grid(id, &edited)?;
                    attempt(&mut app);
                    assert!(app.pending_analysis_save.is_none());
                    let reopened = Db {
                        conn: Connection::open(&path)?,
                    };
                    assert_eq!(reopened.grid(id).as_ref(), Some(&edited));
                    if downbeat == 1 {
                        queue_fixture(&mut app, id, &edited);
                    }
                }
                Ok(())
            },
        )
    }

    #[test]
    fn competing_writer_can_lock_existing_analysis_while_a_save_waits() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::competing_writer_can_lock_existing_analysis_while_a_save_waits"
            ),
            |dir| {
                let (mut app, id, old_grid) = fixture(dir)?;
                let old_wave = Waveform {
                    frames: vec![[17; 8]; 240],
                };
                app.db.save_wave(id, &old_wave, &vec![17; 3200])?;
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                writer.execute("UPDATE tracks SET grid_locked=1 WHERE id=?1", [id])?;
                attempt(&mut app);
                assert!(app.analysis_save_waiting());
                writer.execute_batch("COMMIT")?;
                app.pending_analysis_save.as_mut().unwrap().next_attempt = Instant::now();
                attempt(&mut app);
                assert!(!app.analysis_save_waiting());
                assert_eq!(app.db.wave(id).unwrap().frames, old_wave.frames);
                assert_eq!(app.db.grid(id), Some(old_grid));
                assert!(app.track(id).unwrap().grid_locked);
                assert_eq!(app.analysis_total, 0);
                Ok(())
            },
        )
    }

    #[test]
    fn expired_analysis_save_and_sql_error_are_visible_and_leave_no_partial_write(
    ) -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::expired_analysis_save_and_sql_error_are_visible_and_leave_no_partial_write"
            ),
            |dir| {
                let (mut app, id, old_grid) = fixture(dir)?;
                app.db.conn.busy_timeout(Duration::from_millis(1234))?;
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                app.pending_analysis_save.as_mut().unwrap().deadline = Some(Instant::now());
                attempt(&mut app);
                assert!(!app.db.has_wave(id)?);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert_eq!(timeout(&app.db.conn)?, 1234);
                assert!(app.toasts.last().is_some_and(
                    |toast| toast.error && toast.text.contains("Could not save analysis")
                ));
                writer.execute_batch("ROLLBACK")?;

                // Fail after earlier writes in the transaction have already executed.
                app.db.conn.execute_batch("CREATE TRIGGER reject_analysis BEFORE UPDATE OF analyzed ON tracks BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END")?;
                queue_fixture(&mut app, id, &old_grid);
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert_eq!(app.db.track(id).unwrap().analyzed, 0);
                assert_eq!(app.db.grid(id), Some(old_grid));
                assert!(!app.db.has_wave(id)?);
                assert!(app.db.conn.is_autocommit());
                assert_eq!(timeout(&app.db.conn)?, 1234);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|toast| toast.error && toast.text.contains("synthetic failure")));
                Ok(())
            },
        )
    }

    #[test]
    fn a_relink_behind_the_busy_writer_never_saves_a_stale_result() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::a_relink_behind_the_busy_writer_never_saves_a_stale_result"
            ),
            |dir| {
                let (mut app, id, old_grid) = fixture(dir)?;
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                let changed = dir.join("relinked.wav").to_string_lossy().into_owned();
                writer.execute(
                    "UPDATE tracks SET path=?2 WHERE id=?1",
                    rusqlite::params![id, changed],
                )?;
                attempt(&mut app);
                assert!(app.pending_analysis_save.is_some());
                writer.execute_batch("COMMIT")?;
                app.pending_analysis_save.as_mut().unwrap().next_attempt = Instant::now();
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert_eq!(app.db.track(id).unwrap().path, changed);
                assert_eq!(app.db.grid(id), Some(old_grid));
                assert!(!app.db.has_wave(id)?);
                Ok(())
            },
        )
    }

    #[test]
    fn stop_discards_a_real_worker_result_waiting_for_the_library() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::stop_discards_a_real_worker_result_waiting_for_the_library"
            ),
            |dir| {
                let mut app = App::open_library(
                    &Default::default(),
                    None,
                    crate::DeckOptions {
                        disable_play: true,
                        disable_load: true,
                    },
                );
                let path = dir.join("worker.wav");
                crate::demo::write_wav(&path, 44_100, &vec![0.1; 44_100 * 2])?;
                let id = app.db.insert_track(&Track {
                    path: path.to_string_lossy().into_owned(),
                    duration: 1.0,
                    sample_rate: 44_100,
                    ..Default::default()
                })?;
                app.reload_all();
                app.prefs.analyze_grid = false;
                app.prefs.analyze_key = false;
                app.prefs.vocal_analysis = false;
                app.prefs.phrase_analysis = false;
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                app.analyze(&[id], false);
                let deadline = Instant::now() + Duration::from_secs(10);
                while app.pending_analysis_save.is_none() {
                    assert!(
                        Instant::now() < deadline,
                        "worker result did not reach save admission"
                    );
                    attempt(&mut app);
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(app
                    .pending_analysis_save
                    .as_ref()
                    .unwrap()
                    .result
                    .as_ref()
                    .unwrap()
                    .is_ok());
                app.set_library_writer(true, Instant::now())?;
                app.pool.stop();
                attempt(&mut app);
                assert!(app.pending_analysis_save.is_none());
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert!(!app.db.has_wave(id)?);
                assert!(app
                    .toasts
                    .iter()
                    .all(|toast| !toast.error || !toast.text.contains("Could not save analysis")));
                writer.execute_batch("ROLLBACK")?;
                app.set_library_writer(false, Instant::now())?;
                attempt(&mut app);
                assert!(!app.db.has_wave(id)?);
                Ok(())
            },
        )
    }

    #[test]
    fn a_restored_row_with_the_same_id_and_path_does_not_get_pending_analysis() -> anyhow::Result<()>
    {
        isolated(
            concat!(
                module_path!(),
                "::a_restored_row_with_the_same_id_and_path_does_not_get_pending_analysis"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                let original_path = app.db.track(id).unwrap().path;
                // The restore hook must invalidate results even if path/ID did not change.
                app.db
                    .conn
                    .execute("UPDATE tracks SET title='Restored row' WHERE id=?1", [id])?;
                app.invalidate_analysis_after_library_restore();
                app.reload_all();
                attempt(&mut app);
                assert_eq!(app.track(id).unwrap().path, original_path);
                assert_eq!(app.track(id).unwrap().title, "Restored row");
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert!(app.pending_analysis_save.is_none());
                assert_eq!(app.analysis_total, 0);
                assert!(!app.db.has_wave(id)?);
                Ok(())
            },
        )
    }

    #[test]
    fn preferences_retry_the_latest_values_and_cancel_on_library_replacement() -> anyhow::Result<()>
    {
        isolated(
            concat!(
                module_path!(),
                "::preferences_retry_the_latest_values_and_cancel_on_library_replacement"
            ),
            |dir| {
                let (mut app, _, _) = fixture(dir)?;
                let writer = Connection::open(dir.join("library.db"))?;
                let original = app.db.setting_checked("prefs")?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                app.prefs.key_alnum = false;
                app.save_prefs();
                let (_, deadline) = app.prefs_retry.get().expect("busy save is pending");
                app.prefs.key_alnum = true;
                app.save_prefs();
                assert_eq!(app.prefs_retry.get().unwrap().1, deadline);
                assert_eq!(app.db.setting_checked("prefs")?, original);
                assert_eq!(timeout(&app.db.conn)?, 0);
                writer.execute_batch("ROLLBACK")?;
                app.retry_preferences(deadline);
                assert!(app.prefs_retry.get().is_none());
                let saved: crate::app::Prefs =
                    serde_json::from_str(&app.db.setting_checked("prefs")?.unwrap())?;
                assert!(saved.key_alnum);

                writer.execute_batch("BEGIN IMMEDIATE")?;
                app.prefs.key_alnum = false;
                app.save_prefs();
                assert!(app.prefs_retry.get().is_some());
                writer.execute_batch("ROLLBACK")?;
                app.invalidate_analysis_after_library_restore();
                assert!(app.prefs_retry.get().is_none());
                Ok(())
            },
        )
    }

    #[test]
    fn late_repaint_does_not_commit_an_expired_result_after_the_writer_leaves() -> anyhow::Result<()>
    {
        isolated(
            concat!(
                module_path!(),
                "::late_repaint_does_not_commit_an_expired_result_after_the_writer_leaves"
            ),
            |dir| {
                let (mut app, id, old_grid) = fixture(dir)?;
                assert_eq!(timeout(&app.db.conn)?, 0);
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch("BEGIN IMMEDIATE")?;
                attempt(&mut app);
                assert!(app.analysis_save_waiting());
                assert_eq!(timeout(&app.db.conn)?, 0);
                writer.execute_batch("ROLLBACK")?;
                let pending = app.pending_analysis_save.as_mut().unwrap();
                pending.next_attempt = Instant::now();
                pending.deadline = Some(Instant::now() - RETRY_INTERVAL);
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert!(!app.db.has_wave(id)?);
                assert_eq!(app.db.grid(id), Some(old_grid));
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("deadline")));
                Ok(())
            },
        )
    }

    #[test]
    fn known_library_writer_pauses_retries_and_commits_once_after_release() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::known_library_writer_pauses_retries_and_commits_once_after_release"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                let writer = Connection::open(dir.join("library.db"))?;
                writer.execute_batch(
                    "WITH RECURSIVE rows(i) AS (
                    SELECT 1 UNION ALL SELECT i+1 FROM rows WHERE i<30000
                 ) INSERT INTO tracks(path) SELECT 'fixture-' || i FROM rows;
                 CREATE TABLE saved (id INTEGER);
                 CREATE TRIGGER count_waves AFTER INSERT ON wave_owners
                     BEGIN INSERT INTO saved VALUES(new.track_id); END;
                 BEGIN IMMEDIATE; UPDATE tracks SET rating=3 WHERE path LIKE 'fixture-%';",
                )?;
                let before = timeout(&app.db.conn)?;
                // Model eight seconds of backup and write-back without sleeping.
                let now = Instant::now();
                let start = now - Duration::from_secs(8);
                let pending = app.pending_analysis_save.as_mut().unwrap();
                assert!(pending.schedule_retry(start - Duration::from_millis(100)));
                let budget = pending.deadline.unwrap() - start;
                app.set_library_writer(true, start)?;
                app.set_library_writer(true, now)?;
                assert_eq!(timeout(&app.db.conn)?, 0);
                let original = app.db.setting_checked("prefs")?;
                app.prefs.key_alnum = false;
                app.save_prefs();
                app.prefs.key_alnum = true;
                app.save_prefs();
                let mut slowest = Duration::ZERO;
                for _ in 0..120 {
                    let frame = Instant::now();
                    app.poll_analysis(None);
                    app.poll_preferences();
                    slowest = slowest.max(frame.elapsed());
                }
                eprintln!("30k tracks, 120 polls with a reserved writer, slowest {slowest:?}");
                if let Some(dir) = std::env::var_os("RECORDBOX_LIBRARY_REPORT_DIR") {
                    let dir = std::path::PathBuf::from(dir);
                    std::fs::create_dir_all(&dir)?;
                    let report = serde_json::json!({
                        "additional_tracks": 30_000, "polls": 120, "longest_poll_us": slowest.as_micros(),
                        "measured": ["poll_analysis", "poll_preferences"], "includes_ui_render": false,
                    });
                    std::fs::write(
                        dir.join("writer-pause.json"),
                        serde_json::to_vec_pretty(&report)?,
                    )?;
                }
                assert!(slowest < Duration::from_millis(50));
                assert_eq!(app.db.setting_checked("prefs")?, original);
                assert!(app.db.conn.is_autocommit());
                assert!(app.analysis_save_waiting());
                assert_eq!(app.analysis_done, 0);
                assert!(!app.db.has_wave(id)?);
                writer.execute_batch("COMMIT")?;
                let resume = Instant::now();
                app.set_library_writer(false, resume)?;
                assert_eq!(timeout(&app.db.conn)?, before);
                assert_eq!(
                    app.pending_analysis_save.as_ref().unwrap().deadline,
                    Some(resume + budget)
                );
                app.poll_preferences();
                attempt(&mut app);
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert!(!app.analysis_save_waiting());
                assert!(app.analysis_failures.is_none());
                let saved: Vec<i64> = writer
                    .prepare("SELECT id FROM saved")?
                    .query_map([], |row| row.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<_>>()?;
                assert_eq!(saved, vec![id]);
                let prefs: crate::app::Prefs =
                    serde_json::from_str(&app.db.setting_checked("prefs")?.unwrap())?;
                assert!(prefs.key_alnum);
                assert!(app.db.has_wave(id)?);
                Ok(())
            },
        )
    }

    #[test]
    fn library_writer_cannot_revive_expired_analysis_or_replaced_preferences() -> anyhow::Result<()>
    {
        isolated(
            concat!(
                module_path!(),
                "::library_writer_cannot_revive_expired_analysis_or_replaced_preferences"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                let start = Instant::now() - Duration::from_secs(8);
                app.pending_analysis_save.as_mut().unwrap().deadline = Some(start - RETRY_INTERVAL);
                app.set_library_writer(true, start)?;
                app.set_library_writer(false, Instant::now())?;
                attempt(&mut app);
                assert!(!app.db.has_wave(id)?);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("deadline")));
                queue_fixture(&mut app, id, &grid);
                app.set_library_writer(true, Instant::now())?;
                app.save_prefs();
                app.invalidate_analysis_after_library_restore();
                app.set_library_writer(false, Instant::now())?;
                attempt(&mut app);
                assert!(app.prefs_retry.get().is_none());
                assert!(!app.analysis_save_waiting());
                assert!(!app.db.has_wave(id)?);
                Ok(())
            },
        )
    }

    #[test]
    fn held_commit_keeps_frames_live_and_publishes_only_after_acknowledgement() -> anyhow::Result<()>
    {
        isolated(
            concat!(
                module_path!(),
                "::held_commit_keeps_frames_live_and_publishes_only_after_acknowledgement"
            ),
            |dir| {
                let (mut app, id, _) = fixture(dir)?;
                let (reached, ready) = crossbeam_channel::bounded(1);
                let (resume, release) = crossbeam_channel::bounded(1);
                app.pending_analysis_save.as_mut().unwrap().gate =
                    Some(super::super::analysis_writer::Gate { reached, release });
                app.deck.track = Some(id);
                app.poll_analysis(None);
                ready.recv_timeout(Duration::from_secs(10))?;
                assert_eq!(
                    crate::shutdown::active_library_write(&app),
                    Some("Saving analysis")
                );
                for _ in 0..120 {
                    app.poll_analysis(None);
                    assert!(app.analysis_saving());
                    assert_eq!(app.analysis_done, 0);
                    assert_eq!(app.track(id).unwrap().analyzed, 3);
                    assert!(!app.previews.contains_key(&id));
                    assert!(app.deck.wave.is_none());
                    assert!(!app.db.has_wave(id)?);
                }
                assert!(!app.can_review_library_sync());
                app.edit_hot_cue(
                    3,
                    Some(&Cue {
                        id: 0,
                        track_id: id,
                        kind: CueKind::Hot,
                        slot: 3,
                        start: 1.25,
                        end: None,
                        color: 0,
                        comment: "While saving".into(),
                        active_loop: false,
                    }),
                );
                app.poll_library_edits();
                assert!(app.has_pending_library_edits());
                app.track_mut(id).unwrap().title = "Edited title".into();
                assert!(app
                    .analyze_with(&[id], true, app.analysis_settings())
                    .is_empty());
                resume.send(()).unwrap();
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().title, "Edited title");
                assert_eq!(app.track(id).unwrap().analyzed, 1);
                assert_eq!(
                    app.deck.wave.as_ref().unwrap().frames,
                    app.db.wave(id).unwrap().frames
                );
                assert_eq!(app.previews[&id].len(), 3_200);
                app.poll_library_edits();
                assert!(app
                    .db
                    .cues(id)?
                    .iter()
                    .any(|cue| cue.comment == "While saving"));
                assert!(crate::shutdown::active_library_write(&app).is_none());
                Ok(())
            },
        )
    }

    #[test]
    fn stopping_an_admitted_analysis_rolls_back_before_commit_and_allows_a_fresh_job(
    ) -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::stopping_an_admitted_analysis_rolls_back_before_commit_and_allows_a_fresh_job"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                let path = app.track(id).unwrap().path.clone();
                let generation = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
                let (reached, ready) = crossbeam_channel::bounded(1);
                let (resume, release) = crossbeam_channel::bounded(1);
                let pending = app.pending_analysis_save.as_mut().unwrap();
                let prepared = pending.result.take().unwrap().unwrap();
                let identity = crate::analysis::audio_identity(&path);
                pending.result = Some(Ok(prepared.with_source(
                    path,
                    identity,
                    generation.clone(),
                    0,
                )));
                pending.gate = Some(super::super::analysis_writer::Gate { reached, release });
                app.poll_analysis(None);
                ready.recv_timeout(Duration::from_secs(10))?;
                generation.fetch_add(1, std::sync::atomic::Ordering::Release);
                resume.send(()).unwrap();
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.track(id).unwrap().analyzed, 0);
                assert!(!app.db.has_wave(id)?);
                assert_eq!(app.db.grid(id), Some(grid.clone()));
                queue_fixture(&mut app, id, &grid);
                attempt(&mut app);
                assert!(app.db.has_wave(id)?);
                assert_eq!(app.analysis_total, 0);
                Ok(())
            },
        )
    }

    #[test]
    fn cancelled_replacement_preserves_the_wave_until_retry_and_restore() -> anyhow::Result<()> {
        fn check_payload(db: &Db) -> anyhow::Result<()> {
            let counts: (i64, i64) = db.conn.query_row(
                "SELECT (SELECT count(*) FROM wave_owners), (SELECT count(*) FROM wave_payloads)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(counts, (1, 1));
            assert!(!db.conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
            Ok(())
        }

        isolated(
            concat!(
                module_path!(),
                "::cancelled_replacement_preserves_the_wave_until_retry_and_restore"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                let library = dir.join("library.db");
                let old = Waveform {
                    frames: vec![[19; 8]; 800],
                };
                let preview = vec![19; 400 * 8];
                app.db.save_wave(id, &old, &preview)?;
                app.previews.insert(id, preview.clone());

                // Pause after the worker has deleted the old owner and written its replacement.
                let generation = std::sync::Arc::<std::sync::atomic::AtomicUsize>::default();
                let path = app.track(id).unwrap().path.clone();
                let identity = crate::analysis::audio_identity(&path);
                let (reached, ready) = crossbeam_channel::bounded(1);
                let (resume, release) = crossbeam_channel::bounded(1);
                let pending = app.pending_analysis_save.as_mut().unwrap();
                let prepared = pending.result.take().unwrap().unwrap();
                pending.result = Some(Ok(prepared.with_source(
                    path,
                    identity,
                    generation.clone(),
                    0,
                )));
                pending.gate = Some(super::super::analysis_writer::Gate { reached, release });
                app.poll_analysis(None);
                ready.recv_timeout(Duration::from_secs(10))?;
                assert_eq!(app.db.wave(id).unwrap().frames, old.frames);
                generation.fetch_add(1, std::sync::atomic::Ordering::Release);
                resume.send(())?;
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.previews[&id], preview);

                let reopened = Db::open_import_worker(&library)?;
                check_payload(&reopened)?;
                assert_eq!(reopened.wave(id).unwrap().frames, old.frames);
                assert_eq!(reopened.previews()?[&id], preview);
                assert_eq!(reopened.grid(id), Some(grid.clone()));
                drop(reopened);

                queue_fixture(&mut app, id, &grid);
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                let measured = measured_analysis();
                let expected: Vec<_> = measured.wave.columns(400).into_iter().flatten().collect();
                assert_eq!(app.db.wave(id).unwrap().frames, measured.wave.frames);
                assert_eq!(app.previews[&id], expected);
                assert_eq!(app.db.grid(id), measured.grid);
                check_payload(&app.db)?;
                app.db.trash_track(id)?;
                let trash = app.db.trash_list()?[0].0;
                assert!(app.db.previews()?.is_empty());
                drop(app);

                let db = Db::open(&library)?;
                check_payload(&db)?;
                let restored = db.restore_trash(trash)?.expect("restored track");
                assert_eq!(db.wave(restored).unwrap().frames, measured.wave.frames);
                assert_eq!(db.previews()?[&restored], expected);
                assert_eq!(db.grid(restored), measured.grid);
                check_payload(&db)
            },
        )
    }

    #[test]
    fn changing_the_audio_before_admission_keeps_the_previous_grid() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::changing_the_audio_before_admission_keeps_the_previous_grid"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                std::fs::write(&app.track(id).unwrap().path, [0; 8])?;
                attempt(&mut app);
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.db.grid(id), Some(grid));
                assert!(!app.db.has_wave(id)?);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("audio changed")));
                Ok(())
            },
        )
    }

    #[test]
    fn queued_writer_never_bypasses_a_read_only_ui_library() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::queued_writer_never_bypasses_a_read_only_ui_library"
            ),
            |dir| {
                let (mut app, id, grid) = fixture(dir)?;
                app.db.conn.execute_batch("PRAGMA query_only=ON")?;
                attempt(&mut app);
                assert!(app.analysis_writer.is_none());
                assert_eq!(app.analysis_total, 0);
                assert_eq!(app.db.grid(id), Some(grid));
                assert!(!app.db.has_wave(id)?);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("read-only")));
                Ok(())
            },
        )
    }

    #[test]
    fn hundred_track_queued_saves_match_direct_results_and_report_ui_time() -> anyhow::Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::hundred_track_queued_saves_match_direct_results_and_report_ui_time"
            ),
            |dir| {
                let (mut app, first, grid) = fixture(dir)?;
                app.invalidate_analysis_after_library_restore();
                app.prefs.auto_first_downbeat_cue = true;
                let mut ids = vec![first];
                for n in 1..200 {
                    let file = dir.join(format!("fixture-{n}.wav"));
                    std::fs::write(&file, [])?;
                    let id = app.db.insert_track(&Track {
                        path: file.to_string_lossy().into_owned(),
                        ..Default::default()
                    })?;
                    app.db.save_grid(id, &grid)?;
                    ids.push(id);
                }
                assert!(app.reload_all());
                let mut direct = Vec::new();
                let mut polls = Vec::new();
                for &id in &ids[..100] {
                    app.grid_requested.insert(id, Some(grid.clone()));
                    let result = measured_analysis();
                    let start = Instant::now();
                    app.apply_analysis(id, Ok(result));
                    direct.push(start.elapsed().as_micros() as u64);
                    assert_eq!(app.track(id).unwrap().analyzed, 1);
                }
                let limit = Instant::now() + Duration::from_secs(30);
                for &id in &ids[100..] {
                    queue_fixture(&mut app, id, &grid);
                    while app.analysis_total != 0 {
                        assert!(Instant::now() < limit);
                        let start = Instant::now();
                        app.poll_analysis(None);
                        polls.push(start.elapsed().as_micros() as u64);
                        if app.analysis_saving() {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
                let check = Db {
                    conn: Connection::open(dir.join("library.db"))?,
                };
                for (&a, &b) in ids[..100].iter().zip(&ids[100..]) {
                    assert_eq!(check.wave(a).unwrap().frames, check.wave(b).unwrap().frames);
                    assert_eq!(check.grid(a), check.grid(b));
                    assert_eq!(app.previews[&a], app.previews[&b]);
                    let cues = |id| -> anyhow::Result<Vec<_>> {
                        Ok(check
                            .cues(id)?
                            .into_iter()
                            .map(|c| (c.kind, c.slot, c.start))
                            .collect())
                    };
                    assert_eq!(cues(a)?, cues(b)?);
                    let measured =
                        |t: Track| (t.duration, t.raw_samples, t.sample_rate, t.bpm, t.analyzed);
                    assert_eq!(
                        measured(check.track(a).unwrap()),
                        measured(check.track(b).unwrap())
                    );
                    assert_eq!(
                        measured(app.track(b).unwrap().clone()),
                        measured(check.track(b).unwrap())
                    );
                }
                let summary = |mut timings: Vec<u64>| {
                    timings.sort_unstable();
                    serde_json::json!({
                        "samples": timings.len(),
                        "p95_us": timings[(timings.len() * 95).div_ceil(100) - 1],
                        "max_us": timings.last()
                    })
                };
                let report = serde_json::json!({
                    "tracks_per_path": 100, "rendered_frames": false, "playback": false,
                    "direct_apply": summary(direct), "queued_ui_poll": summary(polls)
                });
                eprintln!("{report}");
                if let Some(out) = std::env::var_os("RECORDBOX_LIBRARY_REPORT_DIR") {
                    std::fs::create_dir_all(&out)?;
                    std::fs::write(
                        Path::new(&out).join("analysis-writer.json"),
                        serde_json::to_vec_pretty(&report)?,
                    )?;
                }
                Ok(())
            },
        )
    }

    #[test]
    fn busy_retry_uses_a_finite_window() {
        let start = Instant::now();
        let mut pending = Pending::new((12, Err("fixture".into())));
        assert!(pending.schedule_retry(start));
        assert!(pending.schedule_retry(start + RETRY_WINDOW - RETRY_INTERVAL));
        assert!(!pending.schedule_retry(start + RETRY_WINDOW));
    }
}
