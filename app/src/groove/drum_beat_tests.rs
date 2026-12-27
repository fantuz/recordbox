use super::*;

const STEM_RATE: u32 = crate::stems::htdemucs::SAMPLE_RATE;

fn drums() -> crate::stems::Stems {
    let len = 2 * STEM_RATE as usize;
    let mut data = vec![-0.9; len * 8];
    for k in 0..len {
        let left = 0.19 + k as f32 / 110250.0;
        data[k] = left;
        data[len + k] = -0.66 * left;
    }
    crate::stems::Stems { len, data }
}

/// Run normal audio callback sized blocks, keeping the playhead moving independently of the pad.
fn render(
    engine: &mut Engine,
    stems: Option<&crate::stems::Stems>,
    rate: u32,
    frame: &mut usize,
    count: usize,
    playing: bool,
) -> Vec<(f32, f32)> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let n = 251.min(count - out.len());
        let deck = DeckIn {
            playing,
            pos: *frame as f64,
            sr: rate,
            step: 1.0,
            grid: None,
            stems: stems.map(DrumSource::Complete),
            drums_gain: 1.0,
        };
        engine.render(&deck, n, rate);
        out.extend((0..n).map(|i| engine.out(i)));
        if playing {
            *frame += n;
        }
    }
    out
}

#[test]
fn all_four_roll_divisions_repeat_the_drum_audio_at_the_deck_tempo() {
    let stem = drums();
    for (rate, bpm) in [(44_100, 150.0), (48_000, 120.0)] {
        for denominator in [8, 4, 2, 1] {
            let mut e = Engine::new(1);
            e.prepare_fx();
            e.bpm = bpm;
            let mut pos = 0;
            render(&mut e, Some(&stem), rate, &mut pos, 4096, true);
            let period = (rate as f32 * 60.0 / bpm / f32::from(denominator)).round() as usize;
            let roll = DrumHold::Beat(DrumBeat::Roll(denominator));
            e.hold(roll, true, (std::time::Instant::now(), 1));
            let out = render(&mut e, Some(&stem), rate, &mut pos, 3 * period, true);
            assert!(e.cut);
            let original = out[period / 2];
            for turn in [1, 2] {
                let (l, r) = out[turn * period + period / 2];
                let live = 0.19
                    + (4096 + turn * period + period / 2) as f32 * STEM_RATE as f32
                        / (rate as f32 * 110250.0);
                // The drum ramp keeps rising. A roll replays the first turn, including a short restart fade.
                assert!(
                    (l - original.0).abs() < 0.003 && live - l > 0.012,
                    "{rate}Hz {bpm} BPM 1/{denominator} turn {turn}: held {l}, first {}, live {live}",
                    original.0
                );
                assert!((r + 0.66 * l).abs() < 0.001, "stereo drum image");
            }
            e.hold(roll, false, (std::time::Instant::now(), 2));
            let dry = render(&mut e, Some(&stem), rate, &mut pos, 1024, true);
            assert!(
                !e.cut && dry[900] == (0.0, 0.0),
                "deck resumes its own live drums after release"
            );
        }
    }
}

#[test]
fn all_four_trans_divisions_cut_and_pass_the_live_stereo_drums() {
    let stem = drums();
    for (rate, bpm) in [(44_100, 150.0), (48_000, 120.0)] {
        for denominator in [8, 4, 2, 1] {
            let mut e = Engine::new(3);
            e.prepare_fx();
            e.bpm = bpm;
            let mut pos = 0;
            e.hold(
                DrumHold::Beat(DrumBeat::Trans(denominator)),
                true,
                (std::time::Instant::now(), 1),
            );
            let period = (rate as f32 * 60.0 / bpm / f32::from(denominator)).round() as usize;
            let out = render(&mut e, Some(&stem), rate, &mut pos, 3 * period, true);
            for turn in 0..3 {
                let open = turn * period + period / 4;
                let closed = turn * period + 3 * period / 4;
                let expected = 0.19 + open as f32 * STEM_RATE as f32 / (rate as f32 * 110250.0);
                assert!(
                    (out[open].0 - expected).abs() < 0.002
                        && (out[open].1 + 0.66 * expected).abs() < 0.002,
                    "{rate}Hz {bpm} BPM 1/{denominator} turn {turn} open {:?}",
                    out[open]
                );
                assert!(
                    out[closed].0.abs() < 0.001 && out[closed].1.abs() < 0.001,
                    "1/{denominator} turn {turn} closed {:?}",
                    out[closed]
                );
            }
        }
    }
}

#[test]
fn a_swap_loop_on_a_stopped_deck_is_gated_and_a_missing_drum_source_stays_silent() {
    let mut e = Engine::new(2);
    e.prepare_fx();
    e.bpm = 0.0; // No tempo on this deck. Time the effect from its playing loop.
    let mut pos = 0;
    e.hold(
        DrumHold::Beat(DrumBeat::Trans(4)),
        true,
        (std::time::Instant::now(), 1),
    );
    let empty = render(&mut e, None, STEM_RATE, &mut pos, 512, true);
    assert!(!e.cut && !e.sounding && empty.iter().all(|f| *f == (0.0, 0.0)));
    render(&mut e, None, STEM_RATE, &mut pos, 128, false);
    let frames = STEM_RATE as usize;
    let samples = [0.25, -0.125].repeat(frames);
    let audio = Arc::new(Decoded {
        sr: STEM_RATE,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    });
    e.set_clip(
        1,
        1,
        Some(GcClip {
            audio,
            bpm: 150.0,
            gain: 1.0,
            first_beat: 0.0,
        }),
    );
    e.launch(1, 1);
    let playing = render(&mut e, None, STEM_RATE, &mut pos, 8000, false);
    assert!((playing[1300].0 - 0.25).abs() < 0.002 && (playing[1300].1 + 0.125).abs() < 0.002);
    assert!(playing[4150].0.abs() < 0.001 && playing[4150].1.abs() < 0.001);
    assert!((playing[5800].0 - 0.25).abs() < 0.002);
    assert!(playing[7000].0.abs() < 0.001);
    assert_eq!(pos, 512);
}
