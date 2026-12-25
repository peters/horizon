//! Deterministic same-frame scroll-anchor tests covering every document and
//! layout cause, tail-follow across every cause, randomized sequences,
//! `scroll_to_block`, `first_visible_block`, 24,000-line high-zoom precision,
//! and zero idle repaint requests.

mod causes;
mod changed_ids;
mod embed_convergence;
mod end_space;
mod layout_and_property;
mod paged_history;
mod reading_position;
mod reading_row;
mod seen_place;

use std::fmt::Write as _;
use std::time::Duration;

use egui::epaint::{ClippedShape, Shape};
use egui::{Context, Event, Pos2, RawInput, Rect, Vec2, ViewportId};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};

use crate::test_egui::DiscardTextures as _;

use super::tests::plain;
use super::{ConversationView, ConversationViewOptions, ConversationViewOutput, EmbedPainter, PlaceholderEmbedPainter};

pub(super) struct FrameCapture {
    pub(super) output: ConversationViewOutput,
    pub(super) shapes: Vec<ClippedShape>,
    pub(super) repaint_delay: Duration,
}

pub(super) struct SteppedClock {
    pub(super) time: f64,
}

impl SteppedClock {
    pub(super) const fn new() -> Self {
        Self { time: 1.0 }
    }

    pub(super) fn next_time(&mut self) -> f64 {
        let current = self.time;
        self.time += 1.0 / 60.0;
        current
    }
}

pub(super) fn capture_frame(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    embed_painter: &mut dyn EmbedPainter,
) -> FrameCapture {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        time: Some(clock.next_time()),
        predicted_dt: 1.0 / 60.0,
        ..RawInput::default()
    };
    capture_input(ctx, input, view, doc, options, embed_painter)
}

/// [`capture_default`] with the input `events`.
pub(super) fn capture_with_events(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    events: Vec<Event>,
) -> FrameCapture {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        time: Some(clock.next_time()),
        predicted_dt: 1.0 / 60.0,
        events,
        ..RawInput::default()
    };
    capture_input(ctx, input, view, doc, options, &mut PlaceholderEmbedPainter)
}

fn capture_input(
    ctx: &Context,
    input: RawInput,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    embed_painter: &mut dyn EmbedPainter,
) -> FrameCapture {
    let mut output = ConversationViewOutput::default();
    let full = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                output = view.show_with_embed_painter(ui, doc, options, embed_painter);
            });
        })
        .discard_textures();
    let repaint_delay = full
        .viewport_output
        .get(&ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    FrameCapture {
        output,
        shapes: full.shapes,
        repaint_delay,
    }
}

pub(super) fn capture_default(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> FrameCapture {
    let mut painter = PlaceholderEmbedPainter;
    capture_frame(ctx, clock, size, view, doc, options, &mut painter)
}

pub(super) fn find_text_rect(shapes: &[ClippedShape], needle: &str) -> Option<Rect> {
    fn visit(shape: &Shape, needle: &str) -> Option<Rect> {
        match shape {
            Shape::Text(text) if text.galley.job.text.contains(needle) => {
                Some(text.galley.rect.translate(text.pos.to_vec2()))
            }
            Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|clipped| visit(&clipped.shape, needle))
}

pub(super) fn find_text_y(shapes: &[ClippedShape], needle: &str) -> Option<f32> {
    find_text_rect(shapes, needle).map(|rect| rect.min.y)
}

pub(super) fn marker(id: u64) -> String {
    format!("ANCHOR_BLK_{id:05}")
}

pub(super) fn make_block(id: u64, extra_lines: usize) -> Block {
    let mut text = format!("{} tide-pool harbour gauge summary", marker(id));
    for line in 0..extra_lines {
        let _ = write!(
            text,
            "\nDetail row {line:02} for block {id}: pressure transducer calibration nominal across channels."
        );
    }
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![plain(&text)])]),
    }
}

pub(super) fn make_doc(blocks: Vec<Block>, revision: u64) -> ConversationDocument {
    ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
}

pub(super) fn make_uniform_blocks(start_id: u64, count: u64, extra_lines: usize) -> Vec<Block> {
    (start_id..start_id + count)
        .map(|id| make_block(id, extra_lines))
        .collect()
}

pub(super) fn assert_exact_y(actual: f32, expected: f32, context: &str) {
    assert_eq!(
        actual,
        expected,
        "{context}: anchor block screen y shifted by {:+.4} px (expected {expected}, got {actual})",
        actual - expected
    );
}

pub(super) fn assert_idle_zero_repaints(
    ctx: &Context,
    clock: &mut SteppedClock,
    size: Vec2,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
    label: &str,
) {
    assert!(
        !view.virtual_list.has_pending_scroll(),
        "{label}: view still has a pending scroll after settle"
    );
    // Advance the stepped clock past egui's built-in floating scrollbar fade-out
    // animation (~0.2 s) so steady-state idle frames must request zero repaints.
    for _ in 0..2 {
        clock.time += 0.5;
        let _ = capture_default(ctx, clock, size, view, doc, options);
    }
    for step in 0..3 {
        let cap = capture_default(ctx, clock, size, view, doc, options);
        assert!(
            !view.virtual_list.has_pending_scroll(),
            "{label}: idle step {step} armed a pending scroll"
        );
        assert_eq!(
            view.last_frame_offscreen_premeasures(),
            0,
            "{label}: idle step {step} unexpectedly ran offscreen pre-measures"
        );
        assert_eq!(
            cap.repaint_delay,
            Duration::MAX,
            "{label}: idle step {step} unexpectedly requested a repaint ({:?})",
            cap.repaint_delay
        );
    }
}

/// Choose a visible marker block whose top edge sits clearly inside `scroll_rect`
/// so its text galley's top y is measurable even for tall multi-line blocks.
pub(super) fn pick_visible_marker(
    shapes: &[ClippedShape],
    doc: &ConversationDocument,
    scroll_rect: Rect,
) -> (BlockId, String, f32) {
    for block in &doc.blocks {
        let tag = marker(block.id.line());
        if let Some(rect) = find_text_rect(shapes, &tag)
            && rect.min.y >= scroll_rect.min.y + 8.0
            && rect.min.y <= scroll_rect.max.y - 32.0
        {
            return (block.id, tag, rect.min.y);
        }
    }
    panic!("no visible marker block found inside {scroll_rect:?}");
}
