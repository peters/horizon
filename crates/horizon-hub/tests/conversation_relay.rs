use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_RESUME_V1, CAPABILITY_CONVERSATION_V1, ConversationBlock,
    ConversationBlockKind, ConversationDelta, ConversationFallbackReason, ConversationFull, ConversationInline,
    ConversationNode, ConversationNodeKind, ConversationResync, ConversationSubscribe, ConversationTail,
    ConversationUnsubscribe, DeviceRole, EnvelopePayload, Hello, MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW,
    MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION, MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, NodePublish,
    PROTOCOL_VERSION, PanelKind, PanelSummary, Ping, SyncEnvelope, Welcome, WorkspaceSummary,
    decode_and_sanitize_envelope, encode_envelope, has_conversation_epoch_capabilities,
};
use tempfile::tempdir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;

const EVENT_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

fn test_hub_config(db: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::loopback_default(db);
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    cfg
}

fn convo_caps() -> Vec<String> {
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
            ..Default::default()
        }),
    );
    let welcome = wait_for(&mut ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w),
        _ => None,
    })
    .expect("welcome received");
    (ws, welcome)
}

fn ping_pong_barrier(ws: &mut ClientWs, seq: u64, mut inspect: impl FnMut(&EnvelopePayload)) {
    send_env(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    wait_for(ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == seq => Some(()),
        other => {
            inspect(&other);
            None
        }
    })
    .expect("pong barrier received");
}

fn wait_for_close_asserting(ws: &mut ClientWs, timeout: Duration, mut inspect: impl FnMut(&EnvelopePayload)) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                if let Ok(env) = decode_and_sanitize_envelope(&bytes)
                    && let Some(p) = env.payload
                {
                    inspect(&p);
                }
            }
            Ok(Message::Ping(_)) => {
                let _ = ws.flush();
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
    panic!("expected peer socket to close within {timeout:?}");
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

fn publish_agent_panels(ws: &mut ClientWs, node_id: &str, panel_ids: &[&str], rev: u64) {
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
            panels: panel_ids
                .iter()
                .map(|panel_id| PanelSummary {
                    node_id: node_id.into(),
                    panel_id: (*panel_id).into(),
                    workspace_id: "ws-1".into(),
                    name: (*panel_id).into(),
                    kind: PanelKind::Claude as i32,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }),
    );
}

fn publish_agent_panel(ws: &mut ClientWs, node_id: &str, panel_id: &str, rev: u64) {
    publish_agent_panels(ws, node_id, &[panel_id], rev);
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
        stream_epoch: 1,
        agent_sent_files: Vec::new(),
        ..Default::default()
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
            stream_epoch: 0,
            tail: None,
        }),
    );
    let sub = wait_for(home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
        convo_caps(),
    );
    assert!(has_conversation_epoch_capabilities(&home_welcome.capabilities));
    publish_agent_panel(&mut home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, away_welcome) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        convo_caps(),
    );
    assert!(has_conversation_epoch_capabilities(&away_welcome.capabilities));
    let _ = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary with panel-1");

    let sub_id = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-1");

    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationFull(ConversationFull {
            queued_previews: vec!["same".into(), "same".into()],
            prompt_suggestion: "Check the afternoon tide log".into(),
            ..sample_full("node-home", "panel-1", sub_id, 1)
        }),
    );
    let full_at_away = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFull(f) => Some(f),
        _ => None,
    })
    .expect("away receives full");
    assert_eq!(full_at_away.subscriber_id, 0, "hub must clear subscriber_id");
    assert_eq!(full_at_away.revision, 1);
    assert_eq!(full_at_away.queued_previews, ["same", "same"]);
    assert_eq!(full_at_away.prompt_suggestion, "Check the afternoon tide log");

    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: sub_id,
            base_revision: 1,
            revision: 2,
            queued_previews: vec!["same".into()],
            prompt_suggestion: "Inspect the north pier".into(),
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 1,
            agent_sent_files: None,
            ..Default::default()
        }),
    );
    let delta_at_away = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationDelta(d) => Some(d),
        _ => None,
    })
    .expect("away receives delta");
    assert_eq!(delta_at_away.revision, 2);
    assert_eq!(delta_at_away.queued_previews, ["same"]);
    assert_eq!(delta_at_away.prompt_suggestion, "Inspect the north pier");

    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationResync(ConversationResync {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 1,
            subscriber_id: 0,
            stream_epoch: 1,
        }),
    );
    let resync_at_home = wait_for(&mut home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationResync(r) => Some(r),
        _ => None,
    })
    .expect("home receives resync");
    assert_eq!(resync_at_home.subscriber_id, sub_id);
    assert_eq!(resync_at_home.last_revision, 1);

    assert!(hub.revoke_device("dev-away").expect("revoke"));
    let unsub_at_home = wait_for(&mut home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
        convo_caps(),
    );
    let _ = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
            stream_epoch: 0,
            tail: None,
        }),
    );

    // Away gets Unavailable fallback; old home receives NO ConversationSubscribe.
    let fb = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFallback(f) => Some(f),
        _ => None,
    })
    .expect("fallback unavailable");
    assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);

    ping_pong_barrier(&mut old_home_ws, 1, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationSubscribe(_)),
            "old home must never receive ConversationSubscribe"
        );
    });

    // Wrong direction: away device sending ConversationFull gets fatal policy_violation.
    send_env(
        &mut away_ws,
        EnvelopePayload::ConversationFull(sample_full("node-home", "panel-1", 0, 1)),
    );
    let err = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
        convo_caps(),
    );
    publish_agent_panel(&mut home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::Full,
        convo_caps(),
    );
    let _ = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
            ..ConversationSubscribe::default()
        }),
    );
    let sub = wait_for(&mut home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("subscribe");

    // Pause outbound draining for the away session so the flood deterministically hits the hub bound.
    assert_eq!(hub.set_device_outbound_paused("dev-away", true), 1);

    let total_sent = (MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION * 2) as u64;
    for rev in 1..=total_sent {
        send_delta(&mut home_ws, "node-home", "panel-1", sub.subscriber_id, rev, rev + 1);
    }

    ping_pong_barrier(&mut home_ws, 1, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationResync(_)),
            "the hub joins changes that wait"
        );
    });
    // The home lost one change, so the next one does not continue what waits.
    send_delta(
        &mut home_ws,
        "node-home",
        "panel-1",
        sub.subscriber_id,
        total_sent + 2,
        total_sent + 3,
    );

    let resync = wait_for(&mut home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationResync(r) => Some(r),
        _ => None,
    })
    .expect("home receives resync for a change that does not follow");
    assert_eq!(resync.panel_id, "panel-1");
    assert_eq!(resync.subscriber_id, sub.subscriber_id);
    assert_eq!(resync.last_revision, 0);

    // Close panel on home while away is still paused -> hub replaces pending state with PanelClosed.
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
    ping_pong_barrier(&mut home_ws, 2, |_| {});

    assert_eq!(hub.set_device_outbound_paused("dev-away", false), 1);

    let fb = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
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
    ping_pong_barrier(&mut away_ws, 2, |_| {});
}

fn send_delta(ws: &mut ClientWs, node_id: &str, panel_id: &str, subscriber_id: u64, base: u64, rev: u64) {
    send_env(
        ws,
        EnvelopePayload::ConversationDelta(ConversationDelta {
            node_id: node_id.into(),
            panel_id: panel_id.into(),
            subscriber_id,
            base_revision: base,
            revision: rev,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 1,
            agent_sent_files: None,
            ..Default::default()
        }),
    );
}

fn drain_overflow_outcomes(away_ws: &mut ClientWs, latest_rev: u64) -> (bool, bool, bool, bool) {
    let mut saw_panel_closed = false;
    let mut saw_idle_delta = false;
    let mut saw_noisy_full = false;
    let mut saw_noisy_post_resync_delta = false;
    let deadline = Instant::now() + EVENT_WAIT_TIMEOUT;
    while Instant::now() < deadline
        && !(saw_panel_closed && saw_idle_delta && saw_noisy_full && saw_noisy_post_resync_delta)
    {
        let _ = wait_for(away_ws, Duration::from_millis(200), |p| {
            match p {
                EnvelopePayload::ConversationFallback(f)
                    if f.panel_id == "panel-closed" && f.reason == ConversationFallbackReason::PanelClosed as i32 =>
                {
                    saw_panel_closed = true;
                }
                EnvelopePayload::ConversationDelta(d)
                    if d.panel_id == "panel-idle" && d.base_revision == 1 && d.revision == 2 =>
                {
                    saw_idle_delta = true;
                }
                EnvelopePayload::ConversationFull(f) if f.panel_id == "panel-noisy" && f.revision == latest_rev => {
                    saw_noisy_full = true;
                }
                EnvelopePayload::ConversationDelta(d)
                    if d.panel_id == "panel-noisy" && d.base_revision == latest_rev && d.revision == latest_rev + 1 =>
                {
                    saw_noisy_post_resync_delta = true;
                }
                _ => {}
            }
            (saw_panel_closed && saw_idle_delta && saw_noisy_full && saw_noisy_post_resync_delta).then_some(())
        });
    }
    (
        saw_panel_closed,
        saw_idle_delta,
        saw_noisy_full,
        saw_noisy_post_resync_delta,
    )
}

#[test]
fn hub_overflow_preserves_idle_panel_and_panel_closed_and_emits_one_resync() {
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
        convo_caps(),
    );
    publish_agent_panels(
        &mut home_ws,
        "node-home",
        &["panel-closed", "panel-idle", "panel-noisy"],
        1,
    );

    let (mut away_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::Full,
        convo_caps(),
    );
    let _ = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if b.panels.len() == 3 => Some(b),
        _ => None,
    })
    .expect("board summary with 3 panels");

    let sub_id = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-closed");
    let _ = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-idle");
    let _ = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-noisy");

    // Hold away outbound draining so every queued frame stays in the hub's outbound state
    // during the noisy flood regardless of kernel socket buffer size or thread scheduling.
    assert_eq!(hub.set_device_outbound_paused("dev-away", true), 1);

    // Close panel-closed in catalog -> hub queues PanelClosed for panel-closed.
    publish_agent_panels(&mut home_ws, "node-home", &["panel-idle", "panel-noisy"], 2);
    // Send one delta for panel-idle (must survive noisy overflow).
    send_delta(&mut home_ws, "node-home", "panel-idle", sub_id, 1, 2);

    // Flood panel-noisy with far more than the per-panel delta cap. One change in the middle is lost.
    let total_noisy = (MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION * 2) as u64;
    for rev in (1..=total_noisy).filter(|rev| *rev != total_noisy / 2) {
        send_delta(&mut home_ws, "node-home", "panel-noisy", sub_id, rev, rev + 1);
    }

    // Home must receive exactly one ConversationResync for panel-noisy with last_revision == 0.
    let first_resync = wait_for(&mut home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationResync(r) => Some(r),
        _ => None,
    })
    .expect("home receives resync for the noisy panel");
    assert_eq!(first_resync.panel_id, "panel-noisy");
    assert_eq!(first_resync.subscriber_id, sub_id);
    assert_eq!(first_resync.last_revision, 0);

    // Barrier after the full flood proves all deltas were processed and no duplicate resync was queued.
    ping_pong_barrier(&mut home_ws, 1, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationResync(_)),
            "a panel with a lost change must yield exactly one resync signal"
        );
    });

    // Home answers the resync with a fresh ConversationFull at the latest revision, then one delta.
    let latest_rev = total_noisy + 1;
    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationFull(sample_full("node-home", "panel-noisy", sub_id, latest_rev)),
    );
    send_delta(
        &mut home_ws,
        "node-home",
        "panel-noisy",
        sub_id,
        latest_rev,
        latest_rev + 1,
    );
    ping_pong_barrier(&mut home_ws, 2, |_| {});

    // Release the stalled away session and verify all preserved and resynced frames arrive.
    assert_eq!(hub.set_device_outbound_paused("dev-away", false), 1);

    let (saw_panel_closed, saw_idle_delta, saw_noisy_full, saw_noisy_post_resync_delta) =
        drain_overflow_outcomes(&mut away_ws, latest_rev);
    assert!(
        saw_panel_closed,
        "idle PanelClosed fallback must survive noisy overflow"
    );
    assert!(saw_idle_delta, "idle panel delta must survive noisy overflow");
    assert!(saw_noisy_full, "noisy panel must receive resynced ConversationFull");
    assert!(
        saw_noisy_post_resync_delta,
        "noisy panel must resume continuous deltas after resync"
    );
}

/// What an away device shows: the document and each change that it applied.
#[derive(Default)]
struct Shown {
    stream_epoch: u64,
    revision: u64,
    blocks: BTreeMap<u64, ConversationBlock>,
    deltas: usize,
}

impl Shown {
    /// Reads until the device shows `revision` of `stream_epoch`. Each change must follow.
    fn read_until(&mut self, away_ws: &mut ClientWs, stream_epoch: u64, revision: u64) {
        self.deltas = 0;
        wait_for(away_ws, EVENT_WAIT_TIMEOUT, |payload| {
            match payload {
                EnvelopePayload::ConversationFull(chunk) => {
                    if chunk.chunk_index == 0 {
                        self.blocks.clear();
                    }
                    (self.stream_epoch, self.revision) = (chunk.stream_epoch, chunk.revision);
                    self.blocks
                        .extend(chunk.blocks.into_iter().map(|block| (block.id, block)));
                }
                EnvelopePayload::ConversationDelta(delta) => {
                    let base = (delta.stream_epoch, delta.base_revision);
                    assert_eq!(base, (self.stream_epoch, self.revision), "a change is missing");
                    self.revision = delta.revision;
                    self.deltas += 1;
                    self.blocks.retain(|id, _| !delta.removed_block_ids.contains(id));
                    self.blocks
                        .extend(delta.upsert_blocks.into_iter().map(|block| (block.id, block)));
                }
                _ => {}
            }
            ((self.stream_epoch, self.revision) == (stream_epoch, revision)).then_some(())
        })
        .expect("the device shows the newest document");
    }
}

/// A home with one document. It keeps what a device must show.
struct Writer {
    ws: ClientWs,
    subscriber_id: u64,
    stream_epoch: u64,
    revision: u64,
    blocks: BTreeMap<u64, ConversationBlock>,
}

impl Writer {
    fn block(id: u64, text: String) -> ConversationBlock {
        let mut block = sample_full("node-home", "panel-1", 0, 1).blocks.remove(0);
        block.id = id;
        block.nodes[0].inlines[0].text = text;
        block
    }

    /// Sends a new document of about 300 KB in 10 chunks.
    fn send_document(&mut self, stream_epoch: u64) {
        (self.stream_epoch, self.revision) = (stream_epoch, 1);
        self.blocks.clear();
        for chunk_index in 0..10 {
            let id = 100 + u64::from(chunk_index);
            let block = Self::block(id, format!("{stream_epoch}").repeat(30 * 1_024));
            self.blocks.insert(id, block.clone());
            let chunk = ConversationFull {
                stream_epoch,
                chunk_index,
                chunk_count: 10,
                blocks: vec![block],
                ..sample_full("node-home", "panel-1", self.subscriber_id, 1)
            };
            send_env(&mut self.ws, EnvelopePayload::ConversationFull(chunk));
        }
    }

    /// Sends 12 changes: an answer that grows, and a line of progress that comes and goes.
    fn send_changes(&mut self) {
        for step in 0..12 {
            let base_revision = self.revision;
            self.revision += 1;
            let answer = Self::block(200, format!("answer {}", "word ".repeat(step + 1)));
            let mut upsert_blocks = vec![answer];
            let mut removed_block_ids = Vec::new();
            if step % 2 == 0 {
                upsert_blocks.push(Self::block(201, format!("step {step}")));
            } else {
                removed_block_ids.push(201);
            }
            self.blocks.retain(|id, _| !removed_block_ids.contains(id));
            self.blocks
                .extend(upsert_blocks.iter().map(|block| (block.id, block.clone())));
            let change = ConversationDelta {
                node_id: "node-home".into(),
                panel_id: "panel-1".into(),
                subscriber_id: self.subscriber_id,
                stream_epoch: self.stream_epoch,
                base_revision,
                revision: self.revision,
                removed_block_ids,
                upsert_blocks,
                ..Default::default()
            };
            send_env(&mut self.ws, EnvelopePayload::ConversationDelta(change));
        }
    }

    /// The hub received each message before this and did not ask for a document.
    fn assert_no_question(&mut self, seq: u64) {
        ping_pong_barrier(&mut self.ws, seq, |payload| {
            assert!(!matches!(payload, EnvelopePayload::ConversationResync(_)));
        });
    }
}

#[test]
fn a_slow_receiver_gets_joined_changes_and_no_new_document() {
    let (_dir, hub, ws, mut away_ws, subscriber_id) = setup_history_relay_pair();
    let mut home = Writer {
        ws,
        subscriber_id,
        stream_epoch: 0,
        revision: 0,
        blocks: BTreeMap::new(),
    };
    let mut shown = Shown::default();

    // The changes come while the device waits for the document, and again two times after it.
    for (round, document) in [(1, true), (2, false), (3, false)] {
        assert_eq!(hub.set_device_outbound_paused("dev-away", true), 1);
        if document {
            home.send_document(1);
        }
        home.send_changes();
        home.assert_no_question(round);
        assert_eq!(hub.set_device_outbound_paused("dev-away", false), 1);
        shown.read_until(&mut away_ws, 1, home.revision);
        assert_eq!(shown.blocks, home.blocks);
        assert_eq!(shown.deltas, 8, "12 changes in the 8 messages that can wait");
    }

    // The home starts again while changes wait. Nothing of the earlier document remains.
    assert_eq!(hub.set_device_outbound_paused("dev-away", true), 1);
    home.send_changes();
    home.send_document(2);
    home.send_changes();
    home.assert_no_question(4);
    assert_eq!(hub.set_device_outbound_paused("dev-away", false), 1);
    shown.read_until(&mut away_ws, 2, home.revision);
    assert_eq!(shown.blocks, home.blocks);
}

fn wait_for_unsubscribes(home_ws: &mut ClientWs, expected: usize, filter_sub_id: Option<u64>) -> usize {
    let mut count = 0usize;
    let deadline = Instant::now() + EVENT_WAIT_TIMEOUT;
    while Instant::now() < deadline && count < expected {
        let matched = wait_for(home_ws, Duration::from_millis(200), |p| match p {
            EnvelopePayload::ConversationUnsubscribe(u)
                if filter_sub_id.is_none_or(|target| u.subscriber_id == target) =>
            {
                Some(())
            }
            _ => None,
        });
        if matched.is_some() {
            count += 1;
        }
    }
    count
}

fn verify_per_device_rate_limit(
    addr: SocketAddr,
    tok_dev_c: &str,
    home_ws: &mut ClientWs,
    b1: &mut ClientWs,
    b1_panel: &str,
) {
    let (mut c1, _) = connect_peer(addr, tok_dev_c, "dev-c", "", DeviceRole::ViewAndApprove, convo_caps());
    let (mut c2, _) = connect_peer(addr, tok_dev_c, "dev-c", "", DeviceRole::ViewAndApprove, convo_caps());
    let _ = subscribe_panel(&mut c1, home_ws, "node-home", "p-0");
    let _ = subscribe_panel(&mut c2, home_ws, "node-home", "p-0");

    let remaining = MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW - 2;
    let half = remaining / 2;
    for i in 0..half {
        send_env(
            &mut c1,
            EnvelopePayload::ConversationResync(ConversationResync {
                node_id: "node-home".into(),
                panel_id: "p-0".into(),
                last_revision: i as u64,
                subscriber_id: 0,
                stream_epoch: 1,
            }),
        );
    }
    for i in half..remaining {
        send_env(
            &mut c2,
            EnvelopePayload::ConversationResync(ConversationResync {
                node_id: "node-home".into(),
                panel_id: "p-0".into(),
                last_revision: i as u64,
                subscriber_id: 0,
                stream_epoch: 1,
            }),
        );
    }
    let mut got_resyncs = 0usize;
    let rate_deadline = Instant::now() + EVENT_WAIT_TIMEOUT;
    while Instant::now() < rate_deadline && got_resyncs < remaining {
        if wait_for(home_ws, Duration::from_millis(200), |p| match p {
            EnvelopePayload::ConversationResync(_) => Some(()),
            _ => None,
        })
        .is_some()
        {
            got_resyncs += 1;
        }
    }
    assert_eq!(got_resyncs, remaining, "all hits within per-device window must pass");

    send_env(
        &mut c2,
        EnvelopePayload::ConversationResync(ConversationResync {
            node_id: "node-home".into(),
            panel_id: "p-0".into(),
            last_revision: 999,
            subscriber_id: 0,
            stream_epoch: 1,
        }),
    );
    ping_pong_barrier(&mut c2, 4, |_| {});
    ping_pong_barrier(home_ws, 5, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationResync(r) if r.last_revision == 999),
            "two sessions of one device must share MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW"
        );
    });

    send_env(
        b1,
        EnvelopePayload::ConversationResync(ConversationResync {
            node_id: "node-home".into(),
            panel_id: b1_panel.into(),
            last_revision: 777,
            subscriber_id: 0,
            stream_epoch: 1,
        }),
    );
    let b1_resync = wait_for(home_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationResync(r) if r.last_revision == 777 => Some(r),
        _ => None,
    });
    assert!(b1_resync.is_some(), "other devices must have independent rate limits");
}

fn connect_away(addr: SocketAddr, token: &str, device_id: &str) -> ClientWs {
    connect_peer(addr, token, device_id, "", DeviceRole::ViewAndApprove, convo_caps()).0
}

#[test]
fn hub_enforces_subscription_and_rate_limits_per_device_across_sessions() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_dev_a = issue_tok(&hub, "dev-a", "Away A", DeviceRole::ViewAndApprove, "");
    let tok_dev_b = issue_tok(&hub, "dev-b", "Away B", DeviceRole::ViewAndApprove, "");
    let tok_dev_c = issue_tok(&hub, "dev-c", "Away C", DeviceRole::ViewAndApprove, "");

    let (mut home_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        convo_caps(),
    );

    // 40 panels fits comfortably within one node's panel cap; a1 subscribes to all 40 and a2
    // subscribes to 24 of them (40 + 24 = 64 == MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE).
    let split = 40usize;
    let second_count = MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE - split;
    let panel_names: Vec<String> = (0..split).map(|i| format!("p-{i}")).collect();
    let panel_refs: Vec<&str> = panel_names.iter().map(String::as_str).collect();
    publish_agent_panels(&mut home_ws, "node-home", &panel_refs, 1);

    let mut a1 = connect_away(hub.local_addr(), &tok_dev_a, "dev-a");
    let mut a2 = connect_away(hub.local_addr(), &tok_dev_a, "dev-a");
    let mut b1 = connect_away(hub.local_addr(), &tok_dev_b, "dev-b");

    let _ = wait_for(&mut a1, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if b.panels.len() == panel_names.len() => Some(b),
        _ => None,
    })
    .expect("board summary");

    for name in &panel_names {
        let _ = subscribe_panel(&mut a1, &mut home_ws, "node-home", name);
    }
    let mut a2_sub_id = 0u64;
    for name in &panel_names[..second_count] {
        a2_sub_id = subscribe_panel(&mut a2, &mut home_ws, "node-home", name);
    }

    let extra_panel = &panel_names[second_count];
    send_env(
        &mut a2,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: extra_panel.clone(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
            tail: None,
        }),
    );
    ping_pong_barrier(&mut a2, 1, |_| {});
    ping_pong_barrier(&mut home_ws, 2, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationSubscribe(s) if s.panel_id == *extra_panel),
            "second session of same device must share MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE"
        );
    });

    assert_ne!(subscribe_panel(&mut b1, &mut home_ws, "node-home", extra_panel), 0);

    // Closing a1 releases its 40 subscriptions on dev-a.
    drop(a1);
    assert_eq!(
        wait_for_unsubscribes(&mut home_ws, split, None),
        split,
        "closing a1 must unsubscribe all 40 panels"
    );
    let _ = subscribe_panel(&mut a2, &mut home_ws, "node-home", extra_panel);

    // Revoking dev-a releases remaining subscriptions and stops delivery immediately.
    assert!(hub.revoke_device("dev-a").expect("revoke dev-a"));
    let expected_remaining = second_count + 1;
    assert_eq!(
        wait_for_unsubscribes(&mut home_ws, expected_remaining, Some(a2_sub_id)),
        expected_remaining,
        "revoke must unsubscribe a2 panels"
    );

    send_env(
        &mut home_ws,
        EnvelopePayload::ConversationFull(sample_full("node-home", extra_panel, a2_sub_id, 99)),
    );
    ping_pong_barrier(&mut home_ws, 3, |_| {});
    wait_for_close_asserting(&mut a2, EVENT_WAIT_TIMEOUT, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationFull(f) if f.revision == 99),
            "revoked device must receive no conversation frames after revocation"
        );
    });

    verify_per_device_rate_limit(hub.local_addr(), &tok_dev_c, &mut home_ws, &mut b1, extra_panel);
}

#[test]
fn hub_stores_and_replays_stream_epoch_with_last_revision_on_home_reconnect() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");

    let (mut home_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        convo_caps(),
    );
    publish_agent_panel(&mut home_ws, "node-home", "panel-1", 1);

    let (mut away_ws, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        convo_caps(),
    );
    let _ = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    let sub_id = subscribe_panel(&mut away_ws, &mut home_ws, "node-home", "panel-1");
    let mut full = sample_full("node-home", "panel-1", sub_id, 40);
    full.stream_epoch = 0x1234_5678_9abc_def0;
    send_env(&mut home_ws, EnvelopePayload::ConversationFull(full));
    let got = wait_for(&mut away_ws, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFull(f) => Some(f),
        _ => None,
    })
    .expect("away receives full");
    assert_eq!(got.stream_epoch, 0x1234_5678_9abc_def0);
    assert_eq!(got.revision, 40);

    // Home disconnects and reconnects; hub must replay BOTH stream_epoch and last_revision.
    drop(home_ws);
    let (mut home_ws2, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        convo_caps(),
    );
    let replayed = wait_for(&mut home_ws2, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("reconnected home receives replayed subscribe");
    assert_eq!(replayed.panel_id, "panel-1");
    assert_eq!(replayed.stream_epoch, 0x1234_5678_9abc_def0);
    assert_eq!(replayed.last_revision, 40);
}

/// The hub relays the request for only the end of a conversation (SYNC-244). It does not know the first
/// line of the document that the device got, so a home that comes back gets no cursor and sends a new
/// end.
#[test]
fn sync_tail_request_reaches_the_home_and_a_returned_home_without_a_cursor() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");
    let connect_home = || {
        let mut caps = convo_caps();
        caps.push(CAPABILITY_CONVERSATION_RESUME_V1.into());
        connect_peer(
            hub.local_addr(),
            &tok_home,
            "dev-home",
            "node-home",
            DeviceRole::Full,
            caps,
        )
        .0
    };
    let request_at = |home: &mut ClientWs| {
        wait_for(home, EVENT_WAIT_TIMEOUT, |p| match p {
            EnvelopePayload::ConversationSubscribe(s) => Some(s),
            _ => None,
        })
        .expect("home receives the subscribe")
    };
    let mut home = connect_home();
    publish_agent_panel(&mut home, "node-home", "panel-1", 1);
    let (mut away, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        convo_caps(),
    );
    wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(()),
        _ => None,
    })
    .expect("board summary");

    let tail = ConversationTail {
        max_bytes: 16_384,
        first_line: 512,
    };
    send_env(
        &mut away,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 40,
            subscriber_id: 0,
            stream_epoch: 7,
            tail: Some(tail),
        }),
    );
    let request = request_at(&mut home);
    assert_eq!((request.stream_epoch, request.last_revision), (7, 40));
    assert_eq!(request.tail, Some(tail));

    let mut full = sample_full("node-home", "panel-1", request.subscriber_id, 41);
    full.stream_epoch = 7;
    send_env(&mut home, EnvelopePayload::ConversationFull(full));
    wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFull(f) => Some(f),
        _ => None,
    })
    .expect("away receives the end");
    drop(home);
    let replayed = request_at(&mut connect_home());
    assert_eq!((replayed.stream_epoch, replayed.last_revision), (0, 0));
    assert_eq!(replayed.tail.map(|tail| tail.max_bytes), Some(16_384));
}

/// `conversation-resume-v1` in `Welcome` says that a cursor always gets an answer. A home without the
/// capability sends nothing for a current cursor, so the hub asks that home for a full.
#[test]
fn sync_resume_cursor_reaches_only_a_home_that_answers_each_cursor() {
    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");
    let mut resume_caps = convo_caps();
    resume_caps.push(CAPABILITY_CONVERSATION_RESUME_V1.into());
    let connect_home = |caps| {
        connect_peer(
            hub.local_addr(),
            &tok_home,
            "dev-home",
            "node-home",
            DeviceRole::Full,
            caps,
        )
        .0
    };
    let connect_away = || {
        let (mut ws, welcome) = connect_peer(
            hub.local_addr(),
            &tok_away,
            "dev-away",
            "",
            DeviceRole::ViewAndApprove,
            convo_caps(),
        );
        assert!(
            welcome
                .capabilities
                .iter()
                .any(|cap| cap == CAPABILITY_CONVERSATION_RESUME_V1)
        );
        wait_for(&mut ws, EVENT_WAIT_TIMEOUT, |p| match p {
            EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(()),
            _ => None,
        })
        .expect("board summary");
        ws
    };
    let subscribe = |away: &mut ClientWs| {
        let request = ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 40,
            subscriber_id: 0,
            stream_epoch: 7,
            tail: None,
        };
        send_env(away, EnvelopePayload::ConversationSubscribe(request));
    };
    let cursor_at = |home: &mut ClientWs| {
        wait_for(home, EVENT_WAIT_TIMEOUT, |p| match p {
            EnvelopePayload::ConversationSubscribe(s) => Some((s.stream_epoch, s.last_revision)),
            _ => None,
        })
        .expect("home receives the subscribe")
    };

    let mut old_home = connect_home(convo_caps());
    publish_agent_panel(&mut old_home, "node-home", "panel-1", 1);
    let mut away = connect_away();
    subscribe(&mut away);
    assert_eq!(cursor_at(&mut old_home), (0, 0));
    drop(away);
    // The hub keeps the subscription, with its cursor of zero, until it has removed the closed session.
    // A home that connects before that gets this subscription again.
    assert_eq!(wait_for_unsubscribes(&mut old_home, 1, None), 1);
    drop(old_home);

    let mut new_home = connect_home(resume_caps.clone());
    publish_agent_panel(&mut new_home, "node-home", "panel-1", 2);
    let mut away = connect_away();
    subscribe(&mut away);
    assert_eq!(cursor_at(&mut new_home), (7, 40));
    drop(away);
    drop(new_home);

    // Without a home the hub keeps the cursor for the home that comes back.
    let mut away = connect_away();
    subscribe(&mut away);
    ping_pong_barrier(&mut away, 1, |_| {});
    let mut returned_home = connect_home(resume_caps);
    assert_eq!(cursor_at(&mut returned_home), (7, 40));
}

fn verify_v1_only_home_is_isolated(dir: &std::path::Path) {
    let hub = start_hub(&test_hub_config(dir.join("hub-v1-home.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away_new = issue_tok(&hub, "dev-away-new", "Away New", DeviceRole::Full, "");

    let (mut home_v1, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    publish_agent_panel(&mut home_v1, "node-home", "panel-1", 1);

    let (mut away_new, _) = connect_peer(
        hub.local_addr(),
        &tok_away_new,
        "dev-away-new",
        "",
        DeviceRole::Full,
        convo_caps(),
    );
    let _ = wait_for(&mut away_new, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    send_env(
        &mut away_new,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
            tail: None,
        }),
    );
    let fb = wait_for(&mut away_new, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFallback(f) => Some(f),
        _ => None,
    })
    .expect("fallback unavailable for v1-only home");
    assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);
    ping_pong_barrier(&mut home_v1, 1, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationSubscribe(_)),
            "v1-only home without epoch capability must never receive ConversationSubscribe"
        );
    });
}

fn verify_v1_only_away_is_isolated(dir: &std::path::Path) {
    let hub = start_hub(&test_hub_config(dir.join("hub-v1-away.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away_v1 = issue_tok(&hub, "dev-away-v1", "Away V1", DeviceRole::Full, "");

    let (mut home_new, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        convo_caps(),
    );
    publish_agent_panel(&mut home_new, "node-home", "panel-1", 2);
    let (mut away_v1, _) = connect_peer(
        hub.local_addr(),
        &tok_away_v1,
        "dev-away-v1",
        "",
        DeviceRole::Full,
        vec![CAPABILITY_CONVERSATION_V1.into()],
    );
    let _ = wait_for(&mut away_v1, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");
    send_env(
        &mut away_v1,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
            tail: None,
        }),
    );
    // Drain away_v1 first so the hub is guaranteed to have processed its subscribe before checking home_new.
    ping_pong_barrier(&mut away_v1, 2, |p| {
        assert!(
            !matches!(
                p,
                EnvelopePayload::ConversationFull(_)
                    | EnvelopePayload::ConversationDelta(_)
                    | EnvelopePayload::ConversationFallback(_)
            ),
            "v1-only away must receive no conversation frames"
        );
    });
    ping_pong_barrier(&mut home_new, 3, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationSubscribe(_)),
            "home must never receive ConversationSubscribe from v1-only away"
        );
    });
}

#[test]
fn hub_isolates_v1_only_peer_without_epoch_capability() {
    let dir = tempdir().expect("tempdir");
    // Run the two isolation cases on separate hubs so the capable away session from
    // the v1-only home check cannot race with the upgraded home connecting in case 2.
    verify_v1_only_home_is_isolated(dir.path());
    verify_v1_only_away_is_isolated(dir.path());
}

#[test]
fn hub_relays_conversation_history_request_and_page_and_enforces_direction() {
    use horizon_sync_protocol::ConversationHistoryRequest;

    let (_dir, _hub, mut home, mut away, sub_id) = setup_history_relay_pair();

    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 11,
            stream_epoch: 9,
            before_line: 2500,
        }),
    );
    let req_at_home = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryRequest(r) => Some(r),
        _ => None,
    })
    .expect("history request at home");
    assert_eq!(
        (
            req_at_home.subscriber_id,
            req_at_home.request_id,
            req_at_home.before_line
        ),
        (sub_id, 11, 2500)
    );

    send_env(
        &mut home,
        EnvelopePayload::ConversationHistoryPage(sample_history_page(req_at_home.subscriber_id)),
    );
    let page_at_away = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryPage(p) => Some(p),
        _ => None,
    })
    .expect("history page at away");
    assert_eq!(
        (
            page_at_away.subscriber_id,
            page_at_away.request_id,
            page_at_away.blocks.len(),
            page_at_away.blocks[0].id
        ),
        (0, 11, 1, 1900)
    );

    // Direction enforcement (away -> page): triggers fatal policy violation.
    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryPage(sample_history_page(1)),
    );
    let err = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::Error(e) => Some(e),
        _ => None,
    })
    .expect("away page direction violation");
    assert!(err.fatal);

    // Direction enforcement (home -> request): triggers fatal policy violation.
    send_env(
        &mut home,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 12,
            stream_epoch: 9,
            before_line: 2000,
        }),
    );
    let home_err = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::Error(e) => Some(e),
        _ => None,
    })
    .expect("home request direction violation");
    assert!(home_err.fatal);
}

#[test]
fn hub_returns_unavailable_for_old_home_or_unsubscribed_history_request() {
    use horizon_sync_protocol::{
        CAPABILITY_CONVERSATION_HISTORY_V1, ConversationHistoryOutcome, ConversationHistoryRequest,
    };

    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub-history-old.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");
    let old_home_caps = vec![
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
    ];
    let (mut home, _) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        old_home_caps,
    );
    publish_agent_panel(&mut home, "node-home", "panel-1", 1);

    let away_caps = vec![
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        CAPABILITY_CONVERSATION_HISTORY_V1.to_owned(),
    ];
    let (mut away, _) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        away_caps,
    );
    let _ = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    // 1. Unsubscribed panel -> Unavailable.
    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 1,
            stream_epoch: 1,
            before_line: 100,
        }),
    );
    let unsub_reply = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryPage(p) if p.request_id == 1 => Some(p),
        _ => None,
    })
    .expect("unsubscribed reply");
    assert_eq!(unsub_reply.outcome, ConversationHistoryOutcome::Unavailable as i32);

    // 2. Subscribed panel on old home without conversation-history-v1 -> Unavailable.
    send_env(
        &mut away,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            ..ConversationSubscribe::default()
        }),
    );
    let _ = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("subscribe at old home");

    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 2,
            stream_epoch: 1,
            before_line: 100,
        }),
    );
    let old_home_reply = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryPage(p) if p.request_id == 2 => Some(p),
        _ => None,
    })
    .expect("old home reply");
    assert_eq!(old_home_reply.outcome, ConversationHistoryOutcome::Unavailable as i32);
    ping_pong_barrier(&mut home, 99, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationHistoryRequest(_)),
            "old home must never receive ConversationHistoryRequest"
        );
    });
}

fn setup_history_relay_pair() -> (tempfile::TempDir, horizon_hub::HubHandle, ClientWs, ClientWs, u64) {
    use horizon_sync_protocol::CAPABILITY_CONVERSATION_HISTORY_V1;

    let dir = tempdir().expect("tempdir");
    let hub = start_hub(&test_hub_config(dir.path().join("hub-history.sqlite"))).expect("start hub");
    let tok_home = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_away = issue_tok(&hub, "dev-away", "Away", DeviceRole::ViewAndApprove, "");
    let caps = vec![
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        CAPABILITY_CONVERSATION_HISTORY_V1.to_owned(),
    ];
    let (mut home, welcome_home) = connect_peer(
        hub.local_addr(),
        &tok_home,
        "dev-home",
        "node-home",
        DeviceRole::Full,
        caps.clone(),
    );
    assert!(
        welcome_home
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_CONVERSATION_HISTORY_V1)
    );
    publish_agent_panel(&mut home, "node-home", "panel-1", 1);

    let (mut away, welcome_away) = connect_peer(
        hub.local_addr(),
        &tok_away,
        "dev-away",
        "",
        DeviceRole::ViewAndApprove,
        caps,
    );
    assert!(
        welcome_away
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_CONVERSATION_HISTORY_V1)
    );
    let _ = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::BoardSummary(b) if !b.panels.is_empty() => Some(b),
        _ => None,
    })
    .expect("board summary");

    send_env(
        &mut away,
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            ..ConversationSubscribe::default()
        }),
    );
    let sub_at_home = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationSubscribe(s) => Some(s),
        _ => None,
    })
    .expect("subscribe at home");
    assert_ne!(sub_at_home.subscriber_id, 0);
    (dir, hub, home, away, sub_at_home.subscriber_id)
}

fn sample_history_page(subscriber_id: u64) -> horizon_sync_protocol::ConversationHistoryPage {
    use horizon_sync_protocol::{ConversationHistoryOutcome, ConversationHistoryPage};
    ConversationHistoryPage {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        subscriber_id,
        request_id: 11,
        stream_epoch: 9,
        before_line: 2500,
        outcome: ConversationHistoryOutcome::Ok as i32,
        chunk_count: 1,
        blocks: vec![ConversationBlock {
            id: 1900,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: "older tide log".into(),
                    style_bits: 0,
                    link: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
        has_more_above: true,
        unloaded_older_rows: 1000,
        page_rows: 512,
        ..ConversationHistoryPage::default()
    }
}

#[test]
fn hub_history_relay_drops_superseded_ended_and_stale_epoch_pages() {
    use horizon_sync_protocol::ConversationHistoryRequest;

    let (_dir, _hub, mut home, mut away, sub_id) = setup_history_relay_pair();

    // 1. New request while a page is pending: request 102 supersedes 101.
    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 101,
            stream_epoch: 9,
            before_line: 3000,
        }),
    );
    let req1 = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryRequest(r) => Some(r),
        _ => None,
    })
    .expect("req 101 at home");
    assert_eq!((req1.subscriber_id, req1.request_id), (sub_id, 101));

    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 102,
            stream_epoch: 9,
            before_line: 2500,
        }),
    );
    let req2 = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryRequest(r) => Some(r),
        _ => None,
    })
    .expect("req 102 at home");
    assert_eq!((req2.subscriber_id, req2.request_id), (sub_id, 102));

    // Late page for superseded request 101 arrives before request 102's page.
    let mut late_101 = sample_history_page(sub_id);
    late_101.request_id = 101;
    late_101.stream_epoch = 9;
    late_101.blocks[0].id = 1800;
    send_env(&mut home, EnvelopePayload::ConversationHistoryPage(late_101));

    let mut page_102 = sample_history_page(sub_id);
    page_102.request_id = 102;
    page_102.stream_epoch = 9;
    page_102.blocks[0].id = 1900;
    send_env(&mut home, EnvelopePayload::ConversationHistoryPage(page_102.clone()));

    let delivered = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryPage(p) => Some(p),
        _ => None,
    })
    .expect("away receives page 102");
    assert_eq!(delivered.request_id, 102);
    assert_eq!(delivered.blocks[0].id, 1900);

    // 2. Stale/duplicate page after request 102 already ended must be dropped.
    send_env(&mut home, EnvelopePayload::ConversationHistoryPage(page_102));
    ping_pong_barrier(&mut home, 51, |_| {});
    ping_pong_barrier(&mut away, 52, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationHistoryPage(_)),
            "ended request must not relay a stale duplicate page"
        );
    });

    // 3. Stale page after stream_epoch rotates must be dropped.
    send_env(
        &mut away,
        EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 0,
            request_id: 103,
            stream_epoch: 9,
            before_line: 2000,
        }),
    );
    let req3 = wait_for(&mut home, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationHistoryRequest(r) => Some(r),
        _ => None,
    })
    .expect("req 103 at home");
    assert_eq!(req3.request_id, 103);

    // Rotate stream_epoch from 9 to 10 via ConversationFull.
    let mut full = sample_full("node-home", "panel-1", sub_id, 1);
    full.stream_epoch = 10;
    send_env(&mut home, EnvelopePayload::ConversationFull(full));
    let got_full = wait_for(&mut away, EVENT_WAIT_TIMEOUT, |p| match p {
        EnvelopePayload::ConversationFull(f) => Some(f),
        _ => None,
    })
    .expect("away receives epoch 10 full");
    assert_eq!(got_full.stream_epoch, 10);

    // Home sends a stale page for request 103 on old epoch 9; hub must drop it.
    let mut stale_103 = sample_history_page(sub_id);
    stale_103.request_id = 103;
    stale_103.stream_epoch = 9;
    send_env(&mut home, EnvelopePayload::ConversationHistoryPage(stale_103));
    ping_pong_barrier(&mut home, 53, |_| {});
    ping_pong_barrier(&mut away, 54, |p| {
        assert!(
            !matches!(p, EnvelopePayload::ConversationHistoryPage(_)),
            "stale page after stream_epoch change must not be relayed"
        );
    });
}
