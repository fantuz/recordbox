use super::*;

#[test]
fn each_deck_publishes_pending_mixer_settings_and_jog_together() {
    const CHILD: &str = "RECORDBOX_MIDI_DECK_PUSH_FIXTURE";
    const TEST: &str =
        "midi::tempo_tests::each_deck_publishes_pending_mixer_settings_and_jog_together";
    if std::env::var_os(CHILD).is_none() {
        let profile = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .env("PREPDECK_DATA", profile.path())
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
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    app.prefs.app_mode = 1;
    app.prefs.deck.headroom = 2;
    app.px.mix[0].assign = 1;
    app.px.mix[0].eq = [0.5; 3];
    app.px.mix[0].stem_iso = [0.5; 3];
    app.px.mix[1].assign = 2;
    let (hub, _events) = Hub::new(app.player.decks.clone(), PathBuf::new(), true);
    app.midi.hub = Some(hub.clone());
    *hub.snap.lock() = snapshot(&app);
    app.push_deck_controls();
    let write_pending = |n, param, value| {
        let _route = hub.routing.lock();
        let seq = hub.seq.fetch_add(1, Relaxed);
        assert!(hub.set_pending_param(n, param, value, seq));
    };
    write_pending(0, Param::ChFader, 0.21);
    write_pending(0, Param::Trim, 0.68);
    let trim = crate::mixer::trim_gain(0.68) * crate::deck::headroom_gain(2);
    assert_eq!(hub.decks[0].lock().trim, trim);
    write_pending(0, Param::Eq(2), 0.79);
    write_pending(0, Param::CrossFader, 0.33);
    write_pending(0, Param::Tempo, 0.08);
    hub.jog_out(0, JogOut::Bend(0.03), JogInput::Idle);

    app.deck_of_mut(0).x.bend = 1;
    app.deck_of_mut(0).x.dk.jog_bend = 0.004;
    let ui_bend = crate::player_ext::BEND_AMOUNT + 0.004;
    let curve = app.prefs.ch_fader_curve;
    let (left, right) =
        crate::audio::performance_crossfader_gains(0.33, app.px.hardware_crossfader);
    let mut observed = Vec::new();
    app.push_deck_controls_observing(|app, n| {
        observed.push(n);
        let state = app.player.decks[usize::from(n)]
            .try_lock()
            .expect("audio can now take this deck");
        if n == 0 {
            assert_eq!(
                state.ch_fader,
                crate::mixer::channel_fader_gain(0.21, curve)
            );
            assert_eq!(state.trim, trim);
            assert_eq!(state.eq_pos, [0.5, 0.5, 0.79]);
            assert_eq!(state.fader, left);
            assert_eq!(state.tempo, 1.0 + f64::from(0.08_f32));
            assert_eq!(state.bend, ui_bend + 0.03);
            drop(state);
            // A worker can land a newer edit while the UI is still pushing the other deck.
            std::thread::scope(|scope| {
                scope
                    .spawn(|| write_pending(1, Param::ChFader, 0.15))
                    .join()
                    .unwrap();
            });
        } else if n == 1 {
            assert_eq!(state.fader, right);
            assert_eq!(
                state.ch_fader,
                crate::mixer::channel_fader_gain(0.15, curve)
            );
        }
    });
    assert_eq!(&observed[..2], [0, 1]);

    // Expiry keeps the new UI bend even before the worker receives a UI snapshot.
    hub.jog_out(0, JogOut::Bend(0.0), JogInput::Idle);
    assert_eq!(hub.decks[0].lock().bend, ui_bend);
    app.px.mix[0].stem_iso_on = true;
    app.push_deck_controls();
    let state = hub.decks[0].lock();
    assert_eq!(state.eq_pos, [0.5; 3]);
    assert_eq!(
        state.stem_iso, [1.0; 4],
        "the queued EQ move must stay on its original mixer lane"
    );
}

#[test]
fn pitch_faders_follow_deck_reset_master_and_range_across_queued_events() {
    // Isolate the library and controller settings from other tests and user profiles.
    const CHILD: &str = "RECORDBOX_TEMPO_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let profile = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "midi::tempo_tests::pitch_faders_follow_deck_reset_master_and_range_across_queued_events", "--nocapture"])
            .env(CHILD, "1").env("PREPDECK_DATA", profile.path()).output().unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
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
    app.prefs.perf_four = true;
    let (hub, rx) = Hub::new(app.player.decks.clone(), PathBuf::new(), true);
    let dev = Device::mapped(
        "Test faders",
        "port".into(),
        MidiMap::load("Test faders", None, None).unwrap(),
        false,
        None,
    );
    hub.devices.lock().push(dev.clone());
    hub.routing.lock().performance = true;
    app.midi.hub = Some(hub.clone());
    app.midi.rx = Some(rx);
    app.midi.started = true;
    let audio = Arc::new(crate::audio::Decoded {
        sr: 44100,
        samples: vec![0.0; 200],
        raw_frames: 100,
        damaged: 0,
        truncated: false,
    });
    for n in [0u8, 3] {
        app.deck_of_mut(n).audio = Some(audio.clone());
        app.deck_of_mut(n).track = Some(i64::from(n) + 1);
        hub.decks[usize::from(n)].lock().audio = Some(audio.clone());
    }
    let pitch = |entry, deck, v, fast| {
        let event = Event {
            entry,
            deck,
            val: Val::Abs {
                v,
                lo: 0,
                mid: 8192,
                hi: 16383,
            },
            fast,
            tag: registry().tag("TempoSlider"),
        };
        hub.dispatch(&mut hub.routing.lock(), &dev, event);
    };
    poll(&mut app);
    pitch(0, 1, 8192, true);
    pitch(0, 1, 12288, true);
    assert!(hub.decks[0].lock().tempo > 1.04); // worker leads the UI
                                               // Reset to the already-displayed zero while that newer hardware move is queued.
    app.tempo_reset();
    poll(&mut app);
    assert_eq!(
        (app.deck.x.tempo_adj, hub.decks[0].lock().tempo),
        (0.0, 1.0)
    );
    assert_eq!(hub.takeover_state(0).leds(), (true, false));
    pitch(0, 1, 11000, true);
    poll(&mut app);
    assert_eq!(app.deck.x.tempo_adj, 0.0);
    pitch(0, 1, 8192, true);
    poll(&mut app);
    assert_eq!(hub.takeover_state(0).state, 5);

    // Deck 4 is a sync follower. Becoming master by itself changes which fader can act.
    app.deck_of_mut(3).x.tempo_adj = 0.03;
    app.deck_of_mut(3).x.beat_sync = true;
    app.push_deck_controls();
    pitch(3, 4, 0, true);
    poll(&mut app);
    assert_eq!(
        (hub.takeover_state(3).state, hub.takeover_state(3).leds()),
        (2, (false, false))
    );
    app.with_deck(3, |a| a.set_master());
    assert_eq!(
        (hub.takeover_state(3).state, hub.takeover_state(3).leds()),
        (1, (false, true))
    );
    assert_eq!(hub.takeover_state(0).state, 5);

    // A synced +12% held when the selected range covers only +/-10%: one movement
    // widens deck 4 to +/-16% while preserving the actual tempo and deck 1's range.
    app.deck_of_mut(3).x.tempo_adj = 0.12;
    app.push_deck_controls();
    pitch(3, 4, 16383, true);
    poll(&mut app);
    assert_eq!(TempoTarget::read(&app, 3).range, 0.16);
    assert_eq!(TempoTarget::read(&app, 0).range, 0.10);
    assert_eq!(app.deck_of(3).x.tempo_adj, 0.12);
    assert_eq!(hub.takeover_state(3).leds(), (true, false));
    pitch(3, 4, 14335, false); // same result with a non-Fast mapping
    poll(&mut app);
    assert_eq!(hub.takeover_state(3).state, 5);
    assert!((hub.decks[3].lock().tempo - 1.12).abs() < 0.0001);

    // An unnumbered control belongs to the active deck at the instant of the packet.
    pitch(7, 0, 8192, true);
    pitch(7, 0, 12288, true);
    app.activate_deck(3);
    poll(&mut app);
    assert!(app.deck_of(0).x.tempo_adj > 0.04);
    assert!((app.deck_of(3).x.tempo_adj - 0.12).abs() < 0.0001);
    pitch(7, 0, 8192, true);
    poll(&mut app);
    assert_eq!(hub.takeover_state(3).leds(), (false, true));
    app.activate_deck(0);
    poll(&mut app);
    pitch(7, 0, 8192, true);
    poll(&mut app);
    assert_eq!(hub.takeover_state(0).leds(), (false, true));
    assert!(app.deck_of(0).x.tempo_adj > 0.04);

    // Two different non-Fast faders send on the same deck before a UI frame.
    // The stale centre packet must not give the other fader control at its end stop.
    app.tempo_reset();
    pitch(9, 1, 8192, false);
    pitch(10, 1, 16383, false);
    poll(&mut app);
    assert_eq!(app.deck.x.tempo_adj, 0.0);
    assert_eq!(hub.takeover_state(0).leds(), (true, false));
}
