//! Rehearse the exact manual qualification sequence without a physical port in tests.
use super::lamps::{self, Frame, LampPort};
use super::{lamp_report, DARK_LAMPS, LAMP_DECK_GAP, LAMP_GAP, LAMP_HOLD, LAMP_PROBE};
use anyhow::{Context, Result};
use std::io::Write;
use std::time::Duration;

struct DarkOnError<'a>(Option<&'a dyn LampPort>);

impl Drop for DarkOnError<'_> {
    fn drop(&mut self) {
        if let Some(port) = self.0 {
            let _ = port.write(&DARK_LAMPS);
        }
    }
}

fn send(port: &dyn LampPort, out: &mut impl Write, label: &str, frame: Frame) -> Result<()> {
    writeln!(out, "{label} · {frame:02x?}")?;
    out.flush()?;
    let count = lamps::write_report(port, &frame)
        .with_context(|| format!("Rmx lamp probe failed at {label}"))?;
    writeln!(out, "  HID write returned {count}")?;
    out.flush()?;
    Ok(())
}

pub(super) fn cycle(
    port: &dyn LampPort,
    out: &mut impl Write,
    mut sleep: impl FnMut(Duration),
) -> Result<()> {
    lamps::qualify(port).map_err(anyhow::Error::msg)?;
    let mut cleanup = DarkOnError(Some(port));
    send(port, out, "All off", DARK_LAMPS)?;
    writeln!(
        out,
        "Each lamp lights for 3 s with a 1 s dark gap. Check both decks visually."
    )?;
    for (index, (label, _, byte, bit)) in LAMP_PROBE.into_iter().enumerate() {
        if index == 5 {
            writeln!(out, "Deck 1 complete · Deck 2 starts in 3 s")?;
            out.flush()?;
            sleep(LAMP_DECK_GAP);
        }
        send(port, out, label, lamp_report(byte, bit))?;
        sleep(LAMP_HOLD);
        send(port, out, "All off", DARK_LAMPS)?;
        sleep(LAMP_GAP);
    }
    send(port, out, "Final all off", DARK_LAMPS)?;
    cleanup.0 = None;
    writeln!(
        out,
        "Lamp probe complete · confirm the ten labels and final darkness visually."
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::lamp_identity;
    use super::super::lamps::fake::{FakePort, RMX_DESCRIPTOR};
    use super::*;

    #[test]
    fn only_the_original_rmx_on_confirmed_interface_five_can_drive_lamps() {
        assert!(lamp_identity(0x06f8, 0xb101, 5));
        assert!(!lamp_identity(0x06f8, 0xb102, 5));
        assert!(!lamp_identity(0x1234, 0xb101, 5));
        for interface in [-1, 0, 4, 6] {
            assert!(!lamp_identity(0x06f8, 0xb101, interface));
        }
    }

    #[test]
    fn no_initial_or_cleanup_write_for_a_partial_or_ambiguous_descriptor() {
        let mut padded = RMX_DESCRIPTOR.to_vec();
        padded[23] |= 1; // Output is constant.
        let mut extra = RMX_DESCRIPTOR.to_vec();
        extra.splice(24..24, [0x91, 0x02]); // A second four bytes in the same report.
        for descriptor in [
            padded,
            extra,
            RMX_DESCRIPTOR[..24].to_vec(),
            [RMX_DESCRIPTOR, &[0x95]].concat(),
        ] {
            let port = FakePort {
                descriptor: Some(descriptor),
                ..FakePort::new()
            };
            assert!(cycle(&port, &mut Vec::new(), |_| panic!("unexpected wait")).is_err());
            assert!(port.reports().is_empty());
        }
    }

    #[test]
    fn a_valid_prefix_at_the_read_limit_does_not_qualify_a_truncated_descriptor() {
        // Pad with Logical Minimum items so the first 4096 bytes end at a
        // valid collection boundary. The next collection extends report ID 1.
        let mut descriptor = vec![0x16, 0, 0];
        while descriptor.len() + RMX_DESCRIPTOR.len() < 4096 {
            descriptor.extend_from_slice(&[0x15, 0]);
        }
        descriptor.extend_from_slice(RMX_DESCRIPTOR);
        assert_eq!(descriptor.len(), 4096);
        let mut port = FakePort {
            descriptor: Some(descriptor),
            ..FakePort::new()
        };
        lamps::qualify(&port).unwrap();
        port.descriptor
            .as_mut()
            .unwrap()
            .extend_from_slice(RMX_DESCRIPTOR);
        assert!(cycle(&port, &mut Vec::new(), |_| panic!("unexpected wait")).is_err());
        assert!(port.reports().is_empty());
    }

    #[test]
    fn ten_labelled_writes_have_dark_gaps_and_a_final_off_report() {
        let port = FakePort::new();
        let mut log = Vec::new();
        let mut waits = Vec::new();
        cycle(&port, &mut log, |time| waits.push(time)).unwrap();
        let reports = port.reports();
        assert_eq!(reports.len(), 22);
        assert_eq!(reports[0], DARK_LAMPS);
        assert_eq!(reports[21], DARK_LAMPS);
        let log = String::from_utf8(log).unwrap();
        assert_eq!(log.matches("HID write returned 5").count(), reports.len());
        assert_eq!(waits.remove(10), LAMP_DECK_GAP);
        for (i, (label, _, byte, bit)) in LAMP_PROBE.into_iter().enumerate() {
            let frame = lamp_report(byte, bit);
            assert_eq!(reports[1 + 2 * i], frame);
            assert_eq!(reports[2 + 2 * i], DARK_LAMPS);
            assert!(log.contains(&format!("{label} · {frame:02x?}")));
        }
        assert_eq!(waits, [LAMP_HOLD, LAMP_GAP].repeat(10));
    }

    #[test]
    fn every_failed_probe_write_attempts_darkness_and_stops() {
        for index in 0..22 {
            let port = FakePort {
                fail_from: Some(index),
                ..FakePort::new()
            };
            assert!(cycle(&port, &mut Vec::new(), |_| {}).is_err());
            let reports = port.reports();
            assert_eq!(reports.len(), index + 2);
            assert_eq!(reports.last().unwrap(), &DARK_LAMPS);
        }
    }
}
