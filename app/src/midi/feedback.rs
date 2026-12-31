//! Controller feedback from the manufacturer's MIDI message lists and imported rows.
//! Match the primary port, physical address and mapped function before selecting a wire encoding.

use super::{channel_meter_value, output_acts, DeckSnap};
use crate::midi_csv::{self, Entry, Kind, TrialProfile};
use crate::midi_map::{self, MidiMap};
use std::sync::Weak;
use std::time::{Duration, Instant};

pub(super) type Packets = ([u8; 3], Option<[u8; 3]>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Codec {
    Generic,
    Rx3,
    OpusQuad,
    Grv6,
    Az,
    Rr,
    Rx2,
    Xz,
    Ddj200,
    Ddj400,
    Ddj800,
    Ddj1000,
    Flx2,
    Flx4,
    Flx6,
    Flx10,
}

impl Codec {
    pub(super) fn for_port(name: &str) -> Self {
        match midi_csv::trial_profile(name)
            .map(TrialProfile::model)
            .or_else(|| midi_csv::imported_model(name))
        {
            Some("XDJ-RX3") => Self::Rx3,
            Some("OPUS-QUAD") => Self::OpusQuad,
            Some("DDJ-GRV6") => Self::Grv6,
            Some("XDJ-AZ") => Self::Az,
            Some("XDJ-RR") => Self::Rr,
            Some("XDJ-RX2") => Self::Rx2,
            Some("XDJ-XZ") => Self::Xz,
            Some("DDJ-200") => Self::Ddj200,
            Some("DDJ-400") => Self::Ddj400,
            Some("DDJ-800") => Self::Ddj800,
            Some("DDJ-1000") => Self::Ddj1000,
            Some("DDJ-FLX2") => Self::Flx2,
            Some("DDJ-FLX4") => Self::Flx4,
            Some("DDJ-FLX6") => Self::Flx6,
            Some("DDJ-FLX10") => Self::Flx10,
            _ => Self::Generic,
        }
    }

    pub(super) fn native(self) -> bool {
        self != Self::Generic
    }

    fn degree_display(self, e: &Entry) -> bool {
        let (position, marker, spacing) = match self {
            // The XDJ-XZ E3 list documents the RX3's channel-12 layout: 0-359 degrees, 7F/7F hides.
            Self::Rx3 | Self::Xz => (0xbb00, 0xbb04, 1),
            Self::Az => (0xbd00, 0xbd04, 1),
            Self::Flx10 => (0xbf10, 0xbf1c, 1),
            Self::Ddj800 | Self::Ddj1000 => (0xb014, 0xb017, 0x100),
            _ => return false,
        };
        e.kind == Kind::JogIndicatorHiRes
            && match e.name.as_str() {
                "JogPlayPauseIndicator" | "JogPlayPauseIndicatorShort" => {
                    fixed_deck(e, position, spacing)
                }
                "JogCueMarker" | "JogCurrentCueIndicator" => fixed_deck(e, marker, spacing),
                _ => false,
            }
    }

    pub(super) fn supports(self, e: &Entry) -> bool {
        if !output_acts(&e.name, e.kind) {
            return false;
        }
        match e.name.as_str() {
            // XDJ-AZ E1 assigns the NOTE as an input and gives the unit ownership of the lamp.
            "DeckState" if self == Self::Az && fixed_deck(e, 0x9015, 0x100) => false,
            "JogCueMarker" | "JogCurrentCueIndicator" => {
                self.degree_display(e)
                    || (e.kind == Kind::JogIndicator
                        && match self {
                            Self::OpusQuad => fixed_deck(e, 0xbb04, 1),
                            Self::Az => fixed_deck(e, 0xbd04, 1),
                            _ => false,
                        })
            }
            "FX1BeatMultiplier" => {
                self == Self::Grv6 && e.kind == Kind::Indicator && e.code == 0xb464 && e.deck == 0
            }
            "LoadIllumination" => self.load_trigger(e),
            // The status channel identifies the physical deck for these lamps.
            "TempoResetIndicator" => match self {
                Self::OpusQuad | Self::Xz => fixed_deck(e, 0x9013, 0x100),
                Self::Flx10 => fixed_deck(e, 0x9041, 0x100),
                _ => false,
            },
            "ReverseIndicator" => self == Self::OpusQuad && fixed_deck(e, 0x9021, 0x100),
            _ => true,
        }
    }

    pub(super) fn load_trigger(self, e: &Entry) -> bool {
        if e.kind != Kind::Indicator || !(1..=4).contains(&e.deck) {
            return false;
        }
        let channel = u16::from(e.deck - 1);
        match (self, e.name.as_str()) {
            (
                Self::Rx3 | Self::Rr | Self::Rx2 | Self::Xz,
                "LoadIllumination" | "LoadedIndicator",
            ) => e.code == 0x9b00 + channel,
            (Self::OpusQuad, "LoadIllumination") => e.code == 0x9b04 + channel,
            // The imported OPUS file declares its trigger four notes below the E1 profile.
            (Self::OpusQuad, "LoadedIndicator") => {
                e.code == 0x9b00 + channel || e.code == 0x9b04 + channel
            }
            (Self::Grv6, "LoadIllumination" | "LoadedIndicator") => e.code == 0x9f00 + channel,
            (
                Self::Ddj200 | Self::Ddj400 | Self::Flx2 | Self::Flx4,
                "LoadIllumination" | "LoadedIndicator",
            ) => e.deck <= 2 && e.code == 0x9f00 + channel,
            (Self::Ddj1000, "LoadIllumination" | "LoadedIndicator") => e.code == 0x9f00 + channel,
            (Self::Az, "LoadIllumination" | "LoadedIndicator") => e.code == 0x9d00 + channel,
            _ => false,
        }
    }

    pub(super) fn named_alias(self, e: &Entry) -> Option<&'static str> {
        if self.load_trigger(e) {
            return Some("LoadIllumination");
        }
        if e.name == "JogCurrentCueIndicator" {
            return Some("JogCueMarker");
        }
        if self == Self::OpusQuad && e.kind == Kind::Button {
            return match e.name.as_str() {
                "Load" if fixed_deck(e, 0x9051, 0x100) => Some("LoadedIndicator"),
                "TempoReset" if fixed_deck(e, 0x9013, 0x100) => Some("TempoResetIndicator"),
                "SlipReverse" if fixed_deck(e, 0x9021, 0x100) => Some("ReverseIndicator"),
                _ => None,
            };
        }
        None
    }

    pub(super) fn messages(self, e: &Entry, value: u16) -> Option<Packets> {
        // FLX2/4 E1 document a one-shot track-load command (7F). The pulse's
        // falling edge rearms our cache but must not send a device command.
        if matches!(self, Self::Flx2 | Self::Flx4) && self.load_trigger(e) && value != 127 {
            return None;
        }
        if self.degree_display(e) {
            midi_map::named_messages_with_lsb(e, value, 0x20)
        } else {
            midi_map::named_messages(e, value)
        }
    }

    pub(super) fn paired_lsb(self, first: [u8; 3]) -> Option<u8> {
        if self == Self::Flx10 && first[0] == 0xbf && matches!(first[1], 0x10..=0x13 | 0x1c..=0x1f)
        {
            return Some(first[1] + 0x20);
        }
        if matches!(self, Self::Ddj800 | Self::Ddj1000)
            && (0xb0..=0xb3).contains(&first[0])
            && matches!(first[1], 0x14 | 0x17)
        {
            return Some(first[1] + 0x20);
        }
        (matches!(
            (self, first[0]),
            (Self::Rx3 | Self::Xz, 0xbb) | (Self::Az, 0xbd)
        ) && first[1] <= 7)
            .then(|| first[1] + 0x20)
    }

    pub(super) fn idle_value(self, e: &Entry) -> u16 {
        // Zero degrees is visible. The degree displays use 7F/7F to hide a cue.
        if matches!(e.name.as_str(), "JogCueMarker" | "JogCurrentCueIndicator")
            && self.degree_display(e)
        {
            0x3fff
        } else {
            0
        }
    }

    pub(super) fn reset_rows(self, map: &MidiMap) -> Vec<([u8; 3], i32)> {
        let mut packets = Vec::new();
        for e in &map.outputs {
            if !super::mapped_entry_output(&map.device, self, e) {
                continue;
            }
            let value = self.idle_value(e).max(u16::from(map.led_message(e, 0)[2]));
            if let Some((msb, lsb)) = self.messages(e, value) {
                packets.push((msb, e.opts.priority));
                packets.extend(lsb.map(|packet| (packet, e.opts.priority)));
            }
        }
        packets
    }

    pub(super) fn jog(self, e: &Entry, angle: Option<i32>) -> u16 {
        let Some(degrees) = angle else {
            return self.idle_value(e);
        };
        if self.degree_display(e) {
            return degrees as u16;
        }
        let short_ring = match self {
            Self::OpusQuad => fixed_deck(e, 0xbb00, 1) || fixed_deck(e, 0xbb04, 1),
            Self::Az => fixed_deck(e, 0xbd00, 1) || fixed_deck(e, 0xbd04, 1),
            Self::Rx2 => fixed_deck(e, 0xbb00, 1),
            Self::Grv6 => fixed_deck(e, 0xbf00, 1),
            Self::Flx6 => fixed_deck(e, 0xbb00, 1),
            _ => false,
        };
        let native_range =
            (e.opts.min, e.opts.max) == (1, 72) || (e.opts.min, e.opts.max) == (-1, -1);
        if short_ring && native_range && e.kind == Kind::JogIndicator {
            return 1 + degrees as u16 / 5;
        }
        match e.kind {
            Kind::JogIndicatorHiRes | Kind::IndicatorHiRes => {
                midi_map::jog_ring14(degrees, &e.opts)
            }
            _ => u16::from(midi_map::jog_ring(degrees, &e.opts)),
        }
    }

    pub(super) fn switch(self, e: &Entry, on: bool) -> u16 {
        if !on {
            return 0;
        }
        if self == Self::OpusQuad
            && matches!(e.name.as_str(), "Load" | "LoadedIndicator")
            && matches!(e.kind, Kind::Button | Kind::Indicator)
            && fixed_deck(e, 0x9051, 0x100)
        {
            return 1;
        }
        if matches!(self, Self::Ddj800 | Self::Ddj1000)
            && e.name == "LoadedIndicator"
            && e.kind == Kind::Indicator
            && fixed_deck(e, 0x905b, 0x100)
        {
            return 1; // The E1 jog ring has OFF=0 and WHITE=1.
        }
        if matches!(e.kind, Kind::IndicatorHiRes | Kind::JogIndicatorHiRes) {
            0x3fff
        } else {
            127
        }
    }

    pub(super) fn meter(self, e: &Entry, peak: f32) -> u16 {
        if e.name != "ChannelLevel"
            || e.kind != Kind::Indicator
            || !matches!(e.code, 0xb002 | 0xb102 | 0xb202 | 0xb302)
        {
            return channel_meter_value(e, peak);
        }
        match self {
            Self::Rx3 => rx3_meter(peak),
            Self::Grv6 => five_segment_meter(peak),
            Self::Flx4 | Self::Flx6
                if !e.user
                    && fixed_deck(e, 0xb002, 0x100)
                    && (self == Self::Flx6 || e.deck <= 2) =>
            {
                five_segment_meter(peak)
            }
            _ => channel_meter_value(e, peak),
        }
    }
}

fn fixed_deck(e: &Entry, base: u16, spacing: u16) -> bool {
    (1..=4).contains(&e.deck) && e.code == base + u16::from(e.deck - 1) * spacing
}

fn angle(seconds: f64, rpm45: bool) -> Option<i32> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let degrees_per_second = if rpm45 { 270.0 } else { 200.0 };
    Some((seconds * degrees_per_second).rem_euclid(360.0) as i32)
}

#[derive(Default)]
pub(super) struct Deck {
    pub(super) loaded: bool,
    pub(super) audio: Option<Weak<crate::audio::Decoded>>,
    pub(super) angle: Option<i32>,
    pub(super) cue_angle: Option<i32>,
    pub(super) level: f32,
    pub(super) looping: bool,
    pub(super) slipping: bool,
    pub(super) playing: bool,
    pub(super) original_tempo: bool,
    pub(super) reverse: bool,
    /// The track end warning (`EndWarningIndicator`, #322).
    pub(super) end_warning: bool,
}

impl Deck {
    /// The same values from the audio callback's published sample (#60).
    pub(super) fn from_sample(
        sample: &crate::audio::FeedbackSample,
        audio: Weak<crate::audio::Decoded>,
        ui: DeckSnap,
        rpm45: bool,
    ) -> Self {
        Self {
            loaded: true,
            audio: Some(audio),
            angle: angle(sample.seconds, rpm45),
            cue_angle: if ui.loaded {
                angle(ui.cue_point, rpm45)
            } else {
                None
            },
            level: sample.level,
            looping: sample.looping,
            slipping: sample.slipping,
            playing: sample.playing,
            original_tempo: sample.original_tempo,
            reverse: sample.reverse,
            end_warning: false,
        }
    }

    pub(super) fn read(engine: &crate::audio::PlayState, ui: DeckSnap, rpm45: bool) -> Self {
        let Some(audio) = &engine.audio else {
            return Self::default();
        };
        Self {
            loaded: true,
            audio: Some(std::sync::Arc::downgrade(audio)),
            angle: angle(engine.pos / f64::from(audio.sr.max(1)), rpm45),
            cue_angle: if ui.loaded {
                angle(ui.cue_point, rpm45)
            } else {
                None
            },
            level: engine.peak[0].max(engine.peak[1]),
            looping: engine.loop_range.is_some(),
            slipping: engine.slip && engine.slip_pos.is_some(),
            playing: engine.playing,
            original_tempo: (engine.tempo - 1.0).abs() < 1e-9,
            reverse: engine.dk.reverse,
            end_warning: false,
        }
    }
}

/// The public lists specify NOTE ON/OFF for the load illumination. Pulse the lamp for
/// 150 ms after the engine receives new decoded audio; the steady LOAD button is separate.
/// Keeping a weak allocation identity also detects A → B without an intervening empty deck.
#[derive(Default)]
pub(super) struct LoadPulse {
    initialized: bool,
    audio: Option<Weak<crate::audio::Decoded>>,
    phase: Option<(bool, Instant)>, // true = lit; false = dark gap before a retrigger
}

impl LoadPulse {
    pub(super) fn update(
        &mut self,
        visible: bool,
        audio: Option<&Weak<crate::audio::Decoded>>,
        now: Instant,
    ) -> Option<u16> {
        if !visible || !self.initialized {
            self.initialized = visible;
            self.audio = audio.cloned();
            self.phase = None;
            return Some(0);
        }
        let changed = match (&self.audio, audio) {
            (Some(old), Some(new)) => !old.ptr_eq(new),
            (None, None) => false,
            _ => true,
        };
        if changed {
            self.audio = audio.cloned();
            if audio.is_none() {
                self.phase = None;
                return Some(0);
            }
            if self.phase.is_some_and(|(lit, _)| lit) {
                self.phase = Some((false, now + Duration::from_millis(50)));
                return Some(0);
            }
        } else if self.phase.is_none_or(|(_, deadline)| now < deadline) {
            return None;
        } else if self.phase.is_some_and(|(lit, _)| lit) {
            self.phase = None;
            return Some(0);
        }
        self.phase = Some((true, now + Duration::from_millis(150)));
        Some(127)
    }
}

fn rx3_meter(peak: f32) -> u16 {
    // RX3 E1, CH LEVEL METER. Treat unity pre-fader signal as the display's 0 dB.
    // Compare amplitudes to retain the positive gain headroom of the audio engine.
    static STEPS: std::sync::LazyLock<[(f32, u16); 11]> = std::sync::LazyLock::new(|| {
        [
            (-24, 60),
            (-15, 65),
            (-9, 70),
            (-6, 75),
            (-3, 79),
            (0, 84),
            (3, 89),
            (6, 94),
            (9, 99),
            (12, 104),
            (15, 109),
        ]
        .map(|(db, value)| (10.0_f32.powf(db as f32 / 20.0), value))
    });
    if !peak.is_finite() {
        return 0;
    }
    STEPS
        .iter()
        .rev()
        .find(|(threshold, _)| peak >= *threshold)
        .map_or(0, |&(_, value)| value)
}

fn five_segment_meter(peak: f32) -> u16 {
    // GRV6, FLX4 and FLX6 define five lamp bands without a dB scale. Map the normalized
    // pre-fader peak to a 7-bit level and send the lower edge of the matching band.
    if !peak.is_finite() {
        return 0;
    }
    match (peak.clamp(0.0, 1.0) * 127.0).round() as u8 {
        0x77.. => 0x77,
        0x65.. => 0x65,
        0x57.. => 0x57,
        0x41.. => 0x41,
        0x26.. => 0x26,
        _ => 0,
    }
}

pub(super) fn grv6_fx_beat(unit: &crate::fx::UnitParams) -> u16 {
    // The GRV6 selects and controls slot 1 in multi mode. Its F9 indicator is shared.
    let slot = if unit.single {
        &unit.one
    } else {
        &unit.slots[0]
    };
    let (table, _, percent) = crate::fx::beat_table(slot.kind);
    if slot.time_ms.is_some() || percent || !table.contains(&slot.value) {
        return 0;
    }
    match slot.value {
        0.25 => 0x03,
        0.5 => 0x04,
        0.75 => 0x21,
        1.0 => 0x05,
        2.0 => 0x06,
        4.0 => 0x07,
        8.0 => 0x08,
        16.0 => 0x09,
        32.0 => 0x0a,
        _ => 0,
    }
}

#[cfg(test)]
mod tests;
