use std::net::TcpStream;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    Attention, BoardAction, BoardActionKind, BrowserEngine, CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1,
    CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1, CAPABILITY_INPUT_SUBMIT_V1, CAPABILITY_PANEL_RESTART_V1, ClientInput,
    ClientInputPayload, CreatePanelAction, DeviceRole, EnvelopePayload, Hello, InputOutcome, InputStatus,
    MachineSessionSummary, MachineSummary, NodePublish, OpenMachinePanelAction, OpenWaitingQuestions, PROTOCOL_VERSION,
    PanelKind, Pong, QuestionAnswer, RestartPanelAction, SetBrowserEngineAction, SyncEnvelope, WorkspaceSummary,
    decode_and_sanitize_envelope, encode_envelope,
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
                if let Some(payload) = env.payload {
                    if let EnvelopePayload::Ping(ping) = &payload {
                        send_payload(
                            ws,
                            EnvelopePayload::Pong(Pong {
                                seq: ping.seq,
                                sent_at_ms: ping.sent_at_ms,
                                node_health: Vec::new(),
                            }),
                        );
                    }
                    if let Some(val) = pred(payload) {
                        return val;
                    }
                }
            }
            Ok(_) | Err(tungstenite::Error::Io(_)) => {}
            Err(e) => panic!("ws read error: {e}"),
        }
    }
    panic!("timed out waiting for expected frame");
}

fn send_hello_with_caps(
    ws: &mut ClientWs,
    device_id: &str,
    node_id: &str,
    role: DeviceRole,
    capabilities: Vec<String>,
) {
    send_payload(
        ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: device_id.into(),
            color_idx: 0,
            role: role as i32,
            capabilities,
            known_store_id: String::new(),
            ..Default::default()
        }),
    );
    let caps = recv_matching(ws, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w.capabilities),
        _ => None,
    });
    assert!(caps.iter().any(|c| c == CAPABILITY_BOARD_ACTIONS_V1));
    assert!(caps.iter().any(|c| c == CAPABILITY_BROWSER_ENGINE_V1));
}

fn send_hello(ws: &mut ClientWs, device_id: &str, node_id: &str, role: DeviceRole) {
    send_hello_with_caps(ws, device_id, node_id, role, vec![CAPABILITY_BOARD_ACTIONS_V1.into()]);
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
            ..ClientInput::default()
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
        health: None,
        desktops: Vec::new(),
        ..Default::default()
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
            health: None,
            desktops: Vec::new(),
            ..Default::default()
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

fn create_browser_panel_action(browser_engine: BrowserEngine) -> BoardActionKind {
    BoardActionKind::CreatePanel(CreatePanelAction {
        workspace_id: "ws-1".into(),
        kind: PanelKind::Browser as i32,
        name: "Browser".into(),
        cwd: String::new(),
        command: String::new(),
        browser_engine: browser_engine as i32,
    })
}

fn set_browser_engine_action(panel_id: &str, engine: BrowserEngine) -> BoardActionKind {
    BoardActionKind::SetBrowserEngine(SetBrowserEngineAction {
        panel_id: panel_id.into(),
        engine: engine as i32,
    })
}

fn assert_refused_unsupported_engine(ws_away: &mut ClientWs, input_seq: u64) {
    let status = recv_matching(ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == input_seq => Some(s),
        _ => None,
    });
    assert_eq!(status.outcome, InputOutcome::Refused as i32);
    assert_eq!(status.detail, "home does not support browser engine choice");
}

fn recv_forwarded_input(ws_home: &mut ClientWs) -> ClientInput {
    recv_matching(ws_home, |p| match p {
        EnvelopePayload::ClientInput(inp) => Some(inp),
        _ => None,
    })
}

fn start_hub_with_home_and_away() -> (TempDir, horizon_hub::HubHandle, String, String) {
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
    (tmp, hub, node_tok, away_tok)
}

#[test]
fn sync_hub_refuses_browser_engine_choice_when_node_lacks_capability() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    // Queue actions while the home node is offline: CreatePanel with an explicit engine,
    // SetBrowserEngine, and CreatePanel with Unspecified.
    send_board_action(
        &mut ws_away,
        "dev-away",
        1,
        create_browser_panel_action(BrowserEngine::Firefox),
    );
    send_board_action(
        &mut ws_away,
        "dev-away",
        2,
        set_browser_engine_action("panel-1", BrowserEngine::Chromium),
    );
    send_board_action(
        &mut ws_away,
        "dev-away",
        3,
        create_browser_panel_action(BrowserEngine::Unspecified),
    );

    // Home node connects without CAPABILITY_BROWSER_ENGINE_V1.
    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into()],
    );

    assert_refused_unsupported_engine(&mut ws_away, 1);
    assert_refused_unsupported_engine(&mut ws_away, 2);

    // The node without the capability must not receive seq 1 or 2; the first forwarded input is seq 3.
    let first = recv_forwarded_input(&mut ws_home);
    assert_eq!(first.input_seq, 3);
    assert!(matches!(
        first.payload,
        Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::CreatePanel(ref a))
        })) if a.browser_engine == BrowserEngine::Unspecified as i32
    ));

    // Refusal also applies while the node is already connected without the capability.
    send_board_action(
        &mut ws_away,
        "dev-away",
        4,
        create_browser_panel_action(BrowserEngine::Chromium),
    );
    send_board_action(
        &mut ws_away,
        "dev-away",
        5,
        create_browser_panel_action(BrowserEngine::Unspecified),
    );
    assert_refused_unsupported_engine(&mut ws_away, 4);
    assert_eq!(recv_forwarded_input(&mut ws_home).input_seq, 5);
}

#[test]
fn sync_hub_forwards_browser_engine_actions_when_node_advertises_capability() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    // Connect first without the capability to refuse seq 1, then reconnect with the capability
    // to confirm refused inputs are not re-dispatched and new browser-engine actions are forwarded.
    let mut ws_home_old = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_old,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into()],
    );
    send_board_action(
        &mut ws_away,
        "dev-away",
        1,
        create_browser_panel_action(BrowserEngine::Firefox),
    );
    assert_refused_unsupported_engine(&mut ws_away, 1);

    let mut ws_home_new = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_new,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into(), CAPABILITY_BROWSER_ENGINE_V1.into()],
    );

    send_board_action(
        &mut ws_away,
        "dev-away",
        2,
        create_browser_panel_action(BrowserEngine::Firefox),
    );
    send_board_action(
        &mut ws_away,
        "dev-away",
        3,
        set_browser_engine_action("panel-1", BrowserEngine::Chromium),
    );

    let forwarded_create = recv_forwarded_input(&mut ws_home_new);
    assert_eq!(forwarded_create.input_seq, 2);
    assert!(matches!(
        forwarded_create.payload,
        Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::CreatePanel(ref a))
        })) if a.browser_engine == BrowserEngine::Firefox as i32
    ));

    let forwarded_switch = recv_forwarded_input(&mut ws_home_new);
    assert_eq!(forwarded_switch.input_seq, 3);
    assert!(matches!(
        forwarded_switch.payload,
        Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::SetBrowserEngine(ref a))
        })) if a.panel_id == "panel-1" && a.engine == BrowserEngine::Chromium as i32
    ));
}

fn restart_panel_action(panel_id: &str) -> BoardActionKind {
    BoardActionKind::RestartPanel(RestartPanelAction {
        panel_id: panel_id.into(),
    })
}

#[test]
fn sync_hub_refuses_panel_restart_when_node_lacks_capability_and_forwards_it_otherwise() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    // A restart that waits for an older home gets a refusal when that home connects.
    send_board_action(&mut ws_away, "dev-away", 1, restart_panel_action("panel-1"));
    let mut ws_home_old = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_old,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into()],
    );
    let refused = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(refused.outcome, InputOutcome::Refused as i32);
    assert_eq!(refused.detail, "home does not support panel restart");

    // A home with the capability gets the next restart, and never the refused one.
    let mut ws_home_new = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_new,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into(), CAPABILITY_PANEL_RESTART_V1.into()],
    );
    send_board_action(&mut ws_away, "dev-away", 2, restart_panel_action("panel-1"));
    let forwarded = recv_forwarded_input(&mut ws_home_new);
    assert_eq!(forwarded.input_seq, 2);
    assert!(matches!(
        forwarded.payload,
        Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::RestartPanel(ref a))
        })) if a.panel_id == "panel-1"
    ));
}

fn send_open_waiting_questions(ws: &mut ClientWs, input_seq: u64) {
    send_payload(
        ws,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: "dev-away".into(),
            input_seq,
            target_node_id: "node-home".into(),
            target_panel_id: "panel-1".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 15_000,
            payload: Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions {
                count: 2,
            })),
            ..ClientInput::default()
        }),
    );
}

#[test]
fn sync_hub_refuses_open_waiting_questions_when_node_lacks_capability_and_forwards_it_otherwise() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    // A request that waits for an older home gets a refusal when that home connects.
    send_open_waiting_questions(&mut ws_away, 1);
    let mut ws_home_old = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home_old, "dev-home", "node-home", DeviceRole::Full);
    let refused = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(refused.outcome, InputOutcome::Refused as i32);
    assert_eq!(refused.detail, "home does not open waiting questions");

    // A home with the capability gets the next request, and never the refused one.
    let mut ws_home_new = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_new,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![
            CAPABILITY_BOARD_ACTIONS_V1.into(),
            CAPABILITY_CONVERSATION_WAITING_QUESTIONS_V1.into(),
        ],
    );
    send_open_waiting_questions(&mut ws_away, 2);
    let forwarded = recv_forwarded_input(&mut ws_home_new);
    assert_eq!(forwarded.input_seq, 2);
    assert_eq!(
        forwarded.payload,
        Some(ClientInputPayload::OpenWaitingQuestions(OpenWaitingQuestions {
            count: 2
        }))
    );
}

fn send_text(ws: &mut ClientWs, input_seq: u64, submit: bool) {
    send_text_from(ws, "dev-away", input_seq, submit);
}

fn send_text_from(ws: &mut ClientWs, device_id: &str, input_seq: u64, submit: bool) {
    send_payload(
        ws,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: device_id.into(),
            input_seq,
            target_node_id: "node-home".into(),
            target_panel_id: "panel-1".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 15_000,
            submit,
            payload: Some(ClientInputPayload::RawBytes(
                b"\x1b[200~Check the sample parcel\x1b[201~".to_vec(),
            )),
            ..ClientInput::default()
        }),
    );
}

#[test]
fn sync_hub_sends_a_message_with_its_enter_only_to_a_home_that_submits_it() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);

    // An older home would type the text and report it as delivered without its Enter.
    send_text(&mut ws_away, 1, true);
    let mut ws_home_old = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home_old, "dev-home", "node-home", DeviceRole::Full);
    let unsupported = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(unsupported.outcome, InputOutcome::SubmitUnsupported as i32);
    assert_eq!(
        unsupported.detail,
        "home does not take a message and its Enter in one input"
    );
    send_text(&mut ws_away, 2, false);
    let forwarded = recv_forwarded_input(&mut ws_home_old);
    assert_eq!((forwarded.input_seq, forwarded.submit), (2, false));

    // The mark arrives at a home with the capability, also after the store of the hub kept it.
    let mut ws_home_new = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home_new,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into(), CAPABILITY_INPUT_SUBMIT_V1.into()],
    );
    send_text(&mut ws_away, 3, true);
    let forwarded = recv_matching(&mut ws_home_new, |p| match p {
        EnvelopePayload::ClientInput(input) if input.input_seq != 2 => Some(input),
        _ => None,
    });
    assert_eq!((forwarded.input_seq, forwarded.submit), (3, true));
}

/// The sender gives the text back to the person after this result, so the home must never type it.
#[test]
fn sync_hub_never_gives_a_home_the_message_that_it_denied_for_the_role() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let view_tok = hub
        .with_store(|s| s.issue_device("dev-view", "Viewer", DeviceRole::ViewAndApprove, "", unix_now_ms()))
        .expect("issue viewer")
        .bearer_token
        .to_string();
    let submit_caps = || vec![CAPABILITY_BOARD_ACTIONS_V1.into(), CAPABILITY_INPUT_SUBMIT_V1.into()];
    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(&mut ws_home, "dev-home", "node-home", DeviceRole::Full, submit_caps());

    // The device sends the same number again when a cut hides the first result.
    for _ in 0..2 {
        let mut ws_view = connect_ws(hub.local_addr(), &view_tok);
        send_hello(&mut ws_view, "dev-view", "", DeviceRole::ViewAndApprove);
        send_text_from(&mut ws_view, "dev-view", 1, true);
        let denied = recv_matching(&mut ws_view, |p| match p {
            EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
            _ => None,
        });
        assert_eq!(denied.outcome, InputOutcome::RoleDenied as i32);
    }

    // Neither the connected home nor one that takes the stored inputs gets it.
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);
    send_text(&mut ws_away, 1, true);
    assert_eq!(recv_forwarded_input(&mut ws_home).device_id, "dev-away");
    drop(ws_home);
    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(&mut ws_home, "dev-home", "node-home", DeviceRole::Full, submit_caps());
    send_text(&mut ws_away, 2, true);
    for seq in [1, 2] {
        let input = recv_forwarded_input(&mut ws_home);
        assert_eq!((input.device_id.as_str(), input.input_seq), ("dev-away", seq));
    }
}

/// The hub knows no screen, so it checks nothing. It gives the name to each home, also from its store.
#[test]
fn sync_hub_sends_a_digit_with_the_question_that_it_names() {
    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);
    let sent = ClientInput {
        device_id: "dev-away".into(),
        input_seq: 1,
        target_node_id: "node-home".into(),
        target_panel_id: "panel-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms: 15_000,
        payload: Some(ClientInputPayload::RawBytes(b"1".to_vec())),
        question_answer: Some(QuestionAnswer {
            title: "Which color?".into(),
            active_tab: Some(0),
            option_label: Some("Red".into()),
        }),
        ..ClientInput::default()
    };
    send_payload(&mut ws_away, EnvelopePayload::ClientInput(sent.clone()));

    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home, "dev-home", "node-home", DeviceRole::Full);
    let forwarded = recv_forwarded_input(&mut ws_home);
    assert_eq!(forwarded.payload, sent.payload);
    assert_eq!(forwarded.question_answer, sent.question_answer);
}

#[test]
fn hub_relays_plain_question_and_reply_and_enforces_role_and_capability() {
    use horizon_sync_protocol::QuestionReply;

    let (_tmp, hub, node_tok, away_tok) = start_hub_with_home_and_away();
    let view_tok = hub
        .with_store(|s| s.issue_device("dev-view", "Viewer", DeviceRole::ViewAndApprove, "", unix_now_ms()))
        .expect("viewer")
        .bearer_token
        .to_string();
    let make_reply = |device_id: &str, seq: u64| {
        EnvelopePayload::ClientInput(ClientInput {
            device_id: device_id.into(),
            input_seq: seq,
            target_node_id: "node-home".into(),
            target_panel_id: "panel-1".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 15_000,
            payload: Some(ClientInputPayload::QuestionReply(QuestionReply {
                question_id: "0123456789abcdef".into(),
                text: "Yes, merge #218".into(),
            })),
            ..ClientInput::default()
        })
    };

    // Older home without CAPABILITY_INPUT_SUBMIT_V1 gets no input; away gets SubmitUnsupported.
    let mut ws_home_old = connect_ws(hub.local_addr(), &node_tok);
    send_hello(&mut ws_home_old, "dev-home", "node-home", DeviceRole::Full);
    let mut ws_away = connect_ws(hub.local_addr(), &away_tok);
    send_hello(&mut ws_away, "dev-away", "", DeviceRole::Full);
    send_payload(&mut ws_away, make_reply("dev-away", 1));
    let unsupported = recv_matching(&mut ws_away, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(unsupported.outcome(), InputOutcome::SubmitUnsupported);
    send_text(&mut ws_away, 2, false);
    assert_eq!(recv_forwarded_input(&mut ws_home_old).input_seq, 2);
    drop(ws_home_old);

    // Capable home receives the Full device reply; ViewAndApprove gets RoleDenied and home sees nothing.
    let mut ws_home = connect_ws(hub.local_addr(), &node_tok);
    send_hello_with_caps(
        &mut ws_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_BOARD_ACTIONS_V1.into(), CAPABILITY_INPUT_SUBMIT_V1.into()],
    );
    let mut ws_view = connect_ws(hub.local_addr(), &view_tok);
    send_hello(&mut ws_view, "dev-view", "", DeviceRole::ViewAndApprove);
    send_payload(&mut ws_view, make_reply("dev-view", 1));
    let denied = recv_matching(&mut ws_view, |p| match p {
        EnvelopePayload::InputStatus(s) if s.input_seq == 1 => Some(s),
        _ => None,
    });
    assert_eq!(denied.outcome(), InputOutcome::RoleDenied);

    send_payload(&mut ws_away, make_reply("dev-away", 3));
    let forwarded = recv_matching(&mut ws_home, |p| match p {
        EnvelopePayload::ClientInput(ci) if ci.input_seq != 2 => Some(ci),
        _ => None,
    });
    assert_eq!((forwarded.device_id.as_str(), forwarded.input_seq), ("dev-away", 3));
    assert_eq!(
        forwarded.payload,
        Some(ClientInputPayload::QuestionReply(QuestionReply {
            question_id: "0123456789abcdef".into(),
            text: "Yes, merge #218".into(),
        }))
    );
}
