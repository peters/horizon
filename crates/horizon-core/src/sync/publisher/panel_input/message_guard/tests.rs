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
            "../../../../../../horizon-conversation/tests/fixtures/",
            $name,
            ".txt"
        ))
    };
}

/// Three options with the cursor on the first one. `4` is the own-answer row.
const CODEX_FORM: &str = screen!("codex-0-179-0-form");
const CODEX_OTHER_TEXT: &str = screen!("codex-0-179-0-form-other-text");
const CLAUDE_MULTI: &str = screen!("claude-2-1-355-multi-open");
const CLAUDE_OWN_ANSWER: &str = screen!("claude-2-1-355-single-own-empty");
const CLAUDE_REVIEW: &str = screen!("claude-2-1-355-tabs-review");
const AGY_QUESTION: &str = screen!("agy-1-6-2-question");
const AGY_TEXT_FIELD: &str = screen!("agy-1-6-2-own-answer-open");
const AGY_COMMAND: &str = screen!("agy-1-6-2-command");
const IDLE: &str = "\x1b[2m• \x1b[0mAll done.\n";

const PASTE: &[u8] = b"\x1b[200~Fig\x1b[201~";
const KEY_AND_PASTE: &[u8] = b"4\x1b[200~Fig\x1b[201~";
const CHOOSE: &str = "this question card does not accept typed text; choose an option or switch to Terminal";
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
        let terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; printf READY; exec sleep 30".into()],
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
fn sync_reply_text_only_answers_the_open_question() {
    let reply = |text: &str| ClientInput {
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: "hook-1".into(),
            decision: PromptDecision::ReplyText as i32,
            reply_text: text.into(),
        })),
        ..raw(b"", false)
    };
    let open = |screen| {
        let mut home = Home::new(PanelKind::Codex, screen);
        home.panel.active_prompt = Some(SyncActivePrompt {
            prompt_id: "hook-1".into(),
            label: "Question".into(),
            approve_bytes: b"1".to_vec(),
            reject_bytes: b"3".to_vec(),
        });
        home
    };
    for text in ["use Fig", "9"] {
        let mut home = open(CODEX_FORM);
        assert_eq!(home.input(&reply(text)), refused(CHOOSE));
        assert_eq!(home.writes(), b"");
    }
    for (screen, text) in [(CODEX_FORM, "2"), (CODEX_OTHER_TEXT, "Fig")] {
        let mut home = open(screen);
        assert_eq!(home.input(&reply(text)), Ok(()));
        assert_eq!(home.writes(), text.as_bytes());
    }
}
