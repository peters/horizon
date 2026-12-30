//! Sharp text on a canvas that is not at 100% zoom.
//!
//! egui draws a layer with a zoom transform by scaling the finished glyph
//! pictures, so the text of a zoomed canvas looks blurred. This plugin
//! rasterises the visible text again at its size on the screen, once the zoom
//! has rested for [`SETTLE_SECS`]. Only the glyph pictures change: the line
//! breaks, the backgrounds and the size of each text stay those of the
//! original layout. See `docs/architecture/zoomed-text.md`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::emath::TSTransform;
use egui::epaint::{ClippedShape, TextShape};
use egui::layers::ShapeIdx;
use egui::text::LayoutJob;
use egui::{Context, Galley, LayerId, Rect, Shape, Ui, ViewportId, vec2};

/// How long a zoom must rest before its text is rasterised again.
const SETTLE_SECS: f64 = 0.15;
/// The time that one pass may use for new layouts. The remaining text of the
/// screen follows in the next passes.
const LAYOUT_BUDGET: Duration = Duration::from_millis(4);
/// Text below this size on the screen, in pixels, stays as it is.
const MIN_PIXELS: f32 = 5.0;
/// Text above this size on the screen, in pixels, would fill the glyph atlas.
const MAX_PIXELS: f32 = 96.0;
/// A scale this close to 1 does not blur.
const SAME_SCALE: f32 = 0.001;

/// The address of the original galley, which the entry keeps alive, and its scale.
type GalleyKey = (usize, u32);

struct SharpGalley {
    original: Arc<Galley>,
    /// `None` when the text cannot be replaced glyph for glyph.
    sharp: Option<Arc<Galley>>,
    used_in_pass: u64,
}

#[derive(Default)]
struct ViewportText {
    /// The scale of each zoomed layer, and when it changed.
    scales: HashMap<LayerId, (f32, f64)>,
    galleys: HashMap<GalleyKey, SharpGalley>,
    atlas_epoch: u64,
}

/// See the module documentation.
#[derive(Default)]
pub(crate) struct ZoomedText {
    viewports: HashMap<ViewportId, ViewportText>,
}

impl egui::Plugin for ZoomedText {
    fn debug_name(&self) -> &'static str {
        "horizon::zoomed_text"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if ctx.viewport_id() == ViewportId::ROOT {
            self.forget_closed_viewports(&ctx);
        }
        self.viewports.entry(ctx.viewport_id()).or_default().sharpen(&ctx);
    }
}

impl ZoomedText {
    /// A closed window has no more passes, so it cannot release its own text.
    fn forget_closed_viewports(&mut self, ctx: &Context) {
        ctx.input(|input| self.viewports.retain(|id, _| input.raw.viewports.contains_key(id)));
    }
}

impl ViewportText {
    #[profiling::function]
    fn sharpen(&mut self, ctx: &Context) {
        let layers = self.settled_layers(ctx);
        if layers.is_empty() {
            self.galleys.clear();
            return;
        }
        let epoch = crate::typeface::font_atlas_epoch(ctx);
        if self.atlas_epoch != epoch {
            self.atlas_epoch = epoch;
            self.galleys.clear();
        }

        let pass = ctx.cumulative_pass_nr();
        let pixels_per_point = ctx.pixels_per_point();
        let mut missing = Vec::new();
        ctx.graphics(|graphics| {
            for &(layer, transform) in &layers {
                let Some(list) = graphics.get(layer) else { continue };
                for ClippedShape { clip_rect, shape, .. } in list.all_entries() {
                    self.collect(shape, *clip_rect, transform.scaling, pass, &mut missing);
                }
            }
        });

        let started = Instant::now();
        for (key, original, scale) in missing {
            if self.galleys.contains_key(&key) {
                continue;
            }
            if started.elapsed() > LAYOUT_BUDGET {
                ctx.request_repaint();
                break;
            }
            let sharp = sharp_galley(ctx, &original, scale, pixels_per_point).map(Arc::new);
            self.galleys.insert(
                key,
                SharpGalley {
                    original,
                    sharp,
                    used_in_pass: pass,
                },
            );
        }

        ctx.graphics_mut(|graphics| {
            for &(layer, transform) in &layers {
                let Some(list) = graphics.get_mut(layer) else { continue };
                for index in 0..list.next_idx().0 {
                    list.mutate_shape(ShapeIdx(index), |clipped| {
                        self.replace(&mut clipped.shape, transform.scaling);
                    });
                }
            }
        });
        self.galleys.retain(|_, galley| galley.used_in_pass == pass);
    }

    /// The zoomed layers whose scale has rested, with their transforms.
    fn settled_layers(&mut self, ctx: &Context) -> Vec<(LayerId, TSTransform)> {
        let now = ctx.input(|input| input.time);
        let zoomed: Vec<(LayerId, TSTransform)> = ctx.memory(|memory| {
            memory
                .layer_ids()
                .filter_map(|layer| Some((layer, *memory.to_global.get(&layer)?)))
                .filter(|(_, transform)| transform.scaling > 0.0 && (transform.scaling - 1.0).abs() > SAME_SCALE)
                .collect()
        });
        self.scales
            .retain(|layer, _| zoomed.iter().any(|(zoomed_layer, _)| zoomed_layer == layer));
        let mut wait = None::<f64>;
        let settled = zoomed
            .into_iter()
            .filter(|(layer, transform)| {
                let entry = self.scales.entry(*layer).or_insert((transform.scaling, now));
                if entry.0.to_bits() != transform.scaling.to_bits() {
                    *entry = (transform.scaling, now);
                }
                let remaining = SETTLE_SECS - (now - entry.1);
                if remaining > 0.0 {
                    wait = Some(wait.map_or(remaining, |shortest| shortest.min(remaining)));
                }
                remaining <= 0.0
            })
            .collect();
        if let Some(wait) = wait {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        }
        settled
    }

    fn collect(
        &mut self,
        shape: &Shape,
        clip_rect: Rect,
        scale: f32,
        pass: u64,
        missing: &mut Vec<(GalleyKey, Arc<Galley>, f32)>,
    ) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.collect(shape, clip_rect, scale, pass, missing);
                }
            }
            Shape::Text(text) if text.angle == 0.0 && clip_rect.intersects(text.visual_bounding_rect()) => {
                let key = galley_key(&text.galley, scale);
                if let Some(known) = self.galleys.get_mut(&key) {
                    known.used_in_pass = pass;
                } else {
                    missing.push((key, text.galley.clone(), scale));
                }
            }
            _ => {}
        }
    }

    fn replace(&self, shape: &mut Shape, scale: f32) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.replace(shape, scale);
                }
            }
            Shape::Text(TextShape { galley, angle, .. }) if *angle == 0.0 => {
                if let Some(known) = self.galleys.get(&galley_key(galley, scale))
                    && let Some(sharp) = &known.sharp
                {
                    debug_assert!(Arc::ptr_eq(&known.original, galley));
                    *galley = sharp.clone();
                }
            }
            _ => {}
        }
    }
}

fn galley_key(galley: &Arc<Galley>, scale: f32) -> GalleyKey {
    (Arc::as_ptr(galley).addr(), scale.to_bits())
}

/// `original` with the glyph pictures of a layout at `scale` times its size,
/// in the coordinates of `original`. The scale transform of the layer then
/// puts each picture on whole pixels at its own size.
///
/// `None` when the scaled layout does not have the same rows and glyphs.
fn sharp_galley(ctx: &Context, original: &Galley, scale: f32, pixels_per_point: f32) -> Option<Galley> {
    let pixels = |size: f32| size * scale * pixels_per_point;
    if original.is_empty()
        || !original
            .job
            .sections
            .iter()
            .all(|section| (MIN_PIXELS..=MAX_PIXELS).contains(&pixels(section.format.font_id.size)))
    {
        return None;
    }
    let scaled = ctx.fonts_mut(|fonts| fonts.layout_job(scaled_job(&original.job, scale)));
    if scaled.rows.len() != original.rows.len() {
        return None;
    }

    let mut sharp = original.clone();
    for (placed, scaled_row) in sharp.rows.iter_mut().zip(&scaled.rows) {
        let same_glyphs = placed.glyphs.len() == scaled_row.glyphs.len()
            && placed.visuals.glyph_vertex_range.len() == scaled_row.visuals.glyph_vertex_range.len();
        let same_width = (placed.size.x * scale - scaled_row.size.x).abs() * pixels_per_point < 1.5;
        if !same_glyphs || !same_width {
            return None;
        }
        // The text is drawn from a whole pixel, so a row on a whole pixel
        // below it keeps the pixel grid of the new pictures.
        let row_on_screen = placed.pos.to_vec2() * scale;
        let on_pixels = vec2(
            (row_on_screen.x * pixels_per_point).round() / pixels_per_point,
            (row_on_screen.y * pixels_per_point).round() / pixels_per_point,
        );
        let shift = on_pixels - row_on_screen;
        let row = Arc::make_mut(&mut placed.row);
        let target = row.visuals.glyph_vertex_range.clone();
        let source = scaled_row.visuals.glyph_vertex_range.clone();
        for (vertex, picture) in row.visuals.mesh.vertices[target]
            .iter_mut()
            .zip(&scaled_row.visuals.mesh.vertices[source])
        {
            vertex.pos = ((picture.pos.to_vec2() + shift) / scale).to_pos2();
            vertex.uv = picture.uv;
            row.visuals.mesh_bounds.extend_with(vertex.pos);
        }
    }
    Some(sharp)
}

/// `job` with each length multiplied by `scale`.
fn scaled_job(job: &LayoutJob, scale: f32) -> LayoutJob {
    let mut job = job.clone();
    // The rounding of a glyph position must not add a line break.
    job.wrap.max_width = job.wrap.max_width * scale + 0.01;
    job.first_row_min_height *= scale;
    for section in &mut job.sections {
        section.leading_space *= scale;
        section.wrap_indent *= scale;
        let format = &mut section.format;
        format.font_id.size *= scale;
        format.extra_letter_spacing *= scale;
        format.line_height = format.line_height.map(|height| height * scale);
    }
    job
}

#[cfg(test)]
#[path = "zoomed_text_tests.rs"]
mod tests;
