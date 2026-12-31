use super::*;
use crate::audio::{render_deck, Decoded};
use crate::midi::{apply_pending, input_acts, leds, output_acts, registry, Device, Hub};
use crate::midi_map::MidiMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

const DEVICE: &str = "DDJ-GRV6";
const PROFILE: &[u8] = include_bytes!("../profiles/DDJ-GRV6.csv");

#[test]
fn physical_keys_and_their_lamps_address_all_four_decks() {
    let mut map = MidiMap::load(DEVICE, Some(PROFILE), None).unwrap();
    let reg = registry();
    map.tag_inputs(|name| reg.tag(name));
    for n in 0..4 {
        let mut check = |channel, note, action| {
            let code = u16::from_be_bytes([channel, note]);
            let row = map.input_at(code).unwrap();
            assert_eq!(row.deck, n + 1);
            assert!(input_acts(&row.name, row.kind));
            let out = map.outputs_at(code);
            assert!(out
                .iter()
                .any(|e| e.name == row.name && e.deck == n + 1 && output_acts(&e.name, e.kind)));
            for (status, velocity, expected) in [
                (channel, 127, Val::On(true, 127)),
                (channel - 0x10, 64, Val::On(false, 0)),
            ] {
                let event = map.handle(&[status, note, velocity], 0.0).unwrap();
                assert_eq!(reg.get(event.tag).unwrap().act, Act::Keyboard(action));
                assert_eq!((event.deck, event.val), (n + 1, expected));
            }
        };
        check(0x90 + n, 0x69, Action::Mode);
        for slot in 0..8 {
            check(0x97 + 2 * n, 0x40 + slot, Action::Pad(slot));
            let shifted = match slot {
                6 => Action::Page(-1),
                7 => Action::Page(1),
                _ => Action::Delete(slot),
            };
            check(0x98 + 2 * n, 0x40 + slot, shifted);
        }
    }
}

/// The DDJ-REV5 and DDJ-REV7 mappings name Shift with Keyboard pads 7 and 8 by pad
/// (`PAD7_Keyboard+Shift`, #323). They turn the page, as Shift with those pads does where a
/// mapping names the page buttons (`Parameter1Left_Keyboard` on the GRV6 above, and the
/// Pad Editor's numbered rows), and light as those do.
#[test]
fn shifted_keyboard_pads_7_and_8_turn_the_page_by_name() {
    use crate::midi_csv::{Kind, PadType};
    let reg = registry();
    for (name, page, step) in [
        ("PAD7_Keyboard+Shift", "Parameter1Left_Keyboard", -1),
        ("PAD8_Keyboard+Shift", "Parameter1Right_Keyboard", 1),
    ] {
        let f = reg.by_name(name).expect(name);
        assert_eq!(f.act, Act::Keyboard(Action::Page(step)), "{name}");
        assert_eq!(f.act, reg.by_name(page).unwrap().act, "{name}");
        assert!(f.per_deck && !reg.learnable(name), "{name}");
        assert!(input_acts(name, Kind::Pad(PadType::ByDevice)), "{name}");
        assert!(output_acts(name, Kind::Indicator), "{name}");
    }
    // Pads 1 to 6 still delete their hot cue.
    assert_eq!(
        reg.by_name("PAD6_Keyboard+Shift").unwrap().act,
        Act::Keyboard(Action::Delete(5))
    );
}

#[test]
fn notes_choose_retrigger_and_gate_the_selected_cue_at_the_audible_pitch() {
    // Isolate the SQLite catalog and persisted page settings from concurrent tests.
    const CHILD: &str = "RECORDBOX_KEYBOARD_PAD_TEST";
    if std::env::var_os(CHILD).is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let test = std::thread::current();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
            .env("PREPDECK_DATA", tmp.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && out.contains("1 passed"),
            "{out}\n{}",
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
    app.prefs.perf_four = true;
    app.prefs.rb.gate_cue = true;
    app.prefs.quantize = false;
    app.deck_options.disable_play = false;
    app.midi.devices.push(DEVICE.into());
    let (hub, rx) = Hub::new(app.player.decks.clone(), crate::db::data_dir(), true);
    let map = MidiMap::load(DEVICE, Some(PROFILE), None).unwrap();
    let device = Device::mapped(DEVICE, DEVICE.into(), map, true, None);
    device.output_ready.store(true, Relaxed);
    hub.devices.lock().push(device.clone());
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    app.midi.rx = Some(rx);
    let edge = |app: &mut App, status, note, value| {
        hub.input_message(&device, [status, note, value], 0.0, 0, 0);
        apply_pending(app, &hub);
        leds(app, &hub);
        let mut out = device.out.lock();
        std::iter::from_fn(|| out.queue.pop()).collect::<Vec<_>>()
    };
    let click = |app: &mut App, status, note| {
        let output = edge(app, status, note, 127);
        edge(app, status, note, 0);
        output
    };
    const MODE: u8 = 0x91;
    const PAD: u8 = 0x99;
    const SHIFT: u8 = 0x9A;
    let out = click(&mut app, MODE, 0x69);
    assert!(out.contains(&[MODE, 0x69, 127]));
    assert_eq!(app.px.pad_mode, [0, PadMode::Keyboard.code(), 0, 0]);
    assert!(app.pads_pad_layout());
    click(&mut app, PAD, 0x40);
    click(&mut app, SHIFT, 0x47);
    assert_eq!(app.keyboard_page(1), 3);
    assert!(app.deck_of(1).cues.is_empty() && !app.player.decks[1].lock().playing);

    const RATE: u32 = 44_100;
    let frames = 4 * RATE as usize;
    let samples = (0..frames)
        .flat_map(|frame| {
            let v = 0.35 * (std::f32::consts::TAU * 220.0 * frame as f32 / RATE as f32).sin();
            [v, v]
        })
        .collect();
    let audio = Arc::new(Decoded {
        sr: RATE,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    });
    let id = app
        .db
        .insert_track(&crate::model::Track {
            path: "grv6-keyboard-tone.wav".into(),
            duration: 4.0,
            ..Default::default()
        })
        .unwrap();
    let deck = app.deck_of_mut(1);
    deck.track = Some(id);
    deck.duration = 4.0;
    deck.audio = Some(audio.clone());
    app.player.decks[1].lock().audio = Some(audio);
    app.with_deck(1, |a| a.seek(0.5));
    let out = click(&mut app, PAD, 0x41); // First B stores a cue, second B selects it.
    assert!(out.contains(&[PAD, 0x41, 127]) && out.contains(&[SHIFT, 0x41, 127]));
    let cues = app.db.cues(id).unwrap();
    assert_eq!((cues[0].slot, cues[0].start), (1, 0.5));
    assert!(app.deck_of(1).keyboard_selecting());
    let out = click(&mut app, PAD, 0x41);
    assert!(!app.deck_of(1).keyboard_selecting());
    assert!(out.contains(&[PAD, 0x40, 127]));
    assert!(!app.player.decks[1].lock().playing);

    app.with_deck(1, |a| a.seek(2.0));
    let out = edge(&mut app, PAD, 0x47, 127); // Default last pad is +7 semitones.
    assert!(out.contains(&[PAD, 0x47, 127]) && out.contains(&[PAD, 0x40, 0]));
    assert_eq!(app.deck_of(1).x.key_shift, 7);
    assert_eq!(app.deck_of(0).x.key_shift, 0);
    // Render a second through the deck's audio callback and measure the steady 220 Hz tone.
    {
        let mut engine = app.player.decks[1].lock();
        assert!(engine.playing);
        assert_eq!((engine.pos, engine.key_shift), (0.5 * f64::from(RATE), 7.0));
        let mut output = vec![0.0; 2 * RATE as usize];
        for samples in output.chunks_mut(1024) {
            render_deck(&mut engine, samples, 2, RATE);
        }
        let left: Vec<_> = output
            .chunks_exact(2)
            .skip((RATE / 2) as usize)
            .map(|p| p[0])
            .collect();
        let hz = 2.0
            * left
                .windows(2)
                .filter(|p| p[0] < 0.0 && p[1] >= 0.0)
                .count() as f64;
        assert!((hz - 329.63).abs() < 4.0, "rendered {hz} Hz");
    }
    app.with_deck(1, |a| a.hot_cue_up()); // An idle pad UI frame must preserve the held note.
    assert!(app.player.decks[1].lock().playing);
    edge(&mut app, PAD, 0x42, 127);
    assert_eq!(app.player.decks[1].lock().key_shift, 2.0);
    edge(&mut app, PAD - 0x10, 0x47, 64);
    assert!(app.player.decks[1].lock().playing);
    edge(&mut app, PAD, 0x42, 0);
    assert!(!app.player.decks[1].lock().playing);
    assert_eq!(app.player.decks[1].lock().pos, 0.5 * f64::from(RATE));

    click(&mut app, SHIFT, 0x46);
    assert_eq!((app.keyboard_page(0), app.keyboard_page(1)), (3, 2));
    click(&mut app, PAD, 0x40);
    assert_eq!(app.deck_of(1).x.key_shift, -8);
    let out = click(&mut app, SHIFT, 0x46);
    assert!(out.contains(&[SHIFT, 0x46, 0]));
    click(&mut app, SHIFT, 0x46);
    assert_eq!(app.keyboard_page(1), 1);
    click(&mut app, PAD, 0x40); // blank on the lowest page
    assert_eq!(app.deck_of(1).x.key_shift, -8);
    assert!(!app.player.decks[1].lock().playing);
    click(&mut app, SHIFT, 0x47);
    click(&mut app, SHIFT, 0x47);

    click(&mut app, MODE, 0x69);
    assert!(app.deck_of(1).keyboard_selecting());
    app.with_deck(1, |a| a.set_hot(0, 1.5, Some(2.0)));
    click(&mut app, PAD, 0x40);
    assert_eq!(app.deck_of(1).keyboard.cue, Some(0));

    // The routing ledger owns a shared gate for duplicate physical pads.
    // Detaching one connection cannot release the same held pad on the other.
    let peer = Device::mapped(
        "Test GRV6 peer",
        "peer".into(),
        MidiMap::load("Test GRV6 peer", Some(PROFILE), None).unwrap(),
        true,
        None,
    );
    hub.devices.lock().push(peer.clone());
    edge(&mut app, PAD, 0x47, 127);
    hub.input_message(&peer, [PAD, 0x47, 127], 0.0, 0, 0);
    apply_pending(&mut app, &hub);
    peer.alive.store(false, Relaxed);
    hub.release_device(&peer);
    apply_pending(&mut app, &hub);
    assert!(app.deck_of(1).keyboard.midi_held() && app.player.decks[1].lock().playing);
    edge(&mut app, PAD, 0x47, 0);
    assert!(!app.deck_of(1).keyboard.midi_held() && !app.player.decks[1].lock().playing);

    app.midi.hub = Some(hub.clone());
    hub.input_message(&device, [PAD, 0x47, 127], 0.0, 0, 0);
    app.with_deck(1, |a| {
        a.switch_pad_mode_code(PadMode::HotCue.code());
        a.switch_pad_mode_code(PadMode::Keyboard.code());
    });
    apply_pending(&mut app, &hub);
    assert!(
        !app.deck_of(1).keyboard.midi_held() && !app.player.decks[1].lock().playing,
        "an already-queued press from before the mode change belongs to the old bank"
    );
    edge(&mut app, PAD, 0x47, 127);
    assert!(app.deck_of(1).keyboard.midi_held());
    app.with_deck(1, |a| assert!(a.set_pad_mode(PadMode::HotCue)));
    assert!(!app.deck_of(1).keyboard.midi_held() && !app.player.decks[1].lock().playing);
    assert_eq!(app.deck_of(1).keyboard.cue, Some(0));
    assert_eq!(app.player.decks[1].lock().pos, 1.5 * f64::from(RATE));

    // Some controllers change the pad wire with the mode and never send OFF.
    // Returning to the bank must accept a new press even without that OFF.
    app.with_deck(1, |a| a.switch_pad_mode_code(PadMode::Keyboard.code()));
    app.with_deck(1, |a| a.set_playing(true));
    edge(&mut app, PAD, 0x47, 127);
    assert!(app.deck_of(1).keyboard.midi_held());
    app.with_deck(1, |a| assert!(a.set_pad_mode(PadMode::HotCue)));
    assert!(
        !app.deck_of(1).keyboard.midi_held() && app.player.decks[1].lock().playing,
        "leaving the pad mode must not stop ordinary PLAY"
    );

    // The load failure restores the old deck, but a note-off during loading
    // must not resurrect the old note or its momentary preview.
    app.with_deck(1, |a| {
        a.set_playing(false);
        a.switch_pad_mode_code(PadMode::Keyboard.code());
    });
    edge(&mut app, PAD, 0x47, 127);
    assert!(app.deck_of(1).keyboard.midi_held());
    let invalid_path = crate::db::data_dir().join("not-a-wave.wav");
    std::fs::write(&invalid_path, b"not a wave file").unwrap();
    let invalid_track = app
        .db
        .insert_track(&crate::model::Track {
            path: invalid_path.to_string_lossy().into_owned(),
            duration: 1.0,
            ..Default::default()
        })
        .unwrap();
    app.reload_tracks();
    app.deck_options.disable_load = false;
    app.prefs.deck_load_lock = false;
    app.with_deck(1, |a| a.load_track_here(invalid_track));
    assert_eq!(app.deck_of(1).track, Some(invalid_track));
    edge(&mut app, PAD, 0x47, 0);
    app.with_deck(1, |a| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while a.deck.loading.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "invalid fixture never failed"
            );
            a.poll_load();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    assert_eq!(app.deck_of(1).track, Some(id));
    assert_eq!(app.deck_of(1).keyboard.cue, Some(0));
    assert!(!app.deck_of(1).keyboard.midi_held() && app.deck_of(1).hot_preview.is_none());
    assert!(!app.player.decks[1].lock().playing);
    app.prefs.rb.gate_cue = false;
    click(&mut app, PAD, 0x41);
    assert!(app.player.decks[1].lock().playing);
    assert_eq!(app.player.decks[1].lock().loop_range, Some((1.5, 2.0)));
    let out = click(&mut app, SHIFT, 0x40);
    assert!(out.contains(&[SHIFT, 0x40, 0]));
    assert!(app.deck_of(1).keyboard_selecting());
    assert_eq!(
        app.db
            .cues(id)
            .unwrap()
            .iter()
            .map(|c| c.slot)
            .collect::<Vec<_>>(),
        [1]
    );
}
