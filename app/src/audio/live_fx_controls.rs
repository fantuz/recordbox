//! Continuous edits for the prepared Beat FX rack (#171). The UI is the sole
//! producer. One audio period at a time consumes while holding RACK. Changes
//! requiring DSP preparation or edges use the ordered fx::live mailbox.

use crate::fx::{Rack, SlotParams, UnitParams};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

// Three multi slots plus the single slot in each of two units. No ownership
// crosses the boundary, including when several UI edits coalesce in a period.
type Row = [f32; 5];
pub(crate) struct Knobs([Row; 8]);

fn read(slot: &SlotParams) -> Row {
    [
        slot.level,
        slot.value,
        slot.time_ms.unwrap_or_default(),
        slot.knob[0],
        slot.knob[1],
    ]
}

impl Knobs {
    pub(crate) fn read(units: &[UnitParams; 2]) -> Self {
        Self(std::array::from_fn(|i| {
            let unit = &units[i / 4];
            read(unit.slots.get(i % 4).unwrap_or(&unit.one))
        }))
    }

    pub(crate) fn update(&self, unit: &mut UnitParams, index: usize) {
        for (i, slot) in unit
            .slots
            .iter_mut()
            .chain(std::iter::once(&mut unit.one))
            .enumerate()
        {
            let [level, value, ms, a, b] = self.0[4 * index + i];
            slot.level = level;
            slot.value = value;
            slot.knob = [a, b];
            // A switch between hardware TIME and beat sync is a structural edit.
            if let Some(t) = &mut slot.time_ms {
                *t = ms;
            }
        }
    }
}

pub(crate) static CONTROLS: Controls = Controls::new();

/// The newest controller message the interface had handled, and from which controller hub
/// (#117). Rides from another hub (an earlier one, or none at all) never apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Handled {
    pub hub: u16,
    pub seq: u64,
}

impl Handled {
    const SEQ: u64 = (1 << 48) - 1;

    fn pack(self) -> u64 {
        (u64::from(self.hub) << 48) | (self.seq & Self::SEQ)
    }

    fn unpack(v: u64) -> Self {
        Self {
            hub: (v >> 48) as u16,
            seq: v & Self::SEQ,
        }
    }

    /// Whether the ride with message number `stamp` (low 32 bits; 0 for none) from `hub` is
    /// newer than these settings. Compared on 32 bits so a long session can wrap.
    #[inline]
    fn behind(self, hub: u16, stamp: u32) -> bool {
        stamp != 0
            && hub != 0
            && hub == self.hub
            && (stamp.wrapping_sub(self.seq as u32) as i32) > 0
    }
}

pub(crate) struct Controls {
    revision: AtomicU64,
    applied: AtomicU64,
    rows: [[AtomicU32; 5]; 8],
    /// The newest controller message the interface had handled when it wrote `rows`
    /// (`Handled`, packed), inside the revision window, so it always describes those rows.
    absorbed: AtomicU64,
    /// The newest controller message the rack's own settings include (audio side, packed).
    heard: AtomicU64,
    /// LEVEL/DEPTH knobs the controller worker applied before the interface (#117): per row,
    /// the message's number (high 32 bits) and the level (low 32 bits), 0 for none, and the
    /// hub they came from. Only the worker writes them, under the hub's routing lock.
    rides: [AtomicU64; 8],
    ride_hub: AtomicU32,
}

impl Controls {
    const fn new() -> Self {
        Self {
            revision: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            rows: [const { [const { AtomicU32::new(0) }; 5] }; 8],
            absorbed: AtomicU64::new(0),
            heard: AtomicU64::new(0),
            rides: [const { AtomicU64::new(0) }; 8],
            ride_hub: AtomicU32::new(0),
        }
    }

    /// `absorbed`: the newest controller message the interface had handled (its rows include
    /// every ride up to it).
    pub(crate) fn publish(&self, knobs: Knobs, absorbed: Handled) {
        self.write(knobs, absorbed, || {});
    }

    fn write(&self, knobs: Knobs, absorbed: Handled, halfway: impl FnOnce()) {
        // All cells share the revision's sequential ordering. Odd means a
        // partial edit. The reader can never combine rows from two revisions.
        self.revision.fetch_add(1, SeqCst);
        let store = |i: usize| {
            for (cell, v) in self.rows[i].iter().zip(knobs.0[i]) {
                cell.store(v.to_bits(), SeqCst);
            }
        };
        for i in 0..4 {
            store(i);
        }
        halfway();
        for i in 4..8 {
            store(i);
        }
        self.absorbed.store(absorbed.pack(), SeqCst);
        self.revision.fetch_add(1, SeqCst);
    }

    /// The controller worker turned a LEVEL/DEPTH knob (#117): `row` is unit x 4 + slot (3 is
    /// single mode), as `Knobs` orders them. The next audio period plays it, with or without
    /// an interface frame, until the interface's own rows include that message.
    pub(crate) fn ride(&self, row: usize, level: f32, from: Handled) {
        let Some(cell) = self.rides.get(row) else {
            return;
        };
        if !level.is_finite() {
            return;
        }
        if self.ride_hub.swap(u32::from(from.hub), SeqCst) != u32::from(from.hub) {
            // Another hub's rides are void.
            for other in &self.rides {
                other.store(0, SeqCst);
            }
        }
        // Message number 0 does not exist (the hub starts at 1); a wrapped 0 is skipped.
        let stamp = (from.seq as u32).max(1);
        cell.store(
            (u64::from(stamp) << 32) | u64::from(level.clamp(0.0, 1.0).to_bits()),
            SeqCst,
        );
    }

    /// Retire rides authored for a previous route before applying a new one.
    pub(crate) fn discard(&self) {
        self.applied.store(self.revision.load(SeqCst), SeqCst);
    }

    /// Audio: a new route's settings include every controller message up to `absorbed`.
    pub(crate) fn route_applied(&self, absorbed: Handled) {
        self.heard.store(absorbed.pack(), SeqCst);
    }

    /// One bounded attempt. Keep rendering the last complete settings if the UI
    /// is busy or suspended. Never spin, wait or acquire another lock.
    pub(crate) fn apply(&self, rack: &mut Rack) {
        let revision = self.revision.load(SeqCst);
        if revision & 1 == 0 && revision != self.applied.load(SeqCst) {
            let knobs = Knobs(
                self.rows
                    .each_ref()
                    .map(|row| row.each_ref().map(|cell| f32::from_bits(cell.load(SeqCst)))),
            );
            let absorbed = self.absorbed.load(SeqCst);
            if self.revision.load(SeqCst) == revision {
                for (i, unit) in rack.units.iter_mut().enumerate() {
                    knobs.update(&mut unit.params, i);
                }
                self.applied.store(revision, SeqCst);
                self.heard.store(absorbed, SeqCst);
            }
        }
        // Controller rides the settings above do not include yet.
        let heard = Handled::unpack(self.heard.load(SeqCst));
        let hub = self.ride_hub.load(SeqCst) as u16;
        for (i, cell) in self.rides.iter().enumerate() {
            let ride = cell.load(SeqCst);
            if heard.behind(hub, (ride >> 32) as u32) {
                let unit = &mut rack.units[i / 4].params;
                let slot = if i % 4 == 3 {
                    &mut unit.one
                } else {
                    &mut unit.slots[i % 4]
                };
                slot.level = f32::from_bits(ride as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{
        render_cue, Decoded, MasterGain, PlayState, StreamDecks, RACK_LOCK_TIMEOUTS,
    };
    use crate::fx::live::{Route as LiveRoute, MAIL};
    use crate::fx::{lock_prepared_at, Kind, PadSet, RACK};
    use parking_lot::Mutex;
    use std::sync::{mpsc, Arc};

    const RATE: u32 = 48_000;
    const BLOCK: usize = 2 * 192;
    const WARM: usize = 64;
    const STALL: usize = 64;
    const RIDES: usize = 128;

    fn settings(level: f32) -> [UnitParams; 2] {
        let mut units = [UnitParams::new(); 2];
        units[0].assign[0] = true;
        units[0].single = true;
        units[0].one = SlotParams {
            on: true,
            level,
            time_ms: Some(50.0),
            ..SlotParams::new(Kind::Echo)
        };
        // A second unit makes a torn update observable independently of the sound.
        units[1].slots[2].level = 1.0 - level;
        units
    }

    #[test]
    fn a_controller_ride_plays_until_the_interface_rows_include_it() {
        // #117: FX LEVEL from the controller worker, with or without an interface frame.
        let controls = Controls::new();
        let mut rack = Rack::new();
        let level = |rack: &Rack| rack.units[0].params.one.level;
        let hub = |seq| Handled { hub: 7, seq };
        controls.publish(Knobs::read(&settings(0.2)), hub(10));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.2);
        // The worker rides message 11 to 0.7: the next period plays it.
        controls.ride(3, 0.7, hub(11));
        let ((), heap) = crate::rt_guard::forbid_alloc(|| controls.apply(&mut rack));
        assert_eq!(heap, 0);
        assert_eq!(level(&rack), 0.7);
        assert_eq!(
            rack.units[1].params.slots[2].level, 0.8,
            "other rows untouched"
        );
        // An interface frame that has not handled message 11 yet cannot put 0.2 back.
        controls.publish(Knobs::read(&settings(0.2)), hub(10));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.7);
        // Once it has, its rows rule again, a later mouse edit included.
        controls.publish(Knobs::read(&settings(0.7)), hub(11));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.7);
        controls.publish(Knobs::read(&settings(0.4)), hub(12));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.4);
        // A route that already includes the ride also retires it.
        controls.ride(3, 0.9, hub(13));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.9);
        controls.discard();
        controls.route_applied(hub(13));
        rack.units[0].params.one.level = 0.3;
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.3);
        // Not a number never reaches the rack, and neither does another hub's ride (an
        // interface with no controller, or a replaced hub).
        controls.ride(3, f32::NAN, hub(14));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.3);
        controls.ride(3, 0.6, Handled { hub: 8, seq: 20 });
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.3);
        controls.publish(Knobs::read(&settings(0.3)), Handled::default());
        controls.ride(3, 0.6, hub(21));
        controls.apply(&mut rack);
        assert_eq!(level(&rack), 0.3);
    }

    #[test]
    fn rack_replacement_discards_a_pending_edit() {
        let controls = Controls::new();
        controls.publish(Knobs::read(&settings(0.9)), Handled::default());
        controls.discard();
        let mut rack = Rack::new();
        let original = rack.units[0].params;
        controls.apply(&mut rack);
        assert!(rack.units[0].params == original);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Route {
        Dry,
        Direct,
        Published,
        Structural,
    }

    fn submit(settings: [UnitParams; 2]) {
        let ready = MAIL.submit(
            LiveRoute {
                settings,
                enabled: true,
                performance: true,
                color: [(0, 0.5, 0.5); 2],
                release: None,
                master_bpm: 120.0,
                pads: [PadSet::NONE; 4],
                pad_bpm: [120.0; 4],
                pad_quantize: [false; 4],
                merge: None,
                cancel: [0; 2],
                absorbed: Handled::default(),
            },
            None,
            [false; 4],
            false,
            RATE,
            Default::default(),
        );
        assert!(ready.is_ok_and(|ready| ready.complete));
    }

    fn capture(route: Route) -> Vec<f32> {
        let n = RATE as usize * 2;
        let samples = (0..n)
            .flat_map(|i| {
                let x = 0.08 * (std::f32::consts::TAU * (i % 96) as f32 / 96.0).sin();
                [x, x]
            })
            .collect();
        let states = [Arc::new(Mutex::new(PlayState {
            audio: Some(Arc::new(Decoded {
                sr: RATE,
                samples,
                raw_frames: n,
                damaged: 0,
                truncated: false,
            })),
            playing: true,
            volume: 1.0,
            ..Default::default()
        }))];
        *RACK.lock() = None;
        CONTROLS.discard();
        let initial = settings(0.55);
        if route == Route::Structural {
            submit(initial);
        } else if route != Route::Dry {
            let mut rack = lock_prepared_at(
                &RACK,
                initial,
                [false; 4],
                [PadSet::NONE; 4],
                false,
                false,
                RATE,
            );
            rack.enabled = true;
            rack.performance = true;
            rack.tempo_follows = true;
            for (unit, params) in rack.units.iter_mut().zip(initial) {
                unit.params = params;
            }
            assert!(rack.active());
        }
        let mut recovery = StreamDecks::new();
        let mut gain = MasterGain::default();
        let mut samples = vec![0.0; (WARM + STALL + RIDES) * BLOCK];
        let mut blocks = samples.chunks_exact_mut(BLOCK);
        let mut render = || {
            let block = blocks.next().unwrap();
            render_cue(
                &states,
                block,
                &mut [],
                2,
                RATE,
                &mut recovery,
                None,
                &mut gain,
                None,
            );
        };
        for _ in 0..WARM {
            render();
        }
        let mut checked_render = |expected: &[UnitParams; 2]| {
            let ((), traffic) = crate::rt_guard::forbid_alloc(&mut render);
            assert_eq!(traffic, 0, "callback allocated or freed memory");
            if route != Route::Dry {
                let shared = RACK.lock();
                let rack = shared.as_ref().unwrap();
                for (unit, params) in rack.units.iter().zip(expected) {
                    assert_eq!(unit.params.assign, params.assign);
                    assert_eq!(unit.params.one.level, params.one.level);
                    assert_eq!(unit.params.slots[2].level, params.slots[2].level);
                }
            }
        };
        if route == Route::Structural {
            // Adding a second channel must not reset the live Echo on deck 1.
            let mut next = settings(0.8);
            next[1].assign[3] = true;
            submit(next);
        }
        if matches!(route, Route::Published | Route::Structural) {
            std::thread::scope(|scope| {
                let (held, paused) = mpsc::sync_channel(0);
                let (resume, waiting) = mpsc::sync_channel(0);
                let ui = scope.spawn(move || {
                    let pause = || {
                        held.send(()).unwrap();
                        waiting
                            .recv_timeout(std::time::Duration::from_secs(30))
                            .unwrap();
                    };
                    if route == Route::Structural {
                        MAIL.stall_producer(pause);
                    } else {
                        CONTROLS.write(Knobs::read(&settings(0.8)), Handled::default(), pause);
                    }
                });
                paused.recv().unwrap();
                for _ in 0..STALL {
                    checked_render(&initial);
                }
                resume.send(()).unwrap();
                ui.join().unwrap();
            });
        } else {
            for _ in 0..STALL {
                checked_render(&initial);
            }
        }
        for i in 0..RIDES {
            let mut edited = settings(if i % 2 == 0 { 0.8 } else { 0.6 });
            match route {
                Route::Direct => {
                    let mut shared = RACK.lock();
                    let rack = shared.as_mut().unwrap();
                    for (unit, params) in rack.units.iter_mut().zip(edited) {
                        unit.params = params;
                    }
                }
                Route::Structural => {
                    edited[1].assign[3] = i % 2 == 0;
                    if i != 0 {
                        submit(edited);
                    }
                    MAIL.knobs(Knobs::read(&settings(0.1)), None, Handled::default());
                    MAIL.knobs(Knobs::read(&edited), None, Handled::default());
                }
                Route::Published if i != 0 => {
                    // Multiple UI edits in one period. Only the newest is audible.
                    CONTROLS.publish(Knobs::read(&settings(0.1)), Handled::default());
                    CONTROLS.publish(Knobs::read(&edited), Handled::default());
                }
                _ => {}
            }
            checked_render(&edited);
        }
        samples
    }

    #[test]
    fn suspended_ui_and_continuous_edits_keep_every_wet_period() {
        // The production mixer and FX health counters are process globals.
        const CHILD: &str = "RECORDBOX_LIVE_FX_CONTROLS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "audio::live_fx_controls::tests::suspended_ui_and_continuous_edits_keep_every_wet_period", "--nocapture"])
                .env(CHILD, "1")
                .output().unwrap();
            assert!(
                child.status.success()
                    && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
                "child failed:\n{}\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr),
            );
            return;
        }
        crate::sinc::warm();
        let before = RACK_LOCK_TIMEOUTS.load(SeqCst);
        let dry = capture(Route::Dry);
        let reference = capture(Route::Direct);
        let wet = capture(Route::Published);
        let structural = capture(Route::Structural);
        assert_eq!(RACK_LOCK_TIMEOUTS.load(SeqCst), before);
        for block in WARM..(WARM + STALL + RIDES) {
            let span = block * BLOCK..(block + 1) * BLOCK;
            let out = &wet[span.clone()];
            assert!(
                structural[span.clone()] == reference[span.clone()],
                "structural handoff mismatch in period {block}"
            );
            assert!(
                out == &reference[span.clone()],
                "wet frame mismatch in period {block}"
            );
            assert!(
                out.iter()
                    .zip(&dry[span])
                    .any(|(a, b)| (a - b).abs() > 1e-4),
                "dry period {block}"
            );
        }
    }
}
