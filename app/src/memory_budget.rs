//! Recordbox's memory budget (#110).
//!
//! Each line comes from the buffers the code allocates: tests below check the deck, STEMS and
//! Beat FX lines against what loading and preparing actually allocate, and that the table in
//! docs/MEMORY.md is the one `markdown_table` prints. Adding a buffer to one of these paths
//! without updating this tally fails those tests.
//!
//! Interactive loads (a deck's audio, STEMS, a separation) are admitted against the memory the
//! operating system reports as available, less a safety margin and what loads in progress
//! still need (`Ledger`). A refusal names the sizes.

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

/// Shared deck and sampler polyphase tables. Checked against retained heap.
pub(crate) const RESAMPLING_TABLES: u64 = 13 * MIB;

/// The recorder's pre-roll ring: 192,000 stereo f32 frames (recorder.rs).
pub(crate) const RECORDER_PREROLL: u64 = 192_000 * 2 * 4;

/// SPSC samples between the recorder tap and the disk writer.
pub(crate) const RECORDER_HANDOFF: u64 = (1 << 19) * 4;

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
        ("Resampling tables", RESAMPLING_TABLES, "One set shared by the decks and sampler, rounded up".into()),
        ("Recorder pre-roll", RECORDER_PREROLL, "192,000 stereo f32 frames".into()),
        ("Recorder handoff", RECORDER_HANDOFF, "524,288 f32 samples queued for the writer".into()),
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

/// For the app log at startup: the expected set, the target and what loads may take now.
pub(crate) fn startup_line() -> String {
    format!(
        "memory: expected set {} (target {}, docs/MEMORY.md) · available now {} · loads keep {} free",
        size(expected_total()),
        size(TARGET_BYTES),
        available_now().map_or_else(|| "unknown".to_owned(), size),
        size(SAFETY_MARGIN),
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

/// What an interactive load leaves free for the system and other applications.
pub(crate) const SAFETY_MARGIN: u64 = 512 * MIB;

/// Memory the operating system reports as available now, as its own monitor shows it: Linux
/// `MemAvailable` (as `free` shows it) within cgroup limits; Windows the smaller of available
/// physical memory and remaining commit (Task Manager's Available and Committed); macOS
/// installed memory times `kern.memorystatus_level`. `None` when it cannot be read.
pub(crate) fn available_now() -> Option<u64> {
    crate::jobs::interactive_available_bytes()
}

/// Interactive loads: a deck's audio, STEMS from the cache, a separation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Load {
    Deck,
    StemsCache,
    Separation,
}

/// A load that does not fit, with the figures behind the refusal.
#[derive(Debug)]
pub(crate) struct Refused {
    pub(crate) load: Load,
    pub(crate) needed: u64,
    pub(crate) available: u64,
    pub(crate) outstanding: u64,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (action, needs) = match self.load {
            Load::Deck => ("load this track", "its audio needs"),
            Load::StemsCache => ("load STEMS for this track", "they need"),
            Load::Separation => ("separate STEMS for this track", "the separation needs"),
        };
        write!(
            f,
            "Not enough memory to {action}: {needs} {}, {} is available now and Recordbox keeps {} free for the system",
            size(self.needed),
            size(self.available),
            size(SAFETY_MARGIN),
        )?;
        if self.outstanding > 0 {
            write!(
                f,
                "; loads in progress still need {}",
                size(self.outstanding)
            )?;
        }
        write!(
            f,
            ". Close other applications or eject a deck, then try again."
        )
    }
}

impl std::error::Error for Refused {}

/// What a load has taken from the figure `available_now` reports, given what it has reserved
/// and what it has written: Windows charges commit when memory is reserved; Linux and macOS
/// count a page as used once it is written.
pub(crate) const fn counted(reserved: u64, written: u64, windows: bool) -> u64 {
    if windows {
        reserved
    } else {
        written
    }
}

/// A promise: the estimate for one load, and how much of it the load has allocated so far.
struct Promise {
    needed: u64,
    allocated: std::sync::atomic::AtomicU64,
}

/// Interactive loads in progress. The OS figure already includes what they have allocated, so
/// each counts only the part of its estimate it has not allocated yet.
pub(crate) struct Ledger {
    promises: parking_lot::Mutex<Vec<std::sync::Arc<Promise>>>,
}

/// The ledger the app's loads share.
pub(crate) static LOADS: Ledger = Ledger::new();

impl Ledger {
    pub(crate) const fn new() -> Self {
        Self {
            promises: parking_lot::Mutex::new(Vec::new()),
        }
    }

    /// Estimates of loads in progress, less what they have allocated.
    #[cfg(test)]
    pub(crate) fn outstanding(&self) -> u64 {
        Self::still_needed(&self.promises.lock())
    }

    fn still_needed(promises: &[std::sync::Arc<Promise>]) -> u64 {
        use std::sync::atomic::Ordering::Relaxed;
        promises
            .iter()
            .map(|promise| {
                promise
                    .needed
                    .saturating_sub(promise.allocated.load(Relaxed))
            })
            .sum()
    }

    /// Admit a load of about `needed` bytes against `available` (see `available_now`) minus
    /// the safety margin and what loads in progress still need. Unknown availability admits.
    pub(crate) fn admit(
        &self,
        load: Load,
        needed: u64,
        available: Option<u64>,
    ) -> Result<Admission<'_>, Refused> {
        let mut promises = self.promises.lock();
        let outstanding = Self::still_needed(&promises);
        let room = match available {
            Some(available) => {
                let room = available
                    .saturating_sub(SAFETY_MARGIN)
                    .saturating_sub(outstanding);
                if needed > room {
                    return Err(Refused {
                        load,
                        needed,
                        available,
                        outstanding,
                    });
                }
                room
            }
            None => u64::MAX,
        };
        let promise = std::sync::Arc::new(Promise {
            needed,
            allocated: std::sync::atomic::AtomicU64::new(0),
        });
        promises.push(std::sync::Arc::clone(&promise));
        Ok(Admission {
            ledger: self,
            promise,
            room,
        })
    }
}

/// An admitted load. Dropping it ends the promise.
pub(crate) struct Admission<'a> {
    ledger: &'a Ledger,
    promise: std::sync::Arc<Promise>,
    /// What the load may grow to: the memory that was free for it when it was admitted.
    pub(crate) room: u64,
}

impl Admission<'_> {
    /// The load has reserved `reserved` bytes so far and written `written` of them.
    pub(crate) fn allocated(&self, reserved: u64, written: u64) {
        self.promise.allocated.store(
            counted(reserved, written, cfg!(windows)),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Report allocations made by `note_allocated` on this thread to this admission until the
    /// guard is dropped (the deck decoder notes its growth there).
    pub(crate) fn on_this_thread(&self) -> ThreadGuard {
        CURRENT.with(|current| *current.borrow_mut() = Some(std::sync::Arc::clone(&self.promise)));
        ThreadGuard(())
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        self.ledger
            .promises
            .lock()
            .retain(|promise| !std::sync::Arc::ptr_eq(promise, &self.promise));
    }
}

pub(crate) struct ThreadGuard(());

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| current.borrow_mut().take());
    }
}

thread_local! {
    static CURRENT: std::cell::RefCell<Option<std::sync::Arc<Promise>>> = const { std::cell::RefCell::new(None) };
}

/// A load on this thread has reserved `reserved` bytes and written `written` of them in all
/// (see `Admission::on_this_thread`).
pub(crate) fn note_allocated(reserved: u64, written: u64) {
    CURRENT.with(|current| {
        if let Some(promise) = &*current.borrow() {
            promise.allocated.store(
                counted(reserved, written, cfg!(windows)),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    });
}

/// What decoding a deck track of `seconds` at `rate` will hold: the PCM plus 5 % and 8 MiB for
/// decoder scratch, at most the deck's ceiling (a longer track stops there with the "split it"
/// message). Unknown or implausible metadata uses `DECK_UNKNOWN`.
pub(crate) fn deck_estimate(seconds: f64, rate: u32) -> u64 {
    if !(seconds.is_finite() && seconds > 0.0 && seconds <= 24.0 * 3600.0)
        || !(8_000..=768_000).contains(&rate)
    {
        return DECK_UNKNOWN;
    }
    let pcm = (seconds * f64::from(rate)).ceil() as u64 * 2 * std::mem::size_of::<f32>() as u64;
    (pcm + pcm / 20 + 8 * MIB).min(DECK_CEILING)
}

/// The estimate when a track's duration or rate is unknown: ten minutes at 96 kHz.
pub(crate) const DECK_UNKNOWN: u64 = deck_bytes(600, 96_000);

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
            "Resampling tables",
            "Recorder pre-roll",
            "Recorder handoff",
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
    fn recorder_lines_match_the_complete_engine_allocation() {
        let (engine, retained) = crate::rt_guard::heap_retained(crate::recorder::Engine::new);
        assert_eq!(engine.ring.capacity() as u64 * 4, RECORDER_HANDOFF);
        assert_eq!(retained as u64, RECORDER_PREROLL + RECORDER_HANDOFF);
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

    const GB8_AVAILABLE: u64 = 4 * GIB;

    #[test]
    fn two_deck_decodes_on_an_8_gb_mac_leave_room_for_stems() {
        // An 8 GB Mac with 4 GiB available. Before, each decode promised min(half, 1 GiB),
        // so two decodes left nothing for STEMS.
        let ledger = Ledger::new();
        let track = deck_estimate(7.0 * 60.0, 44_100);
        let first = ledger
            .admit(Load::Deck, track, Some(GB8_AVAILABLE))
            .unwrap();
        let second = ledger
            .admit(Load::Deck, track, Some(GB8_AVAILABLE))
            .unwrap();
        assert_eq!(ledger.outstanding(), 2 * track);
        let stems = ledger.admit(Load::StemsCache, stems_bytes(7 * 60), Some(GB8_AVAILABLE));
        assert!(
            stems.is_ok(),
            "{}",
            stems.err().map(|e| e.to_string()).unwrap_or_default()
        );
        drop((first, second));
    }

    #[test]
    fn what_a_load_has_allocated_counts_once() {
        // The OS figure (1.5 GiB) already excludes the 500 MiB a deck decode has written; only
        // the 200 MiB it has not allocated yet is still promised.
        let ledger = Ledger::new();
        let deck = ledger.admit(Load::Deck, 700 * MIB, Some(3 * GIB)).unwrap();
        deck.allocated(500 * MIB, 500 * MIB);
        assert_eq!(ledger.outstanding(), 200 * MIB);
        let stems = ledger
            .admit(Load::StemsCache, 700 * MIB, Some(3 * GIB / 2))
            .unwrap();
        deck.allocated(900 * MIB, 900 * MIB);
        assert_eq!(
            ledger.outstanding(),
            700 * MIB,
            "the STEMS promise remains; an overrun is not negative"
        );
        drop(stems);
    }

    #[test]
    fn a_refusal_states_the_available_figure_the_margin_and_what_loads_in_progress_need() {
        let ledger = Ledger::new();
        let error = ledger
            .admit(Load::StemsCache, 808 * MIB, Some(GIB))
            .err()
            .unwrap();
        assert_eq!(
            (error.needed, error.available, error.outstanding),
            (808 * MIB, GIB, 0)
        );
        let text = error.to_string();
        assert!(
            text.starts_with("Not enough memory to load STEMS for this track: they need 808 MiB"),
            "{text}"
        );
        assert!(text.contains("1024 MiB is available now"), "{text}");
        assert!(text.contains("keeps 512 MiB free"), "{text}");
        assert!(!text.contains("in progress"), "{text}");

        let decoding = ledger.admit(Load::Deck, 300 * MIB, Some(2 * GIB)).unwrap();
        let error = ledger
            .admit(Load::Separation, 1300 * MIB, Some(2 * GIB))
            .err()
            .unwrap();
        let text = error.to_string();
        assert!(
            text.starts_with("Not enough memory to separate STEMS for this track"),
            "{text}"
        );
        assert!(
            text.contains("loads in progress still need 300 MiB"),
            "names what other loads still need: {text}"
        );
        drop(decoding);
        let deck = Ledger::new()
            .admit(Load::Deck, 2 * GIB, Some(GIB))
            .err()
            .unwrap()
            .to_string();
        assert!(
            deck.starts_with("Not enough memory to load this track: its audio needs 2048 MiB"),
            "{deck}"
        );
    }

    #[test]
    fn unknown_availability_admits_and_a_finished_load_releases_its_promise() {
        let ledger = Ledger::new();
        let admitted = ledger.admit(Load::Separation, 50 * GIB, None).unwrap();
        assert_eq!(admitted.room, u64::MAX);
        assert_eq!(ledger.outstanding(), 50 * GIB);
        drop(admitted);
        assert_eq!(ledger.outstanding(), 0);
    }

    #[test]
    fn a_deck_may_grow_to_the_memory_free_for_it_when_admitted() {
        let ledger = Ledger::new();
        let first = ledger.admit(Load::Deck, 100 * MIB, Some(2 * GIB)).unwrap();
        assert_eq!(first.room, 2 * GIB - SAFETY_MARGIN);
        let second = ledger.admit(Load::Deck, 100 * MIB, Some(2 * GIB)).unwrap();
        assert_eq!(
            second.room,
            2 * GIB - SAFETY_MARGIN - 100 * MIB,
            "less the first deck's promise"
        );
        drop((first, second));
    }

    #[test]
    fn a_deck_estimate_covers_its_decoded_audio() {
        let pcm = deck_bytes(7 * 60, 44_100);
        let estimate = deck_estimate(7.0 * 60.0, 44_100);
        assert!(
            estimate >= pcm + pcm / 20 && estimate <= pcm + pcm / 20 + 9 * MIB,
            "{estimate} for {pcm}"
        );
        assert_eq!(deck_estimate(0.0, 44_100), DECK_UNKNOWN);
        assert_eq!(deck_estimate(f64::NAN, 44_100), DECK_UNKNOWN);
        assert_eq!(deck_estimate(300.0, 0), DECK_UNKNOWN);
        assert_eq!(
            deck_estimate(1e9, 44_100),
            DECK_UNKNOWN,
            "a corrupt duration does not claim terabytes"
        );
    }

    #[test]
    fn windows_counts_what_is_reserved_and_the_others_what_is_written() {
        // Windows charges commit at the reservation; Linux and macOS when a page is written.
        assert_eq!(counted(300 * MIB, 100 * MIB, true), 300 * MIB);
        assert_eq!(counted(300 * MIB, 100 * MIB, false), 100 * MIB);
        let ledger = Ledger::new();
        let stems = ledger.admit(Load::StemsCache, 400 * MIB, None).unwrap();
        stems.allocated(400 * MIB, 50 * MIB);
        let expected = if cfg!(windows) { 0 } else { 350 * MIB };
        assert_eq!(ledger.outstanding(), expected);
    }

    #[test]
    fn a_track_longer_than_the_deck_limit_is_estimated_at_the_limit() {
        // Three hours at 96 kHz would be 8 GiB: the decode stops at the ceiling with the
        // "split it" message, so the estimate must not refuse it as "not enough memory" or
        // hold several GiB off other decks.
        assert_eq!(deck_estimate(3.0 * 3600.0, 96_000), DECK_CEILING);
        let ledger = Ledger::new();
        let long = ledger
            .admit(
                Load::Deck,
                deck_estimate(3.0 * 3600.0, 96_000),
                Some(3 * GIB),
            )
            .unwrap();
        assert!(ledger
            .admit(Load::Deck, deck_estimate(420.0, 44_100), Some(3 * GIB))
            .is_ok());
        drop(long);
        assert!(deck_estimate(420.0, 44_100) < DECK_CEILING);
    }

    #[test]
    fn decoding_a_deck_shrinks_its_promise_as_it_writes() {
        // Fails if the decoder stops noting what it has written (audio.rs, DecodeLimit::packet).
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("three seconds.wav");
        crate::demo::write_wav(&wav, 48_000, &vec![0.1; 3 * 48_000 * 2]).unwrap();
        let ledger = Ledger::new();
        let estimate = deck_estimate(3.0, 48_000);
        let deck = ledger.admit(Load::Deck, estimate, None).unwrap();
        let decoded = {
            let _noted = deck.on_this_thread();
            crate::audio::decode_for_deck(
                wav.to_str().unwrap(),
                crate::audio::WHOLE_PCM_BYTES,
                || false,
            )
            .unwrap()
        };
        let pcm = (decoded.samples.len() * 4) as u64;
        assert!(
            ledger.outstanding() <= estimate - pcm,
            "the promise still holds {} of {estimate} after {pcm} bytes were written",
            ledger.outstanding()
        );
    }

    #[test]
    fn allocations_are_noted_for_the_admission_on_this_thread_only() {
        let ledger = Ledger::new();
        let deck = ledger.admit(Load::Deck, 100 * MIB, None).unwrap();
        note_allocated(10 * MIB, 10 * MIB);
        assert_eq!(
            ledger.outstanding(),
            100 * MIB,
            "no admission on this thread yet"
        );
        {
            let _guard = deck.on_this_thread();
            note_allocated(40 * MIB, 40 * MIB);
            std::thread::scope(|scope| {
                scope.spawn(|| note_allocated(90 * MIB, 90 * MIB));
            });
            assert_eq!(ledger.outstanding(), 60 * MIB);
        }
        note_allocated(100 * MIB, 100 * MIB);
        assert_eq!(ledger.outstanding(), 60 * MIB, "the guard has ended");
    }

    #[test]
    fn the_startup_line_names_the_set_and_the_target() {
        let line = startup_line();
        assert!(
            line.starts_with("memory: expected set 6626 MiB (target 7168 MiB"),
            "{line}"
        );
        assert!(
            line.contains("available now ") && line.ends_with("loads keep 512 MiB free"),
            "{line}"
        );
    }

    #[test]
    fn sizes_read_as_mib_or_gib() {
        assert_eq!(size(612 * MIB), "612 MiB");
        assert_eq!(size(MIB + 1), "2 MiB");
        assert_eq!(size(12 * GIB + GIB / 2), "12.5 GiB");
    }
}
