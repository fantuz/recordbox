//! The deck effects receive the selected signal. The bypass follows the
//! identical source, transport, EQ and fader gains with its own filter history.
use super::{Iso3, PlayState};
use crate::mixer::Eq3;

pub(super) struct Route {
    dry: [f32; 4],
    active: bool,
    pub(super) eq: Iso3,
    pub(super) eq3: Eq3,
}

impl Route {
    pub(super) fn new() -> Self {
        Self {
            dry: [0.0; 4],
            active: false,
            eq: Iso3::new(),
            eq3: Eq3::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        if self.active {
            *self = Self::new();
        }
    }

    pub(super) fn begin(&mut self, target: [f32; 4], playing: bool) {
        if !playing {
            self.dry = target;
        }
        self.active = true;
    }

    #[inline]
    pub(super) fn advance(&mut self, target: [f32; 4], step: f32) -> [f32; 4] {
        if self.dry != target {
            for (gain, to) in self.dry.iter_mut().zip(target) {
                *gain += (to - *gain).clamp(-step, step);
            }
        }
        self.dry
    }
}

impl PlayState {
    /// No second decode or separation. Before separation is requested the
    /// ordinary full-channel effect remains available. On a progressive track
    /// the source reader protects any samples beyond the published prefix.
    pub(super) fn selective_fx(&self) -> bool {
        (self.stem_fx != [true; 4] || self.dsp.parts.dry != [0.0; 4])
            && (self.stems.is_some() || self.stem_preview.is_some())
    }

    pub(super) fn split_rack(&self) -> bool {
        // The censor constructs replacement audio from full-channel history.
        // Its input cannot be subtracted from that replacement downstream.
        self.selective_fx() && !(self.pads.censor.on && !self.pads.censor.regions.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{render_deck_cue, stem_mix_tests::deck, DeckRecovery, DeckRoute, Src};
    use std::cell::Cell;

    #[test]
    fn split_preserves_stem_iso_mutes_and_progressive_seeks() {
        let (mut s, mix, parts) = deck();
        let stems = s.stems.take().unwrap();
        let live = crate::stems::Live::test_prefix(stems.len, &stems.data, 16384);
        let gains = [0.25, 0.0, 0.5, 1.25, 0.75];
        let src = Src {
            audio: s.audio.as_deref().unwrap(),
            frames: mix.len(),
            stems: None,
            preview: Some((&live, live.ready_frames())),
            g: Cell::new(gains),
            stem_ratio: 1.0,
            out_rate: 44_100,
        };
        for i in [0, 11, 247, 3582, 12345] {
            let plain = src.at(i as f64, 1.0);
            for n in 0..4 {
                let mut bypass = [0.0; 4];
                bypass[n] = 1.0;
                let (full, dry) = src.read::<true>(i as f64, 1.0, bypass);
                assert_eq!(full, plain);
                let expected = parts[n][i] * (gains[0] + gains[n + 1]);
                assert!((dry[0] - expected).abs() < 1e-6 && dry[0] == dry[1]);
            }
        }
        let (full, dry) = src.read::<true>(19000.5, 1.0, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(
            dry,
            [full.0, full.1],
            "unfinished samples never enter a selective effect"
        );
        src.g.set([0.0, 0.0, 0.0, 0.0, 1.0]);
        let (_, dry) = src.read::<true>(1024.0, 1.0, [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(
            dry, [0.0; 2],
            "muted parts must not reappear on the dry bus"
        );
    }

    #[test]
    fn color_fx_follow_parts_through_key_lock_eq_faders_and_headphones() {
        // Only the left channel contains vocals. Compare against two complete
        // reference decks so even a one-sample dry path delay is observable.
        let render = |selection, color, strip| {
            let (mut s, _, parts) = deck();
            let audio = std::sync::Arc::get_mut(s.audio.as_mut().unwrap()).unwrap();
            for (i, frame) in audio.samples.chunks_exact_mut(2).enumerate() {
                frame.copy_from_slice(&[parts[3][i], parts[0][i]]);
            }
            let st = std::sync::Arc::get_mut(s.stems.as_mut().unwrap()).unwrap();
            st.data.fill(0.0);
            st.data[st.len..2 * st.len].copy_from_slice(&parts[0]);
            st.data[6 * st.len..7 * st.len].copy_from_slice(&parts[3]);
            s.strip = strip;
            s.eq_pos = [0.55, 0.40, 0.65];
            s.trim = 0.86;
            s.cue_gain = 0.70;
            s.ch_fader = 0.65;
            s.tempo = 1.071;
            s.master_tempo = true;
            s.cfx_color = color;
            s.stem_fx = selection;
            let mut out = vec![0.0; 32768];
            let mut cue = vec![0.0; out.len()];
            for (a, b) in out.chunks_mut(512).zip(cue.chunks_mut(512)) {
                render_deck_cue(&mut s, a, b, 2, 48_000);
            }
            (out, cue, s.pos)
        };
        for strip in [1, 2, 3] {
            let (dry, dry_cue, dry_pos) = render([true; 4], 0.5, strip);
            let (wet, wet_cue, wet_pos) = render([true; 4], 0.95, strip);
            let (out, cue, pos) = render([false, false, false, true], 0.95, strip);
            assert_eq!(pos, dry_pos);
            assert_eq!(pos, wet_pos);
            assert!(pos > 12000.0);
            for (got, original, filtered) in [(&out, &dry, &wet), (&cue, &dry_cue, &wet_cue)] {
                let mut effect = 0.0;
                for i in (8192..got.len()).step_by(2) {
                    effect += (original[i] - filtered[i]).abs();
                    assert!(
                        (got[i] - filtered[i]).abs() < 2e-5,
                        "strip {strip} vocal {i}"
                    );
                    assert!(
                        (got[i + 1] - original[i + 1]).abs() < 2e-5,
                        "strip {strip} drums {i}"
                    );
                }
                assert!(effect > 1.0, "expected audible filter on vocals");
            }
        }
    }

    #[test]
    fn deselecting_every_part_keeps_the_track_audible_without_generated_noise() {
        let (mut s, original, _) = deck();
        s.strip = 1;
        s.cfx_kind = 3;
        s.cfx_color = 0.9;
        s.stem_fx = [false; 4];
        let mut out = vec![0.0; 8192];
        render_deck_cue(&mut s, &mut out, &mut [], 2, 44100);
        for (frame, expected) in out.chunks_exact(2).zip(original).skip(1024) {
            assert!((frame[0] - expected).abs() < 1e-5);
            assert!((frame[1] - expected).abs() < 1e-5);
        }
    }

    #[test]
    fn bypass_tracks_recovery_silence_and_selection_changes() {
        let (mut s, mix, _) = deck();
        s.stem_fx = [false, false, false, true];
        let mut recovery = DeckRecovery::default();
        recovery.miss(44100);
        let mut out = [0.0; 1024];
        let mut dry = [0.0; 1024];
        let mut wait = std::time::Duration::ZERO;
        for (block, silent) in [false, false, true].into_iter().enumerate() {
            if block == 1 {
                s.stem_fx = [true; 4];
            }
            if silent {
                s.stem_fx = [false, true, false, true];
            }
            out.fill(0.0);
            dry.fill(0.0);
            recovery.render(
                &mut s,
                &mut out,
                &mut [],
                2,
                44100,
                &mut DeckRoute {
                    dry: Some(&mut dry),
                    index: 0,
                    silent,
                    wait: &mut wait,
                },
            );
            for i in 0..512 {
                let gain = if block == 0 {
                    super::super::recovery_gain(i, 44)
                } else {
                    1.0
                };
                let expected = if silent {
                    0.0
                } else {
                    gain * mix[512 * block + i]
                };
                assert!((out[2 * i] + dry[2 * i] - expected).abs() < 1e-6);
            }
            if block == 1 {
                assert_eq!(dry[1023], 0.0);
            }
            if silent {
                assert!(out.iter().chain(&dry).all(|x| *x == 0.0));
            }
        }
    }
}
