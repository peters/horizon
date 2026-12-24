//! The copy button of a code block tells that it copied, and then stops.

use std::time::Duration;

use super::*;

const SIZE: Vec2 = Vec2::new(800.0, 600.0);

struct Copy {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
}

struct CopyFrame {
    shapes: Vec<ClippedShape>,
    copied: bool,
    /// Time to the next frame that the view asks for.
    next: Duration,
}

impl CopyFrame {
    fn labels(&self) -> Vec<(String, Rect)> {
        fn collect(shape: &Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(text) if ["Copy", "Copied"].contains(&text.galley.text()) => {
                    out.push((text.galley.text().to_owned(), shape.visual_bounding_rect()));
                }
                Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &self.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    fn words(&self) -> Vec<String> {
        self.labels().into_iter().map(|(text, _)| text).collect()
    }
}

impl Copy {
    fn new() -> Self {
        let code = |text: &str| Node::Code {
            language: Some("rust".to_owned()),
            text: text.to_owned(),
            tokens: Vec::new(),
        };
        Self {
            ctx: test_ctx(),
            view: ConversationView::new(142),
            doc: doc_with_blocks(vec![Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(vec![code("let tide = 1;"), code("let gauge = 2;")]),
            }]),
        }
    }

    fn frame(&mut self, time: f64, events: Vec<Event>) -> CopyFrame {
        let mut output = ConversationViewOutput::default();
        let full = self
            .ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                    time: Some(time),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        output = self.view.show(ui, &self.doc, ConversationViewOptions::default());
                    });
                },
            )
            .discard_textures();
        CopyFrame {
            shapes: full.shapes,
            copied: output
                .actions
                .iter()
                .any(|action| matches!(action, ConversationAction::CopyCode { .. })),
            next: full.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        }
    }

    fn click(&mut self, time: f64, pos: Pos2) -> CopyFrame {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = self.frame(time, vec![Event::PointerMoved(pos), button(true)]);
        self.frame(time, vec![button(false)])
    }
}

#[test]
fn copy_button_shows_copied_for_a_short_time_and_keeps_its_place() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut test = Copy::new();
    let mut before = test.frame(0.0, Vec::new());
    for step in 1..40 {
        before = test.frame(f64::from(step) * 0.05, Vec::new());
    }
    let labels = before.labels();
    assert_eq!(before.words(), ["Copy", "Copy"]);
    assert_eq!(before.next, Duration::MAX, "control: the view is still");

    assert!(
        test.click(3.0, labels[0].1.center()).copied,
        "control: the click copies"
    );
    let after = test.frame(3.0, Vec::new());
    assert_eq!(after.words(), ["Copied", "Copy"], "only the block that was copied");
    for (old, new) in labels.iter().zip(after.labels()) {
        assert!((old.1.min.x - new.1.min.x).abs() < 0.01, "the button moved");
    }

    // The pointer stays still, so the view asks for one frame, at the end.
    let _ = test.frame(3.6, Vec::new());
    let waiting = test.frame(3.7, Vec::new());
    assert_eq!(waiting.words(), ["Copied", "Copy"]);
    assert!(
        waiting.next > Duration::from_millis(500) && waiting.next < Duration::from_secs(1),
        "next frame in {:?}",
        waiting.next
    );
    let _ = test.frame(4.6, Vec::new());
    let done = test.frame(4.7, Vec::new());
    assert_eq!(done.words(), ["Copy", "Copy"]);
    assert_eq!(done.next, Duration::MAX, "nothing more to paint");
}
