//! Apply headphone controls on the MIDI worker, even without a UI redraw (#117).
//! The worker and UI take the monitor guard before a single deck or sampler
//! lock. The audio callback only sees its existing gain targets.

use super::{controller_controls, wake, Act, App, Hub, UiEvent, Val};
use crate::{audio, mixer};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy)]
struct Controls {
    mix: f32,
    level: f32,
    master: bool,
    decks: [bool; 4],
    sampler: bool,
}

impl Controls {
    fn cue_gain(self) -> f32 {
        mixer::cue_master_balance(1.0 - self.mix) * mixer::headphones_level(self.level)
    }

    fn publish_master(self, enabled: bool) {
        let gain = if enabled && self.master {
            mixer::cue_master_balance(self.mix) * mixer::headphones_level(self.level)
        } else {
            0.0
        };
        audio::HP_MASTER_GAIN.store(gain.to_bits(), Relaxed);
    }
}

// Only changed fields win over a concurrent UI edit. A cue press is
// resolved to a deck and a final on/off state at input time, never replayed.
#[derive(Default)]
struct Pending {
    mix: Option<f32>,
    level: Option<f32>,
    master: Option<bool>,
    decks: [Option<bool>; 4],
    events: u64,
}

#[derive(Default)]
pub(super) struct Monitor {
    ui: Option<Controls>,
    pending: Pending,
    notified: bool,
}

impl Monitor {
    pub(super) fn refresh(&mut self, app: &App) {
        self.ui = Some(Controls {
            mix: app.px.hp_mix,
            level: app.px.hp_level,
            master: app.px.hp_master_cue,
            decks: app.px.mix.map(|strip| strip.cue),
            sampler: app.prefs.sampler.cue,
        });
    }

    fn current(&self) -> Option<Controls> {
        let ui = self.ui?;
        let p = &self.pending;
        Some(Controls {
            mix: p.mix.unwrap_or(ui.mix),
            level: p.level.unwrap_or(ui.level),
            master: p.master.unwrap_or(ui.master),
            decks: std::array::from_fn(|i| p.decks[i].unwrap_or(ui.decks[i])),
            sampler: ui.sampler,
        })
    }

    pub(super) fn cancel(&mut self) {
        // Keep the notification until the UI actually consumes its queue entry.
        self.pending = Pending::default();
    }

    pub(super) fn mirror(&mut self, app: &mut App) {
        self.notified = false;
        let p = std::mem::take(&mut self.pending);
        if app.performance() && !app.prefs.rb.mixer_external {
            if let Some(mix) = p.mix {
                app.px.hp_mix = mix;
            }
            if let Some(level) = p.level {
                app.px.hp_level = level;
            }
            if let Some(master) = p.master {
                app.px.hp_master_cue = master;
            }
            for (strip, cue) in app.px.mix.iter_mut().zip(p.decks) {
                if let Some(on) = cue {
                    strip.cue = on;
                }
            }
            app.midi.handled += p.events;
        }
        self.refresh(app);
    }

    pub(super) fn deck_gain(&self, deck: usize) -> Option<f32> {
        self.current().map(|c| {
            if c.decks[deck] && audio::HP_ACTIVE.load(Relaxed) {
                c.cue_gain()
            } else {
                0.0
            }
        })
    }
}

pub(super) fn handle(hub: &Hub, act: Act, deck: u8, val: Val) -> bool {
    use controller_controls::Action::MasterCue;
    if !matches!(
        act,
        Act::HpMix | Act::HpLevel | Act::HeadCue | Act::Controller(MasterCue)
    ) {
        return false;
    }
    if matches!(val, Val::On(false, _)) {
        return true;
    }
    let Some(n) = hub.deck_ix(deck) else {
        return true;
    };
    let mut monitor = hub.headphones.lock();
    let Some(mut c) = monitor.current() else {
        return false;
    };
    let p = &mut monitor.pending;
    match act {
        Act::HpMix | Act::HpLevel => {
            let Some(position) = val.unit() else {
                return true;
            };
            if act == Act::HpMix {
                c.mix = position;
                p.mix = Some(position);
            } else {
                c.level = position;
                p.level = Some(position);
            }
        }
        Act::HeadCue if matches!(val, Val::On(true, _)) => {
            c.decks[n] = !c.decks[n];
            p.decks[n] = Some(c.decks[n]);
        }
        Act::Controller(MasterCue) if matches!(val, Val::On(true, _)) => {
            c.master = !c.master;
            p.master = Some(c.master);
        }
        _ => return true,
    }
    p.events += 1;
    let notify = !monitor.notified;
    monitor.notified = true;
    let enabled = audio::HP_ACTIVE.load(Relaxed);
    c.publish_master(enabled);
    if enabled {
        let gain = c.cue_gain();
        if act == Act::HeadCue {
            hub.decks[n].lock().cue_gain = if c.decks[n] { gain } else { 0.0 };
        } else if matches!(act, Act::HpMix | Act::HpLevel) {
            for (deck, cue) in hub.decks.iter().zip(c.decks) {
                if cue {
                    deck.lock().cue_gain = gain;
                }
            }
            if c.sampler {
                if let Some(sampler) = crate::sampler::SAMPLER.lock().as_mut() {
                    sampler.cue_gain = gain;
                }
            }
        }
    }
    drop(monitor);
    if notify {
        hub.deliver_ui(UiEvent::Headphones, wake::Priority::Fast);
    }
    true
}

/// Publish the master under the same guard as a worker edit. Return the
/// common cue level for layouts without a MIDI hub.
pub(crate) fn publish(app: &App) -> f32 {
    with_controls(app, |controls| {
        let enabled = app.performance() && audio::HP_ACTIVE.load(Relaxed);
        controls.publish_master(enabled);
        if enabled {
            controls.cue_gain()
        } else {
            0.0
        }
    })
}

/// A sampler frame can overlap a knob move just like a deck frame.
pub(crate) fn with_sampler(app: &App, publish: impl FnOnce(&mut crate::sampler::Engine, f32)) {
    with_controls(app, |controls| {
        let gain = if controls.sampler && audio::HP_ACTIVE.load(Relaxed) {
            controls.cue_gain()
        } else {
            0.0
        };
        if let Some(sampler) = crate::sampler::SAMPLER.lock().as_deref_mut() {
            publish(sampler, gain);
        }
    });
}

fn with_controls<T>(app: &App, publish: impl FnOnce(Controls) -> T) -> T {
    let mut guard = app.midi.hub.as_ref().map(|hub| hub.headphones.lock());
    let mut fallback = Monitor::default();
    let monitor = guard.as_deref_mut().unwrap_or(&mut fallback);
    monitor.refresh(app);
    publish(monitor.current().expect("just refreshed"))
}

#[cfg(test)]
mod tests {
    use crate::audio::{HP_ACTIVE, HP_MASTER_GAIN};
    use crate::midi::{apply_pending, tests::isolated_performance, Device, MidiMap};
    use crate::sampler::{Engine, SAMPLER};
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn ddj400_monitor_runs_before_redraw_and_coalesces_sweeps() {
        const TEST: &str =
            "midi::headphones::tests::ddj400_monitor_runs_before_redraw_and_coalesces_sweeps";
        let Some((mut app, hub)) = isolated_performance(TEST) else {
            return;
        };
        let map = MidiMap::load(
            "DDJ-400",
            Some(include_bytes!("profiles/DDJ-400.csv")),
            None,
        )
        .unwrap();
        let dev = Device::mapped("DDJ-400", "usb".into(), map, true, None);
        let send = |msg| hub.input_message(&dev, msg, 0.0, 0, 0);
        let knob = |cc: u8, raw: u16| {
            send([0xb6, cc, (raw >> 7) as u8]);
            send([0xb6, cc + 0x20, (raw & 127) as u8]);
        };
        let button = |status, key| {
            send([status, key, 127]);
            send([status, key, 0]);
        };
        let queue = app.midi.rx.clone().unwrap();
        let master = || f32::from_bits(HP_MASTER_GAIN.load(Relaxed));
        let deck = |n: usize| hub.decks[n].lock().cue_gain;
        let sampler = || SAMPLER.lock().as_ref().unwrap().cue_gain;
        HP_ACTIVE.store(true, Relaxed);
        *SAMPLER.lock() = Some(Box::new(Engine::new()));
        app.prefs.sampler.cue = true;
        app.push_deck_controls();
        button(0x91, 0x54);
        for raw in 0..4096 {
            knob(0x0d, raw);
            knob(0x0c, 16383 - raw);
        }
        knob(0x0d, 16383);
        knob(0x0c, 0);
        assert_eq!(
            (deck(0), deck(1), sampler(), master()),
            (0.0, 1.0, 1.0, 0.0)
        );
        assert!(!app.px.mix[1].cue);
        assert_eq!(queue.len(), 1);

        // An update between two deck writes must survive the stale UI frame.
        app.push_deck_controls_observing(|_, n| {
            if n == 0 {
                knob(0x0c, 16383);
            }
        });
        assert_eq!((deck(1), sampler(), master()), (0.0, 0.0, 1.0));
        button(0x96, 0x63);
        knob(0x0c, 8192);
        assert_eq!((deck(1), sampler(), master()), (1.0, 1.0, 0.0));
        assert_eq!(queue.len(), 1);
        apply_pending(&mut app, &hub);
        assert!(queue.is_empty());
        assert!(app.px.mix[1].cue && !app.px.hp_master_cue);
        assert_eq!((app.px.hp_mix, app.px.hp_level), (0.5, 1.0));
        app.push_deck_controls();
        assert_eq!((deck(1), sampler(), master()), (1.0, 1.0, 0.0));
        button(0x91, 0x54);
        assert_eq!(deck(1), 0.0);
        assert_eq!(queue.len(), 1);
        apply_pending(&mut app, &hub);
        assert!(!app.px.mix[1].cue);

        // A mixer switch cannot admit a queued level or fresh controller edits.
        knob(0x0d, 0);
        app.prefs.rb.mixer_external = true;
        app.midi.set_external_mixer(true);
        apply_pending(&mut app, &hub);
        assert_eq!(app.px.hp_level, 1.0);
        button(0x90, 0x54);
        knob(0x0d, 8192);
        assert!(queue.is_empty());
        assert_eq!(deck(0), 0.0);
    }
}
