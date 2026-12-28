//! The audio thread's part of the pad modes: the SLICER's position rules and ACT. CENSR's
//! effects. One `DeckPads` sits in each deck's `PlayState`; `audio::render_deck_cue` calls
//! `position` before it reads a frame and `sound` on the frame it read. Nothing here
//! allocates or blocks: the interface sets the plain values and (for the censor) hands over
//! buffers it allocated itself.
//!
//! After rekordbox 7.2.19: `rbxfrm::SlicerBehavior` (`onPreRender` 0x102b54fd0, `doSelectUnit`
//! 0x102b520f4) and `rbxfrm::ActiveCensorBehavior` (`doActiveCensorIfNeeded` 0x102ae1e0c). The
//! four censor effects are recordbox's own small processors: rekordbox runs its PAD FX layer
//! (REV ROLL, TRANS) and its release FX layer (ECHO, V.BRAKE) there.

use std::sync::Arc;

/// The slicer as the audio thread sees it. Positions are source frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlicerAudio {
    pub on: bool,
    /// SLICER LOOP: playback stays inside the domain.
    pub loop_mode: bool,
    /// The domain's nine boundaries.
    pub b: [f64; 9],
    /// The roll in force: playback loops from in to out.
    pub roll: Option<(f64, f64)>,
    /// A section waiting for its moment: when the position reaches `.0` it jumps to the
    /// section's start `.1` and rolls to `.2`.
    pub pending: Option<(f64, f64, f64)>,
    /// Where the track would be without the roll (the background position).
    pub bg: Option<f64>,
    /// The pads were let go: when the background position reaches this, playback goes back
    /// to it.
    pub ret_at: Option<f64>,
    /// How many times a section was started (jump or in place), for the interface and tests.
    pub starts: u32,
}

impl SlicerAudio {
    /// Called once per output frame, before the frame is read. `adv`: source frames the
    /// position moves per output frame.
    #[inline]
    pub fn position(&mut self, pos: &mut f64, adv: f64) {
        if let Some((at, a, b)) = self.pending {
            if *pos >= at {
                *pos = a + (*pos - at).max(0.0).min((b - a - 1.0).max(0.0));
                self.roll = Some((a, b));
                self.pending = None;
                self.starts = self.starts.wrapping_add(1);
            }
        }
        if let (Some(at), Some(bg)) = (self.ret_at, self.bg) {
            if bg >= at {
                *pos = bg;
                self.bg = None;
                self.ret_at = None;
                self.roll = None;
                self.pending = None;
            }
        }
        if let Some((a, b)) = self.roll {
            if *pos >= b && b > a {
                *pos = a + (*pos - b) % (b - a);
            }
        } else if self.loop_mode && self.pending.is_none() {
            // (`onPreRender`, mode 2: a position outside the domain is folded back into it.)
            let (a, b) = (self.b[0], self.b[8]);
            let len = b - a;
            if len > 1.0 {
                if *pos >= b {
                    *pos = a + (*pos - b) % len;
                } else if *pos < a {
                    // Domain end is exclusive, including an exact multiple before start.
                    let wrapped = b - (a - *pos) % len;
                    *pos = if wrapped < b { wrapped } else { a };
                }
            }
        }
        if let Some(bg) = self.bg.as_mut() {
            *bg += adv;
        }
    }

    /// Output frames until the next jump `position` will make, at `adv` source frames
    /// per output frame: lets the deck fade out before the join, as before a loop's wrap.
    pub fn frames_to_jump(&self, pos: f64, adv: f64) -> Option<f64> {
        if !self.on || adv == 0.0 || !adv.is_finite() {
            return None;
        }
        if adv < 0.0 {
            // A backward SLICER LOOP pass folds to its end after crossing the start.
            // Other Slicer jumps are forward-only and retain their existing timing.
            let (a, b) = (self.b[0], self.b[8]);
            return if self.loop_mode
                && self.pending.is_none()
                && self.roll.is_none()
                && b - a > 1.0
                && pos >= a
                && pos < b
            {
                Some((pos - a) / -adv)
            } else {
                None
            };
        }
        let mut next: Option<f64> = None;
        let mut take = |d: f64| {
            if d >= 0.0 {
                next = Some(next.map_or(d, |n| n.min(d)));
            }
        };
        if let Some((at, _, _)) = self.pending {
            take((at - pos) / adv);
        }
        if let (Some(at), Some(bg)) = (self.ret_at, self.bg) {
            take((at - bg) / adv);
        }
        if let Some((a, b)) = self.roll {
            if b > a {
                take((b - pos) / adv);
            }
        } else if self.loop_mode && self.pending.is_none() && self.b[8] - self.b[0] > 1.0 {
            take((self.b[8] - pos) / adv);
        }
        next
    }

    /// A roll is sounding or waiting.
    pub fn rolling(&self) -> bool {
        self.roll.is_some() || self.pending.is_some()
    }
}

#[cfg(test)]
mod slicer_seam_tests {
    use super::{DeckPads, SlicerAudio};

    #[test]
    fn slicer_loop_folds_into_half_open_domain_in_both_directions() {
        let b = std::array::from_fn(|i| 4000.0 + i as f64 * 1000.0);
        let mut slicer = SlicerAudio {
            on: true,
            loop_mode: true,
            b,
            ..Default::default()
        };
        for (old, want) in [
            (4000.0, 4000.0),
            (12000.0, 4000.0),
            (20000.0, 4000.0),
            (-4000.0, 4000.0),
            (-12000.0, 4000.0),
            (3999.5, 11999.5),
            (-3999.5, 4000.5),
        ] {
            let mut at = old;
            slicer.position(&mut at, -0.5);
            assert_eq!(at, want, "fold of {old}");
        }
    }

    #[test]
    fn slicer_reverse_loop_predicts_the_pre_fade_without_changing_other_modes() {
        let b = std::array::from_fn(|i| 4000.0 + i as f64 * 1000.0);
        let mut pads = DeckPads {
            slicer: SlicerAudio {
                on: true,
                loop_mode: true,
                b,
                ..Default::default()
            },
            ..Default::default()
        };
        for adv in [-0.5, -1.0, -2.0] {
            let mut at = b[0] + 95.0 * -adv;
            for frames in (0..=95).rev() {
                assert_eq!(pads.slicer.frames_to_jump(at, adv), Some(f64::from(frames)));
                assert!(!pads.position(&mut at, adv));
                at += adv;
            }
            assert!(pads.position(&mut at, adv));
            assert_eq!(at, b[8] + adv);
        }
        pads.slicer.loop_mode = false;
        assert_eq!(pads.slicer.frames_to_jump(4001.0, -1.0), None);
        pads.slicer.loop_mode = true;
        pads.slicer.roll = Some((8000.0, 8500.0));
        assert_eq!(pads.slicer.frames_to_jump(8001.0, -1.0), None);
        assert_eq!(pads.slicer.frames_to_jump(8490.0, 1.0), Some(10.0));
    }
}

/// A censored region for the audio thread: in and out in source frames, and the effect's beat
/// in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CensorSpan {
    pub a: f64,
    pub b: f64,
    pub beat_secs: f32,
}

/// Seconds of sound the censor keeps (what REV ROLL plays backwards and ECHO repeats).
const RING_SECS: usize = 6;
fn history_frames(rate: u32) -> usize {
    RING_SECS * crate::fx::allocation_rate(rate)
}
/// The censor's effects are rekordbox's PAD FX and RELEASE FX layers at level 0.5
/// (`ActiveCensorView::prepareFxUnit`, `onActiveCensorEffectChanged`: REV ROLL = Beat FX 11,
/// TRANS = Beat FX 4, ECHO = RELEASE FX 1, V.BRAKE = RELEASE FX 0). Their laws are the FX
/// track's (`fx.rs`); the processors here follow `fx.rs`'s, which are private to it.
const LAYER_LEVEL: f32 = 0.5;
/// RELEASE FX ECHO: each repeat at 0.7 of the one before (`fx.rs` `Channel::process`).
const ECHO_FEEDBACK: f32 = 0.7;
/// The effects' gate and edge smoothing (`fx.rs` `SMOOTH_SECS`, rekordbox's 3.33 ms).
const EDGE_SECS: f32 = 0.003_333_3;

/// ACT. CENSR on one deck.
pub struct CensorAudio {
    /// ON/OFF.
    pub on: bool,
    /// Effect type: 0 REV ROLL, 1 TRANS, 2 ECHO, 3 V.BRAKE.
    pub kind: u8,
    pub regions: Arc<Vec<CensorSpan>>,
    /// The region the effect is running in (index into `regions`), for the interface.
    pub active: Option<usize>,
    /// The region whose effect is still fading out after the deck left it.
    last: Option<usize>,
    /// Stereo ring of the deck's sound; None until the interface hands one over (`arm`).
    ring: Option<Box<[f32]>>,
    /// Next frame to write, and frames written so far (up to the ring's length).
    w: usize,
    filled: usize,
    history_rate: u32,
    /// Output frames since the region was entered, and the ring position at that moment.
    k: usize,
    entry: usize,
    /// Number of valid frames *before* IN, fixed even while OUT fades.
    entry_filled: usize,
    echo_splice: crate::fx::RepeatSplice,
    /// V.BRAKE: where it reads (frames after `entry`) and its speed; TRANS's gate.
    brake_pos: f64,
    brake_speed: f32,
    gate: f32,
    /// 0 = dry, 1 = effect (fades over `EDGE_SECS`).
    mix: f32,
}

impl Default for CensorAudio {
    fn default() -> CensorAudio {
        CensorAudio {
            on: false,
            kind: 0,
            regions: Arc::new(Vec::new()),
            active: None,
            last: None,
            ring: None,
            w: 0,
            filled: 0,
            history_rate: 0,
            k: 0,
            entry: 0,
            entry_filled: 0,
            echo_splice: Default::default(),
            brake_pos: 0.0,
            brake_speed: 1.0,
            gate: 0.0,
            mix: 0.0,
        }
    }
}

impl CensorAudio {
    /// Allocate outside the deck lock and the audio callback. History is
    /// bounded to six seconds at the supported 48–192 kHz capacities.
    pub(crate) fn new_ring(rate: u32) -> Option<Box<[f32]>> {
        crate::fx::try_fx_buffer(history_frames(rate) * 2).map(Vec::into_boxed_slice)
    }

    pub(crate) fn needs_history(&self, rate: u32) -> bool {
        self.ring
            .as_ref()
            .is_none_or(|ring| ring.len() < history_frames(rate) * 2)
    }

    /// Install a larger preallocated ring; return whichever buffer is not
    /// installed to let the caller release it outside the deck lock.
    pub(crate) fn replace_history(&mut self, ring: Box<[f32]>) -> Option<Box<[f32]>> {
        if self
            .ring
            .as_ref()
            .is_some_and(|existing| existing.len() >= ring.len())
        {
            return Some(ring);
        }
        self.invalidate_history();
        self.ring.replace(ring)
    }

    fn invalidate_history(&mut self) {
        self.active = None;
        self.last = None;
        self.w = 0;
        self.filled = 0;
        self.entry_filled = 0;
        self.mix = 0.0;
        self.echo_splice = Default::default();
    }

    /// Give the censor its buffer (tests and tools that hold no lock the callback needs).
    #[cfg(test)]
    pub fn arm(&mut self) {
        if let Some(ring) = Self::new_ring(48_000) {
            drop(self.replace_history(ring));
        }
    }

    /// Called once per output frame with the frame the deck read at `pos` (source frames).
    #[inline]
    pub fn sound(&mut self, pos: f64, l: &mut f32, r: &mut f32, rate: u32) {
        if !self.on || self.regions.is_empty() {
            self.active = None;
            self.mix = 0.0;
            return;
        }
        if self.history_rate != rate {
            // The stored positions and repeat periods belong to the old
            // output clock. Discard them in O(1), without freeing the ring.
            self.invalidate_history();
            self.history_rate = rate;
        }
        let Some(ring) = self.ring.as_mut() else {
            return;
        };
        let n = ring.len() / 2;
        let inside = {
            let mut found = None;
            if let Some(i) = self.active {
                if let Some(x) = self.regions.get(i) {
                    if pos >= x.a && pos < x.b {
                        found = Some(i);
                    }
                }
            }
            found.or_else(|| self.regions.iter().position(|x| pos >= x.a && pos < x.b))
        };
        let edge = 1.0 / (EDGE_SECS * rate as f32).max(1.0);
        match inside {
            Some(i) => {
                if self.active != Some(i) {
                    self.active = Some(i);
                    self.last = Some(i);
                    self.k = 0;
                    self.echo_splice = Default::default();
                    self.entry = self.w;
                    self.entry_filled = self.filled;
                    self.brake_pos = 0.0;
                    self.brake_speed = 1.0;
                    self.gate = 0.0;
                }
                self.mix = (self.mix + edge).min(1.0);
            }
            None => {
                self.active = None;
                self.mix = (self.mix - edge).max(0.0);
            }
        }
        let (dl, dr) = (*l, *r);
        // After leaving a region the effect keeps running while `mix` fades it out over
        // `EDGE_SECS`, so the track comes back as a crossfade, not a step.
        let fading = self.active.is_none() && self.mix > 0.0;
        let region = self.active.or(if fading { self.last } else { None });
        let Some(span) = region
            .and_then(|i| self.regions.get(i))
            .map(|x| x.beat_secs)
        else {
            // Outside a region: remember the sound, pass it on.
            self.last = None;
            self.mix = 0.0;
            ring[self.w * 2] = dl;
            ring[self.w * 2 + 1] = dr;
            self.w = (self.w + 1) % n;
            self.filled = (self.filled + 1).min(n);
            return;
        };
        if fading && self.kind != 3 {
            // REV ROLL, TRANS and ECHO read only what came before the region, so the track
            // can be remembered again from here. (V.BRAKE keeps its own region sound.)
            ring[self.w * 2] = dl;
            ring[self.w * 2 + 1] = dr;
            self.w = (self.w + 1) % n;
            self.filled = (self.filled + 1).min(n);
        }
        let beat = (span.max(0.001) * rate as f32) as usize;
        let k = self.k;
        let at = |ring: &[f32], idx: usize| (ring[(idx % n) * 2], ring[(idx % n) * 2 + 1]);
        let (wl, wr) = match self.kind {
            // Neither the pre-IN roll nor the echo has a valid tap when
            // playback resumed inside the region. Reusing the allocation
            // must never expose the old ring, even during the OUT fade.
            0 | 2 if self.entry_filled == 0 => (0.0, 0.0),
            // REV ROLL (ROLL family, `roll_mix` at 0.5 = the roll alone): the beat value
            // before the region played backwards and over again (32 beats by default, as much
            // as is remembered), with 3.33 ms fades at the splice.
            0 => {
                let span = beat.min(self.entry_filled.saturating_sub(1)).max(1);
                let i = k % span;
                let back = i + 1;
                let edge = (i.min(span - 1 - i) as f32 / (EDGE_SECS * rate as f32)).min(1.0);
                let (wet_dry, wet) = crate::fx::roll_mix(LAYER_LEVEL);
                let (a, b) = at(ring, self.entry + n - back.min(n));
                (dl * wet_dry + a * edge * wet, dr * wet_dry + b * edge * wet)
            }
            // TRANS: a square gate once per beat value, open for `trans_duty` of it (never
            // under 5 ms), its edges moving at 1 / 3.33 ms (`fx.rs`).
            1 => {
                let period = beat.max(2);
                let duty = crate::fx::trans_duty(LAYER_LEVEL)
                    .clamp((0.005 * rate as f32 / period as f32).min(0.5), 1.0);
                let open = if ((k % period) as f32) < duty * period as f32 {
                    1.0
                } else {
                    0.0
                };
                let gk = 1.0 / (EDGE_SECS * rate as f32);
                self.gate += (open - self.gate).clamp(-gk, gk);
                (dl * self.gate, dr * self.gate)
            }
            // ECHO (RELEASE FX): the track is cut and the last beat value before the region
            // repeats, each repeat at 0.7 of the one before (at most 4 s long).
            2 => {
                let d = beat
                    .min((4 * rate) as usize)
                    .min(self.entry_filled.saturating_sub(1))
                    .max(1);
                let rep = (k / d) as i32 + 1;
                let g = ECHO_FEEDBACK.powi(rep);
                let (el, er) = at(ring, self.entry + n - d.min(n) + k % d);
                let fade = if k > 0 && k % d == 0 {
                    crate::fx::splice_frames(rate as f32, d)
                } else {
                    0
                };
                let [l, r] = self.echo_splice.frame([el * g, er * g], fade);
                (l, r)
            }
            // V.BRAKE (RELEASE FX): `brake_step` slows the sound in a straight line to a stop
            // over the beat value (under 1/8 at 0.20559 per second), the level following the
            // speed (x 8, at most 1); then silence.
            _ => {
                // (The region's own sound is kept, so that it can be read slower than it comes.)
                let wi = (self.entry + k) % n;
                ring[wi * 2] = dl;
                ring[wi * 2 + 1] = dr;
                let secs = (beat as f32 / rate as f32).clamp(0.010, 12.0);
                self.brake_speed = crate::fx::brake_step(self.brake_speed, secs, rate as f32);
                if self.brake_speed <= 0.0 || k + 2 >= n {
                    (0.0, 0.0)
                } else {
                    let p = self.brake_pos.min(k as f64);
                    let i0 = p.floor() as usize;
                    let f = (p - i0 as f64) as f32;
                    let (a0, a1) = at(ring, self.entry + i0);
                    let (b0, b1) = at(ring, self.entry + (i0 + 1).min(k));
                    self.brake_pos += self.brake_speed as f64;
                    let g = (self.brake_speed * 8.0).min(1.0);
                    ((a0 + (b0 - a0) * f) * g, (a1 + (b1 - a1) * f) * g)
                }
            }
        };
        self.k += 1;
        let m = self.mix;
        *l = dl * (1.0 - m) + wl * m;
        *r = dr * (1.0 - m) + wr * m;
    }
}

/// The pad engines of one deck (a field of `audio::PlayState`).
#[derive(Default)]
pub struct DeckPads {
    pub slicer: SlicerAudio,
    pub censor: CensorAudio,
    censor_out: [f32; 2],
    censor_release: f32,
}

impl DeckPads {
    /// Before a frame is read: the slicer's jumps. True when the position jumped, so the
    /// caller can de-click the join as it does a loop's wrap.
    #[inline]
    pub fn position(&mut self, pos: &mut f64, adv: f64) -> bool {
        if !self.slicer.on {
            return false;
        }
        let before = *pos;
        self.slicer.position(pos, adv);
        *pos != before
    }

    /// Once per block. Reverse and slip reverse both use the deck's
    /// reverse flag. Neither should trigger a region or supply history
    /// for a later forward repeat (rekordbox 7.3.0 manual, page 139).
    pub(crate) fn prepare_censor(&mut self, reverse: bool, rate: u32) -> bool {
        let c = &mut self.censor;
        if c.history_rate != rate {
            self.censor_release = 0.0;
        }
        if c.on && !reverse && !c.regions.is_empty() {
            return true;
        }
        if c.filled > 0 || c.mix > 0.0 {
            if c.mix > 0.0 && c.history_rate == rate && self.censor_release == 0.0 {
                self.censor_release = 1.0;
            }
            c.invalidate_history();
        }
        false
    }

    /// Release the last processed frame over the existing edge time.
    /// This also covers a short reverse press ending inside the fade.
    #[inline]
    pub fn sound(&mut self, enabled: bool, pos: f64, l: &mut f32, r: &mut f32, rate: u32) {
        if enabled {
            self.censor.sound(pos, l, r, rate);
        }
        if self.censor_release > 0.0 {
            let mix = self.censor_release;
            *l = self.censor_out[0] * mix + *l * (1.0 - mix);
            *r = self.censor_out[1] * mix + *r * (1.0 - mix);
            self.censor_release = (mix - 1.0 / (EDGE_SECS * rate as f32).max(1.0)).max(0.0);
        }
        if enabled && self.censor_release == 0.0 {
            self.censor_out = [*l, *r];
        }
    }
}

#[cfg(test)]
mod seam_tests {
    use super::*;

    #[test]
    fn censor_never_reads_invalidated_history_even_during_the_out_fade() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut pads = DeckPads::default();
            let mut ring = CensorAudio::new_ring(rate).unwrap();
            ring.fill(0.75); // Make every stale read audible.
            assert!(pads.censor.replace_history(ring).is_none());
            pads.censor.on = true;
            for kind in [0, 2] {
                pads.censor.kind = kind;
                for lead in [0, 3] {
                    let end = rate / 100;
                    pads.censor.regions = Arc::new(vec![CensorSpan {
                        a: f64::from(lead),
                        b: f64::from(end),
                        beat_secs: 1.0,
                    }]);
                    assert!(!pads.prepare_censor(true, rate));
                    assert_eq!(pads.censor.filled, 0);
                    assert!(pads.prepare_censor(false, rate));
                    let (_, calls) = crate::rt_guard::forbid_alloc(|| {
                        for i in 0..end * 2 {
                            let (mut l, mut r) = (0.0, 0.0);
                            pads.sound(true, f64::from(i), &mut l, &mut r, rate);
                            assert_eq!([l, r], [0.0, 0.0], "kind {kind}, {rate} Hz, frame {i}");
                        }
                    });
                    assert_eq!(calls, 0);
                }
            }
        }
    }

    #[test]
    fn censor_history_scales_on_the_control_side_and_recovers_from_a_rate_change() {
        let mut censor = CensorAudio::default();
        assert!(censor.needs_history(48_000));
        assert!(censor.needs_history(96_000));
        let base = CensorAudio::new_ring(48_000).unwrap();
        assert_eq!(base.len(), 6 * 48_000 * 2);
        assert!(censor.replace_history(base).is_none());
        assert!(!censor.needs_history(48_000));
        assert!(censor.needs_history(96_000));
        let larger = CensorAudio::new_ring(96_000).unwrap();
        assert_eq!(larger.len(), 6 * 96_000 * 2);
        let ring = censor
            .replace_history(larger)
            .expect("old ring is returned to the caller");
        assert_eq!(ring.len(), 6 * 48_000 * 2);
        assert!(
            censor.replace_history(ring).is_some(),
            "a smaller allocation can't replace a larger one"
        );
        assert!(!censor.needs_history(96_000));
        assert_eq!(history_frames(u32::MAX), 6 * 192_000);

        let start = 4 * 96_000 + 2400;
        censor.on = true;
        censor.kind = 2;
        censor.regions = Arc::new(vec![CensorSpan {
            a: start as f64,
            b: (start + 2000) as f64,
            beat_secs: 4.0,
        }]);
        let mut last = 0.0;
        for frame in 0..start + 500 {
            let mut l = if frame < 96_000 { 0.5 } else { 0.0 };
            let mut r = -l;
            censor.sound(f64::from(frame), &mut l, &mut r, 96_000);
            last = l;
        }
        assert!(
            (last - 0.35).abs() < 1e-6,
            "a four-second echo reads the original history at 96 kHz"
        );

        let (mut l, mut r) = (0.0, 0.0);
        censor.sound(f64::from(start + 500), &mut l, &mut r, 48_000);
        assert_eq!(
            (l, r),
            (0.0, 0.0),
            "a new output clock cannot resurrect old-rate samples"
        );
        assert!(
            !censor.needs_history(96_000),
            "callback reused the prepared allocation"
        );
    }

    #[test]
    fn censor_echo_smooths_each_repeat_boundary_without_lengthening_the_loop() {
        for rate in [48_000, 96_000] {
            let period = rate / 32;
            let mut censor = CensorAudio::default();
            censor.arm();
            censor.on = true;
            censor.kind = 2;
            censor.regions = Arc::new(vec![CensorSpan {
                a: (period + 1) as f64,
                b: (period * 5) as f64,
                beat_secs: 0.03125,
            }]);
            let out: Vec<_> = (0..period * 4 + 1)
                .map(|n| {
                    // The echo captures frames 1..=period. Put the left step at
                    // the wrap and the right step one frame before it.
                    let mut l = if (n + period - 1) % period < period / 2 {
                        0.5
                    } else {
                        -0.5
                    };
                    let mut r = if n % period < period / 2 { 0.5 } else { -0.5 };
                    censor.sound(n as f64, &mut l, &mut r, rate);
                    [l, r]
                })
                .collect();
            let period = period as usize;
            let fade = crate::fx::splice_frames(rate as f32, period);
            for (join, before, after) in [
                (2 * period + 1, 0.35, 0.245),
                (3 * period + 1, 0.245, 0.1715),
            ] {
                assert!((out[join - 1][0] + before).abs() < 1e-6);
                assert_eq!(
                    out[join][0],
                    out[join - 1][0],
                    "flat tail must join continuously"
                );
                assert!((out[join - 1][1] - before).abs() < 1e-6);
                let step = out[join][1] - out[join - 1][1];
                assert!(
                    step > 0.0 && step <= 6.0 / fade as f32 + 1e-6,
                    "unbounded tangent: {step}"
                );
                for sample in out[join + fade] {
                    assert!((sample - after).abs() < 1e-6);
                }
                let midpoint = join + period / 2;
                assert!((out[midpoint - 1][0] - after).abs() < 1e-6);
                assert!((out[midpoint][0] + after).abs() < 1e-6, "echo drifted");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{render_deck, Decoded, PlayState};

    /// A deck whose sample value is its own frame number / 100000 (so a frame heard tells
    /// where it came from).
    fn deck(frames: usize) -> PlayState {
        let x: Vec<f32> = (0..frames)
            .flat_map(|i| [i as f32 / 100000.0, i as f32 / 100000.0])
            .collect();
        let mut s = PlayState::default();
        s.audio = Some(Arc::new(Decoded {
            sr: 44100,
            samples: x,
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        }));
        s.playing = true;
        s.volume = 1.0;
        s.gain = 1.0;
        s
    }

    fn run(s: &mut PlayState, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * 2];
        render_deck(s, &mut out, 2, 44100);
        out
    }

    fn domain(start: f64, unit: f64) -> [f64; 9] {
        std::array::from_fn(|k| start + k as f64 * unit)
    }

    #[test]
    fn slicer_jumps_are_declicked_like_loop_wraps() {
        // With de-clicking on (as the app always runs), the deck dips through each SLICER
        // jump as it does through a loop's wrap, instead of splicing two places in one sample.
        // (The deck's resampler shifts what is heard by a few frames, hence the windows.)
        let mut s = deck(60000);
        s.smooth = true;
        s.pads.slicer = SlicerAudio {
            on: true,
            b: domain(4000.0, 1000.0),
            ..Default::default()
        };
        run(&mut s, 5500);
        s.pads.slicer.bg = Some(s.pos);
        s.pads.slicer.pending = Some((5600.0, 9000.0, 9250.0));
        let out = run(&mut s, 600);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        // The deck fades out before the jump to frame 9000 and back in after it (over
        // crate::deck::FADE_N frames each way), instead of splicing 0.056 to 0.090 at once.
        let quiet = |a: usize, b: usize| left[a..b].iter().fold(f32::MAX, |m, x| m.min(x.abs()));
        assert!(quiet(90, 170) < 1e-3, "no dip at the jump");
        let worst = left[50..250]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 0.01, "a step of {worst} at the jump");
        // Then the section plays at full level (frames 9000 .. 9250).
        assert!(left[220] > 0.09 && left[220] < 0.0925, "{}", left[220]);
        // Each roll wrap, 250 frames later, is de-clicked too.
        assert!(quiet(320, 420) < 1e-3, "no dip at the roll's wrap");
        let worst = left[250..550]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(worst < 0.01, "a step of {worst} at the wrap");
    }

    #[test]
    fn slicer_roll_in_the_render_path() {
        // Sections of 1000 frames from 4000; playback is at 5500 (section 1).
        let mut s = deck(60000);
        s.pads.slicer = SlicerAudio {
            on: true,
            b: domain(4000.0, 1000.0),
            ..Default::default()
        };
        run(&mut s, 5500);
        assert!((s.pos - 5500.0).abs() < 1e-6);
        // Section 5 is pressed with a quantize boundary at 5600: nothing moves before it.
        s.pads.slicer.bg = Some(s.pos);
        s.pads.slicer.pending = Some((5600.0, 9000.0, 9250.0));
        let out = run(&mut s, 100);
        assert!((out[198] - 0.05599).abs() < 1e-5, "{}", out[198]);
        assert!(s.pads.slicer.roll.is_none());
        // At the boundary playback is at the section's start and rolls over 250 frames.
        let out = run(&mut s, 600);
        assert!((out[0] - 0.09).abs() < 1e-5, "{}", out[0]);
        assert!((out[2 * 249] - 0.09249).abs() < 1e-5);
        assert!((out[2 * 250] - 0.09).abs() < 1e-5, "{}", out[2 * 250]);
        assert_eq!(s.pads.slicer.roll, Some((9000.0, 9250.0)));
        assert_eq!(s.pads.slicer.starts, 1);
        // The background position ran on as if nothing had happened.
        assert!((s.pads.slicer.bg.unwrap() - 6200.0).abs() < 1e-6);
        // Let go: back to the background position when it reaches the next boundary (7000).
        s.pads.slicer.ret_at = Some(7000.0);
        run(&mut s, 799);
        assert!(s.pads.slicer.roll.is_some());
        let out = run(&mut s, 10);
        assert!(s.pads.slicer.roll.is_none() && s.pads.slicer.bg.is_none());
        assert!((out[2] - 0.07).abs() < 1e-5, "{}", out[2]);
        assert!((s.pos - 7009.0).abs() < 1e-6, "{}", s.pos);
    }

    #[test]
    fn slicer_unquantized_press_jumps_at_once_and_loop_mode_wraps() {
        let mut s = deck(60000);
        s.pads.slicer = SlicerAudio {
            on: true,
            b: domain(4000.0, 1000.0),
            ..Default::default()
        };
        run(&mut s, 4100);
        // Without quantize the boundary is the position itself.
        s.pads.slicer.bg = Some(s.pos);
        s.pads.slicer.pending = Some((s.pos, 6000.0, 6500.0));
        let out = run(&mut s, 10);
        assert!((out[0] - 0.06).abs() < 1e-5);
        // And the return is at once too.
        s.pads.slicer.ret_at = Some(0.0);
        let out = run(&mut s, 10);
        assert!((out[0] - 0.0411).abs() < 1e-5, "{}", out[0]);
        // SLICER LOOP: the end of the domain leads back to its start.
        s.pads.slicer.loop_mode = true;
        run(&mut s, 12000 - 4120);
        assert!((s.pos - 12000.0).abs() < 1e-6);
        let out = run(&mut s, 5);
        assert!((out[0] - 0.04).abs() < 1e-5, "{}", out[0]);
        assert!((s.pos - 4005.0).abs() < 1e-6);
        // A position before the domain is folded into it as well.
        s.pos = 3900.0;
        run(&mut s, 1);
        assert!((s.pos - 11901.0).abs() < 1e-6, "{}", s.pos);
        // SLICER (not loop) leaves the position alone.
        s.pads.slicer.loop_mode = false;
        s.pos = 11990.0;
        run(&mut s, 20);
        assert!((s.pos - 12010.0).abs() < 1e-6);
        // Off: nothing at all.
        let mut s = deck(60000);
        s.pads.slicer.pending = Some((0.0, 6000.0, 6500.0));
        run(&mut s, 10);
        assert!((s.pos - 10.0).abs() < 1e-6);
    }

    fn censor_deck(kind: u8, a: f64, b: f64, beat_secs: f32) -> PlayState {
        let mut s = deck(60000);
        s.pads.censor.arm();
        s.pads.censor.on = true;
        s.pads.censor.kind = kind;
        s.pads.censor.regions = Arc::new(vec![CensorSpan { a, b, beat_secs }]);
        s
    }

    #[test]
    fn censor_applies_itself_inside_regions_only() {
        // REV ROLL from 10000 to 12000: before it the track is untouched.
        let mut s = censor_deck(0, 10000.0, 12000.0, 16.0);
        let out = run(&mut s, 10000);
        assert!((out[2 * 9999] - 0.09999).abs() < 1e-5);
        assert!(s.pads.censor.active.is_none());
        // Inside, what was heard before the region comes backwards (after the 2 ms fade in).
        let out = run(&mut s, 2000);
        assert_eq!(s.pads.censor.active, Some(0));
        assert!((out[2 * 500] - 0.09499).abs() < 2e-5, "{}", out[2 * 500]);
        assert!((out[2 * 1500] - 0.08499).abs() < 2e-5, "{}", out[2 * 1500]);
        // After it the track is back (the position never left its course).
        let out = run(&mut s, 1000);
        assert!(s.pads.censor.active.is_none());
        assert!((out[2 * 999] - 0.12999).abs() < 1e-5, "{}", out[2 * 999]);
        assert!((s.pos - 13000.0).abs() < 1e-6);
        // Switched off, or without its buffer, a region does nothing.
        let mut s = censor_deck(0, 10000.0, 12000.0, 16.0);
        s.pads.censor.on = false;
        let out = run(&mut s, 11000);
        assert!((out[2 * 10500] - 0.105).abs() < 1e-5);
    }

    #[test]
    fn censor_fades_out_when_the_deck_leaves_a_region() {
        // ECHO cuts the track inside the region; leaving it used to jump from the quiet
        // repeat straight back to the track in one sample. Now the track crossfades back in
        // over 3.33 ms (147 frames at 44.1 kHz).
        for kind in [0u8, 1, 2, 3] {
            let mut s = censor_deck(kind, 10000.0, 14410.0, 0.01);
            run(&mut s, 10000);
            let mut out = run(&mut s, 4410);
            out.extend(run(&mut s, 400));
            let left: Vec<f32> = out.iter().step_by(2).copied().collect();
            let worst = left[4400..]
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0f32, f32::max);
            assert!(
                worst < 0.005,
                "kind {kind}: a step of {worst} when leaving the region"
            );
            // The fade has finished and the track plays untouched.
            assert!(s.pads.censor.active.is_none());
            assert!(
                (left[4410 + 399] - 0.14809).abs() < 1e-5,
                "kind {kind}: {}",
                left[4410 + 399]
            );
        }
    }

    #[test]
    fn censor_trans_echo_and_brake() {
        // TRANS at layer level 0.5 (`trans_duty(0.5)` = half), a cycle of 0.01 s (441
        // frames): open for 220.5 frames, its gate moving at 1 / 3.33 ms (147 frames).
        let mut s = censor_deck(1, 10000.0, 14410.0, 0.01);
        run(&mut s, 10000);
        let out = run(&mut s, 4410);
        assert!(
            (out[2 * (441 + 200)] - 0.10641).abs() < 2e-5,
            "{}",
            out[2 * 641]
        );
        assert!(
            (out[2 * (441 + 73)] - 0.10514 * 74.0 / 147.0).abs() < 2e-3,
            "{}",
            out[2 * 514]
        );
        assert_eq!(out[2 * (441 + 400)], 0.0);
        assert_eq!(out[2 * (882 + 400)], 0.0);
        // ECHO (RELEASE FX) with a beat of 0.01 s: the 441 frames before the region repeat,
        // each time at 0.7 of the last, and the track's own sound is gone.
        let mut s = censor_deck(2, 10000.0, 14410.0, 0.01);
        run(&mut s, 10000);
        let out = run(&mut s, 4410);
        let first = out[2 * 300];
        let second = out[2 * (441 + 300)];
        assert!((first - 0.09859 * 0.7).abs() < 2e-4, "{first}");
        assert!((second - 0.09859 * 0.49).abs() < 2e-4, "{second}");
        // V.BRAKE over 0.02 s (882 frames): rekordbox's `brake_step` takes the speed down in
        // a straight line to 1/8 (frame 772), then at 0.20559 per second; the level is the
        // speed x 8 (at most 1).
        let mut s = censor_deck(3, 10000.0, 14410.0, 0.02);
        run(&mut s, 10000);
        let out = run(&mut s, 4410);
        // (By frame 200 it has read 200 - 200^2 / 1764 = 177 frames: 0.10177; the track 0.102.)
        assert!((out[2 * 200] - 0.10177).abs() < 2e-5, "{}", out[2 * 200]);
        // (Slower than the track: by frame 800 it has read less than 800 frames of it.)
        assert!(out[2 * 800] < 0.105, "{}", out[2 * 800]);
        let sp = s.pads.censor.brake_speed;
        assert!(
            (sp - (0.125 - (4410.0 - 772.0) * 0.20559 / 44100.0)).abs() < 2e-3,
            "{sp}"
        );
        // The position is never touched by any of them.
        assert!((s.pos - 14410.0).abs() < 1e-6);
    }
}
