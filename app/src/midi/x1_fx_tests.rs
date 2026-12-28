//! #107. Drive the stock X1 map through the hub and render its normalized
//! positions offline. The USB variant also exercises the 12-bit report decoder.
use super::{registry, Act, Device, Hub, MidiMap, UiEvent};
use crate::fx::{self, LiveDepthLimit, PadSet, UnitParams};
use parking_lot::Mutex;

#[test]
fn x1_profile_turns_drive_the_live_delay_and_filter_sweep() {
    let name = "Traktor Kontrol X1";
    let csv = include_bytes!("profiles/Traktor Kontrol X1.csv");
    let map = MidiMap::load(name, Some(csv), None).unwrap();
    let device = Device::mapped(name, "test".into(), map, false, None);
    check_sweep(false, |hub, index, raw| {
        let packet = [0xb0, 0x40 + index as u8, (raw >> 5) as u8];
        hub.input_message(&device, packet, 0.0, 0, 0);
    });
}

pub(super) fn check_sweep(native: bool, mut turn: impl FnMut(&Hub, usize, u16)) {
    let (hub, events) = Hub::new(Default::default(), Default::default(), true);
    hub.routing.lock().performance = true;
    let mut position = |index, raw, action| {
        turn(&hub, index, raw);
        let Ok(UiEvent::Control { tag, val, .. }) = events.try_recv() else {
            panic!("missing X1 knob {index} at {raw}");
        };
        assert_eq!(registry().get(tag).unwrap().act, action);
        assert!(events.is_empty(), "one control per change");
        val.unit().expect("absolute X1 position")
    };
    // The first three stops are the same in both encodings. 1547 has
    // fine detail that would be lost if the USB path used only its CC byte.
    let levels = [1024, 2048, 4095, 0, 4095, 1547, 35, 4095, 0]
        .map(|raw| position(6, raw, Act::FxLevel(0, 0)));
    assert_eq!(&levels[..3], &[0.25, 0.5, 1.0]);
    assert_eq!(levels[5], if native { 1547.0 / 4096.0 } else { 0.375 });
    let colors =
        [2048, 0, 4095, 1024, 3072, 0, 4095, 2048].map(|raw| position(4, raw, Act::CfxColor(0)));
    assert_eq!(&colors[..3], &[0.5, 0.0, 1.0]);
    for (rate, block) in [(48_000, 64), (96_000, 257)] {
        check_delay(rate, block, &levels);
        check_filter(rate, block, &colors);
    }
}

fn rms_peak(samples: &[f32]) -> [f32; 2] {
    assert!(samples.iter().all(|s| s.is_finite()));
    let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
    [rms, samples.iter().map(|v| v.abs()).fold(0.0, f32::max)]
}

fn check_delay(rate: u32, block: usize, levels: &[f32]) {
    let ms = rate as usize / 1000;
    let mut settings = UnitParams::new();
    settings.assign[0] = true;
    settings.slots[0] = fx::SlotParams::new(fx::Kind::Delay);
    settings.slots[0].on = true;
    settings.slots[0].time_ms = Some(25.0);
    let shared = Mutex::new(None);
    let mut rack = fx::lock_prepared_at(
        &shared,
        [settings, UnitParams::new()],
        [false; 4],
        [PadSet::NONE; 4],
        false,
        false,
        rate,
    );
    rack.enabled = true;
    rack.units[0].params = settings;
    // One 10 ms stereo burst, isolated from DELAY's single repeat. Separate
    // dry and wet windows make the check independent of the ECHO decay law.
    let mut burst = vec![0.0; 2 * 50 * ms];
    for (i, frame) in burst[2 * 5 * ms..2 * 15 * ms]
        .chunks_exact_mut(2)
        .enumerate()
    {
        let phase = std::f32::consts::TAU * 400.0 * i as f32 / rate as f32;
        frame.copy_from_slice(&[0.2 * phase.sin(), 0.1 * (2.0 * phase).sin()]);
    }
    let dry = rms_peak(&burst[..2 * 20 * ms]);
    for (limit, ceiling) in [
        (LiveDepthLimit::Quarter, 0.25),
        (LiveDepthLimit::Half, 0.5),
        (LiveDepthLimit::Full, 1.0),
    ] {
        rack.units[0].params.live_depth = Some(limit);
        // Multi DELAY wet mix at these stops is 1/3, 2/3, 1. The live
        // quadratic blend then scales it by 1/16, 1/4, 1 respectively.
        for (&level, gain) in levels.iter().zip([1.0 / 48.0, 1.0 / 6.0, 1.0]) {
            rack.units[0].params.slots[0].level = level;
            let mut audio = burst.clone();
            for chunk in audio.chunks_mut(2 * block) {
                rack.process(0, chunk, rate);
            }
            assert_eq!(&audio[..2 * 20 * ms], &burst[..2 * 20 * ms]);
            let wet = rms_peak(&audio[2 * 25 * ms..2 * 45 * ms]);
            println!(
                "X1 DELAY {rate} Hz {limit:?} level {level} [RMS, peak] dry {dry:?}, wet {wet:?}"
            );
            for (w, d) in wet.into_iter().zip(dry) {
                assert!(
                    (w / d - gain * ceiling).abs() < 0.0005,
                    "{rate} Hz {limit:?} level {level} dry {dry:?}, wet {wet:?}"
                );
            }
        }
        // Constant input isolates zipper noise. Let the line fill, then
        // turn every 10 ms as requested by the X1's analog report mode.
        let mut steady = vec![0.2; 2 * 50 * ms];
        for chunk in steady.chunks_mut(2 * block) {
            rack.process(0, chunk, rate);
        }
        let mut last = [steady[steady.len() - 2], steady[steady.len() - 1]];
        for &level in levels {
            rack.units[0].params.slots[0].level = level;
            let mut step = vec![0.2; 2 * 10 * ms];
            for chunk in step.chunks_mut(2 * block) {
                rack.process(0, chunk, rate);
            }
            for pair in step.chunks_exact(2) {
                for ch in 0..2 {
                    // Two simultaneous gain ramps over about 3.33 ms.
                    assert!(
                        (pair[ch] - last[ch]).abs() < 0.45 / (3 * ms) as f32,
                        "{rate} Hz {limit:?} level {level} step {last:?} to {pair:?}"
                    );
                }
                last.copy_from_slice(pair);
            }
            if level == 0.0 {
                assert_eq!(last, [0.2; 2], "zero LEVEL must restore dry audio");
            }
        }
        // Flush the previous constant input before measuring the next burst.
        for chunk in vec![0.0; 2 * 50 * ms].chunks_mut(2 * block) {
            rack.process(0, chunk, rate);
        }
    }
}

fn check_filter(rate: u32, block: usize, colors: &[f32]) {
    let mut filter = crate::cfx::Cfx::new();
    let mut last = [0.0; 2];
    // Five complete cycles keep the test carrier continuous between turns.
    let dry: Vec<_> = (0..rate / 100)
        .flat_map(|i| {
            let phase = std::f32::consts::TAU * 500.0 * i as f32 / rate as f32;
            [0.1 * phase.sin(), 0.08 * (2.0 * phase).sin()]
        })
        .collect();
    for &color in colors {
        let mut wet = dry.clone();
        for chunk in wet.chunks_mut(2 * block) {
            filter.process_live(0, color, 0.5, chunk, rate);
        }
        for pair in wet.chunks_exact(2) {
            for ch in 0..2 {
                assert!(
                    pair[ch].abs() < 0.45 && (pair[ch] - last[ch]).abs() < 0.09,
                    "{rate} Hz COLOR {color} step {last:?} to {pair:?}"
                );
            }
            last.copy_from_slice(pair);
        }
    }
    // The 10 ms reversals above check continuity. The filter slews one
    // position per 0.333 ms, so a full 255-step traversal takes about 85 ms.
    // Hold both actual X1 endpoints through the glide and measure the last
    // 10 ms of a continuous 160 ms carrier, well beyond the gain ramp.
    let [reference, _] = rms_peak(&dry);
    for &endpoint in &colors[1..=2] {
        let mut held = dry.repeat(16);
        for chunk in held.chunks_mut(2 * block) {
            filter.process_live(0, endpoint, 0.5, chunk, rate);
        }
        let [settled, _] = rms_peak(&held[held.len() - dry.len()..]);
        assert!(
            settled < reference * 0.1,
            "{rate} Hz COLOR {endpoint} did not attenuate the carrier: {settled} vs {reference}"
        );
    }
    let mut settle = vec![0.1; rate as usize / 2];
    filter.process_live(0, *colors.last().unwrap(), 0.5, &mut settle, rate);
    assert_eq!(
        &settle[settle.len() - 16..],
        &[0.1; 16],
        "center must restore dry audio"
    );
}
