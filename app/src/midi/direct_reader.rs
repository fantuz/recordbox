//! Lifecycle shared by the direct HID and USB readers. The worker owns its
//! transport, and holds no strong hub reference across an I/O wait.
use std::sync::{atomic::Ordering::Relaxed, Arc, Weak};

use super::{reader_retry::Retry, wake, Device, Hub, UiEvent};

pub(super) fn start<T>(
    hub: &Arc<Hub>,
    thread_name: &'static str,
    label: &'static str,
    open: fn() -> anyhow::Result<T>,
    run: fn(&Weak<Hub>, T) -> anyhow::Result<()>,
) where
    T: 'static,
{
    let hub = Arc::downgrade(hub);
    let result = std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            crate::live_env::raise_control_priority();
            let mut last_error = String::new();
            let mut retry = Retry::default();
            while hub.strong_count() != 0 {
                let result = open().and_then(|handle| {
                    retry.connected();
                    run(&hub, handle)
                });
                match result {
                    Ok(()) => last_error.clear(),
                    Err(error) => {
                        let detail = format!("{error:#}");
                        if detail != last_error {
                            warn(label, &detail);
                            last_error = detail;
                        }
                    }
                }
                if hub.strong_count() != 0 {
                    std::thread::sleep(retry.delay());
                }
            }
        });
    if let Err(error) = result {
        warn(label, &format!("Could not start reader: {error}"));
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
