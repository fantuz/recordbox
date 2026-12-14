//! Numark's pad banks share wires. Resolve them per port and deck before
//! dispatch, using the ordinary Recordbox actions and held-button ledger.
//! See docs/studies/MIXTRACK-PRO-FX.md for the original MIDI references.
use super::{registry, Entry, Event, Kind, MidiMap, Val};
use crate::midi_csv::{trial_profile, Opts, PadType};

#[derive(Clone, Copy, PartialEq)]
enum Model {
    Pro,
    Platinum,
    Party,
}

#[derive(Clone, Copy)]
enum Bank {
    Hot,
    Hot2,
    Loop,
    Jump,
    Samples,
    Samples2,
    Effects,
    Cuts,
}

impl Bank {
    fn mode_name(self) -> &'static str {
        match self {
            Self::Hot | Self::Hot2 => "HotCue",
            Self::Loop => "BeatLoop",
            Self::Jump => "BeatJump",
            Self::Samples | Self::Samples2 => "Sampler",
            Self::Effects => "PadFx1",
            // Fader Cuts is a firmware mode. Never fall through to cue edits.
            Self::Cuts => crate::midi_map::NO_FUNCTION,
        }
    }
}

impl Model {
    fn bank(self, note: u8) -> Option<Bank> {
        use Bank::*;
        match (self, note) {
            (_, 0) => Some(Hot),
            (Self::Party, 0x0b) => Some(Loop),
            (Self::Party, 0x0e) => Some(Samples),
            (Self::Party, 0x18) => Some(Effects),
            (Self::Party, _) => None,
            (Self::Pro, 2) => Some(Jump),
            (Self::Platinum, 2) => Some(Hot2),
            (_, 7) => Some(Cuts),
            (_, 0x0b) => Some(Samples),
            (_, 0x0d) => Some(Loop),
            (_, 0x0f) => Some(Samples2),
            _ => None,
        }
    }
}

pub(crate) fn bind(map: &mut MidiMap, deck: u8, code: u16, name: &str, kind: Kind) {
    let entry = Entry {
        code,
        deck,
        kind,
        name: name.to_owned(),
        function: name.to_owned(),
        user: false,
        opts: Opts {
            fast: matches!(kind, Kind::Pad(_)),
            value: if kind == Kind::Rotary { 0 } else { -1 },
            ..Opts::default()
        },
        comment: String::new(),
    };
    if !map.add_input(entry, None) {
        map.rejected += 1;
    }
}

// Resolve tags once at profile load. No formatting, allocation or registry
// lookups on a live pad event.
struct Tags {
    hot: [[u32; 16]; 2],
    loops: [u32; 16],
    jump: [u32; 8],
    effects: [u32; 4],
    samples: [[u32; 16]; 2],
}

fn tags() -> &'static Tags {
    static TAGS: std::sync::OnceLock<Tags> = std::sync::OnceLock::new();
    TAGS.get_or_init(|| {
        let tag = |name: &str| registry().tag(name);
        let pads = |family: &str| std::array::from_fn(|i| tag(&format!("PAD{}_{family}", i + 1)));
        Tags {
            hot: [pads("HotCue"), pads("HotCue+Shift")],
            loops: pads("BeatLoop"),
            jump: std::array::from_fn(|i| tag(&format!("PAD{}_BeatJump", i + 1))),
            effects: std::array::from_fn(|i| tag(&format!("PAD{}_PadFx1", i + 1))),
            samples: ["SequenceSamplerPad", "SamplerFixedStop"]
                .map(|prefix| std::array::from_fn(|i| tag(&format!("{prefix}{}", i + 1)))),
        }
    })
}

pub(crate) struct State {
    model: Model,
    tags: &'static Tags,
    banks: [Bank; 4],
    sides: [u8; 2],
    // The physical pad may be released after a bank or Shift change.
    held: [[Option<Event>; 8]; 4],
}

/// Only extend a matching shipped factory file. User rows are overlaid later.
/// Missing optional profiles, unrelated factory files and MIDI Learn stay independent.
pub(crate) fn install(map: &mut MidiMap, factory: &[u8]) -> Option<Box<State>> {
    let profile = trial_profile(&map.device)?;
    let model = match profile.model() {
        "Mixtrack Pro FX" => Model::Pro,
        "Mixtrack Platinum FX" => Model::Platinum,
        "Party Mix" => Model::Party,
        name @ ("Mixtrack (Pro) 3" | "DJ2GO2 Touch") => {
            if factory == profile.csv() {
                super::numark_static::add_rows(map, name);
            }
            return None;
        }
        _ => return None,
    };
    if factory != profile.csv() {
        return None;
    }
    let party = model == Model::Party;
    let decks = if model == Model::Platinum { 4 } else { 2 };
    for d in 0..decks {
        let deck = d + 1;
        let base = u16::from_be_bytes([0x94 + d, 0]);
        if model == Model::Platinum {
            bind(
                map,
                deck,
                u16::from_be_bytes([0x90 + d, 8]),
                "DeckState",
                Kind::Button,
            );
        }
        for note in 0..=0x18 {
            if let Some(bank) = model.bank(note) {
                bind(
                    map,
                    deck,
                    base | u16::from(note),
                    bank.mode_name(),
                    Kind::Button,
                );
            }
        }
        for i in 0..(if party { 4 } else { 16 }) {
            let suffix = if i >= 8 { "+Shift" } else { "" };
            let name = format!("PAD{}_HotCue{suffix}", i % 8 + 1);
            bind(
                map,
                deck,
                base + 0x14 + i,
                &name,
                Kind::Pad(PadType::ByDevice),
            );
        }
    }
    if !party {
        for (code, name) in [
            (0x9800, "NumarkFXHPF"),
            (0x9801, "NumarkFXLPF"),
            (0x9802, "NumarkFXFlanger"),
            (0x9903, "NumarkFXEcho"),
            (0x9904, "NumarkFXReverb"),
            (0x9905, "NumarkFXPhaser"),
        ] {
            bind(map, 0, code, name, Kind::Button);
        }
        bind(map, 1, 0xb803, "NumarkFXPaddle", Kind::Button);
        bind(map, 2, 0xb903, "NumarkFXPaddle", Kind::Button);
        bind(map, 0, 0xb804, "NumarkFXLevel", Kind::KnobSlider);
        bind(map, 0, 0xb805, "NumarkFXBeat", Kind::Rotary);
    }
    Some(Box::new(State {
        model,
        tags: tags(),
        banks: [Bank::Hot; 4],
        sides: [1, 2],
        held: [[None; 8]; 4],
    }))
}

impl State {
    pub(crate) fn reset(&mut self) {
        // Learn and Performance transitions release held controls. They do
        // not reset the hardware's pad bank or active deck selectors.
        self.held = [[None; 8]; 4];
    }

    pub(crate) fn owns(&self, event: &Event) -> bool {
        self.held
            .iter()
            .flatten()
            .flatten()
            .any(|press| press.entry == event.entry && press.tag == event.tag)
    }

    pub(crate) fn forget(&mut self, index: usize) {
        for held in self.held.iter_mut().flatten() {
            if held.is_some_and(|press| press.entry == index) {
                *held = None;
            }
        }
    }

    fn action(&self, d: usize, slot: usize, shift: usize) -> Option<u32> {
        let party = self.model == Model::Party;
        let t = self.tags;
        Some(match self.banks[d] {
            Bank::Hot => t.hot[shift][slot],
            Bank::Hot2 => t.hot[shift][8 + slot],
            Bank::Loop if party => t.loops[8 + slot],
            Bank::Loop => t.loops[2 + slot], // 1/16 through 8 beats
            Bank::Jump => t.jump[slot],
            Bank::Samples if party => t.samples[0][d * 4 + slot],
            Bank::Samples => t.samples[shift][slot],
            Bank::Samples2 => t.samples[shift][8 + slot],
            Bank::Effects => t.effects[slot],
            Bank::Cuts => return None,
        })
    }

    fn pad(&self, status: u8, note: u8) -> Option<(usize, usize)> {
        let decks = if self.model == Model::Platinum { 4 } else { 2 };
        let width = if self.model == Model::Party { 4 } else { 16 };
        if !(0x94..0x94 + decks).contains(&status) || !(0x14..0x14 + width).contains(&note) {
            return None;
        }
        Some((usize::from(status - 0x94), usize::from(note - 0x14)))
    }

    // Shift can change the note number even if MIDI Learn muted or reassigned
    // the other note. Resolve the physical release before decoding that row.
    pub(crate) fn release_pad(&mut self, status: u8, note: u8) -> Option<Event> {
        let (d, offset) = self.pad(status, note)?;
        let press = self.held[d][offset % 8].take()?;
        Some(Event {
            val: Val::On(false, 0),
            ..press
        })
    }

    pub(crate) fn route(&mut self, input: &Entry, mut ev: Event) -> Option<Event> {
        let [status, note] = input.code.to_be_bytes();
        let Val::On(down, v) = ev.val else {
            return Some(ev);
        };
        if let Some((d, offset)) = self.pad(status, note) {
            let slot = offset % 8;
            if !down || self.held[d][slot].is_some() {
                return None;
            }
            if !input.user {
                ev.tag = self.action(d, slot, offset / 8)?;
            }
            self.held[d][slot] = Some(ev);
            return Some(ev);
        }
        if input.user {
            return Some(ev);
        }
        if status == 0xb8 || status == 0xb9 {
            if note == 3 {
                if v > 2 {
                    return None;
                }
                ev.deck = self.sides[usize::from(status - 0xb8)];
            }
            return Some(ev);
        }
        if self.model == Model::Platinum && (0x90..=0x93).contains(&status) && note == 8 {
            if v == 127 {
                self.sides[usize::from(status & 1)] = ev.deck;
            }
            return None;
        }
        if !(0x94..=0x97).contains(&status) {
            return Some(ev);
        }
        let d = usize::from(status - 0x94);
        if let Some(bank) = self.model.bank(note) {
            if down {
                if self.model != Model::Party && v != 127 {
                    return None;
                }
                self.banks[d] = bank;
            }
            return (!matches!(bank, Bank::Cuts)).then_some(ev);
        }
        Some(ev)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::Act;

    const PRO: &str = "Numark Mixtrack Pro FX";
    const PLATINUM: &str = "Numark Mixtrack Platinum FX";

    fn stock(port: &str, delta: Option<&[u8]>) -> MidiMap {
        let mut map = MidiMap::load(port, Some(trial_profile(port).unwrap().csv()), delta).unwrap();
        assert_eq!(map.rejected, 0);
        map.tag_inputs(|name| registry().tag(name));
        map
    }

    #[test]
    fn mixtrack_banks_and_shift_replay_on_every_deck() {
        for (port, count) in [(PRO, 2), (PLATINUM, 4)] {
            let mut map = stock(port, None);
            for d in 0..count {
                let status = 0x94 + d;
                for mode in [0, 2, 0x0b, 0x0d, 0x0f] {
                    map.handle(&[status, mode, 127], 0.0).unwrap();
                    map.handle(&[status - 16, mode, 64], 1.0).unwrap();
                    for pad in 0..8 {
                        for shift in [false, true] {
                            let note = 0x14 + pad + if shift { 8 } else { 0 };
                            let down = map.handle(&[status, note, 87], 2.0).unwrap();
                            let slot = pad + if mode == 2 || mode == 0x0f { 8 } else { 0 };
                            let expected = match mode {
                                2 if port == PRO => Act::BeatJumpPad(pad),
                                0 | 2 if shift => Act::HotCueDelete(slot),
                                0 | 2 => Act::HotCue(slot),
                                0x0d => Act::BeatLoopPad(2 + pad),
                                _ if shift => Act::SamplerFixedStop(slot),
                                _ => Act::SequenceSamplerPad(slot),
                            };
                            assert_eq!(registry().get(down.tag).unwrap().act, expected);
                            assert_eq!((down.deck, down.val), (d + 1, Val::On(true, 87)));
                            assert!(map.release_binding(&down).is_some());
                            assert!(map.handle(&[status, note, 127], 3.0).is_none());
                            let up = map.handle(&[status - 16, note, 96], 4.0).unwrap();
                            assert_eq!(
                                up,
                                Event {
                                    val: Val::On(false, 0),
                                    ..down
                                }
                            );
                        }
                    }
                }
            }
            if count == 2 {
                assert!(map.handle(&[0x96, 0x14, 127], 5.0).is_none());
            }
            for (v, expected) in [(0, 0), (1, 1), (63, 1), (64, -1), (127, -1)] {
                assert_eq!(
                    map.handle(&[0xb8, 5, v], 0.0).unwrap().val,
                    Val::Rel(expected)
                );
            }
        }
    }

    #[test]
    fn mixtrack_release_uses_original_bank_and_wire_even_after_shift_and_mode_change() {
        let mut map = stock(PLATINUM, None);
        map.handle(&[0x94, 2, 127], 0.0);
        let pad = map.handle(&[0x94, 0x14, 127], 0.0).unwrap();
        let right = map.handle(&[0x95, 0x14, 127], 0.0).unwrap();
        assert_eq!(right.tag, registry().tag("PAD1_HotCue"));
        assert_eq!(pad.tag, registry().tag("PAD9_HotCue"));
        map.handle(&[0x94, 7, 127], 0.0);
        assert!(map.handle(&[0x94, 0x15, 127], 0.0).is_none());
        let up = map.handle(&[0x94, 0x1c, 0], 0.0).unwrap();
        assert_eq!(
            up,
            Event {
                val: Val::On(false, 0),
                ..pad
            }
        );
        map.reset_transient_input();
        assert!(map.handle(&[0x85, 0x14, 0], 0.0).is_none());
        for bad in [1, 126, 128] {
            assert!(map.handle(&[0x94, 2, bad], 0.0).is_none());
        }
        assert!(map.handle(&[0x94, 0x14, 127], 0.0).is_none());
        map.handle(&[0x94, 0x0b, 127], 0.0);
        map.handle(&[0x92, 8, 127], 0.0);
        map.reset_transient_input();
        let stop = map.handle(&[0x94, 0x1c, 127], 0.0).unwrap();
        assert_eq!(
            registry().get(stop.tag).unwrap().act,
            Act::SamplerFixedStop(0)
        );
        assert_eq!(map.handle(&[0xb8, 3, 1], 0.0).unwrap().deck, 3);
    }

    #[test]
    fn shift_release_keeps_the_pressed_mapping_across_learned_and_muted_notes() {
        for binding in ["Sync", "NoFunction"] {
            let csv = format!("@file,1,{PRO}\n{binding},,Button,,,941C,,,,,,,,,\n");
            let mut map = stock(PRO, Some(csv.as_bytes()));
            for (on, off, tag, deck) in [
                (0x14, 0x1c, registry().tag("PAD1_HotCue"), 1),
                (0x1c, 0x14, registry().tag(binding), 2),
                (0x14, 0x1c, registry().tag("PAD1_HotCue"), 1),
            ] {
                let press = map.handle(&[0x94, on, 127], 0.0).unwrap();
                assert_eq!((press.tag, press.deck), (tag, deck));
                assert!(map.handle(&[0x94, off, 127], 0.1).is_none());
                let release = map.handle(&[0x84, off, 64], 1.0).unwrap();
                assert_eq!(
                    release,
                    Event {
                        val: Val::On(false, 0),
                        ..press
                    }
                );
                assert!(map.handle(&[0x94, on, 0], 1.1).is_none());
            }
        }
    }

    #[test]
    fn mixtrack_user_delta_wins_over_pad_and_mode_and_exports_alone() {
        let user = b"@file,1,Numark Mixtrack Pro FX\nSync,,Button,,9402,,,,,,,,,,\nNoFunction,,Pad,,9414,,,,,,,,,,\n";
        let mut map = stock(PRO, Some(user));
        assert_eq!(
            map.handle(&[0x94, 2, 127], 0.0).unwrap().tag,
            registry().tag("Sync")
        );
        assert_eq!(map.handle(&[0x94, 0x14, 127], 0.0).unwrap().tag, 0);
        assert_eq!(
            map.handle(&[0x94, 0x15, 127], 0.0).unwrap().tag,
            registry().tag("PAD2_HotCue")
        );
        let saved = map.save_text();
        assert!(saved.contains("NoFunction") && !saved.contains("NumarkFX"));
        for factory in [None, Some(user.as_slice())] {
            let custom = MidiMap::load(PRO, factory, None).unwrap();
            assert!(custom.input_at(0x9415).is_none() && custom.input_at(0xb803).is_none());
        }
    }
}
