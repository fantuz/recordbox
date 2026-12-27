//! MIDI examples from the model-specific message lists linked in each profile.
use super::{mapped_input_acts, mapped_output_acts, registry};
use crate::midi_csv::{trial_profile, validate_import};
use crate::midi_map::{MidiMap, Val};

fn profile(model: &str) -> MidiMap {
    let profile = trial_profile(model).unwrap();
    assert_eq!(profile.model(), model);
    let bytes = profile.csv();
    let mut map = MidiMap::load(model, Some(bytes), None).unwrap();
    assert_eq!(map.rejected, 0, "{model}");
    map.tag_inputs(|name| registry().tag(name));
    map
}

#[test]
fn pioneer_usb_profiles_have_live_actions_and_unambiguous_outputs() {
    for model in ["DDJ-RB", "DDJ-REV1", "XDJ-XZ"] {
        let map = profile(model);
        let file = validate_import(model, trial_profile(model).unwrap().csv()).unwrap();
        assert_eq!(file.device, model);
        for row in file.rows() {
            if row.input.iter().any(Option::is_some) {
                assert!(mapped_input_acts(model, row), "{model} input {}", row.name);
            }
            assert!(
                mapped_output_acts(model, row),
                "{model} output {}",
                row.name
            );
        }
        let mut lights = std::collections::HashSet::new();
        for out in &map.outputs {
            assert!(lights.insert(out.code), "{model} {out:?}");
        }
    }
}

fn button(map: &mut MidiMap, code: u16, name: &str, deck: u8) {
    let [status, note] = code.to_be_bytes();
    let tag = registry().tag(name);
    assert_ne!(tag, 0, "{name}");
    for (message, value) in [
        ([status, note, 127], Val::On(true, 127)),
        ([status - 0x10, note, 64], Val::On(false, 0)),
    ] {
        let event = map.handle(&message, 0.0).unwrap();
        assert_eq!(
            (event.tag, event.deck, event.val),
            (tag, deck, value),
            "{name}"
        );
    }
}

#[test]
fn same_pad_wire_belongs_to_different_decks_and_modifiers() {
    let mut rb = profile("DDJ-RB");
    let mut rev = profile("DDJ-REV1");
    let mut xz = profile("XDJ-XZ");
    // RB and XZ add 8 to the note. REV1 shifts to the next MIDI channel.
    button(&mut rb, 0x9807, "PAD8_HotCue", 2);
    button(&mut rb, 0x980f, "PAD8_HotCue+Shift", 2);
    button(&mut rev, 0x9807, "PAD8_HotCue+Shift", 1);
    button(&mut rev, 0x9d07, "PAD8_HotCue", 4);
    button(&mut rev, 0x9e07, "PAD8_HotCue+Shift", 4);
    button(&mut xz, 0x9807, "PAD8_HotCue", 4);
    button(&mut xz, 0x980f, "PAD8_HotCue+Shift", 4);
    // The two DDJs have binary hot cue lamps. XZ accepts a colour number.
    for (map, lit) in [(&rb, 127), (&rev, 127), (&xz, 23)] {
        let lamp = &map.outputs_at(0x9807)[0];
        assert_eq!(map.led_message(lamp, 23), [0x98, 7, lit]);
        assert_eq!(map.led_message(lamp, 0), [0x98, 7, 0]);
    }
    button(&mut rb, 0x9817, "PAD8_PadFx1", 2);
    button(&mut rb, 0x9857, "PAD8_PadFx2", 2);
    button(&mut rb, 0x987f, "PAD8_SequenceCall+Shift", 2);
    button(&mut rev, 0x9d17, "PAD12_BeatLoop", 4);
    button(&mut rev, 0x9e37, "PAD8_Sampler+Shift", 4);
    button(&mut xz, 0x9837, "PAD8_BeatJump", 4);
    assert!(rb.input_at(0x9907).is_none());
    assert!(rev.input_at(0x9720).is_none()); // Tracking Scratch
    assert!(xz.input_at(0x9540).is_none()); // Extension 1
}

#[test]
fn ddj_effects_and_xdj_transport_use_distinct_messages() {
    let mut rb = profile("DDJ-RB");
    let mut rev = profile("DDJ-REV1");
    button(&mut rb, 0x9547, "FX2-1On", 0);
    button(&mut rb, 0x944b, "FX1-1BeatUp", 0);
    button(&mut rev, 0x9572, "FX2-3On", 0);
    assert!(rev.input_at(0x9547).is_none()); // Lever, not a toggle
    assert!(rev.outputs_at(0x9547).is_empty());
    assert!(rev.handle(&[0xb5, 6, 64], 0.0).is_none());
    let depth = rev.handle(&[0xb5, 38, 1], 1.0).unwrap();
    assert_eq!(depth.tag, registry().tag("FX2-3"));
    assert_eq!(depth.val.position14(), Some(8193));

    let mut xz = profile("XDJ-XZ");
    button(&mut rb, 0x910b, "PlayPause", 2);
    button(&mut xz, 0x910b, "CallNext", 2);
    button(&mut xz, 0x9100, "PlayPause", 2);
    button(&mut xz, 0x9351, "Load", 4);
    assert_eq!(xz.outputs_at(0x9351)[0].name, "LoadedIndicator");
    assert!(xz.input_at(0xb411).is_none()); // Separate hardware mixer
    let jog = xz.handle(&[0xb3, 0x22, 0x3f], 1.0).unwrap();
    assert_eq!(jog.deck, 4);
    assert!(matches!(jog.val, Val::Jog { delta: -1, .. }));
}

#[test]
fn eight_pad_loop_banks_start_at_a_quarter_beat() {
    // Hardware pad 1 is the fifth entry in the software's 16-size bank.
    for (model, base, deck) in [
        ("DDJ-FLX2", 0x9760u16, 1),
        ("DDJ-FLX4", 0x9960, 2),
        ("DDJ-REV1", 0x9d10, 4),
        ("XDJ-XZ", 0x9710, 3),
    ] {
        let mut map = profile(model);
        let beats = [0.25, 0.5, 1., 2., 4., 8., 16., 32.];
        for (i, expected) in beats.into_iter().enumerate() {
            let code = base + i as u16;
            let [status, key] = code.to_be_bytes();
            let event = map.handle(&[status, key, 127], 0.0).unwrap();
            assert_eq!(event.deck, deck);
            let super::Act::BeatLoopPad(index) = registry().get(event.tag).unwrap().act else {
                panic!("{model} {code:04X} did not select a loop length");
            };
            assert_eq!(
                crate::player_ext::LOOP_SIZES[usize::from(index)],
                expected,
                "{model} pad {}",
                i + 1
            );
            let lamp = &map.outputs_at(code)[0];
            assert_eq!(lamp.name, map.input_at(code).unwrap().name);
        }
    }
}

#[test]
fn flx_shifted_controls_and_fader_starts_reach_the_intended_decks() {
    for model in ["DDJ-FLX2", "DDJ-FLX4"] {
        let mut map = profile(model);
        button(&mut map, 0x9148, "JumpToTrackStart", 2);
        button(&mut map, 0x9066, "ChannelFaderStartPlay", 1);
        button(&mut map, 0x9152, "ChannelFaderStartCue", 2);
        button(&mut map, 0x9600, "CFXOn", 0);
        assert!(map.outputs_at(0x9066).is_empty());
        assert!(map.outputs_at(0x9152).is_empty());
        if model == "DDJ-FLX2" {
            button(&mut map, 0x915d, "ChannelFaderStartSync", 2);
            button(&mut map, 0x9008, "CFXSelectBack", 0);
            button(&mut map, 0x9108, "CFXSelect", 0);
            assert!(map.input_at(0x9447).is_none());
        } else {
            button(&mut map, 0x910e, "SlipReverse", 2);
            button(&mut map, 0x905c, "Master", 1);
            button(&mut map, 0x9160, "TempoRange", 2);
            button(&mut map, 0x904d, "4BeatLoop", 1);
            button(&mut map, 0x9150, "ReloopExit", 2);
            button(&mut map, 0x9051, "CallPrev", 1);
            button(&mut map, 0x9153, "CallNext", 2);
            assert!(map.outputs_at(0x904d).is_empty());
            assert!(map.outputs_at(0x9663).is_empty());
        }
    }
}

#[test]
fn flx4_beat_fx_switch_addresses_share_one_effect() {
    let mut map = profile("DDJ-FLX4");
    button(&mut map, 0x9410, "FX1Assign.CH1", 0);
    button(&mut map, 0x9511, "FX1Assign.CH2", 0);
    assert!(map.input_at(0x9411).is_none() && map.input_at(0x9510).is_none());
    button(&mut map, 0x9447, "FX1-1On", 0);
    button(&mut map, 0x9547, "FX1-1On", 0);
    button(&mut map, 0x9463, "FX1-1Select", 0);
    button(&mut map, 0x9464, "FX1-1SelectBack", 0);
    button(&mut map, 0x944a, "FX1-1BeatDown", 0);
    button(&mut map, 0x944b, "FX1-1BeatUp", 0);
    assert!(map.handle(&[0xb4, 0x02, 64], 0.0).is_none());
    let depth = map.handle(&[0xb4, 0x22, 2], 1.0).unwrap();
    assert_eq!(depth.tag, registry().tag("FX1-1"));
    assert_eq!(depth.val.position14(), Some(8194));
}

#[test]
fn flx_fx_selectors_replay_absolute_states_and_respect_external_mixing() {
    use super::{apply_pending, App, Device, Hub};
    use crate::fx::{CHANNELS, MASTER};
    const CHILD: &str = "RECORDBOX_FLX_SELECTOR_PROFILE";
    let Some(dir) = std::env::var_os(CHILD) else {
        let tmp = tempfile::tempdir().unwrap();
        let test = "midi::pioneer_usb_tests::flx_fx_selectors_replay_absolute_states_and_respect_external_mixing";
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, tmp.path())
            .env("PREPDECK_DATA", tmp.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    };
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    app.prefs.app_mode = 1;
    app.prefs.rb.mixer_external = false;
    let (hub, rx) = Hub::new(app.player.decks.clone(), dir.into(), true);
    hub.routing.lock().performance = true;
    app.midi.rx = Some(rx);
    let attach = |model: &str| {
        let dev = Device::mapped(model, model.into(), profile(model), false, None);
        hub.devices.lock().push(dev.clone());
        dev
    };
    let four = attach("DDJ-FLX4");
    let select = |app: &mut App, left, right| {
        for msg in [
            [0x94, 0x10, left],
            [0x94, 0x11, 0],
            [0x95, 0x10, 0],
            [0x95, 0x11, right],
        ] {
            hub.input_message(&four, msg, 0.0, 0, 0);
        }
        apply_pending(app, &hub);
    };
    // The first OFF must clear a software assignment even without a preceding MIDI ON.
    app.px.fx[0].params.assign = [false; CHANNELS];
    app.px.fx[0].params.assign[0] = true;
    select(&mut app, 0, 127);
    assert_eq!(&app.px.fx[0].params.assign[..2], &[false, true]);
    app.px.fx[0].params.assign[1] = false;
    select(&mut app, 127, 127);
    assert_eq!(&app.px.fx[0].params.assign[..2], &[true, true]);
    select(&mut app, 127, 0);
    assert_eq!(&app.px.fx[0].params.assign[..2], &[true, false]);
    hub.routing.lock().external_mixer = true;
    select(&mut app, 0, 127);
    assert_eq!(&app.px.fx[0].params.assign[..2], &[true, false]);
    hub.routing.lock().external_mixer = false;
    app.prefs.rb.mixer_external = true;
    select(&mut app, 0, 127);
    assert_eq!(&app.px.fx[0].params.assign[..2], &[true, false]);
    app.prefs.rb.mixer_external = false;

    let six = attach("DDJ-FLX6");
    for (unit, status) in [0x94, 0x95].into_iter().enumerate() {
        app.px.fx[unit].params.assign = [false; CHANNELS];
        for (note, target) in [(0x1c, 0), (0x1d, 1), (0x1e, 2), (0x1f, 3), (0x14, MASTER)] {
            app.px.fx[unit].params.assign[target] = true;
            for (value, expected) in [(0, false), (1, false), (127, true), (0, false)] {
                hub.input_message(&six, [status, note, value], 0.0, 0, 0);
                apply_pending(&mut app, &hub);
                assert_eq!(app.px.fx[unit].params.assign[target], expected);
            }
        }
    }
}

#[test]
fn flx_selector_aliases_leave_learned_buttons_alone() {
    for (model, wire) in [("DDJ-FLX4", 0x9410u16), ("DDJ-FLX6", 0x941c)] {
        let user = format!("@file,1,{model}\nFX1Assign.CH1,,Button,{wire:04X},,,,,,,,,,,\n");
        let stock = trial_profile(model).unwrap().csv();
        let map = MidiMap::load(model, Some(stock), Some(user.as_bytes())).unwrap();
        let dev = super::Device::mapped(model, model.into(), map, false, None);
        let [status, note] = wire.to_be_bytes();
        let event = dev.map.lock().handle(&[status, note, 127], 0.0).unwrap();
        assert_eq!(event.tag, registry().tag("FX1Assign.CH1"));
    }
}
