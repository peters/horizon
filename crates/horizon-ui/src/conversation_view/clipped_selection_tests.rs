//! Selection endpoints use screen coordinates even when the canvas layer moves.

use egui::emath::TSTransform;
use egui::{
    Align, Color32, Context, Event, FontId, Id, Layout, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect,
    Shape, UiBuilder, pos2, vec2,
};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Node};

use super::cache::{CachedTextGalley, LinkSpan};
use super::inline::paint_selectable_galley;
use super::selection;
use super::tests::plain;
use crate::test_egui::DiscardTextures as _;

const TARGET: &str = "https://example.org/tide";
const TEXTS: [(&str, f32); 3] = [("High tide", 502.0), ("First stop.", 585.0), ("Spring", 670.0)];

struct Scene {
    ctx: Context,
    layer: TSTransform,
    clip: Rect,
}

impl Scene {
    fn new(offset: f32, scale: f32, bottom: f32) -> Self {
        Self {
            ctx: Context::default(),
            layer: TSTransform::new(vec2(246.0, offset), scale),
            clip: Rect::from_min_max(pos2(0.0, 284.0), pos2(1300.0, bottom)),
        }
    }

    fn frame(&self, events: Vec<Event>) -> (Vec<String>, Vec<String>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(1350.0, 1000.0))),
            events,
            ..RawInput::default()
        };
        let mut clicked = Vec::new();
        let paragraphs = TEXTS.map(|(text, _)| Node::Paragraph(vec![plain(text)]));
        let block = Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(paragraphs.into()),
        };
        let doc = ConversationDocument::from_parts(true, vec![block], None, 1, Vec::new());
        let full = self
            .ctx
            .run_ui(input, |ui| {
                ui.ctx().set_transform_layer(ui.layer_id(), self.layer);
                let local_clip = self.layer.inverse() * self.clip;
                ui.set_clip_rect(local_clip);
                selection::begin_view(ui, Id::unique("scene"));
                selection::begin_block(ui, BlockId::new(1));
                for (text, y) in TEXTS {
                    let font = FontId::proportional(26.0 / self.layer.scaling);
                    let galley = ui.painter().layout_no_wrap(text.into(), font, Color32::WHITE);
                    let origin = self.layer.inverse() * pos2(328.0, y);
                    let rect = Rect::from_min_size(
                        origin - vec2(0.0, galley.size().y / 2.0),
                        vec2(756.0 / self.layer.scaling, galley.size().y),
                    );
                    let mut label = ui.new_child(
                        UiBuilder::new()
                            .max_rect(rect)
                            .layout(Layout::top_down_justified(Align::Min)),
                    );
                    let cached = CachedTextGalley {
                        galley,
                        links: (text == "First stop.").then(|| {
                            vec![LinkSpan {
                                char_start: 0,
                                char_end: text.len(),
                                url: TARGET.to_owned(),
                                visible_address: false,
                            }]
                            .into()
                        }),
                        inputs: None,
                        chunk_count: 1,
                        parts: None,
                    };
                    let (response, link) = paint_selectable_galley(&mut label, &cached);
                    clicked.extend(link);
                    assert_eq!(label.clip_rect(), local_clip);
                    assert_eq!(response.interact_rect, response.rect.intersect(local_clip));
                }
                selection::finish_block(ui);
                selection::finish_view(ui, |range| horizon_core::copied_text(&doc, range, false, |_| false));
            })
            .discard_textures();
        let mut visible = 0;
        for shape in full.shapes {
            if matches!(shape.shape, Shape::Text(_)) {
                assert_eq!(shape.clip_rect, self.clip);
                visible += 1;
            }
        }
        assert_eq!(visible, 3);
        let copied = full
            .platform_output
            .commands
            .into_iter()
            .filter_map(|command| match command {
                OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .collect();
        (clicked, copied)
    }

    fn drag(&self, start: Pos2, end: Pos2) -> Vec<String> {
        let frame = |events| {
            let (clicked, copied) = self.frame(events);
            assert!(clicked.is_empty(), "a drag must not follow a link");
            copied
        };
        frame(Vec::new());
        frame(Vec::new());
        frame(vec![Event::PointerMoved(start), button(start, true)]);
        for step in 1u8..=4 {
            frame(vec![Event::PointerMoved(start.lerp(end, f32::from(step) / 4.0))]);
        }
        frame(vec![button(end, false)]);
        frame(vec![Event::Copy])
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn drag_stops_on_the_same_visible_line_as_the_canvas_moves() {
    let start = pos2(329.0, 502.0);
    let end = pos2(1078.0, 585.0);
    for (offset, scale) in [
        (0.0, 1.0),
        (134.0, 1.0),
        (135.0, 1.0),
        (136.0, 1.0),
        (187.5, 1.0),
        (-302.0, 1.0),
        (80.0, 2.0),
        (430.0, 0.5),
    ] {
        for [a, b] in [[start, end], [end, start]] {
            let copied = Scene::new(offset, scale, 720.0).drag(a, b);
            assert_eq!(
                copied,
                ["High tide\n\nFirst stop."],
                "offset {offset}, scale {scale}, {a:?} to {b:?}"
            );
        }
    }
}

#[test]
fn a_partly_visible_next_row_keeps_its_paint_and_hit_limits() {
    let scene = Scene::new(100.0, 1.0, 668.0);
    assert_eq!(
        scene.drag(pos2(329.0, 502.0), pos2(1078.0, 585.0)),
        ["High tide\n\nFirst stop."]
    );
    let click = |pos| {
        scene.frame(vec![Event::PointerMoved(pos)]);
        scene.frame(vec![button(pos, true)]);
        scene.frame(vec![button(pos, false)]).0
    };
    assert!(click(pos2(1078.0, 585.0)).is_empty(), "the margin must stay inactive");
    assert_eq!(click(pos2(370.0, 585.0)), [TARGET]);
}
