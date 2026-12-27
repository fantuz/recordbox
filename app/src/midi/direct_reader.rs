//! Lifecycle shared by the direct HID and USB readers. The worker owns its
//! transport, and holds no strong hub reference across an I/O wait.
use parking_lot::Mutex;
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc, Weak,
};

use super::{reader_retry::Retry, wake, Device, Hub, UiEvent};

/// Darkens a direct controller's lamps at quit (#195). The reader threads are detached and
/// outlive the window, so their own cleanup can come too late.
pub(crate) trait OutputShutdown: Send + Sync {
    /// Ask for the final all-off report and wait up to `timeout`. True once it was attempted.
    fn shutdown(&self, timeout: std::time::Duration) -> bool;
}

/// One worker per transport, even if a switch is toggled during a blocking read.
/// An odd revision enables the transport. A quick off/on still retires the old
/// USB handle and its held controls before opening a new one.
#[derive(Default)]
pub(crate) struct Control {
    revision: AtomicU64,
    worker: Mutex<Option<std::thread::Thread>>,
    error: Mutex<Option<String>>,
    /// The active writer owns this slot through its final all-off attempt, even
    /// if the reader has already detached. Also serializes revision changes.
    pub(super) output_shutdown: Mutex<Option<Arc<dyn OutputShutdown>>>,
}

impl Control {
    pub(crate) fn enabled(&self) -> bool {
        self.revision.load(Relaxed) % 2 == 1
    }

    pub(crate) fn status(&self, connected: bool) -> String {
        if !self.enabled() {
            return "Off".into();
        }
        if connected {
            return "Connected".into();
        }
        self.error
            .lock()
            .clone()
            .unwrap_or_else(|| "Searching…".into())
    }

    fn set(&self, on: bool) -> bool {
        self.set_with_hook(on).0
    }

    fn set_with_hook(&self, on: bool) -> (bool, Option<Arc<dyn OutputShutdown>>) {
        // Either a writer has published its hook or its session will see the
        // new revision. Release the lock before waking workers or waiting.
        let hook = {
            let hook = self.output_shutdown.lock();
            if self.enabled() == on {
                return (false, hook.clone());
            }
            self.revision.fetch_add(1, Relaxed);
            hook.clone()
        };
        *self.error.lock() = None;
        if let Some(thread) = self.worker.lock().as_ref() {
            thread.unpark();
        }
        (true, hook)
    }

    #[cfg(all(test, feature = "rmx-hid"))]
    pub(super) fn test_session(self: &Arc<Self>) -> Session<'_> {
        self.set(true);
        Session(self, self.revision.load(Relaxed))
    }
}

pub(super) struct Session<'a>(&'a Arc<Control>, u64);

impl Session<'_> {
    pub(super) fn active(&self) -> bool {
        self.0.revision.load(Relaxed) == self.1
    }

    #[cfg(feature = "rmx-hid")]
    pub(super) fn output_busy(&self) -> bool {
        self.0.output_shutdown.lock().is_some()
    }

    #[cfg(feature = "rmx-hid")]
    pub(super) fn claim_output(
        &self,
        hook: Arc<dyn OutputShutdown>,
    ) -> Result<OutputLease, String> {
        let mut slot = self.0.output_shutdown.lock();
        if !self.active() {
            return Err("the reader session ended".into());
        }
        if slot.is_some() {
            return Err("the previous lamp writer is still stopping".into());
        }
        *slot = Some(hook);
        Ok(OutputLease(self.0.clone()))
    }
}

/// Owned by the writer thread. Dropping a timed-out reader cannot free its slot.
#[cfg(feature = "rmx-hid")]
pub(super) struct OutputLease(Arc<Control>);

#[cfg(feature = "rmx-hid")]
impl Drop for OutputLease {
    fn drop(&mut self) {
        *self.0.output_shutdown.lock() = None;
    }
}

impl Hub {
    #[cfg(feature = "rmx-hid")]
    pub(crate) fn rmx_status(&self) -> String {
        self.rmx.status(
            self.devices
                .lock()
                .iter()
                .any(|d| super::rmx_hid::is_device(d)),
        )
    }

    #[cfg(feature = "x1-usb")]
    pub(crate) fn x1_status(&self) -> String {
        self.x1.status(
            self.devices
                .lock()
                .iter()
                .any(|d| super::x1_usb::is_device(d)),
        )
    }

    /// At quit: stop the Rmx reader and give its lamps up to `timeout` for a final all-off
    /// report. True when there was nothing to darken or the report was attempted in time.
    pub(crate) fn shutdown_direct(&self, timeout: std::time::Duration) -> bool {
        #[cfg(feature = "rmx-hid")]
        {
            let (_, hook) = self.rmx.set_with_hook(false);
            if let Some(hook) = hook {
                return hook.shutdown(timeout);
            }
        }
        let _ = timeout;
        true
    }

    pub(crate) fn configure_direct(self: &Arc<Self>, prefs: &super::MidiPrefs) {
        // Scripted runs and diagnostics own only their designated input.
        if self.only.lock().is_some() {
            return;
        }
        #[cfg(feature = "rmx-hid")]
        if self.rmx.set(prefs.rmx_hid || super::rmx_hid::requested()) {
            self.retry_midi_ports();
            if self.rmx.enabled() {
                super::rmx_hid::start(self);
            }
        }
        #[cfg(feature = "x1-usb")]
        if self.x1.set(prefs.x1_usb || super::x1_usb::requested()) && self.x1.enabled() {
            super::x1_usb::start(self);
        }
    }
}

pub(super) fn start<T>(
    hub: &Arc<Hub>,
    control: &Arc<Control>,
    thread_name: &'static str,
    label: &'static str,
    open: fn() -> anyhow::Result<T>,
    run: fn(&Weak<Hub>, T, &Session<'_>) -> anyhow::Result<()>,
) where
    T: 'static,
{
    let mut worker = control.worker.lock();
    if worker.is_some() {
        return;
    }
    let state = control.clone();
    let hub = Arc::downgrade(hub);
    let result = std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            crate::live_env::raise_control_priority();
            let mut last_error = String::new();
            let mut retry = Retry::default();
            while hub.strong_count() != 0 {
                let session = Session(&state, state.revision.load(Relaxed));
                if session.1 % 2 == 0 {
                    retry.connected();
                    std::thread::park_timeout(std::time::Duration::from_secs(1));
                    continue;
                }
                let result = open().and_then(|handle| {
                    if !session.active() {
                        return Ok(());
                    }
                    retry.connected();
                    *state.error.lock() = None;
                    run(&hub, handle, &session)
                });
                if !session.active() {
                    continue;
                }
                match result {
                    Ok(()) => last_error.clear(),
                    Err(error) => {
                        let detail = format!("{error:#}");
                        *state.error.lock() = Some(detail.clone());
                        if detail != last_error {
                            warn(label, &detail);
                            last_error = detail;
                        }
                    }
                }
                if hub.strong_count() != 0 {
                    std::thread::park_timeout(retry.delay());
                }
            }
        });
    match result {
        Ok(handle) => *worker = Some(handle.thread().clone()),
        Err(error) => {
            let detail = format!("Could not start reader: {error}");
            warn(label, &detail);
            *control.error.lock() = Some(detail);
        }
    }
}

fn warn(label: &str, detail: &str) {
    eprintln!("{label}: {detail}");
    crate::applog::try_info(format!("{label}: reader error: {detail}"));
}

fn notify(hub: &Hub, removed: Vec<String>) {
    let paused = hub.paused_input_names.lock().clone();
    hub.deliver_ui(UiEvent::Ports { removed, paused }, wake::Priority::Urgent);
}

/// Release held controls on all exits, including a read error or early return.
pub(super) struct Registration<'a> {
    hub: &'a Weak<Hub>,
    device: &'a Arc<Device>,
    label: &'static str,
}

impl<'a> Registration<'a> {
    pub(super) fn new(hub: &'a Weak<Hub>, device: &'a Arc<Device>, label: &'static str) -> Self {
        if let Some(hub) = hub.upgrade() {
            hub.devices.lock().push(device.clone());
            notify(&hub, Vec::new());
            crate::applog::try_info(format!("{label}: connected"));
        }
        Self { hub, device, label }
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.device.alive.store(false, Relaxed);
        if let Some(hub) = self.hub.upgrade() {
            hub.devices
                .lock()
                .retain(|dev| !Arc::ptr_eq(dev, self.device));
            hub.release_device(self.device);
            notify(&hub, vec![self.device.name.clone()]);
        }
        eprintln!("{}: disconnected", self.label);
        crate::applog::try_info(format!("{}: disconnected", self.label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_settings_are_opt_in_persist_and_cannot_open_a_scripted_session() {
        let mut prefs: super::super::MidiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.rmx_hid && !prefs.x1_usb);
        prefs.rmx_hid = true;
        prefs.x1_usb = true;
        let saved = serde_json::to_vec(&prefs).unwrap();
        let restored = serde_json::from_slice(&saved).unwrap();
        assert_eq!(prefs, restored);
        assert!(super::super::direct_requested(&restored));
        let (hub, _) = Hub::new(Default::default(), Default::default(), false);
        *hub.only.lock() = Some(Vec::new());
        hub.configure_direct(&restored);
        #[cfg(feature = "rmx-hid")]
        assert!(!hub.rmx.enabled());
        #[cfg(feature = "x1-usb")]
        assert!(!hub.x1.enabled());
    }

    #[cfg(feature = "rmx-hid")]
    #[test]
    fn quitting_turns_the_rmx_reader_off_and_bounds_the_lamp_hook() {
        use std::time::Duration;
        struct Hook(Mutex<Option<Duration>>, bool);
        impl OutputShutdown for Hook {
            fn shutdown(&self, timeout: Duration) -> bool {
                *self.0.lock() = Some(timeout);
                self.1
            }
        }
        let (hub, _) = Hub::new(Default::default(), Default::default(), false);
        assert!(
            hub.shutdown_direct(Duration::from_millis(100)),
            "nothing to darken"
        );
        assert!(hub.rmx.set(true));
        let late = Arc::new(Hook(Mutex::new(None), false));
        *hub.rmx.output_shutdown.lock() = Some(late.clone());
        std::thread::scope(|scope| {
            // Stop set(false) between publishing the revision and waking the worker.
            // A reader returning from a read can already observe that revision.
            let worker = hub.rmx.worker.lock();
            let quit = scope.spawn(|| hub.shutdown_direct(Duration::from_millis(100)));
            let start = std::time::Instant::now();
            while hub.rmx.enabled() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "reader still enabled"
                );
                std::thread::yield_now();
            }
            // Simulate the writer releasing its hook before set_with_hook returns.
            *hub.rmx
                .output_shutdown
                .try_lock_for(Duration::from_secs(5))
                .expect("shutdown must release the hook lock before stopping the reader") = None;
            drop(worker);
            assert!(!quit.join().unwrap(), "the lamps did not answer in time");
        });
        assert!(!hub.rmx.enabled(), "the reader is told to stop");
        assert_eq!(*late.0.lock(), Some(Duration::from_millis(100)));
        let prompt = Arc::new(Hook(Mutex::new(None), true));
        *hub.rmx.output_shutdown.lock() = Some(prompt.clone());
        assert!(hub.shutdown_direct(Duration::from_millis(80)));
        assert_eq!(*prompt.0.lock(), Some(Duration::from_millis(80)));
    }

    #[test]
    fn turning_a_reader_off_releases_the_port_and_invalidates_old_sessions() {
        use std::time::Duration;
        let (hub, rx) = Hub::new(Default::default(), Default::default(), false);
        let control = Arc::new(Control::default());
        assert!(control.set(true));
        let session = Session(&control, control.revision.load(Relaxed));
        start(
            &hub,
            &control,
            "mock-reader",
            "Test",
            || Ok(()),
            |weak, _, session| {
                let port = Device::mapped(
                    "Test",
                    "test".into(),
                    super::super::MidiMap::new("Test"),
                    false,
                    None,
                );
                let _registered = Registration::new(weak, &port, "Test");
                while session.active() && weak.strong_count() != 0 {
                    std::thread::park_timeout(Duration::from_millis(20));
                }
                Ok(())
            },
        );
        let wait = Duration::from_secs(5);
        assert!(matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { .. })));
        let port = hub.device("Test").unwrap();
        assert!(control.set(false));
        assert!(
            matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { removed, .. }) if removed == ["Test"])
        );
        assert!(!port.alive.load(Relaxed));
        assert!(hub.devices.lock().is_empty());
        assert!(control.set(true));
        assert!(!session.active());
        assert!(matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { .. })));
        assert!(control.set(false));
    }

    #[test]
    fn direct_registration_cleans_up_only_its_own_port_and_keeps_paused_inputs() {
        let (hub, events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let device = || {
            Device::mapped(
                "Direct",
                "test".into(),
                super::super::MidiMap::new("Direct"),
                false,
                None,
            )
        };
        let first = device();
        let second = device();
        hub.devices.lock().push(first.clone());
        hub.paused_input_names.lock().push("Paused".into());
        {
            let _port = Registration::new(&weak, &second, "Test");
            assert_eq!(hub.devices.lock().len(), 2);
            assert!(
                matches!(events.try_recv(), Ok(UiEvent::Ports { removed, paused })
                if removed.is_empty() && paused == ["Paused"])
            );
        }
        assert!(first.alive.load(Relaxed));
        assert!(!second.alive.load(Relaxed));
        let devices = hub.devices.lock();
        assert_eq!(devices.len(), 1);
        assert!(Arc::ptr_eq(&devices[0], &first));
        assert!(
            matches!(events.try_recv(), Ok(UiEvent::Ports { removed, paused })
            if removed == ["Direct"] && paused == ["Paused"])
        );
    }
}
