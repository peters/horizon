//! Layout tests for the name row of the file card and of the failed picture row: a long name
//! is elided and **Open** stays whole in the card.

use egui::{Context, Rect, Shape, Vec2};
use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};
use horizon_core::conversation_assets::ImageLoadFailure;

use super::embed::{
    EmbedOpenPolicy, ImageEmbedPaintState, PlaceholderVisual, embed_failure_label, image_embed_total_height,
    paint_image_embed_with_policy, paint_unknown_embed_with_policy,
};
use super::embed_open_tests::{find_open_rects, raw_input, setup_ctx};
use super::style::ConversationMetrics;

/// The card, the name and **Open** of one unknown-kind file card painted alone in a panel.
struct FileCardRects {
    card: Rect,
    name: Rect,
    name_elided: bool,
    open: Rect,
}

fn paint_file_card(ctx: &Context, file_name: &str, panel_width: f32) -> FileCardRects {
    let embed = Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(file_name),
        width: 0,
        height: 0,
        fallback: file_name.to_owned(),
    };
    let metrics = ConversationMetrics::for_view(panel_width, 1.0, crate::theme::ResolvedTheme::Dark);
    let mut full = ctx.run_ui(raw_input(Vec2::new(panel_width, 400.0)), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let max_width = ui.available_width();
            let _ = paint_unknown_embed_with_policy(
                ui,
                BlockId::new(1),
                &embed,
                "pdf",
                max_width,
                &metrics,
                EmbedOpenPolicy::Local,
            );
        });
    });
    full.textures_delta.clear();
    card_rects(&full.shapes, file_name, crate::theme::PANEL_BG_ALT())
}

/// The failure card of a picture that did not decode, painted alone in a panel. Returns the
/// rectangles of the card and the rectangle of the failure text.
fn paint_decode_failure_card(ctx: &Context, file_name: &str, panel_width: f32) -> (FileCardRects, Rect) {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(file_name),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let metrics = ConversationMetrics::for_view(panel_width, 1.0, crate::theme::ResolvedTheme::Dark);
    let mut full = ctx.run_ui(raw_input(Vec2::new(panel_width, 400.0)), |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            let max_width = ui.available_width();
            let _ = paint_image_embed_with_policy(
                ui,
                BlockId::new(1),
                &embed,
                max_width,
                &metrics,
                ImageEmbedPaintState::Failed {
                    failure: ImageLoadFailure::DecodeError,
                    box_size: None,
                },
                EmbedOpenPolicy::Local,
            );
        });
    });
    full.textures_delta.clear();
    let reason = embed_failure_label(ImageLoadFailure::DecodeError);
    let mut note = None;
    let mut stack: Vec<&Shape> = full.shapes.iter().map(|s| &s.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            Shape::Text(text) if text.galley.text().ends_with(reason) => note = Some(text.visual_bounding_rect()),
            Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    (
        card_rects(&full.shapes, file_name, crate::theme::BG_ELEVATED()),
        note.expect("the failure text must be painted"),
    )
}

/// Find the card frame with `fill`, the name and **Open** in the painted shapes.
fn card_rects(shapes: &[egui::epaint::ClippedShape], file_name: &str, fill: egui::Color32) -> FileCardRects {
    let open = *find_open_rects(shapes).first().expect("Open must be painted");
    let prefix: String = file_name.chars().take(8).collect();
    let mut name = None;
    // The card frame is the smallest painted rectangle with the card fill.
    let mut card: Option<Rect> = None;
    let mut stack: Vec<&Shape> = shapes.iter().map(|s| &s.shape).collect();
    while let Some(shape) = stack.pop() {
        match shape {
            Shape::Text(text) if text.galley.text().starts_with(&prefix) => {
                name = Some((text.visual_bounding_rect(), text.galley.elided));
            }
            Shape::Rect(rect) if rect.fill == fill && card.is_none_or(|known| rect.rect.area() < known.area()) => {
                card = Some(rect.rect);
            }
            Shape::Vec(children) => stack.extend(children.iter()),
            _ => {}
        }
    }
    let card = card.expect("the card frame must be painted");
    let (name, name_elided) = name.expect("the file name must be painted");
    FileCardRects {
        card,
        name,
        name_elided,
        open,
    }
}

/// The failure card has the box of a picture: the failure text is in the middle of the body, and
/// in the caption bar a long name ends with an ellipsis and **Open** stays whole in the card.
#[test]
fn long_file_name_is_elided_in_the_failure_card_and_open_stays_whole() {
    let ctx = setup_ctx();
    let long_name = format!("{}notes1.png", "tide-pool-".repeat(11));
    assert_eq!(long_name.chars().count(), 120);

    for panel_width in [380.0_f32, 620.0, 900.0] {
        let (rects, note) = paint_decode_failure_card(&ctx, &long_name, panel_width);
        assert!(
            rects.card.width() <= panel_width,
            "the failure card must stay in the {panel_width} pt panel, got {:?}",
            rects.card
        );
        for (what, rect) in [
            ("Open", rects.open),
            ("the name", rects.name),
            ("the failure text", note),
        ] {
            assert!(
                rects.card.contains_rect(rect),
                "{what} {rect:?} must be fully in the card {:?} at {panel_width} pt",
                rects.card
            );
        }
        assert!(
            rects.name.max.x <= rects.open.min.x && note.max.y <= rects.name.min.y,
            "the failure text {note:?} must be above the caption bar with name {:?} before Open {:?} at {panel_width} pt",
            rects.name,
            rects.open
        );
        assert!(
            (note.center().x - rects.card.center().x).abs() <= 1.0,
            "the failure text {note:?} must be in the middle of the card {:?}",
            rects.card
        );
        assert!(rects.name_elided, "the long name must be elided at {panel_width} pt");
    }

    // A short name is painted in full in the caption bar, below the failure text.
    let (rects, note) = paint_decode_failure_card(&ctx, "harbour.png", 380.0);
    assert!(!rects.name_elided);
    assert!(
        note.max.y <= rects.name.min.y,
        "the failure text {note:?} must be above the name {:?}",
        rects.name
    );
    let right_gap = rects.card.max.x - rects.open.max.x;
    let left_gap = rects.name.min.x - rects.card.min.x;
    assert!(
        (left_gap - right_gap).abs() <= 1.5,
        "Open must end at the right padding, got {right_gap} against {left_gap}"
    );
}

/// Size of the card of a picture row in `state`, painted alone in a view `view_width` wide.
fn picture_card_size(ctx: &Context, view_width: f32, state: ImageEmbedPaintState) -> (Vec2, ConversationMetrics) {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("tide-curve.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let metrics = ConversationMetrics::for_view(view_width, 1.0, crate::theme::ResolvedTheme::Dark);
    let mut size = Vec2::ZERO;
    let mut full = ctx.run_ui(raw_input(Vec2::new(view_width, 900.0)), |ui| {
        let row = ui.scope(|ui| {
            let _ = paint_image_embed_with_policy(
                ui,
                BlockId::new(1),
                &embed,
                metrics.column_width,
                &metrics,
                state,
                EmbedOpenPolicy::Local,
            );
        });
        size = row.response.rect.size();
    });
    full.textures_delta.clear();
    (size, metrics)
}

/// A picture is not made larger than its file, so a card as wide as a very wide column would be
/// an almost empty box. The width follows the picture and is the same in each state of the row.
#[test]
fn picture_card_is_as_wide_as_its_picture_in_each_state() {
    let ctx = setup_ctx();
    for view_width in [320.0_f32, 520.0, 1200.0, 2400.0, 5000.0] {
        for dims in [None, Some([120, 90]), Some([640, 400]), Some([6000, 600])] {
            let states = [
                ImageEmbedPaintState::Placeholder {
                    known_size: dims,
                    byte_len: None,
                    visual: PlaceholderVisual::Static,
                },
                ImageEmbedPaintState::Failed {
                    failure: ImageLoadFailure::Missing,
                    box_size: dims,
                },
                ImageEmbedPaintState::Ready {
                    texture_id: egui::TextureId::default(),
                    file_size: dims.unwrap_or([640, 400]),
                    byte_len: None,
                    standard_box: dims.is_none(),
                },
            ];
            for state in states {
                let (card, metrics) = picture_card_size(&ctx, view_width, state);
                let what = format!("{dims:?} at {view_width} pt: {card:?}");
                assert!((card.y - image_embed_total_height(dims, metrics.column_width, &metrics)).abs() < 0.01);
                let picture = dims.map_or(0.0, |[w, h]| {
                    metrics.embed_image_box_size(w, h, metrics.column_width - 2.0).1.x
                });
                let expected = picture.max(480.0 * metrics.zoom).min(metrics.column_width - 2.0) + 2.0;
                assert!((card.x - expected).abs() <= 1.0, "{what}, expected {expected}");
                // In a narrow panel a small card just short of the column looks like a wrong margin.
                assert!(
                    view_width > 520.0 || (card.x - metrics.column_width).abs() <= 1.0,
                    "{what}"
                );
            }
        }
    }
}

/// A name that is wider than the card ends with an ellipsis. **Open** stays whole in the card.
#[test]
fn long_file_name_is_elided_and_open_stays_whole_in_the_card() {
    let ctx = setup_ctx();
    let long_name = format!("{}notes1.pdf", "tide-pool-".repeat(11));
    assert_eq!(long_name.chars().count(), 120);

    for panel_width in [380.0_f32, 620.0, 900.0] {
        let rects = paint_file_card(&ctx, &long_name, panel_width);
        assert!(
            rects.card.width() <= panel_width,
            "the card must stay in the {panel_width} pt panel, got {:?}",
            rects.card
        );
        assert!(
            rects.card.contains_rect(rects.open),
            "Open {:?} must be fully in the card {:?} at {panel_width} pt",
            rects.open,
            rects.card
        );
        assert!(
            rects.card.contains_rect(rects.name),
            "the name {:?} must be in the card {:?} at {panel_width} pt",
            rects.name,
            rects.card
        );
        assert!(
            rects.name.max.x <= rects.open.min.x,
            "the name {:?} must end before Open {:?} at {panel_width} pt",
            rects.name,
            rects.open
        );
        assert!(rects.name_elided, "the long name must be elided at {panel_width} pt");
    }
}

/// A name that fits is painted in full, at the left edge, with **Open** at the right edge.
#[test]
fn short_file_name_is_not_elided_and_keeps_its_place() {
    let ctx = setup_ctx();
    for panel_width in [380.0_f32, 620.0, 900.0] {
        let rects = paint_file_card(&ctx, "harbour-notes.pdf", panel_width);
        assert!(
            !rects.name_elided,
            "a short name must not be elided at {panel_width} pt"
        );
        assert!(rects.card.contains_rect(rects.open) && rects.card.contains_rect(rects.name));
        // The inner margin is 12 pt times the zoom of the metrics, the same on the two sides.
        let left_gap = rects.name.min.x - rects.card.min.x;
        let right_gap = rects.card.max.x - rects.open.max.x;
        assert!(
            (10.0..=20.0).contains(&left_gap),
            "the name must start at the left padding, got {left_gap} at {panel_width} pt"
        );
        assert!(
            (left_gap - right_gap).abs() <= 1.5,
            "Open must end at the right padding, got {right_gap} against {left_gap} at {panel_width} pt"
        );
        assert!(
            (rects.name.center().y - rects.open.center().y).abs() <= 2.0,
            "the name and Open must stay on one line"
        );
    }
}
