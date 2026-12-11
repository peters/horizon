//! Document and above-viewport height-change anchor tests.

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egui::{Sense, Ui, Vec2};
use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, Embed, EmbedKind, Node, ToolCall};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::image_cache::{ConversationImageCache, ImageDecodeBackend};
use super::super::style::ConversationMetrics;
use super::super::tests::{plain, test_ctx};
use super::super::{ConversationAction, ConversationView, ConversationViewOptions, EmbedPainter};
use super::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, capture_frame, find_text_y, make_block,
    make_doc, make_uniform_blocks, marker, pick_visible_marker,
};

#[test]
fn anchor_exact_zero_px_on_new_revision_tail_growth() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1001);
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    let mut blocks = make_uniform_blocks(100, 30, 1);
    let mut doc = make_doc(blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    view.set_scroll_offset_y(420.0);
    let base = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    assert!(!view.is_following_tail());
    let (_, tag, y_prev) = pick_visible_marker(&base.shapes, &doc, view.last_layout().scroll_rect);

    for rev in 2..=12u64 {
        blocks.push(make_block(130 + rev, 3));
        doc = make_doc(blocks.clone(), rev);
        let frame_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
        let y_n = find_text_y(&frame_n.shapes, &tag).expect("anchor visible in frame N");
        assert_exact_y(y_n, y_prev, &format!("tail revision {rev} frame N"));

        let frame_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
        let y_n1 = find_text_y(&frame_n1.shapes, &tag).expect("anchor visible in frame N+1");
        assert_exact_y(y_n1, y_n, &format!("tail revision {rev} frame N+1"));
        assert!(!frame_n1.output.is_at_bottom);
    }
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, options, "after tail growth");
}

#[test]
fn anchor_exact_zero_px_on_prepend_above_viewport() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1002);
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    // Case 1: scrolled mid-transcript.
    let base_blocks = make_uniform_blocks(200, 30, 1);
    let doc1 = make_doc(base_blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc1, options);
    view.set_scroll_offset_y(360.0);
    let base = capture_default(&ctx, &mut clock, size, &mut view, &doc1, options);
    let (_, tag, y_prev) = pick_visible_marker(&base.shapes, &doc1, view.last_layout().scroll_rect);

    // Prepend 10 tall unmeasured blocks (each 6 lines so actual height >> estimate).
    let mut prepended = make_uniform_blocks(100, 10, 6);
    prepended.extend(base_blocks);
    let doc2 = make_doc(prepended, 2);

    let frame_n = capture_default(&ctx, &mut clock, size, &mut view, &doc2, options);
    let y_n = find_text_y(&frame_n.shapes, &tag).expect("anchor visible in frame N after prepend");
    assert_exact_y(y_n, y_prev, "mid-transcript prepend frame N");

    let frame_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc2, options);
    let y_n1 = find_text_y(&frame_n1.shapes, &tag).expect("anchor visible in frame N+1 after prepend");
    assert_exact_y(y_n1, y_n, "mid-transcript prepend frame N+1");
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc2, options, "after prepend");

    // Case 2: scrolled to very top (scroll_offset_y == 0.0, negative within_px for top padding).
    let mut top_view = ConversationView::new(1003);
    let top_blocks = make_uniform_blocks(500, 25, 1);
    let top_doc1 = make_doc(top_blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut top_view, &top_doc1, options);
    top_view.set_scroll_offset_y(0.0);
    let top_base = capture_default(&ctx, &mut clock, size, &mut top_view, &top_doc1, options);
    let top_tag = marker(500);
    let top_y_prev = find_text_y(&top_base.shapes, &top_tag).expect("block 500 at top");

    let mut top_prepended = make_uniform_blocks(480, 6, 4);
    top_prepended.extend(top_blocks);
    let top_doc2 = make_doc(top_prepended, 2);
    let top_n = capture_default(&ctx, &mut clock, size, &mut top_view, &top_doc2, options);
    let top_y_n = find_text_y(&top_n.shapes, &top_tag).expect("block 500 after top prepend");
    assert_exact_y(top_y_n, top_y_prev, "scroll_y=0 prepend frame N");

    let top_n1 = capture_default(&ctx, &mut clock, size, &mut top_view, &top_doc2, options);
    let top_y_n1 = find_text_y(&top_n1.shapes, &top_tag).expect("block 500 frame N+1");
    assert_exact_y(top_y_n1, top_y_n, "scroll_y=0 prepend frame N+1");
}

#[test]
fn anchor_exact_zero_px_on_eviction_above_viewport_and_anchor_eviction_limit() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1004);
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    let blocks = make_uniform_blocks(1, 50, 1);
    let doc1 = make_doc(blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc1, options);
    view.set_scroll_offset_y(900.0);
    let base = capture_default(&ctx, &mut clock, size, &mut view, &doc1, options);
    let (anchor_id, tag, y_prev) = pick_visible_marker(&base.shapes, &doc1, view.last_layout().scroll_rect);
    assert!(anchor_id.line() > 10, "anchor must be well past first 10 blocks");

    // Evict 8 blocks strictly above the anchor.
    let doc2 = make_doc(blocks[8..].to_vec(), 2);
    let frame_n = capture_default(&ctx, &mut clock, size, &mut view, &doc2, options);
    let y_n = find_text_y(&frame_n.shapes, &tag).expect("anchor visible in frame N after eviction");
    assert_exact_y(y_n, y_prev, "eviction above viewport frame N");

    let frame_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc2, options);
    let y_n1 = find_text_y(&frame_n1.shapes, &tag).expect("anchor visible in frame N+1 after eviction");
    assert_exact_y(y_n1, y_n, "eviction above viewport frame N+1");

    // Stated limit: evicting past the anchor block resets cleanly to top (0.0).
    let drop_past_anchor = usize::try_from(anchor_id.line()).expect("line fits usize") + 2;
    let doc3 = make_doc(blocks[drop_past_anchor..].to_vec(), 3);
    let evicted = capture_default(&ctx, &mut clock, size, &mut view, &doc3, options);
    assert_eq!(view.scroll_offset_y(), 0.0);
    assert_eq!(evicted.output.first_visible_block, Some(doc3.blocks[0].id));
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view,
        &doc3,
        options,
        "after anchor evicted",
    );
}

#[test]
fn anchor_exact_zero_px_on_first_measurement_and_streaming_growth_above_viewport() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    // Part A (U1-b): a block in the upper overscan grows by ~150 px in a new revision.
    let mut view_a = ConversationView::new(1005);
    let mut blocks = make_uniform_blocks(1, 45, 1);
    let doc1 = make_doc(blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, size, &mut view_a, &doc1, options);
    view_a.set_scroll_offset_y(900.0);
    let base = capture_default(&ctx, &mut clock, size, &mut view_a, &doc1, options);
    let (anchor_id, tag, y_prev) = pick_visible_marker(&base.shapes, &doc1, view_a.last_layout().scroll_rect);
    let above_idx = blocks
        .iter()
        .position(|b| b.id == anchor_id)
        .expect("anchor index")
        .saturating_sub(2);
    blocks[above_idx] = make_block(blocks[above_idx].id.line(), 8);
    let doc2 = make_doc(blocks, 2);

    let frame_n = capture_default(&ctx, &mut clock, size, &mut view_a, &doc2, options);
    let y_n = find_text_y(&frame_n.shapes, &tag).expect("anchor visible in frame N after above growth");
    assert_exact_y(y_n, y_prev, "streaming growth above viewport frame N");

    let frame_n1 = capture_default(&ctx, &mut clock, size, &mut view_a, &doc2, options);
    let y_n1 = find_text_y(&frame_n1.shapes, &tag).expect("anchor visible in frame N+1 after above growth");
    assert_exact_y(y_n1, y_n, "streaming growth above viewport frame N+1");
    assert_idle_zero_repaints(
        &ctx,
        &mut clock,
        size,
        &mut view_a,
        &doc2,
        options,
        "after above growth",
    );

    // Part B (U1-a): scrolling upward into previously unmeasured tall blocks never
    // shifts the painted screen y between frame N and frame N+1.
    let mut view_b = ConversationView::new(1006);
    let tall_blocks: Vec<Block> = (1..=60u64)
        .map(|id| {
            let extra = if id < 45 { 7 } else { 1 };
            make_block(id, extra)
        })
        .collect();
    let tall_doc = make_doc(tall_blocks, 1);
    // Warm up at the bottom so blocks 1..44 remain unmeasured.
    let _ = capture_default(&ctx, &mut clock, size, &mut view_b, &tall_doc, options);
    let bottom = view_b.scroll_offset_y();

    let mut target = bottom;
    for step in 0..8 {
        target = (target - 180.0).max(0.0);
        view_b.set_scroll_offset_y(target);
        let f_n = capture_default(&ctx, &mut clock, size, &mut view_b, &tall_doc, options);
        let (_, step_tag, y_n) = pick_visible_marker(&f_n.shapes, &tall_doc, view_b.last_layout().scroll_rect);
        let f_n1 = capture_default(&ctx, &mut clock, size, &mut view_b, &tall_doc, options);
        let y_n1 = find_text_y(&f_n1.shapes, &step_tag).expect("step anchor in N+1");
        assert_exact_y(y_n1, y_n, &format!("first-measurement step {step} frame N vs N+1"));
        target = view_b.scroll_offset_y();
    }
}

type OutcomeQueue = Arc<Mutex<VecDeque<ImageWorkerOutcome>>>;
type RecordedJobs = Arc<Mutex<Vec<(u64, AssetRef, ImageLoadPhase)>>>;

struct ScriptedImageBackend {
    outcomes: OutcomeQueue,
    submitted: RecordedJobs,
}

impl ScriptedImageBackend {
    fn new() -> (Self, OutcomeQueue, RecordedJobs) {
        let outcomes = Arc::new(Mutex::new(VecDeque::new()));
        let submitted = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                outcomes: Arc::clone(&outcomes),
                submitted: Arc::clone(&submitted),
            },
            outcomes,
            submitted,
        )
    }
}

impl ImageDecodeBackend for ScriptedImageBackend {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        self.submitted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((generation, asset, phase));
        Some(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.outcomes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }
}

struct DynamicHeightCustomEmbedPainter {
    height: f32,
}

impl EmbedPainter for DynamicHeightCustomEmbedPainter {
    // Deliberately inherits the default `measure_embed_height -> None` to verify
    // the same-frame `request_discard` safety net for custom embed painters.
    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        _block_id: BlockId,
        _embed: &Embed,
        max_width: f32,
        _metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        let _ = ui.allocate_exact_size(Vec2::new(max_width, self.height), Sense::hover());
        None
    }
}

#[test]
fn anchor_exact_zero_px_on_picture_decode_and_failure_above_viewport() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(760.0, 420.0);
    let options = ConversationViewOptions::default();

    // Part A: real ConversationImageCache header probe + missing-file collapse above viewport.
    let asset = AssetRef::new("harbour-chart.png");
    let mut blocks = make_uniform_blocks(1, 35, 1);
    blocks[10] = Block {
        id: BlockId::new(11),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: asset.clone(),
            width: 0,
            height: 0,
            fallback: "Harbour chart".to_owned(),
        })]),
    };
    let doc = make_doc(blocks, 1);
    let (backend, outcomes, submitted) = ScriptedImageBackend::new();
    let base_instant = Instant::now();
    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(move || base_instant),
        16 * 1024 * 1024,
        16,
        2,
        64,
    );
    let mut view = ConversationView::new(1007);
    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    // Position viewport just below the embed block so block 11 sits in upper overscan.
    let embed_bottom = view.virtual_list.slots()[10].y_start + view.virtual_list.slots()[10].height;
    view.set_scroll_offset_y(embed_bottom + 40.0);
    let base = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    let (_, tag, y_prev) = pick_visible_marker(&base.shapes, &doc, view.last_layout().scroll_rect);
    let generation = submitted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .first()
        .map_or(1, |(g, _, _)| *g);

    // 1. Header probe returns tall portrait aspect ratio (400x800) -> box grows.
    outcomes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(ImageWorkerOutcome {
            generation,
            asset: asset.clone(),
            result: Ok(ImageWorkerPayload::Header {
                file_size: [400, 800],
                byte_len: 48_000,
            }),
        });
    let probe_n = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    let y_probe_n = find_text_y(&probe_n.shapes, &tag).expect("anchor visible after image probe");
    assert_exact_y(y_probe_n, y_prev, "image header probe growth above viewport frame N");
    let probe_n1 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    let y_probe_n1 = find_text_y(&probe_n1.shapes, &tag).expect("anchor visible in N+1");
    assert_exact_y(y_probe_n1, y_probe_n, "image header probe frame N+1");

    // 2. Picture fails to load -> collapses from tall box to compact failure row.
    outcomes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(ImageWorkerOutcome {
            generation,
            asset,
            result: Err(ImageLoadFailure::Missing),
        });
    let fail_n = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    let y_fail_n = find_text_y(&fail_n.shapes, &tag).expect("anchor visible after image failure");
    assert_exact_y(y_fail_n, y_prev, "image failure shrink above viewport frame N");
    let fail_n1 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, options, &mut cache);
    let y_fail_n1 = find_text_y(&fail_n1.shapes, &tag).expect("anchor visible in N+1");
    assert_exact_y(y_fail_n1, y_fail_n, "image failure shrink frame N+1");

    // Part B: custom EmbedPainter without `measure_embed_height` grows +120 px above viewport
    // -> M2 `request_discard` corrects in the exact same frame.
    assert_custom_embed_painter_m2_discard(&ctx, &mut clock, size, &doc, options);
}

fn assert_custom_embed_painter_m2_discard(
    ctx: &egui::Context,
    clock: &mut SteppedClock,
    size: Vec2,
    doc: &horizon_conversation::ConversationDocument,
    options: ConversationViewOptions,
) {
    let mut custom_view = ConversationView::new(1008);
    let mut custom_painter = DynamicHeightCustomEmbedPainter { height: 60.0 };
    let _ = capture_frame(ctx, clock, size, &mut custom_view, doc, options, &mut custom_painter);
    let c_embed_bottom = custom_view.virtual_list.slots()[10].y_start + custom_view.virtual_list.slots()[10].height;
    custom_view.set_scroll_offset_y(c_embed_bottom + 40.0);
    let c_base = capture_frame(ctx, clock, size, &mut custom_view, doc, options, &mut custom_painter);
    let (_, c_tag, c_y_prev) = pick_visible_marker(&c_base.shapes, doc, custom_view.last_layout().scroll_rect);

    custom_painter.height = 180.0;
    let c_n = capture_frame(ctx, clock, size, &mut custom_view, doc, options, &mut custom_painter);
    let c_y_n = find_text_y(&c_n.shapes, &c_tag).expect("anchor visible after custom embed growth");
    assert_exact_y(c_y_n, c_y_prev, "custom embed painter +120 px above viewport frame N");
    let c_n1 = capture_frame(ctx, clock, size, &mut custom_view, doc, options, &mut custom_painter);
    let c_y_n1 = find_text_y(&c_n1.shapes, &c_tag).expect("anchor visible in frame N+1");
    assert_exact_y(c_y_n1, c_y_n, "custom embed painter frame N+1");
}

#[test]
fn anchor_exact_zero_px_on_tool_run_expand_above_viewport() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(1009);
    let size = Vec2::new(760.0, 420.0);
    let collapsed = ConversationViewOptions::default();

    let mut blocks = make_uniform_blocks(1, 35, 1);
    blocks[10] = Block {
        id: BlockId::new(11),
        body: BlockBody::ToolRun(vec![
            ToolCall {
                name: "Read".to_owned(),
                argument: "crates/tide-core/src/table.rs".to_owned(),
                preview: vec!["line 1".to_owned(), "line 2".to_owned(), "line 3".to_owned()],
            },
            ToolCall {
                name: "Bash".to_owned(),
                argument: "cargo test -p tide-core".to_owned(),
                preview: vec!["ok 12 passed".to_owned(), "0 failed".to_owned()],
            },
        ]),
    };
    let doc = make_doc(blocks, 1);

    let _ = capture_default(&ctx, &mut clock, size, &mut view, &doc, collapsed);
    let tool_bottom = view.virtual_list.slots()[10].y_start + view.virtual_list.slots()[10].height;
    view.set_scroll_offset_y(tool_bottom + 40.0);
    let base = capture_default(&ctx, &mut clock, size, &mut view, &doc, collapsed);
    let (_, tag, y_prev) = pick_visible_marker(&base.shapes, &doc, view.last_layout().scroll_rect);

    // Flip `expand_tool_runs_by_default` -> tool run above viewport expands in the same frame.
    let expanded = ConversationViewOptions {
        expand_tool_runs_by_default: true,
        ..collapsed
    };
    let exp_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, expanded);
    let y_exp_n = find_text_y(&exp_n.shapes, &tag).expect("anchor visible after tool expand");
    assert_exact_y(y_exp_n, y_prev, "tool run expand above viewport frame N");
    let exp_n1 = capture_default(&ctx, &mut clock, size, &mut view, &doc, expanded);
    let y_exp_n1 = find_text_y(&exp_n1.shapes, &tag).expect("anchor visible in N+1");
    assert_exact_y(y_exp_n1, y_exp_n, "tool run expand frame N+1");

    // Collapse back -> shrinks above viewport with zero pixel shift.
    let col_n = capture_default(&ctx, &mut clock, size, &mut view, &doc, collapsed);
    let y_col_n = find_text_y(&col_n.shapes, &tag).expect("anchor visible after tool collapse");
    assert_exact_y(y_col_n, y_prev, "tool run collapse above viewport frame N");
    assert_idle_zero_repaints(&ctx, &mut clock, size, &mut view, &doc, collapsed, "after tool toggle");
}

#[test]
fn visible_block_height_change_keeps_anchor_and_scrollbar_thumb_stable_over_two_frames() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(907);
    let size = Vec2::new(760.0, 320.0);
    let opts = ConversationViewOptions {
        history: super::super::HistoryExtentInput {
            history_generation: 0,
            loaded_rows: 120,
            unloaded_older_rows: 800,
            has_more_above: true,
            loading_older: false,
        },
        ..ConversationViewOptions::default()
    };

    let mut blocks: Vec<Block> = (0..30).map(|i| make_block(i, 1)).collect();
    blocks[14] = Block {
        id: BlockId::new(14),
        body: BlockBody::Agent(vec![
            Node::Paragraph(vec![plain(&format!("{} visible embed block", marker(14)))]),
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("visible-change.png"),
                width: 0,
                height: 0,
                fallback: "chart".to_owned(),
            }),
        ]),
    };
    let doc = make_doc(blocks, 1);

    struct LiveEmbedPainter {
        height: f32,
    }
    impl EmbedPainter for LiveEmbedPainter {
        fn paint_embed(
            &mut self,
            ui: &mut egui::Ui,
            _block_id: BlockId,
            _embed: &Embed,
            max_width: f32,
            _metrics: &ConversationMetrics,
        ) -> Option<ConversationAction> {
            let _ = ui.allocate_exact_size(Vec2::new(max_width, self.height), egui::Sense::hover());
            None
        }
    }

    let mut painter = LiveEmbedPainter { height: 60.0 };
    let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let top_reserve = view.top_reserve_height();
    assert!(top_reserve > 500.0, "expected non-zero top reserve, got {top_reserve}");
    // Scroll to block 12 inside the loaded region below the non-zero top reserve so block 14 is visible below it.
    let anchor_y_start = view.virtual_list.slots()[12].y_start;
    view.set_scroll_offset_y(top_reserve + anchor_y_start);
    for _ in 0..3 {
        let _ = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    }
    let settled = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let anchor_tag = marker(12);
    let y_before = find_text_y(&settled.shapes, &anchor_tag).expect("anchor block 12 visible");
    assert!(
        find_text_y(&settled.shapes, &marker(14)).is_some(),
        "block 14 must be visible in viewport"
    );

    // Grow visible block 14 by +180 px in one frame.
    painter.height = 240.0;
    let f_n = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let content_h_n = view.last_layout().actual_content_height;
    let y_n = find_text_y(&f_n.shapes, &anchor_tag).expect("anchor visible frame N");
    assert_exact_y(y_n, y_before, "visible block grow frame N");

    let f_n1 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let content_h_n1 = view.last_layout().actual_content_height;
    let y_n1 = find_text_y(&f_n1.shapes, &anchor_tag).expect("anchor visible frame N+1");
    assert_exact_y(y_n1, y_before, "visible block grow frame N+1");

    let f_n2 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let content_h_n2 = view.last_layout().actual_content_height;
    let y_n2 = find_text_y(&f_n2.shapes, &anchor_tag).expect("anchor visible frame N+2");
    assert_exact_y(y_n2, y_before, "visible block grow frame N+2");

    assert!(
        (content_h_n - content_h_n1).abs() <= 0.5 && (content_h_n1 - content_h_n2).abs() <= 0.5,
        "ScrollArea content height jumped across frames after visible block grow: N={content_h_n}, N+1={content_h_n1}, N+2={content_h_n2}"
    );

    // Shrink visible block 14 by -120 px in one frame.
    painter.height = 120.0;
    let s_n = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let shrink_h_n = view.last_layout().actual_content_height;
    assert_exact_y(
        find_text_y(&s_n.shapes, &anchor_tag).expect("anchor visible shrink frame N"),
        y_before,
        "visible block shrink frame N",
    );
    let s_n1 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let shrink_h_n1 = view.last_layout().actual_content_height;
    assert_exact_y(
        find_text_y(&s_n1.shapes, &anchor_tag).expect("anchor visible shrink frame N+1"),
        y_before,
        "visible block shrink frame N+1",
    );
    let s_n2 = capture_frame(&ctx, &mut clock, size, &mut view, &doc, opts, &mut painter);
    let shrink_h_n2 = view.last_layout().actual_content_height;
    assert_exact_y(
        find_text_y(&s_n2.shapes, &anchor_tag).expect("anchor visible shrink frame N+2"),
        y_before,
        "visible block shrink frame N+2",
    );
    assert!(
        (shrink_h_n - shrink_h_n1).abs() <= 0.5 && (shrink_h_n1 - shrink_h_n2).abs() <= 0.5,
        "ScrollArea content height jumped across frames after visible block shrink: N={shrink_h_n}, N+1={shrink_h_n1}, N+2={shrink_h_n2}"
    );
}
