//! Performance and cache-bound regression tests for [`super::ConversationView`].

use egui::Vec2;
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::tests::{run_frame, test_ctx};
use super::{
    ConversationAction, ConversationView, ConversationViewOptions, DEFAULT_CACHE_MAX_BYTES, MAX_TOGGLED_TOOL_RUNS,
};

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

#[test]
fn streaming_block_replaces_stale_cache_entries_and_respects_byte_budget() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(80);
    let size = Vec2::new(800.0, 600.0);
    let options = ConversationViewOptions::default();

    let mut text = String::from("Streaming analysis:");
    for rev in 1..=100u64 {
        text.push_str("\nLine ");
        text.push_str(&rev.to_string());
        text.push_str(" checked and verified against tide-pool invariants.");
        let doc = ConversationDocument::from_parts(
            true,
            vec![
                Block {
                    id: BlockId(1),
                    body: BlockBody::Person(vec![Node::Paragraph(vec![plain("Check status.")])]),
                },
                Block {
                    id: BlockId(2),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
                },
            ],
            None,
            rev,
            Vec::new(),
        );
        let _ = run_frame(&ctx, size, &mut view, &doc, options);
    }

    assert_eq!(
        view.cached_block_count(),
        2,
        "streaming updates to one block must replace its stale entry instead of accumulating revisions"
    );
    assert!(
        view.cached_bytes_used() <= DEFAULT_CACHE_MAX_BYTES,
        "layout cache bytes {} must stay within DEFAULT_CACHE_MAX_BYTES",
        view.cached_bytes_used()
    );
}

#[test]
fn layout_cache_evicts_lru_entries_when_byte_budget_exceeded() {
    let ctx = test_ctx();
    let tight_budget = 16 * 1024;
    let mut view = ConversationView::with_cache_limits(81, 256, tight_budget);
    let size = Vec2::new(800.0, 240.0);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (1..=30u64)
        .map(|i| Block {
            id: BlockId(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Block {i:02}: {}",
                "tide-pool sensor verification reading ".repeat(12)
            ))])]),
        })
        .collect();
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());

    let mut last_visible = 0usize;
    for step in 0..10u16 {
        view.set_scroll_offset_y(f32::from(step) * 220.0);
        last_visible = run_frame(&ctx, size, &mut view, &doc, options).visible_block_count;
    }

    assert!(
        view.layout_stats().evictions > 0,
        "byte-budget cap must evict LRU entries well below the 256-entry count limit"
    );
    assert!(
        view.cached_bytes_used() <= tight_budget || view.cached_block_count() <= last_visible,
        "cache bytes {} ({} entries) must stay within tight_budget {tight_budget} or the {} visible blocks",
        view.cached_bytes_used(),
        view.cached_block_count(),
        last_visible
    );
}

#[test]
fn release_layout_cache_frees_galleys_and_preserves_scroll_position() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(82);
    let size = Vec2::new(800.0, 300.0);
    let options = ConversationViewOptions::default();
    let blocks: Vec<Block> = (1..=40u64)
        .map(|i| Block {
            id: BlockId(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Paragraph {i}"))])]),
        })
        .collect();
    let doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());

    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    view.set_scroll_offset_y(240.0);
    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    let saved_scroll = view.scroll_offset_y();
    assert!(view.cached_block_count() > 0);
    assert!(view.cached_bytes_used() > 0);

    view.release_layout_cache();
    assert_eq!(view.cached_block_count(), 0);
    assert_eq!(view.cached_bytes_used(), 0);
    assert!((view.scroll_offset_y() - saved_scroll).abs() < 1.0);

    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    assert!(view.cached_block_count() > 0);
    assert!((view.scroll_offset_y() - saved_scroll).abs() < 1.0);
}

#[test]
fn toggled_tool_runs_stays_bounded_at_max_limit() {
    let mut view = ConversationView::new(83);
    let doc = ConversationDocument::from_parts(true, Vec::new(), None, 1, Vec::new());
    let actions: Vec<ConversationAction> = (1..=(MAX_TOGGLED_TOOL_RUNS as u64 + 64))
        .map(|id| ConversationAction::ToolRunToggled {
            block_id: BlockId(id),
            expanded: true,
        })
        .collect();
    view.apply_tool_run_toggles(&actions, &doc);
    assert!(
        view.toggled_tool_run_count() <= MAX_TOGGLED_TOOL_RUNS,
        "toggled_tool_runs {} must stay <= {MAX_TOGGLED_TOOL_RUNS}",
        view.toggled_tool_run_count()
    );
}

#[test]
fn visible_set_exceeding_byte_budget_hits_100_percent_and_honours_budget_when_shrunk() {
    let ctx = test_ctx();
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (1..=8u64)
        .map(|i| Block {
            id: BlockId(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Block {i:02}: {}",
                "tide-pool sensor verification reading ".repeat(8)
            ))])]),
        })
        .collect();
    let single_doc = ConversationDocument::from_parts(true, vec![blocks[0].clone()], None, 2, Vec::new());
    let mut probe = ConversationView::new(840);
    let _ = run_frame(&ctx, size, &mut probe, &single_doc, options);
    let single_block_bytes = probe.cached_bytes_used();
    assert!(single_block_bytes > 0);

    // Budget fits one block comfortably, but is smaller than all 8 visible blocks.
    let tight_budget = single_block_bytes.saturating_mul(2);
    let mut view = ConversationView::with_cache_limits(84, 256, tight_budget);
    let full_doc = ConversationDocument::from_parts(true, blocks, None, 1, Vec::new());

    // Frame 1: all 8 visible blocks exceed tight_budget; none may be evicted mid-frame.
    let out1 = run_frame(&ctx, size, &mut view, &full_doc, options);
    assert_eq!(out1.visible_block_count, 8);
    assert!(
        view.cached_bytes_used() > tight_budget,
        "test setup requires visible set ({}) to exceed tight_budget ({tight_budget})",
        view.cached_bytes_used()
    );
    assert_eq!(view.cached_block_count(), 8);
    assert_eq!(view.layout_stats().evictions, 0);

    // Frame 2: identical visible set keeps a 100% hit rate and lays out nothing.
    view.reset_layout_stats();
    let out2 = run_frame(&ctx, size, &mut view, &full_doc, options);
    assert_eq!(out2.visible_block_count, 8);
    assert_eq!(view.layout_stats().hits, 8);
    assert_eq!(view.layout_stats().misses, 0);
    assert_eq!(view.layout_stats().evictions, 0);

    // Frame 3: shrink the visible set to one already-cached block; even with zero misses,
    // earlier-frame entries are evicted and the byte budget is honoured again.
    view.reset_layout_stats();
    let out3 = run_frame(&ctx, size, &mut view, &single_doc, options);
    assert_eq!(out3.visible_block_count, 1);
    assert_eq!(view.layout_stats().hits, 1);
    assert_eq!(view.layout_stats().misses, 0);
    assert!(view.layout_stats().evictions > 0);
    assert!(
        view.cached_bytes_used() <= tight_budget,
        "cache bytes {} must return within tight_budget {tight_budget} once visible set shrinks",
        view.cached_bytes_used()
    );
}

#[test]
fn visible_set_exceeding_entry_capacity_hits_100_percent_and_honours_capacity_when_shrunk() {
    let ctx = test_ctx();
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let blocks: Vec<Block> = (1..=6u64)
        .map(|i| Block {
            id: BlockId(i),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Paragraph {i} for tide-pool capacity test."
            ))])]),
        })
        .collect();
    let full_doc = ConversationDocument::from_parts(true, blocks.clone(), None, 1, Vec::new());
    let small_doc = ConversationDocument::from_parts(true, blocks[..2].to_vec(), None, 2, Vec::new());

    let mut view = ConversationView::with_cache_limits(85, 2, DEFAULT_CACHE_MAX_BYTES);

    // Frame 1: 6 visible blocks exceed capacity=2; none may be evicted mid-frame.
    let out1 = run_frame(&ctx, size, &mut view, &full_doc, options);
    assert_eq!(out1.visible_block_count, 6);
    assert_eq!(view.cached_block_count(), 6);
    assert_eq!(view.layout_stats().evictions, 0);

    // Frame 2: 100% hit rate and zero misses.
    view.reset_layout_stats();
    let out2 = run_frame(&ctx, size, &mut view, &full_doc, options);
    assert_eq!(out2.visible_block_count, 6);
    assert_eq!(view.layout_stats().hits, 6);
    assert_eq!(view.layout_stats().misses, 0);
    assert_eq!(view.layout_stats().evictions, 0);

    // Frame 3: shrink to 2 already-cached blocks; earlier-frame entries are evicted back to capacity=2.
    view.reset_layout_stats();
    let out3 = run_frame(&ctx, size, &mut view, &small_doc, options);
    assert_eq!(out3.visible_block_count, 2);
    assert_eq!(view.layout_stats().hits, 2);
    assert_eq!(view.layout_stats().misses, 0);
    assert_eq!(view.layout_stats().evictions, 4);
    assert_eq!(view.cached_block_count(), 2);
}

#[test]
fn streaming_multi_node_block_reuses_unchanged_prefix_galleys() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(84);
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let mut nodes: Vec<Node> = (0..12)
        .map(|i| Node::Paragraph(vec![plain(&format!("Stable paragraph {i:02} in streaming answer."))]))
        .collect();
    let doc1 = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(nodes.clone()),
        }],
        None,
        1,
        Vec::new(),
    );
    let _ = run_frame(&ctx, size, &mut view, &doc1, options);
    assert_eq!(view.last_frame_shaped_galleys(), 12);

    // Append one new paragraph to the same streaming block.
    nodes.push(Node::Paragraph(vec![plain("Newly streamed tail paragraph.")]));
    let doc2 = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(nodes),
        }],
        None,
        2,
        Vec::new(),
    );
    let _ = run_frame(&ctx, size, &mut view, &doc2, options);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        1,
        "streaming append must reuse all 12 unchanged prefix galleys and shape only the 1 new paragraph"
    );
}

#[test]
fn idle_frame_shapes_zero_galleys_for_dense_blocks() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(85);
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let doc = ConversationDocument::from_parts(
        true,
        vec![
            Block {
                id: BlockId(1),
                body: BlockBody::ToolRun(vec![horizon_conversation::ToolCall {
                    name: "Bash".to_owned(),
                    argument: "cargo test".to_owned(),
                    preview: vec!["ok".to_owned()],
                }]),
            },
            Block {
                id: BlockId(2),
                body: BlockBody::Agent(vec![
                    Node::Code {
                        language: Some("rust".to_owned()),
                        text: "fn main() {}".to_owned(),
                        tokens: Vec::new(),
                    },
                    Node::List {
                        ordered: true,
                        start: 1,
                        items: (1..=12)
                            .map(|i| horizon_conversation::ListItem {
                                task: None,
                                nodes: vec![Node::Paragraph(vec![plain(&format!("Item {i}"))])],
                            })
                            .collect(),
                    },
                ]),
            },
        ],
        Some(horizon_conversation::StatusLine {
            text: "Worked for 3s · done".to_owned(),
        }),
        1,
        Vec::new(),
    );

    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    assert!(view.last_frame_shaped_galleys() > 0);

    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        0,
        "idle frame must shape zero galleys across tool runs, code headers, ordered lists, and status"
    );
}
