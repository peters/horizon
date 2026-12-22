//! The text that a person reads stays in place when the messages get other ids.

use egui::{Context, Vec2};
use horizon_conversation::{Block, BlockId, ConversationDocument};

use crate::test_egui::with_theme;
use crate::theme::ResolvedTheme;

use super::super::tests::test_ctx;
use super::super::virtual_list::PlaceFit;
use super::super::{ConversationView, ConversationViewOptions};
use super::{
    SteppedClock, assert_exact_y, assert_idle_zero_repaints, capture_default, find_text_y, make_block, make_doc,
    make_uniform_blocks, marker, pick_visible_marker,
};

const SIZE: Vec2 = Vec2::new(760.0, 420.0);

struct Reader {
    ctx: Context,
    clock: SteppedClock,
    view: ConversationView,
    /// Text at the top of the viewport and its place on the screen.
    tag: String,
    y: f32,
}

impl Reader {
    fn new(id: u64, doc: &ConversationDocument, offset: f32) -> Self {
        let ctx = test_ctx();
        let mut clock = SteppedClock::new();
        let mut view = ConversationView::new(id);
        let options = ConversationViewOptions::default();
        capture_default(&ctx, &mut clock, SIZE, &mut view, doc, options);
        view.set_scroll_offset_y(offset);
        let shown = capture_default(&ctx, &mut clock, SIZE, &mut view, doc, options);
        let (_, tag, y) = pick_visible_marker(&shown.shapes, doc, view.last_layout().scroll_rect);
        Self {
            ctx,
            clock,
            view,
            tag,
            y,
        }
    }

    fn assert_steady(&mut self, doc: &ConversationDocument, context: &str) {
        for frame in 1..=2 {
            let options = ConversationViewOptions::default();
            let shown = capture_default(&self.ctx, &mut self.clock, SIZE, &mut self.view, doc, options);
            let y = find_text_y(&shown.shapes, &self.tag).expect("the text is on the screen");
            assert_exact_y(y, self.y, &format!("{context}, frame {frame}"));
            assert!(!self.view.is_following_tail());
        }
    }
}

/// The same messages with ids that start at `first`.
fn with_ids_from(first: u64, blocks: &[Block]) -> Vec<Block> {
    blocks
        .iter()
        .zip(first..)
        .map(|(block, id)| Block {
            id: BlockId::new(id),
            body: block.body.clone(),
        })
        .collect()
}

#[test]
fn a_copy_with_other_ids_keeps_the_text_in_place() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let blocks = make_uniform_blocks(100, 40, 1);
    let mut reader = Reader::new(1201, &make_doc(blocks.clone(), 1), 700.0);

    // The ids overlap with the last ones, so an id alone names another message.
    let copy = make_doc(with_ids_from(107, &blocks), 2);
    assert_eq!(reader.view.place_fit(&copy), PlaceFit::Kept);
    reader.assert_steady(&copy, "ids moved by seven");

    let copy = make_doc(with_ids_from(9000, &blocks), 3);
    reader.assert_steady(&copy, "new ids");
    let Reader { ctx, clock, view, .. } = &mut reader;
    let options = ConversationViewOptions::default();
    assert_idle_zero_repaints(ctx, clock, SIZE, view, &copy, options, "after a copy");
}

#[test]
fn the_messages_around_it_identify_a_repeated_message() {
    let _theme = with_theme(ResolvedTheme::Dark);
    // Each third message has the same text.
    let blocks: Vec<Block> = (100..160)
        .map(|id| {
            let mut block = make_block(if id % 3 == 0 { 7 } else { id }, 1);
            block.id = BlockId::new(id);
            block
        })
        .collect();
    let mut reader = Reader::new(1202, &make_doc(blocks.clone(), 1), 900.0);

    let mut copy = make_uniform_blocks(1, 2, 1);
    copy.extend(with_ids_from(3, &blocks));
    reader.assert_steady(&make_doc(copy, 2), "repeated text");
}

#[test]
fn an_unchanged_message_in_view_holds_the_place_of_a_changed_one() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let blocks = make_uniform_blocks(100, 40, 1);
    let mut reader = Reader::new(1203, &make_doc(blocks.clone(), 1), 700.0);
    let pad = reader
        .view
        .place_hold
        .metrics()
        .expect("a painted frame")
        .scroll_pad_top;
    let anchor = reader.view.virtual_list.capture_anchor(pad).expect("a visible message");
    let first = anchor.block_id.line();

    let mut changed = with_ids_from(5000, &blocks);
    let index = usize::try_from(first - 100).expect("an index");
    changed[index].body = make_block(999, 9).body;
    if marker(first) == reader.tag {
        reader.tag = marker(first + 1);
        let options = ConversationViewOptions::default();
        let doc = make_doc(blocks, 1);
        let shown = capture_default(&reader.ctx, &mut reader.clock, SIZE, &mut reader.view, &doc, options);
        reader.y = find_text_y(&shown.shapes, &reader.tag).expect("the next message is on the screen");
    }
    reader.assert_steady(&make_doc(changed, 2), "changed first message");
}

#[test]
fn a_document_without_the_text_does_not_fit() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let blocks = make_uniform_blocks(100, 60, 1);
    let reader = Reader::new(1204, &make_doc(blocks.clone(), 1), 900.0);

    // A compaction keeps a notice and the last messages.
    let mut compacted = vec![make_block(1, 0)];
    compacted.extend(with_ids_from(2, &blocks[45..]));
    assert_eq!(reader.view.place_fit(&make_doc(compacted, 2)), PlaceFit::Gone);

    let other = make_uniform_blocks(4000, 60, 1);
    assert_eq!(reader.view.place_fit(&make_doc(other, 2)), PlaceFit::Gone);
}

#[test]
fn a_document_that_ends_too_early_fits_in_part() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let blocks = make_uniform_blocks(100, 60, 1);
    let reader = Reader::new(1205, &make_doc(blocks.clone(), 1), 900.0);
    let tag_id: usize = reader.tag["ANCHOR_BLK_".len()..].parse().expect("an id");
    let part = &blocks[..=tag_id - 100];

    assert_eq!(
        reader.view.place_fit(&make_doc(with_ids_from(5000, part), 2)),
        PlaceFit::Partial
    );
}
