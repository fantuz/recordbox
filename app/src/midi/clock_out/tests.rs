//! MIDI clock output (#318): the schedule in simulated time, the master deck reading, the
//! port thread with fake outputs, and the clock thread's timing on this machine.

use super::*;

const SETTINGS: Settings = Settings {
    transport: true,
    offset_s: 0.0,
};

fn interval(bpm: f64) -> f64 {
    60.0 / (bpm * f64::from(PPQN))
}

fn deck(bpm: f64, phase: Option<f64>, playing: bool) -> Master {
    Master::Deck {
        bpm,
        phase,
        playing,
    }
}

/// A small deterministic generator for simulated wake-up delays.
struct Lcg(u64);

impl Lcg {
    fn unit(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[test]
fn the_schedule_does_not_drift_when_every_tick_runs_late() {
    let mut engine = Engine::new(0.0);
    let mut late = Lcg(7);
    let step = interval(128.0);
    let ticks = 100_000u32;
    for _ in 0..ticks {
        // Each tick runs up to 5 ms after its deadline, as a busy machine wakes a thread.
        let now = engine.deadline() + 0.005 * late.unit();
        engine.sent(now, deck(128.0, None, false), SETTINGS);
    }
    let ideal = f64::from(ticks) * step;
    assert!(
        (engine.deadline() - ideal).abs() < 1e-6,
        "after {ticks} late ticks the schedule is {:.6} s, the ideal {ideal:.6} s",
        engine.deadline()
    );
    assert_eq!(engine.ticks(), u64::from(ticks));
    assert_eq!(engine.restarts(), 0);
}

#[test]
fn a_late_tick_is_caught_up_and_a_stall_restarts_the_schedule() {
    let mut engine = Engine::new(0.0);
    let step = interval(120.0);
    engine.sent(0.05, deck(120.0, None, false), SETTINGS);
    // 50 ms late: the next tick keeps its own deadline (already due, so it goes at once).
    assert!((engine.deadline() - step).abs() < 1e-12);
    let stalled = engine.deadline() + 0.5;
    engine.sent(stalled, deck(120.0, None, false), SETTINGS);
    // Half a second behind: no burst of two dozen ticks, a new schedule from now.
    assert!((engine.deadline() - (stalled + step)).abs() < 1e-12);
    assert_eq!(engine.restarts(), 1);
}

#[test]
fn tempo_follows_the_master_from_the_next_tick_and_is_held_without_one() {
    let mut engine = Engine::new(0.0);
    let mut times = vec![engine.deadline()];
    let feed = |engine: &mut Engine, master: Master, times: &mut Vec<f64>| {
        let now = engine.deadline();
        engine.sent(now, master, SETTINGS);
        times.push(engine.deadline());
    };
    for _ in 0..48 {
        feed(&mut engine, deck(120.0, None, false), &mut times);
    }
    for _ in 0..48 {
        feed(&mut engine, deck(140.0, None, false), &mut times);
    }
    let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps[..48]
        .iter()
        .all(|g| (g - interval(120.0)).abs() < 1e-12));
    assert!(gaps[48..]
        .iter()
        .all(|g| (g - interval(140.0)).abs() < 1e-12));
    // No master, a busy lock or a deck without a grid hold the last tempo.
    for held in [
        Master::Absent,
        Master::Busy,
        deck(f64::NAN, None, true),
        deck(0.0, None, false),
    ] {
        engine.sent(engine.deadline(), held, SETTINGS);
        assert_eq!(engine.bpm(), 140.0, "{held:?}");
    }
    engine.sent(engine.deadline(), deck(500.0, None, false), SETTINGS);
    assert_eq!(engine.bpm(), MAX_BPM);
    engine.sent(engine.deadline(), deck(5.0, None, false), SETTINGS);
    assert_eq!(engine.bpm(), MIN_BPM);
    assert_eq!(Engine::new(0.0).bpm(), DEFAULT_BPM);
}

/// Drive an engine against a simulated master: stopped until `start`, then playing at `bpm`
/// from `phase0`, with `jump` beats added to its place from `jump_at` on. Returns each tick's
/// time and bytes and the largest correction seen.
struct Run {
    sent: Vec<(f64, Vec<u8>)>,
    max_correction: f64,
}

fn simulate(
    bpm: f64,
    start: f64,
    phase0: f64,
    jump: Option<(f64, f64)>,
    stop_at: Option<f64>,
    settings: Settings,
    seconds: f64,
) -> (Run, impl Fn(f64) -> f64) {
    let place = move |t: f64| {
        let shift = jump.filter(|(at, _)| t >= *at).map_or(0.0, |(_, by)| by);
        phase0 + (t - start) * bpm / 60.0 + shift
    };
    let mut engine = Engine::new(0.0);
    let mut run = Run {
        sent: vec![],
        max_correction: 0.0,
    };
    while engine.deadline() < seconds {
        let now = engine.deadline();
        run.sent.push((now, engine.due().to_vec()));
        let playing = now >= start && stop_at.is_none_or(|s| now < s);
        let master = if playing {
            deck(bpm, Some(place(now).rem_euclid(1.0)), true)
        } else {
            deck(bpm, None, false)
        };
        engine.sent(now, master, settings);
        run.max_correction = run.max_correction.max(engine.correction().abs());
    }
    (run, place)
}

fn with(run: &Run, byte: u8) -> Vec<usize> {
    (0..run.sent.len())
        .filter(|&i| run.sent[i].1.contains(&byte))
        .collect()
}

#[test]
fn start_lands_on_the_masters_next_beat_and_stop_follows_its_pause() {
    let (bpm, start, stop) = (120.0, 0.5137, 4.0);
    let (run, place) = simulate(bpm, start, 0.3, None, Some(stop), SETTINGS, 5.0);
    let starts = with(&run, START);
    assert_eq!(starts.len(), 1, "one Start");
    let (at, bytes) = &run.sent[starts[0]];
    assert_eq!(
        bytes.as_slice(),
        [START, TIMING_CLOCK],
        "Start before its clock"
    );
    // The deck started 0.3 beat into a beat: the next beat is 0.7 beat (0.35 s) later.
    let beat = start + 0.7 * 60.0 / bpm;
    assert!(
        (at - beat).abs() < 1e-9,
        "Start at {at:.6} s, beat at {beat:.6} s"
    );
    // Every 24th clock from Start falls on a beat of the master's.
    for k in 0..6 {
        let (t, _) = run.sent[starts[0] + 24 * k];
        let phase = place(t).rem_euclid(1.0);
        let off = phase.min(1.0 - phase);
        assert!(
            off < 1e-6,
            "beat {k}: the master is {phase:.6} into its beat"
        );
    }
    // The move onto the master's beats bends one interval, by at most half.
    let gaps: Vec<f64> = run.sent.windows(2).map(|w| w[1].0 - w[0].0).collect();
    let step = interval(bpm);
    assert!(gaps
        .iter()
        .all(|g| *g > 0.5 * step - 1e-12 && *g < 1.5 * step + 1e-12));
    assert_eq!(
        run.max_correction, 0.0,
        "nothing to correct on a steady master"
    );
    let stops = with(&run, STOP);
    assert_eq!(stops.len(), 1, "one Stop");
    let (at, bytes) = &run.sent[stops[0]];
    assert_eq!(bytes.as_slice(), [STOP, TIMING_CLOCK]);
    assert!(*at > stop && *at <= stop + 2.0 * step, "Stop at {at}");
    // The clock keeps the device's tempo after Stop.
    assert!(run.sent.last().unwrap().0 > stop + 0.5);
}

#[test]
fn a_deck_started_on_its_beat_starts_the_device_at_once_and_catches_up() {
    for offset in [0.0, 0.010] {
        let settings = Settings {
            transport: true,
            offset_s: offset,
        };
        let (bpm, start) = (128.0, 0.5137);
        let (run, place) = simulate(bpm, start, 0.0, None, None, settings, 12.0);
        let starts = with(&run, START);
        assert_eq!(starts.len(), 1);
        let step = interval(bpm);
        assert!(
            run.sent[starts[0]].0 <= start + 2.0 * step,
            "Start goes with the next tick"
        );
        assert!(run.max_correction <= PLL_LIMIT + 1e-12);
        assert!(run.max_correction > 0.0, "it had to catch up");
        // After 16 beats each beat clock is on the master's beat, `offset` later.
        let want = offset * bpm / 60.0;
        let settled = starts[0] + 24 * 16;
        for i in (settled..run.sent.len()).step_by(24) {
            let phase = place(run.sent[i].0).rem_euclid(1.0);
            let error = (phase - want + 0.5).rem_euclid(1.0) - 0.5;
            assert!(
                error.abs() < 0.006,
                "offset {offset}: beat clock {:.4} beat from target",
                error
            );
        }
    }
}

#[test]
fn phase_lock_pulls_the_clock_back_after_a_jump_within_its_limit() {
    let (bpm, start) = (128.0, 0.25);
    // A quarter-beat jump of the master (an unquantized cue) at 6 s.
    let (run, place) = simulate(bpm, start, 0.0, Some((6.0, 0.25)), None, SETTINGS, 20.0);
    assert!(run.max_correction <= PLL_LIMIT + 1e-12);
    let starts = with(&run, START);
    let error_at = |i: usize| {
        let phase = place(run.sent[i].0).rem_euclid(1.0);
        ((phase + 0.5).rem_euclid(1.0) - 0.5).abs()
    };
    let beats: Vec<usize> = (starts[0]..run.sent.len()).step_by(24).collect();
    let after_jump = beats.iter().position(|&i| run.sent[i].0 >= 6.0).unwrap();
    assert!(error_at(beats[after_jump]) > 0.15, "the jump is seen");
    let caught = beats
        .iter()
        .find(|&&i| run.sent[i].0 > 6.0 && error_at(i) < 0.006)
        .map(|&i| run.sent[i].0)
        .expect("caught up");
    // A quarter beat at 4 % of 128 BPM takes about three seconds.
    assert!(
        caught - 6.0 < 8.0,
        "caught up {:.1} s after the jump",
        caught - 6.0
    );
    assert!(beats
        .iter()
        .filter(|&&i| run.sent[i].0 > caught)
        .all(|&i| error_at(i) < 0.006));
}

#[test]
fn without_start_and_stop_the_device_gets_tempo_only() {
    let settings = Settings {
        transport: false,
        offset_s: 0.0,
    };
    let (run, _) = simulate(128.0, 0.5, 0.3, Some((3.0, 0.25)), None, settings, 6.0);
    assert!(run
        .sent
        .iter()
        .all(|(_, bytes)| bytes.as_slice() == [TIMING_CLOCK]));
    assert_eq!(run.max_correction, 0.0);
    let gaps: Vec<f64> = run.sent.windows(2).map(|w| w[1].0 - w[0].0).collect();
    assert!(gaps.iter().all(|g| (g - interval(128.0)).abs() < 1e-12));
}

#[test]
fn switching_start_and_stop_off_or_losing_the_master_sends_stop() {
    let cases: [fn(Master) -> (Master, Settings); 2] = [
        |_: Master| (Master::Absent, SETTINGS),
        |m: Master| {
            (
                m,
                Settings {
                    transport: false,
                    offset_s: 0.0,
                },
            )
        },
    ];
    for lose in cases {
        let mut engine = Engine::new(0.0);
        let playing = deck(120.0, None, true);
        engine.sent(engine.deadline(), playing, SETTINGS);
        assert_eq!(engine.due(), [START, TIMING_CLOCK]);
        engine.sent(engine.deadline(), playing, SETTINGS);
        assert!(engine.running());
        assert_eq!(engine.due(), [TIMING_CLOCK]);
        // A busy deck lock changes nothing.
        engine.sent(engine.deadline(), Master::Busy, SETTINGS);
        assert_eq!(engine.due(), [TIMING_CLOCK]);
        let (master, settings) = lose(playing);
        engine.sent(engine.deadline(), master, settings);
        assert_eq!(engine.due(), [STOP, TIMING_CLOCK]);
        assert!(!engine.running());
        engine.sent(engine.deadline(), master, settings);
        assert_eq!(engine.due(), [TIMING_CLOCK]);
    }
}

fn state_at(seconds: f64, grid: Vec<f64>) -> PlayState {
    let sr = 44_100u32;
    let mut state = PlayState::default();
    state.audio = Some(Arc::new(crate::audio::Decoded {
        sr,
        samples: vec![],
        raw_frames: 0,
        damaged: 0,
        truncated: false,
    }));
    state.pos = seconds * f64::from(sr);
    state.grid = Some(Arc::new(grid));
    state
}

#[test]
fn the_master_reading_is_the_rate_its_beats_pass_and_its_phase_only_while_it_plays() {
    // A 120 BPM grid; the playhead half-way through a beat.
    let grid: Vec<f64> = (0..64).map(|i| 0.2 + 0.5 * f64::from(i)).collect();
    let mut s = state_at(1.45, grid.clone());
    s.tempo = 1.06;
    s.bend = 0.01;
    let close = |m: Master, bpm: f64, phase: Option<f64>, playing: bool| match m {
        Master::Deck {
            bpm: b,
            phase: p,
            playing: on,
        } => {
            assert!((b - bpm).abs() < 1e-9, "{b} BPM, want {bpm}");
            assert_eq!(p.is_some(), phase.is_some());
            if let (Some(p), Some(w)) = (p, phase) {
                assert!((p - w).abs() < 1e-9, "phase {p}, want {w}");
            }
            assert_eq!(on, playing);
        }
        other => panic!("{other:?}"),
    };
    // Stopped: the tempo it will play at (TEMPO, not the nudge), no phase.
    close(read_deck(&s), 120.0 * 1.06, None, false);
    s.playing = true;
    close(read_deck(&s), 120.0 * 1.07, Some(0.5), true);
    // Scratching or playing backwards: TEMPO's rate, no phase; the transport still plays.
    s.dk.jog = crate::deck::Jog::Touch;
    close(read_deck(&s), 120.0 * 1.06, None, true);
    s.dk.jog = crate::deck::Jog::None;
    s.dk.reverse = true;
    close(read_deck(&s), 120.0 * 1.06, None, true);
    // No grid: no tempo; nothing loaded: no master.
    let mut bare = state_at(1.45, vec![0.2]);
    bare.playing = true;
    assert!(
        matches!(read_deck(&bare), Master::Deck { bpm, phase: None, playing: true } if bpm.is_nan())
    );
    assert_eq!(read_deck(&PlayState::default()), Master::Absent);
    // Before the first beat and after the last, the outer beats extend.
    let before = state_at(0.075, grid.clone());
    close(read_deck(&before), 120.0, None, false);
    let mut late = state_at(0.2 + 0.5 * 63.0 + 0.125, grid);
    late.playing = true;
    late.tempo = 1.0;
    close(read_deck(&late), 120.0, Some(0.25), true);
}

#[test]
fn feedback_outputs_name_the_controller_whose_lamps_they_carry() {
    let outputs: Vec<Endpoint> = ["DDJ-400", "NTS-3 kaoss pad kit", "Loop Out"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| Endpoint {
            name: name.into(),
            id: format!("out-{i}"),
        })
        .collect();
    let listed = mark_feedback(&outputs, &["DDJ-400".into(), "Loop In".into()]);
    let marks: Vec<_> = listed
        .iter()
        .map(|o| (o.name.as_str(), o.feedback_of.as_deref()))
        .collect();
    assert_eq!(
        marks,
        [
            ("DDJ-400", Some("DDJ-400")),
            ("NTS-3 kaoss pad kit", None),
            ("Loop Out", Some("Loop In")),
        ]
    );
}

/// Records bytes into storage reserved in advance, so recording allocates nothing.
struct Recorder {
    bytes: Vec<u8>,
}

impl Sink for Recorder {
    fn send(&mut self, byte: u8) -> Result<(), String> {
        if self.bytes.len() == self.bytes.capacity() {
            return Err("recorder full".into());
        }
        self.bytes.push(byte);
        Ok(())
    }
}

#[test]
fn a_tick_allocates_nothing_reading_the_deck_planning_and_sending() {
    let grid: Vec<f64> = (0..2_000).map(|i| 0.5 * f64::from(i)).collect();
    let decks: [Arc<Mutex<PlayState>>; 4] = std::array::from_fn(|_| {
        let mut state = state_at(10.0, grid.clone());
        state.playing = true;
        Arc::new(Mutex::new(state))
    });
    let source = DeckSource { decks };
    let mut sink = Recorder {
        bytes: Vec::with_capacity(4 * 20_000),
    };
    let mut engine = Engine::new(0.0);
    let ((), allocations) = crate::rt_guard::forbid_alloc(|| {
        for i in 0..20_000 {
            for &byte in engine.due() {
                sink.send(byte).unwrap();
            }
            let now = engine.deadline();
            let master = source.read();
            let settings = Settings {
                transport: i < 10_000,
                offset_s: 0.004,
            };
            engine.sent(now, master, settings);
        }
    });
    assert_eq!(allocations, 0, "heap calls on the clock's path");
    assert!(sink.bytes.contains(&START) && sink.bytes.contains(&STOP));
}

// ---------------------------------------------------------------------- the port thread

#[derive(Default)]
struct World {
    allowed: bool,
    outputs: Vec<Endpoint>,
    controllers: Vec<String>,
    opens: Vec<Instant>,
    closes: usize,
    bytes: Vec<u8>,
    fail_next: Option<Instant>,
    failed_at: Option<Instant>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<World>>);

impl Ports for Fake {
    fn allowed(&self) -> bool {
        self.0.lock().allowed
    }

    fn outputs(&mut self) -> Result<Vec<Endpoint>, String> {
        Ok(self.0.lock().outputs.clone())
    }

    fn controllers(&self) -> Vec<String> {
        self.0.lock().controllers.clone()
    }

    fn open(&mut self, port: &Endpoint) -> Result<Box<dyn Sink>, String> {
        let mut world = self.0.lock();
        if !world.outputs.contains(port) {
            return Err("gone".into());
        }
        world.opens.push(Instant::now());
        Ok(Box::new(self.clone()))
    }
}

impl Sink for Fake {
    fn send(&mut self, byte: u8) -> Result<(), String> {
        let mut world = self.0.lock();
        if world.fail_next.take().is_some() {
            world.failed_at = Some(Instant::now());
            return Err("unplugged".into());
        }
        world.bytes.push(byte);
        Ok(())
    }
}

/// Counts closes: each opened sink is a clone of the world handle.
struct Closing(Fake);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0 .0.lock().closes += 1;
    }
}

impl Sink for Closing {
    fn send(&mut self, byte: u8) -> Result<(), String> {
        self.0.send(byte)
    }
}

struct Closer(Fake);

impl Ports for Closer {
    fn allowed(&self) -> bool {
        self.0.allowed()
    }
    fn outputs(&mut self) -> Result<Vec<Endpoint>, String> {
        self.0.outputs()
    }
    fn controllers(&self) -> Vec<String> {
        self.0.controllers()
    }
    fn open(&mut self, port: &Endpoint) -> Result<Box<dyn Sink>, String> {
        self.0.open(port)?;
        Ok(Box::new(Closing(self.0.clone())))
    }
}

struct Fixed(Mutex<Master>);

impl Source for Fixed {
    fn read(&self) -> Master {
        *self.0.lock()
    }
}

const FAST: Timing = Timing {
    scan: Duration::from_millis(20),
    first_retry: Duration::from_millis(80),
    max_retry: Duration::from_millis(320),
    spin: Duration::from_micros(250),
};

fn port(name: &str, id: &str) -> Endpoint {
    Endpoint {
        name: name.into(),
        id: id.into(),
    }
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ok() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn service(world: &Arc<Mutex<World>>, master: Master, prefs: &ClockPrefs) -> (Service, Arc<Fixed>) {
    let source = Arc::new(Fixed(Mutex::new(master)));
    let service = Service::start_with(
        Box::new(Closer(Fake(world.clone()))),
        source.clone(),
        FAST,
        prefs,
    );
    (service, source)
}

fn enabled(port: &str) -> ClockPrefs {
    ClockPrefs {
        enabled: true,
        port: port.into(),
        ..ClockPrefs::default()
    }
}

#[test]
fn the_clock_follows_its_output_out_and_back_in() {
    let world = Arc::new(Mutex::new(World {
        allowed: true,
        outputs: vec![port("Other", "o-1"), port("Clock Out", "c-1")],
        ..World::default()
    }));
    let (mut clock, _) = service(&world, deck(128.0, None, false), &enabled("Clock Out"));
    wait_for("clock bytes", || world.lock().bytes.len() >= 10);
    assert!(world.lock().bytes.iter().all(|b| *b == TIMING_CLOCK));
    let view = clock.view().unwrap();
    assert_eq!(view.state, State::Sending("Clock Out".into()));
    assert!(view.line().contains("128.0 BPM"), "{}", view.line());
    // Unplugged: the output closes and the window says it waits.
    world.lock().outputs.retain(|o| o.name != "Clock Out");
    wait_for("close", || world.lock().closes == 1);
    wait_for("waiting", || {
        clock.view().unwrap().state == State::Waiting("Clock Out".into())
    });
    let quiet = world.lock().bytes.len();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        world.lock().bytes.len(),
        quiet,
        "nothing sent while it is gone"
    );
    // Back, under a new system identity: opened again and the clock resumes.
    world.lock().outputs.push(port("Clock Out", "c-2"));
    wait_for("reopen", || world.lock().opens.len() == 2);
    wait_for("clock again", || world.lock().bytes.len() >= quiet + 10);
    assert_eq!(
        clock.view().unwrap().state,
        State::Sending("Clock Out".into())
    );
    clock.configure(&ClockPrefs::default());
    wait_for("off", || clock.view().unwrap().state == State::Off);
    assert_eq!(world.lock().closes, 2);
    clock.shutdown();
}

#[test]
fn a_failed_send_closes_the_output_and_retries_after_the_back_off() {
    let world = Arc::new(Mutex::new(World {
        allowed: true,
        outputs: vec![port("Clock Out", "c-1")],
        ..World::default()
    }));
    let (clock, _) = service(&world, deck(120.0, None, false), &enabled("Clock Out"));
    wait_for("clock bytes", || world.lock().bytes.len() >= 5);
    world.lock().fail_next = Some(Instant::now());
    wait_for("failure seen", || {
        matches!(clock.view().unwrap().state, State::Failed(..)) || world.lock().opens.len() == 2
    });
    wait_for("reopen", || world.lock().opens.len() == 2);
    let world_now = world.lock();
    let failed = world_now.failed_at.unwrap();
    assert!(
        world_now.opens[1] - failed >= FAST.first_retry,
        "reopened {:?} after the failure",
        world_now.opens[1] - failed
    );
    assert_eq!(world_now.closes, 1);
    drop(world_now);
    let before = world.lock().bytes.len();
    wait_for("clock again", || world.lock().bytes.len() >= before + 5);
    clock.shutdown();
}

#[test]
fn switching_off_sends_stop_last_and_closes_the_output() {
    let world = Arc::new(Mutex::new(World {
        allowed: true,
        outputs: vec![port("Clock Out", "c-1")],
        ..World::default()
    }));
    // A master without a grid starts the device with the next tick.
    let (mut clock, _) = service(&world, deck(120.0, None, true), &enabled("Clock Out"));
    wait_for("start", || world.lock().bytes.contains(&START));
    wait_for("running", || clock.view().unwrap().running);
    assert!(clock.view().unwrap().line().ends_with("started"));
    clock.configure(&ClockPrefs {
        enabled: false,
        ..enabled("Clock Out")
    });
    wait_for("close", || world.lock().closes == 1);
    let bytes = world.lock().bytes.clone();
    assert_eq!(bytes.last(), Some(&STOP), "Stop is the last byte");
    assert_eq!(bytes.iter().filter(|b| **b == START).count(), 1);
    clock.shutdown();
}

#[test]
fn the_clock_never_picks_an_output_and_respects_a_session_without_outputs() {
    let world = Arc::new(Mutex::new(World {
        allowed: true,
        outputs: vec![port("Clock Out", "c-1")],
        controllers: vec!["Clock In".into()],
        ..World::default()
    }));
    let (mut clock, _) = service(&world, deck(120.0, None, true), &enabled(""));
    wait_for("choose", || {
        clock.view().unwrap().state == State::ChoosePort
    });
    // The window lists the outputs and marks a controller's feedback output.
    clock.want_outputs();
    wait_for("list", || !clock.view().unwrap().outputs.is_empty());
    assert_eq!(
        clock.view().unwrap().outputs,
        [Output {
            name: "Clock Out".into(),
            feedback_of: Some("Clock In".into()),
        }]
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(world.lock().opens.is_empty(), "nothing opened unchosen");
    // Chosen explicitly, a feedback output is used.
    clock.configure(&enabled("Clock Out"));
    wait_for("open", || world.lock().opens.len() == 1);
    // A session without MIDI output (scripted runs, PREPDECK_MIDI_NO_OUT=1) closes it.
    world.lock().allowed = false;
    wait_for("inactive", || {
        clock.view().unwrap().state == State::Inactive
    });
    wait_for("close", || world.lock().closes == 1);
    // Two outputs with the chosen name: neither is guessed.
    {
        let mut w = world.lock();
        w.allowed = true;
        w.outputs.push(port("Clock Out", "c-2"));
    }
    wait_for("ambiguous", || {
        clock.view().unwrap().state == State::Ambiguous("Clock Out".into())
    });
    assert_eq!(world.lock().opens.len(), 1);
    clock.shutdown();
}

// ---------------------------------------------------------------------- timing on this machine

/// The master's tempo by time since the run began.
struct Script {
    began: Instant,
    tempo: fn(f64) -> f64,
}

impl Source for Script {
    fn read(&self) -> Master {
        deck(
            (self.tempo)(self.began.elapsed().as_secs_f64()),
            None,
            false,
        )
    }
}

/// Timestamps of each byte, in storage reserved in advance.
struct Stamps {
    at: Vec<(Instant, u8)>,
}

impl Sink for Stamps {
    fn send(&mut self, byte: u8) -> Result<(), String> {
        if self.at.len() == self.at.capacity() {
            return Err("full".into());
        }
        self.at.push((Instant::now(), byte));
        Ok(())
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// The real clock thread against a fake output: tick intervals at 90, 128 and 174 BPM, with
/// the tempo changing between them, and the total time of each segment against its ideal.
/// The bounds allow for a shared CI runner; the measured figures are printed.
#[test]
fn the_clock_thread_keeps_time_at_several_tempos_and_through_changes() {
    const SEGMENT: f64 = 1.2;
    const TEMPOS: [f64; 3] = [90.0, 128.0, 174.0];
    fn tempo(t: f64) -> f64 {
        TEMPOS[((t / SEGMENT) as usize).min(2)]
    }
    let live = Live::new(&ClockPrefs::default());
    let stop = Arc::new(AtomicBool::new(false));
    let halt = stop.clone();
    let worker = std::thread::spawn(move || {
        let source = Script {
            began: Instant::now(),
            tempo,
        };
        let mut sink = Stamps {
            at: Vec::with_capacity(4_096),
        };
        let began = source.began;
        let result = run_ticks(&mut sink, &source, &live, &halt, Timing::LIVE.spin);
        (began, sink.at, result)
    });
    std::thread::sleep(Duration::from_secs_f64(SEGMENT * 3.0));
    stop.store(true, Ordering::Release);
    let (began, stamps, result) = worker.join().unwrap();
    result.unwrap();
    let times: Vec<f64> = stamps
        .iter()
        .filter(|(_, b)| *b == TIMING_CLOCK)
        .map(|(t, _)| (*t - began).as_secs_f64())
        .collect();
    for (k, bpm) in TEMPOS.into_iter().enumerate() {
        // Ticks well inside the segment: the reading after a tick sets the next interval, so
        // the first interval after a change belongs to the new tempo.
        let (from, to) = (SEGMENT * k as f64 + 0.1, SEGMENT * (k + 1) as f64 - 0.05);
        let inside: Vec<f64> = times
            .iter()
            .copied()
            .filter(|t| *t >= from && *t < to)
            .collect();
        let step = interval(bpm);
        let expected = (to - from) / step;
        assert!(
            (inside.len() as f64 - expected).abs() <= 3.0,
            "{bpm} BPM: {} ticks in {:.2} s, {expected:.1} expected",
            inside.len(),
            to - from
        );
        let mut errors: Vec<f64> = inside
            .windows(2)
            .map(|w| (w[1] - w[0] - step).abs() * 1000.0)
            .collect();
        errors.sort_by(f64::total_cmp);
        let span = inside.last().unwrap() - inside.first().unwrap();
        let drift = (span - (inside.len() - 1) as f64 * step) * 1000.0;
        let (p50, p95, max) = (
            percentile(&errors, 0.5),
            percentile(&errors, 0.95),
            errors.last().copied().unwrap_or(0.0),
        );
        eprintln!(
            "midi clock {bpm} BPM: {} intervals of {:.3} ms; |error| median {p50:.3} ms, \
             p95 {p95:.3} ms, max {max:.3} ms; span drift {drift:+.3} ms",
            errors.len(),
            step * 1000.0
        );
        assert!(p50 < 1.5, "{bpm} BPM: median interval error {p50:.3} ms");
        assert!(p95 < 8.0, "{bpm} BPM: p95 interval error {p95:.3} ms");
        assert!(
            drift.abs() < 10.0,
            "{bpm} BPM: the segment drifted {drift:.3} ms"
        );
    }
}
