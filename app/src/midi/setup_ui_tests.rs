use super::*;
use eframe::egui::{self, pos2, vec2, Event, Pos2, Rect};

fn draw(ctx: &egui::Context, app: &mut App, events: Vec<Event>) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
        events, ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let button = Rect::from_min_size(pos2(1250.0, 8.0), vec2(30.0, 16.0));
            crate::ui_midi::header_button(app, ui, button);
        });
        crate::ui_midi::window(app, ctx);
    })
}

fn painted_labels<'a>(shape: &'a egui::Shape, clip: Rect, out: &mut Vec<&'a str>) {
    match shape {
        egui::Shape::Text(t) if clip.intersects(t.visual_bounding_rect()) => out.push(t.galley.text()),
        egui::Shape::Vec(shapes) => {
            for shape in shapes { painted_labels(shape, clip, out); }
        }
        _ => {}
    }
}

fn click(ctx: &egui::Context, app: &mut App, button: &str) {
    let pos = app.midi.win.at[button];
    draw(ctx, app, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        draw(ctx, app, vec![Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        }]);
    }
    draw(ctx, app, vec![]);
}

#[test]
fn performance_midi_button_opens_setup_offline_and_learns_from_a_connected_port() {
    const CHILD: &str = "RECORDBOX_SETUP_UI_FIXTURE";
    const NAME: &str = "Setup test controller";
    if std::env::var_os(CHILD).is_none() {
        let profile = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "midi::setup_ui_tests::performance_midi_button_opens_setup_offline_and_learns_from_a_connected_port", "--nocapture"])
            .env(CHILD, "1").env("PREPDECK_DATA", profile.path()).output().unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}\n{}", String::from_utf8_lossy(&result.stderr));
        return;
    }
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let mut app = App::open_library(&ctx, None, crate::DeckOptions { disable_play: true, disable_load: true });
    app.prefs.app_mode = 1;
    let (hub, rx) = Hub::new(app.player.decks.clone(), crate::db::data_dir().join("MidiMappings"), true);
    hub.routing.lock().performance = true;
    *hub.snap.lock() = snapshot(&app);
    app.midi.hub = Some(hub.clone());
    app.midi.rx = Some(rx);
    app.midi.started = true;
    draw(&ctx, &mut app, vec![]);
    click(&ctx, &mut app, "MIDI");
    let frame = draw(&ctx, &mut app, vec![]);
    assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.text() == "No MIDI controllers connected.")));
    assert!(!app.midi.win.open);

    // New session with one primary port. Only the OS connection is simulated.
    app.midi.win = Default::default();
    let factory = b"@file,1,Setup test controller\r\nQuantize,Quantize,Button,,9012,,,,,,,,,,\r\nPlayPause,,Button,,9000,,,,,,,,,,\r\nCue,,Button,,9001,,,,,,,,,,\r\nJogScratch,,JogRotate,,B006,,,,,,,,,JogSignedSplit=100;,\r\nJogTouch,,JogTouch,,9006,,,,,,,,,,\r\n";
    let dev = Device::mapped(NAME, "primary port".into(), MidiMap::load(NAME, Some(factory), None).unwrap(), true, None);
    hub.devices.lock().push(dev.clone());
    hub.tx.send(UiEvent::Ports { removed: vec![], paused: vec![] }).unwrap();
    apply_pending(&mut app, &hub);
    draw(&ctx, &mut app, vec![]);
    click(&ctx, &mut app, "MIDI");
    assert!(app.midi.win.open && app.midi.win.device == NAME);
    // Check the actual clipping rectangle and hit target, not just whether
    // the paint list mentions a template. No virtual MIDI driver required.
    let frame = draw(&ctx, &mut app, vec![]);
    let target = app.midi.win.at["controller_template"];
    assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.text() == "Template…"
            && s.clip_rect.contains_rect(t.visual_bounding_rect())
            && t.visual_bounding_rect().expand(2.0).contains(target))));
    click(&ctx, &mut app, "controller_template");
    let first = crate::midi_csv::TrialProfile::templates().next().unwrap().template_menu_label();
    let frame = draw(&ctx, &mut app, vec![]);
    let mut menu = Vec::new();
    for clipped in &frame.shapes { painted_labels(&clipped.shape, clipped.clip_rect, &mut menu); }
    assert!(menu.contains(&first.as_str()), "{menu:?}");
    ctx.memory_mut(|memory| memory.close_popup());
    draw(&ctx, &mut app, vec![]);
    let row = app.midi.win.rows[0].iter().position(|row| row.name == "Quantize").unwrap();
    click(&ctx, &mut app, &format!("row:{row}"));
    click(&ctx, &mut app, "LEARN");
    assert!(app.midi.win.learn);
    let prior = app.prefs.quantize;
    let key = [0x90, 0x35, 127];
    let receive = |packet| {
        hub.input_message(&dev, packet, 0.0, hub.mode_epoch.load(Relaxed), dev.input_epoch.load(Relaxed));
    };
    receive(key);
    apply_pending(&mut app, &hub);
    assert_eq!(app.midi.win.learned, 1);
    assert_eq!(app.prefs.quantize, prior);
    let saved = std::fs::read(hub.user_file(NAME)).unwrap();
    let restored = MidiMap::load(NAME, Some(factory), Some(&saved)).unwrap();
    assert!(restored.inputs.iter().flatten().any(|i| i.e.name == "Quantize" && i.e.code == 0x9035));
    click(&ctx, &mut app, "LEARN");
    receive([0x80, 0x35, 0]);
    receive(key);
    apply_pending(&mut app, &hub);
    assert_eq!(app.prefs.quantize, !prior);
    click(&ctx, &mut app, "close");
    assert!(!app.midi.win.open);
    click(&ctx, &mut app, "MIDI");
    assert!(app.midi.win.open && !app.midi.win.learn);
    assert!(app.midi.win.rows[0].iter().any(|row| row.name == "Quantize" && row.input == Some(0x9035)));

    // Exercise the actual Controller Setup button, active-port input worker, and
    // mapping with the just-saved user overlay. The check never persists settings.
    click(&ctx, &mut app, "auto_setup");
    click(&ctx, &mut app, &format!("check_input:{NAME}"));
    for bytes in [[0x90, 0, 127], [0x90, 1, 127], [0x90, 6, 127],
                  [0xb0, 6, 99], [0xb0, 6, 100], [0x80, 6, 64]] {
        receive(bytes);
    }
    let report = dev.input_check_report();
    let d = report.decks[0];
    assert_eq!(report.packets, 6);
    assert!(d.play && d.cue && d.platter.positive && d.platter.negative && d.touch && d.release);
    // Scroll targets take effect on the next frame. Check actual painted
    // labels, including labels nested in an epaint group, not invisible text.
    draw(&ctx, &mut app, vec![]);
    let frame = draw(&ctx, &mut app, vec![]);
    let mut labels = Vec::new();
    for clipped in &frame.shapes { painted_labels(&clipped.shape, clipped.clip_rect, &mut labels); }
    assert!(labels.contains(&"Play: Seen"), "{labels:?}");
    assert!(labels.contains(&"Jog +: Seen") && labels.contains(&"Jog −: Seen"), "{labels:?}");
    assert!(labels.contains(&"Touch: Seen") && labels.contains(&"Release: Seen"), "{labels:?}");
    assert_eq!(std::fs::read(hub.user_file(NAME)).unwrap(), saved);
}
