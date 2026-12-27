//! DDJ-800/1000 E1 Pad and Effect sections. Match the declared bank, deck, and
//! physical page/shift address before assigning a numbered imported control.

use super::{flx_controls::Layout, registry};
use crate::midi_csv::{Entry, Kind};

pub(super) fn alias(model: Option<&str>, e: &Entry) -> Option<&'static str> {
    let model = model.filter(|m| matches!(*m, "DDJ-800" | "DDJ-1000"))?;
    if e.deck == 0 {
        let slot = match (model, e.name.as_str(), e.kind, e.code) {
            ("DDJ-1000", "DDJFX1-1State", Kind::Indicator, 0x944d) => "FX1-1On",
            ("DDJ-1000", "DDJFX1-2State", Kind::Indicator, 0x944e) => "FX1-2On",
            ("DDJ-1000", "DDJFX1-3State", Kind::Indicator, 0x944f) => "FX1-3On",
            _ => return None,
        };
        return Some(slot);
    }
    if e.deck > 4 {
        return None;
    }
    let (name, shift) = e
        .name
        .strip_suffix("+Shift")
        .map_or((e.name.as_str(), false), |name| (name, true));
    let (control, suffix) = name.rsplit_once("PadMode")?;
    let [bank @ b'1'..=b'8'] = *suffix.as_bytes() else {
        return None;
    };
    let bank = bank - b'1';
    let deck = e.deck - 1;
    let (status, note) = match (control, e.kind) {
        ("", Kind::Button) if !shift => (
            0x90 + deck,
            [0x1b, 0x1e, 0x20, 0x22, 0x69, 0x6b, 0x6d, 0x6f][usize::from(bank)],
        ),
        ("PageLeft_", Kind::Button) if !shift => (0x90 + deck, 0x24 + bank),
        ("PageRight_", Kind::Button) if !shift => (0x90 + deck, 0x2c + bank),
        (s, Kind::Pad(_)) => {
            let n = s
                .strip_prefix("PAD")?
                .strip_suffix('_')?
                .parse::<u8>()
                .ok()?;
            if !(1..=16).contains(&n) {
                return None;
            }
            let note = bank * 16 + n - 1;
            let status = 0x97 + deck * 2 + u8::from(shift);
            if e.code != u16::from_be_bytes([status, note]) {
                return None;
            }
            // Both exports repeat the same eight jump or sampler keys on page two.
            // The sampler's shifted rows explicitly request stop for their slot.
            let slot = 1 + (n - 1) % 8;
            let repeated = match bank {
                2 => Some("BeatJump"),
                3 if shift => Some("Sampler+Shift"),
                3 => Some("Sampler"),
                4 if !shift => Some("Keyboard"),
                7 if !shift => Some("KeyShift"),
                _ => None,
            };
            if let Some(mode) = repeated {
                return registry()
                    .by_name(&format!("PAD{slot}_{mode}"))
                    .map(|f| f.name.as_str());
            }
            // Shift repeats these momentary Pad FX. Beat Loop's shift is unassigned.
            if shift && matches!(bank, 1 | 5) {
                return named_tag(name);
            }
            // Recordbox can currently set and clear hot cues A–H from its UI.
            if bank == 0 && n > 8 {
                return None;
            }
            (status, note)
        }
        _ => return None,
    };
    if e.code != u16::from_be_bytes([status, note]) {
        return None;
    }
    named_tag(&e.name)
}

fn named_tag(name: &str) -> Option<&'static str> {
    let reg = registry();
    let tag = Layout::default().tag(reg, name)?;
    Some(reg.get(tag)?.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{feedback::Codec, imported_action, input_acts, mapped_output_acts, Device};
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
    fn native_numbered_banks_resolve_on_original_model_deck_layer_and_wire_only() {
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
        for model in ["DDJ-800", "MIDIIN (DDJ-1000)"] {
            assert_eq!(imported_action(model, &e), Some("PAD2_PadFx1"));
        }
        assert_eq!(imported_action("DDJ-1000SRT", &e), None);
        e.code = 0x9c10;
        assert_eq!(imported_action("DDJ-800", &e), None, "remapped note");
        e.name = "PAD1_PadMode7+Shift".into();
        e.code = 0x9c60;
        assert_eq!(
            imported_action("DDJ-800", &e),
            None,
            "unassigned shift in beat loop"
        );
        for (name, code, expected) in [
            ("PAD9_PadMode3+Shift", 0x9c28, "PAD1_BeatJump"),
            ("PAD16_PadMode4", 0x9b3f, "PAD8_Sampler"),
            ("PAD16_PadMode4+Shift", 0x9c3f, "PAD8_Sampler+Shift"),
            ("PAD9_PadMode5", 0x9b48, "PAD1_Keyboard"),
            ("PAD10_PadMode8", 0x9b79, "PAD2_KeyShift"),
        ] {
            e.name = name.into();
            e.code = code;
            assert_eq!(imported_action("DDJ-1000", &e), Some(expected));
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
        let native = b"@file,1,DDJ-800\nPAD2_PadMode2+Shift,Test,Pad,,,,9C11,,,,,9C11,,,,\nFX1Assign.CH2,Channel 2,Button,9411,,,,,,,,,,,\n";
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
        assert_eq!(press.tag, registry().tag("PAD2_PadFx1"));
        assert!(matches!(press.val, Val::On(true, _)));
        assert!(matches!(
            m.handle(&[0x8c, 0x11, 127], 1.0).unwrap().val,
            Val::On(false, _)
        ));
    }
}
