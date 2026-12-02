use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncAttention, SyncBoardAction, SyncBoardActionKind, SyncCreatePanelAction, SyncDeviceRole, SyncFitPanelAction,
    SyncInputOutcome, SyncMachineSessionSummary, SyncMachineSummary, SyncNodeCatalog, SyncOpenMachinePanelAction,
    SyncPanelKind, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
    SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use tempfile::TempDir;

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("condition not satisfied within {timeout:?}");
}

fn start_sync_cluster(tmp: &TempDir) -> (horizon_hub::HubHandle, SyncPublisher, SyncSubscriber, SyncSubscriber) {
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(25);
    let hub = start_hub(&hub_cfg).expect("hub");
    let now = unix_now_ms();
    let url = format!("ws://{}/sync", hub.local_addr());

    let node_tok = hub
        .with_store(|s| s.issue_device("dev-home", "Home", SyncDeviceRole::Full, "node-home", now))
        .expect("node tok")
        .bearer_token
        .to_string();
    let full_tok = hub
        .with_store(|s| s.issue_device("dev-away", "Away", SyncDeviceRole::Full, "", now))
        .expect("full tok")
        .bearer_token
        .to_string();
    let view_tok = hub
        .with_store(|s| s.issue_device("dev-view", "Viewer", SyncDeviceRole::ViewAndApprove, "", now))
        .expect("view tok")
        .bearer_token
        .to_string();

    let mut p_cfg = SyncPublisherConfig::new(&url, &node_tok, "dev-home", "node-home", "Home");
    (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (
        Duration::from_millis(15),
        Duration::from_millis(50),
        Duration::from_millis(200),
    );
    let publisher = SyncPublisher::start(p_cfg).expect("start pub");

    let mut s_full_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(&full_tok),
        tmp.path().join("sub-full.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    s_full_cfg.poll_interval = Duration::from_millis(15);
    let sub_full = SyncSubscriber::start(s_full_cfg).expect("start sub_full");

    let mut s_view_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::bearer(&view_tok),
        tmp.path().join("sub-view.sqlite"),
        "dev-view",
        "Viewer",
        SyncDeviceRole::ViewAndApprove,
    );
    s_view_cfg.poll_interval = Duration::from_millis(15);
    let sub_view = SyncSubscriber::start(s_view_cfg).expect("start sub_view");

    (hub, publisher, sub_full, sub_view)
}

fn sample_catalog_with_machine() -> SyncNodeCatalog {
    SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels: Vec::new(),
        machines: vec![SyncMachineSummary {
            node_id: String::new(),
            name: "gpu-box".into(),
            provider: "RunPod".into(),
            size: "A40".into(),
            place: "EU-SE-1".into(),
            price_per_hour: "$0.59/h".into(),
            folder: "/workspace".into(),
            status: "connected".into(),
            sessions: vec![SyncMachineSessionSummary {
                session: "agent_1".into(),
                attention: SyncAttention::NeedsYou as i32,
                agent_kind: SyncPanelKind::Codex as i32,
            }],
        }],
    }
}

#[test]
fn publisher_publishes_machines_and_roundtrips_board_actions_with_role_checks() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, mut publisher, mut sub_full, mut sub_view) = start_sync_cluster(&tmp);

    // Home publishes a workspace and a machine with live session metadata.
    publisher.set_catalog(sample_catalog_with_machine());

    // Away subscriber observes the home machine and its live session.
    wait_until(Duration::from_secs(4), || {
        sub_full
            .board_summary()
            .is_some_and(|b| b.machines.iter().any(|m| m.name == "gpu-box" && m.sessions.len() == 1))
    });
    let summary = sub_full.board_summary().expect("summary");
    assert_eq!(summary.machines[0].node_id, "node-home");
    assert_eq!(summary.machines[0].sessions[0].session, "agent_1");

    // ViewAndApprove subscriber is rejected locally when attempting to send a BoardAction.
    let denied = sub_view.send_board_action(
        "node-home",
        SyncBoardAction {
            action: Some(SyncBoardActionKind::CreatePanel(SyncCreatePanelAction {
                workspace_id: "ws-1".into(),
                kind: SyncPanelKind::Shell as i32,
                name: "Shell".into(),
                cwd: String::new(),
                command: String::new(),
            })),
        },
    );
    assert!(denied.is_err());

    // Full subscriber sends OpenMachinePanel and FitPanel actions; home drains & completes them.
    let seq1 = sub_full
        .send_board_action(
            "node-home",
            SyncBoardAction {
                action: Some(SyncBoardActionKind::OpenMachinePanel(SyncOpenMachinePanelAction {
                    machine_name: "gpu-box".into(),
                    session: "agent_1".into(),
                    preset: "codex".into(),
                    folder: String::new(),
                    workspace_id: "ws-1".into(),
                })),
            },
        )
        .expect("send open machine");
    let seq2 = sub_full
        .send_board_action(
            "node-home",
            SyncBoardAction {
                action: Some(SyncBoardActionKind::FitPanel(SyncFitPanelAction {
                    panel_id: "p-missing".into(),
                    rows: 30,
                    cols: 100,
                    release: false,
                })),
            },
        )
        .expect("send fit");

    let mut received = Vec::new();
    wait_until(Duration::from_secs(4), || {
        received.extend(publisher.take_board_actions());
        received.len() == 2
    });
    assert_eq!(received[0].device_id, "dev-away");
    assert_eq!(received[0].input_seq, seq1);
    assert_eq!(received[1].input_seq, seq2);

    publisher.complete_board_action(&received[0].device_id, seq1, SyncInputOutcome::Delivered, "");
    publisher.complete_board_action(
        &received[1].device_id,
        seq2,
        SyncInputOutcome::TargetMissing,
        "panel not found",
    );

    wait_until(Duration::from_secs(4), || {
        let recs = sub_full.input_records();
        let ok1 = recs
            .iter()
            .any(|r| r.input_seq == seq1 && r.outcome == Some(SyncInputOutcome::Delivered));
        let ok2 = recs.iter().any(|r| {
            r.input_seq == seq2 && r.outcome == Some(SyncInputOutcome::TargetMissing) && r.detail == "panel not found"
        });
        ok1 && ok2
    });

    assert!(sub_view.shutdown(Duration::from_secs(2)));
    assert!(sub_full.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}
