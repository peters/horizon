use std::io::ErrorKind;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{
    DEVICE_TOKEN_HEADER, HubConfig, HubError, HubStore, MAX_AUTH_FAILURES_PER_WINDOW, build_bearer_ws_request,
    build_pairing_ws_request, build_pairing_ws_request_with_node, start_hub, unix_now_ms, ws_transport_config,
};
use horizon_sync_protocol::{
    Attention, CAPABILITY_NODE_PUBLISH_GRANT_V1, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello,
    InputOutcome, InputStatus, LineLogBatch, MAX_SUBSCRIBED_PANELS, NodePublish, PROTOCOL_VERSION, PanelKind,
    PanelMirrorState, PanelRef, PanelSummary, PanelSyncCursor, PanelSyncRequest, Ping, Pong, PromptAction,
    RetentionPolicy, ScreenSnapshot, SetSubscription, SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope,
    encode_envelope,
};
use rusqlite::Connection;
use tungstenite::client::client_with_config;
use tungstenite::{HandshakeError, Message, WebSocket};

fn fast_hub_config(db_path: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(25);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.retention = RetentionPolicy::new(25, 16_384);
    cfg
}

fn ws_handshake(
    addr: SocketAddr,
    req: tungstenite::http::Request<()>,
    label: &str,
) -> (WebSocket<TcpStream>, tungstenite::handshake::client::Response) {
    let stream = TcpStream::connect(addr).expect("connect tcp");
    stream.set_nodelay(true).expect("nodelay");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let (ws, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect(label);
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    (ws, resp)
}

fn connect_peer(addr: SocketAddr, token: &str, id: &str, role: DeviceRole, node_id: &str) -> WebSocket<TcpStream> {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("bearer req");
    let (mut ws, _) = ws_handshake(addr, req, "ws handshake");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: id.into(),
        display_name: id.into(),
        role: role as i32,
        node_id: node_id.into(),
        ..Default::default()
    };
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    assert_recv(&mut ws, |p| matches!(p, EnvelopePayload::Welcome(_)));
    ws
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("ws send");
}

fn assert_recv(ws: &mut WebSocket<TcpStream>, pred: impl FnMut(&EnvelopePayload) -> bool) {
    assert!(recv_until(ws, Duration::from_secs(10), pred).is_some());
}

/// Fails when the hub does not close the session. Call it after the action that ends the session.
///
/// It answers no ping: pings that came before the close can wait in the socket, and the second answer
/// to a closed session fails with a broken pipe. The wait is shorter than the silence limit of the
/// hub, so a session that only stays silent does not count as closed.
fn assert_hub_closes(ws: &mut WebSocket<TcpStream>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match ws.read() {
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Ok(Message::Close(_)) | Err(_) => return,
            Ok(_) => {}
        }
    }
    panic!("the hub did not close the session");
}

fn recv_until(
    ws: &mut WebSocket<TcpStream>,
    timeout: Duration,
    mut pred: impl FnMut(&EnvelopePayload) -> bool,
) -> Option<EnvelopePayload> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("valid envelope").payload?;
                if let EnvelopePayload::Ping(p) = &payload {
                    send_payload(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn http_rejection_code(addr: SocketAddr, req: tungstenite::http::Request<()>) -> Option<u16> {
    match client_with_config(req, TcpStream::connect(addr).expect("tcp"), None) {
        Err(HandshakeError::Failure(tungstenite::Error::Http(r))) => Some(r.status().as_u16()),
        _ => None,
    }
}

fn make_input(dev: &str, seq: u64, ttl_ms: u32, payload: ClientInputPayload) -> ClientInput {
    ClientInput {
        device_id: dev.into(),
        input_seq: seq,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms,
        payload: Some(payload),
        ..ClientInput::default()
    }
}

#[test]
fn pairing_code_redemption_hashing_rate_limit_and_live_revocation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub.sqlite");
    let hub = start_hub(&fast_hub_config(db_path.clone())).expect("start hub");
    let (full_tok, pair) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, HubError>((
                s.issue_device("dev-full", "Full Viewer", DeviceRole::Full, "", now)?
                    .bearer_token,
                s.create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, now)?,
            ))
        })
        .expect("setup auth");

    let url = format!("ws://{}/sync", hub.local_addr());
    let req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-approve", "Approver").expect("pair req");
    let (mut ws_apr, resp) = ws_handshake(hub.local_addr(), req, "redeem");
    let tok_hdr = resp.headers().get(DEVICE_TOKEN_HEADER).expect("token header");
    let issued_tok = tok_hdr.to_str().expect("utf8").to_string();
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-approve".into(),
        role: DeviceRole::ViewAndApprove as i32,
        ..Default::default()
    };
    send_payload(&mut ws_apr, EnvelopePayload::Hello(hello));
    assert_recv(&mut ws_apr, |p| matches!(p, EnvelopePayload::Welcome(_)));

    let dup_req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-dup", "Dup").expect("dup req");
    assert_eq!(http_rejection_code(hub.local_addr(), dup_req), Some(401));

    let (raw_db, code_b) = (
        std::fs::read(&db_path).expect("read sqlite"),
        pair.pairing_code.as_bytes(),
    );
    assert!(!raw_db.windows(issued_tok.len()).any(|w| w == issued_tok.as_bytes()));
    assert!(!raw_db.windows(code_b.len()).any(|w| w == code_b));
    let conn = Connection::open(&db_path).expect("open sqlite");
    let sql = "SELECT length(token_sha256) FROM devices WHERE device_id = 'dev-approve'";
    assert_eq!(conn.query_row(sql, [], |r| r.get::<_, i64>(0)).expect("sha256 len"), 32);

    let mut ws_full = connect_peer(hub.local_addr(), &full_tok, "dev-full", DeviceRole::Full, "");
    assert!(hub.revoke_device("dev-approve").expect("revoke"));
    let sub_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::SetSubscription(SetSubscription::default())),
    })
    .expect("encode");
    let _ = ws_apr.send(Message::Binary(sub_bytes.into()));
    assert_hub_closes(&mut ws_apr);

    let rev_req = build_bearer_ws_request(&url, &issued_tok).expect("revoked req");
    assert_eq!(http_rejection_code(hub.local_addr(), rev_req), Some(401));
    assert_recv(&mut ws_full, |p| matches!(p, EnvelopePayload::Ping(_)));

    for _ in 0..MAX_AUTH_FAILURES_PER_WINDOW {
        let bad = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("bad req");
        let _ = http_rejection_code(hub.local_addr(), bad);
    }
    let rl_req = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("rl req");
    assert_eq!(http_rejection_code(hub.local_addr(), rl_req), Some(429));

    let _ws_valid_after_cap = connect_peer(hub.local_addr(), &full_tok, "dev-full", DeviceRole::Full, "");
    let pair2 = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, unix_now_ms()))
        .expect("pair2");
    let pair2_req = build_pairing_ws_request(&url, &pair2.pairing_code, "dev-apr-2", "Approver 2").expect("pair2 req");
    let (_ws_pair2, resp2) =
        client_with_config(pair2_req, TcpStream::connect(hub.local_addr()).expect("tcp"), None).expect("pair2 ok");
    assert!(resp2.headers().contains_key(DEVICE_TOKEN_HEADER));
    let rl_again = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("rl req 2");
    assert_eq!(http_rejection_code(hub.local_addr(), rl_again), Some(429));
}

fn publish_prompt_panel(ws_node: &mut WebSocket<TcpStream>) {
    let ws = WorkspaceSummary {
        node_id: "node-a".into(),
        workspace_id: "ws-a".into(),
        name: "ws-a".into(),
        cwd: "/w".into(),
        ..Default::default()
    };
    let pn = PanelSummary {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
        workspace_id: "ws-a".into(),
        title: "pa-1".into(),
        kind: PanelKind::Claude as i32,
        attention: Attention::NeedsYou as i32,
        active_prompt_id: "prompt-7".into(),
        ..Default::default()
    };
    let msg = NodePublish {
        node_id: "node-a".into(),
        catalog_rev: 1,
        workspaces: vec![ws],
        panels: vec![pn],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
    };
    send_payload(ws_node, EnvelopePayload::NodePublish(msg));
}

fn issue(hub: &horizon_hub::HubHandle, id: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| s.issue_device(id, id, role, node, unix_now_ms()))
        .expect("issue")
        .bearer_token
        .to_string()
}

fn assert_status(ws: &mut WebSocket<TcpStream>, seq: u64, outcome: InputOutcome) {
    assert_recv(
        ws,
        |p| matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == seq && s.outcome == outcome as i32),
    );
}

#[test]
fn durable_input_dedup_role_enforcement_and_ttl_expiry_under_outage() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let tok_node = issue(&hub, "dev-node", DeviceRole::Full, "node-a");
    let tok_full = issue(&hub, "dev-full", DeviceRole::Full, "");
    let tok_apr = issue(&hub, "dev-apr", DeviceRole::ViewAndApprove, "");

    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-node", DeviceRole::Full, "node-a");
    publish_prompt_panel(&mut ws_node);
    let mut ws_apr = connect_peer(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove, "");

    let raw_in = make_input("dev-apr", 1, 5_000, ClientInputPayload::RawBytes(b"ls\n".to_vec()));
    send_payload(&mut ws_apr, EnvelopePayload::ClientInput(raw_in));
    assert_status(&mut ws_apr, 1, InputOutcome::RoleDenied);

    let _ = ws_node.get_ref().shutdown(Shutdown::Both);
    drop(ws_node);
    std::thread::sleep(Duration::from_millis(50));

    let approve_in = make_input(
        "dev-apr",
        2,
        5_000,
        ClientInputPayload::PromptAction(PromptAction::approve("prompt-7")),
    );
    send_payload(&mut ws_apr, EnvelopePayload::ClientInput(approve_in.clone()));
    send_payload(&mut ws_apr, EnvelopePayload::ClientInput(approve_in));
    assert_recv(
        &mut ws_apr,
        |p| matches!(p, EnvelopePayload::InputAck(a) if a.acked_input_seq == 2),
    );
    drop(ws_apr);

    let mut ws_node2 = connect_peer(hub.local_addr(), &tok_node, "dev-node", DeviceRole::Full, "node-a");
    assert_recv(
        &mut ws_node2,
        |p| matches!(p, EnvelopePayload::ClientInput(c) if c.device_id == "dev-apr" && c.input_seq == 2),
    );
    assert!(
        recv_until(&mut ws_node2, Duration::from_millis(80), |p| matches!(
            p,
            EnvelopePayload::ClientInput(_)
        ))
        .is_none()
    );
    let delivered = InputStatus {
        device_id: "dev-apr".into(),
        input_seq: 2,
        outcome: InputOutcome::Delivered as i32,
        detail: String::new(),
    };
    send_payload(&mut ws_node2, EnvelopePayload::InputStatus(delivered));

    let mut ws_apr2 = connect_peer(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove, "");
    assert_status(&mut ws_apr2, 2, InputOutcome::Delivered);

    let _ = ws_node2.get_ref().shutdown(Shutdown::Both);
    drop(ws_node2);
    verify_ttl_expiry_never_delivers_late(hub.local_addr(), &tok_full, &tok_node);
}

fn verify_ttl_expiry_never_delivers_late(addr: SocketAddr, tok_full: &str, tok_node: &str) {
    std::thread::sleep(Duration::from_millis(50));
    let mut ws_full = connect_peer(addr, tok_full, "dev-full", DeviceRole::Full, "");
    let late_in = make_input("dev-full", 1, 80, ClientInputPayload::RawBytes(b"late\n".to_vec()));
    send_payload(&mut ws_full, EnvelopePayload::ClientInput(late_in));
    assert_status(&mut ws_full, 1, InputOutcome::Expired);

    let mut ws_node3 = connect_peer(addr, tok_node, "dev-node", DeviceRole::Full, "node-a");
    assert!(
        recv_until(&mut ws_node3, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::ClientInput(_)
        ))
        .is_none()
    );
}

#[test]
fn cli_open_preserves_presence_epoch_restart_delivers_lines_and_cursors_stay_bounded() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub.sqlite");
    let mut cfg = fast_hub_config(db_path.clone());
    cfg.flush_interval = Duration::from_millis(5);
    let hub = start_hub(&cfg).expect("start hub");
    let tok_node = issue(&hub, "dev-node", DeviceRole::Full, "node-a");
    let tok_apr = issue(&hub, "dev-apr", DeviceRole::ViewAndApprove, "");

    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-node", DeviceRole::Full, "node-a");
    publish_prompt_panel(&mut ws_node);
    assert_recv(
        &mut ws_node,
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if !b.panels.is_empty()),
    );

    let mut cli_store = HubStore::open(&db_path).expect("cli store open");
    let _ = cli_store
        .create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, unix_now_ms())
        .expect("cli code");
    assert_eq!(cli_store.list_devices().expect("cli list").len(), 2);
    drop(cli_store);
    let summary = hub.with_store(|s| s.board_summary()).expect("summary");
    assert!(summary.nodes.iter().any(|n| n.node_id == "node-a" && n.online));

    verify_epoch_restart_and_cursor_bounds(&hub, &mut ws_node, &tok_apr);
}

fn make_batch(panel_id: &str, epoch: u64, base_line_no: u64, lines: Vec<String>) -> LineLogBatch {
    LineLogBatch {
        node_id: "node-a".into(),
        panel_id: panel_id.into(),
        epoch,
        base_line_no,
        start_line_no: base_line_no,
        lines,
    }
}

fn cursor_for(panel_id: String, epoch: u64) -> PanelSyncCursor {
    PanelSyncCursor {
        node_id: "node-a".into(),
        panel_id,
        epoch,
        ..Default::default()
    }
}

fn verify_epoch_restart_and_cursor_bounds(
    hub: &horizon_hub::HubHandle,
    ws_node: &mut WebSocket<TcpStream>,
    tok_apr: &str,
) {
    let e1 = make_batch("pa-1", 1, 4_998, vec!["e1-a".into(), "e1-b".into()]);
    send_payload(ws_node, EnvelopePayload::LineLogBatch(e1));
    send_payload(ws_node, EnvelopePayload::ScreenSnapshot(test_screen(1, 5, "e1")));
    let mut ws_apr = connect_peer(hub.local_addr(), tok_apr, "dev-apr", DeviceRole::ViewAndApprove, "");
    let vis = vec![PanelRef {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
    }];
    send_payload(
        &mut ws_apr,
        EnvelopePayload::SetSubscription(SetSubscription {
            visible_panels: vis,
            cursors: vec![],
        }),
    );
    let mut mirror = PanelMirrorState::with_retention("node-a", "pa-1", RetentionPolicy::new(25, 16_384));
    drain_mirror_until(&mut ws_apr, &mut mirror, 1, 5_000, 5);

    let e2_lines: Vec<String> = (0..10).map(|i| format!("e2-{i}")).collect();
    send_payload(ws_node, EnvelopePayload::ScreenSnapshot(test_screen(2, 1, "e2")));
    send_payload(
        ws_node,
        EnvelopePayload::LineLogBatch(make_batch("pa-1", 2, 0, e2_lines.clone())),
    );
    assert_recv(
        ws_node,
        |p| matches!(p, EnvelopePayload::PanelSyncRequest(r) if r.cursors.iter().any(|c| c.epoch == 2 && c.acked_line_no == 10)),
    );
    drain_mirror_until(&mut ws_apr, &mut mirror, 2, 10, 1);
    assert_eq!(mirror.scrollback().iter().cloned().collect::<Vec<_>>(), e2_lines);
    assert_cursor_bounds_enforced(hub, ws_node, &mut ws_apr);
}

fn assert_cursor_bounds_enforced(
    hub: &horizon_hub::HubHandle,
    ws_node: &mut WebSocket<TcpStream>,
    ws_apr: &mut WebSocket<TcpStream>,
) {
    for round in 0..5u32 {
        let cursors = (0..50u32).map(|i| cursor_for(format!("fake-{round}-{i}"), 1)).collect();
        send_payload(ws_apr, EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }));
    }
    let _ = recv_until(ws_apr, Duration::from_millis(60), |_| false);
    assert_eq!(hub.tracked_cursor_count(), 1);

    let total = MAX_SUBSCRIBED_PANELS + 16;
    let mk_ws = |w: &str| WorkspaceSummary {
        node_id: "node-a".into(),
        workspace_id: w.into(),
        name: w.into(),
        ..Default::default()
    };
    let mk_pn = |i: usize| PanelSummary {
        node_id: "node-a".into(),
        panel_id: format!("p-{i}"),
        workspace_id: if i < MAX_SUBSCRIBED_PANELS { "ws-a" } else { "ws-b" }.into(),
        title: format!("p-{i}"),
        ..Default::default()
    };
    let pub_many = NodePublish {
        node_id: "node-a".into(),
        catalog_rev: 2,
        workspaces: vec![mk_ws("ws-a"), mk_ws("ws-b")],
        panels: (0..total).map(mk_pn).collect(),
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
    };
    send_payload(ws_node, EnvelopePayload::NodePublish(pub_many));
    assert_recv(
        ws_apr,
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if b.panels.len() == total),
    );
    for i in 0..total {
        send_payload(
            ws_node,
            EnvelopePayload::LineLogBatch(make_batch(&format!("p-{i}"), 1, 0, vec![format!("ok-{i}")])),
        );
    }
    let cursors = (0..total).map(|i| cursor_for(format!("p-{i}"), 0)).collect();
    send_payload(ws_apr, EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }));
    let (mut seen, deadline) = (
        std::collections::HashSet::new(),
        Instant::now() + Duration::from_secs(2),
    );
    while Instant::now() < deadline && seen.len() < total {
        if let Some(EnvelopePayload::LineLogBatch(b)) = recv_until(ws_apr, Duration::from_millis(80), |p| {
            matches!(p, EnvelopePayload::LineLogBatch(_))
        }) {
            seen.insert((b.panel_id, b.lines));
        }
    }
    assert_eq!((seen.len(), hub.tracked_cursor_count()), (total, total + 1));
    send_payload(
        ws_apr,
        EnvelopePayload::Ping(Ping {
            seq: 77,
            sent_at_ms: 1,
            node_health: None,
        }),
    );
    assert_recv(ws_apr, |p| matches!(p, EnvelopePayload::Pong(pong) if pong.seq == 77));
}

fn test_screen(epoch: u64, screen_rev: u64, line: &str) -> ScreenSnapshot {
    ScreenSnapshot {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
        epoch,
        screen_rev,
        rows: 24,
        cols: 80,
        cursor_visible: true,
        lines: vec![line.into()],
        ..Default::default()
    }
}

fn drain_mirror_until(ws: &mut WebSocket<TcpStream>, mirror: &mut PanelMirrorState, epoch: u64, tail: u64, rev: u64) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline
        && (mirror.epoch() < epoch || mirror.tail_line_no() < tail || mirror.known_screen_rev() < rev)
    {
        if let Some(p) = recv_until(ws, Duration::from_millis(60), |_| true) {
            match p {
                EnvelopePayload::LineLogBatch(b) => {
                    let _ = mirror.apply_line_log_batch(&b);
                }
                EnvelopePayload::ScreenSnapshot(s) => {
                    let _ = mirror.apply_screen_snapshot(&s);
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        (mirror.epoch(), mirror.tail_line_no(), mirror.known_screen_rev()),
        (epoch, tail, rev)
    );
}

#[test]
fn pairing_code_binds_requested_node_id_and_allows_dual_sessions_with_isolation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let pair_full = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 60_000, unix_now_ms()))
        .expect("pair full");
    let req = build_pairing_ws_request_with_node(&url, &pair_full.pairing_code, "dev-dual", "Dual Box", "dual-node")
        .expect("pair req");
    let (mut subscriber_ws, resp) = ws_handshake(hub.local_addr(), req, "redeem dual");
    let dual_tok = resp
        .headers()
        .get(DEVICE_TOKEN_HEADER)
        .expect("token header")
        .to_str()
        .expect("utf8")
        .to_string();

    let hello_sub = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-dual".into(),
        display_name: "Dual Box".into(),
        role: DeviceRole::Full as i32,
        ..Default::default()
    };
    send_payload(&mut subscriber_ws, EnvelopePayload::Hello(hello_sub));
    assert_recv(
        &mut subscriber_ws,
        |p| matches!(p, EnvelopePayload::Welcome(w) if w.capabilities.iter().any(|c| c == CAPABILITY_NODE_PUBLISH_GRANT_V1)),
    );
    assert_legacy_full_welcome_has_no_publish_grant(&hub, &url);

    // Same bearer token and device_id can concurrently open the publisher session for dual-node.
    let mut publisher_ws = connect_peer(hub.local_addr(), &dual_tok, "dev-dual", DeviceRole::Full, "dual-node");
    let pub_msg = NodePublish {
        node_id: "dual-node".into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            node_id: "dual-node".into(),
            workspace_id: "ws-d".into(),
            name: "Dual".into(),
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: "dual-node".into(),
            panel_id: "pd-1".into(),
            workspace_id: "ws-d".into(),
            title: "pd-1".into(),
            ..Default::default()
        }],
        machines: Vec::new(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
    };
    send_payload(&mut publisher_ws, EnvelopePayload::NodePublish(pub_msg));
    assert_recv(
        &mut subscriber_ws,
        |p| matches!(p, EnvelopePayload::BoardSummary(b) if b.nodes.iter().any(|n| n.node_id == "dual-node" && n.online)),
    );

    // Spoofing another node_id with dev-dual's token is rejected with identity_mismatch.
    let spoof_req = build_bearer_ws_request(&url, &dual_tok).expect("spoof req");
    let (mut ws_spoof, _) = ws_handshake(hub.local_addr(), spoof_req, "ws");
    let bad_hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-dual".into(),
        role: DeviceRole::Full as i32,
        node_id: "other-node".into(),
        ..Default::default()
    };
    send_payload(&mut ws_spoof, EnvelopePayload::Hello(bad_hello));
    assert_recv(
        &mut ws_spoof,
        |p| matches!(p, EnvelopePayload::Error(e) if e.fatal && e.code == "identity_mismatch"),
    );

    let mut reconnected_sub = verify_dual_session_status_delivery(&hub, subscriber_ws, &mut publisher_ws, &dual_tok);
    verify_pairing_node_id_conflicts_and_revocation(&hub, &url, &mut publisher_ws, &mut reconnected_sub);
}

fn assert_legacy_full_welcome_has_no_publish_grant(hub: &horizon_hub::HubHandle, url: &str) {
    let legacy_tok = issue(hub, "dev-legacy-full", DeviceRole::Full, "");
    let legacy_req = build_bearer_ws_request(url, &legacy_tok).expect("legacy req");
    let (mut legacy_ws, _) = ws_handshake(hub.local_addr(), legacy_req, "ws");
    let legacy_hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-legacy-full".into(),
        role: DeviceRole::Full as i32,
        ..Default::default()
    };
    send_payload(&mut legacy_ws, EnvelopePayload::Hello(legacy_hello));
    assert_recv(
        &mut legacy_ws,
        |p| matches!(p, EnvelopePayload::Welcome(w) if !w.capabilities.iter().any(|c| c == CAPABILITY_NODE_PUBLISH_GRANT_V1)),
    );
}

fn verify_dual_session_status_delivery(
    hub: &horizon_hub::HubHandle,
    mut subscriber_ws: WebSocket<TcpStream>,
    publisher_ws: &mut WebSocket<TcpStream>,
    dual_tok: &str,
) -> WebSocket<TcpStream> {
    let tok_target = issue(hub, "dev-target", DeviceRole::Full, "node-a");
    let mut ws_target = connect_peer(hub.local_addr(), &tok_target, "dev-target", DeviceRole::Full, "node-a");
    publish_prompt_panel(&mut ws_target);
    let inp = make_input("dev-dual", 1, 5_000, ClientInputPayload::RawBytes(b"hi\n".to_vec()));
    send_payload(&mut subscriber_ws, EnvelopePayload::ClientInput(inp));
    assert_recv(
        &mut ws_target,
        |p| matches!(p, EnvelopePayload::ClientInput(c) if c.device_id == "dev-dual" && c.input_seq == 1),
    );
    let _ = subscriber_ws.get_ref().shutdown(Shutdown::Both);
    drop(subscriber_ws);
    std::thread::sleep(Duration::from_millis(50));

    let delivered = InputStatus {
        device_id: "dev-dual".into(),
        input_seq: 1,
        outcome: InputOutcome::Delivered as i32,
        detail: String::new(),
    };
    send_payload(&mut ws_target, EnvelopePayload::InputStatus(delivered));
    assert!(
        recv_until(publisher_ws, Duration::from_millis(80), |p| matches!(
            p,
            EnvelopePayload::InputStatus(_)
        ))
        .is_none()
    );
    let mut expired = make_input("dev-dual", 2, 1, ClientInputPayload::RawBytes(b"x".to_vec()));
    expired.created_at_ms = 1;
    send_payload(publisher_ws, EnvelopePayload::ClientInput(expired));
    assert_status(publisher_ws, 2, InputOutcome::Expired);
    let mut reconnected_sub = connect_peer(hub.local_addr(), dual_tok, "dev-dual", DeviceRole::Full, "");
    assert_status(&mut reconnected_sub, 1, InputOutcome::Delivered);
    assert_status(&mut reconnected_sub, 2, InputOutcome::Expired);
    reconnected_sub
}

fn verify_pairing_node_id_conflicts_and_revocation(
    hub: &horizon_hub::HubHandle,
    url: &str,
    publisher_ws: &mut WebSocket<TcpStream>,
    reconnected_sub: &mut WebSocket<TcpStream>,
) {
    // Conflicting X-Horizon-Node-Id is rejected without consuming the pairing code.
    let pair_other = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 60_000, unix_now_ms()))
        .expect("pair other");
    let conflict_req =
        build_pairing_ws_request_with_node(url, &pair_other.pairing_code, "dev-stealer", "Stealer", "dual-node")
            .expect("conflict req");
    assert_eq!(http_rejection_code(hub.local_addr(), conflict_req), Some(401));
    let free_req =
        build_pairing_ws_request_with_node(url, &pair_other.pairing_code, "dev-stealer", "Stealer", "free-node")
            .expect("free req");
    let (_ws_free, free_resp) =
        client_with_config(free_req, TcpStream::connect(hub.local_addr()).expect("tcp"), None).expect("free ok");
    assert!(free_resp.headers().contains_key(DEVICE_TOKEN_HEADER));

    // Pre-bound pairing code rejects mismatched X-Horizon-Node-Id and accepts matching one.
    let pair_fixed = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "fixed-node", 60_000, unix_now_ms()))
        .expect("pair fixed");
    let wrong_req =
        build_pairing_ws_request_with_node(url, &pair_fixed.pairing_code, "dev-fixed", "Fixed", "wrong-node")
            .expect("wrong req");
    assert_eq!(http_rejection_code(hub.local_addr(), wrong_req), Some(401));
    let match_req =
        build_pairing_ws_request_with_node(url, &pair_fixed.pairing_code, "dev-fixed", "Fixed", "fixed-node")
            .expect("match req");
    let (_ws_fixed, fixed_resp) =
        client_with_config(match_req, TcpStream::connect(hub.local_addr()).expect("tcp"), None).expect("fixed ok");
    assert!(fixed_resp.headers().contains_key(DEVICE_TOKEN_HEADER));

    // ViewAndApprove pairing code rejects non-empty X-Horizon-Node-Id.
    let pair_view = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, unix_now_ms()))
        .expect("pair view");
    let view_node_req =
        build_pairing_ws_request_with_node(url, &pair_view.pairing_code, "dev-view-bad", "Viewer", "view-node")
            .expect("view req");
    assert_eq!(http_rejection_code(hub.local_addr(), view_node_req), Some(401));

    // Revoking dev-dual disconnects both its publisher and subscriber sessions.
    assert!(hub.revoke_device("dev-dual").expect("revoke"));
    assert_hub_closes(publisher_ws);
    assert_hub_closes(reconnected_sub);
}

#[test]
fn sync_probe_answers_without_leaking_secrets_or_penalizing_auth_limiter() {
    use std::io::{Read, Write};

    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let addr = hub.local_addr();
    let (tok, pair) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            let d = s.issue_device("dev-secret-id", "Owner", DeviceRole::Full, "node-home", now)?;
            let c = s.create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, now)?;
            Ok::<_, HubError>((d.bearer_token, c))
        })
        .expect("issue auth");

    let send_probe = |target: SocketAddr| -> String {
        let mut s = TcpStream::connect(target).expect("probe connect");
        s.set_read_timeout(Some(Duration::from_secs(1))).expect("read to");
        s.write_all(b"GET /sync/probe HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("write probe");
        let mut out = String::new();
        s.read_to_string(&mut out).expect("read probe");
        out
    };

    let initial = send_probe(addr);
    assert!(initial.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(
        initial.ends_with(r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Horizon Home","node_id":""}"#)
    );

    let url = format!("ws://{addr}/sync");
    let req = build_bearer_ws_request(&url, &tok).expect("bearer");
    let (mut ws_node, _) = ws_handshake(addr, req, "ws");
    send_payload(
        &mut ws_node,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-secret-id".into(),
            display_name: "Studio Workstation".into(),
            role: DeviceRole::Full as i32,
            node_id: "node-home".into(),
            ..Default::default()
        }),
    );
    assert_recv(&mut ws_node, |p| matches!(p, EnvelopePayload::Welcome(_)));
    send_payload(
        &mut ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-home".into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: "node-home".into(),
                workspace_id: "ws-secret".into(),
                name: "PrivateWorkspaceName".into(),
                ..Default::default()
            }],
            panels: vec![PanelSummary {
                node_id: "node-home".into(),
                panel_id: "pn-secret".into(),
                workspace_id: "ws-secret".into(),
                name: "PrivatePanelTitle".into(),
                kind: PanelKind::Shell as i32,
                ..Default::default()
            }],
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
        }),
    );
    std::thread::sleep(Duration::from_millis(40));

    for _ in 0..50 {
        let resp = send_probe(addr);
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp.ends_with(
            r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Studio Workstation","node_id":"node-home"}"#
        ));
        assert!(!resp.contains(hub.store_id()));
        assert!(!resp.contains("dev-secret-id"));
        assert!(!resp.contains("PrivateWorkspaceName"));
        assert!(!resp.contains("PrivatePanelTitle"));
        assert!(!resp.contains(tok.as_str()));
        assert!(!resp.contains(pair.pairing_code.as_str()));
    }

    // 50 probes recorded zero failures in AuthRateLimiter and left pairing_codes untouched.
    let bad = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("bad");
    assert_eq!(http_rejection_code(addr, bad), Some(401));
    let pair_req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-after-probe", "Viewer").expect("pair");
    let (_ws_paired, pair_resp) =
        client_with_config(pair_req, TcpStream::connect(addr).expect("tcp"), None).expect("redeem after probes");
    assert!(pair_resp.headers().contains_key(DEVICE_TOKEN_HEADER));

    let hub_named = start_hub(&fast_hub_config(tmp.path().join("hub-named.sqlite")).with_home_name("  North\tHome\n"))
        .expect("named hub");
    let named_resp = send_probe(hub_named.local_addr());
    assert!(
        named_resp.ends_with(r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"North Home","node_id":""}"#)
    );
}

#[test]
fn multi_address_binding_device_presence_and_atomic_pairing_code_cancellation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("multi-hub.sqlite");
    let second_ip: std::net::IpAddr = if std::net::TcpListener::bind("127.0.0.2:0").is_ok() {
        "127.0.0.2".parse().expect("v4")
    } else {
        "::1".parse().expect("v6")
    };
    let mut cfg = HubConfig::with_bind_addrs(
        vec!["127.0.0.1:0".parse().expect("loopback"), SocketAddr::new(second_ip, 0)],
        db_path,
    );
    cfg.ping_interval = Duration::from_millis(80);
    cfg.silence_timeout = Duration::from_secs(25);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(25);

    let hub = start_hub(&cfg).expect("start multi-bind hub");
    assert_eq!(hub.local_addrs().len(), 2);
    assert_eq!(hub.local_addr(), hub.local_addrs()[0]);
    assert_eq!(hub.local_addrs()[0].port(), hub.local_addrs()[1].port());
    assert_eq!(hub.local_addrs()[1].ip(), second_ip);

    let code_first = hub
        .create_pairing_code(DeviceRole::ViewAndApprove, "", 0, true)
        .expect("first code");
    let code_second = hub
        .create_pairing_code(DeviceRole::Full, "", 0, true)
        .expect("second code cancels first");

    let second_addr = hub.local_addrs()[1];
    let second_url = format!("ws://{second_addr}/sync");
    let cancelled_req = build_pairing_ws_request(&second_url, &code_first.pairing_code, "dev-cancelled", "Cancelled")
        .expect("cancelled req");
    assert_eq!(http_rejection_code(second_addr, cancelled_req), Some(401));

    let valid_req =
        build_pairing_ws_request(&second_url, &code_second.pairing_code, "dev-away", "Away Phone").expect("valid req");
    let (mut ws_away, resp) = ws_handshake(second_addr, valid_req, "redeem on second addr");
    let away_tok = resp
        .headers()
        .get(DEVICE_TOKEN_HEADER)
        .expect("token")
        .to_str()
        .expect("utf8")
        .to_string();
    send_payload(
        &mut ws_away,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-away".into(),
            display_name: "Away Phone".into(),
            role: DeviceRole::Full as i32,
            ..Default::default()
        }),
    );
    assert_recv(&mut ws_away, |p| matches!(p, EnvelopePayload::Welcome(_)));

    let live = hub.devices().expect("devices while online");
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].device_id, "dev-away");
    assert_eq!(live[0].role, DeviceRole::Full);
    assert!(live[0].online);
    let seen_connect = live[0].last_seen_ms;
    assert!(seen_connect > 0);

    std::thread::sleep(Duration::from_millis(10));
    send_payload(
        &mut ws_away,
        EnvelopePayload::Ping(Ping {
            seq: 1,
            sent_at_ms: unix_now_ms(),
            node_health: None,
        }),
    );
    assert_recv(&mut ws_away, |p| matches!(p, EnvelopePayload::Pong(_)));
    let seen_hb = hub.devices().expect("devices after heartbeat")[0].last_seen_ms;
    assert!(seen_hb >= seen_connect);

    let _ = ws_away.close(None);
    let _ = ws_away.get_ref().shutdown(Shutdown::Both);
    drop(ws_away);
    let deadline = Instant::now() + Duration::from_secs(2);
    while hub.devices().expect("devices").iter().any(|d| d.online) {
        assert!(Instant::now() < deadline, "timed out waiting for offline transition");
        std::thread::sleep(Duration::from_millis(15));
    }
    let offline = hub.devices().expect("devices while offline");
    assert_eq!(offline.len(), 1);
    assert!(!offline[0].online);
    assert!(offline[0].last_seen_ms >= seen_hb);

    let mut ws_reconn = connect_peer(hub.local_addr(), &away_tok, "dev-away", DeviceRole::Full, "");
    assert!(hub.devices().expect("reconnected")[0].online);
    assert!(hub.revoke_device("dev-away").expect("revoke"));
    assert!(hub.devices().expect("after revoke").is_empty());
    assert_hub_closes(&mut ws_reconn);
}

#[test]
fn nonblocking_listeners_serve_probe_and_websocket_and_stop_within_timeout_budget() {
    use std::io::{Read, Write};

    let tmp = tempfile::tempdir().expect("tempdir");
    let second_ip: std::net::IpAddr = if std::net::TcpListener::bind("127.0.0.2:0").is_ok() {
        "127.0.0.2".parse().expect("v4")
    } else {
        "::1".parse().expect("v6")
    };
    let mut cfg = HubConfig::with_bind_addrs(
        vec!["127.0.0.1:0".parse().expect("loopback"), SocketAddr::new(second_ip, 0)],
        tmp.path().join("nb-stop.sqlite"),
    )
    .with_home_name("Fjord Home");
    cfg.ping_interval = Duration::from_millis(80);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_secs(3);
    cfg.flush_interval = Duration::from_millis(25);

    let hub = start_hub(&cfg).expect("start hub");
    let second_addr = hub.local_addrs()[1];

    let mut probe_tcp = TcpStream::connect(second_addr).expect("probe connect");
    probe_tcp
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("probe read timeout");
    probe_tcp
        .write_all(b"GET /sync/probe HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .expect("probe write");
    let mut probe_out = String::new();
    probe_tcp.read_to_string(&mut probe_out).expect("probe read");
    assert!(
        probe_out.ends_with(r#"{"horizon_sync_probe":1,"protocol_version":2,"home_name":"Fjord Home","node_id":""}"#)
    );

    let tok = issue(&hub, "dev-nb", DeviceRole::ViewAndApprove, "");
    let mut ws = connect_peer(second_addr, &tok, "dev-nb", DeviceRole::ViewAndApprove, "");
    send_payload(
        &mut ws,
        EnvelopePayload::Ping(Ping {
            seq: 9,
            sent_at_ms: 1,
            node_health: None,
        }),
    );
    assert_recv(&mut ws, |p| matches!(p, EnvelopePayload::Pong(pong) if pong.seq == 9));

    let stop_started = Instant::now();
    assert!(hub.stop_with_timeout(Duration::from_millis(400)));
    assert!(stop_started.elapsed() < Duration::from_millis(400));
    drop(ws);

    // Even when a stalled pre-upgrade socket holds hello_timeout (3s), stop_with_timeout joins
    // all non-blocking accept threads immediately and honors the caller's short timeout budget.
    let mut stalled_cfg = fast_hub_config(tmp.path().join("nb-stalled.sqlite"));
    stalled_cfg.hello_timeout = Duration::from_secs(3);
    let stalled_hub = start_hub(&stalled_cfg).expect("start stalled hub");
    let stalled_client = TcpStream::connect(stalled_hub.local_addr()).expect("stalled connect");
    std::thread::sleep(Duration::from_millis(30));

    let budget_started = Instant::now();
    assert!(!stalled_hub.stop_with_timeout(Duration::from_millis(80)));
    assert!(budget_started.elapsed() < Duration::from_millis(500));
    let _ = stalled_client.shutdown(Shutdown::Both);
    drop(stalled_client);
    assert!(stalled_hub.stop_with_timeout(Duration::from_millis(500)));
}

#[test]
fn sync_desktop_code_rejects_publishers_and_raw_input_with_a_full_viewer() {
    let dir = tempfile::tempdir().expect("private store");
    let mut config = fast_hub_config(dir.path().join("desktop.sqlite"));
    config.desktop_node = Some("desktop".into());
    let hub = start_hub(&config).expect("hub");
    let addr = hub.local_addr();
    let url = format!("ws://{addr}/sync");
    let code = hub
        .create_pairing_code(DeviceRole::Full, "", 60_000, true)
        .expect("code");
    let publisher = build_pairing_ws_request_with_node(&url, &code.pairing_code, "mobile", "Viewer", "unexpected")
        .expect("publisher request");
    assert_eq!(http_rejection_code(addr, publisher), Some(401));
    let reserved = build_pairing_ws_request(&url, &code.pairing_code, horizon_hub::HOME_LOCAL_DEVICE_ID, "Viewer")
        .expect("reserved identity");
    assert_eq!(http_rejection_code(addr, reserved), Some(401));
    let viewer = build_pairing_ws_request(&url, &code.pairing_code, "mobile", "Viewer").expect("viewer request");
    let (mut client, _) = ws_handshake(addr, viewer, "pair a viewer with the same code");
    send_payload(
        &mut client,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "mobile".into(),
            display_name: "Viewer".into(),
            role: DeviceRole::Full as i32,
            ..Default::default()
        }),
    );
    assert_recv(&mut client, |p| {
        matches!(p, EnvelopePayload::Welcome(w)
        if w.capabilities.iter().any(|c| c == horizon_sync_protocol::CAPABILITY_DEVICE_FRAMES_V1)
        && !w.capabilities.iter().any(|c| c == horizon_sync_protocol::CAPABILITY_BOARD_ACTIONS_V1))
    });
    let mut input = make_input(
        "mobile",
        1,
        2000,
        ClientInputPayload::RawBytes(b"not a device action".to_vec()),
    );
    input.target_node_id = "desktop".into();
    input.target_panel_id = horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID.into();
    send_payload(&mut client, EnvelopePayload::ClientInput(input));
    assert_hub_closes(&mut client);
    hub.stop();
}
