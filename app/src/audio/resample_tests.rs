//! The decks' band-limited reads through the real deck render (#123): no images or aliases,
//! tempo, key lock and key shift still right, and no heap traffic. `sinc::measure` is the
//! oracle, the same measures as the sound report (#182).

use super::{render_deck, Arc, Decoded, PlayState};
use crate::sinc::measure::{db, fit, fold, tone_level};
use std::f64::consts::TAU;

const OUT: u32 = 48_000;

fn deck(file_rate: u32, hz: f64, tempo: f64, keylock: bool, key_shift: f32) -> PlayState {
    let n = file_rate as usize * 3;
    let samples = (0..n)
        .flat_map(|i| {
            let x = (0.5 * (TAU * hz * i as f64 / f64::from(file_rate)).sin()) as f32;
            [x, -0.5 * x]
        })
        .collect();
    PlayState {
        audio: Some(Arc::new(Decoded {
            sr: file_rate,
            samples,
            raw_frames: n,
            damaged: 0,
            truncated: false,
        })),
        playing: true,
        volume: 1.0,
        gain: 1.0,
        tempo,
        master_tempo: keylock,
        key_shift,
        ..Default::default()
    }
}

/// One second of the deck's left channel at `out` Hz, after 200 ms.
fn play(mut s: PlayState, out: u32) -> Vec<f64> {
    crate::sinc::warm();
    let frames = out as usize * 6 / 5;
    let mut buf = vec![0.0f32; frames * 2];
    for block in buf.chunks_mut(2 * 256) {
        render_deck(&mut s, block, 2, out);
    }
    assert!(buf
        .as_chunks::<2>()
        .0
        .iter()
        .all(|f| f[0].is_finite() && (f[1] + 0.5 * f[0]).abs() < 1e-6));
    buf.iter()
        .step_by(2)
        .skip(out as usize / 5)
        .map(|&v| f64::from(v))
        .collect()
}

#[test]
fn a_96k_file_on_a_48k_output_no_longer_folds_ultrasonics_back() {
    // Before: a 30 kHz tone came back at 18 kHz at -0.0 dB (-1.2 dB at +/-6 and +/-16 %).
    for tempo in [0.94, 1.0, 1.06, 1.16, 1.5] {
        let x = play(deck(96_000, 30_000.0, tempo, false, 0.0), OUT);
        let alias = fold(30_000.0 * tempo, f64::from(OUT));
        let level = db(tone_level(&x, f64::from(OUT), alias) / 0.5);
        assert!(
            level < -90.0,
            "tempo {tempo}: 30 kHz folds to {alias} Hz at {level:.1} dB"
        );
    }
}

#[test]
fn a_44k1_file_keeps_16khz_and_leaves_no_image_at_any_output_rate() {
    // Before: 16 kHz lost 2.07 dB and its image (19.9 kHz on 48 kHz) was 13.8 dB down.
    // (Test name kept from the first version: "no image" means none audible.)
    for out in [48_000u32, 96_000, 192_000] {
        for tempo in [0.84, 1.0, 1.06, 1.16] {
            let x = play(deck(44_100, 16_000.0, tempo, false, 0.0), out);
            let rate = f64::from(out);
            let gain = db(fit(&x, rate, 16_000.0 * tempo).0 / 0.5);
            let image = fold((44_100.0 - 16_000.0) * tempo, rate);
            let level = db(tone_level(&x, rate, image) / 0.5);
            assert!(
                gain.abs() < 0.1,
                "{out} Hz, tempo {tempo}: 16 kHz at {gain:.2} dB"
            );
            // Ultrasonic images (on 96 and 192 kHz outputs) may come from the short kernel,
            // which keeps them 75 dB down; audible ones are 90 dB down.
            let bound = if image > 22_050.0 { -75.0 } else { -90.0 };
            assert!(
                level < bound,
                "{out} Hz, tempo {tempo}: image at {image} Hz is {level:.1} dB"
            );
        }
    }
}

#[test]
fn tempo_key_lock_and_key_shift_keep_their_pitch() {
    let rate = f64::from(OUT);
    // Varispeed: the tone moves with the tempo, cleanly.
    for tempo in [0.5, 0.94, 1.06, 1.5] {
        let x = play(deck(44_100, 997.0, tempo, false, 0.0), OUT);
        let (a, rest) = fit(&x, rate, 997.0 * tempo);
        assert!(
            (db(a / 0.5)).abs() < 0.01 && db(rest / a) < -100.0,
            "tempo {tempo}: {a} {rest}"
        );
    }
    // Master Tempo holds the pitch; a key shift moves it by semitones. The time stretcher's
    // own grain joins are unchanged (#123 item 2) and shift the phase from grain to grain, so
    // check the tone in 100 ms windows rather than its purity over the second.
    for (tempo, shift) in [
        (0.94, 0.0),
        (1.06, 0.0),
        (1.16, 0.0),
        (1.0, 1.0),
        (1.0, -12.0),
    ] {
        let x = play(deck(44_100, 997.0, tempo, true, shift), OUT);
        let hz = 997.0 * 2f64.powf(f64::from(shift) / 12.0);
        let (windows, _) = x.as_chunks::<{ OUT as usize / 10 }>();
        let n = windows.len() as f64;
        let (level, off) = windows.iter().fold((0.0, 0.0), |(l, o), w| {
            (
                l + tone_level(w, rate, hz) / n,
                o + tone_level(w, rate, hz * 1.06) / n,
            )
        });
        assert!(
            level > 0.4 && off < 0.1 * level,
            "tempo {tempo}, key {shift:+}: {level:.3} at {hz:.1} Hz, {off:.3} beside it"
        );
    }
}

#[test]
fn faster_than_real_time_reads_use_no_heap_once_the_tables_exist() {
    crate::sinc::warm();
    let mut decks = [
        deck(96_000, 1_000.0, 1.16, false, 0.0),
        deck(OUT, 1_000.0, 1.5, false, 0.0),
        deck(44_100, 1_000.0, 0.94, true, 0.0),
    ];
    let mut out = vec![0.0f32; 512];
    for _ in 0..8 {
        for s in &mut decks {
            render_deck(s, &mut out, 2, OUT);
        }
    }
    let ((), heap) = crate::rt_guard::forbid_alloc(|| {
        for _ in 0..32 {
            for s in &mut decks {
                render_deck(s, &mut out, 2, OUT);
            }
        }
    });
    assert_eq!(heap, 0, "the band-limited reads touched the heap");
}

#[test]
fn a_seek_then_unit_rate_playback_reads_the_samples_exactly_without_the_kernel() {
    // Review of #265: App::seek sets a fractional frame (t x sr), so after the first cue jump
    // a deck at the file's own rate paid for the full kernel for the rest of the track.
    let rate = 48_000u32;
    let n = rate as usize * 3;
    let samples: Vec<f32> = (0..n)
        .flat_map(|i| {
            let x = (0.4 * (TAU * 997.0 * i as f64 / f64::from(rate)).sin()
                + 0.1 * (TAU * 15_000.0 * i as f64 / f64::from(rate)).sin())
                as f32;
            [x, -0.5 * x]
        })
        .collect();
    let audio = Arc::new(Decoded {
        sr: rate,
        samples: samples.clone(),
        raw_frames: n,
        damaged: 0,
        truncated: false,
    });
    let mut s = PlayState {
        audio: Some(audio),
        volume: 1.0,
        gain: 1.0,
        tempo: 1.0,
        ..Default::default()
    };
    let block = |s: &mut PlayState| {
        let mut out = vec![0.0f32; 512];
        render_deck(s, &mut out, 2, rate);
        out
    };
    // Paused, a seek to a fractional frame; then play.
    s.pos = 12_345.678;
    block(&mut s);
    assert_eq!(
        s.pos, 12_346.0,
        "a deck at rest at the file's rate waits on a whole frame"
    );
    s.playing = true;
    for _ in 0..20 {
        block(&mut s); // past the start ramps
    }
    let check = |s: &mut PlayState, what: &str| {
        let start = s.pos as usize;
        assert_eq!(s.pos, start as f64, "{what}: not on a whole frame");
        crate::sinc::KERNEL_READS.with(|k| k.set(0));
        let mut out = Vec::new();
        for _ in 0..40 {
            out.extend(block(s));
        }
        assert_eq!(
            crate::sinc::KERNEL_READS.with(|k| k.get()),
            0,
            "{what}: the kernel ran"
        );
        assert_eq!(
            &out[..],
            &samples[start * 2..start * 2 + out.len()],
            "{what}: not the samples"
        );
    };
    check(&mut s, "after a paused seek");
    // A seek while playing lands on a whole frame too.
    s.pos = 30_000.4;
    for _ in 0..4 {
        block(&mut s);
    }
    check(&mut s, "after a seek while playing");
}

#[test]
fn a_deck_with_a_start_ramp_settles_on_whole_frames_and_skips_the_kernel() {
    // The default vinyl start (1 ms) leaves the position between frames; the deck glides onto
    // a whole frame within a few milliseconds and then reads samples directly.
    let rate = 44_100u32;
    let mut s = deck(rate, 997.0, 1.0, false, 0.0);
    s.playing = false;
    s.smooth = true;
    s.dk.start_ms = 1.0;
    s.pos = 1_000.25;
    let mut out = vec![0.0f32; 512];
    render_deck(&mut s, &mut out, 2, rate);
    s.playing = true;
    for _ in 0..8 {
        render_deck(&mut s, &mut out, 2, rate);
    }
    assert_eq!(s.pos.fract(), 0.0, "still between frames at {}", s.pos);
    crate::sinc::KERNEL_READS.with(|k| k.set(0));
    for _ in 0..20 {
        render_deck(&mut s, &mut out, 2, rate);
    }
    assert_eq!(
        crate::sinc::KERNEL_READS.with(|k| k.get()),
        0,
        "the kernel ran at unit rate"
    );
}
