//! #130: a panic in interface code is contained (the frame is skipped, playback and the
//! controllers go on). Code that works on another deck runs inside `with_deck`, which puts that
//! deck in place as the active one; a panic there must not leave it in place, or the keyboard,
//! the browser and LOAD act on a deck the DJ did not choose for the rest of the set.

use super::*;

fn in_child(test: &str) -> bool {
    const CHILD: &str = "RECORDBOX_WITH_DECK_PANIC_TEST";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let profile = tempfile::tempdir().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .env("PREPDECK_DATA", profile.path())
        .env("PREPDECK_MIDI", "off")
        .env_remove("RECORDBOX_FRAME_STATS")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    false
}

#[test]
fn a_contained_panic_on_another_deck_leaves_the_chosen_deck_active() {
    if !in_child(
        "player_ext::with_deck_panic_tests::a_contained_panic_on_another_deck_leaves_the_chosen_deck_active",
    ) {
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
    // Performance with four decks; the DJ works on deck 2 with Q on and a 4-beat loop size,
    // deck 3 has Q off and an 8-beat loop size.
    app.prefs.app_mode = 1;
    app.activate_deck(2);
    app.prefs.quantize = false;
    app.prefs.loop_beats = 8.0;
    app.activate_deck(1);
    app.prefs.quantize = true;
    app.prefs.loop_beats = 4.0;
    let chosen = std::sync::Arc::clone(&app.player.decks[1]);
    // Painting deck 3 panics; the frame's containment catches it (`applog::catch_ui_panic`).
    let failed = crate::applog::catch_ui_panic(|| {
        app.with_deck(2, |app| {
            assert!(!app.prefs.quantize);
            panic!("injected fault while painting deck 3");
        })
    });
    assert!(failed, "the injected panic reached the frame's containment");
    assert_eq!(
        app.px.active, 1,
        "the active deck moved to the one that panicked"
    );
    assert!(std::sync::Arc::ptr_eq(&app.player.state, &chosen));
    assert!(app.prefs.quantize && app.prefs.loop_beats == 4.0);
    // The deck that panicked keeps its own settings for the next frame.
    let deck_3 = app.with_deck(2, |app| (app.prefs.quantize, app.prefs.loop_beats));
    assert_eq!(deck_3, (false, 8.0));
    assert_eq!(app.px.active, 1);
}
