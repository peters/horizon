//! A conversation that gets shorter at its end does not pull the text down.

use egui::emath::TSTransform;
use egui::{Context, Event, LayerId, Modifiers, PointerButton, Pos2, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::{plain, test_ctx};
use super::super::virtual_list::REDRAW_SECONDS;
use super::super::{ConversationView, ConversationViewOptions};
use super::{
    FrameCapture, SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_with_events, find_text_rect,
    find_text_y, make_block, make_doc, make_uniform_blocks, marker, pick_visible_marker,
};

const SIZE: Vec2 = Vec2::new(760.0, 420.0);

struct Follower {
    ctx: Context,
    clock: SteppedClock,
    view: ConversationView,
    panel_height: f32,
    /// Height of a composer below the view, and of a row between the two.
    composer: f32,
    row: f32,
    /// Input of the next frame.
    events: Vec<Event>,
}

impl Follower {
    fn new(id: u64) -> Self {
        Self {
            ctx: test_ctx(),
            clock: SteppedClock::new(),
            view: ConversationView::new(id),
            panel_height: SIZE.y,
            composer: 0.0,
            row: 0.0,
            events: Vec::new(),
        }
    }

    fn options(&self) -> ConversationViewOptions {
        ConversationViewOptions {
            panel_height: Some(self.panel_height),
            list_end: Some(self.panel_height - self.composer),
            ..ConversationViewOptions::default()
        }
    }

    fn show(&mut self, doc: &ConversationDocument) -> FrameCapture {
        let options = self.options();
        let events = std::mem::take(&mut self.events);
        let size = self.size();
        capture_with_events(&self.ctx, &mut self.clock, size, &mut self.view, doc, options, events)
    }

    /// The part of the panel that the view has.
    fn size(&self) -> Vec2 {
        SIZE - Vec2::new(0.0, self.composer + self.row)
    }

    fn slack(&self) -> f32 {
        self.view.virtual_list.tail_slack()
    }

    /// Distance from the view to the end of the last message, without the free space.
    fn distance_to_end(&self) -> f32 {
        let layout = self.view.last_layout();
        let end = layout.actual_content_height - self.slack() - layout.scroll_rect.height();
        end.max(0.0) - self.view.scroll_offset_y()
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
    for frame in 0..HELD_FRAMES {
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

/// Frames of a redraw, in which the text keeps its place.
const HELD_FRAMES: usize = 11;
/// Space that is too small for a move.
const REST: f32 = 1.0;
/// Frames of a redraw and of the eased move, with two frames for their ends.
const CLOSING_FRAMES: usize = 26;

/// A follower with free space, the short document, and the text that shows its
/// position.
fn follower_with_space(id: u64) -> (Follower, ConversationDocument, String) {
    let mut follower = Follower::new(id);
    follower.show(&doc_with_end(30, 10, 1));
    follower.show(&doc_with_end(30, 10, 1));
    let short = make_doc(make_uniform_blocks(100, 30, 1), 2);
    let shown = follower.show(&short);
    assert!(follower.slack() > 40.0, "the space is {}", follower.slack());
    let (_, tag, _) = pick_visible_marker(&shown.shapes, &short, follower.view.last_layout().scroll_rect);
    (follower, short, tag)
}

/// The screen y of `tag` in each of `frames` frames.
fn positions(follower: &mut Follower, doc: &ConversationDocument, tag: &str, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|_| {
            let shown = follower.show(doc);
            assert!(shown.output.is_at_bottom, "the view still follows the end");
            find_text_y(&shown.shapes, tag).expect("the text is on the screen")
        })
        .collect()
}

/// Movements between the frames, without the frames of rest.
fn movements(positions: &[f32]) -> Vec<f32> {
    positions
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .filter(|step| step.abs() > 0.01)
        .collect()
}

#[test]
fn a_view_at_rest_removes_the_space_in_one_eased_move() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, short, tag) = follower_with_space(1302);
    let space = follower.slack();
    let shown = positions(&mut follower, &short, &tag, CLOSING_FRAMES);
    let moves = movements(&shown);
    assert!(moves.iter().all(|step| *step > 0.0), "one direction: {moves:?}");
    assert!((8..=13).contains(&moves.len()), "eased, in 200 ms: {moves:?}");
    assert!(moves.iter().all(|step| *step < space * 0.4), "no snap: {moves:?}");
    let (first, last) = (moves[0], moves[moves.len() - 1]);
    assert!(last < first, "the move ends slowly: {moves:?}");
    // The frames that move follow each other: the move runs one time.
    let start = shown
        .windows(2)
        .position(|pair| pair[1] - pair[0] > 0.01)
        .expect("a move");
    let end = start + moves.len();
    assert!(shown[end..].iter().all(|y| (y - shown[end]).abs() < 0.01));
    assert!((shown[end] - shown[0] - space).abs() < 1.5, "{shown:?}");
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());

    let options = follower.options();
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, SIZE, view, &short, options, "after the move");
}

#[test]
fn the_space_stays_while_the_pointer_is_active() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, short, tag) = follower_with_space(1306);
    let rect = follower.view.last_scroll_rect();
    let inside = |step: usize| {
        #[allow(clippy::cast_precision_loss)]
        let x = rect.center().x + (step % 7) as f32;
        egui::pos2(x, rect.center().y)
    };
    // The pointer moves over the text.
    for step in 0..40 {
        follower.events = vec![Event::PointerMoved(inside(step))];
        let y = positions(&mut follower, &short, &tag, 1)[0];
        assert_exact_y(y, positions(&mut follower, &short, &tag, 1)[0], "pointer over the text");
    }
    let held = follower.slack();
    assert!(held > 40.0);

    // A person selects a word. The text keeps its place below the pointer.
    let word = find_text_rect(&follower.show(&short).shapes, &tag).expect("the text is on the screen");
    let at = egui::pos2(word.min.x + 40.0, word.min.y + 6.0);
    follower.events = vec![Event::PointerMoved(at), press(at, true)];
    follower.show(&short);
    follower.events = vec![Event::PointerMoved(at + Vec2::new(60.0, 0.0))];
    let shown = positions(&mut follower, &short, &tag, 90);
    assert!(movements(&shown).is_empty(), "a pointer button is down");
    assert!((follower.slack() - held).abs() < f32::EPSILON);

    // The selection stays, and the space does not.
    follower.events = vec![press(at + Vec2::new(60.0, 0.0), false)];
    follower.show(&short);
    follower.events = vec![Event::PointerGone];
    let shown = positions(&mut follower, &short, &tag, CLOSING_FRAMES);
    assert!(movements(&shown).iter().all(|step| *step > 0.0));
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());
}

const fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn a_selection_keeps_its_place_below_the_pointer() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1313);
    let doc = doc_with_end(30, 4, 1);
    follower.composer = 140.0;
    follower.show(&doc);
    let shown = follower.show(&doc);
    let (_, tag, y) = pick_visible_marker(&shown.shapes, &doc, follower.view.last_layout().scroll_rect);
    let row = find_text_rect(&shown.shapes, &tag).expect("the text is on the screen");
    let from = row.min + Vec2::new(2.0, 6.0);
    let to = from + Vec2::new(60.0, 0.0);

    // The composer gets smaller in the frame of the press, and again during the drag.
    follower.composer = 80.0;
    follower.events = vec![Event::PointerMoved(from), press(from, true)];
    let mut held = positions(&mut follower, &doc, &tag, 1);
    follower.events = vec![Event::PointerMoved(to)];
    held.extend(positions(&mut follower, &doc, &tag, 30));
    follower.composer = 40.0;
    held.extend(positions(&mut follower, &doc, &tag, 60));
    assert!(held.iter().all(|now| (now - y).abs() < 0.01), "from {y}: {held:?}");

    follower.events = vec![press(to, false), Event::PointerGone];
    let shown = positions(&mut follower, &doc, &tag, CLOSING_FRAMES);
    assert!((shown[shown.len() - 1] - y - 100.0).abs() < 1.5, "{shown:?}");
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());
}

#[test]
fn a_pointer_that_rests_on_the_text_does_not_keep_the_space() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, short, tag) = follower_with_space(1307);
    let center = follower.view.last_scroll_rect().center();
    follower.events = vec![Event::PointerMoved(center)];
    let shown = positions(&mut follower, &short, &tag, 50);
    assert!(movements(&shown).is_empty(), "the pointer moved less than a second ago");
    let shown = positions(&mut follower, &short, &tag, 10 + CLOSING_FRAMES);
    assert!(!movements(&shown).is_empty());
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());
}

#[test]
fn new_text_during_the_move_takes_the_space_and_does_not_reverse_it() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, short, tag) = follower_with_space(1308);
    let mut shown = positions(&mut follower, &short, &tag, 14);
    assert!(follower.view.is_closing_space());
    shown.extend(positions(&mut follower, &doc_with_end(30, 0, 3), &tag, 20));
    assert!(movements(&shown).iter().all(|step| *step > 0.0), "{shown:?}");
    assert!(follower.slack() <= REST);
}

#[test]
fn without_animation_the_space_goes_away_in_one_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, short, tag) = follower_with_space(1309);
    follower.ctx.global_style_mut(|style| style.animation_time = 0.0);
    let shown = positions(&mut follower, &short, &tag, CLOSING_FRAMES);
    assert_eq!(movements(&shown).len(), 1);
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());
}

#[test]
fn the_end_follows_a_composer_that_shrinks_in_the_same_frame() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1310);
    let doc = doc_with_end(30, 4, 1);
    follower.composer = 140.0;
    follower.show(&doc);
    let shown = follower.show(&doc);
    let (_, tag, _) = pick_visible_marker(&shown.shapes, &doc, follower.view.last_layout().scroll_rect);
    let mut y = find_text_y(&shown.shapes, &tag).expect("the text is on the screen");
    for composer in [80.0, 0.0] {
        let step = follower.composer - composer;
        follower.composer = composer;
        let now = positions(&mut follower, &doc, &tag, 1)[0];
        assert_exact_y(now, y + step, "the end follows the composer");
        assert!(follower.slack().abs() < f32::EPSILON);
        y = now;
    }
    let shown = positions(&mut follower, &doc, &tag, CLOSING_FRAMES);
    assert!(movements(&shown).is_empty(), "no second move");
    let (size, options) = (follower.size(), follower.options());
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, size, view, &doc, options, "after the composer");
}

#[test]
fn a_row_above_the_composer_that_goes_away_holds_the_text_for_a_short_time() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1311);
    let doc = doc_with_end(30, 4, 1);
    (follower.composer, follower.row) = (100.0, 30.0);
    follower.show(&doc);
    let shown = follower.show(&doc);
    let (_, tag, y) = pick_visible_marker(&shown.shapes, &doc, follower.view.last_layout().scroll_rect);

    // The row comes back before the time is over.
    for row in [0.0, 30.0] {
        follower.row = row;
        let shown = positions(&mut follower, &doc, &tag, 6);
        assert!(shown.iter().all(|now| (now - y).abs() < 0.01), "{shown:?}");
    }
    assert!(follower.slack().abs() < f32::EPSILON);

    // It stays away. No text comes, so the view asks for the next frame.
    follower.row = 0.0;
    let held = follower.show(&doc);
    assert!(follower.slack() > 25.0);
    assert!(
        held.repaint_delay.as_secs_f64() <= REDRAW_SECONDS,
        "{:?}",
        held.repaint_delay
    );
    let shown = positions(&mut follower, &doc, &tag, CLOSING_FRAMES);
    assert!(movements(&shown).iter().all(|step| *step > 0.0), "{shown:?}");
    assert!(follower.slack() <= REST, "the space is {}", follower.slack());
}

#[test]
fn a_composer_that_shrinks_does_not_move_a_reader_higher_up() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1312);
    let doc = doc_with_end(30, 4, 1);
    follower.composer = 140.0;
    follower.show(&doc);
    follower.show(&doc);
    let offset = follower.view.scroll_offset_y();
    follower.view.set_scroll_offset_y(offset - 90.0);
    follower.show(&doc);
    let shown = follower.show(&doc);
    assert!(!follower.view.is_following_tail());
    let (_, tag, y) = pick_visible_marker(&shown.shapes, &doc, follower.view.last_layout().scroll_rect);
    follower.composer = 0.0;
    for _ in 0..CLOSING_FRAMES {
        let shown = follower.show(&doc);
        let now = find_text_y(&shown.shapes, &tag).expect("the text is on the screen");
        assert_exact_y(now, y, "a reader higher up");
    }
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

/// A conversation with a last reply of `lines` code lines and a sentence.
fn doc_with_script(lines: usize, sentence: &str, revision: u64) -> ConversationDocument {
    let mut blocks = make_uniform_blocks(100, 4, 1);
    let script = Node::Code {
        language: Some("sh".to_owned()),
        text: vec!["read-gauge --pier 12"; lines].join("\n"),
        tokens: Vec::new(),
    };
    blocks.push(Block {
        id: BlockId::new(104),
        body: BlockBody::Agent(vec![script, Node::Paragraph(vec![plain(sentence)])]),
    });
    make_doc(blocks, revision)
}

#[test]
fn only_a_cut_reply_loses_the_text_at_the_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1306);
    let base = doc_with_script(140, "The pier is", 1);
    for _ in 0..4 {
        follower.show(&base);
    }
    let more_words = doc_with_script(140, "The pier is ready now.", 2);
    assert!(!follower.view.loses_tail_text(&more_words), "one more word");
    for lines in [100, 40, 10] {
        let cut = doc_with_script(lines, "The pier is ready now.", 3);
        assert!(follower.view.loses_tail_text(&cut), "{lines} of 140 lines are left");
    }
}

/// A view at the end of `doc` in which the person holds the button down on a visible line after a
/// short drag. Returns the line, its place and the pointer.
fn follower_with_press(id: u64, doc: &ConversationDocument) -> (Follower, String, f32, Pos2) {
    follower_with_press_in_layer(id, doc, TSTransform::IDENTITY)
}

/// The same in a panel that the canvas moves and zooms. The places are window positions.
fn follower_with_press_in_layer(
    id: u64,
    doc: &ConversationDocument,
    layer: TSTransform,
) -> (Follower, String, f32, Pos2) {
    let mut follower = Follower::new(id);
    follower.ctx.set_transform_layer(LayerId::background(), layer);
    follower.show(doc);
    let shown = follower.show(doc);
    let text_area = layer.mul_rect(follower.view.last_layout().scroll_rect);
    let (_, tag, y) = pick_visible_marker(&shown.shapes, doc, text_area);
    let row = find_text_rect(&shown.shapes, &tag).expect("the text is on the screen");
    let from = row.min + Vec2::new(2.0, 6.0);
    let to = from + Vec2::new(40.0, 0.0);
    follower.events = vec![Event::PointerMoved(from), press(from, true)];
    follower.show(doc);
    follower.events = vec![Event::PointerMoved(to)];
    follower.show(doc);
    (follower, tag, y, to)
}

#[test]
fn new_text_at_the_end_does_not_move_a_line_that_a_person_presses() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, tag, y, pointer) = follower_with_press(1401, &doc_with_end(30, 4, 1));
    for step in 1_u8..=10 {
        let doc = doc_with_end(30, 4 + 3 * usize::from(step), 1 + u64::from(step));
        let shown = follower.show(&doc);
        let now = find_text_y(&shown.shapes, &tag).expect("the pressed line is on the screen");
        assert_exact_y(now, y, &format!("new text, step {step}"));
        assert!(shown.output.is_at_bottom, "the view still follows the end");
    }
    let last = doc_with_end(30, 34, 11);
    let options = follower.options();
    let size = follower.size();
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, size, view, &last, options, "while the button is down");

    // The release belongs to the text of the frame before it. Then the view shows the end.
    follower.events = vec![press(pointer, false)];
    let shown = follower.show(&last);
    let now = find_text_y(&shown.shapes, &tag).expect("the pressed line is on the screen");
    assert_exact_y(now, y, "the frame of the release");
    assert!(shown.repaint_delay.is_zero(), "the next frame goes to the end");
    let shown = follower.show(&last);
    let left = follower.distance_to_end();
    assert!(shown.output.is_at_bottom && left.abs() < 1.5, "{left} points are left");
}

#[test]
fn a_press_holds_a_conversation_that_grows_out_of_the_view() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, tag, y, pointer) = follower_with_press(1403, &doc_with_end(2, 1, 1));
    for step in 1_u8..=5 {
        let doc = doc_with_end(2, 10 * usize::from(step), 1 + u64::from(step));
        let shown = follower.show(&doc);
        let now = find_text_y(&shown.shapes, &tag).expect("the pressed line is on the screen");
        assert_exact_y(now, y, &format!("new text, step {step}"));
    }
    let last = doc_with_end(2, 50, 6);
    follower.events = vec![press(pointer, false)];
    follower.show(&last);
    follower.show(&last);
    let left = follower.distance_to_end();
    assert!(
        left.abs() < 1.5 && follower.view.scroll_offset_y() > 0.0,
        "{left} points are left"
    );
}

#[test]
fn a_press_outside_the_text_does_not_hold_the_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let mut follower = Follower::new(1405);
    follower.composer = 100.0;
    let doc = doc_with_end(30, 4, 1);
    follower.show(&doc);
    follower.show(&doc);
    let composer = Pos2::new(SIZE.x * 0.5, SIZE.y - 50.0);
    follower.events = vec![Event::PointerMoved(composer), press(composer, true)];
    follower.show(&doc);
    follower.show(&doc_with_end(30, 14, 2));
    let left = follower.distance_to_end();
    assert!(left.abs() < 1.5, "{left} points of new text are below the view");
}

#[test]
fn a_person_who_scrolls_up_during_a_press_stays_there_after_the_release() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, _, _, pointer) = follower_with_press(1407, &doc_with_end(30, 4, 1));
    let doc = doc_with_end(30, 24, 2);
    follower.show(&doc);
    follower.view.set_scroll_offset_y(200.0);
    let shown = follower.show(&doc);
    assert!(!shown.output.is_at_bottom);
    follower.events = vec![press(pointer, false)];
    follower.show(&doc);
    let shown = follower.show(&doc);
    assert!(!shown.output.is_at_bottom);
    assert!((follower.view.scroll_offset_y() - 200.0).abs() < 1.0);
}

#[test]
fn a_drag_past_the_lower_edge_goes_to_the_new_text_below_a_held_end() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let (mut follower, tag, _, pointer) = follower_with_press(1409, &doc_with_end(30, 4, 1));
    let doc = doc_with_end(30, 24, 2);
    let mut last = follower.show(&doc);
    let mut y = find_text_y(&last.shapes, &tag).expect("the pressed line is on the screen");
    let hidden = -follower.slack();
    assert!(hidden > 100.0, "the new text is below the view: {hidden}");
    follower.events = vec![Event::PointerMoved(Pos2::new(pointer.x, SIZE.y + 30.0))];
    follower.show(&doc);
    for _ in 0..200 {
        last = follower.show(&doc);
        if let Some(now) = find_text_y(&last.shapes, &tag) {
            assert!(now <= y + 0.01, "the text goes up in small steps: {y} to {now}");
            y = now;
        }
        if follower.slack() >= 0.0 {
            break;
        }
    }
    let left = follower.distance_to_end();
    assert!(last.output.is_at_bottom && left.abs() < 1.5, "{left} points are left");
    follower.show(&doc);
    let options = follower.options();
    let size = follower.size();
    let Follower { ctx, clock, view, .. } = &mut follower;
    assert_idle_zero_repaints(ctx, clock, size, view, &doc, options, "a drag below the end");
}

#[test]
fn a_press_in_a_moved_and_zoomed_panel_holds_its_line_and_scrolls_past_the_edge() {
    let _theme = with_theme(ResolvedTheme::Dark);
    // No window position of this panel is in the rectangle that the view has in its layer.
    let layer = TSTransform::new(Vec2::new(1000.0, 600.0), 0.5);
    let (mut follower, tag, y, pointer) = follower_with_press_in_layer(1411, &doc_with_end(30, 4, 1), layer);
    let doc = doc_with_end(30, 24, 2);
    let shown = follower.show(&doc);
    let now = find_text_y(&shown.shapes, &tag).expect("the pressed line is on the screen");
    assert_exact_y(now, y, "new text in a moved panel");
    assert!(follower.slack() < -100.0, "the new text is below the view");

    let below = layer * Pos2::new(0.0, SIZE.y + 30.0);
    follower.events = vec![Event::PointerMoved(Pos2::new(pointer.x, below.y))];
    follower.show(&doc);
    for _ in 0..200 {
        follower.show(&doc);
    }
    let left = follower.distance_to_end();
    assert!(left.abs() < 1.5, "{left} points are left");
}
