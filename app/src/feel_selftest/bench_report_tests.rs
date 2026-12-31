//! #60, #317: the benchmark's closing report printed a value read under a deck lock inside
//! `eprintln!`, so the lock was held while stderr was written (a Windows console or a
//! redirected file can take milliseconds). Every forced 900-frame bench showed one deck lock
//! timeout in the audio callback, and paced playback, which never reaches the report, none.

use super::write_bench_report;
use crate::app::App;
use std::io::Write;
use std::sync::Arc;

/// Whether this is the child process that runs the named test, alone, with its own empty
/// profile (the parent only checks that it passed).
fn in_child(test: &str) -> bool {
    const CHILD: &str = "RECORDBOX_BENCH_REPORT_TEST";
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

/// Stands in for stderr: on every write it notes any deck whose lock is held at that moment.
struct WatchedOutput {
    decks: [Arc<parking_lot::Mutex<crate::audio::PlayState>>; 4],
    text: Vec<u8>,
    held: Vec<String>,
}

impl Write for WatchedOutput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for (n, deck) in self.decks.iter().enumerate() {
            if deck.try_lock().is_none() {
                self.held.push(format!(
                    "deck {} locked while writing {:?}",
                    n + 1,
                    String::from_utf8_lossy(buf)
                ));
            }
        }
        self.text.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn the_bench_report_never_writes_while_a_deck_is_locked() {
    if !in_child(
        "feel_selftest::bench_report_tests::the_bench_report_never_writes_while_a_deck_is_locked",
    ) {
        return;
    }
    let app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    let mut out = WatchedOutput {
        decks: app.player.decks.clone(),
        text: Vec::new(),
        held: Vec::new(),
    };
    let times: Vec<f32> = (0..900).map(|i| 2.0 + (i % 7) as f32 * 0.25).collect();
    write_bench_report(&app, &times, &mut out);
    let text = String::from_utf8_lossy(&out.text).into_owned();
    eprintln!("{text}");
    assert!(
        text.contains("bench: 900 frames") && text.contains("bench: stems ready false"),
        "{text}"
    );
    assert!(text.contains("lock timeouts"), "{text}");
    assert!(out.held.is_empty(), "{:#?}", out.held);
}
