//! The computer's power state around Performance mode (#297).
//!
//! - **One line on entering Performance mode,** for example
//!   `Performance mode power: battery 54% · plan Balanced`: AC or battery, then the Windows
//!   power plan and power mode, the Linux power profile or macOS Low Power Mode and thermal
//!   state.
//! - **macOS, while Performance mode lasts:** Low Power Mode and the thermal state are read
//!   again every five seconds. Changes go to `recordbox.log` next to the audio output timing
//!   lines, and Low Power Mode asks the interface for a notice.
//!
//! A worker does the reading: a helper process (`pmset`), the system bus or the power API may
//! take a moment. The interface only hands it the mode through a one-slot channel, and the
//! audio threads are not involved.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

use super::requests;

/// The first reading waits as long as the sleep helper's startup check, so a power profile
/// that Performance mode has just asked for can apply first.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
const STARTUP: std::time::Duration = std::time::Duration::from_millis(250);
/// The cadence of the sleep helper's checks.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Shown once when Performance mode starts with Low Power Mode on, or when it is turned on
/// during Performance mode.
pub(super) const LOW_POWER_NOTICE: &str =
    "Low Power Mode is on: macOS lowers performance, and audio may drop out. Turn it off in System Settings → Battery.";

/// Where the computer draws its power from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Source {
    Ac,
    /// With the charge in percent when the system reports it.
    Battery(Option<u8>),
    /// No system battery is reported: a desktop on mains.
    NoBattery,
    Unknown,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ac => f.write_str("AC"),
            Self::Battery(Some(percent)) => write!(f, "battery {percent}%"),
            Self::Battery(None) => f.write_str("battery"),
            Self::NoBattery => f.write_str("AC (no battery)"),
            Self::Unknown => f.write_str("power source unknown"),
        }
    }
}

/// What is read once on entering Performance mode.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub(super) source: Source,
    /// Platform details in log order, such as `plan Balanced` or `profile performance`.
    pub(super) details: Vec<String>,
}

/// macOS thermal pressure (`NSProcessInfoThermalState`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl Thermal {
    /// `NSProcessInfoThermalState` values 0–3; anything else is not a known state.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn from_raw(raw: isize) -> Option<Self> {
        Some(match raw {
            0 => Self::Nominal,
            1 => Self::Fair,
            2 => Self::Serious,
            3 => Self::Critical,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Nominal => "nominal",
            Self::Fair => "fair",
            Self::Serious => "serious",
            Self::Critical => "critical",
        }
    }
}

/// Values read again at every check while Performance mode lasts (macOS). Platforms with
/// nothing to watch leave both unset, and the worker then reads only once per session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Watched {
    pub(super) low_power: Option<bool>,
    pub(super) thermal: Option<Thermal>,
}

impl Watched {
    /// This reading, with the values it could not read taken from `before`.
    fn or(self, before: Watched) -> Watched {
        Watched {
            low_power: self.low_power.or(before.low_power),
            thermal: self.thermal.or(before.thermal),
        }
    }
}

/// The platform's readings; a fake in tests. Both run on the worker.
pub(super) trait Probe {
    /// May wait briefly on a helper process or the system bus.
    fn snapshot(&mut self) -> Snapshot;
    /// Cheap reads repeated every few seconds.
    fn watched(&mut self) -> Watched {
        Watched::default()
    }
}

/// The line logged on entering Performance mode.
pub(super) fn power_line(snapshot: &Snapshot, watched: Watched) -> String {
    use std::fmt::Write;
    let mut line = format!("Performance mode power: {}", snapshot.source);
    for detail in &snapshot.details {
        let _ = write!(line, " · {detail}");
    }
    if let Some(on) = watched.low_power {
        line.push_str(if on {
            " · Low Power Mode on"
        } else {
            " · Low Power Mode off"
        });
    }
    if let Some(thermal) = watched.thermal {
        let _ = write!(line, " · thermal {}", thermal.name());
    }
    line
}

/// What changed since the previous check: lines for the log, and whether the Low Power Mode
/// notice is due. The first check of a session (`before` is None) adds nothing to the power
/// line, which already has its values.
pub(super) fn changes(before: Option<Watched>, now: Watched) -> (Vec<String>, bool) {
    let Some(before) = before else {
        return (Vec::new(), now.low_power == Some(true));
    };
    let mut lines = Vec::new();
    let mut notice = false;
    match (before.low_power, now.low_power) {
        (Some(true), Some(false)) => lines.push("macOS Low Power Mode turned off".to_owned()),
        (was, Some(true)) if was != Some(true) => {
            lines.push("macOS Low Power Mode turned on during Performance mode".to_owned());
            notice = true;
        }
        _ => {}
    }
    if let Some(thermal) = now.thermal.filter(|&state| before.thermal != Some(state)) {
        let was = before.thermal.map_or("unknown", Thermal::name);
        lines.push(format!(
            "macOS thermal state: {} (was {was})",
            thermal.name()
        ));
    }
    (lines, notice)
}

/// Reads on entering Performance mode, then watches while it lasts, until the interface side
/// goes away. Leaving before the first reading logs nothing.
pub(super) fn serve<P: Probe>(
    probe: &mut P,
    requests: &requests::Receiver,
    startup: std::time::Duration,
    interval: std::time::Duration,
    mut report: impl FnMut(String),
    mut notice: impl FnMut(),
) {
    let mut on = false;
    let mut last: Option<Watched> = None;
    let mut delay = None;
    while let Ok(request) = requests.wait(delay) {
        if let Some(next) = request {
            if next != on {
                on = next;
                last = None;
                delay = on.then_some(startup);
            }
            continue;
        }
        let now = probe.watched();
        if last.is_none() {
            report(power_line(&probe.snapshot(), now));
        }
        let (lines, due) = changes(last, now);
        lines.into_iter().for_each(&mut report);
        if due {
            notice();
        }
        let known = last.map_or(now, |before| now.or(before));
        last = Some(known);
        // With nothing to watch on this platform, one reading per session is all.
        delay = (known != Watched::default()).then_some(interval);
    }
}

/// A notice for the interface, raised by the worker and dropped when Performance mode ends.
pub(super) struct Notice {
    active: AtomicBool,
    pending: AtomicBool,
}

impl Notice {
    pub(super) const fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            pending: AtomicBool::new(false),
        }
    }

    fn set_active(&self, on: bool) {
        self.pending.store(false, Ordering::Relaxed);
        self.active.store(on, Ordering::Relaxed);
    }

    fn raise(&self) {
        if self.active.load(Ordering::Relaxed) {
            self.pending.store(true, Ordering::Relaxed);
        }
    }

    /// Once per raised notice, and only during Performance mode.
    pub(super) fn take(&self) -> bool {
        self.pending.swap(false, Ordering::Relaxed) && self.active.load(Ordering::Relaxed)
    }
}

pub(super) static NOTICE: Notice = Notice::new();

/// Called by `keep_awake` on the interface thread when Performance mode starts or ends.
/// Windows changes the process's power throttling here, which is a quick system call; the
/// reading and logging happen on the worker.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(super) fn transition(on: bool) {
    #[cfg(target_os = "linux")]
    use super::power_linux::System;
    #[cfg(target_os = "macos")]
    use super::power_macos::System;
    #[cfg(windows)]
    use super::power_windows::System;

    #[cfg(windows)]
    crate::applog::try_info(super::power_windows::set_throttling(on));
    NOTICE.set_active(on);
    static WORKER: std::sync::OnceLock<Option<requests::Sender>> = std::sync::OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = requests::channel();
        std::thread::Builder::new()
            .name("power-state".into())
            .spawn(move || {
                serve(
                    &mut System,
                    &rx,
                    STARTUP,
                    CHECK_EVERY,
                    crate::applog::try_info,
                    || NOTICE.raise(),
                )
            })
            .ok()
            .map(|_| tx)
    });
    if !worker.as_ref().is_some_and(|tx| tx.send(on).is_ok()) && on {
        crate::applog::try_info("Performance mode power: state worker unavailable".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn the_power_line_names_the_source_then_each_detail() {
        let snapshot = |source, details: &[&str]| Snapshot {
            source,
            details: details.iter().map(|d| d.to_string()).collect(),
        };
        assert_eq!(
            power_line(
                &snapshot(Source::Ac, &["plan Balanced", "power mode max performance"]),
                Watched::default()
            ),
            "Performance mode power: AC · plan Balanced · power mode max performance"
        );
        assert_eq!(
            power_line(
                &snapshot(Source::Battery(Some(54)), &[]),
                Watched {
                    low_power: Some(true),
                    thermal: Some(Thermal::Fair)
                }
            ),
            "Performance mode power: battery 54% · Low Power Mode on · thermal fair"
        );
        assert_eq!(
            power_line(
                &snapshot(Source::Battery(None), &[]),
                Watched {
                    low_power: Some(false),
                    thermal: None
                }
            ),
            "Performance mode power: battery · Low Power Mode off"
        );
        assert_eq!(
            power_line(
                &snapshot(Source::NoBattery, &["profile balanced"]),
                Watched::default()
            ),
            "Performance mode power: AC (no battery) · profile balanced"
        );
        assert_eq!(
            power_line(&snapshot(Source::Unknown, &[]), Watched::default()),
            "Performance mode power: power source unknown"
        );
    }

    #[test]
    fn thermal_states_follow_nsprocessinfo_values() {
        let states: Vec<_> = (-1..=4).map(Thermal::from_raw).collect();
        assert_eq!(
            states,
            [
                None,
                Some(Thermal::Nominal),
                Some(Thermal::Fair),
                Some(Thermal::Serious),
                Some(Thermal::Critical),
                None
            ]
        );
        let names: Vec<_> = [
            Thermal::Nominal,
            Thermal::Fair,
            Thermal::Serious,
            Thermal::Critical,
        ]
        .map(Thermal::name)
        .into();
        assert_eq!(names, ["nominal", "fair", "serious", "critical"]);
    }

    #[test]
    fn only_changes_are_logged_and_low_power_mode_raises_the_notice() {
        let w = |low_power, thermal| Watched { low_power, thermal };
        let none: Vec<String> = Vec::new();
        // First check of a session: the power line has the values; Low Power Mode on is noticed.
        assert_eq!(
            changes(None, w(Some(true), Some(Thermal::Nominal))),
            (none.clone(), true)
        );
        assert_eq!(
            changes(None, w(Some(false), Some(Thermal::Serious))),
            (none.clone(), false)
        );
        assert_eq!(changes(None, Watched::default()), (none.clone(), false));
        // Later checks.
        let calm = w(Some(false), Some(Thermal::Nominal));
        assert_eq!(changes(Some(calm), calm), (none.clone(), false));
        assert_eq!(
            changes(Some(calm), w(Some(true), Some(Thermal::Nominal))),
            (
                vec!["macOS Low Power Mode turned on during Performance mode".to_owned()],
                true
            )
        );
        let saving = w(Some(true), Some(Thermal::Nominal));
        assert_eq!(
            changes(Some(saving), saving),
            (none.clone(), false),
            "noticed once, not at every check"
        );
        assert_eq!(
            changes(Some(saving), w(Some(false), Some(Thermal::Serious))),
            (
                vec![
                    "macOS Low Power Mode turned off".to_owned(),
                    "macOS thermal state: serious (was nominal)".to_owned()
                ],
                false
            )
        );
        assert_eq!(
            changes(Some(w(None, None)), w(None, Some(Thermal::Fair))),
            (
                vec!["macOS thermal state: fair (was unknown)".to_owned()],
                false
            )
        );
        // A failed read is not a change.
        assert_eq!(changes(Some(calm), w(None, None)), (none, false));
    }

    #[derive(Default)]
    struct Fake {
        snapshots: usize,
        /// Returned in order; the last one repeats.
        watched: Vec<Watched>,
        reads: usize,
        /// The read count, for a test that waits for the worker's next reads.
        seen: Arc<AtomicUsize>,
    }

    impl Probe for Fake {
        fn snapshot(&mut self) -> Snapshot {
            self.snapshots += 1;
            Snapshot {
                source: Source::Ac,
                details: vec![format!("session {}", self.snapshots)],
            }
        }
        fn watched(&mut self) -> Watched {
            self.reads += 1;
            self.seen.store(self.reads, Ordering::SeqCst);
            let at = (self.reads - 1).min(self.watched.len().saturating_sub(1));
            self.watched.get(at).copied().unwrap_or_default()
        }
    }

    /// Waits until the worker has read the watched values `n` times. A busy test runner can
    /// fit fewer polls into a fixed time, so tests wait for the reads instead of a duration.
    fn wait_for_reads(seen: &AtomicUsize, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.load(Ordering::SeqCst) < n {
            assert!(
                Instant::now() < deadline,
                "only {} of {n} reads within 5 s",
                seen.load(Ordering::SeqCst)
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    struct Worker {
        tx: requests::Sender,
        reports: crossbeam_channel::Receiver<String>,
        notices: crossbeam_channel::Receiver<()>,
        thread: std::thread::JoinHandle<Fake>,
    }

    fn start(mut fake: Fake, startup: Duration) -> Worker {
        let (tx, rx) = requests::channel();
        let (report_tx, reports) = crossbeam_channel::unbounded();
        let (notice_tx, notices) = crossbeam_channel::unbounded();
        let thread = std::thread::spawn(move || {
            serve(
                &mut fake,
                &rx,
                startup,
                Duration::from_millis(10),
                |line| report_tx.send(line).unwrap(),
                || notice_tx.send(()).unwrap(),
            );
            fake
        });
        Worker {
            tx,
            reports,
            notices,
            thread,
        }
    }

    impl Worker {
        fn next(&self) -> String {
            self.reports
                .recv_timeout(Duration::from_secs(5))
                .expect("a report")
        }
        fn quiet(&self) -> bool {
            self.reports
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        }
        fn stop(self) -> Fake {
            drop(self.tx);
            self.thread.join().unwrap()
        }
    }

    #[test]
    fn one_line_per_session_and_no_polling_without_watched_values() {
        let worker = start(Fake::default(), Duration::from_millis(5));
        worker.tx.send(true).unwrap();
        assert_eq!(worker.next(), "Performance mode power: AC · session 1");
        assert!(worker.quiet(), "nothing to watch on this platform");
        worker.tx.send(false).unwrap();
        assert!(worker.quiet());
        worker.tx.send(true).unwrap();
        assert_eq!(worker.next(), "Performance mode power: AC · session 2");
        let fake = worker.stop();
        assert_eq!(
            (fake.snapshots, fake.reads),
            (2, 2),
            "one reading per session"
        );
    }

    #[test]
    fn leaving_before_the_first_reading_logs_nothing() {
        let worker = start(Fake::default(), Duration::from_millis(200));
        worker.tx.send(true).unwrap();
        worker.tx.send(false).unwrap();
        assert!(worker
            .reports
            .recv_timeout(Duration::from_millis(400))
            .is_err());
        let fake = worker.stop();
        assert_eq!((fake.snapshots, fake.reads), (0, 0));
    }

    #[test]
    fn macos_values_are_watched_while_performance_mode_lasts() {
        let w = |low_power, thermal| Watched {
            low_power: Some(low_power),
            thermal: Some(thermal),
        };
        let fake = Fake {
            watched: vec![
                w(false, Thermal::Nominal),
                w(false, Thermal::Nominal),
                w(true, Thermal::Nominal),
                w(true, Thermal::Fair),
            ],
            ..Default::default()
        };
        let seen = fake.seen.clone();
        let worker = start(fake, Duration::from_millis(5));
        worker.tx.send(true).unwrap();
        assert_eq!(
            worker.next(),
            "Performance mode power: AC · session 1 · Low Power Mode off · thermal nominal"
        );
        assert_eq!(
            worker.next(),
            "macOS Low Power Mode turned on during Performance mode"
        );
        assert!(worker.notices.recv_timeout(Duration::from_secs(5)).is_ok());
        assert_eq!(worker.next(), "macOS thermal state: fair (was nominal)");
        wait_for_reads(&seen, 5);
        assert!(worker.quiet(), "an unchanged state is not logged again");
        assert!(worker.notices.is_empty(), "one notice for one change");
        worker.tx.send(false).unwrap();
        // Let the worker take the request, then confirm it stopped reading.
        std::thread::sleep(Duration::from_millis(50));
        let fake = worker.stop();
        let reads = fake.reads;
        assert!(reads >= 5, "kept checking every interval ({reads} reads)");
        assert_eq!(fake.snapshots, 1);
    }

    #[test]
    fn performance_mode_starting_with_low_power_mode_on_raises_the_notice_once() {
        let fake = Fake {
            watched: vec![Watched {
                low_power: Some(true),
                thermal: Some(Thermal::Nominal),
            }],
            ..Default::default()
        };
        let worker = start(fake, Duration::from_millis(5));
        worker.tx.send(true).unwrap();
        assert_eq!(
            worker.next(),
            "Performance mode power: AC · session 1 · Low Power Mode on · thermal nominal"
        );
        assert!(worker.notices.recv_timeout(Duration::from_secs(5)).is_ok());
        assert!(worker.quiet());
        assert!(worker.notices.is_empty());
        worker.stop();
    }

    #[test]
    fn a_failed_read_keeps_the_last_known_value() {
        let known = Watched {
            low_power: Some(true),
            thermal: Some(Thermal::Fair),
        };
        assert_eq!(Watched::default().or(known), known);
        assert_eq!(
            Watched {
                low_power: Some(false),
                thermal: None
            }
            .or(known),
            Watched {
                low_power: Some(false),
                thermal: Some(Thermal::Fair)
            }
        );
        // So a read that fails between two equal readings logs nothing.
        let w = |thermal| Watched {
            low_power: Some(false),
            thermal,
        };
        let fake = Fake {
            watched: vec![w(Some(Thermal::Fair)), w(None), w(Some(Thermal::Fair))],
            ..Default::default()
        };
        let seen = fake.seen.clone();
        let worker = start(fake, Duration::from_millis(5));
        worker.tx.send(true).unwrap();
        assert_eq!(
            worker.next(),
            "Performance mode power: AC · session 1 · Low Power Mode off · thermal fair"
        );
        wait_for_reads(&seen, 3);
        assert!(worker.quiet());
        assert!(worker.stop().reads >= 3);
    }

    #[test]
    fn the_notice_is_taken_once_and_dropped_outside_performance_mode() {
        let notice = Notice::new();
        notice.set_active(true);
        assert!(!notice.take());
        notice.raise();
        assert!(notice.take());
        assert!(!notice.take(), "once per notice");
        notice.raise();
        notice.set_active(false);
        assert!(!notice.take(), "dropped when Performance mode ends");
        // A late notice from the worker after leaving is not shown either.
        notice.raise();
        assert!(!notice.take());
        notice.set_active(true);
        assert!(!notice.take(), "nor carried into the next session");
    }
}
