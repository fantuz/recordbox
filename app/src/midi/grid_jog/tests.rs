//! GRID ADJUST and GRID SLIDE replayed as raw controller messages (#321).

use super::super::*;
use super::{GridEdit, STEPS_PER_TURN};
use crate::model::{BeatGrid, Track};

const CSV: &str = "@file,1,Grid test\r\n\
GridSlide,,Button,,9070,,,,,,,,,,\r\n\
GridAdjust,,Button,,9071,,,,,,,,,,\r\n\
JogScratch,,JogRotate,,B022,,,,,,,,,,\r\n\
JogTouch,,JogTouch,,9036,,,,,,,,,,\r\n";

fn controller(name: &str) -> Arc<Device> {
    let map = MidiMap::load(name, None, Some(CSV.replace("Grid test", name).as_bytes())).unwrap();
    Device::mapped(name, name.to_owned(), map, false, None)
}

fn tone(secs: f64) -> Arc<crate::audio::Decoded> {
    let n = (44100.0 * secs) as usize;
    Arc::new(crate::audio::Decoded {
        sr: 44100,
        samples: vec![0.0; n * 2],
        raw_frames: n,
        damaged: 0,
        truncated: false,
    })
}

fn send(hub: &Hub, dev: &Arc<Device>, msg: [u8; 3], t_ms: f64) {
    // The port's current input epoch: MIDI Learn moves it on.
    let epoch = dev.input_epoch.load(Relaxed);
    hub.input_message(dev, msg, t_ms, 0, epoch);
}

/// The record is held by a platter (a touch or scratch in progress).
fn scratching(hub: &Hub) -> bool {
    let s = hub.decks[0].lock();
    s.dk.jog != crate::deck::Jog::None || s.dk.jog_left.is_some()
}

#[test]
fn a_held_grid_button_takes_the_jog_and_any_release_gives_it_back() {
    let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
    let (hub, _rx) = Hub::new(decks, PathBuf::new(), true);
    hub.routing.lock().performance = true;
    let audio = tone(30.0);
    let sr = f64::from(audio.sr);
    {
        let mut s = hub.decks[0].lock();
        s.audio = Some(audio);
        s.pos = 10.0 * sr;
        s.playing = true;
    }
    let dev = controller("Grid test");
    let cpr = dev.jog.lock()[0].jog.cpr;
    let reg = registry();
    for name in ["GridAdjust", "GridSlide"] {
        let f = reg.by_name(name).expect(name);
        assert!(input_acts(name, crate::midi_csv::Kind::Button), "{name}");
        assert!(routing::momentary(f.act), "{name} is held");
        assert!(echo_led(f.act), "{name}'s lamp shows it held");
    }

    // GRID SLIDE held: touching and turning the platter neither scratches nor moves the deck.
    send(&hub, &dev, [0x90, 0x70, 127], 0.0);
    assert_eq!(hub.grid_jogs.lock().active(0), Some(GridEdit::Slide));
    send(&hub, &dev, [0x90, 0x36, 127], 1.0);
    for i in 0..4 {
        send(&hub, &dev, [0xb0, 0x22, 64 + 32], 2.0 + f64::from(i));
    }
    send(&hub, &dev, [0xb0, 0x22, 64 - 8], 7.0);
    assert!(!scratching(&hub), "no scratch while the grid has the jog");
    {
        let s = hub.decks[0].lock();
        assert_eq!(s.pos, 10.0 * sr);
        assert_eq!((s.midi_jog_bend, s.playing), (0.0, true));
    }
    let turned = hub.grid_jogs.lock().turned(0, GridEdit::Slide);
    assert!((turned - 120.0 / cpr).abs() < 1e-12, "{turned}");
    assert_eq!(hub.grid_jogs.lock().turned(0, GridEdit::Adjust), 0.0);
    send(&hub, &dev, [0x90, 0x36, 0], 8.0);

    // GRID ADJUST pressed on top takes over; releasing it gives the jog back to SLIDE.
    send(&hub, &dev, [0x90, 0x71, 127], 9.0);
    send(&hub, &dev, [0xb0, 0x22, 64 - 16], 10.0);
    assert!((hub.grid_jogs.lock().turned(0, GridEdit::Adjust) + 16.0 / cpr).abs() < 1e-12);
    send(&hub, &dev, [0x90, 0x71, 0], 11.0);
    assert_eq!(hub.grid_jogs.lock().active(0), Some(GridEdit::Slide));

    // The release: the jog is a jog again.
    send(&hub, &dev, [0x90, 0x70, 0], 12.0);
    assert_eq!(hub.grid_jogs.lock().active(0), None);
    send(&hub, &dev, [0x90, 0x36, 127], 13.0);
    assert!(
        scratching(&hub),
        "a touch scratches again after the release"
    );
    send(&hub, &dev, [0x90, 0x36, 0], 14.0);

    // A release the controller never sends: the port goes away while SLIDE is held.
    send(&hub, &dev, [0x90, 0x70, 127], 20.0);
    assert_eq!(hub.grid_jogs.lock().active(0), Some(GridEdit::Slide));
    hub.release_device(&dev);
    assert_eq!(hub.grid_jogs.lock().active(0), None, "lost release");
    // MIDI Learn switched on while held releases it too.
    let other = controller("Grid test 2");
    send(&hub, &other, [0x90, 0x71, 127], 30.0);
    assert_eq!(hub.grid_jogs.lock().active(0), Some(GridEdit::Adjust));
    hub.set_learning(&other, true);
    assert_eq!(
        hub.grid_jogs.lock().active(0),
        None,
        "Learn releases the hold"
    );
    hub.set_learning(&other, false);
    // A touch taken over by the press ends the scratch: the deck plays on.
    send(&hub, &other, [0x90, 0x36, 127], 40.0);
    assert!(scratching(&hub));
    send(&hub, &other, [0x90, 0x70, 127], 41.0);
    assert!(
        !scratching(&hub),
        "the press hands the deck back to normal play"
    );
    send(&hub, &other, [0x90, 0x70, 0], 42.0);
    send(&hub, &other, [0x90, 0x36, 0], 43.0);
    assert!(!scratching(&hub));
}

/// A frame as the interface runs one: the queued events, then the grid turns.
fn frame(app: &mut App, hub: &Arc<Hub>) {
    apply_pending(app, hub);
    super::apply(app, hub);
}

#[test]
fn jog_turns_edit_the_grid_once_per_frame_with_one_undo_step_and_never_a_locked_grid() {
    const TEST: &str = "midi::grid_jog::tests::jog_turns_edit_the_grid_once_per_frame_with_one_undo_step_and_never_a_locked_grid";
    let Some((mut app, hub)) = super::super::tests::isolated_performance(TEST) else {
        return;
    };
    app.prefs.grid_from_current = false;
    let audio = tone(30.0);
    let id = app
        .db
        .insert_track(&Track {
            path: "/grid-jog-test.wav".into(),
            duration: audio.duration(),
            analyzed: 1,
            bpm: 120.0,
            ..Default::default()
        })
        .unwrap();
    app.reload_tracks();
    app.deck.track = Some(id);
    app.deck.duration = audio.duration();
    app.deck.audio = Some(audio.clone());
    app.set_deck_grid(BeatGrid::constant(0.1, 120.0, 1), true);
    {
        let mut s = hub.decks[0].lock();
        s.audio = Some(audio.clone());
        s.pos = 10.0 * f64::from(audio.sr);
    }
    let dev = controller("Grid test");
    let cpr = dev.jog.lock()[0].jog.cpr;
    // Jog counts for a quarter turn clockwise: 25 steps.
    let quarter = (cpr / 4.0) as i32;
    assert_eq!(f64::from(quarter) * 4.0, cpr);
    let turn = |counts: i32, at: f64| {
        let mut left = counts;
        let mut t = at;
        while left != 0 {
            let step = left.clamp(-60, 60);
            send(&hub, &dev, [0xb0, 0x22, (64 + step) as u8], t);
            left -= step;
            t += 1.0;
        }
    };
    let first_time = |app: &App| app.deck.grid.anchors[0].time;
    let first_bpm = |app: &App| app.deck.grid.anchors[0].bpm;
    let undo = |app: &App| (app.undo.len(), app.deck.grid_undo.len());
    frame(&mut app, &hub);
    let start = undo(&app);

    // A stalled frame: press, a quarter turn and release all arrive before the next frame.
    send(&hub, &dev, [0x90, 0x70, 127], 0.0);
    turn(quarter, 1.0);
    send(&hub, &dev, [0x90, 0x70, 0], 50.0);
    assert!(
        (first_time(&app) - 0.1).abs() < 1e-12,
        "nothing until a frame"
    );
    frame(&mut app, &hub);
    let slid = 0.1 + 0.25 * STEPS_PER_TURN * 0.001;
    assert!(
        (first_time(&app) - slid).abs() < 1e-9,
        "{}",
        first_time(&app)
    );
    assert_eq!(undo(&app), (start.0 + 1, start.1 + 1), "one Undo step");
    assert_eq!(app.db.grid(id), Some(app.deck.grid.clone()), "saved");

    // Frames during the hold: the grid follows each frame, still one Undo step; counter-
    // clockwise slides it back (left).
    send(&hub, &dev, [0x90, 0x70, 127], 100.0);
    turn(-quarter / 5, 101.0);
    frame(&mut app, &hub);
    assert!((first_time(&app) - (slid - 0.005)).abs() < 1e-9);
    turn(-quarter / 5, 110.0);
    frame(&mut app, &hub);
    send(&hub, &dev, [0x90, 0x70, 0], 120.0);
    frame(&mut app, &hub);
    assert!((first_time(&app) - (slid - 0.010)).abs() < 1e-9);
    assert_eq!(
        undo(&app),
        (start.0 + 2, start.1 + 2),
        "one Undo step per hold"
    );

    // GRID ADJUST: clockwise widens the beats by 0.01 BPM a step (a quarter turn: 0.25 BPM).
    send(&hub, &dev, [0x90, 0x71, 127], 200.0);
    turn(quarter, 201.0);
    frame(&mut app, &hub);
    turn(-quarter / 25, 230.0);
    send(&hub, &dev, [0x90, 0x71, 0], 240.0);
    frame(&mut app, &hub);
    assert!(
        (first_bpm(&app) - 119.76).abs() < 1e-9,
        "{}",
        first_bpm(&app)
    );
    // As one click of the interval buttons: the grid and the track's BPM, once.
    assert_eq!(undo(&app), (start.0 + 4, start.1 + 3));
    // Undo takes the whole hold back, as it does that click.
    app.undo_edit();
    app.undo_edit();
    assert!(
        (first_bpm(&app) - 120.0).abs() < 1e-9,
        "{}",
        first_bpm(&app)
    );

    // A locked grid (Analysis Lock) stays exactly as it was, saved and on the deck.
    app.track_mut(id).unwrap().grid_locked = true;
    let before = (app.deck.grid.clone(), app.db.grid(id), undo(&app));
    for (button, at) in [(0x70u8, 300.0), (0x71, 400.0)] {
        send(&hub, &dev, [0x90, button, 127], at);
        turn(quarter, at + 1.0);
        frame(&mut app, &hub);
        turn(quarter, at + 20.0);
        send(&hub, &dev, [0x90, button, 0], at + 40.0);
        frame(&mut app, &hub);
    }
    assert_eq!((app.deck.grid.clone(), app.db.grid(id), undo(&app)), before);
    // Unlocked again, the refused turns do not come back: only new turns apply.
    app.track_mut(id).unwrap().grid_locked = false;
    frame(&mut app, &hub);
    assert_eq!(app.deck.grid, before.0);
    send(&hub, &dev, [0x90, 0x70, 127], 500.0);
    turn(quarter / 25, 501.0);
    send(&hub, &dev, [0x90, 0x70, 0], 510.0);
    frame(&mut app, &hub);
    assert!((first_time(&app) - (before.0.anchors[0].time + 0.001)).abs() < 1e-9);
}
