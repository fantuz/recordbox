//! Producers (the UI, and the Beat FX switch owner for controller presses, #117) and the
//! audio consumer for the live rack (#171).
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
use std::time::{Duration, Instant};

pub(crate) static MAIL: Mailbox = Mailbox::new();
/// The longest the interface waits for the switch owner's turn before trying again with its
/// next frame (#117). The owner holds it for microseconds, or while it prepares a new effect.
const PRODUCER_WAIT: Duration = Duration::from_millis(2);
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
    /// The newest controller message the interface had handled for these settings: a
    /// controller LEVEL ride after it still plays on top of them (#117).
    pub absorbed: crate::audio::live_fx_controls::Handled,
}

impl Route {
    /// Dynamic controllers submit every UI frame. A ride within the same
    /// assignment must not build up latency or crowd real button edges out.
    fn same_edges(&self, next: &Self) -> bool {
        let mut settings = self.settings;
        let knobs = Knobs::read(&next.settings);
        for (i, unit) in settings.iter_mut().enumerate() {
            knobs.update(unit, i);
            unit.bpm = next.settings[i].bpm;
        }
        let merge = |cmd: Cmd| (cmd.on, cmd.deck, cmd.cancel, cmd.comps, cmd.playing);
        settings == next.settings
            && self.enabled == next.enabled
            && self.performance == next.performance
            && self.color.map(|c| c.0) == next.color.map(|c| c.0)
            && self.release == next.release
            && self.pad_quantize == next.pad_quantize
            && self.merge.map(|m| m.map(merge)) == next.merge.map(|m| m.map(merge))
            && self.cancel == next.cancel
            && self.pads.iter().zip(next.pads).all(|(a, b)| {
                a.beat == b.beat
                    && a.color == b.color
                    && a.release == b.release
                    && a.rx3 == b.rx3
                    && a.rx3_input.press == b.rx3_input.press
                    && a.rx3_input.track == b.rx3_input.track
                    && a.rx3_input.record == b.rx3_input.record
            })
    }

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
                m.apply_commands(cmd);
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
#[derive(Clone, Copy, Default)]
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
        let current = match unit {
            Some(u) => self.channels[u][bus],
            None => self.pads[bus],
        };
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

// Fixed storage for each entry. Boxing a Route would free it on audio.
#[allow(clippy::large_enum_variant)]
enum Change {
    Route(Route),
    Idle { performance: bool, cancel: [u32; 2] },
}

impl Change {
    fn apply(self, rack: &mut Rack) {
        match self {
            Self::Route(route) => route.apply(rack),
            Self::Idle {
                performance,
                cancel,
            } => {
                // Retain the old color kind and sound settings while tails drain.
                rack.performance = performance;
                rack.enabled = false;
                rack.pad_set = [PadSet::NONE; 4];
                rack.master_release = None;
                if let Some(m) = rack.merge.as_deref_mut() {
                    m.stop_audio(cancel);
                }
            }
        }
    }
}

struct Stage {
    inventory: Inventory,
    // Last inventory acknowledged by audio. A queued replacement is only
    // a proposal until audio consumes it, even if it is fully prepared.
    installed: Inventory,
    target_rate: Option<usize>,
    failed: Option<Instant>,
    edges: VecDeque<Change>,
    replacement: Option<Box<Rack>>,
    additions: Vec<Addition>,
    samples: SampleUpdates,
    installed_samples: bool,
    /// The interface's last route with what composing it needs, so the switch owner can
    /// submit a controller's Beat FX ON, effect or beat without a frame (#117).
    last: Option<Last>,
}

/// The interface's last route as it sent it (switch fields not yet composed), with its edits
/// the owner had not taken yet: the owner's composition puts those on top, so a controller
/// press composed before the owner reads them never drops an interface edit already sent.
#[derive(Clone)]
struct Last {
    route: Route,
    inputs: super::switches::FrameInputs,
    pads: [bool; 4],
    master: bool,
    rate: u32,
    session: u64,
    pending: Vec<super::switches::Pending>,
}

/// One interface frame's inputs and its switch edits the owner may not have taken yet.
#[derive(Clone, Copy)]
pub(crate) struct Overlay<'a> {
    pub session: u64,
    pub inputs: super::switches::FrameInputs,
    pub pending: &'a [super::switches::Pending],
    /// The interface's own view, used until the owner has published anything.
    pub local: [super::switches::FxCore; 2],
}

impl Overlay<'_> {
    /// The switches to compose with.
    fn owned(&self) -> [super::switches::FxCore; 2] {
        match super::switches::SWITCHES
            .snapshot()
            .filter(|p| p.session == self.session)
        {
            Some(published) => published.with(self.pending),
            None => self.local,
        }
    }
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            inventory: Inventory::default(),
            installed: Inventory::default(),
            target_rate: None,
            failed: None,
            edges: VecDeque::with_capacity(EDGES),
            replacement: None,
            additions: Vec::new(),
            samples: SampleUpdates::default(),
            installed_samples: false,
            last: None,
        }
    }
}

impl Stage {
    fn prepare(&mut self, route: &Route, pads: [bool; 4], master: bool, output_rate: u32) -> bool {
        let merge = route.merge.is_some() || self.inventory.merge;
        self.prepare_at(
            route,
            pads,
            master,
            allocation_rate(output_rate),
            Instant::now(),
            || prepare_recovery_at(route.settings, pads, route.pads, master, merge, output_rate),
        )
    }

    fn prepare_at(
        &mut self,
        route: &Route,
        pads: [bool; 4],
        master: bool,
        rate: usize,
        now: Instant,
        replacement: impl FnOnce() -> Option<Box<Rack>>,
    ) -> bool {
        // The producer must not retry a failed multi-megabyte reservation on
        // every frame. A different device can be prepared immediately.
        if self.target_rate != Some(rate) {
            // Prior-device presses expire even when we must temporarily
            // keep rendering through the original bounded buffers.
            self.edges.clear();
            if self.installed.rate != 0 && self.replacement.is_some() {
                // A -> B -> A before the next callback keeps A's wet history.
                // If C fails to prepare, also fall back to A, never unplayed B.
                self.replacement = None;
                self.additions.clear();
                self.inventory = self.installed;
            }
            self.target_rate = Some(rate);
            self.failed = None;
        }
        if self
            .failed
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(5))
        {
            return false;
        }
        self.failed = None;
        if self.inventory.rate != rate {
            // Never publish a half-prepared replacement. A rate switch also
            // invalidates any queued commands targeting the previous device.
            if let Some(fresh) = replacement() {
                self.inventory = Inventory::of(&fresh);
                self.replacement = Some(fresh);
                self.additions.clear();
                self.edges.clear();
                return true;
            }
            self.failed = Some(now);
            if self.inventory.rate == 0 {
                return false;
            }
        }
        // A partial allocation can be retried. Keep delivering releases and
        // unassignments even when a newly requested buffer cannot be made.
        if self
            .inventory
            .grow(&mut self.additions, route, pads, master)
            .is_none()
        {
            self.failed = Some(now);
        }
        self.failed.is_none()
    }

    fn enqueue(&mut self, change: Change) {
        if let (Some(Change::Route(last)), Change::Route(next)) = (self.edges.back_mut(), &change) {
            if last.same_edges(next) {
                *last = *next;
                return;
            }
        }
        let performance = match &change {
            Change::Route(route) => route.performance,
            Change::Idle { performance, .. } => *performance,
        };
        // An ON followed by OFF gets two distinct periods under normal load.
        // On overflow the authoritative current state replaces the backlog,
        // including every release and cancel counter. Never replay stale ONs.
        if self.edges.len() == EDGES || !performance {
            self.edges.clear();
        }
        self.edges.push_back(change);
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
            r.rejected_rate = self.failed.and(self.target_rate);
            if let Some(m) = r.merge.as_deref_mut() {
                self.samples.install(m);
                self.installed_samples = true;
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
    /// Serialises the two producers: the interface (which never waits for it: it tries and
    /// submits again with its next frame) and the Beat FX switch owner (#117).
    producer: Mutex<()>,
    /// A repair that found the stage away with a producer, applied when it comes back.
    repair: Mutex<Option<(Inventory, Option<usize>)>>,
    stage: Mutex<Option<Stage>>,
    pending: AtomicBool,
    retired: AtomicBool,
    status: Mutex<Option<Status>>,
    /// Stages published and idle changes queued, which tests count (#324).
    #[cfg(test)]
    counts: [std::sync::atomic::AtomicU64; 2],
}

impl Mailbox {
    const fn new() -> Self {
        Self {
            producer: Mutex::new(()),
            repair: Mutex::new(None),
            stage: Mutex::new(None),
            pending: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            status: Mutex::new(None),
            #[cfg(test)]
            counts: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
        }
    }

    /// Stages published by a producer, and idle changes queued, so far.
    #[cfg(test)]
    pub(crate) fn counts(&self) -> (u64, u64) {
        let [published, idle] = &self.counts;
        (published.load(Acquire), idle.load(Acquire))
    }

    fn reclaim(&self, stage: &mut Stage) {
        if self.retired.load(Acquire) {
            stage.installed = stage.inventory;
            stage.replacement = None;
            stage.additions.clear();
            if std::mem::take(&mut stage.installed_samples) {
                stage.samples = SampleUpdates::default();
            }
            self.retired.store(false, Release);
        }
    }

    /// Temporarily take the mailbox contents to the UI. No preparation or
    /// destruction occurs under a mutex. While it is away, receive() simply
    /// keeps the same rack and the last complete parameters.
    fn take(&self) -> Option<Stage> {
        let mut stage = self.stage.lock().take()?;
        self.reclaim(&mut stage);
        Some(stage)
    }

    fn reset(stage: &mut Stage, inventory: Inventory, target_rate: Option<usize>) {
        stage.edges.clear();
        stage.inventory = inventory;
        stage.target_rate = target_rate;
        stage.failed = None;
    }

    fn publish(&self, mut stage: Stage) {
        #[cfg(test)]
        self.counts[0].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let mut slot = self.stage.lock();
        if let Some((inventory, target_rate)) = self.repair.lock().take() {
            Self::reset(&mut stage, inventory, target_rate);
            self.retired.store(true, Release);
        }
        self.pending.store(!stage.edges.is_empty(), Release);
        *slot = Some(stage);
    }

    pub(crate) fn collect(&self) {
        let Some(_producer) = self.producer.try_lock_for(PRODUCER_WAIT) else {
            return;
        };
        if self.retired.load(Acquire) {
            if let Some(stage) = self.take() {
                self.publish(stage);
            }
        }
    }

    pub(crate) fn submit(
        &self,
        mut route: Route,
        overlay: Option<Overlay<'_>>,
        pads: [bool; 4],
        master: bool,
        rate: u32,
        samples: SampleUpdates,
    ) -> Result<Prepared, SampleUpdates> {
        // The switch owner is submitting a controller press: send again with the next frame
        // (the MERGE FX samples come back for that).
        let Some(_producer) = self.producer.try_lock_for(PRODUCER_WAIT) else {
            return Err(samples);
        };
        let mut stage = self.take().unwrap_or_default();
        if let Some(overlay) = overlay {
            let owned = overlay.owned();
            stage.last = Some(Last {
                route,
                inputs: overlay.inputs,
                pads,
                master,
                rate,
                session: overlay.session,
                pending: overlay.pending.to_vec(),
            });
            (route.settings, route.enabled) = super::switches::compose(&overlay.inputs, &owned);
        }
        Ok(self.submit_staged(stage, route, pads, master, rate, samples))
    }

    fn submit_staged(
        &self,
        mut stage: Stage,
        route: Route,
        pads: [bool; 4],
        master: bool,
        rate: u32,
        samples: SampleUpdates,
    ) -> Prepared {
        let complete = stage.prepare(&route, pads, master, rate);
        stage.samples.collect(samples);
        if stage.inventory.rate != 0 {
            stage.enqueue(Change::Route(route));
        }
        let prepared = Prepared {
            complete,
            merge: stage.inventory.merge,
            reduced: stage
                .inventory
                .reduced
                .into_iter()
                .chain(CapacityReduction::new(
                    allocation_rate(rate),
                    stage.inventory.rate.max(BASE_RATE),
                ))
                .min_by_key(|pair| pair.order_key()),
        };
        self.publish(stage);
        prepared
    }

    /// Nothing in use. With `last` (the route the frame would have sent), the switch owner can
    /// still bring a unit in without a frame; and if the owner has already switched one on,
    /// that route is sent instead of going idle. False: try again with the next frame.
    pub(crate) fn idle(
        &self,
        performance: bool,
        cancel: [u32; 2],
        last: Option<(Route, Overlay<'_>, [bool; 4], bool, u32)>,
    ) -> bool {
        let Some(_producer) = self.producer.try_lock_for(PRODUCER_WAIT) else {
            return false;
        };
        let existing = self.take();
        if existing.is_none() && last.is_none() {
            return true;
        }
        // (The first frames may be idle: keep the route for the owner all the same.)
        let had_stage = existing.is_some();
        let mut stage = existing.unwrap_or_default();
        if let Some((mut route, overlay, pads, master, rate)) = last {
            let owned = overlay.owned();
            stage.last = Some(Last {
                route,
                inputs: overlay.inputs,
                pads,
                master,
                rate,
                session: overlay.session,
                pending: overlay.pending.to_vec(),
            });
            (route.settings, route.enabled) = super::switches::compose(&overlay.inputs, &owned);
            if route.enabled || route.merge.is_some() || pads.contains(&true) {
                self.submit_staged(stage, route, pads, master, rate, SampleUpdates::default());
                return true;
            }
        }
        if had_stage {
            #[cfg(test)]
            self.counts[1].fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            stage.enqueue(Change::Idle {
                performance,
                cancel,
            });
        }
        self.publish(stage);
        true
    }

    /// The switch owner (#117), after a controller press: compose the interface's last route
    /// with the switches (and the interface edits it carried that the owner has not taken yet)
    /// and submit it. Runs on the owner's thread, which may wait here for the interface's brief
    /// turn and prepares (allocates) what a new effect needs.
    pub(crate) fn recompose(&self) {
        let _producer = self.producer.lock();
        let Some(published) = super::switches::SWITCHES.snapshot() else {
            return;
        };
        let Some(mut stage) = self.take() else { return };
        let Some(last) = stage
            .last
            .clone()
            .filter(|l| l.session == published.session)
        else {
            self.publish(stage);
            return;
        };
        let mut route = last.route;
        (route.settings, route.enabled) =
            super::switches::compose(&last.inputs, &published.with(&last.pending));
        if route.enabled || route.merge.is_some() || last.pads.contains(&true) {
            self.submit_staged(
                stage,
                route,
                last.pads,
                last.master,
                last.rate,
                SampleUpdates::default(),
            );
        } else {
            stage.enqueue(Change::Idle {
                performance: route.performance,
                cancel: route.cancel,
            });
            self.publish(stage);
        }
    }

    /// `absorbed`: the newest controller message the interface had handled (#117). With an
    /// overlay the knobs are read from the composed settings, so a switch the owner holds (a
    /// beat value, a single-mode knob) is never put back by a frame that has not seen it.
    /// False: try again with the next frame.
    pub(crate) fn knobs(
        &self,
        knobs: Knobs,
        overlay: Option<Overlay<'_>>,
        absorbed: crate::audio::live_fx_controls::Handled,
    ) -> bool {
        let Some(_producer) = self.producer.try_lock_for(PRODUCER_WAIT) else {
            return false;
        };
        let knobs = match overlay {
            Some(overlay) => {
                let owned = overlay.owned();
                // Copy before taking the stage lock, and free the replaced copy after it: the
                // callback's receive only tries that lock, and skips its period's receive while
                // it is held (#324).
                let mut pending = overlay.pending.to_vec();
                if let Some(last) = self.stage.lock().as_mut().and_then(|s| s.last.as_mut()) {
                    last.inputs = overlay.inputs;
                    last.route.absorbed = absorbed;
                    std::mem::swap(&mut last.pending, &mut pending);
                }
                drop(pending);
                Knobs::read(&super::switches::compose(&overlay.inputs, &owned).0)
            }
            None => knobs,
        };
        self.knobs_locked(knobs, absorbed);
        true
    }

    fn knobs_locked(&self, knobs: Knobs, absorbed: crate::audio::live_fx_controls::Handled) {
        if self.pending.load(Acquire) {
            let mut slot = self.stage.lock();
            if let Some(Change::Route(last)) = slot.as_mut().and_then(|s| s.edges.back_mut()) {
                for (i, unit) in last.settings.iter_mut().enumerate() {
                    knobs.update(unit, i);
                }
                last.absorbed = absorbed;
                return;
            }
        }
        CONTROLS.publish(knobs, absorbed);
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
        if let (Some(change), Some(r)) = (stage.edges.pop_front(), live.as_deref_mut()) {
            CONTROLS.discard();
            if let Change::Route(route) = &change {
                CONTROLS.route_applied(route.absorbed);
            }
            change.apply(r);
        }
        self.pending.store(!stage.edges.is_empty(), Release);
    }

    /// Called with the exclusive repair guard, never on a routine UI update.
    /// Drop queued work prepared against the previous inventory on the next
    /// producer pass, after the live rack guard has been released.
    pub(crate) fn repaired(&self, live: Option<&Rack>) {
        let inventory = live.map(Inventory::of).unwrap_or_default();
        let target_rate = live.map(|r| r.rate_capacity);
        let mut slot = self.stage.lock();
        match slot.as_mut() {
            Some(stage) => {
                Self::reset(stage, inventory, target_rate);
                self.retired.store(true, Release);
            }
            // The switch owner has the stage while it prepares (#117). Never wait for it
            // here, with the rack held: it applies this when it hands the stage back.
            None => *self.repair.lock() = Some((inventory, target_rate)),
        }
        drop(slot);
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

    /// Hold the producer lock as the switch owner does while it prepares a press.
    #[cfg(test)]
    pub(crate) fn hold_producer(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.producer.lock()
    }

    /// Report MERGE FX feedback as the audio thread would after a period.
    #[cfg(test)]
    pub(crate) fn report_merge(&self, feedback: Feedback) {
        self.status
            .lock()
            .as_mut()
            .expect("a period has published the rack's status")
            .merge = Some(feedback);
    }

    #[cfg(test)]
    pub(crate) fn stall_producer(&self, pause: impl FnOnce()) {
        let _stage = self.stage.lock();
        let _status = self.status.lock();
        pause();
    }

    pub(crate) fn status(&self) -> Option<Status> {
        *self.status.lock()
    }
}

#[cfg(test)]
mod tests;
