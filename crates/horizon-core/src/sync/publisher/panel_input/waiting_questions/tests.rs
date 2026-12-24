//! An away device asks the home to open the question form of Codex (CONV-127).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, OpenWaitingQuestions, PanelKind};

use super::MAX_AGE_MS;
use crate::sync::SyncPanelRegistration;
use crate::sync::publisher::panel_input::{HeldPanelInputs, evaluate_panel_input};
use crate::{Terminal, TerminalSpawnOptions};

/// Codex holds one question and shows only the count.
const COUNT_ONLY: &str =
    include_str!("../../../../../../horizon-conversation/tests/fixtures/codex-compaction-queue-hidden.txt");
/// Codex shows the preview of the question, which the ordinary waiting card answers.
const NO_QUEUE: &str = "\x1b[2m• \x1b[0mAll done.\n";
const OPEN_KEY: &[u8] = b"\x1b[1;2D";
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

    fn open(&self, count: u32, created_at_ms: u64, pending_submit: bool) -> InputOutcome {
        let mut held = HeldPanelInputs::default();
        evaluate_panel_input(
            &request(count, created_at_ms),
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

fn request(count: u32, created_at_ms: u64) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms,
        payload: Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions { count })),
        ..Default::default()
    }
}

#[test]
fn sync_open_waiting_questions_presses_the_key_when_the_terminal_shows_that_count() {
    let screen = Screen::new(PanelKind::Codex, COUNT_ONLY);
    assert_eq!(screen.open(1, NOW_MS, false), InputOutcome::Delivered);
    assert_eq!(
        screen.writes(),
        OPEN_KEY,
        "the home writes the opening key and nothing else"
    );
    assert_eq!(screen.open(1, NOW_MS - MAX_AGE_MS, false), InputOutcome::Delivered);
    assert_eq!(screen.writes(), OPEN_KEY);
}

#[test]
fn sync_open_waiting_questions_writes_nothing_when_the_terminal_does_not_prove_the_request() {
    let screen = Screen::new(PanelKind::Codex, COUNT_ONLY);
    assert_eq!(
        screen.open(2, NOW_MS, false),
        InputOutcome::PromptStale,
        "another count means that the device saw another queue"
    );
    assert_eq!(
        screen.open(1, NOW_MS - MAX_AGE_MS - 1, false),
        InputOutcome::Expired,
        "an old tap must not open a form later"
    );
    assert_eq!(screen.open(1, 0, false), InputOutcome::Expired);
    assert_eq!(screen.open(1, NOW_MS + 1, false), InputOutcome::Expired);
    assert_eq!(
        screen.open(1, NOW_MS, true),
        InputOutcome::Refused,
        "a submit that waits for its Enter owns the terminal"
    );
    assert_eq!(screen.writes(), b"");

    let answered = Screen::new(PanelKind::Codex, NO_QUEUE);
    assert_eq!(
        answered.open(1, NOW_MS, false),
        InputOutcome::PromptStale,
        "a queue that ended gets no key"
    );
    assert_eq!(answered.writes(), b"");

    // The same rows in a panel of another agent are text and never a Codex queue.
    let claude = Screen::new(PanelKind::Claude, COUNT_ONLY);
    assert_eq!(claude.open(1, NOW_MS, false), InputOutcome::Refused);
    assert_eq!(claude.writes(), b"");
}

#[test]
fn sync_open_waiting_questions_is_refused_during_a_paste_and_held_during_a_model_change() {
    let screen = Screen::new(PanelKind::Codex, COUNT_ONLY);
    let now = Instant::now();
    let mut held = HeldPanelInputs::default();
    let paste = ClientInput {
        payload: Some(ClientInputPayload::RawBytes(b"\x1b[200~half a paste".to_vec())),
        ..request(1, NOW_MS)
    };
    let _ = held.note_delivered(&paste, now);
    let outcome = evaluate_panel_input(&request(1, NOW_MS), Some(&screen.panel), NOW_MS, &mut held, false, now).outcome;
    assert_eq!(
        outcome,
        InputOutcome::Refused,
        "the key must not land in the middle of a paste"
    );
    assert_eq!(screen.writes(), b"");

    let mut held = HeldPanelInputs::default();
    let change = horizon_sync_protocol::BoardAction {
        action: Some(horizon_sync_protocol::BoardActionKind::SetAgentModel(
            horizon_sync_protocol::SetAgentModelAction {
                panel_id: "p1".into(),
                model_id: "model-a".into(),
                effort: "high".into(),
                ..Default::default()
            },
        )),
    };
    held.begin(("away-1".into(), 9), &change, now);
    assert!(matches!(
        held.try_hold_at(request(1, NOW_MS), now),
        crate::sync::publisher::panel_input::Hold::Held
    ));
}
