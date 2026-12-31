//! The largest music transient can conceal a one-frame click. Replay a slow
//! quadrature tone through the actual stereo master, including block joins.
use super::*;
use crate::deck::Jog;
use crate::fx::live::MAIL;
use crate::fx::{Kind, LiveDepthLimit, SlotParams, UnitParams, MASTER};
use std::io::Write;

const SOURCE_RATE: u32 = 44_100;

fn tone() -> Arc<Decoded> {
    // At a stop at least one channel is >= 0.2 / sqrt(2) in magnitude.
    // Even a 2.75x reversal moves at most 0.004 per frame at 44.1 kHz.
    let samples: Vec<_> = (0..SOURCE_RATE * 3)
        .flat_map(|i| {
            let phase = std::f64::consts::TAU * 43.0 * f64::from(i) / f64::from(SOURCE_RATE);
            [phase.sin() as f32 * 0.2, phase.cos() as f32 * 0.2]
        })
        .collect();
    Arc::new(Decoded {
        sr: SOURCE_RATE,
        raw_frames: samples.len() / 2,
        samples,
        damaged: 0,
        truncated: false,
    })
}

#[derive(Debug)]
struct Edge {
    step: f32,
    curvature: f32,
}

fn measure(stereo: &[f32]) -> Edge {
    assert!(stereo.len() >= 6 && stereo.iter().all(|x| x.is_finite()));
    // Advance one sample at a time, comparing only same-channel samples.
    Edge {
        step: stereo
            .windows(3)
            .map(|w| (w[2] - w[0]).abs())
            .fold(0., f32::max),
        curvature: stereo
            .windows(5)
            .map(|w| (w[4] - 2. * w[2] + w[0]).abs())
            .fold(0., f32::max),
    }
}

impl Edge {
    fn click(&self) -> bool {
        // 10% of this probe's peak. Allow the 1 ms fade and a change
        // of direction, but catch both a step and a briefer impulse.
        self.step > 0.02 || self.curvature > 0.02
    }
}

struct Mixer {
    state: Arc<Mutex<PlayState>>,
    gain: MasterGain,
    stream: StreamDecks,
    rate: u32,
    block: usize,
}

impl Mixer {
    fn new(source: &Arc<Decoded>, rate: u32, block: usize, playing: bool, smooth: bool) -> Self {
        if crate::fx::RACK.lock().take().is_some() {
            MAIL.repaired(None);
        }
        let state = Arc::new(Mutex::new(PlayState {
            audio: Some(source.clone()),
            pos: f64::from(source.sr),
            playing,
            smooth,
            gain: 1.,
            volume: 1.,
            trim: 1.,
            tempo: 1.,
            ch_fader: 1.,
            fader: 1.,
            ..Default::default()
        }));
        let mut m = Self {
            state,
            gain: MasterGain::for_stream(),
            stream: level_stream(),
            rate,
            block,
        };
        m.render(8, &mut Vec::new());
        m
    }

    fn render(&mut self, blocks: usize, capture: &mut Vec<f32>) {
        let mut cue = vec![0.; self.block * 2];
        let start = capture.len();
        capture.resize(start + blocks * cue.len(), 0.);
        for out in capture[start..].chunks_exact_mut(cue.len()) {
            render_cue(
                std::slice::from_ref(&self.state),
                out,
                &mut cue,
                2,
                self.rate,
                &mut self.stream,
                None,
                &mut self.gain,
                None,
            );
        }
    }

    fn hand(&self, jog: Jog, travel: Option<f64>) {
        let mut s = self.state.lock();
        s.dk.jog = jog;
        s.dk.jog_left = travel;
    }
}

fn jog(source: &Arc<Decoded>, rate: u32, block: usize, playing: bool, smooth: bool) -> Edge {
    let mut m = Mixer::new(source, rate, block, playing, smooth);
    let mut audio = vec![];
    m.render(1, &mut audio);
    // One movement ends on the last sample of a period, one part-way
    // through. Also release immediately at a boundary on a paused deck.
    for (speed, offset, release) in [(1.6, -0.25, false), (-1.8, 7.25, false), (1.6, -0.25, true)] {
        let travel = (2. * block as f64 + offset) * speed * f64::from(source.sr) / f64::from(rate);
        let end = m.state.lock().pos + travel;
        m.hand(Jog::Speed(speed), Some(travel));
        m.render(if offset > 0. { 3 } else { 2 }, &mut audio);
        {
            let s = m.state.lock();
            assert_eq!(s.dk.jog_left, Some(0.));
            assert!((s.pos - end).abs() < 1e-6);
        }
        if release {
            m.hand(Jog::None, None);
        }
        m.render(4, &mut audio);
        let s = m.state.lock();
        if release && playing {
            assert!(s.pos > end);
        } else {
            assert!(
                (s.pos - end).abs() < 1e-6,
                "overshot counted position by {}",
                s.pos - end
            );
            assert!(audio[audio.len() - 2 * block..].iter().all(|x| *x == 0.0));
        }
    }
    assert!(audio.iter().any(|x| x.abs() > 0.1));
    measure(&audio)
}

fn reverse(source: &Arc<Decoded>, rate: u32, block: usize) -> Edge {
    let mut m = Mixer::new(source, rate, block, true, true);
    let mut audio = vec![];
    m.render(2, &mut audio);
    for jog in [
        Jog::Speed(2.75),
        Jog::Speed(-2.75),
        Jog::Speed(2.75),
        Jog::None,
    ] {
        let start = m.state.lock().pos;
        m.hand(jog, None);
        m.render(4, &mut audio);
        let forward = m.state.lock().pos > start;
        assert_eq!(forward, !matches!(jog,Jog::Speed(v) if v<0.));
    }
    measure(&audio)
}

fn switches(source: &Arc<Decoded>, rate: u32, block: usize) -> (Edge, Edge) {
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
    let mut capture = |enabled: bool| {
        let mut m = Mixer::new(source, rate, block, true, true);
        let mut signal = vec![];
        let mut split = 0;
        for (on, periods) in [
            (false, 8),
            (enabled, rate as usize / 3 / block),
            (false, rate as usize / 8 / block),
        ] {
            for slot in &mut units[0].slots[..2] {
                slot.on = on;
            }
            super::mix_session::effects(units, rate);
            split = signal.len();
            m.render(periods, &mut signal);
            let status = MAIL.status().unwrap();
            assert!(status.unit.slots[..2].iter().all(|slot| slot.on == on));
        }
        (signal, split)
    };
    let (dry, _) = capture(false);
    let (wet, at) = capture(true);
    // Prove that both the switch and delayed return reached the master.
    for r in [0..at, at..wet.len()] {
        assert!(wet[r.clone()]
            .iter()
            .zip(&dry[r])
            .any(|(a, b)| (a - b).abs() > 1e-5));
    }
    (measure(&wet[..at]), measure(&wet[at - 4..]))
}

fn run() {
    let _fp = crate::rt_fp::DenormalsFlushed::enter();
    let source = tone();
    let mut control = source.samples[..2048].to_vec();
    assert!(!measure(&control).click());
    // A one-frame spike in just the right channel at a block boundary.
    control[2 * 128 + 1] += 0.015;
    assert!(measure(&control).click());
    for rate in [44_100, 48_000, 96_000] {
        for block in [128, 512] {
            let reversal = reverse(&source, rate, block);
            let (on, off) = switches(&source, rate, block);
            assert!(
                !reversal.click() && !on.click() && !off.click(),
                "{rate}/{block} reversal={reversal:?} on={on:?} off={off:?}"
            );
            for playing in [false, true] {
                // The unsmoothed deck retains the hard cut to zero and
                // acts as a positive control using the same source and moves.
                let cut = jog(&source, rate, block, playing, false);
                let fixed = jog(&source, rate, block, playing, true);
                println!("CLICK_CHECK rate={rate} block={block} playing={playing} hard_step={:.6} smooth_step={:.6} smooth_d2={:.6} reverse_d2={:.6} fx_on_d2={:.6} fx_off_d2={:.6}",cut.step,fixed.step,fixed.curvature,reversal.curvature,on.curvature,off.curvature);
                assert!(cut.click() && cut.step > 0.1, "{cut:?}");
                assert!(!fixed.click(), "{fixed:?}");
            }
        }
    }
    assert_eq!(SOURCE_PANICS.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(
        crate::fx_health::FX_PANICS.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[test]
fn click_checks_at_jog_stops_reversals_and_fx_switches() {
    // Keep the real rack and mailbox isolated from unrelated tests.
    const CHILD: &str = "RECORDBOX_TEST_CLICK_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return run();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact","audio::realtime_tests::click_checks::click_checks_at_jog_stops_reversals_and_fx_switches","--nocapture"])
        .env(CHILD,"1").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for line in stdout.lines().filter(|s| s.contains("CLICK_CHECK ")) {
        writeln!(std::io::stdout().lock(), "{line}").unwrap();
    }
}
