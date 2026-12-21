//! Regression renders for the three live color routes and three ways to leave a Beat FX.
use super::*;

#[test]
fn gate_comp_parity_reaches_deck_master_and_sampler() {
    let rate = 48_000;
    for color in [114.0 / 255.0, 141.0 / 255.0] {
        let mut rack = Rack::new_at(rate);
        rack.performance = true;
        rack.enabled = true;
        rack.master_cfx_set = (8, color, 0.5);
        rack.sampler_cfx_set = (8, color, 0.5);
        let mut deck = crate::cfx::Cfx::new();
        let mut reference = crate::cfx::Cfx::new();
        let mut energy = Vec::new();
        for parity in [false, true, false] {
            rack.units[0].params.live_sound.rekordbox_parity = parity;
            deck.set_gate_parity(parity);
            let mut input: Vec<_> = (0..rate)
                .flat_map(|i| {
                    let phase = std::f64::consts::TAU * 284.0 * i as f64 / rate as f64;
                    [0.25 * phase.sin() as f32, 0.0]
                })
                .collect();
            for block in input.chunks_mut(254) {
                let mut a = block.to_vec();
                let mut b = a.clone();
                let mut c = a.clone();
                if parity {
                    reference.process(8, color, 0.5, block, rate as u32);
                } else {
                    reference.process_live(8, color, 0.5, block, rate as u32);
                }
                deck.process_live(8, color, 0.5, &mut a, rate as u32);
                rack.process(MASTER, &mut b, rate as u32);
                rack.process(SAMPLER, &mut c, rate as u32);
                for actual in [&a, &b, &c] {
                    assert_eq!(actual.as_slice(), &*block);
                }
            }
            assert!(input.iter().skip(1).step_by(2).all(|&x| x == 0.0));
            energy.push(
                input[rate..]
                    .iter()
                    .map(|&v| f64::from(v).powi(2))
                    .sum::<f64>(),
            );
        }
        for i in [0, 2] {
            let recovery = 10.0 * (energy[i] / energy[1]).log10();
            println!("GATE COMP {color:.4} at 284 Hz, recovery {recovery:.2} dB");
            assert!(recovery > 3.0);
        }
    }
}

fn route(rate: usize, kind: Kind) -> Rack {
    let mut rack = Rack::new_at(rate);
    let mut p = UnitParams::new();
    p.live_depth = Some(LiveDepthLimit::Full);
    p.assign[0] = true;
    p.single = true;
    p.one = SlotParams::new(kind);
    p.one.on = true;
    p.one.level = 0.6;
    if kind == Kind::Echo {
        p.one.time_ms = Some(50.0);
        p.one.knob[0] = 0.8;
    }
    rack.units[0].params = p;
    rack.units[0].channels[0] = Some(Box::new(Channel::try_new_at(rate).unwrap()));
    rack.prepare_rev();
    rack.performance = true;
    rack.enabled = true;
    rack
}

fn render(rack: &mut Rack, rate: usize, data: &mut [f32], block: usize) {
    for chunk in data.chunks_mut(2 * block) {
        rack.process(0, chunk, rate as u32);
    }
}

#[test]
fn silent_reverb_sleeps_only_after_the_last_send() {
    for rate in [44_100, 48_000, 96_000] {
        for feed in [false, true] {
            let mut rack = route(rate, Kind::Reverb);
            render(&mut rack, rate, &mut vec![0.0; 2 * (rate / 5)], 128);
            rack.enabled = false;
            let mut post = vec![0.0; 2 * (rate / 100)];
            if feed {
                // Even one sample during the closing ramp can reflect much later.
                post[2] = 0.5;
            }
            render(&mut rack, rate, &mut post, 73);
            assert_eq!(rack.active(), feed, "{rate} Hz, send {feed}");
            let mut tail = vec![0.0; 2 * rate / 3];
            render(&mut rack, rate, &mut tail, 128);
            assert_eq!(tail.iter().any(|x| x.abs() > 1e-7), feed);
        }
    }
}

#[test]
fn quiet_drain_needs_consecutive_stereo_windows() {
    let mut meter = quiet_tail::Meter::default();
    assert!(meter.begin(48_000, 4800));
    // Right channel alone above -90 dBFS RMS but below the peak guard.
    for _ in 0..12_000 {
        assert!(!meter.frame(0.0, 4e-5, 0.0));
    }
    for _ in 0..5279 {
        assert!(!meter.frame(3e-5, -3e-5, 0.0));
    }
    // One hidden feedback spike restarts the entire observation period.
    assert!(!meter.frame(0.0, 0.0, 7e-5));
    for _ in 0..5279 {
        assert!(!meter.frame(3e-5, -3e-5, 0.0));
    }
    assert!(meter.frame(3e-5, -3e-5, 0.0));
    assert!(!meter.begin(48_000, 0));
    assert!(meter.begin(48_000, 4800));
    for _ in 0..4800 {
        assert!(!meter.frame(0.0, 0.0, 0.0));
    }
    assert!(meter.begin(48_000, 2400));
    for _ in 0..2879 {
        assert!(!meter.frame(0.0, 0.0, 0.0));
    }
    assert!(meter.frame(0.0, 0.0, 0.0));
}

#[test]
fn quiet_fed_tails_sleep_early_without_heap_traffic_or_stale_returns() {
    for (rate, block) in [(44_100, 73), (48_000, 128), (96_000, 251), (192_000, 512)] {
        for kind in [Kind::Echo, Kind::PingPong, Kind::LowCutEcho, Kind::Reverb] {
            let mut rack = route(rate, kind);
            let p = &mut rack.units[0].params.one;
            if kind == Kind::Reverb {
                p.knob[1] = 0.75;
            } else {
                p.time_ms = Some(100.0);
                p.knob[0] = 0.8;
            }
            let mut warm = vec![0.0; 2 * (rate / 5)];
            *warm.last_mut().unwrap() = 1e-8;
            render(&mut rack, rate, &mut warm, block);
            rack.enabled = false;
            let mut early = vec![0.0; 2 * (rate / 10)];
            render(&mut rack, rate, &mut early, block);
            assert!(rack.active(), "{kind:?} {rate} Hz slept in the initial gap");
            // Dry audio following the closing ramp must not hold the rack open.
            let mut dry = vec![0.2; 2 * (rate / 3)];
            let ((), events) =
                crate::rt_guard::forbid_alloc(|| render(&mut rack, rate, &mut dry, block));
            assert_eq!(events, 0);
            assert!(!rack.active(), "{kind:?} {rate} Hz did not sleep");
            assert_eq!(*dry.last().unwrap(), 0.2);
            rack.enabled = true;
            let mut restart = vec![0.0; 2 * (rate / 3)];
            render(&mut rack, rate, &mut restart, block);
            assert!(
                restart.iter().all(|x| *x == 0.0),
                "{kind:?} {rate} Hz stale return"
            );
        }
    }
}

#[test]
fn audible_echo_drains_after_real_decay_before_the_timed_limit() {
    let rate = 48_000;
    for block in [73, 512] {
        let mut rack = route(rate, Kind::Echo);
        // 50 ms, 0.7 feedback gives a 1.05 s fallback. This small but
        // audible burst decays below the absolute threshold well before it.
        rack.units[0].params.one.knob[0] = 0.5;
        let mut warm = vec![0.0; 2 * (rate / 5)];
        let end = warm.len();
        warm[end - 480..].fill(0.001);
        render(&mut rack, rate, &mut warm, block);
        rack.units[0].params.assign[0] = false;
        let mut early = vec![0.0; 2 * (rate / 5)];
        render(&mut rack, rate, &mut early, block);
        assert!(early.iter().any(|x| x.abs() > 1e-4));
        assert!(rack.active());
        let mut late = vec![0.0; 2 * (rate * 3 / 5)];
        render(&mut rack, rate, &mut late, block);
        assert!(!rack.active());
    }
}

#[test]
fn quiet_drain_protects_sparse_repeats_even_at_zero_level() {
    let rate = 48_000;
    let mut rack = route(rate, Kind::Echo);
    rack.units[0].params.one.time_ms = Some(250.0);
    rack.units[0].params.one.knob[0] = 1.0;
    rack.units[0].params.one.level = 0.0;
    let mut warm = vec![0.0; rate];
    *warm.last_mut().unwrap() = 0.25;
    render(&mut rack, rate, &mut warm, 73);
    rack.enabled = false;
    let mut muted = vec![0.0; 2 * (rate * 3 / 5)];
    render(&mut rack, rate, &mut muted, 251);
    assert!(muted.iter().all(|x| *x == 0.0));
    assert!(rack.active());
    rack.units[0].params.one.level = 0.6;
    rack.enabled = true;
    let mut resumed = vec![0.0; 2 * (rate / 5)];
    render(&mut rack, rate, &mut resumed, 128);
    assert!(resumed.iter().skip(1).step_by(2).any(|x| x.abs() > 0.02));
}

#[test]
fn echo_noise_off_preserves_envelope_and_feedback_on_all_routes() {
    for rate in [48_000, 96_000] {
        let delay = rate / 20;
        // A 25 ms noise burst. The first return straddles OFF, with the send
        // already silent. Its samples must match leaving the effect engaged.
        let mut source = vec![0.0; 2 * (4 * delay + delay / 4)];
        let mut seed = 0x6228_1123u32;
        for sample in &mut source[6 * delay..7 * delay] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *sample = (seed as i32 as f32) * (0.1 / i32::MAX as f32);
        }
        for block in [64, 251] {
            let mut reference = Vec::new();
            for end in 0..4 {
                let mut rack = route(rate, Kind::Echo);
                render(&mut rack, rate, &mut source.clone(), block);
                match end {
                    0 => (),
                    1 => rack.units[0].params.one.on = false,
                    2 => rack.units[0].params.assign[0] = false,
                    _ => rack.enabled = false,
                }
                let mut tail = vec![0.0; 2 * delay * 7];
                render(&mut rack, rate, &mut tail, block);
                assert!(tail.iter().all(|x| x.is_finite()));
                if end == 0 {
                    reference = tail;
                    continue;
                }
                assert!(reference[..delay].iter().any(|x| x.abs() > 1e-4));
                assert_eq!(&tail[..delay], &reference[..delay], "step at OFF");
                let energy = |i: usize| {
                    tail[2 * delay * i - delay / 2..2 * delay * i + delay / 2]
                        .iter()
                        .map(|&v| f64::from(v).powi(2))
                        .sum::<f64>()
                };
                let expected = f64::from(echo_fb(0.8, true));
                // Only measure complete repeats after feedback has settled.
                for i in 2..6 {
                    let ratio = (energy(i + 1) / energy(i)).sqrt();
                    assert!(energy(i) > 1e-5);
                    assert!(
                        (ratio - expected).abs() < 0.001,
                        "{rate} Hz, route {end}, repeat {i}: {ratio} vs {expected}"
                    );
                }
                println!(
                    "{rate} Hz, {block} frames, route {end}, first return exact, feedback {:.5}",
                    (energy(4) / energy(3)).sqrt()
                );
            }
        }
    }
}
