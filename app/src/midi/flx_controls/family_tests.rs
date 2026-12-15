//! Replay the same deck events through every shipped FLX profile. These probes
//! exercise production CSV loading, device labels and routing, with no MIDI port.
use crate::midi_csv::{device_matches, imported_model, paired_output, trial_profile};
use crate::midi_map::{MidiMap, Val};

#[test]
fn flx_primary_labels_and_decks_stay_separate() {
    for (model, decks) in [
        ("DDJ-FLX2", 2),
        ("DDJ-FLX4", 2),
        ("DDJ-FLX6", 4),
        ("DDJ-FLX6-GT", 4),
        ("DDJ-FLX10", 4),
    ] {
        let canonical = if model == "DDJ-FLX6-GT" {
            "DDJ-FLX6"
        } else {
            model
        };
        let primary = format!("MIDIIN (Pioneer DJ {model})");
        let outputs = [
            format!("MIDIOUT2 (Pioneer DJ {model})"),
            format!("MIDIOUT (Pioneer DJ {model})"),
        ];
        assert_eq!(paired_output(&primary, &outputs), Some(1));
        assert_eq!(paired_output(&primary, &outputs[..1]), None);
        assert_eq!(
            paired_output(&primary, &[outputs[1].clone(), outputs[1].clone()]),
            None
        );
        for port in [
            model.to_owned(),
            primary,
            format!("AlphaTheta {model}"),
            format!("Pioneer DJ {model}:{model} MIDI 1 51:0"),
        ] {
            let profile = trial_profile(&port).unwrap();
            assert_eq!(profile.model(), canonical);
            assert_eq!(imported_model(&port), Some(canonical));
            assert!(device_matches(&port, canonical));
            let mut map = MidiMap::load(&port, Some(profile.csv()), None).unwrap();
            assert_eq!(map.rejected, 0, "{port}");
            // Send all coarse values before any fine value, then finish them
            // in reverse order. An orphan fine byte must never move a deck.
            for d in 0..decks {
                assert!(map.handle(&[0xb0 + d, 0x20, 5], 0.0).is_none());
                assert!(map.handle(&[0xb0 + d, 0, 40 + d], 0.1).is_none());
            }
            for d in (0..decks).rev() {
                let e = map.handle(&[0xb0 + d, 0x20, d], 0.2).unwrap();
                assert_eq!(e.deck, d + 1);
                assert_eq!(
                    e.val.position14(),
                    Some(128 * (40 + i32::from(d)) + i32::from(d))
                );
                for (message, state) in [
                    ([0x90 + d, 0x0b, 127], Val::On(true, 127)),
                    ([0x80 + d, 0x0b, 64], Val::On(false, 0)),
                ] {
                    let play = map.handle(&message, 0.3).unwrap();
                    assert_eq!((play.deck, play.val), (d + 1, state));
                }
                let pad = 0x9700 + u16::from(d) * 0x200;
                let input = map.input_at(pad).unwrap();
                assert_eq!(input.deck, d + 1);
                let lamps = map.outputs_at(pad);
                assert_eq!(lamps.len(), 1);
                assert_eq!((lamps[0].deck, &lamps[0].name), (d + 1, &input.name));
                let lit = if model == "DDJ-FLX10" { 23 } else { 127 };
                assert_eq!(map.led_message(&lamps[0], 23), [0x97 + d * 2, 0, lit]);
                assert_eq!(map.led_message(&lamps[0], 0), [0x97 + d * 2, 0, 0]);
            }
        }
        for other in [
            format!("MIDIIN2 (Pioneer DJ {model})"),
            format!("Pioneer DJ {model}:{model} MIDI 1 51:1"),
            format!("Pioneer DJ {model}:MIDI 2 51:0"),
            format!("{model} DAW"),
        ] {
            assert_eq!(trial_profile(&other), None, "{other}");
            assert_eq!(imported_model(&other), None, "{other}");
            assert!(!device_matches(&other, canonical));
        }
    }
}
