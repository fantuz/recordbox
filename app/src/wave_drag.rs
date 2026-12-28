//! Dragging an enlarged waveform with the pointer (the horizontal one in `ui_player.rs`, the
//! horizontal and vertical lanes in `ui_perf_layouts.rs`).
//!
//! A paused deck is moved by seeking, exactly under the pointer. A playing deck in PERFORMANCE
//! mode is held like a touched platter and follows the pointer as a scratch (the platter's own
//! path in the engine, `jog_touch` / `jog_speed`). Seeking a playing deck on every frame let it
//! play forward between frames and snapped it back each frame, which made the waveform jitter
//! and the sound stutter. The waveform follows the pointer's track position during the drag.
//!
//! Ported from Adam Sardo's upstream `wave_drag.rs` at adamsardo/recordbox `fcffc8d` (issue
//! #69). This port preserves the fork's waveform scale at every deck tempo.

use crate::app::App;
use eframe::egui;

pub(crate) struct Drag {
    widget: egui::Id,
    origin_pointer: f32,
    origin_position: f64,
    /// Track seconds at the pointer, used for display while the audio catches up.
    pub(crate) position: f64,
    scratching: bool,
    drawn: bool,
}

pub(crate) fn start(app: &mut App, widget: egui::Id, pointer: f32) {
    finish(app, false);
    let position = app.pos();
    let scratching = can_scratch(app);
    app.deck.wave_drag = Some(Drag {
        widget,
        origin_pointer: pointer,
        origin_position: position,
        position,
        scratching,
        drawn: true,
    });
    if scratching {
        app.jog_touch(true);
    }
}

fn can_scratch(app: &App) -> bool {
    app.performance() && app.playing() && app.deck.audio.is_some()
}

/// The scratch speed for a pointer that moved from `before` to `t` (seconds) over a frame of
/// `dt` seconds while the audio is at `audio`: the pointer's own speed plus a quarter of what
/// the audio is still behind by. (The audio applies a speed one buffer late; correcting all of
/// it at once makes the speed swing back and forth.) A pointer at rest with the audio within
/// 3 ms of it holds the record still.
fn scratch_speed(t: f64, before: f64, audio: f64, dt: f64) -> f64 {
    let dt = if dt.is_finite() {
        dt.clamp(1.0 / 500.0, 1.0 / 20.0)
    } else {
        1.0 / 60.0
    };
    let behind = before - audio;
    if t == before && behind.abs() < 0.003 {
        return 0.0;
    }
    ((t - before) / dt + (0.25 * behind / dt).clamp(-2.0, 2.0)).clamp(-48.0, 48.0)
}

/// Move the waveform drag owned by this lane. Both orientations use the same transport rules.
pub(crate) fn update(
    app: &mut App,
    response: &egui::Response,
    axis: fn(egui::Pos2) -> f32,
    pixels_per_second: f64,
) {
    let Some(drag) = app
        .deck
        .wave_drag
        .as_mut()
        .filter(|drag| drag.widget == response.id)
    else {
        return;
    };
    let (focused, primary_down, pointer_present, dt) = response.ctx.input(|i| {
        (
            i.focused,
            i.pointer.primary_down(),
            i.pointer.latest_pos().is_some(),
            f64::from(i.unstable_dt),
        )
    });
    let released = response.drag_stopped() || !primary_down;
    if !focused || (!released && (!response.dragged() || !pointer_present)) {
        finish(app, false);
        return;
    }
    let before = drag.position;
    if let Some(pointer) = response
        .interact_pointer_pos()
        .filter(|_| pixels_per_second.is_finite() && pixels_per_second > 0.0)
    {
        let target = drag.origin_position
            - f64::from(axis(pointer) - drag.origin_pointer) / pixels_per_second;
        drag.position = target.clamp(0.0, app.deck.duration.max(0.0));
    }
    drag.drawn = true;
    let position = drag.position;
    let was_scratching = drag.scratching;
    app.deck.x.scrub += position - before;
    if released {
        finish(app, true);
        response.ctx.request_repaint();
        return;
    }

    let scratching = can_scratch(app);
    if scratching != was_scratching {
        if let Some(drag) = &mut app.deck.wave_drag {
            drag.scratching = scratching;
        }
        app.jog_touch(scratching);
    }
    if scratching {
        // The root transport schedules subsequent scratch frames at the playback cap.
        app.jog_speed(scratch_speed(position, before, app.pos(), dt), true);
    } else {
        app.seek(position);
        if position != before {
            response.ctx.request_repaint();
        }
    }
}

fn finish(app: &mut App, released: bool) {
    let Some(drag) = app.deck.wave_drag.take() else {
        return;
    };
    let return_to_cue = drag.scratching && app.deck.cue_preview && app.prefs.rb.jog_sampler_mode;
    if drag.scratching {
        app.jog_touch(false);
    }
    if !released || return_to_cue {
        return;
    }
    if !app.playing() {
        let cue = app.quantized(drag.position);
        app.deck.cue_point = cue;
        app.seek(cue);
    } else if !drag.scratching || (drag.position - app.pos()).abs() > 0.004 {
        app.seek(drag.position);
    }
}

/// The waveform can disappear before egui delivers a release, for example on a layout change.
pub(crate) fn release_hidden_decks(app: &mut App) {
    for n in 0..4 {
        if app
            .deck_of_mut(n)
            .wave_drag
            .as_mut()
            .is_some_and(|drag| !std::mem::take(&mut drag.drawn))
        {
            app.with_deck(n, |app| finish(app, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scratch_follows_the_pointer_and_settles_on_it() {
        // A still pointer with the audio on it holds the record.
        assert_eq!(scratch_speed(10.0, 10.0, 10.001, 1.0 / 60.0), 0.0);
        // A pointer moving at normal speed asks for normal speed when the audio keeps up.
        let v = scratch_speed(10.0 + 1.0 / 60.0, 10.0, 10.0, 1.0 / 60.0);
        assert!((v - 1.0).abs() < 1e-9, "{v}");
        // Audio behind the pointer is caught up by a quarter per frame, bounded.
        let behind = scratch_speed(10.0, 10.0, 9.99, 1.0 / 60.0);
        assert!(behind > 0.0 && behind <= 2.0, "{behind}");
        // Very fast throws and degenerate frame times stay within the engine's range.
        assert_eq!(scratch_speed(20.0, 10.0, 10.0, 0.0), 48.0);
        assert_eq!(scratch_speed(0.0, 10.0, 10.0, 1.0), -48.0);
    }

    #[test]
    fn hidden_waveform_releases_its_deck_and_paused_release_lands_at_the_pointer() {
        const CHILD: &str = "RECORDBOX_WAVE_DRAG_FIXTURE";
        if std::env::var_os(CHILD).is_none() {
            let profile = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "wave_drag::tests::hidden_waveform_releases_its_deck_and_paused_release_lands_at_the_pointer", "--nocapture"])
                .env(CHILD, "1")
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
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        app.prefs.app_mode = 1;
        let audio = std::sync::Arc::new(crate::audio::Decoded {
            sr: 1_000,
            samples: vec![0.0; 2_000],
            raw_frames: 1_000,
            damaged: 0,
            truncated: false,
        });
        let widget = egui::Id::new("test waveform");
        app.with_deck(1, |app| {
            app.deck.duration = audio.duration();
            app.deck.audio = Some(audio.clone());
            app.player.state.lock().audio = Some(audio);
            app.player.state.lock().playing = true;
            start(app, widget, 0.0);
            app.deck.wave_drag.as_mut().unwrap().position = 0.25;
        });
        assert_eq!(app.player.decks[1].lock().dk.jog, crate::deck::Jog::Touch);
        release_hidden_decks(&mut app);
        assert!(app.deck_of(1).wave_drag.is_some());
        release_hidden_decks(&mut app);
        assert!(app.deck_of(1).wave_drag.is_none());
        assert_eq!(app.player.decks[1].lock().dk.jog, crate::deck::Jog::None);
        assert!(app.player.decks[1].lock().playing);
        app.with_deck(1, |app| {
            assert_eq!(crate::ui_feel::shown_pos(app), 0.0);
            app.player.state.lock().playing = false;
            start(app, widget, 0.0);
            app.deck.wave_drag.as_mut().unwrap().position = 0.25;
            assert_eq!(crate::ui_feel::shown_pos(app), 0.25);
            finish(app, true);
            assert_eq!(app.pos(), 0.25);
            assert_eq!(app.deck.cue_point, 0.25);
        });
    }
}
