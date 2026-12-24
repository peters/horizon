//! A panel can stay open after its program ended. Nothing reads the input of such a panel, so the home must not answer
//! an away device that it was delivered. A shell that runs on after an agent ended still takes input.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncDeviceRole, SyncInputOutcome, SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, SyncPublisher,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, HubHandle, start_hub};
use horizon_sync_protocol::{ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole};
use tempfile::TempDir;

use crate::publisher_pty::{issue, ms, start_pub};

const PANEL: &str = "pa-agent";
const LIMIT: Duration = ms(8_000);
/// A program that answers each line, and that ends at the line `quit`.
const AGENT: &str = "while IFS= read -r l; do [ \"$l\" = quit ] && exit 3; printf 'AGENT-%s\\n' \"$l\"; done";

fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !is_true() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(ms(10));
    }
}

/// A hub, a home with one open panel, and an away device.
struct Lab {
    panel: Terminal,
    publisher: SyncPublisher,
    away: SyncSubscriber,
    _hub: HubHandle,
    _files: TempDir,
}

impl Lab {
    fn start(program: &str) -> Self {
        let files = tempfile::tempdir().expect("tempdir");
        let mut config = HubConfig::new("127.0.0.1:0".parse().expect("addr"), files.path().join("hub.sqlite"));
        config.flush_interval = ms(25);
        let hub = start_hub(&config).expect("start hub");
        let publisher = start_pub(hub.local_addr(), &issue(&hub, "dev-node", DeviceRole::Full, "node-a"));
        let mut away = SyncSubscriberConfig::new(
            &format!("ws://{}/sync", hub.local_addr()),
            SyncSubscriberAuth::bearer(&issue(&hub, "dev-away", DeviceRole::Full, "")),
            files.path().join("away.sqlite"),
            "dev-away",
            "Away",
            SyncDeviceRole::Full,
        );
        away.poll_interval = ms(15);
        let mut lab = Self {
            panel: spawn(program),
            publisher,
            away: SyncSubscriber::start(away).expect("start away device"),
            _hub: hub,
            _files: files,
        };
        lab.shows("READY");
        lab.publish();
        wait_until("the away device sees the panel", || {
            let board = lab.away.board_summary();
            board.is_some_and(|board| board.panels.iter().any(|panel| panel.panel_id == PANEL))
        });
        lab
    }

    fn publish(&self) {
        let terminal = Some(self.panel.sync_handle());
        self.publisher.set_catalog(SyncNodeCatalog {
            workspaces: vec![SyncWorkspaceSummary {
                workspace_id: "ws-a".into(),
                name: "Main".into(),
                ..SyncWorkspaceSummary::default()
            }],
            panels: vec![SyncPanelRegistration::new(
                PANEL,
                "ws-a",
                "Agent",
                SyncPanelKind::Claude,
                terminal,
            )],
            ..SyncNodeCatalog::default()
        });
    }

    fn shows(&mut self, text: &str) {
        wait_until(text, || {
            self.panel.process_events();
            self.panel.last_lines_text(12).contains(text)
        });
    }

    /// The away device sends one line and waits for its result.
    fn send(&self, line: &str) -> SyncInputOutcome {
        let line = ClientInputPayload::RawBytes(format!("{line}\n").into_bytes());
        let sent = self.away.enqueue_input("node-a", PANEL, line, DEFAULT_INPUT_TTL_MS);
        let seq = sent.expect("send line");
        let mut outcome = None;
        wait_until("the input has its result", || {
            let mut records = self.away.input_records().into_iter();
            outcome = records
                .find(|record| record.input_seq == seq)
                .and_then(|record| record.outcome);
            outcome.is_some()
        });
        outcome.expect("a result")
    }
}

fn spawn(program: &str) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), format!("stty -echo; printf 'READY\\n'; {program}")],
        cwd: None,
        rows: 12,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 50,
        window_id: 7,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn program")
}

#[test]
fn input_for_a_panel_whose_program_ended_is_not_delivered_until_a_restart() {
    let mut lab = Lab::start(AGENT);
    assert_eq!(lab.send("one"), SyncInputOutcome::Delivered);
    lab.shows("AGENT-one");
    assert_eq!(lab.send("quit"), SyncInputOutcome::Delivered);

    // The home reads no event of the terminal here, as when its window draws no frame.
    wait_until("the home refuses the input", || {
        lab.send("two") == SyncInputOutcome::TargetMissing
    });
    assert_eq!(lab.send("three"), SyncInputOutcome::TargetMissing);

    lab.panel = spawn(AGENT);
    lab.publish();
    lab.shows("READY");
    assert_eq!(lab.send("four"), SyncInputOutcome::Delivered);
    lab.shows("AGENT-four");
    assert!(!lab.panel.last_lines_text(12).contains("AGENT-t"));
}

#[test]
fn a_shell_that_runs_on_after_the_agent_ended_still_takes_input() {
    let mut lab = Lab::start(&format!(
        "( {AGENT} ); printf 'SHELL\\n'; while IFS= read -r c; do eval \"$c\"; done"
    ));
    assert_eq!(lab.send("one"), SyncInputOutcome::Delivered);
    lab.shows("AGENT-one");
    assert_eq!(lab.send("quit"), SyncInputOutcome::Delivered);
    lab.shows("SHELL");
    assert_eq!(lab.send("printf 'IN-%s\\n' SHELL"), SyncInputOutcome::Delivered);
    lab.shows("IN-SHELL");
}
