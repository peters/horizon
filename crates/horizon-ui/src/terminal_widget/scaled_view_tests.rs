use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Vec2};
use horizon_core::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, ConversationPtyWidthMode, Panel, PanelContent, PanelId,
    PanelKind, PanelOptions, PanelView, Terminal, TerminalGridSize, WorkspaceId,
};

use super::grid_viewport::GridViewport;
use super::layout::{SCROLLBAR_GAP, SCROLLBAR_WIDTH, terminal_layout_with_horizontal_bar};
use super::open_target::OpenTargetCaptureGuard;
use super::pty_size::pty_resize_audit::PtyResizeAuditGuard;
use super::{
    ConversationPtyPolicy, TerminalGridCache, TerminalKeyboardContext, TerminalScrollState, TerminalSelectionDragState,
    TerminalView,
};
use crate::clipboard_image::ClipboardImages;
use crate::primary_selection::PrimarySelection;
use crate::test_egui::DiscardTextures as _;

const FIXED_POLICY: ConversationPtyPolicy = ConversationPtyPolicy {
    conversation_view_enabled: true,
    pty_width_mode: ConversationPtyWidthMode::Fixed,
};

const FLOOR: (u16, u16) = (CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS);

fn panel_width_for_cols(ctx: &Context, cols: u16) -> f32 {
    let char_width = super::grid_metrics(ctx).char_width;
    f32::from(cols) * char_width + SCROLLBAR_WIDTH + SCROLLBAR_GAP + 0.5
}

struct LiveWidgetHarness {
    ctx: Context,
    panel: Panel,
    cache: TerminalGridCache,
    scroll: TerminalScrollState,
    selection_drag: TerminalSelectionDragState,
    primary_selection: PrimarySelection,
    clipboard_images: ClipboardImages,
    time: f64,
}

fn write_executable_file(dir: &std::path::Path, name: &str, contents: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
}

fn new_test_context() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
    ctx
}

impl LiveWidgetHarness {
    fn new(kind: PanelKind, command: &str, args: Vec<String>, cwd: &std::path::Path, latch_conversation: bool) -> Self {
        let mut panel = Panel::spawn(
            PanelId(501),
            WorkspaceId(1),
            PanelOptions {
                kind,
                command: Some(command.to_owned()),
                args,
                cwd: Some(cwd.to_path_buf()),
                rows: CONVERSATION_MIN_PTY_ROWS,
                cols: CONVERSATION_MIN_PTY_COLS,
                view: if latch_conversation {
                    Some(PanelView::Conversation)
                } else {
                    Some(PanelView::Terminal)
                },
                ..PanelOptions::default()
            },
        )
        .expect("spawn test panel");
        if latch_conversation {
            let _ = panel.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
            panel.set_view(PanelView::Terminal);
        }
        Self {
            ctx: new_test_context(),
            panel,
            cache: TerminalGridCache::default(),
            scroll: TerminalScrollState::default(),
            selection_drag: TerminalSelectionDragState::default(),
            primary_selection: PrimarySelection::new(),
            clipboard_images: ClipboardImages::new(),
            time: 0.0,
        }
    }

    fn new_snapshot(kind: PanelKind, latch_conversation: bool) -> Self {
        let term = Terminal::new_static(
            CONVERSATION_MIN_PTY_ROWS,
            CONVERSATION_MIN_PTY_COLS,
            2_000,
            false,
            &[],
            false,
        );
        let mut panel = Panel::from_content(PanelId(502), WorkspaceId(1), kind, PanelContent::Terminal(term));
        if latch_conversation {
            panel.set_view(PanelView::Conversation);
            let _ = panel.pty_size_policy(true, ConversationPtyWidthMode::Fixed, false);
            panel.set_view(PanelView::Terminal);
        } else {
            panel.set_view(PanelView::Terminal);
        }
        Self {
            ctx: new_test_context(),
            panel,
            cache: TerminalGridCache::default(),
            scroll: TerminalScrollState::default(),
            selection_drag: TerminalSelectionDragState::default(),
            primary_selection: PrimarySelection::new(),
            clipboard_images: ClipboardImages::new(),
            time: 0.0,
        }
    }

    fn frame(&mut self, size: Vec2, events: Vec<Event>) -> (Rect, GridViewport, egui::FullOutput) {
        let time = self.time;
        self.time += 0.020;
        self.frame_at(size, time, events)
    }

    fn advance_time(&mut self, seconds: f64) {
        self.time += seconds;
    }

    fn frame_at(&mut self, size: Vec2, time: f64, events: Vec<Event>) -> (Rect, GridViewport, egui::FullOutput) {
        let keyboard_events = crate::input::terminal_input_events(&events, Vec::new());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(time),
            events,
            ..RawInput::default()
        };
        let output = self
            .ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    TerminalView::new(&mut self.panel, Some(&mut self.cache), 0.0)
                        .with_scroll_state(Some(&mut self.scroll))
                        .with_conversation_pty_policy(FIXED_POLICY)
                        .show(
                            ui,
                            true,
                            true,
                            &mut self.selection_drag,
                            TerminalKeyboardContext {
                                keyboard_events: &keyboard_events,
                                primary_selection: &self.primary_selection,
                                clipboard_images: &self.clipboard_images,
                                local_ssh_reconnect_enabled: false,
                                reconnect_requested: &mut false,
                                input_blocked: false,
                                input_blocked_triggered: &mut false,
                                predictive_echo_now: None,
                                pasted_path_out: None,
                            },
                        );
                });
            })
            .discard_textures();
        let viewport = self.scroll.last_viewport().expect("stored viewport");
        let layout = terminal_layout_with_horizontal_bar(size, viewport.cell, 0.0, viewport.max_col0 > 0);
        (layout.body, viewport, output)
    }
}

fn click_events(pos: Pos2, modifiers: Modifiers) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        },
    ]
}

fn root_repaint_delay(output: &egui::FullOutput) -> Duration {
    output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay)
}

fn drain_to_quiescent(harness: &mut LiveWidgetHarness, size: Vec2) {
    for _ in 0..30 {
        harness.advance_time(0.05);
        let (_, _, out) = harness.frame(size, Vec::new());
        if root_repaint_delay(&out) == Duration::MAX && harness.ctx.repaint_causes().is_empty() {
            break;
        }
    }
}

fn wait_for_file_contains(path: &std::path::Path, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains(needle)
        {
            return text;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle:?} in {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn mouse_report_names_cell_under_pointer_when_scrolled() {
    let temp = tempfile::tempdir().expect("tempdir");
    let log_path = temp.path().join("mouse.log");
    let py_script = [
        "#!/usr/bin/env python3",
        "import os, select, sys, time, tty",
        "fd = 0",
        "tty.setraw(fd)",
        "sys.stdout.write('\\x1b[?1000h\\x1b[?1002h\\x1b[?1006hREADY\\r\\n')",
        "sys.stdout.flush()",
        &format!("log = open({:?}, 'wb', buffering=0)", log_path.display().to_string()),
        "end = time.time() + 15",
        "while time.time() < end:",
        "    r, _, _ = select.select([fd], [], [], 0.05)",
        "    if r:",
        "        d = os.read(fd, 4096)",
        "        if not d:",
        "            break",
        "        log.write(d)",
        "        log.flush()",
        "log.close()",
        "",
    ]
    .join("\n");
    let script_path = write_executable_file(temp.path(), "mouse-logger.py", &py_script);
    let mut harness = LiveWidgetHarness::new(
        PanelKind::Claude,
        &script_path.display().to_string(),
        Vec::new(),
        temp.path(),
        true,
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    while !harness
        .panel
        .terminal()
        .expect("term")
        .mode()
        .contains(alacritty_terminal::term::TermMode::SGR_MOUSE)
    {
        harness.panel.process_output();
        if Instant::now() >= deadline {
            let term = harness.panel.terminal().expect("term");
            panic!(
                "timed out waiting for SGR mouse mode; mode={:?} exited={} screen={:?}",
                term.mode(),
                term.child_exited(),
                term.viewport_text()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 1. Scaled without horizontal bar (60 panel cols -> full 120 cols at 6.5 pt).
    let size_60 = Vec2::new(panel_width_for_cols(&harness.ctx, 60), 340.0);
    let (body_60, vp_60, _) = harness.frame(size_60, Vec::new());
    assert_eq!(vp_60.max_col0, 0);
    assert_eq!(vp_60.visible.cols, 120);
    assert!(vp_60.font_size < super::FONT_SIZE);

    let target_scaled = (4_usize, 95_usize);
    let click_scaled = vp_60
        .cell_rect(body_60, target_scaled.0, target_scaled.1)
        .expect("scaled target cell")
        .center();
    let _ = harness.frame(size_60, click_events(click_scaled, Modifiers::NONE));
    let expected_scaled = format!("\x1b[<0;{};{}M", target_scaled.1 + 1, target_scaled.0 + 1);
    let _ = wait_for_file_contains(&log_path, &expected_scaled, Duration::from_secs(10));

    // 2. Scrolled below floor (40 panel cols -> max_col0 > 0) at col0 = 0, 20, and max_col0.
    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    let (_, vp_40, _) = harness.frame(size_40, Vec::new());
    assert!(vp_40.max_col0 >= 30);

    for (scroll_col0, row, col) in [(0_u16, 3_usize, 12_usize), (20, 5, 55), (vp_40.max_col0, 6, 110)] {
        let _ = harness.scroll.set_manual_col0(scroll_col0, vp_40.max_col0);
        let (body, vp, _) = harness.frame(size_40, Vec::new());
        assert_eq!(vp.first.col0, scroll_col0);
        let pos = vp.cell_rect(body, row, col).expect("scrolled target cell").center();
        let _ = harness.frame(size_40, click_events(pos, Modifiers::NONE));
        let expected_press = format!("\x1b[<0;{};{}M", col + 1, row + 1);
        let expected_release = format!("\x1b[<0;{};{}m", col + 1, row + 1);
        let logged = wait_for_file_contains(&log_path, &expected_release, Duration::from_secs(10));
        assert!(
            logged.contains(&expected_press),
            "missing SGR press {expected_press:?} for col0={scroll_col0} in {logged:?}"
        );
    }
    harness.panel.request_shutdown();
}

#[test]
fn selection_spans_scrolled_out_columns() {
    let mut harness = LiveWidgetHarness::new_snapshot(PanelKind::Claude, true);
    let line: String = (0..118)
        .map(|i| char::from(b'A' + u8::try_from(i % 26).expect("mod")))
        .collect();
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(format!("\x1b[2J\x1b[H{line}\r\n").as_bytes());

    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    let (body, vp0, _) = harness.frame(size_40, Vec::new());
    assert!(vp0.max_col0 >= 30);
    assert_eq!(vp0.first.col0, 0);

    let start_col = usize::from(vp0.visible.cols) - 10;
    let start_pos =
        vp0.cell_rect(body, 0, start_col).expect("start cell").left_center() + Vec2::new(vp0.cell.x * 0.15, 0.0);
    let _ = harness.frame(
        size_40,
        vec![
            Event::PointerMoved(start_pos),
            Event::PointerButton {
                pos: start_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
    );

    // Drag past the right edge over 12 frames (20 ms apart > 16 ms cadence) so
    // horizontal autoscroll pans into the scrolled-out columns.
    let past_right = Pos2::new(body.max.x + vp0.cell.x * 3.0, start_pos.y);
    for _ in 0..12 {
        let _ = harness.frame(size_40, vec![Event::PointerMoved(past_right)]);
    }
    let (_, vp_after, _) = harness.frame(
        size_40,
        vec![
            Event::PointerMoved(past_right),
            Event::PointerButton {
                pos: past_right,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(
        vp_after.first.col0 >= 20,
        "drag past right edge must autoscroll col0 (got {})",
        vp_after.first.col0
    );
    let end_col = usize::from(vp_after.first.col0 + vp_after.visible.cols - 1).min(117);
    let selected = harness
        .panel
        .terminal()
        .expect("term")
        .selection_to_string()
        .expect("selection text");
    assert_eq!(
        selected,
        &line[start_col..=end_col],
        "selected text must match grid slice across scrolled-out columns"
    );
    harness.panel.request_shutdown();
}

#[test]
fn link_and_ctrl_click_hit_scrolled_cell() {
    let _open_guard = OpenTargetCaptureGuard::start();

    let mut harness = LiveWidgetHarness::new_snapshot(PanelKind::Claude, true);
    let pad = " ".repeat(88);
    let payload = format!(
        "\x1b[2J\x1b[H{pad}\x1b]8;;https://example.com/scrolled\x07OSC8LINK\x1b]8;;\x07\r\n{pad}/demo/src/tide.rs:1\r\n{pad}https://example.com/plain\r\n"
    );
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(payload.as_bytes());

    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    let (_, vp0, _) = harness.frame(size_40, Vec::new());
    assert!(vp0.max_col0 >= 30);
    let scroll_col0 = 35_u16.min(vp0.max_col0);
    let _ = harness.scroll.set_manual_col0(scroll_col0, vp0.max_col0);
    let (body, vp, _) = harness.frame(size_40, Vec::new());
    assert_eq!(vp.first.col0, scroll_col0);

    // Plain click on OSC 8 hyperlink at col 90 (outside initial 0..visible window).
    let osc_pos = vp.cell_rect(body, 0, 90).expect("scrolled osc8 cell").center();
    let (_, _, hover_out) = harness.frame(size_40, vec![Event::PointerMoved(osc_pos)]);
    assert_eq!(hover_out.platform_output.cursor_icon, egui::CursorIcon::PointingHand);
    let _ = harness.frame(size_40, click_events(osc_pos, Modifiers::NONE));
    assert_eq!(
        OpenTargetCaptureGuard::take(),
        vec!["https://example.com/scrolled".to_owned()]
    );

    // Ctrl+click on absolute file path at row 1, col 92.
    let file_pos = vp.cell_rect(body, 1, 92).expect("scrolled file cell").center();
    let _ = harness.frame(size_40, click_events(file_pos, Modifiers::CTRL));
    assert_eq!(OpenTargetCaptureGuard::take(), vec!["/demo/src/tide.rs".to_owned()]);

    // Ctrl+click on plain URL at row 2, col 94.
    let url_pos = vp.cell_rect(body, 2, 94).expect("scrolled url cell").center();
    let _ = harness.frame(size_40, click_events(url_pos, Modifiers::CTRL));
    assert_eq!(
        OpenTargetCaptureGuard::take(),
        vec!["https://example.com/plain".to_owned()]
    );
    harness.panel.request_shutdown();
}

#[test]
fn ime_rect_tracks_scaled_scrolled_cursor() {
    let mut harness = LiveWidgetHarness::new_snapshot(PanelKind::Claude, true);
    // Position cursor at row 2, column 92 (1-based: row 3, col 93).
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[2J\x1b[3;93H");

    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    // First overflow frame arms once and moves col0 so col 92 is visible; IME rect matches scaled scrolled cell.
    let (body, vp, out) = harness.frame(size_40, Vec::new());
    assert!(vp.first.col0 > 0);
    let expected = vp.cell_rect(body, 2, 92).expect("visible cursor cell");
    let ime = out.platform_output.ime.expect("IME output published");
    assert!(
        (ime.cursor_rect.min - expected.min).length() < 0.01
            && (ime.cursor_rect.size() - expected.size()).length() < 0.01,
        "IME cursor rect {:?} must match scaled scrolled cell {:?}",
        ime.cursor_rect,
        expected
    );

    // Scroll manually back to col0 = 0 so col 92 is off-screen: IME cursor_rect falls back to body.
    let _ = harness.scroll.set_manual_col0(0, vp.max_col0);
    let (body2, vp2, out2) = harness.frame(size_40, Vec::new());
    assert_eq!(vp2.first.col0, 0);
    assert!(vp2.cell_rect(body2, 2, 92).is_none());
    let ime2 = out2.platform_output.ime.expect("IME fallback output");
    assert_eq!(ime2.cursor_rect, body2);
    harness.panel.request_shutdown();
}

#[test]
fn mouse_report_and_local_scroll_do_not_arm() {
    let mut harness = LiveWidgetHarness::new_snapshot(PanelKind::Claude, true);
    let mut history = String::new();
    for idx in 0..80 {
        let _ = write!(history, "line {idx}\r\n");
    }
    history.push_str("\x1b[?1000h\x1b[?1006h\x1b[2;3H");
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(history.as_bytes());

    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    let (_, vp0, _) = harness.frame(size_40, Vec::new());
    let manual_col0 = 25_u16.min(vp0.max_col0);
    let _ = harness.scroll.set_manual_col0(manual_col0, vp0.max_col0);
    let (body, vp1, _) = harness.frame(size_40, Vec::new());
    assert_eq!(vp1.first.col0, manual_col0);

    // 1. Mouse report click must NOT arm follow or move col0.
    let click_pos = vp1
        .cell_rect(body, 2, usize::from(manual_col0) + 5)
        .expect("cell")
        .center();
    let (_, vp_mouse, _) = harness.frame(
        size_40,
        vec![
            Event::PointerMoved(click_pos),
            Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert_eq!(vp_mouse.first.col0, manual_col0, "mouse report must not arm follow");

    // 2. Local scrollback command (Shift+PageUp) must NOT arm follow or move col0.
    let (_, vp_scroll, _) = harness.frame(
        size_40,
        vec![Event::Key {
            key: Key::PageUp,
            physical_key: Some(Key::PageUp),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }],
    );
    assert_eq!(
        vp_scroll.first.col0, manual_col0,
        "local scroll command must not arm follow"
    );
    assert!(harness.panel.terminal().expect("term").scrollback() > 0);

    // 3. Regular key written to PTY arms follow and returns col0 to caret (col 2 -> col0 = 0).
    let (_, vp_key, _) = harness.frame(size_40, vec![Event::Text("x".into())]);
    assert_eq!(vp_key.first.col0, 0, "regular key must re-arm and return to caret");
    harness.panel.request_shutdown();
}

#[test]
fn narrow_drag_in_terminal_view_sends_zero_pty_resizes() {
    let audit = PtyResizeAuditGuard::start();
    let temp = tempfile::tempdir().expect("tempdir");
    let winch_log = temp.path().join("winch.log");
    // The program reports a signal at once, and a line that it reads after all
    // signals before that line.
    let program = [
        "#!/usr/bin/env python3",
        "import signal, sys, time",
        &format!("log = open({:?}, 'w', buffering=1)", winch_log.display().to_string()),
        "count = 0",
        "def on_winch(sig, frame):",
        "    global count",
        "    count += 1",
        "    log.write(f'winch {count}\\n')",
        "signal.signal(signal.SIGWINCH, on_winch)",
        "log.write('start\\n')",
        "for line in iter(sys.stdin.readline, ''):",
        "    time.sleep(0.05)",
        "    log.write(f'read {line}')",
        "",
    ]
    .join("\n");
    let script_path = write_executable_file(temp.path(), "winch-logger.py", &program);
    let mut harness = LiveWidgetHarness::new(
        PanelKind::Claude,
        &script_path.display().to_string(),
        Vec::new(),
        temp.path(),
        true,
    );
    let _ = wait_for_file_contains(&winch_log, "start", Duration::from_secs(15));
    let _ = harness.frame(Vec2::new(panel_width_for_cols(&harness.ctx, 60), 340.0), Vec::new());
    audit.track_panel(&harness.panel);

    let initial_term = harness.panel.terminal().expect("term");
    assert_eq!((initial_term.rows(), initial_term.cols()), FLOOR);
    let initial_count = initial_term.pty_resize_count();
    // The first frame sends the measured size of a cell one time.
    assert_eq!(initial_count, 1, "resizes of the first frame");
    let _ = wait_for_file_contains(&winch_log, "winch 1\n", Duration::from_secs(15));

    for cols in [40_u16, 50, 59, 60, 61, 80, 100, 119, 59, 40] {
        let size = Vec2::new(panel_width_for_cols(&harness.ctx, cols), 340.0);
        let (_, vp, _) = harness.frame(size, Vec::new());
        if cols < 60 {
            assert!(vp.max_col0 > 0, "cols={cols} must activate horizontal overflow");
        } else {
            assert_eq!(vp.max_col0, 0, "cols={cols} must not show horizontal bar");
        }
    }

    assert_eq!(audit.take_messages_for(&harness.panel), Vec::new());
    let term = harness.panel.terminal().expect("term");
    assert_eq!((term.rows(), term.cols()), FLOOR);
    assert_eq!(term.pty_resize_count(), initial_count);
    // The terminal handles a resize and an input in the order of the calls, so
    // the signal of a resize comes before this line.
    harness.panel.write_input(b"after the drag\n");
    let logged = wait_for_file_contains(&winch_log, "read after the drag\n", Duration::from_secs(15));
    assert!(
        !logged.contains("winch 2"),
        "stand-in program received SIGWINCH during the drag: {logged}"
    );
    harness.panel.request_shutdown();
}

#[test]
fn horizontal_scrollbar_drag_wheel_and_typing_repaint_budget() {
    let mut harness = LiveWidgetHarness::new_snapshot(PanelKind::Claude, true);
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[2J\x1b[1;3H");

    let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
    // Settle initial focus lock.
    let (body, vp0, _) = harness.frame(size_40, Vec::new());
    let (_, vp1, _) = harness.frame(size_40, Vec::new());
    assert!(vp0.max_col0 >= 30);
    assert_eq!(vp1.first.col0, 0);

    // 1. Shift+vertical wheel scrolls columns right and disarms follow.
    let center = body.center();
    let (_, vp_wheel, _) = harness.frame(
        size_40,
        vec![
            Event::PointerMoved(center),
            Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: MouseWheelUnit::Line,
                delta: Vec2::new(0.0, -5.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::SHIFT,
            },
        ],
    );
    assert_eq!(vp_wheel.first.col0, 5, "Shift+wheel down scrolls 5 columns right");

    // 2. Click on right end of horizontal scrollbar moves col0 to max_col0.
    let layout = terminal_layout_with_horizontal_bar(size_40, vp_wheel.cell, 0.0, true);
    let h_bar = layout.horizontal_scrollbar.expect("horizontal scrollbar rect");
    let right_end = Pos2::new(h_bar.max.x - 1.0, h_bar.center().y);
    let (_, vp_bar, _) = harness.frame(size_40, click_events(right_end, Modifiers::NONE));
    assert_eq!(
        vp_bar.first.col0, vp_bar.max_col0,
        "clicking right end of bar scrolls to max_col0"
    );
    drain_to_quiescent(&mut harness, size_40);
    assert!(
        harness.ctx.repaint_causes().is_empty(),
        "widget must settle to zero repaint causes before step 3 (got {:?})",
        harness.ctx.repaint_causes()
    );

    // 3. Program output while disarmed does NOT move col0 and requests zero repaints.
    let repaints = Arc::new(AtomicUsize::new(0));
    let cb_repaints = Arc::clone(&repaints);
    harness.ctx.set_request_repaint_callback(move |_| {
        cb_repaints.fetch_add(1, Ordering::Relaxed);
    });
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[1;119H");
    let (_, vp_stream, out_stream) = harness.frame(size_40, Vec::new());
    assert_eq!(vp_stream.first.col0, vp_bar.max_col0);
    assert_eq!(
        root_repaint_delay(&out_stream),
        Duration::MAX,
        "disarmed output frame must request no repaint; causes={:?}",
        harness.ctx.repaint_causes()
    );
    assert_eq!(repaints.load(Ordering::Relaxed), 0);

    // 4. Typing a key arms follow and stays quiescent while waiting for echo.
    let (_, vp_key, _) = harness.frame(size_40, vec![Event::Text("a".into())]);
    assert_eq!(vp_key.first.col0, vp_key.max_col0);
    for _ in 0..4 {
        let (_, _, out_wait) = harness.frame(size_40, Vec::new());
        if root_repaint_delay(&out_wait) == Duration::MAX {
            break;
        }
    }
    let repaints_before_echo = repaints.load(Ordering::Relaxed);

    // Echo frame while armed moves col0 back to caret and requests 1 immediate repaint.
    harness.panel.terminal().expect("term").feed_static_bytes(b"\x1b[1;3H");
    let (_, vp_echo, out_echo) = harness.frame(size_40, Vec::new());
    assert_eq!(vp_echo.first.col0, 0, "echo returns view to caret");
    assert_eq!(
        root_repaint_delay(&out_echo),
        Duration::ZERO,
        "echo frame while armed must request one immediate follow-up repaint"
    );
    assert_eq!(
        repaints.load(Ordering::Relaxed),
        repaints_before_echo + 1,
        "echo frame must trigger exactly one repaint callback"
    );

    // Quiet frame disarms; 60 idle frames after carryover request 0 repaints.
    let _ = harness.frame(size_40, Vec::new());
    let _ = harness.frame(size_40, Vec::new());
    let repaints_before_idle = repaints.load(Ordering::Relaxed);
    for _ in 0..60 {
        let (_, _, out_idle) = harness.frame(size_40, Vec::new());
        assert_eq!(root_repaint_delay(&out_idle), Duration::MAX);
    }
    assert_eq!(
        repaints.load(Ordering::Relaxed),
        repaints_before_idle,
        "no further repaints across 60 idle frames after disarm"
    );
    harness.panel.request_shutdown();
}

#[test]
fn shell_and_never_entered_agent_panels_stay_exact_without_horizontal_bar() {
    let temp = tempfile::tempdir().expect("tempdir");

    for kind in [PanelKind::Shell, PanelKind::Claude] {
        let mut harness = LiveWidgetHarness::new(
            kind,
            "/bin/sh",
            vec!["-c".into(), "exec sleep 60".into()],
            temp.path(),
            false,
        );
        let size_40 = Vec2::new(panel_width_for_cols(&harness.ctx, 40), 340.0);
        let (_, vp, _) = harness.frame(size_40, Vec::new());
        let (_, vp2, _) = harness.frame(size_40, Vec::new());
        assert_eq!(
            vp2.font_size.to_bits(),
            super::FONT_SIZE.to_bits(),
            "{kind:?} stays 13 pt"
        );
        assert_eq!(vp2.scale.to_bits(), 1.0_f32.to_bits(), "{kind:?} stays scale 1.0");
        assert_eq!(vp2.max_col0, 0, "{kind:?} has no horizontal bar");
        assert_eq!(
            vp2.visible,
            TerminalGridSize::new(
                harness.panel.terminal().expect("term").rows(),
                harness.panel.terminal().expect("term").cols()
            )
        );
        let _ = vp;
        harness.panel.request_shutdown();
    }
}
