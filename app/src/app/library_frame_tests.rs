//! Drive the window update while the same WAL reservation as a cleanup or
//! desktop write-back is held. Keep platform presentation out of the timing.

use super::{analysis_save::tests::queue_fixture, hot_cue_persistence_tests::isolated, App, Prefs};
use crate::model::{BeatGrid, Cue, CueKind, Track};
use crate::{DeckOptions, Gui};
use anyhow::Result;
use eframe::egui;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::{Connection, ErrorCode};
use serde_json::{json, Value};
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

// Only the UI connection is profiled. Collect counts and elapsed times.
// Never retain SQL, bound values, filenames or the user's input.
thread_local! {
    static SQL: Cell<(usize, Duration)> = const { Cell::new((0, Duration::ZERO)) };
}

#[derive(serde::Serialize)]
struct Sample {
    frame_us: u64,
    statements: usize,
    sqlite_us: u64,
}

fn frame(gui: &mut Gui, n: usize, action: impl FnOnce(&mut App)) -> Sample {
    let ctx = gui.app.ctx.clone();
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    input.events.push(egui::Event::PointerMoved(egui::pos2(
        400.0 + (n % 40) as f32 * 12.0,
        490.0,
    )));
    // An egui frame may have multiple passes. Submit an edit only once.
    let mut action = Some(action);
    SQL.set((0, Duration::ZERO));
    let start = Instant::now();
    let output = ctx.run(input, |ctx| {
        if let Some(edit) = action.take() {
            edit(&mut gui.app);
        }
        gui.update_frame(ctx, None);
    });
    let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
    let frame_us = start.elapsed().as_micros() as u64;
    assert!(!meshes.is_empty());
    let (statements, sqlite) = SQL.get();
    Sample {
        frame_us,
        statements,
        sqlite_us: sqlite.as_micros() as u64,
    }
}

fn summary(samples: &[Sample]) -> Value {
    let mut elapsed: Vec<_> = samples.iter().map(|s| s.frame_us).collect();
    elapsed.sort_unstable();
    json!({
        "frames": elapsed.len(),
        "median_us": elapsed[elapsed.len() / 2],
        "p95_us": elapsed[(95 * elapsed.len()).div_ceil(100) - 1],
        "max_us": elapsed.last(),
        "frames_at_least_50ms": elapsed.iter().filter(|&&us| us >= 50_000).count(),
        "max_sqlite_us": samples.iter().map(|s| s.sqlite_us).max(),
        "samples": samples,
    })
}

#[test]
fn full_library_frames_keep_edits_and_analysis_through_a_writer() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::full_library_frames_keep_edits_and_analysis_through_a_writer"
        ),
        exercise,
    )
}

fn exercise(dir: &Path) -> Result<()> {
    let mut app = App::open_library(
        &Default::default(),
        None,
        DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    let path = dir.join("fixture.wav");
    std::fs::write(&path, [])?;
    let id = app.db.insert_track(&Track {
        path: path.to_string_lossy().into_owned(),
        title: "Frame fixture".into(),
        duration: 8.0,
        ..Default::default()
    })?;
    let grid = BeatGrid::constant(0.125, 118.0, 1);
    app.db.save_grid(id, &grid)?;
    let db = dir.join("library.db");
    let writer = Connection::open(&db)?;
    assert_eq!(
        writer.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
        "wal"
    );
    writer.execute(
        "WITH RECURSIVE rows(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM rows WHERE i<30000)
         INSERT INTO tracks(path, title, artist, duration)
         SELECT ?1 || i || '.wav', 'Song ' || i, 'Artist ' || (i % 100), 210 FROM rows",
        [dir.join("track-").to_string_lossy().as_ref()],
    )?;
    writer.execute_batch(
        "CREATE TABLE receipts(kind TEXT);
         CREATE TRIGGER wave_saved AFTER INSERT ON wave_payloads
             BEGIN INSERT INTO receipts VALUES('wave'); END;
         CREATE TRIGGER cue_saved AFTER INSERT ON cues WHEN new.comment='frame edit'
             BEGIN INSERT INTO receipts VALUES('cue'); END;
         CREATE TRIGGER play_saved AFTER INSERT ON history_entries
             BEGIN INSERT INTO receipts VALUES('play'); END;",
    )?;
    assert!(app.reload_all());
    assert_eq!(app.tracks.len(), 30_001);
    app.prefs.auto_first_downbeat_cue = false;
    app.prefs.memory_cue_first_beat = false;
    app.prefs.key_alnum = false;
    app.save_prefs();
    app.deck.track = Some(id);
    app.deck.duration = 8.0;
    app.deck.cues = app.db.cues(id)?;
    app.db.conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_PROFILE,
        Some(|event: TraceEvent<'_>| {
            if let TraceEvent::Profile(_, duration) = event {
                let (n, total) = SQL.get();
                SQL.set((n + 1, total + duration));
            }
        }),
    )?;
    let mut gui = Gui {
        app,
        pending_docked_size: None,
        shutdown: Default::default(),
        frame_stats: Default::default(),
        renderer_start: crate::renderer::for_this_start(dir, &[]).0,
        renderer_frames: 0,
        ui_panics: Default::default(),
    };
    for n in 0..8 {
        frame(&mut gui, n, |_| {});
    }
    assert_eq!(gui.app.list.len(), 30_001);
    let baseline: Vec<_> = (0..30).map(|n| frame(&mut gui, n, |_| {})).collect();
    let prefs = gui.app.db.setting_checked("prefs")?;
    assert!(!serde_json::from_str::<Prefs>(prefs.as_deref().unwrap())?.key_alnum);
    let timeout: u32 = gui
        .app
        .db
        .conn
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
    assert_eq!(timeout, 0);
    writer.execute_batch("BEGIN IMMEDIATE")?;
    assert_eq!(
        writer.execute("UPDATE tracks SET rating=3 WHERE id<>?1", [id])?,
        30_000
    );
    let locked = Instant::now();
    queue_fixture(&mut gui.app, id, &grid);
    // A completion can arrive before the UI observes the maintenance worker.
    // Force a real first refusal and the normal 750 ms retry window.
    let first = frame(&mut gui, 0, |app| {
        let err = app.db.conn.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
    });
    assert!(
        first.statements > 0,
        "SQLite profiling did not record the busy attempt"
    );
    assert!(gui.app.analysis_save_waiting());
    // Finish the actual busy attempt before starting the synthetic maintenance
    // window. The worker's response may arrive after this frame.
    let deadline = Instant::now() + Duration::from_secs(10);
    while gui.app.analysis_saving() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
        gui.app.poll_analysis(None);
    }
    assert!(gui.app.analysis_save_waiting());
    let pause = Instant::now();
    gui.app.set_library_writer(true, pause)?;
    let mut held = vec![first];
    for n in 1..=120 {
        held.push(frame(&mut gui, n, |app| match n {
            1 => app.history_add_now(id),
            2 => app.edit_hot_cue(
                2,
                Some(&Cue {
                    id: 0,
                    track_id: id,
                    kind: CueKind::Hot,
                    slot: 2,
                    start: 1.25,
                    end: None,
                    color: 0,
                    comment: "frame edit".into(),
                    active_loop: false,
                }),
            ),
            3 | 11 => {
                app.prefs.key_alnum = n == 11;
                app.save_prefs();
            }
            _ => {}
        }));
        assert!(gui.app.db.conn.is_autocommit());
        assert!(gui.app.has_pending_library_edits());
        assert!(gui.app.analysis_save_waiting());
        assert_eq!(gui.app.analysis_done, 0);
    }
    // Even fast runners must cross the deadline. This pause is outside a frame.
    std::thread::sleep(Duration::from_millis(850).saturating_sub(pause.elapsed()));
    held.push(frame(&mut gui, 121, |_| {}));
    assert!(gui
        .app
        .pending_analysis_save
        .as_ref()
        .unwrap()
        .expired(Instant::now()));
    assert_eq!(gui.app.db.setting_checked("prefs")?, prefs);
    assert!(gui.app.prefs_retry.get().is_some());
    assert_eq!(
        writer.query_row("SELECT count(*) FROM receipts", [], |r| r.get::<_, i64>(0))?,
        0
    );
    let hold_ms = locked.elapsed().as_millis();
    writer.execute_batch("COMMIT")?;
    let mut resumed = vec![frame(&mut gui, 122, |app| {
        app.set_library_writer(false, Instant::now()).unwrap();
    })];
    // The frame submitting the save returns before the worker commits.
    // Continue normal egui frames until the acknowledgement arrives.
    let deadline = Instant::now() + Duration::from_secs(10);
    for n in 123.. {
        resumed.push(frame(&mut gui, n, |_| {}));
        if n >= 133 && gui.app.analysis_total == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "queued analysis save did not complete"
        );
        std::thread::yield_now();
    }
    if let Some(out) = std::env::var_os("RECORDBOX_LIBRARY_REPORT_DIR") {
        let out = std::path::PathBuf::from(out);
        std::fs::create_dir_all(&out)?;
        let report = json!({
            "tracks": gui.app.tracks.len(), "warmup_frames": 8, "writer_held_ms": hold_ms,
            "workload": "Gui::update_frame, pointer motion and egui tessellation",
            "includes_gpu_presentation": false, "sqlite": "UI connection SQLITE_TRACE_PROFILE totals, millisecond resolution",
            "baseline": summary(&baseline), "held": summary(&held), "resumed": summary(&resumed),
        });
        std::fs::write(
            out.join("writer-frames.json"),
            serde_json::to_vec_pretty(&report)?,
        )?;
    }
    // The limit applies to database time in each contended frame. Report
    // whole-frame outliers too, without attributing scheduling delays to SQLite.
    for (index, sample) in held.iter().enumerate() {
        assert!(
            sample.sqlite_us < 50_000,
            "frame {index} spent {} us in SQLite",
            sample.sqlite_us
        );
    }
    assert!(!gui.app.has_pending_library_edits());
    assert!(gui.app.prefs_retry.get().is_none());
    assert_eq!(gui.app.analysis_total, 0);
    assert!(!gui.app.analysis_save_waiting());
    assert!(resumed.iter().any(|s| s.statements > 0));
    let check = crate::db::Db {
        conn: Connection::open(&db)?,
    };
    for kind in ["wave", "cue", "play"] {
        let count: i64 =
            check
                .conn
                .query_row("SELECT count(*) FROM receipts WHERE kind=?1", [kind], |r| {
                    r.get(0)
                })?;
        assert_eq!(count, 1, "{kind} must commit exactly once");
    }
    let track = check.track(id).unwrap();
    assert_eq!((track.analyzed, track.play_count), (1, 1));
    let history: i64 = check.conn.query_row(
        "SELECT count(*) FROM history_entries WHERE track_id=?1",
        [id],
        |r| r.get(0),
    )?;
    assert_eq!(history, 1);
    assert_eq!(check.wave(id).unwrap().frames.len(), 1_200);
    assert!(check
        .cues(id)?
        .iter()
        .any(|c| c.slot == 2 && c.start == 1.25 && c.comment == "frame edit"));
    assert!(serde_json::from_str::<Prefs>(&check.setting_checked("prefs")?.unwrap())?.key_alnum);
    Ok(())
}
