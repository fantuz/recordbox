//! The audio callback must not touch the heap: no allocation, free or reallocation once it is
//! running (docs/ENGINEERING.md, "The audio callback"). These tests run the same render path
//! the output stream runs, after a short warm-up, with the test allocator counting every heap
//! call made on this thread (`rt_guard`).

use super::*;
use crate::rt_guard::forbid_alloc;

const RATE: u32 = 48_000;
const FRAMES: usize = 256;

fn music(seconds: f64, sr: u32) -> Arc<Decoded> {
    let frames = (seconds * sr as f64) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f64 / sr as f64;
        // A kick every half second over a chord: transients, lows and highs for every stage.
        let kick = if (t % 0.5) < 0.05 { (1.0 - (t % 0.5) / 0.05) * (2.0 * std::f64::consts::PI * 55.0 * t).sin() } else { 0.0 };
        let chord = 0.2 * ((2.0 * std::f64::consts::PI * 220.0 * t).sin() + (2.0 * std::f64::consts::PI * 277.2 * t).sin()
            + (2.0 * std::f64::consts::PI * 8_000.0 * t).sin() * 0.3);
        let v = (0.5 * kick + chord) as f32;
        // Slightly different channels (not mirror images: effects that sum to mono, such as
        // SPIRAL, would hear silence).
        let side = (0.05 * (2.0 * std::f64::consts::PI * 330.0 * t).sin()) as f32;
        samples.push(v + side);
        samples.push(0.9 * v - side);
    }
    Arc::new(Decoded { sr, samples, raw_frames: frames, damaged: 0, truncated: false })
}

/// Four decks covering the main per-deck paths: resampling from 44.1 kHz with a tempo change,
/// keylock, a running loop, the 3-band EQ with a kill, the Sound Color FX FILTER and the
/// headphones CUE send.
fn four_decks() -> Vec<Arc<Mutex<PlayState>>> {
    let base = |n: u8, sr: u32| PlayState {
        audio: Some(music(12.0, sr)),
        playing: true,
        volume: 0.8,
        gain: 1.0,
        trim: 1.0,
        ch_fader: 1.0,
        fader: 1.0,
        smooth: true,
        deck_no: n,
        tempo: 1.0,
        cfx_color: 0.5,
        ..Default::default()
    };
    let mut decks = vec![base(0, 44_100), base(1, 44_100), base(2, RATE), base(3, 44_100)];
    decks[0].tempo = 1.06;
    decks[1].tempo = 0.94;
    decks[1].master_tempo = true;
    decks[2].loop_range = Some((1.0, 1.5));
    decks[2].pos = 1.2 * RATE as f64;
    decks[3].eq_on = true;
    decks[3].eq_gain = [0.0, 1.0, 1.2];
    decks[3].strip = 1;
    decks[3].eq_pos = [0.2, 0.5, 0.7];
    decks[3].cfx_kind = 1;
    decks[3].cfx_color = 0.25;
    decks[3].cfx_param = 0.6;
    decks[3].cue_gain = 1.0;
    decks.into_iter().map(|s| Arc::new(Mutex::new(s))).collect()
}

#[test]
fn the_deck_and_mixer_render_path_never_touches_the_heap() {
    let decks = four_decks();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = [DeckRecovery::default(); 4];
    let mut gain = MasterGain::default();
    // Warm-up: first-use buffers (scratch, stretch grains) are sized here, as they are in the
    // first callbacks after a stream opens.
    for _ in 0..64 {
        render_cue(&decks, &mut out, &mut cue, 2, RATE, &mut recovery, None, &mut gain, None);
    }
    // About 5 s of playback: loop wraps, keylock grains and EQ/filter smoothing all run.
    let ((), heap) = forbid_alloc(|| {
        for _ in 0..1_000 {
            render_cue(&decks, &mut out, &mut cue, 2, RATE, &mut recovery, None, &mut gain, None);
        }
    });
    assert_eq!(heap, 0, "the audio callback's render path made {heap} heap calls");
    assert!(out.iter().all(|v| v.is_finite()));
    assert!(out.iter().any(|v| v.abs() > 1e-4), "the decks are audible");
}

#[test]
fn a_track_jump_and_pause_do_not_touch_the_heap() {
    let decks = four_decks();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = [DeckRecovery::default(); 4];
    let mut gain = MasterGain::default();
    for _ in 0..64 {
        render_cue(&decks, &mut out, &mut cue, 2, RATE, &mut recovery, None, &mut gain, None);
    }
    let ((), heap) = forbid_alloc(|| {
        for i in 0..400 {
            if i % 50 == 0 {
                // What a hot cue or beat jump does to the shared state (the UI or MIDI thread
                // writes it; the callback renders the cross-fade).
                let mut s = decks[0].lock();
                s.pos = (i as f64 / 400.0) * 8.0 * 44_100.0;
            }
            if i == 200 {
                decks[1].lock().playing = false;
            }
            render_cue(&decks, &mut out, &mut cue, 2, RATE, &mut recovery, None, &mut gain, None);
        }
    });
    assert_eq!(heap, 0, "jumps and pauses made {heap} heap calls in the render path");
}

/// Every Beat FX, prepared off the audio thread as the interface does, then switched on and
/// processed for four seconds: preparing may allocate, switching on and processing may not.
#[test]
fn every_beat_fx_processes_without_touching_the_heap() {
    let mut offenders = Vec::new();
    let mut silent = Vec::new();
    for info in crate::fx::INFO.iter() {
        for single in [false, true] {
            let mut settings = [crate::fx::UnitParams::new(), crate::fx::UnitParams::new()];
            let unit = &mut settings[0];
            unit.assign[0] = true;
            unit.single = single;
            let mut slot = crate::fx::SlotParams::new(info.kind);
            slot.on = true;
            slot.level = 0.7;
            if single {
                unit.one = slot;
            } else {
                unit.slots[0] = slot;
            }
            let params = settings[0].clone();
            let shared = Mutex::new(None);
            let mut rack = crate::fx::lock_prepared_at(&shared, settings, [false; 4], [crate::fx::PadSet::NONE; 4], false, false, RATE);
            // What `ui_fx::sync` sets each frame: the unit's parameters, Performance mode, FX on.
            // The music plays with the effect off first; it is switched on inside the checked
            // section, as a DJ does (SPIRAL sets its limit from the input level at turn-on).
            let mut off = params;
            off.slots.iter_mut().for_each(|s| s.on = false);
            off.one.on = false;
            rack.units[0].params = off;
            rack.performance = true;
            rack.enabled = true;
            assert!(rack.active(), "{} is not active", info.name);
            let source = music(6.0, RATE);
            let mut chunks = source.samples.chunks(FRAMES * 2);
            let mut buf = vec![0.0f32; FRAMES * 2];
            let mut beat = 0.0;
            // How far the processed signal moves from the dry one, so a test of an effect that
            // never engaged cannot pass.
            let mut changed = 0.0f64;
            let mut step = |rack: &mut crate::fx::Rack, buf: &mut Vec<f32>, beat: &mut f64, changed: &mut f64| {
                let chunk = chunks.next().unwrap_or(&[]);
                buf.iter_mut().zip(chunk.iter().chain(std::iter::repeat(&0.0))).for_each(|(o, v)| *o = *v);
                rack.beat[0] = Some(*beat);
                *beat += FRAMES as f64 / RATE as f64 * 2.0; // 120 BPM
                rack.process(0, buf, RATE);
                *changed += buf.iter().zip(chunk.iter().chain(std::iter::repeat(&0.0))).map(|(a, b)| (a - b).abs() as f64).sum::<f64>();
            };
            for _ in 0..32 {
                step(&mut rack, &mut buf, &mut beat, &mut changed);
            }
            changed = 0.0;
            let ((), heap) = forbid_alloc(|| {
                rack.units[0].params = params;
                for _ in 0..750 {
                    step(&mut rack, &mut buf, &mut beat, &mut changed);
                }
            });
            if changed < 1.0 {
                silent.push(format!("{} ({})", info.name, if single { "single" } else { "multi" }));
            }
            if heap > 0 {
                offenders.push(format!("{} ({}): {heap}", info.name, if single { "single" } else { "multi" }));
            }
        }
    }
    assert!(offenders.is_empty(), "Beat FX that touch the heap while processing: {}", offenders.join(", "));
    assert!(silent.is_empty(), "Beat FX that never changed the signal, so the check proved nothing: {}", silent.join(", "));
}



#[test]
fn preview_master_delay_uses_the_live_render_entry_without_heap_traffic() {
    const CHILD: &str = "RECORDBOX_TEST_INDEPENDENT_DELAY_AUDIO_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The real mixer/preview config is process-global; do not arm it in other tests.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio::realtime_tests::preview_master_delay_uses_the_live_render_entry_without_heap_traffic", "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        assert!(output.status.success(), "child failed:\n{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    use crate::live_delay::{Controls, MasterDelay, Timing};
    let setup = || -> [Arc<Mutex<PlayState>>; 1] {
        let mut samples = vec![0.0f32; RATE as usize];
        samples[2_000] = 0.5;
        samples[2_001] = -0.25;
        [Arc::new(Mutex::new(PlayState {
            audio: Some(Arc::new(Decoded { sr: RATE, raw_frames: samples.len() / 2, samples, damaged: 0, truncated: false })),
            playing: true, volume: 1.0, tempo: 1.0, gain: 1.0,
            trim: 1.0, ch_fader: 1.0, fader: 1.0, ..Default::default()
        }))]
    };
    let mut gain = MasterGain::default();
    let mut rec = [DeckRecovery::default(); 4];
    let mut preview = MasterDelay::for_stream(RATE);
    let configured = Controls { enabled: true, timing: Timing::Fixed, time_ms: 20, mix_pct: 50, feedback_pct: 0 };
    let mut dry = [0.0f32; FRAMES * 2 * 12];
    let mut wet = dry;
    let mut deferred = dry;
    fn render(deck: &[Arc<Mutex<PlayState>>], data: &mut [f32], armed: bool, delay: Option<&mut MasterDelay>, rec: &mut [DeckRecovery; 4], gain: &mut MasterGain) {
        let mut cue = [0.; FRAMES * 2];
        // Constructing a fresh deck can allocate before it renders the first callback.
        let mut d: Option<&mut MasterDelay> = delay;
        let ((), heap) = forbid_alloc(|| {
            for block in data.chunks_exact_mut(FRAMES * 2) {
                render_cue(deck, block, &mut cue, 2, RATE, rec, None, gain, d.as_deref_mut());
            }
        });
        assert_eq!(heap, 0, "integrated Delay armed={armed}: {heap} heap calls");
    }
    render(&setup(), &mut dry, false, None, &mut rec, &mut gain);
    gain = MasterGain::default();
    rec = [DeckRecovery::default(); 4];
    render(&setup(), &mut deferred, false, Some(&mut preview), &mut rec, &mut gain);
    assert_eq!(deferred.map(f32::to_bits), dry.map(f32::to_bits));
    gain = MasterGain::default();
    rec = [DeckRecovery::default(); 4];
    configured.publish(true, None); // UI-side allocation, before the marked callback.
    render(&setup(), &mut wet, true, Some(&mut preview), &mut rec, &mut gain);
    let at = dry.iter().position(|v| v.abs() > 0.1).expect("dry impulse");
    let delay = (RATE / 50) as usize * 2;
    assert!(wet[at].abs() > 0.0 && wet[at].abs() < dry[at].abs(), "wet mix attenuates dry impulse");
    assert!(wet[at + delay].abs() > 0.1 && dry[at + delay] == 0.0, "an audible repeat reached the master mix");
}
