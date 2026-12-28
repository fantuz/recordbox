//! Controls shared by all-in-one players, and OPUS-QUAD layer and touch notifications.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    LoopSelect,
    LoopToggle,
    LoopRetrigger,
    Jump(i32),
    JumpSize(i32),
    FxTime(u8),
    DeckSelect,
    ControlMode,
    Needle,
    Memory,
    MemoryCall(i32),
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    use Action::*;
    for (name, action, kind, per_deck) in [
        ("BeatLoopSelect", LoopSelect, T_ROTARY, true),
        ("BeatLoopToggle", LoopToggle, T_BUTTON, true),
        ("OpusLoopInRetrigger", LoopRetrigger, T_BUTTON, true),
        ("BeatJumpBack", Jump(-1), T_BUTTON, true),
        ("BeatJumpFwd", Jump(1), T_BUTTON, true),
        ("BeatJumpSizeDown", JumpSize(-1), T_BUTTON, true),
        ("BeatJumpSizeUp", JumpSize(1), T_BUTTON, true),
        ("FX1Time", FxTime(0), T_ROTARY, false),
        ("FX2Time", FxTime(1), T_ROTARY, false),
        ("FX1AdjustTime", FxTime(0), T_ROTARY, false),
        ("FX2AdjustTime", FxTime(1), T_ROTARY, false),
        ("OpusDeckSelect", DeckSelect, T_BUTTON, true),
        ("OpusControlMode", ControlMode, T_BUTTON, true),
        ("OpusNeedlePosition", Needle, T_VALUE, true),
        // XDJ players also reserve zero for release and use 1..=127 for position.
        ("XDJNeedlePosition", Needle, T_VALUE, true),
        ("OpusMemory", Memory, T_BUTTON, true),
        ("OpusMemoryPrev", MemoryCall(-1), T_BUTTON, true),
        ("OpusMemoryNext", MemoryCall(1), T_BUTTON, true),
    ] {
        add(Tab::None, "", "", name, kind, per_deck, Act::Opus(action));
    }
    add(Tab::None, "", "", "OpusShift", T_BUTTON, true, Act::Shift);
}

/// Native exports use generic function names at these known OPUS addresses.
pub(super) fn native_alias(e: &Entry) -> Option<&'static str> {
    let n = u16::from(e.deck.checked_sub(1)?);
    if n > 3 {
        return None;
    }
    let base = e.code.checked_sub(n << 8)?;
    match (e.name.as_str(), base, e.kind) {
        ("DeckState", 0x9003, Kind::Button) => Some("OpusDeckSelect"),
        ("LoopHalfDouble", 0xB02E, Kind::Rotary) => Some("BeatLoopSelect"),
        ("AutoLoop", 0x9043, Kind::Button) => Some("BeatLoopToggle"),
        ("NeedleSearch", 0xB01C, Kind::Value) => Some("OpusNeedlePosition"),
        ("Shift", 0x903F, Kind::Button) => Some("OpusShift"),
        _ => None,
    }
}

/// SHIFT is wired as its own note for these controls. Explicit shifted pad,
/// browse and jog addresses are already distinct rows in the published map.
pub(super) fn shifted(act: Act) -> Option<&'static str> {
    match act {
        Act::Cue => Some("OpusMemory"),
        Act::Track(-1) => Some("OpusMemoryPrev"),
        Act::Track(1) => Some("OpusMemoryNext"),
        Act::LoopIn => Some("OpusLoopInRetrigger"),
        Act::Stub(Stub::SlipReverse) => Some("Reverse"),
        Act::FxTapLong(0) => Some("FX1AutoBeat"),
        _ => None,
    }
}

impl Action {
    pub(super) fn accepts(self, class: InClass) -> bool {
        class
            == match self {
                Self::LoopSelect | Self::FxTime(_) => InClass::Rel,
                Self::Needle => InClass::Abs,
                _ => InClass::Press,
            }
    }

    pub(super) fn route(
        self,
        hub: &Hub,
        route: &mut Routing,
        dev: &Arc<Device>,
        ev: &mut Event,
    ) -> bool {
        match (self, ev.val) {
            (Self::DeckSelect, Val::On(true, _)) if (1..=4).contains(&ev.deck) => {
                // Layers are 1/3 on the left and 2/4 on the right.
                let n = usize::from(ev.deck - 1);
                dev.opus_layers[n % 2].store(ev.deck, Relaxed);
                hub.release_controller_deck(route, dev, ((ev.deck - 1) ^ 2) + 1);
            }
            (Self::ControlMode, Val::On(false, _)) => {
                hub.release_controller_deck(route, dev, ev.deck)
            }
            (Self::Needle, value) => {
                let byte = match value {
                    Val::Raw(v) => v,
                    // The exported factory row is a Value scaled to 0..16383.
                    Val::Abs { .. } => {
                        ((value.position14().unwrap_or(0) * 127 + 8191) / 16383) as u8
                    }
                    _ => return false,
                };
                if !(1..=127).contains(&byte) {
                    return false;
                } // finger-up or malformed data
                let Some(n) = hub.deck_ix(ev.deck) else {
                    return false;
                };
                ev.deck = n as u8 + 1;
                let step = (u16::from(byte - 1) * 400 + 63) / 126;
                ev.val = Val::Needle {
                    step,
                    held: route.jog_held(ev.deck),
                };
            }
            _ => {}
        }
        true
    }

    pub(super) fn apply(self, app: &mut App, n: u8, val: Val) {
        if matches!(
            (self, val),
            (Self::LoopSelect, Val::Rel(_)) | (Self::JumpSize(_), Val::On(true, _))
        ) {
            // Each untouched deck starts at the size showing before this physical
            // selector first moves; its next layer must not inherit that movement.
            for size in &mut app.px.parked_loop {
                size.get_or_insert(app.prefs.loop_beats);
            }
        }
        match (self, val) {
            (Self::LoopSelect, Val::Rel(steps)) => {
                app.with_deck(n, |a| a.select_loop_steps(steps, true))
            }
            (Self::JumpSize(steps), Val::On(true, _)) => {
                app.with_deck(n, |a| a.select_loop_steps(steps, false))
            }
            (Self::LoopToggle, Val::On(true, _)) => app.with_deck(n, |a| {
                if a.loop_active().is_some() {
                    a.loop_exit();
                } else {
                    a.auto_loop(a.prefs.loop_beats);
                }
            }),
            (Self::LoopRetrigger, Val::On(true, _)) => app.with_deck(n, |a| {
                if let Some((start, _)) = a.loop_active() {
                    a.seek(start);
                }
            }),
            (Self::Jump(dir), Val::On(true, _)) => {
                app.with_deck(n, |a| a.loop_jump(a.prefs.loop_beats * f64::from(dir)))
            }
            (Self::FxTime(u), Val::Rel(steps)) if steps != 0 => {
                let unit = &app.px.fx[usize::from(u)];
                let target = unit
                    .params
                    .assign
                    .iter()
                    .position(|&on| on)
                    .unwrap_or(crate::fx::MASTER);
                let bpm = if !unit.auto {
                    unit.tap_bpm
                } else if target == crate::fx::SAMPLER {
                    app.prefs.sampler.bpm.clamp(40.0, 499.0)
                } else {
                    let deck = if target == crate::fx::MASTER {
                        app.px.master
                    } else {
                        target as u8
                    };
                    app.with_deck(deck.min(3), |a| {
                        if a.deck.track.is_some() {
                            a.effective_bpm() as f32
                        } else {
                            120.0
                        }
                    })
                };
                adjust_time(&mut app.px.fx[usize::from(u)], steps, bpm);
            }
            (Self::DeckSelect, Val::On(true, _)) => app.activate_deck(n),
            (Self::Needle, Val::Needle { step, held }) => {
                let lock = app.prefs.midi.needle_lock;
                app.with_deck(n, |a| a.needle_at_step(step, lock, held));
            }
            (Self::MemoryCall(dir), Val::On(true, _)) => app.with_deck(n, |a| {
                let previous = a.deck.cue_point;
                a.memory_jump(dir);
                a.midi.opus_called_memory[n as usize] = (previous != a.deck.cue_point)
                    .then(|| {
                        a.deck
                            .cues
                            .iter()
                            .find(|cue| {
                                cue.kind == CueKind::Memory
                                    && (cue.start - a.deck.cue_point).abs() < 0.001
                            })
                            .map(|cue| (cue.track_id, cue.id))
                    })
                    .flatten();
            }),
            (Self::Memory, Val::On(true, _)) => app.with_deck(n, |a| {
                let called = a.midi.opus_called_memory[n as usize].take();
                let cue = a.deck.cues.iter().find(|cue| {
                    called == Some((cue.track_id, cue.id))
                        && (cue.start - a.deck.cue_point).abs() < 0.001
                        && ((!a.playing() && (a.pos() - cue.start).abs() < 0.005)
                            || cue
                                .end
                                .is_some_and(|end| a.loop_active() == Some((cue.start, end))))
                });
                if let Some(id) = cue.map(|c| c.id) {
                    a.delete_cue(id);
                } else {
                    a.memory_set();
                }
            }),
            _ => {}
        }
    }
}

/// Millisecond limits shared by TIME encoders and the RX3 slider.
pub(super) fn time_range(kind: crate::fx::Kind) -> Option<(f32, f32)> {
    use crate::fx::Kind::*;
    Some(match kind {
        Delay | Echo => (1.0, 4000.0),
        PingPong | Spiral | SlipRoll | Roll | VinylBrake | Helix => (10.0, 4000.0),
        Trans => (10.0, 16000.0),
        Filter | Flanger | Phaser => (10.0, 32000.0),
        _ => return None,
    })
}

fn adjust_time(fx: &mut crate::ui_fx::FxUi, steps: i32, bpm: f32) {
    use crate::fx::Kind::*;
    let params = &mut fx.params;
    let sp = if params.single {
        &mut params.one
    } else {
        &mut params.slots[0]
    };
    let (min, max) = match sp.kind {
        Reverb => {
            // Single mode exposes the same room-size parameter on its first knob.
            let room = if params.single {
                crate::fx::reverb_room(sp.knob[0]) as f32
            } else {
                sp.value
            };
            sp.value = (room + steps as f32).clamp(1.0, 100.0);
            if params.single {
                sp.knob[0] = match sp.value as i32 {
                    1 => 0.0,
                    2..=49 => (sp.value - 0.5) / 49.0 * 0.48627,
                    50 => 0.5,
                    51..=99 => 0.51373 + (sp.value - 49.5) / 50.0 * 0.48627,
                    _ => 1.0,
                };
            }
            return;
        }
        Pitch => {
            let knob = sp.knob[0];
            let pitch = if params.single && (knob - 0.5).abs() > 0.02 {
                (knob - 0.5) * 200.0
            } else {
                sp.value
            };
            sp.value = (pitch.round() + steps as f32).clamp(-50.0, 100.0);
            if params.single {
                sp.knob[0] = 0.5;
            }
            return;
        }
        other => match time_range(other) {
            Some(range) => range,
            None => return,
        },
    };
    let from = sp.time_ms.unwrap_or_else(|| {
        let bpm = if bpm.is_finite() && bpm > 0.0 {
            bpm.clamp(20.0, 1000.0)
        } else {
            120.0
        };
        (60000.0 / bpm * sp.value.abs()).round()
    });
    sp.time_ms = Some((from + steps as f32).clamp(min, max));
}
