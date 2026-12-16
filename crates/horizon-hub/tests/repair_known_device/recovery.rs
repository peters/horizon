//! Exercise the public approval format against actual WebSocket upgrades.

use horizon_hub::recovery::RecoveryKey;
use horizon_hub::{DEVICE_ID_HEADER, HOME_LOCAL_DEVICE_ID, NODE_ID_HEADER};
use sha2::{Digest as _, Sha256};

use super::*;

const HEADER: &str = "x-horizon-recovery";
const CHECK: &str = "horizon-check-v1";

fn computer() -> RecoveryKey {
    RecoveryKey::load(&RecoveryKey::generate().expect("generate")).expect("key")
}

fn seconds() -> u64 {
    unix_now_ms() / 1000
}

fn hash(text: &str) -> String {
    hex::encode(Sha256::digest(text))
}

fn handle(token: &str) -> String {
    hash(&format!("horizon-handle-v1:{token}"))[..32].to_owned()
}

fn leaf(old: &str, new: &str) -> String {
    hash(&format!("horizon-replace-v1:{}:{}", handle(old), hash(new)))
}

fn approval(key: &RecoveryKey, leaves: &str, now: u64) -> String {
    let count = leaves.len() / 64;
    let reference = &hash(&format!("horizon-batch-v1:{leaves}"))[..32];
    key.approve(&format!("{count}-{reference}"), now).expect("approve")
}

fn proof(key: &RecoveryKey, old: &str, new: &str) -> String {
    let leaves = leaf(old, new);
    format!("{}:{}:{leaves}", approval(key, &leaves, seconds()), handle(old))
}

fn request(hub: &HubHandle, token: &str, command: &str) -> Request<()> {
    let mut req = build_bearer_ws_request(&url(hub), token).expect("bearer");
    req.headers_mut().insert(HEADER, command.parse().expect("header"));
    req
}

fn refused(hub: &HubHandle, token: &str, command: &str) {
    assert_eq!(
        rejection(hub.local_addr(), request(hub, token, command)).map(|r| r.0),
        Some(401)
    );
}

fn accepted(hub: &HubHandle, token: &str, command: &str, setup: &str, id: &str) {
    let tcp = TcpStream::connect(hub.local_addr()).expect("tcp");
    tcp.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let (_, response) = client_with_config(request(hub, token, command), tcp, None).expect("recovery");
    let key = setup.split(':').nth(1).expect("public key");
    let expected = format!("horizon-trusted-v1:{}:{key}", handle(token));
    assert!(response.headers().get(HEADER).is_some_and(|h| h == expected.as_str()));
    assert_eq!(response.headers()[DEVICE_ID_HEADER], id);
    assert!(!response.headers().contains_key(DEVICE_TOKEN_HEADER));
}

#[test]
fn sync_recovery_one_approval_replaces_seven_active_pairings_and_can_resume_after_restart() {
    let key = computer();
    let setup = key.setup(seconds());
    let mut homes = Vec::new();
    let mut leaves = String::new();
    for index in 0..7 {
        let dir = tempfile::tempdir().expect("tempdir");
        let hub = start_test_hub(&dir);
        let role = if index == 0 {
            DeviceRole::ViewAndApprove
        } else {
            DeviceRole::Full
        };
        let (mut socket, old, _) = pair(&hub, &new_code(&hub, role), AWAY, "Pocket");
        assert!(send_hello(&mut socket, AWAY, role));
        assert!(welcome(&mut socket).is_some());
        let (_, sibling, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), "other", "Other");
        accepted(&hub, &old, &setup, &setup, AWAY);
        let new = hash(&format!("test replacement {index}"));
        leaves.push_str(&leaf(&old, &new));
        homes.push((dir, hub, socket, old, new, role, sibling));
    }
    let signed = approval(&key, &leaves, seconds());
    for (dir, hub, mut socket, old, new, role, sibling) in homes {
        let id = format!("recovered-{}", handle(&new));
        let grant = format!("{signed}:{}:{leaves}", handle(&old));
        let req = build_bearer_ws_request(&url(&hub), &old).expect("bearer");
        let (mut delayed, _, _) = upgrade(hub.local_addr(), req);
        accepted(&hub, &new, &grant, &setup, &id);
        assert!(closes(&mut socket));
        let _ = send_hello(&mut delayed, AWAY, role);
        assert!(welcome(&mut delayed).is_none());
        assert_eq!(bearer_status(&hub, &old), Some(401));
        refused(&hub, &new, &grant);
        assert!(open_session(&hub, &sibling, "other", DeviceRole::Full).is_some());
        assert_eq!(away_rows(&hub).len(), 0);
        drop(hub);
        let hub = start_test_hub(&dir);
        accepted(&hub, &new, CHECK, &setup, &id);
        let connected = open_session(&hub, &new, &id, role).expect("replacement");
        assert_eq!(connected.role, role as i32);
        assert_eq!(connected.acked_input_seq, 0);
        let third = hash("second replacement");
        let next = format!("recovered-{}", handle(&third));
        accepted(&hub, &third, &proof(&key, &new, &third), &setup, &next);
        assert_eq!(bearer_status(&hub, &new), Some(401));
        assert!(hub.revoke_device(&next).expect("revoke"));
        let fourth = hash("revoked");
        refused(&hub, &fourth, &proof(&key, &third, &fourth));
    }
}

#[test]
fn sync_recovery_refuses_untrusted_changed_expired_and_ambiguous_requests_without_rotating() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&dir);
    let key = computer();
    let other = computer();
    let setup = key.setup(seconds());
    let (_, old, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), AWAY, "Pocket");
    let new = hash("replacement");
    let grant = proof(&key, &old, &new);
    refused(&hub, &new, &grant);
    refused(&hub, &old, &key.setup(seconds() - 600));
    refused(&hub, &old, &key.setup(seconds() + 300));
    let mut duplicate = request(&hub, &old, &setup);
    duplicate.headers_mut().append(HEADER, setup.parse().expect("header"));
    assert_eq!(rejection(hub.local_addr(), duplicate).map(|r| r.0), Some(401));
    let mut ambiguous = request(&hub, &old, &setup);
    ambiguous
        .headers_mut()
        .insert(NODE_ID_HEADER, "node".parse().expect("node"));
    assert_eq!(rejection(hub.local_addr(), ambiguous).map(|r| r.0), Some(401));
    refused(&hub, &old, CHECK);
    let fast_clock = key.setup(seconds() + 25);
    accepted(&hub, &old, &fast_clock, &setup, AWAY);
    accepted(&hub, &old, &setup, &setup, AWAY);
    refused(&hub, &old, &other.setup(seconds()));
    refused(&hub, &new, &proof(&other, &old, &new));
    refused(&hub, &hash("changed credential"), &grant);
    let one = leaf(&old, &new);
    let two = one.repeat(2);
    for (entries, now) in [(&one, seconds() - 600), (&one, seconds() + 300), (&two, seconds())] {
        let signed = approval(&key, entries, now);
        refused(&hub, &new, &format!("{signed}:{}:{entries}", handle(&old)));
    }
    refused(&hub, &new, &format!("{grant}{}", hash("extra")));
    refused(&hub, &new, &format!("{grant}:{}", "0".repeat(1024)));
    refused(&hub, &old, &proof(&key, &old, &old));
    assert!(open_session(&hub, &old, AWAY, DeviceRole::Full).is_some());
    let (_, fresh, _) = pair(&hub, &new_code(&hub, DeviceRole::ViewAndApprove), AWAY, "Again");
    refused(&hub, &new, &grant);
    refused(&hub, &fresh, CHECK);
    let alternate = other.setup(seconds());
    accepted(&hub, &fresh, &alternate, &alternate, AWAY);
}

#[test]
fn sync_recovery_refuses_publishers_and_the_reserved_identity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&dir);
    let setup = computer().setup(seconds());
    for (id, node) in [("publisher", "node"), (HOME_LOCAL_DEVICE_ID, "")] {
        let device = hub
            .with_store(|store| store.issue_device(id, "Home", DeviceRole::Full, node, unix_now_ms()))
            .expect("publisher");
        refused(&hub, &device.bearer_token, &setup);
        assert!(open_session(&hub, &device.bearer_token, id, DeviceRole::Full).is_some());
    }
}

#[test]
fn sync_recovery_refuses_unbounded_or_ambiguous_references() {
    let key = computer();
    for request in ["", "8-abc", "8-x:0", "08-", "1-00", "1--", "0-", "9-"] {
        assert!(key.approve(request, seconds()).is_err());
    }
    for count in ["0", "9", "01", "+1"] {
        assert!(key.approve(&format!("{count}-{}", "a".repeat(32)), seconds()).is_err());
    }
    assert!(key.approve(&format!("8-{}", "a".repeat(32)), seconds()).is_ok());
}

#[test]
fn sync_recovery_cancels_pending_input_and_keeps_a_siblings_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hub = start_test_hub(&dir);
    let key = computer();
    let setup = key.setup(seconds());
    let mut old = String::new();
    let mut clients = Vec::new();
    for device_id in [AWAY, "sibling"] {
        let (mut client, token, _) = pair(&hub, &new_code(&hub, DeviceRole::Full), device_id, "Pocket");
        assert!(send_hello(&mut client, device_id, DeviceRole::Full));
        assert!(welcome(&mut client).is_some());
        if device_id == AWAY {
            old = token;
            accepted(&hub, &old, &setup, &setup, device_id);
        }
        let input = ClientInput {
            device_id: device_id.into(),
            input_seq: 7,
            target_node_id: "offline".into(),
            target_panel_id: "panel".into(),
            created_at_ms: unix_now_ms(),
            ttl_ms: 60_000,
            payload: Some(ClientInputPayload::RawBytes(b"x".to_vec())),
            direct_terminal_input: false,
        };
        assert!(send_payload(&mut client, EnvelopePayload::ClientInput(input)));
        let acked = |p: &EnvelopePayload| matches!(p, EnvelopePayload::InputAck(a) if a.acked_input_seq == 7);
        assert!(recv_until(&mut client, Duration::from_secs(2), acked).is_some());
        clients.push(client);
    }
    let db = rusqlite::Connection::open(dir.path().join("hub.sqlite")).expect("test store");
    let outcome = |id: &str| {
        db.query_row(
            "SELECT outcome FROM input_queue WHERE device_id = ?1 AND input_seq = 7",
            [id],
            |r| r.get::<_, i32>(0),
        )
        .expect("queued input")
    };
    assert_eq!(outcome(AWAY), 0);
    let new = hash("queue replacement");
    let id = format!("recovered-{}", handle(&new));
    let grant = proof(&key, &old, &new);
    accepted(&hub, &new, &grant, &setup, &id);
    assert_eq!(outcome(AWAY), horizon_sync_protocol::InputOutcome::Refused as i32);
    assert_eq!(outcome("sibling"), 0);
    assert!(closes(&mut clients[0]));
    drop(clients);
    drop(db);
    drop(hub);
    let hub = start_test_hub(&dir);
    refused(&hub, &new, &grant);
    assert_eq!(bearer_status(&hub, &old), Some(401));
    let welcome = open_session(&hub, &new, &id, DeviceRole::Full).expect("replacement");
    assert_eq!(welcome.acked_input_seq, 0);
}
