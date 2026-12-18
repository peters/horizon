//! Keep text layout in canvas points and sample glyphs at display resolution.

use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{Galley, Rect, Ui};

pub(in super::super) fn scale(ui: &Ui) -> f32 {
    let zoom = ui
        .ctx()
        .layer_transform_to_global(ui.layer_id())
        .map_or(1.0, |t| t.scaling);
    if (0.5..=2.0).contains(&zoom) { zoom } else { 1.0 }
}

pub(super) fn layout(ui: &Ui, job: LayoutJob, mut count: Option<&mut usize>) -> Arc<Galley> {
    let mut shape = |job| {
        if let Some(value) = count.as_deref_mut() {
            *value = value.saturating_add(1);
        }
        ui.painter().layout_job(job)
    };
    let mut base = shape(job);
    if base.elided || base.num_vertices == 0 {
        return base;
    }
    let zoom = scale(ui);
    if (zoom - 1.0).abs() <= f32::EPSILON {
        return base;
    }

    // Only the font atlas pixels and their quads come from the second layout.
    // Font hinting can move wraps, so keep the original rows and hit positions.
    let mut scaled = (*base.job).clone();
    for section in &mut scaled.sections {
        section.leading_space *= zoom;
        section.format.font_id.size *= zoom;
        section.format.extra_letter_spacing *= zoom;
        if let Some(height) = &mut section.format.line_height {
            *height *= zoom;
        }
    }
    scaled.wrap.max_width *= zoom;
    let atlas = shape(scaled);
    if !atlas.elided && compatible(&base, &atlas) {
        use_pixels(Arc::make_mut(&mut base), &atlas, zoom);
    }
    base
}

fn compatible(base: &Galley, atlas: &Galley) -> bool {
    let original = base.rows.iter().flat_map(|row| &row.glyphs);
    let scaled = atlas.rows.iter().flat_map(|row| &row.glyphs);
    original
        .map(|g| (g.chr, g.is_color, g.uv_rect.is_nothing()))
        .eq(scaled.map(|g| (g.chr, g.is_color, g.uv_rect.is_nothing())))
}

fn use_pixels(base: &mut Galley, atlas: &Galley, zoom: f32) {
    let ppp = atlas.pixels_per_point;
    let mut pixels = atlas
        .rows
        .iter()
        .flat_map(|row| row.glyphs.iter().map(move |glyph| (row, glyph)));
    let mut bounds = Rect::NOTHING;
    for placed in &mut base.rows {
        let origin = placed.pos.to_vec2();
        let row = Arc::make_mut(&mut placed.row);
        for glyph in &row.glyphs {
            let Some((source, raster)) = pixels.next() else { return };
            if glyph.uv_rect.is_nothing() || glyph.is_color {
                continue;
            }
            let start = glyph.first_vertex as usize;
            let source_start = raster.first_vertex as usize;
            let Some(dst) = row.visuals.mesh.vertices.get_mut(start..start.saturating_add(4)) else {
                continue;
            };
            let Some(src) = source
                .visuals
                .mesh
                .vertices
                .get(source_start..source_start.saturating_add(4))
            else {
                continue;
            };
            // Each layout has already rounded the letter to its own pixel grid.
            // Keep the native spacing when this alone explains the difference.
            let mut delta = (glyph.pos * zoom - raster.pos) * ppp;
            if delta.x.abs() <= f32::midpoint(zoom, 1.0) {
                delta.x = 0.0;
            }
            let offset = (origin * zoom * ppp + delta).round() / ppp;
            for (to, from) in dst.iter_mut().zip(src) {
                to.pos = (from.pos + offset) / zoom - origin;
                to.uv = from.uv;
            }
        }
        row.visuals.mesh_bounds = row.visuals.mesh.calc_bounds();
        bounds = bounds.union(row.visuals.mesh_bounds.translate(origin));
    }
    base.mesh_bounds = bounds;
}
