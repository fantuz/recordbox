//! The sampler deck's audio engine, after rekordbox 7.2.19 (checks/re-7.2.19/
//! pads-sampler-automix.md, section B): 16 voices, one per pad position, each holding up to
//! four clips (one per bank) and playing one of them at a time. A clip plays once or loops,
//! and in gate mode only sounds while its pad is held. Loop clips with SYNC follow the sampler
//! deck's BPM; with MT their pitch stays where it was.
//!
//! The sequencer (`sequencer.rs`) runs on the same clock. Each buffer it hands over the pad
//! events that fall inside it, and they start or stop their clip on their exact frame.
//!
//! The interface thread owns the settings and writes them here under the lock; the audio
//! thread takes the lock for the length of one buffer (`audio::render_cue`).

use crate::audio::{ClipReader, Decoded};
use crate::sequencer::Sequencer;
use parking_lot::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

pub const PADS: usize = 16;
pub const BANKS: usize = 4;

/// `rbxfrm::ClipPlayMode`: bit 0 = loop, bit 1 = gate.
pub const MODE_LOOP: u8 = 1;
pub const MODE_GATE: u8 = 2;

/// Fade used when a clip is stopped or restarted (rekordbox fades out before it moves the
/// play position; its fade length was not traced).
const FADE_SECS: f32 = 0.003;

/// rekordbox's metronome gains for its volume settings 0, 1, 2 (table at 0x10375D144).
pub const METRONOME_GAINS: [f32; 3] = [0.17741, 0.26611, 0.35481];

/// A start or stop on a given frame of the buffer being made.
#[derive(Clone, Copy)]
struct Sched {
    frame: u32,
    bank: u8,
    on: bool,
    vel: f32,
}

const SCHED_MAX: usize = 8;

#[derive(Clone)]
pub struct Clip {
    pub audio: Arc<Decoded>,
    pub mode: u8,
    /// 0..2 (the slot's GAIN: 50 = 1.0, 100 = 2.0).
    pub gain: f32,
    pub sync: bool,
    pub mt: bool,
    /// The sample's own BPM (0 when unknown: it then plays at its own speed).
    pub bpm: f32,
    /// Start position in ms (the EDIT panel's shift buttons).
    pub offset_ms: f32,
    pub mute: bool,
}

struct Voice {
    clips: [Option<Clip>; BANKS],
    bank: usize,
    pos: f64,
    playing: bool,
    /// Fade envelope and where it is heading.
    level: f32,
    target: f32,
    clip_gain: crate::deck::Ramp,
    velocity: f32,
    /// A launch waiting for its quantize point (bank, velocity, beat of the sampler clock).
    pending: Option<(usize, f32, f64)>,
    /// A launch waiting for the fade-out of what is playing.
    restart: Option<(usize, f32)>,
    /// Starts and stops inside the buffer being made, in frame order.
    sched: [Sched; SCHED_MAX],
    nsched: usize,
    reader: ClipReader,
    // The reader and the output splice run on different clocks. The join
    // spans callbacks, but a retrigger or bank change starts with neither.
    join: Option<crate::fx::RepeatSplice>,
    wrapped: bool,
    peak: f32,
}

impl Voice {
    fn new() -> Voice {
        Voice {
            clips: [None, None, None, None],
            bank: 0,
            pos: 0.0,
            playing: false,
            level: 0.0,
            target: 0.0,
            clip_gain: crate::deck::Ramp::at(0.0),
            velocity: 1.0,
            pending: None,
            restart: None,
            sched: [Sched {
                frame: 0,
                bank: 0,
                on: false,
                vel: 0.0,
            }; SCHED_MAX],
            nsched: 0,
            reader: ClipReader::new(),
            join: None,
            wrapped: false,
            peak: 0.0,
        }
    }

    fn start(&mut self, bank: usize, velocity: f32) {
        let Some(c) = self.clips[bank].as_ref() else {
            return;
        };
        self.bank = bank;
        self.pos = (c.audio.sr as f64 / 1000.0 * c.offset_ms.max(0.0) as f64)
            .floor()
            .min(c.audio.frames().saturating_sub(1) as f64);
        self.playing = true;
        self.level = 1.0;
        self.target = 1.0;
        self.clip_gain = crate::deck::Ramp::at(0.0);
        self.velocity = velocity.clamp(0.0, 1.0);
        self.restart = None;
        self.reader.reset();
        self.join = None;
        self.wrapped = false;
    }

    /// Start now; what is playing on this voice fades out first.
    fn launch_now(&mut self, bank: usize, velocity: f32) {
        if self.playing {
            self.restart = Some((bank, velocity));
            self.target = 0.0;
        } else {
            self.start(bank, velocity);
        }
    }

    /// Fade out (Shift + PLAY, a gate release, the sequencer's stop).
    fn fade_out(&mut self) {
        if self.playing {
            self.target = 0.0;
            self.restart = None;
        }
    }

    /// Keep a start or stop for frame `frame` of the buffer being made (more than eight in
    /// one buffer on one pad: the rest are dropped).
    fn schedule(&mut self, frame: usize, bank: usize, on: bool, vel: f32) {
        if self.nsched >= SCHED_MAX {
            return;
        }
        let mut i = self.nsched;
        while i > 0 && self.sched[i - 1].frame as usize > frame {
            self.sched[i] = self.sched[i - 1];
            i -= 1;
        }
        self.sched[i] = Sched {
            frame: frame as u32,
            bank: (bank % BANKS) as u8,
            on,
            vel,
        };
        self.nsched += 1;
    }

    fn run_sched(&mut self, s: Sched) {
        let bank = s.bank as usize;
        if s.on {
            if self.clips[bank].is_some() {
                self.launch_now(bank, s.vel);
            }
        } else if self.playing
            && self.bank == bank
            && self.clips[bank]
                .as_ref()
                .is_some_and(|c| c.mode & MODE_GATE != 0)
        {
            // A note-off only ends gate clips.
            self.fade_out();
        }
    }
}

pub struct Engine {
    voices: Vec<Voice>,
    /// Sampler GAIN and volume fader, as gains.
    pub gain: f32,
    pub volume: f32,
    /// Level of the sampler in the headphones (0 = CUE off).
    pub cue_gain: f32,
    /// Master and CUE levels shared by the direct output and the FX return.
    sends: Option<[crate::deck::Ramp; 2]>,
    pub bpm: f32,
    /// Q: launches wait for the next multiple of `q_beats` on the sampler's clock.
    pub quantize: bool,
    pub q_beats: f64,
    clock: f64,
    buf: Vec<f32>,
    peak: [f32; 2],
    pub seq: Sequencer,
    /// The metronome's sound, its level, and where its playback is (source frames).
    click: Arc<Decoded>,
    pub click_gain: f32,
    click_pos: Option<f64>,
    click_at: [u32; 4],
    nclick: usize,
    /// The last buffer had sound from the slots (`mix` holds it).
    pub sounding: bool,
    /// For the scripted test run: everything works, nothing is heard.
    pub silent: bool,
    /// BPM SYNC is on and the sampler is not the sync master: its beats are held on the
    /// master deck's (`FOLLOW_PHASE`).
    pub follow: bool,
    /// Send directly to `out`. Otherwise the caller processes `mix_mut` through
    /// effects before calling `mix_sends`.
    pub direct: bool,
    /// 0 = master output, 1 = headphones output only.
    pub route: u8,
}

/// The metronome's sound when rekordbox's own click file is not there to read: 42 ms of a
/// 1 kHz tone that dies away quickly.
fn default_click() -> Decoded {
    let (sr, frames) = (44100u32, 1856usize);
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / sr as f32;
        let v = (std::f32::consts::TAU * 1000.0 * t).sin()
            * (-t * 140.0).exp()
            * (1.0 - i as f32 / frames as f32);
        samples.push(v);
        samples.push(v);
    }
    Decoded {
        sr,
        samples,
        raw_frames: frames,
        damaged: 0,
        truncated: false,
    }
}

pub static SAMPLER: Mutex<Option<Box<Engine>>> = Mutex::new(None);

/// Prepare the engine before exposing it to the callback. Allocation and the
/// first writes happen outside the callback's mutex.
pub fn ensure_live_engine() {
    if SAMPLER.lock().is_some() {
        return;
    }
    let prepared = Box::new(Engine::new());
    let mut engine = SAMPLER.lock();
    if engine.is_none() {
        *engine = Some(prepared);
    }
}

/// Pass ownership of a displaced clip back to the caller after releasing the
/// callback's mutex. In an absent engine the input clip is returned instead.
pub fn replace_live_clip(pad: usize, bank: usize, clip: Option<Clip>) -> Option<Clip> {
    let mut engine = SAMPLER.lock();
    match engine.as_mut() {
        Some(e) => e.replace_clip(pad, bank, clip),
        None => clip,
    }
}

/// Return displaced waveform storage after releasing the callback's mutex.
pub fn replace_live_click(click: Arc<Decoded>) -> Arc<Decoded> {
    let mut engine = SAMPLER.lock();
    match engine.as_mut() {
        Some(e) => e.replace_click(click),
        None => click,
    }
}

/// What the Performance pads and SEQ. CALL show of the live engine, published by the audio
/// callback after each period (#60), so the interface reads it without the engine's lock.
pub struct Display {
    /// Four bits per pad: sounding (bit 3) and the bank it sounds from (bits 0-1).
    pads: AtomicU64,
    /// The current pattern (bits 0-2), the reserved one plus one (bits 3-6, 0 for none) and
    /// whether the sequencer plays (bit 7).
    seq: AtomicU64,
    /// Each pattern's length in bars, a byte each.
    bars: AtomicU64,
    /// When it was published (`audio::activity_clock_us`), 0 before the first time.
    at_us: AtomicU64,
}

pub static DISPLAY: Display = Display {
    pads: AtomicU64::new(0),
    seq: AtomicU64::new(0),
    bars: AtomicU64::new(0x0101_0101_0101_0101),
    at_us: AtomicU64::new(0),
};

impl Display {
    /// Audio callback, after the live engine's period: no heap, no locks. Offline copies of
    /// the engine (Sequence Load) never publish.
    pub(crate) fn publish(&self, e: &Engine) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        let pads = e.voices.iter().enumerate().fold(0u64, |bits, (i, v)| {
            if v.playing {
                bits | ((8 | (v.bank as u64 & 3)) << (4 * i))
            } else {
                bits
            }
        });
        let seq = (e.seq.current() as u64 & 7)
            | (e.seq.reserved().map_or(0, |r| (r as u64 & 7) + 1) << 3)
            | (u64::from(e.seq.playing) << 7);
        let bars = (0..8).fold(0u64, |bits, k| {
            bits | (u64::from(e.seq.pattern(k).bars) << (8 * k))
        });
        self.pads.store(pads, Relaxed);
        self.seq.store(seq, Relaxed);
        self.bars.store(bars, Relaxed);
        self.at_us.store(crate::audio::activity_clock_us(), Release);
    }

    /// Whether a callback published within the last 100 ms.
    fn fresh(&self) -> bool {
        let at = self.at_us.load(std::sync::atomic::Ordering::Acquire);
        at != 0 && crate::audio::activity_clock_us().saturating_sub(at) < 100_000
    }

    /// Which of the eight slots from `first` in `bank` were sounding, among those `ready`.
    fn pads(&self, bank: usize, first: usize, ready: [bool; 8]) -> [bool; 8] {
        let pads = self.pads.load(std::sync::atomic::Ordering::Relaxed);
        std::array::from_fn(|i| {
            let nibble = (pads >> (4 * ((first + i) % PADS))) & 15;
            ready[i] && nibble & 8 != 0 && (nibble & 3) as usize == bank % BANKS
        })
    }

    /// The current and reserved patterns, whether the sequencer played, the patterns' bars.
    fn seq(&self) -> (usize, Option<usize>, bool, [u8; 8]) {
        use std::sync::atomic::Ordering::Relaxed;
        let (seq, bars) = (self.seq.load(Relaxed), self.bars.load(Relaxed));
        let reserved = (seq >> 3) & 15;
        (
            (seq & 7) as usize,
            (reserved != 0).then(|| reserved as usize - 1),
            seq & 128 != 0,
            std::array::from_fn(|k| (bars >> (8 * k)) as u8),
        )
    }
}

/// For the Performance pads: which of the eight slots from `first` in `bank` are sounding,
/// among those `ready`. Display only: it never waits for the engine (#60). Without a running
/// output it takes the engine's lock only if it is free.
pub fn pads_playing(bank: usize, first: usize, ready: [bool; 8]) -> [bool; 8] {
    if !ready.iter().any(|&r| r) {
        return [false; 8];
    }
    if DISPLAY.fresh() {
        return DISPLAY.pads(bank, first, ready);
    }
    SAMPLER
        .try_lock()
        .and_then(|engine| {
            engine.as_ref().map(|engine| {
                std::array::from_fn(|i| ready[i] && engine.slot_state(first + i, bank).0)
            })
        })
        .unwrap_or([false; 8])
}

/// For SEQ. CALL: the current and reserved patterns, whether the sequencer plays, and each
/// pattern's length in bars. Display only, like `pads_playing`.
pub fn seq_display() -> (usize, Option<usize>, bool, [u8; 8]) {
    if DISPLAY.fresh() {
        return DISPLAY.seq();
    }
    match SAMPLER.try_lock().as_deref().and_then(Option::as_ref) {
        Some(e) => (
            e.seq.current(),
            e.seq.reserved(),
            e.seq.playing,
            std::array::from_fn(|k| e.seq.pattern(k).bars),
        ),
        None => (0, None, false, [1; 8]),
    }
}

/// The sampler's beat clock at the start of the next buffer (f64 bits). The decks' BEAT SYNC
/// reads it while the sampler is the sync master.
pub static CLOCK_BITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The master deck's place in its beat (0..1, f64 bits; NaN: it is not playing or has no
/// grid), written by the audio callback before the sampler runs. BPM SYNC holds the
/// sampler's clock on it.
pub static FOLLOW_PHASE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(f64::NAN.to_bits());

/// The sampler's beat phase minus the master's, wrapped to -0.5..0.5 beats.
pub fn phase_diff(own: f64, master: f64) -> f64 {
    (own - master + 0.5).rem_euclid(1.0) - 0.5
}

impl Engine {
    pub fn new() -> Engine {
        let mut buf = vec![0.0; crate::fx::SCRATCH_SAMPLES];
        // A zeroed allocation can map pages lazily. Write every page here
        // before the sampler's first audio callback (#110).
        buf.fill(std::hint::black_box(0.0));
        Engine {
            voices: (0..PADS).map(|_| Voice::new()).collect(),
            gain: 1.0,
            volume: 1.0,
            cue_gain: 0.0,
            sends: None,
            bpm: 120.0,
            quantize: false,
            q_beats: 1.0,
            clock: 0.0,
            buf,
            peak: [0.0; 2],
            seq: Sequencer::new(),
            click: Arc::new(default_click()),
            click_gain: METRONOME_GAINS[1],
            click_pos: None,
            click_at: [0; 4],
            nclick: 0,
            sounding: false,
            silent: false,
            follow: false,
            direct: true,
            route: 0,
        }
    }

    /// Replace the metronome sound and return the retired waveform.
    fn replace_click(&mut self, click: Arc<Decoded>) -> Arc<Decoded> {
        if click.frames() < 2 {
            return click;
        }
        self.click_pos = None;
        std::mem::replace(&mut self.click, click)
    }

    /// Sequencer PLAY: the pattern starts from its beginning, and the sampler's beat clock
    /// with it, so that Q launches and the pattern share one grid.
    pub fn seq_play(&mut self) {
        if self.seq.playing {
            return;
        }
        // While the sampler follows the master deck, the pattern starts at the master's place
        // in its beat, so its beats fall on the master's from the first one.
        let m = f64::from_bits(FOLLOW_PHASE.load(std::sync::atomic::Ordering::Relaxed));
        let start = if self.follow && m.is_finite() {
            m.clamp(0.0, 0.999)
        } else {
            0.0
        };
        let shift = self.clock - start;
        for v in self.voices.iter_mut() {
            if let Some(p) = v.pending.as_mut() {
                p.2 -= shift;
            }
        }
        self.clock = start;
        self.seq.play_from(start);
    }

    /// The sampler's beat clock (beats since it was last set).
    pub fn clock(&self) -> f64 {
        self.clock
    }

    /// Every loaded slot's clip (pad, bank), for a copy of the engine.
    pub fn clip(&self, pad: usize, bank: usize) -> Option<&Clip> {
        self.voices[pad % PADS].clips[bank % BANKS].as_ref()
    }

    /// One pass of the current pattern as audio (interleaved stereo at `rate`), made away
    /// from the audio thread on a copy of the engine: what Sequence Load puts on a deck. The
    /// second of two passes is taken, so a sample that rings over the end of the pattern is
    /// there at its start, as it is when the pattern goes round. The slots' own gains count;
    /// the sampler's GAIN and fader do not.
    pub fn render_pattern(&self, rate: u32) -> Option<Vec<f32>> {
        let pat = self.seq.pattern(self.seq.current()).clone();
        if !pat.events.iter().any(|e| e.on) {
            return None;
        }
        let mut e = Engine::new();
        for pad in 0..PADS {
            for bank in 0..BANKS {
                if let Some(c) = self.clip(pad, bank) {
                    e.set_clip(pad, bank, Some(c.clone()));
                }
            }
        }
        e.bpm = self.bpm;
        let mut p = pat.clone();
        p.events.iter_mut().for_each(|ev| ev.fresh = false);
        e.seq.set_pattern(0, &p);
        e.seq.select(0, 0.0);
        e.seq_play();
        let frames =
            (pat.beats() * 60.0 / e.bpm.clamp(40.0, 499.0) as f64 * rate as f64).round() as usize;
        let mut out = vec![0.0f32; frames * 4];
        for chunk in out.chunks_mut(1024) {
            e.process(chunk, &mut [], rate);
        }
        Some(out.split_off(frames * 2))
    }

    /// The sampler's mix of the last buffer when it was not sent out directly: (master part,
    /// headphones part), before the rack and output gains. The mix callback splits
    /// its output at `fx::SCRATCH_SAMPLES`, the size reserved when the engine was made.
    pub fn mix_mut(&mut self, n: usize) -> &mut [f32] {
        if !self.sounding {
            self.buf[..n * 2].iter_mut().for_each(|v| *v = 0.0);
        }
        &mut self.buf[..n * 2]
    }
    fn out_gains(&self) -> (f32, f32) {
        if self.silent {
            (0.0, 0.0)
        } else if self.route == 1 {
            (0.0, self.gain * self.volume)
        } else {
            (self.gain * self.volume, self.gain * self.cue_gain)
        }
    }

    /// Sequencer stop: back to the start, REC off, and every pad stops (rekordbox sends
    /// all-notes-off to the 16 tracks).
    pub fn seq_stop(&mut self) {
        self.seq.stop();
        for v in self.voices.iter_mut() {
            v.pending = None;
            v.fade_out();
        }
    }

    /// A pad was pressed (a voice plays or waits for its quantize point).
    pub(crate) fn wants_to_play(&self) -> bool {
        self.voices.iter().any(|v| v.playing || v.pending.is_some())
    }

    /// Abort sound and pending launches after a device loss without discarding any clips.
    pub(crate) fn stop_for_output_loss(&mut self) {
        self.seq.stop();
        for v in &mut self.voices {
            v.playing = false;
            v.pending = None;
            v.restart = None;
            v.nsched = 0;
        }
        self.click_pos = None;
        self.nclick = 0;
        self.sounding = false;
    }

    /// Put a clip in a slot (or take it out); whatever the slot was playing stops at once.
    fn set_clip(&mut self, pad: usize, bank: usize, clip: Option<Clip>) {
        drop(self.replace_clip(pad, bank, clip));
    }

    #[cfg(test)]
    pub(crate) fn set_test_clip(&mut self, pad: usize, bank: usize, clip: Clip) {
        self.set_clip(pad, bank, Some(clip));
    }

    fn replace_clip(&mut self, pad: usize, bank: usize, clip: Option<Clip>) -> Option<Clip> {
        let v = &mut self.voices[pad % PADS];
        if v.bank == bank % BANKS {
            v.playing = false;
            v.restart = None;
        }
        if matches!(v.pending, Some((b, _, _)) if b == bank % BANKS) {
            v.pending = None;
        }
        std::mem::replace(&mut v.clips[bank % BANKS], clip)
    }

    pub fn clip_mut(&mut self, pad: usize, bank: usize) -> Option<&mut Clip> {
        self.voices[pad % PADS].clips[bank % BANKS].as_mut()
    }

    /// PLAY pressed (a note-on in rekordbox): start the clip, from its start if it is playing.
    /// With the sequencer's REC armed, the first press starts the pattern, and the press is
    /// recorded. Loop samples are not recorded: the answer is then `true` (rekordbox shows
    /// "Loop record error").
    pub fn launch(&mut self, pad: usize, bank: usize, velocity: f32) -> bool {
        let Some(mode) = self.voices[pad % PADS].clips[bank % BANKS]
            .as_ref()
            .map(|c| c.mode)
        else {
            return false;
        };
        let mut loop_refused = false;
        if self.seq.rec {
            if !self.seq.playing {
                self.seq_play();
            }
            if mode & MODE_LOOP != 0 {
                loop_refused = true;
            } else {
                self.seq
                    .note_on(pad % PADS, bank % BANKS, velocity, mode & MODE_GATE != 0);
            }
        }
        let (quantize, q, clock) = (self.quantize, self.q_beats.max(1.0 / 32.0), self.clock);
        let v = &mut self.voices[pad % PADS];
        if quantize {
            let at = (clock / q).ceil() * q;
            v.pending = Some((bank % BANKS, velocity, at));
        } else {
            v.launch_now(bank % BANKS, velocity);
        }
        loop_refused
    }

    /// PLAY released, or Shift + PLAY (`force`): only gate clips stop on a release; a launch
    /// still waiting for its quantize point is dropped with them.
    pub fn stop(&mut self, pad: usize, bank: usize, force: bool) {
        let v = &mut self.voices[pad % PADS];
        let gate = v.clips[bank % BANKS]
            .as_ref()
            .is_some_and(|c| c.mode & MODE_GATE != 0);
        if !(force || gate) {
            return;
        }
        if gate && !force {
            self.seq.note_off(pad % PADS, bank % BANKS);
        }
        let v = &mut self.voices[pad % PADS];
        if matches!(v.pending, Some((b, _, _)) if b == bank % BANKS) {
            v.pending = None;
        }
        if v.playing && v.bank == bank % BANKS {
            v.fade_out();
        }
    }

    /// For the panel: is this slot sounding, and how far through its clip (0..1).
    pub fn slot_state(&self, pad: usize, bank: usize) -> (bool, f32) {
        let v = &self.voices[pad % PADS];
        if !(v.playing && v.bank == bank % BANKS) {
            return (false, 0.0);
        }
        let frames = v.clips[v.bank]
            .as_ref()
            .map(|c| c.audio.frames())
            .unwrap_or(1)
            .max(1);
        (true, (v.pos / frames as f64) as f32)
    }

    pub(crate) fn slot_pending(&self, pad: usize, bank: usize) -> bool {
        self.voices[pad % PADS]
            .pending
            .is_some_and(|(pending_bank, _, _)| pending_bank == bank % BANKS)
    }

    /// Peak of a pad since the last call (for its level meter), and of the sampler's output.
    pub fn take_pad_peak(&mut self, pad: usize) -> f32 {
        std::mem::take(&mut self.voices[pad % PADS].peak)
    }
    pub fn take_peak(&mut self) -> [f32; 2] {
        std::mem::take(&mut self.peak)
    }

    /// Add the sampler to `out` (interleaved stereo) and, with CUE on, to the headphones.
    pub fn process(&mut self, out: &mut [f32], cue: &mut [f32], rate: u32) {
        // The audio mixer already splits both routes at this bound. Also keep
        // direct rendering safe for callers that provide a whole offline buffer.
        if self.direct && out.len() > self.buf.len() {
            let cap = self.buf.len();
            let cue = if cue.len() >= out.len() { cue } else { &mut [] };
            for (i, block) in out.chunks_mut(cap).enumerate() {
                let start = i * cap;
                let cue_part = cue.get_mut(start..start + block.len()).unwrap_or(&mut []);
                self.process(block, cue_part, rate);
            }
            return;
        }
        let n = out.len() / 2;
        if n == 0 {
            return;
        }
        let mut beats_per_frame = self.bpm.clamp(40.0, 499.0) as f64 / 60.0 / rate.max(1) as f64;
        if self.follow {
            // BPM SYNC: the clock runs a little faster or slower until its beats are on the
            // master deck's (the same correction the decks' BEAT SYNC uses).
            let m = f64::from_bits(FOLLOW_PHASE.load(std::sync::atomic::Ordering::Relaxed));
            if m.is_finite() {
                beats_per_frame *=
                    1.0 + crate::audio::sync_correction(phase_diff(self.clock.rem_euclid(1.0), m));
            }
        }
        let (c0, c1) = (self.clock, self.clock + n as f64 * beats_per_frame);
        self.clock = c1;
        CLOCK_BITS.store(c1.to_bits(), std::sync::atomic::Ordering::Relaxed);
        // The sequencer: its events of this buffer go to their pads, each with its frame.
        self.nclick = 0;
        {
            let Engine {
                seq,
                voices,
                click_at,
                nclick,
                ..
            } = self;
            seq.advance(
                n,
                beats_per_frame,
                |frame, e| {
                    voices[e.pad as usize % PADS].schedule(frame, e.bank as usize, e.on, e.vel)
                },
                |frame| {
                    if *nclick < click_at.len() {
                        click_at[*nclick] = frame as u32;
                        *nclick += 1;
                    }
                },
            );
        }
        // A quantized launch that falls inside this buffer starts at its frame.
        for v in self.voices.iter_mut() {
            if let Some((bank, vel, at)) = v.pending {
                if at < c1 {
                    v.schedule(
                        (((at - c0) / beats_per_frame).max(0.0) as usize).min(n - 1),
                        bank,
                        true,
                        vel,
                    );
                    v.pending = None;
                }
            }
        }
        self.sounding = self.voices.iter().any(|v| v.playing || v.nsched > 0);
        if self.sounding {
            self.render_voices(rate, n);
            if self.direct {
                self.mix_sends(out, cue, rate);
            }
        } else if self.direct {
            // No pads or FX tails. The next launch starts at its own levels.
            self.sends = None;
        }
        self.render_click(out, rate, n);
    }

    fn render_voices(&mut self, rate: u32, n: usize) {
        let buf = &mut self.buf[..n * 2];
        buf.iter_mut().for_each(|v| *v = 0.0);
        let fade_frames = (FADE_SECS * rate as f32).round().max(1.0);
        let fade_k = fade_frames.recip();
        let hop = ((rate as usize) / 50).clamp(64, 4096);
        let bpm = self.bpm;
        for v in self.voices.iter_mut() {
            let (mut k, mut i) = (0usize, 0usize);
            while i < n {
                while k < v.nsched && v.sched[k].frame as usize <= i {
                    let s = v.sched[k];
                    k += 1;
                    v.run_sched(s);
                }
                if !v.playing {
                    // Nothing sounds until the next start, if there is one in this buffer.
                    if k < v.nsched {
                        i = (v.sched[k].frame as usize).max(i + 1).min(n);
                        if i >= n {
                            break;
                        }
                        continue;
                    }
                    break;
                }
                let Some(c) = v.clips[v.bank].as_ref() else {
                    v.playing = false;
                    continue;
                };
                let frames = c.audio.frames();
                if frames < 2 {
                    v.playing = false;
                    continue;
                }
                let ratio = c.audio.sr as f64 / rate.max(1) as f64;
                let looped = c.mode & MODE_LOOP != 0;
                let speed = if looped && c.sync && c.bpm > 0.0 {
                    (bpm / c.bpm).clamp(0.25, 4.0) as f64
                } else {
                    1.0
                };
                let step = ratio * speed;
                let pitch_step = if c.mt { ratio } else { step };
                let (l, r) = v.reader.frame(&c.audio, v.pos, step, pitch_step, hop, rate);
                let target = if !c.mute && c.gain.is_finite() {
                    c.gain
                } else {
                    0.0
                };
                v.clip_gain.set(target, fade_frames);
                // Splice in output frames so SYNC, MT and a different device
                // rate keep the same duration. Never shorten a cycle or read
                // past its end to get outgoing samples. Preserve the gain,
                // gate and note-off envelopes on both sides of the seam.
                let [l, r] = if looped {
                    let fade = if std::mem::take(&mut v.wrapped) {
                        let period = ((frames - 1) as f64 / step) as usize;
                        crate::fx::splice_frames(rate as f32, period)
                    } else {
                        0
                    };
                    v.join
                        .get_or_insert_with(Default::default)
                        .frame([l, r], fade)
                } else {
                    v.join = None;
                    v.wrapped = false;
                    [l, r]
                };
                // The ordinary one-shot stops at the same source position. Approach
                // that cutoff over the last 3 ms of output, even when rates differ.
                // The loop join above does not taper the entire pad to zero.
                let tail = if looped {
                    1.0
                } else {
                    (((frames - 1) as f64 - v.pos) / (step * fade_frames as f64)).clamp(0.0, 1.0)
                        as f32
                };
                let g = v.clip_gain.next() * v.velocity * v.level * tail;
                let (l, r) = (l * g, r * g);
                buf[i * 2] += l;
                buf[i * 2 + 1] += r;
                v.peak = v.peak.max(l.abs()).max(r.abs());
                v.pos += step;
                if v.pos >= (frames - 1) as f64 {
                    if looped {
                        // A very short synced clip can turn more than once
                        // in one output frame. Keep its fractional remainder.
                        v.pos %= (frames - 1) as f64;
                        v.reader.reset();
                        v.wrapped = true;
                    } else {
                        // One-shot end: back to the start and stop.
                        v.playing = false;
                        v.pos = 0.0;
                    }
                }
                if v.level != v.target {
                    v.level += (v.target - v.level).clamp(-fade_k, fade_k);
                    if v.level <= 0.0 && v.target <= 0.0 {
                        v.playing = false;
                        v.pos = 0.0;
                        if let Some((bank, vel)) = v.restart.take() {
                            v.start(bank, vel);
                        }
                    }
                }
                i += 1;
            }
            // Starts and stops the loop did not reach (the pad was silent to the end).
            while k < v.nsched {
                let s = v.sched[k];
                k += 1;
                v.run_sched(s);
            }
            v.nsched = 0;
        }
    }

    /// Apply the same 5 ms level change to dry pads and FX returns, including
    /// tails. Route exclusions and scripted silence must take effect immediately.
    pub(crate) fn mix_sends(&mut self, out: &mut [f32], cue: &mut [f32], rate: u32) {
        use crate::deck::Ramp;
        if self.silent {
            self.sends = Some([Ramp::at(0.0); 2]);
            return;
        }
        let (main, phones) = self.out_gains();
        let [main, phones] = [main, phones].map(|v| if v.is_finite() { v } else { 0.0 });
        let [master, monitor] = self
            .sends
            .get_or_insert_with(|| [Ramp::at(main), Ramp::at(phones)]);
        let frames = (0.005 * rate as f32).round();
        if self.route == 1 {
            *master = Ramp::at(0.0);
        } else {
            master.set(main, frames);
        }
        monitor.set(phones, frames);
        let have_cue = cue.len() >= out.len();
        let mut peak = self.peak;
        for i in 0..out.len() / 2 {
            let (g, cue_g) = (master.next(), monitor.next());
            let (l, r) = (self.buf[i * 2], self.buf[i * 2 + 1]);
            out[i * 2] += l * g;
            out[i * 2 + 1] += r * g;
            peak[0] = peak[0].max((l * g).abs());
            peak[1] = peak[1].max((r * g).abs());
            if have_cue && cue_g > 0.0 {
                cue[i * 2] += l * cue_g;
                cue[i * 2 + 1] += r * cue_g;
            }
        }
        self.peak = peak;
    }

    /// The metronome: its click starts on the frames the sequencer named. It goes to the
    /// master output at its own level (not through the sampler's GAIN and volume).
    fn render_click(&mut self, out: &mut [f32], rate: u32, n: usize) {
        if self.nclick == 0 && self.click_pos.is_none() {
            return;
        }
        let frames = self.click.frames();
        let step = self.click.sr as f64 / rate.max(1) as f64;
        let g = if self.silent { 0.0 } else { self.click_gain };
        let mut k = 0;
        for i in 0..n {
            while k < self.nclick && self.click_at[k] as usize <= i {
                self.click_pos = Some(0.0);
                k += 1;
            }
            let Some(pos) = self.click_pos else {
                if k >= self.nclick {
                    break;
                }
                continue;
            };
            let j = pos as usize;
            if j + 1 >= frames {
                self.click_pos = None;
                continue;
            }
            let f = (pos - j as f64) as f32;
            let s = &self.click.samples;
            out[i * 2] += (s[j * 2] + (s[j * 2 + 2] - s[j * 2]) * f) * g;
            out[i * 2 + 1] += (s[j * 2 + 1] + (s[j * 2 + 3] - s[j * 2 + 1]) * f) * g;
            self.click_pos = Some(pos + step);
        }
        self.nclick = 0;
    }
}

#[cfg(test)]
mod wrap_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn sampler_scratch_is_resident_before_the_first_render() {
        let engine = Engine::new();
        // SAFETY: this sysconf query takes no pointer or mutable state.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        let address = engine.buf.as_ptr().addr();
        let first_page = address / page_size * page_size;
        let len = address - first_page + std::mem::size_of_val(&engine.buf[..]);
        let mut pages = vec![0u8; len.div_ceil(page_size)];
        // SAFETY: each queried page intersects the live buffer. mincore consults the
        // page mappings without reading the buffer and writes one byte per page.
        let result =
            unsafe { libc::mincore(first_page as *mut libc::c_void, len, pages.as_mut_ptr()) };
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
        assert!(pages.iter().all(|p| p & 1 != 0), "{pages:?}");
    }

    fn clip(frames: usize, mode: u8) -> Clip {
        let samples = (0..frames * 2).map(|_| 0.5f32).collect();
        Clip {
            audio: Arc::new(Decoded {
                sr: 44100,
                samples,
                raw_frames: frames,
                damaged: 0,
                truncated: false,
            }),
            mode,
            gain: 1.0,
            sync: true,
            mt: true,
            bpm: 0.0,
            offset_ms: 0.0,
            mute: false,
        }
    }

    fn run(e: &mut Engine, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        e.process(&mut out, &mut [], 44100);
        out
    }

    #[test]
    fn swapping_clips_stops_the_old_voice_and_returns_its_last_audio_reference() {
        let mut engine = Engine::new();
        let old = clip(1000, MODE_LOOP);
        let weak = Arc::downgrade(&old.audio);
        assert!(engine.replace_clip(0, 0, Some(old)).is_none());
        engine.launch(0, 0, 1.0);
        assert!(engine.slot_state(0, 0).0);
        let retired = engine.replace_clip(0, 0, Some(clip(2000, 0))).unwrap();
        assert!(!engine.slot_state(0, 0).0);
        assert_eq!(engine.clip(0, 0).unwrap().audio.raw_frames, 2000);
        assert_eq!(weak.strong_count(), 1);
        drop(retired);
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn the_published_pad_display_matches_the_engine() {
        // #60: the Performance pads and SEQ. CALL read this instead of the engine's lock.
        let display = Display {
            pads: AtomicU64::new(0),
            seq: AtomicU64::new(0),
            bars: AtomicU64::new(0),
            at_us: AtomicU64::new(0),
        };
        let mut e = Engine::new();
        for (pad, bank) in [(1, 0), (5, 2), (9, 3), (15, 1)] {
            e.set_clip(pad, bank, Some(clip(100_000, MODE_LOOP)));
            e.launch(pad, bank, 1.0);
        }
        run(&mut e, 512);
        display.publish(&e);
        let ready = [true, true, false, true, true, true, true, true];
        for bank in 0..BANKS {
            for first in [0, 8] {
                let want: [bool; 8] =
                    std::array::from_fn(|i| ready[i] && e.slot_state(first + i, bank).0);
                assert_eq!(
                    display.pads(bank, first, ready),
                    want,
                    "bank {bank}, slots from {first}"
                );
            }
        }
        assert!(display.pads(2, 0, [true; 8])[5] && !display.pads(0, 0, [true; 8])[5]);
        let want = (
            e.seq.current(),
            e.seq.reserved(),
            e.seq.playing,
            std::array::from_fn(|k| e.seq.pattern(k).bars),
        );
        assert_eq!(display.seq(), want);
    }

    #[test]
    fn a_one_shot_plays_once_and_stops() {
        let mut e = Engine::new();
        e.set_clip(0, 0, Some(clip(1000, 0)));
        e.launch(0, 0, 1.0);
        let out = run(&mut e, 2000);
        assert!((out[2 * 500] - 0.5).abs() < 1e-3, "{}", out[2 * 500]);
        assert_eq!(out[2 * 1500], 0.0);
        assert!(!e.slot_state(0, 0).0);
        // A release does not stop a one-shot (only gate modes stop on mouse-up).
        e.launch(0, 0, 1.0);
        e.stop(0, 0, false);
        let out = run(&mut e, 600);
        assert!((out[2 * 500] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn a_loop_keeps_going_and_a_gate_stops_on_release() {
        let mut e = Engine::new();
        e.set_clip(1, 0, Some(clip(1000, MODE_LOOP)));
        e.set_clip(2, 0, Some(clip(100_000, MODE_GATE)));
        e.launch(1, 0, 1.0);
        e.launch(2, 0, 1.0);
        let out = run(&mut e, 5000);
        assert!(
            (out[2 * 4000] - 1.0).abs() < 1e-3,
            "loop and gate together: {}",
            out[2 * 4000]
        );
        e.stop(1, 0, false);
        e.stop(2, 0, false);
        let out = run(&mut e, 5000);
        assert!(
            (out[2 * 4000] - 0.5).abs() < 1e-3,
            "only the loop is left: {}",
            out[2 * 4000]
        );
        assert!(e.slot_state(1, 0).0 && !e.slot_state(2, 0).0);
        // Shift + PLAY stops the loop too.
        e.stop(1, 0, true);
        let out = run(&mut e, 5000);
        assert_eq!(out[2 * 4000], 0.0);
    }

    #[test]
    fn one_pad_position_plays_one_bank_at_a_time() {
        let mut e = Engine::new();
        e.set_clip(0, 0, Some(clip(100_000, MODE_LOOP)));
        e.set_clip(0, 1, Some(clip(100_000, MODE_LOOP)));
        e.launch(0, 0, 1.0);
        run(&mut e, 1000);
        e.launch(0, 1, 1.0);
        let out = run(&mut e, 4000);
        assert!((out[2 * 3000] - 0.5).abs() < 1e-3, "{}", out[2 * 3000]);
        assert!(!e.slot_state(0, 0).0 && e.slot_state(0, 1).0);
    }

    #[test]
    fn a_quantized_launch_waits_for_the_next_beat() {
        let mut e = Engine::new();
        e.quantize = true;
        e.bpm = 120.0;
        e.set_clip(0, 0, Some(clip(100_000, 0)));
        // Move the clock a quarter of a beat on (a beat is 22050 frames at 120 BPM).
        run(&mut e, 5512);
        e.launch(0, 0, 1.0);
        let out = run(&mut e, 22050);
        let first = (0..22050).find(|i| out[i * 2] != 0.0).unwrap();
        assert!((first as i64 - (22050 - 5512)).abs() <= 2, "{first}");
    }

    #[test]
    fn a_synced_loop_follows_the_sampler_bpm() {
        let mut e = Engine::new();
        let mut c = clip(44100, MODE_LOOP);
        c.bpm = 120.0;
        c.mt = false;
        e.set_clip(0, 0, Some(c));
        e.bpm = 60.0;
        e.launch(0, 0, 1.0);
        run(&mut e, 22050);
        // Half speed: after half a second it is a quarter of the way through.
        assert!(
            (e.slot_state(0, 0).1 - 0.25).abs() < 0.01,
            "{}",
            e.slot_state(0, 0).1
        );
    }

    #[test]
    fn max_mixer_block_needs_no_heap_with_direct_and_fx_routes() {
        let samples = crate::fx::SCRATCH_SAMPLES;
        for direct in [false, true] {
            let mut e = Engine::new();
            e.direct = direct;
            e.set_clip(0, 0, Some(clip(48_000, 0)));
            e.bpm = 120.0;
            e.voices[0].pending = Some((0, 1.0, 0.25)); // 6000 frames at 48 kHz
            let mut out = vec![0.0; samples];
            let mut cue = vec![0.0; samples];
            let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                e.process(&mut out, &mut cue, 48_000);
                if !direct {
                    out.copy_from_slice(e.mix_mut(samples / 2));
                }
            });
            assert_eq!(heap, 0);
            assert!(out[..12_000].iter().all(|&v| v == 0.0));
            assert!(out[12_320] > 0.45);

            e.voices[0].playing = false;
            let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                e.process(&mut out, &mut cue, 48_000);
                assert!(e.mix_mut(samples / 2).iter().all(|&v| v == 0.0));
            });
            assert_eq!(heap, 0);
        }
    }

    #[test]
    fn clip_gain_and_mute_ramp_to_exact_endpoints_across_buffers() {
        fn changed(rate: u32, split: usize) -> Vec<f32> {
            let frames = (FADE_SECS * rate as f32).round() as usize;
            let mut e = Engine::new();
            e.set_clip(0, 0, Some(clip(2000, MODE_LOOP)));
            e.launch(0, 0, 1.0);
            let mut out = vec![0.0; frames * 2 * 5];
            for (block, target) in
                out.chunks_mut(2 * frames)
                    .zip([Some(1.0), Some(2.0), None, Some(0.5), Some(0.5)])
            {
                let clip = e.clip_mut(0, 0).unwrap();
                clip.mute = target.is_none();
                clip.gain = target.unwrap_or(2.0);
                for chunk in block.chunks_mut(split * 2) {
                    e.process(chunk, &mut [], rate);
                }
            }
            assert!(out[0] > 0.0 && out[0] < 0.01);
            for (block, target) in out.chunks(2 * frames).zip([0.5, 1.0, 0.0, 0.25, 0.25]) {
                assert_eq!(&block[block.len() - 2..], &[target; 2]);
                assert!(block.chunks_exact(2).all(|s| s[0] == s[1]));
            }
            assert!(out[4 * frames] > 0.98); // mute is not a hard cut
            out
        }
        for rate in [48_000, 96_000] {
            assert_eq!(changed(rate, 1), changed(rate, 37));
        }
    }

    #[test]
    fn one_shot_end_has_a_rate_scaled_taper_at_the_unchanged_cutoff() {
        for rate in [44_100, 48_000, 96_000] {
            let mut e = Engine::new();
            e.set_clip(0, 0, Some(clip(4411, 0))); // exactly 100 ms before the cutoff
            e.launch(0, 0, 1.0);
            let end = rate as usize / 10;
            let fade = (FADE_SECS * rate as f32).round() as usize;
            let mut out = vec![0.0; (end + 2) * 2];
            for block in out.chunks_mut(61 * 2) {
                e.process(block, &mut [], rate);
            }
            assert_eq!(out[(end - fade - 2) * 2], 0.5);
            assert!((out[(end - fade / 2) * 2] - 0.25).abs() < 0.005);
            assert!(out[(end - 1) * 2].abs() < 0.005);
            // Fractional source positions can accrue rounding smaller than a sample.
            assert!(out[end * 2..end * 2 + 2].iter().all(|v| v.abs() < 1e-8));
            assert!(out[end * 2 + 2..].iter().all(|&v| v == 0.0));
            assert!(!e.slot_state(0, 0).0);
        }
    }

    #[test]
    fn sampler_sends_ramp_for_five_ms_on_direct_and_fx_paths() {
        fn render(rate: u32, block: usize, direct: bool) -> (Vec<f32>, Vec<f32>) {
            let frames = rate as usize / 200;
            let mut e = Engine::new();
            e.direct = direct;
            let mut pad = clip(8192, 0);
            Arc::get_mut(&mut pad.audio).unwrap().sr = rate;
            e.set_clip(0, 0, Some(pad));
            e.launch(0, 0, 1.0);
            let mut out = vec![0.0; 6 * frames];
            let mut cue = vec![0.0; out.len()];
            let ((), heap) = crate::rt_guard::forbid_alloc(|| {
                let levels = [(1.0, 1.0, 0.0), (0.5, 0.0, 1.0), (1.0, 1.0, 0.0)];
                let sections = out.chunks_mut(2 * frames).zip(cue.chunks_mut(2 * frames));
                for ((o, c), (gain, volume, send)) in sections.zip(levels) {
                    e.gain = gain;
                    e.volume = volume;
                    e.cue_gain = send;
                    for (o, c) in o.chunks_mut(block * 2).zip(c.chunks_mut(block * 2)) {
                        e.process(o, c, rate);
                        if !direct {
                            // Unity rack return. The callback applies these gains after FX.
                            e.mix_sends(o, c, rate);
                        }
                    }
                }
            });
            assert_eq!(heap, 0);
            assert_eq!(e.take_peak(), [0.5; 2]);
            for (i, (master, phones)) in [(0.5, 0.0), (0.0, 0.25), (0.5, 0.0)]
                .into_iter()
                .enumerate()
            {
                let end = (i + 1) * 2 * frames;
                assert_eq!(&out[end - 2..end], &[master; 2]);
                assert_eq!(&cue[end - 2..end], &[phones; 2]);
            }
            for signal in [&out, &cue] {
                for w in signal[2 * frames - 2..].windows(3) {
                    assert!((w[2] - w[0]).abs() <= 0.51 / frames as f32);
                }
            }
            (out, cue)
        }
        for rate in [48_000, 96_000, 192_000] {
            let expected = render(rate, 1024, true);
            assert_eq!(expected, render(rate, 37, false));
            assert_eq!(expected, render(rate, 1, true));
        }
    }

    #[test]
    fn sampler_fx_tail_obeys_headphones_only_and_silent_immediately() {
        let mut e = Engine::new();
        e.direct = false;
        let mut out = [0.0; 32];
        let mut cue = [0.0; 32];
        e.mix_mut(16).fill(0.5);
        e.mix_sends(&mut out, &mut cue, 48_000);
        assert_eq!(out, [0.5; 32]);
        out.fill(0.0);
        e.route = 1;
        e.mix_sends(&mut out, &mut cue, 48_000);
        assert_eq!(out, [0.0; 32]);
        assert!(cue[0] > 0.0 && cue[0] < cue[31]);
        cue.fill(0.0);
        e.silent = true;
        e.mix_sends(&mut out, &mut cue, 48_000);
        assert_eq!(out, [0.0; 32]);
        assert_eq!(cue, [0.0; 32]);
    }

    #[test]
    fn gain_volume_and_cue() {
        let mut e = Engine::new();
        e.set_clip(0, 0, Some(clip(100_000, 0)));
        e.gain = 0.5;
        e.volume = 0.5;
        e.cue_gain = 1.0;
        e.launch(0, 0, 0.5);
        let mut out = vec![0.0; 2000];
        let mut cue = vec![0.0; 2000];
        e.process(&mut out, &mut cue, 44100);
        assert!((out[1000] - 0.5 * 0.5 * 0.25).abs() < 1e-4, "{}", out[1000]);
        assert!((cue[1000] - 0.5 * 0.5 * 0.5).abs() < 1e-4, "{}", cue[1000]);
    }

    fn ev(t: f64, pad: u8, on: bool) -> crate::sequencer::Event {
        crate::sequencer::Event {
            t,
            pad,
            bank: 0,
            on,
            vel: 1.0,
            fresh: false,
        }
    }

    /// Run in buffers of `block` frames (as the audio callback does).
    fn run_blocks(e: &mut Engine, frames: usize, block: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * 2];
        let mut done = 0;
        while done < frames {
            let n = block.min(frames - done);
            e.process(&mut out[done * 2..(done + n) * 2], &mut [], 44100);
            done += n;
        }
        out
    }

    #[test]
    fn a_pattern_starts_its_pads_on_the_exact_frame_every_pass() {
        for block in [64usize, 512, 4096] {
            let mut e = Engine::new();
            e.bpm = 120.0;
            e.set_clip(0, 0, Some(clip(1000, 0)));
            e.set_clip(5, 0, Some(clip(1000, 0)));
            e.seq.set_pattern(
                0,
                &crate::sequencer::Pattern {
                    bars: 1,
                    events: vec![ev(0.0, 0, true), ev(2.5, 5, true)],
                },
            );
            e.seq_play();
            let out = run_blocks(&mut e, 88200 * 3, block);
            let starts: Vec<usize> = (0..out.len() / 2)
                .filter(|i| out[i * 2] != 0.0 && (*i == 0 || out[i * 2 - 2] == 0.0))
                .collect();
            // One bar at 120 BPM is 88200 frames; beat 2.5 is 55125 frames in.
            assert_eq!(
                starts,
                vec![0, 55125, 88200, 88200 + 55125, 176400, 176400 + 55125],
                "block {block}"
            );
            assert_eq!(e.seq.passes, 2);
        }
    }

    #[test]
    fn pressing_a_pad_with_rec_armed_starts_the_pattern_and_records_the_press() {
        let mut e = Engine::new();
        e.bpm = 120.0;
        e.quantize = true;
        e.set_clip(0, 0, Some(clip(1000, 0)));
        e.set_clip(1, 0, Some(clip(1000, MODE_LOOP)));
        run(&mut e, 5000);
        e.seq.set_rec(true);
        assert!(!e.seq.playing);
        assert!(!e.launch(0, 0, 1.0));
        assert!(e.seq.playing && e.seq.rec);
        // The pattern and the clock start together, so the quantized press sounds at once.
        let out = run(&mut e, 22050 + 6000);
        assert!(out[0] != 0.0);
        // A second press a little after beat 1: recorded on beat 1, heard on beat 2.
        e.launch(0, 0, 1.0);
        // A loop sample is refused (and still plays).
        assert!(e.launch(1, 0, 1.0));
        let p = e.seq.pattern(0);
        assert_eq!(
            p.events
                .iter()
                .map(|x| (x.t, x.pad, x.on))
                .collect::<Vec<_>>(),
            vec![(0.0, 0, true), (1.0, 0, true)]
        );
        let out = run(&mut e, 22050);
        let first = (0..22050).find(|i| out[i * 2] != 0.0).unwrap();
        assert!((first as i64 - (22050 - 6000)).abs() <= 2, "{first}");
        // Stop: REC off, the position back at the start, the loop pad silent after its fade.
        e.seq_stop();
        assert!(!e.seq.playing && !e.seq.rec && e.seq.pos() == 0.0);
        let out = run(&mut e, 2000);
        assert_eq!(out[2 * 1500], 0.0);
        assert!(!e.slot_state(1, 0).0);
        // Played back: beat 0 and beat 1.
        e.quantize = false;
        e.seq_play();
        let out = run(&mut e, 88200);
        let starts: Vec<usize> = (0..88200)
            .filter(|i| out[i * 2] != 0.0 && (*i == 0 || out[i * 2 - 2] == 0.0))
            .collect();
        assert_eq!(starts, vec![0, 22050]);
    }

    #[test]
    fn a_recorded_gate_note_ends_where_the_pad_was_released() {
        let mut e = Engine::new();
        e.bpm = 120.0;
        e.seq.rec_unit = 0.0;
        e.set_clip(2, 0, Some(clip(100_000, MODE_GATE)));
        e.seq.set_rec(true);
        e.launch(2, 0, 1.0);
        run(&mut e, 10000);
        e.stop(2, 0, false);
        run(&mut e, 78200);
        e.seq.set_rec(false);
        // The next pass plays it without the pad: about 10000 frames of sound, then silence.
        let out = run(&mut e, 88200);
        assert!(out[2 * 5000] != 0.0 && out[2 * 9000] != 0.0);
        assert_eq!(out[2 * 12000], 0.0);
        assert_eq!(e.seq.pattern(0).events.len(), 2);
    }

    #[test]
    fn looped_clip_callback_uses_no_heap_after_setup() {
        let mut engine = Engine::new();
        engine.cue_gain = 1.0;
        engine.quantize = true;
        engine.set_clip(0, 0, Some(clip(500, MODE_LOOP)));
        engine.launch(0, 0, 1.0);

        let mut out = [0.0; 512];
        let mut cue = [0.0; 512];
        let ((), heap) = crate::rt_guard::forbid_alloc(|| {
            for _ in 0..64 {
                out.fill(0.0);
                cue.fill(0.0);
                engine.process(&mut out, &mut cue, 48_000);
            }
        });

        assert_eq!(heap, 0, "looped sampler callback made {heap} heap calls");
        assert!(engine.slot_state(0, 0).0, "the loop must still be playing");
        assert!(
            out.iter().any(|v| v.abs() > 1e-4),
            "the master send must be audible"
        );
        assert!(
            cue.iter().any(|v| v.abs() > 1e-4),
            "the cue send must be audible"
        );
    }

    #[test]
    fn the_metronome_clicks_on_the_beats_at_its_own_level() {
        let mut e = Engine::new();
        e.bpm = 120.0;
        e.gain = 0.0;
        e.volume = 0.0;
        // A click that is easy to find: 100 frames of 1.0.
        drop(e.replace_click(Arc::new(Decoded {
            sr: 44100,
            samples: vec![1.0; 200],
            raw_frames: 100,
            damaged: 0,
            truncated: false,
        })));
        e.click_gain = METRONOME_GAINS[2];
        e.seq.metronome = true;
        let out = run_blocks(&mut e, 44100, 512);
        assert!(
            out.iter().all(|v| *v == 0.0),
            "no clicks while the sequencer is stopped"
        );
        e.seq_play();
        let out = run_blocks(&mut e, 88200 + 22050, 512);
        let starts: Vec<usize> = (0..out.len() / 2)
            .filter(|i| out[i * 2] != 0.0 && (*i == 0 || out[i * 2 - 2] == 0.0))
            .collect();
        assert_eq!(starts, vec![0, 22050, 44100, 66150, 88200]);
        assert!(
            (out[2 * 22060] - METRONOME_GAINS[2]).abs() < 1e-6
                && (out[2 * 22060 + 1] - METRONOME_GAINS[2]).abs() < 1e-6
        );
        assert_eq!(out[2 * 22200], 0.0);
        e.seq.metronome = false;
        let out = run_blocks(&mut e, 44100, 512);
        assert!(out.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn bpm_sync_pulls_the_clock_onto_the_masters_beats() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut e = Engine::new();
        e.bpm = 120.0;
        e.follow = true;
        // The master is 0.3 of a beat ahead of where the sampler's clock starts.
        let bpf = 120.0 / 60.0 / 44100.0;
        let mut master = 0.3f64;
        let mut out = vec![0.0; 1024];
        for _ in 0..(44100 * 8 / 512) {
            FOLLOW_PHASE.store(master.rem_euclid(1.0).to_bits(), Relaxed);
            e.process(&mut out, &mut [], 44100);
            master += 512.0 * bpf;
        }
        let d = phase_diff(e.clock().rem_euclid(1.0), master.rem_euclid(1.0));
        assert!(d.abs() < 0.01, "{d}");
        // With the sequencer started while it follows, the pattern begins at the master's
        // place in the beat.
        FOLLOW_PHASE.store(0.4f64.to_bits(), Relaxed);
        e.seq_play();
        assert!((e.seq.pos() - 0.4).abs() < 1e-6 && (e.clock() - 0.4).abs() < 1e-9);
        FOLLOW_PHASE.store(f64::NAN.to_bits(), Relaxed);
        assert!((phase_diff(0.9, 0.1) + 0.2).abs() < 1e-12);
    }

    #[test]
    fn a_pattern_renders_to_one_pass_of_audio_for_sequence_load() {
        let mut e = Engine::new();
        e.bpm = 120.0;
        e.gain = 0.0;
        e.set_clip(0, 0, Some(clip(1000, 0)));
        assert!(
            e.render_pattern(44100).is_none(),
            "nothing recorded: nothing to load"
        );
        e.seq.set_pattern(
            0,
            &crate::sequencer::Pattern {
                bars: 1,
                events: vec![ev(0.0, 0, true), ev(2.0, 0, true)],
            },
        );
        let out = e.render_pattern(44100).unwrap();
        // One bar at 120 BPM, whatever the sampler's GAIN is; the engine itself is untouched.
        assert_eq!(out.len(), 88200 * 2);
        let starts: Vec<usize> = (0..88200)
            .filter(|i| out[i * 2] != 0.0 && (*i == 0 || out[i * 2 - 2] == 0.0))
            .collect();
        assert_eq!(starts, vec![0, 44100]);
        assert!(!e.seq.playing);
    }

    #[test]
    fn the_mix_can_be_taken_for_effects_instead_of_going_straight_out() {
        let mut e = Engine::new();
        e.set_clip(0, 0, Some(clip(10_000, 0)));
        e.volume = 0.5;
        e.direct = false;
        e.launch(0, 0, 1.0);
        let mut out = vec![0.0; 2000];
        e.process(&mut out, &mut [], 44100);
        assert!(out.iter().all(|v| *v == 0.0));
        assert!(e.sounding && (e.mix_mut(1000)[1000] - 0.5).abs() < 1e-4);
        assert_eq!(e.out_gains(), (0.5, 0.0));
        // Headphones only: nothing to the master.
        e.route = 1;
        assert_eq!(e.out_gains(), (0.0, 0.5));
        // Once the slot is silent the taken mix is silence (effect tails still get input).
        e.stop(0, 0, true);
        e.process(&mut out, &mut [], 44100);
        e.process(&mut out, &mut [], 44100);
        assert!(!e.sounding && e.mix_mut(1000).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_muted_slot_is_silent_in_a_pattern_and_silent_mode_gives_no_output() {
        let mut e = Engine::new();
        e.set_clip(0, 0, Some(clip(1000, 0)));
        e.seq.set_pattern(
            0,
            &crate::sequencer::Pattern {
                bars: 1,
                events: vec![ev(0.0, 0, true)],
            },
        );
        e.clip_mut(0, 0).unwrap().mute = true;
        e.seq_play();
        let out = run(&mut e, 2000);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(e.seq.fired, 1);
        e.clip_mut(0, 0).unwrap().mute = false;
        e.silent = true;
        e.seq.metronome = true;
        let out = run(&mut e, 88200);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(e.seq.fired, 2);
    }
}
