//! Playback while a deck separates on the CPU (#297 item 1). Device-free, like
//! `fx_latency_bench`: the real stereo callback (`render`) runs on its own thread, paced at
//! its buffer period; a stand-in interface thread does a fixed amount of work every 16.7 ms;
//! and a lowered thread, like `rb-stems`, runs Candle on the CPU until a fixed workload is
//! done. The report gives callback time and over-budget callbacks, late completions (the
//! buffer was not ready one period after it was due, which a device would hear as an XRUN),
//! interface frame times and the separation time.
//!
//! Rayon's global pool can be built only once per process, so run each mode in its own
//! process, alone, with `--ignored --nocapture --test-threads=1`:
//!
//! ```sh
//! RECORDBOX_STEMS_SOAK=idle    cargo test --bin recordbox stems_playback_soak -- --ignored --nocapture --test-threads=1
//! RECORDBOX_STEMS_SOAK=default cargo test --bin recordbox stems_playback_soak -- --ignored --nocapture --test-threads=1
//! RECORDBOX_STEMS_SOAK=bounded cargo test --bin recordbox stems_playback_soak -- --ignored --nocapture --test-threads=1
//! ```
//!
//! - `idle`: playback and interface only, the baseline.
//! - `default`: Rayon and Candle at their own defaults, as Recordbox ran before #297.
//! - `bounded`: the pool as `main` configures it (`jobs::init_compute_pool`).
//!
//! The default workload needs no model: per round, a transformer-sized matrix product, an
//! encoder-sized convolution and large element-wise operations, the three kinds of CPU work
//! HTDemucs does. `RECORDBOX_STEMS_SOAK_MODEL=/path/to/checkpoint.th` separates generated audio
//! with that HTDemucs checkpoint instead (Candle's barrier workers are then lowered in both
//! pool modes, because `htdemucs::separate` does it). Other knobs: `RECORDBOX_STEMS_SOAK_FRAMES`
//! (buffer, default 256), `RECORDBOX_STEMS_SOAK_DECKS` (default 2), `RECORDBOX_STEMS_SOAK_ROUNDS`
//! (stand-in rounds, default 60), `RECORDBOX_STEMS_SOAK_SECONDS` (generated audio for a model,
//! default 30; idle duration, default 20). The callback thread keeps normal priority, as on
//! Linux outputs through PipeWire (`default`); a `hw:` output's realtime thread is not modelled.

use super::*;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
const UI_PERIOD: Duration = Duration::from_micros(16_667);

fn env_number(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

#[derive(Default)]
struct Timings {
    /// Time inside the callback, per buffer.
    busy: Vec<Duration>,
    /// How late each buffer's callback started, against its absolute schedule.
    wake: Vec<Duration>,
    late: usize,
}

fn percentile(sorted: &[Duration], pct: usize) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((pct * sorted.len()).div_ceil(100)).clamp(1, sorted.len()) - 1].as_secs_f64() * 1e3
}

/// The real stereo callback at a fixed period until `stop`. Buffers are scheduled from the
/// start, so a stall counts every buffer it delays.
fn play(stop: &AtomicBool, frames: usize, decks: usize) -> Timings {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let len = RATE as usize * 20;
    let pcm = (0..len)
        .flat_map(|i| {
            let v = 0.2 * (i as f32 * 330.0 * std::f32::consts::TAU / RATE as f32).sin();
            [v, v * 0.8]
        })
        .collect();
    let audio = Arc::new(Decoded {
        sr: RATE,
        samples: pcm,
        raw_frames: len,
        damaged: 0,
        truncated: false,
    });
    let states: Vec<_> = (0..decks)
        .map(|deck_no| {
            Arc::new(Mutex::new(PlayState {
                deck_no: deck_no as u8,
                audio: Some(audio.clone()),
                playing: true,
                volume: 1.0,
                gain: 1.0,
                smooth: true,
                ..Default::default()
            }))
        })
        .collect();
    let mut out = vec![0.0; frames * 2];
    for _ in 0..64 {
        render(&states, &mut out, 2, RATE);
    }
    let period = Duration::from_secs_f64(frames as f64 / f64::from(RATE));
    let capacity = (1800.0 / period.as_secs_f64()) as usize;
    let mut t = Timings {
        busy: Vec::with_capacity(capacity),
        wake: Vec::with_capacity(capacity),
        late: 0,
    };
    let start = Instant::now();
    let mut block = 0u32;
    while !stop.load(Ordering::Relaxed) && t.busy.len() < capacity {
        let due = start + period * block;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let entered = Instant::now();
        render(black_box(&states), black_box(&mut out), 2, RATE);
        let done = Instant::now();
        t.busy.push(done - entered);
        t.wake.push(entered.saturating_duration_since(due));
        t.late += usize::from(done > due + period);
        block += 1;
        // Outside the timed span: loop the generated audio.
        for state in &states {
            let mut s = state.lock();
            if s.pos > (len - 4 * frames) as f64 {
                s.pos = 0.0;
            }
        }
    }
    assert!(
        out.iter().all(|v| v.is_finite()) && out.iter().any(|v| v.abs() > 1e-6),
        "the decks stopped playing"
    );
    t
}

/// A fixed amount of interface work every frame, at normal priority. Returns how long each
/// frame took from its due time to the end of its work.
fn interface(stop: &AtomicBool) -> Vec<Duration> {
    let mut frames = Vec::with_capacity(200_000);
    let start = Instant::now();
    let mut n = 0u32;
    let mut acc = 0.0_f32;
    while !stop.load(Ordering::Relaxed) && frames.len() < frames.capacity() {
        let due = start + UI_PERIOD * n;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        for i in 0..400_000u32 {
            acc = black_box(acc.mul_add(0.999_9, (i & 1023) as f32 * 1e-6));
        }
        frames.push(Instant::now().saturating_duration_since(due));
        n += 1;
    }
    black_box(acc);
    frames
}

/// One stand-in round: the transformer's projection, an encoder convolution and the
/// element-wise work between layers.
fn stand_in_round(
    x: &candle_core::Tensor,
    w: &candle_core::Tensor,
    wave: &candle_core::Tensor,
    kernel: &candle_core::Tensor,
) -> candle_core::Result<f32> {
    let projected = x.matmul(w)?;
    let activated = projected.gelu_erf()?;
    let mixed = (&activated + &projected)?;
    let encoded = wave.conv1d(kernel, 2, 4, 1, 1)?.gelu_erf()?;
    Ok(mixed.mean_all()?.to_scalar::<f32>()? + encoded.mean_all()?.to_scalar::<f32>()?)
}

fn separate(pool: &str) -> anyhow::Result<(Duration, String)> {
    use candle_core::{Device, Tensor};
    // As `rb-stems` does on every platform for a deck separation.
    let _deck = crate::jobs::deck_compute();
    if pool == "bounded" {
        // As `htdemucs::separate` does before its first segment.
        crate::jobs::lower_candle_workers_once();
    }
    if let Some(path) = std::env::var_os("RECORDBOX_STEMS_SOAK_MODEL") {
        let seconds = env_number("RECORDBOX_STEMS_SOAK_SECONDS", 30);
        let len = 44_100 * seconds;
        let audio: Vec<f32> = (0..2 * len)
            .map(|i| {
                let t = (i % len) as f32 / 44_100.0;
                0.3 * (t * 110.0 * std::f32::consts::TAU).sin()
                    + 0.1
                        * (t * 1_760.0 * std::f32::consts::TAU).sin()
                        * ((t * 2.0).fract() < 0.1) as u8 as f32
            })
            .collect();
        let graph = crate::stems::htdemucs::Graph::load(std::path::Path::new(&path), &Device::Cpu)?;
        let started = Instant::now();
        let parts = crate::stems::htdemucs::separate(
            &graph,
            &Device::Cpu,
            &audio,
            len,
            &Default::default(),
            &mut |_, _| true,
        )?;
        anyhow::ensure!(
            parts.iter().all(|v| v.is_finite()),
            "non-finite separation output"
        );
        return Ok((
            started.elapsed(),
            format!("htdemucs, {seconds} s of generated audio"),
        ));
    }
    let rounds = env_number("RECORDBOX_STEMS_SOAK_ROUNDS", 60);
    let filled = |n: usize, scale: f32| {
        (0..n)
            .map(|i| ((i * 7919) % 1013) as f32 / 1013.0 * scale - scale / 2.0)
            .collect::<Vec<_>>()
    };
    let x = Tensor::from_vec(filled(2048 * 512, 1.0), (2048, 512), &Device::Cpu)?;
    let w = Tensor::from_vec(filled(512 * 1536, 0.05), (512, 1536), &Device::Cpu)?;
    let wave = Tensor::from_vec(filled(48 * 65_536, 1.0), (1, 48, 65_536), &Device::Cpu)?;
    let kernel = Tensor::from_vec(filled(96 * 48 * 8, 0.05), (96, 48, 8), &Device::Cpu)?;
    let started = Instant::now();
    let mut check = 0.0;
    for _ in 0..rounds {
        check += stand_in_round(&x, &w, &wave, &kernel)?;
    }
    anyhow::ensure!(check.is_finite(), "non-finite stand-in result");
    Ok((started.elapsed(), format!("stand-in, {rounds} rounds")))
}

#[test]
#[ignore = "paced timing, minutes long; run alone, one pool mode per process"]
fn stems_playback_soak() {
    let mode = std::env::var("RECORDBOX_STEMS_SOAK").unwrap_or_else(|_| "bounded".into());
    assert!(
        matches!(mode.as_str(), "idle" | "default" | "bounded"),
        "RECORDBOX_STEMS_SOAK is idle, default or bounded"
    );
    let pool = (mode == "bounded").then(crate::jobs::init_compute_pool);
    if let Some(pool) = pool {
        assert!(
            pool.built,
            "Rayon's global pool started before the soak could size it; run the soak alone"
        );
    }
    let frames = env_number("RECORDBOX_STEMS_SOAK_FRAMES", 256);
    let decks = env_number("RECORDBOX_STEMS_SOAK_DECKS", 2);
    let stop = Arc::new(AtomicBool::new(false));
    let audio = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("soak-audio".into())
            .spawn(move || play(&stop, frames, decks))
            .unwrap()
    };
    let ui = {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("soak-ui".into())
            .spawn(move || interface(&stop))
            .unwrap()
    };
    // Let playback settle before the workload starts.
    std::thread::sleep(Duration::from_secs(2));
    let (separation, workload) = if mode == "idle" {
        std::thread::sleep(Duration::from_secs(
            env_number("RECORDBOX_STEMS_SOAK_SECONDS", 20) as u64,
        ));
        (None, "none".to_owned())
    } else {
        let mode = mode.clone();
        let (elapsed, workload) = std::thread::Builder::new()
            .name("soak-stems".into())
            .spawn(move || separate(&mode))
            .unwrap()
            .join()
            .unwrap()
            .expect("separation");
        (Some(elapsed), workload)
    };
    stop.store(true, Ordering::Relaxed);
    let mut timings = audio.join().unwrap();
    let mut frames_ui = ui.join().unwrap();
    timings.busy.sort_unstable();
    timings.wake.sort_unstable();
    frames_ui.sort_unstable();
    let period = Duration::from_secs_f64(frames as f64 / f64::from(RATE));
    let over = timings.busy.iter().filter(|d| **d > period).count();
    let rayon_threads = rayon::current_num_threads();
    let threads = match pool {
        Some(pool) => format!(
            "{} of {} logical (Candle default {})",
            pool.threads, pool.logical, pool.candle_default
        ),
        None => format!(
            "Rayon default {rayon_threads}, Candle split {}",
            candle_core::utils::get_num_threads()
        ),
    };
    println!(
        "STEMS playback soak: mode={mode}, pool={threads}, workload={workload}, separation_s={}, frames={frames}, decks={decks}, \
         buffers={}, budget_ms={:.3}, callback_p50_ms={:.3}, callback_p99_ms={:.3}, callback_max_ms={:.3}, over_budget={over}, \
         late_completions={}, wake_p99_ms={:.3}, wake_max_ms={:.3}, ui_frames={}, ui_p50_ms={:.2}, ui_p95_ms={:.2}, ui_max_ms={:.2}, \
         debug_assertions={}",
        separation.map_or("n/a".into(), |d| format!("{:.2}", d.as_secs_f64())),
        timings.busy.len(), period.as_secs_f64() * 1e3,
        percentile(&timings.busy, 50), percentile(&timings.busy, 99), percentile(&timings.busy, 100),
        timings.late, percentile(&timings.wake, 99), percentile(&timings.wake, 100),
        frames_ui.len(), percentile(&frames_ui, 50), percentile(&frames_ui, 95), percentile(&frames_ui, 100),
        cfg!(debug_assertions),
    );
}
