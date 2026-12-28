//! An authenticated away device can revoke its own pairing on the hub (`SYNC-95`).

#[path = "device_self_revoke/paired_devices.rs"]
mod paired_devices;

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{
    DEVICE_TOKEN_HEADER, HOME_LOCAL_DEVICE_ID, HubConfig, HubHandle, build_bearer_ws_request, build_pairing_ws_request,
    start_hub, unix_now_ms, ws_transport_config,
};
use horizon_sync_protocol::{
    CAPABILITY_DEVICE_SELF_REVOKE_V1, DeviceRole, DeviceSelfRevoke, DeviceSelfRevokeResult, EnvelopePayload, Hello,
    PROTOCOL_VERSION, Ping, Pong, SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::http::Request;
use tungstenite::{HandshakeError, Message, WebSocket};

fn start_test_hub(tmp: &tempfile::TempDir) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    start_hub(&cfg).expect("start hub")
}

fn ws_url(hub: &HubHandle) -> String {
    format!("ws://{}/sync", hub.local_addr())
}

fn new_code(hub: &HubHandle, role: DeviceRole) -> String {
    hub.create_pairing_code(role, "", 60_000, false)
        .expect("pairing code")
        .pairing_code
        .to_string()
}

fn upgrade(addr: SocketAddr, req: Request<()>) -> (WebSocket<TcpStream>, String) {
    let stream = TcpStream::connect(addr).expect("tcp");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let (ws, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect("upgrade");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    let token = resp
        .headers()
        .get(DEVICE_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (ws, token)
}

fn pair_and_connect(
    hub: &HubHandle,
    role: DeviceRole,
    device_id: &str,
    name: &str,
) -> (WebSocket<TcpStream>, String, Welcome) {
    let code = new_code(hub, role);
    let req = build_pairing_ws_request(&ws_url(hub), &code, device_id, name).expect("pair req");
    let (mut ws, token) = upgrade(hub.local_addr(), req);
    assert!(!token.is_empty(), "pairing upgrade must return a bearer token");
    assert!(send_hello(&mut ws, device_id, "", role));
    let w = wait_welcome(&mut ws).expect("welcome");
    (ws, token, w)
}

fn connect_bearer(
    hub: &HubHandle,
    token: &str,
    device_id: &str,
    node_id: &str,
    role: DeviceRole,
) -> (WebSocket<TcpStream>, Welcome) {
    let req = build_bearer_ws_request(&ws_url(hub), token).expect("bearer req");
    let (mut ws, _) = upgrade(hub.local_addr(), req);
    assert!(send_hello(&mut ws, device_id, node_id, role));
    let w = wait_welcome(&mut ws).expect("welcome");
    (ws, w)
}

fn bearer_http_status(hub: &HubHandle, token: &str) -> Option<u16> {
    let req = build_bearer_ws_request(&ws_url(hub), token).expect("bearer req");
    match client_with_config(req, TcpStream::connect(hub.local_addr()).expect("tcp"), None) {
        Err(HandshakeError::Failure(tungstenite::Error::Http(resp))) => Some(resp.status().as_u16()),
        _ => None,
    }
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> bool {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).is_ok()
}

fn send_hello(ws: &mut WebSocket<TcpStream>, device_id: &str, node_id: &str, role: DeviceRole) -> bool {
    send_payload(
        ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: device_id.into(),
            role: role as i32,
            ..Default::default()
        }),
    )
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
                    let _ = send_payload(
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
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn wait_welcome(ws: &mut WebSocket<TcpStream>) -> Option<Welcome> {
    match recv_until(ws, Duration::from_secs(2), |p| matches!(p, EnvelopePayload::Welcome(_))) {
        Some(EnvelopePayload::Welcome(w)) => Some(w),
        _ => None,
    }
}

fn closes(ws: &mut WebSocket<TcpStream>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Close(_)) => return true,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return true,
        }
    }
    false
}

#[test]
fn sync_device_self_revoke_allows_both_roles_keeps_sibling_and_allows_repair() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    // Pair three away devices: Full (A), View & approve (B), and a sibling (C) that must stay intact.
    let (mut ws_full_1, tok_full, welcome_full) =
        pair_and_connect(&hub, DeviceRole::Full, "dev-away-full", "Away Full");
    let (mut ws_view, tok_view, welcome_view) =
        pair_and_connect(&hub, DeviceRole::ViewAndApprove, "dev-away-view", "Away Viewer");
    let (mut ws_sibling, _tok_sibling, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-away-keep", "Away Sibling");

    // Capability is advertised in Welcome for both roles.
    assert!(
        welcome_full
            .capabilities
            .contains(&CAPABILITY_DEVICE_SELF_REVOKE_V1.to_string())
    );
    assert!(
        welcome_view
            .capabilities
            .contains(&CAPABILITY_DEVICE_SELF_REVOKE_V1.to_string())
    );

    // Open a second concurrent session for dev-away-full; both sessions must disconnect on self-revoke.
    let (mut ws_full_2, _) = connect_bearer(&hub, &tok_full, "dev-away-full", "", DeviceRole::Full);

    // Full-access device self-revokes from session 1.
    assert!(send_payload(
        &mut ws_full_1,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let res = recv_until(&mut ws_full_1, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::DeviceSelfRevokeResult(_))
    });
    assert_eq!(
        res,
        Some(EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult {
            revoked: true,
        }))
    );
    assert!(closes(&mut ws_full_1), "requesting session must close after result");
    assert!(closes(&mut ws_full_2), "sibling session of same device must close");
    assert_eq!(bearer_http_status(&hub, &tok_full), Some(401));

    // View & approve device self-revokes.
    assert!(send_payload(
        &mut ws_view,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let res = recv_until(&mut ws_view, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::DeviceSelfRevokeResult(_))
    });
    assert_eq!(
        res,
        Some(EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult {
            revoked: true,
        }))
    );
    assert!(closes(&mut ws_view), "view-and-approve session must close after result");
    assert_eq!(bearer_http_status(&hub, &tok_view), Some(401));

    // Sibling device C stays connected, receives Ping/Pong, and remains the only active device.
    assert!(send_payload(
        &mut ws_sibling,
        EnvelopePayload::Ping(Ping {
            seq: 99,
            sent_at_ms: unix_now_ms(),
            node_health: None,
        })
    ));
    let pong = recv_until(
        &mut ws_sibling,
        Duration::from_secs(2),
        |p| matches!(p, EnvelopePayload::Pong(pg) if pg.seq == 99),
    );
    assert!(pong.is_some(), "sibling device must remain connected");

    let active_ids: Vec<String> = hub
        .devices()
        .expect("devices")
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    assert_eq!(active_ids, vec!["dev-away-keep"]);
    let revoked = hub.with_store(|s| s.revoked_device_ids().expect("revoked ids"));
    assert!(revoked.contains("dev-away-full"));
    assert!(revoked.contains("dev-away-view"));
    assert!(!revoked.contains("dev-away-keep"));

    // SYNC-68: self-revoked device can pair again with a new code; old token stays refused.
    let (mut ws_repaired, tok_new, _) =
        pair_and_connect(&hub, DeviceRole::ViewAndApprove, "dev-away-full", "Away Full Again");
    assert_eq!(bearer_http_status(&hub, &tok_full), Some(401));
    assert!(send_payload(
        &mut ws_repaired,
        EnvelopePayload::Ping(Ping {
            seq: 100,
            sent_at_ms: unix_now_ms(),
            node_health: None,
        })
    ));
    assert!(
        recv_until(&mut ws_repaired, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::Pong(pg) if pg.seq == 100)
        })
        .is_some()
    );
    let active_after: Vec<(String, DeviceRole)> = hub
        .devices()
        .expect("devices")
        .into_iter()
        .map(|d| (d.device_id, d.role))
        .collect();
    assert!(active_after.contains(&("dev-away-full".into(), DeviceRole::ViewAndApprove)));
    assert_ne!(tok_new, tok_full);
}

#[test]
fn sync_device_self_revoke_refuses_publishers_and_internal_home_publisher() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    // 1. Standalone node publisher device (has node_id grant).
    let node_dev = hub
        .with_store(|s| s.issue_device("dev-node-1", "Node One", DeviceRole::Full, "node-1", unix_now_ms()))
        .expect("issue node device");
    let (mut pub_ws, _) = connect_bearer(&hub, &node_dev.bearer_token, "dev-node-1", "node-1", DeviceRole::Full);
    assert!(send_payload(
        &mut pub_ws,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let err = recv_until(&mut pub_ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Error(_))
    });
    assert!(
        matches!(err, Some(EnvelopePayload::Error(ref e)) if e.code == "policy_violation" && e.fatal),
        "publisher session must receive fatal ProtocolError, got {err:?}"
    );
    assert!(closes(&mut pub_ws));

    // Same publisher device opening a subscriber session (empty hello.node_id) is also refused.
    let (mut pub_sub_ws, _) = connect_bearer(&hub, &node_dev.bearer_token, "dev-node-1", "", DeviceRole::Full);
    assert!(send_payload(
        &mut pub_sub_ws,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let err_sub = recv_until(&mut pub_sub_ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Error(_))
    });
    assert!(
        matches!(err_sub, Some(EnvelopePayload::Error(ref e)) if e.code == "policy_violation" && e.fatal),
        "publisher device on subscriber session must receive fatal ProtocolError, got {err_sub:?}"
    );
    assert!(closes(&mut pub_sub_ws));

    // 2. Internal home publisher device (HOME_LOCAL_DEVICE_ID).
    let local_pub = hub
        .with_store(|s| s.ensure_local_publisher_device(HOME_LOCAL_DEVICE_ID, "Home", "home-node", None, unix_now_ms()))
        .expect("ensure local publisher")
        .expect("issued");
    let (mut home_ws, _) = connect_bearer(
        &hub,
        &local_pub.bearer_token,
        HOME_LOCAL_DEVICE_ID,
        "home-node",
        DeviceRole::Full,
    );
    assert!(send_payload(
        &mut home_ws,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let err_home = recv_until(&mut home_ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Error(_))
    });
    assert!(
        matches!(err_home, Some(EnvelopePayload::Error(ref e)) if e.code == "policy_violation" && e.fatal),
        "internal home publisher must receive fatal ProtocolError, got {err_home:?}"
    );
    assert!(closes(&mut home_ws));

    // Neither publisher device was revoked.
    let active_ids: Vec<String> = hub
        .devices()
        .expect("devices")
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    assert!(active_ids.contains(&"dev-node-1".to_string()));
    assert!(active_ids.contains(&HOME_LOCAL_DEVICE_ID.to_string()));
    assert!(hub.with_store(|s| s.revoked_device_ids().expect("revoked")).is_empty());
}

#[test]
fn sync_device_self_revoke_after_home_revoke_or_repeated_request_is_harmless() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    // Home revokes first; a late DeviceSelfRevoke on the closing socket is harmless.
    let (mut ws_a, tok_a, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-away-a", "Away A");
    assert!(hub.revoke_device("dev-away-a").expect("home revoke"));
    let _ = send_payload(&mut ws_a, EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {}));
    assert!(closes(&mut ws_a));
    assert_eq!(bearer_http_status(&hub, &tok_a), Some(401));

    // Two back-to-back DeviceSelfRevoke requests on one connection are harmless.
    let (mut ws_b, tok_b, _) = pair_and_connect(&hub, DeviceRole::ViewAndApprove, "dev-away-b", "Away B");
    assert!(send_payload(
        &mut ws_b,
        EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {})
    ));
    let _ = send_payload(&mut ws_b, EnvelopePayload::DeviceSelfRevoke(DeviceSelfRevoke {}));
    let res = recv_until(&mut ws_b, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::DeviceSelfRevokeResult(_))
    });
    assert_eq!(
        res,
        Some(EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult {
            revoked: true,
        }))
    );
    assert!(closes(&mut ws_b));
    assert_eq!(bearer_http_status(&hub, &tok_b), Some(401));
}

#[test]
fn sync_device_self_revoke_result_from_client_changes_nothing_and_closes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let (mut ws, tok, _) = pair_and_connect(&hub, DeviceRole::Full, "dev-away-wrong-dir", "Away Wrong Dir");
    assert!(send_payload(
        &mut ws,
        EnvelopePayload::DeviceSelfRevokeResult(DeviceSelfRevokeResult { revoked: true }),
    ));
    let err = recv_until(&mut ws, Duration::from_secs(2), |p| {
        matches!(p, EnvelopePayload::Error(_))
    });
    assert!(
        matches!(err, Some(EnvelopePayload::Error(ref e)) if e.code == "policy_violation" && e.fatal),
        "client-sent DeviceSelfRevokeResult must receive fatal policy_violation, got {err:?}"
    );
    assert!(closes(&mut ws), "socket must close after wrong-direction frame");

    // Store state is unchanged: device stays active and its token still works.
    let active_ids: Vec<String> = hub
        .devices()
        .expect("devices")
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    assert_eq!(active_ids, vec!["dev-away-wrong-dir"]);
    assert!(hub.with_store(|s| s.revoked_device_ids().expect("revoked")).is_empty());

    let (mut ws_again, _) = connect_bearer(&hub, &tok, "dev-away-wrong-dir", "", DeviceRole::Full);
    assert!(send_payload(
        &mut ws_again,
        EnvelopePayload::Ping(Ping {
            seq: 101,
            sent_at_ms: unix_now_ms(),
            node_health: None,
        })
    ));
    assert!(
        recv_until(&mut ws_again, Duration::from_secs(2), |p| {
            matches!(p, EnvelopePayload::Pong(pg) if pg.seq == 101)
        })
        .is_some()
    );
}
