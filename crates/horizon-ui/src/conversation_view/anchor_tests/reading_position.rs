//! A restored reading position puts the message back at the top of the view,
//! at the saved part of its height, and leaves the view off the live tail.

use egui::Vec2;
use egui::epaint::{ClippedShape, Shape};
use horizon_conversation::{Block, BlockBody, BlockId};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::style::cleared_opacity;
use super::super::tests::test_ctx;
use super::super::{ConversationView, ConversationViewOptions};
use super::{
    SteppedClock, assert_exact_y, capture_default, find_text_y, make_doc, make_uniform_blocks, marker,
    pick_visible_marker,
};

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

#[test]
fn scrolling_up_keeps_the_measured_message_when_the_previous_one_grows() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(480.0, 260.0);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(4102);
    let doc = make_doc(make_uniform_blocks(1, 2, 60), 1);
    let tail = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let recent = BlockId::new(2);
    let start = view.virtual_list.slot_y_start(recent).expect("recent message");
    view.set_scroll_offset_y(start + tail.output.scroll_pad_top + 140.0);
    let before = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let slots = view.virtual_list.slots();
    assert!(!slots[0].measured && slots[1].measured);

    // One step crosses the estimate, but keeps part of the same text in view.
    let step = 190.0;
    assert!(step < before.output.scroll_viewport_height);
    view.set_scroll_offset_y(view.scroll_offset_y() - step);
    let crossed = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let measured = view.virtual_list.slot_y_start(recent).expect("recent message");
    assert!(measured - start > before.output.scroll_viewport_height);
    let top = view.last_layout().scroll_rect.top();
    let y = find_text_y(&crossed.shapes, &marker(2)).expect("the next message must still be visible");
    assert!((top..top + crossed.output.scroll_viewport_height).contains(&y));
    assert!(!crossed.output.is_at_bottom);

    view.set_scroll_offset_y(measured + tail.output.scroll_pad_top + 140.0 - step);
    let settled = capture_default(&ctx, &mut clock, size, &mut view, &doc, options);
    let expected = find_text_y(&settled.shapes, &marker(2)).expect("same step with known heights");
    assert_exact_y(y, expected, "first measurement while scrolling up");
}

fn text_opacity(shapes: &[ClippedShape], needle: &str) -> f32 {
    shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if text.galley.text().contains(needle) => Some(text.opacity_factor),
            _ => None,
        })
        .expect("text in view")
}

#[test]
fn a_new_clear_dims_the_message_in_view_and_does_not_move_it() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(4103);
    let mut blocks = make_uniform_blocks(1, 40, 3);
    let doc = make_doc(blocks.clone(), 1);
    let _ = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    view.set_scroll_offset_y(view.scroll_offset_y() - 900.0);
    let mut before = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    for _ in 0..3 {
        before = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
    }
    assert!(!view.is_following_tail());
    let (_, tag, y) = pick_visible_marker(&before.shapes, &doc, view.last_layout().scroll_rect);
    assert!((text_opacity(&before.shapes, &tag) - 1.0).abs() < f32::EPSILON);

    // First the line alone, then the turns of the new session below it.
    blocks.push(Block {
        id: BlockId::new(41),
        body: BlockBody::Divider("Conversation cleared".to_owned()),
    });
    for revision in 2..8 {
        let doc = make_doc(blocks.clone(), revision);
        for frame in 0..3 {
            let after = capture_default(&ctx, &mut clock, SIZE, &mut view, &doc, options);
            let context = format!("revision {revision} frame {frame}");
            assert_exact_y(find_text_y(&after.shapes, &tag).expect("same message"), y, &context);
            assert!(!after.output.is_at_bottom && !view.is_following_tail(), "{context}");
            let opacity = text_opacity(&after.shapes, &tag);
            assert!(
                (opacity - cleared_opacity(ResolvedTheme::Dark)).abs() < 0.001,
                "{context}: {opacity}"
            );
        }
        blocks.extend(make_uniform_blocks(40 + revision, 1, 3));
    }
}
