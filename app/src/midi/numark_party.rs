//! Original Party Mix, using the same imported profile and message path as a connected port.
//! Input addresses from Numark-Party-Mix.midi.xml in Mixxx revision 9021282.

use super::*;
use crate::midi_csv::trial_profile;

const PORT: &str = "Numark Party Mix";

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
    app.midi.rx = Some(rx);
    let dev = controller(None);
    let send = |msg| hub.input_message(&dev, msg, 0.0, 0, 0);
    for side in 0..2 {
        send([0x94 + side, 0x18, 127]);
        send([0x94 + side, 0x14, 127]);
    }
    apply_pending(&mut app, &hub);
    for deck in 0..2 {
        assert_eq!(app.px.pad_mode[deck], crate::ui_padfx::PAD_FX);
        assert_eq!(app.px.fxx.pad.decks[deck].held, [0]);
    }

    // A mode change before Note Off must leave no stuck FX on the original deck.
    send([0x94, 0x0b, 127]);
    send([0x84, 0x14, 64]);
    apply_pending(&mut app, &hub);
    assert_eq!(app.px.pad_mode[0], crate::pads::PadMode::BeatLoop.code());
    assert!(app.px.fxx.pad.decks[0].held.is_empty());
    assert_eq!(app.px.fxx.pad.decks[1].held, [0]);

    // The remaining pad never sends a release.
    hub.release_device(&dev);
    apply_pending(&mut app, &hub);
    assert!(app.px.fxx.pad.decks[1].held.is_empty());
}
