use std::sync::Arc;

use egui::emath::TSTransform;
use egui::text::LayoutJob;
use egui::{Color32, FontId, Galley, RawInput, Rect, Vec2};

use super::super::tests::test_ctx;
use super::{GalleyPool, LinkSpan, glyph_hit_rect, link_at_local_pos};
use crate::test_egui::DiscardTextures as _;

const LINK: &str = "https://example.org/harbor";

fn glyph_pixels(galley: &Galley) -> f32 {
    let row = &galley.rows[0];
    let start = row.glyphs[0].first_vertex as usize;
    let quad = &row.visuals.mesh.vertices[start..start + 4];
    quad.iter()
        .fold(Rect::NOTHING, |mut bounds, vertex| {
            bounds.extend_with(vertex.uv);
            bounds
        })
        .height()
}

fn check_layout(layout: &Galley, drawn: &Galley) {
    assert_eq!(layout.job, drawn.job);
    assert_eq!(layout.rect, drawn.rect);
    assert_eq!(layout.intrinsic_size(), drawn.intrinsic_size());
    assert_eq!(layout.rows.len(), drawn.rows.len());
    for (old, new) in layout.rows.iter().zip(&drawn.rows) {
        assert_eq!(old.pos, new.pos);
        assert_eq!(old.size, new.size);
        assert_eq!(old.ends_with_newline, new.ends_with_newline);
        assert_eq!(old.glyphs.len(), new.glyphs.len());
        for (src, dst) in old.glyphs.iter().zip(&new.glyphs) {
            assert_eq!(src.chr, dst.chr);
            assert_eq!(glyph_hit_rect(old, src), glyph_hit_rect(new, dst));
        }
    }
}

fn sample() -> (LayoutJob, Vec<LinkSpan>) {
    let mut job = LayoutJob::simple(
        "Harbor map and the west pier.\nLate evening sailings from the east bank.".into(),
        FontId::proportional(16.0),
        Color32::WHITE,
        166.0,
    );
    job.sections[0].leading_space = 18.0;
    (
        job,
        vec![LinkSpan {
            char_start: 0,
            char_end: 6,
            url: LINK.into(),
            visible_address: false,
        }],
    )
}

#[test]
fn canvas_zoom_uses_more_font_pixels_without_moving_wrapped_links() {
    let ctx = test_ctx();
    let mut measurements = Vec::new();
    for zoom in [1.0, 0.5, 1.5, 2.0, 1.0] {
        let _ = ctx
            .run_ui(RawInput::default(), |ui| {
                ctx.set_transform_layer(ui.layer_id(), TSTransform::from_scaling(zoom));
                let original = ui.painter().layout_job(sample().0);
                let mut pool = GalleyPool::miss();
                let text = pool.next_or_layout(ui, sample);
                check_layout(&original, &text.galley);
                assert!(text.galley.rows.len() > 2);
                let first = &original.rows[0];
                let hit = glyph_hit_rect(first, &first.glyphs[1]);
                assert_eq!(
                    link_at_local_pos(&text, hit.center().to_vec2()).map(|link| link.url.as_str()),
                    Some(LINK)
                );
                assert!(link_at_local_pos(&text, Vec2::new(1.0, hit.center().y)).is_none());
                let retained = pool.into_galleys().expect("miss records the drawn text");
                let cached = GalleyPool::hit(&retained).next_or_layout(ui, || panic!("idle frame shaped text"));
                assert!(Arc::ptr_eq(&cached.galley, &text.galley));
                measurements.push((zoom, glyph_pixels(&original), glyph_pixels(&text.galley)));
            })
            .discard_textures();
    }
    assert!(measurements.len() >= 5);
    for &(zoom, unscaled, actual) in &measurements {
        assert!(unscaled > 5.0);
        assert!((actual - unscaled * zoom).abs() <= 2.0, "{measurements:?}");
    }
}

#[test]
fn canvas_zoom_rekeys_ink_but_reuses_steady_text_and_restores_native_pixels() {
    use egui::Pos2;
    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};

    use super::super::tests::{find_painted_galley, plain};
    use super::super::{ConversationView, ConversationViewOptions};

    let ctx = test_ctx();
    let document = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Harbor map and west pier.")])]),
        }],
        revision: 1,
        ..ConversationDocument::default()
    };
    let mut view = ConversationView::new(8319);
    let frame = |view: &mut ConversationView, zoom| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(950.0, 720.0))),
            ..RawInput::default()
        };
        let output = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    ctx.set_transform_layer(ui.layer_id(), TSTransform::from_scaling(zoom));
                    let _ = view.show(ui, &document, ConversationViewOptions::default());
                });
            })
            .discard_textures();
        let painted = find_painted_galley(&output.shapes, "Harbor map").expect("visible answer");
        glyph_pixels(&painted)
    };
    let normal = frame(&mut view, 1.0);
    let large = frame(&mut view, 2.0);
    assert!((large - normal * 2.0).abs() < 2.1, "{normal} -> {large}");
    assert!((frame(&mut view, 2.0) - large).abs() < f32::EPSILON);
    assert_eq!(view.last_frame_shaped_galleys(), 0);
    assert!((frame(&mut view, 1.0) - normal).abs() < f32::EPSILON);
}

#[test]
fn canvas_zoom_preserves_empty_text_and_explicit_breaks() {
    let ctx = test_ctx();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            ctx.set_transform_layer(ui.layer_id(), TSTransform::from_scaling(2.0));
            for value in [
                "",
                "  ",
                "\n\n",
                "a\n\n  b c\n",
                "ferry_01 = 42;\n    berth_2 = 9",
                "Æøå · 東港 🌊",
            ] {
                let job = LayoutJob::simple(value.to_owned(), FontId::monospace(14.0), Color32::WHITE, 93.0);
                let base = ui.painter().layout_job(job.clone());
                let mut pool = GalleyPool::miss();
                let text = pool.next_or_layout(ui, || (job, Vec::new()));
                check_layout(&base, &text.galley);
                assert_eq!(base.num_vertices, text.galley.num_vertices);
            }
        })
        .discard_textures();
}

#[test]
fn canvas_zoom_clicks_only_the_measured_link_after_an_indent() {
    use egui::{CursorIcon, Event, Modifiers, PointerButton, Pos2};

    for scale in [0.5, 1.0, 1.5, 2.0] {
        let ctx = test_ctx();
        let transform = TSTransform::from_scaling(scale);
        let frame = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 640.0))),
                events,
                ..RawInput::default()
            };
            let mut answer = None;
            let mut target = Pos2::ZERO;
            let output = ctx
                .run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ctx.set_transform_layer(ui.layer_id(), transform);
                        let text = GalleyPool::miss().next_or_layout(ui, sample);
                        let (resp, clicked) = super::paint_selectable_galley(ui, &text);
                        let row = &text.galley.rows[0];
                        let glyph = glyph_hit_rect(row, &row.glyphs[1]);
                        target = transform * (resp.rect.min + glyph.center().to_vec2());
                        answer = clicked;
                    });
                })
                .discard_textures();
            (target, output.platform_output.cursor_icon, answer)
        };
        let (target, _, _) = frame(Vec::new());
        let check = |pos, label| {
            let (_, cursor, _) = frame(vec![Event::PointerMoved(pos)]);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let _ = frame(vec![Event::PointerMoved(pos), button(true)]);
            let (_, _, clicked) = frame(vec![Event::PointerMoved(pos), button(false)]);
            assert_eq!(clicked.as_deref(), label, "scale {scale} at {pos:?}");
            assert_eq!(cursor == CursorIcon::PointingHand, label.is_some());
        };
        check(target, Some(LINK));
        check(target - Vec2::new(25.0 * scale, 0.0), None);
    }
}

#[test]
fn canvas_zoom_uses_display_density_and_leaves_other_scales_and_shortened_text_alone() {
    for ppp in [1.0, 1.25, 2.0] {
        let ctx = test_ctx();
        for zoom in [0.25, 0.5, 0.8, 1.0, 1.5, 1.77, 2.0, 3.0] {
            let mut input = RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(ppp);
            let _ = ctx
                .run_ui(input, |ui| {
                    ctx.set_transform_layer(ui.layer_id(), TSTransform::from_scaling(zoom));
                    let base = ui.painter().layout_job(sample().0);
                    assert!((base.pixels_per_point - ppp).abs() < f32::EPSILON);
                    let mut pool = GalleyPool::miss();
                    let text = pool.next_or_layout(ui, sample);
                    check_layout(&base, &text.galley);
                    let native = !(0.5..=2.0).contains(&zoom) || (zoom - 1.0).abs() < f32::EPSILON;
                    if native {
                        assert_eq!(text.galley, base);
                        assert_eq!(pool.shaped_count(), 1);
                    } else {
                        assert_eq!(pool.shaped_count(), 2);
                        let actual = glyph_pixels(&text.galley);
                        let expected = glyph_pixels(&base) * zoom;
                        assert!((actual - expected).abs() <= 2.0, "{ppp}/{zoom}: {actual} vs {expected}");
                    }
                    let (mut job, links) = sample();
                    job.wrap.max_rows = 1;
                    let clipped = ui.painter().layout_job(job.clone());
                    assert!(clipped.elided);
                    let mut single = GalleyPool::miss();
                    let fallback = single.next_or_layout(ui, || (job, links));
                    assert_eq!(single.shaped_count(), 1);
                    assert_eq!(clipped, fallback.galley);
                })
                .discard_textures();
        }
    }
}

#[test]
fn half_scale_keeps_the_spacing_of_letters_drawn_at_the_display_size() {
    let ctx = test_ctx();
    let _ = ctx
        .run_ui(RawInput::default(), |ui| {
            let line = |size| {
                LayoutJob::simple(
                    "Meet at the north pier.".into(),
                    FontId::proportional(size),
                    Color32::WHITE,
                    512.0,
                )
            };
            ctx.set_transform_layer(ui.layer_id(), TSTransform::from_scaling(0.5));
            let native = ui.painter().layout_job(line(8.0));
            let drawn = GalleyPool::miss().next_or_layout(ui, || (line(16.0), Vec::new()));
            let pixels = &native.rows[0].visuals.mesh.vertices;
            let scaled = &drawn.galley.rows[0].visuals.mesh.vertices;
            assert!(pixels.len() >= 8, "spacing needs at least two letter quads");
            assert_eq!(pixels.len(), scaled.len());
            for (reference, letter) in pixels.iter().zip(scaled) {
                assert!(
                    (reference.pos.x - letter.pos.x * 0.5).abs() < 0.01,
                    "{:?} != {:?}",
                    reference.pos,
                    letter.pos
                );
            }
        })
        .discard_textures();
}
