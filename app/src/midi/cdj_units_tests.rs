//! Two CDJ players connected together (#145). Each player's Utility selects its own MIDI
//! channel, which is its deck. Recordbox must keep that channel and keep each player's
//! touch, platter and disconnect separate, whatever the order of the two ports.
use super::*;
use crate::audio::Decoded;
use crate::midi_csv::{device_matches, trial_profile};

const CDJS: [&str; 5] = [
    "CDJ-2000",
    "CDJ-2000NXS",
    "CDJ-2000NXS2",
    "CDJ-3000",
    "CDJ-3000X",
];

fn audio() -> Arc<Decoded> {
    let frames = 44_100 * 5;
    Arc::new(Decoded {
        sr: 44_100,
        samples: vec![0.25; frames * 2],
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
}

fn unit(port: &str) -> Arc<Device> {
    let profile = trial_profile(port).unwrap_or_else(|| panic!("no CDJ profile for {port}"));
    let map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
    assert_eq!(map.rejected, 0, "{port}");
    Device::mapped(port, port.into(), map, true, None)
}

#[test]
fn a_second_windows_cdj_port_finds_its_model_but_keeps_its_own_mapping_identity() {
    for model in CDJS {
        let numbered = format!("2- {model}");
        for port in [
            numbered.clone(),
            format!("MIDIIN ({numbered})"),
            format!("9- {model}"),
        ] {
            assert_eq!(
                trial_profile(&port).map(|p| p.model()),
                Some(model),
                "{port}"
            );
            // The hardware profile is shared; a saved or learned map is not.
            assert!(!device_matches(&port, model), "{port}");
        }
        assert!(device_matches(&numbered, &numbered));
        assert!(!device_matches(model, &numbered));
        assert!(!device_matches(&numbered, &format!("3- {model}")));
        for other in [
            format!("1- {model}"),
            format!("0- {model}"),
            format!("- {model}"),
            format!("x- {model}"),
            format!("MIDIIN2 (2- {model})"),
            format!("MIDIOUT (2- {model})"),
            format!("2- {model}0"),
            format!("2-{model}"),
        ] {
            assert_ne!(
                trial_profile(&other).map(|p| p.model()),
                Some(model),
                "{other}"
            );
        }
    }
    // The stock CD players have no MIDI profile, numbered or not (#147).
    for other in ["2- CDJ-1000", "2- CDJ-1000MK3", "2- CDJ-900"] {
        assert!(trial_profile(other).is_none(), "{other}");
    }
}

#[test]
fn distinct_port_names_connect_while_identical_names_stay_paused() {
    let windows = ports::Inputs::inspect([("CDJ-3000", "a"), ("2- CDJ-3000", "b")].into_iter());
    assert!(windows.paused.is_empty());
    assert!(windows.contains("CDJ-3000", "a") && windows.contains("2- CDJ-3000", "b"));
    // Same name, two endpoints: never guess which saved mapping belongs to which player.
    let same = ports::Inputs::inspect([("CDJ-3000", "a"), ("CDJ-3000", "b")].into_iter());
    assert_eq!(same.paused, ["CDJ-3000"]);
    assert!(!same.contains("CDJ-3000", "a"));
}

#[test]
fn two_cdj_units_keep_their_channel_deck_touch_and_platter() {
    let decks = std::array::from_fn(|_| {
        let mut state = PlayState::default();
        state.audio = Some(audio());
        Arc::new(Mutex::new(state))
    });
    let (hub, _events) = Hub::new(decks, PathBuf::new(), true);
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    // Player A on MIDI channel 1, player B (the second WinMM instance) on channel 2.
    let a = unit("CDJ-3000");
    let b = unit("2- CDJ-3000");
    for dev in [&a, &b] {
        hub.devices.lock().push(dev.clone());
    }
    let send = |dev: &Arc<Device>, packet: [u8; 3], t: f64| hub.input_message(dev, packet, t, 0, 0);
    let playing = || [0, 1, 2, 3].map(|n| hub.decks[n].lock().playing);
    let held = |deck| hub.routing.lock().jog_held(deck);

    // Play/pause on each player's own channel reaches only its deck, press and release.
    send(&a, [0x90, 0x00, 127], 0.0);
    send(&a, [0x80, 0x00, 64], 1.0);
    assert_eq!(playing(), [true, false, false, false]);
    send(&b, [0x91, 0x00, 127], 2.0);
    send(&b, [0x81, 0x00, 64], 3.0);
    assert_eq!(playing(), [true, true, false, false]);
    for (dev, status) in [(&a, 0x90), (&b, 0x91)] {
        send(dev, [status, 0x00, 127], 4.0);
        send(dev, [status, 0x00, 0], 5.0);
    }
    assert_eq!(playing(), [false; 4]);

    // Platter touch belongs to the player and deck that sent it.
    send(&a, [0x90, 0x17, 127], 6.0);
    send(&b, [0x91, 0x17, 127], 6.0);
    assert!(held(1) && held(2));
    send(&b, [0x81, 0x17, 64], 7.0);
    assert!(held(1) && !held(2));

    // B's rim speed moves only deck 2. The neutral report 0x40 moves nothing.
    let positions = || [0, 1].map(|n| hub.decks[n].lock().pos);
    let start = positions();
    send(&b, [0xb1, 0x30, 0x40], 8.0);
    assert_eq!(positions(), start, "0x40 is the jog's neutral speed");
    send(&b, [0xb1, 0x30, 0x48], 16.0);
    let moved = positions();
    assert_eq!(moved[0], start[0], "player B must not move deck 1");
    assert!(
        moved[1] > start[1],
        "a forward rim report moves deck 2: {moved:?}"
    );
    send(&b, [0xb1, 0x30, 0x38], 24.0);
    assert!(
        positions()[1] < moved[1],
        "a reverse rim report moves deck 2 back"
    );
    assert!(
        a.jog.lock()[1].deadline().is_none(),
        "player A's deck 2 platter saw no motion"
    );

    // A player set to the same channel as another addresses that deck: the channel is the
    // player's choice and Recordbox does not reassign it.
    send(&b, [0x90, 0x00, 127], 30.0);
    send(&b, [0x80, 0x00, 64], 31.0);
    assert_eq!(playing(), [true, false, false, false]);

    // Disconnecting B releases only what B holds.
    send(&b, [0x91, 0x17, 127], 32.0);
    assert!(held(2));
    hub.release_device(&b);
    assert!(held(1) && !held(2));
    send(&a, [0x80, 0x17, 64], 33.0);
    assert!(!held(1));
}
