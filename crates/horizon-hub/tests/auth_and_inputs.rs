use std::io::ErrorKind;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{
    DEVICE_TOKEN_HEADER, HubConfig, HubError, MAX_AUTH_FAILURES_PER_WINDOW, build_bearer_ws_request,
    build_pairing_ws_request, start_hub, unix_now_ms, ws_transport_config,
};
use horizon_sync_protocol::{
    Attention, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, InputOutcome, InputStatus,
    NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, Pong, PromptAction, RetentionPolicy, SetSubscription,
    SyncEnvelope, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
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
    assert!(
        recv_until(&mut ws, Duration::from_secs(2), |p| matches!(
            p,
            EnvelopePayload::Welcome(_)
        ))
        .is_some()
    );
    ws
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("ws send");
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
                    let pong = encode_envelope(&SyncEnvelope {
                        payload: Some(EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                        })),
                    })
                    .expect("pong");
                    let _ = ws.send(Message::Binary(pong.into()));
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
    stream
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("timeout");
    let url = format!("ws://{}/sync", hub.local_addr());
    let req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-approve", "Approver").expect("pair req");
    let (mut ws_apr, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect("redeem");
    let issued_tok = resp
        .headers()
        .get(DEVICE_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .expect("token header")
        .to_string();
    send_payload(
        &mut ws_apr,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-approve".into(),
            role: DeviceRole::ViewAndApprove as i32,
            ..Default::default()
        }),
    );
    assert!(
        recv_until(&mut ws_apr, Duration::from_secs(1), |p| matches!(
            p,
            EnvelopePayload::Welcome(_)
        ))
        .is_some()
    );

    let dup_req = build_pairing_ws_request(&url, &pair.pairing_code, "dev-dup", "Dup").expect("dup req");
    assert_eq!(http_rejection_code(hub.local_addr(), dup_req), Some(401));

    let raw_db = std::fs::read(&db_path).expect("read sqlite file");
    assert!(!raw_db.windows(issued_tok.len()).any(|w| w == issued_tok.as_bytes()));
    assert!(
        !raw_db
            .windows(pair.pairing_code.len())
            .any(|w| w == pair.pairing_code.as_bytes())
    );
    let conn = Connection::open(&db_path).expect("open sqlite");
    let hash_len: i64 = conn
        .query_row(
            "SELECT length(token_sha256) FROM devices WHERE device_id = 'dev-approve'",
            [],
            |r| r.get(0),
        )
        .expect("sha256 len");
    assert_eq!(hash_len, 32);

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
    assert!(
        recv_until(&mut ws_full, Duration::from_millis(200), |p| matches!(
            p,
            EnvelopePayload::Ping(_)
        ))
        .is_some()
    );

    for _ in 0..MAX_AUTH_FAILURES_PER_WINDOW {
        let bad = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("bad req");
        let _ = http_rejection_code(hub.local_addr(), bad);
    }
    let rl_req = build_bearer_ws_request(&url, "00000000000000000000000000000000").expect("rl req");
    assert_eq!(http_rejection_code(hub.local_addr(), rl_req), Some(429));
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
    send_payload(
        ws_node,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-a".into(),
            catalog_rev: 1,
            workspaces: vec![ws],
            panels: vec![pn],
        }),
    );
}

#[test]
fn durable_input_dedup_role_enforcement_and_ttl_expiry_under_outage() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub.sqlite"))).expect("start hub");
    let (tok_node, tok_full, tok_apr) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, HubError>((
                s.issue_device("dev-node", "Node A", DeviceRole::Full, "node-a", now)?
                    .bearer_token,
                s.issue_device("dev-full", "Full", DeviceRole::Full, "", now)?
                    .bearer_token,
                s.issue_device("dev-apr", "Approver", DeviceRole::ViewAndApprove, "", now)?
                    .bearer_token,
            ))
        })
        .expect("tokens");

    let mut ws_node = connect_peer(hub.local_addr(), &tok_node, "dev-node", DeviceRole::Full, "node-a");
    publish_prompt_panel(&mut ws_node);
    let mut ws_apr = connect_peer(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove, "");

    send_payload(
        &mut ws_apr,
        EnvelopePayload::ClientInput(make_input(
            "dev-apr",
            1,
            5_000,
            ClientInputPayload::RawBytes(b"ls\n".to_vec()),
        )),
    );
    assert!(recv_until(&mut ws_apr, Duration::from_secs(1), |p| matches!(p, EnvelopePayload::InputStatus(st) if st.input_seq == 1 && st.outcome == InputOutcome::RoleDenied as i32)).is_some());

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
    assert!(
        recv_until(
            &mut ws_apr,
            Duration::from_secs(1),
            |p| matches!(p, EnvelopePayload::InputAck(a) if a.acked_input_seq == 2)
        )
        .is_some()
    );
    drop(ws_apr);

    let mut ws_node2 = connect_peer(hub.local_addr(), &tok_node, "dev-node", DeviceRole::Full, "node-a");
    assert!(
        recv_until(
            &mut ws_node2,
            Duration::from_secs(1),
            |p| matches!(p, EnvelopePayload::ClientInput(c) if c.device_id == "dev-apr" && c.input_seq == 2)
        )
        .is_some()
    );
    assert!(
        recv_until(&mut ws_node2, Duration::from_millis(80), |p| matches!(
            p,
            EnvelopePayload::ClientInput(_)
        ))
        .is_none()
    );
    send_payload(
        &mut ws_node2,
        EnvelopePayload::InputStatus(InputStatus {
            device_id: "dev-apr".into(),
            input_seq: 2,
            outcome: InputOutcome::Delivered as i32,
            detail: String::new(),
        }),
    );

    let mut ws_apr2 = connect_peer(hub.local_addr(), &tok_apr, "dev-apr", DeviceRole::ViewAndApprove, "");
    assert!(recv_until(&mut ws_apr2, Duration::from_secs(1), |p| matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == 2 && s.outcome == InputOutcome::Delivered as i32)).is_some());

    let _ = ws_node2.get_ref().shutdown(Shutdown::Both);
    drop(ws_node2);
    verify_ttl_expiry_never_delivers_late(hub.local_addr(), &tok_full, &tok_node);
}

fn verify_ttl_expiry_never_delivers_late(addr: SocketAddr, tok_full: &str, tok_node: &str) {
    std::thread::sleep(Duration::from_millis(50));
    let mut ws_full = connect_peer(addr, tok_full, "dev-full", DeviceRole::Full, "");
    send_payload(
        &mut ws_full,
        EnvelopePayload::ClientInput(make_input(
            "dev-full",
            1,
            80,
            ClientInputPayload::RawBytes(b"late\n".to_vec()),
        )),
    );
    assert!(recv_until(&mut ws_full, Duration::from_secs(2), |p| matches!(p, EnvelopePayload::InputStatus(s) if s.input_seq == 1 && s.outcome == InputOutcome::Expired as i32)).is_some());

    let mut ws_node3 = connect_peer(addr, tok_node, "dev-node", DeviceRole::Full, "node-a");
    assert!(
        recv_until(&mut ws_node3, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::ClientInput(_)
        ))
        .is_none()
    );
}
