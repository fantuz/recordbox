//! Defer small user actions behind a library writer. Never retain a SQLite
//! transaction, a deck borrow or an audio buffer across a frame.
use super::{analysis_save, App, Edit};
use crate::db::{self, Db};
use crate::model::{Cue, CueKind};
use anyhow::{ensure, Result};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const CAPACITY: usize = 128;
const BUDGET: Duration = Duration::from_secs(5);

pub(super) enum Action {
    Play {
        day: String,
        at: i64,
    },
    Hot {
        slot: i32,
        previous: Vec<Cue>,
        replacement: Option<Cue>,
    },
    Memory(Cue),
    Change {
        previous: Cue,
        replacement: Option<Cue>,
    },
}

struct Request {
    track: i64,
    path: String,
    action: Action,
}

#[derive(Default)]
pub(super) struct Queue {
    items: VecDeque<Request>,
    retry: Option<(Instant, Instant)>,
    dragging_since: Option<Instant>,
}

enum Saved {
    Play(u32),
    Cues(Vec<Cue>, Vec<Cue>),
}

impl Request {
    /// A fresh snapshot on every retry, including SQLITE_BUSY_SNAPSHOT.
    /// An unrelated cue or tag edit must not be overwritten by an old deck.
    fn commit(&self, db: &Db) -> Result<Saved> {
        let id = self.track;
        db::atomic_edit(&db.conn, || {
            let same: bool = db.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM tracks WHERE id=?1 AND path=?2)",
                rusqlite::params![id, self.path],
                |r| r.get(0),
            )?;
            ensure!(same, "Track removed or relinked while waiting");
            match &self.action {
                Action::Play { day, at } => Ok(Saved::Play(db.credit_history_play(day, id, *at)?)),
                Action::Hot {
                    slot,
                    previous,
                    replacement,
                } => {
                    let current = db.cues(id)?;
                    ensure!(
                        current
                            .iter()
                            .filter(|c| c.kind == CueKind::Hot && c.slot == *slot)
                            .eq(previous.iter()),
                        "Hot cue changed while waiting"
                    );
                    let (before, after) = db.edit_hot_cue(id, *slot, replacement.as_ref())?;
                    Ok(Saved::Cues(before, after))
                }
                Action::Memory(cue) => {
                    let before = db.cues(id)?;
                    let memory = before.iter().filter(|c| c.kind == CueKind::Memory);
                    if memory
                        .clone()
                        .any(|c| (c.start - cue.start).abs() < 0.001 && c.end == cue.end)
                    {
                        return Ok(Saved::Cues(before.clone(), before));
                    }
                    ensure!(
                        memory.count() < 10,
                        "Track already has ten memory cues or loops"
                    );
                    db.save_cue(cue)?;
                    Ok(Saved::Cues(before, db.cues(id)?))
                }
                Action::Change {
                    previous,
                    replacement,
                } => {
                    let before = db.cues(id)?;
                    ensure!(before.contains(previous), "Cue changed while waiting");
                    if let Some(cue) = replacement {
                        db.save_cue(cue)?;
                    } else {
                        db.delete_cue(previous.id)?;
                    }
                    Ok(Saved::Cues(before, db.cues(id)?))
                }
            }
        })
    }
}

impl App {
    pub(crate) fn has_pending_library_edits(&self) -> bool {
        !self.library_edits.items.is_empty()
    }

    pub(super) fn has_waiting_cues(&self, track: i64) -> bool {
        self.library_edits
            .items
            .iter()
            .any(|r| r.track == track && !matches!(r.action, Action::Play { .. }))
    }

    pub(crate) fn library_retrying(&self) -> bool {
        self.has_pending_library_edits() || self.prefs_retry.get().is_some()
    }

    /// Preserve the synchronous success path. Queue only an action that
    /// could not start, never an operation owned by a caller's transaction.
    pub(super) fn edit_or_defer<T>(
        &mut self,
        id: i64,
        write: impl FnOnce(&Db) -> Result<T>,
        capture: impl FnOnce(&Self) -> Action,
    ) -> Result<Option<T>> {
        if !self.db.conn.is_autocommit() {
            return write(&self.db).map(Some);
        }
        if self.library_write_pause.is_none()
            && !self.has_pending_library_edits()
            && !self.saving_track(id)
        {
            match db::try_ui_write(&self.db.conn, || write(&self.db)) {
                Err(error) if analysis_save::is_busy(&error) => {}
                result => return result.map(Some),
            }
        }
        let track = self
            .track(id)
            .ok_or_else(|| anyhow::anyhow!("Track no longer in the library"))?;
        let mut item = Request {
            track: id,
            path: track.path.clone(),
            action: capture(self),
        };
        let queue = &mut self.library_edits.items;
        // Repeated gestures on the same still-uncommitted slot have one
        // original value and one Undo entry. Never combine play credits.
        // A play credit or another pad can arrive between gestures. Keep
        // the last gesture in chronological order without losing either.
        if let Some(index) = queue.iter().rposition(|r| {
            r.track == id
                && r.path == item.path
                && match (&r.action, &item.action) {
                    (
                        Action::Hot {
                            slot: a,
                            previous: x,
                            ..
                        },
                        Action::Hot {
                            slot: b,
                            previous: y,
                            ..
                        },
                    ) => a == b && x == y,
                    (Action::Change { previous: a, .. }, Action::Change { previous: b, .. }) => {
                        a == b
                    }
                    (Action::Change { previous: a, .. }, Action::Hot { previous: b, .. })
                    | (Action::Hot { previous: b, .. }, Action::Change { previous: a, .. }) => {
                        b.contains(a)
                    }
                    _ => false,
                }
        }) {
            let older = queue.remove(index).unwrap();
            // Both gestures were made against the same committed cue. Keep
            // edits to other fields when the second gesture only changes one.
            if let (
                Action::Change {
                    replacement: Some(first),
                    ..
                },
                Action::Change {
                    previous,
                    replacement: Some(last),
                },
            ) = (older.action, &mut item.action)
            {
                if last.comment == previous.comment {
                    last.comment = first.comment;
                }
                if last.color == previous.color {
                    last.color = first.color;
                }
                if last.active_loop == previous.active_loop {
                    last.active_loop = first.active_loop;
                }
                if (last.start, last.end) == (previous.start, previous.end) {
                    (last.start, last.end) = (first.start, first.end);
                }
            }
            if index == 0 {
                self.library_edits.retry = None;
                self.library_edits.dragging_since = None;
            }
        }
        ensure!(
            queue.len() < CAPACITY,
            "Library edit queue full. Retry this change when the current write finishes."
        );
        queue.push_back(item);
        self.ctx.request_repaint();
        Ok(None)
    }

    pub(crate) fn save_play_credit(&mut self, id: i64, day: &str, at: i64) {
        match self.edit_or_defer(
            id,
            |db| db.credit_history_play(day, id, at),
            |_| Action::Play {
                day: day.to_owned(),
                at,
            },
        ) {
            Ok(Some(count)) => self.play_credit_saved(id, count),
            Ok(None) => {}
            Err(error) => {
                self.toast_err(format!("Could not save play history and count. {error:#}"))
            }
        }
    }

    pub(super) fn cancel_library_edits(&mut self) {
        let count = self.library_edits.items.len();
        self.library_edits = Queue::default();
        if count > 0 {
            self.toast_err(format!(
                "Canceled {count} waiting edits because the library was replaced."
            ));
        }
    }

    pub(super) fn resume_library_edits(&mut self, now: Instant, elapsed: Duration) {
        if let Some((_, deadline)) = self.library_edits.retry {
            if self.library_edits.dragging_since.is_none() {
                self.library_edits.retry = Some((now, deadline + elapsed));
            }
        }
    }

    /// Admit one small transaction per frame. Only a busy writer consumes
    /// the retry budget. Time waiting behind our own scheduled maintenance
    /// or another queued item is excluded.
    pub(crate) fn poll_library_edits(&mut self) {
        if self.library_write_pause.is_some() || !self.db.conn.is_autocommit() {
            return;
        }
        let Some(item) = self.library_edits.items.front() else {
            return;
        };
        // Even an edit that arrives before the worker takes SQLite's lock
        // must not be overwritten by the automatic cue set it has captured.
        if self.saving_track(item.track) {
            self.ctx
                .request_repaint_after(analysis_save::RETRY_INTERVAL);
            return;
        }
        let now = Instant::now();
        // Replacing a live drag preview would leave its Undo/Escape snapshot
        // stale. Wait for the gesture to finish on any deck sharing the track.
        if !matches!(item.action, Action::Play { .. })
            && (0..4).any(|n| {
                let deck = self.deck_of(n);
                deck.track == Some(item.track) && deck.cue_drag.is_some()
            })
        {
            self.library_edits.dragging_since.get_or_insert(now);
            self.ctx
                .request_repaint_after(analysis_save::RETRY_INTERVAL);
            return;
        }
        let (next, mut deadline) = self.library_edits.retry.unwrap_or((now, now + BUDGET));
        if let Some(start) = self.library_edits.dragging_since.take() {
            if self.library_edits.retry.is_some() {
                deadline += now - start;
                self.library_edits.retry = Some((next, deadline));
            }
        }
        if next > now {
            self.ctx.request_repaint_after(next - now);
            return;
        }
        let result = if now > deadline {
            Err(anyhow::anyhow!("Library still busy after five seconds"))
        } else {
            db::try_ui_write(&self.db.conn, || item.commit(&self.db))
        };
        if result.as_ref().is_err_and(analysis_save::is_busy) && now < deadline {
            let next = (now + analysis_save::RETRY_INTERVAL).min(deadline);
            self.library_edits.retry = Some((next, deadline));
            self.ctx.request_repaint_after(next - now);
            return;
        }
        self.library_edits.retry = None;
        let item = self.library_edits.items.pop_front().unwrap();
        let track = item.track;
        match result {
            Err(error) => self.toast_err(format!(
                "Library edit for track {track} was not saved. {error:#}"
            )),
            Ok(Saved::Play(count)) => self.play_credit_saved(track, count),
            Ok(Saved::Cues(before, after)) => {
                if before != after {
                    self.record(Edit::Cues { track, before });
                    if let Action::Hot {
                        slot, replacement, ..
                    } = item.action
                    {
                        if let Some(cue) = replacement {
                            if self.deck.track == Some(track) {
                                crate::prefs_bridge::smart_cue(self, cue.start);
                            }
                        } else {
                            self.suppress_pending_analysis_hot_slot(track, slot);
                        }
                    }
                }
                self.set_track_cues(track, after);
            }
        }
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::hot_cue_persistence_tests::isolated;
    use crate::model::Track;
    use rusqlite::Connection;
    use std::path::Path;

    fn setup(dir: &Path) -> Result<(App, i64, Connection)> {
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let id = app.db.insert_track(&Track {
            path: dir.join("original.wav").to_string_lossy().into_owned(),
            ..Default::default()
        })?;
        app.reload_tracks();
        app.deck.track = Some(id);
        app.deck.cues = app.db.cues(id)?;
        let peer = Connection::open(dir.join("library.db"))?;
        Ok((app, id, peer))
    }

    fn hot(id: i64, slot: i32, start: f64) -> Cue {
        Cue {
            id: 0,
            track_id: id,
            kind: CueKind::Hot,
            slot,
            start,
            end: None,
            color: 1,
            comment: String::new(),
            active_loop: false,
        }
    }

    #[test]
    fn immediate_memory_delete_rechecks_the_track_and_the_entire_cue() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::immediate_memory_delete_rechecks_the_track_and_the_entire_cue"
            ),
            |dir| {
                let (mut app, id, peer) = setup(dir)?;
                let other = app.db.insert_track(&Track {
                    path: dir.join("other.wav").to_string_lossy().into_owned(),
                    ..Default::default()
                })?;
                assert!(app.add_memory_cue(Cue {
                    kind: CueKind::Memory,
                    ..hot(id, -1, 1.5)
                }));
                let cue = app.deck.cues[0].clone();
                let undo = app.undo_len();
                let refused = |app: &mut App, owner| -> Result<()> {
                    let saved = app.db.cues(owner)?;
                    assert_eq!(saved.len(), 1);
                    app.toasts.clear();
                    app.delete_cue(cue.id);
                    assert!(app
                        .toasts
                        .last()
                        .is_some_and(|t| t.error && t.text.starts_with("Could not remove cue")));
                    assert_eq!(app.db.cues(owner)?, saved);
                    assert_eq!(app.deck.cues.as_slice(), std::slice::from_ref(&cue));
                    assert_eq!(app.undo_len(), undo);
                    assert!(!app.has_pending_library_edits());
                    Ok(())
                };

                // A completed import can reuse the ID on another track, or
                // replace a cue at the same position on the original track.
                peer.execute(
                    "INSERT OR REPLACE INTO cues(id,track_id,kind,slot,start,color)
                     VALUES(?1,?2,0,-1,1.5,1)",
                    rusqlite::params![cue.id, other],
                )?;
                refused(&mut app, other)?;
                peer.execute(
                    "UPDATE cues SET track_id=?2, comment='imported' WHERE id=?1",
                    rusqlite::params![cue.id, id],
                )?;
                refused(&mut app, id)?;
                peer.execute("UPDATE cues SET comment='', end_=2.5 WHERE id=?1", [cue.id])?;
                refused(&mut app, id)?;

                peer.execute("UPDATE cues SET end_=NULL WHERE id=?1", [cue.id])?;
                peer.execute("UPDATE tracks SET path='relinked.wav' WHERE id=?1", [id])?;
                refused(&mut app, id)?;
                peer.execute(
                    "UPDATE tracks SET path=?2 WHERE id=?1",
                    rusqlite::params![id, app.track(id).unwrap().path],
                )?;
                app.delete_cue(cue.id);
                assert!(app.db.cues(id)?.is_empty());
                assert!(app.deck.cues.is_empty());
                assert_eq!(app.undo_len(), undo + 1);
                Ok(())
            },
        )
    }

    #[test]
    fn busy_ui_edits_preserve_undo_order_and_each_play_time() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::busy_ui_edits_preserve_undo_order_and_each_play_time"
            ),
            |dir| {
                let (mut app, id, peer) = setup(dir)?;
                let undo = app.undo_len();
                peer.execute_batch("BEGIN IMMEDIATE")?;
                // The first edit encounters real SQLITE_BUSY before the writer
                // is identified. The next gesture replaces the pending value.
                app.edit_hot_cue(1, Some(&hot(id, 1, 0.25)));
                assert!(app.has_pending_library_edits());
                app.save_play_credit(id, "2026-12-19", 100);
                app.edit_hot_cue(1, Some(&hot(id, 1, 0.75)));
                app.save_play_credit(id, "2026-12-20", 101);
                app.poll_library_edits();
                assert!(app.library_edits.retry.is_some());
                let now = Instant::now();
                app.set_library_writer(true, now)?;
                assert!(app.add_memory_cue(Cue {
                    kind: CueKind::Memory,
                    ..hot(id, -1, 1.5)
                }));
                assert_eq!(app.library_edits.items.len(), 4);
                assert_eq!(app.undo_len(), undo);
                assert!(app.deck.cues.is_empty());
                assert!(app.db.conn.is_autocommit());
                assert!(crate::shutdown::active_library_write(&app).is_some());
                peer.execute_batch("COMMIT")?;
                app.set_library_writer(false, Instant::now())?;
                for _ in 0..6 {
                    app.poll_library_edits();
                }
                assert_eq!(app.undo_len(), undo + 2);
                assert_eq!(app.deck.cues.len(), 2);
                assert!(app.deck.cues.iter().any(|c| c.slot == 1 && c.start == 0.75));
                assert!(!app.has_pending_library_edits());
                assert_eq!(app.track(id).unwrap().play_count, 2);
                let times = peer
                    .prepare("SELECT played_at FROM history_entries ORDER BY id")?
                    .query_map([], |r| r.get::<_, i64>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert_eq!(times, [100, 101]);
                let mut cue = app.deck.cues.iter().find(|c| c.slot == -1).unwrap().clone();
                cue.comment = "moved".into();
                app.set_library_writer(true, Instant::now())?;
                app.update_cue(cue.clone());
                let mut recolored = app
                    .deck
                    .cues
                    .iter()
                    .find(|c| c.id == cue.id)
                    .unwrap()
                    .clone();
                recolored.color = 3;
                app.update_cue(recolored);
                cue.color = 3;
                app.set_library_writer(false, Instant::now())?;
                app.poll_library_edits();
                assert!(app.deck.cues.contains(&cue));
                app.set_library_writer(true, Instant::now())?;
                app.delete_cue(cue.id);
                app.clear_hot_cue(1);
                app.set_library_writer(false, Instant::now())?;
                app.poll_library_edits();
                app.poll_library_edits();
                assert!(app.db.cues(id)?.is_empty());
                assert!(app.deck.cues.is_empty());
                app.undo_edit();
                assert_eq!(app.db.cues(id)?.len(), 1);
                Ok(())
            },
        )
    }

    #[test]
    fn dragging_does_not_hide_a_queued_pad_or_put_it_in_the_wrong_undo_step() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::dragging_does_not_hide_a_queued_pad_or_put_it_in_the_wrong_undo_step"
            ),
            |dir| {
                let (mut app, id, peer) = setup(dir)?;
                app.edit_hot_cue(0, Some(&hot(id, 0, 0.5)));
                peer.execute_batch("BEGIN IMMEDIATE")?;
                app.edit_hot_cue(1, Some(&hot(id, 1, 1.5)));
                app.poll_library_edits();
                let original = app.deck.cues.clone();
                app.deck.cue_drag = Some((original[0].id, original.clone(), 0.0));
                app.deck.cues[0].start = 0.8;
                peer.execute_batch("COMMIT")?;
                app.poll_library_edits();
                assert_eq!(app.deck.cues[0].start, 0.8);
                assert_eq!(app.db.cues(id)?, original);
                app.commit_cue_drag(true);
                let past = Instant::now() - BUDGET;
                app.library_edits.dragging_since = Some(past);
                app.library_edits.retry = Some((past, past + Duration::from_secs(2)));
                app.poll_library_edits();
                assert_eq!(app.deck.cues.len(), 2);
                assert_eq!(app.deck.cues, app.db.cues(id)?);
                app.undo_edit();
                assert_eq!(app.deck.cues, original);
                Ok(())
            },
        )
    }

    #[test]
    fn a_newer_edit_relink_or_library_replacement_invalidates_waiting_writes() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::a_newer_edit_relink_or_library_replacement_invalidates_waiting_writes"
            ),
            |dir| {
                let (mut app, id, peer) = setup(dir)?;
                app.edit_hot_cue(0, Some(&hot(id, 0, 0.5)));
                let undo = app.undo_len();
                peer.execute_batch("BEGIN IMMEDIATE; UPDATE cues SET start=1.25")?;
                app.clear_hot_cue(0);
                peer.execute_batch("COMMIT")?;
                app.poll_library_edits();
                assert_eq!(app.db.cues(id)?[0].start, 1.25);
                assert_eq!(app.undo_len(), undo);
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("changed while waiting")));
                peer.execute_batch("BEGIN IMMEDIATE; UPDATE tracks SET path='relinked.wav'")?;
                app.history_add_now(id);
                peer.execute_batch("COMMIT")?;
                app.poll_library_edits();
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("relinked")));
                assert_eq!(app.db.track(id).unwrap().play_count, 0);
                app.reload_tracks();
                app.set_library_writer(true, Instant::now())?;
                app.history_add_now(id);
                assert!(app.has_pending_library_edits());
                app.invalidate_analysis_after_library_restore();
                app.set_library_writer(false, Instant::now())?;
                app.poll_library_edits();
                assert!(!app.has_pending_library_edits());
                assert!(app.db.histories()?.is_empty());
                Ok(())
            },
        )
    }

    #[test]
    fn queued_insert_failure_rolls_back_and_expiration_never_replays() -> Result<()> {
        isolated(
            concat!(
                module_path!(),
                "::queued_insert_failure_rolls_back_and_expiration_never_replays"
            ),
            |dir| {
                let (mut app, id, peer) = setup(dir)?;
                app.edit_hot_cue(0, Some(&hot(id, 0, 0.5)));
                let cues = app.db.cues(id)?;
                let undo = app.undo_len();
                app.db.conn.execute_batch(
                    "CREATE TEMP TRIGGER reject_retry BEFORE INSERT ON cues
                BEGIN SELECT RAISE(ABORT,'refused cue'); END;",
                )?;
                app.set_library_writer(true, Instant::now())?;
                app.edit_hot_cue(0, Some(&hot(id, 0, 1.5)));
                app.history_add_now(id);
                app.set_library_writer(false, Instant::now())?;
                app.poll_library_edits();
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("refused cue")));
                assert!(app.db.conn.is_autocommit());
                assert_eq!(app.db.cues(id)?, cues);
                assert_eq!(app.deck.cues, cues);
                assert_eq!(app.undo_len(), undo);
                app.poll_library_edits();
                assert_eq!(app.db.track(id).unwrap().play_count, 1);
                peer.execute_batch("BEGIN IMMEDIATE")?;
                app.history_add_now(id);
                app.poll_library_edits();
                let past = Instant::now() - Duration::from_millis(1);
                app.library_edits.retry = Some((past, past));
                peer.execute_batch("ROLLBACK")?;
                app.poll_library_edits();
                assert!(!app.has_pending_library_edits());
                assert!(app
                    .toasts
                    .last()
                    .is_some_and(|t| t.error && t.text.contains("still busy")));
                assert_eq!(app.db.track(id).unwrap().play_count, 1);
                Ok(())
            },
        )
    }
}
