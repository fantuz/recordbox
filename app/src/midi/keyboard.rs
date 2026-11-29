//! Keyboard mode in the DDJ-GRV6 operating instructions, pp. 75–76.
use super::{Act, App, Led, Tab, Val, T_BUTTON, T_PAD};
use crate::model::CueKind;
use crate::pads::{key_at_in, key_lit, key_pad_pos, PadMode};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Mode,
    Pad(u8),
    Delete(u8),
    Page(i8),
}

#[cfg(test)]
mod tests;

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    let mut row = |display: &str, name: &str, kind, action| {
        add(Tab::Pad, "Keyboard", display, name, kind, true, Act::Keyboard(action))
    };
    row("Keyboard Mode", "Keyboard", T_BUTTON, Action::Mode);
    for slot in 0..8 {
        let n = slot + 1;
        row(&format!("Keyboard Pad{n}"), &format!("PAD{n}_Keyboard"), T_PAD, Action::Pad(slot));
        if slot < 6 {
            row(&format!("Keyboard Delete Hot Cue {n}"), &format!("PAD{n}_Keyboard+Shift"), T_PAD, Action::Delete(slot));
        }
    }
    for (side, step) in [("Left", -1), ("Right", 1)] {
        row(&format!("Keyboard Page {side}"), &format!("Parameter1{side}_Keyboard"), T_PAD, Action::Page(step));
    }
}

impl Action {
    pub(super) fn apply(self, app: &mut App, n: u8, value: Val) {
        let Val::On(down, _) = value else { return };
        match self {
            Self::Pad(slot) => app.with_deck(n, |a| a.keyboard_midi_note(slot, down)),
            _ if !down => {}
            Self::Mode => app.with_deck(n, |a| { a.set_pad_mode(PadMode::Keyboard); }),
            Self::Delete(slot) => app.with_deck(n, |a| {
                if a.deck.audio.is_none() { return; }
                let slot = i32::from(slot);
                if a.deck.cues.iter().any(|c| c.kind == CueKind::Hot && c.slot == slot) {
                    a.clear_hot_cue(slot);
                    if a.deck.keyboard_cue().is_none() {
                        a.deck.keyboard.cue = None;
                    }
                }
            }),
            Self::Page(step) => app.step_keyboard_page(n, step),
        }
    }

    pub(super) fn led(self, app: &App, n: u8, loaded: bool) -> Led {
        let active = app.px.pad_mode[usize::from(n)] == PadMode::Keyboard.code();
        let on = |lit| if lit { Led::On } else { Led::Off };
        if self == Self::Mode { return on(active); }
        if !active || !loaded { return Led::Off; }
        let deck = app.deck_of(n);
        let page = app.keyboard_page(n);
        match self {
            Self::Pad(slot) if !deck.keyboard_selecting() => {
                let key = key_at_in(key_pad_pos(page, usize::from(slot)), app.key_scale1());
                on(key_lit(key, deck.x.key_shift, deck.x.key_sync))
            }
            Self::Pad(slot) | Self::Delete(slot) => {
                match deck.cues.iter().find(|c| c.kind == CueKind::Hot && c.slot == i32::from(slot)) {
                    Some(cue) => Led::Value(super::hot_cue_led(cue.color, cue.slot, cue.end.is_some(), app.prefs.pads.hot_cue_color)),
                    None => Led::Off,
                }
            }
            Self::Page(step) => on(if step < 0 { page > 1 } else { page < 5 }),
            Self::Mode => on(active),
        }
    }
}
