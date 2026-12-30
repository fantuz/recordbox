//! A controller's live mapping and the arithmetic around it, after rekordbox 7.2.19
//! (`checks/re-7.2.19/controllers-midi.md`): the lookup table by `status << 8 | data1`, the
//! value rule of every control type, LED values, the priority queue and Blink for output,
//! the MIDI Learn rules, tempo soft takeover and the jog wheel maths. Nothing here touches a
//! MIDI port or the app: `midi.rs` does that.

use crate::midi_csv::{entries, CsvFile, Entry, Kind, Opts, Row};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// The name rekordbox gives a code whose factory function was taken away (it stays switched
/// off, and the code may be given to something else).
pub const NO_FUNCTION: &str = "NoFunction";

/// What a message means once its row's type rule has been applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    /// Button, Pad, JogTouch: pressed / released, with the velocity byte.
    On(bool, u8),
    /// A pad's pressure while it is held (the pad families that report it).
    Velocity(u8),
    /// Absolute position `v` between `lo` and `hi`, with `mid` the value of the centre.
    Abs { v: i32, lo: i32, mid: i32, hi: i32 },
    /// Needle strip after dispatch: one of 401 positions and the physical touch
    /// state when the message arrived, even if the jog is released before the UI runs.
    Needle { step: u16, held: bool },
    /// The byte as sent (RawValue).
    Raw(u8),
    /// Relative steps (Rotary after acceleration, Difference).
    Rel(i32),
    /// Jog counts with the time of the message in milliseconds.
    Jog { delta: i32, t_ms: f64 },
    /// Deck speed in multiples of normal playback, not relative increments.
    JogSpeed { speed: f64, t_ms: f64 },
}

impl Val {
    /// Normalize an absolute MIDI control into the native 14-bit range, with 8192
    /// steps below centre and 8191 above. Native positions pass through exactly.
    pub fn position14(self) -> Option<i32> {
        let Val::Abs { v, lo, mid, hi } = self else {
            return None;
        };
        if hi <= lo {
            return None;
        }
        let v = v.clamp(lo, hi);
        if (lo, mid, hi) == (0, 8192, 16383) {
            return Some(v);
        }
        let scale = |a: i32, b: i32, steps: i64| {
            let span = i64::from(b) - i64::from(a);
            (((i64::from(v) - i64::from(a)) * steps + span / 2) / span) as i32
        };
        Some(if mid <= lo || mid >= hi {
            scale(lo, hi, 16383)
        } else if v <= mid {
            scale(lo, mid, 8192)
        } else {
            8192 + scale(mid, hi, 8191)
        })
    }

    /// The hardware needle strip has 401 positions. Preserve the traced scale factor
    /// through the conversion: a one-step difference can be seconds on a long track.
    pub fn needle_step(self) -> Option<u16> {
        let raw = self.position14().or_else(|| match self {
            Val::Raw(v) => Some((i32::from(v) * 16383 + 63) / 127),
            _ => None,
        })?;
        Some(((raw as f32 * 0.024416) as u16).min(400))
    }

    /// An absolute value as 0..1, the centre at exactly 0.5.
    pub fn unit(&self) -> Option<f32> {
        match *self {
            Val::Abs { v, lo, mid, hi } => {
                if hi <= lo {
                    return Some(0.0);
                }
                let v = v.clamp(lo, hi);
                Some(if mid <= lo || mid >= hi {
                    (v - lo) as f32 / (hi - lo) as f32
                } else if v <= mid {
                    0.5 * (v - lo) as f32 / (mid - lo) as f32
                } else {
                    0.5 + 0.5 * (v - mid) as f32 / (hi - mid) as f32
                })
            }
            Val::Raw(b) => Some(b as f32 / 127.0),
            _ => None,
        }
    }
}

/// A mapped message: which input entry, for which deck, and its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Physical entry index. A mirrored DDJ-RX event uses its bitwise complement
    /// so releasing the peer cannot release a different physical button.
    pub entry: usize,
    /// 0 = no deck, 1..4.
    pub deck: u8,
    pub val: Val,
    /// The row's `Fast` option, or a jog type: handled without waiting for the interface.
    pub fast: bool,
    /// What the app registered for this entry's function (`MidiMap::tag_inputs`).
    pub tag: u32,
}

/// Which family a `Pad` row belongs to, by device (rekordbox's switch types 29 to 33).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadFamily {
    Rz,
    Rx,
    Sz,
    Sx2,
    Sx,
}

/// The pad family of a device name. The comparisons are rekordbox's (`getSwitchType`
/// 0x101ecc400): DDJ-RZ and RZX; DDJ-RX, RR, XP1/XP2, 1000, 800, FLX10, REV5, REV7, XDJ-XZ,
/// AZ, RX2, RX3, OPUS-QUAD, DJM-S9 / S11 / S7, PLX-CRSS12; DDJ-SZ; DDJ-SX2; everything else.
pub fn pad_family(device: &str) -> PadFamily {
    let d = device.to_ascii_uppercase();
    let has = |s: &str| d.contains(s);
    if has("DDJ-RZ") {
        PadFamily::Rz
    } else if has("DDJ-SX2") {
        PadFamily::Sx2
    } else if has("DDJ-SZ") {
        PadFamily::Sz
    } else if [
        "DDJ-RX",
        "DDJ-RR",
        "DDJ-XP",
        "DDJ-1000",
        "DDJ-800",
        "DDJ-FLX10",
        "DDJ-REV5",
        "DDJ-REV7",
        "XDJ-XZ",
        "XDJ-AZ",
        "XDJ-RX2",
        "XDJ-RX3",
        "XDJ-RR",
        "OPUS-QUAD",
        "DJM-S9",
        "DJM-S11",
        "DJM-S7",
        "PLX-CRSS12",
    ]
    .iter()
    .any(|s| has(s))
    {
        PadFamily::Rx
    } else {
        PadFamily::Sx
    }
}

/// The family of a pad row: the one its type names, else the device's.
pub fn pad_type_family(t: crate::midi_csv::PadType, device: PadFamily) -> PadFamily {
    use crate::midi_csv::PadType as T;
    match t {
        T::ByDevice => device,
        T::Rz => PadFamily::Rz,
        T::Rx => PadFamily::Rx,
        T::Sz => PadFamily::Sz,
        T::Sx2 => PadFamily::Sx2,
        T::Sx => PadFamily::Sx,
    }
}

/// The value a pad LED is sent for the value the app asks for (`Midi*Pad::setCharValue`).
pub fn pad_led(family: PadFamily, v: u8) -> u8 {
    // The RX family's remap of the codes 31 to 41 (two of the device's codes are skipped).
    let rx = |v: u8| {
        if (31..=41).contains(&v) {
            v + 1 + (v >= 32) as u8 - (v >= 35) as u8 + (v >= 40) as u8 - (v >= 41) as u8
        } else {
            v
        }
    };
    match family {
        PadFamily::Rz => match v {
            127 => 121,
            57 => 64,
            v => v,
        },
        PadFamily::Rx => rx(v),
        PadFamily::Sz => {
            if v <= 64 {
                v
            } else {
                0
            }
        }
        PadFamily::Sx2 => {
            if v > 64 {
                0
            } else {
                rx(v)
            }
        }
        PadFamily::Sx => {
            if button_lit(v) {
                127
            } else {
                0
            }
        }
    }
}

/// rekordbox's test for "this value lights a button" (`MidiButton::setCharValue`): 127, or 1
/// to 64 except 63.
fn button_lit(v: u8) -> bool {
    v == 127 || ((1..=64).contains(&v) && v != 63)
}

/// The byte a Button row's LED is sent: its `Max` when lit and `Min` when not, where the row
/// gives them ("Button(for Pad)"), else 127 / 0.
pub fn button_led(v: u8, o: &Opts) -> u8 {
    if button_lit(v) {
        if o.max != -1 {
            o.max as u8
        } else {
            127
        }
    } else if o.min != -1 {
        o.min as u8
    } else {
        0
    }
}

/// The jog ring position for an angle of 0..359 degrees (`MidiJogIndicator::setLongValue`):
/// `Min` is the offset and `Max` the number of steps; other angles give 0.
pub fn jog_ring(angle: i32, o: &Opts) -> u8 {
    jog_ring14(angle, o).min(127) as u8
}

pub fn jog_ring14(angle: i32, o: &Opts) -> u16 {
    if !(0..360).contains(&angle) || o.max < 0 {
        return 0;
    }
    (i64::from(o.min.max(0)) + i64::from(o.max) * i64::from(angle) / 360).min(0x3fff) as u16
}

/// Named 14-bit meter and jog outputs use the low-seven-bit CC at base + 0x10.
/// Reject an invalid pair as a unit before either byte enters the output queue.
pub fn named_messages(e: &Entry, value: u16) -> Option<([u8; 3], Option<[u8; 3]>)> {
    named_messages_with_lsb(e, value, 0x10)
}

pub(super) fn named_messages_with_lsb(
    e: &Entry,
    value: u16,
    lsb_offset: u8,
) -> Option<([u8; 3], Option<[u8; 3]>)> {
    let [status, data] = e.code.to_be_bytes();
    if !matches!(status, 0x80..=0xbf | 0xe0..=0xef) || data > 0x7f {
        return None;
    }
    if matches!(e.kind, Kind::IndicatorHiRes | Kind::JogIndicatorHiRes) {
        let low = data.checked_add(lsb_offset).filter(|&cc| cc <= 0x7f)?;
        if status >> 4 != 0xb {
            return None;
        }
        let v = value.min(0x3fff);
        Some((
            [status, data, (v >> 7) as u8],
            Some([status, low, (v & 0x7f) as u8]),
        ))
    } else {
        Some(([status, data, value.min(127) as u8], None))
    }
}

/// Lower bound, upper bound and half span of a Value (7-bit default) or KnobSlider (14-bit
/// default) row, as `MidiData::createInstance` 0x1013204e0 sets them from `Min` / `Max`.
fn bounds(kind: Kind, o: &Opts) -> (i32, i32, f64) {
    let lo = if (o.min as u32) < 0x4000 { o.min } else { 0 };
    let hi = match kind {
        Kind::KnobSlider => {
            if (o.max as u32) >= 0x3FFF {
                0x3FFF
            } else {
                o.max
            }
        }
        _ => {
            if (o.max as u32) < 0x4000 {
                o.max
            } else {
                0x7F
            }
        }
    };
    // (rekordbox works this out in 16 bits and halves towards zero.)
    let span = (hi - lo + 1) as i16;
    (lo, hi, ((span as i32 + (span < 0) as i32) >> 1) as f64)
}

/// `MidiValue` / `MidiKnobSlider::handleInputMidiData`: 0..63 run from the lower bound to the
/// half span, 64 is the half span, 65..127 run on to the upper bound; truncated.
pub fn scale7(b: u8, lo: i32, hi: i32, half: f64) -> i32 {
    let b = b as i32;
    if b <= 63 {
        (lo as f64 + b as f64 * (0.015625 * half)) as i32
    } else {
        let mut v = half + lo as f64;
        if b != 64 {
            v += (b - 64) as f64 * (0.0158730159 * ((hi - lo) as f64 - half));
        }
        v as i32
    }
}

/// A relative encoder's byte as steps (`MidiRotary`, first stage): 1..30 as they are, 98..127
/// as two's complement, 34..63 and 65..94 around 64; other values pass.
pub fn rotary_steps(b: u8) -> i32 {
    let b = b as i32;
    if (1..=30).contains(&b) {
        b
    } else if b >= 98 {
        b - 128
    } else if (34..=63).contains(&b) || (65..=94).contains(&b) {
        b - 64
    } else {
        b
    }
}

/// 0x40 is neutral, 0x3f/0x41 are the first steps, and both endpoints are 4x.
fn centered_jog_speed(value: u8, first_hundredths: u8) -> Option<f64> {
    if value > 127 {
        return None;
    }
    let offset = i32::from(value) - 64;
    if offset == 0 {
        return Some(0.0);
    }
    let endpoint = if offset < 0 { 64.0 } else { 63.0 };
    let first = f64::from(first_hundredths) / 100.0;
    let speed = first + (4.0 - first) * (f64::from(offset.abs()) - 1.0) / (endpoint - 1.0);
    Some(speed.copysign(f64::from(offset)))
}

/// The acceleration rekordbox applies after `rotary_steps`: `base^(n-1)` for n steps forward
/// (0..30), `-base^(-n-1)` backward (-29..0), truncated. `Value=` gives the base x 100
/// (default 2.22); a `Value` of 0 or less switches it off.
pub fn rotary_accel(steps: i32, value_opt: i32) -> i32 {
    let (base, on) = if value_opt == -1 {
        (2.22, true)
    } else {
        (value_opt as f64 * 0.01, value_opt > 0)
    };
    if !on {
        return steps;
    }
    if steps < 0 {
        ((-(base.powi(-steps - 1))) as i32).clamp(-29, 0)
    } else {
        (base.powi(steps - 1) as i32).clamp(0, 30)
    }
}

/// What the table holds for one code.
#[derive(Clone, Debug)]
pub struct Input {
    pub e: Entry,
    /// The other deck's code of a `Dual` row (1 with 3, 2 with 4), when it has one.
    pub peer: Option<u16>,
    pub tag: u32,
    /// Latest coarse byte of a 14-bit control, already shifted into position.
    coarse: Option<u16>,
    /// RotaryAsKnob: the accumulated position.
    acc: i32,
    /// JogRotateAbsPos: the last position.
    last_pos: Option<u8>,
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Empty,
    /// The entry itself (for a 14-bit row: its MSB).
    Whole(u32),
    /// The LSB half of a 14-bit row.
    Lsb(u32),
}

/// The 14-bit platter clock wraps every 6.5536 ms. Use the host's elapsed
/// time to count complete turns of that clock between timestamp packets.
#[derive(Clone, Copy)]
struct JogTimestamp {
    device_ms: f64,
    host_ms: f64,
}

impl JogTimestamp {
    fn next(previous: Option<Self>, ticks: u16, host_ms: f64) -> Self {
        const WRAP_MS: f64 = 16384.0 * 0.0004;
        let mut device_ms = f64::from(ticks) * 0.0004;
        if let Some(last) = previous {
            let wraps = ((last.at(host_ms) - device_ms) / WRAP_MS).round().max(0.0);
            device_ms += wraps * WRAP_MS;
            if device_ms < last.device_ms {
                device_ms += WRAP_MS;
            }
        }
        Self { device_ms, host_ms }
    }

    fn at(self, host_ms: f64) -> f64 {
        self.device_ms + (host_ms - self.host_ms).max(0.0)
    }
}

/// One device's mapping: the factory file with the user's file on top.
pub struct MidiMap {
    pub device: String,
    pub inputs: Vec<Option<Input>>,
    pub outputs: Vec<Entry>,
    table: Vec<Slot>,
    /// `Parameter` rows by name (MidiOutInterval, JogIndicatorInterval ...): their `Value`.
    pub params: HashMap<String, i32>,
    /// Keep the user layer separately: factory parameters are not part of an export.
    user_params: BTreeMap<String, Row>,
    pub family: PadFamily,
    /// JogTimestamp counts waiting for their position message, by deck.
    stamp: [Option<JogTimestamp>; 4],
    /// Rows that were not taken because their code was already in use (factory files).
    pub rejected: usize,
    /// Dual deck (DDJ-RX): the deck each side controls (left 1 or 3, right 2 or 4) and
    /// whether that side's DUAL DECK switch is on.
    ddj_rx: bool,
    pub(super) rx3: bool,
    /// Physical bank layout at load time. MIDI Learn can replace individual switches.
    pub(super) rx3_layout: Option<Rx3Layout>,
    hercules: Option<crate::midi::hercules::Model>,
    mixtrack_pro_fx: bool,
    numark: Option<Box<crate::midi::numark::State>>,
    host: [u8; 2],
    dual_on: [bool; 2],
    mirrored_presses: HashMap<usize, Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Rx3Layout {
    Bundled,
    Native,
}

fn key_of(msg: &[u8]) -> Option<usize> {
    if msg.len() < 3 || msg[0] < 0x80 || msg[0] == 0xF0 {
        return None;
    }
    Some(if msg[0] <= 0xDF {
        (msg[0] as usize) << 8 | msg[1] as usize
    } else {
        msg[0] as usize
    })
}

impl MidiMap {
    pub fn new(device: &str) -> MidiMap {
        let profile = crate::midi_csv::trial_profile(device);
        let rx3 = profile == Some(crate::midi_csv::TrialProfile::Rx3);
        let hercules = crate::midi::hercules::Model::from_profile(profile);
        let mixtrack_pro_fx = profile == Some(crate::midi_csv::TrialProfile::MixtrackProFx);
        let ddj_rx = device
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
            .any(|word| word.eq_ignore_ascii_case("DDJ-RX"));
        MidiMap {
            device: device.to_string(),
            inputs: vec![],
            outputs: vec![],
            table: vec![Slot::Empty; 65536],
            params: HashMap::new(),
            user_params: BTreeMap::new(),
            family: pad_family(device),
            stamp: [None; 4],
            rejected: 0,
            ddj_rx,
            rx3,
            rx3_layout: None,
            hercules,
            mixtrack_pro_fx,
            numark: None,
            host: [1, 2],
            dual_on: [false; 2],
            mirrored_presses: HashMap::new(),
        }
    }

    /// The factory file, when the installed rekordbox has one for the device, then the user's
    /// file on top. `Err` when the user's file is not a mapping of this device.
    pub fn load(device: &str, factory: Option<&[u8]>, user: Option<&[u8]>) -> Result<MidiMap, ()> {
        let mut m = MidiMap::new(device);
        if let Some((base, f)) = factory.and_then(|b| CsvFile::parse(b).ok().map(|f| (b, f))) {
            for r in f.rows() {
                m.add_row(r, false, false);
            }
            m.numark = crate::midi::numark::install(&mut m, base);
            if m.rx3 {
                m.rx3_layout = m.detect_rx3_layout();
            }
        }
        if let Some(b) = user {
            let u = CsvFile::parse(b).map_err(|_| ())?;
            if !crate::midi_csv::device_matches(device, &u.device) {
                return Err(());
            }
            for r in u.rows() {
                m.add_row(r, true, true);
            }
            if m.rx3 {
                // A full user map may change banks. A learned override can erase
                // the last switch identifying the original physical layout.
                m.rx3_layout = m.detect_rx3_layout().or(m.rx3_layout);
            }
        }
        Ok(m)
    }

    fn detect_rx3_layout(&self) -> Option<Rx3Layout> {
        (0..4u16).find_map(|n| {
            let code = 0x9000 + (n << 8);
            let name = |key| self.input_at(code + key).map(|e| e.name.as_str());
            match name(0x24u16) {
                Some("RX3SlipLoopMode") => Some(Rx3Layout::Bundled),
                Some("PadFx1") if name(0x22) == Some("HotCue") => Some(Rx3Layout::Native),
                _ if name(0x22) == Some("RX3HotCueMode")
                    && name(0x26) == Some("RX3GateCueMode") =>
                {
                    Some(Rx3Layout::Bundled)
                }
                _ => None,
            }
        })
    }

    /// Put a row's codes in the tables. `overlay`: a code already there is replaced (the
    /// user's file); otherwise the first row to claim a code keeps it.
    pub fn add_row(&mut self, row: &Row, user: bool, overlay: bool) {
        if row.kind == Kind::Parameter {
            self.params.insert(row.name.clone(), row.opts.value);
            if user {
                self.user_params.insert(row.name.clone(), row.clone());
            }
            return;
        }
        let (ins, outs) = entries(row, user);
        for e in ins {
            if row.kind.output_only() {
                continue;
            }
            let peer = if e.opts.dual && e.deck >= 1 {
                row.input[[0, 3, 4, 1, 2][e.deck as usize]].filter(|c| *c != e.code)
            } else {
                None
            };
            if overlay {
                self.remove_input_code(e.code);
                if e.kind.is_14bit() {
                    self.remove_input_code(e.code.wrapping_add(0x20));
                }
            }
            if !self.add_input(e, peer) {
                self.rejected += 1;
            }
        }
        for e in outs {
            if overlay {
                self.outputs
                    .retain(|o| !(o.code == e.code && o.deck == e.deck));
            }
            self.outputs.push(e);
        }
    }

    /// Register an input entry; false when its code (or, for a 14-bit row, the code + 0x20)
    /// is taken.
    pub fn add_input(&mut self, e: Entry, peer: Option<u16>) -> bool {
        let c = e.code as usize;
        let lsb = (e.code.wrapping_add(0x20)) as usize;
        if self.table[c] != Slot::Empty || (e.kind.is_14bit() && self.table[lsb] != Slot::Empty) {
            return false;
        }
        let i = self.inputs.len() as u32;
        self.table[c] = Slot::Whole(i);
        if e.kind.is_14bit() {
            self.table[lsb] = Slot::Lsb(i);
        }
        let acc = match (e.kind, e.opts.value) {
            (Kind::RotaryAsKnob, v) if v >= 1 => (v.min(0x3FFF) as f64 * 0.5).round() as i32,
            _ => 64,
        };
        self.inputs.push(Some(Input {
            e,
            peer,
            tag: 0,
            coarse: None,
            acc,
            last_pos: None,
        }));
        true
    }

    /// Take the entry at a code out (both halves of a 14-bit pair).
    pub fn remove_input_code(&mut self, code: u16) -> Option<Entry> {
        let i = match self.table[code as usize] {
            Slot::Whole(i) | Slot::Lsb(i) => i,
            Slot::Empty => return None,
        };
        let e = self.inputs[i as usize].take()?.e;
        if let Some(state) = &mut self.numark {
            state.forget(i as usize);
        }
        self.mirrored_presses.remove(&(i as usize));
        self.table[e.code as usize] = Slot::Empty;
        if e.kind.is_14bit() {
            self.table[e.code.wrapping_add(0x20) as usize] = Slot::Empty;
        }
        Some(e)
    }

    /// Physical source that can still deliver this held event's release. A mirrored
    /// DDJ-RX press depends on both its source row and the live mirror record.
    pub(crate) fn release_binding(&self, event: &Event) -> Option<(u16, u8, Kind)> {
        let entry = if event.entry < self.inputs.len() {
            event.entry
        } else {
            let source = !event.entry;
            let press = self.mirrored_presses.get(&source)?;
            if press.tag != event.tag || press.deck != event.deck {
                return None;
            }
            source
        };
        let input = self.inputs.get(entry)?.as_ref()?;
        (input.tag == event.tag || self.numark.as_ref().is_some_and(|state| state.owns(event)))
            .then_some((input.e.code, input.e.deck, input.e.kind))
    }

    /// The entry a code belongs to (for a 14-bit pair: either of its two codes).
    pub fn input_at(&self, code: u16) -> Option<&Entry> {
        match self.table[code as usize] {
            Slot::Whole(i) | Slot::Lsb(i) => self.inputs[i as usize].as_ref().map(|x| &x.e),
            Slot::Empty => None,
        }
    }

    pub fn outputs_at(&self, code: u16) -> Vec<Entry> {
        self.outputs
            .iter()
            .filter(|o| o.code == code)
            .cloned()
            .collect()
    }

    pub fn live_inputs(&self) -> impl Iterator<Item = &Input> {
        self.inputs.iter().flatten()
    }

    /// Let the app mark the entries of the functions it knows (0 = not known).
    pub fn tag_inputs(&mut self, f: impl Fn(&str) -> u32) {
        for i in self.inputs.iter_mut().flatten() {
            i.tag = f(&i.e.name);
        }
    }

    /// `MidiOutInterval` in milliseconds as the output thread uses it: 1 to 16, else 1.
    pub fn out_interval_ms(&self) -> u64 {
        match self.params.get("MidiOutInterval").copied().unwrap_or(1) {
            v @ 1..=16 => v as u64,
            _ => 1,
        }
    }

    /// Look a message up and apply its row's rule. `t_ms`: when it arrived.
    ///
    /// One deliberate difference from rekordbox: a real Note Off (8n) is looked up as the
    /// Note On of the same note with velocity 0, so pads of other makers release.
    pub fn handle(&mut self, msg: &[u8], t_ms: f64) -> Option<Event> {
        let mut m = [
            msg.first().copied()?,
            msg.get(1).copied().unwrap_or(0),
            msg.get(2).copied().unwrap_or(0),
        ];
        if msg.len() < 3 && m[0] <= 0xDF {
            return None;
        }
        if self.numark.is_some() && (m[1] >= 128 || m[2] >= 128) {
            return None;
        }
        if m[0] & 0xF0 == 0x80 {
            m = [0x90 | (m[0] & 0x0F), m[1], 0];
        }
        if m[2] == 0 {
            if let Some(state) = &mut self.numark {
                if let Some(release) = state.release_pad(m[0], m[1]) {
                    return Some(release);
                }
            }
        }
        self.note_host(&m);
        let k = key_of(&m)?;
        let rmx_wheel = self.hercules.is_some_and(|model| model.rmx_wheel(k as u16));
        let (i, lsb) = match self.table[k] {
            Slot::Whole(i) => (i as usize, false),
            Slot::Lsb(i) => (i as usize, true),
            Slot::Empty if rmx_wheel => {
                // The factory chart uses Bx. Our bundled row is stored at the
                // historical B1 address, but an Rmx can send on another channel.
                // Only the stock wheel row can serve as a fallback. Exact
                // custom bindings (including NoFunction) have priority.
                let factory_addr = 0xb100 | (k & 0x7f);
                let Slot::Whole(index) = self.table[factory_addr] else {
                    return None;
                };
                let wheel = &self.inputs[index as usize].as_ref()?.e;
                if wheel.user
                    || !wheel.opts.ro
                    || wheel.kind != Kind::JogRotate
                    || wheel.name != "JogPitchBend"
                {
                    return None;
                }
                (index as usize, false)
            }
            Slot::Empty => return None,
        };
        let family = self.family;
        let inp = self.inputs[i].as_mut()?;
        let (kind, o, deck) = (inp.e.kind, inp.e.opts, inp.e.deck);
        let b = m[2];
        if (self.hercules.is_some() || self.mixtrack_pro_fx) && b >= 128 {
            return None;
        }
        let signed_steps = || {
            if !inp.e.user {
                if let Some(steps) = self
                    .numark
                    .as_ref()
                    .and_then(|state| state.relative(inp.e.code, b))
                {
                    return Some(steps);
                }
            }
            if self.mixtrack_pro_fx {
                let last_positive = match inp.e.code {
                    0xb006 | 0xb106 => 63, // Jog wheel
                    0xbf00 => 64,          // Browse encoder
                    _ => return None,
                };
                let steps = i32::from(b);
                return Some(if b <= last_positive {
                    steps
                } else {
                    steps - 128
                });
            }
            self.hercules
                .and_then(|model| model.relative(inp.e.code, b))
        };
        let val = match kind {
            Kind::Button => {
                if b >= 0x80 {
                    return None;
                }
                Val::On(b != 0, b)
            }
            Kind::Pad(pt) => match pad_type_family(pt, family) {
                // These families report pressure: 127 is the press, 0 the release.
                PadFamily::Rz | PadFamily::Rx => match b {
                    127 => Val::On(true, 127),
                    0 => Val::On(false, 0),
                    v => Val::Velocity(v),
                },
                _ => {
                    if b >= 0x80 {
                        return None;
                    }
                    Val::On(b != 0, b)
                }
            },
            Kind::JogTouch => {
                if b >= 128 {
                    return None;
                }
                Val::On(if o.jog_touch_any { b != 0 } else { b == 127 }, b)
            }
            Kind::KnobSlider | Kind::Value => {
                let (lo, hi, half) = bounds(kind, &o);
                let b = self
                    .hercules
                    .map_or(b, |model| model.absolute(inp.e.code, b));
                let b = if o.invert { 127u8.checked_sub(b)? } else { b };
                Val::Abs {
                    v: scale7(b, lo, hi, half),
                    lo,
                    mid: lo + half as i32,
                    hi,
                }
            }
            Kind::RawValue => Val::Raw(b),
            Kind::KnobSliderHiRes | Kind::Slider | Kind::Knob => {
                // Both halves are MIDI data bytes. A malformed MSB must not
                // poison the position used by later, valid fine-only updates.
                if b >= 0x80 {
                    return None;
                }
                if !lsb {
                    // The MSB alone is kept and not passed on.
                    inp.coarse = Some((b as u16) << 7);
                    return None;
                }
                // A fine adjustment can arrive without repeating the coarse byte.
                let inverted_tempo = self.mixtrack_pro_fx && matches!(inp.e.code, 0xb009 | 0xb109);
                // A new connection or mapping has no coarse position yet. Never turn
                // an orphan LSB into a jump to the bottom of a fader.
                let coarse = inp.coarse?;
                let raw = i32::from(coarse | u16::from(b));
                let v = if inverted_tempo { 16383 - raw } else { raw };
                Val::Abs {
                    v,
                    lo: 0,
                    mid: 8192,
                    hi: 16383,
                }
            }
            Kind::JogRotate if o.jog_speed != 0 => Val::JogSpeed {
                speed: centered_jog_speed(b, o.jog_speed)?,
                t_ms,
            },
            Kind::Difference | Kind::JogRotate => {
                if b >= 128 {
                    return None;
                }
                let delta = if rmx_wheel {
                    // Known physical wheel, even if an older user row was
                    // labelled "40h centre" on a different MIDI channel.
                    signed_steps()?
                } else if o.jog_signed_split != 0 {
                    i32::from(b) - if b >= o.jog_signed_split { 128 } else { 0 }
                } else if o.jog_signed {
                    i32::from(b & 0x3f) - i32::from(b & 0x40)
                } else {
                    signed_steps().unwrap_or(i32::from(b) - 64)
                };
                Val::Jog { delta, t_ms }
            }
            Kind::Rotary => Val::Rel(rotary_accel(
                signed_steps().unwrap_or_else(|| rotary_steps(b)),
                o.value,
            )),
            Kind::RotaryAsKnob => {
                let limit = if o.value >= 1 {
                    o.value.min(0x3FFF)
                } else {
                    127
                };
                let d = if b == 0 {
                    0
                } else if b <= 63 {
                    b as i32
                } else {
                    b as i32 - 128
                };
                inp.acc = (inp.acc + d).clamp(0, limit);
                Val::Abs {
                    v: (inp.acc as f64 * 16383.0 / limit as f64) as i32,
                    lo: 0,
                    mid: 8192,
                    hi: 16383,
                }
            }
            Kind::JogTimestamp => {
                // A 14-bit count (0.0004 ms each) kept for the deck's next position message.
                let clock = self.stamp.get_mut((m[0] & 0x0F) as usize)?;
                let ticks = u16::from(m[1]) | (u16::from(m[2]) << 7);
                *clock = Some(JogTimestamp::next(*clock, ticks, t_ms));
                return None;
            }
            Kind::JogRotateAbsPos => {
                // The platter position, 0..127 around: the shortest way from the last one.
                let prev = inp.last_pos.replace(b);
                let Some(p) = prev else { return None };
                let mut d = b as i32 - p as i32;
                if d > 64 {
                    d -= 128;
                } else if d < -64 {
                    d += 128;
                }
                let clock = self.stamp[(deck as usize).saturating_sub(1)];
                Val::Jog {
                    delta: d,
                    t_ms: clock.map_or(t_ms, |stamp| stamp.at(t_ms)),
                }
            }
            Kind::Toggle
            | Kind::Indicator
            | Kind::IndicatorHiRes
            | Kind::JogIndicator
            | Kind::JogIndicatorHiRes
            | Kind::Parameter => return None,
        };
        let fast = o.fast
            || matches!(
                kind,
                Kind::JogRotate | Kind::JogRotateAbsPos | Kind::JogTouch | Kind::Difference
            );
        let event = Event {
            entry: i,
            deck,
            val,
            fast,
            tag: inp.tag,
        };
        if let Some(state) = &mut self.numark {
            return state.route(&inp.e, event);
        }
        Some(event)
    }

    /// Dual deck (`DeviceMidi::midiInDataForThread` 0x1021bbe7c with `getMidiInputDataDual`
    /// and `getLeft/RightHostDeck`): a `Dual` row's message from the deck its side controls
    /// also goes to its peer deck (1 with 3, 2 with 4) while that side's DUAL DECK switch is
    /// on. Only the maps that keep host decks do this; of those the DDJ-RX was traced
    /// (`MidiMapDDJRX::getMidiInputData` 0x101f0a89c): its deck buttons (note 0x3C on channels
    /// 1-4) choose the side's deck, notes 0x7C / 0x7D on channel 7 switch DUAL DECK left /
    /// right. Mirror the decoded value so split 14-bit controls and Note Off retain
    /// their meaning. Deliver releases to the deck that received the mirrored press.
    pub fn dual_event(&mut self, ev: &Event) -> Option<Event> {
        if !self.ddj_rx {
            return None;
        }
        if matches!(ev.val, Val::On(false, _)) {
            return self.mirrored_presses.remove(&ev.entry).map(|press| Event {
                val: ev.val,
                ..press
            });
        }
        if let Some(press) = self.mirrored_presses.get(&ev.entry) {
            return Some(Event {
                val: ev.val,
                ..*press
            });
        }
        let inp = self.inputs.get(ev.entry)?.as_ref()?;
        if !inp.e.opts.dual || inp.e.deck == 0 {
            return None;
        }
        let side = if inp.e.deck % 2 == 1 { 0 } else { 1 };
        if !self.dual_on[side] || self.host[side] != inp.e.deck {
            return None;
        }
        let Slot::Whole(index) = self.table[inp.peer? as usize] else {
            return None;
        };
        let peer = self.inputs[index as usize].as_ref()?;
        if peer.e.kind != inp.e.kind
            || peer.e.name != inp.e.name
            || peer.e.deck != ((ev.deck - 1) ^ 2) + 1
        {
            return None;
        }
        let mirrored = Event {
            entry: !ev.entry,
            deck: peer.e.deck,
            tag: peer.tag,
            ..*ev
        };
        if matches!(ev.val, Val::On(true, _)) {
            self.mirrored_presses.insert(ev.entry, mirrored);
        }
        Some(mirrored)
    }

    /// Clear input state that cannot be carried across a routing boundary.
    pub fn reset_transient_input(&mut self) {
        if let Some(state) = &mut self.numark {
            state.reset();
        }
        self.mirrored_presses.clear();
        self.dual_on = [false; 2];
        for input in self.inputs.iter_mut().flatten() {
            input.coarse = None;
        }
    }

    /// The DDJ-RX's deck and DUAL DECK switches, seen before the lookup.
    fn note_host(&mut self, m: &[u8; 3]) {
        if !self.ddj_rx || m[0] & 0xf0 != 0x90 {
            return;
        }
        let ch = m[0] & 0x0F;
        if m[1] == 0x3C && ch < 4 && m[2] != 0 {
            // (Choosing a deck switches that side's DUAL DECK off.)
            self.host[(ch % 2) as usize] = ch + 1;
            self.dual_on[(ch % 2) as usize] = false;
        }
        if ch == 6 && (m[1] == 0x7C || m[1] == 0x7D) {
            self.dual_on[(m[1] - 0x7C) as usize] = m[2] != 0;
        }
    }

    /// The message that sets an output entry's LED to `v` (0 = off, 127 = on, or a pad's
    /// colour value): status, data1, the value after the row's rule.
    pub fn led_message(&self, e: &Entry, v: u8) -> [u8; 3] {
        let val = match e.kind {
            Kind::Pad(pt) => self
                .hercules
                .and_then(|model| model.pad_lamp(e.code, v, button_lit(v)))
                .unwrap_or_else(|| pad_led(pad_type_family(pt, self.family), v)),
            Kind::Button => button_led(v, &e.opts),
            _ => v,
        };
        let [status, key] = e.code.to_be_bytes();
        // RX3 E1 reserves 127 for input presses. Older user maps omit the mode
        // lamp's Max and request plain On for several banks of coloured pads.
        let colour = if self.rx3 && val == 127 {
            match (status, key) {
                (0x90..=0x93, 0x22..=0x29) => Some((key - 0x22) as usize),
                (0x95..=0x98, _) => Some((key / 16) as usize),
                _ => None,
            }
        } else {
            None
        };
        let val = colour
            .and_then(|bank| [23, 36, 47, 15, 23, 36, 49, 15].get(bank).copied())
            .unwrap_or(val);
        [status, key, val & 0x7F]
    }

    // ------------------------------------------------------------------ MIDI Learn rules

    /// MIDI IN of a row changed from `old` to `new` (`modifyMidiData`, column 4).
    /// `learnable`: the name is one of the Learn window's commands.
    pub fn change_input(
        &mut self,
        row: &LearnEntry,
        old: Option<u16>,
        new: Option<u16>,
        learnable: &dyn Fn(&str) -> bool,
    ) -> Result<(), Reject> {
        if row.kind.output_only() {
            return Err(Reject::Revert);
        }
        if let Some(c) = new {
            let [status, data] = c.to_be_bytes();
            if (row.kind == Kind::JogRotate && !valid_jog_code(status, data, false))
                || (row.kind == Kind::JogTouch && !valid_jog_code(status, data, true))
            {
                return Err(Reject::Revert);
            }
            for o in self.outputs_at(c) {
                if o.opts.ro || (o.name != NO_FUNCTION && !learnable(&o.name)) {
                    return Err(Reject::Taken(o));
                }
            }
            let codes: Vec<u16> = if row.kind.is_14bit() {
                vec![c, c.wrapping_add(0x20)]
            } else {
                vec![c]
            };
            for cc in codes {
                if let Some(i) = self.input_at(cc) {
                    if i.name.starts_with("Shift") {
                        return Err(Reject::Revert);
                    }
                    if i.name != NO_FUNCTION {
                        return Err(Reject::Taken(i.clone()));
                    }
                }
            }
        }
        // The old code is not freed: it stays, named NoFunction, so that the factory action
        // of that control stays switched off.
        if let Some(o) = old {
            if let Some(mut e) = self.remove_input_code(o) {
                e.name = NO_FUNCTION.to_string();
                e.user = true;
                self.add_input(e, None);
            }
        }
        if let Some(c) = new {
            self.remove_input_code(c);
            if row.kind.is_14bit() {
                self.remove_input_code(c.wrapping_add(0x20));
            }
            let e = row.entry(c, &self.device);
            self.add_input(e, None);
        }
        Ok(())
    }

    /// MIDI OUT of a row changed (`modifyMidiData`, column 7): only for types that can light.
    pub fn change_output(
        &mut self,
        row: &LearnEntry,
        old: Option<u16>,
        new: Option<u16>,
        learnable: &dyn Fn(&str) -> bool,
    ) -> Result<(), Reject> {
        if !row.kind.can_light() {
            return Err(Reject::Revert);
        }
        if let Some(c) = new {
            if let Some(i) = self.input_at(c) {
                if i.name.starts_with("Shift") {
                    return Err(Reject::Revert);
                }
                if i.opts.ro || (i.name != NO_FUNCTION && !learnable(&i.name)) {
                    return Err(Reject::Taken(i.clone()));
                }
            }
            for o in self.outputs_at(c) {
                if o.name.starts_with("Shift") {
                    return Err(Reject::Revert);
                }
                if o.name != NO_FUNCTION {
                    return Err(Reject::Taken(o));
                }
            }
        }
        if let Some(o) = old {
            for e in self.outputs.iter_mut().filter(|e| e.code == o) {
                e.name = NO_FUNCTION.to_string();
                e.user = true;
            }
        }
        if let Some(c) = new {
            self.outputs.retain(|o| o.code != c);
            self.outputs.push(row.entry(c, &self.device));
        }
        Ok(())
    }

    /// Deck, Type or Comment of a row changed: its entries are rewritten in place.
    pub fn rewrite(&mut self, row: &LearnEntry, input: Option<u16>, output: Option<u16>) {
        if let Some(c) = input {
            if let Some(old) = self.remove_input_code(c) {
                let mut e = row.entry(c, &self.device);
                e.opts = Opts {
                    min: row.min,
                    max: row.max,
                    ..old.opts
                };
                let keep = old.clone();
                e.function = keep.function.clone();
                if !self.add_input(e, None) {
                    // (A 14-bit type whose second code is taken: the entry stays as it was.)
                    self.add_input(keep, None);
                }
            }
        }
        if let Some(c) = output {
            for e in self.outputs.iter_mut().filter(|e| e.code == c) {
                e.deck = row.deck;
                e.kind = row.kind;
                e.comment = row.comment.clone();
                e.opts.min = row.min;
                e.opts.max = row.max;
                e.user = true;
            }
        }
    }

    /// DELETE: the row's codes stay as NoFunction entries of the user.
    pub fn delete(&mut self, input: Option<u16>, output: Option<u16>) {
        if let Some(c) = input {
            if let Some(mut e) = self.remove_input_code(c) {
                e.name = NO_FUNCTION.to_string();
                e.user = true;
                self.add_input(e, None);
            }
        }
        if let Some(c) = output {
            for e in self.outputs.iter_mut().filter(|e| e.code == c) {
                e.name = NO_FUNCTION.to_string();
                e.user = true;
            }
        }
    }

    /// The user's part of the mapping as rekordbox saves it.
    pub fn save_text(&self) -> String {
        let ins: Vec<Entry> = self.live_inputs().map(|i| i.e.clone()).collect();
        let mut csv = crate::midi_csv::save_delta(&self.device, &ins, &self.outputs);
        for row in self.user_params.values() {
            csv.push_str(&row.line());
            csv.push_str("\r\n");
        }
        csv
    }
}

/// A row of the Learn window as the map needs it.
#[derive(Clone, Debug, PartialEq)]
pub struct LearnEntry {
    pub name: String,
    pub deck: u8,
    pub kind: Kind,
    /// "Button(for Pad)" keeps LED values here; -1 otherwise.
    pub min: i32,
    pub max: i32,
    pub comment: String,
}

impl LearnEntry {
    /// The entry a learned code gets: rekordbox's default options for the function
    /// (`setOption`), and Rotary rows of an XDJ-RX get `Value=130`.
    pub fn entry(&self, code: u16, device: &str) -> Entry {
        let mut opts = learn_opts(&self.name);
        if self.kind == Kind::Button && (self.min != -1 || self.max != -1) {
            opts.min = self.min;
            opts.max = self.max;
        }
        if self.kind == Kind::Rotary && device.contains("PIONEER XDJ-RX") {
            opts.value = 130;
        }
        Entry {
            name: self.name.clone(),
            function: self.name.clone(),
            kind: self.kind,
            deck: self.deck,
            code,
            opts,
            comment: self.comment.clone(),
            user: true,
        }
    }
}

/// Why a Learn edit was put back.
#[derive(Clone, Debug, PartialEq)]
pub enum Reject {
    /// Nothing to say (an Indicator row's MIDI IN, a type that cannot light, a Shift code).
    Revert,
    /// The code belongs to this entry.
    Taken(Entry),
}

/// rekordbox's options for a learned row (`MidiLearnComponent::setOption` 0x10165cbb4).
pub fn learn_opts(name: &str) -> Opts {
    let mut o = Opts::default();
    const FAST: [&str; 33] = [
        "TempoSlider",
        "CrossFader",
        "Gain",
        "EQHigh",
        "EQMid",
        "EQLow",
        "CFXParameterCH1",
        "CFXParameterCH2",
        "CFXParameterCH3",
        "CFXParameterCH4",
        "CFXParameterSampler",
        "CFXParameterMaster",
        "HotCue",
        "BeatJump",
        "PadFx1",
        "PadFx2",
        "Slicer",
        "SlicerLoop",
        "Sampler",
        "VelocitySampler",
        "SequenceCall",
        "ActiveCensor",
        "BeatLoop",
        "KeyShift",
        "Keyboard",
        "SlipReverse",
        "4BeatLoop",
        "LoopIn",
        "LoopOut",
        "ReloopExit",
        "LoopHalf",
        "LoopDouble",
        "4BeatLoopLongPress",
    ];
    match name {
        "PlayPause" => {
            o.fast = true;
            o.blink = 1000;
            o.priority = 50;
        }
        "Cue" => {
            o.fast = true;
            o.blink = 500;
            o.priority = 50;
        }
        "JumpToTrackStart" => o.priority = 50,
        "NeedleSearch" => o.max = 16383,
        "LearnJogSigned" | "LearnJogSeekSigned" => o.jog_signed = true,
        "LearnJogTouch" => o.jog_touch_any = true,
        "Sync" => o.blink = 600,
        "Reverse" | "SequencerRec" => o.blink = 500,
        "ReTrigger" | "LoopHalfDouble" => o.fast = true,
        n if FAST.contains(&n) => o.fast = true,
        n if is_pad_name(n) => o.fast = true,
        _ => {}
    }
    o
}

/// `PAD1_...` to `PAD16_...`.
pub fn is_pad_name(n: &str) -> bool {
    n.strip_prefix("PAD")
        .and_then(|r| r.split_once('_'))
        .map(|(d, _)| {
            d.parse::<u8>()
                .map(|v| (1..=16).contains(&v))
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

fn valid_jog_code(status: u8, data: u8, touch: bool) -> bool {
    data < 128 && ((status & 0xf0) == 0xb0 || touch && (status & 0xf0) == 0x90)
}

/// Learn only non-neutral CC motion or a positive touch (note or CC).
/// The selected encoding is explicit; never guess it from one message.
pub fn learn_jog_code(name: &str, [status, data, value]: [u8; 3]) -> Option<u16> {
    let touch = name == "LearnJogTouch";
    let neutral = match name {
        "LearnJogSigned" | "LearnJogSeekSigned" | "LearnJogTouch" => 0,
        "LearnJogCentered" | "LearnJogSeekCentered" => 0x40,
        _ => return None,
    };
    (valid_jog_code(status, data, touch) && value < 128 && value != neutral)
        .then(|| u16::from_be_bytes([status, data]))
}

/// For a hardware-identified original Rmx wheel the protocol is known,
/// including when a user previously tried the generic centred rotation row.
pub(crate) fn learn_jog_code_for_port(port: &str, name: &str, msg: [u8; 3]) -> Option<u16> {
    use crate::midi::hercules::Model;
    let code = u16::from_be_bytes([msg[0], msg[1]]);
    let rmx = matches!(
        name,
        "LearnJogCentered" | "LearnJogSigned" | "LearnJogSeekCentered" | "LearnJogSeekSigned"
    ) && Model::from_profile(crate::midi_csv::trial_profile(port))
        .is_some_and(|m| m.rmx_wheel(code));
    learn_jog_code(if rmx { "LearnJogSigned" } else { name }, msg)
}

/// What MIDI Learn does with the messages it is shown (`eventPropertyChangedDelegate`
/// 0x10165af78): the second half of a 14-bit pair and the release of the button just learned
/// are passed over; anything else gives the code to write into the selected row.
#[derive(Default)]
pub struct LearnFilter {
    prev: [u8; 3],
}

impl LearnFilter {
    pub fn reset(&mut self) {
        self.prev = [0; 3];
    }
    pub fn feed(&mut self, msg: &[u8]) -> Option<u16> {
        let &[status @ (0x80..=0xBF | 0xE0..=0xEF), data @ 0..=127, value @ 0..=127] = msg else {
            return None;
        };
        let prev = self.prev;
        let same_channel = status & 0x0F == prev[0] & 0x0F;
        let lsb =
            status & 0xF0 == 0xB0 && status == prev[0] && prev[1] < 32 && prev[1] + 32 == data;
        let release = same_channel
            && prev[0] & 0xF0 == 0x90
            && prev[2] != 0
            && prev[1] == data
            && (status & 0xF0 == 0x80 || (status & 0xF0 == 0x90 && value == 0));
        self.prev = [msg[0], msg[1], msg[2]];
        if lsb || release {
            None
        } else {
            Some((msg[0] as u16) << 8 | msg[1] as u16)
        }
    }
}

// ---------------------------------------------------------------------- output

/// The output queue of a port (`MidiOutputHelper::sendPriorityMessage`): a new message
/// replaces a queued one for the same status and data1, and higher priorities go first,
/// messages of one priority in the order they came.
#[derive(Default)]
pub struct OutQueue {
    items: VecDeque<(i32, [u8; 3])>,
}

impl OutQueue {
    pub fn push(&mut self, msg: [u8; 3], priority: i32) {
        self.items
            .retain(|(_, m)| !(m[0] == msg[0] && m[1] == msg[1]));
        let at = self
            .items
            .iter()
            .position(|(p, _)| *p < priority)
            .unwrap_or(self.items.len());
        self.items.insert(at, (priority, msg));
    }
    pub fn pop(&mut self) -> Option<[u8; 3]> {
        self.items.pop_front().map(|x| x.1)
    }
    pub fn pop_if_address(&mut self, status: u8, data: u8) -> Option<[u8; 3]> {
        self.items
            .front()
            .is_some_and(|(_, msg)| msg[0] == status && msg[1] == data)
            .then(|| self.pop())
            .flatten()
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// Blinking LEDs (`BlinkManager`): a 50 ms tick; a cycle of `ms` is that many ticks / 50,
/// lit for its first half. An entry without a `Blink=` value cycles in 500 ms.
#[derive(Default)]
pub struct Blinker {
    /// (code, cycle in ticks, tick within the cycle).
    items: Vec<(u16, u32, u32)>,
}

impl Blinker {
    /// Start (or keep) blinking a code. Returns true when it was not blinking before.
    pub fn start(&mut self, code: u16, blink_opt: i32, op_ms: i32) -> bool {
        let ms = if op_ms > 0 {
            op_ms
        } else if blink_opt != 0 {
            blink_opt
        } else {
            500
        };
        let ticks = (ms / 50).max(2) as u32;
        match self.items.iter_mut().find(|i| i.0 == code) {
            Some(i) => {
                i.1 = ticks;
                false
            }
            None => {
                self.items.push((code, ticks, 0));
                true
            }
        }
    }
    pub fn stop(&mut self, code: u16) -> bool {
        let n = self.items.len();
        self.items.retain(|i| i.0 != code);
        n != self.items.len()
    }
    pub fn is_blinking(&self, code: u16) -> bool {
        self.items.iter().any(|i| i.0 == code)
    }
    /// One 50 ms tick: the codes whose light changes, with on / off.
    pub fn tick(&mut self) -> Vec<(u16, bool)> {
        let mut out = vec![];
        for (code, cycle, t) in self.items.iter_mut() {
            let half = (*cycle / 2).max(1);
            if *t == 0 {
                out.push((*code, true));
            } else if *t == half {
                out.push((*code, false));
            }
            *t = (*t + 1) % (*cycle).max(2);
        }
        out
    }
}

// ---------------------------------------------------------------------- soft takeover

/// The tempo slider's position as a tempo change in percent: the upper half of the 14-bit
/// travel is the range over 8191 steps, the lower half over 8192 (`UiPlayer::deviceTempo`).
pub fn tempo_slider_percent(raw14: i32, range_pct: f64) -> f64 {
    let off = raw14.clamp(0, 16383) - 8192;
    if off > 0 {
        off as f64 * range_pct / 8191.0
    } else {
        off as f64 * range_pct / 8192.0
    }
}

/// Tempo slider soft takeover (`UiPlayer::deviceUpdateTakeOverStatus` 0x102030ca8). States:
/// 0 armed, 1 slider below the deck's tempo, 2 the same while the deck follows a sync master,
/// 3 slider above, 4 the same while following, 5 matched (the slider sets the tempo).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TempoTakeover {
    pub state: u8,
    /// Where the hardware slider stands (percent), for the on-screen ghost marker.
    pub slider: Option<f64>,
    /// Position on the physical fader, independent of the deck's current range.
    pub raw: Option<i32>,
    notice: bool,
}

impl TempoTakeover {
    /// Armed again: on sync changes, when the deck is switched, when the tempo was changed
    /// on screen.
    pub fn arm(&mut self) {
        self.state = 0;
        self.notice = false;
    }

    /// Judge the last physical position immediately when software changes the target.
    /// This updates the arrows and ghost marker without applying a tempo change.
    pub fn rearm(&mut self, deck: f64, loaded: bool, follower: bool, range_pct: f64) {
        self.arm();
        if let Some(raw) = self.raw {
            self.position(raw, deck, loaded, follower, range_pct);
        }
    }

    pub fn position(
        &mut self,
        raw: i32,
        deck: f64,
        loaded: bool,
        follower: bool,
        range_pct: f64,
    ) -> Option<f64> {
        self.raw = Some(raw);
        self.feed(tempo_slider_percent(raw, range_pct), deck, loaded, follower)
    }

    pub fn take_notice(&mut self) -> bool {
        std::mem::take(&mut self.notice)
    }

    /// The slider moved to `slider` percent while the deck is at `deck` percent. Returns the
    /// tempo to set, when the slider has the deck.
    pub fn feed(&mut self, slider: f64, deck: f64, loaded: bool, follower: bool) -> Option<f64> {
        const NEAR: f64 = 0.1;
        self.slider = Some(slider);
        if self.state == 0 {
            if !loaded {
                // Nothing to pick up: the slider sets the tempo of the empty deck.
                return Some(slider);
            }
            self.state = if (slider - deck).abs() <= NEAR {
                5
            } else if slider < deck {
                if follower {
                    2
                } else {
                    1
                }
            } else if follower {
                4
            } else {
                3
            };
            self.notice = matches!(self.state, 1 | 3);
        }
        match self.state {
            1 | 2 if !follower && slider >= deck - NEAR => self.state = 5,
            3 | 4 if !follower && slider <= deck + NEAR => self.state = 5,
            1 | 2 => self.state = if follower { 2 } else { 1 },
            3 | 4 => self.state = if follower { 4 } else { 3 },
            _ => {}
        }
        if self.state == 5 || follower {
            self.notice = false;
        }
        (self.state == 5 && !follower).then_some(slider)
    }

    /// The direction LEDs: (TempoDown, TempoUp) - which way to move the slider.
    pub fn leds(&self) -> (bool, bool) {
        (self.state == 3, self.state == 1)
    }
}

/// Pick-up of an on-screen knob or fader (`CustomSlider::setTakeOverStatus` 0x1015efbbc):
/// once started, the hardware has the control again when it comes within 2 % of the range of
/// the software value, or crosses it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pickup {
    pub waiting: bool,
    last: Option<f32>,
}

impl Pickup {
    pub fn start(&mut self) {
        self.waiting = true;
        self.last = None;
    }
    /// The hardware is at `hw` (0..1), the software at `sw`: does the hardware set the value?
    pub fn feed(&mut self, hw: f32, sw: f32) -> bool {
        if self.waiting {
            let crossed = self
                .last
                .map(|l| (l - sw) * (hw - sw) <= 0.0)
                .unwrap_or(false);
            if (hw - sw).abs() < 0.02 || crossed {
                self.waiting = false;
            }
        }
        self.last = Some(hw);
        !self.waiting
    }
}

// ---------------------------------------------------------------------- jog wheel

/// Jog counts per platter rotation by device, from rekordbox's map constructors (the devices
/// whose constant was read; others use the processor's default of 2048).
pub fn jog_counts(device: &str) -> f64 {
    // Original Inpulse 200, calibrated by Hercules Technical Support's Mixxx
    // mapping. Instinct P8 publishes velocity bytes but no counts per revolution.
    match crate::midi_csv::trial_profile(device) {
        // Original Rmx, default wheel sensitivity, from the Mixxx MIDI scratch calibration.
        Some(crate::midi_csv::TrialProfile::ConsoleRmx) => return 128.0,
        Some(crate::midi_csv::TrialProfile::Inpulse200) => return 248.0,
        // Start with Mixxx's scratch calibration until the physical platter is measured.
        Some(crate::midi_csv::TrialProfile::MixtrackProFx) => return 1024.0,
        // The pinned Mixxx MC7000 mapping uses 894 ticks per physical revolution.
        Some(profile) if profile.model() == "MC7000" => return 894.0,
        _ => {}
    }
    let d = device.to_ascii_uppercase();
    let has = |names: &[&str]| names.iter().any(|n| d.contains(n));
    // Initial calibrations from the attributed Mixxx profiles; see the controller library.
    if has(&["MC4000"]) {
        605.0
    } else if has(&["DJCONTROL INPULSE 500"]) {
        720.0
    } else if has(&["DJCONTROL STARLIGHT"]) {
        248.0
    } else if has(&["MIXTRACK PLATINUM FX"]) {
        1024.0
    } else if has(&["DJ-505"]) {
        512.0
    } else if has(&["DDJ-200", "DDJ-FLX2", "DDJ-WEGO3", "DDJ-WEGO4"]) {
        420.0
    } else if has(&["DDJ-WEGO"]) {
        450.0
    } else if has(&["XDJ-R1"]) {
        594.0
    } else if has(&[
        "DDJ-400",
        "DDJ-FLX4",
        "DDJ-SB",
        "DDJ-SR",
        "OMNIS-DUO",
        "XDJ-AN",
    ]) {
        720.0
    } else if has(&["XDJ-AERO"]) {
        1200.0
    } else if has(&["DDJ-ERGO"]) {
        2300.0
    } else if has(&["DDJ-SZ"]) {
        3240.0
    } else if has(&["DDJ-FLX6", "DDJ-GRV6", "XDJ-RX3", "XDJ-XZ"]) {
        6480.0
    } else if has(&["DDJ-REV7"]) {
        10080.0
    } else if has(&["XDJ-RX", "XDJ-RR"]) {
        13920.0
    } else {
        2048.0
    }
}

/// What the jog wheel asks of the deck.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JogOut {
    Nothing,
    /// Pitch bend as a fraction of the tempo (0.03 = +3 %); 0.0 ends it.
    Bend(f64),
    /// The platter has the record: play at this speed (1.0 = normal, negative = backwards).
    Scratch(f64),
    /// The platter let go and stands or runs slower than the record: back to normal play.
    Release,
    /// The platter let go while spinning: the record runs on at this speed (back spin).
    Spin(f64),
}

/// One deck's jog wheel (`DjController::ScratchProcessor`, ctor 0x101b4e828).
#[derive(Clone, Debug)]
pub struct Jog {
    pub cpr: f64,
    pub bend_ratio: f64,
    pub rpm: f64,
    pub vinyl: bool,
    pub spin_over: u32,
    /// 0 idle, 1 scratch, 4 bend.
    pub state: u8,
    touched: bool,
    last_t: Option<f64>,
    last_speed: f64,
    speed_bend: bool,
    slow_releases: u32,
    /// Counts of the last 60 ms (time, delta), for the bend.
    window: VecDeque<(f64, i32)>,
    /// Movement above the speed cap of +-8 carried to the next message, as track
    /// milliseconds (rekordbox carries the excess speed; this keeps the distance it stands for).
    carry: f64,
    /// The message time up to which the last scratch speed stands for the platter's movement
    /// (its time plus its interval): after it, with nothing new, the record stands.
    until: f64,
    /// The interval of the last message, which a message with the same timestamp shares.
    last_dt: f64,
    /// Counts and carried movement of the messages sharing the last timestamp (#61).
    tie_counts: i32,
    tie_carry: f64,
}

/// JogSearch (`DjController::ScanProcessor::processValueSearch` 0x101b5d174): every 200 ms at
/// most, the track jumps by a fixed step chosen by how fast the wheel turns (the scan speeds
/// x5, x10, x20, x60, x120 of `rbxfrm::DjPlayerDef`: 666, 1333, 2666, 12000, 24000 ms).
#[derive(Clone, Debug, Default)]
pub struct Scan {
    last_t: Option<f64>,
    last_skip: Option<f64>,
}

impl Scan {
    /// Counts at `t_ms`, with `k` the counts-to-speed factor of the deck's jog: the jump to
    /// make now (seconds, signed), if any.
    pub fn value(&mut self, delta: i32, t_ms: f64, k: f64) -> Option<f64> {
        let dt = match self.last_t {
            Some(l) if t_ms > l => (t_ms - l).min(56.0),
            Some(_) => 1.0,
            None => 56.0,
        };
        self.last_t = Some(t_ms);
        if delta == 0 {
            return None;
        }
        if self
            .last_skip
            .is_some_and(|last| t_ms >= last && t_ms - last < 200.0)
        {
            return None;
        }
        self.last_skip = Some(t_ms);
        let speed = (k * delta as f64 / dt).abs();
        let ms = if speed < 0.5 {
            666.0
        } else if speed < 1.0 {
            1333.0
        } else if speed < 2.0 {
            2666.0
        } else if speed < 3.5 {
            12000.0
        } else {
            24000.0
        };
        Some(ms / 1000.0 * delta.signum() as f64)
    }
}

impl Jog {
    pub fn new(cpr: f64) -> Jog {
        Jog {
            cpr,
            bend_ratio: 1.5,
            rpm: 100.0 / 3.0,
            vinyl: true,
            spin_over: 3,
            state: 0,
            touched: false,
            last_t: None,
            last_speed: 0.0,
            speed_bend: false,
            slow_releases: 0,
            window: VecDeque::new(),
            carry: 0.0,
            until: 0.0,
            last_dt: 56.0,
            tie_counts: 0,
            tie_carry: 0.0,
        }
    }

    /// Counts per millisecond to speed: 1.0 when the platter turns at its nominal rpm.
    pub fn k(&self) -> f64 {
        self.k_at(self.rpm)
    }

    pub(crate) fn k_at(&self, rpm: f64) -> f64 {
        1000.0 / (self.cpr * rpm / 60.0)
    }

    /// The bend for a platter speed: nothing up to half speed, then `speed x ratio / 0.5`
    /// percent, at most +42 %.
    pub fn bend_for(&self, speed: f64) -> f64 {
        if speed.abs() > 0.5 {
            (speed * self.bend_ratio / (1.0 - 0.5)).min(42.0) * 0.01
        } else {
            0.0
        }
    }

    /// The platter top was touched or let go. `playing`: the deck plays.
    pub fn touch(&mut self, on: bool, playing: bool) -> JogOut {
        self.touched = on;
        self.speed_bend = false;
        if on {
            self.last_t = None;
            self.window.clear();
            self.carry = 0.0;
            self.tie_counts = 0;
            self.tie_carry = 0.0;
            self.last_speed = 0.0;
            // Vinyl on: the hand has the record. Vinyl off: a bend while the deck plays.
            self.state = if self.vinyl || !playing { 1 } else { 4 };
            return if self.state == 1 {
                JogOut::Scratch(0.0)
            } else {
                JogOut::Nothing
            };
        }
        match self.state {
            1 => {
                let slow = self.last_speed >= 0.0 && self.last_speed < 1.0;
                if slow {
                    self.slow_releases += 1;
                }
                // The engine resumes normal transport on either type of release.
                self.state = 0;
                if slow || self.slow_releases >= self.spin_over {
                    self.slow_releases = 0;
                    JogOut::Release
                } else {
                    JogOut::Spin(self.last_speed)
                }
            }
            4 => {
                self.state = 0;
                JogOut::Bend(0.0)
            }
            _ => JogOut::Nothing,
        }
    }

    /// Counts from any jog row (`JogScratch`, `JogPitchBend`, `WheelPitchBend`, `WheelSearch`:
    /// rekordbox binds every JogRotate row of a deck to the one scratch processor,
    /// `setMidiInputMap` 0x101ece624) at `t_ms`. While the platter top is held (scratch) the
    /// record follows the counts; otherwise they bend. (`_row`: which row, kept for the log.)
    pub fn rotate(&mut self, delta: i32, t_ms: f64, row: bool) -> JogOut {
        self.rotate_with_nudge(delta, t_ms, row, false)
    }

    pub(crate) fn touched(&self) -> bool {
        self.touched
    }

    /// A player reporting signed speed has already applied its own platter calibration.
    /// Integrate for a bounded observed interval; tied timestamps contribute no extra motion.
    pub(crate) fn report_speed(&mut self, speed: f64, t_ms: f64) -> (JogOut, f64) {
        if !speed.is_finite() || !t_ms.is_finite() {
            return (JogOut::Nothing, 0.0);
        }
        let dt = match self.last_t {
            Some(last) if (0.0..=60.0).contains(&(t_ms - last)) => t_ms - last,
            _ => 8.0, // one provisional interval until the player's cadence is observed
        };
        let speed = speed.clamp(-4.0, 4.0);
        self.last_t = Some(t_ms);
        self.last_speed = speed;
        self.carry = 0.0;
        self.window.clear();
        let out = if self.state == 1 {
            self.until = t_ms + dt.clamp(8.0, 60.0);
            JogOut::Scratch(speed)
        } else {
            self.speed_bend = speed != 0.0;
            if self.speed_bend {
                self.state = 4;
            } else if !self.touched {
                self.state = 0;
            }
            JogOut::Bend(speed * 0.03)
        };
        (out, speed * dt)
    }

    pub(crate) fn rotate_with_nudge(
        &mut self,
        delta: i32,
        t_ms: f64,
        _row: bool,
        responsive: bool,
    ) -> JogOut {
        if responsive && delta == 0 {
            // Neutral packets should not renew the idle deadline.
            return JogOut::Nothing;
        }
        self.speed_bend = false;
        // WinMM can give several packets one timestamp. They share the last interval.
        // If the clock goes backwards, restart with the first-message interval and
        // discard movement carried from the old clock.
        let tie = self.last_t == Some(t_ms);
        let dt = match self.last_t {
            Some(_) if tie => self.last_dt,
            Some(l) if t_ms > l => (t_ms - l).min(56.0),
            Some(_) => {
                self.window.clear();
                self.carry = 0.0;
                self.last_speed = 0.0;
                56.0
            }
            None => 56.0,
        };
        self.last_t = Some(t_ms);
        self.last_dt = dt;
        if self.state == 1 {
            if !tie {
                self.tie_counts = 0;
                self.tie_carry = self.carry;
            }
            // Reject individual spikes. Several valid packets sharing a timestamp can
            // exceed that threshold together, so send their movement through the 8x cap.
            let k = self.k();
            if (k * f64::from(delta) / dt).abs() > 25.0 {
                return JogOut::Nothing;
            }
            self.tie_counts = self.tie_counts.saturating_add(delta);
            let raw = k * f64::from(self.tie_counts) / dt;
            let mut speed = raw + self.tie_carry / dt;
            self.carry = 0.0;
            if speed.abs() > 8.0 {
                // One observed packet interval may spill over at the cap. A
                // sustained fast spin must not keep moving a stationary platter.
                self.carry = ((speed - 8.0 * speed.signum()) * dt).clamp(-8.0 * 56.0, 8.0 * 56.0);
                speed = 8.0 * speed.signum();
            }
            self.last_speed = if speed.abs() < 1.19e-7 { 0.0 } else { speed };
            self.until = t_ms + dt.max(1.0);
            return JogOut::Scratch(self.last_speed);
        }
        // A bend: the counts of the last 60 ms.
        while self
            .window
            .front()
            .map(|(t, _)| t_ms - *t > 60.0)
            .unwrap_or(false)
        {
            self.window.pop_front();
        }
        if responsive {
            // A reversal should nudge immediately, not fight the old direction
            // in the moving window. Bound the retained events on dense bursts.
            if self
                .window
                .back()
                .is_some_and(|&(_, previous)| previous.signum() != delta.signum())
            {
                self.window.clear();
            }
            if self.window.len() >= 64 {
                self.window.pop_front();
            }
        }
        self.window.push_back((t_ms, delta));
        let sum: i32 = self.window.iter().map(|x| x.1).sum();
        let speed = self.k() * sum as f64 / 60.0;
        self.state = 4;
        // A soft response for compact relative encoders: no dead zone, with
        // a symmetric limit. Leave the existing factory feel for other wheels.
        let bend = if responsive {
            0.08 * speed / (3.0 + speed.abs())
        } else {
            self.bend_for(speed)
        };
        JogOut::Bend(bend)
    }

    fn idle_scratch(&mut self, now_ms: f64) -> JogOut {
        if self.carry != 0.0 {
            // The audio callback continues at the cap until the worker wakes.
            // Anchor the end to the movement, including time already played.
            let s = 8.0 * self.carry.signum();
            self.until += (self.carry / s).abs();
            self.carry = 0.0;
            if now_ms < self.until {
                self.last_speed = s;
                return JogOut::Scratch(s);
            }
        }
        self.last_speed = 0.0;
        JogOut::Scratch(0.0)
    }

    /// Deadline in the same clock as rotate(). The MIDI worker converts this to a
    /// host deadline even when the controller supplies its own timestamp.
    pub fn idle_deadline_ms(&self) -> Option<f64> {
        match self.state {
            1 if self.last_speed != 0.0 => Some(self.until),
            4 if self.speed_bend || !self.window.is_empty() => self.last_t.map(|time| time + 60.0),
            _ => None,
        }
    }

    /// Nothing came for a while (`now_ms`): a bend ends 60 ms after its last count, and a
    /// held platter that stopped moving holds the record still.
    pub fn idle(&mut self, now_ms: f64) -> JogOut {
        let Some(l) = self.last_t else {
            return JogOut::Nothing;
        };
        // A held platter: the record has moved as far as the last counts said.
        if self.state == 1 && self.last_speed != 0.0 && now_ms >= self.until {
            return self.idle_scratch(now_ms);
        }
        if now_ms - l < 60.0 {
            return JogOut::Nothing;
        }
        match self.state {
            4 if self.speed_bend || !self.window.is_empty() || !self.touched => {
                self.speed_bend = false;
                self.window.clear();
                self.last_t = None;
                if !self.touched {
                    self.state = 0;
                }
                JogOut::Bend(0.0)
            }
            _ => JogOut::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(rows: &[&str]) -> MidiMap {
        let mut m = MidiMap::new("Test Device");
        for r in rows {
            m.add_row(&Row::parse(r).unwrap(), false, false);
        }
        m
    }

    #[test]
    fn dual_deck_rows_reach_the_peer_deck_only_on_the_ddj_rx_with_dual_on() {
        let row = "LoopIn,LoopIn,Button,9010,0,1,2,3,9010,0,1,2,3,Dual;Fast,";
        let mut m = MidiMap::new("DDJ-RX");
        m.add_row(&Row::parse(row).unwrap(), false, false);
        let ev = m.handle(&[0x90, 0x10, 0x7F], 0.0).unwrap();
        assert!(m.dual_event(&ev).is_none(), "DUAL DECK off");
        m.handle(&[0x96, 0x7C, 0x7F], 0.0);
        let ev = m.handle(&[0x90, 0x10, 0x7F], 0.0).unwrap();
        let press = m.dual_event(&ev).unwrap();
        assert_eq!((press.deck, press.val), (3, Val::On(true, 127)));
        // Deck 3 chosen on the left: deck 1's messages no longer go across; choosing a deck
        // switched DUAL off.
        m.handle(&[0x92, 0x3C, 0x7F], 0.0);
        let release = m.handle(&[0x80, 0x10, 0x40], 0.0).unwrap();
        let peer = m.dual_event(&release).unwrap();
        assert_eq!(
            (peer.entry, peer.deck, peer.val),
            (press.entry, 3, Val::On(false, 0))
        );
        m.handle(&[0x96, 0x7C, 0x7F], 0.0);
        let ev = m.handle(&[0x92, 0x10, 0x7F], 0.0).unwrap();
        assert_eq!(m.dual_event(&ev).unwrap().deck, 1);
        let ev = m.handle(&[0x90, 0x10, 0x7F], 0.0).unwrap();
        assert!(m.dual_event(&ev).is_none());
        // The ERGO (base map) ignores Dual.
        let mut e = MidiMap::new("PIONEER DDJ-ERGO");
        e.add_row(&Row::parse(row).unwrap(), false, false);
        e.handle(&[0x96, 0x7C, 0x7F], 0.0);
        let ev = e.handle(&[0x90, 0x10, 0x7F], 0.0).unwrap();
        assert!(e.dual_event(&ev).is_none());
    }

    #[test]
    fn release_binding_tracks_the_original_wire_across_dual_deck_mapping_edits() {
        let row = Row::parse("Cue,Cue,Button,9010,0,1,2,3,,,,,,Dual;Fast;,").unwrap();
        let mut m = MidiMap::new("DDJ-RX");
        m.add_row(&row, false, false);
        m.tag_inputs(|_| 123);
        m.handle(&[0x96, 0x7c, 127], 0.0);
        let down = m.handle(&[0x90, 0x10, 127], 1.0).unwrap();
        let peer = m.dual_event(&down).unwrap();
        let source = Some((0x9010, 1, Kind::Button));
        assert_eq!(m.release_binding(&down), source);
        assert_eq!(m.release_binding(&peer), source);
        m.handle(&[0x92, 0x3C, 127], 2.0);
        assert_eq!(
            m.release_binding(&peer),
            source,
            "changing deck layer leaves the original release routable"
        );
        let mut replaced = MidiMap::new("DDJ-RX");
        replaced.add_row(&row, false, false);
        replaced.tag_inputs(|_| 123);
        assert_eq!(replaced.release_binding(&down), source);
        assert_eq!(
            replaced.release_binding(&peer),
            None,
            "a new map cannot reproduce a pending mirrored release"
        );
        m.remove_input_code(0x9010);
        assert_eq!(m.release_binding(&down), None);
        assert_eq!(m.release_binding(&peer), None);
    }

    #[test]
    fn dual_deck_faders_mirror_all_fourteen_bits_and_ignore_a_reassigned_peer() {
        let row =
            Row::parse("ChannelFader,,KnobSliderHiRes,B013,0,1,2,3,,,,,,Fast;Dual;,").unwrap();
        let mut m = MidiMap::new("PIONEER DDJ-RX");
        m.add_row(&row, false, false);
        m.handle(&[0x96, 0x7c, 127], 1.0);
        assert!(m.handle(&[0xb0, 0x13, 64], 2.0).is_none());
        let ev = m.handle(&[0xb0, 0x33, 2], 3.0).unwrap();
        let peer = m.dual_event(&ev).unwrap();
        assert_eq!(
            (peer.deck, peer.val),
            (
                3,
                Val::Abs {
                    v: 8194,
                    lo: 0,
                    mid: 8192,
                    hi: 16383
                }
            )
        );
        let override_row = Row::parse("TempoSlider,,KnobSliderHiRes,,B213,,,,,,,,,Fast;,").unwrap();
        m.add_row(&override_row, true, true);
        assert!(m.handle(&[0xb0, 0x13, 64], 4.0).is_none());
        let ev = m.handle(&[0xb0, 0x33, 1], 4.0).unwrap();
        assert_eq!(
            ev.val,
            Val::Abs {
                v: 8193,
                lo: 0,
                mid: 8192,
                hi: 16383
            }
        );
        assert!(m.dual_event(&ev).is_none());
    }

    #[test]
    fn flx2_and_xdj_az_replay_their_own_jog_mixer_and_tempo_codes() {
        use crate::midi::{mapped_input_acts, mapped_output_acts, registry};
        use crate::midi_csv::{trial_profile, Opts};
        for (port, decks, play, touch) in [
            ("MIDIIN (DDJ-FLX2)", 2u8, 0x0b, 0x36),
            ("MIDIIN (XDJ-AZ)", 4, 0x00, 0x20),
        ] {
            let profile = trial_profile(port).unwrap();
            let csv = CsvFile::parse(profile.csv()).unwrap();
            for row in csv.rows() {
                if row.name == "LoadIllumination" {
                    // Both E1 lists specify a host-to-device pulse, never an input.
                    assert_eq!(row.kind, Kind::Indicator);
                    assert_eq!(row.input, [None; 5]);
                    let base = if profile.model() == "DDJ-FLX2" {
                        0x9f00
                    } else {
                        0x9d00
                    };
                    let expected: [Option<u16>; 4] =
                        std::array::from_fn(|d| (d < usize::from(decks)).then(|| base + d as u16));
                    assert_eq!(row.output[1..], expected);
                    assert!(!mapped_input_acts(port, row));
                } else if row.kind == Kind::JogIndicatorHiRes {
                    // The AZ E1 jog display: position on BD00-BD03, cue marker on BD04-BD07.
                    assert_eq!(profile.model(), "XDJ-AZ");
                    assert_eq!(row.input, [None; 5]);
                    let base = if row.name == "JogCueMarker" {
                        0xbd04
                    } else {
                        0xbd00
                    };
                    assert_eq!(
                        row.output[1..],
                        std::array::from_fn::<_, 4, _>(|d| Some(base + d as u16))
                    );
                    assert!(!mapped_input_acts(port, row));
                } else {
                    assert!(mapped_input_acts(port, row), "{port} input: {}", row.name);
                }
                assert!(mapped_output_acts(port, row), "{port} output: {}", row.name);
            }
            let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
            map.tag_inputs(|key| registry().tag(key));
            assert_eq!(map.rejected, 0, "{port}");
            for n in 0..decks {
                let e = map.handle(&[0x90 + n, play, 127], 1.0).unwrap();
                assert_eq!(
                    (e.tag, e.deck, e.val),
                    (registry().tag("PlayPause"), n + 1, Val::On(true, 127))
                );
                let e = map.handle(&[0x80 + n, touch, 0x40], 1.0).unwrap();
                assert_eq!(
                    (e.tag, e.deck, e.val),
                    (registry().tag("JogTouch"), n + 1, Val::On(false, 0))
                );
                let e = map.handle(&[0xb0 + n, 0x22, 63], 1.0).unwrap();
                assert_eq!(
                    (e.deck, e.val),
                    (
                        n + 1,
                        Val::Jog {
                            delta: -1,
                            t_ms: 1.0
                        }
                    )
                );
                assert!(map.handle(&[0xb0 + n, 0x20, 0], 1.0).is_none());
                assert!(map.handle(&[0xb0 + n, 0x00, 64], 1.0).is_none());
                let tempo = map.handle(&[0xb0 + n, 0x20, 0], 1.0).unwrap();
                assert_eq!(
                    (tempo.tag, tempo.deck, tempo.val.position14()),
                    (registry().tag("TempoSlider"), n + 1, Some(8192))
                );
            }
            if decks == 2 {
                let e = map.handle(&[0x99, 7, 127], 1.0).unwrap();
                assert_eq!((e.tag, e.deck), (registry().tag("PAD8_HotCue"), 2));
                assert!(map.handle(&[0x92, play, 127], 1.0).is_none());
                assert!(
                    map.handle(&[0x96, 1, 127], 1.0).is_none(),
                    "Smart Fader stays untouched"
                );
                for channel in 0..2 {
                    assert!(map.handle(&[0x9f, channel, 127], 1.0).is_none());
                    assert_eq!(
                        map.outputs_at(0x9f00 + u16::from(channel))[0].name,
                        "LoadIllumination"
                    );
                }
            } else {
                for n in 0..4u8 {
                    let low = map.handle(&[0xb4, 0x11 + n, 127], 1.0).unwrap();
                    assert_eq!(
                        (low.tag, low.deck, low.val.unit()),
                        (registry().tag("ChannelFader"), n + 1, Some(0.0))
                    );
                    let high = map.handle(&[0xb4, 0x11 + n, 0], 1.0).unwrap();
                    assert_eq!((high.deck, high.val.unit()), (n + 1, Some(1.0)));
                    assert!(map.handle(&[0xb4, 0x11 + n, 255], 1.0).is_none());
                }
                let cue = map.handle(&[0xb4, 0x48, 127], 1.0).unwrap();
                assert_eq!(
                    (cue.tag, cue.deck, cue.val),
                    (registry().tag("HeadphoneCue"), 3, Val::On(true, 127))
                );
                let e = map.handle(&[0x98, 19 * 7, 127], 1.0).unwrap();
                assert_eq!((e.tag, e.deck), (registry().tag("PAD8_HotCue"), 4));
                assert!(
                    map.handle(&[0x9c, 0, 127], 1.0).is_none(),
                    "other pad bank is not guessed"
                );
            }
        }
        assert!(trial_profile("DDJ-FLX2X").is_none());
        assert!(trial_profile("XDJ-AZ2").is_none());
        let opts = Opts::parse("Invert;");
        assert!(Opts::parse(&opts.text()).invert);
        assert!(!Opts::parse("Invert=0;").invert);
    }

    #[test]
    fn inpulse_300_shared_name_never_selects_the_mk2_loop_layout() {
        use crate::midi_csv::{trial_profile, TrialProfile};

        let port = "DJControl Inpulse 300";
        let original = trial_profile(port).unwrap();
        assert_eq!(original.model(), port);
        let mk2 = TrialProfile::templates()
            .find(|p| p.model() == "DJControl Inpulse 300 MK2")
            .unwrap();
        assert_eq!(trial_profile(mk2.model()), None);
        assert_eq!(
            trial_profile("MIDIIN (Hercules DJControl Inpulse 300)"),
            Some(original)
        );
        assert_eq!(trial_profile("MIDIIN2 (DJControl Inpulse 300)"), None);

        // A template loads against the connected port, just as in set_session_profile.
        for (profile, actions) in [
            (original, ["LoopIn", "LoopOut"]),
            (mk2, ["4BeatLoop", "ReloopExit"]),
        ] {
            let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
            assert_eq!(map.rejected, 0);
            for deck in 1_u8..=2 {
                let status = 0x90 + deck;
                for (note, action) in [(9, actions[0]), (10, actions[1])] {
                    let entry = map.input_at(u16::from_be_bytes([status, note])).unwrap();
                    assert_eq!((entry.name.as_str(), entry.deck), (action, deck));
                    assert_eq!(
                        map.handle(&[status, note, 127], 1.0).unwrap().val,
                        Val::On(true, 127)
                    );
                    assert_eq!(
                        map.handle(&[status, note, 0], 2.0).unwrap().val,
                        Val::On(false, 0)
                    );
                }
                if profile == mk2 {
                    let auto = map.input_at(u16::from_be_bytes([status, 3])).unwrap();
                    assert_eq!((auto.name.as_str(), auto.deck), ("AutoLoop", deck));
                }
            }
        }
    }

    #[test]
    fn djm750_matches_original_usb_midi_input_only() {
        use crate::midi_csv::trial_profile;
        let profile = trial_profile("DJM-750").unwrap();
        assert_eq!(profile.model(), "DJM-750");
        for port in [
            "PIONEER DJM-750",
            "MIDIIN (Pioneer DJM-750)",
            "Pioneer DJ DJM-750:DJM-750 MIDI 1 32:0",
        ] {
            assert_eq!(trial_profile(port), Some(profile), "{port}");
        }
        for port in [
            "DJM-750MK2",
            "MIDIIN (DJM-750 MK2)",
            "DJM-750MK2:DJM-750MK2 MIDI 1 32:0",
            "MIDIIN2 (DJM-750)",
            "MIDIOUT (DJM-750)",
            "DJM-750:DJM-750 MIDI 2 32:1",
            "DJM-750:DJM-750 MIDI 1 32:1",
            "Generic USB MIDI:DJM-750 MIDI 1 32:0",
        ] {
            assert_ne!(trial_profile(port), Some(profile), "{port}");
        }
    }

    #[test]
    fn djm750_replays_all_four_mixer_strips_and_has_no_output_bindings() {
        use crate::midi::{mapped_input_acts, registry};
        use crate::midi_csv::trial_profile;

        let port = "MIDIIN (Pioneer DJM-750)";
        let profile = trial_profile(port).unwrap();
        let csv = CsvFile::parse(profile.csv()).unwrap();
        for row in csv.rows() {
            assert!(mapped_input_acts(port, row), "unknown mapping {}", row.name);
        }
        let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
        map.tag_inputs(|name| registry().tag(name));
        assert_eq!(map.rejected, 0);
        assert_eq!(map.live_inputs().count(), 33);
        assert!(map.outputs.is_empty());

        let mut send = |cc, value, name, deck| {
            let tag = registry().tag(name);
            assert_ne!(tag, 0, "{name}");
            let event = map.handle(&[0xb0, cc, value], 1.0).unwrap();
            assert_eq!((event.tag, event.deck), (tag, deck));
            event.val
        };
        for (deck, controls) in [
            (1, [1, 2, 3, 4, 17, 65, 70]),
            (2, [6, 7, 8, 9, 18, 66, 71]),
            (3, [12, 14, 15, 21, 19, 67, 72]),
            (4, [80, 81, 92, 82, 20, 68, 73]),
        ] {
            let names = [
                "Gain",
                "EQHigh",
                "EQMid",
                "EQLow",
                "ChannelFader",
                "CrossfaderAssign",
            ];
            for (cc, name) in controls.into_iter().zip(names) {
                assert_eq!(send(cc, 0, name, deck).unit(), Some(0.0));
                let middle = send(cc, 64, name, deck).unit().unwrap();
                assert!((0.25..0.75).contains(&middle), "{name} center: {middle}");
                assert_eq!(send(cc, 127, name, deck).unit(), Some(1.0));
            }
            for value in [127, 0, 127, 0] {
                assert_eq!(
                    send(controls[6], value, "HeadphoneCue", deck),
                    Val::On(value != 0, value)
                );
            }
        }
        for (cc, name) in [
            (11, "CrossFader"),
            (24, "MasterLevel"),
            (26, "HeadphonesVolume"),
            (27, "HeadphonesMix"),
        ] {
            assert_eq!(send(cc, 0, name, 0).unit(), Some(0.0));
            assert_eq!(send(cc, 127, name, 0).unit(), Some(1.0));
        }
        assert_eq!(send(74, 127, "MasterCue", 0), Val::On(true, 127));
        assert_eq!(send(74, 0, "MasterCue", 0), Val::On(false, 0));

        for msg in [
            [0xb1, 17, 127],
            [0x90, 103, 127],
            [0xb0, 87, 127],
            [0xb0, 255, 18],
        ] {
            assert!(map.handle(&msg, 2.0).is_none(), "{msg:02x?}");
        }
        assert!(map.handle(&[0xf8], 2.0).is_none());
    }

    #[test]
    fn djm_family_maps_each_model_and_never_claims_secondary_or_unrelated_ports() {
        use crate::midi_csv::trial_profile;

        for (model, aliases) in [
            ("DJM-750", &["DJM-750-K", "DJM-750-S"][..]),
            ("DJM-750MK2", &["DJM-750 MK2"][..]),
            ("DJM-850", &["DJM-850-W", "DJM-850-K", "DJM-850-S"][..]),
            (
                "DJM-900NXS",
                &["DJM-900nexus", "DJM-900NXS-M", "DJM-900NXS-W"][..],
            ),
            ("DJM-900NXS2", &["DJM-900nexus2", "DJM-900 NXS2"][..]),
            ("DJM-250MK2", &["DJM-250 MK2"][..]),
            ("DJM-450", &[][..]),
        ] {
            let profile = trial_profile(model).unwrap();
            assert_eq!(profile.model(), model);
            for port in [
                format!("MIDIIN (Pioneer {model})"),
                format!("Pioneer DJ {model}:{model} MIDI 1 32:0"),
            ] {
                assert_eq!(trial_profile(&port), Some(profile), "{port}");
            }
            for &alias in aliases {
                assert_eq!(trial_profile(alias), Some(profile), "{alias}");
            }
            for port in [
                format!("MIDIIN2 ({model})"),
                format!("MIDIOUT ({model})"),
                format!("{model}:{model} MIDI 1 32:1"),
            ] {
                assert_eq!(trial_profile(&port), None, "{port}");
            }
        }
        for unknown in [
            "DJM-250",
            "DJM-350",
            "DJM-450MK2",
            "DJM-750MK3",
            "DJM-900SRT",
            "DJM-900NXS20",
            "DJM-A9",
            "DJM-V10-LF",
        ] {
            assert_eq!(trial_profile(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn djm_family_replays_each_mixer_table_without_matching_source_selector_notes() {
        use crate::midi::{mapped_input_acts, registry};
        use crate::midi_csv::trial_profile;

        for (model, strips, master_cue, expected_inputs) in [
            ("DJM-750MK2", 4, true, 33),
            ("DJM-850", 4, true, 33),
            // The original nexus also maps its Color FX, Beat FX and LINK CUE (see profile_depth_tests).
            ("DJM-900NXS", 4, true, 65),
            ("DJM-900NXS2", 4, true, 33),
            ("DJM-250MK2", 2, false, 16),
            ("DJM-450", 2, true, 17),
        ] {
            let profile = trial_profile(model).unwrap();
            let csv = CsvFile::parse(profile.csv()).unwrap();
            assert!(
                csv.rows().all(|row| mapped_input_acts(model, row)),
                "{model}"
            );
            let mut map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
            map.tag_inputs(|name| registry().tag(name));
            assert_eq!(map.rejected, 0, "{model}");
            assert_eq!(map.live_inputs().count(), expected_inputs, "{model}");
            assert!(map.outputs.is_empty(), "{model}");

            let mut send = |cc, value, action, deck| {
                let event = map
                    .handle(&[0xb0, cc, value], 1.0)
                    .unwrap_or_else(|| panic!("{model}: unmapped CC {cc:02X}"));
                let tag = registry().tag(action);
                assert_ne!(tag, 0, "{action}");
                assert_eq!((event.tag, event.deck), (tag, deck), "{model}: CC {cc:02X}");
                event.val
            };
            for (deck, cc) in [
                (1, [0x01, 0x02, 0x03, 0x04, 0x11, 0x46, 0x41]),
                (2, [0x06, 0x07, 0x08, 0x09, 0x12, 0x47, 0x42]),
                (3, [0x0c, 0x0e, 0x0f, 0x15, 0x13, 0x48, 0x43]),
                (4, [0x50, 0x51, 0x5c, 0x52, 0x14, 0x49, 0x44]),
            ]
            .into_iter()
            .take(strips)
            {
                for (number, action) in
                    cc.into_iter()
                        .zip(["Gain", "EQHigh", "EQMid", "EQLow", "ChannelFader"])
                {
                    assert_eq!(send(number, 0, action, deck).unit(), Some(0.0));
                    assert_eq!(send(number, 127, action, deck).unit(), Some(1.0));
                }
                for value in [127, 0, 127, 0] {
                    assert_eq!(
                        send(cc[5], value, "HeadphoneCue", deck),
                        Val::On(value != 0, value)
                    );
                }
                if strips == 4 {
                    assert_eq!(send(cc[6], 0, "CrossfaderAssign", deck).unit(), Some(0.0));
                    let mid = send(cc[6], 64, "CrossfaderAssign", deck).unit().unwrap();
                    assert!((0.25..0.75).contains(&mid));
                    assert_eq!(send(cc[6], 127, "CrossfaderAssign", deck).unit(), Some(1.0));
                }
            }
            for (cc, action) in [
                (0x0b, "CrossFader"),
                (0x18, "MasterLevel"),
                (0x1a, "HeadphonesVolume"),
                (0x1b, "HeadphonesMix"),
            ] {
                assert_eq!(send(cc, 0, action, 0).unit(), Some(0.0));
                assert_eq!(send(cc, 127, action, 0).unit(), Some(1.0));
            }
            if master_cue {
                assert_eq!(send(0x4a, 127, "MasterCue", 0), Val::On(true, 127));
                assert_eq!(send(0x4a, 0, "MasterCue", 0), Val::On(false, 0));
            } else {
                assert!(map.handle(&[0xb0, 0x4a, 127], 2.0).is_none());
            }
            if strips == 2 {
                for cc in [0x13, 0x14, 0x41, 0x42, 0x48, 0x49] {
                    assert!(
                        map.handle(&[0xb0, cc, 127], 2.0).is_none(),
                        "{model}: CC {cc:02X}"
                    );
                }
            }
            for note in [0x35, 0x46, 0x47, 0x48, 0x49, 0x4a] {
                assert!(
                    map.handle(&[0x90, note, 127], 2.0).is_none(),
                    "{model}: note {note:02X}"
                );
            }
            assert!(map.handle(&[0xb1, 0x46, 127], 2.0).is_none(), "{model}");
            if model != "DJM-900NXS" {
                for msg in [[0xb0, 0x72, 127], [0xb0, 0x73, 127]] {
                    assert!(map.handle(&msg, 2.0).is_none(), "{model}: {msg:02x?}");
                }
            }
            for status in [0xf8, 0xfa, 0xfc] {
                assert!(
                    map.handle(&[status], 2.0).is_none(),
                    "{model}: {status:02X}"
                );
            }
        }
    }

    #[test]
    fn cdj_and_xdj_every_published_binding_reaches_its_deck_and_releases() {
        use crate::midi::registry;
        use crate::midi_csv::trial_profile;
        for model in [
            "CDJ-2000",
            "CDJ-2000NXS",
            "CDJ-2000NXS2",
            "CDJ-3000",
            "CDJ-3000X",
            "XDJ-700",
            "XDJ-1000",
            "XDJ-1000MK2",
        ] {
            let profile = trial_profile(model).unwrap();
            assert_eq!(profile.model(), model);
            let csv = CsvFile::parse(profile.csv()).unwrap();
            let mut map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
            map.tag_inputs(|key| registry().tag(key));
            let mut seen = std::collections::HashSet::new();
            for row in csv.rows() {
                assert_eq!(row.input[0], None);
                let deck_count = if matches!(
                    row.name.as_str(),
                    "VinylAdjustBrake" | "VinylAdjustStart" | "VinylAdjustTouchRelease"
                ) {
                    2
                } else {
                    4
                };
                for deck in 1..=4 {
                    let Some(code) = row.input[deck] else {
                        assert!(
                            deck > deck_count,
                            "{model} {} missing deck {deck}",
                            row.name
                        );
                        continue;
                    };
                    assert!(
                        deck <= deck_count && seen.insert(code),
                        "{model} {code:04X}"
                    );
                    let [status, data] = code.to_be_bytes();
                    assert_eq!(usize::from(status & 15) + 1, deck);
                    let note = status & 0xf0 == 0x90;
                    let message = [status, data, if note { 127 } else { 1 }];
                    let event = map
                        .handle(&message, 0.0)
                        .unwrap_or_else(|| panic!("{model} {code:04X}"));
                    assert_eq!(usize::from(event.deck), deck);
                    assert_eq!(event.tag, registry().tag(&row.name), "{model} {code:04X}");
                    if note {
                        assert_eq!(event.val, Val::On(true, 127));
                        let release = map.handle(&[status - 0x10, data, 64], 1.0).unwrap();
                        assert_eq!(
                            (release.tag, release.deck, release.val),
                            (event.tag, event.deck, Val::On(false, 0))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cdj_and_xdj_profiles_replay_model_specific_input_without_channel_aliases() {
        use crate::midi::{mapped_input_acts, registry, Act};
        use crate::midi_csv::{trial_profile, Opts};
        for (name, touch, cue_a, cue_count, loop4) in [
            ("CDJ-2000", 0x20, 0x18, 3, 0x2a),
            ("CDJ-2000nexus", 0x20, 0x18, 3, 0x2a),
            ("CDJ-2000NXS2", 0x20, 0x18, 8, 0x2a),
            ("CDJ-3000", 0x17, 0x1b, 8, 0x2c),
            ("CDJ-3000X", 0x17, 0x1b, 8, 0x2c),
            ("XDJ-700", 0x20, 0x18, 3, 0x2a),
            ("XDJ-1000", 0x20, 0x18, 3, 0x2a),
            ("XDJ-1000MK2", 0x20, 0x18, 8, 0x2a),
        ] {
            let profile = trial_profile(name).unwrap();
            assert_eq!(
                trial_profile(&format!("MIDIIN (Pioneer {name})")),
                Some(profile)
            );
            let csv = CsvFile::parse(profile.csv()).unwrap();
            assert!(csv.rows().all(|row| mapped_input_acts(name, row)), "{name}");
            let mut map = MidiMap::load(name, Some(profile.csv()), None).unwrap();
            assert_eq!(map.rejected, 0, "{name}");
            assert!(map.outputs.is_empty(), "{name}");
            map.tag_inputs(|key| registry().tag(key));
            for n in 0..4 {
                let note = 0x90 + n;
                let cc = 0xb0 + n;
                let deck = n + 1;
                let check = |m: &mut MidiMap, msg: [u8; 3], func: &str, value: Val| {
                    let e = m
                        .handle(&msg, 12.0)
                        .unwrap_or_else(|| panic!("{name}: {msg:02x?}"));
                    assert_eq!(
                        (e.tag, e.deck, e.val),
                        (registry().tag(func), deck, value),
                        "{name}: {msg:02x?}"
                    );
                };
                check(&mut map, [note, 0, 127], "PlayPause", Val::On(true, 127));
                check(
                    &mut map,
                    [0x80 + n, touch, 64],
                    "JogTouch",
                    Val::On(false, 0),
                );
                check(&mut map, [note, touch, 127], "JogTouch", Val::On(true, 127));
                for (code, first, func) in [(0x10, 0.06, "JogScratch"), (0x30, 0.5, "JogPitchBend")]
                {
                    for (b, speed) in [(0, -4.0), (63, -first), (64, 0.0), (65, first), (127, 4.0)]
                    {
                        check(
                            &mut map,
                            [cc, code, b],
                            func,
                            Val::JogSpeed { speed, t_ms: 12.0 },
                        );
                    }
                    assert!(map.handle(&[cc, code, 0xff], 12.0).is_none());
                }
                assert_eq!(
                    map.handle(&[cc, 0x1d, 64], 12.0).unwrap().val.position14(),
                    Some(8192)
                );
                check(&mut map, [cc, 0x4f, 127], "Browse", Val::Rel(-1));
                check(&mut map, [cc, 0x4f, 30], "Browse", Val::Rel(30));
                for i in 0..cue_count {
                    // The NXS2 and MK2 put the second bank before the first on the wire.
                    let code = if matches!(name, "CDJ-2000NXS2" | "XDJ-1000MK2") && i >= 4 {
                        0x14 + i - 4
                    } else {
                        cue_a + i
                    };
                    let key = format!("PAD{}_HotCue", i + 1);
                    check(&mut map, [note, code, 127], &key, Val::On(true, 127));
                    check(&mut map, [note, code, 0], &key, Val::On(false, 0));
                }
                let loop_button = map.handle(&[note, loop4, 127], 12.0);
                match name {
                    "XDJ-700" | "XDJ-1000" | "XDJ-1000MK2" => {
                        assert_eq!(
                            registry().get(loop_button.unwrap().tag).unwrap().act,
                            Act::BeatLoop(4.0)
                        );
                        let mk2 = name == "XDJ-1000MK2";
                        check(
                            &mut map,
                            [note, if mk2 { 0x3a } else { 0x2d }, 127],
                            "Slip",
                            Val::On(true, 127),
                        );
                        // Hot Cue Call (note 1D) must never become tempo reset.
                        for key in [0x0f, 0x1d, 0x22, if mk2 { 0x2d } else { 0x1b }] {
                            assert!(
                                map.handle(&[note, key, 127], 12.0).is_none(),
                                "{name} {key:02x}"
                            );
                        }
                        let knob = map.handle(&[cc, 0x1e, 64], 12.0);
                        assert_eq!(
                            knob.map(|e| e.tag),
                            (name != "XDJ-700" && n < 2)
                                .then(|| registry().tag("VinylAdjustTouchRelease"))
                        );
                    }
                    "CDJ-3000" | "CDJ-3000X" => {
                        assert_eq!(
                            registry().get(loop_button.unwrap().tag).unwrap().act,
                            Act::BeatLoop(4.0)
                        );
                        let jump = map.handle(&[note, 0x37, 127], 12.0).unwrap();
                        assert_eq!(
                            registry().get(jump.tag).unwrap().act,
                            Act::BeatJumpFixed(-16.0)
                        );
                        check(
                            &mut map,
                            [note, 0x18, 127],
                            "SlipReverse",
                            Val::On(true, 127),
                        );
                        check(
                            &mut map,
                            [note, 0x3a, 127],
                            "BeatJumpFixedForward1",
                            Val::On(true, 127),
                        );
                        check(
                            &mut map,
                            [note, 0x09, 127],
                            "TempoReset",
                            Val::On(true, 127),
                        );
                    }
                    "CDJ-2000NXS2" => {
                        assert_eq!(
                            registry().get(loop_button.unwrap().tag).unwrap().act,
                            Act::BeatLoop(4.0)
                        );
                        check(
                            &mut map,
                            [note, 0x2c, 127],
                            "BeatLoop16",
                            Val::On(true, 127),
                        );
                        check(&mut map, [note, 0x3a, 127], "Slip", Val::On(true, 127));
                        check(
                            &mut map,
                            [note, 0x3b, 127],
                            "SlipReverse",
                            Val::On(true, 127),
                        );
                        check(
                            &mut map,
                            [note, 0x0f, 127],
                            "TempoReset",
                            Val::On(true, 127),
                        );
                        assert!(map.handle(&[note, 0x1d, 127], 12.0).is_none());
                    }
                    "CDJ-2000" => {
                        assert_eq!(
                            registry().get(loop_button.unwrap().tag).unwrap().act,
                            Act::CdjFourBeatOrCut
                        );
                        check(
                            &mut map,
                            [note, 0x0b, 127],
                            "Parameter1Right_HotCue",
                            Val::On(true, 127),
                        );
                        assert!(map.handle(&[note, 0x1c, 127], 12.0).is_none());
                    }
                    _ => {
                        // NXS 0x2a opens the deck's beat-selection screen, unlike 2000.
                        assert!(loop_button.is_none());
                        check(&mut map, [note, 0x2c, 127], "Slip", Val::On(true, 127));
                        check(
                            &mut map,
                            [note, 0x1d, 127],
                            "TempoReset",
                            Val::On(true, 127),
                        );
                        assert!(map.handle(&[note, 0x1c, 127], 12.0).is_none());
                    }
                }
            }
            assert!(map.handle(&[0x94, 0, 127], 12.0).is_none());
            assert!(map.handle(&[0xbf, 0x10, 65], 12.0).is_none());
            assert!(map.handle(&[0xb2, 0x1e, 127], 12.0).is_none());
        }
        for (port, model) in [
            ("Pioneer CDJ-2000nexus2", "CDJ-2000NXS2"),
            ("MIDIIN (AlphaTheta CDJ-3000X)", "CDJ-3000X"),
            ("CDJ-3000X:CDJ-3000X MIDI 1 51:0", "CDJ-3000X"),
            ("XDJ-700:XDJ-700 MIDI 1 51:0", "XDJ-700"),
            ("Pioneer DJ XDJ-1000", "XDJ-1000"),
            ("MIDIIN (Pioneer XDJ-1000 MK2)", "XDJ-1000MK2"),
        ] {
            assert_eq!(
                trial_profile(port).map(|p| p.model()),
                Some(model),
                "{port}"
            );
        }
        for unsupported in [
            "CDJ-1000",
            "Pioneer CDJ-1000MK2",
            "MIDIIN (CDJ-1000MK3)",
            "CDJ-2000NXS20",
            "CDJ-3000XX",
            "MIDIOUT (CDJ-2000)",
            "MIDIIN2 (CDJ-2000NXS2)",
            "CDJ-3000X:CDJ-3000X MIDI 2 51:1",
            "XDJ-1000MK20",
            "XDJ-1000MK3",
            "MIDIOUT (XDJ-700)",
            "MIDIIN2 (XDJ-1000)",
            "XDJ-1000MK2:XDJ-1000MK2 MIDI 2 51:1",
        ] {
            assert!(trial_profile(unsupported).is_none(), "{unsupported}");
        }
        let speed = Opts::parse("JogSpeed=50;");
        assert_eq!(Opts::parse(&speed.text()).jog_speed, 50);
        assert_eq!(Opts::parse("JogSpeed=999;").jog_speed, 0);
    }

    #[test]
    fn xdj_jump_addresses_follow_each_players_chart() {
        use crate::midi::{registry, Act};
        use crate::midi_csv::trial_profile;
        // Notes 38..45. Zero denotes a gap, except for Slip on MK2.
        for (model, beats) in [
            ("XDJ-700", [0; 14]),
            ("XDJ-1000", [1, 2, 4, -1, -2, -4, 0, 0, 0, 0, 0, 0, 0, 0]),
            (
                "XDJ-1000MK2",
                [1, -1, 0, 0, 2, -2, 4, -4, 8, -8, 16, -16, 32, -32],
            ),
        ] {
            let mut map =
                MidiMap::load(model, Some(trial_profile(model).unwrap().csv()), None).unwrap();
            map.tag_inputs(|key| registry().tag(key));
            for channel in 0..4 {
                for (note, beats) in (0x38..=0x45).zip(beats) {
                    let event = map.handle(&[0x90 + channel, note, 127], 1.0);
                    if model == "XDJ-1000MK2" && note == 0x3a {
                        assert_eq!(event.unwrap().tag, registry().tag("Slip"));
                    } else if beats == 0 {
                        assert!(event.is_none(), "{model} {note:02X}");
                    } else {
                        let e = event.unwrap();
                        assert_eq!(e.deck, channel + 1);
                        assert_eq!(
                            registry().get(e.tag).unwrap().act,
                            Act::BeatJumpFixed(beats as f64)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn opus_quad_replays_four_decks_and_the_mixer_and_ignores_display_packets() {
        let csv = include_bytes!("midi/profiles/OPUS-QUAD.csv");
        for port in [
            "OPUS-QUAD",
            "MIDIIN (OPUS-QUAD)",
            "OPUS-QUAD:OPUS-QUAD MIDI 1 24:0",
        ] {
            let mut m = MidiMap::load(port, None, Some(csv)).unwrap();
            let names: Vec<_> = m.live_inputs().map(|i| i.e.name.clone()).collect();
            assert_eq!(names.len(), 291);
            m.tag_inputs(|name| names.iter().position(|n| n == name).unwrap() as u32 + 1);
            let mut check = |msg: [u8; 3], name: &str, deck: u8, expected: Val| {
                let ev = m.handle(&msg, 1.0).unwrap();
                assert_eq!(
                    (&*names[ev.tag as usize - 1], ev.deck, ev.val),
                    (name, deck, expected)
                );
            };
            for deck in 1..=4 {
                let n = deck - 1;
                check([0x90 + n, 0, 127], "PlayPause", deck, Val::On(true, 127));
                check([0x90 + n, 1, 0], "Cue", deck, Val::On(false, 0));
                check([0x90 + n, 0x12, 127], "Vinyl", deck, Val::On(true, 127));
                check(
                    [0xb0 + n, 0x22, 65],
                    "JogScratch",
                    deck,
                    Val::Jog {
                        delta: 1,
                        t_ms: 1.0,
                    },
                );
                check(
                    [0xb0 + n, 0x21, 63],
                    "JogPitchBend",
                    deck,
                    Val::Jog {
                        delta: -1,
                        t_ms: 1.0,
                    },
                );
                for (slot, (set, del)) in [
                    (8, 10),
                    (11, 12),
                    (13, 14),
                    (15, 20),
                    (21, 22),
                    (23, 24),
                    (25, 26),
                    (27, 28),
                ]
                .into_iter()
                .enumerate()
                {
                    check(
                        [0x90 + n, set, 127],
                        &format!("PAD{}_HotCue", slot + 1),
                        deck,
                        Val::On(true, 127),
                    );
                    check(
                        [0x90 + n, del, 127],
                        &format!("PAD{}_HotCue+Shift", slot + 1),
                        deck,
                        Val::On(true, 127),
                    );
                }
            }
            check([0xB0, 0x4f, 30], "Browse", 0, Val::Rel(30));
            check([0xB0, 0x4f, 98], "Browse", 0, Val::Rel(-30));
            for (deck, cc) in [3, 8, 15, 92].into_iter().enumerate() {
                let ev = m.handle(&[0xB4, cc, 127], 2.0).unwrap();
                assert_eq!(
                    (&*names[ev.tag as usize - 1], ev.deck, ev.val.unit()),
                    ("EQMid", deck as u8 + 1, Some(1.0))
                );
            }
            for n in 0..4 {
                assert!(m.handle(&[0xb0 + n, 0, 64], 3.0).is_none());
                let ev = m.handle(&[0xb0 + n, 0x20, 1], 4.0).unwrap();
                assert_eq!(
                    (ev.deck, ev.val),
                    (
                        n + 1,
                        Val::Abs {
                            v: 8193,
                            lo: 0,
                            mid: 8192,
                            hi: 16383
                        }
                    )
                );
                for note in [0, 1, 0x12] {
                    let status = 0x90 + n;
                    let entries = m.outputs_at(u16::from_be_bytes([status, note]));
                    assert_eq!(entries.len(), 1);
                    assert_eq!(m.led_message(&entries[0], 127), [status, note, 127]);
                    assert_eq!(m.led_message(&entries[0], 0), [status, note, 0]);
                }
            }
            assert_eq!(m.outputs.len(), 144);
            assert!(m.handle(&[0xBB, 0x04, 72], 5.0).is_none());
            assert!(
                m.handle(&[0x95, 0x00, 127], 6.0).is_none(),
                "RX3 pad packets must not route"
            );
        }
    }

    #[test]
    fn mixtrack_pro_fx_replays_two_decks_and_preserves_wire_direction() {
        use crate::midi::{mapped_input_acts, mapped_output_acts};
        use crate::midi_csv::TrialProfile::MixtrackProFx;

        let profile = MixtrackProFx.csv();
        for port in [
            "MIDIIN (Numark Mixtrack Pro FX)",
            "MixTrack Pro FX:MixTrack Pro FX MIDI 1 24:0",
        ] {
            let mut map = MidiMap::load(port, None, Some(profile)).unwrap();
            assert_eq!(map.rejected, 0);
            assert_eq!(map.live_inputs().count(), 56);
            assert_eq!(map.outputs.len(), 12);
            assert_eq!(jog_counts(port), 1024.0);
            for row in CsvFile::parse(profile).unwrap().rows() {
                assert!(mapped_input_acts(port, row), "input {}", row.name);
                assert!(mapped_output_acts(port, row), "output {}", row.name);
            }
            let names: Vec<_> = map
                .live_inputs()
                .map(|input| input.e.name.clone())
                .collect();
            map.tag_inputs(|name| names.iter().position(|n| n == name).unwrap() as u32 + 1);
            let check = |map: &mut MidiMap, msg: [u8; 3], name: &str, deck: u8, expected: Val| {
                let event = map.handle(&msg, 1.0).unwrap();
                assert_eq!(
                    (&*names[event.tag as usize - 1], event.deck, event.val),
                    (name, deck, expected)
                );
            };
            for n in 0..2 {
                let status = 0x90 + n;
                let cc = 0xb0 + n;
                let deck = n + 1;
                check(
                    &mut map,
                    [status, 0, 127],
                    "PlayPause",
                    deck,
                    Val::On(true, 127),
                );
                check(
                    &mut map,
                    [status - 0x10, 1, 80],
                    "Cue",
                    deck,
                    Val::On(false, 0),
                );
                check(
                    &mut map,
                    [status, 6, 127],
                    "JogTouch",
                    deck,
                    Val::On(true, 127),
                );
                check(
                    &mut map,
                    [cc, 6, 1],
                    "JogScratch",
                    deck,
                    Val::Jog {
                        delta: 1,
                        t_ms: 1.0,
                    },
                );
                check(
                    &mut map,
                    [cc, 6, 127],
                    "JogScratch",
                    deck,
                    Val::Jog {
                        delta: -1,
                        t_ms: 1.0,
                    },
                );
                check(
                    &mut map,
                    [0x9f, 2 + n, 127],
                    "Load",
                    deck,
                    Val::On(true, 127),
                );
                check(
                    &mut map,
                    [0x94 + n, 0x37, 127],
                    "LoopOut",
                    deck,
                    Val::On(true, 127),
                );
                assert!(map.handle(&[cc, 0x29, 64], 1.0).is_none());
                assert!(map.handle(&[cc, 0x09, 63], 1.0).is_none());
                check(
                    &mut map,
                    [cc, 0x29, 127],
                    "TempoSlider",
                    deck,
                    Val::Abs {
                        v: 8192,
                        lo: 0,
                        mid: 8192,
                        hi: 16383,
                    },
                );
                assert!(map.handle(&[cc, 0x09, 127], 1.0).is_none());
                check(
                    &mut map,
                    [cc, 0x29, 127],
                    "TempoSlider",
                    deck,
                    Val::Abs {
                        v: 0,
                        lo: 0,
                        mid: 8192,
                        hi: 16383,
                    },
                );
                let lamp = map.outputs_at(u16::from_be_bytes([status, 0]));
                assert_eq!(lamp.len(), 1);
                assert_eq!(map.led_message(&lamp[0], 0), [status, 0, 1]);
                assert_eq!(map.led_message(&lamp[0], 127), [status, 0, 127]);
            }
            check(&mut map, [0xbf, 0, 1], "Browse", 0, Val::Rel(1));
            check(&mut map, [0xbf, 0, 127], "Browse", 0, Val::Rel(-1));
            // A standalone user CSV does not opt into the built-in bank and paddle logic.
            assert!(map.handle(&[0x94, 0x14, 127], 1.0).is_none());
            assert!(map.handle(&[0xb8, 3, 2], 1.0).is_none());
        }
    }

    #[test]
    fn grv6_profile_decodes_shifted_pads_groove_controls_and_split_faders_on_each_layer() {
        let bytes = include_bytes!("midi/profiles/DDJ-GRV6.csv");
        let mut m = MidiMap::load("DDJ-GRV6", Some(bytes), None).unwrap();
        for n in 0..4_u8 {
            let pad = 0x97 + n * 2;
            for (status, note, name) in [
                (pad, 0x07, "PAD8_HotCue"),
                (pad + 1, 0x07, "PAD8_HotCue+Shift"),
                (pad, 0x13, "ActivePartDrums"),
                (pad, 0x17, "FXPartSelectDrumsOn"),
                (pad, 0x20, "PAD1_BeatJump"),
                (pad + 1, 0x26, "Parameter1Left_BeatJump"),
                (pad, 0x34, "PAD5_Sampler"),
                (pad + 1, 0x34, "PAD5_Sampler+Shift"),
                (pad, 0x47, "PAD8_Keyboard"),
                (pad + 1, 0x47, "Parameter1Right_Keyboard"),
                (pad, 0x57, "PAD8_PadFx1"),
                (pad + 1, 0x57, "PAD16_PadFx1"),
                (pad, 0x60, "PAD5_BeatLoop"),
                (pad, 0x70, "PAD1_KeyShift"),
                (pad + 1, 0x76, "Parameter1Left_KeyShift"),
                (0x90 + n, 0x2C, "DrumSwapBankA"),
                (0x90 + n, 0x30, "DrumTrans1_8"),
            ] {
                let code = u16::from_be_bytes([status, note]);
                assert_eq!(m.input_at(code).unwrap().name, name);
                let event = m.handle(&[status, note, 127], 1.0).unwrap();
                assert_eq!((event.deck, event.val), (n + 1, Val::On(true, 127)));
                let event = m.handle(&[status - 0x10, note, 64], 2.0).unwrap();
                assert_eq!((event.deck, event.val), (n + 1, Val::On(false, 0)));
                let out = m.outputs_at(code);
                assert_eq!(out.len(), 1);
                assert_eq!(m.led_message(&out[0], 127), [status, note, 127]);
                assert_eq!(m.led_message(&out[0], 0), [status, note, 0]);
            }
            for (cc, name) in [
                (0x00, "TempoSlider"),
                (0x13, "ChannelFader"),
                (0x12, "DrumSwapGain"),
            ] {
                let status = 0xB0 + n;
                assert_eq!(
                    m.input_at(u16::from_be_bytes([status, cc])).unwrap().name,
                    name
                );
                assert!(m.handle(&[status, cc, 64], 3.0).is_none());
                let event = m.handle(&[status, cc + 0x20, 1], 3.0).unwrap();
                assert_eq!((event.deck, event.val.position14()), (n + 1, Some(8193)));
            }
        }
    }

    #[test]
    fn ddj_grv6_transport_outer_jog_and_channel_fader_follow_published_codes() {
        let csv = b"@file,1,DDJ-GRV6\nPlayPause,,Button,900B,0,1,2,3,900B,0,1,2,3,Fast;,\nCue,,Button,900C,0,1,2,3,900C,0,1,2,3,Fast;,\nWheelPitchBend,,JogRotate,B021,0,1,2,3,,,,,,RO;,\nChannelFader,,KnobSliderHiRes,B013,0,1,2,3,,,,,,Fast;,\n";
        let mut m = MidiMap::load("DDJ-GRV6:DDJ-GRV6 MIDI 1 24:0", None, Some(csv)).unwrap();
        let play = m.handle(&[0x91, 0x0b, 127], 0.0).unwrap();
        assert_eq!((play.deck, play.val), (2, Val::On(true, 127)));
        let cue = m.handle(&[0x90, 0x0c, 0], 1.0).unwrap();
        assert_eq!((cue.deck, cue.val), (1, Val::On(false, 0)));
        let ring = m.handle(&[0xb0, 0x21, 65], 2.0).unwrap();
        assert_eq!(
            ring.val,
            Val::Jog {
                delta: 1,
                t_ms: 2.0
            }
        );
        assert!(m.handle(&[0xb0, 0x13, 65], 3.0).is_none());
        assert_eq!(
            m.handle(&[0xb0, 0x33, 3], 4.0).unwrap().val,
            Val::Abs {
                v: 8323,
                lo: 0,
                mid: 8192,
                hi: 16383
            }
        );
        let output = m.outputs_at(0x910b);
        assert_eq!(m.led_message(&output[0], 127), [0x91, 0x0b, 127]);
    }

    #[test]
    fn explicit_pad_family_preserves_pressure_and_led_encoding_after_export() {
        let csv = b"@file,1,Test Device\nPAD1_HotCue,,DdjRzPad,9700,,,,,9700,,,,,Fast;,\n";
        let mut m = MidiMap::load("Test Device", None, Some(csv)).unwrap();
        assert_eq!(
            m.handle(&[0x97, 0, 60], 0.0).unwrap().val,
            Val::Velocity(60)
        );
        let saved = m.save_text();
        assert!(saved.contains(",DdjRzPad,"));
        let restored = MidiMap::load("Test Device", None, Some(saved.as_bytes())).unwrap();
        assert_eq!(
            restored.led_message(&restored.outputs[0], 127),
            [0x97, 0, 121]
        );
    }

    #[test]
    fn high_resolution_indicators_use_paired_controllers_with_seven_bit_data() {
        let row = Row::parse(
            "JogPlayPauseIndicator,,JogIndicatorHiRes,,,,,,,BB00,,,,RO;Min=32;Max=16000;,",
        )
        .unwrap();
        let mut m = MidiMap::new("Test Device");
        m.add_row(&row, false, false);
        let mut out = m.outputs[0].clone();
        let pos = jog_ring14(180, &out.opts);
        assert_eq!(pos, 8032);
        assert_eq!(
            named_messages(&out, pos),
            Some(([0xbb, 0x00, 62], Some([0xbb, 0x10, 96])))
        );
        out.code = 0xbb70;
        assert!(named_messages(&out, pos).is_none());
        out.code = 0x9700;
        assert!(named_messages(&out, pos).is_none());
        out.kind = Kind::Indicator;
        out.code = 0xe001;
        assert_eq!(named_messages(&out, 42), Some(([0xe0, 1, 42], None)));
    }

    #[test]
    fn counts_sharing_a_millisecond_move_the_record_as_one_message() {
        // 2.5 ms of music per count. One message of 6 counts 10 ms after the last ...
        let mut single = Jog::new(720.0);
        single.touch(true, true);
        single.rotate(2, 0.0, true);
        let one = single.rotate(6, 10.0, true);
        // ... is the same movement as 2 + 4 counts that WinMM stamps with the same millisecond.
        let mut tied = Jog::new(720.0);
        tied.touch(true, true);
        tied.rotate(2, 0.0, true);
        tied.rotate(2, 10.0, true);
        assert_eq!(tied.rotate(4, 10.0, true), one);
        assert_eq!(one, JogOut::Scratch(1.5));
        assert_eq!(tied.idle_deadline_ms(), single.idle_deadline_ms());
        // The next interval starts from the shared timestamp.
        assert_eq!(tied.rotate(4, 20.0, true), single.rotate(4, 20.0, true));
    }

    #[test]
    fn valid_fast_packets_share_a_timestamp_without_losing_counts() {
        let mut jog = Jog::new(720.0); // 2.5 milliseconds of music per count.
        jog.touch(true, true);
        jog.rotate(1, 0.0, true);
        assert_eq!(jog.rotate(6, 1.0, true), JogOut::Scratch(8.0));
        // A bad packet must neither add movement nor erase movement already accepted.
        assert_eq!(jog.rotate(11, 1.0, true), JogOut::Nothing);
        assert_eq!(jog.rotate(6, 1.0, true), JogOut::Scratch(8.0));
        assert_eq!(jog.idle_deadline_ms(), Some(2.0));
        assert_eq!(jog.idle(2.0), JogOut::Scratch(8.0));
        // Both valid packets account for 30 ms of music, 8 in the initial interval.
        assert_eq!(jog.idle_deadline_ms(), Some(2.0 + 22.0 / 8.0));
    }

    #[test]
    fn backwards_jog_timestamp_restarts_the_interval_and_deadline() {
        let mut jog = Jog::new(720.0);
        jog.touch(true, true);
        jog.rotate(1, 100_000.0, true);
        assert_eq!(jog.rotate(6, 100_001.0, true), JogOut::Scratch(8.0));
        assert_eq!(jog.rotate(2, 1.0, true), JogOut::Scratch(5.0 / 56.0));
        assert_eq!(jog.idle_deadline_ms(), Some(57.0));
        assert_eq!(jog.rotate(1, 2.0, true), JogOut::Scratch(2.5));
        assert_eq!(jog.idle_deadline_ms(), Some(3.0));

        let mut jog = Jog::new(720.0);
        assert_ne!(jog.rotate(30, 100_000.0, false), JogOut::Bend(0.0));
        assert_eq!(jog.rotate(1, 1.0, false), JogOut::Bend(0.0));
        assert_eq!(jog.idle_deadline_ms(), Some(61.0));
    }

    #[test]
    fn platter_deadline_expires_each_scratch_interval_including_the_capped_tail() {
        let mut jog = Jog::new(720.0); // 2.5 milliseconds of music per count
        jog.touch(true, true);
        jog.rotate(1, 0.0, true);
        assert_eq!(jog.rotate(8, 1.0, false), JogOut::Scratch(8.0));
        assert_eq!(jog.idle_deadline_ms(), Some(2.0));
        assert_eq!(jog.idle(1.5), JogOut::Nothing);
        assert_eq!(jog.idle(2.0), JogOut::Scratch(8.0));
        assert_eq!(jog.idle_deadline_ms(), Some(3.5));
        assert_eq!(jog.idle(3.5), JogOut::Scratch(0.0));
        assert_eq!(jog.idle_deadline_ms(), None);
        assert_eq!(jog.touch(false, true), JogOut::Release);
        jog.rotate(50, 100.0, false);
        assert_eq!(jog.idle_deadline_ms(), Some(160.0));
        assert_eq!(jog.idle(160.0), JogOut::Bend(0.0));
        assert_eq!(jog.idle_deadline_ms(), None);

        jog.touch(true, true);
        for i in 0..1000 {
            jog.rotate(8, f64::from(i), true);
        }
        assert_eq!(jog.idle(1000.0), JogOut::Scratch(8.0));
        assert_eq!(jog.idle(1056.0), JogOut::Scratch(0.0));
    }

    #[test]
    fn jog_search_uses_signed_steps_and_limits_repetition_to_five_per_second() {
        let mut scan = Scan::default();
        assert_eq!(scan.value(1, 100.0, 2.5), Some(0.666));
        assert_eq!(scan.value(1, 299.0, 2.5), None);
        assert_eq!(scan.value(-63, 300.0, 2.5), Some(-24.0));
        assert_eq!(scan.value(0, 550.0, 2.5), None);
        assert_eq!(
            scan.value(1, 5.0, 2.5),
            Some(12.0),
            "device clock restarted"
        );
    }

    #[test]
    fn button_and_pad_rows() {
        let mut m = map(&[
            "PlayPause,PlayPause,Button,900B,0,1,,,900B,0,1,,,Fast;Priority=50,",
            "Sync,Sync,Button,9058,0,1,,,,,,,,,",
            "PAD1_HotCue,PAD1,Pad,9000,7,9,,,9000,7,9,,,Fast,",
        ]);
        let e = m.handle(&[0x90, 0x0B, 0x7F], 0.0).unwrap();
        assert_eq!((e.deck, e.val, e.fast), (1, Val::On(true, 127), true));
        assert_eq!(
            m.handle(&[0x91, 0x0B, 0x00], 0.0).unwrap().val,
            Val::On(false, 0)
        );
        assert_eq!(m.handle(&[0x91, 0x0B, 0x00], 0.0).unwrap().deck, 2);
        // Without Fast the row is not handled on the worker.
        assert!(!m.handle(&[0x90, 0x58, 0x7F], 0.0).unwrap().fast);
        // A real Note Off releases (recordbox's own addition).
        assert_eq!(
            m.handle(&[0x80, 0x0B, 0x40], 0.0).unwrap().val,
            Val::On(false, 0)
        );
        // Pads sit on channels 8 and 10 for decks 1 and 2.
        let p = m.handle(&[0x97, 0x00, 0x7F], 0.0).unwrap();
        assert_eq!((p.deck, p.val), (1, Val::On(true, 127)));
        assert_eq!(m.handle(&[0x99, 0x00, 0x00], 0.0).unwrap().deck, 2);
        // Unmapped codes, short messages and SysEx find nothing.
        assert!(m.handle(&[0x90, 0x0C, 0x7F], 0.0).is_none());
        assert!(m.handle(&[0x90, 0x0B], 0.0).is_none());
        assert!(m.handle(&[0xF0, 0x00, 0x40, 0x05, 0xF7], 0.0).is_none());
        // One code, one function: a second row for a code already taken is not registered.
        let mut m = map(&["A,A,Button,9001,,,,,,,,,,,", "B,B,Button,9001,,,,,,,,,,,"]);
        assert_eq!(m.rejected, 1);
        assert_eq!(m.input_at(0x9001).unwrap().name, "A");
        assert!(m.handle(&[0x90, 0x01, 1], 0.0).is_some());
    }

    #[test]
    fn pressure_pads_of_the_rz_and_rx_families() {
        let mut m = MidiMap::new("DDJ-FLX10");
        assert_eq!(m.family, PadFamily::Rx);
        m.add_row(
            &Row::parse("PAD1_HotCue,PAD1,Pad,9000,7,,,,9000,7,,,,Fast,").unwrap(),
            false,
            false,
        );
        assert_eq!(
            m.handle(&[0x97, 0x00, 127], 0.0).unwrap().val,
            Val::On(true, 127)
        );
        assert_eq!(
            m.handle(&[0x97, 0x00, 60], 0.0).unwrap().val,
            Val::Velocity(60)
        );
        assert_eq!(
            m.handle(&[0x97, 0x00, 0], 0.0).unwrap().val,
            Val::On(false, 0)
        );
        assert_eq!(pad_family("DDJ-RZX"), PadFamily::Rz);
        assert_eq!(pad_family("PIONEER DDJ-SX2"), PadFamily::Sx2);
        assert_eq!(pad_family("DDJ-SZ"), PadFamily::Sz);
        assert_eq!(pad_family("DDJ-FLX4"), PadFamily::Sx);
        assert_eq!(pad_family("Launchpad Mini"), PadFamily::Sx);
    }

    #[test]
    fn led_values_per_family_and_for_button_rows() {
        // RZ: 127 becomes 121 and 57 becomes 64.
        assert_eq!(
            [
                pad_led(PadFamily::Rz, 127),
                pad_led(PadFamily::Rz, 57),
                pad_led(PadFamily::Rz, 30)
            ],
            [121, 64, 30]
        );
        // RX: the codes 31..41.
        let rx: Vec<u8> = (30..=42).map(|v| pad_led(PadFamily::Rx, v)).collect();
        assert_eq!(rx, vec![30, 32, 34, 35, 36, 36, 37, 38, 39, 40, 42, 42, 42]);
        // SZ: values above 64 are off. SX2: the same, with the RX remap. SX: on or off.
        assert_eq!(
            [pad_led(PadFamily::Sz, 64), pad_led(PadFamily::Sz, 65)],
            [64, 0]
        );
        assert_eq!(
            [pad_led(PadFamily::Sx2, 31), pad_led(PadFamily::Sx2, 127)],
            [32, 0]
        );
        assert_eq!(
            [
                pad_led(PadFamily::Sx, 127),
                pad_led(PadFamily::Sx, 5),
                pad_led(PadFamily::Sx, 63),
                pad_led(PadFamily::Sx, 0),
                pad_led(PadFamily::Sx, 100)
            ],
            [127, 127, 0, 0, 0]
        );
        // A Button row: 127 / 0, or its Max / Min ("Button(for Pad)").
        let plain = Opts::default();
        assert_eq!(
            [
                button_led(127, &plain),
                button_led(0, &plain),
                button_led(1, &plain),
                button_led(63, &plain)
            ],
            [127, 0, 127, 0]
        );
        let pad = Opts {
            min: 3,
            max: 45,
            ..Default::default()
        };
        assert_eq!([button_led(127, &pad), button_led(0, &pad)], [45, 3]);
        let m = map(&["PlayPause,PlayPause,Button,900B,0,1,,,900B,0,1,,,,"]);
        let out = m.outputs.iter().find(|o| o.deck == 2).unwrap();
        assert_eq!(m.led_message(out, 127), [0x91, 0x0B, 127]);
        assert_eq!(m.led_message(out, 0), [0x91, 0x0B, 0]);
        // The jog ring: offset + steps x angle / 360.
        let ring = Opts {
            min: 1,
            max: 72,
            ..Default::default()
        };
        assert_eq!(
            [
                jog_ring(0, &ring),
                jog_ring(180, &ring),
                jog_ring(359, &ring),
                jog_ring(360, &ring),
                jog_ring(-1, &ring)
            ],
            [1, 37, 72, 0, 0]
        );
    }

    #[test]
    fn seven_bit_and_value_scaling() {
        // A KnobSlider without Min / Max spans 0..16383 with 64 at the centre, 8192.
        let mut m = map(&[
            "Gain,Trim,KnobSlider,B004,0,1,,,,,,,,,",
            "X,X,KnobSlider,B005,,,,,,,,,,Max=127,",
            "NeedleSearch,Needle,Value,B003,0,1,,,,,,,,Max=16383,",
            "V,V,Value,B006,,,,,,,,,,,",
            "W,W,Value,B007,,,,,,,,,,Min=1;Max=72,",
            "R,R,RawValue,B008,,,,,,,,,,,",
        ]);
        let v = |m: &mut MidiMap, cc: u8, b: u8| match m.handle(&[0xB0, cc, b], 0.0).unwrap().val {
            Val::Abs { v, .. } => v,
            Val::Raw(b) => b as i32,
            x => panic!("{x:?}"),
        };
        assert_eq!(
            [
                v(&mut m, 4, 0),
                v(&mut m, 4, 1),
                v(&mut m, 4, 63),
                v(&mut m, 4, 64),
                v(&mut m, 4, 65),
                v(&mut m, 4, 127)
            ],
            [0, 128, 8064, 8192, 8322, 16383]
        );
        assert_eq!(m.handle(&[0xB0, 4, 64], 0.0).unwrap().val.unit(), Some(0.5));
        assert_eq!(
            m.handle(&[0xB0, 4, 127], 0.0).unwrap().val.unit(),
            Some(1.0)
        );
        assert_eq!(m.handle(&[0xB0, 4, 0], 0.0).unwrap().val.unit(), Some(0.0));
        // With Max=127 the byte passes.
        for b in [0u8, 1, 63, 64, 65, 100, 127] {
            assert_eq!(v(&mut m, 5, b), b as i32);
            assert_eq!(
                v(&mut m, 6, b),
                b as i32,
                "a Value row is 0..127 by default"
            );
        }
        // The needle strip: Max=16383.
        assert_eq!(
            [v(&mut m, 3, 0), v(&mut m, 3, 64), v(&mut m, 3, 127)],
            [0, 8192, 16383]
        );
        // Min=1, Max=72: half span 36.
        assert_eq!(
            [
                v(&mut m, 7, 0),
                v(&mut m, 7, 32),
                v(&mut m, 7, 64),
                v(&mut m, 7, 127)
            ],
            [1, 19, 37, 72]
        );
        assert_eq!(v(&mut m, 8, 99), 99);
    }

    #[test]
    fn fourteen_bit_pairs() {
        let mut m = map(&[
            "TempoSlider,Tempo,KnobSliderHiRes,B000,0,1,,,,,,,,Fast,",
            "CrossFader,CrossFader,KnobSliderHiRes,B61F,,,,,,,,,,Fast,",
        ]);
        // The MSB alone gives nothing; the LSB completes the value.
        assert!(m.handle(&[0xB0, 0x00, 0x40], 0.0).is_none());
        let e = m.handle(&[0xB0, 0x20, 0x00], 0.0).unwrap();
        assert_eq!(
            (e.deck, e.val),
            (
                1,
                Val::Abs {
                    v: 8192,
                    lo: 0,
                    mid: 8192,
                    hi: 16383
                }
            )
        );
        assert!(m.handle(&[0xB1, 0x00, 0x7F], 0.0).is_none());
        assert_eq!(
            m.handle(&[0xB1, 0x20, 0x7F], 0.0).unwrap().val.unit(),
            Some(1.0)
        );
        // On either deck, repeated fine updates replace the low seven bits.
        for (status, fine, expected) in [
            (0xB1, 0, 16256),
            (0xB0, 63, 8255),
            (0xB0, 1, 8193),
            (0xB1, 4, 16260),
        ] {
            assert_eq!(
                m.handle(&[status, 0x20, fine], 0.0).unwrap().val,
                Val::Abs {
                    v: expected,
                    lo: 0,
                    mid: 8192,
                    hi: 16383
                }
            );
        }
        // A separate control cannot inherit coarse bytes from another row.
        assert!(m.handle(&[0xB6, 0x3F, 7], 0.0).is_none());
        m.handle(&[0xB6, 0x1F, 0x01], 0.0);
        assert_eq!(
            m.handle(&[0xB6, 0x3F, 0x01], 0.0).unwrap().val,
            Val::Abs {
                v: 129,
                lo: 0,
                mid: 8192,
                hi: 16383
            }
        );
        assert_eq!(
            m.handle(&[0xB6, 0x3F, 0x02], 0.0).unwrap().val,
            Val::Abs {
                v: 130,
                lo: 0,
                mid: 8192,
                hi: 16383
            }
        );
        // The row is refused when either of its two codes is taken.
        let m = map(&[
            "A,A,Button,B020,,,,,,,,,,,",
            "T,T,KnobSliderHiRes,B000,,,,,,,,,,,",
        ]);
        assert_eq!(m.rejected, 1);
        assert!(m.input_at(0xB000).is_none());
    }

    #[test]
    fn relative_encoders() {
        // First stage: both encodings.
        assert_eq!(
            [
                rotary_steps(1),
                rotary_steps(30),
                rotary_steps(127),
                rotary_steps(98),
                rotary_steps(65),
                rotary_steps(94),
                rotary_steps(63),
                rotary_steps(34)
            ],
            [1, 30, -1, -30, 1, 30, -1, -30]
        );
        assert_eq!(
            [
                rotary_steps(0),
                rotary_steps(31),
                rotary_steps(64),
                rotary_steps(97)
            ],
            [0, 31, 64, 97]
        );
        // Acceleration, base 2.22: 1 -> 1, 2 -> 2, 3 -> 4, 4 -> 10, 5 -> 24, 6 -> 30 (the cap).
        let acc: Vec<i32> = (1..=6).map(|n| rotary_accel(n, -1)).collect();
        assert_eq!(acc, vec![1, 2, 4, 10, 24, 30]);
        let back: Vec<i32> = (1..=6).map(|n| rotary_accel(-n, -1)).collect();
        assert_eq!(back, vec![-1, -2, -4, -10, -24, -29]);
        // Value=130: base 1.3. Value=0: no acceleration.
        assert_eq!(
            [
                rotary_accel(3, 130),
                rotary_accel(10, 130),
                rotary_accel(-3, 130)
            ],
            [1, 10, -1]
        );
        assert_eq!([rotary_accel(5, 0), rotary_accel(-5, 0)], [5, -5]);
        let mut m = map(&[
            "Browse,Browse,Rotary,B640,,,,,,,,,,,",
            "K,K,RotaryAsKnob,B641,,,,,,,,,,Value=2048,",
            "L,L,RotaryAsKnob,B642,,,,,,,,,,,",
        ]);
        assert_eq!(m.handle(&[0xB6, 0x40, 1], 0.0).unwrap().val, Val::Rel(1));
        assert_eq!(
            m.handle(&[0xB6, 0x40, 0x7F], 0.0).unwrap().val,
            Val::Rel(-1)
        );
        assert_eq!(m.handle(&[0xB6, 0x40, 3], 0.0).unwrap().val, Val::Rel(4));
        // RotaryAsKnob: Value is the range and the knob starts in the middle.
        let abs = |m: &mut MidiMap, cc: u8, b: u8| match m.handle(&[0xB6, cc, b], 0.0).unwrap().val
        {
            Val::Abs { v, .. } => v,
            x => panic!("{x:?}"),
        };
        assert_eq!(abs(&mut m, 0x41, 0), 8191);
        assert_eq!(abs(&mut m, 0x41, 1), (1025.0 * 16383.0 / 2048.0) as i32);
        assert_eq!(abs(&mut m, 0x41, 127), 8191);
        for _ in 0..40 {
            abs(&mut m, 0x41, 63);
        }
        assert_eq!(abs(&mut m, 0x41, 63), 16383);
        // Default range 127, start 64.
        assert_eq!(abs(&mut m, 0x42, 0), (64.0 * 16383.0 / 127.0) as i32);
        for _ in 0..3 {
            abs(&mut m, 0x42, 64);
        }
        assert_eq!(abs(&mut m, 0x42, 64), 0);
    }

    #[test]
    fn hires_input_ignores_orphan_lsb_until_this_rows_msb_arrives() {
        let entries = [
            "TempoSlider,Tempo,Slider,B009,,,,,,,,,,,",
            "ChannelFader,Fader,KnobSliderHiRes,B10A,,,,,,,,,,,",
        ];
        let mut m = map(&entries);
        let packet = |status, cc, value| [status, cc, value];
        assert!(m.handle(&packet(0xB0, 0x29, 127), 0.0).is_none());
        assert!(m.handle(&packet(0xB0, 0x09, 64), 1.0).is_none());
        assert!(
            m.handle(&packet(0xB1, 0x2a, 127), 2.0).is_none(),
            "another row cannot borrow the MSB"
        );
        assert_eq!(
            m.handle(&packet(0xB0, 0x29, 3), 3.0)
                .unwrap()
                .val
                .position14(),
            Some(8195)
        );
        assert_eq!(
            m.handle(&packet(0xB0, 0x29, 9), 4.0)
                .unwrap()
                .val
                .position14(),
            Some(8201)
        );
        let mut new_map = map(&entries);
        assert!(new_map.handle(&packet(0xB0, 0x29, 9), 5.0).is_none());
    }

    #[test]
    fn malformed_hires_packets_cannot_mutate_a_paired_control() {
        let mut m = map(&["TempoSlider,Tempo,Slider,B009,,,,,,,,,,,"]);
        let mut send = |cc, value| m.handle(&[0xB0, cc, value], 0.0);
        assert!(send(0x09, 255).is_none());
        assert!(send(0x29, 12).is_none(), "invalid MSB cannot start a pair");
        assert!(send(0x09, 64).is_none());
        assert!(send(0x29, 255).is_none());
        assert_eq!(send(0x29, 3).unwrap().val.position14(), Some(8195));
        assert!(send(0x09, 128).is_none());
        assert_eq!(send(0x29, 127).unwrap().val.position14(), Some(8319));
    }

    #[test]
    fn input_reset_requires_a_new_coarse_byte_without_erasing_mappings() {
        let mut m = map(&[
            "TempoSlider,Tempo,Slider,B009,,,,,,,,,,,",
            "ChannelFader,Fader,KnobSliderHiRes,B10A,,,,,,,,,,,",
            "CrossFader,Crossfader,KnobSlider,B015,,,,,,,,,,,",
        ]);
        m.tag_inputs(|name| match name {
            "TempoSlider" => 1,
            "ChannelFader" => 2,
            _ => 3,
        });
        assert!(m.handle(&[0xB0, 0x09, 120], 0.0).is_none());
        assert!(m.handle(&[0xB1, 0x0A, 1], 0.0).is_none());
        assert_eq!(
            m.handle(&[0xB1, 0x2A, 127], 1.0).unwrap().val.position14(),
            Some(255)
        );
        m.reset_transient_input();
        assert!(m.handle(&[0xB0, 0x29, 63], 2.0).is_none());
        assert!(m.handle(&[0xB1, 0x2A, 63], 2.0).is_none());
        assert_eq!(
            m.handle(&[0xB0, 0x15, 64], 2.0).unwrap().tag,
            3,
            "a seven-bit control still reports without a partner byte"
        );
        assert!(m.handle(&[0xB0, 0x09, 64], 3.0).is_none());
        let event = m.handle(&[0xB0, 0x29, 9], 4.0).unwrap();
        assert_eq!(event.tag, 1);
        assert_eq!(event.val.position14(), Some(8201));
        assert!(
            m.handle(&[0xB1, 0x2A, 9], 4.0).is_none(),
            "rows own their coarse state"
        );
    }

    #[test]
    fn needle_steps_keep_native_boundary_values_and_custom_map_endpoints() {
        let native = |v| {
            Val::Abs {
                v,
                lo: 0,
                mid: 8192,
                hi: 16383,
            }
            .needle_step()
        };
        assert_eq!(
            [native(0), native(982), native(983), native(16383)],
            [Some(0), Some(23), Some(24), Some(400)]
        );
        assert_eq!(Val::Raw(127).needle_step(), Some(400));
        assert_eq!(
            Val::Abs {
                v: 64,
                lo: 0,
                mid: 64,
                hi: 127
            }
            .needle_step(),
            Some(200)
        );
    }

    #[test]
    fn jog_rows() {
        let mut m = map(&[
            "JogScratch,JogScratch,JogRotate,B022,0,1,,,,,,,,RO,",
            "JogSearch,JogSearch,Difference,B029,0,1,,,,,,,,RO,",
            "JogTouch,JogTouch,JogTouch,9036,0,1,,,,,,,,RO,",
        ]);
        let e = m.handle(&[0xB0, 0x22, 0x41], 12.5).unwrap();
        assert_eq!(
            (e.val, e.fast),
            (
                Val::Jog {
                    delta: 1,
                    t_ms: 12.5
                },
                true
            )
        );
        assert_eq!(
            m.handle(&[0xB1, 0x22, 0x3E], 0.0).unwrap().val,
            Val::Jog {
                delta: -2,
                t_ms: 0.0
            }
        );
        assert_eq!(
            m.handle(&[0xB0, 0x29, 0x45], 3.0).unwrap().val,
            Val::Jog {
                delta: 5,
                t_ms: 3.0
            }
        );
        // Touch: exactly 127 is on.
        assert_eq!(
            m.handle(&[0x90, 0x36, 0x7F], 0.0).unwrap().val,
            Val::On(true, 127)
        );
        assert_eq!(
            m.handle(&[0x90, 0x36, 0x40], 0.0).unwrap().val,
            Val::On(false, 0x40)
        );
        // The DDJ-REV7's absolute platter: the shortest way round, with its own timestamp.
        let mut m = map(&[
            "JogScratch,Jog,JogRotateAbsPos,B022,0,,,,,,,,,RO,",
            "JogTimestamp,JogTimestamp,JogTimestamp,E0,0,,,,,,,,,RO,",
        ]);
        assert!(m.handle(&[0xB0, 0x22, 120], 0.0).is_none());
        assert!(m.handle(&[0xE0, 0x10, 0x01], 0.0).is_none());
        assert_eq!(
            m.handle(&[0xB0, 0x22, 2], 0.0).unwrap().val,
            Val::Jog {
                delta: 10,
                t_ms: 144.0 * 0.0004
            }
        );
        assert_eq!(
            m.handle(&[0xB0, 0x22, 126], 0.0).unwrap().val,
            Val::Jog {
                delta: -4,
                t_ms: 144.0 * 0.0004
            }
        );
    }

    #[test]
    fn absolute_jog_clock_wraps_and_the_bend_window_keeps_only_recent_motion() {
        let mut m = map(&[
            "JogPitchBend,,JogRotateAbsPos,B022,0,,,,,,,,,RO,",
            "JogTimestamp,,JogTimestamp,E0,0,,,,,,,,,RO,",
        ]);
        let mut jog = Jog::new(2048.0);
        for step in 0..300_u32 {
            // Eight ms between samples spans at least one full 14-bit timer cycle.
            let ticks = (1000 + step * 20_000) & 0x3fff;
            let host_ms = f64::from(step) * 8.0;
            m.handle(&[0xe0, (ticks & 127) as u8, (ticks >> 7) as u8], host_ms);
            let position = m.handle(&[0xb0, 0x22, (step % 128) as u8], host_ms);
            if step == 0 {
                continue;
            }
            let Val::Jog { delta, t_ms } = position.unwrap().val else {
                panic!("expected a jog")
            };
            assert!((t_ms - (host_ms + 0.4)).abs() < 1e-8);
            jog.rotate(delta, t_ms, false);
            assert!(
                jog.window.len() <= 8,
                "expired timestamps survived a clock rollover"
            );
        }
    }

    #[test]
    fn user_parameter_overrides_survive_export_without_copying_factory_settings() {
        let make = |name, value, comment| {
            Row::new(
                name,
                "",
                Kind::Parameter,
                [None; 5],
                [None; 5],
                Opts {
                    value,
                    ..Opts::default()
                },
                comment,
            )
            .line()
        };
        let factory = format!(
            "@file,1,Test Device\r\n{}\r\n{}\r\n",
            make("MidiOutInterval", 2, "factory"),
            make("FactoryOnly", 30, "not a user override"),
        );
        let user = format!(
            "@file,1,Test Device\r\n{}\r\n{}\r\n{}\r\n",
            make("MidiOutInterval", 4, "older setting"),
            make("MidiOutInterval", 9, "USB timing"),
            make("JogIndicatorInterval", 25, "calibrated refresh"),
        );
        let map = MidiMap::load(
            "Test Device",
            Some(factory.as_bytes()),
            Some(user.as_bytes()),
        )
        .unwrap();
        assert_eq!(map.out_interval_ms(), 9);
        let exported = map.save_text();
        crate::midi_csv::validate_export("Test Device", exported.as_bytes()).unwrap();
        assert!(!exported.contains("FactoryOnly") && !exported.contains("older setting"));
        assert_eq!(exported.matches("MidiOutInterval").count(), 1);
        assert!(exported.contains("USB timing"));
        let restored = MidiMap::load(
            "Test Device",
            Some(factory.as_bytes()),
            Some(exported.as_bytes()),
        )
        .unwrap();
        assert_eq!(restored.params, map.params);
        assert_eq!(restored.save_text(), exported);
    }

    #[test]
    fn parameters_and_the_users_file_on_top() {
        let factory = b"@file,1,Test Device\r\nMidiOutInterval,MidiOutInterval,Parameter,FFF3,,,,,,,,,,Value=4,\r\nPlayPause,PlayPause,Button,900B,0,1,,,900B,0,1,,,Fast,\r\nCue,Cue,Button,900C,0,1,,,,,,,,Fast,\r\n";
        let m = MidiMap::load("Test Device", Some(factory), None).unwrap();
        assert_eq!(m.out_interval_ms(), 4);
        assert_eq!(MidiMap::new("x").out_interval_ms(), 1);
        // The user's row replaces the factory entry for its code; a NoFunction row switches a
        // factory control off.
        let user = b"@file,1,Test Device\r\nNoFunction,PlayPause,Button,,900B,,,,,,,,,,\r\nPlayPause,PlayPause,Button,,900C,,,,,,,,,Fast;,\r\n";
        let mut m = MidiMap::load("Test Device", Some(factory), Some(user)).unwrap();
        assert_eq!(m.input_at(0x900B).unwrap().name, NO_FUNCTION);
        assert_eq!(m.input_at(0x900C).unwrap().name, "PlayPause");
        assert_eq!(m.input_at(0x910C).unwrap().name, "Cue");
        m.tag_inputs(|n| (n == "PlayPause") as u32);
        assert_eq!(m.handle(&[0x90, 0x0C, 1], 0.0).unwrap().tag, 1);
        assert_eq!(m.handle(&[0x90, 0x0B, 1], 0.0).unwrap().tag, 0);
        // A file of another device, or one that is no mapping file, is refused.
        assert!(MidiMap::load("Other", None, Some(user)).is_err());
        assert!(MidiMap::load("Test Device", None, Some(b"hello")).is_err());
        // Only the user's rows are saved.
        let saved = m.save_text();
        assert_eq!(saved, "@file,1,Test Device\r\nNoFunction,PlayPause,Button,,900B,,,,,,,,,,\r\nPlayPause,PlayPause,Button,,900C,,,,,,,,,Fast;,\r\n");
        // Dual rows know the other deck's code.
        let m = map(&["Load,Load,Button,9046,0,1,2,3,,,,,,Dual,"]);
        let peer = |c: u16| m.live_inputs().find(|i| i.e.code == c).unwrap().peer;
        assert_eq!(
            [peer(0x9046), peer(0x9146), peer(0x9246), peer(0x9346)],
            [Some(0x9246), Some(0x9346), Some(0x9046), Some(0x9146)]
        );
    }

    fn row(name: &str, deck: u8, kind: Kind) -> LearnEntry {
        LearnEntry {
            name: name.into(),
            deck,
            kind,
            min: -1,
            max: -1,
            comment: String::new(),
        }
    }

    #[test]
    fn responsive_nudges_reverse_immediately_stay_bounded_and_release() {
        let mut j = Jog::new(128.0);
        assert!(
            matches!(j.rotate_with_nudge(1, 0.0, false, true), JogOut::Bend(x) if x > 0.0 && x < 0.01)
        );
        assert!(
            matches!(j.rotate_with_nudge(-1, 1.0, false, true), JogOut::Bend(x) if x < 0.0 && x > -0.01)
        );
        for _ in 0..256 {
            assert!(
                matches!(j.rotate_with_nudge(-63, 2.0, false, true), JogOut::Bend(x) if (-0.08..0.0).contains(&x))
            );
        }
        assert!(j.window.len() <= 64);
        assert_eq!(j.rotate_with_nudge(0, 61.0, false, true), JogOut::Nothing);
        assert_eq!(j.idle(62.0), JogOut::Bend(0.0));
    }

    #[test]
    fn rmx_stock_wheels_follow_the_port_channel_and_existing_overrides_win() {
        use crate::midi_csv::TrialProfile::ConsoleRmx;
        let port = "2- Hercules DJ Console Rmx MIDI";
        let base = ConsoleRmx.csv();
        let mut stock = MidiMap::load(port, Some(base), None).unwrap();
        for status in 0xb0..=0xbf {
            for (cc, deck) in [(0x2f, 1), (0x30, 2)] {
                for (value, delta) in [(0, 0), (1, 1), (0x3f, 63), (0x40, -64), (0x7f, -1)] {
                    let ev = stock.handle(&[status, cc, value], 18.0).unwrap();
                    assert_eq!((ev.deck, ev.val), (deck, Val::Jog { delta, t_ms: 18.0 }));
                }
            }
        }
        assert!(
            stock.input_at(0xb02f).is_none(),
            "channel fallback is not a stored map row"
        );
        assert!(
            stock.handle(&[0xb0, 0x0b, 127], 0.0).is_none(),
            "buttons do not gain aliases"
        );
        assert!(
            stock.handle(&[0x90, 0x2f, 127], 0.0).is_none(),
            "no fake platter touch"
        );
        assert!(stock.handle(&[0xb0, 0x2f, 128], 0.0).is_none());
        let mut unrelated = MidiMap::load("Generic Jog Test", Some(base), None).unwrap();
        assert!(unrelated.handle(&[0xb0, 0x2f, 1], 0.0).is_none());

        let centre = row("LearnJogCentered", 1, Kind::JogRotate);
        let mut own = MidiMap::new(port);
        own.change_input(&centre, None, Some(0xb02f), &|_| true)
            .unwrap();
        own.change_input(
            &row(NO_FUNCTION, 2, Kind::Button),
            None,
            Some(0xb030),
            &|_| true,
        )
        .unwrap();
        let saved = own.save_text();
        let mut map = MidiMap::load(port, Some(base), Some(saved.as_bytes())).unwrap();
        assert_eq!(
            map.save_text(),
            saved,
            "do not rewrite existing user calibration"
        );
        for (value, expected_sign) in [(1, 1.0), (0x7f, -1.0)] {
            let mut jog = Jog::new(jog_counts(port));
            for step in 0..4 {
                let ev = map
                    .handle(&[0xb0, 0x2f, value], f64::from(step * 10))
                    .unwrap();
                let Val::Jog { delta, t_ms } = ev.val else {
                    panic!("not a jog")
                };
                assert_eq!(f64::from(delta), expected_sign);
                if step == 3 {
                    assert!(
                        matches!(jog.rotate(delta, t_ms, false), JogOut::Bend(v) if v.signum() == expected_sign)
                    );
                } else {
                    let _ = jog.rotate(delta, t_ms, false);
                }
            }
            assert_eq!(jog.idle(95.0), JogOut::Bend(0.0));
        }
        let suppressed = map.handle(&[0xb0, 0x30, 1], 0.0).unwrap();
        assert_eq!(
            suppressed.val,
            Val::On(true, 1),
            "an exact NoFunction is not replaced by the stock jog"
        );
    }

    #[test]
    fn rmx_learn_accepts_negative_motion_and_ignores_neutral_on_nondefault_channels() {
        let port = "MIDIIN (Hercules DJ Console Rmx MIDI)";
        for command in [
            "LearnJogCentered",
            "LearnJogSigned",
            "LearnJogSeekCentered",
            "LearnJogSeekSigned",
        ] {
            assert_eq!(
                learn_jog_code_for_port(port, command, [0xb0, 0x2f, 0]),
                None
            );
            assert_eq!(
                learn_jog_code_for_port(port, command, [0xb0, 0x2f, 0x40]),
                Some(0xb02f)
            );
            assert_eq!(
                learn_jog_code_for_port(port, command, [0xbf, 0x30, 0x7f]),
                Some(0xbf30)
            );
        }
        assert_eq!(
            learn_jog_code_for_port("DJ Console Rmx2", "LearnJogCentered", [0xb0, 0x2f, 0x40]),
            None
        );
    }

    #[test]
    fn starlight_touch_and_signed_wheels_follow_the_mixxx_script() {
        let port = "Hercules DJControl Starlight";
        let profile = crate::midi_csv::trial_profile(port).unwrap();
        let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
        // DJCStarlight._scratchEnable: 248 counts per turn.
        assert_eq!(jog_counts(port), 248.0);
        for deck in 1..=2u8 {
            assert_eq!(
                map.handle(&[0x90 + deck, 8, 127], 0.0).unwrap().val,
                Val::On(true, 127)
            );
            for (cc, name) in [(9, "JogPitchBend"), (10, "JogScratch")] {
                assert_eq!(
                    map.input_at(u16::from_be_bytes([0xb0 + deck, cc]))
                        .unwrap()
                        .name,
                    name
                );
                // 0x01 is one step clockwise and 0x7F one step back.
                for (value, delta) in [(1, 1), (127, -1)] {
                    let ev = map.handle(&[0xb0 + deck, cc, value], 1.0).unwrap();
                    assert_eq!(ev.deck, deck);
                    assert!(
                        matches!(ev.val, Val::Jog { delta: d, .. } if d == delta),
                        "{cc} {value}"
                    );
                }
            }
        }
        // The SHIFT wheel and touch on channels 4 and 5 stay with MIDI Learn.
        assert!(map.handle(&[0xb4, 10, 1], 2.0).is_none());
        assert!(map.handle(&[0x94, 8, 127], 2.0).is_none());
    }

    #[test]
    fn inpulse_500_emits_separate_signed_rim_and_platter_motion() {
        let port = "Hercules DJControl Inpulse 500";
        let profile = crate::midi_csv::trial_profile(port).unwrap();
        let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
        assert_eq!(jog_counts(port), 720.0);
        for deck in 1..=2 {
            assert_eq!(
                map.handle(&[0x90 + deck, 8, 127], 0.0).unwrap().val,
                Val::On(true, 127)
            );
            for (cc, name) in [(9, "JogPitchBend"), (10, "JogScratch")] {
                assert_eq!(
                    map.input_at(u16::from_be_bytes([0xb0 + deck, cc]))
                        .unwrap()
                        .name,
                    name
                );
                let ev = map.handle(&[0xb0 + deck, cc, 127], 1.0).unwrap();
                assert_eq!(
                    (ev.deck, ev.val),
                    (
                        deck,
                        Val::Jog {
                            delta: -1,
                            t_ms: 1.0
                        }
                    )
                );
                let ev = map.handle(&[0xb0 + deck, cc, 1], 2.0).unwrap();
                assert_eq!(
                    (ev.deck, ev.val),
                    (
                        deck,
                        Val::Jog {
                            delta: 1,
                            t_ms: 2.0
                        }
                    )
                );
                assert!(map.handle(&[0xb3 + deck, cc, 1], 2.0).is_none());
            }
            assert_eq!(
                map.handle(&[0x80 + deck, 8, 64], 3.0).unwrap().val,
                Val::On(false, 0)
            );
        }
    }

    #[test]
    fn learned_jog_formats_reject_unrelated_packets_and_survive_reload() {
        assert_eq!(learn_jog_code("LearnJogCentered", [0x90, 6, 127]), None);
        assert_eq!(learn_jog_code("LearnJogCentered", [0xb0, 6, 64]), None);
        assert_eq!(learn_jog_code("LearnJogSigned", [0xb0, 6, 0]), None);
        assert_eq!(learn_jog_code("LearnJogSigned", [0xb0, 6, 128]), None);
        assert_eq!(learn_jog_code("LearnJogTouch", [0x80, 6, 127]), None);
        assert_eq!(learn_jog_code("LearnJogTouch", [0x90, 6, 0]), None);

        let mut map = MidiMap::new("Generic Jog Test");
        for (name, kind, message, deck) in [
            ("LearnJogCentered", Kind::JogRotate, [0xb0, 6, 65], 1),
            ("LearnJogSigned", Kind::JogRotate, [0xb1, 6, 127], 2),
            ("LearnJogTouch", Kind::JogTouch, [0x91, 6, 29], 2),
            ("LearnJogSeekCentered", Kind::JogRotate, [0xb0, 7, 65], 3),
            ("LearnJogSeekSigned", Kind::JogRotate, [0xb0, 8, 127], 4),
        ] {
            let row = LearnEntry {
                name: name.into(),
                deck,
                kind,
                min: -1,
                max: -1,
                comment: String::new(),
            };
            let code = learn_jog_code(name, message).expect("valid jog input");
            map.change_input(&row, None, Some(code), &|_| true).unwrap();
        }
        let text = map.save_text();
        assert!(text.contains("JogSigned;") && text.contains("JogTouchAny;"));
        let mut map = MidiMap::load("Generic Jog Test", None, Some(text.as_bytes())).unwrap();
        for (msg, deck, delta) in [
            ([0xb0, 6, 65], 1, 1),
            ([0xb0, 6, 63], 1, -1),
            ([0xb1, 6, 1], 2, 1),
            ([0xb1, 6, 127], 2, -1),
            ([0xb1, 6, 64], 2, -64),
            ([0xb1, 6, 0], 2, 0),
            ([0xb0, 7, 65], 3, 1),
            ([0xb0, 7, 63], 3, -1),
            ([0xb0, 8, 1], 4, 1),
            ([0xb0, 8, 127], 4, -1),
        ] {
            let ev = map.handle(&msg, 10.0).unwrap();
            assert_eq!(
                (ev.deck, ev.val, ev.fast),
                (deck, Val::Jog { delta, t_ms: 10.0 }, true)
            );
        }
        assert_eq!(
            map.handle(&[0x91, 6, 29], 0.0).unwrap().val,
            Val::On(true, 29)
        );
        assert_eq!(
            map.handle(&[0x81, 6, 64], 0.0).unwrap().val,
            Val::On(false, 0)
        );
        assert!(map.handle(&[0xb1, 6, 255], 0.0).is_none());
    }

    #[test]
    fn curated_jog_profiles_decode_both_directions_on_each_mapped_deck() {
        for (port, decks, jog, touch, positive, negative, counts) in [
            ("DDJ-SB2", 4, 0x22, 0x36, 65, 63, 720.0),
            ("Denon MC4000", 2, 6, 6, 1, 127, 605.0),
            ("Denon MC7000", 4, 6, 6, 1, 127, 894.0),
            ("Numark Mixtrack Platinum FX", 4, 6, 6, 1, 127, 1024.0),
            ("Roland DJ-505", 4, 6, 6, 65, 63, 512.0),
        ] {
            let profile = crate::midi_csv::trial_profile(port).expect(port);
            let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
            assert_eq!(jog_counts(port), counts, "{port}");
            for n in 0..decks {
                for (value, delta) in [(positive, 1), (negative, -1)] {
                    let ev = map.handle(&[0xb0 + n, jog, value], 12.0).expect(port);
                    assert_eq!(
                        (ev.deck, ev.val),
                        (n + 1, Val::Jog { delta, t_ms: 12.0 }),
                        "{port}"
                    );
                    assert_eq!(
                        map.input_at(u16::from_be_bytes([0xb0 + n, jog]))
                            .unwrap()
                            .name,
                        "JogScratch"
                    );
                }
                let down = map.handle(&[0x90 + n, touch, 127], 11.0).expect(port);
                assert_eq!((down.deck, down.val), (n + 1, Val::On(true, 127)), "{port}");
                let up = map.handle(&[0x80 + n, touch, 64], 13.0).expect(port);
                assert_eq!((up.deck, up.val), (n + 1, Val::On(false, 0)), "{port}");
                if port == "DDJ-SB2" {
                    assert_eq!(map.handle(&[0xb0 + n, 0x21, 65], 14.0).unwrap().deck, n + 1);
                }
            }
        }
    }

    #[test]
    fn mc7000_replays_mixxx_signed_boundary_touch_vinyl_and_feedback_per_deck() {
        let name = "Denon MC7000";
        let profile = crate::midi_csv::trial_profile(name).unwrap();
        let mut map = MidiMap::load(name, Some(profile.csv()), None).unwrap();
        assert_eq!(map.rejected, 0);
        for ch in 0..4 {
            for (wire, delta) in [(0, 0), (64, 64), (99, 99), (100, -28), (127, -1)] {
                let event = map.handle(&[0xb0 + ch, 6, wire], 42.).unwrap();
                assert_eq!(
                    (event.deck, event.val),
                    (ch + 1, Val::Jog { delta, t_ms: 42. })
                );
            }
            assert!(map.handle(&[0xb0 + ch, 6, 128], 42.).is_none());
            for (value, expected) in [(127, true), (64, false), (0, false)] {
                let event = map.handle(&[0x90 + ch, 6, value], 42.).unwrap();
                assert_eq!((event.deck, event.val), (ch + 1, Val::On(expected, value)));
            }
            let event = map.handle(&[0x90 + ch, 7, 127], 42.).unwrap();
            assert_eq!(event.deck, ch + 1);
            assert_eq!(
                map.input_at(u16::from_be_bytes([0x90 + ch, 7]))
                    .unwrap()
                    .name,
                "Vinyl"
            );
            for (note, name) in [(0, "PlayPause"), (1, "Cue")] {
                let rows = map.outputs_at(u16::from_be_bytes([0x90 + ch, note]));
                assert_eq!(rows.len(), 1);
                assert_eq!((rows[0].deck, rows[0].name.as_str()), (ch + 1, name));
                assert_eq!(map.led_message(&rows[0], 127), [0x90 + ch, note, 127]);
            }
        }
        assert!(map.handle(&[0xb4, 6, 1], 42.).is_none());
        assert!(map.handle(&[0x94, 6, 127], 42.).is_none());
        assert!(map.outputs_at(0x9006).is_empty()); // No platter LED guesses.
        assert!(map.outputs_at(0x9007).is_empty()); // Vinyl's device-specific LED is not mapped.
        assert_eq!(jog_counts("MC700000"), 2048.0);
    }

    #[test]
    fn learn_filters_the_lsb_and_the_release() {
        let mut f = LearnFilter::default();
        // A button: the press is learned, its release (velocity 0, or a Note Off) is not.
        assert_eq!(f.feed(&[0x90, 0x0B, 0x7F]), Some(0x900B));
        assert_eq!(f.feed(&[0x90, 0x0B, 0x00]), None);
        assert_eq!(f.feed(&[0x90, 0x0B, 0x7F]), Some(0x900B));
        assert_eq!(f.feed(&[0x80, 0x0B, 0x40]), None);
        // Another note's zero velocity is taken as a message of its own.
        assert_eq!(f.feed(&[0x90, 0x0C, 0x00]), Some(0x900C));
        // A 14-bit pair: CC n, then CC n + 32 is passed over.
        assert_eq!(f.feed(&[0xB0, 0x00, 0x40]), Some(0xB000));
        assert_eq!(f.feed(&[0xB0, 0x20, 0x11]), None);
        assert_eq!(f.feed(&[0xB0, 0x00, 0x41]), Some(0xB000));
        // A CC that is not 32 above the last one is learned.
        assert_eq!(f.feed(&[0xB0, 0x21, 0x11]), Some(0xB021));
        // Two-byte messages and SysEx are not shown to Learn.
        assert_eq!(f.feed(&[0xC0, 0x05]), None);
        assert_eq!(f.feed(&[0xF0, 0x7E, 0xF7]), None);
    }

    #[test]
    fn different_channels_and_independent_ccs_remain_learnable() {
        let mut f = LearnFilter::default();
        assert_eq!(f.feed(&[0xB0, 2, 35]), Some(0xB002));
        assert_eq!(f.feed(&[0xB1, 34, 4]), Some(0xB122));
        // CC 34 is an LSB on its own channel; CC 66 is a separate control.
        assert_eq!(f.feed(&[0xB1, 66, 127]), Some(0xB142));
        assert_eq!(f.feed(&[0x90, 11, 127]), Some(0x900B));
        assert_eq!(f.feed(&[0x91, 11, 0]), Some(0x910B));
        assert_eq!(f.feed(&[0xB7, 31, 64]), Some(0xB71F));
        assert_eq!(f.feed(&[0xB7, 63, 74]), None);
        assert_eq!(f.feed(&[0x01, 12, 0]), None);
        assert_eq!(f.feed(&[0xC0, 12, 0]), None);
        assert_eq!(f.feed(&[0xB0, 200, 0]), None);
        assert_eq!(f.feed(&[0xB0, 4, 255]), None);
    }

    #[test]
    fn learn_commit_rules() {
        let learnable =
            |n: &str| ["PlayPause", "Cue", "Sync", "TempoSlider", "TempoUp"].contains(&n);
        let mut m = map(&[
            "PlayPause,PlayPause,Button,900B,0,1,,,900B,0,1,,,Fast,",
            "Shift,Shift,Button,903F,0,1,,,,,,,,RO,",
            "JogTouch,JogTouch,JogTouch,9036,0,1,,,,,,,,RO,",
            "MasterLevel,VU,Indicator,,,,,,B202,,,,,RO,",
            "LoadedIndicator,Loaded,Button,9060,,,,,,,,,,,",
        ]);
        let cue = row("Cue", 1, Kind::Button);
        // A code of another learnable function: refused, the entry is reported.
        match m.change_input(&cue, None, Some(0x900B), &learnable) {
            Err(Reject::Taken(e)) => assert_eq!((e.name.as_str(), e.deck), ("PlayPause", 1)),
            x => panic!("{x:?}"),
        }
        // A read-only code and a code of a function Learn does not offer: refused too.
        assert!(
            matches!(m.change_input(&cue, None, Some(0x9036), &learnable), Err(Reject::Taken(e)) if e.opts.ro)
        );
        assert!(
            matches!(m.change_input(&cue, None, Some(0x9060), &learnable), Err(Reject::Taken(e)) if e.name == "LoadedIndicator")
        );
        // Shift codes are put back without a word.
        assert_eq!(
            m.change_input(&cue, None, Some(0x903F), &learnable),
            Err(Reject::Revert)
        );
        // A code whose output side is read-only cannot be taken either.
        assert!(
            matches!(m.change_input(&cue, None, Some(0xB202), &learnable), Err(Reject::Taken(e)) if e.name == "MasterLevel")
        );
        // A free code: learned with rekordbox's options for the function, marked as the user's.
        assert_eq!(m.change_input(&cue, None, Some(0x9010), &learnable), Ok(()));
        let e = m.input_at(0x9010).unwrap().clone();
        assert_eq!(
            (
                e.name.as_str(),
                e.deck,
                e.user,
                e.opts.fast,
                e.opts.blink,
                e.opts.priority
            ),
            ("Cue", 1, true, true, 500, 50)
        );
        // Moving it: the old code stays as NoFunction, and a NoFunction code may be taken.
        assert_eq!(
            m.change_input(&cue, Some(0x9010), Some(0x9011), &learnable),
            Ok(())
        );
        assert_eq!(m.input_at(0x9010).unwrap().name, NO_FUNCTION);
        assert!(m.input_at(0x9010).unwrap().user);
        assert_eq!(
            m.change_input(
                &row("Sync", 1, Kind::Button),
                None,
                Some(0x9010),
                &learnable
            ),
            Ok(())
        );
        assert_eq!(m.input_at(0x9010).unwrap().name, "Sync");
        // Re-learning a factory row moves it and switches its factory code off.
        let pp = row("PlayPause", 1, Kind::Button);
        assert_eq!(
            m.change_input(&pp, Some(0x900B), Some(0x9020), &learnable),
            Ok(())
        );
        assert_eq!(m.input_at(0x900B).unwrap().name, NO_FUNCTION);
        assert_eq!(m.input_at(0x9020).unwrap().name, "PlayPause");
        // An Indicator row takes no MIDI IN.
        assert_eq!(
            m.change_input(
                &row("TempoUp", 1, Kind::Indicator),
                None,
                Some(0x9030),
                &learnable
            ),
            Err(Reject::Revert)
        );
        // MIDI OUT: only for rows that can light; the same duplicate rules on the outputs.
        assert_eq!(
            m.change_output(
                &row("TempoSlider", 1, Kind::KnobSlider),
                None,
                Some(0x9031),
                &learnable
            ),
            Err(Reject::Revert)
        );
        assert!(
            matches!(m.change_output(&cue, None, Some(0x900B), &learnable), Err(Reject::Taken(e)) if e.name == "PlayPause")
        );
        assert!(
            matches!(m.change_output(&cue, None, Some(0xB202), &learnable), Err(Reject::Taken(e)) if e.name == "MasterLevel")
        );
        assert_eq!(
            m.change_output(&cue, None, Some(0x9011), &learnable),
            Ok(())
        );
        assert_eq!(m.outputs_at(0x9011)[0].name, "Cue");
        assert_eq!(
            m.change_output(
                &row("TempoUp", 1, Kind::Indicator),
                None,
                Some(0x9033),
                &learnable
            ),
            Ok(())
        );
        // A 14-bit row needs both of its codes free.
        let tempo = row("TempoSlider", 1, Kind::KnobSliderHiRes);
        assert_eq!(
            m.change_input(&tempo, None, Some(0xB000), &learnable),
            Ok(())
        );
        assert_eq!(m.input_at(0xB020).unwrap().name, "TempoSlider");
        assert!(m.input_at(0xB000).unwrap().opts.fast);
        // Deck, type and comment are rewritten in place; switching 14-bit to 7-bit frees the LSB.
        let mut t7 = row("TempoSlider", 2, Kind::KnobSlider);
        t7.comment = "pitch".into();
        m.rewrite(&t7, Some(0xB000), None);
        let e = m.input_at(0xB000).unwrap();
        assert_eq!(
            (e.deck, e.kind, e.comment.as_str(), e.user),
            (2, Kind::KnobSlider, "pitch", true)
        );
        assert!(m.input_at(0xB020).is_none());
        // DELETE leaves NoFunction behind.
        m.delete(Some(0x9011), Some(0x9011));
        assert_eq!(m.input_at(0x9011).unwrap().name, NO_FUNCTION);
        assert_eq!(m.outputs_at(0x9011)[0].name, NO_FUNCTION);
        // What is saved: only what the user changed, in rekordbox's layout.
        let text = m.save_text();
        assert!(text.starts_with("@file,1,Test Device\r\n"));
        assert!(
            text.contains(
                "PlayPause,PlayPause,Button,,9020,,,,,,,,,Fast;Blink=1000;Priority=50;,\r\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("TempoSlider,TempoSlider,KnobSlider,,,B000,,,,,,,,Fast;,pitch\r\n"),
            "{text}"
        );
        assert!(!text.contains("Shift"), "{text}");
        // And it loads back on top of the factory rows to the same mapping.
        let again = MidiMap::load("Test Device", None, Some(text.as_bytes())).unwrap();
        assert_eq!(again.input_at(0x9020).unwrap().name, "PlayPause");
        assert_eq!(again.input_at(0x900B).unwrap().name, NO_FUNCTION);
    }

    #[test]
    fn learned_rows_get_rekordboxs_default_options() {
        let o = learn_opts("PlayPause");
        assert_eq!((o.fast, o.blink, o.priority), (true, 1000, 50));
        assert_eq!(learn_opts("NeedleSearch").max, 16383);
        assert_eq!(learn_opts("Sync").blink, 600);
        assert_eq!(
            learn_opts("JumpToTrackStart"),
            Opts {
                priority: 50,
                ..Default::default()
            }
        );
        for n in [
            "TempoSlider",
            "CrossFader",
            "EQLow",
            "PAD3_HotCue",
            "PAD16_Sampler+Shift",
            "LoopIn",
            "ReTrigger",
        ] {
            assert!(learn_opts(n).fast, "{n}");
        }
        for n in ["Browse", "Master", "Load", "PADX_HotCue", "PAD17_HotCue"] {
            assert_eq!(learn_opts(n), Opts::default(), "{n}");
        }
        // The XDJ-RX's rotaries.
        assert_eq!(
            row("Browse", 0, Kind::Rotary)
                .entry(0xB640, "PIONEER XDJ-RX")
                .opts
                .value,
            130
        );
        assert_eq!(
            row("Browse", 0, Kind::Rotary)
                .entry(0xB640, "Other")
                .opts
                .value,
            -1
        );
    }

    #[test]
    fn the_output_queue_orders_by_priority_and_keeps_the_newest_value() {
        let mut q = OutQueue::default();
        q.push([0x90, 1, 127], 0);
        q.push([0x90, 2, 127], 50);
        q.push([0x90, 3, 127], 0);
        q.push([0x90, 4, 127], 300);
        q.push([0x90, 5, 127], 50);
        // A newer value for a queued code replaces it (and goes to the back of its priority).
        q.push([0x90, 1, 0], 0);
        assert_eq!(q.len(), 5);
        let order: Vec<[u8; 3]> = std::iter::from_fn(|| q.pop()).collect();
        assert_eq!(
            order,
            vec![
                [0x90, 4, 127],
                [0x90, 2, 127],
                [0x90, 5, 127],
                [0x90, 3, 127],
                [0x90, 1, 0]
            ]
        );
    }

    #[test]
    fn blink_cycles_in_50_ms_ticks() {
        let mut b = Blinker::default();
        assert!(b.start(0x900B, 1000, 0));
        assert!(!b.start(0x900B, 1000, 0));
        // 1000 ms: 20 ticks, lit for 10.
        let mut on_at = vec![];
        let mut off_at = vec![];
        for t in 0..40 {
            for (_, on) in b.tick() {
                if on {
                    on_at.push(t)
                } else {
                    off_at.push(t)
                }
            }
        }
        assert_eq!((on_at, off_at), (vec![0, 20], vec![10, 30]));
        // No Blink value: 500 ms. An interval given with the operation wins.
        let mut b = Blinker::default();
        b.start(1, 0, 0);
        b.start(2, 250, 0);
        b.start(3, 600, 200);
        let mut cycles = [0; 4];
        for _ in 0..60 {
            for (c, on) in b.tick() {
                if on {
                    cycles[c as usize] += 1;
                }
            }
        }
        assert_eq!(cycles, [0, 6, 12, 15]);
        assert!(b.stop(2) && !b.stop(2) && b.is_blinking(1));
    }

    #[test]
    fn physical_tempo_positions_keep_the_center_and_each_native_step() {
        for v in 0..=16383 {
            assert_eq!(
                Val::Abs {
                    v,
                    lo: 0,
                    mid: 8192,
                    hi: 16383
                }
                .position14(),
                Some(v)
            );
        }
        let coarse = |v| {
            Val::Abs {
                v,
                lo: 10,
                mid: 72,
                hi: 120,
            }
            .position14()
        };
        assert_eq!(
            [coarse(0), coarse(41), coarse(72), coarse(96), coarse(127)],
            [Some(0), Some(4096), Some(8192), Some(12288), Some(16383)]
        );
        assert_eq!(
            Val::Abs {
                v: 9,
                lo: 9,
                mid: 9,
                hi: 9
            }
            .position14(),
            None
        );
        assert_eq!(Val::Raw(64).position14(), None);
    }

    #[test]
    fn tempo_pickup_rearms_at_the_same_raw_position_under_another_range() {
        let mut t = TempoTakeover::default();
        t.rearm(4.0, true, false, 10.0);
        assert_eq!(t.state, 0); // a controller that has never moved
        assert_eq!(t.position(4096, -5.0, true, false, 10.0), Some(-5.0));
        t.rearm(-4.0, true, true, 16.0);
        assert_eq!(
            (t.slider, t.state, t.leds(), t.take_notice()),
            (Some(-8.0), 2, (false, false), false)
        );
        t.rearm(-4.0, true, false, 16.0);
        assert_eq!(
            (t.state, t.leds(), t.take_notice()),
            (1, (false, true), true)
        );
        assert!(!t.take_notice());
        assert_eq!(t.position(5120, -4.0, true, false, 16.0), None);
        assert!(t.position(6656, -4.0, true, false, 16.0).is_some()); // crossed target
        t.rearm(0.0, true, false, 16.0);
        t.position(8192, 0.0, true, false, 16.0);
        assert!(!t.take_notice()); // matched before the UI dispatched the pending hint
    }

    #[test]
    fn tempo_slider_percent_and_soft_takeover() {
        // The two halves: 8191 steps up, 8192 down.
        assert_eq!(tempo_slider_percent(8192, 10.0), 0.0);
        assert_eq!(tempo_slider_percent(16383, 10.0), 10.0);
        assert_eq!(tempo_slider_percent(0, 10.0), -10.0);
        assert!((tempo_slider_percent(8193, 16.0) - 16.0 / 8191.0).abs() < 1e-12);
        assert!((tempo_slider_percent(8191, 16.0) + 16.0 / 8192.0).abs() < 1e-12);
        // Slider above the deck's tempo: it has to come down to within 0.1 % first.
        let mut t = TempoTakeover::default();
        assert_eq!(t.feed(4.0, 0.0, true, false), None);
        assert_eq!((t.state, t.leds()), (3, (true, false)));
        assert_eq!(t.feed(2.0, 0.0, true, false), None);
        assert_eq!(t.feed(0.1, 0.0, true, false), Some(0.1));
        assert_eq!((t.state, t.leds()), (5, (false, false)));
        assert_eq!(t.feed(-3.0, 0.1, true, false), Some(-3.0));
        // Slider below: it has to come up.
        t.arm();
        assert_eq!(t.feed(-5.0, 2.0, true, false), None);
        assert_eq!((t.state, t.leds()), (1, (false, true)));
        assert_eq!(t.feed(1.8, 2.0, true, false), None);
        assert_eq!(t.feed(1.95, 2.0, true, false), Some(1.95));
        // Armed and within 0.1 %: matched at once.
        t.arm();
        assert_eq!(t.feed(0.05, 0.0, true, false), Some(0.05));
        // A sync follower's slider does nothing; it is picked up once sync is off.
        t.arm();
        assert_eq!(t.feed(3.0, 1.0, true, true), None);
        assert_eq!(t.state, 4);
        assert_eq!(t.feed(1.0, 1.0, true, true), None);
        assert_eq!(t.feed(1.0, 1.0, true, false), Some(1.0));
        // An empty deck takes the slider as it is.
        t.arm();
        assert_eq!(t.feed(7.0, 0.0, false, false), Some(7.0));
        // On-screen pick-up: within 2 % of the range, or crossing the software value.
        let mut p = Pickup::default();
        assert!(p.feed(0.9, 0.2));
        p.start();
        assert!(!p.feed(0.9, 0.5));
        assert!(!p.feed(0.6, 0.5));
        assert!(p.feed(0.515, 0.5));
        p.start();
        assert!(!p.feed(0.9, 0.5));
        assert!(p.feed(0.3, 0.5), "crossing the value picks it up");
        assert!(p.feed(0.0, 0.5));
    }

    #[test]
    fn jog_wheel_maths() {
        // DDJ-FLX4: 720 counts a turn at 33 1/3 rpm = 400 counts a second.
        let mut j = Jog::new(jog_counts("DDJ-FLX4"));
        assert_eq!(j.cpr, 720.0);
        assert!((j.k() - 2.5).abs() < 1e-12);
        assert_eq!(
            [
                jog_counts("DDJ-FLX2"),
                jog_counts("PIONEER DDJ-SX2"),
                jog_counts("DDJ-REV7"),
                jog_counts("XDJ-RX3"),
                jog_counts("Pioneer DJ XDJ-RX2"),
                jog_counts("PIONEER DDJ-WeGO2"),
                jog_counts("Launchpad")
            ],
            [420.0, 2048.0, 10080.0, 6480.0, 13920.0, 450.0, 2048.0]
        );
        // The bend law: nothing up to half speed, 3 % at platter speed, capped at +42 %.
        assert_eq!(j.bend_for(0.5), 0.0);
        assert!((j.bend_for(1.0) - 0.03).abs() < 1e-12);
        assert!((j.bend_for(-1.0) + 0.03).abs() < 1e-12);
        assert_eq!(j.bend_for(20.0), 0.42);
        assert!(
            (j.bend_for(-20.0) + 0.6).abs() < 1e-12,
            "the cap is upwards only"
        );
        // Outer ring at platter speed: 4 counts every 10 ms -> 24 counts in the 60 ms window.
        let mut out = JogOut::Nothing;
        for i in 0..12 {
            out = j.rotate(4, i as f64 * 10.0, false);
        }
        match out {
            JogOut::Bend(b) => assert!((b - 0.03 * 28.0 / 24.0).abs() < 1e-9, "{b}"),
            x => panic!("{x:?}"),
        }
        // 60 ms without counts ends the bend.
        assert_eq!(j.idle(150.0), JogOut::Nothing);
        assert_eq!(j.idle(175.0), JogOut::Bend(0.0));
        assert_eq!(j.state, 0);
        // Vinyl on: a touch takes the record; counts are the record's speed.
        assert_eq!(j.touch(true, true), JogOut::Scratch(0.0));
        assert_eq!(j.rotate(4, 1000.0, true), JogOut::Scratch(2.5 * 4.0 / 56.0));
        assert_eq!(j.rotate(4, 1010.0, true), JogOut::Scratch(1.0));
        assert_eq!(j.rotate(-8, 1020.0, true), JogOut::Scratch(-2.0));
        // Speeds over 25 are dropped.
        assert_eq!(j.rotate(120, 1021.0, true), JogOut::Nothing);
        // A held platter that stops holds the record.
        assert_eq!(j.idle(1100.0), JogOut::Scratch(0.0));
        // Let go while standing: back to normal play.
        assert_eq!(j.touch(false, true), JogOut::Release);
        // Let go while spinning backwards: the record runs on (a back spin), at the cap of 8.
        j.touch(true, true);
        j.rotate(-40, 2000.0, true);
        j.rotate(-40, 2010.0, true);
        assert_eq!(j.touch(false, true), JogOut::Spin(-8.0));
        assert_eq!(j.state, 0);
        // Vinyl off on a playing deck: the platter top bends; on a stopped deck it scratches.
        let mut j = Jog::new(720.0);
        j.vinyl = false;
        assert_eq!(j.touch(true, true), JogOut::Nothing);
        assert!(matches!(j.rotate(4, 0.0, true), JogOut::Bend(_)));
        assert_eq!(j.touch(false, true), JogOut::Bend(0.0));
        assert_eq!(j.touch(true, false), JogOut::Scratch(0.0));
        // 45 rpm: the same counts are a slower platter.
        let mut j = Jog::new(720.0);
        j.rpm = 45.0;
        assert!((j.k() - 1000.0 / 540.0).abs() < 1e-12);
    }
}
