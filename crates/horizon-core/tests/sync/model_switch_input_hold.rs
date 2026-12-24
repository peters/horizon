//! A model change types the agent's own command into the panel on the UI thread. Terminal input that an away device
//! sends to the same panel while the change runs must wait until the change has an outcome, and then arrive in order.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncBoardAction, SyncBoardActionKind, SyncDeviceRole, SyncInputOutcome, SyncNodeCatalog, SyncPanelKind,
    SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSetAgentModelAction, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{ClientInputPayload, DEFAULT_INPUT_TTL_MS};
use tempfile::TempDir;

const PANEL: &str = "pa-agent";
const fn ms(val: u64) -> Duration {
    Duration::from_millis(val)
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(ms(15));
    }
    panic!("condition not satisfied within {timeout:?}");
}

fn spawn_shell() -> Terminal {
    let sh = "stty -echo; printf 'READY\\n'; while IFS= read -r c; do eval \"$c\"; done";
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), sh.into()],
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
    .expect("spawn pty")
}

fn screen(term: &mut Terminal) -> String {
    term.process_events();
    term.last_lines_text(8)
}

fn catalog_for(term: &Terminal) -> SyncNodeCatalog {
    let mut ws = SyncWorkspaceSummary::default();
    (ws.workspace_id, ws.name) = ("ws-a".into(), "Main".into());
    let panel = SyncPanelRegistration::new(PANEL, "ws-a", "Agent", SyncPanelKind::Claude, Some(term.sync_handle()));
    let mut cat = SyncNodeCatalog::default();
    (cat.workspaces, cat.panels) = (vec![ws], vec![panel]);
    cat
}

fn start_cluster(tmp: &TempDir) -> (horizon_hub::HubHandle, SyncPublisher, SyncSubscriber) {
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = ms(25);
    let hub = start_hub(&hub_cfg).expect("hub");
    let now = unix_now_ms();
    let url = format!("ws://{}/sync", hub.local_addr());
    let issue = |id, name, role, node| {
        hub.with_store(|s| s.issue_device(id, name, role, node, now))
            .expect("issue tok")
            .bearer_token
            .to_string()
    };
    let token = issue("dev-home", "Home", SyncDeviceRole::Full, "node-home");
    let mut p_cfg = SyncPublisherConfig::new(&url, &token, "dev-home", "node-home", "Home");
    (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (ms(15), ms(50), ms(200));
    let publisher = SyncPublisher::start(p_cfg).expect("start pub");
    let auth = SyncSubscriberAuth::bearer(&issue("dev-away", "Away", SyncDeviceRole::Full, ""));
    let mut s_cfg = SyncSubscriberConfig::new(
        &url,
        auth,
        tmp.path().join("sub.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    s_cfg.poll_interval = ms(15);
    let subscriber = SyncSubscriber::start(s_cfg).expect("start sub");
    (hub, publisher, subscriber)
}

fn model_change() -> SyncBoardAction {
    SyncBoardAction {
        action: Some(SyncBoardActionKind::SetAgentModel(SyncSetAgentModelAction {
            panel_id: PANEL.into(),
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
            ..Default::default()
        })),
    }
}

fn outcome(sub: &SyncSubscriber, seq: u64) -> Option<SyncInputOutcome> {
    sub.input_records()
        .into_iter()
        .find(|r| r.input_seq == seq)
        .and_then(|r| r.outcome)
}

fn send_line(sub: &SyncSubscriber, line: &str) -> u64 {
    let payload = ClientInputPayload::RawBytes(format!("{line}\n").into_bytes());
    sub.enqueue_input("node-home", PANEL, payload, DEFAULT_INPUT_TTL_MS)
        .expect("send line")
}

#[test]
fn terminal_input_waits_for_a_running_model_change_and_then_arrives_in_order() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, mut publisher, mut sub) = start_cluster(&tmp);
    let mut term = spawn_shell();
    wait_until(ms(4_000), || screen(&mut term).contains("READY"));
    publisher.set_catalog(catalog_for(&term));
    wait_until(ms(4_000), || {
        sub.board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == PANEL))
    });

    let before = send_line(&sub, "printf 'BEFORE-MARK\\n'");
    wait_until(ms(4_000), || outcome(&sub, before) == Some(SyncInputOutcome::Delivered));
    wait_until(ms(4_000), || screen(&mut term).contains("BEFORE-MARK"));

    let change = sub.send_board_action("node-home", model_change()).expect("send change");
    let first = send_line(&sub, "printf 'HELD-ONE\\n'");
    let second = send_line(&sub, "printf 'HELD-TWO\\n'");
    let mut taken = Vec::new();
    wait_until(ms(4_000), || {
        taken.extend(publisher.take_board_actions());
        !taken.is_empty()
    });
    assert_eq!(taken[0].input_seq, change);

    std::thread::sleep(ms(400));
    let held_screen = screen(&mut term);
    assert!(
        !held_screen.contains("HELD-ONE"),
        "input reached the panel during the change:\n{held_screen}"
    );
    assert_eq!(outcome(&sub, first), None);
    assert_eq!(outcome(&sub, second), None);

    publisher.complete_board_action("dev-away", change, SyncInputOutcome::Delivered, "");
    wait_until(ms(4_000), || {
        outcome(&sub, change) == Some(SyncInputOutcome::Delivered)
            && outcome(&sub, first) == Some(SyncInputOutcome::Delivered)
            && outcome(&sub, second) == Some(SyncInputOutcome::Delivered)
    });
    wait_until(ms(4_000), || screen(&mut term).contains("HELD-TWO"));
    let text = screen(&mut term);
    let (one, two) = (
        text.find("HELD-ONE").expect("first"),
        text.find("HELD-TWO").expect("second"),
    );
    assert!(one < two, "held inputs arrived out of order:\n{text}");

    let after = send_line(&sub, "printf 'AFTER-MARK\\n'");
    wait_until(ms(4_000), || outcome(&sub, after) == Some(SyncInputOutcome::Delivered));
    wait_until(ms(4_000), || screen(&mut term).contains("AFTER-MARK"));

    assert!(sub.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    term.write_input(b"exit\n");
    assert!(term.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn a_refused_model_change_also_releases_the_held_input() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, mut publisher, mut sub) = start_cluster(&tmp);
    let mut term = spawn_shell();
    wait_until(ms(4_000), || screen(&mut term).contains("READY"));
    publisher.set_catalog(catalog_for(&term));
    wait_until(ms(4_000), || {
        sub.board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == PANEL))
    });

    let change = sub.send_board_action("node-home", model_change()).expect("send change");
    let line = send_line(&sub, "printf 'AFTER-REFUSAL\\n'");
    wait_until(ms(4_000), || !publisher.take_board_actions().is_empty());
    publisher.complete_board_action("dev-away", change, SyncInputOutcome::Refused, "the agent is working");
    wait_until(ms(4_000), || {
        outcome(&sub, change) == Some(SyncInputOutcome::Refused)
            && outcome(&sub, line) == Some(SyncInputOutcome::Delivered)
    });
    wait_until(ms(4_000), || screen(&mut term).contains("AFTER-REFUSAL"));

    assert!(sub.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    term.write_input(b"exit\n");
    assert!(term.shutdown_with_timeout(ms(2_000)));
}

#[test]
fn a_held_input_that_expires_during_the_model_change_never_reaches_the_panel() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, mut publisher, mut sub) = start_cluster(&tmp);
    let mut term = spawn_shell();
    wait_until(ms(4_000), || screen(&mut term).contains("READY"));
    publisher.set_catalog(catalog_for(&term));
    wait_until(ms(4_000), || {
        sub.board_summary()
            .is_some_and(|b| b.panels.iter().any(|p| p.panel_id == PANEL))
    });

    let change = sub.send_board_action("node-home", model_change()).expect("send change");
    let payload = ClientInputPayload::RawBytes(b"printf 'TOO-LATE\\n'\n".to_vec());
    let late = sub.enqueue_input("node-home", PANEL, payload, 300).expect("send line");
    wait_until(ms(4_000), || !publisher.take_board_actions().is_empty());
    std::thread::sleep(ms(800));
    publisher.complete_board_action("dev-away", change, SyncInputOutcome::Delivered, "");
    wait_until(ms(4_000), || {
        outcome(&sub, change) == Some(SyncInputOutcome::Delivered)
            && outcome(&sub, late) == Some(SyncInputOutcome::Expired)
    });
    let after = send_line(&sub, "printf 'AFTER-EXPIRY\\n'");
    wait_until(ms(4_000), || outcome(&sub, after) == Some(SyncInputOutcome::Delivered));
    wait_until(ms(4_000), || screen(&mut term).contains("AFTER-EXPIRY"));
    let text = screen(&mut term);
    assert!(
        !text.contains("TOO-LATE"),
        "an expired held input reached the panel:\n{text}"
    );

    assert!(sub.shutdown(ms(2_000)));
    assert!(publisher.shutdown(ms(2_000)));
    term.write_input(b"exit\n");
    assert!(term.shutdown_with_timeout(ms(2_000)));
}
