//! Performance and cache-bound regression tests for [`super::ConversationView`].

use std::fmt::Write as _;

use egui::Vec2;
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::tests::{run_frame, test_ctx};
use super::{
    ConversationAction, ConversationView, ConversationViewOptions, DEFAULT_CACHE_MAX_BYTES, MAX_TOGGLED_TOOL_RUNS,
};
use crate::test_egui::DiscardTextures as _;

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

fn baseline_layout_inputs() -> super::cache::LayoutInputs {
    let font = egui::FontId::proportional(14.0);
    super::cache::LayoutInputs::from_params(super::cache::LayoutKeyParams {
        tag: super::cache::TAG_PARAGRAPH,
        content_hash: 0x1234_5678_9abc_def0,
        wrap_width: 420.0,
        font: &font,
        line_height: 22.4,
        text_color: egui::Color32::from_rgb(230, 232, 236),
        bg_color: egui::Color32::from_rgb(28, 30, 36),
        theme: crate::theme::ResolvedTheme::Dark,
        zoom: 1.0,
        pixels_per_point: 1.0,
        indent: 22.0,
        marker_width: 22.0,
        style_flags: super::cache::weight_style_bits(crate::typeface::Weight::Regular),
    })
}

fn single_input_mutations() -> Vec<(&'static str, super::cache::LayoutInputs)> {
    let base_font = egui::FontId::proportional(14.0);
    let mono_font = egui::FontId::monospace(14.0);
    let bigger_font = egui::FontId::proportional(15.0);
    let named_font = egui::FontId::new(14.0, egui::FontFamily::Name("Custom".into()));
    let with_font = |font: &egui::FontId, mut_fn: fn(&mut super::cache::LayoutKeyParams<'_>)| {
        let mut params = super::cache::LayoutKeyParams {
            tag: super::cache::TAG_PARAGRAPH,
            content_hash: 0x1234_5678_9abc_def0,
            wrap_width: 420.0,
            font,
            line_height: 22.4,
            text_color: egui::Color32::from_rgb(230, 232, 236),
            bg_color: egui::Color32::from_rgb(28, 30, 36),
            theme: crate::theme::ResolvedTheme::Dark,
            zoom: 1.0,
            pixels_per_point: 1.0,
            indent: 22.0,
            marker_width: 22.0,
            style_flags: super::cache::weight_style_bits(crate::typeface::Weight::Regular),
        };
        mut_fn(&mut params);
        super::cache::LayoutInputs::from_params(params)
    };
    let noop: fn(&mut super::cache::LayoutKeyParams<'_>) = |_| {};

    vec![
        ("tag", with_font(&base_font, |p| p.tag = super::cache::TAG_HEADING)),
        ("content_hash", with_font(&base_font, |p| p.content_hash ^= 1)),
        ("wrap_width", with_font(&base_font, |p| p.wrap_width = 415.0)),
        ("font_family_mono", with_font(&mono_font, noop)),
        ("font_family_named", with_font(&named_font, noop)),
        ("font_size", with_font(&bigger_font, noop)),
        ("line_height", with_font(&base_font, |p| p.line_height = 24.0)),
        (
            "text_color",
            with_font(&base_font, |p| p.text_color = egui::Color32::from_rgb(180, 184, 192)),
        ),
        (
            "bg_color",
            with_font(&base_font, |p| p.bg_color = egui::Color32::from_rgb(40, 44, 52)),
        ),
        (
            "theme",
            with_font(&base_font, |p| p.theme = crate::theme::ResolvedTheme::Light),
        ),
        ("zoom", with_font(&base_font, |p| p.zoom = 1.25)),
        ("pixels_per_point", with_font(&base_font, |p| p.pixels_per_point = 2.0)),
        ("indent", with_font(&base_font, |p| p.indent = 28.0)),
        ("marker_width", with_font(&base_font, |p| p.marker_width = 28.0)),
        (
            "style_flags",
            with_font(&base_font, |p| p.style_flags |= super::cache::STYLE_FLAG_ITALIC),
        ),
    ]
}

#[test]
fn block_layout_cache_misses_when_any_layout_input_changes() {
    let base = baseline_layout_inputs();
    let base_key = super::cache::LayoutCacheKey {
        block_id: BlockId(1),
        inputs: base,
    };
    let mut cache = super::cache::BlockLayoutCache::default();
    cache.insert(base_key, super::cache::CachedBlockLayout::default(), 1);
    assert!(cache.get(&base_key, 2).is_some(), "identical key must hit");

    for (field, mutated) in single_input_mutations() {
        let mutated_key = super::cache::LayoutCacheKey {
            block_id: BlockId(1),
            inputs: mutated,
        };
        assert!(
            cache.get(&mutated_key, 3).is_none(),
            "BlockLayoutCache::get must miss when `{field}` changes alone"
        );
        if field == "content_hash" {
            assert!(
                cache.get_for_streaming_reuse(&mutated_key).is_some(),
                "streaming reuse must allow reuse when only content_hash changes"
            );
        } else {
            assert!(
                cache.get_for_streaming_reuse(&mutated_key).is_none(),
                "get_for_streaming_reuse must reject reuse when `{field}` changes alone"
            );
        }
    }
}

#[test]
fn prefix_galley_reuse_misses_when_any_layout_input_changes() {
    let ctx = test_ctx();
    let base = baseline_layout_inputs();
    let build_sample = || {
        (
            egui::text::LayoutJob::simple(
                "Sample prefix galley text.".to_owned(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
                420.0,
            ),
            Vec::new(),
        )
    };

    let mut prev_galleys = Vec::new();
    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            let mut pool = super::inline::GalleyPool::miss();
            let _ = pool.next_or_layout_keyed(ui, || base, build_sample);
            assert_eq!(pool.shaped_count(), 1);
            if let Some(galleys) = pool.into_galleys() {
                prev_galleys = galleys;
            }
        })
        .discard_textures();

    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            let mut hit_pool = super::inline::GalleyPool::miss_with_reuse(&prev_galleys);
            let _ = hit_pool.next_or_layout_keyed(ui, || base, build_sample);
            assert_eq!(hit_pool.shaped_count(), 0, "identical LayoutInputs must reuse galley");

            for (field, mutated) in single_input_mutations() {
                let mut miss_pool = super::inline::GalleyPool::miss_with_reuse(&prev_galleys);
                let _ = miss_pool.next_or_layout_keyed(ui, || mutated, build_sample);
                assert_eq!(
                    miss_pool.shaped_count(),
                    1,
                    "prefix galley reuse must miss and re-shape when `{field}` changes alone"
                );
            }
        })
        .discard_textures();
}

#[test]
fn status_line_cache_misses_when_any_layout_input_changes() {
    let ctx = test_ctx();
    let base = baseline_layout_inputs();
    let font = egui::FontId::proportional(12.5);
    let color = egui::Color32::from_rgb(200, 200, 200);

    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            let mut cache = None;
            let (_, first_hit) =
                super::lookup_or_layout_status_galley(ui, "Working", 320.0, &font, color, base, 1, &mut cache);
            assert!(!first_hit, "cold status cache must miss");
            let (_, second_hit) =
                super::lookup_or_layout_status_galley(ui, "Working", 320.0, &font, color, base, 1, &mut cache);
            assert!(second_hit, "identical status inputs must hit cached galley");

            for (field, mutated) in single_input_mutations() {
                let mut slot = cache.as_ref().map(|entry| super::CachedStatusGalley {
                    text: entry.text.clone(),
                    inputs: entry.inputs,
                    atlas_epoch: entry.atlas_epoch,
                    galley: std::sync::Arc::clone(&entry.galley),
                });
                let (_, hit) =
                    super::lookup_or_layout_status_galley(ui, "Working", 320.0, &font, color, mutated, 1, &mut slot);
                assert!(!hit, "status line cache must miss when `{field}` changes alone");
            }

            let (_, text_hit) =
                super::lookup_or_layout_status_galley(ui, "Worked for 3s", 320.0, &font, color, base, 1, &mut cache);
            assert!(!text_hit, "status line cache must miss when text changes");

            let (_, epoch_hit) =
                super::lookup_or_layout_status_galley(ui, "Worked for 3s", 320.0, &font, color, base, 2, &mut cache);
            assert!(!epoch_hit, "status line cache must miss when atlas_epoch changes");
        })
        .discard_textures();

    // End-to-end check through ConversationView when pixels_per_point changes.
    let mut view = ConversationView::new(86);
    let size = Vec2::new(600.0, 300.0);
    let options = ConversationViewOptions::default();
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Status cache test.")])]),
        }],
        Some(horizon_conversation::StatusLine {
            text: "Worked for 2s".to_owned(),
        }),
        1,
        Vec::new(),
    );
    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    let first_status = view.cached_status_galley();
    assert!(first_status.is_some());
    ctx.set_pixels_per_point(2.0);
    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    let after_ppp = view.cached_status_galley();
    if let (Some(a), Some(b)) = (first_status, after_ppp) {
        assert!(
            !std::sync::Arc::ptr_eq(&a, &b),
            "status galley must re-shape when pixels_per_point changes"
        );
    }
    ctx.set_pixels_per_point(1.0);
}

fn assert_list_paragraphs_no_overflow(
    view: &ConversationView,
    col_w: f32,
    min_marker_col: f32,
    expected_items: usize,
    label: &str,
) {
    let cached = view.cached_block_galleys(BlockId(1));
    assert!(cached.is_some(), "{label}: block layout must be cached");
    let Some(cached) = cached else {
        return;
    };
    let mut paragraph_count = 0usize;
    for entry in &cached.galleys {
        if let Some(inputs) = entry.inputs
            && inputs.tag == super::cache::TAG_PARAGRAPH
        {
            paragraph_count += 1;
            let actual_marker = f32::from_bits(inputs.marker_width_bits);
            let actual_wrap = f32::from_bits(inputs.wrap_width_bits);
            assert!(
                actual_marker >= min_marker_col - 0.5,
                "{label}: paragraph {paragraph_count} marker_width {actual_marker} < expected {min_marker_col}"
            );
            assert!(
                actual_marker + actual_wrap <= col_w + 0.5,
                "{label}: paragraph {paragraph_count} marker ({actual_marker}) + wrap ({actual_wrap}) exceeds column {col_w}"
            );
            assert!(
                (entry.galley.job.wrap.max_width - actual_wrap).abs() <= 0.5,
                "{label}: paragraph {paragraph_count} retained stale wrap_width {} != {actual_wrap}",
                entry.galley.job.wrap.max_width
            );
            assert!(
                entry.galley.rect.max.x <= actual_wrap + 0.5,
                "{label}: paragraph {paragraph_count} galley right edge {} exceeds item text area {actual_wrap}",
                entry.galley.rect.max.x
            );
            for (row_idx, row) in entry.galley.rows.iter().enumerate() {
                for glyph in &row.glyphs {
                    let glyph_right = row.pos.x + glyph.pos.x + glyph.advance_width;
                    assert!(
                        glyph_right <= actual_wrap + 0.5,
                        "{label}: paragraph {paragraph_count} row {row_idx} glyph right {glyph_right} exceeds item text area {actual_wrap}"
                    );
                    assert!(
                        actual_marker + glyph_right <= col_w + 0.5,
                        "{label}: paragraph {paragraph_count} row {row_idx} glyph right {} exceeds column {col_w}",
                        actual_marker + glyph_right
                    );
                }
            }
        }
    }
    assert_eq!(
        paragraph_count, expected_items,
        "{label}: expected one paragraph galley per list item"
    );
}

#[test]
fn streaming_ordered_list_9_to_10_and_99_to_100_rewraps_without_overflow() {
    let ctx = test_ctx();
    let probe_ctx = test_ctx();
    let mut view = ConversationView::new(87);
    let size = Vec2::new(360.0, 4200.0);
    let options = ConversationViewOptions::default();

    let make_doc = |count: usize, rev: u64| {
        let items: Vec<horizon_conversation::ListItem> = (1..=count)
            .map(|i| horizon_conversation::ListItem {
                task: None,
                nodes: vec![Node::Paragraph(vec![plain(&format!(
                    "Item {i:03}: tide-pool verification stream line with enough words to wrap cleanly across multiple lines inside the list text column."
                ))])],
            })
            .collect();
        ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId(1),
                body: BlockBody::Agent(vec![Node::List {
                    ordered: true,
                    start: 1,
                    items,
                }]),
            }],
            None,
            rev,
            Vec::new(),
        )
    };

    let measure_marker_col = |item_count: usize, col_w: f32| -> f32 {
        let mut measured = 0.0_f32;
        let metrics = super::style::ConversationMetrics::for_zoom(options.zoom, crate::theme::current_theme());
        let _ = probe_ctx
            .run_ui(egui::RawInput::default(), |ui| {
                measured = super::blocks::ordered_marker_col_width(ui, 1, item_count, col_w, &metrics);
            })
            .discard_textures();
        measured
    };

    // Stream 9 items, then grow to 10 items.
    let doc9 = make_doc(9, 1);
    let _ = run_frame(&ctx, size, &mut view, &doc9, options);
    let col_w = view.last_layout().column_rect.map_or(304.0, |rect| rect.width());
    let marker_col_9 = measure_marker_col(9, col_w);
    assert_list_paragraphs_no_overflow(&view, col_w, marker_col_9, 9, "9 items");

    let doc10 = make_doc(10, 2);
    let _ = run_frame(&ctx, size, &mut view, &doc10, options);
    let col_w_10 = view.last_layout().column_rect.map_or(col_w, |rect| rect.width());
    let marker_col_10 = measure_marker_col(10, col_w_10);
    assert!(
        marker_col_10 > marker_col_9,
        "marker column must widen from 9 ({marker_col_9}) to 10 ({marker_col_10}) items"
    );
    assert_list_paragraphs_no_overflow(&view, col_w_10, marker_col_10, 10, "9 -> 10 streaming");

    // Growing 10 -> 11 keeps the same marker column width and reuses all 10 prior paragraphs.
    let doc11 = make_doc(11, 3);
    let _ = run_frame(&ctx, size, &mut view, &doc11, options);
    let marker_col_11 = measure_marker_col(11, col_w_10);
    if (marker_col_11 - marker_col_10).abs() < 0.01 {
        assert!(
            view.last_frame_shaped_galleys() <= 4,
            "10 -> 11 with unchanged marker width should reuse prior paragraphs, shaped {}",
            view.last_frame_shaped_galleys()
        );
    }

    // Stream 99 items, then grow to 100 items.
    let doc99 = make_doc(99, 4);
    let _ = run_frame(&ctx, size, &mut view, &doc99, options);
    let col_w_99 = view.last_layout().column_rect.map_or(col_w, |rect| rect.width());
    let marker_col_99 = measure_marker_col(99, col_w_99);
    assert_list_paragraphs_no_overflow(&view, col_w_99, marker_col_99, 99, "99 items");

    let doc100 = make_doc(100, 5);
    let _ = run_frame(&ctx, size, &mut view, &doc100, options);
    let col_w_100 = view.last_layout().column_rect.map_or(col_w, |rect| rect.width());
    let marker_col_100 = measure_marker_col(100, col_w_100);
    assert!(
        marker_col_100 > marker_col_99,
        "marker column must widen from 99 ({marker_col_99}) to 100 ({marker_col_100}) items"
    );
    assert_list_paragraphs_no_overflow(&view, col_w_100, marker_col_100, 100, "99 -> 100 streaming");
}

#[test]
fn virtual_list_sorted_merge_preserves_measured_heights_across_sliding_eviction() {
    use super::style::ConversationMetrics;
    use super::virtual_list::VirtualListState;
    use crate::theme::ResolvedTheme;

    let metrics = ConversationMetrics::for_zoom(1.0, ResolvedTheme::Dark);
    let inputs = baseline_layout_inputs();
    let mut vlist = VirtualListState::default();

    let make_doc = |start: u64, end: u64, rev: u64| {
        let blocks = (start..=end)
            .map(|id| Block {
                id: BlockId(id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!("Turn {id}"))])]),
            })
            .collect();
        ConversationDocument::from_parts(true, blocks, None, rev, Vec::new())
    };

    let doc1 = make_doc(10, 40, 1);
    vlist.sync_document(&doc1, inputs, false, &metrics);
    let _ = vlist.record_measured_height(5, 123.0, 0.0); // BlockId(15)
    let _ = vlist.record_measured_height(20, 234.0, 0.0); // BlockId(30)
    vlist.flush_offsets(metrics.block_gap);

    // Slide window forward: evict 10..=14, keep 15..=40, append 41..=45.
    let doc2 = make_doc(15, 45, 2);
    vlist.sync_document(&doc2, inputs, false, &metrics);
    assert_eq!(vlist.slots()[0].id, BlockId(15));
    assert!((vlist.slots()[0].height - 123.0).abs() < 0.01);
    assert!(vlist.slots()[0].measured);
    assert_eq!(vlist.slots()[15].id, BlockId(30));
    assert!((vlist.slots()[15].height - 234.0).abs() < 0.01);
    assert!(vlist.slots()[15].measured);
    assert!(!vlist.slots().last().expect("tail slot").measured);
}

#[test]
fn virtual_list_invalidates_measured_heights_when_any_layout_input_changes() {
    use super::style::ConversationMetrics;
    use super::virtual_list::VirtualListState;
    use crate::theme::ResolvedTheme;

    let metrics = ConversationMetrics::for_zoom(1.0, ResolvedTheme::Dark);
    let base = baseline_layout_inputs();
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain("Measured block.")])]),
        }],
        None,
        1,
        Vec::new(),
    );

    for (field, mutated) in single_input_mutations() {
        if field == "content_hash" {
            continue;
        }
        let mut vlist = VirtualListState::default();
        vlist.sync_document(&doc, base, false, &metrics);
        let _ = vlist.record_measured_height(0, 145.0, 0.0);
        assert!(vlist.slots()[0].measured);

        vlist.sync_document(&doc, mutated, false, &metrics);
        assert!(
            !vlist.slots()[0].measured,
            "VirtualListState::sync_document must invalidate measured heights when `{field}` changes alone"
        );
    }
}

#[test]
fn word_wise_question_hash_changes_on_every_field() {
    use super::cache::hash_block_body;
    use horizon_conversation::{Question, QuestionOption, QuestionReviewAnswer, QuestionTab};

    let base_question = Question {
        title: "Choose target".to_owned(),
        prompt: Some("Pick one".to_owned()),
        options: vec![
            QuestionOption {
                label: "Alpha".to_owned(),
                description: Some("First".to_owned()),
                selected: false,
            },
            QuestionOption {
                label: "Beta".to_owned(),
                description: Some("Second".to_owned()),
                selected: false,
            },
        ],
        multi_select: false,
        tabs: vec![
            QuestionTab {
                title: "Step 1".to_owned(),
                answered: false,
            },
            QuestionTab {
                title: "Step 2".to_owned(),
                answered: false,
            },
        ],
        active_tab: Some(0),
        review: vec![QuestionReviewAnswer {
            question: "Env".to_owned(),
            answer: "Dev".to_owned(),
        }],
        allow_free_text: false,
    };
    let q_base = hash_block_body(&BlockBody::Question(base_question.clone()));
    let mut q_title = base_question.clone();
    q_title.title = "Choose another".to_owned();
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_title)));
    let mut q_prompt = base_question.clone();
    q_prompt.prompt = Some("Pick two".to_owned());
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_prompt)));
    let mut q_multi = base_question.clone();
    q_multi.multi_select = true;
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_multi)));
    let mut q_free = base_question.clone();
    q_free.allow_free_text = true;
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_free)));
    let mut q_tab = base_question.clone();
    q_tab.tabs[0].answered = true;
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_tab)));
    let mut q_active_1 = base_question.clone();
    q_active_1.active_tab = Some(1);
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_active_1)));
    let mut q_active_submit = base_question.clone();
    q_active_submit.active_tab = Some(2);
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_active_submit)));
    let mut q_active_none = base_question.clone();
    q_active_none.active_tab = None;
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_active_none)));
    let mut q_review = base_question.clone();
    q_review.review[0].answer = "Prod".to_owned();
    assert_ne!(q_base, hash_block_body(&BlockBody::Question(q_review)));
    let mut q_cursor_0 = base_question.clone();
    q_cursor_0.options[0].selected = true;
    let h_cursor_0 = hash_block_body(&BlockBody::Question(q_cursor_0));
    assert_ne!(q_base, h_cursor_0);
    let mut q_cursor_1 = base_question;
    q_cursor_1.options[1].selected = true;
    let h_cursor_1 = hash_block_body(&BlockBody::Question(q_cursor_1));
    assert_ne!(q_base, h_cursor_1);
    assert_ne!(h_cursor_0, h_cursor_1);
}

#[test]
fn word_wise_block_hash_changes_on_every_node_field() {
    use super::cache::hash_block_body;
    use horizon_conversation::{AssetRef, CodeToken, Embed, EmbedKind, ListItem, TokenClass, ToolCall};

    let para_a = hash_block_body(&BlockBody::Agent(vec![Node::Paragraph(vec![plain("hello world!")])]));
    let para_b = hash_block_body(&BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
        text: "hello world!".to_owned(),
        style: InlineStyle::BOLD,
        link: None,
    }])]));
    let para_c = hash_block_body(&BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
        text: "hello world!".to_owned(),
        style: InlineStyle::NONE,
        link: Some("https://example.com".to_owned()),
    }])]));
    assert_ne!(para_a, para_b);
    assert_ne!(para_a, para_c);

    let h1 = hash_block_body(&BlockBody::Agent(vec![Node::Heading {
        level: 1,
        text: vec![plain("Title")],
    }]));
    let h2 = hash_block_body(&BlockBody::Agent(vec![Node::Heading {
        level: 2,
        text: vec![plain("Title")],
    }]));
    assert_ne!(h1, h2);

    let list_a = hash_block_body(&BlockBody::Agent(vec![Node::List {
        ordered: true,
        start: 1,
        items: vec![ListItem {
            task: None,
            nodes: vec![Node::Paragraph(vec![plain("item")])],
        }],
    }]));
    let list_b = hash_block_body(&BlockBody::Agent(vec![Node::List {
        ordered: true,
        start: 2,
        items: vec![ListItem {
            task: None,
            nodes: vec![Node::Paragraph(vec![plain("item")])],
        }],
    }]));
    assert_ne!(list_a, list_b);

    let code_a = hash_block_body(&BlockBody::Agent(vec![Node::Code {
        language: Some("rust".to_owned()),
        text: "fn f() {}".to_owned(),
        tokens: vec![CodeToken {
            range: 0..2,
            class: TokenClass::Keyword,
        }],
    }]));
    let code_b = hash_block_body(&BlockBody::Agent(vec![Node::Code {
        language: Some("rust".to_owned()),
        text: "fn f() {}".to_owned(),
        tokens: vec![CodeToken {
            range: 0..2,
            class: TokenClass::Function,
        }],
    }]));
    assert_ne!(code_a, code_b);

    let embed_a = hash_block_body(&BlockBody::Agent(vec![Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("demo.png"),
        width: 100,
        height: 80,
        fallback: "img".to_owned(),
    })]));
    let embed_b = hash_block_body(&BlockBody::Agent(vec![Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("demo.png"),
        width: 200,
        height: 80,
        fallback: "img".to_owned(),
    })]));
    assert_ne!(embed_a, embed_b);

    let tool_a = hash_block_body(&BlockBody::ToolRun(vec![ToolCall {
        name: "Bash".to_owned(),
        argument: "ls".to_owned(),
        preview: vec!["a".to_owned()],
    }]));
    let tool_b = hash_block_body(&BlockBody::ToolRun(vec![ToolCall {
        name: "Bash".to_owned(),
        argument: "ls".to_owned(),
        preview: vec!["b".to_owned()],
    }]));
    assert_ne!(tool_a, tool_b);

    assert_ne!(
        hash_block_body(&BlockBody::Divider("Cleared".to_owned())),
        hash_block_body(&BlockBody::Divider("Compacted".to_owned()))
    );
}

#[test]
fn streaming_long_single_paragraph_reuses_unchanged_line_chunks() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(86);
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let mut text = String::new();
    for line in 0..64 {
        if line > 0 {
            text.push('\n');
        }
        let _ = write!(text, "Streaming line {line:02} in a single growing paragraph.");
    }
    let doc1 = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
        }],
        None,
        1,
        Vec::new(),
    );
    let _ = run_frame(&ctx, size, &mut view, &doc1, options);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        4,
        "64-line paragraph should shape into 4 chunks of 16 lines"
    );

    // Append 1 more line into the same single Node::Paragraph.
    text.push_str("\nStreaming line 64 appended at tail.");
    let doc2 = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
        }],
        None,
        2,
        Vec::new(),
    );
    let _ = run_frame(&ctx, size, &mut view, &doc2, options);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        1,
        "appending a line to a 64-line paragraph must reuse the 4 completed chunks and shape only 1 new chunk"
    );
}
