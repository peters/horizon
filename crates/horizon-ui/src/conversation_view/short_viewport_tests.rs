//! Regression tests for settling pending scrolls in short conversation
//! viewports (heights 0, 1, 32, 63, 64, 65 pt), structural unreachable-target
//! bounds, and normal-height scroll behaviors.

mod jump;

use std::time::Duration;

use egui::{Context, Pos2, RawInput, Rect, Vec2, ViewportId};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::style::ConversationMetrics;
use super::tests::{plain, test_ctx};
use super::virtual_list::{ScrollFrameFinish, VirtualListState};
use super::{BlockAlign, ConversationView, ConversationViewOptions, ConversationViewOutput, ScrollToBlock};

const SHORT_HEIGHTS: [f32; 6] = [0.0, 1.0, 32.0, 63.0, 64.0, 65.0];
const PANEL_WIDTH: f32 = 456.0;
const FRAME_DT: f64 = 1.0 / 60.0;

struct SteppedFrame {
    output: ConversationViewOutput,
    repaint_delay: Duration,
}

fn run_borderless_step(
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> SteppedFrame {
    let now = *clock;
    *clock += FRAME_DT;
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(now),
                predicted_dt: 1.0 / 60.0,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    output = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    let repaint_delay = full
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    SteppedFrame { output, repaint_delay }
}

fn make_doc(block_count: u64, revision: u64) -> ConversationDocument {
    let blocks: Vec<Block> = (1..=block_count)
        .map(|i| Block {
            id: BlockId::new(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Block {i:02}: tide-pool harbour gauge reading nominal."
            ))])]),
        })
        .collect();
    ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
}

fn settle_and_assert_zero_repaints(
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    label: &str,
) -> SteppedFrame {
    // Bounded settle frames (covers 190 ms ease-out animation at 60 Hz plus settle).
    for _ in 0..20 {
        let _ = run_borderless_step(ctx, clock, size, view, doc, options);
    }
    assert!(
        !view.is_scroll_animating(),
        "{label}: scroll animation did not finish in bounded frames"
    );
    assert!(
        !view.virtual_list.has_pending_scroll(),
        "{label}: pending scroll did not settle in bounded frames"
    );

    // Advance past egui's built-in floating scrollbar fade-out animation (~0.25 s).
    for _ in 0..2 {
        *clock += 0.5;
        let _ = run_borderless_step(ctx, clock, size, view, doc, options);
    }

    let mut last = None;
    for step in 0..5 {
        let frame = run_borderless_step(ctx, clock, size, view, doc, options);
        assert!(
            !view.virtual_list.has_pending_scroll(),
            "{label}: idle frame {step} re-armed a pending scroll"
        );
        assert_eq!(
            view.last_frame_offscreen_premeasures(),
            0,
            "{label}: idle frame {step} ran unexpected offscreen pre-measures"
        );
        assert_eq!(
            frame.repaint_delay,
            Duration::MAX,
            "{label}: idle frame {step} requested a repaint ({:?})",
            frame.repaint_delay
        );
        last = Some(frame);
    }
    last.expect("at least one idle frame")
}

fn apply_short_viewport_scenario(
    scenario: &str,
    ctx: &Context,
    clock: &mut f64,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) {
    match scenario {
        "live_edge" => {}
        "scrolled_up" => {
            view.set_scroll_offset_y(10.0);
        }
        "jump_to_live" => {
            view.set_scroll_offset_y(0.0);
            let _ = run_borderless_step(ctx, clock, size, view, doc, options);
            view.jump_to_latest();
        }
        "animate_to_live" => {
            view.set_scroll_offset_y(0.0);
            let _ = run_borderless_step(ctx, clock, size, view, doc, options);
            view.animate_to_latest();
        }
        "scroll_to_block_top" => {
            if let Some(first) = doc.blocks.first() {
                assert_eq!(
                    view.scroll_to_block(first.id, BlockAlign::Top),
                    ScrollToBlock::Scheduled
                );
            }
        }
        "scroll_to_block_center" => {
            if let Some(mid) = doc.blocks.get(doc.blocks.len() / 2) {
                assert_eq!(
                    view.scroll_to_block(mid.id, BlockAlign::Center),
                    ScrollToBlock::Scheduled
                );
            }
        }
        "scroll_to_block_bottom" => {
            if let Some(last) = doc.blocks.last() {
                assert_eq!(
                    view.scroll_to_block(last.id, BlockAlign::Bottom),
                    ScrollToBlock::Scheduled
                );
            }
        }
        _ => unreachable!(),
    }
}

fn assert_short_viewport_offset(
    scenario: &str,
    doc: &ConversationDocument,
    view: &ConversationView,
    expected_max: f32,
    label: &str,
) {
    let actual_y = view.scroll_offset_y();
    match scenario {
        "live_edge" | "jump_to_live" | "animate_to_live" => {
            assert!(view.is_following_tail(), "{label}: must remain at live edge");
            assert!(
                (actual_y - expected_max).abs() <= 1.0,
                "{label}: expected reachable bottom {expected_max}, got {actual_y}"
            );
        }
        "scrolled_up" => {
            let expected_scrolled = 10.0_f32.clamp(0.0, expected_max);
            assert!(
                (actual_y - expected_scrolled).abs() <= 1.0,
                "{label}: expected reachable offset {expected_scrolled}, got {actual_y}"
            );
        }
        "scroll_to_block_top" => {
            if !doc.blocks.is_empty() {
                assert!(actual_y <= 1.0, "{label}: expected top offset <= 1.0, got {actual_y}");
            }
        }
        "scroll_to_block_center" | "scroll_to_block_bottom" => {
            if !doc.blocks.is_empty() {
                assert!(
                    actual_y >= -0.01 && actual_y <= expected_max + 1.0,
                    "{label}: offset {actual_y} outside reachable [0, {expected_max}]"
                );
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn short_list_area_heights_settle_pending_scrolls_to_reachable_target_with_zero_idle_repaints() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let options = ConversationViewOptions::default();
    let docs = [
        ("empty", make_doc(0, 1)),
        ("short_1", make_doc(1, 1)),
        ("long_30", make_doc(30, 1)),
    ];
    let scenarios = [
        "live_edge",
        "scrolled_up",
        "jump_to_live",
        "animate_to_live",
        "scroll_to_block_top",
        "scroll_to_block_center",
        "scroll_to_block_bottom",
    ];

    for (doc_name, doc) in &docs {
        for &height in &SHORT_HEIGHTS {
            for scenario in scenarios {
                let ctx = test_ctx();
                let mut clock = 1.0_f64;
                let mut view = ConversationView::new(9101);
                let size = Vec2::new(PANEL_WIDTH, height);

                for _ in 0..2 {
                    let _ = run_borderless_step(&ctx, &mut clock, size, &mut view, doc, options);
                }
                apply_short_viewport_scenario(scenario, &ctx, &mut clock, size, &mut view, doc, options);

                let label = format!("doc={doc_name} h={height} scenario={scenario}");
                let settled = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, doc, options, &label);
                let layout = view.last_layout();
                assert!(
                    (layout.scroll_rect.height() - settled.output.scroll_viewport_height).abs() <= 0.01,
                    "{label}: scroll_rect height ({}) and reported viewport height ({}) must agree",
                    layout.scroll_rect.height(),
                    settled.output.scroll_viewport_height
                );
                let expected_max = (layout.actual_content_height - layout.scroll_rect.height()).max(0.0);
                assert_short_viewport_offset(scenario, doc, &view, expected_max, &label);
            }
        }
    }
}

fn step_clamped_scroll(
    list: &mut VirtualListState,
    clamped_max: f32,
    content_h: f32,
    viewport_height: f32,
    metrics: &ConversationMetrics,
    any_height_changed: bool,
    expect_override: bool,
) {
    let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
    let override_y = list.take_scroll_override(viewport_height, content_pad_y, metrics.scroll_pad_top);
    if expect_override {
        assert!(override_y.is_some(), "expected pending scroll override");
    } else {
        assert_eq!(override_y, None, "expected no scroll override on steady frame");
    }
    list.finish_scroll_frame(ScrollFrameFinish {
        actual_scroll_y: clamped_max,
        painted_y: override_y.unwrap_or(clamped_max),
        actual_content_height: content_h,
        viewport_height,
        strip_height_on_scroll_down: None,
        content_pad_y,
        tail_threshold: metrics.tail_threshold,
        scrollbar_interacted: false,
        any_height_changed,
    });
}

#[test]
fn unreachable_scroll_target_bounds_repaints_without_dropping_row_measure_retry() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let metrics = ConversationMetrics::for_view(PANEL_WIDTH, 1.0, ResolvedTheme::Dark);
    let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
    let doc = make_doc(20, 1);

    let mut list = VirtualListState::default();
    let layout_inputs =
        super::viewport::block_layout_cache_key(BlockId(0), 0, metrics.column_width, 1.0, false, true, &metrics).inputs;
    list.sync_document(&doc, layout_inputs, false, &metrics);

    let viewport_height = 32.0_f32;
    let content_h = list.total_height() + content_pad_y;
    let clamped_max = (content_h - 64.0).max(0.0);

    // Part A: Row height changes (`any_height_changed = true`) must NOT drop the pending scroll.
    list.jump_to_latest();
    for _ in 0..2 {
        step_clamped_scroll(&mut list, clamped_max, content_h, viewport_height, &metrics, true, true);
        assert!(
            list.has_pending_scroll(),
            "must keep pending scroll while row heights are still changing"
        );
    }

    // Part B: With `any_height_changed = false` and unchanged offset, the pending scroll settles.
    step_clamped_scroll(
        &mut list,
        clamped_max,
        content_h,
        viewport_height,
        &metrics,
        false,
        true,
    );
    assert!(
        !list.has_pending_scroll(),
        "stalled unreachable bottom target must clear pending scroll"
    );
    assert!(
        list.is_following_tail(),
        "must stay in follow-tail mode at reachable max"
    );
    assert!((list.scroll_offset_y() - clamped_max).abs() <= 0.01);

    for _ in 0..4 {
        step_clamped_scroll(
            &mut list,
            clamped_max,
            content_h,
            viewport_height,
            &metrics,
            false,
            false,
        );
        assert!(
            !list.has_pending_scroll(),
            "steady frame must not re-arm pending scroll"
        );
    }

    // Part C: New content re-arms tail follow and settles within 2 frames at the new clamp.
    let doc2 = make_doc(22, 2);
    list.sync_document(&doc2, layout_inputs, false, &metrics);
    assert!(list.has_pending_scroll(), "new content must re-arm tail follow");
    let content_h2 = list.total_height() + content_pad_y;
    let clamped_max2 = (content_h2 - 64.0).max(0.0);
    for _ in 0..2 {
        step_clamped_scroll(
            &mut list,
            clamped_max2,
            content_h2,
            viewport_height,
            &metrics,
            false,
            true,
        );
    }
    assert!(
        !list.has_pending_scroll(),
        "new content under clamped scroll area must settle within 2 frames"
    );
    assert!((list.scroll_offset_y() - clamped_max2).abs() <= 0.01);

    // Part D: Unreachable explicit block pin also settles at the reachable offset.
    assert_eq!(
        list.scroll_to_block(BlockId::new(22), BlockAlign::Bottom),
        ScrollToBlock::Scheduled
    );
    step_clamped_scroll(
        &mut list,
        clamped_max2,
        content_h2,
        viewport_height,
        &metrics,
        false,
        true,
    );
    assert!(
        !list.has_pending_scroll(),
        "unreachable block pin must clear pending scroll at reachable offset"
    );
}

#[test]
fn normal_height_preserves_follow_live_jump_to_live_end_and_home_animations() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = 1.0_f64;
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(9102);

    // 1. Follow live on initial load and appended block.
    let mut doc = make_doc(40, 1);
    let _ = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "initial live");
    assert!(view.is_following_tail());
    let bottom_1 = view.scroll_offset_y();
    let expected_max_1 = (view.last_layout().actual_content_height - view.last_layout().scroll_rect.height()).max(0.0);
    assert!((bottom_1 - expected_max_1).abs() <= 1.0);

    doc = make_doc(41, 2);
    let _ = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "append live");
    assert!(view.is_following_tail());
    assert!(view.scroll_offset_y() > bottom_1);

    // 2. Home animation moves to top, disengages follow_tail, and idles cleanly.
    assert_eq!(view.animate_to_history_top(), ScrollToBlock::Scheduled);
    let _ = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after Home");
    assert!(!view.is_following_tail());
    assert!(view.scroll_offset_y() <= 1.0);

    // 3. End / Jump to live animation returns to bottom, re-engages follow_tail, and idles cleanly.
    view.animate_to_latest();
    let _ = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after End");
    assert!(view.is_following_tail());
    let expected_max_2 = (view.last_layout().actual_content_height - view.last_layout().scroll_rect.height()).max(0.0);
    assert!((view.scroll_offset_y() - expected_max_2).abs() <= 1.0);

    // 4. Instant jump_to_latest from mid-list settles at bottom with zero idle repaints.
    view.set_scroll_offset_y(120.0);
    let _ = run_borderless_step(&ctx, &mut clock, size, &mut view, &doc, options);
    assert!(!view.is_following_tail());
    view.jump_to_latest();
    let _ = settle_and_assert_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after jump_to_latest");
    assert!(view.is_following_tail());
    assert!((view.scroll_offset_y() - expected_max_2).abs() <= 1.0);

    // 5. Block anchor scroll settles cleanly with zero idle repaints.
    assert_eq!(
        view.scroll_to_block(BlockId::new(20), BlockAlign::Center),
        ScrollToBlock::Scheduled
    );
    let _ = settle_and_assert_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after scroll_to_block",
    );
    assert!(!view.is_following_tail());
}
