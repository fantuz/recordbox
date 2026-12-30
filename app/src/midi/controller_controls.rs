//! Browser, mixer and device-state controls shared by performance controllers.
use super::{Act, App, Hub, InClass, Tab, Val, T_BUTTON, T_KNOB7, T_ROTARY, T_VALUE};
use crate::app::{SideMode, View};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FaderCommand {
    Play,
    Cue,
    Sync,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    JumpEdge(bool),
    FastBrowse,
    Focus(Option<bool>),
    Palette,
    Tag(bool),
    Filter,
    Discover,
    Preview(bool),
    Deck,
    Layer,
    Dual(u8),
    FailSafe,
    Demo,
    Standby,
    MasterCue,
    LinkCue,
    Fader(FaderCommand, Option<u8>),
    Color(u8),
    CrossCurve,
}

#[derive(Default)]
pub(super) struct State {
    previous_discover: Option<(SideMode, View, bool)>,
    paused_preview: Option<(i64, f64)>,
    pub(super) curve_source: Option<String>,
}

/// Device reports are passive and last only for this physical connection.
#[derive(Default)]
pub(super) struct Reports {
    layers: [Option<bool>; 4],
    dual: [Option<bool>; 2],
    fail_safe: Option<bool>,
    demo: Option<u8>,
    standby: Option<u8>,
}

impl Reports {
    pub(super) fn summary(&self) -> String {
        let mut items = Vec::new();
        for (deck, layer) in self.layers.iter().enumerate() {
            if let Some(on) = layer {
                items.push(format!(
                    "deck {} {}",
                    deck + 1,
                    if *on { "active" } else { "inactive" }
                ));
            }
        }
        for (name, state) in [
            ("dual 1+3", self.dual[0]),
            ("dual 2+4", self.dual[1]),
            ("fail-safe", self.fail_safe),
        ] {
            if let Some(on) = state {
                items.push(format!("{name} {}", if on { "on" } else { "off" }));
            }
        }
        for (name, value) in [("demo", self.demo), ("standby", self.standby)] {
            if let Some(byte) = value {
                items.push(format!("{name} report 0x{byte:02X}"));
            }
        }
        items.join(", ")
    }
}

/// The numbered Color FX banks have different legends on each mixer. Resolve an
/// imported binding only when its model, name and original control address agree.
pub(super) fn color_alias(port: &str, entry: &crate::midi_csv::Entry) -> Option<&'static str> {
    if entry.kind != crate::midi_csv::Kind::Button || entry.deck != 0 {
        return None;
    }
    let slot = entry
        .name
        .strip_prefix("CFX")?
        .strip_suffix("On")?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    if let Some(model @ ("DDJ-800" | "DDJ-1000")) = crate::midi_csv::imported_model(port) {
        let panel = [
            "CFXSelect.DUBECHO",
            "CFXSelect.PITCH",
            "CFXSelect.NOISE",
            "CFXSelect.FILTER",
        ];
        let fallback = *panel.get(slot)?;
        let code = u16::try_from(slot).ok()?;
        if entry.code != 0x9600 + code && entry.code != 0x9608 + code {
            return None;
        }
        // Both E1 lists give the same panel order. The supplied native files assign
        // different software effects and identify them in these specific rows.
        return Some(match (model, slot, entry.comment.trim()) {
            ("DDJ-800", 1, "CFX SWEEP On/Off") => "CFXSelect.SWEEP",
            ("DDJ-1000", 0, "CFX NOISE On/Off") => "CFXSelect.NOISE",
            ("DDJ-1000", 1, "CFX D-ECHO On/Off") => "CFXSelect.DUBECHO",
            ("DDJ-1000", 2, "CFX PITCH On/Off") => "CFXSelect.PITCH",
            _ => fallback,
        });
    }
    type Control = (u16, u16, &'static str);
    const RX3: &[Control] = &[
        (0xb469, 0xb469, "CFXSelect.SPACE"),
        (0xb46b, 0xb46b, "CFXSelect.DUBECHO"),
        (0xb46a, 0xb46a, "CFXSelect.SWEEP"),
        (0xb455, 0xb455, "CFXSelect.NOISE"),
        (0xb456, 0xb456, "CFXSelect.CRUSH"),
        (0xb457, 0xb457, "CFXSelect.FILTER"),
    ];
    const RR: &[Control] = &[
        (0xb46a, 0xb47f, "CFXSelect.DUBECHO"),
        (0xb456, 0xb47d, "CFXSelect.PITCH"),
        (0xb455, 0xb47c, "CFXSelect.NOISE"),
        (0xb457, 0xb47e, "CFXSelect.FILTER"),
    ];
    const RX2: &[Control] = &[
        (0xb46a, 0xb47f, "CFXSelect.DUBECHO"),
        (0xb456, 0xb47d, "CFXSelect.SWEEP"),
        (0xb455, 0xb47c, "CFXSelect.NOISE"),
        (0xb457, 0xb47e, "CFXSelect.FILTER"),
    ];
    const FLX10: &[Control] = &[
        (0x9600, 0x9608, "CFXSelect.SPACE"),
        (0x9601, 0x9609, "CFXSelect.DUBECHO"),
        (0x9602, 0x960a, "CFXSelect.CRUSH"),
        (0x9603, 0x960b, "CFXSelect.PITCH"),
        (0x9604, 0x960c, "CFXSelect.NOISE"),
        (0x9605, 0x960d, "CFXSelect.FILTER"),
    ];
    // The panel order of the older mixers' SOUND COLOR FX buttons, with their regular and
    // shifted addresses (DDJ-RX: list of MIDI messages, front panel 22–25).
    const DDJ_RX: &[Control] = &[
        (0x9600, 0x9600, "CFXSelect.NOISE"),
        (0x9601, 0x9601, "CFXSelect.CRUSH"),
        (0x9602, 0x9602, "CFXSelect.PITCH"),
        (0x9603, 0x9603, "CFXSelect.FILTER"),
    ];
    const DDJ_RZ: &[Control] = &[
        (0x9600, 0x9608, "CFXSelect.SPACE"),
        (0x9601, 0x9609, "CFXSelect.JET"),
        (0x9602, 0x960a, "CFXSelect.PITCH"),
        (0x9603, 0x960b, "CFXSelect.FILTER"),
    ];
    const DDJ_RZX: &[Control] = &[
        (0x9600, 0x9608, "CFXSelect.SPACE"),
        (0x9601, 0x9609, "CFXSelect.DUBECHO"),
        (0x9602, 0x960a, "CFXSelect.CRUSH"),
        (0x9603, 0x960b, "CFXSelect.SWEEP"),
        (0x9624, 0x9634, "CFXSelect.PITCH"),
        (0x9625, 0x9635, "CFXSelect.FILTER"),
    ];
    const XDJ_RX: &[Control] = &[
        (0xb455, 0xb47c, "CFXSelect.NOISE"),
        (0xb46a, 0xb47f, "CFXSelect.GATECOMP"),
        (0xb456, 0xb47d, "CFXSelect.CRUSH"),
        (0xb457, 0xb47e, "CFXSelect.FILTER"),
    ];
    const XDJ_R1: &[Control] = &[
        (0x9451, 0x946d, "CFXSelect.NOISE"),
        (0x944f, 0x946b, "CFXSelect.PITCH"),
        (0x9450, 0x946c, "CFXSelect.CRUSH"),
        (0x944e, 0x946a, "CFXSelect.FILTER"),
    ];
    let (_, bank) = [
        ("XDJ-RX3", RX3),
        ("Pioneer DJ XDJ-RR", RR),
        ("Pioneer DJ XDJ-RX2", RX2),
        ("DDJ-FLX10", FLX10),
        ("DDJ-RX", DDJ_RX),
        ("DDJ-RX 2IN2OUT", DDJ_RX),
        ("DDJ-RZ", DDJ_RZ),
        ("DDJ-RZX", DDJ_RZX),
        ("PIONEER XDJ-RX", XDJ_RX),
        ("PIONEER XDJ-RX MIDI", XDJ_RX),
        ("PIONEER XDJ-R1", XDJ_R1),
    ]
    .into_iter()
    .find(|(model, _)| crate::midi_csv::factory_matches(port, model))?;
    let &(regular, shifted, kind) = bank.get(slot)?;
    if entry.code != regular && entry.code != shifted {
        return None;
    }
    Some(kind)
}

pub(super) fn register(add: &mut impl FnMut(Tab, &'static str, &str, &str, u8, bool, Act)) {
    use Action::*;
    let mut row = |tab, name: &str, kind, per_deck, action| {
        add(
            tab,
            "Controller",
            name,
            name,
            kind,
            per_deck,
            Act::Controller(action),
        )
    };
    for (name, action) in [
        ("BrowseJumpTop", JumpEdge(false)),
        ("BrowseJumpBottom", JumpEdge(true)),
        ("AreaLeftEdge", Focus(Some(true))),
        ("AreaRightEdge", Focus(Some(false))),
        ("BrowseFocus", Focus(None)),
        ("PlaylistPalette", Palette),
        ("TagListToggle", Tag(true)),
        ("RemoveFromTagList", Tag(false)),
        ("TrackFilter", Filter),
        ("Discover", Discover),
        ("PlayPausePreview", Preview(false)),
        ("SkipPreview", Preview(true)),
    ] {
        row(Tab::Browse, name, T_BUTTON, false, action);
    }
    row(Tab::Browse, "BrowseFast", T_ROTARY, false, FastBrowse);
    for (name, action) in [("Deck", Deck), ("DeckState", Layer)] {
        row(Tab::Deck, name, T_BUTTON, true, action);
    }
    for (name, action) in [
        ("DualDeckState13", Dual(0)),
        ("DualDeckState24", Dual(1)),
        ("FailSafeState", FailSafe),
    ] {
        row(Tab::Other, name, T_BUTTON, false, action);
    }
    for (name, action) in [("DemoModeSetting", Demo), ("AutoStandbySetting", Standby)] {
        row(Tab::Other, name, T_VALUE, false, action);
    }
    row(Tab::Mixer, "LinkCue", T_BUTTON, false, LinkCue);
    row(
        Tab::Mixer,
        "CrossFaderCurve3Pos",
        T_KNOB7,
        false,
        CrossCurve,
    );
    row(Tab::Mixer, "MasterCue", T_BUTTON, false, MasterCue);
    row(Tab::Mixer, "CrossFaderCurve", T_VALUE, false, CrossCurve);
    for (verb, command) in [
        ("Play", FaderCommand::Play),
        ("Cue", FaderCommand::Cue),
        ("Sync", FaderCommand::Sync),
    ] {
        row(
            Tab::Mixer,
            &format!("ChannelFaderStart{verb}"),
            T_BUTTON,
            true,
            Fader(command, None),
        );
        for (side, assign) in [("A", 1), ("B", 2)] {
            row(
                Tab::Mixer,
                &format!("CrossFaderStart{verb}.{side}"),
                T_BUTTON,
                false,
                Fader(command, Some(assign)),
            );
        }
    }
    for (name, index) in [
        ("PITCH", 4),
        ("SPACE", 5),
        ("DUBECHO", 6),
        ("SWEEP", 7),
        ("NOISE", 3),
        ("CRUSH", 2),
        ("FILTER", 0),
        ("JET", 1),
        ("GATECOMP", 8),
    ] {
        row(
            Tab::Fx,
            &format!("CFXSelect.{name}"),
            T_BUTTON,
            false,
            Color(index),
        );
    }
}

pub(super) fn selected(app: &mut App) -> Option<i64> {
    if app.list_dirty {
        app.rebuild_list();
    }
    app.anchor_id.filter(|id| app.list.contains(id))
}

fn preview(app: &mut App, skip: bool) {
    if app.deck_options.disable_play {
        return;
    }
    let Some(id) = selected(app) else { return };
    let current = app.preview_status().filter(|(track, _)| *track == id);
    if !skip {
        if let Some((_, pos)) = current {
            app.midi.controller.paused_preview = Some((id, pos.unwrap_or(0.0)));
            app.preview_stop();
            return;
        }
    }
    let previous = app
        .midi
        .controller
        .paused_preview
        .filter(|(track, _)| *track == id)
        .map(|(_, pos)| pos);
    let mut pos = current.and_then(|(_, pos)| pos).or(previous).unwrap_or(0.0);
    if skip {
        let Some(length) = app
            .track(id)
            .map(|track| track.duration)
            .filter(|d| d.is_finite() && *d > 0.0)
        else {
            return;
        };
        pos += 30.0 / length;
        if pos >= 1.0 {
            app.preview_stop();
            app.midi.controller.paused_preview = None;
            return;
        }
        if current.is_none() {
            app.midi.controller.paused_preview = Some((id, pos));
            return;
        }
    }
    app.midi.controller.paused_preview = None;
    app.preview_play(id, pos);
}

fn fader_start(app: &mut App, n: u8, cmd: FaderCommand) {
    app.with_deck(n, |app| {
        if app.deck.audio.is_none() {
            return;
        }
        match cmd {
            FaderCommand::Play if !app.deck_options.disable_play && !app.playing() => {
                app.seek(app.deck.cue_point);
                app.set_playing(true);
            }
            FaderCommand::Cue => {
                app.set_playing(false);
                app.seek(app.deck.cue_point);
            }
            FaderCommand::Sync if !app.deck.x.beat_sync => app.toggle_beat_sync(),
            _ => {}
        }
    });
}

fn midi_byte(val: Val) -> Option<u8> {
    match val {
        Val::Raw(v) => Some(v),
        Val::Abs {
            v,
            lo: 0,
            hi: 16383,
            ..
        } => match v {
            0 => Some(0),
            8192 => Some(64),
            16383 => Some(127),
            _ => None,
        },
        Val::Abs {
            v, hi: 127, lo: 0, ..
        } => u8::try_from(v).ok().filter(|v| *v < 128),
        _ => None,
    }
}

impl Action {
    pub(super) fn browsing(self) -> bool {
        matches!(
            self,
            Self::JumpEdge(_)
                | Self::FastBrowse
                | Self::Focus(_)
                | Self::Palette
                | Self::Tag(_)
                | Self::Filter
                | Self::Discover
                | Self::Preview(_)
                | Self::LinkCue
        )
    }
    pub(super) fn accepts(self, class: InClass) -> bool {
        match self {
            Self::FastBrowse => class == InClass::Rel,
            Self::CrossCurve | Self::Demo | Self::Standby => class == InClass::Abs,
            _ => class == InClass::Press,
        }
    }
    pub(super) fn shows_state(self) -> bool {
        matches!(
            self,
            Self::Color(_) | Self::MasterCue | Self::LinkCue | Self::Deck
        )
    }
    pub(super) fn reports(self) -> bool {
        matches!(
            self,
            Self::Layer | Self::Dual(_) | Self::FailSafe | Self::Demo | Self::Standby
        )
    }
    /// Some reports describe parked decks: accept them before layout/transport dispatch.
    pub(super) fn record(self, hub: &Hub, device: &str, deck: u8, val: Val) {
        let Some(dev) = hub.device(device) else {
            return;
        };
        let mut reports = dev.controller_reports.lock();
        match (self, val) {
            (Self::Layer, Val::On(on, _)) if (1..=4).contains(&deck) => {
                reports.layers[usize::from(deck - 1)] = Some(on)
            }
            (Self::Dual(pair), Val::On(on, _)) => reports.dual[usize::from(pair)] = Some(on),
            (Self::FailSafe, Val::On(on, _)) => reports.fail_safe = Some(on),
            (Self::Demo, _) => reports.demo = midi_byte(val),
            (Self::Standby, _) => reports.standby = midi_byte(val),
            _ => {}
        }
    }
    pub(super) fn led(self, app: &App, n: u8) -> bool {
        match self {
            Self::MasterCue => app.px.hp_master_cue,
            Self::LinkCue => app.px.hp_preview_cue,
            Self::Color(k) => {
                !app.px.fxx.cfx_bypassed
                    && !app.px.fxx.cfx_multi
                    && (if app.px.cfx_user { app.px.cfx_kind } else { 0 }) == k
            }
            Self::Deck => app.px.active == n,
            _ => false,
        }
    }
    pub(super) fn apply(self, app: &mut App, device: &str, n: u8, val: Val) {
        use Action::*;
        let down = matches!(val, Val::On(true, _));
        match self {
            FastBrowse => {
                if let Val::Rel(step) = val {
                    if step != 0 {
                        super::browse_step(app, step.saturating_mul(10).clamp(-100, 100), false);
                    }
                }
            }
            CrossCurve => {
                if let Some(curve) =
                    midi_byte(val).and_then(crate::audio::HardwareCrossfader::from_switch)
                {
                    app.px.hardware_crossfader = Some(curve);
                    app.midi.controller.curve_source = Some(device.into());
                }
            }
            _ if !down => {}
            JumpEdge(last) => {
                if app.dialogs.ext.focus_tree {
                    crate::prefs_ext::tree_step(app, if last { i32::MAX } else { i32::MIN });
                } else {
                    if app.list_dirty {
                        app.rebuild_list();
                    }
                    if !app.list.is_empty() {
                        super::select_browse_row(app, if last { app.list.len() - 1 } else { 0 });
                    }
                }
            }
            Focus(tree) => crate::prefs_ext::focus_browser_tree(
                app,
                tree.unwrap_or(!app.dialogs.ext.focus_tree),
            ),
            Palette => {
                app.prefs.palette_open = !app.prefs.palette_open;
                app.save_prefs();
            }
            Filter => app.filter_open = !app.filter_open,
            Discover => {
                if app.side == SideMode::Suggest {
                    let (side, view, tree) = app
                        .midi
                        .controller
                        .previous_discover
                        .take()
                        .unwrap_or((SideMode::Collection, View::Collection, false));
                    app.side = side;
                    app.set_view(view);
                    crate::prefs_ext::focus_browser_tree(app, tree);
                } else {
                    app.midi.controller.previous_discover =
                        Some((app.side, app.view.clone(), app.dialogs.ext.focus_tree));
                    app.side = SideMode::Suggest;
                    app.set_view(View::Suggest(0));
                    crate::prefs_ext::focus_browser_tree(app, false);
                }
            }
            Tag(toggle) => {
                if let Some(id) = selected(app) {
                    if app.ext.tag_set.contains(&id) {
                        app.tag_list_remove(&[id]);
                    } else if toggle {
                        app.tag_list_add(&[id]);
                    }
                }
            }
            Preview(skip) => preview(app, skip),
            Deck | Layer => app.activate_deck(n),
            Fader(cmd, None) => fader_start(app, n, cmd),
            Fader(cmd, Some(side)) => {
                for deck in 0..app.deck_count() {
                    if app.px.mix[usize::from(deck)].assign == side {
                        fader_start(app, deck, cmd);
                    }
                }
            }
            MasterCue => app.px.hp_master_cue = !app.px.hp_master_cue,
            LinkCue => {
                app.px.hp_preview_cue = !app.px.hp_preview_cue;
                if !app.px.hp_preview_cue && app.prefs.hp_channel.is_some() {
                    app.preview_stop();
                }
            }
            Color(k) => {
                let selected = self.led(app, n);
                app.px.fxx.cfx_bypassed = selected;
                app.px.fxx.cfx_multi = false;
                app.px.cfx_user = true;
                app.px.cfx_kind = k;
                app.px.cfx_param = app.px.fxx.cfx_params[usize::from(k)];
            }
            Dual(_) | FailSafe | Demo | Standby => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::{apply, registry, Act, Device};
    use crate::midi_csv::{Entry, Kind};
    use crate::midi_map::MidiMap;
    use crate::model::{BeatGrid, GridAnchor, Track};
    use std::sync::Arc;

    #[test]
    fn numbered_effects_require_the_correct_model_control_and_wire() {
        let mut e = Entry {
            name: "CFX2On".into(),
            function: String::new(),
            kind: Kind::Button,
            deck: 0,
            code: 0xb456,
            opts: Default::default(),
            comment: String::new(),
            user: false,
        };
        assert_eq!(
            color_alias("Pioneer DJ XDJ-RR", &e),
            Some("CFXSelect.PITCH")
        );
        assert_eq!(
            color_alias("Pioneer DJ XDJ-RX2", &e),
            Some("CFXSelect.SWEEP")
        );
        assert_eq!(color_alias("XDJ-RX3", &e), None);
        assert_eq!(color_alias("unrelated", &e), None);
        e.code = 0xb46b;
        assert_eq!(color_alias("XDJ-RX3", &e), Some("CFXSelect.DUBECHO"));
        e.code = 0x9609;
        assert_eq!(color_alias("DDJ-FLX10", &e), Some("CFXSelect.DUBECHO"));
        // The older mixers' panels, regular and shifted.
        for (port, code, expected) in [
            ("DDJ-RX", 0x9601, Some("CFXSelect.CRUSH")),
            ("DDJ-RX", 0x9609, None),
            ("DDJ-RZ", 0x9609, Some("CFXSelect.JET")),
            ("DDJ-RZX", 0x9609, Some("CFXSelect.DUBECHO")),
            ("PIONEER XDJ-RX", 0xb47f, Some("CFXSelect.GATECOMP")),
            ("DDJ-RZ", 0x9624, None),
            ("PIONEER XDJ-R1", 0x946b, Some("CFXSelect.PITCH")),
        ] {
            e.code = code;
            assert_eq!(color_alias(port, &e), expected, "{port}");
            assert!(expected.is_none_or(|name| registry().by_name(name).is_some()));
        }
        e.name = "CFX6On".into();
        e.code = 0x9635;
        assert_eq!(color_alias("DDJ-RZX", &e), Some("CFXSelect.FILTER"));
        assert_eq!(color_alias("DDJ-RZ", &e), None);
        e.name = "CFX2On".into();
        e.code = 0xb47f;
        assert_eq!(
            color_alias("PIONEER XDJ-RX MIDI", &e),
            Some("CFXSelect.GATECOMP")
        );
        e.code = 0x9609;
        e.kind = Kind::Value;
        assert_eq!(color_alias("DDJ-FLX10", &e), None);
        e.kind = Kind::Button;
        e.name = "HotCue1".into();
        assert_eq!(color_alias("DDJ-FLX10", &e), None);
    }

    #[test]
    fn filtered_browsing_fader_start_grid_and_monitoring_use_live_app_state() {
        const TEST: &str = "midi::controller_controls::tests::filtered_browsing_fader_start_grid_and_monitoring_use_live_app_state";
        const PROFILE: &str = "RECORDBOX_MIDI_CONTROLLER_TEST";
        if std::env::var_os(PROFILE).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(PROFILE, dir.path())
                .env("PREPDECK_DATA", dir.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        assert_eq!(std::env::var_os(PROFILE), std::env::var_os("PREPDECK_DATA"));
        let mut a = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        let (hub, _) = Hub::new(a.player.decks.clone(), Default::default(), true);
        let dev = Device::mapped(
            "XDJ-RX3",
            "test".into(),
            MidiMap::load("XDJ-RX3", None, None).unwrap(),
            false,
            None,
        );
        hub.devices.lock().push(dev.clone());
        let click = |a: &mut App, name: &str, deck: u8| {
            let f = registry().by_name(name).unwrap();
            for down in [true, false] {
                apply(
                    a,
                    &hub,
                    "XDJ-RX3",
                    f,
                    deck,
                    Val::On(down, if down { 127 } else { 0 }),
                    false,
                    0,
                );
            }
        };
        let mut ids = Vec::new();
        for title in ["certain A", "certain B", "other"] {
            ids.push(
                a.db.insert_track(&Track {
                    path: format!("/example/{title}.wav"),
                    title: title.into(),
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        a.reload_tracks();
        a.set_view(View::Collection);
        a.search = "certain".into();
        a.list_dirty = true;
        a.prefs.app_mode = 0;
        click(&mut a, "AreaRightEdge", 0);
        click(&mut a, "BrowseJumpBottom", 0);
        assert_eq!(a.anchor_id, a.list.last().copied());
        assert_eq!(a.list.len(), 2);
        click(&mut a, "BrowseJumpTop", 0);
        let first = a.list[0];
        assert_eq!(a.anchor_id, Some(first));
        click(&mut a, "TagListToggle", 0);
        assert!(a.ext.tag_set.contains(&first));
        click(&mut a, "RemoveFromTagList", 0);
        assert!(!a.ext.tag_set.contains(&first));
        click(&mut a, "Discover", 0);
        assert_eq!(a.view, View::Suggest(0));
        click(&mut a, "Discover", 0);
        assert_eq!(a.view, View::Collection);
        // A parked layer's report is observable in diagnostics, including in EXPORT.
        click(&mut a, "DeckState", 4);
        assert!(dev.mapping_summary().contains("deck 4 inactive"));
        assert_eq!(a.px.active, 0);
        a.prefs.app_mode = 1;
        let grid = |mid| {
            BeatGrid::from_listed(vec![
                GridAnchor {
                    time: 0.0,
                    beat: 1,
                    bpm: 120.0,
                },
                GridAnchor {
                    time: mid,
                    beat: 2,
                    bpm: 120.0,
                },
                GridAnchor {
                    time: 1.0,
                    beat: 3,
                    bpm: 120.0,
                },
            ])
        };
        a.deck.duration = 3.0;
        a.deck.metronome = true;
        a.set_deck_grid(grid(0.51), false);
        let previous = a.player.state.lock().grid.clone().unwrap();
        a.set_deck_grid(grid(0.53), false);
        {
            let s = a.player.state.lock();
            assert_eq!(previous[1], 0.51);
            let times = s.grid.as_ref().unwrap();
            assert_eq!(times[1], 0.53);
            assert!(Arc::ptr_eq(times, s.metronome.as_ref().unwrap()));
        }
        let decoded = Arc::new(crate::audio::Decoded {
            sr: 1000,
            samples: vec![0.0; 6000],
            raw_frames: 3000,
            damaged: 0,
            truncated: false,
        });
        a.deck.audio = Some(decoded.clone());
        a.player.state.lock().audio = Some(decoded);
        a.deck.cue_point = 1.2;
        click(&mut a, "ChannelFaderStartPlay", 1);
        assert!(!a.playing());
        a.deck_options.disable_play = false;
        click(&mut a, "ChannelFaderStartPlay", 1);
        assert!(a.playing());
        assert_eq!(a.pos(), 1.2);
        a.seek(2.0);
        click(&mut a, "ChannelFaderStartPlay", 1);
        assert_eq!(a.pos(), 2.0);
        a.px.mix[0].assign = 1;
        click(&mut a, "CrossFaderStartCue.B", 0);
        assert!(a.playing());
        click(&mut a, "CrossFaderStartCue.A", 0);
        assert!(!a.playing());
        assert_eq!(a.pos(), 1.2);
        let old_hp = a.px.hp_master_cue;
        click(&mut a, "MasterCue", 0);
        assert_ne!(a.px.hp_master_cue, old_hp);
        assert!(a.px.hp_preview_cue);
        click(&mut a, "LinkCue", 0);
        assert!(!a.px.hp_preview_cue);
        a.px.cfx_color[0] = 0.85;
        click(&mut a, "CFXSelect.DUBECHO", 0);
        assert_eq!(crate::ui_fx::cfx_for(&a, 0).0, 6);
        click(&mut a, "CFXSelect.DUBECHO", 0);
        assert_eq!(crate::ui_fx::cfx_for(&a, 0).1, 0.5);
        click(&mut a, "CFXSelect.SWEEP", 0);
        assert_eq!(crate::ui_fx::cfx_for(&a, 0).1, 0.85);
        assert_eq!(
            registry().by_name("CrossFaderCurve3Pos").unwrap().act,
            Act::Controller(Action::CrossCurve)
        );
        let val = |v| Val::Abs {
            v,
            lo: 0,
            mid: 8192,
            hi: 16383,
        };
        for (value, expected) in [
            (0, crate::audio::HardwareCrossfader::Through),
            (8192, crate::audio::HardwareCrossfader::Gradual),
            (16383, crate::audio::HardwareCrossfader::Sharp),
        ] {
            Action::CrossCurve.apply(&mut a, "XDJ-RX3", 0, val(value));
            assert_eq!(a.px.hardware_crossfader, Some(expected));
            a.push_deck_controls();
            let g = crate::audio::routed_crossfader_gains(a.px.crossfader, Some(expected), 16);
            assert_eq!(a.player.state.lock().dk.xf, [g.0, g.1]);
        }
        a.unload_track();
        assert!(a.player.state.lock().grid.is_none());
    }
}
