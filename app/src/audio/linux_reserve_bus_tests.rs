//! The reservation protocol on a real, private D-Bus daemon (#296). Each test starts its own
//! `dbus-daemon` and skips with a note when the daemon is not installed.

use super::*;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct PrivateBus {
    daemon: Child,
    address: String,
    _dir: tempfile::TempDir,
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn private_bus() -> Option<PrivateBus> {
    let dir = tempfile::tempdir().ok()?;
    let socket = dir.path().join("bus");
    let address = format!("unix:path={}", socket.display());
    let daemon = match Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--nosyslog"])
        .arg(format!("--address={address}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(daemon) => daemon,
        Err(error) => {
            eprintln!("skipped: dbus-daemon is not available ({error})");
            return None;
        }
    };
    let bus = PrivateBus {
        daemon,
        address,
        _dir: dir,
    };
    let start = Instant::now();
    while !socket.exists() {
        if start.elapsed() > Duration::from_secs(10) {
            eprintln!("skipped: dbus-daemon did not start");
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Some(bus)
}

/// Another application's reservation of a card, served the way WirePlumber or JACK serves it.
struct Other {
    service: String,
    name: &'static str,
    priority: i32,
    /// Releases to a request of at least this priority (WirePlumber); None refuses all (JACK).
    releases_from: Option<i32>,
}

#[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
impl Other {
    async fn request_release(
        &self,
        priority: i32,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> bool {
        match self.releases_from {
            Some(lowest) if priority >= lowest => {
                let _ = connection.release_name(self.service.as_str()).await;
                true
            }
            _ => false,
        }
    }

    #[zbus(property)]
    fn priority(&self) -> i32 {
        self.priority
    }

    #[zbus(property)]
    fn application_name(&self) -> String {
        self.name.to_owned()
    }

    #[zbus(property)]
    fn application_device_name(&self) -> String {
        "hw:7".to_owned()
    }
}

fn hold_card(
    bus: &PrivateBus,
    card: u32,
    name: &'static str,
    priority: i32,
    releases_from: Option<i32>,
) -> zbus::blocking::Connection {
    use zbus::fdo::RequestNameFlags;
    let device = reservation_device(card);
    let service = service(&device);
    let connection = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at(
            object_path(&device).as_str(),
            Other {
                service: service.clone(),
                name,
                priority,
                releases_from,
            },
        )
        .unwrap()
        .build()
        .unwrap();
    // reserve.c allows replacement below INT32_MAX only.
    let flags = if priority != i32::MAX {
        RequestNameFlags::DoNotQueue | RequestNameFlags::AllowReplacement
    } else {
        RequestNameFlags::DoNotQueue.into()
    };
    connection
        .request_name_with_flags(service.as_str(), flags)
        .unwrap();
    connection
}

fn observer(bus: &PrivateBus) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .build()
        .unwrap()
}

fn owner(observer: &zbus::blocking::Connection, card: u32) -> Option<String> {
    let name = zbus::names::BusName::try_from(service(&reservation_device(card))).unwrap();
    zbus::blocking::fdo::DBusProxy::new(observer)
        .unwrap()
        .get_name_owner(name)
        .ok()
        .map(|owner| owner.to_string())
}

fn ask(observer: &zbus::blocking::Connection, card: u32, priority: i32) -> bool {
    let device = reservation_device(card);
    let reply = observer
        .call_method(
            Some(service(&device).as_str()),
            object_path(&device).as_str(),
            Some(INTERFACE),
            "RequestRelease",
            &(priority,),
        )
        .unwrap();
    reply.body().deserialize::<bool>().unwrap()
}

fn property<T: TryFrom<zbus::zvariant::OwnedValue>>(
    observer: &zbus::blocking::Connection,
    card: u32,
    name: &str,
) -> Option<T> {
    let device = reservation_device(card);
    let reply = observer
        .call_method(
            Some(service(&device).as_str()),
            object_path(&device).as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, name),
        )
        .ok()?;
    T::try_from(
        reply
            .body()
            .deserialize::<zbus::zvariant::OwnedValue>()
            .ok()?,
    )
    .ok()
}

/// Wait for a name change the bus delivers asynchronously.
fn eventually(mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn wireplumber_hands_the_card_over_and_recordbox_keeps_it_while_playing() {
    let Some(bus) = private_bus() else { return };
    let wireplumber = hold_card(&bus, 7, "WirePlumber", -20, Some(-20));
    let observer = observer(&bus);
    let wireplumber_id = wireplumber.unique_name().unwrap().to_string();
    assert_eq!(
        owner(&observer, 7).as_deref(),
        Some(wireplumber_id.as_str())
    );

    let recordbox = Arc::new(ZbusBus::at(&bus.address).unwrap());
    let recordbox_id = recordbox.connection.unique_name().unwrap().to_string();
    let reservation = acquire(
        Arc::clone(&recordbox) as Arc<dyn ReserveBus>,
        7,
        "hw:CARD=7,DEV=0",
    )
    .expect("WirePlumber releases at priority 10");
    assert!(reservation.taken_over());
    assert_eq!(reservation.taken_from.as_deref(), Some("WirePlumber"));
    assert_eq!(owner(&observer, 7).as_deref(), Some(recordbox_id.as_str()));
    assert!(recordbox.owns("Audio7"));

    assert_eq!(property::<i32>(&observer, 7, "Priority"), Some(PRIORITY));
    assert_eq!(
        property::<String>(&observer, 7, "ApplicationName").as_deref(),
        Some(APPLICATION_NAME)
    );
    assert_eq!(
        property::<String>(&observer, 7, "ApplicationDeviceName").as_deref(),
        Some("hw:CARD=7,DEV=0")
    );

    // WirePlumber restarting asks at -20; JACK asks at INT32_MAX. Both are refused while playing.
    assert!(!ask(&observer, 7, -20));
    assert!(!ask(&observer, 7, i32::MAX));
    assert_eq!(owner(&observer, 7).as_deref(), Some(recordbox_id.as_str()));

    // Parked: JACK's higher priority gets the card, and the name is free for it to take.
    reservation.pause();
    assert!(!ask(&observer, 7, PRIORITY));
    assert!(ask(&observer, 7, i32::MAX));
    assert!(
        eventually(|| owner(&observer, 7).is_none()),
        "Recordbox gave the name up"
    );
    assert!(!reservation.resume());
    drop(reservation);
    drop(wireplumber);
}

#[test]
fn jack_keeps_its_card_and_is_named() {
    let Some(bus) = private_bus() else { return };
    let jack = hold_card(&bus, 8, "Jack audio server", i32::MAX, None);
    let observer = observer(&bus);
    let recordbox = Arc::new(ZbusBus::at(&bus.address).unwrap());
    let refusal = acquire(Arc::clone(&recordbox) as Arc<dyn ReserveBus>, 8, "hw:8")
        .err()
        .expect("JACK refuses");
    assert_eq!(
        refusal,
        Refusal::Refused {
            card: 8,
            holder: Some("Jack audio server".into())
        }
    );
    assert_eq!(
        owner(&observer, 8),
        Some(jack.unique_name().unwrap().to_string())
    );
    assert!(!recordbox.owns("Audio8"));
}

#[test]
fn a_free_card_is_reserved_and_given_back_on_drop() {
    let Some(bus) = private_bus() else { return };
    let observer = observer(&bus);
    let recordbox = Arc::new(ZbusBus::at(&bus.address).unwrap());
    let reservation =
        acquire(Arc::clone(&recordbox) as Arc<dyn ReserveBus>, 9, "hw:9").expect("free card");
    assert!(!reservation.taken_over());
    assert_eq!(
        owner(&observer, 9),
        Some(recordbox.connection.unique_name().unwrap().to_string())
    );
    drop(reservation);
    assert!(eventually(|| owner(&observer, 9).is_none()));
    // A sound server watching the name can take the card back now.
    let wireplumber = hold_card(&bus, 9, "WirePlumber", -20, Some(-20));
    assert_eq!(
        owner(&observer, 9),
        Some(wireplumber.unique_name().unwrap().to_string())
    );
}
