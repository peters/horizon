//! An away device answers the open question form of Codex through the home (CONV-128).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, BlockBody, Question, QuestionOption};
use horizon_sync_protocol::{AnswerOpenQuestion, ClientInput, ClientInputPayload, InputOutcome, PanelKind};

use super::open_question_digest;
use crate::sync::SyncPanelRegistration;
use crate::sync::publisher::panel_input::waiting_questions::MAX_AGE_MS;
use crate::sync::publisher::panel_input::{HeldPanelInputs, evaluate_panel_input};
use crate::{Terminal, TerminalSpawnOptions};

/// Codex shows one open question with the selection on the first choice.
const OPEN_ONE: &str = include_str!("../../../../../../horizon-conversation/tests/fixtures/codex-queue-opened-one.txt");
const NOW_MS: u64 = 100_000;

struct Screen {
    terminal: Terminal,
    panel: SyncPanelRegistration,
    writes: Arc<Mutex<Vec<u8>>>,
}

impl Screen {
    fn new(kind: PanelKind, screen: &str) -> Self {
        let terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sleep".into(),
            args: vec!["30".into()],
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
        terminal.feed_test_bytes(screen.trim_end().replace('\n', "\r\n").as_bytes());
        let writes = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&writes);
        let handle = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, _| {
            output.lock().expect("writes").extend_from_slice(bytes);
        }));
        let panel = SyncPanelRegistration::new("p1", "w1", "agent", kind, Some(handle));
        Self {
            terminal,
            panel,
            writes,
        }
    }

    /// The question card that the home sends for this screen.
    fn card(&self) -> Question {
        let mut tracker = crate::ConversationScrollTracker::default();
        let handle = self.panel.terminal.as_ref().expect("terminal");
        let lines = handle.extract_conversation_snapshot(&mut tracker).into_terminal_lines();
        let document = horizon_conversation::document::build(AgentKind::Codex, &lines, None);
        match document.blocks.last().map(|block| &block.body) {
            Some(BlockBody::Question(question)) => question.clone(),
            other => panic!("question card expected: {other:?}"),
        }
    }

    fn answer(&self, request: &ClientInput, pending_submit: bool) -> InputOutcome {
        let mut held = HeldPanelInputs::default();
        evaluate_panel_input(
            request,
            Some(&self.panel),
            NOW_MS,
            &mut held,
            pending_submit,
            Instant::now(),
        )
        .outcome
    }

    fn writes(&self) -> Vec<u8> {
        std::mem::take(&mut *self.writes.lock().expect("writes"))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn request(card: &Question, option: u32, created_at_ms: u64) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms,
        payload: Some(ClientInputPayload::AnswerOpenQuestion(AnswerOpenQuestion {
            digest: open_question_digest(card).to_vec(),
            option,
        })),
        ..Default::default()
    }
}

fn question(title: &str, prompt: Option<&str>, labels: &[&str]) -> Question {
    Question {
        title: title.into(),
        prompt: prompt.map(str::to_owned),
        options: labels
            .iter()
            .map(|label| QuestionOption {
                label: (*label).into(),
                description: None,
                selected: false,
            })
            .collect(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
    }
}

#[test]
fn sync_open_question_digest_has_the_documented_encoding() {
    // A client computes this value from the card that it shows.
    let card = question(
        "Which fruit?",
        Some("For another answer, use Terminal."),
        &["Apple", "Pear"],
    );
    assert_eq!(
        open_question_digest(&card),
        [
            0x4f, 0x3d, 0xf2, 0x7c, 0x1c, 0x2f, 0x2c, 0xd9, 0x57, 0x3f, 0x39, 0xf8, 0xe5, 0x40, 0x64, 0x2e, 0x8d, 0x74,
            0x42, 0x41, 0xb8, 0x3b, 0x6e, 0x7a, 0xa8, 0xdf, 0xe1, 0x51, 0x45, 0xcc, 0x28, 0xfa,
        ]
    );
    // The selection and the descriptions are not part of the question.
    let mut moved = card.clone();
    moved.options[1].selected = true;
    moved.options[0].description = Some("red".into());
    assert_eq!(open_question_digest(&moved), open_question_digest(&card));
    // The lengths keep two cards with the same joined text apart.
    assert_ne!(
        open_question_digest(&question("ab", None, &["c"])),
        open_question_digest(&question("a", None, &["bc"]))
    );
    assert_ne!(
        open_question_digest(&question("a", Some("b"), &["c"])),
        open_question_digest(&question("a", None, &["b", "c"]))
    );
}

#[test]
fn sync_answer_open_question_writes_one_digit_when_the_terminal_shows_that_form() {
    let screen = Screen::new(PanelKind::Codex, OPEN_ONE);
    let card = screen.card();
    assert_eq!(card.title, "Which fruit?");
    assert_eq!(
        open_question_digest(&card),
        [
            0x4f, 0x3d, 0xf2, 0x7c, 0x1c, 0x2f, 0x2c, 0xd9, 0x57, 0x3f, 0x39, 0xf8, 0xe5, 0x40, 0x64, 0x2e, 0x8d, 0x74,
            0x42, 0x41, 0xb8, 0x3b, 0x6e, 0x7a, 0xa8, 0xdf, 0xe1, 0x51, 0x45, 0xcc, 0x28, 0xfa,
        ],
        "the fixture is the documented card"
    );
    assert_eq!(
        screen.answer(&request(&card, 2, NOW_MS), false),
        InputOutcome::Delivered
    );
    assert_eq!(screen.writes(), b"2", "the home writes the digit and nothing else");
    assert_eq!(
        screen.answer(&request(&card, 1, NOW_MS - MAX_AGE_MS), false),
        InputOutcome::Delivered
    );
    assert_eq!(screen.writes(), b"1");
}

#[test]
fn sync_answer_open_question_writes_nothing_when_the_terminal_does_not_prove_the_request() {
    let screen = Screen::new(PanelKind::Codex, OPEN_ONE);
    let card = screen.card();
    // Codex opened the next question after the device got its card.
    let next = Screen::new(PanelKind::Codex, &OPEN_ONE.replace("Which fruit?", "Which shape?"));
    assert_eq!(
        next.answer(&request(&card, 1, NOW_MS), false),
        InputOutcome::PromptStale
    );
    let relabeled = Screen::new(PanelKind::Codex, &OPEN_ONE.replace("Pear", "Plum"));
    assert_eq!(
        relabeled.answer(&request(&card, 1, NOW_MS), false),
        InputOutcome::PromptStale,
        "the same title with other choices is another question"
    );
    for stale in [&next, &relabeled] {
        assert_eq!(stale.writes(), b"");
    }

    for (option, why) in [
        (3, "the row for a typed answer"),
        (9, "a row that the form does not have"),
    ] {
        assert_eq!(
            screen.answer(&request(&card, option, NOW_MS), false),
            InputOutcome::PromptStale,
            "{why}"
        );
    }
    assert_eq!(
        screen.answer(&request(&card, 1, NOW_MS - MAX_AGE_MS - 1), false),
        InputOutcome::Expired,
        "an old tap must not answer a later question"
    );
    assert_eq!(screen.answer(&request(&card, 1, 0), false), InputOutcome::Expired);
    assert_eq!(
        screen.answer(&request(&card, 1, NOW_MS + 1), false),
        InputOutcome::Expired
    );
    assert_eq!(
        screen.answer(&request(&card, 1, NOW_MS), true),
        InputOutcome::Refused,
        "a submit that waits for its Enter owns the terminal"
    );
    assert_eq!(screen.writes(), b"");

    // The form ended: the answer row replaced it.
    let answered = Screen::new(PanelKind::Codex, "\x1b[2m\u{2022} \x1b[0mAll done.\n");
    assert_eq!(
        answered.answer(&request(&card, 1, NOW_MS), false),
        InputOutcome::PromptStale
    );
    assert_eq!(answered.writes(), b"");

    // The same rows in a panel of another agent are text and never a Codex form.
    let claude = Screen::new(PanelKind::Claude, OPEN_ONE);
    assert_eq!(claude.answer(&request(&card, 1, NOW_MS), false), InputOutcome::Refused);
    assert_eq!(claude.writes(), b"");
}

#[test]
fn sync_answer_open_question_writes_nothing_when_a_digit_would_be_text() {
    // With the selection on the last row Codex takes a digit as a typed answer.
    let first = OPEN_ONE.find("  \x1b[1;7m\u{203a} 1. Apple").expect("selected row");
    let end = first + OPEN_ONE[first..].find('\n').expect("row end");
    let mut on_other = OPEN_ONE.to_owned();
    on_other.replace_range(first..end, "    1. Apple");
    let on_other = on_other.replacen("\n    3. Other\n", "\n  \x1b[1;7m\u{203a} 3. Other\x1b[0m\n", 1);
    assert_ne!(on_other, OPEN_ONE);
    let card = Screen::new(PanelKind::Codex, OPEN_ONE).card();
    let screen = Screen::new(PanelKind::Codex, &on_other);
    assert_eq!(
        screen.answer(&request(&card, 1, NOW_MS), false),
        InputOutcome::PromptStale
    );
    assert_eq!(screen.writes(), b"");
}

#[test]
fn sync_answer_open_question_is_refused_during_a_paste_and_held_during_a_model_change() {
    let screen = Screen::new(PanelKind::Codex, OPEN_ONE);
    let card = screen.card();
    let now = Instant::now();
    let mut held = HeldPanelInputs::default();
    let paste = ClientInput {
        payload: Some(ClientInputPayload::RawBytes(b"\x1b[200~half a paste".to_vec())),
        ..request(&card, 1, NOW_MS)
    };
    let _ = held.note_delivered(&paste, now);
    let outcome = evaluate_panel_input(
        &request(&card, 1, NOW_MS),
        Some(&screen.panel),
        NOW_MS,
        &mut held,
        false,
        now,
    )
    .outcome;
    assert_eq!(
        outcome,
        InputOutcome::Refused,
        "the digit must not land in the middle of a paste"
    );
    assert_eq!(screen.writes(), b"");

    let mut held = HeldPanelInputs::default();
    let change = horizon_sync_protocol::BoardAction {
        action: Some(horizon_sync_protocol::BoardActionKind::SetAgentModel(
            horizon_sync_protocol::SetAgentModelAction {
                panel_id: "p1".into(),
                model_id: "model-a".into(),
                effort: "high".into(),
            },
        )),
    };
    held.begin(("away-1".into(), 9), &change, now);
    assert!(matches!(
        held.try_hold_at(request(&card, 1, NOW_MS), now),
        crate::sync::publisher::panel_input::Hold::Held
    ));
}
