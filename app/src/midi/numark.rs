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
    PartyII,
    Mixstream,
    N4,
    Mixtrack,
    MixtrackPro,
    MixtrackII,
}

#[derive(Clone, Copy, PartialEq)]
enum Bank {
    Hot,
    Hot2,
    Loop,
    Jump,
    Samples,
    Samples2,
    Effects,
    Stems,
    Roll,
    ShortLoop,
    Inactive,
}

impl Bank {
    fn mode_name(self) -> &'static str {
        match self {
            Self::Hot | Self::Hot2 => "HotCue",
            Self::Loop | Self::ShortLoop => "BeatLoop",
            Self::Jump => "BeatJump",
            Self::Samples | Self::Samples2 => "Sampler",
            Self::Effects => "PadFx1",
            Self::Stems => "Stems",
            // Roll reuses the momentary slip-loop actions, without switching
            // any connected RX3's bank. Unsupported modes must not edit cues.
            Self::Roll | Self::Inactive => crate::midi_map::NO_FUNCTION,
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
            (Self::PartyII, 0x0e) => Some(Loop),
            (Self::PartyII, 0x0b) => Some(Samples),
            (Self::PartyII, 0x0f) => Some(Effects),
            (Self::PartyII, _) => None,
            (Self::Pro, 2) => Some(Jump),
            (Self::Platinum, 2) => Some(Hot2),
            (_, 7) => Some(Inactive),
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
            jog_signed: kind == Kind::JogRotate && name == "LearnJogSigned",
            invert: matches!(code, 0xb00d | 0xb00e)
                && name == "TempoSlider"
                && trial_profile(&map.device).is_some_and(|p| p.model() == "MIXTRACK"),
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
    stems: [u32; 4],
    rolls: [u32; 4],
    fx_assign: [[u32; 2]; 4],
    slip: u32,
    double: u32,
    sampler_mode: u32,
    stems_mode: u32,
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
            stems: [
                "ActivePartVocal",
                "ActivePartInst",
                "ActivePartBass",
                "ActivePartDrums",
            ]
            .map(tag),
            rolls: std::array::from_fn(|i| tag(&format!("PAD{}_RX3SlipLoop", i + 2))),
            fx_assign: std::array::from_fn(|d| {
                [1, 2].map(|u| tag(&format!("FX{u}Assign{}", d + 1)))
            }),
            slip: tag("Slip"),
            double: tag("LoopDouble"),
            sampler_mode: tag("Sampler"),
            stems_mode: tag("Stems"),
        }
    })
}

pub(crate) struct State {
    model: Model,
    tags: &'static Tags,
    banks: [Bank; 4],
    sides: [u8; 2],
    shift: [Option<usize>; 4],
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
        "Party Mix II" => Model::PartyII,
        "Mixstream Pro" => Model::Mixstream,
        "N4" => Model::N4,
        "MIXTRACK" => Model::Mixtrack,
        "MixTrack Pro" => Model::MixtrackPro,
        "MixTrack (Pro) II" => Model::MixtrackII,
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
    if matches!(
        model,
        Model::Pro | Model::Platinum | Model::Party | Model::PartyII
    ) {
        install_fx_and_party(map, model);
    } else {
        super::numark_static::add_rows(map, profile.model());
    }
    Some(Box::new(State {
        model,
        tags: tags(),
        banks: [Bank::Hot; 4],
        sides: [1, 2],
        shift: [None; 4],
        held: [[None; 8]; 4],
    }))
}

fn install_fx_and_party(map: &mut MidiMap, model: Model) {
    let party = matches!(model, Model::Party | Model::PartyII);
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
}

impl State {
    pub(crate) fn relative(&self, code: u16, b: u8) -> Option<i32> {
        let signed = i32::from(b) - if b >= 64 { 128 } else { 0 };
        match (self.model, code) {
            (Model::Pro | Model::Platinum, 0xb805) => Some(signed.signum()),
            (Model::PartyII, 0xbf00) => Some(signed),
            (Model::Mixtrack, 0xb01a) => Some(-signed),
            (Model::MixtrackPro | Model::MixtrackII, 0xb01a) => Some(signed),
            (Model::N4, 0xb044) => Some(match b {
                0 => 0,
                1 => 1,
                _ => -1,
            }),
            _ => None,
        }
    }

    pub(crate) fn reset(&mut self) {
        // Learn and Performance transitions release held controls. They do
        // not reset the hardware's pad bank or active deck selectors.
        self.held = [[None; 8]; 4];
        self.shift = [None; 4];
    }

    pub(crate) fn owns(&self, event: &Event) -> bool {
        self.held
            .iter()
            .flatten()
            .flatten()
            .any(|press| press.entry == event.entry && press.tag == event.tag)
    }

    pub(crate) fn forget(&mut self, index: usize) {
        for key in &mut self.shift {
            if *key == Some(index) {
                *key = None;
            }
        }
        for held in self.held.iter_mut().flatten() {
            if held.is_some_and(|press| press.entry == index) {
                *held = None;
            }
        }
    }

    fn action(&self, d: usize, slot: usize, shift: usize) -> Option<u32> {
        let party = matches!(self.model, Model::Party | Model::PartyII);
        let stream = self.model == Model::Mixstream;
        let shift = if stream {
            usize::from(self.shift[d].is_some())
        } else {
            shift
        };
        let t = self.tags;
        Some(match self.banks[d] {
            Bank::Hot => t.hot[shift][slot],
            Bank::Hot2 => t.hot[shift][8 + slot],
            Bank::Loop if self.model == Model::PartyII => t.loops[6 + slot],
            Bank::Loop if party || stream => t.loops[8 + slot],
            Bank::ShortLoop => t.loops[4 + slot],
            Bank::Loop => t.loops[2 + slot], // 1/16 through 8 beats
            Bank::Jump => t.jump[slot],
            Bank::Samples if party => t.samples[0][d * 4 + slot],
            Bank::Samples => t.samples[shift][slot],
            Bank::Samples2 => t.samples[shift][if stream { 4 + slot } else { 8 + slot }],
            Bank::Effects => t.effects[slot],
            Bank::Stems => t.stems[slot],
            Bank::Roll => t.rolls[slot],
            Bank::Inactive => return None,
        })
    }

    fn pad(&self, status: u8, note: u8) -> Option<(usize, usize)> {
        match self.model {
            Model::Mixstream => {
                return match (status, note) {
                    (0x92..=0x93, 0x0f..=0x12) => {
                        Some(((status - 0x92).into(), (note - 0x0f).into()))
                    }
                    _ => None,
                }
            }
            Model::N4 => {
                return match (status, note) {
                    (0x91..=0x94, 0x27..=0x2a) => {
                        Some(((status - 0x91).into(), (note - 0x27).into()))
                    }
                    (0x91..=0x94, 0x13..=0x16) => {
                        Some(((status - 0x91).into(), (note - 0x13 + 4).into()))
                    }
                    _ => None,
                }
            }
            Model::MixtrackII => {
                return match (status, note) {
                    (0x90, 0x59..=0x60) => {
                        Some((((note - 0x59) / 4).into(), ((note - 0x59) % 4).into()))
                    }
                    (0x90, 0x63..=0x64) => Some(((note - 0x63).into(), 4)),
                    _ => None,
                }
            }
            Model::Mixtrack | Model::MixtrackPro => return None,
            _ => {}
        }
        let decks = if self.model == Model::Platinum { 4 } else { 2 };
        let width = if matches!(self.model, Model::Party | Model::PartyII) {
            4
        } else {
            16
        };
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
        if self.model == Model::N4 && !input.user && (0xb1..=0xb4).contains(&status) && note == 1 {
            if let Val::Abs { v, hi, .. } = &mut ev.val {
                *v = *hi - *v;
            }
        }
        let Val::On(down, v) = ev.val else {
            return Some(ev);
        };
        if let Some((d, offset)) = self.pad(status, note) {
            let slot = offset % 8;
            if !down || self.held[d][slot].is_some() {
                return None;
            }
            if !input.user {
                let shifted = self.shift[d].is_some();
                match self.model {
                    Model::N4 if shifted => match slot {
                        0..=3 => ev.tag = self.tags.hot[1][slot],
                        4 | 5 => {
                            ev.deck = 0;
                            ev.tag = self.tags.fx_assign[d][slot - 4];
                        }
                        6 => ev.tag = self.tags.slip,
                        _ => return None,
                    },
                    Model::MixtrackII if shifted => {
                        ev.deck = d as u8 + 1;
                        ev.tag = if slot == 4 {
                            self.tags.double
                        } else {
                            // Shift + FX1/2/3 or Tap selects a 1/2/4/16 beat loop.
                            self.tags.loops[[6, 7, 8, 10][slot]]
                        };
                    }
                    Model::N4 | Model::MixtrackII => {}
                    _ => ev.tag = self.action(d, slot, offset / 8)?,
                }
            }
            self.held[d][slot] = Some(ev);
            return Some(ev);
        }
        if input.user {
            return Some(ev);
        }
        if input.name == "Shift" {
            // Keep Shift scoped to this port. A reset or a MIDI Learn edit
            // also clears it, even if the physical release never arrives.
            let side = usize::from(ev.deck.checked_sub(1)?);
            *self.shift.get_mut(side)? = (v == 127).then_some(ev.entry);
            return None;
        }
        match self.model {
            Model::Mixstream => return self.mixstream_event(status, note, ev, down, v),
            Model::N4 | Model::Mixtrack | Model::MixtrackPro | Model::MixtrackII => {
                return Some(ev)
            }
            _ => {}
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
                if !matches!(self.model, Model::Party | Model::PartyII) && v != 127 {
                    return None;
                }
                self.banks[d] = bank;
            }
            return (!matches!(bank, Bank::Inactive)).then_some(ev);
        }
        Some(ev)
    }

    fn mixstream_event(
        &mut self,
        status: u8,
        note: u8,
        mut ev: Event,
        down: bool,
        value: u8,
    ) -> Option<Event> {
        if matches!(status, 0x94 | 0x95) && note == 4 {
            return (value <= 2).then_some(ev);
        }
        if !matches!(status, 0x92 | 0x93) || !(0x0b..=0x0e).contains(&note) {
            return Some(ev);
        }
        if !down || value != 127 {
            return None;
        }
        let d = usize::from(status - 0x92);
        let shifted = self.shift[d].is_some();
        self.banks[d] = match note {
            0x0b if shifted => {
                ev.tag = self.tags.stems_mode;
                Bank::Stems
            }
            0x0b => Bank::Hot,
            0x0c => Bank::Inactive, // Saved loops require a distinct recall action.
            0x0d if shifted => {
                ev.tag = self.tags.sampler_mode;
                if self.banks[d] == Bank::Samples {
                    Bank::Samples2
                } else {
                    Bank::Samples
                }
            }
            0x0d => Bank::Roll,
            0x0e if self.banks[d] == Bank::Loop => Bank::ShortLoop,
            _ => Bank::Loop,
        };
        (ev.tag != 0).then_some(ev)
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

    fn button(map: &mut MidiMap, status: u8, note: u8, deck: u8, name: &str) {
        let press = map.handle(&[status, note, 127], 1.0).unwrap();
        assert_eq!(registry().get(press.tag).unwrap().name, name);
        assert_eq!(press.deck, deck);
        let release = map.handle(&[status - 16, note, 63], 2.0).unwrap();
        assert_eq!(
            release,
            Event {
                val: Val::On(false, 0),
                ..press
            }
        );
    }

    #[test]
    fn mixstream_banks_are_local_and_releases_survive_mode_and_shift_changes() {
        let mut map = stock("Numark Mixstream Pro", None);
        for (note, fx) in ["Echo", "Delay", "Flanger", "Phaser"].iter().enumerate() {
            button(&mut map, 0x94, note as u8, 0, &format!("NumarkFX{fx}"));
        }
        for d in 0..2 {
            let status = 0x92 + d;
            let deck = 1 + d;
            button(&mut map, 0x9f, deck, deck, "Load");
            for v in [0, 1, 2, 3, 127] {
                let paddle = map.handle(&[0x94 + d, 4, v], 0.0);
                assert_eq!(
                    paddle.map(|e| (e.deck, e.val)),
                    (v <= 2).then_some((deck, Val::On(v != 0, v)))
                );
            }
            for start in [9, 5] {
                map.handle(&[status, 0x0e, 127], 0.0);
                for i in 0..4 {
                    button(
                        &mut map,
                        status,
                        15 + i,
                        deck,
                        &format!("PAD{}_BeatLoop", start + i),
                    );
                }
            }
            map.handle(&[status, 0x0d, 127], 0.0);
            let roll = map.handle(&[status, 15, 127], 0.0).unwrap();
            assert_eq!(roll.tag, registry().tag("PAD2_RX3SlipLoop"));
            map.handle(&[status, 0x1c, 127], 0.0);
            map.handle(&[status, 0x0b, 127], 0.0);
            assert!(map.release_binding(&roll).is_some());
            assert_eq!(map.handle(&[status, 15, 0], 1.0).unwrap().tag, roll.tag);
            button(&mut map, status, 15, deck, "ActivePartVocal");
            for sample in [1, 5] {
                map.handle(&[status, 0x1c, 127], 0.0);
                map.handle(&[status, 0x0d, 127], 0.0);
                button(
                    &mut map,
                    status,
                    15,
                    deck,
                    &format!("SamplerFixedStop{sample}"),
                );
                map.handle(&[status, 0x1c, 0], 0.0);
                button(
                    &mut map,
                    status,
                    15,
                    deck,
                    &format!("SequenceSamplerPad{sample}"),
                );
            }
            map.handle(&[status, 0x0c, 127], 0.0);
            assert!(map.handle(&[status, 15, 127], 0.0).is_none());
            button(&mut map, status ^ 1, 15, 2 - d, "PAD1_HotCue");
            map.handle(&[status, 0x0b, 127], 0.0);
        }
    }

    #[test]
    fn n4_four_decks_mixer_fine_bytes_and_shifted_assignments() {
        let mut map = stock("Numark N4", None);
        for (side, base) in [9, 14, 20, 25].into_iter().enumerate() {
            let deck = side as u8 + 1;
            let note = 0x90 + deck;
            let cc = 0xb0 + deck;
            for (i, name) in ["EQLow", "EQMid", "EQHigh", "Gain"].into_iter().enumerate() {
                let key = base + i as u8;
                assert!(map.handle(&[0xb0, key + 32, 1], 0.0).is_none());
                assert!(map.handle(&[0xb0, key, 64], 0.0).is_none());
                let knob = map.handle(&[0xb0, key + 32, 7], 0.0).unwrap();
                assert_eq!(
                    (knob.deck, knob.tag, knob.val.position14()),
                    (deck, registry().tag(name), Some(8199))
                );
                button(
                    &mut map,
                    note,
                    0x27 + i as u8,
                    deck,
                    &format!("PAD{}_HotCue", i + 1),
                );
            }
            assert!(map.handle(&[cc, 1, 127], 0.0).is_none());
            assert_eq!(
                map.handle(&[cc, 33, 127], 0.0).unwrap().val.position14(),
                Some(0)
            );
            button(&mut map, note, 0x13, deck, "LoopIn");
            map.handle(&[note, 0x12, 127], 0.0);
            button(&mut map, note, 0x13, 0, &format!("FX1Assign{deck}"));
            button(&mut map, note, 0x14, 0, &format!("FX2Assign{deck}"));
            button(&mut map, note, 0x15, deck, "Slip");
            map.reset_transient_input();
            button(&mut map, note, 0x14, deck, "LoopOut");
        }
    }

    #[test]
    fn mixtrack_generations_have_distinct_jog_and_pad_layouts() {
        for (port, touch, direction) in [
            ("Numark MIXTRACK", 0x4e, -1),
            ("Numark MixTrack Pro", 0x4e, 1),
            ("Numark MixTrack II", 0x4d, 1),
            ("MIDIIN (Numark MixTrack Pro II)", 0x4d, 1),
        ] {
            let mut map = stock(port, None);
            assert_eq!(
                map.handle(&[0xb0, 0x1a, 127], 0.0).unwrap().val,
                Val::Rel(-direction)
            );
            for d in 0..2 {
                let deck = d + 1;
                button(
                    &mut map,
                    0x90,
                    if d == 0 { touch } else { 0x9b - touch },
                    deck,
                    "JogTouch",
                );
                let jog = map.handle(&[0xb0, 0x19 - d, 125], 0.5).unwrap();
                assert_eq!(
                    (jog.deck, jog.val),
                    (
                        deck,
                        Val::Jog {
                            delta: -3,
                            t_ms: 0.5
                        }
                    )
                );
                button(&mut map, 0x90, 0x40 + 7 * d, deck, "Sync");
                let base = 0x59 + d * 4;
                if touch == 0x4e {
                    if direction == 1 {
                        button(&mut map, 0x90, base + 1, deck, "PAD1_HotCue");
                    } else {
                        assert!(map.input_at(0x9001 + u16::from(base)).is_none());
                    }
                    continue;
                }
                button(&mut map, 0x90, base, 0, &format!("FX{deck}-1On"));
                button(&mut map, 0x90, 0x6d + d * 4, deck, "PAD1_HotCue");
                button(
                    &mut map,
                    0x90,
                    0x68 + d * 4,
                    deck,
                    &format!("SequenceSamplerPad{}", deck * 4),
                );
                map.handle(&[0x90, 0x61 + d, 127], 0.0);
                for (slot, pad) in [7, 8, 9, 11].into_iter().enumerate() {
                    button(
                        &mut map,
                        0x90,
                        base + slot as u8,
                        deck,
                        &format!("PAD{pad}_BeatLoop"),
                    );
                }
                button(&mut map, 0x90, 0x63 + d, deck, "LoopDouble");
                map.handle(&[0x90, 0x61 + d, 0], 0.0);
            }
        }
    }

    #[test]
    fn new_factory_layers_preserve_learn_and_other_controllers() {
        let port = "Numark Mixstream Pro";
        let delta = b"@file,1,Numark Mixstream Pro\nSync,,Button,,920F,,,,,,,,,,\nNoFunction,,Button,,9404,,,,,,,,,,\n";
        let mut map = stock(port, Some(delta));
        map.handle(&[0x92, 0x0e, 127], 0.0);
        button(&mut map, 0x92, 0x0f, 1, "Sync");
        assert_eq!(map.handle(&[0x94, 4, 127], 0.0).unwrap().tag, 0);
        assert!(!map.save_text().contains("NumarkFX"));
        let custom = MidiMap::load(port, Some(delta), None).unwrap();
        assert!(custom.input_at(0x9210).is_none());
        assert!(custom.input_at(0x9504).is_none());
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
