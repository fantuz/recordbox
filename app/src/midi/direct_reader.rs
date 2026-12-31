//! Lifecycle shared by the direct HID and USB readers. The worker owns its
//! transport, and holds no strong hub reference across an I/O wait.
use parking_lot::Mutex;
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc, Weak,
};

use super::{reader_retry::Retry, wake, Device, Hub, UiEvent};

/// Darkens a direct controller's lamps at quit (#195). The reader threads are detached and
/// outlive the window, so their own cleanup can come too late.
pub(crate) trait OutputShutdown: Send + Sync {
    /// Ask for the final all-off report and wait up to `timeout`. True once it was attempted.
    fn shutdown(&self, timeout: std::time::Duration) -> bool;
}

/// One worker per transport, even if a switch is toggled during a blocking read.
/// An odd revision enables the transport. A quick off/on still retires the old
/// USB handle and its held controls before opening a new one.
#[derive(Default)]
pub(crate) struct Control {
    revision: AtomicU64,
    worker: Mutex<Option<std::thread::Thread>>,
    error: Mutex<Option<String>>,
    /// The active writer owns this slot through its final all-off attempt, even
    /// if the reader has already detached. Also serializes revision changes.
    pub(super) output_shutdown: Mutex<Option<Arc<dyn OutputShutdown>>>,
}

impl Control {
    pub(crate) fn enabled(&self) -> bool {
        self.revision.load(Relaxed) % 2 == 1
    }

    pub(crate) fn status(&self, connected: bool) -> String {
        if !self.enabled() {
            return "Off".into();
        }
        if connected {
            return "Connected".into();
        }
        self.error
            .lock()
            .clone()
            .unwrap_or_else(|| "Searching…".into())
    }

    fn set(&self, on: bool) -> bool {
        self.set_with_hook(on).0
    }

    fn set_with_hook(&self, on: bool) -> (bool, Option<Arc<dyn OutputShutdown>>) {
        // Either a writer has published its hook or its session will see the
        // new revision. Release the lock before waking workers or waiting.
        let hook = {
            let hook = self.output_shutdown.lock();
            if self.enabled() == on {
                return (false, hook.clone());
            }
            self.revision.fetch_add(1, Relaxed);
            hook.clone()
        };
        *self.error.lock() = None;
        if let Some(thread) = self.worker.lock().as_ref() {
            thread.unpark();
        }
        (true, hook)
    }

    #[cfg(all(test, feature = "rmx-hid"))]
    pub(super) fn test_session(self: &Arc<Self>) -> Session<'_> {
        self.set(true);
        Session(self, self.revision.load(Relaxed))
    }
}

pub(super) struct Session<'a>(&'a Arc<Control>, u64);

impl Session<'_> {
    pub(super) fn active(&self) -> bool {
        self.0.revision.load(Relaxed) == self.1
    }

    #[cfg(feature = "rmx-hid")]
    pub(super) fn output_busy(&self) -> bool {
        self.0.output_shutdown.lock().is_some()
    }

    #[cfg(feature = "rmx-hid")]
    pub(super) fn claim_output(
        &self,
        hook: Arc<dyn OutputShutdown>,
    ) -> Result<OutputLease, String> {
        let mut slot = self.0.output_shutdown.lock();
        if !self.active() {
            return Err("the reader session ended".into());
        }
        if slot.is_some() {
            return Err("the previous lamp writer is still stopping".into());
        }
        *slot = Some(hook);
        Ok(OutputLease(self.0.clone()))
    }
}

/// Owned by the writer thread. Dropping a timed-out reader cannot free its slot.
#[cfg(feature = "rmx-hid")]
pub(super) struct OutputLease(Arc<Control>);

#[cfg(feature = "rmx-hid")]
impl Drop for OutputLease {
    fn drop(&mut self) {
        *self.0.output_shutdown.lock() = None;
    }
}

impl Hub {
    /// Publish both banks together. One byte per button, with zero for factory FX.
    #[cfg(feature = "x1-usb")]
    pub(super) fn x1_layout(&self) -> [[super::X1Button; 4]; 2] {
        use super::X1Button::*;
        let bytes = self.x1_shift.load(Relaxed).to_le_bytes();
        std::array::from_fn(|deck| {
            std::array::from_fn(|slot| {
                [Fx, Vocal, Inst, Drums, Bass, Off][bytes[deck * 4 + slot] as usize]
            })
        })
    }

    #[cfg(feature = "rmx-hid")]
    pub(crate) fn rmx_status(&self) -> String {
        self.rmx.status(
            self.devices
                .lock()
                .iter()
                .any(|d| super::rmx_hid::is_device(d)),
        )
    }

    #[cfg(feature = "x1-usb")]
    pub(crate) fn x1_status(&self) -> String {
        self.x1.status(
            self.devices
                .lock()
                .iter()
                .any(|d| super::x1_usb::is_device(d)),
        )
    }

    /// At quit: stop the Rmx reader and give its lamps up to `timeout` for a final all-off
    /// report. True when there was nothing to darken or the report was attempted in time.
    pub(crate) fn shutdown_direct(&self, timeout: std::time::Duration) -> bool {
        #[cfg(feature = "rmx-hid")]
        {
            let (_, hook) = self.rmx.set_with_hook(false);
            if let Some(hook) = hook {
                return hook.shutdown(timeout);
            }
        }
        let _ = timeout;
        true
    }

    pub(crate) fn configure_direct(self: &Arc<Self>, prefs: &super::MidiPrefs) {
        // Scripted runs and diagnostics own only their designated input.
        if self.only.lock().is_some() {
            return;
        }
        #[cfg(feature = "rmx-hid")]
        if self.rmx.set(prefs.rmx_hid || super::rmx_hid::requested()) {
            self.retry_midi_ports();
            if self.rmx.enabled() {
                super::rmx_hid::start(self);
            }
        }
        #[cfg(feature = "x1-usb")]
        {
            let bytes = std::array::from_fn(|i| prefs.x1_shift[i / 4][i % 4] as u8);
            self.x1_shift.store(u64::from_le_bytes(bytes), Relaxed);
            self.x1_browse.store(prefs.x1_browse as u8, Relaxed);
            if self.x1.set(prefs.x1_usb || super::x1_usb::requested()) && self.x1.enabled() {
                super::x1_usb::start(self);
            }
        }
    }
}

pub(super) fn start<T>(
    hub: &Arc<Hub>,
    control: &Arc<Control>,
    thread_name: &'static str,
    label: &'static str,
    open: fn() -> anyhow::Result<T>,
    run: fn(&Weak<Hub>, T, &Session<'_>) -> anyhow::Result<()>,
) where
    T: 'static,
{
    let mut worker = control.worker.lock();
    if worker.is_some() {
        return;
    }
    let state = control.clone();
    let hub = Arc::downgrade(hub);
    let result = std::thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            crate::live_env::raise_control_priority();
            let mut last_error = String::new();
            let mut retry = Retry::default();
            while hub.strong_count() != 0 {
                let session = Session(&state, state.revision.load(Relaxed));
                if session.1 % 2 == 0 {
                    retry.connected();
                    std::thread::park_timeout(std::time::Duration::from_secs(1));
                    continue;
                }
                let result = open().and_then(|handle| {
                    if !session.active() {
                        return Ok(());
                    }
                    retry.connected();
                    *state.error.lock() = None;
                    run(&hub, handle, &session)
                });
                if !session.active() {
                    continue;
                }
                match result {
                    Ok(()) => last_error.clear(),
                    Err(error) => {
                        let detail = format!("{error:#}");
                        *state.error.lock() = Some(detail.clone());
                        if detail != last_error {
                            warn(label, &detail);
                            last_error = detail;
                        }
                    }
                }
                if hub.strong_count() != 0 {
                    std::thread::park_timeout(retry.delay());
                }
            }
        });
    match result {
        Ok(handle) => *worker = Some(handle.thread().clone()),
        Err(error) => {
            let detail = format!("Could not start reader: {error}");
            warn(label, &detail);
            *control.error.lock() = Some(detail);
        }
    }
}

fn warn(label: &str, detail: &str) {
    eprintln!("{label}: {detail}");
    crate::applog::try_info(format!("{label}: reader error: {detail}"));
}

fn notify(hub: &Hub, removed: Vec<String>) {
    let paused = hub.paused_input_names.lock().clone();
    hub.deliver_ui(UiEvent::Ports { removed, paused }, wake::Priority::Urgent);
}

/// Release held controls on all exits, including a read error or early return.
pub(super) struct Registration<'a> {
    hub: &'a Weak<Hub>,
    device: &'a Arc<Device>,
    label: &'static str,
}

impl<'a> Registration<'a> {
    pub(super) fn new(hub: &'a Weak<Hub>, device: &'a Arc<Device>, label: &'static str) -> Self {
        if let Some(hub) = hub.upgrade() {
            hub.devices.lock().push(device.clone());
            notify(&hub, Vec::new());
            crate::applog::try_info(format!("{label}: connected"));
        }
        Self { hub, device, label }
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.device.alive.store(false, Relaxed);
        if let Some(hub) = self.hub.upgrade() {
            hub.devices
                .lock()
                .retain(|dev| !Arc::ptr_eq(dev, self.device));
            hub.release_device(self.device);
            notify(&hub, vec![self.device.name.clone()]);
        }
        eprintln!("{}: disconnected", self.label);
        crate::applog::try_info(format!("{}: disconnected", self.label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_settings_are_opt_in_persist_and_cannot_open_a_scripted_session() {
        use super::super::X1Button::*;
        let mut prefs: super::super::MidiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!prefs.rmx_hid && !prefs.x1_usb);
        assert_eq!(prefs.x1_shift, [[Fx; 4]; 2]);
        prefs.x1_shift = [[Vocal, Inst, Drums, Bass], [Off, Bass, Fx, Drums]];
        assert_eq!(prefs.x1_browse, super::super::X1Browse::Selected);
        prefs.x1_browse = super::super::X1Browse::ShiftSide;
        prefs.rmx_hid = true;
        prefs.x1_usb = true;
        let saved = serde_json::to_vec(&prefs).unwrap();
        let restored = serde_json::from_slice(&saved).unwrap();
        assert_eq!(prefs, restored);
        assert!(super::super::direct_requested(&restored));
        let (hub, _) = Hub::new(Default::default(), Default::default(), false);
        *hub.only.lock() = Some(Vec::new());
        hub.configure_direct(&restored);
        #[cfg(feature = "rmx-hid")]
        assert!(!hub.rmx.enabled());
        #[cfg(feature = "x1-usb")]
        assert!(!hub.x1.enabled());
    }

    #[cfg(feature = "x1-usb")]
    #[test]
    fn x1_browse_targets_the_selected_or_physical_channel_and_keeps_fast_turns() {
        use crate::midi::{
            apply_pending, registry, snapshot, tests, x1_usb, Act, MidiPrefs, UiEvent, X1Browse,
        };
        const TEST: &str = "midi::direct_reader::tests::x1_browse_targets_the_selected_or_physical_channel_and_keeps_fast_turns";
        let Some((mut app, hub)) = tests::isolated_performance(TEST) else {
            return;
        };
        let dev = x1_usb::mapped_device().unwrap();
        hub.devices.lock().push(dev.clone());
        app.px.mix[0].fader = 0.4;
        app.px.mix[1].fader = 0.6;
        *hub.snap.lock() = snapshot(&app);
        let turn = |cc, steps: i8| {
            hub.input_message(&dev, [0xb0, cc, steps as u8 & 0x7f], 0.0, 0, 0);
        };
        let shift_turn = |cc, steps: i8| {
            hub.input_message(&dev, [0xb1, cc, steps as u8 & 0x7f], 0.0, 0, 0);
        };
        let choose = |x1_browse| {
            hub.configure_direct(&MidiPrefs {
                x1_browse,
                ..Default::default()
            })
        };
        let level = |deck: usize, want| {
            let gain = crate::mixer::channel_fader_gain(want, hub.snap.lock().curve);
            assert!((hub.decks[deck].lock().ch_fader - gain).abs() < 1e-5);
        };
        let queue = app.midi.rx.as_ref().unwrap().clone();
        let master = hub.decks[0].lock().volume;
        // Report byte 7 belongs to the LOOP encoders. Neither layer should
        // be converted to a fader or browser step by the new default.
        for (cc, side) in [(0x32, 1), (0x33, 2)] {
            turn(cc, 1);
            shift_turn(cc, -1);
            for expected in [Act::LoopSize, Act::LoopMoveRot] {
                assert!(
                    matches!(queue.try_recv(), Ok(UiEvent::Control { tag, deck, .. })
                    if deck == side && registry().get(tag).unwrap().act == expected)
                );
            }
        }
        shift_turn(0x30, 2);
        assert!(
            matches!(queue.try_recv(), Ok(UiEvent::Control { tag, val: super::super::Val::Rel(2), .. })
            if registry().get(tag).unwrap().act == Act::Browse)
        );
        hub.snap.lock().active = 1;
        turn(0x30, 4);
        turn(0x31, -1);
        level(1, 0.66);
        hub.snap.lock().active = 0;
        turn(0x31, -5);
        level(0, 0.3);
        apply_pending(&mut app, &hub);
        assert!((app.px.mix[0].fader - 0.3).abs() < 1e-5);
        assert!((app.px.mix[1].fader - 0.66).abs() < 1e-5);
        choose(X1Browse::Side);
        turn(0x31, -2);
        level(1, 0.62);
        for _ in 0..10 {
            turn(0x30, 7);
            turn(0x31, -7);
        }
        level(0, 1.0);
        level(1, 0.0);
        turn(0x30, -1);
        turn(0x31, 1);
        level(0, 0.98);
        level(1, 0.02);
        apply_pending(&mut app, &hub);
        assert_eq!(hub.decks[0].lock().volume, master);
        hub.routing.lock().external_mixer = true;
        turn(0x30, -3);
        level(0, 0.98);
        assert!(queue.is_empty());
        hub.routing.lock().external_mixer = false;
        choose(X1Browse::ShiftSelected);
        turn(0x30, 1);
        assert!(matches!(queue.try_recv(), Ok(UiEvent::Control { tag, .. })
            if registry().get(tag).unwrap().act == Act::Browse));
        shift_turn(0x31, -2);
        level(0, 0.94);
        choose(X1Browse::ShiftSide);
        shift_turn(0x31, 2);
        level(1, 0.06);
        apply_pending(&mut app, &hub);
        choose(X1Browse::Beat);
        shift_turn(0x30, 1);
        assert!(matches!(queue.try_recv(), Ok(UiEvent::Control { tag, .. })
            if registry().get(tag).unwrap().act == Act::FxUnitBeatRot(0)));
        level(0, 0.94);
    }

    #[cfg(feature = "x1-usb")]
    #[test]
    fn x1_mutes_the_selected_source_even_when_all_four_share_one_frequency() {
        use crate::{audio, midi::x1_usb, stems::Stems};
        let (hub, _events) = Hub::new(Default::default(), Default::default(), true);
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 2;
        let dev = x1_usb::mapped_device().unwrap();
        // All parts occupy the same frequency band with distinct amplitudes and phases.
        // A frequency cut cannot give the original mix minus just one of these signals.
        let sample = |src: usize, i: usize| {
            let phase = (i % 100) as f32 * std::f32::consts::TAU / 100.0;
            (phase + src as f32 * 0.7).sin() * (src + 1) as f32 * 0.04
        };
        let len = 8192;
        let mix = |i| (0..4).map(|src| sample(src, i)).sum::<f32>();
        let mut data = Vec::with_capacity(8 * len);
        for channel in 0..8 {
            data.extend((0..len).map(|i| sample(channel / 2, i)));
        }
        {
            let mut s = hub.decks[0].lock();
            s.audio = Some(Arc::new(audio::Decoded {
                sr: 44100,
                samples: (0..len).flat_map(|i| [mix(i); 2]).collect(),
                raw_frames: len,
                damaged: 0,
                truncated: false,
            }));
            s.stems = Some(Arc::new(Stems { len, data }));
            s.playing = true;
            s.volume = 1.0;
            s.gain = 1.0;
        }
        let render = || {
            let mut out = [0.0; 1024];
            audio::render_deck(&mut hub.decks[0].lock(), &mut out, 2, 44100);
            out
        };
        render();
        let mut start = 512;
        for (cc, source) in [(0x1d, 3), (0x1e, 2), (0x1f, 0), (0x20, 1)] {
            for muted in [true, false] {
                for value in [127, 0] {
                    hub.input_message(&dev, [0xb4, cc, value], 0.0, 0, 0);
                }
                let out = render();
                for (i, stereo) in out.chunks_exact(2).enumerate().skip(200) {
                    let n = start + i;
                    let want = mix(n) - if muted { sample(source, n) } else { 0.0 };
                    assert!(
                        stereo.iter().all(|x| (*x - want).abs() < 1e-4),
                        "source {source} muted={muted} frame {n}: {stereo:?} vs {want}"
                    );
                }
                start += 512;
            }
        }
    }

    #[cfg(feature = "x1-usb")]
    #[test]
    fn x1_mutes_one_source_on_the_worker_and_never_replays_it_on_the_next_frame() {
        use crate::midi::{apply_pending, hidden_replay_tests, tests, x1_usb};
        const TEST: &str = "midi::direct_reader::tests::x1_mutes_one_source_on_the_worker_and_never_replays_it_on_the_next_frame";
        let Some((mut app, hub)) = tests::isolated_performance(TEST) else {
            return;
        };
        hidden_replay_tests::two_playing_decks(&mut app, &hub);
        app.prefs.stem_solo = true;
        app.prefs.stem_parts = 3;
        hub.routing.lock().external_mixer = true;
        let dev = x1_usb::mapped_device().unwrap();
        // A MIDI port can have the same display name. Deferred USB presses must
        // still use the direct reader's independent mute semantics.
        hub.devices.lock().push(Device::mapped(
            &dev.name,
            "other-midi".into(),
            super::super::MidiMap::new(&dev.name),
            false,
            None,
        ));
        hub.devices.lock().push(dev.clone());
        let stems = Arc::new(crate::stems::Stems {
            len: 16,
            data: vec![0.0; 128],
        });
        for (n, deck) in hub.decks[..2].iter().enumerate() {
            let mut state = deck.lock();
            state.playing = n == 0;
            state.stem_on = [true; 4];
            state.stems = Some(stems.clone());
        }
        apply_pending(&mut app, &hub);
        for (deck, first) in [(0, 0x1d), (1, 0x21)] {
            for (slot, source) in [3, 2, 0, 1].into_iter().enumerate() {
                let cc = first + slot as u8;
                for audible in [false, true] {
                    let mut expected = [true; 4];
                    expected[source] = audible;
                    for value in [127, 0] {
                        hub.input_message(&dev, [0xb4, cc, value], 0.0, 0, 0);
                        assert_eq!(hub.decks[deck].lock().stem_on, expected);
                        assert_eq!(hub.decks[1 - deck].lock().stem_on, [true; 4]);
                    }
                    apply_pending(&mut app, &hub);
                    assert_eq!(hub.decks[deck].lock().stem_on, expected);
                }
            }
        }
        // Defer a press while a previous action owns the deck. The UI fallback must
        // still mute only INST, even with SOLO enabled and the three-part strip shown.
        hub.routing.lock().input_hold[0] = u64::MAX;
        hub.input_message(&dev, [0xb4, 0x1e, 127], 1.0, 0, 0);
        assert_eq!(hub.decks[0].lock().stem_on, [true; 4]);
        apply_pending(&mut app, &hub);
        assert_eq!(hub.decks[0].lock().stem_on, [true, true, false, true]);
        assert!(app.prefs.stem_solo);
        assert_eq!(app.prefs.stem_parts, 3);
    }

    #[cfg(feature = "x1-usb")]
    #[test]
    fn x1_layout_can_be_prepared_offline_and_restored_without_restarting_the_reader() {
        use super::super::{MidiPrefs, X1Button::*};
        let (hub, _) = Hub::new(Default::default(), Default::default(), true);
        let prefs: MidiPrefs = serde_json::from_str(
            r#"{"x1_shift":[["Vocal","Inst","Drums","Bass"],["Off","Drums","Fx","Future"]]}"#,
        )
        .unwrap();
        assert_eq!(hub.x1_layout(), [[Fx; 4]; 2]);
        let revision = hub.x1.revision.load(Relaxed);
        hub.configure_direct(&prefs);
        assert_eq!(
            hub.x1_layout(),
            [[Vocal, Inst, Drums, Bass], [Off, Drums, Fx, Off]]
        );
        hub.configure_direct(&MidiPrefs::default());
        assert_eq!(hub.x1_layout(), [[Fx; 4]; 2]);
        assert_eq!(hub.x1.revision.load(Relaxed), revision);
    }

    #[cfg(feature = "rmx-hid")]
    #[test]
    fn quitting_turns_the_rmx_reader_off_and_bounds_the_lamp_hook() {
        use std::time::Duration;
        struct Hook(Mutex<Option<Duration>>, bool);
        impl OutputShutdown for Hook {
            fn shutdown(&self, timeout: Duration) -> bool {
                *self.0.lock() = Some(timeout);
                self.1
            }
        }
        let (hub, _) = Hub::new(Default::default(), Default::default(), false);
        assert!(
            hub.shutdown_direct(Duration::from_millis(100)),
            "nothing to darken"
        );
        assert!(hub.rmx.set(true));
        let late = Arc::new(Hook(Mutex::new(None), false));
        *hub.rmx.output_shutdown.lock() = Some(late.clone());
        std::thread::scope(|scope| {
            // Stop set(false) between publishing the revision and waking the worker.
            // A reader returning from a read can already observe that revision.
            let worker = hub.rmx.worker.lock();
            let quit = scope.spawn(|| hub.shutdown_direct(Duration::from_millis(100)));
            let start = std::time::Instant::now();
            while hub.rmx.enabled() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "reader still enabled"
                );
                std::thread::yield_now();
            }
            // Simulate the writer releasing its hook before set_with_hook returns.
            *hub.rmx
                .output_shutdown
                .try_lock_for(Duration::from_secs(5))
                .expect("shutdown must release the hook lock before stopping the reader") = None;
            drop(worker);
            assert!(!quit.join().unwrap(), "the lamps did not answer in time");
        });
        assert!(!hub.rmx.enabled(), "the reader is told to stop");
        assert_eq!(*late.0.lock(), Some(Duration::from_millis(100)));
        let prompt = Arc::new(Hook(Mutex::new(None), true));
        *hub.rmx.output_shutdown.lock() = Some(prompt.clone());
        assert!(hub.shutdown_direct(Duration::from_millis(80)));
        assert_eq!(*prompt.0.lock(), Some(Duration::from_millis(80)));
    }

    #[test]
    fn turning_a_reader_off_releases_the_port_and_invalidates_old_sessions() {
        use std::time::Duration;
        let (hub, rx) = Hub::new(Default::default(), Default::default(), false);
        let control = Arc::new(Control::default());
        assert!(control.set(true));
        let session = Session(&control, control.revision.load(Relaxed));
        start(
            &hub,
            &control,
            "mock-reader",
            "Test",
            || Ok(()),
            |weak, _, session| {
                let port = Device::mapped(
                    "Test",
                    "test".into(),
                    super::super::MidiMap::new("Test"),
                    false,
                    None,
                );
                let _registered = Registration::new(weak, &port, "Test");
                while session.active() && weak.strong_count() != 0 {
                    std::thread::park_timeout(Duration::from_millis(20));
                }
                Ok(())
            },
        );
        let wait = Duration::from_secs(5);
        assert!(matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { .. })));
        let port = hub.device("Test").unwrap();
        assert!(control.set(false));
        assert!(
            matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { removed, .. }) if removed == ["Test"])
        );
        assert!(!port.alive.load(Relaxed));
        assert!(hub.devices.lock().is_empty());
        assert!(control.set(true));
        assert!(!session.active());
        assert!(matches!(rx.recv_timeout(wait), Ok(UiEvent::Ports { .. })));
        assert!(control.set(false));
    }

    #[test]
    fn direct_registration_cleans_up_only_its_own_port_and_keeps_paused_inputs() {
        let (hub, events) = Hub::new(Default::default(), Default::default(), true);
        let weak = Arc::downgrade(&hub);
        let device = || {
            Device::mapped(
                "Direct",
                "test".into(),
                super::super::MidiMap::new("Direct"),
                false,
                None,
            )
        };
        let first = device();
        let second = device();
        hub.devices.lock().push(first.clone());
        hub.paused_input_names.lock().push("Paused".into());
        {
            let _port = Registration::new(&weak, &second, "Test");
            assert_eq!(hub.devices.lock().len(), 2);
            assert!(
                matches!(events.try_recv(), Ok(UiEvent::Ports { removed, paused })
                if removed.is_empty() && paused == ["Paused"])
            );
        }
        assert!(first.alive.load(Relaxed));
        assert!(!second.alive.load(Relaxed));
        let devices = hub.devices.lock();
        assert_eq!(devices.len(), 1);
        assert!(Arc::ptr_eq(&devices[0], &first));
        assert!(
            matches!(events.try_recv(), Ok(UiEvent::Ports { removed, paused })
            if removed == ["Direct"] && paused == ["Paused"])
        );
    }
}
