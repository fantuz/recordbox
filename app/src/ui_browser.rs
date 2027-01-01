//! Header bar, browser (sidebar tree, track list, My Tag panel, devices) and footer.

use crate::app::*;
use crate::model::*;
use crate::theme::*;
use eframe::egui;
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod edit_timing;
mod explorer_io;
mod footer_layout;
mod panel_icons;
use panel_icons::Panel;

/// Track list row pitch, as measured in the original (15 pt).
pub const ROW_H: f32 = 15.0;
/// Text size of the track list's title bar and column headers.
pub const TITLE_FONT: f32 = 10.5;

pub(crate) const REVEAL_FILE: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Open containing folder"
};

pub(crate) fn open_directory(dir: &std::path::Path) -> std::io::Result<()> {
    let opener = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(dir)
        .spawn()
        .map(|_| ())
}

/// Reveal a file, or open a directory directly. Only called for an explicit user action.
pub(crate) fn reveal_path(path: &std::path::Path) -> std::io::Result<()> {
    if path.is_dir() {
        return open_directory(path);
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        open_directory(parent)
    }
}

/// An unboxed icon button.
pub fn icon_button_ui(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    draw: fn(&egui::Painter, Rect, Color32),
) -> egui::Response {
    crate::ui_player::icon_button(ui, rect, id, None, draw)
}

/// A click-to-open menu under a custom drawn button.
pub fn dropdown(ui: &mut Ui, resp: &egui::Response, id: &str, add: impl FnOnce(&mut Ui)) {
    let pid = ui.id().with(("dropdown", id));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(pid));
    }
    egui::popup::popup_below_widget(
        ui,
        pid,
        resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(160.0);
            add(ui);
        },
    );
}

/// Small artwork shown by the player, related-track panel and playlist menu.
pub fn artwork_texture(app: &mut App, path: &str) -> Option<egui::TextureHandle> {
    crate::artwork_thumbs::get(app, path)
}

// ------------------------------------------------------------------------------------ header
/// A checked tile means the panel is visible. The recorder status badge
/// is independent: hiding the controls must never look like a stop action.
fn paint_panel(
    app: &App,
    ui: &Ui,
    panel: Panel,
    tile: Rect,
    response: egui::Response,
    state: PanelState<'_>,
) {
    let PanelState {
        name,
        action,
        unavailable,
        shown,
    } = state;
    let enabled = unavailable.is_none();
    let status = if panel != Panel::Recorder {
        None
    } else if app.rec.recording() {
        Some(("Recording in progress", hex(0xFF474F)))
    } else if app.rec.armed {
        Some(("Waiting for audio", hex(0xFFB547)))
    } else {
        None
    };
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, shown, name);
        if let Some((message, _)) = status {
            info.label = Some(format!("{name} · {message}"));
        }
        info
    });
    let p = ui.painter();
    let ink = if shown {
        ON_ACCENT.c()
    } else if enabled {
        WHITE.c()
    } else {
        WHITE.c().gamma_multiply(0.43)
    };
    let face = if shown { BLUE.c() } else { BTN.c() };
    p.rect_filled(tile, 3.0, face);
    panel.glyph(p, tile, ink);
    if shown {
        p.rect_filled(
            Rect::from_center_size(tile.center_bottom() + vec2(0.0, 2.0), vec2(7.0, 1.5)),
            1.0,
            BLUE,
        );
    }
    if enabled && (response.hovered() || response.has_focus()) {
        p.rect_stroke(
            tile.expand(1.0),
            3.0,
            Stroke::new(1.0_f32, WHITE),
            egui::StrokeKind::Inside,
        );
    }
    if let Some((_, color)) = status {
        let badge = tile.right_top() + vec2(-1.0, 1.0);
        p.circle_filled(badge, 4.0, HEADER);
        p.circle_filled(badge, 2.8, color);
    }
    if app.prefs.tooltips {
        let next = unavailable.unwrap_or(action);
        if let Some((message, _)) = status {
            response.on_hover_text(format!(
                "{message} · {next}\nHiding the controls keeps the recorder active."
            ));
        } else {
            response.on_hover_text(next);
        }
    }
}

struct PanelState<'a> {
    name: &'a str,
    action: &'a str,
    unavailable: Option<&'a str>,
    shown: bool,
}

/// The Performance layout selector and its panel controls. Each tile describes
/// the next action so its active colour is not the only indication of state.
fn performance_header(app: &mut App, ui: &mut Ui, r: Rect) {
    use Panel::*;
    crate::ui_perf_layouts::layout_selector(app, ui, r);
    // Keep stable tile IDs when the optional Groove controls move the other buttons.
    let tiles = [
        (
            Effects,
            "Effects panel",
            "Show Effects · Beat FX and Color FX",
            "Hide Effects panel",
        ),
        (
            Groove,
            "Groove Circuit panel",
            "Show Groove Circuit · Drum controls",
            "Hide Groove Circuit panel",
        ),
        (
            Transitions,
            "Mix Point Link panel",
            "Show Mix Point Link · Cue-based transitions",
            "Hide Mix Point Link panel",
        ),
        (
            Sampler,
            "Sampler panel",
            "Show Sampler · Sample banks and pads",
            "Hide Sampler panel",
        ),
        (
            Mixer,
            "Mixer panel",
            "Show Mixer · Channel EQ, faders and cue",
            "Hide Mixer panel",
        ),
        (
            Recorder,
            "Recording panel",
            "Show Recording controls",
            "Hide Recording controls",
        ),
    ];
    let show_groove = app.prefs.groove.enable;
    let layout = crate::ui_perf_layouts::layout(app);
    // Leave the tool group clear on high-DPI displays with fewer logical points.
    let gaps = if show_groove { 5.0 } else { 4.0 };
    let pitch = ((r.width() - 622.0) / gaps).clamp(27.0, 37.0);
    let mut last_right = r.min.x + 195.0;
    for (i, (kind, name, show, hide)) in tiles
        .into_iter()
        .filter(|tile| tile.0 != Groove || show_groove)
        .enumerate()
    {
        let tr = Rect::from_min_size(
            pos2(r.min.x + 195.0 + pitch * i as f32, r.min.y + 4.0),
            vec2(20.0, 20.0),
        );
        last_right = tr.max.x;
        let unavailable = match kind {
            Transitions if !crate::app_hooks::mpl_available(app) => {
                Some("Enable Mix Point Link in Preferences to show its controls.")
            }
            Transitions if layout.vertical() || !layout.full() || layout.simple() => {
                Some("Choose a horizontal Performance layout with pads and platters visible.")
            }
            Groove if !app.groove_available() => {
                Some("Enable STEMS and Groove Circuit in Preferences to show its controls.")
            }
            Recorder if !layout.full() => Some("Switch out of Browse to show Recording controls."),
            Effects | Sampler | Mixer | Groove
                if !crate::ui_perf_layouts::panel_enabled(app, kind as usize) =>
            {
                Some("Choose a Performance deck layout with pads and platters visible.")
            }
            _ => None,
        };
        let enabled = unavailable.is_none();
        let resp = ui.interact(
            tr.expand(3.0),
            ui.id().with(("panel", kind as u8)),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if kind == Transitions {
            // (Where the scripted Mix Point Link run finds the panel button.)
            let rects = &mut app.mixx.mpl.ui.rects;
            if let Some((_, rect)) = rects.iter_mut().find(|(name, _)| name == "panel") {
                *rect = tr;
            } else {
                rects.push(("panel".into(), tr));
            }
        }
        if resp.clicked() {
            match kind {
                Effects => {
                    app.prefs.perf_fx = !app.prefs.perf_fx;
                    app.save_prefs();
                }
                Transitions => crate::app_hooks::toggle_mpl(app),
                Sampler => {
                    app.prefs.perf_sampler = !app.prefs.perf_sampler;
                    app.save_prefs();
                }
                Mixer => crate::ui_perf_layouts::toggle_mixer(app),
                Recorder => app.rec_toggle_panel(),
                Groove => crate::ui_groove::toggle_panel(app),
            }
        }
        let lit = enabled
            && match kind {
                Effects => app.prefs.perf_fx,
                Transitions => crate::app_hooks::mpl_shown(app),
                Sampler => app.prefs.perf_sampler,
                Mixer => crate::ui_perf_layouts::mixer_shown(app),
                Recorder => app.rec_panel_shown(),
                Groove => app.groove_visible(),
            };
        paint_panel(
            app,
            ui,
            kind,
            tr,
            resp,
            PanelState {
                name,
                action: if lit { hide } else { show },
                unavailable,
                shown: lit,
            },
        );
    }
    let tools_left = (r.right() - 497.0).max(last_right + 10.0);
    if last_right + 84.0 < tools_left {
        crate::ui_perf_layouts::link_button(ui, r, last_right, app.prefs.tooltips);
    }
    crate::ui_perf_layouts::performance_tools(app, ui, r, tools_left);
}

fn master_volume_control(
    ui: &mut Ui,
    center: egui::Pos2,
    volume: f32,
    tooltips: bool,
) -> Option<f32> {
    let (dial, drag) = crate::ui_perf::turn_knob(
        ui,
        center,
        "master_volume",
        volume,
        crate::audio::DEFAULT_VOLUME,
    );
    // The dial sits against the top of the screen. A wheel can turn it through its full range.
    let wheel = if dial.hovered() {
        ui.input(|i| i.raw_scroll_delta.y)
    } else {
        0.0
    };
    let changed = drag.or_else(|| (wheel != 0.0).then(|| (volume + wheel * 0.001).clamp(0.0, 1.0)));
    let level = changed.unwrap_or(volume);
    crate::icons_player::master_volume(ui.painter(), center, level);
    if tooltips {
        dial.on_hover_ui(|ui| {
            ui.label(format!("Master volume · {:.0}%", level * 100.0));
            ui.label("Drag or scroll to adjust. Double-click to reset.");
        });
    }
    changed
}

fn header_output(app: &mut App, ui: &mut Ui, r: Rect) -> Option<f32> {
    let meter_redraw = crate::ui_perf::read_meters(app, ui);
    let p = ui.painter().clone();
    let rx = r.max.x;
    let ty = r.min.y;
    p.text(
        pos2(rx - 32.0, ty + 13.8),
        Align2::RIGHT_CENTER,
        chrono::Local::now().format("%H:%M").to_string(),
        FontId::proportional(10.7),
        WHITE.c(),
    );
    let gear_r = Rect::from_center_size(pos2(rx - 261.0, ty + 13.0), vec2(14.0, 14.0));
    let gear = ui.interact(gear_r.expand(4.0), ui.id().with("gear"), Sense::click());
    crate::icons_player::gear(&p, gear_r.center(), 1.0, WHITE.c(), HEADER.c());
    if crate::ui_player::tip(gear, app, "Preferences").clicked() {
        app.dialogs.prefs_open = true;
    }

    let volume = app.player.state.lock().volume;
    if let Some(volume) =
        master_volume_control(ui, pos2(rx - 223.0, ty + 14.0), volume, app.prefs.tooltips)
    {
        app.set_master_volume(volume);
    }
    for (channel, &db) in app.px.master_db.iter().enumerate() {
        let bar = Rect::from_min_size(
            pos2(rx - 204.0, ty + 9.0 + 6.0 * channel as f32),
            vec2(80.0, 3.0),
        );
        p.rect_filled(bar, 0.0, gy(0x323232));
        let level = ((db + 40.0) / 40.0).clamp(0.0, 1.0);
        if level > 0.0 {
            let color = if !app.performance() {
                tc(0xB0B0B0, 0x4F4F4F).c()
            } else if db >= -0.1 {
                hex(0xF00000)
            } else if db > -6.0 {
                hex(0xFF8C19)
            } else {
                hex(0x2DD728)
            };
            p.rect_filled(
                Rect::from_min_size(bar.min, vec2(bar.width() * level, 3.0)),
                0.0,
                color,
            );
        }
    }
    let bar = Rect::from_min_size(pos2(rx - 102.0, ty + 13.0), vec2(32.0, 3.0));
    p.rect_filled(bar, 0.0, gy(0x323232));
    let load = app.player.buffer_load_percent();
    if let Some(percent) = load {
        let width = bar.width() * (percent / 100.0).min(1.0);
        p.rect_filled(
            Rect::from_min_size(bar.min, vec2(width, bar.height())),
            0.0,
            if percent >= 100.0 {
                CAUTION_TX
            } else {
                BLUE.c()
            },
        );
    }
    if app.prefs.tooltips {
        ui.interact(bar.expand2(vec2(3.0, 6.0)), ui.id().with("buffer_load"), Sense::hover()).on_hover_ui(|ui| {
            if let Some(percent) = load {
                ui.label(format!("Audio buffer load · {percent:.1}%"));
                ui.label("100% means the output callback used its entire buffer period.");
                let (peak, over) = app.player.buffer_load_history();
                ui.label(format!("Since audio output opened · Peak {peak:.1}% · {over} callbacks exceeded their time budget"));
                let contended = crate::audio::AUDIO_CONTENDED.load(std::sync::atomic::Ordering::Relaxed);
                let dropped = crate::audio::AUDIO_DROPPED.load(std::sync::atomic::Ordering::Relaxed);
                ui.label(format!("Since launch: {contended} contended blocks, {dropped} dropped."));
            } else {
                ui.label("Audio buffer load · output idle");
            }
        });
    }
    meter_redraw
}

/// Return the library detach action and the requested meter redraw delay.
pub fn header_bar(app: &mut App, ui: &mut Ui) -> (bool, Option<f32>) {
    let library_detached = app.library_window.is_some();
    let r = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(r, 0.0, HEADER);
    let tips_on = app.prefs.tooltips;
    let tipf =
        move |resp: egui::Response, t: &str| if tips_on { resp.on_hover_text(t) } else { resp };
    // Measured on rekordbox (28 pt header): EXPORT in 10.3 pt Arial Bold from x = 16.5 (caps
    // 9.5–17), pull-down chevrons (8 × 4, 1 pt) centred at 115.75 and 170.75, y 14.5.
    let ip = crate::icons_player::chevron_down;
    let perf = app.performance();
    p.text(
        pos2(r.min.x + 16.0, r.min.y + 14.0),
        Align2::LEFT_CENTER,
        if perf {
            "PERFORMANCE"
        } else if crate::ui_edit::is_edit(app) {
            "EDIT"
        } else {
            "EXPORT"
        },
        caps(10.3),
        WHITE.c(),
    );
    let mode_r = Rect::from_min_max(pos2(r.min.x + 8.0, r.min.y), pos2(r.min.x + 124.0, r.max.y));
    ip(&p, pos2(r.min.x + 115.75, r.min.y + 14.5), 1.0, WHITE.c());
    // The mode list: EXPORT and PERFORMANCE (rekordbox also has LIGHTING and EDIT).
    let mode = ui.interact(mode_r, ui.id().with("mode"), Sense::click());
    mode.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Change application mode")
    });
    let mode = tipf(
        mode,
        "Change application mode or open LAN Mix in Export and Performance",
    );
    dropdown(ui, &mode, "modepop", |ui| {
        for (i, name) in ["EXPORT", "PERFORMANCE"].iter().enumerate() {
            if ui
                .selectable_label(app.prefs.app_mode == i as u8, *name)
                .clicked()
            {
                crate::prefs_shell::request_mode(app, i as u8);
                ui.memory_mut(|m| m.close_popup());
            }
        }
        for name in ["LIGHTING"] {
            ui.add_enabled(false, egui::SelectableLabel::new(false, name))
                .on_disabled_hover_text("Not built in recordbox yet.");
        }
        if ui
            .selectable_label(crate::ui_edit::is_edit(app), "EDIT")
            .clicked()
        {
            app.set_app_mode(crate::ui_edit::MODE_EDIT);
            ui.memory_mut(|m| m.close_popup());
        }
        if !crate::ui_edit::is_edit(app) {
            ui.separator();
            if ui.button("LAN Mix…").clicked() {
                app.lan_mix.open();
                ui.memory_mut(|m| m.close_popup());
            }
        }
    });
    let window_button = Rect::from_min_max(pos2(r.right() - 28.0, r.top()), r.max);
    let label = if library_detached {
        "Reattach library browser"
    } else {
        "Detach library browser"
    };
    let response = ui.interact(
        window_button,
        ui.id().with("detach_library"),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    let bg = crate::ui_feel::hl(&response, HEADER, BTN);
    p.rect_filled(window_button, 0.0, bg);
    let outline = Stroke::new(1.3_f32, if library_detached { BLUE } else { WHITE });
    for offset in [vec2(-2.0, 2.0), vec2(2.0, -2.0)] {
        let pane = Rect::from_center_size(window_button.center() + offset, vec2(12.0, 9.0));
        p.rect(pane, 1.0, bg, outline, egui::StrokeKind::Inside);
    }
    let toggle_library = tipf(response, label).clicked();
    let meter_redraw = header_output(app, ui, r);
    if crate::ui_edit::is_edit(app) {
        crate::ui_edit_view::header(app, ui, r);
        return (toggle_library, meter_redraw);
    }
    if perf {
        performance_header(app, ui, r);
        return (toggle_library, meter_redraw);
    }
    // Layout selector: an 18 × 9 frame at x 136–154, y 9.5–18.5.
    let lay_r = Rect::from_min_max(
        pos2(r.min.x + 130.0, r.min.y + 3.0),
        pos2(r.min.x + 180.0, r.max.y - 3.0),
    );
    let lay = ui.interact(lay_r, ui.id().with("layout"), Sense::click());
    lay.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            "Change Export player layout",
        )
    });
    let lay = tipf(lay, "Change Export player layout");
    if lay.hovered() {
        p.rect_filled(lay_r, 2.0, gy(0x1E1E1E));
    }
    crate::icons_player::layout_mark(
        &p,
        pos2(r.min.x + 145.0, r.min.y + 14.0),
        app.player_layout(),
        WHITE.c(),
    );
    ip(&p, pos2(r.min.x + 170.75, r.min.y + 14.5), 1.0, WHITE.c());
    dropdown(ui, &lay, "layout", |ui| {
        // Layouts of the player, in rekordbox's order, each with its mark
        // (App::set_player_layout: 0–3 player layouts, 4 = browser only).
        let cur = app.player_layout();
        for (i, name) in [
            "1 Player",
            "2 Players",
            "Dual Player",
            "Simple Player",
            "Full Browser",
        ]
        .iter()
        .enumerate()
        {
            let resp = ui
                .add_enabled(
                    !library_detached || i != 4,
                    egui::SelectableLabel::new(cur == i as u8, format!("        {name}")),
                )
                .on_disabled_hover_text("Reattach the library to use Full Browser.");
            crate::icons_player::layout_mark(
                ui.painter(),
                pos2(resp.rect.min.x + 15.0, resp.rect.center().y),
                i as u8,
                WHITE.c(),
            );
            if resp.clicked() {
                app.set_player_layout(i as u8);
                ui.memory_mut(|m| m.close_popup());
            }
        }
    });
    // This is the media-sharing console, not the separate Ableton LINK tile.
    // Leave room for the right-aligned Preferences gear on very narrow windows.
    let link = Rect::from_min_size(pos2(r.min.x + 194.0, r.min.y + 4.0), vec2(102.0, 20.0));
    if link.right() + 8.0 < r.right() - 272.0 {
        let sharing = app.link_tool.sharing_in_progress();
        let response = ui.put(
            link,
            egui::Button::new(egui::RichText::new("PRO DJ LINK").size(10.5)).selected(sharing),
        );
        if response
            .on_hover_text(
                "Find CDJs or start XDJ-RX3 USB Link Export. Opening this window sends nothing.",
            )
            .clicked()
        {
            app.link_tool.open_window();
        }
    }
    // The recording tile opens the controls without starting a recording.
    let rec_r = Rect::from_min_size(pos2(r.min.x + 310.0, r.min.y + 4.0), vec2(20.0, 20.0));
    let rec = ui.interact(rec_r.expand(3.0), ui.id().with("autoan"), Sense::click());
    if rec.clicked() {
        app.rec_toggle_panel();
    }
    let shown = app.rec_panel_shown();
    paint_panel(
        app,
        ui,
        Panel::Recorder,
        rec_r,
        rec,
        PanelState {
            name: "Recording panel",
            action: if shown {
                "Hide Recording controls"
            } else {
                "Show Recording controls"
            },
            unavailable: None,
            shown,
        },
    );
    let export = Rect::from_min_size(r.min + vec2(346.0, 3.0), vec2(107.0, 22.0));
    if export.right() + 6.0 < r.right() - 272.0 {
        let label = "USB export…";
        let response = ui.put(
            export,
            egui::Button::new(egui::RichText::new(format!("      {label}")).size(11.0))
                .selected(app.dialogs.export_open),
        );
        let ink = if app.dialogs.export_open {
            ON_ACCENT.c()
        } else {
            WHITE.c()
        };
        crate::icons::usb(
            &p,
            Rect::from_center_size(export.left_center() + vec2(15.0, 0.0), vec2(20.0, 20.0)),
            ink,
        );
        if tipf(
            response,
            "Review selected tracks or playlists for export to a USB drive, SD card or folder.",
        )
        .clicked()
        {
            open_usb_export(app);
        }
    }
    (toggle_library, meter_redraw)
}

#[cfg(test)]
mod lan_mix_menu_tests {
    use super::*;

    fn menu_text(shape: &egui::Shape) -> Option<Rect> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == "LAN Mix…" => {
                Some(text.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(menu_text),
            _ => None,
        }
    }

    /// Run the header fixture in a disposable profile and process.
    fn run_in_profile(test: &str) -> anyhow::Result<bool> {
        const PROFILE: &str = "RECORDBOX_LAN_MIX_MENU_TEST";
        if std::env::var_os(PROFILE).is_none() {
            let dir = tempfile::tempdir()?;
            let child = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", test, "--nocapture"])
                .env(PROFILE, dir.path())
                .env("PREPDECK_DATA", dir.path())
                .env("PREPDECK_MIDI", "off")
                .output()?;
            let stdout = String::from_utf8_lossy(&child.stdout);
            anyhow::ensure!(
                child.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return Ok(true);
        }
        assert_eq!(std::env::var_os(PROFILE), std::env::var_os("PREPDECK_DATA"));
        Ok(false)
    }

    #[test]
    fn usb_selection_matches_the_visible_list_and_includes_each_track_once() {
        assert_eq!(
            selected_for_usb(&[8, 7, 8, 3, 6], |id| [3, 8, 99].contains(&id)),
            [8, 3]
        );
        assert!(selected_for_usb(&[8, 7], |_| false).is_empty());
    }

    #[test]
    fn recorder_click_tracks_layout_and_never_starts_or_stops_audio() -> anyhow::Result<()> {
        const TEST: &str =
            "ui_browser::lan_mix_menu_tests::recorder_click_tracks_layout_and_never_starts_or_stops_audio";
        if run_in_profile(TEST)? {
            return Ok(());
        }
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let mut app = App::open_library(
            &ctx,
            None,
            crate::DeckOptions {
                disable_load: true,
                disable_play: true,
            },
        );
        let click = |app: &mut App, x, width| {
            let pos = pos2(x, 14.0);
            for pressed in [None, Some(true), Some(false)] {
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0))),
                    events: vec![egui::Event::PointerMoved(pos)],
                    ..Default::default()
                };
                if let Some(pressed) = pressed {
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    });
                }
                let _ = ctx.run(raw, |ctx| {
                    egui::TopBottomPanel::top("header")
                        .exact_height(28.0)
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            header_bar(app, ui);
                        });
                });
            }
        };
        app.prefs.app_mode = 1;
        app.prefs.rec.panel = false;
        app.prefs.rec.panel_export = false;
        app.prefs.perf_lay = Default::default();
        for (groove, x, width) in [(false, 353.0, 1280.0), (true, 390.0, 853.0)] {
            app.prefs.groove.enable = groove;
            app.prefs.perf_lay.vertical = groove;
            crate::app_hooks::toggle_pad_platter(&mut app);
            assert_eq!(app.prefs.perf_lay.hide_platter, !groove);
            app.prefs.perf_lay.hide_platter = false;
            click(&mut app, x, width);
            assert!(app.rec_panel_shown() && !app.rec.armed && !app.rec.recording());
            assert!(!app.pads.editor_open && !app.midi.win.open);
            app.rec.armed = true;
            click(&mut app, x, width);
            assert!(!app.rec_panel_shown() && app.rec.armed && !app.rec.recording());
            app.rec.armed = false;
            app.prefs.perf_lay.browse = true;
            click(&mut app, x, width);
            crate::app_hooks::toggle_pad_platter(&mut app);
            assert!(!app.prefs.rec.panel && !app.prefs.perf_lay.hide_platter);
            app.prefs.perf_lay.browse = false;
        }
        app.prefs.app_mode = 0;
        click(&mut app, 320.0, 1280.0);
        assert!(app.rec_panel_shown() && !app.prefs.rec.panel);
        click(&mut app, 320.0, 1280.0);
        assert!(!app.rec_panel_shown() && !app.rec.recording());
        // Repeated visits must preserve an in-progress review.
        app.dialogs.export_open = true;
        app.dialogs.export_tracks = vec![9, 2];
        click(&mut app, 385.0, 1280.0);
        crate::menus::handle(&mut app, "export_device");
        assert!(app.dialogs.export_open && app.export_job.is_none());
        assert_eq!(app.dialogs.export_tracks, [9, 2]);
        Ok(())
    }

    #[test]
    fn lan_mix_opens_from_the_header_without_a_native_menu() -> anyhow::Result<()> {
        const TEST: &str =
            "ui_browser::lan_mix_menu_tests::lan_mix_opens_from_the_header_without_a_native_menu";
        if run_in_profile(TEST)? {
            return Ok(());
        }
        for mode in [0, 1] {
            let ctx = egui::Context::default();
            let mut app = App::open_library(
                &ctx,
                None,
                crate::DeckOptions {
                    disable_load: true,
                    disable_play: true,
                },
            );
            app.prefs.app_mode = mode;
            assert!(app.menu.is_none());

            let click = |app: &mut App, pos| {
                let mut output = egui::FullOutput::default();
                for pressed in [None, Some(true), Some(false), None] {
                    let mut input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
                        events: vec![egui::Event::PointerMoved(pos)],
                        ..Default::default()
                    };
                    if let Some(pressed) = pressed {
                        input.events.push(egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        });
                    }
                    output = ctx.run(input, |ctx| {
                        egui::TopBottomPanel::top("header")
                            .exact_height(28.0)
                            .show_separator_line(false)
                            .frame(egui::Frame::default())
                            .show(ctx, |ui| header_bar(app, ui));
                    });
                }
                output
            };

            let output = click(&mut app, pos2(50.0, 14.0));
            let item = output
                .shapes
                .iter()
                .find_map(|shape| menu_text(&shape.shape))
                .expect("LAN Mix is visible in the mode menu");
            click(&mut app, item.center());
            assert!(app.lan_mix.is_open());
            assert!(!app.lan_mix.needs_output());
            assert_eq!(app.prefs.app_mode, mode);
        }
        Ok(())
    }
}

fn menus(app: &mut App, ui: &mut Ui) {
    let small = |s: &str| RichText::new(s).size(11.5).color(DIM2);
    ui.menu_button(small("File"), |ui| {
        if ui.button("Import Track…").clicked() {
            ui.close_menu();
            if let Some(files) = rfd::FileDialog::new().add_filter("Audio", &["mp3", "m4a", "aac", "wav", "aif", "aiff", "flac", "alac", "mp4"]).pick_files() {
                app.import_paths(files, app.is_manual_playlist());
            }
        }
        if ui.button("Import Folder…").clicked() {
            ui.close_menu();
            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                app.import_paths(vec![d], app.is_manual_playlist());
            }
        }
        if ui.button("Import Playlist (m3u)…").clicked() {
            ui.close_menu();
            if let Some(f) = rfd::FileDialog::new().add_filter("Playlist", &["m3u", "m3u8"]).pick_file() {
                import_m3u(app, &f);
            }
        }
        ui.separator();
        if ui.button("Import collection from rekordbox xml…").on_hover_text("Reads a collection exported by rekordbox (File > Export Collection in xml format). Nothing is written to rekordbox or your music.").clicked() {
            ui.close_menu();
            if let Some(f) = rfd::FileDialog::new().add_filter("XML", &["xml"]).pick_file() {
                app.import_xml(&f);
            }
        }
        if ui.button("Export Collection in xml format…").clicked() {
            ui.close_menu();
            if let Some(f) = rfd::FileDialog::new().set_file_name("collection.xml").save_file() {
                app.export_collection_xml(&f);
            }
        }
        ui.separator();
        if ui.button("Display All Missing Files").clicked() {
            ui.close_menu();
            app.open_missing_file_manager();
        }
        if ui.button("Review collection cleanup…").clicked() {
            ui.close_menu();
            crate::collection_cleanup::ui::open(app, None);
        }
        if ui.button("Show library folder").clicked() {
            ui.close_menu();
            crate::menus::handle(app, "library_folder");
        }
        if ui.button("Backup Library…").clicked() {
            ui.close_menu();
            crate::menus::handle(app, "backup");
        }
    });
    ui.menu_button(small("View"), |ui| {
        if ui
            .checkbox(&mut app.prefs.browser_only, "Full Browser")
            .clicked()
        {
            app.save_prefs();
            ui.close_menu();
        }
        if ui
            .checkbox(&mut app.prefs.show_mytag, "My Tag Configuration Window")
            .clicked()
        {
            app.save_prefs();
            ui.close_menu();
        }
        if ui.checkbox(&mut app.filter_open, "Filter").clicked() {
            app.list_dirty = true;
            ui.close_menu();
        }
        ui.separator();
        ui.label("Waveform color");
        for (i, n) in ["BLUE", "RGB", "3Band"].iter().enumerate() {
            if ui.radio(app.prefs.wave_color == i as u8, *n).clicked() {
                app.prefs.wave_color = i as u8;
                app.save_prefs();
            }
        }
    });
    ui.menu_button(small("Track"), |ui| {
        let sel: Vec<i64> = app
            .list
            .iter()
            .copied()
            .filter(|t| app.selected.contains(t))
            .collect();
        track_menu_items(app, ui, &sel);
    });
    ui.menu_button(small("Playlist"), |ui| {
        if ui.button("Create New Playlist").clicked() {
            ui.close_menu();
            app.side = SideMode::Playlists;
            app.create_node(0, NodeKind::Playlist);
        }
        if ui.button("Create New Intelligent Playlist").clicked() {
            ui.close_menu();
            app.side = SideMode::Playlists;
            app.create_node(0, NodeKind::Smart);
        }
        if ui.button("Create New Folder").clicked() {
            ui.close_menu();
            app.side = SideMode::Playlists;
            app.create_node(0, NodeKind::Folder);
        }
        ui.separator();
        if ui.button("Export to USB device…").clicked() {
            ui.close_menu();
            open_usb_export(app);
        }
    });
    ui.menu_button(small("Help"), |ui| {
        if ui.button("About recordbox").clicked() {
            app.dialogs.about = true;
            ui.close_menu();
        }
        ui.label(RichText::new("Shortcuts: Space play/pause · C cue · 1–8 hot cues · M memory · ↑/↓ select · Return load").size(10.5).color(DIM));
    });
    let auto = app.prefs.auto_analysis;
    let a = ui.add(
        egui::Label::new(
            RichText::new(if auto {
                "Auto Analysis On"
            } else {
                "Auto Analysis Off"
            })
            .size(10.5)
            .color(if auto { BLUE } else { DIM }),
        )
        .sense(Sense::click()),
    );
    if a.on_hover_text("Analyse tracks automatically when they are imported")
        .clicked()
    {
        app.prefs.auto_analysis = !auto;
        app.save_prefs();
    }
}

pub fn import_m3u(app: &mut App, f: &std::path::Path) {
    app.import_playlist_file(f, 0);
}

/// Start the same review from the toolbar, menu or shortcut. A second
/// invocation must leave a pending checklist or running export alone.
pub(crate) fn open_usb_export(app: &mut App) {
    if app.dialogs.export_open || app.export_job.is_some() {
        app.dialogs.export_open = true;
        return;
    }
    let tracks = if app.selected.is_empty() {
        vec![]
    } else {
        match app.view {
            // Rows from outside the collection can reuse a collection ID.
            View::Device { .. }
            | View::DeviceHistory { .. }
            | View::Source { .. }
            | View::Explorer(_)
            | View::Sampler(_) => vec![],
            _ => selected_for_usb(&app.list, |id| {
                app.selected.contains(&id) && app.track(id).is_some()
            }),
        }
    };
    open_export(app, vec![], tracks);
}

fn selected_for_usb(list: &[i64], selected: impl Fn(i64) -> bool) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    list.iter()
        .copied()
        .filter(|&id| selected(id) && seen.insert(id))
        .collect()
}

pub(crate) fn choose_export_folder(app: &mut App) -> Option<String> {
    let path = rfd::FileDialog::new()
        .set_title("Choose a drive root or folder for a classic USB export")
        .pick_folder()?;
    let Some(root) = path.to_str().map(str::to_owned) else {
        app.toast_err("This folder name cannot be saved. Choose a path with a Unicode name.");
        return None;
    };
    // A drive already discovered by the system is not a second folder device.
    if !app.devices.iter().any(|device| device.root == root)
        && !app.prefs.devices_extra.contains(&root)
    {
        app.prefs.devices_extra.push(root.clone());
        app.save_prefs();
    }
    app.scan_devices();
    Some(root)
}

pub fn open_export(app: &mut App, playlists: Vec<i64>, tracks: Vec<i64>) {
    app.scan_devices();
    app.dialogs.export_open = true;
    app.dialogs.export_sel = playlists.into_iter().collect();
    app.dialogs.export_tracks = tracks;
    if app
        .dialogs
        .export_root
        .as_ref()
        .map(|r| !app.devices.iter().any(|d| &d.root == r))
        .unwrap_or(true)
    {
        app.dialogs.export_root = default_export_target(
            app.devices
                .iter()
                .map(|d| (d.root.as_str(), d.write_blocker.is_none())),
        )
        .map(str::to_owned);
    }
}

// ------------------------------------------------------------------------------------ footer
pub(crate) fn footer_operation(
    ui: &Ui,
    area: Rect,
    description: &str,
    button: &str,
    id: &str,
    tooltips: bool,
) -> bool {
    let (description_area, action) = footer_layout::FooterLayout::with_action(area);
    let inset = Rect::from_min_max(
        pos2(
            (description_area.min.x + 8.0).min(description_area.max.x),
            description_area.min.y,
        ),
        description_area.max,
    );
    footer_layout::text(
        ui,
        inset,
        "footer_status",
        description,
        rb(11.5),
        TEXT.c(),
        Align2::LEFT_CENTER,
        tooltips,
    );
    if !action.is_positive() {
        return false;
    }
    let stop = ui.interact(action, ui.id().with(id), Sense::click());
    footer_layout::text(
        ui,
        action,
        id,
        button,
        rb(11.0),
        BLUE.c(),
        Align2::CENTER_CENTER,
        false,
    );
    let stop = if tooltips {
        stop.on_hover_text(button)
    } else {
        stop
    };
    stop.clicked()
}

pub fn footer(app: &mut App, ui: &mut Ui) {
    let r = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(r, 0.0, BG);
    // The recordbox logo where the original shows its wordmark, at the same size and place
    // (references 01/02): the mark starts 10 pt from the left, the letters' x-height is 8.5 pt
    // and their baseline 8 pt above the window's foot (0.169 pt per logo unit).
    crate::brand::paint_logo(
        ui,
        Rect::from_min_size(pos2(r.min.x + 9.66, r.max.y - 19.7), vec2(104.1, 14.0)),
        WHITE.c(),
    );
    // totals
    let tooltips = app.prefs.tooltips;
    let device_label;
    let total = match &app.view {
        View::Device { root, .. } | View::DeviceHistory { root, .. } => {
            device_label = app
                .devices
                .iter()
                .find(|d| d.root == *root)
                .map(|d| {
                    if let Some(lib) = &d.lib {
                        format!("Classic catalog · {} tracks", lib.tracks.len())
                    } else {
                        d.catalog_label().to_string()
                    }
                })
                .unwrap_or_default();
            device_label.as_str()
        }
        _ => app.list_totals_label(),
    };
    let layout = footer_layout::FooterLayout::new(r);
    footer_layout::text(
        ui,
        layout.total,
        "footer_total",
        total,
        rb_bold(11.5),
        DIM.c(),
        Align2::RIGHT_CENTER,
        tooltips,
    );
    // Status / messages. Keep the hover target and paint within the same lane.
    let mid = layout.status;
    let message = |ui: &Ui, area: Rect, text: &str, color: Color32| {
        let inset = Rect::from_min_max(
            pos2((area.min.x + 8.0).min(area.max.x), area.min.y),
            area.max,
        );
        footer_layout::text(
            ui,
            inset,
            "footer_status",
            text,
            rb(11.5),
            color,
            Align2::LEFT_CENTER,
            tooltips,
        );
    };
    let now = Instant::now();
    app.toasts.retain(|t| t.until > now);
    if let Some(t) = app.toasts.last() {
        if t.error {
            p.rect_filled(mid, 0.0, CAUTION_BG);
            message(ui, mid, &t.text, CAUTION_TX);
        } else {
            let a = crate::ui_feel::toast_in(&t.text);
            message(ui, mid, &t.text, crate::motion::fade(TEXT.c(), a));
        }
        // The toast animation schedules its own frames. Wake only when the
        // visible notice expires, rather than polling static notices twice a second.
        ui.ctx()
            .request_repaint_after(footer_layout::toast_repaint(now, t.until));
    } else if app.library_retrying() && app.analysis_progress().is_none() {
        message(ui, mid, "Library busy · waiting to save changes", TEXT.c());
    } else if crate::ui_stem_export::footer(app, ui, mid) {
    } else if let Some(job) = &app.export_job {
        let (d, t, txt) = &job.last;
        message(ui, mid, &format!("Exporting {d}/{t} · {txt}"), TEXT.c());
    } else if let Some((done, total)) = app.analysis_progress() {
        let operation = if app.library_retrying() {
            "Library busy · waiting to save changes"
        } else if app.analysis_saving() {
            "Saving analysis"
        } else if app.analysis_save_waiting() {
            "Waiting to save analysis"
        } else {
            "Analyzing…"
        };
        if footer_operation(
            ui,
            mid,
            &format!("{operation} {done} of {total}"),
            "Stop Analyzing",
            "stopan",
            tooltips,
        ) {
            app.pool.stop();
        }
    } else if app.importing.is_some() {
        message(
            ui,
            mid,
            &format!("Importing… {}", app.import_count),
            TEXT.c(),
        );
    } else if let Some((id, _)) = app.stem.separating {
        let title = app.track(id).map(|t| t.display_title()).unwrap_or_default();
        let text = if app.stem.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            format!("Stopping stem separation · {title}")
        } else {
            format!(
                "{} · {title}",
                app.stem
                    .separation_status()
                    .unwrap_or_else(|| "Preparing stems".into())
            )
        };
        message(ui, mid, &text, TEXT.c());
    } else if let Some((done, total)) = app.stem.downloading {
        let text = if total > 0 {
            format!(
                "Downloading stem model · {:.0}%",
                100.0 * done as f64 / total as f64
            )
        } else {
            "Downloading stem model…".to_owned()
        };
        message(ui, mid, &text, TEXT.c());
    } else if app.stem.reading_cache() {
        message(ui, mid, "Reading cached stems…", TEXT.c());
    } else if let Some(status) = app
        .dialogs
        .library_sync_review
        .as_ref()
        .and_then(|review| review.status())
    {
        message(ui, mid, status, TEXT.c());
    } else if let Some(job) = &app.rb_job {
        message(ui, mid, job.status(), TEXT.c());
    } else if mid.width() > 0.0 {
        let path = app.db.active_library_path();
        p.with_clip_rect(mid).text(
            mid.left_center(),
            Align2::LEFT_CENTER,
            "Active recordbox library",
            rb(11.5),
            DIM.c(),
        );
        if app.prefs.tooltips {
            ui.interact(mid, ui.id().with("active_library_path"), Sense::hover()).on_hover_text(format!("Active recordbox collection\n{path}\nUse the sync arrows to review the AlphaTheta source."));
        }
    }
}

// ------------------------------------------------------------------------------------ browser
// CentralPanel includes the viewport in its ID. Give the browser a single widget tree so
// egui keeps its scroll positions and text edit state when it moves between native windows.
fn browser_ui(panel: &Ui) -> Ui {
    let builder = egui::UiBuilder::new()
        .max_rect(panel.max_rect())
        .layer_id(panel.layer_id())
        .layout(*panel.layout())
        .style(panel.style().clone());
    let mut ui = Ui::new(
        panel.ctx().clone(),
        egui::Id::new("recordbox_browser_contents"),
        builder,
    );
    ui.set_clip_rect(panel.clip_rect());
    ui
}

/// Browser geometry measured in the original (pt): icon strip 0..26.5, tree pane 26.5..247,
/// track list 253..1485.5, right icon strip 1488..1512; top row of the tree area 20 pt high.
pub fn browser(app: &mut App, panel: &mut Ui) {
    let ui = &mut browser_ui(panel);
    app.poll_library_ext();
    if ui.input(|i| i.events.contains(&egui::Event::WindowFocused(false))) {
        app.drag = None;
        app.sub_drag = false;
        app.node_drag = None;
    }
    // rekordbox's browser starts 283 pt below the window top: one point above this panel (the
    // player's last point is empty), so the browser is drawn from there.
    let mut full = ui.max_rect();
    if !app.prefs.browser_only && ui.ctx().viewport_id() == egui::ViewportId::ROOT {
        full.min.y -= 1.0;
        let mut clip = ui.clip_rect();
        clip.min.y = clip.min.y.min(full.min.y);
        ui.set_clip_rect(clip);
    }
    // Measured in the references (pt from the window's left edge): 2 pt black margin, icon
    // strip to 37, tree pane to `tree_w` (248 in references 01/04/05, 364 in the 7.2.19 set),
    // track list from 5 pt further with its scroll bar ending at the right-hand window (or at
    // the right icon strip, 1487..1512). The top row of the tree area is 21 pt high with a
    // 1 pt line under it.
    crate::ui_browser_ext::sync_right_panels(app);
    let whole = full;
    let track_view = !matches!(
        app.view,
        View::Device { .. } | View::DeviceHistory { .. } | View::Explorer(_) | View::Source { .. }
    );
    // Sub-browser under the browser (reference 15): the browser keeps the upper 298 of 608 pt.
    let sub_below = if app.prefs.bx.sub_horizontal {
        let split = full.min.y + (full.height() * 0.49).round();
        let sub = Rect::from_min_max(pos2(full.min.x, split + 8.0), full.max);
        full.max.y = split;
        Some(sub)
    } else {
        None
    };
    let tw = app
        .prefs
        .bx
        .tree_w
        .clamp(170.0, (full.width() - 420.0).max(170.0));
    let strip = Rect::from_min_size(full.min, vec2(37.0, full.height()));
    let tree = Rect::from_min_max(
        pos2(strip.max.x, full.min.y),
        pos2(full.min.x + tw, full.max.y),
    );
    let right_strip = Rect::from_min_max(pos2(full.max.x - 25.0, full.min.y), full.max);
    // Which side was clicked last decides how bright the lit source tile is.
    if let Some(pp) = ui.input(|i| {
        if i.pointer.primary_pressed() {
            i.pointer.interact_pos()
        } else {
            None
        }
    }) {
        if strip.contains(pp) || tree.contains(pp) {
            crate::prefs_ext::focus_browser_tree(app, true);
        } else if full.contains(pp) && !right_strip.contains(pp) {
            crate::prefs_ext::focus_browser_tree(app, false);
        }
    }
    // One window at a time left of the right strip (references 10-14): My Tag 223 pt, Related
    // Tracks / Track Suggestion 334 pt, Information 445 pt, the sub-browser 717 of 1512 pt;
    // the track list ends 5 pt before it.
    let rp = crate::ui_browser_ext::right_panel(app);
    let avail = right_strip.min.x - (full.min.x + tw + 5.0);
    let pw = match rp {
        1 => 223.0,
        2 | 3 => 334.0,
        4 => 445.0,
        5 => (full.width() * 0.4742).round(),
        _ => 0.0,
    };
    let pw = if rp == 0 {
        0.0
    } else {
        f32::min(pw, (avail - 200.0).max(120.0))
    };
    let panel = Rect::from_min_max(
        pos2(right_strip.min.x - pw, full.min.y),
        pos2(right_strip.min.x, full.max.y),
    );
    let list = Rect::from_min_max(
        pos2(full.min.x + tw + 5.0, full.min.y),
        pos2(
            if rp == 0 {
                right_strip.min.x
            } else {
                panel.min.x - 5.0
            },
            full.max.y,
        ),
    );
    let p = ui.painter().clone();
    p.rect_filled(whole, 0.0, BG);
    p.rect_filled(
        Rect::from_min_max(pos2(full.min.x + 2.0, full.min.y), tree.max),
        0.0,
        BG2,
    );
    p.rect_filled(right_strip, 0.0, BG2);
    // Top row of the tree area: collapse chevron and the tile that puts the sub-browser under
    // the browser (skin subBrowse_vertical; lit: blue with a white frame).
    crate::icons_src::chevron(
        &p,
        Rect::from_min_size(pos2(full.min.x + 12.0, full.min.y + 5.0), vec2(6.0, 10.0)),
        OFF.c(),
    );
    let wt = Rect::from_min_size(pos2(full.min.x + 50.0, full.min.y + 2.5), vec2(16.0, 16.0));
    let wresp = ui.interact(wt, ui.id().with("sub_below_tile"), Sense::click());
    if app.prefs.bx.sub_horizontal {
        p.rect_filled(wt.expand(1.0), 0.0, TILE_ON);
        p.rect_stroke(
            wt,
            1.5,
            Stroke::new(1.0_f32, WHITE),
            egui::StrokeKind::Inside,
        );
        crate::icons_src::window_split(&p, wt, WHITE.c(), TILE_ON.c());
    } else {
        p.rect_stroke(
            wt,
            1.5,
            Stroke::new(1.0_f32, crate::ui_feel::hl(&wresp, OFF.c(), gy(0x8C8C8C))),
            egui::StrokeKind::Inside,
        );
        crate::icons_src::window_split(&p, wt, WHITE.c(), BG2.c());
    }
    let wresp = if app.prefs.tooltips {
        wresp.on_hover_text("Display sub-browser window.")
    } else {
        wresp
    };
    if wresp.clicked() {
        app.prefs.bx.sub_horizontal = !app.prefs.bx.sub_horizontal;
        if app.prefs.bx.sub_horizontal {
            app.prefs.sub_browser = false;
        }
        app.save_prefs();
    }
    p.rect_filled(
        Rect::from_min_max(
            pos2(full.min.x, full.min.y + 21.0),
            pos2(full.min.x + tw + 5.0, full.min.y + 22.0),
        ),
        0.0,
        BG,
    );

    {
        let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(strip));
        sui.set_clip_rect(strip.intersect(ui.clip_rect()));
        icon_strip(app, &mut sui, strip);
    }
    let mut drop_targets: Vec<(Rect, i64)> = vec![];
    // Tree rows span 37 pt to 12 pt before the pane's edge (the Collection pane to 2 pt before
    // it) from 22 pt below the top.
    let tree_inner = if app.side == SideMode::Collection {
        p.rect_filled(
            Rect::from_min_max(pos2(tree.max.x - 2.0, full.min.y + 22.0), tree.max),
            0.0,
            BG,
        );
        Rect::from_min_max(
            pos2(full.min.x + 37.0, full.min.y + 22.0),
            pos2(tree.max.x - 2.0, full.max.y - 4.0),
        )
    } else {
        Rect::from_min_max(
            pos2(full.min.x + 37.0, full.min.y + 22.0),
            pos2(tree.max.x - 12.0, full.max.y - 4.0),
        )
    };
    let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(tree_inner));
    tui.set_clip_rect(
        Rect::from_min_max(tree_inner.min, pos2(tree.max.x, tree_inner.max.y))
            .intersect(ui.clip_rect()),
    );
    tui.spacing_mut().item_spacing.y = 0.0;
    tree_pane(app, &mut tui, &mut drop_targets);
    // The divider between the tree and the track list can be dragged.
    {
        let dr = Rect::from_min_max(
            pos2(tree.max.x, full.min.y),
            pos2(tree.max.x + 5.0, full.max.y),
        );
        let d = ui.interact(dr, ui.id().with("tree_divider"), Sense::drag());
        if d.hovered() || d.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if d.dragged() {
            app.prefs.bx.tree_w =
                (tw + d.drag_delta().x).clamp(170.0, (full.width() - 420.0).max(170.0));
        }
        if d.drag_stopped() {
            app.save_prefs();
        }
    }
    // A playlist drag that ends anywhere other than on a tree row is cancelled; while it runs
    // its name follows the pointer.
    if let Some(id) = app.node_drag {
        if ui.input(|i| i.pointer.any_released()) {
            app.node_drag = None;
        } else if let (Some(pp), Some(n)) = (ui.ctx().pointer_latest_pos(), app.node(id)) {
            if !crate::ui_feel::drag_label(ui, pp, &n.name) {
                ui.painter().text(
                    pp + vec2(12.0, 4.0),
                    Align2::LEFT_CENTER,
                    &n.name,
                    rb(11.5),
                    WHITE.c(),
                );
            }
        }
    }
    // Playlist Palette: a 26 pt strip of four slots under the track list.
    let list = if app.prefs.palette_open && track_view {
        let pr = Rect::from_min_max(pos2(list.min.x, list.max.y - 26.0), list.max);
        crate::ui_library_ext::palette_bar(app, ui, pr, &mut drop_targets);
        Rect::from_min_max(list.min, pos2(list.max.x, pr.min.y - 2.0))
    } else {
        list
    };
    // The sub-browser: beside the track list (right strip) or under the browser.
    let sub_rect = if rp == 5 { Some(panel) } else { sub_below };
    if let Some(sr) = sub_rect {
        crate::ui_browser_ext::sub_browser(app, ui, sr, &mut drop_targets);
    }
    let list = crate::ui_automix::pane(app, ui, list);
    // Tracks dragged from the sub-browser can be dropped into the main playlist.
    if sub_rect.is_some() && app.sub_drag {
        if let Some(pl) = app.is_manual_playlist() {
            register_drop_target(ui, &mut drop_targets, list, pl);
        }
    }
    let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(list));
    lui.set_clip_rect(list.intersect(ui.clip_rect()));
    list_for_view(app, &mut lui);
    match rp {
        1 => crate::ui_browser_ext::mytag_panel(app, ui, panel),
        2 => crate::ui_browser_ext::related_window(app, ui, panel, 0),
        3 => crate::ui_browser_ext::related_window(app, ui, panel, 1),
        4 => crate::ui_library_ext::info_panel(app, ui, panel),
        _ => {}
    }
    right_icons(app, ui, right_strip);
    let ctx = ui.ctx().clone();
    crate::ui_library_ext::windows(app, &ctx);

    // drag & drop of tracks onto playlists
    if let Some(ids) = app.drag.clone() {
        let ptr = ui.ctx().pointer_latest_pos();
        if let Some(pp) = ptr {
            let label = if ids.len() == 1 {
                app.track(ids[0])
                    .map(|t| t.display_title())
                    .unwrap_or_default()
            } else {
                format!("{} tracks", ids.len())
            };
            let lp = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("dragl"),
            ));
            if !crate::ui_feel::drag_label(ui, pp, &label) {
                let rr = Rect::from_min_size(
                    pp + vec2(12.0, 6.0),
                    vec2(8.0 + label.len() as f32 * 6.5, 18.0),
                );
                // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
                let _sel_dark = crate::theme::dark_scope(true);
                lp.rect_filled(rr, 3.0, ROW_SEL);
                lp.text(
                    rr.left_center() + vec2(4.0, 0.0),
                    Align2::LEFT_CENTER,
                    label,
                    rb(11.0),
                    WHITE.c(),
                );
            }
            for (index, (r, id)) in drop_targets.iter().enumerate() {
                if crate::ui_feel::drop_glow(
                    ui,
                    ui.id().with(("feel_tgt", index, id)),
                    *r,
                    ui.rect_contains_pointer(*r),
                    2.0,
                ) {
                    lp.rect_stroke(
                        *r,
                        2.0,
                        Stroke::new(1.5_f32, BLUE),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        if ui.input(|i| i.pointer.any_released()) {
            if let Some((_, id)) = drop_targets
                .iter()
                .find(|(r, _)| ui.rect_contains_pointer(*r))
            {
                match *id {
                    // The Tag List row, and the Matching panel (link with its source track).
                    -1 => app.tag_list_add(&ids),
                    -2 => {
                        if let Some(src) = app.related_source() {
                            for t in &ids {
                                app.matching_set(src, *t, true);
                            }
                        }
                    }
                    pl => app.add_to_playlist(pl, &ids),
                }
            }
            app.drag = None;
            app.sub_drag = false;
        }
    }
}

/// The list of the view shown: tracks, a device's contents, a folder or an outside library.
pub(crate) fn list_for_view(app: &mut App, lui: &mut Ui) {
    match app.view.clone() {
        View::Device { root, node } => device_list(app, lui, &root, node, None),
        View::DeviceHistory { root, id } => device_list(app, lui, &root, None, Some(id)),
        View::Explorer(dir) if crate::ui_rec::owns(app, &dir) => {
            crate::ui_rec::list(app, lui, &dir)
        }
        View::Explorer(dir) => explorer_list(app, lui, &dir),
        View::Source { kind, node } => crate::ui_library_ext::source_list(app, lui, kind, &node),
        View::Sampler(id) => crate::ui_sampler_lib::list(app, lui, id),
        _ => track_list(app, lui),
    }
}

type IconFn = fn(&egui::Painter, Rect, Color32);

/// What a source tile opens.
#[derive(Clone, Copy, PartialEq)]
enum Tile {
    Side(SideMode),
    Suggest,
    TagList,
    HotCueBank,
    Off,
}

/// Left icon strip (skins/MediaSelect): 18 pt tiles on a 20 pt pitch, centred at x = 16 pt,
/// the first one centred 34 pt below the browser top. The selected tile has a white border on
/// the selection colour, a 21 pt band behind it and a 2 pt bar at the window edge.
fn icon_strip(app: &mut App, ui: &mut Ui, r: Rect) {
    use crate::icons_src as src;
    let items: [(src::SrcIcon, Tile, &str); 13] = [
        (
            src::collection,
            Tile::Side(SideMode::Collection),
            "Collection",
        ),
        (src::playlist, Tile::Side(SideMode::Playlists), "Playlists"),
        (
            src::related,
            Tile::Side(SideMode::Related),
            "Related Tracks",
        ),
        (src::matching, Tile::Suggest, "Track Suggestion"),
        (
            crate::ui_sampler_lib::tile_icon,
            Tile::Side(SideMode::Sampler),
            "Sampler",
        ),
        (src::tag_list, Tile::TagList, "Tag List"),
        (src::hot_cue_bank, Tile::HotCueBank, "Hot Cue Bank List"),
        (src::itunes, Tile::Side(SideMode::Itunes), "iTunes"),
        (
            src::xml,
            Tile::Side(SideMode::RekordboxXml),
            "rekordbox xml",
        ),
        (src::explorer, Tile::Side(SideMode::Explorer), "Explorer"),
        (src::device, Tile::Side(SideMode::Devices), "Devices"),
        (src::history, Tile::Side(SideMode::History), "Histories"),
        (
            src::recording,
            Tile::Side(SideMode::Recordings),
            "Recordings",
        ),
    ];
    // The highlight is bright while the tree side was clicked last (reference 04) and muted
    // while the track list was, or nothing yet (references 01 and 02).
    let hi = if app.ext.tree_focus { TILE_ON } else { ROW_SEL };
    for (i, (draw, tile, name)) in items
        .iter()
        .filter(|it| app.prefs.tree_item(it.2) && crate::ui_sampler_lib::tile_shown(app, it.2))
        .collect::<Vec<_>>()
        .into_iter()
        .enumerate()
    {
        let c = pos2(r.min.x + 16.0, r.min.y + 34.0 + i as f32 * 20.0);
        let rr = Rect::from_center_size(c, vec2(18.0, 18.0));
        let on = match tile {
            Tile::Side(SideMode::Related) => app.side == SideMode::Related,
            Tile::Side(SideMode::Playlists) => {
                app.side == SideMode::Playlists && app.view != View::TagList
            }
            Tile::Side(m) => app.side == *m,
            Tile::Suggest => app.side == SideMode::Suggest,
            Tile::TagList => app.view == View::TagList,
            Tile::HotCueBank | Tile::Off => false,
        };
        let resp = ui.interact(rr.expand(1.0), ui.id().with(("side", i)), Sense::click());
        let p = ui.painter();
        let bg = if on {
            p.rect_filled(
                Rect::from_min_max(pos2(r.min.x + 2.0, rr.min.y), pos2(r.min.x + 4.0, rr.max.y)),
                0.0,
                hi,
            );
            p.rect_filled(
                Rect::from_min_max(
                    pos2(r.min.x + 6.0, rr.min.y),
                    pos2(r.min.x + 27.0, rr.max.y),
                ),
                0.0,
                hi,
            );
            p.rect_stroke(
                rr,
                1.5,
                Stroke::new(1.0_f32, WHITE),
                egui::StrokeKind::Inside,
            );
            hi.c()
        } else {
            src::tile(p, rr, false, resp.hovered(), *tile != Tile::Off, BG2.c())
        };
        let col = if *tile == Tile::Off {
            gy(0x4A4A4A)
        } else {
            WHITE.c()
        };
        draw(p, rr, col, bg);
        let tip = match tile {
            Tile::Suggest => crate::browser_ext::SUGGEST_TIPS[0],
            _ => name,
        };
        let resp = if app.prefs.tooltips {
            resp.on_hover_text(tip)
        } else {
            resp
        };
        if resp.clicked() {
            match *tile {
                Tile::Off => {}
                Tile::Suggest => {
                    app.side = SideMode::Suggest;
                    if !matches!(app.view, View::Suggest(_)) {
                        app.set_view(View::Suggest(0));
                    }
                }
                Tile::TagList => {
                    app.side = SideMode::Playlists;
                    app.set_view(View::TagList);
                }
                Tile::HotCueBank => app.side = SideMode::Playlists,
                Tile::Side(m) => {
                    app.side = m;
                    match m {
                        SideMode::Collection => app.set_view(View::Collection),
                        SideMode::Devices => {
                            app.scan_devices();
                            app.set_view(View::Device {
                                root: String::new(),
                                node: None,
                            });
                        }
                        SideMode::Related => app.set_view(View::Related),
                        SideMode::Explorer => {}
                        SideMode::History => {
                            app.scan_devices();
                            app.set_view(View::History(0));
                        }
                        SideMode::Itunes => app.set_view(View::Source {
                            kind: crate::library_ext::SRC_ITUNES,
                            node: String::new(),
                        }),
                        SideMode::RekordboxXml => app.set_view(View::Source {
                            kind: crate::library_ext::SRC_RBXML,
                            node: String::new(),
                        }),
                        SideMode::Recordings => app.set_view(View::Explorer(
                            crate::ui_rec::rec_dir(&app.prefs.rec)
                                .to_string_lossy()
                                .to_string(),
                        )),
                        SideMode::Playlists | SideMode::Suggest => {}
                        SideMode::Sampler => crate::ui_sampler_lib::open(app),
                    }
                }
            }
        }
    }
    // Desktop library sync. USB devices have their own Sync Manager.
    let sr = Rect::from_center_size(pos2(r.min.x + 20.0, r.max.y - 20.0), vec2(18.0, 12.0));
    let status = app
        .dialogs
        .library_sync_review
        .as_ref()
        .and_then(|review| review.status())
        .or_else(|| app.rb_job.as_ref().map(|job| job.status()));
    let busy = status.is_some();
    let resp = ui.interact(sr.expand(3.0), ui.id().with("strip_sync"), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            !busy && app.can_review_library_sync(),
            "Review desktop library sync",
        )
    });
    src::sync_arrows(
        ui.painter(),
        sr,
        if busy {
            BLUE.c()
        } else {
            crate::ui_feel::hl_if(
                &resp,
                app.can_review_library_sync(),
                gy(0xDCDCDC),
                WHITE.c(),
            )
        },
    );
    let resp = if app.prefs.tooltips {
        resp.on_hover_text(
            status.unwrap_or("Choose a sync direction between AlphaTheta Rekordbox and recordbox."),
        )
    } else {
        resp
    };
    if resp.clicked() && !busy {
        app.review_rekordbox_sync();
    }
}

/// Right icon strip (references 10-15): My Tag, Related Tracks, Track Suggestion, Information
/// and Sub-browser, 18 pt tiles centred 12 pt into the strip on a 34 pt pitch; the first one
/// 189 pt down a 608 pt browser and 50 pt down the 298 pt one above a sub-browser.
fn right_icons(app: &mut App, ui: &mut Ui, r: Rect) {
    use crate::icons_src as src;
    let items: [(src::SrcIcon, &str); 5] = [
        (src::mytag, "Display My Tag configuration window."),
        (src::related, "Display related track list window."),
        (src::matching, "Display Track Suggestion window."),
        (src::info, "Display information window."),
        (src::sub_browser, "Display sub-browser window."),
    ];
    // rekordbox's own rule (`LowerContainer::resized`): half the height (164 at least) less 114.
    let y0 = (r.height() / 2.0).max(164.0).floor() - 114.0;
    let now = crate::ui_browser_ext::right_panel(app);
    for (i, (draw, tipt)) in items.iter().enumerate() {
        let rr = Rect::from_center_size(
            pos2(r.min.x + 12.0, r.min.y + y0 + 34.0 * i as f32),
            vec2(18.0, 18.0),
        );
        let on = now == i as u8 + 1;
        let resp = ui.interact(rr, ui.id().with(("ricon", i)), Sense::click());
        // Same tiles as the source strip (skins: mytag, relatedTrack, trackInfo, subBrowse).
        // Lit like the source tiles; otherwise a #565656 border on #212121. My Tag is dimmed
        // on the Devices list (reference 05).
        let dim =
            i == 0 && !on && matches!(app.view, View::Device { .. } | View::DeviceHistory { .. });
        let bg = if on {
            ui.painter().rect_filled(rr.expand(1.0), 0.0, TILE_ON);
            ui.painter().rect_stroke(
                rr,
                1.5,
                Stroke::new(1.0_f32, WHITE),
                egui::StrokeKind::Inside,
            );
            TILE_ON.c()
        } else {
            let fill = gy(0x212121);
            ui.painter().rect_filled(rr, 1.5, fill);
            ui.painter().rect_stroke(
                rr,
                1.5,
                Stroke::new(
                    1.0_f32,
                    if dim {
                        gy(0x2E2E2E)
                    } else {
                        crate::ui_feel::hl(&resp, gy(0x565656), gy(0x8C8C8C))
                    },
                ),
                egui::StrokeKind::Inside,
            );
            fill
        };
        draw(
            ui.painter(),
            rr,
            if dim { gy(0x4A4A4A) } else { WHITE.c() },
            bg,
        );
        let resp = if app.prefs.tooltips {
            resp.on_hover_text(*tipt)
        } else {
            resp
        };
        if resp.clicked() {
            crate::ui_browser_ext::set_right_panel(app, if on { 0 } else { i as u8 + 1 });
        }
    }
    crate::ui_automix::strip_tile(app, ui, r, y0);
}

/// Kind of glyph drawn before a tree row's text.
#[derive(Clone, Copy, PartialEq)]
pub enum TreeIcon {
    None,
    Lock,
    Note,
    Open,
    Closed,
    FolderOpen,
    FolderClosed,
    Playlist,
    Smart,
    Device,
    /// The CUE Analysis Playlist: its name stops before the [Start] button.
    CuePlaylist,
}

/// One tree row, measured in reference 04 (pt from the row's left edge, 37 pt from the window's):
/// rows 15 pt high, 20 pt of indentation per level; a root row has its triangle at 15 and its
/// text at 28; a row with a glyph has it centred at 31 and its text at 43, a folder's triangle
/// 23.5 pt left of its glyph; counts end 30.5 pt from the right; selection #314B67.
pub(crate) fn tree_row(
    ui: &mut Ui,
    depth: usize,
    text: &str,
    count: Option<usize>,
    selected: bool,
    icon: TreeIcon,
    pitch: f32,
) -> egui::Response {
    use crate::icons_src as src;
    let (rr, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), pitch), Sense::click_and_drag());
    if !ui.is_rect_visible(rr) {
        return resp;
    }
    let p = ui.painter();
    let bg = if selected {
        ROW_SEL.c()
    } else {
        crate::ui_feel::hl(&resp, BG2.c(), gy(0x262626))
    };
    // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
    let _sel_dark = crate::theme::dark_scope(selected);
    if selected || bg != BG2.c() {
        p.rect_filled(rr, 0.0, bg);
    }
    let d = depth as f32 * 20.0;
    let cy = rr.center().y;
    let ic = pos2(rr.min.x + 31.0 + d, cy);
    let col = if selected { WHITE } else { TREE_ICON };
    let mut tx = rr.min.x + 43.0 + d;
    match icon {
        TreeIcon::None => tx = rr.min.x + 28.0 + d,
        TreeIcon::Open | TreeIcon::Closed => {
            src::tree_arrow(
                p,
                pos2(rr.min.x + 15.0 + d, cy),
                icon == TreeIcon::Open,
                WHITE.c(),
            );
            tx = rr.min.x + 28.0 + d;
        }
        TreeIcon::FolderOpen | TreeIcon::FolderClosed => {
            src::tree_arrow(
                p,
                pos2(ic.x - 23.5, cy),
                icon == TreeIcon::FolderOpen,
                WHITE.c(),
            );
            src::tree_folder(p, ic, col.c());
        }
        TreeIcon::Lock => src::tree_lock(p, ic, col.c(), bg),
        TreeIcon::Note => src::tree_note(p, ic, col.c()),
        TreeIcon::Playlist => src::tree_list(p, ic, col.c(), bg),
        TreeIcon::Smart => src::tree_smart(p, ic + vec2(2.5, 2.5), col.c(), bg),
        TreeIcon::Device => src::tree_device(p, ic, col.c(), bg),
        TreeIcon::CuePlaylist => src::tree_cue_list(p, ic, col.c()),
    }
    let right = if icon == TreeIcon::CuePlaylist {
        rr.max.x - 114.0
    } else if count.is_some() {
        rr.max.x - 62.0
    } else {
        rr.max.x - 4.0
    };
    let clip = p.with_clip_rect(Rect::from_min_max(
        pos2(tx, rr.min.y),
        pos2(right.max(tx + 20.0), rr.max.y),
    ));
    clip.text(
        pos2(tx, cy),
        Align2::LEFT_CENTER,
        text,
        rb(TREE_FONT),
        if icon == TreeIcon::Lock && !selected {
            DIM.c()
        } else {
            WHITE.c()
        },
    );
    if let Some(c) = count {
        p.text(
            pos2(rr.max.x - 30.5, cy),
            Align2::RIGHT_CENTER,
            c.to_string(),
            rb(TREE_FONT),
            WHITE.c(),
        );
    }
    resp
}

/// Text size of tree rows.
pub const TREE_FONT: f32 = 10.5;

/// A row of the Collection pane (reference 01): the selection spans 1 pt in from the left to
/// the pane's edge, the triangle is centred 9 pt in and the text starts 20 pt in (+`indent`).
fn collection_row(
    ui: &mut Ui,
    text: &str,
    arrow: Option<bool>,
    indent: f32,
    count: Option<usize>,
    selected: bool,
    pitch: f32,
) -> egui::Response {
    let (rr, resp) = ui.allocate_exact_size(vec2(ui.available_width(), pitch), Sense::click());
    // Register every row, including its keyboard focus target. Only the painting and
    // text layout can be omitted for rows outside the ScrollArea's clip rectangle.
    if ui.is_rect_visible(rr) {
        paint_collection_row(ui, rr, &resp, text, arrow, indent, count, selected);
    }
    resp
}

fn paint_collection_row(
    ui: &Ui,
    rr: Rect,
    resp: &egui::Response,
    text: &str,
    arrow: Option<bool>,
    indent: f32,
    count: Option<usize>,
    selected: bool,
) {
    let p = ui.painter();
    let bar = Rect::from_min_max(
        pos2(rr.min.x + 1.0, rr.min.y),
        pos2(rr.max.x - 1.0, rr.max.y),
    );
    // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
    let _sel_dark = crate::theme::dark_scope(selected);
    if selected {
        p.rect_filled(bar, 0.0, ROW_SEL);
    } else if let Some(c) = crate::ui_feel::hover_fill(resp, gy(0x262626)) {
        p.rect_filled(bar, 0.0, c);
    }
    if let Some(open) = arrow {
        crate::icons_src::tree_arrow(
            p,
            pos2(rr.min.x + 9.0 + indent, rr.center().y),
            open,
            WHITE.c(),
        );
    }
    let tx = rr.min.x + 20.0 + indent;
    let right = if count.is_some() {
        rr.max.x - 40.0
    } else {
        rr.max.x - 4.0
    };
    p.with_clip_rect(Rect::from_min_max(
        pos2(tx, rr.min.y),
        pos2(right, rr.max.y),
    ))
    .text(
        pos2(tx, rr.center().y),
        Align2::LEFT_CENTER,
        text,
        rb(TREE_FONT),
        WHITE.c(),
    );
    if let Some(c) = count {
        p.text(
            pos2(rr.max.x - 10.0, rr.center().y),
            Align2::RIGHT_CENTER,
            c.to_string(),
            rb(TREE_FONT),
            WHITE.c(),
        );
    }
}

fn collection_leaves(
    ui: &mut Ui,
    field: u8,
    rows: &[(String, usize)],
    view: &View,
) -> Option<View> {
    let mut pick = None;
    for (value, count) in rows {
        let selected =
            matches!(view, View::Category { field: f, value: v } if *f == field && v == value);
        let label = if value.is_empty() {
            "(none)"
        } else {
            value.as_str()
        };
        if collection_row(ui, label, None, 14.0, Some(*count), selected, 16.0).clicked() {
            pick = Some(View::Category {
                field,
                value: value.clone(),
            });
        }
    }
    pick
}

fn collection_category_groups(
    ui: &mut Ui,
    categories: &mut CollectionCategories,
    tracks: &[Track],
    view: &View,
) -> Option<View> {
    let mut pick = None;
    for (field, label) in ["Date Added", "Genre", "Artist", "Album"]
        .iter()
        .enumerate()
    {
        let key = egui::Id::new(("cat_open", field));
        let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
        if collection_row(ui, label, Some(open), 0.0, None, false, 18.0).clicked() {
            ui.ctx().data_mut(|d| d.insert_temp(key, !open));
        }
        if open {
            let rows = categories.rows(tracks, field);
            if let Some(view) = collection_leaves(ui, field as u8, &rows, view) {
                pick = Some(view);
            }
        }
    }
    pick
}

/// Drop actions are resolved later by the enclosing browser, after each nested scroll
/// area's clip is gone. Keep only the part of the target the user can actually see.
pub(crate) fn register_drop_target(ui: &Ui, drop: &mut Vec<(Rect, i64)>, rect: Rect, id: i64) {
    let visible = rect.intersect(ui.clip_rect());
    if visible.is_positive() {
        drop.push((visible, id));
    }
}

pub(crate) fn tree_pane(app: &mut App, ui: &mut Ui, drop: &mut Vec<(Rect, i64)>) {
    match app.side {
        SideMode::Collection => {
            // Reference 01: "Collection" heading in a 12 pt band, a 1 pt line under it, "All"
            // 17 pt high, then the categories on an 18 pt pitch.
            let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
            ui.painter().text(
                pos2(hr.min.x + 5.0, hr.center().y),
                Align2::LEFT_CENTER,
                "Collection",
                rb(TREE_FONT),
                WHITE.c(),
            );
            let (lr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(
                Rect::from_min_max(lr.min, pos2(lr.max.x + 7.0, lr.max.y)),
                0.0,
                BG,
            );
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let sel = app.view == View::Collection;
                    let all = collection_row(ui, "All", None, 0.0, None, sel, 17.0);
                    if all.clicked() {
                        app.set_view(View::Collection);
                    }
                    all.context_menu(|ui| crate::ui_library_ext::collection_menu(app, ui));
                    if let Some(view) = collection_category_groups(
                        ui,
                        &mut app.collection_categories,
                        &app.tracks,
                        &app.view,
                    ) {
                        app.set_view(view);
                    }
                });
        }
        SideMode::Playlists => {
            // Reference 04: a 22 x 23 pt search tile, then the Tree View / Column View toggle
            // (100 pt and the rest, 23 pt high), a 1 pt line, and the tree's rows.
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
            let st = Rect::from_min_max(
                pos2(row.min.x + 0.5, row.min.y),
                pos2(row.min.x + 22.5, row.min.y + 23.0),
            );
            // The search tile opens a field that narrows the tree to matching names.
            // Preferences > View > Layout: "Playlist search filter" (off: no tile, no field).
            let filter_on = app.prefs.playlist_search_filter;
            if !filter_on && app.ext.tree_search_open {
                app.ext.tree_search_open = false;
                app.ext.tree_search.clear();
            }
            let sresp = ui.interact(
                st,
                ui.id().with("tree_search_tile"),
                if filter_on {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if !filter_on {
            } else if app.ext.tree_search_open {
                ui.painter().rect_filled(st, 1.5, TILE_ON);
                ui.painter().rect_stroke(
                    st,
                    1.5,
                    Stroke::new(1.0_f32, WHITE),
                    egui::StrokeKind::Inside,
                );
            } else {
                ui.painter().rect_stroke(
                    st,
                    1.5,
                    Stroke::new(1.0_f32, crate::ui_feel::hl(&sresp, OFF.c(), gy(0x8C8C8C))),
                    egui::StrokeKind::Inside,
                );
            }
            if filter_on {
                crate::icons_src::playlist_search(
                    ui.painter(),
                    st,
                    if app.ext.tree_search_open {
                        WHITE.c()
                    } else {
                        gy(0xC7C7C7)
                    },
                    if app.ext.tree_search_open {
                        TILE_ON.c()
                    } else {
                        BG2.c()
                    },
                );
            }
            if sresp.clicked() {
                app.ext.tree_search_open = !app.ext.tree_search_open;
                if app.ext.tree_search_open {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(egui::Id::new("tree_search_focus"), true));
                } else {
                    app.ext.tree_search.clear();
                }
            }
            // Tree View / Column View: two 100 pt tabs (blue with white text when chosen,
            // #323232 with grey text otherwise).
            let cv_on = app.prefs.bx.column_view;
            for (i, name) in ["Tree View", "Column View"].iter().enumerate() {
                let tr = Rect::from_min_max(
                    pos2(row.min.x + 26.0 + 100.0 * i as f32, row.min.y),
                    pos2(row.min.x + 126.0 + 100.0 * i as f32, row.min.y + 23.0),
                );
                let on = cv_on == (i == 1);
                let resp = ui.interact(tr, ui.id().with(("tree_tab", i)), Sense::click());
                let wide = ui.painter().with_clip_rect(Rect::from_min_max(
                    row.min,
                    pos2(row.max.x + 12.0, row.max.y),
                ));
                wide.rect_filled(
                    tr,
                    0.0,
                    if on {
                        TILE_ON.c()
                    } else {
                        crate::ui_feel::hl(&resp, gy(0x323232), gy(0x3A3A3A))
                    },
                );
                wide.text(
                    tr.center(),
                    Align2::CENTER_CENTER,
                    *name,
                    rb(12.0),
                    if on { WHITE.c() } else { DIM.c() },
                );
                if resp.clicked() && !on {
                    app.prefs.bx.column_view = i == 1;
                    app.save_prefs();
                }
            }
            ui.painter()
                .with_clip_rect(Rect::from_min_max(
                    row.min,
                    pos2(row.max.x + 12.0, row.max.y),
                ))
                .rect_filled(
                    Rect::from_min_max(
                        pos2(row.min.x - 37.0, row.min.y + 23.0),
                        pos2(row.max.x + 12.0, row.max.y),
                    ),
                    0.0,
                    BG,
                );
            if app.prefs.bx.column_view {
                crate::ui_browser_ext::column_view(app, ui, drop);
                return;
            }
            if app.ext.tree_search_open {
                crate::ui_library_ext::tree_search_field(app, ui);
            }
            // Do not let the ScrollArea's paint margin extend into the fixed controls above it.
            ui.set_clip_rect(ui.clip_rect().intersect(ui.available_rect_before_wrap()));
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let all_sel = app.view == View::Collection;
                    // Preferences > View > Layout: "Display All Tracks in the Playlists".
                    if app.prefs.all_tracks_in_playlists {
                        let all = tree_row(
                            ui,
                            0,
                            "All Tracks",
                            Some(app.tracks.len()),
                            all_sel,
                            TreeIcon::Note,
                            15.0,
                        );
                        if all.clicked() {
                            app.set_view(View::Collection);
                        }
                        all.context_menu(|ui| crate::ui_library_ext::collection_menu(app, ui));
                    }
                    crate::ui_library_ext::tree_top_rows(app, ui, drop);
                    let root = tree_row(ui, 0, "Playlists", None, false, TreeIcon::Open, 15.0);
                    root.context_menu(|ui| {
                        if ui.button("Create New Playlist").clicked() {
                            app.create_node(0, NodeKind::Playlist);
                            ui.close_menu();
                        }
                        if ui.button("Create New Intelligent Playlist").clicked() {
                            app.create_node(0, NodeKind::Smart);
                            ui.close_menu();
                        }
                        if ui.button("Create New Folder").clicked() {
                            app.create_node(0, NodeKind::Folder);
                            ui.close_menu();
                        }
                        crate::ui_library_ext::root_menu_extra(app, ui);
                    });
                    let filter = crate::browser_ext::PlaylistTreeFilter::new(app);
                    node_rows(app, ui, 0, 1, drop, &filter);
                    crate::export::hotcue_bank::hot_cue_bank_tree(app, ui);
                });
        }
        SideMode::Devices => devices_tree(app, ui),
        SideMode::History => crate::ui_library_ext::history_tree(app, ui),
        SideMode::Suggest => crate::ui_browser_ext::suggest_tree(app, ui),
        SideMode::Related => {
            // Tracks dropped on the Matching panel are linked with its source track.
            if app.view == View::Matching {
                register_drop_target(ui, drop, ui.max_rect(), -2);
            }
            crate::ui_library_ext::related_panel(app, ui)
        }
        SideMode::Itunes => {
            crate::ui_library_ext::source_tree(app, ui, crate::library_ext::SRC_ITUNES)
        }
        SideMode::RekordboxXml => {
            crate::ui_library_ext::source_tree(app, ui, crate::library_ext::SRC_RBXML)
        }
        SideMode::Explorer => explorer_tree(app, ui),
        SideMode::Recordings => crate::ui_rec::tree(app, ui),
        SideMode::Sampler => crate::ui_sampler_lib::tree(app, ui, drop),
    }
}

fn node_rows(
    app: &mut App,
    ui: &mut Ui,
    parent: i64,
    depth: usize,
    drop: &mut Vec<(Rect, i64)>,
    filter: &crate::browser_ext::PlaylistTreeFilter,
) {
    if depth == 1 && app.node_drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.node_drag = None;
    }
    let kids: Vec<PlaylistNode> = app
        .nodes
        .iter()
        .filter(|n| n.parent == parent && filter.includes(n))
        .cloned()
        .collect();
    for n in kids {
        let sel = app.view == View::Playlist(n.id);
        let open = app.expanded.contains(&n.id) || filter.searching();
        let (icon, count) = match n.kind {
            NodeKind::Folder => (
                if open {
                    TreeIcon::FolderOpen
                } else {
                    TreeIcon::FolderClosed
                },
                None,
            ),
            NodeKind::Smart => (
                TreeIcon::Smart,
                n.smart.as_ref().map(|r| app.smart_tracks(r).len()),
            ),
            NodeKind::Playlist => (
                TreeIcon::Playlist,
                Some(app.node_counts.get(&n.id).copied().unwrap_or(0)),
            ),
        };
        if let Some((rid, _)) = &app.dialogs.rename {
            if *rid == n.id {
                let mut name = app.dialogs.rename.as_ref().unwrap().1.clone();
                let resp = ui.horizontal(|ui| {
                    ui.add_space(6.0 + depth as f32 * 16.0);
                    ui.add(egui::TextEdit::singleline(&mut name).desired_width(150.0))
                });
                let resp = resp.inner;
                // Whether the field just gave up focus must be read before focus is asked for again.
                let gave_up = resp.lost_focus();
                if !gave_up {
                    resp.request_focus();
                }
                app.dialogs.rename.as_mut().unwrap().1 = name.clone();
                if gave_up {
                    if !name.trim().is_empty() {
                        crate::db::logged(app.db.rename_node(n.id, name.trim()), "rename_node");
                    }
                    app.dialogs.rename = None;
                    app.reload_playlists();
                }
                continue;
            }
        }
        // Preferences > View > Layout: "Display the number of tracks in a playlist on the Tree View".
        let is_cue = n.kind == NodeKind::Playlist && app.cue_playlist() == Some(n.id);
        let resp = tree_row(
            ui,
            depth,
            &n.name,
            count.filter(|_| app.prefs.playlist_track_counts),
            sel,
            if is_cue { TreeIcon::CuePlaylist } else { icon },
            15.0,
        );
        if n.kind == NodeKind::Playlist {
            register_drop_target(ui, drop, resp.interact_rect, n.id);
        }
        crate::ui_browser_ext::node_row_extras(app, ui, &n, resp.rect, sel, is_cue);
        // Dragging playlists and folders: top third = before, bottom third = after, middle of a
        // folder = into it.
        if resp.drag_started() && app.drag.is_none() {
            app.node_drag = Some(n.id);
        }
        if let Some(dragged) = app.node_drag {
            if dragged != n.id {
                if let Some(pp) = ui
                    .ctx()
                    .pointer_latest_pos()
                    .filter(|_| ui.rect_contains_pointer(resp.interact_rect))
                {
                    let h = resp.rect.height();
                    let rel = (pp.y - resp.rect.min.y) / h;
                    let zone: i8 = if n.kind == NodeKind::Folder && (0.3..0.7).contains(&rel) {
                        0
                    } else if rel < 0.5 {
                        -1
                    } else {
                        1
                    };
                    let painter = ui.painter();
                    match zone {
                        0 => {
                            painter.rect_stroke(
                                resp.rect.shrink(1.0),
                                2.0,
                                Stroke::new(1.5_f32, BLUE),
                                egui::StrokeKind::Inside,
                            );
                        }
                        z => {
                            let y = if z < 0 {
                                resp.rect.min.y
                            } else {
                                resp.rect.max.y
                            };
                            painter.line_segment(
                                [
                                    pos2(resp.rect.min.x + depth as f32 * 15.0, y),
                                    pos2(resp.rect.max.x, y),
                                ],
                                Stroke::new(2.0_f32, BLUE),
                            );
                        }
                    }
                    if ui.input(|i| i.pointer.any_released()) {
                        app.node_drag = None;
                        app.drop_node(dragged, n.id, zone);
                        return;
                    }
                }
            }
        }
        if resp.clicked() {
            if n.kind == NodeKind::Folder {
                if open {
                    app.expanded.remove(&n.id);
                } else {
                    app.expanded.insert(n.id);
                }
            }
            app.set_view(View::Playlist(n.id));
        }
        if resp.double_clicked() {
            if n.kind == NodeKind::Smart {
                app.dialogs.smart_edit = Some((
                    Some(n.id),
                    n.parent,
                    n.name.clone(),
                    n.smart.clone().unwrap_or_default(),
                ));
            } else {
                app.dialogs.rename = Some((n.id, n.name.clone()));
            }
        }
        let nn = n.clone();
        resp.context_menu(|ui| crate::ui_library_ext::node_menu(app, ui, &nn));
        if n.kind == NodeKind::Folder && open {
            node_rows(app, ui, n.id, depth + 1, drop, filter);
        }
    }
}

/// Prefer a writable drive when there is no current selection. Keep a read-only
/// drive as the fallback so the dialog can explain why it cannot export.
fn default_export_target<'a>(
    devices: impl IntoIterator<Item = (&'a str, bool)>,
) -> Option<&'a str> {
    let mut first = None;
    for (root, writable) in devices {
        if writable {
            return Some(root);
        }
        first.get_or_insert(root);
    }
    first
}

fn device_drop_blocker(blocker: Option<&str>, exporting: bool) -> Option<&str> {
    if exporting {
        Some("Wait for the current export to finish before starting another.")
    } else {
        blocker
    }
}

#[cfg(target_os = "macos")]
fn eject_device(app: &mut App, root: &str) {
    if app.export_job.is_some() {
        app.toast_err("Wait for the export to finish before disconnecting the device.");
        return;
    }
    match std::process::Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(root)
        .output()
    {
        Ok(o) if o.status.success() => {
            app.toast("The device can now be removed safely.");
            if matches!(&app.view, View::Device { root: selected, .. } | View::DeviceHistory { root: selected, .. } if selected == root)
            {
                app.set_view(View::Device {
                    root: String::new(),
                    node: None,
                });
            }
            app.scan_devices();
        }
        Ok(o) => app.toast_err(format!(
            "Could not disconnect the device: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => app.toast_err(format!("Could not disconnect the device: {e}")),
    }
}

fn devices_tree(app: &mut App, ui: &mut Ui) {
    if app
        .devices_scanned
        .map(|t| t.elapsed().as_secs() > 4)
        .unwrap_or(true)
        && app.export_job.is_none()
    {
        app.scan_devices();
    }
    let on_root = matches!(&app.view, View::Device { root, .. } if root.is_empty());
    let dr = tree_row(ui, 0, "Devices", None, on_root, TreeIcon::Open, 15.0);
    if dr.clicked() {
        app.set_view(View::Device {
            root: String::new(),
            node: None,
        });
    }
    // Reference 05 shows only the "Devices" row; Recordbox's extras live in its context menu.
    let dr = if app.prefs.tooltips && app.devices.is_empty() {
        dr.on_hover_text(
            "Connect a USB drive or SD card (FAT32, exFAT or HFS+). Right-click for more.",
        )
    } else {
        dr
    };
    dr.context_menu(|ui| {
        if ui
            .button("Add a folder as a device…")
            .on_hover_text(
                "Choose the drive root containing PIONEER, or a folder for a new classic export.",
            )
            .clicked()
        {
            ui.close_menu();
            let _ = choose_export_folder(app);
        }
        if ui.button("Export to device…").clicked() {
            ui.close_menu();
            open_usb_export(app);
        }
    });
    let roots: Vec<_> = app.devices.iter().map(|d| d.root.clone()).collect();
    for root in roots {
        let Some(dev) = app.devices.iter().find(|d| d.root == root) else {
            continue;
        };
        let (name, fs) = (dev.name.clone(), dev.fs.clone());
        let nodes = dev.lib.as_ref().map(|lib| lib.nodes.clone());
        let count = dev
            .lib
            .as_ref()
            .filter(|_| fs == "folder")
            .map(|lib| lib.tracks.len());
        let catalog = dev.catalog_label();
        let export_blocker = dev.write_blocker.clone();
        let catalog_blocker = export_blocker.clone().or_else(|| {
            nodes
                .is_none()
                .then(|| "This action needs a classic Device Library.".to_owned())
        });
        let mixed = dev.layout == Some(crate::export::usb::DeviceLayout::Mixed);
        let sel = app.view
            == View::Device {
                root: root.clone(),
                node: None,
            };
        let resp = tree_row(
            ui,
            1,
            &format!("{name}  ({})", App::fs_label(&fs)),
            count,
            sel,
            TreeIcon::Device,
            15.0,
        );
        // Eject button at the right end of a removable device's row (as in the original).
        #[cfg(not(target_os = "macos"))]
        let ejected = false;
        #[cfg(target_os = "macos")]
        let mut ejected = false;
        #[cfg(target_os = "macos")]
        if fs != "folder" {
            let er = Rect::from_center_size(
                pos2(resp.rect.max.x - 12.0, resp.rect.center().y),
                vec2(14.0, 14.0),
            );
            let eb = ui.interact(er, ui.id().with(("eject", &root)), Sense::click());
            let col = crate::ui_feel::hl(&eb, DIM2, WHITE);
            let p = ui.painter();
            let c = er.center();
            p.add(egui::Shape::convex_polygon(
                vec![
                    pos2(c.x, c.y - 5.0),
                    pos2(c.x + 5.0, c.y + 0.5),
                    pos2(c.x - 5.0, c.y + 0.5),
                ],
                col,
                Stroke::NONE,
            ));
            p.rect_filled(
                Rect::from_min_max(pos2(c.x - 5.0, c.y + 2.5), pos2(c.x + 5.0, c.y + 4.5)),
                0.0,
                col,
            );
            let eb = eb.on_hover_text("Disconnect USB Device");
            if eb.clicked() {
                ejected = true;
                eject_device(app, &root);
            }
        }
        if resp.clicked() && !ejected {
            app.set_view(View::Device {
                root: root.clone(),
                node: None,
            });
        }
        // Background Color of the device (Property window), as a marker on its row.
        if let Some(bg) = app
            .device_ui
            .bg
            .get(&root)
            .copied()
            .filter(|b| (1..=8).contains(b))
        {
            ui.painter().rect_filled(
                Rect::from_min_size(
                    pos2(resp.rect.min.x + 2.0, resp.rect.min.y + 3.0),
                    vec2(3.0, resp.rect.height() - 6.0),
                ),
                1.0,
                label_color(bg),
            );
        }
        // Tracks or a playlist dragged from the library and dropped on the device open the
        // export for them.
        if (app.drag.is_some() || app.node_drag.is_some())
            && ui.rect_contains_pointer(resp.interact_rect)
        {
            let blocker = device_drop_blocker(export_blocker.as_deref(), app.export_job.is_some());
            if blocker.is_none() {
                ui.painter().rect_stroke(
                    resp.rect,
                    2.0,
                    Stroke::new(1.5_f32, BLUE),
                    egui::StrokeKind::Inside,
                );
            }
            if ui.input(|i| i.pointer.any_released()) {
                let (lists, tracks) = (
                    app.node_drag.take().into_iter().collect::<Vec<i64>>(),
                    app.drag.take().unwrap_or_default(),
                );
                if let Some(reason) = blocker {
                    app.toast_err(reason);
                } else {
                    open_export(app, lists, tracks);
                    app.dialogs.export_root = Some(root.clone());
                }
            }
        }
        let r2 = root.clone();
        resp.context_menu(|ui| {
            if ui.add_enabled(export_blocker.is_none(), egui::Button::new("Export to this device…")).on_disabled_hover_text(export_blocker.as_deref().unwrap_or_default()).clicked() {
                app.dialogs.export_root = Some(r2.clone());
                open_export(app, vec![], vec![]);
                app.dialogs.export_root = Some(r2.clone());
                ui.close_menu();
            }
            if ui.add_enabled(catalog_blocker.is_none(), egui::Button::new("Update Playlists on This Device")).on_disabled_hover_text(catalog_blocker.as_deref().unwrap_or_default()).on_hover_text("Export again the playlists that are both on this device and in your library (same folder and name), so the device has your latest edits.").clicked() {
                app.update_device_playlists(&r2);
                ui.close_menu();
            }
            crate::device_ext::device_row_menu(app, ui, &r2);
            let cleanup_blocker = catalog_blocker.as_deref().or(mixed.then_some("OneLibrary can reference files outside the classic catalog. Shared files are kept."));
            if ui.add_enabled(cleanup_blocker.is_none(), egui::Button::new("Clean Up Unused Files…")).on_disabled_hover_text(cleanup_blocker.unwrap_or_default()).on_hover_text("Music, analysis and artwork files on the device that no track in its library uses.").clicked() {
                let dev = app.devices.iter().find(|d| d.root == r2).map(|d| (d.name.clone(), d.lib.clone()));
                match dev {
                    Some((name, Some(lib))) => {
                        let files = crate::export::usb::unused_files(std::path::Path::new(&r2), &lib);
                        if files.is_empty() {
                            app.toast(format!("{name} has no unused files."));
                        } else {
                            app.dialogs.device_cleanup = Some((r2.clone(), name, files));
                        }
                    }
                    _ => app.toast_err("This device has no library to compare with."),
                }
                ui.close_menu();
            }
            if ui.add_enabled(nodes.is_some(), egui::Button::new("Import Cue Changes from Players…")).on_disabled_hover_text(catalog_blocker.as_deref().unwrap_or_default()).on_hover_text("Hot cues and memory cues set or moved on a DJ player since the last export from recordbox.").clicked() {
                app.check_player_cue_edits(&r2, true);
                ui.close_menu();
            }
            if ui.button("Open device folder").clicked() {
                if let Err(err) = open_directory(std::path::Path::new(&r2)) {
                    app.toast_err(format!("Could not open the device folder: {err}"));
                }
                ui.close_menu();
            }
            #[cfg(target_os = "macos")]
            if fs != "folder" && ui.button("Disconnect USB Device").clicked() {
                eject_device(app, &r2);
                ui.close_menu();
            }
            #[cfg(not(target_os = "macos"))]
            if fs != "folder" {
                let hint = if app.export_job.is_some() {
                    "Wait for the export to finish before ejecting this drive."
                } else if cfg!(windows) {
                    "Use Eject in File Explorer or Safely Remove Hardware."
                } else {
                    "Use Eject or Unmount for the drive in your file manager."
                };
                ui.add_enabled(false, egui::Button::new("Eject in your file manager")).on_disabled_hover_text(hint);
            }
            if fs == "folder" && ui.button("Remove USB Device").on_hover_text("Take this folder off the device list. Nothing in the folder is deleted.").clicked() {
                app.prefs.devices_extra.retain(|d| d != &r2);
                app.save_prefs();
                app.scan_devices();
                ui.close_menu();
            }
        });
        let format_row = ui.label(RichText::new(catalog).size(10.5).color(
            if export_blocker.is_some() {
                CAUTION_TX
            } else {
                DIM.c()
            },
        ));
        if let Some(reason) = &export_blocker {
            format_row.on_hover_text(reason);
        } else if mixed {
            format_row.on_hover_text("Only the classic catalog is shown here. Both catalogs can reference the audio and analysis.");
        }
        if let Some(nodes) = nodes {
            fn rows(
                app: &mut App,
                ui: &mut Ui,
                root: &str,
                nodes: &[crate::export::usb::DevNode],
                parent: u32,
                depth: usize,
            ) {
                let mut kids: Vec<&crate::export::usb::DevNode> =
                    nodes.iter().filter(|n| n.parent == parent).collect();
                kids.sort_by_key(|n| n.seq);
                for n in kids {
                    let sel = app.view
                        == View::Device {
                            root: root.to_string(),
                            node: Some(n.id),
                        };
                    let resp = tree_row(
                        ui,
                        depth + 1,
                        &n.name,
                        if n.folder {
                            None
                        } else {
                            Some(n.entries.len())
                        },
                        sel,
                        if n.folder {
                            TreeIcon::FolderOpen
                        } else {
                            TreeIcon::Playlist
                        },
                        15.0,
                    );
                    if resp.clicked() {
                        app.set_view(View::Device {
                            root: root.to_string(),
                            node: Some(n.id),
                        });
                    }
                    resp.context_menu(|ui| crate::device_ext::device_node_menu(app, ui, root, n));
                    if n.folder {
                        rows(app, ui, root, nodes, n.id, depth + 1);
                    }
                }
            }
            rows(app, ui, &root, &nodes, 0, 1);
        }
    }
}

/// Shown when hovering the search box (#82).
const SEARCH_SYNTAX: &str = "Words match anywhere in the chosen scope. Fields: bpm:120-128, bpm:>=124, key:8A, key:~8A (compatible), rating:>=4, year:2019-2021, artist:, title:, album:, genre:, label:, remixer:, comment:, tag:. Prefix - to exclude (-genre:house). Quote a \"phrase\".";

const AUDIO_EXT: [&str; 10] = [
    "mp3", "m4a", "aac", "wav", "aif", "aiff", "flac", "alac", "mp4", "ogg",
];

fn is_audio(p: &std::path::Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXT.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

type ExplorerRoot = (String, PathBuf);

#[derive(Clone)]
struct ExplorerRoots {
    home: Arc<[ExplorerRoot]>,
    mounts: Arc<[ExplorerRoot]>,
    refreshed_at: Option<Instant>,
    pending: Option<crossbeam_channel::Receiver<Arc<[ExplorerRoot]>>>,
}

impl Default for ExplorerRoots {
    fn default() -> Self {
        let mut home = Vec::new();
        if let Some(music) = dirs::audio_dir() {
            home.push(("Music".into(), music));
        }
        if let Some(path) = dirs::home_dir() {
            let name = path
                .file_name()
                .map_or_else(|| "Home".into(), |name| name.to_string_lossy().into_owned());
            home.push((name, path));
        }
        Self {
            home: home.into(),
            mounts: Arc::default(),
            refreshed_at: None,
            pending: None,
        }
    }
}

impl ExplorerRoots {
    fn refresh(&mut self, ctx: &egui::Context, now: Instant) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(mounts) => self.mounts = mounts,
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
            self.pending = None;
            self.refreshed_at = Some(now);
        }
        if self
            .refreshed_at
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(5))
        {
            return;
        }

        // A mount can be asleep or on the network. Retain the last roots while probing.
        let (send, receive) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("rb-explorer-roots".into())
            .spawn(move || {
                let _ = send.send(explorer_mounts());
                ctx.request_repaint();
            });
        if worker.is_ok() {
            self.pending = Some(receive);
        } else {
            self.refreshed_at = Some(now);
        }
    }
}

#[cfg(windows)]
fn explorer_mounts() -> Arc<[ExplorerRoot]> {
    // Read the drive-letter mask without opening any of the volumes or network shares.
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8)
        .filter(|offset| mask & (1u32 << *offset) != 0)
        .map(|offset| {
            let name = format!("{}:", char::from(b'A' + offset));
            let path = PathBuf::from(format!("{name}\\"));
            (name, path)
        })
        .collect()
}

#[cfg(not(windows))]
fn explorer_mounts() -> Arc<[ExplorerRoot]> {
    let mut paths: Vec<_> = std::fs::read_dir("/Volumes")
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (name, path)
        })
        .collect()
}

/// Explorer: folders on this computer (Music, home, mounted drives), opened one level at a time.
fn explorer_tree(app: &mut App, ui: &mut Ui) {
    tree_row(ui, 0, "Explorer", None, false, TreeIcon::Open, 15.0);
    let (home, mounts) = ui.ctx().data_mut(|data| {
        let roots = data.get_temp_mut_or_default::<ExplorerRoots>(egui::Id::new("explorer_roots"));
        roots.refresh(ui.ctx(), Instant::now());
        (Arc::clone(&roots.home), Arc::clone(&roots.mounts))
    });
    egui::ScrollArea::vertical()
        .id_salt("explorer_tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (name, path) in home.iter().chain(mounts.iter()) {
                explorer_node(app, ui, name, path, 1);
            }
        });
}

fn explorer_node(app: &mut App, ui: &mut Ui, name: &str, path: &Path, depth: usize) {
    let key = egui::Id::new(("exp_open", path.to_string_lossy().to_string()));
    let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let ps = path.to_string_lossy().to_string();
    let sel = app.view == View::Explorer(ps.clone());
    let r = tree_row(
        ui,
        depth,
        name,
        None,
        sel,
        if open {
            TreeIcon::FolderOpen
        } else {
            TreeIcon::FolderClosed
        },
        15.0,
    );
    let open = if r.clicked() {
        let expanded = !open || !sel;
        ui.ctx().data_mut(|d| d.insert_temp(key, expanded));
        app.set_view(View::Explorer(ps));
        expanded
    } else {
        open
    };
    let selected = sel || r.clicked();
    r.context_menu(|ui| {
        if ui.button("Refresh folder").clicked() {
            explorer_io::refresh(ui.ctx(), path, selected);
            ui.close_menu();
        }
    });
    if open && depth < 14 {
        let listing = explorer_io::folders(ui.ctx(), path, selected);
        if let Some(error) = &listing.error {
            ui.horizontal(|ui| {
                ui.add_space(14.0 * (depth + 1) as f32);
                ui.label(RichText::new("Could not read folder").color(DIM))
                    .on_hover_text(error.as_ref());
            });
        } else if listing.entries.is_none() {
            ui.horizontal(|ui| {
                ui.add_space(14.0 * (depth + 1) as f32);
                ui.label(RichText::new("Reading folder…").color(DIM));
            });
        }
        if let Some(dirs) = listing.entries {
            for d in dirs.iter().take(500) {
                let n = d
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                explorer_node(app, ui, &n, d, depth + 1);
            }
        }
    }
}

pub(crate) fn explorer_collection_paths(
    ctx: &egui::Context,
    revision: u64,
    tracks: &[Track],
) -> Arc<HashMap<String, i64>> {
    let key = egui::Id::new("explorer_collection_paths");
    let cached: Option<(u64, Arc<HashMap<String, i64>>)> = ctx.data(|data| data.get_temp(key));
    if let Some((cached_revision, paths)) = cached {
        if cached_revision == revision {
            return paths;
        }
    }
    let paths = Arc::new(
        tracks
            .iter()
            .map(|track| (track.path.clone(), track.id))
            .collect(),
    );
    ctx.data_mut(|data| data.insert_temp(key, (revision, Arc::clone(&paths))));
    paths
}

#[cfg(test)]
mod explorer_cache_tests {
    use super::*;

    #[test]
    fn collection_index_is_reused_until_the_revision_changes() {
        let ctx = egui::Context::default();
        let mut tracks = [
            Track {
                id: 1,
                path: "music.mp3".into(),
                ..Default::default()
            },
            Track {
                id: 2,
                path: "music.mp3".into(),
                ..Default::default()
            },
        ];
        let first = explorer_collection_paths(&ctx, 1, &tracks);
        assert_eq!(first.get("music.mp3"), Some(&2));
        assert!(Arc::ptr_eq(
            &first,
            &explorer_collection_paths(&ctx, 1, &tracks)
        ));

        tracks[1].path = "relocated.mp3".into();
        let updated = explorer_collection_paths(&ctx, 2, &tracks);
        assert_eq!(updated.get("music.mp3"), Some(&1));
        assert_eq!(updated.get("relocated.mp3"), Some(&2));
    }

    #[test]
    fn mount_refresh_keeps_visible_roots_while_a_scan_is_pending() {
        let ctx = egui::Context::default();
        let now = Instant::now();
        let (send, receive) = crossbeam_channel::bounded(1);
        let mut roots = ExplorerRoots {
            home: Arc::default(),
            mounts: vec![("Old".into(), "/Volumes/Old".into())].into(),
            refreshed_at: None,
            pending: Some(receive),
        };
        roots.refresh(&ctx, now);
        assert_eq!(roots.mounts[0].0, "Old");

        send.send(vec![("New".into(), "/Volumes/New".into())].into())
            .unwrap();
        roots.refresh(&ctx, now);
        assert_eq!(roots.mounts[0].0, "New");
        assert!(roots.pending.is_none());
        assert_eq!(roots.refreshed_at, Some(now));
    }
}

/// Files in an Explorer folder. Double-click loads a file (importing it first when it is not
/// in the collection yet); "Import" adds the selection or the whole folder.
fn explorer_list(app: &mut App, ui: &mut Ui, dir: &str) {
    let r = ui.max_rect();
    let path = Path::new(dir);
    let listing = explorer_io::files(ui.ctx(), path);
    let files = listing.entries.as_deref().unwrap_or_default();
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 24.0));
    let title = listing.entries.as_ref().map_or_else(
        || dir.to_owned(),
        |files| format!("{dir} ({} files)", files.len()),
    );
    ui.painter().rect_filled(bar, 0.0, BG2);
    ui.painter().text(
        pos2(bar.min.x + 12.0, bar.center().y),
        Align2::LEFT_CENTER,
        title,
        rb(12.0),
        WHITE.c(),
    );
    let ib = Rect::from_min_max(
        pos2(bar.max.x - 150.0, bar.min.y + 2.0),
        pos2(bar.max.x - 8.0, bar.max.y - 2.0),
    );
    if !files.is_empty()
        && ui
            .put(
                ib,
                egui::Button::new(RichText::new("Import this folder").size(11.5)),
            )
            .clicked()
    {
        let pl = app.is_manual_playlist();
        app.import_paths(files.iter().map(|(path, _)| path.clone()).collect(), pl);
    }
    let mut body = ui.new_child(
        egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(r.min.x, r.min.y + 26.0), r.max)),
    );
    let cols = [
        ("Name", 420.0),
        ("Type", 60.0),
        ("Size", 80.0),
        ("In Collection", 100.0),
    ];
    let hdr = body
        .allocate_exact_size(vec2(body.available_width(), 14.0), Sense::hover())
        .0;
    body.painter().rect_filled(hdr, 0.0, BG2);
    let mut x = hdr.min.x + 8.0;
    for (c, w) in cols {
        body.painter().text(
            pos2(x, hdr.center().y),
            Align2::LEFT_CENTER,
            c,
            rb(11.0),
            WHITE.c(),
        );
        x += w;
    }
    if let Some(error) = &listing.error {
        body.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Could not read folder: {error}")).color(DIM));
            if ui.button("Retry").clicked() {
                explorer_io::refresh(ui.ctx(), path, true);
            }
        });
    } else if files.is_empty() {
        body.add_space(20.0);
        let status = if listing.entries.is_none() {
            "Reading folder…"
        } else {
            "No audio files in this folder."
        };
        body.label(RichText::new(status).color(DIM));
    }
    if files.is_empty() {
        return;
    }
    let in_collection =
        explorer_collection_paths(ui.ctx(), app.track_metadata_revision, &app.tracks);
    let sel_key = egui::Id::new("explorer_sel");
    let mut sel: Option<String> = body.ctx().data(|d| d.get_temp(sel_key));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut body, ROW_H, files.len(), |ui, range| {
            for i in range {
                let (f, size) = &files[i];
                let fs = f.to_string_lossy().to_string();
                let (rr, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let in_col = in_collection.get(&fs).copied();
                // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
                let _sel_dark = crate::theme::dark_scope(sel.as_deref() == Some(fs.as_str()));
                if sel.as_deref() == Some(fs.as_str()) {
                    ui.painter().rect_filled(rr, 0.0, ROW_SEL);
                } else if i % 2 == 1 {
                    ui.painter().rect_filled(rr, 0.0, gy(0x0E0E0E));
                }
                let vals = [
                    f.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    f.extension()
                        .map(|s| s.to_string_lossy().to_uppercase())
                        .unwrap_or_default(),
                    format!("{:.1} MB", *size as f64 / 1e6),
                    if in_col.is_some() {
                        "✓".into()
                    } else {
                        String::new()
                    },
                ];
                let mut x = rr.min.x + 8.0;
                for (v, (_, w)) in vals.iter().zip(cols) {
                    ui.painter()
                        .with_clip_rect(Rect::from_min_max(
                            pos2(x, rr.min.y),
                            pos2(x + w - 6.0, rr.max.y),
                        ))
                        .text(
                            pos2(x, rr.center().y),
                            Align2::LEFT_CENTER,
                            v,
                            rb(11.5),
                            if in_col.is_some() {
                                WHITE.c()
                            } else {
                                TEXT.c()
                            },
                        );
                    x += w;
                }
                drop(_sel_dark);
                if resp.clicked() {
                    sel = Some(fs.clone());
                }
                if resp.double_clicked() && !app.deck_options.disable_load {
                    match in_col {
                        Some(id) => app.load_track(id),
                        None => {
                            app.load_after_import = Some(fs.clone());
                            app.import_paths(vec![f.clone()], None);
                        }
                    }
                }
                resp.context_menu(|ui| {
                    if in_col.is_none() && ui.button("Import to Collection").clicked() {
                        app.import_paths(vec![f.clone()], None);
                        ui.close_menu();
                    }
                    if ui.button(crate::ui_browser::REVEAL_FILE).clicked() {
                        if let Err(err) = crate::ui_browser::reveal_path(std::path::Path::new(f)) {
                            app.toast_err(format!("Could not open the file location: {err}"));
                        }
                        ui.close_menu();
                    }
                });
            }
        });
    body.ctx().data_mut(|d| d.insert_temp(sel_key, sel));
}

const DEVICE_COLUMNS: [&str; 9] = [
    "Track Title",
    "Artist",
    "Album",
    "Genre",
    "BPM",
    "Key",
    "Time",
    "Rating",
    "File",
];
const DEVICE_PREFERRED: [f32; 9] = [200.0, 150.0, 150.0, 100.0, 56.0, 46.0, 50.0, 60.0, 360.0];
const DEVICE_MINIMUM: [f32; 9] = [112.0, 74.0, 74.0, 56.0, 44.0, 36.0, 43.0, 58.0, 80.0];

fn device_track_widths(available: f32) -> Vec<f32> {
    let available = available.max(0.0);
    let minimum = DEVICE_MINIMUM.iter().sum::<f32>();
    if available < minimum {
        // Keep right-hand cells visible even in a narrow split pane.
        return DEVICE_MINIMUM
            .iter()
            .map(|width| width * available / minimum)
            .collect();
    }
    fit_track_widths(&DEVICE_PREFERRED, &DEVICE_MINIMUM, available)
}

fn device_line(
    painter: &egui::Painter,
    cell: Rect,
    text: &str,
    font: FontId,
    color: Color32,
) -> bool {
    if !cell.is_positive() || text.is_empty() {
        return false;
    }
    let painter = painter.with_clip_rect(cell);
    let galley = painter.layout_job(one_line_job(text.to_owned(), font, color, cell.width()));
    let elided = galley.elided;
    painter.galley(
        cell.left_center() - vec2(0.0, galley.size().y * 0.5),
        galley,
        color,
    );
    elided
}

fn device_empty_hint(ui: &Ui, area: Rect, hint: &str) {
    let area = area.intersect(ui.clip_rect()).shrink2(vec2(10.0, 0.0));
    if area.is_positive() {
        let line = Rect::from_min_size(area.min + vec2(0.0, 8.0), vec2(area.width(), 20.0));
        device_line(ui.painter(), line.intersect(area), hint, rb(11.5), DIM.c());
    }
}

/// Snapshot only the row keys and selection IDs, not the device's track metadata.
fn device_track_rows(
    lib: &crate::export::usb::DeviceLibrary,
    node: Option<u32>,
    history: Option<u32>,
) -> Vec<(u32, u32)> {
    let entries = match (node, history) {
        (_, Some(id)) => lib
            .histories
            .iter()
            .find(|h| h.id == id)
            .map(|h| h.entries.as_slice()),
        (Some(id), None) => lib
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| n.entries.as_slice()),
        (None, None) => {
            return lib
                .tracks
                .iter()
                .map(|(&key, track)| (key, track.id))
                .collect()
        }
    };
    entries
        .unwrap_or_default()
        .iter()
        .filter_map(|&key| lib.tracks.get(&key).map(|track| (key, track.id)))
        .collect()
}

fn device_list(app: &mut App, ui: &mut Ui, root: &str, node: Option<u32>, history: Option<u32>) {
    if root.is_empty() {
        // Guide users to the next step rather than drawing an inert list.
        // Reference 05: the usual title bar (title, divider, the view-mode icons greyed out).
        let r = ui.max_rect();
        // The bar is the first 26 pt; the four tiles keep their places with #2E2E2E borders
        // (the lit one a dim blue) and #616161 glyphs; the column-menu tile stays in the right
        // strip.
        let bar = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 26.0));
        let p = ui.painter().clone();
        p.rect_filled(bar, 0.0, BG2);
        p.text(
            pos2(bar.min.x + 10.0, bar.center().y),
            Align2::LEFT_CENTER,
            if history.is_some() {
                "Histories"
            } else {
                "Devices"
            },
            rb(TITLE_FONT),
            WHITE.c(),
        );
        p.rect_filled(
            Rect::from_min_max(
                pos2(bar.min.x + 340.0, bar.min.y),
                pos2(bar.min.x + 341.0, bar.max.y),
            ),
            0.0,
            BG,
        );
        let with_art = app.prefs.columns.contains(&Col::Artwork);
        let icons: [(f32, IconFn, bool); 4] = [
            (
                396.0,
                crate::icons_src::bullet_rows4,
                with_art && !app.prefs.artwork_full,
            ),
            (
                358.0,
                crate::icons_src::bullet_rows,
                with_art && app.prefs.artwork_full,
            ),
            (299.0, crate::icons_src::columns3, app.prefs.column_browser),
            (261.0, crate::icons_src::side_pane, app.prefs.sub_browser),
        ];
        for (dx, draw, on) in icons {
            let vr = Rect::from_center_size(pos2(bar.max.x - dx, bar.center().y), vec2(18.0, 18.0));
            p.rect_stroke(
                vr,
                1.5,
                Stroke::new(1.0_f32, if on { hex(0x1B385B) } else { gy(0x2E2E2E) }),
                egui::StrokeKind::Inside,
            );
            draw(&p, vr, gy(0x616161));
        }
        let wide = p.with_clip_rect(ui.ctx().screen_rect());
        let cmr = Rect::from_center_size(
            pos2(ui.ctx().screen_rect().max.x - 12.5, bar.min.y + 14.0),
            vec2(18.0, 18.0),
        );
        wide.rect_filled(cmr, 2.0, BTN);
        crate::icons_src::bullet_rows(&wide, cmr, WHITE.c());
        let hint = if app.devices.is_empty() {
            "No devices connected. Connect a USB drive or SD card to view its library."
        } else {
            "Select a connected device in the sidebar to view its library."
        };
        device_empty_hint(
            ui,
            Rect::from_min_max(pos2(r.min.x, bar.max.y), r.max),
            hint,
        );
        return;
    }
    let Some(dev_index) = app.devices.iter().position(|d| d.root == root) else {
        ui.label("The device is no longer connected.");
        return;
    };
    let dev = &app.devices[dev_index];
    let title = match (node, history, &dev.lib) {
        (_, Some(h), Some(l)) => l
            .histories
            .iter()
            .find(|x| x.id == h)
            .map(|x| x.name.clone())
            .unwrap_or_default(),
        (Some(n), _, Some(l)) => l
            .nodes
            .iter()
            .find(|x| x.id == n)
            .map(|x| x.name.clone())
            .unwrap_or_default(),
        _ if dev.layout == Some(crate::export::usb::DeviceLayout::Mixed) && dev.lib.is_some() => {
            format!("{} — Classic Device Library", dev.name)
        }
        _ if dev.lib.is_some() => format!("{} — All Tracks", dev.name),
        _ => dev.name.clone(),
    };
    let tracks = dev
        .lib
        .as_ref()
        .map(|lib| device_track_rows(lib, node, history))
        .unwrap_or_default();
    let r = ui.max_rect();
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 26.0));
    ui.painter().rect_filled(bar, 0.0, BG2);
    let title = if dev.lib.is_some() {
        format!("{title} ({} Tracks)", tracks.len())
    } else {
        title
    };
    let space = match (dev.free, dev.total) {
        (Some(f), Some(t)) => format!(
            "Available Space {:.1} GB / Total Space {:.1} GB",
            f as f64 / 1e9,
            t as f64 / 1e9
        ),
        _ => String::new(),
    };
    let right = bar.max.x - 12.0;
    let space_galley = ui
        .painter()
        .layout_no_wrap(space.clone(), rb(11.0), DIM.c());
    let space_width = space_galley.size().x.min(bar.width() * 0.45);
    let space_cell =
        Rect::from_min_max(pos2(right - space_width, bar.min.y), pos2(right, bar.max.y));
    let title_cell = Rect::from_min_max(
        pos2(bar.min.x + 10.0, bar.min.y),
        pos2(space_cell.min.x - 8.0, bar.max.y),
    );
    for (id, cell, text, font, color) in [
        ("device_title", title_cell, title, rb(TITLE_FONT), WHITE.c()),
        ("device_space", space_cell, space, rb(11.0), DIM.c()),
    ] {
        if device_line(ui.painter(), cell, &text, font, color) && app.prefs.tooltips {
            ui.interact(cell, ui.id().with(id), Sense::hover())
                .on_hover_text(text);
        }
    }
    let mut body = ui.new_child(
        egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(r.min.x, r.min.y + 27.0), r.max)),
    );
    if dev.lib.is_none() {
        body.add_space(30.0);
        let catalog = dev.catalog_label();
        let blocker = dev.write_blocker.clone();
        let inspect_one = matches!(
            dev.layout,
            Some(
                crate::export::usb::DeviceLayout::OneLibrary
                    | crate::export::usb::DeviceLayout::Mixed
            )
        );
        body.vertical_centered(|ui| {
            ui.strong(catalog);
            ui.label(RichText::new(root).size(11.0).color(DIM));
            if inspect_one {
                app.device_ui.one_inspector.button(ui, root);
            }
            if let Some(reason) = blocker {
                ui.label(RichText::new(reason).color(CAUTION_TX));
                return;
            }
            ui.label("Export a playlist or track to create a classic Device Library here.");
            ui.add_space(6.0);
            if ui.button("Export playlists to this device…").clicked() {
                let r = root.to_string();
                open_export(app, vec![], vec![]);
                app.dialogs.export_root = Some(r);
            }
        });
        return;
    }
    let widths =
        device_track_widths(body.available_width() - 8.0 - body.spacing().scroll.allocated_width());
    let hdr = body
        .allocate_exact_size(vec2(body.available_width(), 14.0), Sense::hover())
        .0;
    body.painter().rect_filled(hdr, 0.0, BG2);
    let mut x = hdr.min.x + 8.0;
    for (label, width) in DEVICE_COLUMNS.iter().zip(&widths) {
        let cell = Rect::from_min_size(
            pos2(x, hdr.min.y),
            vec2((width - 6.0).max(0.0), hdr.height()),
        );
        if device_line(body.painter(), cell, label, rb(TITLE_FONT), WHITE.c()) && app.prefs.tooltips
        {
            body.interact(
                cell,
                body.id().with(("device_column", label)),
                Sense::hover(),
            )
            .on_hover_text(*label);
        }
        x += width;
    }
    if tracks.is_empty() {
        let hint = if history.is_some() {
            "No tracks in this device history. Select another history in the sidebar."
        } else if node.is_some() {
            "This device playlist is empty. Select another playlist or export tracks to this device."
        } else {
            "No tracks on this device yet. Export a playlist or track to add music."
        };
        device_empty_hint(
            &body,
            Rect::from_min_max(pos2(r.min.x, hdr.max.y), r.max),
            hint,
        );
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(&mut body, ROW_H, tracks.len(), |ui, range| {
            for i in range {
                let (key, id) = tracks[i];
                let (rr, row) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                // Borrow just the visible track. End this borrow before a context-menu action
                // can mutate App; the snapshot stores no references into the device library.
                let Some(t) = app
                    .devices
                    .get(dev_index)
                    .filter(|d| d.root == root)
                    .and_then(|d| d.lib.as_ref())
                    .and_then(|lib| lib.tracks.get(&key))
                    .filter(|track| track.id == id)
                else {
                    continue;
                };

                if app.device_ui.sel_root != root {
                    app.device_ui.sel_root = root.to_string();
                    app.device_ui.sel.clear();
                    app.device_ui.anchor = None;
                }
                // Click selects; ⌘ adds or removes one; ⇧ extends from the last clicked row.
                if row.clicked() || (row.secondary_clicked() && !app.device_ui.sel.contains(&t.id))
                {
                    let m = ui.input(|i| i.modifiers);
                    if let Some(anchor) = app
                        .device_ui
                        .anchor
                        .filter(|_| m.shift && !row.secondary_clicked())
                    {
                        let a = anchor.min(tracks.len() - 1);
                        app.device_ui.sel = tracks[a.min(i)..=a.max(i)]
                            .iter()
                            .map(|&(_, id)| id)
                            .collect();
                    } else if m.command && !row.secondary_clicked() {
                        if !app.device_ui.sel.remove(&t.id) {
                            app.device_ui.sel.insert(t.id);
                        }
                        app.device_ui.anchor = Some(i);
                    } else {
                        app.device_ui.sel = [t.id].into();
                        app.device_ui.anchor = Some(i);
                    }
                }
                let selected = app.device_ui.sel.contains(&t.id);
                // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
                let _sel_dark = crate::theme::dark_scope(selected);
                ui.painter().rect_filled(
                    rr,
                    0.0,
                    if selected {
                        ROW_SEL
                    } else if i % 2 == 0 {
                        BG1
                    } else {
                        BG2
                    },
                );
                let vals = [
                    t.title.clone(),
                    t.artist.clone(),
                    t.album.clone(),
                    t.genre.clone(),
                    format!("{:.2}", t.bpm100 as f64 / 100.0),
                    if app.prefs.key_alnum {
                        key_alnum(parse_key(&t.key_name))
                    } else {
                        t.key_name.clone()
                    },
                    fmt_time(t.duration as f64, false),
                    "★".repeat(t.rating as usize),
                    t.file_path.clone(),
                ];
                let mut x = rr.min.x + 8.0;
                for (value, width) in vals.into_iter().zip(&widths) {
                    let cell = Rect::from_min_size(
                        pos2(x, rr.min.y),
                        vec2((width - 6.0).max(0.0), rr.height()),
                    );
                    if device_line(ui.painter(), cell, &value, rb(10.5), TEXT.c())
                        && app.prefs.tooltips
                        && ui.rect_contains_pointer(cell)
                    {
                        row.clone().on_hover_text(value);
                    }
                    x += width;
                }
                drop(_sel_dark);
                row.context_menu(|ui| {
                    let ids: Vec<u32> = app.device_ui.sel.iter().copied().collect();
                    crate::device_ext::device_track_menu(app, ui, root, &ids);
                });
            }
        });
}

// ------------------------------------------------------------------------------------ track list
pub fn col_width(app: &App, c: Col) -> f32 {
    if c == Col::Status {
        // Fixed: three 30 pt cells (reference 10).
        return 90.0;
    }
    app.prefs
        .widths
        .get(c.key_str())
        .copied()
        .unwrap_or(c.width())
}

/// Fit the default layout without mutating preferences or stealing space from pinned columns.
fn fit_track_widths(preferred: &[f32], minimum: &[f32], available: f32) -> Vec<f32> {
    let min_total = minimum.iter().sum::<f32>();
    let preferred_total = preferred.iter().sum::<f32>();
    let scale = ((available - min_total) / (preferred_total - min_total).max(1.0)).clamp(0.0, 1.0);
    preferred
        .iter()
        .zip(minimum)
        .map(|(&want, &min)| min + (want - min) * scale)
        .collect()
}

/// Stock widths can shrink on a laptop, but do not move or hide any columns.
fn track_column_minimum(col: Col, preferred: f32, pinned: bool) -> f32 {
    if pinned {
        return preferred;
    }
    preferred.min(match col {
        Col::Preview => 68.0,
        Col::Artwork => 49.0,
        Col::Title => 120.0,
        Col::Artist => 74.0,
        Col::Album | Col::Genre => 56.0,
        Col::Bpm | Col::Time => 52.0,
        Col::Key => 46.0,
        _ => preferred,
    })
}

fn header_label_bounds(cell: Rect, sorted: bool) -> Rect {
    // Reserve space for the sort indicator and keep the label clear of resize handles.
    let left = cell.min.x + 5.0;
    let right = cell.max.x - if sorted { 20.0 } else { 4.0 };
    Rect::from_min_max(pos2(left, cell.min.y), pos2(right.max(left), cell.max.y))
}

fn one_line_job(
    text: String,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(text, font, color, max_width);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job
}

#[cfg(test)]
mod track_list_layout_tests {
    use super::*;

    #[test]
    fn stock_track_widths_fit_laptop_and_preserve_manual_widths() {
        let cols = crate::app::Prefs::default().columns;
        let preferred: Vec<_> = cols.iter().map(|c| c.width()).collect();
        let min: Vec<_> = cols
            .iter()
            .map(|&c| track_column_minimum(c, c.width(), false))
            .collect();
        for room in [840.0, 1040.0, 1600.0] {
            let fitted = fit_track_widths(&preferred, &min, room);
            assert!(fitted.iter().sum::<f32>() <= room + 0.01);
            assert_eq!(fitted[0], 90.0);
            assert!(fitted
                .iter()
                .zip(&min)
                .all(|(&width, &bound)| width >= bound));
        }
        assert_eq!(fit_track_widths(&preferred, &min, 680.0), min);
        assert_eq!(track_column_minimum(Col::Title, 400.0, true), 400.0);
        assert_eq!(
            fit_track_widths(&[90.0, 400.0], &[90.0, 400.0], 300.0),
            [90.0, 400.0]
        );
    }

    #[test]
    fn export_default_prefers_first_writable_target_but_explains_read_only_fallback() {
        assert_eq!(default_export_target([]), None);
        assert_eq!(
            default_export_target([("read only", false)]),
            Some("read only")
        );
        assert_eq!(
            default_export_target([("read only", false), ("writable", true), ("other", true)]),
            Some("writable")
        );
    }

    #[test]
    fn drop_target_refuses_blocked_device_and_keeps_an_active_export() {
        assert_eq!(device_drop_blocker(None, false), None);
        assert_eq!(
            device_drop_blocker(Some("OneLibrary only"), false),
            Some("OneLibrary only")
        );
        assert!(device_drop_blocker(None, true)
            .unwrap()
            .contains("current export"));
    }

    #[test]
    fn device_tracks_keep_the_file_column_visible_on_a_laptop_and_in_a_split_pane() {
        let left = 8.0;
        let gutter = 12.0;
        for pane_width in [360.0, 720.0, 920.0, 1040.0, 1400.0] {
            let widths = device_track_widths(pane_width - left - gutter);
            assert_eq!(widths.len(), DEVICE_COLUMNS.len());
            assert!(widths.iter().all(|width| *width > 6.0));
            let file_x = left + widths[..widths.len() - 1].iter().sum::<f32>();
            let file_right = file_x + widths[widths.len() - 1];
            assert!(file_x < file_right && file_right <= pane_width - gutter + 0.01);
            if pane_width >= 720.0 {
                assert!(widths
                    .iter()
                    .zip(DEVICE_MINIMUM)
                    .all(|(width, minimum)| *width >= minimum));
            }
        }
        assert_eq!(device_track_widths(0.0), vec![0.0; DEVICE_COLUMNS.len()]);
    }

    #[test]
    fn narrow_sorted_header_ellipsizes_left_of_arrow() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            let cell = Rect::from_min_size(pos2(17.0, 10.0), vec2(49.0, 14.0));
            let label = header_label_bounds(cell, true);
            let arrow_left = cell.max.x - 10.0 - 4.2;
            assert!(label.max.x < arrow_left);
            let galley = ctx.fonts(|f| {
                f.layout_job(one_line_job(
                    "Date Added".to_owned(),
                    FontId::proportional(11.0),
                    Color32::WHITE,
                    label.width(),
                ))
            });
            assert!(galley.elided);
            assert!(galley.size().x <= label.width());
        });
    }
}

pub fn view_title(app: &App) -> String {
    match &app.view {
        View::Collection => "Collection".into(),
        View::Playlist(id) => app.node(*id).map(|n| n.name.clone()).unwrap_or_default(),
        View::Device { .. }
        | View::DeviceHistory { .. }
        | View::Explorer(_)
        | View::Source { .. } => String::new(),
        View::History(id) => app
            .ext
            .histories
            .iter()
            .find(|h| h.id == *id)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| "Histories".into()),
        View::TagList => "Tag List".into(),
        View::Sampler(_) => String::new(),
        View::Matching => format!(
            "Matching — {}",
            app.related_source()
                .and_then(|id| app.track(id))
                .map(|t| t.display_title())
                .unwrap_or_else(|| "load or select a track".into())
        ),
        View::Suggest(k) => format!(
            "{} — {}",
            if *k == 0 {
                "Track Suggestion"
            } else {
                crate::browser_ext::SUGGEST_KINDS[(*k as usize).min(3)]
            },
            app.related_source()
                .and_then(|id| app.track(id))
                .map(|t| t.display_title())
                .unwrap_or_else(|| "load or select a track".into())
        ),
        View::Related => format!(
            "Related Tracks — {}",
            app.related_source()
                .and_then(|id| app.track(id))
                .map(|t| t.display_title())
                .unwrap_or_else(|| "load or select a track".into())
        ),
        View::Category { field, value } => format!(
            "{} › {}",
            ["Date Added", "Genre", "Artist", "Album"][*field as usize % 4],
            if value.is_empty() { "(none)" } else { value }
        ),
    }
}

fn track_scroll_id(ui: &Ui) -> egui::Id {
    // ScrollArea::id_salt hashes the salt before combining it with its parent.
    ui.make_persistent_id(egui::Id::new("vscroll"))
}

pub(crate) fn track_list(app: &mut App, ui: &mut Ui) {
    if matches!(app.view, View::Related | View::Matching | View::Suggest(_))
        && app.related_built_for != app.related_source()
    {
        app.list_dirty = true;
    }
    let had_edit = app.ext.edit.is_some();
    app.ext.edit_drawn = false;
    if app.list_dirty {
        app.rebuild_list();
    }
    let r = ui.max_rect();
    // Title bar: the first 26 pt of the list. References 08/10/11/13/14: the title area is
    // 340 pt wide with a 1 pt divider after it; PLAYER A starts 49 pt further, the four
    // view-mode tiles follow (the group is 253 pt wide), then 20 pt on the search box, which
    // ends 20 pt from the list's edge and is up to 212 pt wide. With less room the group moves
    // left, then the search box narrows to 98 pt, then the title area narrows to 125 pt.
    // The sub-browser's bar has two tiles and a 183 pt search box ending 24 pt from the edge.
    let bar = Rect::from_min_max(r.min, pos2(r.max.x, r.min.y + 26.0));
    let p = ui.painter().with_clip_rect(bar.intersect(ui.clip_rect()));
    p.rect_filled(bar, 0.0, BG2);
    let in_sub = app.ext.in_sub;
    let rx = bar.max.x;
    let (lead, group, tail, smin, smax) = if in_sub {
        (36.0, 55.5, 24.0, 183.0, 216.0)
    } else {
        (49.0, 253.0, 20.0, 98.0, 212.0)
    };
    let title_w = (bar.width() - (lead + group + 20.0 + smin + tail)).clamp(125.0, 340.0);
    let search_w = (bar.width() - title_w - lead - group - 20.0 - tail).clamp(smin, smax);
    let gx = if search_w >= smax {
        rx - tail - smax - 20.0 - group
    } else {
        bar.min.x + title_w + lead
    };
    let path_menu = !in_sub && matches!(app.view, View::Playlist(_));
    let title_clip = Rect::from_min_max(
        bar.min,
        pos2(
            bar.min.x + title_w
                - if path_menu {
                    71.0
                } else if in_sub {
                    22.0
                } else {
                    6.0
                },
            bar.max.y,
        ),
    );
    p.with_clip_rect(title_clip.intersect(ui.clip_rect())).text(
        pos2(bar.min.x + 10.0, bar.center().y),
        Align2::LEFT_CENTER,
        format!("{} ({} Tracks)", view_title(app), app.list.len()),
        rb(TITLE_FONT),
        WHITE.c(),
    );
    p.rect_filled(
        Rect::from_min_max(
            pos2(bar.min.x + title_w, bar.min.y),
            pos2(bar.min.x + title_w + 1.0, bar.max.y),
        ),
        0.0,
        BG,
    );
    if path_menu {
        // Skin brws_list_pathsystem_pulldown (10 x 16, #646464): the folders the playlist is in.
        let ar = Rect::from_center_size(
            pos2(bar.min.x + title_w - 51.0, bar.center().y),
            vec2(10.0, 16.0),
        );
        let aresp = ui.interact(
            ar.expand(4.0),
            ui.id().with("path_pulldown"),
            Sense::click(),
        );
        crate::icons_src::path_pulldown(&p, ar, crate::ui_feel::hl(&aresp, OFF.c(), DIM.c()));
        dropdown(ui, &aresp, "path_pulldown_menu", |ui| {
            crate::ui_browser_ext::path_menu(app, ui)
        });
    }
    if !in_sub {
        // Traffic Light (traffic.rs): a 16 pt high #282828 box 80 pt wide. Its first 63.5 pt
        // switch the feature on and off and name the target; the last 16 pt are a separate
        // pull-down part that picks the target.
        let pa = Rect::from_min_max(pos2(gx, bar.min.y + 5.0), pos2(gx + 80.0, bar.min.y + 21.0));
        let on = app.prefs.traffic.on;
        let target = app.traffic_target();
        let (label, tip_target) = crate::traffic::target_label(target);
        let left = Rect::from_min_max(pa.min, pos2(pa.max.x - 16.5, pa.max.y));
        let right = Rect::from_min_max(pos2(pa.max.x - 16.0, pa.min.y), pa.max);
        crate::traffic::paint_button(&p, left, right, on);
        p.text(
            pos2(pa.min.x + 7.0, pa.center().y),
            Align2::LEFT_CENTER,
            label,
            rb_bold(9.75),
            WHITE.c(),
        );
        {
            let c = pos2(pa.max.x - 8.0, pa.center().y + 0.5);
            p.add(egui::Shape::line(
                vec![
                    c + vec2(-3.6, -1.8),
                    c + vec2(0.0, 1.8),
                    c + vec2(3.6, -1.8),
                ],
                Stroke::new(1.0_f32, WHITE),
            ));
        }
        let tl = ui.interact(
            left.intersect(bar),
            ui.id().with("traffic_on"),
            Sense::click(),
        );
        let tl = if app.prefs.tooltips {
            tl.on_hover_text(format!("{tip_target}\n{}", crate::traffic::TIP_ENABLE))
        } else {
            tl
        };
        if tl.clicked() {
            app.prefs.traffic.on = !on;
            app.save_prefs();
        }
        let par = ui.interact(
            right.intersect(bar),
            ui.id().with("playera"),
            Sense::click(),
        );
        let par = if app.prefs.tooltips {
            par.on_hover_text(crate::traffic::TIP_TARGET)
        } else {
            par
        };
        dropdown(ui, &par, "playera_menu", |ui| {
            for t in app.traffic_targets() {
                if ui
                    .selectable_label(t == target, crate::traffic::target_label(t).0)
                    .clicked()
                {
                    app.set_traffic_target(t);
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        });
    }
    // View-mode icons: track list with artwork, track list without artwork, column browser and
    // sub-browser.
    let with_art = app.prefs.columns.contains(&Col::Artwork);
    let vic: [(f32, IconFn, Option<bool>, &str); 4] = [
        (
            if in_sub { 9.0 } else { 109.0 },
            crate::icons_src::bullet_rows4,
            Some(with_art && !app.prefs.artwork_full),
            "Show the upper part of the artwork.",
        ),
        (
            if in_sub { 46.5 } else { 147.0 },
            crate::icons_src::bullet_rows,
            Some(with_art && app.prefs.artwork_full),
            "Show the entire artwork.",
        ),
        (
            206.0,
            crate::icons_src::columns3,
            Some(app.prefs.column_browser),
            "Column browser",
        ),
        (
            244.0,
            crate::icons_src::side_pane,
            Some(app.prefs.sub_browser),
            "Display sub-browser window.",
        ),
    ];
    for (i, (dx, draw, on, tipt)) in vic.into_iter().enumerate().take(if in_sub { 2 } else { 4 }) {
        // Skins artworkPart / artworkAll / subBrowse: 18 pt tiles, 1.5 pt corners, a 1 pt
        // border that is #646464, or blue when lit; the glyph stays white.
        let vr = Rect::from_center_size(pos2(gx + dx, bar.center().y), vec2(18.0, 18.0));
        if vr.max.x > bar.max.x {
            continue;
        }
        let resp = ui.interact(
            vr,
            ui.id().with(("viewmode", i)),
            if on.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        p.rect_stroke(
            vr,
            1.5,
            Stroke::new(
                1.0_f32,
                if on == Some(true) {
                    TILE_ON.c()
                } else {
                    crate::ui_feel::hl(&resp, OFF.c(), gy(0x8C8C8C))
                },
            ),
            egui::StrokeKind::Inside,
        );
        draw(&p, vr, WHITE.c());
        let resp = if app.prefs.tooltips || on.is_none() {
            resp.on_hover_text(tipt)
        } else {
            resp
        };
        if resp.clicked() && i == 3 {
            crate::ui_browser_ext::set_right_panel(app, if app.prefs.sub_browser { 0 } else { 5 });
        } else if resp.clicked() && i == 2 {
            app.prefs.column_browser = !app.prefs.column_browser;
            app.colbrowse = Default::default();
            app.list_dirty = true;
            app.save_prefs();
        } else if resp.clicked() && i < 2 {
            // The lit mode again hides the Artwork column; the other one shows it that way.
            if on == Some(true) {
                app.prefs.columns.retain(|c| *c != Col::Artwork);
            } else {
                if !with_art {
                    let at = app
                        .prefs
                        .columns
                        .iter()
                        .position(|c| *c == Col::Title)
                        .unwrap_or(0);
                    app.prefs.columns.insert(at, Col::Artwork);
                }
                app.prefs.artwork_full = i == 1;
            }
            app.save_prefs();
        }
    }
    // search box
    let sx0 = gx + group + 20.0;
    let sr = Rect::from_min_max(
        pos2(sx0, bar.min.y + 1.0),
        pos2((sx0 + search_w).min(bar.max.x), bar.max.y - 1.0),
    );
    let sr = if sr.width() < 40.0 {
        Rect::from_min_size(pos2(bar.max.x + 50.0, bar.min.y + 1.0), vec2(60.0, 24.0))
    } else {
        sr
    };
    p.rect_filled(sr, 0.0, BG);
    // Skin searchSelect: a 25 x 14 pt magnifier with its scope triangle, #646464.
    crate::icons_src::search_select(
        &p,
        Rect::from_min_size(pos2(sr.min.x + 9.0, sr.min.y + 5.5), vec2(25.0, 14.0)),
        OFF.c(),
    );
    let scope_btn = ui.interact(
        Rect::from_min_max(sr.min, pos2(sr.min.x + 35.0, sr.max.y)).intersect(bar),
        ui.id().with("search_scope"),
        Sense::click(),
    );
    dropdown(ui, &scope_btn, "search_scope_menu", |ui| {
        for (i, name) in crate::app::SEARCH_SCOPES.iter().enumerate() {
            if ui
                .selectable_label(app.prefs.search_scope as usize == i, *name)
                .clicked()
            {
                app.prefs.search_scope = i as u8;
                app.list_dirty = true;
                app.save_prefs();
            }
        }
    });
    let hint = if app.prefs.search_scope == 0 {
        "Search within this track list".to_string()
    } else {
        format!(
            "Search {}",
            crate::app::SEARCH_SCOPES[app.prefs.search_scope as usize % 8]
        )
    };
    let mut s = app.search.clone();
    let te = ui.put(
        Rect::from_min_max(pos2(sr.min.x + 36.0, sr.min.y), sr.max),
        egui::TextEdit::singleline(&mut s)
            .frame(false)
            .margin(egui::Margin::ZERO)
            .hint_text(RichText::new(hint).color(OFF).size(12.0))
            .vertical_align(egui::Align::Center)
            .font(rb(12.0)),
    );
    let te = te.on_hover_text(SEARCH_SYNTAX);
    if te.changed() {
        app.search = s;
        app.list_dirty = true;
    }
    if !crate::popup_owns_keyboard(app, ui.ctx())
        && app.ext.sub_focus == in_sub
        && (ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F))
            || ui
                .ctx()
                .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("kc_search_focus")))
                .unwrap_or(false))
    {
        te.request_focus();
    }
    // The tile above the right icon strip (skin brows_tagListPalette / playListPalette: 18 pt,
    // 2 pt corners, #282828, centred 12.5 pt into the strip) shows and hides the Playlist
    // Palette. The columns are chosen from a column header's menu.
    if !in_sub {
        let clip = ui.clip_rect();
        ui.set_clip_rect(ui.ctx().screen_rect());
        let cmr = Rect::from_center_size(
            pos2(ui.ctx().screen_rect().max.x - 12.5, bar.min.y + 14.0),
            vec2(18.0, 18.0),
        );
        let cm = ui.interact(cmr, ui.id().with("palette_toggle"), Sense::click());
        ui.painter().rect_filled(
            cmr,
            2.0,
            if app.prefs.palette_open {
                BLUE.c()
            } else {
                crate::ui_feel::hl(&cm, BTN.c(), gy(0x3A3A3A))
            },
        );
        crate::icons_src::bullet_rows(ui.painter(), cmr, WHITE.c());
        ui.set_clip_rect(clip);
        let cm = if app.prefs.tooltips {
            cm.on_hover_text("Show/Hide Playlist Palette")
        } else {
            cm
        };
        if cm.clicked() {
            app.prefs.palette_open = !app.prefs.palette_open;
            app.save_prefs();
        }
    }
    let mut top = bar.max.y;
    if app.filter_open {
        let fr = Rect::from_min_size(pos2(r.min.x, top), vec2(r.width(), 28.0));
        ui.painter().rect_filled(fr, 0.0, BG1);
        let mut fui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(fr.shrink2(vec2(10.0, 3.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        crate::ui_library_ext::filter_bar(app, &mut fui);
        top = fr.max.y;
    }
    if app.prefs.column_browser {
        let cr = Rect::from_min_size(
            pos2(r.min.x, top.max(r.min.y + 27.0)),
            vec2(r.width(), 150.0),
        );
        column_browser(app, ui, cr);
        top = cr.max.y + 4.0;
    }
    let top = top.max(r.min.y + 26.0) - 3.0;
    // Reference 04: the list keeps an 11 pt column on the right for its vertical scroll bar
    // (black track, 6.5 pt #323232 thumb) and a solid horizontal bar along the bottom.
    let vbar_x = r.max.x - 12.0;
    let area = Rect::from_min_max(pos2(r.min.x, top + 4.0), pos2(vbar_x, r.max.y));
    let mut aui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    aui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    aui.spacing_mut().scroll = egui::style::ScrollStyle {
        floating: false,
        bar_width: 8.0,
        bar_inner_margin: 2.0,
        bar_outer_margin: 2.0,
        foreground_color: false,
        dormant_background_opacity: 1.0,
        active_background_opacity: 1.0,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        ..egui::style::ScrollStyle::solid()
    };
    aui.visuals_mut().extreme_bg_color = FIELD.c();
    aui.visuals_mut().widgets.inactive.bg_fill = gy(0x323232);
    aui.visuals_mut().widgets.hovered.bg_fill = gy(0x4A4A4A);
    aui.visuals_mut().widgets.active.bg_fill = gy(0x5A5A5A);
    let mut vstate: Option<(Rect, f32, f32)> = None;
    let cols = app.prefs.columns.clone();
    let mut all_cols = vec![Col::Status];
    all_cols.extend(cols.iter().copied().filter(|c| *c != Col::Status));
    let preferred: Vec<f32> = all_cols.iter().map(|c| col_width(app, *c)).collect();
    // A manually sized column remains the user's size. Only stock widths participate.
    let minimum: Vec<f32> = all_cols
        .iter()
        .zip(&preferred)
        .map(|(&c, &w)| track_column_minimum(c, w, app.prefs.widths.contains_key(c.key_str())))
        .collect();
    // The scrollbar gutter is already outside `area`. Fit to its inner width instead
    // of reserving a second gutter that unnecessarily compresses the date/title columns.
    let effective = fit_track_widths(&preferred, &minimum, (area.width() - 1.0).max(0.0));
    let col_width = |_: &App, c: Col| {
        all_cols
            .iter()
            .position(|&col| col == c)
            .map_or_else(|| c.width(), |i| effective[i])
    };
    let total_w = effective.iter().sum::<f32>();
    let manual = app.is_manual_playlist();
    egui::ScrollArea::horizontal()
        .id_salt("hscroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(&mut aui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            let w = total_w.max(ui.available_width());
            // header: 13.5 pt, #1E1E1E, white 11 pt labels, sort column in blue with an arrow
            let (hr, _) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
            ui.painter().rect_filled(hr, 0.0, BG2);
            let mut x = hr.min.x;
            for c in &all_cols {
                let cw = col_width(app, *c);
                let cr = Rect::from_min_size(pos2(x, hr.min.y), vec2(cw, hr.height()));
                let resp = ui.interact(
                    cr,
                    ui.id().with(("hdr", *c)),
                    if *c == Col::Status {
                        Sense::click()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                // Drag a column header to move the column (drop before/after the header under the
                // pointer).
                let drag_key = egui::Id::new("col_drag");
                if resp.drag_started() && *c != Col::Status {
                    ui.ctx().data_mut(|d| d.insert_temp(drag_key, Some(*c)));
                }
                let dragging: Option<Col> = ui.ctx().data(|d| d.get_temp(drag_key)).flatten();
                if let (Some(dc), Some(pp)) = (dragging, ui.ctx().pointer_latest_pos()) {
                    if dc != *c && *c != Col::Status && cr.contains(pp) {
                        let after = pp.x > cr.center().x;
                        let lx = if after { cr.max.x } else { cr.min.x };
                        let lx = crate::ui_feel::slide_x(ui.id().with("col_drop"), lx);
                        ui.painter().line_segment(
                            [pos2(lx, cr.min.y), pos2(lx, cr.max.y + 4.0)],
                            Stroke::new(2.0_f32, BLUE),
                        );
                        crate::ui_feel::column_guide(ui, lx, cr.max.y, area.max.y, 1.0);
                        if ui.input(|i| i.pointer.any_released()) {
                            let cols = &mut app.prefs.columns;
                            cols.retain(|x| *x != dc);
                            let at = cols
                                .iter()
                                .position(|x| x == c)
                                .map(|i| if after { i + 1 } else { i })
                                .unwrap_or(cols.len());
                            cols.insert(at.min(cols.len()), dc);
                            app.save_prefs();
                            ui.ctx()
                                .data_mut(|d| d.insert_temp::<Option<Col>>(drag_key, None));
                        }
                    }
                }
                if dragging.is_some() && ui.input(|i| i.pointer.any_released()) {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp::<Option<Col>>(drag_key, None));
                }
                let sorted = app.prefs.sort_col == *c;
                if *c == Col::Status {
                    // Skin brows_filter: 10 pt, #969696; the column is two 30 pt halves.
                    // Three 30 pt cells: the Track Filter funnel, the My Tag filter funnel, and the
                    // attribute icons' cell.
                    if !app.ext.in_sub {
                        crate::icons_src::funnel(
                            ui.painter(),
                            pos2(cr.min.x + 15.0, cr.center().y - 1.0),
                            if app.filter_open {
                                TILE_ON.c()
                            } else {
                                DIM.c()
                            },
                        );
                        crate::icons_src::funnel(
                            ui.painter(),
                            pos2(cr.min.x + 45.0, cr.center().y - 1.0),
                            if !app.filter_tags.is_empty() {
                                TILE_ON.c()
                            } else {
                                DIM.c()
                            },
                        );
                    }
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            pos2(cr.min.x + 29.0, cr.min.y),
                            pos2(cr.min.x + 30.0, cr.max.y),
                        ),
                        0.0,
                        BG,
                    );
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            pos2(cr.min.x + 59.0, cr.min.y),
                            pos2(cr.min.x + 60.0, cr.max.y),
                        ),
                        0.0,
                        BG,
                    );
                }
                let label = c.label();
                if !label.is_empty() {
                    let text = header_label_bounds(cr, sorted);
                    let color = if sorted { TILE_ON.c() } else { WHITE.c() };
                    let painter = ui.painter().with_clip_rect(text);
                    let galley = painter.layout_job(one_line_job(
                        label.to_owned(),
                        rb(TITLE_FONT),
                        color,
                        text.width(),
                    ));
                    if galley.elided && app.prefs.tooltips {
                        // The interactive header remains the hover target; no overlapping widget.
                        resp.clone().on_hover_text(label);
                    }
                    painter.galley(
                        text.left_center() - vec2(0.0, galley.size().y * 0.5),
                        galley,
                        color,
                    );
                }
                if sorted {
                    let ac = if label.is_empty() {
                        pos2(cr.min.x + 74.0, cr.center().y)
                    } else {
                        pos2(cr.max.x - 10.0, cr.center().y)
                    };
                    crate::icons_src::sort_arrow(
                        &ui.painter().with_clip_rect(cr),
                        ac,
                        app.prefs.sort_asc,
                        TILE_ON.c(),
                    );
                }
                ui.painter().rect_filled(
                    Rect::from_min_max(pos2(cr.max.x - 1.0, cr.min.y), cr.max),
                    0.0,
                    BG,
                );
                if *c == Col::Status && app.ext.in_sub {
                    x += cw;
                    continue;
                }
                if *c == Col::Status
                    && resp.clicked()
                    && resp
                        .interact_pointer_pos()
                        .map(|pp| pp.x >= cr.min.x + 30.0 && pp.x < cr.min.x + 60.0)
                        .unwrap_or(false)
                {
                    // "Show/Hide My Tag filter": the My Tag window, where a tag is Alt-clicked to
                    // filter by it; with tags already chosen the funnel clears them.
                    if app.filter_tags.is_empty() {
                        crate::ui_browser_ext::set_right_panel(
                            app,
                            if app.prefs.show_mytag { 0 } else { 1 },
                        );
                    } else {
                        app.filter_tags.clear();
                    }
                    app.list_dirty = true;
                    x += cw;
                    continue;
                }
                if *c == Col::Status
                    && crate::ui_edit::attribute_header(
                        app,
                        ui,
                        &resp,
                        Rect::from_min_max(pos2(cr.min.x + 60.0, cr.min.y), cr.max),
                    )
                {
                    x += cw;
                    continue;
                }
                if *c == Col::Status && resp.clicked() {
                    app.filter_open = !app.filter_open;
                    app.list_dirty = true;
                    x += cw;
                    continue;
                }
                if resp.clicked() {
                    if app.prefs.sort_col == *c {
                        app.prefs.sort_asc = !app.prefs.sort_asc;
                    } else {
                        app.prefs.sort_col = *c;
                        app.prefs.sort_asc = !matches!(c, Col::DateAdded | Col::Rating);
                    }
                    app.list_dirty = true;
                    app.save_prefs();
                }
                let c2 = *c;
                resp.context_menu(|ui| {
                    crate::ui_library_ext::header_menu(app, ui, c2);
                });
                // resize handle
                let hr2 = Rect::from_min_max(
                    pos2(cr.max.x - 3.0, cr.min.y),
                    pos2(cr.max.x + 3.0, cr.max.y),
                );
                let h = ui.interact(hr2, ui.id().with(("resize", *c)), Sense::drag());
                if h.hovered() || h.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if h.dragged() {
                    let nw = (cw + ui.input(|i| i.pointer.delta().x)).clamp(24.0, 800.0);
                    app.prefs.widths.insert(c.key(), nw);
                }
                crate::ui_feel::column_guide(
                    ui,
                    cr.max.x - 0.5,
                    cr.min.y,
                    area.max.y,
                    crate::ui_feel::hot(&h),
                );
                if h.drag_stopped() {
                    app.save_prefs();
                }
                x += cw;
            }
            if app.list_dirty {
                app.rebuild_list();
            }
            let n = app.list.len();
            let rh = row_height(app);
            let track_rows_clip = ui.available_rect_before_wrap().intersect(ui.clip_rect());
            let mut sa = egui::ScrollArea::vertical()
                .id_salt("vscroll")
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            let scroll_id = track_scroll_id(ui);
            sa = crate::ui_feel::scroll_anim(ui, sa, scroll_id);
            if let Some(y) = app.list_scroll_to.take() {
                crate::ui_feel::cancel_scroll(scroll_id);
                sa = sa.vertical_scroll_offset(y);
            }
            if app.scroll_to_selected {
                if let Some(i) = app.anchor {
                    let h = ui.available_height();
                    let y = i as f32 * rh;
                    if app.prefs.center_selected {
                        sa = crate::ui_feel::scroll_to(
                            ui,
                            sa,
                            scroll_id,
                            (y - (h - rh) * 0.5).max(0.0),
                        );
                    } else {
                        // Scroll only as far as needed to show the row.
                        let cur = egui::scroll_area::State::load(ui.ctx(), scroll_id)
                            .map(|s| s.offset.y)
                            .unwrap_or(0.0);
                        let view_h = (h - rh).max(rh);
                        if y < cur {
                            sa = crate::ui_feel::scroll_to(ui, sa, scroll_id, y);
                        } else if y + rh > cur + view_h {
                            sa = crate::ui_feel::scroll_to(
                                ui,
                                sa,
                                scroll_id,
                                (y + rh - view_h).max(0.0),
                            );
                        }
                    }
                }
                app.scroll_to_selected = false;
            }
            let mut drop_line: Option<usize> = None;
            app.traffic_now = if app.ext.in_sub {
                Vec::new()
            } else {
                app.traffic_matches()
            };
            let vout = sa.show_rows(ui, rh, n, |ui, range| {
                for i in range {
                    let id = app.list[i];
                    let Some(t) = app.row_track(id) else { continue };
                    let (rr, resp) = ui.allocate_exact_size(vec2(w, rh), Sense::click_and_drag());
                    let sel = app.selected.contains(&id);
                    // (A selected row keeps rekordbox's fixed blue and white text in Light: `ListViewer::findTextColour`.)
                    let light = crate::theme::is_light();
                    let base = if i % 2 == 0 { BG1 } else { BG2 };
                    let bg = if light && sel {
                        ROW_SEL.c()
                    } else {
                        // Two lists or playlist entries may display the same track simultaneously.
                        crate::ui_feel::row_bg(
                            ui,
                            resp.id.with((id, light)),
                            rr,
                            sel,
                            base.c(),
                            ROW_SEL.c(),
                        )
                    };
                    let _sel_dark = crate::theme::dark_scope(sel);
                    let loaded = app.deck.track == Some(id);
                    ui.painter().rect_filled(rr, 0.0, bg);
                    if loaded && !sel {
                        ui.painter().rect_stroke(
                            rr,
                            0.0,
                            Stroke::new(1.0_f32, hex(0x27567A)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let mut x = rr.min.x;
                    for c in &all_cols {
                        let cw = col_width(app, *c);
                        let cr = Rect::from_min_size(pos2(x, rr.min.y), vec2(cw, rr.height()));
                        draw_cell(app, ui, *c, &t, cr, i);
                        x += cw;
                        // Column lines run through the rows: the last point of each column, #323232.
                        ui.painter().rect_filled(
                            Rect::from_min_max(pos2(x - 1.0, rr.min.y), pos2(x, rr.max.y)),
                            0.0,
                            SCROLL,
                        );
                    }
                    // Inline editors and context menus use the window appearance.
                    drop(_sel_dark);
                    // The cell under the pointer.
                    let cell_at = |app: &App, px: f32| -> Option<(Col, Rect)> {
                        let mut x = rr.min.x;
                        for c in &all_cols {
                            let cw = col_width(app, *c);
                            if px >= x && px < x + cw {
                                return Some((
                                    *c,
                                    Rect::from_min_size(pos2(x, rr.min.y), vec2(cw, rr.height())),
                                ));
                            }
                            x += cw;
                        }
                        None
                    };
                    let cell_of = |app: &App, col: Col| -> Option<Rect> {
                        let mut x = rr.min.x;
                        for c in &all_cols {
                            let cw = col_width(app, *c);
                            if *c == col {
                                return Some(Rect::from_min_size(
                                    pos2(x, rr.min.y),
                                    vec2(cw, rr.height()),
                                ));
                            }
                            x += cw;
                        }
                        None
                    };
                    // Quick preview button in the Artwork cell ("Preview : Play/Stop"), shown while the
                    // pointer is over the cell or this track is previewing.
                    let previewing = app.preview_status().map(|s| s.0) == Some(id);
                    let art_btn = cell_of(app, Col::Artwork)
                        .filter(|cr| previewing || ui.rect_contains_pointer(*cr))
                        .map(|cr| {
                            let button = Rect::from_center_size(
                                pos2(cr.min.x + 10.0, cr.center().y),
                                vec2(13.0, 13.0),
                            );
                            (button, cr)
                        });
                    if let Some((b, cell)) = art_btn {
                        // The play/stop disc can be taller than a compact row.
                        let pp = ui.painter().with_clip_rect(cell);
                        pp.circle_filled(b.center(), 6.5, Color32::from_black_alpha(190));
                        pp.circle_stroke(b.center(), 5.8, Stroke::new(1.0_f32, ON_ACCENT));
                        if previewing {
                            pp.rect_filled(
                                Rect::from_center_size(b.center(), vec2(4.2, 4.2)),
                                0.0,
                                ON_ACCENT,
                            );
                        } else {
                            pp.add(egui::Shape::convex_polygon(
                                vec![
                                    b.center() + vec2(-1.8, -3.0),
                                    b.center() + vec2(3.2, 0.0),
                                    b.center() + vec2(-1.8, 3.0),
                                ],
                                ON_ACCENT,
                                Stroke::NONE,
                            ));
                        }
                        if app.prefs.tooltips && ui.rect_contains_pointer(b) {
                            ui.interact(
                                b.intersect(cell),
                                ui.id().with(("pv_tip", i)),
                                Sense::hover(),
                            )
                            .on_hover_text("Preview : Play/Stop");
                        }
                    }
                    // In-place editor of this row's cell.
                    if !app.ext.edit_drawn {
                        if let Some(col) = app
                            .ext
                            .edit
                            .as_ref()
                            .filter(|e| e.track == id)
                            .map(|e| e.col)
                        {
                            match cell_of(app, col) {
                                Some(cr) => crate::ui_library_ext::inline_editor(app, ui, cr),
                                None => app.commit_cell_edit(),
                            }
                        }
                    }
                    let hit = resp
                        .interact_pointer_pos()
                        .and_then(|pp| cell_at(app, pp.x).map(|(c, cr)| (c, cr, pp)));
                    if resp.clicked() {
                        let (cmd, shift) =
                            ui.input(|inp| (inp.modifiers.command, inp.modifiers.shift));
                        let now = ui.input(|inp| inp.time);
                        let was_sole = sel && app.selected.len() == 1;
                        let mut keep_preview = false;
                        if let Some((c, cr, pp)) = hit {
                            match c {
                                Col::Rating => {
                                    let s = (((pp.x - cr.min.x - 6.0) / 16.0).floor() as i32 + 1)
                                        .clamp(0, 5)
                                        as u8;
                                    if let Some(tm) = app.track_mut(id) {
                                        tm.rating = if tm.rating == s { 0 } else { s };
                                    }
                                    app.save_track(id);
                                }
                                // "Waveform Preview": play from the clicked position; a click in the
                                // track already previewing skips to it ("Preview : Skip").
                                Col::Preview => {
                                    let frac = ((pp.x - cr.min.x - 30.0)
                                        / (cr.width() - 35.0).max(1.0))
                                    .clamp(0.0, 1.0)
                                        as f64;
                                    app.preview_play(id, frac);
                                    keep_preview = true;
                                }
                                Col::Artwork
                                    if art_btn
                                        .map(|(b, cell)| b.expand(2.0).intersect(cell).contains(pp))
                                        .unwrap_or(false) =>
                                {
                                    keep_preview = true;
                                    if previewing {
                                        app.preview_stop();
                                    } else {
                                        app.preview_play(id, 0.0);
                                    }
                                }
                                Col::Color => {
                                    app.ext.color_pick = Some((id, pos2(cr.min.x, rr.max.y), now))
                                }
                                // A click on a cell of the row already selected edits it in place
                                // (after the double-click time, so a double-click still loads).
                                // (Preferences > Advanced > Browse > Library Edit "Double-click":
                                // then a double-click edits instead.)
                                c if crate::library_ext::editable(c)
                                    && was_sole
                                    && !cmd
                                    && !shift
                                    && !app.prefs.rb.inline_edit_dblclick =>
                                {
                                    app.ext.edit_pending = Some((id, c, now));
                                }
                                _ => {}
                            }
                        }
                        if !keep_preview {
                            app.preview_stop();
                        }
                        if shift {
                            let a = app.anchor.unwrap_or(i);
                            let (lo, hi) = (a.min(i), a.max(i));
                            app.selected = app.list[lo..=hi].iter().copied().collect();
                        } else if cmd {
                            if !app.selected.insert(id) {
                                app.selected.remove(&id);
                            }
                            app.set_anchor(i);
                        } else {
                            app.selected.clear();
                            app.selected.insert(id);
                            app.set_anchor(i);
                        }
                    }
                    let dbl_edit = resp.double_clicked()
                        && app.prefs.rb.inline_edit_dblclick
                        && hit
                            .map(|h| crate::library_ext::editable(h.0))
                            .unwrap_or(false);
                    if dbl_edit {
                        // Library Edit "Double-click" (`ListViewer::cellClickedWithLeftButton`
                        // 0x100408b50): the cell double-clicked is edited.
                        if let Some((c, _, _)) = hit {
                            app.ext.edit_pending = Some((id, c, ui.input(|inp| inp.time) - 1.0));
                        }
                    } else if resp.double_clicked() {
                        app.ext.edit_pending = None;
                        // rekordbox loads on a double click in EXPORT mode only (traced:
                        // `ListViewer::loadTrackWhenRowDoubleClicked`); in PERFORMANCE a track goes
                        // to a deck by dragging, the right-click menu or a Load key.
                        if !app.performance()
                            && !matches!(
                                hit.map(|h| h.0),
                                Some(Col::Preview | Col::Rating | Col::Color)
                            )
                        {
                            app.preview_stop();
                            app.load_track(id);
                        }
                    }
                    if resp.drag_started() {
                        app.ext.edit_pending = None;
                        if !app.selected.contains(&id) {
                            app.selected.clear();
                            app.selected.insert(id);
                            app.set_anchor(i);
                        }
                        let ids: Vec<i64> = app
                            .list
                            .iter()
                            .copied()
                            .filter(|t| app.selected.contains(t))
                            .collect();
                        app.drag = Some(ids);
                        app.sub_drag = app.ext.in_sub;
                    }
                    if app.drag.is_some()
                        && manual.is_some()
                        && app.sub_drag == app.ext.in_sub
                        && ui.rect_contains_pointer(resp.interact_rect.intersect(track_rows_clip))
                    {
                        if let Some(pp) = ui.ctx().pointer_latest_pos() {
                            let before = pp.y < rr.center().y;
                            drop_line = Some(if before { i } else { i + 1 });
                            let y = if before { rr.min.y } else { rr.max.y };
                            let y = crate::ui_feel::slide_y(ui.id().with("drop_line"), y);
                            ui.painter().line_segment(
                                [pos2(rr.min.x, y), pos2(rr.max.x, y)],
                                Stroke::new(2.0_f32, BLUE),
                            );
                        }
                    }
                    if resp.secondary_clicked() && !app.selected.contains(&id) {
                        app.selected.clear();
                        app.selected.insert(id);
                        app.set_anchor(i);
                    }
                    // "Display the menu when long-pressing a track for 1 second."
                    // (`CustomTableListBox::RowComp::mouseDown` 0x101a2a764 starts a 1000 ms timer.)
                    crate::app_hooks::long_press_menu(app, ui, &resp, id, i);
                    resp.context_menu(|ui| {
                        let sel: Vec<i64> = app
                            .list
                            .iter()
                            .copied()
                            .filter(|t| app.selected.contains(t))
                            .collect();
                        track_menu_items(app, ui, &sel);
                    });
                }
            });
            if n == 0 {
                let hint = if matches!(app.view, View::Collection) && app.tracks.is_empty() {
                    "No tracks yet. Drag music files here to import them."
                } else if !app.search.trim().is_empty() || app.filter_open {
                    "No matching tracks. Try clearing the search or filters."
                } else {
                    "No tracks in this view."
                };
                let hint_rect = vout
                    .inner_rect
                    .intersect(ui.clip_rect())
                    .shrink2(vec2(10.0, 0.0));
                if hint_rect.is_positive() {
                    let painter = ui.painter().with_clip_rect(hint_rect);
                    let galley = painter.layout_job(one_line_job(
                        hint.to_owned(),
                        rb(11.5),
                        DIM.c(),
                        hint_rect.width(),
                    ));
                    let at = hint_rect.left_top() + vec2(0.0, 9.0);
                    if galley.elided {
                        let line = Rect::from_min_size(at, galley.size()).intersect(hint_rect);
                        if line.is_positive() {
                            ui.interact(line, scroll_id.with("empty_hint"), Sense::hover())
                                .on_hover_text(hint);
                        }
                    }
                    painter.galley(at, galley, DIM.c());
                }
            }
            vstate = Some((vout.inner_rect, vout.state.offset.y, vout.content_size.y));
            if !app.ext.in_sub {
                crate::feel_selftest::list_offset_seen(vout.state.offset.y);
            }
            // Reorder inside a playlist (only when sorted by #)
            if let (Some(pl), Some(to), Some(ids)) = (manual, drop_line, app.drag.clone()) {
                if ui.input(|i| i.pointer.any_released())
                    && app.prefs.sort_col == Col::Num
                    && app.prefs.sort_asc
                    && app.search.is_empty()
                {
                    app.move_in_playlist(pl, &ids, to);
                    app.drag = None;
                    app.sub_drag = false;
                }
            }
        });
    // An edit whose row is no longer drawn (scrolled away, list changed) is committed.
    if had_edit && app.ext.edit.is_some() && !app.ext.edit_drawn {
        app.commit_cell_edit();
    }
    // A single click on a selected row's cell becomes an edit once it was not a double-click.
    if let Some((id, c, t0)) = app.ext.edit_pending {
        let now = ui.input(|i| i.time);
        if let Some(wait) = edit_timing::inline_edit_wait(t0, now) {
            ui.ctx().request_repaint_after(wait);
        } else {
            app.ext.edit_pending = None;
            if app.selected.len() == 1 && app.selected.contains(&id) && app.drag.is_none() {
                if let Some(t) = app.track(id) {
                    let text = crate::library_ext::edit_text(t, c, app.prefs.key_alnum);
                    app.ext.edit = Some(crate::library_ext::CellEdit {
                        track: id,
                        col: c,
                        text,
                        focused: false,
                    });
                    // The editor is drawn by the row on the next frame: ask for that frame now.
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    // Keys of the list (not while a text field is being typed in): Esc ends a preview, Delete
    // removes from the Tag List or history shown, and Cut / Copy / Paste move tracks between
    // playlists.
    if !ui.ctx().wants_keyboard_input()
        && !crate::popup_owns_keyboard(app, ui.ctx())
        && app.ext.sub_focus == app.ext.in_sub
    {
        // Select All (Edit menu / Cmd+A) selects every track of the list shown.
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
            app.select_all();
        }
        let (esc, del, copy, cut, paste) = ui.input(|i| {
            let ev = |f: &dyn Fn(&egui::Event) -> bool| i.events.iter().any(f);
            (
                i.key_pressed(egui::Key::Escape),
                (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
                    && i.modifiers.is_none(),
                ev(&|e| matches!(e, egui::Event::Copy)),
                ev(&|e| matches!(e, egui::Event::Cut)),
                ev(&|e| matches!(e, egui::Event::Paste(_))),
            )
        });
        if esc {
            app.preview_stop();
        }
        if del && !app.selected.is_empty() {
            let sel: Vec<i64> = app
                .list
                .iter()
                .copied()
                .filter(|t| app.selected.contains(t))
                .collect();
            match app.view {
                View::TagList => app.tag_list_remove(&sel),
                View::History(h) => app.history_remove_tracks(h, &sel),
                _ => {}
            }
        }
        if copy || cut {
            app.copy_tracks(cut);
        }
        if paste {
            app.paste_tracks();
        }
    }
    // The fixed vertical scroll bar (stays put when the columns scroll sideways).
    if let Some((inner, off, content_h)) = vstate {
        let track = Rect::from_min_max(pos2(vbar_x, area.min.y + 14.0), pos2(r.max.x, inner.max.y));
        let p = ui.painter();
        // The header band runs on over the scroll bar's column.
        p.rect_filled(
            Rect::from_min_max(pos2(vbar_x, area.min.y), pos2(r.max.x, area.min.y + 14.0)),
            0.0,
            BG2,
        );
        p.rect_filled(track, 0.0, gy(0x000000));
        // The square where the two scroll bars meet (10 pt, #323232).
        p.rect_filled(
            Rect::from_min_max(
                pos2(vbar_x + 1.0, r.max.y - 11.0),
                pos2(vbar_x + 11.0, r.max.y - 1.0),
            ),
            0.0,
            SCROLL,
        );
        let view_h = inner.height().max(1.0);
        if content_h > view_h + 0.5 {
            let len = (track.height() * view_h / content_h)
                .max(16.0)
                .min(track.height());
            let max_off = (content_h - view_h).max(1.0);
            let y0 = track.min.y + (track.height() - len) * (off / max_off).clamp(0.0, 1.0);
            let thumb = Rect::from_min_size(pos2(track.min.x + 2.0, y0), vec2(8.0, len));
            let resp = ui.interact(track, ui.id().with("list_vbar"), Sense::click_and_drag());
            p.rect_filled(
                thumb,
                2.0,
                if resp.dragged() {
                    gy(0x5A5A5A)
                } else {
                    crate::ui_feel::hl(&resp, gy(0x323232), gy(0x4A4A4A))
                },
            );
            if resp.dragged() || resp.clicked() {
                if let Some(pp) = resp.interact_pointer_pos() {
                    let f = ((pp.y - track.min.y - len / 2.0) / (track.height() - len).max(1.0))
                        .clamp(0.0, 1.0);
                    app.list_scroll_to = Some(f * max_off);
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    // Files dropped from Finder
    let dropped: Vec<std::path::PathBuf> = if app.ext.in_sub {
        vec![]
    } else {
        ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        })
    };
    if !dropped.is_empty() {
        app.import_paths(dropped, app.is_manual_playlist());
    }
}

/// Column browser: Genre, Artist and Album lists; each choice narrows the columns to its
/// right and the track list.
fn column_browser(app: &mut App, ui: &mut Ui, r: Rect) {
    if app.list_dirty {
        app.rebuild_list();
    }
    ui.painter().rect_filled(r, 0.0, BG1);
    let w = r.width() / 3.0;
    for (i, name) in ["Genre", "Artist", "Album"].iter().enumerate() {
        let cr = Rect::from_min_size(pos2(r.min.x + w * i as f32, r.min.y), vec2(w, r.height()));
        if i > 0 {
            ui.painter().line_segment(
                [pos2(cr.min.x, cr.min.y), pos2(cr.min.x, cr.max.y)],
                Stroke::new(1.0_f32, BG),
            );
        }
        let hr = Rect::from_min_size(cr.min, vec2(w, 14.0));
        ui.painter().rect_filled(hr, 0.0, BG2);
        ui.painter().text(
            pos2(hr.min.x + 6.0, hr.center().y),
            Align2::LEFT_CENTER,
            *name,
            rb(11.0),
            WHITE.c(),
        );
        let body = Rect::from_min_max(
            pos2(cr.min.x + 1.0, hr.max.y),
            pos2(cr.max.x - 1.0, cr.max.y),
        );
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body));
        bui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let values = app.colbrowse_values[i].clone();
        let total: usize = values.iter().map(|v| v.1).sum();
        let mut pick: Option<Option<String>> = None;
        egui::ScrollArea::vertical()
            .id_salt(("colbrowse", i))
            .auto_shrink([false, false])
            .show(&mut bui, |ui| {
                let mut row = |ui: &mut Ui, label: String, val: Option<String>| {
                    let (rr, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::click());
                    let on = app.colbrowse[i] == val;
                    if on {
                        ui.painter().rect_filled(rr, 0.0, BLUE);
                    } else if let Some(c) = crate::ui_feel::hover_fill(&resp, BG2) {
                        ui.painter().rect_filled(rr, 0.0, c);
                    }
                    ui.painter().text(
                        pos2(rr.min.x + 6.0, rr.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        rb(11.0),
                        if on { WHITE.c() } else { TEXT.c() },
                    );
                    if resp.clicked() {
                        pick = Some(val);
                    }
                };
                row(ui, format!("All ({total})"), None);
                for (v, n) in values {
                    let label = if v.is_empty() {
                        format!("(No {}) ({n})", name.to_lowercase())
                    } else {
                        format!("{v} ({n})")
                    };
                    row(ui, label, Some(v));
                }
            });
        if let Some(val) = pick {
            app.colbrowse[i] = val;
            for j in i + 1..3 {
                app.colbrowse[j] = None;
            }
            app.list_dirty = true;
        }
    }
}

/// Track list row height: Preferences > View > Browse font size and line space.
pub fn row_height(app: &App) -> f32 {
    let h = ROW_H
        + app.prefs.browse_font.min(4) as f32 * 1.5
        + app.prefs.browse_line.min(4) as f32 * 2.5;
    // "Show the entire artwork.": rows tall enough for a square picture.
    if app.prefs.artwork_full && app.prefs.columns.contains(&Col::Artwork) {
        h.max(34.0)
    } else {
        h
    }
}

/// Track list text font (Preferences > View > Browse).
pub fn list_font(app: &App) -> FontId {
    let size = 10.5 + app.prefs.browse_font.min(4) as f32 * 1.0;
    if app.prefs.browse_bold {
        rb_bold(size)
    } else {
        rb(size)
    }
}

/// Preview-cell bars, already placed where the cell was last drawn.
struct PreviewMesh {
    /// Hash of the preview data the bars were built from.
    stamp: u64,
    mesh: Arc<egui::Mesh>,
    /// The offset `mesh` is translated by (the bars are built at the origin).
    at: egui::Vec2,
}

thread_local! {
    /// Preview-cell bars by (track, columns, height, colour mode).
    static PREVIEW_MESHES: std::cell::RefCell<HashMap<(i64, usize, u32, u8), PreviewMesh>> = std::cell::RefCell::new(HashMap::new());
}

/// The cached bars for `key` at `at`, if they were built from preview data `stamp`. A row that
/// has not moved shares the cached mesh with the painter. Translate a moved mesh in place
/// when the cache is its sole owner. Copy on write when a paint command still uses it.
fn cached_preview_mesh(
    cache: &mut HashMap<(i64, usize, u32, u8), PreviewMesh>,
    key: (i64, usize, u32, u8),
    stamp: u64,
    at: egui::Vec2,
) -> Option<Arc<egui::Mesh>> {
    let e = cache.get_mut(&key).filter(|e| e.stamp == stamp)?;
    if e.at != at {
        Arc::make_mut(&mut e.mesh).translate(at - e.at);
        e.at = at;
    }
    Some(Arc::clone(&e.mesh))
}

#[cfg(test)]
mod preview_mesh_cache_tests {
    use super::*;

    fn cache_with_one(at: egui::Vec2) -> HashMap<(i64, usize, u32, u8), PreviewMesh> {
        let mut bars = crate::ui_kit::Bars::new();
        bars.column(0.5, -4.0, 0.0, Color32::WHITE);
        let mut mesh = bars.into_mesh();
        mesh.translate(at);
        HashMap::from([(
            (7, 10, 0, 0),
            PreviewMesh {
                stamp: 1,
                mesh: Arc::new(mesh),
                at,
            },
        )])
    }

    #[test]
    fn a_still_row_shares_the_mesh_and_a_moved_row_lands_where_a_fresh_build_would() {
        let key = (7, 10, 0, 0);
        let mut cache = cache_with_one(vec2(30.0, 100.0));
        let first = cached_preview_mesh(&mut cache, key, 1, vec2(30.0, 100.0)).unwrap();
        let again = cached_preview_mesh(&mut cache, key, 1, vec2(30.0, 100.0)).unwrap();
        assert!(
            Arc::ptr_eq(&first, &again),
            "an unmoved row must not copy its mesh"
        );

        // An earlier draw still holds the mesh, so moving preserves its old position.
        let moved = cached_preview_mesh(&mut cache, key, 1, vec2(30.0, 115.5)).unwrap();
        assert!(!Arc::ptr_eq(&first, &moved));
        assert_eq!(
            first.vertices[0].pos,
            cache_with_one(vec2(30.0, 100.0))[&key].mesh.vertices[0].pos
        );
        let fresh = cache_with_one(vec2(30.0, 115.5));
        let expected: Vec<_> = fresh[&key].mesh.vertices.iter().map(|v| v.pos).collect();
        assert_eq!(
            moved.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
            expected
        );

        // With no other reference left, a move happens in place.
        drop((first, again));
        let ptr = Arc::as_ptr(&moved);
        drop(moved);
        let back = cached_preview_mesh(&mut cache, key, 1, vec2(30.0, 100.0)).unwrap();
        assert_eq!(Arc::as_ptr(&back), ptr);

        // Different preview data is a miss, so the caller rebuilds.
        assert!(cached_preview_mesh(&mut cache, key, 2, vec2(30.0, 100.0)).is_none());
    }
}

pub(crate) fn draw_cell(app: &mut App, ui: &mut Ui, c: Col, t: &Track, r: Rect, row: usize) {
    let p = ui.painter().with_clip_rect(r.shrink2(vec2(3.0, 0.0)));
    let text_pos = |right: bool| {
        if right {
            pos2(r.max.x - 4.5, r.center().y)
        } else {
            pos2(r.min.x + 5.0, r.center().y)
        }
    };
    let font = list_font(app);
    let col = if t.missing { CAUTION_TX } else { TEXT.c() };
    let txt = |s: String| {
        let right = c.right_aligned();
        let galley = p.layout_job(one_line_job(
            s.clone(),
            font.clone(),
            col,
            (r.width() - 10.0).max(1.0),
        ));
        if galley.elided && app.prefs.tooltips && ui.rect_contains_pointer(r) {
            ui.interact(
                r,
                ui.id().with(("elided_track", t.id, c, row)),
                Sense::hover(),
            )
            .on_hover_text(s);
        }
        let anchor = if right {
            Align2::RIGHT_CENTER
        } else {
            Align2::LEFT_CENTER
        };
        let origin = anchor.anchor_size(text_pos(right), galley.size()).min;
        p.galley(origin, galley, col);
    };
    match c {
        Col::Num => {
            // Track Order: the track's stored position in the playlist, whatever the sort.
            // Left-aligned 5.5 pt in, as in reference 04.
            let n = app.ext.list_num.get(row).copied().unwrap_or(row + 1);
            p.text(
                pos2(r.min.x + 5.5, r.center().y),
                Align2::LEFT_CENTER,
                n.to_string(),
                font.clone(),
                col,
            );
        }
        Col::Status => crate::ui_library_ext::status_cell(app, ui, t, r),
        Col::Preview => {
            // Reference 01: the cell is a darker box (black on the dark rows, #191919 on the
            // light ones) with 1 pt of the row above and below it; the waveform starts 30 pt
            // in, ends 5 pt before the column's line and stands on a base 2.5 pt above the
            // row's foot, at most 9 pt high.
            let (x0, x1) = (r.min.x + 30.0, r.max.x - 5.0);
            if r.width() > 40.0 {
                ui.painter().with_clip_rect(r).rect_filled(
                    Rect::from_min_max(
                        pos2(r.min.x + 1.0, r.min.y + 1.0),
                        pos2(r.max.x - 1.0, r.max.y - 1.0),
                    ),
                    0.0,
                    if row % 2 == 0 { BG.c() } else { gy(0x191919) },
                );
            }
            if let Some(pv) = app.previews.get(&t.id) {
                let n = (x1 - x0).max(1.0) as usize;
                // The bars of one cell depend only on the stored preview, the cell's size and the
                // colour mode. Cache the mesh at the cell's last drawn position.
                let hh = (r.height() - 6.0).max(4.0);
                let wave_color = app.prefs.wave_color;
                let stamp = pv.iter().fold(0xcbf29ce484222325u64, |h, b| {
                    (h ^ *b as u64).wrapping_mul(0x100000001b3)
                });
                let key = (t.id, n, hh.to_bits(), wave_color);
                let at = vec2(x0, r.max.y - 2.5);
                let mesh = PREVIEW_MESHES.with(|c| {
                    let mut c = c.borrow_mut();
                    if let Some(m) = cached_preview_mesh(&mut c, key, stamp, at) {
                        return m;
                    }
                    // Convert the peaks of each current column or reuse legacy display levels.
                    let src = WavePreview::read(pv)
                        .map(WavePreview::display_columns)
                        .unwrap_or_default();
                    let len = src.len().max(1);
                    let cols: Vec<[u8; 4]> = (0..n)
                        .map(|i| {
                            let a = i * len / n;
                            let b = ((i + 1) * len / n).max(a + 1).min(len);
                            // Mostly the mean of the columns under each pixel, which keeps the
                            // track's shape (the maximum alone flattens loud music into a solid
                            // block), with some of the maximum so single hits still stand out.
                            let part = src.get(a..b).unwrap_or(&[]);
                            let mut m = [0u8; 4];
                            for k in 0..4 {
                                let mean = part.iter().map(|f| f[k] as f32).sum::<f32>()
                                    / part.len().max(1) as f32;
                                let peak = part.iter().map(|f| f[k]).max().unwrap_or(0) as f32;
                                m[k] = (0.6 * mean + 0.4 * peak) as u8;
                            }
                            m
                        })
                        .collect();
                    let base = 0.0_f32;
                    let mut bars = crate::ui_kit::Bars::new();
                    for (k, v) in cols.iter().enumerate() {
                        let x = k as f32 + 0.5;
                        if wave_color == 2 {
                            // 3Band, as rekordbox's preview stacks it (reference 02): the low band
                            // stands on the base in blue, the mid band sits on top of it in orange
                            // and the highs on top of that in white. Display levels carry the
                            // gains 1 / 1.5 / 2.6, taken out again here.
                            let f = |b: u8, g: f32| b as f32 / 255.0 / g;
                            let mut y = base;
                            for (h, cc) in [
                                (f(v[1], 1.0) * 0.46, WAVE_LOW),
                                (f(v[2], 1.5) * 0.40, WAVE_MID),
                                (f(v[3], 2.6) * 0.75, WAVE_HIGH),
                            ] {
                                let top = y - h * hh;
                                if h > 0.0 {
                                    bars.column(x, top, y, cc);
                                }
                                y = top;
                            }
                        } else {
                            for (h, cc) in crate::ui_player::wave_bars(wave_color, *v) {
                                bars.column(x, base, base - h * hh, cc);
                            }
                        }
                    }
                    let mut m = bars.into_mesh();
                    m.translate(at);
                    let m = Arc::new(m);
                    if c.len() > 4096 {
                        c.clear();
                    }
                    c.insert(
                        key,
                        PreviewMesh {
                            stamp,
                            mesh: Arc::clone(&m),
                            at,
                        },
                    );
                    m
                });
                if !mesh.is_empty() {
                    p.add(egui::Shape::mesh(mesh));
                }
                // Hot cue letters at their positions (as the original's preview shows them).
                if let Some(hc) = app
                    .hot_positions
                    .get(&t.id)
                    .filter(|_| app.prefs.cue_markers_on_preview)
                {
                    let dur = t.duration.max(0.001);
                    for (start, slot, color) in hc {
                        // A 7 pt square straddling the cue's position, its letter dark.
                        let x = x0 + (*start / dur) as f32 * n as f32;
                        let cr = Rect::from_min_size(pos2(x - 3.0, r.min.y + 4.0), vec2(7.0, 7.0));
                        p.rect_filled(cr, 0.0, hotcue_color(*color));
                        p.text(
                            cr.center() + vec2(0.0, 0.3),
                            Align2::CENTER_CENTER,
                            ((b'A' + *slot as u8) as char).to_string(),
                            rb_bold(7.5),
                            gy(0x1E1E1E),
                        );
                    }
                }
            }
            // Preview playback: the playhead moves across the cell (a pulsing bar while the
            // file is being read).
            if let Some((pid, frac)) = app.preview_status() {
                if pid == t.id {
                    match frac {
                        Some(f) => {
                            let x = x0 + f as f32 * (x1 - x0);
                            p.rect_filled(
                                Rect::from_min_max(pos2(x0, r.min.y + 1.0), pos2(x, r.max.y - 1.0)),
                                0.0,
                                Color32::from_black_alpha(110),
                            );
                            p.line_segment(
                                [pos2(x, r.min.y), pos2(x, r.max.y)],
                                Stroke::new(1.5_f32, WHITE),
                            );
                        }
                        None => {
                            let a = (app.ctx.input(|i| i.time) * 6.0).sin() as f32 * 0.5 + 0.5;
                            p.rect_filled(
                                Rect::from_min_size(pos2(x0, r.max.y - 3.0), vec2(x1 - x0, 2.0)),
                                0.0,
                                WHITE.gamma_multiply(0.3 + 0.6 * a),
                            );
                        }
                    }
                }
            }
        }
        Col::Artwork => {
            if let Some(tex) = crate::ui_feel::list_artwork(app, &t.artwork) {
                let tint = crate::ui_feel::art_tint(&t.artwork);
                let cell = r.shrink2(vec2(0.0, 0.5));
                if app.prefs.artwork_full {
                    // "Show the entire artwork.": the whole picture, square, in a taller row.
                    let s = cell.height().min(cell.width());
                    p.image(
                        tex.id(),
                        Rect::from_center_size(cell.center(), vec2(s, s)),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        tint,
                    );
                } else {
                    // "Show the upper part of the artwork.": the cell's width of the picture, from
                    // its top edge down.
                    let band = (cell.height() / cell.width()).min(1.0);
                    p.image(
                        tex.id(),
                        cell,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, band)),
                        tint,
                    );
                }
            }
        }
        Col::Title => txt(t.display_title()),
        Col::Artist => txt(t.artist.clone()),
        Col::Album => txt(t.album.clone()),
        Col::Genre => txt(t.genre.clone()),
        Col::Bpm => txt(if t.bpm > 0.0 {
            format!("{:.2}", t.bpm)
        } else {
            String::new()
        }),
        Col::Rating => {
            for s in 1..=5u8 {
                // Skins rating_on / rating_off: 12 x 11 pt stars on a 16 pt pitch, the first centred 14 pt in.
                crate::icons_src::star(
                    &p,
                    pos2(r.min.x + 14.0 + (s - 1) as f32 * 16.0, r.center().y),
                    t.rating >= s,
                    TEXT.c(),
                );
            }
        }
        Col::Time => txt(if t.duration > 0.0 {
            fmt_time(t.duration, false)
        } else {
            String::new()
        }),
        Col::Key => {
            // Traffic Light: a matching key stands black on a green cell that leaves 1 pt of
            // the row above and below it.
            if !app.ext.in_sub && !app.traffic_now.is_empty() && app.traffic_now.contains(&t.key) {
                ui.painter().with_clip_rect(r).rect_filled(
                    Rect::from_min_max(
                        pos2(r.min.x, r.min.y + 1.0),
                        pos2(r.max.x - 1.0, r.max.y - 1.0),
                    ),
                    0.0,
                    Color32::from_rgb(0x00, 0xFF, 0x00),
                );
                p.text(
                    text_pos(false),
                    Align2::LEFT_CENTER,
                    t.key_label(app.prefs.key_alnum),
                    font.clone(),
                    Color32::BLACK,
                );
            } else {
                txt(t.key_label(app.prefs.key_alnum))
            }
        }
        Col::DateAdded => txt(t.date_added.get(..10).unwrap_or(&t.date_added).to_string()),
        Col::Color => {
            if t.color > 0 {
                p.rect_filled(
                    Rect::from_center_size(r.center(), vec2(12.0, 8.0)),
                    1.0,
                    label_color(t.color),
                );
            }
        }
        Col::Comments => txt(t.comment.clone()),
        Col::Label => txt(t.label.clone()),
        Col::Remixer => txt(t.remixer.clone()),
        Col::OriginalArtist => txt(t.original_artist.clone()),
        Col::Composer => txt(t.composer.clone()),
        Col::Year => txt(if t.year > 0 {
            t.year.to_string()
        } else {
            String::new()
        }),
        Col::Bitrate => txt(if t.bitrate > 0 {
            format!("{} Kbps", t.bitrate)
        } else {
            String::new()
        }),
        Col::SampleRate => txt(if t.sample_rate > 0 {
            format!("{:.1} kHz", t.sample_rate as f64 / 1000.0)
        } else {
            String::new()
        }),
        Col::FileType => txt(t.file_type.to_uppercase()),
        Col::Size => txt(format!("{:.1} MB", t.file_size as f64 / 1e6)),
        Col::Location => txt(t.path.clone()),
        Col::FileName => txt(t.file_name()),
        Col::PlayCount => txt(t.play_count.to_string()),
        Col::MixName => txt(t.mix_name.clone()),
        Col::TrackNumber => txt(if t.track_no > 0 {
            t.track_no.to_string()
        } else {
            String::new()
        }),
        Col::MyTag => txt(app.tag_text(t.id)),
        Col::ReleaseDate => txt(t.release_date.clone()),
        Col::AlbumArtist => txt(t.album_artist.clone()),
        Col::DiscNumber => txt(if t.disc_no > 0 {
            t.disc_no.to_string()
        } else {
            String::new()
        }),
        Col::Bitdepth => txt(if t.bit_depth > 0 {
            format!("{} bit", t.bit_depth)
        } else {
            String::new()
        }),
        Col::Grouping => txt(t.grouping.clone()),
        Col::Lyricist => txt(t.lyricist.clone()),
        Col::Message => txt(t.message.clone()),
        Col::HotCue => {
            let n = app.cue_counts.get(&t.id).map(|c| c.0).unwrap_or(0);
            txt(if n > 0 { format!("{n}") } else { String::new() });
        }
        Col::DateCreated => txt(t
            .date_created
            .get(..10)
            .unwrap_or(&t.date_created)
            .to_string()),
    }
}

pub fn track_menu_items(app: &mut App, ui: &mut Ui, sel: &[i64]) {
    crate::ui_library_ext::track_menu(app, ui, sel);
}

#[cfg(test)]
mod collection_render_tests {
    use super::*;

    #[test]
    fn device_track_rows_preserve_device_order_duplicates_and_selection_ids() {
        use crate::export::usb::{DevHistory, DevNode, DevTrack, DeviceLibrary};
        let lib = DeviceLibrary {
            tracks: [
                (
                    2,
                    DevTrack {
                        id: 2,
                        ..Default::default()
                    },
                ),
                (
                    5,
                    DevTrack {
                        id: 50,
                        ..Default::default()
                    },
                ),
            ]
            .into(),
            nodes: vec![DevNode {
                id: 1,
                entries: vec![5, 99, 2, 5],
                ..Default::default()
            }],
            histories: vec![DevHistory {
                id: 1,
                entries: vec![2, 5, 2],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(device_track_rows(&lib, None, None), [(2, 2), (5, 50)]);
        assert_eq!(
            device_track_rows(&lib, Some(1), None),
            [(5, 50), (2, 2), (5, 50)]
        );
        assert_eq!(
            device_track_rows(&lib, Some(1), Some(1)),
            [(2, 2), (5, 50), (2, 2)]
        );
        assert!(device_track_rows(&lib, Some(1), Some(99)).is_empty());
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        ctx
    }

    fn input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 240.0))),
            ..Default::default()
        }
    }

    #[test]
    fn scrolled_playlist_drop_targets_exclude_the_toolbar_and_partial_row_edges() {
        let ctx = context();
        for _ in 0..2 {
            let _ = ctx.run(input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (toolbar, _) = ui.allocate_exact_size(vec2(220.0, 24.0), Sense::hover());
                    let area = ui.available_rect_before_wrap();
                    ui.set_clip_rect(ui.clip_rect().intersect(area));
                    let mut rows = Vec::new();
                    let mut targets = Vec::new();
                    let scroll = egui::ScrollArea::vertical()
                        .vertical_scroll_offset(156.0)
                        .max_height(89.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for id in 0..32 {
                                let response = tree_row(
                                    ui,
                                    1,
                                    "Playlist",
                                    None,
                                    false,
                                    TreeIcon::Playlist,
                                    15.0,
                                );
                                rows.push(response.rect);
                                register_drop_target(ui, &mut targets, response.rect, id);
                            }
                        });
                    let toolbar_point = toolbar.center();
                    assert!(
                        rows.iter().any(|r| r.contains(toolbar_point)),
                        "a raw offscreen row overlaps the toolbar"
                    );
                    assert!(!targets.iter().any(|(r, _)| r.contains(toolbar_point)));
                    assert!(targets.len() < rows.len());
                    let (first, id) = targets[0];
                    let whole = rows[id as usize];
                    assert!(
                        first.top() > whole.top(),
                        "the first row is partially scrolled out"
                    );
                    assert_eq!(first.top(), scroll.inner_rect.top());
                    assert!(targets
                        .iter()
                        .any(|(r, target)| *target == id && r.contains(first.center())));
                    assert!(!targets
                        .iter()
                        .any(|(r, _)| r.contains(pos2(first.center().x, first.top() - 1.0))));
                });
            });
        }
    }

    #[test]
    fn tree_and_track_offsets_follow_the_browser_between_windows() {
        let ctx = context();
        let library = egui::ViewportId::from_hash_of("recordbox_library");
        let frame = |viewport_id, set: Option<[f32; 5]>| {
            let mut raw = egui::RawInput {
                viewport_id,
                ..input()
            };
            raw.viewports.entry(library).or_default();
            let mut offsets = [0.0; 5];
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |panel| {
                    let mut browser = browser_ui(panel);
                    let mut tree = egui::ScrollArea::vertical().max_height(45.0);
                    if let Some(values) = set {
                        tree = tree.vertical_scroll_offset(values[0]);
                    }
                    offsets[0] = tree
                        .show(&mut browser, |ui| ui.set_min_height(4000.0))
                        .state
                        .offset
                        .y;
                    for (index, name) in [(1, "main_list"), (3, "sub_list")] {
                        let mut pane = browser.new_child(egui::UiBuilder::new().id_salt(name));
                        let mut horizontal = egui::ScrollArea::horizontal().id_salt("hscroll");
                        let mut vertical = egui::ScrollArea::vertical()
                            .id_salt("vscroll")
                            .max_height(45.0);
                        if let Some(values) = set {
                            horizontal = horizontal.horizontal_scroll_offset(values[index]);
                            vertical = vertical.vertical_scroll_offset(values[index + 1]);
                        }
                        let tracks = horizontal.show(&mut pane, |ui| {
                            ui.set_min_width(1500.0);
                            let expected_id = track_scroll_id(ui);
                            let output = vertical.show(ui, |ui| ui.set_min_height(4000.0));
                            assert_eq!(output.id, expected_id);
                            output.state.offset.y
                        });
                        offsets[index] = tracks.state.offset.x;
                        offsets[index + 1] = tracks.inner;
                    }
                });
            });
            offsets
        };
        let first = [108.0, 126.0, 977.0, 48.0, 313.0];
        let second = [212.0, 58.0, 512.0, 152.0, 863.0];
        assert_eq!(frame(egui::ViewportId::ROOT, Some(first)), first);
        assert_eq!(frame(library, None), first);
        assert_eq!(frame(library, Some(second)), second);
        assert_eq!(frame(egui::ViewportId::ROOT, None), second);
    }

    /// The former row path, including offscreen painting/text layout. Keep this
    /// independent of collection_row's visibility shortcut for parity and CPU reports.
    fn original_collection_row(
        ui: &mut Ui,
        text: &str,
        arrow: Option<bool>,
        indent: f32,
        count: Option<usize>,
        selected: bool,
        pitch: f32,
    ) -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), pitch), Sense::click());
        paint_collection_row(ui, rect, &response, text, arrow, indent, count, selected);
        response
    }

    #[test]
    fn collection_leaf_culling_preserves_visible_shapes_layout_and_ids() {
        let rows: Vec<_> = (0..200)
            .map(|i| {
                (
                    if i == 0 {
                        String::new()
                    } else {
                        format!("Artist {i:03}")
                    },
                    i + 1,
                )
            })
            .collect();
        for offset in [0.0, 19.0, 400.0, 3000.0] {
            let ctx = context();
            let render = |culled: bool| {
                let mut tail = None;
                let output = ctx.run(input(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical().vertical_scroll_offset(offset).auto_shrink([false, false]).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            collection_row(ui, "All", None, 0.0, None, false, 17.0);
                            collection_row(ui, "Artist", Some(true), 0.0, None, false, 18.0);
                            let view = View::Category { field: 2, value: "Artist 025".into() };
                            if culled {
                                collection_leaves(ui, 2, &rows, &view);
                            } else {
                                for (value, count) in &rows {
                                    let selected = matches!(&view, View::Category { value: v, .. } if v == value);
                                    original_collection_row(ui, if value.is_empty() { "(none)" } else { value }, None, 14.0, Some(*count), selected, 16.0);
                                }
                            }
                            let response = collection_row(ui, "Album", Some(false), 0.0, None, false, 18.0);
                            tail = Some((response.id, response.rect, ui.min_rect()));
                        });
                    });
                });
                let visible: Vec<_> = output
                    .shapes
                    .into_iter()
                    .filter(|s| s.shape.visual_bounding_rect().intersects(s.clip_rect))
                    .collect();
                (tail.unwrap(), visible)
            };
            // Settle the ScrollArea geometry and warm the font atlas before comparing.
            render(false);
            render(false);
            let original = render(false);
            let optimized = render(true);
            assert_eq!(
                original.0, optimized.0,
                "layout and the following header's ID at scroll offset {offset}"
            );
            assert_eq!(
                original.1, optimized.1,
                "visible labels, counts, selection and clipping at offset {offset}"
            );
        }
    }

    #[test]
    fn collection_offscreen_rows_keep_tab_order_and_keyboard_focus() {
        let ctx = context();
        let rows: Vec<_> = (0..200).map(|i| (format!("Artist {i:03}"), 1)).collect();
        let frame = |optimized: bool, raw: egui::RawInput| {
            let mut leaves = vec![];
            let mut tail = None;
            let output = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            collection_row(ui, "All", None, 0.0, None, false, 17.0);
                            collection_row(ui, "Artist", Some(true), 0.0, None, false, 18.0);
                            if optimized {
                                collection_leaves(ui, 2, &rows, &View::Collection);
                            } else {
                                for (value, count) in &rows {
                                    let response = original_collection_row(
                                        ui,
                                        value,
                                        None,
                                        14.0,
                                        Some(*count),
                                        false,
                                        16.0,
                                    );
                                    leaves.push((response.id, ui.is_rect_visible(response.rect)));
                                }
                            }
                            tail = Some(
                                collection_row(ui, "Album", Some(false), 0.0, None, false, 18.0).id,
                            );
                        });
                });
            });
            std::hint::black_box(output);
            (leaves, tail.unwrap())
        };
        let tab = |shift| {
            let mut raw = input();
            let modifiers = egui::Modifiers {
                shift,
                ..Default::default()
            };
            raw.modifiers = modifiers;
            for pressed in [true, false] {
                raw.events.push(egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                });
            }
            raw
        };
        frame(false, input());
        let (leaves, tail) = frame(false, input());
        let last_visible = leaves.iter().rposition(|(_, visible)| *visible).unwrap();
        assert!(last_visible + 1 < leaves.len() && !leaves[last_visible + 1].1);

        // Tab must enter the next leaf even when it lies just outside the clip.
        ctx.memory_mut(|m| m.request_focus(leaves[last_visible].0));
        frame(true, input());
        frame(true, tab(false));
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(leaves[last_visible + 1].0)
        );

        // Keep an already-focused hidden row alive over multiple ordinary frames.
        ctx.memory_mut(|m| m.request_focus(leaves[149].0));
        for _ in 0..3 {
            frame(true, input());
        }
        assert_eq!(ctx.memory(|m| m.focused()), Some(leaves[149].0));
        frame(true, tab(true));
        frame(true, input()); // egui applies Shift+Tab's previous target next frame.
        assert_eq!(ctx.memory(|m| m.focused()), Some(leaves[148].0));

        // The following category header remains adjacent to the final hidden leaf.
        ctx.memory_mut(|m| m.request_focus(leaves[199].0));
        frame(true, input());
        frame(true, tab(false));
        assert_eq!(ctx.memory(|m| m.focused()), Some(tail));
        frame(true, tab(true));
        frame(true, input());
        assert_eq!(ctx.memory(|m| m.focused()), Some(leaves[199].0));
    }

    fn original_groups(ui: &mut Ui, tracks: &[Track], view: &View) {
        for (field, label) in ["Date Added", "Genre", "Artist", "Album"]
            .iter()
            .enumerate()
        {
            let open = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(egui::Id::new(("cat_open", field))))
                .unwrap_or(false);
            original_collection_row(ui, label, Some(open), 0.0, None, false, 18.0);
            if open {
                let mut counts = std::collections::BTreeMap::<String, usize>::new();
                for t in tracks {
                    *counts
                        .entry(App::category_value(t, field as u8))
                        .or_default() += 1;
                }
                let mut rows: Vec<_> = counts.into_iter().collect();
                if field == 0 {
                    rows.reverse();
                }
                for (value, count) in rows {
                    let selected = *view
                        == View::Category {
                            field: field as u8,
                            value: value.clone(),
                        };
                    let label = if value.is_empty() {
                        "(none)".to_string()
                    } else {
                        value.clone()
                    };
                    original_collection_row(ui, &label, None, 14.0, Some(count), selected, 16.0);
                }
            }
        }
    }

    /// Real egui groups under a normal ScrollArea clip, including tessellation. No GPU,
    /// audio or timing pass/fail limit. `cargo test --release cpu_collection_categories_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn cpu_collection_categories_cost() {
        let tracks: Vec<_> = (0..100_000)
            .map(|i| Track {
                id: i,
                artist: format!("Artist {i:06}"),
                album: format!("Album {:05}", i % 5000),
                genre: format!("Genre {:03}", i % 200),
                date_added: format!("2025-{:02}-{:02}", i % 12 + 1, i % 28 + 1),
                ..Default::default()
            })
            .collect();
        for (name, open) in [
            ("collapsed", [false; 4]),
            ("artist", [false, false, true, false]),
            ("all", [true; 4]),
        ] {
            for legacy in [true, false] {
                let ctx = context();
                for (field, value) in open.into_iter().enumerate() {
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new(("cat_open", field)), value));
                }
                let mut cache = CollectionCategories::default();
                let mut frame = || {
                    let mut output = ctx.run(input(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    if legacy {
                                        original_collection_row(
                                            ui, "All", None, 0.0, None, true, 17.0,
                                        );
                                    } else {
                                        collection_row(ui, "All", None, 0.0, None, true, 17.0);
                                    }
                                    if legacy {
                                        original_groups(ui, &tracks, &View::Collection);
                                    } else {
                                        collection_category_groups(
                                            ui,
                                            &mut cache,
                                            &tracks,
                                            &View::Collection,
                                        );
                                    }
                                });
                        });
                    });
                    let shapes = std::mem::take(&mut output.shapes);
                    std::hint::black_box(ctx.tessellate(shapes, output.pixels_per_point));
                    std::hint::black_box(output);
                };
                let cold = std::time::Instant::now();
                frame();
                let cold_ms = cold.elapsed().as_secs_f64() * 1000.0;
                frame();
                let mut times = vec![];
                for _ in 0..3 {
                    let start = std::time::Instant::now();
                    for _ in 0..5 {
                        frame();
                    }
                    times.push(start.elapsed().as_secs_f64() * 1000.0 / 5.0);
                }
                times.sort_by(f64::total_cmp);
                eprintln!("cpu_collection_categories_cost tracks={} groups={name} legacy={legacy} cold_ms={cold_ms:.3} warm_median_ms={:.3} frames_per_run=5 runs=3 includes=egui_widgets_and_tessellation", tracks.len(), times[1]);
            }
        }
    }
}

#[cfg(test)]
mod master_volume_tests {
    use super::*;

    #[test]
    fn the_header_dial_requires_input_and_accepts_the_mouse_wheel() {
        let ctx = egui::Context::default();
        let center = pos2(100.0, 14.0);
        let mut level = 0.5;
        let mut frame = |time, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(220.0, 60.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(v) = master_volume_control(ui, center, level, false) {
                        level = v;
                    }
                });
            });
            level
        };
        assert_eq!(frame(0.0, vec![]), 0.5);
        assert_eq!(frame(5.0, vec![egui::Event::PointerMoved(center)]), 0.5);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 50.0),
            modifiers: Default::default(),
        };
        let changed = frame(5.1, vec![wheel.clone()]);
        assert!((changed - 0.55).abs() < 0.001);
        assert_eq!(frame(15.0, vec![]), changed);
        assert_eq!(
            frame(
                16.0,
                vec![egui::Event::PointerMoved(pos2(180.0, 45.0)), wheel]
            ),
            changed
        );
    }
}
