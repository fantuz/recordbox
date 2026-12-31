//! Controller presses for the Beat FX switch owner (#117, #324): the unit's BEAT buttons and
//! rotary, the order guard for FX unit presses that only the interface applies, and the FX
//! lamps while no window frame runs.

use super::*;
use crate::fx::switches::{Op, SWITCHES};

/// The Beat FX units an FX press acts on, or what a worker FX press of those units reads:
/// FX ON, effect and beat select, the unit BEAT buttons and rotary, FX MODE, an effect chosen
/// directly and the beat target selectors. Only the selectors always go to the interface;
/// the others hold when the worker refused them.
pub(super) fn fx_units(act: Act) -> [bool; 2] {
    use super::performance::Action as P;
    let unit = |u: u8| std::array::from_fn(|i| i == usize::from(u) % 2);
    match act {
        Act::FxOn(u, _)
        | Act::FxSelect(u, ..)
        | Act::FxBeat(u, ..)
        | Act::FxUnitBeat(u, _)
        | Act::FxUnitBeatRot(u)
        | Act::FxMode(u)
        | Act::FxSelectKind(u, ..) => unit(u),
        Act::Performance(P::FxBeatTarget(Some((u, _))) | P::FxBeatSelect(u, _)) => {
            unit((u % 2) as u8)
        }
        Act::Performance(P::FxBeatTarget(None)) => [true; 2],
        _ => [false; 2],
    }
}

impl Hub {
    /// An FX unit press of `unit` is queued for the interface, or the interface has applied it
    /// but not yet sent what it changed to the switch owner. A worker FX press of that unit
    /// then waits behind it, so the two apply in the order they were pressed (#324): a beat
    /// target selector followed by BEAT > steps the new target only, and a press the worker
    /// refused (channel full) is not overtaken by a later one the owner takes.
    pub(super) fn fx_blocked(&self, route: &Routing, unit: usize) -> bool {
        route.fx_hold[unit % 2] > self.fx_ack.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Record an FX unit press that is going to the interface (`fast_done` false): presses,
    /// steps and positions hold the units they act on; releases hold nothing.
    pub(super) fn hold_fx(route: &mut Routing, act: Act, val: Val, seq: u64) {
        if matches!(val, Val::On(false, _) | Val::Rel(0)) {
            return;
        }
        for (hold, held) in route.fx_hold.iter_mut().zip(fx_units(act)) {
            if held {
                *hold = (*hold).max(seq);
            }
        }
    }

    /// The unit's BEAT < / > buttons and the BEAT rotary, relative or absolute, with the beat
    /// target the interface published (#117).
    pub(super) fn fx_unit_beat(&self, route: &Routing, act: Act, val: Val) -> bool {
        let (unit, op) = match (act, val) {
            (Act::FxUnitBeat(u, dir), Val::On(true, _)) => (u, Some(dir)),
            (Act::FxUnitBeatRot(u), Val::Rel(rel)) if rel != 0 => (u, Some(rel.signum())),
            (Act::FxUnitBeatRot(u), _) if val.unit().is_some() => (u, None),
            // A release or a rotary at rest: nothing for the owner.
            _ => return false,
        };
        let target = self.snap.lock().fx_beat_target[usize::from(unit) % 2];
        let op = match (op, val.unit()) {
            (Some(dir), _) => Op::UnitBeat { target, dir },
            (None, Some(pos)) => Op::UnitBeatAt { target, pos },
            (None, None) => return false,
        };
        self.fx_switch(route, unit, op)
    }

    /// FX ON and FX MODE lamps and the DDJ-GRV6 FX beat indicator from the switch owner's
    /// state while no frame runs (#117): the
    /// owner changes ON and the beat on its own then, and the interface's lamps would keep
    /// showing the state from before the window went away. A frame's `leds` reads the same
    /// state through `ui_fx::switch_view`.
    pub(crate) fn fx_switch_lamps(&self) {
        let Some(owned) = SWITCHES.snapshot().filter(|p| p.seeded) else {
            return;
        };
        let devs: Vec<Arc<Device>> = self
            .devices
            .lock()
            .iter()
            .filter(|d| d.has_output())
            .cloned()
            .collect();
        if devs.is_empty() {
            return;
        }
        let count = self.snap.lock().count;
        let reg = registry();
        refresh_feedback(&devs, |dev| {
            dev.set_named("FX1BeatMultiplier", 0, |_| {
                feedback::grv6_fx_beat(&owned.units[0].params)
            });
            for (tag, deck) in dev.out_keys() {
                // (A per-deck row of a deck the layout does not show keeps its lamp.)
                if deck > count {
                    continue;
                }
                let lit = match reg.get(tag).map(|f| f.act) {
                    Some(Act::FxOn(u, s)) => fx_on_lit(&owned.units[usize::from(u) % 2], s),
                    Some(Act::FxMode(u)) => owned.units[usize::from(u) % 2].params.single,
                    _ => continue,
                };
                dev.set_led(tag, deck, if lit { Led::On } else { Led::Off });
            }
        });
    }
}

/// Whether FX ON button `s` is lit: the single-mode effect on its first button, a multi slot on
/// its own.
pub(super) fn fx_on_lit(unit: &crate::fx::switches::FxCore, s: u8) -> bool {
    let p = &unit.params;
    if p.single {
        s == 0 && p.one.on
    } else {
        p.slots[usize::from(s) % 3].on
    }
}

/// The interface has sent the owner every switch edit it made up to controller message
/// `handled`, so worker FX presses held behind FX unit presses up to it may go (#324).
pub(crate) fn fx_switches_sent(app: &App, handled: u64) {
    if let Some(hub) = &app.midi.hub {
        hub.fx_ack
            .fetch_max(handled, std::sync::atomic::Ordering::AcqRel);
    }
}
