//! DDJ-FLX6 E1 §§1–5 and the rekordbox pad charts in the manual, pp. 44–52.
use crate::midi::{performance::Action, registry, Act};
use crate::midi_csv::trial_profile;
use crate::midi_map::{MidiMap, Val};

fn factory(port: &str, user: Option<&[u8]>) -> MidiMap {
    let profile = trial_profile(port).unwrap();
    assert_eq!(profile.model(), "DDJ-FLX6");
    let mut map = MidiMap::load(port, Some(profile.csv()), user).unwrap();
    assert_eq!(map.rejected, 0);
    map.tag_inputs(|name| registry().tag(name));
    map
}

fn click(map: &mut MidiMap, status: u8, key: u8, deck: u8, name: &str) {
    let down = map.handle(&[status, key, 127], 0.0).unwrap();
    assert_eq!(registry().get(down.tag).unwrap().name, name);
    assert_eq!((down.deck, down.val), (deck, Val::On(true, 127)));
    let up = map.handle(&[status - 16, key, 64], 1.0).unwrap();
    assert_eq!(
        (up.tag, up.deck, up.val),
        (down.tag, deck, Val::On(false, 0))
    );
}

#[test]
fn flx6_all_decks_have_distinct_shift_pads_and_published_loop_lengths() {
    for port in ["DDJ-FLX6", "MIDIIN (Pioneer DJ DDJ-FLX6-GT)"] {
        let mut map = factory(port, None);
        for d in 0..4 {
            let deck = d + 1;
            let pad = 0x97 + 2 * d;
            for (note, name) in [
                (0x14, "4BeatLoopLongPress"),
                (0x17, "Vinyl"),
                (0x3d, "Memory"),
                (0x3e, "Delete"),
                (0x48, "JumpToTrackStart"),
                (0x50, "ActiveLoop"),
                (0x51, "CallPrev"),
                (0x53, "CallNext"),
                (0x60, "TempoRange"),
                (0x68, "TapBpm"),
            ] {
                click(&mut map, 0x90 + d, note, deck, name);
            }
            assert!(map.outputs_at(0x904d + 256 * u16::from(d)).is_empty());
            for i in 0..8 {
                click(
                    &mut map,
                    pad,
                    0x10 + i,
                    deck,
                    &format!("PAD{}_PadFx1", 1 + i),
                );
                click(
                    &mut map,
                    pad + 1,
                    0x10 + i,
                    deck,
                    &format!("PAD{}_PadFx1", 9 + i),
                );
                let event = map.handle(&[pad, 0x60 + i, 127], 0.0).unwrap();
                let Act::BeatLoopPad(slot) = registry().get(event.tag).unwrap().act else {
                    panic!("expected beat loop");
                };
                assert_eq!(
                    crate::player_ext::LOOP_SIZES[slot as usize],
                    0.25 * f64::from(1u8 << i)
                );
            }
            for (first, mode) in [(0x26, "BeatJump"), (0x46, "Keyboard"), (0x56, "KeyShift")] {
                click(
                    &mut map,
                    pad + 1,
                    first,
                    deck,
                    &format!("Parameter1Left_{mode}"),
                );
                click(
                    &mut map,
                    pad + 1,
                    first + 1,
                    deck,
                    &format!("Parameter1Right_{mode}"),
                );
            }
        }
    }
}

#[test]
fn flx6_both_effect_units_route_their_own_selectors_depth_and_lights() {
    let mut map = factory("DDJ-FLX6-GT", None);
    for side in 0..2 {
        let unit = side + 1;
        let note = 0x94 + side;
        let cc = 0xb4 + side;
        click(&mut map, note, 0x2e, 0, &format!("MFX{unit}On"));
        click(&mut map, note, 0x31, 0, &format!("MFX{unit}Abort"));
        let lamp = map.outputs_at(u16::from_be_bytes([cc, 0x10]));
        assert_eq!(lamp.len(), 1);
        assert_eq!(lamp[0].name, format!("MFX{unit}On"));
        for (key, name) in [
            (8, format!("MFX{unit}")),
            (40, "MFXSampleVolume".to_owned()),
        ] {
            for (byte, direction) in [(1, 1), (127, -1)] {
                let turn = map.handle(&[cc, key, byte], 0.0).unwrap();
                assert_eq!(
                    (turn.tag, turn.val),
                    (registry().tag(&name), Val::Rel(direction))
                );
            }
        }
        for slot in 0..3 {
            let select = map.handle(&[note, 0x70 + slot, 127], 0.0).unwrap();
            assert_eq!(
                registry().get(select.tag).unwrap().act,
                Act::Performance(Action::FxBeatSelect(side.into(), slot.into()))
            );
            let msb = (slot + 1) * 2;
            assert!(map.handle(&[cc, msb + 32, 3], 0.0).is_none());
            assert!(map.handle(&[cc, msb, 64], 0.0).is_none());
            let depth = map.handle(&[cc, msb + 32, 3], 0.0).unwrap();
            assert_eq!(
                registry().get(depth.tag).unwrap().act,
                Act::FxLevel(side, slot)
            );
            assert_eq!(depth.val.position14(), Some(8195));
            click(
                &mut map,
                note,
                0x47 + slot,
                0,
                &format!("FX{unit}-{}On", slot + 1),
            );
        }
        for ch in 1..=4 {
            click(
                &mut map,
                note,
                0x1b + ch,
                0,
                &format!("FX{unit}Assign.CH{ch}"),
            );
        }
        click(&mut map, note, 0x43, 0, &format!("FX{unit}ReleaseFXOn"));
    }
}

#[test]
fn flx6_user_assignments_take_precedence_over_beat_selection_and_shifted_pads() {
    let delta =
        b"@file,1,DDJ-FLX6\nSync,,Button,,9470,,,,,,,,,,\nNoFunction,,Pad,,9810,,,,,,,,,,\n";
    let mut map = factory("DDJ-FLX6", Some(delta));
    click(&mut map, 0x94, 0x70, 1, "Sync");
    click(&mut map, 0x95, 0x70, 0, "Fx2-1_BeatSelect");
    assert_eq!(map.handle(&[0x98, 16, 127], 0.0).unwrap().tag, 0);
    click(&mut map, 0x98, 17, 1, "PAD10_PadFx1");
    assert!(!map.save_text().contains("BeatSelect"));
}
