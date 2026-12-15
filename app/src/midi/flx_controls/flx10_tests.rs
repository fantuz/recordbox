//! Synthetic USB MIDI replay using DDJ-FLX10 E1 pp. 1–3 and the desktop
//! manual pp. 14–22, 51–56 and 85. The numbered pad layout is configurable.
use super::Layout;
use crate::midi::{mapped_input_acts, mapped_output_acts, registry, Act};
use crate::midi_csv::CsvFile;
use crate::midi_map::{MidiMap, Val};

const PORT: &str = "DDJ-FLX10";
const STOCK: &[u8] = include_bytes!("../profiles/authored/DDJ-FLX10.csv");

fn stock() -> MidiMap {
    let mut map = MidiMap::load(PORT, Some(STOCK), None).unwrap();
    assert_eq!(map.rejected, 0);
    let layout = Layout::default();
    let reg = registry();
    map.tag_inputs(|name| layout.tag(reg, name).unwrap_or_else(|| reg.tag(name)));
    map
}

fn button(map: &mut MidiMap, status: u8, note: u8, deck: u8) -> Act {
    let down = map.handle(&[status, note, 127], 0.0).unwrap();
    assert_eq!((down.deck, down.val), (deck, Val::On(true, 127)));
    let up = map.handle(&[status - 16, note, 64], 1.0).unwrap();
    assert_eq!(
        (up.deck, up.tag, up.val),
        (deck, down.tag, Val::On(false, 0))
    );
    registry().get(down.tag).unwrap().act
}

#[test]
fn active_parts_and_fx_selectors_use_separate_addresses() {
    let mut map = stock();
    for d in 0..4 {
        for (note, part) in [(0x0d, 0), (0x0e, 3), (0x0f, 2)] {
            assert_eq!(button(&mut map, 0x90 + d, note, d + 1), Act::StemPart(part));
            let outputs = map.outputs_at(u16::from_be_bytes([0x90 + d, note]));
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0].deck, d + 1);
            assert_eq!(
                registry().by_name(&outputs[0].name).unwrap().act,
                Act::StemPart(part)
            );
        }
        assert_eq!(button(&mut map, 0x90 + d, 0x39, d + 1), Act::StemIso);
        assert_eq!(
            map.outputs_at(u16::from_be_bytes([0xb0 + d, 2]))[0].name,
            "ChannelLevel"
        );
        for selector in 0x55..=0x57 {
            assert!(map.handle(&[0x90 + d, selector, 127], 2.0).is_none());
        }
    }
    for (note, part) in [(0x1b, 0), (0x1c, 3), (0x1d, 1)] {
        assert_eq!(button(&mut map, 0x96, note, 0), Act::StemFx(part));
    }
    // Shifted part doubles and the hardware microphone have no direct counterpart.
    assert!(map.input_at(0x9624).is_none());
    assert!(map.input_at(0x9415).is_none());
    assert!(map.outputs_at(0x9663).is_empty());
}

#[test]
fn beat_fx_selectors_and_fine_adjustments_are_independent() {
    let mut map = stock();
    for (offset, expected) in [
        "LOW CUT ECHO",
        "ECHO",
        "MT DELAY",
        "SPIRAL",
        "REVERB",
        "TRANS",
        "ENIGMA JET",
        "FLANGER",
        "PHASER",
        "STRETCH",
        "SLIP ROLL",
        "ROLL",
        "MOBIUS SAW",
        "MOBIUS TRI",
    ]
    .into_iter()
    .enumerate()
    {
        let Act::FxSelectKind(0, 0, index) = button(&mut map, 0x94, 0x20 + offset as u8, 0) else {
            panic!("Unexpected effect at selector position {offset}");
        };
        assert_eq!(crate::fx::INFO[usize::from(index)].name, expected);
    }
    for ch in 0..4 {
        assert_eq!(
            button(&mut map, 0x94, 0x10 + ch, 0),
            Act::FxSelectTarget(ch)
        );
        assert!(map.handle(&[0xb6, 0x37 + ch, 1], 1.0).is_none());
        assert!(map.handle(&[0xb6, 0x17 + ch, 64], 2.0).is_none());
        let event = map.handle(&[0xb6, 0x37 + ch, 1], 3.0).unwrap();
        assert_eq!(registry().get(event.tag).unwrap().act, Act::CfxColor(ch));
        assert_eq!(event.val.position14(), Some(8193));
    }
    assert!(map.handle(&[0xb4, 2, 127], 4.0).is_none());
    let depth = map.handle(&[0xb4, 0x22, 127], 5.0).unwrap();
    assert_eq!(depth.tag, registry().tag("FX1-1"));
    assert_eq!(depth.val.position14(), Some(16383));
}

#[test]
fn deck_jumps_and_factory_beat_loop_bank_keep_their_own_lengths() {
    let mut map = stock();
    for (note, beats) in [(0x5e, -4.0), (0x5f, 4.0), (0x61, -16.0), (0x62, 16.0)] {
        assert_eq!(button(&mut map, 0x93, note, 4), Act::BeatJumpFixed(beats));
    }
    assert_eq!(button(&mut map, 0x93, 0x14, 4), Act::Loop4);
    for pad in 0..8 {
        let Act::BeatLoopPad(index) = button(&mut map, 0x9d, 0x60 + pad, 4) else {
            panic!("Expected a Beat Loop pad");
        };
        assert_eq!(
            crate::player_ext::LOOP_SIZES[usize::from(index)],
            f64::from(1u16 << pad) / 64.0
        );
    }
}

#[test]
fn fixed_controls_have_handlers_and_unique_outputs() {
    let csv = CsvFile::parse(STOCK).unwrap();
    let map = stock();
    for row in csv.rows().filter(|r| !r.name.contains("PadMode")) {
        if row.input.iter().any(Option::is_some) {
            assert!(mapped_input_acts(PORT, row), "{}", row.name);
        }
        assert!(mapped_output_acts(PORT, row), "{}", row.name);
    }
    for output in &map.outputs {
        assert_eq!(map.outputs_at(output.code).len(), 1, "{output:?}");
    }
}
