use std::sync::Arc;

use egui::{Context, Event, Galley, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, pos2};
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Inline, Node,
};

use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

use super::tests::{linked, plain, test_ctx};
use super::{ConversationAction, ConversationView, ConversationViewOptions};

const URL: &str = "https://example.org/orchard/fresh-apples-and-pears";
const SCREEN: Vec2 = Vec2::new(1280.0, 900.0);

struct SelectionHarness {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
    actions: Vec<ConversationAction>,
}

impl SelectionHarness {
    fn new(inlines: Vec<Inline>) -> Self {
        let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
        builder
            .push_block(Block {
                id: BlockId::new(1),
                body: BlockBody::Person(vec![Node::Paragraph(inlines)]),
            })
            .expect("block within limits");
        Self {
            ctx: test_ctx(),
            view: ConversationView::new(7),
            doc: builder.build(),
            actions: Vec::new(),
        }
    }

    /// Run one frame; return the copied text and the painted prompt galley with its position.
    fn frame(&mut self, events: Vec<Event>) -> (String, Option<(Pos2, Arc<Galley>)>) {
        let full = self
            .ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let output = self.view.show(ui, &self.doc, ConversationViewOptions::default());
                        self.actions.extend(output.actions);
                    });
                },
            )
            .discard_textures();
        let copied = full
            .platform_output
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        (copied, painted_prompt(&full.shapes))
    }
}

fn painted_prompt(shapes: &[egui::epaint::ClippedShape]) -> Option<(Pos2, Arc<Galley>)> {
    fn visit(shape: &egui::Shape) -> Option<(Pos2, Arc<Galley>)> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text.contains("fresh-apples") => {
                Some((text.pos, Arc::clone(&text.galley)))
            }
            egui::Shape::Vec(children) => children.iter().find_map(visit),
            _ => None,
        }
    }
    shapes.iter().find_map(|clipped| visit(&clipped.shape))
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// Drag from the first glyph over the left half of the last glyph to a point right
/// of the last glyph, still inside the bubble padding, then copy.
fn copy_after_past_end_drag(inlines: Vec<Inline>) -> String {
    let mut harness = SelectionHarness::new(inlines);
    let _ = harness.frame(Vec::new());
    let (_, painted) = harness.frame(Vec::new());
    let (galley_pos, galley) = painted.expect("painted person prompt");
    assert_eq!(galley.rows.len(), 1, "the prompt must fit on one line");
    let row = &galley.rows[0];
    let last = row.glyphs.last().expect("last glyph");
    let y = galley_pos.y + row.pos.y + row.size.y * 0.5;
    let start = pos2(galley_pos.x + row.pos.x + 1.0, y);
    let on_last_glyph = pos2(galley_pos.x + row.pos.x + last.pos.x + 1.0, y);

    // Outside the hit radius of a label that ends at the last glyph, but still
    // inside the right padding of the bubble. The painted galley can be wider
    // than its text, so measure the last glyph.
    let text_right = galley_pos.x + row.pos.x + last.pos.x + last.advance_width;
    let interact_radius = harness.ctx.global_style().interaction.interact_radius;
    let past_end = pos2(text_right + interact_radius + 3.0, y);

    let _ = harness.frame(vec![Event::PointerMoved(start), button(start, true)]);
    let _ = harness.frame(vec![Event::PointerMoved(on_last_glyph)]);
    let _ = harness.frame(vec![Event::PointerMoved(past_end)]);
    let _ = harness.frame(vec![button(past_end, false)]);
    let copied = harness.frame(vec![Event::Copy]).0;
    assert!(harness.actions.is_empty(), "a drag must not open the link");
    copied
}

#[test]
fn past_end_drag_in_one_line_person_block_copies_the_full_text() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let cases: [(&str, String, Vec<Inline>); 5] = [
        (
            "link at the end",
            format!("See {URL}"),
            vec![plain("See "), linked(URL, URL)],
        ),
        (
            "link in the middle",
            format!("See {URL} now"),
            vec![plain("See "), linked(URL, URL), plain(" now")],
        ),
        (
            "link at the start",
            format!("{URL} to read"),
            vec![linked(URL, URL), plain(" to read")],
        ),
        (
            "multibyte text around the link",
            format!("Se på {URL} nå"),
            vec![plain("Se på "), linked(URL, URL), plain(" nå")],
        ),
        ("no link", format!("See {URL}"), vec![plain(&format!("See {URL}"))]),
    ];
    for (case, text, inlines) in cases {
        assert_eq!(copy_after_past_end_drag(inlines), text, "{case}");
    }
}

#[test]
fn the_padding_after_a_link_is_selectable_but_never_opens_it() {
    let _guard = with_theme(ResolvedTheme::Dark);
    for prefix in ["See ", "På første linje\nSe "] {
        let mut harness = SelectionHarness::new(vec![plain(prefix), linked(URL, URL)]);
        let _ = harness.frame(Vec::new());
        let (_, painted) = harness.frame(Vec::new());
        let (origin, galley) = painted.expect("painted prompt");
        let row = galley.rows.last().expect("last row");
        let glyph = row.glyphs.last().expect("last linked glyph");
        let y = origin.y + row.pos.y + row.size.y * 0.5;
        let x = origin.x + row.pos.x + glyph.pos.x;
        let padding = pos2(x + glyph.advance_width + 4.0, y);
        let link = pos2(x + glyph.advance_width * 0.5, y);
        for at in [padding, link] {
            let _ = harness.frame(vec![Event::PointerMoved(at)]);
            let _ = harness.frame(vec![button(at, true)]);
            let _ = harness.frame(vec![button(at, false)]);
            if at == padding {
                assert!(harness.actions.is_empty(), "no action on padding");
            }
        }
        assert_eq!(harness.actions, [ConversationAction::LinkClicked(URL.to_owned())]);
    }
}
