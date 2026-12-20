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
    Play { day: String, at: i64 },
    Hot { slot: i32, previous: Vec<Cue>, replacement: Option<Cue> },
    Memory(Cue),
    Change { previous: Cue, replacement: Option<Cue> },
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
                rusqlite::params![id, self.path], |r| r.get(0),
            )?;
            ensure!(same, "Track removed or relinked while waiting");
            match &self.action {
                Action::Play { day, at } => Ok(Saved::Play(db.credit_history_play(day, id, *at)?)),
                Action::Hot { slot, previous, replacement } => {
                    let current = db.cues(id)?;
                    ensure!(current.iter().filter(|c| c.kind == CueKind::Hot && c.slot == *slot)
                        .eq(previous.iter()), "Hot cue changed while waiting");
                    let (before, after) = db.edit_hot_cue(id, *slot, replacement.as_ref())?;
                    Ok(Saved::Cues(before, after))
                }
                Action::Memory(cue) => {
                    let before = db.cues(id)?;
                    let memory = before.iter().filter(|c| c.kind == CueKind::Memory);
                    if memory.clone().any(|c| (c.start - cue.start).abs() < 0.001 && c.end == cue.end) {
                        return Ok(Saved::Cues(before.clone(), before));
                    }
                    ensure!(memory.count() < 10, "Track already has ten memory cues or loops");
                    db.save_cue(cue)?;
                    Ok(Saved::Cues(before, db.cues(id)?))
                }
                Action::Change { previous, replacement } => {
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
        self.library_edits.items.iter().any(|r| r.track == track && !matches!(r.action, Action::Play { .. }))
    }

    pub(crate) fn library_retrying(&self) -> bool {
        self.has_pending_library_edits() || self.prefs_retry.get().is_some()
    }

    /// Preserve the synchronous success path. Queue only an action that
    /// could not start, never an operation owned by a caller's transaction.
    pub(super) fn edit_or_defer<T>(
        &mut self, id: i64, write: impl FnOnce(&Db) -> Result<T>, capture: impl FnOnce(&Self) -> Action,
    ) -> Result<Option<T>> {
        if !self.db.conn.is_autocommit() {
            return write(&self.db).map(Some);
        }
        if self.library_write_pause.is_none() && !self.has_pending_library_edits() {
            match db::try_ui_write(&self.db.conn, || write(&self.db)) {
                Err(error) if analysis_save::is_busy(&error) => {}
                result => return result.map(Some),
            }
        }
        let track = self.track(id).ok_or_else(|| anyhow::anyhow!("Track no longer in the library"))?;
        let item = Request { track: id, path: track.path.clone(), action: capture(self) };
        let queue = &mut self.library_edits.items;
        // Repeated gestures on the same still-uncommitted slot have one
        // original value and one Undo entry. Never combine play credits.
        if let Some(last) = queue.back_mut().filter(|r| r.track == id && r.path == item.path) {
            let same_target = match (&last.action, &item.action) {
                (Action::Hot { slot: a, previous: x, .. }, Action::Hot { slot: b, previous: y, .. }) => a == b && x == y,
                (Action::Change { previous: a, .. }, Action::Change { previous: b, .. }) => a == b,
                _ => false,
            };
            if same_target {
                *last = item;
                return Ok(None);
            }
        }
        ensure!(queue.len() < CAPACITY, "Library edit queue full. Retry this change when the current write finishes.");
        queue.push_back(item);
        self.ctx.request_repaint();
        Ok(None)
    }

    pub(crate) fn save_play_credit(&mut self, id: i64, day: &str, at: i64) {
        match self.edit_or_defer(id, |db| db.credit_history_play(day, id, at),
            |_| Action::Play { day: day.to_owned(), at }) {
            Ok(Some(count)) => self.play_credit_saved(id, count),
            Ok(None) => {}
            Err(error) => self.toast_err(format!("Could not save play history and count. {error:#}")),
        }
    }

    pub(super) fn cancel_library_edits(&mut self) {
        let count = self.library_edits.items.len();
        self.library_edits = Queue::default();
        if count > 0 {
            self.toast_err(format!("Canceled {count} waiting edits because the library was replaced."));
        }
    }

    pub(super) fn resume_library_edits(&mut self, now: Instant, elapsed: Duration) {
        if let Some((_, deadline)) = self.library_edits.retry {
            self.library_edits.retry = Some((now, deadline + elapsed));
        }
    }

    /// Admit one small transaction per frame. Only a busy writer consumes
    /// the retry budget. Time waiting behind our own scheduled maintenance
    /// or another queued item is excluded.
    pub(crate) fn poll_library_edits(&mut self) {
        if self.library_write_pause.is_some() || !self.db.conn.is_autocommit() {
            return;
        }
        let Some(item) = self.library_edits.items.front() else { return };
        let now = Instant::now();
        let (next, deadline) = self.library_edits.retry.unwrap_or((now, now + BUDGET));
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
            Err(error) => self.toast_err(format!("Library edit for track {track} was not saved. {error:#}")),
            Ok(Saved::Play(count)) => self.play_credit_saved(track, count),
            Ok(Saved::Cues(before, after)) => {
                if before != after {
                    self.record(Edit::Cues { track, before });
                    if let Action::Hot { slot, replacement, .. } = item.action {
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
