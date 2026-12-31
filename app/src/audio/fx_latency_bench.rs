//! Device-free timing of the stereo audio callback, including deck rendering and the FX rack.
//! Run this ignored test on its own, with --nocapture and --test-threads=1. For a CPU
//! contention run, set RECORDBOX_FX_CPU_LOAD=1 and pin the process to one available CPU.
//! The other thread then competes with the callback at ordinary priority.
//! Set RECORDBOX_FX_BENCH_ALL=1 to also time every remaining Beat FX kind.

use super::*;
use crate::fx::{Kind, Rack, SlotParams, UnitParams, RACK};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const WARM: usize = 64;
const SAMPLES: usize = 300;

// Alternate full and muted calls to limit shared-runner bias. A noisy
// wall-clock comparison is evidence, never a sound or timing gate.
#[test]
fn muted_reverse_latency_report() {
    let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") else {
        return;
    };
    use crate::fx_rev::{RevFx, RevMode};
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let mut rows = Vec::new();
    for mode in [RevMode::Echo, RevMode::Pitch] {
        for (feedback, retime) in [(0.0, false), (0.7, false), (0.0, true), (0.7, true)] {
            let mut cores = [RevFx::new(), RevFx::new()];
            for core in &mut cores {
                core.setup(mode, RATE as f32);
            }
            let mut ns = [[0.0_f64; 7]; 2];
            for pass in 0..8 {
                for lane in [pass % 2, 1 - pass % 2] {
                    let core = &mut cores[lane];
                    let start = Instant::now();
                    for block in 0..128 {
                        if block % 13 == 0 {
                            core.play_head_both();
                        }
                        let times = if retime && block % 8 >= 4 {
                            [38.0, 24.0]
                        } else {
                            [22.0, 36.0]
                        };
                        core.begin_call_mode(
                            256,
                            256,
                            times,
                            [feedback; 2],
                            [false; 2],
                            0.08,
                            true,
                        );
                        for i in 0..256 {
                            let x = ((i + block) % 97) as f32 / 128.0 - 0.4;
                            if lane == 0 {
                                core.next(x, -x);
                            } else {
                                core.write_muted(x, -x);
                            }
                        }
                    }
                    black_box(&*core);
                    if pass > 0 {
                        ns[lane][pass - 1] = start.elapsed().as_nanos() as f64 / (128 * 256) as f64;
                    }
                }
            }
            for sample in &mut ns {
                sample.sort_by(f64::total_cmp);
            }
            let (full, muted) = (ns[0][3], ns[1][3]);
            rows.push(serde_json::json!({
                "mode": format!("{mode:?}"), "feedback": feedback, "retime": retime,
                "full_ns_per_frame": full, "muted_ns_per_frame": muted,
                "saved_percent": (1.0 - muted / full) * 100.0,
            }));
        }
    }
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let report = serde_json::json!({
        "rate": RATE, "frames_per_call": 256, "median_of": 7,
        "debug_assertions": cfg!(debug_assertions), "cases": rows,
    });
    std::fs::write(
        dir.join("fx-reverse.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "paced hardware-dependent timing, run alone"]
fn performance_fx_callback_latency() {
    // The shipped callback flushes denormals (`fill_guarded`); time it the same way.
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let stop = Arc::new(AtomicBool::new(false));
    let load = std::env::var_os("RECORDBOX_FX_CPU_LOAD").is_some();
    let all = std::env::var_os("RECORDBOX_FX_BENCH_ALL").is_some();
    let worker = load.then(|| {
        let stop = stop.clone();
        std::thread::spawn(move || {
            // Repeat a small dense matrix/vector product. This provides CPU pressure
            // without requiring any model weights, GPU, or a particular STEMS provider.
            let matrix: Vec<f32> = (0..256 * 256).map(|i| (i % 97) as f32 / 97.0).collect();
            let vector = [1.0_f32 / 256.0; 256];
            while !stop.load(Ordering::Relaxed) {
                for row in matrix.chunks_exact(256) {
                    black_box(
                        row.iter()
                            .zip(black_box(&vector))
                            .map(|(a, b)| a * b)
                            .sum::<f32>(),
                    );
                }
            }
        })
    });
    let prior = RACK.lock().take();
    for frames in [128, 512] {
        let dry = measure(None, frames, load, false);
        assert_eq!(
            measure(Some(Kind::Echo), frames, load, true),
            dry,
            "a bypassed hardware rack changed the audio"
        );
        for effect in [Kind::Echo, Kind::ReverbUp] {
            assert_ne!(
                measure(Some(effect), frames, load, false),
                dry,
                "{effect:?} bypassed for all buffers"
            );
        }
        if all {
            for info in &crate::fx::INFO {
                if matches!(info.kind, Kind::Echo | Kind::ReverbUp) {
                    continue;
                }
                if measure(Some(info.kind), frames, load, false) == dry {
                    // For instance, PITCH at zero semitones is dry by design.
                    println!("{} matched the dry digest at {frames} frames", info.name);
                }
            }
        }
    }
    *RACK.lock() = prior;
    stop.store(true, Ordering::Relaxed);
    if let Some(worker) = worker {
        worker.join().unwrap();
    }
}

fn measure(effect: Option<Kind>, frames: usize, load: bool, bypassed: bool) -> u64 {
    let n = (WARM + SAMPLES + 2) * frames;
    let pcm = (0..n)
        .flat_map(|i| {
            let v = 0.2 * (i as f32 * 330.0 * std::f32::consts::TAU / RATE as f32).sin();
            [v, v * 0.8]
        })
        .collect();
    let audio = Arc::new(Decoded {
        sr: RATE,
        samples: pcm,
        raw_frames: n,
        damaged: 0,
        truncated: false,
    });
    let states: Vec<_> = (0..2)
        .map(|deck_no| {
            Arc::new(Mutex::new(PlayState {
                deck_no,
                audio: Some(audio.clone()),
                playing: true,
                volume: 1.0,
                gain: 1.0,
                smooth: true,
                ..Default::default()
            }))
        })
        .collect();
    *RACK.lock() = effect.map(|kind| {
        let mut rack = Box::new(Rack::new());
        let mut unit = UnitParams::new();
        unit.assign[0] = true;
        unit.single = crate::fx::info_of(kind).single_id >= 0;
        let slot = SlotParams {
            on: true,
            level: 0.55,
            ..SlotParams::new(kind)
        };
        if unit.single {
            unit.one = slot;
        } else {
            unit.slots[0] = slot;
        }
        rack.enabled = true;
        rack.units[0].params = unit;
        rack.units[0].prepare(&unit.assign);
        rack.prepare_rev();
        if bypassed {
            // A previously armed hidden-panel effect leaves allocated delay lines,
            // assignments and a real tail when the hardware OFF reaches the graph.
            rack.process(0, &mut [0.25; 256], RATE);
            rack.enabled = false;
            // Since 0.10.10 the OFF lets that tail ring out instead of cutting it: the rack
            // stays active, and the callback keeps rendering the routed tail (#317).
            assert!(rack.active(), "the OFF cut the effect's tail");
            drain_tail(&mut rack);
            rack.scratch[0][0] = f32::NAN;
        }
        rack
    });
    let mut out = vec![0.0; frames * 2];
    for _ in 0..WARM {
        render(&states, &mut out, 2, RATE);
    }
    let period = Duration::from_secs_f64(frames as f64 / f64::from(RATE));
    let start = Instant::now();
    let mut durations = Vec::with_capacity(SAMPLES);
    let mut missed = 0;
    let mut digest = 0xcbf29ce484222325_u64;
    for block in 0..SAMPLES {
        let due = start + period * block as u32;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let entered = Instant::now();
        render(black_box(&states), black_box(&mut out), 2, RATE);
        let done = Instant::now();
        durations.push(done - entered);
        missed += usize::from(done > due + period);
        // Outside the timed span. Repeated runs with matching digests also covered
        // identical audio despite different scheduler delays or provider load.
        for sample in &out {
            assert!(
                sample.is_finite(),
                "{effect:?}: non-finite audio in block {block}"
            );
            digest = (digest ^ u64::from(sample.to_bits())).wrapping_mul(0x100000001b3);
        }
    }
    assert!(states.iter().all(|s| s.lock().playing));
    assert!(out.iter().all(|v| v.is_finite()) && out.iter().any(|v| v.abs() > 1e-6));
    if bypassed {
        // Rendering through the effects rack clears and fills deck zero's scratch.
        assert!(
            RACK.lock().as_ref().unwrap().scratch[0][0].is_nan(),
            "idle callbacks entered the FX branch"
        );
    }
    durations.sort_unstable();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let over = durations.iter().filter(|d| **d > period).count();
    let p50 = us(durations[(SAMPLES - 1) / 2]);
    let p99 = us(durations[(99 * SAMPLES).div_ceil(100) - 1]);
    let max = us(durations[SAMPLES - 1]);
    let budget = us(period);
    println!("FX callback {effect:?}, bypassed={bypassed}, synthetic_cpu_load={load}, frames={frames}, blocks={SAMPLES}, budget_us={budget:.1}, p50_us={p50:.1}, p99_us={p99:.1}, max_us={max:.1}, p50_period={:.5}, p99_period={:.5}, max_period={:.5}, over_budget={over}, late_completions={missed}, audio_digest={digest:016x}",
        p50 / budget, p99 / budget, max / budget);
    digest
}

/// Render silence through deck one's routed tail, as the callback does after the OFF, until it
/// has rung out: from then on the bypassed rack must cost nothing and change nothing. An echo's
/// drain is capped in time, so this ends well within a minute of audio.
fn drain_tail(rack: &mut Rack) {
    let mut silence = [0.0; 512];
    let mut periods = 0;
    while rack.active() {
        assert!(
            periods < 60 * RATE as usize / 256,
            "the tail still rang after a minute"
        );
        rack.begin_period(256, RATE);
        silence.fill(0.0);
        rack.process(0, &mut silence, RATE);
        periods += 1;
    }
    println!(
        "bypassed rack: the tail rang for {:.2} s after the OFF",
        periods as f64 * 256.0 / f64::from(RATE)
    );
}

#[test]
#[ignore = "uses the global FX rack; run with --test-threads=1"]
fn oversized_stereo_callback_uses_fixed_fx_scratch_without_allocating() {
    let prior = RACK.lock().take();
    let state = Arc::new(Mutex::new(PlayState {
        audio: Some(Arc::new(Decoded {
            sr: RATE,
            samples: vec![0.125; crate::fx::SCRATCH_SAMPLES * 3],
            raw_frames: crate::fx::SCRATCH_SAMPLES * 3 / 2,
            damaged: 0,
            truncated: false,
        })),
        playing: true,
        volume: 1.0,
        gain: 1.0,
        ..Default::default()
    }));
    let mut rack = Box::new(Rack::new());
    rack.enabled = true;
    rack.units[0].params.assign[0] = true;
    assert!(rack.active());
    *RACK.lock() = Some(rack);
    let mut out = vec![0.0; crate::fx::SCRATCH_SAMPLES + 128];
    let ((), heap) = crate::rt_guard::forbid_alloc(|| {
        render(std::slice::from_ref(&state), &mut out, 2, RATE);
    });
    let scratch = RACK.lock().as_ref().unwrap().scratch[0].len();
    *RACK.lock() = prior;
    assert_eq!(heap, 0);
    assert_eq!(scratch, crate::fx::SCRATCH_SAMPLES);
    assert_eq!(state.lock().pos, (out.len() / 2) as f64);
    assert!(out.iter().all(|&x| x.is_finite()));
    assert!(out[crate::fx::SCRATCH_SAMPLES..]
        .iter()
        .any(|&x| x.abs() > 0.001));
}
