//! Portable sampler loop tests (#122). The source has an intentional edge
//! at the wrap and one extra interpolation endpoint.
use super::*;

fn clip(rate: u32, period: usize, mode: u8) -> Clip {
    let mut samples = Vec::with_capacity((period + 1) * 2);
    for i in 0..=period {
        let x = if i < period / 2 { 0.5 } else { -0.5 };
        samples.extend_from_slice(&[x, -x * 0.5]);
    }
    Clip {
        audio: Arc::new(Decoded {
            sr: rate,
            samples,
            raw_frames: period + 1,
            damaged: 0,
            truncated: false,
        }),
        mode,
        gain: 1.0,
        sync: true,
        mt: false,
        bpm: 0.0,
        offset_ms: 0.0,
        mute: false,
    }
}

fn render(e: &mut Engine, rate: u32, frames: usize, block: usize) -> Vec<f32> {
    let mut out = vec![0.0; 2 * frames];
    let mut cue = vec![0.0; 2 * frames];
    e.cue_gain = 1.0;
    let (_, calls) = crate::rt_guard::forbid_alloc(|| {
        for (chunk, send) in out.chunks_mut(2 * block).zip(cue.chunks_mut(2 * block)) {
            e.process(chunk, send, rate);
        }
    });
    assert_eq!(calls, 0);
    assert!(out.iter().all(|v| v.is_finite()));
    assert_eq!(out, cue);
    out
}

fn launch(c: Clip, bpm: f32) -> Engine {
    let mut e = Engine::new();
    e.bpm = bpm;
    e.set_clip(0, 0, Some(c));
    e.launch(0, 0, 1.0);
    e
}

#[test]
fn a_loop_splices_each_wrap_without_slipping_the_period_or_shifting_a_channel() {
    for rate in [44_100, 48_000, 96_000, 192_000] {
        let period = rate as usize / 25;
        let play = |block| {
            let mut e = launch(clip(rate, period, MODE_LOOP), 120.0);
            let out = render(&mut e, rate, 4 * period, block);
            assert_eq!(e.voices[0].pos, 0.0);
            out
        };
        let whole = play(period);
        assert_eq!(whole, play(37));
        assert_eq!(whole, play(512));
        let fade = crate::fx::splice_frames(rate as f32, period);
        for turn in 1..4 {
            let at = turn * period;
            let join = &whole[2 * (at - 1)..2 * (at + fade + 1)];
            assert_eq!(join[0], -0.5);
            assert_eq!(whole[2 * (at + fade)], 0.5);
            for pair in join.windows(4).step_by(2) {
                assert!((pair[2] - pair[0]).abs() < 0.02, "step at {rate} Hz");
                assert_eq!(pair[2], -2.0 * pair[3]);
            }
        }
    }
}

#[test]
fn synced_repeats_keep_fractional_phase_and_short_clips_can_turn_multiple_times_per_sample() {
    for mt in [false, true] {
        let mut c = clip(48_000, 1800, MODE_LOOP);
        c.bpm = 96.0;
        c.mt = mt;
        // 48 → 96 kHz and 144 / 96 BPM yields 0.75 source frames per sample.
        let mut a = launch(c.clone(), 144.0);
        let mut b = launch(c, 144.0);
        let n = 3 * 2400 + 17;
        assert_eq!(
            render(&mut a, 96_000, n, 73),
            render(&mut b, 96_000, n, 512)
        );
        assert_eq!(a.voices[0].pos, 12.75);
        assert_eq!(b.voices[0].pos, 12.75);
    }
    for period in [1, 2, 3, 7, 11, 59] {
        let mut c = clip(96_000, period, MODE_LOOP);
        c.bpm = 60.0;
        let mut e = launch(c, 240.0);
        let n = 1025;
        let y = render(&mut e, 48_000, n, 7);
        assert_eq!(e.voices[0].pos, ((8 * n) % period) as f64);
        assert!(e.voices[0].playing && y.iter().any(|x| x.abs() > 0.2));
    }
}

#[test]
fn restart_discards_the_previous_loop_join_and_one_shots_still_stop_on_time() {
    let period = 2400;
    let rate = 48_000;
    let mut e = launch(clip(rate, period, MODE_LOOP), 120.0);
    render(&mut e, rate, period + 1, 64);
    // Launch during a splice. The first silent sample of another bank must
    // never inherit an outgoing frame of this loop, even after a retrigger.
    let mut quiet = clip(rate, period, MODE_LOOP);
    Arc::get_mut(&mut quiet.audio).unwrap().samples.fill(0.0);
    e.set_clip(0, 1, Some(quiet));
    e.launch(0, 1, 1.0);
    let swap = render(&mut e, rate, period * 2, 17);
    assert_eq!(e.voices[0].bank, 1);
    assert!(swap[2 * 146..].iter().all(|&x| x == 0.0));
    e.launch(0, 1, 1.0);
    let again = render(&mut e, rate, period * 2, 17);
    assert!(again.iter().all(|&x| x == 0.0));

    let mut one = launch(clip(rate, period, 0), 120.0);
    let out = render(&mut one, rate, 2 * period, 73);
    assert!(out[2 * (period - 1)].abs() < 0.01);
    assert!(out[2 * period..].iter().all(|&x| x == 0.0));
    assert!(!one.voices[0].playing);
}
