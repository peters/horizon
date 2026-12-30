use std::time::{Duration, Instant};

use egui::Shape;
use horizon_core::{PanelId, PanelKind, PanelOptions, RuntimeState, StartupDecision, WindowConfig};

use super::super::DetachedWorkspaceViewportState;
use super::super::HorizonApp;
use super::super::test_support::{
    editor_workspace_state, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_startup,
};
use crate::terminal_widget::TerminalGridCache;

const OFFSCREEN_POSITION: [f32; 2] = [100_000.0, 100_000.0];

fn offscreen_test_app() -> (tempfile::TempDir, egui::Context, HorizonApp) {
    let runtime = RuntimeState {
        workspaces: vec![editor_workspace_state("cache-test", [0.0, 0.0])],
        ..RuntimeState::default()
    };
    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(runtime),
    });
    app.root_viewport_stabilizer = None;
    (temp, ctx, app)
}

fn spawn_script(app: &mut HorizonApp, temp: &tempfile::TempDir, script: &str) -> PanelId {
    let workspace = app.board.workspaces[0].id;
    app.board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Command,
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), script.into()],
                cwd: Some(temp.path().to_path_buf()),
                transcript_root: Some(temp.path().join("transcripts")),
                position: Some(OFFSCREEN_POSITION),
                size: Some([600.0, 300.0]),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("synthetic terminal")
}

fn panel_text(app: &HorizonApp, panel_id: PanelId) -> String {
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .last_lines_text(20)
}

/// Drains until the panel shows `marker`. Returns whether any drain asked
/// for a fast repaint.
fn drain_until_text(app: &mut HorizonApp, panel_id: PanelId, marker: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut fast_repaint = false;
    loop {
        fast_repaint |= app.drain_panel_output();
        if panel_text(app, panel_id).contains(marker) {
            // The marker can arrive in a later event batch than the first
            // drain that saw output; drain once more to settle the flag.
            fast_repaint |= app.drain_panel_output();
            return fast_repaint;
        }
        assert!(Instant::now() < deadline, "terminal must print {marker}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn append_text(shape: &Shape, text: &mut String) {
    match shape {
        Shape::Text(shape) => text.push_str(&shape.galley.job.text),
        Shape::Vec(shapes) => {
            for shape in shapes {
                append_text(shape, text);
            }
        }
        _ => {}
    }
}

#[test]
fn offscreen_output_invalidates_terminal_cache_without_a_fast_repaint() {
    let (temp, ctx, mut app) = offscreen_test_app();
    let panel_id = spawn_script(
        &mut app,
        &temp,
        r"stty -echo; printf 'READY'; read -r line; printf 'OFFSCREEN-UPDATE'; read -r line; printf 'ONSCREEN-UPDATE'; read -r line",
    );
    // Wait until terminal setup is finished before sending input or retaining a grid.
    drain_until_text(&mut app, panel_id, "READY");
    app.panel_render_caches
        .terminal_grid_cache
        .insert(panel_id, TerminalGridCache::default());
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .write_input(b"update\n");
    assert!(
        !drain_until_text(&mut app, panel_id, "OFFSCREEN-UPDATE"),
        "output from a culled panel must not request a fast repaint"
    );
    assert!(
        !app.panel_render_caches.terminal_grid_cache.contains_key(&panel_id),
        "offscreen output must invalidate the retained grid"
    );
    app.board.panel_mut(panel_id).expect("panel").layout.position = [40.0, 60.0];
    app.board.focused = Some(panel_id);
    app.canvas_view = horizon_core::CanvasViewState::default();
    let mut text = String::new();
    for _ in 0..3 {
        for shape in run_app_frame_with_input(&ctx, &mut app, raw_input([1400.0, 900.0], None)).shapes {
            append_text(&shape.shape, &mut text);
        }
    }
    assert!(
        text.contains("OFFSCREEN-UPDATE"),
        "returning to the panel must paint its latest output"
    );
    assert!(app.panel_screen_rects.contains_key(&panel_id));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .write_input(b"update\n");
    assert!(
        drain_until_text(&mut app, panel_id, "ONSCREEN-UPDATE"),
        "output from a drawn panel must request a fast repaint"
    );
}

#[test]
fn fullscreen_and_detached_panels_count_as_drawn() {
    let (temp, _ctx, mut app) = offscreen_test_app();
    let script = |marker: &str| format!("stty -echo; printf 'READY'; read -r line; printf '{marker}'; sleep 30");
    let fullscreen = spawn_script(&mut app, &temp, &script("FULLSCREEN-OUTPUT"));
    let detached = spawn_script(&mut app, &temp, &script("DETACHED-OUTPUT"));
    // Both terminals must be quiet before each one gets its own output phase,
    // or one drain could consume the other panel's activity.
    drain_until_text(&mut app, fullscreen, "READY");
    drain_until_text(&mut app, detached, "READY");
    // A stale root rect must not count while another panel covers the window.
    app.panel_screen_rects.insert(detached, egui::Rect::EVERYTHING);
    app.fullscreen_panel = Some(fullscreen);
    let mut detached_state = DetachedWorkspaceViewportState::new(WindowConfig::default());
    detached_state
        .panel_screen_rects
        .insert(detached, egui::Rect::EVERYTHING);

    assert!(app.panel_drawn_last_frame(fullscreen));
    assert!(!app.panel_drawn_last_frame(detached));
    app.detached_workspaces.insert("detached-test".into(), detached_state);
    assert!(app.panel_drawn_last_frame(detached));

    for (panel_id, marker, message) in [
        (
            fullscreen,
            "FULLSCREEN-OUTPUT",
            "output from the fullscreen panel must request a fast repaint",
        ),
        (
            detached,
            "DETACHED-OUTPUT",
            "output from a panel in a detached window must request a fast repaint",
        ),
    ] {
        app.board
            .panel(panel_id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .write_input(b"go\n");
        assert!(drain_until_text(&mut app, panel_id, marker), "{message}");
    }
}

#[test]
fn offscreen_terminal_query_requests_a_fast_repaint() {
    let (temp, _ctx, mut app) = offscreen_test_app();
    // A cursor position query (DSR 6) waits for an answer from the terminal.
    let panel_id = spawn_script(
        &mut app,
        &temp,
        r"stty -echo -icanon min 0 time 50; printf 'ASK\033[6n'; dd bs=1 count=6 2>/dev/null >/dev/null; printf 'ANSWERED'; sleep 30",
    );
    assert!(
        drain_until_text(&mut app, panel_id, "ANSWERED"),
        "an answered terminal query must request a fast repaint"
    );
}

fn write_unix_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, body).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    path.display().to_string()
}

fn drain_until_text_within(app: &mut HorizonApp, panel_id: PanelId, marker: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let _ = app.drain_panel_output();
        if panel_text(app, panel_id).contains(marker) {
            let _ = app.drain_panel_output();
            return;
        }
        assert!(Instant::now() < deadline, "terminal must print {marker}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_scaled_idle_board() -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId) {
    use horizon_core::{ConversationPtyWidthMode, PanelView};

    use super::super::test_support::run_app_frame;

    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    });
    isolate_startup_background_workers(&mut app);
    app.minimap_visible = false;
    app.template_config.features.conversation_view = true;
    app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
    let ws = app.board.create_workspace("tide-pool");

    let ready_cmd = write_unix_script(
        temp.path(),
        "scaled-ready.sh",
        "#!/bin/sh\nstty -echo\nprintf 'READY\\r\\n'\nread -r _\nprintf 'STREAMING-LINE\\r\\n'\nexec sleep 60\n",
    );
    let sleep_cmd = write_unix_script(temp.path(), "scaled-sleep.sh", "#!/bin/sh\nexec sleep 60\n");

    let mut panel_ids = Vec::new();
    for (idx, width_px) in [(0_u16, 360.0_f32), (1, 360.0), (2, 680.0), (3, 680.0)] {
        let cmd = if idx == 0 { ready_cmd.clone() } else { sleep_cmd.clone() };
        let id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(cmd),
                    position: Some([40.0 + f32::from(idx) * 20.0, 40.0]),
                    size: Some([width_px, 340.0]),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create panel");
        panel_ids.push(id);
    }
    app.settle_panel_starts();
    let first_narrow = panel_ids[0];
    drain_until_text_within(&mut app, first_narrow, "READY", Duration::from_secs(15));
    for &id in &panel_ids {
        app.set_panel_conversation_view(&ctx, id, PanelView::Terminal);
    }
    for _ in 0..4 {
        run_app_frame(&ctx, &mut app);
    }
    (temp, ctx, app, first_narrow)
}

#[test]
fn idle_scaled_panels_request_zero_repaints_over_sixty_frames_and_keep_scroll_across_output() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use horizon_core::Panel;

    use super::super::test_support::{end_board_programs, run_app_frame};

    let (_temp, ctx, mut app, first_narrow) = spawn_scaled_idle_board();
    let max_col0 = app
        .panel_render_caches
        .terminal_scroll_state
        .get(&first_narrow)
        .expect("narrow scroll state")
        .last_max_col0();
    assert!(max_col0 > 0);

    // Manually scroll the first narrow panel; real PTY output invalidates
    // terminal_grid_cache WITHOUT resetting terminal_scroll_state.
    assert!(
        app.panel_render_caches
            .terminal_scroll_state
            .get_mut(&first_narrow)
            .expect("scroll")
            .set_manual_col0_for_test(18, max_col0)
    );
    run_app_frame(&ctx, &mut app);
    assert!(app.panel_render_caches.terminal_grid_cache.contains_key(&first_narrow));
    app.board
        .panel(first_narrow)
        .and_then(Panel::terminal)
        .expect("term")
        .write_input(b"go\n");
    drain_until_text_within(&mut app, first_narrow, "STREAMING-LINE", Duration::from_secs(15));
    assert!(
        !app.panel_render_caches.terminal_grid_cache.contains_key(&first_narrow),
        "real terminal output must invalidate terminal_grid_cache"
    );
    run_app_frame(&ctx, &mut app);
    assert_eq!(
        app.panel_render_caches
            .terminal_scroll_state
            .get(&first_narrow)
            .expect("scroll")
            .col0(),
        18,
        "terminal output must never clear manual horizontal scroll offset"
    );

    // Wait for background startup probes to finish and clear the live-panel
    // output backoff timer so steady-state idle frames only emit finalize_frame's
    // 1 s live-panel poll, never an immediate or sub-second repaint.
    let mut t = ctx.input(|input| input.time) + 1.0;
    let step_frame = |ctx: &egui::Context, app: &mut HorizonApp, t: &mut f64| -> egui::FullOutput {
        let mut input = super::super::test_support::raw_input([1280.0, 800.0], None);
        input.time = Some(*t);
        input.focused = true;
        *t += 0.05;
        super::super::test_support::run_app_frame_with_input(ctx, app, input)
    };
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_frame(&ctx, app, &mut t);
    });
    for _ in 0..8 {
        let _ = step_frame(&ctx, &mut app, &mut t);
    }
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_frame(&ctx, app, &mut t);
    });

    // Count non-steady-state repaint requests (< 1 s delay) over 60 completely
    // idle frames across all 4 scaled panels.
    let sub_second_repaints = Arc::new(AtomicUsize::new(0));
    let cb_repaints = Arc::clone(&sub_second_repaints);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay < Duration::from_secs(1) {
            cb_repaints.fetch_add(1, Ordering::Relaxed);
        }
    });
    for frame_idx in 0..60 {
        let output = step_frame(&ctx, &mut app, &mut t);
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_secs(1),
            "idle frame {frame_idx} with 4 scaled panels must not request sub-second repaint (got {delay:?}, causes={:?})",
            ctx.repaint_causes()
        );
    }
    assert_eq!(
        sub_second_repaints.load(Ordering::Relaxed),
        0,
        "60 idle frames with 4 scaled panels must request 0 immediate/sub-second repaints"
    );
    end_board_programs(&mut app);
}

#[test]
fn horizontal_overflow_exhaustion_tracks_col0_limits_and_shift_wheel() {
    use egui::{Modifiers, MouseWheelUnit, Vec2};
    use horizon_core::{ConversationPtyWidthMode, PanelView};

    use super::super::canvas_scroll::WheelStep;
    use super::super::test_support::{end_board_programs, run_app_frame, test_app};

    let (_temp, mut app) = test_app();
    let ctx = egui::Context::default();
    app.root_viewport_stabilizer = None;
    app.template_config.features.conversation_view = true;
    app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
    let ws = app.board.create_workspace("tide-pool");
    let panel_id = app
        .create_panel_with_options(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), "exec sleep 60".into()],
                size: Some([360.0, 320.0]),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create claude panel");
    app.settle_panel_starts();
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    run_app_frame(&ctx, &mut app);

    let max_col0 = app
        .panel_render_caches
        .terminal_scroll_state
        .get(&panel_id)
        .expect("scroll state")
        .last_max_col0();
    assert!(max_col0 > 0, "40-col fixed agent panel must have horizontal overflow");

    let base_cell = crate::terminal_widget::wheel_cell_size(&ctx);
    let step = |dx: f32, dy: f32, modifiers: Modifiers| WheelStep {
        delta: Vec2::new(dx, dy),
        unit: MouseWheelUnit::Line,
        modifiers,
    };

    // At col0 == 0: scrolling left (dx > 0) is exhausted; scrolling right (dx < 0) is absorbed.
    assert!(app.panel_scroll_exhausted(panel_id, step(1.0, 0.0, Modifiers::NONE), base_cell, &mut None));
    assert!(!app.panel_scroll_exhausted(panel_id, step(-1.0, 0.0, Modifiers::NONE), base_cell, &mut None));
    // Linux Shift+vertical wheel behaves identically to horizontal wheel when H > 0.
    assert!(app.panel_scroll_exhausted(panel_id, step(0.0, 1.0, Modifiers::SHIFT), base_cell, &mut None));
    assert!(!app.panel_scroll_exhausted(panel_id, step(0.0, -1.0, Modifiers::SHIFT), base_cell, &mut None));

    // Coalesced right-then-left pair advances pending col0 so the second event stays absorbed.
    let mut pending = None;
    assert!(!app.panel_scroll_exhausted(panel_id, step(-2.0, 0.0, Modifiers::NONE), base_cell, &mut pending));
    assert_eq!(pending.expect("pending scroll").col0, 2);
    assert!(!app.panel_scroll_exhausted(panel_id, step(2.0, 0.0, Modifiers::NONE), base_cell, &mut pending));
    assert_eq!(pending.expect("pending scroll").col0, 0);
    assert!(app.panel_scroll_exhausted(panel_id, step(1.0, 0.0, Modifiers::NONE), base_cell, &mut pending));

    // Scrolling right past max_col0 exhausts at the right edge.
    let mut pending_far = None;
    assert!(!app.panel_scroll_exhausted(
        panel_id,
        step(-f32::from(max_col0), 0.0, Modifiers::NONE),
        base_cell,
        &mut pending_far
    ));
    assert_eq!(pending_far.expect("pending far").col0, max_col0);
    assert!(app.panel_scroll_exhausted(panel_id, step(-1.0, 0.0, Modifiers::NONE), base_cell, &mut pending_far));
    end_board_programs(&mut app);
}

fn spawn_short_idle_board() -> (tempfile::TempDir, egui::Context, HorizonApp, PanelId, PanelId) {
    use horizon_core::{ConversationPtyWidthMode, PanelView};

    use super::super::test_support::run_app_frame;

    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    });
    isolate_startup_background_workers(&mut app);
    app.minimap_visible = false;
    app.template_config.features.conversation_view = true;
    app.template_config.features.conversation_pty_width = ConversationPtyWidthMode::Fixed;
    let ws = app.board.create_workspace("tide-pool");

    let sleep_cmd = write_unix_script(temp.path(), "short-idle.sh", "#!/bin/sh\nexec sleep 60\n");
    let specs: [([f32; 2], [f32; 2]); 3] = [
        ([20.0, 20.0], [980.0, 300.0]),   // wide + short (Case E: ~12 visible rows, max_col0 == 0)
        ([20.0, 340.0], [360.0, 220.0]),  // narrow + short (Case D + vertical overflow)
        ([420.0, 340.0], [680.0, 260.0]), // mid-scaled + short (Case C + vertical overflow)
    ];
    let mut ids = Vec::new();
    for (pos, size) in specs {
        let id = app
            .create_panel_with_options(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(sleep_cmd.clone()),
                    position: Some(pos),
                    size: Some(size),
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("create short panel");
        ids.push(id);
    }
    app.settle_panel_starts();
    for &id in &ids {
        app.set_panel_conversation_view(&ctx, id, PanelView::Terminal);
    }
    for _ in 0..4 {
        run_app_frame(&ctx, &mut app);
    }
    (temp, ctx, app, ids[0], ids[1])
}

#[test]
fn vertical_overflow_exhaustion_and_sixty_idle_frames_with_short_panels() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use egui::{Modifiers, MouseWheelUnit, Vec2};

    use super::super::canvas_scroll::WheelStep;
    use super::super::test_support::{end_board_programs, run_app_frame_with_input};

    let (_temp, ctx, mut app, wide_short, narrow_short) = spawn_short_idle_board();

    let wide_max_row0 = app
        .panel_render_caches
        .terminal_scroll_state
        .get(&wide_short)
        .expect("wide short scroll")
        .last_max_row0();
    assert!(wide_max_row0 > 0, "wide short panel must have vertical overflow");
    let narrow_state = app
        .panel_render_caches
        .terminal_scroll_state
        .get(&narrow_short)
        .expect("narrow short scroll");
    assert!(
        narrow_state.last_max_col0() > 0 && narrow_state.last_max_row0() > 0,
        "narrow short panel must have both horizontal and vertical overflow"
    );

    // Exhaustion check over combined vertical range (history == 0, range == max_row0).
    let base_cell = crate::terminal_widget::wheel_cell_size(&ctx);
    let step = |dx: f32, dy: f32| WheelStep {
        delta: Vec2::new(dx, dy),
        unit: MouseWheelUnit::Line,
        modifiers: Modifiers::NONE,
    };
    let _ = app
        .panel_render_caches
        .terminal_scroll_state
        .get_mut(&wide_short)
        .expect("scroll")
        .set_manual_row0_for_test(wide_max_row0, wide_max_row0);
    // At row0 == max_row0 (v == 0): wheel down is exhausted, wheel up is absorbed across max_row0.
    assert!(app.panel_scroll_exhausted(wide_short, step(0.0, -1.0), base_cell, &mut None));
    let mut pending = None;
    assert!(!app.panel_scroll_exhausted(wide_short, step(0.0, f32::from(wide_max_row0)), base_cell, &mut pending));
    assert_eq!(pending.expect("pending v").scrollback, usize::from(wide_max_row0));
    assert!(app.panel_scroll_exhausted(wide_short, step(0.0, 1.0), base_cell, &mut pending));

    // Settle background probes, then assert 0 sub-second repaints over 60 idle frames.
    let mut t = ctx.input(|input| input.time) + 1.0;
    let step_frame = |ctx: &egui::Context, app: &mut HorizonApp, t: &mut f64| -> egui::FullOutput {
        let mut input = super::super::test_support::raw_input([1280.0, 800.0], None);
        input.time = Some(*t);
        input.focused = true;
        *t += 0.05;
        run_app_frame_with_input(ctx, app, input)
    };
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_frame(&ctx, app, &mut t);
    });
    for _ in 0..8 {
        let _ = step_frame(&ctx, &mut app, &mut t);
    }
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_frame(&ctx, app, &mut t);
    });

    let sub_second_repaints = Arc::new(AtomicUsize::new(0));
    let cb = Arc::clone(&sub_second_repaints);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay < Duration::from_secs(1) {
            cb.fetch_add(1, Ordering::Relaxed);
        }
    });
    for frame_idx in 0..60 {
        let output = step_frame(&ctx, &mut app, &mut t);
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_secs(1),
            "idle short panel frame {frame_idx} requested sub-second repaint: {delay:?}"
        );
    }
    assert_eq!(sub_second_repaints.load(Ordering::Relaxed), 0);
    end_board_programs(&mut app);
}

#[test]
fn scaled_board_crossing_two_second_reload_gate_after_settings_save_requests_zero_sub_second_repaints() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::test_support::{end_board_programs, run_app_frame_with_input};

    let (_temp, ctx, mut app, _first_narrow) = spawn_scaled_idle_board();
    assert_eq!(
        app.settings_io.submitted_count(),
        0,
        "a change of view saves no settings"
    );
    assert!(
        app.persist_config_change("features.conversation_auto_save_files", |config| {
            config.features.conversation_auto_save_files = false;
        })
    );
    assert_eq!(app.settings_io.submitted_count(), 1);

    let mut t = ctx.input(|input| input.time) + 1.0;
    let step_frame = |ctx: &egui::Context, app: &mut HorizonApp, t: &mut f64| -> egui::FullOutput {
        let mut input = super::super::test_support::raw_input([1280.0, 800.0], None);
        input.time = Some(*t);
        input.focused = true;
        *t += 0.05;
        run_app_frame_with_input(ctx, app, input)
    };
    settle_startup_background_work(&mut app, &[], |app| {
        let _ = step_frame(&ctx, app, &mut t);
    });
    assert!(!app.settings_io.is_busy());
    assert!(app.config_last_mtime.is_some());

    // Deterministically reproduce the slow-runner case where the 2 s
    // `poll_config_reload` gate opens right after settle returns (and again
    // mid-window) without sleeping.
    let sub_second_repaints = Arc::new(AtomicUsize::new(0));
    let cb = Arc::clone(&sub_second_repaints);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay < Duration::from_secs(1) {
            cb.fetch_add(1, Ordering::Relaxed);
        }
    });
    app.force_config_reload_gate_due();
    for frame_idx in 0..60 {
        if frame_idx == 30 {
            app.force_config_reload_gate_due();
        }
        let output = step_frame(&ctx, &mut app, &mut t);
        let delay = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |vp| vp.repaint_delay);
        assert!(
            delay >= Duration::from_secs(1),
            "idle frame {frame_idx} after crossing 2 s reload gate requested sub-second repaint (got {delay:?}, causes={:?})",
            ctx.repaint_causes()
        );
    }
    assert_eq!(sub_second_repaints.load(Ordering::Relaxed), 0);
    assert!(app.pending_reload_request.is_none());
    assert_eq!(
        app.settings_io.submitted_count(),
        1,
        "an own settings save must never trigger a self-reload across the 2 s gate"
    );
    end_board_programs(&mut app);
}
