//! rekordbox's controller mapping files, `<MIDI port name>.midi.csv`: the line grammar, the
//! option flags and the way rekordbox writes a user's changes back (rekordbox 7.2.19,
//! `MidiMap::analyzeCsvLine` 0x101ecd3f8, `loadCsvLine` 0x101ecd5cc, `createCsv` 0x101ed3b44,
//! `createCsvLine` 0x101ed30f4, `getOptionText` 0x101ed2c58; `checks/re-7.2.19/controllers-midi.md`
//! sections 3 and 5.7).
//!
//! A file is read without losing anything (comments, empty lines, fields past the fifteenth,
//! line ends and a byte order mark are kept), so a file that was not changed is written back
//! byte for byte. A user's mapping is written the way rekordbox writes it: `@file,1,<name>`,
//! then one line per function with full four-digit codes per deck, options in rekordbox's
//! order, CRLF, no column header.
//!
//! The factory files themselves are AlphaTheta's and are never part of recordbox: they are
//! read from the installed rekordbox at run time (`factory_dirs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The `Type` column. Unknown or empty text is a Button, as in rekordbox.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Button,
    Toggle,
    Slider,
    Knob,
    KnobSlider,
    KnobSliderHiRes,
    Value,
    RawValue,
    Difference,
    Rotary,
    RotaryAsKnob,
    JogRotate,
    JogRotateAbsPos,
    JogTimestamp,
    JogTouch,
    Indicator,
    IndicatorHiRes,
    JogIndicator,
    JogIndicatorHiRes,
    Parameter,
    /// A pad: the LED family is the device's (`Pad`) or named by the type (`DdjRzPad` ...).
    Pad(PadType),
}

/// The pad family a `Pad` row's type names (rekordbox's switch types 29 to 33, `getSwitchType`
/// 0x101ecc400): `Pad` leaves it to the device name.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum PadType {
    ByDevice,
    Rz,
    Rx,
    Sz,
    Sx2,
    Sx,
}

const KINDS: [(Kind, &str, u8); 26] = [
    (Kind::Button, "Button", 0),
    (Kind::Toggle, "Toggle", 27),
    (Kind::Slider, "Slider", 4),
    (Kind::Knob, "Knob", 5),
    (Kind::KnobSlider, "KnobSlider", 6),
    (Kind::KnobSliderHiRes, "KnobSliderHiRes", 7),
    (Kind::Value, "Value", 15),
    (Kind::RawValue, "RawValue", 16),
    (Kind::Difference, "Difference", 12),
    (Kind::Rotary, "Rotary", 13),
    (Kind::RotaryAsKnob, "RotaryAsKnob", 14),
    (Kind::JogRotate, "JogRotate", 23),
    (Kind::JogRotateAbsPos, "JogRotateAbsPos", 24),
    (Kind::JogTimestamp, "JogTimestamp", 25),
    (Kind::JogTouch, "JogTouch", 26),
    (Kind::Indicator, "Indicator", 17),
    (Kind::IndicatorHiRes, "IndicatorHiRes", 18),
    (Kind::JogIndicator, "JogIndicator", 19),
    (Kind::JogIndicatorHiRes, "JogIndicatorHiRes", 20),
    (Kind::Parameter, "Parameter", 28),
    (Kind::Pad(PadType::ByDevice), "Pad", 33),
    (Kind::Pad(PadType::Rz), "DdjRzPad", 29),
    (Kind::Pad(PadType::Rx), "DdjRxPad", 30),
    (Kind::Pad(PadType::Sz), "DdjSzPad", 31),
    (Kind::Pad(PadType::Sx2), "DdjSx2Pad", 32),
    (Kind::Pad(PadType::Sx), "DdjSxPad", 33),
];

impl Kind {
    pub fn from_text(s: &str) -> Kind {
        KINDS
            .iter()
            .find(|k| k.1 == s.trim())
            .map(|k| k.0)
            .unwrap_or(Kind::Button)
    }
    pub fn text(self) -> &'static str {
        KINDS
            .iter()
            .find(|k| k.0 == self)
            .map(|k| k.1)
            .unwrap_or("Button")
    }
    /// rekordbox's `eSwitchType` number (a Pad is 29 to 33 by device family; 33 here).
    pub fn switch_type(self) -> u8 {
        KINDS.iter().find(|k| k.0 == self).map(|k| k.2).unwrap_or(0)
    }
    /// The control sends a 14-bit pair: MSB on the code, LSB on the code + 0x20.
    pub fn is_14bit(self) -> bool {
        matches!(self, Kind::KnobSliderHiRes | Kind::Slider | Kind::Knob)
    }
    /// Output only: the row has no input side.
    pub fn output_only(self) -> bool {
        matches!(
            self,
            Kind::Indicator | Kind::IndicatorHiRes | Kind::JogIndicator | Kind::JogIndicatorHiRes
        )
    }
    /// The row can light something (rekordbox's mask 0x3E0460001 over the switch type).
    pub fn can_light(self) -> bool {
        matches!(
            self,
            Kind::Button | Kind::Indicator | Kind::IndicatorHiRes | Kind::Pad(_)
        )
    }
}

/// The `Option` column. Defaults: Blink 0, Value / Min / Max -1, Priority 0.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq, Debug, Hash)]
pub struct Opts {
    pub ro: bool,
    pub fast: bool,
    pub dual: bool,
    /// Recordbox extension: signed 7-bit two’s-complement jog increments.
    pub jog_signed: bool,
    /// First reverse byte for nonstandard signed jog encodings (0 = unspecified).
    pub jog_signed_split: u8,
    /// Recordbox extension: reverse a 7-bit absolute control before scaling.
    pub invert: bool,
    /// Centered absolute speed reports: first nonzero speed in hundredths of normal.
    pub jog_speed: u8,
    /// Recordbox extension: any nonzero touch velocity means down.
    pub jog_touch_any: bool,
    pub blink: i32,
    pub value: i32,
    pub min: i32,
    pub max: i32,
    pub priority: i32,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            ro: false,
            fast: false,
            dual: false,
            jog_signed: false,
            jog_signed_split: 0,
            invert: false,
            jog_speed: 0,
            jog_touch_any: false,
            blink: 0,
            value: -1,
            min: -1,
            max: -1,
            priority: 0,
        }
    }
}

impl Opts {
    /// `;`-separated, no quoting, names in any case; a name without `=value` counts as 1;
    /// unknown names are skipped.
    pub fn parse(text: &str) -> Opts {
        let mut o = Opts::default();
        for part in text.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (k, v) = match part.split_once('=') {
                Some((k, v)) if !v.trim().is_empty() => (k.trim(), v.trim()),
                Some((k, _)) => (k.trim(), "1"),
                None => (part, "1"),
            };
            let n = v.parse::<i32>().unwrap_or(0);
            match k.to_ascii_lowercase().as_str() {
                "ro" => o.ro = n != 0,
                "fast" => o.fast = n != 0,
                "dual" => o.dual = n != 0,
                "jogsigned" => o.jog_signed = n != 0,
                "jogsignedsplit" if (1..=127).contains(&n) => o.jog_signed_split = n as u8,
                "invert" => o.invert = n != 0,
                "jogspeed" if (1..=100).contains(&n) => o.jog_speed = n as u8,
                "jogtouchany" => o.jog_touch_any = n != 0,
                "blink" => o.blink = n,
                "value" => o.value = n,
                "min" => o.min = n,
                "max" => o.max = n,
                "priority" => o.priority = n,
                _ => {}
            }
        }
        o
    }

    /// rekordbox's own text: `RO;Fast;Blink=;Value=;Min=;Max=;Priority=;Dual;`, each only when
    /// it is not the default, each followed by its semicolon.
    pub fn text(&self) -> String {
        let mut s = String::new();
        if self.ro {
            s.push_str("RO;");
        }
        if self.fast {
            s.push_str("Fast;");
        }
        if self.blink != 0 {
            s.push_str(&format!("Blink={};", self.blink));
        }
        if self.value != -1 {
            s.push_str(&format!("Value={};", self.value));
        }
        if self.min != -1 {
            s.push_str(&format!("Min={};", self.min));
        }
        if self.max != -1 {
            s.push_str(&format!("Max={};", self.max));
        }
        if self.priority != 0 {
            s.push_str(&format!("Priority={};", self.priority));
        }
        if self.dual {
            s.push_str("Dual;");
        }
        if self.jog_signed {
            s.push_str("JogSigned;");
        }
        if self.jog_signed_split != 0 {
            s.push_str(&format!("JogSignedSplit={};", self.jog_signed_split));
        }
        if self.invert {
            s.push_str("Invert;");
        }
        if self.jog_speed != 0 {
            s.push_str(&format!("JogSpeed={};", self.jog_speed));
        }
        if self.jog_touch_any {
            s.push_str("JogTouchAny;");
        }
        s
    }
}

/// One mapping line. The fifteen cells are kept as written; `input` / `output` are the codes
/// they stand for (index 0 = no deck, 1..4 = the decks).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub cells: Vec<String>,
    pub name: String,
    pub function: String,
    pub kind: Kind,
    pub input: [Option<u16>; 5],
    pub output: [Option<u16>; 5],
    pub opts: Opts,
    pub comment: String,
}

fn hex(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    u32::from_str_radix(s, 16).ok().map(|v| v as u16)
}

/// The codes of a base cell and its four deck cells (`loadCsvLine`):
/// base and deck cell: the deck cell is a decimal number added to the status byte;
/// no base: each deck cell is a full code; base alone: one mapping without a deck.
/// A JogTimestamp row has a two-digit base and the deck cell goes into its low bits.
pub fn codes(base: &str, decks: [&str; 4], kind: Kind) -> [Option<u16>; 5] {
    let mut out = [None; 5];
    let any_deck = decks.iter().any(|d| !d.trim().is_empty());
    match hex(base) {
        Some(b) => {
            if !any_deck {
                out[0] = Some(b);
            }
            for (i, d) in decks.iter().enumerate() {
                if let Ok(n) = d.trim().parse::<u32>() {
                    out[i + 1] = Some(if kind == Kind::JogTimestamp {
                        b | n as u16
                    } else {
                        b | ((n as u16) << 8)
                    });
                }
            }
        }
        None => {
            for (i, d) in decks.iter().enumerate() {
                out[i + 1] = hex(d);
            }
        }
    }
    out
}

impl Row {
    /// A line of at least fifteen comma-separated fields with a name; no quoting.
    pub fn parse(line: &str) -> Option<Row> {
        let cells: Vec<String> = line.split(',').map(|s| s.to_string()).collect();
        if cells.len() < 15
            || cells[0].is_empty()
            || cells[0].starts_with('#')
            || cells[0].starts_with('@')
        {
            return None;
        }
        let kind = Kind::from_text(&cells[2]);
        let c = |i: usize| cells[i].as_str();
        let input = codes(c(3), [c(4), c(5), c(6), c(7)], kind);
        let output = codes(c(8), [c(9), c(10), c(11), c(12)], kind);
        Some(Row {
            name: cells[0].trim().to_string(),
            function: cells[1].clone(),
            kind,
            input,
            output,
            opts: Opts::parse(c(13)),
            comment: cells[14].clone(),
            cells,
        })
    }

    /// A new row in rekordbox's own layout (full codes per deck).
    pub fn new(
        name: &str,
        function: &str,
        kind: Kind,
        input: [Option<u16>; 5],
        output: [Option<u16>; 5],
        opts: Opts,
        comment: &str,
    ) -> Row {
        let mut cells = vec![String::new(); 15];
        cells[0] = name.to_string();
        cells[1] = function.to_string();
        cells[2] = kind.text().to_string();
        for i in 0..5 {
            cells[3 + i] = input[i].map(|c| format!("{c:04X}")).unwrap_or_default();
            cells[8 + i] = output[i].map(|c| format!("{c:04X}")).unwrap_or_default();
        }
        cells[13] = opts.text();
        cells[14] = comment.to_string();
        Row {
            cells,
            name: name.to_string(),
            function: function.to_string(),
            kind,
            input,
            output,
            opts,
            comment: comment.to_string(),
        }
    }

    pub fn line(&self) -> String {
        self.cells.join(",")
    }
}

/// One line of a file as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub raw: String,
    /// "\r\n", "\n" or "" (a last line without one).
    pub end: String,
    pub row: Option<Row>,
}

#[derive(Debug, PartialEq)]
pub enum CsvError {
    /// No `@file` line, or its version is not 1.
    NotSupported,
}

/// A mapping file as read: every line, the device name of its `@file` line.
#[derive(Clone, Debug, PartialEq)]
pub struct CsvFile {
    pub bom: bool,
    pub device: String,
    pub lines: Vec<Line>,
}

impl CsvFile {
    pub fn parse(bytes: &[u8]) -> Result<CsvFile, CsvError> {
        let (bom, body) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
            Some(b) => (true, b),
            None => (false, bytes),
        };
        let text = String::from_utf8_lossy(body);
        let mut lines = vec![];
        let mut device = None;
        let mut rest: &str = &text;
        while !rest.is_empty() {
            let (line, end, next) = match rest.find('\n') {
                Some(i) => {
                    let l = &rest[..i];
                    match l.strip_suffix('\r') {
                        Some(l2) => (l2, "\r\n", &rest[i + 1..]),
                        None => (l, "\n", &rest[i + 1..]),
                    }
                }
                None => (rest, "", ""),
            };
            rest = next;
            let mut row = None;
            if line.starts_with('#') {
                // A comment (a commented-out row too).
            } else if line
                .split(',')
                .next()
                .is_some_and(|field| field.eq_ignore_ascii_case("@file"))
            {
                let f: Vec<&str> = line.split(',').collect();
                if f.get(1).map(|v| v.trim()) != Some("1") {
                    return Err(CsvError::NotSupported);
                }
                if device.is_none() {
                    device = Some(f.get(2).map(|s| s.trim().to_string()).unwrap_or_default());
                }
            } else {
                row = Row::parse(line);
            }
            lines.push(Line {
                raw: line.to_string(),
                end: end.to_string(),
                row,
            });
        }
        Ok(CsvFile {
            bom,
            device: device.ok_or(CsvError::NotSupported)?,
            lines,
        })
    }

    /// The file as it was read (changed rows as they are now).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = if self.bom {
            vec![0xEF, 0xBB, 0xBF]
        } else {
            vec![]
        };
        for l in &self.lines {
            match &l.row {
                Some(r) => out.extend_from_slice(r.line().as_bytes()),
                None => out.extend_from_slice(l.raw.as_bytes()),
            }
            out.extend_from_slice(l.end.as_bytes());
        }
        out
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.lines.iter().filter_map(|l| l.row.as_ref())
    }
}

/// One code of one deck with what it does: what rekordbox keeps per table slot
/// (`MidiDataInfo`).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub function: String,
    pub kind: Kind,
    /// 0 = no deck, 1..4.
    pub deck: u8,
    pub code: u16,
    pub opts: Opts,
    pub comment: String,
    /// Changed by the user (only these are written to the user's file).
    pub user: bool,
}

/// The entries of a row: its inputs and its outputs.
pub fn entries(row: &Row, user: bool) -> (Vec<Entry>, Vec<Entry>) {
    let mk = |deck: usize, code: u16| Entry {
        name: row.name.clone(),
        function: row.function.clone(),
        kind: row.kind,
        deck: deck as u8,
        code,
        opts: row.opts,
        comment: row.comment.clone(),
        user,
    };
    let ins = (0..5)
        .filter_map(|d| row.input[d].map(|c| mk(d, c)))
        .collect();
    let outs = (0..5)
        .filter_map(|d| row.output[d].map(|c| mk(d, c)))
        .collect();
    (ins, outs)
}

// A nonempty base cell changes the meaning of the other cells to decimal
// offsets. Never group a global full code with per-deck full codes.
type EntryKey = (String, u8, Opts, String, String, bool);

fn key(e: &Entry) -> EntryKey {
    (
        e.name.clone(),
        e.kind.switch_type(),
        e.opts,
        e.function.clone(),
        e.comment.clone(),
        e.deck == 0,
    )
}

type Holder = [Option<Entry>; 5];

/// rekordbox's `pushInfo`: entries with the same name, type and options share a line, one
/// code per deck; a second code for the same deck starts another line.
fn hold(list: &[Entry]) -> BTreeMap<EntryKey, Vec<Holder>> {
    let mut map: BTreeMap<EntryKey, Vec<Holder>> = BTreeMap::new();
    for e in list {
        let v = map.entry(key(e)).or_default();
        let d = (e.deck as usize).min(4);
        match v.iter_mut().find(|h| h[d].is_none()) {
            Some(h) => h[d] = Some(e.clone()),
            None => {
                let mut h: Holder = Default::default();
                h[d] = Some(e.clone());
                v.push(h);
            }
        }
    }
    map
}

fn first(h: &Holder) -> Option<&Entry> {
    h.iter().flatten().next()
}

/// The user's mapping as rekordbox saves it (`MidiMap::save` 0x101ed3e78): the header, then
/// one line per function sorted by name. An input line carries its outputs when a line of
/// outputs has the same name, type and options and the same code on its first deck.
pub fn save_delta(device: &str, inputs: &[Entry], outputs: &[Entry]) -> String {
    let mut ins: Vec<Entry> = inputs.iter().filter(|e| e.user).cloned().collect();
    ins.sort_by_key(|e| e.code);
    let mut outs: Vec<Entry> = outputs.iter().filter(|e| e.user).cloned().collect();
    outs.sort_by(|a, b| (a.deck, &a.name, a.code).cmp(&(b.deck, &b.name, b.code)));
    let hi = hold(&ins);
    let mut ho = hold(&outs);
    // (name, input line, output line), kept in name order.
    let mut lines: Vec<(String, Option<Holder>, Option<Holder>)> = vec![];
    for (k, list) in hi {
        for h in list {
            let Some(f) = first(&h) else { continue };
            let d = f.deck as usize;
            let mut bound = None;
            if let Some(cands) = ho.get_mut(&k) {
                if let Some(i) = cands
                    .iter()
                    .position(|o| o[d].as_ref().map(|e| e.code) == Some(f.code))
                {
                    bound = Some(cands.remove(i));
                }
            }
            lines.push((f.name.clone(), Some(h), bound));
        }
    }
    for (_, list) in ho {
        for h in list {
            if let Some(f) = first(&h) {
                lines.push((f.name.clone(), None, Some(h)));
            }
        }
    }
    lines.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = empty_user_file(device);
    for (_, i, o) in lines {
        let lead = i
            .as_ref()
            .and_then(first)
            .or_else(|| o.as_ref().and_then(first));
        let Some(lead) = lead else { continue };
        let cell = |h: &Option<Holder>, d: usize| {
            h.as_ref()
                .and_then(|h| h[d].as_ref())
                .map(|e| format!("{:04X}", e.code))
                .unwrap_or_default()
        };
        let mut cells = vec![
            lead.name.clone(),
            lead.function.clone(),
            lead.kind.text().to_string(),
        ];
        for d in 0..5 {
            cells.push(cell(&i, d));
        }
        for d in 0..5 {
            cells.push(cell(&o, d));
        }
        cells.push(lead.opts.text());
        cells.push(lead.comment.clone());
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// CSV headers have no quoting convention for commas or line breaks.
fn header_name(device: &str) -> String {
    device
        .trim()
        .chars()
        .map(|c| if c == ',' || c.is_control() { '_' } else { c })
        .collect()
}

pub fn empty_user_file(device: &str) -> String {
    format!("@file,1,{}\r\n", header_name(device))
}

pub fn legacy_stem(device: &str) -> String {
    device
        .chars()
        .map(|c| {
            if c.is_control() || "\\/:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect()
}

fn file_stem(device: &str) -> String {
    let cleaned = legacy_stem(device);
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    let base = trimmed
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    let mut stem = if trimmed.is_empty() {
        "_".into()
    } else if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_owned()
    };
    // Leave room for a collision suffix and the extension even on a 255-byte filesystem.
    if stem.len() > 180 {
        stem.truncate(stem.floor_char_boundary(180));
    }
    stem
}

pub fn export_name(device: &str) -> String {
    format!("{}.csv", file_stem(device))
}

pub fn mapping_name(device: &str) -> String {
    format!("{}.midi.csv", file_stem(device))
}

fn hashed_file(dir: &Path, stem: &str, identity: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hash = crate::digest_hex::hex_lower(&Sha256::digest(identity.as_bytes()));
    dir.join("recordbox-overrides")
        .join(format!("{stem}-{}.midi.csv", &hash[..24]))
}

/// Keep ordinary port names interoperable, and namespace sanitized or ALSA names.
pub fn local_file(dir: &Path, port: &str) -> PathBuf {
    if let Some(endpoint) = alsa_key(port) {
        // ALSA allocates the numeric client on connect. The labelled endpoint and
        // its port number survive a reboot and distinguish a controller's ports.
        return hashed_file(dir, &file_stem(&endpoint), &format!("ALSA\0{endpoint}"));
    }
    let stem = file_stem(port);
    let distinct = hashed_file(dir, &stem, port);
    if stem != port || port.contains(',') || distinct.is_file() {
        return distinct;
    }
    let standard = dir.join(mapping_name(port));
    // Older versions could have used this exact name for another device (A/B → A_B).
    // Keep that file available to its owner, including if its contents cannot be verified.
    match read_file(&standard) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => standard,
        Ok(bytes) if CsvFile::parse(&bytes).is_ok_and(|csv| device_matches(port, &csv.device)) => {
            standard
        }
        _ => distinct,
    }
}

pub(crate) fn alsa_endpoint(name: &str) -> Option<(&str, &str, u16, u16)> {
    // midir ALSA: "client:port client_id:port_id". Remove an address only after
    // recognizing the whole form; numbers inside device names are significant.
    let (labels, address) = name.rsplit_once(' ')?;
    let (client_id, port_id) = address.split_once(':')?;
    let (client, port) = labels.split_once(':')?;
    if client.is_empty() || port.is_empty() {
        return None;
    }
    Some((client, port, client_id.parse().ok()?, port_id.parse().ok()?))
}

/// The profile library: Mixxx conversions and profiles authored from vendor MIDI documents,
/// generated from `midi/profiles/library.json` by `tools/controllers/build_library.py`.
#[path = "midi/profiles/library.rs"]
mod library;

/// Use executable-relative resources, never current-directory or installation-search probing.
fn packaged_mixxx_dir(exe: &Path, os: &str) -> Option<PathBuf> {
    let parent = exe.parent()?;
    let resources = match os {
        "macos" if parent.file_name()? == "MacOS" => parent.parent()?.join("Resources"),
        "linux" if parent.file_name()? == "bin" => parent.parent()?.to_owned(),
        "windows" => parent.to_owned(),
        _ => return None,
    };
    Some(resources.join("controller-profiles").join("mixxx"))
}

fn mixxx_profile_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/midi/profiles/mixxx"))
    }
    #[cfg(not(test))]
    {
        if let Some(path) = std::env::var_os("RECORDBOX_MIXXX_PROFILES") {
            let path = PathBuf::from(path);
            return path.is_absolute().then_some(path);
        }
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        packaged_mixxx_dir(&exe, std::env::consts::OS)
    }
}

fn read_mixxx_profile(dir: &Path, name: &str, model: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    const MAX_BYTES: u64 = 64 * 1024;
    let path = dir.join(name); // name is a generated, checked basename, not a MIDI port
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let csv = parse_mapping(&bytes).ok()?;
    (csv.device == model && csv.rows().next().is_some()).then_some(bytes)
}

#[cfg(test)]
#[test]
fn separate_mixxx_profiles_are_valid_and_missing_or_invalid_data_is_ignored() {
    assert_eq!(
        packaged_mixxx_dir(Path::new("Recordbox.app/Contents/MacOS/recordbox"), "macos").unwrap(),
        Path::new("Recordbox.app/Contents/Resources/controller-profiles/mixxx")
    );
    assert_eq!(
        packaged_mixxx_dir(Path::new("extracted/bin/recordbox"), "linux").unwrap(),
        Path::new("extracted/controller-profiles/mixxx")
    );
    assert_eq!(
        packaged_mixxx_dir(Path::new("extracted/recordbox.exe"), "windows").unwrap(),
        Path::new("extracted/controller-profiles/mixxx")
    );
    assert!(packaged_mixxx_dir(Path::new("target/debug/recordbox"), "linux").is_none());
    let dir = mixxx_profile_dir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    for profile in library::LIBRARY {
        if let library::ProfileData::External(name) = profile.data {
            let bytes = read_mixxx_profile(&dir, name, profile.model)
                .unwrap_or_else(|| panic!("{name} did not load"));
            assert!(read_mixxx_profile(tmp.path(), name, profile.model).is_none());
            assert!(read_mixxx_profile(&dir, name, "wrong model").is_none());
            assert_eq!(bytes, std::fs::read(dir.join(name)).unwrap());
        }
    }
    for invalid in [
        b"@file,1,Example\r\n# no controls\r\n".as_slice(),
        b"not a map",
        &[b'x'; 64 * 1024 + 1],
    ] {
        std::fs::write(tmp.path().join("Example.csv"), invalid).unwrap();
        assert!(read_mixxx_profile(tmp.path(), "Example.csv", "Example").is_none());
    }
}

fn external_mixxx_data(index: usize, name: &str, model: &str) -> Option<&'static [u8]> {
    use std::sync::OnceLock;
    type CachedProfiles = Box<[OnceLock<Option<Vec<u8>>>]>;
    static PROFILES: OnceLock<CachedProfiles> = OnceLock::new();
    let cells = PROFILES.get_or_init(|| {
        (0..library::LIBRARY.len())
            .map(|_| OnceLock::new())
            .collect()
    });
    cells
        .get(index)?
        .get_or_init(|| read_mixxx_profile(&mixxx_profile_dir()?, name, model))
        .as_deref()
}

/// The built-in, connection-only profiles. Only a positively identified primary input
/// can be used to try a profile or resolve a model-level Windows mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialProfile {
    /// An entry of the profile library, by index.
    Library(u16),
    Ddj200,
    Ddj400,
    Ddj800,
    Ddj1000,
    Rx3,
    OpusQuad,
    Grv6,
    ConsoleRmx,
    InstinctP8,
    Inpulse200,
    MixtrackProFx,
}

impl TrialProfile {
    /// The hand-made profiles, which have their own tests and controller-specific code.
    pub(crate) const ALL: [Self; 11] = [
        Self::Ddj200,
        Self::Ddj400,
        Self::Ddj800,
        Self::Ddj1000,
        Self::Rx3,
        Self::OpusQuad,
        Self::Grv6,
        Self::ConsoleRmx,
        Self::InstinctP8,
        Self::Inpulse200,
        Self::MixtrackProFx,
    ];

    /// Every built-in profile: the hand-made ones first, then the library.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .chain((0..library::LIBRARY.len() as u16).map(Self::Library))
    }

    /// Select templates by hand for general-purpose controllers and models with
    /// ambiguous port names. They apply to one connection and never claim a port.
    pub(crate) fn templates() -> impl Iterator<Item = Self> {
        Self::all().filter(|p| p.is_template() && p.has_data())
    }

    pub(crate) fn template_menu_label(self) -> String {
        if !self.is_template() {
            return self.model().to_owned();
        }
        let origin = match self.provenance() {
            Some((source, _)) if source.starts_with("Mixxx ") => "Mixxx",
            _ => "Recordbox",
        };
        format!("{} · {origin}", self.model())
    }

    pub(crate) fn is_template(self) -> bool {
        self.library().is_some_and(|p| p.template)
    }

    fn library(self) -> Option<&'static library::LibraryProfile> {
        match self {
            Self::Library(index) => library::LIBRARY.get(usize::from(index)),
            _ => None,
        }
    }

    /// Where a library profile comes from and its licence, for Controller setup and reports.
    pub fn provenance(self) -> Option<(&'static str, &'static str)> {
        self.library().map(|p| (p.source, p.licence))
    }

    pub fn model(self) -> &'static str {
        if let Some(profile) = self.library() {
            return profile.model;
        }
        match self {
            Self::Library(_) => "",
            Self::Ddj200 => "DDJ-200",
            Self::Ddj400 => "DDJ-400",
            Self::Ddj800 => "DDJ-800",
            Self::Ddj1000 => "DDJ-1000",
            Self::Rx3 => "XDJ-RX3",
            Self::OpusQuad => "OPUS-QUAD",
            Self::Grv6 => "DDJ-GRV6",
            Self::ConsoleRmx => "DJ Console Rmx",
            Self::InstinctP8 => "DJControl Instinct P8",
            Self::Inpulse200 => "DJControl Inpulse 200",
            Self::MixtrackProFx => "Mixtrack Pro FX",
        }
    }

    pub(crate) fn has_data(self) -> bool {
        !self.csv().is_empty()
    }

    pub(crate) fn csv(self) -> &'static [u8] {
        match self {
            Self::Library(index) => {
                let Some(profile) = self.library() else {
                    return &[];
                };
                match profile.data {
                    library::ProfileData::Authored(bytes) => bytes,
                    library::ProfileData::External(name) => {
                        external_mixxx_data(usize::from(index), name, profile.model).unwrap_or(&[])
                    }
                }
            }
            Self::Ddj200 => include_bytes!("midi/profiles/DDJ-200.csv"),
            Self::Ddj400 => include_bytes!("midi/profiles/DDJ-400.csv"),
            Self::Ddj800 => include_bytes!("midi/profiles/DDJ-800.csv"),
            Self::Ddj1000 => include_bytes!("midi/profiles/DDJ-1000.csv"),
            Self::Rx3 => include_bytes!("midi/profiles/XDJ-RX3.csv"),
            Self::OpusQuad => include_bytes!("midi/profiles/OPUS-QUAD.csv"),
            Self::Grv6 => include_bytes!("midi/profiles/DDJ-GRV6.csv"),
            Self::ConsoleRmx => include_bytes!("midi/profiles/DJ Console Rmx.csv"),
            Self::InstinctP8 => include_bytes!("midi/profiles/DJControl Instinct P8.csv"),
            Self::Inpulse200 => include_bytes!("midi/profiles/DJControl Inpulse 200.csv"),
            Self::MixtrackProFx => include_bytes!("midi/profiles/Mixtrack Pro FX.csv"),
        }
    }

    pub(crate) fn setup_tip(self) -> &'static str {
        match self {
            Self::Library(_) => self.library().map_or("", |p| p.tip),
            Self::Ddj200 => "Connect the DDJ-200 by USB for two-deck MIDI control. Choose the audio output in Preferences.",
            Self::Ddj400 => "Connect the DDJ-400 by USB and use its MIDI controller mode for DJ software.",
            Self::Ddj800 | Self::Ddj1000 => "Close AlphaTheta rekordbox to enter general MIDI mode. Utilities can force this mode with SLIP REVERSE lit. Select the connected USB input and a four-deck PERFORMANCE layout for all layers.",
            Self::Rx3 => "Choose SOURCE → SOFTWARE CONTROL and press LOAD for each deck. Set MIXER MODE to MIDI CONTROL to use the software mixer.",
            Self::OpusQuad => "Choose SOURCE → SOFTWARE CONTROL and press LOAD 1/3 or LOAD 2/4 for each side. Select a four-deck PERFORMANCE layout for decks 3 and 4.",
            Self::Grv6 => "Connect the device USB port. In a four-deck PERFORMANCE layout the DECK buttons switch between decks 1/3 and 2/4.",
            Self::ConsoleRmx => "Choose the original DJ Console Rmx MIDI port and set MIDI channel 2 in the Hercules control panel. Choose the audio output separately in Preferences.",
            Self::InstinctP8 => "Connect the Instinct P8 by USB on MIDI channel 1. Select CUE or SAMPLE on the controller to use the corresponding pads.",
            Self::Inpulse200 => "Connect the original Inpulse 200 by USB. Use HOTCUE for cues or hold the second pad mode button for SAMPLER.",
            Self::MixtrackProFx => "Connect the Mixtrack Pro FX by USB and select a two-deck PERFORMANCE layout. Choose the audio output in Preferences.",
        }
    }

    fn branded_label(self) -> Option<&'static str> {
        match self {
            Self::ConsoleRmx => Some("Hercules DJ Console Rmx"),
            Self::InstinctP8 => Some("Hercules DJControl Instinct P8"),
            Self::Inpulse200 => Some("Hercules DJControl Inpulse 200"),
            Self::MixtrackProFx => Some("Numark Mixtrack Pro FX"),
            _ => None,
        }
    }

    fn primary_label(self, name: &str) -> bool {
        if let Some(profile) = self.library() {
            return profile
                .labels
                .iter()
                .any(|label| name.eq_ignore_ascii_case(label));
        }
        if matches!(
            self,
            Self::Ddj200
                | Self::Ddj400
                | Self::Ddj800
                | Self::Ddj1000
                | Self::Rx3
                | Self::OpusQuad
                | Self::Grv6
        ) {
            return IMPORT_LABELS.iter().any(|family| {
                family[0] == self.model() && family.iter().any(|s| name.eq_ignore_ascii_case(s))
            });
        }
        name.eq_ignore_ascii_case(self.model())
            || self
                .branded_label()
                .is_some_and(|label| name.eq_ignore_ascii_case(label))
            || self == Self::ConsoleRmx
                && ["DJ Console Rmx MIDI", "Hercules DJ Console Rmx MIDI"]
                    .iter()
                    .any(|label| name.eq_ignore_ascii_case(label))
            || self == Self::MixtrackProFx
                && ["Mixtrack Pro FX MIDI 1", "Numark Mixtrack Pro FX MIDI 1"]
                    .iter()
                    .any(|label| name.eq_ignore_ascii_case(label))
    }
}

#[cfg(test)]
#[test]
fn templates_claim_no_port_and_load() {
    let templates: Vec<_> = TrialProfile::templates().collect();
    assert!(!templates.is_empty());
    for profile in templates {
        let model = profile.model();
        assert!(library_labels(profile).is_empty(), "{model}");
        for name in [
            model.to_owned(),
            format!("MIDIIN ({model})"),
            format!("{model}:{model} MIDI 1 24:0"),
        ] {
            assert_ne!(
                trial_profile(&name),
                Some(profile),
                "{name} selected a template automatically"
            );
        }
        let map = crate::midi_map::MidiMap::load(model, Some(profile.csv()), None)
            .unwrap_or_else(|()| panic!("{model}"));
        // Converted surfaces need several controls to be worth a template; an authored template
        // can be as small as the device's useful controls (the NTS-3 pad has two).
        let least = if profile.library().is_some_and(|p| p.licence == "MIT") {
            2
        } else {
            6
        };
        assert!(
            map.rejected == 0 && map.live_inputs().count() >= least,
            "{model}"
        );
    }
}

#[cfg(test)]
#[test]
fn nanokontrol2_template_routes_configured_ccs_without_claiming_a_connection() {
    use crate::midi_map::{MidiMap, Val};

    let model = "Korg nanoKONTROL2";
    let profile = TrialProfile::templates()
        .find(|p| p.model() == model)
        .unwrap();
    for port in [model, "nanoKONTROL2", "MIDIIN (nanoKONTROL2)"] {
        assert_eq!(trial_profile(port), None);
    }
    let csv = CsvFile::parse(profile.csv()).unwrap();
    for row in csv.rows() {
        assert!(
            crate::midi::mapped_input_acts(model, row),
            "unknown action {}",
            row.name
        );
    }
    let mut map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
    assert_eq!(map.rejected, 0);
    assert_eq!(map.live_inputs().count(), 27);
    assert!(map.outputs.is_empty());

    for (cc, name, deck) in [
        (0, "ChannelFader", 1),
        (1, "ChannelFader", 2),
        (2, "CrossFader", 0),
        (21, "EQHigh", 2),
        (23, "CFXParameterCH2", 0),
    ] {
        let e = map.input_at(0xb000 | u16::from(cc)).unwrap();
        assert_eq!((e.name.as_str(), e.deck), (name, deck));
        assert_eq!(
            map.handle(&[0xb0, cc, 0], 0.0).unwrap().val.unit(),
            Some(0.0)
        );
        assert_eq!(
            map.handle(&[0xb0, cc, 127], 1.0).unwrap().val.unit(),
            Some(1.0)
        );
    }
    for (cc, name, deck) in [(32, "PlayPause", 1), (49, "Cue", 2), (71, "PAD4_HotCue", 2)] {
        let e = map.input_at(0xb000 | u16::from(cc)).unwrap();
        assert_eq!((e.name.as_str(), e.deck), (name, deck));
        assert_eq!(
            map.handle(&[0xb0, cc, 127], 2.0).unwrap().val,
            Val::On(true, 127)
        );
        assert_eq!(
            map.handle(&[0xb0, cc, 0], 3.0).unwrap().val,
            Val::On(false, 0)
        );
    }
    assert!(map.handle(&[0xb1, 32, 127], 4.0).is_none());
    assert!(map.handle(&[0xb0, 41, 127], 4.0).is_none());
}

#[cfg(test)]
#[test]
fn launchpad_mini_mk3_template_routes_programmer_grid_only() {
    use crate::midi_map::{MidiMap, Val};

    let model = "Novation Launchpad Mini MK3";
    let profile = TrialProfile::templates()
        .find(|p| p.model() == model)
        .unwrap();
    for port in [
        model,
        "LPMiniMK3 MIDI",
        "LPMiniMK3 DAW",
        "MIDIIN2 (LPMiniMK3)",
    ] {
        assert_eq!(trial_profile(port), None);
    }
    let csv = CsvFile::parse(profile.csv()).unwrap();
    for row in csv.rows() {
        assert!(
            crate::midi::mapped_input_acts(model, row),
            "unknown action {}",
            row.name
        );
    }
    let mut map = MidiMap::load(model, Some(profile.csv()), None).unwrap();
    assert_eq!(map.rejected, 0);
    assert_eq!(map.live_inputs().count(), 24);
    assert!(map.outputs.is_empty());
    for (note, name, deck) in [
        (81, "PAD1_HotCue", 1),
        (78, "PAD8_HotCue", 2),
        (61, "PlayPause", 1),
        (68, "4BeatLoop", 2),
    ] {
        let e = map.input_at(0x9000 | u16::from(note)).unwrap();
        assert_eq!((e.name.as_str(), e.deck), (name, deck));
        assert_eq!(
            map.handle(&[0x90, note, 127], 0.0).unwrap().val,
            Val::On(true, 127)
        );
        assert_eq!(
            map.handle(&[0x90, note, 0], 1.0).unwrap().val,
            Val::On(false, 0)
        );
    }
    assert!(map.handle(&[0xb0, 89, 127], 2.0).is_none());
    assert!(map.handle(&[0x90, 11, 127], 2.0).is_none());
    assert!(map.handle(&[0x91, 81, 127], 2.0).is_none());
}

#[cfg(test)]
#[test]
fn sq1_template_replays_two_sampler_lanes_but_ignores_transport() {
    use crate::midi::{mapped_input_acts, registry, Act};
    use crate::midi_map::{MidiMap, Val};

    let name = "Korg SQ-1";
    let profile = TrialProfile::templates()
        .find(|p| p.model() == name)
        .unwrap();
    assert_eq!(profile.template_menu_label(), "Korg SQ-1 · Recordbox");
    for port in [
        name,
        "SQ-1",
        "SQ-1 MIDI IN",
        "MIDIIN (SQ-1)",
        "SQ-1:SQ-1 MIDI 1 32:0",
    ] {
        assert!(trial_profile(port).is_none(), "{port} must not auto-claim");
    }
    let csv = CsvFile::parse(profile.csv()).unwrap();
    assert!(csv.rows().all(|row| mapped_input_acts(name, row)));
    let mut map = MidiMap::load(name, Some(profile.csv()), None).unwrap();
    map.tag_inputs(|name| registry().tag(name));
    assert_eq!(map.rejected, 0);
    assert_eq!(map.live_inputs().count(), 16);
    assert!(map.outputs.is_empty());

    for lane in 0..=1u8 {
        for i in 0..8u8 {
            let slot = lane * 8 + i;
            let note = 48 + i;
            for (status, vel, pressed) in [
                (0x90 + lane, 64, true),
                (0x90 + lane, 0, false),
                (0x80 + lane, 12, false),
            ] {
                let edge = map.handle(&[status, note, vel], 1.0).unwrap();
                assert_eq!(
                    registry().get(edge.tag).unwrap().act,
                    Act::SequenceSamplerPad(slot)
                );
                assert_eq!(
                    (edge.deck, edge.val),
                    (0, Val::On(pressed, if pressed { 64 } else { 0 }))
                );
            }
        }
    }
    for msg in [
        [0x90, 47, 64],
        [0x91, 56, 64],
        [0x92, 48, 64],
        [0xb0, 48, 64],
    ] {
        assert!(map.handle(&msg, 2.0).is_none());
    }
    for status in [0xf8, 0xfa, 0xfb, 0xfc, 0xfe] {
        assert!(map.handle(&[status], 2.0).is_none());
    }
}

#[cfg(test)]
#[test]
fn nts3_template_holds_the_master_beat_fx_while_the_pad_is_touched() {
    use crate::midi::{mapped_input_acts, registry, Act};
    use crate::midi_map::{MidiMap, Val};

    let name = "Korg NTS-3";
    let profile = TrialProfile::templates()
        .find(|p| p.model() == name)
        .unwrap();
    assert_eq!(profile.template_menu_label(), "Korg NTS-3 · Recordbox");
    for port in [
        name,
        "NTS-3 kaoss pad kit",
        "NTS-3",
        "MIDIIN (NTS-3 kaoss pad kit)",
        "NTS-3 kaoss pad kit:NTS-3 kaoss pad kit MIDI 1 32:0",
    ] {
        assert!(trial_profile(port).is_none(), "{port} must not auto-claim");
    }
    let csv = CsvFile::parse(profile.csv()).unwrap();
    assert!(csv.rows().all(|row| mapped_input_acts(name, row)));
    let mut map = MidiMap::load(name, Some(profile.csv()), None).unwrap();
    map.tag_inputs(|name| registry().tag(name));
    assert_eq!(map.rejected, 0);
    assert_eq!(map.live_inputs().count(), 2);
    assert!(map.outputs.is_empty());

    // Total FX touch, CC 102: on while touched, off when released.
    for (value, pressed) in [(127, true), (0, false)] {
        let edge = map.handle(&[0xb0, 102, value], 1.0).unwrap();
        assert_eq!(
            registry().get(edge.tag).unwrap().act,
            Act::FxAssignHold(0, crate::fx::MASTER as u8)
        );
        assert_eq!(edge.val, Val::On(pressed, value));
    }
    // Total FX pad Y, CC 13 with its LSB on CC 45: Beat FX 1 level/depth.
    let _ = map.handle(&[0xb0, 13, 0x40], 2.0);
    let edge = map.handle(&[0xb0, 45, 0], 2.0).unwrap();
    assert_eq!(registry().get(edge.tag).unwrap().act, Act::FxLevel(0, 0));
    // Pad X, freeze, depth, the FX 1-4 controls, other channels and notes stay unmapped.
    for msg in [
        [0xb0, 12, 64],
        [0xb0, 103, 127],
        [0xb0, 14, 64],
        [0xb0, 80, 32],
        [0xb0, 106, 127],
        [0xb1, 102, 127],
        [0x90, 102, 127],
    ] {
        assert!(map.handle(&msg, 3.0).is_none(), "{msg:02x?}");
    }
}

#[cfg(test)]
#[test]
fn generated_pioneer_profiles_route_their_rows() {
    use crate::midi::mapped_input_acts;

    let mut checked = 0;
    for profile in library::LIBRARY {
        let library::ProfileData::Authored(bytes) = profile.data else {
            continue;
        };
        if !profile.source.contains("generated from AlphaTheta") {
            continue;
        }
        let csv = CsvFile::parse(bytes).unwrap();
        for row in csv.rows() {
            if row.input.iter().all(Option::is_none) {
                continue;
            }
            // Numbered pad banks and velocity-sampler pressure are routed by the pad-mode
            // work; every other generated row must reach an action already.
            if row.name.contains("_PadMode") || row.name.ends_with("+Velocity") {
                continue;
            }
            assert!(
                mapped_input_acts(profile.model, row),
                "{}: {}",
                profile.model,
                row.name
            );
            checked += 1;
        }
    }
    assert!(checked > 1500, "{checked}");
}

/// The MIDI port names a library profile claims (empty for the hand-made profiles).
pub(crate) fn library_labels(profile: TrialProfile) -> &'static [&'static str] {
    profile.library().map_or(&[], |p| p.labels)
}

fn win_primary_label(name: &str) -> Option<&str> {
    let (prefix, rest) = name.split_once('(')?;
    prefix
        .eq_ignore_ascii_case("MIDIIN ")
        .then_some(rest)?
        .strip_suffix(')')
}

#[cfg(test)]
#[test]
fn hercules_primary_model_headers_and_output_claims_stay_with_their_endpoint() {
    for profile in [TrialProfile::InstinctP8, TrialProfile::Inpulse200] {
        let canonical = profile.model();
        let brand = profile.branded_label().unwrap();
        let alsa = format!("{canonical}:{canonical} MIDI 1 51:0");
        let kernel_label = format!("{brand} MIDI 1");
        let truncated = format!("{brand}:{} 52:0", &kernel_label[..31]);
        let dir = tempfile::tempdir().unwrap();
        for label in [brand, canonical] {
            std::fs::write(dir.path().join(mapping_name(label)), empty_user_file(label)).unwrap();
        }
        for primary in [
            canonical,
            brand,
            &format!("MIDIIN ({brand})"),
            &alsa,
            &truncated,
        ] {
            assert_eq!(trial_profile(primary), Some(profile), "{primary}");
            assert!(factory_matches(primary, canonical), "{primary}");
            assert!(device_matches(primary, brand), "{primary}");
            let preferred = if primary.contains(brand) {
                brand
            } else {
                canonical
            };
            assert_eq!(
                factory_file(dir.path(), primary),
                Some(dir.path().join(mapping_name(preferred))),
                "{primary}"
            );
        }
        let candidates = vec![
            format!("MIDIOUT2 ({canonical})"),
            format!("MIDIOUT ({canonical})"),
        ];
        assert_eq!(
            paired_output(&format!("MIDIIN ({canonical})"), &candidates),
            Some(1)
        );
        assert_eq!(paired_output(&alsa, &[alsa.clone(), alsa.clone()]), None);
        for wrong in [
            format!("{canonical} MK2"),
            format!("{canonical} 2"),
            format!("{canonical}:{canonical} MIDI 1 51:1"),
            format!("{canonical}:MIDI 2 51:0"),
            format!("MIDIIN2 ({canonical})"),
            format!("MIDIOUT ({canonical})"),
            format!("{brand}:{} 52:0", &kernel_label[..29]),
            format!("DJControl:{canonical} MIDI 1 51:0"),
        ] {
            assert_eq!(trial_profile(&wrong), None, "{wrong}");
            assert!(!factory_matches(&wrong, canonical), "{wrong}");
            assert!(!factory_matches(&wrong, brand), "{wrong}");
        }
    }
    for sibling in [
        "DJ Control Instinct",
        "DJControl Instinct",
        "DJControl Inpulse 300",
        "DJControl Inpulse 200 MK2",
    ] {
        // A sibling may have its own library profile, never a hand-made one of another model.
        assert!(
            !trial_profile(sibling).is_some_and(|p| TrialProfile::ALL.contains(&p)),
            "{sibling}"
        );
    }
}

#[cfg(test)]
#[test]
fn original_rmx_matches_the_named_primary_endpoint_only() {
    let profile = TrialProfile::ConsoleRmx;
    let model = profile.model();
    for name in [
        "DJ Console RMX",
        "Hercules DJ Console Rmx",
        "DJ Console Rmx MIDI",
        "MIDIIN (Hercules DJ Console RMX MIDI)",
        "Hercules DJ Console RMX:Hercules DJ Console RMX MIDI 1 24:0",
    ] {
        assert_eq!(trial_profile(name), Some(profile), "{name}");
        assert!(factory_matches(name, model), "{name}");
    }
    for name in [
        "DJ Console Rmx2",
        "DJ Console Rmx 2",
        "Hercules DJ Console Rmx 2",
        "DJControl Inpulse Rmx",
        "MIDIIN2 (DJ Console Rmx)",
        "MIDIOUT (DJ Console Rmx)",
        "Hercules:Hercules DJ Console Rmx 24:0",
        "DJ Console Rmx:DJ Console Rmx MIDI 1 24:1",
        "DJ Console Rmx:MIDI 2 24:0",
    ] {
        assert_ne!(trial_profile(name), Some(profile), "{name}");
        assert!(!factory_matches(name, model), "{name}");
        assert!(!factory_matches(name, "Hercules DJ Console Rmx"), "{name}");
    }
}

#[cfg(test)]
#[test]
fn mixtrack_pro_fx_matches_only_its_primary_input() {
    let profile = TrialProfile::MixtrackProFx;
    let model = profile.model();
    let brand = profile.branded_label().unwrap();
    for name in [
        brand,
        "MIDIIN (Numark Mixtrack Pro FX)",
        "MixTrack Pro FX MIDI 1",
        "Numark Mixtrack Pro FX:Mixtrack Pro FX MIDI 1 24:0",
        "Mixtrack Pro FX:Numark Mixtrack Pro FX MIDI 1 24:0",
    ] {
        assert_eq!(trial_profile(name), Some(profile), "{name}");
        assert!(device_matches(name, model), "{name}");
        assert!(device_matches(name, brand), "{name}");
    }
    for name in [
        "MixTrack",
        "Numark MixTrack",
        "Mixtrack Pro",
        "Mixtrack Pro II",
        "Mixtrack Pro 3",
        "Mixtrack Platinum FX",
        "Numark Mixtrack Platinum FX",
        "MIDIIN2 (Numark Mixtrack Pro FX)",
        "MIDIOUT (Numark Mixtrack Pro FX)",
        "Mixtrack Pro FX 2",
        "Numark Mixtrack Pro FX 2",
        "Numark Mixtrack Pro FX:Numark Mixtrack Pro FX MIDI 1 24:1",
        "Numark Mixtrack Pro FX:MIDI 2 24:0",
        "MixTrack:Mixtrack Pro FX MIDI 1 24:0",
        "Mixtrack:Mixtrack Pro FX 24:0",
        "Numark:Numark Mixtrack Pro FX 24:0",
    ] {
        assert_ne!(trial_profile(name), Some(profile), "{name}");
        assert!(!factory_matches(name, model), "{name}");
        assert!(!factory_matches(name, brand), "{name}");
    }
}

/// Players whose MIDI channel, chosen on the unit, is its deck (#145). Two identical units
/// can share a profile because their messages never overlap unless the user picks one channel.
const CHANNEL_ADDRESSED_PLAYERS: [&str; 5] = [
    "CDJ-2000",
    "CDJ-2000NXS",
    "CDJ-2000NXS2",
    "CDJ-3000",
    "CDJ-3000X",
];

// WinMM can prepend an instance number to the primary port of a second identical device
// (the original Rmx, a second CDJ). That establishes its hardware profile, not its saved
// map identity.
fn numbered_primary(port: &str) -> Option<(&str, TrialProfile)> {
    let label = win_primary_label(port).unwrap_or(port);
    let (number, model) = label.split_once("- ")?;
    if !number.bytes().all(|b| b.is_ascii_digit()) || !number.parse::<u8>().is_ok_and(|n| n >= 2) {
        return None;
    }
    if TrialProfile::ConsoleRmx.primary_label(model) {
        return Some((label, TrialProfile::ConsoleRmx));
    }
    TrialProfile::all()
        .find(|profile| {
            CHANNEL_ADDRESSED_PLAYERS.contains(&profile.model()) && profile.primary_label(model)
        })
        .map(|profile| (label, profile))
}

// ALSA can truncate a USB endpoint at 31 bytes. Only accept truncation of the
// appended suffix, with the entire known client label intact on port zero.
fn truncated_alsa_primary(client: &str, endpoint: &str) -> bool {
    const WIDTH: usize = 31;
    const SUFFIX: &str = " MIDI 1";
    if endpoint.len() != WIDTH || client.len() >= WIDTH || client.len() + SUFFIX.len() <= WIDTH {
        return false;
    }
    endpoint
        .split_at_checked(client.len())
        .is_some_and(|(model, tail)| {
            model.eq_ignore_ascii_case(client) && tail.eq_ignore_ascii_case(&SUFFIX[..tail.len()])
        })
}

pub fn trial_profile(name: &str) -> Option<TrialProfile> {
    if let Some((_, profile)) = numbered_primary(name) {
        return Some(profile);
    }
    TrialProfile::all().find(|profile| {
        let wrapper = win_primary_label(name).is_some_and(|label| profile.primary_label(label));
        profile.primary_label(name)
            || wrapper
            || alsa_endpoint(name).is_some_and(|(client, port, _, id)| {
                let suffix = port.len().saturating_sub(" MIDI 1".len());
                id == 0
                    && profile.primary_label(client)
                    && (profile.primary_label(port)
                        || port.eq_ignore_ascii_case("MIDI 1")
                        || truncated_alsa_primary(client, port)
                        || port
                            .get(suffix..)
                            .is_some_and(|s| s.eq_ignore_ascii_case(" MIDI 1"))
                            && port
                                .get(..suffix)
                                .is_some_and(|label| profile.primary_label(label)))
            })
    })
}

#[cfg(test)]
#[test]
fn branded_pioneer_midi_detection_keeps_models_and_secondary_ports_separate() {
    for model in [
        "DDJ-200",
        "DDJ-400",
        "DDJ-800",
        "DDJ-1000",
        "DDJ-GRV6",
        "OPUS-QUAD",
        "DDJ-FLX2",
        "DDJ-FLX4",
        "DDJ-FLX6",
        "DDJ-FLX10",
        "XDJ-RX3",
        "XDJ-AZ",
        "DDJ-RB",
        "DDJ-REV1",
        "XDJ-XZ",
        "DDJ-SB3",
        "DDJ-1000SRT",
    ] {
        let brand = format!("Pioneer DJ {model}");
        for port in [
            brand.clone(),
            format!("MIDIIN ({brand})"),
            format!("{brand}:{brand} MIDI 1 51:0"),
        ] {
            assert_eq!(
                trial_profile(&port).map(TrialProfile::model),
                Some(model),
                "{port}"
            );
            assert_eq!(imported_model(&port), Some(model), "{port}");
            assert!(device_matches(&port, model), "{port}");
        }
        for port in [
            format!("MIDIIN2 ({brand})"),
            format!("MIDIOUT ({brand})"),
            format!("{brand}:{brand} MIDI 2 51:1"),
            format!("{brand}X"),
        ] {
            assert_ne!(
                trial_profile(&port).map(TrialProfile::model),
                Some(model),
                "{port}"
            );
            assert_eq!(imported_model(&port), None, "{port}");
            assert!(!factory_matches(&port, model), "{port}");
        }
    }
    for port in [
        "MIDIIN (Pioneer DJ XDJ-RX3 MIDI)",
        "XDJ-RX3:Pioneer DJ XDJ-RX3 MIDI 1 56:0",
    ] {
        assert_eq!(trial_profile(port), Some(TrialProfile::Rx3), "{port}");
        assert_eq!(imported_model(port), Some("XDJ-RX3"), "{port}");
    }
    assert_ne!(trial_profile("Pioneer DJ XDJ-RX2"), Some(TrialProfile::Rx3));
    for (port, model) in [
        ("XDJ-AZ MIDI", "XDJ-AZ"),
        ("MIDIIN (XDJ-XZ (1))", "XDJ-XZ"),
        ("MIDIIN (AlphaTheta DDJ-FLX4)", "DDJ-FLX4"),
        ("Pioneer DJ DDJ-FLX6-GT", "DDJ-FLX6"),
    ] {
        assert_eq!(trial_profile(port).map(TrialProfile::model), Some(model));
        assert_eq!(imported_model(port), Some(model));
    }
    for port in [
        "XDJ-XZ (2)",
        "Pioneer DJ XDJ-XZ (2)",
        "XDJ-XZ:XDJ-XZ (2) 24:0",
        "MIDIIN2 (XDJ-XZ)",
        "DDJ-REV7",
        "DDJ-RB2",
        "XDJ-AZ:XDJ-RX3 MIDI 1 51:0",
    ] {
        assert_eq!(trial_profile(port), None, "{port}");
        assert_eq!(imported_model(port), None, "{port}");
    }
}

#[cfg(test)]
#[test]
fn mixtrack_generation_never_inherits_its_predecessors_factory_file() {
    let dir = tempfile::tempdir().unwrap();
    for older in [
        "Mixtrack",
        "Mixtrack Pro",
        "Numark Mixtrack",
        "Numark Mixtrack Pro",
    ] {
        let label = format!("{older} 3");
        let old = dir.path().join(mapping_name(older));
        std::fs::write(old, empty_user_file(older)).unwrap();
        let ports = [
            label.clone(),
            format!("MIDIIN ({label})"),
            format!("{label}:{label} MIDI 1 24:0"),
        ];
        for port in &ports {
            assert_eq!(
                trial_profile(port).map(TrialProfile::model),
                Some("Mixtrack (Pro) 3")
            );
            assert!(!factory_matches(port, older), "{port}");
            assert_eq!(factory_file(dir.path(), port), None, "{port}");
        }
        let current = dir.path().join(mapping_name(&label));
        std::fs::write(&current, empty_user_file(&label)).unwrap();
        for port in &ports {
            assert_eq!(
                factory_file(dir.path(), port).as_ref(),
                Some(&current),
                "{port}"
            );
        }
    }
    assert!(factory_matches("DDJ-FLX4 2", "DDJ-FLX4"));
}

#[cfg(test)]
#[test]
fn trial_accepts_only_unambiguous_primary_inputs() {
    for profile in TrialProfile::ALL {
        let model = profile.model();
        for name in [
            model.to_owned(),
            format!("MIDIIN ({model})"),
            format!("{model}:{model} MIDI 1 24:0"),
            format!("{model}:MIDI 1 134:0"),
        ] {
            assert_eq!(trial_profile(&name), Some(profile), "{name}");
            assert!(device_matches(&name, model), "{name}");
        }
        for name in [
            format!("Virtual {model}"),
            format!("MIDIOUT ({model})"),
            format!("MIDIIN2 ({model})"),
            format!("{model}:{model} MIDI 2 24:0"),
            format!("{model}:{model} MIDI 1 24:1"),
            format!("Other:{model} MIDI 1 24:0"),
        ] {
            assert_eq!(trial_profile(&name), None, "{name}");
            assert!(
                !factory_matches(&name, model),
                "secondary endpoint inherited a primary mapping: {name}"
            );
        }
    }
    // The original XDJ-RX and the RX2 have their own generated profiles, never the RX3's.
    for name in ["XDJ-RX", "XDJ-RX2"] {
        let profile = trial_profile(name).unwrap_or_else(|| panic!("{name}"));
        assert_ne!(profile, TrialProfile::Rx3, "{name}");
        assert_eq!(profile.model(), name);
    }
    for name in [
        "XDJ-RX30",
        "OPUS-QUAD 2",
        "OPUS-QUAD PRO",
        "DDJ-GRV",
        "DDJ-GRV60",
        "DDJ-GRV6 CTRL",
    ] {
        assert_eq!(trial_profile(name), None);
    }
    for name in [
        "DDJ-GRV6 Midi1",
        "DDJ-GRV6 MIDI 1",
        "MIDIIN (DDJ-GRV6 MIDI1)",
        "DDJ-GRV6:DDJ-GRV6 MIDI1 24:0",
    ] {
        assert_eq!(trial_profile(name), Some(TrialProfile::Grv6), "{name}");
        assert!(device_matches(name, "DDJ-GRV6"), "{name}");
    }
    for name in [
        "DDJ-GRV6 MIDI2",
        "MIDIIN2 (DDJ-GRV6 MIDI1)",
        "DDJ-GRV6:DDJ-GRV6 MIDI1 24:1",
    ] {
        assert_eq!(trial_profile(name), None, "{name}");
    }
}

pub fn alsa_key(name: &str) -> Option<String> {
    let (client, port, _, port_id) = alsa_endpoint(name)?;
    Some(format!("{client}:{port} #{port_id}"))
}

/// Recover one local delta from versions that included the transient client number
/// in its file name. A model-level header is insufficient to identify an old port.
pub fn legacy_file(dir: &Path, device: &str) -> Option<PathBuf> {
    let Some(key) = alsa_key(&header_name(device)) else {
        let path = dir.join(format!("{}.midi.csv", legacy_stem(device)));
        // Reserved names such as CON.midi.csv can open a device on Windows.
        if cfg!(windows) && path.file_name()? != std::ffi::OsStr::new(&mapping_name(device)) {
            return None;
        }
        return Some(path);
    };
    let old_dir = dir.join("recordbox-overrides");
    let (labels, _) = device.rsplit_once(' ')?;
    let prefix = file_stem(labels);
    // With long names, the old hash filename's prefix can also include the address;
    // the prefix before that address is always retained up to the truncation limit.
    let legacy_prefix = legacy_stem(labels);
    let mut found = None;
    for folder in [dir, old_dir.as_path()] {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.ends_with(".midi.csv")
                || !(name.starts_with(&prefix) || name.starts_with(&legacy_prefix))
            {
                continue;
            }
            if !entry.file_type().is_ok_and(|ty| ty.is_file()) {
                continue;
            }
            let path = entry.path();
            let Ok(bytes) = read_file(&path) else {
                continue;
            };
            let Ok(csv) = validate_import(device, &bytes) else {
                continue;
            };
            if bare_header(&csv) || alsa_key(&csv.device).as_ref() != Some(&key) {
                continue;
            }
            // A previous imported file can carry a model-only header. Only a raw
            // address header matching its historical filename identifies a port.
            let Some((_, address)) = csv.device.rsplit_once(' ') else {
                continue;
            };
            let old_port = format!("{labels} {address}");
            let old_path = if folder == dir {
                dir.join(format!("{}.midi.csv", legacy_stem(&old_port)))
            } else {
                hashed_file(dir, &file_stem(&old_port), &old_port)
            };
            if path != old_path {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(path);
        }
    }
    found
}

// Paired factory labels share their routing on the primary endpoint. The connected
// port's own label always wins when a user has customized one of the files.
const IMPORT_LABELS: &[&[&str]] = &[
    &["DDJ-200", "Pioneer DDJ-200", "Pioneer DJ DDJ-200"],
    &["DDJ-400", "Pioneer DDJ-400", "Pioneer DJ DDJ-400"],
    &["DDJ-800", "Pioneer DDJ-800", "Pioneer DJ DDJ-800"],
    &["DDJ-1000", "Pioneer DDJ-1000", "Pioneer DJ DDJ-1000"],
    &[
        "DDJ-GRV6",
        "DDJ-GRV6 MIDI1",
        "DDJ-GRV6 MIDI 1",
        "Pioneer DJ DDJ-GRV6",
        "AlphaTheta DDJ-GRV6",
    ],
    &["XDJ-AN"],
    &[
        "OPUS-QUAD",
        "OPUS-QUAD MIDI",
        "Pioneer OPUS-QUAD",
        "Pioneer DJ OPUS-QUAD",
        "Pioneer DJ OPUS-QUAD MIDI",
    ],
    &["XDJ-RR", "Pioneer DJ XDJ-RR", "Pioneer DJ XDJ-RR MIDI"],
    &["XDJ-RX2", "Pioneer DJ XDJ-RX2", "Pioneer DJ XDJ-RX2 MIDI"],
    &[
        "XDJ-RX3",
        "XDJ-RX3 MIDI",
        "Pioneer XDJ-RX3",
        "Pioneer DJ XDJ-RX3",
        "Pioneer DJ XDJ-RX3 MIDI",
    ],
];

fn import_family(label: &str) -> Option<&'static [&'static str]> {
    // The manifest is the single source of primary port names for library DDJs
    // and XDJs. Its first label is the canonical device used by action routing.
    IMPORT_LABELS
        .iter()
        .copied()
        .chain(
            library::LIBRARY
                .iter()
                .filter(|p| p.model.starts_with("DDJ-") || p.model.starts_with("XDJ-"))
                .map(|p| p.labels),
        )
        .find(|labels| labels.iter().any(|s| s.eq_ignore_ascii_case(label)))
}

fn primary_import(port: &str) -> Option<(&str, &'static [&'static str])> {
    if let Some((client, endpoint, _, id)) = alsa_endpoint(port) {
        let labels = import_family(client)?;
        if id != 0 {
            return None;
        }
        if endpoint.eq_ignore_ascii_case("MIDI 1") || truncated_alsa_primary(client, endpoint) {
            return Some((client, labels));
        }
        // ALSA can append a separate " MIDI 1" to the endpoint's full USB label.
        let end = endpoint.len().saturating_sub(" MIDI 1".len());
        let label = match endpoint.get(end..) {
            Some(suffix) if suffix.eq_ignore_ascii_case(" MIDI 1") => endpoint.get(..end)?,
            _ => endpoint,
        };
        return labels
            .iter()
            .any(|s| s.eq_ignore_ascii_case(label))
            .then_some((label, labels));
    }
    let label = win_primary_label(port).unwrap_or(port);
    Some((label, import_family(label)?))
}

pub(crate) fn imported_model(port: &str) -> Option<&'static str> {
    primary_import(port).map(|(_, labels)| labels[0])
}

fn known_primary_label(label: &str) -> bool {
    import_family(label).is_some()
        || TrialProfile::all().any(|profile| profile.primary_label(label))
}

fn names_for_mapping(port: &str) -> Vec<&str> {
    let mut names = vec![port];
    if let Some((label, _)) = numbered_primary(port) {
        // Same numbered primary port, with or without the WinMM wrapper.
        // Never inherit the unnumbered label or another numbered instance.
        if label != port {
            names.push(label);
        }
        return names;
    }
    if let Some((label, family)) = primary_import(port) {
        for candidate in std::iter::once(label).chain(family.iter().copied()) {
            if !names.iter().any(|s| s.eq_ignore_ascii_case(candidate)) {
                names.push(candidate);
            }
        }
        return names;
    }
    // A secondary ALSA endpoint can have an exact, port-specific file. It must
    // never inherit a primary-port factory map, including for built-in families.
    let profile = trial_profile(port);
    if let Some((client, _, _, id)) = alsa_endpoint(port) {
        if id != 0 || (profile.is_none() && known_primary_label(client)) {
            return names;
        }
    }
    if let Some(profile) = profile {
        let advertised =
            win_primary_label(port).or_else(|| alsa_endpoint(port).map(|(client, _, _, _)| client));
        // Drivers may expose a short or branded name. Prefer the connected
        // device's own spelling when both corresponding mapping files exist.
        // CDJ and DJM profiles list aliases for one model. Other library
        // profiles can group distinct devices under a common controller map.
        let aliases = if profile.model().starts_with("CDJ-") || profile.model().starts_with("DJM-")
        {
            library_labels(profile)
        } else {
            &[]
        };
        for name in advertised
            .into_iter()
            .chain([profile.model()])
            .chain(profile.branded_label())
            .chain(aliases.iter().copied())
        {
            if !names.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                names.push(name);
            }
        }
    }
    if let Some((client, endpoint, _, _)) = alsa_endpoint(port) {
        if endpoint.eq_ignore_ascii_case(client)
            || endpoint
                .strip_suffix(" MIDI 1")
                .is_some_and(|p| p.eq_ignore_ascii_case(client))
            || endpoint == "MIDI 1"
        {
            if !names.contains(&client) {
                names.push(client);
            }
        } else if endpoint.starts_with(client)
            && !known_primary_label(endpoint)
            && !duplicate_base(endpoint).is_some_and(known_primary_label)
        {
            // A generic vendor client cannot identify a particular controller.
            names.push(endpoint);
        }
    }
    names
}

pub fn device_matches(port: &str, header: &str) -> bool {
    names_for_mapping(port)
        .iter()
        .any(|name| header.eq_ignore_ascii_case(&header_name(name)))
        || alsa_key(header).is_some_and(|key| Some(key) == alsa_key(&header_name(port)))
}

fn duplicate_base(name: &str) -> Option<&str> {
    let (base, number) = name.rsplit_once(' ')?;
    if !number.parse::<u8>().is_ok_and(|n| (2..=16).contains(&n)) {
        return None;
    }
    // A generation number is part of the device identity. The older sibling's
    // factory file must not displace a stock Mixtrack (Pro) 3 mapping.
    if trial_profile(name).is_some() {
        return None;
    }
    if TrialProfile::ALL
        .iter()
        .any(|p| p.branded_label().is_some() && p.primary_label(base))
    {
        return None;
    }
    if base.to_ascii_uppercase().ends_with(" MIDI") && known_primary_label(base) {
        return None;
    }
    Some(base)
}

pub fn factory_matches(port: &str, header: &str) -> bool {
    device_matches(port, header)
        || names_for_mapping(port)
            .into_iter()
            .filter_map(duplicate_base)
            .any(|n| n.eq_ignore_ascii_case(header))
}

fn named_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let filename = mapping_name(name);
    let path = dir.join(&filename);
    if path.is_file() {
        return Some(path);
    }
    // A Windows or Mac mapping folder can be copied onto a case-sensitive filesystem.
    let mut entries = std::fs::read_dir(dir).ok()?.flatten().filter(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(&filename))
            && e.path().is_file()
    });
    let first = entries.next()?;
    entries.next().is_none().then(|| first.path())
}

pub fn factory_file(dir: &Path, port: &str) -> Option<PathBuf> {
    let names = names_for_mapping(port);
    for name in &names {
        if let Some(p) = named_file(dir, name) {
            return Some(p);
        }
    }
    // rekordbox's duplicate-unit convention, e.g. "DDJ-FLX4 2".
    for name in names {
        if let Some(base) = duplicate_base(name) {
            if let Some(p) = named_file(dir, base) {
                return Some(p);
            }
        }
    }
    None
}

pub fn native_user_dirs() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("RECORDBOX_MIDI_USER_DIR").filter(|p| !p.is_empty()) {
        return vec![dir.into()];
    }
    let Some(root) = dirs::data_dir() else {
        return Vec::new();
    };
    [
        "Pioneer/rekordbox6/MidiMappings",
        "Pioneer/rekordbox/MidiMappings",
        "AlphaTheta/rekordbox/MidiMappings",
    ]
    .iter()
    .map(|sub| root.join(sub))
    .collect()
}

pub fn native_user_files(dirs: &[PathBuf], port: &str) -> Vec<PathBuf> {
    names_for_mapping(port)
        .into_iter()
        .flat_map(|name| dirs.iter().filter_map(move |d| named_file(d, name)))
        .collect()
}

#[cfg(any(windows, test))]
fn windows_factory_dirs(program_files: &Path) -> Vec<PathBuf> {
    let mut installations = Vec::new();
    for vendor in ["rekordbox", "Pioneer", "AlphaTheta"] {
        let base = program_files.join(vendor);
        if let Ok(entries) = std::fs::read_dir(&base) {
            for item in entries.flatten() {
                let name = item.file_name().to_string_lossy().to_ascii_lowercase();
                if let Some(version) = name.strip_prefix("rekordbox ") {
                    if let Ok(parts) = version
                        .split('.')
                        .map(str::parse::<u32>)
                        .collect::<Result<Vec<_>, _>>()
                    {
                        installations.push((parts, item.path()));
                    }
                }
            }
        }
        installations.push((vec![], base));
    }
    installations.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    installations
        .into_iter()
        .flat_map(|(_, dir)| {
            [
                "MidiMappings",
                "Data/MidiMappings",
                "Resources/MidiMappings",
                "Data/Resources/MidiMappings",
            ]
            .map(|s| dir.join(s))
        })
        .filter(|d| d.is_dir())
        .collect()
}

pub fn factory_dirs() -> Vec<PathBuf> {
    if let Some(dir) = ["RECORDBOX_MIDI_FACTORY_DIR", "PREPDECK_MIDI_FACTORY"]
        .into_iter()
        .find_map(|k| std::env::var_os(k).filter(|p| !p.is_empty()))
    {
        return vec![dir.into()];
    }
    #[cfg(windows)]
    {
        return ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(std::env::var_os)
            .flat_map(|root| windows_factory_dirs(Path::new(&root)))
            .collect();
    }
    #[cfg(target_os = "macos")]
    {
        return [
            "/Applications/rekordbox 7/rekordbox.app",
            "/Applications/rekordbox 6/rekordbox.app",
            "/Applications/rekordbox.app",
        ]
        .iter()
        .map(|p| Path::new(p).join("Contents/Resources/MidiMappings"))
        .collect();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Vec::new()
    }
}

/// A complete mapping has one device header and can contain comments or empty separators.
/// Factory FLX6 files contain anonymous read-only indicator slots. Keep their exact bytes
/// in the CSV without creating a binding or sending any packet to those addresses.
pub(crate) fn reserved_indicator(raw: &str) -> bool {
    let mut c = raw.split(',');
    if c.next() != Some("") || c.next() != Some("") || c.next() != Some("Indicator") {
        return false;
    }
    if !c.by_ref().take(5).all(str::is_empty) {
        return false;
    }
    let Some(code) = c.next() else { return false };
    if code.len() != 4 || u16::from_str_radix(code, 16).is_err() {
        return false;
    }
    if !c.by_ref().take(4).all(str::is_empty) {
        return false;
    }
    c.next()
        .is_some_and(|opts| opts.split(';').any(|o| o == "RO"))
        && c.next().is_some()
}

/// Factory DDJ-WeGO4 and XDJ-AERO files declare a few controls with a function, a type and
/// MIDI codes but no name, so there is nothing to bind. Keep their exact bytes like the
/// reserved indicator slots and bind nothing, as the reader of installed files already does.
pub(crate) fn unnamed_control(raw: &str) -> bool {
    let cells: Vec<&str> = raw.split(',').collect();
    let code = |cell: &&str| cell.len() <= 4 && cell.bytes().all(|b| b.is_ascii_hexdigit());
    cells.len() >= 15
        && cells[0].is_empty()
        && !cells[1].trim().is_empty()
        && !cells[2].trim().is_empty()
        && cells[3..13].iter().all(code)
        && cells[3..13].iter().any(|cell| !cell.is_empty())
}

pub fn parse_mapping(bytes: &[u8]) -> std::io::Result<CsvFile> {
    use std::io::{Error, ErrorKind::InvalidData};
    let file = CsvFile::parse(bytes)
        .map_err(|_| Error::new(InvalidData, "Expected a version 1 MIDI mapping CSV."))?;
    let bad_header = || {
        Error::new(
            InvalidData,
            "Expected one MIDI mapping header: @file,1,<device name>.",
        )
    };
    let mut header_seen = false;
    // Inspect the original header bytes as well as the parsed rows. A broken
    // UTF-8 device label must not be silently replaced and routed to another port.
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let raw_lines = body.split(|&byte| byte == b'\n');
    for (index, (line, raw)) in file.lines.iter().zip(raw_lines).enumerate() {
        if line.raw.trim_start().starts_with('#')
            || line.raw.chars().all(|c| c == ',' || c.is_whitespace())
        {
            continue;
        }
        let mut fields = line.raw.split(',');
        if fields
            .next()
            .is_some_and(|k| k.eq_ignore_ascii_case("@file"))
        {
            let version = fields.next();
            let label = fields.next().unwrap_or_default();
            // Some factory files pad the header to the row width. A nonempty
            // fourth field is not padding and cannot be part of a device label.
            if header_seen
                || version.map(str::trim) != Some("1")
                || label.trim().is_empty()
                || label.chars().any(char::is_control)
                || fields.any(|f| !f.trim().is_empty())
                || std::str::from_utf8(raw).is_err()
            {
                return Err(bad_header());
            }
            header_seen = true;
        } else if !header_seen {
            return Err(bad_header());
        } else if line.row.is_none()
            && !reserved_indicator(&line.raw)
            && !unnamed_control(&line.raw)
        {
            return Err(Error::new(
                InvalidData,
                format!("Invalid MIDI mapping row on line {}.", index + 1),
            ));
        }
    }
    if !header_seen {
        return Err(bad_header());
    }
    Ok(file)
}

pub fn validate_import(port: &str, bytes: &[u8]) -> std::io::Result<CsvFile> {
    let file = parse_mapping(bytes)?;
    if !device_matches(port, &file.device) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "The mapping belongs to a different MIDI device.",
        ));
    }
    Ok(file)
}

/// User exports use the selected port's spelling, with the original version-1
/// three-field header and Windows CRLF. Don't write a file we cannot re-import.
pub fn validate_export(port: &str, bytes: &[u8]) -> std::io::Result<()> {
    if !bytes.starts_with(empty_user_file(port).as_bytes()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Invalid MIDI export header for the selected device.",
        ));
    }
    validate_import(port, bytes).map(|_| ())
}

/// Old recordbox versions wrote a bare header automatically at first connect.
pub fn bare_header(file: &CsvFile) -> bool {
    file.lines.iter().all(|line| {
        line.raw.trim().is_empty()
            || line
                .raw
                .split(',')
                .next()
                .is_some_and(|f| f.eq_ignore_ascii_case("@file"))
    })
}

pub fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind::InvalidData, Read};
    const LIMIT: u64 = 8 * 1024 * 1024;
    if !std::fs::metadata(path)?.is_file() {
        return Err(Error::new(
            InvalidData,
            "Expected a regular MIDI mapping file.",
        ));
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::new(InvalidData, "MIDI mapping exceeds 8 MiB."));
    }
    Ok(bytes)
}

pub fn atomic_write<'a>(
    path: &Path,
    bytes: &[u8],
    create_parent: bool,
    protected_dirs: impl Iterator<Item = &'a PathBuf>,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};
    let full = std::path::absolute(path)?;
    let parent = full
        .parent()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Missing mapping file name."))?;
    let existing = parent
        .ancestors()
        .find(|p| p.exists())
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "Missing mapping directory."))?;
    let destination = existing
        .canonicalize()?
        .join(full.strip_prefix(existing).map_err(Error::other)?);
    let target = path.canonicalize().ok();
    if protected_dirs
        .filter_map(|dir| dir.canonicalize().ok())
        .any(|dir| {
            destination.starts_with(&dir) || target.as_ref().is_some_and(|p| p.starts_with(&dir))
        })
    {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "The original Rekordbox mapping folder is read-only in recordbox.",
        ));
    }
    if create_parent {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Return an output only for a unique exact name or a unique directional sibling.
/// Preserve WinMM's port number and ALSA's client identifier to distinguish devices.
pub fn paired_output(input: &str, outputs: &[String]) -> Option<usize> {
    fn unique(mut hits: impl Iterator<Item = usize>) -> Option<usize> {
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }
    fn counterpart(input: &str) -> Option<String> {
        let input = input.to_ascii_lowercase();
        if let Some(rest) = input.strip_prefix("midiin") {
            if let Some((number, device)) = rest.split_once(" (") {
                if number.chars().all(|c| c.is_ascii_digit())
                    && device.ends_with(')')
                    && device.len() > 1
                {
                    return Some(format!("midiout{number} ({device}"));
                }
            }
        }
        for (from, to) in [(" input", " output"), (" in", " out"), (" (in)", " (out)")] {
            if let Some(base) = input.strip_suffix(from).filter(|s| !s.trim().is_empty()) {
                return Some(format!("{base}{to}"));
            }
        }
        None
    }
    let exact: Vec<_> = outputs
        .iter()
        .enumerate()
        .filter_map(|(i, n)| (n == input).then_some(i))
        .collect();
    if !exact.is_empty() {
        return unique(exact.into_iter());
    }
    let alsa = alsa_endpoint(input);
    let other = counterpart(alsa.map(|(_, leaf, _, _)| leaf).unwrap_or(input))?;
    unique(outputs.iter().enumerate().filter_map(|(i, n)| {
        let matched = match (alsa, alsa_endpoint(n)) {
            (Some((client, _, id, _)), Some((out_client, leaf, out_id, _))) => {
                id == out_id && client == out_client && leaf.eq_ignore_ascii_case(&other)
            }
            (None, None) => n.eq_ignore_ascii_case(&other),
            _ => false,
        };
        matched.then_some(i)
    }))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_without_a_name_keep_their_bytes_and_bind_nothing() {
        let unnamed = [
            ",Example+Shift,Rotary,B001,,,,,,,,,,,",
            ",Example,Button,9001,0,1,2,3,,,,,,,",
        ];
        let text = format!(
            "@file,1,Test\r\nPlay,Play,Button,900B,0,1,,,,,,,,,\r\n{}\r\n{}\r\n",
            unnamed[0], unnamed[1]
        );
        let file = parse_mapping(text.as_bytes()).unwrap();
        assert_eq!(file.rows().count(), 1);
        assert_eq!(file.to_bytes(), text.as_bytes());
        assert!(unnamed.iter().all(|line| unnamed_control(line)));
        // A function, a type and at least one valid code are required.
        for invalid in [
            ",,Button,9001,,,,,,,,,,,",
            ",Example,,9001,,,,,,,,,,,",
            ",Example,Button,,,,,,,,,,,,",
            ",Example,Button,90ZZ,,,,,,,,,,,",
            ",Example,Button,9001",
        ] {
            assert!(!unnamed_control(invalid), "{invalid}");
            let err = parse_mapping(format!("@file,1,Test\n{invalid}").as_bytes())
                .err()
                .unwrap();
            assert!(err.to_string().contains("line 2"), "{invalid}");
        }
    }

    #[test]
    fn deck_cells_are_offsets_full_codes_or_absent() {
        // Base and deck offsets: the offset goes into the status byte.
        let r = Row::parse(
            "PlayPause,PlayPause,Button,900B,0,1,2,3,900B,0,1,,,Fast;Priority=50,Play/Pause",
        )
        .unwrap();
        assert_eq!(
            r.input,
            [None, Some(0x900B), Some(0x910B), Some(0x920B), Some(0x930B)]
        );
        assert_eq!(r.output, [None, Some(0x900B), Some(0x910B), None, None]);
        assert_eq!(r.kind, Kind::Button);
        assert!(r.opts.fast && r.opts.priority == 50 && !r.opts.ro);
        // Pads: channel offsets 7, 9, 11, 13.
        let r = Row::parse("PAD1_HotCue,PAD1,Pad,9000,7,9,11,13,9000,7,9,11,13,Fast,").unwrap();
        assert_eq!(
            r.input,
            [None, Some(0x9700), Some(0x9900), Some(0x9B00), Some(0x9D00)]
        );
        // No base: full codes per deck.
        let r = Row::parse("Load,Load,Button,,9646,9647,9648,9649,,,,,,,").unwrap();
        assert_eq!(
            r.input,
            [None, Some(0x9646), Some(0x9647), Some(0x9648), Some(0x9649)]
        );
        // Base alone: one mapping without a deck.
        let r = Row::parse("CrossFader,CrossFader,KnobSliderHiRes,B61F,,,,,,,,,,,").unwrap();
        assert_eq!(r.input, [Some(0xB61F), None, None, None, None]);
        assert!(r.kind.is_14bit());
        // JogTimestamp: a two-digit base, the deck cell in its low bits.
        let r = Row::parse("JogTimestamp,JogTimestamp,JogTimestamp,E0,0,1,,,,,,,,RO,").unwrap();
        assert_eq!(r.input, [None, Some(0xE0), Some(0xE1), None, None]);
        // Unknown type text is a Button; fewer than 15 fields, an empty name or a '#' is no row.
        assert_eq!(
            Row::parse("X,Y,Whatever,9001,,,,,,,,,,,").unwrap().kind,
            Kind::Button
        );
        assert!(Row::parse("X,Y,Button,9001").is_none());
        assert!(Row::parse(",,,,,,,,,,,,,,").is_none());
        assert!(
            Row::parse("#WheelSearch,WheelSearch,JogRotate,B026,0,1,,,,,,,,RO,Pitch Bend")
                .is_none()
        );
        // More than 15 fields: the first 15 count, the rest is kept.
        let r = Row::parse("A,B,Button,9001,,,,,,,,,,,c,x,y,z,w").unwrap();
        assert_eq!(r.comment, "c");
        assert_eq!(r.line(), "A,B,Button,9001,,,,,,,,,,,c,x,y,z,w");
    }

    #[test]
    fn options_parse_and_are_written_in_rekordboxs_order() {
        let o = Opts::parse("Dual;Priority=100;Max=16383;Min=1;Value=130;Blink=500;fast;RO");
        assert_eq!(
            o,
            Opts {
                ro: true,
                fast: true,
                dual: true,
                blink: 500,
                value: 130,
                min: 1,
                max: 16383,
                priority: 100,
                ..Opts::default()
            }
        );
        assert_eq!(
            o.text(),
            "RO;Fast;Blink=500;Value=130;Min=1;Max=16383;Priority=100;Dual;"
        );
        assert_eq!(Opts::parse(""), Opts::default());
        assert_eq!(Opts::default().text(), "");
        // Unknown names are skipped; a name with an empty value counts as 1.
        assert_eq!(Opts::parse("Colour=3;Fast=;").text(), "Fast;");
        assert_eq!(Opts::parse(&o.text()), o);
    }

    #[test]
    fn nonstandard_signed_jog_split_round_trips_and_ignores_invalid_values() {
        let options = Opts::parse("Fast;JogSignedSplit=100;");
        assert_eq!(options.jog_signed_split, 100);
        assert_eq!(Opts::parse(&options.text()), options);
        for value in ["0", "128", "-1", "abc"] {
            assert_eq!(
                Opts::parse(&format!("JogSignedSplit={value}")).jog_signed_split,
                0
            );
        }
    }

    #[test]
    fn a_file_reads_and_writes_back_unchanged() {
        let src = b"\xEF\xBB\xBF@file,1,My Device,,,,,,,,,,,,\r\n#name,function,type\r\n,,,,,,,,,,,,,,\r\n# Deck,,,,,,,,,,,,,,\r\nPlayPause,PlayPause,Button,900B,0,1,,,900B,0,1,,,Fast;Priority=50,Play/Pause\r\nlast,line,Button,9001,,,,,,,,,,,";
        let f = CsvFile::parse(src).unwrap();
        assert!(f.bom);
        assert_eq!(f.device, "My Device");
        assert_eq!(f.rows().count(), 2);
        assert_eq!(f.to_bytes(), src.to_vec());
        assert_eq!(
            CsvFile::parse(b"PlayPause,PlayPause,Button,900B,,,,,,,,,,,\r\n"),
            Err(CsvError::NotSupported)
        );
        assert_eq!(
            CsvFile::parse(b"@file,2,X\r\n"),
            Err(CsvError::NotSupported)
        );
    }

    /// Minimal synthetic cases built from the four observed Windows export shapes.
    /// The supplied private maps are not embedded in the repository.
    #[test]
    fn windows_rekordbox_map_headers_import_export_and_import_again() {
        use crate::midi_map::MidiMap;
        let cases = [
            (
                "loopMIDI Port",
                vec![("FX1-1", "", Kind::KnobSlider, 0, Some(0xbd40), None, "")],
            ),
            (
                "FAD.9",
                vec![
                    (
                        "ChannelFader",
                        "",
                        Kind::KnobSlider,
                        1,
                        Some(0xb010),
                        None,
                        "Fast;",
                    ),
                    (
                        "ChannelFader",
                        "",
                        Kind::KnobSlider,
                        4,
                        Some(0xb011),
                        None,
                        "Fast;",
                    ),
                    (
                        "NoFunction",
                        "",
                        Kind::Button,
                        4,
                        Some(0xb012),
                        Some(0xb012),
                        "",
                    ),
                    (
                        "NoFunction",
                        "",
                        Kind::Button,
                        0,
                        Some(0xb013),
                        Some(0xb013),
                        "",
                    ),
                ],
            ),
            (
                "2- Hercules DJ Console Rmx MIDI",
                vec![
                    (
                        "PlayPause",
                        "",
                        Kind::Button,
                        1,
                        Some(0xb021),
                        Some(0xb021),
                        "Fast;Blink=1000;Priority=50;",
                    ),
                    (
                        "LoopHalf",
                        "",
                        Kind::Button,
                        2,
                        Some(0xb031),
                        Some(0xb030),
                        "Fast;",
                    ),
                ],
            ),
            (
                "Hercules DJ Console Rmx MIDI",
                vec![
                    ("LoopHalf", "", Kind::Button, 1, Some(0xb022), None, "Fast;"),
                    ("LoopHalf", "", Kind::Button, 1, None, Some(0xb024), "Fast;"),
                    (
                        "NoFunction",
                        "SlipReverse",
                        Kind::Button,
                        2,
                        Some(0xb025),
                        Some(0xb025),
                        "Fast;",
                    ),
                    (
                        "NoFunction",
                        "",
                        Kind::Button,
                        1,
                        Some(0xb026),
                        None,
                        "Fast;",
                    ),
                ],
            ),
        ];
        let live = |map: &MidiMap| {
            let mut input: Vec<_> = map.live_inputs().map(|i| i.e.clone()).collect();
            let mut output = map.outputs.clone();
            input.sort_by_key(|e| e.code);
            output.sort_by_key(|e| (e.code, e.deck));
            (input, output)
        };
        for (port, rows) in cases {
            // Build the input header independently of the exporter.
            let expected_header = format!("@file,1,{port}\r\n");
            let mut source = expected_header.clone();
            for (action, function, kind, deck, i, o, options) in rows {
                let mut input = [None; 5];
                let mut output = [None; 5];
                input[deck] = i;
                output[deck] = o;
                source.push_str(
                    &Row::new(
                        action,
                        function,
                        kind,
                        input,
                        output,
                        Opts::parse(options),
                        "",
                    )
                    .line(),
                );
                source.push_str("\r\n");
            }
            let imported = validate_import(port, source.as_bytes()).unwrap();
            assert_eq!(imported.to_bytes(), source.as_bytes());
            let map = MidiMap::load(port, None, Some(source.as_bytes())).unwrap();
            let export = map.save_text();
            assert_eq!(
                export.split_once("\r\n").unwrap().0,
                expected_header.trim_end()
            );
            assert!(!export.replace("\r\n", "").contains('\n'));
            assert!(validate_export(port, export.as_bytes()).is_ok());
            assert_eq!(
                live(&map),
                live(&MidiMap::load(port, None, Some(export.as_bytes())).unwrap())
            );
            assert!(validate_import("Unrelated port", export.as_bytes()).is_err());
        }
        assert!(validate_import(
            "Hercules DJ Console Rmx MIDI",
            b"@file,1,2- Hercules DJ Console Rmx MIDI\r\n"
        )
        .is_err());
        assert!(validate_import(
            "2- Hercules DJ Console Rmx MIDI",
            b"@file,1,Hercules DJ Console Rmx MIDI\r\n"
        )
        .is_err());
    }

    #[test]
    fn numbered_windows_rmx_finds_its_profile_but_never_claims_another_ports_map() {
        let plain = "Hercules DJ Console Rmx MIDI";
        let numbered = "2- Hercules DJ Console Rmx MIDI";
        let wrapped = "MIDIIN (2- Hercules DJ Console Rmx MIDI)";
        for port in [numbered, wrapped] {
            assert_eq!(trial_profile(port), Some(TrialProfile::ConsoleRmx));
            assert_eq!(crate::midi_map::jog_counts(port), 128.0);
            assert!(device_matches(port, numbered));
            assert!(!device_matches(port, plain));
            assert!(!device_matches(port, "3- Hercules DJ Console Rmx MIDI"));
            assert_ne!(
                local_file(Path::new("mappings"), port),
                local_file(Path::new("mappings"), plain)
            );
        }
        assert!(!device_matches(plain, numbered));
        assert!(trial_profile("MIDIIN2 (2- Hercules DJ Console Rmx MIDI)").is_none());
        assert!(trial_profile("2- Hercules DJ Console Rmx2 MIDI").is_none());
    }

    #[test]
    fn template_labels_distinguish_the_two_korg_mappings_without_claiming_ports() {
        let labels: Vec<_> = TrialProfile::templates()
            .map(TrialProfile::template_menu_label)
            .collect();
        assert!(labels
            .iter()
            .any(|label| label == "Korg nanoKONTROL2 · Recordbox"));
        assert!(labels.iter().any(|label| label == "nanoKONTROL · Mixxx"));
        assert!(trial_profile("Korg nanoKONTROL2").is_none());
        assert!(trial_profile("nanoKONTROL").is_none());
        assert_eq!(
            labels
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            labels.len()
        );
    }

    #[test]
    fn malformed_or_ambiguous_headers_do_not_import_or_export() {
        for data in [
            b"@file,1,FAD.9,unexpected\r\n".as_slice(),
            b"@file,2,FAD.9\r\n",
            b"@file,1,\r\n",
            b"@file,1,FAD.9\r\n@file,1,FAD.9\r\n",
            b"PlayPause,,Button,900B,,,,,,,,,,,\r\n@file,1,FAD.9\r\n",
            b"@file,1,FAD.9\0\r\n",
            b"@file,1,FAD.9\xff\r\n",
        ] {
            assert!(parse_mapping(data).is_err(), "{data:?}");
            assert!(validate_export("FAD.9", data).is_err(), "{data:?}");
        }
        assert!(validate_import("FAD.9", b"\xef\xbb\xbf# comment\n@FILE,1,FAD.9,,,\n").is_ok());
        assert!(validate_export("FAD.9", b"@file,1,FAD.9\n").is_err());
    }

    #[test]
    fn mixed_jog_wire_formats_are_not_grouped_into_the_wrong_csv_row() {
        let mixed = b"@file,1,FAD.9\r\nJogScratch,,JogRotate,,B023,,,,,,,,,,\r\nJogScratch,,JogRotate,,,B123,,,,,,,,JogSigned;,\r\n";
        let map = crate::midi_map::MidiMap::load("FAD.9", None, Some(mixed)).unwrap();
        let exported = map.save_text();
        let mut restored =
            crate::midi_map::MidiMap::load("FAD.9", None, Some(exported.as_bytes())).unwrap();
        use crate::midi_map::Val;
        assert_eq!(
            restored.handle(&[0xb0, 0x23, 65], 1.0).unwrap().val,
            Val::Jog {
                delta: 1,
                t_ms: 1.0
            }
        );
        assert_eq!(
            restored.handle(&[0xb1, 0x23, 127], 1.0).unwrap().val,
            Val::Jog {
                delta: -1,
                t_ms: 1.0
            }
        );
    }

    #[test]
    fn the_users_file_is_written_as_rekordbox_writes_it() {
        let e = |name: &str, kind: Kind, deck: u8, code: u16, opts: Opts| Entry {
            name: name.into(),
            function: name.into(),
            kind,
            deck,
            code,
            opts,
            comment: String::new(),
            user: true,
        };
        let fast = Opts {
            fast: true,
            blink: 1000,
            priority: 50,
            ..Default::default()
        };
        let ins = vec![
            e("PlayPause", Kind::Button, 1, 0x900B, fast),
            e("PlayPause", Kind::Button, 2, 0x910B, fast),
            e(
                "CrossFader",
                Kind::KnobSlider,
                0,
                0xB61F,
                Opts {
                    fast: true,
                    ..Default::default()
                },
            ),
            e("NoFunction", Kind::Button, 1, 0x9010, Opts::default()),
        ];
        let mut outs = vec![
            e("PlayPause", Kind::Button, 1, 0x900B, fast),
            e("PlayPause", Kind::Button, 2, 0x910B, fast),
            e("TempoUp", Kind::Indicator, 1, 0x9034, Opts::default()),
        ];
        // A factory entry (not changed by the user) is not written.
        outs.push(Entry {
            user: false,
            ..e("Sync", Kind::Button, 1, 0x9058, Opts::default())
        });
        let text = save_delta("My Device", &ins, &outs);
        assert_eq!(
            text,
            "@file,1,My Device\r\n\
             CrossFader,CrossFader,KnobSlider,B61F,,,,,,,,,,Fast;,\r\n\
             NoFunction,NoFunction,Button,,9010,,,,,,,,,,\r\n\
             PlayPause,PlayPause,Button,,900B,910B,,,,900B,910B,,,Fast;Blink=1000;Priority=50;,\r\n\
             TempoUp,TempoUp,Indicator,,,,,,,9034,,,,,\r\n"
        );
        // It reads back to the same entries.
        let f = CsvFile::parse(text.as_bytes()).unwrap();
        let (mut i2, mut o2) = (vec![], vec![]);
        for r in f.rows() {
            let (a, b) = entries(r, true);
            i2.extend(a);
            o2.extend(b);
        }
        let norm = |v: &[Entry]| {
            let mut k: Vec<(String, u8, u16, Kind, Opts)> = v
                .iter()
                .filter(|e| e.user)
                .map(|e| (e.name.clone(), e.deck, e.code, e.kind, e.opts))
                .collect();
            k.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
            k
        };
        assert_eq!(norm(&i2), norm(&ins));
        assert_eq!(norm(&o2), norm(&outs));
        // Two codes of one function on the same deck take two lines.
        let two = vec![
            e("PlayPause", Kind::Button, 1, 0x900B, fast),
            e("PlayPause", Kind::Button, 1, 0x900E, fast),
        ];
        assert_eq!(save_delta("D", &two, &[]).lines().count(), 3);
        assert_eq!(export_name("XDJ-XZ (1)/a:b"), "XDJ-XZ (1)_a_b.csv");
        assert_eq!(mapping_name("Studio/A:B"), "Studio_A_B.midi.csv");
        assert_eq!(empty_user_file("X"), "@file,1,X\r\n");
    }

    /// Every factory file of the installed rekordbox: read, write back byte for byte; every
    /// row's options survive rekordbox's own option text; and the whole mapping written the
    /// way rekordbox saves a user file reads back to the same codes. Skipped when rekordbox
    /// is not installed.
    #[test]
    fn factory_files_round_trip() {
        if let Some(dir) = factory_dirs().into_iter().find(|p| p.is_dir()) {
            check_factory_files(&dir, false);
        }
    }

    #[test]
    #[ignore = "requires RECORDBOX_TEST_MIDI_7219_DIR pointing to the native 7.2.19 mapping collection"]
    fn native_7219_factory_corpus() {
        let dir = std::env::var_os("RECORDBOX_TEST_MIDI_7219_DIR")
            .expect("Set the 7.2.19 MIDI fixture directory");
        check_factory_files(Path::new(&dir), true);
    }

    fn check_factory_files(dir: &Path, compare_7219_counts: bool) {
        let rd = std::fs::read_dir(dir).unwrap();
        let (mut files, mut rows, mut canonical, mut entries_n, mut bare_lf) =
            (0usize, 0usize, 0, 0, 0);
        // Mapping files rekordbox added after 7.2.19 (the version the counts were taken from).
        const NEWER_FILES: [&str; 1] = ["DJM-A7"];
        let mut newer: Vec<(String, usize)> = vec![];
        let mut kinds: std::collections::HashMap<&'static str, usize> = Default::default();
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(fname) = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            let Some(port) = fname.strip_suffix(".midi.csv") else {
                continue;
            };
            let bytes = std::fs::read(&p).unwrap();
            let f = CsvFile::parse(&bytes).unwrap_or_else(|e| panic!("{fname}: {e:?}"));
            files += 1;
            if NEWER_FILES.contains(&port) {
                newer.push((port.to_string(), f.rows().count()));
            }
            assert_eq!(f.to_bytes(), bytes, "{fname} does not write back unchanged");
            assert!(
                f.device.eq_ignore_ascii_case(port),
                "{fname}: @file names {}",
                f.device
            );
            bare_lf += f.lines.iter().filter(|l| l.end == "\n").count();
            let (mut ins, mut outs) = (vec![], vec![]);
            for r in f.rows() {
                rows += 1;
                *kinds.entry(r.kind.text()).or_default() += 1;
                // The type text is one of the vocabulary (or one of the four rows without one).
                assert!(
                    r.cells[2].is_empty()
                        || Kind::from_text(&r.cells[2]).text() == r.cells[2]
                        || r.cells[2].starts_with(port.split(' ').next().unwrap_or(""))
                        || r.kind == Kind::Button,
                    "{fname}: type {}",
                    r.cells[2]
                );
                assert_eq!(Opts::parse(&r.opts.text()), r.opts, "{fname}: {}", r.line());
                if r.opts.text().trim_end_matches(';') == r.cells[13].trim_end_matches(';') {
                    canonical += 1;
                }
                // The same row in rekordbox's own layout (full codes) means the same codes.
                let again = Row::parse(
                    &Row::new(
                        &r.name,
                        &r.function,
                        r.kind,
                        r.input,
                        r.output,
                        r.opts,
                        &r.comment,
                    )
                    .line(),
                );
                if r.kind != Kind::JogTimestamp && !r.comment.contains(',') {
                    let again = again.unwrap_or_else(|| panic!("{fname}: {}", r.line()));
                    assert_eq!(
                        (again.input, again.output, again.opts, again.kind),
                        (r.input, r.output, r.opts, r.kind),
                        "{fname}: {}",
                        r.line()
                    );
                }
                let (a, b) = entries(r, true);
                ins.extend(a);
                outs.extend(b);
            }
            entries_n += ins.len() + outs.len();
            // Saved as a user file and read again: the same set of (name, deck, code, type, options).
            let saved = save_delta(&f.device, &ins, &outs);
            assert!(saved.starts_with(&format!("@file,1,{}\r\n", f.device)));
            assert!(
                !saved.replace("\r\n", "").contains('\n'),
                "{fname}: bare LF in the saved file"
            );
            let g = CsvFile::parse(saved.as_bytes()).unwrap();
            let (mut i2, mut o2) = (vec![], vec![]);
            for r in g.rows() {
                let (a, b) = entries(r, true);
                i2.extend(a);
                o2.extend(b);
            }
            let norm = |v: &[Entry]| {
                let mut k: Vec<(String, u8, u16, u8, Opts)> = v
                    .iter()
                    .filter(|e| e.kind != Kind::JogTimestamp)
                    .map(|e| (e.name.clone(), e.deck, e.code, e.kind.switch_type(), e.opts))
                    .collect();
                k.sort_by(|a, b| (&a.0, a.1, a.2, a.3).cmp(&(&b.0, b.1, b.2, b.3)));
                k.dedup();
                k
            };
            assert_eq!(norm(&i2), norm(&ins), "{fname}: inputs after a save");
            assert_eq!(norm(&o2), norm(&outs), "{fname}: outputs after a save");
        }
        eprintln!("factory_files_round_trip: {files} files, {rows} rows ({canonical} with options already in rekordbox's order), {entries_n} codes, {bare_lf} lines ending in a bare LF; kinds {kinds:?}");
        // rekordbox 7.2.19 shipped 69 files with 13,505 rows; 7.2.20 (installed on this machine
        // on 2026-11-27) adds DJM-A7.midi.csv (12 rows). Every file found was checked above;
        // the 7.2.19 set must still be there unchanged in size.
        if !compare_7219_counts {
            return;
        }
        assert!(
            files >= 69,
            "{files} mapping files: fewer than rekordbox 7.2.19 shipped"
        );
        assert_eq!(
            files - newer.len(),
            69,
            "files added after 7.2.19 other than {NEWER_FILES:?}"
        );
        assert_eq!(
            rows - newer.iter().map(|x| x.1).sum::<usize>(),
            13505,
            "rows of the 7.2.19 files"
        );
    }

    #[test]
    fn alsa_learned_file_survives_client_renumbering_and_distinguishes_ports() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let old = "Deck:Deck MIDI 1 24:0";
        let now = "Deck:Deck MIDI 1 43:0";
        assert_eq!(local_file(dir, old), local_file(dir, now));
        for different in [
            "Deck:Deck MIDI 1 43:1",
            "Deck:Knobs 43:0",
            "Other:Deck MIDI 1 43:0",
        ] {
            assert_ne!(local_file(dir, different), local_file(dir, now));
            assert!(!device_matches(different, old));
        }
        let saved = format!("{}# recordbox local override\r\n", empty_user_file(old));
        assert!(validate_import(now, saved.as_bytes()).is_ok());
        let old_hash = hashed_file(dir, &file_stem(old), old);
        std::fs::create_dir(old_hash.parent().unwrap()).unwrap();
        std::fs::write(&old_hash, &saved).unwrap();
        assert_eq!(legacy_file(dir, now).as_ref(), Some(&old_hash));
        assert!(!local_file(dir, now).exists(), "recovery must be read-only");
        let old_plain = dir.join(format!("{}.midi.csv", legacy_stem(old)));
        for unusable in [
            empty_user_file(old),
            format!("{}broken", empty_user_file(old)),
            format!("{}# generic model", empty_user_file("Deck")),
        ] {
            std::fs::write(&old_plain, unusable).unwrap();
            assert_eq!(legacy_file(dir, now).as_ref(), Some(&old_hash));
        }
        std::fs::write(&old_plain, &saved).unwrap();
        assert_eq!(
            legacy_file(dir, now),
            None,
            "two eligible histories are ambiguous"
        );
        assert_eq!(std::fs::read(&old_hash).unwrap(), saved.as_bytes());
        assert_eq!(std::fs::read(&old_plain).unwrap(), saved.as_bytes());
    }

    #[test]
    fn alsa_primary_truncation_keeps_the_full_known_model_and_only_the_kernel_suffix() {
        for (client, model) in [
            ("Numark Mixtrack Platinum FX", "Mixtrack Platinum FX"),
            ("Hercules DJControl Starlight", "DJControl Starlight"),
            ("Hercules DJControl Inpulse 300", "DJControl Inpulse 300"),
        ] {
            let full = format!("{client} MIDI 1");
            let leaf = &full[..31];
            let port = format!("{client}:{leaf} 24:0");
            assert_eq!(
                trial_profile(&port).map(TrialProfile::model),
                Some(model),
                "{port}"
            );
            assert!(device_matches(&port, client));
            assert!(device_matches(&port, model));
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join(mapping_name(model));
            std::fs::write(&path, empty_user_file(model)).unwrap();
            assert_eq!(factory_file(tmp.path(), &port).as_ref(), Some(&path));
            for wrong in [
                format!("{client}:{leaf} 24:1"),
                format!("{client}:{client} MIDI 2 24:0"),
                format!("{client}:{}X 24:0", &full[..30]),
                format!("{client}:{} 24:0", &full[..29]),
                format!("Other:{leaf} 24:0"),
            ] {
                assert_eq!(trial_profile(&wrong), None, "{wrong}");
                assert!(!device_matches(&wrong, model), "{wrong}");
                assert_eq!(factory_file(tmp.path(), &wrong), None, "{wrong}");
            }
        }
        let unknown = "Numark Mixtrack Platinum ZZ";
        let leaf = format!("{unknown} MIDI 1");
        let port = format!("{unknown}:{} 24:0", &leaf[..31]);
        assert_eq!(trial_profile(&port), None);
        assert!(!device_matches(&port, "Mixtrack Platinum FX"));
    }

    #[test]
    fn alsa_secondary_and_generic_vendor_ports_keep_exact_files_only() {
        for (port, header) in [
            ("Studio:Studio 24:1", "Studio"),
            ("Custom:Custom Keys 24:1", "Custom Keys"),
            ("Pioneer:Pioneer DJ DDJ-400 24:0", "Pioneer DJ DDJ-400"),
            ("Pioneer:Pioneer DJ DDJ-400 2 24:0", "Pioneer DJ DDJ-400"),
            ("Pioneer:Pioneer DJ XDJ-RX2 24:0", "Pioneer DJ XDJ-RX2"),
            (
                "Pioneer:Pioneer CDJ-2000nexus2 24:1",
                "Pioneer CDJ-2000nexus2",
            ),
            (
                "Hercules:Hercules DJControl Inpulse 200 24:0",
                "Hercules DJControl Inpulse 200",
            ),
            ("Pioneer DJM-750:DJM-750-K 24:1", "DJM-750-K"),
        ] {
            assert_eq!(trial_profile(port), None, "{port}");
            assert_eq!(imported_model(port), None, "{port}");
            assert!(!device_matches(port, header), "{port}");
            assert!(!factory_matches(port, header), "{port}");
            assert!(device_matches(port, &port.replace("24:", "55:")), "{port}");
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            std::fs::write(dir.join(mapping_name(header)), empty_user_file(header)).unwrap();
            assert_eq!(factory_file(dir, port), None, "{port}");
            let exact = dir.join(mapping_name(port));
            std::fs::write(&exact, empty_user_file(port)).unwrap();
            assert_eq!(factory_file(dir, port), Some(exact), "{port}");
        }
        assert!(device_matches("Custom:Custom Keys 24:0", "Custom Keys"));
        assert!(!factory_matches("DJM-750 MIDI 2", "DJM-750 MIDI"));
    }

    #[test]
    fn cdj_and_djm_lookup_shares_model_aliases_but_prefers_the_connected_device() {
        for (model, alias, sibling) in [
            ("CDJ-2000NXS2", "Pioneer CDJ-2000nexus2", "CDJ-2000NXS"),
            ("DJM-750", "DJM-750-K", "DJM-750MK2"),
            ("DJM-900NXS2", "Pioneer DJM-900nexus2", "DJM-900NXS"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let alternate = dir.join(mapping_name(alias));
            std::fs::write(&alternate, empty_user_file(alias)).unwrap();
            for port in [
                model.to_owned(),
                format!("MIDIIN ({model})"),
                format!("{model}:MIDI 1 24:0"),
            ] {
                assert!(device_matches(&port, alias), "{port}");
                assert_eq!(
                    factory_file(dir, &port).as_ref(),
                    Some(&alternate),
                    "{port}"
                );
            }
            for other in [
                sibling.to_owned(),
                format!("{model}X"),
                format!("MIDIIN2 ({model})"),
                format!("{model}:{alias} 24:1"),
                format!("{model}:{sibling} 24:0"),
            ] {
                assert!(!device_matches(&other, alias), "{other}");
                assert_eq!(factory_file(dir, &other), None, "{other}");
            }
            let canonical = dir.join(mapping_name(model));
            std::fs::write(&canonical, empty_user_file(model)).unwrap();
            assert!(device_matches(alias, model));
            assert_eq!(factory_file(dir, model).as_ref(), Some(&canonical));
            let wrapped = format!("MIDIIN ({alias})");
            assert_eq!(factory_file(dir, &wrapped).as_ref(), Some(&alternate));
            let custom = dir.join(mapping_name(&wrapped));
            std::fs::write(&custom, empty_user_file(&wrapped)).unwrap();
            assert_eq!(factory_file(dir, &wrapped).as_ref(), Some(&custom));
            assert_eq!(
                native_user_files(&[dir.to_owned()], &wrapped),
                vec![custom, alternate, canonical]
            );
            assert_ne!(local_file(dir, alias), local_file(dir, model));
        }
        assert!(!device_matches("Mixtrack 3", "Mixtrack Pro 3"));
    }

    #[test]
    fn numbered_cdj_alias_uses_its_own_mapping_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let alias = "Pioneer CDJ-2000nexus2";
        let numbered = "2- Pioneer CDJ-2000nexus2";
        let port = "MIDIIN (2- Pioneer CDJ-2000nexus2)";
        assert_eq!(
            trial_profile(port).map(TrialProfile::model),
            Some("CDJ-2000NXS2")
        );
        for other in [
            alias,
            "CDJ-2000NXS2",
            "2- CDJ-2000NXS2",
            "3- Pioneer CDJ-2000nexus2",
        ] {
            std::fs::write(dir.join(mapping_name(other)), empty_user_file(other)).unwrap();
            assert!(!device_matches(port, other));
            assert_ne!(local_file(dir, port), local_file(dir, other));
        }
        assert_eq!(factory_file(dir, port), None);
        let exact = dir.join(mapping_name(numbered));
        std::fs::write(&exact, empty_user_file(numbered)).unwrap();
        assert!(device_matches(port, numbered));
        assert_eq!(factory_file(dir, port), Some(exact));
    }

    #[test]
    fn midi_names_resolve_without_crossing_device_or_port_boundaries() {
        let names = |s: &[&str]| s.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            paired_output("DDJ-FLX4", &names(&["Other", "DDJ-FLX4"])),
            Some(1)
        );
        assert_eq!(
            paired_output(
                "Controller MIDI In",
                &names(&["Controller MIDI Out", "Other MIDI Out"])
            ),
            Some(0)
        );
        assert_eq!(
            paired_output(
                "MIDIIN2 (Controller)",
                &names(&["MIDIOUT (Controller)", "MIDIOUT2 (Controller)"])
            ),
            Some(1)
        );
        assert_eq!(
            paired_output(
                "Deck:Deck In 24:0",
                &names(&["Deck:Deck Out 25:0", "Deck:Deck Out 24:1"])
            ),
            Some(1)
        );
        // Two midir virtual fixtures are separate ALSA clients even with identical labels.
        assert_eq!(
            paired_output(
                "test:recordbox controller 128:0",
                &names(&["test:recordbox controller 129:0"])
            ),
            None
        );
        assert_eq!(
            paired_output("Deck In", &names(&["Deck Out", "DECK OUT"])),
            None
        );
        assert_eq!(paired_output("Deck", &names(&["Deck", "Deck"])), None);
        assert_eq!(paired_output("Deck", &names(&["Other"])), None);
        assert!(device_matches("DDJ-FLX4:DDJ-FLX4 MIDI 1 24:0", "DDJ-FLX4"));
        assert!(!device_matches("DDJ-FLX4:DDJ-FLX4 DAW 24:1", "DDJ-FLX4"));
        assert!(!device_matches("MIDIIN2 (Controller)", "Controller"));
        assert!(factory_matches("DDJ-FLX4 2", "DDJ-FLX4"));
        assert!(!device_matches("DDJ-FLX4 2", "DDJ-FLX4"));
    }

    #[test]
    fn mapping_filenames_are_portable_and_colliding_ports_save_separately() {
        let root = Path::new("mappings");
        for unsafe_name in ["CON", "nul.txt", "LPT9", "..", "a/../b", "tail. ", "Deck,A"] {
            assert!(local_file(root, unsafe_name).starts_with(root.join("recordbox-overrides")));
            assert_ne!(export_name(unsafe_name), "CON.csv");
        }
        assert_eq!(local_file(root, "DDJ-FLX4"), root.join("DDJ-FLX4.midi.csv"));
        assert_eq!(export_name("nul.txt"), "_nul.txt.csv");
        assert_ne!(local_file(root, "Studio/A"), local_file(root, "Studio:A"));
        assert_ne!(local_file(root, "Studio/A"), local_file(root, "Studio_A"));
        let long = "🎵".repeat(250);
        assert!(export_name(&long).len() < 255);
        assert!(validate_import("Deck,A", empty_user_file("Deck,A").as_bytes()).is_ok());
        assert!(validate_import("Test", "@file,1,Test\n🎵é broken row".as_bytes()).is_err());
        assert!(validate_import("Test", b"@file,1,Test\n@file,1,Other").is_err());
    }

    #[test]
    fn legacy_sanitized_file_cannot_be_overwritten_by_a_device_with_that_literal_name() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("Studio_A.midi.csv");
        std::fs::write(&legacy, b"@file,1,Studio/A\n").unwrap();
        let separate = local_file(temp.path(), "Studio_A");
        assert_ne!(separate, legacy);
        atomic_write(&separate, b"@file,1,Studio_A\n", true, std::iter::empty()).unwrap();
        assert_eq!(local_file(temp.path(), "Studio_A"), separate);
        assert_eq!(std::fs::read(legacy).unwrap(), b"@file,1,Studio/A\n");
        let native = temp.path().join("original");
        std::fs::create_dir(&native).unwrap();
        assert!(atomic_write(
            &native.join("sub/map.csv"),
            b"data",
            true,
            std::iter::once(&native)
        )
        .is_err());
        assert!(!native.join("sub").exists());
    }

    #[test]
    fn installed_windows_mapping_directories_are_sorted_by_version_number() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp
            .path()
            .join("rekordbox/rekordbox 7.2.9/Data/MidiMappings");
        let new = temp
            .path()
            .join("rekordbox/rekordbox 7.2.10/Data/MidiMappings");
        let unrelated = temp.path().join("Pioneer/Other application/MidiMappings");
        for p in [&old, &new, &unrelated] {
            std::fs::create_dir_all(p).unwrap();
        }
        assert_eq!(windows_factory_dirs(temp.path()), vec![new, old]);
    }

    #[test]
    fn a_second_identical_unit_uses_the_first_ones_file() {
        let d = std::env::temp_dir().join(format!("recordbox-midi-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("DDJ-FLX4.midi.csv"), "@file,1,DDJ-FLX4\r\n").unwrap();
        assert!(factory_file(&d, "DDJ-FLX4").is_some());
        assert!(factory_file(&d, "DDJ-FLX4 2").is_some());
        assert!(factory_file(&d, "DDJ-FLX42").is_none());
        assert!(factory_file(&d, "Launchpad").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
