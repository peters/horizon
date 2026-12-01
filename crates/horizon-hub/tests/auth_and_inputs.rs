use std::io::ErrorKind;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{
    DEVICE_TOKEN_HEADER, HubConfig, HubError, HubStore, MAX_AUTH_FAILURES_PER_WINDOW, build_bearer_ws_request,
    build_pairing_ws_request, start_hub, unix_now_ms, ws_transport_config,
};
use horizon_sync_protocol::{
    Attention, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, InputStatus,
    LineLogBatch, MAX_SUBSCRIBED_PANELS, NodePublish, PROTOCOL_VERSION, PanelKind, PanelMirrorState, PanelRef,
    PanelSummary, PanelSyncCursor, PanelSyncRequest, Ping, Pong, PromptAction, RetentionPolicy, ScreenSnapshot,
    SetSubscription, SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
};
use rusqlite::Connection;
use tungstenite::client::client_with_config;
use tungstenite::{HandshakeError, Message, WebSocket};

fn fast_hub_config(db_path: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_millis(45);
    cfg.silence_timeout = Duration::from_millis(180);
    cfg.hello_timeout = Duration::from_millis(1_000);
    cfg.flush_interval = Duration::from_millis(30);
    cfg.retention = RetentionPolicy::new(25, 16_384);
    cfg
}

fn connect_peer(addr: SocketAddr, token: &str, id: &str, role: DeviceRole, node_id: &str) -> WebSocket<TcpStream> {
    let stream = TcpStream::connect(addr).expect("connect tcp");
    stream.set_nodelay(true).expect("nodelay");
    stream
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("bearer req");
    let (mut ws, _) = client_with_config(req, stream, Some(ws_transport_config())).expect("ws handshake");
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
    assert!(recv_until(ws, Duration::from_secs(2), pred).is_some());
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

    let stream = TcpStream::connect(hub.local_addr()).expect("tcp");
    stream.set_read_timeout(Some(Duration::from_millis(40))).expect("to");
    let url = format!("ws://{}/sync", hub.local_addr());
    let req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-approve", "Approver").expect("pair req");
    let (mut ws_apr, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect("redeem");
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
    std::thread::sleep(Duration::from_millis(60));
    send_payload(
        &mut ws_apr,
        EnvelopePayload::SetSubscription(SetSubscription::default()),
    );
    assert!(recv_until(&mut ws_apr, Duration::from_millis(300), |_| false).is_none());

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
    send_payload(ws_apr, EnvelopePayload::Ping(Ping { seq: 77, sent_at_ms: 1 }));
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
