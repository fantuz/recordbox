//! The MIDI setting window (MIDI Learn), the `MIDI` button of the Performance top bar and the
//! controller rows of Preferences, after rekordbox 7.2.19 (`djplay::MidiLearnComponent`,
//! `checks/re-7.2.19/controllers-midi.md` 2.2 and 5).
//!
//! There is no picture of rekordbox's window. Its geometry is its `resized()` (0x10165718c),
//! its colours are those its look-and-feel sets (`MidiLearnLookAndFeel` 0x10165f698) and
//! those its table paints (`paintRowBackground` 0x101663b7c, `paintCell` 0x101663c04,
//! `drawTableHeaderBackground` 0x10165fadc), and the widgets are drawn the way JUCE's
//! LookAndFeel_V4 draws them with those colours (buttons 6 pt corners, combo boxes 3 pt, tabs
//! of LookAndFeel_V3). What that leaves unverified is listed in PARITY-GAPS.md.

use crate::app::*;
use crate::midi::*;
use crate::midi_map::{LearnEntry, LearnFilter, Reject, NO_FUNCTION};
use crate::theme::*;
use eframe::egui;
use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use std::collections::HashMap;

/// Content size of the window, and its title bar.
mod setup;

pub const W: f32 = 1000.0;
pub const H: f32 = 600.0;
const TITLE_H: f32 = 28.0;
/// Table row and header heights (JUCE's defaults: 22 and 28).
const ROW: f32 = 22.0;
const HEAD: f32 = 28.0;

/// (header, width): the six columns rekordbox shows. CSVNAME, Encoder Mode and Color exist
/// in its table and are hidden: `MidiLearnTableComponent` (0x101663738) adds every column with
/// flags 19 (visible, resizable, sortable; not on a column menu, not draggable), width limits
/// 50..400, then hides columns 2, 6 and 8, so they cannot be brought back on screen. The
/// Encoder Mode cell's list (" ", "7F/01", "41/3F") is therefore never seen.
const COLS: [(&str, f32); 6] = [
    ("Function", 200.0),
    ("Deck", 100.0),
    ("MIDI IN", 100.0),
    ("Type", 150.0),
    ("MIDI OUT", 100.0),
    ("Comment", 200.0),
];

const TEXT: Tc = gr(0xEDEDED);
const BTN_BG: Tc = gr(0x0A0A0A);
const BTN_ON: Tc = gr(0x808080);
const BOX_BG: Tc = gr(0x202020);
const MENU_HI: Tc = gr(0x555555);
const TAB: Tc = gr(0x555555);

/// A font of JUCE height `h` px: Arial's point size is 0.895 of its height. (Helvetica
/// stands in for Arial regular, which recordbox does not load.)
fn jf(h: f32) -> FontId {
    rb(h * 0.895)
}

/// One row of the table.
#[derive(Clone, Debug, PartialEq)]
pub struct LearnRow {
    pub name: String,
    pub display: String,
    /// 0 for a command without a deck, else 1..4.
    pub deck: u8,
    pub input: Option<u16>,
    pub output: Option<u16>,
    pub ty: u8,
    // The type menu groups several distinct wire formats under the same label.
    // Preserve both sides of an imported row until the user changes that menu.
    input_kind: crate::midi_csv::Kind,
    output_kind: crate::midi_csv::Kind,
    pub comment: String,
    pub min: i32,
    pub max: i32,
}

impl LearnRow {
    fn set_type(&mut self, ty: u8) {
        self.ty = ty;
        self.input_kind = kind_of_type(ty);
        self.output_kind = self.input_kind;
    }

    fn entry(&self, kind: crate::midi_csv::Kind) -> LearnEntry {
        // "Button(for Pad)" is a Button with LED values; they default to 0 / 127.
        let (min, max) = match self.ty {
            T_BUTTON_PAD => (
                if self.min == -1 && self.max == -1 {
                    0
                } else {
                    self.min
                },
                if self.max == -1 { 127 } else { self.max },
            ),
            T_BUTTON => (-1, -1),
            _ => (self.min, self.max),
        };
        LearnEntry {
            name: self.name.clone(),
            deck: self.deck,
            kind,
            min,
            max,
            comment: self.comment.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Delete,
    /// DEFAULT: export first?
    Default,
    /// IMPORT: save first?
    Import,
}

/// The window's state (a field of `MidiState`).
#[derive(Default)]
pub struct Win {
    /// Column widths after the user dragged a header edge (None: rekordbox's widths).
    pub widths: Option<[f32; 6]>,
    pub open: bool,
    setup: setup::State,
    /// Top-left of the content on screen.
    pub pos: Option<Pos2>,
    size: Option<Vec2>,
    /// Maximizing never overwrites the last normal position or size.
    maximized: bool,
    /// The selected device ("" = Please Select).
    pub device: String,
    pub tab: usize,
    pub rows: Vec<Vec<LearnRow>>,
    pub sel: Vec<Option<usize>>,
    pub learn: bool,
    filter: LearnFilter,
    /// An alert: (title, message).
    pub alert: Option<(String, String)>,
    pub ask: Option<Ask>,
    /// A cell being typed in: (row, column, text).
    edit: Option<(usize, usize, String)>,
    /// What the last edit ran into: the input-side and the output-side entry.
    clash: (
        Option<crate::midi_csv::Entry>,
        Option<crate::midi_csv::Entry>,
    ),
    sort: HashMap<usize, (usize, bool)>,
    /// Where things were drawn, by name (for the scripted check).
    pub at: HashMap<String, Pos2>,
    /// LEARN wrote a code (for the scripted check).
    pub learned: u32,
}

impl Win {
    fn learn_target(&self) -> Option<(usize, usize)> {
        if !self.open
            || self.setup.open
            || !self.learn
            || self.ask.is_some()
            || self.alert.is_some()
            || self.edit.is_some()
        {
            return None;
        }
        Some((self.tab, self.sel.get(self.tab).copied().flatten()?))
    }

    /// Only selection changes here. Direct and trial controllers allow the
    /// same inspection as editable MIDI maps, without enabling their editors.
    fn navigate(&mut self, key: egui::Key) -> bool {
        use egui::Key::*;
        if matches!(key, ArrowLeft | ArrowRight) {
            let tabs = shown_tabs();
            if let Some(index) = tabs.iter().position(|t| *t == self.tab) {
                self.tab = tabs[if key == ArrowLeft {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(tabs.len() - 1)
                }];
            }
            return true;
        }
        if !matches!(key, ArrowUp | ArrowDown | Home | End) {
            return false;
        }
        let Some(selected) = self.sel.get_mut(self.tab) else {
            return true;
        };
        let Some(last) = self
            .rows
            .get(self.tab)
            .and_then(|rows| rows.len().checked_sub(1))
        else {
            *selected = None;
            return true;
        };
        *selected = Some(match key {
            Home => 0,
            End => last,
            ArrowUp => selected.map_or(last, |r| r.saturating_sub(1).min(last)),
            _ => selected.map_or(0, |r| r.saturating_add(1).min(last)),
        });
        true
    }
}

/// The root draws MIDI after the browser and shortcut handlers. They must
/// reserve keyboard presses for the open window even before a row has focus.
pub(crate) fn owns_keyboard(app: &App, ctx: &egui::Context) -> bool {
    ctx.viewport_id() == egui::ViewportId::ROOT && (app.midi.win.open || app.midi.win.setup.open)
}

/// Handle keys before painting any layer, so dismissing one cannot send the
/// same key to its parent. Leave the popup's own Escape handling intact.
fn keyboard(midi: &mut MidiState, ctx: &egui::Context) -> bool {
    if !ctx.input(|i| i.focused)
        || ctx.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some())
    {
        return false;
    }
    let w = &mut midi.win;
    let table = w.open
        && !w.setup.open
        && w.alert.is_none()
        && w.ask.is_none()
        && w.edit.is_none()
        && !ctx.wants_keyboard_input();
    let mut reveal = false;
    let mut escape = false;
    ctx.input_mut(|i| {
        i.events.retain(|event| {
            let egui::Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat,
                ..
            } = event
            else {
                return true;
            };
            if !modifiers.is_none() {
                return true;
            }
            if *key == egui::Key::Escape {
                escape |= !*repeat;
                return false;
            }
            if table && !escape && w.navigate(*key) {
                reveal = true;
                return false;
            }
            true
        })
    });
    if escape {
        if w.setup.open {
            w.setup.open = false;
        } else if w.alert.is_some() {
            w.alert = None;
        } else if w.ask.is_some() {
            w.ask = None;
        } else if w.edit.is_some() {
            w.edit = None;
        } else if w.learn {
            set_learn(midi, false);
        } else {
            close(midi);
        }
    }
    reveal
}

fn tab_of(i: usize) -> Tab {
    TABS[i.min(TABS.len() - 1)].0
}

fn tab_index(t: Tab) -> Option<usize> {
    TABS.iter().position(|x| x.0 == t)
}

/// The tabs on screen: VIDEO is added only when video is enabled, which it never is here.
fn shown_tabs() -> Vec<usize> {
    (0..TABS.len())
        .filter(|i| tab_of(*i) != Tab::Video)
        .collect()
}

// ---------------------------------------------------------------------- the top bar's button

/// The `MIDI` text button of the Performance top bar. rekordbox places it 88 pt left of its
/// plan label (`MainComponent::resized`: 30 x 16 at y 8); `r` is that rectangle.
pub fn header_button(app: &mut App, ui: &mut Ui, r: Rect) {
    let connected = app.midi.connected();
    let resp = ui.interact(
        r.expand2(vec2(2.0, 4.0)),
        ui.id().with("midi_button"),
        Sense::click(),
    );
    // The header toggles the entire MIDI stack. A port may have connected or
    // disconnected while setup was open. Escape still dismisses one layer.
    if resp.clicked() {
        if app.midi.win.open || app.midi.win.setup.open {
            app.midi.win.setup.open = false;
            close(&mut app.midi);
        } else {
            ui.memory_mut(|m| m.stop_text_input());
            if connected {
                if app.midi.win.device.is_empty() && app.midi.devices.len() == 1 {
                    let name = app.midi.devices[0].clone();
                    select_device(&mut app.midi, &name);
                }
                app.midi.win.open = true;
            } else {
                open_setup(&mut app.midi);
            }
        }
    }
    let shown = app.midi.win.setup.open || app.midi.win.open;
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, shown, "MIDI")
    });
    let col = if shown {
        BLUE.c()
    } else {
        crate::ui_feel::hl(&resp, gy(0xE6E6E6), WHITE.c())
    };
    ui.painter().text(
        r.center() + vec2(0.0, 0.5),
        Align2::CENTER_CENTER,
        "MIDI",
        caps(10.7),
        col,
    );
    app.midi.win.at.insert("MIDI".into(), r.center());
    let base = "MIDI LEARN :\nSelect a function, enable LEARN, then move a control on the selected device. LEARN pauses its current mappings until you turn it off.";
    let mut tip = if !app.midi.paused_inputs.is_empty() {
        format!("{base}\nMIDI input is paused for {} because the names conflict. Disconnect one or give their inputs distinct names.", app.midi.paused_inputs.join(", "))
    } else if shown {
        "Close MIDI and controller setup. Escape closes one layer at a time.".to_owned()
    } else if connected {
        base.to_string()
    } else {
        "Open controller setup to choose a mapping folder or see the included profiles.".to_owned()
    };
    if let Some(path) = crate::midi::trace::path() {
        tip.push_str(&format!(
            "\nRecording MIDI diagnostics to {}",
            path.display()
        ));
    }
    resp.on_hover_text(tip);
}

// ---------------------------------------------------------------------- window logic

fn open_setup(midi: &mut MidiState) {
    set_learn(midi, false);
    midi.win.setup.open = true;
}

/// Edits are saved when applied. Browsing and closing preserve the source mapping.
pub fn close(midi: &mut MidiState) {
    set_learn(midi, false);
    let w = &mut midi.win;
    w.open = false;
    w.edit = None;
    w.alert = None;
    w.ask = None;
}

fn device(midi: &MidiState) -> Option<std::sync::Arc<Device>> {
    midi.hub.as_ref()?.device(&midi.win.device)
}

fn editable_device(midi: &MidiState) -> Option<(&Hub, std::sync::Arc<Device>)> {
    Some((
        midi.hub.as_deref()?,
        device(midi).filter(|d| !d.uses_direct_hid() && !d.profile_trial_active())?,
    ))
}

fn save(app: &mut App) {
    if let (Some(hub), Some(dev)) = (app.midi.hub.clone(), device(&app.midi)) {
        if let Err(e) = hub.save_map(&dev) {
            app.toast_err(format!("The MIDI setting could not be saved: {e}"));
        }
    }
}

pub fn set_learn(midi: &mut MidiState, on: bool) {
    let on = on && editable_device(midi).is_some();
    midi.win.learn = on;
    midi.win.filter.reset();
    if let Some(hub) = midi.hub.as_ref() {
        let devices = hub.devices.lock().clone();
        for d in &devices {
            hub.set_learning(d, on && d.name == midi.win.device);
        }
    }
}

/// Pick the device to edit (or none): learning stops, the table shows its mapping.
pub fn select_device(midi: &mut MidiState, name: &str) {
    set_learn(midi, false);
    midi.win.device = name.to_string();
    midi.win.ask = None;
    midi.win.alert = None;
    midi.win.clash = (None, None);
    rebuild_rows(midi);
}

/// The table of the selected device (`addMidiLearnTableData`): every input that is not
/// read-only and whose function is one of the window's commands, with its output; then the
/// outputs that have no input (indicators).
pub fn rebuild_rows(midi: &mut MidiState) {
    let rows =
        device(midi).map_or_else(|| vec![vec![]; TABS.len()], |dev| rows_of(&dev.map.lock()));
    let w = &mut midi.win;
    w.rows = rows;
    w.edit = None;
    w.sel = vec![None; TABS.len()];
    w.sort.clear();
}

fn rows_of(map: &crate::midi_map::MidiMap) -> Vec<Vec<LearnRow>> {
    let reg = registry();
    let mut rows: Vec<Vec<LearnRow>> = vec![vec![]; TABS.len()];
    let mut ins: Vec<&crate::midi_csv::Entry> = map.live_inputs().map(|i| &i.e).collect();
    ins.sort_by_key(|e| e.code);
    let mut used = vec![false; map.outputs.len()];
    let mut outputs_by_action = HashMap::<(&str, u8), Vec<usize>>::new();
    for (index, output) in map.outputs.iter().enumerate().filter(|(_, o)| !o.opts.ro) {
        outputs_by_action
            .entry((&output.name, output.deck))
            .or_default()
            .push(index);
    }
    let mk = |e: &crate::midi_csv::Entry,
              input: Option<u16>,
              output: Option<&crate::midi_csv::Entry>| {
        let f = reg.by_name(&e.name)?;
        let t = tab_index(f.tab)?;
        Some((
            t,
            LearnRow {
                name: e.name.clone(),
                display: f.display.clone(),
                deck: e.deck,
                input,
                output: output.map(|o| o.code),
                ty: type_of_entry(e),
                input_kind: e.kind,
                output_kind: output.map_or(e.kind, |o| o.kind),
                comment: e.comment.clone(),
                min: e.opts.min,
                max: e.opts.max,
            },
        ))
    };
    for e in ins {
        if e.opts.ro || e.kind == crate::midi_csv::Kind::Parameter {
            continue;
        }
        // Its output: the same function and deck, the same code first.
        let oi = outputs_by_action
            .get(&(e.name.as_str(), e.deck))
            .and_then(|indices| {
                let mut available = indices.iter().copied().filter(|i| !used[*i]);
                available
                    .clone()
                    .find(|i| map.outputs[*i].code == e.code)
                    .or_else(|| available.next())
            });
        if let Some((t, row)) = mk(e, Some(e.code), oi.map(|i| &map.outputs[i])) {
            if let Some(i) = oi {
                used[i] = true;
            }
            rows[t].push(row);
        }
    }
    for (i, o) in map.outputs.iter().enumerate() {
        if used[i] || o.opts.ro {
            continue;
        }
        if let Some((t, row)) = mk(o, None, Some(o)) {
            rows[t].push(row);
        }
    }
    rows
}

/// The device list changed.
pub fn devices_changed(app: &mut App, removed: &[String]) {
    let name = app.midi.win.device.clone();
    if !name.is_empty() && (removed.contains(&name) || !app.midi.devices.contains(&name)) {
        // The selected controller was unplugged.
        select_device(&mut app.midi, "");
    }
    if app.midi.devices.is_empty() && app.midi.win.open {
        close(&mut app.midi);
    }
}

/// The text of a refusal (`showAlertIfDuplicated` 0x10165d4f4).
fn clash_alert(
    input: &Option<crate::midi_csv::Entry>,
    output: &Option<crate::midi_csv::Entry>,
) -> Option<String> {
    const CANNOT: &str = "You cannot change the assignment for this MIDI code.";
    const TAKEN: &str = "This MIDI code is already assigned.";
    let reg = registry();
    let known = |e: &crate::midi_csv::Entry| {
        reg.by_name(&e.name)
            .filter(|f| f.tab != Tab::None)
            .map(|f| {
                (
                    TABS.iter()
                        .find(|t| t.0 == f.tab)
                        .map(|t| t.1)
                        .unwrap_or(""),
                    f.display.clone(),
                )
            })
    };
    let code_in = |e: &crate::midi_csv::Entry| format!("\nMIDI IN: {:04X}", e.code);
    let code_out = |e: &crate::midi_csv::Entry| format!("\nMIDI OUT: {:04X}", e.code);
    let named = |e: &crate::midi_csv::Entry| {
        known(e)
            .map(|(tab, name)| format!("{tab}: \n{name}\n"))
            .unwrap_or_default()
    };
    match (input, output) {
        (None, None) => None,
        (i, o)
            if i.as_ref().map(|e| e.opts.ro).unwrap_or(false)
                || o.as_ref().map(|e| e.opts.ro).unwrap_or(false) =>
        {
            Some(format!(
                "{CANNOT}\n{}{}",
                i.as_ref().map(code_in).unwrap_or_default(),
                o.as_ref().map(code_out).unwrap_or_default()
            ))
        }
        (Some(i), None) => Some(if known(i).is_none() {
            format!("{CANNOT}\n{}", code_in(i))
        } else {
            format!("{TAKEN}\n\n{}{}", named(i), code_in(i))
        }),
        (None, Some(o)) => Some(if known(o).is_none() {
            format!("{CANNOT}\n{}", code_out(o))
        } else {
            format!("{TAKEN}\n\n{}{}", named(o), code_out(o))
        }),
        (Some(i), Some(o)) => Some(if known(i).is_none() && known(o).is_none() {
            format!("{CANNOT}\n{}{}", code_in(i), code_out(o))
        } else if i.name == o.name {
            format!("{TAKEN}\n\n{}{}{}", named(i), code_in(i), code_out(o))
        } else {
            format!(
                "{TAKEN}\n\n{}{}\n\n{}{}",
                named(i),
                code_in(i),
                named(o),
                code_out(o)
            )
        }),
    }
}

fn show_clash(app: &mut App) {
    let (i, o) = std::mem::take(&mut app.midi.win.clash);
    if let Some(text) = clash_alert(&i, &o) {
        app.midi.win.alert = Some((String::new(), text));
    }
}

/// MIDI IN of row `r` of the current tab becomes `new`. True when it was taken.
fn commit_in(app: &mut App, r: usize, new: Option<u16>) -> bool {
    let tab = app.midi.win.tab;
    let Some(row) = app.midi.win.rows.get(tab).and_then(|v| v.get(r)).cloned() else {
        return false;
    };
    let Some((hub, dev)) = editable_device(&app.midi) else {
        return false;
    };
    if row.input == new {
        return false;
    }
    let reg = registry();
    let res = hub.try_edit_mapping(&dev, |map| {
        map.change_input(&row.entry(row.input_kind), row.input, new, &|n| {
            reg.learnable(n)
        })
    });
    match res {
        Ok(()) => {
            app.midi.win.rows[tab][r].input = new;
            true
        }
        Err(Reject::Taken(e)) => {
            app.midi.win.clash.0 = Some(e);
            false
        }
        Err(Reject::Revert) => false,
    }
}

fn commit_out(app: &mut App, r: usize, new: Option<u16>) -> bool {
    let tab = app.midi.win.tab;
    let Some(row) = app.midi.win.rows.get(tab).and_then(|v| v.get(r)).cloned() else {
        return false;
    };
    let Some((hub, dev)) = editable_device(&app.midi) else {
        return false;
    };
    if row.output == new {
        return false;
    }
    let reg = registry();
    let res = hub.try_edit_mapping(&dev, |map| {
        map.change_output(&row.entry(row.output_kind), row.output, new, &|n| {
            reg.learnable(n)
        })
    });
    match res {
        Ok(()) => {
            app.midi.win.rows[tab][r].output = new;
            true
        }
        Err(Reject::Taken(e)) => {
            app.midi.win.clash.1 = Some(e);
            false
        }
        Err(Reject::Revert) => false,
    }
}

/// Deck, Type or Comment of a row changed: its entries are rewritten in place.
fn commit_row(app: &mut App, r: usize) {
    let tab = app.midi.win.tab;
    let Some(row) = app.midi.win.rows.get(tab).and_then(|v| v.get(r)).cloned() else {
        return;
    };
    let Some((hub, dev)) = editable_device(&app.midi) else {
        return;
    };
    if row.input.is_none() && row.output.is_none() {
        return;
    }
    hub.edit_mapping(&dev, |map| {
        map.rewrite(&row.entry(row.input_kind), row.input, None);
        map.rewrite(&row.entry(row.output_kind), None, row.output);
    });
    save(app);
}

/// A message seen while LEARN is armed (`eventPropertyChangedDelegate`): its code goes into
/// the selected row of the current tab as MIDI IN and as MIDI OUT.
pub fn learn_message(app: &mut App, dev_name: &str, msg: [u8; 3]) {
    let w = &mut app.midi.win;
    if w.device != dev_name {
        return;
    }
    let Some((tab, r)) = w.learn_target() else {
        return;
    };
    let Some(row) = w.rows.get(tab).and_then(|rows| rows.get(r)) else {
        return;
    };
    let jog = matches!(row.ty, T_JOG_ROTATE | T_JOG_TOUCH);
    let code = if jog {
        // Keep the first matching control. A touch can be followed by another
        // CC, and turn bursts can include multiple messages on the same port.
        if row.input.is_some() {
            return;
        }
        crate::midi_map::learn_jog_code_for_port(dev_name, &row.name, msg)
    } else {
        w.filter.feed(&msg)
    };
    let Some(code) = code else { return };
    w.clash = (None, None);
    let a = commit_in(app, r, Some(code));
    let b = !jog && commit_out(app, r, Some(code));
    if a || b {
        app.midi.win.learned += 1;
        save(app);
    }
    show_clash(app);
}

/// ADD: the command joins the current tab without codes, on deck 1 when it has decks.
pub fn add_row(app: &mut App, name: &str) {
    let Some(f) = registry().by_name(name) else {
        return;
    };
    let w = &mut app.midi.win;
    let tab = w.tab;
    if w.rows.len() <= tab {
        return;
    }
    w.rows[tab].push(LearnRow {
        name: f.name.clone(),
        display: f.display.clone(),
        deck: f.per_deck as u8,
        input: None,
        output: None,
        ty: f.ty,
        input_kind: kind_of_type(f.ty),
        output_kind: kind_of_type(f.ty),
        comment: String::new(),
        min: -1,
        max: -1,
    });
    w.sel[tab] = Some(w.rows[tab].len() - 1);
    w.edit = None;
}

/// DUPLICATE: a copy of the selected row without its codes, right under it.
pub fn duplicate_row(app: &mut App) {
    let w = &mut app.midi.win;
    let tab = w.tab;
    let Some(r) = w.sel.get(tab).copied().flatten() else {
        return;
    };
    let Some(mut row) = w.rows[tab].get(r).cloned() else {
        return;
    };
    row.input = None;
    row.output = None;
    w.rows[tab].insert(r + 1, row);
    w.sel[tab] = Some(r + 1);
    w.edit = None;
}

/// DELETE (after the confirmation): the row goes, and its codes stay switched off.
pub fn delete_row(app: &mut App) {
    let tab = app.midi.win.tab;
    let Some(r) = app.midi.win.sel.get(tab).copied().flatten() else {
        return;
    };
    if r >= app.midi.win.rows[tab].len() {
        return;
    }
    let row = app.midi.win.rows[tab].remove(r);
    app.midi.win.sel[tab] = None;
    app.midi.win.edit = None;
    if row.input.is_none() && row.output.is_none() {
        return;
    }
    if let Some((hub, dev)) = editable_device(&app.midi) {
        hub.edit_mapping(&dev, |map| map.delete(row.input, row.output));
    }
    save(app);
}

fn pick_file(save_name: Option<&str>) -> Option<std::path::PathBuf> {
    // (The scripted check names the file instead of using the panel.)
    if let Ok(p) = std::env::var("PREPDECK_MIDI_FILE") {
        return Some(p.into());
    }
    let docs = dirs::document_dir().unwrap_or_else(|| ".".into());
    match save_name {
        Some(n) => rfd::FileDialog::new()
            .set_title("Select a location")
            .set_directory(docs)
            .set_file_name(n)
            .add_filter("csv", &["csv"])
            .save_file(),
        None => rfd::FileDialog::new()
            .set_title("Select MIDI setting file")
            .set_directory(docs)
            .add_filter("csv", &["csv"])
            .pick_file(),
    }
}

/// EXPORT: the user's part of the mapping, in rekordbox's file format. False when the file
/// could not be written; None when no place was chosen.
pub fn export(app: &mut App) -> Option<bool> {
    let (hub, dev) = editable_device(&app.midi)?;
    let path = pick_file(Some(&crate::midi_csv::export_name(&dev.name)))?;
    let text = dev.map.lock().save_text();
    match hub.export_file(&dev.name, &path, text.as_bytes()) {
        Ok(()) => Some(true),
        Err(e) => {
            app.midi.win.alert = Some(("Export failed".into(), e.to_string()));
            Some(false)
        }
    }
}

/// Import into the recordbox copy only after validating the selected file.
pub fn import(app: &mut App) {
    let Some((hub, dev)) = editable_device(&app.midi) else {
        return;
    };
    let Some(path) = pick_file(None) else { return };
    if let Err(e) =
        crate::midi_csv::read_file(&path).and_then(|bytes| hub.write_override(&dev.name, &bytes))
    {
        app.midi.win.alert = Some(("Cannot import the MIDI setting file".into(), e.to_string()));
        return;
    }
    let replacement = hub.load_map(&dev.name).0;
    hub.edit_mapping(&dev, |map| *map = replacement);
    rebuild_rows(&mut app.midi);
}

/// Reset this recordbox device to its factory mapping, including when a native user map exists.
pub fn reset_default(app: &mut App) {
    let Some((hub, dev)) = editable_device(&app.midi) else {
        return;
    };
    if let Err(e) = hub.write_override(
        &dev.name,
        crate::midi_csv::empty_user_file(&dev.name).as_bytes(),
    ) {
        app.midi.win.alert = Some(("MIDI settings could not be reset".into(), e.to_string()));
        return;
    }
    let replacement = hub.load_map(&dev.name).0;
    hub.edit_mapping(&dev, |map| *map = replacement);
    rebuild_rows(&mut app.midi);
}

fn sort_rows(w: &mut Win, col: usize) {
    let tab = w.tab;
    let asc = match w.sort.get(&tab) {
        Some(&(c, a)) if c == col => !a,
        _ => true,
    };
    w.sort.insert(tab, (col, asc));
    let Some(rows) = w.rows.get_mut(tab) else {
        return;
    };
    let hexs = |c: Option<u16>| c.map(|c| format!("{c:04X}")).unwrap_or_default();
    let key = |r: &LearnRow| match col {
        0 => r.display.clone(),
        1 => r.deck.to_string(),
        2 => hexs(r.input),
        3 => type_text(r.ty).to_string(),
        4 => hexs(r.output),
        _ => r.comment.clone(),
    };
    // Original indices distinguish even two identical, unassigned copies. Keep Learn and
    // an open cell editor attached to the same row after the table moves under them.
    let mut indexed: Vec<_> = rows.drain(..).enumerate().collect();
    if asc {
        indexed.sort_by_cached_key(|(_, row)| key(row));
    } else {
        indexed.sort_by_cached_key(|(_, row)| std::cmp::Reverse(key(row)));
    }
    let new_index = |old| indexed.iter().position(|(i, _)| *i == old);
    w.sel[tab] = w.sel[tab].and_then(new_index);
    w.edit = w
        .edit
        .take()
        .and_then(|(r, c, text)| Some((new_index(r)?, c, text)));
    rows.extend(indexed.into_iter().map(|(_, row)| row));
}

// ---------------------------------------------------------------------- drawing

/// JUCE's `drawFittedText` on one line, as the buttons and status lines use it: the text at
/// `size` when it fits `width`, else squashed to fit down to 70 % of the size, else elided with
/// "…" at 70 %. JUCE squashes the glyphs horizontally; egui scales the font instead. Returns
/// the galley and whether it was elided, so the caller can put the full text on hover.
fn fitted_galley(
    ui: &Ui,
    text: &str,
    size: f32,
    width: f32,
    color: Color32,
) -> (std::sync::Arc<egui::Galley>, bool) {
    const MIN_SCALE: f32 = 0.7;
    let painter = ui.painter();
    let full = painter.layout_no_wrap(text.to_owned(), jf(size), color);
    if full.size().x <= width {
        return (full, false);
    }
    let smallest = size * MIN_SCALE;
    let mut fitted = (size * width / full.size().x).max(smallest);
    loop {
        let galley = painter.layout_no_wrap(text.to_owned(), jf(fitted), color);
        if galley.size().x <= width {
            return (galley, false);
        }
        if fitted <= smallest {
            break;
        }
        fitted = (fitted - 0.5).max(smallest);
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), jf(smallest), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    (ui.fonts(|fonts| fonts.layout_job(job)), true)
}

/// A status line in its slot, fitted like a button label, with the full text on hover when it
/// had to be elided.
fn status_text(ui: &Ui, slot: Rect, id: &str, text: &str, color: Color32) {
    let (galley, elided) = fitted_galley(ui, text, 13.0, slot.width().max(1.0), color);
    let at = Align2::LEFT_CENTER
        .anchor_size(slot.left_center(), galley.size())
        .min;
    ui.painter().with_clip_rect(slot).galley(at, galley, color);
    if elided {
        ui.interact(slot, ui.id().with(id), Sense::hover())
            .on_hover_text(text);
    }
}

/// A text button as JUCE's LookAndFeel_V4 draws it: 6 pt corners (square on a side joined to
/// its neighbour), 1 pt outline, text at 0.6 of the height inside a 5 pt indent on each side.
/// A label that does not fit is squashed, then elided with its full text on hover
/// (`drawFittedText`); it never spills over its neighbours.
pub(crate) fn text_button(
    ui: &mut Ui,
    r: Rect,
    id: &str,
    label: &str,
    on: bool,
    enabled: bool,
    join: (bool, bool),
) -> egui::Response {
    let resp = ui.interact(
        r,
        ui.id().with(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let mut bg = if on { BTN_ON.c() } else { BTN_BG.c() };
    let (hv, dn) = (
        crate::ui_feel::hover_if(&resp, enabled),
        crate::ui_feel::press_if(&resp, enabled),
    );
    if hv > 0.0 || dn > 0.0 {
        bg = mix(bg, 0.05 * hv + (0.2 - 0.05 * hv) * dn);
    }
    let a = if enabled { 1.0 } else { 0.5 };
    let cr = |sq: bool| if sq { 0 } else { 6 };
    let rounding = egui::CornerRadius {
        nw: cr(join.0),
        sw: cr(join.0),
        ne: cr(join.1),
        se: cr(join.1),
    };
    let p = ui.painter();
    p.rect_filled(r.shrink(0.5), rounding, bg.gamma_multiply(a));
    p.rect_stroke(
        r.shrink(0.5),
        rounding,
        Stroke::new(1.0_f32, Color32::BLACK),
        egui::StrokeKind::Middle,
    );
    let color = TEXT.gamma_multiply(a);
    let (galley, elided) = fitted_galley(
        ui,
        label,
        (r.height() * 0.6).min(16.0),
        (r.width() - 10.0).max(1.0),
        color,
    );
    let at = Align2::CENTER_CENTER
        .anchor_size(r.center(), galley.size())
        .min;
    ui.painter().with_clip_rect(r).galley(at, galley, color);
    if elided {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

/// JUCE's `Colour::contrasting(amount)` for the greys used here: towards white for a dark
/// colour, towards black for a light one.
fn mix(c: Color32, amount: f32) -> Color32 {
    let to = if c.r() as u32 + c.g() as u32 + c.b() as u32 >= 384 {
        0.0
    } else {
        255.0
    };
    let f = |v: u8| (v as f32 + (to - v as f32) * amount).round() as u8;
    Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
}

/// A combo box as LookAndFeel_V4 draws it: 3 pt corners, the arrow in the 20 pt zone 30 pt
/// from the right edge. With `fit` the text is fitted like a button label, with the full text
/// on hover when elided; table cells clip their data instead.
fn combo_box(
    ui: &mut Ui,
    r: Rect,
    id: impl std::hash::Hash,
    text: &str,
    dim: bool,
    enabled: bool,
    fit: bool,
) -> egui::Response {
    let resp = ui.interact(
        r,
        ui.id().with(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let p = ui.painter();
    p.rect_filled(r, 3.0, BOX_BG);
    p.rect_stroke(
        r.shrink(0.5),
        3.0,
        Stroke::new(1.0_f32, Color32::BLACK),
        egui::StrokeKind::Middle,
    );
    let (ax, cy) = (r.max.x - 30.0, r.center().y);
    let col = WHITE.c().gamma_multiply(if enabled { 0.9 } else { 0.2 });
    p.add(egui::Shape::line(
        vec![
            pos2(ax + 3.0, cy - 2.0),
            pos2(ax + 10.0, cy + 3.0),
            pos2(ax + 17.0, cy - 2.0),
        ],
        Stroke::new(2.0_f32, col),
    ));
    let tc = TEXT.gamma_multiply(if dim || !enabled { 0.5 } else { 1.0 });
    let clip = Rect::from_min_max(r.min, pos2(r.max.x - 30.0, r.max.y));
    let size = (r.height() * 0.85).min(15.0);
    if !fit {
        p.with_clip_rect(clip).text(
            pos2(r.min.x + 6.0, cy),
            Align2::LEFT_CENTER,
            text,
            jf(size),
            tc,
        );
        return resp;
    }
    let (galley, elided) = fitted_galley(ui, text, size, (r.width() - 36.0).max(1.0), tc);
    let at = Align2::LEFT_CENTER
        .anchor_size(pos2(r.min.x + 6.0, cy), galley.size())
        .min;
    ui.painter().with_clip_rect(clip).galley(at, galley, tc);
    if elided {
        resp.on_hover_text(text)
    } else {
        resp
    }
}

/// Fit long transient menus to the viewport and allow dragging the grip
/// without treating a drag as selecting a mapping.
fn resizable_menu<R>(
    ui: &mut Ui,
    id: egui::Id,
    ideal: Vec2,
    room: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let screen = ui.ctx().screen_rect().size();
    let max = vec2(screen.x - 24.0, room - 16.0).max(Vec2::splat(1.0));
    egui::Resize::default()
        .id_salt(id)
        .default_size(ideal.min(max))
        .min_size(vec2(156.0, 34.0).min(max))
        .max_size(max)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, add)
                .inner
        })
}

fn menu_vertical_fit(
    screen: Rect,
    anchor: Rect,
    height: f32,
    prefer_above: bool,
) -> (egui::AboveOrBelow, f32) {
    let above = (anchor.top() - screen.top()).max(0.0);
    let below = (screen.bottom() - anchor.bottom()).max(0.0);
    if (prefer_above && (above >= height || above >= below))
        || (!prefer_above && below < height && above > below)
    {
        (egui::AboveOrBelow::Above, above)
    } else {
        (egui::AboveOrBelow::Below, below)
    }
}

fn popup_anchor(ui: &Ui, rect: Rect) -> Rect {
    ui.ctx()
        .layer_transform_to_global(ui.layer_id())
        .map_or(rect, |transform| transform * rect)
}

/// A popup list in the window's menu colours. Returns the index picked.
fn menu_popup(
    ui: &mut Ui,
    resp: &egui::Response,
    id: egui::Id,
    width: f32,
    items: &[String],
    at: &mut HashMap<String, Pos2>,
) -> Option<usize> {
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    let mut hit = None;
    menu_style(ui);
    let height = (items.len() as f32 * 22.0).clamp(34.0, 430.0);
    let (side, room) = menu_vertical_fit(
        ui.ctx().screen_rect(),
        popup_anchor(ui, resp.rect),
        height + 16.0,
        false,
    );
    egui::popup::popup_above_or_below_widget(
        ui,
        id,
        resp,
        side,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let widest = items
                .iter()
                .map(|it| {
                    ui.painter()
                        .layout_no_wrap(it.clone(), jf(15.0), TEXT.c())
                        .size()
                        .x
                        + 32.0
                })
                .fold(width, f32::max);
            let ideal = vec2(widest, height);
            resizable_menu(ui, id, ideal, room, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for (i, it) in items.iter().enumerate() {
                    let r = menu_item(ui, it, false);
                    at.insert(format!("item:{it}"), r.rect.center());
                    if r.clicked() {
                        hit = Some(i);
                        ui.memory_mut(|m| m.close_popup());
                    }
                }
            });
        },
    );
    hit
}

fn menu_style(ui: &mut Ui) {
    let v = ui.visuals_mut();
    v.window_fill = BOX_BG.c();
    v.panel_fill = BOX_BG.c();
    v.window_stroke = Stroke::new(1.0_f32, gy(0x101010));
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.menu_corner_radius = egui::CornerRadius::same(0);
}

fn menu_item(ui: &mut Ui, label: &str, sub: bool) -> egui::Response {
    let (r, resp) =
        ui.allocate_exact_size(vec2(ui.available_width().max(1.0), 22.0), Sense::click());
    if let Some(c) = crate::ui_feel::hover_fill(&resp, MENU_HI) {
        ui.painter().rect_filled(r, 0.0, c);
    }
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), jf(15.0), TEXT.c());
    let clipped = galley.size().x > (r.width() - if sub { 26.0 } else { 16.0 }).max(0.0);
    let label_bounds = Rect::from_min_max(
        r.min,
        pos2(
            (r.max.x - if sub { 20.0 } else { 4.0 }).max(r.min.x),
            r.max.y,
        ),
    );
    let y = r.center().y - galley.size().y / 2.0;
    ui.painter()
        .with_clip_rect(label_bounds.intersect(ui.clip_rect()))
        .galley(pos2(r.min.x + 10.0, y), galley, TEXT.c());
    if sub {
        let c = pos2(r.max.x - 10.0, r.center().y);
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                c + vec2(-3.0, -4.0),
                c + vec2(3.0, 0.0),
                c + vec2(-3.0, 4.0),
            ],
            TEXT,
            Stroke::NONE,
        ));
    }
    if clipped {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

/// The window, when it is open.
pub fn window(app: &mut App, ctx: &egui::Context) {
    if app.midi.win.open && app.midi.win.rows.len() != TABS.len() {
        rebuild_rows(&mut app.midi);
    }
    let previous_target = app.midi.win.learn_target();
    let reveal = owns_keyboard(app, ctx) && keyboard(&mut app.midi, ctx);
    setup::window(app, ctx);
    if !app.midi.win.open {
        return;
    }
    // rekordbox's MIDI LEARN window has a LookAndFeel of its own (`MidiLearnLookAndFeel`, JUCE
    // V3 colours; of the theme table it sets only 0x01002800), so it is drawn as in Dark.
    let _midi_dark = crate::theme::dark_scope(true);
    let bounds = ctx.screen_rect().shrink(6.0);
    let outer = window_rect(&app.midi.win, bounds);
    let origin = outer.min + vec2(0.0, TITLE_H);
    let modal =
        app.midi.win.alert.is_some() || app.midi.win.ask.is_some() || app.midi.win.setup.open;
    let mut close_now = false;
    egui::Area::new(egui::Id::new("midi_setting"))
        .order(egui::Order::Foreground)
        .fixed_pos(outer.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(outer.expand(1.0));
            let (_, bg) = ui.allocate_exact_size(outer.size(), Sense::click());
            let _ = bg;
            let p = ui.painter().clone();
            // The title bar (a native one in rekordbox): the close button and the title.
            let title = Rect::from_min_size(outer.min, vec2(outer.width(), TITLE_H));
            p.rect_filled(outer.expand(1.0), 6.0, gy(0x3A3A3A));
            p.rect_filled(
                title,
                egui::CornerRadius {
                    nw: 6,
                    ne: 6,
                    sw: 0,
                    se: 0,
                },
                gy(0x2A2A2C),
            );
            title_controls(ui, &mut app.midi.win, title, modal);
            let cb = Rect::from_center_size(
                pos2(title.min.x + 14.0, title.center().y),
                vec2(12.0, 12.0),
            );
            let cresp = ui.interact(cb.expand(3.0), ui.id().with("close"), Sense::click());
            p.circle_filled(cb.center(), 6.0, hex(0xFF5F57));
            let ch = crate::ui_feel::hover(&cresp);
            if ch > 0.0 {
                let c = cb.center();
                p.line_segment(
                    [c + vec2(-2.5, -2.5), c + vec2(2.5, 2.5)],
                    Stroke::new(1.2_f32, crate::motion::fade(hex(0x4D0000), ch)),
                );
                p.line_segment(
                    [c + vec2(-2.5, 2.5), c + vec2(2.5, -2.5)],
                    Stroke::new(1.2_f32, crate::motion::fade(hex(0x4D0000), ch)),
                );
            }
            app.midi.win.at.insert("close".into(), cb.center());
            if cresp.clicked() && !modal {
                close_now = true;
            }
            let body = Rect::from_min_max(origin, (outer.max - vec2(0.0, 16.0)).max(origin));
            p.rect_filled(body, 0.0, gy(0x000000));
            // Keep the resize grip outside the table and its scrollbars.
            if !app.midi.win.maximized && !modal {
                let grip = Rect::from_min_max(outer.max - vec2(15.0, 15.0), outer.max);
                let resize = ui
                    .interact(grip, ui.id().with("resize"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
                if resize.dragged() {
                    let fitted = midi_panel_rect(
                        bounds,
                        origin,
                        outer.size() - vec2(0.0, TITLE_H) + resize.drag_delta(),
                    );
                    app.midi.win.size = Some(fitted.size() - vec2(0.0, TITLE_H));
                    app.midi.win.pos = Some(fitted.min + vec2(0.0, TITLE_H));
                }
                for offset in [4.0, 8.0, 12.0] {
                    p.line_segment(
                        [outer.max - vec2(2.0, offset), outer.max - vec2(offset, 2.0)],
                        Stroke::new(1.0_f32, gy(0x888888)),
                    );
                }
            }
            let mut child =
                ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("midi_body"));
            child.set_clip_rect(body);
            if modal {
                child.disable();
            }
            let canvas = body.size().max(vec2(984.0, 240.0));
            if body.size() == canvas {
                #[cfg(test)]
                for edge in ["midi_viewport:min", "midi_viewport:max"] {
                    app.midi.win.at.remove(edge);
                }
                content(app, &mut child, origin, canvas, !modal, reveal);
            } else {
                // On smaller windows pan the fixed-width button and tab layout
                // rather than allowing buttons or table columns to overlap.
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(&mut child, |ui| {
                        #[cfg(test)]
                        {
                            app.midi
                                .win
                                .at
                                .insert("midi_viewport:min".into(), ui.clip_rect().min);
                            app.midi
                                .win
                                .at
                                .insert("midi_viewport:max".into(), ui.clip_rect().max);
                        }
                        let (rect, _) = ui.allocate_exact_size(canvas, Sense::hover());
                        let mut content_ui = ui.new_child(
                            egui::UiBuilder::new().max_rect(rect).id_salt("midi_canvas"),
                        );
                        content(app, &mut content_ui, rect.min, canvas, !modal, reveal);
                    });
            }
        });
    if close_now {
        close(&mut app.midi);
        return;
    }
    dialogs(app, ctx);
    if previous_target != app.midi.win.learn_target() && app.midi.win.learn {
        if let Some(dev) = device(&app.midi) {
            dev.change_learn_target();
        }
    }
}

fn window_rect(w: &Win, bounds: Rect) -> Rect {
    if w.maximized {
        return bounds;
    }
    midi_panel_rect(
        bounds,
        w.pos.unwrap_or(pos2(100.0, 128.0)),
        w.size.unwrap_or(vec2(W, H + 16.0)),
    )
}

fn title_controls(ui: &mut Ui, w: &mut Win, title: Rect, modal: bool) {
    let p = ui.painter();
    if title.width() >= 192.0 {
        p.text(
            title.center(),
            Align2::CENTER_CENTER,
            "MIDI setting",
            bold(13.0),
            gy(0xD0D0D0),
        );
    }
    // Keep the close and maximize hit targets completely outside the drag area.
    let center = pos2(title.left() + 35.0, title.center().y);
    let button = Rect::from_center_size(center, Vec2::splat(18.0));
    let drag_area = Rect::from_min_max(pos2(button.right() + 2.0, title.top()), title.max);
    let sense = if modal {
        Sense::hover()
    } else {
        Sense::click()
    };
    let zoom = crate::ui_kit::expand_button(ui, center, w.maximized, !modal);
    let drag = ui.interact(
        drag_area,
        ui.id().with("title"),
        if !modal && !w.maximized {
            Sense::click_and_drag()
        } else {
            sense
        },
    );
    w.at.insert("maximize".into(), center);
    w.at.insert("title".into(), drag_area.center());
    if !modal && (zoom || drag.double_clicked()) {
        w.maximized = !w.maximized;
        ui.ctx().request_repaint();
    } else if drag.dragged() && !modal && !w.maximized {
        w.pos = Some(title.left_bottom() + drag.drag_delta());
    }
}

fn midi_panel_rect(bounds: Rect, requested_origin: Pos2, requested_size: Vec2) -> Rect {
    let max = bounds.size().max(Vec2::splat(1.0));
    let size = (requested_size + vec2(0.0, TITLE_H)).clamp(vec2(420.0, 220.0).min(max), max);
    let top = (requested_origin - vec2(0.0, TITLE_H))
        .clamp(bounds.min, (bounds.max - size).max(bounds.min));
    Rect::from_min_size(top, size)
}

fn content(app: &mut App, ui: &mut Ui, o: Pos2, size: Vec2, live: bool, reveal: bool) {
    let (w, h) = (size.x, size.y);
    let p = ui.painter().clone();
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(o + vec2(x, y), vec2(w, h));
    let selected = device(&app.midi);
    let trial = selected.as_ref().is_some_and(|d| d.profile_trial_active());
    let hid = selected.as_ref().is_some_and(|d| d.uses_direct_hid());
    let can_edit = selected.is_some() && !trial && !hid;
    let tips = app.prefs.tooltips;
    let tip = move |r: egui::Response, t: &str| if tips { r.on_hover_text(t) } else { r };

    // ---- the device
    p.text(
        o + vec2(32.0 + 5.0, 24.0),
        Align2::LEFT_CENTER,
        "Connected device",
        jf(15.0),
        WHITE.c(),
    );
    let names = app.midi.devices.clone();
    let cur = app.midi.win.device.clone();
    let shown = if !cur.is_empty() {
        cur.clone()
    } else if names.is_empty() {
        "(no choices)".to_string()
    } else {
        "Please Select".to_string()
    };
    let cr = at(16.0, 40.0, 208.0, 24.0);
    let cresp = combo_box(ui, cr, "device", &shown, cur.is_empty(), live, true);
    app.midi.win.at.insert("device".into(), cr.center());
    let source_tip = if hid {
        "Direct USB uses a built-in map. For the original Traktor Kontrol X1, edit wheels and SHIFT assignments in Controller setup. MIDI Learn is available when a controller connects over MIDI."
    } else if trial {
        "The built-in controller profile is on trial for this connection. Stop the trial to return to your previous mapping."
    } else if selected.as_ref().is_some_and(|d| d.from_rekordbox()) {
        "This controller uses your AlphaTheta Rekordbox user mapping. MIDI Learn saves your edits in recordbox."
    } else {
        "Choose a connected MIDI input. recordbox reads available factory and user mappings and saves edits in its own folder."
    };
    let cresp = tip(cresp, source_tip);
    let mut at_map = std::mem::take(&mut app.midi.win.at);
    if let Some(i) = menu_popup(
        ui,
        &cresp,
        ui.id().with("device_pop"),
        208.0,
        &names,
        &mut at_map,
    ) {
        app.midi.win.at = at_map;
        select_device(&mut app.midi, &names[i]);
    } else {
        app.midi.win.at = at_map;
    }
    // Status lines end 8 pt before DEFAULT and Controller setup….
    let status = |x: f32| {
        Rect::from_min_max(
            o + vec2(x, 40.0),
            pos2((o.x + w - 192.0).max(o.x + x + 1.0), o.y + 64.0),
        )
    };
    if hid {
        status_text(
            ui,
            status(240.0),
            "status_direct",
            "Direct USB · built-in map",
            hex(0xAEB3B6),
        );
    } else if let Some(profile) = selected
        .as_ref()
        .and_then(|d| d.automatic_profile())
        .filter(|_| !trial)
    {
        let label = format!("{} · built-in test profile", profile.model());
        let r = at(240.0, 40.0, 405.0, 24.0);
        status_text(
            ui,
            r.intersect(status(240.0)),
            "status_builtin",
            &label,
            hex(0xAEB3B6),
        );
        ui.interact(r, ui.id().with("builtin_profile_info"), Sense::hover())
            .on_hover_text(profile.setup_tip());
    } else if let Some((d, profile)) = selected.as_ref().and_then(|d| {
        Some((
            d,
            crate::midi_csv::trial_profile(&d.name).filter(|p| p.has_data())?,
        ))
    }) {
        let short = profile.model();
        let setup = profile.setup_tip();
        let label = if trial {
            "Stop trial".to_owned()
        } else {
            "Try profile".to_owned()
        };
        let r = at(240.0, 40.0, 152.0, 24.0);
        let button = text_button(
            ui,
            r,
            "controller_trial",
            &label,
            trial,
            live,
            (false, false),
        );
        if tip(button, setup).clicked() {
            set_learn(&mut app.midi, false);
            if let Some(hub) = &app.midi.hub {
                hub.set_profile_trial(d, !trial);
            }
            app.midi.win.edit = None;
            app.midi.win.ask = None;
            rebuild_rows(&mut app.midi);
            ui.ctx().request_repaint();
            return;
        }
        status_text(
            ui,
            status(401.0),
            "status_trial",
            &format!("{short} · this connection only"),
            hex(0xAEB3B6),
        );
    } else if let Some(d) = selected.as_ref().filter(|d| !d.needs_auth || trial) {
        // General-purpose controllers (pad grids, knob boxes, keyboards) are never matched by
        // port name; a template is applied here, for this connection only.
        let r = at(240.0, 40.0, 152.0, 24.0);
        let label = if trial {
            "Stop template"
        } else {
            "Template…"
        };
        app.midi
            .win
            .at
            .insert("controller_template".into(), r.center());
        let button = text_button(
            ui,
            r,
            "controller_template",
            label,
            trial,
            live,
            (false, false),
        );
        let button = tip(button, "Apply a built-in template for a general-purpose controller to this connection. Your own mapping comes back when you stop it or reconnect.");
        if trial {
            if button.clicked() {
                if let Some(hub) = &app.midi.hub {
                    hub.set_session_profile(d, None);
                }
                rebuild_rows(&mut app.midi);
                ui.ctx().request_repaint();
                return;
            }
            status_text(
                ui,
                status(401.0),
                "status_template",
                "Template · this connection only",
                hex(0xAEB3B6),
            );
        } else {
            let templates: Vec<_> = crate::midi_csv::TrialProfile::templates().collect();
            let names: Vec<String> = templates.iter().map(|t| t.template_menu_label()).collect();
            let mut at_map = std::mem::take(&mut app.midi.win.at);
            let popup = ui.id().with("template_pop");
            let chosen = menu_popup(ui, &button, popup, 240.0, &names, &mut at_map);
            if app
                .screenshot
                .as_ref()
                .is_some_and(|(_, frame)| *frame == 120)
                && ui.memory(|m| m.is_popup_open(popup))
                && names
                    .first()
                    .is_some_and(|name| at_map.contains_key(&format!("item:{name}")))
            {
                eprintln!("MIDI gallery: Template menu open");
            }
            app.midi.win.at = at_map;
            if let Some(i) = chosen {
                set_learn(&mut app.midi, false);
                if let Some(hub) = &app.midi.hub {
                    hub.set_session_profile(d, Some(templates[i]));
                }
                app.midi.win.edit = None;
                app.midi.win.ask = None;
                rebuild_rows(&mut app.midi);
                ui.ctx().request_repaint();
                return;
            }
        }
    } else if selected.as_ref().is_some_and(|d| d.needs_auth) {
        // A generic MIDI profile has its own setup tip. Show the native-mode
        // warning only when there is no profile, rather than covering its label.
        status_text(
            ui,
            status(240.0),
            "status_native",
            "Native mode requires a hardware handshake. Check the controller's USB MIDI mode.",
            hex(0xE04848),
        );
    }

    let setup_button = at(w - 184.0, 8.0, 150.0, 24.0);
    #[cfg(test)]
    app.midi
        .win
        .at
        .insert("auto_setup".into(), setup_button.center());
    if text_button(
        ui,
        setup_button,
        "auto_setup",
        "Controller setup…",
        false,
        live,
        (false, false),
    )
    .clicked()
    {
        open_setup(&mut app.midi);
    }

    // ---- DEFAULT
    let r = at(w - 184.0, 40.0, 150.0, 24.0);
    app.midi.win.at.insert("DEFAULT".into(), r.center());
    if tip(text_button(ui, r, "default", "DEFAULT", false, can_edit && live, (false, false)), "Use the factory mapping for this device in recordbox. Your original Rekordbox settings stay on disk.").clicked() {
        app.midi.win.ask = Some(Ask::Default);
    }

    // ---- tabs
    let tabs = shown_tabs();
    let mut tx = o.x + 8.0;
    for ti in &tabs {
        let name = TABS[*ti].1;
        let wd = (ui
            .painter()
            .layout_no_wrap(name.to_string(), jf(18.0), WHITE.c())
            .size()
            .x
            - 2.0)
            .clamp(60.0, 240.0)
            .round();
        let r = Rect::from_min_size(pos2(tx, o.y + 72.0), vec2(wd, 30.0));
        let resp = ui.interact(r, ui.id().with(("tab", *ti)), Sense::click());
        let front = app.midi.win.tab == *ti;
        if front {
            p.rect_filled(r, 0.0, TAB);
        } else {
            // LookAndFeel_V3: lighter at the bottom, darker at the top.
            let mut m = egui::Mesh::default();
            let (top, bot) = (gy(0x4D4D4D), gy(0x717171));
            m.colored_vertex(r.left_top(), top);
            m.colored_vertex(r.right_top(), top);
            m.colored_vertex(r.right_bottom(), bot);
            m.colored_vertex(r.left_bottom(), bot);
            m.add_triangle(0, 1, 2);
            m.add_triangle(0, 2, 3);
            p.add(egui::Shape::mesh(m));
        }
        let color = WHITE
            .c()
            .gamma_multiply(0.8 + 0.2 * crate::ui_feel::hover(&resp));
        let (galley, elided) = fitted_galley(ui, name, 15.0, (wd - 4.0).max(1.0), color);
        p.with_clip_rect(r).galley(
            Align2::CENTER_CENTER
                .anchor_size(r.center(), galley.size())
                .min,
            galley,
            color,
        );
        let resp = if elided {
            resp.on_hover_text(name)
        } else {
            resp
        };
        app.midi.win.at.insert(format!("tab:{name}"), r.center());
        if resp.clicked() {
            app.midi.win.tab = *ti;
            app.midi.win.edit = None;
        }
        tx += wd + 1.0;
    }
    // The tab's content: a 1 pt outline, then the table.
    let frame = at(8.0, 102.0, w - 18.0, h - 117.0 - 30.0);
    p.rect_filled(frame, 0.0, hex(0x8E989B));
    let tr = frame.shrink(1.0);
    p.rect_filled(tr, 0.0, gy(0x1B1B1E));
    let columns: f32 = app
        .midi
        .win
        .widths
        .unwrap_or(COLS.map(|c| c.1))
        .iter()
        .sum();
    if columns + 16.0 <= tr.width() {
        table(app, ui, tr, live && can_edit, reveal);
    } else {
        let mut table_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(tr)
                .id_salt("midi_wide_columns"),
        );
        table_ui.set_clip_rect(tr.intersect(ui.clip_rect()));
        egui::ScrollArea::horizontal()
            .auto_shrink([false, false])
            .show(&mut table_ui, |ui| {
                let width = columns + 16.0; // reserve the table's vertical scrollbar
                let (rect, _) = ui.allocate_exact_size(
                    vec2(width, (tr.height() - 14.0).max(1.0)),
                    Sense::hover(),
                );
                table(app, ui, rect, live && can_edit, reveal);
            });
    }

    // ---- the buttons along the bottom
    let by = h - 33.0;
    let tab = app.midi.win.tab;
    let has_sel = app.midi.win.sel.get(tab).copied().flatten().is_some();
    let en = can_edit && live;
    let r = at(16.0, by, 150.0, 24.0);
    app.midi.win.at.insert("LEARN".into(), r.center());
    if tip(text_button(ui, r, "learn", "LEARN", app.midi.win.learn, en && (has_sel || app.midi.win.learn), (false, false)), "Select a function, enable LEARN, then move a control on this device. Turn LEARN off to use the mapping.").clicked() {
        let on = !app.midi.win.learn;
        set_learn(&mut app.midi, on);
    }
    let r = at(176.0, by, 150.0, 24.0);
    app.midi.win.at.insert("ADD".into(), r.center());
    let add = tip(
        text_button(ui, r, "add", "ADD", false, en, (false, true)),
        "Add functions that can be selected for MIDI LEARN",
    );
    add_menu(app, ui, &add);
    let r = at(328.0, by, 150.0, 24.0);
    app.midi.win.at.insert("DUPLICATE".into(), r.center());
    if tip(
        text_button(
            ui,
            r,
            "dup",
            "DUPLICATE",
            false,
            en && has_sel,
            (true, true),
        ),
        "Duplicate the selected item",
    )
    .clicked()
    {
        duplicate_row(app);
    }
    let r = at(480.0, by, 150.0, 24.0);
    app.midi.win.at.insert("DELETE".into(), r.center());
    if tip(
        text_button(ui, r, "del", "DELETE", false, en && has_sel, (true, false)),
        "Delete the selected item",
    )
    .clicked()
    {
        app.midi.win.ask = Some(Ask::Delete);
    }
    let r = at(w - 336.0, by, 150.0, 24.0);
    app.midi.win.at.insert("IMPORT".into(), r.center());
    if tip(
        text_button(ui, r, "import", "IMPORT", false, en, (false, true)),
        "Replace this device’s recordbox mapping with a matching MIDI CSV.",
    )
    .clicked()
    {
        app.midi.win.ask = Some(Ask::Import);
    }
    let r = at(w - 184.0, by, 150.0, 24.0);
    app.midi.win.at.insert("EXPORT".into(), r.center());
    if tip(
        text_button(ui, r, "export", "EXPORT", false, en, (true, false)),
        "Save this device’s user mappings to a MIDI CSV.",
    )
    .clicked()
    {
        export(app);
    }
}

/// The ADD menu: the current tab's commands, grouped in submenus by category.
fn add_menu(app: &mut App, ui: &mut Ui, resp: &egui::Response) {
    let id = ui.id().with("add_pop");
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    let tab = tab_of(app.midi.win.tab);
    let reg = registry();
    let mut pick: Option<String> = None;
    let mut at = std::mem::take(&mut app.midi.win.at);
    menu_style(ui);
    let (side, room) = menu_vertical_fit(
        ui.ctx().screen_rect(),
        popup_anchor(ui, resp.rect),
        446.0,
        true,
    );
    egui::popup::popup_above_or_below_widget(
        ui,
        id,
        resp,
        side,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            resizable_menu(ui, id, vec2(240.0, 430.0), room, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let mut cats: Vec<&'static str> = vec![];
                for f in reg.of_tab(tab) {
                    if !cats.contains(&f.category) {
                        cats.push(f.category);
                    }
                }
                if cats.is_empty() {
                    ui.add_enabled(
                        false,
                        egui::Label::new(
                            egui::RichText::new("(no functions)")
                                .font(jf(15.0))
                                .color(TEXT),
                        ),
                    );
                }
                let open_id = id.with("open_cat");
                let open: Option<String> = ui.ctx().data(|d| d.get_temp(open_id));
                for c in cats {
                    if c.is_empty() {
                        for f in reg.of_tab(tab).filter(|f| f.category.is_empty()) {
                            let r = menu_item(ui, &f.display, false);
                            at.insert(format!("add:{}", f.name), r.rect.center());
                            if r.clicked() {
                                pick = Some(f.name.clone());
                            }
                        }
                    } else {
                        let r = menu_item(ui, c, true);
                        at.insert(format!("cat:{c}"), r.rect.center());
                        let is_open = open.as_deref() == Some(c);
                        if r.clicked() {
                            ui.ctx().data_mut(|d| {
                                if is_open {
                                    d.remove::<String>(open_id)
                                } else {
                                    d.insert_temp(open_id, c.to_string())
                                }
                            });
                        }
                        if is_open {
                            for f in reg.of_tab(tab).filter(|f| f.category == c) {
                                ui.horizontal(|ui| {
                                    ui.add_space(14.0);
                                    let r = menu_item(ui, &f.display, false);
                                    at.insert(format!("add:{}", f.name), r.rect.center());
                                    if r.clicked() {
                                        pick = Some(f.name.clone());
                                    }
                                });
                            }
                        }
                    }
                }
            });
        },
    );
    app.midi.win.at = at;
    if let Some(name) = pick {
        ui.memory_mut(|m| m.close_popup());
        add_row(app, &name);
    }
}

fn table(app: &mut App, ui: &mut Ui, tr: Rect, live: bool, reveal: bool) {
    let p = ui.painter().clone();
    // The header: #242428, 1 pt separators over its lower 18 pt, text #C0C0C0 at 13.
    let head = Rect::from_min_size(tr.min, vec2(tr.width(), HEAD));
    p.rect_filled(head, 0.0, gy(0x242428));
    let mut x = tr.min.x;
    let mut xs = [0.0f32; 7];
    let mut ws = app.midi.win.widths.unwrap_or(COLS.map(|c| c.1));
    for (i, (name, _)) in COLS.iter().enumerate() {
        let w = &ws[i];
        xs[i] = x;
        let hr = Rect::from_min_size(pos2(x, head.min.y), vec2(*w, HEAD));
        let resp = ui.interact(
            hr,
            ui.id().with(("head", i)),
            if live { Sense::click() } else { Sense::hover() },
        );
        let resp = if i == 2 && app.prefs.tooltips {
            resp.on_hover_text("MIDI IN shows the address, not the value. A jog usually uses one address; different values tell Recordbox which way it turned.")
        } else {
            resp
        };
        p.rect_filled(
            Rect::from_min_size(pos2(x + w - 1.0, head.max.y - 18.0), vec2(1.0, 18.0)),
            0.0,
            gy(0x404042),
        );
        p.with_clip_rect(hr).text(
            pos2(x + 4.0, head.center().y),
            Align2::LEFT_CENTER,
            *name,
            jf(13.0),
            gy(0xC0C0C0),
        );
        if let Some(&(c, asc)) = app.midi.win.sort.get(&app.midi.win.tab) {
            if c == i {
                let c0 = pos2(x + w - 12.0, head.center().y);
                let d = if asc { -1.0 } else { 1.0 };
                p.add(egui::Shape::convex_polygon(
                    vec![
                        c0 + vec2(-4.0, -2.5 * d),
                        c0 + vec2(4.0, -2.5 * d),
                        c0 + vec2(0.0, 2.5 * d),
                    ],
                    gy(0xC0C0C0),
                    Stroke::NONE,
                ));
            }
        }
        if resp.clicked() {
            sort_rows(&mut app.midi.win, i);
        }
        // Each column's right edge is a resize handle (widths 50..400, as rekordbox sets them).
        let edge = Rect::from_center_size(pos2(x + w - 0.5, head.center().y), vec2(6.0, HEAD));
        let er = ui.interact(
            edge,
            ui.id().with(("headsize", i)),
            if live { Sense::drag() } else { Sense::hover() },
        );
        if er.hovered() || er.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let mut grown = 0.0;
        if er.dragged() {
            grown = er.drag_delta().x;
        }
        x += w;
        if grown != 0.0 {
            ws[i] = (ws[i] + grown).clamp(50.0, 400.0);
            app.midi.win.widths = Some(ws);
        }
    }
    xs[6] = x;
    let tab = app.midi.win.tab;
    let n = app.midi.win.rows.get(tab).map(|r| r.len()).unwrap_or(0);
    let body = Rect::from_min_max(pos2(tr.min.x, head.max.y), tr.max);
    #[cfg(test)]
    {
        app.midi.win.at.insert("table_rows:min".into(), body.min);
        app.midi.win.at.insert("table_rows:max".into(), body.max);
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .id_salt(("midi_table", tab)),
    );
    child.set_clip_rect(body);
    {
        let s = child.style_mut();
        // show_rows computes its visible range before entering the closure.
        s.spacing.item_spacing.y = 0.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = false;
        s.visuals.extreme_bg_color = gy(0x1B1B1B);
        s.visuals.widgets.inactive.bg_fill = gy(0x878787);
        s.visuals.widgets.hovered.bg_fill = gy(0x878787);
        s.visuals.widgets.active.bg_fill = gy(0x878787);
    }
    let mut actions: Vec<(usize, RowAct)> = vec![];
    let salt = "mapping_rows";
    let mut scroll = egui::ScrollArea::vertical().id_salt(salt);
    if reveal {
        if let Some(row) = app.midi.win.sel[tab] {
            let current = egui::scroll_area::State::load(
                ui.ctx(),
                child.make_persistent_id(egui::Id::new(salt)),
            )
            .map_or(0.0, |state| state.offset.y);
            let top = row as f32 * ROW;
            let offset = current.min(top).max(top + ROW - body.height());
            scroll = scroll.vertical_scroll_offset(offset);
        }
    }
    scroll
        .auto_shrink([false, false])
        .show_rows(&mut child, ROW, n, |ui, range| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for r in range {
                let (rr, resp) = ui.allocate_exact_size(
                    vec2(body.width() - 10.0, ROW),
                    if ui.is_enabled() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                let row = app.midi.win.rows[tab][r].clone();
                if let Some(Act::Rx3(action)) = registry().by_name(&row.name).map(|f| f.act) {
                    if let Some(hint) = action.hint() {
                        resp.clone().on_hover_text(hint);
                    }
                }
                let selected = app.midi.win.sel[tab] == Some(r);
                let p = ui.painter().clone();
                p.rect_filled(
                    rr,
                    0.0,
                    if selected {
                        hex(0x352A79)
                    } else if r % 2 == 1 {
                        gy(0x131314)
                    } else {
                        gy(0x0A0A0B)
                    },
                );
                if resp.clicked() {
                    actions.push((r, RowAct::Select));
                }
                if r < 12 {
                    app.midi
                        .win
                        .at
                        .insert(format!("row:{r}"), pos2(xs[0] + 60.0, rr.center().y));
                }
                for (c, w) in ws.iter().enumerate() {
                    let cell = Rect::from_min_size(pos2(xs[c], rr.min.y), vec2(*w, ROW));
                    // The column separator: white at 20 %.
                    p.rect_filled(
                        Rect::from_min_size(pos2(cell.max.x - 1.0, cell.min.y), vec2(1.0, ROW)),
                        0.0,
                        WHITE.c().gamma_multiply(0.2),
                    );
                    let editing = app
                        .midi
                        .win
                        .edit
                        .as_ref()
                        .map(|e| e.0 == r && e.1 == c)
                        .unwrap_or(false);
                    let text = match c {
                        0 => row.display.clone(),
                        1 => {
                            if row.deck == 0 {
                                String::new()
                            } else {
                                row.deck.to_string()
                            }
                        }
                        2 => row.input.map(|v| format!("{v:04X}")).unwrap_or_default(),
                        3 => type_text(row.ty).to_string(),
                        4 => row.output.map(|v| format!("{v:04X}")).unwrap_or_default(),
                        _ => row.comment.clone(),
                    };
                    match c {
                        1 | 3 => {
                            // A list in the cell: decks 1 to 4, or the types of the row's family.
                            let per_deck = row.deck != 0;
                            let choices: Vec<String> = if c == 1 {
                                if per_deck {
                                    (1..=4).map(|d| d.to_string()).collect()
                                } else {
                                    vec![]
                                }
                            } else {
                                type_choices(row.ty)
                                    .iter()
                                    .map(|t| type_text(*t).to_string())
                                    .collect()
                            };
                            let en = live && !choices.is_empty();
                            let cresp = combo_box(
                                ui,
                                cell.shrink2(vec2(1.0, 1.0)),
                                ("cell", r, c),
                                &text,
                                false,
                                en,
                                false,
                            );
                            if cresp.clicked() {
                                actions.push((r, RowAct::Select));
                            }
                            let mut none = HashMap::new();
                            if let Some(i) = menu_popup(
                                ui,
                                &cresp,
                                ui.id().with(("cellpop", r, c)),
                                *w - 2.0,
                                &choices,
                                &mut none,
                            ) {
                                actions.push((
                                    r,
                                    if c == 1 {
                                        RowAct::Deck(i as u8 + 1)
                                    } else {
                                        RowAct::Type(type_choices(row.ty)[i])
                                    },
                                ));
                            }
                        }
                        2 | 4 | 5 if editing => {
                            let mut t = app
                                .midi
                                .win
                                .edit
                                .as_ref()
                                .map(|e| e.2.clone())
                                .unwrap_or_default();
                            let te = egui::TextEdit::singleline(&mut t)
                                .font(jf(18.0))
                                .text_color(WHITE.c())
                                .frame(false)
                                .margin(egui::Margin::symmetric(2, 0))
                                .char_limit(if c == 5 { 120 } else { 4 });
                            let er = ui.put(cell.shrink2(vec2(1.0, 0.0)), te);
                            if !er.has_focus() && !er.lost_focus() {
                                er.request_focus();
                            }
                            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            if esc {
                                actions.push((r, RowAct::EndEdit(None)));
                            } else if er.lost_focus() || enter {
                                actions.push((r, RowAct::EndEdit(Some((c, t.clone())))));
                            } else if let Some(e) = app.midi.win.edit.as_mut() {
                                e.2 = t;
                            }
                        }
                        _ => {
                            p.with_clip_rect(cell.shrink2(vec2(1.0, 0.0))).text(
                                pos2(cell.min.x + 2.0, cell.center().y),
                                Align2::LEFT_CENTER,
                                &text,
                                jf(18.0),
                                WHITE.c(),
                            );
                            if matches!(c, 2 | 4 | 5) && live {
                                let cr = ui.interact(
                                    cell,
                                    ui.id().with(("cellhit", r, c)),
                                    Sense::click(),
                                );
                                if cr.clicked() {
                                    actions.push((r, RowAct::Select));
                                    if selected {
                                        actions.push((r, RowAct::Edit(c, text.clone())));
                                    }
                                }
                                if cr.double_clicked() {
                                    actions.push((r, RowAct::Edit(c, text.clone())));
                                }
                            }
                        }
                    }
                }
            }
        });
    for (r, a) in actions {
        match a {
            RowAct::Select => {
                if app.midi.win.sel[tab] != Some(r) {
                    app.midi.win.edit = None;
                }
                app.midi.win.sel[tab] = Some(r);
            }
            RowAct::Deck(d) => {
                if app.midi.win.rows[tab][r].deck == d {
                    continue;
                }
                app.midi.win.rows[tab][r].deck = d;
                commit_row(app, r);
            }
            RowAct::Type(t) => {
                if app.midi.win.rows[tab][r].ty == t {
                    continue;
                }
                app.midi.win.rows[tab][r].set_type(t);
                commit_row(app, r);
            }
            RowAct::Edit(c, text) => app.midi.win.edit = Some((r, c, text)),
            RowAct::EndEdit(done) => {
                app.midi.win.edit = None;
                if let Some((c, text)) = done {
                    end_edit(app, r, c, &text);
                }
            }
        }
    }
}

enum RowAct {
    Select,
    Deck(u8),
    Type(u8),
    Edit(usize, String),
    EndEdit(Option<(usize, String)>),
}

/// A typed cell is committed: MIDI IN / MIDI OUT as four hex digits (through the same rules
/// as LEARN), or the comment.
fn end_edit(app: &mut App, r: usize, c: usize, text: &str) {
    let tab = app.midi.win.tab;
    if c == 5 {
        // (A comma would end the field in the file.)
        let comment = text.replace(',', " ");
        if app.midi.win.rows[tab][r].comment == comment {
            return;
        }
        app.midi.win.rows[tab][r].comment = comment;
        commit_row(app, r);
        return;
    }
    let t = text.trim();
    let code = if t.is_empty() {
        Some(None)
    } else {
        u16::from_str_radix(t, 16)
            .ok()
            .filter(|v| *v >= 0x8000)
            .map(Some)
    };
    let Some(code) = code else { return };
    app.midi.win.clash = (None, None);
    let ok = if c == 2 {
        commit_in(app, r, code)
    } else {
        commit_out(app, r, code)
    };
    if ok {
        save(app);
    }
    show_clash(app);
}

/// The alerts and questions of the window.
fn dialogs(app: &mut App, ctx: &egui::Context) {
    use crate::ui_kit as kit;
    let center = Align2::CENTER_CENTER;
    if let Some((title, msg)) = app.midi.win.alert.clone() {
        let mut done = false;
        // egui opens a resizable window 340 pt wide; open it as wide as its message.
        kit::dialog(
            ctx,
            if title.is_empty() {
                "recordbox".to_string()
            } else {
                title
            },
        )
        .order(egui::Order::Tooltip)
        .resizable(true)
        .scroll([true, true])
        .default_width(380.0)
        .anchor(center, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            kit::apply_style(ui);
            ui.set_width(ui.available_width());
            kit::message(ui, &msg);
            let b = kit::dialog_buttons(ui, &["OK"]);
            app.midi.win.at.insert(
                "alert:OK".into(),
                pos2(ui.min_rect().center().x, ui.min_rect().max.y - 12.0),
            );
            done = b.is_some();
        });
        if done {
            app.midi.win.alert = None;
        }
        return;
    }
    let Some(ask) = app.midi.win.ask.clone() else {
        return;
    };
    let (title, msg, buttons): (&str, &str, &[&str]) = match ask {
        Ask::Delete => ("DELETE", "Are you sure you really want to delete the selected MIDI setting item?", &["OK", "Cancel"]),
        Ask::Default => ("Reset MIDI setting back to default", "The MIDI setting will be reset back to default.\nDo you want to export (save) the file you are currently editing?", &["Yes", "No", "Cancel"]),
        Ask::Import => ("MIDI setting file Import", "The MIDI setting file will be imported.\nDo you want to save the file you are currently editing?", &["Yes", "No", "Cancel"]),
    };
    let mut answer = None;
    kit::dialog(ctx, title)
        .order(egui::Order::Tooltip)
        .resizable(true)
        .scroll([true, true])
        .default_width(420.0)
        .anchor(center, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            kit::apply_style(ui);
            ui.set_width(ui.available_width());
            kit::message(ui, msg);
            answer = kit::dialog_buttons(ui, buttons);
            // (Where the buttons are, for the scripted check: 96 pt wide, 8 pt apart, centred.)
            let n = buttons.len() as f32;
            let x0 = ui.min_rect().center().x - (n * 96.0 + (n - 1.0) * 8.0) / 2.0;
            for (i, b) in buttons.iter().enumerate() {
                app.midi.win.at.insert(
                    format!("ask:{b}"),
                    pos2(x0 + 48.0 + i as f32 * 104.0, ui.min_rect().max.y - 12.0),
                );
            }
        });
    let Some(a) = answer else { return };
    app.midi.win.ask = None;
    match (ask, a) {
        (Ask::Delete, 0) => delete_row(app),
        (Ask::Default, 0) | (Ask::Default, 1) => {
            // Yes: export first (and stop if that was given up or failed); No: go on.
            if a == 1 || export(app) == Some(true) {
                reset_default(app);
            }
        }
        (Ask::Import, 0) | (Ask::Import, 1) => {
            if a == 1 || export_for_import(app) {
                import(app);
            }
        }
        _ => {}
    }
}

/// "Save the file you are currently editing" before an import. (The scripted check names
/// one file for both panels, so the save is passed over there.)
fn export_for_import(app: &mut App) -> bool {
    if std::env::var("PREPDECK_MIDI_FILE").is_ok() {
        return true;
    }
    export(app) == Some(true)
}

// ---------------------------------------------------------------------- preferences

/// Whether Preferences > Controller > Mixer shows the controller rows: with a controller
/// connected (rekordbox shows TakeOver with a DDJ-REV5 or DDJ-REV7; in recordbox the pick-up
/// works for any controller whose EQ knobs are mapped).
pub fn prefs_rows_shown(app: &App) -> bool {
    app.midi.connected()
        || std::env::var("PREPDECK_SHOT_MIDI")
            .map(|v| v.contains("prefs"))
            .unwrap_or(false)
}

/// The rows of Preferences that belong to controllers: rekordbox's TakeOver card (Controller
/// > Mixer), and of its Deck tab the Needle Lock card and the JOG card's rotation speed.
pub fn prefs_rows(app: &mut App, ui: &mut Ui) {
    use crate::ui_kit::{card, radio, sub, toggle_raw};
    let mut changed = false;
    card(ui, "MIDI controllers", |ui| {
        if ui.button("Controller setup…").clicked() {
            open_setup(&mut app.midi);
        }
    });
    if !prefs_rows_shown(app) {
        return;
    }
    card(ui, "TakeOver", |ui| {
        sub(ui, "Takeover when switching to EQ/STEM ISO");
        crate::ui_kit::combo_row(ui, 22.0, |ui| {
            ui.add_space(36.0);
            changed |= toggle_raw(ui, &mut app.prefs.midi.takeover_eq_iso, "Enable");
        });
    });
    card(ui, "Needle Lock", |ui| {
        if radio(ui, app.prefs.midi.needle_lock, "Lock") {
            app.prefs.midi.needle_lock = true;
            changed = true;
        }
        if radio(ui, !app.prefs.midi.needle_lock, "Unlock") {
            app.prefs.midi.needle_lock = false;
            changed = true;
        }
    });
    card(ui, "JOG", |ui| {
        sub(ui, "JOG Rotation Speed");
        if radio(ui, !app.prefs.midi.jog_45rpm, "33rpm") {
            app.prefs.midi.jog_45rpm = false;
            changed = true;
        }
        if radio(ui, app.prefs.midi.jog_45rpm, "45rpm") {
            app.prefs.midi.jog_45rpm = true;
            changed = true;
        }
    });
    if changed {
        app.save_prefs();
    }
}

// ---------------------------------------------------------------------- scripted check

/// A controller made inside the app for the scripted check and the screenshots: a CoreMIDI
/// source that sends what the script asks and a destination that collects its LEDs.
struct TestCtl {
    out: midir::MidiOutputConnection,
    _inp: midir::MidiInputConnection<()>,
    leds: std::sync::Arc<parking_lot::Mutex<Vec<[u8; 3]>>>,
}

pub const TEST_NAME: &str = "rbxtest-midi4 controller";

static TEST: parking_lot::Mutex<Option<TestCtl>> = parking_lot::Mutex::new(None);

#[cfg(not(unix))]
fn test_ctl_start() -> bool {
    false
}

#[cfg(unix)]
fn test_ctl_start() -> bool {
    use midir::ext::{VirtualInput, VirtualOutput};
    let mut g = TEST.lock();
    if g.is_some() {
        return true;
    }
    let Some(out) = midir::MidiOutput::new("recordbox-test")
        .ok()
        .and_then(|o| o.create_virtual(TEST_NAME).ok())
    else {
        return false;
    };
    let leds = std::sync::Arc::new(parking_lot::Mutex::new(vec![]));
    let l2 = leds.clone();
    let Some(inp) = midir::MidiInput::new("recordbox-test").ok().and_then(|i| {
        i.create_virtual(
            TEST_NAME,
            move |_, m, _| {
                if m.len() == 3 {
                    l2.lock().push([m[0], m[1], m[2]]);
                }
            },
            (),
        )
        .ok()
    }) else {
        return false;
    };
    *g = Some(TestCtl {
        out,
        _inp: inp,
        leds,
    });
    true
}

fn test_send(msg: [u8; 3]) {
    if let Some(t) = TEST.lock().as_mut() {
        let _ = t.out.send(&msg);
    }
}

fn test_leds() -> Vec<[u8; 3]> {
    TEST.lock()
        .as_ref()
        .map(|t| std::mem::take(&mut *t.leds.lock()))
        .unwrap_or_default()
}

fn hexs(c: Option<u16>) -> String {
    c.map(|c| format!("{c:04X}"))
        .unwrap_or_else(|| "----".into())
}

impl App {
    fn midi_state_line(&self) -> String {
        let w = &self.midi.win;
        let rows: Vec<String> = w
            .rows
            .get(w.tab)
            .map(|v| {
                v.iter()
                    .map(|r| {
                        format!(
                            "{}[d{} in {} out {} {}]",
                            r.display,
                            r.deck,
                            hexs(r.input),
                            hexs(r.output),
                            type_text(r.ty)
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        format!(
            "open {} device {:?} tab {} learn {} sel {:?} rows {} {:?} alert {:?} ask {:?}",
            w.open,
            w.device,
            TABS[w.tab.min(9)].1,
            w.learn,
            w.sel.get(w.tab).copied().flatten(),
            rows.len(),
            rows,
            w.alert.as_ref().map(|a| a.1.replace('\n', " | ")),
            w.ask
        )
    }

    /// PREPDECK_SHOT_MIDI=window|learn|add|alert|empty|template (with --screenshot,
    /// PREPDECK_SHOT_VIEW=performance): the MIDI setting window in that state, with a test
    /// controller. PREPDECK_SHOT_PLAYER=miditest (with PREPDECK_BENCH=<frames> to keep the
    /// window up): the scripted pointer run, which prints what each step did.
    pub fn shot_midi_events(&mut self, frame: u32, raw: &mut egui::RawInput) {
        // `PREPDECK_SHOT_PLAYER=midiprobe PREPDECK_MIDI_PROBE=<port>`: the read-only
        // hardware probe (midi.rs `probe`), started once (PREPDECK_MIDI_PROBE_SECS, default 8).
        if frame == 150
            && std::env::var("PREPDECK_SHOT_PLAYER")
                .map(|v| v.split(',').any(|x| x.trim() == "midiprobe"))
                .unwrap_or(false)
        {
            if let Ok(port) = std::env::var("PREPDECK_MIDI_PROBE") {
                let secs: f64 = std::env::var("PREPDECK_MIDI_PROBE_SECS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(8.0);
                std::thread::spawn(move || crate::midi::probe(&port, secs));
            }
        }
        let shot = std::env::var("PREPDECK_SHOT_MIDI").unwrap_or_default();
        let test = std::env::var("PREPDECK_SHOT_PLAYER")
            .map(|v| v.split(',').any(|x| x.trim() == "miditest"))
            .unwrap_or(false);
        if shot.is_empty() && !test {
            return;
        }
        if frame == 2 && shot != "template" && !test_ctl_start() {
            eprintln!("miditest: virtual MIDI ports are unavailable");
        }
        let Some(name) = self
            .midi
            .devices
            .iter()
            .find(|name| crate::midi::is_test_input(name, TEST_NAME))
            .cloned()
        else {
            return;
        };
        let click = |raw: &mut egui::RawInput, p: Pos2, down: bool| {
            raw.events.push(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed: down,
                modifiers: Default::default(),
            })
        };
        if !shot.is_empty() {
            if !self.midi.win.open && frame > 10 && shot != "prefs" {
                self.midi.win.open = true;
                if shot != "empty" {
                    // ALSA includes the client and port address in the actual device name.
                    let demo = format!("@file,1,{name}\r\nPlayPause,PlayPause,Button,,900B,910B,,,,900B,910B,,,Fast;Blink=1000;Priority=50;,\r\nCue,Cue,Button,,900C,910C,,,,900C,910C,,,Fast;Blink=500;Priority=50;,\r\nSync,Sync,Button,,9058,9158,,,,9058,9158,,,Blink=600;,\r\nTempoSlider,TempoSlider,KnobSliderHiRes,,B000,B100,,,,,,,,Fast;,pitch fader\r\nLoopIn,LoopIn,Button,,9010,9110,,,,9010,9110,,,Fast;,\r\nLoopOut,LoopOut,Button,,9011,9111,,,,9011,9111,,,Fast;,\r\nNeedleSearch,NeedleSearch,Value,,B003,,,,,,,,,Max=16383;,\r\nTempoUp,TempoUp,Indicator,,,,,,,9034,9134,,,,\r\n");
                    if let Some(hub) = self.midi.hub.as_ref() {
                        if let (Some(dev), Ok(map)) = (
                            hub.device(&name),
                            crate::midi_map::MidiMap::load(&name, None, Some(demo.as_bytes())),
                        ) {
                            hub.edit_mapping(&dev, |current| *current = map);
                        }
                    }
                    select_device(&mut self.midi, &name);
                    if self.midi.win.rows[0].len() > 1 {
                        self.midi.win.sel[0] = Some(1);
                    }
                }
                if shot == "learn" {
                    set_learn(&mut self.midi, true);
                }
                if shot == "alert" {
                    self.midi.win.alert = Some((String::new(), "This MIDI code is already assigned.\n\nDECK: \nPlayPause\n\nMIDI IN: 900B\nMIDI OUT: 900B".into()));
                }
            }
            if shot == "template" {
                if let Some(p) = self.midi.win.at.get("controller_template").copied() {
                    match frame {
                        90 => raw.events.push(egui::Event::PointerMoved(p)),
                        91 => click(raw, p, true),
                        92 => click(raw, p, false),
                        93 => raw.events.push(egui::Event::PointerGone),
                        _ => {}
                    }
                }
            }
            if shot == "add" {
                if let Some(p) = self.midi.win.at.get("ADD").copied() {
                    match frame {
                        100 => raw.events.push(egui::Event::PointerMoved(p)),
                        101 => click(raw, p, true),
                        102 => click(raw, p, false),
                        _ => {}
                    }
                }
                if let Some(p) = self.midi.win.at.get("cat:Loop").copied() {
                    match frame {
                        106 => raw.events.push(egui::Event::PointerMoved(p)),
                        107 => click(raw, p, true),
                        108 => click(raw, p, false),
                        _ => {}
                    }
                }
            }
            return;
        }
        // ---- the scripted run: a step every 8 frames from frame 150 (the test controller
        // is found by the port scan within a second or two of the start).
        const START: u32 = 150;
        if frame < START {
            return;
        }
        let step = ((frame - START) / 8) as usize;
        let phase = (frame - START) % 8;
        let file = std::env::var("PREPDECK_MIDI_FILE").unwrap_or_default();
        let menu_item = format!("item:{name}");
        enum S<'a> {
            Click(&'a str),
            Send([u8; 3]),
            Note(&'static str),
        }
        let steps: Vec<(&str, S)> = vec![
            ("the MIDI button opens the window", S::Click("MIDI")),
            ("the device list opens", S::Click("device")),
            ("the test controller is picked", S::Click(&menu_item)),
            ("ADD opens its menu", S::Click("ADD")),
            ("PlayPause is added", S::Click("add:PlayPause")),
            ("LEARN is armed", S::Click("LEARN")),
            (
                "the controller sends note 0B: learned as MIDI IN and MIDI OUT",
                S::Send([0x90, 0x0B, 0x7F]),
            ),
            ("its release is passed over", S::Send([0x90, 0x0B, 0x00])),
            ("ADD again", S::Click("ADD")),
            ("Cue is added (and selected)", S::Click("add:Cue")),
            (
                "the same note for Cue: refused",
                S::Send([0x90, 0x0B, 0x7F]),
            ),
            ("the alert is closed", S::Click("alert:OK")),
            ("note 0C for Cue: learned", S::Send([0x90, 0x0C, 0x7F])),
            ("release", S::Send([0x90, 0x0C, 0x00])),
            ("LEARN is switched off", S::Click("LEARN")),
            (
                "the controller's PLAY now plays deck 1",
                S::Send([0x90, 0x0B, 0x7F]),
            ),
            ("release", S::Send([0x90, 0x0B, 0x00])),
            ("the lights that came back", S::Note("leds")),
            ("PLAY again pauses", S::Send([0x90, 0x0B, 0x7F])),
            ("release", S::Send([0x90, 0x0B, 0x00])),
            ("EXPORT writes the file", S::Click("EXPORT")),
            ("the exported file", S::Note("file")),
            ("the first row is selected", S::Click("row:0")),
            ("DELETE asks", S::Click("DELETE")),
            ("OK: the row goes", S::Click("ask:OK")),
            ("DUPLICATE needs a selected row", S::Click("row:0")),
            ("DUPLICATE copies it without codes", S::Click("DUPLICATE")),
            ("IMPORT asks", S::Click("IMPORT")),
            ("No: the exported file is read back", S::Click("ask:No")),
            ("the MIXER tab", S::Click("tab:MIXER")),
            ("back to DECK", S::Click("tab:DECK")),
            ("DEFAULT asks", S::Click("DEFAULT")),
            ("Cancel: nothing changes", S::Click("ask:Cancel")),
            ("the window closes", S::Click("close")),
        ];
        let Some((name, s)) = steps.get(step) else {
            if step == steps.len() && phase == 0 {
                eprintln!(
                    "miditest: done; {} mapped messages handled, {} codes learned",
                    self.midi.handled, self.midi.win.learned
                );
            }
            return;
        };
        match s {
            S::Click(what) => {
                let Some(p) = self.midi.win.at.get(*what).copied() else {
                    if phase == 6 {
                        eprintln!("miditest: {name}: NOT FOUND on screen: {what}");
                    }
                    return;
                };
                match phase {
                    0 => raw.events.push(egui::Event::PointerMoved(p)),
                    1 => click(raw, p, true),
                    2 => click(raw, p, false),
                    6 => eprintln!("miditest: {name} -> {}", self.midi_state_line()),
                    _ => {}
                }
            }
            S::Send(m) => {
                if phase == 0 {
                    test_send(*m);
                }
                if phase == 6 {
                    let playing = self.player.decks[0].lock().playing;
                    eprintln!(
                        "miditest: {name} [{:02X} {:02X} {:02X}] -> deck 1 playing {playing}; {}",
                        m[0],
                        m[1],
                        m[2],
                        self.midi_state_line()
                    );
                }
            }
            S::Note(kind) => {
                if phase == 6 {
                    if *kind == "leds" {
                        let l: Vec<String> = test_leds()
                            .iter()
                            .map(|m| format!("{:02X}{:02X}={}", m[0], m[1], m[2]))
                            .collect();
                        eprintln!("miditest: {name}: {}", l.join(" "));
                    } else {
                        let text =
                            std::fs::read_to_string(&file).unwrap_or_else(|e| format!("<{e}>"));
                        eprintln!("miditest: {name} {file}: {:?}", text);
                    }
                }
            }
        }
        let _ = NO_FUNCTION;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_csv::{Entry, Kind, Opts};

    #[test]
    fn midi_arrows_move_selection_and_escape_dismisses_only_one_layer() {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Escape, Home};
        let ctx = egui::Context::default();
        let mut midi = MidiState::default();
        let map = crate::midi_map::MidiMap::load("Test", None, Some(b"@file,1,Test\r\nPlayPause,PlayPause,Button,,900B,,,,,,,,,,\r\nCue,Cue,Button,,900C,,,,,,,,,,\r\n")).unwrap();
        midi.win.open = true;
        midi.win.rows = rows_of(&map);
        midi.win.sel = vec![None; TABS.len()];
        let press = |midi: &mut MidiState, key| {
            let mut input = egui::RawInput::default();
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Default::default(),
                });
            }
            let mut moved = false;
            let _ = ctx.run(input, |ctx| {
                moved |= keyboard(midi, ctx);
                assert!(ctx.input(|i| i.key_released(key)));
            });
            moved
        };
        assert!(press(&mut midi, ArrowDown));
        assert_eq!(midi.win.sel[0], Some(0));
        assert!(press(&mut midi, End));
        assert!(press(&mut midi, ArrowDown));
        assert_eq!(midi.win.sel[0], Some(1));
        assert!(press(&mut midi, ArrowRight));
        assert!(press(&mut midi, ArrowUp));
        assert_eq!(midi.win.sel[1], None);
        assert!(press(&mut midi, ArrowLeft));
        assert_eq!(midi.win.sel[0], Some(1));
        midi.win.tab = tab_index(Tab::Other).unwrap();
        assert!(press(&mut midi, ArrowRight));
        assert_eq!(tab_of(midi.win.tab), Tab::Lighting);
        midi.win.tab = 0;
        ctx.memory_mut(|m| m.open_popup(egui::Id::new("device_menu")));
        assert!(!press(&mut midi, Home));
        assert!(!press(&mut midi, Escape));
        assert!(midi.win.open);
        ctx.memory_mut(|m| m.close_popup());
        midi.win.edit = Some((1, 5, "comment".into()));
        assert!(!press(&mut midi, ArrowUp));
        assert!(!press(&mut midi, Escape));
        assert!(midi.win.edit.is_none());
        assert_eq!(midi.win.sel[0], Some(1));
        midi.win.setup.open = true;
        assert!(!press(&mut midi, Home));
        assert!(!press(&mut midi, Escape));
        assert!(!midi.win.setup.open && midi.win.open);
        midi.win.ask = Some(Ask::Delete);
        midi.win.alert = Some(("Conflict".into(), String::new()));
        assert!(!press(&mut midi, Escape));
        assert!(midi.win.alert.is_none() && midi.win.ask.is_some());
        assert!(!press(&mut midi, Escape));
        assert!(midi.win.ask.is_none() && midi.win.open);
        midi.win.learn = true;
        assert!(press(&mut midi, Home));
        assert_eq!(midi.win.learn_target(), Some((0, 0)));
        assert!(!press(&mut midi, Escape));
        assert!(!midi.win.learn && midi.win.open);
        assert!(!press(&mut midi, Escape));
        assert!(!midi.win.open);
    }

    #[test]
    fn midi_title_button_and_double_click_preserve_normal_bounds() {
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0));
        let small = Rect::from_min_size(pos2(6.0, 6.0), vec2(360.0, 280.0));
        let mut w = Win {
            pos: Some(pos2(136.0, 180.0)),
            size: Some(vec2(720.0, 440.0)),
            ..Default::default()
        };
        let normal = window_rect(&w, bounds);
        let click = |w: &mut Win, target: &str, count: usize, modal| {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx);
            let draw = |w: &mut Win, input| {
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = window_rect(w, bounds);
                        let title = Rect::from_min_size(rect.min, vec2(rect.width(), TITLE_H));
                        title_controls(ui, w, title, modal);
                    });
                });
            };
            draw(w, egui::RawInput::default());
            let pos = w.at[target];
            for _ in 0..count {
                for pressed in [true, false] {
                    let mut input = egui::RawInput::default();
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                    draw(w, input);
                }
            }
        };
        click(&mut w, "maximize", 1, true);
        assert_eq!(window_rect(&w, bounds), normal);
        click(&mut w, "maximize", 1, false);
        assert_eq!(window_rect(&w, bounds), bounds);
        assert_eq!(window_rect(&w, small), small);
        click(&mut w, "title", 2, false);
        assert_eq!(window_rect(&w, bounds), normal);
        click(&mut w, "title", 2, false);
        assert!(w.maximized);
        click(&mut w, "maximize", 1, false);
        assert_eq!(window_rect(&w, bounds), normal);
    }

    #[cfg(feature = "x1-usb")]
    #[test]
    fn x1_shift_presets_and_single_buttons_work_offline() {
        use crate::midi::X1Browse::*;
        use crate::midi::X1Button::*;
        let ctx = egui::Context::default();
        let mut prefs = crate::midi::MidiPrefs::default();
        let mut click = |text: &str, index: usize| {
            let mut pos = egui::Pos2::ZERO;
            let mut changed = false;
            for press in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput::default();
                if let Some(pressed) = press {
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
                let frame = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_max_width(330.0);
                        changed |= setup::x1_assignments(ui, &mut prefs);
                    });
                });
                if press.is_none() {
                    pos = frame
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Text(t) if t.galley.text() == text => {
                                Some(t.visual_bounding_rect().center())
                            }
                            _ => None,
                        })
                        .nth(index)
                        .expect("X1 layout button");
                }
            }
            (prefs.x1_shift, prefs.x1_browse, changed)
        };
        let stems = [Vocal, Inst, Drums, Bass];
        let custom = [stems, [Off, Inst, Drums, Bass]];
        assert_eq!(
            click("Selected deck (default)", 0),
            ([[Fx; 4]; 2], Selected, false)
        );
        assert_eq!(
            click("Vocal · Inst · Drums · Bass", 0),
            ([stems; 2], Selected, true)
        );
        assert_eq!(click("Off", 4), (custom, Selected, true));
        assert_eq!(click("A/B by side", 0), (custom, Side, true));
        assert_eq!(
            click("Selected deck volume", 0),
            (custom, ShiftSelected, true)
        );
        assert_eq!(click("Beat FX", 0), (custom, Beat, true));
        assert_eq!(click("A/B volume", 0), (custom, ShiftSide, true));
        assert_eq!(
            click("Screen order", 0),
            ([[Vocal, Inst, Bass, Drums]; 2], ShiftSide, true)
        );
        assert_eq!(click("Reset to FX", 0), ([[Fx; 4]; 2], ShiftSide, true));
        assert_eq!(click("Reset to FX", 0), ([[Fx; 4]; 2], ShiftSide, false));
        assert_eq!(
            click("Selected deck (default)", 0),
            ([[Fx; 4]; 2], Selected, true)
        );
        assert!(!prefs.x1_usb);
    }

    fn e(name: &str, code: u16, ro: bool) -> Entry {
        Entry {
            name: name.into(),
            function: name.into(),
            kind: Kind::Button,
            deck: 1,
            code,
            opts: Opts {
                ro,
                ..Default::default()
            },
            comment: String::new(),
            user: false,
        }
    }

    #[test]
    fn midi_panel_resizes_and_keeps_the_title_and_grip_on_screen() {
        let normal = Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0));
        let origin = pos2(100.0, 128.0);
        let first = midi_panel_rect(normal, origin, vec2(1000.0, 616.0));
        let wider = midi_panel_rect(normal, origin, vec2(1240.0, 690.0));
        assert!(wider.width() > first.width() && wider.height() > first.height());
        assert!(normal.contains_rect(wider));
        let small = Rect::from_min_size(pos2(3.0, 7.0), vec2(360.0, 280.0));
        let fitted = midi_panel_rect(small, origin, vec2(1000.0, 616.0));
        assert_eq!(small, fitted);
        let lower_right = midi_panel_rect(normal, pos2(1400.0, 850.0), vec2(500.0, 260.0));
        assert!(normal.contains_rect(lower_right));
        assert_eq!(lower_right.max, normal.max);
    }

    #[test]
    fn long_popup_uses_the_side_with_room_and_keeps_last_rows_scrollable() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 280.0));
        let near_bottom = Rect::from_min_size(pos2(20.0, 240.0), vec2(100.0, 24.0));
        let (side, room) = menu_vertical_fit(screen, near_bottom, 300.0, false);
        assert!(matches!(side, egui::AboveOrBelow::Above));
        assert_eq!(room, 240.0);

        let ctx = egui::Context::default();
        let mut last = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    last = Some(resizable_menu(
                        ui,
                        egui::Id::new("menu_limit"),
                        vec2(220.0, 430.0),
                        140.0,
                        |ui| {
                            let clip = ui.clip_rect();
                            let rows = (0..60)
                                .map(|_| ui.allocate_space(vec2(190.0, 22.0)).1)
                                .collect::<Vec<_>>();
                            (clip, rows[59])
                        },
                    ));
                });
            },
        );
        let (clip, bottom_row) = last.unwrap();
        assert!(clip.width() > 0.0 && clip.height() < 150.0);
        assert!(bottom_row.bottom() > clip.bottom());
        assert!(screen.contains_rect(clip));
    }

    #[test]
    fn mapping_review_pairs_each_output_once_and_prefers_the_matching_wire() {
        let data = b"@file,1,Test\nPlayPause,,Button,,900B,,,,,9010,,,,,\nPlayPause,,Button,,900C,,,,,900B,,,,,\nCue,,Button,,900D,,,,,,,,,,\n";
        let map = crate::midi_map::MidiMap::load("Test", Some(data), None).unwrap();
        let rows = rows_of(&map);
        let pair = |wire| {
            rows.iter()
                .flatten()
                .find(|r| r.input == Some(wire))
                .and_then(|r| r.output)
        };
        assert_eq!(pair(0x900b), Some(0x900b));
        assert_eq!(pair(0x900c), Some(0x9010));
        assert_eq!(pair(0x900d), None);
    }

    #[test]
    fn sorting_keeps_the_selected_duplicate_and_cell_editor_on_their_original_row() {
        let mut midi = MidiState::default();
        let map = crate::midi_map::MidiMap::load("Test", None, Some(b"@file,1,Test\r\nPlayPause,PlayPause,Button,,900B,,,,,,,,,,\r\nCue,Cue,Button,,900C,,,,,,,,,,\r\n")).unwrap();
        let w = &mut midi.win;
        w.rows = rows_of(&map);
        w.sel = vec![None; TABS.len()];
        // Two otherwise identical unassigned copies must still be distinct targets.
        let mut copy = w.rows[0][0].clone();
        copy.input = None;
        w.rows[0].extend([copy.clone(), copy]);
        w.open = true;
        w.learn = true;
        w.sel[0] = Some(3);
        w.edit = Some((3, 5, "unfinished comment".into()));
        assert_eq!(w.learn_target(), None);
        sort_rows(w, 0);
        let selected = w.sel[0].unwrap();
        assert_eq!(w.rows[0][selected].name, "PlayPause");
        assert_eq!(w.edit, Some((selected, 5, "unfinished comment".into())));
        assert_eq!(w.rows[0][selected - 1], w.rows[0][selected]);
        sort_rows(w, 0);
        let selected = w.sel[0].unwrap();
        assert_eq!(
            w.edit.take(),
            Some((selected, 5, "unfinished comment".into()))
        );
        assert_eq!(w.learn_target(), Some((0, selected)));
        let other_tab = 1;
        w.tab = other_tab;
        sort_rows(w, 2);
        assert_eq!(w.sort.get(&other_tab), Some(&(2, true)));
        assert_eq!(w.sort.get(&0), Some(&(0, false)));
        w.tab = 0;
        w.ask = Some(Ask::Delete);
        assert_eq!(w.learn_target(), None);
        w.alert = Some((String::new(), "old device".into()));
        w.edit = Some((selected, 5, "old text".into()));
        select_device(&mut midi, "new controller");
        assert!(midi.win.ask.is_none() && midi.win.alert.is_none() && midi.win.edit.is_none());
        assert!(midi.win.sel.iter().all(Option::is_none) && !midi.win.learn);
    }

    #[test]
    fn refusal_texts_follow_rekordbox() {
        // Another command of the window has the code: its tab and name are shown.
        assert_eq!(
            clash_alert(&Some(e("PlayPause", 0x900B, false)), &None).unwrap(),
            "This MIDI code is already assigned.\n\nDECK: \nPlayPause\n\nMIDI IN: 900B"
        );
        assert_eq!(
            clash_alert(&None, &Some(e("TrackNext", 0x9010, false))).unwrap(),
            "This MIDI code is already assigned.\n\nDECK: \nTrackSearch Next\n\nMIDI OUT: 9010"
        );
        // The same command on both sides: once, with both codes.
        assert_eq!(
            clash_alert(
                &Some(e("Cue", 0x900C, false)),
                &Some(e("Cue", 0x900C, false))
            )
            .unwrap(),
            "This MIDI code is already assigned.\n\nDECK: \nCue\n\nMIDI IN: 900C\nMIDI OUT: 900C"
        );
        // Two different ones: each with its code.
        assert_eq!(clash_alert(&Some(e("Cue", 0x900C, false)), &Some(e("Gain", 0xB004, false))).unwrap(), "This MIDI code is already assigned.\n\nDECK: \nCue\n\nMIDI IN: 900C\n\nMIXER: \nGain\n\nMIDI OUT: B004");
        // A read-only entry, or a function the window does not offer: it cannot be changed.
        assert_eq!(
            clash_alert(&Some(e("JogTouch", 0x9036, true)), &None).unwrap(),
            "You cannot change the assignment for this MIDI code.\n\nMIDI IN: 9036"
        );
        assert_eq!(
            clash_alert(&Some(e("LoadedIndicator", 0x9060, false)), &None).unwrap(),
            "You cannot change the assignment for this MIDI code.\n\nMIDI IN: 9060"
        );
        assert_eq!(clash_alert(&None, &None), None);
    }

    #[test]
    fn editing_a_native_pad_keeps_its_input_and_led_families_across_reload() {
        use crate::midi_csv::{PadType, Row};
        use crate::midi_map::MidiMap;
        let input = Kind::Pad(PadType::Rz);
        let led = Kind::Pad(PadType::Sx);
        let none = [None; 5];
        let code = [None, Some(0x9703), None, None, None];
        let name = "PAD1_HotCue";
        let rows = [
            "@file,1,Test controller".into(),
            Row::new(name, name, input, code, none, Opts::default(), "").line(),
            Row::new(name, name, led, none, code, Opts::default(), "").line(),
        ]
        .join("\r\n");
        let mut map = MidiMap::load("Test controller", Some(rows.as_bytes()), None).unwrap();
        let mut row = rows_of(&map).into_iter().flatten().next().unwrap();
        assert_eq!(row.ty, T_PAD);
        assert_eq!((row.input, row.output), (Some(0x9703), Some(0x9703)));
        row.comment = "My hot cue".into();
        map.rewrite(&row.entry(row.input_kind), row.input, None);
        map.rewrite(&row.entry(row.output_kind), None, row.output);
        map.change_input(&row.entry(row.input_kind), row.input, Some(0x9704), &|_| {
            true
        })
        .unwrap();
        let saved = map.save_text();
        let reloaded = MidiMap::load(
            "Test controller",
            Some(rows.as_bytes()),
            Some(saved.as_bytes()),
        )
        .unwrap();
        assert_eq!(reloaded.input_at(0x9704).unwrap().kind, input);
        assert_eq!(reloaded.outputs_at(0x9703)[0].kind, led);
        assert_eq!(reloaded.outputs_at(0x9703)[0].comment, "My hot cue");
    }

    #[test]
    fn a_button_for_pad_row_keeps_led_values() {
        let mut r = LearnRow {
            name: "PlayPause".into(),
            display: "PlayPause".into(),
            deck: 1,
            input: None,
            output: None,
            ty: T_BUTTON,
            input_kind: Kind::Button,
            output_kind: Kind::Button,
            comment: String::new(),
            min: -1,
            max: -1,
        };
        assert_eq!(
            (
                r.entry(r.input_kind).min,
                r.entry(r.input_kind).max,
                r.entry(r.input_kind).kind
            ),
            (-1, -1, Kind::Button)
        );
        r.set_type(T_BUTTON_PAD);
        assert_eq!(
            (
                r.entry(r.input_kind).min,
                r.entry(r.input_kind).max,
                r.entry(r.input_kind).kind
            ),
            (0, 127, Kind::Button)
        );
        r.set_type(T_KNOB14);
        assert_eq!(r.entry(r.input_kind).kind, Kind::KnobSliderHiRes);
        // The six columns rekordbox shows, at its widths.
        assert_eq!(COLS.iter().map(|c| c.1).sum::<f32>(), 850.0);
        assert_eq!(shown_tabs().len(), 9);
    }
}
