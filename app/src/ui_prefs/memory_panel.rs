//! Audio > Configuration > Memory (#110): Recordbox's memory, the budget and the largest
//! consumers, the longest track a deck may load, and "Keep loaded tracks in memory".
//!
//! The figure is gathered at most once a second, on this thread, from what is already in
//! memory: the app log's last sample of the process (applog.rs), deck and STEMS buffers read
//! with `try_lock` (a busy deck is skipped, never waited for) and the load ledger.
use crate::app::App;
use crate::memory_budget::{self as budget, Usage};
use crate::ui_kit::{self as kit, note, separator, toggle};
use eframe::egui::Ui;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const LIMIT_LABEL: &str = "Longest track a deck may load";
pub(super) const KEEP_LABEL: &str = "Keep loaded tracks in memory";
const SAMPLE_EVERY: Duration = Duration::from_secs(1);
const GIB: u64 = 1 << 30;

/// Bytes held by the distinct buffers `get` finds on the decks; whether a deck was busy.
fn distinct<T>(decks: &[Arc<Mutex<T>>], get: impl Fn(&T) -> Vec<(usize, u64)>) -> (u64, bool) {
    let mut seen: Vec<usize> = Vec::new();
    let mut total = 0u64;
    let mut busy = false;
    for deck in decks {
        let Some(deck) = deck.try_lock() else {
            busy = true;
            continue;
        };
        for (identity, bytes) in get(&*deck) {
            if !seen.contains(&identity) {
                seen.push(identity);
                total = total.saturating_add(bytes);
            }
        }
    }
    (total, busy)
}

fn arc_bytes<A>(buffer: &Option<Arc<A>>, bytes: impl Fn(&A) -> u64) -> Option<(usize, u64)> {
    buffer
        .as_ref()
        .map(|a| (Arc::as_ptr(a) as *const u8 as usize, bytes(a)))
}

fn sample(app: &App) -> Usage {
    let (process, available) = budget::last_sample();
    let (decks, decks_busy) = distinct(&app.player.decks, |deck| {
        arc_bytes(&deck.audio, |audio| (audio.samples.capacity() * 4) as u64)
            .into_iter()
            .collect()
    });
    let (stems, stems_busy) = distinct(&app.player.decks, |deck| {
        let mut held: Vec<(usize, u64)> =
            arc_bytes(&deck.stems, |stems| (stems.data.capacity() * 4) as u64)
                .into_iter()
                .collect();
        held.extend(arc_bytes(&deck.stem_preview, |live| live.bytes()));
        held
    });
    let high_rate = if app.player.device_rate > 48_000 {
        budget::BEAT_FX_HIGH_RATE
    } else {
        0
    };
    Usage {
        process,
        available,
        decks,
        stems,
        fx: budget::BEAT_FX_RACK_48K + high_rate,
        analysis: app.pool.reserved_bytes(),
        loading: budget::LOADS.try_outstanding(),
        pinned: crate::memory_pin::pinned_bytes(),
        busy: decks_busy || stems_busy,
    }
}

/// "1 GiB · about 50 min at 44.1 kHz, 23 min at 96 kHz".
pub(super) fn limit_label(bytes: u64) -> String {
    let minutes = |rate: u64| bytes / budget::deck_bytes(60, rate);
    format!(
        "{} GiB · about {} min at 44.1 kHz, {} min at 96 kHz",
        bytes / GIB,
        minutes(44_100),
        minutes(96_000)
    )
}

pub(super) fn card_ui(app: &mut App, ui: &mut Ui) {
    kit::card(ui, "Memory", |ui| {
        let id = ui.id().with("memory_usage");
        let now = Instant::now();
        let cached = ui.data(|d| d.get_temp::<(Instant, Arc<Usage>)>(id));
        let usage = match cached {
            Some((at, usage)) if now.saturating_duration_since(at) < SAMPLE_EVERY => usage,
            _ => {
                let usage = Arc::new(sample(app));
                ui.data_mut(|d| d.insert_temp(id, (now, usage.clone())));
                usage
            }
        };
        ui.ctx().request_repaint_after(SAMPLE_EVERY);
        for line in usage.lines() {
            kit::line(ui, &line);
        }
        note(ui, "STEMS models, graphics and the library are counted in Recordbox's figure, not in the consumers. Beat FX shows the most the rack can hold.");
        separator(ui);

        kit::sub(ui, LIMIT_LABEL);
        let installed = budget::installed_memory();
        let choices = budget::deck_ceiling_choices(installed);
        let requested = u64::from(app.prefs.deck_limit_gib.max(1)) * GIB;
        let effective = budget::allowed_deck_ceiling(requested, installed);
        let mut pick = None;
        kit::combo_row(ui, 22.0, |ui| {
            kit::combo("deck_limit", 420.0, limit_label(effective), 14.0).show_ui(ui, |ui| {
                for &bytes in &choices {
                    if ui
                        .selectable_label(bytes == effective, limit_label(bytes))
                        .clicked()
                    {
                        pick = Some(bytes);
                    }
                }
            });
        });
        if let Some(bytes) = pick {
            app.prefs.deck_limit_gib = u8::try_from(bytes / GIB).unwrap_or(1);
        }
        note(ui, "Decoded audio for one deck. A longer track is refused with its size; up to 4 GiB, or a quarter of this computer's memory. Applies to the next track loaded.");
        if requested > effective {
            note(
                ui,
                &format!(
                    "Saved as {} GiB; this computer allows {} GiB.",
                    requested / GIB,
                    effective / GIB
                ),
            );
        }
        separator(ui);

        let default = crate::memory_pin::on_by_default(installed);
        let mut keep = app.prefs.keep_tracks_in_memory.unwrap_or(default);
        if toggle(ui, &mut keep, KEEP_LABEL) {
            app.prefs.keep_tracks_in_memory = (keep != default).then_some(keep);
        }
        note(
            ui,
            if cfg!(target_os = "macos") {
                "macOS keeps decoded audio in memory without locking it; the setting is kept for other computers."
            } else {
                "Locks each loaded deck's and sampler pad's audio in RAM so the system cannot page it out during a set, up to a quarter of memory. Off unless you turn it on. If the system refuses, the track still loads and plays; the app log says why, once."
            },
        );
        separator(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_buffers_count_once_and_a_busy_deck_is_skipped_without_waiting() {
        let shared = Arc::new(vec![0u8; 100]);
        let decks: Vec<Arc<Mutex<Option<Arc<Vec<u8>>>>>> = [
            Some(shared.clone()),
            Some(Arc::new(vec![0; 30])),
            Some(shared),
            None,
        ]
        .into_iter()
        .map(|deck| Arc::new(Mutex::new(deck)))
        .collect();
        let bytes = |deck: &Option<Arc<Vec<u8>>>| -> Vec<(usize, u64)> {
            arc_bytes(deck, |v| v.len() as u64).into_iter().collect()
        };
        assert_eq!(distinct(&decks, bytes), (130, false));
        let held = decks[1].lock();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker_decks = decks.clone();
        std::thread::spawn(move || {
            sender
                .send(distinct(&worker_decks, |deck: &Option<Arc<Vec<u8>>>| {
                    arc_bytes(deck, |v| v.len() as u64).into_iter().collect()
                }))
                .unwrap();
        });
        let result = receiver.recv_timeout(Duration::from_secs(2));
        drop(held);
        assert_eq!(result.unwrap(), (100, true));
    }

    #[test]
    fn the_limit_choices_read_as_size_and_minutes() {
        assert_eq!(
            limit_label(GIB),
            "1 GiB · about 50 min at 44.1 kHz, 23 min at 96 kHz"
        );
        assert_eq!(
            limit_label(4 * GIB),
            "4 GiB · about 202 min at 44.1 kHz, 93 min at 96 kHz"
        );
    }

    #[test]
    fn search_finds_both_memory_settings_on_the_audio_page() {
        use crate::prefs_rb::Mode;
        for mode in [Mode::Export, Mode::Performance] {
            for label in [LIMIT_LABEL, KEEP_LABEL] {
                assert_eq!(
                    super::super::search_settings(label, mode),
                    vec![(5, 0, label.to_string())]
                );
            }
        }
    }
}
