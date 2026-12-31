//! The copy shortcut after a transcript selection went out of sight (CONV-257).
//!
//! The selection is a part of the document, so the shortcut still copies the
//! text, and it does not become an interrupt for the agent.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase, Vec2, ViewportId,
};
use horizon_core::{ConversationSource, PanelId, PanelKind, PanelView};

use super::super::{
    CapturedWrites, HorizonApp, add_capturing_panel, app_with_flag, click_at, frame, key_press, key_release,
    take_writes, wait_for_conversation, wait_for_doc,
};
use super::{
    copied_text, copy_event_forwards_ctrl_c, find_clipped_text, has_selected_text, platform_copy_events, pointer_button,
};
use crate::input::FrameKeyEvent;

const STATUS_ROW: &str = "\u{273d} Checking the buoys\u{2026} (esc to interrupt)\r\n";

fn paragraph(n: usize) -> String {
    format!("Paragraph {n:03} names buoy {n:03} of the harbour.")
}

fn paragraphs(range: std::ops::RangeInclusive<usize>) -> String {
    range.fold(String::new(), |mut out, n| {
        let _ = write!(out, "  {}\r\n\r\n", paragraph(n));
        out
    })
}

struct Stage {
    _tmp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    panel_id: PanelId,
    writes: CapturedWrites,
}

impl Stage {
    /// A working agent with one reply of `count` paragraphs. The empty composer has focus.
    fn new(count: usize) -> Self {
        let (tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        let replay = format!(
            "\x1b[?2004h\u{276f} List the harbour buoys.\r\n\r\n\u{23fa} The list follows.\r\n\r\n{}{STATUS_ROW}",
            paragraphs(1..=count)
        );
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            replay.as_bytes(),
            [40.0, 40.0],
            [820.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        app.sync_composer_focus_for_view(&ctx, panel_id, PanelView::Conversation);
        let mut stage = Self {
            _tmp: tmp,
            ctx,
            app,
            panel_id,
            writes,
        };
        let _ = stage.frame(Vec::new());
        let _ = stage.frame(Vec::new());
        assert!(stage.app.panel_render_caches.conversation_composers[&panel_id].has_focus(&stage.ctx));
        let _ = take_writes(&stage.writes);
        stage
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        frame(&self.ctx, &mut self.app, events)
    }

    fn view(&mut self) -> &mut crate::conversation_view::ConversationView {
        self.app
            .panel_render_caches
            .conversation_views
            .get_mut(&self.panel_id)
            .expect("view")
    }

    /// The text rectangle of a paragraph that is inside the transcript, not in the overscan.
    fn visible(output: &egui::FullOutput, number: usize) -> Option<egui::Rect> {
        let (rect, clip) = find_clipped_text(output, &format!("Paragraph {number:03}"))?;
        clip.contains_rect(rect).then_some(rect)
    }

    /// The middle of the transcript on the screen.
    fn center(output: &egui::FullOutput) -> Pos2 {
        find_clipped_text(output, "Paragraph ").expect("a paragraph").1.center()
    }

    fn wheel(&mut self, at: Pos2, delta_y: f32) -> egui::FullOutput {
        self.frame(vec![
            Event::PointerMoved(at),
            Event::MouseWheel {
                source: MouseWheelSource::Trackpad,
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, delta_y),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ])
    }

    /// Select the words of one visible paragraph.
    fn select(&mut self, output: &egui::FullOutput, number: usize) {
        let rect = Self::visible(output, number).expect("the paragraph is on the screen");
        let from = Pos2::new(rect.left() + 2.0, rect.center().y);
        let to = Pos2::new(rect.right() + 2.0, rect.center().y);
        let _ = self.frame(vec![Event::PointerMoved(from), pointer_button(from, true)]);
        let _ = self.frame(vec![Event::PointerMoved(to)]);
        let _ = self.frame(vec![pointer_button(to, false)]);
        assert!(has_selected_text(&self.ctx), "the drag selects transcript text");
        assert!(take_writes(&self.writes).is_empty());
    }

    /// Scroll far below the top of the transcript with the wheel.
    fn scroll_away(&mut self, output: &egui::FullOutput) {
        let center = Self::center(output);
        let before = self.view().scroll_offset_y();
        for _ in 0..4 {
            let _ = self.wheel(center, -150.0);
        }
        for _ in 0..10 {
            let _ = self.frame(Vec::new());
        }
        assert!(self.view().scroll_offset_y() > before + 500.0, "the wheel scrolls");
        let _ = take_writes(&self.writes);
    }

    /// Select the first paragraph and scroll until it is out of sight.
    fn with_selection_out_of_sight() -> Self {
        let mut stage = Self::new(60);
        let output = stage.at_the_top();
        stage.select(&output, 1);
        stage.scroll_away(&output);
        stage
    }

    /// Move the view without the pointer, far below the top of the transcript.
    fn jump_away(&mut self) {
        self.view().set_scroll_offset_y(2000.0);
        for _ in 0..3 {
            let _ = self.frame(Vec::new());
        }
    }

    fn tap(&mut self, key: Key) {
        let _ = self.frame(vec![key_press(key, Modifiers::NONE)]);
        let _ = self.frame(vec![key_release(key, Modifiers::NONE)]);
    }

    /// Enter submits or queues the prompt while the agent works, clearing the draft and ending selection ownership.
    fn send_prompt(&mut self) {
        self.tap(Key::Enter);
        let queued = self
            .app
            .board
            .panel(self.panel_id)
            .and_then(horizon_core::Panel::message_queue)
            .is_some_and(|queue| queue.len() == 1);
        if queued {
            assert!(
                self.app.panel_render_caches.conversation_composers[&self.panel_id]
                    .draft
                    .is_empty_or_whitespace(),
                "queued prompt cleared the composer draft"
            );
            return;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut written = take_writes(&self.writes);
        while written.last().is_none_or(|bytes| bytes != b"\r") {
            assert!(Instant::now() < deadline, "the prompt goes to the agent: {written:?}");
            std::thread::sleep(Duration::from_millis(5));
            let _ = self.frame(Vec::new());
            written.extend(take_writes(&self.writes));
        }
    }

    fn at_the_top(&mut self) -> egui::FullOutput {
        self.view().set_scroll_offset_y(0.0);
        let _ = self.frame(Vec::new());
        self.frame(Vec::new())
    }

    fn hand_keyboard_to_terminal(&mut self) {
        let _ = self.frame(vec![key_press(Key::Escape, Modifiers::CTRL)]);
        let _ = self.frame(vec![key_release(Key::Escape, Modifiers::CTRL)]);
        let composer = &self.app.panel_render_caches.conversation_composers[&self.panel_id];
        assert!(composer.wants_terminal_keys(), "the hidden terminal has the keyboard");
        let _ = take_writes(&self.writes);
    }

    /// The copy shortcut reaches the agent as an interrupt on this platform.
    fn assert_interrupts(&mut self, label: &str) {
        let (copied, written) = self.copy();
        assert_eq!(copied, "", "{label}");
        let expected = if copy_event_forwards_ctrl_c(self.ctx.os()) {
            vec![b"\x03".to_vec()]
        } else {
            Vec::new()
        };
        assert_eq!(written, expected, "{label}");
    }

    /// The copy shortcut copies `expected` and the agent gets no bytes.
    fn assert_copies(&mut self, expected: &str, label: &str) {
        let (copied, written) = self.copy();
        assert_eq!(copied, expected, "{label}");
        assert!(written.is_empty(), "{label} wrote {written:?}");
    }

    /// The agent replaces its status row with one more paragraph.
    fn add_paragraph(&mut self, number: usize) {
        let more = format!("\x1b[1A\x1b[2K{}{STATUS_ROW}", paragraphs(number..=number));
        self.print(&more, &format!("Paragraph {number:03}"));
    }

    /// The agent prints `output`, and the transcript shows `needle`.
    fn print(&mut self, output: &str, needle: &str) {
        self.app
            .board
            .panel_mut(self.panel_id)
            .and_then(|panel| panel.terminal_mut())
            .expect("terminal")
            .feed_static_bytes(output.as_bytes());
        let arrived = |conversation: &ConversationSource| {
            let doc = conversation.current();
            doc.is_some_and(|doc| format!("{doc:?}").contains(needle))
        };
        let _ = wait_for_conversation(&self.ctx, &mut self.app, self.panel_id, needle, arrived);
    }

    /// Clear the terminal and print a session about the tides, with as many blocks as the first one.
    fn print_another_session(&mut self, count: usize) {
        let tides = paragraphs(1..=count)
            .replace("buoy", "tide")
            .replace("Paragraph", "Section");
        let session = format!(
            "\x1b[2J\x1b[3J\x1b[H\u{276f} Name the tides of the week.\r\n\r\n\u{23fa} The names follow.\r\n\r\n{tides}{STATUS_ROW}"
        );
        self.print(&session, &format!("Section {count:03}"));
    }

    /// Press the copy shortcut. Returns the copied text and the bytes for the agent.
    fn copy(&mut self) -> (String, Vec<Vec<u8>>) {
        let events = platform_copy_events(&self.ctx);
        if copy_event_forwards_ctrl_c(self.ctx.os()) {
            // The hidden terminal tells Ctrl+C from another copy command by the native key.
            let native = vec![FrameKeyEvent::plain_ctrl_c()];
            self.app.frame_keyboard_events.insert(ViewportId::ROOT, native);
        }
        let copied = copied_text(&self.frame(events));
        (copied, take_writes(&self.writes))
    }
}

#[test]
fn copy_after_a_scroll_past_the_selection_does_not_interrupt_the_agent() {
    let mut stage = Stage::with_selection_out_of_sight();
    for press in 1..=2 {
        stage.assert_copies(&paragraph(1), &format!("press {press}"));
    }
}

#[test]
fn copy_after_the_selection_left_does_not_interrupt_from_the_hidden_terminal() {
    let mut stage = Stage::new(60);
    let output = stage.at_the_top();
    stage.hand_keyboard_to_terminal();
    stage.select(&output, 1);
    stage.scroll_away(&output);
    stage.assert_copies(&paragraph(1), "from the hidden terminal");
}

#[test]
fn copy_after_new_text_moved_the_selection_away_does_not_interrupt_the_agent() {
    let mut stage = Stage::new(60);
    let _ = stage.frame(Vec::new());
    let output = stage.frame(Vec::new());
    assert!(stage.view().is_following_tail());
    stage.select(&output, 58);
    // The agent replaces its status row with twelve more paragraphs, one after the other.
    for number in 61..=72 {
        stage.add_paragraph(number);
    }
    let output = stage.frame(Vec::new());
    assert!(stage.view().is_following_tail());
    assert!(Stage::visible(&output, 72).is_some(), "the view follows the end");
    assert!(
        Stage::visible(&output, 58).is_none(),
        "the selected text went away at the top"
    );
    let _ = take_writes(&stage.writes);
    stage.assert_copies(&paragraph(58), "after new text");
}

#[test]
fn a_drag_with_the_wheel_copies_all_the_text_between_its_ends() {
    let mut stage = Stage::new(60);
    let output = stage.at_the_top();
    let first = Stage::visible(&output, 1).expect("the first paragraph is on the screen");
    let from = Pos2::new(first.left() + 2.0, first.center().y);
    let hold = Pos2::new(from.x + 60.0, Stage::center(&output).y);
    let _ = stage.frame(vec![Event::PointerMoved(from), pointer_button(from, true)]);
    let _ = stage.frame(vec![Event::PointerMoved(hold)]);
    assert!(has_selected_text(&stage.ctx));
    for _ in 0..30 {
        let _ = stage.wheel(hold, -40.0);
    }
    let output = stage.frame(vec![pointer_button(hold, false)]);
    assert!(Stage::visible(&output, 1).is_none(), "the start of the drag went away");
    let _ = take_writes(&stage.writes);
    let (copied, written) = stage.copy();
    assert!(written.is_empty(), "wrote {written:?}");
    let lines: Vec<&str> = copied.split("\n\n").collect();
    let whole: Vec<String> = (1..lines.len()).map(paragraph).collect();
    assert!(
        whole.len() > 10,
        "the wheel moves the view by many paragraphs: {copied}"
    );
    assert_eq!(lines[..whole.len()], whole, "no paragraph is missing");
    let last = paragraph(lines.len());
    assert!(
        last.starts_with(lines[whole.len()]),
        "the pointer is in {last}: {copied}"
    );
}

#[test]
fn copy_after_a_double_clicked_word_left_does_not_interrupt_the_agent() {
    let mut stage = Stage::new(60);
    let output = stage.at_the_top();
    let word = Stage::visible(&output, 1).expect("the first paragraph is on the screen");
    for _ in 1..=2 {
        let _ = click_at(&stage.ctx, &mut stage.app, word.center());
    }
    stage.scroll_away(&output);
    let (copied, written) = stage.copy();
    assert!(written.is_empty(), "wrote {written:?}");
    assert!(
        paragraph(1).split(' ').any(|word| word == copied),
        "one word: {copied:?}"
    );
}

#[test]
fn copy_shortcut_interrupts_when_no_text_was_selected() {
    let mut stage = Stage::new(60);
    let _ = stage.at_the_top();
    stage.assert_interrupts("no pointer action");

    let mut stage = Stage::new(60);
    let output = stage.at_the_top();
    let text = Stage::visible(&output, 1).expect("the first paragraph is on the screen");
    let _ = click_at(&stage.ctx, &mut stage.app, text.center());
    let _ = take_writes(&stage.writes);
    stage.assert_interrupts("a click selects no text");
    stage.scroll_away(&output);
    stage.assert_interrupts("a click on text that went away");
}

#[test]
fn copy_shortcut_interrupts_after_the_person_ended_the_selection() {
    let mut stage = Stage::with_selection_out_of_sight();
    let output = stage.frame(Vec::new());
    let center = Stage::center(&output);
    let _ = click_at(&stage.ctx, &mut stage.app, center);
    let _ = click_at(&stage.ctx, &mut stage.app, Pos2::new(1200.0, 1300.0));
    let _ = take_writes(&stage.writes);
    stage.app.board.focus(stage.panel_id);
    stage
        .app
        .sync_composer_focus_for_view(&stage.ctx, stage.panel_id, PanelView::Conversation);
    let _ = stage.frame(Vec::new());
    let _ = stage.frame(Vec::new());
    stage.assert_interrupts("a press somewhere else");

    let mut stage = Stage::with_selection_out_of_sight();
    let _ = stage.frame(vec![Event::Text("a".into())]);
    stage.tap(Key::Backspace);
    let _ = take_writes(&stage.writes);
    stage.assert_interrupts("typed text that is gone again");

    let mut stage = Stage::with_selection_out_of_sight();
    assert!(has_selected_text(&stage.ctx));
    stage.tap(Key::Escape);
    assert_eq!(
        take_writes(&stage.writes),
        [b"\x1b".to_vec()],
        "Escape goes to the agent"
    );
    assert!(!has_selected_text(&stage.ctx), "Escape");
}

#[test]
fn copy_shortcut_interrupts_after_a_prompt_sent_beside_the_selected_text() {
    let mut stage = Stage::new(60);
    let output = stage.at_the_top();
    stage.select(&output, 1);
    let _ = stage.frame(vec![Event::Text("next".into())]);
    stage.assert_copies(&paragraph(1), "the selected text is in view");
    stage.send_prompt();
    stage.jump_away();
    stage.assert_interrupts("the old selection is out of sight");
}

/// The lines of a session that does not fill the screen count from the start again after a clear.
#[test]
fn copy_shortcut_interrupts_after_a_clear_of_a_short_session() {
    let mut stage = Stage::new(2);
    let output = stage.at_the_top();
    stage.select(&output, 1);
    stage.print_another_session(2);
    assert!(!has_selected_text(&stage.ctx), "the selected text is gone");
    stage.assert_interrupts("after a clear");
}

/// The transcript of a restarted agent counts its lines from the start again.
#[test]
fn copy_shortcut_interrupts_after_the_agent_started_again() {
    for scrolled in [false, true] {
        let mut stage = Stage::new(60);
        let output = stage.at_the_top();
        stage.select(&output, 1);
        if scrolled {
            stage.jump_away();
        }
        // What a restart does with the transcript of the panel.
        stage.app.panel_render_caches.conversation_views.remove(&stage.panel_id);
        let panel = stage.app.board.panel_mut(stage.panel_id).expect("panel");
        panel.conversation_mut().reset(Some(&stage.app.conversation_worker));
        stage.print_another_session(60);
        let _ = stage.at_the_top();
        assert!(
            !has_selected_text(&stage.ctx),
            "scrolled {scrolled}: the selected text is gone"
        );
        stage.assert_interrupts("after a restart");
    }
}

#[test]
fn a_drag_with_another_button_does_not_count_as_selected_text() {
    for button in [PointerButton::Middle, PointerButton::Secondary] {
        let mut stage = Stage::new(60);
        let output = stage.at_the_top();
        stage.select(&output, 1);
        let _ = stage.frame(vec![Event::Text("a".into())]);
        stage.tap(Key::Backspace);
        let output = stage.frame(Vec::new());
        assert!(has_selected_text(&stage.ctx), "the selected text is in view");
        let from = Stage::visible(&output, 1).expect("the text is in view").left_center() + Vec2::new(20.0, 0.0);
        let to = from + Vec2::new(80.0, 0.0);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = stage.frame(vec![Event::PointerMoved(from)]);
        let _ = stage.frame(vec![press(from, true)]);
        let _ = stage.frame(vec![Event::PointerMoved(to)]);
        assert!(has_selected_text(&stage.ctx), "the drag changes nothing");
        let _ = stage.frame(vec![press(to, false)]);
        let _ = take_writes(&stage.writes);
        stage.jump_away();
        stage.assert_interrupts("the person selected no text after the typed text");
    }
}
