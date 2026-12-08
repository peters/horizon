//! Shared monospace text painter for the conversation composer, view, and prompt cards.
//!
//! At canvas zoom levels below ~0.85 on a 1x display, thin horizontal glyphs
//! (`'-'` and `'_'`) in `JetBrains` Mono can rasterize to a sub-pixel-tall quad
//! that misses pixel centers and vanishes into a blank gap. Every monospace
//! surface in the conversation view and composer (permission prompt commands/diffs,
//! slash popup and model labels, code blocks, inline code, tool output, and embed
//! labels) routes through this module so thin glyphs stay readable at zoom 0.8
//! and 0.6.

use std::sync::Arc;

use egui::epaint::text::ByteIndex;
use egui::{Color32, CornerRadius, FontId, Galley, Pos2, Rect, Sense, Ui, pos2};

/// Reinforce any sub-pixel-tall glyph quads in `galley` painted at `origin` on
/// `painter` so thin horizontal glyphs (`'-'`, `'_'`) never disappear under
/// canvas zoom.
///
/// Returns the number of reinforced glyph quads painted.
pub fn reinforce_thin_mono_glyphs_on_painter(
    ctx: &egui::Context,
    layer_id: egui::LayerId,
    painter: &egui::Painter,
    origin: Pos2,
    galley: &Galley,
    fallback_color: Color32,
) -> usize {
    let layer_scale = ctx
        .layer_transform_to_global(layer_id)
        .map_or(1.0, |transform| transform.scaling);
    let effective_scale = layer_scale * ctx.pixels_per_point();
    if effective_scale <= 0.0 || effective_scale >= 1.0 {
        return 0;
    }

    let min_h = 1.05 / effective_scale;
    let mut reinforced = 0usize;
    let text = galley.job.text.as_str();
    let mut chars = text.char_indices().peekable();
    let mut section_idx = 0usize;

    for row in &galley.rows {
        let row_origin = origin + row.pos.to_vec2();
        for glyph in &row.glyphs {
            let (byte_offset, ch) = chars.next().unwrap_or((text.len(), '\0'));
            while let Some(sec) = galley.job.sections.get(section_idx) {
                if ByteIndex(byte_offset) >= sec.byte_range.end && section_idx + 1 < galley.job.sections.len() {
                    section_idx += 1;
                } else {
                    break;
                }
            }
            let uv = glyph.uv_rect;
            let scaled_h = uv.size.y * effective_scale;
            let needs_reinforcement = uv.size.x > 0.0
                && uv.size.y > 0.0
                && (scaled_h < 1.0 || (matches!(ch, '-' | '_') && effective_scale <= 0.85 && scaled_h < 2.0));
            if needs_reinforcement {
                let color = galley
                    .job
                    .sections
                    .get(section_idx)
                    .map(|section| section.format.color)
                    .filter(|&c| c != Color32::PLACEHOLDER && c != Color32::TRANSPARENT)
                    .unwrap_or(fallback_color);
                let glyph_min = row_origin + glyph.pos.to_vec2() + uv.offset;
                let center_y = glyph_min.y + uv.size.y * 0.5;
                let bar = Rect::from_min_max(
                    pos2(glyph_min.x, center_y - min_h * 0.5),
                    pos2(glyph_min.x + uv.size.x, center_y + min_h * 0.5),
                );
                painter.rect_filled(bar, CornerRadius::ZERO, color);
                reinforced += 1;
            }
        }
        if row.ends_with_newline {
            let _ = chars.next();
        }
    }

    reinforced
}

/// Reinforce any sub-pixel-tall glyph quads in `galley` painted at `origin` so
/// thin horizontal glyphs (`'-'`, `'_'`) never disappear under canvas zoom.
///
/// Returns the number of reinforced glyph quads painted.
pub fn reinforce_thin_mono_glyphs(ui: &Ui, origin: Pos2, galley: &Galley, fallback_color: Color32) -> usize {
    reinforce_thin_mono_glyphs_on_painter(ui.ctx(), ui.layer_id(), ui.painter(), origin, galley, fallback_color)
}

/// Paint a pre-shaped monospace `galley` at `origin` with thin-glyph
/// reinforcement, returning the number of reinforced glyph quads.
pub fn paint_mono_galley(ui: &Ui, origin: Pos2, galley: Arc<Galley>, fallback_color: Color32) -> usize {
    let reinforced = reinforce_thin_mono_glyphs(ui, origin, &galley, fallback_color);
    ui.painter().galley(origin, galley, fallback_color);
    reinforced
}

/// Layout and paint a single-line monospace label with thin-glyph reinforcement.
pub fn paint_mono_label(ui: &mut Ui, text: String, font: FontId, color: Color32) -> Rect {
    let galley = ui.painter().layout_no_wrap(text, font, color);
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let _ = paint_mono_galley(ui, rect.min, galley, color);
    rect
}

#[cfg(test)]
mod tests {
    use egui::{Color32, FontId, RawInput, Rect, pos2, vec2};

    use super::*;

    fn run_zoom_reinforcement(zoom: f32, sample: &str) -> usize {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "jetbrains-mono".to_owned(),
            Arc::new(egui::FontData::from_static(include_bytes!(
                "../assets/fonts/JetBrainsMono-Regular.ttf"
            ))),
        );
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "jetbrains-mono".to_owned());
        ctx.set_fonts(fonts);

        let mut reinforced = 0usize;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 200.0))),
            ..Default::default()
        };
        // Two frames so layer_transform_to_global is populated for the layer.
        for _ in 0..2 {
            let mut full = ctx.run_ui(input.clone(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.ctx()
                        .set_transform_layer(ui.layer_id(), egui::emath::TSTransform::from_scaling(zoom));
                    let font = FontId::monospace(11.5);
                    let galley = ui.painter().layout_no_wrap(sample.to_owned(), font, Color32::WHITE);
                    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                    reinforced = paint_mono_galley(ui, rect.min, galley, Color32::WHITE);
                });
            });
            full.textures_delta.clear();
        }
        reinforced
    }

    #[test]
    fn reinforces_thin_hyphens_and_underscores_at_zoom_08_and_06() {
        assert_eq!(
            run_zoom_reinforcement(1.0, "rm -rf build_dir"),
            0,
            "zoom 1.0 must not emit reinforcement bars"
        );
        for zoom in [0.8_f32, 0.6_f32] {
            let model_quads = run_zoom_reinforcement(zoom, "sample-model /model_name");
            assert!(
                model_quads >= 2,
                "expected reinforced quads for '-' and '_' at zoom {zoom}, got {model_quads}"
            );
            let cmd_quads = run_zoom_reinforcement(zoom, "rm -rf build_dir");
            assert!(
                cmd_quads >= 2,
                "expected reinforced quads for '-' and '_' in 'rm -rf build_dir' at zoom {zoom}, got {cmd_quads}"
            );
            let snake_quads = run_zoom_reinforcement(zoom, "snake_case_name");
            assert!(
                snake_quads >= 2,
                "expected reinforced quads for '_' in 'snake_case_name' at zoom {zoom}, got {snake_quads}"
            );
        }
    }
}
