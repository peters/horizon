//! Guard tests for zero content hashing on idle cache-hit frames and
//! question-card cache invalidation on `active_tab` and review cursor changes.

use std::fmt::Write as _;

use egui::Vec2;
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, Node, Question, QuestionFocus, QuestionOption,
    QuestionReviewAnswer, QuestionTab,
};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::tests::{run_frame, test_ctx};
use super::{ConversationView, ConversationViewOptions};

#[test]
fn question_card_cache_misses_on_active_tab_and_review_cursor_change() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut view = ConversationView::new(88);
    let size = Vec2::new(720.0, 520.0);
    let options = ConversationViewOptions::default();

    let make_question_doc = |active_tab: Option<usize>, selected_idx: Option<usize>, rev: u64| {
        let q = Question {
            title: "Review your answers".to_owned(),
            prompt: Some("Confirm before submitting.".to_owned()),
            options: vec![
                QuestionOption {
                    label: "1. Submit answers".to_owned(),
                    description: None,
                    selected: selected_idx == Some(0),
                },
                QuestionOption {
                    label: "2. Cancel".to_owned(),
                    description: None,
                    selected: selected_idx == Some(1),
                },
            ],
            multi_select: false,
            tabs: vec![
                QuestionTab {
                    title: "Target".to_owned(),
                    answered: true,
                },
                QuestionTab {
                    title: "Region".to_owned(),
                    answered: true,
                },
            ],
            active_tab,
            review: vec![
                QuestionReviewAnswer {
                    question: "Target".to_owned(),
                    answer: "staging".to_owned(),
                },
                QuestionReviewAnswer {
                    question: "Region".to_owned(),
                    answer: "eu-north".to_owned(),
                },
            ],
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        };
        ConversationDocument::from_parts(
            true,
            vec![Block {
                id: BlockId(1),
                body: BlockBody::Question(q),
            }],
            None,
            rev,
            Vec::new(),
        )
    };

    // Initial render caches the question card.
    let doc_tab0_sel0 = make_question_doc(Some(0), Some(0), 1);
    let _ = run_frame(&ctx, size, &mut view, &doc_tab0_sel0, options);
    assert_eq!(view.layout_stats().misses, 1);

    // Idle frame with identical active_tab and cursor hits the cache.
    let _ = run_frame(&ctx, size, &mut view, &doc_tab0_sel0, options);
    assert_eq!(view.layout_stats().hits, 1);
    assert_eq!(view.layout_stats().misses, 1);

    // Changing active_tab from Some(0) -> Some(1) -> Some(2) (Submit) -> None must miss each time.
    let mut expected_misses = 1;
    for (rev, next_tab) in [(2, Some(1)), (3, Some(2)), (4, None)] {
        let doc = make_question_doc(next_tab, Some(0), rev);
        let _ = run_frame(&ctx, size, &mut view, &doc, options);
        expected_misses += 1;
        assert_eq!(
            view.layout_stats().misses,
            expected_misses,
            "question card must miss layout cache when active_tab changes to {next_tab:?}"
        );
    }

    // Changing the review cursor (selected option 0 -> 1 -> None uncertain) must miss each time.
    for (rev, next_cursor) in [(5, Some(1)), (6, None), (7, Some(0))] {
        let doc = make_question_doc(Some(2), next_cursor, rev);
        let _ = run_frame(&ctx, size, &mut view, &doc, options);
        expected_misses += 1;
        assert_eq!(
            view.layout_stats().misses,
            expected_misses,
            "question card must miss layout cache when review cursor changes to {next_cursor:?}"
        );
    }
}

fn make_code_doc(target_bytes: usize) -> ConversationDocument {
    let mut code = String::with_capacity(target_bytes + 128);
    let mut line_no = 0usize;
    while code.len() < target_bytes {
        let _ = writeln!(
            code,
            "fn tide_pool_sample_{line_no:05}(depth: u64) -> u64 {{ depth.wrapping_mul(31).wrapping_add({line_no}) }}"
        );
        line_no += 1;
    }
    ConversationDocument::from_parts(
        true,
        vec![Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Code {
                language: Some("rust".to_owned()),
                text: code,
                tokens: Vec::new(),
            }]),
        }],
        Some(horizon_conversation::StatusLine {
            text: "Idle · 1 MB code block".to_owned(),
        }),
        1,
        Vec::new(),
    )
}

#[test]
fn text_size_reuses_slot_content_only_for_the_same_document() {
    use super::virtual_list::VirtualListState;
    use super::{HistoryExtentInput, block_layout_cache_key, metrics_for_test};

    let mut list = VirtualListState::default();
    let sync = |list: &mut VirtualListState, doc: &ConversationDocument, zoom| {
        let metrics = metrics_for_test(zoom, ResolvedTheme::Dark);
        let inputs = block_layout_cache_key(BlockId(0), 0, 720.0, 1.0, false, true, &metrics).inputs;
        super::cache::reset_content_hash_count();
        list.sync_document(doc, inputs, false, &metrics);
        list.slots()[0].content_hash
    };
    let mut doc = make_code_doc(64 * 1024);
    let original = sync(&mut list, &doc, 1.0);
    list.set_scroll_offset_y(200.0);
    assert_eq!(sync(&mut list, &doc, 1.5), original);
    assert_eq!(super::cache::content_hash_bytes(), 0, "only text size changed");

    doc = make_code_doc(4096);
    doc.revision += 1;
    let revised = sync(&mut list, &doc, 0.8);
    assert_ne!(revised, original, "a revision can change text under the same id");
    list.stage_history_inputs(HistoryExtentInput {
        history_generation: 1,
        ..Default::default()
    });
    doc.blocks = make_code_doc(2048).blocks;
    let replaced = sync(&mut list, &doc, 1.0);
    assert_ne!(replaced, revised, "a new history can reuse both the id and revision");
}

#[test]
fn idle_frame_large_code_block_does_zero_hashing_and_equal_counts() {
    let _theme = with_theme(ResolvedTheme::Dark);

    let ctx = test_ctx();
    let size = Vec2::new(760.0, 480.0);
    let options = ConversationViewOptions::default();

    // 1. Render a 1 MB code block twice; frame 2 must do zero content hashing and zero layout.
    let doc_1mb = make_code_doc(1_024 * 1_024);
    let mut view_1mb = ConversationView::new(89);

    super::cache::reset_content_hash_count();
    let _ = run_frame(&ctx, size, &mut view_1mb, &doc_1mb, options);
    assert!(
        super::cache::content_hash_count() > 0,
        "cold frame must hash block content"
    );
    assert!(
        super::cache::content_hash_bytes() >= 1_024 * 1_024,
        "cold frame must hash the full 1 MB code block"
    );
    assert!(
        view_1mb.last_frame_shaped_galleys() > 0,
        "cold frame must shape code block galleys"
    );
    let misses_after_first = view_1mb.layout_stats().misses;

    super::cache::reset_content_hash_count();
    let _ = run_frame(&ctx, size, &mut view_1mb, &doc_1mb, options);
    assert_eq!(
        super::cache::content_hash_count(),
        0,
        "idle cache-hit frame must perform zero content hashing"
    );
    assert_eq!(
        super::cache::content_hash_bytes(),
        0,
        "idle cache-hit frame must hash zero bytes"
    );
    assert_eq!(
        view_1mb.last_frame_shaped_galleys(),
        0,
        "idle cache-hit frame must shape zero galleys"
    );
    assert_eq!(
        view_1mb.layout_stats().misses,
        misses_after_first,
        "idle cache-hit frame must record zero cache misses"
    );
    assert!(
        view_1mb.layout_stats().hits >= 1,
        "idle cache-hit frame must record a cache hit"
    );

    // 2. Compare idle frame counts for 10 KB vs 1 MB (100x larger): hash calls, bytes hashed,
    // shaped galleys, cache misses, and cache hits must be identical for both sizes.
    let doc_10kb = make_code_doc(10 * 1_024);
    let mut view_10kb = ConversationView::new(90);
    let _ = run_frame(&ctx, size, &mut view_10kb, &doc_10kb, options);

    let measure_idle_counts = |view: &mut ConversationView, doc: &ConversationDocument| {
        let stats_before = view.layout_stats();
        super::cache::reset_content_hash_count();
        let _ = run_frame(&ctx, size, view, doc, options);
        let stats_after = view.layout_stats();
        (
            super::cache::content_hash_count(),
            super::cache::content_hash_bytes(),
            view.last_frame_shaped_galleys(),
            stats_after.misses.saturating_sub(stats_before.misses),
            stats_after.hits.saturating_sub(stats_before.hits),
        )
    };

    let counts_10kb = measure_idle_counts(&mut view_10kb, &doc_10kb);
    let counts_1mb = measure_idle_counts(&mut view_1mb, &doc_1mb);
    assert_eq!(
        counts_1mb, counts_10kb,
        "1 MB idle frame counts must match 10 KB idle frame counts"
    );
    assert_eq!(
        counts_1mb,
        (0, 0, 0, 0, 1),
        "idle cache-hit frame must perform zero hash calls, zero hashed bytes, zero layouts, zero misses, and one hit"
    );
}
