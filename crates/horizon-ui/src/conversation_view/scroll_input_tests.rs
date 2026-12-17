//! Regression tests for conversation scroll input: smooth touchpad deltas,
//! single-notch wheel steps, streaming-revision anchoring, zoomed canvas
//! transforms, nested horizontal code scroll areas, and non-overlapping
//! Jump-to-live layout.

mod tail;

use egui::emath::TSTransform;
use egui::{
    Align, Context, Event, Layout, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, Rect, TouchDeviceId,
    TouchId, TouchPhase, UiBuilder, Vec2, pos2,
};
use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Node};

use crate::test_egui::DiscardTextures as _;

use super::tests::plain;
use super::{ConversationView, ConversationViewOptions};

fn make_long_doc(start_line: u64, count: u64, revision: u64) -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
    for i in 0..count {
        let line = start_line + i * 2;
        let body = if i % 2 == 0 {
            BlockBody::Person(vec![Node::Paragraph(vec![plain(&format!(
                "Inspect tide-pool station {line} readings and harbor logs."
            ))])])
        } else {
            BlockBody::Agent(vec![Node::Paragraph(vec![plain(&format!(
                "Station {line} telemetry is nominal across both pressure transducers with steady water depth."
            ))])])
        };
        builder
            .push_block(Block {
                id: BlockId::new(line),
                body,
            })
            .expect("valid block");
    }
    builder.build()
}

fn run_frame(
    ctx: &Context,
    size: Vec2,
    events: Vec<Event>,
    predicted_dt: f32,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    options: ConversationViewOptions,
) -> Vec<egui::epaint::ClippedShape> {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        predicted_dt,
        events,
        ..Default::default()
    };
    let output = ctx
        .run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = view.show(ui, doc, options);
            });
        })
        .discard_textures();
    output.shapes
}

fn wheel_event(unit: MouseWheelUnit, delta_y: f32, source: MouseWheelSource) -> Event {
    wheel_event_with(unit, Vec2::new(0.0, delta_y), source, Modifiers::NONE)
}

fn wheel_event_with(unit: MouseWheelUnit, delta: Vec2, source: MouseWheelSource, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        source,
        unit,
        delta,
        phase: TouchPhase::Move,
        modifiers,
    }
}

fn make_wide_code_doc(count: u64, revision: u64) -> ConversationDocument {
    let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
    for i in 0..count {
        let wide_code = format!(
            "fn compute_tidal_harmonic_correction_for_coastal_station_{i:03}(samples: &[f64], baseline_offset_mm: f64, temperature_c: f64) -> f64 {{\n    samples.iter().sum::<f64>() + baseline_offset_mm - temperature_c\n}}"
        );
        builder
            .push_block(Block {
                id: BlockId::new(i * 4 + 1),
                body: BlockBody::Agent(vec![Node::Code {
                    language: Some("rust".to_owned()),
                    text: wide_code,
                    tokens: Vec::new(),
                }]),
            })
            .expect("valid code block");
    }
    builder.build()
}

#[test]
fn small_touchpad_smooth_deltas_release_follow_tail_monotonically() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(101);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    assert!(view.is_following_tail());
    let bottom_y = view.scroll_offset_y();
    assert!(bottom_y > 200.0);

    let center = view.last_layout().scroll_rect.center();
    let mut prev_y = bottom_y;
    for step in 0..10 {
        // 5 pt per frame is well below tail_threshold (16 pt), so it must still release
        // follow_tail on step 0 and never snap back to bottom.
        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event(MouseWheelUnit::Point, 5.0, MouseWheelSource::Trackpad),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        assert!(
            !view.is_following_tail(),
            "follow_tail must turn off on small touchpad step {step}"
        );
        let cur_y = view.scroll_offset_y();
        assert!(
            cur_y < prev_y,
            "scroll offset must decrease monotonically on step {step}: prev={prev_y}, cur={cur_y}"
        );
        prev_y = cur_y;
    }

    // Idle frames must NOT snap back to bottom.
    for _ in 0..5 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        assert!(!view.is_following_tail());
        assert!((view.scroll_offset_y() - prev_y).abs() <= 0.5);
    }
}

#[test]
fn single_eased_wheel_notch_at_high_refresh_does_not_snap_back() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(102);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 120.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    // Send a single MouseWheel Line notch at 120 Hz where frame-1 eased motion < tail_threshold.
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Line, 1.0, MouseWheelSource::Unknown),
        ],
        1.0 / 120.0,
        &mut view,
        &doc,
        options,
    );
    assert!(!view.is_following_tail());

    for _ in 0..15 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 120.0, &mut view, &doc, options);
    }
    assert!(!view.is_following_tail());
    assert!(
        view.scroll_offset_y() < bottom_y - 10.0,
        "single wheel notch must stay scrolled up: bottom={bottom_y}, got={}",
        view.scroll_offset_y()
    );
}

#[test]
fn wheel_up_during_streaming_and_sliding_window_keeps_anchor_pinned() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let mut start_line = 1u64;
    let count = 60u64;
    let mut revision = 1u64;
    let mut doc = make_long_doc(start_line, count, revision);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(103);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    assert!(view.is_following_tail());
    let center = view.last_layout().scroll_rect.center();

    // Deliver a new streaming revision AND an upward wheel event on the exact same frame.
    revision += 1;
    start_line += 2;
    doc = make_long_doc(start_line, count, revision);
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Point, 180.0, MouseWheelSource::Trackpad),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    // Let egui's wheel easing finish before capturing the stationary anchor.
    for _ in 0..15 {
        let prev_y = view.scroll_offset_y();
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        if (view.scroll_offset_y() - prev_y).abs() < 0.05 {
            break;
        }
    }
    assert!(!view.is_following_tail());

    // Capture the visible anchor block and its screen-relative Y before sliding-window revisions.
    let initial_offset = view.scroll_offset_y();
    let anchor_slot = view
        .virtual_list
        .slots()
        .iter()
        .find(|slot| slot.y_start + slot.height > initial_offset)
        .copied()
        .expect("visible anchor slot");
    let anchor_screen_y = anchor_slot.y_start - initial_offset;

    // Advance the sliding parse window 8 times (evicting 2 top blocks and adding 2 tail blocks each time).
    for _ in 0..8 {
        revision += 1;
        start_line += 4;
        doc = make_long_doc(start_line, count, revision);
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        assert!(!view.is_following_tail());
        let current_slot = view
            .virtual_list
            .slots()
            .iter()
            .find(|slot| slot.id == anchor_slot.id)
            .copied()
            .expect("anchor block still in window");
        let current_screen_y = current_slot.y_start - view.scroll_offset_y();
        assert!(
            (current_screen_y - anchor_screen_y).abs() <= 1.0,
            "anchored block {:?} jumped: expected screen_y={anchor_screen_y}, got={current_screen_y}",
            anchor_slot.id
        );
    }

    // Small upward wheel steps while streaming must remain monotonic.
    let mut prev_y = view.scroll_offset_y();
    for step in 0..4 {
        revision += 1;
        doc = make_long_doc(start_line, count + step + 1, revision);
        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event(MouseWheelUnit::Point, 12.0, MouseWheelSource::Trackpad),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        let cur_y = view.scroll_offset_y();
        assert!(
            cur_y < prev_y,
            "scroll offset must remain monotonic on wheel-up step {step}: prev={prev_y}, cur={cur_y}"
        );
        prev_y = cur_y;
    }
}

#[test]
fn wheel_over_zoomed_canvas_layer_scrolls_transcript() {
    for scale in [0.5_f32, 2.0_f32] {
        let ctx = Context::default();
        let screen_size = Vec2::new(1600.0, 1000.0);
        let panel_size = Vec2::new(600.0, 420.0);
        let transform = TSTransform::from_translation(Vec2::new(120.0, 80.0)) * TSTransform::from_scaling(scale);
        let doc = make_long_doc(1, 50, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(if scale < 1.0 { 104 } else { 105 });

        let run_zoomed = |events: Vec<Event>, view: &mut ConversationView| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen_size)),
                predicted_dt: 1.0 / 60.0,
                events,
                ..Default::default()
            };
            let _ = ctx
                .run_ui(input, |ui| {
                    egui::Area::new(egui::Id::unique(("zoomed_conv_test", scale.to_bits())))
                        .fixed_pos(Pos2::ZERO)
                        .show(ui.ctx(), |ui| {
                            ui.ctx().set_transform_layer(ui.layer_id(), transform);
                            let rect = Rect::from_min_size(Pos2::ZERO, panel_size);
                            let _ = ui.scope_builder(
                                UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)),
                                |ui| view.show(ui, &doc, options),
                            );
                        });
                })
                .discard_textures();
        };

        for _ in 0..3 {
            run_zoomed(Vec::new(), &mut view);
        }
        assert!(view.is_following_tail(), "scale={scale}");
        let bottom_y = view.scroll_offset_y();

        // Pointer in global screen coordinates mapped into the transformed panel center.
        let global_center = transform * pos2(panel_size.x * 0.5, panel_size.y * 0.5);
        run_zoomed(
            vec![
                Event::PointerMoved(global_center),
                wheel_event(MouseWheelUnit::Point, 40.0, MouseWheelSource::Trackpad),
            ],
            &mut view,
        );
        run_zoomed(Vec::new(), &mut view);

        assert!(!view.is_following_tail(), "scale={scale} must release follow_tail");
        assert!(
            view.scroll_offset_y() < bottom_y - 5.0,
            "scale={scale} must scroll up: bottom={bottom_y}, got={}",
            view.scroll_offset_y()
        );
    }
}

#[test]
fn vertical_wheel_over_nested_code_block_scrolls_transcript() {
    let ctx = Context::default();
    let size = Vec2::new(620.0, 360.0);
    let doc = make_wide_code_doc(25, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(106);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Point, 80.0, MouseWheelSource::Trackpad),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

    assert!(!view.is_following_tail());
    assert!(
        view.scroll_offset_y() < bottom_y - 20.0,
        "vertical wheel over horizontal code block must scroll transcript: bottom={bottom_y}, got={}",
        view.scroll_offset_y()
    );
}

#[test]
fn jump_to_live_strip_never_overlaps_scroll_rect() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(107);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let center = view.last_layout().scroll_rect.center();
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Point, 160.0, MouseWheelSource::Trackpad),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

    let layout = view.last_layout();
    let jump_rect = layout.jump_to_live_rect.expect("Jump to live pill must appear");
    assert!(
        jump_rect.min.y >= layout.scroll_rect.max.y,
        "Jump to live pill ({jump_rect:?}) must sit strictly below scroll_rect ({:?}) so no text shows through",
        layout.scroll_rect
    );
}

#[test]
fn shift_wheel_at_tail_keeps_follow_tail() {
    for (idx, (unit, delta)) in [
        (MouseWheelUnit::Line, Vec2::new(0.0, 1.0)),
        (MouseWheelUnit::Point, Vec2::new(0.0, 24.0)),
        (MouseWheelUnit::Page, Vec2::new(0.0, 1.0)),
    ]
    .into_iter()
    .enumerate()
    {
        let ctx = Context::default();
        let size = Vec2::new(760.0, 420.0);
        let doc = make_long_doc(1, 50, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(200 + idx as u64);

        for _ in 0..3 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        assert!(view.is_following_tail());
        let bottom_y = view.scroll_offset_y();
        let center = view.last_layout().scroll_rect.center();

        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event_with(unit, delta, MouseWheelSource::Unknown, Modifiers::SHIFT),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        for _ in 0..5 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }

        assert!(
            view.is_following_tail(),
            "Shift+wheel ({unit:?}) is horizontal and must keep follow_tail enabled"
        );
        assert!(
            (view.scroll_offset_y() - bottom_y).abs() <= 0.5,
            "Shift+wheel ({unit:?}) must not move transcript vertically: bottom={bottom_y}, got={}",
            view.scroll_offset_y()
        );
    }
}

#[test]
fn horizontal_dominant_diagonal_and_pure_horizontal_touchpad_keep_follow_tail() {
    for (idx, delta) in [
        Vec2::new(-30.0, 4.0),
        Vec2::new(30.0, 4.0),
        Vec2::new(-10.0, 10.0),
        Vec2::new(-40.0, 0.0),
        Vec2::new(40.0, 0.0),
    ]
    .into_iter()
    .enumerate()
    {
        let ctx = Context::default();
        let size = Vec2::new(760.0, 420.0);
        let doc = make_long_doc(1, 50, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(210 + idx as u64);

        for _ in 0..3 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        assert!(view.is_following_tail());
        let bottom_y = view.scroll_offset_y();
        let center = view.last_layout().scroll_rect.center();

        for _ in 0..4 {
            run_frame(
                &ctx,
                size,
                vec![
                    Event::PointerMoved(center),
                    wheel_event_with(
                        MouseWheelUnit::Point,
                        delta,
                        MouseWheelSource::Trackpad,
                        Modifiers::NONE,
                    ),
                ],
                1.0 / 60.0,
                &mut view,
                &doc,
                options,
            );
        }
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

        assert!(
            view.is_following_tail(),
            "horizontal/diagonal touchpad delta {delta:?} must keep follow_tail enabled"
        );
        assert!(
            (view.scroll_offset_y() - bottom_y).abs() <= 0.5,
            "horizontal/diagonal touchpad delta {delta:?} must not drift vertically: bottom={bottom_y}, got={}",
            view.scroll_offset_y()
        );
    }
}

#[test]
fn vertical_dominant_diagonal_touchpad_releases_follow_tail() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(220);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event_with(
                MouseWheelUnit::Point,
                Vec2::new(-4.0, 30.0),
                MouseWheelSource::Trackpad,
                Modifiers::NONE,
            ),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    for _ in 0..5 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }

    assert!(!view.is_following_tail());
    assert!(view.scroll_offset_y() < bottom_y - 10.0);
}

#[test]
fn downward_wheel_at_tail_keeps_follow_tail() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(221);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Line, -2.0, MouseWheelSource::Unknown),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

    assert!(view.is_following_tail());
    assert!((view.scroll_offset_y() - bottom_y).abs() <= 0.5);
}

#[test]
fn page_unit_upward_wheel_releases_follow_tail() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(222);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Page, 1.0, MouseWheelSource::Unknown),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    assert!(!view.is_following_tail());

    for _ in 0..10 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    assert!(!view.is_following_tail());
    assert!(
        view.scroll_offset_y() < bottom_y - 100.0,
        "Page wheel must scroll transcript up substantially: bottom={bottom_y}, got={}",
        view.scroll_offset_y()
    );
}

#[test]
fn alt_wheel_remapped_to_vertical_releases_follow_tail() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(223);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    // egui maps Alt + horizontal wheel to vertical scroll (`vec2(0.0, delta.x + delta.y)`).
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event_with(
                MouseWheelUnit::Line,
                Vec2::new(1.0, 0.0),
                MouseWheelSource::Unknown,
                Modifiers::ALT,
            ),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    for _ in 0..10 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }

    assert!(!view.is_following_tail());
    assert!(view.scroll_offset_y() < bottom_y - 10.0);
}

#[test]
fn zoom_modifier_wheel_at_tail_keeps_follow_tail() {
    for (idx, modifiers) in [Modifiers::CTRL, Modifiers::COMMAND, Modifiers::MAC_CMD]
        .into_iter()
        .enumerate()
    {
        let ctx = Context::default();
        let size = Vec2::new(760.0, 420.0);
        let doc = make_long_doc(1, 50, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(230 + idx as u64);

        for _ in 0..6 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        let bottom_y = view.scroll_offset_y();
        let center = view.last_layout().scroll_rect.center();

        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event_with(
                    MouseWheelUnit::Line,
                    Vec2::new(0.0, 2.0),
                    MouseWheelSource::Unknown,
                    modifiers,
                ),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

        assert!(
            view.is_following_tail(),
            "zoom modifier {modifiers:?} + wheel must keep follow_tail enabled"
        );
        assert!((view.scroll_offset_y() - bottom_y).abs() <= 0.5);
    }
}

#[test]
fn touch_event_at_tail_keeps_follow_tail() {
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(240);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    run_frame(
        &ctx,
        size,
        vec![
            Event::Touch {
                device_id: TouchDeviceId(1),
                id: TouchId(1),
                phase: TouchPhase::Start,
                pos: center,
                force: None,
            },
            Event::Touch {
                device_id: TouchDeviceId(1),
                id: TouchId(1),
                phase: TouchPhase::Move,
                pos: pos2(center.x, center.y + 40.0),
                force: None,
            },
            Event::Touch {
                device_id: TouchDeviceId(1),
                id: TouchId(1),
                phase: TouchPhase::End,
                pos: pos2(center.x, center.y + 40.0),
                force: None,
            },
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );

    assert!(view.is_following_tail());
    assert!((view.scroll_offset_y() - bottom_y).abs() <= 0.5);
}

#[test]
fn nested_wide_code_block_horizontal_wheel_keeps_follow_tail() {
    // Shift+wheel, pure horizontal, and horizontal-dominant diagonal over a wide code block
    // that can still scroll sideways must keep follow_tail enabled.
    for (idx, (unit, delta, modifiers, source)) in [
        (
            MouseWheelUnit::Line,
            Vec2::new(0.0, -1.0),
            Modifiers::SHIFT,
            MouseWheelSource::Unknown,
        ),
        (
            MouseWheelUnit::Line,
            Vec2::new(0.0, 1.0),
            Modifiers::SHIFT,
            MouseWheelSource::Unknown,
        ),
        (
            MouseWheelUnit::Point,
            Vec2::new(-40.0, 0.0),
            Modifiers::NONE,
            MouseWheelSource::Trackpad,
        ),
        (
            MouseWheelUnit::Point,
            Vec2::new(-30.0, 4.0),
            Modifiers::NONE,
            MouseWheelSource::Trackpad,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let ctx = Context::default();
        let size = Vec2::new(620.0, 360.0);
        let doc = make_wide_code_doc(25, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(250 + idx as u64);

        for _ in 0..6 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        let bottom_y = view.scroll_offset_y();
        let center = view.last_layout().scroll_rect.center();

        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event_with(unit, delta, source, modifiers),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        for _ in 0..5 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }

        assert!(
            view.is_following_tail(),
            "case {idx} over wide code block must keep follow_tail enabled"
        );
        assert!(
            view.scroll_offset_y() >= bottom_y - 0.5,
            "case {idx} over wide code block must not move upward: bottom={bottom_y}, got={}",
            view.scroll_offset_y()
        );
    }
}

#[test]
fn nested_wide_code_block_consumed_vertical_wheel_keeps_follow_tail() {
    // When egui's `always_scroll_the_only_direction` is enabled, the nested horizontal
    // code block consumes vertical wheel directly (`smooth_scroll_delta = Vec2::ZERO`);
    // the transcript does not move vertically and follow_tail must stay enabled.
    let ctx = Context::default();
    ctx.global_style_mut(|style| {
        style.always_scroll_the_only_direction = true;
    });
    let size = Vec2::new(620.0, 360.0);
    let doc = make_wide_code_doc(25, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(260);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    let bottom_y = view.scroll_offset_y();
    let center = view.last_layout().scroll_rect.center();

    // First scroll sideways to the right (negative delta) so the code block has horizontal room
    // to scroll back left on a positive vertical delta.
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event_with(
                MouseWheelUnit::Point,
                Vec2::new(-80.0, 0.0),
                MouseWheelSource::Trackpad,
                Modifiers::NONE,
            ),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    assert!(view.is_following_tail());

    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event_with(
                MouseWheelUnit::Point,
                Vec2::new(0.0, 30.0),
                MouseWheelSource::Trackpad,
                Modifiers::NONE,
            ),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);

    assert!(
        view.is_following_tail(),
        "vertical wheel consumed by nested horizontal code block must keep follow_tail enabled"
    );
    assert!(
        view.scroll_offset_y() >= bottom_y - 0.5,
        "transcript must not move upward when nested code block consumed the wheel: bottom={bottom_y}, got={}",
        view.scroll_offset_y()
    );
}

#[test]
fn upward_wheel_when_content_fits_or_already_at_top_does_not_release_or_move() {
    // 1. Content fits in viewport: upward wheel (Point, Line, Page) must keep follow_tail on.
    for (idx, (unit, delta_y)) in [
        (MouseWheelUnit::Point, 40.0),
        (MouseWheelUnit::Line, 1.0),
        (MouseWheelUnit::Page, 1.0),
    ]
    .into_iter()
    .enumerate()
    {
        let ctx = Context::default();
        let size = Vec2::new(760.0, 420.0);
        let doc = make_long_doc(1, 2, 1);
        let options = ConversationViewOptions::default();
        let mut view = ConversationView::new(270 + idx as u64);

        for _ in 0..3 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        assert!(view.is_following_tail());
        assert!(view.scroll_offset_y() <= 0.5);
        let center = view.last_layout().scroll_rect.center();

        run_frame(
            &ctx,
            size,
            vec![
                Event::PointerMoved(center),
                wheel_event(unit, delta_y, MouseWheelSource::Unknown),
            ],
            1.0 / 60.0,
            &mut view,
            &doc,
            options,
        );
        assert!(
            view.is_following_tail(),
            "upward wheel ({unit:?}) when content fits must keep follow_tail enabled"
        );
        assert!(view.last_layout().jump_to_live_rect.is_none());
    }

    // 2. Overflowing content already scrolled to the top: upward wheel stays pinned at 0.0.
    let ctx = Context::default();
    let size = Vec2::new(760.0, 420.0);
    let doc = make_long_doc(1, 50, 1);
    let options = ConversationViewOptions::default();
    let mut view = ConversationView::new(280);

    for _ in 0..3 {
        run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    }
    view.set_scroll_offset_y(0.0);
    run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
    assert!(!view.is_following_tail());
    assert!(view.scroll_offset_y() <= 0.5);

    let center = view.last_layout().scroll_rect.center();
    run_frame(
        &ctx,
        size,
        vec![
            Event::PointerMoved(center),
            wheel_event(MouseWheelUnit::Point, 40.0, MouseWheelSource::Trackpad),
        ],
        1.0 / 60.0,
        &mut view,
        &doc,
        options,
    );
    assert!(!view.is_following_tail());
    assert!(view.scroll_offset_y() <= 0.5);
}
