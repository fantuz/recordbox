//! Additional factory inputs checked against the corresponding Numark XML
//! and script pairs in Mixxx revision 9021282. See profiles/mixxx/NOTICE.md
//! for the exact links and authors. Only MIDI addresses and control behavior
//! are used here. Bank changes and held releases are handled by numark.rs.

use super::{numark::bind, Kind, MidiMap};
use crate::midi_csv::PadType;

/// Supplement the stock profile before the user's MIDI Learn assignments.
pub(crate) fn add_rows(map: &mut MidiMap, model: &str) {
    let (hot_cue, beat_loop, sampler, first_loop) = match model {
        // The first Beat Loop pad picks 1 beat on the Touch, 2 on the Mixtrack.
        "DJ2GO2 Touch" => (0x9401, 0x9411, 0x9431, 7),
        "Mixtrack (Pro) 3" => (0x911b, 0x9117, 0x9120, 8),
        "MIXTRACK" | "MixTrack Pro" | "MixTrack (Pro) II" => return mixtrack(map, model),
        "N4" => return n4(map),
        "Mixstream Pro" => return mixstream(map),
        _ => return,
    };
    let pad = Kind::Pad(PadType::ByDevice);
    for side in 0..2u8 {
        let deck = side + 1;
        let channel = u16::from(side) << 8;
        for i in 0..4u8 {
            let offset = channel + u16::from(i);
            let cue = i + 1;
            let sample = cue + 4 * side;
            let size = first_loop + i;
            bind(
                map,
                deck,
                hot_cue + offset,
                &format!("PAD{cue}_HotCue"),
                pad,
            );
            bind(
                map,
                deck,
                beat_loop + offset,
                &format!("PAD{size}_BeatLoop"),
                pad,
            );
            bind(
                map,
                deck,
                sampler + offset,
                &format!("SequenceSamplerPad{sample}"),
                pad,
            );
        }
        if model == "Mixtrack (Pro) 3" {
            // The two sets of three buttons address the two shared FX units.
            for slot in 1..=3 {
                let name = format!("FX{deck}-{slot}On");
                bind(map, 0, 0x9106 + channel + slot, &name, Kind::Button);
            }
        }
    }
}

const PAD: Kind = Kind::Pad(PadType::ByDevice);

fn mixtrack(map: &mut MidiMap, model: &str) {
    let second = model == "MixTrack (Pro) II";
    bind(map, 0, 0xb01a, "Browse", Kind::Rotary);
    for (code, name) in [
        (0xb00a, "CrossFader"),
        (0xb00b, "HeadphonesVolume"),
        (0xb017, "MasterLevel"),
    ] {
        bind(map, 0, code, name, Kind::KnobSlider);
    }
    for side in 0..2u16 {
        let deck = side as u8 + 1;
        // The original and II have opposite platter-touch note order.
        let touch = if second { 0x904d + side } else { 0x904e - side };
        bind(map, deck, touch, "JogTouch", Kind::JogTouch);
        bind(map, deck, 0xb019 - side, "LearnJogSigned", Kind::JogRotate);
        bind(map, deck, 0x9048 + 8 * side, "Vinyl", Kind::Button);
        if !second {
            bind(map, deck, 0xb00d + side, "TempoSlider", Kind::KnobSlider);
        }
        if model == "MIXTRACK" {
            // The three keys on this model are EQ kills, not hot cues.
            bind(map, deck, 0x9051 + side, "MasterTempo", Kind::Button);
            continue;
        }
        let cue = if second { 0x906d } else { 0x905a };
        for i in 0..3 {
            bind(
                map,
                deck,
                cue + 4 * side + i,
                &format!("PAD{}_HotCue", i + 1),
                PAD,
            );
        }
        if !second {
            bind(
                map,
                deck,
                [0x904b, 0x9034][side as usize],
                "Load",
                Kind::Button,
            );
            bind(map, deck, 0x9040 + 7 * side, "Sync", Kind::Button);
            continue;
        }
        bind(map, deck, 0x9061 + side, "Shift", Kind::Button);
        bind(map, deck, 0x9063 + side, "LoopHalf", Kind::Button);
        bind(map, deck, 0x9043 + 2 * side, "PitchBendDown", Kind::Button);
        bind(map, deck, 0x9044 + 2 * side, "PitchBendUp", Kind::Button);
        bind(map, deck, 0x905c + 4 * side, "TapBpm", Kind::Button);
        for i in 0..3 {
            let fx = format!("FX{deck}-{}", i + 1);
            bind(
                map,
                0,
                0x9059 + 4 * side + i,
                &format!("{fx}On"),
                Kind::Button,
            );
            bind(map, 0, 0xb01b + 3 * side + i, &fx, Kind::RotaryAsKnob);
        }
        for i in 0..4 {
            let sample = 4 * side + i;
            bind(
                map,
                deck,
                0x9065 + sample,
                &format!("SequenceSamplerPad{}", sample + 1),
                PAD,
            );
        }
    }
}

fn n4(map: &mut MidiMap) {
    bind(map, 0, 0xb044, "Browse", Kind::Rotary);
    bind(map, 0, 0x9008, "Forward", Kind::Button);
    // Channel 3 skips a CC. Use the XML input addresses, not the LEDs.
    for (side, eq) in [0xb009u16, 0xb00e, 0xb014, 0xb019].into_iter().enumerate() {
        let deck = side as u8 + 1;
        let channel = u16::from(deck) << 8;
        for (i, name) in ["EQLow", "EQMid", "EQHigh", "Gain"].into_iter().enumerate() {
            bind(map, deck, eq + i as u16, name, Kind::KnobSliderHiRes);
        }
        bind(
            map,
            deck,
            0xb001 + channel,
            "TempoSlider",
            Kind::KnobSliderHiRes,
        );
        bind(
            map,
            deck,
            0xb020 + channel,
            "LearnJogSigned",
            Kind::JogRotate,
        );
        bind(map, deck, 0x902c + channel, "JogTouch", Kind::JogTouch);
        for (key, name) in [
            (0x12, "Shift"),
            (0x13, "LoopIn"),
            (0x14, "LoopOut"),
            (0x15, "AutoLoop"),
            (0x16, "ReloopExit"),
            (0x18, "PitchBendDown"),
            (0x19, "PitchBendUp"),
            (0x1a, "TempoRange"),
            (0x1e, "TapBpm"),
            (0x21, "Vinyl"),
        ] {
            bind(map, deck, 0x9000 + channel + key, name, Kind::Button);
        }
        for i in 0..4 {
            bind(
                map,
                deck,
                0x9027 + channel + i,
                &format!("PAD{}_HotCue", i + 1),
                PAD,
            );
        }
    }
}

fn mixstream(map: &mut MidiMap) {
    // FX SELECT order in Numark's Mixstream Pro Quickstart Guide, page 5.
    for (i, name) in [
        "NumarkFXEcho",
        "NumarkFXDelay",
        "NumarkFXFlanger",
        "NumarkFXPhaser",
    ]
    .into_iter()
    .enumerate()
    {
        bind(map, 0, 0x9400 + i as u16, name, Kind::Button);
    }
    for side in 0..2u16 {
        let deck = side as u8 + 1;
        let channel = side << 8;
        bind(map, deck, 0x9f01 + side, "Load", Kind::Button);
        // The fine CC is 0x4b instead of coarse + 0x20. Use the full
        // seven-bit coarse range and leave the unrelated CCs untouched.
        bind(map, deck, 0xb21f + channel, "TempoSlider", Kind::KnobSlider);
        bind(map, deck, 0x9404 + channel, "NumarkFXPaddle", Kind::Button);
        for (note, name) in [
            (0x0b, "HotCue"),
            (0x0c, crate::midi_map::NO_FUNCTION),
            (0x0d, crate::midi_map::NO_FUNCTION),
            (0x0e, "BeatLoop"),
            (0x1c, "Shift"),
            (0x1d, "PitchBendDown"),
            (0x1e, "PitchBendUp"),
        ] {
            bind(map, deck, 0x9200 + channel + note, name, Kind::Button);
        }
        for i in 0..4 {
            bind(
                map,
                deck,
                0x920f + channel + i,
                &format!("PAD{}_HotCue", i + 1),
                PAD,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::midi::{registry, Act, Device, MidiMap, Val};
    use crate::midi_csv::trial_profile;

    #[test]
    fn replay_both_sides_and_all_four_pads_of_each_bank() {
        for (port, status, cue, lp, sample, beats) in [
            ("Numark DJ2GO2 Touch", 0x94, 0x01, 0x11, 0x31, 1.0),
            (
                "MIDIIN (Numark Mixtrack Pro 3)",
                0x91,
                0x1b,
                0x17,
                0x20,
                2.0,
            ),
        ] {
            let base = trial_profile(port).unwrap().csv();
            let map = MidiMap::load(port, Some(base), None).unwrap();
            assert_eq!(map.rejected, 0);
            let dev = Device::mapped(port, port.into(), map, false, None);
            let mut map = dev.map.lock();
            let mut check = |status, key, deck, expected| {
                let down = map.handle(&[status, key, 106], 0.0).unwrap();
                assert_eq!(registry().get(down.tag).unwrap().act, expected);
                assert_eq!((down.deck, down.val), (deck, Val::On(true, 106)));
                let up = map.handle(&[status - 0x10, key, 63], 1.0).unwrap();
                assert_eq!(up.tag, down.tag);
                assert_eq!(up.val, Val::On(false, 0));
            };
            for side in 0..2 {
                let deck = side + 1;
                let note = status + side;
                for i in 0..4 {
                    check(note, cue + i, deck, Act::HotCue(i));
                    let length = beats * f64::from(1u8 << i);
                    let slot = crate::player_ext::LOOP_SIZES
                        .iter()
                        .position(|v| *v == length)
                        .unwrap();
                    check(note, lp + i, deck, Act::BeatLoopPad(slot as u8));
                    check(
                        note,
                        sample + i,
                        deck,
                        Act::SequenceSamplerPad(4 * side + i),
                    );
                }
                if status == 0x91 {
                    for slot in 0..3 {
                        check(note, 0x07 + slot, 0, Act::FxOn(side, slot));
                    }
                }
            }
        }
    }

    #[test]
    fn pads_respect_learn_and_stay_out_of_custom_maps() {
        let port = "Numark Mixtrack 3";
        let base = trial_profile(port).unwrap().csv();
        let user = b"@file,1,Numark Mixtrack 3\nSync,,Button,,911B,,,,,,,,,,\n";
        let map = MidiMap::load(port, Some(base), Some(user)).unwrap();
        assert_eq!(map.input_at(0x911b).unwrap().name, "Sync");
        assert_eq!(map.input_at(0x921b).unwrap().name, "PAD1_HotCue");
        assert!(!map.save_text().contains("PAD1_HotCue"));
        let custom = MidiMap::load(port, Some(user), None).unwrap();
        assert!(custom.input_at(0x921b).is_none());
        assert!(custom.input_at(0x9107).is_none());
    }
}
