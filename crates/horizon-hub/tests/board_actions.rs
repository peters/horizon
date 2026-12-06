use std::net::TcpStream;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    Attention, BoardAction, BoardActionKind, CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, ClientInput,
    ClientInputPayload, CreatePanelAction, DeviceRole, EnvelopePayload, Hello, InputOutcome, InputStatus,
    MachineSessionSummary, MachineSummary, NodePublish, OpenMachinePanelAction, PROTOCOL_VERSION, PanelKind,
    SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

fn connect_ws(addr: std::net::SocketAddr, token: &str) -> ClientWs {
    let url = format!("ws://{addr}/sync");
    let req = build_bearer_ws_request(&url, token).expect("req");
    let (ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(sock) = ws.get_ref() {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
    }
    ws
}

fn send_payload(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv_matching<T>(ws: &mut ClientWs, mut pred: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                let env = decode_and_sanitize_envelope(&b).expect("decode");
                if let Some(val) = env.payload.and_then(&mut pred) {
                    return val;
                }
            }
            Ok(_) | Err(tungstenite::Error::Io(_)) => {}
            Err(e) => panic!("ws read error: {e}"),
        }
    }
    panic!("timed out waiting for expected frame");
}

fn send_hello(ws: &mut ClientWs, device_id: &str, node_id: &str, role: DeviceRole) {
    send_payload(
        ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: device_id.into(),
            color_idx: 0,
            role: role as i32,
            capabilities: vec![CAPABILITY_BOARD_ACTIONS_V1.into()],
            known_store_id: String::new(),
        }),
    );
    let caps = recv_matching(ws, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w.capabilities),
        _ => None,
    });
    assert!(caps.iter().any(|c| c == CAPABILITY_BOARD_ACTIONS_V1));
    assert!(caps.iter().any(|c| c == CAPABILITY_BROWSER_ENGINE_V1));
}

fn send_board_action(ws: &mut ClientWs, device_id: &str, input_seq: u64, action: BoardActionKind) {
    send_payload(
        ws,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: device_id.into(),
            input_seq,
            target_node_id: "node-home".into(),
            target_panel_id: String::new(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 15_000,
            payload: Some(ClientInputPayload::BoardAction(BoardAction { action: Some(action) })),
        }),
    );
}

fn sample_node_publish_with_machine() -> NodePublish {
    NodePublish {
        node_id: "node-home".into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            node_id: "node-home".into(),
            workspace_id: "ws-1".into(),
            name: "Work".into(),
            ..Default::default()
        }],
        panels: Vec::new(),
        machines: vec![MachineSummary {
            node_id: "node-home".into(),
            name: "gpu-box".into(),
            provider: "RunPod".into(),
            size: "NVIDIA A40".into(),
            place: "EU-SE-1".into(),
            price_per_hour: "$0.59/h".into(),
            folder: "/workspace".into(),
            status: "connected".into(),
            sessions: vec![MachineSessionSummary {
                session: "train_1".into(),
                attention: Attention::Working as i32,
                agent_kind: PanelKind::Claude as i32,
            }],
            started_at_ms: 1_700_000_000_000,
            last_agent_activity_ms: 1_700_000_120_000,
        }],
        agent_models: Vec::new(),
        pending_restart: None,
    }
}

#[test]
fn hub_stores_node_machines_and_routes_board_actions_with_role_enforcement() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(25);
    let hub = start_hub(&cfg).expect("start hub");
    let now = unix_now_ms();

    let node_tok = hub
        .with_store(|s| s.issue_device("dev-home", "Home", DeviceRole::Full, "node-home", now))
        .expect("issue node")
        .bearer_token
        .to_string();
    let full_tok = hub
        .with_store(|s| s.issue_device("dev-away", "Away", DeviceRole::Full, "", now))
        .expect("issue away")
        .bearer_token
        .to_string();
    let view_tok = hub
        .with_store(|s| s.issue_device("dev-view", "Viewer", DeviceRole::ViewAndApprove, "", now))
        .expect("issue viewer")
        .bearer_token
        .to_string();

    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home, "dev-home", "node-home", DeviceRole::Full);
    let mut ws_away = connect_ws(hub.local_addr(), &full_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);
    let mut ws_view = connect_ws(hub.local_addr(), &view_tok);
    send_hello(&mut ws_view, "dev-view", "", DeviceRole::ViewAndApprove);

    // Home publishes workspaces and machines (with live tmux session summaries).
    send_payload(
        &mut ws_home,
        EnvelopePayload::NodePublish(sample_node_publish_with_machine()),
    );
    let summary = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::BoardSummary(b) if b.machines.len() == 1 => Some(b),
        _ => None,
    });
    assert_eq!(summary.machines[0].name, "gpu-box");
    assert_eq!(summary.machines[0].sessions.len(), 1);
    assert_eq!(summary.machines[0].sessions[0].session, "train_1");
    assert_eq!(summary.machines[0].started_at_ms, 1_700_000_000_000);
    assert_eq!(summary.machines[0].last_agent_activity_ms, 1_700_000_120_000);

    // ViewAndApprove cannot send BoardAction -> immediately rejected with RoleDenied.
    send_board_action(
        &mut ws_view,
        "dev-view",
        1,
        BoardActionKind::CreatePanel(CreatePanelAction {
            workspace_id: "ws-1".into(),
            kind: PanelKind::Shell as i32,
            name: "Shell".into(),
            cwd: String::new(),
            command: String::new(),
            browser_engine: 0,
        }),
    );
    let denied = recv_matching(&mut ws_view, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(denied.outcome, InputOutcome::RoleDenied as i32);

    // Full device sends BoardAction with empty target_panel_id -> routed to home node, status returned.
    send_board_action(
        &mut ws_away,
        "dev-away",
        1,
        BoardActionKind::OpenMachinePanel(OpenMachinePanelAction {
            machine_name: "gpu-box".into(),
            session: "train_1".into(),
            preset: "claude".into(),
            folder: String::new(),
            workspace_id: "ws-1".into(),
        }),
    );
    let forwarded = recv_matching(&mut ws_home, |p| match p {
        EnvelopePayload::ClientInput(inp) => Some(inp),
        _ => None,
    });
    assert_eq!(forwarded.device_id, "dev-away");
    assert_eq!(forwarded.input_seq, 1);
    assert!(forwarded.target_panel_id.is_empty());
    assert!(matches!(
        forwarded.payload,
        Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::OpenMachinePanel(ref o))
        })) if o.machine_name == "gpu-box" && o.session == "train_1"
    ));

    // Home node sends InputStatus::Delivered back to away device.
    send_payload(
        &mut ws_home,
        EnvelopePayload::InputStatus(InputStatus {
            device_id: "dev-away".into(),
            input_seq: 1,
            outcome: InputOutcome::Delivered as i32,
            detail: String::new(),
        }),
    );
    let delivered = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(delivered.outcome, InputOutcome::Delivered as i32);
}

fn machine_with_times(name: &str, started_at_ms: u64, last_agent_activity_ms: u64) -> MachineSummary {
    MachineSummary {
        node_id: "node-home".into(),
        name: name.into(),
        status: "connected".into(),
        started_at_ms,
        last_agent_activity_ms,
        ..Default::default()
    }
}

fn publish_machines(ws_home: &mut ClientWs, catalog_rev: u64, machines: Vec<MachineSummary>) {
    send_payload(
        ws_home,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-home".into(),
            catalog_rev,
            workspaces: Vec::new(),
            panels: Vec::new(),
            machines,
            agent_models: Vec::new(),
            pending_restart: None,
        }),
    );
}

#[test]
fn hub_relays_machine_activity_timestamps_and_clamps_future_values() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(25);
    let hub = start_hub(&cfg).expect("start hub");
    let now = unix_now_ms();

    let node_tok = hub
        .with_store(|s| s.issue_device("dev-home", "Home", DeviceRole::Full, "node-home", now))
        .expect("issue node")
        .bearer_token
        .to_string();
    let away_tok = hub
        .with_store(|s| s.issue_device("dev-away", "Away", DeviceRole::Full, "", now))
        .expect("issue away")
        .bearer_token
        .to_string();

    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home, "dev-home", "node-home", DeviceRole::Full);
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    let started = now.saturating_sub(3_600_000);
    let activity = now.saturating_sub(120_000);
    let far_future = now.saturating_add(3_600_000);

    publish_machines(
        &mut ws_home,
        1,
        vec![
            machine_with_times("gpu-active", started, activity),
            machine_with_times("gpu-future", far_future, far_future),
            machine_with_times("gpu-unknown", 0, 0),
        ],
    );

    let summary = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::BoardSummary(b) if b.machines.len() == 3 => Some(b),
        _ => None,
    });
    let find_machine = |name: &str| {
        summary
            .machines
            .iter()
            .find(|m| m.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let active = find_machine("gpu-active");
    assert_eq!(
        (active.started_at_ms, active.last_agent_activity_ms),
        (started, activity)
    );
    let future = find_machine("gpu-future");
    assert_eq!((future.started_at_ms, future.last_agent_activity_ms), (0, 0));
    let unknown = find_machine("gpu-unknown");
    assert_eq!((unknown.started_at_ms, unknown.last_agent_activity_ms), (0, 0));

    // Updated activity timestamp relays on the next catalog publish.
    let newer_activity = now.saturating_sub(30_000);
    publish_machines(
        &mut ws_home,
        2,
        vec![machine_with_times("gpu-active", started, newer_activity)],
    );
    let updated = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::BoardSummary(b)
            if b.machines.len() == 1 && b.machines[0].last_agent_activity_ms == newer_activity =>
        {
            Some(b)
        }
        _ => None,
    });
    assert_eq!(updated.machines[0].started_at_ms, started);
    assert_eq!(updated.machines[0].last_agent_activity_ms, newer_activity);
}
