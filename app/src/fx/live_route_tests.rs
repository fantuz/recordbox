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
