//! #117 review: with no window frame, a worker press must not act on interface state that
//! a queued press is about to change, interface-only presses must expire instead of
//! replaying when frames resume, and the hidden-window drain must keep the queue's order.

use super::hidden_replay_tests::two_playing_decks;
use super::*;
use crate::midi_csv::{Kind, Opts, Row};

/// Deck 1's loop, Beat Jump page and pad, Q, SLIP and key shift buttons.
fn review_controller() -> Arc<Device> {
    let mut map = MidiMap::new("Review");
    for (name, code) in [
        ("LoopIn", 0x9010),
        ("Parameter1Right_BeatJump", 0x9021),
        ("PAD2_BeatJump", 0x9022),
        ("Quantize", 0x9023),
        ("Slip", 0x9024),
        ("SemitoneUp", 0x9030),
    ] {
        let row = Row::new(
            name,
            "",
            Kind::Button,
            [None, Some(code), None, None, None],
            [None; 5],
            Opts::default(),
            "",
        );
        map.add_row(&row, true, false);
    }
    Device::mapped("Review", "port".into(), map, false, None)
}

fn press(hub: &Hub, dev: &Arc<Device>, note: u8) {
    hub.input_message(dev, [0x90, note, 127], 0.0, 0, 0);
    hub.input_message(dev, [0x90, note, 0], 0.0, 0, 0);
}

/// The window was hidden after its last frame.
fn hide(app: &mut App, hub: &Arc<Hub>) {
    apply_pending(app, hub);
    std::thread::sleep(Duration::from_millis(HIDDEN_DRAIN_MS + 30));
}

/// Frames resume: drain the queue and publish, as a frame does.
fn restore(app: &mut App, hub: &Arc<Hub>) {
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(app, hub);
    }
    app.push_deck_controls();
}

#[test]
fn a_page_press_reaches_the_next_jump_pad_without_a_frame() {
    const TEST: &str =
        "midi::hidden_order_tests::a_page_press_reaches_the_next_jump_pad_without_a_frame";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let sr = two_playing_decks(&mut app, &hub);
    app.prefs.pads.beat_jump_page[0] = 1;
    *hub.snap.lock() = snapshot(&app);
    let dev = review_controller();
    hide(&mut app, &hub);
    let before = hub.decks[0].lock().pos / sr;
    press(&hub, &dev, 0x21);
    press(&hub, &dev, 0x22);
    // Page 2's second pad jumps 1/8 beat on (62.5 ms at 120 BPM), not page 1's FINE 5 ms.
    let moved = hub.decks[0].lock().pos / sr - before;
    assert!((moved - 0.0625).abs() < 1e-9, "jumped {moved} s");
    restore(&mut app, &hub);
    assert_eq!(app.prefs.pads.beat_jump_page[0], 2);
    assert!(
        (hub.decks[0].lock().pos / sr - before - 0.0625).abs() < 1e-9,
        "nothing replayed"
    );
}

#[test]
fn a_queued_quantize_press_holds_back_a_loop_press_without_a_frame() {
    const TEST: &str =
        "midi::hidden_order_tests::a_queued_quantize_press_holds_back_a_loop_press_without_a_frame";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let sr = two_playing_decks(&mut app, &hub);
    let dev = review_controller();
    let queue = app.midi.rx.as_ref().unwrap().clone();
    hide(&mut app, &hub);
    // Q off, then LOOP IN at 10.3 s: the in point must not take the old Q's SNAP point.
    press(&hub, &dev, 0x23);
    press(&hub, &dev, 0x10);
    hub.drain_hidden(&queue);
    restore(&mut app, &hub);
    assert!(!app.prefs.quantize);
    assert_eq!(
        app.deck.loop_in,
        Some(crate::deck::on_frame(10.3, sr as u32))
    );
}

#[test]
fn interface_only_presses_expire_instead_of_replaying_after_a_hidden_window() {
    const TEST: &str = "midi::hidden_order_tests::interface_only_presses_expire_instead_of_replaying_after_a_hidden_window";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    two_playing_decks(&mut app, &hub);
    let dev = review_controller();
    let queue = app.midi.rx.as_ref().unwrap().clone();
    hide(&mut app, &hub);
    press(&hub, &dev, 0x23);
    press(&hub, &dev, 0x24);
    std::thread::sleep(DEFERRED_TRANSPORT_MAX_AGE + Duration::from_millis(50));
    hub.drain_hidden(&queue);
    restore(&mut app, &hub);
    assert!(app.prefs.quantize, "a stale Q press is not replayed");
    assert!(!app.deck.x.slip, "a stale SLIP press is not replayed");
}

#[test]
fn the_hidden_drain_keeps_the_queue_order_when_a_press_arrives_during_it() {
    let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
    let (hub, queue) = Hub::new(decks, PathBuf::new(), true);
    hub.routing.lock().performance = true;
    let dev = review_controller();
    std::thread::sleep(Duration::from_millis(HIDDEN_DRAIN_MS + 30));
    // A backlog of interface-only presses and releases that the drain keeps.
    for _ in 0..64 {
        press(&hub, &dev, 0x30);
    }
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..1500 {
                press(&hub, &dev, 0x30);
            }
            done.store(true, Relaxed);
        });
        while !done.load(Relaxed) {
            hub.drain_hidden(&queue);
        }
    });
    let order: Vec<u64> = queue
        .try_iter()
        .filter_map(|event| match event {
            UiEvent::Control { seq, .. } => Some(seq),
            _ => None,
        })
        .collect();
    let swapped = order.windows(2).filter(|pair| pair[0] > pair[1]).count();
    assert_eq!(
        swapped,
        0,
        "{swapped} newer presses overtook older queued ones ({} queued)",
        order.len()
    );
}

#[test]
fn a_failed_midi_frame_restores_the_heartbeat_and_preserves_the_queue() {
    const TEST: &str =
        "midi::hidden_order_tests::a_failed_midi_frame_restores_the_heartbeat_and_preserves_the_queue";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    hub.devices.lock().push(review_controller());
    let queue = app.midi.rx.as_ref().unwrap().clone();
    poll_connected(&mut app, &hub, |_, _| {});
    let previous = hub.ui_seen_ms.load(Relaxed);
    std::thread::sleep(Duration::from_millis(HIDDEN_DRAIN_MS + 2));
    assert!(hub.ui_absent());

    // Fail after the interface stamped the frame again under the queue lock. The
    // hidden drain can discard an expired press and retain an unrelated pending event.
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        poll_connected(&mut app, &hub, |_, hub| {
            assert!(hub.ui_seen_ms.load(Relaxed) > previous);
            hub.tx
                .send(UiEvent::Control {
                    device: "Review".into(),
                    tag: registry().tag("SemitoneUp"),
                    deck: 1,
                    val: Val::On(true, 127),
                    fast_done: false,
                    seq: 1,
                    rx3: None,
                    expires: Some(Instant::now()),
                    transport_origin: None,
                    capture_at: None,
                })
                .unwrap();
            hub.tx
                .send(UiEvent::Ports {
                    removed: Vec::new(),
                    paused: vec!["Synthetic pause".into()],
                })
                .unwrap();
            panic!("injected MIDI feedback failure");
        });
    }))
    .expect_err("the renderer must receive the panic");
    assert_eq!(
        failure.downcast_ref::<&str>(),
        Some(&"injected MIDI feedback failure")
    );
    assert_eq!(hub.ui_seen_ms.load(Relaxed), previous);
    assert_eq!(queue.len(), 2);
    assert_eq!(hub.drain_hidden(&queue), 1, "stale control cleared");
    assert_eq!(queue.len(), 1, "ports change is still queued");
    poll_connected(&mut app, &hub, |_, _| {});
    assert!(hub.ui_seen_ms.load(Relaxed) > previous);
    assert!(queue.is_empty());
    assert_eq!(app.midi.paused_inputs, ["Synthetic pause"]);
}
