//! Opt-in, fresh-process test. The recorder writes a real WAV, while library
//! analysis and HTDemucs run independently of the mixer and one another.
use super::super::mix_load;
use super::*;
use crate::stems::{self, SeparationDevice};
use anyhow::{ensure, Result};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::Duration;

const BLOCK: usize = 128;

fn inputs() -> Result<(Vec<Arc<Decoded>>, bool)> {
    let paths: Vec<_> = (1..=4)
        .filter_map(|i| std::env::var_os(format!("RECORDBOX_MIX_TRACK_{i}")))
        .collect();
    if paths.is_empty() {
        return Ok((tracks(true), false));
    }
    ensure!(paths.len() == 4, "provide four tracks or none");
    let mut clips = Vec::new();
    for path in paths {
        let path = std::path::Path::new(&path);
        ensure!(
            path.is_absolute() && path.is_file(),
            "need a local recording"
        );
        let mut clip = decode_prefix(path.to_str().unwrap_or_default(), 50)
            .map_err(|_| anyhow::anyhow!("could not decode the selected excerpt"))?;
        let sr = clip.sr as usize;
        ensure!((32_000..=96_000).contains(&sr) && clip.frames() >= 45 * sr);
        // Leave room for sums and the effects return. Never print a file name.
        clip.samples.drain(..20 * sr);
        clip.samples.truncate(64 * sr);
        clip.raw_frames = clip.samples.len() / 2;
        let gain = 0.26 / peak(&clip.samples).max(0.1);
        for x in &mut clip.samples {
            *x *= gain;
        }
        clips.push(Arc::new(clip));
    }
    Ok((clips, true))
}

#[path = "mix_timing.rs"]
mod timing;

fn separate(
    track: &Decoded,
    active: &AtomicBool,
    done: &AtomicBool,
    device: SeparationDevice,
) -> Result<Vec<stems::Stems>> {
    let _deck = crate::jobs::deck_compute();
    if device == SeparationDevice::GpuOnly {
        match std::env::var("RECORDBOX_MIX_ADAPTER")?.as_str() {
            "software" => stems::mix_software_adapter()?,
            "physical" => (),
            _ => anyhow::bail!("choose software or physical"),
        }
        println!("MIX_ADAPTER {}", stems::backend_label());
        ensure!(stems::gpu_active(), "graphics backend unavailable");
    }
    let pcm = &track.samples[..6 * track.sr as usize];
    let mut outputs = Vec::new();
    for pass in 1..=4 {
        let started = Instant::now();
        let output = stems::separate_with_live(
            &stems::CATALOG[1],
            pcm,
            track.sr,
            &mut |_| true,
            device,
            None,
            &mut |phase| active.store(phase == stems::SeparationPhase::Separating, SeqCst),
        );
        active.store(false, SeqCst);
        let elapsed = started.elapsed();
        let output = output?;
        if device == SeparationDevice::GpuOnly {
            ensure!(stems::gpu_active() && stems::backend_hold().is_none());
        }
        ensure!(
            output.len > 0
                && output.data.len() == 8 * output.len
                && output.data.iter().all(|x| x.is_finite())
        );
        println!("MIX_STEMS pass={pass} elapsed_ms={}", elapsed.as_millis());
        outputs.push(output);
        if done.load(SeqCst) {
            break;
        }
    }
    Ok(outputs)
}

// Keep every pass for comparison, but never run a second, unrelated CPU
// separation inside the measurement window of a graphics test.
fn verify_outputs(track: &Decoded, outputs: &[stems::Stems]) -> Result<()> {
    let _deck = crate::jobs::deck_compute();
    let reference = stems::separate_with_device(
        &stems::CATALOG[1],
        &track.samples[..6 * track.sr as usize],
        track.sr,
        &mut |_| true,
        SeparationDevice::Cpu,
    )?;
    for (index, output) in outputs.iter().enumerate() {
        let error = stems::mix_stem_error(&reference, output)?;
        println!(
            "MIX_PARITY pass={} worst_part_relative_rms={error:.7}",
            index + 1
        );
        ensure!(error <= 0.03, "separation differs from CPU by more than 3%");
    }
    Ok(())
}

#[test]
#[ignore = "requires a disposable profile, HTDemucs model and a graphics adapter"]
fn unattended_mix_with_separation() -> Result<()> {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    ensure!(
        std::env::var("PREPDECK_DATA").is_ok_and(|p| std::path::Path::new(&p).is_absolute()),
        "set a disposable profile first"
    );
    // This ignored test runs alone, with the same startup policy as main().
    let pool = crate::jobs::init_compute_pool();
    ensure!(pool.built, "run the mix test in a fresh process");
    let case = std::env::var("RECORDBOX_MIX_CASE").unwrap_or_else(|_| "all".into());
    let paced = std::env::var("RECORDBOX_MIX_PACED").as_deref() == Ok("1");
    let (record, analyze, device) = match case.as_str() {
        "idle" => (false, false, None),
        "record" => (true, false, None),
        "analysis" => (false, true, None),
        "cpu" => (false, false, Some(SeparationDevice::Cpu)),
        "stems" => (false, false, Some(SeparationDevice::GpuOnly)),
        "all" => (true, true, Some(SeparationDevice::GpuOnly)),
        _ => anyhow::bail!("unexpected mix case"),
    };
    if device.is_some() {
        ensure!(
            stems::model_ready(&stems::CATALOG[1]),
            "HTDemucs model missing"
        );
    }
    let (tracks, private) = inputs()?;
    println!(
        "MIX_WORKERS case={case} private={private} threads={} logical={} override={}",
        pool.threads, pool.logical, pool.user_override
    );
    let rounds: usize = std::env::var("RECORDBOX_MIX_ROUNDS")
        .unwrap_or_else(|_| "90".into())
        .parse()?;
    ensure!((3..=180).contains(&rounds));
    let states: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| Arc::new(deck(i, t)))
        .collect();
    let mut units = prepare_fx();
    let mut stream = level_stream();
    let mut gain = MasterGain::for_stream();
    let mut master = [0.0; 2 * BLOCK];
    let mut cue = [0.0; 2 * BLOCK];
    let mut render = |out: &mut [f32], phones: &mut [f32]| {
        render_cue(
            &states,
            out,
            phones,
            2,
            RATE,
            &mut stream,
            None,
            &mut gain,
            None,
        );
    };
    let engine = recorder::engine();
    engine.set_preroll(false);
    engine.set_gain(1.);
    for _ in 0..64 {
        render(&mut master, &mut cue);
    }
    let temp = tempfile::tempdir()?;
    let wav = temp.path().join("set.wav");
    let take = record.then(|| {
        recorder::Session::start_on(
            engine,
            wav.clone(),
            recorder::RecSettings {
                silence_db: -60.,
                silence_ms: 1000.,
                auto_split: false,
                auto_stop: false,
            },
        )
        .expect("start REC OUT")
    });
    let library = analyze.then(|| mix_load::start(&tracks));
    let active = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let mut quiet = 0;
    let mut peak_out = 0.0f32;
    let mut timing = timing::Timing::new(ROUND * rounds * STEP / BLOCK, paced);
    let before = AUDIO_CONTENDED.load(Relaxed);
    let (result, elapsed, outputs) = std::thread::scope(|scope| {
        let worker = device.map(|d| {
            let (track, active, done) = (&tracks[0], &active, &done);
            scope.spawn(move || separate(track, active, done, d))
        });
        #[cfg(windows)]
        let mut mmcss = MmcssRegistration::default();
        #[cfg(windows)]
        if paced && std::env::var("RECORDBOX_MIX_ORDINARY").as_deref() != Ok("1") {
            mmcss.register();
            println!("MIX_MMCSS registered={}", mmcss.registration.is_some());
        }
        let start = Instant::now();
        for n in 0..ROUND * rounds {
            // Feed at up to 4x normal speed instead of drowning the actual
            // disk writer in a burst. Never count pacing as callback work.
            let tick_start = Instant::now();
            let (pos, travel) = motion(&states, &mut units, n, true);
            let mut tick_peak = 0.0_f32;
            for _ in 0..STEP / BLOCK {
                let due = timing.wait(start);
                #[cfg(target_os = "linux")]
                let switches = timing::switches();
                let busy = active.load(SeqCst);
                let since = Instant::now();
                let ((), heap) = forbid_alloc(|| render(&mut master, &mut cue));
                let end = Instant::now();
                timing.record(
                    due,
                    since,
                    end,
                    busy && active.load(SeqCst),
                    #[cfg(target_os = "linux")]
                    switches,
                );
                assert_eq!(heap, 0, "callback heap calls at {n}");
                tick_peak = tick_peak.max(peak(&master));
                assert!(tick_peak <= 1.001 && peak(&cue) <= 1.001);
            }
            peak_out = peak_out.max(tick_peak);
            if !(192..240).contains(&(n % ROUND)) && tick_peak < 1e-6 {
                quiet += 1;
            }
            verify_motion(&states, n, pos, travel);
            if !paced {
                if let Some(wait) = Duration::from_millis(8).checked_sub(tick_start.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
        }
        done.store(true, SeqCst);
        let elapsed = start.elapsed();
        #[cfg(windows)]
        drop(mmcss);
        let result = take.map(|take| take.finish(engine));
        if let Some(library) = library {
            library.finish();
        }
        (
            result,
            elapsed,
            worker.map(|w| w.join().unwrap()).transpose(),
        )
    });
    let overlap = timing.report(&case, AUDIO_CONTENDED.load(Relaxed) - before);
    let outputs = outputs?;
    if device == Some(SeparationDevice::GpuOnly) {
        verify_outputs(&tracks[0], outputs.as_deref().unwrap())?;
    }
    let frames = rounds * ROUND * STEP;
    println!("MIX_ENDURANCE case={case} rounds={rounds} audio_s={:.3} elapsed_s={:.3} peak={peak_out:.5} quiet_ticks={quiet}",
        frames as f64/f64::from(RATE),elapsed.as_secs_f64());
    ensure!(
        device.is_none() || overlap > 0,
        "no inference overlapped playback"
    );
    ensure!(peak_out > 0.001 && states.iter().all(|s| s.lock().playing));
    ensure!(private || quiet == 0);
    if let Some(result) = result {
        let expected = (frames as u64 * u64::from(recorder::REC_RATE)).div_ceil(u64::from(RATE));
        let (rate, channels, bits, _, bytes) = recorder::wav_info(&wav)?;
        println!(
            "MIX_WAV frames={} expected={expected} dropped={} clipped={}",
            result.frames, result.dropped, result.clipped_samples
        );
        ensure!(result.error.is_none() && !result.auto_stopped);
        ensure!(result.dropped == 0 && result.clipped_samples == 0);
        ensure!((rate, channels, bits, bytes) == (recorder::REC_RATE, 2, 16, 4 * expected));
        ensure!(result.frames == expected);
    }
    check_faults();
    temp.close()?;
    Ok(())
}
