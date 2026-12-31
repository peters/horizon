//! Which away devices count as present for push alerts, over real sessions.

use std::net::TcpStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, PushTargetRequest, build_bearer_ws_request, start_hub};
use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, CAPABILITY_PUSH_TARGET_V1, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION,
    PushAlertCommand, PushAlertCommandKind, PushAlertPullRequest, PushAlertState, PushTargetClear, SyncEnvelope,
    decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

type Ws = WebSocket<TcpStream>;

fn send(ws: &mut Ws, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect(hub: &HubHandle, token: &str, device_id: &str, capabilities: &[&str]) -> Ws {
    connect_with_role(hub, token, device_id, DeviceRole::ViewAndApprove, capabilities)
}

fn connect_with_role(hub: &HubHandle, token: &str, device_id: &str, role: DeviceRole, capabilities: &[&str]) -> Ws {
    let url = format!("ws://{}/sync", hub.local_addr());
    let request = build_bearer_ws_request(&url, token).expect("request");
    let stream = TcpStream::connect(hub.local_addr()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let (mut ws, _) = client_with_config(request, stream, None).expect("handshake");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        display_name: "Away".into(),
        role: role as i32,
        capabilities: capabilities.iter().map(|cap| (*cap).to_owned()).collect(),
        ..Default::default()
    };
    send(&mut ws, EnvelopePayload::Hello(hello));
    loop {
        if let Message::Binary(bytes) = ws.read().expect("read")
            && let Some(EnvelopePayload::Welcome(_)) = decode_and_sanitize_envelope(&bytes).expect("decode").payload
        {
            return ws;
        }
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_session_that_only_refreshes_push_state_is_online_but_not_present() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("bind"), dir.path().join("hub.sqlite"));
    let (tx, calls) = mpsc::sync_channel(8);
    cfg.push_target = Some(("home-1".into(), tx));
    let hub = start_hub(&cfg).expect("start hub");
    let token = |device_id: &str| {
        hub.with_store(|store| store.issue_device(device_id, "Away", DeviceRole::ViewAndApprove, "", 1_000))
            .expect("issue device")
            .bearer_token
    };
    let (first, second) = (token("away-1"), token("away-2"));

    let mut refresher = connect(&hub, first.as_str(), "away-1", &[CAPABILITY_PUSH_TARGET_V1]);
    wait_for("the refresher is online", || hub.online_device_count_excluding("") == 1);
    assert!(!hub.away_device_present(Some("away-1")));
    assert!(!hub.away_device_present(None));

    // The home gets the device of the authenticated session, although the request names no device.
    send(
        &mut refresher,
        EnvelopePayload::PushTargetClear(PushTargetClear {
            node_id: "home-1".into(),
        }),
    );
    let clear = loop {
        let call = calls.recv_timeout(Duration::from_secs(5)).expect("push target call");
        if matches!(call.request(), PushTargetRequest::Clear(_)) {
            break call;
        }
    };
    assert_eq!(clear.device_id(), "away-1");

    let person = [CAPABILITY_PUSH_TARGET_V1, CAPABILITY_FOLDER_LIST_V1];
    let other = connect(&hub, second.as_str(), "away-2", &person);
    wait_for("the other device is present", || {
        hub.away_device_present(Some("away-2"))
    });
    assert_eq!(hub.online_device_count_excluding(""), 2);
    assert!(hub.away_device_present(None));
    assert!(!hub.away_device_present(Some("away-1")));

    let owner = connect(&hub, first.as_str(), "away-1", &person);
    wait_for("the owner is present", || hub.away_device_present(Some("away-1")));
    assert_eq!(hub.online_device_count_excluding(""), 2);

    drop(owner);
    wait_for("the owner went away", || !hub.away_device_present(Some("away-1")));
    assert!(hub.away_device_present(Some("away-2")));
    drop(other);
    wait_for("each person went away", || !hub.away_device_present(None));

    // An earlier client can send no capability at all. It keeps its presence.
    let earlier = connect(&hub, second.as_str(), "away-2", &[]);
    wait_for("the earlier client is present", || {
        hub.away_device_present(Some("away-2"))
    });
    drop(earlier);
}

#[test]
fn full_and_view_and_approve_devices_send_watch_commands_and_receive_state_broadcast() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("bind"), dir.path().join("hub.sqlite"));
    let (tx, calls) = mpsc::sync_channel(16);
    cfg.push_target = Some(("home-1".into(), tx));
    let hub = start_hub(&cfg).expect("start hub");
    let open = |id: &str, role: DeviceRole| -> Ws {
        let tok = hub
            .with_store(|s| s.issue_device(id, "Away", role, "", 1_000))
            .expect("issue")
            .bearer_token;
        connect_with_role(&hub, tok.as_str(), id, role, &[CAPABILITY_PUSH_TARGET_V1])
    };
    let mut full_ws = open("away-full", DeviceRole::Full);
    let mut view_ws = open("away-view", DeviceRole::ViewAndApprove);

    let next_cmd = || loop {
        let call = calls.recv_timeout(Duration::from_secs(5)).expect("call");
        if matches!(call.request(), PushTargetRequest::Command(_)) {
            return call;
        }
        call.finish(PushAlertState {
            node_id: "home-1".into(),
            watches_pull_requests: true,
            ..Default::default()
        });
    };
    let recv_matching = |ws: &mut Ws, pred: &dyn Fn(&PushAlertState) -> bool| -> PushAlertState {
        for _ in 0..32 {
            if let Message::Binary(bytes) = ws.read().expect("read")
                && let Some(EnvelopePayload::PushAlertState(state)) =
                    decode_and_sanitize_envelope(&bytes).expect("decode").payload
                && pred(&state)
            {
                return state;
            }
        }
        panic!("missing expected PushAlertState");
    };

    let watch = PushAlertCommand {
        node_id: "home-1".into(),
        request_id: "req-w1".into(),
        kind: PushAlertCommandKind::WatchPullRequest as i32,
        repository: "example/app".into(),
        number: 7,
        ..Default::default()
    };
    send(&mut view_ws, EnvelopePayload::PushAlertCommand(watch.clone()));
    let view_call = next_cmd();
    assert_eq!(view_call.device_id(), "away-view");
    assert_eq!(view_call.request(), &PushTargetRequest::Command(watch));
    let watched = PushAlertState {
        node_id: "home-1".into(),
        acked_request_ids: vec!["req-w1".into()],
        watched_pull_requests: vec![PushAlertPullRequest {
            repository: "example/app".into(),
            number: 7,
        }],
        watches_pull_requests: true,
        ..Default::default()
    };
    view_call.finish(watched.clone());
    assert_eq!(hub.broadcast_push_alert_state(&watched), 2);
    let seen_by_full = recv_matching(&mut full_ws, &|s| s.watched_pull_requests.len() == 1);
    assert!(seen_by_full.watches_pull_requests && seen_by_full.watched_pull_requests[0].number == 7);

    let unwatch = PushAlertCommand {
        node_id: "home-1".into(),
        request_id: "req-u1".into(),
        kind: PushAlertCommandKind::UnwatchPullRequest as i32,
        repository: "example/app".into(),
        number: 7,
        ..Default::default()
    };
    send(&mut full_ws, EnvelopePayload::PushAlertCommand(unwatch.clone()));
    let full_call = next_cmd();
    assert_eq!(full_call.device_id(), "away-full");
    assert_eq!(full_call.request(), &PushTargetRequest::Command(unwatch));
    let cleared = PushAlertState {
        node_id: "home-1".into(),
        acked_request_ids: vec!["req-w1".into(), "req-u1".into()],
        watches_pull_requests: true,
        ..Default::default()
    };
    full_call.finish(cleared.clone());
    assert_eq!(hub.broadcast_push_alert_state(&cleared), 2);
    let seen_by_view = recv_matching(&mut view_ws, &|s| {
        s.watched_pull_requests.is_empty() && s.acked_request_ids.iter().any(|id| id == "req-u1")
    });
    assert!(seen_by_view.watches_pull_requests);
}

#[test]
fn only_the_owner_of_the_push_target_learns_that_the_alerts_go_to_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("bind"), dir.path().join("hub.sqlite"));
    let (tx, calls) = mpsc::sync_channel(16);
    cfg.push_target = Some(("home-1".into(), tx));
    let hub = start_hub(&cfg).expect("start hub");
    let state = |board: u64, owner: &str| PushAlertState {
        node_id: "home-1".into(),
        target_configured: true,
        acked_request_ids: vec![format!("req-{board}")],
        target_device_id: owner.into(),
        ..Default::default()
    };
    let open = |id: &str| -> Ws {
        let token = hub
            .with_store(|s| s.issue_device(id, "Away", DeviceRole::Full, "", 1_000))
            .expect("issue")
            .bearer_token;
        let ws = connect_with_role(&hub, token.as_str(), id, DeviceRole::Full, &[CAPABILITY_PUSH_TARGET_V1]);
        // The first state is the reply to a call of the device, and the later ones are broadcasts.
        let call = calls.recv_timeout(Duration::from_secs(5)).expect("snapshot call");
        assert_eq!(call.device_id(), id);
        call.finish(state(0, "away-a"));
        ws
    };
    let mut first = open("away-a");
    let mut second = open("away-b");

    let owner_in_state = |ws: &mut Ws, board: u64| -> String {
        let request = format!("req-{board}");
        for _ in 0..32 {
            if let Message::Binary(bytes) = ws.read().expect("read")
                && let Some(EnvelopePayload::PushAlertState(state)) =
                    decode_and_sanitize_envelope(&bytes).expect("decode").payload
                && state.acked_request_ids.contains(&request)
            {
                assert!(state.target_configured, "each device learns that a target is there");
                return state.target_device_id;
            }
        }
        panic!("missing expected PushAlertState");
    };
    assert_eq!(owner_in_state(&mut first, 0), "away-a");
    assert_eq!(owner_in_state(&mut second, 0), "");

    assert_eq!(hub.broadcast_push_alert_state(&state(1, "away-b")), 2);
    assert_eq!(owner_in_state(&mut first, 1), "");
    assert_eq!(owner_in_state(&mut second, 1), "away-b");
    hub.stop();
}
