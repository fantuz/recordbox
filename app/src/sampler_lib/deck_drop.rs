//! A sampler drop follows its destination deck while the file's tags are read.
//! The ordinary folder and playlist importer can keep running independently.

use super::Sample;
use crate::{app::App, model::Track};
use crossbeam_channel::{Receiver, TryRecvError};
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

pub(super) struct Pending {
    // A new load or eject replaces this token, even when reloading the same track.
    deck: Arc<AtomicBool>,
    result: Receiver<Option<Track>>,
}

impl App {
    pub(crate) fn drop_sample_here(&mut self, sample: &Sample) {
        if !self.performance() || !self.can_load_here() {
            return;
        }
        let index = usize::from(self.px.active);
        self.mixx.lib.deck_drops[index] = None;
        // A mixed selection may still start with a collection track.
        if self.track(sample.track_id).is_some() {
            self.load_track_here(sample.track_id);
            return;
        }
        if self.load_registered_sample(&sample.path) || crate::prefs_bridge::import_protected(self)
        {
            return;
        }
        let path = Path::new(&sample.path);
        if !path.is_file() || !crate::audio::has_audio_extension(path) {
            self.toast_err("The sample could not be opened.");
            return;
        }
        self.mixx.lib.deck_drops[index] = Some(Pending {
            deck: self.deck.cancel_work.clone(),
            result: crate::jobs::spawn_import(vec![path.to_owned()], self.ctx.clone()),
        });
    }

    pub(super) fn poll_sample_drops(&mut self) {
        for n in 0..4u8 {
            let index = usize::from(n);
            let Some(pending) = self.mixx.lib.deck_drops[index].take() else {
                continue;
            };
            if !self.performance()
                || n >= self.deck_count()
                || !Arc::ptr_eq(&pending.deck, &self.deck_of(n).cancel_work)
            {
                continue;
            }
            match pending.result.try_recv() {
                Ok(Some(track)) => self.with_deck(n, |app| app.finish_sample_drop(track)),
                Err(TryRecvError::Empty) => self.mixx.lib.deck_drops[index] = Some(pending),
                _ => self.toast_err("The sample could not be opened."),
            }
        }
    }

    /// Return false only for a genuinely new path. An ambiguous Windows alias must
    /// never create a second track or select an arbitrary existing one.
    fn load_registered_sample(&mut self, path: &str) -> bool {
        match self.db.track_by_path_checked(path) {
            Ok(None) => return false,
            Ok(Some(id)) => {
                if self.track(id).is_none() {
                    self.append_tracks(&[id]);
                }
                self.load_track_here(id);
            }
            Err(error) => self.toast_err(format!("Could not look up the sample. {error}")),
        }
        true
    }

    fn finish_sample_drop(&mut self, mut track: Track) {
        // A parallel import or another deck may have added this file in the meantime.
        if !self.can_load_here() || self.load_registered_sample(&track.path) {
            return;
        }
        if crate::prefs_bridge::import_protected(self) {
            return;
        }
        if !Path::new(&track.path).is_file() {
            self.toast_err("The sample could not be opened.");
            return;
        }
        track.autoload_hotcue = self.prefs.hot_cue_auto_load_on_import;
        match self.db.insert_local_file(&track) {
            Ok(id) => {
                self.append_tracks(&[id]);
                // Deck loading already queues analysis for a new track.
                self.load_track_here(id);
            }
            Err(error) => self.toast_err(format!("The sample could not be imported. {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_sampler_lib::{drag_frame, start_drag};
    use eframe::egui::{self, pos2, vec2, Event, PointerButton, Rect};
    use std::time::{Duration, Instant};

    fn finish_pending(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.mixx.lib.deck_drops.iter().any(Option::is_some) {
            assert!(
                Instant::now() < deadline,
                "sample tag reader never finished"
            );
            app.poll_sample_drops();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn sample_import_requires_an_accepted_drop_and_stays_on_its_deck() {
        const CHILD: &str = "RECORDBOX_SAMPLE_DROP_TEST";
        let Some(dir) = std::env::var_os(CHILD) else {
            let profile = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "sampler_lib::deck_drop::tests::sample_import_requires_an_accepted_drop_and_stays_on_its_deck", "--nocapture"])
                .env(CHILD, profile.path())
                .env("PREPDECK_DATA", profile.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        };
        assert_eq!(std::env::var_os("PREPDECK_DATA"), Some(dir.clone()));
        let ctx = egui::Context::default();
        let mut app = App::open_library(
            &ctx,
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: false,
            },
        );
        app.prefs.app_mode = 1;
        app.prefs.stems_auto_separate = false;
        app.prefs.hot_cue_auto_load_on_import = false;
        let sample = |name: &str| {
            let path = Path::new(&dir).join(name);
            crate::demo::write_wav(&path, 44_100, &vec![0.1; 8820]).unwrap();
            Sample {
                id: 1,
                path: path.to_string_lossy().into_owned(),
                name: name.into(),
                mode: super::super::MODE_ONESHOT,
                bpm100: 0,
                duration: 0.1,
                track_id: 0,
                member: 0,
            }
        };
        let first = sample("first.wav");
        let mut known = sample("known.wav");
        known.track_id = app
            .db
            .insert_track(&Track {
                path: known.path.clone(),
                analyzed: 1,
                ..Default::default()
            })
            .unwrap();
        app.append_tracks(&[known.track_id]);
        let (_tx, rx) = crossbeam_channel::bounded(1);
        app.importing = Some(rx.clone());
        app.import_to_playlist = Some(42);
        let rect = Rect::from_min_size(pos2(20.0, 20.0), vec2(100.0, 80.0));
        app.px.sampler.deck_rects[1] = rect;
        let frame = |app: &mut App, events| {
            let input = egui::RawInput {
                events,
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                drag_frame(app, ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.with_deck(1, |a| crate::ui_player2::drop_to_load(a, ui, rect));
                });
            });
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let inside = rect.center();
        let outside = pos2(180.0, 180.0);
        start_drag(&mut app, vec![first.clone(), known.clone()]);
        assert!(app.drag.is_none());
        frame(
            &mut app,
            vec![Event::PointerMoved(inside), button(inside, true)],
        );
        assert!(app.mixx.lib.deck_drops[1].is_none());
        assert!(app.importing.as_ref().unwrap().same_channel(&rx));
        frame(
            &mut app,
            vec![Event::PointerMoved(outside), button(outside, false)],
        );
        frame(&mut app, vec![]);
        assert!(app.mixx.lib.drag.is_none() && app.mixx.lib.deck_drops[1].is_none());
        assert!(app.db.track_by_path(&first.path).is_none());

        start_drag(&mut app, vec![first.clone(), known.clone()]);
        frame(
            &mut app,
            vec![Event::PointerMoved(inside), button(inside, true)],
        );
        frame(&mut app, vec![button(inside, false)]);
        assert!(app.mixx.lib.deck_drops[1].is_some());
        finish_pending(&mut app);
        let id = app.db.track_by_path(&first.path).unwrap();
        assert_eq!(app.deck_of(1).track, Some(id));
        assert_eq!(app.px.active, 0);
        assert!(app.deck.track.is_none());
        assert!(!app.track(id).unwrap().autoload_hotcue);
        assert!(app.importing.as_ref().unwrap().same_channel(&rx));
        assert_eq!(app.import_to_playlist, Some(42));

        // Reuse a track registered by another importer while the reader was running.
        let raced = sample("raced.wav");
        app.drop_sample_here(&raced);
        let existing = app
            .db
            .insert_track(&Track {
                path: raced.path.clone(),
                analyzed: 1,
                ..Default::default()
            })
            .unwrap();
        finish_pending(&mut app);
        assert_eq!(app.deck.track, Some(existing));

        // A later load wins even when the old tag reader has already queued its result.
        let stale = sample("stale.wav");
        app.drop_sample_here(&stale);
        app.load_track_here(known.track_id);
        finish_pending(&mut app);
        assert_eq!(app.deck.track, Some(known.track_id));
        assert!(app.db.track_by_path(&stale.path).is_none());

        app.drop_sample_here(&stale);
        app.prefs.rb.library_protection = true;
        finish_pending(&mut app);
        assert!(app.db.track_by_path(&stale.path).is_none());
        app.prefs.rb.library_protection = false;
        app.drop_sample_here(&stale);
        app.deck.duration = 60.0;
        app.player.state.lock().playing = true;
        app.prefs.deck_load_lock = true;
        finish_pending(&mut app);
        assert_eq!(app.deck.track, Some(known.track_id));
        assert!(app.db.track_by_path(&stale.path).is_none());
    }
}
