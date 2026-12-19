//! Continuous lamp feedback for the original Rmx in direct HID mode (#195).
//!
//! The hub drives the ten steady lamps through the built-in map's output rows, exactly as it
//! drives the MIDI profile: Play, Cue, headphone cue, Sync and Beat Lock on both decks. The
//! original Rmx has no loop or hot cue lamps in its published Output report.
//!
//! Threads: the UI frame and the meter worker queue `B1 cc value` packets with `set_led`. A lamp
//! worker applies them, and the 50 ms blink tick, to one cached frame in memory. The HID reader,
//! the only owner of the handle, writes the latest frame when it differs from the last one
//! written, at most once per [`LAMP_INTERVAL`]. The audio callback is not involved.
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{DARK_LAMPS, INPUT_ID, LAMP_PROBE, LAMP_REPORT_SIZE};
use crate::midi::{ports, Device};

/// The shortest gap between two lamp writes (40 Hz, inside the 30–60 Hz feedback budget).
pub(super) const LAMP_INTERVAL: Duration = Duration::from_millis(25);
/// The built-in map's lamp rows are CCs on MIDI channel 2.
const LAMP_STATUS: u8 = 0xb1;

pub(super) type Frame = [u8; LAMP_REPORT_SIZE];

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
}

/// Lamp feedback for one connection: the hub's output link, the lamp worker and the write
/// cadence. Stopping, or dropping, closes the link and joins the worker.
pub(super) struct Feedback {
    device: Arc<Device>,
    lamps: Arc<Mutex<Lamps>>,
    cadence: Cadence,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Feedback {
    /// Open the device's output link so the hub drives its lamps, and start the lamp worker.
    pub(super) fn start(device: &Arc<Device>) -> Result<Self> {
        let lamps = Arc::new(Mutex::new(Lamps::default()));
        device.seed_output(ports::Endpoint {
            name: device.name.clone(),
            id: INPUT_ID.into(),
        });
        let worker = {
            let (device, lamps) = (device.clone(), lamps.clone());
            std::thread::Builder::new()
                .name("rmx-hid lamps".into())
                .spawn(move || {
                    crate::live_env::raise_control_priority();
                    // In-memory updates only, without wire pacing: the reader writes the latest
                    // frame at its own cadence.
                    device.run_output_with_pacing(
                        |packet| {
                            lamps.lock().apply(*packet);
                            Ok(())
                        },
                        |_| {},
                    );
                    device.output_closed();
                })
        };
        match worker {
            Ok(worker) => Ok(Self {
                device: device.clone(),
                lamps,
                cadence: Cadence::default(),
                worker: Some(worker),
            }),
            Err(error) => {
                device.output_closed();
                Err(error).context("Could not start the Rmx lamp worker")
            }
        }
    }

    /// The frame the hub has set so far.
    #[cfg(test)]
    fn frame(&self) -> Frame {
        self.lamps.lock().frame()
    }

    /// Write the latest frame when it changed and the interval has passed. Only the thread that
    /// owns the HID handle calls this.
    pub(super) fn poll(
        &mut self,
        now: Instant,
        write: impl FnOnce(&Frame) -> Result<()>,
    ) -> Result<()> {
        let frame = self.lamps.lock().frame();
        match self.cadence.take(frame, now) {
            Some(frame) => write(&frame),
            None => Ok(()),
        }
    }

    /// Close the output link and join the worker. Safe to call more than once.
    pub(super) fn stop(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        // The link changes under the output lock, so the worker cannot miss this wake-up.
        self.device.output_closed();
        self.device.out_cv.notify_all();
        let _ = worker.join();
    }
}

impl Drop for Feedback {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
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
        // The first poll darkens lamps a previous session may have left lit.
        assert_eq!(cadence.take(lamps.frame(), start), Some([1, 0, 0, 0, 0]));
        assert_eq!(
            cadence.take(lamps.frame(), start + LAMP_INTERVAL * 4),
            None,
            "unchanged"
        );

        let t = start + LAMP_INTERVAL * 4;
        lamps.apply([0xb1, 0x0b, 127]);
        assert_eq!(cadence.take(lamps.frame(), t), Some([1, 0x02, 0, 0, 0]));
        // Two changes inside the interval: nothing now, then only the latest state.
        lamps.apply([0xb1, 0x0c, 127]);
        assert_eq!(
            cadence.take(lamps.frame(), t + Duration::from_millis(1)),
            None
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
        assert_eq!(cadence.take(lamps.frame(), t + LAMP_INTERVAL * 2), None);

        // Translation and pacing never touch the heap.
        let (frame, heap) = crate::rt_guard::forbid_alloc(|| {
            lamps.apply([0xb1, 0x23, 127]);
            cadence.take(lamps.frame(), t + LAMP_INTERVAL * 3)
        });
        assert_eq!((frame, heap), (Some([1, 0x04, 0x02, 0, 0]), 0));
    }

    fn wait_for(feedback: &Feedback, expected: Frame) {
        let start = Instant::now();
        while feedback.frame() != expected {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "lamp frame {:02x?}, expected {expected:02x?}",
                feedback.frame()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn deck_state_from_the_hub_reaches_the_report_bytes_through_the_lamp_worker() {
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        let device = super::super::mapped_device().unwrap();
        assert!(!device.has_output());
        let mut feedback = Feedback::start(&device).unwrap();
        assert!(
            device.has_output(),
            "the hub sends feedback only to an open output"
        );
        hub.devices.lock().push(device.clone());
        let reg = registry();
        let mut written = Vec::new();
        let mut write = |frame: &Frame| {
            written.push(*frame);
            Ok(())
        };
        let start = Instant::now();
        feedback.poll(start, &mut write).unwrap();

        // Engine transport: deck 1 plays, deck 2 waits at its cue.
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::On, Led::On));
        Hub::send_transport_leds(&[device.clone()], 1, 0, (Led::Off, Led::On));
        device.set_led(reg.tag("Sync"), 1, Led::On);
        device.set_led(reg.tag("MasterTempo"), 2, Led::On);
        device.set_led(reg.tag("HeadphoneCue"), 2, Led::On);
        wait_for(&feedback, [1, 0x26, 0x8c, 0, 0]);
        feedback.poll(start + LAMP_INTERVAL, &mut write).unwrap();
        device.set_led(reg.tag("Sync"), 1, Led::Off);
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::Off, Led::Off));
        wait_for(&feedback, [1, 0, 0x8c, 0, 0]);
        feedback
            .poll(start + LAMP_INTERVAL * 2, &mut write)
            .unwrap();
        assert_eq!(
            written,
            [[1, 0, 0, 0, 0], [1, 0x26, 0x8c, 0, 0], [1, 0, 0x8c, 0, 0]]
        );

        // A paused deck's Play lamp blinks from the worker's 50 ms tick.
        Hub::send_transport_leds(&[device.clone()], 0, 0, (Led::BlinkMs(200), Led::Off));
        wait_for(&feedback, [1, 0x02, 0x8c, 0, 0]);
        wait_for(&feedback, [1, 0, 0x8c, 0, 0]);

        feedback.stop();
        assert!(!device.has_output());
        assert!(feedback.worker.is_none());
        feedback.stop();
        assert!(
            device.alive.load(Relaxed),
            "stopping lamps keeps the input connected"
        );
    }

    #[test]
    fn a_failed_write_is_returned_to_the_reader() {
        let device = super::super::mapped_device().unwrap();
        let mut feedback = Feedback::start(&device).unwrap();
        let error = feedback
            .poll(Instant::now(), |_| anyhow::bail!("unplugged"))
            .unwrap_err();
        assert_eq!(error.to_string(), "unplugged");
        drop(feedback);
        assert!(!device.has_output());
    }
}
