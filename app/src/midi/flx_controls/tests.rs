use super::*;
use crate::midi::{apply_pending, leds, mapped_input_acts, mapped_output_acts, registry};
use crate::midi_csv::{self, CsvFile};
use crate::midi_map::MidiMap;

// A few independently written rows for the published deck 2 wires, including pad I.
const FLX10: &[u8] = b"@file,1,DDJ-FLX10\n\
PadMode1,,Button,,,911B,,,,,911B,,,,\n\
PAD9_PadMode1,,Pad,,,9908,,,,,9908,,,,\n\
PAD9_PadMode1+Shift,,Pad,,,9A08,,,,,9A08,,,,\n\
PageRight_PadMode1,,Button,,,912C,,,,,912C,,,,\n\
PadMode6,,Button,,,916B,,,,,916B,,,,\n\
PAD1_PadMode2,,Pad,,,9910,,,,,9910,,,,\n\
PadMode5,,Button,,,9169,,,,,9169,,,,\n\
PAD1_PadMode5,,Pad,,,9940,,,,,9940,,,,\n\
PAD5_PadMode5,,Pad,,,9944,,,,,9944,,,,\n\
PageRight_PadMode5,,Button,,,9130,,,,,9130,,,,\n\
PadMode8,,Button,,,916F,,,,,916F,,,,\n\
PAD1_PadMode8,,Pad,,,9970,,,,,9970,,,,\n\
PAD5_PadMode8,,Pad,,,9974,,,,,9974,,,,\n";

#[test]
fn numbered_banks_are_limited_to_primary_flx10_inputs_and_user_assignments() {
    let reg = registry();
    for model in ["DDJ-FLX2", "DDJ-FLX4", "DDJ-FLX6", "DDJ-FLX10"] {
        for port in [
            model.to_owned(),
            format!("MIDIIN ({model})"),
            format!("{model}:{model} MIDI 1 24:0"),
        ] {
            assert_eq!(midi_csv::imported_model(&port), Some(model), "{port}");
        }
        for port in [
            format!("MIDIIN2 ({model})"),
            format!("{model}:MIDI 2 24:1"),
            format!("{model}X"),
        ] {
            assert_eq!(midi_csv::imported_model(&port), None, "{port}");
        }
    }
    let default = layout_for("DDJ-FLX10:DDJ-FLX10 MIDI 1 30:0").unwrap();
    assert!(layout_for("DDJ-FLX6").is_none());
    assert!(layout_for("DDJ-FLX10 2").is_some());
    assert!(layout_for("DDJ-FLX10:DDJ-FLX10 MIDI 2 24:1").is_none());
    for (i, mode) in DEFAULTS.iter().enumerate() {
        assert_ne!(reg.tag(mode), 0);
        assert_eq!(default.tag(reg, &format!("PadMode{}", i + 1)), Some(reg.tag(mode)));
    }
    for (row, canonical) in [
        ("PAD16_PadMode1+Shift", "PAD16_HotCue+Shift"),
        ("PAD16_PadMode2", "PAD16_PadFx1"),
        ("PAD8_PadMode4+Shift", "FlxSamplerStopOrLoad8"),
        ("PAD1_PadMode5", "PAD1_Keyboard"),
        ("PageRight_PadMode5", "Parameter1Right_Keyboard"),
        ("PageRight_PadMode3", "Parameter1Right_BeatJump"),
        ("PAD16_PadMode6", "PAD16_PadFx2"),
        ("PAD16_PadMode7", "PAD16_BeatLoop"),
        ("PAD8_PadMode8", "PAD8_KeyShift"),
        ("PAD9_PadMode5", "PAD1_Keyboard"),
        ("PAD16_PadMode8", "PAD8_KeyShift"),
        ("PAD9_PadMode4", "PAD1_Sampler"),
        ("PAD9_PadMode3+Shift", "PAD1_BeatJump+Shift"),
        ("PAD16_PadMode6+Shift", "PAD16_PadFx2+Shift"),
    ] {
        assert_ne!(reg.tag(canonical), 0);
        assert_eq!(default.tag(reg, row), Some(reg.tag(canonical)), "{row}");
    }
    for row in [
        "PAD17_PadMode1",
        "PAD0_PadMode4",
        "PAD1_PadMode5+Shift",
        "PAD9_PadMode7+Shift",
        "PAD8_PadMode8+Shift",
    ] {
        assert_eq!(default.tag(reg, row), Some(0), "{row}");
    }
    let mut prefs = PadsPrefs::default();
    prefs.editor_modes = vec![vec!["Sampler".into(), "User3".into()], vec!["PadFx2".into()]];
    let changed = Layout::from_prefs(&prefs);
    assert_eq!(changed.tag(reg, "PAD2_PadMode1"), Some(reg.tag("PAD2_Sampler")));
    assert_eq!(changed.tag(reg, "PAD2_PadMode2"), Some(0));
    prefs.editor_assign = 1;
    assert_eq!(
        Layout::from_prefs(&prefs).tag(reg, "PAD2_PadMode1"),
        Some(reg.tag("PAD2_PadFx2"))
    );
    let rows = CsvFile::parse(FLX10).unwrap();
    for row in rows.lines.iter().filter_map(|l| l.row.as_ref()) {
        assert!(mapped_input_acts("DDJ-FLX10", row), "{}", row.name);
        assert!(mapped_output_acts("DDJ-FLX10", row), "{}", row.name);
        assert!(!mapped_input_acts("DDJ-FLX4", row), "{}", row.name);
        assert!(!mapped_output_acts("DDJ-FLX4", row), "{}", row.name);
    }
}

#[test]
fn imported_pads_change_the_correct_deck_and_scratch_honors_gates_and_load_replacement() {
    const CHILD: &str = "RECORDBOX_FLX_RUNTIME_PROFILE";
    let Some(profile) = std::env::var_os(CHILD) else {
        let tmp = tempfile::tempdir().unwrap();
        let test = "midi::flx_controls::tests::imported_pads_change_the_correct_deck_and_scratch_honors_gates_and_load_replacement";
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, tmp.path())
            .env("PREPDECK_DATA", tmp.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    };
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    app.deck_options.disable_play = false;
    app.prefs.app_mode = 1;
    app.prefs.perf_four = true;
    app.prefs.deck_load_lock = false;
    let (hub, rx) = Hub::new(app.player.decks.clone(), profile.clone().into(), true);
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    app.midi.rx = Some(rx);
    let controller = |name: &str, csv| {
        let dev = Device::mapped(
            name,
            name.to_owned(),
            MidiMap::load(name, Some(csv), None).unwrap(),
            false,
            None,
        );
        dev.output_ready.store(true, Relaxed);
        hub.devices.lock().push(dev.clone());
        dev
    };
    let ten = controller("DDJ-FLX10", FLX10);
    let two = controller(
        "DDJ-FLX2",
        b"@file,1,DDJ-FLX2\nPadModeSelect,,Button,,,912A,,,,,912A,,,,\nPadFx1,,Button,,,9105,,,,,9105,,,,\n",
    );
    let six = controller("DDJ-FLX6", b"@file,1,DDJ-FLX6\nSampleScratch,,Button,,,916B,,,,,916B,,,,\nPAD1_SampleScratch,,Pad,,,9950,,,,,9950,,,,\nPAD1_SampleScratch+Shift,,Pad,,,9A50,,,,,9A50,,,,\n");
    let send = |app: &mut App, dev: &Arc<Device>, msg| {
        hub.input_message(dev, msg, 0.0, 0, 0);
        apply_pending(app, &hub);
        leds(app, &hub);
        let mut out = dev.out.lock();
        std::iter::from_fn(|| out.queue.pop()).collect::<Vec<_>>()
    };
    let out = send(&mut app, &two, [0x91, 0x2a, 127]);
    assert!(out.contains(&[0x91, 0x2a, 127]));
    send(&mut app, &two, [0x81, 0x2a, 0]);
    let out = send(&mut app, &two, [0x91, 0x05, 127]);
    assert!(out.contains(&[0x91, 0x2a, 0]) && out.contains(&[0x91, 0x05, 127]));
    send(&mut app, &ten, [0x91, 0x6b, 127]);
    assert_eq!(app.prefs.fx.padfx.bank, [0, 1, 0, 0]);
    send(&mut app, &ten, [0x91, 0x1b, 127]);
    send(&mut app, &ten, [0x91, 0x2c, 127]);
    assert_eq!(app.pads.deck[1].scroll[usize::from(PadMode::HotCue.value())], Some(1.0));
    assert_eq!(app.deck_of(1).x.pad_page, 1);
    ten.set_led(registry().tag("PAD9_HotCue"), 2, Led::On);
    app.prefs.pads.editor_modes = vec![vec!["User8".to_owned()]];
    sync_layouts(&app.prefs.pads, &hub);
    let offs: Vec<_> = std::iter::from_fn(|| ten.out.lock().queue.pop()).collect();
    assert!(
        offs.contains(&[0x99, 0x08, 0]),
        "an unassigned pad cannot keep the old cue lamp"
    );
    app.prefs.pads.editor_modes[0][0] = "Sampler".to_owned();
    sync_layouts(&app.prefs.pads, &hub);
    send(&mut app, &ten, [0x91, 0x1b, 127]);
    assert_eq!(app.px.pad_mode[1], PadMode::Sampler.code());

    let path = std::path::Path::new(&profile).join("generated.wav");
    std::fs::write(&path, crate::player_ext::wav16_bytes(44_100, 2, &vec![0.1; 44_100 * 2])).unwrap();
    let track = crate::model::Track {
        path: path.to_string_lossy().into_owned(),
        duration: 1.0,
        analyzed: 1,
        ..Default::default()
    };
    let id = app.db.insert_track(&track).unwrap();
    app.reload_tracks();
    let folder = app
        .db
        .create_node(0, "FLX test", crate::model::NodeKind::Folder, None)
        .unwrap();
    let playlist = app
        .db
        .create_node(folder, "Set", crate::model::NodeKind::Playlist, None)
        .unwrap();
    app.reload_playlists();
    app.set_view(crate::app::View::Playlist(folder));
    crate::prefs_ext::focus_browser_tree(&mut app, true);
    Action::ForwardAndLoad.apply(&mut app, &hub, &ten.name, 1, Val::On(true, 127));
    assert!(app.expanded.contains(&folder) && app.dialogs.ext.focus_tree);
    assert_eq!(app.view, crate::app::View::Playlist(playlist));
    assert!(app.deck_of(1).track.is_none());
    app.set_view(crate::app::View::Collection);
    app.rebuild_list();
    let row = app.list.iter().position(|&item| item == id).unwrap();
    crate::midi::select_browse_row(&mut app, row);
    crate::prefs_ext::focus_browser_tree(&mut app, true);
    Action::ForwardAndLoad.apply(&mut app, &hub, &ten.name, 1, Val::On(true, 127));
    assert!(!app.dialogs.ext.focus_tree);
    assert!(
        app.deck_of(1).track.is_none(),
        "entering the list preserves the loaded deck"
    );
    Action::ForwardAndLoad.apply(&mut app, &hub, &ten.name, 1, Val::On(true, 127));
    assert_eq!(app.deck_of(1).track, Some(id));
    assert!(
        app.midi.pending_double.is_none(),
        "the focus press cannot prime Instant Doubles"
    );
    app.with_deck(1, |a| a.unload_track());
    app.prefs.sampler.slots16 = true;
    app.prefs.sampler.bank = 1;
    let slot = slot_index(&app, 1, 0);
    assert_eq!(slot, 24);
    Action::SamplerShift(0).apply(&mut app, &hub, &ten.name, 1, Val::On(true, 127));
    assert_eq!(app.prefs.sampler.slots[slot].as_ref().unwrap().track, id);
    app.prefs.sampler.slots.resize_with(64, || None);
    app.prefs.sampler.slots[slot] = Some(SlotPrefs {
        track: id,
        offset_ms: 250.0,
        gate: true,
        sync: false,
        ..Default::default()
    });
    send(&mut app, &six, [0x91, 0x6b, 127]);
    assert_eq!(app.px.pad_mode[1], PadMode::SamplerScratch.code());
    let wait_loaded = |app: &mut App| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.deck_of(1).loading.is_some() {
            app.with_deck(1, |a| a.poll_load());
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(app.deck_of(1).audio.is_some());
    };
    send(&mut app, &six, [0x99, 0x50, 127]);
    send(&mut app, &six, [0x89, 0x50, 0]);
    wait_loaded(&mut app);
    finish_scratch(&mut app);
    assert!(!app.player.decks[1].lock().playing);
    send(&mut app, &six, [0x99, 0x50, 127]);
    wait_loaded(&mut app);
    finish_scratch(&mut app);
    assert!(app.player.decks[1].lock().playing);
    send(&mut app, &six, [0x89, 0x50, 0]);
    assert!(!app.player.decks[1].lock().playing);
    assert!((app.with_deck(1, |a| a.pos()) - 0.25).abs() < 0.001);
    // A separate reload of the same track has a fresh token.
    send(&mut app, &six, [0x99, 0x50, 127]);
    app.with_deck(1, |a| a.load_track_here(id));
    wait_loaded(&mut app);
    finish_scratch(&mut app);
    assert!(!app.player.decks[1].lock().playing);
    send(&mut app, &six, [0x89, 0x50, 0]);
    let clip = app.prefs.sampler.slots[slot].as_mut().unwrap();
    clip.gate = false;
    clip.looped = true;
    send(&mut app, &six, [0x99, 0x50, 127]);
    send(&mut app, &six, [0x89, 0x50, 0]);
    wait_loaded(&mut app);
    finish_scratch(&mut app);
    assert!(app.player.decks[1].lock().playing);
    assert_eq!(app.with_deck(1, |a| a.loop_active()), Some((0.0, 1.0)));
    app.prefs.deck_load_lock = true;
    send(&mut app, &six, [0x9a, 0x50, 127]);
    assert_eq!(app.deck_of(1).track, Some(id));
    send(&mut app, &six, [0x8a, 0x50, 0]);
    app.prefs.deck_load_lock = false;
    send(&mut app, &six, [0x9a, 0x50, 127]);
    assert_eq!(app.deck_of(1).track, None);
    assert_eq!(app.px.active, 0);
    app.with_deck(1, |a| a.load_track_here(id));
    wait_loaded(&mut app);
    let grv6 = controller("DDJ-GRV6", b"@file,1,DDJ-GRV6\n\
        PAD1_Keyboard,,Pad,,,9940,,,,,9940,,,,\n\
        PAD5_Keyboard,,Pad,,,9944,,,,,9944,,,,\n\
        PAD1_KeyShift,,Pad,,,9970,,,,,9970,,,,\n\
        PAD5_KeyShift,,Pad,,,9974,,,,,9974,,,,\n");
    mixed_pitch_pads(&mut app, &hub, &ten, &grv6, send);
}

fn mixed_pitch_pads(
    app: &mut App, hub: &Arc<Hub>, flx: &Arc<Device>, grv: &Arc<Device>,
    send: impl Fn(&mut App, &Arc<Device>, [u8; 3]) -> Vec<[u8; 3]>,
) {
    app.midi.devices = vec![flx.name.clone(), grv.name.clone()];
    app.prefs.rb.gate_cue = true;
    app.prefs.pads.editor_modes[0].push("Keyboard".to_owned());
    sync_layouts(&app.prefs.pads, hub);
    app.with_deck(1, |a| {
        a.deck.x.master_tempo = true;
        a.set_hot(0, 0.15, None);
        a.set_playing(false);
    });
    let lamps = |app: &mut App, dev: &Arc<Device>, first: u8| {
        while dev.out.lock().queue.pop().is_some() {}
        dev.leds.lock().clear();
        leds(app, hub);
        let packets: Vec<_> = std::iter::from_fn(|| dev.out.lock().queue.pop()).collect();
        [first, first + 4].map(|note| packets.iter().find(|p| p[..2] == [0x99, note]).unwrap()[2])
    };
    send(app, flx, [0x91, 0x69, 127]);
    send(app, flx, [0x81, 0x69, 0]);
    // A remapped Pad FX button selects the saved key cue and then plays pad 1.
    send(app, flx, [0x99, 0x10, 127]);
    send(app, flx, [0x89, 0x10, 0]);
    assert_eq!(app.deck_of(1).keyboard.cue, Some(0));
    send(app, flx, [0x99, 0x10, 127]);
    assert_eq!(app.player.decks[1].lock().key_shift, 4.0);
    assert_eq!(lamps(app, flx, 0x40), [127, 0]);
    assert_eq!(lamps(app, grv, 0x40), [0, 127]);
    // Both controllers hold the same logical MIDI row on the same deck.
    send(app, grv, [0x99, 0x40, 127]);
    assert_eq!(app.player.decks[1].lock().key_shift, 0.0);
    assert_eq!(lamps(app, flx, 0x40), [0, 127]);
    assert_eq!(lamps(app, grv, 0x40), [127, 0]);
    send(app, flx, [0x89, 0x10, 0]);
    assert!(app.player.decks[1].lock().playing);
    send(app, grv, [0x89, 0x40, 0]);
    assert!(!app.player.decks[1].lock().playing);
    send(app, flx, [0x91, 0x30, 127]);
    assert_eq!((app.prefs.pads.keyboard_page[1], app.prefs.pads.keyboard_page_scale1[1]), (3, 3));

    send(app, flx, [0x91, 0x6f, 127]);
    send(app, flx, [0x99, 0x70, 127]);
    assert_eq!(app.deck_of(1).x.key_shift, 4);
    assert_eq!(lamps(app, flx, 0x70), [127, 0]);
    assert_eq!(lamps(app, grv, 0x70), [0, 127]);
    send(app, flx, [0x89, 0x70, 0]);
    send(app, grv, [0x99, 0x70, 127]);
    assert_eq!(app.deck_of(1).x.key_shift, 0);
    assert_eq!(lamps(app, grv, 0x70), [127, 0]);
    assert!(app.key_scale1());
    assert_eq!(crate::midi::keyboard::port_scale("Virtual keyboard"), None);
    app.midi.devices.clear();
    assert!(!app.key_scale1());
}
