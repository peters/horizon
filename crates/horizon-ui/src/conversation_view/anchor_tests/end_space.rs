//! A conversation that gets shorter at its end does not pull the text down.

use egui::{Context, Vec2};
use horizon_conversation::ConversationDocument;

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::test_ctx;
use super::super::{ConversationView, ConversationViewOptions};
use super::{
    FrameCapture, SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_y, make_block,
    make_doc, make_uniform_blocks, marker, pick_visible_marker,
};

const SIZE: Vec2 = Vec2::new(760.0, 420.0);

struct Follower {
    ctx: Context,
    clock: SteppedClock,
    view: ConversationView,
    panel_height: f32,
}

impl Follower {
    fn new(id: u64) -> Self {
        Self {
            ctx: test_ctx(),
            clock: SteppedClock::new(),
            view: ConversationView::new(id),
            panel_height: 420.0,
        }
    }

    fn options(&self) -> ConversationViewOptions {
        ConversationViewOptions {
            panel_height: Some(self.panel_height),
            ..ConversationViewOptions::default()
        }
    }

    fn show(&mut self, doc: &ConversationDocument) -> FrameCapture {
        let options = self.options();
        capture_default(&self.ctx, &mut self.clock, SIZE, &mut self.view, doc, options)
    }

    fn slack(&self) -> f32 {
        self.view.virtual_list.tail_slack()
    }
}

/// `count` messages and a last one with `extra` more rows.
fn doc_with_end(count: u64, extra: usize, revision: u64) -> ConversationDocument {
    let mut blocks = make_uniform_blocks(100, count, 1);
    blocks.push(make_block(100 + count, extra));
    make_doc(blocks, revision)
}

#[test]
fn a_shorter_end_leaves_space_and_new_text_fills_it() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1301);
    let long = doc_with_end(30, 4, 1);
    follower.show(&long);
    let base = follower.show(&long);
    let (_, tag, y) = pick_visible_marker(&base.shapes, &long, follower.view.last_layout().scroll_rect);
    assert!(follower.slack().abs() < f32::EPSILON);

    let short = doc_with_end(30, 1, 2);
    for frame in 0..30 {
        let shown = follower.show(&short);
        let now = find_text_y(&shown.shapes, &tag).expect("the text is on the screen");
        assert_exact_y(now, y, &format!("shorter end, frame {frame}"));
        assert!(shown.output.is_at_bottom, "the view still follows the end");
    }
    let space = follower.slack();
    assert!(space > 0.0);

    let shown = follower.show(&doc_with_end(30, 2, 3));
    let now = find_text_y(&shown.shapes, &tag).expect("the text is on the screen");
    assert_exact_y(now, y, "new text in the free space");
    assert!(follower.slack() < space);

    let last = doc_with_end(30, 9, 4);
    let shown = follower.show(&last);
    let now = find_text_y(&shown.shapes, &marker(130)).expect("the last message is on the screen");
    assert!(now < y + SIZE.y && follower.slack().abs() < f32::EPSILON);
    let options = follower.options();
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, SIZE, view, &last, options, "after the space is full");
}

#[test]
fn a_view_at_rest_keeps_text_in_half_of_the_viewport() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1302);
    follower.show(&doc_with_end(30, 10, 1));
    let shown = follower.show(&doc_with_end(30, 10, 1));
    let half = shown.output.scroll_viewport_height * 0.5;

    let short = make_doc(make_uniform_blocks(100, 30, 1), 2);
    follower.show(&short);
    assert!(follower.slack() > half, "a redraw has time to print the text again");
    for _ in 0..14 {
        follower.show(&short);
    }
    assert!(
        (follower.slack() - half).abs() < 1.0,
        "the space is {}",
        follower.slack()
    );
    let options = follower.options();
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, SIZE, view, &short, options, "with free space");
}

#[test]
fn a_new_panel_height_removes_the_space() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1303);
    follower.show(&doc_with_end(30, 4, 1));
    follower.show(&doc_with_end(30, 4, 1));
    let short = doc_with_end(30, 1, 2);
    follower.show(&short);
    assert!(follower.slack() > 0.0);

    follower.panel_height = 460.0;
    follower.show(&short);
    assert!(follower.slack().abs() < f32::EPSILON);
}

#[test]
fn a_person_who_scrolls_up_does_not_scroll_through_the_space_again() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1304);
    follower.show(&doc_with_end(30, 4, 1));
    follower.show(&doc_with_end(30, 4, 1));
    let short = doc_with_end(30, 1, 2);
    follower.show(&short);
    assert!(follower.slack() > 0.0);

    let offset = follower.view.scroll_offset_y();
    follower.view.set_scroll_offset_y(offset - 300.0);
    follower.show(&short);
    follower.show(&short);
    assert!(!follower.view.is_following_tail());
    assert!(
        follower.slack().abs() < f32::EPSILON,
        "the space is {}",
        follower.slack()
    );
}

#[test]
fn a_conversation_that_fits_in_the_view_has_no_space() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1305);
    follower.show(&doc_with_end(2, 4, 1));
    follower.show(&doc_with_end(2, 4, 1));
    follower.show(&doc_with_end(2, 1, 2));
    assert!(follower.slack().abs() < f32::EPSILON);
}
