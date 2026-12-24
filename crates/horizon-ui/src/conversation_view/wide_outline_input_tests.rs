//! Pointer, keyboard and pixel behaviour of the wide panel outline.

use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, UiBuilder, Vec2, pos2, vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::{BlockAlign, ConversationView, ConversationViewOptions, ScrollToBlock};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

fn text_block(line: u64, person: bool, text: &str) -> Block {
    let nodes = vec![Node::Paragraph(vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::default(),
        link: None,
    }])];
    Block {
        id: BlockId::new(line),
        body: if person {
            BlockBody::Person(nodes)
        } else {
            BlockBody::Agent(nodes)
        },
    }
}

fn make_doc(turns: u64) -> ConversationDocument {
    let mut blocks = Vec::new();
    for i in 0..turns {
        blocks.push(text_block(
            i * 10 + 1,
            true,
            &format!("Turn {i}: check the tide-pool gauge."),
        ));
        blocks.push(text_block(
            i * 10 + 3,
            false,
            &format!("Agent reply {i}: all 14 tide-pool gauge checks passed at 200, 120 and 60 columns with stable block identifiers and no dropped blocks."),
        ));
    }
    ConversationDocument {
        blocks,
        revision: 1,
        ..ConversationDocument::default()
    }
}

/// Run one frame with the view at `view_rect` inside a screen of `screen` points.
fn run_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    screen: Vec2,
    view_rect: Rect,
    time: f64,
    events: Vec<Event>,
) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
        time: Some(time),
        events,
        ..RawInput::default()
    };
    let full = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            ui.scope_builder(UiBuilder::new().max_rect(view_rect), |ui| {
                let _ = view.show(ui, doc, ConversationViewOptions::default());
            });
        });
    });
    let _ = full.discard_textures();
}

fn click_events(pos: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), button(true), button(false)]
}

/// A view of `size` at the screen origin, after the frames that settle it.
struct Stage {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
    size: Vec2,
    time: f64,
}

impl Stage {
    fn new(seed: u64, turns: u64, size: Vec2) -> Self {
        let mut stage = Self {
            ctx: Context::default(),
            view: ConversationView::new(seed),
            doc: make_doc(turns),
            size,
            time: 0.0,
        };
        stage.frames(3, vec![]);
        stage
    }

    /// Run `count` frames; the events go to the first one.
    fn frames(&mut self, count: usize, mut events: Vec<Event>) {
        for _ in 0..count {
            let rect = Rect::from_min_size(Pos2::ZERO, self.size);
            run_frame(
                &self.ctx,
                &mut self.view,
                &self.doc,
                self.size,
                rect,
                self.time,
                std::mem::take(&mut events),
            );
            self.time += 0.1;
        }
    }

    /// Screen y of the top of `block`.
    fn block_top(&self, block: BlockId) -> f32 {
        // The header starts one `scroll_pad_top` below the top of the outline.
        let outline = self.view.outline_state();
        let header = outline.last_header_rect().expect("header rect");
        let pad = header.min.y - outline.last_outline_rect().expect("outline rect").min.y;
        let list = &self.view.virtual_list;
        let start = list.slot_y_start(block).expect("block is loaded");
        #[allow(clippy::cast_possible_truncation)]
        let origin = list.loaded_origin_y(pad) as f32;
        self.view.last_layout().scroll_rect.min.y + origin + start - list.scroll_offset_y()
    }
}

#[test]
fn outline_click_puts_the_block_top_below_the_top_of_the_transcript() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(401, 30, vec2(1680.0, 600.0));
    let (target, _, target_rect) = stage.view.outline_state().last_row_rects()[3];

    stage.frames(1, click_events(target_rect.center()));
    stage.frames(8, vec![]);

    let header = stage.view.outline_state().last_header_rect().expect("header rect");
    let scroll_rect = stage.view.last_layout().scroll_rect;
    let top = stage.block_top(target);
    // The inset is one scroll pad, or the block gap when that is smaller.
    assert!(
        top <= header.min.y + 0.5,
        "block top {top} must not be below the header line {}",
        header.min.y
    );
    assert!(
        top - scroll_rect.min.y >= 10.0,
        "block top {top} must not touch the top of the transcript {}",
        scroll_rect.min.y
    );
    assert_eq!(stage.view.outline_state().last_current_row(), Some(target));
}

#[test]
fn outline_click_leaves_nothing_of_the_block_before_the_target_in_view() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(406, 30, vec2(1680.0, 600.0));
    let (target, _, target_rect) = stage.view.outline_state().last_row_rects()[3];
    let index = stage
        .doc
        .blocks
        .iter()
        .position(|block| block.id == target)
        .expect("target block");
    let before = stage.doc.blocks[index - 1].id;

    stage.frames(1, click_events(target_rect.center()));
    stage.frames(8, vec![]);

    let scroll_top = stage.view.last_layout().scroll_rect.min.y;
    let before_height = stage.view.virtual_list.find_slot(before).expect("slot").height;
    let before_bottom = stage.block_top(before) + before_height;
    assert!(
        before_bottom <= scroll_top + 0.01,
        "the block before the target ends at {before_bottom}, inside the transcript that starts at {scroll_top}"
    );
    let top = stage.block_top(target);
    assert!(
        top - scroll_top >= 10.0,
        "block top {top} must not touch the top of the transcript {scroll_top}"
    );
    assert_eq!(stage.view.outline_state().last_current_row(), Some(target));
}

#[test]
fn click_between_two_outline_rows_goes_to_the_nearer_row() {
    let _guard = with_theme(ResolvedTheme::Dark);
    for (index, upper_part) in [(3_usize, true), (4, false)] {
        let mut stage = Stage::new(402, 30, vec2(1680.0, 600.0));
        let rows = stage.view.outline_state().last_row_rects().to_vec();
        let (upper, lower) = (rows[3].2, rows[4].2);
        let gap = lower.min.y - upper.max.y;
        assert!(gap > 4.0, "rows must have a gap between them, got {gap}");
        let y = if upper_part {
            upper.max.y + gap * 0.25
        } else {
            lower.min.y - gap * 0.25
        };
        assert!(!upper.contains(pos2(upper.center().x, y)) && !lower.contains(pos2(upper.center().x, y)));

        stage.frames(1, click_events(pos2(upper.center().x, y)));
        stage.frames(8, vec![]);

        assert_eq!(
            stage.view.outline_state().last_current_row(),
            Some(rows[index].0),
            "a click in the gap must go to row {index}"
        );
        let after = stage.view.outline_state().last_row_rects();
        assert!(
            (after[3].2.height() - upper.height()).abs() < 0.01
                && (after[4].2.min.y - after[3].2.max.y - gap).abs() < 0.01,
            "the row rects that are drawn must not change"
        );
    }
}

#[test]
fn keyboard_focus_on_a_row_outside_the_view_scrolls_the_outline_to_it() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(403, 200, vec2(1680.0, 720.0));
    let header = stage.view.outline_state().last_header_rect().expect("header rect");
    let outline_rect = stage.view.outline_state().last_outline_rect().expect("outline rect");
    let rows = stage.view.outline_state().last_row_rects().to_vec();
    let list_top = header.max.y + (rows[1].2.min.y - rows[0].2.max.y);
    let first_in_view = rows
        .iter()
        .position(|(_, _, rect)| rect.min.y >= list_top - 0.01)
        .expect("a row in view");
    let (start_block, start_id, _) = rows[first_in_view];
    assert!(
        start_block.line() > 11,
        "the list must be scrolled away from its first row"
    );
    let offset_before = stage.view.outline_state().scroll_offset_y();

    stage.ctx.memory_mut(|mem| mem.request_focus(start_id));
    stage.frames(1, vec![]);
    assert_eq!(stage.view.outline_state().last_focused_row(), Some(start_block));

    // Shift+Tab moves focus to the row before it, which is above the visible part.
    stage.frames(
        1,
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }],
    );
    stage.frames(3, vec![]);

    let previous_block = BlockId::new(start_block.line() - 10);
    assert_eq!(
        stage.view.outline_state().last_focused_row(),
        Some(previous_block),
        "focus must move to the row above the visible part"
    );
    let focused_rect = stage
        .view
        .outline_state()
        .last_row_rects()
        .iter()
        .find(|(block, _, _)| *block == previous_block)
        .map(|(_, _, rect)| *rect)
        .expect("the focused row is laid out");
    assert!(
        focused_rect.min.y >= list_top - 0.01 && focused_rect.max.y <= outline_rect.max.y,
        "the focused row {focused_rect:?} must be in the visible part of the list"
    );
    assert!(
        stage.view.outline_state().scroll_offset_y() < offset_before,
        "the outline must scroll up to the focused row"
    );
}

#[test]
fn outline_and_column_start_on_whole_pixels_at_a_fractional_scale() {
    let _guard = with_theme(ResolvedTheme::Dark);
    for (scale, left) in [(1.25_f32, 0.0_f32), (1.5, 0.0), (1.25, 13.3), (1.75, 40.6)] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(scale);
        let mut view = ConversationView::new(404);
        let doc = make_doc(16);
        let screen = vec2(1600.0, 720.0);
        let view_rect = Rect::from_min_size(pos2(left, 0.0), vec2(1680.0, 720.0));
        for step in 0..3_u8 {
            run_frame(&ctx, &mut view, &doc, screen, view_rect, f64::from(step) * 0.1, vec![]);
        }
        assert!((ctx.pixels_per_point() - scale).abs() < f32::EPSILON);

        let label = format!("scale {scale}, view left {left}");
        let outline_x = view.outline_state().last_outline_rect().expect("outline rect").min.x;
        let column_x = view.last_layout().column_rect.expect("column rect").min.x;
        for (name, x) in [("outline", outline_x), ("column", column_x)] {
            // egui keeps widget positions on a grid of 1/32 point, so allow
            // that step; a position that is not on a pixel is 0.1 px or more off.
            let px = x * scale;
            assert!(
                (px - px.round()).abs() < 0.05,
                "{label}: the {name} starts at {px} px, which is not a whole pixel"
            );
        }
        let unsnapped = super::style::ViewColumns::for_view(1680.0, 1.0)
            .wide
            .expect("wide at 1680 pt");
        assert!(
            (outline_x - (left + unsnapped.outline_left)).abs() < 1.0 / scale,
            "{label}: the outline moved by one pixel or more"
        );
        assert!(
            (column_x - (left + unsnapped.column_left)).abs() < 1.0 / scale,
            "{label}: the column moved by one pixel or more"
        );
    }
}

#[test]
fn top_inset_keeps_the_first_block_at_offset_zero() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(405, 30, vec2(1680.0, 600.0));
    let first = stage.doc.blocks[0].id;
    let later = stage.doc.blocks[10].id;

    assert_eq!(
        stage.view.scroll_to_block(later, BlockAlign::TopInset),
        ScrollToBlock::Scheduled
    );
    stage.frames(3, vec![]);
    let header = stage.view.outline_state().last_header_rect().expect("header rect");
    let scroll_top = stage.view.last_layout().scroll_rect.min.y;
    let later_top = stage.block_top(later);
    assert!(later_top - scroll_top >= 10.0 && later_top <= header.min.y + 0.5);

    assert_eq!(
        stage.view.scroll_to_block(first, BlockAlign::TopInset),
        ScrollToBlock::Scheduled
    );
    stage.frames(3, vec![]);
    assert!(stage.view.scroll_offset_y().abs() < 0.01);
    assert!((stage.block_top(first) - header.min.y).abs() <= 0.5);
}

/// The first and the last row that the list shows in full.
fn full_rows(stage: &Stage) -> (BlockId, BlockId) {
    let outline = stage.view.outline_state();
    let list = outline.last_outline_rect().expect("the outline is open");
    let top = outline.last_header_rect().expect("header").max.y;
    let mut rows = outline
        .last_row_rects()
        .iter()
        .filter(|(_, _, rect)| rect.min.y >= top && rect.max.y <= list.max.y)
        .map(|(id, _, _)| *id);
    let first = rows.next().expect("a row in view");
    (first, rows.next_back().unwrap_or(first))
}

#[test]
fn at_the_end_the_outline_shows_and_marks_the_newest_turn() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(340, 40, vec2(1680.0, 600.0));
    let newest = BlockId::new(39 * 10 + 1);
    assert!(stage.view.is_following_tail());
    assert_eq!(stage.view.outline_state().last_current_row(), Some(newest));
    assert_eq!(full_rows(&stage).1, newest);

    // The composer grows, so the list gets lower.
    stage.size.y = 500.0;
    stage.frames(2, vec![]);
    assert_eq!(stage.view.outline_state().last_current_row(), Some(newest));
    assert_eq!(full_rows(&stage).1, newest);

    // A new turn arrives.
    stage
        .doc
        .blocks
        .push(text_block(401, true, "Turn 40: check the tide-pool gauge."));
    stage.doc.revision += 1;
    stage.frames(2, vec![]);
    assert_eq!(stage.view.outline_state().last_current_row(), Some(BlockId::new(401)));
    assert_eq!(full_rows(&stage).1, BlockId::new(401));

    // Higher up, the turn on the reading line is the current one.
    let _ = stage
        .view
        .animate_scroll_to_block(BlockId::new(101), BlockAlign::TopInset);
    stage.frames(30, vec![]);
    assert!(!stage.view.is_following_tail());
    assert_eq!(stage.view.outline_state().last_current_row(), Some(BlockId::new(101)));
}

#[test]
fn at_the_end_the_person_can_scroll_the_outline() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(341, 40, vec2(1680.0, 600.0));
    let over = stage
        .view
        .outline_state()
        .last_outline_rect()
        .expect("outline")
        .center();
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 300.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Trackpad,
    };
    let end = stage.view.outline_state().scroll_offset_y();
    stage.frames(1, vec![Event::PointerMoved(over)]);
    stage.frames(20, vec![wheel]);
    let read = stage.view.outline_state().scroll_offset_y();
    assert!(read < end - 100.0);
    // The panel gets lower; the mark is out of view, so the list stays.
    stage.size.y = 500.0;
    stage.frames(3, vec![]);
    assert!((stage.view.outline_state().scroll_offset_y() - read).abs() < f32::EPSILON);
}

#[test]
fn the_wheel_over_an_outline_that_fits_scrolls_the_transcript() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut stage = Stage::new(451, 3, vec2(1680.0, 900.0));
    let reply = "All 14 tide-pool gauge checks passed at 200, 120 and 60 columns. ".repeat(80);
    for block in &mut stage.doc.blocks {
        if matches!(block.body, BlockBody::Agent(_)) {
            *block = text_block(block.id.line(), false, &reply);
        }
    }
    stage.doc.revision = 2;
    stage.frames(3, vec![]);
    let outline = stage.view.outline_state().last_outline_rect().expect("outline rect");
    let rows = stage.view.outline_state().last_row_rects();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter().all(|(_, _, rect)| outline.contains_rect(*rect)),
        "the outline fits"
    );

    let mut wheel_at = |pos: Pos2| {
        let before = stage.view.scroll_offset_y();
        let wheel = Event::MouseWheel {
            source: egui::MouseWheelSource::Trackpad,
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 120.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        stage.frames(1, vec![Event::PointerMoved(pos)]);
        stage.frames(5, vec![wheel]);
        stage.view.scroll_offset_y() - before
    };
    let over_text = wheel_at(pos2(outline.max.x + 300.0, outline.center().y));
    let over_outline = wheel_at(outline.center());
    assert!(
        over_text < -100.0 && over_outline < -100.0,
        "wheel over the text moves {over_text}, over the outline {over_outline}"
    );
}
