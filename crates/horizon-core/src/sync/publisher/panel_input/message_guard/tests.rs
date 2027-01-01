//! Composer messages from an away device against the live screens of the three agents (SYNC-172).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, PanelKind, PromptAction, PromptDecision};

use crate::sync::publisher::panel_input::{HeldPanelInputs, evaluate_panel_input};
use crate::sync::{SyncActivePrompt, SyncPanelRegistration};
use crate::{Terminal, TerminalSpawnOptions};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../horizon-conversation/tests/fixtures/",
            $name,
            ".txt"
        ))
    };
}

mod clear_command;
mod codex_rows;
mod enter_list;
mod marked_text;
mod one_character;
mod permission;
mod placeholder;
mod plain_question;
mod question_digit;
mod reply;
mod reported_turn;
mod submit;
mod transcript_view;

/// Three options with the cursor on the first one. `4` is the own-answer row.
const CODEX_FORM: &str = screen!("codex-0-179-0-form");
const CODEX_OTHER_TEXT: &str = screen!("codex-0-179-0-form-other-text");
const CLAUDE_MULTI: &str = screen!("claude-2-1-355-multi-open");
const CLAUDE_MULTI_ROW: &str = screen!("claude-2-1-355-multi-own-empty");
const CLAUDE_MULTI_FILLED: &str = screen!("claude-2-1-355-multi-own-filled");
const CLAUDE_MULTI_LEFT: &str = screen!("claude-2-1-355-multi-own-left");
const CLAUDE_MULTI_SUBMIT: &str = screen!("claude-2-1-355-multi-submit-row");
const CLAUDE_OWN_ANSWER: &str = screen!("claude-2-1-355-single-own-empty");
const CLAUDE_REVIEW: &str = screen!("claude-2-1-355-tabs-review");
const AGY_QUESTION: &str = screen!("agy-1-6-2-question");
const AGY_TEXT_FIELD: &str = screen!("agy-1-6-2-own-answer-open");
const AGY_MULTI_ROW: &str = screen!("agy-1-6-2-multi-select-own-answer");
const AGY_COMMAND: &str = screen!("agy-1-6-2-command");
const CLAUDE_COMMAND: &str = screen!("claude-2-1-355-command-60-columns");
/// The file prompt of Claude Code. Its second option has the shortcut Shift+Tab.
const CLAUDE_EDIT: &str = screen!("terminal/c28-claude-perm-edit-open");
const IDLE: &str = "\x1b[2m• \x1b[0mAll done.\n";

const CLAUDE_FIELD: &str = concat!(
    "\x1b[2m⏺ \x1b[0mAll done.\n\n",
    "────────────────────────────────────────\n",
    "❯ DRAFT\n",
    "────────────────────────────────────────\n",
    "  ? for shortcuts\n"
);
const CODEX_FIELD: &str = "\x1b[2m• \x1b[0mAll done.\n\n› DRAFT\n\n  gpt-5.5 low · /work\n";
const AGY_FIELD: &str = concat!(
    "  All done.\n\n",
    "────────────────────────────────────────\n",
    "> DRAFT\n",
    "────────────────────────────────────────\n",
    "? for shortcuts                Gemini\n"
);

const SHIFT_TAB: &[u8] = b"\x1b[Z";
const PASTE: &[u8] = b"\x1b[200~Fig\x1b[201~";
const KEY_AND_PASTE: &[u8] = b"4\x1b[200~Fig\x1b[201~";
const CHOOSE: &str = "this question card does not accept typed text; choose an option or switch to Terminal";
const FIELD_NOT_EMPTY: &str = "the terminal input field is not empty; clear it in Terminal view before sending";
const CHANGED: &str = "terminal state changed before Enter was sent; check the terminal before retrying";

struct Home {
    terminal: Terminal,
    panel: SyncPanelRegistration,
    writes: Arc<Mutex<Vec<u8>>>,
    held: HeldPanelInputs,
    now: Instant,
}

impl Home {
    fn new(kind: PanelKind, screen: &str) -> Self {
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; printf READY; exec sleep 600".into()],
            cwd: None,
            rows: 60,
            cols: 200,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 200,
            window_id: 9,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("record input on a PTY");
        let started = Instant::now();
        while !terminal.last_lines_text(60).contains("READY") {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the PTY still echoes input"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        terminal.ignore_event_loop_wakes();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&writes);
        let handle = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, _| {
            output.lock().expect("writes").extend_from_slice(bytes);
        }));
        let home = Self {
            panel: SyncPanelRegistration::new("p1", "w1", "agent", kind, Some(handle)),
            terminal,
            writes,
            held: HeldPanelInputs::default(),
            now: Instant::now(),
        };
        home.show(screen);
        home
    }

    fn show(&self, screen: &str) {
        let rows = screen.trim_end().replace('\n', "\r\n");
        self.terminal
            .feed_test_bytes(format!("\x1b[0m\x1b[2J\x1b[3J\x1b[H{rows}").as_bytes());
        // The event loop of a terminal counts each output after it was parsed.
        self.terminal.sync_handle().output_wake.bump_generation();
    }

    /// The agent clears its screen without the scrollback, and paints `rows`.
    fn clear_and_show(&self, rows: &str) {
        let rows = rows.replace('\n', "\r\n");
        self.terminal
            .feed_test_bytes(format!("\x1b[0m{}\x1b[H{rows}", "\r\n".repeat(130)).as_bytes());
        self.terminal.sync_handle().output_wake.bump_generation();
    }

    fn has(&mut self, attention: horizon_sync_protocol::Attention) {
        self.panel.summary.attention = attention as i32;
    }

    fn wait(&mut self, time: Duration) {
        self.now += time;
    }

    /// Send one input and return the reason of a refusal.
    fn input(&mut self, input: &ClientInput) -> Result<(), String> {
        let result = evaluate_panel_input(input, Some(&self.panel), 1_000, &mut self.held, false, self.now);
        match result.outcome {
            InputOutcome::Delivered => {
                let _ = self.held.note_delivered(input, self.now);
                Ok(())
            }
            InputOutcome::Refused => Err(result.detail.unwrap_or_default()),
            other => panic!("unexpected outcome {other:?}: {:?}", result.detail),
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.input(&raw(bytes, false))
    }

    fn writes(&self) -> Vec<u8> {
        self.writes.lock().expect("writes").clone()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn raw(bytes: &[u8], direct_terminal_input: bool) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        payload: Some(ClientInputPayload::RawBytes(bytes.to_vec())),
        direct_terminal_input,
        ..Default::default()
    }
}

fn refused(reason: &str) -> Result<(), String> {
    Err(reason.to_owned())
}

#[test]
fn sync_ordinary_message_never_reaches_an_open_question() {
    for (kind, screen) in [
        (PanelKind::Codex, CODEX_FORM),
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Claude, CLAUDE_REVIEW),
        (PanelKind::Agy, AGY_QUESTION),
        (PanelKind::Agy, AGY_TEXT_FIELD),
    ] {
        for message in [PASTE, b"\x1b[200~first chunk ", b"Fig"] {
            let mut home = Home::new(kind, screen);
            assert_eq!(home.send(message), refused(CHOOSE), "{kind:?} {message:?}");
            if message.starts_with(b"\x1b[200~first") {
                assert_eq!(home.send(b"and the rest\x1b[201~"), refused(CHOOSE));
            }
            assert_eq!(home.send(b"\r"), refused(CHOOSE), "the Enter would choose an option");
            assert_eq!(home.writes(), b"");
        }
    }
}

#[test]
fn sync_enter_of_an_earlier_message_never_answers_a_new_prompt() {
    for (kind, prompt) in [(PanelKind::Codex, CODEX_FORM), (PanelKind::Agy, AGY_COMMAND)] {
        for message in [PASTE, b"Fig"] {
            for delay in [Duration::from_millis(250), Duration::from_secs(5)] {
                let mut home = Home::new(kind, IDLE);
                assert_eq!(home.send(message), Ok(()));
                home.show(prompt);
                home.wait(delay);
                assert!(home.send(b"\r").is_err(), "{kind:?} {message:?} after {delay:?}");
                assert_eq!(home.writes(), message);
            }
        }
    }
}

/// A refused Enter ends its message. The next key of the person is not a part of that message.
#[test]
fn sync_refused_enter_does_not_refuse_the_next_key() {
    let messages: [&[&[u8]]; 3] = [&[PASTE], &[b"Fig"], &[b"\x1b[200~Fig\x1b[20", b"1~"]];
    for message in messages {
        for key in [b"2".as_slice(), b"\x1b[B", b"\r"] {
            let mut home = Home::new(PanelKind::Codex, IDLE);
            for part in message {
                assert_eq!(home.send(part), Ok(()));
            }
            home.show(CODEX_FORM);
            assert_eq!(home.send(b"\r"), refused(CHOOSE));
            assert_eq!(home.send(key), Ok(()), "{message:?} {key:?}");
            assert_eq!(home.writes(), [&message.concat(), key].concat());
        }
    }
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI_ROW);
    assert_eq!(home.send(b"Fig"), Ok(()));
    home.show(CLAUDE_MULTI_FILLED);
    assert_eq!(home.send(b"\t"), Ok(()));
    home.show(CLAUDE_MULTI_LEFT);
    assert_eq!(home.send(b"\r"), refused(CHANGED));
    assert_eq!(home.send(b"\x1b[A"), Ok(()));
}

#[test]
fn sync_message_without_a_prompt_keeps_its_enter() {
    for message in [PASTE, b"Fig"] {
        let mut home = Home::new(PanelKind::Codex, IDLE);
        assert_eq!(home.send(message), Ok(()));
        home.wait(Duration::from_secs(5));
        assert_eq!(home.send(b"\r"), Ok(()));
        assert_eq!(home.writes(), [message, b"\r"].concat());
    }
}

#[test]
fn sync_message_never_joins_the_text_of_the_home_field() {
    for (kind, field) in [
        (PanelKind::Claude, CLAUDE_FIELD),
        (PanelKind::Codex, CODEX_FIELD),
        (PanelKind::Agy, AGY_FIELD),
    ] {
        for message in [PASTE, b"Fig"] {
            let mut home = Home::new(kind, &field.replace("DRAFT", "left over"));
            assert_eq!(home.send(message), refused(FIELD_NOT_EMPTY), "{kind:?}");
            assert_eq!(home.send(b"\r"), refused(FIELD_NOT_EMPTY), "{kind:?}");
            assert!(home.writes().is_empty());
            // The person cleared the field in the terminal and sends again.
            home.show(&field.replace("DRAFT", ""));
            home.wait(Duration::from_secs(2));
            assert_eq!(home.send(message), Ok(()), "{kind:?}");
            home.show(&field.replace("DRAFT", "Fig"));
            assert_eq!(home.send(b"\r"), Ok(()), "{kind:?}");
            assert_eq!(home.writes(), [message, b"\r"].concat());
        }
    }
}

#[test]
fn sync_next_message_waits_for_no_repaint_of_the_field() {
    let mut home = Home::new(PanelKind::Claude, &CLAUDE_FIELD.replace("DRAFT", ""));
    assert_eq!(home.send(PASTE), Ok(()));
    home.show(&CLAUDE_FIELD.replace("DRAFT", "Fig"));
    assert_eq!(home.send(b"\r"), Ok(()));
    // The screen still shows the first message.
    home.wait(Duration::from_millis(900));
    assert_eq!(home.send(PASTE), Ok(()));
    assert_eq!(home.send(b"\r"), Ok(()));
    // The first message did not leave the field.
    home.wait(Duration::from_millis(1_100));
    assert_eq!(home.send(PASTE), refused(FIELD_NOT_EMPTY));
}

#[test]
fn sync_text_in_more_than_one_input_and_a_grey_suggestion_pass() {
    let mut home = Home::new(PanelKind::Claude, &CLAUDE_FIELD.replace("DRAFT", ""));
    assert_eq!(home.send(b"Fig and"), Ok(()));
    home.show(&CLAUDE_FIELD.replace("DRAFT", "Fig and"));
    assert_eq!(home.send(b" plum"), Ok(()));
    assert_eq!(home.send(b"\r"), Ok(()));
    let mut home = Home::new(
        PanelKind::Claude,
        &CLAUDE_FIELD.replace("DRAFT", "\x1b[2mrun the tests\x1b[0m"),
    );
    assert_eq!(home.send(PASTE), Ok(()));
}

#[test]
fn sync_own_answer_in_one_write_keeps_its_enter() {
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    assert_eq!(home.send(KEY_AND_PASTE), Ok(()));
    home.show(CODEX_OTHER_TEXT);
    home.wait(Duration::from_secs(5));
    assert_eq!(home.send(b"\r"), Ok(()));
    assert_eq!(home.writes(), [KEY_AND_PASTE, b"\r"].concat());
}

#[test]
fn sync_own_answer_in_separate_inputs_keeps_its_enter() {
    for text in [PASTE, b"Fig", b"F", b"7"] {
        let mut home = Home::new(PanelKind::Agy, AGY_QUESTION);
        assert_eq!(home.send(b"4"), Ok(()));
        // The screen can still show the options when the text arrives.
        assert_eq!(home.send(text), Ok(()), "{text:?}");
        home.show(AGY_TEXT_FIELD);
        home.wait(Duration::from_secs(5));
        assert_eq!(home.send(b"\r"), Ok(()));
        assert_eq!(home.writes(), [b"4", text, b"\r"].concat());
    }
}

#[test]
fn sync_own_answer_on_its_open_row_needs_no_key() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_OWN_ANSWER);
    assert_eq!(home.send(PASTE), Ok(()));
    home.wait(Duration::from_secs(5));
    assert_eq!(home.send(b"\r"), Ok(()));
}

#[test]
fn sync_own_answer_enter_waits_no_longer_than_the_paint_for_its_row() {
    for (delay, expected) in [
        (Duration::from_millis(250), Ok(())),
        (Duration::from_secs(5), refused(CHANGED)),
    ] {
        let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
        assert_eq!(home.send(KEY_AND_PASTE), Ok(()));
        home.wait(delay);
        assert_eq!(home.send(b"\r"), expected, "the cursor is on an option after {delay:?}");
    }
}

#[test]
fn sync_own_answer_never_reaches_another_target() {
    for (kind, screen, reason) in [
        (PanelKind::Codex, CODEX_FORM, Some(CHOOSE)),
        (PanelKind::Codex, IDLE, Some(CHANGED)),
        (PanelKind::Agy, AGY_COMMAND, None),
    ] {
        let mut home = Home::new(kind, screen);
        let result = home.send(b"2\x1b[200~Fig\x1b[201~");
        assert!(result.is_err());
        if let Some(reason) = reason {
            assert_eq!(result, refused(reason));
        }
        assert!(home.send(b"\r").is_err());
        assert_eq!(home.writes(), b"");
    }
}

#[test]
fn sync_own_answer_enter_stops_when_the_question_closed() {
    for (screen, message) in [(CODEX_FORM, KEY_AND_PASTE), (CODEX_OTHER_TEXT, PASTE)] {
        let mut home = Home::new(PanelKind::Codex, screen);
        assert_eq!(home.send(message), Ok(()));
        home.show(IDLE);
        assert_eq!(home.send(b"\r"), refused(CHANGED));
    }
}

#[test]
fn sync_long_own_answer_stays_one_paste_when_a_chunk_cuts_the_end_mark() {
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    let chunks: [&[u8]; 4] = [b"4\x1b[200~first ", b"second ", b"third\x1b[20", b"1~"];
    for chunk in chunks {
        assert_eq!(home.send(chunk), Ok(()));
    }
    home.wait(Duration::from_secs(5));
    assert_eq!(
        home.send(b"\r"),
        refused(CHANGED),
        "the paste ended, so this is its Enter"
    );
}

#[test]
fn sync_single_keys_and_terminal_input_still_reach_a_question() {
    let mut home = Home::new(PanelKind::Codex, CODEX_FORM);
    let keys: [&[u8]; 7] = [b"\x1b[A", b"\x1b[A2", b"2", b" ", b"\t", b"\x1b", b"\r"];
    for key in keys {
        assert_eq!(home.send(key), Ok(()), "{key:?}");
    }
    for bytes in [PASTE, b"Fig", b"\r"] {
        assert_eq!(home.input(&raw(bytes, true)), Ok(()));
    }
    assert_eq!(home.writes(), [&keys.concat(), PASTE, b"Fig\r"].concat());
}

#[test]
fn sync_shift_tab_from_the_conversation_never_approves_an_edit() {
    let edit = CLAUDE_EDIT.replace("\\x1b", "\x1b");
    let full_screen = format!("\x1b[?1049h{IDLE}");
    let permission = "choose a permission option above or press Esc to cancel";
    let alternate = "a full-screen program is active in the terminal; switch to Terminal to interact";
    for (kind, screen, reason) in [
        (PanelKind::Claude, edit.as_str(), permission),
        (PanelKind::Claude, CLAUDE_COMMAND, permission),
        (PanelKind::Agy, AGY_COMMAND, permission),
        (PanelKind::Agy, AGY_TEXT_FIELD, CHOOSE),
        (PanelKind::Codex, &full_screen, alternate),
    ] {
        let mut home = Home::new(kind, screen);
        assert_eq!(home.send(SHIFT_TAB), refused(reason), "{kind:?} {reason}");
        assert_eq!(home.writes(), b"");
        assert_eq!(
            home.input(&raw(SHIFT_TAB, true)),
            Ok(()),
            "the person sees the terminal"
        );
        assert_eq!(home.writes(), SHIFT_TAB);
    }
}

#[test]
fn sync_shift_tab_without_a_prompt_changes_the_mode() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_FIELD),
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Codex, CODEX_FIELD),
        (PanelKind::Agy, AGY_FIELD),
    ] {
        let mut home = Home::new(kind, screen);
        assert_eq!(home.send(SHIFT_TAB), Ok(()), "{kind:?}");
        assert_eq!(home.writes(), SHIFT_TAB);
    }
}

/// A released device sends its own answer to a multi-select question as arrow keys, text without paste marks, Tab
/// and Enter. It does not look at the screen between them.
#[test]
fn sync_multi_select_without_its_own_answer_is_never_submitted() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    assert_eq!(home.send(b"\x1b[B"), Ok(()));
    assert_eq!(home.send(b"Fig"), refused(CHOOSE), "the cursor is on an option");
    assert_eq!(home.send(b"\t"), refused(CHOOSE), "Tab goes to the Submit row");
    home.show(CLAUDE_MULTI_SUBMIT);
    assert_eq!(home.send(b"\r"), refused(CHOOSE), "Enter submits without the answer");
    assert_eq!(home.writes(), b"\x1b[B");
}

#[test]
fn sync_multi_select_with_an_own_answer_of_one_letter_is_never_submitted_without_it() {
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
    assert_eq!(home.send(b"F"), Ok(()), "a letter can be a key of the prompt");
    assert_eq!(home.send(b"\t"), refused(CHOOSE));
    assert_eq!(home.send(b"\r"), refused(CHOOSE));
    assert_eq!(home.writes(), b"F");
}

#[test]
fn sync_multi_select_with_its_own_answer_is_submitted() {
    for text in [b"Fig".as_slice(), b"F", b"7", b"\x1b[200~Fig\x1b[201~"] {
        for (after_tab, delay) in [
            (CLAUDE_MULTI_SUBMIT, Duration::from_secs(5)),
            // The screen can still show the text row when the Enter arrives.
            (CLAUDE_MULTI_FILLED, Duration::from_millis(50)),
        ] {
            let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI_ROW);
            assert_eq!(home.send(text), Ok(()), "{text:?}");
            home.show(CLAUDE_MULTI_FILLED);
            home.wait(Duration::from_secs(2));
            assert_eq!(home.send(b"\t"), Ok(()), "{text:?}");
            home.show(after_tab);
            home.wait(delay);
            assert_eq!(home.send(b"\r"), Ok(()), "{text:?} {delay:?}");
            assert_eq!(home.writes(), [text, b"\t\r"].concat());
        }
    }
}

#[test]
fn sync_multi_select_submit_stops_when_the_cursor_or_the_question_changed() {
    for (after_tab, delay) in [
        (CLAUDE_MULTI_LEFT, Duration::from_millis(50)),
        (CLAUDE_MULTI_FILLED, Duration::from_secs(5)),
        (CLAUDE_REVIEW, Duration::from_millis(50)),
        (IDLE, Duration::from_millis(50)),
    ] {
        let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI_ROW);
        assert_eq!(home.send(b"Fig"), Ok(()));
        home.show(CLAUDE_MULTI_FILLED);
        assert_eq!(home.send(b"\t"), Ok(()));
        home.show(after_tab);
        home.wait(delay);
        assert_eq!(home.send(b"\r"), refused(CHANGED));
        assert_eq!(home.writes(), b"Fig\t");
    }
    let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI_ROW);
    assert_eq!(home.send(b"Fig"), Ok(()));
    home.show(CLAUDE_REVIEW);
    assert_eq!(home.send(b"\t"), refused(CHANGED));
    assert_eq!(home.send(b"\r"), refused(CHANGED));
}

/// The ticks alone are a complete answer. A released device moves to the Submit row by arrow keys, a newer one by Tab.
#[test]
fn sync_multi_select_of_ticks_alone_is_submitted() {
    for moves in [b"\x1b[B".as_slice(), b"\t"] {
        let mut home = Home::new(PanelKind::Claude, CLAUDE_MULTI);
        assert_eq!(home.send(b"2"), Ok(()));
        assert_eq!(home.send(moves), Ok(()));
        home.show(CLAUDE_MULTI_SUBMIT);
        assert_eq!(home.send(b"\r"), Ok(()));
        assert_eq!(home.writes(), [b"2", moves, b"\r"].concat());
    }
}

/// The own-answer row of Agy is a button. Text on it is keys of the form, so a digit in the text would tick an option.
#[test]
fn sync_own_answer_of_agy_needs_the_key_that_opens_its_text_field() {
    for text in [b"2 figs".as_slice(), PASTE] {
        let mut home = Home::new(PanelKind::Agy, AGY_MULTI_ROW);
        assert_eq!(home.send(text), refused(CHOOSE));
        assert_eq!(home.send(b"\t"), refused(CHOOSE));
        assert_eq!(home.send(b"\r"), refused(CHOOSE));
        assert_eq!(home.writes(), b"");
    }
    let mut home = Home::new(PanelKind::Agy, AGY_MULTI_ROW);
    assert_eq!(home.send(KEY_AND_PASTE), Ok(()));
    home.show(AGY_TEXT_FIELD);
    assert_eq!(home.send(b"\r"), Ok(()));
}
