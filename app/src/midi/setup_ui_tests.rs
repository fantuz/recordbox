use super::*;
use eframe::egui::{self, pos2, vec2, Event, Pos2, Rect};

const REVIEW_SIZES: [(egui::Vec2, f32); 3] = [
    (vec2(1280.0, 800.0), 1.0),
    (vec2(1920.0, 1080.0), 1.0),
    (vec2(1280.0, 800.0), 1.5),
];

fn draw(ctx: &egui::Context, app: &mut App, events: Vec<Event>) -> egui::FullOutput {
    draw_at(ctx, app, events, vec2(1440.0, 900.0), 1.0)
}

fn draw_at(ctx: &egui::Context, app: &mut App, events: Vec<Event>, size: egui::Vec2, scale: f32) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        events, ..Default::default()
    };
    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let button = Rect::from_min_size(pos2(1250.0, 8.0), vec2(30.0, 16.0));
            crate::ui_midi::header_button(app, ui, button);
        });
        crate::ui_midi::window(app, ctx);
    })
}

/// Inspect the rendered glyphs, including text inside nested groups.
fn label_fits(frame: &egui::FullOutput, screen: Rect, label: &str, allow_ellipsis: bool) -> bool {
    fn fits(shape: &egui::Shape, clip: Rect, label: &str, allow_ellipsis: bool) -> bool {
        match shape {
            egui::Shape::Text(t) => t.galley.text() == label && (allow_ellipsis || !t.galley.elided)
                && clip.contains_rect(t.visual_bounding_rect()),
            egui::Shape::Vec(items) => items.iter().any(|s| fits(s, clip, label, allow_ellipsis)),
            _ => false,
        }
    }
    frame.shapes.iter().any(|s| fits(&s.shape, screen.intersect(s.clip_rect), label, allow_ellipsis))
}

/// Every visible label cut at a side of its clip rectangle, or elided. A clip rectangle is the
/// space egui gave the text: a button, a menu row, a combo box, a column or the window.
/// Text cut only at its top or bottom is partly scrolled into view and is not reported.
/// `data` holds regions whose cells clip user data by design (the mapping table's rows).
/// Labels in `always` are checked even there: a menu can open over the table.
fn clipped_labels(
    frame: &egui::FullOutput,
    screen: Rect,
    data: &[Rect],
    always: &[&str],
) -> Vec<String> {
    let exempt = |text: &str, clip: Rect| {
        !always.contains(&text) && data.iter().any(|region| region.contains_rect(clip))
    };
    let mut out = Vec::new();
    let mut visit = |t: &egui::epaint::TextShape, clip: Rect| {
        let bounds = t.visual_bounding_rect();
        let text = t.galley.text();
        if !clip.intersects(bounds) || text.trim().is_empty() || exempt(text, clip) {
            return;
        }
        if t.galley.elided || bounds.min.x < clip.min.x || bounds.max.x > clip.max.x {
            out.push(text.to_owned());
        }
    };
    fn texts(
        shape: &egui::Shape,
        clip: Rect,
        visit: &mut impl FnMut(&egui::epaint::TextShape, Rect),
    ) {
        match shape {
            egui::Shape::Text(t) => visit(t, clip),
            egui::Shape::Vec(items) => {
                for item in items {
                    texts(item, clip, visit);
                }
            }
            _ => {}
        }
    }
    for clipped in &frame.shapes {
        texts(
            &clipped.shape,
            screen.intersect(clipped.clip_rect),
            &mut visit,
        );
    }
    out
}

/// The MIDI window's table rows, whose cells clip mapping data by design.
fn table_rows(app: &App) -> Rect {
    Rect::from_min_max(
        app.midi.win.at["table_rows:min"],
        app.midi.win.at["table_rows:max"],
    )
}

fn assert_nothing_clipped(
    frame: &egui::FullOutput,
    app: &App,
    size: egui::Vec2,
    scale: f32,
    page: &str,
) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    // Menu rows record their labels as click targets ("item:<label>").
    let menu_items: Vec<&str> = app
        .midi
        .win
        .at
        .keys()
        .filter_map(|k| k.strip_prefix("item:"))
        .collect();
    let clipped = clipped_labels(frame, screen, &[table_rows(app)], &menu_items);
    assert!(
        clipped.is_empty(),
        "Clipped or truncated labels on the {page} at {size:?} × {scale}: {clipped:?}"
    );
}

#[test]
fn a_label_cut_at_its_side_or_elided_is_reported_but_a_scrolled_row_is_not() {
    let ctx = egui::Context::default();
    let font = egui::FontId::proportional(15.0);
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let painter = ui.painter();
            // Wider than its 60 pt column.
            let column = Rect::from_min_size(pos2(20.0, 20.0), vec2(60.0, 20.0));
            painter.with_clip_rect(column).text(
                column.left_center(),
                egui::Align2::LEFT_CENTER,
                "A long column heading",
                font.clone(),
                egui::Color32::WHITE,
            );
            // Only the top half is scrolled into view.
            let list = Rect::from_min_size(pos2(20.0, 60.0), vec2(300.0, 8.0));
            painter.with_clip_rect(list).text(
                list.left_top(),
                egui::Align2::LEFT_TOP,
                "Half a row",
                font.clone(),
                egui::Color32::WHITE,
            );
            // Fully outside its clip rectangle: not painted at all.
            painter.with_clip_rect(list).text(
                pos2(20.0, 200.0),
                egui::Align2::LEFT_TOP,
                "Scrolled away",
                font.clone(),
                egui::Color32::WHITE,
            );
            // Mapping data in a table region.
            let cell = Rect::from_min_size(pos2(20.0, 100.0), vec2(30.0, 20.0));
            painter.with_clip_rect(cell).text(
                cell.left_center(),
                egui::Align2::LEFT_CENTER,
                "A long comment",
                font.clone(),
                egui::Color32::WHITE,
            );
            let mut job = egui::text::LayoutJob::simple_singleline(
                "Truncated with an ellipsis".into(),
                font.clone(),
                egui::Color32::WHITE,
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(50.0);
            let galley = ui.fonts(|fonts| fonts.layout_job(job));
            painter.galley(pos2(20.0, 140.0), galley, egui::Color32::WHITE);
            ui.label("Unclipped");
        });
    });
    let table = Rect::from_min_size(pos2(0.0, 95.0), vec2(400.0, 30.0));
    assert_eq!(
        clipped_labels(&frame, Rect::EVERYTHING, &[table], &[]),
        ["A long column heading", "Truncated with an ellipsis"]
    );
    assert_eq!(clipped_labels(&frame, Rect::EVERYTHING, &[], &[]).len(), 3);
    // A menu label is checked even where its menu opens over the table.
    let menu = ["A long comment"];
    assert_eq!(
        clipped_labels(&frame, Rect::EVERYTHING, &[table], &menu).len(),
        3
    );
}

#[test]
fn a_button_label_wider_than_its_button_is_reported() {
    // Away from the window edges, only the button's own rectangle can show the overflow:
    // the window clip alone cannot see a label spilling over its button's neighbours.
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let label = "A button label far wider than the 150 pt button";
    let button = Rect::from_min_size(pos2(600.0, 300.0), vec2(150.0, 24.0));
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_midi::text_button(ui, button, "long", label, false, true, (false, false));
            let below = button.translate(vec2(0.0, 40.0));
            crate::ui_midi::text_button(ui, below, "short", "LEARN", false, true, (false, false));
        });
    });
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
    let painted = frame.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label => {
            Some((t.visual_bounding_rect(), s.clip_rect))
        }
        _ => None,
    });
    let (bounds, clip) = painted.expect("the long label is painted");
    assert!(
        bounds.width() > button.width() && screen.contains_rect(bounds),
        "{bounds:?}"
    );
    assert!(
        clip.max.x <= button.max.x,
        "the label's clip is wider than its button: {clip:?}"
    );
    assert_eq!(clipped_labels(&frame, screen, &[], &[]), [label]);
    assert!(!label_fits(&frame, screen, label, false));
    assert!(label_fits(&frame, screen, "LEARN", false));
}

fn review_template_labels(frame: &egui::FullOutput, size: egui::Vec2, scale: f32, templates: &[String]) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    for label in ["Function", "Deck", "MIDI IN", "Type", "MIDI OUT", "Comment",
                  "Template…", "Controller setup…", "DEFAULT", "LEARN", "ADD", "DUPLICATE",
                  "DELETE", "IMPORT", "EXPORT"].into_iter().chain(templates.iter().map(String::as_str)) {
        assert!(label_fits(frame, screen, label, false), "Missing or clipped {label:?} at {size:?} × {scale}");
    }
}

#[test]
fn a_visible_fragment_is_not_a_passing_label() {
    let ctx = egui::Context::default();
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let pos = pos2(30.0, 30.0);
            let clip = Rect::from_min_size(pos, vec2(24.0, 40.0));
            ui.painter().with_clip_rect(clip).text(pos, egui::Align2::LEFT_TOP, "Template…",
                egui::FontId::proportional(15.0), egui::Color32::WHITE);
            ui.label("Unclipped");
        });
    });
    assert!(label_fits(&frame, Rect::EVERYTHING, "Unclipped", false));
    assert!(!label_fits(&frame, Rect::EVERYTHING, "Template…", false));
}

fn review_track_headers(ctx: &egui::Context, app: &mut App) {
    // A stock, narrow column may elide when a hover hint carries its full name.
    assert!(app.prefs.tooltips);
    for (size, scale) in REVIEW_SIZES {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
        raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
        let frame = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_max_width(size.x - 300.0);
                crate::ui_browser::track_list(app, ui);
            });
        });
        for label in app.prefs.columns.iter().map(|c| c.label()).filter(|s| !s.is_empty()) {
            assert!(label_fits(&frame, screen, label, app.prefs.tooltips),
                "Missing or clipped track heading {label:?} at {size:?} × {scale}");
        }
    }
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
            .env(CHILD, "1").env("PREPDECK_DATA", profile.path())
            .env("PREPDECK_SHOT_MIDI", "template").env("PREPDECK_MIDI", "off").output().unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}\n{}", String::from_utf8_lossy(&result.stderr));
        return;
    }
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let mut app = App::open_library(&ctx, None, crate::DeckOptions { disable_play: true, disable_load: true });
    review_track_headers(&ctx, &mut app);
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
    let templates: Vec<_> = crate::midi_csv::TrialProfile::templates().map(|p| p.template_menu_label()).collect();
    assert!(!templates.is_empty());
    for (size, scale) in REVIEW_SIZES {
        draw_at(&ctx, &mut app, vec![], size, scale);
        for _ in 0..2 {
            let painted = draw_at(&ctx, &mut app, vec![], size, scale);
            review_template_labels(&painted, size, scale, &templates);
            let page = "MIDI window with Template… open";
            assert_nothing_clipped(&painted, &app, size, scale, page);
        }
    }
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
    // The Controller setup page with the input check report, at every review size.
    for (size, scale) in REVIEW_SIZES {
        draw_at(&ctx, &mut app, vec![], size, scale);
        let painted = draw_at(&ctx, &mut app, vec![], size, scale);
        assert_nothing_clipped(&painted, &app, size, scale, "Controller setup page");
    }

    // Exercise the actual screenshot script without an ALSA or CoreMIDI driver.
    for (size, scale) in REVIEW_SIZES {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        app.midi = Default::default();
        for frame in [0, 2, 11, 12, 13, 90, 91, 92, 93, 94, 120] {
            app.screenshot = Some(("test.png".into(), frame));
            let mut raw = egui::RawInput::default();
            app.shot_midi_events(frame, &mut raw);
            poll(&mut app);
            let painted = draw_at(&ctx, &mut app, raw.events, size, scale);
            if frame == 120 {
                assert_eq!(app.midi.devices, [crate::ui_midi::TEST_NAME]);
                review_template_labels(&painted, size, scale, &templates);
                assert_nothing_clipped(&painted, &app, size, scale, "gallery's MIDI window");
            }
        }
    }
}
