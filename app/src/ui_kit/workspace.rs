//! Keep the ordinary egui window geometry intact while using the full viewport.
//! Large tables and settings have their own scroll areas and retain their own state.
use eframe::egui::{
    self, pos2, vec2, Color32, Context, Id, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

pub(crate) fn expand_button(ui: &Ui, center: egui::Pos2, expanded: bool, enabled: bool) -> bool {
    let label = if expanded {
        "Restore window"
    } else {
        "Maximize window"
    };
    let hit = Rect::from_center_size(center, Vec2::splat(20.0));
    let response = ui.interact(
        hit,
        ui.id().with("expand"),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let response = response.on_hover_text(label);
    let p = ui.painter();
    let fill = if !enabled {
        ui.visuals().weak_text_color()
    } else if response.hovered() || response.has_focus() {
        Color32::from_rgb(84, 224, 122)
    } else {
        Color32::from_rgb(40, 200, 64)
    };
    p.circle_filled(center, 6.5, fill);
    let stroke = Stroke::new(1.0_f32, Color32::from_rgb(6, 74, 28));
    let square = Rect::from_center_size(center, Vec2::splat(6.5));
    if expanded {
        p.rect_stroke(
            square.shrink(0.5).translate(vec2(1.0, -1.0)),
            0.0,
            stroke,
            StrokeKind::Inside,
        );
        let front = square.shrink(0.5).translate(vec2(-1.0, 1.0));
        p.rect_filled(front, 0.0, fill);
        p.rect_stroke(front, 0.0, stroke, StrokeKind::Inside);
    } else {
        p.rect_stroke(square, 0.0, stroke, StrokeKind::Inside);
    }
    enabled && response.clicked()
}

#[derive(Clone, Copy)]
enum Zoom {
    Expanded(Rect),
    Restore(Rect),
}

fn focus_key(ctx: &Context) -> Id {
    Id::new(("workspace_focus", ctx.viewport_id()))
}

/// Nonmodal review windows take focus on opening or on a click. A click
/// outside returns shortcuts to the library, even if the window stays open.
pub(crate) fn workspace_owns_keyboard(ctx: &Context) -> bool {
    let key = focus_key(ctx);
    let Some(owner) = ctx.data(|d| d.get_temp::<egui::LayerId>(key)) else {
        return false;
    };
    let outside = ctx
        .input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed()))
        .is_some_and(|pos| ctx.layer_id_at(pos) != Some(owner));
    if outside || !ctx.memory(|m| m.areas().is_visible(&owner)) {
        ctx.data_mut(|d| d.remove::<egui::LayerId>(key));
        return false;
    }
    true
}

pub(crate) trait WorkspaceWindow {
    fn show_workspace<R>(
        self,
        ctx: &Context,
        name: &'static str,
        body: impl FnOnce(&mut Ui) -> R,
    ) -> Option<egui::InnerResponse<Option<R>>>;
}

impl WorkspaceWindow for egui::Window<'_> {
    fn show_workspace<R>(
        self,
        ctx: &Context,
        name: &'static str,
        body: impl FnOnce(&mut Ui) -> R,
    ) -> Option<egui::InnerResponse<Option<R>>> {
        let key = Id::new(("workspace_size", ctx.viewport_id(), name));
        let state = ctx.data(|d| d.get_temp::<Zoom>(key));
        let expanded = matches!(state, Some(Zoom::Expanded(_)));
        let bounds = ctx.screen_rect().shrink(6.0);
        let frame = super::dialog_frame(ctx)
            .inner_margin(9.0)
            .corner_radius(7.0);
        let style = ctx.style();
        let heading = egui::TextStyle::Heading.resolve(&style);
        let title = ctx
            .fonts(|fonts| fonts.row_height(&heading))
            .max(style.spacing.interact_size.y)
            + frame.inner_margin.sum().y;
        let chrome = frame.total_margin().sum() + vec2(0.0, title + frame.stroke.width);
        let room = (bounds.size() - chrome).max(Vec2::splat(1.0));
        // Keep the window ID stable. All its controls, scroll offsets and
        // collapsible sections belong to that ID, including the X1 editor.
        let mut window = self
            .frame(frame)
            .collapsible(false)
            .resizable(true)
            .constrain_to(bounds)
            .max_size(room);
        match state {
            Some(Zoom::Expanded(_)) => {
                window = window.fixed_size(room).fixed_pos(bounds.min);
            }
            Some(Zoom::Restore(normal)) => {
                let size = (normal.size() - chrome).min(room).max(Vec2::splat(1.0));
                // egui would otherwise clamp the restored position against
                // the previous (full-screen) size for one frame.
                let last = (bounds.max - size - chrome).max(bounds.min);
                let pos = normal.min.max(bounds.min).min(last);
                window = window.fixed_size(size).fixed_pos(pos).constrain(false);
                ctx.data_mut(|d| d.remove::<Zoom>(key));
                ctx.request_repaint();
            }
            None => {}
        }
        let result = window.show(ctx, |ui| {
            if expanded {
                ui.set_min_size(room);
            }
            body(ui)
        })?;
        let response = &result.response;
        let layer = response.layer_id;
        // MIDI owns its setup and confirmation layers directly.
        if layer.order == egui::Order::Middle
            && response.enabled()
            && (!ctx.memory(|m| m.areas().visible_last_frame(&layer))
                || response.is_pointer_button_down_on()
                || (response.contains_pointer() && ctx.input(|i| i.pointer.any_pressed())))
        {
            let key = focus_key(ctx);
            ctx.data_mut(|d| d.insert_temp(key, layer));
        }
        let bar = Rect::from_min_size(response.rect.min, vec2(response.rect.width(), title));
        let center = pos2(bar.left() + 18.0, bar.center().y);
        // Paint on the actual window layer, outside any scrolling body. A child
        // dialog or menu above the title must also win hit testing.
        let ui = Ui::new(
            ctx.clone(),
            key.with("title"),
            egui::UiBuilder::new()
                .layer_id(response.layer_id)
                .max_rect(Rect::from_center_size(center, Vec2::splat(21.0))),
        );
        let toggle = expand_button(&ui, center, expanded, response.enabled());
        let double = ctx
            .input(|i| {
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary)
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            })
            .is_some_and(|p| {
                bar.shrink2(vec2(36.0, 0.0)).contains(p)
                    && ctx.layer_id_at(p) == Some(response.layer_id)
            });
        if response.enabled() && (toggle || double) {
            let next = match state {
                Some(Zoom::Expanded(rect)) => Zoom::Restore(rect),
                _ => Zoom::Expanded(response.rect),
            };
            ctx.data_mut(|d| d.insert_temp(key, next));
            ctx.request_repaint();
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_long_window_expands_follows_the_viewport_and_restores_normal_geometry() {
        let ctx = Context::default();
        let child = std::cell::OnceCell::new();
        let draw = |size, click: Option<(egui::Pos2, bool)>| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(
                click.map_or(pos2(114.0, 96.0), |(pos, _)| pos),
            ));
            if let Some((pos, pressed)) = click {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                });
            }
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(input, |ctx| {
                let window = egui::Window::new("Library review")
                    .default_pos(pos2(96.0, 78.0))
                    .default_size(vec2(350.0, 270.0))
                    .vscroll(true)
                    .show_workspace(ctx, "test", |ui| {
                        let section = ui.make_persistent_id("open section");
                        assert_eq!(*child.get_or_init(|| section), section);
                        for row in 0..100 {
                            ui.label(format!("Saved entry {row}"));
                        }
                    })
                    .unwrap();
                rect = window.response.rect;
            });
            rect
        };
        let big = vec2(1320.0, 880.0);
        let small = vec2(640.0, 410.0);
        let click = |size, rect: Rect| {
            for down in [true, false] {
                draw(size, Some((rect.min + vec2(18.0, 18.0), down)));
            }
            draw(size, None);
            draw(size, None)
        };
        draw(big, None);
        let normal = draw(big, None);
        assert!(workspace_owns_keyboard(&ctx));
        let background = pos2(12.0, 12.0);
        draw(big, Some((background, true)));
        assert!(!workspace_owns_keyboard(&ctx));
        draw(big, Some((background, false)));
        draw(big, None);
        let full = click(big, normal);
        assert!(workspace_owns_keyboard(&ctx));
        assert!(full.width() > 1250.0 && full.height() > 810.0, "{full:?}");
        draw(small, None);
        let fit = draw(small, None);
        assert!(
            Rect::from_min_size(egui::Pos2::ZERO, small).contains_rect(fit),
            "{fit:?}"
        );
        assert!(fit.width() > 580.0 && fit.height() > 350.0, "{fit:?}");
        draw(big, None);
        let full = draw(big, None);
        let restored = click(big, full);
        assert_eq!(normal, restored);
    }
}
