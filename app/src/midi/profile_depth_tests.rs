//! Controls added to shipped profiles from their cited public sources. Each table
//! entry is a published wire; replaying it must reach the named Recordbox action.
use super::*;
use crate::midi_csv::{trial_profile, TrialProfile};

fn loaded(port: &str) -> MidiMap {
    let profile = trial_profile(port).unwrap_or_else(|| panic!("no profile for {port}"));
    let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
    assert_eq!(map.rejected, 0, "{port}");
    map.tag_inputs(|name| registry().tag(name));
    map
}

fn reaches(map: &mut MidiMap, msg: [u8; 3], name: &str, deck: u8) -> Val {
    let tag = registry().tag(name);
    assert_ne!(tag, 0, "{name}");
    let event = map
        .handle(&msg, 1.0)
        .unwrap_or_else(|| panic!("{msg:02x?} is unmapped, expected {name}"));
    assert_eq!((event.tag, event.deck), (tag, deck), "{msg:02x?} {name}");
    event.val
}

/// DJM-900NXS operating instructions, List of MIDI Messages (pp. 21–22), MIDI channel 1.
#[test]
fn djm900nxs_color_and_beat_fx_reach_the_software_units() {
    let mut map = loaded("MIDIIN (Pioneer DJM-900NXS)");
    for (cc, name) in [
        (0x05, "CFXParameterCH1"),
        (0x0a, "CFXParameterCH2"),
        (0x16, "CFXParameterCH3"),
        (0x53, "CFXParameterCH4"),
        (0x5b, "FX1-1"),
    ] {
        assert_eq!(reaches(&mut map, [0xb0, cc, 0], name, 0).unit(), Some(0.0));
        assert_eq!(
            reaches(&mut map, [0xb0, cc, 127], name, 0).unit(),
            Some(1.0)
        );
    }
    for (cc, name) in [
        (0x55, "CFXSelect.NOISE"),
        (0x69, "CFXSelect.SPACE"),
        (0x6b, "CFXSelect.DUBECHO"),
        (0x56, "CFXSelect.CRUSH"),
        (0x57, "CFXSelect.FILTER"),
        (0x2a, "FX1-1Select.DELAY"),
        (0x37, "FX1-1Select.ECHO"),
        (0x2b, "FX1-1Select.SPIRAL"),
        (0x36, "FX1-1Select.REVERB"),
        (0x35, "FX1-1Select.TRANS"),
        (0x3b, "FX1-1Select.FILTER"),
        (0x32, "FX1-1Select.FLANGER"),
        (0x39, "FX1-1Select.PHASER"),
        (0x33, "FX1-1Select.ROBOT"),
        (0x3a, "FX1-1Select.SLIPROLL"),
        (0x2e, "FX1-1Select.ROLL"),
        (0x2f, "FX1-1Select.REVROLL"),
        (0x22, "FX1Assign.CH1"),
        (0x23, "FX1Assign.CH2"),
        (0x24, "FX1Assign.CH3"),
        (0x25, "FX1Assign.CH4"),
        (0x29, "FX1Assign.MASTER"),
        (0x4c, "FX1-1BeatDown"),
        (0x4d, "FX1-1BeatUp"),
        (0x4e, "FX1TapBeatWithLongPress"),
        (0x72, "FX1-1On"),
        (0x73, "LinkCue"),
    ] {
        assert_eq!(
            reaches(&mut map, [0xb0, cc, 127], name, 0),
            Val::On(true, 127)
        );
        assert_eq!(reaches(&mut map, [0xb0, cc, 0], name, 0), Val::On(false, 0));
    }
    // CH SELECT is a rotary switch: an assignment lasts while its position is held.
    for (name, target) in [
        ("FX1Assign.CH2", 1),
        ("FX1Assign.MASTER", crate::fx::MASTER as u8),
    ] {
        assert_eq!(
            registry().by_name(name).unwrap().act,
            Act::FxAssignHold(0, target)
        );
    }
    // GATE/COMP, MELODIC, SND/RTN, MIC, CF.A, CF.B, the absolute TIME pair, AUTO/TAP,
    // the Beat FX CUE, X-PAD, booth, balance and the curve switches stay unbound.
    for cc in [
        0x6a, 0x3d, 0x3e, 0x26, 0x27, 0x28, 0x0d, 0x2d, 0x45, 0x4b, 0x74, 0x19, 0x17, 0x5e, 0x5f,
        0x21,
    ] {
        assert!(
            map.handle(&[0xb0, cc, 127], 2.0).is_none(),
            "CC {cc:02X} has no software equivalent"
        );
    }
    assert!(map.handle(&[0x90, 0x76, 127], 2.0).is_none(), "QUANTIZE");
    assert!(map.handle(&[0xb1, 0x72, 127], 2.0).is_none(), "channel 2");
}

/// CDJ-2000NXS2 operating instructions, List of MIDI Messages (p. 38).
#[test]
fn cdj2000nxs2_needle_time_mode_and_beat_jump_reach_each_deck() {
    let mut map = loaded("MIDIIN (Pioneer CDJ-2000NXS2)");
    for n in 0..4u8 {
        let deck = n + 1;
        assert_eq!(
            reaches(&mut map, [0xb0 + n, 0x1c, 64], "XDJNeedlePosition", deck),
            Val::Raw(64)
        );
        assert_eq!(
            reaches(&mut map, [0xb0 + n, 0x1c, 0], "XDJNeedlePosition", deck),
            Val::Raw(0)
        );
        for (note, name) in [
            (0x0e, "TimeMode"),
            (0x38, "BeatJumpFwd"),
            (0x39, "BeatJumpBack"),
        ] {
            assert_eq!(
                reaches(&mut map, [0x90 + n, note, 127], name, deck),
                Val::On(true, 127)
            );
            assert_eq!(
                reaches(&mut map, [0x80 + n, note, 64], name, deck),
                Val::On(false, 0)
            );
        }
        // HOT CUE CALL/DELETE and EJECT have no Recordbox action.
        for note in [0x13, 0x2f] {
            assert!(map.handle(&[0x90 + n, note, 127], 2.0).is_none());
        }
    }
}

/// The XDJ-700, XDJ-1000 and XDJ-1000MK2 input charts list TIME/AUTO CUE on note 0E.
#[test]
fn xdj_players_time_mode_reaches_each_deck() {
    for model in ["XDJ-700", "XDJ-1000", "XDJ-1000MK2"] {
        let mut map = loaded(&format!("MIDIIN (Pioneer {model})"));
        for n in 0..4u8 {
            assert_eq!(
                reaches(&mut map, [0x90 + n, 0x0e, 127], "TimeMode", n + 1),
                Val::On(true, 127)
            );
            assert_eq!(
                reaches(&mut map, [0x80 + n, 0x0e, 64], "TimeMode", n + 1),
                Val::On(false, 0)
            );
        }
    }
}

/// XDJ-XZ List of MIDI Messages E3, DECK section 27: NEEDLE POSITION (GUI).
#[test]
fn xdj_xz_needle_strip_reaches_each_deck() {
    let mut map = loaded("MIDIIN (Pioneer DJ XDJ-XZ (1))");
    for n in 0..4u8 {
        assert_eq!(
            reaches(&mut map, [0xb0 + n, 0x1c, 127], "XDJNeedlePosition", n + 1),
            Val::Raw(127)
        );
    }
    // The mixer section uses channel 5 on the second port, outside this profile.
    assert!(map.handle(&[0xb4, 0x1c, 127], 2.0).is_none());
}

/// Inpulse 200 SHIFT layer and FX pads, wires as in the Hercules Technical Support
/// mapping for Mixxx; the signed formats are those of hercules.rs.
#[test]
fn inpulse_200_shift_layer_and_fx_pads_reach_both_decks() {
    let model = TrialProfile::Inpulse200;
    let port = format!("{}:{} MIDI 1 31:0", model.model(), model.model());
    let mut map = loaded(&port);
    for side in 0..2u8 {
        let deck = side + 1;
        let shift = 0x94 + side;
        for (note, name) in [
            (0x06, "JumpToTrackStart"),
            (0x05, "Master"),
            (0x09, "LoopHalf"),
            (0x0a, "LoopDouble"),
            (0x08, "JogTouch"),
        ] {
            assert_eq!(
                reaches(&mut map, [shift, note, 127], name, deck),
                Val::On(true, 127)
            );
            assert_eq!(
                reaches(&mut map, [shift - 0x10, note, 64], name, deck),
                Val::On(false, 0)
            );
        }
        for (value, delta) in [(0x01, 1), (0x7f, -1)] {
            assert_eq!(
                reaches(&mut map, [0xb4 + side, 0x0a, value], "JogSearch", deck),
                Val::Jog { delta, t_ms: 1.0 }
            );
        }
        let pads = 0x96 + side;
        for pad in 0..4u8 {
            let name = format!("PAD{}_PadFx1", pad + 1);
            assert_eq!(
                reaches(&mut map, [pads, 0x20 + pad, 127], &name, deck),
                Val::On(true, 127)
            );
            let lamp = map
                .outputs_at(u16::from_be_bytes([pads, 0x20 + pad]))
                .pop()
                .unwrap();
            assert_eq!((lamp.name.as_str(), lamp.deck), (name.as_str(), deck));
            assert_eq!(map.led_message(&lamp, 127), [pads, 0x20 + pad, 0x7f]);
            assert_eq!(map.led_message(&lamp, 0), [pads, 0x20 + pad, 0]);
        }
        // Shifted FX pads have no published function.
        assert!(map.handle(&[pads, 0x28, 127], 2.0).is_none());
    }
    for (value, step) in [(0x3f, 63), (0x41, -63)] {
        assert_eq!(
            reaches(&mut map, [0xb3, 0x01, value], "BrowseFast", 0),
            Val::Rel(step)
        );
    }
}

/// Every row of the deepened profiles is routed in each direction it declares.
#[test]
fn deepened_profiles_route_every_declared_row() {
    let inpulse = TrialProfile::Inpulse200;
    for port in [
        "MIDIIN (Pioneer DJM-900NXS)".to_string(),
        "MIDIIN (Pioneer CDJ-2000NXS2)".into(),
        "MIDIIN (Pioneer XDJ-700)".into(),
        "MIDIIN (Pioneer XDJ-1000)".into(),
        "MIDIIN (Pioneer XDJ-1000MK2)".into(),
        "MIDIIN (Pioneer DJ XDJ-XZ (1))".into(),
        "XDJ-AZ".into(),
        format!("{}:{} MIDI 1 31:0", inpulse.model(), inpulse.model()),
        "MIDIIN (Numark Party Mix II)".into(),
    ] {
        let profile = trial_profile(&port).unwrap_or_else(|| panic!("{port}"));
        let csv = crate::midi_csv::CsvFile::parse(profile.csv()).unwrap();
        for row in csv.rows() {
            if row.input.iter().any(Option::is_some) {
                assert!(mapped_input_acts(&port, row), "{port} input {}", row.name);
            }
            assert!(mapped_output_acts(&port, row), "{port} output {}", row.name);
        }
    }
}

fn nts3() -> TrialProfile {
    TrialProfile::templates()
        .find(|profile| profile.model() == "Korg NTS-3")
        .unwrap()
}

/// Compare the shipping template with a test-only, explicitly coarse Y row.
/// Count decoded depth events, not timing or physical USB reports.
#[test]
fn nts3_pad_y_resolution_and_message_counts() {
    let profile = nts3();
    let mut paired = MidiMap::load(profile.model(), Some(profile.csv()), None).unwrap();
    let coarse_csv = b"@file,1,Korg NTS-3\nFX1-1,Pad Y,KnobSlider,B00D,,,,,,,,,,,\n";
    let mut coarse = MidiMap::load(profile.model(), Some(coarse_csv), None).unwrap();
    for map in [&mut paired, &mut coarse] {
        map.tag_inputs(|name| registry().tag(name));
    }
    let mut counts = [0, 0];
    let mut last = None;
    for msb in 0..=127 {
        let high = [0xb0, 0x0d, msb];
        let at = reaches(&mut coarse, high, "FX1-1", 0).position14().unwrap();
        assert!(last.is_none_or(|prev| at > prev));
        last = Some(at);
        counts[0] += 1;
        assert!(coarse.handle(&[0xb0, 0x2d, 1], 1.0).is_none());
        for lsb in 0..=127 {
            assert!(paired.handle(&high, 1.0).is_none());
            let low = [0xb0, 0x2d, lsb];
            let raw = i32::from(msb) * 128 + i32::from(lsb);
            assert_eq!(
                reaches(&mut paired, low, "FX1-1", 0).position14(),
                Some(raw)
            );
            counts[1] += 1;
        }
    }
    assert_eq!(counts, [128, 16384]);
}

#[test]
fn nts3_master_touch_depth_and_input_lifecycle() {
    use crate::fx::{CHANNELS, MASTER};
    const TEST: &str = "midi::profile_depth_tests::nts3_master_touch_depth_and_input_lifecycle";
    let Some((mut app, hub)) = tests::isolated_performance(TEST) else {
        return;
    };
    const DOWN: [u8; 3] = [0xb0, 0x66, 0x7f];
    const HIGH: [u8; 3] = [0xb0, 0x0d, 0x40];
    const LOW: [u8; 3] = [0xb0, 0x2d, 0x00];
    const UP: [u8; 3] = [0xb0, 0x66, 0x00];
    let connect = |name: &str, id: &str| {
        let dev = Device::mapped(name, id.into(), MidiMap::new(name), false, None);
        hub.devices.lock().push(dev.clone());
        hub.set_session_profile(&dev, Some(nts3()));
        assert!(dev.profile_trial_active());
        dev
    };
    let replay = |app: &mut App, dev: &Arc<Device>, epoch, msg, count: u64| {
        let before = app.midi.handled;
        hub.input_message(dev, msg, 1.0, hub.mode_epoch.load(Relaxed), epoch);
        apply_pending(app, &hub);
        assert_eq!(app.midi.handled - before, count, "{msg:02x?}");
    };
    let first = connect("Total FX pad", "port A");
    let epoch = first.input_epoch.load(Relaxed);
    let send = |app: &mut App, msg, count| replay(app, &first, epoch, msg, count);
    let none = [false; CHANNELS];
    let mut master = none;
    master[MASTER] = true;
    let fx = &mut app.px.fx[0].params;
    fx.single = true;
    fx.assign = none;
    fx.assign[0] = true;
    fx.one.level = 0.25;
    *hub.snap.lock() = snapshot(&app);

    send(&mut app, DOWN, 1);
    assert_eq!(app.px.fx[0].params.assign, master);
    send(&mut app, HIGH, 0);
    assert_eq!(app.px.fx[0].params.one.level, 0.25);
    send(&mut app, LOW, 1);
    assert_eq!(app.px.fx[0].params.one.level, 0.5);
    send(&mut app, UP, 1);
    assert_eq!(app.px.fx[0].params.assign, none);

    // A fine-only update can use the previous coarse byte. Y alone never
    // routes the effect, and an unmatched lift cannot manufacture a touch.
    send(&mut app, [0xb0, 0x2d, 1], 1);
    send(&mut app, UP, 0);
    let fine = 0.5_f32 + 0.5 / 8191.0;
    assert_eq!(app.px.fx[0].params.one.level, fine);
    assert_eq!(app.px.fx[0].params.assign, none);
    send(&mut app, DOWN, 1);
    send(&mut app, HIGH, 0);
    send(&mut app, UP, 1);
    assert_eq!(app.px.fx[0].params.one.level, fine);
    assert_eq!(app.px.fx[0].params.assign, none);
    send(&mut app, HIGH, 0);
    send(&mut app, LOW, 1);
    assert_eq!(app.px.fx[0].params.one.level, 0.5);
    assert_eq!(app.px.fx[0].params.assign, none);

    // Missing lift: Stop template releases the original hold. Reopening on
    // the same input must reject a callback captured before Stop.
    send(&mut app, DOWN, 1);
    hub.set_session_profile(&first, None);
    apply_pending(&mut app, &hub);
    assert_eq!(app.px.fx[0].params.assign, none);
    hub.set_session_profile(&first, Some(nts3()));
    send(&mut app, DOWN, 0);
    assert_eq!(app.px.fx[0].params.assign, none);

    // Mirror the port scanner's removal sequence. Replacing an input with
    // one of the same name must transfer neither the hold nor its coarse Y.
    let current = first.input_epoch.load(Relaxed);
    replay(&mut app, &first, current, DOWN, 1);
    replay(&mut app, &first, current, HIGH, 0);
    assert_eq!(app.px.fx[0].params.assign, master);
    hub.devices.lock().retain(|d| !Arc::ptr_eq(d, &first));
    first.alive.store(false, Relaxed);
    hub.release_device(&first);
    apply_pending(&mut app, &hub);
    assert_eq!(app.px.fx[0].params.assign, none);
    let second = connect("Total FX pad", "port B");
    let next = second.input_epoch.load(Relaxed);
    replay(&mut app, &second, next, LOW, 0);
    replay(&mut app, &first, current, DOWN, 0);
    assert_eq!(app.px.fx[0].params.one.level, 0.5);
    assert_eq!(app.px.fx[0].params.assign, none);
    replay(&mut app, &second, next, DOWN, 1);
    replay(&mut app, &first, current, UP, 0);
    assert_eq!(app.px.fx[0].params.assign, master);
    // Switch the active template to another live port without lifting.
    // Changing the editor selection alone would leave both ports connected.
    hub.set_session_profile(&second, None);
    apply_pending(&mut app, &hub);
    assert_eq!(app.px.fx[0].params.assign, none);
    let third = connect("Other pad", "port C");
    let third_epoch = third.input_epoch.load(Relaxed);
    replay(&mut app, &second, next, DOWN, 0);
    assert_eq!(app.px.fx[0].params.assign, none);
    replay(&mut app, &third, third_epoch, DOWN, 1);
    assert_eq!(app.px.fx[0].params.assign, master);
    replay(&mut app, &third, third_epoch, UP, 1);
    assert_eq!(app.px.fx[0].params.assign, none);
}
