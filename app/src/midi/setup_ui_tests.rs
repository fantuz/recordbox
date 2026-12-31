use super::*;
use eframe::egui::{self, pos2, vec2, Event, Pos2, Rect};
use egui::epaint::ClippedShape;
use egui::LayerId;

/// The gallery's geometries, in logical points.
const REVIEW_SIZES: [(egui::Vec2, f32); 3] = [
    (vec2(1280.0, 800.0), 1.0),
    (vec2(1920.0, 1080.0), 1.0),
    (vec2(1280.0, 800.0), 1.5),
];
/// A 1280×800 display at 150 %: 853×533 points, where the MIDI window pans its canvas.
const SMALL: (egui::Vec2, f32) = (vec2(1280.0 / 1.5, 800.0 / 1.5), 1.5);
/// Sub-pixel glyph bounds are not clipping.
const TOLERANCE: f32 = 0.5;

fn draw(ctx: &egui::Context, app: &mut App, events: Vec<Event>) -> egui::FullOutput {
    draw_at(ctx, app, events, vec2(1440.0, 900.0), 1.0)
}

fn draw_at(
    ctx: &egui::Context,
    app: &mut App,
    events: Vec<Event>,
    size: egui::Vec2,
    scale: f32,
) -> egui::FullOutput {
    keep_layers(ctx);
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let button = Rect::from_min_size(pos2(1250.0, 8.0), vec2(30.0, 16.0));
            crate::ui_midi::header_button(app, ui, button);
        });
        crate::ui_midi::window(app, ctx);
    })
}

thread_local! {
    static LAYERS: std::cell::RefCell<Vec<(LayerId, ClippedShape)>> = Default::default();
}

/// Keep every pass's shapes with their layers: egui flattens the layers into the frame's
/// output, and the checks below tell the MIDI window from the menus and dialogs above it.
fn keep_layers(ctx: &egui::Context) {
    let installed = egui::Id::new("setup_ui_tests::layers");
    if ctx.data(|d| d.get_temp::<bool>(installed)).is_some() {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(installed, true));
    ctx.on_end_pass(
        "setup_ui_tests::layers",
        std::sync::Arc::new(|ctx| {
            let mut ids: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
            if !ids.contains(&LayerId::background()) {
                ids.insert(0, LayerId::background());
            }
            let shapes = ctx.graphics(|g| {
                ids.iter()
                    .filter_map(|id| g.get(*id).map(|list| (*id, list)))
                    .flat_map(|(id, list)| list.all_entries().map(move |s| (id, s.clone())))
                    .collect::<Vec<_>>()
            });
            LAYERS.with(|layers| *layers.borrow_mut() = shapes);
        }),
    );
}

/// The last pass's shapes with their layers.
fn layers() -> Vec<(LayerId, ClippedShape)> {
    LAYERS.with(|layers| layers.borrow().clone())
}

/// The MIDI window's own layer.
fn midi_layer() -> LayerId {
    LayerId::new(egui::Order::Foreground, egui::Id::new("midi_setting"))
}

/// Inspect the rendered glyphs, including text inside nested groups.
fn label_fits(frame: &egui::FullOutput, screen: Rect, label: &str, allow_ellipsis: bool) -> bool {
    fn fits(shape: &egui::Shape, clip: Rect, label: &str, allow_ellipsis: bool) -> bool {
        match shape {
            egui::Shape::Text(t) => {
                t.galley.text() == label
                    && (allow_ellipsis || !t.galley.elided)
                    && clip
                        .expand(TOLERANCE)
                        .contains_rect(t.visual_bounding_rect())
            }
            egui::Shape::Vec(items) => items.iter().any(|s| fits(s, clip, label, allow_ellipsis)),
            _ => false,
        }
    }
    frame.shapes.iter().any(|s| {
        fits(
            &s.shape,
            screen.intersect(s.clip_rect),
            label,
            allow_ellipsis,
        )
    })
}

/// What the label checks leave alone.
#[derive(Default)]
struct Exempt {
    /// Within this layer only, the regions whose cells clip user data by design (the mapping
    /// table's rows). Menus and dialogs above them are separate layers and stay checked.
    layer: Option<LayerId>,
    data: Vec<Rect>,
    /// Scroll viewports: text cut at a viewport's edge is scrolled partly into view.
    viewports: Vec<Rect>,
}

impl Exempt {
    fn data_cell(&self, layer: LayerId, clip: Rect) -> bool {
        self.layer == Some(layer) && self.data.iter().any(|region| region.contains_rect(clip))
    }

    fn viewport_edge(&self, x: f32) -> bool {
        self.viewports
            .iter()
            .any(|v| (v.min.x - x).abs() <= TOLERANCE || (v.max.x - x).abs() <= TOLERANCE)
    }
}

/// Every visible text shape with its layer, the clip rectangle egui gave it and its bounds.
fn visible_texts(
    painted: &[(LayerId, ClippedShape)],
    screen: Rect,
) -> Vec<(LayerId, Rect, &egui::epaint::TextShape)> {
    fn texts<'a>(
        shape: &'a egui::Shape,
        layer: LayerId,
        clip: Rect,
        out: &mut Vec<(LayerId, Rect, &'a egui::epaint::TextShape)>,
    ) {
        match shape {
            egui::Shape::Text(t) => {
                if clip.intersects(t.visual_bounding_rect()) && !t.galley.text().trim().is_empty() {
                    out.push((layer, clip, t));
                }
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    texts(item, layer, clip, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (layer, clipped) in painted {
        texts(
            &clipped.shape,
            *layer,
            screen.intersect(clipped.clip_rect),
            &mut out,
        );
    }
    out
}

/// Every visible label that is elided, cut at a side of the clip rectangle egui gave it (a
/// button, a menu row, a combo box, a column or a window), or squeezed at both its top and
/// bottom. Text cut only at its top or bottom, or at the edge of a scroll viewport, is
/// scrolled partly into view.
fn clipped_labels(
    painted: &[(LayerId, ClippedShape)],
    screen: Rect,
    exempt: &Exempt,
) -> Vec<String> {
    let mut out = Vec::new();
    for (layer, clip, t) in visible_texts(painted, screen) {
        if exempt.data_cell(layer, clip) {
            continue;
        }
        let bounds = t.visual_bounding_rect();
        let left = bounds.min.x < clip.min.x - TOLERANCE && !exempt.viewport_edge(clip.min.x);
        let right = bounds.max.x > clip.max.x + TOLERANCE && !exempt.viewport_edge(clip.max.x);
        let squeezed =
            bounds.min.y < clip.min.y - TOLERANCE && bounds.max.y > clip.max.y + TOLERANCE;
        if t.galley.elided || left || right || squeezed {
            out.push(t.galley.text().to_owned());
        }
    }
    out
}

/// Pairs of visible labels in one layer whose painted parts overlap. A menu or dialog above
/// the window is a separate layer and may cover it.
fn overlapping_labels(
    painted: &[(LayerId, ClippedShape)],
    screen: Rect,
    exempt: &Exempt,
) -> Vec<(String, String)> {
    let texts: Vec<_> = visible_texts(painted, screen)
        .into_iter()
        .filter(|(layer, clip, _)| !exempt.data_cell(*layer, *clip))
        .map(|(layer, clip, t)| {
            (
                layer,
                t.visual_bounding_rect().intersect(clip),
                t.galley.text(),
            )
        })
        .collect();
    let mut out = Vec::new();
    for (i, (layer, a, first)) in texts.iter().enumerate() {
        for (other, b, second) in &texts[i + 1..] {
            let shared = a.intersect(*b);
            if layer == other && shared.width() > TOLERANCE && shared.height() > TOLERANCE {
                out.push((first.to_string(), second.to_string()));
            }
        }
    }
    out
}

/// The MIDI window's table rows and scroll viewport, as the window recorded them.
fn midi_exempt(app: &App) -> Exempt {
    let rect = |name: &str| {
        let at = &app.midi.win.at;
        Some(Rect::from_min_max(
            *at.get(&format!("{name}:min"))?,
            *at.get(&format!("{name}:max"))?,
        ))
    };
    Exempt {
        layer: Some(midi_layer()),
        data: rect("table_rows").into_iter().collect(),
        viewports: rect("midi_viewport").into_iter().collect(),
    }
}

/// The last pass has no clipped, elided, squeezed or overlapping label.
fn assert_page_clean(app: &App, size: egui::Vec2, scale: f32, page: &str) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    let painted = layers();
    assert!(
        !visible_texts(&painted, screen).is_empty(),
        "nothing painted on the {page}"
    );
    let exempt = midi_exempt(app);
    let clipped = clipped_labels(&painted, screen, &exempt);
    assert!(
        clipped.is_empty(),
        "Clipped or truncated labels on the {page} at {size:?} × {scale}: {clipped:?}"
    );
    let overlapping = overlapping_labels(&painted, screen, &exempt);
    assert!(
        overlapping.is_empty(),
        "Overlapping labels on the {page} at {size:?} × {scale}: {overlapping:?}"
    );
}

/// Paint `text` into `clip`, at `pos` with `align`.
fn paint(ui: &egui::Ui, clip: Rect, pos: Pos2, align: egui::Align2, text: &str) {
    ui.painter().with_clip_rect(clip).text(
        pos,
        align,
        text,
        egui::FontId::proportional(15.0),
        egui::Color32::WHITE,
    );
}

/// An area of its own, like the MIDI window, a menu or a dialog.
fn area(ctx: &egui::Context, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, add);
}

#[test]
fn the_label_checks_tell_clipping_from_scrolling_and_layers_apart() {
    use egui::Align2;
    let ctx = egui::Context::default();
    keep_layers(&ctx);
    let viewport = Rect::from_min_max(pos2(0.0, 300.0), pos2(400.0, 340.0));
    let cell = Rect::from_min_size(pos2(20.0, 100.0), vec2(30.0, 20.0));
    let free = Rect::from_min_size(pos2(500.0, 20.0), vec2(300.0, 40.0));
    // A new area lays itself out unseen on its first pass and paints on the next.
    for _ in 0..2 {
        let _ = ctx.run(Default::default(), |ctx| {
            area(ctx, "midi_setting", |ui| {
                // Wider than its 60 pt column.
                let column = Rect::from_min_size(pos2(20.0, 20.0), vec2(60.0, 20.0));
                paint(
                    ui,
                    column,
                    column.left_center(),
                    Align2::LEFT_CENTER,
                    "A long column heading",
                );
                // Only the top half is scrolled into view.
                let list = Rect::from_min_size(pos2(20.0, 60.0), vec2(300.0, 8.0));
                paint(ui, list, list.left_top(), Align2::LEFT_TOP, "Half a row");
                // Squeezed into a 6 pt strip: cut at the top and the bottom.
                let strip = Rect::from_min_size(pos2(20.0, 80.0), vec2(300.0, 6.0));
                paint(
                    ui,
                    strip,
                    strip.left_center(),
                    Align2::LEFT_CENTER,
                    "Squeezed",
                );
                // Fully outside its clip rectangle: not painted at all.
                paint(
                    ui,
                    list,
                    pos2(20.0, 200.0),
                    Align2::LEFT_TOP,
                    "Scrolled away",
                );
                // Mapping data in the window's table.
                paint(
                    ui,
                    cell,
                    cell.left_center(),
                    Align2::LEFT_CENTER,
                    "A long comment",
                );
                // The same place in another layer is not an overlap; in this layer it is.
                paint(ui, free, free.left_top(), Align2::LEFT_TOP, "Under a menu");
                paint(
                    ui,
                    free,
                    free.left_top() + vec2(4.0, 2.0),
                    Align2::LEFT_TOP,
                    "Overlapping",
                );
                // Cut by a panning viewport's edge, and cut by its own 40 pt button inside it.
                let panned = Rect::from_min_max(pos2(300.0, 300.0), viewport.max);
                paint(
                    ui,
                    panned,
                    panned.left_top(),
                    Align2::LEFT_TOP,
                    "Panned out of view",
                );
                let button = Rect::from_min_size(pos2(20.0, 310.0), vec2(40.0, 20.0));
                paint(
                    ui,
                    button,
                    button.left_top(),
                    Align2::LEFT_TOP,
                    "Too long for its button",
                );
                // Painted bounds a quarter point over the clip are sub-pixel, a whole point is not.
                for (y, over, text) in [(400.0, 0.25, "Snug"), (440.0, 1.0, "Over by a point")] {
                    let font = egui::FontId::proportional(15.0);
                    let galley =
                        ui.painter()
                            .layout_no_wrap(text.into(), font, egui::Color32::WHITE);
                    let pos = pos2(20.0, y);
                    let ink = galley.mesh_bounds.translate(pos.to_vec2());
                    let clip =
                        Rect::from_min_max(ink.min - vec2(1.0, 1.0), ink.max + vec2(-over, 1.0));
                    ui.painter()
                        .with_clip_rect(clip)
                        .galley(pos, galley, egui::Color32::WHITE);
                }
                let mut job = egui::text::LayoutJob::simple_singleline(
                    "Truncated with an ellipsis".into(),
                    egui::FontId::proportional(15.0),
                    egui::Color32::WHITE,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(50.0);
                let elided = ui.fonts(|fonts| fonts.layout_job(job));
                ui.painter()
                    .galley(pos2(20.0, 480.0), elided, egui::Color32::WHITE);
            });
            area(ctx, "a menu", |ui| {
                paint(
                    ui,
                    cell,
                    cell.left_center(),
                    Align2::LEFT_CENTER,
                    "A long menu row",
                );
                paint(
                    ui,
                    free,
                    free.left_top(),
                    Align2::LEFT_TOP,
                    "A menu over it",
                );
            });
        });
    }
    let painted = layers();
    let table = Rect::from_min_size(pos2(0.0, 95.0), vec2(400.0, 30.0));
    let exempt = Exempt {
        layer: Some(midi_layer()),
        data: vec![table],
        viewports: vec![viewport],
    };
    let mut clipped = clipped_labels(&painted, Rect::EVERYTHING, &exempt);
    clipped.sort();
    assert_eq!(
        clipped,
        [
            "A long column heading",
            "A long menu row",
            "Over by a point",
            "Squeezed",
            "Too long for its button",
            "Truncated with an ellipsis"
        ]
    );
    let mut unexempt = clipped_labels(&painted, Rect::EVERYTHING, &Exempt::default());
    unexempt.sort();
    assert_eq!(
        unexempt,
        [
            "A long column heading",
            "A long comment",
            "A long menu row",
            "Over by a point",
            "Panned out of view",
            "Squeezed",
            "Too long for its button",
            "Truncated with an ellipsis"
        ]
    );
    assert_eq!(
        overlapping_labels(&painted, Rect::EVERYTHING, &exempt),
        [("Under a menu".to_string(), "Overlapping".to_string())]
    );
}

#[test]
fn a_too_long_button_label_is_squashed_then_elided_with_its_text_on_hover() {
    // JUCE's drawFittedText: squash a label that does not fit, then elide it. A centred label
    // is never cut at both ends.
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    keep_layers(&ctx);
    let button = Rect::from_min_size(pos2(600.0, 300.0), vec2(150.0, 24.0));
    let squashed = Rect::from_min_size(pos2(600.0, 360.0), vec2(150.0, 24.0));
    let long = "A button label far wider than the 150 pt button";
    let slightly = "Controller setup… more";
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0));
    let mut time = 0.0;
    let mut run = |pointer: Option<Pos2>| {
        time += 0.05;
        let mut raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            ..Default::default()
        };
        raw.events.extend(pointer.map(Event::PointerMoved));
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_midi::text_button(ui, button, "long", long, false, true, (false, false));
                crate::ui_midi::text_button(
                    ui,
                    squashed,
                    "squashed",
                    slightly,
                    false,
                    true,
                    (false, false),
                );
                let below = button.translate(vec2(0.0, 120.0));
                crate::ui_midi::text_button(
                    ui,
                    below,
                    "short",
                    "LEARN",
                    false,
                    true,
                    (false, false),
                );
            });
        })
    };
    let frame = run(None);
    let painted = layers();
    let texts = visible_texts(&painted, screen);
    let find = |label: &str| {
        texts
            .iter()
            .find(|(_, _, t)| t.galley.text() == label)
            .map(|(_, clip, t)| (*clip, t.visual_bounding_rect(), t.galley.elided))
            .unwrap_or_else(|| panic!("{label:?} is painted"))
    };
    // A long label stays whole inside its button and ends in an ellipsis.
    let (clip, bounds, elided) = find(long);
    assert!(
        button.contains_rect(bounds) && clip.contains_rect(bounds),
        "{long:?} is cut instead of fitted: {bounds:?} in {clip:?}"
    );
    assert!(elided, "{long:?} is elided");
    // A label slightly too long is squashed to fit, with nothing hidden.
    let (clip, bounds, elided) = find(slightly);
    assert!(
        !elided && clip.contains_rect(bounds),
        "{slightly:?} is squashed to fit: {bounds:?} in {clip:?}"
    );
    assert!(label_fits(&frame, screen, "LEARN", false));
    assert_eq!(
        clipped_labels(&painted, screen, &Exempt::default()),
        [long],
        "only the elided label is reported"
    );
    // Its full text is on hover once the pointer rests.
    run(Some(button.center()));
    for _ in 0..40 {
        run(None);
    }
    let tips = visible_texts(&layers(), screen)
        .into_iter()
        .filter(|(layer, _, t)| layer.order == egui::Order::Tooltip && t.galley.text() == long)
        .count();
    assert_eq!(tips, 1, "the full label is on hover");
}

fn review_template_labels(
    frame: &egui::FullOutput,
    size: egui::Vec2,
    scale: f32,
    templates: &[String],
) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    for label in [
        "Function",
        "Deck",
        "MIDI IN",
        "Type",
        "MIDI OUT",
        "Comment",
        "Template…",
        "Controller setup…",
        "DEFAULT",
        "LEARN",
        "ADD",
        "DUPLICATE",
        "DELETE",
        "IMPORT",
        "EXPORT",
    ]
    .into_iter()
    .chain(templates.iter().map(String::as_str))
    {
        assert!(
            label_fits(frame, screen, label, false),
            "Missing or clipped {label:?} at {size:?} × {scale}"
        );
    }
}

#[test]
fn a_visible_fragment_is_not_a_passing_label() {
    let ctx = egui::Context::default();
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let pos = pos2(30.0, 30.0);
            let clip = Rect::from_min_size(pos, vec2(24.0, 40.0));
            ui.painter().with_clip_rect(clip).text(
                pos,
                egui::Align2::LEFT_TOP,
                "Template…",
                egui::FontId::proportional(15.0),
                egui::Color32::WHITE,
            );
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
        let mut raw = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        let frame = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_max_width(size.x - 300.0);
                crate::ui_browser::track_list(app, ui);
            });
        });
        for label in app
            .prefs
            .columns
            .iter()
            .map(|c| c.label())
            .filter(|s| !s.is_empty())
        {
            assert!(
                label_fits(&frame, screen, label, app.prefs.tooltips),
                "Missing or clipped track heading {label:?} at {size:?} × {scale}"
            );
        }
    }
}

fn painted_labels<'a>(shape: &'a egui::Shape, clip: Rect, out: &mut Vec<&'a str>) {
    match shape {
        egui::Shape::Text(t) if clip.intersects(t.visual_bounding_rect()) => {
            out.push(t.galley.text())
        }
        egui::Shape::Vec(shapes) => {
            for shape in shapes {
                painted_labels(shape, clip, out);
            }
        }
        _ => {}
    }
}

fn click(ctx: &egui::Context, app: &mut App, button: &str) {
    click_at(ctx, app, button, vec2(1440.0, 900.0), 1.0);
}

fn click_at(ctx: &egui::Context, app: &mut App, button: &str, size: egui::Vec2, scale: f32) {
    let pos = app.midi.win.at[button];
    draw_at(ctx, app, vec![Event::PointerMoved(pos)], size, scale);
    for pressed in [true, false] {
        draw_at(
            ctx,
            app,
            vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }],
            size,
            scale,
        );
    }
    draw_at(ctx, app, vec![], size, scale);
}

#[test]
fn keyboard_navigation_stays_in_midi_then_returns_to_the_library() {
    use egui::Key;
    const TEST: &str =
        "midi::setup_ui_tests::keyboard_navigation_stays_in_midi_then_returns_to_the_library";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let name = "Keyboard fixture";
    let csv = b"@file,1,Keyboard fixture\r\nPlayPause,,Button,,9000,,,,,,,,,,\r\nCue,,Button,,9001,,,,,,,,,,\r\n";
    let map = MidiMap::load(name, Some(csv), None).unwrap();
    hub.devices
        .lock()
        .push(Device::mapped(name, "keys".into(), map, true, None));
    app.midi.devices = vec![name.into()];
    crate::ui_midi::select_device(&mut app.midi, name);
    app.midi.win.open = true;
    app.dialogs.ext.focus_tree = false;
    app.list = vec![101, 102, 103];
    app.list_dirty = false;
    app.set_anchor(1);
    app.selected = [102].into();
    let tap = |app: &mut App, key| {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 800.0))),
            events: [true, false]
                .into_iter()
                .map(|pressed| Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: Default::default(),
                })
                .collect(),
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            crate::window_input(app, ctx);
            crate::ui_midi::window(app, ctx);
        });
    };
    draw(&ctx, &mut app, vec![]);
    for (key, expected) in [(Key::ArrowDown, 0), (Key::ArrowDown, 1), (Key::ArrowUp, 0)] {
        tap(&mut app, key);
        assert_eq!(app.midi.win.sel[0], Some(expected));
        assert_eq!(app.anchor_id, Some(102));
        assert!(app.selected.len() == 1 && app.selected.contains(&102));
    }
    app.midi.win.alert = Some(("Check".into(), "Keep the current row".into()));
    tap(&mut app, Key::ArrowDown);
    assert_eq!(app.midi.win.sel[0], Some(0));
    tap(&mut app, Key::Escape);
    assert!(app.midi.win.open && app.midi.win.alert.is_none());
    tap(&mut app, Key::Escape);
    assert!(!app.midi.win.open);
    assert_eq!(app.anchor_id, Some(102));
    tap(&mut app, Key::ArrowDown);
    assert_eq!(app.anchor_id, Some(103));
}

#[test]
fn midi_header_toggles_offline_setup_and_stops_checks_after_hotplug() {
    const TEST: &str =
        "midi::setup_ui_tests::midi_header_toggles_offline_setup_and_stops_checks_after_hotplug";
    let Some((mut app, hub)) = super::tests::isolated_performance(TEST) else {
        return;
    };
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    app.prefs.midi.x1_browse = X1Browse::ShiftSide;
    let prefs = app.prefs.midi.clone();
    let toggle = |app: &mut App, shown| {
        click(&ctx, app, "MIDI");
        assert_eq!(crate::ui_midi::owns_keyboard(app, &ctx), shown);
        assert_eq!(app.prefs.midi, prefs);
    };
    draw(&ctx, &mut app, vec![]);
    toggle(&mut app, true);
    assert!(!app.midi.win.open);
    toggle(&mut app, false);
    toggle(&mut app, true);

    // Connecting with setup already open must not open the mapping table
    // underneath it when the user clicks the highlighted MIDI button.
    let name = "Toggle fixture";
    let dev = Device::mapped(name, "port".into(), MidiMap::new(name), false, None);
    let ports = |app: &mut App, removed| {
        hub.tx
            .send(UiEvent::Ports {
                removed,
                paused: vec![],
            })
            .unwrap();
        apply_pending(app, &hub);
    };
    hub.devices.lock().push(dev.clone());
    ports(&mut app, vec![]);
    toggle(&mut app, false);
    for unplug in [false, true] {
        toggle(&mut app, true);
        assert!(app.midi.win.open);
        click(&ctx, &mut app, "auto_setup");
        // Opening setup after a report restores the input's scroll position
        // on the following frame. Hit-test the visible button, not its old rect.
        draw(&ctx, &mut app, vec![]);
        draw(&ctx, &mut app, vec![]);
        let pos = app.midi.win.at[&format!("check_input:{name}")];
        assert_eq!(
            ctx.layer_id_at(pos),
            Some(LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("recordbox_controller_setup")
            )),
            "input outside setup at {pos:?}, unplug={unplug}"
        );
        click(&ctx, &mut app, &format!("check_input:{name}"));
        let running = || {
            !dev.input_check_report()
                .remaining(std::time::Instant::now())
                .is_zero()
        };
        assert!(running(), "input check did not start, unplug={unplug}");
        if unplug {
            dev.alive.store(false, Relaxed);
            hub.devices.lock().clear();
            ports(&mut app, vec![name.into()]);
            assert!(!app.midi.win.open);
            assert!(crate::ui_midi::owns_keyboard(&app, &ctx));
        }
        toggle(&mut app, false);
        assert!(!running());
    }
    toggle(&mut app, true);
    assert!(!app.midi.win.open);
    toggle(&mut app, false);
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
        assert!(
            result.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let mut app = App::open_library(
        &ctx,
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    review_track_headers(&ctx, &mut app);
    app.prefs.app_mode = 1;
    let (hub, rx) = Hub::new(
        app.player.decks.clone(),
        crate::db::data_dir().join("MidiMappings"),
        true,
    );
    hub.routing.lock().performance = true;
    *hub.snap.lock() = snapshot(&app);
    app.midi.hub = Some(hub.clone());
    app.midi.rx = Some(rx);
    app.midi.started = true;
    // The page audit below includes the MIDI clock output section (#318), switched off.
    app.midi.clock.attach(&hub, &app.prefs.midi.clock);
    draw(&ctx, &mut app, vec![]);
    click(&ctx, &mut app, "MIDI");
    let frame = draw(&ctx, &mut app, vec![]);
    assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Text(t) if t.galley.text() == "No MIDI controllers connected.")));
    assert!(!app.midi.win.open);

    // New session with one primary port. Only the OS connection is simulated.
    app.midi.win = Default::default();
    let factory = b"@file,1,Setup test controller\r\nQuantize,Quantize,Button,,9012,,,,,,,,,,\r\nPlayPause,,Button,,9000,,,,,,,,,,\r\nCue,,Button,,9001,,,,,,,,,,\r\nJogScratch,,JogRotate,,B006,,,,,,,,,JogSignedSplit=100;,\r\nJogTouch,,JogTouch,,9006,,,,,,,,,,\r\n";
    let dev = Device::mapped(
        NAME,
        "primary port".into(),
        MidiMap::load(NAME, Some(factory), None).unwrap(),
        true,
        None,
    );
    hub.devices.lock().push(dev.clone());
    hub.tx
        .send(UiEvent::Ports {
            removed: vec![],
            paused: vec![],
        })
        .unwrap();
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
    let templates: Vec<_> = crate::midi_csv::TrialProfile::templates()
        .map(|p| p.template_menu_label())
        .collect();
    assert!(!templates.is_empty());
    let page = "MIDI window with Template… open";
    for (size, scale) in REVIEW_SIZES {
        draw_at(&ctx, &mut app, vec![], size, scale);
        for _ in 0..2 {
            let painted = draw_at(&ctx, &mut app, vec![], size, scale);
            review_template_labels(&painted, size, scale, &templates);
            assert_page_clean(&app, size, scale, page);
        }
    }
    // On a 1280×800 display at 150 % the window pans its canvas; the menu stays whole. The
    // panning canvas is another parent, so the menu opens anew there.
    let (size, scale) = SMALL;
    draw_at(&ctx, &mut app, vec![], size, scale);
    let pans = app.midi.win.at.contains_key("midi_viewport:min");
    assert!(pans, "the canvas pans at {size:?}");
    click_at(&ctx, &mut app, "controller_template", size, scale);
    let painted = draw_at(&ctx, &mut app, vec![], size, scale);
    for label in &templates {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let fits = label_fits(&painted, screen, label, false);
        assert!(fits, "Missing or clipped {label:?} at {size:?} × {scale}");
    }
    assert_page_clean(&app, size, scale, page);
    ctx.memory_mut(|memory| memory.close_popup());

    // Status lines, the trial buttons and the dialogs, at every size.
    let check = |app: &mut App, page: &str| {
        for (size, scale) in REVIEW_SIZES.into_iter().chain([SMALL]) {
            draw_at(&ctx, app, vec![], size, scale);
            draw_at(&ctx, app, vec![], size, scale);
            assert_page_clean(app, size, scale, page);
        }
    };
    let trial_name = "Hercules DJ Console Rmx MIDI";
    assert!(crate::midi_csv::trial_profile(trial_name).is_some_and(|p| p.has_data()));
    let native_name = "DDJ-WEGO4";
    assert!(needs_auth(native_name) && crate::midi_csv::trial_profile(native_name).is_none());
    let port = |name: &str| {
        Device::mapped(
            name,
            format!("{name} port"),
            MidiMap::new(name),
            false,
            None,
        )
    };
    let (trial, native) = (port(trial_name), port(native_name));
    hub.devices.lock().extend([trial.clone(), native]);
    #[cfg_attr(not(feature = "rmx-hid"), allow(unused_mut))]
    let mut pages = vec![
        (trial_name, "Try profile status"),
        (native_name, "native-mode warning"),
    ];
    #[cfg(feature = "rmx-hid")]
    {
        let direct = "DJ Console Rmx";
        let input = "recordbox:original-rmx-hid".to_owned();
        let device = Device::mapped(direct, input, MidiMap::new(direct), false, None);
        hub.devices.lock().push(device);
        pages.push((direct, "Direct USB status"));
    }
    for (name, page) in pages {
        crate::ui_midi::select_device(&mut app.midi, name);
        check(&mut app, page);
    }
    crate::ui_midi::select_device(&mut app.midi, trial_name);
    hub.set_profile_trial(&trial, true);
    assert!(trial.profile_trial_active());
    check(&mut app, "Stop trial status");
    hub.set_profile_trial(&trial, false);
    crate::ui_midi::select_device(&mut app.midi, NAME);
    app.midi.win.alert = Some((String::new(), "The MIDI setting file was exported.".into()));
    check(&mut app, "MIDI alert");
    app.midi.win.alert = None;
    use crate::ui_midi::Ask;
    for ask in [Ask::Delete, Ask::Default, Ask::Import] {
        app.midi.win.ask = Some(ask);
        check(&mut app, "MIDI question");
    }
    app.midi.win.ask = None;
    draw(&ctx, &mut app, vec![]);
    let row = app.midi.win.rows[0]
        .iter()
        .position(|row| row.name == "Quantize")
        .unwrap();
    click(&ctx, &mut app, &format!("row:{row}"));
    click(&ctx, &mut app, "LEARN");
    assert!(app.midi.win.learn);
    let prior = app.prefs.quantize;
    let key = [0x90, 0x35, 127];
    let receive = |packet| {
        hub.input_message(
            &dev,
            packet,
            0.0,
            hub.mode_epoch.load(Relaxed),
            dev.input_epoch.load(Relaxed),
        );
    };
    receive(key);
    apply_pending(&mut app, &hub);
    assert_eq!(app.midi.win.learned, 1);
    assert_eq!(app.prefs.quantize, prior);
    let saved = std::fs::read(hub.user_file(NAME)).unwrap();
    let restored = MidiMap::load(NAME, Some(factory), Some(&saved)).unwrap();
    assert!(restored
        .inputs
        .iter()
        .flatten()
        .any(|i| i.e.name == "Quantize" && i.e.code == 0x9035));
    click(&ctx, &mut app, "LEARN");
    receive([0x80, 0x35, 0]);
    receive(key);
    apply_pending(&mut app, &hub);
    assert_eq!(app.prefs.quantize, !prior);
    click(&ctx, &mut app, "close");
    assert!(!app.midi.win.open);
    click(&ctx, &mut app, "MIDI");
    assert!(app.midi.win.open && !app.midi.win.learn);
    assert!(app.midi.win.rows[0]
        .iter()
        .any(|row| row.name == "Quantize" && row.input == Some(0x9035)));

    // Exercise the actual Controller Setup button, active-port input worker, and
    // mapping with the just-saved user overlay. The check never persists settings.
    click(&ctx, &mut app, "auto_setup");
    click(&ctx, &mut app, &format!("check_input:{NAME}"));
    for bytes in [
        [0x90, 0, 127],
        [0x90, 1, 127],
        [0x90, 6, 127],
        [0xb0, 6, 99],
        [0xb0, 6, 100],
        [0x80, 6, 64],
    ] {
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
    for clipped in &frame.shapes {
        painted_labels(&clipped.shape, clipped.clip_rect, &mut labels);
    }
    assert!(labels.contains(&"Play: Seen"), "{labels:?}");
    assert!(
        labels.contains(&"Jog +: Seen") && labels.contains(&"Jog −: Seen"),
        "{labels:?}"
    );
    assert!(
        labels.contains(&"Touch: Seen") && labels.contains(&"Release: Seen"),
        "{labels:?}"
    );
    assert_eq!(std::fs::read(hub.user_file(NAME)).unwrap(), saved);
    // The Controller setup page with the input check report, at every size.
    for (size, scale) in REVIEW_SIZES.into_iter().chain([SMALL]) {
        draw_at(&ctx, &mut app, vec![], size, scale);
        draw_at(&ctx, &mut app, vec![], size, scale);
        assert_page_clean(&app, size, scale, "Controller setup page");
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
                assert_page_clean(&app, size, scale, "gallery's MIDI window");
            }
        }
    }
}
