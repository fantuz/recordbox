//! Keep the root window responsive until normal quit-time work has completed.

use anyhow::{Context as _, Result};
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::{app::App, db::Db, ui_sync};

const POLL: Duration = Duration::from_millis(100);

pub(crate) fn active_library_write(app: &App) -> Option<&'static str> {
    if crate::collection_cleanup::ui::applying(app) {
        Some("Applying collection cleanup")
    } else if app.analysis_saving() {
        Some("Saving analysis")
    } else if app.has_pending_library_edits() {
        Some("Waiting to save library edits")
    } else if let Some(job) = &app.rb_job {
        Some(job.status())
    } else if app
        .dialogs
        .ext
        .backup_job
        .as_ref()
        .is_some_and(|job| job.restore)
    {
        Some("Restoring the recordbox library")
    } else {
        app.dialogs
            .library_sync_review
            .as_ref()
            .filter(|review| review.writing())
            .and_then(ui_sync::Review::status)
    }
}

#[derive(Default)]
pub(crate) struct Shutdown {
    phase: Phase,
    write_wait: Option<Instant>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    StoppingLookup(Instant),
    Saving(Save),
    Failed(String),
    Ready,
}

struct Save {
    events: Receiver<SaveEvent>,
    step: &'static str,
    since: Instant,
}

enum SaveEvent {
    Step(&'static str),
    Done {
        db: Db,
        cleared_tags: bool,
        result: Result<()>,
    },
}

impl Shutdown {
    /// A close that needs an editor or recorder confirmation still goes through its normal UI.
    pub(crate) fn begin(&mut self, app: &mut App, ctx: &egui::Context) {
        if self.owns_window()
            || ctx.viewport_id() != egui::ViewportId::ROOT
            || !ctx.input(|i| i.viewport().close_requested())
        {
            return;
        }
        if active_library_write(app).is_some() {
            self.write_wait.get_or_insert_with(Instant::now);
            crate::guard_library_write_close(
                ctx,
                true,
                &mut app.edit.quit_ok,
                &mut app.rec.quit_ok,
            );
        } else {
            self.write_wait = None;
            if !crate::ui_edit::needs_quit_confirmation(app)
                && !crate::ui_rec::needs_quit_confirmation(app)
                && !crate::ui_rec::quit_pending(app)
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.phase = Phase::StoppingLookup(Instant::now());
                ctx.request_repaint();
            }
        }
    }

    pub(crate) fn show_write_wait(&mut self, app: &App, ctx: &egui::Context) -> bool {
        let Some(since) = self.write_wait else {
            return false;
        };
        let write = active_library_write(app);
        let mut keep_open = false;
        let mut continue_quit = false;
        dialog(ctx, |ui| {
            if let Some(step) = write {
                working(
                    ui,
                    step,
                    since,
                    "The library operation may be waiting for disk access.",
                );
            } else {
                ui.label("The library operation has ended. You can check its result or continue closing.");
            }
            ui.horizontal(|ui| {
                keep_open = ui.button("Keep recordbox open").clicked();
                if write.is_none() {
                    continue_quit = ui.button("Continue closing").clicked();
                }
            });
        });
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if keep_open || continue_quit {
            self.write_wait = None;
        }
        if continue_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(POLL);
        true
    }

    pub(crate) fn owns_window(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// Skip interactive panels while the active SQLite connection belongs to the worker.
    pub(crate) fn service(&mut self, app: &mut App, ctx: &egui::Context) -> bool {
        if !self.owns_window() {
            return false;
        }
        if !matches!(self.phase, Phase::Ready) && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        let mut keep_open = false;
        let mut retry = false;
        self.phase = match std::mem::take(&mut self.phase) {
            Phase::StoppingLookup(since) => {
                if app.stop_lookup_for_close() {
                    dialog(ctx, |ui| {
                        working(
                            ui,
                            "Stopping OneTagger lookup",
                            since,
                            "OneTagger may be waiting on a file or network request.",
                        );
                        keep_open = ui.button("Keep recordbox open").clicked();
                    });
                    Phase::StoppingLookup(since)
                } else {
                    match Save::start(app, ctx) {
                        Ok(save) => {
                            dialog(ctx, |ui| {
                                working(
                                    ui,
                                    save.step,
                                    save.since,
                                    "The library may be busy or the disk may be slow.",
                                )
                            });
                            Phase::Saving(save)
                        }
                        Err(error) => {
                            Phase::Failed(format!("Could not start saving the library. {error:#}"))
                        }
                    }
                }
            }
            Phase::Saving(mut save) => loop {
                match save.events.try_recv() {
                    Ok(SaveEvent::Step(step)) => save.step = step,
                    Ok(SaveEvent::Done {
                        db,
                        cleared_tags,
                        result,
                    }) => {
                        app.db = db;
                        if cleared_tags {
                            app.ext.tag_list.clear();
                            app.ext.tag_set.clear();
                            app.list_dirty = true;
                        }
                        break match result {
                            Ok(()) => {
                                close_window(ctx);
                                Phase::Ready
                            }
                            Err(error) => Phase::Failed(format!(
                                "Could not finish closing recordbox. {error:#}"
                            )),
                        };
                    }
                    Err(TryRecvError::Empty) => {
                        dialog(ctx, |ui| {
                            working(
                                ui,
                                save.step,
                                save.since,
                                "The library may be busy or the disk may be slow.",
                            )
                        });
                        break Phase::Saving(save);
                    }
                    Err(TryRecvError::Disconnected) => {
                        // Keep the process open rather than continuing with an empty connection.
                        let close = dialog(ctx, |ui| {
                            ui.colored_label(ui.visuals().error_fg_color,
                                "The library shutdown worker stopped unexpectedly. Reopen recordbox to access the library again.");
                            ui.button("Close recordbox").clicked()
                        });
                        if close {
                            close_window(ctx);
                            break Phase::Ready;
                        }
                        break Phase::Saving(save);
                    }
                }
            },
            Phase::Failed(error) => {
                dialog(ctx, |ui| {
                    ui.colored_label(ui.visuals().error_fg_color, &error);
                    ui.horizontal(|ui| {
                        keep_open = ui.button("Keep recordbox open").clicked();
                        retry = ui.button("Retry closing").clicked();
                    });
                });
                Phase::Failed(error)
            }
            Phase::Ready => {
                dialog(ctx, |ui| {
                    ui.label("Closing audio and MIDI devices");
                });
                Phase::Ready
            }
            Phase::Idle => unreachable!(),
        };
        if keep_open {
            app.edit.quit_ok = false;
            app.rec.quit_ok = false;
            self.phase = Phase::Idle;
        } else if retry {
            self.phase = Phase::StoppingLookup(Instant::now());
        }
        ctx.request_repaint_after(POLL);
        true
    }

    pub(crate) fn needs_exit_fallback(&self) -> bool {
        !matches!(self.phase, Phase::Saving(_) | Phase::Ready)
    }
}

impl Save {
    fn start(app: &mut App, ctx: &egui::Context) -> Result<Self> {
        let prefs = serde_json::to_string(&app.prefs).context("Serializing preferences")?;
        let clear_tags = crate::prefs_bridge::tag_list_clears_on_exit(&app.prefs)
            && !app.ext.tag_list.is_empty();
        let placeholder = Db {
            conn: rusqlite::Connection::open_in_memory()?,
        };
        let (send_db, receive_db) = mpsc::channel::<Db>();
        let (events, rx) = mpsc::channel();
        let root = ctx.clone();
        // Start the worker before moving the connection, so a spawn failure leaves the app usable.
        std::thread::Builder::new()
            .name("recordbox-shutdown".into())
            .spawn(move || {
                if let Ok(db) = receive_db.recv() {
                    let mut cleared_tags = false;
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        crate::db::with_busy_timeout(&db.conn, Duration::from_secs(5), || {
                            flush(&db, &prefs, clear_tags, &mut cleared_tags, |step| {
                                let _ = events.send(SaveEvent::Step(step));
                                root.request_repaint_of(egui::ViewportId::ROOT);
                            })
                        })
                    }))
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "The library shutdown worker stopped unexpectedly."
                        ))
                    });
                    let _ = events.send(SaveEvent::Done {
                        db,
                        cleared_tags,
                        result,
                    });
                    root.request_repaint_of(egui::ViewportId::ROOT);
                }
            })?;
        if let Err(error) = send_db.send(std::mem::replace(&mut app.db, placeholder)) {
            app.db = error.0;
            anyhow::bail!("The library shutdown worker exited before saving.");
        }
        Ok(Self {
            events: rx,
            step: "Saving preferences",
            since: Instant::now(),
        })
    }
}

fn flush(
    db: &Db,
    prefs: &str,
    clear_tags: bool,
    cleared_tags: &mut bool,
    step: impl Fn(&'static str),
) -> Result<()> {
    let tx = db
        .conn
        .unchecked_transaction()
        .context("Starting the final library transaction")?;
    db.set_setting_checked("prefs", prefs)
        .context("Saving preferences")?;
    if clear_tags {
        step("Clearing the Tag List");
        tx.execute("DELETE FROM tag_list", [])
            .context("Clearing the Tag List")?;
    }
    tx.commit()
        .context("Committing preferences and library changes")?;
    *cleared_tags = clear_tags;
    step("Finishing the library checkpoint");
    // A reader may pin the WAL. PASSIVE copies what it can without waiting for
    // that reader, and SQLite preserves the remaining committed frames.
    db.conn
        .execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
        .context("Checkpointing the library")?;
    step("Finishing MIDI diagnostics");
    crate::midi::trace::finish();
    Ok(())
}

fn close_window(ctx: &egui::Context) {
    dialog(ctx, |ui| {
        ui.label("Closing audio and MIDI devices");
    });
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

fn dialog<R>(ctx: &egui::Context, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Modal::new(egui::Id::new("recordbox-shutdown"))
        .frame(crate::ui_kit::dialog_frame(ctx))
        .show(ctx, |ui| {
            crate::ui_kit::apply_style(ui);
            ui.set_width(380.0);
            ui.heading("Closing recordbox");
            contents(ui)
        })
        .inner
}

fn working(ui: &mut egui::Ui, step: &str, since: Instant, waiting: &str) {
    let elapsed = since.elapsed();
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(step);
    });
    if elapsed >= Duration::from_secs(5) {
        ui.label(format!(
            "Still working after {} s. {waiting}",
            elapsed.as_secs()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_library_save_leaves_committed_wal_readable_with_another_reader() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static BUSY_CALLS: AtomicUsize = AtomicUsize::new(0);
        let profile = tempfile::tempdir()?;
        let path = profile.path().join("library.db");
        let mut db = Db::open(&path)?;
        db.set_setting_checked("prefs", "old")?;
        let reader = rusqlite::Connection::open(&path)?;
        reader.execute_batch("BEGIN;")?;
        let read = |conn: &rusqlite::Connection| {
            conn.query_row("SELECT value FROM settings WHERE key='prefs'", [], |row| {
                row.get::<_, String>(0)
            })
        };
        assert_eq!(read(&reader)?, "old");
        db.conn.busy_handler(Some(|_| {
            BUSY_CALLS.fetch_add(1, Ordering::Relaxed);
            false
        }))?;

        let mut cleared = false;
        flush(&db, "new", true, &mut cleared, |_| {})?;
        assert_eq!(BUSY_CALLS.load(Ordering::Relaxed), 0);
        assert!(cleared);
        assert_eq!(read(&reader)?, "old");
        drop(db);
        let reopened = rusqlite::Connection::open(&path)?;
        assert_eq!(read(&reopened)?, "new");
        Ok(())
    }

    #[test]
    fn failed_tag_list_change_rolls_back_the_preference_write() -> Result<()> {
        let db = Db {
            conn: rusqlite::Connection::open_in_memory()?,
        };
        db.conn
            .execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);")?;
        db.set_setting_checked("prefs", "old")?;
        let mut cleared = false;
        let error = flush(&db, "new", true, &mut cleared, |_| {}).unwrap_err();
        assert!(error.to_string().contains("Clearing the Tag List"));
        assert!(!cleared);
        assert_eq!(db.setting("prefs").as_deref(), Some("old"));
        Ok(())
    }
}
