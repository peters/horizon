//! A size change can move the selected match out of view without changing its count.

use std::fmt::Write as _;

use egui::{Event, FullOutput, Key, Modifiers, MouseWheelUnit, Rect, Shape, TouchPhase, Vec2};

use super::{FindApp, key_press, linux_ctrl, settle_find_worker, setup_find_app, step_frame, take_writes};
use crate::conversation_view::find::find_current_fill_color;

const LARGE: [f32; 2] = [744.0, 584.0];
const SMALL: [f32; 2] = [520.0, 340.0];

fn selected_shape(shape: &Shape, clip: Rect) -> bool {
    match shape {
        Shape::Vec(group) => group.iter().any(|child| selected_shape(child, clip)),
        Shape::Rect(rect) => {
            rect.fill == find_current_fill_color() && rect.rect.width() > 40.0 && clip.contains_rect(rect.rect)
        }
        _ => false,
    }
}

fn selected(output: &FullOutput) -> bool {
    output
        .shapes
        .iter()
        .any(|clipped| selected_shape(&clipped.shape, clipped.clip_rect))
}

fn settle((_, ctx, app, _, _, clock): &mut FindApp) -> FullOutput {
    for _ in 0..5 {
        let _ = step_frame(ctx, app, clock, Vec::new());
    }
    step_frame(ctx, app, clock, Vec::new())
}

fn active_search() -> FindApp {
    let mut replay = String::new();
    for index in 1..=120 {
        write!(
            replay,
            "❯ Route river {index:03}. When is the next ferry?\r\n\r\n\
             ⏺ River {index:03}. The next departure is at noon. Take the path by the shore.\r\n\r\n"
        )
        .expect("format the sample timetable");
    }
    let mut fixture = setup_find_app(replay.as_bytes(), LARGE);
    let (_, ctx, app, panel, writes, clock) = &mut fixture;
    app.canvas_view.pan_offset[1] += 100.0 - app.panel_screen_rects[panel].top();
    app.template_config.features.conversation_why_strip = false;
    let _ = step_frame(ctx, app, clock, vec![key_press(Key::F, linux_ctrl())]);
    let _ = step_frame(ctx, app, clock, Vec::new());
    let _ = step_frame(ctx, app, clock, vec![Event::Text("Route river 060".to_owned())]);
    settle_find_worker(ctx, app, clock);
    assert!(app.canvas_rect(ctx).contains_rect(app.panel_screen_rects[panel]));
    assert_eq!(take_writes(writes), b"");
    assert!(selected(&settle(&mut fixture)), "the unique match must start in view");
    fixture
}

#[test]
fn shrinking_the_panel_keeps_the_selected_result_in_view_without_a_new_count() {
    let mut fixture = active_search();
    let panel = fixture.3;
    let before = &fixture.2.panel_render_caches.conversation_finds[&panel];
    let (target, submitted) = (before.current().expect("selected match"), before.worker_submits());
    for size in [SMALL, LARGE, [744.0, 360.0]] {
        fixture.2.board.panel_mut(panel).expect("panel").layout.size = size;
        let output = settle(&mut fixture);
        let after = &fixture.2.panel_render_caches.conversation_finds[&panel];
        assert_eq!(after.current(), Some(target));
        assert_eq!(after.worker_submits(), submitted);
        assert!(
            selected(&output),
            "the counter kept the match but the panel lost it at {size:?}"
        );
    }
    assert_eq!(take_writes(&fixture.4), b"");
}

#[test]
fn dragging_the_corner_keeps_the_match_when_the_filters_wrap() {
    let mut fixture = active_search();
    let (_, ctx, app, panel, _, clock) = &mut fixture;
    for step in 1_u8..=12 {
        let size = Vec2::from(LARGE) + (Vec2::from(SMALL) - Vec2::from(LARGE)) * (f32::from(step) / 12.0);
        app.board.panel_mut(*panel).expect("panel").layout.size = size.into();
        let _ = step_frame(ctx, app, clock, Vec::new());
    }
    assert!(selected(&settle(&mut fixture)));
    assert_eq!(take_writes(&fixture.4), b"");
}

#[test]
fn shrinking_the_panel_does_not_cancel_a_jump_to_live() {
    for frames_before_jump in 0..=2 {
        let mut fixture = active_search();
        let (_, ctx, app, panel, _, clock) = &mut fixture;
        app.board.panel_mut(*panel).expect("panel").layout.size = SMALL;
        for _ in 0..frames_before_jump {
            let _ = step_frame(ctx, app, clock, Vec::new());
        }
        app.panel_render_caches
            .conversation_views
            .get_mut(panel)
            .expect("view")
            .animate_to_latest();
        let _ = step_frame(ctx, app, clock, Vec::new());
        assert!(
            app.panel_render_caches.conversation_views[panel].is_scroll_animating(),
            "jump at frame {frames_before_jump}"
        );
        for _ in 0..60 {
            let _ = step_frame(ctx, app, clock, Vec::new());
        }
        assert!(app.panel_render_caches.conversation_views[panel].is_following_tail());
        assert!(!selected(&settle(&mut fixture)));
        assert_eq!(take_writes(&fixture.4), b"");
    }
}

#[test]
fn resize_after_a_manual_scroll_leaves_the_reader_away_from_the_match() {
    let mut fixture = active_search();
    scroll_away(&mut fixture);
    assert!(!selected(&settle(&mut fixture)));
    fixture.2.board.panel_mut(fixture.3).expect("panel").layout.size = SMALL;
    assert!(!selected(&settle(&mut fixture)), "resize must not undo the wheel");
    let (_, ctx, app, panel, _, clock) = &mut fixture;
    assert!(app.panel_render_caches.conversation_finds[panel].field_has_focus(ctx, *panel));
    let _ = step_frame(ctx, app, clock, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(selected(&settle(&mut fixture)), "explicit navigation must still work");
    assert_eq!(take_writes(&fixture.4), b"");
}

fn scroll_away(fixture: &mut FindApp) {
    let (_, ctx, app, panel, _, clock) = fixture;
    let view = &app.panel_render_caches.conversation_views[panel];
    let hover = app.canvas_to_screen(app.canvas_rect(ctx), view.last_scroll_rect().center());
    let before = view.scroll_offset_y();
    assert!(app.panel_screen_rects[panel].contains(hover));
    let _ = step_frame(
        ctx,
        app,
        clock,
        vec![
            Event::PointerMoved(hover),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 600.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Unknown,
            },
        ],
    );
    for _ in 0..20 {
        let _ = step_frame(ctx, app, clock, Vec::new());
    }
    let after = app.panel_render_caches.conversation_views[panel].scroll_offset_y();
    assert!(before - after > 120.0, "the wheel must move the messages");
    assert!(app.panel_screen_rects[panel].contains(hover));
}

#[test]
fn scrolling_immediately_after_a_resize_takes_priority() {
    let mut fixture = active_search();
    let (_, ctx, app, panel, _, clock) = &mut fixture;
    app.board.panel_mut(*panel).expect("panel").layout.size = SMALL;
    let _ = step_frame(ctx, app, clock, Vec::new());
    scroll_away(&mut fixture);
    assert!(!selected(&settle(&mut fixture)));
    assert_eq!(take_writes(&fixture.4), b"");
}
