use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_V1, ConversationBlock, ConversationBlockKind, ConversationDelta,
    ConversationFallbackReason, ConversationFull, ConversationInline, ConversationNode, ConversationNodeKind,
    ConversationResync, ConversationSubscribe, ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello,
    MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION, NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, SyncEnvelope,
    Welcome, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::tempdir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

fn test_hub_config(db: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::loopback_default(db);
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg
}

fn issue_tok(hub: &HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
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
    let (mut ws, _) = tungstenite::connect(req).expect("ws connect");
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
    let welcome = wait_for(&mut ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::Welcome(w) => Some(w),
        _ => None,
    })
    .expect("welcome received");
    (ws, welcome)
}

fn send_env(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn wait_for<T>(ws: &mut ClientWs, timeout: Duration, mut pred: impl FnMut(EnvelopePayload) -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                if let Ok(env) = decode_and_sanitize_envelope(&bytes)
                    && let Some(p) = env.payload
                    && let Some(found) = pred(p)
                {
                    return Some(found);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return None,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

fn publish_agent_panel(ws: &mut ClientWs, node_id: &str, panel_id: &str, rev: u64) {
    send_env(
        ws,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: node_id.into(),
            catalog_rev: rev,
            workspaces: vec![WorkspaceSummary {
                node_id: node_id.into(),
                workspace_id: "ws-1".into(),
                name: "Main".into(),
                ..Default::default()
            }],
            panels: vec![PanelSummary {
                node_id: node_id.into(),
                panel_id: panel_id.into(),
                workspace_id: "ws-1".into(),
                name: "Agent".into(),
                kind: PanelKind::Claude as i32,
                ..Default::default()
            }],
            ..Default::default()
        }),
    );
}

fn sample_full(node_id: &str, panel_id: &str, subscriber_id: u64, revision: u64) -> ConversationFull {
    ConversationFull {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        subscriber_id,
        revision,
        chunk_index: 0,
        chunk_count: 1,
        has_conversation_form: true,
        blocks: vec![ConversationBlock {
            id: 1,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: format!("rev-{revision}"),
                    style_bits: 0,
                    link: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
        status: None,
    }
}

fn subscribe_panel(away_ws: &mut ClientWs, home_ws: &mut ClientWs, node_id: &str, panel_id: &str) -> u64 {
    send_env(
        away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            last_revision: 0,
            subscriber_id: 0,
        }),
    );
    let sub = wait_for(home_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("home receives subscribe");
    assert_ne!(sub.subscriber_id, 0, "hub must set subscriber_id");
    sub.subscriber_id
}

#[test]
fn hub_relays_conversation_full_delta_resync_and_revoke_unsubscribe() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");

    let (mut home_ws, home_welcome) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    assert!(
        home_welcome
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_CONVERSATION_V1)
    );
    publish_agent_panel(&mut home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, away_welcome) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    assert!(
        away_welcome
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_CONVERSATION_V1)
    );
    let _ = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary with panel-1");

    let sub_id = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-1");

    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationFull(sample_full("node-home", "panel-1", sub_id, 1)),
    );
    let full_at_away = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationFull(f) => Some(f),
        _ => None,
    })
    .expect("away receives full");
    assert_eq!(full_at_away.subscriber_id, 0, "hub must clear subscriber_id");
    assert_eq!(full_at_away.revision, 1);

    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: sub_id,
            base_revision: 1,
            revision: 2,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
        }),
    );
    let delta_at_away = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationDelta(d) => Some(d),
        _ => None,
    })
    .expect("away receives delta");
    assert_eq!(delta_at_away.revision, 2);

    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationResync(ConversationResync {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 1,
            subscriber_id: 0,
        }),
    );
    let resync_at_home = wait_for(&mut home_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationResync(r) => Some(r),
        _ => None,
    })
    .expect("home receives resync");
    assert_eq!(resync_at_home.subscriber_id, sub_id);
    assert_eq!(resync_at_home.last_revision, 1);

    assert!(hub.revoke_device("dev-away").expect("revoke"));
    let unsub_at_home = wait_for(&mut home_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationUnsubscribe(u) => Some(u),
        _ => None,
    })
    .expect("home receives unsubscribe on revoke");
    assert_eq!(unsub_at_home.subscriber_id, sub_id);
    assert_eq!(unsub_at_home.panel_id, "panel-1");
}

#[test]
fn hub_isolates_old_home_without_capability_and_enforces_direction() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    // Home does NOT advertise conversation-v1.
    let (mut old_home_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec!["line_log_v2".into()],
    );
    publish_agent_panel(&mut old_home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    let _ = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
        }),
    );

    // Away gets Unavailable fallback; old home receives NO ConversationSubscribe.
    let fb = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationFallback(f) => Some(f),
        _ => None,
    })
    .expect("fallback unavailable");
    assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);

    let unexpected = wait_for(&mut old_home_ws, Duration::from_millis(200), |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    });
    assert!(
        unexpected.is_none(),
        "old home must never receive ConversationSubscribe"
    );

    // Wrong direction: away device sending ConversationFull gets fatal policy_violation.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationFull(sample_full("node-home", "panel-1", 0, 1)),
    );
    let err = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::Error(e) => Some(e),
        _ => None,
    })
    .expect("fatal error for wrong direction");
    assert!(err.fatal);
    assert_eq!(err.code, "policy_violation");
}

#[test]
fn hub_bounds_slow_receiver_queue_and_notifies_panel_close() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");

    let (mut home_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    publish_agent_panel(&mut home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    let _ = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
        }),
    );
    let sub = wait_for(&mut home_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("subscribe");

    // Flood more than MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION deltas without reading on away_ws.
    let total_sent = (MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION * 2) as u64;
    for rev in 1..=total_sent {
        send_env(
            &mut home_ws,
            EnvelopePayload::ConversationDelta(ConversationDelta {
                node_id: "node-home".into(),
                panel_id: "panel-1".into(),
                subscriber_id: sub.subscriber_id,
                base_revision: rev,
                revision: rev + 1,
                removed_block_ids: Vec::new(),
                upsert_blocks: Vec::new(),
                status: None,
            }),
        );
    }

    // Close panel on home -> away receives PanelClosed fallback.
    send_env(
        &mut home_ws,
        EnvelopePayload::NodePublish(NodePublish {
            node_id: "node-home".into(),
            catalog_rev: 2,
            workspaces: vec![WorkspaceSummary {
                node_id: "node-home".into(),
                workspace_id: "ws-1".into(),
                name: "Main".into(),
                ..Default::default()
            }],
            panels: Vec::new(),
            ..Default::default()
        }),
    );
    let fb = wait_for(&mut away_ws, Duration::from_secs(3), |p| match p {
        EnvelopePayload::ConversationFallback(f) => Some(f),
        _ => None,
    })
    .expect("panel closed fallback");
    assert_eq!(fb.reason, ConversationFallbackReason::PanelClosed as i32);

    // Unsubscribe explicitly when panel doesn't exist is harmless.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
        }),
    );
}
