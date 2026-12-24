//! Which away devices count as present for push alerts, over real sessions.

use std::net::TcpStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, PushTargetRequest, build_bearer_ws_request, start_hub};
use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, CAPABILITY_PUSH_TARGET_V1, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION,
    PushTargetClear, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

type Ws = WebSocket<TcpStream>;

fn send(ws: &mut Ws, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn connect(hub: &HubHandle, token: &str, device_id: &str, capabilities: &[&str]) -> Ws {
    let url = format!("ws://{}/sync", hub.local_addr());
    let request = build_bearer_ws_request(&url, token).expect("request");
    let stream = TcpStream::connect(hub.local_addr()).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let (mut ws, _) = client_with_config(request, stream, None).expect("handshake");
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        display_name: "Away".into(),
        role: DeviceRole::ViewAndApprove as i32,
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
