//! Recordbox's memory budget (#110).
//!
//! Each line comes from the buffers the code allocates: tests below check the deck, STEMS and
//! Beat FX lines against what loading and preparing actually allocate, and that the table in
//! docs/MEMORY.md is the one `markdown_table` prints. Adding a buffer to one of these paths
//! without updating this tally fails those tests.
//!
//! Loads that grow with the track (deck PCM, STEMS) are admitted against the memory the
//! operating system reports as available, minus loads still in flight (`Admission`), and a
//! refusal names both sizes.

pub(crate) const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Decoded deck audio: interleaved stereo f32 at the source rate (audio.rs, `Decoded`).
pub(crate) const fn deck_bytes(seconds: u64, rate: u64) -> u64 {
    seconds * rate * 2 * 4
}

/// The rate of separated STEMS (stems/mod.rs, `Stems`).
pub(crate) const STEMS_RATE: u64 = 44_100;

/// STEMS: four stereo parts, planar f32 at 44.1 kHz.
pub(crate) const fn stems_bytes(seconds: u64) -> u64 {
    seconds * STEMS_RATE * 4 * 2 * 4
}

/// Beat FX rack prepared at 48 kHz (fx.rs, `lock_prepared_at`) with both units on all six
/// channels and every slot holding the effect that needs the most memory: an upper bound.
/// Measured by `the_beat_fx_line_matches_a_prepared_rack`.
pub(crate) const BEAT_FX_RACK_48K: u64 = 352 * MIB;

/// What the rack may add above 48 kHz, up to 192 kHz (fx.rs, `EXTRA_FX_BYTES`).
pub(crate) const BEAT_FX_HIGH_RATE: u64 = 192 * MIB;

/// The recorder's pre-roll ring: 192,000 stereo f32 frames (recorder.rs).
pub(crate) const RECORDER_PREROLL: u64 = 192_000 * 2 * 4;

/// The longest whole-track deck load (audio.rs, `WHOLE_PCM_BYTES`).
pub(crate) const DECK_CEILING: u64 = crate::audio::WHOLE_PCM_BYTES as u64;

/// The expected full set the budget is written for.
pub(crate) const SET_DECKS: u64 = 4;
pub(crate) const SET_TRACK_SECONDS: u64 = 10 * 60;
pub(crate) const SET_RATE: u64 = 48_000;
/// Sampler: 4 banks of 16 pads, 4 s each at 48 kHz, stereo f32.
pub(crate) const SET_SAMPLER: u64 = 64 * deck_bytes(4, SET_RATE);

/// Peak for the expected set, rounded up. `the_expected_set_fits_the_target` keeps the sum
/// below it; docs/MEMORY.md explains each line.
pub(crate) const TARGET_BYTES: u64 = 7 * GIB;

/// One analysis job for a track of `seconds` at `rate`, with the beat and key models resident
/// (analysis.rs, `estimated_batch_bytes`).
pub(crate) fn analysis_job_bytes(seconds: u64, rate: u64) -> u64 {
    crate::analysis::estimated_working_bytes(seconds as f64, rate as u32)
        .saturating_add(crate::analysis::MODEL_WORK_BYTES)
}

/// The most the live separator buffers for a track while STEMS are made (stems/live.rs).
pub(crate) const LIVE_STEMS: u64 = crate::stems::LIVE_MAX_BYTES as u64;

/// The expected set: what each consumer holds, in bytes, with how it was sized.
pub(crate) fn expected_set() -> Vec<(&'static str, u64, String)> {
    let minutes = SET_TRACK_SECONDS / 60;
    let khz = SET_RATE / 1000;
    vec![
        ("Deck audio", SET_DECKS * deck_bytes(SET_TRACK_SECONDS, SET_RATE), format!(
            "{SET_DECKS} decks × {minutes} min at {khz} kHz, stereo f32: {} each. One deck holds at most {}", size(deck_bytes(SET_TRACK_SECONDS, SET_RATE)), size(DECK_CEILING))),
        ("STEMS", SET_DECKS * stems_bytes(SET_TRACK_SECONDS), format!(
            "{SET_DECKS} tracks × 4 stereo parts at 44.1 kHz, f32: {} each", size(stems_bytes(SET_TRACK_SECONDS)))),
        ("STEMS separation in progress", LIVE_STEMS, "The live separator's buffer for one track, at most. The model's own working set is not counted".into()),
        ("Beat FX", BEAT_FX_RACK_48K, format!(
            "Rack at 48 kHz, both units on all six channels with the largest effect in every slot (an upper bound). Above 48 kHz it may add up to {}", size(BEAT_FX_HIGH_RATE))),
        ("Sampler", SET_SAMPLER, format!("4 banks × 16 pads × 4 s at {khz} kHz, stereo f32")),
        ("Analysis job", analysis_job_bytes(SET_TRACK_SECONDS, SET_RATE), format!(
            "One {minutes}-minute track at {khz} kHz with the beat and key models resident")),
        ("Recorder pre-roll", RECORDER_PREROLL, "192,000 stereo f32 frames".into()),
    ]
}

pub(crate) fn expected_total() -> u64 {
    expected_set().iter().map(|(_, bytes, _)| bytes).sum()
}

/// The budget table in docs/MEMORY.md.
#[cfg(test)]
pub(crate) fn markdown_table() -> String {
    use std::fmt::Write as _;
    let mut table =
        String::from("| Consumer | Expected set | How it is sized |\n| --- | ---: | --- |\n");
    for (name, bytes, how) in expected_set() {
        let _ = writeln!(table, "| {name} | {} | {how} |", size(bytes));
    }
    let _ = writeln!(
        table,
        "| **Total** | **{}** | Target: {} |",
        size(expected_total()),
        size(TARGET_BYTES)
    );
    table
}

/// Memory the loaders may promise in all: half of what the operating system reports as
/// available (Windows: also half the remaining commit; Linux: within cgroup limits), a
/// quarter of installed memory on macOS. `None` when it cannot be read.
pub(crate) fn loading_budget() -> Option<u64> {
    crate::jobs::batch_memory_bytes()
}

/// For the app log at startup: the expected set, the target and what loads may take now.
pub(crate) fn startup_line() -> String {
    format!(
        "memory: expected set {} (target {}, docs/MEMORY.md) · loading budget now {}",
        size(expected_total()),
        size(TARGET_BYTES),
        loading_budget().map_or_else(|| "unknown".to_owned(), size),
    )
}

/// Sizes for messages: MiB below 10 GiB, GiB with one decimal above.
pub(crate) fn size(bytes: u64) -> String {
    if bytes >= 10 * GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

/// Loads admitted but not finished, shared by deck PCM and STEMS. The OS estimate of available
/// memory already includes finished loads; in-flight ones are subtracted so simultaneous
/// loads cannot each assume the same free memory.
pub(crate) static IN_FLIGHT: parking_lot::Mutex<u64> = parking_lot::Mutex::new(0);

/// Memory promised to one load until it finishes or fails.
pub(crate) struct Admission<'a> {
    total: &'a parking_lot::Mutex<u64>,
    pub(crate) bytes: u64,
}

impl<'a> Admission<'a> {
    /// Admit `needed` bytes for `what` if the loading `budget` (see `loading_budget`) minus
    /// loads in flight covers it; otherwise refuse with both sizes. An unknown budget admits.
    pub(crate) fn exact(
        total: &'a parking_lot::Mutex<u64>,
        what: &str,
        needed: u64,
        budget: Option<u64>,
    ) -> Result<Self, String> {
        let mut held = total.lock();
        if let Some(budget) = budget {
            let left = budget.saturating_sub(*held);
            if needed > left {
                return Err(format!(
                    "{what} need {}, and {} is available for loading now. Close other applications, eject a deck or wait for another load to finish, then try again.",
                    size(needed), size(left),
                ));
            }
        }
        *held += needed;
        Ok(Self {
            total,
            bytes: needed,
        })
    }

    /// Promise a deck decode whatever the budget has left, up to `ceiling`. The decode stops
    /// when it reaches the promise. An unknown budget promises the ceiling.
    pub(crate) fn up_to(
        total: &'a parking_lot::Mutex<u64>,
        ceiling: u64,
        budget: Option<u64>,
    ) -> Result<Self, String> {
        let mut held = total.lock();
        let bytes = budget.unwrap_or(ceiling).saturating_sub(*held).min(ceiling);
        // Less than one stereo frame cannot hold any audio.
        if bytes < 2 * std::mem::size_of::<f32>() as u64 {
            return Err(format!(
                "Not enough memory to load a deck: no memory is left for loading another deck (budget {}, held by other loads {}). Close other applications or wait for another load to finish, then try again.",
                size(budget.unwrap_or(ceiling)), size(*held),
            ));
        }
        *held += bytes;
        Ok(Self { total, bytes })
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut total = self.total.lock();
        *total = total.saturating_sub(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documented_budget_matches_the_code() {
        // Read at run time so an edited table is checked without a rebuild; the copy compiled
        // in covers a test executable run away from the source tree.
        let doc =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/MEMORY.md"))
                .unwrap_or_else(|_| include_str!("../../docs/MEMORY.md").to_owned())
                // A Windows checkout can have CRLF line endings.
                .replace("\r\n", "\n");
        let table = markdown_table();
        assert!(!table.is_empty());
        assert!(
            doc.contains(&table),
            "docs/MEMORY.md must contain this table (memory_budget::markdown_table):\n{table}"
        );
    }

    #[test]
    fn the_expected_set_fits_the_target() {
        let set = expected_set();
        let names: Vec<&str> = set.iter().map(|(name, _, _)| *name).collect();
        for wanted in [
            "Deck audio",
            "STEMS",
            "Beat FX",
            "Sampler",
            "Analysis job",
            "Recorder pre-roll",
        ] {
            assert!(
                names.iter().any(|name| name.starts_with(wanted)),
                "{wanted} is missing from {names:?}"
            );
        }
        assert!(set.iter().all(|(_, bytes, _)| *bytes > 0));
        let total = expected_total();
        assert!(
            total <= TARGET_BYTES,
            "the expected set needs {}, over the {} target",
            size(total),
            size(TARGET_BYTES)
        );
        assert!(
            total > TARGET_BYTES - GIB,
            "the target is more than 1 GiB above the set ({})",
            size(total)
        );
        // Four 10-minute decks with STEMS: the audio itself is the bulk of it.
        assert_eq!(deck_bytes(SET_TRACK_SECONDS, SET_RATE), 230_400_000);
        assert_eq!(stems_bytes(SET_TRACK_SECONDS), 846_720_000);
    }

    #[test]
    fn deck_and_stems_lines_match_what_loading_allocates() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("three seconds.wav");
        crate::demo::write_wav(&wav, 48_000, &vec![0.1; 3 * 48_000 * 2]).unwrap();
        let decoded = crate::audio::decode_for_deck(
            wav.to_str().unwrap(),
            crate::audio::WHOLE_PCM_BYTES,
            || false,
        )
        .unwrap();
        let held = (decoded.samples.capacity() * std::mem::size_of::<f32>()) as u64;
        let budget = deck_bytes(3, 48_000);
        assert!(
            held >= budget && held <= budget + budget / 8,
            "deck PCM holds {held} bytes for a {budget}-byte budget line"
        );

        let frames = 3 * STEMS_RATE as usize;
        // A cache file as `stems::save` writes it (the header, then planar i16 PCM). Written
        // here because `save` refuses volumes with less than 10 % free.
        let cache = dir.path().join("three seconds.stems");
        let mut bytes = crate::stems::MAGIC.to_vec();
        bytes.extend_from_slice(&(frames as u64).to_le_bytes());
        bytes.resize(bytes.len() + frames * 8 * 2, 0);
        std::fs::write(&cache, bytes).unwrap();
        let loaded = crate::stems::load(&cache).unwrap();
        assert_eq!(
            (loaded.data.capacity() * std::mem::size_of::<f32>()) as u64,
            stems_bytes(3)
        );
    }

    /// Heap left allocated by preparing a rack at 48 kHz with both units on every channel and
    /// `kind` in all three slots.
    fn rack_bytes(kind: crate::fx::Kind) -> u64 {
        let unit = || {
            let mut unit = crate::fx::UnitParams::new();
            unit.assign = [true; crate::fx::CHANNELS];
            for slot in &mut unit.slots {
                *slot = crate::fx::SlotParams::new(kind);
                slot.on = true;
            }
            unit
        };
        let shared = parking_lot::Mutex::new(None);
        let ((), retained) = crate::rt_guard::heap_retained(|| {
            drop(crate::fx::lock_prepared_at(
                &shared,
                [unit(), unit()],
                [false; 4],
                [crate::fx::PadSet::NONE; 4],
                false,
                false,
                48_000,
            ));
        });
        u64::try_from(retained).unwrap_or(0)
    }

    #[test]
    fn the_beat_fx_line_matches_a_prepared_rack() {
        // The line is an upper bound for the rack: both units on all six channels, every slot
        // holding the effect that needs the most memory.
        let mut sizes: Vec<(u64, &str)> = crate::fx::INFO
            .iter()
            .map(|info| (rack_bytes(info.kind), info.name))
            .collect();
        sizes.sort_unstable();
        let (largest, name) = *sizes.last().unwrap();
        let low = BEAT_FX_RACK_48K - BEAT_FX_RACK_48K / 10;
        assert!(
            (low..=BEAT_FX_RACK_48K).contains(&largest),
            "the largest rack at 48 kHz ({name} in every slot) holds {largest} bytes ({}); BEAT_FX_RACK_48K is {} ({}). \
             Update it and docs/MEMORY.md. All: {sizes:?}",
            size(largest), BEAT_FX_RACK_48K, size(BEAT_FX_RACK_48K),
        );
    }

    #[test]
    fn a_load_that_does_not_fit_is_refused_with_both_sizes() {
        let pool = parking_lot::Mutex::new(0);
        let first =
            Admission::exact(&pool, "STEMS for this track", 300 * MIB, Some(500 * MIB)).unwrap();
        assert_eq!(*pool.lock(), 300 * MIB);
        let error = Admission::exact(&pool, "STEMS for this track", 300 * MIB, Some(500 * MIB))
            .err()
            .unwrap();
        assert!(
            error.contains("STEMS for this track need 300 MiB"),
            "{error}"
        );
        assert!(
            error.contains("200 MiB is available"),
            "the 500 MiB budget minus the 300 MiB in flight: {error}"
        );
        drop(first);
        assert_eq!(*pool.lock(), 0);
        assert!(
            Admission::exact(&pool, "STEMS for this track", 300 * MIB, Some(500 * MIB)).is_ok()
        );
        assert!(
            Admission::exact(&pool, "x", 50 * GIB, None).is_ok(),
            "unknown availability admits"
        );
    }

    #[test]
    fn a_deck_takes_what_is_left_up_to_its_ceiling() {
        let pool = parking_lot::Mutex::new(0);
        let gib = DECK_CEILING;
        let first = Admission::up_to(&pool, gib, Some(gib * 2)).unwrap();
        assert_eq!(first.bytes, gib);
        let second = Admission::up_to(&pool, gib, Some(gib + 512)).unwrap();
        assert_eq!(second.bytes, 512);
        let error = Admission::up_to(&pool, gib, Some(gib + 512)).err().unwrap();
        assert!(
            error.contains("no memory is left for loading another deck"),
            "{error}"
        );
        assert!(
            error.contains(&size(gib + 512)),
            "{error} names what other loads hold"
        );
        drop(second);
        assert_eq!(*pool.lock(), gib);
        drop(first);
        assert_eq!(*pool.lock(), 0);
        assert_eq!(Admission::up_to(&pool, gib, None).unwrap().bytes, gib);
    }

    #[test]
    fn the_startup_line_names_the_set_and_the_target() {
        let line = startup_line();
        assert!(
            line.starts_with("memory: expected set 6611 MiB (target 7168 MiB"),
            "{line}"
        );
        assert!(line.contains("loading budget now "), "{line}");
    }

    #[test]
    fn sizes_read_as_mib_or_gib() {
        assert_eq!(size(612 * MIB), "612 MiB");
        assert_eq!(size(MIB + 1), "2 MiB");
        assert_eq!(size(12 * GIB + GIB / 2), "12.5 GiB");
    }
}
