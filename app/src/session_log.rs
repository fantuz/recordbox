//! What the decks and the audio output were doing, for the app log (#94).
//!
//! After a system crash the log is the only record of the last minutes (#93). The interface
//! thread passes a snapshot of the transport and the output here a few times a second. Each
//! deck's start and stop is logged when it happens, and a state line follows every 30 s while
//! anything plays: the decks, the output's rate and buffer, and the overruns and lock timeouts
//! since the previous line. Lines carry deck numbers and counts only, no track names or paths.

use std::time::{Duration, Instant};

/// How often a playing session records its state.
pub(crate) const STATE_INTERVAL: Duration = Duration::from_secs(30);

/// Counters the callback publishes, as totals since the output opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub over_budget: u64,
    pub lock_timeouts: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Snapshot {
    pub playing: [bool; 4],
    /// Rate, requested buffer and delivered callback size of the open output.
    pub output: Option<(u32, Option<u32>, Option<u32>)>,
    pub counters: Counters,
}

#[derive(Default)]
pub(crate) struct Breadcrumbs {
    playing: [bool; 4],
    last_state: Option<(Instant, Counters)>,
}

impl Breadcrumbs {
    /// Lines for the log after this snapshot (usually none).
    pub(crate) fn observe(&mut self, now: Instant, snapshot: &Snapshot) -> Vec<String> {
        let mut lines = Vec::new();
        for (deck, (&was, &is)) in self.playing.iter().zip(&snapshot.playing).enumerate() {
            if was != is {
                lines.push(format!(
                    "deck {}: {}",
                    deck + 1,
                    if is { "playing" } else { "stopped" }
                ));
            }
        }
        let was_playing = self.playing.contains(&true);
        let playing = snapshot.playing.contains(&true);
        self.playing = snapshot.playing;
        let due = self
            .last_state
            .is_none_or(|(at, _)| now.saturating_duration_since(at) >= STATE_INTERVAL);
        if (playing && (due || !was_playing)) || (was_playing && !playing) {
            lines.push(self.state_line(snapshot));
            self.last_state = Some((now, snapshot.counters));
        }
        lines
    }

    fn state_line(&self, snapshot: &Snapshot) -> String {
        // A reopened output starts its totals again.
        let since = |now: u64, before: u64| if now >= before { now - before } else { now };
        let previous = self
            .last_state
            .map(|(_, counters)| counters)
            .unwrap_or_default();
        let decks: Vec<String> = (1..=4)
            .zip(snapshot.playing)
            .filter(|(_, on)| *on)
            .map(|(n, _)| n.to_string())
            .collect();
        let decks = if decks.is_empty() {
            "no deck playing".to_owned()
        } else {
            format!("playing decks {}", decks.join(", "))
        };
        let output = match snapshot.output {
            None => "output closed".to_owned(),
            Some((rate, requested, delivered)) => format!(
                "output {rate} Hz · buffer {}{}",
                requested.map_or_else(|| "default".to_owned(), |frames| format!("{frames} frames")),
                delivered.map_or_else(String::new, |frames| format!(" (callback {frames})")),
            ),
        };
        format!(
            "state: {decks} · {output} · over-budget callbacks +{} · lock timeouts +{}",
            since(snapshot.counters.over_budget, previous.over_budget),
            since(snapshot.counters.lock_timeouts, previous.lock_timeouts),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(playing: [bool; 4], over_budget: u64) -> Snapshot {
        Snapshot {
            playing,
            output: Some((48_000, Some(256), Some(256))),
            counters: Counters {
                over_budget,
                lock_timeouts: 1,
            },
        }
    }

    #[test]
    fn starts_and_stops_are_logged_when_they_happen_and_state_every_thirty_seconds() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut crumbs = Breadcrumbs::default();
        assert!(
            crumbs.observe(at(0), &snapshot([false; 4], 0)).is_empty(),
            "an idle start says nothing"
        );

        let lines = crumbs.observe(at(1), &snapshot([true, false, false, false], 0));
        assert_eq!(lines[0], "deck 1: playing");
        assert!(
            lines[1].starts_with(
                "state: playing decks 1 · output 48000 Hz · buffer 256 frames (callback 256)"
            ),
            "{lines:?}"
        );
        assert_eq!(lines.len(), 2);

        assert!(crumbs
            .observe(at(10), &snapshot([true, false, false, false], 0))
            .is_empty());
        assert_eq!(
            crumbs.observe(at(12), &snapshot([true, true, false, false], 2)),
            ["deck 2: playing"]
        );
        let state = crumbs.observe(at(31), &snapshot([true, true, false, false], 5));
        assert_eq!(state.len(), 1);
        assert!(state[0].contains("playing decks 1, 2"), "{state:?}");
        assert!(
            state[0].ends_with("over-budget callbacks +5 · lock timeouts +0"),
            "{state:?}"
        );

        let stop = crumbs.observe(at(40), &snapshot([false; 4], 5));
        assert_eq!(stop[..2], ["deck 1: stopped", "deck 2: stopped"]);
        assert!(stop[2].starts_with("state: no deck playing"), "{stop:?}");
        assert!(
            crumbs.observe(at(100), &snapshot([false; 4], 5)).is_empty(),
            "idle sessions stay quiet"
        );
    }

    #[test]
    fn without_an_output_the_state_says_so_and_counters_restart_with_a_new_output() {
        let start = Instant::now();
        let mut crumbs = Breadcrumbs::default();
        let none = Snapshot {
            playing: [false, false, true, false],
            output: None,
            counters: Counters::default(),
        };
        let lines = crumbs.observe(start, &none);
        assert_eq!(lines[0], "deck 3: playing");
        assert!(lines[1].contains("output closed"), "{lines:?}");
        // A reopened output starts its totals again; a smaller total is not negative.
        let mut reopened = snapshot([false, false, true, false], 3);
        reopened.counters.lock_timeouts = 0;
        crumbs.last_state = Some((
            start,
            Counters {
                over_budget: 9,
                lock_timeouts: 4,
            },
        ));
        let state = crumbs.observe(start + STATE_INTERVAL, &reopened);
        assert!(
            state[0].ends_with("over-budget callbacks +3 · lock timeouts +0"),
            "{state:?}"
        );
    }
}
