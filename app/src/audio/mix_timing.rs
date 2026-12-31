//! Fresh-process mixer timing. The accelerated replay measures render cost only.
//! Paced runs also measure wake-up delay against an absolute 48 kHz timeline.
use super::{Instant, BLOCK, RATE};
use std::time::Duration;

pub(super) const BUDGET: u64 = BLOCK as u64 * 1_000_000_000 / RATE as u64;

#[derive(Default)]
pub(super) struct Timing {
    render: Vec<u64>,
    wake: Vec<u64>,
    paced: bool,
    overlap: usize,
    busy_late: usize,
    deadline: usize,
    missed_at_entry: usize,
    max_late: u64,
    #[cfg(target_os = "linux")]
    switched_late: usize,
}

impl Timing {
    pub fn new(count: usize, paced: bool) -> Self {
        Self {
            paced,
            render: Vec::with_capacity(count),
            wake: Vec::with_capacity(if paced { count } else { 0 }),
            ..Self::default()
        }
    }

    pub fn wait(&self, start: Instant) -> Option<Instant> {
        if !self.paced {
            return None;
        }
        let due = start + offset(self.render.len());
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        Some(due)
    }

    pub fn record(
        &mut self,
        due: Option<Instant>,
        since: Instant,
        end: Instant,
        busy: bool,
        #[cfg(target_os = "linux")] before: i64,
    ) {
        let ns = (end - since).as_nanos() as u64;
        self.render.push(ns);
        self.overlap += usize::from(busy);
        self.busy_late += usize::from(busy && ns > BUDGET);
        #[cfg(target_os = "linux")]
        if ns > BUDGET && switches() > before {
            self.switched_late += 1;
        }
        if let Some(due) = due {
            let wake = since.saturating_duration_since(due).as_nanos() as u64;
            self.wake.push(wake);
            self.missed_at_entry += usize::from(wake > BUDGET);
            let late = (wake + ns).saturating_sub(BUDGET);
            self.deadline += usize::from(late > 0);
            self.max_late = self.max_late.max(late);
        }
    }

    pub fn report(&mut self, label: &str, contended: u64) -> usize {
        self.render.sort_unstable();
        let n = self.render.len();
        let over = self.render.iter().filter(|&&v| v > BUDGET).count();
        println!("MIX_TIMING case={label} paced={} periods={n} p50_us={} p99_us={} max_us={} over_budget={over} overlap={} over_inference={} over_other={} contended={contended}",
            !self.wake.is_empty(),self.render[n/2]/1000, self.render[n*99/100]/1000,
            self.render[n-1]/1000, self.overlap, self.busy_late, over-self.busy_late);
        #[cfg(target_os = "linux")]
        println!(
            "MIX_SWITCH case={label} over_with_involuntary_switch={}",
            self.switched_late
        );
        if !self.wake.is_empty() {
            self.wake.sort_unstable();
            println!("MIX_PACING case={label} wake_p99_us={} wake_max_us={} late_at_entry={} late_at_finish={} worst_late_us={}",
                self.wake[n*99/100]/1000, self.wake[n-1]/1000, self.missed_at_entry, self.deadline, self.max_late/1000);
        }
        self.overlap
    }
}

fn offset(n: usize) -> Duration {
    Duration::from_nanos(n as u64 * BLOCK as u64 * 1_000_000_000 / u64::from(RATE))
}

#[cfg(target_os = "linux")]
pub(super) fn switches() -> i64 {
    // SAFETY: getrusage fills a valid thread-local result on success.
    let mut usage = std::mem::MaybeUninit::uninit();
    unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr()), 0);
        usage.assume_init().ru_nivcsw as i64
    }
}

#[test]
fn pacing_counts_wake_and_render_delays_separately() {
    assert_eq!(offset(375), Duration::from_secs(1));
    let base = Instant::now();
    let mut clocks = Timing::new(3, true);
    for (wake, cost, busy) in [(0, 100, true), (3000, 100, false), (1, 3000, true)] {
        let start = base + Duration::from_micros(wake);
        clocks.record(
            Some(base),
            start,
            start + Duration::from_micros(cost),
            busy,
            #[cfg(target_os = "linux")]
            switches(),
        );
    }
    assert_eq!((clocks.overlap, clocks.busy_late), (2, 1));
    assert_eq!((clocks.missed_at_entry, clocks.deadline), (1, 2));
    assert_eq!(clocks.max_late, 3_100_000 - BUDGET);
}
