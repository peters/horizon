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

    for step in 0..10u16 {
        view.set_scroll_offset_y(f32::from(step) * 220.0);
        let _ = run_frame(&ctx, size, &mut view, &doc, options);
    }

    assert!(
        view.layout_stats().evictions > 0,
        "byte-budget cap must evict LRU entries well below the 256-entry count limit"
    );
    assert!(
        view.cached_bytes_used() <= tight_budget || view.cached_block_count() == 1,
        "cache bytes {} must remain bounded by tight_budget {tight_budget}",
        view.cached_bytes_used()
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
