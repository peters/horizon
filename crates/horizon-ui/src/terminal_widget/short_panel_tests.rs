use std::fmt::Write as _;
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::{Context, Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, Vec2};
use horizon_core::{
    CONVERSATION_MIN_PTY_COLS, CONVERSATION_MIN_PTY_ROWS, ConversationPtyWidthMode, Panel, PanelContent, PanelId,
    PanelKind, PanelOptions, PanelView, Terminal, TerminalGridSize, WorkspaceId,
};

use super::grid_viewport::GridViewport;
use super::layout::{
    HORIZONTAL_SCROLLBAR_RESERVE, SCROLLBAR_GAP, SCROLLBAR_WIDTH, terminal_layout_with_horizontal_bar,
};
use super::open_target::OpenTargetCaptureGuard;
use super::pty_size::pty_resize_audit::PtyResizeAuditGuard;
use super::scroll_state::scroll_terminal_to_search_match;
use super::{
    ConversationPtyPolicy, FONT_SIZE, LINE_HEIGHT_FACTOR, TerminalGridCache, TerminalKeyboardContext,
    TerminalScrollState, TerminalSelectionDragState, TerminalView,
};
use crate::clipboard_image::ClipboardImages;
use crate::primary_selection::PrimarySelection;
use crate::test_egui::DiscardTextures as _;

const FIXED_POLICY: ConversationPtyPolicy = ConversationPtyPolicy {
    conversation_view_enabled: true,
    pty_width_mode: ConversationPtyWidthMode::Fixed,
};

const FOLLOW_POLICY: ConversationPtyPolicy = ConversationPtyPolicy {
    conversation_view_enabled: true,
    pty_width_mode: ConversationPtyWidthMode::FollowPanel,
};

const FLOOR: (u16, u16) = (CONVERSATION_MIN_PTY_ROWS, CONVERSATION_MIN_PTY_COLS);

fn panel_width_for_cols(ctx: &Context, cols: u16) -> f32 {
    let char_width = super::grid_metrics(ctx).char_width;
    f32::from(cols) * char_width + SCROLLBAR_WIDTH + SCROLLBAR_GAP + 0.5
}

fn panel_height_for_rows(rows: u16, font_size: f32, with_horizontal_bar: bool) -> f32 {
    let reserve = if with_horizontal_bar {
        HORIZONTAL_SCROLLBAR_RESERVE
    } else {
        0.0
    };
    f32::from(rows) * (font_size * LINE_HEIGHT_FACTOR) + reserve + 0.5
}

fn new_test_context() -> Context {
    let ctx = Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    let _ = ctx.run_ui(RawInput::default(), |_| {}).discard_textures();
    ctx
}

fn write_executable_file(dir: &std::path::Path, name: &str, contents: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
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

fn wheel_events(pos: Pos2, delta: Vec2, modifiers: Modifiers) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Line,
            delta,
            phase: egui::TouchPhase::Move,
            modifiers,
        },
    ]
}

fn key_event(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

struct ShortPanelHarness {
    ctx: Context,
    panel: Panel,
    cache: TerminalGridCache,
    scroll: TerminalScrollState,
    selection_drag: TerminalSelectionDragState,
    primary_selection: PrimarySelection,
    clipboard_images: ClipboardImages,
    policy: ConversationPtyPolicy,
    time: f64,
}

impl ShortPanelHarness {
    fn new_snapshot(kind: PanelKind, latch_conversation: bool, policy: ConversationPtyPolicy) -> Self {
        let term = Terminal::new_static(
            CONVERSATION_MIN_PTY_ROWS,
            CONVERSATION_MIN_PTY_COLS,
            2_000,
            false,
            &[],
            false,
        );
        let mut panel = Panel::from_content(PanelId(601), WorkspaceId(1), kind, PanelContent::Terminal(term));
        if latch_conversation {
            panel.set_view(PanelView::Conversation);
            let _ = panel.pty_size_policy(true, policy.pty_width_mode, false);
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
            policy,
            time: 0.0,
        }
    }

    fn new_live(
        kind: PanelKind,
        command: &str,
        args: Vec<String>,
        cwd: &std::path::Path,
        latch_conversation: bool,
        policy: ConversationPtyPolicy,
    ) -> Self {
        let mut panel = Panel::spawn(
            PanelId(602),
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
        .expect("spawn live panel");
        if latch_conversation {
            let _ = panel.pty_size_policy(true, policy.pty_width_mode, false);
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
            policy,
            time: 0.0,
        }
    }

    fn frame(&mut self, size: Vec2, events: Vec<Event>) -> (Rect, GridViewport, egui::FullOutput) {
        let time = self.time;
        self.time += 0.020;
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
                        .with_conversation_pty_policy(self.policy)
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

    fn scrollback(&self) -> usize {
        self.panel.terminal().expect("term").scrollback()
    }
}

#[test]
fn height_drag_below_30_rows_sends_zero_sigwinch_and_keeps_base_cell_size() {
    let audit = PtyResizeAuditGuard::start();
    let temp = tempfile::tempdir().expect("tempdir");
    let winch_log = temp.path().join("height-winch.log");
    let py = format!(
        "#!/usr/bin/env python3\nimport os, signal, time\nlog = open({:?}, 'w', buffering=1)\ndef dims():\n    sz = os.get_terminal_size(0)\n    return (sz.lines, sz.columns)\nlog.write(f'start {{dims()}}\\n')\ndef on_winch(sig, frame):\n    log.write(f'winch {{dims()}}\\n')\nsignal.signal(signal.SIGWINCH, on_winch)\nwhile True:\n    time.sleep(0.2)\n",
        winch_log.display().to_string()
    );
    let script = write_executable_file(temp.path(), "height-winch.py", &py);
    let mut harness = ShortPanelHarness::new_live(
        PanelKind::Claude,
        &script.display().to_string(),
        Vec::new(),
        temp.path(),
        true,
        FIXED_POLICY,
    );
    let _ = wait_for_file_contains(&winch_log, "start (30, 120)", Duration::from_secs(15));

    let wide = panel_width_for_cols(&harness.ctx, 120);
    let _ = harness.frame(Vec2::new(wide, panel_height_for_rows(30, FONT_SIZE, false)), Vec::new());
    // Wait briefly so any initial cell-metric sync signal from the spawn default
    // (8x17 -> measured 7x16) is flushed before we start auditing height drags.
    std::thread::sleep(Duration::from_millis(80));
    let baseline_winch_count = std::fs::read_to_string(&winch_log)
        .expect("read baseline winch log")
        .lines()
        .filter(|line| line.starts_with("winch "))
        .count();
    audit.track_panel(&harness.panel);
    let initial_resizes = harness.panel.terminal().expect("term").pty_resize_count();

    for rows in [29_u16, 24, 18, 12, 8, 15, 29, 12] {
        let size = Vec2::new(wide, panel_height_for_rows(rows, FONT_SIZE, false));
        let (_, vp, _) = harness.frame(size, Vec::new());
        assert_eq!(vp.font_size.to_bits(), FONT_SIZE.to_bits(), "height never shrinks text");
        assert_eq!(vp.visible.rows, rows);
        assert_eq!(vp.max_row0, 30 - rows);
        assert_eq!(vp.max_col0, 0);
    }
    std::thread::sleep(Duration::from_millis(80));

    assert_eq!(audit.take_messages_for(&harness.panel), Vec::new());
    let term = harness.panel.terminal().expect("term");
    assert_eq!((term.rows(), term.cols()), FLOOR);
    assert_eq!(term.pty_resize_count(), initial_resizes);
    let logged = std::fs::read_to_string(&winch_log).expect("read winch log");
    let final_winch_count = logged.lines().filter(|line| line.starts_with("winch ")).count();
    assert_eq!(
        final_winch_count, baseline_winch_count,
        "height drag below 30 rows must send zero SIGWINCH: {logged}"
    );
    harness.panel.request_shutdown();
}

#[test]
fn short_panel_wheel_and_keys_follow_section_35_including_alt_screen_and_mouse_mode() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    let mut buf = String::new();
    for i in 0..55 {
        let _ = write!(buf, "ROW-{i:03}\r\n");
    }
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(buf.as_bytes());
    let history = harness.panel.terminal().expect("term").history_size();
    assert!(history >= 20);

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (body, vp0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp0.visible.rows, 12);
    assert_eq!(vp0.max_row0, 18);
    assert_eq!(vp0.first.row0, 18, "cursor at bottom starts at row0=max_row0");
    assert_eq!(harness.scrollback(), 0);

    // 1. Plain vertical wheel up walks row0 (18 -> 13) before entering scrollback.
    let (_, vp_w1, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 5.0), Modifiers::NONE));
    assert_eq!(vp_w1.first.row0, 13);
    assert_eq!(harness.scrollback(), 0);
    assert!(!harness.scroll.v_follow());

    // 2. Further wheel up crosses seamlessly from row0=0 into scrollback (display_offset > 0).
    let (_, vp_w2, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 16.0), Modifiers::NONE));
    assert_eq!(vp_w2.first.row0, 0);
    assert_eq!(harness.scrollback(), 3);

    // 3. Shift+PageUp / Shift+PageDown step by visible.rows - 1 (= 11).
    let (_, vp_page_up, _) = harness.frame(size, vec![key_event(Key::PageUp, Modifiers::SHIFT)]);
    assert_eq!(vp_page_up.first.row0, 0);
    assert_eq!(harness.scrollback(), 14);
    let (_, vp_page_down, _) = harness.frame(size, vec![key_event(Key::PageDown, Modifiers::SHIFT)]);
    assert_eq!(vp_page_down.first.row0, 0);
    assert_eq!(harness.scrollback(), 3);
    let (_, vp_page_down_live, _) = harness.frame(size, vec![key_event(Key::PageDown, Modifiers::SHIFT)]);
    assert_eq!(harness.scrollback(), 0);
    assert_eq!(
        vp_page_down_live.first.row0, 8,
        "PageDown crosses back into live screen"
    );

    // 4. Ctrl+Shift+Up / Shift+Home / Shift+End walk combined position.
    let (_, vp_up, _) = harness.frame(size, vec![key_event(Key::ArrowUp, Modifiers::CTRL | Modifiers::SHIFT)]);
    assert_eq!(vp_up.first.row0, 7);
    let (_, vp_home, _) = harness.frame(size, vec![key_event(Key::Home, Modifiers::SHIFT)]);
    assert_eq!(vp_home.first.row0, 0);
    assert_eq!(harness.scrollback(), history);
    let (_, vp_end, _) = harness.frame(size, vec![key_event(Key::End, Modifiers::SHIFT)]);
    assert_eq!(harness.scrollback(), 0);
    assert_eq!(vp_end.first.row0, 18);
    assert!(harness.scroll.v_follow());

    // 5. Alternate screen + alternate scroll (history == 0, range is max_row0 only):
    // plain wheel sends arrows (does not move row0); Shift+wheel moves row0.
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[?1049h\x1b[?1007h\x1b[28;1HALT");
    let (_, vp_alt0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_alt0.first.row0, 18);
    let (_, vp_alt_plain, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 4.0), Modifiers::NONE));
    assert_eq!(vp_alt_plain.first.row0, 18, "plain wheel in alt-scroll goes to PTY");
    let (_, vp_alt_shift, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 6.0), Modifiers::SHIFT));
    assert_eq!(
        vp_alt_shift.first.row0, 12,
        "Shift+wheel bypass scrolls alt-screen rows"
    );

    // 6. Mouse reporting mode: plain wheel goes to PTY; Shift+wheel scrolls local rows.
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[?1000h\x1b[?1006h");
    let (_, vp_m_plain, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 4.0), Modifiers::NONE));
    assert_eq!(vp_m_plain.first.row0, 12, "plain wheel in mouse mode goes to PTY");
    let (_, vp_m_shift, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 5.0), Modifiers::SHIFT));
    assert_eq!(vp_m_shift.first.row0, 7, "Shift+wheel in mouse mode scrolls local rows");
    harness.panel.request_shutdown();
}

#[test]
fn a_wheel_that_sends_arrow_keys_is_not_an_answer() {
    let temp = tempfile::tempdir().expect("tempdir");
    let got = temp.path().join("got");
    let script = write_executable_file(
        temp.path(),
        "full-screen.sh",
        &format!(
            "#!/bin/sh\nstty raw -echo\nprintf '\\033[?1049h\\033[?1007hready'\ncat > '{}'\n",
            got.display()
        ),
    );
    let mut harness = ShortPanelHarness::new_live(
        PanelKind::Claude,
        &script.display().to_string(),
        Vec::new(),
        temp.path(),
        false,
        FIXED_POLICY,
    );
    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(30, FONT_SIZE, false),
    );
    let started = Instant::now();
    let modes = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
    while !harness.panel.terminal().expect("term").mode().contains(modes) {
        assert!(started.elapsed() < Duration::from_secs(15), "the program never started");
        std::thread::sleep(Duration::from_millis(10));
        let _ = harness.panel.process_output();
    }
    let (body, ..) = harness.frame(size, Vec::new());
    let _ = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 1.0), Modifiers::NONE));
    let _ = wait_for_file_contains(&got, "A", Duration::from_secs(15));
    let answer = |harness: &ShortPanelHarness| harness.panel.terminal().expect("term").answer_at_millis();
    assert_eq!(answer(&harness), None);

    let _ = harness.frame(size, vec![key_event(Key::ArrowDown, Modifiers::NONE)]);
    assert!(answer(&harness).is_some());
    harness.panel.request_shutdown();
}

#[test]
fn selection_and_copy_span_rows_scrolled_out_at_bottom_and_top() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    let mut payload = String::from("\x1b[2J\x1b[H");
    for row in 0..30 {
        if row > 0 {
            payload.push_str("\r\n");
        }
        let _ = write!(payload, "LINE-{row:02}");
    }
    payload.push_str("\x1b[1;1H");
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(payload.as_bytes());

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (body, vp0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp0.visible.rows, 12);
    assert_eq!(vp0.first.row0, 0, "cursor at row 0 shows rows 0..=11");

    // Start selection on row 8, col 0, and drag below body.max.y so autoscroll
    // walks row0 from 0 to 18 and selects across rows scrolled out at the bottom.
    let start_pos = vp0.cell_rect(body, 8, 0).expect("row 8").left_center() + Vec2::new(1.0, 0.0);
    let _ = harness.frame(
        size,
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
    let past_bottom = Pos2::new(body.min.x + vp0.cell.x * 8.0, body.max.y + vp0.cell.y * 3.0);
    for _ in 0..10 {
        let _ = harness.frame(size, vec![Event::PointerMoved(past_bottom)]);
    }
    let (_, vp_after, _) = harness.frame(
        size,
        vec![
            Event::PointerMoved(past_bottom),
            Event::PointerButton {
                pos: past_bottom,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert_eq!(vp_after.first.row0, 18, "bottom autoscroll reached row0=18");
    let copied = harness
        .panel
        .terminal()
        .expect("term")
        .selection_to_string()
        .expect("copied text");
    assert!(copied.contains("LINE-08"), "missing start row 8 in {copied:?}");
    assert!(
        copied.contains("LINE-20"),
        "missing scrolled-out middle row 20 in {copied:?}"
    );
    assert!(
        copied.contains("LINE-29"),
        "missing scrolled-out bottom row 29 in {copied:?}"
    );
    harness.panel.request_shutdown();
}

#[test]
fn hit_testing_link_file_and_mouse_report_with_vertical_horizontal_and_scale() {
    let _open_guard = OpenTargetCaptureGuard::start();
    let temp = tempfile::tempdir().expect("tempdir");
    let log_path = temp.path().join("sgr-2d.log");
    let pad = " ".repeat(82);
    let py = [
        "#!/usr/bin/env python3",
        "import os, select, sys, time, tty",
        "fd = 0",
        "tty.setraw(fd)",
        &format!(
            "sys.stdout.write('\\x1b[2J\\x1b[21;1H{pad}\\x1b]8;;https://example.com/2d\\x07LINK2D\\x1b]8;;\\x07\\r\\n{pad}/demo/src/reef.rs:7\\r\\n{pad}MOUSE_CELL\\x1b[?1000h\\x1b[?1006h\\x1b[25;90H')"
        ),
        "sys.stdout.flush()",
        &format!("log = open({:?}, 'wb', buffering=0)", log_path.display().to_string()),
        "end = time.time() + 15",
        "while time.time() < end:",
        "    r, _, _ = select.select([fd], [], [], 0.05)",
        "    if r:",
        "        d = os.read(fd, 4096)",
        "        if not d: break",
        "        log.write(d); log.flush()",
        "log.close()",
        "",
    ]
    .join("\n");
    let script = write_executable_file(temp.path(), "hit-2d.py", &py);
    let mut harness = ShortPanelHarness::new_live(
        PanelKind::Claude,
        &script.display().to_string(),
        Vec::new(),
        temp.path(),
        true,
        FIXED_POLICY,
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
        assert!(Instant::now() < deadline, "timed out waiting for SGR mouse mode");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Panel both narrower (40 cols -> scale 0.50, 6.5 pt, horizontal bar) AND shorter (12 rows).
    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 40),
        panel_height_for_rows(12, 6.5, true),
    );
    let (_, vp0, _) = harness.frame(size, Vec::new());
    assert!((vp0.font_size - 6.5).abs() <= f32::EPSILON);
    assert!(
        vp0.max_col0 >= 30,
        "expected horizontal overflow (got {})",
        vp0.max_col0
    );
    assert_eq!(
        vp0.visible.rows, 12,
        "horizontal bar reserve must reflect in visible.rows"
    );
    assert_eq!(vp0.max_row0, 18);

    // Manually position at simultaneous non-zero row0 AND non-zero col0.
    let _ = harness.scroll.set_manual_row0_for_test(14, vp0.max_row0);
    let _ = harness.scroll.set_manual_col0_for_test(30, vp0.max_col0);
    let (body, vp, _) = harness.frame(size, Vec::new());
    assert_eq!((vp.first.row0, vp.first.col0), (14, 30));
    assert!(
        body.height() >= f32::from(vp.visible.rows) * vp.cell.y - 0.1,
        "body height after horizontal bar reserve must fit all visible rows"
    );

    // 1. Plain click opens OSC 8 hyperlink at row 20, col 84.
    let link_pos = vp.cell_rect(body, 20, 84).expect("osc8 cell").center();
    let _ = harness.frame(size, click_events(link_pos, Modifiers::NONE));
    assert_eq!(
        OpenTargetCaptureGuard::take(),
        vec!["https://example.com/2d".to_owned()]
    );

    // 2. Ctrl+click opens file path at row 21, col 85.
    let file_pos = vp.cell_rect(body, 21, 85).expect("file cell").center();
    let _ = harness.frame(size, click_events(file_pos, Modifiers::CTRL));
    assert_eq!(OpenTargetCaptureGuard::take(), vec!["/demo/src/reef.rs".to_owned()]);

    // 3. Plain click on non-link cell at row 22, col 85 sends exact 1-based SGR mouse report (col=86, row=23).
    let mouse_pos = vp.cell_rect(body, 22, 85).expect("mouse cell").center();
    let _ = harness.frame(size, click_events(mouse_pos, Modifiers::NONE));
    let logged = wait_for_file_contains(&log_path, "\x1b[<0;86;23m", Duration::from_secs(10));
    assert!(logged.contains("\x1b[<0;86;23M"), "missing SGR press in {logged:?}");
    harness.panel.request_shutdown();
}

#[test]
fn ime_rect_tracks_scaled_vertical_and_horizontal_offset_and_falls_back_when_offscreen() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    // Cursor at 0-based row 24, col 92 (1-based: 25;93).
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[2J\x1b[25;93H");

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 40),
        panel_height_for_rows(12, 6.5, true),
    );
    let (body, vp, out) = harness.frame(size, Vec::new());
    assert!(vp.first.row0 > 0 && vp.first.col0 > 0);
    let expected = vp.cell_rect(body, 24, 92).expect("visible cursor cell");
    let ime = out.platform_output.ime.expect("IME output");
    assert!(
        (ime.cursor_rect.min - expected.min).length() < 0.01
            && (ime.cursor_rect.size() - expected.size()).length() < 0.01,
        "IME cursor rect {:?} must match scaled 2D-scrolled cell {:?}",
        ime.cursor_rect,
        expected
    );

    // Scroll vertically to top (row0 = 0) so row 24 is off-screen: IME falls back to body rect.
    let _ = harness.scroll.set_manual_row0_for_test(0, vp.max_row0);
    let (body2, vp2, out2) = harness.frame(size, Vec::new());
    assert_eq!(vp2.first.row0, 0);
    assert!(vp2.cell_rect(body2, 24, 92).is_none());
    let ime2 = out2.platform_output.ime.expect("IME fallback");
    assert!(
        (ime2.cursor_rect.min - body2.min).length() < 0.01 && (ime2.cursor_rect.size() - body2.size()).length() < 0.01,
        "IME fallback rect {:?} must match body {:?}",
        ime2.cursor_rect,
        body2
    );
    harness.panel.request_shutdown();
}

#[test]
fn search_jump_reveals_row_in_short_panel_and_holds_against_follow() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    let mut payload = String::new();
    for idx in 0..60 {
        let _ = write!(payload, "MATCH-LINE-{idx:02}\r\n");
    }
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(payload.as_bytes());

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (_, vp0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp0.visible.rows, 12);
    assert_eq!(vp0.max_row0, 18);
    assert_eq!(vp0.first.row0, 18);

    let (lines, total) = harness.panel.terminal().expect("term").full_text_lines(1_000);
    let history = harness.panel.terminal().expect("term").history_size();
    assert_eq!(total, history + 30);

    // 1. Jump to a row in the mid live screen (grid row 10 -> line_index = history + 10):
    // centers inside live screen with display_offset == 0 and row0 == 5.
    let live_mid_idx = history + 10;
    assert!(lines[live_mid_idx].contains("MATCH-LINE-"));
    scroll_terminal_to_search_match(
        harness.panel.terminal_mut().expect("term"),
        Some(&mut harness.scroll),
        live_mid_idx,
        total,
    );
    assert_eq!(harness.scrollback(), 0);
    assert!(!harness.scroll.v_follow());
    let (_, vp_mid, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_mid.first.row0, 5);
    assert!(
        10 >= vp_mid.first.row0 && 10 < vp_mid.first.row0 + vp_mid.visible.rows,
        "live screen row 10 must be visible after search jump (row0={})",
        vp_mid.first.row0
    );

    // 2. Jump to a row near the top of the live screen (grid row 4 -> line_index = history + 4):
    // centering crosses 1 line into scrollback (display_offset == 1, row0 == 0) so row 4 is centered.
    let live_top_idx = history + 4;
    assert!(lines[live_top_idx].contains("MATCH-LINE-"));
    scroll_terminal_to_search_match(
        harness.panel.terminal_mut().expect("term"),
        Some(&mut harness.scroll),
        live_top_idx,
        total,
    );
    assert_eq!(harness.scrollback(), 1);
    assert!(!harness.scroll.v_follow());
    let (_, vp_live, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_live.first.row0, 0);
    let top_line_from_bottom = total - 1 - live_top_idx;
    let top_vis_bottom = harness.scrollback() + usize::from(vp_live.max_row0);
    let top_vis_top = top_vis_bottom + usize::from(vp_live.visible.rows) - 1;
    assert!(
        top_line_from_bottom >= top_vis_bottom && top_line_from_bottom <= top_vis_top,
        "live screen row 4 (from_bottom={top_line_from_bottom}) outside [{top_vis_bottom}..={top_vis_top}]"
    );

    // 3. Jump into scrollback (line_index = 5).
    scroll_terminal_to_search_match(
        harness.panel.terminal_mut().expect("term"),
        Some(&mut harness.scroll),
        5,
        total,
    );
    let (_, vp_hist, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_hist.first.row0, 0);
    let sb = harness.scrollback();
    let line_from_bottom = total - 1 - 5;
    let bottom_visible = sb + usize::from(vp_hist.max_row0);
    let top_visible = bottom_visible + usize::from(vp_hist.visible.rows) - 1;
    assert!(
        line_from_bottom >= bottom_visible && line_from_bottom <= top_visible,
        "scrollback match (from_bottom={line_from_bottom}) outside [{bottom_visible}..={top_visible}]"
    );

    // 3. Pressing a key after search jump returns to the live input cursor row.
    let (_, vp_key, _) = harness.frame(size, vec![Event::Text("a".into())]);
    assert_eq!(harness.scrollback(), 0);
    assert!(harness.scroll.v_follow());
    assert_eq!(vp_key.first.row0, 18);
    harness.panel.request_shutdown();
}

#[test]
fn short_panel_manual_scroll_holds_during_streaming_and_key_returns_to_input() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\x1b[2J\x1b[6;3HPROMPT");

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (body, vp0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp0.first.row0, 0, "high cursor starts at row0=0");

    // Stream lines down to row 24 + into scrollback: follow tracks cursor smoothly.
    let mut stream = String::new();
    for i in 0..38 {
        let _ = write!(stream, "\r\nOUT-{i:02}");
    }
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(stream.as_bytes());
    let (_, vp_stream, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_stream.first.row0, 18);
    assert_eq!(harness.scrollback(), 0);

    // Manual scroll up into scrollback; further streaming must keep the view fixed.
    let (_, vp_up, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(0.0, 22.0), Modifiers::NONE));
    assert_eq!(vp_up.first.row0, 0);
    let pinned_offset = harness.scrollback();
    assert_eq!(pinned_offset, 4);
    assert!(!harness.scroll.v_follow());

    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(b"\r\nMORE-1\r\nMORE-2\r\nMORE-3");
    let (_, vp_held, _) = harness.frame(size, Vec::new());
    assert_eq!(vp_held.first.row0, 0);
    assert!(
        harness.scrollback() >= pinned_offset,
        "manual scrollback view must stay pinned during streaming"
    );

    // A key returns immediately from scrollback to the live input cursor row.
    let (_, vp_ret, _) = harness.frame(size, vec![Event::Text("k".into())]);
    assert_eq!(harness.scrollback(), 0);
    assert_eq!(vp_ret.first.row0, 18);
    assert!(harness.scroll.v_follow());
    harness.panel.request_shutdown();
}

#[test]
fn shell_never_entered_and_follow_panel_stay_exact_when_short() {
    let temp = tempfile::tempdir().expect("tempdir");
    for (kind, latch, policy) in [
        (PanelKind::Shell, false, FIXED_POLICY),
        (PanelKind::Claude, false, FIXED_POLICY),
        (PanelKind::Claude, true, FOLLOW_POLICY),
    ] {
        let mut harness = ShortPanelHarness::new_live(
            kind,
            "/bin/sh",
            vec!["-c".into(), "exec sleep 60".into()],
            temp.path(),
            latch,
            policy,
        );
        let size = Vec2::new(
            panel_width_for_cols(&harness.ctx, 120),
            panel_height_for_rows(12, FONT_SIZE, false),
        );
        let _ = harness.frame(size, Vec::new());
        let (_, vp, _) = harness.frame(size, Vec::new());
        assert_eq!(vp.font_size.to_bits(), FONT_SIZE.to_bits());
        assert_eq!(vp.scale.to_bits(), 1.0_f32.to_bits());
        assert_eq!(
            vp.max_row0, 0,
            "{kind:?} latch={latch} policy={policy:?} must stay Exact"
        );
        assert_eq!(vp.max_col0, 0);
        assert_eq!(
            vp.visible,
            TerminalGridSize::new(
                harness.panel.terminal().expect("term").rows(),
                harness.panel.terminal().expect("term").cols(),
            )
        );
        harness.panel.request_shutdown();
    }

    // Synced away mirror stays FitBoth (max_row0 == 0, max_col0 == 0) even when short.
    let (mirror_term, _handle) = Terminal::spawn_synced_mirror(30, 120, 2_000);
    let mut mirror_panel = Panel::from_content(
        PanelId(603),
        WorkspaceId(1),
        PanelKind::Claude,
        PanelContent::Terminal(mirror_term),
    );
    mirror_panel.set_view(PanelView::Terminal);
    let mut mirror_harness = ShortPanelHarness {
        ctx: new_test_context(),
        panel: mirror_panel,
        cache: TerminalGridCache::default(),
        scroll: TerminalScrollState::default(),
        selection_drag: TerminalSelectionDragState::default(),
        primary_selection: PrimarySelection::new(),
        clipboard_images: ClipboardImages::new(),
        policy: FIXED_POLICY,
        time: 0.0,
    };
    let short_size = Vec2::new(
        panel_width_for_cols(&mirror_harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (_, vp_mirror, _) = mirror_harness.frame(short_size, Vec::new());
    assert!(vp_mirror.font_size < FONT_SIZE, "mirror scales by height in FitBoth");
    assert_eq!(vp_mirror.visible, TerminalGridSize::new(30, 120));
    assert_eq!((vp_mirror.max_row0, vp_mirror.max_col0), (0, 0));
}

#[test]
fn manual_scroll_keeps_vertical_follow_when_view_does_not_move_or_stays_in_cursor_band() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    let mut buf = String::new();
    for i in 0..55 {
        let _ = write!(buf, "ROW-{i:03}\r\n");
    }
    // Park the cursor on grid row 23 (zero-based), as a permission prompt does.
    buf.push_str("\x1b[24;1H");
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(buf.as_bytes());

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 120),
        panel_height_for_rows(12, FONT_SIZE, false),
    );
    let (body, vp0, _) = harness.frame(size, Vec::new());
    assert_eq!(vp0.max_row0, 18);
    // The cursor band of a 12-row view is rows [row0 + 4, row0 + 7]: row 23 gives row0 = 16.
    assert_eq!(vp0.first.row0, 16);
    assert!(harness.scroll.v_follow());
    let wheel = |lines: f32| wheel_events(body.center(), Vec2::new(0.0, lines), Modifiers::NONE);

    // Two lines down land on the bottom; row 23 is inside the band [22, 25]: follow stays on.
    let (_, vp_bottom, _) = harness.frame(size, wheel(-2.0));
    assert_eq!(vp_bottom.first.row0, 18);
    assert!(
        harness.scroll.v_follow(),
        "a scroll that lands in the cursor band keeps follow"
    );

    // One more line down does not move the view: follow stays on.
    let (_, vp_still, _) = harness.frame(size, wheel(-1.0));
    assert_eq!(vp_still.first.row0, 18);
    assert_eq!(harness.scrollback(), 0);
    assert!(harness.scroll.v_follow(), "a write that does not move keeps follow");

    // One line up: band [21, 24] still holds row 23: follow stays on.
    let (_, vp_up1, _) = harness.frame(size, wheel(1.0));
    assert_eq!(vp_up1.first.row0, 17);
    assert!(harness.scroll.v_follow());

    // Two more lines up: band [19, 22] no longer holds row 23: follow turns off.
    let (_, vp_out, _) = harness.frame(size, wheel(2.0));
    assert_eq!(vp_out.first.row0, 15);
    assert!(
        !harness.scroll.v_follow(),
        "a scroll that leaves the cursor band turns follow off"
    );

    // Back into the band without a key: follow returns.
    let (_, vp_back, _) = harness.frame(size, wheel(-1.0));
    assert_eq!(vp_back.first.row0, 16);
    assert!(harness.scroll.v_follow());
    harness.panel.request_shutdown();
}

#[test]
fn narrow_and_short_panel_interplay_bars_diagonal_wheel_and_scrollbar_drag() {
    let mut harness = ShortPanelHarness::new_snapshot(PanelKind::Claude, true, FIXED_POLICY);
    let mut payload = String::new();
    for idx in 0..50 {
        let _ = write!(payload, "NARROW-SHORT-{idx:02} {}\r\n", "x".repeat(95));
    }
    harness
        .panel
        .terminal()
        .expect("term")
        .feed_static_bytes(payload.as_bytes());
    let history = harness.panel.terminal().expect("term").history_size();
    assert!(history >= 15);

    let size = Vec2::new(
        panel_width_for_cols(&harness.ctx, 40),
        panel_height_for_rows(12, 6.5, true),
    );
    let (body, vp0, _) = harness.frame(size, Vec::new());
    assert!(vp0.max_col0 >= 30);
    assert_eq!(vp0.max_row0, 18);
    assert_eq!(vp0.first.row0, 18);

    // Both scrollbars exist and do not overlap the body.
    let layout = terminal_layout_with_horizontal_bar(size, vp0.cell, 0.0, true);
    let h_bar = layout.horizontal_scrollbar.expect("horizontal scrollbar");
    assert!(h_bar.min.y > body.max.y);
    assert!(layout.scrollbar.min.x > body.max.x);

    // Diagonal wheel moves both row0 and col0 in one event.
    let (_, vp_diag, _) = harness.frame(size, wheel_events(body.center(), Vec2::new(-6.0, 7.0), Modifiers::NONE));
    assert_eq!(vp_diag.first.col0, 6);
    assert_eq!(vp_diag.first.row0, 11);
    assert!(!harness.scroll.v_follow());

    // Vertical scrollbar click at top jumps all the way to top of scrollback (row0=0, display_offset=history).
    let bar_top_pos = Pos2::new(layout.scrollbar.center().x, layout.scrollbar.min.y + 1.0);
    let (_, vp_after_top, _) = harness.frame(size, click_events(bar_top_pos, Modifiers::NONE));
    assert_eq!(vp_after_top.first.row0, 0);
    assert_eq!(harness.scrollback(), history);
    assert!(!harness.scroll.v_follow());

    // Vertical scrollbar click at bottom returns to v == 0 (display_offset=0, row0=max_row0) and re-attaches v_follow.
    let bar_bottom_pos = Pos2::new(layout.scrollbar.center().x, layout.scrollbar.max.y - 1.0);
    let (_, vp_after_bottom, _) = harness.frame(size, click_events(bar_bottom_pos, Modifiers::NONE));
    assert_eq!(harness.scrollback(), 0);
    assert_eq!(vp_after_bottom.first.row0, 18);
    assert!(harness.scroll.v_follow());
    harness.panel.request_shutdown();
}
