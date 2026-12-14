//! These two controllers send distinct notes for the pad banks. No pad mode
//! state or script is needed for their primary controls. Addresses and default
//! loop sizes checked against the Numark_DJ2GO2_Touch and Numark-Mixtrack-3
//! XML and script pairs in Mixxx revision 9021282.

use super::{numark::bind, Kind, MidiMap};
use crate::midi_csv::PadType;

/// Supplement the stock profile before the user's MIDI Learn assignments.
pub(crate) fn add_rows(map: &mut MidiMap, model: &str) {
    let (hot_cue, beat_loop, sampler, first_loop) = match model {
        // The first Beat Loop pad picks 1 beat on the Touch, 2 on the Mixtrack.
        "DJ2GO2 Touch" => (0x9401, 0x9411, 0x9431, 7),
        "Mixtrack (Pro) 3" => (0x911b, 0x9117, 0x9120, 8),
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
