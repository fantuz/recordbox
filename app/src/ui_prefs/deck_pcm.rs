//! An explicit, lightweight snapshot of deck PCM lengths. Never polls the player.
use crate::audio::Player;
use eframe::egui::{self, Ui};
use parking_lot::Mutex;
use std::sync::Arc;

const MIB: usize = 1024 * 1024;
const GIB: usize = 1024 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reading {
    Loaded(usize),
    Shared(usize),
    Empty,
    Busy,
}

fn collect<T, A, const N: usize>(
    decks: &[Arc<Mutex<T>>; N],
    audio: impl Fn(&T) -> Option<&Arc<A>>,
    samples: impl Fn(&A) -> usize,
) -> [Reading; N] {
    // Weak identities prevent address reuse during sampling without retaining
    // decoded audio or locking more than one deck at a time.
    let mut seen = [const { None }; N];
    std::array::from_fn(|i| {
        let Some(deck) = decks[i].try_lock() else {
            return Reading::Busy;
        };
        let Some(pcm) = audio(&deck) else {
            return Reading::Empty;
        };
        let key = Arc::downgrade(pcm);
        if let Some(owner) = seen[..i]
            .iter()
            .position(|old| old.as_ref().is_some_and(|prev| key.ptr_eq(prev)))
        {
            return Reading::Shared(owner + 1);
        }
        seen[i] = Some(key);
        Reading::Loaded(samples(pcm))
    })
}

fn total(decks: &[Reading]) -> String {
    let samples = decks.iter().fold(0usize, |sum, deck| match deck {
        Reading::Loaded(count) => sum.saturating_add(*count),
        _ => sum,
    });
    let qualifier = if decks.contains(&Reading::Busy) {
        " (busy decks excluded)"
    } else {
        ""
    };
    format!("Distinct deck PCM · {}{qualifier}", pcm_size(samples))
}

fn pcm_size(samples: usize) -> String {
    let bytes = samples.saturating_mul(std::mem::size_of::<f32>());
    let mib = bytes as f64 / MIB as f64;
    if bytes != 0 && mib < 0.01 {
        "<0.01 MiB".into()
    } else {
        format!("{mib:.2} MiB")
    }
}

fn ceiling_label(bytes: usize) -> String {
    let units = if bytes >= GIB && bytes % GIB == 0 {
        format!("{} GiB", bytes / GIB)
    } else {
        format!("{:.2} MiB", bytes as f64 / MIB as f64)
    };
    format!("Whole-track decode ceiling: {units} of PCM per decode, not per process.")
}

struct Snapshot {
    at: String,
    decks: [Reading; 4],
}

fn readout(ui: &mut Ui, ceiling: usize, capture: impl FnOnce() -> [Reading; 4]) -> egui::Rect {
    let id = ui.id().with("deck_pcm_snapshot");
    let button = ui.button("Sample loaded decks");
    if button.clicked() {
        let decks = capture();
        let at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        ui.data_mut(|data| data.insert_temp(id, Arc::new(Snapshot { at, decks })));
    }
    ui.label(ceiling_label(ceiling));
    ui.label("One-time estimates from the number of loaded stereo float samples. Excludes allocation overhead, stems, and other buffers. Decks can share the same PCM.");
    if let Some(snapshot) = ui.data(|data| data.get_temp::<Arc<Snapshot>>(id)) {
        ui.label(format!(
            "Sampled at {} (local time). Sample again for current values.",
            snapshot.at
        ));
        ui.label(total(&snapshot.decks));
        for (i, reading) in snapshot.decks.iter().enumerate() {
            let detail = match reading {
                Reading::Loaded(samples) => pcm_size(*samples),
                Reading::Shared(owner) => format!("Shares PCM with deck {owner}"),
                Reading::Empty => "No decoded audio loaded".into(),
                Reading::Busy => "Busy; sample again".into(),
            };
            ui.label(format!("Deck {} · {detail}", i + 1));
        }
    }
    button.rect
}

pub(super) fn panel(ui: &mut Ui, player: &Player) {
    // Preferences > Audio > Memory, "Longest track a deck may load".
    let ceiling = usize::try_from(crate::memory_budget::deck_ceiling()).unwrap_or(usize::MAX);
    readout(ui, ceiling, || {
        collect(
            &player.decks,
            |deck| deck.audio.as_ref(),
            |audio| audio.samples.len(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{
        pos2, vec2, CentralPanel, Context, Event, Modifiers, PointerButton, RawInput, Rect,
    };
    use std::{cell::Cell, sync::mpsc, time::Duration};

    #[test]
    fn loaded_stereo_floats_empty_and_busy_are_distinct_without_waiting() {
        let decks = Arc::new(
            [Some(262_144_usize), Some(48_000), None, Some(2)]
                .map(|value| Arc::new(Mutex::new(value.map(Arc::new)))),
        );
        let busy = decks[1].lock();
        let (sender, receiver) = mpsc::channel();
        let worker_decks = decks.clone();
        let worker = std::thread::spawn(move || {
            sender
                .send(collect(
                    &worker_decks,
                    |value| value.as_ref(),
                    |count| *count,
                ))
                .unwrap();
        });
        let result = receiver.recv_timeout(Duration::from_secs(2));
        // Release before joining even on failure, so a later regression to
        // blocking mutex acquisition fails this test rather than hanging it.
        drop(busy);
        worker.join().unwrap();
        assert_eq!(
            result.unwrap(),
            [
                Reading::Loaded(262_144),
                Reading::Busy,
                Reading::Empty,
                Reading::Loaded(2)
            ]
        );
        assert!(decks.iter().all(|d| d.try_lock().is_some()));
        assert_eq!(pcm_size(262_144), "1.00 MiB");
        assert_eq!(pcm_size(2), "<0.01 MiB");
        assert_eq!(pcm_size(0), "0.00 MiB");
        assert_eq!(
            ceiling_label(GIB),
            "Whole-track decode ceiling: 1 GiB of PCM per decode, not per process."
        );
    }

    #[test]
    fn the_snapshot_counts_shared_pcm_once_and_keeps_no_handles() {
        let shared = Arc::new(262_144usize);
        let decks = [shared.clone(), Arc::new(262_144), shared.clone()]
            .map(|pcm| Arc::new(Mutex::new(pcm)));
        let readings = collect(&decks, |value| Some(value), |n| *n);
        assert_eq!(
            readings,
            [
                Reading::Loaded(262_144),
                Reading::Loaded(262_144),
                Reading::Shared(1)
            ]
        );
        assert_eq!(total(&readings), "Distinct deck PCM · 2.00 MiB");
        assert_eq!(Arc::weak_count(&shared), 0);
        assert_eq!(Arc::strong_count(&shared), 3);
        assert!(total(&[Reading::Busy]).contains("busy decks excluded"));
    }

    #[test]
    fn ui_reads_decks_only_on_explicit_button_click() {
        let ctx = Context::default();
        let calls = Cell::new(0);
        let button = Cell::new(Rect::NOTHING);
        let draw = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(560.0, 350.0))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    button.set(readout(ui, GIB, || {
                        calls.set(calls.get() + 1);
                        [
                            Reading::Loaded(262_144),
                            Reading::Busy,
                            Reading::Empty,
                            Reading::Loaded(2),
                        ]
                    }));
                });
            })
        };
        for _ in 0..3 {
            let _ = draw(vec![]);
        }
        assert_eq!(calls.get(), 0);
        let pos = button.get().center();
        let event = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = draw(vec![Event::PointerMoved(pos), event(true)]);
        let _ = draw(vec![event(false)]);
        assert_eq!(calls.get(), 1);
        let output = draw(vec![]);
        assert_eq!(calls.get(), 1);
        let painted = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(painted.contains("Sampled at "));
        assert!(painted.contains("Deck 1 · 1.00 MiB"));
        assert!(painted.contains("Deck 2 · Busy; sample again"));
        assert!(painted.contains("Deck 3 · No decoded audio loaded"));
    }
}
