use std::fmt::Write as _;
use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelId, PanelKind, Terminal};

use super::*;

fn paged_panels(panels: &[(PanelId, [f32; 2], [f32; 2])]) -> (TempDir, Context, HorizonApp, f64) {
    let (temp, ctx, mut app) = app_fixture();
    app.template_config.features.conversation_view = true;
    let workspace_id = app.board.panels[0].workspace_id;

    let mut payload = String::with_capacity(48_000);
    for turn in 1..=260usize {
        let _ = write!(
            payload,
            "\x1b[38;2;228;233;244m\u{276f} Inspect tide-pool gauge {turn:03}.\r\n\r\n\
             \u{23fa} Basin {turn:03} calibration nominal across all coastal channels.\r\n\
               Reading row A-{turn:03}: 1.42 m steady pressure.\r\n\
               Reading row B-{turn:03}: salinity nominal.\r\n\r\n"
        );
    }
    app.board.panels.clear();
    app.board.workspace_mut(workspace_id).expect("ws").panels.clear();
    for &(panel_id, position, size) in panels {
        let terminal = Terminal::new_static(36, 100, 4_000, false, payload.as_bytes(), false);
        let mut panel = Panel::from_content(
            panel_id,
            workspace_id,
            PanelKind::Claude,
            PanelContent::Terminal(terminal),
        );
        panel.layout.position = position;
        panel.layout.size = size;
        app.board.panels.push(panel);
        app.board.workspace_mut(workspace_id).expect("ws").add_panel(panel_id);
        app.board.focus(panel_id);
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut time = 1.0_f64;
    loop {
        time += 0.016;
        let mut input = raw_input([1400.0, 900.0], None);
        input.time = Some(time);
        let _ = run_app_frame_with_input(&ctx, &mut app, input);
        let ready = panels.iter().all(|&(id, _, _)| {
            app.board.panel(id).is_some_and(|p| {
                p.conversation().current().is_some()
                    && p.conversation().has_more_history_above()
                    && p.conversation_is_settled()
            }) && app.panel_render_caches.conversation_views.contains_key(&id)
        });
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "timed out building paged conversation");
        std::thread::sleep(Duration::from_millis(10));
    }

    (temp, ctx, app, time)
}

#[test]
fn wheel_over_unloaded_top_reserve_of_paged_conversation_never_chains_to_canvas() {
    let panel_id = PanelId(200);
    let (_temp, ctx, mut app, mut time) = paged_panels(&[(panel_id, [40.0, 80.0], [760.0, 560.0])]);
    // Park the conversation view at the very top of its unloaded top reserve.
    let view = app
        .panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("conversation view");
    assert!(view.top_reserve_height() > 100.0);
    view.set_scroll_offset_y(0.0);
    time += 0.016;
    let mut settle_in = raw_input([1400.0, 900.0], None);
    settle_in.time = Some(time);
    let _ = run_app_frame_with_input(&ctx, &mut app, settle_in);

    let panel_rect = app.visible_panel_geometry_for_canvas_view(app.canvas_rect(&ctx), None)[0]
        .1
        .screen_rect;
    let pointer = panel_rect.center();
    let pan_before = app.canvas_view.pan_offset;

    for delta in [Vec2::new(0.0, 240.0), Vec2::new(0.0, 240.0), Vec2::new(0.0, -240.0)] {
        time += 0.016;
        let _ = run_app_frame_with_input(&ctx, &mut app, scroll_frame(time, pointer, delta, TouchPhase::Move));
        assert_offset(app.canvas_view.pan_offset, pan_before);
        assert!(!app.canvas_pan_input_claimed);
    }
}

#[test]
fn fullscreen_conversation_ignores_the_previous_panels_wheel_motion() {
    check_fullscreen_wheel(TouchPhase::Move);
    check_fullscreen_wheel(TouchPhase::Start);
}

fn check_fullscreen_wheel(phase: TouchPhase) {
    let left = PanelId(210);
    let right = PanelId(211);
    let (_temp, ctx, mut app, mut time) = paged_panels(&[
        (left, [45.0, 80.0], [525.0, 610.0]),
        (right, [600.0, 80.0], [525.0, 610.0]),
    ]);
    let pointer = app
        .visible_panel_geometry_for_canvas_view(app.canvas_rect(&ctx), None)
        .into_iter()
        .find(|(id, _)| *id == left)
        .expect("left panel")
        .1
        .screen_rect
        .center();
    let mut frame = |app: &mut HorizonApp, events: Vec<Event>| {
        time += 0.016;
        let mut input = raw_input([1400.0, 900.0], None);
        input.time = Some(time);
        input.events = events;
        let _ = run_app_frame_with_input(&ctx, app, input);
    };
    for _ in 0..4 {
        frame(&mut app, vec![Event::PointerMoved(pointer)]);
    }
    let before = app.panel_render_caches.conversation_views[&left].scroll_offset_y();
    let delta = Vec2::new(0.0, 120.0);
    frame(&mut app, vec![wheel(delta, phase)]);
    assert!(app.panel_render_caches.conversation_views[&left].scroll_offset_y() < before);
    assert_eq!(app.board.focused, Some(right));
    assert!(app.panel_render_caches.conversation_views[&right].is_following_tail());

    let f11 = |pressed| Event::Key {
        key: egui::Key::F11,
        physical_key: Some(egui::Key::F11),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for pressed in [true, false] {
        frame(&mut app, vec![f11(pressed)]);
    }
    assert_eq!(app.fullscreen_panel, Some(right));
    for _ in 0..15 {
        frame(&mut app, Vec::new());
        assert!(app.panel_render_caches.conversation_views[&right].is_following_tail());
    }
    if phase == TouchPhase::Start {
        // Motion after a pause is still part of the first panel's contact.
        frame(&mut app, vec![wheel(delta, TouchPhase::Move)]);
        assert!(app.panel_render_caches.conversation_views[&right].is_following_tail());
        frame(&mut app, vec![wheel(Vec2::ZERO, TouchPhase::End)]);
    }
    frame(&mut app, vec![wheel(delta, phase)]);
    assert!(!app.panel_render_caches.conversation_views[&right].is_following_tail());

    if phase == TouchPhase::Move {
        for pressed in [true, false] {
            frame(&mut app, vec![f11(pressed)]);
        }
        assert!(app.fullscreen_panel.is_none());
        let before = app.panel_render_caches.conversation_views[&left].scroll_offset_y();
        frame(&mut app, vec![wheel(delta, phase)]);
        assert!(app.panel_render_caches.conversation_views[&left].scroll_offset_y() < before);
    }
}

#[test]
fn a_swipe_between_frames_scrolls_a_paged_conversation() {
    let id = PanelId(220);
    let (_temp, ctx, mut app, mut time) = paged_panels(&[(id, [40.0, 80.0], [760.0, 560.0])]);
    let pointer = app.visible_panel_geometry_for_canvas_view(app.canvas_rect(&ctx), None)[0]
        .1
        .screen_rect
        .center();
    let mut input = raw_input([1400.0, 900.0], None);
    input.events.push(Event::PointerMoved(pointer));
    for _ in 0..4 {
        time += 0.016;
        input.time = Some(time);
        let _ = run_app_frame_with_input(&ctx, &mut app, input.clone());
    }
    let before = app.panel_render_caches.conversation_views[&id].scroll_offset_y();
    let pan = app.canvas_view.pan_offset;
    let mut swipe = scroll_frame(time + 0.016, pointer, Vec2::new(0.0, 20.0), TouchPhase::Start);
    swipe.events.push(wheel(Vec2::new(0.0, 100.0), TouchPhase::Move));
    swipe.events.push(wheel(Vec2::ZERO, TouchPhase::End));
    let _ = run_app_frame_with_input(&ctx, &mut app, swipe);
    let view = &app.panel_render_caches.conversation_views[&id];
    assert!(view.scroll_offset_y() < before);
    assert!(!view.is_following_tail());
    assert_offset(app.canvas_view.pan_offset, pan);
}
