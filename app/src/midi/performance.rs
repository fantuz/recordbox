//! Performance controls shared by the factory CSV importer and MIDI Learn. Actions
//! use the same deck, pad and effect state as the on-screen controls.
use super::{
    Act, App, Hub, InClass, Stub, Tab, Val, T_BUTTON, T_INDICATOR, T_KNOB7, T_PAD, T_ROTARY,
};
use crate::model::{Cue, CueKind};
use crate::pads::PadMode;
use crate::sampler_ext::SmpAct;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Action {
    KeyPad(u8),
    KeyPage(i8),
    Censor(u8),
    CensorCall(bool),
    CensorBeat(bool),
    JumpBank(bool),
    Jump(i8),
    ActiveLoop(CueKind, bool),
    LoopBox(bool),
    VinylState,
    EqCurve,
    SamplerTap,
    FxBeatTarget(Option<(usize, usize)>),
    FxBeatSelect(usize, usize),
    ReleaseFxLed(usize),
    Record,
    PadFxPage(u8),
    Bank(u8),
    CfxOn,
    CfxSub,
    FxAuto(bool),
    ChannelCurve(u8),
    MfxKnob(u8),
    MfxOn(u8),
    MfxAbort(u8),
    MfxAssign(u8, bool),
    MfxSelect(u8, i8),
    MfxVolume,
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    use Act::Performance as P;
    use Action::*;
    const CENSOR: [&str; 8] = [
        "FX 1", "FX 2", "FX 3", "FX 4", "In", "Out", "Clear", "On/Off",
    ];
    for (family, mode) in [
        ("KeyShift", PadMode::KeyShift),
        ("ActiveCensor", PadMode::ActiveCensor),
    ] {
        add(
            Tab::Pad,
            family,
            &format!("{family} Mode"),
            family,
            T_BUTTON,
            true,
            Act::PadMode(mode.code()),
        );
    }
    for slot in 0..16 {
        let n = slot + 1;
        add(
            Tab::Pad,
            "KeyShift",
            &format!("KeyShift Pad{n}"),
            &format!("PAD{n}_KeyShift"),
            T_PAD,
            true,
            P(KeyPad(slot)),
        );
        for (family, action) in [
            ("KeyShift", P(KeyPad(slot))),
            ("BeatJump", Act::BeatJumpPad(slot)),
            ("BeatLoop", Act::BeatLoopPad(slot)),
            ("PadFx1", Act::Stub(Stub::PadFx(1, slot))),
            ("PadFx2", Act::Stub(Stub::PadFx(2, slot))),
        ] {
            add(
                Tab::None,
                "",
                "",
                &format!("PAD{n}_{family}+Shift"),
                T_PAD,
                true,
                action,
            );
        }
    }
    for (slot, label) in CENSOR.iter().enumerate() {
        let name = format!("PAD{}_ActiveCensor", slot + 1);
        let action = P(Censor(slot as u8));
        add(
            Tab::Pad,
            "ActiveCensor",
            &format!("ActiveCensor {label}"),
            &name,
            T_PAD,
            true,
            action,
        );
        add(
            Tab::None,
            "",
            "",
            &format!("{name}+Shift"),
            T_PAD,
            true,
            action,
        );
    }
    for (side, right, step) in [("Left", false, -1), ("Right", true, 1)] {
        for (family, parameter, display, action, kind) in [
            ("KeyShift", 1, "Page", KeyPage(step), T_PAD),
            ("ActiveCensor", 1, "Call", CensorCall(right), T_BUTTON),
            ("ActiveCensor", 2, "Beat", CensorBeat(right), T_BUTTON),
            ("BeatJump", 2, "Bank", JumpBank(right), T_BUTTON),
        ] {
            add(
                Tab::Pad,
                family,
                &format!("{family} {display} {side}"),
                &format!("Parameter{parameter}{side}_{family}"),
                kind,
                true,
                P(action),
            );
        }
        add(
            Tab::None,
            "",
            "",
            &format!("Page{side}_BeatJump"),
            T_BUTTON,
            true,
            P(JumpBank(right)),
        );
        for bank in 1..=2 {
            add(
                Tab::None,
                "",
                "",
                &format!("Page{side}_PadFx{bank}"),
                T_BUTTON,
                true,
                P(PadFxPage(u8::from(right))),
            );
        }
        add(
            Tab::None,
            "",
            "",
            &format!("Parameter1{side}_VelocitySampler"),
            T_BUTTON,
            true,
            Act::SamplerBank(i32::from(step)),
        );
    }
    for beats in [4, 8, 16] {
        for (suffix, amount) in [("Fwd", beats), ("Prev", -beats)] {
            add(
                Tab::None,
                "",
                "",
                &format!("Jump{beats}{suffix}"),
                T_BUTTON,
                true,
                P(Jump(amount)),
            );
        }
    }
    for slot in 0..4 {
        add(
            Tab::None,
            "",
            "",
            &format!("PAD{}_Bank", slot + 1),
            T_BUTTON,
            true,
            P(Bank(slot)),
        );
    }
    for (kind, suffix, label) in [
        (CueKind::Hot, "HotCue", "Hot Cue"),
        (CueKind::Memory, "MemCue", "Memory Cue"),
    ] {
        for (select, verb) in [(true, "Select"), (false, "Off")] {
            add(
                Tab::Deck,
                "Loop",
                &format!("Active Loop {verb} ({label})"),
                &format!("ActiveLoop{verb}{suffix}"),
                T_BUTTON,
                true,
                P(ActiveLoop(kind, select)),
            );
        }
    }
    add(
        Tab::None,
        "",
        "",
        "AutoLoopMode",
        T_BUTTON,
        true,
        P(LoopBox(false)),
    );
    add(
        Tab::None,
        "",
        "",
        "ManualLoopMode",
        T_BUTTON,
        true,
        P(LoopBox(true)),
    );
    add(
        Tab::None,
        "",
        "",
        "VinylState",
        T_BUTTON,
        true,
        P(VinylState),
    );
    add(Tab::None, "", "", "EqCurve", T_BUTTON, false, P(EqCurve));
    add(
        Tab::Sampler,
        "",
        "Sampler Tap BPM",
        "SamplerTapBpm",
        T_BUTTON,
        false,
        P(SamplerTap),
    );
    add(Tab::Other, "", "Record", "Rec", T_BUTTON, false, P(Record));
    for unit in 0..2 {
        for slot in 0..3 {
            add(
                Tab::None,
                "",
                "",
                &format!("Fx{}-{}_BeatTarget", unit + 1, slot + 1),
                T_BUTTON,
                false,
                P(FxBeatTarget(Some((unit, slot)))),
            );
            // FLX6 E1 2-1 reports the selected slot, unlike a toggle button.
            add(
                Tab::None,
                "",
                "",
                &format!("Fx{}-{}_BeatSelect", unit + 1, slot + 1),
                T_BUTTON,
                false,
                P(FxBeatSelect(unit, slot)),
            );
        }
    }
    add(
        Tab::None,
        "",
        "",
        "DeselectAllFxBeatTarget",
        T_BUTTON,
        false,
        P(FxBeatTarget(None)),
    );
    for (unit, side) in ["Left", "Right"].into_iter().enumerate() {
        add(
            Tab::None,
            "",
            "",
            &format!("ReleaseFxIlluminationPad{side}"),
            T_INDICATOR,
            false,
            P(ReleaseFxLed(unit)),
        );
    }
    for (name, per_deck, action) in [
        ("ForwardDdjRz", false, Act::Forward),
        ("LoadDdjRz", true, Act::Load),
        ("AddToTagListDdjRz", false, Act::TagList),
        ("RelatedTracksDdjRz", false, Act::Related),
    ] {
        add(Tab::None, "", "", name, T_BUTTON, per_deck, action);
    }
    for (part, source, fx) in [("Vocal", 3, 0), ("Inst", 2, 1), ("Drums", 0, 3)] {
        add(
            Tab::None,
            "",
            "",
            &format!("ActivePartButton{part}"),
            T_BUTTON,
            true,
            Act::StemPart(source),
        );
        add(
            Tab::None,
            "",
            "",
            &format!("FXPartSelect{part}"),
            T_BUTTON,
            false,
            Act::StemFx(fx),
        );
    }
    for (name, action) in [
        ("SamplerBpmUp", Act::Smp(SmpAct::Bpm(0.01))),
        ("SamplerBpmDown", Act::Smp(SmpAct::Bpm(-0.01))),
        ("TempoCenter", Act::TempoReset),
        ("PadFx", Act::Stub(Stub::PadFxMode(1))),
    ] {
        add(
            Tab::None,
            "",
            "",
            name,
            T_BUTTON,
            matches!(action, Act::TempoReset | Act::Stub(_)),
            action,
        );
    }
    for (i, name) in ["STRAIGHT", "MID", "SHARP"].iter().enumerate() {
        add(
            Tab::None,
            "",
            "",
            &format!("ChFaderCurve.{name}"),
            T_BUTTON,
            false,
            P(ChannelCurve(i as u8)),
        );
    }
    add(
        Tab::None,
        "",
        "",
        "FxBpmAutoMode",
        T_BUTTON,
        false,
        P(FxAuto(true)),
    );
    add(
        Tab::None,
        "",
        "",
        "FxBpmTapMode",
        T_BUTTON,
        false,
        P(FxAuto(false)),
    );
    add(Tab::Fx, "CFX", "CFX On", "CFXOn", T_BUTTON, false, P(CfxOn));
    add(
        Tab::Fx,
        "CFX",
        "CFX Sub Parameter",
        "CFXSubParameter",
        T_KNOB7,
        false,
        P(CfxSub),
    );
    for (u, family) in ["MFX1", "MFX2"].into_iter().enumerate() {
        let unit = u as u8;
        add(
            Tab::Fx,
            family,
            &format!("{family} Parameter"),
            family,
            T_ROTARY,
            false,
            P(MfxKnob(unit)),
        );
        for (suffix, label, action) in [
            ("On".into(), "On", MfxOn(unit)),
            ("Abort".into(), "Cancel", MfxAbort(unit)),
            ("SelectUp".into(), "Select Next", MfxSelect(unit, 1)),
            ("SelectDown".into(), "Select Back", MfxSelect(unit, -1)),
            (
                format!("Assign{}", u + 1),
                "Assign Lower Deck",
                MfxAssign(unit, false),
            ),
            (
                format!("Assign{}", u + 3),
                "Assign Upper Deck",
                MfxAssign(unit, true),
            ),
        ] {
            add(
                Tab::Fx,
                family,
                &format!("{family} {label}"),
                &format!("{family}{suffix}"),
                T_BUTTON,
                false,
                P(action),
            );
        }
    }
    add(
        Tab::Fx,
        "",
        "MFX Sample Volume",
        "MFXSampleVolume",
        T_ROTARY,
        false,
        P(MfxVolume),
    );
}

/// Cycle the enabled loop of one cue kind in timeline order, or clear that kind.
/// Read and update the flags in the same transaction before publishing the cues.
fn active_loop(
    db: &crate::db::Db,
    track: i64,
    kind: CueKind,
    select: bool,
) -> anyhow::Result<Option<Vec<Cue>>> {
    let tx = db.conn.unchecked_transaction()?;
    let mut cues = db.cues(track)?;
    let mut loops: Vec<_> = cues
        .iter()
        .enumerate()
        .filter_map(|(index, cue)| (cue.kind == kind && cue.is_loop()).then_some(index))
        .collect();
    loops.sort_by(|&a, &b| {
        cues[a]
            .start
            .total_cmp(&cues[b].start)
            .then(cues[a].id.cmp(&cues[b].id))
    });
    let target = if select && !loops.is_empty() {
        let current = loops.iter().position(|&index| cues[index].active_loop);
        loops
            .get(current.map_or(0, |i| (i + 1) % loops.len()))
            .copied()
    } else {
        None
    };
    let mut changed = false;
    for index in loops {
        let enabled = Some(index) == target;
        let cue = &mut cues[index];
        if cue.active_loop != enabled {
            let rows = tx.execute(
                "UPDATE cues SET active_loop=?1 WHERE id=?2 AND track_id=?3",
                rusqlite::params![i64::from(enabled), cue.id, track],
            )?;
            anyhow::ensure!(rows == 1, "The active loop could not be saved");
            cue.active_loop = enabled;
            changed = true;
        }
    }
    tx.commit()?;
    Ok(changed.then_some(cues))
}

impl Action {
    pub(super) fn accepts(self, class: InClass) -> bool {
        match self {
            Self::MfxKnob(_) | Self::MfxVolume => matches!(class, InClass::Abs | InClass::Rel),
            Self::CfxSub => class == InClass::Abs,
            Self::ReleaseFxLed(_) => false,
            _ => class == InClass::Press,
        }
    }

    pub(super) fn has_led(self) -> bool {
        matches!(
            self,
            Self::Censor(_)
                | Self::KeyPad(_)
                | Self::Bank(_)
                | Self::CfxOn
                | Self::MfxOn(_)
                | Self::MfxAssign(..)
                | Self::LoopBox(_)
                | Self::VinylState
                | Self::EqCurve
                | Self::FxBeatTarget(Some(_))
                | Self::ReleaseFxLed(_)
                | Self::Record
        )
    }

    pub(super) fn led(self, app: &App, hub: &Hub, n: u8, loaded: bool) -> Option<bool> {
        Some(match self {
            Self::Censor(_) => loaded,
            Self::Bank(bank) => app.prefs.sampler.bank == bank,
            Self::CfxOn => app.px.cfx_user,
            Self::MfxOn(u) => {
                app.performance()
                    && app.prefs.fx.mfx.enabled
                    && !app.deck_options.disable_play
                    && app.px.fxx.mfx.units[u as usize].on
            }
            Self::MfxAssign(u, upper) => app.prefs.fx.mfx.upper[u as usize] == upper,
            Self::LoopBox(manual) => app.px.loop_manual[usize::from(n)] == manual,
            Self::VinylState => hub.vinyl[usize::from(n)].load(Relaxed),
            Self::EqCurve => app.prefs.eq_isolator,
            Self::FxBeatTarget(Some((unit, slot))) => {
                !app.px.fx[unit].params.single && app.midi.fx_beat_targets[unit] == Some(slot)
            }
            Self::ReleaseFxLed(unit) => app.px.fx[unit].params.release.is_some(),
            Self::Record => app.rec.recording(),
            _ => return None,
        })
    }

    pub(super) fn apply(self, app: &mut App, hub: &Hub, n: u8, val: Val, port: &str) {
        use Action::*;
        let ni = usize::from(n);
        match self {
            MfxKnob(u) => {
                let knob = &mut app.px.fxx.mfx.units[u as usize].knob;
                if let Some(value) = val.unit() {
                    *knob = value * 2.0 - 1.0;
                } else if let Val::Rel(steps) = val {
                    *knob = (*knob + steps as f32 / 64.0).clamp(-1.0, 1.0);
                }
            }
            MfxVolume => {
                let volume = &mut app.prefs.fx.mfx.volume;
                let previous = *volume;
                if let Some(value) = val.unit() {
                    *volume = value * 24.0 - 12.0;
                } else if let Val::Rel(steps) = val {
                    *volume = (*volume + steps as f32 * 0.5).clamp(-12.0, 12.0);
                }
                if *volume != previous {
                    app.px
                        .fxx
                        .pending
                        .get_or_insert_with(std::time::Instant::now);
                }
            }
            CfxSub => {
                if let Some(value) = val.unit() {
                    crate::ui_fx::set_cfx_param(app, value);
                }
            }
            VinylState => {
                if let Val::On(enabled, _) = val {
                    hub.vinyl[ni].store(enabled, Relaxed);
                }
            }
            EqCurve => {
                if let Val::On(isolator, _) = val {
                    if app.prefs.eq_isolator != isolator {
                        app.prefs.eq_isolator = isolator;
                        app.save_prefs();
                    }
                }
            }
            ReleaseFxLed(_) => {}
            _ if !matches!(val, Val::On(true, _)) => {}
            ActiveLoop(kind, select) => app.with_deck(n, |a| {
                let Some(track) = a.deck.track else { return };
                match active_loop(&a.db, track, kind, select) {
                    Ok(Some(cues)) => {
                        a.snapshot_cues();
                        a.deck.cues = cues;
                        a.refresh_cue_counts(track);
                    }
                    Ok(None) => {}
                    Err(error) => a.toast_err(format!("Could not change active loop: {error}")),
                }
            }),
            LoopBox(manual) => app.px.loop_manual[ni] = manual,
            SamplerTap => {
                let now = app.ctx.input(|i| i.time);
                if let Some(bpm) = app.midi.sampler_tap.tap(now) {
                    app.sampler_action(SmpAct::Bpm(bpm - app.prefs.sampler.bpm));
                }
            }
            FxBeatTarget(None) => app.midi.fx_beat_targets = [None; 2],
            FxBeatTarget(Some((unit, slot))) => {
                let target = &mut app.midi.fx_beat_targets[unit];
                *target = (*target != Some(slot)).then_some(slot);
            }
            FxBeatSelect(unit, slot) => {
                // A deselection accompanies every change. Only the new
                // selector's full-scale report determines the destination.
                if val == Val::On(true, 127) {
                    app.midi.fx_beat_targets[unit] = Some(slot);
                }
            }
            Record => {
                if !app.deck_options.disable_play {
                    app.rec_button();
                }
            }
            KeyPad(slot) => {
                let straight =
                    super::keyboard::port_scale(port).unwrap_or_else(|| app.key_scale1());
                let pos = crate::pads::key_pad_pos(
                    app.key_shift_page_for(n, straight),
                    usize::from(slot),
                );
                app.with_deck(n, |a| {
                    a.pad_key_value(crate::pads::key_at_in(pos, straight))
                });
            }
            KeyPage(step) => {
                let straight =
                    super::keyboard::port_scale(port).unwrap_or_else(|| app.key_scale1());
                app.step_key_shift_page_for(n, step, straight);
            }
            Censor(slot) => app.with_deck(n, |a| match slot {
                0..=3 => a.censor_set_kind(slot),
                4 => a.censor_in(),
                5 => {
                    a.censor_out();
                }
                6 => {
                    a.censor_clear();
                }
                _ => a.censor_onoff(),
            }),
            CensorCall(next) => app.with_deck(n, |a| a.censor_call(next)),
            CensorBeat(right) => app.with_deck(n, |a| a.censor_beat(right)),
            JumpBank(right) => {
                let page = &mut app.prefs.pads.beat_jump_page[ni];
                *page = crate::pads::jump_page_step(*page, right, true);
                app.save_prefs();
            }
            Jump(amount) => app.with_deck(n, |a| a.beat_jump(f64::from(amount))),
            PadFxPage(page) => app.with_deck(n, |a| a.deck.x.pad_page = page),
            Bank(bank) => app.sampler_action(SmpAct::Bank(bank)),
            CfxOn => {
                app.px.cfx_user = !app.px.cfx_user;
                app.px.cfx_param = app.px.fxx.cfx_params[crate::ui_fx::single_cfx_index(app)];
            }
            FxAuto(auto) => {
                for unit in &mut app.px.fx {
                    unit.auto = auto;
                }
            }
            ChannelCurve(p) => {
                app.prefs.ch_fader_curve = p;
                app.save_prefs();
            }
            MfxOn(u) => {
                if app.prefs.fx.mfx.enabled && !app.deck_options.disable_play {
                    crate::mfx::toggle(app, u as usize, false);
                }
            }
            MfxAbort(u) => crate::mfx::toggle(app, u as usize, true),
            MfxAssign(u, upper) => crate::mfx::assign(app, u as usize, upper),
            MfxSelect(u, dir) => {
                let preset = &mut app.prefs.fx.mfx.select[u as usize];
                *preset = (i16::from(*preset) + i16::from(dir)).rem_euclid(4) as u8;
                app.save_prefs();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{
        act_accepts, act_has_led, apply, apply_pending, input_acts, leds, registry, Device, Hub,
    };
    use crate::midi_csv::Kind;
    use std::sync::Arc;

    #[test]
    fn active_loop_selection_is_ordered_by_time_and_rolls_back_as_one_edit() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(&dir.path().join("library.db")).unwrap();
        let track = db
            .insert_track(&crate::model::Track {
                path: "/loop.wav".into(),
                ..Default::default()
            })
            .unwrap();
        let save = |kind, slot, start, end, active_loop| {
            db.save_cue(&Cue {
                id: 0,
                track_id: track,
                kind,
                slot,
                start,
                end,
                active_loop,
                color: 0,
                comment: String::new(),
            })
            .unwrap()
        };
        let later = save(CueKind::Hot, 0, 3.0, Some(4.0), false);
        let earlier = save(CueKind::Hot, 1, 1.0, Some(2.0), false);
        let memory = save(CueKind::Memory, -1, 2.0, Some(3.0), true);
        save(CueKind::Hot, 2, 0.0, None, false);
        let enabled = |cues: Vec<Cue>| {
            cues.into_iter()
                .filter(|c| c.active_loop)
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            enabled(
                active_loop(&db, track, CueKind::Hot, true)
                    .unwrap()
                    .unwrap()
            ),
            [memory, earlier]
        );
        db.conn
            .execute_batch(
                "CREATE TRIGGER reject_loop BEFORE UPDATE OF active_loop ON cues
            WHEN NEW.active_loop = 1 BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
            )
            .unwrap();
        assert!(active_loop(&db, track, CueKind::Hot, true).is_err());
        assert_eq!(enabled(db.cues(track).unwrap()), [memory, earlier]);
        db.conn.execute_batch("DROP TRIGGER reject_loop").unwrap();
        assert_eq!(
            enabled(
                active_loop(&db, track, CueKind::Hot, true)
                    .unwrap()
                    .unwrap()
            ),
            [memory, later]
        );
        assert_eq!(
            enabled(
                active_loop(&db, track, CueKind::Hot, false)
                    .unwrap()
                    .unwrap()
            ),
            [memory]
        );
        assert!(active_loop(&db, track, CueKind::Hot, false)
            .unwrap()
            .is_none());
    }

    #[test]
    fn factory_shift_layers_share_the_original_pad_action_and_feedback() {
        let registry = registry();
        for (family, count) in [
            ("BeatJump", 16),
            ("BeatLoop", 16),
            ("PadFx1", 16),
            ("PadFx2", 16),
            ("KeyShift", 16),
            ("ActiveCensor", 8),
        ] {
            for n in 1..=count {
                let name = format!("PAD{n}_{family}");
                let regular = registry.by_name(&name).unwrap().act;
                let shifted = registry.by_name(&format!("{name}+Shift")).unwrap().act;
                assert_eq!(shifted, regular, "{name}");
                assert!(act_accepts(shifted, InClass::Press), "{name}");
                assert!(!act_accepts(shifted, InClass::Abs), "{name}");
                assert_eq!(act_has_led(regular), act_has_led(shifted));
            }
        }
        assert!(input_acts("MFX1", Kind::Rotary) && input_acts("MFX2", Kind::KnobSlider));
        assert!(!input_acts("MFX1", Kind::Button) && !input_acts("CFXSubParameter", Kind::Rotary));
        assert_eq!(
            registry.by_name("ActivePartButtonInst").unwrap().act,
            Act::StemPart(2)
        );
        assert_eq!(
            registry.by_name("FXPartSelectDrums").unwrap().act,
            Act::StemFx(3)
        );
        for (alias, original) in [
            ("ForwardDdjRz", "Forward"),
            ("LoadDdjRz", "Load"),
            ("AddToTagListDdjRz", "AddToTagList"),
            ("RelatedTracksDdjRz", "RelatedTracks"),
        ] {
            assert_eq!(
                registry.by_name(alias).unwrap().act,
                registry.by_name(original).unwrap().act
            );
        }
        for side in ["Left", "Right"] {
            let name = format!("ReleaseFxIlluminationPad{side}");
            assert!(!input_acts(&name, Kind::Button));
            assert!(crate::midi::output_acts(&name, Kind::Indicator));
        }
    }

    #[test]
    fn mappings_update_pad_pages_and_merge_fx_with_feedback_and_transport_guards() {
        const TEST: &str = "midi::performance::tests::mappings_update_pad_pages_and_merge_fx_with_feedback_and_transport_guards";
        const CHILD: &str = "RECORDBOX_MIDI_PERFORMANCE_TEST_PROFILE";
        let Some(profile) = std::env::var_os(CHILD) else {
            let tmp = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(CHILD, tmp.path())
                .env("PREPDECK_DATA", tmp.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        };
        assert_eq!(std::env::var_os("PREPDECK_DATA"), Some(profile.clone()));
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
        // Addresses are invented for this custom test map, not a physical controller profile.
        const DEVICE: &str = "Performance test";
        const MAP: &[u8] = b"@file,1,Performance test\n\
            MFX2On,Switch,Button,9018,0,,,,9018,0,,,,,\n\
            CFXParameterCH1,,KnobSlider,B010,,,,,,,,,,,\n\
            CFXParameterCH2,,KnobSlider,B011,,,,,,,,,,,\n\
            CFXSubParameter,,KnobSlider,B012,,,,,,,,,,,\n";
        let (mut hub, rx) = Hub::new(app.player.decks.clone(), profile.into(), true);
        let setup = Arc::get_mut(&mut hub).unwrap();
        setup.factory_dirs.clear();
        setup.native_user_dirs.clear();
        hub.write_override(DEVICE, MAP).unwrap();
        let (map, factory) = hub.load_map(DEVICE);
        assert_eq!(map.rejected, 0);
        let device = Device::mapped(DEVICE, DEVICE.into(), map, factory, None);
        device
            .output_ready
            .store(true, std::sync::atomic::Ordering::Relaxed);
        hub.devices.lock().push(device.clone());
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        app.midi.rx = Some(rx);
        let click = |app: &mut App| {
            for value in [127, 0] {
                hub.input_message(&device, [0x90, 0x18, value], 0.0, 0, 0);
            }
            apply_pending(app, &hub);
            leds(app, &hub);
            let mut output = device.out.lock();
            std::iter::from_fn(|| output.queue.pop()).collect::<Vec<_>>()
        };
        assert!(click(&mut app).contains(&[0x90, 0x18, 0]));
        assert!(!app.px.fxx.mfx.units[1].on);
        app.deck_options.disable_play = false;
        assert!(!app.prefs.fx.mfx.enabled);
        click(&mut app);
        assert!(!app.px.fxx.mfx.units[1].on);
        app.prefs.fx.mfx.enabled = true;
        app.deck_options.disable_play = true;
        click(&mut app);
        assert!(!app.px.fxx.mfx.units[1].on);
        app.deck_options.disable_play = false;
        assert!(click(&mut app).contains(&[0x90, 0x18, 127]));
        assert!(app.px.fxx.mfx.units[1].on && !app.px.fxx.mfx.units[0].on);
        assert!(click(&mut app).contains(&[0x90, 0x18, 0]));
        let fire = |app: &mut App, name: &str, deck, value| {
            apply(
                app,
                &hub,
                DEVICE,
                registry().by_name(name).unwrap(),
                deck,
                value,
                false,
                0,
            )
        };
        let press = Val::On(true, 127);
        let release = Val::On(false, 0);
        fire(&mut app, "ManualLoopMode", 2, press);
        fire(&mut app, "AutoLoopMode", 2, release);
        assert_eq!(app.px.loop_manual, [false, true, false, false]);
        fire(&mut app, "AutoLoopMode", 2, press);
        assert_eq!(app.px.loop_manual, [false; 4]);
        fire(&mut app, "VinylState", 2, press);
        assert!(hub.vinyl[1].load(Relaxed));
        fire(&mut app, "VinylState", 2, release);
        assert!(!hub.vinyl[1].load(Relaxed));
        fire(&mut app, "EqCurve", 0, press);
        assert!(app.prefs.eq_isolator);
        fire(&mut app, "EqCurve", 0, release);
        assert!(!app.prefs.eq_isolator);

        // The DIRECTION lever holds reverse while it is out of FWD (#71).
        let audio = Arc::new(crate::audio::Decoded {
            sr: 1000,
            samples: vec![0.0; 6000],
            raw_frames: 3000,
            damaged: 0,
            truncated: false,
        });
        app.with_deck(1, |a| {
            a.deck.audio = Some(audio.clone());
            a.player.state.lock().audio = Some(audio.clone());
        });
        let reversed = |app: &mut App| {
            app.with_deck(1, |a| (a.reversed(), a.player.state.lock().dk.slip_reverse))
        };
        fire(&mut app, "DirectionFwdRev", 2, press);
        assert_eq!(reversed(&mut app), (true, false));
        fire(&mut app, "DirectionFwdRev", 2, release);
        assert_eq!(reversed(&mut app), (false, false));
        fire(&mut app, "DirectionSlipRev", 2, press);
        assert_eq!(reversed(&mut app), (true, true));
        // Moving the lever while REVERSE is already on keeps it on until the lever returns.
        fire(&mut app, "DirectionFwdRev", 2, press);
        assert!(reversed(&mut app).0);
        fire(&mut app, "DirectionSlipRev", 2, release);
        assert_eq!(reversed(&mut app), (false, false));

        app.px.fx[0].params.single = false;
        for slot in 0..3 {
            app.px.fx[0].set_kind(slot, crate::fx::Kind::Echo);
            app.px.fx[0].set_index(slot, 0);
        }
        fire(&mut app, "Fx1-2_BeatTarget", 0, press);
        fire(&mut app, "FX1BeatUp", 0, press);
        assert_eq!(app.px.fx[0].idx, [0, 1, 0]);
        fire(&mut app, "FX1BeatUpDown", 0, Val::Rel(2));
        assert_eq!(app.px.fx[0].idx, [0, 2, 0]);
        fire(&mut app, "DeselectAllFxBeatTarget", 0, press);
        fire(&mut app, "FX1BeatUp", 0, press);
        assert_eq!(app.px.fx[0].idx, [1, 3, 1]);
        for packet in [press, release, press, release, Val::On(true, 1)] {
            fire(&mut app, "Fx1-2_BeatSelect", 0, packet);
        }
        fire(&mut app, "Fx2-3_BeatSelect", 0, press);
        fire(&mut app, "Fx1-3_BeatSelect", 0, Val::On(true, 1));
        assert_eq!(app.midi.fx_beat_targets, [Some(1), Some(2)]);
        fire(&mut app, "FX1BeatUp", 0, press);
        assert_eq!(app.px.fx[0].idx, [1, 4, 1]);
        fire(&mut app, "Fx1-2_BeatTarget", 0, press);
        assert_eq!(app.midi.fx_beat_targets, [None, Some(2)]);
        let release_led = Action::ReleaseFxLed(0);
        assert_eq!(release_led.led(&app, &hub, 0, false), Some(false));
        app.px.fx[0].params.release = Some((0, 1.0));
        assert_eq!(release_led.led(&app, &hub, 0, false), Some(true));

        fire(&mut app, "Parameter1Right_BeatJump", 2, press);
        assert_eq!(app.prefs.pads.beat_jump_page, [5, 6, 5, 5]);
        fire(&mut app, "PageLeft_BeatJump", 2, press);
        assert_eq!(app.prefs.pads.beat_jump_page, [5; 4]);
        fire(&mut app, "Parameter2Left_BeatJump", 2, press);
        assert_eq!(app.prefs.pads.beat_jump_page, [5, 1, 5, 5]);
        fire(&mut app, "KeyShift", 2, press);
        assert_eq!(app.px.pad_mode[1], PadMode::KeyShift.code());
        fire(&mut app, "Parameter1Right_KeyShift", 2, press);
        assert_eq!(app.prefs.pads.key_shift_page, [2, 3, 2, 2]);
        fire(&mut app, "PAD4_Bank", 1, press);
        assert_eq!(app.prefs.sampler.bank, 3);
        fire(&mut app, "MFX2", 0, Val::Rel(-8));
        assert_eq!(app.px.fxx.mfx.units[1].knob, -0.125);
        fire(
            &mut app,
            "MFX2",
            0,
            Val::Abs {
                v: 127,
                lo: 0,
                mid: 64,
                hi: 127,
            },
        );
        assert_eq!(app.px.fxx.mfx.units[1].knob, 1.0);
        fire(&mut app, "MFX2Abort", 0, press);
        assert_eq!(app.px.fxx.mfx.units[1].knob, 0.0);
        // Neither a MIDI mapping nor a panel click can move an active
        // build or redirect a queued drop and its associated deck stop.
        fire(&mut app, "MFX2On", 0, press);
        assert!(app.px.fxx.mfx.units[1].on);
        fire(&mut app, "MFX2Assign4", 0, press);
        assert_eq!(app.prefs.fx.mfx.deck(1), 1);
        app.px.fxx.mfx.units[1].phase_on = true;
        fire(&mut app, "MFX2On", 0, press);
        assert!(!app.px.fxx.mfx.units[1].on);
        fire(&mut app, "MFX2Assign4", 0, press);
        assert_eq!(app.prefs.fx.mfx.deck(1), 1);
        app.px.fxx.mfx.units[1].phase_on = false;
        app.prefs.perf_four = false;
        fire(&mut app, "MFX2Assign4", 0, press);
        assert_eq!(app.prefs.fx.mfx.deck(1), 1);
        app.prefs.perf_four = true;
        fire(&mut app, "MFX2Assign4", 0, press);
        assert_eq!(
            Action::MfxAssign(1, true).led(&app, &hub, 0, false),
            Some(true)
        );
        assert_eq!(
            Action::MfxAssign(1, false).led(&app, &hub, 0, false),
            Some(false)
        );
        app.px.cfx_kind = 1;
        app.px.cfx_user = false;
        app.px.fxx.cfx_params[1] = 0.75;
        fire(
            &mut app,
            "CFXSubParameter",
            0,
            Val::Abs {
                v: 0,
                lo: 0,
                mid: 64,
                hi: 127,
            },
        );
        assert_eq!(app.px.fxx.cfx_params[0], 0.0);
        fire(&mut app, "CFXOn", 0, press);
        assert_eq!(app.px.cfx_param, 0.75);

        // With the panel closed, COLOR still selects which effect the shared PARAMETER edits.
        let send = |app: &mut App, cc, value| {
            hub.input_message(&device, [0xB0, cc, value], 0.0, 0, 0);
            apply_pending(app, &hub);
        };
        app.prefs.perf_fx = false;
        app.px.fxx.cfx_multi = true;
        app.px.fxx.cfx_multi_kind[..2].copy_from_slice(&[2, 3]);
        send(&mut app, 0x10, 127);
        send(&mut app, 0x12, 127);
        send(&mut app, 0x11, 0);
        send(&mut app, 0x12, 0);
        assert_eq!(crate::ui_fx::routed_color(&app, 0), (2, 1.0, 1.0));
        assert_eq!(crate::ui_fx::routed_color(&app, 1), (3, 0.0, 0.0));
        assert_eq!((app.px.cfx_kind, app.px.cfx_param), (1, 0.75));

        // Touching a channel on screen can retarget the hardware knob and vice versa.
        app.px.fxx.touch_colour(0);
        send(&mut app, 0x12, 64);
        assert_eq!(app.px.fxx.cfx_params[2], 0.5);
        send(&mut app, 0x11, 64);
        crate::ui_fx::set_cfx_param(&mut app, 0.25);
        assert_eq!(app.px.fxx.cfx_params[3], 0.25);
        assert!(!app.px.fxx.hardware_color[1]);
        app.px.fxx.cfx_multi = false;
        assert_eq!(crate::ui_fx::cfx_for(&app, 0), (1, 1.0, 0.75));
        let saved = crate::ui_fx::snapshot(&app);
        crate::ui_fx::restore(&mut app, &saved);
        app.px.fxx.cfx_multi = true;
        send(&mut app, 0x12, 127);
        assert_eq!(&app.px.fxx.cfx_params[..4], &[1.0, 0.75, 0.5, 0.25]);
        app.px.fxx.cfx_multi = false;
        let cfx = app.px.cfx_user;
        app.prefs.app_mode = 0;
        fire(&mut app, "CFXOn", 0, press);
        assert_eq!(app.px.cfx_user, cfx);
    }
}
