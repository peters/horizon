use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use horizon_core::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, Config, ConversationPtyWidthMode, PanelId, PanelKind,
    PanelOptions, PanelView,
};

use super::super::SettingsTab;
use super::{click_at, ephemeral, find_switch_near_label, find_text, painted_texts, window_frame};
use crate::app::HorizonApp;
use crate::app::test_support::{
    end_board_programs, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_startup,
};

const ROW_TITLE: &str = "Keep a wide terminal in agent panels";
const ROW_TEXT_PREFIX: &str = "An agent panel keeps a terminal of at least 120 columns and 30 rows.";

/// Writes an executable quiet script that ignores agent CLI flags (such as
/// `--session-id <uuid>` prepended for `PanelKind::Claude`), prints an optional
/// readiness marker, and sleeps silently so the panel stays alive and quiet.
fn write_quiet_agent_script(dir: &Path, name: &str, ready_marker: Option<&str>) -> String {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    let body = match ready_marker {
        Some(marker) => format!("#!/bin/sh\nstty -echo 2>/dev/null || true\nprintf '{marker}\\r\\n'\nexec sleep 60\n"),
        None => "#!/bin/sh\nexec sleep 60\n".to_owned(),
    };
    std::fs::write(&path, body).expect("write quiet agent script");
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod quiet agent script");
    path.display().to_string()
}

fn wait_for_panel_ready(app: &mut HorizonApp, panel_id: PanelId, marker: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let _ = app.drain_panel_output();
        let text = app
            .board
            .panel(panel_id)
            .expect("panel")
            .terminal()
            .expect("terminal")
            .last_lines_text(20);
        if text.contains(marker) {
            let _ = app.drain_panel_output();
            return;
        }
        assert!(Instant::now() < deadline, "terminal must print {marker}, got:\n{text}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn agents_section_renders_keep_wide_terminal_only_when_conversation_view_on_and_persists() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1440.0_f32, 1100.0];

    assert!(app.template_config.features.conversation_view);
    assert_eq!(
        app.template_config.features.conversation_pty_width,
        ConversationPtyWidthMode::Fixed,
        "fresh store defaults conversation_pty_width to fixed"
    );

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    let conv_label = find_text(&output, "Conversation view for agent panels").expect("conversation view row");
    let wide_label = find_text(&output, ROW_TITLE).expect("Keep a wide terminal row must render when on");
    assert!(
        wide_label.min.y > conv_label.max.y,
        "Keep a wide terminal row must sit directly under Conversation view for agent panels"
    );
    assert!(
        painted_texts(&output)
            .iter()
            .any(|(text, _)| text.starts_with(ROW_TEXT_PREFIX)),
        "exact description text must render"
    );

    // Toggle off -> follow_panel, live preview, save to store, and reload as follow_panel at v18.
    let wide_sw = find_switch_near_label(&output, ROW_TITLE);
    let _ = window_frame(&ctx, &mut app, viewport, click_at(wide_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );
    let parsed = Config::from_yaml(&app.settings.as_ref().expect("open").buffer).expect("valid yaml");
    assert_eq!(
        parsed.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    app.save_settings();
    app.wait_for_settings_io();
    let reloaded_off = Config::load(Some(&app.config_path)).expect("reload follow_panel store");
    assert_eq!(reloaded_off.version, Config::default().version);
    assert_eq!(
        reloaded_off.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );

    // Toggle back on -> fixed and persist.
    let output_off = window_frame(&ctx, &mut app, viewport, Vec::new());
    let wide_sw_again = find_switch_near_label(&output_off, ROW_TITLE);
    let _ = window_frame(&ctx, &mut app, viewport, click_at(wide_sw_again));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.features.conversation_pty_width,
        ConversationPtyWidthMode::Fixed
    );
    app.save_settings();
    app.wait_for_settings_io();
    let reloaded_on = Config::load(Some(&app.config_path)).expect("reload fixed store");
    assert_eq!(
        reloaded_on.features.conversation_pty_width,
        ConversationPtyWidthMode::Fixed
    );

    // Turn Conversation view off -> row disappears immediately.
    let output_on = window_frame(&ctx, &mut app, viewport, Vec::new());
    let conv_sw = find_switch_near_label(&output_on, "Conversation view for agent panels");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(conv_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output_hidden = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(!app.template_config.features.conversation_view);
    assert!(
        find_text(&output_hidden, ROW_TITLE).is_none(),
        "Keep a wide terminal row must hide when conversation_view is off"
    );
    assert!(
        painted_texts(&output_hidden)
            .iter()
            .all(|(text, _)| !text.starts_with(ROW_TEXT_PREFIX)),
        "description must hide when conversation_view is off"
    );

    // Turn Conversation view back on -> row returns.
    let conv_sw_back = find_switch_near_label(&output_hidden, "Conversation view for agent panels");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(conv_sw_back));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output_shown = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(app.template_config.features.conversation_view);
    assert!(
        find_text(&output_shown, ROW_TITLE).is_some(),
        "Keep a wide terminal row must reappear when conversation_view turns back on"
    );
}

#[test]
fn fresh_default_store_latches_agent_panel_and_settings_toggle_resizes_terminal_live() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1440.0_f32, 960.0];

    let ws = app.board.create_workspace("tide-pool");
    let quiet_script = write_quiet_agent_script(temp.path(), "pty-width-resize.sh", None);
    let make_opts = |kind: PanelKind, pos: [f32; 2]| PanelOptions {
        kind,
        command: Some(quiet_script.clone()),
        cwd: Some(temp.path().to_path_buf()),
        position: Some(pos),
        size: Some([380.0, 320.0]),
        ..PanelOptions::default()
    };
    let agent_id = app
        .create_panel_with_options(make_opts(PanelKind::Claude, [40.0, 40.0]), ws)
        .expect("create agent panel");
    let shell_id = app
        .create_panel_with_options(make_opts(PanelKind::Shell, [460.0, 40.0]), ws)
        .expect("create shell panel");
    app.settle_panel_starts();

    let dims = |app: &crate::app::HorizonApp, id: horizon_core::PanelId| {
        let term = app
            .board
            .panel(id)
            .and_then(horizon_core::Panel::terminal)
            .expect("term");
        (term.rows(), term.cols())
    };
    let floor = (CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS);
    assert_eq!(
        dims(&app, agent_id),
        floor,
        "fresh store default fixed must latch new narrow agent panel at 30x120"
    );
    let shell_dims_before = dims(&app, shell_id);
    assert!(
        shell_dims_before.1 < floor.1,
        "shell panel must follow its narrow panel width, got {shell_dims_before:?}"
    );

    // Switch agent panel to Terminal view: keeps 30x120 and enables horizontal scroll below 60 cols.
    app.set_panel_conversation_view(&ctx, agent_id, PanelView::Terminal);
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(dims(&app, agent_id), floor);
    assert!(
        app.panel_render_caches
            .terminal_scroll_state
            .get(&agent_id)
            .is_some_and(|s| s.last_max_col0() > 0),
        "narrow latched agent panel in Terminal view must have horizontal overflow"
    );

    // Turn off "Keep a wide terminal in agent panels" in Settings: live preview resizes
    // the latched agent panel down to its panel size while leaving the shell panel unchanged.
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());
    let wide_sw = find_switch_near_label(&output, ROW_TITLE);
    let _ = window_frame(&ctx, &mut app, viewport, click_at(wide_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert_eq!(
        app.template_config.features.conversation_pty_width,
        ConversationPtyWidthMode::FollowPanel
    );
    assert!(
        dims(&app, agent_id).1 < floor.1,
        "turning off Keep a wide terminal must resize agent panel back to panel width, got {:?}",
        dims(&app, agent_id)
    );
    assert_eq!(
        dims(&app, shell_id),
        shell_dims_before,
        "shell panel must stay unaffected"
    );

    end_board_programs(&mut app);
}

#[test]
fn settings_window_open_and_closed_request_zero_idle_repaints_with_default_fixed() {
    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    isolate_startup_background_workers(&mut app);
    app.initial_pan_done = true;
    app.minimap_visible = false;
    let viewport = [1440.0_f32, 960.0];

    let ws = app.board.create_workspace("tide-pool");
    let quiet_script = write_quiet_agent_script(temp.path(), "pty-width-idle.sh", Some("READY"));
    let agent_id = app
        .create_panel_with_options(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some(quiet_script),
                cwd: Some(temp.path().to_path_buf()),
                position: Some([40.0, 40.0]),
                size: Some([380.0, 320.0]),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("create agent panel");
    app.settle_panel_starts();
    wait_for_panel_ready(&mut app, agent_id, "READY", Duration::from_secs(15));
    assert!(
        !app.board.panel(agent_id).expect("agent panel").child_exited(),
        "quiet agent script must stay running across idle checks"
    );
    app.set_panel_conversation_view(&ctx, agent_id, PanelView::Terminal);
    app.wait_for_settings_io();

    let sub_second_repaints = Arc::new(AtomicUsize::new(0));
    let cb_repaints = Arc::clone(&sub_second_repaints);
    ctx.set_request_repaint_callback(move |info| {
        if info.delay < Duration::from_secs(1) {
            cb_repaints.fetch_add(1, Ordering::Relaxed);
        }
    });

    let mut t = 1.0_f64;
    let step_frame = |app: &mut crate::app::HorizonApp, t: &mut f64| {
        *t += 0.25;
        let mut input = raw_input(viewport, None);
        input.time = Some(*t);
        run_app_frame_with_input(&ctx, app, input)
    };
    let assert_sixty_idle_frames = |app: &mut crate::app::HorizonApp, t: &mut f64, label: &str| {
        app.wait_for_settings_io();
        settle_startup_background_work(app, &[], |app| {
            let _ = step_frame(app, t);
        });
        for _ in 0..4 {
            let _ = step_frame(app, t);
        }
        settle_startup_background_work(app, &[], |app| {
            let _ = step_frame(app, t);
        });
        sub_second_repaints.store(0, Ordering::Relaxed);
        for frame_idx in 0..60 {
            let output = step_frame(app, t);
            let delay = output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .map_or(Duration::MAX, |vp| vp.repaint_delay);
            assert!(
                delay >= Duration::from_secs(1),
                "{label}: idle frame {frame_idx} requested sub-second repaint {delay:?} (causes={:?})",
                ctx.repaint_causes()
            );
        }
        assert_eq!(
            sub_second_repaints.load(Ordering::Relaxed),
            0,
            "{label}: 60 idle frames must request 0 sub-second repaints"
        );
    };

    // 1. Settings closed.
    assert_sixty_idle_frames(&mut app, &mut t, "settings closed");

    // 2. Settings open on Agents tab (showing the new Keep a wide terminal row).
    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    assert_sixty_idle_frames(&mut app, &mut t, "settings open on Agents");

    // 3. Settings closed again.
    app.toggle_settings();
    assert_sixty_idle_frames(&mut app, &mut t, "settings closed again");
    assert!(
        !app.board.panel(agent_id).expect("agent panel").child_exited(),
        "quiet agent script must still be running after all idle checks"
    );

    end_board_programs(&mut app);
}

#[test]
fn agents_section_renders_auto_save_files_only_when_conversation_view_on_and_persists() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    app.initial_pan_done = true;
    app.root_viewport_stabilizer = None;
    let viewport = [1440.0_f32, 1100.0];

    assert!(
        app.template_config.features.conversation_auto_save_files,
        "conversation_auto_save_files must default to true"
    );

    app.toggle_settings();
    if let Some(editor) = app.settings.as_mut() {
        editor.active_tab = SettingsTab::Agents;
    }
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    let output = window_frame(&ctx, &mut app, viewport, Vec::new());

    let why_label = find_text(&output, "Show why strip").expect("Show why strip row");
    let auto_label =
        find_text(&output, "Save sent files automatically").expect("Save sent files automatically row must render");
    assert!(
        auto_label.min.y > why_label.max.y,
        "Save sent files automatically row must sit below Show why strip"
    );

    let auto_sw = find_switch_near_label(&output, "Save sent files automatically");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(auto_sw));
    let _ = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(!app.template_config.features.conversation_auto_save_files);
    app.save_settings();
    app.wait_for_settings_io();

    let reloaded =
        Config::load(Some(&app.config_path)).expect("reload store after turning off conversation_auto_save_files");
    assert!(
        !reloaded.features.conversation_auto_save_files,
        "turning off Save sent files automatically must persist explicit false across reloads"
    );

    let conv_sw = find_switch_near_label(&output, "Conversation view for agent panels");
    let _ = window_frame(&ctx, &mut app, viewport, click_at(conv_sw));
    let output_conv_off = window_frame(&ctx, &mut app, viewport, Vec::new());
    assert!(
        find_text(&output_conv_off, "Save sent files automatically").is_none(),
        "Save sent files automatically must hide when conversation_view is off"
    );
}
