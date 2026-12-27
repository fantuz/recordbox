//! #60: the interface's per-frame deck hand-off and sampler pad display must not wait for a
//! deck or the sampler while the audio callback (or any other thread) holds it.

use super::*;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Whether this is the child process that runs the named test, alone, with its own empty
/// profile and engine globals (the parent only checks that it passed).
fn in_child(test: &str) -> bool {
    const CHILD: &str = "RECORDBOX_FRAME_PUBLISH_FIXTURE";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let profile = tempfile::tempdir().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, "1")
        .env("PREPDECK_DATA", profile.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    eprint!(
        "{}",
        stderr
            .lines()
            .filter(|l| l.contains("waited") || l.contains("locks"))
            .map(|l| format!("{l}\n"))
            .collect::<String>()
    );
    false
}

fn isolated(test: &str) -> Option<App> {
    if !in_child(test) {
        return None;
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
    Some(app)
}

/// Hold `deck` from another thread for `hold`, starting before this returns.
fn hold_deck(
    deck: Arc<parking_lot::Mutex<crate::audio::PlayState>>,
    hold: Duration,
) -> std::thread::JoinHandle<()> {
    let (tx, rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = deck.lock();
        tx.send(()).unwrap();
        std::thread::sleep(hold);
    });
    rx.recv().unwrap();
    holder
}

#[test]
fn an_unchanged_frame_never_waits_for_a_busy_deck_and_changes_still_arrive() {
    const TEST: &str = "player_ext::frame_publish_tests::an_unchanged_frame_never_waits_for_a_busy_deck_and_changes_still_arrive";
    let Some(mut app) = isolated(TEST) else {
        return;
    };
    assert_eq!(app.deck_count(), 2);
    app.px.mix[0].fader = 0.8;
    app.publish_frame_controls();
    // 100 frames with nothing changed take no deck lock at all.
    FRAME_DECK_LOCKS.with(|n| n.set(0));
    for _ in 0..100 {
        app.publish_frame_controls();
    }
    let locks = FRAME_DECK_LOCKS.with(|n| n.get());
    // Another thread (the audio callback, a controller) holds deck 1, and hidden deck 4.
    let hold = Duration::from_millis(300);
    let busy = hold_deck(app.player.decks[0].clone(), hold);
    let hidden = hold_deck(app.player.decks[3].clone(), hold);
    let started = Instant::now();
    app.publish_frame_controls();
    app.put_away_hidden_decks();
    let waited = started.elapsed();
    busy.join().unwrap();
    hidden.join().unwrap();
    eprintln!("unchanged frames: {locks} deck locks in 100 frames; a frame with deck 1 and hidden deck 4 held waited {waited:?}");
    assert_eq!(locks, 0, "unchanged frames took deck locks");
    assert!(
        waited < Duration::from_millis(100),
        "an unchanged frame waited {waited:?} for a busy deck"
    );

    // A changed control arrives on the next frame, and a hidden deck is still put away.
    app.px.mix[0].fader = 0.3;
    app.player.decks[3].lock().playing = true;
    app.publish_frame_controls();
    app.put_away_hidden_decks();
    let curve = app.prefs.ch_fader_curve;
    assert_eq!(
        app.player.decks[0].lock().ch_fader,
        crate::mixer::channel_fader_gain(0.3, curve)
    );
    assert!(!app.player.decks[3].lock().playing);
}

#[test]
fn sampler_pads_show_their_state_without_the_engine_lock() {
    if !in_child(
        "player_ext::frame_publish_tests::sampler_pads_show_their_state_without_the_engine_lock",
    ) {
        return;
    }
    *crate::sampler::SAMPLER.lock() = Some(Box::new(crate::sampler::Engine::new()));
    let ready = [true; 8];
    let _ = crate::sampler::pads_playing(0, 0, ready);
    let (tx, rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _engine = crate::sampler::SAMPLER.lock();
        tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
    });
    rx.recv().unwrap();
    let started = Instant::now();
    let pads = crate::sampler::pads_playing(0, 0, ready);
    let seq = crate::sampler::seq_display();
    let waited = started.elapsed();
    holder.join().unwrap();
    eprintln!("sampler pads and SEQ. CALL with the engine held waited {waited:?}");
    assert_eq!(pads, [false; 8]);
    assert!(!seq.2);
    assert!(
        waited < Duration::from_millis(100),
        "the pad display waited {waited:?} for the sampler"
    );
}
