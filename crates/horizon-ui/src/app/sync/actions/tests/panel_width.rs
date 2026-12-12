use std::fs;

use super::{Context, Duration, Instant, PanelKind, PanelOptions, PresetConfig, SyncBoardAction, SyncBoardActionKind};
use super::{SyncCreatePanelAction, SyncInputOutcome, SyncPanelKind, fit_act, term_size, test_app};
use crate::app::bootstrap::configure_fonts;
use crate::app::panels::{PanelBodyInsets, panel_body_size_for_panel_size};
use crate::terminal_widget::viewport_for_available_space;

use horizon_core::{CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, ConversationPtyWidthMode};

#[test]
fn away_agent_starts_at_the_arranged_panel_width_without_a_home_frame() {
    check_initial_grid(true, ConversationPtyWidthMode::Fixed);
    check_initial_grid(true, ConversationPtyWidthMode::FollowPanel);
}

#[test]
fn local_agent_starts_at_the_panel_width_before_its_first_frame() {
    check_initial_grid(false, ConversationPtyWidthMode::Fixed);
    check_initial_grid(false, ConversationPtyWidthMode::FollowPanel);
}

fn check_initial_grid(remote: bool, mode: ConversationPtyWidthMode) {
    let (temp, mut app) = test_app();
    if mode == ConversationPtyWidthMode::Fixed {
        assert_eq!(app.template_config.features.conversation_pty_width, mode);
    } else {
        app.template_config.features.conversation_pty_width = mode;
    }
    let ctx = Context::default();
    let ws = app.board.create_workspace("Work");
    app.board.workspace_mut(ws).expect("workspace").cwd = Some(temp.path().to_path_buf());
    if remote {
        let sibling = app.board.create_panel(PanelOptions::default(), ws).expect("sibling");
        assert!(app.board.resize_panel(sibling, [980.0, 490.0]));
    }

    let preset = PresetConfig {
        name: "Width probe".into(),
        alias: None,
        kind: PanelKind::OpenCode,
        command: Some("/bin/sh".into()),
        args: vec!["-c".into(), "stty size > first-size && exec cat".into()],
        resume: horizon_core::PanelResume::Fresh,
        ssh_connection: None,
    };
    if remote {
        app.presets = vec![preset];
        let create = SyncCreatePanelAction {
            workspace_id: app.board.workspace(ws).expect("workspace").local_id.clone(),
            kind: SyncPanelKind::OpenCode as i32,
            name: "Width probe".into(),
            ..Default::default()
        };
        let (outcome, detail) = app.execute_inbound_board_action(
            &ctx,
            "away",
            SyncBoardAction {
                action: Some(SyncBoardActionKind::CreatePanel(create)),
            },
        );
        assert_eq!(outcome, SyncInputOutcome::Delivered, "{detail}");
    } else {
        app.add_panel_to_workspace(&ctx, ws, preset, None);
    }
    let panel = app.board.panels.last().expect("new panel");
    let id = panel.id;
    let local_id = panel.local_id.clone();
    let body = panel_body_size_for_panel_size(
        panel.layout.size.into(),
        app.panel_has_row2(panel),
        PanelBodyInsets::ZERO,
        1.0,
    );
    let waiting_size = term_size(&app, id);

    // Measure the widget on a separate display context; the home has never painted.
    let display = Context::default();
    display.set_fonts(configure_fonts());
    display.begin_pass(egui::RawInput::default());
    let measured = viewport_for_available_space(&display, body);
    display.end_pass().textures_delta.clear();
    let (expected_rows, expected_cols) = match mode {
        ConversationPtyWidthMode::Fixed => (
            measured.rows.max(CONVERSATION_MIN_PTY_ROWS),
            measured.cols.max(CONVERSATION_MIN_PTY_COLS),
        ),
        ConversationPtyWidthMode::FollowPanel => (measured.rows, measured.cols),
    };
    let expected_grid = Some((expected_rows, expected_cols));

    // The child must read the right size before applying the worker result can resize its PTY.
    let marker = temp.path().join("first-size");
    let deadline = Instant::now() + Duration::from_secs(5);
    let first_size = loop {
        if let Ok(text) = fs::read_to_string(&marker)
            && !text.trim().is_empty()
        {
            break text;
        }
        assert!(Instant::now() < deadline, "the agent did not record its first PTY size");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(first_size.trim(), format!("{expected_rows} {expected_cols}"));
    assert_eq!(waiting_size, expected_grid);
    app.settle_panel_starts();
    assert_eq!(term_size(&app, id), expected_grid);
    assert!(!app.sync.has_active_home_fit_lease(id));
    if remote {
        let now = Instant::now();
        let (fit, _) = app.exec_fit_panel("away", &fit_act(&local_id, 20, 72, false), now);
        assert_eq!(fit, SyncInputOutcome::Delivered);
        assert_eq!(term_size(&app, id), Some((20, 72)));
        let (release, _) = app.exec_fit_panel("away", &fit_act(&local_id, 0, 0, true), now);
        assert_eq!(release, SyncInputOutcome::Delivered);
        assert_eq!(term_size(&app, id), expected_grid);
    }
    app.board.shutdown_terminal_panels();
}
