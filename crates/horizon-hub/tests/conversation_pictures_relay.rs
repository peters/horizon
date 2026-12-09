use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1,
    CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE, ConversationPictureCancel, ConversationPictureChunk,
    ConversationPictureFormat, ConversationPictureOutcome, ConversationPictureRequest, ConversationSubscribe,
    DeviceRole, EnvelopePayload, Hello, NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, SyncEnvelope, Welcome,
    WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope, has_conversation_pictures_capabilities,
};
use tempfile::tempdir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

const TIMEOUT: Duration = Duration::from_secs(10);

fn pic_caps() -> Vec<String> {
    vec![
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        CAPABILITY_CONVERSATION_PICTURES_V1.into(),
    ]
}

fn convo_only_caps() -> Vec<String> {
    vec![
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
    ]
}

fn issue_tok(hub: &HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn send_env(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn wait_for<T>(ws: &mut ClientWs, mut pred: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                if let Ok(env) = decode_and_sanitize_envelope(&bytes)
                    && let Some(p) = env.payload
                    && let Some(found) = pred(p)
                {
                    return found;
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => panic!("unexpected ws error: {e}"),
        }
    }
    panic!("timed out waiting for expected envelope");
}

fn connect_peer(
    addr: SocketAddr,
    token: &str,
    device_id: &str,
    node_id: &str,
    role: DeviceRole,
    capabilities: Vec<String>,
) -> (ClientWs, Welcome) {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("req");
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(25)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    }
    send_env(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.into(),
            node_id: node_id.into(),
            display_name: device_id.into(),
            color_idx: 0,
            role: role as i32,
            capabilities,
            known_store_id: String::new(),
        }),
    );
    let welcome = wait_for(&mut ws, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w),
        _ => None,
    });
    (ws, welcome)
}

fn publish_panel(node_ws: &mut ClientWs, node_id: &str, panel_id: &str) {
    send_env(
        node_ws,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: node_id.into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: node_id.into(),
                workspace_id: "ws-1".into(),
                name: "Work".into(),
                cwd: "/home/demo".into(),
                ..WorkspaceSummary::default()
            }],
            panels: vec![PanelSummary {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                workspace_id: "ws-1".into(),
                name: "Agent".into(),
                title: "Agent".into(),
                kind: PanelKind::Claude as i32,
                rows: 24,
                cols: 80,
                epoch: 1,
                ..PanelSummary::default()
            }],
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
        }),
    );
}

#[test]
fn hub_relays_conversation_picture_chunks_and_rewrites_request_id() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::ViewAndApprove, "");

    let (mut node_ws, node_welcome) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    assert!(has_conversation_pictures_capabilities(&node_welcome.capabilities));
    publish_panel(&mut node_ws, "node-1", "panel-1");

    let (mut away_ws, away_welcome) =
        connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::ViewAndApprove, pic_caps());
    assert!(has_conversation_pictures_capabilities(&away_welcome.capabilities));

    // Subscribe to panel-1 first.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
        }),
    );
    let _sub_at_node = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    });

    // Away requests picture with client request_id = 777.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationPictureRequest(ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 777,
            subscriber_id: 0,
            stream_epoch: 42,
            revision: 3,
            block_id: 10,
            embed_index: 0,
            max_side: 1_200,
        }),
    );
    let forwarded = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    assert_ne!(forwarded.request_id, 777, "hub must rewrite request_id");
    assert_ne!(forwarded.subscriber_id, 0, "hub must set subscriber_id");

    // Home replies with 2 chunks.
    for (seq, last, data) in [(0u32, false, vec![1u8, 2, 3]), (1u32, true, vec![4u8, 5])] {
        send_env(
            &mut node_ws,
            EnvelopePayload::ConversationPictureChunk(ConversationPictureChunk {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: forwarded.request_id,
                subscriber_id: forwarded.subscriber_id,
                seq,
                data,
                last,
                total_bytes: 5,
                original_width: 800,
                original_height: 600,
                encoded_width: 800,
                encoded_height: 600,
                format: ConversationPictureFormat::Png as i32,
                outcome: ConversationPictureOutcome::Ok as i32,
            }),
        );
    }

    let c0 = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    let c1 = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(c0.request_id, 777);
    assert_eq!(c0.subscriber_id, 0);
    assert_eq!(c0.seq, 0);
    assert_eq!(c0.data, vec![1, 2, 3]);
    assert!(!c0.last);
    assert_eq!(c1.request_id, 777);
    assert_eq!(c1.subscriber_id, 0);
    assert_eq!(c1.seq, 1);
    assert_eq!(c1.data, vec![4, 5]);
    assert!(c1.last);
}

fn pic_req(request_id: u64) -> EnvelopePayload {
    EnvelopePayload::ConversationPictureRequest(ConversationPictureRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id,
        subscriber_id: 0,
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_side: 0,
    })
}

#[test]
fn hub_enforces_conversation_picture_limits_direction_capabilities_and_cancel() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");

    // 1. Old home without conversation-pictures-v1: hub replies NotAllowed without forwarding.
    let (mut old_node_ws, _) = connect_peer(
        addr,
        &node_tok,
        "home-dev",
        "node-1",
        DeviceRole::Full,
        convo_only_caps(),
    );
    publish_panel(&mut old_node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
        }),
    );
    let _ = wait_for(&mut old_node_ws, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    });
    send_env(&mut away_ws, pic_req(1));
    let denied = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(denied.outcome, ConversationPictureOutcome::NotAllowed as i32);
    drop(old_node_ws);

    // 2. Capable home: enforce in-flight limit (4) and cancel forwarding.
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let _ = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    });

    for req_id in 10..(10 + CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE as u64) {
        send_env(&mut away_ws, pic_req(req_id));
        let _ = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(r) => Some(r),
            _ => None,
        });
    }

    // 5th concurrent request returns Busy immediately.
    send_env(&mut away_ws, pic_req(99));
    let busy = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(busy.request_id, 99);
    assert_eq!(busy.outcome, ConversationPictureOutcome::Busy as i32);

    // Cancel request 10 -> forwarded to home.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 10,
            subscriber_id: 0,
        }),
    );
    let cancel_at_node = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(cancel_at_node.panel_id, "panel-1");
}
