//! GRID ADJUST and GRID SLIDE from a controller (#321). While either button is held, the
//! deck's jog edits its beat grid instead of scratching or bending: GRID ADJUST changes the
//! beat interval and GRID SLIDE moves the whole grid, as rekordbox does with its controllers.
//!
//! The MIDI worker owns the held mode of each deck and counts the jog's rotation
//! (`GridJogs`); nothing reaches the audio callback. Grid edits write the library, so the
//! interface applies the turned amount once per frame with the grid panel's own operations
//! (`App::grid_shift`, `App::grid_scale_bpm`), which refuse a locked grid (Analysis Lock)
//! and a busy library as they do for the mouse. The first change of a hold records Undo as
//! one click of the panel's button does and later ones extend it, so a whole hold undoes as
//! that one click (`App::grid_edit_in_hold`). With no frame (a minimised or
//! stalled window) the turn waits in `GridJogs` and is applied when frames resume.
//!
//! The momentary hold goes through `routing::Routing::hold`, so a release the controller
//! never sends (port loss, MIDI Learn, a mode or deck layer change) still returns the jog to
//! normal.

use super::{App, Device, Hub, Routing, Val};

#[cfg(test)]
mod tests;

/// What a held button makes of the jog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridEdit {
    /// GRID ADJUST: the beat interval, 0.01 BPM a step. Clockwise widens the beats (a lower
    /// BPM), as the panel's "Expand beat intervals" button does.
    Adjust,
    /// GRID SLIDE: the whole grid, 1 ms a step. Clockwise moves it later (to the right), as
    /// "Shift Beatgrid right" does.
    Slide,
}

impl GridEdit {
    const ALL: [GridEdit; 2] = [GridEdit::Adjust, GridEdit::Slide];

    fn ix(self) -> usize {
        self as usize
    }
}

/// Grid steps in one revolution of the jog: a step is one click of the grid panel's buttons
/// (1 ms or 0.01 BPM), so 3.6 degrees of the platter equal one click on every controller,
/// whatever its counts per revolution.
pub(super) const STEPS_PER_TURN: f64 = 100.0;
/// GRID SLIDE: seconds a step.
const SLIDE_STEP: f64 = 0.001;
/// GRID ADJUST: BPM a step.
const ADJUST_STEP: f64 = 0.01;

/// The worker's side: which button holds each deck's jog and how far it has turned.
#[derive(Clone, Copy, Default)]
struct Held {
    held: [bool; 2],
    /// The latest pressed of the buttons still held.
    active: Option<GridEdit>,
    /// Revolutions turned while each button held the jog, since the hub started.
    turned: [f64; 2],
    /// Presses of each button: a new one starts a new Undo step on the interface.
    presses: [u64; 2],
}

/// The interface's side: how much of each deck's turn it has applied.
#[derive(Clone, Copy, Default)]
struct Applied {
    steps: [i64; 2],
    presses: [u64; 2],
    /// The track whose Undo step the current hold opened.
    open: [Option<i64>; 2],
    /// The current hold was refused (a locked grid, no grid): its turns are dropped.
    refused: [bool; 2],
}

#[derive(Default)]
pub(crate) struct GridJogs {
    decks: [Held; 4],
    applied: [Applied; 4],
}

impl GridJogs {
    fn press(&mut self, n: usize, edit: GridEdit) {
        let d = &mut self.decks[n];
        d.held[edit.ix()] = true;
        d.active = Some(edit);
        d.presses[edit.ix()] += 1;
    }

    fn release(&mut self, n: usize, edit: GridEdit) {
        let d = &mut self.decks[n];
        d.held[edit.ix()] = false;
        if d.active == Some(edit) {
            d.active = GridEdit::ALL.into_iter().find(|e| d.held[e.ix()]);
        }
    }

    /// The button holding deck `n`'s jog, if any.
    pub(super) fn active(&self, n: usize) -> Option<GridEdit> {
        self.decks.get(n).and_then(|d| d.active)
    }

    #[cfg(test)]
    pub(super) fn turned(&self, n: usize, edit: GridEdit) -> f64 {
        self.decks[n].turned[edit.ix()]
    }
}

impl Hub {
    /// A GRID ADJUST or GRID SLIDE press or release, on the worker. A press ends a scratch
    /// or bend in progress on that deck, as when another platter takes over.
    pub(super) fn grid_hold(&self, route: &mut Routing, n: usize, edit: GridEdit, val: Val) {
        match val {
            Val::On(true, _) => {
                self.hand_jog_to_grid(route, n);
                self.grid_jogs.lock().press(n, edit);
            }
            Val::On(false, _) => self.grid_jogs.lock().release(n, edit),
            _ => {}
        }
    }

    /// A jog message while a grid button holds deck `n`: its counts are kept for the
    /// interface instead of moving the record. True when the message is used up here
    /// (also touches and a player's speed reports, which do nothing meanwhile).
    pub(super) fn grid_turn(&self, dev: &Device, n: usize, val: Val) -> bool {
        if self.grid_jogs.lock().active(n).is_none() {
            return false;
        }
        if let Val::Jog { delta, .. } = val {
            let cpr = dev.jog.lock()[n].jog.cpr;
            if cpr > 0.0 && delta != 0 {
                let mut jogs = self.grid_jogs.lock();
                if let Some(edit) = jogs.active(n) {
                    jogs.decks[n].turned[edit.ix()] += f64::from(delta) / cpr;
                }
            }
        }
        true
    }
}

/// Once a frame: apply what each deck's jog turned while a grid button held it.
pub(super) fn apply(app: &mut App, hub: &Hub) {
    for n in 0..usize::from(app.deck_count().min(4)) {
        for edit in GridEdit::ALL {
            apply_one(app, hub, n, edit);
        }
    }
}

fn apply_one(app: &mut App, hub: &Hub, n: usize, edit: GridEdit) {
    let i = edit.ix();
    let (steps, presses, open) = {
        let mut jogs = hub.grid_jogs.lock();
        let held = jogs.decks[n];
        let target = (held.turned[i] * STEPS_PER_TURN).round() as i64;
        let a = &mut jogs.applied[n];
        if a.presses[i] != held.presses[i] {
            a.presses[i] = held.presses[i];
            a.open[i] = None;
            a.refused[i] = false;
        }
        let steps = target - a.steps[i];
        a.steps[i] = target;
        if steps == 0 || a.refused[i] {
            return;
        }
        (steps, a.presses[i], a.open[i])
    };
    let applied = app.with_deck(n as u8, |a| {
        let track = a.deck.track;
        let first = open.is_none() || open != track;
        let changed = a.grid_edit_in_hold(first, |a| match edit {
            GridEdit::Slide => a.grid_shift(steps as f64 * SLIDE_STEP),
            GridEdit::Adjust => {
                let k = steps as f64 * ADJUST_STEP;
                a.grid_scale_bpm(|bpm| ((bpm - k) * 100.0).round() / 100.0)
            }
        });
        changed.then_some(track).flatten()
    });
    let mut jogs = hub.grid_jogs.lock();
    let a = &mut jogs.applied[n];
    // A newer press may have arrived meanwhile: it starts afresh.
    if a.presses[i] == presses {
        match applied {
            Some(track) => a.open[i] = Some(track),
            None => a.refused[i] = true,
        }
    }
}
