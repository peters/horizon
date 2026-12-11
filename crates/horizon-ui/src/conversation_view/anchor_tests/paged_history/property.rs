//! Property sweep over `(reserve, viewport, offset, page height)` at 1x and 4x
//! text size asserting:
//! - THE RULE: an anchor exists iff at least one loaded block intersects the
//!   viewport, agreeing with `visible_line_range`.
//! - Screen Y of the first visible block is unchanged after an older page
//!   arrives whenever the ideal post-page offset lies in `[0, new_max_scroll]`.

use egui::Vec2;
use horizon_conversation::{BlockId, ConversationDocument};

use crate::theme::ResolvedTheme;

use super::super::super::cache::LayoutInputs;
use super::super::super::style::ConversationMetrics;
use super::super::super::virtual_list::VirtualListState;
use super::super::super::{ConversationView, ConversationViewOptions, HistoryExtentInput, block_layout_cache_key};
use super::super::{SteppedClock, assert_exact_y, capture_default, find_text_y, make_doc, make_uniform_blocks, marker};
use super::test_ctx;

#[allow(clippy::too_many_arguments)]
fn check_virtual_list_case(
    tail_doc: &ConversationDocument,
    metrics: &ConversationMetrics,
    inputs: LayoutInputs,
    zoom: f32,
    viewport_h: f32,
    unloaded_before: usize,
    raw_offset: f32,
    any_block_visible: bool,
    page_blocks: u64,
    unloaded_after: usize,
) {
    let pad_top = metrics.scroll_pad_top;
    let content_pad_y = pad_top + metrics.scroll_pad_bottom;

    let mut list = VirtualListState::default();
    list.stage_history_inputs(HistoryExtentInput {
        history_generation: 0,
        loaded_rows: 200,
        unloaded_older_rows: unloaded_before,
        has_more_above: unloaded_before > 0,
        loading_older: false,
    });
    list.sync_document(tail_doc, inputs, false, metrics);
    list.sync_viewport_height(viewport_h, pad_top);
    list.set_scroll_offset_y(raw_offset);

    let reserve_before = list.top_reserve_height();
    let loaded_origin_before = list.loaded_origin_y(pad_top);
    let view_top = f64::from(raw_offset);

    let anchor = list.capture_anchor_at_viewport(raw_offset, viewport_h, pad_top);
    let vis_range = list.visible_line_range(pad_top, viewport_h);
    assert_eq!(
        anchor.is_some(),
        any_block_visible,
        "THE RULE violated (zoom={zoom}, vp={viewport_h}, reserve={reserve_before}, offset={raw_offset})"
    );
    assert_eq!(
        vis_range.is_some(),
        any_block_visible,
        "visible_line_range disagreed with THE RULE (zoom={zoom}, vp={viewport_h}, reserve={reserve_before}, offset={raw_offset})"
    );

    let pre_block = anchor.map(|a| {
        let slot = list.find_slot(a.block_id).expect("anchor slot");
        let screen_y = loaded_origin_before + f64::from(slot.y_start) - view_top;
        (a.block_id, screen_y)
    });

    let mut next_blocks = make_uniform_blocks(1000 - page_blocks, page_blocks, 2);
    next_blocks.extend(tail_doc.blocks.iter().cloned());
    let next_doc = make_doc(next_blocks, 1);
    list.stage_history_inputs(HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 200 + usize::try_from(page_blocks).expect("fits") * 3,
        unloaded_older_rows: unloaded_after,
        has_more_above: unloaded_after > 0,
        loading_older: false,
    });
    list.sync_document(&next_doc, inputs, false, metrics);

    let post_offset = list
        .take_scroll_override(viewport_h, content_pad_y, pad_top)
        .unwrap_or_else(|| list.scroll_offset_y());

    if let Some((block_id, screen_y_before)) = pre_block {
        let slot_after = list.find_slot(block_id).expect("block survives prepend");
        let loaded_origin_after = list.loaded_origin_y(pad_top);
        let new_max_scroll = (list.total_height() + content_pad_y - viewport_h).max(0.0);
        let ideal_offset = loaded_origin_after + f64::from(slot_after.y_start) - screen_y_before;
        if ideal_offset >= 0.0 && ideal_offset <= f64::from(new_max_scroll) {
            let screen_y_after = loaded_origin_after + f64::from(slot_after.y_start) - f64::from(post_offset);
            assert!(
                (screen_y_after - screen_y_before).abs() < 1e-2,
                "screen Y shifted (zoom={zoom}, vp={viewport_h}, reserve={reserve_before}, offset={raw_offset}, page_blocks={page_blocks}, unloaded_after={unloaded_after}): before={screen_y_before}, after={screen_y_after}"
            );
        } else if ideal_offset < 0.0 {
            assert_eq!(
                post_offset, 0.0,
                "negative ideal offset must clamp to 0.0 (zoom={zoom}, reserve={reserve_before}, offset={raw_offset})"
            );
        }
    } else {
        assert!(
            (post_offset - raw_offset).abs() < 1e-3,
            "no loaded block visible -> offset must stay parked (before={raw_offset}, after={post_offset})"
        );
    }
}

fn check_painted_cases(tail_doc: &ConversationDocument) {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let rendered_cases: [(u64, f32, f32, usize, f32, u64, usize); 8] = [
        (540, 1.0, 560.0, 15, 0.0, 35, 0),
        (541, 1.0, 560.0, 15, 1.0, 20, 8),
        (542, 1.0, 720.0, 25, 0.0, 45, 0),
        (543, 1.0, 560.0, 80, 720.0, 40, 0),
        (544, 1.0, 560.0, 0, 0.0, 12, 0),
        (545, 4.0, 640.0, 4, 0.0, 20, 0),
        (546, 4.0, 640.0, 6, 1.0, 12, 3),
        (547, 1.0, 560.0, 20, 0.0, 50, 0),
    ];
    for (salt, zoom, height, unloaded_before, offset, page_blocks, unloaded_after) in rendered_cases {
        let size = Vec2::new(860.0, height);
        let mut view = ConversationView::new(salt);
        let mut opts = ConversationViewOptions {
            zoom,
            history: HistoryExtentInput {
                history_generation: 0,
                loaded_rows: 240,
                unloaded_older_rows: unloaded_before,
                has_more_above: unloaded_before > 0,
                loading_older: false,
            },
            ..ConversationViewOptions::default()
        };
        let _ = capture_default(&ctx, &mut clock, size, &mut view, tail_doc, opts);
        view.set_scroll_offset_y(offset);
        let _ = capture_default(&ctx, &mut clock, size, &mut view, tail_doc, opts);
        let before = capture_default(&ctx, &mut clock, size, &mut view, tail_doc, opts);
        let Some(first_id) = before.output.first_visible_block else {
            continue;
        };
        let tag = marker(first_id.line());
        let y_before = find_text_y(&before.shapes, &tag).expect("first visible block painted before page");

        let mut next_blocks = make_uniform_blocks(1000 - page_blocks, page_blocks, 2);
        next_blocks.extend(tail_doc.blocks.iter().cloned());
        let next_doc = make_doc(next_blocks, 1);
        opts.history = HistoryExtentInput {
            history_generation: 1,
            loaded_rows: 240 + usize::try_from(page_blocks).expect("fits") * 3,
            unloaded_older_rows: unloaded_after,
            has_more_above: unloaded_after > 0,
            loading_older: false,
        };
        let after = capture_default(&ctx, &mut clock, size, &mut view, &next_doc, opts);
        let y_after = find_text_y(&after.shapes, &tag).expect("first visible block painted after page");
        assert_exact_y(
            y_after,
            y_before,
            &format!(
                "rendered property case salt={salt} zoom={zoom} h={height} unloaded={unloaded_before} off={offset}"
            ),
        );
    }
}

#[test]
fn property_visible_loaded_block_keeps_exact_screen_y_across_reserve_viewport_offset_and_page_height() {
    let tail_doc = make_doc(make_uniform_blocks(1000, 40, 2), 1);

    for zoom in [1.0_f32, 4.0_f32] {
        let metrics = ConversationMetrics::for_view(860.0, zoom, ResolvedTheme::Dark);
        let inputs = block_layout_cache_key(BlockId(0), 0, metrics.column_width, 1.0, false, true, &metrics).inputs;
        let pad_top = metrics.scroll_pad_top;
        let content_pad_y = pad_top + metrics.scroll_pad_bottom;

        for viewport_h in [320.0_f32, 600.0_f32, 900.0_f32] {
            for unloaded_before in [0_usize, 5, 20, 40, 120] {
                let mut base = VirtualListState::default();
                base.stage_history_inputs(HistoryExtentInput {
                    history_generation: 0,
                    loaded_rows: 200,
                    unloaded_older_rows: unloaded_before,
                    has_more_above: unloaded_before > 0,
                    loading_older: false,
                });
                base.sync_document(&tail_doc, inputs, false, &metrics);
                base.sync_viewport_height(viewport_h, pad_top);
                let loaded_origin_before = base.loaded_origin_y(pad_top);
                let max_scroll_before = (base.total_height() + content_pad_y - viewport_h).max(0.0);

                #[allow(clippy::cast_possible_truncation)]
                let seam_y = (loaded_origin_before - f64::from(viewport_h)).max(0.0) as f32;
                #[allow(clippy::cast_possible_truncation)]
                let origin_y = loaded_origin_before as f32;
                let candidate_offsets = [
                    0.0_f32,
                    1.0,
                    (seam_y - 20.0).max(0.0),
                    seam_y,
                    seam_y + 1.0,
                    (origin_y * 0.5).max(0.0),
                    origin_y,
                    origin_y + 240.0,
                ];

                for raw_offset in candidate_offsets {
                    if raw_offset > max_scroll_before {
                        continue;
                    }
                    let view_top = f64::from(raw_offset);
                    let view_bottom = view_top + f64::from(viewport_h);
                    let any_block_visible = base.slots().iter().any(|slot| {
                        slot.height > 0.0
                            && loaded_origin_before + f64::from(slot.y_start) + f64::from(slot.height) > view_top
                            && loaded_origin_before + f64::from(slot.y_start) < view_bottom
                    });

                    for (page_blocks, unloaded_after) in [
                        (0_u64, 0_usize),
                        (4_u64, 0_usize),
                        (30_u64, 0_usize),
                        (15_u64, unloaded_before / 2),
                    ] {
                        if unloaded_before == 0 && (page_blocks == 0 || unloaded_after > 0) {
                            continue;
                        }
                        check_virtual_list_case(
                            &tail_doc,
                            &metrics,
                            inputs,
                            zoom,
                            viewport_h,
                            unloaded_before,
                            raw_offset,
                            any_block_visible,
                            page_blocks,
                            unloaded_after,
                        );
                    }
                }
            }
        }
    }

    check_painted_cases(&tail_doc);
}
