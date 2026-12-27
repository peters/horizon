use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, DeviceRole, EnvelopePayload, FolderEntry, FolderListOutcome, FolderListReply,
    FolderListRequest, Hello, PROTOCOL_VERSION, Pong, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

fn send_payload(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect_client(addr: SocketAddr, token: &str, hello: Hello) -> (ClientWs, Vec<String>) {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
    }
    send_payload(&mut ws, EnvelopePayload::Hello(hello));
    let Some(EnvelopePayload::Welcome(w)) = recv_until(&mut ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Welcome(_))
    }) else {
        panic!("expected Welcome");
    };
    (ws, w.capabilities)
}

fn recv_until<F>(ws: &mut ClientWs, timeout: Duration, mut pred: F) -> Option<EnvelopePayload>
where
    F: FnMut(&EnvelopePayload) -> bool,
{
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                let Ok(env) = decode_and_sanitize_envelope(&b) else {
                    continue;
                };
                let Some(payload) = env.payload else { continue };
                if let EnvelopePayload::Ping(p) = &payload {
                    send_payload(
                        ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    );
                    continue;
                }
                if pred(&payload) {
                    return Some(payload);
                }
            }
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            _ => return None,
        }
    }
    None
}

fn mk_hello(device_id: &str, node_id: &str, role: DeviceRole, with_folder_cap: bool) -> Hello {
    let mut caps = vec!["line_log_v2".into()];
    if with_folder_cap {
        caps.push(CAPABILITY_FOLDER_LIST_V1.into());
    }
    Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        node_id: node_id.into(),
        display_name: device_id.into(),
        color_idx: 0,
        role: role as i32,
        capabilities: caps,
        known_store_id: String::new(),
        ..Default::default()
    }
}

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn recv_reply(ws: &mut ClientWs, timeout: Duration) -> FolderListReply {
    let Some(EnvelopePayload::FolderListReply(reply)) =
        recv_until(ws, timeout, |p| matches!(p, EnvelopePayload::FolderListReply(_)))
    else {
        panic!("expected FolderListReply");
    };
    reply
}

fn send_req(ws: &mut ClientWs, node_id: &str, request_id: u64, path: &str, show_hidden: bool) {
    send_payload(
        ws,
        EnvelopePayload::FolderListRequest(FolderListRequest {
            node_id: node_id.into(),
            request_id,
            path: path.into(),
            show_hidden,
        }),
    );
}

#[test]
fn sync_folder_list_hub_routes_only_to_asker_and_drops_unknown_replies() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "dev-node", "Home", DeviceRole::Full, "node-1");
    let asker_tok = issue_tok(&hub, "dev-asker", "Away 1", DeviceRole::Full, "");
    let bystander_tok = issue_tok(&hub, "dev-bystander", "Away 2", DeviceRole::Full, "");

    let (mut node_ws, node_caps) =
        connect_client(addr, &node_tok, mk_hello("dev-node", "node-1", DeviceRole::Full, true));
    assert!(node_caps.iter().any(|c| c == CAPABILITY_FOLDER_LIST_V1));
    let (mut asker_ws, asker_caps) =
        connect_client(addr, &asker_tok, mk_hello("dev-asker", "", DeviceRole::Full, true));
    assert!(asker_caps.iter().any(|c| c == CAPABILITY_FOLDER_LIST_V1));
    let (mut bystander_ws, _) = connect_client(
        addr,
        &bystander_tok,
        mk_hello("dev-bystander", "", DeviceRole::Full, true),
    );

    // Unsolicited/unknown reply from node is dropped cleanly without reaching any device.
    send_payload(
        &mut node_ws,
        EnvelopePayload::FolderListReply(FolderListReply {
            node_id: "node-1".into(),
            request_id: 999,
            outcome: FolderListOutcome::Ok as i32,
            path: "/home/user".into(),
            parent: String::new(),
            entries: vec![FolderEntry {
                name: "orphan".into(),
                is_git_repo: false,
            }],
            truncated: false,
            recent: Vec::new(),
            home: "/home/user".into(),
        }),
    );
    assert!(
        recv_until(&mut asker_ws, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::FolderListReply(_)
        ))
        .is_none()
    );
    assert!(
        recv_until(&mut bystander_ws, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::FolderListReply(_)
        ))
        .is_none()
    );

    // Real request from asker: hub rewrites request_id on the node leg and restores it on the reply.
    send_req(&mut asker_ws, "node-1", 42, "", false);
    let Some(EnvelopePayload::FolderListRequest(forwarded)) = recv_until(&mut node_ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::FolderListRequest(_))
    }) else {
        panic!("expected forwarded FolderListRequest");
    };
    assert_eq!(forwarded.node_id, "node-1");
    assert_ne!(forwarded.request_id, 42);

    send_payload(
        &mut node_ws,
        EnvelopePayload::FolderListReply(FolderListReply {
            node_id: "node-1".into(),
            request_id: forwarded.request_id,
            outcome: FolderListOutcome::Ok as i32,
            path: "/home/user".into(),
            parent: String::new(),
            entries: vec![FolderEntry {
                name: "projects".into(),
                is_git_repo: true,
            }],
            truncated: false,
            recent: vec!["/home/user/projects".into()],
            home: "/home/user".into(),
        }),
    );

    let reply = recv_reply(&mut asker_ws, Duration::from_secs(2));
    assert_eq!(reply.request_id, 42);
    assert_eq!(reply.outcome, FolderListOutcome::Ok as i32);
    assert_eq!(reply.entries.len(), 1);
    assert_eq!(reply.entries[0].name, "projects");

    assert!(
        recv_until(&mut bystander_ws, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::FolderListReply(_)
        ))
        .is_none()
    );
}

#[test]
fn sync_folder_list_hub_refuses_view_and_approve_and_node_sessions() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "dev-node", "Home", DeviceRole::Full, "node-1");
    let view_tok = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");

    let (mut node_ws, _) = connect_client(addr, &node_tok, mk_hello("dev-node", "node-1", DeviceRole::Full, true));
    let (mut view_ws, _) = connect_client(
        addr,
        &view_tok,
        mk_hello("dev-view", "", DeviceRole::ViewAndApprove, true),
    );

    send_req(&mut view_ws, "node-1", 7, "", false);
    let reply = recv_reply(&mut view_ws, Duration::from_secs(2));
    assert_eq!(reply.request_id, 7);
    assert_eq!(reply.outcome, FolderListOutcome::RoleDenied as i32);
    assert!(
        recv_until(&mut node_ws, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::FolderListRequest(_)
        ))
        .is_none()
    );

    // A node session sending FolderListRequest is rejected by hub policy.
    send_req(&mut node_ws, "node-1", 8, "", false);
    let err = recv_until(&mut node_ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Error(_))
    });
    assert!(matches!(err, Some(EnvelopePayload::Error(e)) if e.code == "policy_violation"));
}

#[test]
fn sync_folder_list_hub_enforces_capability_inflight_rate_and_timeout() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(30);
    cfg.folder_list_timeout = Duration::from_millis(180);
    cfg.folder_list_rate_window = Duration::from_secs(60);
    cfg.folder_list_max_requests_per_window = 2;
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let old_node_tok = issue_tok(&hub, "dev-old", "Old Home", DeviceRole::Full, "node-old");
    let node_tok = issue_tok(&hub, "dev-node", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    let (_old_ws, _) = connect_client(
        addr,
        &old_node_tok,
        mk_hello("dev-old", "node-old", DeviceRole::Full, false),
    );
    let (mut node_ws, _) = connect_client(addr, &node_tok, mk_hello("dev-node", "node-1", DeviceRole::Full, true));
    let (mut away_ws, _) = connect_client(addr, &away_tok, mk_hello("dev-away", "", DeviceRole::Full, true));

    // Offline node -> Unavailable.
    send_req(&mut away_ws, "node-offline", 1, "", false);
    let offline_reply = recv_reply(&mut away_ws, Duration::from_secs(2));
    assert_eq!(offline_reply.request_id, 1);
    assert_eq!(offline_reply.outcome, FolderListOutcome::Unavailable as i32);

    // Node without capability -> Unavailable.
    send_req(&mut away_ws, "node-old", 2, "", false);
    let old_reply = recv_reply(&mut away_ws, Duration::from_secs(2));
    assert_eq!(old_reply.request_id, 2);
    assert_eq!(old_reply.outcome, FolderListOutcome::Unavailable as i32);

    // Request 1 and 2 used up the rate window of 2, so test timeout on a fresh device.
    let second_tok = issue_tok(&hub, "dev-away-2", "Away 2", DeviceRole::Full, "");
    let (mut second_ws, _) = connect_client(addr, &second_tok, mk_hello("dev-away-2", "", DeviceRole::Full, true));

    send_req(&mut second_ws, "node-1", 10, "", false);
    assert!(
        recv_until(&mut node_ws, Duration::from_secs(2), |p| matches!(
            p,
            EnvelopePayload::FolderListRequest(_)
        ))
        .is_some()
    );

    // Second concurrent request while first is in flight -> immediate Unavailable.
    send_req(&mut second_ws, "node-1", 11, "", false);
    let busy_reply = recv_reply(&mut second_ws, Duration::from_secs(2));
    assert_eq!(busy_reply.request_id, 11);
    assert_eq!(busy_reply.outcome, FolderListOutcome::Unavailable as i32);

    // Node does not answer request 10 -> hub times out and replies Unavailable.
    let timeout_reply = recv_reply(&mut second_ws, Duration::from_secs(2));
    assert_eq!(timeout_reply.request_id, 10);
    assert_eq!(timeout_reply.outcome, FolderListOutcome::Unavailable as i32);

    // Third request on away_ws exceeds max_requests_per_window (2) -> Unavailable without forwarding.
    send_req(&mut away_ws, "node-1", 3, "", false);
    let rate_reply = recv_reply(&mut away_ws, Duration::from_secs(2));
    assert_eq!(rate_reply.request_id, 3);
    assert_eq!(rate_reply.outcome, FolderListOutcome::Unavailable as i32);
    assert!(
        recv_until(&mut node_ws, Duration::from_millis(120), |p| matches!(
            p,
            EnvelopePayload::FolderListRequest(_)
        ))
        .is_none()
    );
}
