//! Crash containment and output safety, rendered offline through the real callback mix.
//!
//! - A panic in one source (a deck, the sampler) silences only that source; the other decks
//!   keep playing, the effects stay on, and a source that panics on every buffer is taken out
//!   of the mix after a bounded number of tries (#128).
//! - No mode sends an over to the device: the master and headphone buses are limited before
//!   the final knee, so overs are turned down instead of squared off (#120).
//!
//! These tests use process-wide statics (the injection mask, SOURCE_FAULTS, the shared rack), so
//! they share one lock and must not run alongside each other.

use super::*;
use std::sync::atomic::Ordering::SeqCst;

const RATE: u32 = 48_000;
const FRAMES: usize = 256;

static SERIAL: Mutex<()> = Mutex::new(());

/// A steady stereo sine at `amp` and `hz`, long enough for every test here.
fn sine(hz: f64, amp: f32) -> Arc<Decoded> {
    let frames = RATE as usize * 4;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = amp * (std::f64::consts::TAU * hz * i as f64 / RATE as f64).sin() as f32;
        samples.push(v);
        samples.push(v);
    }
    Arc::new(Decoded {
        sr: RATE,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    })
}

fn deck(n: u8, audio: Arc<Decoded>, cue_gain: f32) -> Arc<Mutex<PlayState>> {
    Arc::new(Mutex::new(PlayState {
        audio: Some(audio),
        playing: true,
        volume: 1.0,
        gain: 1.0,
        trim: 1.0,
        ch_fader: 1.0,
        fader: 1.0,
        smooth: true,
        deck_no: n,
        tempo: 1.0,
        cfx_color: 0.5,
        cue_gain,
        // A channel strip, so the pre-fader CUE send exists.
        strip: 1,
        ..Default::default()
    }))
}

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        TEST_PANIC_SOURCES.store(0, SeqCst);
        SOURCE_FAULTS.store(0, SeqCst);
        TEST_MPL_MASK.store(0, SeqCst);
        MPL_CANCELLED_AFTER_FAULT.store(false, SeqCst);
    }
}

fn largest_step(samples: &[f32]) -> f32 {
    samples
        .chunks_exact(2)
        .map(|f| f[0])
        .collect::<Vec<_>>()
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_panicking_deck_is_contained_and_the_other_decks_keep_playing() {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![
        deck(0, sine(440.0, 0.25), 0.0),
        deck(1, sine(660.0, 0.25), 0.0),
    ];
    let reference = vec![deck(0, sine(440.0, 0.25), 0.0)];
    let mut streams = StreamDecks::new();
    let mut alone = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut gain_alone = MasterGain::default();
    let (mut out, mut want) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
    for _ in 0..8 {
        render_cue(
            &decks,
            &mut out,
            &mut [],
            2,
            RATE,
            &mut streams,
            None,
            &mut gain,
            None,
        );
        render_cue(
            &reference,
            &mut want,
            &mut [],
            2,
            RATE,
            &mut alone,
            None,
            &mut gain_alone,
            None,
        );
    }
    let panics = SOURCE_PANICS.load(SeqCst);
    let bypassed = FX_BYPASSED.load(SeqCst);
    TEST_PANIC_SOURCES.store(1 << 1, SeqCst);
    // Deck 2 panics on every buffer. The callback must not unwind, and deck 1 must sound
    // exactly as it does alone: nothing deck 2 wrote before panicking reaches the mix.
    for buffer in 0..SOURCE_PANIC_LIMIT as usize + 4 {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                &mut out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(
            rendered.is_ok(),
            "buffer {buffer}: a deck panic escaped the mix"
        );
        render_cue(
            &reference,
            &mut want,
            &mut [],
            2,
            RATE,
            &mut alone,
            None,
            &mut gain_alone,
            None,
        );
        let error = out
            .iter()
            .zip(&want)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            error < 1e-6,
            "buffer {buffer}: deck 1 changed by {error} while deck 2 panicked"
        );
        assert!(
            out.iter().any(|v| v.abs() > 0.1),
            "buffer {buffer}: deck 1 went silent"
        );
    }
    // Counted, and the effects were not bypassed for a fault outside them.
    assert_eq!(
        SOURCE_PANICS.load(SeqCst) - panics,
        SOURCE_PANIC_LIMIT as u64
    );
    assert_eq!(FX_BYPASSED.load(SeqCst), bypassed);
    // After the limit the deck is out of the mix: no more attempts, no more panics.
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 1 << 1);
    // Once the interface clears the fault (and the cause is gone), deck 2 comes back with a
    // fade instead of a step.
    TEST_PANIC_SOURCES.store(0, SeqCst);
    SOURCE_FAULTS.store(0, SeqCst);
    let mut back = vec![0.0f32; FRAMES * 2];
    render_cue(
        &decks,
        &mut back,
        &mut [],
        2,
        RATE,
        &mut streams,
        None,
        &mut gain,
        None,
    );
    render_cue(
        &reference,
        &mut want,
        &mut [],
        2,
        RATE,
        &mut alone,
        None,
        &mut gain_alone,
        None,
    );
    let deck2: Vec<f32> = back.iter().zip(&want).map(|(a, b)| a - b).collect();
    assert!(
        deck2.iter().any(|v| v.abs() > 0.1),
        "deck 2 did not come back"
    );
    assert!(
        deck2[0].abs() < 0.01 && deck2[1].abs() < 0.01,
        "deck 2 re-entered with a step: {:?}",
        &deck2[..2]
    );
}

#[test]
fn a_panicking_deck_with_beat_fx_on_keeps_the_rack_and_the_other_deck() {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    // The shared rack must not outlive this test, even if it fails.
    struct DropRack;
    impl Drop for DropRack {
        fn drop(&mut self) {
            crate::fx::RACK.lock().take();
        }
    }
    let _rack = DropRack;
    // An active rack with an additive echo on deck 1, as the interface prepares it.
    {
        let mut p = crate::fx::UnitParams::new();
        p.assign[0] = true;
        p.assign[1] = true;
        p.slots[0].on = true;
        p.slots[0].kind = crate::fx::Kind::Echo;
        p.slots[0].level = 0.5;
        p.slots[0].time_ms = Some(30.0);
        p.live_depth = Some(crate::fx::LiveDepthLimit::Full);
        let mut rack = crate::fx::lock_prepared_at(
            &crate::fx::RACK,
            [p, crate::fx::UnitParams::new()],
            [false; 4],
            [crate::fx::PadSet::NONE; 4],
            false,
            false,
            RATE,
        );
        rack.enabled = true;
        rack.performance = true;
        rack.units[0].params = p;
    }
    let decks = vec![
        deck(0, sine(440.0, 0.25), 0.0),
        deck(1, sine(660.0, 0.25), 0.0),
    ];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut out = vec![0.0f32; FRAMES * 2];
    for _ in 0..32 {
        render_cue(
            &decks,
            &mut out,
            &mut [],
            2,
            RATE,
            &mut streams,
            None,
            &mut gain,
            None,
        );
    }
    let bypassed = FX_BYPASSED.load(SeqCst);
    TEST_PANIC_SOURCES.store(1 << 1, SeqCst);
    for buffer in 0..4 {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                &mut out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(
            rendered.is_ok(),
            "buffer {buffer}: a deck panic escaped the mix"
        );
        assert!(
            out.iter().any(|v| v.abs() > 0.1),
            "buffer {buffer}: deck 1 went silent"
        );
        assert!(out.iter().all(|v| v.is_finite()));
    }
    assert_eq!(
        FX_BYPASSED.load(SeqCst),
        bypassed,
        "a deck fault bypassed the effects"
    );
    assert_eq!(
        crate::fx_health::RACK_HEALTH.quarantined() & 0b11,
        0,
        "a deck fault quarantined an FX bus"
    );
    // The deck's scratch buffer survived the panic: the next clean buffer renders normally.
    TEST_PANIC_SOURCES.store(0, SeqCst);
    render_cue(
        &decks,
        &mut out,
        &mut [],
        2,
        RATE,
        &mut streams,
        None,
        &mut gain,
        None,
    );
    assert!(out.iter().all(|v| v.is_finite()));
}

#[test]
fn a_panicking_sampler_leaves_the_decks_playing() {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![deck(0, sine(440.0, 0.25), 0.0)];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut out = vec![0.0f32; FRAMES * 2];
    for _ in 0..4 {
        render_cue(
            &decks,
            &mut out,
            &mut [],
            2,
            RATE,
            &mut streams,
            None,
            &mut gain,
            None,
        );
    }
    TEST_PANIC_SOURCES.store(1 << SOURCE_SAMPLER, SeqCst);
    for buffer in 0..SOURCE_PANIC_LIMIT as usize {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                &mut out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(
            rendered.is_ok(),
            "buffer {buffer}: a sampler panic escaped the mix"
        );
        assert!(
            out.iter().any(|v| v.abs() > 0.1),
            "buffer {buffer}: the decks went silent"
        );
    }
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 1 << SOURCE_SAMPLER);
}

/// The stages after the sources (EDIT and the recorder's tap) are contained like a source: a
/// panic there keeps the decks on the master and leaves the effects on, and a stage that panics
/// on every buffer is taken out of the mix after the same bounded number of tries (#128).
fn late_stage_panic_keeps_the_master(source: u8) {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![deck(0, sine(440.0, 0.25), 0.0)];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut render = |out: &mut Vec<f32>, streams: &mut StreamDecks, gain: &mut MasterGain| {
        render_cue(&decks, out, &mut [], 2, RATE, streams, None, gain, None);
    };
    for _ in 0..4 {
        render(&mut out, &mut streams, &mut gain);
    }
    let bypassed = FX_BYPASSED.load(SeqCst);
    TEST_PANIC_SOURCES.store(1 << source, SeqCst);
    for buffer in 0..SOURCE_PANIC_LIMIT as usize {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render(&mut out, &mut streams, &mut gain);
        }));
        assert!(
            rendered.is_ok(),
            "source {source}, buffer {buffer}: a panic escaped the mix"
        );
        assert!(
            out.iter().any(|v| v.abs() > 0.1),
            "source {source}, buffer {buffer}: the master went silent"
        );
        assert!(out.iter().all(|v| v.is_finite()));
    }
    assert_eq!(
        SOURCE_FAULTS.load(SeqCst),
        1 << source,
        "source {source} was not taken out"
    );
    assert_eq!(
        FX_BYPASSED.load(SeqCst),
        bypassed,
        "a late-stage fault bypassed the effects"
    );
    // Taken out: the stage is skipped, so the injected panic no longer runs and the decks play on.
    assert!(SOURCE_PANICS.load(SeqCst) > 0);
    let before = SOURCE_PANICS.load(SeqCst);
    render(&mut out, &mut streams, &mut gain);
    assert_eq!(
        SOURCE_PANICS.load(SeqCst),
        before,
        "a taken-out stage still ran"
    );
    assert!(out.iter().any(|v| v.abs() > 0.1));
}

#[test]
fn a_panicking_edit_audition_leaves_the_decks_on_the_master() {
    late_stage_panic_keeps_the_master(SOURCE_EDIT);
}

#[test]
fn a_panicking_recorder_tap_leaves_the_master_playing() {
    late_stage_panic_keeps_the_master(SOURCE_REC);
}

/// Crest factor (peak / RMS) of the left channel: about 1.41 for a sine, 1.0 for a square.
fn crest(samples: &[f32]) -> f32 {
    let left: Vec<f32> = samples.chunks_exact(2).map(|f| f[0]).collect();
    let peak = left.iter().fold(0.0f32, |a, v| a.max(v.abs()));
    let rms = (left.iter().map(|v| v * v).sum::<f32>() / left.len() as f32).sqrt();
    peak / rms
}

/// Two full-scale decks at the crossfader centre, cued as well: master and headphones both
/// carry a sine at twice full scale. Returns (master, headphones) after the device stage,
/// and each bus's peak before it. Export and Performance share this output stage: the mode
/// used to switch the master limiter off in Export (LIMITER_ON), which no longer exists.
fn two_loud_decks() -> (Vec<f32>, Vec<f32>, f32, f32) {
    take_master_peak();
    let decks = vec![
        deck(0, sine(100.0, 1.0), 1.0),
        deck(1, sine(100.0, 1.0), 1.0),
    ];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let seconds = 1;
    let (mut master, mut phones) = (Vec::new(), Vec::new());
    let (mut out, mut cue) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
    let (mut bus_peak, mut phones_peak) = (0.0f32, 0.0f32);
    HP_MASTER_GAIN.store(0.0f32.to_bits(), SeqCst);
    for _ in 0..(RATE as usize * seconds / FRAMES) {
        render_cue(
            &decks,
            &mut out,
            &mut cue,
            2,
            RATE,
            &mut streams,
            None,
            &mut gain,
            None,
        );
        bus_peak = out.iter().fold(bus_peak, |a, v| a.max(v.abs()));
        phones_peak = cue.iter().fold(phones_peak, |a, v| a.max(v.abs()));
        // The device stage, as finish_float_output applies it to a native float stream.
        finish_float_output(&mut out);
        finish_float_output(&mut cue);
        master.extend_from_slice(&out);
        phones.extend_from_slice(&cue);
    }
    // The test is only meaningful if the mix really is twice full scale before limiting.
    let unlimited = take_master_peak()[0];
    assert!(
        unlimited > 1.8,
        "the two decks peaked at only {unlimited} before the master limiter"
    );
    (master, phones, bus_peak, phones_peak)
}

#[test]
fn no_mode_squares_off_an_over_on_the_master_or_headphones() {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let (master, phones, bus_peak, phones_peak) = two_loud_decks();
    // Ignore the first 50 ms, while a limiter's envelope settles.
    let settled = RATE as usize / 20 * 2;
    for (name, bus, peak) in [
        ("master", &master, bus_peak),
        ("headphones", &phones, phones_peak),
    ] {
        assert!(
            bus.iter().all(|v| v.is_finite() && v.abs() <= 1.0),
            "{name}: over at the device"
        );
        // Before the final knee: the limiter alone keeps the bus at or below full scale.
        assert!(
            peak <= 1.0 + 1e-6,
            "{name}: the bus reached {peak} before the device knee"
        );
        // A limited sine stays a sine; a knee alone squares it off (crest factor -> 1).
        let shape = crest(&bus[settled..]);
        println!("{name}: peak before the knee {peak:.3}, crest factor after the device stage {shape:.3}");
        assert!(
            shape > 1.35,
            "{name}: crest factor {shape:.3}, the over was clipped instead of limited"
        );
    }
}

#[test]
fn output_limiting_leaves_signals_below_full_scale_untouched() {
    let _serial = SERIAL.lock();
    let _reset = Reset;
    {
        let decks = vec![
            deck(0, sine(440.0, 0.4), 1.0),
            deck(1, sine(440.0, 0.4), 1.0),
        ];
        let reference = vec![deck(0, sine(440.0, 0.8), 1.0)];
        let (mut a, mut b) = (StreamDecks::new(), StreamDecks::new());
        let (mut ga, mut gb) = (MasterGain::default(), MasterGain::default());
        let (mut out, mut cue) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
        let (mut want, mut want_cue) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
        for _ in 0..64 {
            render_cue(
                &decks, &mut out, &mut cue, 2, RATE, &mut a, None, &mut ga, None,
            );
            render_cue(
                &reference,
                &mut want,
                &mut want_cue,
                2,
                RATE,
                &mut b,
                None,
                &mut gb,
                None,
            );
            let error = out
                .iter()
                .zip(&want)
                .chain(cue.iter().zip(&want_cue))
                .map(|(x, y)| (x - y).abs())
                .fold(0.0, f32::max);
            assert!(error < 1e-5, "a -2 dBFS mix changed by {error}");
            assert!(largest_step(&out) < 0.1);
        }
    }
}

#[test]
fn a_source_with_a_persistent_fault_stays_out_until_it_is_fresh() {
    // Review of #258: the interface cleared the fault bit on its next frame whether or not
    // stopping the source removed the cause, so a fault that persists looped: 8 panics (each
    // with heap traffic on the audio thread), a toast, a clear, again and again.
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![
        deck(0, sine(440.0, 0.25), 0.0),
        deck(1, sine(660.0, 0.25), 0.0),
    ];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut out = vec![0.0f32; FRAMES * 2];
    let mut policy = SourceFaultPolicy::default();
    let (mut stops, mut fresh) = (0u32, false);
    let panics = SOURCE_PANICS.load(SeqCst);
    // The cause outlives the take-out: deck 2 panics whenever it is rendered.
    TEST_PANIC_SOURCES.store(1 << 1, SeqCst);
    // One render and one interface frame per step, the DJ doing nothing for 200 steps.
    let mut frame = |policy: &mut SourceFaultPolicy, fresh: bool, stops: &mut u32| {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                &mut out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(rendered.is_ok());
        let step = policy.step(SOURCE_FAULTS.load(SeqCst), |source| fresh && source == 1);
        *stops += step.stop.count_ones();
        SOURCE_FAULTS.fetch_and(!step.clear, SeqCst);
    };
    for _ in 0..200 {
        frame(&mut policy, fresh, &mut stops);
    }
    assert_eq!(
        SOURCE_PANICS.load(SeqCst) - panics,
        SOURCE_PANIC_LIMIT as u64,
        "the take-out did not hold"
    );
    assert_eq!(stops, 1, "the DJ was told {stops} times");
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 1 << 1);
    // The DJ restarts or reloads the deck: one more bounded try, then out again.
    fresh = true;
    frame(&mut policy, fresh, &mut stops);
    fresh = false;
    for _ in 0..200 {
        frame(&mut policy, fresh, &mut stops);
    }
    assert_eq!(
        SOURCE_PANICS.load(SeqCst) - panics,
        2 * SOURCE_PANIC_LIMIT as u64
    );
    assert_eq!(stops, 2);
    // Once the cause is gone, a fresh start brings the deck back for good.
    TEST_PANIC_SOURCES.store(0, SeqCst);
    fresh = true;
    frame(&mut policy, fresh, &mut stops);
    fresh = false;
    for _ in 0..20 {
        frame(&mut policy, fresh, &mut stops);
    }
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 0);
    assert_eq!(
        SOURCE_PANICS.load(SeqCst) - panics,
        2 * SOURCE_PANIC_LIMIT as u64
    );
}

#[test]
fn an_mpl_panic_keeps_the_silent_gate_closed_until_the_link_is_cancelled() {
    // Review of #258: after a MIX POINT LINK panic (and after its take-out) the callback used
    // an empty SILENT mask, which opened the incoming deck's gate on Master and REC.
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![
        deck(0, sine(440.0, 0.25), 0.0),
        deck(1, sine(660.0, 0.25), 0.0),
    ];
    let reference = vec![deck(0, sine(440.0, 0.25), 0.0)];
    let (mut streams, mut alone) = (StreamDecks::new(), StreamDecks::new());
    let (mut gain, mut gain_alone) = (MasterGain::default(), MasterGain::default());
    let (mut out, mut want) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
    let mut render = |out: &mut Vec<f32>, want: &mut Vec<f32>| {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(rendered.is_ok());
        render_cue(
            &reference,
            want,
            &mut [],
            2,
            RATE,
            &mut alone,
            None,
            &mut gain_alone,
            None,
        );
        out.iter()
            .zip(want.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    // Deck 2 is linked and SILENT: only deck 1 is heard.
    TEST_MPL_MASK.store(0x100 | 0b10, SeqCst);
    for _ in 0..16 {
        render(&mut out, &mut want);
    }
    assert!(
        render(&mut out, &mut want) < 1e-6,
        "deck 2 is not silent while linked"
    );
    // MIX POINT LINK panics on every buffer, through and after its take-out.
    TEST_PANIC_SOURCES.store(1 << SOURCE_MPL, SeqCst);
    for buffer in 0..SOURCE_PANIC_LIMIT as usize + 8 {
        let leak = render(&mut out, &mut want);
        assert!(
            leak < 1e-6,
            "buffer {buffer}: the SILENT deck leaked {leak} onto Master"
        );
    }
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 1 << SOURCE_MPL);
    // The interface cancels the link: the deck behaves as after any cancelled link.
    MPL_CANCELLED_AFTER_FAULT.store(true, SeqCst);
    for _ in 0..8 {
        render(&mut out, &mut want);
    }
    assert!(
        render(&mut out, &mut want) > 0.1,
        "the cancelled link kept deck 2 muted"
    );
}

#[test]
fn a_caught_panic_allocates_only_while_unwinding_and_only_until_the_take_out() {
    // The one exception to the callback's no-heap rule: unwinding a caught panic boxes its
    // payload. It is bounded by SOURCE_PANIC_LIMIT per source, after which the source is out
    // of the mix and the normal path allocates nothing again.
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![
        deck(0, sine(440.0, 0.25), 0.0),
        deck(1, sine(660.0, 0.25), 0.0),
    ];
    let mut streams = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut out = vec![0.0f32; FRAMES * 2];
    for _ in 0..8 {
        render_cue(
            &decks,
            &mut out,
            &mut [],
            2,
            RATE,
            &mut streams,
            None,
            &mut gain,
            None,
        );
    }
    // The app's hook does no work on the audio thread; the test harness's hook would print.
    let harness_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    TEST_PANIC_SOURCES.store(1 << 1, SeqCst);
    let mut per_buffer = Vec::new();
    for _ in 0..SOURCE_PANIC_LIMIT as usize + 8 {
        let ((), heap) = crate::rt_guard::forbid_alloc(|| {
            render_cue(
                &decks,
                &mut out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        });
        per_buffer.push(heap);
    }
    std::panic::set_hook(harness_hook);
    println!("heap calls per buffer while deck 2 panics: {per_buffer:?}");
    let (panicking, after) = per_buffer.split_at(SOURCE_PANIC_LIMIT as usize);
    assert!(
        panicking.iter().all(|&n| n > 0 && n <= UNWIND_HEAP_CALLS),
        "{panicking:?}"
    );
    assert!(
        after.iter().all(|&n| n == 0),
        "the taken-out source still costs heap calls: {after:?}"
    );
}

#[test]
fn a_new_link_after_a_cancelled_fault_never_inherits_the_old_silent_mask() {
    // Second review of #258: after the cancel the held mask was returned as 0 but kept. When
    // the DJ started a new link and Mix Point Link kept panicking, the old mask came back: the
    // deck from the cancelled link dropped out of Master and REC again.
    let _serial = SERIAL.lock();
    let _reset = Reset;
    let decks = vec![
        deck(0, sine(440.0, 0.2), 0.0),
        deck(1, sine(660.0, 0.2), 0.0),
        deck(2, sine(880.0, 0.2), 0.0),
    ];
    let all = vec![
        deck(0, sine(440.0, 0.2), 0.0),
        deck(1, sine(660.0, 0.2), 0.0),
        deck(2, sine(880.0, 0.2), 0.0),
    ];
    let (mut streams, mut reference) = (StreamDecks::new(), StreamDecks::new());
    let (mut gain, mut gain_all) = (MasterGain::default(), MasterGain::default());
    let (mut out, mut want) = (vec![0.0f32; FRAMES * 2], vec![0.0f32; FRAMES * 2]);
    // Every buffer: the mix under test and, in lockstep, all three decks audible. The
    // reference runs without a link and without the injected panics (both are global), so
    // it never holds a SILENT mask of its own.
    let mut render = |out: &mut Vec<f32>, want: &mut Vec<f32>| {
        let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_cue(
                &decks,
                out,
                &mut [],
                2,
                RATE,
                &mut streams,
                None,
                &mut gain,
                None,
            );
        }));
        assert!(rendered.is_ok());
        let mask = TEST_MPL_MASK.swap(0x100, SeqCst);
        let panics = TEST_PANIC_SOURCES.swap(0, SeqCst);
        render_cue(
            &all,
            want,
            &mut [],
            2,
            RATE,
            &mut reference,
            None,
            &mut gain_all,
            None,
        );
        TEST_MPL_MASK.store(mask, SeqCst);
        TEST_PANIC_SOURCES.store(panics, SeqCst);
        out.iter()
            .zip(want.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    };
    // Link 1: deck 2 is SILENT. Then Mix Point Link faults and is taken out.
    TEST_MPL_MASK.store(0x100 | 0b010, SeqCst);
    for _ in 0..8 {
        render(&mut out, &mut want);
    }
    TEST_PANIC_SOURCES.store(1 << SOURCE_MPL, SeqCst);
    for _ in 0..SOURCE_PANIC_LIMIT as usize + 2 {
        render(&mut out, &mut want);
    }
    assert_eq!(SOURCE_FAULTS.load(SeqCst), 1 << SOURCE_MPL);
    // The interface cancels link 1: deck 2 plays on Master again.
    MPL_CANCELLED_AFTER_FAULT.store(true, SeqCst);
    for _ in 0..8 {
        render(&mut out, &mut want);
    }
    // The DJ starts link 2 (deck 3 SILENT); the interface brings Mix Point Link back in the
    // order the app uses: the fault bit first, then the cancelled flag. The bug persists, so
    // link 2 never gets a good buffer.
    TEST_MPL_MASK.store(0x100 | 0b100, SeqCst);
    SOURCE_FAULTS.fetch_and(!(1 << SOURCE_MPL), SeqCst);
    MPL_CANCELLED_AFTER_FAULT.store(false, SeqCst);
    for buffer in 0..SOURCE_PANIC_LIMIT as usize + 8 {
        let difference = render(&mut out, &mut want);
        // Deck 2 must keep playing: nothing may bring back link 1's SILENT mask.
        assert!(
            difference < 1e-6,
            "buffer {buffer}: link 1's mask returned (off by {difference})"
        );
    }
}

#[test]
fn square_decks_limit_both_outputs_and_record_the_selected_master_stage() {
    // The recorder and headphone mixer are process-wide.
    const CHILD: &str = "RECORDBOX_SQUARE_OUTPUT_TEST";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "square_decks_limit_both_outputs_and_record_the_selected_master_stage",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "output fixture failed\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let mut audio = sine(100.0, 1.0);
    for v in &mut Arc::get_mut(&mut audio).unwrap().samples {
        *v = v.signum();
    }
    HP_MASTER_GAIN.store(0.0f32.to_bits(), SeqCst);
    for strip in [0, 1] {
        let decks = vec![deck(0, audio.clone(), 1.0), deck(1, audio.clone(), 1.0)];
        let mut streams = StreamDecks::new();
        let mut gain = MasterGain::default();
        let (mut out, mut cue) = ([0.0f32; FRAMES * 2], [0.0f32; FRAMES * 2]);
        for (post, volume) in [
            (false, 1.0),
            (false, 0.0),
            (true, 0.25),
            (true, 0.0),
            (true, 1.0),
        ] {
            crate::recorder::arm_test_source(post);
            take_master_peak();
            for deck in &decks {
                let mut deck = deck.lock();
                deck.strip = strip;
                deck.volume = volume;
                deck.muted = volume == 0.0;
            }
            let mut saved = [0.0f32; FRAMES * 2];
            for _ in 0..12 {
                render_cue(
                    &decks,
                    &mut out,
                    &mut cue,
                    2,
                    RATE,
                    &mut streams,
                    None,
                    &mut gain,
                    None,
                );
                assert_eq!(crate::recorder::engine().ring.pop(&mut saved), saved.len());
                for bus in [&out, &cue] {
                    let mut float = [0.0f32; FRAMES * 2];
                    let mut signed = [0i16; FRAMES * 2];
                    convert_output(&mut float, bus);
                    convert_output(&mut signed, bus);
                    for ((&v, &f), &s) in bus.iter().zip(&float).zip(&signed) {
                        assert!(v.is_finite() && v.abs() <= 1.000_001 && f.abs() <= 1.0);
                        assert!((f - f32::from(s) / 32768.0).abs() < 0.000_05);
                    }
                }
            }
            let peak = |v: &[f32]| v.iter().fold(0.0f32, |a, b| a.max(b.abs()));
            if strip == 0 {
                assert_eq!(peak(&cue), 0.0, "Export has no channel CUE send");
            } else {
                assert!(peak(&cue) > 0.5);
            }
            if volume == 1.0 {
                assert!(take_master_peak()[0] > 1.8);
            }
            if post {
                assert!(saved.iter().zip(&out).all(|(s, o)| (s - o).abs() < 1e-5));
                if volume == 0.25 {
                    assert!(peak(&saved) > 0.1 && peak(&saved) < 0.7);
                }
            } else if volume == 0.0 {
                assert_eq!(peak(&out), 0.0);
                assert!(
                    peak(&saved) > 0.5,
                    "REC OUT must remain independent of master mute"
                );
            }
        }
    }
}

#[test]
fn active_censor_matches_the_meter_cue_direct_and_independent_stem_paths() {
    use crate::pad_audio::CensorSpan;
    const SR: u32 = 44_100;
    const N: usize = 8192;
    for (direct, split) in [(false, false), (true, false), (false, true)] {
        // REV ROLL recalls silence while a loud isolated vocal enters.
        let mut samples = vec![0.0; 2 * N];
        let mut data = vec![0.0; 8 * N];
        for i in 2048..N {
            samples[i * 2] = 0.4;
            data[6 * N + i] = 0.4;
        }
        let mut state = PlayState {
            audio: Some(Arc::new(Decoded {
                sr: SR,
                samples,
                raw_frames: N,
                damaged: 0,
                truncated: false,
            })),
            stems: split.then(|| Arc::new(crate::stems::Stems { len: N, data })),
            stem_fx: [true, true, true, false],
            playing: true,
            strip: 1,
            cue_gain: 1.0,
            cfx_color: 0.5,
            gain: 1.0,
            volume: 1.0,
            trim: 1.0,
            ch_fader: 1.0,
            fader: 1.0,
            tempo: 1.0,
            ..Default::default()
        };
        state.pads.censor.arm();
        state.pads.censor.on = true;
        state.pads.censor.regions = Arc::new(vec![CensorSpan {
            a: 2048.0,
            b: 4096.0,
            beat_secs: 1.0,
        }]);
        assert_eq!(state.selective_fx(), split);
        assert!(
            !state.split_rack(),
            "censor history must stay on the whole deck"
        );
        for i in 0..22 {
            let (mut out, mut cue, mut dry) = ([0.0; 512], [0.0; 512], [0.0; 512]);
            let mut wait = audio_wait_budget(256, SR);
            let mut route = DeckRoute {
                dry: state.split_rack().then_some(&mut dry[..]),
                silent: false,
                index: 0,
                wait: &mut wait,
            };
            if direct {
                render_deck_cue_on::<true>(&mut state, &mut out, &mut [], 2, SR, &mut route);
            } else {
                render_deck_cue_on::<false>(&mut state, &mut out, &mut cue, 2, SR, &mut route);
            }
            let peak = |v: &[f32]| v.iter().fold(0.0f32, |a, b| a.max(b.abs()));
            if (10..15).contains(&i) {
                assert_eq!(state.pads.censor.active, Some(0));
                for path in [&out[..], &cue, &dry, &state.peak] {
                    assert!(
                        peak(path) < 1.0e-4,
                        "original escaped, direct={direct}, split={split}, peak={}",
                        peak(path)
                    );
                }
            }
            if i == 21 {
                assert!(peak(&state.peak) > 0.2);
                assert!(peak(&out) > 0.2);
                if !direct {
                    assert!(peak(&cue) > 0.2);
                }
            }
        }
    }
}

#[test]
fn active_censor_releases_for_reverse_and_starts_fresh_on_return() {
    use crate::pad_audio::CensorSpan;
    const SR: u32 = 48_000;
    const N: usize = 8192;
    for direct in [false, true] {
        for slip in [false, true] {
            // ECHO replaces the louder passage with the quieter lead-in.
            // Close the channel fader so master bleed cannot explain CUE.
            let samples = (0..N)
                .flat_map(|i| if i < 2048 { [0.2, -0.1] } else { [0.6, -0.4] })
                .collect();
            let mut state = PlayState {
                audio: Some(Arc::new(Decoded {
                    sr: SR,
                    samples,
                    raw_frames: N,
                    damaged: 0,
                    truncated: false,
                })),
                playing: true,
                strip: 1,
                cue_gain: 1.0,
                volume: 1.0,
                ch_fader: 0.0,
                ..Default::default()
            };
            state.dsp.ch_fader = 0.0;
            state.pads.censor.arm();
            state.pads.censor.on = true;
            state.pads.censor.kind = 2;
            state.pads.censor.regions = Arc::new(vec![CensorSpan {
                a: 2048.0,
                b: 4096.0,
                beat_secs: 1.0,
            }]);
            for i in 0..24 {
                state.dk.reverse = (12..14).contains(&i);
                state.dk.slip_reverse = slip && state.dk.reverse;
                let (mut out, mut cue) = ([0.0; 512], [0.0; 512]);
                let mut wait = audio_wait_budget(256, SR);
                let mut route = DeckRoute {
                    dry: None,
                    silent: false,
                    index: 0,
                    wait: &mut wait,
                };
                let (_, calls) = crate::rt_guard::forbid_alloc(|| {
                    if direct {
                        render_deck_cue_on::<true>(
                            &mut state,
                            &mut out,
                            &mut [],
                            2,
                            SR,
                            &mut route,
                        );
                    } else {
                        render_deck_cue_on::<false>(
                            &mut state, &mut out, &mut cue, 2, SR, &mut route,
                        );
                    }
                });
                assert_eq!(calls, 0);
                let monitored = if direct {
                    &out
                } else {
                    assert_eq!(out, [0.0; 512]);
                    &cue
                };
                let expected: [f32; 2] = match i {
                    11 => [0.14, -0.07],
                    12 => {
                        assert_eq!(state.pads.censor.active, None);
                        assert!((monitored[0] - 0.14).abs() < 0.001);
                        assert!(monitored.windows(3).all(|w| (w[2] - w[0]).abs() < 0.01));
                        continue;
                    }
                    13 | 23 => [0.6, -0.4],
                    15 => [0.0, 0.0], // No valid forward history inside the region.
                    _ => continue,
                };
                assert_eq!(state.pads.censor.active, matches!(i, 11 | 15).then_some(0));
                for ch in 0..2 {
                    assert!((state.peak[ch] - expected[ch].abs()).abs() < 0.001);
                    for frame in monitored.chunks_exact(2) {
                        assert!((frame[ch] - expected[ch]).abs() < 0.001);
                    }
                }
            }
        }
    }
}

// Same tone, controls and monitoring intervals as the external comparison.
// Run in isolation so no other test can replace the rack or headphone mix.
#[test]
#[ignore = "requires the 20 s probe and a dedicated mixer process"]
fn active_censor_monitor_probe() {
    use crate::pad_audio::CensorSpan;
    let dir = std::path::PathBuf::from(std::env::var_os("RECORDBOX_CENSOR_PROBE").unwrap());
    let audio = decode_file(dir.join("probe.wav").to_str().unwrap()).unwrap();
    assert_eq!((audio.sr, audio.frames()), (RATE, 960_000));
    let mut deck = PlayState {
        audio: Some(Arc::new(audio)),
        playing: true,
        strip: 1,
        smooth: true,
        volume: 0.75,
        ..Default::default()
    };
    deck.pads.censor.arm();
    deck.pads.censor.on = true;
    deck.pads.censor.kind = 3;
    deck.pads.censor.regions = Arc::new(vec![CensorSpan {
        a: 12.0 * f64::from(RATE),
        b: 16.0 * f64::from(RATE),
        beat_secs: 0.5 / 16.0,
    }]);
    let states = [Arc::new(Mutex::new(deck))];
    let mut stream = StreamDecks::new();
    let mut gain = MasterGain::default();
    let mut master = vec![0.0; 960_000 * 2];
    let mut cue = vec![0.0; master.len()];
    let mut meter = String::from("start_ms,peak_l,peak_r\n");
    for (i, (out, phones)) in master
        .chunks_exact_mut(960)
        .zip(cue.chunks_exact_mut(960))
        .enumerate()
    {
        {
            let mut deck = states[0].lock();
            deck.ch_fader = if (300..600).contains(&i) { 0.0 } else { 1.0 };
            deck.cue_gain = if (700..1000).contains(&i) { 0.0 } else { 0.5 };
        }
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
        // Observe the actual channel meter independently of both audio captures.
        let [l, r] = states[0].lock().peak;
        meter.push_str(&format!("{},{l},{r}\n", i * 10));
        if matches!(i, 400..=499 | 800..=899 | 1100..=1179 | 1700..=1799) {
            assert!(l > 0.10 && r > 0.10, "meter dropped at {i} cs");
        } else if (1300..1580).contains(&i) {
            assert!(l.max(r) < 0.001, "meter still reads the original at {i} cs");
        }
    }
    std::fs::write(dir.join("channel-meter.csv"), meter).unwrap();
    for (file, samples) in [("master.wav", master), ("cue.wav", cue)] {
        let mut wav = crate::recorder::wav_header((samples.len() * 2) as u64, RATE);
        for sample in samples {
            assert!(sample.is_finite() && sample.abs() < 1.0);
            wav.extend(((sample * 32768.0).round() as i16).to_le_bytes());
        }
        std::fs::write(dir.join(file), wav).unwrap();
    }
}
