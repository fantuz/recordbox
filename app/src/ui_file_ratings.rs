//! Explicit review; file reads and freshness checks do not run on the UI thread.
use crate::ui_kit::WorkspaceWindow as _;
use crate::{
    app::App,
    file_ratings::{self as ratings, Proposal, Target, Validated},
    ui_kit::btn,
};
use eframe::egui::{self, Context, RichText};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
};

type Row = Result<Proposal, (Target, String)>;

enum Phase {
    Reading(Receiver<Vec<Row>>),
    Preview {
        rows: Vec<Row>,
        selected: HashSet<usize>,
    },
    Checking(Receiver<Result<Validated, String>>),
    Failed(String),
}

pub(crate) struct Review {
    library: String,
    phase: Phase,
    cancel: Arc<AtomicBool>,
}

impl Drop for Review {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn bg<T: Send + 'static>(
    app: &App,
    job: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<Receiver<T>> {
    let (tx, rx) = mpsc::channel();
    let ctx = app.ctx.clone();
    std::thread::Builder::new()
        .name("file-ratings".into())
        .spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        })?;
    Ok(rx)
}

pub(crate) fn open(app: &mut App, ids: &[i64]) {
    if app.dialogs.file_ratings.is_some() {
        return;
    }
    if ids.len() > ratings::MAX_SELECTION {
        app.toast_err(format!(
            "Review file ratings in batches of {} tracks or fewer.",
            ratings::MAX_SELECTION
        ));
        return;
    }
    let mut seen = HashSet::new();
    let targets: Vec<_> = ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .filter_map(|id| app.track(id))
        .map(|t| Target {
            id: t.id,
            path: t.path.clone(),
            title: t.title.clone(),
            before: t.rating,
            native_baseline: ratings::has_native_rating_baseline(&app.db.conn, t.id, &t.path)
                .unwrap_or(false),
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let Some(library) = app
        .db
        .conn
        .path()
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
    else {
        app.toast_err("Choose a saved Recordbox collection before reviewing file ratings.");
        return;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    match bg(app, move || {
        targets
            .into_iter()
            .take_while(|_| !signal.load(Ordering::Relaxed))
            .map(ratings::scan)
            .collect()
    }) {
        Ok(rx) => {
            app.dialogs.file_ratings = Some(Review {
                library,
                phase: Phase::Reading(rx),
                cancel,
            })
        }
        Err(e) => app.toast_err(format!("Could not start file-rating review: {e}")),
    }
}

pub(crate) fn show(app: &mut App, ctx: &Context) {
    let Some(mut review) = app.dialogs.file_ratings.take() else {
        return;
    };
    let mut validated = None;
    match &review.phase {
        Phase::Reading(rx) => match rx.try_recv() {
            Ok(rows) => {
                review.phase = Phase::Preview {
                    rows,
                    selected: HashSet::new(),
                }
            }
            Err(TryRecvError::Disconnected) => {
                review.phase = Phase::Failed("The rating scan stopped.".into())
            }
            Err(TryRecvError::Empty) => {}
        },
        Phase::Checking(rx) => match rx.try_recv() {
            Ok(Ok(result)) => validated = Some(result),
            Ok(Err(error)) => review.phase = Phase::Failed(error),
            Err(TryRecvError::Disconnected) => {
                review.phase = Phase::Failed("The final file check stopped.".into())
            }
            Err(TryRecvError::Empty) => {}
        },
        _ => {}
    }
    let protected = app.prefs.rb.library_protection;
    let mut open = true;
    let (mut dismiss, mut apply) = (false, None);
    egui::Window::new("Review file ratings")
        .open(&mut open).default_size([630.0, 580.0]).resizable(true).scroll([true, true])
        .show_workspace(ctx, "review_ratings", |ui| {
            ui.label("Selected ratings update only this Recordbox collection. Audio files and AlphaTheta Rekordbox stay unchanged.");
            if protected { ui.label("Library Protection is enabled. Preview only."); }
            match &mut review.phase {
                Phase::Reading(_) => { ui.spinner(); ui.label("Reading file tags…"); }
                Phase::Checking(_) => { ui.spinner(); ui.label("Rechecking selected file ratings…"); }
                Phase::Failed(message) => { ui.label(message.as_str()); ui.label("No ratings were saved. Close and open a fresh review."); }
                Phase::Preview { rows, selected } => {
                    ui.label("Existing stars are not selected automatically. Missing or unreadable tags never clear stars.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(btn("Select unrated only")).clicked() {
                            *selected = rows.iter().enumerate().filter_map(|(i, r)| {
                                r.as_ref().ok().filter(|p| p.target.before == 0).map(|_| i)
                            }).collect();
                        }
                        if ui.add(btn("Clear selection")).clicked() { selected.clear(); }
                    });
                    crate::ui_dialogs::dialog_list(ui, 2).show(ui, |ui| {
                        for (i, row) in rows.iter().enumerate() {
                            match row {
                                Ok(p) => {
                                    let different = p.target.before != p.rating.stars;
                                    let mut chosen = selected.contains(&i);
                                    let label = format!("{}: {} → {} stars", p.target.title, p.target.before, p.rating.stars);
                                    if ui.add_enabled(different, egui::Checkbox::new(&mut chosen, label)).changed() {
                                        if chosen { selected.insert(i); } else { selected.remove(&i); }
                                    }
                                    let detail = if p.rating.other_owners { " · Other ID3 rating owners also present" } else { "" };
                                    ui.label(RichText::new(format!("{} = {}{detail}", p.rating.format.label(), p.rating.raw)).small())
                                        .on_hover_text(&p.target.path);
                                    if different && !p.target.native_baseline {
                                        ui.label(RichText::new("Recordbox only · no native rating baseline").small());
                                    }

                                }
                                Err((target, reason)) => {
                                    ui.label(format!("{}: {} library stars · {reason}", target.title, target.before))
                                        .on_hover_text(&target.path);
                                }
                            }
                        }
                    });
                    if ui.add_enabled(!protected && !selected.is_empty(), btn(&format!("Apply {} to Recordbox", selected.len()))).clicked() {
                        apply = Some(rows.iter().enumerate().filter(|(i, _)| selected.contains(i))
                            .filter_map(|(_, r)| r.as_ref().ok().cloned()).collect());
                    }
                }
            }
            dismiss = ui.add(btn("Close")).clicked();
        });
    if !open || dismiss {
        return;
    }
    if let Some(changes) = validated {
        if protected {
            review.phase = Phase::Failed("Library Protection was enabled during review.".into());
        } else if app.db.conn.path() != Some(review.library.as_str()) {
            review.phase = Phase::Failed("The active Recordbox collection changed.".into());
        } else {
            match app.apply_file_ratings(&changes) {
                Ok(()) => {
                    app.toast(format!(
                        "Updated {} Recordbox ratings.",
                        changes.proposals().len()
                    ));
                    return;
                }
                Err(error) => review.phase = Phase::Failed(format!("{error:#}")),
            }
        }
    } else if let Some(changes) = apply {
        match bg(app, move || {
            ratings::validate(changes).map_err(|e| format!("{e:#}"))
        }) {
            Ok(rx) => review.phase = Phase::Checking(rx),
            Err(e) => review.phase = Phase::Failed(format!("Could not recheck ratings: {e}")),
        }
    }
    app.dialogs.file_ratings = Some(review);
}
