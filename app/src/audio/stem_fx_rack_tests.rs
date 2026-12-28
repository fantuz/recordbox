//! End-to-end checks through the same deck, pad and master rack as playback.

use super::{render, Arc, Decoded, Mutex, PlayState};
use crate::fx::{lock_prepared_at, Kind, PadSet, SlotParams, UnitParams, MASTER, RACK};
use crate::stems::Stems;

const RATE: u32 = 44_100;
const DECK: usize = 1;
const FRAMES: usize = 32_768;

#[derive(Clone, Copy, Debug)]
enum Route {
    Dry,
    Beat(usize),
    Pad,
}

fn capture(route: Route, selected: [bool; 4]) -> Vec<f32> {
    // Two independent tones make a channel-wide effect or a source-order
    // mistake observable without a model, an audio device or a MIDI port.
    let n = FRAMES + 16;
    let mut samples = Vec::with_capacity(n * 2);
    let mut data = vec![0.0; n * 8];
    for i in 0..n {
        let t = i as f32 * std::f32::consts::TAU / RATE as f32;
        let vocal = 0.17 * (631.0 * t).sin();
        let drums = 0.13 * (173.0 * t).sin();
        samples.extend_from_slice(&[vocal, drums]);
        data[6 * n + i] = vocal; // vocals, left
        data[n + i] = drums; // drums, right
    }
    let audio = Decoded {
        sr: RATE,
        samples,
        raw_frames: n,
        damaged: 0,
        truncated: false,
    };
    let states: [Arc<Mutex<PlayState>>; 4] = std::array::from_fn(|i| {
        Arc::new(Mutex::new(PlayState {
            deck_no: i as u8,
            ..Default::default()
        }))
    });
    *states[DECK].lock() = PlayState {
        deck_no: DECK as u8,
        audio: Some(Arc::new(audio)),
        stems: Some(Arc::new(Stems { len: n, data })),
        stem_fx: selected,
        strip: 1,
        volume: 1.0,
        playing: true,
        ..Default::default()
    };

    // Reset all effect histories between renders. TRANS gates the signal at
    // 120 BPM without moving samples from one stereo side to the other.
    *RACK.lock() = None;
    if !matches!(route, Route::Dry) {
        let trans = SlotParams {
            on: true,
            level: 1.0,
            value: 1.0,
            ..SlotParams::new(Kind::Trans)
        };
        let mut unit = UnitParams::new();
        let mut pads = [false; 4];
        let mut sets = [PadSet::NONE; 4];
        if let Route::Beat(bus) = route {
            unit.assign[bus] = true;
            unit.single = true;
            unit.one = trans;
        } else {
            pads[DECK] = true;
            sets[DECK].beat = Some(trans);
        }
        let mut rack = lock_prepared_at(
            &RACK,
            [unit, UnitParams::new()],
            pads,
            sets,
            false,
            false,
            RATE,
        );
        rack.units[0].params = unit;
        rack.performance = true;
        rack.enabled = matches!(route, Route::Beat(_));
        rack.pad_set = sets;
        rack.pad_bpm[DECK] = 120.0;
        assert!(rack.active(), "{route:?}");
    }
    let mut out = vec![0.0; FRAMES * 2];
    // Warm up any thread-local tables. Neither the bypass buffer nor
    // effects may allocate, resize or free anything between callbacks.
    render(&states, &mut out[..512], 2, RATE);
    let ((), events) = crate::rt_guard::forbid_alloc(|| {
        for block in out[512..].chunks_mut(512) {
            render(&states, block, 2, RATE);
        }
    });
    assert_eq!(
        events, 0,
        "{route:?} {selected:?} allocated during playback"
    );
    assert!(out.iter().all(|v| v.is_finite()), "{route:?}");
    out
}

#[test]
fn flx10_part_routing_isolates_beat_and_pad_fx() {
    // RACK, recorder, limiter and FX health are process-global.
    const CHILD: &str = "RECORDBOX_TEST_FLX10_STEM_FX_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "audio::stem_fx_rack_tests::flx10_part_routing_isolates_beat_and_pad_fx",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }

    let dry = capture(Route::Dry, [true; 4]);
    let vocals = [false, false, false, true];
    let drums = [true, false, false, false];
    for route in [
        Route::Beat(DECK),
        Route::Pad,
        Route::Beat(MASTER),
        Route::Beat(0),
    ] {
        let all = capture(route, [true; 4]);
        // Allow the selector and the effect to settle, then check over a
        // complete gate period, across many callback boundaries.
        let indices = |side: usize| (4096 * 2 + side..all.len()).step_by(2);
        for side in 0..2 {
            let deviation: f32 = indices(side).map(|i| (all[i] - dry[i]).abs()).sum();
            if matches!(route, Route::Beat(0)) {
                assert!(
                    deviation < 0.01,
                    "assignment to another deck bled onto side {side}"
                );
            } else {
                assert!(deviation > 10.0, "{route:?} had no effect on side {side}");
                assert!(
                    indices(side).any(|i| all[i].abs() > 0.05),
                    "{route:?} silenced side {side}"
                );
            }
        }
        for (selection, selected_side) in [(vocals, 0), (drums, 1)] {
            let actual = capture(route, selection);
            for side in 0..2 {
                // Selected audio must match the actual wet reference, not
                // just differ from dry. Master FX act on the recombined mix.
                let wet = side == selected_side || matches!(route, Route::Beat(MASTER));
                let expected = if wet { &all } else { &dry };
                let error = indices(side)
                    .map(|i| (actual[i] - expected[i]).abs())
                    .fold(0.0, f32::max);
                assert!(
                    error < 1e-5,
                    "{route:?} {selection:?} side {side}, expected wet={wet}, error={error}"
                );
            }
        }
    }
}
