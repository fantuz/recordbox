//! Direct USB input and lamps for the first Native Instruments Traktor Kontrol X1 (17cc:2305).
//!
//! The X1 has no class driver: it talks over one vendor bulk interface. Reports on endpoint
//! 0x84 carry its buttons, four encoders and eight knobs, and commands on endpoint 0x01 set the
//! report rate and its 31 lamps. Each control is encoded as the packet of its row in the
//! built-in map (profiles/Traktor Kontrol X1.csv), so the X1 shares the action map, routing and
//! lamp feedback of the MIDI controllers. Protocol notes and driver setup for each system:
//! docs/studies/TRAKTOR-KONTROL-X1.md.
use anyhow::{ensure, Context, Result};
use nusb::transfer::{Buffer, Bulk, In, Out};
use nusb::{DeviceInfo, Endpoint, Interface, MaybeFuture};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::{direct_reader, ports, Device, Hub, MappingSource, MidiMap, Val, X1Button};

const INPUT_ID: &str = "recordbox:traktor-kontrol-x1-usb";
const NAME: &str = "Traktor Kontrol X1";
// Private addresses for the direct reader. The public MIDI profile is unchanged.
const CSV: &[u8] = concat!(
    include_str!("profiles/Traktor Kontrol X1.csv"),
    "\nActivePartVocal,X1 vocal,Button,,B41D,B421,,,,B41D,B421,,,Fast;,\n",
    "ActivePartInst,X1 instruments,Button,,B41E,B422,,,,B41E,B422,,,Fast;,\n",
    "ActivePartDrums,X1 drums,Button,,B41F,B423,,,,B41F,B423,,,Fast;,\n",
    "ActivePartBass,X1 bass,Button,,B420,B424,,,,B420,B424,,,Fast;,\n",
)
.as_bytes();
const VENDOR: u16 = 0x17cc;
const PRODUCT: u16 = 0x2305;
const INTERFACE: u8 = 0;
const EP_COMMAND: u8 = 0x01;
const EP_REPLY: u8 = 0x81;
const EP_REPORT: u8 = 0x84;
/// Byte 0 flags the sections a report carries. Bytes 1 to 5 hold the buttons, 6 and 7 the
/// encoders and 8 to 23 the knobs.
const REPORT_SIZE: usize = 24;
const DIGITAL: u8 = 0x03;
const ANALOG: u8 = 0x04;
/// Report buttons and encoders as they change and the knobs every 10 ms, as Linux's caiaq
/// driver asks for.
const AUTO_MSG: [u8; 4] = [0x0b, 1, 10, 5];
const DIMM_LEDS: u8 = 0x0c;
const LAMPS: usize = 31;
const DIM: u8 = 0x05;
const BRIGHT: u8 = 0x7f;
const LAMP_INTERVAL: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_millis(100);
static REQUESTED: AtomicBool = AtomicBool::new(false);

// Four stock layers and a private stem layer for configured SHIFT buttons.
const NORMAL: u8 = 0xb0;
const SHIFTED: u8 = 0xb1;
const HOT_CUE: u8 = 0xb2;
const HOT_CUE_SHIFTED: u8 = 0xb3;
const STEM: u8 = 0xb4;
type Layout = [[X1Button; 4]; 2];

// A button's code is its place in the report: 1 + 8 * (byte - 1) + bit.
const A_PLAY: u8 = 0x01;
const A_CUE: u8 = 0x02;
const A_BEAT_LEFT: u8 = 0x03;
const A_OUT: u8 = 0x04;
const A_FX2: u8 = 0x09;
const A_FX1: u8 = 0x0a;
const B_IN: u8 = 0x0d;
const B_BEAT_RIGHT: u8 = 0x0e;
const B_CUP: u8 = 0x0f;
const B_SYNC: u8 = 0x10;
const B_PLAY: u8 = 0x11;
const B_CUE: u8 = 0x12;
const B_BEAT_LEFT: u8 = 0x13;
const B_OUT: u8 = 0x14;
const A_IN: u8 = 0x15;
const A_BEAT_RIGHT: u8 = 0x16;
const A_CUP: u8 = 0x17;
const A_SYNC: u8 = 0x18;
const FX1_ON: u8 = 0x1d;
const FX1_1: u8 = 0x1e;
const FX1_2: u8 = 0x1f;
const FX1_3: u8 = 0x20;
const FX2_ON: u8 = 0x21;
const FX2_1: u8 = 0x22;
const FX2_2: u8 = 0x23;
const FX2_3: u8 = 0x24;
const SHIFT: u8 = 0x25;
const B_FX2: u8 = 0x26;
const B_FX1: u8 = 0x27;
const HOTCUE: u8 = 0x28;
/// The buttons of report bytes 1 to 5.
const BUTTON_BITS: [u8; 5] = [0x0f, 0xf3, 0xff, 0xff, 0xff];
const BROWSE_A: u8 = 0x30;
const BROWSE_B: u8 = 0x31;
/// (Report byte, nibble shift, code) of the encoders: browse A and B, then loop A and B.
const ENCODERS: [(usize, u32, u8); 4] = [
    (6, 0, BROWSE_A),
    (6, 4, BROWSE_B),
    (7, 0, 0x32),
    (7, 4, 0x33),
];
/// Knob i of the report is code 0x40 + i.
const KNOB: u8 = 0x40;
/// In HOTCUE mode these are hot cues 1 to 8 of deck A, then of deck B.
const TRANSPORT: [u8; 16] = [
    A_IN,
    A_BEAT_LEFT,
    A_CUE,
    A_PLAY,
    A_OUT,
    A_BEAT_RIGHT,
    A_CUP,
    A_SYNC,
    B_IN,
    B_BEAT_LEFT,
    B_CUE,
    B_PLAY,
    B_OUT,
    B_BEAT_RIGHT,
    B_CUP,
    B_SYNC,
];
const SHIFT_LAMP: usize = 28;
const HOTCUE_LAMP: usize = 30;

/// Both input and lamp feedback use this mapping. Each deck has four
/// consecutive physical switches and four private, source-specific addresses.
fn shifted_fx(layout: &Layout, cc: u8) -> Option<[u8; 2]> {
    let index = usize::from(cc - FX1_ON);
    let side = index / 4;
    let offset = match layout[side][index % 4] {
        X1Button::Fx => return Some([SHIFTED, cc]),
        X1Button::Off => return None,
        X1Button::Vocal => 0,
        X1Button::Inst => 1,
        X1Button::Drums => 2,
        X1Button::Bass => 3,
    };
    Some([STEM, [FX1_ON, FX2_ON][side] + offset])
}

pub(crate) fn request() {
    REQUESTED.store(true, Relaxed);
}

pub(crate) fn requested() -> bool {
    REQUESTED.load(Relaxed)
}

pub(super) fn is_device(device: &Device) -> bool {
    device.input_id == INPUT_ID
}

/// Only reinterpret direct USB wheel turns. Both rows already deliver signed,
/// unaccelerated steps. Resolve the deck before queuing any UI mirror.
pub(super) fn wheel_event(
    hub: &Hub,
    dev: &Device,
    [layer, cc, _]: [u8; 3],
    mut ev: super::Event,
) -> Option<super::Event> {
    use super::X1Browse::*;
    if !matches!(cc, BROWSE_A | BROWSE_B)
        || !matches!(layer, NORMAL | SHIFTED)
        || !matches!(ev.val, Val::Rel(_))
        || !is_device(dev)
    {
        return Some(ev);
    }
    let mode =
        [Selected, Side, ShiftSelected, ShiftSide, Beat][hub.x1_browse.load(Relaxed) as usize];
    if mode == Beat {
        return Some(ev);
    }
    if (layer == NORMAL) == matches!(mode, Selected | Side) {
        let target = if matches!(mode, Selected | ShiftSelected) {
            0
        } else {
            cc - BROWSE_A + 1
        };
        ev.deck = hub.deck_ix(target)? as u8 + 1;
        ev.tag = super::registry().tag("ChannelFader");
        ev.fast = true;
    } else {
        ev.tag = super::registry().tag("Browse");
        ev.fast = false;
        ev.deck = 0;
    }
    Some(ev)
}

/// The lamp of a button in the DIMM_LEDS frame.
fn lamp(cc: u8) -> Option<usize> {
    Some(match cc {
        FX2_3 => 0,
        FX2_2 => 1,
        FX2_1 => 2,
        FX2_ON => 3,
        FX1_3 => 4,
        FX1_2 => 5,
        FX1_1 => 6,
        FX1_ON => 7,
        B_SYNC => 8,
        B_PLAY => 9,
        B_CUP => 10,
        B_CUE => 11,
        B_BEAT_RIGHT => 12,
        B_BEAT_LEFT => 13,
        B_OUT => 14,
        B_IN => 15,
        A_OUT => 16,
        A_IN => 17,
        A_BEAT_RIGHT => 18,
        A_BEAT_LEFT => 19,
        A_CUP => 20,
        A_CUE => 21,
        A_SYNC => 22,
        A_PLAY => 23,
        A_FX1 => 24,
        A_FX2 => 25,
        B_FX1 => 26,
        B_FX2 => 27,
        SHIFT => SHIFT_LAMP,
        HOTCUE => HOTCUE_LAMP,
        _ => return None,
    })
}

/// Report byte and bit mask of a button.
fn position(cc: u8) -> (usize, u8) {
    let index = cc - 1;
    (1 + usize::from(index / 8), 1 << (index % 8))
}

fn pressed(report: &[u8; 8], cc: u8) -> bool {
    let (byte, mask) = position(cc);
    report[byte] & mask != 0
}

fn bit(cc: u8) -> u64 {
    1u64.checked_shl(u32::from(cc)).unwrap_or(0)
}

/// A relative step as the map's Rotary rows read it: 1 to 7 up, 127 to 121 down.
fn rotary(steps: i8) -> u8 {
    (steps as u8) & 0x7f
}

/// The codes of the built-in map's SHIFT layers.
#[derive(Clone, Copy, Default)]
struct Layers {
    shifted: u64,
    hot_cue_shifted: u64,
}

impl Layers {
    fn of(map: &MidiMap) -> Self {
        let mut layers = Self::default();
        for input in map.live_inputs() {
            let [status, cc] = input.e.code.to_be_bytes();
            match status {
                SHIFTED => layers.shifted |= bit(cc),
                HOT_CUE_SHIFTED => layers.hot_cue_shifted |= bit(cc),
                _ => {}
            }
        }
        layers
    }
}

/// Turns reports into the packets of the built-in map.
struct Decoder {
    layers: Layers,
    /// Report bytes 0 to 7 of the last report that carried them.
    digital: Option<[u8; 8]>,
    /// The knob positions last sent.
    knobs: Option<[u16; 8]>,
    shift: bool,
    hot_cue: bool,
    layout: Layout,
    /// Keep both bytes so an assignment change while held cannot redirect a release.
    held: [Option<[u8; 2]>; 64],
}

impl Decoder {
    fn new(map: &MidiMap) -> Self {
        Self {
            layers: Layers::of(map),
            digital: None,
            knobs: None,
            shift: false,
            hot_cue: false,
            layout: Layout::default(),
            held: [None; 64],
        }
    }

    fn update(&mut self, bytes: &[u8], mut emit: impl FnMut([u8; 3])) {
        self.decode(bytes, |packet, _| emit(packet));
    }

    fn decode(&mut self, bytes: &[u8], mut emit: impl FnMut([u8; 3], Option<Val>)) {
        let Some(report) = bytes.get(..REPORT_SIZE) else {
            return;
        };
        // A report that flags no section carries both.
        let flags = match report[0] & (DIGITAL | ANALOG) {
            0 => DIGITAL | ANALOG,
            flags => flags,
        };
        if flags & DIGITAL != 0 {
            let mut now = [0; 8];
            now.copy_from_slice(&report[..8]);
            // The first report is a baseline: a button held or a knob turned while the X1
            // connects does not act on its own.
            match self.digital.replace(now) {
                Some(before) => {
                    let mut digital = |packet| emit(packet, None);
                    self.buttons(&before, &now, &mut digital);
                    self.encoders(&before, &now, &mut digital);
                }
                None => self.shift = pressed(&now, SHIFT),
            }
        }
        if flags & ANALOG != 0 {
            let mut raw = [0u16; 8];
            for (i, value) in raw.iter_mut().enumerate() {
                *value = u16::from_be_bytes([report[8 + 2 * i], report[9 + 2 * i]]) & 0x0fff;
            }
            let first = self.knobs.is_none();
            let sent = self.knobs.get_or_insert(raw);
            if first {
                return;
            }
            for (i, (&now, last)) in raw.iter().zip(sent.iter_mut()).enumerate() {
                let value = (now >> 5) as u8;
                // Keep the noise gate, but don't strand a filter just above
                // centre or off an endpoint within the same seven-bit bin.
                let landmark = matches!(now, 0 | 2048 | 4095);
                if now == *last
                    || (!landmark && (value == (*last >> 5) as u8 || now.abs_diff(*last) < 16))
                {
                    continue;
                }
                *last = now;
                // Preserve the actual sample once it passes the noise gate.
                // The seven-bit packet is still used for lookup and the probe.
                let position = Val::Abs {
                    v: i32::from(now),
                    lo: 0,
                    mid: 2048,
                    hi: 4095,
                };
                emit([NORMAL, KNOB + i as u8, value], Some(position));
            }
        }
    }

    fn buttons(&mut self, before: &[u8; 8], now: &[u8; 8], emit: &mut impl FnMut([u8; 3])) {
        self.shift = pressed(now, SHIFT);
        for (offset, &valid) in BUTTON_BITS.iter().enumerate() {
            let byte = 1 + offset;
            let changed = (before[byte] ^ now[byte]) & valid;
            for bit in 0..8u8 {
                let mask = 1u8 << bit;
                if changed & mask == 0 {
                    continue;
                }
                let cc = 1 + 8 * offset as u8 + bit;
                let down = now[byte] & mask != 0;
                match cc {
                    SHIFT => {}
                    HOTCUE => {
                        if down {
                            self.hot_cue = !self.hot_cue;
                        }
                    }
                    _ if down => {
                        let target = if self.shift && (FX1_ON..=FX2_3).contains(&cc) {
                            shifted_fx(&self.layout, cc)
                        } else {
                            Some([self.status(cc), cc])
                        };
                        self.held[usize::from(cc)] = target;
                        if let Some([status, code]) = target {
                            emit([status, code, 127]);
                        }
                    }
                    _ => {
                        if let Some([status, code]) = self.held[usize::from(cc)].take() {
                            emit([status, code, 0]);
                        }
                    }
                }
            }
        }
    }

    /// The layer a button press goes to.
    fn status(&self, cc: u8) -> u8 {
        if self.hot_cue && TRANSPORT.contains(&cc) {
            if self.shift && self.layers.hot_cue_shifted & bit(cc) != 0 {
                HOT_CUE_SHIFTED
            } else {
                HOT_CUE
            }
        } else if self.shift && self.layers.shifted & bit(cc) != 0 {
            SHIFTED
        } else {
            NORMAL
        }
    }

    /// Each encoder is a 4-bit counter. Eight steps could be either way and are skipped.
    fn encoders(&self, before: &[u8; 8], now: &[u8; 8], emit: &mut impl FnMut([u8; 3])) {
        for (byte, nibble, cc) in ENCODERS {
            let step = (now[byte] >> nibble).wrapping_sub(before[byte] >> nibble) & 0x0f;
            let steps = match step {
                0 | 8 => continue,
                1..=7 => step as i8,
                _ => step as i8 - 16,
            };
            let status = if self.shift && self.layers.shifted & bit(cc) != 0 {
                SHIFTED
            } else {
                NORMAL
            };
            emit([status, cc, rotary(steps)]);
        }
    }
}

/// The 31 lamp levels of the DIMM_LEDS frame.
struct Lamps {
    normal: [u8; LAMPS],
    /// Cached even when SHIFT is up so a new assignment lights immediately.
    stems: [u8; 8],
    layout: Layout,
    /// The transport lamps in HOTCUE mode.
    hot_cue: [u8; LAMPS],
    shift: bool,
    hot_cue_mode: bool,
    changed: bool,
}

impl Default for Lamps {
    fn default() -> Self {
        Self {
            normal: [DIM; LAMPS],
            stems: [DIM; 8],
            layout: Layout::default(),
            hot_cue: [DIM; LAMPS],
            shift: false,
            hot_cue_mode: false,
            changed: true,
        }
    }
}

impl Lamps {
    /// One output packet of the built-in map.
    fn apply(&mut self, [status, cc, value]: [u8; 3]) {
        let level = if value == 0 { DIM } else { BRIGHT };
        if status == STEM && (FX1_ON..=FX2_3).contains(&cc) {
            let saved = &mut self.stems[usize::from(cc - FX1_ON)];
            if *saved != level {
                *saved = level;
                self.changed |= self.shift
                    && (FX1_ON..=FX2_3)
                        .any(|button| shifted_fx(&self.layout, button) == Some([STEM, cc]));
            }
            return;
        }
        let layer = match status {
            NORMAL => &mut self.normal,
            HOT_CUE => &mut self.hot_cue,
            _ => return,
        };
        let Some(index) = lamp(cc) else { return };
        if layer[index] != level {
            layer[index] = level;
            self.changed = true;
        }
    }

    fn set_modes(&mut self, shift: bool, hot_cue: bool, layout: Layout) {
        if (shift, hot_cue) != (self.shift, self.hot_cue_mode) || (shift && self.layout != layout) {
            self.shift = shift;
            self.hot_cue_mode = hot_cue;
            self.layout = layout;
            self.changed = true;
        }
    }

    fn frame(&self) -> [u8; 1 + LAMPS] {
        let mut frame = [0; 1 + LAMPS];
        frame[0] = DIMM_LEDS;
        frame[1..].copy_from_slice(&self.normal);
        if self.shift {
            for button in FX1_ON..=FX2_3 {
                let Some(index) = lamp(button) else { continue };
                match shifted_fx(&self.layout, button) {
                    Some([STEM, cc]) => frame[1 + index] = self.stems[usize::from(cc - FX1_ON)],
                    None => frame[1 + index] = DIM,
                    _ => {} // Factory FX lamp.
                }
            }
        }
        if self.hot_cue_mode {
            for index in TRANSPORT.into_iter().filter_map(lamp) {
                frame[1 + index] = self.hot_cue[index];
            }
        }
        frame[1 + SHIFT_LAMP] = if self.shift { BRIGHT } else { DIM };
        frame[1 + HOTCUE_LAMP] = if self.hot_cue_mode { BRIGHT } else { DIM };
        frame
    }

    /// The frame to send, when a lamp changed since the last one.
    fn take_frame(&mut self) -> Option<[u8; 1 + LAMPS]> {
        std::mem::take(&mut self.changed).then(|| self.frame())
    }
}

/// Keep only the latest lamp state while a write is pending or at the hardware report cadence.
#[derive(Default)]
struct LampCadence {
    next: Option<Instant>,
}

impl LampCadence {
    fn take(&mut self, lamps: &mut Lamps, now: Instant, pending: bool) -> Option<[u8; 1 + LAMPS]> {
        if pending || self.next.is_some_and(|next| now < next) {
            return None;
        }
        let frame = lamps.take_frame()?;
        self.next = Some(now + LAMP_INTERVAL);
        Some(frame)
    }
}

/// The claimed interface and its three bulk endpoints.
struct Usb {
    alt: u8,
    commands: Endpoint<Bulk, Out>,
    replies: Option<Endpoint<Bulk, In>>,
    reports: Endpoint<Bulk, In>,
    _interface: Interface,
}

impl Usb {
    fn open() -> Result<Self> {
        let info = nusb::list_devices()
            .wait()
            .context("Could not list the USB devices")?
            .find(|info| info.vendor_id() == VENDOR && info.product_id() == PRODUCT)
            .context("No Traktor Kontrol X1 (17cc:2305) found")?;
        let device = info.open().wait().with_context(|| hint(&info))?;
        // Windows configures the device itself. Elsewhere an unconfigured X1 gets its only one.
        #[cfg(not(windows))]
        if device
            .active_configuration()
            .map(|config| config.configuration_value())
            .ok()
            != Some(1)
        {
            device
                .set_configuration(1)
                .wait()
                .context("Could not configure the X1")?;
        }
        let interface = device
            .detach_and_claim_interface(INTERFACE)
            .wait()
            .with_context(|| hint(&info))?;
        // Keep the current alternate setting when it has the report and command endpoints.
        let current = interface.get_alt_setting();
        let alts: Vec<u8> = interface
            .descriptors()
            .filter(|alt| {
                let addresses: Vec<u8> =
                    alt.endpoints().map(|endpoint| endpoint.address()).collect();
                addresses.contains(&EP_REPORT) && addresses.contains(&EP_COMMAND)
            })
            .map(|alt| alt.alternate_setting())
            .collect();
        let alt = if alts.contains(&current) {
            current
        } else {
            *alts
                .first()
                .context("The X1 interface has no report endpoint")?
        };
        if alt != current {
            interface
                .set_alt_setting(alt)
                .wait()
                .context("Could not select the X1 report interface")?;
        }
        let commands = interface
            .endpoint::<Bulk, Out>(EP_COMMAND)
            .context("Could not open the X1 command endpoint")?;
        let mut replies = interface.endpoint::<Bulk, In>(EP_REPLY).ok();
        let mut reports = interface
            .endpoint::<Bulk, In>(EP_REPORT)
            .context("Could not open the X1 report endpoint")?;
        // An IN transfer asks for whole packets. Two stay queued so no report waits for the host.
        let packet = reports.max_packet_size().max(1);
        for _ in 0..2 {
            reports.submit(Buffer::new(REPORT_SIZE.div_ceil(packet) * packet));
        }
        if let Some(replies) = replies.as_mut() {
            let size = replies.max_packet_size().max(1);
            replies.submit(Buffer::new(size));
        }
        Ok(Self {
            alt,
            commands,
            replies,
            reports,
            _interface: interface,
        })
    }

    /// The next report, or None when the X1 sent nothing within the timeout: it reports only
    /// what moves.
    fn next_report(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let Some(mut completion) = self.reports.wait_next_complete(timeout) else {
            return Ok(None);
        };
        completion
            .status
            .context("The X1 stopped sending reports")?;
        let report = completion.buffer.to_vec();
        completion.buffer.clear();
        self.reports.submit(completion.buffer);
        Ok(Some(report))
    }

    fn command(&mut self, bytes: &[u8]) -> Result<()> {
        let completion = self
            .commands
            .transfer_blocking(Buffer::from(bytes.to_vec()), TIMEOUT);
        completion.status.context("The X1 did not take a command")?;
        self.drain_replies();
        Ok(())
    }

    /// Poll the sole lamp write without making input wait for OUT. Initialization and
    /// teardown may still use blocking commands outside the report loop.
    fn poll_lamp_write(&mut self) -> Result<()> {
        if self.commands.pending() != 0 {
            if let Some(completion) = self.commands.wait_next_complete(Duration::ZERO) {
                completion
                    .status
                    .context("The X1 did not take a lamp frame")?;
            }
        }
        Ok(())
    }

    /// The X1 answers commands on endpoint 0x81 and waits for the answer to be read. Collect
    /// what arrived and keep one read queued.
    fn drain_replies(&mut self) {
        let Some(replies) = self.replies.as_mut() else {
            return;
        };
        for _ in 0..8 {
            if replies.pending() == 0 {
                return;
            }
            match replies.wait_next_complete(Duration::ZERO) {
                Some(mut completion) if completion.status.is_ok() => {
                    completion.buffer.clear();
                    replies.submit(completion.buffer);
                }
                _ => return,
            }
        }
    }
}

#[cfg(any(windows, test))]
fn windows_open_hint(driver: Option<&str>) -> String {
    let driver = driver.unwrap_or("none");
    let next = if driver.eq_ignore_ascii_case("winusb") {
        "WinUSB is already bound. Close other controller applications, reconnect the X1, and try again."
    } else {
        "Select the installed compatible X1 WinUSB driver in Device Manager. Use the initial Zadig setup if that package is missing."
    };
    format!("Could not open the Traktor Kontrol X1 (driver: {driver}). {next} See docs/studies/TRAKTOR-KONTROL-X1.md")
}

/// What to do when the X1 is there but cannot be opened.
fn hint(info: &DeviceInfo) -> String {
    #[cfg(windows)]
    {
        windows_open_hint(info.driver())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = info;
        "Could not open the Traktor Kontrol X1. Quit Traktor and Controller Editor, stop Native Instruments' hardware agent, then reconnect the X1. See docs/studies/TRAKTOR-KONTROL-X1.md".to_string()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = info;
        "Could not open the Traktor Kontrol X1. Install the udev rule for 17cc:2305 from docs/studies/TRAKTOR-KONTROL-X1.md, then reconnect the X1".to_string()
    }
}

/// --x1-usb-probe: light each lamp in turn, then print the reports for up to ten seconds.
pub(crate) fn probe() -> Result<()> {
    let mut usb = Usb::open()?;
    println!(
        "Traktor Kontrol X1 · USB 17cc:2305 · alternate setting {} · report packets of {} bytes",
        usb.alt,
        usb.reports.max_packet_size()
    );
    usb.command(&AUTO_MSG)?;
    println!("Each lamp lights for 0.4 s. Note which button lights for each number.");
    for index in 0..LAMPS {
        let mut frame = [DIM; 1 + LAMPS];
        frame[0] = DIMM_LEDS;
        frame[1 + index] = BRIGHT;
        usb.command(&frame)?;
        println!("Lamp {index}");
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            usb.drain_replies();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let mut dim = [DIM; 1 + LAMPS];
    dim[0] = DIMM_LEDS;
    usb.command(&dim)?;
    let map = MidiMap::load(NAME, Some(CSV), None)
        .map_err(|_| anyhow::anyhow!("Could not load the built-in X1 mapping"))?;
    let mut decoder = Decoder::new(&map);
    println!("Move one control at a time: up to 10 seconds or 256 changed reports.");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last: Option<Vec<u8>> = None;
    let mut count = 0;
    while Instant::now() < deadline && count < 256 {
        let Some(report) = usb.next_report(Duration::from_millis(100))? else {
            continue;
        };
        if last.as_deref() == Some(&report[..]) {
            continue;
        }
        println!("Report {report:02x?}");
        decoder.update(&report, |[status, cc, value]| {
            println!("  {status:02X} {cc:02X} {value:02X}")
        });
        last = Some(report);
        count += 1;
    }
    println!("{count} changed reports");
    ensure!(
        count > 0,
        "No reports received. Move a control during the probe"
    );
    Ok(())
}

pub(super) fn start(hub: &Arc<Hub>) {
    direct_reader::start(hub, &hub.x1, "x1-usb", "X1 USB", Usb::open, run);
}

pub(super) fn mapped_device() -> Result<Arc<Device>> {
    let map = MidiMap::load(NAME, Some(CSV), None)
        .map_err(|_| anyhow::anyhow!("Could not load the built-in X1 mapping"))?;
    Ok(Device::mapped(
        NAME,
        INPUT_ID.into(),
        map,
        false,
        Some(MappingSource::default()),
    ))
}

fn run_lamp_output(device: &Device, lamps: &Mutex<Lamps>) {
    device.run_output_with_pacing(
        |packet| {
            lamps.lock().apply(*packet);
            Ok(())
        },
        |_| {},
    );
}

fn run(hub: &Weak<Hub>, mut usb: Usb, session: &direct_reader::Session<'_>) -> Result<()> {
    usb.command(&AUTO_MSG)?;
    if !session.active() {
        return Ok(());
    }
    let device = mapped_device()?;
    let mut decoder = Decoder::new(&device.map.lock());
    // The hub drives the lamps as it drives a MIDI controller's: its output worker hands each
    // packet to the frame this loop sends.
    let lamps = Arc::new(Mutex::new(Lamps::default()));
    device.seed_output(ports::Endpoint {
        name: NAME.into(),
        id: INPUT_ID.into(),
    });
    let worker = {
        let device = device.clone();
        let lamps = lamps.clone();
        std::thread::Builder::new()
            .name("x1-usb lamps".into())
            .spawn(move || {
                crate::live_env::raise_control_priority();
                // These are in-memory updates; the USB loop sends the latest changed
                // frame. Wire-MIDI pacing here would delay lamps within that frame.
                device.guard_feedback(|| run_lamp_output(&device, &lamps), std::thread::sleep);
                device.output_closed();
            })
    };
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            device.output_closed();
            return Err(anyhow::Error::new(error).context("Could not start the X1 lamp worker"));
        }
    };
    let registration = direct_reader::Registration::new(hub, &device, "X1 USB");
    eprintln!("X1 USB: connected · alternate setting {}", usb.alt);
    let mut lamp_cadence = LampCadence::default();
    let result = loop {
        let report = match usb.next_report(Duration::from_millis(10)) {
            Ok(report) => report,
            Err(error) => break Err(error),
        };
        let Some(hub) = hub.upgrade() else {
            break Ok(());
        };
        if !session.active() {
            break Ok(());
        }
        // One snapshot for the entire report and its feedback, even on idle polls.
        decoder.layout = hub.x1_layout();
        if let Some(report) = report {
            let t_ms = hub.born.elapsed().as_secs_f64() * 1000.0;
            let mode_epoch = hub.mode_epoch.load(Relaxed);
            let input_epoch = device.input_epoch.load(Relaxed);
            decoder.decode(&report, |packet, position| {
                hub.contained(&device, || {
                    hub.mapped_message(&device, packet, t_ms, mode_epoch, input_epoch, position)
                });
            });
        }
        drop(hub);
        if let Err(error) = usb.poll_lamp_write() {
            break Err(error);
        }
        let frame = {
            let mut lamps = lamps.lock();
            lamps.set_modes(decoder.shift, decoder.hot_cue, decoder.layout);
            lamp_cadence.take(&mut lamps, Instant::now(), usb.commands.pending() != 0)
        };
        if let Some(frame) = frame {
            usb.commands.submit(Buffer::from(frame.to_vec()));
        }
        usb.drain_replies();
    };
    device.alive.store(false, Relaxed);
    {
        let _out = device.out.lock();
        device.out_cv.notify_all();
    }
    let _ = worker.join();
    drop(registration);
    // Lamps off, if the X1 is still there.
    let mut dark = [0; 1 + LAMPS];
    dark[0] = DIMM_LEDS;
    // Never queue darkness behind an outstanding write that could complete out of order.
    if usb.commands.pending() != 0 {
        let _ = usb.commands.wait_next_complete(TIMEOUT);
    }
    if usb.commands.pending() == 0 {
        let _ = usb.command(&dark);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::X1Button::{Bass, Drums, Fx, Inst, Off, Vocal};
    use super::*;
    use crate::midi::{registry, Act};
    use crate::midi_csv::{self, CsvFile};

    const MUTES: Layout = [[Vocal, Inst, Drums, Bass]; 2];

    #[test]
    fn windows_hint_distinguishes_winusb_from_a_driver_switch() {
        let bound = windows_open_hint(Some("WinUSB"));
        assert!(bound.contains("already bound"));
        assert!(!bound.contains("Zadig"));
        let alternate = windows_open_hint(Some("Native Instruments"));
        assert!(alternate.contains("Native Instruments"));
        assert!(alternate.contains("Device Manager"));
        assert!(windows_open_hint(None).contains("driver: none"));
    }

    fn map() -> MidiMap {
        MidiMap::load(NAME, Some(CSV), None).unwrap()
    }

    /// One X1 report, sent to a decoder after each change.
    struct Panel {
        decoder: Decoder,
        report: [u8; REPORT_SIZE],
    }

    impl Panel {
        fn new(map: &MidiMap) -> Self {
            let mut panel = Panel {
                decoder: Decoder::new(map),
                report: [0; REPORT_SIZE],
            };
            panel.report[0] = DIGITAL | ANALOG;
            assert!(
                panel.send().is_empty(),
                "the first report is only a baseline"
            );
            panel
        }

        fn send(&mut self) -> Vec<[u8; 3]> {
            let mut packets = Vec::new();
            self.decoder
                .update(&self.report, |packet| packets.push(packet));
            packets
        }

        fn hold(&mut self, cc: u8, down: bool) -> Vec<[u8; 3]> {
            let (byte, mask) = position(cc);
            if down {
                self.report[byte] |= mask;
            } else {
                self.report[byte] &= !mask;
            }
            self.send()
        }

        fn tap(&mut self, cc: u8) -> Vec<[u8; 3]> {
            let mut packets = self.hold(cc, true);
            packets.extend(self.hold(cc, false));
            packets
        }

        fn knob(&mut self, index: usize, raw: u16) -> Vec<[u8; 3]> {
            self.report[8 + 2 * index..10 + 2 * index].copy_from_slice(&raw.to_be_bytes());
            self.send()
        }
    }

    #[test]
    fn the_built_in_map_loads_whole_with_known_actions() {
        assert!(matches!(CsvFile::parse(CSV), Ok(file) if file.device == NAME));
        let map = map();
        assert_eq!(map.rejected, 0, "a code is claimed twice");
        let registry = crate::midi::registry();
        for name in map
            .live_inputs()
            .map(|input| &input.e.name)
            .chain(map.outputs.iter().map(|output| &output.name))
        {
            assert!(registry.by_name(name).is_some(), "unknown action {name}");
        }
    }

    #[test]
    fn the_fixed_map_cannot_be_learned_saved_or_overridden() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, _events) = Hub::new(Default::default(), dir.path().join("maps"), true);
        let dev = mapped_device().unwrap();
        hub.devices.lock().push(dev.clone());
        assert!(dev.uses_direct_hid());
        assert!(
            dev.mapping_summary().starts_with("direct USB input"),
            "{}",
            dev.mapping_summary()
        );
        hub.set_learning(&dev, true);
        assert!(!dev.learning.load(Relaxed));
        hub.edit_mapping(&dev, |_| panic!("changed the fixed direct USB map"));
        hub.set_profile_trial(&dev, true);
        assert!(!dev.profile_trial_active());
        assert!(hub.save_map(&dev).is_err());
        let empty = midi_csv::empty_user_file(&dev.name);
        assert!(hub.write_override(&dev.name, empty.as_bytes()).is_err());
        assert!(!hub.user_file(&dev.name).exists());
    }

    #[test]
    fn reports_act_only_on_what_changed_after_the_first() {
        let map = map();
        let mut decoder = Decoder::new(&map);
        let mut report = [0u8; REPORT_SIZE];
        report[0] = DIGITAL | ANALOG;
        report[1] = 0x01; // A PLAY held while the X1 connects
        report[6] = 0x35;
        report[10] = 0x0f; // knob 1 at its end
        report[11] = 0xff;
        decoder.update(&report, |packet| panic!("the baseline sent {packet:02x?}"));
        report[1] = 0;
        decoder.update(&report, |packet| {
            panic!("a release without its press sent {packet:02x?}")
        });
        report[1] = 0x01;
        decoder.update(&report[..REPORT_SIZE - 1], |packet| {
            panic!("a short report sent {packet:02x?}")
        });
        // Each report says which sections it carries; one that says none carries both.
        report[0] = DIGITAL;
        report[10] = 0;
        report[11] = 0;
        let mut packets = Vec::new();
        decoder.update(&report, |packet| packets.push(packet));
        assert_eq!(packets, [[NORMAL, A_PLAY, 127]]);
        report[0] = ANALOG;
        report[1] = 0;
        packets.clear();
        decoder.update(&report, |packet| packets.push(packet));
        assert_eq!(packets, [[NORMAL, KNOB + 1, 0]]);
        report[0] = 0;
        packets.clear();
        decoder.update(&report, |packet| packets.push(packet));
        assert_eq!(packets, [[NORMAL, A_PLAY, 0]]);
    }

    #[test]
    fn shift_moves_only_buttons_with_a_shift_row_and_releases_follow_their_press() {
        let map = map();
        let mut panel = Panel::new(&map);
        assert_eq!(panel.hold(A_PLAY, true), [[NORMAL, A_PLAY, 127]]);
        assert_eq!(panel.hold(A_PLAY, false), [[NORMAL, A_PLAY, 0]]);
        assert!(panel.hold(SHIFT, true).is_empty());
        assert_eq!(panel.hold(A_CUE, true), [[SHIFTED, A_CUE, 127]]);
        assert_eq!(
            panel.tap(B_PLAY),
            [[NORMAL, B_PLAY, 127], [NORMAL, B_PLAY, 0]]
        );
        assert!(panel.hold(SHIFT, false).is_empty());
        assert_eq!(panel.hold(A_CUE, false), [[SHIFTED, A_CUE, 0]]);
        assert_eq!(panel.tap(A_CUE), [[NORMAL, A_CUE, 127], [NORMAL, A_CUE, 0]]);
    }

    #[test]
    fn shift_fx_routes_fast_stem_buttons_to_both_decks_and_preserves_stock_layers() {
        let device = mapped_device().unwrap();
        let mut map = device.map.lock();
        let mut panel = Panel::new(&map);
        panel.tap(HOTCUE);
        for (deck, on) in [(1, FX1_ON), (2, FX2_ON)] {
            for (slot, source) in [3, 2, 0, 1].into_iter().enumerate() {
                let cc = on + slot as u8;
                panel.decoder.layout = Layout::default();
                panel.hold(SHIFT, true);
                assert_eq!(panel.tap(cc), [[SHIFTED, cc, 127], [SHIFTED, cc, 0]]);
                panel.decoder.layout = MUTES;
                let packets = panel.tap(cc);
                assert_eq!(packets, [[STEM, cc, 127], [STEM, cc, 0]]);
                for packet in packets {
                    let event = map.handle(&packet, 1.0).unwrap();
                    assert_eq!(event.deck, deck);
                    assert!(event.fast, "stem input must reach the worker");
                    assert_eq!(event.val, Val::On(packet[2] != 0, packet[2]));
                    let action = registry().get(event.tag).unwrap();
                    assert_eq!(action.act, Act::StemPart(source));
                    let outputs = map.outputs_at(u16::from_be_bytes([STEM, cc]));
                    assert_eq!(outputs.len(), 1);
                    assert_eq!(outputs[0].deck, deck);
                    assert_eq!(outputs[0].name, action.name);
                    assert_eq!(map.led_message(&outputs[0], packet[2]), packet);
                }
                panel.hold(SHIFT, false);
                assert_eq!(panel.tap(cc), [[NORMAL, cc, 127], [NORMAL, cc, 0]]);
            }
        }
    }

    #[test]
    fn live_shift_edits_keep_releases_on_the_pressed_addresses_and_off_stays_silent() {
        let mut panel = Panel::new(&map());
        panel.decoder.layout = [[Bass, Off, Drums, Fx], [Fx, Vocal, Inst, Off]];
        panel.hold(SHIFT, true);
        assert_eq!(panel.hold(FX1_ON, true), [[STEM, FX1_3, 127]]);
        assert_eq!(panel.hold(FX2_1, true), [[STEM, FX2_ON, 127]]);
        assert!(panel.hold(FX1_1, true).is_empty());
        assert_eq!(panel.hold(FX2_ON, true), [[SHIFTED, FX2_ON, 127]]);
        panel.decoder.layout = MUTES;
        assert!(panel.send().is_empty());
        assert!(panel.hold(SHIFT, false).is_empty());
        assert_eq!(panel.hold(FX1_ON, false), [[STEM, FX1_3, 0]]);
        assert_eq!(panel.hold(FX2_1, false), [[STEM, FX2_ON, 0]]);
        assert!(panel.hold(FX1_1, false).is_empty());
        assert_eq!(panel.hold(FX2_ON, false), [[SHIFTED, FX2_ON, 0]]);
        panel.hold(SHIFT, true);
        assert_eq!(panel.tap(FX1_ON), [[STEM, FX1_ON, 127], [STEM, FX1_ON, 0]]);
    }

    #[test]
    fn hotcue_mode_turns_the_transport_buttons_into_hot_cues() {
        let map = map();
        let mut panel = Panel::new(&map);
        assert!(panel.tap(HOTCUE).is_empty());
        assert!(panel.decoder.hot_cue);
        assert_eq!(panel.hold(A_IN, true), [[HOT_CUE, A_IN, 127]]);
        // Leaving HOTCUE mode while a cue is held: its release still reaches the cue.
        assert!(panel.tap(HOTCUE).is_empty());
        assert!(!panel.decoder.hot_cue);
        assert_eq!(panel.hold(A_IN, false), [[HOT_CUE, A_IN, 0]]);
        assert_eq!(panel.tap(A_IN), [[NORMAL, A_IN, 127], [NORMAL, A_IN, 0]]);
        // SHIFT in HOTCUE mode deletes a cue; the other buttons keep their SHIFT rows.
        assert!(panel.tap(HOTCUE).is_empty());
        assert!(panel.hold(SHIFT, true).is_empty());
        assert_eq!(
            panel.tap(B_IN),
            [[HOT_CUE_SHIFTED, B_IN, 127], [HOT_CUE_SHIFTED, B_IN, 0]]
        );
        assert_eq!(
            panel.tap(FX1_1),
            [[SHIFTED, FX1_1, 127], [SHIFTED, FX1_1, 0]]
        );
    }

    #[test]
    fn encoders_send_signed_steps_and_skip_ambiguous_jumps() {
        let map = map();
        let mut panel = Panel::new(&map);
        panel.report[6] = 0x11;
        assert_eq!(panel.send(), [[NORMAL, 0x30, 1], [NORMAL, 0x31, 1]]);
        panel.report[6] = 0xff;
        assert_eq!(panel.send(), [[NORMAL, 0x30, 126], [NORMAL, 0x31, 126]]);
        panel.report[6] = 0x00;
        assert_eq!(
            panel.send(),
            [[NORMAL, 0x30, 1], [NORMAL, 0x31, 1]],
            "the counters wrap"
        );
        panel.report[7] = 0x08;
        assert!(panel.send().is_empty(), "eight steps could be either way");
        assert!(panel.hold(SHIFT, true).is_empty());
        panel.report[7] = 0x0b;
        assert_eq!(panel.send(), [[SHIFTED, 0x32, 3]]);
        panel.report[7] = 0x1b;
        assert_eq!(panel.send(), [[SHIFTED, 0x33, 1]]);
    }

    #[test]
    fn knob_keeps_native_position_and_can_reach_centre_and_endpoints_without_chatter() {
        let mut decoder = Decoder::new(&map());
        let mut report = [0; REPORT_SIZE];
        report[0] = ANALOG;
        decoder.decode(&report, |_, _| panic!("baseline"));
        let mut positions = Vec::new();
        for raw in [
            100u16, 102, 2049, 2048, 2049, 2047, 2048, 4080, 4095, 4094, 15, 0, 1,
        ] {
            report[8..10].copy_from_slice(&raw.to_be_bytes());
            decoder.decode(&report, |packet, position| {
                assert_eq!(packet, [NORMAL, KNOB, (raw >> 5) as u8]);
                let Some(Val::Abs {
                    v,
                    lo: 0,
                    mid: 2048,
                    hi: 4095,
                }) = position
                else {
                    panic!("missing native position");
                };
                positions.push(v);
            });
        }
        assert_eq!(positions, [100, 2049, 2048, 4080, 4095, 15, 0]);
    }

    #[test]
    fn native_x1_knob_position_reaches_the_mapped_color_fx_action() {
        let (hub, events) = Hub::new(Default::default(), Default::default(), true);
        hub.routing.lock().performance = true;
        let device = mapped_device().unwrap();
        let mut panel = Panel::new(&map());
        panel.report[16..18].copy_from_slice(&100u16.to_be_bytes());
        panel.decoder.decode(&panel.report, |packet, native| {
            hub.mapped_message(&device, packet, 0., 0, 0, native);
        });
        let Ok(crate::midi::UiEvent::Control { tag, val, .. }) = events.try_recv() else {
            panic!("the X1 knob did not reach the mixer");
        };
        assert_eq!(tag, crate::midi::registry().tag("CFXParameterCH1"));
        assert!(matches!(
            val,
            Val::Abs {
                v: 100,
                lo: 0,
                mid: 2048,
                hi: 4095
            }
        ));
    }

    #[test]
    fn native_x1_turns_drive_the_live_delay_and_filter_sweep() {
        let device = mapped_device().unwrap();
        let mut panel = Panel::new(&map());
        crate::midi::x1_fx_tests::check_sweep(true, |hub, index, raw| {
            let start = 8 + 2 * index;
            panel.report[start..start + 2].copy_from_slice(&raw.to_be_bytes());
            panel.decoder.decode(&panel.report, |packet, native| {
                hub.mapped_message(&device, packet, 0.0, 0, 0, native);
            });
        });
    }

    #[test]
    fn knobs_send_seven_bits_without_flicker() {
        let map = map();
        let mut panel = Panel::new(&map);
        assert_eq!(panel.knob(4, 100), [[NORMAL, KNOB + 4, 3]]);
        let mut packets = Vec::new();
        for raw in [127, 128, 127, 129, 112, 111, 0, 4095] {
            packets.extend(panel.knob(4, raw));
        }
        assert_eq!(
            packets,
            [
                [NORMAL, KNOB + 4, 4],
                [NORMAL, KNOB + 4, 3],
                [NORMAL, KNOB + 4, 0],
                [NORMAL, KNOB + 4, 127]
            ]
        );
    }

    #[test]
    fn every_input_row_is_reachable_from_the_panel() {
        let map = map();
        let mut expected: Vec<u16> = map.live_inputs().map(|input| input.e.code).collect();
        let buttons: Vec<u8> = (1..=40u8)
            .filter(|&cc| {
                let (byte, mask) = position(cc);
                BUTTON_BITS[byte - 1] & mask != 0 && cc != SHIFT && cc != HOTCUE
            })
            .collect();
        let mut panel = Panel::new(&map);
        let mut packets = Vec::new();
        for (shift, hot_cue) in [(false, false), (true, false), (false, true), (true, true)] {
            if panel.decoder.hot_cue != hot_cue {
                panel.tap(HOTCUE);
            }
            panel.hold(SHIFT, shift);
            for &cc in &buttons {
                packets.extend(panel.tap(cc));
            }
            for (byte, nibble, _) in ENCODERS {
                let next = (panel.report[byte] >> nibble).wrapping_add(1) & 0x0f;
                panel.report[byte] = (panel.report[byte] & !(0x0f << nibble)) | (next << nibble);
                packets.extend(panel.send());
            }
        }
        panel.decoder.layout = MUTES;
        panel.hold(SHIFT, true);
        for button in FX1_ON..=FX2_3 {
            packets.extend(panel.tap(button));
        }
        panel.hold(SHIFT, false);
        for index in 0..8 {
            packets.extend(panel.knob(index, 4095));
        }
        let mut received: Vec<u16> = packets
            .iter()
            .filter(|packet| packet[2] != 0)
            .map(|&[status, cc, _]| u16::from_be_bytes([status, cc]))
            .collect();
        received.sort_unstable();
        received.dedup();
        expected.sort_unstable();
        assert_eq!(received, expected);
    }

    #[test]
    fn packets_reach_their_action_and_deck() {
        let mut map = map();
        let mut panel = Panel::new(&map);
        let mut route = |packets: Vec<[u8; 3]>| -> Vec<(String, u8)> {
            packets
                .iter()
                .filter(|packet| packet[2] != 0)
                .filter_map(|packet| {
                    let event = map.handle(packet, 1.0)?;
                    let row = map.inputs[event.entry].as_ref()?;
                    Some((row.e.name.clone(), event.deck))
                })
                .collect()
        };
        assert_eq!(route(panel.tap(A_PLAY)), [("PlayPause".to_string(), 1)]);
        assert_eq!(route(panel.tap(B_CUE)), [("Cue".to_string(), 2)]);
        panel.hold(SHIFT, true);
        assert_eq!(route(panel.tap(B_SYNC)), [("TempoReset".to_string(), 2)]);
        assert_eq!(route(panel.tap(0x1b)), [("ReloopExit".to_string(), 1)]);
        panel.hold(SHIFT, false);
        panel.tap(HOTCUE);
        assert_eq!(route(panel.tap(B_OUT)), [("PAD5_HotCue".to_string(), 2)]);
        assert_eq!(
            route(panel.knob(4, 4095)),
            [("CFXParameterCH1".to_string(), 0)]
        );
    }

    #[test]
    fn shift_feedback_tracks_live_assignments_and_restores_normal_fx_lamps() {
        let mut lamps = Lamps::default();
        let level = |frame: &[u8; 1 + LAMPS], button| frame[1 + lamp(button).unwrap()];
        for cc in [FX1_1, FX1_3, FX2_ON] {
            lamps.apply([NORMAL, cc, 127]);
        }
        lamps.apply([HOT_CUE, A_PLAY, 127]);
        let normal = lamps.take_frame().unwrap();
        lamps.apply([STEM, FX1_3, 127]); // left bass
        lamps.apply([STEM, FX2_ON, 127]); // right vocal
        assert_eq!(lamps.take_frame(), None, "hidden stem lamps stay cached");
        let layout = [[Bass, Off, Drums, Fx], [Fx, Vocal, Inst, Off]];
        lamps.set_modes(true, true, layout);
        let frame = lamps.take_frame().unwrap();
        assert_eq!(level(&frame, FX1_ON), BRIGHT);
        assert_eq!(level(&frame, FX1_1), DIM);
        assert_eq!(level(&frame, FX1_3), BRIGHT);
        assert_eq!(level(&frame, FX2_ON), BRIGHT);
        assert_eq!(level(&frame, FX2_1), BRIGHT);
        assert_eq!(level(&frame, A_PLAY), BRIGHT);
        lamps.apply([STEM, FX2_ON, 0]);
        let frame = lamps.take_frame().unwrap();
        assert_eq!(level(&frame, FX2_1), DIM);
        assert_eq!(level(&frame, FX1_ON), BRIGHT);
        lamps.set_modes(true, true, MUTES);
        let frame = lamps.take_frame().unwrap();
        assert_eq!(level(&frame, FX1_ON), DIM);
        assert_eq!(level(&frame, FX1_3), BRIGHT);
        assert_eq!(level(&frame, FX2_ON), DIM);
        lamps.set_modes(false, false, MUTES);
        assert_eq!(lamps.take_frame(), Some(normal));
    }

    #[test]
    fn lamp_frames_follow_the_output_rows_and_the_modes() {
        let mut lamps = Lamps::default();
        let first = lamps.take_frame().expect("the first frame is sent");
        assert_eq!(first[0], DIMM_LEDS);
        assert!(first[1..].iter().all(|&level| level == DIM));
        assert_eq!(lamps.take_frame(), None);
        lamps.apply([NORMAL, A_PLAY, 127]);
        lamps.apply([HOT_CUE, A_PLAY, 127]);
        lamps.apply([0x90, B_PLAY, 127]);
        lamps.apply([NORMAL, 0x19, 127]);
        let frame = lamps.take_frame().expect("a lamp changed");
        assert_eq!(frame[1 + 23], BRIGHT);
        assert_eq!(frame[1 + 9], DIM);
        lamps.apply([NORMAL, A_PLAY, 127]);
        assert_eq!(lamps.take_frame(), None, "an unchanged lamp sends nothing");
        lamps.apply([NORMAL, A_PLAY, 0]);
        lamps.set_modes(true, true, Layout::default());
        let frame = lamps.take_frame().expect("the modes changed");
        // HOTCUE mode shows the cues on the transport lamps; both mode buttons light.
        assert_eq!(frame[1 + 23], BRIGHT);
        assert_eq!(frame[1 + 22], DIM);
        assert_eq!(frame[1 + SHIFT_LAMP], BRIGHT);
        assert_eq!(frame[1 + HOTCUE_LAMP], BRIGHT);
        lamps.set_modes(false, false, Layout::default());
        let frame = lamps.take_frame().expect("the modes changed");
        assert_eq!(frame[1 + 23], DIM);
        assert_eq!(frame[1 + HOTCUE_LAMP], DIM);
    }

    #[test]
    fn lamp_cadence_coalesces_updates_while_the_endpoint_is_busy() {
        let mut cadence = LampCadence::default();
        let mut lamps = Lamps::default();
        let start = Instant::now();
        assert!(cadence.take(&mut lamps, start, false).is_some());

        lamps.apply([NORMAL, A_PLAY, 127]);
        assert!(cadence
            .take(&mut lamps, start + Duration::from_millis(1), false)
            .is_none());
        assert!(cadence
            .take(&mut lamps, start + LAMP_INTERVAL, true)
            .is_none());
        lamps.apply([NORMAL, A_PLAY, 0]);
        lamps.apply([NORMAL, B_PLAY, 127]);
        let frame = cadence
            .take(&mut lamps, start + LAMP_INTERVAL, false)
            .unwrap();
        assert_eq!(frame[1 + lamp(A_PLAY).unwrap()], DIM);
        assert_eq!(frame[1 + lamp(B_PLAY).unwrap()], BRIGHT);
        assert!(cadence
            .take(&mut lamps, start + LAMP_INTERVAL * 2, false)
            .is_none());
    }

    #[test]
    fn lamp_worker_recovers_after_a_fault_and_stops_retrying_persistent_faults() {
        let device = mapped_device().unwrap();
        device.seed_output(ports::Endpoint {
            name: NAME.into(),
            id: INPUT_ID.into(),
        });
        let mut lamps = Lamps::default();
        {
            let mut out = device.out.lock();
            out.queue = Default::default();
            out.queue.push([NORMAL, A_PLAY, 0], 0);
        }
        let mut calls = 0;
        let mut waits = 0;
        device.guard_feedback(
            || {
                device.run_output_with_pacing(
                    |packet| {
                        calls += 1;
                        if calls == 1 {
                            // Queue a fresh packet while the output lock is released.
                            let mut out = device.out.lock();
                            out.queue = Default::default();
                            out.queue.push([NORMAL, A_PLAY, 127], 0);
                            panic!("injected lamp fault");
                        }
                        lamps.apply(*packet);
                        device.alive.store(false, Relaxed);
                        device.out.lock().clear_on_close.clear();
                        Ok(())
                    },
                    |_| {},
                );
            },
            |_| waits += 1,
        );
        assert_eq!((calls, waits), (2, 1));
        assert_eq!(lamps.frame()[1 + lamp(A_PLAY).unwrap()], BRIGHT);
        device.alive.store(true, Relaxed);
        waits = 0;
        device.guard_feedback(|| panic!("persistent lamp fault"), |_| waits += 1);
        assert_eq!(waits, 7);
        assert!(super::super::FEEDBACK_STOPPED.swap(false, Relaxed));
        device.alive.store(false, Relaxed);
        device.guard_feedback(|| panic!("disconnected"), |_| panic!("retry after unplug"));
    }

    #[test]
    fn lamp_output_drains_through_the_production_frame_sink() {
        let device = mapped_device().unwrap();
        device.seed_output(ports::Endpoint {
            name: NAME.into(),
            id: INPUT_ID.into(),
        });
        let dark = [NORMAL, A_PLAY, 0];
        {
            let mut out = device.out.lock();
            out.queue = Default::default();
            out.queue.push([NORMAL, A_PLAY, 127], 0);
        }
        let lamps = Mutex::new(Lamps::default());
        let worker_device = device.clone();
        std::thread::scope(|scope| {
            let lamps = &lamps;
            scope.spawn(move || run_lamp_output(&worker_device, lamps));
            let start = Instant::now();
            loop {
                if let Some(frame) = lamps.lock().take_frame() {
                    if frame[1 + lamp(A_PLAY).unwrap()] == BRIGHT {
                        break;
                    }
                }
                if start.elapsed() >= Duration::from_secs(3) {
                    device.alive.store(false, Relaxed);
                    let _out = device.out.lock();
                    device.out_cv.notify_all();
                    panic!("lamp worker never processed the queued packet");
                }
                std::thread::yield_now();
            }
            let mut out = device.out.lock();
            out.clear_on_close.clear();
            out.clear_on_close.insert(0, (dark, None));
            device.alive.store(false, Relaxed);
            device.out_cv.notify_all();
        });
        assert_eq!(
            lamps.lock().take_frame().unwrap()[1 + lamp(A_PLAY).unwrap()],
            DIM
        );
    }

    #[test]
    fn every_output_row_has_a_lamp_of_its_own() {
        let map = map();
        assert!(!map.outputs.is_empty());
        for output in &map.outputs {
            let [status, cc] = output.code.to_be_bytes();
            assert!(
                matches!(status, NORMAL | HOT_CUE)
                    || (status == STEM && (FX1_ON..=FX2_3).contains(&cc)),
                "{} {:04X}",
                output.name,
                output.code
            );
            assert!(
                lamp(cc).is_some(),
                "{} {:04X} has no lamp",
                output.name,
                output.code
            );
        }
        let mut seen = [false; LAMPS];
        for index in (0..=u8::MAX).filter_map(lamp) {
            assert!(!seen[index], "lamp {index} twice");
            seen[index] = true;
        }
        assert!(TRANSPORT.iter().all(|&cc| lamp(cc).is_some()));
    }
}
