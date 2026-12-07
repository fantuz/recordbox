//! Use normal Windows window-pointer events, not a second stream of raw mouse reports.
//! Winit registers raw mouse and keyboard input before eframe creates the app. Both
//! eframe renderers request another full redraw on raw movement over the window.
//! Recordbox uses window coordinates for mouse interactions and does not consume raw
//! deltas. Removing just the mouse registration avoids queuing those reports at all.

use std::{io, mem, ptr};
use windows_sys::Win32::UI::Input::{RegisterRawInputDevices, RAWINPUTDEVICE, RIDEV_REMOVE};

// HID Generic Desktop / Mouse, not the keyboard or a controller's HID interface.
const GENERIC_DESKTOP: u16 = 0x01;
const MOUSE: u16 = 0x02;

fn mouse_registration(flags: u32) -> RAWINPUTDEVICE {
    RAWINPUTDEVICE {
        usUsagePage: GENERIC_DESKTOP,
        usUsage: MOUSE,
        dwFlags: flags,
        hwndTarget: ptr::null_mut(),
    }
}

fn set_registration(device: &RAWINPUTDEVICE) -> io::Result<()> {
    // SAFETY: one initialized RAWINPUTDEVICE, with the exact native size. The target
    // is null, as Windows requires when removing a registration.
    let registered =
        unsafe { RegisterRawInputDevices(device, 1, mem::size_of::<RAWINPUTDEVICE>() as u32) };
    if registered == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Run on the GUI thread after winit registers its own raw input.
pub fn configure() {
    if std::env::var_os("RECORDBOX_RAW_MOUSE").is_some_and(|v| v == "1") {
        crate::applog::info(
            "pointer: keeping raw mouse reports for comparison (RECORDBOX_RAW_MOUSE=1)",
        );
        return;
    }
    match set_registration(&mouse_registration(RIDEV_REMOVE)) {
        Ok(()) => crate::applog::info(
            "pointer: using normal Windows pointer events without duplicate raw mouse reports",
        ),
        Err(error) => crate::applog::warn(format!(
            "pointer: could not unsubscribe from raw mouse reports: {error}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::GetRegisteredRawInputDevices;

    fn registered() -> Vec<(u16, u16)> {
        let size = mem::size_of::<RAWINPUTDEVICE>() as u32;
        // This test registers only the mouse and keyboard in its own test process.
        let mut devices = [mouse_registration(0); 16];
        let mut count = devices.len() as u32;
        // SAFETY: Windows can write at most count initialized slots.
        let read = unsafe { GetRegisteredRawInputDevices(devices.as_mut_ptr(), &mut count, size) };
        assert_ne!(read, u32::MAX, "{}", io::Error::last_os_error());
        devices[..read as usize]
            .iter()
            .map(|device| (device.usUsagePage, device.usUsage))
            .collect()
    }

    #[test]
    fn removing_raw_mouse_leaves_raw_keyboard_registered() {
        // No winit window is needed. Unfocused registrations have a null target;
        // this test process does not need to receive either stream.
        let mut keyboard = mouse_registration(0);
        keyboard.usUsage = 0x06;
        struct Cleanup(RAWINPUTDEVICE);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                self.0.dwFlags = RIDEV_REMOVE;
                let _ = set_registration(&self.0);
            }
        }
        let _keyboard = Cleanup(keyboard);
        let _mouse = Cleanup(mouse_registration(0));
        set_registration(&keyboard).unwrap();
        set_registration(&mouse_registration(0)).unwrap();
        let mouse_usage = (GENERIC_DESKTOP, MOUSE);
        let keyboard_usage = (GENERIC_DESKTOP, 0x06);
        let before = registered();
        assert!(before.contains(&mouse_usage) && before.contains(&keyboard_usage));
        set_registration(&mouse_registration(RIDEV_REMOVE)).unwrap();
        let after = registered();
        assert!(!after.contains(&mouse_usage) && after.contains(&keyboard_usage));
    }
}
