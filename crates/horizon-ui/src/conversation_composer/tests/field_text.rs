//! UI tests for dynamic composer field text sizing (`FieldText`): cache
//! invalidation on font-size change, single-source plan/paint parity, and
//! short-panel action-row visibility at 18 pt body.

use egui::{Pos2, RawInput, Rect, vec2};

use super::super::{
    ComposerLayoutInput, ComposerOutput, ComposerProps, ComposerWidgetState, FieldText, composer_field_layout,
    short_panel_composer_height, show,
};
use super::run_frame;
use crate::test_egui::DiscardTextures as _;

fn input_with_size(size: [f32; 2]) -> RawInput {
    RawInput {
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
        ..RawInput::default()
    }
}

fn find_shape_text_font_size(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<(f32, Option<f32>)> {
    fn walk(shape: &egui::Shape, needle: &str) -> Option<(f32, Option<f32>)> {
        match shape {
            egui::Shape::Text(text) if text.galley.text().contains(needle) => text
                .galley
                .job
                .sections
                .first()
                .map(|s| (s.format.font_id.size, s.format.line_height)),
            egui::Shape::Vec(inner) => inner.iter().find_map(|s| walk(s, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| walk(&c.shape, needle))
}

#[test]
fn draft_line_count_remeasures_when_only_font_size_changes() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    // Long enough to wrap across multiple lines at 320 pt width, and to wrap to more lines at 18 pt than at 15 pt.
    state
        .draft
        .set_text(
            "The tide table for the outer harbour records every high and low water mark \
             with centimetre precision across all twelve months of the year.",
        )
        .expect("valid");
    state.release_focus(&ctx);

    let mut props = ComposerProps::new("font_size_cache");
    props.active = false;
    props.panel_height = Some(800.0);
    props.field_text = FieldText::for_body_size(15.0, 1.0);

    let first = run_frame(&ctx, input_with_size([320.0, 800.0]), &mut state, &props);
    let after_first = state.line_measure_count();
    assert_eq!(after_first, 1, "first frame must measure draft once");

    // Repeating at the same size and width hits the cache.
    let second = run_frame(&ctx, input_with_size([320.0, 800.0]), &mut state, &props);
    assert_eq!(
        state.line_measure_count(),
        after_first,
        "same font size must reuse cache"
    );
    assert!((second.field_height - first.field_height).abs() < 0.01);

    // Changing only font size (same text, same wrap width) must invalidate the cache and re-measure.
    props.field_text = FieldText::for_body_size(18.0, 1.0);
    let grown = run_frame(&ctx, input_with_size([320.0, 800.0]), &mut state, &props);
    assert_eq!(
        state.line_measure_count(),
        after_first + 1,
        "font size change must invalidate cached draft line count"
    );
    assert!(
        grown.field_height > first.field_height,
        "larger font size must grow field height ({} -> {})",
        first.field_height,
        grown.field_height
    );
}

#[test]
fn plan_and_paint_use_same_field_text_within_a_frame() {
    let ctx = egui::Context::default();
    let planned_ft = FieldText::for_body_size(18.0, 1.0);
    let fallback_ft = FieldText::for_body_size(15.0, 1.0);

    for (label, draft_text, needle) in [
        ("hint", "", "Message the agent"),
        ("draft", "Tide log entry", "Tide log entry"),
    ] {
        let mut state = ComposerWidgetState::new();
        if !draft_text.is_empty() {
            state.draft.set_text(draft_text).expect("valid");
        }
        let mut props = ComposerProps::new(label);
        props.panel_height = Some(800.0);
        // Deliberately pass a different fallback `field_text` in `props`: the planned layout must win.
        props.field_text = fallback_ft;
        let mut planned_out = None;
        let mut out = ComposerOutput::default();
        let full = ctx
            .run_ui(input_with_size([720.0, 800.0]), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let planned = state.plan_frame_layout(
                        ui,
                        ComposerLayoutInput {
                            id_salt: props.id_salt,
                            active: props.active,
                            enabled: props.process_life == horizon_core::AgentProcessLife::Alive,
                            panel_height: 800.0,
                            composer_width: ui.available_width(),
                            file_drop_hovered: false,
                            field_text: planned_ft,
                            outer_margin: 0.0,
                            card_open: props.card_open(),
                        },
                    );
                    props.frame_layout = Some(planned);
                    out = show(ui, &mut state, &props);
                    props.frame_layout = None;
                    planned_out = Some(planned);
                });
            })
            .discard_textures();

        let planned = planned_out.expect("planned layout");
        assert_eq!(planned.field_text, planned_ft, "{label}: plan must carry its FieldText");
        assert!(
            (out.field_height - planned.field.height).abs() < 0.01,
            "{label}: painted height must match planned height"
        );
        let (painted_size, painted_line_h) =
            find_shape_text_font_size(&full.shapes, needle).unwrap_or_else(|| panic!("{label}: missing text {needle}"));
        assert!(
            (painted_size - planned_ft.size).abs() < 0.01,
            "{label}: expected painted size {}, got {painted_size}",
            planned_ft.size
        );
        assert!(
            painted_line_h.is_some_and(|lh| (lh - planned_ft.line_height).abs() < 0.01),
            "{label}: expected painted line height {}, got {painted_line_h:?}",
            planned_ft.line_height
        );
    }
}

#[test]
fn short_panel_140pt_keeps_action_row_in_view_at_18pt_body() {
    let ctx = egui::Context::default();
    let field_text = FieldText::for_body_size(18.0, 1.0);
    let panel_h = 140.0;
    let body_size = [720.0, panel_h];

    for (label, focused, draft) in [
        ("rest", false, ""),
        ("focused empty", true, ""),
        ("focused 4 lines", true, "1\n2\n3\n4"),
    ] {
        let mut state = ComposerWidgetState::new();
        if !focused {
            state.release_focus(&ctx);
        }
        if !draft.is_empty() {
            state.draft.set_text(draft).expect("valid");
        }
        let mut props = ComposerProps::new("short_140_18pt");
        props.active = focused;
        props.panel_height = Some(panel_h);
        props.field_text = field_text;

        let mut body_rect = Rect::NOTHING;
        let mut out = ComposerOutput::default();
        let _ = ctx
            .run_ui(input_with_size(body_size), |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    body_rect = ui.available_rect_before_wrap();
                    let planned = state.plan_frame_layout(
                        ui,
                        ComposerLayoutInput {
                            id_salt: props.id_salt,
                            active: props.active,
                            enabled: props.process_life == horizon_core::AgentProcessLife::Alive,
                            panel_height: body_rect.height(),
                            composer_width: body_rect.width(),
                            file_drop_hovered: false,
                            field_text,
                            outer_margin: 0.0,
                            card_open: props.card_open(),
                        },
                    );
                    let short_h = short_panel_composer_height(body_rect.height(), field_text.line_height);
                    let max_h = (body_rect.height() * 0.72).max(short_h).max(96.0);
                    let reserved_h = (planned.predicted_composer_height + 4.0 + 12.0)
                        .clamp(72.0, max_h)
                        .min(body_rect.height());
                    let split_y = (body_rect.max.y - reserved_h).max(body_rect.min.y);
                    let comp_inner = Rect::from_min_max(
                        egui::pos2(body_rect.min.x, split_y + 4.0),
                        egui::pos2(body_rect.max.x, (body_rect.max.y - 12.0).max(split_y + 4.0)),
                    );
                    props.frame_layout = Some(planned);
                    out = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(comp_inner)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                            |ui| {
                                ui.set_clip_rect(ui.clip_rect().intersect(body_rect));
                                show(ui, &mut state, &props)
                            },
                        )
                        .inner;
                    props.frame_layout = None;
                });
            })
            .discard_textures();

        let btn = out.primary_button_rect.expect("primary button rect");
        assert!(
            btn.min.y >= body_rect.min.y - 0.5 && btn.max.y <= body_rect.max.y + 0.5,
            "{label}: action row button {btn:?} clipped outside 140 pt panel {body_rect:?}"
        );
        assert!(btn.height() >= 27.0, "{label}: action button height must stay intact");
    }
}

fn find_shape_galley_height(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<f32> {
    fn walk(shape: &egui::Shape, needle: &str) -> Option<f32> {
        match shape {
            egui::Shape::Text(text) if text.galley.text().contains(needle) => Some(text.galley.size().y),
            egui::Shape::Vec(inner) => inner.iter().find_map(|s| walk(s, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| walk(&c.shape, needle))
}

#[test]
fn laid_out_draft_height_matches_field_height_across_pixel_scales() {
    for body_size in [15.0_f32, 17.0] {
        for ppp in [1.0_f32, 1.25, 2.0] {
            for lines in 3..=8 {
                let ctx = egui::Context::default();
                let mut state = ComposerWidgetState::new();
                let draft = (1..=lines)
                    .map(|n| format!("Tide row {n}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                state.draft.set_text(draft).expect("valid");
                let field_text = FieldText::for_body_size(body_size, ppp);
                let mut props = ComposerProps::new("pixel_scale_match");
                props.panel_height = Some(900.0);
                props.field_text = field_text;

                let mut input = input_with_size([720.0, 900.0]);
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);

                let mut active_ppp = 0.0;
                let mut out = ComposerOutput::default();
                let full = ctx
                    .run_ui(input, |ui| {
                        active_ppp = ui.ctx().pixels_per_point();
                        egui::CentralPanel::default().show(ui, |ui| {
                            out = show(ui, &mut state, &props);
                        });
                    })
                    .discard_textures();

                assert!(
                    (active_ppp - ppp).abs() < 1e-4,
                    "body={body_size} ppp={ppp} lines={lines}: expected active ppp {ppp}, got {active_ppp}"
                );
                let field_h = composer_field_layout(true, lines, 900.0, field_text.line_height).height;
                let galley_h = find_shape_galley_height(&full.shapes, "Tide row 1")
                    .unwrap_or_else(|| panic!("body={body_size} ppp={ppp} lines={lines}: missing draft galley"));
                // `epaint` snaps row heights with `round_to_pixel`, then `round_output_to_gui()`
                // rounds the galley rect to `GUI_ROUNDING` (1/32 pt), which can shift fractional-
                // scale heights (e.g. 1.25 ppp) by at most `GUI_ROUNDING` (~0.023 px).
                let diff_px = (field_h - galley_h) * ppp;
                assert!(
                    galley_h <= field_h + egui::emath::GUI_ROUNDING,
                    "body={body_size} ppp={ppp} lines={lines}: laid-out draft ({galley_h} pt) exceeds field ({field_h} pt) by {:.3} px",
                    (galley_h - field_h) * ppp
                );
                assert!(
                    diff_px < 1.0,
                    "body={body_size} ppp={ppp} lines={lines}: laid-out draft ({galley_h} pt) is {diff_px:.3} px lower than field ({field_h} pt)"
                );
                assert!(
                    !out.is_scrolling,
                    "body={body_size} ppp={ppp} lines={lines}: draft must not scroll"
                );
            }
        }
    }
}
