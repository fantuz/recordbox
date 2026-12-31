//! MIDI clock output (#318): Timing Clock at 24 per beat from the master deck's tempo to one
//! chosen MIDI output, with Start and Stop following the master deck's PLAY. Off by default.
//!
//! The bytes follow the System Real-Time messages of *The Complete MIDI 1.0 Detailed
//! Specification* (The MIDI Association, document version 96.1, third edition): each is a
//! single status byte, 24 Timing Clocks make a quarter note, the first clock after Start is
//! the start of the receiver's song and Stop halts it. Continue and Song Position Pointer are
//! not sent; `docs/MIDI-CLOCK.md` says why.
//!
//! Threads: one `midi-clock` thread per open output sends the clock against absolute
//! deadlines (each tick is due one interval after the previous tick's deadline, never one
//! interval after it happened to run), reads the master deck after each tick and allocates
//! nothing per tick. A `midi-clock-ports` thread lists the outputs, opens the chosen one,
//! notices it disappearing and coming back and restarts the clock thread. The audio callback
//! is not involved: the master deck is read under its own lock with a short timeout.

use super::ports::Endpoint;
use super::Hub;
use crate::audio::PlayState;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Timing Clock, 24 per quarter note.
pub(crate) const TIMING_CLOCK: u8 = 0xF8;
/// Start: the next Timing Clock is the first of the song.
pub(crate) const START: u8 = 0xFA;
/// Stop.
pub(crate) const STOP: u8 = 0xFC;
/// Timing Clocks per quarter note (beat).
pub(crate) const PPQN: u32 = 24;

/// The tempo range the clock sends; a master outside it is clamped to the nearest end.
pub(crate) const MIN_BPM: f64 = 20.0;
pub(crate) const MAX_BPM: f64 = 300.0;
/// The tempo before any master deck has given one.
pub(crate) const DEFAULT_BPM: f64 = 120.0;
/// The clock delay the setting accepts (milliseconds; positive sends the clock later).
pub(crate) const OFFSET_MIN_MS: f32 = -100.0;
pub(crate) const OFFSET_MAX_MS: f32 = 200.0;

/// Phase lock, only while Start is in force: the error between the clock's place in its beat
/// and the master deck's is smoothed per tick, then turned into a tempo correction.
const PLL_SMOOTHING: f64 = 0.05;
/// Tempo correction per beat of smoothed error.
const PLL_GAIN: f64 = 0.5;
/// At most this much faster or slower than the master's tempo.
const PLL_LIMIT: f64 = 0.04;
/// Errors smaller than this (beats; about 2 ms at 128 BPM) leave the tempo alone.
const PLL_DEAD_ZONE: f64 = 0.004;
/// A step larger than this (beats) is a jump of the master, not jitter: the filter restarts.
const PLL_SNAP: f64 = 0.2;
/// A master this close after its beat (beats) is taken as starting on it: Start goes with
/// the next tick and the phase lock catches up.
const START_WINDOW: f64 = 1.0 / 16.0;
/// Seconds behind schedule after which the clock starts a new schedule instead of catching up.
const LATE_LIMIT: f64 = 0.1;
/// The longest the clock thread waits for the master deck's lock.
const READ_WAIT: Duration = Duration::from_millis(2);
/// The longest single sleep, so that a stop is noticed quickly.
const MAX_NAP: Duration = Duration::from_millis(10);

/// The clock's settings (a field of `MidiPrefs`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ClockPrefs {
    /// Send clock at all.
    pub enabled: bool,
    /// The MIDI output, by the name the system gives it ("" = none chosen). Never chosen
    /// automatically.
    pub port: String,
    /// Send Start and Stop with the master deck's PLAY.
    pub transport: bool,
    /// Delay of the clock against the master deck (ms): the audio output's latency minus the
    /// MIDI path's, so that the device's beat lands on the beat it hears.
    pub offset_ms: f32,
}

impl Default for ClockPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            port: String::new(),
            transport: true,
            offset_ms: 0.0,
        }
    }
}

// ---------------------------------------------------------------------- the master deck

/// The master deck as read after a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Master {
    /// Its lock was held longer than the reader waits: keep the previous reading.
    Busy,
    /// No master deck to follow: nothing loaded, or the sampler is the sync master.
    Absent,
    Deck {
        /// The rate its beats pass (beats per minute); NaN without a beat grid.
        bpm: f64,
        /// Its place in the current beat (0..1), only while it plays forward on its grid.
        phase: Option<f64>,
        playing: bool,
    },
}

/// Where the master deck tells its tempo from. `Sync` because the clock thread reads it.
pub(crate) trait Source: Send + Sync {
    fn read(&self) -> Master;
}

/// The BEAT SYNC master (`audio::MASTER_DECK`) among the engine's decks.
pub(crate) struct DeckSource {
    decks: [Arc<Mutex<PlayState>>; 4],
}

impl Source for DeckSource {
    fn read(&self) -> Master {
        use std::sync::atomic::Ordering::Relaxed;
        if crate::audio::SAMPLER_MASTER.load(Relaxed) {
            return Master::Absent;
        }
        let master = usize::from(crate::audio::MASTER_DECK.load(Relaxed));
        let Some(deck) = self.decks.get(master) else {
            return Master::Absent;
        };
        match deck.try_lock_for(READ_WAIT) {
            Some(state) => read_deck(&state),
            None => Master::Busy,
        }
    }
}

/// The master's tempo and place in its beat. The tempo is the rate its beats pass: the grid's
/// beat length at the playhead and the speed the renderer applies (TEMPO, pitch bend, nudge
/// and BEAT SYNC's correction). Scratching, reversing or searching keeps the TEMPO speed and
/// gives no phase; so does a stopped deck.
pub(crate) fn read_deck(s: &PlayState) -> Master {
    let Some(audio) = s.audio.as_ref().filter(|a| a.sr > 0) else {
        return Master::Absent;
    };
    let t = s.pos / f64::from(audio.sr);
    let grid = s.grid.as_deref().map_or(&[][..], Vec::as_slice);
    let handled = s.search != 0.0 || s.dk.reverse || !matches!(s.dk.jog, crate::deck::Jog::None);
    let moving = s.playing && !handled;
    let speed = if moving {
        s.tempo + s.bend + s.dk.bend_acc + s.sync_bend
    } else {
        s.tempo
    }
    .clamp(0.0, 2.0);
    match beat_at(grid, t) {
        Some((phase, len)) => Master::Deck {
            bpm: 60.0 / len * speed,
            phase: moving.then_some(phase),
            playing: s.playing,
        },
        None => Master::Deck {
            bpm: f64::NAN,
            phase: None,
            playing: s.playing,
        },
    }
}

/// (place in the beat 0..1, the beat's length in seconds) at `t`, extending the first and
/// last beats outward as `audio::beat_phase` does.
fn beat_at(beats: &[f64], t: f64) -> Option<(f64, f64)> {
    let n = beats.len();
    if n < 2 || !t.is_finite() {
        return None;
    }
    let i = beats.partition_point(|b| *b <= t);
    let (start, len) = if i == 0 {
        (beats[0], beats[1] - beats[0])
    } else if i >= n {
        (beats[n - 1], beats[n - 1] - beats[n - 2])
    } else {
        (beats[i - 1], beats[i] - beats[i - 1])
    };
    (len > 0.0 && len.is_finite()).then(|| (((t - start) / len).rem_euclid(1.0), len))
}

// ---------------------------------------------------------------------- the schedule

/// Live settings the clock thread reads after each tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    pub transport: bool,
    /// Clock delay in seconds (positive: later than the master deck).
    pub offset_s: f64,
}

/// At most two messages before a tick's Timing Clock, plus the clock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Burst {
    bytes: [u8; 3],
    len: u8,
}

impl Burst {
    fn push(&mut self, byte: u8) {
        if let Some(slot) = self.bytes.get_mut(usize::from(self.len)) {
            *slot = byte;
            self.len += 1;
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
}

/// When each tick goes out and what it carries. Times are seconds on the caller's timeline.
/// Pure: the clock thread and the tests drive it alike.
#[derive(Clone, Debug)]
pub(crate) struct Engine {
    /// The tempo the clock follows; held when the master gives none.
    bpm: f64,
    /// Tempo correction of the phase lock (fraction of `bpm`).
    correction: f64,
    /// The next tick's deadline.
    next: f64,
    /// The next tick's place in its beat, 0..24.
    tick: u32,
    pending: Burst,
    /// Start was sent and Stop not yet.
    running: bool,
    /// Start waits for the next tick on a beat.
    start_at_beat: bool,
    /// Smoothed phase error (beats; positive: the clock is ahead).
    error: Option<f64>,
    /// Counters the tests read.
    #[cfg_attr(not(test), allow(dead_code))]
    ticks: u64,
    #[cfg_attr(not(test), allow(dead_code))]
    restarts: u64,
}

impl Engine {
    /// The first tick (a bare Timing Clock) is due at `start`.
    pub(crate) fn new(start: f64) -> Self {
        let mut pending = Burst::default();
        pending.push(TIMING_CLOCK);
        Self {
            bpm: DEFAULT_BPM,
            correction: 0.0,
            next: start,
            tick: 0,
            pending,
            running: false,
            start_at_beat: false,
            error: None,
            ticks: 0,
            restarts: 0,
        }
    }

    /// Take the master's tempo before the first tick.
    pub(crate) fn prime(&mut self, master: Master) {
        self.follow_tempo(master);
    }

    pub(crate) fn deadline(&self) -> f64 {
        self.next
    }

    /// The bytes to send at `deadline()`, in order.
    pub(crate) fn due(&self) -> &[u8] {
        self.pending.as_slice()
    }

    pub(crate) fn running(&self) -> bool {
        self.running
    }

    pub(crate) fn bpm(&self) -> f64 {
        self.bpm
    }

    #[cfg(test)]
    pub(crate) fn correction(&self) -> f64 {
        self.correction
    }

    #[cfg(test)]
    pub(crate) fn ticks(&self) -> u64 {
        self.ticks
    }

    /// Schedules restarted after falling more than `LATE_LIMIT` behind.
    #[cfg(test)]
    pub(crate) fn restarts(&self) -> u64 {
        self.restarts
    }

    fn follow_tempo(&mut self, master: Master) {
        if let Master::Deck { bpm, .. } = master {
            if bpm.is_finite() && bpm >= 1.0 {
                self.bpm = bpm.clamp(MIN_BPM, MAX_BPM);
            }
        }
    }

    fn release_lock(&mut self) {
        self.error = None;
        self.correction = 0.0;
    }

    /// The tick due at `deadline()` went out at `now`; `master` was read right after it.
    /// Plans the next tick.
    pub(crate) fn sent(&mut self, now: f64, master: Master, settings: Settings) {
        let tick = self.tick;
        let due = self.next;
        self.ticks += 1;
        self.follow_tempo(master);
        let beats_per_second = self.bpm / 60.0;
        // The master's place in its beat at the tick's deadline, as the device should hear it.
        let heard = |phase: f64| {
            (phase - ((now - due) + settings.offset_s) * beats_per_second).rem_euclid(1.0)
        };
        let mut burst = Burst::default();
        let mut next_tick = (tick + 1) % PPQN;
        // Fraction of an interval to the next tick when the schedule moves onto the master's beats.
        let mut rephase = None;
        let (playing, phase) = match master {
            Master::Busy => (None, None),
            Master::Absent => (Some(false), None),
            Master::Deck { playing, phase, .. } => (Some(playing), phase),
        };
        if let Some(playing) = playing {
            if !(settings.transport && playing) {
                if self.running {
                    burst.push(STOP);
                }
                self.running = false;
                self.start_at_beat = false;
                self.release_lock();
            } else if self.running {
                if let Some(p) = phase {
                    self.lock_phase(tick, heard(p));
                }
            } else if !self.start_at_beat {
                self.start_at_beat = true;
                match phase.map(heard) {
                    Some(d) if d >= START_WINDOW => {
                        // Put a tick on the master's next beat and Start there.
                        let mut ahead = (1.0 - d) * f64::from(PPQN);
                        if ahead < 0.5 {
                            ahead += f64::from(PPQN);
                        }
                        let mut first = ahead.fract();
                        if first < 0.5 {
                            first += 1.0;
                        }
                        let before = (ahead - first).round() as u32;
                        next_tick = (PPQN - before % PPQN) % PPQN;
                        rephase = Some(first);
                    }
                    // On the beat it just passed, or no grid to align to.
                    _ => next_tick = 0,
                }
            }
        }
        if self.start_at_beat && next_tick == 0 {
            burst.push(START);
            self.running = true;
            self.start_at_beat = false;
            self.release_lock();
        }
        burst.push(TIMING_CLOCK);
        let interval = 60.0 / (self.bpm * (1.0 + self.correction) * f64::from(PPQN));
        self.next = due + rephase.unwrap_or(1.0) * interval;
        if now - self.next > LATE_LIMIT {
            self.next = now + interval;
            self.restarts += 1;
        }
        self.tick = next_tick;
        self.pending = burst;
    }

    /// The tick numbered `tick` in its beat went out where the master was at `target` in its.
    fn lock_phase(&mut self, tick: u32, target: f64) {
        let own = f64::from(tick) / f64::from(PPQN);
        let raw = (own - target + 0.5).rem_euclid(1.0) - 0.5;
        let error = match self.error {
            Some(e) if (raw - e).abs() <= PLL_SNAP => e + PLL_SMOOTHING * (raw - e),
            _ => raw,
        };
        self.error = Some(error);
        self.correction = if error.abs() < PLL_DEAD_ZONE {
            0.0
        } else {
            (-PLL_GAIN * error).clamp(-PLL_LIMIT, PLL_LIMIT)
        };
    }
}

// ---------------------------------------------------------------------- the clock thread

/// Where the clock's bytes go: an open MIDI output, or a test's recorder.
pub(crate) trait Sink: Send {
    fn send(&mut self, byte: u8) -> Result<(), String>;
}

/// What the clock thread publishes for the window, and the settings it reads.
struct Live {
    transport: AtomicBool,
    offset_ms: AtomicU32,
    bpm: AtomicU64,
    running: AtomicBool,
}

impl Live {
    fn new(prefs: &ClockPrefs) -> Self {
        let live = Self {
            transport: AtomicBool::new(prefs.transport),
            offset_ms: AtomicU32::new(0),
            bpm: AtomicU64::new(DEFAULT_BPM.to_bits()),
            running: AtomicBool::new(false),
        };
        live.set(prefs);
        live
    }

    fn set(&self, prefs: &ClockPrefs) {
        self.transport.store(prefs.transport, Ordering::Relaxed);
        let offset = if prefs.offset_ms.is_finite() {
            prefs.offset_ms.clamp(OFFSET_MIN_MS, OFFSET_MAX_MS)
        } else {
            0.0
        };
        self.offset_ms.store(offset.to_bits(), Ordering::Relaxed);
    }

    fn settings(&self) -> Settings {
        Settings {
            transport: self.transport.load(Ordering::Relaxed),
            offset_s: f64::from(f32::from_bits(self.offset_ms.load(Ordering::Relaxed))) / 1000.0,
        }
    }

    fn publish(&self, engine: &Engine) {
        self.bpm.store(engine.bpm().to_bits(), Ordering::Relaxed);
        self.running.store(engine.running(), Ordering::Relaxed);
    }
}

/// Sleep until `deadline`, the last `spin` by yielding, so the wake does not wait for the
/// next timer tick. False if `stop` was set first.
fn wait_until(deadline: Instant, stop: &AtomicBool, spin: Duration) -> bool {
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let left = deadline - now;
        if left > spin {
            std::thread::sleep((left - spin).min(MAX_NAP));
        } else {
            std::hint::spin_loop();
            std::thread::yield_now();
        }
    }
}

/// Send the clock until `stop` (then Stop, if Start is in force) or a send fails.
fn run_ticks(
    sink: &mut dyn Sink,
    source: &dyn Source,
    live: &Live,
    stop: &AtomicBool,
    spin: Duration,
) -> Result<(), String> {
    let epoch = Instant::now();
    let mut engine = Engine::new(0.0);
    engine.prime(source.read());
    while wait_until(
        epoch + Duration::from_secs_f64(engine.deadline()),
        stop,
        spin,
    ) {
        for &byte in engine.due() {
            sink.send(byte)?;
        }
        let now = epoch.elapsed().as_secs_f64();
        engine.sent(now, source.read(), live.settings());
        live.publish(&engine);
    }
    if engine.running() {
        sink.send(STOP)?;
    }
    Ok(())
}

/// A 1 ms system timer while the clock thread runs (Windows; released on drop).
#[cfg(windows)]
struct TimerPeriod(bool);

#[cfg(windows)]
impl TimerPeriod {
    fn request() -> Self {
        use windows_sys::Win32::Media::{timeBeginPeriod, TIMERR_NOERROR};
        // SAFETY: the WinMM call takes a period in milliseconds and no pointers.
        Self(unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR)
    }
}

#[cfg(windows)]
impl Drop for TimerPeriod {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: releases the one successful request this guard owns.
            unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
        }
    }
}

// ---------------------------------------------------------------------- ports

/// The system's MIDI outputs, as the clock sees them.
trait Ports: Send {
    /// Whether this session may open outputs (not in scripted runs or with
    /// `PREPDECK_MIDI_NO_OUT=1`).
    fn allowed(&self) -> bool;
    fn outputs(&mut self) -> Result<Vec<Endpoint>, String>;
    /// Input names of the connected controllers, to tell which outputs carry their lamps.
    fn controllers(&self) -> Vec<String>;
    fn open(&mut self, port: &Endpoint) -> Result<Box<dyn Sink>, String>;
}

/// An output in the window's list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Output {
    pub name: String,
    /// The connected controller whose feedback (lamps) this output carries.
    pub feedback_of: Option<String>,
}

/// The outputs with the controller each one is the feedback output of, by the same pairing
/// the controller scanner uses.
fn mark_feedback(outputs: &[Endpoint], controllers: &[String]) -> Vec<Output> {
    let names: Vec<String> = outputs.iter().map(|o| o.name.clone()).collect();
    let pairs = super::ports::paired_outputs(controllers, &names);
    let mut listed: Vec<Output> = names
        .into_iter()
        .map(|name| Output {
            name,
            feedback_of: None,
        })
        .collect();
    for (controller, pair) in controllers.iter().zip(pairs) {
        if let Some(output) = pair.and_then(|i| listed.get_mut(i)) {
            output.feedback_of = Some(controller.clone());
        }
    }
    listed
}

/// What the clock is doing, for the window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    Off,
    /// MIDI output is off for this session.
    Inactive,
    ChoosePort,
    Waiting(String),
    Ambiguous(String),
    Failed(String, String),
    Sending(String),
}

/// The window's view of the clock.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct View {
    pub state: State,
    pub outputs: Vec<Output>,
    pub bpm: f64,
    pub running: bool,
}

impl View {
    /// One line for the window.
    pub(crate) fn line(&self) -> String {
        match &self.state {
            State::Off => "Off.".into(),
            State::Inactive => "MIDI output is off for this session.".into(),
            State::ChoosePort => "Choose an output.".into(),
            State::Waiting(port) => {
                format!("Waiting for “{port}”. Connect it, or choose another output.")
            }
            State::Ambiguous(port) => format!(
                "More than one output is called “{port}”. Disconnect the other one to continue."
            ),
            State::Failed(port, error) => {
                format!("Couldn’t use “{port}”: {error}. Trying again.")
            }
            State::Sending(port) => format!(
                "Sending to “{port}” · {:.1} BPM · {}",
                self.bpm,
                if self.running { "started" } else { "stopped" }
            ),
        }
    }
}

/// How often the port thread looks and how it backs off. Tests shorten it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub scan: Duration,
    pub first_retry: Duration,
    pub max_retry: Duration,
    pub spin: Duration,
}

impl Timing {
    pub(crate) const LIVE: Timing = Timing {
        scan: Duration::from_secs(1),
        first_retry: Duration::from_secs(1),
        max_retry: Duration::from_secs(8),
        spin: Duration::from_micros(250),
    };
}

struct Shared {
    prefs: Mutex<ClockPrefs>,
    live: Arc<Live>,
    shutdown: AtomicBool,
    born: Instant,
    /// Until when (ms since `born`) the window wants the output list.
    list_until_ms: AtomicU64,
    view: Mutex<(State, Vec<Output>)>,
}

impl Shared {
    fn wants_list(&self) -> bool {
        self.born.elapsed().as_millis() as u64 <= self.list_until_ms.load(Ordering::Relaxed)
    }

    fn set_state(&self, state: State) {
        self.view.lock().0 = state;
    }
}

/// One open output and its clock thread.
struct Link {
    endpoint: Endpoint,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<(Box<dyn Sink>, Result<(), String>)>,
}

impl Link {
    fn start(
        endpoint: Endpoint,
        mut sink: Box<dyn Sink>,
        source: Arc<dyn Source>,
        live: Arc<Live>,
        spin: Duration,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let halt = stop.clone();
        let thread = std::thread::Builder::new()
            .name("midi-clock".into())
            .spawn(move || {
                crate::live_env::raise_control_priority();
                #[cfg(windows)]
                let _timer = TimerPeriod::request();
                let result = run_ticks(&mut *sink, &*source, &live, &halt, spin);
                live.running.store(false, Ordering::Relaxed);
                (sink, result)
            })?;
        Ok(Self {
            endpoint,
            stop,
            thread,
        })
    }

    /// Stop the clock (it sends Stop if Start is in force), then close the output.
    fn close(self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        match self.thread.join() {
            Ok((sink, result)) => {
                drop(sink);
                result
            }
            Err(_) => Err("the clock thread failed".into()),
        }
    }
}

struct Backoff {
    wait: Option<Duration>,
    at: Option<Instant>,
}

impl Backoff {
    fn ready(&self, now: Instant) -> bool {
        self.at.is_none_or(|at| now >= at)
    }

    fn failed(&mut self, now: Instant, timing: &Timing) {
        let wait = self
            .wait
            .map_or(timing.first_retry, |w| (w * 2).min(timing.max_retry));
        self.wait = Some(wait);
        self.at = Some(now + wait);
    }

    fn reset(&mut self) {
        self.wait = None;
        self.at = None;
    }
}

/// What the port thread does with the clock's output this round.
enum Want {
    Close(State),
    Open(Endpoint),
    Keep,
}

/// The port thread's loop.
fn supervise(
    shared: Arc<Shared>,
    mut ports: Box<dyn Ports>,
    source: Arc<dyn Source>,
    timing: Timing,
    poke: crossbeam_channel::Receiver<()>,
) {
    let mut link: Option<Link> = None;
    let mut backoff = Backoff {
        wait: None,
        at: None,
    };
    let mut seen: Option<ClockPrefs> = None;
    let mut failure: Option<String> = None;
    while !shared.shutdown.load(Ordering::Acquire) {
        let prefs = shared.prefs.lock().clone();
        if seen.as_ref() != Some(&prefs) {
            backoff.reset();
            failure = None;
            seen = Some(prefs.clone());
        }
        // A send failed: close, then reopen after the back-off.
        if link.as_ref().is_some_and(|l| l.thread.is_finished()) {
            if let Some(Err(error)) = link.take().map(Link::close) {
                crate::applog::try_info(format!("MIDI clock stopped: {error}"));
                backoff.failed(Instant::now(), &timing);
                failure = Some(error);
            }
        }
        let allowed = ports.allowed();
        let outputs = (allowed && (prefs.enabled || shared.wants_list()))
            .then(|| ports.outputs().ok())
            .flatten();
        if let Some(list) = &outputs {
            shared.view.lock().1 = mark_feedback(list, &ports.controllers());
        }
        let want = if !prefs.enabled {
            Want::Close(State::Off)
        } else if !allowed {
            Want::Close(State::Inactive)
        } else if prefs.port.is_empty() {
            Want::Close(State::ChoosePort)
        } else if let Some(list) = &outputs {
            let mut found = list.iter().filter(|o| o.name == prefs.port);
            match (found.next(), found.next()) {
                (None, _) => {
                    // A replugged output does not inherit the previous back-off.
                    backoff.reset();
                    failure = None;
                    Want::Close(State::Waiting(prefs.port.clone()))
                }
                (Some(_), Some(_)) => Want::Close(State::Ambiguous(prefs.port.clone())),
                (Some(endpoint), None) => Want::Open(endpoint.clone()),
            }
        } else {
            // The list could not be read this time: keep what is open.
            Want::Keep
        };
        let state = match want {
            Want::Keep => shared.view.lock().0.clone(),
            Want::Close(state) => {
                if let Some(open) = link.take() {
                    let _ = open.close();
                    crate::applog::try_info("MIDI clock output closed".into());
                }
                state
            }
            Want::Open(endpoint) => {
                if link.as_ref().is_some_and(|l| l.endpoint != endpoint) {
                    let _ = link.take().map(Link::close);
                }
                if link.is_none() && backoff.ready(Instant::now()) {
                    let opened = ports.open(&endpoint).and_then(|sink| {
                        Link::start(
                            endpoint.clone(),
                            sink,
                            source.clone(),
                            shared.live.clone(),
                            timing.spin,
                        )
                        .map_err(|e| e.to_string())
                    });
                    match opened {
                        Ok(opened) => {
                            crate::applog::try_info(format!(
                                "MIDI clock output opened: {}",
                                endpoint.name
                            ));
                            link = Some(opened);
                            backoff.reset();
                            failure = None;
                        }
                        Err(error) => {
                            backoff.failed(Instant::now(), &timing);
                            failure = Some(error);
                        }
                    }
                }
                match (&link, &failure) {
                    (Some(_), _) => State::Sending(prefs.port.clone()),
                    (None, Some(error)) => State::Failed(prefs.port.clone(), error.clone()),
                    (None, None) => State::Waiting(prefs.port.clone()),
                }
            }
        };
        shared.set_state(state);
        match poke.recv_timeout(timing.scan) {
            Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some(open) = link.take() {
        let _ = open.close();
    }
    shared.set_state(State::Off);
}

/// The production outputs: midir, with the controller scanner's claim on Windows.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
struct MidirPorts {
    hub: Weak<Hub>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
struct MidirSink {
    // Fields drop in order: the connection closes before the claim is released.
    connection: midir::MidiOutputConnection,
    _claim: Option<Arc<()>>,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl Sink for MidirSink {
    fn send(&mut self, byte: u8) -> Result<(), String> {
        // One message per call: the ALSA encoder and WinMM's short message take one each.
        self.connection.send(&[byte]).map_err(|e| e.to_string())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
impl Ports for MidirPorts {
    fn allowed(&self) -> bool {
        self.hub.upgrade().is_some_and(|h| h.link_output_enabled())
    }

    fn outputs(&mut self) -> Result<Vec<Endpoint>, String> {
        // A fresh client each time, as the controller scanner does: it sees hotplug on
        // every backend and keeps no driver handle between looks.
        let lister = midir::MidiOutput::new("recordbox clock").map_err(|e| e.to_string())?;
        Ok(lister
            .ports()
            .into_iter()
            .filter_map(|p| {
                Some(Endpoint {
                    name: lister.port_name(&p).ok().filter(|n| !n.is_empty())?,
                    id: p.id(),
                })
            })
            .collect())
    }

    fn controllers(&self) -> Vec<String> {
        self.hub.upgrade().map_or_else(Vec::new, |hub| {
            hub.devices
                .lock()
                .iter()
                .filter(|d| !d.uses_direct_hid())
                .map(|d| d.name.clone())
                .collect()
        })
    }

    fn open(&mut self, port: &Endpoint) -> Result<Box<dyn Sink>, String> {
        let hub = self.hub.upgrade().ok_or("MIDI has stopped")?;
        // WinMM gives an output one user: take it from the controller's lamp worker, as USB
        // Link Export does. Elsewhere both can send to it.
        #[cfg(windows)]
        let claim = Some(
            hub.claim_link_output(port.name.clone(), port.id.clone())
                .map_err(|_| "a controller's feedback still holds it".to_owned())?,
        );
        #[cfg(not(windows))]
        let claim = {
            let _ = &hub;
            None
        };
        let output = midir::MidiOutput::new("recordbox clock").map_err(|e| e.to_string())?;
        let found = output
            .ports()
            .into_iter()
            .find(|p| p.id() == port.id && output.port_name(p).is_ok_and(|n| n == port.name))
            .ok_or("it is no longer connected")?;
        let connection = output
            .connect(&found, "recordbox-clock")
            .map_err(|e| e.to_string())?;
        Ok(Box::new(MidirSink {
            connection,
            _claim: claim,
        }))
    }
}

// ---------------------------------------------------------------------- the service

struct Running {
    shared: Arc<Shared>,
    poke: crossbeam_channel::Sender<()>,
    /// Only tests wait for the port thread; the app lets it finish on its own.
    #[cfg_attr(not(test), allow(dead_code))]
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(
        ports: Box<dyn Ports>,
        source: Arc<dyn Source>,
        timing: Timing,
        prefs: &ClockPrefs,
    ) -> Option<Self> {
        let shared = Arc::new(Shared {
            prefs: Mutex::new(prefs.clone()),
            live: Arc::new(Live::new(prefs)),
            shutdown: AtomicBool::new(false),
            born: Instant::now(),
            list_until_ms: AtomicU64::new(0),
            view: Mutex::new((State::Off, vec![])),
        });
        let (poke, wait) = crossbeam_channel::bounded(1);
        let own = shared.clone();
        let thread = std::thread::Builder::new()
            .name("midi-clock-ports".into())
            .spawn(move || supervise(own, ports, source, timing, wait))
            .ok()?;
        Some(Self {
            shared,
            poke,
            thread: Some(thread),
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // The port thread stops the clock (sending Stop) and closes the output by itself;
        // the interface never waits for a driver.
        self.shared.shutdown.store(true, Ordering::Release);
        let _ = self.poke.try_send(());
    }
}

/// The clock output of a session (a field of `MidiState`). Its threads start the first time
/// the clock is switched on or the window asks for the outputs.
#[derive(Default)]
pub(crate) struct Service {
    hub: Option<Weak<Hub>>,
    decks: Option<[Arc<Mutex<PlayState>>; 4]>,
    prefs: ClockPrefs,
    running: Option<Running>,
}

impl Service {
    /// The hub has started: remember it and apply `prefs`.
    pub(crate) fn attach(&mut self, hub: &Arc<Hub>, prefs: &ClockPrefs) {
        self.running = None;
        self.hub = Some(Arc::downgrade(hub));
        self.decks = Some(hub.decks.clone());
        self.configure(prefs);
    }

    fn ensure_running(&mut self) -> Option<&Running> {
        if self.running.is_none() {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            {
                let ports = MidirPorts {
                    hub: self.hub.clone()?,
                };
                let source = DeckSource {
                    decks: self.decks.clone()?,
                };
                self.running =
                    Running::start(Box::new(ports), Arc::new(source), Timing::LIVE, &self.prefs);
            }
        }
        self.running.as_ref()
    }

    /// Apply the settings (cheap when nothing changed).
    pub(crate) fn configure(&mut self, prefs: &ClockPrefs) {
        if self.running.is_none() && !prefs.enabled {
            self.prefs = prefs.clone();
            return;
        }
        if self.running.is_some() && self.prefs == *prefs {
            return;
        }
        self.prefs = prefs.clone();
        if let Some(running) = self.ensure_running() {
            running.shared.live.set(prefs);
            *running.shared.prefs.lock() = prefs.clone();
            let _ = running.poke.try_send(());
        }
    }

    /// The window shows the clock section: keep the output list fresh for a few seconds.
    pub(crate) fn want_outputs(&mut self) {
        if let Some(running) = self.ensure_running() {
            let shared = &running.shared;
            let now = shared.born.elapsed().as_millis() as u64;
            if shared.list_until_ms.swap(now + 3_000, Ordering::Relaxed) < now {
                let _ = running.poke.try_send(());
            }
        }
    }

    /// What the window shows. None before the MIDI hub has started.
    pub(crate) fn view(&self) -> Option<View> {
        let shared = &self.running.as_ref()?.shared;
        let (state, outputs) = shared.view.lock().clone();
        let live = &shared.live;
        Some(View {
            state,
            outputs,
            bpm: f64::from_bits(live.bpm.load(Ordering::Relaxed)),
            running: live.running.load(Ordering::Relaxed),
        })
    }

    #[cfg(test)]
    fn start_with(
        ports: Box<dyn Ports>,
        source: Arc<dyn Source>,
        timing: Timing,
        prefs: &ClockPrefs,
    ) -> Self {
        Self {
            hub: None,
            decks: None,
            prefs: prefs.clone(),
            running: Running::start(ports, source, timing, prefs),
        }
    }

    /// Stop the threads and wait for them (tests).
    #[cfg(test)]
    fn shutdown(mut self) {
        if let Some(mut running) = self.running.take() {
            let thread = running.thread.take();
            drop(running);
            if let Some(thread) = thread {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests;
