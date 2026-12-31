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
fn play(s: PlayState, out: u32) -> Vec<f64> {
    play_stereo(s, out, -0.5)
}

fn play_stereo(mut s: PlayState, out: u32, right_gain: f32) -> Vec<f64> {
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
        .all(|f| f[0].is_finite() && (f[1] - right_gain * f[0]).abs() < 1e-6));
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
    // Master Tempo holds the pitch and a key shift moves it by semitones.
    // Check the pitch in the same 100 ms windows as the sound report.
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
fn keylock_grain_joins_hold_phase_even_when_stereo_cancels_in_mono() {
    // The sound report previously measured residuals near -20 dB at +/-6 and 16%.
    // A wholly out-of-phase pair also defeats a mono-only correlation search.
    for tempo in [0.5, 0.84, 0.94, 1.06, 1.16, 1.5] {
        for right in [1.0, -1.0] {
            let mut s = deck(OUT, 997.0, tempo, true, 0.0);
            let file = Arc::get_mut(s.audio.as_mut().unwrap()).unwrap();
            for pair in file.samples.chunks_exact_mut(2) {
                pair[1] = right * pair[0];
            }
            let x = play_stereo(s, OUT, right);
            for w in x.chunks_exact(OUT as usize / 10) {
                let (a, rms) = fit(w, f64::from(OUT), 997.0);
                let noise = db(rms / (a / 2.0_f64.sqrt()));
                assert!(
                    db(a / 0.5).abs() < 0.1 && noise < -40.0,
                    "tempo {tempo}, R/L {right}: amplitude {a}, residual {noise:.1} dB"
                );
            }
        }
    }
}

#[test]
fn alignment_filter_rejects_the_tone_that_folds_to_dc_at_fourfold_decimation() {
    let s = deck(OUT, 12_000.0, 1.06, true, 0.0);
    let audio = s.audio.as_deref().unwrap();
    let src = super::Src {
        audio,
        frames: audio.frames(),
        stems: None,
        preview: None,
        g: std::cell::Cell::new([1.0, 0.0, 0.0, 0.0, 0.0]),
        stem_ratio: 1.0,
        out_rate: OUT,
    };
    for i in 32..64 {
        let (mid, side) = src.alignment(i, 4);
        assert!(mid.abs() < 1e-6 && side.abs() < 1e-6);
    }
}

/// A key-locked music-like file: a bass note, a four-note chord with harmonics to 8 kHz on
/// each side (different voicing left and right) and a noise hi-hat every 1/8 s.
fn music(file_rate: u32, seconds: f64) -> Arc<Decoded> {
    let n = (f64::from(file_rate) * seconds) as usize;
    let sr = f64::from(file_rate);
    let mut seed = 0x9e37_79b9_u32;
    let samples = (0..n)
        .flat_map(|i| {
            let t = i as f64 / sr;
            let note = |hz: f64| -> f64 {
                (1..=8)
                    .filter(|k| hz * f64::from(*k) < 8_000.0)
                    .map(|k| (TAU * hz * f64::from(k) * t).sin() / f64::from(k))
                    .sum::<f64>()
            };
            let bass = 0.25 * (TAU * 55.0 * t).sin();
            let left = 0.06 * (note(220.0) + note(277.18) + note(329.63) + note(440.0));
            let right = 0.06 * (note(246.94) + note(311.13) + note(369.99) + note(493.88));
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f64::from(seed >> 8) / f64::from(1u32 << 24) - 0.5;
            let hat = 0.3 * noise * (-(t % 0.125) * 60.0).exp();
            [
                (bass + left + hat) as f32,
                (bass + right - 0.5 * hat) as f32,
            ]
        })
        .collect();
    Arc::new(Decoded {
        sr: file_rate,
        samples,
        raw_frames: n,
        damaged: 0,
        truncated: false,
    })
}

fn src_of(audio: &Decoded, out_rate: u32) -> super::Src<'_> {
    super::Src {
        audio,
        frames: audio.frames(),
        stems: None,
        preview: None,
        g: std::cell::Cell::new([1.0, 0.0, 0.0, 0.0, 0.0]),
        stem_ratio: 1.0,
        out_rate,
    }
}

/// One grain search as a key-locked deck at `tempo` makes it, per grain, from 0.25 s in: the
/// work counted (multiply-adds), the time, and how well the chosen start continues the grain
/// fading out (normalised stereo correlation over the hop's cross-fade, both read as the
/// stretcher reads them).
struct Search {
    work: u64,
    ns: u128,
    join: f64,
}

fn searches(audio: &Decoded, out_rate: u32, tempo: f64, grains: usize) -> Vec<Search> {
    crate::sinc::warm();
    let src = src_of(audio, out_rate);
    let mut st = super::Stretch::new();
    st.hop = (out_rate as usize / 50).clamp(64, 4096);
    st.ps = f64::from(audio.sr) / f64::from(out_rate);
    let span = st.hop as f64 * st.ps;
    let (mut pos, mut cur) = (f64::from(audio.sr) * 0.25, f64::from(audio.sr) * 0.25);
    (0..grains)
        .map(|_| {
            let natural = cur + span;
            pos += span * tempo;
            super::PICK_WORK.with(|w| w.set(0));
            let start = std::time::Instant::now();
            let next = std::hint::black_box(st.pick(&src, pos, natural));
            let ns = start.elapsed().as_nanos();
            let work = super::PICK_WORK.with(|w| w.get());
            let (mut c, mut ea, mut eb) = (0.0f64, 0.0f64, 0.0f64);
            for i in 0..st.hop {
                let (a0, a1) = src.at(natural + i as f64 * st.ps, st.ps);
                let (b0, b1) = src.at(next + i as f64 * st.ps, st.ps);
                let (a0, a1, b0, b1) = (f64::from(a0), f64::from(a1), f64::from(b0), f64::from(b1));
                c += a0 * b0 + a1 * b1;
                ea += a0 * a0 + a1 * a1;
                eb += b0 * b0 + b1 * b1;
            }
            cur = next;
            Search {
                work,
                ns,
                join: c / (ea * eb).sqrt().max(1e-30),
            }
        })
        .collect()
}

/// The (file, output) rates the search is checked at: the 48 kHz reference first.
const SEARCH_RATES: [(u32, u32); 7] = [
    (48_000, 48_000),
    (44_100, 44_100),
    (96_000, 48_000),
    (44_100, 96_000),
    (96_000, 96_000),
    (44_100, 192_000),
    (192_000, 192_000),
];

#[test]
fn keylock_grain_search_work_stays_at_the_48khz_cost_at_higher_rates() {
    // #317 item 1: the search's work grew with the file rate times the output rate, so one
    // grain at 192 kHz cost 15 times the 48 kHz one (2.2-2.7 ms on CI, a whole 512-frame
    // period). Count the multiply-adds per grain: filter taps and template points scored.
    let work = |audio: &Decoded, out: u32, tempo: f64| -> u64 {
        searches(audio, out, tempo, 12)
            .iter()
            .map(|s| s.work)
            .max()
            .unwrap()
    };
    let reference = work(&music(48_000, 1.0), 48_000, 1.16);
    assert!(reference > 100_000, "48 kHz search: {reference}");
    for (file, out) in SEARCH_RATES {
        let audio = music(file, 1.0);
        for tempo in [0.84, 1.16] {
            let w = work(&audio, out, tempo);
            assert!(
                w as f64 <= 1.6 * reference as f64,
                "{file} Hz file on {out} Hz, tempo {tempo}: {w} multiply-adds per grain, the 48 kHz search makes {reference}"
            );
        }
    }
}

#[test]
fn keylock_grain_joins_hold_phase_at_96_and_192khz() {
    // The same check as at 48 kHz above, at the rates where the search is coarser first (#317).
    for (file, out) in [
        (96_000, 96_000),
        (192_000, 192_000),
        (44_100, 192_000),
        (96_000, 48_000),
    ] {
        for tempo in [0.84, 0.94, 1.06, 1.16] {
            for right in [1.0, -1.0] {
                let mut s = deck(file, 997.0, tempo, true, 0.0);
                let audio = Arc::get_mut(s.audio.as_mut().unwrap()).unwrap();
                for pair in audio.samples.chunks_exact_mut(2) {
                    pair[1] = right * pair[0];
                }
                let x = play_stereo(s, out, right);
                for w in x.chunks_exact(out as usize / 10) {
                    let (a, rms) = fit(w, f64::from(out), 997.0);
                    let noise = db(rms / (a / 2.0_f64.sqrt()));
                    assert!(
                        db(a / 0.5).abs() < 0.1 && noise < -40.0,
                        "{file} on {out}, tempo {tempo}, R/L {right}: amplitude {a}, residual {noise:.1} dB"
                    );
                }
            }
        }
    }
}

#[test]
fn keylock_tones_stay_clean_at_96_and_192khz() {
    // THD+N over one second, as the sound report measures key lock at 48 kHz (where it reads
    // -87 to -91 dB at 997 Hz and -56 to -59 dB at 4993 Hz). Before #317 a 44.1 kHz file on a
    // 192 kHz output read -51 dB at 997 Hz and -34 dB at 4993 Hz at +/-6 %: the best lag sat
    // at an end of the search range now and then, the search stopped there a fraction of a
    // frame off the peak, and the tone's phase wandered. The coarse search first had the same
    // fault at 192 kHz (-47 dB at 997 Hz) until it kept its winners off the ends. The 44.1 kHz
    // file's 4993 Hz at +/-16 % reads -43 dB before and after (its own limit, not the search).
    use crate::sound_measure as m;
    for (file, out, treble) in [
        (96_000, 96_000, -60.0),
        (44_100, 192_000, -40.0),
        (192_000, 192_000, -60.0),
    ] {
        for tempo in [-16, -6, 6, 16] {
            for (hz, bound) in [(997.0, -75.0), (4_993.0, treble)] {
                let t = 1.0 + f64::from(tempo) / 100.0;
                let x = play(deck(file, hz, t, true, 0.0), out);
                let thdn = m::thdn_db(&x, out, hz);
                assert!(
                    thdn < bound,
                    "{file} Hz on {out} Hz, tempo {tempo:+}%, {hz} Hz: THD+N {thdn:.1} dB"
                );
            }
        }
    }
}

#[test]
fn keylock_joins_on_music_match_the_full_search_at_high_rates() {
    // Above the 48 kHz search's work the search is coarse first, then fine (#317): it must
    // continue each grain about as well as the full search at 44.1 and 48 kHz, which every
    // rate had before. Mean join correlation within 0.002 of the poorer of those two, no grain
    // more than 0.05 below its worst. Measured on this music before the change (full search at
    // every rate): means 0.975-0.992 at all seven rate pairs, worst grains 0.80-0.86; after it
    // the means moved by -0.0001 to +0.0011 and the worst grains by at most -0.003.
    let quality = |audio: &Decoded, out: u32, tempo: f64| -> (f64, f64) {
        let s = searches(audio, out, tempo, 100);
        let mean = s.iter().map(|s| s.join).sum::<f64>() / s.len() as f64;
        (mean, s.iter().map(|s| s.join).fold(1.0, f64::min))
    };
    let tempos = [0.84, 0.94, 1.06, 1.16];
    let reference: Vec<(f64, f64)> = {
        let (a, b) = (music(48_000, 3.0), music(44_100, 3.0));
        tempos
            .iter()
            .map(|&t| {
                let (x, y) = (quality(&a, 48_000, t), quality(&b, 44_100, t));
                (x.0.min(y.0), x.1.min(y.1))
            })
            .collect()
    };
    for (file, out) in SEARCH_RATES {
        let audio = music(file, 3.0);
        for (&tempo, &(ref_mean, ref_worst)) in tempos.iter().zip(&reference) {
            let (mean, worst) = quality(&audio, out, tempo);
            println!(
                "KEYLOCKJOIN file={file} out={out} tempo={tempo} mean={mean:.5} worst={worst:.5}"
            );
            assert!(
                mean > ref_mean - 0.002 && worst > ref_worst - 0.05,
                "{file} on {out}, tempo {tempo}: mean {mean:.4}, worst {worst:.4}; the full search at 44.1/48 kHz: {ref_mean:.4}, {ref_worst:.4}"
            );
        }
    }
}

/// Advisory only. Shared runner load cannot turn a correct search into a test failure.
#[test]
#[ignore = "per-grain WSOLA search timing, run in release mode with --nocapture"]
fn keylock_alignment_timing() {
    for (file, out) in SEARCH_RATES {
        let audio = music(file, 4.0);
        let s = searches(&audio, out, 1.16, 105);
        let mut elapsed: Vec<u128> = s[5..].iter().map(|s| s.ns).collect();
        elapsed.sort_unstable();
        let work = s.iter().map(|s| s.work).max().unwrap();
        eprintln!(
            "WSOLA search {file} Hz file on {out} Hz, 20 ms hop, +16%, 100 grains: median {:.1} us, p95 {:.1} us, max {:.1} us, work {work}",
            elapsed[49] as f64 / 1e3, elapsed[94] as f64 / 1e3, elapsed[99] as f64 / 1e3
        );
    }
}

/// Advisory only. Four key-locked decks whose grains all land in the same callback (the worst
/// case): per-callback time at 64, 256 and 512 frames, at 48, 96 and 192 kHz.
#[test]
#[ignore = "per-callback key lock timing, run alone with --nocapture"]
fn keylock_callback_timing() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    for (file, out) in [
        (48_000, 48_000),
        (96_000, 96_000),
        (44_100, 192_000),
        (192_000, 192_000),
    ] {
        let audio = music(file, 6.0);
        for frames in [64usize, 256, 512] {
            let mut decks: Vec<PlayState> = [1.06, 0.94, 1.16, 0.84]
                .into_iter()
                .map(|tempo| PlayState {
                    audio: Some(audio.clone()),
                    playing: true,
                    volume: 1.0,
                    gain: 1.0,
                    tempo,
                    master_tempo: true,
                    pos: f64::from(file) * 0.1,
                    ..Default::default()
                })
                .collect();
            let mut buf = vec![0.0f32; frames * 2];
            let calls = (out as usize * 4) / frames;
            let warm = (out as usize / 5) / frames;
            let mut t = Vec::with_capacity(calls);
            for call in 0..warm + calls {
                let start = std::time::Instant::now();
                for d in &mut decks {
                    render_deck(d, std::hint::black_box(&mut buf), 2, out);
                }
                if call >= warm {
                    t.push(start.elapsed().as_nanos() as f64 / 1e3);
                }
            }
            t.sort_by(f64::total_cmp);
            let period = frames as f64 * 1e6 / f64::from(out);
            let max = t[t.len() - 1];
            eprintln!(
                "KEYLOCKCB file={file} out={out} frames={frames} decks=4 period_us={period:.1} p50_us={:.1} p99_us={:.1} max_us={max:.1} max_period={:.3}",
                t[t.len() / 2],
                t[(t.len() * 99) / 100],
                max / period
            );
        }
    }
}

/// Advisory: the sound report's key lock measures (THD+N over 1 s, worst 100 ms window,
/// level spread) at 96 and 192 kHz as well as 48 kHz, for a before/after comparison (#317).
#[test]
#[ignore = "key lock quality at high rates, a report"]
fn keylock_quality_at_high_rates_report() {
    use crate::sound_measure as m;
    for (file, out) in [
        (48_000, 48_000),
        (96_000, 96_000),
        (44_100, 192_000),
        (192_000, 192_000),
    ] {
        for tempo in [-16, -6, 6, 16] {
            for hz in [997.0, 4_993.0] {
                let t = 1.0 + f64::from(tempo) / 100.0;
                let x = play(deck(file, hz, t, true, 0.0), out);
                let win = out as usize / 10;
                let mut worst = f64::MIN;
                let (mut lo, mut hi) = (f64::MAX, 0.0f64);
                for w in x.chunks_exact(win) {
                    let fit = m::fit_tone(w, out, hz);
                    let thdn = m::db(fit.residual_rms / (fit.amplitude / 2f64.sqrt()).max(1e-300));
                    worst = worst.max(thdn);
                    lo = lo.min(fit.amplitude);
                    hi = hi.max(fit.amplitude);
                }
                println!(
                    "KEYLOCKQ file={file} out={out} tempo={tempo:+} hz={hz} thdn_db={:.2} worst_window_db={worst:.2} spread_db={:.3}",
                    m::thdn_db(&x, out, hz),
                    m::db(hi / lo.max(1e-300))
                );
            }
        }
    }
}

#[test]
fn a_96k_ultrasonic_sweep_stays_out_of_the_audible_band() {
    let mut s = deck(96_000, 0.0, 1.0, false, 0.0);
    let file = Arc::get_mut(s.audio.as_mut().unwrap()).unwrap();
    for (i, pair) in file.samples.chunks_exact_mut(2).enumerate() {
        let t = i as f64 / 96_000.0;
        // Linear sweep from 30 to 42 kHz over the 1.2 s render.
        pair[0] = (0.5 * (TAU * (30_000.0 + 5_000.0 * t) * t).sin()) as f32;
        pair[1] = -0.5 * pair[0];
    }
    let x = play(s, OUT);
    let rms = (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt();
    let level = db(rms / (0.5 / 2.0_f64.sqrt()));
    assert!(level < -85.0, "folded sweep level {level:.1} dB");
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
    // Paused, a seek to a fractional frame; then play. (At rest the deck stays where it was
    // put; it glides onto a whole frame once it plays.)
    s.pos = 12_345.678;
    block(&mut s);
    assert_eq!(s.pos, 12_345.678, "a deck at rest moved");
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

#[test]
fn deck_loads_build_the_kernel_tables_on_the_loading_thread() {
    // Second review of #265: only the analysis decodes built the tables; a deck load relied on
    // the player and the output stream having done it.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    let tone: Vec<f32> = (0..2 * 4410)
        .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5)
        .collect();
    crate::demo::write_wav(&path, 44_100, &tone).unwrap();
    crate::sinc::WARM_CALLS.with(|n| n.set(0));
    let audio = super::decode_for_deck(
        path.to_str().unwrap(),
        64 << 20,
        super::WHOLE_PCM_BYTES,
        || false,
    )
    .unwrap();
    assert_eq!(audio.frames(), 4410);
    assert!(
        crate::sinc::WARM_CALLS.with(|n| n.get()) > 0,
        "the deck load didn't build the tables"
    );
}

/// The most the glide onto whole frames may change a deck's speed (3.5 cents, inaudible).
const MAX_GLIDE: f64 = 0.002;

/// A deck at the file's own rate (44.1 kHz), stopped at `pos`, with the 1 ms vinyl start
/// when `smooth`.
fn unit_deck(pos: f64, smooth: bool) -> PlayState {
    let mut s = deck(44_100, 997.0, 1.0, false, 0.0);
    s.playing = false;
    s.smooth = smooth;
    s.dk.start_ms = 1.0;
    s.pos = pos;
    let mut out = vec![0.0f32; 64];
    render_deck(&mut s, &mut out, 2, 44_100);
    s
}

/// Render `frames` frames of `s` at 44.1 kHz in blocks of `block`.
fn run(s: &mut PlayState, frames: usize, block: usize) {
    let mut out = vec![0.0f32; block * 2];
    for _ in 0..frames / block {
        render_deck(s, &mut out, 2, 44_100);
    }
}

#[test]
fn paused_relative_moves_keep_their_fractions() {
    // Second review of #265: a stopped deck rounded its position on every callback, so rim
    // and jog-seek moves (midi.rs, added to the position between callbacks) lost up to half a
    // frame each time and ran about 0.6 % long or short.
    crate::sinc::warm();
    let mut s = unit_deck(10_000.0, true);
    for _ in 0..100 {
        s.pos += 0.3;
        run(&mut s, 64, 64);
    }
    assert!(
        (s.pos - 10_030.0).abs() < 1e-6,
        "moved to {}, not 10030",
        s.pos
    );
    for _ in 0..100 {
        s.pos -= 0.7;
        run(&mut s, 64, 64);
    }
    assert!(
        (s.pos - 9_960.0).abs() < 1e-6,
        "moved to {}, not 9960",
        s.pos
    );
}

#[test]
fn the_glide_onto_whole_frames_is_slow_and_short() {
    // The glide may change the speed by at most 0.2 %, so it moves at most half a frame over
    // at most 250 frames (inaudible: 3.5 cents), whichever side of a frame it starts on. An
    // instant snap, or a much faster glide, fails here.
    crate::sinc::warm();
    for start in [1_000.5, 1_000.25, 1_000.75, 1_000.999] {
        let mut s = unit_deck(start, false);
        s.playing = true;
        let (mut at, mut frames) = (s.pos, 0usize);
        let mut settled = None;
        for _ in 0..40 {
            run(&mut s, 16, 16);
            frames += 16;
            let moved = s.pos - at;
            assert!(
                (moved - 16.0).abs() <= 16.0 * MAX_GLIDE + 1e-9,
                "from {start}: {moved} frames in 16 output frames"
            );
            at = s.pos;
            if settled.is_none() && s.pos.fract() == 0.0 {
                settled = Some(frames);
            }
        }
        let gap = (start.round() - start).abs();
        let settled = settled.unwrap_or_else(|| panic!("from {start}: never on a whole frame"));
        assert!(settled <= 256, "from {start}: {settled} frames to settle");
        assert!(
            settled as f64 >= gap / MAX_GLIDE - 16.0,
            "from {start}: settled after {settled} frames, faster than the glide allows"
        );
        let drift = s.pos - (start + frames as f64);
        assert!(
            (drift.abs() - gap).abs() < 1e-9,
            "from {start}: {drift} frames of correction"
        );
    }
}

#[test]
fn a_seek_with_the_fade_lands_on_a_whole_frame_after_the_fade_out() {
    // With the vinyl start/stop (smooth), a move while playing fades out (about 1 ms), moves
    // and fades in. At the file's own rate the landing is a whole frame at once, well before
    // the glide could get there from 0.4 frame (200 frames).
    crate::sinc::warm();
    let mut s = unit_deck(20_000.0, true);
    s.playing = true;
    run(&mut s, 4096, 64);
    assert_eq!(s.pos.fract(), 0.0, "not settled before the seek");
    s.pos = 30_000.4;
    run(&mut s, 128, 16);
    assert!(
        s.pos.fract() == 0.0 && s.pos > 30_000.0,
        "landed at {} after the fade",
        s.pos
    );
    crate::sinc::KERNEL_READS.with(|k| k.set(0));
    run(&mut s, 2048, 64);
    assert_eq!(
        crate::sinc::KERNEL_READS.with(|k| k.get()),
        0,
        "the kernel ran after landing"
    );
}

#[test]
fn loop_wraps_keep_a_settled_deck_on_whole_frames() {
    // Loop points are rounded to frames (render_signal), so a wrap keeps a settled deck on
    // whole frames; one started between frames settles once, inside the loop.
    crate::sinc::warm();
    for smooth in [false, true] {
        let mut s = unit_deck(22_050.37, smooth);
        // About 0.1 s from 0.5 s, at fractional frames (22_050.54 .. 26_460.44).
        s.loop_range = Some((0.500_012_3, 0.600_009_9));
        s.playing = true;
        crate::sinc::KERNEL_READS.with(|k| k.set(0));
        run(&mut s, 512, 64);
        let settling = crate::sinc::KERNEL_READS.with(|k| k.get());
        assert!(
            s.pos.fract() == 0.0,
            "smooth {smooth}: still between frames at {}",
            s.pos
        );
        assert!(
            settling <= 320,
            "smooth {smooth}: {settling} kernel reads to settle"
        );
        crate::sinc::KERNEL_READS.with(|k| k.set(0));
        let mut wraps = 0;
        let mut was = s.pos;
        for _ in 0..300 {
            run(&mut s, 64, 64);
            assert_eq!(
                s.pos.fract(),
                0.0,
                "smooth {smooth}: between frames at {}",
                s.pos
            );
            assert!(
                s.pos >= 22_050.0 && s.pos < 26_461.0,
                "smooth {smooth}: left the loop"
            );
            if s.pos < was {
                wraps += 1;
            }
            was = s.pos;
        }
        assert!(wraps >= 3, "smooth {smooth}: {wraps} wraps");
        assert_eq!(
            crate::sinc::KERNEL_READS.with(|k| k.get()),
            0,
            "smooth {smooth}: the kernel ran across the wraps"
        );
    }
}

#[test]
fn two_decks_settle_together() {
    // Two decks at the file's rate, started between frames on opposite sides: each settles on
    // a whole frame, and the distance between them changes by at most a frame, slowly.
    crate::sinc::warm();
    let mut a = unit_deck(5_000.3, false);
    let mut b = unit_deck(9_000.7, false);
    a.playing = true;
    b.playing = true;
    let gap = b.pos - a.pos;
    let mut last = gap;
    for _ in 0..40 {
        run(&mut a, 16, 16);
        run(&mut b, 16, 16);
        let now = b.pos - a.pos;
        assert!(
            (now - last).abs() <= 2.0 * 16.0 * MAX_GLIDE + 1e-9,
            "the gap jumped from {last} to {now}"
        );
        last = now;
    }
    assert!(
        a.pos.fract() == 0.0 && b.pos.fract() == 0.0,
        "{} and {}",
        a.pos,
        b.pos
    );
    assert!(
        (last - gap).abs() <= 1.0,
        "the gap moved from {gap} to {last}"
    );
}
