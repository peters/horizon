use std::fmt::Write as _;
use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelContent, PanelId, PanelKind, Terminal};

use super::*;

#[test]
fn wheel_over_unloaded_top_reserve_of_paged_conversation_never_chains_to_canvas() {
    let (_temp, ctx, mut app) = app_fixture();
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
    let terminal = Terminal::new_static(36, 100, 4_000, false, payload.as_bytes(), false);
    let panel_id = PanelId(200);
    let mut panel = Panel::from_content(
        panel_id,
        workspace_id,
        PanelKind::Claude,
        PanelContent::Terminal(terminal),
    );
    panel.layout.position = [40.0, 80.0];
    panel.layout.size = [760.0, 560.0];
    app.board.panels.clear();
    app.board.workspace_mut(workspace_id).expect("ws").panels.clear();
    app.board.panels.push(panel);
    app.board.workspace_mut(workspace_id).expect("ws").add_panel(panel_id);
    app.board.focus(panel_id);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut time = 1.0_f64;
    loop {
        time += 0.016;
        let mut input = raw_input([1400.0, 900.0], None);
        input.time = Some(time);
        let _ = run_app_frame_with_input(&ctx, &mut app, input);
        let ready = app.board.panel(panel_id).is_some_and(|p| {
            p.conversation().current().is_some()
                && p.conversation().has_more_history_above()
                && p.conversation_is_settled()
        });
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "timed out building paged conversation");
        std::thread::sleep(Duration::from_millis(10));
    }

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
