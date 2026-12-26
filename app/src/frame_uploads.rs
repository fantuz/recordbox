//! What each frame uploads to the GPU, and exact batching of egui meshes (#297 item 6).
//!
//! egui starts a new mesh whenever the clip rectangle or the texture changes. egui_glow then
//! re-specifies one vertex buffer and one index buffer and issues one draw for every mesh, and
//! egui-wgpu sets a scissor and issues one draw for each. Recordbox paints many widgets with
//! their own clip rectangles, so a frame with four decks splits into hundreds of meshes.
//!
//! [`batch`] joins consecutive meshes with the same texture when that cannot change a single
//! pixel. A mesh may move to another clip rectangle only if every triangle it can rasterise lies
//! inside both scissor rectangles, as egui_glow and egui-wgpu compute them. A mesh that cannot
//! cover a pixel inside its own scissor is dropped. A mesh moves back to an earlier draw with
//! its texture only past draws whose pixels it cannot touch, so every pixel still blends the
//! same triangles in the same order.
//!
//! [`install`] runs the batching at the end of every egui pass, before eframe tessellates. The
//! pass tessellates once more than eframe alone, so it is on by default only when OpenGL
//! (egui_glow) draws, where it saves two buffer uploads per joined mesh, and not on AMD's
//! OpenGL driver, where measurements showed it costing more than it saved (#297). egui-wgpu
//! already uploads a frame's vertices at once. `RECORDBOX_MESH_BATCHING=1` turns it on for
//! any renderer and `=0` turns it off, to compare captures.

use eframe::egui;
use egui::epaint::{ClippedPrimitive, ClippedShape, Mesh, Primitive, Shape};
use egui::Rect;
#[cfg(test)]
use egui::{
    epaint::{TextureId, Vertex},
    TexturesDelta,
};

/// What one frame asks the renderer to draw and upload (the benchmark and tests).
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct UploadCounts {
    /// Draw calls with their own vertex and index upload in egui_glow.
    pub meshes: usize,
    pub callbacks: usize,
    pub vertices: usize,
    pub indices: usize,
    /// Vertex and index bytes sent with the meshes (20 and 4 bytes each).
    pub mesh_bytes: usize,
    /// Meshes that start because the clip rectangle changed while the texture stayed the same.
    pub clip_breaks: usize,
    /// Meshes that start because the texture changed.
    pub texture_breaks: usize,
    /// Distinct textures drawn.
    pub textures: usize,
    /// Texture creations or updates in this frame's delta, and their pixel bytes.
    pub texture_sets: usize,
    pub texture_bytes: usize,
    pub texture_frees: usize,
}

#[cfg(test)]
impl UploadCounts {
    /// Count a tessellated frame and its texture delta.
    pub fn of(primitives: &[ClippedPrimitive], textures: &TexturesDelta) -> Self {
        let mut counts = Self::default();
        let mut previous: Option<(Rect, TextureId)> = None;
        let mut seen = Vec::new();
        for primitive in primitives {
            match &primitive.primitive {
                Primitive::Mesh(mesh) => {
                    counts.meshes += 1;
                    counts.vertices += mesh.vertices.len();
                    counts.indices += mesh.indices.len();
                    if let Some((clip, texture)) = previous {
                        if texture != mesh.texture_id {
                            counts.texture_breaks += 1;
                        } else if clip != primitive.clip_rect {
                            counts.clip_breaks += 1;
                        }
                    }
                    if !seen.contains(&mesh.texture_id) {
                        seen.push(mesh.texture_id);
                    }
                    previous = Some((primitive.clip_rect, mesh.texture_id));
                }
                Primitive::Callback(_) => {
                    counts.callbacks += 1;
                    previous = None;
                }
            }
        }
        counts.textures = seen.len();
        counts.mesh_bytes = counts.vertices * std::mem::size_of::<Vertex>()
            + counts.indices * std::mem::size_of::<u32>();
        counts.texture_sets = textures.set.len();
        counts.texture_bytes = textures
            .set
            .iter()
            .map(|(_, delta)| delta.image.width() * delta.image.height() * 4)
            .sum();
        counts.texture_frees = textures.free.len();
        counts
    }
}

/// A rectangle in physical pixels: `[min_x, min_y, max_x, max_y]`.
type PixelRect = [f32; 4];

/// The scissor rectangle egui_glow (`set_clip_rect`) and egui-wgpu (`ScissorRect::new`) set
/// for a clip rectangle. Both then clamp it to the framebuffer, which only intersects it with
/// pixels that are never drawn anyway, so the comparisons below can use it unclamped.
fn scissor(clip: Rect, pixels_per_point: f32) -> PixelRect {
    [
        (pixels_per_point * clip.min.x).round(),
        (pixels_per_point * clip.min.y).round(),
        (pixels_per_point * clip.max.x).round(),
        (pixels_per_point * clip.max.y).round(),
    ]
}

/// Rasterisation covers a pixel when its centre lies in a triangle, so geometry that stays
/// less than half a pixel outside a scissor edge cannot cover a pixel beyond it. One eighth of
/// a pixel is kept back for sub-pixel vertex snapping (at least 1/16 pixel) and rounding.
const SLACK: f32 = 0.5 - 0.125;

/// Every pixel the bounds can cover passes the scissor test.
fn within(bounds: PixelRect, scissor: PixelRect) -> bool {
    bounds[0] >= scissor[0] - SLACK
        && bounds[1] >= scissor[1] - SLACK
        && bounds[2] <= scissor[2] + SLACK
        && bounds[3] <= scissor[3] + SLACK
}

/// No pixel the bounds can cover passes the scissor test.
fn outside(bounds: PixelRect, scissor: PixelRect) -> bool {
    scissor[2] <= scissor[0]
        || scissor[3] <= scissor[1]
        || bounds[2] <= scissor[0] + SLACK
        || bounds[3] <= scissor[1] + SLACK
        || bounds[0] >= scissor[2] - SLACK
        || bounds[1] >= scissor[3] - SLACK
}

/// The vertex bounds in physical pixels, or `None` if a position is not finite (`calc_bounds`
/// would skip a NaN).
fn bounds(mesh: &Mesh, pixels_per_point: f32) -> Option<PixelRect> {
    let mut b = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for v in &mesh.vertices {
        let (x, y) = (v.pos.x * pixels_per_point, v.pos.y * pixels_per_point);
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    (b[0] <= b[2] && b[1] <= b[3]).then_some(b)
}

fn union(a: PixelRect, b: PixelRect) -> PixelRect {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

struct Open {
    /// Set once a mesh in the batch is cut by its scissor: every other mesh in the batch lies
    /// inside that scissor. Until then each mesh lies inside its own scissor, and the batch can
    /// use any scissor that contains `bounds`.
    pinned: Option<(Rect, PixelRect)>,
    /// Union of the clip rectangles of an unpinned batch. Its scissor contains every member's.
    clips: Rect,
    /// The members in drawing order, all with one texture. They are joined only when needed:
    /// eframe's own tessellation joins consecutive meshes with the same clip and texture.
    meshes: Vec<Mesh>,
    bounds: PixelRect,
}

impl Open {
    fn new(clip: Rect, scissor: PixelRect, mesh: Mesh, bounds: PixelRect) -> Self {
        let pinned = (!within(bounds, scissor)).then_some((clip, scissor));
        Self {
            pinned,
            clips: clip,
            meshes: vec![mesh],
            bounds,
        }
    }

    /// Take the next mesh if it draws the same pixels under the batch's scissor.
    fn join(&mut self, clip: Rect, s: PixelRect, mesh: Mesh, b: PixelRect) -> Result<(), Mesh> {
        if self.meshes[0].texture_id != mesh.texture_id {
            return Err(mesh);
        }
        let unclipped = within(b, s);
        match self.pinned {
            Some((_, pin)) if pin == s || (unclipped && within(b, pin)) => {}
            Some(_) => return Err(mesh),
            None if unclipped => self.clips = self.clips.union(clip),
            // Everything drawn so far fits this mesh's scissor: the batch takes it.
            None if within(self.bounds, s) => self.pinned = Some((clip, s)),
            None => return Err(mesh),
        }
        self.bounds = union(self.bounds, b);
        self.meshes.push(mesh);
        Ok(())
    }

    fn region(&self) -> PixelRect {
        region(self.bounds, self.pinned.map(|(_, s)| s))
    }

    fn clip(&self) -> Rect {
        self.pinned.map_or(self.clips, |(clip, _)| clip)
    }

    #[cfg(test)]
    fn close(self) -> ClippedPrimitive {
        let clip_rect = self.clip();
        let mut meshes = self.meshes.into_iter();
        let mut mesh = meshes.next().expect("a batch has a mesh");
        for next in meshes {
            mesh.append(next);
        }
        ClippedPrimitive {
            clip_rect,
            primitive: Primitive::Mesh(mesh),
        }
    }
}

/// How many earlier draws a mesh may move back past to join a draw with its texture.
const LOOK_BACK: usize = 16;

/// The pixels a mesh with these bounds can cover under this scissor, as inclusive pixel
/// indices `[x0, y0, x1, y1]`. Draws whose pixels don't overlap can be drawn in either order.
fn region(bounds: PixelRect, scissor: Option<PixelRect>) -> PixelRect {
    // A covered pixel's centre lies within the bounds, give or take vertex snapping.
    const SNAP: f32 = 0.125;
    let first = |v: f32| (v - 0.5 - SNAP).ceil();
    let last = |v: f32| (v - 0.5 + SNAP).floor();
    let r = [
        first(bounds[0]),
        first(bounds[1]),
        last(bounds[2]),
        last(bounds[3]),
    ];
    match scissor {
        Some(s) => [
            r[0].max(s[0]),
            r[1].max(s[1]),
            r[2].min(s[2] - 1.0),
            r[3].min(s[3] - 1.0),
        ],
        None => r,
    }
}

fn overlap(a: PixelRect, b: PixelRect) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

enum Draw {
    Batch(Open),
    /// A callback or a mesh without finite bounds: nothing moves past it.
    Fixed(ClippedPrimitive),
}

/// Join meshes that can share a draw without changing any pixel (see the module
/// documentation), and drop meshes that cannot draw a pixel. A mesh that cannot join the
/// previous draw may join an earlier one with its texture if it touches none of the pixels of
/// the draws in between. Callbacks stay where they are.
#[cfg(test)]
pub fn batch(primitives: Vec<ClippedPrimitive>, pixels_per_point: f32) -> Vec<ClippedPrimitive> {
    batch_draws(primitives, pixels_per_point)
        .into_iter()
        .map(|draw| match draw {
            Draw::Batch(open) => open.close(),
            Draw::Fixed(primitive) => primitive,
        })
        .collect()
}

fn batch_draws(primitives: Vec<ClippedPrimitive>, pixels_per_point: f32) -> Vec<Draw> {
    let mut out: Vec<Draw> = Vec::with_capacity(primitives.len());
    for ClippedPrimitive {
        clip_rect,
        primitive,
    } in primitives
    {
        let mesh = match primitive {
            Primitive::Mesh(mesh) => mesh,
            callback @ Primitive::Callback(_) => {
                out.push(Draw::Fixed(ClippedPrimitive {
                    clip_rect,
                    primitive: callback,
                }));
                continue;
            }
        };
        let s = scissor(clip_rect, pixels_per_point);
        let Some(b) = bounds(&mesh, pixels_per_point) else {
            // Nothing measurable: keep it as it is, in its own draw.
            if !mesh.indices.is_empty() {
                out.push(Draw::Fixed(ClippedPrimitive {
                    clip_rect,
                    primitive: Primitive::Mesh(mesh),
                }));
            }
            continue;
        };
        if mesh.indices.is_empty() || outside(b, s) {
            continue;
        }
        let reach = region(b, Some(s));
        let mut mesh = Some(mesh);
        for draw in out.iter_mut().rev().take(LOOK_BACK) {
            let Draw::Batch(open) = draw else { break };
            match open.join(clip_rect, s, mesh.take().expect("unplaced mesh"), b) {
                Ok(()) => break,
                Err(back) => mesh = Some(back),
            }
            if overlap(reach, open.region()) {
                break;
            }
        }
        if let Some(mesh) = mesh {
            out.push(Draw::Batch(Open::new(clip_rect, s, mesh, b)));
        }
    }
    out
}

/// For tests: one value per pixel of a `width`×`height` framebuffer that identifies the
/// triangles covering its centre, in drawing order, after the scissor test. Edges count as
/// inside, which is stricter than any fill rule. Equal results mean every pixel blends the same
/// triangles in the same order.
#[cfg(test)]
pub(crate) fn coverage_fingerprint(
    primitives: &[ClippedPrimitive],
    pixels_per_point: f32,
    width: usize,
    height: usize,
) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    let mut pixels = vec![0u64; width * height];
    for p in primitives {
        let Primitive::Mesh(mesh) = &p.primitive else {
            continue;
        };
        let s = scissor(p.clip_rect, pixels_per_point);
        for tri in mesh.indices.chunks_exact(3) {
            let v = [0, 1, 2].map(|i| mesh.vertices[tri[i] as usize]);
            let pos = v.map(|v| (v.pos.x * pixels_per_point, v.pos.y * pixels_per_point));
            if pos.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
                continue;
            }
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            mesh.texture_id.hash(&mut hasher);
            for v in &v {
                [v.pos.x, v.pos.y, v.uv.x, v.uv.y]
                    .map(f32::to_bits)
                    .hash(&mut hasher);
                v.color.to_array().hash(&mut hasher);
            }
            let id = hasher.finish();
            let xs = pos.map(|p| p.0);
            let ys = pos.map(|p| p.1);
            let (min_x, max_x) = (
                xs.into_iter().fold(f32::INFINITY, f32::min),
                xs.into_iter().fold(f32::NEG_INFINITY, f32::max),
            );
            let (min_y, max_y) = (
                ys.into_iter().fold(f32::INFINITY, f32::min),
                ys.into_iter().fold(f32::NEG_INFINITY, f32::max),
            );
            let x0 = (min_x - 0.5).ceil().max(s[0]).max(0.0);
            let y0 = (min_y - 0.5).ceil().max(s[1]).max(0.0);
            let x1 = (max_x - 0.5)
                .floor()
                .min(s[2] - 1.0)
                .min(width as f32 - 1.0);
            let y1 = (max_y - 0.5)
                .floor()
                .min(s[3] - 1.0)
                .min(height as f32 - 1.0);
            if x1 < x0 || y1 < y0 {
                continue;
            }
            let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
                (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
            };
            for y in y0 as usize..=y1 as usize {
                for x in x0 as usize..=x1 as usize {
                    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let d = [
                        edge(pos[0], pos[1], cx, cy),
                        edge(pos[1], pos[2], cx, cy),
                        edge(pos[2], pos[0], cx, cy),
                    ];
                    if d.iter().all(|&d| d >= 0.0) || d.iter().all(|&d| d <= 0.0) {
                        let px = &mut pixels[y * width + x];
                        *px = (*px ^ id).wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
            }
        }
    }
    pixels
}

/// The batched shapes for one pass, as eframe will tessellate them again. The members of a
/// batch keep their own meshes and share the batch's clip rectangle, so eframe joins them with
/// a single copy.
pub fn batch_shapes(
    shapes: Vec<ClippedShape>,
    pixels_per_point: f32,
    tessellate: impl FnOnce(Vec<ClippedShape>) -> Vec<ClippedPrimitive>,
) -> Vec<ClippedShape> {
    let mut out = Vec::new();
    for draw in batch_draws(tessellate(shapes), pixels_per_point) {
        match draw {
            Draw::Batch(open) => {
                let clip_rect = open.clip();
                out.extend(open.meshes.into_iter().map(|mesh| ClippedShape {
                    clip_rect,
                    shape: Shape::mesh(mesh),
                }));
            }
            Draw::Fixed(ClippedPrimitive {
                clip_rect,
                primitive,
            }) => out.push(ClippedShape {
                clip_rect,
                shape: match primitive {
                    Primitive::Mesh(mesh) => Shape::mesh(mesh),
                    Primitive::Callback(callback) => Shape::Callback(callback),
                },
            }),
        }
    }
    out
}

fn state_id() -> egui::Id {
    egui::Id::new("recordbox-mesh-batching")
}

/// The painter that draws a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Painter {
    /// egui_glow re-specifies a vertex and an index buffer for every mesh.
    Glow,
    /// egui_glow on AMD's OpenGL driver. Joining cost more frame CPU than it saved on a
    /// Radeon Vega 8, unlike Intel's and NVIDIA's drivers (#297), so it stays off by default.
    GlowAmd,
    /// egui-wgpu writes every vertex of a frame in one staging upload; a mesh costs a draw
    /// call and a scissor change.
    Wgpu,
}

/// Whether `GL_VENDOR` and `GL_RENDERER` name AMD's OpenGL driver: "ATI Technologies Inc."
/// on Windows and macOS, "AMD" or Mesa's radeonsi with a Radeon renderer on Linux.
fn amd_opengl(vendor: &str, renderer: &str) -> bool {
    let words = |s: &str| {
        s.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
    };
    let (vendor, renderer) = (words(vendor), words(renderer));
    vendor.windows(2).any(|w| w == ["ati", "technologies"])
        || vendor.iter().any(|w| w == "amd")
        || renderer
            .iter()
            .any(|w| matches!(w.as_str(), "amd" | "radeon" | "radeonsi"))
}

impl Painter {
    pub fn of(cc: &eframe::CreationContext<'_>) -> Self {
        use eframe::glow::{self, HasContext};
        let Some(gl) = cc.gl.as_ref() else {
            return Self::Wgpu;
        };
        // SAFETY: eframe makes the context current before it creates the app, and these two
        // queries (OpenGL 1.1) only read strings, as `log_gl_driver` and egui_glow do.
        let (vendor, renderer) = unsafe {
            (
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
            )
        };
        if amd_opengl(&vendor, &renderer) {
            Self::GlowAmd
        } else {
            Self::Glow
        }
    }
}

/// Whether to join meshes: by default only for Glow, where each mesh costs two buffer uploads,
/// and not on AMD's OpenGL driver, where the extra tessellation cost more than it saved.
/// `RECORDBOX_MESH_BATCHING=1` (`on`, `true`) turns it on and `=0` (`off`, `false`) turns it
/// off for any painter. Other values keep the default.
fn enabled_for(painter: Painter, setting: Option<&str>) -> bool {
    match setting.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false") => false,
        Some("1" | "on" | "true") => true,
        _ => painter == Painter::Glow,
    }
}

/// Batch the passes of this window's context from now on, if the painter and
/// `RECORDBOX_MESH_BATCHING` call for it. Returns whether it is on. A second call on the same
/// context changes nothing. A new renderer means a new context, which needs its own call.
pub fn install(ctx: &egui::Context, painter: Painter) -> bool {
    install_with(
        ctx,
        painter,
        std::env::var("RECORDBOX_MESH_BATCHING").ok().as_deref(),
    )
}

fn install_with(ctx: &egui::Context, painter: Painter, setting: Option<&str>) -> bool {
    if let Some(on) = ctx.data_mut(|d| d.get_temp::<bool>(state_id())) {
        return on;
    }
    let on = enabled_for(painter, setting);
    set_enabled(ctx, on);
    ctx.on_end_pass("recordbox mesh batching", std::sync::Arc::new(end_pass));
    on
}

/// Turn batching on or off for an installed context (tests and A/B captures).
pub fn set_enabled(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(state_id(), on));
}

pub fn enabled(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(state_id()))
        .unwrap_or(false)
}

/// Runs after the application has painted the pass and before egui collects its shapes. All
/// layers are collected in egui's own order with their transforms, then put back as one layer.
fn end_pass(ctx: &egui::Context) {
    if !enabled(ctx) {
        return;
    }
    let pixels_per_point = ctx.pixels_per_point();
    let (order, to_global) =
        ctx.memory(|m| (m.layer_ids().collect::<Vec<_>>(), m.to_global.clone()));
    let shapes = ctx.graphics_mut(|g| g.drain(&order, &to_global));
    if shapes.is_empty() {
        return;
    }
    let batched = batch_shapes(shapes, pixels_per_point, |shapes| {
        ctx.tessellate(shapes, pixels_per_point)
    });
    let layer = egui::LayerId::new(egui::Order::Background, state_id());
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for ClippedShape { clip_rect, shape } in batched {
            list.add(clip_rect, shape);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::ImageDelta;
    use egui::TextureOptions;
    use egui::{pos2, vec2, Color32, ColorImage};

    fn quad(rect: Rect, texture: TextureId) -> Mesh {
        let mut mesh = Mesh::with_texture(texture);
        mesh.add_rect_with_uv(
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        mesh
    }

    fn prim(clip: Rect, mesh: Mesh) -> ClippedPrimitive {
        ClippedPrimitive {
            clip_rect: clip,
            primitive: Primitive::Mesh(mesh),
        }
    }

    fn r(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    const FONT: TextureId = TextureId::Managed(0);
    const IMAGE: TextureId = TextureId::Managed(7);

    #[test]
    fn counts_meshes_breaks_and_uploads_of_a_fixed_frame() {
        let frame = vec![
            prim(
                r(0.0, 0.0, 100.0, 100.0),
                quad(r(10.0, 10.0, 20.0, 20.0), FONT),
            ),
            prim(
                r(0.0, 0.0, 50.0, 50.0),
                quad(r(10.0, 10.0, 20.0, 20.0), FONT),
            ),
            prim(
                r(0.0, 0.0, 50.0, 50.0),
                quad(r(30.0, 10.0, 40.0, 20.0), IMAGE),
            ),
            prim(
                r(0.0, 0.0, 50.0, 50.0),
                quad(r(30.0, 30.0, 40.0, 40.0), FONT),
            ),
        ];
        let mut textures = TexturesDelta::default();
        textures.set.push((
            IMAGE,
            ImageDelta::full(
                ColorImage::new([8, 4], Color32::RED),
                TextureOptions::LINEAR,
            ),
        ));
        textures.free.push(TextureId::Managed(3));
        let counts = UploadCounts::of(&frame, &textures);
        assert_eq!(
            counts,
            UploadCounts {
                meshes: 4,
                callbacks: 0,
                vertices: 16,
                indices: 24,
                mesh_bytes: 16 * 20 + 24 * 4,
                clip_breaks: 1,
                texture_breaks: 2,
                textures: 2,
                texture_sets: 1,
                texture_bytes: 8 * 4 * 4,
                texture_frees: 1,
            }
        );
        // The font quads share one draw: the last one touches no pixel of the image.
        let batched = batch(frame, 1.0);
        let after = UploadCounts::of(&batched, &TexturesDelta::default());
        assert_eq!((after.meshes, after.vertices, after.indices), (2, 16, 24));
    }

    #[test]
    fn a_mesh_moves_back_only_past_draws_whose_pixels_it_cannot_touch() {
        let all = r(0.0, 0.0, 200.0, 200.0);
        let frame = |c: Rect| {
            vec![
                prim(all, quad(r(0.0, 0.0, 10.0, 10.0), FONT)),
                prim(all, quad(r(50.0, 50.0, 60.0, 60.0), IMAGE)),
                prim(all, quad(c, FONT)),
            ]
        };
        // No pixel in common with the image, even beside it: drawn with the first quad.
        for c in [
            r(100.0, 100.0, 110.0, 110.0),
            r(61.0, 50.0, 70.0, 60.0),
            r(60.2, 50.0, 70.0, 60.0),
        ] {
            let moved = batch(frame(c), 1.0);
            assert_eq!(moved.len(), 2, "{c:?}");
            let Primitive::Mesh(first) = &moved[0].primitive else {
                panic!()
            };
            assert_eq!((first.texture_id, first.vertices.len()), (FONT, 8));
            let Primitive::Mesh(last) = &moved[1].primitive else {
                panic!()
            };
            assert_eq!(last.texture_id, IMAGE);
        }
        // Over the image, or sharing its last column of pixel centres: it stays after it.
        for c in [r(55.0, 55.0, 70.0, 70.0), r(59.4, 50.0, 70.0, 60.0)] {
            assert_eq!(batch(frame(c), 1.0).len(), 3, "{c:?}");
        }
        // Nothing moves past a mesh it cannot measure.
        let mut broken = frame(r(100.0, 100.0, 110.0, 110.0));
        let Primitive::Mesh(image) = &mut broken[1].primitive else {
            panic!()
        };
        image.vertices[0].pos.x = f32::NAN;
        assert_eq!(batch(broken, 1.0).len(), 3);
    }

    #[test]
    fn a_mesh_moves_to_another_scissor_only_if_neither_clips_it() {
        let outer = r(0.0, 0.0, 100.0, 100.0);
        let inner = r(10.0, 10.0, 30.0, 30.0);
        // Inside both: joins the batch under the batch's scissor.
        let joined = batch(
            vec![
                prim(outer, quad(r(0.0, 0.0, 5.0, 5.0), FONT)),
                prim(inner, quad(r(12.0, 12.0, 20.0, 20.0), FONT)),
            ],
            1.0,
        );
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].clip_rect, outer);
        // Cut by its own clip: a larger scissor would draw more of it.
        let cut = batch(
            vec![
                prim(outer, quad(r(0.0, 0.0, 5.0, 5.0), FONT)),
                prim(inner, quad(r(12.0, 12.0, 40.0, 20.0), FONT)),
            ],
            1.0,
        );
        assert_eq!(cut.len(), 2);
        // An unclipped batch takes the scissor of a mesh it cuts when everything fits inside it.
        let moved = batch(
            vec![
                prim(outer, quad(r(12.0, 12.0, 14.0, 14.0), FONT)),
                prim(inner, quad(r(20.0, 12.0, 40.0, 20.0), FONT)),
            ],
            1.0,
        );
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].clip_rect, inner);
        // ...but not when something drawn earlier depends on the batch's scissor.
        let kept = batch(
            vec![
                prim(inner, quad(r(0.0, 12.0, 14.0, 14.0), FONT)),
                prim(outer, quad(r(50.0, 50.0, 140.0, 60.0), FONT)),
            ],
            1.0,
        );
        assert_eq!(kept.len(), 2);
        // Different textures never share a draw.
        let textures = batch(
            vec![
                prim(outer, quad(r(0.0, 0.0, 5.0, 5.0), FONT)),
                prim(outer, quad(r(0.0, 0.0, 5.0, 5.0), IMAGE)),
            ],
            1.0,
        );
        assert_eq!(textures.len(), 2);
    }

    #[test]
    fn clips_with_the_same_scissor_join_and_invisible_meshes_are_dropped() {
        // Sub-pixel differences that both backends round to the same scissor.
        let a = r(10.2, 10.0, 90.4, 50.0);
        let b = r(9.8, 10.0, 90.0, 50.3);
        let same = batch(
            vec![
                prim(a, quad(r(0.0, 0.0, 200.0, 20.0), FONT)),
                prim(b, quad(r(0.0, 0.0, 200.0, 20.0), FONT)),
            ],
            1.0,
        );
        assert_eq!(same.len(), 1);
        // Outside its scissor, empty scissor, no triangles.
        let gone = batch(
            vec![
                prim(
                    r(0.0, 0.0, 10.0, 10.0),
                    quad(r(20.0, 20.0, 30.0, 30.0), FONT),
                ),
                prim(r(5.0, 5.0, 5.2, 50.0), quad(r(0.0, 0.0, 30.0, 30.0), FONT)),
                prim(r(0.0, 0.0, 10.0, 10.0), Mesh::default()),
            ],
            1.0,
        );
        assert!(gone.is_empty());
    }

    #[test]
    fn the_half_pixel_slack_respects_pixel_centres_at_fractional_scales() {
        let outer = r(0.0, 0.0, 100.0, 100.0);
        // Clip edge at 10 pt = 12.5 px at 1.25, rounded to 13 px (half away from zero).
        let clip = r(0.0, 0.0, 10.0, 10.0);
        let edge = |x1: f32| {
            batch(
                vec![
                    // Outside the small clip, so the batch cannot take that clip.
                    prim(outer, quad(r(40.0, 40.0, 41.0, 41.0), FONT)),
                    prim(clip, quad(r(1.0, 1.0, x1, 2.0), FONT)),
                ],
                1.25,
            )
        };
        // 13.3 px: the pixel at 13 (centre 13.5) stays uncovered, so the clip changes nothing.
        assert_eq!(edge(13.3 / 1.25).len(), 1);
        // 13.5 px reaches that pixel centre (a feathered fill ending half a pixel beyond its
        // clip does): only the 13 px scissor hides it.
        assert_eq!(edge(13.5 / 1.25).len(), 2);
    }

    /// Software check: every pixel centre must see the same triangles in the same order.
    #[test]
    fn batching_never_changes_which_triangles_reach_a_pixel() {
        fn covers(v: [egui::Pos2; 3], p: egui::Pos2) -> bool {
            // Inclusive edges: stricter than any fill rule.
            let e = |a: egui::Pos2, b: egui::Pos2| {
                (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
            };
            let (d0, d1, d2) = (e(v[0], v[1]), e(v[1], v[2]), e(v[2], v[0]));
            (d0 >= 0.0 && d1 >= 0.0 && d2 >= 0.0) || (d0 <= 0.0 && d1 <= 0.0 && d2 <= 0.0)
        }
        fn raster(prims: &[ClippedPrimitive], ppp: f32, size: usize) -> Vec<Vec<[u32; 6]>> {
            let mut pixels = vec![Vec::new(); size * size];
            for p in prims {
                let Primitive::Mesh(mesh) = &p.primitive else {
                    continue;
                };
                let s = scissor(p.clip_rect, ppp);
                for tri in mesh.indices.chunks(3) {
                    let v = [0, 1, 2].map(|i| mesh.vertices[tri[i] as usize]);
                    let pos = v.map(|v| (v.pos.to_vec2() * ppp).to_pos2());
                    // Identify a triangle by its vertices, independent of mesh boundaries.
                    let id = [pos[0].x, pos[0].y, pos[1].x, pos[1].y, pos[2].x, pos[2].y]
                        .map(f32::to_bits);
                    for y in 0..size {
                        for x in 0..size {
                            let (fx, fy) = (x as f32, y as f32);
                            if fx < s[0] || fx >= s[2] || fy < s[1] || fy >= s[3] {
                                continue;
                            }
                            if covers(pos, pos2(fx + 0.5, fy + 0.5)) {
                                pixels[y * size + x].push(id);
                            }
                        }
                    }
                }
            }
            pixels
        }
        // A small deterministic generator, so failures reproduce.
        let mut seed = 0x2545_f491_u32;
        let mut next = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        for case in 0..300 {
            let ppp = [1.0, 1.25, 1.5, 2.0][case % 4];
            let size = 48;
            let points = size as f32 / ppp;
            let mut frame = Vec::new();
            for _ in 0..(2 + next(10)) {
                let q = |n: &mut dyn FnMut(u32) -> u32| n(points as u32 * 8) as f32 / 8.0;
                let (x0, y0) = (q(&mut next), q(&mut next));
                let clip = if next(3) == 0 {
                    Rect::EVERYTHING
                } else {
                    r(x0, y0, x0 + q(&mut next), y0 + q(&mut next))
                };
                let (a, b) = (q(&mut next), q(&mut next));
                let shape = r(
                    a,
                    b,
                    a + q(&mut next) / 2.0 + 0.1,
                    b + q(&mut next) / 2.0 + 0.1,
                );
                let texture = if next(4) == 0 { IMAGE } else { FONT };
                let mut mesh = quad(shape, texture);
                // Some triangles with sloped edges, as feathering produces.
                if next(2) == 0 {
                    for pos in [
                        shape.min + vec2(-0.3, 0.2),
                        shape.max + vec2(0.4, -0.1),
                        pos2(shape.min.x, shape.max.y + 0.45),
                    ] {
                        mesh.vertices.push(Vertex {
                            pos,
                            uv: pos2(0.0, 0.0),
                            color: Color32::RED,
                        });
                    }
                    mesh.add_triangle(4, 5, 6);
                }
                frame.push(prim(clip, mesh));
            }
            let before = raster(&frame, ppp, size);
            let batched = batch(frame.clone(), ppp);
            assert!(batched.len() <= frame.len());
            assert_eq!(before, raster(&batched, ppp, size), "case {case}");
        }
    }

    #[test]
    fn installed_batching_runs_at_the_end_of_each_pass() {
        let ctx = egui::Context::default();
        assert!(install_with(&ctx, Painter::Glow, None));
        assert!(
            install_with(&ctx, Painter::Wgpu, Some("0")),
            "installed once"
        );
        let input = || egui::RawInput {
            screen_rect: Some(r(0.0, 0.0, 400.0, 300.0)),
            ..Default::default()
        };
        let paint = |ctx: &egui::Context| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            for i in 0..20 {
                let x = 10.0 + 15.0 * i as f32;
                // Each widget in its own clip rectangle, as panels and rows do.
                painter
                    .with_clip_rect(r(x - 2.0, 0.0, x + 12.0, 300.0))
                    .rect_filled(r(x, 20.0, x + 10.0, 40.0), 0.0_f32, Color32::from_gray(90));
            }
            egui::Area::new(egui::Id::new("toast"))
                .fixed_pos(pos2(20.0, 200.0))
                .show(ctx, |ui| {
                    ui.label("on top");
                });
        };
        let raw = {
            set_enabled(&ctx, false);
            // An area is laid out invisibly in its first pass.
            let _ = ctx.run(input(), paint);
            let output = ctx.run(input(), paint);
            ctx.tessellate(output.shapes, output.pixels_per_point)
        };
        set_enabled(&ctx, true);
        let output = ctx.run(input(), paint);
        let batched = ctx.tessellate(output.shapes, output.pixels_per_point);
        let (before, after) = (
            UploadCounts::of(&raw, &Default::default()),
            UploadCounts::of(&batched, &Default::default()),
        );
        assert!(before.meshes >= 20, "{before:?}");
        assert!(after.meshes < 4, "{after:?}");
        assert_eq!(before.vertices, after.vertices);
        assert_eq!(before.indices, after.indices);
    }

    #[test]
    fn opengl_on_amd_keeps_egui_meshes_unless_asked() {
        // GL_VENDOR and GL_RENDERER as the drivers report them.
        for (vendor, renderer, amd) in [
            (
                "ATI Technologies Inc.",
                "AMD Radeon(TM) Vega 8 Graphics",
                true,
            ),
            (
                "ATI Technologies Inc.",
                "AMD Radeon Pro 5500M OpenGL Engine",
                true,
            ),
            (
                "AMD",
                "AMD Radeon RX 6600 (radeonsi, navi23, LLVM 15.0.7, DRM 3.49, 6.1.0)",
                true,
            ),
            (
                "X.Org",
                "AMD Radeon RX 580 Series (polaris10, LLVM 15.0.6, DRM 3.42)",
                true,
            ),
            ("NVIDIA Corporation", "Quadro P2000/PCIe/SSE2", false),
            ("Intel", "Intel(R) UHD Graphics 630", false),
            ("Intel", "Mesa Intel(R) UHD Graphics 620 (KBL GT2)", false),
            ("Mesa", "llvmpipe (LLVM 17.0.6, 256 bits)", false),
            ("Apple", "Apple M2", false),
            ("", "", false),
        ] {
            assert_eq!(amd_opengl(vendor, renderer), amd, "{vendor} | {renderer}");
        }
        for (setting, on) in [
            (None, false),
            (Some("1"), true),
            (Some("on"), true),
            (Some("0"), false),
        ] {
            assert_eq!(enabled_for(Painter::GlowAmd, setting), on, "{setting:?}");
        }
        let ctx = egui::Context::default();
        assert!(!install_with(&ctx, Painter::GlowAmd, None));
        assert!(!enabled(&ctx));
    }

    #[test]
    fn mesh_joining_is_on_for_opengl_and_follows_the_environment() {
        let cases = [
            (Painter::Glow, None, true),
            (Painter::Wgpu, None, false),
            (Painter::Wgpu, Some("1"), true),
            (Painter::Wgpu, Some(" On "), true),
            (Painter::Wgpu, Some("true"), true),
            (Painter::Glow, Some("0"), false),
            (Painter::Glow, Some("OFF"), false),
            (Painter::Wgpu, Some("false"), false),
            (Painter::Glow, Some(""), true),
            (Painter::Wgpu, Some("yes please"), false),
        ];
        for (painter, setting, on) in cases {
            assert_eq!(enabled_for(painter, setting), on, "{painter:?} {setting:?}");
        }
        // A context drawn by wgpu keeps egui's meshes unless asked; a Glow one joins them.
        for (painter, setting, on) in [
            (Painter::Wgpu, None, false),
            (Painter::Wgpu, Some("1"), true),
            (Painter::Glow, None, true),
            (Painter::Glow, Some("0"), false),
        ] {
            let ctx = egui::Context::default();
            assert_eq!(install_with(&ctx, painter, setting), on);
            assert_eq!(enabled(&ctx), on, "{painter:?} {setting:?}");
        }
    }
}
