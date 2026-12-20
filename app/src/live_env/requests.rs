//! One pending wakeup per worker. A slow session bus or child process must
//! neither queue an unbounded history of mode changes nor lose the final OFF.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub(super) struct Sender {
    mode: Arc<AtomicBool>,
    tx: crossbeam_channel::Sender<()>,
}

pub(super) struct Receiver {
    mode: Arc<AtomicBool>,
    rx: crossbeam_channel::Receiver<()>,
}

pub(super) fn channel() -> (Sender, Receiver) {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let mode = Arc::new(AtomicBool::new(false));
    (
        Sender {
            mode: mode.clone(),
            tx,
        },
        Receiver { mode, rx },
    )
}

impl Sender {
    pub(super) fn send(&self, on: bool) -> Result<(), ()> {
        self.mode.store(on, Ordering::SeqCst);
        match self.tx.try_send(()) {
            Ok(()) | Err(crossbeam_channel::TrySendError::Full(_)) => Ok(()),
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => Err(()),
        }
    }
}

impl Receiver {
    /// A timeout yields None. Disconnect tells the owner to release its hold.
    pub(super) fn wait(&self, timeout: Option<Duration>) -> Result<Option<bool>, ()> {
        if let Some(timeout) = timeout {
            match self.rx.recv_timeout(timeout) {
                Ok(()) => {}
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => return Ok(None),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return Err(()),
            }
        } else {
            self.rx.recv().map_err(|_| ())?;
        }
        Ok(Some(self.mode.load(Ordering::SeqCst)))
    }
}

#[test]
fn slow_worker_observes_the_last_mode_and_disconnect() {
    let (tx, rx) = channel();
    for _ in 0..512 {
        tx.send(true).unwrap();
        tx.send(false).unwrap();
    }
    assert_eq!(rx.rx.len(), 1);
    assert_eq!(rx.wait(None), Ok(Some(false)));
    assert_eq!(rx.wait(Some(Duration::ZERO)), Ok(None));
    drop(tx);
    assert_eq!(rx.wait(None), Err(()));
}
