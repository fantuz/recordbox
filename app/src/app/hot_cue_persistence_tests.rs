use super::{App, Cue, CueKind, Track};
use anyhow::{ensure, Result};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod first_analysis;
mod keyboard;

// Set PREPDECK_DATA only in a child process so that opening an App cannot touch another test's library.
pub(super) fn isolated(test: &str, run: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    const CHILD: &str = "RECORDBOX_HOT_CUE_TEST";
    let name = test.split_once("::").unwrap().1;
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return run(Path::new(&std::env::var_os("PREPDECK_DATA").unwrap()));
    }
    let profile = tempfile::tempdir()?;
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .env("PREPDECK_DATA", profile.path())
        .env("PREPDECK_MIDI", "off")
        .env_remove("RECORDBOX_FRAME_STATS")
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    ensure!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn open_app() -> App {
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    app.prefs.stems_auto_separate = false;
    app.prefs.vocal_analysis = false;
    app.prefs.phrase_analysis = false;
    app.reload_all();
    app
}

fn add_track(app: &mut App, path: &Path) -> Result<i64> {
    crate::demo::write_wav(path, 44_100, &vec![0.1; 8 * 44_100 * 2])?;
    let id = app.db.insert_track(&Track {
        path: path.to_str().unwrap().into(),
        duration: 8.0,
        analyzed: 1,
        ..Default::default()
    })?;
    app.reload_tracks();
    Ok(id)
}

fn load(app: &mut App, deck: u8, track: i64) {
    app.activate_deck(deck);
    app.load_track_here(track);
    let started = Instant::now();
    while app.deck.loading.is_some() {
        app.poll_load();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "track {track} never finished loading on deck {deck}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(app.deck.track, Some(track));
    assert!(app.deck.audio.is_some());
}

// Undo/Redo can allocate new SQLite row IDs. Compare every persisted cue field other than the ID.
fn cue_data(cues: &[Cue]) -> serde_json::Value {
    let mut cues = cues.to_vec();
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    for cue in &mut cues {
        cue.id = 0;
    }
    serde_json::to_value(cues).unwrap()
}

fn assert_track_cues(app: &App, track: i64, expected: &[Cue]) -> Result<()> {
    let expected_data = cue_data(expected);
    let saved = app.db.cues(track)?;
    assert_eq!(cue_data(&saved), expected_data, "saved cues");
    for n in [0, 1] {
        let deck = app.deck_of(n);
        assert_eq!(deck.track, Some(track));
        assert_eq!(cue_data(&deck.cues), expected_data, "deck {n}");
        for cue in &deck.cues {
            assert!(
                saved.iter().any(|s| s.id == cue.id && s.start == cue.start),
                "deck {n} holds a stale cue ID"
            );
        }
    }
    let mut positions = app.hot_positions.get(&track).cloned().unwrap_or_default();
    let mut hot: Vec<_> = expected
        .iter()
        .filter(|c| c.kind == CueKind::Hot)
        .map(|c| (c.start, c.slot, c.color))
        .collect();
    positions.sort_by(|a, b| a.0.total_cmp(&b.0));
    hot.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(positions, hot);
    assert_eq!(
        app.cue_counts.get(&track).copied().unwrap_or_default(),
        (hot.len(), expected.len() - hot.len())
    );
    Ok(())
}

#[test]
fn hot_cue_can_be_cleared_recreated_and_reloaded_on_both_decks() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::hot_cue_can_be_cleared_recreated_and_reloaded_on_both_decks"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("edited.wav"))?;
            let other = add_track(&mut app, &dir.join("untouched.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.seek(1.25);
            app.hot_cue_down(0);
            let saved = app.db.cues(track)?;
            assert_eq!(saved.len(), 1);
            assert_eq!(
                (saved[0].kind, saved[0].slot, saved[0].start),
                (CueKind::Hot, 0, 1.25)
            );
            assert_track_cues(&app, track, &saved)?;

            // Simulate older/imported rows written after the decks loaded. Undo must capture
            // that database state, including the second A and the other cues' metadata.
            let cue = &saved[0];
            app.db.save_cue(&Cue {
                id: 0,
                start: 2.0,
                end: Some(3.0),
                comment: "second A".into(),
                ..cue.clone()
            })?;
            app.db.save_cue(&Cue {
                id: 0,
                slot: 1,
                start: 4.0,
                color: 3,
                comment: "keep B".into(),
                ..cue.clone()
            })?;
            app.db.save_cue(&Cue {
                id: 0,
                kind: CueKind::Memory,
                slot: -1,
                start: 0.5,
                end: Some(1.0),
                active_loop: true,
                comment: "memory loop".into(),
                ..cue.clone()
            })?;
            app.db.save_cue(&Cue {
                id: 0,
                track_id: other,
                ..cue.clone()
            })?;
            let original = app.db.cues(track)?;
            let untouched = app.db.cues(other)?;
            let cleared: Vec<_> = original
                .iter()
                .filter(|c| c.kind != CueKind::Hot || c.slot != 0)
                .cloned()
                .collect();

            app.activate_deck(0);
            let before_clear = app.undo_len();
            app.clear_hot_cue(0);
            assert_track_cues(&app, track, &cleared)?;
            app.clear_hot_cue(0);
            assert_eq!(
                app.undo_len(),
                before_clear + 1,
                "one Undo step for the entire occupied slot"
            );
            app.undo_edit();
            assert_track_cues(&app, track, &original)?;
            app.redo_edit();
            assert_track_cues(&app, track, &cleared)?;

            load(&mut app, 1, track);
            assert_track_cues(&app, track, &cleared)?;
            app.seek(5.5);
            app.hot_cue_down(0);
            let mut recreated = cleared.clone();
            recreated.push(Cue {
                start: 5.5,
                ..cue.clone()
            });
            assert_track_cues(&app, track, &recreated)?;
            app.undo_edit();
            assert_track_cues(&app, track, &cleared)?;
            app.redo_edit();
            assert_track_cues(&app, track, &recreated)?;
            drop(app);

            let mut reopened = open_app();
            load(&mut reopened, 0, track);
            load(&mut reopened, 1, track);
            assert_track_cues(&reopened, track, &recreated)?;
            assert_eq!(cue_data(&reopened.db.cues(other)?), cue_data(&untouched));
            Ok(())
        },
    )
}

#[test]
fn hot_p_edits_persist_without_changing_hot_h() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::hot_p_edits_persist_without_changing_hot_h"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("second-bank.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.set_hot_cue_at(7, 1.0);
            let first_bank = app.db.cues(track)?;
            assert_eq!(first_bank.len(), 1);
            assert_eq!(first_bank[0].slot, 7);
            app.seek(3.0);
            app.hot_cue_down(15);
            let saved = app.db.cues(track)?;
            let hot_p = saved.iter().find(|c| c.slot == 15).unwrap();
            assert_eq!((hot_p.kind, hot_p.start), (CueKind::Hot, 3.0));
            assert_track_cues(&app, track, &[first_bank[0].clone(), hot_p.clone()])?;

            app.activate_deck(0);
            app.set_hot(15, 4.0, Some(5.0));
            let edited = app.db.cues(track)?;
            let hot_loop = edited.iter().find(|c| c.slot == 15).unwrap();
            assert_eq!((hot_loop.start, hot_loop.end), (4.0, Some(5.0)));
            assert_track_cues(&app, track, &[first_bank[0].clone(), hot_loop.clone()])?;
            app.delete_cue(hot_loop.id);
            assert_track_cues(&app, track, &first_bank)?;
            app.undo_edit();
            assert_track_cues(&app, track, &edited)?;
            app.redo_edit();
            assert_track_cues(&app, track, &first_bank)?;
            app.undo_edit();
            let undo = app.undo_len();
            for invalid in [-1, 16] {
                app.set_hot_cue_at(invalid, 6.0);
                app.clear_hot_cue(invalid);
            }
            assert_eq!(app.undo_len(), undo);
            assert_track_cues(&app, track, &edited)?;
            drop(app);

            let mut reopened = open_app();
            load(&mut reopened, 0, track);
            load(&mut reopened, 1, track);
            assert_track_cues(&reopened, track, &edited)
        },
    )
}

#[test]
fn player_edits_preserve_omitted_second_bank_cues_on_both_decks() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::player_edits_preserve_omitted_second_bank_cues_on_both_decks"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("player-edits.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.set_hot_cue_at(7, 1.0);
            app.set_hot_cue_at(8, 2.0);
            app.set_hot(15, 4.0, Some(5.0));
            let original = app.db.cues(track)?;
            let hot_i = original.iter().find(|c| c.slot == 8).unwrap().clone();
            let hot_p = original.iter().find(|c| c.slot == 15).unwrap().clone();
            let memory = Cue {
                id: 0,
                track_id: track,
                kind: CueKind::Memory,
                slot: -1,
                start: 3.0,
                end: None,
                color: 0,
                comment: "player cue".into(),
                active_loop: false,
            };
            app.track_mut(track).unwrap().analyzed = 3;
            app.apply_player_cues(track, std::slice::from_ref(&memory))?;
            assert_track_cues(&app, track, &[hot_i.clone(), hot_p.clone(), memory])?;
            assert!(app
                .db
                .cues(track)?
                .iter()
                .any(|c| c.id == hot_p.id && c.slot == 15));
            assert_eq!(
                app.cleared_analysis_hot_slots[&track],
                std::collections::HashSet::from([7])
            );

            // An explicit P replaces that slot only. An absent memory cue is removed.
            let moved = Cue {
                id: 0,
                start: 6.0,
                end: Some(7.0),
                ..hot_p
            };
            app.apply_player_cues(track, std::slice::from_ref(&moved))?;
            let expected = [hot_i, moved];
            assert_track_cues(&app, track, &expected)?;
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_player_insert BEFORE INSERT ON cues
             BEGIN SELECT RAISE(ABORT, 'rejected player change'); END;",
            )?;
            assert!(app.apply_player_cues(track, &expected).is_err());
            assert_track_cues(&app, track, &expected)
        },
    )
}

#[test]
fn a_failed_hot_cue_write_preserves_the_saved_slot_both_decks_and_undo() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::a_failed_hot_cue_write_preserves_the_saved_slot_both_decks_and_undo"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("rollback.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.seek(2.5);
            app.hot_cue_down(0);
            let original = app.db.cues(track)?;
            assert_eq!(original.len(), 1);
            let undo = app.undo_len();

            // The old slot has already been deleted when this insert fails.
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_hot_insert BEFORE INSERT ON cues
            WHEN NEW.kind = 1 BEGIN SELECT RAISE(ABORT, 'simulated hot cue insert failure'); END;",
            )?;
            app.toasts.clear();
            app.set_hot_cue_at(0, 6.0);
            assert!(
                app.toasts.iter().any(|t| t.error),
                "the failed replacement should be visible"
            );
            assert_eq!(app.undo_len(), undo);
            assert_track_cues(&app, track, &original)?;

            app.db.conn.execute_batch("PRAGMA query_only=ON")?;
            app.toasts.clear();
            app.clear_hot_cue(0);
            assert!(
                app.toasts.iter().any(|t| t.error),
                "the rejected clear should be visible"
            );
            assert_eq!(app.undo_len(), undo);
            assert_track_cues(&app, track, &original)?;
            Ok(())
        },
    )
}

#[test]
fn rejected_cue_edits_keep_saved_cues_and_history() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::rejected_cue_edits_keep_saved_cues_and_history"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("cue_edits.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.seek(1.0);
            app.hot_cue_down(0);
            app.deck.cue_point = 4.0;
            app.memory_set();
            let original = app.db.cues(track)?;
            let hot = original.iter().find(|c| c.kind == CueKind::Hot).unwrap();
            let memory = original.iter().find(|c| c.kind == CueKind::Memory).unwrap();
            let history = (app.undo.len(), app.redo.len());
            assert_track_cues(&app, track, &original)?;

            // An ignored write reports SQLite success with no affected rows.
            app.db.conn.execute_batch(
                "CREATE TEMP TRIGGER reject_cue_update BEFORE UPDATE ON cues
                 BEGIN SELECT RAISE(IGNORE); END;
                 CREATE TEMP TRIGGER reject_cue_insert BEFORE INSERT ON cues
                 BEGIN SELECT RAISE(IGNORE); END;
                 CREATE TEMP TRIGGER reject_cue_delete BEFORE DELETE ON cues
                 BEGIN SELECT RAISE(IGNORE); END;",
            )?;
            app.toasts.clear();
            let edited = Cue {
                comment: "new comment".into(),
                ..hot.clone()
            };
            app.update_cue(edited.clone());
            assert_track_cues(&app, track, &original)?;

            app.deck.cue_drag = Some((hot.id, app.deck.cues.clone(), 0.0));
            app.deck
                .cues
                .iter_mut()
                .find(|c| c.id == hot.id)
                .unwrap()
                .start = 2.0;
            app.commit_cue_drag(false);
            assert!(app.deck.cue_drag.is_none());
            assert_track_cues(&app, track, &original)?;

            app.deck.cue_point = 6.0;
            app.memory_set();
            app.delete_cue(memory.id);
            assert_track_cues(&app, track, &original)?;
            assert_eq!((app.undo.len(), app.redo.len()), history);
            for prefix in [
                "Could not edit cue",
                "Could not move cue",
                "Could not add memory cue",
                "Could not remove cue",
            ] {
                assert!(
                    app.toasts
                        .iter()
                        .any(|t| t.error && t.text.starts_with(prefix)),
                    "missing error for {prefix}"
                );
            }

            app.db
                .conn
                .execute_batch("DROP TRIGGER reject_cue_update;")?;
            app.update_cue(edited.clone());
            assert_track_cues(&app, track, &[memory.clone(), edited])?;
            assert_eq!(app.undo.len(), history.0 + 1);
            Ok(())
        },
    )
}

#[test]
fn cue_undo_and_redo_can_retry_after_a_partial_restore_fails() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::cue_undo_and_redo_can_retry_after_a_partial_restore_fails"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("retry.wav"))?;
            load(&mut app, 0, track);
            load(&mut app, 1, track);
            app.seek(1.0);
            app.hot_cue_down(0);
            let only_a = app.db.cues(track)?;
            app.seek(4.0);
            app.hot_cue_down(1);
            let both = app.db.cues(track)?;
            assert_eq!((only_a.len(), both.len()), (1, 2));

            // Undo must reinsert A after deleting both rows. Redo then reinserts A before reaching B.
            for (operation, failing_slot, before, after) in [
                (App::undo_edit as fn(&mut App), 0, &both, &only_a),
                (App::redo_edit, 1, &only_a, &both),
            ] {
                let saved_rows = serde_json::to_value(app.db.cues(track)?)?;
                let history = (app.undo.len(), app.redo.len());
                app.db.conn.execute_batch(&format!(
                    "CREATE TEMP TRIGGER reject_cue_restore BEFORE INSERT ON cues WHEN NEW.slot = {failing_slot}
                 BEGIN SELECT RAISE(ABORT, 'simulated cue restore failure'); END;"
                ))?;
                app.toasts.clear();
                operation(&mut app);
                assert!(
                    app.toasts.iter().any(|t| t.error),
                    "the rejected restore should be visible"
                );
                assert_eq!((app.undo.len(), app.redo.len()), history);
                assert_eq!(
                    serde_json::to_value(app.db.cues(track)?)?,
                    saved_rows,
                    "rollback must preserve row IDs"
                );
                assert_track_cues(&app, track, before)?;

                app.db
                    .conn
                    .execute_batch("DROP TRIGGER reject_cue_restore")?;
                operation(&mut app);
                assert_track_cues(&app, track, after)?;
            }
            Ok(())
        },
    )
}

#[test]
fn midi_active_loop_survives_reload_and_brake_follows_the_selected_side() -> Result<()> {
    use crate::midi::{apply, registry, Hub};
    use crate::midi_map::Val;
    isolated(
        concat!(
            module_path!(),
            "::midi_active_loop_survives_reload_and_brake_follows_the_selected_side"
        ),
        |dir| {
            let mut app = open_app();
            let track = add_track(&mut app, &dir.join("loop.wav"))?;
            app.db.save_cue(&Cue {
                id: 0,
                track_id: track,
                kind: CueKind::Memory,
                slot: -1,
                start: 1.0,
                end: Some(1.5),
                color: 0,
                comment: String::new(),
                active_loop: false,
            })?;
            app.set_app_mode(1);
            load(&mut app, 0, track);
            let (hub, _) = Hub::new(app.player.decks.clone(), dir.to_path_buf(), false);
            let active_loop = registry().by_name("ActiveLoop").unwrap();
            app.deck.cue_point = 2.0;
            apply(
                &mut app,
                &hub,
                "fixture",
                active_loop,
                1,
                Val::On(true, 127),
                false,
                0,
            );
            assert!(!app.db.cues(track)?[0].active_loop);
            app.deck.cue_point = 1.0;
            apply(
                &mut app,
                &hub,
                "fixture",
                active_loop,
                1,
                Val::On(true, 127),
                false,
                0,
            );
            assert!(app.db.cues(track)?[0].active_loop);
            assert!(app.deck.cues[0].active_loop);

            let original_left = app.prefs.rb.brake[0];
            let brake = registry().by_name("VinylAdjustBrake.Right").unwrap();
            apply(&mut app, &hub, "fixture", brake, 0, Val::Raw(127), false, 0);
            assert_eq!(app.prefs.rb.brake, [original_left, u8::MAX]);
            assert_eq!(app.prefs.rb.brake, app.prefs.deck.vinyl_brake);
            app.save_prefs();
            drop(app);
            let reopened = open_app();
            assert!(reopened.db.cues(track)?[0].active_loop);
            assert_eq!(reopened.prefs.rb.brake, [original_left, u8::MAX]);
            Ok(())
        },
    )
}
