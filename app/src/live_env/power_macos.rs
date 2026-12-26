//! macOS power state in Performance mode (#297).
//!
//! - **Low Power Mode** (`NSProcessInfo.isLowPowerModeEnabled`, macOS 12 and later) lowers
//!   clock speeds, and audio may drop out. The worker asks the interface for a notice when
//!   Performance mode starts with it on, or when it is turned on during the set.
//! - **Thermal state** (`NSProcessInfo.thermalState`): changes are logged next to the audio
//!   output timing lines, so a thermal slowdown can be told apart from other drop-outs.
//! - **AC or battery** from `pmset -g batt`, the same kind of system tool as the `caffeinate`
//!   sleep helper.
//!
//! The values are polled on the power-state worker every five seconds rather than observed
//! through `NSProcessInfoPowerStateDidChangeNotification`, which would need a run loop.

use super::power_state::{Probe, Snapshot, Source, Watched};

/// AC or battery from `pmset -g batt` output: its first line names the source
/// (`Now drawing from 'AC Power'`, `'Battery Power'` or `'UPS Power'`), and each battery line
/// has its charge after a tab (`-InternalBattery-0 (id=…)`, then `54%; discharging; …`).
fn source_from_pmset(output: &str) -> Source {
    let mut lines = output.lines();
    let Some(drawing) = lines
        .next()
        .and_then(|first| first.trim().strip_prefix("Now drawing from '"))
        .and_then(|rest| rest.split('\'').next())
    else {
        return Source::Unknown;
    };
    let batteries: Vec<&str> = lines
        .map(str::trim)
        .filter(|line| line.starts_with('-'))
        .collect();
    let charge = batteries.iter().find_map(|line| charge(line));
    match drawing {
        "AC Power" if batteries.is_empty() => Source::NoBattery,
        "AC Power" => Source::Ac,
        "Battery Power" | "UPS Power" => Source::Battery(charge),
        _ => Source::Unknown,
    }
}

/// The number before the first `%` of a battery line, if it is a possible charge.
fn charge(line: &str) -> Option<u8> {
    let before = &line[..line.find('%')?];
    let digits = before.rsplit(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse::<u8>().ok().filter(|&percent| percent <= 100)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) struct System;

impl Probe for System {
    fn snapshot(&mut self) -> Snapshot {
        #[cfg(target_os = "macos")]
        let source = ffi::pmset_batt().map_or(Source::Unknown, |output| source_from_pmset(&output));
        #[cfg(not(target_os = "macos"))]
        let source = Source::Unknown;
        Snapshot {
            source,
            details: Vec::new(),
        }
    }

    fn watched(&mut self) -> Watched {
        #[cfg(target_os = "macos")]
        return ffi::watched();
        #[cfg(not(target_os = "macos"))]
        Watched::default()
    }
}

#[cfg(target_os = "macos")]
mod ffi {
    use super::super::power_state::{Thermal, Watched};
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, sel};
    use std::process::{Command, Stdio};

    pub(super) fn pmset_batt() -> Option<String> {
        let output = Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Low Power Mode (macOS 12 and later; recordbox also runs on macOS 11) and the thermal
    /// state. The worker has no autorelease pool of its own, so each reading gets one.
    pub(super) fn watched() -> Watched {
        autoreleasepool(|_| {
            // SAFETY: +[NSProcessInfo processInfo] returns the shared instance, which may be used
            // from any thread.
            let info: Option<Retained<AnyObject>> =
                unsafe { msg_send![class!(NSProcessInfo), processInfo] };
            let Some(info) = info else {
                return Watched::default();
            };
            // SAFETY: respondsToSelector: takes a selector and returns BOOL; isLowPowerModeEnabled
            // returns BOOL and thermalState an NSInteger (NSProcessInfoThermalState).
            unsafe {
                let has_low_power: bool =
                    msg_send![&*info, respondsToSelector: sel!(isLowPowerModeEnabled)];
                let low_power = if has_low_power {
                    let on: bool = msg_send![&*info, isLowPowerModeEnabled];
                    Some(on)
                } else {
                    None
                };
                let thermal: isize = msg_send![&*info, thermalState];
                Watched {
                    low_power,
                    thermal: Thermal::from_raw(thermal),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pmset_names_the_source_and_the_battery_charge() {
        let on_ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=4653155)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(source_from_pmset(on_ac), Source::Ac);
        let on_battery =
            "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=4653155)\t54%; discharging; 3:12 remaining present: true\n";
        assert_eq!(source_from_pmset(on_battery), Source::Battery(Some(54)));
        // A Mac mini or Mac Studio lists no battery.
        assert_eq!(
            source_from_pmset("Now drawing from 'AC Power'\n"),
            Source::NoBattery
        );
        assert_eq!(
            source_from_pmset("Now drawing from 'UPS Power'\n -UPS CP1500 (id=1234)\t80%; discharging; 0:20 remaining present: true\n"),
            Source::Battery(Some(80))
        );
        assert_eq!(
            source_from_pmset("Now drawing from 'Battery Power'\n"),
            Source::Battery(None)
        );
        assert_eq!(source_from_pmset(""), Source::Unknown);
        assert_eq!(
            source_from_pmset("pmset: unexpected output\n"),
            Source::Unknown
        );
        assert_eq!(
            source_from_pmset(
                "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t250%; discharging\n"
            ),
            Source::Battery(None),
            "an impossible charge is not reported"
        );
    }
}
