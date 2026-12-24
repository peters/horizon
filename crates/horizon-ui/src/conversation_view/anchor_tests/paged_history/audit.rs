//! Class-audit regression tests for paged-history anchoring:
//! - verifies the case the removed `scroll_offset_y <= 1.0` branch existed to
//!   serve (parking at top when `reserve >= viewport`) still works;
//! - one targeted test per reachable row of the anchor/pin/reserve/animation/
//!   nav-key audit table.

use egui::{Event, Pos2, Vec2};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Node, Question, QuestionFocus, QuestionOption,
};

use crate::theme::ResolvedTheme;

use super::super::super::nav_keys::PageScrollDirection;
use super::super::super::style::ConversationMetrics;
use super::super::super::tests::plain;
use super::super::super::virtual_list::VirtualListState;
use super::super::super::{
    BlockAlign, ConversationView, ConversationViewOptions, HistoryExtentInput, ScrollToBlock, block_layout_cache_key,
};
use super::super::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_y, make_doc,
    make_uniform_blocks, marker,
};
use super::{capture_with_events, primary_button, test_ctx};

fn make_overestimated_narrow_block(id: u64, byte_len: usize) -> Block {
    // Proportional 'i' glyphs are much narrower than the prose-width heuristic,
    // heuristic in `estimate.rs`, so the heuristic overestimates block height
    // before pre-measurement measures the exact wrapped galley.
    let body = format!("{} {}", marker(id), "i".repeat(byte_len));
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&body)])]),
    }
}

#[test]
fn parked_at_top_with_reserve_at_least_viewport_still_parks_for_middle_and_final_pages() {
    // The removed `scroll_offset_y <= 1.0` branch existed to let a viewport
    // parked at the top of an unloaded reserve stay parked at `y = 0` while
    // pages stream in up to line 0. With the single visibility rule, both
    // `reserve == viewport` (`loaded_origin >= viewport`) and `reserve > viewport`
    // at offsets 0.0 and 1.0 still have no loaded block on screen and stay parked.
    for (salt, unloaded_initial, unloaded_mid, start_offset, label) in [
        (520_u64, 42_usize, 40_usize, 0.0_f32, "reserve ~= viewport at offset 0"),
        (521_u64, 120_usize, 60_usize, 1.0_f32, "reserve > viewport at offset 1"),
    ] {
        let ctx = test_ctx();
        let mut clock = SteppedClock::new();
        let size = Vec2::new(860.0, 620.0);
        let mut view = ConversationView::new(salt);

        let tail_doc = make_doc(make_uniform_blocks(1000, 60, 2), 1);
        let mut opts = ConversationViewOptions {
            history: HistoryExtentInput {
                history_generation: 0,
                loaded_rows: 240,
                unloaded_older_rows: unloaded_initial,
                has_more_above: true,
                loading_older: false,
            },
            ..ConversationViewOptions::default()
        };

        let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
        view.set_scroll_offset_y(start_offset);
        let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
        let parked = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
        let loaded_origin = f64::from(parked.output.scroll_pad_top) + f64::from(view.top_reserve_height());
        let view_bottom = f64::from(view.scroll_offset_y()) + f64::from(parked.output.scroll_viewport_height);
        assert!(
            view_bottom <= loaded_origin,
            "{label}: fixture must have loaded_origin ({loaded_origin}) >= view_bottom ({view_bottom})"
        );
        assert_eq!(
            parked.output.first_visible_block, None,
            "{label}: no loaded block visible"
        );
        assert_eq!(
            parked.output.visible_line_range, None,
            "{label}: visible_line_range None"
        );
        assert!(parked.output.request_older_history, "{label}: must prefetch older page");

        // Middle page arrives while reserve still >= viewport: stays parked.
        let mut mid_blocks = make_uniform_blocks(500, 500, 2);
        mid_blocks.extend(tail_doc.blocks.iter().cloned());
        let mid_doc = make_doc(mid_blocks, 1);
        opts.history = HistoryExtentInput {
            history_generation: 1,
            loaded_rows: 740,
            unloaded_older_rows: unloaded_mid,
            has_more_above: true,
            loading_older: true,
        };
        let mid_cap = capture_default(&ctx, &mut clock, size, &mut view, &mid_doc, opts);
        assert!(
            (view.scroll_offset_y() - start_offset).abs() <= 0.5,
            "{label}: must remain parked at {start_offset}, got {}",
            view.scroll_offset_y()
        );
        assert_eq!(mid_cap.output.first_visible_block, None);

        // Final page arrives: reserve clears, Block 0 renders at top, 0 idle repaints.
        let mut full_blocks = make_uniform_blocks(0, 500, 2);
        full_blocks.extend(mid_doc.blocks.iter().cloned());
        let full_doc = make_doc(full_blocks, 1);
        opts.history = HistoryExtentInput {
            history_generation: 2,
            loaded_rows: 1240,
            unloaded_older_rows: 0,
            has_more_above: false,
            loading_older: false,
        };
        let final_cap = capture_default(&ctx, &mut clock, size, &mut view, &full_doc, opts);
        assert_eq!(view.top_reserve_height(), 0.0);
        assert_eq!(final_cap.output.first_visible_block, Some(BlockId::new(0)));
        assert!(view.scroll_offset_y() <= start_offset + 0.5);
        assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &full_doc, opts, label);
    }
}

#[test]
fn empty_page_and_short_document_boundaries_preserve_anchor_rule() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);

    // 1. Empty page at mid-list: reserve drops to 0 with 0 prepended blocks -> 0.0 px shift.
    let mut mid_view = ConversationView::new(522);
    let tail_doc = make_doc(make_uniform_blocks(500, 80, 2), 1);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 14,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(&ctx, &mut clock, size, &mut mid_view, &tail_doc, opts);
    let reserve = mid_view.top_reserve_height();
    assert!(reserve > 100.0 && reserve < 500.0);
    mid_view.set_scroll_offset_y(reserve + 600.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut mid_view, &tail_doc, opts);
    let before_empty = capture_default(&ctx, &mut clock, size, &mut mid_view, &tail_doc, opts);
    let anchor_id = before_empty.output.first_visible_block.expect("mid-list anchor");
    let tag = marker(anchor_id.line());
    let y_before = find_text_y(&before_empty.shapes, &tag).expect("anchor painted");

    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 300,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let after_empty = capture_default(&ctx, &mut clock, size, &mut mid_view, &tail_doc, opts);
    let y_after = find_text_y(&after_empty.shapes, &tag).expect("anchor visible after empty page");
    assert_exact_y(y_after, y_before, "empty page mid-list keeps 0.0 px");
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut mid_view, &tail_doc, opts, "empty_mid");

    // 2. Empty page at offset 0 with reserve < viewport: physically clamps cleanly to 0.0.
    let mut top_view = ConversationView::new(523);
    let mut top_opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 14,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(&ctx, &mut clock, size, &mut top_view, &tail_doc, top_opts);
    top_view.set_scroll_offset_y(0.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut top_view, &tail_doc, top_opts);
    let top_before = capture_default(&ctx, &mut clock, size, &mut top_view, &tail_doc, top_opts);
    assert_eq!(top_before.output.first_visible_block, Some(BlockId::new(500)));

    top_opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 300,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let top_after = capture_default(&ctx, &mut clock, size, &mut top_view, &tail_doc, top_opts);
    assert_eq!(top_view.scroll_offset_y(), 0.0);
    assert_eq!(top_after.output.first_visible_block, Some(BlockId::new(500)));
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut top_view, &tail_doc, top_opts, "empty_top");

    // 3. Document shorter than the viewport (both reserve = 0 and reserve > 0):
    // loaded blocks are on screen, so anchor / first_visible_block / visible_line_range exist.
    let short_doc = make_doc(make_uniform_blocks(10, 2, 0), 1);
    for (salt, unloaded, has_more) in [(524_u64, 0_usize, false), (525_u64, 10_usize, true)] {
        let mut short_view = ConversationView::new(salt);
        let short_opts = ConversationViewOptions {
            history: HistoryExtentInput {
                history_generation: 0,
                loaded_rows: 20,
                unloaded_older_rows: unloaded,
                has_more_above: has_more,
                loading_older: false,
            },
            ..ConversationViewOptions::default()
        };
        let cap = capture_default(&ctx, &mut clock, size, &mut short_view, &short_doc, short_opts);
        assert!(cap.output.total_height + 28.0 < cap.output.scroll_viewport_height);
        assert_eq!(cap.output.first_visible_block, Some(BlockId::new(10)));
        assert!(cap.output.visible_line_range.is_some());
    }
}

#[test]
fn page_up_uses_explicit_viewport_height_and_respects_padding_boundaries() {
    // Audit Finding #2: `scroll_by_page_anchor` must pass its explicit
    // `viewport_height` instead of reading stale `last_viewport_height`, and
    // `capture_anchor_at_viewport` must return None when a tiny viewport sits
    // strictly inside top or bottom padding with 0 loaded blocks visible.
    let metrics_1x = ConversationMetrics::for_view(860.0, 1.0, ResolvedTheme::Dark);
    let inputs_1x =
        block_layout_cache_key(BlockId(0), 0, metrics_1x.column_width, 1.0, false, true, &metrics_1x).inputs;
    let doc = make_doc(make_uniform_blocks(100, 40, 2), 1);

    let mut list = VirtualListState::default();
    list.stage_history_inputs(HistoryExtentInput {
        history_generation: 0,
        loaded_rows: 200,
        unloaded_older_rows: 24, // reserve ~= 500 pt (< 600, > 400)
        has_more_above: true,
        loading_older: false,
    });
    list.sync_document(&doc, inputs_1x, false, &metrics_1x);
    let reserve = list.top_reserve_height();
    let loaded_origin = list.loaded_origin_y(metrics_1x.scroll_pad_top);
    assert!(
        loaded_origin > 400.0 && loaded_origin < 580.0,
        "expected loaded_origin in (400, 580), got {loaded_origin} (reserve={reserve})"
    );

    // Record a stale smaller viewport (400 pt) on frame N-1, then PageUp with a
    // grown 600 pt viewport so target_y = 0.0 shows loaded blocks in 600 pt
    // (0 + 600 > loaded_origin) even though stale 400 pt would not (0 + 400 <= loaded_origin).
    list.sync_viewport_height(400.0, metrics_1x.scroll_pad_top);
    list.set_scroll_offset_y(450.0);
    let content_pad_y = metrics_1x.scroll_pad_top + metrics_1x.scroll_pad_bottom;
    let moved = list.scroll_by_page_anchor(
        -577.6,
        600.0,
        600.0,
        content_pad_y,
        metrics_1x.scroll_pad_top,
        metrics_1x.tail_threshold,
    );
    assert!(moved, "PageUp must anchor using explicit 600 pt viewport height");
    let resolved = list
        .resolve_active_pin(600.0, content_pad_y, metrics_1x.scroll_pad_top)
        .expect("PageUp must pin anchor at 0.0");
    assert!(
        resolved <= 0.5,
        "PageUp into visible short reserve must land at 0.0, got {resolved}"
    );

    // 4x text size padding boundaries: scroll_pad_top = 72.0, scroll_pad_bottom = 40.0.
    let metrics_4x = ConversationMetrics::for_view(860.0, 4.0, ResolvedTheme::Dark);
    let inputs_4x =
        block_layout_cache_key(BlockId(0), 0, metrics_4x.column_width, 1.0, false, true, &metrics_4x).inputs;
    let mut list_4x = VirtualListState::default();
    list_4x.sync_document(&doc, inputs_4x, false, &metrics_4x);
    assert_eq!(
        list_4x.capture_anchor_at_viewport(0.0, 60.0, metrics_4x.scroll_pad_top),
        None,
        "viewport strictly inside 72 pt top padding shows no loaded block"
    );
    assert!(
        list_4x
            .capture_anchor_at_viewport(0.0, 600.0, metrics_4x.scroll_pad_top)
            .is_some(),
        "normal 600 pt viewport at 4x shows Block 100"
    );
    let bottom_pad_only_y = metrics_4x.scroll_pad_top + list_4x.loaded_height() + 5.0;
    assert_eq!(
        list_4x.capture_anchor_at_viewport(bottom_pad_only_y, 30.0, metrics_4x.scroll_pad_top),
        None,
        "viewport strictly inside 40 pt bottom padding shows no loaded block"
    );
}

#[test]
fn visible_line_range_and_anchor_agree_at_exact_loaded_origin_seam_and_hidden_slots() {
    // Audit Finding #3: exact `offset + viewport == loaded_origin` seam has 0 px
    // of Block 0 on screen, so capture_anchor, first_visible_block, and
    // visible_line_range must all return None; stepping +1.0 down brings 1 px
    // of Block 0 onto screen and all three become Some together.
    let metrics = ConversationMetrics::for_view(860.0, 1.0, ResolvedTheme::Dark);
    let inputs = block_layout_cache_key(BlockId(0), 0, metrics.column_width, 1.0, false, true, &metrics).inputs;
    let doc = make_doc(make_uniform_blocks(200, 30, 1), 1);

    let mut list = VirtualListState::default();
    list.stage_history_inputs(HistoryExtentInput {
        history_generation: 0,
        loaded_rows: 100,
        unloaded_older_rows: 100,
        has_more_above: true,
        loading_older: false,
    });
    list.sync_document(&doc, inputs, false, &metrics);
    let viewport_h = 600.0_f32;
    list.sync_viewport_height(viewport_h, metrics.scroll_pad_top);
    let loaded_origin = list.loaded_origin_y(metrics.scroll_pad_top);
    assert!(loaded_origin > f64::from(viewport_h) + 50.0);

    #[allow(clippy::cast_possible_truncation)]
    let mut exact_seam_y = (loaded_origin - f64::from(viewport_h)) as f32;
    if f64::from(exact_seam_y) + f64::from(viewport_h) > loaded_origin {
        exact_seam_y = exact_seam_y.next_down();
    }
    list.set_scroll_offset_y(exact_seam_y);
    assert_eq!(
        list.capture_anchor_at_viewport(exact_seam_y, viewport_h, metrics.scroll_pad_top),
        None
    );
    assert_eq!(list.first_visible_block(metrics.scroll_pad_top), None);
    assert_eq!(list.visible_line_range(metrics.scroll_pad_top, viewport_h), None);

    let one_px_in = exact_seam_y + 1.0;
    list.set_scroll_offset_y(one_px_in);
    let anchor = list
        .capture_anchor_at_viewport(one_px_in, viewport_h, metrics.scroll_pad_top)
        .expect("1 px into Block 200 must anchor");
    assert_eq!(anchor.block_id, BlockId::new(200));
    assert_eq!(
        list.first_visible_block(metrics.scroll_pad_top),
        Some(BlockId::new(200))
    );
    let range = list
        .visible_line_range(metrics.scroll_pad_top, viewport_h)
        .expect("visible_line_range must agree with anchor");
    assert_eq!(range.start_line, 200);

    // Document with only a hidden trailing question block (`height == 0.0`):
    // no loaded block has visible pixels, so all three return None.
    let hidden_q = Block {
        id: BlockId::new(7),
        body: BlockBody::Question(Question {
            title: "Pick one".to_owned(),
            prompt: None,
            options: vec![QuestionOption {
                label: "Alpha".to_owned(),
                description: None,
                selected: true,
            }],
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: Vec::new(),
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        }),
    };
    let hidden_doc = make_doc(vec![hidden_q], 1);
    let mut hidden_list = VirtualListState::default();
    hidden_list.sync_document(&hidden_doc, inputs, true, &metrics);
    hidden_list.sync_viewport_height(viewport_h, metrics.scroll_pad_top);
    hidden_list.set_scroll_offset_y(0.0);
    assert_eq!(hidden_list.capture_anchor(metrics.scroll_pad_top), None);
    assert_eq!(hidden_list.first_visible_block(metrics.scroll_pad_top), None);
    assert_eq!(hidden_list.visible_line_range(metrics.scroll_pad_top, viewport_h), None);
}

#[test]
fn premeasure_clears_stale_pending_offset_when_measured_page_matches_reserve() {
    // Audit Finding #4: when a prepended page's heuristic estimate exceeds the
    // old top reserve (so `apply_pin_after_sync` sets `pending_scroll_offset > 0`),
    // while pre-measurement measures the actual page height <= old reserve (so
    // `resolve_active_pin` converges back to `0.0 == scroll_area_y`), premeasure
    // must clear the stale `pending_scroll_offset` instead of jumping.
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(526);

    let tail_doc = make_doc(make_uniform_blocks(500, 60, 2), 1);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 240,
            unloaded_older_rows: 15,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let reserve_before = view.top_reserve_height();
    assert!(
        reserve_before > 260.0 && reserve_before < 460.0,
        "expected reserve in (260, 460), got {reserve_before}"
    );
    view.set_scroll_offset_y(0.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    assert_eq!(view.scroll_offset_y(), 0.0);

    // Prepend 2 narrow-'i' paragraphs whose heuristic estimate exceeds
    // `reserve_before`, while their actual measured height is smaller than
    // `reserve_before`.
    let mut blocks = vec![
        make_overestimated_narrow_block(498, 720),
        make_overestimated_narrow_block(499, 720),
    ];
    blocks.extend(tail_doc.blocks.iter().cloned());
    let next_doc = make_doc(blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 255,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };

    let after = capture_default(&ctx, &mut clock, size, &mut view, &next_doc, opts);
    let block500_y_start = view
        .virtual_list
        .find_slot(BlockId::new(500))
        .expect("Block 500 slot")
        .y_start;
    assert!(
        block500_y_start < reserve_before,
        "measured prepended height ({block500_y_start}) must be < old reserve ({reserve_before}) to exercise the convergence-to-zero bug"
    );
    assert_eq!(
        view.scroll_offset_y(),
        0.0,
        "stale estimated pending_scroll_offset must be cleared when measured offset converges to 0.0"
    );
    assert_eq!(after.output.first_visible_block, Some(BlockId::new(498)));
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &next_doc, opts, "stale_pending");

    // Also verify `take_scroll_override` resolves a live `active_pin` ahead of a
    // stale `pending_scroll_offset`, matching `peek_paint_offset_y`.
    let metrics = ConversationMetrics::for_view(860.0, 1.0, ResolvedTheme::Dark);
    let content_pad_y = metrics.scroll_pad_top + metrics.scroll_pad_bottom;
    let target_block = BlockId::new(520);
    assert_eq!(
        view.virtual_list.scroll_to_block(target_block, BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let expected_pin = view
        .virtual_list
        .resolve_active_pin(500.0, content_pad_y, metrics.scroll_pad_top)
        .expect("active pin target");
    view.virtual_list.set_pending_scroll_offset(expected_pin + 250.0);
    let taken = view
        .virtual_list
        .take_scroll_override(500.0, content_pad_y, metrics.scroll_pad_top)
        .expect("override");
    assert!(
        (taken - expected_pin).abs() < 0.01,
        "take_scroll_override must prefer active_pin ({expected_pin}) over stale pending_scroll_offset, got {taken}"
    );
}

fn assert_deep_reserve_animation_monotonic(ctx: &egui::Context, clock: &mut SteppedClock, size: Vec2) {
    let short_tail = make_doc(make_uniform_blocks(1000, 14, 1), 1);
    let deep_opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 50,
            unloaded_older_rows: 160,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    for (salt, to_bottom, label) in [
        (527_u64, true, "deep_reserve_end"),
        (528_u64, false, "deep_reserve_home"),
    ] {
        let mut view = ConversationView::new(salt);
        let _ = capture_default(ctx, clock, size, &mut view, &short_tail, deep_opts);
        let reserve = view.top_reserve_height();
        assert!(reserve > 1_500.0, "{label}: need deep reserve > 1500, got {reserve}");
        view.set_scroll_offset_y(300.0);
        let _ = capture_default(ctx, clock, size, &mut view, &short_tail, deep_opts);
        let _ = capture_default(ctx, clock, size, &mut view, &short_tail, deep_opts);

        if to_bottom {
            view.animate_to_latest();
        } else {
            assert_eq!(view.animate_to_history_top(), ScrollToBlock::Scheduled);
        }

        let _ = capture_default(ctx, clock, size, &mut view, &short_tail, deep_opts);
        let mut prev_y = view.scroll_offset_y();
        for frame in 1..=20 {
            let _ = capture_default(ctx, clock, size, &mut view, &short_tail, deep_opts);
            let cur_y = view.scroll_offset_y();
            assert!(
                cur_y + 0.5 >= prev_y,
                "{label}: animation jumped backwards at frame {frame}: prev={prev_y}, cur={cur_y}"
            );
            prev_y = cur_y;
            if !view.is_scroll_animating() {
                break;
            }
        }
        assert!(!view.is_scroll_animating(), "{label}: animation must finish");
    }
}

fn assert_short_reserve_animation_survives_page_arrival(ctx: &egui::Context, clock: &mut SteppedClock, size: Vec2) {
    let mut anim_view = ConversationView::new(529);
    let mid_tail = make_doc(make_uniform_blocks(500, 14, 1), 1);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 100,
            unloaded_older_rows: 18,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(ctx, clock, size, &mut anim_view, &mid_tail, opts);
    let short_reserve = anim_view.top_reserve_height();
    assert!(short_reserve > 100.0 && short_reserve < 450.0);
    anim_view.set_scroll_offset_y(0.0);
    let _ = capture_default(ctx, clock, size, &mut anim_view, &mid_tail, opts);
    let _ = capture_default(ctx, clock, size, &mut anim_view, &mid_tail, opts);
    let bottom_before = anim_view.virtual_list.total_height() + 28.0 - anim_view.last_scroll_rect().height();
    assert!(bottom_before > 100.0 && bottom_before < 800.0);

    anim_view.animate_to_latest();
    let f0 = capture_default(ctx, clock, size, &mut anim_view, &mid_tail, opts);
    assert!(anim_view.is_scroll_animating());
    assert!(
        anim_view.scroll_offset_y() <= 1.0,
        "frame 0 from offset 0 with short reserve must not snap to loaded_origin, got {}",
        anim_view.scroll_offset_y()
    );
    let tag500 = marker(500);
    let y500_f0 = find_text_y(&f0.shapes, &tag500).expect("Block 500 visible on frame 0");
    let f1 = capture_default(ctx, clock, size, &mut anim_view, &mid_tail, opts);
    let y500_f1 = find_text_y(&f1.shapes, &tag500).expect("Block 500 visible on frame 1");
    assert!(
        y500_f1 < y500_f0,
        "Block 500 must scroll upward toward top as animation moves toward bottom"
    );

    // Final page arrives mid-animation (reserve -> 0, new blocks prepend above Block 500).
    let mut full_blocks = make_uniform_blocks(460, 40, 2);
    full_blocks.extend(mid_tail.blocks.iter().cloned());
    let full_doc = make_doc(full_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 118,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let f2 = capture_default(ctx, clock, size, &mut anim_view, &full_doc, opts);
    if let Some(y500_f2) = find_text_y(&f2.shapes, &tag500) {
        assert!(
            y500_f2 <= y500_f1 + 0.5,
            "page arrival mid-animation must not push Block 500 downwards (f1={y500_f1}, f2={y500_f2})"
        );
    }
    for _ in 0..20 {
        let _ = capture_default(ctx, clock, size, &mut anim_view, &full_doc, opts);
        if !anim_view.is_scroll_animating() {
            break;
        }
    }
    assert!(!anim_view.is_scroll_animating());
    assert!(anim_view.is_following_tail());
}

#[test]
fn scroll_animation_from_deep_reserve_is_monotonic_and_page_arrival_mid_animation_stays_anchored() {
    // Audit Finding #5:
    // Part A: starting End / Home from strictly inside a deep unloaded reserve
    // with a short loaded tail must advance monotonically with zero backwards jump.
    // Part B: short jump animation starting at offset 0.0 with reserve < viewport
    // starts at 0.0 (not loaded_origin) and tracks a page arrival mid-animation cleanly.
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    assert_deep_reserve_animation_monotonic(&ctx, &mut clock, size);
    assert_short_reserve_animation_survives_page_arrival(&ctx, &mut clock, size);
}

#[test]
fn page_up_while_straddling_deep_reserve_never_jumps_downward() {
    // Audit Finding #6: when straddling a deep unloaded reserve (`offset < loaded_origin`)
    // and pressing PageUp, `scroll_by_page_anchor` must never call
    // `scroll_to_loaded_top()` and jump downwards.
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(530);

    let doc = make_doc(make_uniform_blocks(500, 80, 2), 1);
    let deep_opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 200,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, deep_opts);
    let deep_metrics = ConversationMetrics::for_view(
        view.last_layout().scroll_rect.width(),
        deep_opts.zoom,
        ResolvedTheme::Dark,
    );
    let loaded_origin = view.top_reserve_height() + deep_metrics.scroll_pad_top;
    let straddle_y = loaded_origin - 350.0;
    assert!(straddle_y > 1_000.0);
    view.set_scroll_offset_y(straddle_y);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, deep_opts);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, deep_opts);
    let before = view.scroll_offset_y();

    let full_rect = view.last_layout().full_rect;
    let moved = view.scroll_page(PageScrollDirection::Up, full_rect, &doc, deep_opts);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, deep_opts);
    assert!(!moved, "PageUp from straddle into empty deep reserve must not jump");
    assert!(
        view.scroll_offset_y() <= before + 0.5,
        "PageUp must never move downward (before={before}, after={})",
        view.scroll_offset_y()
    );

    // With short reserve (< viewport), PageUp from within one page step of 0.0 lands at 0.0.
    let mut short_view = ConversationView::new(531);
    let short_opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 14,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(&ctx, &mut clock, size, &mut short_view, &doc, short_opts);
    let short_metrics = ConversationMetrics::for_view(
        short_view.last_layout().scroll_rect.width(),
        short_opts.zoom,
        ResolvedTheme::Dark,
    );
    let short_origin = short_view.top_reserve_height() + short_metrics.scroll_pad_top;
    short_view.set_scroll_offset_y(short_origin + 63.5);
    let _ = capture_default(&ctx, &mut clock, size, &mut short_view, &doc, short_opts);
    let _ = capture_default(&ctx, &mut clock, size, &mut short_view, &doc, short_opts);
    let short_rect = short_view.last_layout().full_rect;
    assert!(short_view.scroll_page(PageScrollDirection::Up, short_rect, &doc, short_opts));
    let landed = capture_default(&ctx, &mut clock, size, &mut short_view, &doc, short_opts);
    assert!(
        short_view.scroll_offset_y() <= 0.5,
        "expected PageUp to land at 0.0, got {}",
        short_view.scroll_offset_y()
    );
    assert_eq!(landed.output.first_visible_block, Some(BlockId::new(500)));
}

fn assert_page_arrival_during_stationary_thumb_drag(
    ctx: &egui::Context,
    clock: &mut SteppedClock,
    size: Vec2,
    tail_doc: &ConversationDocument,
    full_doc: &ConversationDocument,
) {
    let mut view = ConversationView::new(532);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 14,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(ctx, clock, size, &mut view, tail_doc, opts);
    view.set_scroll_offset_y(0.0);
    let _ = capture_default(ctx, clock, size, &mut view, tail_doc, opts);
    let settled = capture_default(ctx, clock, size, &mut view, tail_doc, opts);
    let scroll_rect = view.last_scroll_rect();
    let thumb_top = Pos2::new(scroll_rect.max.x - 5.0, scroll_rect.min.y + 10.0);

    // Hover and press on the scrollbar thumb at the top without moving it.
    let _ = capture_with_events(
        ctx,
        clock,
        size,
        &mut view,
        tail_doc,
        opts,
        vec![Event::PointerMoved(thumb_top)],
    );
    let (_, shapes_before) = capture_with_events(
        ctx,
        clock,
        size,
        &mut view,
        tail_doc,
        opts,
        vec![Event::PointerMoved(thumb_top), primary_button(thumb_top, true)],
    );
    let tag500 = marker(500);
    let y_before = find_text_y(&shapes_before, &tag500).expect("Block 500 visible during thumb hold");
    assert_eq!(settled.output.first_visible_block, Some(BlockId::new(500)));

    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 314,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let (_, shapes_after) = capture_with_events(
        ctx,
        clock,
        size,
        &mut view,
        full_doc,
        opts,
        vec![Event::PointerMoved(thumb_top)],
    );
    let y_after = find_text_y(&shapes_after, &tag500).expect("Block 500 stays visible during drag");
    assert_exact_y(
        y_after,
        y_before,
        "page arrival during stationary thumb drag at offset 0",
    );
    let _ = capture_with_events(
        ctx,
        clock,
        size,
        &mut view,
        full_doc,
        opts,
        vec![primary_button(thumb_top, false)],
    );
}

fn assert_drag_cancel_of_animation_with_page_arrival(
    ctx: &egui::Context,
    clock: &mut SteppedClock,
    size: Vec2,
    tail_doc: &ConversationDocument,
    full_doc: &ConversationDocument,
) {
    let mut drag_view = ConversationView::new(533);
    let mut drag_opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 20,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(ctx, clock, size, &mut drag_view, tail_doc, drag_opts);
    drag_view.set_scroll_offset_y(400.0);
    let _ = capture_default(ctx, clock, size, &mut drag_view, tail_doc, drag_opts);
    let srect = drag_view.last_scroll_rect();
    let drag_bar = Pos2::new(srect.max.x - 5.0, srect.min.y + 40.0);
    let _ = capture_with_events(
        ctx,
        clock,
        size,
        &mut drag_view,
        tail_doc,
        drag_opts,
        vec![Event::PointerMoved(drag_bar)],
    );
    let _ = capture_with_events(
        ctx,
        clock,
        size,
        &mut drag_view,
        tail_doc,
        drag_opts,
        vec![Event::PointerMoved(drag_bar), primary_button(drag_bar, true)],
    );
    // Paint one settled frame while holding the scrollbar thumb so pre_shapes
    // reflects the held scroll position before the page arrives.
    let (_, pre_shapes) = capture_with_events(
        ctx,
        clock,
        size,
        &mut drag_view,
        tail_doc,
        drag_opts,
        vec![Event::PointerMoved(drag_bar)],
    );
    let pre_anchor = drag_view
        .virtual_list
        .first_visible_block(18.0)
        .expect("visible block before drag-cancel");
    let pre_tag = marker(pre_anchor.line());
    let pre_y = find_text_y(&pre_shapes, &pre_tag).expect("anchor painted");

    // Arm an animation while the scrollbar drag is active, then advance a frame
    // with the final page arriving simultaneously.
    drag_view.animate_to_latest();
    drag_opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 320,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let (_, post_shapes) = capture_with_events(
        ctx,
        clock,
        size,
        &mut drag_view,
        full_doc,
        drag_opts,
        vec![Event::PointerMoved(drag_bar)],
    );
    assert!(
        !drag_view.is_scroll_animating(),
        "active scrollbar drag must cancel animation before sync"
    );
    let post_y = find_text_y(&post_shapes, &pre_tag).expect("anchor preserved across drag-cancel + page arrival");
    assert_exact_y(post_y, pre_y, "drag-cancel of animation + same-frame page arrival");
    let _ = capture_with_events(
        ctx,
        clock,
        size,
        &mut drag_view,
        full_doc,
        drag_opts,
        vec![primary_button(drag_bar, false)],
    );
}

#[test]
fn page_arrival_during_thumb_drag_and_drag_cancel_of_animation_keeps_anchor_exact_px() {
    // Audit Finding #7 + boundary:
    // Part A: stationary thumb drag held at offset 0.0 with reserve < viewport
    // keeps Block 500 at 0.0 px when the final page arrives.
    // Part B: running animation cancelled by an active scrollbar drag on the
    // exact frame a page arrives must cancel BEFORE sync so the anchor holds.
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let tail_doc = make_doc(make_uniform_blocks(500, 80, 2), 1);
    let mut full_blocks = make_uniform_blocks(460, 40, 2);
    full_blocks.extend(tail_doc.blocks.iter().cloned());
    let full_doc = make_doc(full_blocks, 1);

    assert_page_arrival_during_stationary_thumb_drag(&ctx, &mut clock, size, &tail_doc, &full_doc);
    assert_drag_cancel_of_animation_with_page_arrival(&ctx, &mut clock, size, &tail_doc, &full_doc);
}
