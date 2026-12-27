use super::*;

const PROFILE: &[u8] = include_bytes!("profiles/OPUS-QUAD.csv");

fn controller(port: &str) -> Arc<Device> {
    Device::mapped(
        port,
        port.to_owned(),
        MidiMap::load(port, Some(PROFILE), None).unwrap(),
        true,
        None,
    )
}

#[test]
fn published_profile_has_unique_inputs_outputs_and_registered_actions() {
    let dev = controller("OPUS-QUAD");
    let map = dev.map.lock();
    assert_eq!(map.rejected, 0);
    assert_eq!(map.live_inputs().count(), 291);
    assert_eq!(map.outputs.len(), 144);
    let mut wires = std::collections::HashSet::new();
    for input in map.live_inputs() {
        assert!(
            input_acts(&input.e.name, input.e.kind),
            "input {:?}",
            input.e
        );
        assert!(wires.insert(input.e.code));
        if input.e.kind.is_14bit() {
            assert!(wires.insert(input.e.code + 0x20));
        }
    }
    assert_eq!(wires.len(), 295);
    wires.clear();
    for output in &map.outputs {
        assert!(output_acts(&output.name, output.kind), "output {output:?}");
        assert!(wires.insert(output.code), "{output:?}");
    }
    // Headphone CUE and Beat FX controls have no computer-to-unit column.
    for code in [0xB446, 0xB472, 0xB418] {
        assert!(!wires.contains(&code));
    }
    for n in 0..4u16 {
        for cc in [0xB064, 0xB01C, 0x9021, 0x9020, 0x9048, 0x9049, 0x904A] {
            assert!(map.live_inputs().any(|i| i.e.code == cc + 256 * n));
        }
        for code in [
            0xBB00 + n,
            0xBB04 + n,
            0x9051 + 256 * n,
            0x9008 + 256 * n,
            0x901C + 256 * n,
        ] {
            assert!(wires.contains(&code), "{code:04X}");
        }
    }
}

#[test]
fn opus_factory_aliases_bind_only_their_model_deck_and_wire() {
    const NATIVE: &[u8] = b"@file,1,OPUS-QUAD MIDI\nDeckState,,Button,9003,0,1,2,3,9003,0,1,2,3,RO,\nLoopHalfDouble,,Rotary,B02E,0,1,2,3,,,,,,,\nAutoLoop,,Button,9043,0,1,2,3,9043,0,1,2,3,,\nNeedleSearch,,Value,B01C,0,1,2,3,,,,,,Max=16383,\nShift,,Button,903F,0,1,2,3,,,,,,RO,\nNeedleSearch,Custom,Value,,B17F,,,,,,,,,Max=16383,\n";
    for port in [
        "OPUS-QUAD",
        "OPUS-QUAD MIDI",
        "MIDIIN (OPUS-QUAD MIDI)",
        "OPUS-QUAD:OPUS-QUAD MIDI 24:0",
        "OPUS-QUAD MIDI:OPUS-QUAD MIDI MIDI 1 25:0",
    ] {
        assert_eq!(
            crate::midi_csv::trial_profile(port),
            Some(crate::midi_csv::TrialProfile::OpusQuad)
        );
        let dev = Device::mapped(
            port,
            port.into(),
            MidiMap::load(port, Some(NATIVE), None).unwrap(),
            true,
            None,
        );
        let mut m = dev.map.lock();
        for (status, byte, name) in [
            (0x93, 3, "OpusDeckSelect"),
            (0xB3, 0x2E, "BeatLoopSelect"),
            (0x93, 0x43, "BeatLoopToggle"),
            (0xB3, 0x1C, "OpusNeedlePosition"),
            (0x93, 0x3F, "OpusShift"),
            (0xB1, 0x7F, "NeedleSearch"),
        ] {
            assert_eq!(
                m.handle(&[status, byte, 1], 0.0).unwrap().tag,
                registry().tag(name),
                "{port} {name}"
            );
        }
        assert!(dev
            .out_keys()
            .contains(&(registry().tag("OpusDeckSelect"), 4)));
    }
    for port in [
        "MIDIIN2 (OPUS-QUAD MIDI)",
        "OPUS-QUAD:OPUS-QUAD MIDI 24:1",
        "OPUS-QUAD MIDI 2",
    ] {
        assert_eq!(crate::midi_csv::trial_profile(port), None);
    }
}

#[test]
fn alternate_touch_release_layer_and_pc_exit_release_only_the_owning_source() {
    let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
    let (hub, rx) = Hub::new(decks, PathBuf::new(), true);
    hub.snap.lock().count = 4;
    hub.routing.lock().performance = true;
    let opus = controller("OPUS-QUAD");
    let peer = controller("OPUS-QUAD MIDI 2");
    let send = |dev: &Arc<Device>, packet| hub.input_message(dev, packet, 1.0, 0, 0);
    for n in 0..4u8 {
        let note = 0x90 + n;
        send(&opus, [note, 0x20, 127]);
        send(&opus, [note, 0x3f, 127]);
        send(&opus, [note, 0x48, 0]);
        assert!(!hub.routing.lock().jog_held(n + 1));
        send(&opus, [note, 0x48, 127]);
        send(&opus, [note, 0x3f, 0]);
        send(&opus, [note, 0x20, 0]);
        assert!(!hub.routing.lock().jog_held(n + 1));
    }
    // The OPUS modifier and a regular Shift mapping share the software shift gate.
    let generic = b"@file,1,Peer\nShift,,Button,,903F,,,,,,,,,Fast;,\n";
    let other = Device::mapped(
        "Peer",
        "peer".to_owned(),
        MidiMap::load("Peer", Some(generic), None).unwrap(),
        true,
        None,
    );
    send(&opus, [0x90, 0x3F, 127]);
    send(&other, [0x90, 0x3F, 127]);
    while rx.try_recv().is_ok() {}
    send(&opus, [0x90, 0x3F, 0]);
    assert!(rx.try_recv().is_err());
    send(&other, [0x90, 0x3F, 0]);
    assert!(matches!(
        rx.try_recv(),
        Ok(UiEvent::Control {
            val: Val::On(false, _),
            ..
        })
    ));
    send(&opus, [0x90, 0x20, 127]);
    send(&peer, [0x90, 0x20, 127]);
    send(&opus, [0x91, 0x20, 127]);
    send(&opus, [0x92, 3, 127]);
    assert!(hub.routing.lock().jog_held(1), "second port owns its touch");
    send(&peer, [0x90, 0x48, 0]);
    assert!(!hub.routing.lock().jog_held(1));
    assert!(
        hub.routing.lock().jog_held(2),
        "right side retains its touch"
    );
    send(&opus, [0xB1, 0x64, 0]);
    assert!(!hub.routing.lock().jog_held(2));
    send(&opus, [0xB1, 0x64, 127]);
    while rx.try_recv().is_ok() {}
    send(&opus, [0xB3, 0x1C, 127]);
    send(&opus, [0xB3, 0x1C, 0]);
    send(&opus, [0x93, 0x20, 127]);
    send(&opus, [0xB3, 0x1C, 1]);
    let needle: Vec<_> = rx
        .try_iter()
        .filter_map(|e| match e {
            UiEvent::Control {
                deck: 4,
                val: Val::Needle { step, held },
                ..
            } => Some((step, held)),
            _ => None,
        })
        .collect();
    assert_eq!(needle, [(400, false), (0, true)]);
}

#[test]
fn xdj_needle_uses_the_full_strip_and_never_seeks_on_release() {
    let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
    let (hub, rx) = Hub::new(decks, PathBuf::new(), true);
    hub.snap.lock().count = 4;
    hub.routing.lock().performance = true;
    for model in ["XDJ-700", "XDJ-1000", "XDJ-1000MK2"] {
        let profile = crate::midi_csv::trial_profile(model).unwrap();
        let map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
        let dev = Device::mapped(model, model.into(), map, true, None);
        for n in 0..4 {
            let send = |packet| hub.input_message(&dev, packet, 1.0, 0, 0);
            send([0xb0 + n, 0x1c, 1]);
            send([0xb0 + n, 0x1c, 64]);
            send([0x90 + n, 0x20, 127]);
            send([0xb0 + n, 0x1c, 127]);
            send([0xb0 + n, 0x1c, 0]);
            send([0x90 + n, 0x20, 0]);
            let needle: Vec<_> = rx
                .try_iter()
                .filter_map(|e| match e {
                    UiEvent::Control {
                        deck,
                        val: Val::Needle { step, held },
                        ..
                    } => Some((deck, step, held)),
                    _ => None,
                })
                .collect();
            let d = n + 1;
            assert_eq!(
                needle,
                [(d, 0, false), (d, 200, false), (d, 400, true)],
                "{model} deck {d}"
            );
        }
    }
}

#[test]
fn four_deck_beat_loop_jump_fx_and_mixer_follow_physical_messages() {
    const TEST: &str =
        "midi::opus_tests::four_deck_beat_loop_jump_fx_and_mixer_follow_physical_messages";
    const CHILD: &str = "RECORDBOX_OPUS_TEST_PROFILE";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, dir.path())
            .env("PREPDECK_DATA", dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    assert_eq!(std::env::var_os(CHILD), std::env::var_os("PREPDECK_DATA"));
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
    app.prefs.loop_beats = 4.0;
    app.prefs.quantize = false;
    let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), false);
    let opus = controller("OPUS-QUAD");
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    app.midi.rx = Some(rx);
    let send = |app: &mut App, msg| {
        hub.input_message(&opus, msg, 1.0, 0, 0);
        apply_pending(app, &hub);
    };
    app.prefs.perf_lay.zoom = [4; 3];
    let span = crate::ui_perf_layouts::span(&app).unwrap();
    send(&mut app, [0xB0, 0x60, 2]);
    assert!(crate::ui_perf_layouts::span(&app).unwrap() < span);
    send(&mut app, [0xB0, 0x60, 126]);
    assert_eq!(crate::ui_perf_layouts::span(&app).unwrap(), span);
    send(&mut app, [0xB2, 0x2E, 2]);
    assert_eq!(app.prefs.loop_beats, 4.0);
    for (n, size) in [4.0, 4.0, 16.0, 4.0].into_iter().enumerate() {
        assert_eq!(app.with_deck(n as u8, |a| a.prefs.loop_beats), size);
    }
    send(&mut app, [0x92, 3, 127]);
    assert_eq!(app.px.active, 2);
    let audio = Arc::new(crate::audio::Decoded {
        sr: 1000,
        samples: vec![0.0; 120_000],
        raw_frames: 60_000,
        truncated: false,
        damaged: 0,
    });
    app.deck.audio = Some(audio.clone());
    app.player.state.lock().audio = Some(audio);
    app.deck.duration = 60.0;
    app.deck.beats = (0..120)
        .map(|i| Beat {
            time: i as f64 * 0.5,
            bpm: 120.0,
            beat: (i % 4 + 1) as u8,
            index: i,
        })
        .collect();
    send(&mut app, [0x92, 0x43, 127]);
    let initial = app.loop_active().unwrap();
    assert!((initial.1 - initial.0 - 8.0).abs() < 0.01);
    send(&mut app, [0x92, 0x4A, 127]);
    send(&mut app, [0x92, 0x4A, 0]);
    assert_eq!(app.prefs.loop_beats, 8.0);
    assert_eq!(app.loop_active(), Some(initial));
    send(&mut app, [0x92, 0x2C, 127]);
    let moved = app.loop_active().unwrap();
    assert_eq!(moved, (initial.0 + 4.0, initial.1 + 4.0));
    send(&mut app, [0xB2, 0x2E, 127]);
    assert_eq!(app.loop_active(), Some((moved.0, moved.0 + 4.0)));
    send(&mut app, [0x92, 0x43, 127]);
    assert!(app.loop_active().is_none());
    send(&mut app, [0x92, 0x44, 127]);
    assert_eq!(app.loop_active(), Some((moved.0, moved.0 + 4.0)));
    app.deck.beats = (0..48)
        .map(|i| Beat {
            time: if i <= 4 {
                i as f64 * 0.5
            } else {
                2.0 + (i - 4) as f64 * 0.25
            },
            bpm: if i < 4 { 120.0 } else { 240.0 },
            beat: (i % 4 + 1) as u8,
            index: i,
        })
        .collect();
    app.prefs.loop_beats = 2.0;
    app.player.state.lock().loop_range = Some((1.0, 2.0));
    app.seek(1.5);
    send(&mut app, [0x92, 0x2C, 127]);
    assert_eq!(app.loop_active(), Some((2.0, 2.5)));
    assert_eq!(
        app.pos(),
        2.25,
        "playhead phase follows the loop across the tempo change"
    );
    send(&mut app, [0x92, 0x2D, 127]);
    assert_eq!(app.loop_active(), Some((1.0, 2.0)));
    for cc in [
        0x2A, 0x37, 0x33, 0x2B, 0x36, 0x35, 0x3B, 0x32, 0x39, 0x3F, 0x3A, 0x2E, 0x3D, 0x3E,
    ] {
        send(&mut app, [0xB4, cc, 127]);
        let set = app.px.fx[0].params.slots[0].kind;
        assert_eq!(
            set,
            match cc {
                0x2A => crate::fx::Kind::Delay,
                0x37 => crate::fx::Kind::Echo,
                0x33 => crate::fx::Kind::PingPong,
                0x2B => crate::fx::Kind::Spiral,
                0x36 => crate::fx::Kind::Reverb,
                0x35 => crate::fx::Kind::Trans,
                0x3B => crate::fx::Kind::Filter,
                0x32 => crate::fx::Kind::Flanger,
                0x39 => crate::fx::Kind::Phaser,
                0x3F => crate::fx::Kind::Pitch,
                0x3A => crate::fx::Kind::SlipRoll,
                0x2E => crate::fx::Kind::Roll,
                0x3D => crate::fx::Kind::VinylBrake,
                _ => crate::fx::Kind::Helix,
            }
        );
        send(&mut app, [0xB4, cc, 0]);
        assert_eq!(app.px.fx[0].params.slots[0].kind, set);
    }
    send(&mut app, [0xB4, 0x37, 127]);
    app.px.fx[0].params.bpm.fill(120.0);
    send(&mut app, [0xB4, 0x2D, 30]);
    assert_eq!(app.px.fx[0].params.slots[0].time_ms, Some(530.0));
    app.px.fx[0].params.bpm.fill(60.0);
    send(&mut app, [0xB4, 0x2D, 98]);
    assert_eq!(app.px.fx[0].params.slots[0].time_ms, Some(500.0));
    app.px.fx[0].tap_bpm = 60.0;
    app.px.fx[0].auto = false;
    // The RX3 native export assigns the same TIME action to normal and shifted encoders.
    let native = b"@file,1,XDJ-RX3\nFX1AdjustTime,,Rotary,B42D,,,,,,,,,,,\nFX1AdjustTime,,Rotary,B43C,,,,,,,,,,,\n";
    let rx3 = Device::mapped(
        "XDJ-RX3",
        "RX3".into(),
        MidiMap::load("XDJ-RX3", Some(native), None).unwrap(),
        true,
        None,
    );
    for (addr, byte, expected) in [(0x2D, 1, 501.0), (0x3C, 127, 500.0)] {
        hub.input_message(&rx3, [0xB4, addr, byte], 1.0, 0, 0);
        apply_pending(&mut app, &hub);
        assert_eq!(app.px.fx[0].params.slots[0].time_ms, Some(expected));
    }
    send(&mut app, [0xB4, 0x4D, 127]);
    assert_eq!(app.px.fx[0].params.slots[0].time_ms, None);
    app.px.fx[0].auto = true;
    app.px.fx[0].params.assign[crate::fx::SAMPLER] = true;
    app.prefs.sampler.bpm = 150.0;
    let sampler_period = (400.0 * app.px.fx[0].params.slots[0].value).round();
    send(&mut app, [0xB4, 0x2D, 1]);
    assert_eq!(
        app.px.fx[0].params.slots[0].time_ms,
        Some(sampler_period + 1.0)
    );
    app.px.fx[0].params.assign.fill(false);
    send(&mut app, [0xB4, 0x36, 127]);
    send(&mut app, [0xB4, 0x2D, 1]);
    assert_eq!(app.px.fx[0].params.slots[0].value, 51.0);
    for (channel, cc) in [0x41, 0x42, 0x43, 0x44].into_iter().enumerate() {
        for (value, choice) in [(0, 1), (64, 0), (127, 2)] {
            send(&mut app, [0xB4, cc, value]);
            assert_eq!(app.px.mix[channel].assign, choice);
        }
    }
    // A GUI-only effect in either unit must remain inaudible while the hidden
    // rack processes an explicit hardware assignment on the other slot.
    app.prefs.perf_fx = false;
    app.prefs.fx.mfx.enabled = false;
    app.prefs.fx.effect.release_units = 1;
    crate::ui_fx::sync(&mut app);
    app.px.fx[0].params.single = false;
    app.px.fx[0].params.assign.fill(false);
    app.px.fx[1].params.assign[1] = true;
    app.px.fx[1].params.slots[0].on = true;
    app.px.fx[0].params.slots[1].on = true;
    send(&mut app, [0xB4, 0x37, 127]);
    send(&mut app, [0xB4, 0x5B, 127]);
    send(&mut app, [0xB4, 0x72, 127]);
    crate::ui_fx::sync(&mut app);
    assert!(
        !crate::fx::RACK.lock().as_ref().is_some_and(|r| r.active()),
        "no assigned target"
    );
    app.px.fx[0].params.assign[0] = true;
    app.px.fx[0].auto = false;
    app.px.fx[0].tap_bpm = 120.0;
    send(&mut app, [0xB4, 0x2D, 10]);
    crate::ui_fx::sync(&mut app);
    {
        let mut rack = crate::fx::RACK.lock();
        let rack = rack.as_mut().unwrap();
        assert!(rack.active() && rack.enabled);
        assert!(rack.units[0].params.slots[0].on);
        assert!(!rack.units[0].params.slots[1].on);
        assert!(!rack.units[1].params.assign[1]);
        assert_eq!(rack.units[0].params.slots[0].time_ms, Some(510.0));
        let mut signal = vec![0.0f32; 37_000 * 2];
        signal[20_000..20_002].fill(1.0);
        for chunk in signal.chunks_mut(480 * 2) {
            rack.process(0, chunk, 48000);
        }
        assert!(
            signal[(34_480 - 3) * 2..(34_480 + 4) * 2]
                .iter()
                .any(|v| v.abs() > 0.1),
            "510 ms repeat from a hidden panel"
        );

        // Put a distinct burst directly before OFF. Its first repeat is still
        // one delay period away and cannot be mistaken for a release click.
        let mut burst = [0.5; 64];
        rack.process(0, &mut burst, 48_000);
        assert_eq!(burst, [0.5; 64], "the live Echo remains additive");
    }
    send(&mut app, [0xB4, 0x72, 127]);
    crate::ui_fx::sync(&mut app);
    assert!(
        !app.px.fx[0].params.slots[0].on,
        "physical OFF updates the mapped slot immediately"
    );
    assert!(
        !app.px.fx[0].hardware_slots[0],
        "hardware no longer owns the hidden slot"
    );
    {
        let mut shared = crate::fx::RACK.lock();
        let rack = shared.as_mut().unwrap();
        assert!(
            !rack.enabled,
            "OFF deactivates the hidden rack for new input"
        );
        assert!(
            rack.active(),
            "previously recorded Echo still needs drain callbacks"
        );

        // (#258: the tail rings until the 0.7 feedback has taken it 60 dB down: 21 repeats of
        // 510 ms, 10.7 s, then the gate closes.)
        let mut tail = vec![0.0; 12 * 48_000 * 2];
        // A dry marker immediately after OFF arrives before any old repeat.
        tail[..2].copy_from_slice(&[0.125, -0.0625]);
        for block in tail.chunks_mut(480 * 2) {
            rack.process(0, block, 48_000);
        }
        assert_eq!(&tail[..2], &[0.125, -0.0625], "dry audio stays at unity");
        assert!(tail.iter().all(|v| v.is_finite()));
        let repeat = 24_480;
        assert!(
            tail[2 * (repeat - 36)..2 * (repeat + 4)]
                .iter()
                .any(|v| v.abs() > 0.01),
            "the existing 510 ms repeat must survive a physical OFF"
        );
        assert!(
            tail[11 * 48_000 * 2..].iter().all(|&v| v == 0.0),
            "the tail reaches silence"
        );
        assert!(
            !rack.active(),
            "the hidden rack sleeps once the bounded tail drains"
        );
    }
    assert!(
        app.px.fx[1].params.slots[0].on,
        "the visible slot will resume when the GUI panel is reopened"
    );
    send(&mut app, [0xB4, 0x05, 127]);
    assert_eq!(crate::ui_fx::routed_color(&app, 0).1, 1.0);
    assert_eq!(crate::ui_fx::routed_color(&app, 1).1, 0.5);
    send(&mut app, [0xB4, 0x05, 64]);
    assert_eq!(crate::ui_fx::routed_color(&app, 0).1, 0.5);
    let color_map = b"@file,1,Test\nCFXParameterSampler,,KnobSlider,B00A,,,,,,,,,,,\n";
    let color_dev = Device::mapped(
        "Test COLOR",
        "Test".into(),
        MidiMap::load("Test", Some(color_map), None).unwrap(),
        false,
        None,
    );
    app.prefs.sampler.cfx_on_sampler = true;
    for value in [127, 64] {
        hub.input_message(&color_dev, [0xB0, 0x0A, value], 2.0, 0, 0);
        apply_pending(&mut app, &hub);
        crate::ui_fx::sync(&mut app);
        let rack = crate::fx::RACK.lock();
        assert_eq!(rack.as_ref().unwrap().sampler_in_use(), value == 127);
        assert_eq!(rack.as_ref().unwrap().active(), value == 127);
    }
    let rel_map = b"@file,1,Test\nFX1ReleaseFXOn,,Button,9053,,,,,,,,,,,\n";
    let rel_dev = Device::mapped(
        "Test",
        "Test".into(),
        MidiMap::load("Test", Some(rel_map), None).unwrap(),
        false,
        None,
    );
    for (velocity, active) in [(127, true), (0, false)] {
        hub.input_message(&rel_dev, [0x90, 0x53, velocity], 2.0, 0, 0);
        apply_pending(&mut app, &hub);
        crate::ui_fx::sync(&mut app);
        let rack = crate::fx::RACK.lock();
        assert_eq!(rack.as_ref().unwrap().master_release.is_some(), active);
        assert_eq!(rack.as_ref().unwrap().active(), active);
    }
    let gui_fx = registry().by_name("FX1-1On").unwrap();
    apply(
        &mut app,
        &hub,
        "keyboard",
        gui_fx,
        0,
        Val::On(true, 127),
        false,
        0,
    );
    crate::ui_fx::sync(&mut app);
    assert!(
        !crate::fx::RACK.lock().as_ref().unwrap().active(),
        "a GUI shortcut keeps the collapsed panel bypassed"
    );
    assert!(app.px.fx[0].params.slots[0].on);
    app.prefs.perf_fx = true;
    crate::ui_fx::sync(&mut app);
    assert!(
        crate::fx::RACK.lock().as_ref().unwrap().units[1]
            .params
            .assign[1],
        "reopening restores the GUI's target"
    );
    app.prefs.perf_fx = false;
    crate::ui_fx::sync(&mut app);
    assert!(!crate::fx::RACK.lock().as_ref().unwrap().active());
}

#[test]
fn hardware_time_drives_actual_echo_spacing_across_tempo_changes() {
    use crate::fx::{Kind, Rack, SlotParams};
    let mut rack = Rack::new();
    rack.enabled = true;
    let unit = &mut rack.units[0];
    unit.params.assign.fill(false);
    unit.params.assign[0] = true;
    unit.params.slots[0] = SlotParams {
        on: true,
        level: 1.0,
        time_ms: Some(137.0),
        ..SlotParams::new(Kind::Echo)
    };
    let assign = unit.params.assign;
    unit.prepare(&assign);
    let rate = 48000;
    let click = 10000_usize;
    let period = rate as usize * 137 / 1000;
    let mut audio = vec![0.0f32; (click + 3 * period) * 2];
    audio[click * 2..click * 2 + 2].fill(1.0);
    for (i, chunk) in audio.chunks_mut(480 * 2).enumerate() {
        rack.units[0].params.bpm[0] = if i < 23 { 90.0 } else { 150.0 };
        rack.process(0, chunk, rate);
    }
    let peak = |at: usize| {
        audio[(at - 3) * 2..(at + 4) * 2]
            .iter()
            .map(|v| v.abs())
            .fold(0.0, f32::max)
    };
    assert!(peak(click + period) > 0.1, "first repeat at 137 ms");
    assert!(
        peak(click + 2 * period) > 0.05,
        "second repeat still at 274 ms"
    );
    assert!(peak(click + period / 2) < 1e-5);
}
