//! Direct-input pilot for the original USB DJ Console Rmx. The HID report fields
//! are documented in the controller guide. Encode them as the corresponding
//! documented MIDI CCs so both transports use the same Recordbox action map.
//! The explicit lamp probe writes only the ten steady lamp bits already present
//! in the built-in MIDI profile. A normal session drives the same ten lamps from
//! the deck state through a second handle when the interface declares the lamp
//! report (`lamps`, #195).
use anyhow::{bail, ensure, Context, Result};
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use super::{direct_reader, Device, Hub, MappingSource, MidiMap, Val};
use crate::midi_csv::{self, TrialProfile};

mod lamps;
mod qualification;

const INPUT_ID: &str = "recordbox:original-rmx-hid";
const REPORT_SIZE: usize = 25;
const LAMP_REPORT_ID: u8 = 1;
const LAMP_PAYLOAD_SIZE: usize = 4;
const LAMP_REPORT_SIZE: usize = 1 + LAMP_PAYLOAD_SIZE;
const DARK_LAMPS: [u8; LAMP_REPORT_SIZE] = [LAMP_REPORT_ID, 0, 0, 0, 0];
const LAMP_HOLD: Duration = Duration::from_secs(3);
const LAMP_GAP: Duration = Duration::from_secs(1);
const LAMP_DECK_GAP: Duration = Duration::from_secs(3);
const JOG_TIMEOUT_MS: i32 = 30;
const IDLE_TIMEOUT_MS: i32 = 250;
static REQUESTED: AtomicBool = AtomicBool::new(false);

// (Label, output-payload byte, bit). Payload bytes 2 and 3 are left zero by
// this steady-lamp probe. The layout is documented by Mixxx's original-Rmx HID
// mapping and matches the ten steady lamp rows in profiles/DJ Console Rmx.csv.
// Physical testing with an original Rmx on macOS confirmed byte 0 is the
// left-deck bank and byte 1 is the right-deck bank.
const LAMP_PROBE: [(&str, u8, usize, u8); 10] = [
    ("Deck 1 Play", 0x0b, 0, 0x02),
    ("Deck 1 Cue", 0x0c, 0, 0x04),
    ("Deck 1 CUE SELECT (headphone cue)", 0x14, 0, 0x08),
    ("Deck 1 Sync", 0x07, 0, 0x20),
    ("Deck 1 Beat Lock", 0x08, 0, 0x40),
    ("Deck 2 Play", 0x23, 1, 0x02),
    ("Deck 2 Cue", 0x24, 1, 0x04),
    ("Deck 2 CUE SELECT (headphone cue)", 0x18, 1, 0x08),
    ("Deck 2 Sync", 0x1f, 1, 0x20),
    ("Deck 2 Beat Lock", 0x15, 1, 0x80),
];

pub(crate) fn request() {
    REQUESTED.store(true, Relaxed);
}

pub(crate) fn requested() -> bool {
    REQUESTED.load(Relaxed)
}

pub(super) fn is_device(device: &Device) -> bool {
    device.input_id == INPUT_ID
}

pub(super) fn shadows_midi(name: &str) -> bool {
    midi_csv::trial_profile(name) == Some(TrialProfile::ConsoleRmx)
}

fn original_rmx(info: &DeviceInfo) -> bool {
    (info.vendor_id(), info.product_id()) == (0x06f8, 0xb101)
}

fn open() -> Result<HidDevice> {
    let api = HidApi::new().context("Could not enumerate USB HID devices")?;
    let mut candidates = api
        .device_list()
        .filter(|info| original_rmx(info) && matches!(info.interface_number(), -1 | 5));
    let Some(info) = candidates.next() else {
        let interfaces: Vec<_> = api
            .device_list()
            .filter(|info| original_rmx(info))
            .map(DeviceInfo::interface_number)
            .collect();
        if !interfaces.is_empty() {
            bail!("Original DJ Console Rmx detected (06f8:b101), but expected HID interface 5. The OS reports {interfaces:?}");
        }
        bail!("No original DJ Console Rmx HID interface found (06f8:b101)");
    };
    ensure!(
        candidates.all(|other| other.path() == info.path()),
        "Multiple Rmx HID interfaces found. Connect one original Rmx to use this pilot"
    );
    info.open_device(&api)
        .context("Could not open the Rmx HID interface")
}

/// The original Rmx descriptor has report ID 1 with four one-byte Output
/// fields. Parse just enough of the HID short-item format to verify that shape
/// before the qualification command writes anything to a connected unit.
fn has_lamp_output(descriptor: &[u8]) -> bool {
    let (mut report_id, mut report_size, mut report_count) = (0, 0, 0);
    let mut found = false;
    let mut collections = 0usize;
    let mut offset = 0;
    while offset < descriptor.len() {
        let prefix = descriptor[offset];
        offset += 1;
        if prefix == 0xfe {
            let Some((&size, rest)) = descriptor.get(offset).zip(descriptor.get(offset + 1..))
            else {
                return false;
            };
            offset += 2 + usize::from(size);
            if offset > descriptor.len() || rest.is_empty() {
                return false;
            }
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            n => usize::from(n),
        };
        let Some(data) = descriptor.get(offset..offset + size) else {
            return false;
        };
        offset += size;
        let value = data.iter().enumerate().fold(0u32, |value, (shift, byte)| {
            value | (u32::from(*byte) << (shift * 8))
        });
        let item_type = (prefix >> 2) & 0x03;
        let tag = prefix >> 4;
        match (item_type, tag) {
            (1, 7) => report_size = value,
            (1, 8) => report_id = value,
            (1, 9) => report_count = value,
            // This small parser does not implement the global Push/Pop stack.
            // Do not infer a report size from the wrong global state.
            (1, 10 | 11) => return false,
            (0, 10) => collections += 1,
            (0, 12) if collections == 0 => return false,
            (0, 12) => collections -= 1,
            (0, 9) if report_id == u32::from(LAMP_REPORT_ID) => {
                // All Output items for this ID share one wire report. A matching
                // prefix alone cannot qualify a longer report or constant padding.
                if found
                    || collections == 0
                    || size == 0
                    || value & 1 != 0
                    || report_size != 8
                    || report_count != LAMP_PAYLOAD_SIZE as u32
                {
                    return false;
                }
                found = true;
            }
            _ => {}
        }
    }
    found && collections == 0
}

fn lamp_report(payload_byte: usize, bit: u8) -> [u8; LAMP_REPORT_SIZE] {
    let mut report = DARK_LAMPS;
    report[1 + payload_byte] = bit;
    report
}

/// Whether an Output report write took the whole report. Windows reports zero bytes when
/// the write completes at once (hidapi `windows-native`).
fn complete_write(written: usize, expected: usize, windows: bool) -> bool {
    written == expected || (windows && written == 0)
}

fn lamp_identity(vid: u16, pid: u16, interface: i32) -> bool {
    (vid, pid, interface) == (0x06f8, 0xb101, 5)
}

fn lamp_target(hid: &HidDevice) -> Result<DeviceInfo> {
    let info = hid
        .get_device_info()
        .context("Could not identify the Rmx lamp interface")?;
    ensure!(
        lamp_identity(info.vendor_id(), info.product_id(), info.interface_number()),
        "Rmx lamps require the original 06f8:b101 on confirmed HID interface 5"
    );
    Ok(info)
}

/// A second handle for the lamp writer, so a slow Output report never delays input.
fn open_output(input: &HidDevice) -> Result<HidDevice> {
    let info = lamp_target(input)?;
    let api = HidApi::new().context("Could not enumerate USB HID devices")?;
    let output = api
        .open_path(info.path())
        .context("Could not open a second Rmx HID handle for the lamps")?;
    ensure!(
        lamp_target(&output)?.path() == info.path(),
        "Rmx HID output path changed"
    );
    Ok(output)
}

/// One registered Rmx. Fields drop in order: the device leaves the hub first, then the lamps
/// stop with a final all-off report.
struct Connection<'a> {
    _registration: direct_reader::Registration<'a>,
    _lamps: Option<lamps::Feedback>,
    status: String,
}

impl<'a> Connection<'a> {
    #[cfg(test)]
    fn new(
        hub: &'a Weak<Hub>,
        device: &'a Arc<Device>,
        port: Result<Box<dyn lamps::LampPort>>,
    ) -> Self {
        let owner = hub.upgrade().unwrap();
        Self::connect(hub, device, &owner.rmx.test_session(), || port).unwrap()
    }

    /// Qualify output before registering the device. A writer still draining
    /// an older session must never delay input or share the wire with a new one.
    fn connect(
        hub: &'a Weak<Hub>,
        device: &'a Arc<Device>,
        session: &direct_reader::Session<'_>,
        open: impl FnOnce() -> Result<Box<dyn lamps::LampPort>>,
    ) -> Option<Self> {
        if !session.active() {
            return None;
        }
        let lamps = if session.output_busy() {
            Err("the previous lamp writer is still stopping".into())
        } else {
            let port = open();
            if !session.active() || hub.strong_count() == 0 {
                return None;
            }
            port.map_err(|error| format!("{error:#}"))
                .and_then(|port| lamps::Feedback::start_for(device, port, session))
        };
        if !session.active() {
            return None;
        }
        let status = match &lamps {
            Ok(_) => "lamp feedback on".to_owned(),
            Err(reason) => format!("input only, {reason}"),
        };
        Some(Self {
            _registration: direct_reader::Registration::new(hub, device, "Rmx HID"),
            _lamps: lamps.ok(),
            status,
        })
    }
}

/// Device reports have a numbered header and at least 24 data bytes. Windows
/// can pad reports to the endpoint's maximum input length.
fn report(bytes: &[u8]) -> Option<[u8; REPORT_SIZE]> {
    let data: [u8; REPORT_SIZE] = bytes.get(..REPORT_SIZE)?.try_into().ok()?;
    (data[0] == 1).then_some(data)
}

// (Byte offset in report 1, MIDI CC for each set bit). Zero marks a button
// omitted from the pilot, including hardware-only and unverified controls.
const BUTTONS: [[u8; 8]; 6] = [
    [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08],
    [0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0, 0, 0],
    [0x11, 0x12, 0, 0x14, 0x15, 0x16, 0, 0x18],
    [0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20],
    [0x21, 0x22, 0x23, 0x24, 0x25, 0, 0, 0],
    [0, 0x2a, 0x2b, 0x2c, 0x2d, 0, 0, 0],
];

#[derive(Default)]
struct Decoder {
    last: Option<[u8; REPORT_SIZE]>,
}

impl Decoder {
    fn update(&mut self, bytes: &[u8], mut emit: impl FnMut([u8; 3])) {
        self.decode(bytes, |packet, _| emit(packet));
    }

    fn decode(&mut self, bytes: &[u8], mut emit: impl FnMut([u8; 3], Option<Val>)) {
        let Some(current) = report(bytes) else { return };
        // A state snapshot on connect is only a baseline. In particular it
        // cannot toggle playback or move a fader on its own.
        let Some(last) = self.last.replace(current) else {
            return;
        };
        for (offset, controls) in BUTTONS.iter().enumerate() {
            let byte = 1 + offset;
            let changed = current[byte] ^ last[byte];
            for (bit, &cc) in controls.iter().enumerate() {
                let mask = 1 << bit;
                if cc != 0 && changed & mask != 0 {
                    let value = if current[byte] & mask == 0 { 0 } else { 127 };
                    emit([0xb1, cc, value], None);
                }
            }
        }
        for (byte, cc) in [(7, 0x2f), (8, 0x30)] {
            let delta = current[byte].wrapping_sub(last[byte]) as i8;
            // A larger discontinuity is ambiguous on this wrapping counter.
            if delta != 0 && (-64..=63).contains(&delta) {
                emit([0xb1, cc, delta as u8 & 0x7f], None);
            }
        }
        // Report bytes 9..24 follow the MIDI chart's consecutive pitch, mixer
        // and EQ CCs (31h..40h). Balance (37h) has no Performance mixer action.
        for (offset, (&raw, &previous)) in current[9..].iter().zip(&last[9..]).enumerate() {
            let cc = 0x31 + offset as u8;
            let value = raw >> 1;
            if cc == 0x37 || raw == previous {
                continue;
            }
            // Native gain/EQ and monitor mix rise clockwise. The vendor MIDI
            // encoding for those knobs counts down; the shared map normalizes it.
            let midi = match cc {
                0x33..=0x36 | 0x3a | 0x3d..=0x40 => 127 - value,
                _ => value,
            };
            // HID mixer values already rise in the software direction. Only
            // pitch is reversed. Keep both centre counts neutral on the fader.
            let v = match cc {
                0x31 | 0x3b if matches!(raw, 127 | 128) => 128,
                0x31 | 0x3b => 255 - raw,
                _ => raw,
            };
            let position = Val::Abs {
                v: i32::from(v),
                lo: 0,
                mid: 128,
                hi: 255,
            };
            emit([0xb1, cc, midi], Some(position));
        }
    }
}

pub(crate) fn probe() -> Result<()> {
    let hid = open()?;
    println!("Original DJ Console Rmx · USB HID 06f8:b101 · up to 10 seconds or 256 changed input reports");
    if let Ok(info) = hid.get_device_info() {
        println!(
            "Interface {} · device release {:04x}",
            info.interface_number(),
            info.release_number()
        );
    }
    let mut descriptor = [0u8; 4096];
    match hid.get_report_descriptor(&mut descriptor) {
        Ok(size) => {
            let label = if cfg!(windows) {
                "Reconstructed descriptor"
            } else {
                "Descriptor"
            };
            println!("{label} {:02x?}", &descriptor[..size]);
        }
        Err(error) => eprintln!("Could not read the HID descriptor: {error}"),
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buffer = [0u8; 256];
    let mut last: Option<Vec<u8>> = None;
    let mut count = 0;
    let mut compatible = 0;
    while Instant::now() < deadline && count < 256 {
        let size = hid.read_timeout(&mut buffer, 100)?;
        if size != 0 && last.as_deref() != Some(&buffer[..size]) {
            println!("Report {:02x?}", &buffer[..size]);
            compatible += usize::from(report(&buffer[..size]).is_some());
            last = Some(buffer[..size].to_vec());
            count += 1;
        }
    }
    println!("{count} changed input reports · {compatible} match the Rmx input layout");
    ensure!(
        count > 0,
        "No HID reports received. Move one control during the probe"
    );
    ensure!(
        compatible > 0,
        "The reports do not match the Rmx input layout"
    );
    Ok(())
}

/// --rmx-hid-lights-probe: light each documented steady lamp in turn and
/// restore an all-off report on every ordinary return path.
pub(crate) fn lights_probe() -> Result<()> {
    let hid = open()?;
    let info = lamp_target(&hid)?;
    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "Original DJ Console Rmx · USB HID 06f8:b101 · interface {} · device release {:04x}",
        info.interface_number(),
        info.release_number()
    )?;
    qualification::cycle(&hid, &mut out, std::thread::sleep)
}

pub(super) fn start(hub: &Arc<Hub>) {
    direct_reader::start(hub, &hub.rmx, "rmx-hid", "Rmx HID", open, run);
}

fn mapped_device() -> Result<Arc<Device>> {
    let profile = TrialProfile::ConsoleRmx;
    let name = profile.model();
    let map = MidiMap::load(name, Some(profile.csv()), None)
        .map_err(|_| anyhow::anyhow!("Could not load the built-in Rmx mapping"))?;
    let source = MappingSource {
        builtin: Some(profile),
        ..Default::default()
    };
    Ok(Device::mapped(
        name,
        INPUT_ID.into(),
        map,
        false,
        Some(source),
    ))
}

fn run(hub: &Weak<Hub>, hid: HidDevice, session: &direct_reader::Session<'_>) -> Result<()> {
    let mut buffer = [0u8; 256];
    let started = Instant::now();
    let mut decoder = Decoder::default();
    // Verify the report layout on the live interface before registering a device.
    while decoder.last.is_none() {
        if hub.strong_count() == 0 || !session.active() {
            return Ok(());
        }
        let size = hid.read_timeout(&mut buffer, 100)?;
        decoder.update(&buffer[..size], |_| {});
        ensure!(
            decoder.last.is_some() || started.elapsed() < Duration::from_secs(10),
            "No compatible Rmx report received. Move a control or run --rmx-hid-probe"
        );
    }
    if !session.active() {
        return Ok(());
    }
    // A mode switch may race an in-progress MIDI scan. Let it retire the
    // original port before registering the HID copy of the same controller.
    if let Some(owner) = hub.upgrade() {
        let Some(_scan) = owner.scan_ports.try_lock() else {
            return Ok(());
        };
        if owner.devices.lock().iter().any(|d| shadows_midi(&d.name)) {
            owner.retry_midi_ports();
            return Ok(());
        }
    }
    let device = mapped_device()?;
    let Some(connection) =
        Connection::connect(hub, &device, session, || Ok(Box::new(open_output(&hid)?)))
    else {
        return Ok(());
    };
    eprintln!("Rmx HID: connected · {}", connection.status);
    crate::applog::try_info(format!("Rmx HID: {}", connection.status));
    let mut jog_until = started;
    loop {
        let check_jog = Instant::now() < jog_until;
        let timeout = if check_jog {
            JOG_TIMEOUT_MS
        } else {
            IDLE_TIMEOUT_MS
        };
        let size = match hid.read_timeout(&mut buffer, timeout) {
            Ok(size) => size,
            Err(error) => break Err(error.into()),
        };
        let Some(hub) = hub.upgrade() else {
            return Ok(());
        };
        if !session.active() {
            return Ok(());
        }
        let now = Instant::now();
        let mode_epoch = hub.mode_epoch.load(Relaxed);
        let input_epoch = device.input_epoch.load(Relaxed);
        decoder.decode(&buffer[..size], |event, position| {
            if matches!(event[1], 0x2f | 0x30) {
                jog_until = now + Duration::from_millis(250);
            }
            hub.contained(&device, || {
                hub.mapped_message(
                    &device,
                    event,
                    now.duration_since(hub.born).as_secs_f64() * 1000.0,
                    mode_epoch,
                    input_epoch,
                    position,
                )
            });
        });
        if check_jog {
            hub.contained(&device, || hub.idle_jogs(&device, now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lamps::{fake::FakePort, LampPort};
    use std::sync::mpsc::{channel, Receiver, Sender};

    const MACOS_RMX_DESCRIPTOR: &[u8] = &[
        0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x01, 0x06, 0x00, 0x01, 0x09, 0x01, 0x75, 0x08,
        0x95, 0x04, 0x15, 0x00, 0x26, 0xff, 0x00, 0x91, 0x02, 0x09, 0x02, 0x75, 0x08, 0x95, 0x18,
        0x81, 0x02, 0xc0,
    ];

    #[test]
    fn windows_reports_an_immediate_lamp_write_as_zero_bytes() {
        assert!(complete_write(5, 5, false) && complete_write(5, 5, true));
        assert!(
            complete_write(0, 5, true),
            "windows-native returns Ok(0) when WriteFile completes at once"
        );
        assert!(!complete_write(0, 5, false));
        assert!(!complete_write(3, 5, true) && !complete_write(3, 5, false));
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting until {what}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Hold either descriptor discovery or the lit and subsequent all-off
    /// reports until the test has exercised quit or reconnect.
    struct BlockedPort {
        wire: FakePort,
        descriptor: bool,
        entered: Sender<()>,
        resume: Receiver<()>,
    }

    impl BlockedPort {
        fn new(wire: FakePort, descriptor: bool) -> (Self, Receiver<()>, Sender<()>) {
            let (entered, waiting) = channel();
            let (release, resume) = channel();
            let port = Self {
                wire,
                descriptor,
                entered,
                resume,
            };
            (port, waiting, release)
        }

        fn block(&self) {
            self.entered.send(()).unwrap();
            self.resume.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }

    impl LampPort for BlockedPort {
        fn descriptor(&self, buffer: &mut [u8]) -> Result<usize> {
            if self.descriptor {
                self.block();
            }
            self.wire.descriptor(buffer)
        }

        fn write(&self, report: &[u8]) -> Result<usize> {
            if !self.descriptor && (report != DARK_LAMPS || self.wire.started() > 0) {
                self.block();
            }
            self.wire.write(report)
        }
    }

    #[test]
    fn quit_during_descriptor_read_cannot_publish_a_retired_writer_on_reenable() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let wire = FakePort::new();
        let (port, waiting, release) = BlockedPort::new(wire.clone(), true);
        let session = hub.rmx.test_session();
        std::thread::scope(|scope| {
            let connect = scope.spawn(move || {
                let device = mapped_device().unwrap();
                let connection =
                    Connection::connect(&weak, &device, &session, || Ok(Box::new(port)));
                assert!(connection.is_none());
                assert!(!device.has_output());
            });
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(hub.shutdown_direct(Duration::ZERO));
            assert!(hub.rmx.test_session().active());
            release.send(()).unwrap();
            connect.join().unwrap();
        });
        assert_eq!(wire.started(), 0);
        assert!(hub.devices.lock().is_empty());
        assert!(hub.rmx.output_shutdown.lock().is_none());
    }

    #[test]
    fn a_timed_out_writer_keeps_the_wire_until_its_final_all_off() {
        use crate::midi::{registry, Led};
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let wire = FakePort::new();
        let (port, waiting, release) = BlockedPort::new(wire.clone(), false);
        let first = mapped_device().unwrap();
        let connection = Connection::new(&weak, &first, Ok(Box::new(port)));
        wait_until("the initial frame", || wire.reports().len() == 1);
        first.set_led(registry().tag("Sync"), 1, Led::On);
        let timeout = Duration::from_secs(5);
        waiting.recv_timeout(timeout).unwrap();
        drop(connection);
        assert!(!first.has_output());
        let hook = hub.rmx.output_shutdown.lock().clone().unwrap();
        let (other, _other_events) = Hub::new(Default::default(), Default::default(), true);
        assert!(!other.rmx.test_session().output_busy());

        // Neither an in-flight lamp write nor the final dark report may be
        // overtaken by a second writer. Input is immediately usable both times.
        for stage in 0..2 {
            assert!(!hook.shutdown(Duration::ZERO));
            let input = mapped_device().unwrap();
            let session = hub.rmx.test_session();
            let fallback = Connection::connect(&weak, &input, &session, || {
                panic!("must not open a second output while the first is draining")
            })
            .unwrap();
            assert!(fallback.status.starts_with("input only"));
            assert!(!input.has_output());
            assert!(hub.devices.lock().iter().any(|d| Arc::ptr_eq(d, &input)));
            drop(fallback);
            release.send(()).unwrap();
            if stage == 0 {
                waiting.recv_timeout(timeout).unwrap();
            }
        }
        assert!(hook.shutdown(timeout));
        assert_eq!(
            wire.reports(),
            [
                DARK_LAMPS.to_vec(),
                vec![1, 0x20, 0, 0, 0],
                DARK_LAMPS.to_vec()
            ]
        );
        let fresh = mapped_device().unwrap();
        let before = wire.started();
        let _connection = Connection::new(&weak, &fresh, Ok(Box::new(wire.clone())));
        wait_until("the new writer starts dark", || {
            wire.reports().len() > before
        });
        assert_eq!(wire.reports()[before], DARK_LAMPS);
        fresh.set_led(registry().tag("Sync"), 2, Led::On);
        wait_until("only the new deck lights", || {
            wire.reports().last() == Some(&vec![1, 0, 0x20, 0, 0])
        });
    }

    #[test]
    fn closing_a_connection_darkens_the_lamps_after_the_device_left_the_hub() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let device = mapped_device().unwrap();
        let port = FakePort {
            hub: Some(weak.clone()),
            ..FakePort::new()
        };
        {
            let connection = Connection::new(&weak, &device, Ok(Box::new(port.clone())));
            assert_eq!(connection.status, "lamp feedback on");
            assert!(device.has_output());
            assert!(hub.devices.lock().iter().any(|d| Arc::ptr_eq(d, &device)));
            assert!(
                hub.rmx.output_shutdown.lock().is_some(),
                "the quit hook is registered"
            );
            // Stale lamps go dark before the device is registered; Sync lights after.
            device.set_led(crate::midi::registry().tag("Sync"), 1, crate::midi::Led::On);
            wait_until("Sync is lit", || {
                port.reports().last() == Some(&vec![1, 0x20, 0, 0, 0])
            });
            assert_eq!(port.writes().last().unwrap().devices, Some(1));
        }
        let writes = port.writes();
        let last = writes.last().unwrap();
        assert_eq!(last.report, DARK_LAMPS);
        assert_eq!(
            last.devices,
            Some(0),
            "the device left the hub before the final all-off report"
        );
        assert!(
            hub.rmx.output_shutdown.lock().is_none(),
            "the quit hook is gone"
        );
        assert!(!device.has_output());

        // Without a second handle the Rmx is still registered, input only.
        let device = mapped_device().unwrap();
        {
            let no_handle = Err(anyhow::anyhow!("no second handle"));
            let connection = Connection::new(&weak, &device, no_handle);
            assert_eq!(connection.status, "input only, no second handle");
            assert!(!device.has_output() && hub.rmx.output_shutdown.lock().is_none());
            assert!(hub.devices.lock().iter().any(|d| Arc::ptr_eq(d, &device)));
        }
        assert!(hub.devices.lock().is_empty());
    }

    #[test]
    fn reconnect_requalifies_the_port_and_forgets_the_previous_deck() {
        use crate::midi::{registry, Led};
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let first = mapped_device().unwrap();
        let old = FakePort::new();
        let old_hook = {
            let _connection = Connection::new(&weak, &first, Ok(Box::new(old.clone())));
            let hook = hub.rmx.output_shutdown.lock().clone().unwrap();
            first.set_led(registry().tag("Sync"), 1, Led::On);
            wait_until("first deck Sync", || {
                old.reports().last() == Some(&vec![1, 0x20, 0, 0, 0])
            });
            hook
        };
        wait_until("first connection dark", || {
            old.reports().last() == Some(&DARK_LAMPS.to_vec())
        });
        assert!(!first.has_output());
        let stale = old.reports();
        let bad = FakePort {
            descriptor: None,
            ..FakePort::new()
        };
        {
            let input = mapped_device().unwrap();
            let connection = Connection::new(&weak, &input, Ok(Box::new(bad.clone())));
            assert!(connection.status.starts_with("input only"));
            assert!(!input.has_output());
            assert!(hub.rmx.output_shutdown.lock().is_none());
        }
        assert!(bad.reports().is_empty());

        let next = mapped_device().unwrap();
        let fresh = FakePort::new();
        {
            let _connection = Connection::new(&weak, &next, Ok(Box::new(fresh.clone())));
            wait_until("new connection starts dark", || {
                fresh.reports().first() == Some(&DARK_LAMPS.to_vec())
            });
            assert!(old_hook.shutdown(lamps::DARK_WAIT));
            next.set_led(registry().tag("Sync"), 2, Led::On);
            wait_until("second deck Sync only", || {
                fresh.reports().last() == Some(&vec![1, 0, 0x20, 0, 0])
            });
        }
        wait_until("new connection dark", || {
            fresh.reports().last() == Some(&DARK_LAMPS.to_vec())
        });
        assert!(fresh.reports().iter().all(|report| report[1] == 0));
        assert_eq!(old.reports(), stale);
        assert!(hub.devices.lock().is_empty());
        assert!(hub.rmx.output_shutdown.lock().is_none());
    }

    #[test]
    fn quitting_darkens_the_lamps_within_the_shutdown_bound() {
        use crate::midi::{registry, Led};
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let device = mapped_device().unwrap();
        let port = FakePort::new();
        let connection = Connection::new(&weak, &device, Ok(Box::new(port.clone())));
        device.set_led(registry().tag("Sync"), 1, Led::On);
        wait_until("Sync is lit", || {
            port.reports().last() == Some(&vec![1, 0x20, 0, 0, 0])
        });
        let quitting = Instant::now();
        assert!(hub.shutdown_direct(Duration::from_millis(100)));
        assert!(quitting.elapsed() < Duration::from_millis(100));
        assert_eq!(
            port.reports().last(),
            Some(&DARK_LAMPS.to_vec()),
            "all off before the process exits"
        );
        let written = port.writes().len();
        device.set_led(registry().tag("Sync"), 1, Led::Off);
        drop(connection);
        assert_eq!(
            port.writes().len(),
            written,
            "nothing is written after the all-off report"
        );

        // A unit that does not answer cannot hold the quit for longer than the bound.
        let device = mapped_device().unwrap();
        let slow = FakePort {
            delay: Duration::from_millis(400),
            ..FakePort::new()
        };
        let connection = Connection::new(&weak, &device, Ok(Box::new(slow.clone())));
        wait_until("the first report is being written", || slow.started() == 1);
        let quitting = Instant::now();
        assert!(
            !hub.shutdown_direct(Duration::from_millis(100)),
            "the writer is still inside a slow write"
        );
        let waited = quitting.elapsed();
        assert!(
            waited >= Duration::from_millis(100) && waited < Duration::from_millis(250),
            "{waited:?}"
        );
        drop(connection);
        // Its first report was still in progress; the all-off report follows it.
        wait_until("the slow writer finishes with all off", || {
            slow.reports().len() == 2
        });
        assert_eq!(slow.reports(), [DARK_LAMPS.to_vec(), DARK_LAMPS.to_vec()]);
    }

    #[test]
    fn lamp_probe_requires_the_numbered_four_byte_output_report() {
        assert!(has_lamp_output(MACOS_RMX_DESCRIPTOR));
        let mut wrong_id = MACOS_RMX_DESCRIPTOR.to_vec();
        wrong_id[7] = 2;
        assert!(!has_lamp_output(&wrong_id));
        let mut wrong_count = MACOS_RMX_DESCRIPTOR.to_vec();
        wrong_count[16] = 3;
        assert!(!has_lamp_output(&wrong_count));
        let mut wrong_size = MACOS_RMX_DESCRIPTOR.to_vec();
        wrong_size[14] = 7;
        assert!(!has_lamp_output(&wrong_size));
        let without_output = &MACOS_RMX_DESCRIPTOR[24..];
        assert!(!has_lamp_output(without_output));
        assert!(!has_lamp_output(&MACOS_RMX_DESCRIPTOR[..15]));
    }

    #[test]
    fn lamp_probe_frames_are_unique_single_bits_with_report_id_one() {
        let mut frames = std::collections::HashSet::new();
        for (_, _, byte, bit) in LAMP_PROBE {
            let frame = lamp_report(byte, bit);
            assert_eq!(frame[0], LAMP_REPORT_ID);
            assert_eq!(
                frame[1..].iter().map(|byte| byte.count_ones()).sum::<u32>(),
                1
            );
            assert!(frames.insert(frame));
        }
        assert_eq!(frames.len(), 10);
        assert_eq!(
            LAMP_PROBE
                .iter()
                .filter(|(_, _, byte, _)| *byte == 0)
                .fold(0, |mask, (_, _, _, bit)| mask | bit),
            0x6e
        );
        assert_eq!(
            LAMP_PROBE
                .iter()
                .filter(|(_, _, byte, _)| *byte == 1)
                .fold(0, |mask, (_, _, _, bit)| mask | bit),
            0xae
        );
        assert_eq!(DARK_LAMPS, [1, 0, 0, 0, 0]);
    }

    #[test]
    fn lamp_probe_matches_every_output_of_the_built_in_rmx_profile() {
        let profile = TrialProfile::ConsoleRmx;
        let map = MidiMap::load(profile.model(), Some(profile.csv()), None).unwrap();
        assert_eq!(map.outputs.len(), LAMP_PROBE.len());
        let mut found = std::collections::HashSet::new();
        for row in &map.outputs {
            let [status, cc, value] = map.led_message(row, 127);
            assert_eq!((status, value), (0xb1, 127));
            let &(_, _, byte, bit) = LAMP_PROBE
                .iter()
                .find(|(_, mapped_cc, _, _)| *mapped_cc == cc)
                .unwrap_or_else(|| panic!("Rmx output CC {cc:02x} has no HID lamp bit"));
            assert!(
                found.insert((byte, bit)),
                "two Rmx outputs share one HID lamp bit"
            );
        }
        assert_eq!(found.len(), LAMP_PROBE.len());
    }

    #[test]
    fn direct_hid_profile_cannot_change_vendor_midi_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let (hub, _events) = Hub::new(Default::default(), dir.path().join("maps"), true);
        let dev = mapped_device().unwrap();
        hub.devices.lock().push(dev.clone());
        assert!(dev.uses_direct_hid());
        hub.set_learning(&dev, true);
        assert!(!dev.learning.load(Relaxed));
        hub.edit_mapping(&dev, |_| panic!("changed the fixed direct HID map"));
        hub.set_profile_trial(&dev, true);
        assert!(!dev.profile_trial_active());
        // The fixed map keeps the ten lamp rows that drive HID lamp feedback (#195).
        assert_eq!(dev.map.lock().outputs.len(), LAMP_PROBE.len());
        assert_eq!(
            dev.out_keys().len(),
            LAMP_PROBE.len(),
            "every lamp row follows a function"
        );
        assert!(hub.save_map(&dev).is_err());
        let empty = midi_csv::empty_user_file(&dev.name);
        assert!(hub.write_override(&dev.name, empty.as_bytes()).is_err());
        assert!(!hub.user_file(&dev.name).exists());
    }

    #[test]
    fn adjacent_hid_fader_counts_reach_the_engine_even_in_the_same_midi_step() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let device = mapped_device().unwrap();
        hub.routing.lock().performance = true;
        {
            let mut snap = hub.snap.lock();
            snap.count = 2;
            snap.perf = true;
        }
        let mut decoder = Decoder::default();
        let mut raw = [0; REPORT_SIZE];
        raw[0] = 1;
        decoder.decode(&raw, |_, _| panic!("baseline"));
        let mut gains = Vec::new();
        for position in [100, 101] {
            raw[10] = position;
            decoder.decode(&raw, |packet, native| {
                assert_eq!(packet, [0xb1, 0x32, 50]);
                hub.mapped_message(&device, packet, 0., 0, 0, native);
            });
            gains.push(hub.decks[0].lock().ch_fader);
        }
        assert!(gains[1] > gains[0]);
        for (raw_pitch, expected) in [(255, 0), (128, 8192), (127, 8192), (0, 16383)] {
            raw[9] = raw_pitch;
            let mut actual = None;
            decoder.decode(&raw, |_, position| actual = position.unwrap().position14());
            assert_eq!(actual, Some(expected));
        }
    }

    #[test]
    fn analog_controls_reach_their_deck_and_polarity_through_the_shared_map() {
        let profile = TrialProfile::ConsoleRmx;
        let mut map = MidiMap::load(profile.model(), Some(profile.csv()), None).unwrap();
        let mut decoder = Decoder::default();
        let mut raw = [0; REPORT_SIZE];
        raw[0] = 1;
        decoder.update(&raw, |_| panic!("unexpected initial input"));
        // (HID offset, MIDI CC, deck, final position for raw 255).
        for (offset, cc, deck, high) in [
            (9, 0x31, 1, 0.),
            (10, 0x32, 1, 1.),
            (11, 0x33, 1, 1.),
            (12, 0x34, 1, 1.),
            (13, 0x35, 1, 1.),
            (14, 0x36, 1, 1.),
            (16, 0x38, 0, 1.),
            (17, 0x39, 0, 1.),
            (18, 0x3a, 0, 1.),
            (19, 0x3b, 2, 0.),
            (20, 0x3c, 2, 1.),
            (21, 0x3d, 2, 1.),
            (22, 0x3e, 2, 1.),
            (23, 0x3f, 2, 1.),
            (24, 0x40, 2, 1.),
        ] {
            for (value, expected) in [(255, high), (0, 1.0 - high)] {
                raw[offset] = value;
                let mut events = Vec::new();
                decoder.decode(&raw, |packet, position| {
                    assert_eq!((packet[0], packet[1]), (0xb1, cc));
                    let event = map.handle(&packet, 1.).unwrap();
                    assert_eq!(position.unwrap().unit(), event.val.unit());
                    events.push((event.deck, event.val.unit()));
                });
                assert_eq!(events, [(deck, Some(expected))]);
            }
        }
        raw[15] = 255;
        decoder.update(&raw, |_| panic!("balance has no software mixer control"));
        for (offset, bit, cc, action) in [
            (1, 2, 0x03, "ReloopExit"),
            (1, 5, 0x06, "4BeatLoop"),
            (2, 4, 0x0d, "DeckStop"),
            (4, 2, 0x1b, "ReloopExit"),
            (4, 5, 0x1e, "4BeatLoop"),
            (5, 4, 0x25, "DeckStop"),
        ] {
            for value in [true, false] {
                raw[offset] ^= 1 << bit;
                let mut events = Vec::new();
                decoder.update(&raw, |packet| {
                    assert_eq!(packet, [0xb1, cc, if value { 127 } else { 0 }]);
                    let event = map.handle(&packet, 1.).unwrap();
                    let row = map.inputs[event.entry].as_ref().unwrap();
                    events.push(row.e.name.clone());
                });
                assert_eq!(events, [action]);
            }
        }
    }

    #[test]
    fn every_mapped_rmx_input_is_reachable_once_in_a_full_hid_report() {
        let dev = mapped_device().unwrap();
        let mut expected: Vec<_> = dev
            .map
            .lock()
            .live_inputs()
            .map(|input| input.e.code)
            .collect();
        let mut baseline = [0; REPORT_SIZE];
        baseline[0] = 1;
        let mut decoder = Decoder::default();
        decoder.update(&baseline, |_| panic!("baseline must be quiet"));
        let mut changed = [255; REPORT_SIZE];
        changed[0] = 1;
        changed[7] = 1;
        changed[8] = 1;
        let mut received = Vec::new();
        decoder.update(&changed, |[status, cc, _]| {
            received.push(u16::from_be_bytes([status, cc]))
        });
        expected.sort_unstable();
        received.sort_unstable();
        assert_eq!(received, expected);
    }

    #[test]
    fn hid_jog_bends_each_deck_and_expires_after_the_last_report() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let dev = mapped_device().unwrap();
        hub.routing.lock().performance = true;
        {
            let mut snap = hub.snap.lock();
            snap.count = 2;
            snap.decks[0].loaded = true;
            snap.decks[1].loaded = true;
        }
        for d in &hub.decks[..2] {
            d.lock().playing = true;
        }
        let mut decoder = Decoder::default();
        let mut report = [0; REPORT_SIZE];
        report[0] = 1;
        report[7] = 252;
        report[8] = 4;
        decoder.update(&report, |_| panic!("initial HID report must be quiet"));
        report[7] = 4; // +8 across the byte wrap.
        report[8] = 252; // -8 across the byte wrap.
        decoder.update(&report, |packet| {
            hub.input_message_contained(&dev, packet, 8.0, 0, 0)
        });
        assert!(hub.decks[0].lock().bend > 0.0);
        assert!(hub.decks[1].lock().bend < 0.0);
        let deadline = Instant::now() + Duration::from_secs(1);
        hub.idle_jogs(&dev, deadline);
        assert_eq!(hub.decks[0].lock().bend, 0.0);
        assert_eq!(hub.decks[1].lock().bend, 0.0);
    }

    #[test]
    fn snapshots_are_quiet_and_both_decks_route_press_release_and_wrap() {
        let mut decoder = Decoder::default();
        let mut report = [0u8; REPORT_SIZE];
        report[0] = 1;
        report[7] = 255;
        report[8] = 0;
        report[10] = 200;
        let mut packets = Vec::new();
        decoder.update(&report, |packet| packets.push(packet));
        assert!(packets.is_empty());

        report[2] = 0x04;
        report[5] = 0x08;
        report[7] = 0;
        report[8] = 255;
        report[10] = 203;
        decoder.update(&report[..24], |_| panic!("truncated report"));
        decoder.update(&report, |packet| packets.push(packet));
        assert_eq!(
            packets,
            [
                [0xb1, 0x0b, 127],
                [0xb1, 0x24, 127],
                [0xb1, 0x2f, 1],
                [0xb1, 0x30, 127],
                [0xb1, 0x32, 101]
            ]
        );

        packets.clear();
        decoder.update(&report, |packet| packets.push(packet));
        assert!(packets.is_empty());
        report[2] = 0;
        report[5] = 0;
        report[7] = 1;
        decoder.update(&report, |packet| packets.push(packet));
        assert_eq!(packets, [[0xb1, 0x0b, 0], [0xb1, 0x24, 0], [0xb1, 0x2f, 1]]);
    }
}
