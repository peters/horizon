//! A Terminal-view paste from an away device reaches an agent screen that the composer cannot answer.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, PanelKind};

use super::SyncPanelRegistration;
use super::panel_input::{HeldPanelInputs, evaluate_panel_input};
use crate::{Terminal, TerminalSpawnOptions};

const LOGIN_CODE_PASTE: &[u8] = b"\x1b[200~code#state\x1b[201~";

struct OverlayPanel {
    terminal: Terminal,
    panel: SyncPanelRegistration,
    writes: Arc<Mutex<Vec<u8>>>,
}

impl OverlayPanel {
    /// A Claude panel that shows the `/status` overlay, which the home derives as `OverlayOpen`.
    fn new() -> Self {
        let terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sleep".into(),
            args: vec!["30".into()],
            cwd: None,
            rows: 40,
            cols: 140,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 200,
            window_id: 9,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("record input on a PTY");
        terminal.feed_test_bytes(overlay_screen().as_bytes());
        let writes = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&writes);
        let handle = terminal.sync_handle().with_input_observer(Arc::new(move |bytes, _| {
            output.lock().expect("writes").extend_from_slice(bytes);
        }));
        let panel = SyncPanelRegistration::new("p1", "w1", "claude", PanelKind::Claude, Some(handle));
        Self {
            terminal,
            panel,
            writes,
        }
    }

    fn send(&self, held: &mut HeldPanelInputs, input: &ClientInput, now: Instant) -> InputOutcome {
        let result = evaluate_panel_input(input, Some(&self.panel), 1_000, held, false, now);
        if result.outcome == InputOutcome::Delivered {
            let _ = held.note_delivered(input, now);
        }
        result.outcome
    }

    fn writes(&self) -> Vec<u8> {
        self.writes.lock().expect("writes").clone()
    }
}

impl Drop for OverlayPanel {
    fn drop(&mut self) {
        let _ = self.terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn overlay_screen() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../horizon-conversation/tests/fixtures/terminal/claude-status-overlay.txt");
    let raw = std::fs::read_to_string(&path).expect("status overlay fixture");
    let raw = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines
        .iter()
        .rposition(|line| line.contains("/status"))
        .expect("the fixture opens /status");
    lines[start..].join("\r\n")
}

fn raw(seq: u64, bytes: &[u8], direct_terminal_input: bool) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: seq,
        target_node_id: "home".into(),
        target_panel_id: "p1".into(),
        created_at_ms: 1_000,
        payload: Some(ClientInputPayload::RawBytes(bytes.to_vec())),
        direct_terminal_input,
        ..Default::default()
    }
}

#[test]
fn sync_terminal_view_paste_and_enter_reach_an_agent_overlay_that_refuses_a_composer_paste() {
    let screen = OverlayPanel::new();
    let now = Instant::now();

    let mut held = HeldPanelInputs::default();
    assert_eq!(
        screen.send(&mut held, &raw(1, LOGIN_CODE_PASTE, false), now),
        InputOutcome::Refused,
        "an unmarked bracketed paste keeps the composer guard"
    );
    assert_eq!(
        screen.send(&mut held, &raw(2, b"\r", false), now),
        InputOutcome::Refused,
        "the paired Enter of a refused composer paste stays refused"
    );
    assert_eq!(screen.writes(), b"");

    let mut held = HeldPanelInputs::default();
    assert_eq!(
        screen.send(&mut held, &raw(3, LOGIN_CODE_PASTE, true), now),
        InputOutcome::Delivered,
        "a Terminal-view paste is direct terminal input"
    );
    assert_eq!(
        screen.send(&mut held, &raw(4, b"\r", false), now),
        InputOutcome::Delivered,
        "an Enter after a Terminal-view paste is not a composer submit"
    );
    let mut expected = LOGIN_CODE_PASTE.to_vec();
    expected.push(b'\r');
    assert_eq!(screen.writes(), expected);
}

#[test]
fn sync_terminal_view_paste_chunks_stay_direct_after_the_first_chunk() {
    let screen = OverlayPanel::new();
    let now = Instant::now();
    let mut held = HeldPanelInputs::default();
    assert_eq!(
        screen.send(&mut held, &raw(1, b"\x1b[200~first half ", true), now),
        InputOutcome::Delivered
    );
    assert_eq!(
        screen.send(&mut held, &raw(2, b"second half\x1b[201~", true), now),
        InputOutcome::Delivered
    );
    assert_eq!(
        screen.send(&mut held, &raw(3, b"\r", true), now),
        InputOutcome::Delivered
    );
    assert_eq!(screen.writes(), b"\x1b[200~first half second half\x1b[201~\r");
}
