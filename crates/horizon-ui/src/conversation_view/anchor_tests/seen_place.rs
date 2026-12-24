//! A message comes back at the height where the person saw it, also in another layout.

use egui::Vec2;
use horizon_conversation::{BlockId, ConversationDocument};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::test_ctx;
use super::super::{ConversationView, ConversationViewOptions, SeenPlace};
use super::{SteppedClock, assert_exact_y, capture_default, find_text_y, make_doc, make_uniform_blocks, marker};

const SIZE: Vec2 = Vec2::new(760.0, 420.0);
const TARGET: BlockId = BlockId::new(20);

/// Restore `TARGET` at `place` in a new view, and return the view and the height of its text.
fn restored(size: Vec2, doc: &ConversationDocument, place: SeenPlace) -> (ConversationView, Option<f32>) {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(4301);
    let options = ConversationViewOptions::default();
    let _ = capture_default(&ctx, &mut clock, size, &mut view, doc, options);
    view.restore_seen_place(TARGET, place);
    let mut last = capture_default(&ctx, &mut clock, size, &mut view, doc, options);
    for _ in 0..4 {
        last = capture_default(&ctx, &mut clock, size, &mut view, doc, options);
    }
    assert!(
        view.is_at_seen_place(TARGET, place),
        "{place:?} must not need another pin"
    );
    (view, find_text_y(&last.shapes, &marker(20)))
}

#[test]
fn message_returns_at_the_same_distance_below_the_top_edge() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let doc = make_doc(make_uniform_blocks(1, 60, 6), 1);
    let text_y = |inset| {
        let (_, y) = restored(SIZE, &doc, SeenPlace { part: 0.0, inset });
        y.expect("the message is in view")
    };
    let at_edge = text_y(0.0);
    // The largest distance also shows the end of the message before.
    for inset in [1.0, 7.5, 20.0, 40.0] {
        assert_exact_y(text_y(inset), at_edge + inset, "the message starts below the edge");
    }
    let limit = text_y(500.0) - at_edge;
    assert!(
        (40.0..100.0).contains(&limit),
        "the free space at the top limits the distance, not {limit}"
    );
}

#[test]
fn long_message_returns_at_the_exact_part_in_each_width() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let doc = make_doc(make_uniform_blocks(1, 40, 300), 1);
    for part in [0.123_456, 0.5, 0.999_99] {
        let place = SeenPlace { part, inset: 0.0 };
        for size in [SIZE, Vec2::new(360.0, 420.0)] {
            let (view, _) = restored(size, &doc, place);
            assert!((view.seen_place().part - part).abs() < 0.000_11, "{part} at {size:?}");
        }
    }
}
