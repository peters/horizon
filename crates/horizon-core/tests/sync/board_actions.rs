use std::time::{Duration, Instant};

use horizon_core::sync::{
    SyncAttention, SyncBoardAction, SyncBoardActionKind, SyncClosePanelAction, SyncCreatePanelAction, SyncDeviceRole,
    SyncFitPanelAction, SyncInputOutcome, SyncMachineSessionSummary, SyncMachineSummary, SyncNodeCatalog,
    SyncOpenMachinePanelAction, SyncPanelKind, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::ClientInputPayload;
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

    let ms = Duration::from_millis;
    let issue = |id, name, role, node| {
        hub.with_store(|s| s.issue_device(id, name, role, node, now))
            .expect("issue tok")
            .bearer_token
            .to_string()
    };
    let mut p_cfg = SyncPublisherConfig::new(
        &url,
        &issue("dev-home", "Home", SyncDeviceRole::Full, "node-home"),
        "dev-home",
        "node-home",
        "Home",
    );
    (p_cfg.poll_interval, p_cfg.reconnect_min, p_cfg.reconnect_max) = (ms(15), ms(50), ms(200));
    let publisher = SyncPublisher::start(p_cfg).expect("start pub");

    let start_sub = |db, id, name, role| {
        let tok = issue(id, name, role, "");
        let auth = SyncSubscriberAuth::bearer(&tok);
        let mut cfg = SyncSubscriberConfig::new(&url, auth, tmp.path().join(db), id, name, role);
        cfg.poll_interval = ms(15);
        SyncSubscriber::start(cfg).expect("start sub")
    };
    let sub_full = start_sub("sub-full.sqlite", "dev-away", "Away", SyncDeviceRole::Full);
    let sub_view = start_sub("sub-view.sqlite", "dev-view", "Viewer", SyncDeviceRole::ViewAndApprove);
    (hub, publisher, sub_full, sub_view)
}

fn sample_catalog_with_machine() -> SyncNodeCatalog {
    let mut m = SyncMachineSummary {
        name: "gpu-box".into(),
        provider: "RunPod".into(),
        status: "connected".into(),
        ..Default::default()
    };
    m.sessions.push(SyncMachineSessionSummary {
        session: "agent_1".into(),
        attention: SyncAttention::NeedsYou as i32,
        agent_kind: SyncPanelKind::Codex as i32,
    });
    SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels: Vec::new(),
        machines: vec![m],
        pending_restart: None,
        desktops: Vec::new(),
    }
}

fn board_action(kind: SyncBoardActionKind) -> SyncBoardAction {
    SyncBoardAction { action: Some(kind) }
}

fn shutdown_cluster(mut publisher: SyncPublisher, mut sub_full: SyncSubscriber, mut sub_view: SyncSubscriber) {
    assert!(sub_view.shutdown(Duration::from_secs(2)));
    assert!(sub_full.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}

#[test]
fn publisher_publishes_machines_and_roundtrips_board_actions_with_role_checks() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, publisher, sub_full, sub_view) = start_sync_cluster(&tmp);
    publisher.set_catalog(sample_catalog_with_machine());

    wait_until(Duration::from_secs(4), || {
        sub_full
            .board_summary()
            .is_some_and(|b| b.machines.iter().any(|m| m.name == "gpu-box" && m.sessions.len() == 1))
    });
    let summary = sub_full.board_summary().expect("summary");
    assert_eq!(summary.machines[0].node_id, "node-home");
    assert_eq!(summary.machines[0].sessions[0].session, "agent_1");

    // ViewAndApprove subscriber is rejected locally when attempting to send a BoardAction.
    let create = SyncCreatePanelAction {
        workspace_id: "ws-1".into(),
        kind: SyncPanelKind::Shell as i32,
        name: "Shell".into(),
        ..Default::default()
    };
    assert!(
        sub_view
            .send_board_action("node-home", board_action(SyncBoardActionKind::CreatePanel(create)))
            .is_err()
    );

    // Full subscriber sends OpenMachinePanel and FitPanel actions; home drains & completes them.
    let open = SyncOpenMachinePanelAction {
        machine_name: "gpu-box".into(),
        session: "agent_1".into(),
        preset: "codex".into(),
        workspace_id: "ws-1".into(),
        ..Default::default()
    };
    let seq1 = sub_full
        .send_board_action("node-home", board_action(SyncBoardActionKind::OpenMachinePanel(open)))
        .expect("send open machine");
    let fit = SyncFitPanelAction {
        panel_id: "p-missing".into(),
        rows: 30,
        cols: 100,
        release: false,
    };
    let seq2 = sub_full
        .send_board_action("node-home", board_action(SyncBoardActionKind::FitPanel(fit)))
        .expect("send fit");

    let mut received = Vec::new();
    wait_until(Duration::from_secs(4), || {
        received.extend(publisher.take_board_actions());
        received.len() == 2
    });
    assert_eq!(
        (received[0].device_id.as_str(), received[0].input_seq),
        ("dev-away", seq1)
    );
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
        recs.iter()
            .any(|r| r.input_seq == seq1 && r.outcome == Some(SyncInputOutcome::Delivered))
            && recs.iter().any(|r| {
                r.input_seq == seq2
                    && r.outcome == Some(SyncInputOutcome::TargetMissing)
                    && r.detail == "panel not found"
            })
    });
    shutdown_cluster(publisher, sub_full, sub_view);
}

#[test]
fn expired_queued_board_action_is_dropped_and_reported_expired() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, publisher, sub_full, sub_view) = start_sync_cluster(&tmp);
    publisher.set_catalog(sample_catalog_with_machine());
    wait_until(Duration::from_secs(4), || {
        sub_full.board_summary().is_some_and(|b| !b.machines.is_empty())
    });

    let close = SyncClosePanelAction {
        panel_id: "p-stale".into(),
    };
    let expired_seq = sub_full
        .enqueue_input(
            "node-home",
            "",
            ClientInputPayload::BoardAction(board_action(SyncBoardActionKind::ClosePanel(close))),
            200,
        )
        .expect("enqueue short-ttl board action");
    wait_until(Duration::from_secs(4), || {
        sub_full
            .input_records()
            .iter()
            .any(|r| r.input_seq == expired_seq && r.outcome == Some(SyncInputOutcome::Expired))
    });
    assert!(publisher.take_board_actions().is_empty());
    shutdown_cluster(publisher, sub_full, sub_view);
}

#[test]
fn publisher_republishes_panel_last_activity_when_changed_and_clamps_future_values() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, publisher, sub_full, sub_view) = start_sync_cluster(&tmp);
    let now = unix_now_ms();
    let first_activity = now.saturating_sub(300_000);
    let second_activity = now.saturating_sub(60_000);

    let make_catalog = |active_at_ms, other_at_ms| {
        let mut workspace = SyncWorkspaceSummary::default();
        (workspace.workspace_id, workspace.name) = ("ws-1".into(), "Work".into());
        let panel = |panel_id: &str, last_activity_at_ms| {
            let mut reg = SyncPanelRegistration::new(panel_id, "ws-1", panel_id, SyncPanelKind::Shell, None);
            reg.summary.last_activity_at_ms = last_activity_at_ms;
            reg
        };
        SyncNodeCatalog {
            workspaces: vec![workspace],
            panels: vec![panel("p-active", active_at_ms), panel("p-other", other_at_ms)],
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        }
    };
    let times = |sub: &SyncSubscriber| {
        sub.board_summary().map(|board| {
            let time_of = |panel_id: &str| {
                board
                    .panels
                    .iter()
                    .find(|p| p.panel_id == panel_id)
                    .map_or(u64::MAX, |p| p.last_activity_at_ms)
            };
            (time_of("p-active"), time_of("p-other"))
        })
    };

    // A time further in the future than the allowed skew publishes as unknown.
    publisher.set_catalog(make_catalog(first_activity, now.saturating_add(3_600_000)));
    wait_until(Duration::from_secs(4), || times(&sub_full) == Some((first_activity, 0)));
    wait_until(Duration::from_secs(4), || times(&sub_view) == Some((first_activity, 0)));

    // A change of only the activity time reaches each subscriber.
    publisher.set_catalog(make_catalog(second_activity, 0));
    wait_until(Duration::from_secs(4), || {
        times(&sub_full) == Some((second_activity, 0))
    });
    wait_until(Duration::from_secs(4), || {
        times(&sub_view) == Some((second_activity, 0))
    });
    shutdown_cluster(publisher, sub_full, sub_view);
}

#[test]
fn publisher_republishes_panel_agent_update_wait_when_changed_and_maps_unknown_to_none() {
    use horizon_core::sync::SyncAgentUpdateWait;

    let tmp = TempDir::new().expect("tmp");
    let (_hub, publisher, sub_full, sub_view) = start_sync_cluster(&tmp);

    let make_catalog = |first_wait: i32, second_wait: i32| {
        let mut workspace = SyncWorkspaceSummary::default();
        (workspace.workspace_id, workspace.name) = ("ws-1".into(), "Work".into());
        let panel = |panel_id: &str, agent_update_wait: i32| {
            let mut reg = SyncPanelRegistration::new(panel_id, "ws-1", panel_id, SyncPanelKind::Claude, None);
            reg.summary.agent_update_wait = agent_update_wait;
            reg
        };
        SyncNodeCatalog {
            workspaces: vec![workspace],
            panels: vec![panel("p-one", first_wait), panel("p-two", second_wait)],
            machines: Vec::new(),
            pending_restart: None,
            desktops: Vec::new(),
        }
    };
    let waits = |sub: &SyncSubscriber| {
        sub.board_summary().map(|board| {
            let wait_of = |panel_id: &str| {
                board
                    .panels
                    .iter()
                    .find(|p| p.panel_id == panel_id)
                    .map_or(i32::MAX, |p| p.agent_update_wait)
            };
            (wait_of("p-one"), wait_of("p-two"))
        })
    };

    publisher.set_catalog(make_catalog(SyncAgentUpdateWait::Working as i32, 99));
    let first = (SyncAgentUpdateWait::Working as i32, SyncAgentUpdateWait::None as i32);
    wait_until(Duration::from_secs(4), || waits(&sub_full) == Some(first));
    wait_until(Duration::from_secs(4), || waits(&sub_view) == Some(first));

    // A change of only agent_update_wait reaches each subscriber.
    publisher.set_catalog(make_catalog(
        SyncAgentUpdateWait::IdleTooShort as i32,
        SyncAgentUpdateWait::None as i32,
    ));
    let second = (
        SyncAgentUpdateWait::IdleTooShort as i32,
        SyncAgentUpdateWait::None as i32,
    );
    wait_until(Duration::from_secs(4), || waits(&sub_full) == Some(second));
    wait_until(Duration::from_secs(4), || waits(&sub_view) == Some(second));

    // Clearing back to None also republishes.
    publisher.set_catalog(make_catalog(
        SyncAgentUpdateWait::None as i32,
        SyncAgentUpdateWait::None as i32,
    ));
    let cleared = (SyncAgentUpdateWait::None as i32, SyncAgentUpdateWait::None as i32);
    wait_until(Duration::from_secs(4), || waits(&sub_full) == Some(cleared));
    wait_until(Duration::from_secs(4), || waits(&sub_view) == Some(cleared));
    shutdown_cluster(publisher, sub_full, sub_view);
}

#[test]
fn publisher_republishes_machine_activity_timestamps_when_changed() {
    let tmp = TempDir::new().expect("tmp");
    let (_hub, publisher, sub_full, sub_view) = start_sync_cluster(&tmp);
    let now = unix_now_ms();
    let started = now.saturating_sub(7_200_000);
    let first_activity = now.saturating_sub(300_000);
    let second_activity = now.saturating_sub(60_000);

    let make_catalog = |started_at_ms, last_agent_activity_ms, future_ts| SyncNodeCatalog {
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: vec![
            SyncMachineSummary {
                name: "gpu-box".into(),
                provider: "RunPod".into(),
                status: "connected".into(),
                started_at_ms,
                last_agent_activity_ms,
                ..Default::default()
            },
            SyncMachineSummary {
                name: "gpu-unknown".into(),
                status: "connected".into(),
                started_at_ms: 0,
                last_agent_activity_ms: future_ts,
                ..Default::default()
            },
        ],
        pending_restart: None,
        desktops: Vec::new(),
    };

    publisher.set_catalog(make_catalog(started, first_activity, now.saturating_add(3_600_000)));
    wait_until(Duration::from_secs(4), || {
        sub_full.board_summary().is_some_and(|b| {
            b.machines.len() == 2
                && b.machines
                    .iter()
                    .any(|m| m.name == "gpu-box" && m.last_agent_activity_ms == first_activity)
        })
    });
    let first = sub_full.board_summary().expect("first summary");
    let box_first = first.machines.iter().find(|m| m.name == "gpu-box").expect("gpu-box");
    assert_eq!(box_first.started_at_ms, started);
    assert_eq!(box_first.last_agent_activity_ms, first_activity);
    let unknown = first
        .machines
        .iter()
        .find(|m| m.name == "gpu-unknown")
        .expect("gpu-unknown");
    assert_eq!(unknown.started_at_ms, 0);
    assert_eq!(unknown.last_agent_activity_ms, 0);

    // Updating only last_agent_activity_ms triggers a republish to subscribers.
    publisher.set_catalog(make_catalog(started, second_activity, 0));
    wait_until(Duration::from_secs(4), || {
        sub_full.board_summary().is_some_and(|b| {
            b.machines
                .iter()
                .any(|m| m.name == "gpu-box" && m.last_agent_activity_ms == second_activity)
        })
    });
    let second = sub_full.board_summary().expect("second summary");
    let box_second = second.machines.iter().find(|m| m.name == "gpu-box").expect("gpu-box");
    assert_eq!(box_second.started_at_ms, started);
    assert_eq!(box_second.last_agent_activity_ms, second_activity);

    shutdown_cluster(publisher, sub_full, sub_view);
}
