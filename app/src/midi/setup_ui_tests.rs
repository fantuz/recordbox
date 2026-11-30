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
    let factory = b"@file,1,Setup test controller\r\nQuantize,Quantize,Button,,9012,,,,,,,,,,\r\n";
    let dev = Device::mapped(NAME, "primary port".into(), MidiMap::load(NAME, Some(factory), None).unwrap(), true, None);
    hub.devices.lock().push(dev.clone());
    hub.tx.send(UiEvent::Ports { removed: vec![], paused: vec![] }).unwrap();
    apply_pending(&mut app, &hub);
    draw(&ctx, &mut app, vec![]);
    click(&ctx, &mut app, "MIDI");
    assert!(app.midi.win.open && app.midi.win.device == NAME);
    click(&ctx, &mut app, "row:0");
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
    assert_eq!(app.midi.win.rows[0][0].input, Some(0x9035));
}
