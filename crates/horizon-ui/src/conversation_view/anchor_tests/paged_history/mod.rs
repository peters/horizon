//! Deterministic S5 tests for paged history inside [`ConversationView`]:
//! - exact same-frame anchor invariance across top-reserve prepends (mid-list,
//!   straddling the top-reserve seam, and short top reserve at `scroll_offset_y = 0`);
//! - static loading row placement inside the top reserve with zero overlap and
//!   zero idle repaints;
//! - parked scroll offset inside the unloaded top reserve and at `y = 0`;
//! - 2.5-viewport prefetch trigger and tail-follow suppression;
//! - scrollbar track click (egui behavior) and thumb drag with bounded thumb
//!   fraction drift;
//! - `HistoryScrollbarEstimate` recalibration on `LayoutInputs` change;
//! - composite `(revision, history_generation)` embed cache key.

mod audit;
mod joined_group;
mod property;

use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, Embed, EmbedKind, Node};

use crate::test_egui::DiscardTextures as _;

use super::super::viewport::LOADING_EARLIER_LABEL;
use super::super::{
    ConversationView, ConversationViewOptions, ConversationViewOutput, HistoryExtentInput, PREFETCH_OLDER_VIEWPORTS,
};
use super::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_rect, find_text_y, make_doc,
    make_uniform_blocks, marker, pick_visible_marker,
};

pub(super) fn test_ctx() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    ctx
}

pub(super) fn capture_with_events(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    view: &mut ConversationView,
    doc: &horizon_conversation::ConversationDocument,
    options: ConversationViewOptions,
    events: Vec<Event>,
) -> (ConversationViewOutput, Vec<egui::epaint::ClippedShape>) {
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(clock.next_time()),
                predicted_dt: 1.0 / 60.0,
                events,
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    output = view.show(ui, doc, options);
                });
            },
        )
        .discard_textures();
    (output, full.shapes)
}

#[test]
fn paged_prepend_with_top_reserve_keeps_anchor_exact_px_and_zero_idle_repaints() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(501);

    let tail_doc = make_doc(make_uniform_blocks(1000, 120, 2), 1);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 400,
            unloaded_older_rows: 1600,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let reserve_before = view.top_reserve_height();
    assert!(reserve_before > 1_000.0, "expected positive top reserve");

    // Scroll into the middle of the loaded tail (away from bottom and top reserve).
    // Part of a pixel, on the 1/32 pt grid: beside a rounding edge of that grid the precision of
    // f32 in a list of 1000 blocks decides the painted row.
    let mid_offset = reserve_before + 1_800.25;
    view.set_scroll_offset_y(mid_offset);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let settled = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    assert!(!settled.output.is_at_bottom);
    let (anchor_id, tag, y_before) = pick_visible_marker(&settled.shapes, &tail_doc, view.last_scroll_rect());
    assert!(anchor_id.line() >= 1000);

    // Page 1 arrives above the tail: top_reserve shrinks while prepended blocks fill space.
    let mut page1_blocks = make_uniform_blocks(500, 500, 2);
    page1_blocks.extend(tail_doc.blocks.iter().cloned());
    let page1_doc = make_doc(page1_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 1000,
        unloaded_older_rows: 1000,
        has_more_above: true,
        loading_older: false,
    };
    let after_p1 = capture_default(&ctx, &mut clock, size, &mut view, &page1_doc, opts);
    let y_after_p1 = find_text_y(&after_p1.shapes, &tag).expect("anchor block visible after page 1");
    assert_exact_y(y_after_p1, y_before, "page 1 prepend under top_reserve");
    assert!(view.top_reserve_height() < reserve_before);
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &page1_doc, opts, "after_p1");

    // Page 2 reaches grid top: top_reserve drops to 0 while anchor stays exact.
    let mut page2_blocks = make_uniform_blocks(0, 500, 2);
    page2_blocks.extend(page1_doc.blocks.iter().cloned());
    let page2_doc = make_doc(page2_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 2,
        loaded_rows: 2000,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let after_p2 = capture_default(&ctx, &mut clock, size, &mut view, &page2_doc, opts);
    assert_eq!(view.top_reserve_height(), 0.0);
    let y_after_p2 = find_text_y(&after_p2.shapes, &tag).expect("anchor block visible after page 2");
    assert_exact_y(y_after_p2, y_before, "page 2 grid-top prepend clears reserve");
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &page2_doc, opts, "after_p2");
}

#[test]
fn viewport_straddling_top_reserve_and_first_block_stays_exact_px_on_page_arrival() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(502);

    let tail_doc = make_doc(make_uniform_blocks(500, 80, 2), 1);
    let mut opts = ConversationViewOptions {
        history_paging_supported: true,
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 1000,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let reserve = view.top_reserve_height();
    assert!(reserve > 1_000.0);

    // Position viewport so top 140 pt sits inside top_reserve and Block 500 sits below it.
    let straddle_y = (reserve + 18.0 - 140.0).max(10.0);
    view.set_scroll_offset_y(straddle_y);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let settled = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    assert!(settled.output.request_older_history);

    let loading_rect = view
        .last_loading_row_rect()
        .expect("static loading row must paint in visible reserve slice");
    assert!(
        find_text_rect(&settled.shapes, LOADING_EARLIER_LABEL).is_some(),
        "expected static loading row text in frame shapes"
    );
    let first_tag = marker(500);
    let first_block_rect = find_text_rect(&settled.shapes, &first_tag).expect("Block 500 must be visible");
    assert!(
        loading_rect.max.y <= first_block_rect.min.y + 0.5,
        "loading row {loading_rect:?} must not overlap Block 500 {first_block_rect:?}"
    );
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &tail_doc, opts, "straddle_idle");

    // Prepend older blocks [0..500): Block 500 must stay at the exact same screen pixel.
    let mut full_blocks = make_uniform_blocks(0, 500, 2);
    full_blocks.extend(tail_doc.blocks.iter().cloned());
    let full_doc = make_doc(full_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 1300,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let after = capture_default(&ctx, &mut clock, size, &mut view, &full_doc, opts);
    let y_after = find_text_y(&after.shapes, &first_tag).expect("Block 500 stays visible");
    assert_exact_y(y_after, first_block_rect.min.y, "straddling seam page arrival");
    assert!(view.last_loading_row_rect().is_none());
    assert!(
        find_text_rect(&after.shapes, &marker(499)).is_some(),
        "newly loaded Block 499 must fill the space above Block 500"
    );
}

#[test]
fn viewport_inside_unloaded_reserve_and_at_top_parks_for_incoming_pages() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(503);

    let tail_doc = make_doc(make_uniform_blocks(1000, 60, 2), 1);
    let mut opts = ConversationViewOptions {
        history_paging_supported: true,
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 240,
            unloaded_older_rows: 1000,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    view.set_scroll_offset_y(0.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let at_top = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);

    assert_eq!(at_top.output.visible_block_count, 0);
    assert_eq!(at_top.output.first_visible_block, None);
    assert_eq!(at_top.output.visible_line_range, None);
    assert!(at_top.output.request_older_history);
    assert!(view.last_loading_row_rect().is_some());
    assert!(find_text_rect(&at_top.shapes, "Scroll up for earlier messages").is_some());
    assert!(find_text_rect(&at_top.shapes, LOADING_EARLIER_LABEL).is_none());
    opts.history.loading_older = true;
    let pending = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    assert_eq!(pending.output.visible_block_count, 0);
    assert!(find_text_rect(&pending.shapes, LOADING_EARLIER_LABEL).is_some());
    assert!(find_text_rect(&pending.shapes, "Scroll up").is_none());
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &tail_doc, opts, "parked_at_top");

    // Intermediate page arrives while still more above: scroll stays parked at 0.0.
    let mut page1_blocks = make_uniform_blocks(500, 500, 2);
    page1_blocks.extend(tail_doc.blocks.iter().cloned());
    let page1_doc = make_doc(page1_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 740,
        unloaded_older_rows: 500,
        has_more_above: true,
        loading_older: true,
    };
    let mid = capture_default(&ctx, &mut clock, size, &mut view, &page1_doc, opts);
    assert!(
        view.scroll_offset_y() <= 1.0,
        "scroll offset must remain parked at top while loading to line 0, got {}",
        view.scroll_offset_y()
    );
    assert!(mid.output.request_older_history);

    // Final page reaches line 0: reserve clears, Block 0 renders at top, prefetch stops.
    let mut full_blocks = make_uniform_blocks(0, 500, 2);
    full_blocks.extend(page1_doc.blocks.iter().cloned());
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
    assert!(!final_cap.output.request_older_history);
    assert!(view.last_loading_row_rect().is_none());
    assert_eq!(final_cap.output.first_visible_block, Some(BlockId::new(0)));
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &full_doc, opts, "top_reached");
}

#[test]
fn prefetch_triggers_at_two_point_five_viewports_and_stays_off_while_following_tail() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 500.0);
    let mut view = ConversationView::new(504);

    let doc = make_doc(make_uniform_blocks(500, 120, 2), 1);
    let opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 400,
            unloaded_older_rows: 1000,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    // Following tail: never prefetch even when older history exists above.
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let at_bottom = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    assert!(at_bottom.output.is_at_bottom);
    assert!(!at_bottom.output.request_older_history);

    let reserve = view.top_reserve_height();
    let vp_h = at_bottom.output.scroll_viewport_height;
    let loaded_origin = at_bottom.output.scroll_pad_top + reserve;

    // 3.0 viewports below loaded top: outside threshold -> no prefetch.
    view.set_scroll_offset_y(loaded_origin + vp_h * (PREFETCH_OLDER_VIEWPORTS + 0.6));
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let far = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    assert!(!far.output.is_at_bottom);
    assert!(!far.output.request_older_history);

    // 2.4 viewports below loaded top (using the scrolled-up viewport height
    // with the Jump-to-live strip visible): inside 2.5-viewport threshold ->
    // prefetch fires.
    let scrolled_vp_h = far.output.scroll_viewport_height;
    let live_loaded_origin = far.output.scroll_pad_top + view.top_reserve_height();
    view.set_scroll_offset_y(live_loaded_origin + scrolled_vp_h * (PREFETCH_OLDER_VIEWPORTS - 0.1));
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let near = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    assert!(near.output.request_older_history);
}

pub(super) fn primary_button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn thumb_drag_and_track_click_preserve_egui_behavior_and_bound_thumb_jump() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 600.0);
    let mut view = ConversationView::new(505);

    let tail_doc = make_doc(make_uniform_blocks(5600, 120, 2), 1);
    let mut opts = ConversationViewOptions {
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 400,
            unloaded_older_rows: 5600,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let scroll_rect = view.last_scroll_rect();
    let offset_at_bottom = view.scroll_offset_y();
    assert!(offset_at_bottom > 10_000.0);

    // Hover the scrollbar track to make floating/solid bar hit-testable, then click above the thumb.
    let bar_x = scroll_rect.max.x - 5.0;
    let track_pos = Pos2::new(bar_x, scroll_rect.min.y + 80.0);
    let _ = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &tail_doc,
        opts,
        vec![Event::PointerMoved(track_pos)],
    );
    let _ = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &tail_doc,
        opts,
        vec![Event::PointerMoved(track_pos), primary_button(track_pos, true)],
    );
    let (after_click, _) = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &tail_doc,
        opts,
        vec![Event::PointerMoved(track_pos), primary_button(track_pos, false)],
    );
    assert!(
        !after_click.is_at_bottom && view.scroll_offset_y() < offset_at_bottom * 0.5,
        "track click must keep egui jump behavior (before={offset_at_bottom}, after={})",
        view.scroll_offset_y()
    );

    // Active thumb drag while a page arrives: thumb stays live and fraction delta stays bounded.
    let drag_pos = Pos2::new(bar_x, scroll_rect.center().y);
    let _ = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &tail_doc,
        opts,
        vec![Event::PointerMoved(drag_pos), primary_button(drag_pos, true)],
    );
    let total_before = view.virtual_list.total_height();
    let vp_h = scroll_rect.height();
    let frac_before = view.scroll_offset_y() / (total_before - vp_h).max(1.0);

    let mut page1_blocks = make_uniform_blocks(5088, 512, 2);
    page1_blocks.extend(tail_doc.blocks.iter().cloned());
    let page1_doc = make_doc(page1_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 912,
        unloaded_older_rows: 5088,
        has_more_above: true,
        loading_older: false,
    };
    let (during_drag, _) = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &page1_doc,
        opts,
        vec![Event::PointerMoved(drag_pos)],
    );
    let frac_after = view.scroll_offset_y() / (during_drag.total_height - vp_h).max(1.0);
    assert!(
        (frac_after - frac_before).abs() < 0.025,
        "thumb fraction jumped across page arrival during drag: before={frac_before:.5}, after={frac_after:.5}"
    );
    let _ = capture_with_events(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &page1_doc,
        opts,
        vec![primary_button(drag_pos, false)],
    );
}

#[test]
fn scrollbar_estimate_recalibrates_on_layout_inputs_change_and_keeps_anchor_stable() {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 600.0);
    let mut view = ConversationView::new(506);

    let doc = make_doc(make_uniform_blocks(500, 100, 2), 1);
    let mut opts = ConversationViewOptions {
        zoom: 1.0,
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 300,
            unloaded_older_rows: 1000,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let px_per_row_1x = view.virtual_list.scrollbar_estimate().px_per_row();
    let reserve_1x = view.top_reserve_height();
    view.set_scroll_offset_y(reserve_1x + 1_216.5);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let settled_1x = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let anchor_1x = settled_1x.output.first_visible_block.expect("anchor block at 1x");

    // Zoom to 2x: LayoutInputs changes -> estimate recalibrates and anchor stays on same block.
    opts.zoom = 2.0;
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let settled_2x = capture_default(&ctx, &mut clock, size, &mut view, &doc, opts);
    let px_per_row_2x = view.virtual_list.scrollbar_estimate().px_per_row();
    assert!(
        px_per_row_2x > px_per_row_1x * 1.5,
        "expected 2x zoom to recalibrate px_per_row (1x={px_per_row_1x}, 2x={px_per_row_2x})"
    );
    assert_eq!(settled_2x.output.first_visible_block, Some(anchor_1x));
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, opts, "after_zoom_2x");
}

#[test]
fn document_has_embeds_for_generation_updates_when_older_page_has_embed_on_same_revision() {
    let mut view = ConversationView::new(507);
    let tail_doc = make_doc(make_uniform_blocks(500, 10, 0), 5);
    assert!(!view.document_has_embeds_for_generation(&tail_doc, 0));

    let embed_block = Block {
        id: BlockId::new(10),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new("assets/tide-chart.png"),
            width: 320,
            height: 200,
            fallback: "tide chart".to_owned(),
        })]),
    };
    let mut paged_blocks = vec![embed_block];
    paged_blocks.extend(tail_doc.blocks.iter().cloned());
    let paged_doc = make_doc(paged_blocks, 5);
    assert!(
        view.document_has_embeds_for_generation(&paged_doc, 1),
        "history_generation bump on identical revision must re-check embeds"
    );
}

fn assert_short_reserve_case(
    salt: u64,
    zoom: f32,
    loaded_initial: usize,
    unloaded_initial: usize,
    unloaded_mid: usize,
    start_offset: f32,
    label: &str,
) {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 766.0);
    let mut view = ConversationView::new(salt);

    let tail_doc = make_doc(make_uniform_blocks(500, 80, 2), 1);
    let mut opts = ConversationViewOptions {
        zoom,
        history_paging_supported: true,
        history: HistoryExtentInput {
            history_generation: 0,
            loaded_rows: loaded_initial,
            unloaded_older_rows: unloaded_initial,
            has_more_above: true,
            loading_older: true,
        },
        ..ConversationViewOptions::default()
    };

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let reserve = view.top_reserve_height();
    let scroll_h = view.last_scroll_rect().height();
    assert!(
        reserve > 0.0 && reserve + 44.5 * zoom < scroll_h - 40.0,
        "{label}: expected short top reserve < viewport (reserve={reserve}, scroll_h={scroll_h})"
    );

    view.set_scroll_offset_y(start_offset);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    let settled = capture_default(&ctx, &mut clock, size, &mut view, &tail_doc, opts);
    assert!(!settled.output.is_at_bottom, "{label}: must be scrolled up");
    assert!(settled.output.request_older_history, "{label}: must request older page");
    assert_eq!(
        settled.output.first_visible_block,
        Some(BlockId::new(500)),
        "{label}: first loaded block is visible below short top reserve and must anchor"
    );
    assert!(
        settled.output.visible_line_range.is_some(),
        "{label}: visible_line_range must agree with anchor"
    );
    let loading_rect = view
        .last_loading_row_rect()
        .expect("static loading row must paint in short reserve");
    let first_tag = marker(500);
    let first_block_rect = find_text_rect(&settled.shapes, &first_tag).expect("Block 500 must be visible");
    assert!(
        loading_rect.max.y <= first_block_rect.min.y + 0.5,
        "{label}: loading row must not overlap Block 500"
    );
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &tail_doc, opts, label);

    // Middle page arrives: reserve shrinks while staying > 0; Block 500 shifts 0.0 px.
    let mut mid_blocks = make_uniform_blocks(460, 40, 2);
    mid_blocks.extend(tail_doc.blocks.iter().cloned());
    let mid_doc = make_doc(mid_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: loaded_initial + (unloaded_initial - unloaded_mid),
        unloaded_older_rows: unloaded_mid,
        has_more_above: true,
        loading_older: true,
    };
    let after_mid = capture_default(&ctx, &mut clock, size, &mut view, &mid_doc, opts);
    let y_after_mid = find_text_y(&after_mid.shapes, &first_tag).expect("Block 500 stays visible after mid page");
    assert_exact_y(y_after_mid, first_block_rect.min.y, &format!("{label} middle page"));
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &mid_doc,
        opts,
        &format!("{label}_mid_idle"),
    );

    // Final page arrives: reserve drops to 0.0; Block 500 stays at exact same screen Y.
    let mut final_blocks = make_uniform_blocks(420, 40, 2);
    final_blocks.extend(mid_doc.blocks.iter().cloned());
    let final_doc = make_doc(final_blocks, 1);
    opts.history = HistoryExtentInput {
        history_generation: 2,
        loaded_rows: loaded_initial + unloaded_initial,
        unloaded_older_rows: 0,
        has_more_above: false,
        loading_older: false,
    };
    let after_final = capture_default(&ctx, &mut clock, size, &mut view, &final_doc, opts);
    assert_eq!(view.top_reserve_height(), 0.0);
    assert!(view.last_loading_row_rect().is_none());
    let y_after_final = find_text_y(&after_final.shapes, &first_tag).expect("Block 500 stays visible after final page");
    assert_exact_y(y_after_final, first_block_rect.min.y, &format!("{label} final page"));
    assert!(
        find_text_rect(&after_final.shapes, &marker(499)).is_some(),
        "{label}: newly loaded Block 499 must appear above Block 500"
    );
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &final_doc,
        opts,
        &format!("{label}_final_idle"),
    );
}

#[test]
fn short_top_reserve_at_offset_zero_keeps_visible_block_exact_px_on_page_arrival() {
    // Reviewer's case (CONV-69): reserve < viewport while scrolled to offset 0.0
    // (and 1.0, and at 4x text size). Both the static loading row and the first
    // loaded blocks are visible; an anchor must exist so middle and final page
    // arrivals keep the first visible block at 0.0 px screen-Y shift.
    for (salt, zoom, loaded_initial, unloaded_initial, unloaded_mid, start_offset, label) in [
        (508_u64, 1.0_f32, 300_usize, 14_usize, 7_usize, 0.0_f32, "1x offset=0"),
        (509_u64, 1.0_f32, 300_usize, 14_usize, 7_usize, 1.0_f32, "1x offset=1"),
        (510_u64, 4.0_f32, 1250_usize, 3_usize, 1_usize, 0.0_f32, "4x offset=0"),
    ] {
        assert_short_reserve_case(
            salt,
            zoom,
            loaded_initial,
            unloaded_initial,
            unloaded_mid,
            start_offset,
            label,
        );
    }
}
