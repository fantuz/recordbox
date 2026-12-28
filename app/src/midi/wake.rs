use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{Context, ViewportId};
use std::sync::atomic::{
    AtomicU8,
    Ordering::{AcqRel, Acquire, Relaxed},
};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) enum Priority {
    Fast = 1,
    Backlog = 2,
    Urgent = 3,
}

#[derive(Default)]
struct State {
    pending: AtomicU8,
    playback_fps: AtomicU8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repaint {
    Now,
    Backlog,
    Playback(u8),
}

impl State {
    fn repaint(&self) -> Option<Repaint> {
        match self.pending.load(Acquire) {
            0 => None,
            p if p == Priority::Fast as u8 => match self.playback_fps.load(Relaxed) {
                0 => Some(Repaint::Now),
                fps => Some(Repaint::Playback(fps)),
            },
            p if p == Priority::Backlog as u8 => Some(Repaint::Backlog),
            _ => Some(Repaint::Now),
        }
    }
}

/// Workers queue wake-ups without waiting for egui's context lock.
#[derive(Default)]
pub(super) struct UiWake {
    state: Arc<State>,
    notify: Option<Sender<()>>,
    display: Arc<parking_lot::Mutex<Option<Context>>>,
}

impl UiWake {
    fn channel() -> (Self, Receiver<()>) {
        let (tx, rx) = bounded(1);
        (
            Self {
                notify: Some(tx),
                ..Self::default()
            },
            rx,
        )
    }

    pub(super) fn start(ctx: Context) -> Self {
        let (mut wake, rx) = Self::channel();
        let state = wake.state.clone();
        wake.replace_display(&ctx);
        let display = wake.display.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("midi-ui-wake".into())
            .spawn(move || {
                let root = ViewportId::ROOT;
                while rx.recv().is_ok() {
                    let Some(repaint) = display.lock().clone() else {
                        continue;
                    };
                    match state.repaint() {
                        None => continue, // The UI already started draining these events.
                        Some(Repaint::Now) => repaint.request_repaint_of(root),
                        Some(Repaint::Backlog) => request_backlog_repaint(&repaint, root),
                        Some(Repaint::Playback(fps)) => {
                            // Match the transport's repaint delay, including egui's predicted time.
                            let delay =
                                1.0 / f32::from(fps) + repaint.input_for(root, |i| i.predicted_dt);
                            repaint.request_repaint_after_for(Duration::from_secs_f32(delay), root);
                        }
                    }
                }
            })
        {
            eprintln!("Could not start MIDI UI waker: {error}");
            wake.notify = None;
        }
        wake
    }

    /// Only the waker takes this lock on the normal path. The input workers
    /// keep the same queue and do not need to learn about a window change.
    pub(super) fn replace_display(&self, ctx: &Context) {
        *self.display.lock() = Some(ctx.clone());
    }

    /// Call after enqueueing the UI event. An urgent event upgrades a pending fast wake.
    pub(super) fn request(&self, priority: Priority) {
        let Some(notify) = &self.notify else {
            let display = self.display.lock().clone();
            if let Some(ctx) = &display {
                match priority {
                    Priority::Backlog => request_backlog_repaint(ctx, ViewportId::ROOT),
                    _ => ctx.request_repaint_of(ViewportId::ROOT),
                }
            }
            return;
        };
        let priority = priority as u8;
        if self.state.pending.fetch_max(priority, AcqRel) < priority {
            // A full channel already owes the waker a read of the current priority.
            let _ = notify.try_send(());
        }
    }

    pub(super) fn drain<T>(&self, queue: &Receiver<T>, apply: impl FnMut(T)) {
        self.begin_drain();
        let started = Instant::now();
        if drain_batch(queue, || started.elapsed(), apply) {
            // Continue even if the producer stops now. The next queued event
            // can be a release, so use a short yield, independent of the FPS
            // cap. A new urgent input still upgrades this to an immediate wake.
            self.request(Priority::Backlog);
        }
    }

    pub(super) fn begin_drain(&self) {
        // Clear before draining. Events sent after the drain can then request another wake.
        self.state.pending.swap(0, AcqRel);
    }

    pub(super) fn set_playback_fps(&self, fps: u8) {
        self.state.playback_fps.store(fps, Relaxed);
    }
}

// Check time *between* commands: an individual command can run longer than
// this, but a burst cannot keep the UI in one drain indefinitely. Count also
// bounds cheap/no-op work and preserves FIFO across consecutive frames.
pub(super) const UI_EVENT_LIMIT: usize = 128;
const UI_EVENT_TIME: Duration = Duration::from_millis(2);
const UI_BACKLOG_DELAY: Duration = Duration::from_millis(4);

fn request_backlog_repaint(ctx: &Context, viewport: ViewportId) {
    // egui subtracts its predicted frame duration. Without compensation a
    // 4 ms request would be delivered as immediate at ordinary refresh rates.
    let prediction = ctx.input_for(viewport, |input| input.predicted_dt);
    let frame = Duration::try_from_secs_f32(prediction).unwrap_or_default();
    ctx.request_repaint_after_for(UI_BACKLOG_DELAY.saturating_add(frame), viewport);
}

fn drain_batch<T>(
    queue: &Receiver<T>,
    elapsed: impl Fn() -> Duration,
    mut apply: impl FnMut(T),
) -> bool {
    for index in 0..UI_EVENT_LIMIT {
        // Guarantee forward progress even if the UI was just preempted.
        if index != 0 && elapsed() >= UI_EVENT_TIME {
            break;
        }
        let Ok(event) = queue.try_recv() else {
            // A producer racing this probe still requests its own wake, since
            // begin_drain cleared the coalesced pending flag before the batch.
            return false;
        };
        apply(event);
    }
    !queue.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controller_wakes_the_new_window_after_recovery() {
        let initial = Context::default();
        let replacement = Context::default();
        let (sent, received) = bounded(2);
        let old = sent.clone();
        initial.set_request_repaint_callback(move |_| {
            let _ = old.try_send(false);
        });
        replacement.set_request_repaint_callback(move |_| {
            let _ = sent.try_send(true);
        });
        let wake = UiWake::start(initial);
        wake.replace_display(&replacement);
        wake.request(Priority::Urgent);
        assert_eq!(received.recv_timeout(Duration::from_secs(5)), Ok(true));
    }

    #[test]
    fn a_continuous_producer_cannot_extend_a_batch_or_reorder_a_release() {
        #[derive(Debug, PartialEq, Eq)]
        enum Event {
            Press,
            Absolute(usize),
            Relative(i8),
            Release,
        }
        use Event::*;
        let (tx, queue) = crossbeam_channel::unbounded();
        tx.send(Press).unwrap();
        for i in 0..UI_EVENT_LIMIT + 20 {
            tx.send(Absolute(i)).unwrap();
        }
        tx.send(Relative(-1)).unwrap();
        tx.send(Release).unwrap();

        let mut observed = Vec::new();
        assert!(drain_batch(
            &queue,
            || Duration::ZERO,
            |event| {
                observed.push(event);
                tx.send(Absolute(999)).unwrap();
            }
        ));
        assert_eq!(observed.len(), UI_EVENT_LIMIT);
        assert_eq!(observed.first(), Some(&Press));

        while drain_batch(&queue, || Duration::ZERO, |event| observed.push(event)) {}
        let mut expected = vec![Press];
        expected.extend((0..UI_EVENT_LIMIT + 20).map(Absolute));
        expected.extend([Relative(-1), Release]);
        expected.extend((0..UI_EVENT_LIMIT).map(|_| Absolute(999)));
        assert_eq!(observed, expected);
    }

    #[test]
    fn time_limit_does_not_pop_the_next_event_and_always_makes_progress() {
        let (tx, queue) = bounded(2);
        tx.send(1).unwrap();
        tx.send(2).unwrap();
        let mut observed = Vec::new();
        assert!(drain_batch(
            &queue,
            || UI_EVENT_TIME,
            |event| observed.push(event)
        ));
        assert_eq!(observed, [1]);
        assert!(!drain_batch(
            &queue,
            || UI_EVENT_TIME,
            |event| observed.push(event)
        ));
        assert_eq!(observed, [1, 2]);
    }

    #[test]
    fn a_batch_with_remaining_input_rearms_without_any_more_sends() {
        let (tx, queue) = crossbeam_channel::unbounded();
        for i in 0..=UI_EVENT_LIMIT {
            tx.send(i).unwrap();
        }

        let (wake, notifications) = UiWake::channel();
        wake.set_playback_fps(15);
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        let mut observed = Vec::new();
        wake.drain(&queue, |event| observed.push(event));
        assert!(!observed.is_empty() && observed.len() <= UI_EVENT_LIMIT);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Backlog));
        wake.request(Priority::Fast);
        assert!(notifications.is_empty());
        wake.request(Priority::Urgent);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Now));
    }

    #[test]
    fn fast_wakes_coalesce_and_an_urgent_event_upgrades_them() {
        let (wake, notifications) = UiWake::channel();
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        for _ in 0..1_000 {
            wake.request(Priority::Fast);
        }
        assert!(notifications.is_empty());

        wake.request(Priority::Urgent);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.pending.load(Acquire), Priority::Urgent as u8);
        wake.request(Priority::Fast);
        assert!(notifications.is_empty());

        wake.begin_drain();
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.pending.load(Acquire), Priority::Fast as u8);
    }

    #[test]
    fn queued_wake_picks_up_a_new_event_after_the_ui_starts_draining() {
        let (wake, notifications) = UiWake::channel();
        wake.request(Priority::Fast);
        wake.begin_drain();
        wake.request(Priority::Urgent);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.pending.load(Acquire), Priority::Urgent as u8);
        assert!(notifications.is_empty());
    }

    #[test]
    fn fast_wake_tracks_the_active_cap_and_urgent_wake_is_immediate() {
        let (wake, notifications) = UiWake::channel();
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Now));

        wake.begin_drain();
        wake.set_playback_fps(15);
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Playback(15)));
        // Upgrade after the waker has already read the fast request.
        wake.request(Priority::Urgent);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Now));

        wake.begin_drain();
        wake.set_playback_fps(0);
        assert_eq!(wake.state.repaint(), None);
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint(), Some(Repaint::Now));
    }

    #[test]
    fn backlog_repaint_reaches_egui_as_a_short_nonzero_delay() {
        let ctx = Context::default();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |_| {});
        }
        let (repaints, received) = crossbeam_channel::unbounded();
        ctx.set_request_repaint_callback(move |info| {
            let _ = repaints.send(info);
        });
        let wake = UiWake::start(ctx);
        wake.set_playback_fps(15);
        wake.request(Priority::Backlog);
        let timeout = Duration::from_secs(5);
        let continued = received.recv_timeout(timeout).unwrap();
        assert_eq!(continued.viewport_id, ViewportId::ROOT);
        assert!(continued.delay.abs_diff(UI_BACKLOG_DELAY) < Duration::from_millis(1));

        wake.request(Priority::Urgent);
        assert_eq!(
            received.recv_timeout(timeout).unwrap().delay,
            Duration::ZERO
        );
    }

    #[test]
    fn urgent_request_preempts_a_delayed_repaint_on_the_root_viewport() {
        let ctx = Context::default();
        // Consume egui's initial repaint before observing the waker's requests.
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |_| {});
        }
        let (repaints, received) = crossbeam_channel::unbounded();
        ctx.set_request_repaint_callback(move |info| {
            let _ = repaints.send(info);
        });
        let wake = UiWake::start(ctx);
        wake.set_playback_fps(15);
        wake.request(Priority::Fast);
        let timeout = Duration::from_secs(5);
        let fast = received.recv_timeout(timeout).unwrap();
        assert_eq!(fast.viewport_id, ViewportId::ROOT);
        assert!(
            fast.delay.abs_diff(Duration::from_secs_f32(1.0 / 15.0)) < Duration::from_millis(1)
        );

        wake.request(Priority::Urgent);
        let urgent = received.recv_timeout(timeout).unwrap();
        assert_eq!(urgent.viewport_id, ViewportId::ROOT);
        assert_eq!(urgent.delay, Duration::ZERO);
    }
}
