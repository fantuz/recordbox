//! Preferences → Audio → Buffer size: the guided buffer check, the sound-server hint (Linux)
//! and the one-size-up suggestion after driver XRUNs (#296).
//!
//! The check's logic is in `audio::buffer_check`. This module reopens the output for it the way
//! the slider does, from the frame loop so it keeps going while the DJ plays with the
//! Preferences window closed, and draws it in the Buffer size card.

use super::settle_audio;
use crate::app::App;
use crate::audio::buffer_check::{
    self as check, Action, BufferCheck, CannotStart, Start, Step, Stopped,
};
use crate::prefs_ext::{AudioCaps, AudioSettings};
use crate::theme::*;
use crate::ui_kit::{self as kit, btn, note};
use eframe::egui::{self, Ui};
use std::time::{Duration, Instant};

/// The check between frames (a field of `DialogsExt`).
#[derive(Default)]
pub struct BufferCheckState {
    /// "Check buffer size…" was pressed: the explanation and Start are showing.
    asking: bool,
    run: Option<Run>,
}

struct Run {
    check: BufferCheck,
    /// The output as Preferences had it at the start; any other choice stops the check.
    device: Option<String>,
    settings: AudioSettings,
    /// The end was announced and the stream options handed back.
    settled: bool,
    /// When the frame loop last ran the check.
    last_poll: Option<Instant>,
}

impl BufferCheckState {
    /// A check is stepping through sizes.
    fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.check.over())
    }
}

/// The longest pause between frames the check rides out. Frames run at least every 250 ms
/// while it steps (it asks for them), so a longer pause means the window stopped drawing.
const FRAME_GAP_LIMIT: Duration = Duration::from_secs(2);

/// The check advances only from the frame loop: a minimised window, or one that stopped
/// drawing for longer than [`FRAME_GAP_LIMIT`], would leave the output at a trial size.
fn frames_stalled(minimized: Option<bool>, since_last_poll: Option<Duration>) -> bool {
    minimized == Some(true) || since_last_poll.is_some_and(|gap| gap > FRAME_GAP_LIMIT)
}

/// A reopen now would cut into a recording, or into the standby that starts one.
fn recording(app: &App) -> bool {
    app.rec.recording() || app.rec.armed
}

/// Runs the check from the frame loop, whether or not Preferences is open.
pub(crate) fn poll(app: &mut App) {
    let Some(mut run) = app.dialogs.ext.buffer_check.run.take() else {
        return;
    };
    if !run.settled {
        let now = Instant::now();
        let minimized = app.ctx.input(|i| i.viewport().minimized);
        let gap = run
            .last_poll
            .map(|last| now.saturating_duration_since(last));
        if !run.check.over() && frames_stalled(minimized, gap) {
            // Without frames the check cannot advance or put the size back: stop now and
            // reopen at the starting size while this frame runs.
            run.check.window_hidden();
            crate::applog::try_info(
                "Buffer check cancelled: the window was minimised or stopped drawing".to_owned(),
            );
        }
        run.last_poll = Some(now);
        step(app, &mut run, now);
    }
    app.dialogs.ext.buffer_check.run = Some(run);
}

fn step(app: &mut App, run: &mut Run, now: Instant) {
    let changed = run.device != app.prefs.audio_device
        || AudioSettings::of(&app.prefs) != run.settings
        || app.prefs.rb.mixer_external;
    if changed {
        run.check.interrupt();
    }
    let lost = app.player.lost.load(std::sync::atomic::Ordering::Acquire);
    let reading = if lost {
        None
    } else {
        app.player.buffer_check_reading()
    };
    let measured = run.check.steps().len();
    let action = run.check.tick(now, reading);
    match action {
        Action::Open(frames) if !recording(app) => {
            let accepted = open_at(app, frames);
            run.check.opened(now, accepted);
        }
        Action::Restore if !recording(app) => {
            restore(app, run);
            run.check.restored();
        }
        // Wait, or wait for the recording to stop.
        _ => {}
    }
    for step in &run.check.steps()[measured..] {
        crate::applog::try_info(format!("Buffer check · {}", step_log(step)));
    }
    if run.check.over() && !run.check.restore_pending() {
        run.settled = true;
        // Any later reopen, recovery included, uses what Preferences holds.
        crate::prefs_ext::set_stream_opts(&app.prefs);
        match (run.check.stopped(), run.check.recommendation()) {
            (None, Some(advice)) => {
                crate::applog::try_info(format!(
                    "Buffer check finished · recommended {}",
                    frames_label(advice.frames)
                ));
                app.toast("Buffer check finished. Preferences → Audio shows the result; nothing changes until you press Apply.");
            }
            (Some(Stopped::OutputChanged), _) => {
                app.toast("Buffer check stopped: the audio output changed.")
            }
            (Some(Stopped::WindowHidden), _) => app.toast(
                "Buffer check cancelled: it needs the window open. The buffer size went back to what it was.",
            ),
            _ => {}
        }
    } else {
        app.ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// Reopens the output at `frames` the way the slider does, from a copy of the preferences so
/// a size under test is never saved. False if the device refused it or opened at another size.
fn open_at(app: &mut App, frames: u32) -> bool {
    let mut trial = app.prefs.clone();
    trial.audio_buffer = frames;
    let working = crate::prefs_ext::working_audio_settings();
    let device = app.prefs.audio_device.clone();
    let player = &mut app.player;
    let refused = settle_audio(&mut trial, working, |prefs| {
        crate::prefs_ext::set_stream_opts(prefs);
        player.switch_device(device.as_deref())
    });
    if let Some(message) = &refused {
        crate::applog::try_info(format!("Buffer check · {frames} frames refused: {message}"));
    }
    refused.is_none()
        && app
            .player
            .output_timing()
            .is_some_and(|timing| timing.requested_frames == Some(frames))
}

/// Reopens the output as Preferences has it. The settings the check started from count as the
/// last working ones, so a size under test never becomes the fallback.
fn restore(app: &mut App, run: &Run) {
    let device = app.prefs.audio_device.clone();
    let player = &mut app.player;
    let refused = settle_audio(&mut app.prefs, Some(run.settings), |prefs| {
        crate::prefs_ext::set_stream_opts(prefs);
        player.switch_device(device.as_deref())
    });
    if let Some(message) = refused {
        // The device's defaults replaced the settings: save what is in use now.
        app.save_prefs();
        app.toast_err(message);
    }
}

fn frames_label(frames: u32) -> String {
    if frames == 0 {
        "the device's setting".to_owned()
    } else {
        format!("{frames} frames")
    }
}

fn ms(frames: u32, rate: u32) -> String {
    format!(
        "{:.1} ms",
        1000.0 * f64::from(frames) / f64::from(rate.max(1))
    )
}

fn verdict(step: &Step) -> &'static str {
    if step.refused {
        "refused"
    } else if step.undelivered() {
        "not delivered"
    } else if step.xruns > 0 {
        "driver XRUNs"
    } else if step.over_budget > 0 {
        "over budget"
    } else if !step.clean() {
        "load too high"
    } else {
        "clean"
    }
}

/// The Result column: the verdict, with the callback size of a size that did not take effect.
fn result_text(step: &Step) -> String {
    match step.delivered.filter(|_| step.undelivered()) {
        Some(delivered) => format!("not delivered: {delivered}-frame callbacks"),
        None => verdict(step).to_owned(),
    }
}

/// Why the check stopped at a size the output did not deliver, for the result.
fn undelivered_note(step: &Step) -> Option<String> {
    let delivered = step.delivered.filter(|_| step.undelivered())?;
    Some(format!(
        "{} frames did not take effect: the output kept {delivered}-frame callbacks, because the sound server or \
         driver sets its own period, so smaller sizes were not tried.",
        step.frames
    ))
}

fn step_log(step: &Step) -> String {
    format!(
        "{} frames · {} · driver XRUNs {} · over-budget callbacks {} · peak load {:.0}% · {} s",
        step.frames,
        result_text(step),
        step.xruns,
        step.over_budget,
        step.peak_load_pct,
        step.measured.as_secs(),
    )
}

/// The Buffer size card's advice and check, under the slider.
pub(super) fn section(app: &mut App, ui: &mut Ui, caps: Option<&AudioCaps>, external: bool) {
    let range = caps.and_then(|caps| caps.buffer);
    let timing = if app.player.lost.load(std::sync::atomic::Ordering::Relaxed) {
        None
    } else {
        app.player.output_timing()
    };
    let open_frames = timing.as_ref().and_then(|timing| timing.requested_frames);
    let delivered = timing.as_ref().and_then(|timing| {
        timing
            .callback_frame_bounds
            .map(|(_, max)| max)
            .or(timing.callback_frames)
    });
    let busy = recording(app);
    if !external && !app.dialogs.ext.buffer_check.running() {
        advice(app, ui, range, open_frames, delivered, busy);
    }
    let start = Start {
        setting: app.prefs.audio_buffer,
        open_frames,
        delivered,
        range,
    };
    let available = if external {
        Err("Not available with an external mixer.")
    } else if caps.is_none() || timing.is_none() {
        Err("Needs an open audio output.")
    } else if busy {
        Err("Not available while recording.")
    } else {
        Ok(start)
    };
    check_section(app, ui, available);
}

/// The sound-server hint (Linux) or, after driver XRUNs, one size up.
fn advice(
    app: &mut App,
    ui: &mut Ui,
    range: Option<(u32, u32)>,
    open_frames: Option<u32>,
    delivered: Option<u32>,
    busy: bool,
) {
    let xruns = app
        .player
        .output_counters()
        .map_or(0, |counters| counters.xruns);
    let (text, frames) = if let Some(up) = check::one_size_up(xruns, open_frames, delivered, range)
    {
        let plural = if xruns == 1 { "" } else { "s" };
        (format!("This output has had {xruns} driver XRUN{plural} (drop-outs) since it opened; one size up, {up} frames, may avoid them."), up)
    } else if let Some(hint) = sound_server_hint(app, range, delivered) {
        (hint, check::NEW_INSTALL_FRAMES)
    } else {
        return;
    };
    note(ui, &text);
    let pressed = kit::row(ui, 22.0, |ui| {
        ui.add_enabled(!busy, btn(format!("Use {frames} frames")).small())
            .on_disabled_hover_text("Not while recording: changing the size reopens the output.")
            .clicked()
    });
    if pressed {
        app.prefs.audio_buffer = frames;
        super::apply_audio(app);
    }
}

/// Linux: the output goes through a sound server and leaves the size to it.
#[cfg(target_os = "linux")]
fn sound_server_hint(
    app: &App,
    range: Option<(u32, u32)>,
    delivered: Option<u32>,
) -> Option<String> {
    if app.prefs.audio_buffer != 0
        || !check::accepted_sizes(range).contains(&check::NEW_INSTALL_FRAMES)
    {
        return None;
    }
    // "System default" is ALSA's `default` PCM; a chosen output is saved by its PCM name.
    let pcm = app.prefs.audio_device.as_deref().unwrap_or("default");
    let ioplug = crate::live_env::audio_rt::inspected_ioplug(pcm);
    check::through_sound_server(pcm, ioplug)
        .then(|| check::sound_server_hint(delivered, app.player.device_rate))
}

#[cfg(not(target_os = "linux"))]
fn sound_server_hint(_: &App, _: Option<(u32, u32)>, _: Option<u32>) -> Option<String> {
    None
}

fn check_section(app: &mut App, ui: &mut Ui, available: Result<Start, &'static str>) {
    let state = &mut app.dialogs.ext.buffer_check;
    if state.run.is_none() && !state.asking {
        let pressed = kit::row(ui, 22.0, |ui| {
            let button = ui.add_enabled(available.is_ok(), btn("Check buffer size…"));
            let button = match available {
                Err(why) => button.on_disabled_hover_text(why),
                Ok(_) => button.on_hover_text(
                    "Finds the smallest buffer that stays free of drop-outs while you play.",
                ),
            };
            button.clicked()
        });
        state.asking = pressed;
        return;
    }
    if state.asking {
        ask(app, ui, available);
        return;
    }
    progress(app, ui);
}

/// The explanation before the check starts, with Start and Not now.
fn ask(app: &mut App, ui: &mut Ui, available: Result<Start, &'static str>) {
    let plan = available.map_err(str::to_owned).and_then(|start| {
        BufferCheck::plan(start, Instant::now()).map_err(|why| match why {
            CannotStart::NoOutput => "Wait until the output plays, then try again.".to_owned(),
            CannotStart::NoSizes => {
                "This output does not accept any of the buffer sizes the check uses.".to_owned()
            }
        })
    });
    match &plan {
        Ok(check) => {
            let sizes: Vec<String> = check.sizes().iter().map(u32::to_string).collect();
            let minutes = check.sizes().len();
            note(ui, &format!(
                "The check plays each size for about a minute while you play as usual: {} frames, about {minutes} minute{}. \
                 Each step reopens the output, which makes a short gap in the sound, so use it while practising with your \
                 busiest layout, never during a gig. It stops at the first size with driver XRUNs, a callback over its time \
                 budget or a callback load of {:.0}% or more, and recommends a size. Nothing changes until you press Apply.",
                sizes.join(", "), if minutes == 1 { "" } else { "s" }, check::LOAD_LIMIT_PCT,
            ));
        }
        Err(why) => note(ui, why),
    }
    let (start, close) = kit::row(ui, 22.0, |ui| {
        let start = ui.add_enabled(plan.is_ok(), btn("Start")).clicked();
        ui.add_space(8.0);
        (start, ui.add(btn("Not now")).clicked())
    });
    let state = &mut app.dialogs.ext.buffer_check;
    if close {
        state.asking = false;
    }
    if let (true, Ok(check)) = (start, plan) {
        crate::applog::try_info(format!("Buffer check started · sizes {:?}", check.sizes()));
        state.asking = false;
        state.run = Some(Run {
            check,
            device: app.prefs.audio_device.clone(),
            settings: AudioSettings::of(&app.prefs),
            settled: false,
            last_poll: None,
        });
        app.ctx.request_repaint();
    }
}

/// The check while it runs, and its result.
fn progress(app: &mut App, ui: &mut Ui) {
    let busy = recording(app);
    let rate = app.player.device_rate;
    let setting = app.prefs.audio_buffer;
    let Some(run) = app.dialogs.ext.buffer_check.run.as_ref() else {
        return;
    };
    let check = &run.check;
    let status = if let Some(frames) = check.current() {
        let step = check.steps().len() + 1;
        let of = check.sizes().len();
        match check.remaining(Instant::now()) {
            Some(left) => format!(
                "Checking {frames} frames ({}) · step {step} of {of} · {} s left. Play as usual.",
                ms(frames, rate),
                left.as_secs()
            ),
            None if busy => {
                format!("Waiting for the recording to stop before trying {frames} frames.")
            }
            None => format!("Opening the output at {frames} frames…"),
        }
    } else if check.restore_pending() {
        format!(
            "Waiting for the recording to stop to put the output back at {}.",
            frames_label(setting)
        )
    } else {
        match (check.stopped(), check.recommendation()) {
            (Some(Stopped::Cancelled), _) => "Check cancelled; the buffer size has not changed.".to_owned(),
            (Some(Stopped::OutputChanged), _) => "Check stopped because the audio output changed.".to_owned(),
            (Some(Stopped::WindowHidden), _) => "Check cancelled because the window was minimised or stopped drawing; it needs the window open. The buffer size has not changed.".to_owned(),
            (None, Some(advice)) => {
                let why = check.steps().last().and_then(undelivered_note).map_or_else(String::new, |note| format!("{note} "));
                let result = match advice.smallest_clean {
                    Some(smallest) if advice.frames == smallest => format!("Smallest clean size: {smallest} frames, also the largest this output accepts. Recommended: {smallest} frames ({}).", ms(smallest, rate)),
                    Some(smallest) => format!("Smallest clean size: {smallest} frames. Recommended, with one step of margin: {} frames ({}).", advice.frames, ms(advice.frames, rate)),
                    None if !why.is_empty() => format!("Recordbox cannot change the period of this output, so {} stays.", frames_label(advice.frames)),
                    None => format!("Even the first size was not clean, so {} stays; a larger size may help.", frames_label(advice.frames)),
                };
                format!("{why}{result}")
            }
            _ => String::new(),
        }
    };
    let steps = check.steps().to_vec();
    let running = !check.over();
    let advice = check.recommendation();
    // Until the output is back, the run must stay: no Dismiss or Apply.
    let putting_back = check.restore_pending();
    note(ui, &status);
    if !steps.is_empty() {
        results(ui, &steps);
    }
    if putting_back && !running {
        return;
    }
    let (apply, dismiss) = kit::row(ui, 22.0, |ui| {
        if running {
            return (false, ui.add(btn("Cancel")).clicked());
        }
        let mut apply = false;
        if let Some(advice) = advice.filter(|advice| advice.frames != setting) {
            apply = ui
                .add_enabled(!busy, btn(format!("Apply {}", frames_label(advice.frames))))
                .on_disabled_hover_text(
                    "Not while recording: changing the size reopens the output.",
                )
                .clicked();
            ui.add_space(8.0);
        }
        (apply, ui.add(btn("Dismiss")).clicked())
    });
    let state = &mut app.dialogs.ext.buffer_check;
    if running && dismiss {
        // Cancel: the output goes back on the next frame (or after the recording).
        if let Some(run) = state.run.as_mut() {
            run.check.cancel();
        }
        crate::applog::try_info("Buffer check cancelled".to_owned());
    } else if dismiss || apply {
        state.run = None;
    }
    if let (true, Some(advice)) = (apply, advice) {
        app.prefs.audio_buffer = advice.frames;
        super::apply_audio(app);
    }
}

fn results(ui: &mut Ui, steps: &[Step]) {
    kit::block(ui, |ui| {
        egui::Grid::new("buffer_check_results")
            .num_columns(5)
            .spacing(egui::vec2(16.0, 2.0))
            .show(ui, |ui| {
                for head in ["Size", "Driver XRUNs", "Over budget", "Peak load", "Result"] {
                    ui.label(kit::text(head, 11.0).color(DIM));
                }
                ui.end_row();
                for step in steps {
                    let color = if step.clean() { TEXT.c() } else { CAUTION_TX };
                    ui.label(kit::text(format!("{} frames", step.frames), 11.0).color(TEXT));
                    ui.label(kit::text(step.xruns.to_string(), 11.0).color(TEXT));
                    ui.label(kit::text(step.over_budget.to_string(), 11.0).color(TEXT));
                    ui.label(
                        kit::text(
                            if step.refused {
                                "–".to_owned()
                            } else {
                                format!("{:.0}%", step.peak_load_pct)
                            },
                            11.0,
                        )
                        .color(TEXT),
                    );
                    ui.label(kit::text(result_text(step), 11.0).color(color));
                    ui.end_row();
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minimised_or_stalled_window_stops_the_check() {
        let ms = Duration::from_millis;
        assert!(!frames_stalled(None, None), "the first frame of a run");
        assert!(!frames_stalled(Some(false), Some(ms(250))));
        assert!(!frames_stalled(None, Some(FRAME_GAP_LIMIT)));
        assert!(frames_stalled(Some(true), Some(ms(16))), "minimised");
        assert!(frames_stalled(Some(true), None));
        assert!(
            frames_stalled(Some(false), Some(FRAME_GAP_LIMIT + ms(1))),
            "frames stopped while it ran"
        );
    }
}
