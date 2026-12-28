//! Opt-in hold of power-profiles-daemon's "performance" profile in Performance mode (#296).
//!
//! On the system bus, power-profiles-daemon's interface (its introspection XML, as shipped in
//! version 0.21) has `HoldProfile(s profile, s reason, s application_id) -> u cookie` and
//! `ReleaseProfile(u cookie)`. Since 0.20 the daemon is `org.freedesktop.UPower.PowerProfiles`
//! at `/org/freedesktop/UPower/PowerProfiles`; it still answers to the older
//! `net.hadess.PowerProfiles` at `/net/hadess/PowerProfiles`, which is all that earlier
//! versions have. The daemon drops a hold when `ReleaseProfile` is called, when the holder's bus
//! connection closes (so a crash also ends it) and when the user picks another profile.
//!
//! One worker owns the bus connection and the cookie, so the interface never waits on the bus
//! and the audio threads are not involved. A missing daemon or a refusal is logged once, with
//! one delayed retry per session, and leaves the computer's profile as it was.

use super::requests;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(super) const PROFILE: &str = "performance";
pub(super) const REASON: &str = "Recordbox Performance mode";
/// The desktop entry's id (`packaging/linux_desktop.py`).
pub(super) const APP_ID: &str = "com.github.fantuz.recordbox";

/// A bus name of the daemon, with its object path. The interface has the same name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Service {
    pub(super) name: &'static str,
    pub(super) path: &'static str,
}

/// Newer name first.
pub(super) const SERVICES: [Service; 2] = [
    Service {
        name: "org.freedesktop.UPower.PowerProfiles",
        path: "/org/freedesktop/UPower/PowerProfiles",
    },
    Service {
        name: "net.hadess.PowerProfiles",
        path: "/net/hadess/PowerProfiles",
    },
];

/// The daemon as the worker sees it; a fake in tests.
pub(super) trait ProfileBus {
    /// Whatever keeps a hold alive: the connection and the cookie.
    type Held;
    /// `HoldProfile("performance", REASON, APP_ID)` on `service`.
    fn hold(&mut self, service: Service) -> Result<Self::Held, String>;
    /// `ReleaseProfile(cookie)`; the connection closes afterwards either way.
    fn release(&mut self, held: Self::Held) -> Result<(), String>;
    /// Whether the daemon still lists this hold (`ActiveProfileHolds`).
    fn still_held(&mut self, held: &Self::Held) -> Result<bool, String>;
}

/// State shared by the interface side and the worker.
pub(super) struct Shared {
    /// The state last requested, so a call every frame sends only changes.
    last: AtomicBool,
    /// Set while a hold is held or being asked for, so quitting can wait for the release.
    holding: AtomicBool,
    /// Counts requests to turn the hold on, so a quick off and on that the request channel
    /// coalesced into one wakeup still starts a new session.
    sessions: AtomicU32,
}

impl Shared {
    pub(super) const fn new() -> Self {
        Self {
            last: AtomicBool::new(false),
            holding: AtomicBool::new(false),
            sessions: AtomicU32::new(0),
        }
    }

    /// Records a requested state. False when it is the state already requested.
    fn change(&self, on: bool) -> bool {
        if self.last.swap(on, Ordering::SeqCst) == on {
            return false;
        }
        if on {
            self.sessions.fetch_add(1, Ordering::SeqCst);
        }
        true
    }
}

const RELEASED: &str = "Performance mode ended: performance power profile released";
const ENDED_ELSEWHERE: &str = "Performance mode: the performance power profile hold ended outside Recordbox (another profile was chosen or the daemon restarted); Recordbox leaves the profile alone until Performance mode or the preference turns it on again";

/// Asks each name in turn; the error names every refusal.
fn hold_first<B: ProfileBus>(bus: &mut B) -> Result<(B::Held, Service), String> {
    let mut refused = Vec::new();
    for service in SERVICES {
        match bus.hold(service) {
            Ok(held) => return Ok((held, service)),
            Err(why) => refused.push(format!("{}: {why}", service.name)),
        }
    }
    Err(refused.join("; "))
}

fn release<B: ProfileBus>(bus: &mut B, (held, _): (B::Held, Service)) -> String {
    match bus.release(held) {
        Ok(()) => RELEASED.into(),
        Err(why) => format!("Performance mode ended: performance power profile release unconfirmed ({why}); the daemon drops the hold when Recordbox's bus connection closes"),
    }
}

/// Applies the latest requested state on the worker until the interface side goes away, then
/// releases. A session runs from a request to hold until the next request to let go: it makes
/// one attempt and one delayed retry, and while held checks every `interval` that the daemon
/// still lists the hold. Only transitions are reported.
pub(super) fn serve<B: ProfileBus>(
    bus: &mut B,
    requests: &requests::Receiver,
    interval: Duration,
    shared: &Shared,
    mut report: impl FnMut(String),
) {
    let mut held: Option<(B::Held, Service)> = None;
    let mut want = false;
    let mut session = 0;
    let mut attempts = 0u8;
    let mut delay = None;
    while let Ok(request) = requests.wait(delay) {
        match request {
            Some(false) => {
                (want, attempts, delay) = (false, 0, None);
                let released = held.take().map(|kept| release(bus, kept));
                // Clear the flag first: a thread woken by the report reads the same state.
                shared.holding.store(false, Ordering::SeqCst);
                if let Some(message) = released {
                    report(message);
                }
                continue;
            }
            Some(true) => {
                let latest = shared.sessions.load(Ordering::SeqCst);
                if want && latest == session {
                    continue;
                }
                (want, session, attempts) = (true, latest, 2);
                if held.is_some() {
                    // Off and on again reached the worker as one wakeup: the hold stays.
                    continue;
                }
            }
            None => {
                if let Some((kept, _)) = &held {
                    // A failed check keeps the hold; the next one asks again.
                    if bus.still_held(kept) == Ok(false) {
                        // The daemon already dropped it, so there is nothing to release.
                        (held, attempts, delay) = (None, 0, None);
                        shared.holding.store(false, Ordering::SeqCst);
                        report(ENDED_ELSEWHERE.into());
                    }
                    continue;
                }
            }
        }
        if attempts == 0 {
            delay = None;
            continue;
        }
        shared.holding.store(true, Ordering::SeqCst);
        match hold_first(bus) {
            Ok(kept) => {
                report(format!(
                    "Performance mode: holding the performance power profile ({})",
                    kept.1.name
                ));
                held = Some(kept);
                delay = Some(interval);
            }
            Err(why) => {
                shared.holding.store(false, Ordering::SeqCst);
                if attempts == 2 {
                    report(format!(
                        "Performance mode: performance power profile not held ({why})"
                    ));
                }
                attempts -= 1;
                delay = (attempts > 0).then_some(interval);
            }
        }
    }
    let released = held.take().map(|kept| release(bus, kept));
    shared.holding.store(false, Ordering::SeqCst);
    if let Some(message) = released {
        report(message);
    }
}

/// The interface side: a cheap call every frame that starts the worker on the first `true`.
pub(super) struct Client {
    shared: Shared,
    worker: OnceLock<Option<requests::Sender>>,
}

impl Client {
    pub(super) const fn new() -> Self {
        Self {
            shared: Shared::new(),
            worker: OnceLock::new(),
        }
    }

    /// Returns at once. `spawn` starts the worker thread (once) with the receiving end and the
    /// state it shares with this side.
    pub(super) fn set(
        &'static self,
        on: bool,
        spawn: impl FnOnce(requests::Receiver, &'static Shared) -> std::io::Result<()>,
    ) {
        if !self.shared.change(on) || (!on && self.worker.get().is_none()) {
            return;
        }
        let worker = self.worker.get_or_init(|| {
            let (tx, rx) = requests::channel();
            spawn(rx, &self.shared).ok().map(|()| tx)
        });
        if !worker.as_ref().is_some_and(|tx| tx.send(on).is_ok()) {
            crate::applog::try_info("Performance mode: power-profile worker unavailable".into());
        }
    }

    /// At quit: asks for release and waits at most `timeout` for the worker to let go.
    /// Returns whether nothing is held any more.
    pub(super) fn release_at_exit(&'static self, timeout: Duration) -> bool {
        self.set(false, |_, _| Ok(()));
        let deadline = Instant::now() + timeout;
        while self.shared.holding.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }
}

#[cfg(target_os = "linux")]
static CLIENT: Client = Client::new();

/// How often a held profile is checked, as the sleep helper checks its child.
#[cfg(target_os = "linux")]
const CHECK_EVERY: Duration = Duration::from_secs(5);

#[cfg(target_os = "linux")]
pub(super) fn request(on: bool) {
    CLIENT.set(on, |rx, shared| {
        std::thread::Builder::new()
            .name("power-profile".into())
            .spawn(move || {
                serve(
                    &mut system_bus::SystemBus,
                    &rx,
                    CHECK_EVERY,
                    shared,
                    crate::applog::try_info,
                )
            })
            .map(drop)
    });
}

#[cfg(target_os = "linux")]
pub(super) fn release_at_exit(timeout: Duration) {
    CLIENT.release_at_exit(timeout);
}

/// Whether the worker was ever started.
#[cfg(all(target_os = "linux", test))]
pub(super) fn started() -> bool {
    CLIENT.worker.get().is_some()
}

#[cfg(target_os = "linux")]
mod system_bus {
    //! power-profiles-daemon on the system bus, called by the profile worker. Each hold has
    //! its own connection, kept open until the hold is released.
    use super::{Service, APP_ID, PROFILE, REASON};
    use zbus::{block_on, Connection, OwnedVariant, Variant};

    pub(super) struct SystemBus;

    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

    impl super::ProfileBus for SystemBus {
        type Held = (Connection, Service, u32);

        fn hold(&mut self, service: Service) -> Result<Self::Held, String> {
            block_on(async {
                let connection = Connection::system()
                    .await
                    .map_err(|e| format!("no system D-Bus: {e}"))?;
                let reply = connection
                    .call_method(
                        Some(service.name),
                        service.path,
                        Some(service.name),
                        "HoldProfile",
                        &(PROFILE, REASON, APP_ID),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let cookie: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
                Ok((connection, service, cookie))
            })
        }

        fn release(&mut self, (connection, service, cookie): Self::Held) -> Result<(), String> {
            block_on(connection.call_method(
                Some(service.name),
                service.path,
                Some(service.name),
                "ReleaseProfile",
                &(cookie,),
            ))
            .map(drop)
            .map_err(|e| e.to_string())
        }

        fn still_held(&mut self, (connection, service, _): &Self::Held) -> Result<bool, String> {
            let reply = block_on(connection.call_method(
                Some(service.name),
                service.path,
                Some(PROPERTIES),
                "Get",
                &(service.name, "ActiveProfileHolds"),
            ))
            .map_err(|e| e.to_string())?;
            let holds: OwnedVariant = reply.body().deserialize().map_err(|e| e.to_string())?;
            lists_ours(&holds)
        }
    }

    /// Whether `ActiveProfileHolds` (`aa{sv}` with "ApplicationId", "Profile" and "Reason")
    /// lists Recordbox's hold. Any other shape is an error, so the hold is kept.
    pub(super) fn lists_ours(holds: &Variant<'_>) -> Result<bool, String> {
        match holds {
            Variant::Variant(inner) => lists_ours(inner),
            Variant::Array(holds) => Ok(holds.inner().iter().any(is_ours)),
            _ => Err("unexpected ActiveProfileHolds value".into()),
        }
    }

    fn is_ours(hold: &Variant<'_>) -> bool {
        let Variant::Dict(fields) = hold else {
            return false;
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| text(key) == Some(name))
                .and_then(|(_, value)| text(value))
        };
        field("ApplicationId") == Some(APP_ID)
            && field("Profile") == Some(PROFILE)
            && field("Reason") == Some(REASON)
    }

    fn text<'a>(value: &'a Variant<'_>) -> Option<&'a str> {
        match value {
            Variant::Str(text) => Some(text.as_str()),
            Variant::Variant(inner) => text(inner),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    const NEW: &str = "org.freedesktop.UPower.PowerProfiles";
    const OLD: &str = "net.hadess.PowerProfiles";
    const TICK: Duration = Duration::from_millis(10);
    const HELD_NEW: &str = "Performance mode: holding the performance power profile (org.freedesktop.UPower.PowerProfiles)";
    const RELEASED: &str = "Performance mode ended: performance power profile released";

    /// Records every bus call as text; `absent` names refuse `HoldProfile`.
    #[derive(Clone, Default)]
    struct Fake {
        calls: Arc<Mutex<Vec<String>>>,
        absent: Vec<&'static str>,
        lost: Arc<AtomicBool>,
        release_fails: bool,
        next: u32,
    }

    impl ProfileBus for Fake {
        type Held = (Service, u32);
        fn hold(&mut self, service: Service) -> Result<Self::Held, String> {
            self.calls.lock().push(format!("hold {}", service.name));
            if self.absent.contains(&service.name) {
                return Err(format!(
                    "The name {} was not provided by any .service files",
                    service.name
                ));
            }
            self.next += 1;
            Ok((service, self.next))
        }
        fn release(&mut self, (service, cookie): Self::Held) -> Result<(), String> {
            self.calls
                .lock()
                .push(format!("release {cookie} {}", service.name));
            if self.release_fails {
                return Err("No reply".into());
            }
            Ok(())
        }
        fn still_held(&mut self, (_, cookie): &Self::Held) -> Result<bool, String> {
            self.calls.lock().push(format!("check {cookie}"));
            Ok(!self.lost.load(Ordering::SeqCst))
        }
    }

    impl Fake {
        /// Calls other than the periodic checks.
        fn changes(&self) -> Vec<String> {
            self.calls
                .lock()
                .iter()
                .filter(|c| !c.starts_with("check"))
                .cloned()
                .collect()
        }
        fn checked(&self) -> bool {
            self.calls.lock().iter().any(|c| c.starts_with("check"))
        }
    }

    /// Waits up to five seconds for `cond`.
    fn eventually(cond: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond() {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// A worker on its own thread, fed directly.
    struct Worker {
        tx: requests::Sender,
        reports: crossbeam_channel::Receiver<String>,
        shared: &'static Shared,
        thread: std::thread::JoinHandle<()>,
    }

    fn start(fake: &Fake) -> Worker {
        let (tx, rx) = requests::channel();
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let shared: &'static Shared = Box::leak(Box::new(Shared::new()));
        let mut bus = fake.clone();
        let thread = std::thread::spawn(move || {
            serve(&mut bus, &rx, TICK, shared, |m| report_tx.send(m).unwrap())
        });
        Worker {
            tx,
            reports,
            shared,
            thread,
        }
    }

    impl Worker {
        fn set(&self, on: bool) {
            if self.shared.change(on) {
                self.tx.send(on).unwrap();
            }
        }
        fn holding(&self) -> bool {
            self.shared.holding.load(Ordering::SeqCst)
        }
        fn next(&self) -> String {
            self.reports
                .recv_timeout(Duration::from_secs(5))
                .expect("a report")
        }
        fn quiet_for(&self, d: Duration) -> bool {
            self.reports.recv_timeout(d).is_err()
        }
        fn stop(self) -> Vec<String> {
            drop(self.tx);
            self.thread.join().unwrap();
            self.reports.try_iter().collect()
        }
    }

    #[test]
    fn the_hold_uses_the_daemon_names_and_arguments_of_its_interface_xml() {
        // power-profiles-daemon 0.21: both names serve the same interface at these paths.
        assert_eq!(
            SERVICES.map(|s| (s.name, s.path)),
            [
                (
                    "org.freedesktop.UPower.PowerProfiles",
                    "/org/freedesktop/UPower/PowerProfiles"
                ),
                ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
            ]
        );
        // HoldProfile accepts only "performance" and "power-saver"; the id is the desktop entry's.
        assert_eq!(
            (PROFILE, APP_ID),
            ("performance", "com.github.fantuz.recordbox")
        );
        assert!(REASON.contains("Performance mode"));
    }

    #[test]
    fn entering_and_leaving_performance_mode_holds_then_releases() {
        let fake = Fake::default();
        let worker = start(&fake);
        worker.set(true);
        assert_eq!(worker.next(), HELD_NEW);
        assert!(worker.holding());
        // While held the daemon is asked every interval whether the hold is still there.
        assert!(eventually(|| fake.checked()));
        assert!(worker.quiet_for(TICK * 3));
        worker.set(false);
        assert_eq!(worker.next(), RELEASED);
        assert!(!worker.holding());
        assert!(worker.stop().is_empty());
        assert_eq!(
            fake.changes(),
            [format!("hold {NEW}"), format!("release 1 {NEW}")]
        );
    }

    /// Each report goes out after the hold flag it describes, so a thread that wakes on the
    /// report reads the same state (a release reported before the flag cleared failed CI).
    #[test]
    fn each_report_goes_out_after_the_hold_flag_it_describes() {
        let fake = Fake::default();
        let (tx, rx) = requests::channel();
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let shared: &'static Shared = Box::leak(Box::new(Shared::new()));
        let mut bus = fake.clone();
        let thread = std::thread::spawn(move || {
            serve(&mut bus, &rx, TICK, shared, |m| {
                report_tx
                    .send((m, shared.holding.load(Ordering::SeqCst)))
                    .unwrap()
            })
        });
        let next = || {
            reports
                .recv_timeout(Duration::from_secs(5))
                .expect("a report")
        };
        for on in [true, false, true] {
            if shared.change(on) {
                tx.send(on).unwrap();
            }
            let (message, holding) = next();
            assert_eq!(holding, on, "{message}");
        }
        // Ending the worker releases the hold it still has.
        drop(tx);
        thread.join().unwrap();
        let (message, holding) = next();
        assert_eq!((message.as_str(), holding), (RELEASED, false));
    }

    #[test]
    fn a_refused_release_is_reported_and_the_hold_still_ends() {
        let fake = Fake {
            release_fails: true,
            ..Default::default()
        };
        let worker = start(&fake);
        worker.set(true);
        worker.next();
        worker.set(false);
        assert_eq!(
            worker.next(),
            "Performance mode ended: performance power profile release unconfirmed (No reply); the daemon drops the hold when Recordbox's bus connection closes"
        );
        assert!(!worker.holding());
        worker.stop();
    }

    #[test]
    fn the_newer_name_is_tried_first_and_the_older_one_only_when_it_is_missing() {
        let both = Fake::default();
        let worker = start(&both);
        worker.set(true);
        assert_eq!(worker.next(), HELD_NEW);
        worker.stop();
        assert_eq!(
            both.changes(),
            [format!("hold {NEW}"), format!("release 1 {NEW}")]
        );

        let old_only = Fake {
            absent: vec![NEW],
            ..Default::default()
        };
        let worker = start(&old_only);
        worker.set(true);
        assert_eq!(
            worker.next(),
            format!("Performance mode: holding the performance power profile ({OLD})")
        );
        worker.set(false);
        assert_eq!(worker.next(), RELEASED);
        worker.stop();
        // The release goes to the name that granted the hold.
        assert_eq!(
            old_only.changes(),
            [
                format!("hold {NEW}"),
                format!("hold {OLD}"),
                format!("release 1 {OLD}")
            ]
        );
    }

    #[test]
    fn without_the_daemon_one_line_is_logged_and_one_retry_made() {
        let fake = Fake {
            absent: vec![NEW, OLD],
            ..Default::default()
        };
        let worker = start(&fake);
        let attempts = |n: usize| -> Vec<String> {
            (0..n)
                .flat_map(|_| [format!("hold {NEW}"), format!("hold {OLD}")])
                .collect()
        };
        worker.set(true);
        let line = worker.next();
        assert_eq!(
            line,
            format!(
                "Performance mode: performance power profile not held ({NEW}: The name {NEW} was not provided by any .service files; {OLD}: The name {OLD} was not provided by any .service files)"
            )
        );
        assert!(!worker.holding());
        // One delayed retry, not reported, and then nothing more this session.
        assert!(eventually(|| fake.changes().len() == 4));
        assert!(worker.quiet_for(TICK * 20));
        assert_eq!(fake.changes(), attempts(2));
        assert!(!worker.holding());
        // The next session tries again (even when the off and on reach the worker as one wakeup).
        worker.set(false);
        worker.set(true);
        assert_eq!(worker.next(), line);
        assert!(eventually(|| fake.changes().len() == 8));
        assert!(worker.quiet_for(TICK * 20));
        assert!(worker.stop().is_empty());
        assert_eq!(fake.changes(), attempts(4));
    }

    #[test]
    fn a_hold_ended_outside_recordbox_is_not_taken_back() {
        let fake = Fake::default();
        let worker = start(&fake);
        worker.set(true);
        worker.next();
        // The user picks another profile: the daemon drops the hold and stops listing it.
        fake.lost.store(true, Ordering::SeqCst);
        assert_eq!(
            worker.next(),
            "Performance mode: the performance power profile hold ended outside Recordbox (another profile was chosen or the daemon restarted); Recordbox leaves the profile alone until Performance mode or the preference turns it on again"
        );
        assert!(!worker.holding());
        assert!(worker.quiet_for(TICK * 10));
        // No release of a hold the daemon already dropped, and no new hold this session.
        assert_eq!(fake.changes(), [format!("hold {NEW}")]);
        fake.lost.store(false, Ordering::SeqCst);
        worker.set(true);
        assert!(
            worker.quiet_for(TICK * 5),
            "a repeated request is not a new session"
        );
        worker.set(false);
        worker.set(true);
        assert_eq!(worker.next(), HELD_NEW);
        assert_eq!(worker.stop(), [RELEASED]);
        assert_eq!(
            fake.changes(),
            [
                format!("hold {NEW}"),
                format!("hold {NEW}"),
                format!("release 2 {NEW}")
            ]
        );
    }

    #[test]
    fn a_quick_off_and_on_keeps_the_hold() {
        let fake = Fake::default();
        let worker = start(&fake);
        worker.set(true);
        worker.next();
        // Toggled faster than the worker wakes, or seen one by one: either way one hold at
        // the end, never two.
        worker.set(false);
        worker.set(true);
        let reports: Vec<String> =
            std::iter::from_fn(|| worker.reports.recv_timeout(TICK * 10).ok()).collect();
        assert!(
            reports.is_empty() || reports == [RELEASED, HELD_NEW],
            "{reports:?}"
        );
        assert!(worker.holding());
        assert_eq!(worker.stop(), [RELEASED]);
        let holds = fake
            .changes()
            .iter()
            .filter(|c| c.starts_with("hold"))
            .count();
        let releases = fake
            .changes()
            .iter()
            .filter(|c| c.starts_with("release"))
            .count();
        assert_eq!(holds, releases);
    }

    #[test]
    fn dropping_the_interface_side_releases_the_hold() {
        let fake = Fake::default();
        let worker = start(&fake);
        worker.set(true);
        worker.next();
        let shared = worker.shared;
        assert_eq!(worker.stop(), [RELEASED]);
        assert!(!shared.holding.load(Ordering::SeqCst));
        assert_eq!(
            fake.changes(),
            [format!("hold {NEW}"), format!("release 1 {NEW}")]
        );
    }

    type Frame = Box<dyn Fn(bool)>;

    /// A leaked client whose worker runs `fake`, reporting to the returned channel.
    fn client(fake: &Fake) -> (&'static Client, Frame, crossbeam_channel::Receiver<String>) {
        let client: &'static Client = Box::leak(Box::new(Client::new()));
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let fake = fake.clone();
        let set = move |on: bool| {
            let (mut bus, report_tx) = (fake.clone(), report_tx.clone());
            client.set(on, move |rx, shared| {
                std::thread::Builder::new()
                    .spawn(move || {
                        serve(&mut bus, &rx, TICK, shared, |m| report_tx.send(m).unwrap())
                    })
                    .map(drop)
            });
        };
        (client, Box::new(set), reports)
    }

    #[test]
    fn turning_the_preference_off_and_on_in_performance_mode_releases_and_holds_again() {
        let fake = Fake::default();
        let (_, set, reports) = client(&fake);
        let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
        // Every frame asks for `performance && preference`.
        let frame = |performance: bool, preference: bool| set(performance && preference);
        frame(false, true);
        frame(true, false);
        assert!(
            reports.recv_timeout(TICK * 5).is_err(),
            "nothing starts while either is off"
        );
        assert!(fake.calls.lock().is_empty());
        for _ in 0..3 {
            frame(true, true);
        }
        assert_eq!(next(), HELD_NEW);
        frame(true, false);
        assert_eq!(next(), RELEASED);
        frame(true, true);
        assert_eq!(next(), HELD_NEW);
        frame(false, true);
        assert_eq!(next(), RELEASED);
        assert_eq!(
            fake.changes(),
            [
                format!("hold {NEW}"),
                format!("release 1 {NEW}"),
                format!("hold {NEW}"),
                format!("release 2 {NEW}")
            ]
        );
    }

    #[test]
    fn quitting_waits_for_the_release_and_returns_at_once_when_nothing_was_held() {
        let idle = Fake::default();
        let (client_idle, _, _) = client(&idle);
        let started = Instant::now();
        assert!(client_idle.release_at_exit(Duration::from_secs(5)));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(client_idle.worker.get().is_none(), "no worker, no bus");

        let fake = Fake::default();
        let (client, set, reports) = client(&fake);
        set(true);
        assert_eq!(
            reports.recv_timeout(Duration::from_secs(5)).unwrap(),
            HELD_NEW
        );
        assert!(client.release_at_exit(Duration::from_secs(5)));
        assert_eq!(
            fake.changes(),
            [format!("hold {NEW}"), format!("release 1 {NEW}")]
        );
        assert_eq!(
            reports.recv_timeout(Duration::from_secs(5)).unwrap(),
            RELEASED
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_daemon_list_of_holds_is_read_by_application_reason_and_profile() {
        use super::system_bus::lists_ours;
        use std::collections::HashMap;
        use zbus::Variant;
        let hold = |app: &'static str, profile: &'static str, reason: &'static str| {
            HashMap::from([
                ("ApplicationId", Variant::from(app)),
                ("Profile", Variant::from(profile)),
                ("Reason", Variant::from(reason)),
            ])
        };
        let ours = hold(APP_ID, PROFILE, REASON);
        let other = hold("org.gnome.Software", PROFILE, "Installing updates");
        assert_eq!(
            lists_ours(&Variant::from(vec![other.clone(), ours.clone()])),
            Ok(true)
        );
        assert_eq!(lists_ours(&Variant::from(vec![other.clone()])), Ok(false));
        assert_eq!(
            lists_ours(&Variant::from(Vec::<HashMap<&str, Variant>>::new())),
            Ok(false)
        );
        assert_eq!(
            lists_ours(&Variant::from(vec![hold(APP_ID, "power-saver", REASON)])),
            Ok(false)
        );
        // A property read through `Get` arrives wrapped in a variant.
        assert_eq!(
            lists_ours(&Variant::Variant(Box::new(Variant::from(vec![ours])))),
            Ok(true)
        );
        assert!(lists_ours(&Variant::from("performance")).is_err());
    }
}
