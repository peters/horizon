//! Harness tests for composer focus-height growth, repaint quiescence, and
//! transcript anchor stability.

use egui::{Pos2, RawInput, Rect, vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::super::focus_height::{FOCUS_HEIGHT_ANIM_SECS, FOCUSED_MIN_FIELD_HEIGHT, REST_FIELD_HEIGHT};
use super::super::{ComposerProps, ComposerWidgetState, show};
use super::{run_frame, run_frame_with_commands};
use crate::conversation_view::{ConversationView, ConversationViewOptions};
use crate::test_egui::DiscardTextures as _;

fn input_at(time: f64) -> RawInput {
    RawInput {
        time: Some(time),
        focused: true,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        ..RawInput::default()
    }
}

fn synthetic_doc(block_count: usize) -> ConversationDocument {
    let mut blocks = Vec::with_capacity(block_count);
    for idx in 0..block_count {
        let body = if idx % 2 == 0 {
            BlockBody::Person(vec![Node::Paragraph(vec![Inline {
                text: format!("Question {idx}: summarize the tide-pool parser state."),
                style: InlineStyle::NONE,
                link: None,
            }])])
        } else {
            BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: format!(
                    "Answer {idx}: all parser checks in tide-pool pass with stable block IDs and bounded scrollback."
                ),
                style: InlineStyle::NONE,
                link: None,
            }])])
        };
        blocks.push(Block {
            id: BlockId(u64::try_from(idx + 1).expect("fits u64")),
            body,
        });
    }
    ConversationDocument {
        revision: 1,
        blocks,
        status: None,
        permission_prompt: None,
        has_conversation_form: true,
        agent_sent_files: Vec::new(),
    }
}

#[test]
fn composer_eases_from_one_line_at_rest_to_three_lines_on_focus_and_collapses_only_when_empty() {
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    // Start unfocused at rest.
    state.release_focus(&ctx);
    let mut props = ComposerProps::new("focus_growth");
    props.active = false;

    let out_rest = run_frame(&ctx, input_at(0.0), &mut state, &props);
    assert!(
        (out_rest.field_height - REST_FIELD_HEIGHT).abs() < 1.0,
        "at rest field should be 1 line, got {}",
        out_rest.field_height
    );
    assert!(!state.is_focus_height_animating());

    // Focus the composer at t = 1.0.
    props.active = true;
    state.request_focus();
    let out_start = run_frame(&ctx, input_at(1.0), &mut state, &props);
    assert!(out_start.has_focus);
    // First frame after focus starts the ease; midpoint at +60 ms is between 1 and 3 lines.
    let out_mid = run_frame(&ctx, input_at(1.0 + FOCUS_HEIGHT_ANIM_SECS * 0.5), &mut state, &props);
    assert!(
        out_mid.field_height > REST_FIELD_HEIGHT + 10.0 && out_mid.field_height < FOCUSED_MIN_FIELD_HEIGHT,
        "midpoint height should ease between 1 and 3 lines, got {}",
        out_mid.field_height
    );
    assert!(state.is_focus_height_animating());

    // At +120 ms, settled at 3 lines and no longer animating.
    let out_focused = run_frame(&ctx, input_at(1.0 + FOCUS_HEIGHT_ANIM_SECS + 0.01), &mut state, &props);
    assert!(
        (out_focused.field_height - FOCUSED_MIN_FIELD_HEIGHT).abs() < 1.0,
        "focused minimum should settle at 3 lines, got {}",
        out_focused.field_height
    );
    assert!(!state.is_focus_height_animating());

    // Action row button height stays fixed while the text field grows.
    let rest_btn_h = out_rest.primary_button_rect.expect("primary button").height();
    let focused_btn_h = out_focused.primary_button_rect.expect("primary button").height();
    assert!(
        (rest_btn_h - focused_btn_h).abs() < 0.5,
        "action row button height must stay fixed"
    );

    // Type a draft, then blur: draft keeps its height.
    state.draft.set_text("line 1\nline 2").expect("valid draft");
    state.release_focus(&ctx);
    props.active = false;
    let out_blur_with_draft = run_frame(&ctx, input_at(2.0), &mut state, &props);
    assert!(!out_blur_with_draft.has_focus);
    assert!(
        (out_blur_with_draft.field_height - FOCUSED_MIN_FIELD_HEIGHT).abs() < 1.0,
        "unfocused draft must keep its height, got {}",
        out_blur_with_draft.field_height
    );
    assert!(!state.is_focus_height_animating());

    // Clear the draft while unfocused: eases back to 1 line.
    state.draft.text.clear();
    let _ = run_frame(&ctx, input_at(3.0), &mut state, &props);
    let out_collapsed = run_frame(&ctx, input_at(3.0 + FOCUS_HEIGHT_ANIM_SECS + 0.01), &mut state, &props);
    assert!(
        (out_collapsed.field_height - REST_FIELD_HEIGHT).abs() < 1.0,
        "empty unfocused field should collapse to 1 line, got {}",
        out_collapsed.field_height
    );
    assert!(!state.is_focus_height_animating());
    // Settled idle frame emits no platform commands and no animation.
    let (_, cmds) = run_frame_with_commands(&ctx, input_at(4.0), &mut state, &props);
    assert!(cmds.is_empty());
    assert!(!state.is_focus_height_animating());
}

#[test]
fn transcript_keeps_anchor_in_follow_and_scrolled_up_modes_during_composer_growth() {
    let ctx = egui::Context::default();
    let doc = synthetic_doc(40);
    let mut view = ConversationView::new(77);
    let mut composer = ComposerWidgetState::new();
    composer.release_focus(&ctx);

    let run_split = |time: f64, composer: &mut ComposerWidgetState, view: &mut ConversationView, active: bool| {
        let mut props = ComposerProps::new("anchor_test");
        props.active = active;
        let input = RawInput {
            time: Some(time),
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(744.0, 520.0))),
            ..RawInput::default()
        };
        let _ = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let body = ui.available_rect_before_wrap();
                    let prev_h = composer.last_drop_rect().map_or(96.0, |r| {
                        r.height() + composer.predicted_focus_height_delta(ui.ctx(), true) + 16.0
                    });
                    let split_y = (body.max.y - prev_h).max(body.min.y + 80.0);
                    let conv_rect = Rect::from_min_max(body.min, egui::pos2(body.max.x, split_y));
                    let comp_rect = Rect::from_min_max(egui::pos2(body.min.x, split_y), body.max);
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(conv_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| view.show(ui, &doc, ConversationViewOptions::default()),
                    );
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(comp_rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                        |ui| show(ui, composer, &props),
                    );
                });
            })
            .discard_textures();
    };

    // Settle in follow-tail mode at rest.
    for i in 0..4 {
        run_split(f64::from(i) * 0.05, &mut composer, &mut view, false);
    }
    assert!(view.is_following_tail());

    // Focus composer and step through the 120 ms growth animation.
    composer.request_focus();
    for step in 0..=8 {
        run_split(1.0 + f64::from(step) * 0.02, &mut composer, &mut view, true);
    }
    assert!(
        view.is_following_tail(),
        "follow-tail mode must remain anchored at latest line while composer grows"
    );

    // Scroll up into history, settle measured heights, then blur (empty) and re-focus: scroll offset must stay stable.
    view.set_scroll_offset_y(180.0);
    for step in 0..4 {
        run_split(2.0 + f64::from(step) * 0.02, &mut composer, &mut view, true);
    }
    assert!(!view.is_following_tail());
    let offset_before = view.scroll_offset_y();

    composer.release_focus(&ctx);
    for step in 0..=8 {
        run_split(3.0 + f64::from(step) * 0.02, &mut composer, &mut view, false);
    }
    assert!(!view.is_following_tail());
    assert!(
        (view.scroll_offset_y() - offset_before).abs() < 1.0,
        "scrolled-up offset must stay stable on blur collapse: before={offset_before}, after={}",
        view.scroll_offset_y()
    );

    composer.request_focus();
    for step in 0..=8 {
        run_split(4.0 + f64::from(step) * 0.02, &mut composer, &mut view, true);
    }
    assert!(!view.is_following_tail());
    assert!(
        (view.scroll_offset_y() - offset_before).abs() < 1.0,
        "scrolled-up offset must stay stable on focus growth: before={offset_before}, after={}",
        view.scroll_offset_y()
    );
}
