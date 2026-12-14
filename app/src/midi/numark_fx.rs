//! Mixtrack Pro FX and Platinum FX share an effect selector, a depth knob and
//! a timing encoder. Mixstream Pro uses four selectors and the same paddle
//! behavior. Each paddle gates the current selection on its own deck.

use super::{Act, App, InClass, Tab, Val, T_BUTTON, T_KNOB7, T_ROTARY};
use crate::fx::{self, Kind, SlotParams, UnitParams};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Select(Kind, bool),
    Paddle,
    Level,
    Beat,
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    use Action::*;
    let mut row = |label: &str, name: &str, ty, action| {
        add(
            Tab::Fx,
            "Numark",
            label,
            name,
            ty,
            action == Paddle,
            Act::NumarkFx(action),
        )
    };
    // Single Beat FX Filter uses its TONE switch for the high-pass sweep.
    for (label, name, kind, high_pass) in [
        ("HPF", "NumarkFXHPF", Kind::Filter, true),
        ("LPF", "NumarkFXLPF", Kind::Filter, false),
        ("Flanger", "NumarkFXFlanger", Kind::Flanger, false),
        ("Echo", "NumarkFXEcho", Kind::Echo, false),
        ("Delay", "NumarkFXDelay", Kind::Delay, false),
        ("Reverb", "NumarkFXReverb", Kind::Reverb, false),
        ("Phaser", "NumarkFXPhaser", Kind::Phaser, false),
    ] {
        row(label, name, T_BUTTON, Select(kind, high_pass));
    }
    row("FX paddle", "NumarkFXPaddle", T_BUTTON, Paddle);
    row("Wet/Dry", "NumarkFXLevel", T_KNOB7, Level);
    row("Beats multiplier", "NumarkFXBeat", T_ROTARY, Beat);
}

impl Action {
    pub(super) fn accepts(self, class: InClass) -> bool {
        match self {
            Self::Select(..) | Self::Paddle => class == InClass::Press,
            Self::Level => class == InClass::Abs,
            Self::Beat => class == InClass::Rel,
        }
    }

    pub(super) fn apply(self, app: &mut App, deck: u8, val: Val) {
        let state = &mut app.midi.numark_fx;
        let slot = &mut state.effect;
        match (self, val) {
            (Self::Select(kind, high_pass), Val::On(true, _)) => {
                if slot.kind != kind {
                    slot.kind = kind;
                    slot.value = fx::default_value(kind);
                }
                slot.btn[0] = high_pass;
            }
            (Self::Paddle, Val::On(on, _)) => {
                // Both latched-up and momentary-down report a nonzero position.
                // The physical switch sends zero on returning to centre. The
                // routing ledger also delivers that edge on remap/disconnect.
                state.decks[usize::from(deck)] = on;
            }
            (Self::Level, _) => {
                if let Some(level) = val.unit() {
                    slot.level = level;
                }
            }
            (Self::Beat, Val::Rel(step)) => {
                let (values, default, _) = fx::beat_table(slot.kind);
                let current = values
                    .iter()
                    .position(|&v| v == slot.value)
                    .unwrap_or(default);
                let next = current.saturating_add_signed(step.signum() as isize);
                if let Some(&value) = values.get(next).or_else(|| values.last()) {
                    slot.value = value;
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct State {
    effect: SlotParams,
    decks: [bool; 4],
}

impl Default for State {
    fn default() -> Self {
        Self {
            effect: SlotParams::new(Kind::Echo),
            decks: [false; 4],
        }
    }
}

impl State {
    pub(super) fn disarm(&mut self) {
        self.decks.fill(false);
    }

    pub(crate) fn active(&self) -> Option<(&'static str, [bool; 4])> {
        if !self.decks.contains(&true) {
            return None;
        }
        let name = match self.effect.kind {
            Kind::Filter if self.effect.btn[0] => "HPF",
            Kind::Filter => "LPF",
            kind => fx::name(kind),
        };
        Some((name, self.decks))
    }

    /// Temporarily use FX1 in the live rack only. Keep the user's saved unit,
    /// assignments, and any edits made with the paddles down intact. Return to
    /// the panel's normal routing as soon as the last paddle comes to centre.
    pub(crate) fn route(&self, unit: &mut UnitParams) {
        if self.decks.contains(&true) {
            unit.assign.fill(false);
            unit.assign[..4].copy_from_slice(&self.decks);
            unit.single = true;
            unit.one = self.effect;
            unit.one.on = true;
            unit.release = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{apply_pending, change_mode, registry, Device, Hub, MidiMap};
    use std::sync::Arc;

    const PRO: &str = "Numark Mixtrack Pro FX";
    const PLATINUM: &str = "Numark Mixtrack Platinum FX";

    fn controller(port: &str, user: Option<&[u8]>) -> Arc<Device> {
        let factory = crate::midi_csv::trial_profile(port).unwrap().csv();
        let map = MidiMap::load(port, Some(factory), user).unwrap();
        Device::mapped(port, port.into(), map, true, None)
    }

    #[test]
    fn mixtrack_invalid_positions_and_user_overrides() {
        for port in [PRO, PLATINUM] {
            let dev = controller(port, None);
            for value in [3, 127, 128, 255] {
                assert!(dev.map.lock().handle(&[0xb8, 3, value], 0.0).is_none());
            }
            let user = format!("@file,1,{port}\nPlayPause,,Button,,B803,,,,,,,,,,\n");
            let other = controller(port, Some(user.as_bytes()));
            let event = other.map.lock().handle(&[0xb8, 3, 127], 0.0).unwrap();
            assert_eq!(event.tag, registry().tag("PlayPause"));
        }
    }

    #[test]
    fn mixtrack_fx_packets_reach_live_rack_and_release_original_deck() {
        // Isolate the live rack and preferences from the caller's profile.
        const TEST: &str =
            "midi::numark_fx::tests::mixtrack_fx_packets_reach_live_rack_and_release_original_deck";
        const CHILD: &str = "RECORDBOX_NUMARK_FX_TEST";
        let Some(profile) = std::env::var_os(CHILD) else {
            let dir = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(CHILD, dir.path())
                .env("PREPDECK_DATA", dir.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        assert_eq!(std::env::var_os("PREPDECK_DATA"), Some(profile));
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        app.prefs.app_mode = 1;
        app.prefs.perf_four = true;
        app.prefs.perf_fx = false;
        app.prefs.fx.mfx.enabled = false;
        app.prefs.quantize = false;
        let (hub, rx) = Hub::new(app.player.decks.clone(), Default::default(), false);
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        app.midi.rx = Some(rx);
        app.midi.hub = Some(hub.clone());
        let pro = controller(PRO, None);
        let platinum = controller(PLATINUM, None);
        let send = |app: &mut App, dev: &Arc<Device>, packet| {
            hub.input_message(dev, packet, 0.0, 0, 0);
            apply_pending(app, &hub);
        };
        crate::ui_fx::sync(&mut app);
        // An existing master assignment must stay out of the paddle path.
        app.px.fx[0].params.assign[fx::MASTER] = true;
        app.px.fx[0].params.slots[0].on = true;
        let original = app.px.fx[0].params;
        for dev in [&pro, &platinum] {
            for (status, note, kind, high_pass) in [
                (0x98, 0, Kind::Filter, true),
                (0x98, 1, Kind::Filter, false),
                (0x98, 2, Kind::Flanger, false),
                (0x99, 4, Kind::Reverb, false),
                (0x99, 5, Kind::Phaser, false),
                (0x99, 3, Kind::Echo, false),
            ] {
                send(&mut app, dev, [status, note, 127]);
                send(&mut app, dev, [status - 0x10, note, 64]);
                let slot = app.midi.numark_fx.effect;
                assert_eq!((slot.kind, slot.btn[0]), (kind, high_pass));
                assert_eq!(app.midi.numark_fx.decks, [false; 4]);
            }
            for (value, level) in [(0, 0.0), (64, 0.5), (127, 1.0)] {
                send(&mut app, dev, [0xb8, 4, value]);
                assert_eq!(app.midi.numark_fx.effect.level, level);
            }
            for (value, beats) in [(1, 2.0), (127, 1.0)] {
                send(&mut app, dev, [0xb8, 5, value]);
                assert_eq!(app.midi.numark_fx.effect.value, beats);
            }
        }
        send(&mut app, &pro, [0xb8, 3, 2]);
        send(&mut app, &pro, [0xb8, 3, 2]);
        assert_eq!(
            app.midi.numark_fx.active(),
            Some(("ECHO", [true, false, false, false]))
        );
        crate::ui_fx::sync(&mut app);
        {
            let mut shared = fx::RACK.lock();
            let rack = shared.as_mut().unwrap();
            let unit = &rack.units[0].params;
            assert!(rack.enabled && unit.single && unit.one.on);
            assert_eq!(unit.assign, [true, false, false, false, false, false]);
            let mut signal = vec![0.0; 32_000 * 2];
            signal[5000 * 2..5480 * 2].fill(0.25);
            for block in signal.chunks_mut(960) {
                rack.process(0, block, 48_000);
            }
            // One beat after the burst at the unloaded deck's 120 BPM.
            assert!(signal[29_000 * 2..29_480 * 2]
                .iter()
                .any(|v| v.abs() > 0.01));
        }
        send(&mut app, &pro, [0xb9, 3, 1]);
        send(&mut app, &platinum, [0xb8, 3, 1]);
        send(&mut app, &pro, [0xb8, 3, 0]);
        assert_eq!(app.midi.numark_fx.decks, [true, true, false, false]);
        hub.release_device(&pro);
        apply_pending(&mut app, &hub);
        assert_eq!(app.midi.numark_fx.decks, [true, false, false, false]);
        send(&mut app, &platinum, [0xb8, 3, 0]);
        for side in [0, 1] {
            send(&mut app, &platinum, [0x92 + side, 8, 127]);
            send(&mut app, &platinum, [0x82 + side, 8, 0]);
            send(&mut app, &platinum, [0xb8 + side, 3, 2]);
            assert!(app.midi.numark_fx.decks[2 + usize::from(side)]);
            send(&mut app, &platinum, [0x90 + side, 8, 127]);
            send(&mut app, &platinum, [0xb8 + side, 3, 0]);
            assert_eq!(app.midi.numark_fx.decks, [false; 4]);
        }
        crate::ui_fx::sync(&mut app);
        assert!(!fx::RACK.lock().as_ref().unwrap().enabled);
        assert!(app.px.fx[0].params == original);
        send(&mut app, &platinum, [0xb9, 3, 1]);
        change_mode(&mut app, 0);
        assert!(app.midi.numark_fx.active().is_none());
    }
}
