//! The `midi-leds` thread: engine lamp feedback when no interface frame has sent it, and,
//! without a frame, the presses and BEAT SYNC followers that would otherwise wait for one
//! (#117). A panic in one pass is contained and the thread keeps running (#128).

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use super::{Hub, UiEvent, CONTROLLER_PANICS};

/// Cover a missed UI feedback period and keep the engine lamps running at about 30 Hz
/// while minimised. Avoid duplicate sends during normal redraws.
const FEEDBACK_MS: u64 = 33;

/// Start the thread for `hub`. It ends once the hub has been dropped.
pub(super) fn spawn(
    hub: &Arc<Hub>,
    queue: crossbeam_channel::Receiver<UiEvent>,
) -> std::io::Result<JoinHandle<()>> {
    spawn_with(
        Arc::downgrade(hub),
        Duration::from_millis(FEEDBACK_MS),
        Hub::engine_outputs,
        move |h: &Hub| {
            // No frame: presses and BEAT SYNC followers stop waiting for one, and the FX
            // lamps follow the Beat FX switch owner (#117).
            h.drain_hidden(&queue);
            h.refresh_followers();
            h.fx_switch_lamps();
        },
    )
}

/// The thread itself, with its period and its two passes given, so a test can drive a panic
/// on the real thread.
fn spawn_with(
    hub: Weak<Hub>,
    period: Duration,
    engine: impl Fn(&Hub) + Send + 'static,
    hidden: impl Fn(&Hub) + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    let period_ms = period.as_millis() as u64;
    std::thread::Builder::new()
        .name("midi-leds".into())
        .spawn(move || {
            crate::live_env::raise_control_priority();
            loop {
                std::thread::sleep(period);
                let Some(h) = hub.upgrade() else { return };
                let now = h.born.elapsed().as_millis() as u64;
                if now.saturating_sub(h.ui_seen_ms.load(Relaxed)) >= period_ms
                // The lights keep their thread after a panic in one refresh (#128).
                && crate::applog::catch_controller_panic(|| engine(&h))
                {
                    CONTROLLER_PANICS.fetch_add(1, Relaxed);
                }
                // No frame: presses and BEAT SYNC followers stop waiting for one (#117).
                if h.ui_absent() && crate::applog::catch_controller_panic(|| hidden(&h)) {
                    CONTROLLER_PANICS.fetch_add(1, Relaxed);
                }
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::PlayState;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Instant;

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Like the other feedback threads' tests (#128): panics on the real `midi-leds` thread,
    /// in the lamp refresh and in the work done without a frame, are counted and the thread
    /// keeps refreshing. It still ends when the hub goes.
    #[test]
    fn a_panicking_lamp_refresh_keeps_the_midi_leds_thread_running() {
        let temp = tempfile::tempdir().unwrap();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _events) = Hub::new(decks, temp.path().join("owned"), true);
        let (refreshes, hidden_passes) =
            (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let before = CONTROLLER_PANICS.load(Relaxed);
        let thread = spawn_with(
            Arc::downgrade(&hub),
            Duration::from_millis(2),
            {
                let refreshes = refreshes.clone();
                // The first two refreshes panic, as a fault while computing a lamp would.
                move |_: &Hub| {
                    if refreshes.fetch_add(1, SeqCst) < 2 {
                        panic!("injected lamp refresh fault");
                    }
                }
            },
            {
                let hidden_passes = hidden_passes.clone();
                move |_: &Hub| {
                    if hidden_passes.fetch_add(1, SeqCst) == 0 {
                        panic!("injected fault without a frame");
                    }
                }
            },
        )
        .unwrap();
        assert_eq!(thread.thread().name(), Some("midi-leds"));
        wait_until("the lamps refresh again after the panics", || {
            refreshes.load(SeqCst) >= 6
        });
        // No frame ever drained the queue, so the hidden-window work runs too, after its panic.
        wait_until("the work without a frame runs again", || {
            hidden_passes.load(SeqCst) >= 3
        });
        assert!(
            CONTROLLER_PANICS.load(Relaxed) >= before + 3,
            "each contained panic is counted for the interface's notice"
        );
        assert!(!thread.is_finished(), "the thread survived its panics");
        drop(hub);
        wait_until("the thread ends with its hub", || thread.is_finished());
        assert!(thread.join().is_ok(), "no panic left the thread");
    }
}
