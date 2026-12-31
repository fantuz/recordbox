//! Original, scalable glyphs for the header. The six controls must work even
//! on a clean installation with no skin folder, icon font or network access.
use eframe::egui::{self, vec2, Color32, Painter, Rect, Stroke, StrokeKind};

/// These discriminants also identify the controls in the saved UI and scripted tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(super) enum Panel {
    Effects = 0,
    Transitions = 1,
    Sampler = 2,
    Mixer = 3,
    Recorder = 4,
    Groove = 5,
}

impl Panel {
    /// Draw in a 20-point tile. The strokes stay inside a 15-point square,
    /// clear of the hover outline and the recorder's separate status badge.
    pub(super) fn glyph(self, p: &Painter, tile: Rect, ink: Color32) {
        let c = tile.center();
        let line = |x: f32, y: f32, u: f32, v: f32, width: f32| {
            p.line_segment([c + vec2(x, y), c + vec2(u, v)], Stroke::new(width, ink));
        };
        let block = |x, y, w, h| {
            p.rect_filled(Rect::from_center_size(c + vec2(x, y), vec2(w, h)), 0.6, ink);
        };
        match self {
            Self::Effects => {
                // FX lettering, drawn with the same weight as the faders.
                block(-6.0, 0.0, 2.0, 10.0);
                block(-4.0, -4.0, 6.0, 2.0);
                block(-4.5, 0.0, 5.0, 2.0);
                line(0.5, -4.5, 6.5, 4.5, 2.0);
                line(0.5, 4.5, 6.5, -4.5, 2.0);
            }
            Self::Groove => {
                // A snare with two sticks.
                p.rect_stroke(
                    Rect::from_center_size(c + vec2(0.0, 2.5), vec2(14.0, 7.0)),
                    1.5,
                    Stroke::new(1.6_f32, ink),
                    StrokeKind::Inside,
                );
                block(-2.5, 2.5, 1.5, 4.0);
                block(2.5, 2.5, 1.5, 4.0);
                line(-6.0, -6.0, -1.5, -3.0, 1.7);
                line(6.0, -6.0, 1.5, -3.0, 1.7);
            }
            Self::Transitions => {
                // Two fades with a gap at the crossing.
                line(-7.0, 4.0, -4.0, 4.0, 1.8);
                line(-4.0, 4.0, 4.0, -4.0, 1.8);
                line(4.0, -4.0, 7.0, -4.0, 1.8);
                line(-7.0, -4.0, -4.0, -4.0, 1.8);
                line(-4.0, -4.0, -1.8, -1.8, 1.8);
                line(1.8, 1.8, 4.0, 4.0, 1.8);
                line(4.0, 4.0, 7.0, 4.0, 1.8);
            }
            Self::Sampler => {
                for x in [-5.0, 0.0, 5.0] {
                    for y in [-5.0, 0.0, 5.0] {
                        block(x, y, 3.4, 3.4);
                    }
                }
            }
            Self::Mixer => {
                for (x, y) in [(-5.0, -2.5), (0.0, 2.5), (5.0, -0.5)] {
                    block(x, 0.0, 1.25, 13.0);
                    block(x, y, 4.0, 3.0);
                }
            }
            Self::Recorder => {
                p.circle_stroke(c, 6.2, Stroke::new(1.5_f32, ink));
                p.circle_filled(c, 3.35, ink);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_panel_has_a_distinct_visible_glyph_without_skin_files() {
        let ctx = egui::Context::default();
        let tile = Rect::from_center_size(egui::pos2(52.0, 14.0), vec2(20.0, 20.0));
        for scale in [1.0, 1.5, 2.0] {
            ctx.set_pixels_per_point(scale);
            let mut seen = Vec::new();
            for panel in [
                Panel::Effects,
                Panel::Groove,
                Panel::Transitions,
                Panel::Sampler,
                Panel::Mixer,
                Panel::Recorder,
            ] {
                let frame = ctx.run(Default::default(), |ctx| {
                    panel.glyph(&ctx.debug_painter(), tile, Color32::WHITE);
                });
                let meshes = ctx.tessellate(frame.shapes, frame.pixels_per_point);
                let mut points = Vec::new();
                for mesh in meshes {
                    if let egui::epaint::Primitive::Mesh(m) = mesh.primitive {
                        for v in m.vertices.into_iter().filter(|v| v.color.a() > 0) {
                            assert!(tile.contains(v.pos), "{panel:?} at {scale}x: {:?}", v.pos);
                            points.push(v.pos);
                        }
                    }
                }
                assert!(!points.is_empty(), "{panel:?}");
                assert!(!seen.contains(&points), "{panel:?}");
                seen.push(points);
            }
        }
    }
}
