use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui::{Context, ViewportId};
use std::sync::atomic::{
    AtomicU8,
    Ordering::{AcqRel, Acquire, Relaxed},
};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum Priority {
    Fast = 1,
    Urgent = 2,
}

#[derive(Default)]
struct State {
    pending: AtomicU8,
    playback_fps: AtomicU8,
}

impl State {
    /// No outstanding request, immediate repaint (0), or an active playback cap.
    fn repaint_fps(&self) -> Option<u8> {
        match self.pending.load(Acquire) {
            0 => None,
            p if p == Priority::Fast as u8 => Some(self.playback_fps.load(Relaxed)),
            _ => Some(0),
        }
    }
}

/// Workers queue wake-ups without waiting for egui's context lock.
#[derive(Default)]
pub(super) struct UiWake {
    state: Arc<State>,
    notify: Option<Sender<()>>,
    fallback: Option<Context>,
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
        let repaint = ctx.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("midi-ui-wake".into())
            .spawn(move || {
                let root = ViewportId::ROOT;
                while rx.recv().is_ok() {
                    match state.repaint_fps() {
                        None => continue, // The UI already started draining these events.
                        Some(0) => repaint.request_repaint_of(root),
                        Some(fps) => {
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
            wake.fallback = Some(ctx);
        }
        wake
    }

    /// Call after enqueueing the UI event. An urgent event upgrades a pending fast wake.
    pub(super) fn request(&self, priority: Priority) {
        let Some(notify) = &self.notify else {
            if let Some(ctx) = &self.fallback {
                ctx.request_repaint_of(ViewportId::ROOT);
            }
            return;
        };
        let priority = priority as u8;
        if self.state.pending.fetch_max(priority, AcqRel) < priority {
            // A full channel already owes the waker a read of the current priority.
            let _ = notify.try_send(());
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(wake.state.repaint_fps(), Some(0));

        wake.begin_drain();
        wake.set_playback_fps(15);
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint_fps(), Some(15));
        // Upgrade after the waker has already read the fast request.
        wake.request(Priority::Urgent);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint_fps(), Some(0));

        wake.begin_drain();
        wake.set_playback_fps(0);
        assert_eq!(wake.state.repaint_fps(), None);
        wake.request(Priority::Fast);
        notifications.try_recv().unwrap();
        assert_eq!(wake.state.repaint_fps(), Some(0));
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
