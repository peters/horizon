use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect, ViewportId};
use horizon_core::{
    ConversationFallback, Panel, PanelContent, PanelId, PanelKind, PanelView, RuntimeState, StartupDecision, Terminal,
};

use super::super::panel_chrome::segment_tooltip;
use super::super::test_support::{
    find_conversation_embed, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_failed_conversation_embed, settle_startup_background_work, test_app_with_config_and_startup,
};
use crate::app::HorizonApp;

mod view_frame;

const VIEWPORT: [f32; 2] = [1280.0, 820.0];

/// Committed synthetic Claude Code transcript with prose, tool calls, table, and code block.
const SYNTHETIC_CLAUDE_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/c20-claude-layout.txt");

/// Synthetic Claude Code terminal transcript (with prose, tool call, code, and https link).
const SYNTHETIC_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[38;2;228;233;244m\xe2\x9d\xaf Check the harbour tide table offset in tide-core.\r\n\
\r\n\
\xe2\x8f\xba Read(crates/tide-core/src/table.rs)\r\n\
  \xe2\x8e\xbf  Read 42 lines\r\n\
\r\n\
\xe2\x8f\xba The Oslo tide table shifts by one hour on 25 October.\r\n\
  See \x1b]8;;https://example.com/tides\x07https://example.com/tides\x1b]8;;\x07 for details.\r\n\
\r\n\
  ```rust\r\n\
  pub fn offset_minutes() -> i32 { 60 }\r\n\
  ```\r\n\
\r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
\xe2\x9d\xaf \r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n";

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

fn wait_for_conversation_doc(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let _output = frame(ctx, app, Vec::new());
        let ready = app
            .board
            .panel(panel_id)
            .is_some_and(|panel| panel.conversation().current().is_some());
        if ready {
            // Run two settle frames so virtual-list height measurement and
            // tail-follow scroll offsets stabilize before hit-testing.
            let _ = frame(ctx, app, Vec::new());
            return frame(ctx, app, Vec::new());
        }
        assert!(Instant::now() < deadline, "timed out waiting for conversation document");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn flag_off_hides_view_control_renders_terminal_and_never_starts_worker() {
    let mut config = fixture_config();
    config.features.conversation_view = false;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    let _ = frame(&ctx, &mut app, Vec::new());
    let output = frame(&ctx, &mut app, Vec::new());

    assert!(
        find_text_rect(&output, "Conversation").is_none(),
        "view toggle must not appear when features.conversation_view is off"
    );
    assert!(
        !app.conversation_worker.is_running(),
        "conversation worker thread must not start when flag is off"
    );
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(false),
        PanelView::Terminal
    );
}

#[test]
fn flag_on_shows_control_on_agent_panel_and_hides_on_shell_panel() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let shell_id = add_static_panel(&mut app, PanelKind::Shell, b"$ echo hello\r\nhello\r\n");
    let _ = frame(&ctx, &mut app, Vec::new());
    let shell_out = frame(&ctx, &mut app, Vec::new());
    assert!(
        find_text_rect(&shell_out, "Conversation").is_none(),
        "shell panel must never show the Conversation | Terminal control"
    );
    assert_eq!(
        app.board.panel(shell_id).expect("shell").effective_view(true),
        PanelView::Terminal
    );

    let agent_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    let agent_out = wait_for_conversation_doc(&ctx, &mut app, agent_id);
    assert!(
        find_text_rect(&agent_out, "Conversation").is_some(),
        "agent panel must show Conversation segment when flag is on"
    );
    assert!(
        find_text_rect(&agent_out, "Terminal").is_some(),
        "agent panel must show Terminal segment when flag is on"
    );
    assert!(
        find_text_rect(&agent_out, "1 tool call").is_some() || find_text_rect(&agent_out, "Oslo tide table").is_some(),
        "conversation body should render blocks from the synthetic transcript"
    );
}

#[test]
fn toggle_view_by_titlebar_click_palette_and_bound_shortcut() {
    use crate::command_registry::CommandId;

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    let output = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let dims = |app: &HorizonApp| {
        app.board
            .panel(panel_id)
            .and_then(|p| p.terminal())
            .map(|t| (t.rows(), t.cols()))
            .expect("terminal")
    };
    let view = |app: &HorizonApp, on: bool| app.board.panel(panel_id).expect("panel").effective_view(on);
    let initial_dims = dims(&app);

    // Default ships unbound: command palette lists the action without a key label.
    assert_eq!(app.shortcuts.toggle_conversation_view, None);
    let palette_entry = app
        .action_commands_cache
        .iter()
        .find(|entry| entry.id == CommandId::ToggleConversationView)
        .expect("Toggle conversation view must be in the command palette when flag is on");
    assert_eq!(
        (palette_entry.label.as_str(), palette_entry.shortcut.as_deref()),
        ("Toggle conversation view", None)
    );

    let term_rect = find_text_rect(&output, "Terminal").expect("Terminal button in titlebar");
    let _ = click_at(&ctx, &mut app, term_rect.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(view(&app, true), PanelView::Terminal);
    assert_eq!(initial_dims, dims(&app));

    // Pressing Ctrl+Shift+T while unbound must NOT toggle the view.
    let press_ctrl_shift_t = |ctx: &egui::Context, app: &mut HorizonApp| {
        for pressed in [true, false] {
            let _ = frame(
                ctx,
                app,
                vec![Event::Key {
                    key: Key::T,
                    physical_key: Some(Key::T),
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
                }],
            );
        }
    };
    press_ctrl_shift_t(&ctx, &mut app);
    assert_eq!(view(&app, true), PanelView::Terminal);

    // Executing the command palette action toggles back to Conversation.
    app.execute_command(&ctx, &CommandId::ToggleConversationView);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(view(&app, true), PanelView::Conversation);

    // Binding a key enables the shortcut; turning the flag off removes it from the palette and stops routing.
    // Even if a prior view-preference save finishes concurrently on the settings worker thread,
    // its stale Saved reply must not clobber the newly bound shortcut between presses.
    let mut cfg = app.template_config.clone();
    cfg.shortcuts.toggle_conversation_view = "Ctrl+Shift+T".to_string();
    app.apply_runtime_config(&cfg);
    app.wait_for_settings_io();
    assert_eq!(app.template_config.shortcuts.toggle_conversation_view, "Ctrl+Shift+T");
    assert!(app.shortcuts.toggle_conversation_view.is_some());
    press_ctrl_shift_t(&ctx, &mut app);
    assert_eq!(view(&app, true), PanelView::Terminal);
    press_ctrl_shift_t(&ctx, &mut app);
    assert_eq!(view(&app, true), PanelView::Conversation);

    cfg.features.conversation_view = false;
    app.apply_runtime_config(&cfg);
    assert!(
        !app.action_commands_cache
            .iter()
            .any(|entry| entry.id == CommandId::ToggleConversationView)
    );
    press_ctrl_shift_t(&ctx, &mut app);
    assert_eq!(view(&app, false), PanelView::Terminal);
}

#[test]
fn fallback_reasons_fall_back_to_terminal_and_explain_in_tooltip() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    // Plain shell-like text with no Claude markers -> NoConversationForm.
    let no_form_id = add_static_panel(&mut app, PanelKind::Claude, b"just plain output line 1\r\nline 2\r\n");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let _ = frame(&ctx, &mut app, Vec::new());
        let reason = app
            .board
            .panel(no_form_id)
            .expect("panel")
            .conversation()
            .fallback_reason();
        if reason == Some(ConversationFallback::NoConversationForm) {
            break;
        }
        assert!(Instant::now() < deadline, "expected NoConversationForm, got {reason:?}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Alternate screen via synced mirror state -> AlternateScreen fallback.
    let ws = app.board.active_workspace.expect("workspace");
    let (alt_term, alt_handle) = Terminal::spawn_synced_mirror(40, 120, 2000);
    let mut mirror_state = horizon_core::sync::SyncPanelMirrorState::new("home", "alt-1");
    let mut snap = horizon_core::sync::SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("home".into(), "alt-1".into(), 1, 1);
    (snap.rows, snap.cols, snap.lines) = (40, 120, vec!["Full screen viewer".to_owned()]);
    snap.input_modes = 1 << 8; // INPUT_MODE_ALT_SCREEN
    let _ = mirror_state.apply_screen_snapshot(&snap);
    assert!(alt_handle.apply_mirror_state(&mirror_state));
    let alt_id = PanelId(99);
    let mut alt_panel = Panel::from_content(alt_id, ws, PanelKind::Claude, PanelContent::Terminal(alt_term));
    alt_panel.layout.position = [40.0, 40.0];
    alt_panel.layout.size = [760.0, 560.0];
    app.board.panels.push(alt_panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(alt_id);
    app.board.focus(alt_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(alt_id).expect("panel").conversation().fallback_reason(),
        Some(ConversationFallback::AlternateScreen)
    );

    let shortcut = app.shortcuts.toggle_conversation_view;
    assert_eq!(shortcut, None);
    let alt_tip = segment_tooltip(
        PanelView::Conversation,
        Some(ConversationFallback::AlternateScreen),
        shortcut,
        false,
    );
    assert!(alt_tip.contains("full-screen") && !alt_tip.contains('('), "{alt_tip}");
    let no_form_tip = segment_tooltip(
        PanelView::Conversation,
        Some(ConversationFallback::NoConversationForm),
        shortcut,
        false,
    );
    assert!(
        no_form_tip.contains("no conversation") && !no_form_tip.contains('('),
        "{no_form_tip}"
    );
    let bound = horizon_core::ShortcutBinding::parse("Ctrl+Shift+T").expect("valid shortcut");
    let bound_tip = segment_tooltip(PanelView::Terminal, None, Some(bound), false);
    assert!(bound_tip.contains("Shift+T)"), "{bound_tip}");
}

#[test]
fn switching_views_preserves_conversation_and_terminal_scroll_positions() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    // Build a tall transcript so both terminal and conversation can scroll.
    let mut tall = Vec::new();
    for i in 0..45 {
        tall.extend_from_slice(
            format!("\x1b[38;2;228;233;244m\u{276f} Turn {i} question about tide offsets\r\n\r\n\u{23fa} Turn {i} answer with enough text to occupy vertical height.\r\n\r\n").as_bytes(),
        );
    }
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, &tall);
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);

    // Scroll conversation view up from the bottom and let ScrollArea settle.
    if let Some(view) = app.panel_render_caches.conversation_views.get_mut(&panel_id) {
        view.set_scroll_offset_y(80.0);
    }
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, Vec::new());
    let conv_offset_before = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view")
        .scroll_offset_y();

    // Switch to Terminal and scroll terminal up.
    assert!(
        app.board
            .panel_mut(panel_id)
            .expect("panel")
            .set_view(PanelView::Terminal)
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .terminal_mut()
        .expect("terminal")
        .scroll_scrollback_by(5);
    let term_offset_before = app
        .board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .scrollback();
    assert!(term_offset_before > 0, "terminal should be scrolled up");

    // Switch back to Conversation and back to Terminal: both offsets must survive.
    assert!(
        app.board
            .panel_mut(panel_id)
            .expect("panel")
            .set_view(PanelView::Conversation)
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    let conv_offset_after = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conv view")
        .scroll_offset_y();
    assert!(
        (conv_offset_before - conv_offset_after).abs() < 2.0,
        "conversation scroll position changed across view toggle: {conv_offset_before} vs {conv_offset_after}"
    );
    let term_offset_after = app
        .board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .scrollback();
    assert_eq!(term_offset_before, term_offset_after);
}

#[test]
fn idle_conversation_panel_does_not_continuously_repaint() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    settle_startup_background_work(&mut app, &[panel_id], |app| drop(frame(&ctx, app, Vec::new())));

    let base_time = ctx.input(|input| input.time) + 1.0;
    let mut last_delay = Duration::ZERO;
    for step in 1..=8 {
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(base_time + f64::from(step) * 0.5);
        let output = run_app_frame_with_input(&ctx, &mut app, input);
        last_delay = output
            .viewport_output
            .get(&ViewportId::ROOT)
            .map_or(Duration::ZERO, |vp| vp.repaint_delay);
    }
    assert!(
        last_delay > Duration::ZERO,
        "idle conversation panel should not request immediate continuous repaints (delay={last_delay:?})"
    );
}

#[test]
fn copy_code_button_in_conversation_writes_code_to_clipboard() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let fixture_ansi = SYNTHETIC_CLAUDE_FIXTURE.replace("\\x1b", "\x1b").replace('\n', "\r\n");
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, fixture_ansi.as_bytes());
    // Fit the panel height within the 1280x820 test viewport so the tail-followed
    // code block's Copy button stays visible above the mounted composer.
    app.board.panel_mut(panel_id).expect("panel").layout.size = [760.0, 480.0];
    let output = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let copy_rect = find_text_rect(&output, "Copy").expect("Copy button on code block");
    let copy_out = click_at(&ctx, &mut app, copy_rect.center());
    let copied: Vec<String> = copy_out
        .platform_output
        .commands
        .into_iter()
        .filter_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        !copied.is_empty(),
        "expected Copy button to copy code text, got {copied:?}"
    );
}

#[test]
fn view_override_round_trips_through_runtime_state_snapshot() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, _ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    assert!(
        app.board
            .panel_mut(panel_id)
            .expect("panel")
            .set_view(PanelView::Terminal)
    );

    let snapshot = RuntimeState::from_board(&app.board, app.window_config.clone(), app.canvas_view);
    assert_eq!(snapshot.workspaces[0].panels[0].view, Some(PanelView::Terminal));

    let yaml = snapshot.to_yaml().expect("serialize");
    let restored = RuntimeState::from_yaml(&yaml).expect("deserialize");
    assert_eq!(restored.workspaces[0].panels[0].view, Some(PanelView::Terminal));
    let opts = restored.workspaces[0].panels[0].to_panel_options(&config.browser);
    assert_eq!(opts.view, Some(PanelView::Terminal));
}

#[test]
fn link_click_in_mirrored_conversation_routes_through_terminal_link_opener() {
    use crate::terminal_widget::open_terminal_target;

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let ws = app.board.create_workspace("tide-pool");
    let (terminal, _handle) = Terminal::spawn_synced_mirror(24, 80, 1000);
    let panel_id = PanelId(99);
    let panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("ws").add_panel(panel_id);
    let panel = app.board.panel(panel_id).expect("panel");
    // Verify the shared terminal link opener is wired and handles mirrored file targets cleanly.
    open_terminal_target(&ctx, panel, "/home/demo/report.txt");
    let click = crate::terminal_widget::take_home_file_click(&ctx);
    assert_eq!(
        click.map(|(id, target, _)| (id, target)),
        Some((panel_id, "/home/demo/report.txt".to_owned()))
    );
}

const SYNTHETIC_CLAUDE_QUESTION_FIXTURE: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/terminal/q1-single-two-options.txt");

#[test]
fn claude_question_card_renders_in_wide_and_narrow_panel_without_border_fragments() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let fixture_ansi = SYNTHETIC_CLAUDE_QUESTION_FIXTURE
        .replace("\\x1b", "\x1b")
        .replace("\\x20", " ")
        .replace('\n', "\r\n");

    for (label, panel_width, cols) in [("wide", 780.0_f32, 100_u16), ("narrow", 380.0_f32, 46_u16)] {
        let ws = app
            .board
            .active_workspace
            .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
        let terminal = Terminal::new_static(36, cols, 2000, false, fixture_ansi.as_bytes(), false);
        let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
        let panel_id = PanelId(next_id);
        let mut panel = Panel::from_content(panel_id, ws, PanelKind::Claude, PanelContent::Terminal(terminal));
        panel.layout.position = [40.0, 40.0];
        // Add 42 px over the original 320 px fixture to keep the same body height under the 76 px two-row head.
        panel.layout.size = [panel_width, 362.0];
        app.board.panels.push(panel);
        app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
        app.board.focus(panel_id);

        let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        let doc = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .current()
            .expect("question doc");
        assert!(
            doc.blocks
                .iter()
                .any(|b| matches!(b.body, horizon_conversation::BlockBody::Question(_))),
            "{label} panel ({cols} cols) must parse Question block, got {:?}",
            doc.blocks
        );

        let texts: Vec<String> = collect_texts(&output).into_iter().map(|(t, _)| t).collect();
        assert!(
            texts.iter().any(|t| t.contains("Which storage backend should we use")),
            "{label} panel must render question card title"
        );
        assert!(
            texts.iter().any(|t| t.contains("SQLite (Recommended)")),
            "{label} panel must render selected option"
        );
        assert!(
            texts.iter().any(|t| t.contains("Enter to select")),
            "{label} panel must render question hint line; got {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|t| t.contains('┌') || t.contains('└') || t.contains('│')),
            "{label} panel must not show box-drawing border fragments, got {texts:?}"
        );

        app.board.close_panel(panel_id);
        app.panel_render_caches.conversation_views.remove(&panel_id);
    }
}

fn stream_and_wait_for_revision(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, bytes: &[u8]) {
    let prev_rev = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc")
        .revision;
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(bytes);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let _ = frame(ctx, app, Vec::new());
        if app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .current()
            .is_some_and(|d| d.revision > prev_rev)
        {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for streamed doc revision");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn streaming_output_follows_tail_and_jump_to_live_resumes_after_scroll_up() {
    use std::fmt::Write as _;

    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );

    let mut initial = String::from("\x1b[38;2;228;233;244m\u{276f} Stream tide observations.\r\n\r\n");
    for i in 1..=18 {
        let _ = write!(
            initial,
            "\u{23fa} Harbour observation turn {i}: tide level measured cleanly at station {i}.\r\n\r\n"
        );
    }
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, initial.as_bytes());
    app.board.panel_mut(panel_id).expect("panel").layout.size = [720.0, 320.0];
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());

    assert!(
        app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("conversation view")
            .is_following_tail()
    );

    // Stream a new turn while following -> view stays in follow-tail mode and shows new text.
    stream_and_wait_for_revision(
        &ctx,
        &mut app,
        panel_id,
        b"\xe2\x8f\xba Streamed turn 19: fresh harbour reading arrived.\r\n\r\n",
    );
    let after_stream = frame(&ctx, &mut app, Vec::new());
    assert!(
        app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .is_following_tail()
    );
    let turn19_rect =
        find_text_rect(&after_stream, "Streamed turn 19").expect("streamed tail block must be visible when following");

    // Hover inside the panel body first so canvas_scroll targets this panel, then wheel up.
    let panel_center = turn19_rect.center();
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(panel_center)]);
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::PointerMoved(panel_center),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::Vec2::new(0.0, 320.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
                source: egui::MouseWheelSource::Trackpad,
            },
        ],
    );
    let mut scrolled_out = frame(&ctx, &mut app, Vec::new());
    for _ in 0..30 {
        scrolled_out = frame(&ctx, &mut app, Vec::new());
    }
    let jump_rect = find_text_rect(&scrolled_out, "Jump to live").expect("Jump to live pill must appear");
    let offset_before = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("view")
        .scroll_offset_y();

    // Stream another turn while scrolled up -> must NOT jump back to tail.
    stream_and_wait_for_revision(
        &ctx,
        &mut app,
        panel_id,
        b"\xe2\x8f\xba Streamed turn 20: arrives while reading history.\r\n\r\n",
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    let view_ref = app.panel_render_caches.conversation_views.get(&panel_id).expect("view");
    assert!(!view_ref.is_following_tail());
    assert!((view_ref.scroll_offset_y() - offset_before).abs() < 2.0);

    // Click 'Jump to live' -> animates smoothly to turn 20 within 220 ms and resumes follow-tail.
    let _ = click_at(&ctx, &mut app, jump_rect.center());
    let mut after_jump = frame(&ctx, &mut app, Vec::new());
    for _ in 0..15 {
        if !app.panel_render_caches.conversation_views[&panel_id].is_scroll_animating() {
            break;
        }
        after_jump = frame(&ctx, &mut app, Vec::new());
    }
    assert!(app.panel_render_caches.conversation_views[&panel_id].is_following_tail());
    assert!(
        find_text_rect(&after_jump, "Streamed turn 20").is_some(),
        "Jump to live must bring latest streamed turn into view"
    );
}

#[test]
fn resizing_panel_wide_to_narrow_and_back_preserves_content_and_scroll() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let fixture_ansi = SYNTHETIC_CLAUDE_FIXTURE
        .replace("\\x1b", "\x1b")
        .replace("\\x20", " ")
        .replace('\n', "\r\n");
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, fixture_ansi.as_bytes());
    app.board.panel_mut(panel_id).expect("panel").layout.size = [780.0, 420.0];
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());

    // Scroll up partway and record scroll state.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("view")
        .set_scroll_offset_y(120.0);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(
        !app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .is_following_tail()
    );

    // Resize narrow, render two frames, then resize back wide.
    app.board.panel_mut(panel_id).expect("panel").layout.size = [380.0, 420.0];
    let _ = frame(&ctx, &mut app, Vec::new());
    let narrow_out = frame(&ctx, &mut app, Vec::new());
    assert!(
        !collect_texts(&narrow_out).is_empty(),
        "narrow resized panel must keep conversation content"
    );
    assert!(
        !app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .is_following_tail(),
        "narrow resize must preserve scrolled-up state"
    );

    app.board.panel_mut(panel_id).expect("panel").layout.size = [780.0, 420.0];
    let _ = frame(&ctx, &mut app, Vec::new());
    let wide_out = frame(&ctx, &mut app, Vec::new());
    assert!(
        !collect_texts(&wide_out).is_empty(),
        "restored wide panel must keep conversation content"
    );
    assert!(
        !app.panel_render_caches
            .conversation_views
            .get(&panel_id)
            .expect("view")
            .is_following_tail(),
        "restored wide resize must preserve scrolled-up state"
    );
}

#[test]
fn alternate_screen_round_trip_falls_back_to_terminal_and_restores_same_ids() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT);
    let _ = wait_for_conversation_doc(&ctx, &mut app, panel_id);

    let ids_before: Vec<_> = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc before alt screen")
        .blocks
        .iter()
        .map(|block| block.id)
        .collect();
    assert!(!ids_before.is_empty());

    // Enter alternate screen (e.g. less/vim).
    std::thread::sleep(Duration::from_millis(60));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049h\x1b[2J\x1b[HFull screen pager line\r\n");

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let out = frame(&ctx, &mut app, Vec::new());
        let reason = app
            .board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .fallback_reason();
        if reason == Some(ConversationFallback::AlternateScreen) {
            assert!(
                find_text_rect(&out, "Full screen pager line").is_some(),
                "terminal view must paint alternate-screen content"
            );
            break;
        }
        assert!(Instant::now() < deadline, "expected AlternateScreen, got {reason:?}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Exit alternate screen -> conversation returns with the exact same block IDs.
    std::thread::sleep(Duration::from_millis(60));
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"\x1b[?1049l");

    let out = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    assert_eq!(
        app.board
            .panel(panel_id)
            .expect("panel")
            .conversation()
            .fallback_reason(),
        None
    );
    assert!(
        find_text_rect(&out, "Oslo tide table").is_some() && find_text_rect(&out, "Copy").is_some(),
        "conversation body must render again after exiting alternate screen"
    );
    let ids_after: Vec<_> = app
        .board
        .panel(panel_id)
        .expect("panel")
        .conversation()
        .current()
        .expect("doc after alt screen")
        .blocks
        .iter()
        .map(|block| block.id)
        .collect();
    assert_eq!(ids_after, ids_before, "block IDs must stay identical after alt screen");
}

#[test]
fn embed_block_renders_with_placeholder_frame_without_crashing() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let sample = concat!(
        "\u{276f} Show the tide chart.\r\n",
        "\r\n",
        "\u{23fa} Here is the rendered chart:\r\n",
        "\r\n",
        "  ![Tide pool chart](/home/demo/tide-pool/chart.png)\r\n",
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, sample.as_bytes());
    let out = wait_for_conversation_doc(&ctx, &mut app, panel_id);
    let asset = horizon_conversation::AssetRef::new("/home/demo/tide-pool/chart.png");
    let embed = find_conversation_embed(&app, panel_id, &asset).expect("expected document to contain an Embed node");
    let (settled_out, failure) = settle_failed_conversation_embed(&mut app, panel_id, &embed, Some(out), |app| {
        frame(&ctx, app, Vec::new())
    });
    assert!(
        matches!(
            failure,
            horizon_core::conversation_assets::ImageLoadFailure::Missing
                | horizon_core::conversation_assets::ImageLoadFailure::Refused
        ),
        "non-existent embed must settle to Missing or Refused, got {failure:?}"
    );
    assert!(
        find_text_rect(&settled_out, "chart.png").is_some(),
        "settled embed block must render the sanitized file name"
    );
    assert!(
        find_text_rect(&settled_out, "Image unavailable").is_some(),
        "settled embed block must render 'Image unavailable'"
    );
}
