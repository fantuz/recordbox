//! The audio callback must not touch the heap: no allocation, free or reallocation once it is
//! running (docs/ENGINEERING.md, "The audio callback"). These tests run the same render path
//! the output stream runs, after a short warm-up, with the test allocator counting every heap
//! call made on this thread (`rt_guard`).

#[path = "click_checks.rs"]
mod click_checks;
#[path = "echo_phase.rs"]
mod echo_phase;
#[path = "beat_fx_levels.rs"]
mod levels;
#[cfg(any(
    all(windows, feature = "directml"),
    all(target_os = "linux", feature = "vulkan")
))]
#[path = "mix_load.rs"]
mod mix_load;
#[path = "mix_session.rs"]
mod mix_session;

// The v0.11.2 test adapter supplies its four saved deck fades here.
fn level_stream() -> StreamDecks {
    StreamDecks::new()
}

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
        let kick = if (t % 0.5) < 0.05 {
            (1.0 - (t % 0.5) / 0.05) * (2.0 * std::f64::consts::PI * 55.0 * t).sin()
        } else {
            0.0
        };
        let chord = 0.2
            * ((2.0 * std::f64::consts::PI * 220.0 * t).sin()
                + (2.0 * std::f64::consts::PI * 277.2 * t).sin()
                + (2.0 * std::f64::consts::PI * 8_000.0 * t).sin() * 0.3);
        let v = (0.5 * kick + chord) as f32;
        // Slightly different channels (not mirror images: effects that sum to mono, such as
        // SPIRAL, would hear silence).
        let side = (0.05 * (2.0 * std::f64::consts::PI * 330.0 * t).sin()) as f32;
        samples.push(v + side);
        samples.push(0.9 * v - side);
    }
    Arc::new(Decoded {
        sr,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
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
    let mut decks = vec![
        base(0, 44_100),
        base(1, 44_100),
        base(2, RATE),
        base(3, 44_100),
    ];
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
    let mut recovery = StreamDecks::new();
    // A live stream's master section: the limiter looks ahead and delays the cue bus (#120).
    let mut gain = MasterGain::for_stream();
    // Warm-up: first-use buffers (scratch, stretch grains) are sized here, as they are in the
    // first callbacks after a stream opens.
    for _ in 0..64 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
    }
    // About 5 s of playback: loop wraps, keylock grains and EQ/filter smoothing all run.
    let ((), heap) = forbid_alloc(|| {
        for _ in 0..1_000 {
            render_cue(
                &decks,
                &mut out,
                &mut cue,
                2,
                RATE,
                &mut recovery,
                None,
                &mut gain,
                None,
            );
        }
    });
    assert_eq!(
        heap, 0,
        "the audio callback's render path made {heap} heap calls"
    );
    assert!(out.iter().all(|v| v.is_finite()));
    assert!(out.iter().any(|v| v.abs() > 1e-4), "the decks are audible");
}

#[test]
fn edit_mix_shares_the_callback_budget_and_recovers_without_allocating() {
    use std::sync::atomic::Ordering::Relaxed;

    let held = crate::edit_audio::EDIT.lock();
    let mut out = [0.125; 32];
    let mut wait = audio_wait_budget(16, RATE);
    let before = EDIT_LOCK_TIMEOUTS.load(Relaxed);
    let dropped = AUDIO_DROPPED.load(Relaxed);
    let ((), heap) = forbid_alloc(|| {
        crate::edit_audio::mix(&mut out, 2, RATE, &mut wait);
    });
    assert_eq!(heap, 0);
    assert!(
        wait.is_zero(),
        "a held EDIT lock consumes the short shared budget"
    );
    assert_eq!(out, [0.125; 32]);
    let ((), heap) = forbid_alloc(|| {
        crate::edit_audio::mix(&mut out, 2, RATE, &mut wait);
    });
    assert_eq!(heap, 0);
    assert_eq!(out, [0.125; 32], "a missed editor leaves other audio alone");
    assert_eq!(EDIT_LOCK_TIMEOUTS.load(Relaxed), before + 2);
    assert!(AUDIO_DROPPED.load(Relaxed) >= dropped + 2);

    drop(held);
    let ((), heap) = forbid_alloc(|| {
        crate::edit_audio::mix(&mut out, 2, RATE, &mut wait);
    });
    assert_eq!(heap, 0);
    assert_eq!(
        EDIT_LOCK_TIMEOUTS.load(Relaxed),
        before + 2,
        "an immediate lock still succeeds"
    );
}

#[test]
fn a_track_jump_and_pause_do_not_touch_the_heap() {
    let decks = four_decks();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut cue = vec![0.0f32; FRAMES * 2];
    let mut recovery = StreamDecks::new();
    let mut gain = MasterGain::default();
    for _ in 0..64 {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut recovery,
            None,
            &mut gain,
            None,
        );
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
            render_cue(
                &decks,
                &mut out,
                &mut cue,
                2,
                RATE,
                &mut recovery,
                None,
                &mut gain,
                None,
            );
        }
    });
    assert_eq!(
        heap, 0,
        "jumps and pauses made {heap} heap calls in the render path"
    );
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
            let mut rack = crate::fx::lock_prepared_at(
                &shared,
                settings,
                [false; 4],
                [crate::fx::PadSet::NONE; 4],
                false,
                false,
                RATE,
            );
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
            let mut step = |rack: &mut crate::fx::Rack,
                            buf: &mut Vec<f32>,
                            beat: &mut f64,
                            changed: &mut f64| {
                let chunk = chunks.next().unwrap_or(&[]);
                buf.iter_mut()
                    .zip(chunk.iter().chain(std::iter::repeat(&0.0)))
                    .for_each(|(o, v)| *o = *v);
                rack.beat[0] = Some(*beat);
                *beat += FRAMES as f64 / RATE as f64 * 2.0; // 120 BPM
                rack.process(0, buf, RATE);
                *changed += buf
                    .iter()
                    .zip(chunk.iter().chain(std::iter::repeat(&0.0)))
                    .map(|(a, b)| (a - b).abs() as f64)
                    .sum::<f64>();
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
            // A single NaN anywhere in the four-second render contaminates the
            // accumulated distance and would otherwise pass the '< 1' check.
            assert!(
                changed.is_finite(),
                "{} (single={single}) produced non-finite audio",
                info.name
            );
            if changed < 1.0 {
                silent.push(format!(
                    "{} ({})",
                    info.name,
                    if single { "single" } else { "multi" }
                ));
            }
            if heap > 0 {
                offenders.push(format!(
                    "{} ({}): {heap}",
                    info.name,
                    if single { "single" } else { "multi" }
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "Beat FX that touch the heap while processing: {}",
        offenders.join(", ")
    );
    assert!(
        silent.is_empty(),
        "Beat FX that never changed the signal, so the check proved nothing: {}",
        silent.join(", ")
    );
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
        assert!(
            output.status.success(),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    use crate::live_delay::{Controls, MasterDelay, Timing};
    let setup = || -> [Arc<Mutex<PlayState>>; 1] {
        let mut samples = vec![0.0f32; RATE as usize];
        samples[2_000] = 0.5;
        samples[2_001] = -0.25;
        [Arc::new(Mutex::new(PlayState {
            audio: Some(Arc::new(Decoded {
                sr: RATE,
                raw_frames: samples.len() / 2,
                samples,
                damaged: 0,
                truncated: false,
            })),
            playing: true,
            volume: 1.0,
            tempo: 1.0,
            gain: 1.0,
            trim: 1.0,
            ch_fader: 1.0,
            fader: 1.0,
            ..Default::default()
        }))]
    };
    let mut gain = MasterGain::default();
    let mut rec = StreamDecks::new();
    let mut preview = MasterDelay::for_stream(RATE);
    let configured = Controls {
        enabled: true,
        timing: Timing::Fixed,
        time_ms: 20,
        mix_pct: 50,
        feedback_pct: 0,
    };
    let mut dry = [0.0f32; FRAMES * 2 * 12];
    let mut wet = dry;
    let mut deferred = dry;
    fn render(
        deck: &[Arc<Mutex<PlayState>>],
        data: &mut [f32],
        armed: bool,
        delay: Option<&mut MasterDelay>,
        rec: &mut StreamDecks,
        gain: &mut MasterGain,
    ) {
        let mut cue = [0.; FRAMES * 2];
        // Constructing a fresh deck can allocate before it renders the first callback.
        let mut d: Option<&mut MasterDelay> = delay;
        let ((), heap) = forbid_alloc(|| {
            for block in data.chunks_exact_mut(FRAMES * 2) {
                render_cue(
                    deck,
                    block,
                    &mut cue,
                    2,
                    RATE,
                    rec,
                    None,
                    gain,
                    d.as_deref_mut(),
                );
            }
        });
        assert_eq!(heap, 0, "integrated Delay armed={armed}: {heap} heap calls");
    }
    render(&setup(), &mut dry, false, None, &mut rec, &mut gain);
    gain = MasterGain::default();
    rec = StreamDecks::new();
    render(
        &setup(),
        &mut deferred,
        false,
        Some(&mut preview),
        &mut rec,
        &mut gain,
    );
    assert_eq!(deferred.map(f32::to_bits), dry.map(f32::to_bits));
    gain = MasterGain::default();
    rec = StreamDecks::new();
    configured.publish(true, None); // UI-side allocation, before the marked callback.
    render(
        &setup(),
        &mut wet,
        true,
        Some(&mut preview),
        &mut rec,
        &mut gain,
    );
    let at = dry.iter().position(|v| v.abs() > 0.1).expect("dry impulse");
    let delay = (RATE / 50) as usize * 2;
    assert_eq!(
        wet[at..at + 2],
        dry[at..at + 2],
        "an additive Master Delay keeps the original stereo impulse at unity"
    );
    assert!(
        wet[at + delay].abs() > 0.1 && dry[at + delay] == 0.0,
        "an audible repeat reached the master mix"
    );
}

#[test]
fn beat_fx_routes_by_mixer_deck_slot_even_with_stale_hidden_state() {
    const CHILD: &str = "RECORDBOX_TEST_BEAT_FX_MIXER_ROUTE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The production mixer takes process-global rack and health state.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio::realtime_tests::beat_fx_routes_by_mixer_deck_slot_even_with_stale_hidden_state", "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }

    use crate::fx::{lock_prepared_at, Kind, PadSet, SlotParams, UnitParams, MASTER, RACK};
    let source = music(2.0, RATE);
    let capture = |deck: usize, assigned: Option<usize>, stale: bool| {
        let player = Player::with_device(None, false);
        let decks = &player.decks;
        for (i, state) in decks.iter().enumerate() {
            let mut s = state.lock();
            // Model a two-deck session before hidden channels are published. Deliberately
            // duplicate the audible deck's metadata, regardless of the real mixer slot.
            s.deck_no = if stale && i >= 2 { deck } else { i } as u8;
            s.volume = 1.0;
            if i == deck {
                s.audio = Some(source.clone());
                s.playing = true;
                s.tempo = 1.0;
                s.gain = 1.0;
                s.trim = 1.0;
                s.ch_fader = 1.0;
                s.fader = 1.0;
            }
        }
        *RACK.lock() = None;
        if let Some(bus) = assigned {
            let mut settings = [UnitParams::new(), UnitParams::new()];
            let unit = &mut settings[0];
            unit.assign[bus] = true;
            unit.single = true;
            unit.one = SlotParams {
                on: true,
                level: 0.75,
                time_ms: Some(94.0),
                ..SlotParams::new(Kind::Echo)
            };
            let params = unit.clone();
            let mut rack = lock_prepared_at(
                &RACK,
                settings,
                [false; 4],
                [PadSet::NONE; 4],
                false,
                false,
                RATE,
            );
            rack.units[0].params = params;
            rack.performance = true;
            rack.enabled = true;
            assert!(rack.active());
        }
        let mut rec = StreamDecks::new();
        let mut gain = MasterGain::default();
        let mut out = vec![0.0; FRAMES * 2 * 192];
        for block in out.chunks_exact_mut(FRAMES * 2) {
            render_cue(
                decks,
                block,
                &mut [],
                2,
                RATE,
                &mut rec,
                None,
                &mut gain,
                None,
            );
        }
        assert!(out.iter().all(|v| v.is_finite()));
        out
    };

    for deck in [0, 1] {
        let dry = capture(deck, None, true);
        assert!(dry.iter().any(|v| v.abs() > 0.05));
        for bus in [deck, MASTER] {
            let reference = capture(deck, Some(bus), false);
            let stale = capture(deck, Some(bus), true);
            let wet_deviation = dry
                .iter()
                .zip(&reference)
                .map(|(a, b)| (a - b).abs())
                .sum::<f32>();
            assert!(wet_deviation > 1.0, "deck {deck} bus {bus} was not audible");
            let bleed = reference
                .iter()
                .zip(&stale)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert_eq!(
                bleed, 0.0,
                "deck {deck} bus {bus} changed when hidden state carried stale deck numbers"
            );
        }
    }
    let player = Player::with_device(None, false);
    for (index, state) in player.decks.iter().enumerate() {
        assert_eq!(usize::from(state.lock().deck_no), index);
    }
}

#[test]
fn groove_audio_uses_fixed_slots_and_respects_exhausted_callback_budget() {
    const CHILD: &str = "RECORDBOX_TEST_GROOVE_MIXER_ROUTE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio::realtime_tests::groove_audio_uses_fixed_slots_and_respects_exhausted_callback_budget", "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }

    use crate::groove::{Engine, GcClip, ACTIVE, ENGINES, WANTS};
    use std::sync::atomic::Ordering::Relaxed;
    let source = music(2.0, RATE);
    let capture = |stale: bool| {
        let player = Player::with_device(None, false);
        for (index, state) in player.decks.iter().enumerate() {
            let mut s = state.lock();
            // Hidden deck C also has a loaded track, but stands still. It may not
            // advance the first deck's launched Groove slot.
            s.deck_no = if stale && index == 2 { 0 } else { index as u8 };
            if index == 0 || index == 2 {
                s.audio = Some(source.clone());
                s.volume = 1.0;
            }
        }
        let mut engine = Engine::new(0);
        engine.set_clip(
            0,
            0,
            Some(GcClip {
                audio: source.clone(),
                bpm: 0.0,
                gain: 1.0,
                first_beat: 0.0,
            }),
        );
        assert!(engine.launch(0, 0));
        *ENGINES[0].lock() = Some(Box::new(engine));
        ACTIVE[0].store(true, Relaxed);
        let mut rec = StreamDecks::new();
        let mut gain = MasterGain::default();
        let activity = DeckActivity::default();
        let mut out = vec![0.0; FRAMES * 2 * 8];
        for block in out.chunks_exact_mut(FRAMES * 2) {
            render_cue(
                &player.decks,
                block,
                &mut [],
                2,
                RATE,
                &mut rec,
                Some(&activity),
                &mut gain,
                None,
            );
        }
        assert!(
            activity.running[0].load(Relaxed),
            "Groove keeps its standing deck active"
        );
        assert!(
            !activity.running[2].load(Relaxed),
            "the hidden deck must stay idle"
        );
        assert!(out.iter().any(|s| s.abs() > 0.03));
        out
    };
    assert_eq!(capture(false), capture(true));

    // Budget may already be exhausted by the rack/other deck locks. The Groove
    // engine still gets one try-lock, but may not block audio behind its UI owner.
    let guard = ENGINES[0].lock();
    let mut wait = std::time::Duration::ZERO;
    let before = GROOVE_LOCK_TIMEOUTS.load(Relaxed);
    let player = Player::with_device(None, false);
    let state = player.decks[0].lock();
    let mut target = [1.0; 5];
    let (had_block, traffic) = forbid_alloc(|| {
        crate::groove::deck_block(
            0,
            &state,
            &source,
            1.0,
            &mut target,
            FRAMES,
            RATE,
            &mut wait,
        )
        .is_some()
    });
    assert_eq!(
        (had_block, traffic, target, wait),
        (false, 0, [1.0; 5], std::time::Duration::ZERO)
    );
    assert_eq!(GROOVE_LOCK_TIMEOUTS.load(Relaxed), before + 1);
    drop(guard);
    *ENGINES[0].lock() = None;
    ACTIVE[0].store(false, Relaxed);
    WANTS[0].store(false, Relaxed);
}
