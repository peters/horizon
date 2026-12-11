//! Layout-context, viewport height, follow-tail, `scroll_to_block`, randomized
//! sequence property, and 24,000-line high-zoom precision anchor tests.

use egui::Vec2;
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node, ToolCall};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::block_layout_cache_key;
use super::super::style::ConversationMetrics;
use super::super::tests::{plain, test_ctx};
use super::super::virtual_list::{AnchorRestoreMode, VirtualListState};
use super::super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};
use super::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_rect, find_text_y, make_block,
    make_doc, make_uniform_blocks, marker, pick_visible_marker,
};

#[test]
fn anchor_restores_by_within_fraction_in_same_frame_on_width_and_zoom_change() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1010);
    let wide = Vec2::new(760.0, 420.0);
    let narrow = Vec2::new(420.0, 420.0);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (1..=35u64)
        .map(|id| {
            let text = format!(
                "{} {}",
                marker(id),
                "tide-pool coastal gauge calibration report wraps across several lines when narrowed ".repeat(8)
            );
            Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
            }
        })
        .collect();
    let doc = make_doc(blocks, 1);

    let _ = capture_default(&ctx, &mut clock, wide, &mut view, &doc, options);
    // First jump to block 18 so it is measured at `wide`, then position halfway into it.
    let metrics = ConversationMetrics::for_view(wide.x, options.zoom, ResolvedTheme::Dark);
    assert_eq!(
        view.scroll_to_block(BlockId::new(18), BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let _ = capture_default(&ctx, &mut clock, wide, &mut view, &doc, options);
    let slot18 = view.virtual_list.slots()[17];
    let mid_offset = metrics.scroll_pad_top + slot18.y_start + slot18.height * 0.5;
    view.set_scroll_offset_y(mid_offset);
    let _ = capture_default(&ctx, &mut clock, wide, &mut view, &doc, options);
    let anchor_before = view
        .virtual_list
        .capture_anchor(metrics.scroll_pad_top)
        .expect("anchor before narrow");
    assert_eq!(anchor_before.block_id, BlockId::new(18));
    assert!(
        (anchor_before.within_fraction - 0.5).abs() < 0.05,
        "setup requires mid-block anchor, got {}",
        anchor_before.within_fraction
    );

    // Narrow panel (layout-context change via LayoutInputs): frame N settles by `within_fraction`
    // in the SAME frame, so frame N+1 has exact 0.0 px shift against frame N.
    let f_n = capture_default(&ctx, &mut clock, narrow, &mut view, &doc, options);
    let narrow_metrics = ConversationMetrics::for_view(narrow.x, options.zoom, ResolvedTheme::Dark);
    let anchor_n = view
        .virtual_list
        .capture_anchor(narrow_metrics.scroll_pad_top)
        .expect("anchor after narrow");
    assert_eq!(anchor_n.block_id, BlockId::new(18));
    assert!(
        (anchor_n.within_fraction - anchor_before.within_fraction).abs() < 0.02,
        "layout-context change must restore by within_fraction: before={}, after={}",
        anchor_before.within_fraction,
        anchor_n.within_fraction
    );
    let y_n = find_text_y(&f_n.shapes, &marker(19)).expect("block 19 visible in frame N");
    let f_n1 = capture_default(&ctx, &mut clock, narrow, &mut view, &doc, options);
    let y_n1 = find_text_y(&f_n1.shapes, &marker(19)).expect("block 19 visible in frame N+1");
    assert_exact_y(y_n1, y_n, "width layout-context change frame N vs N+1");
    assert_idle_zero_repaints(&ctx, &mut clock, narrow, &mut view, &doc, options, "after width change");

    // Zoom change (1.0 -> 1.5, also a LayoutInputs context change): settles in frame N == frame N+1.
    let zoomed = ConversationViewOptions { zoom: 1.5, ..options };
    let zoom_frame_n = capture_default(&ctx, &mut clock, narrow, &mut view, &doc, zoomed);
    let z_metrics = ConversationMetrics::for_view(narrow.x, 1.5, ResolvedTheme::Dark);
    let z_anchor = view
        .virtual_list
        .capture_anchor(z_metrics.scroll_pad_top)
        .expect("anchor after zoom");
    assert_eq!(z_anchor.block_id, BlockId::new(18));
    assert!(
        (z_anchor.within_fraction - anchor_n.within_fraction).abs() < 0.02,
        "zoom change must restore by within_fraction: before={}, after={}",
        anchor_n.within_fraction,
        z_anchor.within_fraction
    );
    let zoom_y_n = find_text_y(&zoom_frame_n.shapes, &marker(18)).expect("anchor block 18 painted after zoom N");
    let zoom_frame_n1 = capture_default(&ctx, &mut clock, narrow, &mut view, &doc, zoomed);
    let zoom_y_n1 = find_text_y(&zoom_frame_n1.shapes, &marker(18)).expect("anchor block 18 painted after zoom N+1");
    assert_exact_y(zoom_y_n1, zoom_y_n, "zoom layout-context change frame N vs N+1");
    assert_idle_zero_repaints(&ctx, &mut clock, narrow, &mut view, &doc, zoomed, "after zoom change");
}

#[test]
fn anchor_exact_zero_px_on_viewport_height_change_and_composer_growth() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1011);
    let options = ConversationViewOptions::default();

    let doc = make_doc(make_uniform_blocks(1, 35, 1), 1);
    let tall = Vec2::new(760.0, 460.0);
    let shrunk_composer = Vec2::new(760.0, 340.0);
    let resized_taller = Vec2::new(760.0, 520.0);

    let _ = capture_default(&ctx, &mut clock, tall, &mut view, &doc, options);
    view.set_scroll_offset_y(420.0);
    let base = capture_default(&ctx, &mut clock, tall, &mut view, &doc, options);
    let (_, tag, y_prev) = pick_visible_marker(&base.shapes, &doc, view.last_layout().scroll_rect);

    // Composer grows -> viewport shrinks at bottom (CONV-51).
    let shrink_n = capture_default(&ctx, &mut clock, shrunk_composer, &mut view, &doc, options);
    let y_shrink_n = find_text_y(&shrink_n.shapes, &tag).expect("anchor visible after composer growth");
    assert_exact_y(y_shrink_n, y_prev, "composer growth viewport shrink frame N");
    let shrink_n1 = capture_default(&ctx, &mut clock, shrunk_composer, &mut view, &doc, options);
    let y_shrink_n1 = find_text_y(&shrink_n1.shapes, &tag).expect("anchor visible in N+1");
    assert_exact_y(y_shrink_n1, y_shrink_n, "composer growth frame N+1");

    // Panel height grows -> viewport grows.
    let grow_n = capture_default(&ctx, &mut clock, resized_taller, &mut view, &doc, options);
    let y_grow_n = find_text_y(&grow_n.shapes, &tag).expect("anchor visible after panel grow");
    assert_exact_y(y_grow_n, y_prev, "panel viewport grow frame N");
    let grow_n1 = capture_default(&ctx, &mut clock, resized_taller, &mut view, &doc, options);
    let y_grow_n1 = find_text_y(&grow_n1.shapes, &tag).expect("anchor visible in N+1");
    assert_exact_y(y_grow_n1, y_grow_n, "panel viewport grow frame N+1");
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        resized_taller,
        &mut view,
        &doc,
        options,
        "after viewport resize",
    );
}

#[test]
fn follow_tail_stays_at_bottom_in_same_frame_across_every_cause() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1012);
    let mut size = Vec2::new(760.0, 420.0);
    let mut options = ConversationViewOptions::default();

    let mut blocks = make_uniform_blocks(100, 30, 1);
    blocks[26] = Block {
        id: BlockId::new(126),
        body: BlockBody::ToolRun(vec![ToolCall {
            name: "Bash".to_owned(),
            argument: "cargo test".to_owned(),
            preview: vec!["line a".to_owned(), "line b".to_owned(), "line c".to_owned()],
        }]),
    };
    let mut rev = 1u64;
    let mut doc = make_doc(blocks.clone(), rev);

    let assert_tail_in_same_frame = |label: &str,
                                     clock: &mut SteppedClock,
                                     view: &mut ConversationView,
                                     doc: &ConversationDocument,
                                     size: Vec2,
                                     options: ConversationViewOptions| {
        let last_tag = marker(doc.blocks.last().expect("last block").id.line());
        let f_n = capture_default(&ctx, clock, size, view, doc, options);
        assert!(f_n.output.is_at_bottom, "{label}: must stay following tail in frame N");
        assert!(view.is_following_tail(), "{label}: view must follow tail");
        let rect_n = find_text_rect(&f_n.shapes, &last_tag).expect("last block must be painted in frame N");
        let scroll_rect = view.last_layout().scroll_rect;
        let metrics = ConversationMetrics::for_view(size.x, options.zoom, ResolvedTheme::Dark);
        assert!(
            rect_n.max.y <= scroll_rect.max.y + 1.0
                && rect_n.max.y >= scroll_rect.max.y - metrics.scroll_pad_bottom - 6.0,
            "{label}: last block ({rect_n:?}) must sit at bottom of scroll_rect ({scroll_rect:?})"
        );
        let f_n1 = capture_default(&ctx, clock, size, view, doc, options);
        let rect_n1 = find_text_rect(&f_n1.shapes, &last_tag).expect("last block painted in frame N+1");
        assert_exact_y(rect_n1.min.y, rect_n.min.y, &format!("{label}: tail frame N vs N+1"));
        assert!(
            !view.virtual_list.has_pending_scroll(),
            "{label}: no pending scroll after tail settle"
        );
    };

    assert_tail_in_same_frame("initial", &mut clock, &mut view, &doc, size, options);

    // 1. New revision / streaming tail growth.
    rev += 1;
    blocks.push(make_block(130, 4));
    doc = make_doc(blocks.clone(), rev);
    assert_tail_in_same_frame("tail growth", &mut clock, &mut view, &doc, size, options);

    // 2. Prepend above.
    rev += 1;
    let mut with_prepend = make_uniform_blocks(80, 10, 5);
    with_prepend.extend(blocks);
    blocks = with_prepend;
    doc = make_doc(blocks.clone(), rev);
    assert_tail_in_same_frame("prepend", &mut clock, &mut view, &doc, size, options);

    // 3. Eviction above.
    rev += 1;
    blocks.drain(0..6);
    doc = make_doc(blocks.clone(), rev);
    assert_tail_in_same_frame("eviction", &mut clock, &mut view, &doc, size, options);

    // 4. Height change above (tool run expand + streaming block growth).
    options.expand_tool_runs_by_default = true;
    assert_tail_in_same_frame("tool expand", &mut clock, &mut view, &doc, size, options);
    rev += 1;
    let near_tail_above = blocks.len() - 4;
    blocks[near_tail_above] = make_block(blocks[near_tail_above].id.line(), 7);
    doc = make_doc(blocks.clone(), rev);
    assert_tail_in_same_frame("height change above", &mut clock, &mut view, &doc, size, options);

    // 5. Layout-context change (width and zoom).
    size = Vec2::new(430.0, 420.0);
    assert_tail_in_same_frame("width change", &mut clock, &mut view, &doc, size, options);
    options.zoom = 1.4;
    assert_tail_in_same_frame("zoom change", &mut clock, &mut view, &doc, size, options);

    // 6. Viewport height change (composer growth & panel resize).
    size = Vec2::new(430.0, 310.0);
    assert_tail_in_same_frame("composer growth shrink", &mut clock, &mut view, &doc, size, options);
    size = Vec2::new(430.0, 480.0);
    assert_tail_in_same_frame("panel height grow", &mut clock, &mut view, &doc, size, options);
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after all tail causes",
    );
}

#[test]
fn scroll_to_block_loaded_alignments_and_not_loaded_and_first_visible_block() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1013);
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (1..=60u64)
        .map(|id| make_block(id, if id % 3 == 0 { 5 } else { 1 }))
        .collect();
    let doc = make_doc(blocks, 1);

    // Start at bottom (so blocks 1..45 are unmeasured).
    let initial = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    assert!(initial.output.first_visible_block.is_some());
    let bottom_y = view.scroll_offset_y();

    // Not-loaded block returns NotLoaded and leaves scroll state untouched.
    assert_eq!(
        view.scroll_to_block(BlockId::new(9999), BlockAlign::Top),
        ScrollToBlock::NotLoaded
    );
    assert!(view.is_following_tail());
    assert_eq!(view.scroll_offset_y(), bottom_y);

    // BlockAlign::Top on an unmeasured mid-document block settles in the SAME frame.
    let target_id = BlockId::new(18);
    assert_eq!(
        view.scroll_to_block(target_id, BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let top_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    assert!(!view.is_following_tail());
    assert_eq!(top_n.output.first_visible_block, Some(target_id));
    let scroll_rect = view.last_layout().scroll_rect;
    let rect_top_n = find_text_rect(&top_n.shapes, &marker(18)).expect("target block painted at Top");
    assert!(
        (rect_top_n.min.y - scroll_rect.min.y).abs() <= 1.5,
        "Top align expected min.y near {}, got {}",
        scroll_rect.min.y,
        rect_top_n.min.y
    );
    let top_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let rect_top_n1 = find_text_rect(&top_n1.shapes, &marker(18)).expect("target block in N+1");
    assert_exact_y(rect_top_n1.min.y, rect_top_n.min.y, "scroll_to_block Top N vs N+1");
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        "after scroll_to_block Top",
    );

    // BlockAlign::Center on another unmeasured block.
    let center_id = BlockId::new(30);
    assert_eq!(
        view.scroll_to_block(center_id, BlockAlign::Center),
        ScrollToBlock::Scheduled
    );
    let center_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let scroll_rect = view.last_layout().scroll_rect;
    let rect_center_n = find_text_rect(&center_n.shapes, &marker(30)).expect("target block painted at Center");
    assert!(
        (rect_center_n.center().y - scroll_rect.center().y).abs() <= 2.5,
        "Center align expected center.y near {}, got {}",
        scroll_rect.center().y,
        rect_center_n.center().y
    );
    let center_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let rect_center_n1 = find_text_rect(&center_n1.shapes, &marker(30)).expect("center block N+1");
    assert_exact_y(
        rect_center_n1.min.y,
        rect_center_n.min.y,
        "scroll_to_block Center N vs N+1",
    );

    // BlockAlign::Bottom on an unmeasured block.
    let bottom_id = BlockId::new(24);
    assert_eq!(
        view.scroll_to_block(bottom_id, BlockAlign::Bottom),
        ScrollToBlock::Scheduled
    );
    let bot_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let scroll_rect = view.last_layout().scroll_rect;
    let rect_bot_n = find_text_rect(&bot_n.shapes, &marker(24)).expect("target block painted at Bottom");
    assert!(
        (rect_bot_n.max.y - scroll_rect.max.y).abs() <= 2.5,
        "Bottom align expected max.y near {}, got {}",
        scroll_rect.max.y,
        rect_bot_n.max.y
    );
    let bot_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let rect_bot_n1 = find_text_rect(&bot_n1.shapes, &marker(24)).expect("bottom block N+1");
    assert_exact_y(rect_bot_n1.min.y, rect_bot_n.min.y, "scroll_to_block Bottom N vs N+1");

    // BlockAlign::Top on block 1 returns to scroll_offset_y == 0.0.
    assert_eq!(
        view.scroll_to_block(BlockId::new(1), BlockAlign::Top),
        ScrollToBlock::Scheduled
    );
    let first_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    assert_eq!(view.scroll_offset_y(), 0.0);
    assert_eq!(first_n.output.first_visible_block, Some(BlockId::new(1)));
}

struct XorShift64(u64);

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        usize::try_from(self.next_u64() % (upper as u64)).expect("fits usize")
    }
}

#[test]
fn property_random_document_and_layout_sequences_preserve_anchor_and_tail() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let options = ConversationViewOptions::default();

    for seed in [0x51a7_0001_u64, 0x51a7_0002_u64, 0x51a7_0003_u64] {
        run_property_sequence_seed(seed, options);
    }
}

struct PropertyStepFlags {
    op: usize,
    is_layout_change: bool,
    may_clamp_bottom: bool,
    toggled_mode: bool,
}

#[allow(clippy::too_many_arguments)]
fn apply_random_property_step(
    rng: &mut XorShift64,
    following_before: bool,
    first_visible_block: Option<BlockId>,
    blocks: &mut Vec<Block>,
    min_id: &mut u64,
    max_id: &mut u64,
    rev: &mut u64,
    size: &mut Vec2,
    view: &mut ConversationView,
) -> PropertyStepFlags {
    let op = rng.range(7);
    let mut is_layout_change = false;
    let mut may_clamp_bottom = false;
    let mut toggled_mode = false;

    match op {
        0 => {
            let n = (rng.range(3) + 1) as u64;
            let start = *min_id - n;
            let mut prefix: Vec<Block> = (start..*min_id).map(|id| make_block(id, rng.range(5) + 1)).collect();
            *min_id = start;
            prefix.append(blocks);
            *blocks = prefix;
            *rev += 1;
        }
        1 => {
            let first_vis_idx = first_visible_block
                .and_then(|id| blocks.iter().position(|b| b.id == id))
                .unwrap_or(blocks.len() / 2);
            if first_vis_idx > 4 {
                let evict = (rng.range(2) + 1).min(first_vis_idx - 3);
                blocks.drain(0..evict);
                *min_id = blocks[0].id.line();
                *rev += 1;
            }
        }
        2 => {
            let first_vis_idx = first_visible_block
                .and_then(|id| blocks.iter().position(|b| b.id == id))
                .unwrap_or(blocks.len() / 2);
            if first_vis_idx >= 2 {
                let target_idx = first_vis_idx - 1 - rng.range(first_vis_idx.min(4));
                let extra = rng.range(7);
                blocks[target_idx] = make_block(blocks[target_idx].id.line(), extra);
                *rev += 1;
            }
        }
        3 => {
            let n = (rng.range(2) + 1) as u64;
            for _ in 0..n {
                blocks.push(make_block(*max_id, rng.range(4)));
                *max_id += 1;
            }
            *rev += 1;
        }
        4 => {
            let widths = [420.0_f32, 540.0, 660.0, 780.0];
            size.x = widths[rng.range(widths.len())];
            is_layout_change = true;
        }
        5 => {
            let heights = [300.0_f32, 360.0, 420.0, 490.0];
            let next_h = heights[rng.range(heights.len())];
            if next_h > size.y {
                may_clamp_bottom = true;
            }
            size.y = next_h;
        }
        _ => {
            toggled_mode = true;
            if following_before {
                let target_y = (view.virtual_list.total_height() * 0.4).max(100.0);
                view.set_scroll_offset_y(target_y);
            } else {
                view.jump_to_latest();
            }
        }
    }

    PropertyStepFlags {
        op,
        is_layout_change,
        may_clamp_bottom,
        toggled_mode,
    }
}

fn run_property_sequence_seed(seed: u64, options: ConversationViewOptions) {
    let mut rng = XorShift64::new(seed);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(2000 + seed);

    let mut min_id = 1_000_u64;
    let mut max_id = 1_040_u64;
    let mut blocks: Vec<Block> = (min_id..max_id)
        .map(|id| make_block(id, usize::try_from(id % 3).expect("mod 3 fits")))
        .collect();
    let mut rev = 1u64;
    let mut size = Vec2::new(720.0, 420.0);
    let mut doc = make_doc(blocks.clone(), rev);

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let mid_scroll = (view.virtual_list.total_height() * 0.45).max(120.0);
    view.set_scroll_offset_y(mid_scroll);
    let mut prev = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);

    for step in 0..45 {
        let following_before = view.is_following_tail();
        let scroll_rect_before = view.last_layout().scroll_rect;
        let pre_anchor = (!following_before).then(|| pick_visible_marker(&prev.shapes, &doc, scroll_rect_before));
        let flags = apply_random_property_step(
            &mut rng,
            following_before,
            prev.output.first_visible_block,
            &mut blocks,
            &mut min_id,
            &mut max_id,
            &mut rev,
            &mut size,
            &mut view,
        );

        doc = make_doc(blocks.clone(), rev);
        let frame_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
        let frame_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);

        if flags.toggled_mode {
            assert!(
                !view.virtual_list.has_pending_scroll(),
                "seed={seed} step={step} toggle settled"
            );
            prev = frame_n1;
            continue;
        }

        let op = flags.op;
        if following_before {
            assert!(
                frame_n.output.is_at_bottom && frame_n1.output.is_at_bottom,
                "seed={seed} step={step} op={op}: must keep following tail"
            );
            let last_tag = marker(doc.blocks.last().expect("last").id.line());
            let y_n = find_text_y(&frame_n.shapes, &last_tag).expect("tail visible in N");
            let y_n1 = find_text_y(&frame_n1.shapes, &last_tag).expect("tail visible in N+1");
            assert_exact_y(y_n1, y_n, &format!("seed={seed} step={step} op={op} tail N vs N+1"));
        } else if let Some((_anchor_id, tag, y_prev)) = pre_anchor {
            assert!(
                !frame_n.output.is_at_bottom,
                "seed={seed} step={step} op={op}: must stay scrolled up"
            );
            let scroll_rect_n = view.last_layout().scroll_rect;
            let max_scroll = (view.virtual_list.total_height() + 36.0 - scroll_rect_n.height()).max(0.0);
            let at_bottom_clamp = flags.may_clamp_bottom && view.scroll_offset_y() >= max_scroll - 1.0;

            if !flags.is_layout_change && !at_bottom_clamp {
                let y_n = find_text_y(&frame_n.shapes, &tag).expect("anchor visible in frame N");
                assert_exact_y(y_n, y_prev, &format!("seed={seed} step={step} op={op} frame N"));
            }
            if let Some(y_n) = find_text_y(&frame_n.shapes, &tag) {
                let y_n1 = find_text_y(&frame_n1.shapes, &tag).expect("anchor visible in frame N+1");
                assert_exact_y(y_n1, y_n, &format!("seed={seed} step={step} op={op} frame N+1"));
            }
        }
        assert!(
            !view.virtual_list.has_pending_scroll(),
            "seed={seed} step={step} op={op}: settled frame must have no pending scroll"
        );
        prev = frame_n1;
    }
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc,
        options,
        &format!("seed={seed} final idle"),
    );
}

#[test]
fn anchor_precision_at_24000_lines_and_high_zoom() {
    // U10: 24,000 lines (= 12,000 two-line blocks) at 4x zoom (~4.5M px total height).
    // f64 prefix-sum accumulation keeps anchor restore error well below 0.5 px.
    let zoom = 4.0_f32;
    let metrics = crate::conversation_view::metrics_for_test(zoom, ResolvedTheme::Dark);
    let inputs = block_layout_cache_key(BlockId(0), 0, 720.0, 2.0, false, true, &metrics).inputs;
    let blocks: Vec<Block> = (0..12_000u64)
        .map(|i| Block {
            id: BlockId::new(i * 2),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Line {i}\nDetail {i}"))])]),
        })
        .collect();
    let doc = make_doc(blocks, 1);
    let mut list = VirtualListState::default();
    list.sync_document(&doc, inputs, false, &metrics);

    // Assign varied non-power-of-two heights across all 12,000 blocks.
    let mut expected_y_f64 = 0.0_f64;
    let gap = f64::from(metrics.block_gap);
    let target_idx = 11_950usize;
    let mut expected_target_y = 0.0_f64;
    for i in 0..12_000usize {
        #[allow(clippy::cast_precision_loss)]
        let h = ((89.6 + ((i % 7) as f32) * 0.37) * zoom).max(1.0);
        if i > 0 {
            expected_y_f64 += gap;
        }
        if i == target_idx {
            expected_target_y = expected_y_f64;
        }
        let _ = list.record_slot_height(i, h);
        expected_y_f64 += f64::from(h);
    }
    list.flush_offsets(metrics.block_gap);

    let actual_y = list.slots()[target_idx].y_start;
    let sum_drift = (f64::from(actual_y) - expected_target_y).abs();
    assert!(
        sum_drift < 0.5,
        "f64 prefix sum drift at 24k lines / 4x zoom must stay < 0.5 px, got {sum_drift:.4} px (total_h={})",
        list.total_height()
    );

    // Capture mid-block anchor near the bottom of the 4.5M px transcript, grow block 0 by +1000 px,
    // and verify capture/restore round-trip keeps screen Y error <= 0.5 px.
    let start_offset = metrics.scroll_pad_top + actual_y + 123.45;
    list.set_scroll_offset_y(start_offset);
    let anchor = list
        .capture_anchor(metrics.scroll_pad_top)
        .expect("anchor at 24k lines");
    assert_eq!(anchor.block_id, BlockId::new((target_idx as u64) * 2));
    let screen_y_before = f64::from(metrics.scroll_pad_top) + f64::from(actual_y) - f64::from(start_offset);

    let old_h0 = list.slots()[0].height;
    let _ = list.record_slot_height(0, old_h0 + 1000.0);
    list.flush_offsets(metrics.block_gap);
    let restored = list.restore_anchor(anchor, metrics.scroll_pad_top, AnchorRestoreMode::ExactPx);
    let new_y = list.slots()[target_idx].y_start;
    let screen_y_after = f64::from(metrics.scroll_pad_top) + f64::from(new_y) - f64::from(restored);
    let shift_err = (screen_y_after - screen_y_before).abs();
    assert!(
        shift_err <= 0.5,
        "anchor shift error at 24k lines / 4x zoom must stay <= 0.5 px, got {shift_err:.4} px"
    );
}
