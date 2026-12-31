use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1,
    CAPABILITY_REPO_CLONE_V1, CONVERSATION_PICTURE_CHUNK_BYTES, CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE,
    CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW, ConversationFallbackReason, ConversationFull,
    ConversationPictureCancel, ConversationPictureChunk, ConversationPictureFormat, ConversationPictureOutcome,
    ConversationPictureRequest, ConversationSubscribe, ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello,
    NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, Ping, RepoSearchReply, RepoSearchRequest, RepoSearchRow,
    RepoSearchStatus, SyncEnvelope, Welcome, WorkspaceSummary, conversation_picture_error_chunk,
    decode_and_sanitize_envelope, encode_envelope, has_conversation_pictures_capabilities,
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
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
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
            ..Default::default()
        }),
    );
    let welcome = wait_for(&mut ws, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w),
        _ => None,
    });
    (ws, welcome)
}

fn ping_pong_barrier(ws: &mut ClientWs, seq: u64) {
    send_env(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    wait_for(ws, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == seq => Some(()),
        _ => None,
    });
}

fn send_node_publish(node_ws: &mut ClientWs, node_id: &str, catalog_rev: u64, panel_ids: &[&str]) {
    send_env(
        node_ws,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: node_id.into(),
            catalog_rev,
            workspaces: vec![WorkspaceSummary {
                node_id: node_id.into(),
                workspace_id: "ws-1".into(),
                name: "Work".into(),
                cwd: "/home/demo".into(),
                ..WorkspaceSummary::default()
            }],
            panels: panel_ids
                .iter()
                .map(|panel_id| PanelSummary {
                    node_id: node_id.into(),
                    panel_id: (*panel_id).into(),
                    workspace_id: "ws-1".into(),
                    name: "Agent".into(),
                    title: "Agent".into(),
                    kind: PanelKind::Claude as i32,
                    rows: 24,
                    cols: 80,
                    epoch: 1,
                    ..PanelSummary::default()
                })
                .collect(),
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        }),
    );
}

fn publish_panels(node_ws: &mut ClientWs, node_id: &str, catalog_rev: u64, panel_ids: &[&str]) {
    send_node_publish(node_ws, node_id, catalog_rev, panel_ids);
    let _ = wait_for(node_ws, |p| match p {
        EnvelopePayload::BoardSummary(b)
            if panel_ids
                .iter()
                .all(|pid| b.panels.iter().any(|p| p.node_id == node_id && p.panel_id == *pid)) =>
        {
            Some(b)
        }
        _ => None,
    });
}

fn publish_panel(node_ws: &mut ClientWs, node_id: &str, panel_id: &str) {
    publish_panels(node_ws, node_id, 1, &[panel_id]);
}

fn ok_chunk_for(
    panel_id: &str,
    request_id: u64,
    subscriber_id: u64,
    seq: u32,
    last: bool,
    data: Vec<u8>,
    total_bytes: u32,
) -> EnvelopePayload {
    EnvelopePayload::ConversationPictureChunk(ConversationPictureChunk {
        node_id: "node-1".into(),
        panel_id: panel_id.into(),
        request_id,
        subscriber_id,
        seq,
        data,
        last,
        total_bytes,
        original_width: 800,
        original_height: 600,
        encoded_width: 800,
        encoded_height: 600,
        format: ConversationPictureFormat::Png as i32,
        outcome: ConversationPictureOutcome::Ok as i32,
    })
}

fn subscribe_panel(away_ws: &mut ClientWs, node_ws: &mut ClientWs, panel_id: &str) -> u64 {
    send_env(
        away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-1".into(),
            panel_id: panel_id.into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
            tail: None,
        }),
    );
    let sub = wait_for(node_ws, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) if s.panel_id == panel_id => Some(s),
        _ => None,
    });
    sub.subscriber_id
}

fn pic_req_panel_epoch(panel_id: &str, request_id: u64, stream_epoch: u64) -> EnvelopePayload {
    EnvelopePayload::ConversationPictureRequest(ConversationPictureRequest {
        node_id: "node-1".into(),
        panel_id: panel_id.into(),
        request_id,
        subscriber_id: 0,
        stream_epoch,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_side: 0,
    })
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
            tail: None,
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
            tail: None,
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
    send_node_publish(&mut node_ws, "node-1", 1, &["panel-1"]);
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

#[test]
fn hub_picture_chunks_and_errors_survive_full_away_control_queue() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    // Pause away outbound and completely fill its 512-entry control_queue with Pong replies.
    assert_eq!(hub.set_device_outbound_paused("away-dev", true), 1);
    for seq in 1..=530u64 {
        send_env(
            &mut away_ws,
            EnvelopePayload::Ping(Ping {
                seq,
                sent_at_ms: seq,
                node_health: None,
            }),
        );
    }

    // While control_queue is full, send both a valid picture request and an unsubscribed request.
    send_env(&mut away_ws, pic_req(100));
    send_env(&mut away_ws, pic_req_panel_epoch("panel-other", 101, 1));
    let forwarded = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });

    // Home sends a 2-chunk picture while away's control_queue is still full.
    send_env(
        &mut node_ws,
        ok_chunk_for(
            "panel-1",
            forwarded.request_id,
            forwarded.subscriber_id,
            0,
            false,
            vec![1, 2, 3],
            5,
        ),
    );
    send_env(
        &mut node_ws,
        ok_chunk_for(
            "panel-1",
            forwarded.request_id,
            forwarded.subscriber_id,
            1,
            true,
            vec![4, 5],
            5,
        ),
    );

    // Ensure the hub has ingested both picture chunks before unpausing away outbound.
    ping_pong_barrier(&mut node_ws, 1);

    // Resume away outbound and verify zero drops: both chunks in order plus NotAllowed for 101.
    assert_eq!(hub.set_device_outbound_paused("away-dev", false), 1);
    let mut got_c0 = false;
    let mut got_c1 = false;
    let mut got_denied = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline && !(got_c0 && got_c1 && got_denied) {
        let chunk = wait_for(&mut away_ws, |p| match p {
            EnvelopePayload::ConversationPictureChunk(c) => Some(c),
            _ => None,
        });
        match chunk.request_id {
            100 if chunk.seq == 0 && !chunk.last => {
                assert_eq!(chunk.data, vec![1, 2, 3]);
                got_c0 = true;
            }
            100 if chunk.seq == 1 && chunk.last => {
                assert_eq!(chunk.data, vec![4, 5]);
                got_c1 = true;
            }
            101 => {
                assert_eq!(chunk.outcome, ConversationPictureOutcome::NotAllowed as i32);
                assert!(chunk.last);
                got_denied = true;
            }
            other => panic!("unexpected chunk for request {other}: {chunk:?}"),
        }
    }
    assert!(got_c0 && got_c1 && got_denied);
}

#[test]
fn hub_picture_data_queue_overflow_ends_relay_with_busy_and_cancels_home() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    // Start 3 concurrent picture requests, then pause away outbound so data chunks accumulate.
    let mut forwarded = Vec::new();
    for req_id in [1u64, 2, 3] {
        send_env(&mut away_ws, pic_req(req_id));
        forwarded.push(wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(r) => Some(r),
            _ => None,
        }));
    }
    assert_eq!(hub.set_device_outbound_paused("away-dev", true), 1);

    // Fill the 12-chunk data lane with 5 chunks for req 1, 5 for req 2, and 2 for req 3.
    let small = vec![0xAA; 16];
    for seq in 0..5u32 {
        send_env(
            &mut node_ws,
            ok_chunk_for(
                "panel-1",
                forwarded[0].request_id,
                forwarded[0].subscriber_id,
                seq,
                seq == 4,
                small.clone(),
                80,
            ),
        );
        send_env(
            &mut node_ws,
            ok_chunk_for(
                "panel-1",
                forwarded[1].request_id,
                forwarded[1].subscriber_id,
                seq,
                seq == 4,
                small.clone(),
                80,
            ),
        );
    }
    for seq in 0..3u32 {
        send_env(
            &mut node_ws,
            ok_chunk_for(
                "panel-1",
                forwarded[2].request_id,
                forwarded[2].subscriber_id,
                seq,
                seq == 2,
                small.clone(),
                48,
            ),
        );
    }

    // The 13th chunk (req 3, seq 2) overflows the data lane -> hub cancels req 3 on home.
    let cancel = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(cancel.request_id, forwarded[2].request_id);

    // Resume away outbound: req 3 must receive a guaranteed terminal Busy chunk (no silent drop).
    assert_eq!(hub.set_device_outbound_paused("away-dev", false), 1);
    let busy = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) if c.request_id == 3 => Some(c),
        _ => None,
    });
    assert_eq!(busy.outcome, ConversationPictureOutcome::Busy as i32);
    assert!(busy.last);
}

#[test]
fn hub_panel_close_cancels_in_flight_picture_frees_slot_and_sends_not_found() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panels(&mut node_ws, "node-1", 1, &["panel-1", "panel-2"]);
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-2");

    // Fill all 4 in-flight slots on panel-1.
    let mut relay_ids = Vec::new();
    for req_id in 10..(10 + CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE as u64) {
        send_env(&mut away_ws, pic_req_panel_epoch("panel-1", req_id, 1));
        let fwd = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(r) => Some(r),
            _ => None,
        });
        relay_ids.push(fwd.request_id);
    }

    // Home closes panel-1 by publishing a catalog with only panel-2.
    send_node_publish(&mut node_ws, "node-1", 2, &["panel-2"]);

    // Home must receive ConversationPictureCancel for all 4 relays of panel-1.
    let mut cancelled_ids = Vec::new();
    for _ in 0..relay_ids.len() {
        let c = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureCancel(c) => Some(c),
            _ => None,
        });
        assert_eq!(c.panel_id, "panel-1");
        cancelled_ids.push(c.request_id);
    }
    cancelled_ids.sort_unstable();
    relay_ids.sort_unstable();
    assert_eq!(cancelled_ids, relay_ids);

    // Away must receive terminal NotFound chunks for all 4 requests and PanelClosed fallback.
    let mut not_found_ids = Vec::new();
    let mut saw_panel_closed = false;
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline && (not_found_ids.len() < 4 || !saw_panel_closed) {
        let ev = wait_for(&mut away_ws, |p| match p {
            EnvelopePayload::ConversationPictureChunk(c) => Some(EnvelopePayload::ConversationPictureChunk(c)),
            EnvelopePayload::ConversationFallback(f) => Some(EnvelopePayload::ConversationFallback(f)),
            _ => None,
        });
        match ev {
            EnvelopePayload::ConversationPictureChunk(c) => {
                assert_eq!(c.outcome, ConversationPictureOutcome::NotFound as i32);
                assert!(c.last);
                not_found_ids.push(c.request_id);
            }
            EnvelopePayload::ConversationFallback(f)
                if f.panel_id == "panel-1" && f.reason == ConversationFallbackReason::PanelClosed as i32 =>
            {
                saw_panel_closed = true;
            }
            _ => {}
        }
    }
    not_found_ids.sort_unstable();
    assert_eq!(not_found_ids, vec![10, 11, 12, 13]);
    assert!(saw_panel_closed);

    // In-flight slots were freed immediately: a new request on panel-2 is forwarded to home.
    send_env(&mut away_ws, pic_req_panel_epoch("panel-2", 99, 1));
    let next_fwd = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    assert_eq!(next_fwd.panel_id, "panel-2");
}

#[test]
fn hub_unsubscribe_cancels_in_flight_picture_and_frees_slot() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panels(&mut node_ws, "node-1", 1, &["panel-1", "panel-2"]);
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-2");

    for req_id in 1..=CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE as u64 {
        send_env(&mut away_ws, pic_req_panel_epoch("panel-1", req_id, 1));
        let _ = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(r) => Some(r),
            _ => None,
        });
    }

    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
        }),
    );
    for _ in 0..CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE {
        let cancel = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureCancel(c) => Some(c),
            _ => None,
        });
        assert_eq!(cancel.panel_id, "panel-1");
    }

    // Slots are freed immediately.
    send_env(&mut away_ws, pic_req_panel_epoch("panel-2", 50, 1));
    let fwd = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    assert_eq!(fwd.panel_id, "panel-2");
}

#[test]
fn hub_away_disconnect_and_revocation_cancel_in_flight_pictures() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let disconnect_tok = issue_tok(&hub, "away-a", "Away A", DeviceRole::Full, "");
    let revoked_tok = issue_tok(&hub, "away-b", "Away B", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");

    // 1. Away A disconnects -> home receives cancel.
    let (mut disconnect_ws, _) = connect_peer(addr, &disconnect_tok, "away-a", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut disconnect_ws, &mut node_ws, "panel-1");
    send_env(&mut disconnect_ws, pic_req(1));
    let disconnect_fwd = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    drop(disconnect_ws);
    let disconnect_cancel = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(disconnect_cancel.request_id, disconnect_fwd.request_id);

    // 2. Away B is revoked -> home receives cancel.
    let (mut revoked_ws, _) = connect_peer(addr, &revoked_tok, "away-b", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut revoked_ws, &mut node_ws, "panel-1");
    send_env(&mut revoked_ws, pic_req(2));
    let revoked_fwd = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    assert!(hub.revoke_device("away-b").expect("revoke"));
    let revoked_cancel = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(revoked_cancel.request_id, revoked_fwd.request_id);
}

#[test]
fn hub_home_disconnect_ends_in_flight_picture_with_not_found_and_frees_slot() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    send_env(&mut away_ws, pic_req(77));
    let _ = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });

    // Home disconnects.
    drop(node_ws);
    let nf = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(nf.request_id, 77);
    assert_eq!(nf.outcome, ConversationPictureOutcome::NotFound as i32);
    assert!(nf.last);

    // Home reconnects; away's slot was freed and a new request succeeds.
    let (mut node_ws2, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    send_node_publish(&mut node_ws2, "node-1", 1, &["panel-1"]);
    let _ = wait_for(&mut node_ws2, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    });
    send_env(&mut away_ws, pic_req(78));
    let fwd = wait_for(&mut node_ws2, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });
    assert_eq!(fwd.panel_id, "panel-1");
}

#[test]
fn hub_epoch_change_cancels_stale_picture_relays_and_sends_not_found() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let sub_id = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    send_env(&mut away_ws, pic_req_panel_epoch("panel-1", 40, 10));
    let fwd = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    });

    // Home advances the panel's conversation stream epoch from 10 to 11.
    send_env(
        &mut node_ws,
        EnvelopePayload::ConversationFull(ConversationFull {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            subscriber_id: sub_id,
            revision: 1,
            chunk_index: 0,
            chunk_count: 1,
            has_conversation_form: true,
            blocks: Vec::new(),
            status: None,
            stream_epoch: 11,
            agent_sent_files: Vec::new(),
            ..Default::default()
        }),
    );

    let cancel = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(cancel.request_id, fwd.request_id);

    let nf = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(nf.request_id, 40);
    assert_eq!(nf.outcome, ConversationPictureOutcome::NotFound as i32);
    assert!(nf.last);
}

fn send_and_expect_forwarded_pic_req(
    away_ws: &mut ClientWs,
    node_ws: &mut ClientWs,
    req_id: u64,
) -> ConversationPictureRequest {
    send_env(away_ws, pic_req(req_id));
    wait_for(node_ws, |p| match p {
        EnvelopePayload::ConversationPictureRequest(r) => Some(r),
        _ => None,
    })
}

fn assert_oversize_chunk_cancels_and_returns_too_large(away_ws: &mut ClientWs, node_ws: &mut ClientWs) {
    let fwd = send_and_expect_forwarded_pic_req(away_ws, node_ws, 3);
    let full_chunk = vec![0x55; CONVERSATION_PICTURE_CHUNK_BYTES];
    let total = u32::try_from(CONVERSATION_PICTURE_CHUNK_BYTES * 6).expect("u32");
    for seq in 0..6u32 {
        send_env(
            node_ws,
            ok_chunk_for(
                "panel-1",
                fwd.request_id,
                fwd.subscriber_id,
                seq,
                false,
                full_chunk.clone(),
                total,
            ),
        );
    }
    let cancel = wait_for(node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(cancel.request_id, fwd.request_id);
    let err = wait_for(away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c)
            if c.request_id == 3 && c.outcome != ConversationPictureOutcome::Ok as i32 =>
        {
            Some(c)
        }
        _ => None,
    });
    assert_eq!(err.outcome, ConversationPictureOutcome::TooLarge as i32);
}

#[test]
fn hub_oversize_bad_seq_home_error_and_home_cancel_direction_enforcement() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    // 1. Home sends a typed error chunk (NotAPicture) -> relayed to away, slot freed.
    let fwd1 = send_and_expect_forwarded_pic_req(&mut away_ws, &mut node_ws, 1);
    send_env(
        &mut node_ws,
        EnvelopePayload::ConversationPictureChunk(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            fwd1.request_id,
            fwd1.subscriber_id,
            ConversationPictureOutcome::NotAPicture,
        )),
    );
    let err1 = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(err1.request_id, 1);
    assert_eq!(err1.outcome, ConversationPictureOutcome::NotAPicture as i32);
    assert!(err1.last);

    // 2. Home sends out-of-order seq (seq = 1 when expected 0) -> TooLarge to away + cancel to home.
    let fwd2 = send_and_expect_forwarded_pic_req(&mut away_ws, &mut node_ws, 2);
    send_env(
        &mut node_ws,
        ok_chunk_for(
            "panel-1",
            fwd2.request_id,
            fwd2.subscriber_id,
            1,
            true,
            vec![1, 2, 3],
            3,
        ),
    );
    let cancel2 = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::ConversationPictureCancel(c) => Some(c),
        _ => None,
    });
    assert_eq!(cancel2.request_id, fwd2.request_id);
    let err2 = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) => Some(c),
        _ => None,
    });
    assert_eq!(err2.request_id, 2);
    assert_eq!(err2.outcome, ConversationPictureOutcome::TooLarge as i32);

    // 3. Home sends 6th chunk (seq 5) with last = false -> oversize TooLarge + cancel.
    assert_oversize_chunk_cancels_and_returns_too_large(&mut away_ws, &mut node_ws);

    // 4. Home sends ConversationPictureCancel (wrong direction) -> policy_violation closes home
    //    and any active relay finishes with NotFound on away.
    let fwd4 = send_and_expect_forwarded_pic_req(&mut away_ws, &mut node_ws, 4);
    send_env(
        &mut node_ws,
        EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: fwd4.request_id,
            subscriber_id: fwd4.subscriber_id,
        }),
    );
    let fatal = wait_for(&mut node_ws, |p| match p {
        EnvelopePayload::Error(e) => Some(e),
        _ => None,
    });
    assert_eq!(fatal.code, "policy_violation");
    assert!(fatal.fatal);

    let nf4 = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) if c.request_id == 4 => Some(c),
        _ => None,
    });
    assert_eq!(nf4.outcome, ConversationPictureOutcome::NotFound as i32);
    assert!(nf4.last);
}

#[test]
fn hub_enforces_conversation_picture_request_rate_limit() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let (mut node_ws, _) = connect_peer(addr, &node_tok, "home-dev", "node-1", DeviceRole::Full, pic_caps());
    publish_panel(&mut node_ws, "node-1", "panel-1");
    let (mut away_ws, _) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, pic_caps());
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    for req_id in 1..=(CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW as u64) {
        send_env(&mut away_ws, pic_req(req_id));
        let fwd = wait_for(&mut node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(r) => Some(r),
            _ => None,
        });
        send_env(
            &mut node_ws,
            ok_chunk_for("panel-1", fwd.request_id, fwd.subscriber_id, 0, true, vec![7], 1),
        );
        let done = wait_for(&mut away_ws, |p| match p {
            EnvelopePayload::ConversationPictureChunk(c) if c.request_id == req_id => Some(c),
            _ => None,
        });
        assert_eq!(done.outcome, ConversationPictureOutcome::Ok as i32);
    }

    // 33rd request in the same 10 s window returns Busy immediately without reaching home.
    let overflow_id = CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW as u64 + 1;
    send_env(&mut away_ws, pic_req(overflow_id));
    let busy = wait_for(&mut away_ws, |p| match p {
        EnvelopePayload::ConversationPictureChunk(c) if c.request_id == overflow_id => Some(c),
        _ => None,
    });
    assert_eq!(busy.outcome, ConversationPictureOutcome::Busy as i32);
    assert!(busy.last);
}

fn recv_both_requests(node_ws: &mut ClientWs) -> (ConversationPictureRequest, RepoSearchRequest) {
    let (mut fwd_pic, mut fwd_search) = (None, None);
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline && (fwd_pic.is_none() || fwd_search.is_none()) {
        match wait_for(node_ws, |p| match p {
            EnvelopePayload::ConversationPictureRequest(_) | EnvelopePayload::RepoSearchRequest(_) => Some(p),
            _ => None,
        }) {
            EnvelopePayload::ConversationPictureRequest(req) => fwd_pic = Some(req),
            EnvelopePayload::RepoSearchRequest(req) => fwd_search = Some(req),
            _ => {}
        }
    }
    (
        fwd_pic.expect("home must receive picture request"),
        fwd_search.expect("home must receive repo search request"),
    )
}

#[test]
fn hub_negotiates_and_routes_conversation_pictures_and_repo_clone_together() {
    let dir = tempdir().expect("dir");
    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let addr = hub.local_addr();

    let node_tok = issue_tok(&hub, "home-dev", "Home", DeviceRole::Full, "node-1");
    let away_tok = issue_tok(&hub, "away-dev", "Away", DeviceRole::Full, "");
    let mut both_caps = pic_caps();
    both_caps.push(CAPABILITY_REPO_CLONE_V1.into());

    let (mut node_ws, node_w) = connect_peer(
        addr,
        &node_tok,
        "home-dev",
        "node-1",
        DeviceRole::Full,
        both_caps.clone(),
    );
    assert!(has_conversation_pictures_capabilities(&node_w.capabilities));
    assert!(node_w.capabilities.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1));
    publish_panel(&mut node_ws, "node-1", "panel-1");

    let (mut away_ws, away_w) = connect_peer(addr, &away_tok, "away-dev", "", DeviceRole::Full, both_caps);
    assert!(has_conversation_pictures_capabilities(&away_w.capabilities));
    assert!(away_w.capabilities.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1));
    let _ = subscribe_panel(&mut away_ws, &mut node_ws, "panel-1");

    send_env(&mut away_ws, pic_req(701));
    send_env(
        &mut away_ws,
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "node-1".into(),
            request_id: 702,
            query: "tide-pool".into(),
        }),
    );
    let (fwd_pic, fwd_search) = recv_both_requests(&mut node_ws);
    assert_eq!(fwd_search.query, "tide-pool");

    send_env(
        &mut node_ws,
        ok_chunk_for(
            "panel-1",
            fwd_pic.request_id,
            fwd_pic.subscriber_id,
            0,
            true,
            vec![10, 20, 30],
            3,
        ),
    );
    send_env(
        &mut node_ws,
        EnvelopePayload::RepoSearchReply(RepoSearchReply {
            node_id: "node-1".into(),
            request_id: fwd_search.request_id,
            status: RepoSearchStatus::Ok as i32,
            rows: vec![RepoSearchRow {
                name_with_owner: "demo/tide-pool".into(),
                description: "Tide pool demo project".into(),
                is_private: false,
                is_fork: false,
                local_path: String::new(),
            }],
            truncated: false,
        }),
    );

    let (mut got_pic, mut got_search) = (None, None);
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline && (got_pic.is_none() || got_search.is_none()) {
        match wait_for(&mut away_ws, |p| match p {
            EnvelopePayload::ConversationPictureChunk(_) | EnvelopePayload::RepoSearchReply(_) => Some(p),
            _ => None,
        }) {
            EnvelopePayload::ConversationPictureChunk(c) if c.request_id == 701 => got_pic = Some(c),
            EnvelopePayload::RepoSearchReply(r) if r.request_id == 702 => got_search = Some(r),
            _ => {}
        }
    }
    let got_pic = got_pic.expect("away must receive picture chunk");
    assert_eq!(got_pic.outcome, ConversationPictureOutcome::Ok as i32);
    assert_eq!(got_pic.data, vec![10, 20, 30]);
    assert!(got_pic.last);
    let got_search = got_search.expect("away must receive repo search reply");
    assert_eq!(got_search.status, RepoSearchStatus::Ok as i32);
    assert_eq!(got_search.rows[0].name_with_owner, "demo/tide-pool");
}
