use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect};
use horizon_core::{
    ConversationFallback, Panel, PanelContent, PanelId, PanelKind, PanelOptions, PanelView, RuntimeState,
    StartupDecision, Terminal,
};

use super::super::test_support::{
    end_board_programs, fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};
use crate::app::HorizonApp;
use crate::command_registry::CommandId;

const VIEWPORT: [f32; 2] = [1280.0, 820.0];

fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn click_at(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) -> FullOutput {
    let _ = frame(
        ctx,
        app,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    )
}

fn collect_texts(output: &FullOutput) -> Vec<(String, Rect)> {
    let mut found = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut found);
    }
    found
}

fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Text(text_shape) => {
            let text = text_shape.galley.text().to_owned();
            let rect = text_shape.visual_bounding_rect();
            out.push((text, rect));
        }
        egui::Shape::Vec(shapes) => {
            for inner in shapes {
                collect_shape_texts(inner, out);
            }
        }
        _ => {}
    }
}

fn find_text_rect(output: &FullOutput, needle: &str) -> Option<Rect> {
    collect_texts(output)
        .into_iter()
        .find(|(text, _)| text.contains(needle))
        .map(|(_, rect)| rect)
}

fn add_static_panel(app: &mut HorizonApp, kind: PanelKind, replay: &[u8]) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = [760.0, 560.0];
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn create_new_panel(app: &mut HorizonApp, kind: PanelKind) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let options = PanelOptions {
        name: Some(format!("{kind:?}")),
        kind,
        command: Some("/bin/sh".to_string()),
        args: vec!["-c".to_string(), "sleep 30".to_string()],
        size: Some([760.0, 560.0]),
        ..PanelOptions::default()
    };
    app.create_panel_with_options(options, ws).expect("create new panel")
}

#[test]
fn all_seven_agent_kinds_open_in_conversation_and_non_agent_panels_hide_control() {
    // Fresh default config (no explicit conversation_view override) must default to on.
    let config = fixture_config();
    assert!(
        config.features.conversation_view,
        "fresh default config must enable conversation_view"
    );

    let agent_kinds = [
        PanelKind::Claude,
        PanelKind::Codex,
        PanelKind::OpenCode,
        PanelKind::Agy,
        PanelKind::KiloCode,
        PanelKind::Pi,
        PanelKind::Grok,
    ];
    for kind in agent_kinds {
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );
        let id = create_new_panel(&mut app, kind);
        app.board.focus(id);
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(
            app.board
                .panel(id)
                .expect("panel")
                .effective_view(app.template_config.features.conversation_view),
            PanelView::Conversation,
            "{kind:?} must open in Conversation view by default in a fresh state"
        );
        assert!(
            find_text_rect(&output, "Conversation").is_some(),
            "{kind:?} must show Conversation segment in titlebar"
        );
        assert!(
            find_text_rect(&output, "Terminal").is_some(),
            "{kind:?} must show Terminal segment in titlebar"
        );
        end_board_programs(&mut app);
    }

    for kind in [PanelKind::Shell, PanelKind::Ssh, PanelKind::Command] {
        let (_temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );
        let id = add_static_panel(&mut app, kind, b"$ echo hello\r\n");
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        assert_eq!(
            app.board
                .panel(id)
                .expect("panel")
                .effective_view(app.template_config.features.conversation_view),
            PanelView::Terminal,
            "{kind:?} must stay in Terminal view"
        );
        assert!(
            find_text_rect(&output, "Conversation").is_none(),
            "{kind:?} must never show the view control"
        );
    }
}

#[test]
fn switching_view_keeps_terminal_size_and_writes_nothing_to_pty() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    config.shortcuts.toggle_conversation_view = "Ctrl+Shift+T".to_string();
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let capture_path = temp.path().join("pty-stdin.bin");
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let options = PanelOptions {
        name: Some("Claude Code".to_string()),
        kind: PanelKind::Claude,
        command: Some("/bin/sh".to_string()),
        args: vec!["-c".to_string(), format!("cat > '{}'", capture_path.display())],
        size: Some([760.0, 560.0]),
        ..PanelOptions::default()
    };
    let panel_id = app.create_panel_with_options(options, ws).expect("spawn pty panel");
    app.settle_panel_starts();
    app.board.focus(panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    let output = frame(&ctx, &mut app, Vec::new());

    let dims = |app: &HorizonApp| {
        app.board
            .panel(panel_id)
            .and_then(|p| p.terminal())
            .map(|t| (t.rows(), t.cols()))
            .expect("terminal")
    };
    let initial_dims = dims(&app);

    // 1. Titlebar click -> Terminal.
    let term_rect = find_text_rect(&output, "Terminal").expect("Terminal button");
    let _ = click_at(&ctx, &mut app, term_rect.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Terminal
    );
    assert_eq!(dims(&app), initial_dims);

    // 2. Command palette -> Conversation.
    app.execute_command(&ctx, &CommandId::ToggleConversationView);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Conversation
    );
    assert_eq!(dims(&app), initial_dims);

    // 3. Bound shortcut -> Terminal.
    for pressed in [true, false] {
        let _ = frame(
            &ctx,
            &mut app,
            vec![Event::Key {
                key: Key::T,
                physical_key: Some(Key::T),
                pressed,
                repeat: false,
                modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
            }],
        );
    }
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Terminal
    );
    assert_eq!(dims(&app), initial_dims);

    end_board_programs(&mut app);
    let written = std::fs::read(&capture_path).unwrap_or_default();
    assert!(
        written.is_empty(),
        "switching views must write zero bytes to the agent PTY, got {written:?}"
    );
}

fn view_of(app: &HorizonApp, id: PanelId) -> PanelView {
    app.board.panel(id).expect("panel").effective_view(true)
}

#[test]
fn a_new_agent_panel_opens_in_conversation_after_another_panel_goes_to_terminal() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let by_command = create_new_panel(&mut app, PanelKind::Claude);
    let by_tab = create_new_panel(&mut app, PanelKind::Claude);
    app.board.focus(by_command);
    app.execute_command(&ctx, &CommandId::ToggleConversationView);
    app.set_panel_conversation_view(&ctx, by_tab, PanelView::Terminal);
    assert_eq!(view_of(&app, by_command), PanelView::Terminal);
    assert_eq!(view_of(&app, by_tab), PanelView::Terminal);

    let new_claude = create_new_panel(&mut app, PanelKind::Claude);
    let new_codex = create_new_panel(&mut app, PanelKind::Codex);
    let new_shell = create_new_panel(&mut app, PanelKind::Shell);
    assert_eq!(view_of(&app, new_claude), PanelView::Conversation);
    assert_eq!(view_of(&app, new_codex), PanelView::Conversation);
    assert_eq!(view_of(&app, new_shell), PanelView::Terminal);

    // The new panels leave the choice of the existing panels alone.
    assert_eq!(view_of(&app, by_command), PanelView::Terminal);
    assert_eq!(view_of(&app, by_tab), PanelView::Terminal);

    end_board_programs(&mut app);
}

#[test]
fn restart_preserves_per_panel_views_and_new_panels_open_in_conversation() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let claude_a = create_new_panel(&mut app, PanelKind::Claude);
    let claude_b = create_new_panel(&mut app, PanelKind::Claude);
    let a_local_id = app.board.panel(claude_a).expect("a").local_id.clone();
    let b_local_id = app.board.panel(claude_b).expect("b").local_id.clone();

    app.board.focus(claude_b);
    app.execute_command(&ctx, &CommandId::ToggleConversationView);

    let runtime_snapshot = RuntimeState::from_board(
        &app.board,
        horizon_core::WindowConfig::default(),
        horizon_core::CanvasViewState::default(),
    );
    end_board_programs(&mut app);

    let (_temp2, _ctx2, mut restarted) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(runtime_snapshot),
        },
    );
    let restored_view = |local_id: &str| {
        restarted
            .board
            .panels
            .iter()
            .find(|panel| panel.local_id == local_id)
            .expect("restored panel")
            .effective_view(true)
    };
    assert_eq!(restored_view(&a_local_id), PanelView::Conversation);
    assert_eq!(restored_view(&b_local_id), PanelView::Terminal);

    let new_claude = create_new_panel(&mut restarted, PanelKind::Claude);
    assert_eq!(view_of(&restarted, new_claude), PanelView::Conversation);

    end_board_programs(&mut restarted);
}

#[test]
fn flag_off_keeps_new_agent_panels_in_terminal_and_ignores_the_view_command() {
    let mut config = fixture_config();
    config.features.conversation_view = false;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let panel_id = create_new_panel(&mut app, PanelKind::Claude);
    app.board.focus(panel_id);
    app.execute_command(&ctx, &CommandId::ToggleConversationView);
    let panel = app.board.panel(panel_id).expect("panel");
    assert_eq!(panel.view_override(), None);
    assert_eq!(panel.effective_view(false), PanelView::Terminal);

    let mut next_cfg = app.template_config.clone();
    next_cfg.features.conversation_view = true;
    app.apply_runtime_config(&next_cfg);
    let new_claude = create_new_panel(&mut app, PanelKind::Claude);
    assert_eq!(view_of(&app, new_claude), PanelView::Conversation);

    end_board_programs(&mut app);
}

#[test]
fn fallback_never_changes_the_chosen_view_of_a_panel() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    // 1. NoConversationForm fallback.
    let no_form_id = add_static_panel(&mut app, PanelKind::Claude, b"plain output without markers\r\n");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let _ = frame(&ctx, &mut app, Vec::new());
        if app
            .board
            .panel(no_form_id)
            .expect("panel")
            .conversation()
            .fallback_reason()
            == Some(ConversationFallback::NoConversationForm)
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for NoConversationForm");
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2. AlternateScreen fallback.
    let ws = app.board.active_workspace.expect("workspace");
    let (alt_term, alt_handle) = Terminal::spawn_synced_mirror(40, 120, 2000);
    let mut mirror_state = horizon_core::sync::SyncPanelMirrorState::new("home", "alt-pref");
    let mut snap = horizon_core::sync::SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("home".into(), "alt-pref".into(), 1, 1);
    (snap.rows, snap.cols, snap.lines) = (40, 120, vec!["Full screen viewer".to_owned()]);
    snap.input_modes = 1 << 8;
    let _ = mirror_state.apply_screen_snapshot(&snap);
    assert!(alt_handle.apply_mirror_state(&mirror_state));
    let alt_id = PanelId(199);
    let mut alt_panel = Panel::from_content(alt_id, ws, PanelKind::Claude, PanelContent::Terminal(alt_term));
    alt_panel.layout.position = [40.0, 40.0];
    alt_panel.layout.size = [760.0, 560.0];
    app.board.panels.push(alt_panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(alt_id);
    app.board.focus(alt_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(alt_id).expect("alt").conversation().fallback_reason(),
        Some(ConversationFallback::AlternateScreen)
    );

    for id in [no_form_id, alt_id] {
        let panel = app.board.panel(id).expect("panel");
        assert_eq!(panel.view_override(), None);
        assert_eq!(panel.effective_view(true), PanelView::Conversation);
    }
}
