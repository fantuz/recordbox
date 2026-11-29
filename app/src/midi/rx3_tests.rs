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
    assert_eq!(ins.len(), 762); // the four tempo faders have coarse and fine addresses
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
    assert_eq!(outs.len(), 618);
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
        // Neither of the two proprietary Release FX envelopes has been assigned a substitute.
        assert!(m.input_at(pad_code + 0x66).is_none() && m.input_at(pad_code + 0x6f).is_none());
    }
    // RX3-only protocol. The screen and mixer-mode setting stay in the hardware.
    assert!(!outs.contains(&0xb465) && !outs.contains(&0xb471));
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
    let submit = |app: &mut App, msg| {
        hub.input_message(&dev, msg, 0.0, 0, 0);
        apply_pending(app, &hub);
        let mut wanted = [false; 4];
        let mut sets = [crate::fx::PadSet::NONE; 4];
        rx3_controls::release_fx(app, &mut wanted, &mut sets);
        sets[n]
    };
    let first = submit(&mut app, [0x97, 0x63, 127]);
    assert!(first.mute);
    assert!(!submit(&mut app, [0x87, 0x63, 24]).mute);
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
    let _ = submit(&mut app, [0x97, 0x68, 127]);
    let _ = submit(&mut app, [0x87, 0x68, 0]);
    dev.alive.store(false, Relaxed);
    let mut sets = [crate::fx::PadSet::NONE; 4];
    rx3_controls::release_fx(&mut app, &mut [false; 4], &mut sets);
    assert!(
        sets[n].release.is_none(),
        "disconnect clears the originating port's latch"
    );
}
