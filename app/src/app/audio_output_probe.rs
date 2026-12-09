//! Nonblocking, bounded hardware lookups for audio-output recovery.
//! A native driver call cannot be cancelled. Keep a timed-out lookup in the
//! budget until it actually exits, allowing one replacement, never an
//! unlimited succession of detached workers.
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 2;
const TIMEOUT: Duration = Duration::from_secs(3);

pub(super) enum Outcome<T> {
    Ready(T),
    Unavailable,
    TimedOut,
}

struct Pending<T> {
    generation: u64,
    deadline: Instant,
    expired: bool,
    result: Receiver<Option<T>>,
}

pub(super) struct OutputProbes<T> {
    pending: Vec<Pending<T>>,
}

impl<T> Default for OutputProbes<T> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
        }
    }
}

impl<T> OutputProbes<T> {
    pub(super) fn poll(&mut self, now: Instant, generation: Option<u64>) -> Option<Outcome<T>> {
        let mut outcome = None;
        self.pending.retain_mut(|p| {
            let current = generation == Some(p.generation) && !p.expired;
            if now >= p.deadline {
                if current {
                    outcome = Some(Outcome::TimedOut);
                }
                p.expired = true;
            }
            match p.result.try_recv() {
                Ok(output) => {
                    if current && !p.expired {
                        outcome = Some(match output {
                            Some(device) => Outcome::Ready(device),
                            None => Outcome::Unavailable,
                        });
                    }
                    false
                }
                Err(TryRecvError::Disconnected) => {
                    if current && !p.expired {
                        outcome = Some(Outcome::Unavailable);
                    }
                    false
                }
                Err(TryRecvError::Empty) => true,
            }
        });
        outcome
    }

    fn can_start(&self, generation: u64) -> bool {
        self.pending.len() < MAX_PENDING
            && !self
                .pending
                .iter()
                .any(|p| p.generation == generation && !p.expired)
    }

    pub(super) fn start(
        &mut self,
        now: Instant,
        generation: u64,
        find: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> std::io::Result<bool>
    where
        T: Send + 'static,
    {
        if !self.can_start(generation) {
            return Ok(false);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("audio-output-probe".into())
            .spawn(move || {
                let _ = tx.send(find());
            })?;
        self.add(now, generation, rx);
        Ok(true)
    }

    fn add(&mut self, now: Instant, generation: u64, result: Receiver<Option<T>>) {
        debug_assert!(self.can_start(generation));
        self.pending.push(Pending {
            generation,
            deadline: now + TIMEOUT,
            expired: false,
            result,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_worker_does_not_block_polling_or_admission_of_one_replacement() {
        let mut probes = OutputProbes::default();
        let start = Instant::now();
        let (entered, entered_rx) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::sync_channel(1);
        assert!(probes
            .start(start, 1, move || {
                entered.send(()).unwrap();
                release_rx.recv().ok()?;
                Some("timed-out result")
            })
            .unwrap());
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(probes.poll(start, Some(1)).is_none());

        let later = start + TIMEOUT;
        assert!(matches!(
            probes.poll(later, Some(1)),
            Some(Outcome::TimedOut)
        ));
        let (second_entered, second_entered_rx) = mpsc::sync_channel(1);
        let (second_release, second_release_rx) = mpsc::sync_channel(1);
        assert!(probes
            .start(later, 1, move || {
                second_entered.send(()).unwrap();
                second_release_rx.recv().ok()?;
                Some("current route")
            })
            .unwrap());
        second_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(!probes
            .start(later, 2, || panic!("too many simultaneous probes"))
            .unwrap());
        release.send(()).unwrap();
        second_release.send(()).unwrap();
    }

    #[test]
    fn a_timed_out_probe_can_be_replaced_but_its_result_is_never_applied() {
        let mut probes = OutputProbes::default();
        let start = Instant::now();
        let (hung, rx) = mpsc::sync_channel(1);
        probes.add(start, 1, rx);
        assert!(!probes.can_start(1));
        assert!(probes
            .poll(start + Duration::from_secs(2), Some(1))
            .is_none());

        let deadline = start + TIMEOUT;
        assert!(matches!(
            probes.poll(deadline, Some(1)),
            Some(Outcome::TimedOut)
        ));
        assert!(probes.can_start(1));
        let (replacement, rx) = mpsc::sync_channel(1);
        probes.add(deadline, 1, rx);

        // The original device lookup returns late, during the second lookup.
        hung.send(Some("outdated")).unwrap();
        assert!(probes.poll(deadline, Some(1)).is_none());
        replacement.send(Some("chosen mixer")).unwrap();
        assert!(matches!(
            probes.poll(deadline, Some(1)),
            Some(Outcome::Ready("chosen mixer"))
        ));
    }

    #[test]
    fn the_budget_counts_hung_workers_across_route_changes() {
        let mut probes = OutputProbes::<&str>::default();
        let start = Instant::now();
        let (first, rx) = mpsc::sync_channel(1);
        probes.add(start, 1, rx);
        let (_second, rx) = mpsc::sync_channel(1);
        probes.add(start, 2, rx);

        let later = start + TIMEOUT;
        assert!(probes.poll(later, Some(3)).is_none());
        assert!(!probes.can_start(3));
        first.send(Some("old route")).unwrap();
        assert!(probes.poll(later, Some(3)).is_none());
        assert!(probes.can_start(3));
    }

    #[test]
    fn returns_only_the_current_generation_and_preserves_missing_output() {
        let mut probes = OutputProbes::default();
        let start = Instant::now();
        let (old, rx) = mpsc::sync_channel(1);
        probes.add(start, 1, rx);
        let (new, rx) = mpsc::sync_channel(1);
        probes.add(start, 2, rx);
        old.send(Some("same name, previous outage")).unwrap();
        new.send(None).unwrap();
        assert!(matches!(
            probes.poll(start, Some(2)),
            Some(Outcome::Unavailable)
        ));
        assert!(probes.pending.is_empty());
    }
}
