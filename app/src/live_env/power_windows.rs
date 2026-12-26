//! Windows power throttling and power state in Performance mode (#297).
//!
//! - **No power throttling in Performance mode.** Windows 11 can run a minimised or hidden
//!   window's process in Low QoS (efficiency cores, lower clocks on battery) and ignore its
//!   timer-resolution requests. MMCSS already protects the audio callback; this keeps the
//!   interface and MIDI threads at full speed too. Leaving Performance mode hands the decision
//!   back to Windows.
//! - **The power line:** AC or battery and the battery saver from `GetSystemPowerStatus`, the
//!   active power plan's name, and the effective power mode (the Settings slider and battery
//!   saver together, Windows 10 1809 and later). None of them needs administrator rights.

use super::power_state::{Probe, Snapshot, Source};

/// `PROCESS_POWER_THROTTLING_EXECUTION_SPEED`: efficiency cores and lower clocks (EcoQoS).
const EXECUTION_SPEED: u32 = 0x1;
/// `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`: timer requests ignored while the window
/// is hidden (Windows 11).
const IGNORE_TIMER_RESOLUTION: u32 = 0x4;

#[cfg(windows)]
const _: () = {
    use windows_sys::Win32::System::Threading as t;
    assert!(EXECUTION_SPEED == t::PROCESS_POWER_THROTTLING_EXECUTION_SPEED);
    assert!(IGNORE_TIMER_RESOLUTION == t::PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION);
};

/// The masks of a `PROCESS_POWER_THROTTLING_STATE`. A bit in `control` takes that kind of
/// throttling out of Windows' hands; the same bit in `state` turns it on, clear turns it off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Throttling {
    control: u32,
    state: u32,
}

/// Off for both kinds in Performance mode; otherwise Windows decides (control 0).
fn throttling(performance: bool) -> Throttling {
    if performance {
        Throttling {
            control: EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION,
            state: 0,
        }
    } else {
        Throttling {
            control: 0,
            state: 0,
        }
    }
}

/// Applies the Performance mode setting through `set` and returns the line to log. A Windows
/// that does not know the timer-resolution bit (Windows 10) refuses the pair, so execution
/// speed alone is tried next.
fn apply_throttling(
    performance: bool,
    mut set: impl FnMut(Throttling) -> Result<(), u32>,
) -> String {
    if !performance {
        return match set(throttling(false)) {
            Ok(()) => "Performance mode ended: Windows power throttling back to the system default".into(),
            Err(code) => format!("Performance mode ended: could not hand power throttling back to Windows (error {code})"),
        };
    }
    let Err(first) = set(throttling(true)) else {
        return "Performance mode: Windows power throttling off (execution speed and timer resolution)".into();
    };
    match set(Throttling { control: EXECUTION_SPEED, state: 0 }) {
        Ok(()) => format!(
            "Performance mode: Windows power throttling off (execution speed only; timer resolution refused, error {first})"
        ),
        Err(code) => format!("Performance mode: Windows refused to turn power throttling off (error {code})"),
    }
}

/// AC or battery from `SYSTEM_POWER_STATUS`: `ACLineStatus` 0 offline, 1 online, 255 unknown;
/// `BatteryFlag` 128 no system battery, 255 unknown; `BatteryLifePercent` 255 unknown.
fn source(ac_line: u8, battery_flag: u8, percent: u8) -> Source {
    const NO_BATTERY: u8 = 128;
    const UNKNOWN: u8 = 255;
    let no_battery = battery_flag != UNKNOWN && battery_flag & NO_BATTERY != 0;
    match (ac_line, no_battery) {
        (0, true) => Source::Unknown,
        (_, true) => Source::NoBattery,
        (1, false) => Source::Ac,
        (0, false) => Source::Battery((percent <= 100).then_some(percent)),
        _ => Source::Unknown,
    }
}

/// `SystemStatusFlag` 1: battery saver is on.
fn battery_saver(system_status_flag: u8) -> Option<&'static str> {
    (system_status_flag & 1 != 0).then_some("battery saver on")
}

/// A power plan's friendly name: UTF-16 in a byte buffer, NUL-terminated.
fn plan_name(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    let name = String::from_utf16_lossy(&units);
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// `EFFECTIVE_POWER_MODE` values 0–6.
fn power_mode(mode: i32) -> Option<&'static str> {
    Some(match mode {
        0 => "battery saver",
        1 => "better battery",
        2 => "balanced",
        3 => "high performance",
        4 => "max performance",
        5 => "game mode",
        6 => "mixed reality",
        _ => return None,
    })
}

/// The details after the power source, in log order.
fn details(saver: Option<&'static str>, plan: Option<String>, mode: Option<i32>) -> Vec<String> {
    let mut details: Vec<String> = saver.map(str::to_owned).into_iter().collect();
    details.push(plan.map_or_else(
        || "plan unavailable".to_owned(),
        |plan| format!("plan {plan}"),
    ));
    details.extend(
        mode.and_then(power_mode)
            .map(|mode| format!("power mode {mode}")),
    );
    details
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct System;

impl Probe for System {
    fn snapshot(&mut self) -> Snapshot {
        #[cfg(windows)]
        {
            let (source, saver) = ffi::status();
            Snapshot {
                source,
                details: details(saver, ffi::plan(), ffi::effective_mode()),
            }
        }
        #[cfg(not(windows))]
        Snapshot {
            source: Source::Unknown,
            details: details(None, None, None),
        }
    }
}

/// Turns Windows power throttling off for Performance mode, or hands it back to Windows, and
/// returns the outcome for the log. Called on the interface thread: one quick system call.
#[cfg(windows)]
pub(super) fn set_throttling(performance: bool) -> String {
    apply_throttling(performance, ffi::set_throttling)
}

#[cfg(windows)]
mod ffi {
    use super::{battery_saver, plan_name, source, Source, Throttling};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::{Duration, Instant};
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Power::{
        GetSystemPowerStatus, PowerGetActiveScheme, PowerReadFriendlyName, EFFECTIVE_POWER_MODE,
        EFFECTIVE_POWER_MODE_CALLBACK, EFFECTIVE_POWER_MODE_V2, SYSTEM_POWER_STATUS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_STATE,
    };

    /// `SetProcessInformation(ProcessPowerThrottling)` for this process; the Windows error on
    /// refusal.
    pub(super) fn set_throttling(wanted: Throttling) -> Result<(), u32> {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: wanted.control,
            StateMask: wanted.state,
        };
        // SAFETY: the pseudo-handle of this process is always valid; the structure outlives the
        // call and its size is passed with it.
        unsafe {
            let size = std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32;
            if SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const state).cast(),
                size,
            ) != 0
            {
                Ok(())
            } else {
                Err(GetLastError())
            }
        }
    }

    pub(super) fn status() -> (Source, Option<&'static str>) {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: writes only into `status`.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return (Source::Unknown, None);
        }
        (
            source(
                status.ACLineStatus,
                status.BatteryFlag,
                status.BatteryLifePercent,
            ),
            battery_saver(status.SystemStatusFlag),
        )
    }

    /// The active power plan's name, in the user's language.
    pub(super) fn plan() -> Option<String> {
        let mut scheme: *mut GUID = std::ptr::null_mut();
        // SAFETY: on success PowerGetActiveScheme allocates the GUID, which is freed below.
        if unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) } != ERROR_SUCCESS
            || scheme.is_null()
        {
            return None;
        }
        let mut name = [0u8; 512];
        let mut size = name.len() as u32;
        // SAFETY: `size` is the length of the writable `name` buffer; the GUID is the one
        // allocated above, freed once and not used afterwards.
        let read = unsafe {
            let read = PowerReadFriendlyName(
                std::ptr::null_mut(),
                scheme,
                std::ptr::null(),
                std::ptr::null(),
                name.as_mut_ptr(),
                &mut size,
            );
            LocalFree(scheme.cast());
            read
        };
        if read != ERROR_SUCCESS {
            return None;
        }
        plan_name(&name[..(size as usize).min(name.len())])
    }

    static MODE: AtomicI32 = AtomicI32::new(-1);

    unsafe extern "system" fn on_mode(mode: EFFECTIVE_POWER_MODE, _context: *const c_void) {
        MODE.store(mode, Ordering::Relaxed);
    }

    /// The effective power mode: the Settings power mode slider and battery saver together.
    /// Windows reports it right after registering for its notifications; recordbox registers,
    /// takes that first value and unregisters.
    pub(super) fn effective_mode() -> Option<i32> {
        type Register = unsafe extern "system" fn(
            u32,
            EFFECTIVE_POWER_MODE_CALLBACK,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT;
        type Unregister = unsafe extern "system" fn(*const c_void) -> HRESULT;
        let library: Vec<u16> = "powrprof.dll".encode_utf16().chain([0]).collect();
        // SAFETY: both exports have the signatures above where they exist (Windows 10 1809 and
        // later). They are looked up at run time, so a static import never stops recordbox from
        // starting on an older Windows 10. The callback only stores into a static and gets no
        // context, so a late call after unregistering touches nothing that has gone. The module
        // stays loaded (powrprof.dll is already in the process for the plan name).
        unsafe {
            let module = LoadLibraryExW(
                library.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            let register = GetProcAddress(
                module,
                c"PowerRegisterForEffectivePowerModeNotifications"
                    .as_ptr()
                    .cast(),
            )?;
            let unregister = GetProcAddress(
                module,
                c"PowerUnregisterFromEffectivePowerModeNotifications"
                    .as_ptr()
                    .cast(),
            )?;
            let register: Register = std::mem::transmute(register);
            let unregister: Unregister = std::mem::transmute(unregister);
            MODE.store(-1, Ordering::Relaxed);
            let mut registration: *mut c_void = std::ptr::null_mut();
            if register(
                EFFECTIVE_POWER_MODE_V2,
                Some(on_mode),
                std::ptr::null(),
                &mut registration,
            ) < 0
            {
                return None;
            }
            let deadline = Instant::now() + Duration::from_millis(500);
            while MODE.load(Ordering::Relaxed) < 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            unregister(registration);
        }
        let mode = MODE.load(Ordering::Relaxed);
        (mode >= 0).then_some(mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_mode_turns_both_kinds_of_throttling_off_and_leaving_restores_the_default() {
        assert_eq!(
            throttling(true),
            Throttling {
                control: 0x1 | 0x4,
                state: 0
            }
        );
        assert_eq!(
            throttling(false),
            Throttling {
                control: 0,
                state: 0
            }
        );
    }

    #[test]
    fn the_outcome_is_logged_with_a_fallback_for_windows_10() {
        let run = |performance, results: &[Result<(), u32>]| {
            let mut asked = Vec::new();
            let mut results = results.iter().copied();
            let line = apply_throttling(performance, |t| {
                asked.push(t);
                results.next().expect("no more calls expected")
            });
            (line, asked)
        };
        let both = Throttling {
            control: 0x5,
            state: 0,
        };
        let speed = Throttling {
            control: 0x1,
            state: 0,
        };
        let default = Throttling {
            control: 0,
            state: 0,
        };
        assert_eq!(
            run(true, &[Ok(())]),
            ("Performance mode: Windows power throttling off (execution speed and timer resolution)".to_owned(), vec![both])
        );
        assert_eq!(
            run(true, &[Err(87), Ok(())]),
            (
                "Performance mode: Windows power throttling off (execution speed only; timer resolution refused, error 87)"
                    .to_owned(),
                vec![both, speed]
            )
        );
        assert_eq!(
            run(true, &[Err(87), Err(5)]),
            (
                "Performance mode: Windows refused to turn power throttling off (error 5)"
                    .to_owned(),
                vec![both, speed]
            )
        );
        assert_eq!(
            run(false, &[Ok(())]),
            (
                "Performance mode ended: Windows power throttling back to the system default"
                    .to_owned(),
                vec![default]
            )
        );
        assert_eq!(
            run(false, &[Err(6)]),
            (
                "Performance mode ended: could not hand power throttling back to Windows (error 6)"
                    .to_owned(),
                vec![default]
            )
        );
    }

    #[test]
    fn power_status_reads_ac_battery_and_desktops() {
        assert_eq!(source(1, 8, 80), Source::Ac);
        assert_eq!(source(0, 0, 54), Source::Battery(Some(54)));
        assert_eq!(source(0, 2, 255), Source::Battery(None));
        assert_eq!(source(1, 128, 255), Source::NoBattery);
        assert_eq!(source(255, 128, 255), Source::NoBattery);
        assert_eq!(source(255, 255, 255), Source::Unknown);
        assert_eq!(
            source(0, 128, 255),
            Source::Unknown,
            "on battery without a battery is not a known state"
        );
        assert_eq!(battery_saver(1), Some("battery saver on"));
        assert_eq!(battery_saver(0), None);
    }

    #[test]
    fn plan_names_and_power_modes() {
        let utf16 = |s: &str| {
            s.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>()
        };
        assert_eq!(plan_name(&utf16("Balanced")).as_deref(), Some("Balanced"));
        assert_eq!(
            plan_name(&utf16("Höchstleistung")).as_deref(),
            Some("Höchstleistung")
        );
        assert_eq!(plan_name(&utf16("")), None);
        assert_eq!(plan_name(&[]), None);
        assert_eq!(
            plan_name(&[b'A', 0, b'B']).as_deref(),
            Some("A"),
            "an odd trailing byte is ignored"
        );
        let modes: Vec<_> = (-1..=7).map(power_mode).collect();
        assert_eq!(
            modes,
            [
                None,
                Some("battery saver"),
                Some("better battery"),
                Some("balanced"),
                Some("high performance"),
                Some("max performance"),
                Some("game mode"),
                Some("mixed reality"),
                None
            ]
        );
        assert_eq!(
            details(Some("battery saver on"), Some("Balanced".into()), Some(4)),
            [
                "battery saver on",
                "plan Balanced",
                "power mode max performance"
            ]
        );
        assert_eq!(details(None, None, None), ["plan unavailable"]);
        assert_eq!(
            details(None, Some("Ultimate Performance".into()), Some(42)),
            ["plan Ultimate Performance"]
        );
    }
}
