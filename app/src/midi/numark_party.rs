//! Party Mix generation tests using the same mapping path as a connected port.
//! Original addresses from Mixxx 9021282, Party Mix II sources in CONTROLLER-COVERAGE.md.

use super::*;
use crate::midi_csv::trial_profile;

const PORT: &str = "Numark Party Mix";

#[test]
fn party_mix_ii_has_independent_pad_modes_and_signed_platters() {
    let port = "MIDIIN (Numark Party Mix II)";
    let profile = trial_profile(port).unwrap();
    assert_eq!(profile.model(), "Party Mix II");
    assert_ne!(Some(profile), trial_profile(PORT));
    for name in [
        "Numark Party Mix MKII",
        "Party Mix II:Party Mix II MIDI 1 24:0",
    ] {
        assert_eq!(trial_profile(name), Some(profile));
    }
    for name in [
        "Party Mix Live",
        "Party Mix III",
        "MIDIIN2 (Numark Party Mix II)",
    ] {
        assert_ne!(trial_profile(name), Some(profile));
    }
    let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
    assert_eq!(map.rejected, 0);
    // Only the PLAY, CUE and SYNC lamps echo, dim at 01 when off.
    let mut lamps: Vec<_> = map.outputs.iter().map(|e| (e.code, e.deck)).collect();
    lamps.sort_unstable();
    assert_eq!(
        lamps,
        [
            (0x9000, 1),
            (0x9001, 1),
            (0x9002, 1),
            (0x9100, 2),
            (0x9101, 2),
            (0x9102, 2)
        ]
    );
    for lamp in &map.outputs {
        let [status, key] = lamp.code.to_be_bytes();
        assert_eq!(map.led_message(lamp, 0), [status, key, 1]);
        assert_eq!(map.led_message(lamp, 127), [status, key, 127]);
    }
    map.tag_inputs(|name| registry().tag(name));
    for (mode, function) in [
        (0x00, "HotCue"),
        (0x0e, "BeatLoop"),
        (0x0b, "Sampler"),
        (0x0f, "PadFx1"),
    ] {
        for side in 0..2 {
            let status = 0x94 + side;
            for pad in 0..4 {
                map.handle(&[status, mode, 127], 0.0);
                map.handle(&[status - 16, mode, 64], 0.1);
                map.handle(&[status ^ 1, 0x00, 127], 0.2);
                let expected = match function {
                    "Sampler" => format!("SequenceSamplerPad{}", 1 + side * 4 + pad),
                    "BeatLoop" => format!("PAD{}_BeatLoop", 7 + pad),
                    _ => format!("PAD{}_{function}", 1 + pad),
                };
                let press = map.handle(&[status, 0x14 + pad, 93], 1.0).unwrap();
                assert_eq!(
                    (press.deck, press.tag),
                    (side + 1, registry().tag(&expected)),
                    "{expected}"
                );
                map.handle(&[status, 0, 127], 1.1);
                let release = map.handle(&[status - 16, 0x14 + pad, 88], 1.2).unwrap();
                assert_eq!((release.tag, release.val), (press.tag, Val::On(false, 0)));
            }
        }
    }
    assert!(map.handle(&[0x94, 0x18, 127], 2.0).is_none());
    for (value, step) in [(1, 1), (127, -1)] {
        assert_eq!(
            map.handle(&[0xbf, 0, value], 2.0).unwrap().val,
            Val::Rel(step)
        );
        for side in 0..2 {
            let turn = map.handle(&[0xb0 + side, 6, value], 2.0).unwrap();
            assert_eq!(turn.deck, side + 1);
            assert_eq!(
                turn.val,
                Val::Jog {
                    delta: step,
                    t_ms: 2.0
                }
            );
        }
    }
}

fn controller(user: Option<&[u8]>) -> Arc<Device> {
    let profile = trial_profile(PORT).unwrap();
    let map = MidiMap::load(PORT, Some(profile.csv()), user).unwrap();
    assert_eq!(map.rejected, 0);
    Device::mapped(PORT, PORT.into(), map, false, None)
}

#[test]
fn four_pads_follow_each_decks_mode_and_keep_learned_overrides() {
    let dev = controller(None);
    let mut map = dev.map.lock();
    for (mode, family, first) in [
        (0x00, "HotCue", 1),
        (0x0b, "BeatLoop", 9),
        (0x0e, "Sampler", 1),
        (0x18, "PadFx1", 1),
    ] {
        for side in 0..2 {
            let status = 0x94 + side;
            map.handle(&[status, mode, 127], 0.0);
            map.handle(&[status - 0x10, mode, 64], 1.0);
            for i in 0..4 {
                let slot = first + i + if family == "Sampler" { side * 4 } else { 0 };
                let name = if family == "Sampler" {
                    format!("SequenceSamplerPad{slot}")
                } else {
                    format!("PAD{slot}_{family}")
                };
                let down = map.handle(&[status, 0x14 + i, 89], 2.0).unwrap();
                assert_eq!(registry().get(down.tag).unwrap().name, name);
                assert_eq!((down.deck, down.val), (side + 1, Val::On(true, 89)));
                let up = map.handle(&[status - 0x10, 0x14 + i, 64], 3.0).unwrap();
                assert_eq!(up.tag, down.tag);
                assert_eq!(up.val, Val::On(false, 0));
            }
        }
    }
    // No silent fallback to the eight-pad Mixtrack layout or later Party Mix models.
    for msg in [[0x94, 0x19, 127], [0x95, 0x1c, 127], [0x96, 0x14, 127]] {
        assert!(map.handle(&msg, 0.0).is_none());
    }
    for name in [
        "Numark Party Mix II",
        "Party Mix Live",
        "MIDIIN2 (Numark Party Mix)",
    ] {
        assert_ne!(trial_profile(name), trial_profile(PORT));
    }
    let user = b"@file,1,Numark Party Mix\nSync,,Button,,9414,,,,,,,,,,\n";
    let dev = controller(Some(user));
    let mut map = dev.map.lock();
    map.handle(&[0x94, 0x18, 127], 0.0);
    let pad = map.handle(&[0x94, 0x14, 127], 1.0).unwrap();
    assert_eq!(pad.tag, registry().tag("Sync"));
    let next = map.handle(&[0x94, 0x15, 127], 1.0).unwrap();
    assert_eq!(next.tag, registry().tag("PAD2_PadFx1"));
}

#[test]
fn pad_fx_release_survives_mode_changes_and_disconnect() {
    // Keep the application and its settings in a disposable library, with no ports open.
    const PROFILE: &str = "RECORDBOX_PARTY_MIX_TEST_PROFILE";
    if std::env::var_os(PROFILE).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "midi::numark_party::pad_fx_release_survives_mode_changes_and_disconnect",
                "--nocapture",
            ])
            .env(PROFILE, dir.path())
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
    assert_eq!(std::env::var_os(PROFILE), std::env::var_os("PREPDECK_DATA"));
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    app.prefs.app_mode = 1;
    let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), false);
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 2;
    app.midi.rx = Some(rx.clone());
    // A mode change can spend the whole 2 ms UI budget. This isolated hub has
    // no repaint loop, so drive the remaining frames after each input burst.
    let drain = |app: &mut App| {
        while !rx.is_empty() {
            let before = rx.len();
            apply_pending(app, &hub);
            assert!(rx.len() < before, "Party Mix UI queue made no progress");
        }
    };
    let dev = controller(None);
    let send = |msg| hub.input_message(&dev, msg, 0.0, 0, 0);
    for side in 0..2 {
        send([0x94 + side, 0x18, 127]);
        send([0x94 + side, 0x14, 127]);
    }
    drain(&mut app);
    for deck in 0..2 {
        assert_eq!(app.px.pad_mode[deck], crate::ui_padfx::PAD_FX);
        assert_eq!(app.px.fxx.pad.decks[deck].held, [0]);
    }

    // A mode change before Note Off must leave no stuck FX on the original deck.
    send([0x94, 0x0b, 127]);
    send([0x84, 0x14, 64]);
    drain(&mut app);
    assert_eq!(app.px.pad_mode[0], crate::pads::PadMode::BeatLoop.code());
    assert!(app.px.fxx.pad.decks[0].held.is_empty());
    assert_eq!(app.px.fxx.pad.decks[1].held, [0]);

    // The remaining pad never sends a release.
    hub.release_device(&dev);
    drain(&mut app);
    assert!(app.px.fxx.pad.decks[1].held.is_empty());
}
