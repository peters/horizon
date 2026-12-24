use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::{Context, Event, Pos2, RawInput, Rect, Vec2};
use horizon_core::{Panel, PanelId, PanelKind, PanelOptions, WorkspaceId};

use super::{
    PredictiveEchoFrame, TerminalGridCache, TerminalKeyboardContext, TerminalSelectionDragState, TerminalView,
};
use crate::primary_selection::PrimarySelection;
use crate::test_egui::DiscardTextures;

// Canonical reads wait for a newline, so mouse reports sit in the slave input
// queue. A full queue can block the PTY writer, and the event-loop join then
// keeps the test process alive. Non-canonical reads drain every byte and exit on
// EOF.
const MOUSE_CHILD_ARGS: &str = r#"stty -echo -icanon min 1 time 0 || exit 1
printf '\033[?1003h\033[?1006hREADY'
i=0
while IFS= read -r -n 1 byte; do
  # bash read drops the delimiter, so a newline arrives as an empty byte.
  if [ -z "$byte" ]; then
    i=$((i + 1))
    printf '\rUPDATED-%s' "$i"
  fi
done
exit 0
"#;

// Enough output to fill the scrollback, then a read loop that exits on EOF and
// drains every byte, so a chord that reaches the PTY cannot block the join.
const SCROLLBACK_CHILD_ARGS: &str = r#"i=0
while [ "$i" -lt 200 ]; do
  printf 'LINE-%s\n' "$i"
  i=$((i + 1))
done
printf 'TAIL-MARKER\n'
while IFS= read -r byte; do :; done
exit 0
"#;

struct TerminalHarness {
    ctx: Context,
    panel: Panel,
    cache: TerminalGridCache,
    primary_selection: PrimarySelection,
    clipboard_images: crate::clipboard_image::ClipboardImages,
    selection_drag: TerminalSelectionDragState,
    _state: tempfile::TempDir,
}

impl TerminalHarness {
    fn new() -> Self {
        let mut harness = Self::with_child(MOUSE_CHILD_ARGS);
        harness.wait_until_screen_shows("READY");
        harness.drain_output();
        harness.wait_for_mouse_mode();
        harness
    }

    fn scrollback() -> Self {
        let mut harness = Self::with_child(SCROLLBACK_CHILD_ARGS);
        harness.wait_until_screen_shows("TAIL-MARKER");
        harness
    }

    fn with_child(args: &str) -> Self {
        let state = tempfile::tempdir().expect("private terminal state");
        let panel = Panel::spawn(
            PanelId(42),
            WorkspaceId(7),
            PanelOptions {
                kind: PanelKind::Command,
                command: Some("/bin/bash".into()),
                args: vec!["-c".into(), args.into()],
                cwd: Some(state.path().to_path_buf()),
                transcript_root: Some(state.path().to_path_buf()),
                rows: 16,
                cols: 60,
                ..PanelOptions::default()
            },
        )
        .expect("spawn isolated test terminal");
        Self {
            ctx: Context::default(),
            panel,
            cache: TerminalGridCache::default(),
            primary_selection: PrimarySelection::new(),
            clipboard_images: crate::clipboard_image::ClipboardImages::new(),
            selection_drag: TerminalSelectionDragState::default(),
            _state: state,
        }
    }

    /// Returns after a poll that drained output and saw `text`, so the next frame sees output.
    /// `alacritty_terminal` parses PTY bytes and queues its wakeup while it holds the grid lock.
    /// So each poll retries the snapshot until the grid is free: a poll that drains a wakeup then
    /// sees its text. A poll can also find no output and then see text parsed after that drain.
    /// The wakeup for that text is still in the queue, so the poll does not count. The next poll
    /// drains the wakeup and sees the text.
    /// Do not use it for the first text of a program. The spawn of the terminal drains the wakeups that
    /// arrive before it returns, so for such a text no later poll finds output. Use
    /// [`Self::wait_until_screen_shows`] there.
    fn wait_for_text(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.panel.process_output();
            let had_output = self.panel.had_recent_output();
            let lines = loop {
                if let Some(lines) = self.panel.terminal().expect("terminal").try_last_lines_text(20) {
                    break lines;
                }
                assert!(Instant::now() < deadline, "terminal grid stayed busy");
                std::thread::sleep(Duration::from_millis(1));
            };
            if had_output && lines.contains(text) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "no poll drained output and saw {text}; screen was:\n{}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls until the screen shows `text`. Unlike [`Self::wait_for_text`] this
    /// does not require the poll that drained the output, which matters for a
    /// fixture that prints everything at once and then waits for input.
    fn wait_until_screen_shows(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.panel.process_output();
            if self.text().contains(text) {
                return;
            }
            assert!(Instant::now() < deadline, "the screen never showed {text}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn text(&self) -> String {
        self.panel.terminal().expect("terminal").last_lines_text(20)
    }

    /// Polls until a poll finds no output, so the next frame has no pending wakeup.
    fn drain_output(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.panel.process_output();
            if !self.panel.had_recent_output() {
                return;
            }
            assert!(Instant::now() < deadline, "terminal kept reporting output");
        }
    }

    fn wait_for_mouse_mode(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.panel.process_output();
            let enabled = self
                .panel
                .terminal()
                .expect("terminal")
                .try_with_renderable_content(|content| content.mode.intersects(TermMode::MOUSE_MODE));
            if enabled == Some(true) {
                return;
            }
            assert!(Instant::now() < deadline, "terminal did not enable mouse reporting");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// One frame with `events` offered to the focused terminal, returning the
    /// viewport commands the frame sent to the window system.
    fn frame_with_events(&mut self, events: Vec<Event>) -> Vec<egui::ViewportCommand> {
        let keyboard_events = crate::input::terminal_input_events(&events, Vec::new());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 300.0))),
            events,
            ..RawInput::default()
        };
        self.ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    TerminalView::new(&mut self.panel, Some(&mut self.cache), 0.0).show(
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
            .discard_textures()
            .viewport_output
            .remove(&egui::ViewportId::ROOT)
            .map(|output| output.commands)
            .unwrap_or_default()
    }

    fn frame(&mut self, pointer: Pos2, interactive: bool) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 300.0))),
            events: vec![Event::PointerMoved(pointer)],
            ..RawInput::default()
        };
        let _ = self
            .ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    TerminalView::new(&mut self.panel, Some(&mut self.cache), 0.0).show(
                        ui,
                        true,
                        interactive,
                        &mut self.selection_drag,
                        TerminalKeyboardContext {
                            keyboard_events: &[],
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
    }
}

impl Drop for TerminalHarness {
    fn drop(&mut self) {
        // A panel of a test has no board that closes it, and a dropped terminal
        // only detaches from its program. Without this the recorder of the
        // session (`script`) takes the hangup and waits for the program under
        // it, so both outlive the test process by hours.
        self.panel.end_program();
    }
}

#[test]
fn mouse_reporting_hover_and_canvas_pan_reuse_unchanged_grid() {
    let mut harness = TerminalHarness::new();
    // Warm geometry and drain the resize wakeup before measuring quiet frames.
    for _ in 0..5 {
        harness.panel.process_output();
        harness.frame(Pos2::new(40.0, 40.0), true);
    }
    // A PTY round trip acknowledges startup and resize before counting reuse.
    harness.panel.terminal().expect("terminal").write_input(b"ready\n");
    harness.wait_for_text("UPDATED-1");
    harness.frame(Pos2::new(40.0, 40.0), true);
    harness.panel.process_output();
    let before = harness.cache.rebuilds;
    assert!(before > 0);
    let screen = harness.text();
    // alacritty_terminal can send a Wakeup with no output: when its loop takes an input message
    // before the sender wakes the poller, that wakeup finds nothing to do and is sent as one.
    // Each frame starts after a poll with no output, so such a wakeup cannot rebuild the grid.
    for interactive in [true, false] {
        for x in [50.0, 80.0, 110.0] {
            harness.drain_output();
            let rebuilds = harness.cache.rebuilds;
            harness.frame(Pos2::new(x, 40.0), interactive);
            assert_eq!(
                harness.cache.rebuilds, rebuilds,
                "pointer motion must not rebuild unchanged terminal text (x {x}, interactive {interactive})"
            );
        }
    }
    assert_eq!(harness.text(), screen, "pointer reports must not change the screen");

    harness.panel.terminal().expect("terminal").write_input(b"update\n");
    harness.wait_for_text("UPDATED-2");
    harness.frame(Pos2::new(110.0, 40.0), true);
    assert!(
        harness.cache.rebuilds > before,
        "real terminal output must refresh the cached grid"
    );
}

#[test]
fn tab_does_not_steal_focus_from_another_text_field() {
    let mut harness = TerminalHarness::new();
    let field = egui::Id::unique("synthetic-pin");
    let mut pin = String::new();
    let mut pair_button = None;
    for (frame, events) in [
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    ]
    .into_iter()
    .enumerate()
    {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..RawInput::default()
        };
        let _ = harness
            .ctx
            .run_ui(input, |ui| {
                TerminalView::new(&mut harness.panel, Some(&mut harness.cache), 0.0).show(
                    ui,
                    true,
                    true,
                    &mut harness.selection_drag,
                    TerminalKeyboardContext {
                        keyboard_events: &[],
                        primary_selection: &harness.primary_selection,
                        clipboard_images: &harness.clipboard_images,
                        local_ssh_reconnect_enabled: false,
                        reconnect_requested: &mut false,
                        input_blocked: false,
                        input_blocked_triggered: &mut false,
                        predictive_echo_now: None,
                        pasted_path_out: None,
                    },
                );
                egui::Window::new("Synthetic pairing")
                    .fixed_pos(Pos2::new(30.0, 30.0))
                    .show(ui.ctx(), |ui| {
                        let response = ui.add(egui::TextEdit::singleline(&mut pin).id(field).password(true));
                        if !ui.input(|input| input.key_pressed(egui::Key::Tab)) {
                            response.request_focus();
                        }
                        pair_button = Some(ui.button("Pair").id);
                    });
            })
            .discard_textures();
        if frame >= 2 {
            assert_eq!(
                harness.ctx.memory(egui::Memory::focused),
                if frame == 2 { Some(field) } else { pair_button }
            );
        }
    }
}

#[test]
fn shift_tab_and_escape_stay_locked_to_active_mirror_terminal_and_forward_all_keys() {
    use std::sync::{Arc, Mutex};

    use crate::clipboard_image::ClipboardImages;
    use horizon_core::sync::{SyncPanelMirrorState, SyncScreenSnapshot, with_kitty_keyboard_flags};
    use horizon_core::{PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

    let sent = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let sent_sink = Arc::clone(&sent);
    let (term, handle) = Terminal::spawn_synced_mirror(10, 40, 100);
    handle.set_input_sink(Some(Arc::new(
        move |bytes: &[u8], _: horizon_core::sync::MirrorInputKind| {
            sent_sink.lock().expect("sent lock").push(bytes.to_vec());
        },
    )));
    let mut panel = Panel::from_content(
        PanelId(42),
        WorkspaceId(1),
        PanelKind::Codex,
        PanelContent::Terminal(term),
    );
    let ctx = egui::Context::default();
    let primary_selection = PrimarySelection::default();
    let clipboard_images = ClipboardImages::new();
    let mut selection_drag = TerminalSelectionDragState::default();
    let mut cache = TerminalGridCache::default();

    let mut run_frame = |events: Vec<Event>| {
        let keyboard_events = crate::input::terminal_input_events(&events, Vec::new());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..RawInput::default()
        };
        let _ = ctx
            .run_ui(input, |ui| {
                // Sibling focusable buttons (like Allow/Deny/sidebar) must not steal Shift+Tab or Tab.
                let _ = ui.button("Deny");
                let _ = ui.button("Allow");
                TerminalView::new(&mut panel, Some(&mut cache), 0.0).show(
                    ui,
                    true,
                    true,
                    &mut selection_drag,
                    TerminalKeyboardContext {
                        keyboard_events: &keyboard_events,
                        primary_selection: &primary_selection,
                        clipboard_images: &clipboard_images,
                        local_ssh_reconnect_enabled: false,
                        reconnect_requested: &mut false,
                        input_blocked: false,
                        input_blocked_triggered: &mut false,
                        predictive_echo_now: None,
                        pasted_path_out: None,
                    },
                );
            })
            .discard_textures();
    };

    // Frame 0 claims egui focus and schedules a follow-up frame; Frame 1 installs the focus-lock filter.
    run_frame(Vec::new());
    run_frame(Vec::new());

    // Legacy mode: Shift+Tab, Tab, Escape, then Shift+Tab again, ArrowUp, Ctrl+C.
    run_frame(vec![chord(egui::Key::Tab, egui::Modifiers::SHIFT)]);
    run_frame(vec![chord(egui::Key::Tab, egui::Modifiers::NONE)]);
    run_frame(vec![chord(egui::Key::Escape, egui::Modifiers::NONE)]);
    run_frame(vec![chord(egui::Key::Tab, egui::Modifiers::SHIFT)]);
    run_frame(vec![chord(egui::Key::ArrowUp, egui::Modifiers::NONE)]);
    run_frame(vec![chord(egui::Key::C, egui::Modifiers::CTRL)]);

    let legacy_sent: Vec<Vec<u8>> = std::mem::take(&mut *sent.lock().expect("sent lock"));
    assert_eq!(
        legacy_sent,
        vec![
            b"\x1b[Z".to_vec(),
            b"\t".to_vec(),
            b"\x1b".to_vec(),
            b"\x1b[Z".to_vec(),
            b"\x1b[A".to_vec(),
            b"\x03".to_vec(),
        ],
        "legacy Shift+Tab, Tab, Escape, ArrowUp and Ctrl+C must forward without losing focus"
    );

    // Enable Kitty DISAMBIGUATE_ESC_CODES on the mirror via ScreenSnapshot.input_modes.
    let mut state = SyncPanelMirrorState::new("home", "codex-1");
    let mut snap = SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("home".into(), "codex-1".into(), 1, 1);
    (snap.rows, snap.cols, snap.lines) = (10, 40, vec!["codex> ".into()]);
    snap.input_modes = with_kitty_keyboard_flags(0, 1);
    let _ = state.apply_screen_snapshot(&snap);
    assert!(handle.apply_mirror_state(&state));

    run_frame(vec![chord(egui::Key::Tab, egui::Modifiers::SHIFT)]);
    run_frame(vec![chord(egui::Key::Enter, egui::Modifiers::SHIFT)]);
    run_frame(vec![chord(egui::Key::Escape, egui::Modifiers::NONE)]);
    run_frame(vec![chord(egui::Key::Tab, egui::Modifiers::SHIFT)]);

    let kitty_sent: Vec<Vec<u8>> = std::mem::take(&mut *sent.lock().expect("sent lock"));
    assert_eq!(
        kitty_sent,
        vec![
            b"\x1b[9;2u".to_vec(),
            b"\x1b[13;2u".to_vec(),
            b"\x1b[27u".to_vec(),
            b"\x1b[9;2u".to_vec(),
        ],
        "Kitty Shift+Tab, Shift+Enter and Escape must forward to the mirror input sink"
    );
}

fn scrollback(harness: &TerminalHarness) -> usize {
    harness.panel.terminal().expect("terminal").scrollback()
}

fn chord(key: egui::Key, modifiers: egui::Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn terminal_clipboard_chords_ask_the_window_for_the_clipboard() {
    let mut harness = TerminalHarness::new();
    // The terminal must be reachable by the frame's focus resolution first.
    harness.frame(Pos2::new(40.0, 40.0), true);
    for modifiers in [egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Modifiers::SHIFT] {
        let key = if modifiers.ctrl {
            egui::Key::V
        } else {
            egui::Key::Insert
        };
        let commands = harness.frame_with_events(vec![chord(key, modifiers)]);
        assert!(
            commands.contains(&egui::ViewportCommand::RequestPaste),
            "{modifiers:?}+{key:?} must ask the window for the clipboard, got {commands:?}"
        );
    }
}

#[test]
fn shift_page_and_home_end_scroll_the_scrollback_without_touching_the_program() {
    let mut harness = TerminalHarness::scrollback();
    harness.frame(Pos2::new(40.0, 40.0), true);

    let history = harness.panel.terminal().expect("terminal").history_size();
    assert!(
        history > 20,
        "the fixture must fill the scrollback, got {history} lines"
    );
    assert_eq!(scrollback(&harness), 0, "the newest output is in view");

    let commands = harness.frame_with_events(vec![chord(egui::Key::PageUp, egui::Modifiers::SHIFT)]);
    assert!(
        commands.is_empty(),
        "a scroll chord must not ask the window for anything"
    );
    assert_eq!(
        scrollback(&harness),
        15,
        "one page of a 16-row panel, keeping one line of context"
    );

    harness.frame_with_events(vec![chord(egui::Key::PageUp, egui::Modifiers::SHIFT)]);
    assert_eq!(scrollback(&harness), 30, "a repeated page press keeps scrolling");

    harness.frame_with_events(vec![chord(egui::Key::PageDown, egui::Modifiers::SHIFT)]);
    assert_eq!(scrollback(&harness), 15);

    harness.frame_with_events(vec![chord(egui::Key::Home, egui::Modifiers::SHIFT)]);
    assert_eq!(scrollback(&harness), history, "one keypress reaches the oldest output");

    harness.frame_with_events(vec![chord(egui::Key::End, egui::Modifiers::SHIFT)]);
    assert_eq!(scrollback(&harness), 0, "one keypress returns to the newest output");

    harness.frame_with_events(vec![chord(
        egui::Key::ArrowUp,
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
    )]);
    assert_eq!(scrollback(&harness), 1, "a control arrow scrolls a single line");
}

/// The longest wait for the processes of a dropped harness to go. It is a hang
/// guard and not a rule of the product: a loaded computer ends a program late.
const AFTER_DROP: Duration = Duration::from_secs(10);

/// A harness whose program a test drops without a board ends both: the recorder
/// of its session (`script`) takes the hangup of a closed terminal and runs on,
/// and the program of the panel runs under it until the test process ends.
#[test]
fn a_harness_that_is_dropped_ends_its_program_and_its_recorder() {
    // The word names this run of the test alone, and it reaches the command line
    // of the recorder and of the program under it.
    let word = format!("hz-dropped-{}", std::process::id());
    // A program that waits for input of its terminal for ever: the recorder of
    // the session holds the other end of that terminal, so it reads no end of
    // file and runs on after the harness is gone.
    let child = format!("printf 'READY'\nwhile IFS= read -r line; do :; done\n# {word}");
    {
        let mut harness = TerminalHarness::with_child(&child);
        harness.wait_until_screen_shows("READY");
        let running = processes_with(&word);
        assert!(
            !running.is_empty(),
            "the fixture must run under its recorder before the drop: {running:?}"
        );
    }

    let deadline = Instant::now() + AFTER_DROP;
    loop {
        let running = processes_with(&word);
        if running.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "a dropped harness left these processes running: {running:#?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The command lines of the processes of this computer that hold `word`.
fn processes_with(word: &str) -> Vec<String> {
    command_lines().into_iter().filter(|line| line.contains(word)).collect()
}

/// The command lines of every process of this computer.
#[cfg(target_os = "linux")]
fn command_lines() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        })
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).replace('\0', " "))
        .collect()
}

/// The command lines of every process of this computer.
#[cfg(not(target_os = "linux"))]
fn command_lines() -> Vec<String> {
    let answer = std::process::Command::new("ps").args(["-A", "-o", "command="]).output();
    match answer {
        Ok(answer) => String::from_utf8_lossy(&answer.stdout)
            .lines()
            .map(str::to_owned)
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn predictive_echo_paints_underlined_after_confirm_and_clears_on_echo() {
    use crate::clipboard_image::ClipboardImages;
    use crate::theme;
    use egui::Shape;
    use horizon_core::sync::{SyncPanelMirrorState, SyncScreenSnapshot};
    use horizon_core::{PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

    let (term, handle) = Terminal::spawn_synced_mirror(8, 40, 100);
    let mut mirror_state = SyncPanelMirrorState::new("home", "shell-1");
    let mut snap = SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("home".into(), "shell-1".into(), 1, 1);
    (snap.rows, snap.cols, snap.lines) = (8, 40, vec!["$ ".into()]);
    (snap.cursor_row, snap.cursor_col, snap.cursor_visible) = (0, 2, true);
    let _ = mirror_state.apply_screen_snapshot(&snap);
    assert!(handle.apply_mirror_state(&mirror_state));

    let mut panel = Panel::from_content(
        PanelId(77),
        WorkspaceId(1),
        PanelKind::Shell,
        PanelContent::Terminal(term),
    );
    let ctx = egui::Context::default();
    let primary_selection = PrimarySelection::default();
    let clipboard_images = ClipboardImages::new();
    let mut selection_drag = TerminalSelectionDragState::default();
    let mut cache = TerminalGridCache::default();
    let t0 = Instant::now();

    let mut run_frame = |events: Vec<Event>, now: Instant| -> Vec<Shape> {
        let keyboard_events = crate::input::terminal_input_events(&events, Vec::new());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 300.0))),
            events,
            ..RawInput::default()
        };
        let mut out = ctx
            .run_ui(input, |ui| {
                TerminalView::new(&mut panel, Some(&mut cache), 0.0)
                    .with_predictive_echo(Some(PredictiveEchoFrame {
                        now,
                        max_age: Duration::from_secs(1),
                    }))
                    .show(
                        ui,
                        true,
                        true,
                        &mut selection_drag,
                        TerminalKeyboardContext {
                            keyboard_events: &keyboard_events,
                            primary_selection: &primary_selection,
                            clipboard_images: &clipboard_images,
                            local_ssh_reconnect_enabled: false,
                            reconnect_requested: &mut false,
                            input_blocked: false,
                            input_blocked_triggered: &mut false,
                            predictive_echo_now: None,
                            pasted_path_out: None,
                        },
                    );
            })
            .discard_textures();
        out.shapes.drain(..).map(|clipped| clipped.shape).collect()
    };

    let accent = theme::ACCENT();
    let count_accent_underlines = |shapes: &[Shape]| {
        shapes
            .iter()
            .filter(|shape| matches!(shape, Shape::LineSegment { stroke, .. } if stroke.color == accent))
            .count()
    };

    // Claim focus and observe initial mirror grid.
    let _ = run_frame(Vec::new(), t0);
    let _ = run_frame(Vec::new(), t0 + Duration::from_millis(10));

    // First key 'a' starts hidden: no accent underline drawn yet.
    let shapes_first = run_frame(vec![Event::Text("a".into())], t0 + Duration::from_millis(20));
    assert_eq!(count_accent_underlines(&shapes_first), 0);

    // Home confirms 'a'.
    snap.screen_rev = 2;
    snap.lines = vec!["$ a".into()];
    snap.cursor_col = 3;
    let _ = mirror_state.apply_screen_snapshot(&snap);
    assert!(handle.apply_mirror_state(&mirror_state));

    // Second key 'b' followed by Space and 'c' are predicted and drawn with accent underlines!
    let shapes_second = run_frame(
        vec![
            Event::Text("b".into()),
            chord(egui::Key::Space, egui::Modifiers::NONE),
            Event::Text(" ".into()),
            Event::Text("c".into()),
        ],
        t0 + Duration::from_millis(160),
    );
    assert_eq!(count_accent_underlines(&shapes_second), 3);

    // Home confirms "b c": underline overlay disappears.
    snap.screen_rev = 3;
    snap.lines = vec!["$ ab c".into()];
    snap.cursor_col = 6;
    let _ = mirror_state.apply_screen_snapshot(&snap);
    assert!(handle.apply_mirror_state(&mirror_state));

    let shapes_confirmed = run_frame(Vec::new(), t0 + Duration::from_millis(300));
    assert_eq!(count_accent_underlines(&shapes_confirmed), 0);
}

#[test]
fn scaled_mirror_selection_maps_through_grid_viewport() {
    use crate::clipboard_image::ClipboardImages;
    use horizon_core::sync::{SyncPanelMirrorState, SyncScreenSnapshot};
    use horizon_core::{PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

    let (term, handle) = Terminal::spawn_synced_mirror(60, 200, 100);
    let mut state = SyncPanelMirrorState::new("home", "mirror-scale");
    let mut snap = SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("home".into(), "mirror-scale".into(), 1, 1);
    let mut line = ".".repeat(100);
    line.push_str("SCALED_TARGET");
    line.push_str(&".".repeat(87));
    (snap.rows, snap.cols, snap.lines) = (60, 200, vec![line]);
    let _ = state.apply_screen_snapshot(&snap);
    assert!(handle.apply_mirror_state(&state));

    let mut panel = Panel::from_content(
        PanelId(88),
        WorkspaceId(1),
        PanelKind::Shell,
        PanelContent::Terminal(term),
    );
    let ctx = egui::Context::default();
    let primary_selection = PrimarySelection::default();
    let clipboard_images = ClipboardImages::new();
    let mut selection_drag = TerminalSelectionDragState::default();
    let mut cache = TerminalGridCache::default();
    let panel_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 260.0));

    let mut run_frame = |events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(panel_rect),
            events,
            ..RawInput::default()
        };
        let _ = ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    TerminalView::new(&mut panel, Some(&mut cache), 0.0).show(
                        ui,
                        true,
                        true,
                        &mut selection_drag,
                        TerminalKeyboardContext {
                            keyboard_events: &[],
                            primary_selection: &primary_selection,
                            clipboard_images: &clipboard_images,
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
    };

    run_frame(Vec::new());
    // Compute the exact scaled cell centers via grid_viewport and prove the
    // live TerminalView pointer drag selects the exact 13-character target.
    let base = super::grid_metrics(&ctx);
    let vp = super::grid_viewport::grid_viewport(
        &super::grid_viewport::GridViewportInput {
            body: super::layout::mirror_body_size(panel_rect.size()),
            base,
            grid: horizon_core::TerminalGridSize::new(60, 200),
            fit: super::grid_viewport::GridFit::FitBoth,
            offsets: super::grid_viewport::GridOffsets::default(),
        },
        |size| super::measure_cell(&ctx, size),
    );
    assert!(vp.scale < 0.5, "mirror must scale down in a 500x260 panel");
    let body = super::layout::terminal_layout(panel_rect.size(), vp.cell, 0.0).body;
    let first = vp.cell_rect(body, 0, 100).expect("first target cell");
    let last = vp.cell_rect(body, 0, 112).expect("last target cell");
    let start = Pos2::new(first.min.x + vp.cell.x * 0.25, first.center().y);
    let end = Pos2::new(last.min.x + vp.cell.x * 0.75, last.center().y);
    run_frame(vec![
        Event::PointerMoved(start),
        Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        Event::PointerMoved(end),
        Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);

    let selected = panel
        .terminal()
        .expect("terminal")
        .selection_to_string()
        .expect("scaled selection text");
    assert_eq!(
        selected, "SCALED_TARGET",
        "scaled mirror drag must select exact target columns 100..=112"
    );
}
