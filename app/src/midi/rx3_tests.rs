use super::*;
use crate::audio::{render_deck, Decoded};
use std::collections::HashSet;

const NAME: &str = "XDJ-RX3";
const PROFILE: &[u8] = include_bytes!("profiles/XDJ-RX3.csv");

fn map() -> MidiMap {
    MidiMap::load(NAME, Some(PROFILE), None).unwrap()
}

fn audio() -> Arc<Decoded> {
    let frames = 44100 * 5;
    Arc::new(Decoded {
        sr: 44100,
        samples: vec![0.25; frames * 2],
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
}

fn controller() -> (Arc<Hub>, Arc<Device>, crossbeam_channel::Receiver<UiEvent>) {
    let decks = std::array::from_fn(|_| {
        let mut state = PlayState::default();
        state.audio = Some(audio());
        Arc::new(Mutex::new(state))
    });
    let (hub, rx) = Hub::new(decks, PathBuf::new(), true);
    let dev = Device::mapped(NAME, NAME.into(), map(), true, None);
    hub.devices.lock().push(dev.clone());
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    (hub, dev, rx)
}

#[test]
fn every_rx3_wire_matches_a_supported_function_and_has_a_single_owner() {
    let m = map();
    assert_eq!(m.rejected, 0);
    let mut ins = HashSet::new();
    for input in m.live_inputs() {
        let e = &input.e;
        assert!(input_acts(&e.name, e.kind), "{} {:04x}", e.name, e.code);
        assert!(ins.insert(e.code), "{:04x}", e.code);
        if e.kind.is_14bit() {
            assert!(ins.insert(e.code + 0x20));
        }
    }
    assert_eq!(ins.len(), 781); // the four tempo faders have coarse and fine addresses
    let codec = feedback::Codec::for_port(NAME);
    let mut outs = HashSet::new();
    for e in &m.outputs {
        assert!(
            output_acts(&e.name, e.kind) && codec.supports(e),
            "{}",
            e.name
        );
        assert!(outs.insert(e.code), "{:04x}", e.code);
        if e.kind == Kind::JogIndicatorHiRes {
            assert!(outs.insert(e.code + 0x20));
        }
        if (0x95..=0x98).contains(&((e.code >> 8) as u8)) && e.kind == Kind::Button {
            assert!((1..=126).contains(&m.led_message(e, 127)[2]));
            assert_eq!(m.led_message(e, 0)[2], 0);
        }
    }
    assert_eq!(outs.len(), 634);
    for deck in 0..4u16 {
        let deck_code = 0x9000 + deck * 256;
        let pad_code = 0x9500 + deck * 256;
        for (code, name) in [
            (deck_code + 0x47, "InstDoubles"),
            (deck_code + 0x51, "Load"),
            (deck_code + 0x48, "JogTouch"),
            (deck_code + 0x45, "4BeatLoopLongPress"),
            (pad_code + 0x0f, "PAD8_HotCue+Shift"),
            (pad_code + 0x27, "PAD8_RX3SlipLoop"),
            (pad_code + 0x40, "PAD1_RX3GateCue"),
            (pad_code + 0x57, "PAD8_RX3BeatLoop2"),
            (pad_code + 0x69, "PAD2_RX3ReleaseFX+Shift"),
            (pad_code + 0x77, "PAD8_RX3BeatJump2"),
        ] {
            let e = m.input_at(code).unwrap();
            assert_eq!((e.name.as_str(), u16::from(e.deck)), (name, deck + 1));
        }
        assert_eq!(
            m.input_at(pad_code + 0x66).unwrap().name,
            "PAD7_RX3ReleaseFX"
        );
        assert_eq!(
            m.input_at(pad_code + 0x6f).unwrap().name,
            "PAD8_RX3ReleaseFX+Shift"
        );
    }
    // RX3-only protocol. The screen and mixer-mode setting stay in the hardware.
    for address in [0xb465, 0xb471, 0xb473, 0xb43c] {
        assert!(!outs.contains(&address));
    }
    let cue = &m.outputs_at(0xbb07)[0];
    assert_eq!(
        codec.messages(cue, 359),
        Some(([0xbb, 7, 2], Some([0xbb, 0x27, 103])))
    );
    assert_eq!(
        codec.messages(cue, codec.idle_value(cue)),
        Some(([0xbb, 7, 127], Some([0xbb, 0x27, 127])))
    );
}

#[test]
fn rx3_layout_survives_learn_and_saved_overrides_without_claiming_custom_maps() {
    let overlay = b"@file,1,XDJ-RX3\nSync,,Button,,9024,,,,,,,,,,\n";
    let custom = MidiMap::load(NAME, None, Some(overlay)).unwrap();
    assert!(rx3_controls::Transition::from_wire(&custom, [0x85, 0x48, 64], None).is_none());
    let (hub, _, _rx) = controller();
    let mut edited = MidiMap::load(NAME, Some(PROFILE), Some(overlay)).unwrap();
    assert_eq!(edited.input_at(0x9024).unwrap().name, "Sync");
    // Also remove the remaining switches after loading, as a live edit would.
    for layer in 1..4 {
        edited.remove_input_code(0x9024 + 256 * layer).unwrap();
    }
    let dev = Device::mapped(NAME, NAME.into(), edited, true, None);
    for layer in 0..4u8 {
        let n = usize::from(layer);
        hub.snap.lock().decks[n].hot[0] = Some((0.5, None));
        hub.input_message(&dev, [0x95 + layer, 0x40, 127], 0.0, 0, 0);
        assert!(hub.decks[n].lock().playing);
        hub.input_message(&dev, [0x85 + layer, 0x48, 64], 0.0, 0, 0);
        let state = hub.decks[n].lock();
        assert!(!state.playing);
        assert_eq!(state.pos, 22050.0);
    }
}

#[test]
fn rx3_xpad_and_shift_time_use_distinct_position_and_button_packets() {
    use rx3_controls::Action::{Beat, Slider};
    let (hub, dev, rx) = controller();
    let send = |cc, byte| {
        hub.input_message(&dev, [0xb4, cc, byte], 0.0, 0, 0);
        let UiEvent::Control {
            tag, val, expires, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("missing control");
        };
        assert!(expires.is_some());
        assert!(rx.is_empty());
        (registry().get(tag).unwrap().act, val)
    };
    for (cc, mode) in [(0x71, Slider), (0x73, Beat)] {
        for (byte, expected) in [(0, 0.0), (64, 0.5), (127, 1.0)] {
            let (act, val) = send(cc, byte);
            assert_eq!(act, Act::Rx3(mode));
            assert_eq!(val.unit(), Some(expected));
        }
    }
    for cc in [0x2d, 0x3c] {
        assert_eq!(
            send(cc, 1),
            (Act::Opus(opus_controls::Action::FxTime(0)), Val::Rel(1))
        );
        assert_eq!(send(cc, 127).1, Val::Rel(-1));
    }
    assert_eq!(send(0x72, 127).0, Act::FxOn(0, 0));
}

#[test]
fn rx3_xpad_respects_effect_limits_and_leaves_other_slots_and_latches_alone() {
    use crate::fx::Kind::*;
    use rx3_controls::{
        xpad,
        Action::{Beat, Slider},
    };
    let mut fx = crate::ui_fx::FxUi::new();
    for single in [true, false] {
        fx.params.single = single;
        let index = if single { 3 } else { 0 };
        let read = |fx: &crate::ui_fx::FxUi| {
            if single {
                fx.params.one
            } else {
                fx.params.slots[0]
            }
        };
        for kind in [
            Delay, Echo, PingPong, Spiral, Roll, SlipRoll, VinylBrake, Helix, Trans, Filter,
            Flanger, Phaser,
        ] {
            fx.set_kind(index, kind);
            if single {
                fx.params.one.on = true
            } else {
                fx.params.slots[0].on = true
            }
            let (lo, hi) = opus_controls::time_range(kind).unwrap();
            for p in [0.0, 0.5, 1.0] {
                xpad(&mut fx, Slider, p);
                assert_eq!(read(&fx).time_ms, Some((lo + (hi - lo) * p).round()));
                assert!(read(&fx).on);
            }
            let beats = crate::fx::beat_table(kind).0;
            for (p, i) in [(0.0, 0), (0.5, beats.len() / 2), (1.0, beats.len() - 1)] {
                xpad(&mut fx, Beat, p);
                assert_eq!(read(&fx).time_ms, None);
                assert_eq!(read(&fx).value, beats[i]);
                assert!(read(&fx).on);
            }
        }
        fx.set_kind(index, Pitch);
        for (p, expected) in [(0.0, -50.0), (0.5, 0.0), (0.7, 40.0), (1.0, 100.0)] {
            xpad(&mut fx, Slider, p);
            assert_eq!(read(&fx).value, expected);
            assert!(!read(&fx).on);
        }
        fx_beat(&mut fx, Some(0), -1);
        assert_eq!(read(&fx).value, 50.0);
        fx.set_kind(index, Reverb);
        let initial = read(&fx);
        for action in [Slider, Beat] {
            xpad(&mut fx, action, 1.0);
            assert_eq!(read(&fx).value, initial.value);
            assert_eq!(read(&fx).knob, initial.knob);
            assert_eq!(read(&fx).time_ms, None);
        }
        assert!(fx.params.slots[1..]
            .iter()
            .all(|s| s.time_ms.is_none() && !s.on));
    }
}

#[test]
fn changing_shift_pad_bank_or_deck_releases_the_original_rx3_gate() {
    let (hub, dev, rx) = controller();
    hub.snap.lock().decks[0].hot[0] = Some((0.5, None));
    let input = |packet| hub.input_message(&dev, packet, 0.0, 0, 0);
    input([0x95, 0x40, 127]);
    assert!(hub.decks[0].lock().playing);
    input([0x85, 0x48, 64]); // key-up now uses the SHIFT/deletion wire
    assert!(!hub.decks[0].lock().playing);
    assert_eq!(hub.decks[0].lock().pos, 22050.0);
    input([0x95, 0x40, 127]);
    input([0x90, 0x28, 127]); // the left deck entered its Release FX bank
    assert!(!hub.decks[0].lock().playing);
    input([0x95, 0x40, 127]);
    input([0x90, 0x00, 127]); // PLAY converts an RX3 Gate Cue to normal playback
    input([0x95, 0x40, 0]);
    assert!(hub.decks[0].lock().playing);

    while rx.try_recv().is_ok() {}
    input([0x95, 0x20, 127]);
    input([0x96, 0x21, 127]);
    input([0xb2, 0x66, 127]); // left side moved from 1 to 3; right still owns deck 2
    let releases = || {
        rx.try_iter()
            .filter_map(|event| match event {
                UiEvent::Control {
                    tag,
                    deck,
                    val: Val::On(false, _),
                    ..
                } if matches!(
                    registry().get(tag)?.act,
                    Act::Rx3(rx3_controls::Action::Slip(_))
                ) =>
                {
                    Some(deck)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(releases(), vec![1]);
    input([0xb1, 0x64, 0]); // the other deck now left software control
    assert_eq!(releases(), vec![2]);
    input([0x85, 0x28, 0]);
    input([0x86, 0x29, 0]);
    assert!(
        releases().is_empty(),
        "late releases do not reach a different layer"
    );
}

#[test]
fn slip_loops_render_their_exact_fraction_and_return_to_background_with_slip_off() {
    let mut state = PlayState::default();
    state.audio = Some(audio());
    state.playing = true;
    state.pos = 44100.0;
    state.tempo = 1.25;
    let render =
        |state: &mut PlayState, frames| render_deck(state, &mut vec![0.0; frames * 2], 2, 44100);
    for (slot, beats) in [0.0625, 0.125, 0.25, 0.5, 1.0, 2.0, 1.0 / 3.0, 0.75]
        .into_iter()
        .enumerate()
    {
        let start = state.pos;
        state.press_slip_loop(slot as u8, &[], false, 0.5);
        let (a, b) = state.loop_range.unwrap();
        assert!(((b - a) - beats * 0.5).abs() < 2.0 / 44100.0);
        assert!(!state.slip && state.slip_loop_held());
        render(&mut state, 128usize);
        state.release_slip_loop(slot as u8);
        render(&mut state, 1);
        assert!(state.loop_range.is_none() && state.slip_pos.is_none() && !state.slip);
        assert!((state.pos - (start + 129.0 * 1.25)).abs() < 2.0);
    }
    let start = state.pos;
    state.press_slip_loop(0, &[], false, 0.5);
    render(&mut state, 4000);
    assert!(state.pos < start + 1500.0 && state.slip_pos.unwrap() > start + 4999.0);
    state.press_slip_loop(6, &[], false, 0.5);
    state.release_slip_loop(0);
    assert!(
        state.slip_loop_held(),
        "old pad release must preserve the newer pad"
    );
    state.release_slip_loop(6);
    render(&mut state, 1);
    assert!((state.pos - (start + 4001.0 * 1.25)).abs() < 2.0);

    state.press_slip_loop(1, &[], false, 0.5);
    state.loop_range = Some((3.0, 4.0));
    state.release_slip_loop(1);
    assert_eq!(state.loop_range, Some((3.0, 4.0)));
    assert!(state.slip_pos.is_none());
    state.press_slip_loop(1, &[], false, 0.5);
    state.audio = Some(audio());
    state.loop_range = Some((0.0, 1.0));
    state.release_slip_loop(1);
    assert_eq!(state.loop_range, Some((0.0, 1.0)));
}

#[test]
fn rx3_needle_ignores_finger_off_and_capture_obeys_the_original_platter() {
    let (hub, dev, rx) = controller();
    let send = |msg| hub.input_message(&dev, msg, 0.0, 0, 0);
    send([0x93, 0x20, 127]);
    send([0xb3, 0x1c, 1]);
    send([0x83, 0x48, 0]); // shifted/unshifted jog contact is one physical gate
    send([0xb3, 0x1c, 64]);
    send([0xb3, 0x1c, 127]);
    send([0xb3, 0x1c, 0]);
    let positions = rx
        .try_iter()
        .filter_map(|e| match e {
            UiEvent::Control {
                deck,
                val: Val::Needle { step, held },
                ..
            } => Some((deck, step, held)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(positions, [(4, 0, true), (4, 200, false), (4, 400, false)]);
}

#[test]
fn fx_selector_handles_crossfader_groups_and_external_inputs() {
    let sides = [1, 0, 2, 1];
    assert_eq!(
        rx3_controls::fx_mask(0, sides),
        [true, false, false, true, false, false]
    );
    assert_eq!(
        rx3_controls::fx_mask(1, sides),
        [false, false, true, false, false, false]
    );
    assert_eq!(
        rx3_controls::fx_mask(2, sides),
        [false; crate::fx::CHANNELS]
    );
    assert_eq!(
        rx3_controls::fx_mask(3, sides),
        [false, false, false, false, false, true]
    );
    assert_eq!(
        rx3_controls::fx_mask(6, sides),
        [false, false, false, false, true, false]
    );
    assert_eq!(rx3_controls::release_effect(0), Some((0, 0.5)));
    assert_eq!(rx3_controls::release_effect(4), Some((0, 4.0)));
    assert_eq!(rx3_controls::release_effect(2), Some((1, 1.0)));
}

#[test]
fn an_imported_rx3_bank_releases_even_when_the_new_address_has_no_mapping() {
    let csv = b"@file,1,XDJ-RX3\nHotCue,,Button,,9022,,,,,9022,,,,,\nPadFx1,,Button,,9024,,,,,,,,,,\nPAD1_PadFx1,,Pad,,9520,,,,,9520,,,,,\n";
    let imported = MidiMap::load(NAME, None, Some(csv)).unwrap();
    let edited = MidiMap::load(
        NAME,
        Some(csv),
        Some(b"@file,1,XDJ-RX3\nSync,,Button,,9024,,,,,,,,,,\n"),
    )
    .unwrap();
    assert_eq!(edited.rx3_layout, Some(crate::midi_map::Rx3Layout::Native));
    assert!(rx3_controls::Transition::from_wire(&edited, [0x85, 0x48, 63], None).is_some());
    for code in [0x9022, 0x9520] {
        let out = &imported.outputs_at(code)[0];
        assert!((1..=126).contains(&imported.led_message(out, 127)[2]));
        assert_eq!(imported.led_message(out, 0)[2], 0);
    }
    assert_eq!(
        imported.led_message(&imported.outputs_at(0x9520)[0], 20)[2],
        20
    );
    let (hub, _, rx) = controller();
    let dev = Device::mapped(NAME, NAME.to_string(), imported, true, None);
    hub.input_message(&dev, [0x95, 0x20, 127], 0.0, 0, 0);
    // New bank or modifier wire is unassigned in this user's file.
    hub.input_message(&dev, [0x85, 0x48, 63], 0.0, 0, 0);
    let pad: Vec<_> = rx
        .try_iter()
        .filter_map(|event| match event {
            UiEvent::Control {
                tag,
                deck,
                val: Val::On(down, _),
                ..
            } if registry().get(tag)?.act == Act::Stub(Stub::PadFx(1, 0)) => Some((deck, down)),
            _ => None,
        })
        .collect();
    assert_eq!(pad, [(1, true), (1, false)]);
}

#[test]
fn held_latched_and_disconnected_release_pads_control_the_live_fx_unit() {
    const TEST: &str =
        "midi::rx3_tests::held_latched_and_disconnected_release_pads_control_the_live_fx_unit";
    const CHILD: &str = "RECORDBOX_RX3_RELEASE_TEST";
    if std::env::var_os(CHILD).is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .env("PREPDECK_DATA", tmp.path())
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
    app.deck_options.disable_play = false;
    let (hub, dev, rx) = controller();
    let n = 2;
    let audio = hub.decks[n].lock().audio.clone().unwrap();
    app.deck_of_mut(n as u8).audio = Some(audio.clone());
    app.player.decks[n].lock().audio = Some(audio);
    app.midi.rx = Some(rx);
    let poll = |app: &mut App| {
        apply_pending(app, &hub);
        let mut wanted = [false; 4];
        let mut sets = [crate::fx::PadSet::NONE; 4];
        rx3_controls::release_fx(app, &mut wanted, &mut sets);
        sets[n]
    };
    let send = |port: &Arc<Device>, msg| {
        hub.input_message(port, msg, 0.0, 0, port.input_epoch.load(Relaxed));
    };
    let submit = |app: &mut App, msg| {
        send(&dev, msg);
        poll(app)
    };
    let bank = submit(&mut app, [0x92, 0x28, 127]);
    assert!(
        bank.rx3_input.record && bank.rx3_input.press == 0,
        "the selected bank captures dry history before its first Backspin press"
    );
    let first = submit(&mut app, [0x97, 0x63, 127]);
    assert_eq!(first.rx3, Some(crate::fx::rx3_release::Effect::Mute));
    assert_eq!(submit(&mut app, [0x87, 0x63, 24]).rx3, None);
    assert_eq!(submit(&mut app, [0x97, 0x6a, 127]).release, Some((1, 1.0)));
    assert_eq!(
        submit(&mut app, [0x87, 0x6a, 0]).release,
        Some((1, 1.0)),
        "SHIFT latches"
    );
    assert!(
        submit(&mut app, [0x97, 0x6a, 127]).release.is_none(),
        "second press unlatches"
    );
    let _ = submit(&mut app, [0x87, 0x6a, 0]);
    assert_eq!(submit(&mut app, [0x97, 0x6d, 127]).release, Some((2, 4.0)));
    let _ = submit(&mut app, [0x87, 0x6d, 0]);
    assert!(
        submit(&mut app, [0xb0, 0x66, 127]).release.is_none(),
        "left deck returned from 3 to 1"
    );
    use crate::fx::rx3_release::Effect;
    assert_eq!(
        submit(&mut app, [0x97, 0x66, 127]).rx3,
        Some(Effect::BuildUp)
    );
    assert_eq!(
        submit(&mut app, [0x87, 0x6e, 0]).rx3,
        None,
        "shifted release ends Build Up"
    );
    assert_eq!(
        submit(&mut app, [0x97, 0x6f, 127]).rx3,
        Some(Effect::Ducking)
    );
    assert_eq!(submit(&mut app, [0x87, 0x6f, 0]).rx3, Some(Effect::Ducking));
    assert_eq!(
        submit(&mut app, [0x92, 0x22, 127]).rx3,
        None,
        "bank change clears the latched envelope"
    );
    assert!(!poll(&mut app).rx3_input.record);
    let _ = submit(&mut app, [0x97, 0x6f, 127]);
    let _ = submit(&mut app, [0x87, 0x6f, 0]);
    let old = app.deck_of_mut(n as u8).audio.take();
    let mut unloaded = [crate::fx::PadSet::NONE; 4];
    rx3_controls::release_fx(&mut app, &mut [false; 4], &mut unloaded);
    assert_eq!(
        unloaded[n].rx3, None,
        "an unloaded track owns no release tail"
    );
    app.deck_of_mut(n as u8).audio = old;
    send(&dev, [0x97, 0x6f, 127]);
    send(&dev, [0x87, 0x6f, 0]);
    hub.set_profile_trial(&dev, true);
    assert_eq!(
        poll(&mut app).rx3,
        None,
        "a press queued on the previous mapping cannot latch"
    );
    hub.set_profile_trial(&dev, false);

    send(&dev, [0x97, 0x6e, 127]);
    send(&dev, [0x87, 0x6e, 0]);
    hub.edit_mapping(&dev, |m| {
        m.remove_input_code(0x976e);
    });
    assert_eq!(
        poll(&mut app).rx3,
        None,
        "a removed pad cannot start its previous latch"
    );

    let peer = Device::mapped(NAME, "other input".into(), map(), true, None);
    send(&dev, [0x97, 0x63, 127]);
    send(&peer, [0x97, 0x63, 127]);
    send(&dev, [0x87, 0x63, 0]);
    assert_eq!(
        poll(&mut app).rx3,
        Some(Effect::Mute),
        "the other pad is still held"
    );
    send(&peer, [0x87, 0x63, 0]);
    assert_eq!(poll(&mut app).rx3, None);

    let _ = submit(&mut app, [0x97, 0x68, 127]);
    let _ = submit(&mut app, [0x87, 0x68, 0]);
    send(&dev, [0x97, 0x6f, 127]);
    send(&dev, [0x87, 0x6f, 0]);
    dev.alive.store(false, Relaxed);
    *hub.devices.lock() = vec![peer.clone()];
    let result = poll(&mut app);
    assert!(
        result.release.is_none(),
        "disconnect clears the originating port's latch"
    );
    assert_eq!(
        result.rx3, None,
        "a reconnected unit cannot inherit a delayed latch"
    );
    send(&peer, [0x97, 0x6f, 127]);
    assert_eq!(poll(&mut app).rx3, Some(Effect::Ducking));
}

#[test]
fn build_up_shortens_the_rendered_roll_and_ducking_attenuates_then_restores_audio() {
    use crate::fx::{self, rx3_release::Effect, PadSet, UnitParams};
    const RATE: u32 = 48000;
    const BEAT: usize = 24000;
    let shared = Mutex::new(None);
    let mut rack = fx::lock_prepared(
        &shared,
        [UnitParams::new(); 2],
        [true, false, false, false],
        [PadSet::NONE; 4],
        false,
        false,
    );
    rack.pad_bpm[0] = 120.0;
    rack.pad_quantize[0] = false;
    let render = |rack: &mut fx::Rack, buf: &mut [f32]| {
        // An odd block size also exercises division changes inside a real callback.
        for chunk in buf.chunks_mut(509 * 2) {
            rack.process(0, chunk, RATE);
        }
    };
    let mut audio: Vec<f32> = (0..6 * BEAT)
        .flat_map(|frame| {
            let sample = if frame < BEAT {
                0.26 + 0.12 * (std::f32::consts::TAU * (frame % 971) as f32 / 971.0).sin()
            } else {
                0.0
            };
            [sample, -sample]
        })
        .collect();
    rack.pad_set[0].rx3 = Some(Effect::BuildUp);
    render(&mut rack, &mut audio);
    assert!(audio.iter().all(|x| x.is_finite() && x.abs() <= 0.40));
    for (from, division) in [(2 * BEAT, 4), (4 * BEAT, 16)] {
        let period = BEAT / division;
        let samples = &audio[(from + period) * 2..(from + BEAT) * 2];
        let error = |lag: usize| {
            let mut diff = 0.0;
            let span = samples.len() / 2 - lag;
            for frame in 0..span {
                diff += (samples[2 * frame] - samples[2 * (frame + lag)]).abs();
            }
            diff / span as f32
        };
        assert!(
            samples.iter().any(|x| x.abs() > 0.10),
            "the roll must sound after its input has gone silent"
        );
        assert!(
            error(period) < error(period / 2) * 0.65 + 0.01,
            "{division} repeats per beat: period error {}, half-period error {}",
            error(period),
            error(period / 2)
        );
    }
    rack.pad_set[0].rx3 = None;
    let mut dry = vec![0.25; 4096];
    render(&mut rack, &mut dry);
    assert!(dry[2048..].iter().all(|s| (*s - 0.25).abs() < 0.001));

    rack.pad_set[0].rx3 = Some(Effect::Ducking);
    let mut duck = vec![0.5; (4 * BEAT + 512) * 2];
    render(&mut rack, &mut duck);
    let at = |beat: f64| duck[2 * ((BEAT as f64 * beat).round() as usize)];
    assert!(duck.iter().all(|&v| (0.0..=0.5).contains(&v)));
    assert!(at(0.05) < 0.2 && at(0.5) > 0.4);
    assert!(at(1.05) < at(0.05) && at(3.5) < 0.08);
    assert!(duck[(4 * BEAT + 200) * 2..].iter().all(|&v| v == 0.0));
    rack.pad_set[0].rx3 = None;
    let mut recovered = vec![0.5; 2048];
    render(&mut rack, &mut recovered);
    assert!(recovered[512..].iter().all(|&v| v == 0.5));
}

#[test]
fn backspin_reads_the_current_track_and_each_release_pad_can_retrigger_immediately() {
    use crate::fx::{self, rx3_release::Input, PadSet, UnitParams};
    const RATE: u32 = 48_000;
    let shared = Mutex::new(None);
    let mut rack = fx::lock_prepared(
        &shared,
        [UnitParams::new(); 2],
        [true, false, false, false],
        [PadSet::NONE; 4],
        false,
        false,
    );
    let render = |rack: &mut fx::Rack, buf: &mut [f32]| {
        for chunk in buf.chunks_mut(480 * 2) {
            rack.process(0, chunk, RATE);
        }
    };
    rack.pad_set[0].rx3_input = Input {
        track: 1,
        press: 0,
        record: true,
    };
    assert!(rack.active());
    let mut music: Vec<f32> = (0..RATE)
        .flat_map(|n| {
            let v = 0.25 * (n as f32 * std::f32::consts::TAU / 97.0).sin();
            [v, v]
        })
        .collect();
    let dry = music.clone();
    render(&mut rack, &mut music);
    assert_eq!(dry, music, "selecting the bank leaves audio dry");

    rack.pad_set[0].rx3_input.press = 1;
    rack.pad_set[0].release = Some((2, 0.5));
    let mut spin = vec![0.0; 4_800 * 2];
    render(&mut rack, &mut spin);
    assert!(
        spin.iter().any(|v| v.abs() > 0.025),
        "the very first Backspin plays captured dry audio"
    );

    rack.pad_set[0].rx3_input.press = 2;
    rack.pad_set[0].release = Some((1, 1.0));
    let mut echo = vec![0.125; 8_000 * 2];
    render(&mut rack, &mut echo);
    const FADE_FRAMES: usize = 160;
    assert_eq!(
        echo[..2],
        spin[spin.len() - 2..],
        "re-press has no boundary step"
    );
    assert!(
        echo[FADE_FRAMES * 2..]
            .iter()
            .all(|&sample| (sample - 0.125).abs() < 0.00001),
        "after the bounded crossfade, Echo Out uses only its own input"
    );

    rack.pad_set[0].rx3_input = Input {
        track: 2,
        press: 3,
        record: true,
    };
    rack.pad_set[0].release = Some((2, 0.5));
    let mut replacement = vec![0.0; 4_800 * 2];
    render(&mut rack, &mut replacement);
    assert_eq!(
        replacement[..2],
        echo[echo.len() - 2..],
        "track change has no boundary step"
    );
    assert!(
        replacement[FADE_FRAMES * 2..]
            .iter()
            .all(|&sample| sample.abs() < 0.00001),
        "a new track cannot replay the old track's ring"
    );
}
