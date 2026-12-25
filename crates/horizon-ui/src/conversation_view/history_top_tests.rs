//! The jump to the first message of the whole history: the wait at the top, the input
//! that ends it, and the arrival.

use std::time::Duration;

use egui::{
    Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, Vec2, pos2,
};
use horizon_conversation::ConversationDocument;

use super::nav_keys::PageScrollDirection;
use super::scroll_anim_tests::{make_doc_of, make_long_doc, step_frame};
use super::scrollbar_estimate::HistoryExtentInput;
use super::tests::test_ctx;
use super::{ConversationView, ConversationViewOptions, ScrollToBlock};
use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

mod held_bar;

const SIZE: Vec2 = Vec2::new(760.0, 420.0);
const FIRST_LOADED_BLOCK: u64 = 91;
const LAST_BLOCK: u64 = 270;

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
            doc: make_doc_of(FIRST_LOADED_BLOCK..=LAST_BLOCK, 1),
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

    fn button(&mut self, pos: Pos2, pressed: bool) {
        let _ = self.frame(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn press(&mut self, pos: Pos2) {
        let _ = self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.button(pos, pressed);
        }
    }

    /// Move the pointer to the thumb of the scroll bar, which is at the top of the bar in the wait.
    fn point_at_thumb(&mut self) -> (Rect, Pos2) {
        let id = self.view.last_scroll_area_id_for_test().expect("scroll area");
        let bar = self.ctx.read_response(id.with(1usize)).expect("scroll bar").rect;
        let pos = pos2(bar.center().x, bar.top() + 6.0);
        let _ = self.frame(vec![Event::PointerMoved(pos)]);
        (bar, pos)
    }

    fn take_thumb(&mut self) -> (Rect, Pos2) {
        let (bar, pos) = self.point_at_thumb();
        self.button(pos, true);
        (bar, pos)
    }

    fn older_page(&mut self) {
        self.options.history.unloaded_older_rows -= 400;
        self.options.history.history_generation += 1;
    }

    /// A page with text above the loaded text. The next frame shows it.
    fn older_page_with_text(&mut self) {
        self.doc = make_long_doc(LAST_BLOCK, 2);
        self.options.history.loaded_rows += 400;
        self.older_page();
    }

    /// The height of the content from the top of the view to the end. A page above the
    /// view does not change it when the text on the screen stays in its place.
    fn above_the_end(&self) -> f32 {
        self.view.last_layout().actual_content_height - self.view.scroll_offset_y()
    }

    /// The distance that the view is below the top of the loaded text. A negative
    /// distance shows a part of the empty space.
    fn below_the_loaded_top(&self) -> f32 {
        self.view.scroll_offset_y() - self.view.top_reserve_height()
    }

    /// The view is at `expected` points below the loaded top, and later pages keep it there.
    fn assert_rests_below_the_loaded_top(&mut self, expected: f32, input: &str) {
        for page in 0..3 {
            for _ in 0..4 {
                let _ = self.frame(Vec::new());
                let distance = self.below_the_loaded_top();
                assert!(
                    (distance - expected).abs() <= 1.0,
                    "{input}, page {page}: {distance} points below the loaded top, not {expected}"
                );
                assert!(!self.waits());
            }
            self.older_page();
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
    assert!(
        fixture.first_message_is_at_the_top(),
        "a click on the bar beside the empty space must show the oldest loaded message"
    );
}

#[test]
fn the_wheel_ends_the_wait_and_moves_from_the_loaded_top() {
    let _theme = with_theme(ResolvedTheme::Dark);
    for (delta_y, expected) in [(-40.0, 40.0), (40.0, -40.0)] {
        let mut fixture = Fixture::waiting();
        fixture.wheel(delta_y);
        assert!(!fixture.waits(), "wheel {delta_y} must end the wait");
        // egui divides the movement over some frames. It never leaves its way.
        let mut last = 0.0;
        for _ in 0..30 {
            let now = fixture.below_the_loaded_top();
            assert!((now - last) * expected >= 0.0, "from {last} to {now}");
            last = now;
            fixture.frames(1);
        }
        fixture.assert_rests_below_the_loaded_top(expected, "the wheel");
    }
}

#[test]
fn a_page_key_ends_the_wait_and_moves_from_the_loaded_top() {
    let _theme = with_theme(ResolvedTheme::Dark);
    for direction in [PageScrollDirection::Down, PageScrollDirection::Up] {
        // The same key from the loaded top, without a wait.
        let mut reference = Fixture::waiting();
        let rect = reference.view.last_layout().scroll_rect;
        reference.press(rect.center());
        reference.frames(2);
        let _ = reference
            .view
            .scroll_page(direction, rect, &reference.doc, reference.options);
        reference.frames(2);
        let expected = reference.below_the_loaded_top();
        assert_eq!(expected > 0.5 * rect.height(), direction == PageScrollDirection::Down);

        let mut fixture = Fixture::waiting();
        let _ = fixture.view.scroll_page(direction, rect, &fixture.doc, fixture.options);
        fixture.assert_rests_below_the_loaded_top(expected, "a page key");
    }
}

#[test]
fn a_drag_of_the_thumb_ends_the_wait_and_moves_from_the_loaded_top() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let (bar, mut pos) = fixture.take_thumb();
    assert!(!fixture.waits(), "the thumb must end the wait");
    let mut last = fixture.below_the_loaded_top();
    assert!(last.abs() <= 1.0, "the press alone moved the text by {last}");
    for _ in 0..6 {
        pos.y += 2.0;
        let rate = fixture.view.last_layout().actual_content_height / bar.height();
        let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
        let now = fixture.below_the_loaded_top();
        assert!((now - last - 2.0 * rate).abs() <= 1.0, "from {last} to {now}");
        last = now;
        // A page that arrives does not move the text below a still thumb.
        fixture.older_page();
        fixture.frames(2);
        let still = fixture.below_the_loaded_top();
        assert!(
            (still - last).abs() <= 1.0,
            "a page moved the text from {last} to {still}"
        );
    }
    // Up again: the drag stops at the loaded top and does not show the empty space.
    pos.y = bar.top() - 200.0;
    let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
    assert!(fixture.below_the_loaded_top().abs() <= 1.0);
    pos.y += 3.0;
    let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
    let expected = fixture.below_the_loaded_top();
    assert!(expected > 1.0);
    fixture.button(pos, false);
    fixture.assert_rests_below_the_loaded_top(expected, "the release of the thumb");
}

#[test]
fn a_drag_from_the_wait_to_the_live_end_and_back_shows_text_in_each_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let (bar, mut pos) = fixture.take_thumb();
    let mut at_the_end = false;
    for step in [10.0; 60].into_iter().chain([0.0; 3]).chain([-3.0; 4]) {
        pos.y += step;
        let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
        assert!(fixture.below_the_loaded_top() >= -1.0);
        assert!(fixture.view.last_layout().column_rect.is_some(), "an empty frame");
        at_the_end |= fixture.view.is_following_tail();
        assert!(!at_the_end || step < 0.0 || fixture.view.is_following_tail());
    }
    assert!(at_the_end && pos.y > bar.bottom());
    assert!(!fixture.view.is_following_tail());
}

#[test]
fn a_click_low_on_the_bar_ends_the_wait_and_goes_to_that_place() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let rect = fixture.view.last_layout().scroll_rect;
    fixture.press(pos2(rect.max.x - 5.0, rect.max.y - 20.0));
    assert!(!fixture.waits(), "the scroll bar must end the wait");
    let expected = fixture.below_the_loaded_top();
    assert!(expected > rect.height(), "{expected} points below the loaded top");
    fixture.assert_rests_below_the_loaded_top(expected, "a click on the bar");
}

#[test]
fn a_page_in_the_frame_of_the_press_on_the_thumb_does_not_move_the_text() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut without_page = Fixture::waiting();
    let _ = without_page.take_thumb();
    let expected = without_page.above_the_end();

    let mut fixture = Fixture::waiting();
    let (bar, pos) = fixture.point_at_thumb();
    let loaded = fixture.view.last_layout().actual_content_height - fixture.view.top_reserve_height();
    fixture.older_page_with_text();
    fixture.button(pos, true);
    assert!(!fixture.waits(), "the thumb must end the wait");
    let page = fixture.view.last_layout().actual_content_height - fixture.view.top_reserve_height() - loaded;
    assert!(page > bar.height(), "a page of {page} points");
    // The gap to the page above the text can be smaller than the padding at the loaded top.
    let first = fixture.above_the_end();
    let gap = fixture
        .view
        .place_hold
        .metrics()
        .expect("a painted view")
        .scroll_pad_top;
    assert!(
        (expected - gap - 1.0..=expected + 1.0).contains(&first),
        "the page moved the text by {}",
        first - expected
    );
    for frame in 0..4 {
        fixture.frames(1);
        let moved = fixture.above_the_end() - first;
        assert!(moved.abs() <= 1.0, "frame {frame}: the text moved by {moved}");
    }
}

#[test]
fn a_press_low_on_the_bar_goes_to_that_place_also_when_a_page_arrives_in_its_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    for with_page in [false, true] {
        let mut fixture = Fixture::waiting();
        let (bar, thumb) = fixture.point_at_thumb();
        let pos = pos2(thumb.x, bar.top() + 0.95 * bar.height());
        let _ = fixture.frame(vec![Event::PointerMoved(pos)]);
        if with_page {
            fixture.older_page_with_text();
        }
        fixture.button(pos, true);
        assert!(!fixture.waits(), "the scroll bar must end the wait");
        let layout = fixture.view.last_layout();
        let middle = fixture.view.scroll_offset_y() + 0.5 * layout.scroll_rect.height();
        let place = middle / layout.actual_content_height;
        assert!(
            (place - 0.95).abs() <= 0.02,
            "page {with_page}: the view is at {place} of the content"
        );
    }
}

#[test]
fn a_jump_to_live_ends_the_wait() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    let jump = fixture.view.last_layout().jump_to_live_rect.expect("Jump to live");
    fixture.press(jump.center());
    assert!(!fixture.waits(), "Jump to live must end the wait");
    fixture.frames(20);
    assert!(fixture.view.is_following_tail());
}

#[test]
fn a_wheel_movement_in_the_frame_in_which_a_page_arrives_ends_the_wait() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut fixture = Fixture::waiting();
    fixture.options.history.unloaded_older_rows = 2_000;
    fixture.options.history.history_generation = 2;
    fixture.wheel(-40.0);
    assert!(!fixture.waits(), "the wheel must end the wait");
    fixture.frames(30);
    let moved = fixture.below_the_loaded_top();
    assert!((moved - 40.0).abs() <= 1.0, "{moved} points below the loaded top");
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
    let _ = fixture.take_thumb();
    fixture.assert_rests_below_the_loaded_top(0.0, "a still thumb");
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
