use std::sync::Arc;

use egui::emath::TSTransform;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Color32, Context, FontId, FullOutput, Galley, RawInput, Rect, Shape, TextFormat, ViewportId, ViewportInfo, pos2,
    vec2,
};

use super::{SETTLE_SECS, ZoomedText, sharp_galley};
use crate::app::bootstrap::configure_fonts;
use crate::test_egui::DiscardTextures as _;

const PARAGRAPH: &str = "The table is built in UTC and then shifted by a fixed offset.\nThat is right in summer.";

fn context() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(configure_fonts());
    ctx.add_plugin(ZoomedText::default());
    ctx
}

fn paragraph(width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple(PARAGRAPH.to_owned(), FontId::proportional(14.0), Color32::WHITE, width);
    job.sections[0].format.background = Color32::DARK_BLUE;
    job
}

/// One pass at `time` that draws the paragraph on a layer with `zoom`.
fn pass(ctx: &Context, time: f64, zoom: f32) -> FullOutput {
    pass_in(ctx, ViewportId::ROOT, &[ViewportId::ROOT], time, zoom)
}

/// The same pass in the window `viewport`, while the windows in `open` exist.
fn pass_in(ctx: &Context, viewport: ViewportId, open: &[ViewportId], time: f64, zoom: f32) -> FullOutput {
    let input = RawInput {
        viewport_id: viewport,
        viewports: open.iter().map(|id| (*id, ViewportInfo::default())).collect(),
        time: Some(time),
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0))),
        ..RawInput::default()
    };
    ctx.run_ui(input, |ui| {
        egui::Area::new(egui::Id::unique("canvas"))
            .fixed_pos(pos2(0.0, 0.0))
            .show(ui.ctx(), |ui| {
                ui.ctx()
                    .set_transform_layer(ui.layer_id(), TSTransform::from_scaling(zoom));
                let galley = ui.painter().layout_job(paragraph(220.0));
                ui.painter().galley(pos2(20.0, 20.0), galley, Color32::WHITE);
            });
    })
    .discard_textures()
}

fn drawn(output: &FullOutput) -> Arc<Galley> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text) => Some(text.galley.clone()),
            _ => None,
        })
        .expect("the paragraph is drawn")
}

/// The scale between the pixels of the atlas and the pixels of the screen, for
/// the first glyph of `galley`. A sharp glyph has 1.
fn picture_scale(ctx: &Context, galley: &Galley) -> f32 {
    let row = &galley.rows[0];
    let first = row.visuals.glyph_vertex_range.start;
    let quad = &row.visuals.mesh.vertices[first..first + 4];
    let height = |value: fn(&egui::epaint::Vertex) -> f32| {
        let values = quad.iter().map(value);
        values.clone().fold(f32::MIN, f32::max) - values.fold(f32::MAX, f32::min)
    };
    height(|vertex| vertex.pos.y) * ctx.pixels_per_point() / height(|vertex| vertex.uv.y)
}

#[test]
fn text_gets_sharp_pictures_after_the_zoom_rests() {
    for zoom in [0.6, 0.8, 1.25] {
        let ctx = context();
        // egui only measures a new area in its first pass.
        let _ = pass(&ctx, 0.0, 1.0);
        let moving = drawn(&pass(&ctx, 1.0, zoom));
        assert!(
            (picture_scale(&ctx, &moving) - zoom).abs() < 0.01,
            "the first pass scales the pictures"
        );

        let rested = drawn(&pass(&ctx, 1.05 + SETTLE_SECS, zoom));
        assert!(
            (picture_scale(&ctx, &rested) - 1.0).abs() < 0.01,
            "zoom {zoom} is sharp"
        );
        assert_eq!(rested.rect, moving.rect, "the size of the text stays");
        assert_eq!(rested.rows.len(), moving.rows.len());

        let zoomed_again = drawn(&pass(&ctx, 1.1 + SETTLE_SECS, zoom + 0.05));
        assert!(
            (picture_scale(&ctx, &zoomed_again) - 1.0).abs() > 0.01,
            "a zoom that changes scales the pictures again"
        );
    }
}

#[test]
fn a_closed_window_releases_its_text() {
    let ctx = context();
    let detached = ViewportId::from_hash_of("detached");
    let open = [ViewportId::ROOT, detached];
    let kept = || {
        ctx.with_plugin::<ZoomedText, _>(|plugin| plugin.viewports.get(&detached).map(|text| text.galleys.len()))
            .expect("the plugin is installed")
    };
    for time in [0.0, 1.0, 1.05 + SETTLE_SECS] {
        let _ = pass_in(&ctx, detached, &open, time, 0.8);
    }
    let _ = pass_in(&ctx, ViewportId::ROOT, &open, 2.0, 1.0);
    assert_eq!(kept(), Some(1), "an open window keeps its sharp text");

    let _ = pass(&ctx, 3.0, 1.0);
    assert_eq!(kept(), None, "a closed window keeps nothing");
}

#[test]
fn text_at_full_size_is_not_replaced() {
    let ctx = context();
    let _ = pass(&ctx, 0.0, 1.0);
    let _ = pass(&ctx, 1.0, 1.0);
    let output = pass(&ctx, 2.0, 1.0);
    let expected = {
        let mut galley = None;
        let _ = ctx
            .run_ui(RawInput::default(), |ui| {
                galley = Some(ui.painter().layout_job(paragraph(220.0)));
            })
            .discard_textures();
        galley.expect("one pass")
    };
    assert!(Arc::ptr_eq(&drawn(&output), &expected));
}

#[test]
fn sharp_text_keeps_its_rows_backgrounds_and_pixel_grid() {
    let ctx = context();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            let original = ui.painter().layout_job(paragraph(220.0));
            assert!(original.rows.len() > 2, "the paragraph wraps");
            for scale in [0.5, 0.57, 0.8, 0.9, 1.1, 1.5, 2.0] {
                let sharp = sharp_galley(ui.ctx(), &original, scale, 1.0).expect("the same rows");
                for (row, original_row) in sharp.rows.iter().zip(&original.rows) {
                    assert_eq!(row.pos, original_row.pos);
                    assert_eq!(row.size, original_row.size);
                    let glyphs = row.visuals.glyph_vertex_range.clone();
                    assert_eq!(
                        row.visuals.mesh.vertices[..glyphs.start],
                        original_row.visuals.mesh.vertices[..glyphs.start],
                        "the backgrounds stay"
                    );
                    for vertex in &row.visuals.mesh.vertices[glyphs] {
                        let y = (row.pos.y + vertex.pos.y) * scale;
                        assert!((y - y.round()).abs() < 0.01, "scale {scale}: {y} is between two pixels");
                    }
                }
            }
        })
        .discard_textures();
}

#[test]
fn text_that_cannot_be_replaced_keeps_its_pictures() {
    let ctx = context();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            let layout = |job: LayoutJob| ui.painter().layout_job(job);
            let empty = layout(LayoutJob::default());
            assert!(sharp_galley(ui.ctx(), &empty, 0.8, 1.0).is_none());

            let small = layout(paragraph(220.0));
            assert!(sharp_galley(ui.ctx(), &small, 0.3, 1.0).is_none(), "4.2 pixels");
            assert!(sharp_galley(ui.ctx(), &small, 8.0, 1.0).is_none(), "112 pixels");
        })
        .discard_textures();
}

#[test]
fn a_truncated_line_stays_sharp_or_keeps_its_text() {
    let ctx = context();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            let mut job = LayoutJob::single_section(
                PARAGRAPH.to_owned(),
                TextFormat::simple(FontId::monospace(12.0), Color32::WHITE),
            );
            job.wrap = TextWrapping::truncate_at_width(120.0);
            let original = ui.painter().layout_job(job);
            assert!(original.elided);
            for scale in [0.6, 0.75, 0.9, 1.3] {
                if let Some(sharp) = sharp_galley(ui.ctx(), &original, scale, 1.0) {
                    let text =
                        |galley: &Galley| galley.rows[0].glyphs.iter().map(|glyph| glyph.chr).collect::<String>();
                    assert_eq!(text(&sharp), text(&original));
                }
            }
        })
        .discard_textures();
}
