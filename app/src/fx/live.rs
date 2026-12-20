//! UI producer and audio consumer for the live rack (#171).
//!
//! Only audio mutates running DSP. The UI tracks what it has *sent*, including
//! work waiting for a callback, so requesting two effects on one slot never
//! replaces that slot's history. Preparation and destruction happen here on
//! the producer. A suspended producer cannot suspend a wet render: audio tries
//! the transfer once and renders the previous state on a miss.

use super::*;
use crate::audio::live_fx_controls::{Knobs, CONTROLS};
use crate::mfx::{Cmd, Engine, Feedback, SampleUpdates};
use std::collections::VecDeque;
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Release},
};

pub(crate) static MAIL: Mailbox = Mailbox::new();
const EDGES: usize = 8;

#[derive(Clone, Copy)]
pub(crate) struct Route {
    pub settings: [UnitParams; 2],
    pub enabled: bool,
    pub performance: bool,
    pub color: [(u8, f32, f32); 2],
    pub release: Option<(u8, f32)>,
    pub master_bpm: f32,
    pub pads: [PadSet; 4],
    pub pad_bpm: [f32; 4],
    pub pad_quantize: [bool; 4],
    pub merge: Option<[Cmd; 2]>,
    pub cancel: [u32; 2],
}

impl Route {
    fn apply(self, r: &mut Rack) {
        r.performance = self.performance;
        r.enabled = self.enabled;
        r.tempo_follows = true;
        [r.master_cfx_set, r.sampler_cfx_set] = self.color;
        for (unit, params) in r.units.iter_mut().zip(self.settings) {
            unit.params = params;
        }
        r.master_release = self.release;
        r.master_bpm = self.master_bpm;
        r.pad_bpm = self.pad_bpm;
        r.pad_quantize = self.pad_quantize;
        r.pad_set = self.pads;
        if let Some(m) = r.merge.as_deref_mut() {
            if let Some(cmd) = self.merge {
                m.cmd = cmd;
            } else {
                m.stop_audio(self.cancel);
            }
        }
    }
}

/// A sparse addition owns its allocation on the way in and whatever was
/// displaced on the way back. Never drop a Box or a final Arc in receive().
enum Addition {
    Unit(usize, usize, Option<Box<Channel>>),
    Pad(usize, Option<Box<PadChan>>),
    Master(Option<Box<Channel>>),
    Merge(Option<Box<Engine>>),
    Cores {
        unit: Option<usize>,
        bus: usize,
        slot: usize,
        kind: Kind,
        ready: Box<NewCores>,
    },
}

impl Addition {
    fn install(&mut self, r: &mut Rack) {
        use std::mem::swap;
        match self {
            Self::Unit(u, ch, new) => swap(new, &mut r.units[*u].channels[*ch]),
            Self::Pad(ch, new) => swap(new, &mut r.pads[*ch]),
            Self::Master(new) => swap(new, &mut r.master_rel),
            Self::Merge(new) => swap(new, &mut r.merge),
            Self::Cores {
                unit,
                bus,
                slot,
                kind,
                ready,
            } => {
                let channel = match *unit {
                    Some(u) => r.units[u].channels[*bus].as_deref_mut(),
                    None => r.pads[*bus].as_deref_mut().map(|pad| &mut pad.ch),
                };
                if let Some(channel) = channel {
                    **ready = channel.slots[*slot].rev_install(
                        *kind,
                        *slot == 3,
                        std::mem::take(&mut **ready),
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Storage {
    rate: usize,
    bits: [u8; 4],
}

impl Storage {
    fn of(c: &Channel) -> Self {
        Self {
            rate: c.slots[0].capacity_rate(),
            bits: std::array::from_fn(|i| c.slots[i].resident_cores(i == 3)),
        }
    }
}

/// Metadata only. No DSP history, sample pointers or callback-owned scratch.
#[derive(Default)]
struct Inventory {
    rate: usize,
    channels: [[Storage; CHANNELS]; 2],
    pads: [Storage; 4],
    master: bool,
    merge: bool,
    used: usize,
    bus_bytes: [usize; CHANNELS],
    reduced: Option<CapacityReduction>,
}

impl Inventory {
    fn of(r: &Rack) -> Self {
        Self {
            rate: r.rate_capacity,
            channels: r.units.each_ref().map(|u| {
                u.channels
                    .each_ref()
                    .map(|c| c.as_deref().map(Storage::of).unwrap_or_default())
            }),
            pads: r.pads.each_ref().map(|p| {
                p.as_ref()
                    .map(|pad| Storage::of(&pad.ch))
                    .unwrap_or_default()
            }),
            master: r.master_release_prepared(),
            merge: r.merge.is_some(),
            used: r.expanded_bytes,
            bus_bytes: r.bus_bytes,
            reduced: r.capacity_reduction(),
        }
    }

    fn reserve<T>(
        &mut self,
        bus: Option<usize>,
        desired: usize,
        bytes: impl Fn(usize) -> usize,
        make: impl Fn(usize) -> Option<T>,
    ) -> Option<(Box<T>, usize)> {
        let mut rate = budgeted_rate(self.used, desired, &bytes);
        let block = make(rate).or_else(|| {
            if rate == BASE_RATE {
                return None;
            }
            rate = BASE_RATE;
            make(rate)
        })?;
        let charge = bytes(rate);
        self.used += charge;
        if let Some(ch) = bus {
            self.bus_bytes[ch] += charge;
        }
        self.reduced = self
            .reduced
            .into_iter()
            .chain(CapacityReduction::new(desired, rate))
            .min_by_key(|pair| pair.order_key());
        log_reduced_capacity("live path", desired, rate);
        Some((Box::new(block), rate))
    }

    fn cores(
        &mut self,
        work: &mut Vec<Addition>,
        unit: Option<usize>,
        bus: usize,
        slot: usize,
        kind: Kind,
    ) -> Option<()> {
        let storage = |inv: &mut Self| match unit {
            Some(u) => inv.channels[u][bus],
            None => inv.pads[bus],
        };
        let current = storage(self);
        let single = slot == 3;
        let bits = Slot::required_cores(kind, single) & !current.bits[slot];
        if bits != 0 {
            let (ready, _) = self.reserve(
                Some(bus),
                current.rate,
                |r| extra_core_bytes(bits, single, r),
                |r| NewCores::try_make_at(bits, single, r),
            )?;
            work.push(Addition::Cores {
                unit,
                bus,
                slot,
                kind,
                ready,
            });
            match unit {
                Some(u) => self.channels[u][bus].bits[slot] |= bits,
                None => self.pads[bus].bits[slot] |= bits,
            }
        }
        Some(())
    }

    fn grow(
        &mut self,
        work: &mut Vec<Addition>,
        route: &Route,
        pads: [bool; 4],
        master: bool,
    ) -> Option<()> {
        for (u, p) in route.settings.iter().enumerate() {
            for (ch, assigned) in p.assign.into_iter().enumerate() {
                if !assigned {
                    continue;
                }
                if self.channels[u][ch].rate == 0 {
                    let (c, rate) = self.reserve(
                        Some(ch),
                        self.rate,
                        |r| extra_bytes(r, 70, 4),
                        Channel::try_new_at,
                    )?;
                    self.channels[u][ch].rate = rate;
                    work.push(Addition::Unit(u, ch, Some(c)));
                }
                if p.single {
                    self.cores(work, Some(u), ch, 3, p.one.kind)?;
                } else {
                    for (i, s) in p.slots.iter().enumerate() {
                        self.cores(work, Some(u), ch, i, s.kind)?;
                    }
                }
            }
        }
        for (ch, wanted) in pads.into_iter().enumerate() {
            if !wanted {
                continue;
            }
            if self.pads[ch].rate == 0 {
                let (p, rate) = self.reserve(
                    Some(ch),
                    self.rate,
                    |r| extra_bytes(r, 40, 1),
                    PadChan::try_new_at,
                )?;
                self.pads[ch].rate = rate;
                work.push(Addition::Pad(ch, Some(p)));
            }
            if let Some(beat) = route.pads[ch].beat {
                self.cores(work, None, ch, 0, beat.kind)?;
            }
        }
        if master && !self.master {
            let (m, _) = self.reserve(
                Some(MASTER),
                self.rate,
                |r| extra_bytes(r, 30, 0),
                Channel::try_without_slots,
            )?;
            self.master = true;
            work.push(Addition::Master(Some(m)));
        }
        if route.merge.is_some() && !self.merge {
            let (m, _) = self.reserve(
                None,
                self.rate,
                |r| extra_bytes(r, 2 * (3 * (10 + 24 + 8 + 8) + 30 + 8), 6),
                Engine::try_new_at,
            )?;
            self.merge = true;
            work.push(Addition::Merge(Some(m)));
        }
        Some(())
    }
}

struct Stage {
    inventory: Inventory,
    edges: VecDeque<Route>,
    replacement: Option<Box<Rack>>,
    additions: Vec<Addition>,
    samples: SampleUpdates,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            inventory: Inventory::default(),
            edges: VecDeque::with_capacity(EDGES),
            replacement: None,
            additions: Vec::new(),
            samples: SampleUpdates::default(),
        }
    }
}

impl Stage {
    fn prepare(&mut self, route: &Route, pads: [bool; 4], master: bool, output_rate: u32) -> bool {
        let rate = allocation_rate(output_rate);
        if self.inventory.rate != rate {
            // Never publish a half-prepared replacement. A rate switch also
            // invalidates any queued commands targeting the previous device.
            let merge = route.merge.is_some() || self.inventory.merge;
            if let Some(fresh) =
                prepare_recovery_at(route.settings, pads, route.pads, master, merge, output_rate)
            {
                self.inventory = Inventory::of(&fresh);
                self.replacement = Some(fresh);
                self.additions.clear();
                self.edges.clear();
                return true;
            }
            if self.inventory.rate == 0 {
                return false;
            }
            self.inventory.reduced = self
                .inventory
                .reduced
                .into_iter()
                .chain(CapacityReduction::new(rate, self.inventory.rate))
                .min_by_key(|pair| pair.order_key());
        }
        // A partial allocation can be retried. Keep delivering releases and
        // unassignments even when a newly requested buffer cannot be made.
        self.inventory
            .grow(&mut self.additions, route, pads, master)
            .is_some()
    }

    fn enqueue(&mut self, route: Route) {
        // An ON followed by OFF gets two distinct periods under normal load.
        // On overflow the authoritative current state replaces the backlog,
        // including every release and cancel counter. Never replay stale ONs.
        if self.edges.len() == EDGES || !route.performance {
            self.edges.clear();
        }
        self.edges.push_back(route);
    }

    fn install(&mut self, live: &mut Option<Box<Rack>>) {
        if self.replacement.is_some() {
            std::mem::swap(live, &mut self.replacement);
            if let (Some(new), Some(old)) = (
                live.as_mut().and_then(|r| r.merge.as_deref_mut()),
                self.replacement
                    .as_mut()
                    .and_then(|r| r.merge.as_deref_mut()),
            ) {
                new.inherit_media(old);
            }
        }
        if let Some(r) = live.as_mut() {
            for addition in &mut self.additions {
                addition.install(r);
            }
            r.expanded_bytes = self.inventory.used;
            r.bus_bytes = self.inventory.bus_bytes;
            r.reduced_capacity = self.inventory.reduced;
            if let Some(m) = r.merge.as_deref_mut() {
                self.samples.install(m);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Status {
    pub unit: UnitParams,
    pub beat: Option<f64>,
    pub pad: PadSet,
    pub has_pad: bool,
    pub merge: Option<Feedback>,
    pub active: bool,
}

pub(crate) struct Prepared {
    pub complete: bool,
    pub merge: bool,
    pub reduced: Option<CapacityReduction>,
}

pub(crate) struct Mailbox {
    stage: Mutex<Option<Stage>>,
    pending: AtomicBool,
    retired: AtomicBool,
    status: Mutex<Option<Status>>,
}

impl Mailbox {
    const fn new() -> Self {
        Self {
            stage: Mutex::new(None),
            pending: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            status: Mutex::new(None),
        }
    }

    fn reclaim(&self, stage: &mut Stage) {
        if self.retired.load(Acquire) {
            stage.replacement = None;
            stage.additions.clear();
            if stage.inventory.merge {
                stage.samples = SampleUpdates::default();
            }
            self.retired.store(false, Release);
        }
    }

    pub(crate) fn collect(&self) {
        if self.retired.load(Acquire) {
            if let Some(stage) = self.stage.lock().as_mut() {
                self.reclaim(stage);
            }
        }
    }

    pub(crate) fn submit(
        &self,
        route: Route,
        pads: [bool; 4],
        master: bool,
        rate: u32,
        samples: SampleUpdates,
    ) -> Prepared {
        let mut slot = self.stage.lock();
        let stage = slot.get_or_insert_with(Stage::default);
        self.reclaim(stage);
        let complete = stage.prepare(&route, pads, master, rate);
        stage.samples.collect(samples);
        if stage.inventory.rate != 0 {
            stage.enqueue(route);
            self.pending.store(true, Release);
        }
        Prepared {
            complete,
            merge: stage.inventory.merge,
            reduced: stage.inventory.reduced,
        }
    }

    pub(crate) fn idle(&self, performance: bool, cancel: [u32; 2]) {
        let mut slot = self.stage.lock();
        let Some(stage) = slot.as_mut() else { return };
        self.reclaim(stage);
        stage.enqueue(Route {
            settings: [UnitParams::new(); 2],
            enabled: false,
            performance,
            color: [(0, 0.5, 0.5); 2],
            release: None,
            master_bpm: 120.0,
            pads: [PadSet::NONE; 4],
            pad_bpm: [120.0; 4],
            pad_quantize: [false; 4],
            merge: None,
            cancel,
        });
        self.pending.store(true, Release);
    }

    pub(crate) fn knobs(&self, knobs: Knobs) {
        if self.pending.load(Acquire) {
            let mut slot = self.stage.lock();
            if let Some(last) = slot.as_mut().and_then(|s| s.edges.back_mut()) {
                for (i, unit) in last.settings.iter_mut().enumerate() {
                    knobs.update(unit, i);
                }
                return;
            }
        }
        CONTROLS.publish(knobs);
    }

    /// Audio only. One nonblocking attempt, then keep rendering wet. The
    /// producer owns anything retired until it next enters the stage.
    pub(crate) fn receive(&self, live: &mut Option<Box<Rack>>) {
        if !self.pending.load(Acquire) {
            return;
        }
        let Some(mut slot) = self.stage.try_lock() else {
            return;
        };
        let Some(stage) = slot.as_mut() else { return };
        if !self.retired.load(Acquire) {
            stage.install(live);
            self.retired.store(true, Release);
        }
        if let (Some(route), Some(r)) = (stage.edges.pop_front(), live.as_deref_mut()) {
            CONTROLS.discard();
            route.apply(r);
        }
        self.pending.store(!stage.edges.is_empty(), Release);
    }

    /// Called with the exclusive repair guard, never on a routine UI update.
    /// Drop queued work prepared against the previous inventory on the next
    /// producer pass, after the live rack guard has been released.
    pub(crate) fn repaired(&self, live: Option<&Rack>) {
        if let Some(stage) = self.stage.lock().as_mut() {
            stage.edges.clear();
            stage.inventory = live.map(Inventory::of).unwrap_or_default();
            self.retired.store(true, Release);
        }
        CONTROLS.discard();
        self.pending.store(false, Release);
        *self.status.lock() = None;
    }

    pub(crate) fn report(&self, rack: &Rack) {
        if !rack.tempo_follows {
            return;
        }
        if let Some(mut status) = self.status.try_lock() {
            *status = Some(Status {
                unit: rack.units[0].params,
                beat: rack.beat[0],
                pad: rack.pad_set[0],
                has_pad: rack.has_pad(0),
                merge: rack.merge.as_deref().map(Engine::feedback),
                active: rack.active(),
            });
        }
    }

    pub(crate) fn status(&self) -> Option<Status> {
        *self.status.lock()
    }
}
