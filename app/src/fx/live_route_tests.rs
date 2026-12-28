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

/// The largest curvature crest (dB) over frames `from..to`: each |y[n] - 2 y[n-1] + y[n-2]|
/// against the RMS of those within 2.5 ms on either side, both channels. A steady or slowly
/// changing sine reads about 3 dB; a filter coefficient that jumps puts a kink in the output
/// that stands out above its neighbours.
fn curvature_crest_db(x: &[f32], from: usize, to: usize) -> f64 {
    const HALF: usize = 120;
    let frames = x.len() / 2;
    let mut worst = f64::MIN;
    for c in 0..2 {
        let d2: Vec<f64> = (0..frames)
            .map(|i| {
                if i < 2 {
                    0.0
                } else {
                    f64::from(x[i * 2 + c]) - 2.0 * f64::from(x[(i - 1) * 2 + c])
                        + f64::from(x[(i - 2) * 2 + c])
                }
            })
            .collect();
        let mut energy = vec![0.0];
        for v in &d2 {
            energy.push(energy.last().unwrap() + v * v);
        }
        for i in from.max(2)..to.min(frames) {
            let (a, b) = (i.saturating_sub(HALF).max(2), (i + HALF + 1).min(frames));
            let rms = ((energy[b] - energy[a]) / (b - a) as f64).sqrt();
            if rms > 1e-12 {
                worst = worst.max(20.0 * (d2[i].abs() / rms).log10());
            }
        }
    }
    worst
}

/// A 440 Hz sine through one Color FX route while COLOR turns from `from` to 0.95 in 7-bit
/// controller steps, one every 256-frame block, PARAM at `param`, then 500 ms held. Returns
/// how far the turn's curvature crest stands out above the held sound's (dB).
fn color_turn(from: f32, param: f32, mut route: impl FnMut(f32, f32, &mut [f32])) -> f64 {
    let rate = 48_000.0f64;
    let block = 256;
    let first = (from * 127.0).round() as usize;
    let steps = (0.95f64 * 127.0).round() as usize - first;
    let hold = 24_000;
    let total = (steps + 2) * block + hold;
    let mut out = Vec::with_capacity(total * 2);
    for b in 0..total.div_ceil(block) {
        let step = (b.saturating_sub(1)).min(steps);
        let color = if b == 0 {
            from
        } else {
            (first + step) as f32 / 127.0
        };
        let mut buf: Vec<f32> = (b * block..(b + 1) * block)
            .flat_map(|i| {
                let v = 0.25 * (std::f64::consts::TAU * 440.0 * i as f64 / rate).sin() as f32;
                [v, v]
            })
            .collect();
        route(color, param, &mut buf);
        out.extend_from_slice(&buf);
    }
    let turn_end = (steps + 2) * block;
    let turn = curvature_crest_db(&out, block, turn_end + 4800);
    let held = curvature_crest_db(&out, total - 12_000, total);
    turn - held
}

/// One COLOR turn of `kind` through the reference render (rekordbox's steps), a deck, the
/// master and the sampler: each figure from `color_turn`.
fn color_turn_routes(kind: u8, from: f32, param: f32) -> Vec<(&'static str, f64)> {
    let rate = 48_000u32;
    let mut reference = crate::cfx::Cfx::new();
    let mut figures = vec![(
        "reference",
        color_turn(from, param, |color, param, b| {
            reference.process(kind, color, param, b, rate)
        }),
    )];
    let mut deck = crate::cfx::Cfx::new();
    figures.push((
        "deck",
        color_turn(from, param, |color, param, b| {
            deck.process_live(kind, color, param, b, rate)
        }),
    ));
    for (bus, label) in [(MASTER, "master"), (SAMPLER, "sampler")] {
        let mut rack = Rack::new_at(rate as usize);
        rack.performance = true;
        rack.enabled = true;
        let figure = color_turn(from, param, |color, param, b| {
            if bus == MASTER {
                rack.master_cfx_set = (kind, color, param)
            } else {
                rack.sampler_cfx_set = (kind, color, param)
            }
            let ((), heap) = crate::rt_guard::forbid_alloc(|| rack.process(bus, b, rate));
            assert_eq!(heap, 0, "kind {kind} on bus {bus} allocated");
        });
        figures.push((label, figure));
    }
    figures
}

#[test]
fn sampler_filter_and_every_sweep_ramp_their_coefficients() {
    // #173: SWEEP on every route, and the sampler's FILTER, took each 8-bit step's
    // coefficients at once, as the reference render (`Cfx::process`, PAD FX) still does; the
    // decks' and the master's FILTER already moved them over the step. A ramped route's turn
    // stands out at least 3 dB less than the reference's. (The deck FILTER's gentler knob
    // takes another path through the cutoffs, so it is only shown. SWEEP's steps show at the
    // top of PARAM, FILTER's at any.)
    let mut loud = Vec::new();
    for (kind, name, param, routes) in [
        (0u8, "FILTER", 0.5, &["master", "sampler"][..]),
        (7u8, "SWEEP", 1.0, &["deck", "master", "sampler"][..]),
    ] {
        let figures = color_turn_routes(kind, 0.5, param);
        let stepped = figures[0].1;
        println!(
            "{name}: {}",
            figures
                .iter()
                .map(|(l, v)| format!("{l} {v:+.2} dB"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for &(label, v) in &figures[1..] {
            if routes.contains(&label) && v > stepped - 3.0 {
                loud.push(format!("{name} on the {label}: the turn stands out {v:+.1} dB, the stepped reference {stepped:+.1} dB"));
            }
        }
    }
    assert!(loud.is_empty(), "{}", loud.join("\n"));
}

/// The largest step crest (dB) over frames `from..to`, as the FX sound report measures clicks:
/// each step between adjacent samples against the RMS of the steps within 2.5 ms on either
/// side, both channels. A clean sine reads about 3 dB, a gain that steps on one sample more.
fn step_crest_db(x: &[f32], from: usize, to: usize) -> f64 {
    const HALF: usize = 120;
    let frames = x.len() / 2;
    let mut worst = f64::MIN;
    for c in 0..2 {
        let d: Vec<f64> = (0..frames)
            .map(|i| {
                if i == 0 {
                    0.0
                } else {
                    f64::from(x[i * 2 + c]) - f64::from(x[(i - 1) * 2 + c])
                }
            })
            .collect();
        let mut energy = vec![0.0];
        for v in &d {
            energy.push(energy.last().unwrap() + v * v);
        }
        for i in from.max(1)..to.min(frames) {
            let (a, b) = (i.saturating_sub(HALF).max(1), (i + HALF + 1).min(frames));
            let rms = ((energy[b] - energy[a]) / (b - a) as f64).sqrt();
            if rms > 1e-9 {
                worst = worst.max(20.0 * (d[i].abs() / rms).log10());
            }
        }
    }
    worst
}

/// Notes of a 2 kHz tone through GATE COMP on a deck, one every 200 ms: each opens over a 2 ms
/// raised cosine (the input itself has no step) to 0.5, then decays over `decay_ms`. Returns
/// the output's step crest from the second second on (dB), and the input's.
fn gate_comp_notes(color: f32, param: f32, parity: bool, decay_ms: f64) -> (f64, f64) {
    let rate = 48_000usize;
    let period = rate / 5;
    let edge = rate / 500;
    let total = 3 * rate;
    let input: Vec<f32> = (0..total)
        .flat_map(|i| {
            let k = i % period;
            let env = if k < edge {
                0.25 - 0.25 * (std::f64::consts::PI * k as f64 / edge as f64).cos()
            } else {
                0.5 * (-((k - edge) as f64) / (decay_ms * 0.001 * rate as f64)).exp()
            };
            let v = env * (std::f64::consts::TAU * 2000.0 * i as f64 / rate as f64).sin();
            [v as f32, (0.9 * v) as f32]
        })
        .collect();
    let mut deck = crate::cfx::Cfx::new();
    deck.set_gate_parity(parity);
    let mut out = input.clone();
    for block in out.chunks_mut(512) {
        deck.process_live(8, color, param, block, rate as u32);
    }
    assert!(out.iter().all(|v| v.is_finite()));
    (
        step_crest_db(&out, rate, total),
        step_crest_db(&input, rate, total),
    )
}

#[test]
fn gate_comp_gate_opens_without_a_step_on_the_live_routes() {
    // #173: GATE COMP's gate opened on one sample (the high band's open rate is 1), so each
    // note that reopened it stepped. Without rekordbox parity the opening eases over about
    // 0.67 ms. 2 kHz notes decaying over 40 ms, COLOR fully left (the most gate), PARAM at
    // the centre.
    let (off, dry) = gate_comp_notes(0.0, 0.5, false, 40.0);
    let (on, _) = gate_comp_notes(0.0, 0.5, true, 40.0);
    println!("GATE COMP gate: step crest {off:.2} dB with parity off, {on:.2} dB with parity on (the notes {dry:.2} dB)");
    assert!(
        on >= off + 3.0,
        "the measure no longer sees rekordbox's step: parity {on:.1} dB, off {off:.1} dB"
    );
    assert!(
        off <= dry + 3.0,
        "the gate still steps without parity: {off:.1} dB (the notes {dry:.1} dB)"
    );
}
