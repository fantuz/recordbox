//! Keep long status text and summary labels in separate footer lanes.
use eframe::egui::{pos2, Align2, Color32, FontId, Rect, Sense, Ui};
use std::time::{Duration, Instant};

pub(super) struct FooterLayout {
    pub status: Rect,
    pub total: Rect,
}

impl FooterLayout {
    pub(super) fn new(rect: Rect) -> Self {
        let left = (rect.min.x + 120.0).min(rect.max.x);
        let right = (rect.max.x - 34.5).max(left);
        let boundary = right - ((right - left) * 0.42).min(265.5);
        let min_y = (rect.min.y + 3.0).min(rect.center().y);
        let max_y = (rect.max.y - 3.0).max(rect.center().y);
        Self {
            status: Rect::from_min_max(pos2(left, min_y), pos2(boundary, max_y)),
            total: Rect::from_min_max(pos2((boundary + 8.0).min(right), min_y), pos2(right, max_y)),
        }
    }

    pub(super) fn with_action(text: Rect) -> (Rect, Rect) {
        let start = text.max.x - (text.width() * 0.56).min(110.0);
        (
            Rect::from_min_max(text.min, pos2((start - 6.0).max(text.min.x), text.max.y)),
            Rect::from_min_max(pos2(start, text.min.y), text.max),
        )
    }
}

pub(super) fn toast_repaint(now: Instant, expiry: Instant) -> Duration {
    expiry.saturating_duration_since(now)
}

pub(super) fn text(
    ui: &Ui,
    rect: Rect,
    id: &str,
    text: &str,
    font: FontId,
    color: Color32,
    align: Align2,
    tooltips: bool,
) {
    let rect = rect.intersect(ui.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let mut job = eframe::egui::text::LayoutJob::simple(text.to_owned(), font, color, rect.width());
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    let origin = align.align_size_within_rect(galley.size(), rect).min;
    if tooltips && galley.elided {
        let line = Rect::from_min_size(origin, galley.size()).intersect(rect);
        if line.is_positive() {
            ui.interact(line, ui.id().with(id), Sense::hover())
                .on_hover_text(text);
        }
    }
    painter.galley(origin, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{vec2, CentralPanel, Context, RawInput};

    #[test]
    fn lanes_and_stop_action_fit_even_when_the_library_window_is_narrow() {
        for width in [120.0, 250.0, 500.0, 1100.0, 1512.0] {
            let outer = Rect::from_min_size(pos2(10.0, 20.0), vec2(width, 22.0));
            let layout = FooterLayout::new(outer);
            assert!(layout.status.max.x <= layout.total.min.x);
            assert!(outer.contains_rect(layout.status));
            assert!(outer.contains_rect(layout.total));
            let (description, stop) = FooterLayout::with_action(layout.status);
            assert!(description.max.x <= stop.min.x);
            assert!(layout.status.contains_rect(stop));
        }
        let outer = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 22.0));
        assert_eq!(FooterLayout::new(outer).status.max.x, 980.0);
    }

    #[test]
    fn painted_status_uses_a_one_line_ellipsis_and_clip_rect() {
        let ctx = Context::default();
        let label = "This long export path must not paint over the total track count";
        let mut lane = Rect::NOTHING;
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(440.0, 140.0))),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    lane = Rect::from_min_size(ui.min_rect().min, vec2(95.0, 22.0));
                    text(
                        ui,
                        lane,
                        "status",
                        label,
                        FontId::proportional(12.0),
                        Color32::WHITE,
                        Align2::LEFT_CENTER,
                        false,
                    );
                });
            },
        );
        let text_shape = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                eframe::egui::epaint::Shape::Text(shape) if shape.galley.text() == label => {
                    Some((clipped.clip_rect, shape))
                }
                _ => None,
            })
            .expect("status text is painted");
        assert_eq!(text_shape.0, lane);
        assert!(text_shape.1.galley.elided);
        assert_eq!(text_shape.1.galley.rows.len(), 1);
    }

    #[test]
    fn a_visible_toast_only_needs_a_timer_at_expiry() {
        let now = Instant::now();
        assert_eq!(
            toast_repaint(now, now + Duration::from_secs(5)),
            Duration::from_secs(5)
        );
        assert_eq!(toast_repaint(now, now), Duration::ZERO);
    }
}
