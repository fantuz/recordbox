//! Keep a stalled UI from accumulating one message per absolute mixer packet.
//! The engine already received every position. Only a still-pending mirror of
//! the same parameter can be superseded, never a button, delta or tempo pickup.

use super::{
    apply_event, registry, wake, App, Device, Event, Hub, Param, PendingParam, UiEvent, Val,
};
use std::collections::VecDeque;
use std::sync::{atomic::Ordering::Release, Arc};

impl PendingParam {
    pub(super) fn same_control(self, other: Self) -> bool {
        self.param == other.param
            && (self.param == Param::CrossFader
                || (self.deck == other.deck && self.stem_iso == other.stem_iso))
    }
}

pub(super) struct Mirror {
    target: PendingParam,
    device: Arc<str>,
    tag: u32,
    val: Val,
    count: u64,
}

impl Mirror {
    pub(super) fn apply(self, app: &mut App, hub: &Arc<Hub>) {
        let seq = self.target.seq;
        if let Some(f) = registry().get(self.tag) {
            app.midi.handled += self.count;
            apply_event(
                app,
                hub,
                &self.device,
                f,
                self.target.deck + 1,
                self.val,
                true,
                seq,
                None,
                None,
                true,
                None,
            );
        }
        hub.ui_transport_ack.fetch_max(seq, Release);
    }
}

#[derive(Default)]
pub(super) struct Queue {
    // One channel token per row keeps the normal UI drain budget intact.
    rows: VecDeque<Mirror>,
    // Only the suffix after the last non-mixer event can change order.
    // At most 4 * (fader, trim, 3 EQ, 3 stem ISO) + one crossfader.
    open: usize,
}

impl Queue {
    pub(super) fn seal(&mut self) {
        self.open = 0;
    }

    pub(super) fn pop(&mut self) -> Option<Mirror> {
        let next = self.rows.pop_front();
        self.open = self.open.min(self.rows.len());
        next
    }

    fn push(&mut self, target: PendingParam, dev: &Device, ev: Event) -> bool {
        let start = self.rows.len() - self.open;
        let old = self
            .rows
            .iter()
            .skip(start)
            .position(|row| row.target.same_control(target))
            .and_then(|i| self.rows.remove(start + i));
        // Acknowledging a sequence also retires older overlay entries. Move a
        // replaced value to the back so other strips are always applied first.
        let count = if let Some(row) = old {
            row.count + 1
        } else {
            self.open += 1;
            1
        };
        self.rows.push_back(Mirror {
            target,
            device: dev.ui_name.clone(),
            tag: ev.tag,
            val: ev.val,
            count,
        });
        count == 1
    }
}

impl Hub {
    pub(super) fn queue_mixer_mirror(&self, dev: &Device, ev: Event, seq: u64) {
        // Input workers serialize dispatch. Read the actual deck and EQ mode
        // from the accepted write, even if selection has changed since then.
        let target = self.overlay.lock().back().copied().filter(|p| p.seq == seq);
        let Some(target) = target else {
            // An EQ waiting on pickup has no UI-side change either.
            return;
        };
        let queued = {
            let mut queue = self.mixer_mirror.lock();
            queue.push(target, dev, ev) && self.tx.send(UiEvent::Mixer).is_ok()
        };
        if queued {
            self.ui_wake.request(wake::Priority::Fast);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{apply_pending, tests::isolated_performance, MidiMap};
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn stalled_faders_preserve_edges_and_both_eq_modes() {
        const TEST: &str =
            "midi::mixer_mirror::tests::stalled_faders_preserve_edges_and_both_eq_modes";
        let Some((mut app, hub)) = isolated_performance(TEST) else {
            return;
        };
        let dev = Device::mapped("Test", "port".into(), MidiMap::new("Test"), false, None);
        let rx = app.midi.rx.clone().unwrap();
        let send = |name, deck, val| {
            let tag = registry().tag(name);
            assert_ne!(tag, 0);
            hub.deliver(
                &mut hub.routing.lock(),
                &dev,
                Event {
                    entry: 0,
                    tag,
                    deck,
                    val,
                    fast: true,
                },
            );
        };
        let pos = |v| Val::Abs {
            v,
            lo: 0,
            mid: 64,
            hi: 127,
        };
        let limit = wake::UI_EVENT_LIMIT;
        for _ in 0..limit {
            send("ChannelFader", 1, pos(32));
        }
        for i in 0..10_000 {
            send("ChannelFader", 1, pos(i % 128));
            send("ChannelFader", 2, pos(127 - i % 128));
        }
        send("ChannelFader", 1, pos(127));
        assert_eq!(rx.len(), limit + 2);
        assert_eq!(hub.decks[0].lock().ch_fader, 1.0);
        send("EQHigh", 1, pos(0));
        hub.snap.lock().decks[0].stem_iso_on = true;
        send("EQHigh", 1, pos(127));
        assert_eq!(rx.len(), limit + 4);
        send("PlayPause", 1, Val::On(true, 127));
        send("ChannelFader", 1, pos(0));
        send("PlayPause", 1, Val::On(false, 0));
        send("ChannelFader", 1, pos(64));
        assert_eq!(rx.len(), limit + 8, "both edges split the sweep");
        assert_eq!(
            hub.decks[0].lock().ch_fader,
            crate::mixer::channel_fader_gain(0.5, hub.snap.lock().curve)
        );
        let total = hub.seq.load(Relaxed) - 1;
        for _ in 0..=rx.len() {
            if rx.is_empty() {
                break;
            }
            apply_pending(&mut app, &hub);
        }
        assert!(rx.is_empty());
        assert!(hub.overlay.lock().is_empty());
        assert!(hub.mixer_mirror.lock().rows.is_empty());
        assert_eq!(app.midi.handled, total);
        assert_eq!(hub.ui_transport_ack.load(Relaxed), total);
        assert_eq!(app.px.mix[0].eq[2], 0.0);
        assert_eq!(app.px.mix[0].stem_iso[2], 1.0);
        assert_eq!(app.px.mix[0].fader, 0.5);
        assert_eq!(app.px.mix[1].fader, pos(127 - 9999 % 128).unit().unwrap());
    }
}
