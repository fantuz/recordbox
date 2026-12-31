//! The numbered pad banks of the DDJ-XP1, DDJ-XP2, DJM-S7 and DJM-S11, replayed from
//! synthetic rows in rekordbox's grammar (written for these tests, no function names or
//! comments). The pad addresses follow the Pad Editor models' published scheme.
use super::{layout_for, Family, Layout};
use crate::midi::{mapped_input_acts, mapped_output_acts, registry, Device};
use crate::midi_csv::CsvFile;
use crate::midi_map::{MidiMap, Val};
use crate::pads::PadsPrefs;

// Deck 1 and 2 of an XP: pads on 97/99 (Shift 98/9A), mode buttons and pages on 90/91.
const XP1: &[u8] = b"@file,1,DDJ-XP1\n\
PadMode1,,Button,,901B,911B,,,,901B,911B,,,,\n\
PadMode4,,Button,,9022,9122,,,,9022,9122,,,,\n\
PAD1_PadMode1,,Pad,,9700,9900,,,,9700,9900,,,,\n\
PAD12_PadMode1,,Pad,,970B,990B,,,,970B,990B,,,,\n\
PAD12_PadMode1+Shift,,Pad,,980B,9A0B,,,,980B,9A0B,,,,\n\
PAD16_PadMode4,,Pad,,973F,993F,,,,973F,993F,,,,\n\
PAD16_PadMode4+Shift,,Pad,,983F,9A3F,,,,983F,9A3F,,,,\n\
PAD9_PadMode7,,Pad,,9768,9968,,,,9768,9968,,,,\n\
PAD9_PadMode7+Shift,,Pad,,9868,9A68,,,,9868,9A68,,,,\n\
PageLeft_PadMode1,,Button,,9024,9124,,,,9024,9124,,,,\n\
PageRight_PadMode2,,Button,,902D,912D,,,,902D,912D,,,,\n\
PageLeft_PadMode7,,Button,,902A,912A,,,,902A,912A,,,,\n";

// Two decks of a DJM-S mixer: pads on 97/98 with Shift eight notes higher.
const S11: &[u8] = b"@file,1,DJM-S11\n\
PadMode1,,Button,,901B,911B,,,,901B,911B,,,,\n\
PadMode5,,Button,,9069,9169,,,,9069,9169,,,,\n\
PAD1_PadMode1,,Pad,,9700,9800,,,,9700,9800,,,,\n\
PAD1_PadMode1+Shift,,Pad,,9708,9808,,,,9708,9808,,,,\n\
PAD4_PadMode4+Shift,,Pad,,973B,983B,,,,973B,983B,,,,\n\
PAD7_PadMode5+Shift,,Pad,,974E,984E,,,,974E,984E,,,,\n\
PAD1_PadMode7+Shift,,Pad,,9768,9868,,,,9768,9868,,,,\n\
PageRight_PadMode1,,Button,,902C,912C,,,,902C,912C,,,,\n";

fn tag(name: &str) -> u32 {
    let tag = registry().tag(name);
    assert_ne!(tag, 0, "{name}");
    tag
}

#[test]
fn xp_and_djm_s_ports_resolve_numbered_rows_with_their_own_page_buttons() {
    let reg = registry();
    for (port, family) in [
        ("DDJ-XP1", Family::Sixteen),
        ("DDJ-XP2", Family::Sixteen),
        ("DDJ-XP1:DDJ-XP1 MIDI 1 24:0", Family::Sixteen),
        ("DJM-S7", Family::Eight),
        ("DJM-S11", Family::Eight),
        ("DDJ-800", Family::Eight),
        ("DDJ-1000", Family::Eight),
        ("DDJ-FLX10", Family::Flx10),
    ] {
        assert_eq!(layout_for(port).map(|l| l.family), Some(family), "{port}");
    }
    for other in ["DDJ-XP1:DDJ-XP1 MIDI 2 24:1", "DDJ-XP3", "DJM-S9", "DJM-S5"] {
        assert!(layout_for(other).is_none(), "{other}");
    }
    let xp = layout_for("DDJ-XP2").unwrap();
    let eight = layout_for("DJM-S7").unwrap();
    for (row, on_xp, on_eight) in [
        // Sixteen pads: the page buttons call memory cues, FX beats and banks.
        (
            "PageLeft_PadMode1",
            Some("Parameter1Left_HotCue"),
            Some("FlxLeftHotCuePage"),
        ),
        (
            "PageRight_PadMode2",
            Some("Parameter1Right_PadFx1"),
            Some("PageRight_PadFx1"),
        ),
        (
            "PageLeft_PadMode3",
            Some("Parameter1Left_BeatJump"),
            Some("Parameter1Left_BeatJump"),
        ),
        (
            "PageRight_PadMode4",
            Some("Parameter1Right_Sampler"),
            Some("Parameter1Right_Sampler"),
        ),
        ("PageLeft_PadMode7", None, Some("FlxLeftBeatLoopPage")),
        ("PAD12_PadMode1", Some("PAD12_HotCue"), Some("PAD12_HotCue")),
        (
            "PAD16_PadMode4+Shift",
            Some("PAD8_Sampler+Shift"),
            Some("PAD8_Sampler+Shift"),
        ),
        (
            "PAD9_PadMode7",
            Some("PAD9_BeatLoop"),
            Some("PAD9_BeatLoop"),
        ),
        ("PAD9_PadMode7+Shift", None, None),
        (
            "PAD7_PadMode5+Shift",
            Some("Parameter1Left_Keyboard"),
            Some("Parameter1Left_Keyboard"),
        ),
        (
            "PAD6_PadMode5+Shift",
            Some("PAD6_Keyboard+Shift"),
            Some("PAD6_Keyboard+Shift"),
        ),
        ("PAD2_PadMode8+Shift", None, None),
        (
            "PAD16_PadMode8+Shift",
            Some("Parameter1Right_KeyShift"),
            Some("Parameter1Right_KeyShift"),
        ),
        ("PadMode6", Some("PadFx2"), Some("PadFx2")),
        ("PadMode6+Shift", None, None),
    ] {
        for (layout, expected) in [(xp, on_xp), (eight, on_eight)] {
            assert_eq!(
                layout.tag(reg, row),
                Some(expected.map_or(0, tag)),
                "{row} {:?}",
                layout.family
            );
        }
    }
    // Only the FLX10 loads the selected track with Shift and an empty Sampler pad.
    assert_eq!(
        Layout::default().tag(reg, "PAD4_PadMode4+Shift"),
        Some(tag("FlxSamplerStopOrLoad4"))
    );
    assert_eq!(
        eight.tag(reg, "PAD4_PadMode4+Shift"),
        Some(tag("PAD4_Sampler+Shift"))
    );
    assert_eq!(xp.tag(reg, "CFX1On"), None, "ordinary rows keep their name");
}

#[test]
fn imported_xp_and_s11_rows_route_inputs_and_lamps_on_their_decks() {
    for (port, bytes, unassigned) in [
        ("DDJ-XP1", XP1, ["PAD9_PadMode7+Shift", "PageLeft_PadMode7"]),
        (
            "DJM-S11",
            S11,
            ["PAD1_PadMode7+Shift", "PAD1_PadMode7+Shift"],
        ),
    ] {
        let file = CsvFile::parse(bytes).unwrap();
        for row in file.rows() {
            let expected = !unassigned.contains(&row.name.as_str());
            assert_eq!(
                mapped_input_acts(port, row),
                expected,
                "{port} {}",
                row.name
            );
            assert_eq!(
                mapped_output_acts(port, row),
                expected,
                "{port} {}",
                row.name
            );
            // Without the Pad Editor model nothing binds to a numbered row.
            assert!(!mapped_input_acts("DDJ-XP3", row), "{}", row.name);
        }
    }
    let xp = Device::mapped(
        "DDJ-XP1",
        "fixture".into(),
        MidiMap::load("DDJ-XP1", Some(XP1), None).unwrap(),
        true,
        None,
    );
    let mut m = xp.map.lock();
    for (message, deck, name) in [
        ([0x97, 0x00, 127], 1, "PAD1_HotCue"),
        ([0x99, 0x0b, 127], 2, "PAD12_HotCue"),
        ([0x9a, 0x0b, 127], 2, "PAD12_HotCue+Shift"),
        ([0x99, 0x3f, 127], 2, "PAD8_Sampler"),
        ([0x98, 0x3f, 127], 1, "PAD8_Sampler+Shift"),
        ([0x97, 0x68, 127], 1, "PAD9_BeatLoop"),
        ([0x91, 0x24, 127], 2, "Parameter1Left_HotCue"),
        ([0x90, 0x22, 127], 1, "Sampler"),
    ] {
        let press = m.handle(&message, 0.0).unwrap();
        assert_eq!((press.deck, press.tag), (deck, tag(name)), "{message:02X?}");
        assert_eq!(press.val, Val::On(true, 127));
    }
    // Inactive rows stay inactive instead of falling back to another action.
    assert!(m.handle(&[0x9a, 0x68, 127], 1.0).is_none_or(|e| e.tag == 0));
    drop(m);
    let s11 = Device::mapped(
        "DJM-S11",
        "fixture".into(),
        MidiMap::load("DJM-S11", Some(S11), None).unwrap(),
        true,
        None,
    );
    let mut m = s11.map.lock();
    for (message, deck, name) in [
        ([0x98, 0x00, 127], 2, "PAD1_HotCue"),
        ([0x97, 0x08, 127], 1, "PAD1_HotCue+Shift"),
        ([0x98, 0x3b, 127], 2, "PAD4_Sampler+Shift"),
        ([0x97, 0x4e, 127], 1, "Parameter1Left_Keyboard"),
        ([0x91, 0x69, 127], 2, "Keyboard"),
        ([0x90, 0x2c, 127], 1, "FlxRightHotCuePage"),
    ] {
        let press = m.handle(&message, 0.0).unwrap();
        assert_eq!((press.deck, press.tag), (deck, tag(name)), "{message:02X?}");
    }
    // The lamps of the numbered rows are indexed under the actions they resolve to.
    assert!(s11
        .feedback
        .reset_rows(&m)
        .iter()
        .any(|(packet, _)| packet == &[0x98, 0x00, 0]));
}

#[test]
fn a_pad_editor_assignment_keeps_the_models_page_buttons() {
    let reg = registry();
    let mut prefs = PadsPrefs::default();
    prefs.editor_modes = vec![vec![
        "Slicers".into(),
        "ActiveCensor".into(),
        "SequenceCall".into(),
        "SampleScratch".into(),
        "Stems".into(),
        "User1".into(),
        String::new(),
        "KeyShift".into(),
    ]];
    for family in [Family::Eight, Family::Sixteen] {
        let layout = Layout::of(family).with_prefs(&prefs);
        assert_eq!(layout.family, family);
        for (row, expected) in [
            ("PadMode1", Some("Slicer")),
            ("PAD3_PadMode1", Some("PAD3_Slicer")),
            ("PAD5_PadMode1+Shift", Some("PAD5_Slicer+Shift")),
            ("PAD1_PadMode1+Shift", None),
            ("PAD9_PadMode1", None),
            ("PAD2_PadMode2", Some("PAD2_ActiveCensor")),
            ("PAD2_PadMode2+Shift", Some("PAD2_ActiveCensor+Shift")),
            ("PAD4_PadMode3", Some("PAD4_SequenceCall")),
            ("PageLeft_PadMode3", None),
            ("PAD1_PadMode4", Some("PAD1_SampleScratch")),
            ("PAD1_PadMode4+Shift", Some("PAD1_SampleScratch+Shift")),
            ("PageRight_PadMode4", Some("Parameter1Right_Sampler")),
            ("PadMode5", Some("Stems")),
            ("PAD1_PadMode5", Some("ActivePartVocal")),
            ("PadMode6", Some("FlxUserMode1")),
            ("PAD1_PadMode6", Some("FlxUser1Pad1")),
            // An empty choice keeps the default.
            ("PAD1_PadMode7", Some("PAD1_BeatLoop")),
            ("PAD8_PadMode8", Some("PAD8_KeyShift")),
        ] {
            assert_eq!(
                layout.tag(reg, row),
                Some(expected.map_or(0, tag)),
                "{row} {family:?}"
            );
        }
        assert_eq!(
            layout.tag(reg, "PageLeft_PadMode1"),
            Some(tag("Parameter1Left_Slicer"))
        );
    }
}

/// USER 1 to 8 and STEMS assigned to numbers (#323): the mode button selects the mode, a
/// USER pad plays the item of the same number in that USER mode (sixteen per mode), and
/// STEMS pads 1 to 4 switch VOCAL, INST, BASS and DRUMS, the order the keyboard's STEMS pads
/// use. Shift, the page buttons and the other STEMS pads stay inactive: what rekordbox does
/// with them is not verified.
#[test]
fn user_and_stems_numbers_route_their_mode_buttons_and_pads() {
    use crate::midi::{output_acts, Act};
    use crate::midi_csv::{Kind, PadType};
    use crate::pads::PadMode;
    let reg = registry();
    let mut prefs = PadsPrefs::default();
    prefs.editor_modes = vec![vec![
        "User3".into(),
        "Stems".into(),
        "user8".into(),
        "HotCue".into(),
    ]];
    for family in [Family::Flx10, Family::Eight, Family::Sixteen] {
        let layout = Layout::of(family).with_prefs(&prefs);
        for (row, expected) in [
            ("PadMode1", Some("FlxUserMode3")),
            ("PAD1_PadMode1", Some("FlxUser3Pad1")),
            ("PAD8_PadMode1", Some("FlxUser3Pad8")),
            ("PAD9_PadMode1", Some("FlxUser3Pad9")),
            ("PAD16_PadMode1", Some("FlxUser3Pad16")),
            ("PAD1_PadMode1+Shift", None),
            ("PageLeft_PadMode1", None),
            ("PageRight_PadMode1", None),
            ("PadMode2", Some("Stems")),
            ("PAD1_PadMode2", Some("ActivePartVocal")),
            ("PAD2_PadMode2", Some("ActivePartInst")),
            ("PAD3_PadMode2", Some("ActivePartBass")),
            ("PAD4_PadMode2", Some("ActivePartDrums")),
            ("PAD5_PadMode2", None),
            ("PAD9_PadMode2", None),
            ("PAD1_PadMode2+Shift", None),
            ("PageRight_PadMode2", None),
            ("PadMode3", Some("FlxUserMode8")),
            ("PAD4_PadMode3", Some("FlxUser8Pad4")),
            ("PAD1_PadMode4", Some("PAD1_HotCue")),
        ] {
            assert_eq!(
                layout.tag(reg, row),
                Some(expected.map_or(0, tag)),
                "{row} {family:?}"
            );
        }
    }
    for user in 0..8u8 {
        let mode = reg.by_name(&format!("FlxUserMode{}", user + 1)).unwrap();
        assert_eq!(mode.act, Act::PadMode(PadMode::User(user).code()));
        for pad in 0..16u8 {
            let name = format!("FlxUser{}Pad{}", user + 1, pad + 1);
            let f = reg.by_name(&name).unwrap();
            assert_eq!(f.act, Act::Flx(super::Action::UserPad(user, pad)), "{name}");
            assert!(f.per_deck && !reg.learnable(&name), "{name}");
            assert!(output_acts(&name, Kind::Pad(PadType::ByDevice)), "{name}");
        }
    }
    assert!(output_acts("FlxUserMode1", Kind::Button));
}

/// A number assigned to USER 2 on an imported FLX10 row (#323): its mode button selects
/// USER 2, its pads play USER 2's items through the on-screen pads' own code, and their
/// lamps show the item: a set hot cue in its colour, a key item while that key plays.
#[test]
fn numbered_user_pads_select_the_mode_play_its_items_and_light() {
    use crate::app::App;
    use crate::midi::{apply_pending, leds, Hub};
    use crate::model::{Cue, CueKind};
    use crate::pads::PadMode;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::Arc;
    const TEST: &str = "midi::flx_controls::pad_editor_tests::numbered_user_pads_select_the_mode_play_its_items_and_light";
    let Some((mut app, hub)) = crate::midi::tests::isolated_performance(TEST) else {
        return;
    };
    const ROWS: &[u8] = b"@file,1,DDJ-FLX10\n\
PadMode1,,Button,,901B,,,,,901B,,,,,\n\
PAD1_PadMode1,,Pad,,9700,,,,,9700,,,,,\n\
PAD2_PadMode1,,Pad,,9701,,,,,9701,,,,,\n\
PAD3_PadMode1,,Pad,,9702,,,,,9702,,,,,\n";
    let audio = Arc::new(crate::audio::Decoded {
        sr: 44100,
        samples: vec![0.0; 44100 * 20],
        raw_frames: 44100 * 10,
        damaged: 0,
        truncated: false,
    });
    app.deck.track = Some(9000);
    app.deck.duration = audio.duration();
    app.deck.audio = Some(audio.clone());
    hub.decks[0].lock().audio = Some(audio);
    app.deck.cues.push(Cue {
        id: 1,
        track_id: 9000,
        kind: CueKind::Hot,
        slot: 0,
        start: 2.0,
        end: None,
        color: 0,
        comment: String::new(),
        active_loop: false,
    });
    app.prefs.pads.editor_modes = vec![vec!["User2".into()]];
    app.user_set_item(1, 0, Some(("HotCue", "A")));
    app.user_set_item(1, 1, Some(("KeyShift", "+3")));
    app.user_set_item(1, 2, Some(("Sampler", "1")));
    let dev = Device::mapped(
        "DDJ-FLX10",
        "DDJ-FLX10".into(),
        MidiMap::load("DDJ-FLX10", Some(ROWS), None).unwrap(),
        false,
        None,
    );
    dev.output_ready.store(true, Relaxed);
    hub.devices.lock().push(dev.clone());
    super::sync_layouts(&app.prefs.pads, &hub);
    let send = |app: &mut App, hub: &Arc<Hub>, msg: [u8; 3]| {
        let epoch = dev.input_epoch.load(Relaxed);
        hub.input_message(&dev, msg, 0.0, 0, epoch);
        apply_pending(app, hub);
        leds(app, hub);
        let mut out = dev.out.lock();
        std::iter::from_fn(|| out.queue.pop()).collect::<Vec<_>>()
    };
    let mut lamps = std::collections::HashMap::new();
    let mut seen = |out: Vec<[u8; 3]>| {
        for [status, note, value] in out {
            lamps.insert((status, note), value);
        }
    };
    seen(send(&mut app, &hub, [0x90, 0x1b, 127]));
    seen(send(&mut app, &hub, [0x80, 0x1b, 0]));
    assert_eq!(
        app.px.pad_mode[0],
        PadMode::User(1).code(),
        "USER 2 selected"
    );
    seen(send(&mut app, &hub, [0x97, 0x01, 127]));
    seen(send(&mut app, &hub, [0x87, 0x01, 0]));
    assert_eq!(app.deck.x.key_shift, 3, "the key item played");
    let lamps = lamps.clone();
    let hot = crate::midi::hot_cue_led(0, 0, false, app.prefs.pads.hot_cue_color);
    assert_eq!(
        lamps.get(&(0x97, 0x00)),
        Some(&hot),
        "hot cue A in its colour"
    );
    assert_eq!(lamps.get(&(0x97, 0x01)), Some(&127), "the key that plays");
    assert_eq!(
        lamps.get(&(0x97, 0x02)),
        Some(&0),
        "an item with nothing to show"
    );
}

#[test]
fn the_built_in_flx10_profile_gets_the_shifted_keyboard_and_key_shift_pads() {
    const STOCK: &[u8] = include_bytes!("../profiles/authored/DDJ-FLX10.csv");
    let flx = Device::mapped(
        "DDJ-FLX10",
        "fixture".into(),
        MidiMap::load("DDJ-FLX10", Some(STOCK), None).unwrap(),
        false,
        None,
    );
    let mut m = flx.map.lock();
    assert_eq!(m.rejected, 0);
    for (message, deck, name) in [
        ([0x98, 0x40, 127], 1, Some("PAD1_Keyboard+Shift")),
        ([0x9a, 0x45, 127], 2, Some("PAD6_Keyboard+Shift")),
        ([0x9c, 0x46, 127], 3, Some("Parameter1Left_Keyboard")),
        ([0x9e, 0x77, 127], 4, Some("Parameter1Right_KeyShift")),
        ([0x98, 0x72, 127], 1, None),
        ([0x98, 0x60, 127], 1, None),
    ] {
        let got = m.handle(&message, 0.0).map_or(0, |e| {
            assert_eq!(e.deck, deck);
            e.tag
        });
        assert_eq!(got, name.map_or(0, tag), "{message:02X?}");
    }
    drop(m);
    // The profile's remaining unbound rows are the ones rekordbox leaves without a function.
    let file = CsvFile::parse(STOCK).unwrap();
    for row in file.rows() {
        if row.input.iter().any(Option::is_some) && !mapped_input_acts("DDJ-FLX10", row) {
            assert!(
                crate::midi::numbered_row_unassigned("DDJ-FLX10", &row.name),
                "{}",
                row.name
            );
        }
    }
}
