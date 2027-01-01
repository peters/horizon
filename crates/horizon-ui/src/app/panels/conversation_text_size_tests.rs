use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect};
use horizon_core::{
    CanvasViewState, ConversationTextSize, Panel, PanelContent, PanelId, PanelKind, PanelOptions, PanelView,
    RuntimeState, StartupDecision, Terminal, WindowConfig,
};

use super::super::test_support::{
    end_board_programs, fixture_config, isolate_startup_background_workers, raw_input, run_app_frame_with_input,
    settle_startup_background_work, test_app_with_config_and_startup,
};
use crate::app::HorizonApp;
use crate::command_registry::CommandId;

const VIEWPORT: [f32; 2] = [1280.0, 960.0];

const SYNTHETIC_CLAUDE_TRANSCRIPT: &[u8] = b"\
\x1b[38;2;228;233;244m\xe2\x9d\xaf Check the harbour tide table offset in tide-core.\r\n\
\r\n\
\xe2\x8f\xba The Oslo tide table shifts by one hour on 25 October.\r\n";

fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<Event>) -> FullOutput {
    let mut input = raw_input(VIEWPORT, None);
    input.events = events;
    run_app_frame_with_input(ctx, app, input)
}

fn primary_button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click_at(ctx: &egui::Context, app: &mut HorizonApp, pos: Pos2) -> FullOutput {
    let _ = frame(ctx, app, vec![Event::PointerMoved(pos), primary_button(pos, true)]);
    frame(ctx, app, vec![primary_button(pos, false)])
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

fn find_exact_text_rect(output: &FullOutput, needle: &str) -> Option<Rect> {
    collect_texts(output)
        .into_iter()
        .find(|(text, _)| text == needle)
        .map(|(_, rect)| rect)
}

fn add_static_panel(app: &mut HorizonApp, kind: PanelKind, replay: &[u8], size: [f32; 2]) -> PanelId {
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let terminal = Terminal::new_static(40, 120, 2000, false, replay, false);
    let next_id = app.board.panels.iter().map(|p| p.id.0).max().unwrap_or(0) + 1;
    let panel_id = PanelId(next_id);
    let mut panel = Panel::from_content(panel_id, ws, kind, PanelContent::Terminal(terminal));
    panel.layout.position = [40.0, 40.0];
    panel.layout.size = size;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(panel_id);
    app.board.focus(panel_id);
    panel_id
}

fn settle_conversation_build(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut clock = 1.0_f64;
    let mut run_step = |app: &mut HorizonApp| {
        clock += 0.25;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(clock);
        run_app_frame_with_input(ctx, app, input)
    };
    let mut last = run_step(app);
    while Instant::now() < deadline {
        if app
            .board
            .panel(panel_id)
            .and_then(|panel| panel.conversation().current())
            .is_some()
        {
            last = run_step(app);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        last = run_step(app);
    }
    last
}

#[test]
fn restart_preserves_per_panel_text_size() {
    let config = fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let panel_a = app
        .create_panel_with_options(
            PanelOptions {
                name: Some("Claude A".to_string()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                size: Some([760.0, 560.0]),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn panel a");
    let _panel_b = app
        .create_panel_with_options(
            PanelOptions {
                name: Some("Claude B".to_string()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                size: Some([760.0, 560.0]),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn panel b");

    app.set_panel_conversation_text_size(&ctx, panel_a, ConversationTextSize::from_percent(150));
    let saved = RuntimeState::from_board(&app.board, WindowConfig::default(), CanvasViewState::default());
    end_board_programs(&mut app);

    let (_temp2, _ctx2, mut restored_app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(saved),
        },
    );
    let restored_a = restored_app
        .board
        .panels
        .iter()
        .find(|p| p.title == "Claude A")
        .expect("restored panel a");
    let restored_b = restored_app
        .board
        .panels
        .iter()
        .find(|p| p.title == "Claude B")
        .expect("restored panel b");
    assert_eq!(
        restored_a.conversation_text_size(),
        ConversationTextSize::from_percent(150)
    );
    assert_eq!(restored_b.conversation_text_size(), ConversationTextSize::AUTO);
    end_board_programs(&mut restored_app);
}

fn select_text_size_from_menu(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    output: &FullOutput,
    button_label: &str,
    stop_label: &str,
) -> FullOutput {
    let btn_rect = find_exact_text_rect(output, button_label).expect("text size head tool");
    let _ = click_at(ctx, app, btn_rect.center());
    let open_output = frame(ctx, app, Vec::new());
    let stop_rect = find_exact_text_rect(&open_output, stop_label).expect("text size menu row");
    let _ = click_at(ctx, app, stop_rect.center());
    frame(ctx, app, Vec::new())
}

#[test]
fn text_size_changes_on_the_frame_that_selects_the_menu_row() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &fixture_config(),
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [952.0, 760.0]);
    let initial = settle_conversation_build(&ctx, &mut app, id);
    let button = find_exact_text_rect(&initial, "Auto").expect("text size tool");
    app.canvas_view.pan_offset[1] += 140.0 - button.center().y;
    let _ = frame(&ctx, &mut app, Vec::new());
    let field = app.panel_render_caches.conversation_composers[&id]
        .last_field_screen_rect()
        .expect("draft field");
    let _ = click_at(&ctx, &mut app, field.center());
    let mut output = frame(&ctx, &mut app, vec![Event::Text("Harbor".into())]);
    assert_eq!(app.panel_render_caches.conversation_composers[&id].draft.text, "Harbor");
    let height = |output: &FullOutput, needle: &str| {
        collect_texts(output)
            .into_iter()
            .find(|(text, _)| text.contains(needle))
            .unwrap_or_else(|| panic!("expected visible {needle}"))
            .1
            .height()
    };
    for (from, to) in [("Auto", "150 %"), ("150 %", "Auto")] {
        let button = find_exact_text_rect(&output, from).expect("text size tool");
        let _ = click_at(&ctx, &mut app, button.center());
        let menu = frame(&ctx, &mut app, Vec::new());
        let row = find_exact_text_rect(&menu, to).expect("text size choice");
        let selected = click_at(&ctx, &mut app, row.center());
        output = frame(&ctx, &mut app, Vec::new());
        for text in ["Oslo tide table", "Harbor"] {
            let before = height(&menu, text);
            let after = height(&output, text);
            assert!((before - after).abs() > 1.0, "{text} must change from {from} to {to}");
            assert!(
                (height(&selected, text) - after).abs() < 0.5,
                "{text} must show {to} without waiting for another repaint"
            );
        }
    }
}

#[test]
fn text_size_menu_gets_the_click_over_the_draft() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &fixture_config(),
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [520.0, 220.0]);
    let _ = settle_conversation_build(&ctx, &mut app, id);
    let output = frame(&ctx, &mut app, vec![Event::Text("Harbor".into())]);
    let button = find_exact_text_rect(&output, "Auto").expect("text size tool");
    let _ = click_at(&ctx, &mut app, button.center());
    let _ = frame(&ctx, &mut app, Vec::new());
    assert!(app.panel_render_caches.open_text_size_menu.is_some());
    let field = app.panel_render_caches.conversation_composers[&id]
        .last_field_screen_rect()
        .expect("draft field");
    // A click outside the menu raises the panel. A quick click then raises both in one frame.
    let _ = click_at(&ctx, &mut app, field.left_center() + egui::vec2(8.0, 0.0));
    assert!(app.panel_render_caches.open_text_size_menu.is_none());
    let pos = button.center();
    let _ = frame(
        &ctx,
        &mut app,
        vec![
            Event::PointerMoved(pos),
            primary_button(pos, true),
            primary_button(pos, false),
        ],
    );
    assert!(app.panel_render_caches.open_text_size_menu.is_some(), "reopen menu");
    let menu = frame(&ctx, &mut app, Vec::new());
    let row = find_exact_text_rect(&menu, "90 %").expect("second menu choice");
    let target = row.center() + egui::vec2(0.0, 10.0);
    assert!(field.contains(target), "choice {row:?} must cover the field {field:?}");
    let layer = ctx.layer_id_at(target).expect("layer over the field");
    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(target), primary_button(target, true)],
    );
    assert!(!app.panel_render_caches.conversation_composers[&id].has_focus(&ctx));
    let _ = frame(&ctx, &mut app, vec![primary_button(target, false)]);
    let _ = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.board.panel(id).expect("panel").conversation_text_size(),
        ConversationTextSize::from_percent(90)
    );
    assert!(app.panel_render_caches.open_text_size_menu.is_none());
    let composer = &app.panel_render_caches.conversation_composers[&id];
    assert_eq!(composer.draft.text, "Harbor");
    assert!(!composer.has_focus(&ctx), "click reached the field behind the menu");
    assert_eq!(layer.order, egui::Order::Tooltip);
}

#[test]
fn wheel_in_the_text_size_menu_above_the_panel_does_not_pan_the_board() {
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &fixture_config(),
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [520.0, 220.0]);
    let output = settle_conversation_build(&ctx, &mut app, id);
    let first = find_exact_text_rect(&output, "Auto").expect("text size tool");
    app.canvas_view.pan_offset[1] += 305.0 - first.center().y;
    let output = frame(&ctx, &mut app, Vec::new());
    let button = find_exact_text_rect(&output, "Auto").expect("moved tool");
    let _ = click_at(&ctx, &mut app, button.center());
    let mut short = |events| {
        let mut input = raw_input([VIEWPORT[0], 600.0], None);
        input.events = events;
        run_app_frame_with_input(&ctx, &mut app, input)
    };
    let _ = short(vec![]);
    let before = short(vec![]);
    let row = find_exact_text_rect(&before, "125 %").expect("menu row");
    assert!(row.bottom() < button.top());
    let _ = short(vec![
        Event::PointerMoved(row.center()),
        Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -80.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        },
    ]);
    let after = short(vec![]);
    assert_eq!(find_exact_text_rect(&after, "Auto"), Some(button));
    assert!(find_exact_text_rect(&after, "125 %").expect("scrolled row").top() < row.top());
}

#[test]
fn text_size_change_keeps_terminal_size_and_writes_nothing_to_pty() {
    let config = fixture_config();
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.sidebar_visible = false;
    app.minimap_visible = false;
    let capture_path = temp.path().join("pty-stdin.bin");
    let ws = app
        .board
        .active_workspace
        .unwrap_or_else(|| app.board.create_workspace("tide-pool"));
    let fixture_path = temp.path().join("transcript.bin");
    std::fs::write(&fixture_path, SYNTHETIC_CLAUDE_TRANSCRIPT).expect("write fixture");
    let script_path = temp.path().join("emit_and_capture.sh");
    std::fs::write(
        &script_path,
        format!(
            "#!/bin/sh\ncat '{}'\nexec cat > '{}'\n",
            fixture_path.display(),
            capture_path.display()
        ),
    )
    .expect("write script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&script_path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).expect("chmod");
    }
    let options = PanelOptions {
        name: Some("Claude Code".to_string()),
        kind: PanelKind::Claude,
        command: Some(script_path.display().to_string()),
        args: Vec::new(),
        size: Some([760.0, 560.0]),
        ..PanelOptions::default()
    };
    let panel_id = app.create_panel_with_options(options, ws).expect("spawn pty panel");
    app.settle_panel_starts();
    app.board.focus(panel_id);
    let output = settle_conversation_build(&ctx, &mut app, panel_id);

    let dims = |app: &HorizonApp| {
        app.board
            .panel(panel_id)
            .and_then(|p| p.terminal())
            .map(|t| (t.rows(), t.cols()))
            .expect("terminal")
    };
    let initial_dims = dims(&app);

    // 1. Open menu via head tool and select 125 %, then reopen for 80 % and 125 %.
    let after_125 = select_text_size_from_menu(&ctx, &mut app, &output, "Auto", "125 %");
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation_text_size(),
        ConversationTextSize::from_percent(125)
    );
    let after_80 = select_text_size_from_menu(&ctx, &mut app, &after_125, "125 %", "80 %");
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation_text_size(),
        ConversationTextSize::from_percent(80)
    );
    let _ = select_text_size_from_menu(&ctx, &mut app, &after_80, "80 %", "125 %");
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation_text_size(),
        ConversationTextSize::from_percent(125)
    );
    assert_eq!(dims(&app), initial_dims);

    // 2. Step larger, smaller, and back to Auto via palette commands.
    for (cmd, expected) in [
        (
            CommandId::ConversationTextSizeLarger,
            ConversationTextSize::from_percent(150),
        ),
        (
            CommandId::ConversationTextSizeSmaller,
            ConversationTextSize::from_percent(125),
        ),
        (CommandId::ConversationTextSizeAuto, ConversationTextSize::AUTO),
    ] {
        app.execute_command(&ctx, &cmd);
        let _ = frame(&ctx, &mut app, Vec::new());
        assert_eq!(
            app.board.panel(panel_id).expect("panel").conversation_text_size(),
            expected
        );
        assert_eq!(dims(&app), initial_dims);
    }

    end_board_programs(&mut app);
    let written = std::fs::read(&capture_path).unwrap_or_default();
    assert!(
        written.is_empty(),
        "changing text size must write zero bytes to the agent PTY, got {written:?}"
    );
}

#[test]
fn text_size_change_keeps_first_visible_block() {
    use std::fmt::Write as _;

    let config = fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let mut transcript = String::new();
    for turn in 1..=14 {
        let _ = writeln!(
            transcript,
            "\x1b[38;2;228;233;244m\u{276f} Turn {turn}: inspect tide gauge sector {turn} in tide-core.\r"
        );
        transcript.push_str("\r\n");
        let _ = writeln!(
            transcript,
            "\u{23fa} Sector {turn} verified. Mean harbour level stayed within 4 mm across all 12 samples in the synthetic fixture.\r"
        );
        transcript.push_str("\r\n");
    }

    let panel_id = add_static_panel(&mut app, PanelKind::Claude, transcript.as_bytes(), [952.0, 520.0]);
    let _ = settle_conversation_build(&ctx, &mut app, panel_id);

    // Scroll up into the middle of the conversation so we are off-tail.
    app.panel_render_caches
        .conversation_views
        .get_mut(&panel_id)
        .expect("conversation view")
        .set_scroll_offset_y(240.0);
    let before_out = frame(&ctx, &mut app, Vec::new());

    let topmost_turn = |output: &FullOutput| -> Option<String> {
        collect_texts(output)
            .into_iter()
            .filter(|(text, _)| text.starts_with("Turn ") || text.starts_with("Sector "))
            .min_by(|(_, a), (_, b)| a.min.y.total_cmp(&b.min.y))
            .map(|(text, _)| text)
    };
    let before_first = topmost_turn(&before_out);
    assert!(
        before_first.is_some(),
        "expected a visible turn block before text size change"
    );

    app.set_panel_conversation_text_size(&ctx, panel_id, ConversationTextSize::from_percent(150));
    let _ = frame(&ctx, &mut app, Vec::new());
    let after_out = frame(&ctx, &mut app, Vec::new());

    let after_first = topmost_turn(&after_out);
    assert_eq!(
        after_first, before_first,
        "changing text size must keep the first visible block anchored"
    );
}

#[test]
fn text_size_tool_hides_before_it_overlaps_the_tabs() {
    let config = fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [760.0, 560.0]);
    app.set_panel_conversation_text_size(&ctx, panel_id, ConversationTextSize::from_percent(125));
    let wide = settle_conversation_build(&ctx, &mut app, panel_id);
    assert!(
        find_exact_text_rect(&wide, "125 %").is_some(),
        "wide panel must show the text size label"
    );

    // Narrow to 380 pt (< 420): compact Aa glyph appears without overlapping the tabs.
    app.board.panel_mut(panel_id).expect("panel").layout.size = [380.0, 560.0];
    let _ = frame(&ctx, &mut app, Vec::new());
    let compact = frame(&ctx, &mut app, Vec::new());
    let term_rect = find_exact_text_rect(&compact, "Terminal").expect("Terminal tab");
    if let Some(aa_rect) = find_exact_text_rect(&compact, "Aa") {
        assert!(
            aa_rect.min.x > term_rect.max.x,
            "compact Aa ({aa_rect:?}) must not overlap Terminal tab ({term_rect:?})"
        );
    }

    // Narrow to 260 pt: Text size tool hides before overlapping tabs, value stays applied.
    app.board.panel_mut(panel_id).expect("panel").layout.size = [260.0, 560.0];
    let _ = frame(&ctx, &mut app, Vec::new());
    let narrow = frame(&ctx, &mut app, Vec::new());
    assert!(
        find_exact_text_rect(&narrow, "125 %").is_none(),
        "narrow panel must not draw wide text size label"
    );
    // The Cast tool exists on Linux only. Without it the head has room for the compact form at
    // this width, so the rule that holds on each platform is that the tool never overlaps the tabs.
    let narrow_aa = find_exact_text_rect(&narrow, "Aa");
    if let Some(aa_rect) = narrow_aa {
        let term_rect = find_exact_text_rect(&narrow, "Terminal").expect("Terminal tab");
        assert!(
            aa_rect.min.x > term_rect.max.x,
            "compact Aa ({aa_rect:?}) must not overlap Terminal tab ({term_rect:?})"
        );
    }
    #[cfg(target_os = "linux")]
    assert!(
        narrow_aa.is_none(),
        "very narrow panel must hide compact Aa before overlapping tabs"
    );
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation_text_size(),
        ConversationTextSize::from_percent(125),
        "hiding the tool must keep the chosen text size applied"
    );
}

#[test]
fn idle_panel_with_text_size_requests_no_repaint() {
    let config = fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    isolate_startup_background_workers(&mut app);
    app.sidebar_visible = false;
    app.minimap_visible = false;
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [952.0, 760.0]);
    app.set_panel_conversation_text_size(&ctx, panel_id, ConversationTextSize::from_percent(125));
    let _ = settle_conversation_build(&ctx, &mut app, panel_id);
    settle_startup_background_work(&mut app, &[panel_id], |app| {
        let _ = frame(&ctx, app, Vec::new());
    });

    // Let any initial settle repaint drain with a deterministic stepped clock
    // and an unfocused viewport so the composer caret blink does not wake frames.
    let mut clock = 1.0_f64;
    for _ in 0..8 {
        clock += 0.25;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(clock);
        input.focused = false;
        input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
        let _ = run_app_frame_with_input(&ctx, &mut app, input);
    }

    let layouts_before = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conversation view")
        .layout_stats()
        .misses;
    for i in 0..60 {
        clock += 1.0 / 60.0;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(clock);
        input.focused = false;
        input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
        let out = run_app_frame_with_input(&ctx, &mut app, input);
        let repaint_delay = out
            .viewport_output
            .values()
            .map(|vp| vp.repaint_delay)
            .min()
            .unwrap_or(Duration::MAX);
        assert!(
            !repaint_delay.is_zero(),
            "idle frame {i} with text size 125 % requested immediate repaint (causes={:?})",
            ctx.repaint_causes()
        );
        let causes: Vec<String> = ctx.repaint_causes().into_iter().map(|c| c.to_string()).collect();
        assert!(
            !causes
                .iter()
                .any(|c| c.contains("text_size") || c.contains("conversation")),
            "idle frame {i} had conversation/text_size repaint cause: {causes:?}"
        );
    }
    let layouts_after = app
        .panel_render_caches
        .conversation_views
        .get(&panel_id)
        .expect("conversation view")
        .layout_stats()
        .misses;
    assert_eq!(
        layouts_after, layouts_before,
        "60 idle frames with non-Auto text size must do zero conversation text layouts"
    );
}

#[test]
fn escape_closes_text_size_menu_and_non_conversation_ignores_palette_commands() {
    let config = fixture_config();
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        },
    );
    app.sidebar_visible = false;
    app.minimap_visible = false;
    let panel_id = add_static_panel(&mut app, PanelKind::Claude, SYNTHETIC_CLAUDE_TRANSCRIPT, [952.0, 760.0]);
    let output = settle_conversation_build(&ctx, &mut app, panel_id);
    let auto_rect = find_exact_text_rect(&output, "Auto").expect("Auto button");
    let _ = click_at(&ctx, &mut app, auto_rect.center());
    let open = frame(&ctx, &mut app, Vec::new());
    assert!(
        find_exact_text_rect(&open, "15 to 22 pt").is_some(),
        "open menu must show Auto range"
    );

    let after_escape = frame(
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
    assert!(
        find_exact_text_rect(&after_escape, "15 to 22 pt").is_none(),
        "Escape must close the text size menu"
    );

    // Switching to Terminal hides the tool and ignores text-size palette commands.
    app.set_panel_conversation_view(&ctx, panel_id, PanelView::Terminal);
    let term_output = frame(&ctx, &mut app, Vec::new());
    assert!(
        find_exact_text_rect(&term_output, "Auto").is_none(),
        "Text size tool must hide in Terminal view"
    );
    app.execute_command(&ctx, &CommandId::ConversationTextSizeLarger);
    assert_eq!(
        app.board.panel(panel_id).expect("panel").conversation_text_size(),
        ConversationTextSize::AUTO
    );
}
