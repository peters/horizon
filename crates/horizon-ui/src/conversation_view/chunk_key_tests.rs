//! Paragraph-chunk layout reuse and invalidation tests for [`super::ConversationView`].

use std::fmt::Write as _;

use egui::Vec2;
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use crate::test_egui::DiscardTextures as _;

use super::perf_tests::{assert_list_paragraphs_no_overflow, single_input_mutations};
use super::tests::{run_frame, test_ctx};
use super::{ConversationView, ConversationViewOptions};

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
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

#[test]
fn paragraph_chunk_reuse_misses_when_any_layout_input_changes() {
    let ctx = test_ctx();
    let mut text = String::new();
    for line in 0..32 {
        if line > 0 {
            text.push('\n');
        }
        let _ = write!(text, "Chunked line {line:02} in a multi-line streaming paragraph.");
    }
    let chunks = super::inline::split_inlines_into_line_chunks(&[plain(&text)], super::inline::PARAGRAPH_CHUNK_LINES);
    assert_eq!(chunks.len(), 2);

    let base_font = egui::FontId::proportional(14.0);
    let base_inputs = super::cache::LayoutInputs::from_params(super::cache::LayoutKeyParams {
        tag: super::cache::TAG_PARAGRAPH,
        content_hash: super::cache::hash_inline_slice(super::cache::TAG_PARAGRAPH, &chunks[0]),
        wrap_width: 420.0,
        font: &base_font,
        line_height: 22.4,
        text_color: egui::Color32::from_rgb(230, 232, 236),
        bg_color: egui::Color32::from_rgb(28, 30, 36),
        theme: crate::theme::ResolvedTheme::Dark,
        zoom: 1.0,
        pixels_per_point: 1.0,
        indent: 22.0,
        marker_width: 22.0,
        style_flags: super::cache::weight_style_bits(crate::typeface::Weight::Regular),
    });
    let build_chunk = || {
        (
            egui::text::LayoutJob::simple(
                "Chunked line 00".to_owned(),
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
            let _ = pool.next_or_layout_keyed(ui, || base_inputs, build_chunk);
            if let Some(galleys) = pool.into_galleys() {
                prev_galleys = galleys;
            }
        })
        .discard_textures();

    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            let mut hit_pool = super::inline::GalleyPool::miss_with_reuse(&prev_galleys);
            let _ = hit_pool.next_or_layout_keyed(ui, || base_inputs, build_chunk);
            assert_eq!(hit_pool.shaped_count(), 0, "identical chunk inputs must reuse galley");

            for (field, mut mutated) in single_input_mutations() {
                if field == "content_hash" {
                    mutated.content_hash = super::cache::hash_inline_slice(super::cache::TAG_PARAGRAPH, &chunks[1]);
                } else {
                    mutated.content_hash = base_inputs.content_hash;
                }
                let mut miss_pool = super::inline::GalleyPool::miss_with_reuse(&prev_galleys);
                let _ = miss_pool.next_or_layout_keyed(ui, || mutated, build_chunk);
                assert_eq!(
                    miss_pool.shaped_count(),
                    1,
                    "paragraph chunk reuse must miss when `{field}` changes alone"
                );
            }
        })
        .discard_textures();
}

#[test]
fn streaming_ordered_list_with_chunked_paragraph_9_to_10_rewraps_without_overflow() {
    let ctx = test_ctx();
    let probe_ctx = test_ctx();
    let mut view = ConversationView::new(88);
    let size = Vec2::new(360.0, 2400.0);
    let options = ConversationViewOptions::default();

    let mut long_item = String::new();
    for line in 0..20 {
        if line > 0 {
            long_item.push('\n');
        }
        let _ = write!(
            long_item,
            "Chunked item line {line:02} with plenty of words so it wraps inside the list column."
        );
    }
    let make_doc = |count: usize, rev: u64| {
        let items: Vec<horizon_conversation::ListItem> = (1..=count)
            .map(|i| {
                let text = if i == 1 {
                    long_item.clone()
                } else {
                    format!("Item {i:02}: short list item.")
                };
                horizon_conversation::ListItem {
                    task: None,
                    nodes: vec![Node::Paragraph(vec![plain(&text)])],
                }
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

    let doc9 = make_doc(9, 1);
    let _ = run_frame(&ctx, size, &mut view, &doc9, options);
    let col_w = view.last_layout().column_rect.map_or(304.0, |rect| rect.width());

    let doc10 = make_doc(10, 2);
    let _ = run_frame(&ctx, size, &mut view, &doc10, options);
    let col_w_10 = view.last_layout().column_rect.map_or(col_w, |rect| rect.width());
    let mut marker_col_10 = 0.0_f32;
    let metrics = super::style::ConversationMetrics::for_view(size.x, options.zoom, crate::theme::current_theme());
    let _ = probe_ctx
        .run_ui(egui::RawInput::default(), |ui| {
            marker_col_10 = super::blocks::ordered_marker_col_width(ui, 1, 10, col_w_10, &metrics);
        })
        .discard_textures();
    // 10 items where item 1 has 20 lines (2 chunks) + 9 single-chunk items = 11 paragraph galleys.
    assert_list_paragraphs_no_overflow(&view, col_w_10, marker_col_10, 11, "chunked 9 -> 10");
}

#[test]
fn idle_frame_chunked_paragraph_does_zero_hashing_and_zero_layout() {
    let _theme = crate::test_egui::with_theme(crate::theme::ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(91);
    let size = Vec2::new(800.0, 900.0);
    let options = ConversationViewOptions::default();

    let mut text = String::new();
    for line in 0..200 {
        if line > 0 {
            text.push('\n');
        }
        let _ = write!(text, "Chunked paragraph line {line:03}: tide-pool idle hit check.");
    }
    let doc = ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
        }],
        None,
        1,
        Vec::new(),
    );

    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    assert!(view.last_frame_shaped_galleys() > 1);

    super::cache::reset_content_hash_count();
    let _ = run_frame(&ctx, size, &mut view, &doc, options);
    assert_eq!(
        super::cache::content_hash_count(),
        0,
        "idle frame on a chunked paragraph must perform zero content hashing"
    );
    assert_eq!(
        super::cache::content_hash_bytes(),
        0,
        "idle frame on a chunked paragraph must hash zero bytes"
    );
    assert_eq!(
        view.last_frame_shaped_galleys(),
        0,
        "idle frame on a chunked paragraph must perform zero layout"
    );
    assert_eq!(view.layout_stats().hits, 1);
    assert_eq!(view.layout_stats().misses, 1);
}

fn stream_reply(id: u64, text: &str) -> ConversationDocument {
    ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(text)])]),
        }],
        None,
        id,
        Vec::new(),
    )
}

#[test]
fn redrawn_reply_shares_only_unchanged_chunks_and_keeps_the_new_id() {
    let ctx = test_ctx();
    let mut view = ConversationView::with_cache_capacity(143, 1);
    let options = ConversationViewOptions::default();
    let size = Vec2::new(800.0, 600.0);
    let text = (1..=64)
        .map(|line| format!("Route {line:04} crosses the north harbor."))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = run_frame(&ctx, size, &mut view, &stream_reply(32, &text), options);
    assert_eq!(view.last_frame_shaped_galleys(), 4);
    let first = view.cache.peek(BlockId(32)).expect("first reply");

    // A terminal repaint shifts the answer to a later absolute line.
    let longer = format!("{text}\nRoute 0065 crosses the north harbor.");
    let output = run_frame(&ctx, size, &mut view, &stream_reply(167, &longer), options);
    assert_eq!(output.first_visible_block, Some(BlockId(167)));
    assert_eq!(view.last_frame_shaped_galleys(), 1);
    assert_eq!(view.cached_block_count(), 1);
    assert!(view.cache.peek(BlockId(32)).is_none());
    let second = view.cache.peek(BlockId(167)).expect("new reply");
    assert_eq!(second.galleys.len(), 5);
    assert_eq!(second.galleys[0].chunk_count, 5);
    for (before, after) in first.galleys.iter().zip(&second.galleys) {
        assert!(std::sync::Arc::ptr_eq(&before.galley, &after.galley));
    }

    let edited = longer.replace("0031", "9031");
    let _ = run_frame(&ctx, size, &mut view, &stream_reply(303, &edited), options);
    let third = view.cache.peek(BlockId(303)).expect("edited reply");
    assert_eq!(view.last_frame_shaped_galleys(), 1);
    assert!(third.galleys[1].galley.job.text.contains("9031"));
    assert!(!third.galleys[1].galley.job.text.contains("0031"));

    let narrower = Vec2::new(385.0, size.y);
    let _ = run_frame(&ctx, narrower, &mut view, &stream_reply(439, &edited), options);
    assert_eq!(
        view.last_frame_shaped_galleys(),
        5,
        "a new width must reflow every chunk"
    );
}

#[test]
fn redrawn_reply_checks_the_job_and_takes_links_from_the_current_block() {
    use super::cache::LinkSpan;
    use super::inline::GalleyPool;
    use super::perf_tests::baseline_layout_inputs;

    let ctx = test_ctx();
    let build = |text: &str, target: &str| {
        let job = egui::text::LayoutJob::simple(
            text.to_owned(),
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
            420.0,
        );
        let link = LinkSpan {
            char_start: 0,
            char_end: text.chars().count(),
            url: target.to_owned(),
            visible_address: false,
        };
        (job, vec![link])
    };

    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            let mut first = GalleyPool::miss();
            let mut previous = first.next_or_layout_keyed(ui, baseline_layout_inputs, || {
                build("Pier 7", "https://example.org/old")
            });
            previous.chunk_count = 3;
            let source = [previous];

            // Deliberately use the same key even when the target or job changes.
            let mut moved = GalleyPool::miss_with_redraw(&source);
            let current = moved.next_or_layout_keyed(ui, baseline_layout_inputs, || {
                build("Pier 7", "https://example.org/new")
            });
            assert_eq!(moved.shaped_count(), 0);
            assert_eq!(current.chunk_count, 1);
            assert_eq!(current.links_slice()[0].url, "https://example.org/new");

            let mut changed = GalleyPool::miss_with_redraw(&source);
            let current = changed.next_or_layout_keyed(ui, baseline_layout_inputs, || {
                build("Pier 9", "https://example.org/new")
            });
            assert_eq!(changed.shaped_count(), 1);
            assert_eq!(current.galley.job.text, "Pier 9");

            let mut unkeyed = GalleyPool::miss_with_redraw(&source);
            let _ = unkeyed.next_or_layout(ui, || build("Pier 7", "https://example.org/old"));
            assert_eq!(unkeyed.shaped_count(), 1);
        })
        .discard_textures();
}
