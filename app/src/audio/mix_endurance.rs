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

fn separate(track: &Decoded, active: &AtomicBool, done: &AtomicBool) -> Result<()> {
    crate::jobs::lower_compute_priority();
    let _deck = crate::jobs::deck_compute();
    let model = &stems::CATALOG[1];
    let pcm = &track.samples[..6 * track.sr as usize];
    let mut reference = None;
    for pass in 1..=4 {
        let started = Instant::now();
        let output = stems::separate_with_live(
            model,
            pcm,
            track.sr,
            &mut |_| true,
            SeparationDevice::GpuOnly,
            None,
            &mut |phase| active.store(phase == stems::SeparationPhase::Separating, SeqCst),
        );
        active.store(false, SeqCst);
        let elapsed = started.elapsed();
        let output = output?;
        ensure!(stems::gpu_active() && stems::backend_hold().is_none());
        if reference.is_none() {
            reference = Some(stems::separate_with_device(
                model,
                pcm,
                track.sr,
                &mut |_| true,
                SeparationDevice::Cpu,
            )?);
        }
        let error = stems::mix_stem_error(reference.as_ref().unwrap(), &output)?;
        println!(
            "MIX_STEMS pass={pass} elapsed_ms={} worst_part_relative_rms={error:.7}",
            elapsed.as_millis()
        );
        ensure!(error <= 0.03, "separation differs from CPU by more than 3%");
        if done.load(SeqCst) {
            break;
        }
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
    ensure!(
        stems::model_ready(&stems::CATALOG[1]),
        "HTDemucs model missing"
    );
    let (tracks, private) = inputs()?;
    match std::env::var("RECORDBOX_MIX_ADAPTER")?.as_str() {
        "software" => stems::mix_software_adapter()?,
        "physical" => (),
        _ => anyhow::bail!("choose software or physical"),
    }
    let rounds: usize = std::env::var("RECORDBOX_MIX_ROUNDS")
        .unwrap_or_else(|_| "90".into())
        .parse()?;
    ensure!((3..=180).contains(&rounds));
    println!("MIX_ADAPTER {} private={private}", stems::backend_label());
    ensure!(stems::gpu_active(), "graphics backend unavailable");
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
    let take = recorder::Session::start_on(
        engine,
        wav.clone(),
        recorder::RecSettings {
            silence_db: -60.,
            silence_ms: 1000.,
            auto_split: false,
            auto_stop: false,
        },
    )
    .expect("start REC OUT");
    let library = mix_load::start(&tracks);
    let active = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let mut overlap = 0;
    let mut quiet = 0;
    let mut peak_out = 0.0f32;
    let mut ns = Vec::with_capacity(ROUND * rounds * STEP / BLOCK);
    let start = Instant::now();
    let inference = std::thread::scope(|scope| {
        let worker = scope.spawn(|| separate(&tracks[0], &active, &done));
        for n in 0..ROUND * rounds {
            // Feed at up to 4x normal speed instead of drowning the actual
            // disk writer in a burst. Never count pacing as callback work.
            let tick_start = Instant::now();
            let (pos, travel) = motion(&states, &mut units, n, true);
            let mut tick_peak = 0.0_f32;
            for _ in 0..STEP / BLOCK {
                let busy = active.load(SeqCst);
                let since = Instant::now();
                let ((), heap) = forbid_alloc(|| render(&mut master, &mut cue));
                ns.push(since.elapsed().as_nanos() as u64);
                if busy && active.load(SeqCst) {
                    overlap += 1;
                }
                assert_eq!(heap, 0, "callback heap calls at {n}");
                tick_peak = tick_peak.max(peak(&master));
                assert!(tick_peak <= 1.001 && peak(&cue) <= 1.001);
            }
            peak_out = peak_out.max(tick_peak);
            if !(192..240).contains(&(n % ROUND)) && tick_peak < 1e-6 {
                quiet += 1;
            }
            verify_motion(&states, n, pos, travel);
            if let Some(wait) = Duration::from_millis(8).checked_sub(tick_start.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        done.store(true, SeqCst);
        let elapsed = start.elapsed();
        let result = take.finish(engine);
        library.finish();
        (result, elapsed, worker.join().unwrap())
    });
    let (result, elapsed, separation) = inference;
    separation?;
    let frames = rounds * ROUND * STEP;
    let expected = (frames as u64 * u64::from(recorder::REC_RATE)).div_ceil(u64::from(RATE));
    let (rate, channels, bits, _, bytes) = recorder::wav_info(&wav)?;
    ns.sort_unstable();
    let budget = BLOCK as u64 * 1_000_000_000 / u64::from(RATE);
    let late = ns.iter().filter(|&&v| v > budget).count();
    println!("MIX_ENDURANCE rounds={rounds} audio_s={:.3} elapsed_s={:.3} periods={} overlap={overlap} p99_us={} max_us={} over_budget={late} peak={peak_out:.5} quiet_ticks={quiet} wav_frames={} expected={expected} dropped={} clipped={}",
        frames as f64/f64::from(RATE),elapsed.as_secs_f64(),ns.len(),ns[ns.len()*99/100]/1000,ns.last().unwrap()/1000,result.frames,result.dropped,result.clipped_samples);
    ensure!(overlap > 0 && peak_out > 0.001);
    // Arbitrary recordings can include intentional silent passages.
    ensure!(private || quiet == 0);
    ensure!(result.error.is_none() && !result.auto_stopped);
    ensure!(result.dropped == 0 && result.clipped_samples == 0);
    ensure!((rate, channels, bits, bytes) == (recorder::REC_RATE, 2, 16, 4 * expected));
    ensure!(result.frames == expected && states.iter().all(|s| s.lock().playing));
    check_faults();
    temp.close()?;
    Ok(())
}
