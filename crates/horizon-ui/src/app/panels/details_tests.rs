use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{
    Event, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit, OutputCommand, PointerButton, Pos2, Rect,
    TouchPhase, Vec2,
};
use horizon_core::{
    AgentSessionBinding, Panel, PanelContent, PanelId, PanelKind, PanelView, RuntimeState, SshConnection,
    StartupDecision, Terminal,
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

type CapturedWrites = Arc<Mutex<Vec<Vec<u8>>>>;

const IDLE_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[?2004h\
\xe2\x9d\xaf Check the harbour tide table.\r\n\
\r\n\
\xe2\x8f\xba The Oslo tide table shifts by one hour on 25 October.\r\n\
\r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n\
\xe2\x9d\xaf \r\n\
\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\xe2\x94\x80\r\n";

fn add_capturing_panel(
    app: &mut HorizonApp,
    ws: horizon_core::WorkspaceId,
    id_num: u64,
    kind: PanelKind,
    title: &str,
    replay: &[u8],
    size: [f32; 2],
) -> (PanelId, CapturedWrites) {
    let panel_id = PanelId(id_num);
    let (term, handle) = Terminal::spawn_synced_mirror(24, 80, 2_000);
    let writes: CapturedWrites = Arc::new(Mutex::new(Vec::new()));
    let sink_writes = Arc::clone(&writes);
    handle.set_input_sink(Some(Arc::new(
        move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
            sink_writes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(bytes.to_vec());
        },
    )));
    term.feed_static_bytes(replay);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(term));
    panel.title = title.to_owned();
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = size;
    app.board.panels.push(panel);
    if let Some(workspace) = app.board.workspace_mut(ws) {
        workspace.panels.push(panel_id);
    }
    app.board.focus(panel_id);
    (panel_id, writes)
}

fn drag_between(ctx: &egui::Context, app: &mut HorizonApp, start: Pos2, end: Pos2) {
    let _ = frame(
        ctx,
        app,
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    let _ = frame(ctx, app, vec![Event::PointerMoved(end)]);
    let _ = frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    );
}

fn take_writes(writes: &CapturedWrites) -> Vec<u8> {
    std::mem::take(&mut *writes.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
        .into_iter()
        .flatten()
        .collect()
}

fn wheel_up_event() -> Event {
    Event::MouseWheel {
        source: MouseWheelSource::Wheel,
        unit: MouseWheelUnit::Line,
        delta: Vec2::new(0.0, 5.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn details_drawer_keeps_shell_keyboard_and_blocks_pointer_and_wheel() {
    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Keys");

    let mut replay = Vec::new();
    for line in 0..80 {
        replay.extend_from_slice(format!("scrollback line {line:02}\r\n").as_bytes());
    }
    let (shell_id, writes) = add_capturing_panel(
        &mut app,
        ws,
        30,
        PanelKind::Shell,
        "Interactive Shell",
        &replay,
        [560.0, 340.0],
    );

    let _ = frame(&ctx, &mut app, Vec::new());
    let initial = frame(&ctx, &mut app, Vec::new());
    let panel_rect = *app.panel_screen_rects.get(&shell_id).expect("shell screen rect");
    let details_rect = find_text_rect_in(&initial, "Details", panel_rect).expect("Details button");

    // Open the drawer and settle it on screen.
    let _ = click_at(&ctx, &mut app, details_rect.center());
    let after_open = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(shell_id));
    let drawer_pos = find_text_rect_in(&after_open, "This device", panel_rect)
        .expect("drawer value inside panel")
        .center();

    // Rest the pointer inside the open drawer.
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(drawer_pos)]);
    let _ = take_writes(&writes);

    // (1) Typed keys still reach the focused terminal while the pointer rests in the drawer.
    let _ = frame(&ctx, &mut app, vec![Event::Text("x".to_owned())]);
    assert_eq!(
        take_writes(&writes),
        b"x",
        "typed key must reach the terminal while the pointer is inside the Details drawer"
    );

    // (2) Click and drag inside the drawer do not start a terminal selection.
    let _ = click_at(&ctx, &mut app, drawer_pos);
    assert!(
        !app.board
            .panel(shell_id)
            .and_then(Panel::terminal)
            .is_some_and(Terminal::has_selection),
        "click inside drawer must not start terminal selection"
    );
    let drag_end = Pos2::new(drawer_pos.x + 120.0, drawer_pos.y + 12.0);
    drag_between(&ctx, &mut app, drawer_pos, drag_end);
    assert!(
        !app.board
            .panel(shell_id)
            .and_then(Panel::terminal)
            .is_some_and(Terminal::has_selection),
        "drag inside drawer must not start terminal selection"
    );

    // (3) A wheel event inside the drawer does not scroll the terminal.
    let scroll_before = app
        .board
        .panel(shell_id)
        .and_then(Panel::terminal)
        .map_or(0, Terminal::scrollback);
    assert_eq!(scroll_before, 0);
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(drawer_pos), wheel_up_event()]);
    let scroll_after_drawer_wheel = app
        .board
        .panel(shell_id)
        .and_then(Panel::terminal)
        .map_or(0, Terminal::scrollback);
    assert_eq!(
        scroll_after_drawer_wheel, 0,
        "wheel event inside drawer must not scroll the terminal"
    );

    // Sanity check: the same wheel event below the drawer scrolls the terminal.
    let body_pos = Pos2::new(panel_rect.center().x, panel_rect.max.y - 40.0);
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(body_pos)]);
    let _ = frame(&ctx, &mut app, vec![wheel_up_event()]);
    let scroll_after_body_wheel = app
        .board
        .panel(shell_id)
        .and_then(Panel::terminal)
        .map_or(0, Terminal::scrollback);
    assert!(
        scroll_after_body_wheel > 0,
        "wheel event in body below drawer should scroll the terminal"
    );
}

#[test]
fn details_drawer_keeps_conversation_view_keyboard_while_pointer_is_in_drawer() {
    let mut config = fixture_config();
    config.features.conversation_view = true;
    let (_tmp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.sidebar_visible = false;
    app.canvas_view = horizon_core::CanvasViewState::default();
    let ws = app.board.create_workspace("Conv");

    let (agent_id, writes) = add_capturing_panel(
        &mut app,
        ws,
        31,
        PanelKind::Claude,
        "Conversation Agent",
        IDLE_CLAUDE_TRANSCRIPT,
        [620.0, 520.0],
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    let ready = loop {
        let out = frame(&ctx, &mut app, Vec::new());
        if app
            .board
            .panel(agent_id)
            .is_some_and(|panel| panel.conversation().current().is_some())
        {
            let _ = frame(&ctx, &mut app, Vec::new());
            break out;
        }
        assert!(Instant::now() < deadline, "timed out waiting for conversation document");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        app.board.panel(agent_id).map(|panel| panel.effective_view(true)),
        Some(PanelView::Conversation)
    );

    let panel_rect = *app.panel_screen_rects.get(&agent_id).expect("agent screen rect");
    let details_rect = find_text_rect_in(&ready, "Details", panel_rect).expect("Details button");
    let _ = click_at(&ctx, &mut app, details_rect.center());
    let after_open = frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.details_drawer.panel, Some(agent_id));
    let drawer_pos = find_text_rect_in(&after_open, "This device", panel_rect)
        .expect("drawer value inside conversation panel")
        .center();

    // Opening Details blurs the field. The pointer in the drawer does not divert typing.
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(drawer_pos)]);
    let _ = take_writes(&writes);
    let _ = frame(&ctx, &mut app, vec![Event::Text("z".to_owned())]);
    assert_eq!(take_writes(&writes), Vec::<u8>::new());
    assert_eq!(
        app.panel_render_caches.conversation_composers[&agent_id].draft.text,
        "z"
    );

    let _ = frame(&ctx, &mut app, vec![Event::Text("hi".to_owned())]);
    assert_eq!(take_writes(&writes), Vec::<u8>::new());
    let draft_text = app
        .panel_render_caches
        .conversation_composers
        .get(&agent_id)
        .map(|composer| composer.draft.text.clone())
        .unwrap_or_default();
    assert_eq!(
        draft_text, "zhi",
        "typed text must reach the conversation composer while the pointer is inside the Details drawer"
    );
}

fn sample_session_helpers(now_ms: u64) -> horizon_core::agent_work::SessionHelpers {
    use horizon_core::agent_work::{HelperState, SessionHelper, SessionHelpers, TokenTotals};

    let row = |id: &str, name: &str, state, age_ms: u64, tokens: Option<u64>| SessionHelper {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: "Explore".to_owned(),
        model: None,
        state,
        started_at_ms: None,
        last_activity_ms: now_ms.saturating_sub(age_ms),
        tokens: tokens.map(|input| TokenTotals {
            input,
            ..TokenTotals::ZERO
        }),
    };
    SessionHelpers {
        rows: vec![
            row("h1", "Inspect build", HelperState::Running, 2 * 60_000, Some(42_000)),
            row("h2", "Verify fixtures", HelperState::Running, 30_000, None),
            row("h3", "Stalled audit", HelperState::Unknown, 2 * 3_600_000, None),
        ],
        ended_count: 18,
        ended_tokens: TokenTotals {
            input: 1_234_000,
            ..TokenTotals::ZERO
        },
        complete: true,
    }
}

#[test]
fn details_drawer_shows_helpers_part_only_when_session_has_helpers() {
    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Subagents");
    let claude_id = add_dummy_panel(
        &mut app,
        ws,
        40,
        PanelKind::Claude,
        "Lead Agent",
        [20.0, 20.0],
        [560.0, 380.0],
    );
    let agy_id = add_dummy_panel(
        &mut app,
        ws,
        41,
        PanelKind::Agy,
        "Agy Agent",
        [600.0, 20.0],
        [560.0, 380.0],
    );

    // Let the initial Watch poll finish and drain before injecting test helpers.
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(app.attention.wait_until_idle(Duration::from_secs(2)));
    let _ = frame(&ctx, &mut app, Vec::new());

    let claude_local = app.board.panel(claude_id).expect("claude panel").local_id.clone();
    let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0);
    app.attention
        .set_helpers_for_test(&claude_local, &sample_session_helpers(now_ms));

    app.details_drawer.panel = Some(claude_id);
    let claude_out = frame(&ctx, &mut app, Vec::new());
    let claude_rect = *app.panel_screen_rects.get(&claude_id).expect("claude rect");
    let claude_texts: Vec<String> = collect_texts(&claude_out)
        .into_iter()
        .filter(|(_, r)| claude_rect.contains(r.center()))
        .map(|(t, _)| t)
        .collect();
    assert!(
        claude_texts.iter().any(|t| t == "Helpers"),
        "missing Helpers label in {claude_texts:?}"
    );
    let helpers_body = claude_texts
        .iter()
        .find(|t| t.contains("2 run now") && t.contains("18 ended (1.2M)"))
        .expect("helpers body with running count, ended count, and 1.2M tokens");
    assert!(helpers_body.contains("Inspect build"));
    assert!(helpers_body.contains("Verify fixtures"));
    assert!(helpers_body.contains("Stalled audit · no sign for 2 h"));

    // An Antigravity panel (not known) shows no Helpers part and never zero.
    app.details_drawer.panel = Some(agy_id);
    let agy_out = frame(&ctx, &mut app, Vec::new());
    let agy_rect = *app.panel_screen_rects.get(&agy_id).expect("agy rect");
    let agy_texts: Vec<String> = collect_texts(&agy_out)
        .into_iter()
        .filter(|(_, r)| agy_rect.contains(r.center()))
        .map(|(t, _)| t)
        .collect();
    assert!(
        !agy_texts.iter().any(|t| t == "Helpers"),
        "Agy panel must not show Helpers part: {agy_texts:?}"
    );
}

#[test]
fn details_drawer_shows_session_tokens_for_complete_helpers_counting_and_not_known() {
    use horizon_core::agent_work::{HelperState, SessionHelper, SessionHelpers, TokenTotals};

    let (_tmp, mut app, ctx) = make_headless_app();
    let ws = app.board.create_workspace("Tokens");
    let claude_id = add_dummy_panel(
        &mut app,
        ws,
        50,
        PanelKind::Claude,
        "Main Session",
        [20.0, 20.0],
        [600.0, 380.0],
    );
    let agy_id = add_dummy_panel(
        &mut app,
        ws,
        51,
        PanelKind::Agy,
        "Agy Session",
        [640.0, 20.0],
        [440.0, 380.0],
    );

    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(app.attention.wait_until_idle(Duration::from_secs(2)));
    let _ = frame(&ctx, &mut app, Vec::new());

    let claude_local = app.board.panel(claude_id).expect("claude panel").local_id.clone();
    let totals = TokenTotals {
        input: 200_000,
        cache_write: 1_200_000,
        cache_read: 39_300_000,
        output: 500_000,
    };

    // 1. Counting while scan is running.
    app.attention
        .set_session_tokens_for_test(&claude_local, Some(totals), false);
    app.details_drawer.panel = Some(claude_id);
    let counting_out = frame(&ctx, &mut app, Vec::new());
    let claude_rect = *app.panel_screen_rects.get(&claude_id).expect("claude rect");
    assert!(find_text_rect_in(&counting_out, "Tokens", claude_rect).is_some());
    assert!(find_text_rect_in(&counting_out, "counting", claude_rect).is_some());

    // 2. Complete without helpers.
    app.attention
        .set_session_tokens_for_test(&claude_local, Some(totals), true);
    let complete_out = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect_in(&complete_out, "41.2M (1.9M new)", claude_rect).is_some());

    // 3. Complete with helpers (12.0M across helpers).
    let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0);
    app.attention.set_helpers_for_test(
        &claude_local,
        &SessionHelpers {
            rows: vec![SessionHelper {
                id: "h1".to_owned(),
                name: "Review".to_owned(),
                kind: "Explore".to_owned(),
                model: None,
                state: HelperState::Running,
                started_at_ms: None,
                last_activity_ms: now_ms,
                tokens: Some(TokenTotals {
                    input: 2_000_000,
                    ..TokenTotals::ZERO
                }),
            }],
            ended_count: 5,
            ended_tokens: TokenTotals {
                input: 10_000_000,
                ..TokenTotals::ZERO
            },
            complete: true,
        },
    );
    let with_helpers_out = frame(&ctx, &mut app, Vec::new());
    assert!(find_text_rect_in(&with_helpers_out, "41.2M (1.9M new) and helpers 12.0M", claude_rect).is_some());

    // 4. Unsupported agent kind shows "not known".
    app.details_drawer.panel = Some(agy_id);
    let agy_out = frame(&ctx, &mut app, Vec::new());
    let agy_rect = *app.panel_screen_rects.get(&agy_id).expect("agy rect");
    assert!(find_text_rect_in(&agy_out, "Tokens", agy_rect).is_some());
    assert!(find_text_rect_in(&agy_out, "not known", agy_rect).is_some());
}
