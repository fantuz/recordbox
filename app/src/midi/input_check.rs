//! Passive observations of the same decoded events used by the connected port.
use super::{act_accepts, in_class, registry, Act, Kind, MidiMap};
use crate::{
    midi_csv::Entry,
    midi_map::{Event, Val},
};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub(crate) const WINDOW: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Default)]
pub(crate) struct RotationCheck {
    pub(crate) mapped: bool,
    pub(crate) positive: bool,
    pub(crate) negative: bool,
}

impl RotationCheck {
    fn notice(&mut self, motion: f64) {
        self.positive |= motion > 0.0;
        self.negative |= motion < 0.0;
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct DeckCheck {
    pub(crate) play_mapped: bool,
    pub(crate) cue_mapped: bool,
    pub(crate) rim: RotationCheck,
    pub(crate) platter: RotationCheck,
    pub(crate) touch_mapped: bool,
    pub(crate) play: bool,
    pub(crate) cue: bool,
    pub(crate) touch: bool,
    pub(crate) release: bool,
}

impl DeckCheck {
    pub(crate) fn any_mapped(self) -> bool {
        self.play_mapped
            || self.cue_mapped
            || self.rim.mapped
            || self.platter.mapped
            || self.touch_mapped
    }
    fn rotation(&mut self, platter: bool) -> &mut RotationCheck {
        if platter {
            &mut self.platter
        } else {
            &mut self.rim
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Report {
    pub(crate) packets: u32,
    pub(crate) decks: [DeckCheck; 4],
    until: Option<Instant>,
}

impl Report {
    pub(crate) fn remaining(self, now: Instant) -> Duration {
        self.until
            .map_or(Duration::ZERO, |d| d.saturating_duration_since(now))
    }

    fn started(map: &MidiMap, now: Instant) -> Self {
        let mut report = Self {
            until: Some(now + WINDOW),
            ..Self::default()
        };
        for input in map.live_inputs() {
            let entry = &input.e;
            let Some(deck) = entry
                .deck
                .checked_sub(1)
                .and_then(|n| report.decks.get_mut(n as usize))
            else {
                continue;
            };
            match relevant(entry) {
                Some(Act::PlayPause) => deck.play_mapped = true,
                Some(Act::Cue) => deck.cue_mapped = true,
                Some(Act::Jog(platter)) => deck.rotation(platter).mapped = true,
                Some(Act::JogTouch) => deck.touch_mapped = true,
                _ => {}
            }
        }
        report
    }

    fn observe(&mut self, event: Option<Event>) {
        self.packets = self.packets.saturating_add(1);
        let Some(ev) = event else { return };
        let Some(d) = ev
            .deck
            .checked_sub(1)
            .and_then(|n| self.decks.get_mut(n as usize))
        else {
            return;
        };
        match (registry().get(ev.tag).map(|f| f.act), ev.val) {
            (Some(Act::PlayPause), Val::On(true, _)) => d.play = true,
            (Some(Act::Cue), Val::On(true, _)) => d.cue = true,
            (Some(Act::Jog(platter)), Val::Jog { delta, .. }) => {
                d.rotation(platter).notice(f64::from(delta))
            }
            (Some(Act::Jog(platter)), Val::JogSpeed { speed, .. }) => {
                d.rotation(platter).notice(speed)
            }
            (Some(Act::JogTouch), Val::On(touched, _)) => {
                if touched {
                    d.touch = true;
                } else if d.touch {
                    d.release = true;
                }
            }
            _ => {}
        }
    }
}

fn relevant(e: &Entry) -> Option<Act> {
    let act = registry().get(registry().tag(&e.name))?.act;
    if e.kind == Kind::JogTimestamp {
        return None;
    } // A timing prefix is not motion.
    act_accepts(act, in_class(e.kind)?).then_some(act)
}

#[derive(Default)]
pub(super) struct InputCheck {
    active: AtomicBool,
    report: Mutex<Report>,
}

impl InputCheck {
    pub(super) fn start(&self, map: &MidiMap) {
        let mut report = self.report.lock();
        *report = Report::started(map, Instant::now());
        self.active.store(true, Relaxed);
    }

    pub(super) fn stop(&self) {
        let mut report = self.report.lock();
        report.until = None;
        self.active.store(false, Relaxed);
    }

    pub(super) fn report(&self) -> Report {
        *self.report.lock()
    }

    pub(super) fn observe(&self, event: Option<Event>) {
        // Active only at the user's request. The MIDI worker never waits for the UI to
        // read the diagnostic; a missed observation cannot change dispatch or feedback.
        if !self.active.load(Relaxed) {
            return;
        }
        let Some(mut report) = self.report.try_lock() else {
            return;
        };
        if report.remaining(Instant::now()).is_zero() {
            self.active.store(false, Relaxed);
            return;
        }
        report.observe(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guided_check_is_passive_bounded_and_uses_the_decoded_deck_and_sign() {
        let mut map = MidiMap::load("fixture", Some(b"@file,1,fixture\nPlayPause,,Button,,9000,,,,,,,,,,\nCue,,Button,,9001,,,,,,,,,,\nJogScratch,,JogRotate,,,B106,,,,,,,,JogSignedSplit=100;,\nJogTouch,,JogTouch,,,9106,,,,,,,,,\n"), None).unwrap();
        map.tag_inputs(|name| registry().tag(name));
        let check = InputCheck::default();
        check.observe(None);
        assert_eq!(check.report().packets, 0);
        check.start(&map);
        let started = check.report();
        assert!(started.decks[0].play_mapped && started.decks[0].cue_mapped);
        assert!(started.decks[1].platter.mapped && started.decks[1].touch_mapped);
        assert!(!started.decks[2].any_mapped());

        for (idx, m) in [
            [0x90, 0, 0],
            [0x90, 0, 127],
            [0x90, 1, 127],
            [0xb1, 6, 0],
            [0xb1, 6, 99],
            [0xb1, 6, 100],
            [0x81, 6, 0],
            [0x91, 6, 127],
        ]
        .into_iter()
        .enumerate()
        {
            let ev = map.handle(&m, idx as f64);
            check.observe(ev);
        }
        let seen = check.report();
        assert_eq!(seen.packets, 8);
        assert!(seen.decks[0].play && seen.decks[0].cue);
        assert!(!seen.decks[0].platter.positive && !seen.decks[1].play);
        assert!(
            seen.decks[1].platter.positive && seen.decks[1].platter.negative && seen.decks[1].touch
        );
        assert!(
            !seen.decks[1].release,
            "release before a touch is not a complete touch check"
        );
        let ev = map.handle(&[0x81, 6, 64], 20.);
        check.observe(ev);
        assert!(check.report().decks[1].release);
        assert!(seen.remaining(Instant::now() + WINDOW).is_zero());
        check.stop();
        check.observe(None);
        assert_eq!(check.report().packets, 9);
        assert!(check.report().remaining(Instant::now()).is_zero());
        check.start(&map);
        assert_eq!(check.report().packets, 0);
        // A check whose UI is not visible must still stop counting at its deadline.
        check.report.lock().until = Some(Instant::now());
        check.observe(None);
        assert_eq!(check.report().packets, 0);
        assert!(!check.active.load(Relaxed));
    }
    #[test]
    fn guided_inpulse_500_check_distinguishes_rim_platter_and_each_deck() {
        let port = "Hercules DJControl Inpulse 500";
        let profile = crate::midi_csv::trial_profile(port).unwrap();
        let mut map = MidiMap::load(port, Some(profile.csv()), None).unwrap();
        map.tag_inputs(|name| registry().tag(name));
        let check = InputCheck::default();
        check.start(&map);
        let initial = check.report();
        assert!(initial.decks[..2]
            .iter()
            .all(|d| d.rim.mapped && d.platter.mapped && d.touch_mapped));
        assert!(initial.decks[2..].iter().all(|d| !d.any_mapped()));
        // Rim + on deck 1 is not platter +, and rim - on deck 2 must not
        // fill in deck 1's rim. Shift and alternate CC touch are not mapped.
        for packet in [
            [0xb1, 9, 1],
            [0xb1, 10, 127],
            [0xb2, 9, 127],
            [0x91, 8, 127],
            [0x81, 8, 64],
            [0xb4, 9, 127],
            [0xb2, 8, 127],
        ] {
            check.observe(map.handle(&packet, 10.));
        }
        let result = check.report();
        let [left, right, ..] = result.decks;
        assert!(left.rim.positive && !left.rim.negative);
        assert!(!left.platter.positive && left.platter.negative);
        assert!(left.touch && left.release);
        assert!(!right.rim.positive && right.rim.negative);
        assert!(!right.platter.positive && !right.platter.negative);
        assert!(!right.touch && !right.release);
    }
}
