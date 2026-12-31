//! #117 acceptance in software: a controller capture replayed for 1.2 s with no interface
//! frame (a minimised, hidden or covered window). Loops, Beat Jump, BEAT SYNC with the
//! follower's tempo and the COLOR knob must reach the engine within the message's own
//! handling, and nothing may be applied again when frames resume.

use super::*;
use crate::midi_csv::{Kind, Opts, Row};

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

/// A two-deck test controller. Only TEMPO carries the Fast option, as in factory maps.
pub(super) fn replay_controller() -> Arc<Device> {
    let mut map = MidiMap::new("Replay");
    let rows: [(&str, Kind, [Option<u16>; 5], bool); 16] = [
        (
            "LoopIn",
            Kind::Button,
            [None, Some(0x9010), Some(0x9110), None, None],
            false,
        ),
        (
            "LoopOut",
            Kind::Button,
            [None, Some(0x9011), Some(0x9111), None, None],
            false,
        ),
        (
            "LoopHalf",
            Kind::Button,
            [None, Some(0x9012), Some(0x9112), None, None],
            false,
        ),
        (
            "ReloopExit",
            Kind::Button,
            [None, Some(0x9013), Some(0x9113), None, None],
            false,
        ),
        (
            "BeatLoop4",
            Kind::Button,
            [None, Some(0x9014), Some(0x9114), None, None],
            false,
        ),
        (
            "Sync",
            Kind::Button,
            [None, Some(0x9058), Some(0x9158), None, None],
            false,
        ),
        (
            "Master",
            Kind::Button,
            [None, Some(0x9059), Some(0x9159), None, None],
            false,
        ),
        (
            "BeatJumpFixedBack1",
            Kind::Button,
            [None, Some(0x9020), Some(0x9120), None, None],
            false,
        ),
        (
            "SemitoneUp",
            Kind::Button,
            [None, Some(0x9030), Some(0x9130), None, None],
            false,
        ),
        (
            "TempoSlider",
            Kind::KnobSlider,
            [None, Some(0xB000), Some(0xB100), None, None],
            true,
        ),
        (
            "CFXParameterCH1",
            Kind::KnobSlider,
            [Some(0xB617), None, None, None, None],
            false,
        ),
        (
            "CFXParameterCH2",
            Kind::KnobSlider,
            [Some(0xB618), None, None, None, None],
            false,
        ),
        (
            "FX1-1",
            Kind::KnobSlider,
            [Some(0xB402), None, None, None, None],
            false,
        ),
        (
            "HeadphonesMix",
            Kind::KnobSlider,
            [Some(0xB60C), None, None, None, None],
            false,
        ),
        (
            "HeadphonesVolume",
            Kind::KnobSlider,
            [Some(0xB60D), None, None, None, None],
            false,
        ),
        (
            "HeadphoneCue",
            Kind::Button,
            [None, Some(0x9054), Some(0x9154), None, None],
            false,
        ),
    ];
    for (name, kind, input, fast) in rows {
        let row = Row::new(
            name,
            "",
            kind,
            input,
            [None; 5],
            Opts {
                fast,
                ..Default::default()
            },
            "",
        );
        map.add_row(&row, true, false);
    }
    Device::mapped("Replay", "port".into(), map, false, None)
}

/// Deck 1 (master, 120 BPM) at 10.3 s and deck 2 (126 BPM) at 5.12 s, both playing with Q on.
pub(super) fn two_playing_decks(app: &mut App, hub: &Arc<Hub>) -> f64 {
    let audio = tone(30.0);
    let sr = f64::from(audio.sr);
    app.prefs.quantize = true;
    app.px.parked_quantize = [true; 4];
    app.px.master = 0;
    for (n, bpm) in [(0u8, 120.0), (1, 126.0)] {
        app.with_deck(n, |a| {
            a.deck.audio = Some(audio.clone());
            a.deck.duration = audio.duration();
            a.deck.track = Some(9000 + i64::from(n));
            a.set_deck_grid(crate::model::BeatGrid::constant(0.0, bpm, 1), false);
        });
        let mut s = hub.decks[usize::from(n)].lock();
        s.audio = Some(audio.clone());
        s.playing = true;
        s.pos = if n == 0 { 10.3 * sr } else { 5.12 * sr };
    }
    app.push_deck_controls();
    *hub.snap.lock() = snapshot(app);
    sr
}

#[test]
fn minimised_replay_applies_loops_sync_and_colour_without_a_frame_and_replays_nothing() {
    const TEST: &str = "midi::hidden_replay_tests::minimised_replay_applies_loops_sync_and_colour_without_a_frame_and_replays_nothing";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    // An output with a headphone pair: the monitor controls reach the engine.
    crate::audio::HP_ACTIVE.store(true, Relaxed);
    let sr = two_playing_decks(&mut app, &hub);
    let dev = replay_controller();
    // The interface's last Beat FX publication before the window went away, as a frame with
    // the effects in use makes it.
    use crate::audio::live_fx_controls::{Knobs, CONTROLS};
    CONTROLS.publish(
        Knobs::read(&app.px.fx.each_ref().map(|unit| unit.params)),
        handled_message(&app),
    );
    // The live rack as the audio periods update it, and the first knob's slot in its mode.
    let mut rack = crate::fx::Rack::new();
    CONTROLS.apply(&mut rack);
    let single = app.px.fx[0].params.single;
    let fx1_level = move |rack: &crate::fx::Rack| {
        let unit = &rack.units[0].params;
        if single {
            unit.one.level
        } else {
            unit.slots[0].level
        }
    };
    let fx_before = fx1_level(&rack);
    // The last frame drains the queue; from here on no frame runs until the replay ends.
    apply_pending(&mut app, &hub);
    let start = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut send = |at_ms: u64, msg: [u8; 3]| {
        let due = start + Duration::from_millis(at_ms);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let sent = Instant::now();
        hub.input_message(&dev, msg, at_ms as f64, 0, 0);
        slowest = slowest.max(sent.elapsed());
    };
    let press = |send: &mut dyn FnMut(u64, [u8; 3]), at_ms, status: u8, note: u8| {
        send(at_ms, [status, note, 127]);
        send(at_ms, [status, note, 0]);
    };
    let deck = |n: usize| {
        let s = hub.decks[n].lock();
        (
            s.loop_range,
            s.pos / sr,
            s.tempo,
            s.sync_follow,
            s.cfx_color,
            s.cue_gain,
        )
    };
    let close = |a: f64, b: f64, what: &str| assert!((a - b).abs() < 1e-9, "{what}: {a} != {b}");

    // LOOP IN at 10.3 s takes the SNAP point, 10.5 s. LOOP OUT at 11.3 s closes the loop on
    // the next beat, at once.
    press(&mut send, 0, 0x90, 0x10);
    hub.decks[0].lock().pos = 11.3 * sr;
    press(&mut send, 100, 0x90, 0x11);
    assert_eq!(
        deck(0).0,
        Some((10.5, 11.5)),
        "LOOP OUT applied without a frame"
    );

    // An interface-only press (key shift) waits for a frame. Later presses on that deck do not.
    press(&mut send, 200, 0x90, 0x30);
    press(&mut send, 300, 0x90, 0x12);
    assert_eq!(deck(0).0, Some((10.5, 11.0)), "LOOP 1/2 on the grid");
    press(&mut send, 400, 0x90, 0x13);
    assert_eq!(deck(0).0, None, "EXIT");
    press(&mut send, 500, 0x90, 0x13);
    assert_eq!(deck(0).0, Some((10.5, 11.0)), "RELOOP");
    close(deck(0).1, 10.5, "RELOOP returns to the loop's start");
    press(&mut send, 600, 0x90, 0x14);
    assert_eq!(
        deck(0).0,
        Some((10.5, 12.5)),
        "BEAT LOOP 4 from the SNAP point"
    );

    // BEAT SYNC on deck 2: the master's tempo and its beat, at once.
    press(&mut send, 700, 0x91, 0x58);
    let (_, pos2, tempo2, follow2, _, _) = deck(1);
    close(tempo2, 120.0 / 126.0, "follower tempo");
    assert_eq!(follow2, app.prefs.deck.beat_sync, "beat follow");
    let grid = |bpm: f64| {
        (0..60)
            .map(|i| f64::from(i) * 60.0 / bpm)
            .collect::<Vec<_>>()
    };
    let phase = crate::audio::phase_error(&grid(126.0), pos2, &grid(120.0), deck(0).1).unwrap();
    assert!(
        phase.abs() < 1e-6,
        "the follower jumped onto the master's beat ({phase})"
    );

    // The master's tempo fader (picked up at its centre) carries the follower with it.
    send(800, [0xB0, 0x00, 64]);
    send(810, [0xB0, 0x00, 90]);
    let master_tempo = deck(0).2;
    assert!(
        master_tempo > 1.0,
        "the master's fader applied ({master_tempo})"
    );
    let expected = 120.0 * (1.0 + f64::from((master_tempo - 1.0) as f32)) / 126.0;
    assert!(
        (deck(1).2 - expected).abs() < 1e-9,
        "follower {} != {expected}",
        deck(1).2
    );

    // Deck 1's COLOR knob.
    send(900, [0xB6, 0x17, 100]);
    let colour = deck(0).4;
    assert!(colour > 0.5, "COLOR applied without a frame ({colour})");

    // FX1's first LEVEL/DEPTH knob: the next audio period plays the new level.
    send(920, [0xB4, 0x02, 100]);
    CONTROLS.apply(&mut rack);
    let fx_level = fx1_level(&rack);
    assert!(
        (fx_level - 100.0 / 127.0).abs() < 0.01 && fx_level != fx_before,
        "FX LEVEL applied without a frame ({fx_before} -> {fx_level})"
    );

    // Headphones: CUE on deck 2, LEVEL up and MIX at the CUE end.
    press(&mut send, 940, 0x91, 0x54);
    send(950, [0xB6, 0x0D, 127]);
    send(960, [0xB6, 0x0C, 0]);
    let cue = deck(1).5;
    assert!(
        cue > 0.9 && deck(0).5 == 0.0,
        "headphone CUE, LEVEL and MIX applied without a frame ({cue})"
    );
    assert_eq!(
        f32::from_bits(crate::audio::HP_MASTER_GAIN.load(Relaxed)),
        0.0,
        "MIX at CUE leaves no master"
    );

    // A Beat Jump on stopped deck 2 moves its playhead and later its cue point.
    hub.decks[1].lock().playing = false;
    let before_jump = deck(1).1;
    press(&mut send, 1000, 0x91, 0x20);
    close(deck(1).1, before_jump - 60.0 / 126.0, "jump one beat back");

    let until = start + Duration::from_millis(1200);
    if let Some(wait) = until.checked_duration_since(Instant::now()) {
        std::thread::sleep(wait);
    }
    eprintln!("slowest controller message took {slowest:?} to reach the engine");
    let engine = (deck(0), deck(1));

    // Frames resume: drain the queue and publish deck controls, as a frame does.
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    app.push_deck_controls();
    assert_eq!(
        (deck(0), deck(1)),
        engine,
        "nothing was applied twice or put back"
    );
    assert_eq!(
        (app.deck.loop_in, app.deck.last_loop),
        (Some(10.5), Some((10.5, 12.5)))
    );
    assert_eq!(app.prefs.loop_beats, 4.0);
    assert!(app.deck_of(1).x.beat_sync);
    close(
        app.deck_of(1).cue_point,
        engine.1 .1,
        "the stopped deck's cue point",
    );
    assert_eq!(app.px.cfx_color[0], colour);
    let mirrored = if single {
        app.px.fx[0].params.one.level
    } else {
        app.px.fx[0].params.slots[0].level
    };
    assert_eq!(
        mirrored, fx_level,
        "the interface mirrors the FX level heard"
    );
    // The interface has handled the controller's message, so its next edit (a mouse drag)
    // rules again: the ride is retired.
    let mut edited = app.px.fx.each_ref().map(|unit| unit.params);
    if single {
        edited[0].one.level = 0.25
    } else {
        edited[0].slots[0].level = 0.25
    }
    CONTROLS.publish(Knobs::read(&edited), handled_message(&app));
    CONTROLS.apply(&mut rack);
    assert_eq!(
        fx1_level(&rack),
        0.25,
        "an interface edit after the frame rules again"
    );
    assert!(
        app.px.mix[1].cue && app.px.hp_level == 1.0 && app.px.hp_mix == 0.0,
        "the interface mirrors the headphones"
    );
    assert_eq!(
        app.deck.x.key_shift, 0,
        "the stale interface-only press expired"
    );
}

/// FX1's first slot: ON, effect select and beat up (#117).
fn fx_controller() -> Arc<Device> {
    let mut map = MidiMap::new("Replay FX");
    for (name, code) in [
        ("FX1-1On", 0x9440),
        ("FX1-1Select", 0x9441),
        ("FX1-1BeatUp", 0x9442),
    ] {
        let row = Row::new(
            name,
            "",
            Kind::Button,
            [Some(code), None, None, None, None],
            [None; 5],
            Opts::default(),
            "",
        );
        map.add_row(&row, true, false);
    }
    Device::mapped("Replay FX", "port".into(), map, false, None)
}

#[test]
fn minimised_beat_fx_on_effect_and_beat_apply_without_a_frame_and_replay_nothing() {
    const TEST: &str = "midi::hidden_replay_tests::minimised_beat_fx_on_effect_and_beat_apply_without_a_frame_and_replay_nothing";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    use crate::fx::switches::SWITCHES;
    two_playing_decks(&mut app, &hub);
    // A controller-only set: the FX panel hidden, FX1 in multi mode assigned to deck 1, all off.
    app.prefs.perf_fx = false;
    app.prefs.fx.mfx.enabled = false;
    {
        let fx = &mut app.px.fx[0];
        fx.params.single = false;
        fx.params.assign = [true, false, false, false, false, false];
        for slot in &mut fx.params.slots {
            slot.on = false;
        }
    }
    *hub.snap.lock() = snapshot(&app);
    // The last frame before the window goes away: the switch owner takes the interface's state.
    crate::ui_fx::sync(&mut app);
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < until, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    wait("the owner is seeded", &|| SWITCHES.seeded());
    apply_pending(&mut app, &hub);
    let dev = fx_controller();
    // Audio periods: each takes one queued change (two presses are two periods); what the
    // live rack then plays.
    let period = || {
        let mut rack = crate::fx::RACK.lock();
        for _ in 0..4 {
            crate::fx::live::MAIL.receive(&mut rack);
        }
        rack.as_ref().map(|r| (r.units[0].params, r.enabled))
    };
    let press = |note: u8| {
        let before = SWITCHES.rounds();
        hub.input_message(&dev, [0x94, note, 127], 0.0, 0, 0);
        hub.input_message(&dev, [0x94, note, 0], 0.0, 0, 0);
        wait("the owner submitted", &|| SWITCHES.rounds() > before);
    };
    let first = app.px.fx[0].params.slots[0];

    // ON: the next audio period plays FX1's first slot on deck 1, with no frame.
    press(0x40);
    let (unit, enabled) = period().expect("the owner prepared the rack");
    assert!(
        enabled && unit.assign[0],
        "FX1 routed to deck 1 without a frame"
    );
    assert!(unit.slots[0].on, "Beat FX ON applied without a frame");
    assert_eq!(unit.slots[0].kind, first.kind);

    // Effect select: the next effect, switched off as the interface does; ON again plays it.
    press(0x41);
    let list: Vec<crate::fx::Kind> = crate::fx::list(false).map(|i| i.kind).collect();
    let at = list.iter().position(|k| *k == first.kind).unwrap();
    let next = list[(at + 1) % list.len()];
    press(0x40);
    let (unit, _) = period().unwrap();
    assert_eq!(
        unit.slots[0].kind, next,
        "effect select applied without a frame"
    );
    assert!(unit.slots[0].on);
    let before_beat = unit.slots[0].value;

    // BEAT up: the next beat value of the new effect.
    press(0x42);
    let (unit, _) = period().unwrap();
    let table = crate::fx::beat_table(next).0;
    let idx = table.iter().position(|v| *v == before_beat).unwrap();
    assert_eq!(
        unit.slots[0].value,
        table[(idx + 1).min(table.len() - 1)],
        "beat select applied without a frame"
    );
    let heard = unit.slots[0];

    // Frames resume: the queued presses are mirrors; the interface shows what plays and
    // applies nothing a second time.
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    crate::ui_fx::sync(&mut app);
    crate::ui_fx::sync(&mut app);
    let shown = app.px.fx[0].params.slots[0];
    assert_eq!(
        (shown.kind, shown.on, shown.value),
        (heard.kind, heard.on, heard.value),
        "the interface mirrors the owner"
    );
    assert!(
        app.px.fx[0].hardware_slots[0],
        "the controller's ON stays audible with no panel"
    );
    let (unit, _) = period().unwrap();
    assert_eq!(
        (unit.slots[0].kind, unit.slots[0].on, unit.slots[0].value),
        (heard.kind, heard.on, heard.value),
        "nothing was applied twice or put back"
    );

    // An interface edit and a controller edit made one after the other are both kept, in
    // order: the mouse turns slot 2 on, then the controller steps slot 1's beat.
    app.px.fx[0].params.slots[1].on = true;
    app.px.fx[0].hardware_slots[1] = false;
    crate::ui_fx::sync(&mut app);
    press(0x42);
    let (unit, _) = period().unwrap();
    assert_eq!(
        unit.slots[0].value,
        table[(idx + 2).min(table.len() - 1)],
        "controller's beat"
    );
    crate::ui_fx::sync(&mut app);
    assert!(
        app.px.fx[0].params.slots[1].on,
        "the interface's ON was not lost"
    );
    assert_eq!(app.px.fx[0].params.slots[0].value, unit.slots[0].value);
}

#[test]
fn merge_fx_stops_the_deck_after_its_drop_while_the_switch_owner_holds_the_mailbox() {
    const TEST: &str = "midi::hidden_replay_tests::merge_fx_stops_the_deck_after_its_drop_while_the_switch_owner_holds_the_mailbox";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    two_playing_decks(&mut app, &hub);
    // "Stop playing the operating deck after MERGE FX finishes" (on by default), deck 1.
    app.deck_options.disable_play = false;
    app.prefs.fx.mfx.enabled = true;
    assert!(app.prefs.fx.mfx.stop_deck && app.prefs.fx.mfx.deck(0) == 0);
    crate::ui_fx::sync(&mut app);
    // One audio period publishes the rack's status; then unit 1 drops on deck 1.
    crate::fx::live::MAIL.receive(&mut crate::fx::RACK.lock());
    let cancel = app.px.fxx.mfx.units[0].cancel;
    crate::fx::live::MAIL.report_merge(crate::mfx::Feedback::dropped_for_test(0, 0, cancel));
    assert!(hub.decks[0].lock().playing);
    // The switch owner holds the mailbox for longer than the interface waits: this frame's
    // route goes with the next frame, but the drop it saw must still stop the deck.
    {
        let _owner = crate::fx::live::MAIL.hold_producer();
        crate::ui_fx::sync(&mut app);
    }
    assert!(
        !hub.decks[0].lock().playing,
        "the deck kept playing after MERGE FX dropped"
    );
    assert!(hub.decks[1].lock().playing, "only the operating deck stops");
    // The next frame sends the route and does not toggle the deck back on.
    crate::ui_fx::sync(&mut app);
    assert!(!hub.decks[0].lock().playing);
}

/// FX1's ON buttons, FX MODE, the unit BEAT buttons and the BEAT rotary (`rotary`: relative or
/// absolute), with lamps on FX1-1 ON and FX MODE (#117, #324).
fn fx_unit_controller(name: &str, rotary: Kind) -> Arc<Device> {
    let mut map = MidiMap::new(name);
    for (row, kind, code, lamp) in [
        ("FX1-1On", Kind::Button, 0x9440, true),
        ("FX1FXMode", Kind::Button, 0x9443, true),
        ("FX1BeatUp", Kind::Button, 0x9444, false),
        ("FX1BeatDown", Kind::Button, 0x9445, false),
        ("FX1-2On", Kind::Button, 0x9446, false),
        ("FX1BeatUpDown", rotary, 0xB447, false),
    ] {
        let row = Row::new(
            row,
            "",
            kind,
            [Some(code), None, None, None, None],
            [lamp.then_some(code), None, None, None, None],
            Opts::default(),
            "",
        );
        map.add_row(&row, true, false);
    }
    Device::mapped(name, "port".into(), map, false, None)
}

/// Two playing decks with FX1 in multi mode on deck 1, all off, the FX panel hidden; the
/// switch owner has the interface's state and the queue is drained: from here on no frame runs
/// unless the test runs one.
fn fx_owner_fixture(test: &str) -> Option<(App, Arc<Hub>)> {
    let (mut app, hub) = super::tests::isolated_performance(test)?;
    two_playing_decks(&mut app, &hub);
    app.prefs.perf_fx = false;
    app.prefs.fx.mfx.enabled = false;
    {
        let fx = &mut app.px.fx[0];
        fx.params.single = false;
        fx.params.assign = [true, false, false, false, false, false];
        for slot in &mut fx.params.slots {
            slot.on = false;
        }
    }
    *hub.snap.lock() = snapshot(&app);
    crate::ui_fx::sync(&mut app);
    wait_for("the owner is seeded", || {
        crate::fx::switches::SWITCHES.seeded()
    });
    apply_pending(&mut app, &hub);
    Some((app, hub))
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The switch owner's FX1 as it last published it.
fn owned_fx1() -> crate::fx::switches::FxCore {
    crate::fx::switches::SWITCHES.snapshot().unwrap().units[0]
}

/// A button press and release, then wait until the switch owner has handled everything sent.
fn tap(hub: &Arc<Hub>, dev: &Arc<Device>, note: u8) {
    hub.input_message(dev, [0x94, note, 127], 0.0, 0, 0);
    hub.input_message(dev, [0x94, note, 0], 0.0, 0, 0);
    crate::fx::switches::SWITCHES.settle();
}

#[test]
fn idle_fx_goes_out_only_on_a_real_change_while_the_tempo_moves() {
    const TEST: &str =
        "midi::hidden_replay_tests::idle_fx_goes_out_only_on_a_real_change_while_the_tempo_moves";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    two_playing_decks(&mut app, &hub);
    // Beat FX idle: nothing assigned, the panel hidden, no MERGE FX.
    app.prefs.perf_fx = false;
    app.prefs.fx.mfx.enabled = false;
    for fx in &mut app.px.fx {
        fx.params.assign = [false; crate::fx::CHANNELS];
    }
    let mail = &crate::fx::live::MAIL;
    crate::ui_fx::sync(&mut app);
    crate::fx::switches::SWITCHES.settle();
    crate::ui_fx::sync(&mut app);
    // The tempo the callback takes from `fx::TEMPO` every period.
    let callback_tempo = || {
        let mut rack = crate::fx::Rack::new();
        rack.tempo_follows = true;
        rack.follow_published_tempo();
        rack.units[0].params.bpm[0]
    };
    let before = mail.counts();
    let tempo_before = callback_tempo();
    // Deck 1 is nudged or plays a tempo-changing grid: its tempo differs in every frame.
    for frame in 1..=20 {
        let bpm = 120.0 + 0.05 * f64::from(frame);
        app.with_deck(0, |a| {
            a.set_deck_grid(crate::model::BeatGrid::constant(0.0, bpm, 1), false)
        });
        crate::ui_fx::sync(&mut app);
    }
    let tempo_after = callback_tempo();
    assert!(
        tempo_after != tempo_before && (tempo_after - 121.0).abs() < 1.5,
        "the callback still follows the tempo ({tempo_before} -> {tempo_after})"
    );
    assert_eq!(
        mail.counts(),
        before,
        "(stages published, idle changes queued): idle went out again for the tempo alone"
    );
    // Any other change still goes out, once.
    app.prefs.quantize = false;
    crate::ui_fx::sync(&mut app);
    let changed = mail.counts();
    assert_eq!(
        changed,
        (before.0 + 1, before.1 + 1),
        "a real change goes out"
    );
    // (The next frame takes back what the offline player consumed: a stage, no idle.)
    crate::ui_fx::sync(&mut app);
    let settled = mail.counts();
    assert_eq!(settled.1, changed.1, "idle went out once");
    crate::ui_fx::sync(&mut app);
    assert_eq!(mail.counts(), settled, "and then nothing more");
}

#[test]
fn fx_mode_then_fx_on_within_one_frame_apply_in_the_order_pressed() {
    const TEST: &str =
        "midi::hidden_replay_tests::fx_mode_then_fx_on_within_one_frame_apply_in_the_order_pressed";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    // FX MODE and then FX ON, with no frame: both reach the owner, in that order, so FX ON
    // toggles the single-mode effect and never a multi slot.
    tap(&hub, &dev, 0x43);
    tap(&hub, &dev, 0x40);
    let owned = owned_fx1();
    assert!(
        owned.params.single && owned.params.one.on && !owned.params.slots[0].on,
        "FX MODE then FX ON, without a frame"
    );
    // Frames resume: both queued events are mirrors.
    apply_pending(&mut app, &hub);
    crate::ui_fx::sync(&mut app);
    crate::fx::switches::SWITCHES.settle();
    assert!(owned_fx1() == owned, "nothing was applied twice");
    assert!(
        app.px.fx[0].params.single && app.px.fx[0].params.one.on,
        "the interface mirrors the owner"
    );
}

/// A controller with the given rows on MIDI channel 5, without lamps.
fn rows_controller(name: &str, rows: &[(String, Kind, u16)]) -> Arc<Device> {
    let mut map = MidiMap::new(name);
    for (row, kind, code) in rows {
        let row = Row::new(
            row,
            "",
            *kind,
            [Some(*code), None, None, None, None],
            [None; 5],
            Opts::default(),
            "",
        );
        map.add_row(&row, true, false);
    }
    Device::mapped(name, "port".into(), map, false, None)
}

/// `FX1-<slot>Select.<KEY>`: the row that chooses `kind` for FX1's slot directly.
fn select_row(slot: u8, kind: crate::fx::Kind) -> String {
    let key: String = crate::fx::info_of(kind)
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    format!("FX1-{}Select.{key}", slot + 1)
}

#[test]
fn minimised_fx_mode_and_a_directly_chosen_effect_apply_without_a_frame() {
    const TEST: &str = "midi::hidden_replay_tests::minimised_fx_mode_and_a_directly_chosen_effect_apply_without_a_frame";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    // An effect each mode's list has that its slot does not show yet.
    let pick = |single: bool, now: crate::fx::Kind| {
        crate::fx::list(single)
            .map(|i| i.kind)
            .find(|k| *k != now)
            .unwrap()
    };
    let single_kind = pick(true, app.px.fx[0].params.one.kind);
    let multi_kind = pick(false, app.px.fx[0].params.slots[1].kind);
    let direct = rows_controller(
        "Replay FX select",
        &[
            (select_row(0, single_kind), Kind::Button, 0x9450),
            (select_row(1, multi_kind), Kind::Button, 0x9451),
        ],
    );
    // FX MODE, the single-mode effect chosen by name, then FX ON: the next audio period plays
    // that effect in single mode.
    tap(&hub, &dev, 0x43);
    assert!(owned_fx1().params.single, "FX MODE applied without a frame");
    tap(&hub, &direct, 0x50);
    assert_eq!(
        owned_fx1().params.one.kind,
        single_kind,
        "the single-mode effect chosen without a frame"
    );
    tap(&hub, &dev, 0x40);
    let period = || {
        let mut rack = crate::fx::RACK.lock();
        for _ in 0..4 {
            crate::fx::live::MAIL.receive(&mut rack);
        }
        rack.as_ref().map(|r| r.units[0].params)
    };
    let heard = period().expect("the owner prepared the rack");
    assert!(
        heard.single && heard.one.on && heard.one.kind == single_kind,
        "the next audio period plays it"
    );
    // Back to multi mode, slot 2's effect chosen by name, then FX1-2 ON.
    tap(&hub, &dev, 0x43);
    tap(&hub, &direct, 0x51);
    tap(&hub, &dev, 0x46);
    let owned = owned_fx1();
    assert!(!owned.params.single && owned.params.slots[1].kind == multi_kind);
    let heard = period().unwrap();
    assert!(
        !heard.single && heard.slots[1].on && heard.slots[1].kind == multi_kind,
        "multi mode and slot 2's effect play without a frame"
    );
    // Frames resume: the queued events are mirrors.
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    crate::ui_fx::sync(&mut app);
    crate::ui_fx::sync(&mut app);
    assert!(owned_fx1() == owned, "nothing was applied twice");
    let shown = app.px.fx[0].params;
    assert!(
        !shown.single && shown.one.kind == single_kind && shown.slots[1].kind == multi_kind,
        "the interface mirrors the owner"
    );
}

#[test]
fn an_fx_level_knob_follows_a_mode_change_made_without_a_frame() {
    const TEST: &str =
        "midi::hidden_replay_tests::an_fx_level_knob_follows_a_mode_change_made_without_a_frame";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    use crate::audio::live_fx_controls::{Knobs, CONTROLS};
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    let level = rows_controller(
        "Replay FX level",
        &[("FX1-1".to_owned(), Kind::KnobSlider, 0xB452)],
    );
    CONTROLS.publish(
        Knobs::read(&app.px.fx.each_ref().map(|unit| unit.params)),
        handled_message(&app),
    );
    let mut rack = crate::fx::Rack::new();
    CONTROLS.apply(&mut rack);
    let multi_level = rack.units[0].params.slots[0].level;
    // FX MODE with no frame, then FX1's first LEVEL knob: in single mode it is the single
    // effect's LEVEL, as on screen.
    tap(&hub, &dev, 0x43);
    hub.input_message(&level, [0xB4, 0x52, 100], 0.0, 0, 0);
    CONTROLS.apply(&mut rack);
    let ridden = rack.units[0].params.one.level;
    assert!(
        (ridden - 100.0 / 127.0).abs() < 0.01,
        "the knob rides the single-mode effect ({ridden})"
    );
    assert_eq!(
        rack.units[0].params.slots[0].level, multi_level,
        "and not the multi slot of the old mode"
    );
    // Frames resume: the interface puts the level where the knob acted.
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    crate::ui_fx::sync(&mut app);
    let shown = app.px.fx[0].params;
    assert!(shown.single, "the interface mirrors FX MODE");
    assert_eq!(
        shown.one.level, ridden,
        "the interface mirrors the level heard"
    );
}

#[test]
fn a_beat_target_press_then_beat_within_one_frame_apply_in_the_order_pressed() {
    const TEST: &str = "midi::hidden_replay_tests::a_beat_target_press_then_beat_within_one_frame_apply_in_the_order_pressed";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    let target = rows_controller(
        "Replay FX target",
        &[("Fx1-3_BeatSelect".to_owned(), Kind::Button, 0x9453)],
    );
    let start = owned_fx1().idx;
    // The beat target selector only the interface applies, then BEAT >: the worker must not
    // step every slot with the old target behind the selector's back.
    tap(&hub, &target, 0x53);
    tap(&hub, &dev, 0x44);
    assert_eq!(
        owned_fx1().idx,
        start,
        "BEAT > overtook the beat target press"
    );
    // The frame applies both in order and sends the result: only FX1-3 moved.
    apply_pending(&mut app, &hub);
    crate::ui_fx::sync(&mut app);
    crate::fx::switches::SWITCHES.settle();
    assert_eq!(owned_fx1().idx, [start[0], start[1], start[2] + 1]);
    // With the target published (the frame's snapshot) BEAT > acts without a frame again.
    *hub.snap.lock() = snapshot(&app);
    tap(&hub, &dev, 0x44);
    assert_eq!(owned_fx1().idx, [start[0], start[1], start[2] + 2]);
}

#[test]
fn an_fx_backlog_never_overwrites_a_controller_press_queued_ahead_of_it() {
    const TEST: &str = "midi::hidden_replay_tests::an_fx_backlog_never_overwrites_a_controller_press_queued_ahead_of_it";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    use crate::fx::switches::SWITCHES;
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    // The owner stalls: after FX1-1 ON it waits for the mailbox, which this test holds.
    let mailbox = crate::fx::live::MAIL.hold_producer();
    hub.input_message(&dev, [0x94, 0x40, 127], 0.0, 0, 0);
    wait_for("the owner took FX1-1 ON", || owned_fx1().params.slots[0].on);
    // FX1-2 ON waits in the owner's channel, behind the stall.
    hub.input_message(&dev, [0x94, 0x46, 127], 0.0, 0, 0);
    // Meanwhile the mouse keeps switching FX1-3 for more than 64 frames.
    for frame in 0..70 {
        app.px.fx[0].params.slots[2].on = frame % 2 == 1;
        crate::ui_fx::sync(&mut app);
    }
    assert!(
        !owned_fx1().params.slots[1].on,
        "the owner was still stalled"
    );
    drop(mailbox);
    SWITCHES.settle();
    let owned = owned_fx1();
    assert!(owned.params.slots[0].on, "FX1-1 ON");
    assert!(
        owned.params.slots[1].on,
        "the controller's FX1-2 ON, queued ahead of the backlog, was kept"
    );
    assert!(owned.params.slots[2].on, "the mouse's last FX1-3 edit");
    crate::ui_fx::sync(&mut app);
    let shown = app.px.fx[0].params.slots.map(|s| s.on);
    assert_eq!(shown, [true, true, true], "the interface shows the owner");
}

#[test]
fn minimised_unit_beat_buttons_and_rotary_apply_without_a_frame() {
    const TEST: &str =
        "midi::hidden_replay_tests::minimised_unit_beat_buttons_and_rotary_apply_without_a_frame";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    let dev = fx_unit_controller("Replay FX unit", Kind::Rotary);
    let knob = fx_unit_controller("Replay FX knob", Kind::KnobSlider);
    let period = || {
        let mut rack = crate::fx::RACK.lock();
        for _ in 0..4 {
            crate::fx::live::MAIL.receive(&mut rack);
        }
        rack.as_ref().map(|r| r.units[0].params)
    };
    let idx = |core: &crate::fx::switches::FxCore| core.idx;
    // FX1-1 ON with no frame, then the unit's BEAT >: no beat target, so every multi slot.
    tap(&hub, &dev, 0x40);
    let start = idx(&owned_fx1());
    tap(&hub, &dev, 0x44);
    assert_eq!(
        idx(&owned_fx1()),
        start.map(|i| i + 1),
        "BEAT > applied without a frame"
    );
    let heard = period().expect("the owner prepared the rack");
    let table = crate::fx::beat_table(heard.slots[0].kind).0;
    assert_eq!(
        heard.slots[0].value,
        table[start[0] + 1],
        "the next audio period plays the new beat"
    );
    // The relative rotary one step back (127 is -1).
    hub.input_message(&dev, [0xB4, 0x47, 127], 0.0, 0, 0);
    crate::fx::switches::SWITCHES.settle();
    assert_eq!(
        idx(&owned_fx1()),
        start,
        "BEAT rotary applied without a frame"
    );
    // A beat target selector chose FX1-3 (published with the frame's snapshot): BEAT < and the
    // absolute rotary only move that slot.
    app.midi.fx_beat_targets[0] = Some(2);
    *hub.snap.lock() = snapshot(&app);
    tap(&hub, &dev, 0x44);
    assert_eq!(idx(&owned_fx1()), [start[0], start[1], start[2] + 1]);
    hub.input_message(&knob, [0xB4, 0x47, 127], 0.0, 0, 0);
    crate::fx::switches::SWITCHES.settle();
    let kind = owned_fx1().params.slots[2].kind;
    let last = crate::fx::beat_table(kind).0.len() - 1;
    assert_eq!(
        idx(&owned_fx1()),
        [start[0], start[1], last],
        "the absolute rotary picks the target slot's beat by position"
    );
    let owned = owned_fx1();
    // Frames resume: the queued events are mirrors, nothing is applied twice.
    let queue = app.midi.rx.as_ref().unwrap().clone();
    while !queue.is_empty() {
        apply_pending(&mut app, &hub);
    }
    crate::ui_fx::sync(&mut app);
    crate::ui_fx::sync(&mut app);
    assert_eq!(
        app.px.fx[0].idx, owned.idx,
        "the interface mirrors the owner"
    );
    assert!(owned_fx1() == owned, "nothing was applied twice");
}

#[test]
fn fx_lamps_follow_the_switch_owner_while_hidden_and_through_the_first_frame() {
    const TEST: &str = "midi::hidden_replay_tests::fx_lamps_follow_the_switch_owner_while_hidden_and_through_the_first_frame";
    let Some((mut app, hub)) = fx_owner_fixture(TEST) else {
        return;
    };
    let dev = fx_unit_controller("Replay FX lamps", Kind::Rotary);
    dev.output_ready.store(true, Relaxed);
    hub.devices.lock().push(dev.clone());
    let lamp = |name: &str| {
        dev.leds
            .lock()
            .get(&(registry().tag(name), 0))
            .copied()
            .unwrap_or(Led::Off)
    };
    leds(&mut app, &hub);
    assert_eq!(lamp("FX1-1On"), Led::Off);
    // FX1-1 ON with the window hidden: the owner switches it on and the lamp follows, as the
    // `midi-leds` thread refreshes it while no frame runs.
    tap(&hub, &dev, 0x40);
    hub.fx_switch_lamps();
    assert_eq!(lamp("FX1-1On"), Led::On, "FX ON lamp without a frame");
    assert_eq!(lamp("FX1FXMode"), Led::Off);
    // The first frame back refreshes the lamps before the interface takes the owner's state
    // (`midi::poll` runs before `ui_fx::sync`): it must not put the old lamp back.
    apply_pending(&mut app, &hub);
    leds(&mut app, &hub);
    assert_eq!(lamp("FX1-1On"), Led::On, "the first frame kept the lamp");
    crate::ui_fx::sync(&mut app);
    leds(&mut app, &hub);
    assert_eq!(lamp("FX1-1On"), Led::On);
    // A mouse edit lights the lamp in its own frame, before the owner has taken it.
    app.px.fx[0].params.single = true;
    leds(&mut app, &hub);
    assert_eq!(lamp("FX1FXMode"), Led::On, "the interface's own edit");
}
