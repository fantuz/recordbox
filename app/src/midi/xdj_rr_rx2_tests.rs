//! Synthetic imports exercise both native header spellings and the physical output queue.
use super::*;

fn mapping(header: &str, test_note: u8, jog: bool) -> String {
    let mut csv = format!("@file,1,{header}\n");
    csv.push_str(&format!(
        "PlayPause,Test transport,Button,90{test_note:02X},0,1,2,3,,,,,,Fast,\n"
    ));
    csv.push_str("TimeMode4,Shared clock,Button,900E,,,,,,,,,,,\nAutoCue4,Shared Auto Cue,Button,900F,,,,,,,,,,,\n");
    csv.push_str("Load,Load,Button,9051,0,1,2,3,,,,,,,\n");
    csv.push_str("LoadedIndicator,Load event,Indicator,,,,,,,9B00,9B01,9B02,9B03,,\n");
    if jog {
        csv.push_str("JogPlayPauseIndicatorShort,Deck positions,JogIndicator,,,,,,,BB00,BB01,BB02,BB03,Min=1;Max=72,\n");
        csv.push_str("JogIndicatorInterval,,Parameter,FFF1,,,,,,,,,,Value=12,\n");
    }
    csv
}

#[test]
fn shared_time_and_auto_cue_buttons_synchronize_deck_settings() {
    const TEST: &str =
        "midi::xdj_rr_rx2_tests::shared_time_and_auto_cue_buttons_synchronize_deck_settings";
    if std::env::var_os("RECORDBOX_XDJ_SHARED_CLOCK_TEST").is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env("RECORDBOX_XDJ_SHARED_CLOCK_TEST", "1")
            .env("PREPDECK_DATA", tmp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    app.prefs.app_mode = 1;
    app.prefs.perf_four = true;
    app.prefs.deck.player_time_mode = [0, 1, 0, 1];
    app.prefs.rb.auto_cue_deck = [true, false, true, false];
    let dir = tempfile::tempdir().unwrap();
    let (hub, events) = new_hub(dir.path());
    app.midi.rx = Some(events);
    let port = "Pioneer DJ XDJ-RR MIDI";
    let source = mapping("Pioneer DJ XDJ-RR", 0x55, false);
    let map = MidiMap::load(port, Some(source.as_bytes()), None).unwrap();
    let device = Device::mapped(port, port.into(), map, true, None);
    hub.devices.lock().push(device.clone());
    hub.snap.lock().count = 4;
    hub.routing.lock().performance = true;
    for (note, times, cues) in [
        (0x0e, [1; 4], [true, false, true, false]),
        (0x0f, [1; 4], [false; 4]),
        (0x0e, [0; 4], [false; 4]),
        (0x0f, [0; 4], [true; 4]),
    ] {
        hub.input_message(&device, [0x90, note, 127], 0.0, 0, 0);
        hub.input_message(&device, [0x80, note, 45], 0.0, 0, 0);
        apply_pending(&mut app, &hub);
        assert_eq!(app.prefs.deck.player_time_mode, times);
        assert_eq!(
            std::array::from_fn(|i| crate::prefs_bridge::auto_cue_on(&app, i as u8)),
            cues
        );
    }
    let file = dir.path().join("test-double.wav");
    crate::demo::write_wav(&file, 8000, &vec![0.25; 64000]).unwrap();
    let path = file.to_str().unwrap();
    let id = app
        .db
        .insert_track(&crate::model::Track {
            title: "Clock test".into(),
            path: path.into(),
            duration: 4.0,
            ..Default::default()
        })
        .unwrap();
    app.reload_tracks();
    // Keep the test's audio device closed, then exercise the normal playback policy.
    app.deck_options.disable_play = false;
    let decoded = Arc::new(crate::audio::decode_file(path).unwrap());
    app.deck_of_mut(1).track = Some(id);
    app.deck_of_mut(1).audio = Some(decoded.clone());
    {
        let mut source = app.player.decks[1].lock();
        source.audio = Some(decoded);
        source.pos = 6512.0;
        source.playing = true;
    }
    app.anchor_id = None;
    let load = |app: &mut App| {
        hub.input_message(&device, [0x90, 0x51, 127], 0.0, 0, 0);
        hub.input_message(&device, [0x90, 0x51, 0], 0.0, 0, 0);
        apply_pending(app, &hub);
    };
    load(&mut app);
    assert!(app.midi.pending_double.is_none() && app.deck.track.is_none());
    load(&mut app);
    assert_eq!(app.midi.pending_double, Some((0, 1)));
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.midi.pending_double.is_some() && Instant::now() < deadline {
        app.poll_load();
        app.poll_decks();
        finish_double(&mut app);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(app.midi.pending_double.is_none());
    assert_eq!(app.deck.track, Some(id));
    let target = app.player.decks[0].lock();
    assert!(target.playing);
    assert_eq!(target.pos, 6512.0);
}

fn new_hub(dir: &Path) -> (Arc<Hub>, crossbeam_channel::Receiver<UiEvent>) {
    Hub::new(
        std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default()))),
        dir.to_owned(),
        true,
    )
}

fn audio() -> Arc<crate::audio::Decoded> {
    Arc::new(crate::audio::Decoded {
        sr: 1000,
        raw_frames: 2000,
        samples: vec![0.25; 4000],
        damaged: 0,
        truncated: false,
    })
}

fn packets(dev: &Device) -> Vec<[u8; 3]> {
    let mut port = dev.out.lock();
    std::iter::from_fn(|| port.queue.pop()).collect()
}

#[test]
fn paired_factory_files_and_native_deltas_resolve_through_the_hub() {
    for model in ["XDJ-RR", "XDJ-RX2"] {
        let dir = tempfile::tempdir().unwrap();
        let factory = dir.path().join("factory");
        let native = dir.path().join("native");
        std::fs::create_dir(&factory).unwrap();
        std::fs::create_dir(&native).unwrap();
        let (mut hub, _) = new_hub(dir.path());
        let setup = Arc::get_mut(&mut hub).unwrap();
        setup.factory_dirs = vec![factory.clone()];
        setup.native_user_dirs = vec![native.clone()];
        let primary = format!("Pioneer DJ {model}");
        let alternate = format!("{primary} MIDI");
        let alt_path = factory.join(crate::midi_csv::mapping_name(&alternate));
        let plain_path = factory.join(crate::midi_csv::mapping_name(&primary));
        std::fs::write(&alt_path, mapping(&alternate, 0x55, model == "XDJ-RX2")).unwrap();
        for port in [
            &primary,
            &alternate,
            &format!("MIDIIN ({primary})"),
            &format!("{model}:MIDI 1 24:0"),
        ] {
            let (map, source) = hub.load_map_source(port);
            assert_eq!(
                source.factory.as_deref(),
                Some(alt_path.as_path()),
                "{port}"
            );
            assert_eq!(map.input_at(0x9355).unwrap().name, "PlayPause");
        }
        for wrong in [
            format!("MIDIIN2 ({primary})"),
            format!("{model}:MIDI 2 24:1"),
            "MIDIIN (XDJ-RX3)".into(),
        ] {
            assert!(hub.load_map_source(&wrong).1.factory.is_none(), "{wrong}");
        }
        // Exact filenames take precedence even if two independently edited files differ.
        std::fs::write(&plain_path, mapping(&primary, 0x56, false)).unwrap();
        assert_eq!(hub.load_map_source(&primary).1.factory, Some(plain_path));
        assert_eq!(hub.load_map_source(&alternate).1.factory, Some(alt_path));
        let delta = native.join(crate::midi_csv::mapping_name(&alternate));
        std::fs::write(&delta, mapping(&alternate, 0x57, false)).unwrap();
        let (map, source) = hub.load_map_source(&primary);
        assert_eq!(source.user, Some((delta, true)));
        assert_eq!(map.input_at(0x9157).unwrap().name, "PlayPause");
        assert!(!hub.user_file(&primary).exists());
    }
}

#[test]
fn both_models_route_play_and_retrigger_load_and_rx2_drives_its_short_jog_ring() {
    for (model, has_jog) in [("XDJ-RR", false), ("XDJ-RX2", true)] {
        let tmp = tempfile::tempdir().unwrap();
        let (hub, _) = new_hub(tmp.path());
        let port = format!("MIDIIN (Pioneer DJ {model} MIDI)");
        let csv = mapping(&format!("Pioneer DJ {model}"), 0, has_jog);
        assert!(crate::midi_csv::validate_import(&port, csv.as_bytes()).is_ok());
        let map = MidiMap::load(&port, Some(csv.as_bytes()), None).unwrap();
        assert_eq!(map.rejected, 0);
        let dev = Device::mapped(&port, port.clone(), map, true, None);
        dev.seed_output(ports::Endpoint {
            name: port,
            id: "test".into(),
        });
        hub.devices.lock().push(dev.clone());
        hub.snap.lock().count = 4;
        hub.routing.lock().performance = true;
        hub.engine_outputs();
        packets(&dev);
        let n = 1;
        let decoded = audio();
        hub.decks[n].lock().audio = Some(decoded.clone());
        hub.input_message(&dev, [0x91, 0, 127], 0.0, 0, 0);
        assert!(hub.decks[n].lock().playing);
        assert!(!hub.decks[0].lock().playing);
        let start = Instant::now();
        let state = |a: &Arc<crate::audio::Decoded>| feedback::Deck {
            audio: Some(Arc::downgrade(a)),
            loaded: true,
            ..Default::default()
        };
        dev.load_illumination(2, true, &state(&decoded), start);
        assert_eq!(packets(&dev), [[0x9b, 1, 127]]);
        let replacement = audio();
        dev.load_illumination(
            2,
            true,
            &state(&replacement),
            start + Duration::from_millis(20),
        );
        assert_eq!(packets(&dev), [[0x9b, 1, 0]]);
        dev.load_illumination(
            2,
            true,
            &state(&replacement),
            start + Duration::from_millis(80),
        );
        assert_eq!(packets(&dev), [[0x9b, 1, 127]]);
        dev.load_illumination(
            2,
            true,
            &state(&replacement),
            start + Duration::from_millis(240),
        );
        assert_eq!(packets(&dev), [[0x9b, 1, 0]]);
        if has_jog {
            let row = dev.map.lock().outputs_at(0xbb01).pop().unwrap();
            assert_eq!(dev.named.lock().jog_interval, Duration::from_millis(12));
            for (angle, position) in [(0, 1), (4, 1), (5, 2), (150, 31), (359, 72)] {
                dev.set_named("JogPlayPauseIndicatorShort", 2, |e| {
                    dev.feedback.jog(e, Some(angle))
                });
                assert_eq!(dev.feedback.jog(&row, Some(angle)), position);
                if angle != 4 {
                    assert_eq!(packets(&dev), [[0xbb, 1, position as u8]]);
                } else {
                    assert!(packets(&dev).is_empty());
                }
            }
            dev.set_named("JogPlayPauseIndicatorShort", 2, |e| {
                dev.feedback.jog(e, None)
            });
            assert_eq!(packets(&dev), [[0xbb, 1, 0]]);
        }
    }
}

#[test]
fn compact_ddj_native_lamps_follow_load_events_and_real_loop_state() {
    for model in ["DDJ-200", "DDJ-400"] {
        let port = format!("MIDIIN ({model})");
        let mut csv =
            format!("@file,1,{model}\nLoadedIndicator,Load,Indicator,,,,,,,9F00,9F01,,,,\n");
        if model == "DDJ-400" {
            csv.push_str("GetLoopActive,Loop,Indicator,,,,,,,9F04,9F05,,,,\n");
        }
        let map = MidiMap::load(&port, None, Some(csv.as_bytes())).unwrap();
        let (hub, _events) = new_hub(Path::new(""));
        let device = Device::mapped(&port, port.clone(), map, true, None);
        device.seed_output(ports::Endpoint {
            name: port,
            id: model.into(),
        });
        hub.devices.lock().push(device.clone());
        hub.routing.lock().performance = true;
        hub.engine_outputs();
        packets(&device);
        let track = audio();
        hub.decks[1].lock().audio = Some(track.clone());
        hub.engine_outputs();
        assert_eq!(packets(&device), [[0x9f, 1, 127]], "{model}");
        let state = feedback::Deck {
            loaded: true,
            audio: Some(Arc::downgrade(&track)),
            ..Default::default()
        };
        device.load_illumination(2, true, &state, Instant::now() + Duration::from_secs(1));
        assert_eq!(packets(&device), [[0x9f, 1, 0]], "{model}");
        hub.decks[1].lock().loop_range = Some((0.5, 1.0));
        hub.engine_outputs();
        let lit = packets(&device);
        if model == "DDJ-400" {
            assert_eq!(lit, [[0x9f, 5, 127]]);
            hub.decks[1].lock().loop_range = None;
            hub.engine_outputs();
            assert_eq!(packets(&device), [[0x9f, 5, 0]]);
        } else {
            assert!(lit.is_empty());
        }
    }
}
