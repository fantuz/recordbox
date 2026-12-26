//! Headless frames of four loaded decks and the library at 1512×921 (#297 items 4 and 6).
//!
//! `four_decks_and_library_frame_uploads` counts what each frame would upload to the GPU, with
//! egui's own meshes and with [`crate::frame_uploads::batch`]. `idle_window_stays_under_the_
//! repaint_limit` follows egui's repaint schedule the way eframe does and counts the updates
//! that run while nothing plays and no input arrives.
//!
//! Set `RECORDBOX_FRAME_UPLOADS_REPORT` to a folder to keep `frame-uploads.json`,
//! `idle-repaints.json` and the primitives of the last measured frame as CSV.

use super::{hot_cue_persistence_tests::isolated, App};
use crate::frame_stats::RepaintCauses;
use crate::frame_uploads::{self, UploadCounts};
use crate::model::{BeatGrid, Track, Waveform};
use crate::{DeckOptions, Gui};
use anyhow::{ensure, Result};
use eframe::egui;
use egui::epaint::{ClippedPrimitive, Primitive};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const SIZE: egui::Vec2 = egui::vec2(1512.0, 921.0);
const SECONDS: f64 = 24.0;

/// Meshes per frame with batching: 149 measured for this scene (837 without), plus half again
/// for interface changes (docs/PLAYBACK-PERFORMANCE.md).
const MESH_BUDGET: usize = 225;
/// Updates per second with nothing playing and no input. None were measured in six seconds.
/// The limit leaves room for stray work that completes late, and fails for a timer of 4 Hz or
/// faster or for continuous repainting (docs/FRAME-TIMING.md).
const IDLE_FPS_LIMIT: f64 = 2.0;

fn input(time: f64) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SIZE)),
        time: Some(time),
        ..Default::default()
    }
}

/// A deterministic waveform with a kick on every beat and some movement in the upper bands.
fn waveform(seconds: f64, bpm: f64, seed: usize) -> Waveform {
    let frames = (seconds * crate::model::WAVE_FPS) as usize;
    Waveform {
        frames: (0..frames)
            .map(|i| {
                let t = i as f64 / crate::model::WAVE_FPS;
                let beat = (t * bpm / 60.0).fract();
                let kick = (1.0 - beat).powi(4);
                let wobble = 0.5 + 0.5 * (t * (1.3 + seed as f64 * 0.4)).sin();
                let level = |v: f64| (v.clamp(0.0, 1.0) * 255.0) as u8;
                [
                    level(0.2 + 0.75 * kick),
                    level(0.25 + 0.4 * wobble),
                    level(0.15 + 0.3 * (1.0 - wobble)),
                    level(0.1 + 0.2 * beat),
                    level(0.15 + 0.5 * kick),
                    level(0.2 + 0.3 * wobble),
                    level(0.1 + 0.2 * (1.0 - wobble)),
                    level(0.05 + 0.1 * beat),
                ]
            })
            .collect(),
    }
}

/// Four analysed synthetic tracks on four decks in Performance mode with the browser, plus a
/// library long enough to fill the list.
fn four_deck_gui(dir: &Path) -> Result<Gui> {
    let mut app = App::open_library(
        &Default::default(),
        None,
        DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    app.prefs.stems_auto_separate = false;
    app.prefs.vocal_analysis = false;
    app.prefs.phrase_analysis = false;
    let rate = 44_100;
    let mut ids = Vec::new();
    for n in 0..4 {
        let bpm = 120.0 + 2.0 * n as f64;
        let path = dir.join(format!("deck-{n}.wav"));
        let samples = (SECONDS * rate as f64) as usize;
        let audio: Vec<f32> = (0..samples * 2)
            .map(|i| {
                let t = (i / 2) as f64 / rate as f64;
                (0.3 * (t * 55.0 * std::f64::consts::TAU).sin()
                    * (1.0 - (t * bpm / 60.0).fract()).powi(3)) as f32
            })
            .collect();
        crate::demo::write_wav(&path, rate, &audio)?;
        let id = app.db.insert_track(&Track {
            path: path.to_string_lossy().into_owned(),
            title: format!("Frame fixture {}", n + 1),
            artist: "Synthetic".into(),
            genre: "Test".into(),
            duration: SECONDS,
            sample_rate: rate,
            bpm,
            analyzed: 1,
            ..Default::default()
        })?;
        app.db
            .save_grid(id, &BeatGrid::constant(0.05 * n as f64, bpm, 1))?;
        let wave = waveform(SECONDS, bpm, n);
        app.db.save_wave(id, &wave, &wave.preview_bytes(400))?;
        ids.push(id);
    }
    // Rows for the rest of the list. Their files do not exist; the list only shows them.
    app.db.conn.execute(
        "WITH RECURSIVE rows(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM rows WHERE i<300)
         INSERT INTO tracks(path, title, artist, duration)
         SELECT ?1 || i || '.wav', 'Song ' || i, 'Artist ' || (i % 40), 200 + i FROM rows",
        [dir.join("library-").to_string_lossy().as_ref()],
    )?;
    ensure!(app.reload_all());
    ensure!(crate::ui_perf_layouts::shot_view(&mut app, "perfbrowse4"));
    for (n, id) in ids.into_iter().enumerate() {
        app.with_deck(n as u8, |app| -> Result<()> {
            app.load_track_here(id);
            let started = Instant::now();
            while app.deck.loading.is_some() {
                app.poll_load();
                ensure!(
                    started.elapsed() < Duration::from_secs(20),
                    "deck {n} never loaded"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            ensure!(
                app.deck.track == Some(id) && app.deck.audio.is_some(),
                "deck {n} did not load"
            );
            Ok(())
        })?;
    }
    Ok(Gui {
        app,
        pending_docked_size: None,
        shutdown: Default::default(),
        frame_stats: Default::default(),
        renderer_start: crate::renderer::for_this_start(dir, &[]).0,
        renderer_frames: 0,
        ui_panics: Default::default(),
    })
}

fn report_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("RECORDBOX_FRAME_UPLOADS_REPORT")
        .filter(|v| !v.is_empty())
        .map(Into::into)
}

fn primitives_csv(primitives: &[ClippedPrimitive]) -> String {
    let mut out = String::from("index,clip_min_x,clip_min_y,clip_max_x,clip_max_y,texture,vertices,indices,min_x,min_y,max_x,max_y\n");
    for (i, p) in primitives.iter().enumerate() {
        let c = p.clip_rect;
        if let Primitive::Mesh(mesh) = &p.primitive {
            let b = mesh.calc_bounds();
            out += &format!(
                "{i},{},{},{},{},{:?},{},{},{},{},{},{}\n",
                c.min.x,
                c.min.y,
                c.max.x,
                c.max.y,
                mesh.texture_id,
                mesh.vertices.len(),
                mesh.indices.len(),
                b.min.x,
                b.min.y,
                b.max.x,
                b.max.y
            );
        }
    }
    out
}

fn median(counts: &[UploadCounts]) -> serde_json::Value {
    let field = |f: fn(&UploadCounts) -> usize| {
        let mut v: Vec<usize> = counts.iter().map(f).collect();
        v.sort_unstable();
        json!({"median": v[v.len() / 2], "max": v[v.len() - 1]})
    };
    json!({
        "meshes": field(|c| c.meshes),
        "vertices": field(|c| c.vertices),
        "indices": field(|c| c.indices),
        "mesh_bytes": field(|c| c.mesh_bytes),
        "clip_breaks": field(|c| c.clip_breaks),
        "texture_breaks": field(|c| c.texture_breaks),
        "textures": field(|c| c.textures),
        "texture_sets": field(|c| c.texture_sets),
        "texture_bytes": field(|c| c.texture_bytes),
    })
}

#[test]
fn four_decks_and_library_frame_uploads() -> Result<()> {
    isolated(
        concat!(module_path!(), "::four_decks_and_library_frame_uploads"),
        |dir| {
            let mut gui = four_deck_gui(dir)?;
            let ctx = gui.app.ctx.clone();
            // Count egui's own meshes, then batch the same shapes the way the installed pass does.
            frame_uploads::set_enabled(&ctx, false);
            let start = Instant::now();
            let run = |gui: &mut Gui| {
                ctx.run(input(start.elapsed().as_secs_f64()), |ctx| {
                    gui.update_frame(ctx, None)
                })
            };
            let mut warm_up = Vec::new();
            for _ in 0..30 {
                let output = run(&mut gui);
                let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                warm_up.push(UploadCounts::of(&primitives, &output.textures_delta));
            }
            let (mut before, mut after, mut last) = (Vec::new(), Vec::new(), None);
            let (mut plain_us, mut batched_us) = (Vec::new(), Vec::new());
            for _ in 0..30 {
                let output = run(&mut gui);
                let ppp = output.pixels_per_point;
                let timer = Instant::now();
                let raw = ctx.tessellate(output.shapes.clone(), ppp);
                plain_us.push(timer.elapsed().as_micros() as u64);
                // The installed pass, then eframe's own tessellation of its meshes.
                let timer = Instant::now();
                let batched_shapes =
                    frame_uploads::batch_shapes(output.shapes, ppp, |s| ctx.tessellate(s, ppp));
                let batched = ctx.tessellate(batched_shapes, ppp);
                batched_us.push(timer.elapsed().as_micros() as u64);
                before.push(UploadCounts::of(&raw, &output.textures_delta));
                after.push(UploadCounts::of(&batched, &output.textures_delta));
                last = Some((raw, batched));
            }
            plain_us.sort_unstable();
            batched_us.sort_unstable();
            ensure!(gui.app.performance() && (0..4).all(|n| gui.app.deck_of(n).audio.is_some()));
            // Every pixel of the real frame blends the same triangles in the same order.
            if let Some((raw, batched)) = &last {
                let size = |v: f32| v as usize;
                let fingerprint =
                    |p| frame_uploads::coverage_fingerprint(p, 1.0, size(SIZE.x), size(SIZE.y));
                ensure!(
                    fingerprint(raw) == fingerprint(batched),
                    "batching changed the triangles reaching a pixel"
                );
            }
            let report = json!({
                "scene": "four decks and the library, Performance mode, 1512x921 at 1 pixel per point",
                "frames": before.len(),
                "first_frame": warm_up.first(),
                "egui": median(&before),
                "batched": median(&after),
                "tessellation_median_us": {"egui": plain_us[plain_us.len() / 2], "batched": batched_us[batched_us.len() / 2]},
            });
            println!("frame-uploads: {report}");
            if let Some(dir) = report_dir() {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(
                    dir.join("frame-uploads.json"),
                    serde_json::to_string_pretty(&report)?,
                )?;
                if let Some((raw, batched)) = &last {
                    std::fs::write(dir.join("primitives-egui.csv"), primitives_csv(raw))?;
                    std::fs::write(dir.join("primitives-batched.csv"), primitives_csv(batched))?;
                }
            }
            for (b, a) in before.iter().zip(&after) {
                ensure!(
                    b.meshes > 50,
                    "the scene draws too little to measure: {b:?}"
                );
                ensure!(
                    a.meshes < b.meshes,
                    "batching joined nothing: {b:?} -> {a:?}"
                );
                ensure!(a.vertices <= b.vertices && a.indices <= b.indices);
                ensure!(
                    a.meshes <= MESH_BUDGET,
                    "{} meshes per frame exceed the budget of {MESH_BUDGET}",
                    a.meshes
                );
                // Unchanged images and waveforms must not be uploaded again on every frame.
                ensure!(
                    b.texture_sets == 0 && b.texture_frees == 0,
                    "steady frames upload textures: {b:?}"
                );
            }
            Ok(())
        },
    )
}

/// Follow egui's repaint requests like eframe: an update runs when the earliest requested
/// time arrives, whether the request came from this thread or another one.
struct Schedule {
    wake: Arc<(Mutex<Option<Instant>>, Condvar)>,
}

impl Schedule {
    fn new(ctx: &egui::Context) -> Self {
        let wake = Arc::new((Mutex::new(Some(Instant::now())), Condvar::new()));
        let shared = Arc::clone(&wake);
        ctx.set_request_repaint_callback(move |info| {
            let when = Instant::now() + info.delay;
            let (slot, changed) = &*shared;
            let mut slot = slot.lock().unwrap();
            if slot.is_none_or(|at| when < at) {
                *slot = Some(when);
                changed.notify_all();
            }
        });
        Self { wake }
    }

    /// Wait for the next update, or return false at `until`.
    fn next(&self, until: Instant) -> bool {
        let (slot, changed) = &*self.wake;
        let mut at = slot.lock().unwrap();
        loop {
            let now = Instant::now();
            if now >= until {
                return false;
            }
            match *at {
                Some(when) if when <= now => {
                    *at = None;
                    return true;
                }
                Some(when) => at = changed.wait_timeout(at, when.min(until) - now).unwrap().0,
                None => at = changed.wait_timeout(at, until - now).unwrap().0,
            }
        }
    }

    fn after(&self, delay: Duration) {
        if let Some(when) = Instant::now().checked_add(delay) {
            let mut slot = self.wake.0.lock().unwrap();
            if slot.is_none_or(|at| when < at) {
                *slot = Some(when);
            }
        }
    }
}

#[test]
fn idle_window_stays_under_the_repaint_limit() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::idle_window_stays_under_the_repaint_limit"
        ),
        |dir| {
            let mut gui = four_deck_gui(dir)?;
            let ctx = gui.app.ctx.clone();
            let schedule = Schedule::new(&ctx);
            let start = Instant::now();
            let follow = |gui: &mut Gui, seconds: u64, causes: &mut HashMap<String, usize>| {
                let until = Instant::now() + Duration::from_secs(seconds);
                let mut frames = 0usize;
                while schedule.next(until) {
                    let mut labels = String::new();
                    let output = ctx.run(input(start.elapsed().as_secs_f64()), |ctx| {
                        labels = RepaintCauses::of(ctx).labels();
                        gui.update_frame(ctx, None);
                    });
                    frames += 1;
                    if labels.is_empty() {
                        *causes.entry("(none)".into()).or_default() += 1;
                    }
                    for label in labels.split(';').filter(|l| !l.is_empty()) {
                        *causes
                            .entry(label.split('*').next().unwrap_or(label).to_owned())
                            .or_default() += 1;
                    }
                    let delay = output
                        .viewport_output
                        .get(&egui::ViewportId::ROOT)
                        .map_or(Duration::MAX, |v| v.repaint_delay);
                    schedule.after(delay);
                }
                frames
            };
            // Loads, fonts, textures and start-up timers settle first.
            let warm_up = follow(&mut gui, 3, &mut HashMap::new());
            ensure!(warm_up > 0, "the schedule never started an update");
            let seconds = 6;
            let mut causes = HashMap::new();
            let frames = follow(&mut gui, seconds, &mut causes);
            ensure!(!gui.app.playing() && (0..4).all(|n| gui.app.deck_of(n).audio.is_some()));
            // Control: a status message asks for its own updates until it expires, and the
            // schedule must see them with the request site.
            gui.app.toast("Idle check");
            ctx.request_repaint();
            let mut control = HashMap::new();
            let shown = follow(&mut gui, 1, &mut control);
            ensure!(
                shown > 1
                    && control
                        .keys()
                        .any(|l| l.starts_with("src/") && !l.contains("frame_upload_tests")),
                "the schedule missed the status message's updates: {shown} {control:?}"
            );
            let fps = frames as f64 / seconds as f64;
            let mut top: Vec<_> = causes.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let report = json!({
                "scene": "four stopped decks and the library, Performance mode, 1512x921, no input",
                "seconds": seconds,
                "updates": frames,
                "updates_per_second": fps,
                "limit": IDLE_FPS_LIMIT,
                "warm_up_updates": warm_up,
                "control_updates": shown,
                "control_causes": control,
                "causes": top.iter().take(12).map(|(label, n)| json!({"label": label, "updates": n})).collect::<Vec<_>>(),
            });
            println!("idle-repaints: {report}");
            if let Some(dir) = report_dir() {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(
                    dir.join("idle-repaints.json"),
                    serde_json::to_string_pretty(&report)?,
                )?;
            }
            ensure!(
                fps <= IDLE_FPS_LIMIT,
                "{fps:.1} idle updates per second exceed {IDLE_FPS_LIMIT}: {report}"
            );
            Ok(())
        },
    )
}
