//! Jump to live owns its strip. A short strip must never cover the last line.

use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

use super::{ConversationView, ConversationViewOptions, FRAME_DT, make_doc, test_ctx};
use crate::conversation_view::chrome::JUMP_TO_LIVE_LABEL;
use crate::test_egui::DiscardTextures as _;

const WIDTH: f32 = 304.0;

struct ShortPanel {
    ctx: Context,
    view: ConversationView,
    doc: horizon_conversation::ConversationDocument,
    options: ConversationViewOptions,
    clock: f64,
}

impl ShortPanel {
    fn new(height: f32, zoom: f32, scale: f32) -> Self {
        let ctx = test_ctx();
        ctx.set_pixels_per_point(scale);
        let mut panel = Self {
            ctx,
            view: ConversationView::new(7189),
            doc: make_doc(80, 1),
            options: ConversationViewOptions {
                zoom,
                ..Default::default()
            },
            clock: 0.0,
        };
        for _ in 0..3 {
            panel.step(height, Vec::new());
        }
        panel.view.set_scroll_offset_y(360.0);
        for _ in 0..3 {
            panel.step(height, Vec::new());
        }
        assert!(!panel.view.is_following_tail());
        panel
    }

    fn step(&mut self, height: f32, events: Vec<Event>) -> Option<Rect> {
        self.clock += FRAME_DT;
        let output = self
            .ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, height))),
                    events,
                    time: Some(self.clock),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        let _ = self.view.show(ui, &self.doc, self.options);
                    });
                },
            )
            .discard_textures();
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == JUMP_TO_LIVE_LABEL => {
                if height > 240.0 {
                    let expected = crate::conversation_view::style::text_layout(WIDTH, self.options.zoom).zoom * 12.0;
                    let actual = t.galley.job.sections[0].format.font_id.size;
                    assert!((actual - expected).abs() <= 0.01, "{actual} vs {expected}");
                }
                Some(Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    }
}

#[test]
fn short_button_contains_the_complete_label_and_stays_below_text() {
    for scale in [1.0, 1.25, 2.0] {
        for stop in horizon_core::ConversationTextSize::STOPS {
            let zoom = horizon_core::ConversationTextSize::from_percent(stop).factor();
            let mut panel = ShortPanel::new(52.0, zoom, scale);
            for height in [52.0, 54.0, 56.0, 58.0, 63.0, 72.0, 81.0, 93.0, 125.0, 290.0] {
                let text = panel.step(height, Vec::new()).expect("complete label");
                let layout = panel.view.last_layout();
                let button = layout.jump_to_live_rect.expect("button");
                let available =
                    Rect::from_min_max(egui::pos2(0.0, layout.scroll_rect.bottom()), egui::pos2(WIDTH, height));
                assert!(
                    available.contains_rect(button),
                    "{scale} {zoom} {height}: {available:?} {button:?}"
                );
                assert!(
                    button.contains_rect(text),
                    "{scale} {zoom} {height}: {text:?} {button:?}"
                );
                assert!(
                    button.height() - text.height() >= 1.0,
                    "{scale} {zoom} {height}: {text:?} {button:?}"
                );
            }
        }
    }
}

#[test]
fn a_strip_too_short_for_a_button_gives_the_whole_height_to_the_result() {
    let mut panel = ShortPanel::new(34.0, 2.0, 1.0);
    for height in [34.0, 19.0, 51.0] {
        assert_eq!(panel.step(height, Vec::new()), None);
        let layout = panel.view.last_layout();
        assert_eq!(layout.jump_to_live_rect, None);
        assert!((layout.scroll_rect.height() - height).abs() <= 0.01);
        assert!(!panel.view.is_following_tail());
    }
    assert!(panel.step(52.0, Vec::new()).is_some());
}

#[test]
fn compact_button_click_returns_to_live() {
    let mut panel = ShortPanel::new(52.0, 2.0, 1.0);
    let point = panel.view.last_jump_to_live_rect().expect("button").center();
    for pressed in [true, false] {
        panel.step(
            52.0,
            vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    for _ in 0..24 {
        panel.step(52.0, Vec::new());
    }
    assert!(panel.view.is_following_tail());
    assert_eq!(panel.view.last_jump_to_live_rect(), None);
}

#[test]
fn wheel_can_return_to_live_without_a_button() {
    let mut panel = ShortPanel::new(34.0, 2.0, 1.0);
    panel.view.jump_to_latest();
    for _ in 0..5 {
        panel.step(34.0, Vec::new());
    }
    assert!(panel.view.is_following_tail());
    let point = panel.view.last_scroll_rect().center();
    let wheel = |amount| {
        vec![
            Event::PointerMoved(point),
            Event::MouseWheel {
                source: egui::MouseWheelSource::Trackpad,
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, amount),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    for _ in 0..8 {
        assert!(panel.step(34.0, wheel(5.0)).is_none());
    }
    assert!(!panel.view.is_following_tail());
    for _ in 0..12 {
        assert!(panel.step(34.0, wheel(-5.0)).is_none());
    }
    assert!(panel.view.is_following_tail());
}

#[test]
fn page_step_uses_the_rendered_message_height_across_the_button_threshold() {
    use crate::conversation_view::{PageScrollDirection, frame_metrics};
    for height in [51.0, 52.0] {
        let mut panel = ShortPanel::new(height, 1.0, 1.0);
        let visible = panel.view.last_scroll_rect().height();
        let metrics = frame_metrics(WIDTH, None, panel.options, crate::theme::current_theme());
        let before = panel.view.scroll_offset_y();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, height));
        assert!(
            panel
                .view
                .scroll_page(PageScrollDirection::Down, rect, &panel.doc, panel.options)
        );
        panel.step(height, Vec::new());
        let delta = panel.view.scroll_offset_y() - before;
        let expected = (visible - metrics.body_line_height).max(1.0);
        assert!(
            (delta - expected).abs() < 0.1,
            "height={height} step={delta}, expected {expected}"
        );
    }
}
