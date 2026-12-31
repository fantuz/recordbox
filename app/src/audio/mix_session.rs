//! A four-deck performance through the live render path, without opening an
//! audio device or a library. Replay each move with and without master FX.
use super::*;
use crate::audio::live_fx_controls::{Handled, Knobs};
use crate::deck::Jog;
use crate::fx::live::{Route, MAIL};
use crate::fx::{Kind, LiveDepthLimit, PadSet, SlotParams, UnitParams, MASTER};
use crate::recorder;
use std::io::Write;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

// A 32 ms hand movement is an exact number of 128- and 512-frame periods.
const STEP: usize = 1_536;
const ROUND: usize = 256;
const ROUNDS: usize = if cfg!(debug_assertions) { 1 } else { 3 };

// Cut the app's original demo material into stereo slices. The timing
// patterns and pitch content are independent, unlike four tempo changes
// applied to the same four-on-the-floor rhythm.
fn recut(i: usize, sr: u32, source: &[f32]) -> Vec<f32> {
    let (bpm, swing, pattern) = match i {
        0 => (76.0, 0.62, [0, 5, 1, 4, 6, 0, 3, 5]), // swung eighths
        1 => (96.0, 0.50, [0, 5, 2, 0, 7, 1, 2, 3]), // broken backbeat
        2 => (140.0, 0.50, [0, 3, 5, 7, 2, 3, 5, 7]), // half time
        _ => (174.0, 0.50, [0, 3, 2, 0, 1, 0, 2, 5]), // fast breaks
    };
    let rate = sr as f64;
    let eighth = 30.0 * rate / crate::demo::DEMOS[i].bpm;
    let mut dst = Vec::with_capacity(source.len());
    let mut end = 0.0_f64;
    for step in 0usize.. {
        let drift = if i == 1 {
            4.0 * (end / rate).sin()
        } else {
            0.0
        };
        let share = if step % 2 == 0 { swing } else { 1.0 - swing };
        end += 60.0 * rate * share / (bpm + drift);
        let count = (end.round() as usize).min(source.len() / 2) - dst.len() / 2;
        let start = ((pattern[step % 8] + 8 * ((step / 8) % 4)) as f64 * eighth) as usize;
        for f in 0..count {
            // 2 ms tapers prevent the fixture itself clicking at slice edges.
            let env = (f.min(count - 1 - f) as f32 / (0.002 * sr as f32)).min(1.);
            let v = source[2 * (start + f)] * env;
            let pan = if step % 2 == 0 { 0.66 } else { 1.0 };
            dst.extend([v * pan, v * (1.66 - pan)]);
        }
        if dst.len() == source.len() {
            break;
        }
    }
    dst
}

fn tracks(varied: bool) -> Vec<Arc<Decoded>> {
    crate::demo::DEMOS
        .into_iter()
        .enumerate()
        .map(|(i, mut spec)| {
            let sr = [44_100, RATE][i % 2];
            spec.bars = if ROUNDS == 1 { 8 } else { 18 };
            let mut samples = crate::demo::synth(&spec, sr);
            if varied {
                samples = recut(i, sr, &samples);
            }
            for x in &mut samples {
                *x *= 0.38;
            }
            Arc::new(Decoded {
                sr,
                raw_frames: samples.len() / 2,
                samples,
                damaged: 0,
                truncated: false,
            })
        })
        .collect()
}

fn deck(i: usize, audio: &Arc<Decoded>) -> Mutex<PlayState> {
    let mut s = PlayState {
        audio: Some(audio.clone()),
        deck_no: i as u8,
        pos: 2.0 * f64::from(audio.sr),
        playing: true,
        volume: 0.75,
        gain: 1.0,
        trim: 1.0,
        ch_fader: 1.0,
        fader: 1.0,
        smooth: true,
        strip: 1,
        cue_gain: if i == 1 { 0.4 } else { 0.0 },
        tempo: [1.04, 0.94, 1.0, 0.97][i],
        master_tempo: i == 1,
        loop_range: (i == 2).then_some((2.0, 2.0 + 240.0 / 140.0)),
        cfx_kind: 1,
        cfx_color: 0.5,
        cfx_param: 0.6,
        eq_on: true,
        eq_pos: [0.5; 3],
        eq_gain: [1.0; 3],
        ..Default::default()
    };
    s.dk.route = 1 + i as u8 % 2;
    s.dk.start_ms = 45.0;
    s.dk.stop_ms = 24.0;
    Mutex::new(s)
}

pub(super) fn effects(settings: [UnitParams; 2], rate: u32) {
    let route = Route {
        settings,
        enabled: true,
        performance: true,
        color: [(0, 0.5, 0.5); 2],
        release: None,
        master_bpm: 120.0,
        pads: [PadSet::NONE; 4],
        pad_bpm: [120.0; 4],
        pad_quantize: [false; 4],
        merge: None,
        cancel: [0; 2],
        absorbed: Handled::default(),
    };
    assert!(MAIL
        .submit(route, None, [false; 4], false, rate, Default::default())
        .is_ok_and(|r| r.complete && r.reduced.is_none()));
}

fn automate(states: &[Arc<Mutex<PlayState>>], tick: usize) {
    let x = match tick {
        0..64 => tick as f32 / 64.0,
        64..128 => 1.0 - (tick % 2) as f32,
        128..192 => (tick - 128) as f32 / 64.0,
        _ => (256 - tick) as f32 / 64.0,
    };
    let (a, b) = routed_crossfader_gains(x, None, 1);
    // Leave 384 ms of clear space for the echo return after the fade.
    let fade = ((tick as f32 - 216.0).abs() - 8.0).clamp(0.0, 16.0) / 16.0;
    for (i, state) in states.iter().enumerate() {
        let mut s = state.lock();
        s.dk.xf = [a, b];
        let sweep = ((tick + 16 * i) % 64) as f32 / 32.0;
        let sweep = (1.0 - sweep).abs();
        s.cfx_color = 0.32 + 0.36 * sweep;
        s.eq_pos[0] = 0.2 + 0.3 * sweep;
        s.eq_gain[0] = sweep;
        let level = if i < 2 { 1.0 } else { 0.55 + 0.35 * sweep };
        s.ch_fader = crate::mixer::channel_fader_gain(level * fade, 1);
    }
}

fn peak(samples: &[f32]) -> f32 {
    assert!(samples.iter().all(|x| x.is_finite()));
    samples.iter().map(|x| x.abs()).fold(0., f32::max)
}

struct Take {
    cue: Vec<f32>,
    master: Vec<f32>,
    rec: Vec<f32>,
}

#[cfg(any(
    all(windows, feature = "directml"),
    all(target_os = "linux", feature = "vulkan")
))]
#[path = "mix_endurance.rs"]
mod endurance;

fn prepare_fx() -> [UnitParams; 2] {
    let mut units = [UnitParams::new(); 2];
    units[0].assign[MASTER] = true;
    units[0].live_depth = Some(LiveDepthLimit::Full);
    units[0].quantize.fill(false);
    units[0].single = false;
    for (slot, kind) in units[0].slots.iter_mut().zip([Kind::Echo, Kind::Reverb]) {
        *slot = SlotParams {
            on: false,
            level: 0.35,
            time_ms: Some(125.),
            ..SlotParams::new(kind)
        };
    }
    // Prepare both takes alike. Deliver on/off and depth changes as the UI does.
    effects(units, RATE);
    units
}

fn motion(
    states: &[Arc<Mutex<PlayState>>],
    units: &mut [UnitParams; 2],
    n: usize,
    wet: bool,
) -> (f64, f64) {
    if n > 0 && n % (ROUND * ROUNDS) == 0 {
        for s in states {
            let mut s = s.lock();
            let rate = s.audio.as_ref().unwrap().sr;
            s.pos = 2.0 * f64::from(rate);
        }
    }
    let tick = n % ROUND;
    automate(states, tick);
    if wet {
        if matches!(tick, 16 | 224) {
            for slot in &mut units[0].slots[..2] {
                slot.on = tick == 16;
            }
            effects(*units, RATE);
        }
        if (16..192).contains(&tick) {
            units[0].slots[0].level = 0.45 + 0.25 * (tick % 32) as f32 / 32.;
            assert!(MAIL.knobs(Knobs::read(units), None, Handled::default()));
        }
    }
    let mut s = states[1].lock();
    let sign = if tick % 2 == 0 { 1.0 } else { -1.0 };
    let travel = sign * if tick % 4 < 2 { 97.25 } else { 913.5 };
    let start = s.pos;
    let counted = (64..128).contains(&tick);
    s.dk.jog_left = counted.then_some(travel);
    s.dk.jog = match tick {
        64..128 => Jog::Speed(sign * 1.6),
        128..158 => Jog::Speed(sign * 2.75),
        158..160 => Jog::Touch,
        _ => Jog::None,
    };
    drop(s);
    (start, travel)
}

fn verify_motion(states: &[Arc<Mutex<PlayState>>], n: usize, start: f64, travel: f64) {
    let tick = n % ROUND;
    let s = states[1].lock();
    if (64..128).contains(&tick) {
        assert_eq!(s.dk.jog_left, Some(0.0));
        assert_eq!(s.dk.jog, Jog::Speed(0.));
        assert!(
            (s.pos - start - travel).abs() < 1e-5,
            "scratch drift at {n}"
        );
    } else if (128..158).contains(&tick) {
        assert!(
            (s.pos - start) * travel.signum() > STEP as f64,
            "lost reversal at {n}"
        );
    }
    if (64..158).contains(&tick) {
        assert!(!s.dsp.st.active);
    }
    if matches!(tick, 63 | 164) {
        assert!(s.dsp.st.active && s.pos > start, "key lock at {n}");
    }
}

fn check_faults() {
    assert_eq!(AUDIO_DROPPED.load(Relaxed), 0);
    assert_eq!(SOURCE_PANICS.load(Relaxed), 0);
    assert_eq!(MASTER_NONFINITE_SAMPLES.load(Relaxed), 0);
    assert_eq!(RACK_LOCK_TIMEOUTS.load(Relaxed), 0);
    assert_eq!(crate::fx_health::FX_PANICS.load(Relaxed), 0);
    assert_eq!(recorder::engine().dropped.load(Relaxed), 0);
    assert_eq!(SOURCE_FAULTS.load(Relaxed), 0);
    assert_eq!(crate::fx_health::RACK_HEALTH.quarantined(), 0);
    assert_eq!(recorder::engine().ring.len(), 0);
}

fn play(tracks: &[Arc<Decoded>], block: usize, wet: bool) -> Take {
    let states: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, a)| Arc::new(deck(i, a)))
        .collect();
    if crate::fx::RACK.lock().take().is_some() {
        MAIL.repaired(None);
    }
    let mut stream = level_stream();
    let mut gain = MasterGain::for_stream();
    // Switching the source twice also resets the previous take's limiter.
    recorder::arm_test_source(true);
    recorder::arm_level_test();
    let mut units = prepare_fx();
    let mut out = vec![0.; block * 2];
    let mut cue = out.clone();
    let mut rec = out.clone();
    let mut render = |out: &mut [f32], cue: &mut [f32], rec: &mut [f32]| {
        let start = Instant::now();
        let ((), heap) = forbid_alloc(|| {
            render_cue(
                &states,
                out,
                cue,
                2,
                RATE,
                &mut stream,
                None,
                &mut gain,
                None,
            );
        });
        let elapsed = start.elapsed().as_nanos() as u64;
        assert_eq!(recorder::engine().ring.pop(rec), rec.len());
        (heap, elapsed)
    };
    for _ in 0..4 * STEP / block {
        render(&mut out, &mut cue, &mut rec);
    }
    assert!(MAIL.status().is_some());

    let mut take = Take {
        cue: vec![],
        master: vec![],
        rec: vec![],
    };
    let mut ns = Vec::new();
    // Keep just the matched dry/wet passes in memory. Continue the short
    // buffer run in the same stream for five minutes of music in release.
    let rounds = if wet && block == 128 && !cfg!(debug_assertions) {
        37
    } else {
        ROUNDS
    };
    let mut tail = 0.0_f32;
    let mut jump = 0.0_f32;
    let mut last = [0.0_f32; 2];
    for n in 0..ROUND * rounds {
        let (start, travel) = motion(&states, &mut units, n, wet);
        let tick = n % ROUND;
        let mut live = 0.0_f32;
        let mut recording = 0.0_f32;
        for _ in 0..STEP / block {
            let (heap, elapsed) = render(&mut out, &mut cue, &mut rec);
            assert_eq!(heap, 0, "heap calls at {n}, block={block}, wet={wet}");
            ns.push(elapsed);
            live = live.max(peak(&out));
            recording = recording.max(peak(&rec));
            assert!(live <= 1.001 && peak(&cue) <= 1.001 && recording <= 1.001);
            for frame in out.chunks_exact(2) {
                for ch in 0..2 {
                    jump = jump.max((frame[ch] - last[ch]).abs());
                    last[ch] = frame[ch];
                }
            }
            if n < ROUND * ROUNDS {
                take.master.extend_from_slice(&out);
                take.cue.extend_from_slice(&cue);
                take.rec.extend_from_slice(&rec);
            }
        }
        if !(192..240).contains(&tick) {
            assert!(
                live > 1e-6 && recording > 1e-6,
                "unexpected 32 ms silence at {n}"
            );
        }
        if tick == 211 {
            tail = 0.0;
        }
        if (212..220).contains(&tick) {
            tail = tail.max(recording);
        }
        if tick == 220 {
            if wet {
                assert!(tail > 1e-5, "missing tail at {n}: {tail}");
            } else {
                assert!(tail < 1e-5, "dry leak at {n}: {tail}");
            }
        }
        verify_motion(&states, n, start, travel);
    }
    assert!(states.iter().all(|s| s.lock().playing));
    ns.sort_unstable();
    let budget = block as u64 * 1_000_000_000 / u64::from(RATE);
    let late = ns.iter().filter(|&&t| t > budget).count();
    let master = peak(&take.master);
    let phones = peak(&take.cue);
    let recorded = peak(&take.rec);
    assert!(
        master > 0.01 && master <= 1.001 && phones > 0.01 && phones <= 1.001 && recorded > 0.01
    );
    println!("MIX_SESSION block={block} wet={wet} periods={} budget_us={} p50_us={} p99_us={} max_us={} over_budget={late} master={master:.4} cue={phones:.4} rec={recorded:.4} rounds={rounds} tail={tail:.6} max_step={jump:.4}",
        ns.len(), budget/1000,ns[ns.len()/2]/1000,ns[ns.len()*99/100]/1000,ns.last().unwrap()/1000);
    take
}

fn run_session() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    for block in [512, 128] {
        let tracks = tracks(block == 128);
        let dry = play(&tracks, block, false);
        let wet = play(&tracks, block, true);
        assert!(
            dry.cue == wet.cue,
            "master FX reached the headphone pre-fader tap"
        );
        for (a, b) in [(&dry.master, &wet.master), (&dry.rec, &wet.rec)] {
            // The first 512 ms precedes the first switch. Compare the whole
            // run in short windows, allowing for deliberate cuts and tails.
            assert!(a[..16 * STEP * 2] == b[..16 * STEP * 2]);
            for (n, (d, w)) in a
                .chunks_exact(2 * STEP)
                .zip(b.chunks_exact(2 * STEP))
                .enumerate()
            {
                let tick = n % ROUND;
                if tick == 216 {
                    assert!(peak(d) < 1e-5 && peak(w) > 1e-6, "tail at {n}");
                }
            }
        }
    }
    check_faults();
}

#[test]
fn four_deck_mix_session() {
    // The recorder, live controls and fault counters are process-wide.
    const CHILD: &str = "RECORDBOX_TEST_MIX_SESSION_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return run_session();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "audio::realtime_tests::mix_session::four_deck_mix_session",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in stdout.lines().filter(|s| s.contains("MIX_SESSION ")) {
        writeln!(std::io::stdout().lock(), "{line}").unwrap();
    }
}
