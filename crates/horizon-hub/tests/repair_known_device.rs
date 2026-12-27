//! A valid pairing code pairs a device ID again that the hub already holds.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{
    DEVICE_ROLE_HEADER, DEVICE_TOKEN_HEADER, HubConfig, HubError, HubHandle, HubStore, IssuedDevice,
    MAX_REGISTERED_DEVICES, build_bearer_ws_request, build_pairing_ws_request, build_pairing_ws_request_with_node,
    start_hub, unix_now_ms, ws_transport_config,
};
use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, Pong, SetSubscription,
    SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::http::Request;
use tungstenite::{HandshakeError, Message, WebSocket};

const AWAY: &str = "dev-phone";

fn start_test_hub(tmp: &tempfile::TempDir) -> HubHandle {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_secs(5);
    cfg.flush_interval = Duration::from_millis(30);
    start_hub(&cfg).expect("start hub")
}

fn url(hub: &HubHandle) -> String {
    format!("ws://{}/sync", hub.local_addr())
}

fn new_code(hub: &HubHandle, role: DeviceRole) -> String {
    hub.with_store(|s| s.create_pairing_code(role, "", 60_000, unix_now_ms()))
        .expect("pairing code")
        .pairing_code
        .to_string()
}

fn upgrade(addr: SocketAddr, req: Request<()>) -> (WebSocket<TcpStream>, String, String) {
    let stream = TcpStream::connect(addr).expect("tcp");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake read timeout");
    let (ws, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect("upgrade");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(40)))
        .expect("read timeout");
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    (ws, header(DEVICE_TOKEN_HEADER), header(DEVICE_ROLE_HEADER))
}

/// Redeem `code` for `device_id` and return the socket before `Hello`, the token and the role header.
fn pair(hub: &HubHandle, code: &str, device_id: &str, name: &str) -> (WebSocket<TcpStream>, String, String) {
    let req = build_pairing_ws_request(&url(hub), code, device_id, name).expect("pair req");
    let (ws, token, role) = upgrade(hub.local_addr(), req);
    assert_ne!(token, "", "the upgrade returns a token");
    (ws, token, role)
}

/// The status and the body of a refused upgrade.
fn rejection(addr: SocketAddr, req: Request<()>) -> Option<(u16, Option<Vec<u8>>)> {
    match client_with_config(req, TcpStream::connect(addr).expect("tcp"), None) {
        Err(HandshakeError::Failure(tungstenite::Error::Http(resp))) => {
            Some((resp.status().as_u16(), resp.body().clone()))
        }
        _ => None,
    }
}

fn pair_rejection(hub: &HubHandle, code: &str, device_id: &str) -> Option<(u16, Option<Vec<u8>>)> {
    let req = build_pairing_ws_request(&url(hub), code, device_id, "Probe").expect("pair req");
    rejection(hub.local_addr(), req)
}

fn bearer_status(hub: &HubHandle, token: &str) -> Option<u16> {
    let req = build_bearer_ws_request(&url(hub), token).expect("bearer req");
    rejection(hub.local_addr(), req).map(|(status, _)| status)
}

fn send_payload(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> bool {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).is_ok()
}

fn send_hello(ws: &mut WebSocket<TcpStream>, device_id: &str, role: DeviceRole) -> bool {
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        display_name: device_id.into(),
        role: role as i32,
        ..Default::default()
    };
    send_payload(ws, EnvelopePayload::Hello(hello))
}

/// Read until `pred` agrees. `None` means that the hub closed the socket or the time ran out.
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
                    let pong = Pong {
                        seq: p.seq,
                        sent_at_ms: p.sent_at_ms,
                        node_health: Vec::new(),
                    };
                    let _ = send_payload(ws, EnvelopePayload::Pong(pong));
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

fn welcome(ws: &mut WebSocket<TcpStream>) -> Option<Welcome> {
    match recv_until(ws, Duration::from_secs(2), |p| matches!(p, EnvelopePayload::Welcome(_))) {
        Some(EnvelopePayload::Welcome(w)) => Some(w),
        _ => None,
    }
}

/// True when the hub closes the socket before the time runs out.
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

fn open_session(hub: &HubHandle, token: &str, device_id: &str, role: DeviceRole) -> Option<Welcome> {
    let req = build_bearer_ws_request(&url(hub), token).expect("bearer req");
    let (mut ws, _, _) = upgrade(hub.local_addr(), req);
    assert!(send_hello(&mut ws, device_id, role));
    welcome(&mut ws)
}

fn away_rows(hub: &HubHandle) -> Vec<horizon_hub::HubDeviceStatus> {
    let mut rows = hub.devices().expect("devices");
    rows.retain(|d| d.device_id == AWAY);
    rows
}

#[test]
fn sync_pairing_code_replaces_the_token_and_role_of_an_active_device_and_closes_its_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let (mut old_ws, old_token, old_role) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    assert_eq!(old_role, "full");
    assert!(send_hello(&mut old_ws, AWAY, DeviceRole::Full));
    assert!(welcome(&mut old_ws).is_some());
    // The device has an input history before it pairs again.
    let input = ClientInput {
        device_id: AWAY.into(),
        input_seq: 7,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms: 1_000,
        payload: Some(ClientInputPayload::RawBytes(b"x".to_vec())),
        ..ClientInput::default()
    };
    assert!(send_payload(&mut old_ws, EnvelopePayload::ClientInput(input)));
    let acked = |p: &EnvelopePayload| matches!(p, EnvelopePayload::InputAck(a) if a.acked_input_seq == 7);
    assert!(recv_until(&mut old_ws, Duration::from_secs(2), acked).is_some());
    let first_paired_at = away_rows(&hub)[0].created_at_ms;
    std::thread::sleep(Duration::from_millis(5));

    let second_code = new_code(&hub, DeviceRole::ViewAndApprove);
    let (mut new_ws, new_token, new_role) = pair(&hub, &second_code, AWAY, "Phone again");
    assert_ne!(new_token, old_token);
    assert_eq!(new_role, "view_and_approve");

    // The earlier token stops at once: its open session closes and it opens no new session.
    assert!(closes(&mut old_ws));
    assert_eq!(bearer_status(&hub, &old_token), Some(401));

    // The pairing session and the new token work with the role of the second code.
    assert!(send_hello(&mut new_ws, AWAY, DeviceRole::ViewAndApprove));
    let resumed = welcome(&mut new_ws).expect("welcome after the second pairing");
    assert_eq!(resumed.role, DeviceRole::ViewAndApprove as i32);
    assert_eq!(resumed.acked_input_seq, 7, "the input numbers continue");
    assert!(open_session(&hub, &new_token, AWAY, DeviceRole::ViewAndApprove).is_some());

    // The home keeps one row for the device ID.
    let rows = away_rows(&hub);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].display_name, "Phone again");
    assert_eq!(rows[0].role, DeviceRole::ViewAndApprove);
    assert!(rows[0].created_at_ms > first_paired_at);

    // The code is used: it pairs no device a second time, and the new token stays valid.
    assert_eq!(pair_rejection(&hub, &second_code, AWAY).map(|r| r.0), Some(401));
    assert_eq!(pair_rejection(&hub, &second_code, "dev-other").map(|r| r.0), Some(401));
    assert!(open_session(&hub, &new_token, AWAY, DeviceRole::ViewAndApprove).is_some());
}

#[test]
fn sync_pairing_code_pairs_a_revoked_device_again_and_keeps_its_old_token_invalid() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let (old_ws, old_token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    drop(old_ws);
    assert!(hub.revoke_device(AWAY).expect("revoke"));
    assert_eq!(bearer_status(&hub, &old_token), Some(401));
    assert!(away_rows(&hub).is_empty(), "a revoked device is not in the list");

    let (mut new_ws, new_token, new_role) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    assert_eq!(new_role, "full");
    assert!(send_hello(&mut new_ws, AWAY, DeviceRole::Full));
    assert!(welcome(&mut new_ws).is_some());
    // The periodic revocation sweep leaves the session open.
    std::thread::sleep(Duration::from_millis(150));
    let ping = |p: &EnvelopePayload| matches!(p, EnvelopePayload::Ping(_));
    assert!(recv_until(&mut new_ws, Duration::from_secs(2), ping).is_some());

    assert_eq!(away_rows(&hub).len(), 1);
    assert_eq!(bearer_status(&hub, &old_token), Some(401));
    assert!(open_session(&hub, &new_token, AWAY, DeviceRole::Full).is_some());
}

#[test]
fn sync_wrong_or_used_code_with_a_held_device_id_gets_the_generic_refusal_and_changes_nothing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);

    let used_code = new_code(&hub, DeviceRole::Full);
    let (active_ws, active_token, _) = pair(&hub, &used_code, AWAY, "Phone");
    drop(active_ws);
    let (revoked_ws, revoked_token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), "dev-revoked", "Old");
    drop(revoked_ws);
    assert!(hub.revoke_device("dev-revoked").expect("revoke"));

    // No active code agrees with these candidates.
    let unknown = pair_rejection(&hub, "ZZZZ-ZZZZ", "dev-unknown").expect("refusal for an unknown device");
    assert_eq!(unknown.0, 401);
    for (code, device_id) in [
        ("ZZZZ-ZZZZ", AWAY),
        ("ZZZZ-ZZZZ", "dev-revoked"),
        (used_code.as_str(), AWAY),
        (used_code.as_str(), "dev-revoked"),
    ] {
        let refused = pair_rejection(&hub, code, device_id);
        assert_eq!(refused.as_ref(), Some(&unknown), "same reply for {device_id}");
    }

    // The refused attempts replaced no token and brought no device back.
    assert!(open_session(&hub, &active_token, AWAY, DeviceRole::Full).is_some());
    assert_eq!(bearer_status(&hub, &revoked_token), Some(401));
    assert!(hub.devices().expect("devices").iter().all(|d| d.device_id == AWAY));
}

#[test]
fn sync_pairing_code_does_not_replace_a_device_with_a_node_grant_or_add_one_to_an_away_device() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let publisher_token = hub
        .with_store(|s| s.issue_device("dev-home", "Home", DeviceRole::Full, "node-home", unix_now_ms()))
        .expect("publisher")
        .bearer_token
        .to_string();
    let (away_ws, away_token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    drop(away_ws);
    let generic = pair_rejection(&hub, "ZZZZ-ZZZZ", "dev-unknown").expect("generic refusal");

    // A code for an away device does not take the device ID of a publisher, active or revoked.
    for role in [DeviceRole::Full, DeviceRole::ViewAndApprove] {
        let code = new_code(&hub, role);
        assert_eq!(pair_rejection(&hub, &code, "dev-home"), Some(generic.clone()));
        // The refusal does not use the code.
        let (ws, _, _) = pair(&hub, &code, &format!("dev-new-{}", role as i32), "New");
        drop(ws);
    }
    let req = build_bearer_ws_request(&url(&hub), &publisher_token).expect("bearer req");
    let (mut publisher_ws, _, _) = upgrade(hub.local_addr(), req);
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-home".into(),
        role: DeviceRole::Full as i32,
        node_id: "node-home".into(),
        ..Default::default()
    };
    assert!(send_payload(&mut publisher_ws, EnvelopePayload::Hello(hello)));
    assert!(welcome(&mut publisher_ws).is_some());
    assert!(hub.revoke_device("dev-home").expect("revoke"));
    let code = new_code(&hub, DeviceRole::Full);
    assert_eq!(pair_rejection(&hub, &code, "dev-home"), Some(generic.clone()));
    let with_node =
        build_pairing_ws_request_with_node(&url(&hub), &code, "dev-home", "Home", "node-home").expect("node req");
    assert_eq!(rejection(hub.local_addr(), with_node), Some(generic.clone()));

    // A second pairing does not give an away device a node grant.
    let to_node = build_pairing_ws_request_with_node(&url(&hub), &code, AWAY, "Phone", "node-new").expect("node req");
    assert_eq!(rejection(hub.local_addr(), to_node), Some(generic));
    assert!(open_session(&hub, &away_token, AWAY, DeviceRole::Full).is_some());
}

#[test]
fn sync_connection_that_upgraded_with_the_old_token_gets_no_session_after_the_second_pairing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (first_ws, old_token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    drop(first_ws);

    // The upgrade with the old token is complete, but the connection sent no Hello.
    let req = build_bearer_ws_request(&url(&hub), &old_token).expect("bearer req");
    let (mut waiting_ws, _, _) = upgrade(hub.local_addr(), req);
    let (mut new_ws, _, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");

    let _ = send_hello(&mut waiting_ws, AWAY, DeviceRole::Full);
    assert!(welcome(&mut waiting_ws).is_none());
    assert!(closes(&mut waiting_ws));
    assert!(send_hello(&mut new_ws, AWAY, DeviceRole::Full));
    assert!(welcome(&mut new_ws).is_some());

    // The same check stops a connection that waits while the home revokes its device.
    let (ws, token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), "dev-tablet", "Tablet");
    drop(ws);
    let req = build_bearer_ws_request(&url(&hub), &token).expect("bearer req");
    let (mut waiting_ws, _, _) = upgrade(hub.local_addr(), req);
    assert!(hub.revoke_device("dev-tablet").expect("revoke"));
    let _ = send_hello(&mut waiting_ws, "dev-tablet", DeviceRole::Full);
    assert!(welcome(&mut waiting_ws).is_none());
}

#[test]
fn sync_session_ends_at_its_next_frame_when_the_store_replaces_its_token() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&tmp);
    let (mut old_ws, _, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Phone");
    assert!(send_hello(&mut old_ws, AWAY, DeviceRole::Full));
    assert!(welcome(&mut old_ws).is_some());

    // A redemption on the store, with no upgrade request, does not flag the open session.
    let code = new_code(&hub, DeviceRole::Full);
    hub.with_store(|s| s.redeem_pairing_code(&code, AWAY, "Phone", unix_now_ms()))
        .expect("second pairing on the store");

    let _ = send_payload(
        &mut old_ws,
        EnvelopePayload::SetSubscription(SetSubscription::default()),
    );
    assert!(closes(&mut old_ws));
}

fn pair_at(store: &mut HubStore, device_id: &str, now_ms: u64) -> Result<IssuedDevice, HubError> {
    let code = store.create_pairing_code(DeviceRole::Full, "", 60_000, now_ms)?;
    store.redeem_pairing_code(&code.pairing_code, device_id, device_id, now_ms)
}

#[test]
fn sync_second_pairing_keeps_the_device_limit_and_refuses_an_expired_code() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut store = HubStore::open(&tmp.path().join("store.sqlite")).expect("open store");
    let t0 = 1_700_000_000_000_u64;

    let first = pair_at(&mut store, AWAY, t0).expect("first pairing");
    pair_at(&mut store, "dev-spare", t0).expect("spare pairing");
    assert!(store.revoke_device("dev-spare", t0 + 1).expect("revoke spare"));

    // An expired code replaces nothing.
    let late = store
        .create_pairing_code(DeviceRole::ViewAndApprove, "", 60_000, t0)
        .expect("late code");
    assert!(
        store
            .redeem_pairing_code(&late.pairing_code, AWAY, "Late", t0 + 60_000)
            .is_err()
    );
    assert_eq!(
        store
            .authenticate_bearer(&first.bearer_token)
            .expect("first token")
            .role,
        DeviceRole::Full
    );

    for n in 0..MAX_REGISTERED_DEVICES - 1 {
        store
            .issue_device(&format!("dev-fill-{n}"), "Fill", DeviceRole::Full, "", t0)
            .expect("fill");
    }
    // At the limit, a revoked device does not come back, but an active device pairs again.
    assert!(pair_at(&mut store, "dev-spare", t0 + 2).is_err());
    let second = pair_at(&mut store, AWAY, t0 + 3).expect("second pairing of an active device");
    assert_eq!(second.info.created_at_ms, t0 + 3);
    assert!(store.authenticate_bearer(&first.bearer_token).is_err());
    assert_eq!(
        store
            .authenticate_bearer(&second.bearer_token)
            .expect("second token")
            .device_id,
        AWAY
    );

    assert!(store.revoke_device("dev-fill-0", t0 + 4).expect("revoke fill"));
    let back = pair_at(&mut store, "dev-spare", t0 + 5).expect("revoked device pairs again below the limit");
    assert_eq!(back.info.revoked_at_ms, None);
    let active = store.list_devices().expect("devices");
    assert_eq!(active.iter().filter(|d| d.device_id == "dev-spare").count(), 1);
    assert_eq!(
        active.iter().filter(|d| d.revoked_at_ms.is_none()).count(),
        MAX_REGISTERED_DEVICES
    );
}

#[path = "repair_known_device/recovery.rs"]
mod recovery;
