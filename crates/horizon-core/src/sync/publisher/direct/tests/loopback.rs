//! Exercise the real hub and publisher without SSH, a local display, or a video library.
use std::net::TcpStream;
use std::time::Instant;

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms, ws_transport_config};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_DEVICE_VIDEO_V1,
    CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1, DeviceRole, Hello, MAX_CAPABILITIES,
    MAX_WELCOME_CAPABILITIES, PROTOCOL_VERSION, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

use super::{
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1, EnvelopePayload, Helper, Operation, Outcome,
    PANEL, WAIT, request,
};
use crate::sync::device_video::VideoCapabilities;
use crate::sync::{
    DeviceMirrorVideoCodec, SyncPublisher, SyncPublisherConfig, connect_node_ws, node_hello_capabilities,
};

fn credentials(hub: &HubHandle, id: &str, node: &str) -> String {
    hub.with_store(|store| {
        store
            .issue_device(id, id, DeviceRole::Full, node, unix_now_ms())
            .unwrap()
            .bearer_token
            .to_string()
    })
}

fn publisher_config(hub: &HubHandle) -> SyncPublisherConfig {
    let url = format!("ws://{}/sync", hub.local_addr());
    let mut config = SyncPublisherConfig::new(&url, &credentials(hub, "sender", "node"), "sender", "node", "Test");
    config.enable_conversation_sync = true;
    config.device_mirror.video_codec = DeviceMirrorVideoCodec::Jpeg;
    config
}

#[test]
fn sync_direct_desktop_negotiates_full_publisher_within_capability_limits() {
    let root = tempfile::tempdir().unwrap();
    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        root.path().join("hub.sqlite"),
    ))
    .unwrap();
    let config = publisher_config(&hub);
    let video = VideoCapabilities {
        device_video: true,
        browser_video: true,
    };
    let hello = node_hello_capabilities(video, true);
    assert!(hello.len() <= MAX_CAPABILITIES);
    assert!(hello.iter().any(|c| c == CAPABILITY_GITHUB_REFERENCES_V1));
    let (_socket, welcome) = connect_node_ws(&config, "", video).unwrap();
    assert!(welcome.capabilities.len() <= MAX_WELCOME_CAPABILITIES);
    for token in [
        CAPABILITY_DIRECT_DESKTOP_V1,
        CAPABILITY_DIRECT_DESKTOP_VIEWERS_V1,
        CAPABILITY_CONVERSATION_FILES_V1,
        CAPABILITY_PANEL_FILE_TRANSFER_V1,
        CAPABILITY_DEVICE_VIDEO_V1,
    ] {
        assert!(hello.iter().any(|c| c == token));
        assert!(welcome.capabilities.iter().any(|c| c == token));
    }
    hub.stop();
}

fn send(viewer: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).unwrap();
    viewer.send(Message::Binary(bytes.into())).unwrap();
}

fn wait_for(viewer: &mut WebSocket<TcpStream>, mut expected: impl FnMut(&EnvelopePayload) -> bool) {
    let limit = Instant::now() + WAIT;
    while Instant::now() < limit {
        if let Message::Binary(bytes) = viewer.read().unwrap() {
            let frame = decode_and_sanitize_envelope(&bytes).unwrap().payload.unwrap();
            assert!(!matches!(frame, EnvelopePayload::DeviceFrame(_)));
            if expected(&frame) {
                return;
            }
        }
    }
    panic!("expected direct desktop signal");
}

#[test]
fn sync_direct_desktop_hub_revocation_reaches_approved_managed_helper() {
    let root = tempfile::tempdir().unwrap();
    let hub = start_hub(&HubConfig::new(
        "127.0.0.1:0".parse().unwrap(),
        root.path().join("hub.sqlite"),
    ))
    .unwrap();
    let mut helper = Helper::approved();
    let mut publisher = SyncPublisher::start(publisher_config(&hub)).unwrap();
    publisher.set_catalog(helper.catalog());

    let tcp = TcpStream::connect(hub.local_addr()).unwrap();
    tcp.set_read_timeout(Some(WAIT)).unwrap();
    let url = format!("ws://{}/sync", hub.local_addr());
    let req = build_bearer_ws_request(&url, &credentials(&hub, "viewer", "")).unwrap();
    let (mut viewer, _) = client_with_config(req, tcp, Some(ws_transport_config())).unwrap();
    send(
        &mut viewer,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            role: DeviceRole::Full as i32,
            display_name: "Test".into(),
            device_id: "viewer".into(),
            capabilities: vec![CAPABILITY_DEVICE_FRAMES_V1.into(), CAPABILITY_DIRECT_DESKTOP_V1.into()],
            ..Default::default()
        }),
    );
    wait_for(&mut viewer, |msg| {
        matches!(msg, EnvelopePayload::Welcome(w) if
        w.capabilities.iter().any(|c|c==CAPABILITY_DIRECT_DESKTOP_V1))
    });
    wait_for(&mut viewer, |msg| {
        matches!(msg, EnvelopePayload::BoardSummary(board) if
        board.panels.iter().any(|p|p.panel_id==PANEL && p.device_meta.as_ref().is_some_and(|m|m.desktop_control)))
    });
    send(
        &mut viewer,
        EnvelopePayload::DirectDesktopRequest(request(Operation::Open)),
    );
    helper.expect(&format!("OPEN 1 control {}", "07".repeat(32)));
    helper.write(&format!("OFFER 1 100.64.0.3 control {}", "ef".repeat(32)));
    wait_for(&mut viewer, |msg| {
        matches!(msg, EnvelopePayload::DirectDesktopReply(r)
        if r.outcome()==Outcome::Ready && r.request_id==47 && r.control && r.certificate_sha256==[0xef;32])
    });
    assert!(hub.revoke_device("viewer").unwrap());
    helper.expect("CLOSE 1");
    assert!(helper.desktop.viewers().is_empty());
    assert!(publisher.shutdown(std::time::Duration::from_secs(2)));
    helper.stop();
    hub.stop();
}
