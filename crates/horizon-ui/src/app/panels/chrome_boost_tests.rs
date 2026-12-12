use std::time::Duration;

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_core::{
    Attention, CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, CanvasViewState, ConversationPtyWidthMode, Panel,
    PanelContent, PanelId, PanelKind, PanelView, Terminal, WorkspaceId, zoom_boost,
};

use super::brief_chrome::{GOAL_LINE_HEIGHT, PERMISSION_PROMPT_BAR_HEIGHT};
use super::{PanelBodyInsets, PanelFrame, panel_body_size_for_panel_size};
use crate::app::HorizonApp;
use crate::app::panel_chrome::{HeadLayout, HeadLayoutInput, PanelHead, ROW1_HEIGHT, ROW2_HEIGHT, StaticLabelWidths};
use crate::app::test_support::test_app;
use crate::terminal_widget::viewport_for_available_space_with_zoom;
use crate::test_egui::DiscardTextures as _;

fn new_test_context() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
    ctx
}

fn add_static_panel(app: &mut HorizonApp, ws: WorkspaceId, kind: PanelKind, size: [f32; 2]) -> PanelId {
    let term = Terminal::new_static(
        CONVERSATION_MIN_PTY_ROWS,
        CONVERSATION_MIN_PTY_COLS,
        2_000,
        false,
        &[],
        false,
    );
    let id = PanelId(app.board.panels.len() as u64 + 700);
    let mut panel = Panel::from_content(id, ws, kind, PanelContent::Terminal(term));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = size;
    if kind == PanelKind::Shell {
        panel.set_view(PanelView::Terminal);
    } else {
        panel.set_view(PanelView::Conversation);
    }
    app.board.panels.push(panel);
    app.board.focused = Some(id);
    id
}

fn render_panels_at(ctx: &Context, app: &mut HorizonApp, canvas_rect: Rect, time: f64) -> Duration {
    let output = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(canvas_rect),
                time: Some(time),
                ..RawInput::default()
            },
            |ui| app.render_panels(ui.ctx()),
        )
        .discard_textures();
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay)
}

#[test]
fn panel_chrome_at_100_and_150_percent_matches_unboosted_pixel_for_pixel() {
    let panel_rect = Rect::from_min_size(Pos2::new(40.0, 40.0), Vec2::new(820.0, 680.0));
    let insets = PanelBodyInsets::new(GOAL_LINE_HEIGHT, PERMISSION_PROMPT_BAR_HEIGHT);

    for has_row2 in [false, true] {
        let base = PanelFrame::with_insets_and_boost(panel_rect, has_row2, insets, 1.0);
        for zoom in [1.0_f32, 1.5] {
            let boost = horizon_core::panel_chrome_boost(zoom, true);
            let frame = PanelFrame::with_insets_and_boost(panel_rect, has_row2, insets, boost);
            assert_eq!(frame.head, base.head, "zoom={zoom} head must match unboosted");
            assert_eq!(frame.titlebar, base.titlebar);
            assert_eq!(frame.goal_bar, base.goal_bar);
            assert_eq!(frame.prompt_bar, base.prompt_bar);
            assert_eq!(frame.body, base.body);
            assert_eq!(frame.close, base.close);
        }
    }
}

#[test]
fn panel_chrome_at_57_percent_scales_bars_and_shrinks_body_without_overlap() {
    let panel_size = Vec2::new(820.0, 680.0);
    let panel_rect = Rect::from_min_size(Pos2::new(40.0, 40.0), panel_size);
    let insets = PanelBodyInsets::new(GOAL_LINE_HEIGHT, PERMISSION_PROMPT_BAR_HEIGHT);
    let boost = zoom_boost(0.57);

    for has_row2 in [false, true] {
        let unboosted = PanelFrame::with_insets_and_boost(panel_rect, has_row2, insets, 1.0);
        let boosted = PanelFrame::with_insets_and_boost(panel_rect, has_row2, insets, boost);

        let expected_head = if has_row2 {
            (ROW1_HEIGHT + ROW2_HEIGHT) * boost
        } else {
            ROW1_HEIGHT * boost
        };
        assert!((boosted.titlebar.height() - expected_head).abs() <= 1e-4);
        assert!((boosted.goal_bar.expect("goal").height() - GOAL_LINE_HEIGHT * boost).abs() <= 1e-4);
        assert!((boosted.prompt_bar.expect("prompt").height() - PERMISSION_PROMPT_BAR_HEIGHT * boost).abs() <= 1e-4);
        assert_eq!(boosted.panel.size(), panel_size, "outer size must not change");
        assert!(boosted.body.height() < unboosted.body.height());
        let helper_body = panel_body_size_for_panel_size(panel_size, has_row2, insets, boost);
        assert!((boosted.body.size() - helper_body).length() <= 1e-4);
    }

    // Overflow rules at 57% and 25% never allow row-1 buttons to overlap even on narrow panels.
    for zoom in [0.57_f32, 0.25] {
        let z_boost = zoom_boost(zoom);
        let static_widths = StaticLabelWidths {
            cast: 28.0 * z_boost,
            details: 40.0 * z_boost,
            fit: 16.0 * z_boost,
            fitted: 36.0 * z_boost,
            working: 49.0 * z_boost,
            done: 31.0 * z_boost,
            background: 71.0 * z_boost,
            needs_you: 62.0 * z_boost,
        };
        for width in [260.0_f32, 360.0, 480.0, 820.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0));
            let head = PanelHead::for_rect_with_boost(rect, false, z_boost);
            let layout = HeadLayout::compute(
                head,
                HeadLayoutInput {
                    has_workspace_accent: true,
                    attention: Attention::Working,
                    ssh_label_width: None,
                    session_id_width: Some(54.0 * z_boost),
                    history_width: Some(50.0 * z_boost),
                    text_size_full_width: None,
                    show_find: false,
                    show_cast: true,
                    row2_tabs_right: 0.0,
                    mirror: None,
                    static_widths,
                },
            );
            let mut rects: Vec<(&str, Rect)> = vec![("close", head.close_rect)];
            if let Some(r) = layout.attention_rect {
                rects.push(("attention", r));
            }
            if let Some(r) = layout.details_rect {
                rects.push(("details", r));
            }
            if let Some(r) = layout.cast_rect {
                rects.push(("cast", r));
            }
            if let Some(r) = layout.history_rect {
                rects.push(("history", r));
            }
            for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    assert!(
                        !rects[i].1.intersect(rects[j].1).is_positive(),
                        "overlap between {} and {} at zoom={zoom}, width={width}",
                        rects[i].0,
                        rects[j].0
                    );
                }
            }
        }
    }
}

#[test]
fn setting_off_keeps_bar_height_and_body_height_unboosted_at_57_percent() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("ZoomOff");
    let panel_id = add_static_panel(&mut app, ws, PanelKind::Shell, [820.0, 680.0]);
    let canvas_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1000.0));

    app.canvas_view = CanvasViewState {
        zoom: 1.0,
        pan_offset: [0.0, 0.0],
    };
    app.template_config.features.zoom_text_boost = true;
    let boost_at_100 = app.panel_chrome_boost();
    assert!((boost_at_100 - 1.0).abs() <= f32::EPSILON);

    app.canvas_view.zoom = 0.57;
    app.template_config.features.zoom_text_boost = false;
    assert!((app.panel_chrome_boost() - 1.0).abs() <= f32::EPSILON);

    let panel = app.board.panel(panel_id).expect("panel");
    let geom_off = app.panel_screen_geometry(panel, canvas_rect).expect("geom off");
    let expected_body_h = panel_body_size_for_panel_size(Vec2::new(820.0, 680.0), false, PanelBodyInsets::ZERO, 1.0).y;
    assert!(
        (geom_off.terminal_body_screen_rect.expect("body").height() - expected_body_h * 0.57).abs() <= 0.1,
        "setting off must keep unboosted body height"
    );

    app.template_config.features.zoom_text_boost = true;
    let boost_on = app.panel_chrome_boost();
    assert!(boost_on > 1.4);
    let panel = app.board.panel(panel_id).expect("panel");
    let geom_on = app.panel_screen_geometry(panel, canvas_rect).expect("geom on");
    let expected_boosted_body_h =
        panel_body_size_for_panel_size(Vec2::new(820.0, 680.0), false, PanelBodyInsets::ZERO, boost_on).y;
    assert!(
        (geom_on.terminal_body_screen_rect.expect("body").height() - expected_boosted_body_h * 0.57).abs() <= 0.1,
        "setting on must use boosted body height"
    );
    assert!(
        geom_on.terminal_body_screen_rect.expect("body").height()
            < geom_off.terminal_body_screen_rect.expect("body").height()
    );
}

#[test]
fn zoom_gesture_produces_one_pty_resize_after_settle_with_boosted_bar() {
    let ctx = new_test_context();
    let (_tmp, mut app) = test_app();
    app.template_config.features.zoom_text_boost = true;
    app.template_config.features.conversation_view = true;
    app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
    app.canvas_view = CanvasViewState {
        zoom: 1.0,
        pan_offset: [0.0, 0.0],
    };

    let ws = app.board.create_workspace("Settle");
    let shell_id = add_static_panel(&mut app, ws, PanelKind::Shell, [820.0, 680.0]);
    let canvas_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));

    // Initial frames at 100% so focus-lock settles before the zoom gesture.
    let _ = render_panels_at(&ctx, &mut app, canvas_rect, 1.00);
    let _ = render_panels_at(&ctx, &mut app, canvas_rect, 1.01);
    let shell_initial_grid = app
        .board
        .panel(shell_id)
        .and_then(Panel::terminal)
        .map(|t| (t.rows(), t.cols()))
        .expect("shell");
    let shell_initial_resizes = app
        .board
        .panel(shell_id)
        .and_then(Panel::terminal)
        .expect("shell")
        .pty_resize_count();

    // Zoom out across multiple steps inside 100 ms: bar grows and body shrinks on every step,
    // but zero PTY resizes happen while settling.
    for (idx, zoom) in [(0_u8, 0.85_f32), (1, 0.70), (2, 0.57)] {
        app.canvas_view.zoom = zoom;
        let t = 1.03 + f64::from(idx) * 0.03;
        let delay = render_panels_at(&ctx, &mut app, canvas_rect, t);
        let shell_term = app.board.panel(shell_id).and_then(Panel::terminal).expect("shell");
        assert_eq!(
            (shell_term.rows(), shell_term.cols()),
            shell_initial_grid,
            "shell grid must not resize while zooming through {zoom}"
        );
        assert_eq!(
            shell_term.pty_resize_count(),
            shell_initial_resizes,
            "zero PTY resizes during zoom step {zoom}"
        );
        assert!(delay <= Duration::from_millis(210), "must schedule settle repaint");
    }

    // After 250 ms rest at 57%, exactly one PTY resize commits and matches the boosted body helper.
    let _ = render_panels_at(&ctx, &mut app, canvas_rect, 1.35);
    let shell_term = app.board.panel(shell_id).and_then(Panel::terminal).expect("shell");
    assert_eq!(
        shell_term.pty_resize_count(),
        shell_initial_resizes + 1,
        "exactly one PTY resize after 200 ms settle"
    );
    let expected_body =
        panel_body_size_for_panel_size(Vec2::new(820.0, 680.0), false, PanelBodyInsets::ZERO, zoom_boost(0.57));
    let expected_vp = viewport_for_available_space_with_zoom(&ctx, expected_body, Some(0.57));
    assert_eq!(
        (shell_term.rows(), shell_term.cols()),
        (expected_vp.rows, expected_vp.cols),
        "settled PTY grid must match boosted panel body size"
    );

    // Subsequent idle frame must not keep repainting.
    let settled_delay = render_panels_at(&ctx, &mut app, canvas_rect, 1.40);
    assert_eq!(
        settled_delay,
        Duration::MAX,
        "no continuous repaint loop after zoom settles"
    );
}

#[test]
fn hidden_conversation_terminal_does_not_resize_when_chrome_boosts_at_57_percent() {
    const SYNTHETIC_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[38;2;228;233;244m\xe2\x9d\xaf Summarize the harbour tide table offset in tide-core.\r\n\
\r\n\
\xe2\x8f\xba The harbour tide table shifts by one hour on 25 October.\r\n";

    let ctx = new_test_context();
    let (_tmp, mut app) = test_app();
    app.template_config.features.zoom_text_boost = true;
    app.template_config.features.conversation_view = true;
    app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::FollowPanel;
    app.canvas_view = CanvasViewState {
        zoom: 1.0,
        pan_offset: [0.0, 0.0],
    };

    let ws = app.board.create_workspace("AgentStable");
    let agent_id = add_static_panel(&mut app, ws, PanelKind::Claude, [820.0, 680.0]);
    if let Some(term) = app.board.panel(agent_id).and_then(Panel::terminal) {
        term.feed_static_bytes(SYNTHETIC_CLAUDE_TRANSCRIPT);
    }
    let canvas_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));

    // Pump frames until the background conversation worker produces a document so
    // the panel actually renders in Conversation view (not automatic Terminal fallback).
    let mut t = 1.00;
    for _ in 0..40 {
        let _ = render_panels_at(&ctx, &mut app, canvas_rect, t);
        t += 0.02;
        if app
            .board
            .panel(agent_id)
            .is_some_and(|panel| panel.conversation().current().is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        app.board
            .panel(agent_id)
            .is_some_and(|panel| panel.conversation().current().is_some()),
        "agent panel must be in Conversation view before zoom test"
    );

    let agent_initial_grid = app
        .board
        .panel(agent_id)
        .and_then(Panel::terminal)
        .map(|t| (t.rows(), t.cols()))
        .expect("agent");
    let agent_initial_resizes = app
        .board
        .panel(agent_id)
        .and_then(Panel::terminal)
        .expect("agent")
        .pty_resize_count();

    for zoom in [0.85_f32, 0.70, 0.57] {
        app.canvas_view.zoom = zoom;
        t += 0.03;
        let _ = render_panels_at(&ctx, &mut app, canvas_rect, t);
    }
    let _ = render_panels_at(&ctx, &mut app, canvas_rect, t + 0.30);

    let agent_term = app.board.panel(agent_id).and_then(Panel::terminal).expect("agent");
    assert_eq!((agent_term.rows(), agent_term.cols()), agent_initial_grid);
    assert_eq!(agent_term.pty_resize_count(), agent_initial_resizes);
}
