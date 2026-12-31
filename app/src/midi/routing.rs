//! Serialize worker actions with mode changes and keep the release of a momentary
//! control tied to the controller and deck that received its press.
use super::*;

/// Absolute-position controllers use a hardware clock for rotation speed. Its origin
/// can differ from the MIDI service's clock by hours. Measure inactivity on the host,
/// then present the elapsed time in the wheel's own timestamp domain.
pub(super) struct Platter {
    pub(super) jog: Jog,
    last_rotation: Option<(f64, Instant)>,
}

impl Platter {
    pub(super) fn new(cpr: f64) -> Self {
        Self {
            jog: Jog::new(cpr),
            last_rotation: None,
        }
    }

    pub(super) fn rotate(
        &mut self,
        delta: i32,
        timestamp_ms: f64,
        scratch: bool,
        at: Instant,
    ) -> JogOut {
        self.rotate_with_nudge(delta, timestamp_ms, scratch, at, false)
    }

    pub(super) fn rotate_with_nudge(
        &mut self,
        delta: i32,
        timestamp_ms: f64,
        scratch: bool,
        at: Instant,
        responsive: bool,
    ) -> JogOut {
        if responsive && delta == 0 {
            return JogOut::Nothing;
        }
        self.last_rotation = Some((timestamp_ms, at));
        self.jog
            .rotate_with_nudge(delta, timestamp_ms, scratch, responsive)
    }

    pub(super) fn report_speed(
        &mut self,
        speed: f64,
        time: f64,
        top: bool,
        now: Instant,
    ) -> (JogOut, f64) {
        // A device may emit both wires at once. While touched the top owns
        // the motion; otherwise use the rim. Never add their velocities.
        if top != self.jog.touched() {
            return (JogOut::Nothing, 0.0);
        }
        let motion = self.jog.report_speed(speed, time);
        if motion.0 != JogOut::Nothing {
            self.last_rotation = Some((time, now));
        }
        motion
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        let (timestamp, at) = self.last_rotation?;
        let remaining_ms = (self.jog.idle_deadline_ms()? - timestamp).max(0.0);
        Some(at + Duration::from_micros((remaining_ms * 1000.0).ceil() as u64))
    }

    fn idle(&mut self, now: Instant) -> JogOut {
        let Some(deadline) = self.deadline() else {
            return JogOut::Nothing;
        };
        if now < deadline {
            return JogOut::Nothing;
        }
        let (timestamp, at) = self.last_rotation.unwrap();
        // Round forward if a hardware tick falls between representable host instants.
        let in_clock = (timestamp + now.saturating_duration_since(at).as_secs_f64() * 1000.0)
            .max(self.jog.idle_deadline_ms().unwrap());
        let out = self.jog.idle(in_clock);
        if self.jog.idle_deadline_ms().is_none() {
            self.last_rotation = None;
        }
        out
    }

    fn reset(&mut self) {
        *self = Self::new(self.jog.cpr);
    }

    pub(super) fn clear_motion(&mut self) {
        let (rpm, vinyl, bend_ratio, spin_over) = (
            self.jog.rpm,
            self.jog.vinyl,
            self.jog.bend_ratio,
            self.jog.spin_over,
        );
        *self = Self::new(self.jog.cpr);
        self.jog.rpm = rpm;
        self.jog.vinyl = vinyl;
        self.jog.bend_ratio = bend_ratio;
        self.jog.spin_over = spin_over;
    }
}

#[cfg(test)]
#[test]
fn cdj_speed_reports_select_one_surface_and_expire_motion() {
    let t0 = Instant::now();
    let mut platter = Platter::new(2048.0);
    assert_eq!(
        platter.report_speed(4.0, 0.0, true, t0),
        (JogOut::Nothing, 0.0)
    );
    assert_eq!(
        platter.report_speed(0.5, 0.0, false, t0),
        (JogOut::Bend(0.015), 4.0)
    );
    assert_eq!(
        platter.idle(t0 + Duration::from_millis(60)),
        JogOut::Bend(0.0)
    );
    assert_eq!(platter.jog.touch(true, true), JogOut::Scratch(0.0));
    assert_eq!(
        platter.report_speed(4.0, 100.0, false, t0),
        (JogOut::Nothing, 0.0)
    );
    assert_eq!(
        platter.report_speed(0.5, 100.0, true, t0),
        (JogOut::Scratch(0.5), 4.0)
    );
    assert_eq!(
        platter.report_speed(-0.5, 100.0, true, t0),
        (JogOut::Scratch(-0.5), 0.0)
    );
    assert_eq!(
        platter.report_speed(-0.5, 112.0, true, t0),
        (JogOut::Scratch(-0.5), -6.0)
    );
    assert_eq!(
        platter.report_speed(0.0, 124.0, true, t0),
        (JogOut::Scratch(0.0), 0.0)
    );
    assert!(platter.deadline().is_none());
    assert_eq!(platter.jog.touch(false, true), JogOut::Release);
}

pub(super) fn browsing(act: Act) -> bool {
    if let Act::Controller(action) = act {
        return action.browsing() || action.reports();
    }
    matches!(
        act,
        Act::Browse
            | Act::Flx(flx_controls::Action::ForwardAndLoad)
            | Act::BrowseStep(_)
            | Act::Forward
            | Act::Back
            | Act::TagList
            | Act::Related
            | Act::Area
            | Act::Sort(_)
    )
}

pub(super) fn momentary(act: Act) -> bool {
    if let Act::Rx3(action) = act {
        return action.momentary();
    }
    matches!(
        act,
        Act::Cue
            | Act::Flx(flx_controls::Action::ScratchPad(_))
            | Act::HotCue(_)
            | Act::BeatJumpPad(_)
            | Act::BeatJumpFixed(_)
            | Act::Keyboard(keyboard::Action::Pad(_))
            | Act::Search(_)
            | Act::PitchBend(_)
            | Act::SamplerPad(..)
            | Act::SequenceSamplerPad(_)
            | Act::FxReleaseOn(_)
            | Act::NumarkFx(numark_fx::Action::Paddle)
            | Act::DrumRelease
            | Act::DrumBeat(_)
            | Act::DrumCaptureLength
            | Act::FxTapLong(_)
            | Act::FxAssignHold(..)
            | Act::Shift
            | Act::JogTouch
            | Act::GridJog(_)
            | Act::Stub(
                Stub::PadFx(..) | Stub::SlicerPad(..) | Stub::SlipReverse | Stub::Direction(_)
            )
    )
}

struct Held {
    dev: Arc<Device>,
    event: Event,
}

#[derive(Default)]
pub(super) struct Routing {
    pub(super) performance: bool,
    pub(super) external_mixer: bool,
    held: Vec<Held>,
    // A note-off (including disconnect) belongs to the bank its note-on started.
    sequence_banks: [Option<usize>; crate::sampler::PADS],
    jog_owner: [Option<Arc<Device>>; 4],
    // Received entry on the physical connection that last moved each deck's tempo.
    pub(super) tempo_sources: [Option<(std::sync::Weak<Device>, usize)>; 4],
    /// Earliest queued non-Fast fader packet still owned by this source and software target.
    pub(super) tempo_since: [u64; 4],
    pub(super) deferred_transport: [u64; 4],
    /// The newest queued interface press per deck that changes what worker presses read.
    pub(super) input_hold: [u64; 4],
    /// The newest queued FX unit press per Beat FX unit that the switch owner has not had
    /// (#324): FX MODE, an effect or beat target chosen directly, or a refused FX press.
    pub(super) fx_hold: [u64; 2],
}

impl Routing {
    pub(super) fn sequence_sample_edge(
        &mut self,
        engine: Option<&mut crate::sampler::Engine>,
        pad: usize,
        bank: Option<usize>,
        val: Val,
    ) -> bool {
        let (Some(held), Val::On(on, _)) = (self.sequence_banks.get_mut(pad), val) else {
            return false;
        };
        if on {
            let (Some(engine), Some(bank)) = (engine, bank) else {
                return false;
            };
            if engine.clip(pad, bank).is_none() {
                return false;
            }
            *held = Some(bank);
            // A sequencer note is always playback, never a sampler MUTE/ERASE editor gesture.
            // Use the sampler's native timing and gate/one-shot behavior.
            engine.launch(pad, bank, 1.0);
            true
        } else if let (Some(engine), Some(original)) = (engine, held.take()) {
            engine.stop(pad, original, false);
            true
        } else {
            false
        }
    }

    pub(super) fn jog_held(&self, deck: u8) -> bool {
        self.held.iter().any(|h| {
            h.event.deck == deck
                && registry()
                    .get(h.event.tag)
                    .is_some_and(|f| f.act == Act::JogTouch)
        })
    }

    pub(super) fn opus_shift(&self, dev: &Arc<Device>, deck: u8) -> bool {
        self.held.iter().any(|h| {
            Arc::ptr_eq(&h.dev, dev)
                && (h.event.deck == deck || deck == 0)
                && registry()
                    .get(h.event.tag)
                    .is_some_and(|f| f.name == "OpusShift")
        })
    }

    pub(super) fn search_held(&self, deck: u8) -> bool {
        self.held.iter().any(|held| {
            Some(held.event.deck) == deck.checked_add(1)
                && registry()
                    .get(held.event.tag)
                    .is_some_and(|f| matches!(f.act, Act::Search(_)))
        })
    }

    // The RX3's release layer and FX selector remember the physical connection
    // which last engaged them. Forward each port's own edges to those handlers.
    fn independent(tag: u32) -> bool {
        registry().get(tag).is_some_and(|f| {
            matches!(
                f.act,
                Act::JogTouch
                    | Act::BeatJumpPad(_)
                    | Act::BeatJumpFixed(_)
                    | Act::Rx3(
                        rx3_controls::Action::Release(..) | rx3_controls::Action::FxTarget(_)
                    )
            )
        })
    }

    // Multiple controllers may hold the same function. Only the last release stops
    // it. Different hot cues still retrigger, but share a deck's single cue gate.
    pub(super) fn hold(&mut self, dev: &Arc<Device>, event: &mut Event) -> bool {
        let Val::On(down, _) = event.val else {
            return true;
        };
        // A platter can report its release on the opposite Shift address. Both
        // notes map to JogTouch on the same deck and physical MIDI connection.
        let touch = registry()
            .get(event.tag)
            .is_some_and(|f| f.act == Act::JogTouch);
        let previous = self.held.iter().position(|h| {
            Arc::ptr_eq(&h.dev, dev)
                && (h.event.entry == event.entry
                    || (touch && h.event.tag == event.tag && h.event.deck == event.deck))
        });
        if down {
            if previous.is_some() {
                return false;
            }
            let independent = Self::independent(event.tag);
            let shared = self.held.iter().find(|h| {
                !independent && h.event.deck == event.deck && same_release(h.event.tag, event.tag)
            });
            // Equal slot numbers on two keyboards can play different pitches.
            // Let each port retrigger while keeping the common last-release gate.
            let duplicate = shared.is_some_and(|h| {
                let different_layouts = h
                    .dev
                    .pitch_straight
                    .zip(dev.pitch_straight)
                    .is_some_and(|(a, b)| a != b);
                let pitch_pad = different_layouts
                    && registry()
                        .get(event.tag)
                        .is_some_and(|f| matches!(f.act, Act::Keyboard(keyboard::Action::Pad(_))));
                h.event.tag == event.tag && !pitch_pad
            });
            if let Some(first) = shared {
                // Mixing queued and fast releases can otherwise stop a preview before the
                // UI has handled its press. Use one ordering for all owners of the gate.
                event.fast = first.event.fast;
            }
            self.held.push(Held {
                dev: dev.clone(),
                event: *event,
            });
            return !duplicate;
        }
        let Some(i) = previous else { return false };
        let old = self.held.swap_remove(i).event;
        *event = Event {
            val: event.val,
            ..old
        };
        Self::independent(old.tag)
            || !self
                .held
                .iter()
                .any(|h| h.event.deck == old.deck && same_release(h.event.tag, old.tag))
    }
}

fn same_release(a: u32, b: u32) -> bool {
    if a == b {
        return true;
    }
    let action = |t| registry().get(t).map(|f| f.act);
    matches!(
        (action(a), action(b)),
        (
            Some(Act::HotCue(_) | Act::Rx3(rx3_controls::Action::Gate(_))),
            Some(Act::HotCue(_) | Act::Rx3(rx3_controls::Action::Gate(_)))
        ) | (Some(Act::PitchBend(_)), Some(Act::PitchBend(_)))
            | (Some(Act::Shift), Some(Act::Shift))
    )
}

#[derive(Clone, Copy)]
pub(super) enum JogInput {
    Touch,
    /// Signed track milliseconds from the controller's counts and platter calibration.
    Rotation(f64),
    Idle,
    Cancel,
}

impl Hub {
    pub(super) fn idle_jogs(&self, dev: &Arc<Device>, now: Instant) {
        let mut route = self.routing.lock();
        for n in 0..4 {
            let out = dev.jog.lock()[n].idle(now);
            self.routed_jog(&mut route, dev, n, out, JogInput::Idle);
        }
    }

    pub(super) fn routed_jog(
        &self,
        route: &mut Routing,
        dev: &Arc<Device>,
        n: usize,
        out: JogOut,
        input: JogInput,
    ) {
        if !self.playback_enabled || out == JogOut::Nothing {
            return;
        }
        let owner = &mut route.jog_owner[n];
        let mine = owner.as_ref().is_some_and(|d| Arc::ptr_eq(d, dev));
        let ending = matches!(out, JogOut::Release | JogOut::Spin(_) | JogOut::Bend(0.0));
        if (matches!(input, JogInput::Idle) || ending) && !mine {
            return;
        }
        if ending {
            *owner = None;
        } else if !mine {
            // A new platter takes control from the old one, including its bend/scratch.
            if owner.is_some() {
                self.reset_jog(n);
            }
            *owner = Some(dev.clone());
        }
        self.jog_out(n, out, input);
    }

    /// GRID ADJUST or GRID SLIDE takes deck `n`'s jog (#321): a scratch or bend in progress
    /// ends and that platter forgets its motion, as when another platter takes over.
    pub(super) fn hand_jog_to_grid(&self, route: &mut Routing, n: usize) {
        if let Some(owner) = route.jog_owner[n].take() {
            self.reset_jog(n);
            owner.jog.lock()[n].clear_motion();
        }
    }

    fn reset_jog(&self, n: usize) {
        self.jog_out(n, JogOut::Release, JogInput::Cancel);
        self.jog_out(n, JogOut::Bend(0.0), JogInput::Cancel);
    }

    // A final release uses the same fast/UI delivery as a physical release.
    fn release_matching(&self, route: &mut Routing, matches: impl Fn(&Held) -> bool) {
        while let Some(h) = route.held.iter().find(|h| matches(h)) {
            let dev = h.dev.clone();
            let mut release = Event {
                val: Val::On(false, 0),
                ..h.event
            };
            if route.hold(&dev, &mut release) {
                self.deliver(route, &dev, release);
            }
        }
    }

    /// The RX3 can release a performance pad on its new SHIFT or mode wire. Its
    /// published banks repeat eight physical slots; other inputs on this deck stay held.
    pub(super) fn release_rx3_pads(
        &self,
        route: &mut Routing,
        dev: &Arc<Device>,
        deck: u8,
        alias: Option<(u8, usize)>,
    ) {
        self.release_matching(route, |held| {
            if !Arc::ptr_eq(&held.dev, dev) || held.event.deck != deck {
                return false;
            }
            let Some((code, _, _)) = dev.map.lock().release_binding(&held.event) else {
                return false;
            };
            let [status, key] = code.to_be_bytes();
            (0x95..=0x98).contains(&status)
                && alias
                    .is_none_or(|(slot, current)| slot == key % 8 && held.event.entry != current)
        });
    }

    /// An input edit or import can remove a held button or reuse its entry for
    /// another wire address. Release its original action before input resumes.
    pub(crate) fn try_edit_mapping(
        &self,
        dev: &Arc<Device>,
        edit: impl FnOnce(&mut MidiMap) -> Result<(), crate::midi_map::Reject>,
    ) -> Result<(), crate::midi_map::Reject> {
        // Keep MIDI input outside the interval between changing the table and
        // tagging its entries, including when an import keeps the same binding.
        let mut route = self.routing.lock();
        if dev.uses_direct_hid() || dev.profile_trial_active() {
            return Err(crate::midi_map::Reject::Revert);
        }
        let mut map = dev.map.lock();
        // Compare the bindings only while editing a map. Ordinary controller
        // presses and releases have no additional lookup or lock on the fast path.
        let mut held: Vec<_> = route
            .held
            .iter()
            .filter(|h| Arc::ptr_eq(&h.dev, dev))
            .map(|h| (h.event, map.release_binding(&h.event)))
            .collect();
        let latches = (map.rx3 && !dev.learning.load(Relaxed))
            .then(|| rx3_controls::latch_bindings(&map).collect::<Vec<_>>());
        let old_layout = dev.flx_layout.as_ref().map(|layout| *layout.lock());
        edit(&mut map)?;
        let offs = flx_controls::remap_offs(dev, &map, old_layout);
        dev.reindex_map(&mut map, &offs);
        if latches.is_some_and(|old| old.into_iter().ne(rx3_controls::latch_bindings(&map))) {
            dev.input_epoch.fetch_add(1, Relaxed);
        }
        held.retain(|(event, previous)| {
            previous.is_none() || *previous != map.release_binding(event)
        });
        drop(map);
        self.release_matching(&mut route, |h| {
            Arc::ptr_eq(&h.dev, dev) && held.iter().any(|(event, _)| event.entry == h.event.entry)
        });
        Ok(())
    }

    pub(crate) fn edit_mapping(&self, dev: &Arc<Device>, edit: impl FnOnce(&mut MidiMap)) {
        let _ = self.try_edit_mapping(dev, |map| {
            edit(map);
            Ok(())
        });
    }

    /// A manual, reversible switch for this connection. The usual factory and
    /// user loaders also remain authoritative when the device next connects.
    pub(crate) fn set_profile_trial(&self, dev: &Arc<Device>, on: bool) {
        // Every profile in this positive primary-port list documents ordinary
        // USB MIDI operation. Some of these units also have a separate native mode.
        let Some(profile) = crate::midi_csv::trial_profile(&dev.name) else {
            return;
        };
        self.set_session_profile(dev, on.then_some(profile));
    }

    /// Applies a built-in profile or a template to this connection only, or with `None` returns
    /// to the mapping it had before. MIDI Learn stays off while one is applied.
    pub(crate) fn set_session_profile(
        &self,
        dev: &Arc<Device>,
        profile: Option<crate::midi_csv::TrialProfile>,
    ) {
        if dev.uses_direct_hid() {
            return;
        }
        // Opening a separate profile file and parsing its rows must happen before
        // taking routing or device-map locks. Leave the current mapping untouched
        // when the optional profile is missing or invalid.
        let pilot = if let Some(profile) = profile {
            if !profile.has_data() {
                return;
            }
            let Ok(map) = MidiMap::load(&dev.name, Some(profile.csv()), None) else {
                return;
            };
            Some(map)
        } else {
            None
        };
        let on = pilot.is_some();
        let mut route = self.routing.lock();
        let mut original = dev.profile_original.lock();
        if !dev.alive.load(Relaxed) || original.is_some() == on {
            return;
        }
        dev.input_epoch.fetch_add(1, Relaxed);
        dev.learning.store(false, Relaxed);
        self.release_holds(&mut route, Some(dev));
        *dev.load_at.lock() = Default::default();
        let mut map = dev.map.lock();
        // A pending update on either map can outlive this switch. The RX3 current-cue
        // marker, in particular, requires both CC bytes of its explicit hide value.
        let offs = if dev.has_output() {
            dev.feedback.reset_rows(&map)
        } else {
            Vec::new()
        };
        if let Some(previous) = original.take() {
            *map = previous;
        } else {
            let Some(pilot) = pilot else { return };
            *original = Some(std::mem::replace(&mut *map, pilot));
        }
        dev.reindex_map(&mut map, &offs);
    }

    /// The device changes the layer on one side, or leaves PC control on a deck.
    /// MIDI from another port (including the same model) keeps its own holds.
    pub(super) fn release_controller_deck(&self, route: &mut Routing, dev: &Arc<Device>, deck: u8) {
        let Some(n) = deck.checked_sub(1).map(usize::from).filter(|&n| n < 4) else {
            return;
        };
        self.release_matching(route, |h| Arc::ptr_eq(&h.dev, dev) && h.event.deck == deck);
        if route.jog_owner[n]
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(owner, dev))
        {
            route.jog_owner[n] = None;
            self.reset_jog(n);
        }
        dev.jog.lock()[n].reset();
        dev.scan.lock()[n] = Default::default();
        if route.tempo_sources[n]
            .as_ref()
            .is_some_and(|(port, _)| port.ptr_eq(&Arc::downgrade(dev)))
        {
            route.tempo_sources[n] = None;
            route.tempo_since[n] = self.seq.load(Relaxed);
            self.takeover.lock()[n] = TempoTakeover::default();
        }
    }

    pub(super) fn release_hidden_decks(&self, count: u8) {
        let mut route = self.routing.lock();
        // Per-deck holds are recorded as 1..=4. Shared FX units retain deck 0.
        self.release_matching(&mut route, |h| h.event.deck > count);
        for n in usize::from(count)..4 {
            if route.jog_owner[n].take().is_some() {
                self.reset_jog(n);
            }
            for dev in self.devices.lock().iter() {
                dev.jog.lock()[n].reset();
                dev.scan.lock()[n] = Default::default();
            }
        }
    }

    fn release_holds(&self, route: &mut Routing, device: Option<&Arc<Device>>) {
        let matches = |d: &Arc<Device>| device.is_none_or(|who| Arc::ptr_eq(who, d));
        self.release_matching(route, |h| matches(&h.dev));
        for (n, source) in route.tempo_sources.iter_mut().enumerate() {
            if source
                .as_ref()
                .is_some_and(|(port, _)| port.upgrade().is_none_or(|d| matches(&d)))
            {
                *source = None;
                route.tempo_since[n] = self.seq.load(Relaxed);
                self.takeover.lock()[n] = TempoTakeover::default();
            }
        }
        for (n, owner) in route.jog_owner.iter_mut().enumerate() {
            if owner.as_ref().is_some_and(&matches) {
                *owner = None;
                self.reset_jog(n);
            }
        }
        if let Some(dev) = device {
            dev.map.lock().reset_transient_input();
            *dev.scan.lock() = Default::default();
            for jog in dev.jog.lock().iter_mut() {
                jog.reset();
            }
        }
    }

    pub(crate) fn drop_keyboard_holds(&self, deck: u8) -> u64 {
        let mut route = self.routing.lock();
        route.held.retain(|hold| {
            hold.event.deck != deck + 1
                || !registry()
                    .get(hold.event.tag)
                    .is_some_and(|f| matches!(f.act, Act::Keyboard(keyboard::Action::Pad(_))))
        });
        self.seq.load(Relaxed)
    }

    pub(super) fn release_device(&self, dev: &Arc<Device>) {
        self.release_holds(&mut self.routing.lock(), Some(dev));
    }

    pub(crate) fn set_learning(&self, device: &Arc<Device>, on: bool) {
        let mut route = self.routing.lock();
        if on && (device.uses_direct_hid() || device.profile_trial_active()) {
            return;
        }
        if device.learning.swap(on, Relaxed) != on {
            device.input_epoch.fetch_add(1, Relaxed);
            if on {
                device.clear_button_feedback();
                self.release_holds(&mut route, Some(device));
            }
        }
    }
}

/// Apply held releases in the old layout, before its decks are parked or hidden.
/// The port worker cannot sneak a fast transport action across the boundary.
pub(crate) fn change_mode(app: &mut App, mode: u8) {
    let performance = mode == 1;
    let Some(hub) = app.midi.hub.clone() else {
        app.prefs.app_mode = mode;
        return;
    };
    {
        let mut route = hub.routing.lock();
        if route.performance && !performance {
            hub.mode_epoch.fetch_add(1, Relaxed);
            route.performance = false;
            hub.release_holds(&mut route, None);
            for dev in hub.devices.lock().iter() {
                dev.clear_button_feedback();
                dev.map.lock().reset_transient_input();
                *dev.scan.lock() = Default::default();
                for jog in dev.jog.lock().iter_mut() {
                    jog.reset();
                }
            }
        }
    }
    if app.performance() != performance {
        apply_pending(app, &hub);
        if !performance {
            // The bounded UI drain may not reach all synthetic note-offs during
            // this frame; releases in Export mode are intentionally ignored.
            app.midi.numark_fx.disarm();
            for n in 0..4 {
                app.with_deck(n, |a| {
                    a.forget_keyboard_midi_route();
                    a.end_keyboard_midi_preview();
                });
            }
            // The confirmed mode change stops transport. A queued press may have
            // been issued after the header's initial stop and before the gate closed.
            for deck in &app.player.decks {
                deck.lock().playing = false;
            }
        }
        app.midi.pending_double = None;
        hub.overlay.lock().clear();
        hub.headphones.lock().cancel();
    }
    app.prefs.app_mode = mode;
    let mut route = hub.routing.lock();
    *hub.snap.lock() = snapshot(app);
    if route.performance != performance {
        hub.mode_epoch.fetch_add(1, Relaxed);
        // MIDI reports are still decoded outside Performance (for example to
        // use Browse). Do not pair a fine fader move with a coarse report
        // received while the Performance binding was inactive.
        for dev in hub.devices.lock().iter() {
            dev.map.lock().reset_transient_input();
        }
    }
    route.performance = performance;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hub() -> (Arc<Hub>, crossbeam_channel::Receiver<UiEvent>) {
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, rx) = Hub::new(decks, PathBuf::new(), true);
        hub.decks[0].lock().audio = Some(Arc::new(crate::audio::Decoded {
            sr: 44100,
            samples: vec![0.0; 200],
            raw_frames: 100,
            damaged: 0,
            truncated: false,
        }));
        (hub, rx)
    }

    fn controller(name: &str) -> Arc<Device> {
        let text = format!("@file,1,{name}\r\nPlayPause,,Button,,900B,,,,,,,,,Fast;,\r\n");
        let map = MidiMap::load(name, None, Some(text.as_bytes())).unwrap();
        Device::mapped(name, name.to_owned(), map, false, None)
    }

    fn press(h: &Hub, d: &Arc<Device>, name: &str, deck: u8, down: bool) {
        let tag = registry().tag(name);
        assert_ne!(tag, 0);
        let ev = Event {
            entry: tag as usize,
            tag,
            deck,
            fast: true,
            val: Val::On(down, if down { 127 } else { 0 }),
        };
        h.dispatch(&mut h.routing.lock(), d, ev);
    }

    #[test]
    fn sq1_release_keeps_the_note_on_bank_and_preserves_one_shots() {
        use crate::sampler::{Clip, Engine, MODE_GATE};

        let mut engine = Engine::new();
        let clip = Clip {
            audio: Arc::new(crate::audio::Decoded {
                sr: 44100,
                samples: vec![0.25; 8000],
                raw_frames: 4000,
                damaged: 0,
                truncated: false,
            }),
            mode: MODE_GATE,
            gain: 1.0,
            sync: false,
            mt: false,
            bpm: 0.0,
            offset_ms: 0.0,
            mute: false,
        };
        engine.set_test_clip(8, 1, clip.clone());
        engine.set_test_clip(8, 2, clip.clone());
        engine.set_test_clip(9, 1, Clip { mode: 0, ..clip });
        engine.quantize = true;
        let mut route = Routing::default();
        let down = Val::On(true, 64);
        let up = Val::On(false, 0);

        assert!(route.sequence_sample_edge(Some(&mut engine), 8, Some(1), down));
        assert!(engine.slot_pending(8, 1));
        assert!(route.sequence_sample_edge(Some(&mut engine), 8, Some(2), up));
        assert!(
            !engine.slot_pending(8, 1),
            "release cancelled the original bank's gate"
        );
        assert!(
            !route.sequence_sample_edge(Some(&mut engine), 8, None, up),
            "one release per note"
        );

        assert!(route.sequence_sample_edge(Some(&mut engine), 9, Some(1), down));
        assert!(route.sequence_sample_edge(Some(&mut engine), 9, None, up));
        assert!(engine.slot_pending(9, 1), "one-shot should continue");
        assert!(
            !route.sequence_sample_edge(Some(&mut engine), 8, None, down),
            "hidden slots cannot start"
        );
        assert!(
            !route.sequence_sample_edge(Some(&mut engine), 16, Some(1), down),
            "no slot wrap"
        );
    }

    #[test]
    fn queued_loop_press_keeps_its_original_deck_and_rejects_retired_controller_epochs() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        hub.snap.lock().active = 2;
        let dev = controller("old");
        press(&hub, &dev, "LoopIn", 0, true);
        let Ok(UiEvent::Control {
            deck,
            transport_origin: Some(origin),
            expires: Some(_),
            ..
        }) = rx.try_recv()
        else {
            panic!("expected a queued loop press")
        };
        assert_eq!(
            deck, 3,
            "a shared control belongs to the deck focused at the physical edge"
        );
        assert!(origin.current());
        hub.set_learning(&dev, true);
        assert!(!origin.current());
        hub.set_learning(&dev, false);
        press(&hub, &dev, "LoopIn", 0, true);
        let Ok(UiEvent::Control {
            transport_origin: Some(origin),
            ..
        }) = rx.try_recv()
        else {
            panic!("expected a fresh loop press")
        };
        assert!(origin.current());
        dev.alive.store(false, Relaxed);
        let replacement = controller("old");
        assert!(replacement.alive.load(Relaxed));
        assert!(
            !origin.current(),
            "the same name must not transfer an old press"
        );
    }

    #[test]
    fn keyboard_disconnect_releases_the_final_controller_on_the_original_deck() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let (a, b) = (controller("Keys A"), controller("Keys B"));
        let tag = registry().tag("PAD1_Keyboard");
        assert_ne!(tag, 0);
        press(&hub, &a, "PAD1_Keyboard", 1, true);
        press(&hub, &b, "PAD1_Keyboard", 1, true);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Control {
            tag: seen, deck: 1, val: Val::On(true, _), ..
        }) if seen == tag));
        assert!(rx.try_recv().is_err());
        a.alive.store(false, Relaxed);
        hub.release_device(&a);
        assert!(
            rx.try_recv().is_err(),
            "one keyboard still owns the held pad"
        );
        hub.snap.lock().active = 3;
        b.alive.store(false, Relaxed);
        hub.release_device(&b);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Control {
            tag: seen, deck: 1, val: Val::On(false, 0), ..
        }) if seen == tag));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_learn_packet_queued_for_an_old_row_or_closed_session_cannot_bind_a_new_row() {
        let (hub, rx) = hub();
        let dev = controller("A");
        hub.set_learning(&dev, true);
        let epoch = dev.input_epoch.load(Relaxed);
        let press = [0x90, 11, 127];
        hub.input_message(&dev, press, 0.0, 0, epoch);
        let UiEvent::Learn { input_epoch, .. } = rx.try_recv().unwrap() else {
            panic!("expected Learn")
        };
        assert!(dev.learning_at(input_epoch));
        dev.change_learn_target();
        assert!(!dev.learning_at(input_epoch));
        hub.input_message(&dev, press, 1.0, 0, epoch);
        assert!(rx.try_recv().is_err());
        let current = dev.input_epoch.load(Relaxed);
        hub.input_message(&dev, press, 2.0, 0, current);
        assert!(
            matches!(rx.try_recv(), Ok(UiEvent::Learn { input_epoch, .. }) if dev.learning_at(input_epoch))
        );
        hub.set_learning(&dev, false);
        hub.set_learning(&dev, true);
        assert!(!dev.learning_at(current));
    }

    #[test]
    fn returning_from_learn_drops_pre_learn_coarse_fader_state() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let rows = b"@file,1,Test\nChannelFader,,KnobSliderHiRes,,B00A,,,,,,,,,,\n";
        let map = MidiMap::load("Test", None, Some(rows)).unwrap();
        let dev = Device::mapped("Test", "port".into(), map, false, None);
        let coarse = [0xb0, 0x0a, 64];
        let fine = [0xb0, 0x2a, 5];
        hub.input_message(&dev, coarse, 0.0, 0, 0);
        assert!(rx.try_recv().is_err());
        hub.input_message(&dev, fine, 0.0, 0, 0);
        assert!(matches!(rx.try_recv(),
            Ok(UiEvent::Control { val, .. }) if val.position14() == Some(8197)));

        hub.set_learning(&dev, true);
        hub.set_learning(&dev, false);
        let epoch = dev.input_epoch.load(Relaxed);
        hub.input_message(&dev, fine, 0.0, 0, epoch);
        assert!(
            rx.try_recv().is_err(),
            "the old coarse byte cannot leave Learn with the same map"
        );
        hub.input_message(&dev, coarse, 0.0, 0, epoch);
        hub.input_message(&dev, fine, 0.0, 0, epoch);
        assert!(matches!(rx.try_recv(),
            Ok(UiEvent::Control { val, .. }) if val.position14() == Some(8197)));
    }

    #[test]
    fn fast_play_requires_performance_and_learn_does_not_dispatch_its_old_binding() {
        let (hub, rx) = hub();
        let dev = controller("A");
        let play = [0x90, 0x0b, 127];
        hub.input_message(&dev, play, 0.0, 0, 0);
        assert!(rx.try_recv().is_err());
        assert!(!hub.decks[0].lock().playing);

        hub.routing.lock().performance = true;
        hub.set_learning(&dev, true);
        hub.input_message(&dev, play, 1.0, 0, 1);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Learn { msg, .. }) if msg == play));
        assert!(rx.try_recv().is_err());
        assert!(!hub.decks[0].lock().playing);

        hub.set_learning(&dev, false);
        // A busier port may have queued a press while still in Learn, or in the previous mode.
        hub.input_message(&dev, play, 1.8, 0, 1);
        hub.mode_epoch.store(1, Relaxed);
        hub.input_message(&dev, play, 1.9, 0, 2);
        assert!(rx.try_recv().is_err());
        hub.input_message(&dev, play, 2.0, 1, 2);
        assert!(hub.decks[0].lock().playing);
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::Control {
                fast_done: true,
                ..
            })
        ));
    }

    #[test]
    fn disconnect_releases_only_the_last_cue_holder_on_the_original_deck() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let (a, b) = (controller("A"), controller("B"));
        press(&hub, &a, "Cue", 0, true);
        press(&hub, &b, "Cue", 0, true);
        assert!(hub.decks[0].lock().playing);
        hub.snap.lock().active = 1;
        hub.release_device(&a);
        assert!(hub.decks[0].lock().playing);
        hub.set_learning(&b, true);
        assert!(!hub.decks[0].lock().playing);
        assert!(hub.routing.lock().held.is_empty());
    }

    #[test]
    fn remapping_a_held_fast_cue_stops_its_preview_on_the_original_deck() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = controller("Deck");
        let map = |note| {
            let csv = format!("@file,1,Deck\nCue,,Button,{note:04X},,,,,,,,,,Fast;,\n");
            MidiMap::load("Deck", None, Some(csv.as_bytes())).unwrap()
        };
        hub.edit_mapping(&dev, |m| *m = map(0x9011));
        hub.input_message(&dev, [0x90, 0x11, 127], 1.0, 0, 0);
        assert!(hub.decks[0].lock().playing);
        hub.snap.lock().active = 1;
        // Importing the same binding retains its hold. A new wire address in
        // the same row cannot release the old press.
        hub.edit_mapping(&dev, |m| *m = map(0x9011));
        assert!(hub.decks[0].lock().playing);
        hub.edit_mapping(&dev, |m| *m = map(0x9012));
        assert!(!hub.decks[0].lock().playing);
        assert!(hub.routing.lock().held.is_empty());
        hub.decks[1].lock().playing = true;
        hub.input_message(&dev, [0x80, 0x11, 0], 2.0, 0, 0);
        assert!(hub.decks[1].lock().playing);
    }

    #[test]
    fn rx3_trial_releases_a_held_cue_drops_old_input_and_resets_only_its_lamps() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let rx3 = controller("XDJ-RX3");
        rx3.output_ready
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let peer = controller("Other controller");
        hub.set_profile_trial(&peer, true);
        assert!(!peer.profile_trial_active());
        let tag = registry().tag("PlayPause");
        hub.set_profile_trial(&rx3, true);
        assert!(rx3.profile_trial_active());
        let expected_reset: std::collections::BTreeSet<_> = {
            let map = rx3.map.lock();
            assert_eq!(map.input_at(0x9300).map(|e| e.deck), Some(4));
            rx3.feedback
                .reset_rows(&map)
                .into_iter()
                .map(|(packet, _)| packet)
                .collect()
        };
        assert!(expected_reset.contains(&[0x98, 0x07, 0]));
        assert!(expected_reset.contains(&[0xbb, 0x27, 127]));
        hub.input_message(&rx3, [0x90, 0x01, 127], 0.0, 0, 0);
        assert!(!hub.decks[0].lock().playing, "queued before the trial");
        hub.input_message(&rx3, [0x90, 0x01, 127], 1.0, 0, 1);
        assert!(hub.decks[0].lock().playing);
        rx3.set_led(tag, 2, Led::On);
        hub.set_profile_trial(&rx3, false);
        assert!(!rx3.profile_trial_active());
        assert!(hub.routing.lock().held.is_empty());
        assert!(!hub.decks[0].lock().playing);
        assert_eq!(rx3.map.lock().live_inputs().count(), 1);
        let mut out = rx3.out.lock();
        let messages: std::collections::BTreeSet<_> =
            std::iter::from_fn(|| out.queue.pop()).collect();
        assert_eq!(messages, expected_reset);
        drop(out);
        hub.input_message(&rx3, [0x90, 0x0B, 127], 2.0, 0, 1);
        assert!(!hub.decks[0].lock().playing, "queued during the trial");
        hub.input_message(&peer, [0x90, 0x0B, 127], 3.0, 0, 0);
        assert!(
            hub.decks[0].lock().playing,
            "other port keeps its epoch and map"
        );
    }

    #[test]
    fn opus_quad_fourth_deck_plays_and_trial_stop_restores_the_user_map() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let audio = hub.decks[0].lock().audio.clone();
        hub.decks[3].lock().audio = audio;
        let opus = controller("MIDIIN (OPUS-QUAD)");
        opus.output_ready
            .store(true, std::sync::atomic::Ordering::Relaxed);
        hub.set_profile_trial(&opus, true);
        assert!(opus.profile_trial_active());
        assert_eq!(opus.map.lock().live_inputs().count(), 291);
        let mut expected: Vec<_> = opus
            .map
            .lock()
            .outputs
            .iter()
            .map(|e| [(e.code >> 8) as u8, e.code as u8, 0])
            .collect();
        expected.sort();
        assert_eq!(expected.len(), 144);
        hub.input_message(&opus, [0x93, 0, 127], 1.0, 0, 1);
        assert!(hub.decks[3].lock().playing);
        assert!(!hub.decks[0].lock().playing);
        hub.set_profile_trial(&opus, false);
        assert!(!opus.profile_trial_active());
        assert_eq!(opus.map.lock().live_inputs().count(), 1);
        let mut out = opus.out.lock();
        let mut messages: Vec<_> = std::iter::from_fn(|| out.queue.pop()).collect();
        messages.sort();
        assert_eq!(messages, expected);
    }

    #[test]
    fn grv6_trial_routes_each_published_deck_layer_and_restores_the_previous_input() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let track = hub.decks[0].lock().audio.clone();
        for deck in &hub.decks[1..] {
            deck.lock().audio = track.clone();
        }
        let controller = controller("DDJ-GRV6:DDJ-GRV6 Midi1 24:0");
        hub.set_profile_trial(&controller, true);
        assert!(controller.profile_trial_active());
        for n in [2_usize, 0, 3, 1] {
            let status = 0x90 + n as u8;
            hub.input_message(&controller, [status, 0x0B, 127], 1.0, 0, 1);
            for (i, deck) in hub.decks.iter().enumerate() {
                assert_eq!(deck.lock().playing, i == n, "deck {} addressed", n + 1);
            }
            hub.input_message(&controller, [status, 0x0B, 0], 1.1, 0, 1);
            hub.input_message(&controller, [status, 0x0B, 127], 1.2, 0, 1);
            hub.input_message(&controller, [status, 0x0B, 0], 1.3, 0, 1);
        }
        hub.set_profile_trial(&controller, false);
        assert!(!controller.profile_trial_active());
        assert_eq!(controller.map.lock().live_inputs().count(), 1);
        hub.input_message(&controller, [0x93, 0x0B, 127], 2.0, 0, 2);
        assert!(hub.decks.iter().all(|d| !d.lock().playing));
    }

    #[test]
    fn grv6_profile_rows_have_live_actions_and_unique_input_and_feedback_addresses() {
        use std::collections::BTreeSet;
        let bytes = include_bytes!("profiles/DDJ-GRV6.csv");
        let csv = crate::midi_csv::CsvFile::parse(bytes).unwrap();
        let map = MidiMap::load("DDJ-GRV6", Some(bytes), None).unwrap();
        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        for row in csv.rows() {
            for &code in row.input.iter().flatten() {
                assert!(input_acts(&row.name, row.kind), "input {}", row.name);
                assert!(
                    inputs.insert(code),
                    "{} duplicates input {code:04X}",
                    row.name
                );
                if row.kind.is_14bit() {
                    assert!(
                        inputs.insert(code + 0x20),
                        "{} overlapping 14-bit input {code:04X}",
                        row.name
                    );
                }
            }
            for &code in row.output.iter().flatten() {
                assert!(output_acts(&row.name, row.kind), "output {}", row.name);
                assert!(
                    outputs.insert(code),
                    "{} duplicates output {code:04X}",
                    row.name
                );
            }
        }
        assert_eq!(map.rejected, 0);
        assert_eq!((map.live_inputs().count(), inputs.len()), (776, 817));
        assert_eq!((map.outputs.len(), outputs.len()), (601, 601));
        // The idle Shift + forward Groove lever, microphone and booth have no app action.
        for code in [0x9026, 0x9326, 0xB605, 0xB609] {
            assert!(map.input_at(code).is_none());
        }
        // Channel 16 is reserved for feedback, with independent rings and load lamps.
        for n in 0..4_u16 {
            assert!(map.input_at(0x9F00 + n).is_none());
            assert_eq!(map.outputs_at(0x9F00 + n)[0].name, "LoadIllumination");
            assert_eq!(
                map.outputs_at(0xBF00 + n)[0].name,
                "JogPlayPauseIndicatorShort"
            );
        }
        for code in [0x962E, 0x963E] {
            assert_eq!(map.input_at(code).unwrap().name, "AreaRight");
        }
    }

    fn drum_map(name: &str, code: u16) -> MidiMap {
        // Assigned to the active deck; its physical note stays the same when focus moves.
        let csv = format!("@file,1,{name}\nDrumReleaseFx,,Button,{code:04X},,,,,,,,,,,\n");
        MidiMap::load(name, None, Some(csv.as_bytes())).unwrap()
    }

    fn drum_controller(name: &str) -> Arc<Device> {
        Device::mapped(name, name.to_owned(), drum_map(name, 0x9024), false, None)
    }

    fn drum_edges(rx: &crossbeam_channel::Receiver<UiEvent>) -> Vec<(u8, bool)> {
        rx.try_iter()
            .map(|event| match event {
                UiEvent::Control {
                    tag,
                    deck,
                    val: Val::On(on, _),
                    ..
                } => {
                    assert_eq!(registry().get(tag).unwrap().act, Act::DrumRelease);
                    (deck, on)
                }
                _ => panic!("expected a drum release FX transition"),
            })
            .collect()
    }

    #[test]
    fn drum_levers_share_the_original_deck_and_learn_releases_the_final_owner() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        let (a, b) = (drum_controller("A"), drum_controller("B"));
        hub.input_message(&a, [0x90, 0x24, 127], 1.0, 0, 0);
        hub.input_message(&b, [0x90, 0x24, 127], 2.0, 0, 0);
        assert_eq!(drum_edges(&rx), [(1, true)]);
        hub.snap.lock().active = 1;
        hub.release_device(&a);
        assert!(drum_edges(&rx).is_empty());
        hub.set_learning(&b, true);
        assert_eq!(drum_edges(&rx), [(1, false)]);
        // Note Off now belongs to Learn and must never stop the new deck or retrigger FX.
        hub.input_message(&b, [0x80, 0x24, 42], 3.0, 0, 1);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Learn { .. })));
        assert!(rx.try_recv().is_err() && hub.routing.lock().held.is_empty());
    }

    #[test]
    fn replacing_an_active_drum_binding_releases_even_if_its_index_is_reused() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        let dev = drum_controller("Test");
        hub.input_message(&dev, [0x90, 0x24, 127], 0.0, 0, 0);
        assert_eq!(drum_edges(&rx), [(1, true)]);
        hub.edit_mapping(&dev, |map| *map = drum_map("Test", 0x9024));
        assert!(drum_edges(&rx).is_empty());
        hub.edit_mapping(&dev, |map| *map = drum_map("Test", 0x9025));
        assert_eq!(drum_edges(&rx), [(1, false)]);
        hub.input_message(&dev, [0x90, 0x24, 0], 1.0, 0, 0);
        hub.snap.lock().active = 1;
        hub.input_message(&dev, [0x90, 0x25, 127], 2.0, 0, 0);
        hub.input_message(&dev, [0x80, 0x25, 64], 3.0, 0, 0);
        assert_eq!(drum_edges(&rx), [(2, true), (2, false)]);
    }

    #[test]
    fn hiding_decks_releases_only_their_levers_and_mode_exit_releases_the_rest() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let (a, b) = (drum_controller("Front"), drum_controller("Rear"));
        hub.input_message(&a, [0x90, 0x24, 127], 0.0, 0, 0);
        hub.snap.lock().active = 3;
        hub.input_message(&b, [0x90, 0x24, 127], 1.0, 0, 0);
        assert_eq!(drum_edges(&rx), [(1, true), (4, true)]);
        hub.snap.lock().count = 2;
        hub.release_hidden_decks(2);
        assert_eq!(drum_edges(&rx), [(4, false)]);
        let mut route = hub.routing.lock();
        route.performance = false;
        hub.release_holds(&mut route, None);
        assert_eq!(drum_edges(&rx), [(1, false)]);
        assert!(route.held.is_empty());
    }

    #[test]
    fn collapsing_four_decks_releases_parked_pad_fx_and_bend_and_keeps_other_owners() {
        // Use the real UI poll and application state without opening host MIDI/audio
        // ports or reading the developer's settings.
        const TEST: &str = "midi::routing::tests::collapsing_four_decks_releases_parked_pad_fx_and_bend_and_keeps_other_owners";
        const PROFILE: &str = "RECORDBOX_MIDI_LAYOUT_TEST_PROFILE";
        if std::env::var_os(PROFILE).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST, "--nocapture"])
                .env(PROFILE, dir.path())
                .env("PREPDECK_DATA", dir.path())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        assert_eq!(std::env::var_os(PROFILE), std::env::var_os("PREPDECK_DATA"));
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        app.prefs.app_mode = 1;
        app.prefs.perf_four = true;
        app.px.pad_mode = [crate::ui_padfx::PAD_FX; 4];
        app.poll_decks();
        let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), false);
        hub.routing.lock().performance = true;
        app.midi.hub = Some(hub.clone());
        app.midi.rx = Some(rx);
        app.midi.started = true;
        let port = |name: &str| {
            let csv = format!(
                "@file,1,{name}\n\
                PAD1_PadFx1,,Button,,9010,9110,9210,9310,,,,,,,\n\
                PitchBendUp,,Button,,9011,9111,9211,9311,,,,,,,\n\
                FX1ReleaseFXOn,,Button,9012,,,,,,,,,,,\n"
            );
            let map = MidiMap::load(name, None, Some(csv.as_bytes())).unwrap();
            Device::mapped(name, name.to_owned(), map, false, None)
        };
        let (a, b) = (port("A"), port("B"));
        hub.devices.lock().extend([a.clone(), b.clone()]);
        let send = |dev, channel: u8, note: u8, down: bool| {
            hub.input_message(
                dev,
                [0x90 | channel, note, if down { 127 } else { 0 }],
                0.0,
                0,
                0,
            );
        };
        app.activate_deck(3);
        poll(&mut app);
        for dev in [&a, &b] {
            for channel in [0, 3] {
                send(dev, channel, 0x10, true);
                send(dev, channel, 0x11, true);
            }
            send(dev, 0, 0x12, true);
        }
        poll(&mut app);
        for n in [0, 3] {
            assert_eq!(app.px.fxx.pad.decks[n].held, [0]);
            assert_eq!(app.deck_of(n as u8).x.bend, 1);
        }
        assert!(app.px.fx[0].params.release.is_some());

        app.prefs.perf_four = false;
        app.poll_decks();
        poll(&mut app);
        assert!(app.px.fxx.pad.decks[3].held.is_empty());
        assert_eq!(app.deck_of(3).x.bend, 0);
        // Releasing A and the old fourth-deck keys cannot release B's visible
        // pad, bend or shared FX unit, even after the fourth deck reappears.
        app.prefs.perf_four = true;
        poll(&mut app);
        hub.release_device(&a);
        for note in [0x10, 0x11] {
            send(&b, 3, note, false);
        }
        poll(&mut app);
        assert_eq!(app.px.fxx.pad.decks[0].held, [0]);
        assert_eq!(app.deck_of(0).x.bend, 1);
        assert!(app.px.fx[0].params.release.is_some());
        for note in [0x10, 0x11, 0x12] {
            send(&b, 0, note, false);
        }
        poll(&mut app);
        assert!(app.px.fxx.pad.decks[0].held.is_empty());
        assert_eq!(app.deck_of(0).x.bend, 0);
        assert!(app.px.fx[0].params.release.is_none());
        assert!(hub.routing.lock().held.is_empty());
    }

    #[test]
    fn disconnect_after_replacing_a_track_preserves_its_transport_and_slip() {
        let (replacement, _) = hub();
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = controller("A");
        press(&hub, &dev, "Cue", 1, true);
        hub.snap.lock().decks[0].hot[0] = Some((0.0, None));
        press(&hub, &dev, "PAD1_HotCue", 1, true);
        let audio = replacement.decks[0].lock().audio.clone();
        {
            let mut deck = hub.decks[0].lock();
            deck.audio = audio;
            deck.playing = true;
            deck.slip_hold = true;
            deck.pos = 75.0;
        }
        hub.release_device(&dev);
        let deck = hub.decks[0].lock();
        assert!(deck.playing && deck.slip_hold);
        assert_eq!(deck.pos, 75.0);
        assert!(!hub.pad_held(0));
    }

    #[test]
    fn stale_platter_timeouts_and_disconnect_cannot_release_another_controller() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let (a, b) = (controller("A"), controller("B"));
        {
            let mut route = hub.routing.lock();
            hub.routed_jog(
                &mut route,
                &a,
                0,
                JogOut::Scratch(1.0),
                JogInput::Rotation(10.0),
            );
            hub.routed_jog(
                &mut route,
                &b,
                0,
                JogOut::Scratch(-1.0),
                JogInput::Rotation(-10.0),
            );
            hub.routed_jog(&mut route, &a, 0, JogOut::Scratch(0.0), JogInput::Idle);
        }
        hub.release_device(&a);
        assert_eq!(hub.decks[0].lock().dk.jog, crate::deck::Jog::Speed(-1.0));
        hub.release_device(&b);
        assert_eq!(hub.decks[0].lock().dk.jog, crate::deck::Jog::None);
    }

    fn platter_and_needle() -> Arc<Device> {
        let csv = b"@file,1,DDJ-FLX4
JogTouch,,JogTouch,,9036,,,,,,,,,RO;,
JogScratch,,JogRotate,,B022,,,,,,,,,RO;,
NeedleSearch,,Value,,B003,,,,,,,,,Max=16383;,
";
        let map = MidiMap::load("DDJ-FLX4", None, Some(csv)).unwrap();
        Device::mapped("DDJ-FLX4", "platter".into(), map, false, None)
    }

    #[test]
    fn counted_scratch_keeps_tied_timestamp_moves_even_if_idle_beats_the_audio() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = platter_and_needle();
        let send = |bytes, time| hub.input_message(&dev, bytes, time, 0, 0);
        let deck = &hub.decks[0];
        {
            let mut s = deck.lock();
            s.audio = Some(Arc::new(crate::audio::Decoded {
                sr: 44100,
                samples: vec![0.25; 32000],
                raw_frames: 16000,
                damaged: 0,
                truncated: false,
            }));
            s.pos = 5000.0;
        }
        send([0x90, 0x36, 127], 0.0);
        // WinMM can timestamp distinct packets within the same millisecond.
        send([0xb0, 0x22, 68], 10.0);
        send([0xb0, 0x22, 63], 10.0);
        let end = dev.jog.lock()[0].deadline().unwrap();
        hub.idle_jogs(&dev, end);
        let mut s = deck.lock();
        let frames = 3.0 * 2.5 * 44.1; // FLX4: 2.5 track ms/count.
        assert!((s.dk.jog_left.unwrap() - frames).abs() < 1e-8);
        let mut out = vec![0.0; 8192];
        crate::audio::render_deck(&mut s, &mut out, 2, 48000);
        assert!(out.iter().any(|sample| *sample > 0.01));
        assert!(out[8000..].iter().all(|sample| *sample == 0.0));
        assert!((s.pos - (5000.0 + frames)).abs() < 1e-7);
        assert_eq!(s.dk.jog_left, Some(0.0));
        drop(s);
        send([0x80, 0x36, 0], 100.0);
        assert_eq!(deck.lock().dk.jog, crate::deck::Jog::None);
    }

    #[test]
    fn release_between_audio_callbacks_keeps_the_counted_loop_position() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = platter_and_needle();
        let deck = &hub.decks[0];
        {
            let mut s = deck.lock();
            s.pos = 48.0;
            s.loop_range = Some((10.0 / 44100.0, 50.0 / 44100.0));
        }
        hub.input_message(&dev, [0x90, 0x36, 127], 0.0, 0, 0);
        hub.input_message(&dev, [0xb0, 0x22, 65], 10.0, 0, 0);
        hub.input_message(&dev, [0x80, 0x36, 0], 12.0, 0, 0);
        let s = deck.lock();
        // One FLX4 count is 110.25 source frames, wrapping the 40-frame loop three times.
        assert!((s.pos - 38.25).abs() < 1e-8);
        assert_eq!(s.dk.jog, crate::deck::Jog::None);
        assert_eq!(s.dk.jog_left, None);
    }

    #[test]
    fn controller_release_and_timeout_preserve_a_pointer_takeover() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = platter_and_needle();
        let send = |bytes, time| hub.input_message(&dev, bytes, time, 0, 0);
        send([0x90, 0x36, 127], 0.0);
        send([0xb0, 0x22, 68], 10.0);
        assert!(hub.decks[0].lock().dk.jog_left.unwrap() > 0.0);
        {
            let mut s = hub.decks[0].lock();
            s.dk.jog = crate::deck::Jog::Touch;
            s.dk.jog_left = None;
        }
        send([0xb0, 0x22, 67], 20.0);
        let end = dev.jog.lock()[0].deadline().unwrap();
        hub.idle_jogs(&dev, end);
        send([0x80, 0x36, 0], 100.0);
        assert_eq!(hub.decks[0].lock().dk.jog, crate::deck::Jog::Touch);
        assert_eq!(hub.decks[0].lock().dk.jog_left, None);
    }

    #[test]
    fn needle_strip_captures_the_touch_before_the_ui_receives_its_release() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        let dev = platter_and_needle();
        for (i, bytes) in [
            [0x90, 0x36, 127],
            [0xb0, 3, 127],
            [0x80, 0x36, 0],
            [0xb0, 3, 0],
        ]
        .into_iter()
        .enumerate()
        {
            hub.input_message(&dev, bytes, i as f64, 0, 0);
        }
        let positions: Vec<_> = rx
            .try_iter()
            .filter_map(|msg| match msg {
                UiEvent::Control {
                    deck,
                    val: Val::Needle { step, held },
                    ..
                } => Some((deck, step, held)),
                _ => None,
            })
            .collect();
        assert_eq!(positions, [(1, 400, true), (1, 0, false)]);
    }

    #[test]
    fn coremidi_mapping_routes_outer_wheel_cc_to_deck_bend_and_expires_it() {
        let dir = tempfile::tempdir().unwrap();
        let name = "recordbox test ctl";
        let (mut hub, rx) = hub();
        let setup = Arc::get_mut(&mut hub).unwrap();
        setup.user_dir = dir.path().into();
        setup.factory_dirs.clear();
        setup.native_user_dirs.clear();
        std::fs::write(
            setup.user_file(name),
            crate::midi::tests::virtual_controller_mapping(name),
        )
        .unwrap();
        let (map, factory) = setup.load_map(name);
        let dev = Device::mapped(name, name.into(), map, factory, None);
        hub.routing.lock().performance = true;
        hub.snap.lock().decks[0].loaded = true;

        // Match the actual virtual controller's eight relative ticks. Controlled
        // MIDI timestamps let us observe the short bend without depending on OS scheduling.
        for tick in 0..8 {
            let timestamp = 123_000.0 + f64::from(tick * 8);
            hub.input_message(&dev, [0xB0, 0x23, 0x50], timestamp, 0, 0);
            assert!(rx.try_recv().is_err(), "fast jog must not queue a UI no-op");
        }
        let bend = hub.decks[0].lock().bend;
        assert!(
            bend > 0.0,
            "the mapped clockwise jog burst must bend deck 1"
        );
        assert_eq!(hub.decks[1].lock().bend, 0.0);
        let end = dev.jog.lock()[0].deadline().expect("jog idle deadline");
        hub.idle_jogs(&dev, end - Duration::from_millis(2));
        assert_eq!(hub.decks[0].lock().bend, bend);
        hub.idle_jogs(&dev, end);
        assert_eq!(hub.decks[0].lock().bend, 0.0);
    }

    #[test]
    fn compact_rmx_jog_cues_when_paused_and_nudges_both_directions_when_playing() {
        let (hub, _ui) = hub();
        let port = "2- Hercules DJ Console Rmx MIDI";
        let profile = crate::midi_csv::TrialProfile::ConsoleRmx;
        let dev = Device::mapped(
            port,
            port.into(),
            MidiMap::load(port, Some(profile.csv()), None).unwrap(),
            false,
            None,
        );
        hub.routing.lock().performance = true;
        hub.snap.lock().decks[0].loaded = true;
        {
            let mut deck = hub.decks[0].lock();
            deck.audio = Some(Arc::new(crate::audio::Decoded {
                sr: 48_000,
                samples: vec![0.0; 48_000 * 8],
                raw_frames: 48_000 * 4,
                damaged: 0,
                truncated: false,
            }));
            deck.pos = 48_000.0;
            deck.tempo = 1.034;
            deck.ui_bend = 0.01;
            deck.bend = deck.ui_bend;
        }
        let send = |value, time| hub.input_message(&dev, [0xb0, 0x2f, value], time, 0, 0);
        send(1, 5.0);
        assert!(hub.decks[0].lock().pos > 48_000.0);
        send(0x7f, 10.0);
        {
            let deck = hub.decks[0].lock();
            assert!((deck.pos - 48_000.0).abs() < 1e-8);
            assert!(!deck.playing);
            assert_eq!(deck.tempo, 1.034);
            assert_eq!(deck.bend, 0.01);
        }
        hub.decks[0].lock().pos = 2.0;
        send(0x7f, 12.0);
        assert_eq!(hub.decks[0].lock().pos, 0.0);
        hub.decks[0].lock().playing = true;
        send(1, 20.0);
        assert!(
            hub.decks[0].lock().midi_jog_bend > 0.0,
            "one slow tick must already nudge"
        );
        send(0x7f, 25.0);
        assert!(
            hub.decks[0].lock().midi_jog_bend < 0.0,
            "reverse must not wait for the old window"
        );
        assert_eq!(hub.decks[1].lock().midi_jog_bend, 0.0);
        let end = dev.jog.lock()[0].deadline().unwrap();
        send(0, 50.0);
        assert_eq!(
            dev.jog.lock()[0].deadline(),
            Some(end),
            "neutral must not extend the bend"
        );
        hub.idle_jogs(&dev, end);
        let deck = hub.decks[0].lock();
        assert_eq!(deck.midi_jog_bend, 0.0);
        assert_eq!(deck.bend, 0.01, "separate button/pointer bend survives");
        assert_eq!(deck.tempo, 1.034);
        assert_eq!(
            deck.pos, 0.0,
            "playing nudge changes speed, not the cursor directly"
        );
    }

    #[test]
    fn fader_messages_do_not_extend_a_jog_bend_deadline() {
        let (hub, _) = hub();
        hub.routing.lock().performance = true;
        let dev = controller("wheel");
        let now = Instant::now();
        let out = dev.jog.lock()[0].rotate(400, 123_000.0, false, now);
        hub.routed_jog(
            &mut hub.routing.lock(),
            &dev,
            0,
            out,
            JogInput::Rotation(100.0),
        );
        assert_ne!(hub.decks[0].lock().bend, 0.0);
        for time in (510..=580).step_by(10) {
            hub.input_message(&dev, [0xb0, 0x10, 80], time as f64, 0, 0);
            if time % 20 == 0 {
                hub.idle_jogs(&dev, now + Duration::from_millis(time - 500));
            }
        }
        assert_eq!(hub.decks[0].lock().bend, 0.0);
    }

    fn fader_controller(name: &str) -> Arc<Device> {
        let csv = format!(
            "@file,1,{name}\r\nChannelFader,ChannelFader,KnobSlider,,B010,B110,,,,,,,,Fast;Max=127;,\r\n"
        );
        let map = MidiMap::load(name, None, Some(csv.as_bytes())).unwrap();
        Device::mapped(name, name.into(), map, false, None)
    }

    #[test]
    fn input_worker_expires_a_due_jog_with_faders_already_queued() {
        let (hub, ui) = hub();
        hub.routing.lock().performance = true;
        let dev = fader_controller("wheel");
        let last_turn = Instant::now() - Duration::from_millis(100);
        let out = dev.jog.lock()[0].rotate(400, 123_000.0, false, last_turn);
        hub.routed_jog(
            &mut hub.routing.lock(),
            &dev,
            0,
            out,
            JogInput::Rotation(100.0),
        );
        assert_ne!(hub.decks[0].lock().bend, 0.0);

        let (tx, input) = crossbeam_channel::unbounded();
        for value in 0..128 {
            tx.send((123_100_000 + u64::from(value), [0xb0, 0x10, value], 0, 0))
                .unwrap();
        }
        // The final fader cannot finish until the observer unlocks deck 2. This
        // keeps the worker's disconnect cleanup from masking a missed jog deadline.
        let gate = hub.decks[1].lock();
        tx.send((123_101_000, [0xb1, 0x10, 64], 0, 0)).unwrap();
        drop(tx);
        let worker = {
            let hub = hub.clone();
            std::thread::spawn(move || hub.run_input(dev, input))
        };
        let first = ui.recv_timeout(Duration::from_secs(5));
        let bend_at_delivery = hub.decks[0].lock().bend;
        drop(gate);
        worker.join().unwrap();
        assert_eq!(bend_at_delivery, 0.0);

        let mut events = std::iter::once(first.expect("first fader event")).chain(ui.try_iter());
        for (deck, value) in (0..128).map(|v| (1, v)).chain([(2, 64)]) {
            assert!(matches!(events.next(), Some(UiEvent::Control {
                deck: d, tag, fast_done: true, val: Val::Abs { v, .. }, ..
            }) if d == deck && v == value && registry().get(tag).unwrap().act == Act::ChFader));
        }
        assert!(events.next().is_none());
    }

    #[test]
    fn fast_master_level_moves_the_engine_without_queuing_inert_ui_messages() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        let dev = controller("master");
        let tag = registry().tag("MasterLevel");
        assert_ne!(tag, 0);
        for value in 0..=127 {
            hub.dispatch(
                &mut hub.routing.lock(),
                &dev,
                Event {
                    entry: 0,
                    tag,
                    deck: 1,
                    fast: true,
                    val: Val::Abs {
                        v: value,
                        lo: 0,
                        mid: 64,
                        hi: 127,
                    },
                },
            );
        }
        assert!(rx.try_recv().is_err());
        assert!(hub.decks.iter().all(|deck| deck.lock().volume == 1.0));
    }

    #[test]
    fn mixer_mirror_keeps_separate_eq_meanings_but_one_global_crossfader() {
        let (hub, _) = hub();
        for seq in 0..1000 {
            assert!(hub.set_pending_param(0, Param::Eq(0), 0.25, seq));
        }
        hub.snap.lock().decks[0].stem_iso_on = true;
        assert!(hub.set_pending_param(0, Param::Eq(0), 0.75, 1000));
        assert!(hub.set_pending_param(0, Param::CrossFader, 0.25, 1001));
        assert!(hub.set_pending_param(1, Param::CrossFader, 0.75, 1002));
        assert_eq!(hub.overlay.lock().len(), 3);
        assert!(!hub.pending_param(0, Param::Eq(0), 999).unwrap().stem_iso);
        assert!(hub.pending_param(0, Param::Eq(0), 1000).unwrap().stem_iso);
        assert!(hub.pending_param(0, Param::CrossFader, 1001).is_none());
        assert_eq!(
            hub.pending_param(0, Param::CrossFader, 1002).unwrap().value,
            0.75
        );
    }

    #[test]
    fn acknowledging_faders_preserves_later_writes_from_both_ports() {
        let (hub, ui) = hub();
        hub.routing.lock().performance = true;
        std::thread::scope(|scope| {
            for (name, status) in [("left", 0xb0), ("right", 0xb1)] {
                let dev = fader_controller(name);
                let hub = &hub;
                scope.spawn(move || {
                    for value in 0..64 {
                        hub.input_message(&dev, [status, 0x10, value], f64::from(value), 0, 0);
                    }
                });
            }
        });
        let sent: Vec<_> = ui
            .try_iter()
            .map(|event| {
                let UiEvent::Control {
                    seq,
                    deck,
                    val,
                    fast_done: true,
                    ..
                } = event
                else {
                    panic!("expected a fast fader");
                };
                super::PendingParam {
                    deck: deck - 1,
                    param: Param::ChFader,
                    value: val.unit().unwrap(),
                    seq,
                    stem_iso: false,
                }
            })
            .collect();
        assert_eq!(sent.len(), 128);
        assert!(sent.windows(2).all(|pair| pair[0].seq < pair[1].seq));
        let latest: Vec<_> = sent
            .iter()
            .filter(|e| !sent.iter().any(|new| new.deck == e.deck && new.seq > e.seq))
            .copied()
            .collect();
        assert_eq!(latest.len(), 2);
        assert!(hub.overlay.lock().iter().eq(&latest));
        assert!(hub
            .pending_param(sent[0].deck, Param::ChFader, sent[0].seq)
            .is_none());
        for ack_index in [63, 17, 63, 100, 127] {
            hub.acknowledge_overlay(sent[ack_index].seq);
            let max_ack = if ack_index == 17 { 63 } else { ack_index };
            assert!(hub
                .overlay
                .lock()
                .iter()
                .eq(latest.iter().filter(|entry| entry.seq > sent[max_ack].seq)));
        }
    }

    #[test]
    fn grv6_fx_selector_latches_one_destination_across_edges_and_respects_overrides() {
        const CHILD: &str = "RECORDBOX_GRV6_FX_SELECTOR_TEST";
        if std::env::var_os(CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            let thread = std::thread::current();
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread.name().unwrap(), "--nocapture"])
                .env(CHILD, "1")
                .env("PREPDECK_DATA", dir.path())
                .output()
                .unwrap();
            assert!(
                run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            );
            return;
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_play: true,
                disable_load: true,
            },
        );
        app.prefs.app_mode = 1;
        let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), false);
        hub.routing.lock().performance = true;
        app.midi.rx = Some(rx);
        let port = "MIDIIN (DDJ-GRV6)";
        let csv = include_bytes!("profiles/DDJ-GRV6.csv");
        // Native names at the hardware selector, one custom hold and one reassigned switch.
        let delta = b"@file,1,DDJ-GRV6\nFX1Assign.CH1,,Button,9410,,,,,,,,,,,\nFX1Assign.CH1,,Button,9617,,,,,,,,,,,\nPlayPause,,Button,9411,,,,,,,,,,,\n";
        let m = MidiMap::load(port, Some(csv), Some(delta)).unwrap();
        let dev = Device::mapped(port, port.into(), m, false, None);
        let send = |app: &mut App, note, value| {
            hub.input_message(&dev, [0x94, note, value], 0.0, 0, 0);
            apply_pending(app, &hub);
        };
        for (note, channel) in [
            (0x10, 0),
            (0x13, 3),
            (0x16, crate::fx::SAMPLER),
            (0x14, crate::fx::MASTER),
        ] {
            let expected = std::array::from_fn(|n| n == channel);
            send(&mut app, note, 127);
            assert_eq!(app.px.fx[0].params.assign, expected);
            send(&mut app, note, 0);
            assert_eq!(app.px.fx[0].params.assign, expected);
            send(&mut app, note, 127);
            assert_eq!(app.px.fx[0].params.assign, expected);
        }
        let mut m = dev.map.lock();
        for (packet, act) in [
            ([0x94, 0x11, 127], Act::PlayPause),
            ([0x96, 0x17, 127], Act::FxAssignHold(0, 0)),
        ] {
            let tag = m.handle(&packet, 0.0).unwrap().tag;
            assert_eq!(registry().get(tag).unwrap().act, act);
        }
        drop(m);
        let other = Device::mapped(
            "Other",
            "Other".into(),
            MidiMap::load("Other", Some(delta), None).unwrap(),
            false,
            None,
        );
        let tag = other
            .map
            .lock()
            .handle(&[0x94, 0x10, 127], 0.0)
            .unwrap()
            .tag;
        assert_eq!(registry().get(tag).unwrap().act, Act::FxAssignHold(0, 0));
    }

    #[test]
    fn held_fx_mapping_survives_active_deck_changes_and_releases_on_disconnect() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        let csv = b"@file,1,Helper\nFX1Assign.CH1,Channel,Button,9210,,,,,,,,,,,\n";
        let map = MidiMap::load("Helper", None, Some(csv)).unwrap();
        let dev = Device::mapped("Helper", "helper".into(), map, false, None);
        hub.input_message(&dev, [0x92, 0x10, 127], 1.0, 0, 0);
        assert!(
            matches!(rx.try_recv(), Ok(UiEvent::Control {deck:0, val:Val::On(true, _), tag, ..})
            if registry().get(tag).unwrap().act == Act::FxAssignHold(0, 0))
        );
        hub.snap.lock().active = 1;
        hub.release_device(&dev);
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::Control {
                deck: 0,
                val: Val::On(false, _),
                ..
            })
        ));
        assert!(hub.routing.lock().held.is_empty());
    }

    #[test]
    fn dual_search_releases_both_actual_decks_after_the_host_switch_changes() {
        let (hub, rx) = hub();
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        let csv = b"@file,1,DDJ-RX\nSearchFwd,Forward,Button,9010,0,1,2,3,,,,,,Dual;,\n";
        let map = MidiMap::load("DDJ-RX", Some(csv), None).unwrap();
        let dev = Device::mapped("DDJ-RX", "dual".into(), map, true, None);
        hub.input_message(&dev, [0x96, 0x7c, 127], 1.0, 0, 0);
        hub.input_message(&dev, [0x90, 0x10, 127], 2.0, 0, 0);
        assert!(hub.routing.lock().search_held(0));
        assert!(hub.routing.lock().search_held(2));
        hub.input_message(&dev, [0x92, 0x3c, 127], 3.0, 0, 0);
        hub.input_message(&dev, [0x80, 0x10, 65], 4.0, 0, 0);
        assert!(hub.routing.lock().held.is_empty());
        let events: Vec<_> = rx
            .try_iter()
            .map(|e| match e {
                UiEvent::Control { tag, deck, val, .. } => {
                    assert_eq!(registry().get(tag).unwrap().act, Act::Search(1));
                    (deck, val)
                }
                _ => panic!("expected a mapped search event"),
            })
            .collect();
        assert_eq!(
            events,
            [
                (1, Val::On(true, 127)),
                (3, Val::On(true, 127)),
                (1, Val::On(false, 0)),
                (3, Val::On(false, 0))
            ]
        );
    }

    #[test]
    fn scratch_carry_reschedules_again_in_the_controller_clock() {
        let mut p = Platter::new(2300.0);
        let now = Instant::now();
        let timestamp = 80_000.0;
        p.jog.touch(true, false);
        p.rotate(1, timestamp, true, now);
        let burst = now + Duration::from_millis(1);
        assert_eq!(
            p.rotate(25, timestamp + 1.0, true, burst),
            JogOut::Scratch(8.0)
        );
        let step = p.deadline().unwrap();
        assert!(step < burst + Duration::from_millis(5));
        assert_eq!(p.idle(step), JogOut::Scratch(8.0));
        let end = p.deadline().unwrap();
        assert!(end > step && end < burst + Duration::from_millis(8));
        assert_eq!(p.idle(end), JogOut::Scratch(0.0));
        assert_eq!(p.deadline(), None);
    }
}
