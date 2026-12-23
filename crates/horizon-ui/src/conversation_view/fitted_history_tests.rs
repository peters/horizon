//! A fitting transcript needs an explicit upward gesture to load older messages.

use egui::{Context, Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, Rect, TouchPhase, Vec2};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Node};

use crate::test_egui::DiscardTextures as _;
use crate::theme::ResolvedTheme;

use super::anchor_tests::{SteppedClock, assert_idle_zero_repaints, capture_default, find_text_rect};
use super::style::ConversationMetrics;
use super::tests::find_painted_galley;
use super::{ConversationView, ConversationViewOptions, ConversationViewOutput, HistoryExtentInput};

struct FittingPanel {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
    code: Rect,
    options: ConversationViewOptions,
}

impl FittingPanel {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.global_style_mut(|style| style.always_scroll_the_only_direction = true);
        let mut builder = ConversationDocumentBuilder::new(1).has_conversation_form(true);
        builder
            .push_block(Block {
                id: BlockId::new(20),
                body: BlockBody::Agent(vec![Node::Code {
                    language: None,
                    text: "wide column ".repeat(24),
                    tokens: Vec::new(),
                }]),
            })
            .expect("code block");
        let mut panel = Self {
            ctx,
            view: ConversationView::new(117),
            doc: builder.build(),
            code: Rect::NOTHING,
            options: ConversationViewOptions {
                history_paging_supported: true,
                history: HistoryExtentInput {
                    loaded_rows: 10,
                    unloaded_older_rows: 1,
                    has_more_above: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        for _ in 0..4 {
            let frame = panel.step(Vec::new());
            assert!(frame.is_at_bottom && !frame.request_older_history);
        }
        let layout = panel.view.last_layout();
        assert!(layout.loading_row_rect.is_some() && layout.actual_content_height < layout.scroll_rect.height());
        panel
    }

    fn step(&mut self, events: Vec<Event>) -> ConversationViewOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(620.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut frame = ConversationViewOutput::default();
        let output = self
            .ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    frame = self.view.show(ui, &self.doc, self.options);
                });
            })
            .discard_textures();
        self.code = find_text_rect(&output.shapes, "wide column").expect("visible code");
        frame
    }

    fn wheel(&mut self, point: Pos2, delta: Vec2) -> ConversationViewOutput {
        self.step(vec![
            Event::PointerMoved(point),
            Event::MouseWheel {
                source: MouseWheelSource::Trackpad,
                unit: MouseWheelUnit::Point,
                delta,
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ])
    }
}

#[test]
fn nested_and_sideways_scroll_do_not_request_a_fitting_page() {
    let mut panel = FittingPanel::new();
    let code = panel.code.intersect(panel.view.last_scroll_rect()).center();
    let outside = panel.view.last_scroll_rect().center();
    for delta in [Vec2::new(-6.0, 2.0), Vec2::new(0.0, -4.0)] {
        let frame = panel.wheel(outside, delta);
        assert!(frame.is_at_bottom && !frame.request_older_history);
    }
    let initial = panel.code.left();
    let across = panel.wheel(code, Vec2::new(-6.0, 0.0));
    assert!(across.is_at_bottom && !across.request_older_history);
    panel.step(Vec::new());
    let shifted = panel.code.left();
    assert!(shifted < initial);
    let nested = panel.wheel(code, Vec2::new(0.0, 4.0));
    assert!(nested.is_at_bottom && !nested.request_older_history);
    panel.step(Vec::new());
    assert!(panel.code.left() > shifted);
    let frame = panel.wheel(outside, Vec2::new(0.0, 4.0));
    assert!(!frame.is_at_bottom && frame.request_older_history);
}

#[test]
fn one_upward_scroll_waits_for_the_page_but_an_explicit_jump_ends_the_wait() {
    for instant in [false, true] {
        let mut panel = FittingPanel::new();
        let point = panel.view.last_scroll_rect().center();
        let frame = panel.wheel(point, Vec2::new(0.0, 4.0));
        assert!(!frame.is_at_bottom && frame.request_older_history);
        panel.options.history.loading_older = true;
        for _ in 0..5 {
            let waiting = panel.step(Vec::new());
            assert!(!waiting.is_at_bottom && !waiting.request_older_history);
        }
        if instant {
            panel.view.jump_to_latest();
        } else {
            panel.view.animate_to_latest();
        }
        for _ in 0..20 {
            let jumping = panel.step(Vec::new());
            assert!(!jumping.request_older_history);
        }
        assert!(panel.view.is_following_tail());
        panel.options.history.loading_older = false;
        let idle = panel.step(Vec::new());
        assert!(idle.is_at_bottom && !idle.request_older_history);
    }
}

#[test]
fn fitting_page_distinguishes_available_and_pending_without_moving_the_reply() {
    let mut panel = FittingPanel::new();
    panel.ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let mut clock = SteppedClock::new();
    let full = ("Scroll up for earlier messages", "Loading earlier messages…");
    let short = ("Scroll up", "Loading…");
    for (width, zoom, (available, loading)) in [
        (620.0, 1.0, full),
        (180.0, 1.0, short),
        (320.0, 4.0, short),
        (620.0, 1.0, full),
    ] {
        let size = Vec2::new(width, 800.0);
        let mut opts = panel.options;
        opts.zoom = zoom;
        let mut capture = |opts| capture_default(&panel.ctx, &mut clock, size, &mut panel.view, &panel.doc, opts);
        for _ in 0..4 {
            capture(opts);
        }
        let idle = capture(opts);
        assert!(idle.output.is_at_bottom && !idle.output.request_older_history);
        let position = find_text_rect(&idle.shapes, "wide column").expect("reply").top();
        for (pending, expected, absent) in [
            (false, available, "Loading"),
            (true, loading, "Scroll up"),
            (false, available, "Loading"),
        ] {
            opts.history.loading_older = pending;
            let frame = capture(opts);
            let galley = find_painted_galley(&frame.shapes, expected).expect("top row");
            assert_eq!(galley.job.text, expected);
            assert!(!galley.elided, "clipped status at {width} pt, zoom {zoom}");
            assert!(find_text_rect(&frame.shapes, absent).is_none());
            assert!(!frame.output.request_older_history);
            let reply = find_text_rect(&frame.shapes, "wide column").expect("reply");
            assert!(find_text_rect(&frame.shapes, expected).expect("status").bottom() <= reply.top());
            assert_eq!(reply.top().to_bits(), position.to_bits());
        }
        assert_idle_zero_repaints(
            &panel.ctx,
            &mut clock,
            size,
            &mut panel.view,
            &panel.doc,
            opts,
            "available",
        );
    }
}

#[test]
fn history_start_fits_the_top_padding_without_moving_the_reply() {
    use super::HistoryStart::{Proven, RetainedScreen, RowsDropped, Unknown};

    let mut panel = FittingPanel::new();
    panel.ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let mut clock = SteppedClock::new();
    for (width, zoom, scale) in [
        (620.0, 1.0, 1.0),
        (320.0, 2.0, 1.0),
        (320.0, 2.0, 0.5),
        (320.0, 2.0, 2.0),
        (320.0, 4.0, 1.0),
        (180.0, 1.0, 1.0),
        (620.0, 1.0, 1.0),
    ] {
        panel.ctx.set_pixels_per_point(scale);
        let size = Vec2::new(width, 800.0);
        let mut opts = ConversationViewOptions {
            zoom,
            ..Default::default()
        };
        capture_default(&panel.ctx, &mut clock, size, &mut panel.view, &panel.doc, opts);
        let panel_top = panel.view.last_scroll_rect().top();
        let mut capture = |opts| capture_default(&panel.ctx, &mut clock, size, &mut panel.view, &panel.doc, opts);
        for _ in 0..4 {
            capture(opts);
        }
        let baseline = capture(opts);
        let reply = find_text_rect(&baseline.shapes, "wide column").expect("reply");
        let block_gap = ConversationMetrics::for_view(width, zoom, ResolvedTheme::Dark).block_gap;
        opts.history_paging_supported = true;
        for (start, label) in [
            (Proven, "Start of conversation"),
            (Unknown, "No earlier messages"),
            (RowsDropped, "Earlier messages are no longer kept"),
            (
                RetainedScreen { first_new_line: 20 },
                "Earlier messages are no longer kept",
            ),
        ] {
            opts.history_start = start;
            let frame = capture(opts);
            let (clip, text) = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => Some((s.clip_rect, text)),
                    _ => None,
                })
                .expect("complete status");
            let bounds = text.galley.rect.translate(text.pos.to_vec2());
            assert!(!text.galley.elided, "{label} at {width} pt, zoom {zoom}");
            assert!(
                clip.contains_rect(bounds),
                "{label} {bounds:?} outside {clip:?} at {width} pt, zoom {zoom}"
            );
            let gap = reply.top() - bounds.bottom();
            assert!(
                gap >= 8.0 * zoom,
                "{label}: {gap} pt above the text at {width} pt, zoom {zoom}"
            );
            let above = bounds.top() - panel_top;
            assert!(
                above >= block_gap - 0.1,
                "{label}: {above} pt below the top, a block has {block_gap} pt, at {width} pt, zoom {zoom}"
            );
            assert_eq!(find_text_rect(&frame.shapes, "wide column"), Some(reply));
            assert!(!frame.output.request_older_history);
        }
        assert_idle_zero_repaints(
            &panel.ctx,
            &mut clock,
            size,
            &mut panel.view,
            &panel.doc,
            opts,
            "history start",
        );
    }
}
