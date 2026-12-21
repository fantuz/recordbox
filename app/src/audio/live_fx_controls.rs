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

pub(crate) struct Controls {
    revision: AtomicU64,
    applied: AtomicU64,
    rows: [[AtomicU32; 5]; 8],
}

impl Controls {
    const fn new() -> Self {
        Self {
            revision: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            rows: [const { [const { AtomicU32::new(0) }; 5] }; 8],
        }
    }

    pub(crate) fn publish(&self, knobs: Knobs) {
        self.write(knobs, || {});
    }

    fn write(&self, knobs: Knobs, halfway: impl FnOnce()) {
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
        self.revision.fetch_add(1, SeqCst);
    }

    /// Retire rides authored for a previous route before applying a new one.
    pub(crate) fn discard(&self) {
        self.applied.store(self.revision.load(SeqCst), SeqCst);
    }

    /// One bounded attempt. Keep rendering the last complete settings if the UI
    /// is busy or suspended. Never spin, wait or acquire another lock.
    pub(super) fn apply(&self, rack: &mut Rack) {
        let revision = self.revision.load(SeqCst);
        if revision & 1 != 0 || revision == self.applied.load(SeqCst) {
            return;
        }
        let knobs = Knobs(
            self.rows
                .each_ref()
                .map(|row| row.each_ref().map(|cell| f32::from_bits(cell.load(SeqCst)))),
        );
        if self.revision.load(SeqCst) != revision {
            return;
        }
        for (i, unit) in rack.units.iter_mut().enumerate() {
            knobs.update(&mut unit.params, i);
        }
        self.applied.store(revision, SeqCst);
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
    fn rack_replacement_discards_a_pending_edit() {
        let controls = Controls::new();
        controls.publish(Knobs::read(&settings(0.9)));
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
            },
            [false; 4],
            false,
            RATE,
            Default::default(),
        );
        assert!(ready.complete);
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
                        CONTROLS.write(Knobs::read(&settings(0.8)), pause);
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
                    MAIL.knobs(Knobs::read(&settings(0.1)));
                    MAIL.knobs(Knobs::read(&edited));
                }
                Route::Published if i != 0 => {
                    // Multiple UI edits in one period. Only the newest is audible.
                    CONTROLS.publish(Knobs::read(&settings(0.1)));
                    CONTROLS.publish(Knobs::read(&edited));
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
