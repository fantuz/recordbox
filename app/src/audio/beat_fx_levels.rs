//! Measure #148 at the actual recording ring and the post-limiter stereo
//! buffer. Run in a child because the rack, recorder and cue mix are global.
use super::*;
use crate::fx::{
    lock_prepared_at, Kind, LiveDepthLimit, PadSet, SlotParams, UnitParams, MASTER, RACK,
};
use crate::recorder;
use serde_json::{json, Value};
use std::path::Path;

const EFFECTS: [Kind; 15] = [
    Kind::Delay,
    Kind::RevDelay,
    Kind::MtDelay,
    Kind::Echo,
    Kind::PitchEcho,
    Kind::LowCutEcho,
    Kind::PingPong,
    Kind::Reverb,
    Kind::UpEcho,
    Kind::DownEcho,
    Kind::Spiral,
    Kind::SpiralUp,
    Kind::SpiralDown,
    Kind::ReverbUp,
    Kind::ReverbDown,
];

struct Take {
    rec: Vec<f32>,
    output: Vec<f32>,
    cue: Vec<f32>,
}

fn capture(
    source: &Arc<Decoded>,
    frames: usize,
    bus: usize,
    effect: Option<(Kind, bool, u8)>,
) -> Take {
    capture_at(source, (source.sr, frames, 1), bus, effect)
}

fn capture_at(
    source: &Arc<Decoded>,
    (sr, frames, seconds): (u32, usize, usize),
    bus: usize,
    effect: Option<(Kind, bool, u8)>,
) -> Take {
    let deck = usize::from(bus == 1);
    let states: Vec<_> = (0..2)
        .map(|index| {
            Arc::new(Mutex::new(PlayState {
                audio: (index == deck).then(|| source.clone()),
                playing: index == deck,
                deck_no: index as u8,
                volume: 0.75,
                gain: 1.0,
                trim: 1.0,
                fader: 1.0,
                ch_fader: 1.0,
                // Only a mixer strip drives the pre-fader CUE tap.
                strip: 1,
                cue_gain: 0.5,
                smooth: true,
                tempo: 1.0,
                ..Default::default()
            }))
        })
        .collect();

    *RACK.lock() = None;
    let mut stream = level_stream();
    let mut gain = MasterGain::default();
    let mut render_blocks = |count: usize| {
        let mut t = Take {
            rec: vec![0.0; count * 2],
            output: vec![0.0; count * 2],
            cue: vec![0.0; count * 2],
        };
        // Drain like a writer. Three seconds of 96 kHz stereo exceeds
        // the handoff ring even though each callback fits comfortably.
        for ((out, cue), rec) in t
            .output
            .chunks_mut(2 * frames)
            .zip(t.cue.chunks_mut(2 * frames))
            .zip(t.rec.chunks_mut(2 * frames))
        {
            render_cue(&states, out, cue, 2, sr, &mut stream, None, &mut gain, None);
            assert_eq!(recorder::engine().ring.pop(rec), rec.len());
        }
        assert_eq!(recorder::engine().ring.len(), 0);
        t
    };
    // One warm-up passage before the engagement point, with no effect history.
    render_blocks(sr as usize / 10);
    if let Some((kind, stacked, depth)) = effect {
        let mut settings = [UnitParams::new(); 2];
        let p = &mut settings[0];
        p.assign[bus] = true;
        p.live_depth = Some(LiveDepthLimit::Full);
        p.quantize.fill(false);
        p.single = !stacked && crate::fx::info_of(kind).single_id >= 0;
        let slot = |kind| SlotParams {
            on: true,
            level: f32::from(depth) / 100.0,
            time_ms: Some(125.0),
            ..SlotParams::new(kind)
        };
        if p.single {
            p.one = slot(kind);
        } else {
            p.slots[0] = slot(kind);
            if stacked {
                p.slots[1] = slot(Kind::Reverb);
            }
        }
        let mut rack = lock_prepared_at(
            &RACK,
            settings,
            [false; 4],
            [PadSet::NONE; 4],
            false,
            false,
            sr,
        );
        assert_eq!(rack.limited_capacity(), None);
        rack.units[0].params = settings[0];
        rack.performance = true;
        rack.enabled = true;
        assert!(rack.active());
    }
    let t = render_blocks(sr as usize * seconds);
    assert!(states[deck].lock().playing);
    assert!(t
        .rec
        .iter()
        .chain(&t.output)
        .chain(&t.cue)
        .all(|x| x.is_finite() && x.abs() <= 1.000_001));
    t
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn metrics(dry: &[f32], wet: &[f32], rate: u32) -> Value {
    let db = |x: f64| (x > 0.0).then(|| 20.0 * x.log10());
    let peak = |x: &[f32]| x.iter().map(|v| f64::from(v.abs())).fold(0.0_f64, f64::max);
    let window = rate as usize / 10 * 2;
    assert_eq!(dry.len(), wet.len());
    assert_eq!(dry.len() % window, 0);
    let delta = |offset: usize, end: usize| {
        let d = rms(&dry[offset..end]);
        assert!(d > 0.0, "silent bypass");
        db(rms(&wet[offset..end]) / d)
    };
    json!({
        "first_changed_frame": dry.chunks_exact(2).zip(wet.chunks_exact(2))
            .position(|(a,b)| (a[0]-b[0]).abs().max((a[1]-b[1]).abs()) > 1.0e-6),
        "rms_delta_db_100ms": (0..dry.len()/window).map(|i| delta(i * window, (i + 1) * window)).collect::<Vec<_>>(),
        "settled_delta_db": delta(7 * window, wet.len()),
        "bypass_peak_dbfs": db(peak(dry)), "wet_peak_dbfs": db(peak(wet)),
    })
}

fn save_pair(dir: &Path, name: &str, t: &Take, rate: u32) {
    for (tap, data) in [("rec", &t.rec), ("output", &t.output)] {
        let mut wav = recorder::wav_header((data.len() * 2) as u64, rate);
        for x in data {
            let q = (x.clamp(-1.0, 1.0) * 32768.0).round() as i16;
            wav.extend(q.to_le_bytes());
        }
        std::fs::write(dir.join(format!("beat-fx-levels-{tap}-{name}.wav")), wav).unwrap();
    }
}

// Run in a dedicated test process, both here and against the tagged release.
// The input is always decoded by that revision. Keep its original sample rate
// and let the actual deck reader handle each device clock.
#[test]
#[ignore = "requires comparison fixtures and its own recorder process"]
fn recorded_music_levels() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let root = std::path::PathBuf::from(std::env::var_os("RECORDBOX_TEST_MUSIC").unwrap());
    let report =
        std::path::PathBuf::from(std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR").unwrap());
    recorder::arm_level_test();
    let mut rows = Vec::new();
    let extension = if root.join("strings.wav").is_file() {
        "wav"
    } else {
        "ogg"
    };
    for (track, start) in [("strings", 6usize), ("vibe", 16)] {
        let path = root.join(format!("{track}.{extension}"));
        let mut decoded = decode_file(path.to_str().unwrap()).unwrap();
        assert_eq!(
            (decoded.sr, decoded.damaged, decoded.truncated),
            (44_100, 0, false)
        );
        let index = start * decoded.sr as usize * 2;
        decoded.samples = decoded.samples[index..index + 4 * decoded.sr as usize * 2]
            .iter()
            .map(|v| v * 0.25)
            .collect();
        decoded.raw_frames = decoded.samples.len() / 2;
        let source = Arc::new(decoded);
        let dir = report.join(track);
        std::fs::create_dir_all(&dir).unwrap();
        for (sr, frames) in [(44_100, 128), (48_000, 512), (96_000, 512), (48_000, 128)] {
            for (bus, target) in [(0, "deck1"), (1, "deck2"), (MASTER, "master")] {
                let format = (sr, frames, 3);
                let dry = capture_at(&source, format, bus, None);
                assert!(rms(&dry.cue) > 0.001 && rms(&dry.rec) > 0.001);
                assert!(dry
                    .rec
                    .iter()
                    .zip(&dry.output)
                    .all(|(r, o)| (r * 0.75 - o).abs() < 1e-6));
                let save = sr == 44_100 && bus == MASTER;
                if save {
                    save_pair(&dir, "bypass", &dry, sr);
                }
                for (kind, stacked) in EFFECTS
                    .into_iter()
                    .map(|k| (k, false))
                    .chain([(Kind::Echo, true)])
                {
                    if sr == RATE && frames == 128 && kind != Kind::Echo {
                        continue;
                    }
                    let effect = if stacked {
                        "EchoReverb".to_string()
                    } else {
                        format!("{kind:?}")
                    };
                    for depth in [25, 50, 75] {
                        let wet = capture_at(&source, format, bus, Some((kind, stacked, depth)));
                        assert!(
                            wet.cue == dry.cue,
                            "{track} {target} {effect} changed the channel cue"
                        );
                        if save {
                            save_pair(&dir, &format!("{effect}-{depth}"), &wet, sr);
                        }
                        rows.push(json!({
                            "track": track, "start_s": start, "target": target,
                            "sample_rate": sr, "block_frames": frames, "effect": effect,
                            "level_percent": depth, "rec": metrics(&dry.rec,&wet.rec,sr),
                            "output": metrics(&dry.output,&wet.output,sr)
                        }));
                    }
                }
            }
        }
    }
    assert_eq!(rows.len(), 900);
    assert_eq!(
        recorder::engine()
            .dropped
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(crate::fx_health::RACK_HEALTH.quarantined(), 0);
    let result = json!({"version":env!("CARGO_PKG_VERSION"), "cases":rows});
    std::fs::write(
        report.join("music.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
}

fn run_matrix() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let dir = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR").map(std::path::PathBuf::from);
    if let Some(path) = &dir {
        std::fs::create_dir_all(path).unwrap();
    }
    recorder::arm_level_test();
    let mut rows = Vec::new();
    for (sr, frames) in [(44_100, 128), (48_000, 512), (96_000, 512), (48_000, 128)] {
        let demo = crate::demo::DemoSpec {
            bars: 1,
            ..crate::demo::DEMOS[0]
        };
        let samples: Vec<_> = crate::demo::synth(&demo, sr)
            .into_iter()
            .map(|v| v * 0.25)
            .collect();
        let source = Arc::new(Decoded {
            sr,
            raw_frames: samples.len() / 2,
            samples,
            damaged: 0,
            truncated: false,
        });
        for (bus, route) in [(0, "deck1"), (1, "deck2"), (MASTER, "master")] {
            let dry = capture(&source, frames, bus, None);
            assert!(
                rms(&dry.rec) > 0.001 && rms(&dry.cue) > 0.001,
                "{route} at {sr} Hz, {frames} frames, REC {}, CUE {}",
                rms(&dry.rec),
                rms(&dry.cue)
            );
            assert!(dry
                .rec
                .iter()
                .zip(&dry.output)
                .all(|(r, o)| (r * 0.75 - o).abs() < 1.0e-6));
            let save = dir
                .as_deref()
                .filter(|_| sr == RATE && frames == 512 && bus == MASTER);
            if let Some(path) = save {
                save_pair(path, "bypass", &dry, sr);
            }
            for (kind, stacked) in EFFECTS
                .into_iter()
                .map(|k| (k, false))
                .chain([(Kind::Echo, true)])
            {
                // A second callback size at the same rate for Echo and stacked FX.
                if sr == RATE && frames == 128 && kind != Kind::Echo {
                    continue;
                }
                let name = if stacked {
                    "EchoReverb".to_string()
                } else {
                    format!("{kind:?}")
                };
                for depth in [25, 50, 75] {
                    let wet = capture(&source, frames, bus, Some((kind, stacked, depth)));
                    assert!(
                        dry.cue == wet.cue,
                        "{route} {name} {depth} affected the cue bus"
                    );
                    if kind == Kind::Echo && !stacked {
                        // The chosen repeat starts at 125 ms. A drop at engagement
                        // would occur before it, while only dry audio is audible.
                        let first = sr as usize / 10 * 2;
                        assert!(dry.rec[..first]
                            .iter()
                            .zip(&wet.rec)
                            .all(|(a, b)| (a - b).abs() < 1.0e-6));
                        assert!(dry.rec[first..]
                            .iter()
                            .zip(&wet.rec[first..])
                            .any(|(a, b)| (a - b).abs() > 1.0e-6));
                    }
                    // The two DOWN transitions explicitly lower dry gain
                    // above centre. Keep their own floor without trying to
                    // undo that law or normalizing the other effects.
                    let down = matches!(kind, Kind::SpiralDown | Kind::ReverbDown) && depth > 50;
                    let (first_floor, settled_floor) =
                        if down { (-3.5, -3.5) } else { (-0.75, -0.5) };
                    for (tap, a, b) in [
                        ("REC", &dry.rec, &wet.rec),
                        ("master", &dry.output, &wet.output),
                    ] {
                        let window = a.len() / 10;
                        for (interval, range, floor) in [
                            ("engagement", 0..window, first_floor),
                            ("settled", 7 * window..a.len(), settled_floor),
                        ] {
                            let delta = 20.0 * (rms(&b[range.clone()]) / rms(&a[range])).log10();
                            assert!(delta >= floor, "{route} {name} {depth} {tap} {interval} at {sr} Hz, {frames} frames, {delta} dB below bypass");
                        }
                    }
                    if let Some(path) = save {
                        save_pair(path, &format!("{name}-{depth}"), &wet, sr);
                    }
                    rows.push(json!({
                        "target": route, "sample_rate": sr, "block_frames": frames,
                        "effect": name, "level_percent": depth,
                        "rec": metrics(&dry.rec, &wet.rec, sr), "output": metrics(&dry.output,&wet.output,sr)
                    }));
                }
            }
        }
    }
    assert_eq!(rows.len(), 450);
    // Near-full-scale deterministic stereo at the end so release from the
    // recorder limiter cannot carry into another nominal-level comparison.
    let mut high = music(1.25, RATE);
    let data = &mut Arc::get_mut(&mut high).unwrap().samples;
    let peak = data.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
    for x in data {
        *x *= 0.99 / peak;
    }
    let stress = capture(&high, 128, MASTER, Some((Kind::Echo, true, 75)));
    assert!(rms(&stress.rec) > 0.01);
    assert_eq!(
        recorder::engine()
            .dropped
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(crate::fx_health::RACK_HEALTH.quarantined(), 0);
    if let Some(path) = dir {
        let report = json!({
            "source": "Demo Loop 1, first bar, gain 0.25",
            "engagement_ms": 100, "settled_ms": [700,1000], "master_volume": 0.75,
            "cases": rows
        });
        std::fs::write(
            path.join("beat-fx-levels.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn beat_fx_live_level_matrix() {
    const CHILD: &str = "RECORDBOX_TEST_FX_LEVEL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return run_matrix();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "audio::realtime_tests::levels::beat_fx_live_level_matrix",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "child failed\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
