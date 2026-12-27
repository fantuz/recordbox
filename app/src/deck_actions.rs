//! Loop, Beat Jump and BEAT SYNC results shared by the interface and the controller worker
//! (#117).
//!
//! A press applied on the MIDI worker calls the same functions as a press applied in a
//! window frame, with the same published inputs, so both leave identical engine and deck
//! state: the same quantize points, loop ends, jump targets, sync speeds and phase jumps.
//! Callers hold the deck lock while calling and keep their own copy of the interface-owned
//! values (`LoopMemory`, the loop size). Nothing here allocates, logs or blocks.

use crate::audio::PlayState;
use crate::deck::{self, on_frame, QType, MIN_LOOP_SECS};

/// What a loop or jump reads of a deck besides its engine state. Positions are in seconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeckView<'a> {
    /// The deck's timing grid (beat times; empty without beats).
    pub grid: &'a [f64],
    /// Each beat's BPM, in step with `grid`.
    pub bpm: &'a [f64],
    /// The track's BPM, used when the deck has no beats (0 without a track).
    pub track_bpm: f64,
    /// The interface's track length, which bounds seeks.
    pub duration: f64,
    /// The interface has audio for the deck.
    pub loaded: bool,
    pub perf: bool,
    /// The deck's Q switch.
    pub quantize: bool,
    /// Beat values of the SNAP, HOT CUE, LOOP and REVERSE quantize types.
    pub units: [f64; 4],
    /// Each type's rule (None: that type's QUANTIZE switch is off).
    pub kinds: [Option<QType>; 4],
    /// REVERSE as the interface set it.
    pub reverse: bool,
}

impl DeckView<'_> {
    /// `App::current_bpm` at `t`.
    pub(crate) fn bpm_at(&self, t: f64) -> f64 {
        beat_bpm(self.grid, self.bpm, self.track_bpm, t)
    }

    /// `App::beat_len` at `t`.
    pub(crate) fn beat_len(&self, t: f64) -> f64 {
        let b = self.bpm_at(t);
        if b > 0.0 {
            60.0 / b
        } else {
            0.5
        }
    }

    /// `App::quantize_action`: where an action of `kind` at `t` lands.
    pub(crate) fn quantize_action(&self, t: f64, kind: QType) -> f64 {
        let Some(k) = self.kinds[kind as usize] else {
            return t;
        };
        if self.quantize && self.grid.len() >= 2 {
            deck::quantize_times(self.grid, t, k, self.units[kind as usize], self.reverse)
        } else {
            t
        }
    }

    /// Every beat has a BPM, so BPM-dependent results are exact.
    pub(crate) fn bpm_known(&self) -> bool {
        self.bpm.len() == self.grid.len()
    }
}

/// `DeckView` without the grid: what the interface publishes for each deck so the worker
/// reads exactly what the interface would.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DeckInputs {
    pub track_bpm: f64,
    pub duration: f64,
    pub loaded: bool,
    pub perf: bool,
    pub quantize: bool,
    pub units: [f64; 4],
    pub kinds: [Option<QType>; 4],
    pub reverse: bool,
    /// How many beats the interface's grid has.
    pub beats: usize,
}

impl DeckInputs {
    pub(crate) fn view<'a>(&self, grid: &'a [f64], bpm: &'a [f64]) -> DeckView<'a> {
        DeckView {
            grid,
            bpm,
            track_bpm: self.track_bpm,
            duration: self.duration,
            loaded: self.loaded,
            perf: self.perf,
            quantize: self.quantize,
            units: self.units,
            kinds: self.kinds,
            reverse: self.reverse,
        }
    }
}

impl crate::app::App {
    /// Deck `n`'s inputs to the shared results, as the interface reads them for its own
    /// presses and publishes them for the controller worker.
    pub(crate) fn deck_inputs(&self, n: u8) -> DeckInputs {
        let d = self.deck_of(n);
        DeckInputs {
            track_bpm: d.track.and_then(|id| self.track(id)).map_or(0.0, |t| t.bpm),
            duration: d.duration,
            loaded: d.audio.is_some(),
            perf: self.performance(),
            quantize: if n == self.px.active {
                self.prefs.quantize
            } else {
                self.px.parked_quantize[usize::from(n.min(3))]
            },
            units: std::array::from_fn(|k| deck::unit_beats(self.prefs.deck.quantize_units[k])),
            kinds: [QType::Snap, QType::HotCue, QType::Loop, QType::Reverse]
                .map(|k| crate::prefs_bridge::quantize_kind_for(&self.prefs.rb, k)),
            reverse: d.x.dk.reverse,
            beats: d.beats.len(),
        }
    }

    /// Run a shared loop or jump result on the active deck, under its lock, and keep the
    /// loop points it changed.
    pub(crate) fn deck_action<R>(
        &mut self,
        f: impl FnOnce(&DeckView, &mut PlayState, &mut LoopMemory) -> R,
    ) -> R {
        // A controller press applied on the worker comes first, so this one acts on its result.
        crate::midi::take_worker_changes(self);
        let inputs = self.deck_inputs(self.px.active);
        let beats = &self.deck.beats;
        let same = |table: &Option<std::sync::Arc<Vec<f64>>>| {
            table.as_ref().map_or(0, |t| t.len()) == beats.len()
        };
        let (grid, bpm) = if same(&self.deck.x.timing_grid) && same(&self.deck.x.timing_bpm) {
            (
                self.deck.x.timing_grid.clone(),
                self.deck.x.timing_bpm.clone(),
            )
        } else {
            // Beats set without `set_deck_grid` (some tests): the same values, derived here.
            let table = |value: fn(&crate::model::Beat) -> f64| {
                Some(std::sync::Arc::new(
                    beats.iter().map(value).collect::<Vec<_>>(),
                ))
            };
            (table(|b| b.time), table(|b| b.bpm))
        };
        let view = inputs.view(
            grid.as_deref().map_or(&[][..], Vec::as_slice),
            bpm.as_deref().map_or(&[][..], Vec::as_slice),
        );
        let mut mem = LoopMemory {
            loop_in: self.deck.loop_in,
            last_loop: self.deck.last_loop,
            adjust: self.deck.x.loop_adjust,
        };
        let result = {
            let mut s = self.player.state.lock();
            f(&view, &mut s, &mut mem)
        };
        self.deck.loop_in = mem.loop_in;
        self.deck.last_loop = mem.last_loop;
        self.deck.x.loop_adjust = mem.adjust;
        result
    }
}

/// The BPM of the beat at `t` (`App::current_bpm`, and each deck's BPM in
/// `publish_deck_controls`).
pub(crate) fn beat_bpm(grid: &[f64], bpm: &[f64], track_bpm: f64, t: f64) -> f64 {
    if grid.is_empty() {
        return track_bpm;
    }
    let i = grid.partition_point(|b| *b <= t);
    bpm.get(i.saturating_sub(1)).copied().unwrap_or(track_bpm)
}

/// Loop points the interface keeps for a deck.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LoopMemory {
    pub loop_in: Option<f64>,
    pub last_loop: Option<(f64, f64)>,
    /// Loop adjust: 0 off, 1 the in point, 2 the out point.
    pub adjust: u8,
}

/// The playhead in seconds and the source rate, as the interface reads them (0 s and
/// 44.1 kHz without audio).
fn at(s: &PlayState) -> (f64, u32) {
    match &s.audio {
        Some(a) => (s.pos / a.sr as f64, a.sr),
        None => (0.0, 44100),
    }
}

/// `App::seek`.
pub(crate) fn seek(s: &mut PlayState, t: f64, duration: f64) {
    let t = t.clamp(0.0, duration.max(0.0));
    if let Some(a) = &s.audio {
        s.pos = t * a.sr as f64;
        // A seek while the platter is held supersedes counts at its old position.
        if s.dk.jog_left.is_some() {
            s.dk.jog_left = Some(0.0);
            s.dk.jog = crate::deck::Jog::Speed(0.0);
        }
    }
}

// ---------------------------------------------------------------------- loops

/// `App::loop_exit`.
pub(crate) fn loop_exit(s: &mut PlayState) {
    s.loop_range = None;
    if s.dk.arm_loop.take().is_some() {
        s.dk.warp = None;
    }
}

/// `App::reloop`: back to the last loop.
pub(crate) fn reloop(v: &DeckView, s: &mut PlayState, mem: &LoopMemory) {
    if let Some((a, b)) = mem.last_loop {
        s.loop_range = Some((a, b));
        seek(s, a, v.duration);
    }
}

/// RELOOP/EXIT (`App::exit_reloop`).
pub(crate) fn exit_reloop(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory) {
    mem.adjust = 0;
    if s.loop_range.is_some() {
        loop_exit(s);
    } else {
        reloop(v, s, mem);
    }
}

/// RE-TRIGGER: the loop's start, or the last loop.
pub(crate) fn retrigger(v: &DeckView, s: &mut PlayState, mem: &LoopMemory) {
    match s.loop_range {
        Some((a, _)) => seek(s, a, v.duration),
        None => reloop(v, s, mem),
    }
}

/// LOOP IN (`App::loop_in_pressed`) in Performance. False when the caller's own rule
/// applies: outside Performance, without audio, or before the track's start (the
/// interface says so).
pub(crate) fn loop_in_pressed(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory) -> bool {
    if s.loop_range.is_some() {
        mem.adjust = if mem.adjust == 1 { 0 } else { 1 };
        return true;
    }
    perf_loop_in(v, s, mem)
}

/// `perf_loop_in`'s point: the SNAP value with Q on.
pub(crate) fn perf_loop_in(v: &DeckView, s: &PlayState, mem: &mut LoopMemory) -> bool {
    if !v.perf || !v.loaded {
        return false;
    }
    let (p, sr) = at(s);
    if p < 0.0 {
        return false;
    }
    mem.loop_in = Some(on_frame(v.quantize_action(p, QType::Snap), sr));
    true
}

/// LOOP OUT (`App::loop_out_pressed`) in Performance. False outside Performance or without
/// audio (the caller's rule).
pub(crate) fn loop_out_pressed(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory) -> bool {
    if s.loop_range.is_some() {
        mem.adjust = if mem.adjust == 2 { 0 } else { 2 };
        return true;
    }
    perf_loop_out(v, s, mem)
}

/// `perf_loop_out`: with Q on the loop ends on the LOOP value's next lattice point.
pub(crate) fn perf_loop_out(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory) -> bool {
    if !v.perf || !v.loaded {
        return false;
    }
    let Some(a) = mem.loop_in else { return true };
    let (p, sr) = at(s);
    let b = if v.quantize && v.grid.len() >= 2 {
        deck::quantize_times(
            v.grid,
            p,
            QType::Loop,
            v.units[QType::Loop as usize],
            v.reverse,
        )
    } else {
        p
    };
    let (a, b) = (on_frame(a, sr), on_frame(b, sr));
    if b <= a + MIN_LOOP_SECS {
        return true;
    }
    s.loop_range = Some((a, b));
    mem.last_loop = Some((a, b));
    if b <= p {
        seek(s, a + (p - b), v.duration);
    }
    true
}

/// An auto beat loop of `beats` (`App::auto_loop`, including `perf_auto_loop`).
pub(crate) fn auto_loop(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory, beats: f64) {
    if !v.loaded || perf_auto_loop(v, s, mem, beats) {
        return;
    }
    let (p, sr) = at(s);
    let start = if v.quantize && !v.grid.is_empty() {
        let i = v.grid.partition_point(|b| *b <= p + 0.001);
        let behind = if i > 0 { v.grid[i - 1] } else { p };
        if v.perf && beats >= 1.0 && s.playing {
            deck::quantize_times(v.grid, p, QType::Snap, 1.0, false)
        } else {
            behind
        }
    } else {
        p
    };
    let start = on_frame(start, sr);
    let end = deck::grid_pos_times(v.grid, start)
        .and_then(|q| deck::grid_time_times(v.grid, q + beats))
        .unwrap_or(start + beats * v.beat_len(p));
    let end = on_frame(end.max(start + MIN_LOOP_SECS), sr);
    s.loop_range = Some((start, end));
    mem.last_loop = Some((start, end));
}

/// `perf_auto_loop`: Performance with Q on and a grid. False when `auto_loop`'s own rule
/// applies.
fn perf_auto_loop(v: &DeckView, s: &mut PlayState, mem: &mut LoopMemory, beats: f64) -> bool {
    if !v.perf || !v.loaded || !v.quantize || v.grid.len() < 2 {
        return false;
    }
    let (p, sr) = at(s);
    let a = on_frame(
        deck::quantize_times(v.grid, p, QType::Snap, v.units[QType::Snap as usize], false),
        sr,
    );
    let Some(pa) = deck::grid_pos_times(v.grid, a) else {
        return false;
    };
    let b = on_frame(
        deck::grid_time_times(v.grid, pa + beats)
            .unwrap_or(a + beats * v.beat_len(p))
            .max(a + MIN_LOOP_SECS),
        sr,
    );
    mem.last_loop = Some((a, b));
    s.dk.arm_loop = None;
    if !s.playing || p < b {
        s.loop_range = Some((a, b));
        return true;
    }
    // Behind the playhead: the next lattice point (the loop's own length, LOOP threshold).
    let pp = deck::grid_pos_times(v.grid, p).unwrap_or(pa);
    let th = deck::quantize_threshold(beats, deck::raw_threshold(QType::Loop));
    let k = ((pp - pa - th) / beats + 1e-9).floor() + 1.0;
    let point = deck::grid_time_times(v.grid, pa + k * beats).unwrap_or(p);
    if point <= p {
        s.loop_range = Some((a, b));
        seek(s, a + (p - point), v.duration);
    } else {
        s.loop_range = None;
        s.dk.warp = Some(((point * sr as f64).round(), (a * sr as f64).round()));
        s.dk.arm_loop = Some((a, b));
    }
    true
}

/// `select_loop_steps`: `steps` along the 16 loop sizes from `loop_beats`. A running loop
/// is halved or doubled on the grid when `resize_active`. Returns the new size.
pub(crate) fn select_loop_steps(
    v: &DeckView,
    s: &mut PlayState,
    mem: &mut LoopMemory,
    loop_beats: f64,
    steps: i32,
    resize_active: bool,
) -> f64 {
    let sizes = crate::player_ext::LOOP_SIZES;
    if steps == 0 {
        return loop_beats;
    }
    let mut index = sizes
        .iter()
        .position(|x| (*x - loop_beats).abs() < 1e-9)
        .unwrap_or(8) as i32;
    let target = index.saturating_add(steps).clamp(0, sizes.len() as i32 - 1);
    while index != target {
        let dir = (target - index).signum();
        if let Some(l) = s.loop_range.filter(|_| resize_active) {
            let (_, sr) = at(s);
            let Some(n) =
                deck::loop_scaled_times(v.grid, l, if dir > 0 { 2.0 } else { 0.5 }, sr, v.duration)
            else {
                break;
            };
            s.loop_range = Some(n);
            mem.last_loop = Some(n);
        }
        index += dir;
    }
    sizes[index as usize]
}

/// A BEAT LOOP control: the loop of `beats`, or out of the loop of that length. Returns the
/// loop size to keep.
pub(crate) fn beat_loop(
    v: &DeckView,
    s: &mut PlayState,
    mem: &mut LoopMemory,
    loop_beats: f64,
    beats: f64,
) -> f64 {
    let (p, _) = at(s);
    let cur = s.loop_range.map(|(a, e)| (e - a) / v.beat_len(p).max(1e-9));
    if cur.is_some_and(|c| (c / beats - 1.0).abs() < 0.02) {
        loop_exit(s);
        loop_beats
    } else {
        auto_loop(v, s, mem, beats);
        beats
    }
}

// ---------------------------------------------------------------------- beat jump

/// A fixed Beat Jump of `beats` (`App::beat_jump`). Returns the cue point a stopped deck
/// takes.
pub(crate) fn beat_jump(v: &DeckView, s: &mut PlayState, beats: f64) -> Option<f64> {
    let (p, _) = at(s);
    let t = crate::app::grid_jump_times(v.grid, p, beats).unwrap_or(p + beats * v.beat_len(p));
    let t = t.clamp(0.0, v.duration.max(0.0));
    seek(s, t, v.duration);
    (!s.playing).then(|| at(s).0)
}

/// A BEAT JUMP pad, logical id 0..23 (`App::pad_beat_jump`). FINE moves 5 ms; a running loop
/// moves with the position. Returns the cue point a stopped deck takes.
pub(crate) fn pad_beat_jump(
    v: &DeckView,
    s: &mut PlayState,
    mem: &mut LoopMemory,
    id: u8,
) -> Option<f64> {
    use crate::pads::{jump_beats, jump_forward, JUMP_FINE_SECS};
    if !v.loaded {
        return None;
    }
    let sign = if jump_forward(id) { 1.0 } else { -1.0 };
    let (p, _) = at(s);
    let dur = v.duration.max(0.0);
    let beat_len = v.beat_len(p);
    let target = |from: f64| -> f64 {
        match jump_beats(id) {
            None => from + sign * JUMP_FINE_SECS,
            Some(b) if b.fract() == 0.0 => crate::app::grid_jump_times(v.grid, from, sign * b)
                .unwrap_or(from + sign * b * beat_len),
            Some(b) => {
                // A part of a beat: that part of the beat interval the position is in.
                let g = v.grid;
                let i = g.partition_point(|x| *x <= from).saturating_sub(1);
                let len = if g.len() >= 2 {
                    g[(i + 1).min(g.len() - 1)] - g[i.min(g.len() - 2)]
                } else {
                    beat_len
                };
                from + sign * b * if len > 0.0 { len } else { beat_len }
            }
        }
    };
    match s.loop_range {
        Some((a, b)) => {
            let na = target(a).clamp(0.0, (dur - (b - a)).max(0.0));
            let d = na - a;
            s.loop_range = Some((na, na + (b - a)));
            mem.last_loop = Some((na, na + (b - a)));
            seek(s, (p + d).clamp(0.0, dur), v.duration);
        }
        None => {
            let t = target(p).clamp(0.0, dur);
            seek(s, t, v.duration);
        }
    }
    (!s.playing).then(|| at(s).0)
}

// ---------------------------------------------------------------------- BEAT SYNC

/// What BEAT SYNC reads of one deck.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SyncDeck {
    pub beat_sync: bool,
    /// A track is loaded.
    pub track: bool,
    /// The deck's own BPM at its playhead.
    pub bpm: f64,
    pub tempo_adj: f64,
    /// The chosen x1/2, x1, x2 rate (None: automatic).
    pub sync_rate: Option<f64>,
    pub beat_lost: bool,
    /// MIX POINT LINK syncs this deck's BPM only.
    pub bpm_only: bool,
}

/// The deck-wide BEAT SYNC rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SyncRules {
    pub perf: bool,
    pub two: bool,
    /// The master deck, limited to the decks shown.
    pub master: u8,
    pub smp_master: bool,
    /// Preferences: multi BPM sync, beat sync (not BPM sync), the limited sync rate.
    pub multi: bool,
    pub beat: bool,
    pub limited: bool,
}

/// `prepare_deck_engine`'s follower rule for deck `n`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EngineSync {
    /// Speed, beat follow and rate for a follower.
    pub sync: Option<(f64, bool, f64)>,
    pub rate_now: f64,
    /// Out of the sync range (the interface tells the DJ).
    pub out: bool,
}

pub(crate) fn engine_sync(r: &SyncRules, n: u8, d: &SyncDeck, master_bpm: f64) -> EngineSync {
    let own = d.bpm;
    let follower = r.perf
        && d.beat_sync
        && (n != r.master || r.smp_master)
        && d.track
        && own > 0.0
        && master_bpm > 0.0;
    if !follower {
        return EngineSync {
            sync: None,
            rate_now: 1.0,
            out: false,
        };
    }
    let rate = if !r.multi {
        1.0
    } else {
        d.sync_rate
            .unwrap_or_else(|| deck::sync_rate_auto(master_bpm, own))
    };
    let speed = deck::sync_speed_limited(master_bpm, own, rate, r.limited);
    let out = speed.is_none() && master_bpm >= deck::SYNC_MIN_BPM && own >= deck::SYNC_MIN_BPM;
    // The master's tempo at the rate; out of range, the deck's own tempo.
    let follow = speed.is_some() && r.beat && !d.beat_lost && !r.smp_master && !d.bpm_only;
    EngineSync {
        sync: Some((speed.unwrap_or(1.0 + d.tempo_adj), follow, rate)),
        rate_now: rate,
        out,
    }
}

/// `publish_deck_controls`' engine tempo and follow switch for deck `n`.
pub(crate) fn deck_tempo(
    r: &SyncRules,
    n: u8,
    d: &SyncDeck,
    master_bpm: f64,
    engine: Option<(f64, bool, f64)>,
) -> (f64, bool) {
    let follower = r.two && (n != r.master || r.smp_master);
    let synced = follower && d.beat_sync && d.bpm > 0.0 && master_bpm > 0.0;
    let tempo = if !r.two {
        1.0
    } else if synced {
        crate::audio::sync_rate(master_bpm, d.bpm)
    } else {
        1.0 + d.tempo_adj
    };
    engine.map_or((tempo, synced), |(speed, follow, _)| (speed, follow))
}

/// The BPM followers take: the sampler's, or the master deck's at its tempo.
pub(crate) fn master_bpm(r: &SyncRules, master: &SyncDeck, sampler_bpm: f64) -> f64 {
    if r.smp_master {
        sampler_bpm
    } else {
        master.bpm * (1.0 + master.tempo_adj)
    }
}

/// `toggle_beat_sync`: the new switch and the tempo the deck keeps. A follower leaving
/// sync keeps the tempo it was synced to (`speed` is its current engine speed).
pub(crate) fn sync_toggled(d: &SyncDeck, is_master: bool, speed: f64) -> (bool, f64) {
    let on = !d.beat_sync;
    let tempo_adj = if !on && !is_master && speed > 0.0 {
        speed - 1.0
    } else {
        d.tempo_adj
    };
    (on, tempo_adj)
}

/// `sync_align`: where a playing follower lands so that its beats fall on the master's.
pub(crate) fn sync_align(
    follower: &[f64],
    pf: f64,
    master: &[f64],
    pm: f64,
    beat_len: f64,
) -> Option<f64> {
    crate::audio::phase_error(follower, pf, master, pm).map(|e| pf - e * beat_len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn deck(secs: f64) -> PlayState {
        let sr = 44_100u32;
        let audio = Arc::new(crate::audio::Decoded {
            sr,
            samples: vec![0.0; (secs * sr as f64) as usize * 2],
            raw_frames: 0,
            damaged: 0,
            truncated: false,
        });
        let mut s = PlayState::default();
        s.audio = Some(audio);
        s
    }

    const GRID: [f64; 9] = [0.0, 0.5, 1.0, 1.6, 2.3, 2.8, 3.6, 4.1, 4.6];
    const BPM: [f64; 9] = [120.0, 120.0, 100.0, 85.7, 120.0, 75.0, 120.0, 120.0, 120.0];

    fn view(quantize: bool) -> DeckView<'static> {
        DeckView {
            grid: &GRID,
            bpm: &BPM,
            track_bpm: 0.0,
            duration: 6.0,
            loaded: true,
            perf: true,
            quantize,
            units: [1.0, 0.25, 1.0, 1.0],
            kinds: [
                Some(QType::Snap),
                Some(QType::HotCue),
                Some(QType::Loop),
                Some(QType::Reverse),
            ],
            reverse: false,
        }
    }

    #[test]
    fn beat_bpm_matches_current_bpm_rules() {
        assert_eq!(
            beat_bpm(&GRID, &BPM, 99.0, -1.0),
            120.0,
            "before the first beat: the first beat's BPM"
        );
        assert_eq!(beat_bpm(&GRID, &BPM, 99.0, 1.7), 85.7);
        assert_eq!(
            beat_bpm(&[], &[], 99.0, 1.7),
            99.0,
            "no beats: the track's BPM"
        );
        assert_eq!(view(false).beat_len(1.0), 0.6);
    }

    #[test]
    fn loop_in_and_out_quantize_on_the_shared_grid() {
        let v = view(true);
        let mut s = deck(6.0);
        let sr = 44_100.0;
        s.pos = 1.2 * sr;
        let mut mem = LoopMemory::default();
        assert!(loop_in_pressed(&v, &mut s, &mut mem));
        assert_eq!(mem.loop_in, Some(1.0), "SNAP: the nearest beat");
        s.pos = 2.5 * sr;
        s.playing = true;
        assert!(loop_out_pressed(&v, &mut s, &mut mem));
        assert_eq!(s.loop_range, Some((1.0, 2.8)), "LOOP: the next beat");
        assert_eq!(mem.last_loop, s.loop_range);
        assert!(loop_in_pressed(&v, &mut s, &mut mem));
        assert_eq!(mem.adjust, 1, "a running loop switches in-point adjust");
        exit_reloop(&v, &mut s, &mut mem);
        assert_eq!((s.loop_range, mem.adjust), (None, 0));
        exit_reloop(&v, &mut s, &mut mem);
        assert_eq!(
            (s.loop_range, s.pos),
            (Some((1.0, 2.8)), sr),
            "reloop seeks to the start"
        );
    }

    #[test]
    fn halve_double_and_beat_loop_follow_the_grid() {
        let v = view(true);
        let mut s = deck(6.0);
        s.pos = 1.05 * 44_100.0;
        let mut mem = LoopMemory::default();
        let size = beat_loop(&v, &mut s, &mut mem, 4.0, 2.0);
        assert_eq!((size, s.loop_range), (2.0, Some((1.0, 2.3))));
        let size = select_loop_steps(&v, &mut s, &mut mem, size, -1, true);
        assert_eq!((size, s.loop_range), (1.0, Some((1.0, 1.6))));
        let size = select_loop_steps(&v, &mut s, &mut mem, size, 2, true);
        assert_eq!((size, s.loop_range), (4.0, Some((1.0, 3.6))));
        // 2.6 s at 100 BPM is 4.33 beats: not the 4-beat loop, so a new loop starts.
        let size = beat_loop(&v, &mut s, &mut mem, size, 4.0);
        assert_eq!((size, s.loop_range), (4.0, Some((1.0, 3.6))));
        // 2.4 s at 100 BPM is four beats: the same control ends that loop.
        s.loop_range = Some((1.0, 3.4));
        assert_eq!(beat_loop(&v, &mut s, &mut mem, size, 4.0), 4.0);
        assert_eq!(s.loop_range, None);
    }

    #[test]
    fn pad_jump_moves_a_running_loop_and_a_stopped_deck_takes_the_cue() {
        let v = view(true);
        let mut s = deck(6.0);
        let sr = 44_100.0;
        s.pos = 1.3 * sr;
        let mut mem = LoopMemory::default();
        // Page 1, pad 1: one beat back. Paused: the cue point follows.
        let id = (0..24)
            .find(|&id| crate::pads::jump_beats(id) == Some(1.0) && !crate::pads::jump_forward(id))
            .unwrap();
        let cue = pad_beat_jump(&v, &mut s, &mut mem, id);
        assert!((s.pos / sr - 0.75).abs() < 1e-9);
        assert_eq!(cue, Some(s.pos / sr));
        s.playing = true;
        s.loop_range = Some((1.0, 1.6));
        s.pos = 1.3 * sr;
        assert_eq!(pad_beat_jump(&v, &mut s, &mut mem, id), None);
        assert_eq!(s.loop_range, Some((0.5, 0.5 + (1.6 - 1.0))));
        assert!(
            (s.pos / sr - 0.8).abs() < 1e-9,
            "the playhead keeps its place in the loop"
        );
        assert_eq!(mem.last_loop, s.loop_range);
    }

    #[test]
    fn sync_engine_and_published_tempo_agree_for_a_follower() {
        let rules = SyncRules {
            perf: true,
            two: true,
            master: 0,
            smp_master: false,
            multi: true,
            beat: true,
            limited: false,
        };
        let master = SyncDeck {
            beat_sync: false,
            track: true,
            bpm: 128.0,
            tempo_adj: 0.02,
            ..Default::default()
        };
        let follower = SyncDeck {
            beat_sync: true,
            track: true,
            bpm: 120.0,
            ..Default::default()
        };
        let m = master_bpm(&rules, &master, 0.0);
        let engine = engine_sync(&rules, 1, &follower, m);
        let (tempo, follow) = deck_tempo(&rules, 1, &follower, m, engine.sync);
        assert!((tempo - 128.0 * 1.02 / 120.0).abs() < 1e-12);
        assert!(follow);
        assert_eq!(
            engine_sync(&rules, 0, &master, m).sync,
            None,
            "the master never follows"
        );
        assert_eq!(sync_toggled(&follower, false, tempo), (false, tempo - 1.0));
        assert_eq!(
            sync_toggled(&follower, true, tempo),
            (false, 0.0),
            "the master keeps its own tempo"
        );
    }
}
