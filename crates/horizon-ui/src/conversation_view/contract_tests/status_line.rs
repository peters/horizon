use std::sync::Arc;

use egui::FontId;
use horizon_core::ConversationTextSize;

use super::*;

const LABEL: &str = "Thinking… (esc to interrupt)";

fn with_status(label: &str) -> ConversationDocument {
    ConversationDocument {
        status: Some(StatusLine { text: label.to_owned() }),
        ..doc_with_blocks(Vec::new())
    }
}

fn paint(ctx: &Context, view: &mut ConversationView, height: f32, factor: f32, text: &str) -> FrameResult {
    run_borderless(
        ctx,
        Vec2::new(320.0, height),
        view,
        &with_status(text),
        ConversationViewOptions {
            zoom: factor,
            ..ConversationViewOptions::default()
        },
    )
}

fn visible_size(frame: &FrameResult, label: &str) -> f32 {
    let (text, clip) = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == label => Some((t, s.clip_rect)),
            _ => None,
        })
        .expect("one status label");
    assert_eq!(text.galley.rows.len(), 1);
    let scale = text.galley.pixels_per_point;
    let top = (text.pos.y * scale).round() / scale;
    let ink = text.galley.mesh_bounds.translate(Vec2::new(0.0, top));
    let size = text.galley.job.sections[0].format.font_id.size;
    // The renderer rounds the clip to whole pixels. The pictures of the glyphs
    // are on whole pixels too, so no row of a letter may be outside this clip.
    let drawn_top = (clip.top() * scale).round() / scale;
    let drawn_bottom = (clip.bottom() * scale).round() / scale;
    assert!(
        ink.top() >= drawn_top - 0.01 && ink.bottom() <= drawn_bottom + 0.01,
        "{label} at {size} pt and {scale} pixels per point has ink {ink:?} in {clip:?}"
    );
    let mark = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Circle(circle) => Some(circle),
            _ => None,
        })
        .expect("status mark");
    let radius = mark.radius + mark.stroke.width * 0.5;
    assert!(mark.center.y - radius >= clip.top() + 0.5 / scale);
    assert!(mark.center.y + radius <= clip.bottom() - 0.5 / scale);
    size
}

fn assert_largest_size(ctx: &Context, size: f32, height: f32, ppp: f32) {
    ctx.fonts_mut(|fonts| {
        let room = (height * ppp).floor() - 2.0;
        let mut pixels = |pt| (fonts.row_height(&FontId::proportional(pt)) * ppp).round();
        assert!(pixels(size) <= room);
        assert!(
            pixels(size + 0.5) > room,
            "{size} pt leaves space for a larger line at {ppp} pixels per point"
        );
    });
}

fn set_scale(ctx: &Context, ppp: f32) {
    ctx.set_pixels_per_point(ppp);
    // A scale change resizes the previous viewport for one pass.
    let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
}

#[test]
fn short_status_keeps_the_whole_line_above_the_draft() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(733);
    for ppp in [1.0, 1.25, 2.0] {
        set_scale(&ctx, ppp);
        let short = paint(&ctx, &mut view, 19.0, 2.0, LABEL);
        let size = visible_size(&short, LABEL);
        assert!(size >= 12.5);
        assert!(!view.last_layout().status_elided);
        assert_largest_size(&ctx, size, 19.0, ppp);
        let cached = view.cached_status_galley().expect("short label");
        let repeated = paint(&ctx, &mut view, 19.0, 2.0, LABEL);
        assert_eq!(visible_size(&repeated, LABEL), size);
        assert!(Arc::ptr_eq(&cached, &view.cached_status_galley().expect("same label")));
        let taller = paint(&ctx, &mut view, 25.0, 2.0, LABEL);
        let larger = visible_size(&taller, LABEL);
        assert!(larger > size);
        assert_largest_size(&ctx, larger, 25.0, ppp);
        let normal = paint(&ctx, &mut view, 124.0, 2.0, LABEL);
        let standard = 12.5 * ConversationMetrics::for_view(320.0, 2.0, ResolvedTheme::Dark).zoom;
        assert_eq!(visible_size(&normal, LABEL), standard);
        assert!(standard > larger);
        let back = paint(&ctx, &mut view, 19.0, 2.0, LABEL);
        assert_eq!(visible_size(&back, LABEL), size);
    }
}

#[test]
fn minimal_status_never_paints_cut_letters_or_a_mark_in_the_draft() {
    let _guard = with_theme(ResolvedTheme::Light);
    let ctx = test_ctx();
    let mut view = ConversationView::new(734);
    for ppp in [1.0, 1.25, 2.0] {
        set_scale(&ctx, ppp);
        let hint = ctx.fonts_mut(|fonts| (fonts.row_height(&FontId::proportional(11.0)) * ppp).round());
        for height in 1_u16..=60 {
            let height = f32::from(height);
            let frame = paint(&ctx, &mut view, height, 2.0, LABEL);
            if (height * ppp).floor() >= hint + 2.0 {
                assert!(visible_size(&frame, LABEL) >= 11.0);
            } else {
                assert_eq!(view.last_layout().status_rows, 0, "height {height}");
                assert!(!frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Circle(_))));
                assert!(!painted_texts(&frame.shapes).iter().any(|s| s == LABEL));
            }
        }
    }
}

#[test]
fn changing_status_text_preserves_the_strip_and_ellipsis_in_short_panels() {
    let _guard = with_theme(ResolvedTheme::Light);
    let ctx = test_ctx();
    let mut view = ConversationView::new(735);
    let status = "Checking Ålesund ferry times and comparing evening departures. ".repeat(5);
    for stop in ConversationTextSize::STOPS {
        let factor = ConversationTextSize::from_percent(stop).factor();
        let short = paint(&ctx, &mut view, 19.0, factor, LABEL);
        let before = view.last_layout().status_rect;
        let size = visible_size(&short, LABEL);
        let long = paint(&ctx, &mut view, 19.0, factor, &status);
        assert_eq!(before, view.last_layout().status_rect);
        assert_eq!(visible_size(&long, &status), size);
        assert!(painted_elided_ellipsis(&long.shapes));
        let done = paint(&ctx, &mut view, 19.0, factor, "Worked for 3s");
        assert_eq!(before, view.last_layout().status_rect);
        assert_eq!(visible_size(&done, "Worked for 3s"), size);
    }
}

#[test]
fn the_smallest_panel_can_lend_only_unused_top_padding_to_the_status() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(736);
    // At 320 by 220 with a draft and pictures, only 11 points remain
    // inside the body. The eight points above them can host a docked row.
    let padding = horizon_core::PANEL_BODY_PADDING;
    let list = Rect::from_min_size(Pos2::new(padding, 84.0), Vec2::new(320.0 - 2.0 * padding, 11.0));
    let doc = with_status(LABEL);
    for available in [0.0, padding, 0.0, padding] {
        let options = ConversationViewOptions {
            zoom: 2.0,
            status_top_padding: available,
            ..ConversationViewOptions::default()
        };
        let mut output = ConversationViewOutput::default();
        let frame = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 220.0))),
                    ..RawInput::default()
                },
                |ui| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                        output = view.show(ui, &doc, options);
                    });
                },
            )
            .discard_textures();
        let layout = view.last_layout();
        assert_eq!(layout.full_rect, list);
        assert!(layout.scroll_rect.height() <= 0.0);
        if available > 0.0 {
            let rect = layout.status_rect.expect("status");
            assert!(rect.top() >= list.top() - padding && rect.bottom() <= list.bottom());
            assert!(!layout.status_elided);
            let result = FrameResult {
                output,
                shapes: frame.shapes,
            };
            assert!(visible_size(&result, LABEL) >= 12.5);
        } else {
            assert_eq!(layout.status_rows, 0);
            assert!(!painted_texts(&frame.shapes).iter().any(|text| text == LABEL));
        }
    }
}
