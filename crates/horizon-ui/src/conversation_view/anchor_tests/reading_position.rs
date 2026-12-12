//! A restored reading position puts the message back at the top of the view,
//! at the saved part of its height, and leaves the view off the live tail.

use egui::Vec2;
use horizon_conversation::BlockId;

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::test_ctx;
use super::super::{ConversationView, ConversationViewOptions};
use super::{SteppedClock, capture_default, make_doc, make_uniform_blocks};

const SIZE: Vec2 = Vec2::new(760.0, 420.0);

#[test]
fn restored_reading_position_opens_at_the_message_and_offset_not_at_the_tail() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(4101);
    let options = ConversationViewOptions::default();
    let doc = make_doc(make_uniform_blocks(1, 60, 6), 1);
    let target = BlockId::new(20);

    // The position is given before the first frame, as after a restart.
    view.restore_reading_position(target, 0.5);
    let mut last = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    for _ in 0..6 {
        last = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    }

    assert!(
        !last.output.is_at_bottom,
        "a restored position must not follow the tail"
    );
    assert_eq!(last.output.first_visible_block, Some(target));
    assert!(
        (last.output.first_visible_fraction - 0.5).abs() < 0.02,
        "half of the message is above the top of the view, got {}",
        last.output.first_visible_fraction
    );

    // The position holds when the agent adds messages at the tail.
    let mut blocks = make_uniform_blocks(1, 60, 6);
    blocks.extend(make_uniform_blocks(61, 5, 6));
    let grown = make_doc(blocks, 2);
    for _ in 0..4 {
        last = capture_default(&ctx, &mut clock, SIZE, &mut view, &grown, options);
    }
    assert!(!last.output.is_at_bottom);
    assert_eq!(last.output.first_visible_block, Some(target));
}

#[test]
fn view_without_a_restored_position_opens_at_the_live_tail() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let mut view = ConversationView::new(4102);
    let options = ConversationViewOptions::default();
    let doc = make_doc(make_uniform_blocks(1, 60, 6), 1);

    let mut last = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    for _ in 0..6 {
        last = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    }
    assert!(last.output.is_at_bottom);
}
