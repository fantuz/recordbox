//! RX3 USB Link Export uses a MIDI output alongside the USB network adapter.
//! Only the explicitly started computer-source session can own this worker.

use super::{err, Output, READY_WAIT};
use crate::midi::Hub;
use midir::{MidiOutput, MidiOutputPort};
use std::{
    io,
    process::ChildStdin,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

// Wire evidence for command 0x50 and its refresh interval from chrisle/rbxport
// cbca3116a7c9b08695f6bf2929f2bf0c6cd8cc2e, src-tauri/src/rx3_link.rs.
const ACTIVATE: [u8; 12] = [0xf0, 0, 0x40, 5, 0, 0, 3, 0x0d, 0, 0x50, 1, 0xf7];
const REFRESH: Duration = Duration::from_millis(200);

fn rx3_output(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    let label = upper
        .strip_prefix("MIDIOUT (")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&upper);
    if label.starts_with("MIDIIN") {
        return false;
    }
    crate::midi_csv::imported_model(label) == Some("XDJ-RX3")
        || matches!(
            label,
            "XDJ-RX3 MIDI 1"
                | "XDJ-RX3 XDJ-RX3 MIDI"
                | "PIONEER DJ XDJ RX3 MIDI"
                | "XDJRX3"
                | "XDJRX3 PORT 1"
        )
}

fn unique_port<P>(ports: impl Iterator<Item = (P, String)>) -> io::Result<(P, String)> {
    let mut matches = ports.filter(|(_, name)| rx3_output(name));
    let one = matches.next().ok_or_else(|| {
        err("No XDJ-RX3 MIDI output found. Connect the rear USB-B cable and check the driver.")
    })?;
    if matches.next().is_some() {
        return Err(err(
            "Multiple RX3 MIDI outputs found. Connect just one RX3.",
        ));
    }
    Ok(one)
}

fn find_port() -> io::Result<(MidiOutput, MidiOutputPort, String)> {
    let output = MidiOutput::new("Recordbox Link Export")
        .map_err(|e| err(format!("Couldn’t inspect MIDI outputs. {e}")))?;
    let (port, name) = unique_port(output.ports().into_iter().filter_map(|port| {
        let name = output.port_name(&port).ok()?;
        Some((port, name))
    }))?;
    Ok((output, port, name))
}

pub(super) enum Signal {
    Ready,
    Stop,
}

pub(super) struct Target {
    name: String,
    id: String,
    hub: Arc<Hub>,
}

impl Target {
    /// Fail before launching a network service if the MIDI endpoint is missing
    /// or ambiguous. Do not open a connection or send anything at this point.
    pub(super) fn detect(hub: Option<&Arc<Hub>>) -> io::Result<Self> {
        let hub = hub.ok_or_else(|| err("Enable MIDI before starting RX3 USB Link Export."))?;
        if !hub.link_output_enabled() {
            return Err(err("MIDI output is disabled for this session."));
        }
        let (_, port, name) = find_port()?;
        Ok(Self {
            name,
            id: port.id(),
            hub: Arc::clone(hub),
        })
    }

    pub(super) fn start(
        self,
        stdin: ChildStdin,
        status: Arc<Mutex<Output>>,
    ) -> io::Result<mpsc::Sender<Signal>> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("rx3-link-export".into())
            .spawn(move || {
                let result = run(&rx, &status, || {
                    let claim = self
                        .hub
                        .claim_link_output(self.name.clone(), self.id.clone())?;
                    // A hotplug or a second RX3 during startup must never
                    // silently redirect the lease to a different port.
                    let (output, port, name) = find_port()?;
                    if port.id() != self.id || name != self.name {
                        return Err(err("The RX3 MIDI output changed. Start sharing again."));
                    }
                    let connection = output
                        .connect(&port, "Recordbox RX3 USB Link Export")
                        .map_err(|e| err(format!("Couldn’t open the RX3 MIDI output. {e}")))?;
                    // Release the OS handle before making the port available
                    // to the controller's regular lamp worker.
                    let mut active = (connection, claim);
                    Ok(move |bytes: &[u8]| {
                        let (connection, _claim) = &mut active;
                        connection
                            .send(bytes)
                            .map_err(|e| err(format!("RX3 MIDI send failed. {e}")))
                    })
                });
                if let Err(e) = result {
                    if let Ok(mut out) = status.lock() {
                        out.failure = Some(e.to_string());
                    }
                }
                // Also stop the helper on a MIDI fault while the UI is hidden.
                drop(stdin);
                self.hub.retry_midi_ports();
            })?;
        Ok(tx)
    }
}

fn run<F>(
    rx: &mpsc::Receiver<Signal>,
    status: &Mutex<Output>,
    connect: impl FnOnce() -> io::Result<F>,
) -> io::Result<()>
where
    F: FnMut(&[u8]) -> io::Result<()>,
{
    match rx.recv_timeout(READY_WAIT) {
        Ok(Signal::Ready) => {}
        Ok(Signal::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            return Err(err("The USB Link Export helper didn’t become ready."));
        }
    }
    if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        return Ok(());
    }
    let mut send = connect()?;
    while matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        send(&ACTIVATE)?;
        if let Ok(mut out) = status.lock() {
            out.ready = true;
        }
        if !matches!(
            rx.recv_timeout(REFRESH),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_one_primary_rx3_output_only() {
        for name in [
            "MIDIOUT (XDJ-RX3)",
            "Pioneer DJ XDJ-RX3 MIDI",
            "XDJ-RX3:XDJ-RX3 MIDI 1 24:0",
            "XDJRX3 Port 1",
        ] {
            assert!(rx3_output(name), "{name}");
        }
        for name in [
            "Virtual XDJ-RX3",
            "XDJ-RX30",
            "XDJ-RX2",
            "XDJ-XZ (1)",
            "Pioneer DJ XDJ-XZ",
            "AlphaTheta XDJ-AZ MIDI",
            "Pioneer DJ OPUS-QUAD",
            "Numark Mixstream Pro",
            "XDJ-RX3:XDJ-RX3 MIDI 2 24:1",
            "MIDIIN (XDJ-RX3)",
            "MIDIOUT2 (XDJ-RX3)",
        ] {
            assert!(!rx3_output(name), "{name}");
        }
        let ports = ["Other", "XDJ-RX3", "XDJ-RX3"].map(String::from);
        assert!(unique_port(ports.iter().take(1).cloned().enumerate()).is_err());
        assert_eq!(
            unique_port(ports.iter().take(2).cloned().enumerate())
                .unwrap()
                .0,
            1
        );
        assert!(unique_port(ports.into_iter().enumerate()).is_err());
    }

    #[test]
    fn no_connection_before_readiness_and_no_send_after_stop() {
        let status = Mutex::new(Output::default());
        let (tx, rx) = mpsc::channel();
        tx.send(Signal::Stop).unwrap();
        run::<fn(&[u8]) -> io::Result<()>>(&rx, &status, || panic!("opened before ready")).unwrap();
        tx.send(Signal::Ready).unwrap();
        tx.send(Signal::Stop).unwrap();
        run::<fn(&[u8]) -> io::Result<()>>(&rx, &status, || panic!("opened after stop")).unwrap();
        tx.send(Signal::Ready).unwrap();
        run(&rx, &status, || {
            tx.send(Signal::Stop).unwrap();
            Ok(|_: &[u8]| panic!("sent after stop"))
        })
        .unwrap();
        assert!(!status.lock().unwrap().ready);
    }

    #[test]
    fn activation_repeats_until_stopped_and_propagates_send_errors() {
        let status = Mutex::new(Output::default());
        let (tx, rx) = mpsc::channel();
        tx.send(Signal::Ready).unwrap();
        let mut sends = 0;
        run(&rx, &status, || {
            Ok(|bytes: &[u8]| {
                assert_eq!(bytes, &[240, 0, 64, 5, 0, 0, 3, 13, 0, 80, 1, 247]);
                sends += 1;
                if sends == 2 {
                    tx.send(Signal::Stop).unwrap();
                }
                Ok(())
            })
        })
        .unwrap();
        assert_eq!(sends, 2);
        assert_eq!(REFRESH, Duration::from_millis(200));
        assert!(status.lock().unwrap().ready);
        let status = Mutex::new(Output::default());
        tx.send(Signal::Ready).unwrap();
        let failure = run(&rx, &status, || Ok(|_: &[u8]| Err(err("unplugged")))).unwrap_err();
        assert_eq!(failure.to_string(), "unplugged");
        assert!(!status.lock().unwrap().ready);
    }
}
