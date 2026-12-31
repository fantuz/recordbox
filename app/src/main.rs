//! Recordbox: local DJ library, track analysis, set preparation and Pioneer-compatible USB export.

// Keep inferred UI widths compatible with the upcoming Rust fallback change.
#![deny(float_literal_f32_fallback)]

use eframe::egui;
// The beat-grid reconstruction harness (fantuz/rekordbox-beatgrid-reconstruction,
// tests/recordbox/build.py) copies these sources and patches them by exact text, so
// they keep their own formatting. Reformat them together with the harness.
#[rustfmt::skip]
mod analysis;
mod app;
mod app_hooks;
mod applog;
mod audio;
mod instance;
mod live_env;
mod package_advice;
mod renderer;
mod rt_fp;
mod ui_package;
// Test builds count allocations on threads marked real-time (docs/ENGINEERING.md).
#[cfg(test)]
mod rt_guard;
#[cfg(test)]
#[global_allocator]
static TEST_ALLOCATOR: rt_guard::CountingAlloc = rt_guard::CountingAlloc;
mod artwork_thumbs;
mod automix;
mod backup;
mod brand;
mod browser_ext;
mod cfx;
mod cfx_space;
mod collection_cleanup;
mod contrast;
mod cue_tools;
mod db;
mod deck;
mod deck_actions;
mod demo;
mod device_ext;
mod disk_space;
mod dupes;
mod dvs_check;
mod edit_audio;
mod edit_model;
mod edit_project;
mod edit_render;
mod edit_selftest;
mod exit_request;
mod export;
mod feel_selftest;
mod file_ratings;
mod frame_stats;
mod frame_uploads;
mod fx;
#[cfg(test)]
mod fx7b_tests;
#[cfg(test)]
mod fx9_tests;
mod fx_core;
mod fx_echo;
mod fx_echo_plus;
mod fx_health;
mod fx_helix;
mod fx_lfo;
mod fx_noise;
mod fx_rev;
mod fx_roll;
mod fx_spin;
mod fx_spiral;
mod fx_sweep;
mod fx_verb;
mod gl_debug;
mod groove;
mod icons;
mod icons_player;
mod icons_src;
mod importer;
mod itunes;
mod jobs;
mod key;
mod keycmd;
mod keycmd_data;
mod keytest_selftest;
mod lan_mix;
mod library_ext;
mod live_delay;
mod live_pitch;
mod manual;
mod memory_budget;
mod memory_pin;
mod menus;
mod mfx;
mod mfx_att;
mod midi;
mod midi_cover;
mod midi_csv;
mod midi_map;
mod mix_selftest;
mod mixer;
// The beat-grid reconstruction harness (fantuz/rekordbox-beatgrid-reconstruction,
// tests/recordbox/build.py) copies these sources and patches them by exact text, so
// they keep their own formatting. Reformat them together with the harness.
#[rustfmt::skip]
mod model;
mod motion;
mod mpl;
mod onelibrary;
mod onetagger;
mod pad_audio;
mod pads;
mod pads_ext;
mod pads_selftest;
mod perf_selftest;
mod phrase;
mod phrase_rb;
mod phrase_rb_b;
mod phrase_rb_c;
mod phrase_rb_d;
mod phrase_rb_d1;
mod phrase_rb_d10;
mod phrase_rb_d11;
mod phrase_rb_d12;
mod phrase_rb_d13;
mod phrase_rb_d14;
mod phrase_rb_d2;
mod phrase_rb_d3;
mod phrase_rb_d4;
mod phrase_rb_d5;
mod phrase_rb_d6;
mod phrase_rb_d7;
mod phrase_rb_d8;
mod phrase_rb_d9;
mod phrase_rb_dsp;
mod planner;
mod player_ext;
mod playlist_art;
mod playlist_files;
mod prefs_bridge;
mod prefs_ext;
mod prefs_font;
mod prefs_rb;
mod prefs_selftest;
mod prefs_shell;
mod preview;
mod pro_link_follow;
mod pro_link_packet;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod pro_link_share;
mod pro_link_tool;
#[cfg(windows)]
mod pro_link_windows;
mod rbimport;
mod recorder;
mod sampler;
mod sampler_ext;
mod sampler_lib;
mod search;
mod sequencer;
mod session_log;
mod shutdown;
mod sinc;
mod smart;
#[cfg(test)]
mod sound_measure;
mod stem_export;
mod stems;
mod tagwrite;
mod theme;
mod traffic;
mod ui_automix;
mod ui_browser;
mod ui_browser_ext;
mod ui_dialogs;
mod ui_edit;
mod ui_edit_view;
mod ui_feel;
mod ui_file_ratings;
mod ui_fx;
mod ui_groove;
mod ui_kit;
mod ui_library_ext;
mod ui_midi;
mod ui_mpl;
mod ui_padfx;
mod ui_pads;
mod ui_perf;
mod ui_perf_layouts;
mod ui_player;
mod ui_player2;
mod ui_prefs;
mod ui_prefs_adv;
mod ui_prefs_item;
mod ui_prefs_keys;
mod ui_prefs_perf;
mod ui_prefs_view;
mod ui_rec;
mod ui_sampler;
mod ui_sampler_lib;
mod ui_stem_export;
mod ui_sync;
mod vocal_rb;
#[cfg(all(test, target_os = "macos"))]
mod vocal_rb_mp3;
mod vocal_rb_net;
mod watch;
mod wave_drag;
#[cfg(all(windows, target_pointer_width = "64"))]
mod win_close;
#[cfg(windows)]
mod win_pointer;
#[cfg(target_os = "linux")]
mod x11_fullscreen;
mod xmlexport;

use app::App;

struct Gui {
    app: App,
    pending_docked_size: Option<egui::Vec2>,
    shutdown: shutdown::Shutdown,
    frame_stats: frame_stats::FrameStats,
    /// The graphics API of this session, and frames drawn until a Direct3D 12 trial is kept.
    renderer_start: renderer::Start,
    renderer_frames: u8,
    ui_panics: UiPanics,
}

/// Interface frames that panicked (#130). The frame is skipped and the next one runs; audio,
/// controllers and the library keep their own threads. The DJ is told once.
#[derive(Default)]
struct UiPanics {
    total: u64,
    consecutive: u32,
    told: bool,
    told_render_fault: bool,
}

impl UiPanics {
    fn frame(&mut self, failed: bool, app: &mut App) {
        if !failed {
            self.consecutive = 0;
            return;
        }
        self.total += 1;
        self.consecutive = self.consecutive.saturating_add(1);
        // The panic hook has already logged the message and backtrace (UI thread, not real time).
        if self.consecutive == 1 || self.consecutive.is_power_of_two() {
            applog::try_info(format!(
                "interface: frame panicked ({} in a row, {} this session); playback continues",
                self.consecutive, self.total
            ));
        }
        if !self.told {
            self.told = true;
            app.toast_err("The interface hit an internal error and skipped a frame. Playback and controllers continue; save your work and restart when you can.");
        }
        app.ctx.request_repaint();
    }
}

const MAIN_MIN_SIZE: egui::Vec2 = egui::vec2(1100.0, 700.0);

struct DetachedLibrary {
    builder: egui::ViewportBuilder,
    docked_size: Option<egui::Vec2>,
    deck_window_height: f32,
    pending_fullscreen: Option<PendingFullscreen>,
}

struct PendingFullscreen {
    origin: egui::ViewportId,
    fullscreen: bool,
    root_pass: u64,
}

impl PendingFullscreen {
    fn finish(self, ctx: &egui::Context) {
        // In the immediate library callback, eframe has refreshed both native windows.
        let still_active = ctx.input(|i| {
            let Some(root) = i.raw.viewports.get(&egui::ViewportId::ROOT) else {
                return false;
            };
            let Some(library) = i.raw.viewports.get(&DetachedLibrary::id()) else {
                return false;
            };
            let origin = if self.origin == egui::ViewportId::ROOT {
                root
            } else {
                library
            };
            (root.focused == Some(true) || library.focused == Some(true))
                && !root.close_requested()
                && !library.close_requested()
                && origin.minimized != Some(true)
                && origin.fullscreen != Some(self.fullscreen)
        });
        if still_active {
            ctx.send_viewport_cmd_to(
                self.origin,
                egui::ViewportCommand::Fullscreen(self.fullscreen),
            );
        }
    }
}

impl DetachedLibrary {
    const TITLE: &'static str = "recordbox — Library";

    fn id() -> egui::ViewportId {
        egui::ViewportId::from_hash_of("recordbox_library")
    }

    fn open(ctx: &egui::Context, player_height: f32) -> Self {
        let size = ctx.screen_rect().size();
        let docked_size = windowed(ctx).then_some(size);
        let deck_window_height = player_height + 56.0; // Header and status bar.
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
            MAIN_MIN_SIZE.x,
            deck_window_height,
        )));
        if docked_size.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                size.x,
                deck_window_height,
            )));
        }
        Self {
            builder: egui::ViewportBuilder::default()
                .with_title(Self::TITLE)
                .with_inner_size([size.x, (size.y - deck_window_height).max(400.0)])
                .with_min_inner_size([900.0, 360.0])
                .with_fullscreen(main_fullscreen(ctx)),
            docked_size,
            deck_window_height,
            pending_fullscreen: None,
        }
    }

    fn fit_decks(&mut self, ctx: &egui::Context, player_height: f32) {
        let height = player_height + 56.0;
        if self.deck_window_height != height {
            let size = ctx.screen_rect().size();
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(
                MAIN_MIN_SIZE.x,
                height,
            )));
            // Follow deck layout changes only while the user has kept the compact height.
            if windowed(ctx) && (size.y - self.deck_window_height).abs() <= 2.0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(size.x, height)));
            }
            self.deck_window_height = height;
        }
    }

    fn reattach(self, ctx: &egui::Context) -> Option<egui::Vec2> {
        ctx.request_repaint();
        if self.docked_size.is_some() && !windowed(ctx) {
            // The WM must first be allowed to restore its saved, deck-height window.
            // Raising the minimum now can prevent it from leaving maximized mode on X11.
            return self.docked_size;
        }
        restore_docked_size(ctx, self.docked_size);
        None
    }
}

fn restore_docked_size(ctx: &egui::Context, size: Option<egui::Vec2>) {
    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(MAIN_MIN_SIZE));
    if let Some(size) = size {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
    }
}

fn windowed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized != Some(true)) && !main_fullscreen(ctx)
}

fn decks_drawable_for_transport(decks_visible: bool, minimized: Option<bool>) -> bool {
    decks_visible && minimized != Some(true)
}

/// Names the OpenGL driver that draws the window, on stderr and in the app log (#94):
/// playback memory depends on it.
/// NVIDIA's Windows OpenGL driver keeps memory for every frame drawn (#97), and
/// packaging/memory_growth.py reports this line with its measurement.
fn log_gl_driver(cc: &eframe::CreationContext<'_>) {
    use eframe::glow::{self, HasContext};
    let Some(gl) = cc.gl.as_ref() else { return };
    // SAFETY: eframe makes the context current before it creates the app, and these three
    // queries (OpenGL 1.1) only read strings, as egui_glow's own Painter::new does.
    let (version, vendor, renderer) = unsafe {
        (
            gl.get_parameter_string(glow::VERSION),
            gl.get_parameter_string(glow::VENDOR),
            gl.get_parameter_string(glow::RENDERER),
        )
    };
    eprintln!("renderer: OpenGL {version} | {vendor} | {renderer}");
    crate::applog::info(format!(
        "renderer: OpenGL {version} | {vendor} | {renderer}"
    ));
}

/// Names the Direct3D 12 adapter that draws the window, like `log_gl_driver` (#97).
fn log_wgpu_adapter(cc: &eframe::CreationContext<'_>, attempt: &renderer::Attempt) {
    #[cfg(windows)]
    if let Some(state) = cc.wgpu_render_state.as_ref() {
        let info = state.adapter.get_info();
        let line = format!(
            "renderer: Direct3D 12 | {:?} | {} | driver {} {}",
            info.backend, info.name, info.driver, info.driver_info
        );
        eprintln!("{line}");
        crate::applog::info(line);
        // Each fault belongs to this window only. The UI thread performs recovery.
        let flag = attempt.fault.clone();
        let wake = cc.egui_ctx.clone();
        state
            .device
            .on_uncaptured_error(Box::new(move |error: eframe::wgpu::Error| {
                let fault = match &error {
                    eframe::wgpu::Error::OutOfMemory { .. } => renderer::WindowFault::OutOfMemory,
                    eframe::wgpu::Error::Validation { .. } => renderer::WindowFault::Validation,
                    eframe::wgpu::Error::Internal { .. } => renderer::WindowFault::Internal,
                };
                renderer::note_window_fault(&flag, fault);
                if fault.needs_another_renderer() {
                    wake.request_repaint_of(egui::ViewportId::ROOT);
                }
                crate::applog::error(format!(
                    "renderer: Direct3D 12 {fault:?} error; playback continues: {error}"
                ));
            }));
        let flag = attempt.fault.clone();
        let wake = cc.egui_ctx.clone();
        state.device.set_device_lost_callback(
            move |reason: eframe::wgpu::DeviceLostReason, message: String| {
                if reason == eframe::wgpu::DeviceLostReason::Destroyed {
                    return;
                }
                renderer::note_window_fault(&flag, renderer::WindowFault::DeviceLost);
                wake.request_repaint_of(egui::ViewportId::ROOT);
                crate::applog::error(format!(
                    "renderer: Direct3D 12 device lost ({reason:?}); playback continues: {message}"
                ));
            },
        );
    }
    #[cfg(not(windows))]
    let _ = (cc, attempt);
}

/// The recorder's next frame, asked for after the transport has scheduled its own (#97).
fn request_rec_redraw(
    ctx: &egui::Context,
    frames: ui_rec::RecFrames,
    transport_running: bool,
    minimized: Option<bool>,
) {
    if let Some(delay) = ui_rec::redraw_after(frames, transport_running, minimized == Some(true)) {
        // egui shortens nonzero delays by predicted_dt (see App::repaint_playback): add it
        // back so 36 ms stays 36 ms.
        ctx.request_repaint_after_secs(delay + ctx.input(|i| i.predicted_dt));
    }
}

fn main_fullscreen(ctx: &egui::Context) -> bool {
    #[cfg(target_os = "linux")]
    if let Some(fullscreen) = x11_fullscreen::main_fullscreen(ctx) {
        return fullscreen;
    }
    ctx.input(|i| i.viewport().fullscreen == Some(true))
}

/// Custom foreground panels are drawn after the library processes input. A panel
/// can own the keyboard even when no text edit has egui focus. Leave the events
/// available for the top panel, and keep the detached library independent.
fn popup_owns_keyboard(app: &App, ctx: &egui::Context) -> bool {
    if ctx.memory(|m| m.top_modal_layer().is_some() || m.any_popup_open()) {
        return true;
    }
    if ctx.viewport_id() != egui::ViewportId::ROOT {
        return false;
    }
    let d = &app.dialogs;
    ui_midi::owns_keyboard(app, ctx)
        || ui_kit::workspace_owns_keyboard(ctx)
        || (d.prefs_open && ctx.embed_viewports())
        || d.confirm_remove.is_some()
        || d.confirm_delete_node.is_some()
        || d.confirm_clear_stems
        || d.ext.restore_ask.is_some()
        || d.ext.backup_ask
        || d.ext.reset_ask.is_some()
}

fn window_input(app: &mut App, ctx: &egui::Context) {
    menus::apply_edit_commands(app, ctx);
    window_fullscreen(&app.prefs, ctx, app.library_window.as_mut());
    if ctx.input(|i| i.focused || i.events.contains(&egui::Event::WindowFocused(false))) {
        shortcuts(app, ctx);
    }
}

/// A close confirmation applies to this quit attempt. If a live library write keeps
/// the process open, future editor changes or recordings need a fresh confirmation.
fn guard_library_write_close(
    ctx: &egui::Context,
    writing: bool,
    editor_quit_ok: &mut bool,
    recorder_quit_ok: &mut bool,
) {
    if writing
        && ctx.viewport_id() == egui::ViewportId::ROOT
        && ctx.input(|i| i.viewport().close_requested())
    {
        *editor_quit_ok = false;
        *recorder_quit_ok = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
}

fn library_panel(app: &mut App, ctx: &egui::Context) {
    egui::CentralPanel::default()
        .frame(egui::Frame::default().fill(theme::BG.c()))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            ui_browser::browser(app, ui);
            ui_feel::watch_library(app, rect);
        });
}

/// Only the window belongs to eframe. Keep the player, recorder, MIDI hub,
/// database connection and in-flight jobs in the caller while it reopens (#130).
struct Window<'a> {
    gui: &'a mut Gui,
    attempt: &'a mut renderer::Attempt,
    defer_exit: bool,
}

impl eframe::App for Window<'_> {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.attempt.in_renderer = false;
        if !self.attempt.restart_requested {
            if raw.viewport_id == egui::ViewportId::ROOT && raw.viewport().close_requested() {
                self.attempt.quitting = true;
            }
            let failed = applog::catch_ui_panic(|| eframe::App::raw_input_hook(self.gui, ctx, raw));
            if failed {
                self.gui.ui_panics.frame(true, &mut self.gui.app);
            }
        }
        self.attempt.in_renderer = true;
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.attempt.in_renderer = false;
        let fault = self
            .attempt
            .fault
            .load(std::sync::atomic::Ordering::Relaxed);
        if fault
            && self.attempt.can_reopen
            && !self.attempt.quitting
            && !self.gui.shutdown.owns_window()
        {
            // Close just this viewport. Do not enter the application's shutdown path.
            self.attempt.restart_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            eframe::App::update(self.gui, ctx, frame);
            self.attempt.quitting = self.gui.shutdown.owns_window()
                || ctx.input(|input| input.viewport().close_requested());
            if fault && !self.gui.ui_panics.told_render_fault {
                self.gui.ui_panics.told_render_fault = true;
                self.gui.app.toast_err("Graphics device unavailable. Save your work and restart Recordbox when possible.");
            }
            if self.attempt.reopened {
                // Jobs submitted before recovery can still notify the old context.
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        self.attempt.in_renderer = true;
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.attempt.in_renderer = false;
        if !self.defer_exit {
            eframe::App::on_exit(self.gui, gl);
        }
    }
}

impl Gui {
    fn replace_display(&mut self, ctx: &egui::Context, start: renderer::Start) {
        // Texture handles belong to the old context, even if both windows use OpenGL.
        self.app.textures.clear();
        self.app.gc.textures.clear();
        self.app.list_artwork = Default::default();
        ui_perf_layouts::clear_skin_textures();
        theme::apply(ctx);
        egui_extras::install_image_loaders(ctx);
        self.app.ctx = ctx.clone();
        if let Some(hub) = &self.app.midi.hub {
            hub.replace_display(ctx);
        }
        self.renderer_start = start;
        self.renderer_frames = 0;
        self.app.toast(format!(
            "Display restarted with {}.",
            start.renderer.label()
        ));
        ctx.request_repaint();
    }
}

impl eframe::App for Gui {
    /// PREPDECK_SHOT_DRAG (with --screenshot): drag hot cue A 100 px to the right with real
    /// pointer events, to check marker dragging end to end; the result goes to stderr.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.shutdown.owns_window()
            || (raw.viewport_id == egui::ViewportId::ROOT && raw.viewport().close_requested())
        {
            return;
        }
        ui_groove::frame_hook(&mut self.app, raw);
        app_hooks::raw_input(&mut self.app, raw);
        if self.app.screenshot.is_some() && raw.viewport_id == egui::ViewportId::ROOT {
            feel_selftest::raw_input(&mut self.app, raw);
        }
        let Some((_, frame)) = self.app.screenshot.clone() else {
            return;
        };
        self.app.shot_player_events(frame, raw);
        self.app.shot_perf_events(frame, raw);
        self.app.shot_midi_events(frame, raw);
        self.app.shot_rec_events(frame, raw);
        self.app.shot_edit_events(frame, raw);
        self.app.shot_pads_events(frame, raw);
        crate::ui_perf_layouts::shot_layout_events(&mut self.app, frame, raw);
        self.app.shot_mix_events(frame, raw);
        self.app.shot_prefs_events(frame, raw);
        self.app.shot_key_events(frame, raw);
        if std::env::var("PREPDECK_SHOT_DRAG").is_err() {
            return;
        }
        let Some((r, pos, pps)) = self.app.deck.detail_map else {
            return;
        };
        let Some(a) = self
            .app
            .deck
            .cues
            .iter()
            .find(|c| c.kind == model::CueKind::Hot && c.slot == 0)
            .cloned()
        else {
            return;
        };
        let ax = r.center().x + ((a.start - pos) * pps) as f32 + 2.0;
        let y = r.min.y - 7.0;
        static START: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        let press = |down: bool, x: f32| egui::Event::PointerButton {
            pos: egui::pos2(x, y),
            button: egui::PointerButton::Primary,
            pressed: down,
            modifiers: Default::default(),
        };
        let mv = |x: f32| egui::Event::PointerMoved(egui::pos2(x, y));
        match frame {
            80 => {
                let x0 = *START.get_or_init(|| ax);
                eprintln!("drag: hot cue A at {:.3} s, grabbing at x {x0:.1}", a.start);
                raw.events.push(mv(x0));
            }
            81 => raw.events.push(press(true, *START.get().unwrap_or(&ax))),
            82..=91 => {
                let x0 = *START.get().unwrap_or(&ax);
                raw.events.push(mv(x0 + 10.0 * (frame - 81) as f32));
            }
            92 => raw
                .events
                .push(press(false, START.get().copied().unwrap_or(ax) + 100.0)),
            100 => {
                let saved = self
                    .app
                    .db
                    .cues(a.track_id)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|c| c.kind == model::CueKind::Hot && c.slot == 0);
                eprintln!(
                    "drag: after: deck {:.3} s, saved {:?}, undo steps {}, 100 px = {:.3} s",
                    a.start,
                    saved.map(|c| c.start),
                    self.app.undo_len(),
                    100.0 / pps
                );
            }
            101 => {
                self.app.undo_edit();
                let saved = self
                    .app
                    .db
                    .cues(a.track_id)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|c| c.kind == model::CueKind::Hot && c.slot == 0);
                eprintln!(
                    "drag: after Undo: deck {:.3} s, saved {:?}",
                    self.app
                        .deck
                        .cues
                        .iter()
                        .find(|c| c.id == a.id)
                        .map(|c| c.start)
                        .unwrap_or(-1.0),
                    saved.map(|c| c.start)
                );
            }
            // Second drag, cancelled with Esc while the button is still down.
            102 => raw.events.push(mv(ax)),
            103 => raw.events.push(press(true, ax)),
            104..=108 => raw.events.push(mv(ax + 15.0 * (frame - 103) as f32)),
            109 => eprintln!("drag: during second drag: deck {:.3} s", a.start),
            110 => raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }),
            111 => raw.events.push(mv(ax + 120.0)),
            112 => raw.events.push(press(false, ax + 120.0)),
            114 => {
                let saved = self
                    .app
                    .db
                    .cues(a.track_id)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|c| c.kind == model::CueKind::Hot && c.slot == 0);
                eprintln!(
                    "drag: after Esc: deck {:.3} s, saved {:?}, undo steps {}",
                    a.start,
                    saved.map(|c| c.start),
                    self.app.undo_len()
                );
            }
            _ => {}
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // A panic in interface code must not end the process: the audio engine and the
        // controllers run on their own threads and keep the set going (#130).
        let failed = applog::catch_ui_panic(|| self.update_frame(ctx, frame.info().cpu_usage));
        // A panicking frame did not handle the close request. Keep the Unix
        // fallback available until an interface update completes (#94, #130).
        if !failed {
            exit_request::FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.ui_panics.frame(failed, &mut self.app);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.lan_mix.stop();
        live_env::keep_awake(false);
        live_env::release_power_profile_at_exit();
        self.frame_stats.finish_at_exit();
        // The direct controller readers outlive the window: darken their lamps now, waiting at
        // most 100 ms (#195).
        #[cfg(any(feature = "rmx-hid", feature = "x1-usb"))]
        if let Some(hub) = &self.app.midi.hub {
            hub.shutdown_direct(std::time::Duration::from_millis(100));
        }
        if self.shutdown.needs_exit_fallback() {
            midi::trace::finish();
            prefs_bridge::on_exit(&mut self.app);
            // No more frames will be drawn to service a deferred write.
            crate::db::logged(
                self.app.write_preferences_on_exit(),
                "save preferences on exit",
            );
            let _ = self
                .app
                .db
                .conn
                .execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        // macOS's Quit ends the process after this, without returning to main (#94). Elsewhere
        // main closes the session once the app has been dropped, so a crash there is reported.
        #[cfg(target_os = "macos")]
        applog::session_closed();
    }
}

impl Gui {
    fn update_frame(&mut self, ctx: &egui::Context, prev_cpu_s: Option<f32>) {
        let bench_t0 = std::time::Instant::now();
        if self.renderer_frames < 3 {
            self.renderer_frames += 1;
            if self.renderer_frames == 3 {
                self.renderer_start
                    .confirm_window_updates(&db::shared_data_dir());
            }
        }
        self.app.link_tool.tick(ctx);
        self.shutdown.begin(&mut self.app, ctx);
        if self.shutdown.owns_window() {
            self.app.lan_mix.stop();
            self.app.link_tool.stop_share();
            self.frame_stats.stop();
        }
        if self.shutdown.service(&mut self.app, ctx) {
            if let Some(window) = &self.app.library_window {
                let reattach = ctx.show_viewport_immediate(
                    DetachedLibrary::id(),
                    window.builder.clone(),
                    |child, class| {
                        if class == egui::ViewportClass::Embedded
                            || child.input(|i| i.viewport().close_requested())
                        {
                            return true;
                        }
                        egui::CentralPanel::default().show(child, |ui| {
                            ui.label("Shutdown progress is in the main window.");
                        });
                        false
                    },
                );
                if reattach {
                    if let Some(window) = self.app.library_window.take() {
                        self.pending_docked_size = window.reattach(ctx);
                    }
                }
            }
            return;
        }
        let app = &mut self.app;
        app.poll_library_edits();
        app.poll_preferences();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if applog::take_growth_warning() {
            app.toast_err(gl_debug::growth_toast_now());
        }
        #[cfg(windows)]
        {
            let commit_warning = applog::take_commit_warning();
            let growth_warning = applog::take_growth_warning();
            if commit_warning {
                app.toast_err(
                    "Windows is close to its system commit limit. Save your work and free memory.",
                );
            } else if growth_warning {
                app.toast_err(gl_debug::growth_toast_now());
            }
        }
        if let Some(msg) = self.frame_stats.begin(ctx) {
            app.toast(msg);
        }
        let capture = self.frame_stats.is_recording();
        let mut analysis_saves = capture.then(frame_stats::AnalysisSaves::default);
        let pointer = if capture {
            ctx.input(|input| frame_stats::PointerActivity::count(&input.events))
        } else {
            Default::default()
        };
        // Why this update runs: the repaint requests egui collected since the previous one.
        let (mut repaint, input_events) = if capture {
            (
                frame_stats::RepaintCauses::of(ctx),
                ctx.input(|input| input.events.len()),
            )
        } else {
            Default::default()
        };
        let benchmark = bench_on();
        let mut slowest_step: Option<(&'static str, f32)> = None;
        ui_feel::begin_frame(app, ctx);
        if self.pending_docked_size.is_some() && windowed(ctx) {
            restore_docked_size(ctx, self.pending_docked_size.take());
        }
        // The benchmark reports slow steps. Frame capture records the longest instrumented step.
        macro_rules! step {
            ($e:expr) => {
                step!(stringify!($e), $e)
            };
            ($label:expr, $e:expr) => {{
                let start = (capture || benchmark).then(std::time::Instant::now);
                $e;
                if let Some(start) = start {
                    let elapsed = start.elapsed().as_secs_f32() * 1000.0;
                    if capture && slowest_step.is_none_or(|(_, previous)| elapsed > previous) {
                        slowest_step = Some(($label, elapsed));
                    }
                    if benchmark && elapsed >= 4.0 {
                        eprintln!("bench: slow step {} {:.1} ms", $label, elapsed);
                    }
                }
            }};
        }
        step!(app.poll_import());
        step!(crate::watch::poll(app));
        step!(crate::tagwrite::poll(app));
        step!(
            "app.poll_analysis()",
            app.poll_analysis(analysis_saves.as_mut())
        );
        step!(app.poll_match_enrichment());
        step!(app.poll_load());
        step!(midi::poll(app));
        step!(prefs_bridge::frame(app));
        step!(app.poll_decks());
        step!(automix::poll(app, ctx));
        step!(app.poll_export());
        step!(app.poll_rekordbox_sync());
        step!(app.poll_stems());
        step!(app.poll_stem_waves());
        step!(app.poll_phrases());
        step!(app.poll_vocal());
        step!(app.poll_key_job());
        step!(app.poll_audio_device());
        step!(ui_prefs::poll_buffer_check(app));
        step!(app.poll_relocate());
        step!(app.poll_rec());
        step!(backup::poll(app));
        step!(menus::poll(app));
        step!(menus::sync(app));
        step!(ui_edit::frame(app, ctx));
        window_input(app, ctx);
        theme::sync(ctx, app.prefs.rb.color_theme == 2 && !ui_edit::is_edit(app));
        // Preferences > View > Tooltips off: no hover text anywhere, including the ones drawn
        // with egui's own `on_hover_text` (a delay that never runs out; infinity would panic
        // in egui's repaint timer).
        let tip_delay = if app.prefs.tooltips { 0.5 } else { 1.0e9 };
        if ctx.style().interaction.tooltip_delay != tip_delay {
            ctx.all_styles_mut(|s| s.interaction.tooltip_delay = tip_delay);
        }

        let (toggle_library, meter_redraw) = egui::TopBottomPanel::top("header")
            .exact_height(28.0)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(theme::HEADER.c()))
            .show(ctx, |ui| ui_browser::header_bar(app, ui))
            .inner;
        // The header can change mode, layout, mixer or REC on this very click.
        // Size the detached player and paint its controls from the same state.
        let recording_strip = app.rec_panel_position(ctx) == ui_rec::PanelPosition::Strip;
        let deck_height = if ui_edit::is_edit(app) {
            293.0
        } else {
            app.player_height()
        } + if recording_strip {
            ui_rec::STRIP_H
        } else {
            0.0
        };
        let menu_toggle = std::mem::take(&mut app.toggle_library_window);
        if toggle_library || menu_toggle {
            if let Some(window) = app.library_window.take() {
                self.pending_docked_size = window.reattach(ctx);
            } else if !ctx.embed_viewports() {
                let mut window = DetachedLibrary::open(ctx, deck_height);
                window.docked_size = window.docked_size.or(self.pending_docked_size.take());
                app.library_window = Some(window);
            }
        }
        egui::TopBottomPanel::bottom("footer")
            .exact_height(28.0)
            .show_separator_line(false)
            .frame(egui::Frame::default().fill(theme::BG.c()))
            .show(ctx, |ui| {
                ui_browser::footer(app, ui);
            });
        // EXPORT and Performance layouts without room on the mixer row.
        if recording_strip {
            egui::TopBottomPanel::top("recstrip")
                .exact_height(ui_rec::STRIP_H)
                .show_separator_line(false)
                .frame(egui::Frame::default().fill(theme::BG2.c()))
                .show(ctx, |ui| ui_rec::strip(app, ui));
        }
        let decks_visible = !ui_edit::is_edit(app) && (!app.full_browser() || app.performance());
        if ui_edit::is_edit(app) {
            if app.library_window.is_some() {
                app.with_detached_player_drag(ctx, |app| ui_edit_view::top_panel(app, ctx));
            } else {
                step!(ui_edit_view::top_panel(app, ctx));
            }
        } else if decks_visible {
            // The header is 28 pt and 1 Player / 2 Players 256 pt tall with no rule between them
            // (measured on rekordbox: the player ends 284 pt below the window top); the Simple
            // Player is one 58 pt row.
            let h = app.player_height();
            let perf = app.performance();
            let mut draw_players = |app: &mut App| {
                egui::TopBottomPanel::top(egui::Id::new((
                    "player",
                    if perf {
                        9
                    } else {
                        app.prefs.player_layout.min(3)
                    },
                )))
                .exact_height(h)
                .show_separator_line(false)
                .frame(egui::Frame::default().fill(theme::BG.c()))
                .show(ctx, |ui| match app.prefs.player_layout {
                    _ if perf => step!(ui_perf::performance(app, ui)),
                    1 | 3 => step!(ui_player2::two_players(app, ui)),
                    2 => step!(ui_player2::simple_player(app, ui)),
                    _ => step!(ui_player::player_panel(app, ui)),
                });
            };
            if app.library_window.is_some() {
                app.with_detached_player_drag(ctx, draw_players);
            } else {
                draw_players(app);
            }
        }
        wave_drag::release_hidden_decks(app);
        let library_id = DetachedLibrary::id();
        if let Some(window) = &mut app.library_window {
            window.fit_decks(ctx, deck_height);
            // An egui layout retry still belongs to the same native update. Only a new update
            // can finish a transition after the peer's fullscreen command has been delivered.
            let root_pass = ctx.cumulative_pass_nr();
            let mut pending = if ctx.output(|o| o.num_completed_passes == 0) {
                window
                    .pending_fullscreen
                    .take_if(|request| request.root_pass < root_pass)
            } else {
                None
            };
            let reattach =
                ctx.show_viewport_immediate(library_id, window.builder.clone(), |child, class| {
                    if class == egui::ViewportClass::Embedded
                        || child.input(|i| i.viewport().close_requested())
                    {
                        return true;
                    }
                    if let Some(request) = pending.take() {
                        request.finish(child);
                    }
                    if capture {
                        repaint.add_library(child);
                    }
                    window_input(app, child);
                    theme::sync(
                        child,
                        app.prefs.rb.color_theme == 2 && !ui_edit::is_edit(app),
                    );
                    ui_feel::library_frame(app, child, |app| {
                        step!(library_panel(app, child));
                        step!(ui_dialogs::library_dialogs(app, child));
                    });
                    false
                });
            if reattach {
                if let Some(window) = app.library_window.take() {
                    self.pending_docked_size = window.reattach(ctx);
                }
            }
        }
        if app.library_window.is_none() && !ui_edit_view::hides_browser(app) {
            step!(library_panel(app, ctx));
        }
        step!(ui_prefs::prefs_window(app, ctx));
        if app.lan_mix.is_open() {
            let in_edit = ui_edit::is_edit(app);
            step!(app.lan_mix.window(ctx, &app.player, in_edit));
        }
        step!(app
            .link_tool
            .window(ctx, app.export_job.is_some(), app.midi.hub.as_ref()));
        step!(ui_package::notice(app, ctx));
        if app.library_window.is_none() {
            step!(ui_dialogs::library_dialogs(app, ctx));
        } else if app.ext.cleanup.is_some() {
            egui::Modal::new("detached_collection_cleanup".into()).show(ctx, |ui| {
                ui.label("Collection cleanup is open in the library browser.");
                if ui.button("Show library").clicked() {
                    ctx.send_viewport_cmd_to(library_id, egui::ViewportCommand::Focus);
                }
            });
        }
        // A minimized root has no visible deck animation. Keep transport housekeeping on the
        // existing hidden-deck cadence instead of rendering waveforms at playback speed while
        // the detached library (or another application) is in front.
        let minimized = ctx.input(|i| i.viewport().minimized);
        let decks_drawable = decks_drawable_for_transport(decks_visible, minimized);
        let (transport_running, playback_redraw_fps) = app.update_transport(ctx, decks_drawable);
        // Playback already schedules its own frames. Reuse its transport check for meter decay.
        if let Some(delay) = meter_redraw.filter(|_| !transport_running) {
            ctx.request_repaint_after_secs(delay);
        }
        // The recorder's meter and standby follow the same rule, so the playback frame cap holds
        // while the REC panel shows a level (#97).
        request_rec_redraw(ctx, app.rec.frames, transport_running, minimized);
        // Preferences rows of other files' features take effect (prefs_bridge.rs).
        if app.dialogs.prefs_open || app.ctx.cumulative_pass_nr() < 3 {
            app.prefs_bridge();
        }
        step!(ui_stem_export::frame(app, ctx));
        step!(dupes::windows(app, ctx));
        step!(cue_tools::windows(app, ctx));
        step!(ui_midi::window(app, ctx));
        step!(ui_rec::windows(app, ctx));
        // A naturally completed recording can remove the close guard during this frame.
        if !self.shutdown.show_write_wait(app, ctx) {
            self.shutdown.begin(app, ctx);
        }
        // Library writes that failed this frame: one message per kind of write (#65).
        if let Some(message) = crate::db::take_write_error() {
            app.toast_err(message);
        }
        ui_feel::end_frame(app, ctx);
        if let Some(analysis_saves) = analysis_saves {
            use std::sync::atomic::Ordering::Relaxed;
            let output = app.player.output_timing();
            self.frame_stats.record(
                bench_t0,
                frame_stats::Frame {
                    update_ms: bench_t0.elapsed().as_secs_f32() * 1000.0,
                    prev_cpu_s,
                    slowest: slowest_step,
                    transport_running,
                    performance: app.performance(),
                    locks: [
                        audio::AUDIO_CONTENDED.load(Relaxed),
                        audio::AUDIO_DROPPED.load(Relaxed),
                        audio::DECK_LOCK_TIMEOUTS.load(Relaxed),
                        audio::SAMPLER_LOCK_TIMEOUTS.load(Relaxed),
                        audio::RACK_LOCK_TIMEOUTS.load(Relaxed),
                    ],
                    over_budget: app.player.buffer_load_history().1,
                    master_nonfinite_samples: audio::MASTER_NONFINITE_SAMPLES.load(Relaxed),
                    audio_load_pct: output.as_ref().and_then(|o| o.load_pct),
                    audio_requested_frames: output.as_ref().and_then(|o| o.requested_frames),
                    audio_callback_frames: output.as_ref().and_then(|o| o.callback_frames),
                    audio_sample_rate_hz: output.as_ref().map(|o| o.sample_rate_hz),
                    analysis_saves,
                    playback_redraw_fps,
                    pointer,
                    audio_callback_frame_bounds: output
                        .as_ref()
                        .and_then(|o| o.callback_frame_bounds),
                    input_events,
                    repaint,
                },
            );
        }

        if app.analysis_total > 0 || app.importing.is_some() || app.export_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        // PREPDECK_BENCH=<frames> (with --screenshot): play the loaded track muted for that many
        // frames before the picture and print how long building each frame took.
        let bench = feel_selftest::bench_frames();
        if bench > 0 {
            if let Some((_, frames)) = app.screenshot.clone() {
                static TIMES: std::sync::Mutex<Vec<f32>> = std::sync::Mutex::new(Vec::new());
                // PREPDECK_BENCH_MUTE=<frame>: mute the vocals at that frame (the stem waveform).
                if std::env::var("PREPDECK_BENCH_MUTE")
                    .ok()
                    .and_then(|v| v.parse::<u32>().ok())
                    == Some(frames)
                {
                    eprintln!(
                        "bench: stems ready at the mute {}",
                        app.player.state.lock().stems.is_some()
                    );
                    app.player.state.lock().stem_on[3] = false;
                }
                if frames == 60 {
                    if !app.px.muted {
                        app.toggle_mute();
                    }
                    if !app.playing() {
                        app.play_pause();
                    }
                }
                let mut t = TIMES.lock().unwrap();
                if frames > 90 {
                    t.push(bench_t0.elapsed().as_secs_f32() * 1000.0);
                }
                if frames == 119 + bench && !t.is_empty() {
                    let mut v = t.clone();
                    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    let avg = v.iter().sum::<f32>() / v.len() as f32;
                    eprintln!(
                        "bench: {} frames, update avg {:.2} ms, median {:.2}, p95 {:.2}, max {:.2}",
                        v.len(),
                        avg,
                        v[v.len() / 2],
                        v[v.len() * 95 / 100],
                        v[v.len() - 1]
                    );
                    use std::sync::atomic::Ordering::Relaxed;
                    eprintln!(
                        "bench: stems ready {}, separating {:?}, stem error {:?}",
                        app.player.state.lock().stems.is_some(),
                        app.stem.separating,
                        app.stem.error_for(app.deck.track)
                    );
                    eprintln!(
                        "bench: mixer meters deck 1 {:.1} dB, master {:.1} dB",
                        app.px.mix[0].shown_db[0], app.px.master_db[0]
                    );
                    if app.player.buffer_load_percent().is_some() {
                        let (peak, over) = app.player.buffer_load_history();
                        eprintln!("bench: audio callback peak {peak:.1}% of buffer period, {over} over-budget callbacks since output opened");
                    }
                    eprintln!("bench: audio callback lock contentions {}, lock timeouts {} (sampler {}, decks {}, effects rack {})",
                        audio::AUDIO_CONTENDED.load(Relaxed), audio::AUDIO_DROPPED.load(Relaxed),
                        audio::SAMPLER_LOCK_TIMEOUTS.load(Relaxed), audio::DECK_LOCK_TIMEOUTS.load(Relaxed), audio::RACK_LOCK_TIMEOUTS.load(Relaxed));
                    eprintln!(
                        "bench: audio callback panics {}, effects bypassed {}",
                        audio::AUDIO_PANICS.load(Relaxed),
                        audio::FX_BYPASSED.load(Relaxed)
                    );
                }
            }
        }
        // --screenshot: draw ~120 frames, then save the window picture and quit.
        if let Some((path, frames)) = app.screenshot.clone() {
            let shot = ctx.input(|i| {
                i.events.iter().find_map(|e| {
                    if let egui::Event::Screenshot { image, .. } = e {
                        Some(image.clone())
                    } else {
                        None
                    }
                })
            });
            if let Some(img) = shot {
                let [w, h] = img.size;
                let mut buf = image::RgbaImage::new(w as u32, h as u32);
                for (i, px) in img.pixels.iter().enumerate() {
                    let [r, g, b, a] = px.to_srgba_unmultiplied();
                    buf.put_pixel((i % w) as u32, (i / w) as u32, image::Rgba([r, g, b, a]));
                }
                if let Some(parent) = std::path::Path::new(&path).parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = buf.save(&path);
                self.frame_stats.finish_at_exit();
                applog::session_closed();
                std::process::exit(0);
            }
            // Taken once the launch-time rekordbox sync has finished, so the picture shows the
            // synced library (up to ~20 s).
            static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if frames >= 120 + bench
                && (app.rb_job.is_none() || frames >= 1200 + bench)
                && !ASKED.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                if let Ok(report) = std::env::var("PREPDECK_CONTRAST") {
                    contrast::dump(ctx, &report);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            if frames > 1500 + bench {
                applog::session_closed();
                std::process::exit(1);
            }
            app.screenshot = Some((path, frames + 1));
            if !feel_selftest::idle_probe() {
                ctx.request_repaint();
            }
        }
    }
}

fn bench_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PREPDECK_BENCH").is_ok())
}

fn recordbox_actions() -> Vec<&'static str> {
    app::ACTIONS.iter().map(|a| a.0).collect()
}

/// F11 also works inside a search field. An explicit key binding for another action wins.
fn window_fullscreen(
    prefs: &app::Prefs,
    ctx: &egui::Context,
    library: Option<&mut DetachedLibrary>,
) {
    let fullscreen = ctx.input_mut(|i| {
        if !i.focused {
            return None;
        }
        let mut toggle = false;
        i.events.retain(|event| {
            if let egui::Event::Key {
                key: egui::Key::F11,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            {
                if modifiers.is_none() && !keycmd::custom_f11_binding(prefs) {
                    toggle |= !repeat;
                    return false;
                }
            }
            true
        });
        toggle.then(|| !i.viewport().fullscreen.unwrap_or(false))
    });
    if let Some(fullscreen) = fullscreen {
        set_window_fullscreen(ctx, ctx.viewport_id(), library, fullscreen);
    }
}

fn set_window_fullscreen(
    ctx: &egui::Context,
    origin: egui::ViewportId,
    library: Option<&mut DetachedLibrary>,
    fullscreen: bool,
) {
    #[cfg(target_os = "linux")]
    if x11_fullscreen::toggle(ctx, origin, library.is_some()) {
        if let Some(window) = library {
            window.pending_fullscreen = None;
        }
        return;
    }
    let root = egui::ViewportId::ROOT;
    let library_id = DetachedLibrary::id();
    if let Some(window) = library.filter(|_| origin == root || origin == library_id) {
        let peer = if origin == root { library_id } else { root };
        window.pending_fullscreen = None;
        let peer_needs_change = ctx.input(|i| {
            i.raw
                .viewports
                .get(&peer)
                .is_some_and(|v| !v.close_requested() && v.fullscreen != Some(fullscreen))
        });
        if peer_needs_change {
            // Native backends can activate a window entering fullscreen. eframe does not order
            // commands across viewports in one update, so transition the initiating window last.
            ctx.send_viewport_cmd_to(peer, egui::ViewportCommand::Fullscreen(fullscreen));
            window.pending_fullscreen = Some(PendingFullscreen {
                origin,
                fullscreen,
                root_pass: ctx.cumulative_pass_nr_for(root),
            });
            ctx.request_repaint_of(root);
            return;
        }
    }
    ctx.send_viewport_cmd_to(origin, egui::ViewportCommand::Fullscreen(fullscreen));
}

const HOT_CUE_DIGITS: [egui::Key; 8] = [
    egui::Key::Num1,
    egui::Key::Num2,
    egui::Key::Num3,
    egui::Key::Num4,
    egui::Key::Num5,
    egui::Key::Num6,
    egui::Key::Num7,
    egui::Key::Num8,
];

/// A supported logical symbol (e.g. `!` or `/`) can mask the shifted number key. Only
/// fall back for a clear-cue binding, and let an existing logical binding take precedence.
fn clear_hot_key(
    prefs: &app::Prefs,
    performance: bool,
    key: egui::Key,
    digit: egui::Key,
    mods: &egui::Modifiers,
) -> egui::Key {
    if !mods.shift
        || HOT_CUE_DIGITS.contains(&key)
        || matches!(key, egui::Key::Num0 | egui::Key::Num9)
    {
        return key;
    }
    let logical = app::Shortcut::from_event(key, mods);
    let physical = app::Shortcut {
        key: digit,
        ..logical
    };
    // Shift can turn a keypad number into its navigation key (e.g. keypad 2 => Down).
    // The dedicated arrow keys have a different physical key. Honor explicit navigation bindings.
    use egui::Key::*;
    let keypad_navigation = matches!(
        (digit, key),
        (Num1, End)
            | (Num2, ArrowDown)
            | (Num3, PageDown)
            | (Num4, ArrowLeft)
            | (Num6, ArrowRight)
            | (Num7, Home)
            | (Num8, ArrowUp)
    );
    let mut clear = false;
    for (action, _, _, _) in app::ACTIONS {
        if !performance && sampler_ext::is_sampler_action(action) {
            continue;
        }
        let binding = prefs.shortcut_for(action);
        if binding.is_some_and(|sc| {
            sc.key == key && sc.mods_match(mods, matches!(action, "jump_back" | "jump_fwd"))
        }) && (!keypad_navigation || prefs.keymap.contains_key(action))
        {
            return key;
        }
        if binding == Some(physical) {
            if clear || !action.starts_with("clear_hot") {
                return key;
            }
            clear = true;
        }
    }
    if clear {
        digit
    } else {
        key
    }
}

/// egui reports repeats by logical key. Shift can change that key while a digit is held.
/// Keep the original press through its repeat and release; raw input stays available to editors.
fn shortcut_key_events(app: &App, ctx: &egui::Context) -> Vec<egui::Event> {
    #[derive(Clone, Copy, Default)]
    enum DigitState {
        #[default]
        Unknown,
        Released,
        Held(egui::Key, egui::Modifiers),
    }
    type HeldDigits = [DigitState; 8];
    let id = egui::Id::new((ctx.viewport_id(), "held_hot_cue_digits"));
    let mut events: Vec<_> = ctx.input(|i| {
        i.events
            .iter()
            .filter(|e| matches!(e, egui::Event::Key { .. }))
            .cloned()
            .collect()
    });
    if !ctx.input(|i| i.focused) {
        ctx.data_mut(|d| d.remove::<HeldDigits>(id));
    } else if !events.is_empty() {
        ctx.data_mut(|d| {
            let held = d.get_temp_mut_or_default::<HeldDigits>(id);
            for event in &mut events {
                let egui::Event::Key {
                    key,
                    physical_key: Some(digit),
                    modifiers,
                    pressed,
                    repeat,
                } = event
                else {
                    continue;
                };
                let Some(slot) = HOT_CUE_DIGITS.iter().position(|n| n == digit) else {
                    continue;
                };
                if *pressed {
                    match held[slot] {
                        DigitState::Held(initial_key, initial_mods) => {
                            *repeat = true;
                            (*key, *modifiers) = (initial_key, initial_mods);
                        }
                        state => {
                            // A known physical release starts a new press even if the old
                            // logical symbol is still down in egui. After focus loss, honor repeat.
                            if matches!(state, DigitState::Released) {
                                *repeat = false;
                            }
                            *key = clear_hot_key(
                                &app.prefs,
                                app.performance(),
                                *key,
                                *digit,
                                modifiers,
                            );
                            held[slot] = DigitState::Held(*key, *modifiers);
                        }
                    }
                } else if let DigitState::Held(initial_key, initial_mods) =
                    std::mem::replace(&mut held[slot], DigitState::Released)
                {
                    (*key, *modifiers) = (initial_key, initial_mods);
                }
            }
        });
    }
    events
}

fn step_list_selection(app: &mut App, up: bool) {
    if app.list_dirty {
        app.rebuild_list();
    }
    if !app.list.is_empty() {
        let cur = app.anchor.unwrap_or(0);
        let next = if up {
            cur.saturating_sub(1)
        } else {
            (cur + 1).min(app.list.len() - 1)
        };
        let next = if app.anchor.is_none() { 0 } else { next };
        app.set_anchor(next);
        app.selected.clear();
        app.selected.insert(app.list[next]);
        app.scroll_to_selected = true;
    }
}

fn shortcuts(app: &mut App, ctx: &egui::Context) {
    if app.ext.cleanup.is_none() {
        keycmd::frame(app, ctx);
    }
    let key_events = shortcut_key_events(app, ctx);
    let was_released = |binding: Option<app::Shortcut>| {
        binding.is_some_and(|sc| {
            key_events.iter().any(|event| match event {
                egui::Event::Key {
                    key,
                    physical_key,
                    modifiers,
                    pressed: false,
                    ..
                } if *key == sc.key => {
                    !physical_key.is_some_and(|k| HOT_CUE_DIGITS.contains(&k))
                        || sc.mods_match(modifiers, false)
                }
                _ => false,
            })
        })
    };
    // Previews never outlive what holds them: losing the window's focus ends them (key-up
    // events are not delivered then), and a hot-cue preview ends once neither a hot-cue key nor
    // a mouse button is held.
    if !ctx.input(|i| i.focused) {
        if app.deck.cue_preview {
            app.cue_up();
        }
        if app.deck.hot_preview.is_some() {
            app.hot_cue_up();
        }
        // A Search key held when the window lost focus is never seen released.
        if app.searching() != 0
            && !ctx.input(|i| i.pointer.any_down())
            && !app.midi.search_held(app.px.active)
        {
            app.search(0);
        }
        return;
    }
    if app.deck.hot_preview.is_some() {
        let hot_held = (1..=8).any(|n| {
            app.prefs
                .key_for(&format!("hot{n}"))
                .map(|k| ctx.input(|i| i.key_down(k)))
                .unwrap_or(false)
        });
        if !hot_held && !ctx.input(|i| i.pointer.any_down()) && !keycmd::holding(app.px.active) {
            app.hot_cue_up();
        }
    }
    if app.ext.cleanup.is_some() {
        return;
    }
    let popup = popup_owns_keyboard(app, ctx);
    if ui_edit::is_edit(app) {
        if !popup && app.edit.modal.is_none() && !ctx.wants_keyboard_input() {
            if ctx.viewport_id() == DetachedLibrary::id() {
                let (up, down, load) = ctx.input_mut(|i| {
                    (
                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                        i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                        i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    )
                });
                if up || down {
                    if app.dialogs.ext.focus_tree {
                        prefs_ext::tree_step(app, if up { -1 } else { 1 });
                    } else {
                        step_list_selection(app, up);
                    }
                }
                if load {
                    if let Some(id) = app.anchor_id.filter(|id| app.list.contains(id)) {
                        app.load_track(id);
                    }
                }
            }
            ui_edit::keys(app, ctx);
        }
        return;
    }
    // Library edit Undo/Redo (text fields keep their own undo while they are being edited).
    if !popup && !ctx.wants_keyboard_input() {
        let (z, shift) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::Z),
                i.modifiers.shift,
            )
        });
        if z {
            if shift {
                app.redo_edit();
            } else {
                app.undo_edit();
            }
        }
    }
    // Key releases end cue/hot-cue previews even while a text field has focus, so a preview
    // can never be left playing.
    if ctx.wants_keyboard_input() && !popup {
        let rel = |p: &app::Prefs, a: &str| was_released(p.shortcut_for(a));
        let cue_rel = rel(&app.prefs, "cue");
        let hot_rel = (1..=8).any(|n| rel(&app.prefs, &format!("hot{n}")));
        if app.deck.cue_preview && cue_rel {
            app.cue_up();
        }
        if app.deck.hot_preview.is_some() && hot_rel {
            app.hot_cue_up();
        }
        return;
    }
    use egui::Key;
    let shortcuts: std::collections::HashMap<&str, app::Shortcut> = recordbox_actions()
        .iter()
        .filter(|a| keycmd::old_loop_runs(&app.prefs, a))
        .filter_map(|a| app.prefs.shortcut_for(a).map(|k| (*a, k)))
        .collect();
    // A press of the action's key with exactly its modifiers (beat jumps also take Shift).
    // The sampler deck's keys work in PERFORMANCE mode only, and there they come before
    // another action on the same key (they are rekordbox's Performance preset).
    let perf = app.performance();
    let smp_keys: Vec<app::Shortcut> = if perf {
        shortcuts
            .iter()
            .filter(|(a, _)| sampler_ext::is_sampler_action(a))
            .map(|(_, s)| *s)
            .collect()
    } else {
        vec![]
    };
    let hit = |a: &str, repeats: bool| {
        // Suppress new background actions, including repeats. Keep the release
        // paths below for CUE, hot cues, search and gated sampler pads.
        if popup {
            return false;
        }
        let Some(sc) = shortcuts.get(a) else {
            return false;
        };
        if sampler_ext::is_sampler_action(a) {
            if !perf {
                return false;
            }
        } else if smp_keys.contains(sc) {
            return false;
        }
        let free_shift = a == "jump_back" || a == "jump_fwd";
        key_events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat, modifiers, .. } if *key == sc.key && (repeats || !*repeat) && sc.mods_match(modifiers, free_shift)))
    };
    let pressed = |a: &str| hit(a, true);
    let released = |a: &str| was_released(shortcuts.get(a).copied());
    let first = |a: &str| hit(a, false);
    let shift = ctx.input(|i| i.modifiers.shift);
    let cmd_a = !popup && ctx.input(|i| i.modifiers.command && i.key_pressed(Key::A));
    let (up, down, enter, left, right) = (
        pressed("list_up"),
        pressed("list_down"),
        pressed("load"),
        pressed("jump_back"),
        pressed("jump_fwd"),
    );
    // Delete also answers to Backspace when it is on its default key.
    let del = pressed("remove")
        || (!popup
            && shortcuts.get("remove").map(|s| s.name()) == Some("Delete".into())
            && ctx.input(|i| i.key_pressed(Key::Backspace) && i.modifiers.is_none()));
    if first("play") {
        app.play_pause();
    }
    if first("cue") {
        app.cue_down();
    }
    if released("cue") {
        app.cue_up();
    }
    if first("memory") {
        app.memory_set();
    }
    for k in 0..8 {
        let id = format!("hot{}", k + 1);
        if first(&id) {
            app.hot_cue_down(k as i32);
        }
        if released(&id) {
            app.hot_cue_up();
        }
    }
    // One-shot actions (prefs_ext.rs). A shortcut the menu bar holds as an accelerator is
    // the menu's to answer.
    let mut acts = vec![];
    for (id, _, _, _) in app::ACTIONS {
        if prefs_ext::HELD_ACTIONS.contains(&id) || menus::owns_shortcut(app, id) {
            continue;
        }
        if let Some(act) = prefs_ext::Act::parse(id) {
            if hit(id, act.repeats()) {
                acts.push(act);
            }
        }
    }
    for act in acts {
        prefs_ext::run_action(app, act);
    }
    // A sampler pad's key let go: gate samples stop.
    if perf {
        for n in 0..16usize {
            if released(&format!("smp_play{}", n + 1)) {
                app.sampler_pad_up(n);
            }
        }
    }
    // Search Backward / Forward run while their key is held.
    for (id, dir) in [("search_back", -1), ("search_fwd", 1)] {
        if first(id) {
            app.search(dir);
        } else if released(id) && app.searching() == dir {
            app.search(0);
        }
    }
    // Change Focus: with the keyboard focus on the Tree View the arrows move there.
    let tree = app.dialogs.ext.focus_tree;
    if tree && (left || right) {
        prefs_ext::tree_expand(app, right);
    }
    if tree && (up || down) {
        prefs_ext::tree_step(app, if up { -1 } else { 1 });
    }
    let (left, right, up, down) = (left && !tree, right && !tree, up && !tree, down && !tree);
    // In loop adjust the arrows move the loop edge (Shift: 1 ms) instead of jumping.
    if (left || right) && app.deck.x.loop_adjust != 0 && app.loop_active().is_some() {
        app.loop_adjust_step(if left { -1 } else { 1 }, shift);
    } else if left {
        app.beat_jump(-if shift { 1.0 } else { app.prefs.beat_jump });
    } else if right {
        app.beat_jump(if shift { 1.0 } else { app.prefs.beat_jump });
    }
    if up || down {
        step_list_selection(app, up);
    }
    if enter {
        if let Some(id) = app.anchor_id.filter(|id| app.list.contains(id)) {
            app.load_track(id);
        }
    }
    if cmd_a {
        app.selected = app.list.iter().copied().collect();
    }
    if del && !app.selected.is_empty() {
        if let Some(pl) = app.is_manual_playlist() {
            let s = app.selected.clone();
            app.remove_from_playlist(pl, &s);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeckOptions {
    pub disable_load: bool,
    pub disable_play: bool,
}

impl DeckOptions {
    fn from_args(args: &[String]) -> Self {
        Self {
            disable_load: args.iter().any(|arg| arg == "--disable-load"),
            disable_play: args.iter().any(|arg| arg == "--disable-play"),
        }
    }
}

#[cfg(test)]
mod launch_tests {
    use super::{decks_drawable_for_transport, DeckOptions};

    #[test]
    fn minimized_decks_use_the_hidden_transport_cadence() {
        assert!(decks_drawable_for_transport(true, None));
        assert!(decks_drawable_for_transport(true, Some(false)));
        assert!(!decks_drawable_for_transport(true, Some(true)));
        assert!(!decks_drawable_for_transport(false, Some(false)));
    }

    /// The repaint delay egui reports after one frame that runs `request` (#97).
    fn repaint_delay_after(request: impl FnMut(&super::egui::Context)) -> std::time::Duration {
        use super::egui;
        let ctx = egui::Context::default();
        // A new context draws its first frames at once; let it settle.
        for _ in 0..3 {
            let _ = ctx.run(egui::RawInput::default(), |_| {});
        }
        let raw = egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        ctx.run(raw, request).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    #[test]
    fn the_recorder_keeps_its_36_ms_and_leaves_running_decks_to_the_frame_cap() {
        use super::{
            request_rec_redraw,
            ui_rec::{RecFrames, HIDDEN_PERIOD_S, METER_PERIOD_S},
        };
        use std::time::Duration;
        let meter = RecFrames {
            busy: false,
            meter: true,
        };
        let busy = RecFrames {
            busy: true,
            meter: false,
        };
        assert_eq!(repaint_delay_after(|_| {}), Duration::MAX);
        // Stopped transport: the meter's own 36 ms, not 36 ms less egui's predicted_dt (~20 ms).
        let idle = repaint_delay_after(|ctx| request_rec_redraw(ctx, meter, false, Some(false)));
        assert!(
            (idle.as_secs_f32() - METER_PERIOD_S).abs() < 0.001,
            "{idle:?}"
        );
        let hidden = repaint_delay_after(|ctx| request_rec_redraw(ctx, busy, false, Some(true)));
        assert!(
            (hidden.as_secs_f32() - HIDDEN_PERIOD_S).abs() < 0.001,
            "{hidden:?}"
        );
        // Running transport: no recorder frames ahead of the playback cap, shown or minimized.
        for minimized in [None, Some(false), Some(true)] {
            let delay = repaint_delay_after(|ctx| request_rec_redraw(ctx, meter, true, minimized));
            assert_eq!(delay, Duration::MAX, "minimized {minimized:?}");
        }
    }

    #[test]
    fn redocking_defers_size_constraints_until_the_window_manager_restores_the_player() {
        use super::{egui, restore_docked_size, DetachedLibrary, MAIN_MIN_SIZE};
        let ctx = egui::Context::default();
        let original = egui::vec2(1440.0, 840.0);
        let mut raw = egui::RawInput::default();
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .maximized = Some(true);
        let mut pending = None;
        let output = ctx.run(raw, |ctx| {
            let window = DetachedLibrary {
                builder: Default::default(),
                docked_size: Some(original),
                deck_window_height: 312.0,
                pending_fullscreen: None,
            };
            pending = window.reattach(ctx);
        });
        assert_eq!(pending, Some(original));
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .all(|cmd| !matches!(
                cmd,
                egui::ViewportCommand::MinInnerSize(_) | egui::ViewportCommand::InnerSize(_)
            )));
        let output = ctx.run(Default::default(), |ctx| {
            restore_docked_size(ctx, pending.take())
        });
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(commands.iter().any(
            |cmd| matches!(cmd, egui::ViewportCommand::MinInnerSize(size) if *size == MAIN_MIN_SIZE)
        ));
        assert!(commands
            .iter()
            .any(|cmd| matches!(cmd, egui::ViewportCommand::InnerSize(size) if *size == original)));
    }

    #[test]
    fn library_opens_in_the_main_windows_fullscreen_mode() {
        use super::{egui, DetachedLibrary};
        for (fullscreen, maximized) in [(true, false), (false, true), (false, false)] {
            let mut raw = egui::RawInput::default();
            let main = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            main.fullscreen = Some(fullscreen);
            main.maximized = Some(maximized);
            let _ = egui::Context::default().run(raw, |ctx| {
                let library = DetachedLibrary::open(ctx, 256.0);
                assert_eq!(library.builder.fullscreen, Some(fullscreen));
                assert_eq!(library.builder.maximized, None);
            });
        }
    }

    #[test]
    fn deck_switches_are_independent_and_session_only() {
        for (args, load, play) in [
            (vec![], false, false),
            (vec!["--disable-load"], true, false),
            (vec!["--disable-play"], false, true),
            (vec!["--disable-play", "--disable-load"], true, true),
        ] {
            let args: Vec<_> = args.into_iter().map(String::from).collect();
            assert_eq!(
                DeckOptions::from_args(&args),
                DeckOptions {
                    disable_load: load,
                    disable_play: play
                }
            );
        }
    }
}

fn create_session(
    cc: &eframe::CreationContext<'_>,
    screenshot: Option<String>,
    deck_options: DeckOptions,
    link_config: Option<pro_link_follow::Config>,
    graphics_note: Option<String>,
    renderer_start: renderer::Start,
) -> Box<Gui> {
    let shot_mode = screenshot.is_some();
    let mut app = App::new(cc, screenshot, deck_options);
    if let Some(config) = link_config.filter(|_| !deck_options.disable_play && !shot_mode) {
        match pro_link_follow::Follower::start(config) {
            Ok(follower) => {
                app.link_follow = Some(follower);
                app.toast(
                    "LINK tempo is disarmed. To enable it, use Preferences > DJ System > Others.",
                );
            }
            Err(error) => app.toast_err(format!("PRO DJ LINK listener did not start: {error}")),
        }
    }
    if let Some(note) = graphics_note {
        app.toast_err(note);
    }
    Box::new(Gui {
        app,
        pending_docked_size: None,
        shutdown: Default::default(),
        frame_stats: Default::default(),
        renderer_start,
        renderer_frames: 0,
        ui_panics: UiPanics::default(),
    })
}

fn main() -> eframe::Result<()> {
    // First, while this is the only thread: sizes Rayon's global pool for CPU STEMS, lowers its
    // threads and sets RAYON_NUM_THREADS for Candle (#297).
    jobs::init_compute_pool();
    let mut native_args = std::env::args_os().skip(1);
    let native_mode = native_args.next();
    if native_mode.as_deref() == Some(std::ffi::OsStr::new("--dvs-check")) {
        if let Err(error) = dvs_check::cli(native_args) {
            eprintln!("DVS input check failed: {error}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if native_mode.as_deref() == Some(std::ffi::OsStr::new("--inspect-onelibrary")) {
        if let Err(error) = onelibrary::cli(native_args) {
            eprintln!("OneLibrary inspection failed: {error:#}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if midi_cover::cli() {
        return Ok(());
    }
    let args: Vec<String> = std::env::args().collect();
    if args
        .iter()
        .skip(1)
        .any(|arg| arg == "--help" || arg == "-h")
    {
        println!("Usage: recordbox [--disable-load] [--disable-play] [--mp3-timeline legacy|rekordbox] [--screenshot FILE] [--stems-cpu] [--stems-status | --stems-device | --compare-stems FILE]\n\n  --disable-load  Disable loading tracks into decks for this session.\n  --disable-play  Disable audio playback and previews for this session.\n  --mp3-timeline legacy|rekordbox\n                  Select the MP3 sample clock for this session. Legacy opens your usual library.\n                  Rekordbox uses a separate collection and a different MP3 time origin.\n                  Audition imported cues and grids before export or write-back.\n  --screenshot    Save a picture of the window to FILE and exit.\n  --stems-cpu     Use CPU separation for this session.\n  --stems-status  Show build, system memory and local model status without starting inference.\n  --stems-device  Check the selected separation device and exit.\n  --compare-stems FILE  Compare GPU and CPU separation of one local track and exit.");
        println!("USB inspection: recordbox --inspect-onelibrary USB_ROOT [--playlist ID [--classic-playlist ID]]");
        println!("  --midi-coverage FILE  Report software support for MIDI inputs and outputs in one mapping CSV and exit.");
        println!("  --midi-coverage-summary FILE [FILE ...]  Compare mapping coverage as JSON without opening any MIDI ports.");
        println!("  --midi-ports          List the available input and output port names.");
        println!("  --dvs-check FILE.wav  Check a stereo timecode recording without opening any audio devices.");
        println!("  --audio-devices       List the audio outputs recordbox can open and exit.");
        println!(
            "  --midi-probe PORT [SECONDS]    Listen to one named controller input (default 10 s)."
        );
        #[cfg(feature = "rmx-hid")]
        println!("  --rmx-hid             Use the original Hercules DJ Console Rmx over HID.\n  --rmx-hid-probe       Inspect original Rmx input for up to ten seconds and exit.\n  --rmx-hid-lights-probe  Cycle the ten documented Rmx lamps over HID and exit.");
        #[cfg(feature = "x1-usb")]
        println!("  --x1-usb              Use the first Native Instruments Traktor Kontrol X1 over USB (needs WinUSB on Windows).\n  --x1-usb-probe        Light each X1 lamp, print its reports for up to ten seconds and exit.");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        println!("  --midi-virtual NAME [SECONDS]  Create a temporary virtual controller that sends a test note.");
        println!("  --link-follow IPv4:SOURCE:DECK  Listen for PRO DJ LINK tempo from player 1-6 or mixer.\n                               Arm the selected local deck in Preferences > DJ System > Others.");
        println!(
            "  --package-check       Say which download suits this computer, and why, then exit."
        );
        #[cfg(target_os = "macos")]
        println!("  --stems-demo-check    Separate Demo Loop 1 offline using installed HTDemucs and a temporary cache.");
        return Ok(());
    }
    if args.iter().skip(1).any(|arg| arg == "--package-check") {
        print!("{}", package_advice::assess(true).report());
        return Ok(());
    }
    if let Some(result) = midi::diagnostics::cli(&args[1..]) {
        if let Err(error) = result {
            eprintln!("MIDI diagnostic failed: {error:#}");
            std::process::exit(2);
        }
        return Ok(());
    }
    if args.iter().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--rmx-hid" | "--rmx-hid-probe" | "--rmx-hid-lights-probe"
        )
    }) {
        #[cfg(not(feature = "rmx-hid"))]
        {
            eprintln!("This build has no Rmx HID support. Build with --features rmx-hid.");
            std::process::exit(2);
        }
        #[cfg(feature = "rmx-hid")]
        {
            if args
                .iter()
                .skip(1)
                .any(|arg| arg == "--rmx-hid-lights-probe")
            {
                if args.len() != 2 {
                    eprintln!("Use --rmx-hid-lights-probe by itself.");
                    std::process::exit(2);
                }
                if let Err(error) = midi::rmx_hid::lights_probe() {
                    eprintln!("Rmx HID lights probe failed: {error:#}");
                    std::process::exit(2);
                }
                return Ok(());
            }
            if args.iter().skip(1).any(|arg| arg == "--rmx-hid-probe") {
                if args.len() != 2 {
                    eprintln!("Use --rmx-hid-probe by itself.");
                    std::process::exit(2);
                }
                if let Err(error) = midi::rmx_hid::probe() {
                    eprintln!("Rmx HID probe failed: {error:#}");
                    std::process::exit(2);
                }
                return Ok(());
            }
            midi::rmx_hid::request();
        }
    }
    if args
        .iter()
        .skip(1)
        .any(|arg| matches!(arg.as_str(), "--x1-usb" | "--x1-usb-probe"))
    {
        #[cfg(not(feature = "x1-usb"))]
        {
            eprintln!(
                "This build has no Traktor Kontrol X1 USB support. Build with --features x1-usb."
            );
            std::process::exit(2);
        }
        #[cfg(feature = "x1-usb")]
        {
            if args.iter().skip(1).any(|arg| arg == "--x1-usb-probe") {
                if args.len() != 2 {
                    eprintln!("Use --x1-usb-probe by itself.");
                    std::process::exit(2);
                }
                if let Err(error) = midi::x1_usb::probe() {
                    eprintln!("X1 USB probe failed: {error:#}");
                    std::process::exit(2);
                }
                return Ok(());
            }
            midi::x1_usb::request();
        }
    }
    if args.iter().skip(1).any(|arg| arg == "--audio-devices") {
        // The names Preferences > Audio offers and saves (#61), ASIO drivers included in builds
        // that have ASIO.
        match audio::Player::output_devices_within(std::time::Duration::from_secs(10)) {
            Some(names) => {
                for name in names {
                    println!("{name}");
                }
                return Ok(());
            }
            None => {
                eprintln!("Listing audio outputs did not finish within 10 seconds.");
                std::process::exit(1);
            }
        }
    }
    let timeline = audio::Mp3Timeline::from_args(&args[1..]).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });
    timeline.initialize();
    if timeline == audio::Mp3Timeline::Rekordbox {
        eprintln!(
            "MP3 timeline: rekordbox. Separate collection: {}",
            db::data_dir_for_inspection().join("library.db").display()
        );
    }
    if args.iter().any(|a| a == "--stems-cpu") {
        stems::force_cpu();
    }
    #[cfg(target_os = "macos")]
    if args.iter().any(|a| a == "--stems-demo-check") {
        if args
            .iter()
            .skip(1)
            .any(|a| !matches!(a.as_str(), "--stems-demo-check" | "--stems-cpu"))
        {
            eprintln!("Use --stems-demo-check alone or with --stems-cpu.");
            std::process::exit(2);
        }
        let models = db::shared_data_dir_for_inspection().join("models");
        match stems::demo_check::run(&models) {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("STEMS demo check failed ({error})");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--stems-status") {
        println!("{}", stems::status_report());
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--compare-stems") {
        let result = args
            .get(i + 1)
            .ok_or_else(|| anyhow::anyhow!("Supply a local audio file after --compare-stems"))
            .and_then(|path| stems::compare_track(path));
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--stems-device") {
        println!("STEMS backend: {}", stems::backend_label());
        // Windows ML: every catalog provider, including ones that need an approved download.
        for note in stems::provider_notes() {
            println!("Windows ML provider: {note}");
        }
        return Ok(());
    }
    // One copy per library (#95). A second copy on the same data folder would load
    // the same library, prefs and stems cache, and whichever closed last would
    // overwrite what the other saved. The command-line tools above stay usable
    // while the app is open.
    let data = db::shared_data_dir();
    let claim = instance::claim(&data);
    if matches!(claim, instance::Claim::Busy) {
        eprintln!("recordbox is already running with this library.");
        if !args.iter().any(|a| a == "--screenshot") {
            instance::tell_already_running();
        }
        std::process::exit(3);
    }
    applog::init(&data);
    applog::startup(&args[1..]);
    if let instance::Claim::Unavailable(error) = claim {
        applog::warn(format!(
            "could not lock the data folder against a second copy: {error}"
        ));
    }
    let deck_options = DeckOptions::from_args(&args[1..]);
    let link_config = match pro_link_follow::Config::from_args(&args[1..]) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("PRO DJ LINK: {error}");
            std::process::exit(2);
        }
    };
    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1).cloned());
    let shot_mode = screenshot.is_some();
    // Fixed review captures only; do not change the desktop window or saved preferences.
    let inner_size = if shot_mode {
        match std::env::var("PREPDECK_SHOT_SIZE").as_deref() {
            Ok("1280x800") => [1280.0, 800.0],
            Ok("1920x1080") => [1920.0, 1080.0],
            _ => [1512.0, 921.0],
        }
    } else {
        [1512.0, 921.0]
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("recordbox")
        .with_inner_size(inner_size)
        .with_min_inner_size(MAIN_MIN_SIZE);
    // The recordbox mark as the window and Dock icon.
    if let Some(icon) = brand::app_icon(brand::system_dark()) {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    if shot_mode {
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    let (first, graphics_note) = renderer::for_this_start(&data, &args[1..]);
    let t0 = std::time::Instant::now();
    let gl_workaround =
        gl_debug::for_this_start(gl_debug::saved(&data), gl_debug::env_setting().as_deref());
    // From here an exit that does not close the window or return from main is reported by
    // the next start (#94).
    applog::session_started();
    let mut session: Option<Box<Gui>> = None;
    // macOS Quit and screenshot runs can terminate inside eframe. They still
    // need the original on_exit path. Desktop Windows and Linux return to main.
    let defer_exit = !shot_mode && cfg!(any(windows, target_os = "linux"));
    let data_for_windows = data.clone();
    let result = renderer::run_windows(&data, first, defer_exit, |renderer_start, attempt| {
        let data = data_for_windows.as_path();
        let graphics = renderer_start.renderer;
        let mut options = graphics.options(viewport.clone());
        applog::info(format!(
            "graphics: {} selected for this start",
            graphics.label()
        ));
        if shot_mode {
            options.event_loop_builder = Some(Box::new(|b| {
                #[cfg(target_os = "macos")]
                {
                    use winit::platform::macos::EventLoopBuilderExtMacOS;
                    b.with_activate_ignoring_other_apps(false);
                }
                let _ = b;
            }));
            options.run_and_return = false;
        }
        let session = &mut session;
        let screenshot = screenshot.clone();
        let note = if attempt.reopened {
            None
        } else {
            graphics_note.clone()
        };
        eframe::run_native(
            "recordbox",
            options,
            Box::new(move |cc| {
                #[cfg(target_os = "linux")]
                x11_fullscreen::install(cc);
                log_gl_driver(cc);
                if let Some(line) = gl_debug::install(cc, gl_workaround) {
                    eprintln!("{line}");
                    applog::info(line);
                }
                // NVIDIA's OpenGL driver keeps memory for every frame (#97). With no renderer ever
                // chosen, the next start tries Direct3D 12; benchmarks and screenshots never decide.
                let switching = !shot_mode
                    && gl_debug::nvidia_opengl()
                    && renderer_start.arm_direct3d12_after_nvidia_opengl(data);
                log_wgpu_adapter(cc, attempt);
                // Each start and renderer swap has a new context. Join meshes where it saves
                // buffer uploads: OpenGL by default except on AMD's driver, or as
                // RECORDBOX_MESH_BATCHING says (#297).
                let painter = frame_uploads::Painter::of(cc);
                let joined = frame_uploads::install(&cc.egui_ctx, painter);
                applog::info(format!(
                    "graphics: mesh joining {} ({painter:?})",
                    if joined { "on" } else { "off" }
                ));
                #[cfg(windows)]
                win_pointer::configure();
                let replacing = session.is_some();
                let gui = session.get_or_insert_with(|| {
                    create_session(
                        cc,
                        screenshot,
                        deck_options,
                        link_config,
                        note,
                        renderer_start,
                    )
                });
                if replacing {
                    gui.replace_display(&cc.egui_ctx, renderer_start);
                } else if attempt.reopened {
                    gui.app.toast(format!(
                        "Display started with {} after a graphics error.",
                        graphics.label()
                    ));
                }
                if switching {
                    gui.app.toast("NVIDIA's OpenGL driver keeps memory for every frame drawn on some PCs, so Recordbox will draw with Direct3D 12 from the next start. You can change this in Preferences → View → Graphics.");
                }
                if bench_on() {
                    eprintln!(
                        "bench: ready to draw {:.0} ms after launch",
                        t0.elapsed().as_secs_f32() * 1000.0
                    );
                }
                #[cfg(all(windows, target_pointer_width = "64"))]
                win_close::install(cc);
                #[cfg(unix)]
                exit_request::install_signal_handlers(cc.egui_ctx.clone());
                attempt.in_renderer = true;
                Ok(Box::new(Window {
                    gui,
                    attempt,
                    defer_exit,
                }))
            }),
        )
    });
    if defer_exit {
        if let Some(gui) = session.as_deref_mut() {
            eframe::App::on_exit(gui, None);
        }
    }
    drop(session);
    applog::session_closed();
    result
}
