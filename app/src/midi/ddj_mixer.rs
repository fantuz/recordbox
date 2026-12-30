//! DDJ-800/1000 E1 Effect section: the DDJ-1000's Beat FX slot lamps. The numbered Pad
//! section follows the Pad Editor's assignment (`flx_controls::layout_for`).

use crate::midi_csv::{Entry, Kind};

pub(super) fn alias(model: Option<&str>, e: &Entry) -> Option<&'static str> {
    if e.deck != 0 {
        return None;
    }
    match (model?, e.name.as_str(), e.kind, e.code) {
        ("DDJ-1000", "DDJFX1-1State", Kind::Indicator, 0x944d) => Some("FX1-1On"),
        ("DDJ-1000", "DDJFX1-2State", Kind::Indicator, 0x944e) => Some("FX1-2On"),
        ("DDJ-1000", "DDJFX1-3State", Kind::Indicator, 0x944f) => Some("FX1-3On"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{
        feedback::Codec, flx_controls::layout_for, imported_action, input_acts, mapped_output_acts,
        registry, Device,
    };
    use crate::midi_csv::{CsvFile, Opts, PadType};
    use crate::midi_map::{MidiMap, Val};

    #[test]
    fn published_generic_profiles_parse_and_replay_transport_faders_and_display_pairs() {
        for (model, profile) in [
            ("DDJ-800", include_bytes!("profiles/DDJ-800.csv").as_slice()),
            (
                "DDJ-1000",
                include_bytes!("profiles/DDJ-1000.csv").as_slice(),
            ),
        ] {
            let file = CsvFile::parse(profile).unwrap();
            for row in file.rows() {
                if row.input.iter().any(Option::is_some) {
                    assert!(input_acts(&row.name, row.kind), "{}", row.name);
                }
                if row.output.iter().any(Option::is_some) {
                    assert!(mapped_output_acts(model, row), "{}", row.name);
                }
            }
            let mut map = MidiMap::load(model, Some(profile), None).unwrap();
            assert_eq!(map.rejected, 0, "{model}");
            map.tag_inputs(|name| registry().tag(name));
            let play = map.handle(&[0x93, 11, 127], 0.0).unwrap();
            assert_eq!((play.deck, play.tag), (4, registry().tag("PlayPause")));
            let channel_2 = if model == "DDJ-800" { 0x1d } else { 0x11 };
            let target = map.handle(&[0x94, channel_2, 127], 0.1).unwrap();
            assert_eq!(target.tag, registry().tag("FX1SelectTarget.CH2"));
            assert!(map.handle(&[0xb1, 0x13, 64], 1.0).is_none());
            let gain = map.handle(&[0xb1, 0x33, 0], 2.0).unwrap();
            assert_eq!((gain.deck, gain.tag), (2, registry().tag("ChannelFader")));
            assert!(gain.val.unit().is_some_and(|v| (v - 0.5).abs() < 0.001));
            let cue = &map.outputs_at(0xb317)[0];
            let codec = Codec::for_port(model);
            assert_eq!(
                codec.messages(cue, codec.jog(cue, Some(150))),
                Some(([0xb3, 0x17, 1], Some([0xb3, 0x37, 22])))
            );
            assert_eq!(
                codec.messages(cue, codec.jog(cue, None)),
                Some(([0xb3, 0x17, 127], Some([0xb3, 0x37, 127])))
            );
            assert_eq!(map.outputs_at(0xb302).is_empty(), model == "DDJ-800");
        }
    }

    #[test]
    fn numbered_banks_follow_the_pad_editor_on_primary_ports_only() {
        let mut e = Entry {
            name: "PAD2_PadMode2+Shift".into(),
            function: String::new(),
            deck: 3,
            code: 0x9c11,
            kind: Kind::Pad(PadType::ByDevice),
            opts: Opts::default(),
            comment: String::new(),
            user: false,
        };
        // The numbered rows have no fixed alias: the port's Pad Editor layout resolves them.
        for model in ["DDJ-800", "MIDIIN (DDJ-1000)"] {
            assert_eq!(imported_action(model, &e), None);
            assert!(layout_for(model).is_some(), "{model}");
        }
        for other in ["DDJ-1000SRT", "MIDIIN2 (DDJ-1000)", "DDJ-1000:MIDI 2 24:1"] {
            assert!(layout_for(other).is_none(), "{other}");
        }
        let reg = registry();
        let layout = layout_for("DDJ-1000").unwrap();
        for (row, expected) in [
            ("PAD2_PadMode2+Shift", Some("PAD2_PadFx1+Shift")),
            ("PAD9_PadMode1", Some("PAD9_HotCue")),
            ("PAD9_PadMode1+Shift", Some("PAD9_HotCue+Shift")),
            ("PAD9_PadMode3+Shift", Some("PAD1_BeatJump+Shift")),
            ("PAD16_PadMode4", Some("PAD8_Sampler")),
            ("PAD16_PadMode4+Shift", Some("PAD8_Sampler+Shift")),
            ("PAD9_PadMode5", Some("PAD1_Keyboard")),
            ("PAD3_PadMode5+Shift", Some("PAD3_Keyboard+Shift")),
            ("PAD15_PadMode5+Shift", Some("Parameter1Left_Keyboard")),
            ("PAD10_PadMode8", Some("PAD2_KeyShift")),
            ("PAD8_PadMode8+Shift", Some("Parameter1Right_KeyShift")),
            ("PageLeft_PadMode1", Some("FlxLeftHotCuePage")),
            ("PageRight_PadMode4", Some("Parameter1Right_Sampler")),
            ("PAD1_PadMode7+Shift", None),
            ("PAD3_PadMode8+Shift", None),
        ] {
            let tag = expected.map_or(0, |name| reg.tag(name));
            assert!(expected.is_none() || tag != 0, "{row}");
            assert_eq!(layout.tag(reg, row), Some(tag), "{row}");
        }
        e.name = "CFX2On".into();
        e.deck = 0;
        e.kind = Kind::Button;
        e.code = 0x9609;
        assert_eq!(imported_action("DDJ-800", &e), Some("CFXSelect.PITCH"));
        e.comment = "CFX SWEEP On/Off".into();
        assert_eq!(imported_action("DDJ-800", &e), Some("CFXSelect.SWEEP"));
        e.comment = "CFX D-ECHO On/Off".into();
        assert_eq!(imported_action("DDJ-1000", &e), Some("CFXSelect.DUBECHO"));
        e.name = "DDJFX1-2State".into();
        e.kind = Kind::Indicator;
        e.code = 0x944e;
        assert_eq!(imported_action("DDJ-1000", &e), Some("FX1-2On"));
        // Native rows go through the same mapper, tag indexing and release path used on a real port.
        let native = b"@file,1,DDJ-800\nPAD2_PadMode2+Shift,Test,Pad,,,,9C11,,,,,9C11,,,,\nPAD9_PadMode1,Test,Pad,,,,9B08,,,,,9B08,,,,\nFX1Assign.CH2,Channel 2,Button,9411,,,,,,,,,,,\n";
        let d = Device::mapped(
            "DDJ-800",
            "fixture".into(),
            MidiMap::load("DDJ-800", Some(native), None).unwrap(),
            true,
            None,
        );
        let mut m = d.map.lock();
        assert_eq!(
            m.handle(&[0x94, 0x11, 127], 0.0).unwrap().tag,
            registry().tag("FX1SelectTarget.CH2")
        );
        assert!(d
            .feedback
            .reset_rows(&m)
            .iter()
            .any(|(packet, _)| packet == &[0x9c, 0x11, 0]));
        let press = m.handle(&[0x9c, 0x11, 127], 0.0).unwrap();
        // Shift repeats the momentary Pad FX of the same slot.
        assert_eq!(
            reg.get(press.tag).unwrap().act,
            reg.by_name("PAD2_PadFx1").unwrap().act
        );
        assert!(matches!(press.val, Val::On(true, _)));
        assert!(matches!(
            m.handle(&[0x8c, 0x11, 127], 1.0).unwrap().val,
            Val::On(false, _)
        ));
        // Hot cue I on page two of deck 3.
        let cue = m.handle(&[0x9b, 0x08, 127], 2.0).unwrap();
        assert_eq!((cue.deck, cue.tag), (3, reg.tag("PAD9_HotCue")));
    }
}
