use egui::{Event, MouseWheelSource, MouseWheelUnit, Vec2, pos2};

use super::super::anchor_tests::{find_text_rect, make_doc, make_uniform_blocks, marker};
use super::super::tests::test_ctx;
use super::{ConversationView, ConversationViewOptions, run_frame, wheel_event};

#[test]
fn scroll_down_to_live_keeps_the_last_lines_moving_in_one_direction() {
    let doc = make_doc(make_uniform_blocks(1, 92, 0), 1);
    let tag = marker(89);
    for (width, zoom) in [(496.0, 1.0), (1376.0, 2.0)] {
        let ctx = test_ctx();
        let mut view = ConversationView::new(120);
        let options = ConversationViewOptions {
            zoom,
            ..Default::default()
        };
        let size = Vec2::new(width, 712.0);
        let step = |view: &mut ConversationView, delta: f32| {
            let mut events = vec![Event::PointerMoved(pos2(width * 0.5, 350.0))];
            if delta != 0.0 {
                events.push(wheel_event(MouseWheelUnit::Point, delta, MouseWheelSource::Trackpad));
            }
            let shapes = run_frame(&ctx, size, events, 1.0 / 60.0, view, &doc, options);
            let line = find_text_rect(&shapes, &tag).expect("numbered reply near the end");
            let viewport = view.last_scroll_rect();
            assert!(line.top() >= viewport.top() && line.bottom() <= viewport.bottom());
            line.top()
        };
        for _ in 0..3 {
            run_frame(&ctx, size, Vec::new(), 1.0 / 60.0, &mut view, &doc, options);
        }
        let live_y = step(&mut view, 0.0);
        let live_height = view.last_scroll_rect().height();
        for _ in 0..4 {
            step(&mut view, 5.0);
        }
        let mut previous = step(&mut view, 0.0);
        assert!(previous > live_y + 5.0);
        assert!(view.last_jump_to_live_rect().is_some());

        for i in 0..28 {
            let y = step(&mut view, if i < 24 { -5.0 } else { 0.0 });
            assert!(
                y <= previous + 0.5,
                "zoom={zoom} step={i}: text reversed from {previous} to {y}"
            );
            assert!(y >= live_y - 0.5, "zoom={zoom} step={i}: text passed the live position");
            previous = y;
        }
        assert!(view.is_following_tail());
        assert!(view.last_jump_to_live_rect().is_none());
        assert!((view.last_scroll_rect().height() - live_height).abs() <= 0.5);
        assert!((previous - live_y).abs() <= 0.5);

        step(&mut view, 5.0);
        assert!(step(&mut view, 0.0) > live_y);
        assert!(!view.is_following_tail());
        assert!(view.last_jump_to_live_rect().is_some());
    }
}

#[test]
fn scrolling_down_after_a_height_increase_resumes_live_output() {
    let ctx = test_ctx();
    let mut view = ConversationView::new(121);
    let doc = make_doc(make_uniform_blocks(1, 93, 0), 1);
    let options = ConversationViewOptions::default();
    let step = |view: &mut ConversationView, height: f32, delta: f32| {
        let mut events = vec![Event::PointerMoved(pos2(200.0, 280.0))];
        if delta != 0.0 {
            events.push(wheel_event(MouseWheelUnit::Point, delta, MouseWheelSource::Trackpad));
        }
        run_frame(&ctx, Vec2::new(496.0, height), events, 1.0 / 60.0, view, &doc, options);
    };
    for _ in 0..5 {
        step(&mut view, 776.0, 0.0);
    }
    let bottom = view.scroll_offset_y();
    assert!(view.is_following_tail());
    for _ in 0..5 {
        step(&mut view, 712.0, 0.0);
    }
    for _ in 0..4 {
        step(&mut view, 712.0, 5.0);
    }
    step(&mut view, 712.0, 0.0);
    assert!(!view.is_following_tail());

    // A taller panel can leave the scroll area at its limit with the strip still visible.
    step(&mut view, 776.0, 0.0);
    step(&mut view, 776.0, 0.0);
    assert!(view.last_jump_to_live_rect().is_some());
    assert!(view.scroll_offset_y() > bottom + 1.0);
    step(&mut view, 776.0, -5.0);
    step(&mut view, 776.0, 0.0);
    assert!(view.is_following_tail());
    assert!(view.last_jump_to_live_rect().is_none());
    assert!((view.scroll_offset_y() - bottom).abs() <= 0.5);

    step(&mut view, 776.0, 5.0);
    assert!(!view.is_following_tail());
}
