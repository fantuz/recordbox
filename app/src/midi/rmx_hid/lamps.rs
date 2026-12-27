//! Continuous lamp feedback for the original Rmx in direct HID mode (#195).
//!
//! The hub drives the ten steady lamps through the built-in map's output rows, exactly as it
//! drives the MIDI profile: Play, Cue, headphone cue, Sync and Beat Lock on both decks. The
//! original Rmx has no loop or hot cue lamps in its published Output report.
//!
//! Threads: the UI frame and the meter worker queue `B1 cc value` packets with `set_led`. A
//! translation worker applies them, and the 50 ms blink tick, to one cached frame. A lamp writer
//! with its own HID handle writes the latest frame when it differs from the last one written, at
//! most once per [`LAMP_INTERVAL`], so a slow Output report never delays input. It writes one
//! all-off report when the connection closes, after a failed write and at quit. The audio
//! callback is not involved.
use anyhow::{ensure, Result};
use parking_lot::{Condvar, Mutex, MutexGuard};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{complete_write, has_lamp_output, DARK_LAMPS, INPUT_ID, LAMP_PROBE, LAMP_REPORT_SIZE};
use crate::midi::{
    direct_reader::{OutputLease, OutputShutdown, Session},
    ports, Device,
};

/// The shortest gap between two lamp writes (40 Hz, inside the 30–60 Hz feedback budget).
pub(super) const LAMP_INTERVAL: Duration = Duration::from_millis(25);
/// How long closing a connection waits for the final all-off report.
pub(super) const DARK_WAIT: Duration = Duration::from_millis(100);
/// The built-in map's lamp rows are CCs on MIDI channel 2.
const LAMP_STATUS: u8 = 0xb1;

pub(super) type Frame = [u8; LAMP_REPORT_SIZE];

/// What lamp feedback needs from the HID interface. Tests use a fake.
pub(super) trait LampPort: Send + 'static {
    fn descriptor(&self, buffer: &mut [u8]) -> Result<usize>;
    fn write(&self, report: &[u8]) -> Result<usize>;
}

impl LampPort for hidapi::HidDevice {
    fn descriptor(&self, buffer: &mut [u8]) -> Result<usize> {
        Ok(self.get_report_descriptor(buffer)?)
    }

    fn write(&self, report: &[u8]) -> Result<usize> {
        Ok(hidapi::HidDevice::write(self, report)?)
    }
}

/// Write one Output report and check that the system took all of it.
pub(super) fn write_report(port: &dyn LampPort, report: &Frame) -> Result<usize> {
    let written = port.write(report)?;
    ensure!(
        complete_write(written, report.len(), cfg!(windows)),
        "Short Rmx lamp write: expected {} bytes, wrote {written}",
        report.len()
    );
    Ok(written)
}

/// The explicit probe and the normal writer must qualify the same report before any write.
pub(super) fn qualify(port: &dyn LampPort) -> Result<(), String> {
    // hidapi may truncate to the supplied capacity. A matching prefix cannot
    // rule out more Output items for the same ID beyond the end of the buffer.
    const LIMIT: usize = 4096;
    let mut descriptor = [0u8; LIMIT + 1];
    match port.descriptor(&mut descriptor) {
        Ok(size) if size > LIMIT => Err("the HID descriptor exceeds 4096 bytes".into()),
        Ok(size) if has_lamp_output(&descriptor[..size]) => Ok(()),
        Ok(_) => Err("the interface does not declare report ID 1 with four Output bytes".into()),
        Err(error) => Err(format!("could not read the HID descriptor: {error:#}")),
    }
}

/// The two lamp banks of the Output report: payload byte 0 is the left deck, byte 1 the right.
#[derive(Default)]
pub(super) struct Lamps {
    banks: [u8; 2],
}

impl Lamps {
    /// One output packet of the built-in map. Packets without a lamp change nothing.
    pub(super) fn apply(&mut self, [status, cc, value]: [u8; 3]) {
        if status != LAMP_STATUS {
            return;
        }
        let Some(&(_, _, bank, bit)) = LAMP_PROBE.iter().find(|lamp| lamp.1 == cc) else {
            return;
        };
        if value == 0 {
            self.banks[bank] &= !bit;
        } else {
            self.banks[bank] |= bit;
        }
    }

    /// The Output report for the current state: report ID 1, both banks, two zero bytes.
    pub(super) fn frame(&self) -> Frame {
        let mut frame = DARK_LAMPS;
        frame[1..3].copy_from_slice(&self.banks);
        frame
    }
}

/// Rate limit and deduplicate the writes. A frame equal to the last one written is never sent
/// again, and changes inside one interval coalesce into the latest state.
#[derive(Default)]
pub(super) struct Cadence {
    written: Option<Frame>,
    next: Option<Instant>,
}

impl Cadence {
    pub(super) fn take(&mut self, frame: Frame, now: Instant) -> Option<Frame> {
        if self.written == Some(frame) || self.next.is_some_and(|next| now < next) {
            return None;
        }
        self.written = Some(frame);
        self.next = Some(now + LAMP_INTERVAL);
        Some(frame)
    }

    /// When a changed frame that `take` held back may be written.
    pub(super) fn waiting(&self, frame: Frame) -> Option<Instant> {
        self.next.filter(|_| self.written != Some(frame))
    }
}

#[derive(Default)]
struct State {
    lamps: Lamps,
    stop: bool,
    finished: bool,
}

/// The cached frame and the writer's lifecycle, shared by the translation worker, the writer
/// and whoever stops the lamps.
#[derive(Default)]
pub(super) struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    done: Condvar,
}

impl Shared {
    fn apply(&self, packet: [u8; 3]) {
        let mut state = self.state.lock();
        if !state.stop {
            state.lamps.apply(packet);
            self.wake.notify_one();
        }
    }

    /// Ask the writer for its final all-off report and wait until the caller's deadline.
    fn finish_until(&self, deadline: Instant) -> bool {
        let mut state = self.state.lock();
        state.stop = true;
        self.wake.notify_all();
        while !state.finished && !self.done.wait_until(&mut state, deadline).timed_out() {}
        state.finished
    }
}

impl OutputShutdown for Shared {
    fn shutdown(&self, timeout: Duration) -> bool {
        self.finish_until(Instant::now() + timeout)
    }
}

fn write_until_stopped(shared: &Shared, port: &dyn LampPort) -> Option<anyhow::Error> {
    let mut cadence = Cadence::default();
    let mut state = shared.state.lock();
    while !state.stop {
        let frame = state.lamps.frame();
        if let Some(frame) = cadence.take(frame, Instant::now()) {
            if let Err(error) = MutexGuard::unlocked(&mut state, || write_report(port, &frame)) {
                return Some(error);
            }
        } else if let Some(next) = cadence.waiting(frame) {
            shared.wake.wait_until(&mut state, next);
        } else {
            shared.wake.wait(&mut state);
        }
    }
    None
}

/// The lamp writer thread: the only user of its handle. A panic in a write is contained and
/// the writer restarts, at most a few times, like the other feedback threads (#128).
fn run_writer(shared: &Shared, device: &Device, port: &dyn LampPort, lease: OutputLease) {
    let mut failed = None;
    device.guard_feedback(
        || failed = write_until_stopped(shared, port),
        std::thread::sleep,
    );
    if let Some(error) = failed {
        eprintln!("Rmx HID: lamp feedback stopped · {error:#}");
        crate::applog::try_info(format!("Rmx HID: lamp feedback stopped: {error:#}"));
        // The hub stops driving lamps that nothing writes any more. Input keeps running.
        device.output_closed();
        device.out_cv.notify_all();
    }
    // One all-off report, also after a failed write; its result no longer matters.
    let _ = port.write(&DARK_LAMPS);
    drop(lease);
    shared.state.lock().finished = true;
    shared.done.notify_all();
}

/// Lamp feedback for one connection: the hub's output link, the translation worker and the
/// writer. Stopping, or dropping, closes the link and darkens the lamps.
pub(super) struct Feedback {
    device: Arc<Device>,
    shared: Arc<Shared>,
    translator: Option<std::thread::JoinHandle<()>>,
    writer: Option<std::thread::JoinHandle<()>>,
}

impl Feedback {
    #[cfg(test)]
    fn start(device: &Arc<Device>, port: Box<dyn LampPort>) -> Result<Self, String> {
        let control = Arc::new(crate::midi::direct_reader::Control::default());
        Self::start_for(device, port, &control.test_session())
    }

    /// Start lamp feedback when the interface declares the qualified Output report. `port` is
    /// the writer's own handle. On refusal the port is closed and the reason returned.
    pub(super) fn start_for(
        device: &Arc<Device>,
        port: Box<dyn LampPort>,
        session: &Session<'_>,
    ) -> Result<Self, String> {
        qualify(port.as_ref())?;
        let shared = Arc::new(Shared::default());
        // Qualification may block. Revalidate the session and publish the quit
        // hook together, without holding a lock across HID I/O or thread startup.
        let lease = session.claim_output(shared.clone())?;
        device.seed_output(ports::Endpoint {
            name: device.name.clone(),
            id: INPUT_ID.into(),
        });
        let translator = {
            let (device, shared) = (device.clone(), shared.clone());
            std::thread::Builder::new()
                .name("rmx-hid lamps".into())
                .spawn(move || {
                    crate::live_env::raise_control_priority();
                    // In-memory updates only, without wire pacing: the writer sends the latest
                    // frame at its own cadence. A panic is contained and the worker restarts (#128).
                    device.guard_feedback(
                        || {
                            device.run_output_with_pacing(
                                |packet| {
                                    shared.apply(*packet);
                                    Ok(())
                                },
                                |_| {},
                            )
                        },
                        std::thread::sleep,
                    );
                    device.output_closed();
                })
        };
        let mut feedback = Self {
            device: device.clone(),
            shared: shared.clone(),
            translator: None,
            writer: None,
        };
        match translator {
            Ok(translator) => feedback.translator = Some(translator),
            Err(error) => {
                device.output_closed();
                return Err(format!("could not start the Rmx lamp worker: {error}"));
            }
        }
        let writer = {
            let device = device.clone();
            std::thread::Builder::new()
                .name("rmx-hid lamp writer".into())
                .spawn(move || run_writer(&shared, &device, &*port, lease))
        };
        match writer {
            Ok(writer) => feedback.writer = Some(writer),
            Err(error) => return Err(format!("could not start the Rmx lamp writer: {error}")),
        }
        Ok(feedback)
    }

    /// Close the hub's link, ask the writer for its all-off report and wait up to `timeout`.
    /// Safe to call more than once. A writer still blocked in a write finishes on its own.
    pub(super) fn stop(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        if self.translator.take().is_some() {
            // The link changes under the output lock, so the worker cannot miss this wake-up.
            self.device.output_closed();
            self.device.out_cv.notify_all();
        }
        // Joining either thread here could outlive the deadline. Each connection
        // owns its Device and Shared. The translator can only update that cache,
        // and finish_until rejects late packets before the final all-off write.
        // A detached writer can still be draining. Repeated stops (including
        // Drop) only poll its completion without spending another timeout.
        if self.writer.take().is_none() {
            return self.shared.state.lock().finished;
        }
        self.shared.finish_until(deadline)
    }

    /// The frame the hub has set so far.
    #[cfg(test)]
    fn frame(&self) -> Frame {
        self.shared.state.lock().lamps.frame()
    }
}

impl Drop for Feedback {
    fn drop(&mut self) {
        self.stop(DARK_WAIT);
    }
}

/// A stand-in for the Rmx HID interface.
#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use crate::midi::Hub;
    use std::sync::Weak;

    /// The interface descriptor captured from an original Rmx on macOS.
    pub const RMX_DESCRIPTOR: &[u8] = &[
        0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x01, 0x06, 0x00, 0x01, 0x09, 0x01, 0x75, 0x08,
        0x95, 0x04, 0x15, 0x00, 0x26, 0xff, 0x00, 0x91, 0x02, 0x09, 0x02, 0x75, 0x08, 0x95, 0x18,
        0x81, 0x02, 0xc0,
    ];

    /// One attempted write: the report, when it ended, and how many devices the hub had.
    #[derive(Clone, Debug)]
    pub struct Write {
        pub report: Vec<u8>,
        pub at: Instant,
        pub devices: Option<usize>,
    }

    #[derive(Clone)]
    pub struct FakePort {
        /// `None`: reading the descriptor fails.
        pub descriptor: Option<Vec<u8>>,
        pub writes: Arc<Mutex<Vec<Write>>>,
        /// This write (counted from zero) and every later one fail.
        pub fail_from: Option<usize>,
        /// How long each write blocks.
        pub delay: Duration,
        pub hub: Option<Weak<Hub>>,
        /// Writes begun, including one still blocked.
        pub started: Arc<std::sync::atomic::AtomicUsize>,
        /// This many of the next writes panic (a fault inside the HID layer).
        pub panics: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl FakePort {
        pub fn new() -> Self {
            Self {
                descriptor: Some(RMX_DESCRIPTOR.to_vec()),
                writes: Arc::default(),
                fail_from: None,
                delay: Duration::ZERO,
                hub: None,
                started: Arc::default(),
                panics: Arc::default(),
            }
        }

        pub fn started(&self) -> usize {
            self.started.load(std::sync::atomic::Ordering::SeqCst)
        }

        pub fn writes(&self) -> Vec<Write> {
            self.writes.lock().clone()
        }

        pub fn reports(&self) -> Vec<Vec<u8>> {
            self.writes()
                .into_iter()
                .map(|write| write.report)
                .collect()
        }
    }

    impl LampPort for FakePort {
        fn descriptor(&self, buffer: &mut [u8]) -> Result<usize> {
            let descriptor = self
                .descriptor
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("descriptor unavailable"))?;
            let size = descriptor.len().min(buffer.len());
            buffer[..size].copy_from_slice(&descriptor[..size]);
            Ok(size)
        }

        fn write(&self, report: &[u8]) -> Result<usize> {
            self.started
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self
                .panics
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |n| n.checked_sub(1),
                )
                .is_ok()
            {
                panic!("injected lamp write panic");
            }
            std::thread::sleep(self.delay);
            let devices = self
                .hub
                .as_ref()
                .and_then(Weak::upgrade)
                .map(|hub| hub.devices.lock().len());
            let mut writes = self.writes.lock();
            let index = writes.len();
            writes.push(Write {
                report: report.to_vec(),
                at: Instant::now(),
                devices,
            });
            anyhow::ensure!(
                self.fail_from.is_none_or(|first| index < first),
                "unplugged"
            );
            Ok(report.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakePort;
    use super::*;
    use crate::midi::{registry, Hub, Led};
    use std::sync::atomic::Ordering::Relaxed;

    fn applied(packets: &[[u8; 3]]) -> Frame {
        let mut lamps = Lamps::default();
        for &packet in packets {
            lamps.apply(packet);
        }
        lamps.frame()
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

    #[test]
    fn each_lamp_row_sets_exactly_its_qualified_report_bit() {
        // The framing [1, deck 1, deck 2, 0, 0] passed 10/10 lamps on a physical unit (#195).
        for (cc, lit) in [
            (0x0b, [1, 0x02, 0, 0, 0]), // Deck 1 Play
            (0x0c, [1, 0x04, 0, 0, 0]), // Deck 1 Cue
            (0x14, [1, 0x08, 0, 0, 0]), // Deck 1 headphone cue
            (0x07, [1, 0x20, 0, 0, 0]), // Deck 1 Sync
            (0x08, [1, 0x40, 0, 0, 0]), // Deck 1 Beat Lock
            (0x23, [1, 0, 0x02, 0, 0]), // Deck 2 Play
            (0x24, [1, 0, 0x04, 0, 0]), // Deck 2 Cue
            (0x18, [1, 0, 0x08, 0, 0]), // Deck 2 headphone cue
            (0x1f, [1, 0, 0x20, 0, 0]), // Deck 2 Sync
            (0x15, [1, 0, 0x80, 0, 0]), // Deck 2 Beat Lock
        ] {
            assert_eq!(applied(&[[0xb1, cc, 127]]), lit, "lamp {cc:02x} on");
            assert_eq!(
                applied(&[[0xb1, cc, 127], [0xb1, cc, 0]]),
                [1, 0, 0, 0, 0],
                "lamp {cc:02x} off"
            );
        }
    }

    #[test]
    fn lamps_combine_per_deck_and_other_packets_change_nothing() {
        let mut lamps = Lamps::default();
        assert_eq!(lamps.frame(), [1, 0, 0, 0, 0]);
        // Deck 1 plays in sync; deck 2 sits at its cue with Beat Lock and headphone cue.
        for cc in [0x0b, 0x07, 0x24, 0x15, 0x18] {
            lamps.apply([0xb1, cc, 127]);
        }
        assert_eq!(lamps.frame(), [1, 0x22, 0x8c, 0, 0]);
        lamps.apply([0xb1, 0x0b, 0]); // Deck 1 pauses.
        assert_eq!(lamps.frame(), [1, 0x20, 0x8c, 0, 0]);
        lamps.apply([0xb1, 0x0b, 1]); // Any nonzero value lights.
        assert_eq!(lamps.frame(), [1, 0x22, 0x8c, 0, 0]);
        // Keypad loop buttons, the jog, another MIDI channel and a note have no lamp.
        for packet in [
            [0xb1, 0x01, 127],
            [0xb1, 0x06, 127],
            [0xb1, 0x2f, 127],
            [0xb0, 0x0c, 127],
            [0x91, 0x0c, 127],
        ] {
            lamps.apply(packet);
            assert_eq!(lamps.frame(), [1, 0x22, 0x8c, 0, 0], "{packet:02x?}");
        }
    }

    #[test]
    fn writes_are_rate_limited_coalesced_and_deduplicated() {
        let start = Instant::now();
        let mut cadence = Cadence::default();
        let mut lamps = Lamps::default();
        // The first write darkens lamps a previous session may have left lit.
        assert_eq!(cadence.take(lamps.frame(), start), Some([1, 0, 0, 0, 0]));
        assert_eq!(
            cadence.take(lamps.frame(), start + LAMP_INTERVAL * 4),
            None,
            "unchanged"
        );
        assert_eq!(cadence.waiting(lamps.frame()), None, "nothing to wait for");

        let t = start + LAMP_INTERVAL * 4;
        lamps.apply([0xb1, 0x0b, 127]);
        assert_eq!(cadence.take(lamps.frame(), t), Some([1, 0x02, 0, 0, 0]));
        // Two changes inside the interval: nothing now, then only the latest state.
        lamps.apply([0xb1, 0x0c, 127]);
        assert_eq!(
            cadence.take(lamps.frame(), t + Duration::from_millis(1)),
            None
        );
        assert_eq!(
            cadence.waiting(lamps.frame()),
            Some(t + LAMP_INTERVAL),
            "the writer waits for the interval"
        );
        lamps.apply([0xb1, 0x0b, 0]);
        assert_eq!(
            cadence.take(lamps.frame(), t + LAMP_INTERVAL - Duration::from_millis(1)),
            None
        );
        assert_eq!(
            cadence.take(lamps.frame(), t + LAMP_INTERVAL),
            Some([1, 0x04, 0, 0, 0])
        );
        // A blink that turns off and on again within one interval sends nothing.
        let t = t + LAMP_INTERVAL;
        lamps.apply([0xb1, 0x0c, 0]);
        assert_eq!(
            cadence.take(lamps.frame(), t + Duration::from_millis(5)),
            None
        );
        lamps.apply([0xb1, 0x0c, 127]);
        assert_eq!(
            cadence.waiting(lamps.frame()),
            None,
            "back to what was written"
        );
        assert_eq!(cadence.take(lamps.frame(), t + LAMP_INTERVAL * 2), None);

        // Translation and pacing never touch the heap.
        let (frame, heap) = crate::rt_guard::forbid_alloc(|| {
            lamps.apply([0xb1, 0x23, 127]);
            cadence.take(lamps.frame(), t + LAMP_INTERVAL * 3)
        });
        assert_eq!((frame, heap), (Some([1, 0x04, 0x02, 0, 0]), 0));
    }

    #[test]
    fn deck_state_from_the_hub_reaches_the_lamp_writer() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let device = super::super::mapped_device().unwrap();
        assert!(!device.has_output());
        let port = FakePort::new();
        let mut feedback = Feedback::start(&device, Box::new(port.clone())).unwrap();
        assert!(
            device.has_output(),
            "the hub sends feedback only to an open output"
        );
        hub.devices.lock().push(device.clone());
        let reg = registry();
        let written = &port;
        let last_is = |report: Frame| move || written.reports().last() == Some(&report.to_vec());
        wait_until("stale lamps are darkened", last_is([1, 0, 0, 0, 0]));

        // Engine transport: deck 1 plays, deck 2 waits at its cue.
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::On, Led::On));
        Hub::send_transport_leds(&[device.clone()], 1, 0, (Led::Off, Led::On));
        device.set_led(reg.tag("Sync"), 1, Led::On);
        device.set_led(reg.tag("MasterTempo"), 2, Led::On);
        device.set_led(reg.tag("HeadphoneCue"), 2, Led::On);
        wait_until("deck state is lit", last_is([1, 0x26, 0x8c, 0, 0]));
        assert_eq!(feedback.frame(), [1, 0x26, 0x8c, 0, 0]);
        device.set_led(reg.tag("Sync"), 1, Led::Off);
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::Off, Led::Off));
        wait_until("deck 1 is dark", last_is([1, 0, 0x8c, 0, 0]));
        // A paused deck's Play lamp blinks from the worker's 50 ms tick.
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::BlinkMs(200), Led::Off));
        wait_until("Play blinks on", last_is([1, 0x02, 0x8c, 0, 0]));
        wait_until("Play blinks off", last_is([1, 0, 0x8c, 0, 0]));

        // Every write differs from the one before it and keeps the interval.
        let writes = port.writes();
        for pair in writes.windows(2) {
            assert_ne!(pair[0].report, pair[1].report, "a repeated report");
            let gap = pair[1].at.duration_since(pair[0].at);
            assert!(
                gap + Duration::from_millis(2) >= LAMP_INTERVAL,
                "writes {gap:?} apart"
            );
        }
        assert!(feedback.stop(DARK_WAIT));
        assert_eq!(
            port.reports().last(),
            Some(&DARK_LAMPS.to_vec()),
            "closing darkens the lamps"
        );
        assert!(!device.has_output());
        assert!(feedback.translator.is_none() && feedback.writer.is_none());
        assert!(feedback.stop(DARK_WAIT), "stopping twice is harmless");
        assert!(
            device.alive.load(Relaxed),
            "stopping lamps keeps the input connected"
        );
    }

    #[test]
    fn a_panicking_lamp_write_restarts_the_writer_and_the_lamps_follow_again() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let device = super::super::mapped_device().unwrap();
        let port = FakePort::new();
        // The first two writes panic, as a fault inside the HID layer would.
        port.panics.store(2, std::sync::atomic::Ordering::SeqCst);
        let mut feedback = Feedback::start(&device, Box::new(port.clone())).unwrap();
        hub.devices.lock().push(device.clone());
        let written = &port;
        let last_is = |report: Frame| move || written.reports().last() == Some(&report.to_vec());
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::On, Led::Off));
        wait_until(
            "the restarted writer lights deck 1",
            last_is([1, 0x02, 0, 0, 0]),
        );
        assert!(port.started() >= 3, "the panicking writes were attempted");
        assert!(
            device.has_output(),
            "the writer kept its output after the contained panics"
        );
        assert!(feedback.stop(DARK_WAIT));
        assert_eq!(
            port.reports().last(),
            Some(&DARK_LAMPS.to_vec()),
            "closing darkens the lamps"
        );
        assert!(device.alive.load(Relaxed), "the input stayed connected");
    }

    #[test]
    fn the_descriptor_gate_refuses_an_interface_without_the_lamp_report() {
        let mut without_output = fake::RMX_DESCRIPTOR.to_vec();
        without_output[16] = 3; // three Output bytes instead of four
        for (descriptor, reason) in [
            (
                Some(without_output),
                "does not declare report ID 1 with four Output bytes",
            ),
            (None, "could not read the HID descriptor"),
        ] {
            let device = super::super::mapped_device().unwrap();
            let port = FakePort {
                descriptor,
                ..FakePort::new()
            };
            let refused = Feedback::start(&device, Box::new(port.clone()))
                .err()
                .expect("lamps are refused");
            assert!(refused.contains(reason), "{refused}");
            assert!(!device.has_output(), "the hub drives no lamps");
            assert!(
                port.writes().is_empty(),
                "nothing is written to an unqualified interface"
            );
        }
    }

    #[test]
    fn a_failed_write_turns_lamp_feedback_off_and_still_darkens_once() {
        let device = super::super::mapped_device().unwrap();
        let port = FakePort {
            fail_from: Some(1),
            ..FakePort::new()
        };
        let mut feedback = Feedback::start(&device, Box::new(port.clone())).unwrap();
        wait_until("the first report is written", || port.writes().len() == 1);
        device.set_led(registry().tag("Sync"), 1, Led::On);
        wait_until("the hub stops driving the lamps", || !device.has_output());
        wait_until("the all-off report is attempted", || {
            port.writes().len() == 3
        });
        assert_eq!(
            port.reports(),
            [
                vec![1, 0, 0, 0, 0],
                vec![1, 0x20, 0, 0, 0],
                vec![1, 0, 0, 0, 0]
            ]
        );
        assert!(feedback.stop(DARK_WAIT));
        assert_eq!(port.writes().len(), 3, "no write after the all-off attempt");
        assert!(device.alive.load(Relaxed), "input keeps running");
    }

    #[test]
    fn closing_does_not_join_a_stalled_translator_before_darkening() {
        let device = super::super::mapped_device().unwrap();
        let port = FakePort::new();
        let mut feedback = Feedback::start(&device, Box::new(port.clone())).unwrap();
        wait_until("the initial frame is written", || port.writes().len() == 1);

        // Delay the translator's exit, not the all-off write. A blocking join
        // would consume the channel timeout and lose the receiver before send.
        let worker = feedback.translator.take().unwrap();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let (done, finished) = std::sync::mpsc::channel();
        let shared = Arc::clone(&feedback.shared);
        feedback.translator = Some(std::thread::spawn(move || {
            worker.join().unwrap();
            if gate.recv_timeout(Duration::from_secs(5)).is_ok() {
                shared.apply([0xb1, 0x07, 127]);
                let _ = done.send(());
            }
        }));
        assert!(feedback.stop(DARK_WAIT));
        assert_eq!(port.reports().last(), Some(&DARK_LAMPS.to_vec()));
        let closed = feedback.frame();
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            feedback.frame(),
            closed,
            "a late packet changed a stopped frame"
        );
        assert_eq!(port.writes().len(), 2);
    }

    #[test]
    fn a_slow_write_never_holds_up_the_hub_and_closing_is_bounded() {
        let device = super::super::mapped_device().unwrap();
        let port = FakePort {
            delay: Duration::from_millis(400),
            ..FakePort::new()
        };
        let mut feedback = Feedback::start(&device, Box::new(port.clone())).unwrap();
        wait_until("the first report is being written", || port.started() == 1);
        let sent = Instant::now();
        device.set_led(registry().tag("Sync"), 1, Led::On);
        assert!(
            sent.elapsed() < Duration::from_millis(100),
            "set_led waited for the write"
        );
        let closing = Instant::now();
        assert!(
            !feedback.stop(DARK_WAIT),
            "the writer is still inside a 400 ms write"
        );
        let waited = closing.elapsed();
        assert!(
            waited >= DARK_WAIT && waited < DARK_WAIT + Duration::from_millis(150),
            "{waited:?}"
        );
        assert!(
            !feedback.stop(Duration::ZERO),
            "a detached writer is still draining"
        );
        // The writer finishes on its own: its report in progress, then all off.
        wait_until("the writer finishes", || {
            feedback.shared.state.lock().finished
        });
        assert!(feedback.stop(Duration::ZERO));
        assert_eq!(port.reports(), [DARK_LAMPS.to_vec(), DARK_LAMPS.to_vec()]);
    }
}
