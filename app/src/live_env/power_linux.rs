//! Linux power state for the Performance mode line (#297): AC or battery from
//! `/sys/class/power_supply`, and power-profiles-daemon's active profile from the system bus.
//! Both are read on the power-state worker.

use super::power_state::{Probe, Snapshot, Source};
use std::path::Path;

/// One entry of `/sys/class/power_supply`, as far as the line needs it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Supply {
    /// `type`: Mains, Battery, USB, UPS, Wireless…
    kind: String,
    /// `online`, for supplies that feed the computer (Mains, USB).
    online: Option<bool>,
    /// `status`, for batteries: Charging, Discharging, Full, Not charging, Unknown.
    status: Option<String>,
    /// `capacity` in percent.
    capacity: Option<u8>,
    /// `scope` is Device: the battery of a mouse, keyboard or headset, not the computer's.
    peripheral: bool,
}

/// Reads every supply under `root`. None when the folder cannot be read.
fn read_supplies(root: &Path) -> Option<Vec<Supply>> {
    let read = |dir: &Path, name: &str| {
        std::fs::read_to_string(dir.join(name))
            .ok()
            .map(|value| value.trim().to_owned())
    };
    let entries = std::fs::read_dir(root).ok()?;
    Some(
        entries
            .flatten()
            .map(|entry| {
                let dir = entry.path();
                Supply {
                    kind: read(&dir, "type").unwrap_or_default(),
                    online: read(&dir, "online")
                        .and_then(|value| value.parse::<u8>().ok())
                        .map(|value| value != 0),
                    status: read(&dir, "status"),
                    capacity: read(&dir, "capacity")
                        .and_then(|value| value.parse().ok())
                        .filter(|&percent| percent <= 100),
                    peripheral: read(&dir, "scope").is_some_and(|scope| scope == "Device"),
                }
            })
            .collect(),
    )
}

/// AC or battery from the computer's own supplies.
fn classify(supplies: &[Supply]) -> Source {
    let own = || supplies.iter().filter(|supply| !supply.peripheral);
    let batteries = || own().filter(|supply| supply.kind == "Battery");
    // Mains, USB (USB-C) and wireless chargers; a UPS reports its own battery.
    let feeds = || own().filter(|supply| supply.kind != "Battery" && supply.kind != "UPS");
    if feeds().any(|feed| feed.online == Some(true)) {
        return Source::Ac;
    }
    if let Some(battery) =
        batteries().find(|battery| battery.status.as_deref() == Some("Discharging"))
    {
        return Source::Battery(battery.capacity);
    }
    let battery = batteries().next();
    if feeds().any(|feed| feed.online == Some(false)) {
        return battery.map_or(Source::Unknown, |battery| Source::Battery(battery.capacity));
    }
    match battery.map(|battery| battery.status.as_deref()) {
        None => Source::NoBattery,
        Some(Some("Charging" | "Full" | "Not charging")) => Source::Ac,
        Some(_) => Source::Unknown,
    }
}

/// Names of power-profiles-daemon on the system bus, newer first (since 0.20 it is
/// `org.freedesktop.UPower.PowerProfiles`; older versions only have `net.hadess.PowerProfiles`).
/// The interface has the bus name's name.
const PROFILE_SERVICES: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

/// `profile <name>` from the first service that answers, or `profile unavailable`.
fn profile_detail(mut read: impl FnMut(&str, &str) -> Result<String, String>) -> String {
    PROFILE_SERVICES
        .iter()
        .find_map(|&(name, path)| read(name, path).ok())
        .map_or_else(
            || "profile unavailable".to_owned(),
            |profile| format!("profile {profile}"),
        )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) struct System;

impl Probe for System {
    fn snapshot(&mut self) -> Snapshot {
        let source = read_supplies(Path::new("/sys/class/power_supply"))
            .map_or(Source::Unknown, |s| classify(&s));
        #[cfg(target_os = "linux")]
        let details = vec![profile_detail(active_profile)];
        #[cfg(not(target_os = "linux"))]
        let details = Vec::new();
        Snapshot { source, details }
    }
}

/// `ActiveProfile` of one power-profiles-daemon service.
#[cfg(target_os = "linux")]
fn active_profile(name: &str, path: &str) -> Result<String, String> {
    zbus::block_on(async {
        let connection = zbus::Connection::system()
            .await
            .map_err(|e| format!("no system D-Bus: {e}"))?;
        let daemon = zbus::Proxy::new(&connection, name, path, name)
            .await
            .map_err(|e| e.to_string())?;
        daemon
            .get_property::<String>("ActiveProfile")
            .await
            .map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        for (file, value) in files {
            fs::write(dir.join(file), format!("{value}\n")).unwrap();
        }
    }

    fn source(build: impl FnOnce(&Path)) -> Source {
        let root = tempfile::tempdir().unwrap();
        build(root.path());
        read_supplies(root.path()).map_or(Source::Unknown, |s| classify(&s))
    }

    #[test]
    fn supplies_are_read_from_sysfs() {
        let root = tempfile::tempdir().unwrap();
        supply(root.path(), "AC", &[("type", "Mains"), ("online", "1")]);
        supply(
            root.path(),
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity", "54"),
                ("scope", "System"),
            ],
        );
        supply(
            root.path(),
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity", "5"),
                ("scope", "Device"),
            ],
        );
        let mut supplies = read_supplies(root.path()).unwrap();
        supplies.sort_by(|a, b| (&a.kind, a.capacity).cmp(&(&b.kind, b.capacity)));
        assert_eq!(
            supplies,
            [
                Supply {
                    kind: "Battery".into(),
                    status: Some("Discharging".into()),
                    capacity: Some(5),
                    peripheral: true,
                    ..Default::default()
                },
                Supply {
                    kind: "Battery".into(),
                    status: Some("Discharging".into()),
                    capacity: Some(54),
                    ..Default::default()
                },
                Supply {
                    kind: "Mains".into(),
                    online: Some(true),
                    ..Default::default()
                },
            ]
        );
        assert_eq!(read_supplies(&root.path().join("missing")), None);
    }

    #[test]
    fn laptops_report_ac_or_battery_with_its_charge() {
        let on_ac = |root: &Path| {
            supply(root, "AC", &[("type", "Mains"), ("online", "1")]);
            supply(
                root,
                "BAT0",
                &[
                    ("type", "Battery"),
                    ("status", "Charging"),
                    ("capacity", "80"),
                ],
            );
        };
        assert_eq!(source(on_ac), Source::Ac);
        let unplugged = |root: &Path| {
            supply(root, "AC", &[("type", "Mains"), ("online", "0")]);
            supply(
                root,
                "BAT0",
                &[
                    ("type", "Battery"),
                    ("status", "Discharging"),
                    ("capacity", "54"),
                ],
            );
        };
        assert_eq!(source(unplugged), Source::Battery(Some(54)));
        // USB-C charging, battery held at a charge threshold.
        let usb_c = |root: &Path| {
            // The kernel names it "ucsi-source-psy-USBC000:001"; Windows forbids ':' in
            // file names, and only the `type` file decides the classification.
            supply(
                root,
                "ucsi-source-psy-USBC000-001",
                &[("type", "USB"), ("online", "1")],
            );
            supply(
                root,
                "BAT0",
                &[
                    ("type", "Battery"),
                    ("status", "Not charging"),
                    ("capacity", "60"),
                ],
            );
        };
        assert_eq!(source(usb_c), Source::Ac);
        // No mains entry: the battery's own status decides.
        assert_eq!(
            source(|root| supply(root, "BAT1", &[("type", "Battery"), ("status", "Full")])),
            Source::Ac
        );
        assert_eq!(
            source(|root| supply(
                root,
                "BAT1",
                &[("type", "Battery"), ("status", "Discharging")]
            )),
            Source::Battery(None)
        );
        assert_eq!(
            source(|root| supply(root, "BAT1", &[("type", "Battery"), ("status", "Unknown")])),
            Source::Unknown
        );
    }

    #[test]
    fn peripheral_batteries_and_desktops() {
        // A wireless mouse running down is not the computer on battery.
        let desktop_with_mouse = |root: &Path| {
            supply(
                root,
                "hidpp_battery_0",
                &[
                    ("type", "Battery"),
                    ("status", "Discharging"),
                    ("capacity", "5"),
                    ("scope", "Device"),
                ],
            );
        };
        assert_eq!(source(desktop_with_mouse), Source::NoBattery);
        assert_eq!(source(|_| {}), Source::NoBattery);
        // Mains reported offline with nothing else is not a known state.
        assert_eq!(
            source(|root| supply(root, "AC", &[("type", "Mains"), ("online", "0")])),
            Source::Unknown
        );
        assert_eq!(classify(&[]), Source::NoBattery);
    }

    #[test]
    fn the_newer_daemon_name_is_asked_first_and_a_missing_daemon_is_named() {
        let mut asked = Vec::new();
        let detail = profile_detail(|name, path| {
            asked.push((name.to_owned(), path.to_owned()));
            if name == "net.hadess.PowerProfiles" {
                Ok("balanced".into())
            } else {
                Err("not activatable".into())
            }
        });
        assert_eq!(detail, "profile balanced");
        assert_eq!(
            asked,
            [
                (
                    "org.freedesktop.UPower.PowerProfiles".to_owned(),
                    "/org/freedesktop/UPower/PowerProfiles".to_owned()
                ),
                (
                    "net.hadess.PowerProfiles".to_owned(),
                    "/net/hadess/PowerProfiles".to_owned()
                ),
            ]
        );
        let mut calls = 0;
        assert_eq!(
            profile_detail(|_, _| {
                calls += 1;
                Ok("performance".into())
            }),
            "profile performance"
        );
        assert_eq!(
            calls, 1,
            "the older name only when the newer one is missing"
        );
        assert_eq!(
            profile_detail(|_, _| Err("no system D-Bus".into())),
            "profile unavailable"
        );
    }
}
