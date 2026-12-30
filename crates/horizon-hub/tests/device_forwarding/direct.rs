use horizon_sync_protocol::{
    CAPABILITY_DIRECT_DESKTOP_V1, DirectDesktopOperation as Operation, DirectDesktopOutcome as Outcome,
    DirectDesktopReply as Reply, DirectDesktopRequest as Request,
};

use super::*;

const RETIRED: &str = "desktop-stream-0aef348b-2395-4513-bab8-c987123456ef";
const TARGET: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";
const WAIT: Duration = Duration::from_secs(3);

fn participant(hub: &HubHandle, id: &str, node: &str, role: DeviceRole) -> ClientWs {
    let token = issue_tok(hub, id, id, role, node);
    let mut hello = mk_hello(id, node, role);
    hello.capabilities.push(CAPABILITY_DIRECT_DESKTOP_V1.into());
    let (ws, caps) = connect_client(hub.local_addr(), &token, hello);
    assert!(caps.iter().any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1));
    ws
}

fn next_request(ws: &mut ClientWs, op: Operation) -> Request {
    let Some(EnvelopePayload::DirectDesktopRequest(r)) =
        recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::DirectDesktopRequest(_)))
    else {
        panic!("expected a direct request")
    };
    assert_eq!(r.operation(), op);
    r
}

#[test]
fn sync_direct_desktop_authenticates_the_viewer_and_closes_on_live_revoke() {
    let (_tmp, _, hub) = start_test_hub();
    let mut publisher = participant(&hub, "source", "node", DeviceRole::Full);
    let mut viewer = participant(&hub, "viewer", "", DeviceRole::ViewAndApprove);
    let mut other = participant(&hub, "other", "", DeviceRole::Full);
    send_payload(
        &mut publisher,
        EnvelopePayload::NodePublish(device_publish("node", vec![device_panel("node", TARGET)])),
    );
    ping_pong_barrier(&mut publisher, 1);
    let req = Request {
        node_id: "node".into(),
        panel_id: TARGET.into(),
        request_id: 77,
        operation: Operation::Open as i32,
        proof_sha256: vec![4; 32],
        control: false,
        take_over: false,
    };
    send_payload(&mut viewer, EnvelopePayload::DirectDesktopRequest(req.clone()));
    let sent = next_request(&mut publisher, Operation::Open);
    assert_ne!(sent.request_id, req.request_id);
    assert_eq!(sent.proof_sha256, req.proof_sha256);
    let ready = Reply {
        node_id: "node".into(),
        panel_id: TARGET.into(),
        request_id: sent.request_id,
        outcome: Outcome::Ready as i32,
        ipv4: "100.64.0.2".into(),
        certificate_sha256: vec![12; 32],
        control: false,
        viewer_name: String::new(),
    };
    send_payload(&mut publisher, EnvelopePayload::DirectDesktopReply(ready.clone()));
    let answer = recv_until(&mut viewer, WAIT, |p| {
        matches!(p, EnvelopePayload::DirectDesktopReply(_))
    });
    assert_eq!(
        answer,
        Some(EnvelopePayload::DirectDesktopReply(Reply {
            request_id: req.request_id,
            ..ready
        }))
    );
    send_payload(&mut other, EnvelopePayload::DirectDesktopRequest(req));
    let denied = recv_until(&mut other, WAIT, |p| {
        matches!(p, EnvelopePayload::DirectDesktopReply(_))
    });
    assert!(matches!(denied, Some(EnvelopePayload::DirectDesktopReply(r))
        if r.outcome() == Outcome::Unavailable && r.ipv4.is_empty()));
    assert!(hub.revoke_device("viewer").expect("revoke viewer"));
    let end = next_request(&mut publisher, Operation::Close);
    assert_eq!(end.request_id, sent.request_id);
    assert!(end.proof_sha256.is_empty());
    hub.stop();
}

#[test]
fn sync_direct_desktop_rejects_relay_input_before_sqlite() {
    for id in [TARGET, RETIRED] {
        assert_no_input_row(id);
    }
}

fn assert_no_input_row(id: &str) {
    let (_tmp, path, hub) = start_test_hub();
    let mut viewer = older_peer(&hub, "viewer", "");
    send_payload(
        &mut viewer,
        EnvelopePayload::ClientInput(ClientInput {
            device_id: "viewer".into(),
            input_seq: 1,
            target_node_id: "node".into(),
            target_panel_id: id.into(),
            payload: Some(ClientInputPayload::DeviceAction(DeviceAction {
                action: Some(DeviceActionKind::Key(DeviceKeyAction { keysym: 32, down: true })),
            })),
            ..Default::default()
        }),
    );
    let refused = recv_until(&mut viewer, WAIT, |p| matches!(p, EnvelopePayload::Error(_)));
    assert!(matches!(refused, Some(EnvelopePayload::Error(e)) if e.fatal && e.code == "invalid_frame"));
    let db = rusqlite::Connection::open(path).expect("temporary hub database");
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM input_queue", [], |row| row.get(0))
        .expect("query");
    assert_eq!(count, 0);
    hub.stop();
}

fn older_peer(hub: &HubHandle, id: &str, node: &str) -> ClientWs {
    let token = issue_tok(hub, id, id, DeviceRole::Full, node);
    connect_client(hub.local_addr(), &token, mk_hello(id, node, DeviceRole::Full)).0
}

#[test]
fn sync_direct_desktop_older_peer_can_watch_the_foreground_but_cannot_relay_a_retired_share() {
    const SCREEN: &str = horizon_sync_protocol::DESKTOP_STREAM_PANEL_ID;
    let (_tmp, _, hub) = start_test_hub();
    let mut publisher = older_peer(&hub, "source", "node");
    let mut viewer = older_peer(&hub, "viewer", "");
    let mut old = device_panel("node", RETIRED);
    old.device_meta.as_mut().expect("metadata").desktop_control = true;
    send_payload(
        &mut publisher,
        EnvelopePayload::NodePublish(device_publish("node", vec![old, device_panel("node", SCREEN)])),
    );
    let summary = recv_until(
        &mut viewer,
        WAIT,
        |msg| matches!(msg, EnvelopePayload::BoardSummary(board) if board.panels.iter().any(|p| p.panel_id == RETIRED)),
    );
    let Some(EnvelopePayload::BoardSummary(board)) = summary else {
        panic!("missing retired panel");
    };
    let meta = board
        .panels
        .iter()
        .find(|p| p.panel_id == RETIRED)
        .and_then(|p| p.device_meta.as_ref())
        .expect("metadata");
    assert!(!meta.connected && !meta.desktop_control && meta.view_only);

    send_payload(
        &mut viewer,
        EnvelopePayload::DeviceWatch(DeviceWatch {
            targets: [RETIRED, SCREEN]
                .map(|id| DeviceWatchTarget {
                    node_id: "node".into(),
                    panel_id: id.into(),
                    max_fps: 10,
                    max_width: 640,
                    max_height: 360,
                    ..Default::default()
                })
                .into(),
        }),
    );
    assert_eq!(recv_demand(&mut publisher, 1).panel_id, SCREEN);
    send_payload(
        &mut publisher,
        EnvelopePayload::DeviceFrame(jpeg_frame("node", SCREEN, 1, 128)),
    );
    assert_eq!(recv_frame(&mut viewer).panel_id, SCREEN);
    send_payload(
        &mut publisher,
        EnvelopePayload::DeviceFrame(jpeg_frame("node", RETIRED, 2, 128)),
    );
    let refused = recv_until(&mut publisher, WAIT, |p| {
        matches!(p, EnvelopePayload::DeviceWatchDemand(_) | EnvelopePayload::Error(_))
    });
    assert!(matches!(refused, Some(EnvelopePayload::Error(e)) if e.fatal && e.code == "invalid_frame"));
    hub.stop();
}
