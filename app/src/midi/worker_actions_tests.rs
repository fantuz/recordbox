//! #117: presses applied on the MIDI worker give the interface's own result, are applied
//! once, and stop waiting for a frame when none runs.

use super::hidden_replay_tests::{replay_controller, two_playing_decks};
use super::*;
use crate::model::{BeatGrid, GridAnchor};

type Engine = (
    Option<(f64, f64)>,
    f64,
    Option<(f64, f64)>,
    Option<(f64, f64)>,
    f64,
    bool,
    f32,
);

fn engine(hub: &Hub, n: usize) -> Engine {
    let s = hub.decks[n].lock();
    (
        s.loop_range,
        s.pos,
        s.dk.warp,
        s.dk.arm_loop,
        s.tempo,
        s.sync_follow,
        s.cfx_color,
    )
}

type Memory = (Option<f64>, Option<(f64, f64)>, u8, f64, f64, bool, u8);

fn memory(app: &App, n: u8) -> Memory {
    let d = app.deck_of(n);
    (
        d.loop_in,
        d.last_loop,
        d.x.loop_adjust,
        app.prefs.loop_beats,
        d.cue_point,
        d.x.beat_sync,
        app.px.master,
    )
}

/// Every control event the worker queued was applied there; the interface then mirrors
/// them, as its next frame would.
fn mirrored_worker_presses(app: &mut App, hub: &Arc<Hub>) -> bool {
    let queue = app.midi.rx.as_ref().unwrap().clone();
    let events: Vec<UiEvent> = queue.try_iter().collect();
    let all = events.iter().all(|e| {
        !matches!(
            e,
            UiEvent::Control {
                fast_done: false,
                ..
            }
        )
    });
    for event in events {
        hub.deliver_ui(event, wake::Priority::Fast);
    }
    while !queue.is_empty() {
        apply_pending(app, hub);
    }
    all
}

/// A press the interface applies from its queue, as a non-Fast controller row would.
fn interface_press(app: &mut App, hub: &Arc<Hub>, name: &str, deck: u8, val: Val) {
    let seq = hub.seq.fetch_add(1, Relaxed);
    hub.deliver_ui(
        UiEvent::Control {
            device: "Replay".into(),
            tag: registry().tag(name),
            deck,
            val,
            fast_done: false,
            seq,
            rx3: None,
            expires: None,
            transport_origin: None,
            capture_at: None,
        },
        wake::Priority::Urgent,
    );
    apply_pending(app, hub);
}

#[test]
fn hidden_drain_applies_a_held_back_press_once_and_drops_stale_ones() {
    const TEST: &str = "midi::worker_actions_tests::hidden_drain_applies_a_held_back_press_once_and_drops_stale_ones";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let sr = two_playing_decks(&mut app, &hub);
    let dev = replay_controller();
    let queue = app.midi.rx.as_ref().unwrap().clone();
    apply_pending(&mut app, &hub);

    // While frames still run, an interface-only press (key shift) holds back LOOP IN on
    // the same deck, which then waits for the interface too.
    hub.ui_seen_ms
        .store(hub.born.elapsed().as_millis() as u64, Relaxed);
    hub.input_message(&dev, [0x90, 0x30, 127], 0.0, 0, 0);
    hub.input_message(&dev, [0x90, 0x10, 127], 1.0, 0, 0);
    assert_eq!(queue.len(), 2);
    assert!(
        hub.worker.lock().decks[0].loops.is_none(),
        "LOOP IN kept its order"
    );
    assert_eq!(hub.drain_hidden(&queue), 0, "no drain while frames run");

    // No frame for a while: the drain applies LOOP IN on the worker at once, ahead of the
    // key shift, which still waits for a frame (as a new press would get through).
    std::thread::sleep(Duration::from_millis(HIDDEN_DRAIN_MS + 20));
    assert_eq!(hub.drain_hidden(&queue), 1);
    let loop_in = hub.worker.lock().decks[0]
        .loops
        .map(|(loops, _)| loops.loop_in);
    assert_eq!(loop_in, Some(Some(10.5)), "SNAP point of 10.3 s");
    assert_eq!(
        queue.len(),
        2,
        "the key shift and LOOP IN's mirror stay for the interface"
    );
    assert_eq!(
        hub.drain_hidden(&queue),
        0,
        "a second drain applies nothing again"
    );

    // A COLOR sweep while hidden: the engine follows every step; one mirror remains.
    for v in 70..=100u8 {
        hub.input_message(&dev, [0xB6, 0x17, v], 2.0, 0, 0);
    }
    let swept = hub.decks[0].lock().cfx_color;
    assert_eq!(
        hub.drain_hidden(&queue),
        30,
        "superseded COLOR mirrors coalesced"
    );
    assert_eq!(queue.len(), 3);

    // Past the press age, the interface-only press is dropped, as the interface would.
    std::thread::sleep(DEFERRED_TRANSPORT_MAX_AGE);
    assert_eq!(hub.drain_hidden(&queue), 1);
    assert_eq!(
        hub.routing.lock().deferred_transport,
        [0; 4],
        "nothing holds the deck back now"
    );

    // Frames resume after the playhead moved: the mirror must not apply LOOP IN again.
    hub.decks[0].lock().pos = 20.3 * sr;
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    app.push_deck_controls();
    assert_eq!(app.deck.loop_in, Some(10.5));
    assert_eq!(app.deck.x.key_shift, 0);
    assert_eq!(app.px.cfx_color[0], swept);
    assert_eq!(
        hub.decks[0].lock().cfx_color,
        swept,
        "the frame did not put an older COLOR back"
    );
}

#[test]
fn interface_and_worker_presses_give_identical_loops_jumps_and_quantize_points() {
    const TEST: &str = "midi::worker_actions_tests::interface_and_worker_presses_give_identical_loops_jumps_and_quantize_points";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let sr = two_playing_decks(&mut app, &hub);
    // Tempo changes at 8 s and 14 s; the last beat before each change is short.
    let grid = BeatGrid::from_anchors(vec![
        GridAnchor {
            time: 0.07,
            bpm: 120.0,
            beat: 1,
        },
        GridAnchor {
            time: 8.0,
            bpm: 100.0,
            beat: 1,
        },
        GridAnchor {
            time: 14.1,
            bpm: 133.0,
            beat: 1,
        },
    ]);
    app.with_deck(0, |a| a.set_deck_grid(grid, false));
    let mut map = MidiMap::new("Equal");
    let rows = [
        "LoopIn",
        "LoopOut",
        "LoopHalf",
        "LoopDouble",
        "ReloopExit",
        "BeatLoop4",
        "BeatLoop1_4",
        "4BeatLoop",
        "BeatJumpFixedBack1",
        "BeatJumpFixedForward1_2",
        "ReTrigger",
        "AutoLoop",
        "BeatJumpFixedForward4",
    ];
    for (i, name) in rows.iter().enumerate() {
        let row = crate::midi_csv::Row::new(
            name,
            "",
            crate::midi_csv::Kind::Button,
            [None, Some(0x9040 + i as u16), None, None, None],
            [None; 5],
            Default::default(),
            "",
        );
        map.add_row(&row, true, false);
    }
    let dev = Device::mapped("Equal", "port".into(), map, false, None);
    let sequences: [&[&str]; 7] = [
        &[
            "LoopIn",
            "+0.83",
            "LoopOut",
            "LoopIn",
            "LoopOut",
            "ReloopExit",
            "ReloopExit",
        ],
        &[
            "BeatLoop4",
            "LoopHalf",
            "LoopHalf",
            "LoopDouble",
            "ReTrigger",
        ],
        &["BeatLoop1_4", "BeatLoop1_4"],
        &["4BeatLoop", "4BeatLoop", "AutoLoop"],
        &[
            "BeatJumpFixedBack1",
            "BeatJumpFixedForward1_2",
            "BeatJumpFixedForward4",
        ],
        &[
            "BeatLoop4",
            "BeatJumpFixedBack1",
            "ReloopExit",
            "BeatJumpFixedForward1_2",
        ],
        &["LoopIn", "+0.01", "LoopOut"],
    ];
    let mut cases = 0;
    for start in [0.03, 3.3, 7.95, 8.13, 9.71, 13.99, 14.4] {
        for playing in [true, false] {
            for quantize in [true, false] {
                for steps in sequences {
                    let reset = |app: &mut App| {
                        app.prefs.quantize = quantize;
                        app.deck.loop_in = None;
                        app.deck.last_loop = None;
                        app.deck.x.loop_adjust = 0;
                        app.deck.cue_point = 0.0;
                        app.prefs.loop_beats = 4.0;
                        let mut s = hub.decks[0].lock();
                        (s.pos, s.playing, s.loop_range, s.dk.warp, s.dk.arm_loop) =
                            (start * sr, playing, None, None, None);
                        drop(s);
                        *hub.snap.lock() = snapshot(app);
                    };
                    let run = |app: &mut App, on_worker: bool| {
                        for (seq, step) in steps.iter().enumerate() {
                            if let Some(by) = step.strip_prefix('+') {
                                hub.decks[0].lock().pos += by.parse::<f64>().unwrap() * sr;
                                continue;
                            }
                            let note = 0x40 + rows.iter().position(|r| r == step).unwrap() as u8;
                            if on_worker {
                                hub.input_message(&dev, [0x90, note, 127], seq as f64, 0, 0);
                                hub.input_message(&dev, [0x90, note, 0], seq as f64, 0, 0);
                            } else {
                                let f = registry().by_name(step).unwrap();
                                apply(app, &hub, "Equal", f, 1, Val::On(true, 127), false, 0);
                            }
                        }
                        let engine = engine(&hub, 0);
                        if on_worker {
                            assert!(
                                mirrored_worker_presses(app, &hub),
                                "{steps:?} at {start} must not need a frame"
                            );
                            absorb_worker_state(app, &hub);
                        }
                        (engine, memory(app, 0))
                    };
                    reset(&mut app);
                    let interface = run(&mut app, false);
                    reset(&mut app);
                    let worker = run(&mut app, true);
                    assert_eq!(
                        worker, interface,
                        "{steps:?} from {start} s, playing {playing}, Q {quantize}"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 7 * 2 * 2 * 7);
}

#[test]
fn interface_and_worker_sync_master_and_colour_give_identical_engine_state() {
    const TEST: &str = "midi::worker_actions_tests::interface_and_worker_sync_master_and_colour_give_identical_engine_state";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let sr = two_playing_decks(&mut app, &hub);
    let dev = replay_controller();
    let frame = |app: &mut App| {
        app.push_deck_controls();
        *hub.snap.lock() = snapshot(app);
    };
    let state = || {
        (
            engine(&hub, 0),
            engine(&hub, 1),
            crate::audio::MASTER_DECK.load(Relaxed),
        )
    };
    // SYNC on deck 2, MASTER to deck 2, deck 2's COLOR knob, then SYNC off.
    let colour = [0xB6, 0x18, 100];
    let colour_val = dev.map.lock().handle(&colour, 0.0).unwrap().val;
    let steps: [(&str, u8, [u8; 3], Val); 4] = [
        ("Sync", 2, [0x91, 0x58, 127], Val::On(true, 127)),
        ("Master", 2, [0x91, 0x59, 127], Val::On(true, 127)),
        ("CFXParameterCH2", 0, colour, colour_val),
        ("Sync", 2, [0x91, 0x58, 127], Val::On(true, 127)),
    ];
    for (master_tempo, follower_at, playing) in
        [(0.0, 5.12, true), (0.031, 7.77, true), (-0.06, 2.2, false)]
    {
        let reset = |app: &mut App| {
            app.with_deck(0, |a| a.deck.x.tempo_adj = master_tempo);
            app.with_deck(1, |a| {
                a.deck.x.beat_sync = false;
                a.deck.x.tempo_adj = 0.0;
            });
            app.px.master = 0;
            app.px.cfx_color[1] = 0.5;
            app.px.fxx.hardware_color[1] = false;
            let mut s = hub.decks[1].lock();
            (s.pos, s.playing) = (follower_at * sr, playing);
            drop(s);
            frame(app);
        };
        let run = |app: &mut App, on_worker: bool| {
            let mut states = Vec::new();
            for (name, deck, msg, val) in steps {
                if on_worker {
                    hub.input_message(&dev, msg, 0.0, 0, 0);
                    if msg[0] & 0xF0 == 0x90 {
                        hub.input_message(&dev, [msg[0], msg[1], 0], 0.0, 0, 0);
                    }
                    // No frame yet: the engine already holds the interface's result.
                    states.push(state());
                    assert!(
                        mirrored_worker_presses(app, &hub),
                        "{name} must not need a frame"
                    );
                } else {
                    interface_press(app, &hub, name, deck, val);
                    app.push_deck_controls();
                    states.push(state());
                }
                // The next frame takes the changes over and must publish the same values.
                frame(app);
                states.push(state());
            }
            (states, memory(app, 0), memory(app, 1), app.px.cfx_color[1])
        };
        reset(&mut app);
        let interface = run(&mut app, false);
        reset(&mut app);
        let worker = run(&mut app, true);
        assert_eq!(
            worker, interface,
            "master tempo {master_tempo}, follower at {follower_at} s, playing {playing}"
        );
    }
}
