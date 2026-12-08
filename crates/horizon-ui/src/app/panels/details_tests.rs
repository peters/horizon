use std::path::PathBuf;

use egui::{Event, FullOutput, Key, Modifiers, OutputCommand, PointerButton, Pos2, Rect};
use horizon_core::{
    AgentSessionBinding, Panel, PanelContent, PanelId, PanelKind, RuntimeState, SshConnection, StartupDecision,
    Terminal,
};

use super::super::test_support::{
    fixture_config, raw_input, run_app_frame_with_input, test_app_with_config_and_startup,
};
use crate::app::HorizonApp;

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

fn find_text_rect_in(output: &FullOutput, needle: &str, bounds: Rect) -> Option<Rect> {
    collect_texts(output)
        .into_iter()
        .find(|(text, rect)| text == needle && bounds.contains(rect.center()))
        .map(|(_, rect)| rect)
}

fn make_headless_app() -> (tempfile::TempDir, HorizonApp, egui::Context) {
    let config = fixture_config();
    let (tmp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.sidebar_visible = false;
    app.canvas_view = horizon_core::CanvasViewState::default();
    ctx.enable_accesskit();
    (tmp, app, ctx)
}

fn add_dummy_panel(
    app: &mut HorizonApp,
    ws: horizon_core::WorkspaceId,
    id_num: u64,
    kind: PanelKind,
    title: &str,
    pos: [f32; 2],
    size: [f32; 2],
) -> PanelId {
    let panel_id = PanelId(id_num);
    let term = Terminal::new_static(24, 80, 24_000, false, b"hello world\r\n", false);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(term));
    panel.title = title.to_owned();
    panel.layout.position = pos;
    panel.layout.size = size;
    app.board.panels.push(panel);
    if let Some(workspace) = app.board.workspace_mut(ws) {
        workspace.panels.push(panel_id);
    }
    panel_id
}

#[test]
fn details_drawer_click_open_close_escape_switch_and_panel_close() {
    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Work");

    let p1 = add_dummy_panel(
        &mut app,
        ws,
        10,
        PanelKind::Shell,
        "Shell One",
        [40.0, 40.0],
        [560.0, 340.0],
    );
    let p2 = add_dummy_panel(
        &mut app,
        ws,
        11,
        PanelKind::Claude,
        "Agent Two",
        [640.0, 40.0],
        [560.0, 340.0],
    );
    app.board.focus(p2);

    // Warm up frame so panel screen rects and head layout are populated.
    let _ = frame(&ctx, &mut app, Vec::new());
    let output = frame(&ctx, &mut app, Vec::new());

    let p1_screen = *app.panel_screen_rects.get(&p1).expect("p1 screen rect");
    let p2_screen = *app.panel_screen_rects.get(&p2).expect("p2 screen rect");
    let body_before = *app.terminal_body_screen_rects.get(&p1).expect("p1 body rect before");
    let dims_before = app
        .board
        .panel(p1)
        .and_then(Panel::terminal)
        .map(|t| (t.rows(), t.cols()))
        .expect("p1 terminal dims before");

    // 1. Click Details on p1 -> opens drawer, focuses p1, body rect & dims unchanged.
    let details_p1 = find_text_rect_in(&output, "Details", p1_screen).expect("Details word on p1");
    let _ = click_at(&ctx, &mut app, details_p1.center());
    let after_open = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(p1));
    assert_eq!(app.board.focused, Some(p1), "opening drawer focuses panel");
    assert_eq!(
        app.terminal_body_screen_rects.get(&p1).copied(),
        Some(body_before),
        "drawer must not change body rectangle"
    );
    assert_eq!(
        app.board
            .panel(p1)
            .and_then(Panel::terminal)
            .map(|t| (t.rows(), t.cols())),
        Some(dims_before),
        "drawer must not change terminal dimensions"
    );
    assert!(find_text_rect_in(&after_open, "This device", p1_screen).is_some());

    // 2. Click inside the drawer -> does not start terminal selection or unfocus p1.
    let drawer_click_pos = Pos2::new(p1_screen.min.x + 80.0, p1_screen.min.y + 60.0);
    let _ = click_at(&ctx, &mut app, drawer_click_pos);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.board.focused, Some(p1));
    assert_eq!(app.details_drawer.panel, Some(p1));
    let has_selection = app
        .board
        .panel(p1)
        .and_then(Panel::terminal)
        .is_some_and(Terminal::has_selection);
    assert!(!has_selection, "click inside drawer must not start terminal selection");

    // 3. Second click on p1 Details closes it.
    let _ = click_at(&ctx, &mut app, details_p1.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, None);

    // 4. Open p1 again, then Escape closes it while p1 has focus.
    let _ = click_at(&ctx, &mut app, details_p1.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(p1));
    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: Some(Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, None);

    // 5. Open p1, then open p2 -> at most one drawer is open on the board.
    let _ = click_at(&ctx, &mut app, details_p1.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(p1));
    let details_p2 = find_text_rect_in(&output, "Details", p2_screen).expect("Details word on p2");
    let _ = click_at(&ctx, &mut app, details_p2.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(p2));
    assert_eq!(app.board.focused, Some(p2));

    // 6. Closing p2 clears the drawer state.
    app.close_panel(p2);
    assert_eq!(app.details_drawer.panel, None);
}

#[test]
fn details_drawer_shows_exact_pairs_for_shell_and_ssh() {
    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Pairs");

    let shell_id = add_dummy_panel(
        &mut app,
        ws,
        20,
        PanelKind::Shell,
        "Local Shell",
        [20.0, 20.0],
        [440.0, 300.0],
    );
    if let Some(panel) = app.board.panel_mut(shell_id) {
        panel.launch_cwd = Some(PathBuf::from("/var/tmp/demo-shell"));
    }

    let ssh_id = add_dummy_panel(
        &mut app,
        ws,
        22,
        PanelKind::Ssh,
        "Prod Host",
        [500.0, 20.0],
        [440.0, 300.0],
    );
    if let Some(panel) = app.board.panel_mut(ssh_id) {
        panel.ssh_connection = Some(SshConnection {
            host: "prod.example".to_owned(),
            user: Some("ops".to_owned()),
            ..SshConnection::default()
        });
    }

    let _ = frame(&ctx, &mut app, Vec::new());

    app.details_drawer.panel = Some(shell_id);
    let shell_out = frame(&ctx, &mut app, Vec::new());
    let shell_rect = *app.panel_screen_rects.get(&shell_id).expect("shell rect");
    let shell_texts: Vec<String> = collect_texts(&shell_out)
        .into_iter()
        .filter(|(_, r)| shell_rect.contains(r.center()))
        .map(|(t, _)| t)
        .collect();
    for expected in [
        "Panel",
        "Local Shell",
        "Kind",
        "Shell",
        "Folder",
        "/var/tmp/demo-shell",
        "Machine",
        "This device",
    ] {
        assert!(
            shell_texts.iter().any(|t| t == expected),
            "shell drawer missing {expected:?} in {shell_texts:?}"
        );
    }
    assert!(!shell_texts.iter().any(|t| t == "Session"));

    app.details_drawer.panel = Some(ssh_id);
    let ssh_out = frame(&ctx, &mut app, Vec::new());
    let ssh_rect = *app.panel_screen_rects.get(&ssh_id).expect("ssh rect");
    let ssh_texts: Vec<String> = collect_texts(&ssh_out)
        .into_iter()
        .filter(|(_, r)| ssh_rect.contains(r.center()))
        .map(|(t, _)| t)
        .collect();
    for expected in ["Panel", "Kind", "SSH", "Machine", "ops@prod.example"] {
        assert!(
            ssh_texts.iter().any(|t| t == expected),
            "ssh drawer missing {expected:?} in {ssh_texts:?}"
        );
    }
    assert!(!ssh_texts.iter().any(|t| t == "Folder"));
    assert!(!ssh_texts.iter().any(|t| t == "Session"));
}

#[test]
fn details_drawer_copies_session_id_and_reports_accesskit() {
    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Agent");

    let agent_id = add_dummy_panel(
        &mut app,
        ws,
        21,
        PanelKind::Claude,
        "Refactor",
        [40.0, 20.0],
        [560.0, 320.0],
    );
    if let Some(panel) = app.board.panel_mut(agent_id) {
        panel.launch_cwd = Some(PathBuf::from("/var/tmp/demo-agent"));
        panel.session_binding = Some(AgentSessionBinding::new(
            PanelKind::Claude,
            "session-full-id-987654321".to_owned(),
            Some("/var/tmp/demo-agent".to_owned()),
            None,
            None,
        ));
    }

    let _ = frame(&ctx, &mut app, Vec::new());
    app.details_drawer.panel = Some(agent_id);
    app.board.focus(agent_id);
    let agent_out = frame(&ctx, &mut app, Vec::new());
    let agent_rect = *app.panel_screen_rects.get(&agent_id).expect("agent rect");
    let sid_rect = find_text_rect_in(&agent_out, "session-full-id-987654321", agent_rect)
        .expect("full session id in agent drawer");

    let copy_out = click_at(&ctx, &mut app, sid_rect.center());
    assert!(
        copy_out
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd, OutputCommand::CopyText(text) if text == "session-full-id-987654321")),
        "clicking session id must emit CopyText output command, got {:?}",
        copy_out.platform_output.commands
    );

    let after_copy = frame(&ctx, &mut app, Vec::new());
    assert!(
        find_text_rect_in(&after_copy, "Copied", agent_rect).is_some(),
        "label should read Copied immediately after clicking session id"
    );

    let update = after_copy.platform_output.accesskit_update.expect("accesskit update");
    let details_node = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Details") && node.role() == egui::accesskit::Role::Button)
        .map(|(_, node)| node);
    assert!(
        details_node.is_some(),
        "Details button node must exist in AccessKit tree"
    );
    assert_eq!(details_node.and_then(egui::accesskit::Node::is_expanded), Some(true));

    let copy_node = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Copy session id") && node.role() == egui::accesskit::Role::Button);
    assert!(
        copy_node.is_some(),
        "Copy session id button must exist in AccessKit tree"
    );
}
