//! A row above the list or another width does not move the row that a person reads.

use egui::{Context, Vec2};
use horizon_conversation::ConversationDocument;

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::test_ctx;
use super::super::{ConversationView, ConversationViewOptions};
use super::{
    FrameCapture, SteppedClock, assert_exact_y, capture_default, find_text_y, make_doc, make_uniform_blocks,
    pick_visible_marker,
};

const WIDE: f32 = 760.0;
const NARROW: f32 = 420.0;
const STRIP: f32 = 26.0;

struct Reader {
    ctx: Context,
    clock: SteppedClock,
    view: ConversationView,
    doc: ConversationDocument,
    width: f32,
    list_top: f32,
}

impl Reader {
    /// A person who reads in the middle of 60 messages.
    fn new(id: u64) -> Self {
        let mut reader = Self {
            ctx: test_ctx(),
            clock: SteppedClock::new(),
            view: ConversationView::new(id),
            doc: make_doc(make_uniform_blocks(100, 60, 3), 1),
            width: WIDE,
            list_top: 0.0,
        };
        reader.show();
        reader.view.set_scroll_offset_y(1500.0);
        for _ in 0..3 {
            reader.show();
        }
        reader
    }

    fn paint(&mut self) -> FrameCapture {
        let options = ConversationViewOptions {
            panel_height: Some(500.0),
            list_top: Some(self.list_top),
            ..ConversationViewOptions::default()
        };
        let size = Vec2::new(self.width, 420.0 - self.list_top);
        capture_default(&self.ctx, &mut self.clock, size, &mut self.view, &self.doc, options)
    }

    /// Paint one frame and return a message in view with its place in the list.
    fn show(&mut self) -> (String, f32) {
        let shown = self.paint();
        let list = self.view.last_layout().scroll_rect;
        let (_, tag, y) = pick_visible_marker(&shown.shapes, &self.doc, list);
        (tag, y)
    }

    fn y_of(&mut self, tag: &str) -> f32 {
        let shown = self.paint();
        find_text_y(&shown.shapes, tag).expect("the text is on the screen")
    }

    fn set_width(&mut self, width: f32) {
        self.width = width;
        for _ in 0..3 {
            self.show();
        }
    }
}

#[test]
fn a_row_above_the_list_covers_text_and_does_not_move_it() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut reader = Reader::new(1401);
    let (tag, y) = reader.show();
    for (list_top, name) in [(STRIP, "the row appears"), (0.0, "the row goes away")] {
        reader.list_top = list_top;
        for frame in 0..3 {
            // The test paints the list at the top of the window, so the text
            // goes up in the list by the height of the row above it.
            let now = reader.y_of(&tag) + list_top;
            assert_exact_y(now, y, &format!("{name}, frame {frame}"));
        }
    }
}

#[test]
fn the_list_returns_to_its_place_after_a_resize_below_the_row() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut reader = Reader::new(1402);
    let (tag, y) = reader.show();
    for list_top in [90.0, 74.0, 110.0] {
        reader.list_top = list_top;
        reader.set_width(NARROW);
    }
    reader.set_width(WIDE);
    reader.list_top = 0.0;
    let now = reader.y_of(&tag);
    assert_exact_y(now, y, "the first place is back");
}

#[test]
fn a_person_who_scrolled_below_the_row_does_not_return() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut reader = Reader::new(1403);
    reader.list_top = STRIP;
    reader.show();
    reader.view.set_scroll_offset_y(700.0);
    reader.show();
    let (tag, y) = reader.show();
    reader.list_top = 0.0;
    let now = reader.y_of(&tag);
    assert_exact_y(now, y + STRIP, "the text of the new place stays");
}

#[test]
fn a_drag_out_and_back_returns_to_the_same_row() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut reader = Reader::new(1404);
    // The first complete message starts in the upper sixth of the list.
    reader.view.set_scroll_offset_y(1510.0);
    reader.show();
    let (tag, y) = reader.show();
    for width in [700.0, 610.0, 505.0, NARROW, 505.0, 610.0, 700.0, WIDE] {
        reader.set_width(width);
    }
    let now = reader.y_of(&tag);
    assert_exact_y(now, y, "the drag came back");
}
