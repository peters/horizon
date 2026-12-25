//! The home rechecks screen decisions even while the catalog is unchanged.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, InputOutcome, PanelKind, PromptAction,
    SetAgentModelAction,
};

use super::SyncPanelRegistration;
use super::panel_input::{HeldPanelInputs, Hold, evaluate_panel_input};
use crate::{Terminal, TerminalSpawnOptions, TitlePermission};

struct Recorder {
    terminal: Terminal,
    panel: SyncPanelRegistration,
    writes: Arc<Mutex<Vec<u8>>>,
}

impl Recorder {
    fn new() -> Self {
        // A sleeping child cannot interpret input. The observer sees the exact PTY writes.
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sleep".into(),
            args: vec!["600".into()],
            cwd: None,
            rows: 8,
            cols: 60,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 50,
            window_id: 7,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("record input on a PTY");
        terminal.ignore_event_loop_wakes();
        let writes = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&writes);
        let handle = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, _| {
            output.lock().expect("writes").extend_from_slice(bytes);
        }));
        let panel = SyncPanelRegistration::new("p1", "w1", "waiting", PanelKind::Codex, Some(handle));
        Self {
            terminal,
            panel,
            writes,
        }
    }

    fn show(&mut self, reject: u8) -> String {
        let permission = TitlePermission::new(self.terminal.prompt_generation(), reject, [0; 32]);
        let id = permission.id().to_owned();
        self.panel.active_prompt = Some(permission.prompt());
        self.panel.title_permission = Some(permission);
        id
    }

    fn send(&self, input: &ClientInput, now: u64, pending: bool) -> InputOutcome {
        let result = evaluate_panel_input(
            input,
            Some(&self.panel),
            now,
            &mut HeldPanelInputs::default(),
            pending,
            Instant::now(),
        );
        assert!(result.delayed_submit.is_none(), "a choice must never append Enter");
        result.outcome
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn input(action: PromptAction) -> ClientInput {
    ClientInput {
        device_id: "away".into(),
        input_seq: 2,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 100,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::PromptAction(action)),
        ..ClientInput::default()
    }
}

#[test]
fn sync_screen_decisions_require_a_current_unconsumed_screen() {
    let mut r = Recorder::new();
    let first = r.show(b'3');
    let approve = input(PromptAction::approve(&first));
    let saved = r.panel.title_permission.take();
    assert_eq!(r.send(&approve, 104, false), InputOutcome::PromptStale);
    r.panel.title_permission = saved;
    assert_eq!(r.send(&approve, 105, true), InputOutcome::Refused);
    assert_eq!(
        r.send(&input(PromptAction::reply_text(&first, "1")), 105, false),
        InputOutcome::Refused
    );
    let mut held = HeldPanelInputs::default();
    let paste = ClientInput {
        payload: Some(ClientInputPayload::RawBytes(b"\x1b[200~early\x1b[201~".to_vec())),
        ..approve.clone()
    };
    let now = Instant::now();
    let _ = held.note_delivered(&paste, now);
    assert_eq!(
        evaluate_panel_input(&approve, Some(&r.panel), 105, &mut held, false, now).outcome,
        InputOutcome::Refused
    );
    r.terminal.feed_test_bytes(b"Question 1/3");
    assert_eq!(r.send(&approve, 106, false), InputOutcome::PromptStale);
    assert!(r.panel.current_prompt().is_none());
    let next = r.show(b'3');
    assert_eq!(r.send(&approve, 107, false), InputOutcome::PromptStale);
    assert_eq!(*r.writes.lock().expect("writes"), b"");
    let reject = input(PromptAction::reject(&next));
    assert_eq!(r.send(&reject, 108, false), InputOutcome::Delivered);
    assert_eq!(r.send(&reject, 109, false), InputOutcome::PromptStale);
    assert_eq!(
        r.send(&input(PromptAction::approve(&next)), 110, false),
        InputOutcome::PromptStale
    );
    assert_eq!(*r.writes.lock().expect("refusal"), b"3");
    let other = r.show(b'2');
    assert_eq!(
        r.send(&input(PromptAction::reject(&other)), 111, false),
        InputOutcome::Delivered
    );
    let another = r.show(b'3');
    assert_eq!(
        r.send(&input(PromptAction::approve(&another)), 112, false),
        InputOutcome::Delivered
    );
    let raw = ClientInput {
        payload: Some(ClientInputPayload::RawBytes(b"z".to_vec())),
        ..approve
    };
    assert_eq!(r.send(&raw, 113, false), InputOutcome::Delivered);
    assert_eq!(*r.writes.lock().expect("writes"), b"321z");
}

#[test]
fn sync_screen_decisions_do_not_extend_the_home_deadline_during_a_hold() {
    let mut r = Recorder::new();
    let reject = input(PromptAction::reject(r.show(b'3')));
    let mut held = HeldPanelInputs::default();
    let key = ("away".into(), 1);
    let model = BoardAction {
        action: Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
            panel_id: "p1".into(),
            model_id: "model-a".into(),
            effort: "high".into(),
            ..Default::default()
        })),
    };
    held.begin(key.clone(), &model, Instant::now());
    assert!(matches!(held.try_hold(reject.clone()), Hold::Held));
    let ready = held.finish(&key);
    assert_eq!(ready.len(), 1);
    assert_eq!(r.send(&ready[0].input, 601, false), InputOutcome::Expired);
    assert_eq!(r.send(&reject, 99, false), InputOutcome::Expired);
    for created_at_ms in [0, u64::MAX] {
        assert_eq!(
            r.send(
                &ClientInput {
                    created_at_ms,
                    ..reject.clone()
                },
                101,
                false
            ),
            InputOutcome::Expired
        );
    }
    assert_eq!(
        r.send(
            &ClientInput {
                ttl_ms: 100,
                ..reject.clone()
            },
            201,
            false
        ),
        InputOutcome::Expired
    );
    assert_eq!(*r.writes.lock().expect("writes"), b"");
    assert_eq!(
        r.send(&reject, 600, false),
        InputOutcome::Delivered,
        "fresh legacy sender"
    );
    assert_eq!(*r.writes.lock().expect("writes"), b"3");
}
