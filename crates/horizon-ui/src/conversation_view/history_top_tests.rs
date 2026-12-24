//! The jump to the first message of the whole history: the wait at the top, the input
//! that ends it, and the arrival.

use std::time::Duration;

use egui::{Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase, Vec2, pos2};
use horizon_conversation::ConversationDocument;

use super::nav_keys::PageScrollDirection;
use super::scroll_anim_tests::{make_long_doc, step_frame};
use super::scrollbar_estimate::HistoryExtentInput;
use super::tests::test_ctx;
use super::{ConversationView, ConversationViewOptions, ScrollToBlock};
use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

const SIZE: Vec2 = Vec2::new(760.0, 420.0);

struct Fixture {
    ctx: Context,
    clock: f64,
    doc: ConversationDocument,
    options: ConversationViewOptions,
    view: ConversationView,
}

impl Fixture {
    fn new(history_paging_supported: bool) -> Self {
        let history = HistoryExtentInput {
            history_generation: 1,
            loaded_rows: 800,
            unloaded_older_rows: 4_000,
            has_more_above: true,
            loading_older: false,
        };
        let mut fixture = Self {
            ctx: test_ctx(),
            clock: 1.0,
            doc: make_long_doc(180, 1),
            options: ConversationViewOptions {
                history,
                history_paging_supported,
                ..ConversationViewOptions::default()
            },
            view: ConversationView::new(6_501),
        };
        fixture.frames(3);
        fixture
    }

    /// A view that waits above the loaded text.
    fn waiting() -> Self {
        let mut fixture = Self::new(true);
        assert_eq!(fixture.view.animate_to_history_top(), ScrollToBlock::Scheduled);
        fixture.frames(20);
        assert!(fixture.waits(), "the view must wait for older history");
        assert!(fixture.view.scroll_offset_y().abs() <= 0.5);
        fixture
    }

    fn waits(&self) -> bool {
        self.view.virtual_list.is_waiting_for_history()
    }

    fn frame(&mut self, events: Vec<Event>) -> Duration {
        step_frame(
            &self.ctx,
            &mut self.clock,
            SIZE,
            events,
            &mut self.view,
            &self.doc,
            self.options,
        )
        .repaint_delay
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            let _ = self.frame(Vec::new());
        }
    }

    fn press(&mut self, pos: Pos2) {
        let _ = self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn wheel(&mut self, delta_y: f32) {
        let pos = self.view.last_layout().scroll_rect.center();
        let _ = self.frame(vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                source: MouseWheelSource::Trackpad,
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, delta_y),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    /// Whether the first loaded message starts at the top of the view, with or without
    /// the padding above it.
    fn first_message_is_at_the_top(&self) -> bool {
        let metrics = self.view.place_hold.metrics().expect("a painted view");
        let hidden = self.view.scroll_offset_y() - self.view.top_reserve_height();
        (-1.0..=metrics.scroll_pad_top + 1.0).contains(&hidden)
    }
}

#[test]
fn the_wait_for_older_history_asks_for_pages_and_no_repaints() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    // Let the scroll bar fade out.
    for _ in 0..3 {
        fixture.clock += 0.5;
        fixture.frames(8);
    }
    for _ in 0..4 {
        assert_eq!(
            fixture.frame(Vec::new()),
            Duration::MAX,
            "an idle wait must not repaint"
        );
        assert!(fixture.waits());
    }
    let output = step_frame(
        &fixture.ctx,
        &mut fixture.clock,
        SIZE,
        Vec::new(),
        &mut fixture.view,
        &fixture.doc,
        fixture.options,
    )
    .output;
    assert!(
        output.request_older_history,
        "the wait must ask for the next older page"
    );
    assert!(!output.is_at_bottom);
    assert_eq!(fixture.view.animate_to_history_top(), ScrollToBlock::Scheduled);
    assert!(fixture.waits(), "a second Home press must keep the wait");
}

#[test]
fn the_last_page_ends_the_wait_at_the_first_message() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    fixture.options.history.unloaded_older_rows = 2_000;
    fixture.options.history.history_generation = 2;
    fixture.frames(3);
    assert!(fixture.waits(), "a page in the middle must not end the wait");
    assert!(fixture.view.scroll_offset_y().abs() <= 0.5);
    fixture.options.history.unloaded_older_rows = 0;
    fixture.options.history.has_more_above = false;
    fixture.options.history.history_generation = 3;
    fixture.frames(3);
    assert!(!fixture.view.is_scroll_animating());
    assert!(fixture.first_message_is_at_the_top());
    assert!(!fixture.view.is_following_tail());
}

#[test]
fn a_click_or_the_scroll_bar_ends_the_wait() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let rect = fixture.view.last_layout().scroll_rect;
    fixture.press(rect.center());
    assert!(!fixture.waits(), "a click must end the wait");
    fixture.frames(2);
    assert!(
        fixture.first_message_is_at_the_top(),
        "a click must show the oldest loaded message, not the empty space above it"
    );

    let mut fixture = Fixture::waiting();
    let rect = fixture.view.last_layout().scroll_rect;
    fixture.press(pos2(rect.max.x - 5.0, rect.center().y));
    assert!(!fixture.waits(), "the scroll bar must end the wait");
}

#[test]
fn scroll_input_and_jumps_end_the_wait() {
    let _theme = with_theme(ResolvedTheme::Dark);
    for delta_y in [-40.0, 40.0] {
        let mut fixture = Fixture::waiting();
        fixture.wheel(delta_y);
        assert!(!fixture.waits(), "wheel {delta_y} must end the wait");
    }

    let mut fixture = Fixture::waiting();
    let jump = fixture.view.last_layout().jump_to_live_rect.expect("Jump to live");
    fixture.press(jump.center());
    assert!(!fixture.waits(), "Jump to live must end the wait");
    fixture.frames(20);
    assert!(fixture.view.is_following_tail());

    let mut fixture = Fixture::waiting();
    let rect = fixture.view.last_layout().scroll_rect;
    fixture
        .view
        .scroll_page(PageScrollDirection::Down, rect, &fixture.doc, fixture.options);
    let _ = fixture.frame(Vec::new());
    assert!(!fixture.waits(), "Page down must end the wait");
}

#[test]
fn a_wheel_movement_in_the_frame_in_which_a_page_arrives_ends_the_wait() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    fixture.options.history.unloaded_older_rows = 2_000;
    fixture.options.history.history_generation = 2;
    fixture.wheel(-40.0);
    assert!(!fixture.waits(), "the wheel must end the wait");
    let after_wheel = fixture.view.scroll_offset_y();
    assert!(after_wheel > 0.5, "the wheel must scroll");
    fixture.options.history.unloaded_older_rows = 0;
    fixture.options.history.has_more_above = false;
    fixture.options.history.history_generation = 3;
    fixture.frames(3);
    assert!(!fixture.waits() && !fixture.view.is_following_tail());
}

#[test]
fn a_thumb_that_is_held_still_ends_the_wait_and_later_pages_do_not_start_it_again() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let id = fixture.view.last_scroll_area_id_for_test().expect("scroll area");
    let bar = fixture.ctx.read_response(id.with(1usize)).expect("scroll bar").rect;
    let pos = pos2(bar.center().x, bar.top() + 6.0);
    let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
    let _ = fixture.frame(vec![Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    assert!(!fixture.waits(), "the thumb must end the wait");
    for generation in 2..5 {
        fixture.options.history.unloaded_older_rows -= 512;
        fixture.options.history.history_generation = generation;
        fixture.frames(3);
        assert!(!fixture.waits(), "a page must not start the wait again");
    }
}

#[test]
fn a_source_without_older_pages_ends_at_the_first_loaded_message() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::new(false);
    let _ = fixture.view.animate_to_history_top();
    fixture.frames(20);
    assert!(!fixture.view.is_scroll_animating());
    assert!(fixture.first_message_is_at_the_top());
}

#[test]
fn history_that_cannot_arrive_ends_the_wait_at_the_first_loaded_message() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    fixture.options.history_stalled = true;
    fixture.frames(1);
    assert!(!fixture.waits());
    assert!(fixture.first_message_is_at_the_top());
    // A later page does not start the wait again.
    fixture.options.history_stalled = false;
    fixture.frames(5);
    assert!(!fixture.waits() && fixture.first_message_is_at_the_top());
}
