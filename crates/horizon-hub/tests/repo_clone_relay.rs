use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, Ping, Pong, RepoCloneCancel,
    RepoCloneDestinationState, RepoCloneEvent, RepoClonePhase, RepoCloneProbeOutcome, RepoCloneProbeReply,
    RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart, RepoCloneState, RepoSearchReply, RepoSearchRequest,
    RepoSearchRow, RepoSearchStatus, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;
const WAIT: Duration = Duration::from_secs(3);

fn send(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv_until<F>(ws: &mut ClientWs, timeout: Duration, mut pred: F) -> Option<EnvelopePayload>
where
    F: FnMut(&EnvelopePayload) -> bool,
{
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                let Ok(SyncEnvelope { payload: Some(p) }) = decode_and_sanitize_envelope(&b) else {
                    continue;
                };
                if let EnvelopePayload::Ping(ping) = &p {
                    let pong = Pong {
                        seq: ping.seq,
                        sent_at_ms: ping.sent_at_ms,
                        node_health: Vec::new(),
                    };
                    send(ws, EnvelopePayload::Pong(pong));
                    continue;
                }
                if pred(&p) {
                    return Some(p);
                }
            }
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            _ => return None,
        }
    }
    None
}

fn connect(addr: SocketAddr, tok: &str, dev: &str, node: &str, role: DeviceRole, cap: bool) -> (ClientWs, Vec<String>) {
    let req = build_bearer_ws_request(&format!("ws://{addr}/sync"), tok).expect("req");
    let (mut ws, _) = tungstenite::connect(req).expect("connect");
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(20)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    }
    let mut capabilities = vec!["line_log_v2".into()];
    if cap {
        capabilities.push(CAPABILITY_REPO_CLONE_V1.into());
    }
    send(
        &mut ws,
        EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: dev.into(),
            node_id: node.into(),
            display_name: dev.into(),
            color_idx: 0,
            role: role as i32,
            capabilities,
            known_store_id: String::new(),
            ..Default::default()
        }),
    );
    let Some(EnvelopePayload::Welcome(w)) = recv_until(&mut ws, WAIT, |p| matches!(p, EnvelopePayload::Welcome(_)))
    else {
        panic!("expected Welcome");
    };
    (ws, w.capabilities)
}

fn barrier(ws: &mut ClientWs, seq: u64, mut inspect: impl FnMut(&EnvelopePayload)) {
    send(
        ws,
        EnvelopePayload::Ping(Ping {
            seq,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    let ok = recv_until(ws, WAIT, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == seq => true,
        other => {
            inspect(other);
            false
        }
    });
    assert!(ok.is_some(), "expected Pong barrier {seq}");
}

fn issue(hub: &HubHandle, id: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, id, role, node, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    })
}

fn search_req(node: &str, id: u64, q: &str) -> EnvelopePayload {
    EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
        node_id: node.into(),
        request_id: id,
        query: q.into(),
    })
}

fn search_ok(node: &str, id: u64) -> EnvelopePayload {
    EnvelopePayload::RepoSearchReply(RepoSearchReply {
        node_id: node.into(),
        request_id: id,
        status: RepoSearchStatus::Ok as i32,
        rows: vec![RepoSearchRow {
            name_with_owner: "acme/parking-web".into(),
            description: "Parking web portal".into(),
            is_private: false,
            is_fork: false,
            local_path: String::new(),
        }],
        truncated: false,
    })
}

fn probe_req(node: &str, id: u64) -> EnvelopePayload {
    EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
        node_id: node.into(),
        request_id: id,
        source: "acme/parking-web".into(),
        destination: String::new(),
    })
}

fn probe_ok(node: &str, id: u64) -> EnvelopePayload {
    EnvelopePayload::RepoCloneProbeReply(RepoCloneProbeReply {
        node_id: node.into(),
        request_id: id,
        outcome: RepoCloneProbeOutcome::Ok as i32,
        host: "github.com".into(),
        name_with_owner: "acme/parking-web".into(),
        destination: "/home/user/github/parking-web".into(),
        destination_state: RepoCloneDestinationState::Free as i32,
    })
}

fn clone_start(node: &str, id: u64) -> EnvelopePayload {
    EnvelopePayload::RepoCloneStart(RepoCloneStart {
        node_id: node.into(),
        request_id: id,
        source: "acme/parking-web".into(),
        destination: "/home/user/github/parking-web".into(),
        workspace_name: "parking-web".into(),
        color_idx: 2,
    })
}

fn clone_cancel(node: &str, id: u64) -> EnvelopePayload {
    EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
        node_id: node.into(),
        request_id: id,
    })
}

fn clone_ev(node: &str, id: u64, state: RepoCloneState, pct: Option<u32>) -> EnvelopePayload {
    let phase = if state == RepoCloneState::Progress {
        RepoClonePhase::ReceivingObjects as i32
    } else {
        0
    };
    let dest = if matches!(state, RepoCloneState::Started | RepoCloneState::Done) {
        "/home/user/github/parking-web".into()
    } else {
        String::new()
    };
    let ws_id = if state == RepoCloneState::Done {
        "ws-parking".into()
    } else {
        String::new()
    };
    EnvelopePayload::RepoCloneEvent(RepoCloneEvent {
        node_id: node.into(),
        request_id: id,
        state: state as i32,
        phase,
        percent: pct,
        stalled: false,
        error: 0,
        error_detail: String::new(),
        refusal: 0,
        destination_state: 0,
        destination: dest,
        workspace_id: ws_id,
    })
}

fn recv_search(ws: &mut ClientWs) -> RepoSearchReply {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoSearchReply(_))) {
        Some(EnvelopePayload::RepoSearchReply(r)) => r,
        other => panic!("expected RepoSearchReply, got {other:?}"),
    }
}

fn recv_probe(ws: &mut ClientWs) -> RepoCloneProbeReply {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoCloneProbeReply(_))) {
        Some(EnvelopePayload::RepoCloneProbeReply(r)) => r,
        other => panic!("expected RepoCloneProbeReply, got {other:?}"),
    }
}

fn recv_event(ws: &mut ClientWs) -> RepoCloneEvent {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoCloneEvent(_))) {
        Some(EnvelopePayload::RepoCloneEvent(ev)) => ev,
        other => panic!("expected RepoCloneEvent, got {other:?}"),
    }
}

fn recv_fwd_search(ws: &mut ClientWs) -> RepoSearchRequest {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoSearchRequest(_))) {
        Some(EnvelopePayload::RepoSearchRequest(r)) => r,
        other => panic!("expected RepoSearchRequest, got {other:?}"),
    }
}

fn recv_fwd_probe(ws: &mut ClientWs) -> RepoCloneProbeRequest {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoCloneProbeRequest(_))) {
        Some(EnvelopePayload::RepoCloneProbeRequest(r)) => r,
        other => panic!("expected RepoCloneProbeRequest, got {other:?}"),
    }
}

fn recv_fwd_start(ws: &mut ClientWs) -> RepoCloneStart {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoCloneStart(_))) {
        Some(EnvelopePayload::RepoCloneStart(r)) => r,
        other => panic!("expected RepoCloneStart, got {other:?}"),
    }
}

fn recv_fwd_cancel(ws: &mut ClientWs) -> RepoCloneCancel {
    match recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::RepoCloneCancel(_))) {
        Some(EnvelopePayload::RepoCloneCancel(r)) => r,
        other => panic!("expected RepoCloneCancel, got {other:?}"),
    }
}

fn assert_policy_violation(ws: &mut ClientWs) {
    let err = recv_until(ws, WAIT, |p| matches!(p, EnvelopePayload::Error(_)));
    assert!(
        matches!(err, Some(EnvelopePayload::Error(ref e)) if e.code == "policy_violation"),
        "expected policy_violation, got {err:?}"
    );
}

fn sqlite_data_version(db_path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(db_path).expect("open sqlite");
    conn.query_row("PRAGMA data_version", [], |row| row.get(0))
        .expect("data_version")
}

#[test]
fn repo_clone_hub_relays_search_probe_start_events_and_cancel_with_id_rewrite() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let asker_tok = issue(&hub, "dev-asker", DeviceRole::Full, "");
    let bystander_tok = issue(&hub, "dev-bystander", DeviceRole::Full, "");

    let (mut node, node_caps) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    assert!(node_caps.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1));
    let (mut asker, asker_caps) = connect(addr, &asker_tok, "dev-asker", "", DeviceRole::Full, true);
    assert!(asker_caps.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1));
    let (mut bystander, _) = connect(addr, &bystander_tok, "dev-bystander", "", DeviceRole::Full, true);

    // Unsolicited replies/events from node are dropped cleanly.
    send(&mut node, search_ok("node-1", 999));
    send(&mut node, probe_ok("node-1", 999));
    send(&mut node, clone_ev("node-1", 999, RepoCloneState::Done, None));
    barrier(&mut node, 21, |_| {});
    barrier(&mut asker, 1, |p| {
        assert!(!matches!(
            p,
            EnvelopePayload::RepoSearchReply(_)
                | EnvelopePayload::RepoCloneProbeReply(_)
                | EnvelopePayload::RepoCloneEvent(_)
        ));
    });

    // 1. Search round-trip with request_id rewrite and restore.
    send(&mut asker, search_req("node-1", 41, "parking"));
    let fwd_s = recv_fwd_search(&mut node);
    assert_eq!((fwd_s.node_id.as_str(), fwd_s.query.as_str()), ("node-1", "parking"));
    assert_ne!(fwd_s.request_id, 41);
    send(&mut node, search_ok("node-1", fwd_s.request_id));
    let sr = recv_search(&mut asker);
    assert_eq!(
        (sr.request_id, sr.status, sr.rows.len()),
        (41, RepoSearchStatus::Ok as i32, 1)
    );
    assert_eq!(sr.rows[0].name_with_owner, "acme/parking-web");

    // 2. Probe round-trip with request_id rewrite and restore.
    send(&mut asker, probe_req("node-1", 42));
    let fwd_p = recv_fwd_probe(&mut node);
    assert_ne!(fwd_p.request_id, 42);
    send(&mut node, probe_ok("node-1", fwd_p.request_id));
    let pr = recv_probe(&mut asker);
    assert_eq!((pr.request_id, pr.outcome), (42, RepoCloneProbeOutcome::Ok as i32));

    // 3. Clone start -> Started -> Progress -> Done with request_id rewrite and restore.
    send(&mut asker, clone_start("node-1", 43));
    let fwd_c = recv_fwd_start(&mut node);
    assert_ne!(fwd_c.request_id, 43);
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Started, None),
    );
    let ev1 = recv_event(&mut asker);
    assert_eq!((ev1.request_id, ev1.state), (43, RepoCloneState::Started as i32));
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Progress, Some(50)),
    );
    let ev2 = recv_event(&mut asker);
    assert_eq!(
        (ev2.request_id, ev2.state, ev2.percent),
        (43, RepoCloneState::Progress as i32, Some(50))
    );
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Done, None),
    );
    let ev3 = recv_event(&mut asker);
    assert_eq!((ev3.request_id, ev3.state), (43, RepoCloneState::Done as i32));

    // 4. Clone start -> Cancel -> Cancelled with request_id rewrite and restore.
    send(&mut asker, clone_start("node-1", 44));
    let fwd_c2 = recv_fwd_start(&mut node);
    send(&mut asker, clone_cancel("node-1", 44));
    let fwd_cancel = recv_fwd_cancel(&mut node);
    assert_eq!(fwd_cancel.request_id, fwd_c2.request_id);
    send(
        &mut node,
        clone_ev("node-1", fwd_c2.request_id, RepoCloneState::Cancelled, None),
    );
    let ev_c = recv_event(&mut asker);
    assert_eq!((ev_c.request_id, ev_c.state), (44, RepoCloneState::Cancelled as i32));

    barrier(&mut bystander, 2, |p| {
        assert!(!matches!(
            p,
            EnvelopePayload::RepoSearchReply(_)
                | EnvelopePayload::RepoCloneProbeReply(_)
                | EnvelopePayload::RepoCloneEvent(_)
        ));
    });
}

#[test]
fn repo_clone_hub_rejects_wrong_direction_and_foreign_node_frames() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node1_tok = issue(&hub, "dev-node-1", DeviceRole::Full, "node-1");
    let node2_tok = issue(&hub, "dev-node-2", DeviceRole::Full, "node-2");
    let away_tok = issue(&hub, "dev-away", DeviceRole::Full, "");

    for frame in [
        search_req("node-1", 1, "q"),
        probe_req("node-1", 2),
        clone_start("node-1", 3),
        clone_cancel("node-1", 4),
    ] {
        let (mut ws, _) = connect(addr, &node1_tok, "dev-node-1", "node-1", DeviceRole::Full, true);
        send(&mut ws, frame);
        assert_policy_violation(&mut ws);
    }

    for frame in [
        search_ok("node-1", 1),
        probe_ok("node-1", 2),
        clone_ev("node-1", 3, RepoCloneState::Done, None),
    ] {
        let (mut ws, _) = connect(addr, &away_tok, "dev-away", "", DeviceRole::Full, true);
        send(&mut ws, frame);
        assert_policy_violation(&mut ws);
    }

    for frame in [
        search_ok("node-1", 1),
        probe_ok("node-1", 2),
        clone_ev("node-1", 3, RepoCloneState::Done, None),
    ] {
        let (mut ws, _) = connect(addr, &node2_tok, "dev-node-2", "node-2", DeviceRole::Full, true);
        send(&mut ws, frame);
        assert_policy_violation(&mut ws);
    }
}

#[test]
fn repo_clone_hub_refuses_view_and_approve_and_missing_capability_or_offline_home() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let old_node_tok = issue(&hub, "dev-old-node", DeviceRole::Full, "node-old");
    let view_tok = issue(&hub, "dev-view", DeviceRole::ViewAndApprove, "");
    let old_away_tok = issue(&hub, "dev-old-away", DeviceRole::Full, "");
    let away_tok = issue(&hub, "dev-away", DeviceRole::Full, "");

    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut old_node, _) = connect(addr, &old_node_tok, "dev-old-node", "node-old", DeviceRole::Full, false);
    let (mut view, _) = connect(addr, &view_tok, "dev-view", "", DeviceRole::ViewAndApprove, true);
    let (mut old_away, _) = connect(addr, &old_away_tok, "dev-old-away", "", DeviceRole::Full, false);
    let (mut away, _) = connect(addr, &away_tok, "dev-away", "", DeviceRole::Full, true);

    // 1. ViewAndApprove -> RoleDenied.
    send(&mut view, search_req("node-1", 1, "q"));
    assert_eq!(recv_search(&mut view).status, RepoSearchStatus::RoleDenied as i32);
    send(&mut view, probe_req("node-1", 2));
    assert_eq!(recv_probe(&mut view).outcome, RepoCloneProbeOutcome::RoleDenied as i32);
    send(&mut view, clone_start("node-1", 3));
    let ce = recv_event(&mut view);
    assert_eq!(
        (ce.state, ce.refusal),
        (RepoCloneState::Refused as i32, RepoCloneRefusal::RoleDenied as i32)
    );
    send(&mut view, clone_cancel("node-1", 3));

    // 2. Away without capability -> Unavailable.
    send(&mut old_away, search_req("node-1", 10, "q"));
    assert_eq!(recv_search(&mut old_away).status, RepoSearchStatus::Unavailable as i32);
    send(&mut old_away, probe_req("node-1", 11));
    assert_eq!(
        recv_probe(&mut old_away).outcome,
        RepoCloneProbeOutcome::Unavailable as i32
    );
    send(&mut old_away, clone_start("node-1", 12));
    let ce = recv_event(&mut old_away);
    assert_eq!(
        (ce.state, ce.refusal),
        (RepoCloneState::Refused as i32, RepoCloneRefusal::Unavailable as i32)
    );

    // 3. Home without capability and offline/unknown home -> Unavailable.
    for target in ["node-old", "node-missing"] {
        send(&mut away, search_req(target, 20, "q"));
        assert_eq!(recv_search(&mut away).status, RepoSearchStatus::Unavailable as i32);
        send(&mut away, probe_req(target, 21));
        assert_eq!(recv_probe(&mut away).outcome, RepoCloneProbeOutcome::Unavailable as i32);
        send(&mut away, clone_start(target, 22));
        let ce = recv_event(&mut away);
        assert_eq!(
            (ce.state, ce.refusal),
            (RepoCloneState::Refused as i32, RepoCloneRefusal::Unavailable as i32)
        );
    }

    for ws in [&mut node, &mut old_node] {
        barrier(ws, 99, |p| {
            assert!(!matches!(
                p,
                EnvelopePayload::RepoSearchRequest(_)
                    | EnvelopePayload::RepoCloneProbeRequest(_)
                    | EnvelopePayload::RepoCloneStart(_)
                    | EnvelopePayload::RepoCloneCancel(_)
            ));
        });
    }
}

#[test]
fn repo_clone_hub_enforces_search_and_probe_replace_timeout_and_rate_limit() {
    let tmp = TempDir::new().expect("tmp");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    cfg.flush_interval = Duration::from_millis(25);
    cfg.repo_search_timeout = Duration::from_millis(160);
    cfg.repo_clone_probe_timeout = Duration::from_millis(160);
    cfg.repo_clone_rate_window = Duration::from_secs(60);
    cfg.repo_clone_max_requests_per_window = 4;
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let away1_tok = issue(&hub, "dev-away-1", DeviceRole::Full, "");
    let away2_tok = issue(&hub, "dev-away-2", DeviceRole::Full, "");

    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut away1, _) = connect(addr, &away1_tok, "dev-away-1", "", DeviceRole::Full, true);

    // 1. Newer search replaces older; late reply for older is dropped.
    send(&mut away1, search_req("node-1", 10, "first"));
    let fwd1 = recv_fwd_search(&mut node);
    send(&mut away1, search_req("node-1", 11, "second"));
    let fwd2 = recv_fwd_search(&mut node);
    send(&mut node, search_ok("node-1", fwd1.request_id));
    send(&mut node, search_ok("node-1", fwd2.request_id));
    assert_eq!(recv_search(&mut away1).request_id, 11);

    // 2. Unanswered search and probe time out independently to Unavailable.
    send(&mut away1, search_req("node-1", 12, "slow"));
    send(&mut away1, probe_req("node-1", 13));
    let s_to = recv_search(&mut away1);
    assert_eq!(
        (s_to.request_id, s_to.status),
        (12, RepoSearchStatus::Unavailable as i32)
    );
    let p_to = recv_probe(&mut away1);
    assert_eq!(
        (p_to.request_id, p_to.outcome),
        (13, RepoCloneProbeOutcome::Unavailable as i32)
    );

    // 3. Rate limit enforced per device_id across concurrent sessions.
    let (mut away2_a, _) = connect(addr, &away2_tok, "dev-away-2", "", DeviceRole::Full, true);
    let (mut away2_b, _) = connect(addr, &away2_tok, "dev-away-2", "", DeviceRole::Full, true);
    send(&mut away2_a, search_req("node-offline", 1, "a"));
    assert_eq!(recv_search(&mut away2_a).status, RepoSearchStatus::Unavailable as i32);
    send(&mut away2_b, search_req("node-offline", 2, "b"));
    assert_eq!(recv_search(&mut away2_b).status, RepoSearchStatus::Unavailable as i32);
    send(&mut away2_a, probe_req("node-offline", 3));
    assert_eq!(
        recv_probe(&mut away2_a).outcome,
        RepoCloneProbeOutcome::Unavailable as i32
    );
    send(&mut away2_b, probe_req("node-offline", 4));
    assert_eq!(
        recv_probe(&mut away2_b).outcome,
        RepoCloneProbeOutcome::Unavailable as i32
    );

    send(&mut away2_a, search_req("node-1", 5, "over"));
    assert_eq!(recv_search(&mut away2_a).status, RepoSearchStatus::Unavailable as i32);
    barrier(&mut node, 55, |p| {
        if let EnvelopePayload::RepoSearchRequest(r) = p {
            assert_ne!(r.query, "over");
        }
    });
}

#[test]
fn repo_clone_hub_enforces_clone_concurrency_and_owner_only_cancel() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let a_tok = issue(&hub, "dev-a", DeviceRole::Full, "");
    let b_tok = issue(&hub, "dev-b", DeviceRole::Full, "");
    let c_tok = issue(&hub, "dev-c", DeviceRole::Full, "");

    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut a1, _) = connect(addr, &a_tok, "dev-a", "", DeviceRole::Full, true);
    let (mut a2, _) = connect(addr, &a_tok, "dev-a", "", DeviceRole::Full, true);
    let (mut b, _) = connect(addr, &b_tok, "dev-b", "", DeviceRole::Full, true);
    let (mut c, _) = connect(addr, &c_tok, "dev-c", "", DeviceRole::Full, true);

    send(&mut a1, clone_start("node-1", 101));
    let fwd_a = recv_fwd_start(&mut node);

    // Second clone from dev-a on a second session -> REFUSED + BUSY.
    send(&mut a2, clone_start("node-1", 102));
    let busy_dev = recv_event(&mut a2);
    assert_eq!(
        (busy_dev.request_id, busy_dev.state, busy_dev.refusal),
        (102, RepoCloneState::Refused as i32, RepoCloneRefusal::Busy as i32)
    );

    // dev-b takes slot #2 on node-1; dev-c gets REFUSED + BUSY (per-home cap = 2).
    send(&mut b, clone_start("node-1", 201));
    let _fwd_b = recv_fwd_start(&mut node);
    send(&mut c, clone_start("node-1", 301));
    let busy_home = recv_event(&mut c);
    assert_eq!(
        (busy_home.request_id, busy_home.state, busy_home.refusal),
        (301, RepoCloneState::Refused as i32, RepoCloneRefusal::Busy as i32)
    );

    // Non-owner cancel is ignored.
    send(&mut b, clone_cancel("node-1", 101));
    send(&mut b, clone_cancel("node-1", fwd_a.request_id));
    barrier(&mut node, 66, |p| {
        assert!(!matches!(
            p,
            EnvelopePayload::RepoCloneCancel(_) | EnvelopePayload::RepoCloneStart(_)
        ));
    });

    // Owner cancel forwards; terminal Cancelled frees the slot for dev-c.
    send(&mut a1, clone_cancel("node-1", 101));
    assert_eq!(recv_fwd_cancel(&mut node).request_id, fwd_a.request_id);
    send(
        &mut node,
        clone_ev("node-1", fwd_a.request_id, RepoCloneState::Cancelled, None),
    );
    assert_eq!(recv_event(&mut a1).state, RepoCloneState::Cancelled as i32);

    send(&mut c, clone_start("node-1", 302));
    let _ = recv_fwd_start(&mut node);
}

#[test]
fn repo_clone_hub_drops_progress_and_delivers_terminal_under_full_queue() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let away_tok = issue(&hub, "dev-away", DeviceRole::Full, "");
    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut away, _) = connect(addr, &away_tok, "dev-away", "", DeviceRole::Full, true);

    send(&mut away, clone_start("node-1", 77));
    let fwd = recv_fwd_start(&mut node);

    assert_eq!(hub.set_device_outbound_paused("dev-away", true), 1);
    send(
        &mut node,
        clone_ev("node-1", fwd.request_id, RepoCloneState::Started, None),
    );
    for pct in 1..=40u32 {
        send(
            &mut node,
            clone_ev("node-1", fwd.request_id, RepoCloneState::Progress, Some(pct)),
        );
    }
    send(
        &mut node,
        clone_ev("node-1", fwd.request_id, RepoCloneState::Done, None),
    );
    barrier(&mut node, 77, |_| {});
    assert_eq!(hub.set_device_outbound_paused("dev-away", false), 1);

    let (mut progress_seen, mut done_seen) = (0usize, false);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline && !done_seen {
        if let Some(EnvelopePayload::RepoCloneEvent(ev)) = recv_until(&mut away, Duration::from_millis(400), |p| {
            matches!(p, EnvelopePayload::RepoCloneEvent(_))
        }) {
            assert_eq!(ev.request_id, 77);
            if ev.state == RepoCloneState::Progress as i32 {
                progress_seen += 1;
            } else if ev.state == RepoCloneState::Done as i32 {
                done_seen = true;
            }
        }
    }
    assert!(done_seen, "terminal Done event must be delivered");
    assert!(
        progress_seen < 40,
        "expected progress drops under backpressure, saw {progress_seen}"
    );
}

#[test]
fn repo_clone_hub_keeps_clone_on_device_disconnect_and_cancels_on_revoke() {
    let tmp = TempDir::new().expect("tmp");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let a_tok = issue(&hub, "dev-a", DeviceRole::Full, "");
    let b_tok = issue(&hub, "dev-b", DeviceRole::Full, "");
    let c_tok = issue(&hub, "dev-c", DeviceRole::Full, "");

    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut a, _) = connect(addr, &a_tok, "dev-a", "", DeviceRole::Full, true);
    let (mut b, _) = connect(addr, &b_tok, "dev-b", "", DeviceRole::Full, true);
    let (mut c, _) = connect(addr, &c_tok, "dev-c", "", DeviceRole::Full, true);

    // dev-a starts clone #1, then disconnects; home must NOT receive cancel (decision D4).
    send(&mut a, clone_start("node-1", 10));
    let fwd_a = recv_fwd_start(&mut node);
    drop(a);
    barrier(&mut node, 1, |p| {
        assert!(!matches!(p, EnvelopePayload::RepoCloneCancel(_)));
    });

    // dev-b starts clone #2; dev-c gets BUSY because dev-a's clone still holds slot #1.
    send(&mut b, clone_start("node-1", 20));
    let fwd_b = recv_fwd_start(&mut node);
    send(&mut c, clone_start("node-1", 30));
    let busy = recv_event(&mut c);
    assert_eq!(
        (busy.state, busy.refusal),
        (RepoCloneState::Refused as i32, RepoCloneRefusal::Busy as i32)
    );

    // dev-a reconnects: per-device limit still holds and old clone events are dropped.
    let (mut a_new, _) = connect(addr, &a_tok, "dev-a", "", DeviceRole::Full, true);
    send(&mut a_new, clone_start("node-1", 11));
    assert_eq!(recv_event(&mut a_new).refusal, RepoCloneRefusal::Busy as i32);
    send(
        &mut node,
        clone_ev("node-1", fwd_a.request_id, RepoCloneState::Progress, Some(70)),
    );
    send(
        &mut node,
        clone_ev("node-1", fwd_a.request_id, RepoCloneState::Done, None),
    );
    // The hub must read the two events of the home before the checks below:
    // a Pong on the socket of the home proves it.
    barrier(&mut node, 20, |_| {});
    barrier(&mut a_new, 2, |p| {
        assert!(!matches!(p, EnvelopePayload::RepoCloneEvent(_)));
    });

    // Terminal Done freed slot #1 so dev-c can start.
    send(&mut c, clone_start("node-1", 31));
    let fwd_c = recv_fwd_start(&mut node);

    // Revoking connected dev-b sends cancel to home.
    assert!(hub.revoke_device("dev-b").expect("revoke dev-b"));
    assert_eq!(recv_fwd_cancel(&mut node).request_id, fwd_b.request_id);

    // Revoking already-disconnected dev-c also sends cancel to home.
    drop(c);
    barrier(&mut node, 3, |p| {
        assert!(!matches!(p, EnvelopePayload::RepoCloneCancel(_)));
    });
    assert!(hub.revoke_device("dev-c").expect("revoke dev-c"));
    assert_eq!(recv_fwd_cancel(&mut node).request_id, fwd_c.request_id);
}

#[test]
fn repo_clone_hub_handles_home_disconnect_and_writes_zero_sqlite() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("hub.sqlite");
    let cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path.clone());
    let hub = start_hub(&cfg).expect("hub");
    let addr = hub.local_addr();

    let node_tok = issue(&hub, "dev-node", DeviceRole::Full, "node-1");
    let away_tok = issue(&hub, "dev-away", DeviceRole::Full, "");
    let (mut node, _) = connect(addr, &node_tok, "dev-node", "node-1", DeviceRole::Full, true);
    let (mut away, _) = connect(addr, &away_tok, "dev-away", "", DeviceRole::Full, true);

    std::thread::sleep(Duration::from_millis(80));
    let version_before = sqlite_data_version(&db_path);

    send(&mut away, search_req("node-1", 1, "acme"));
    let fwd_s = recv_fwd_search(&mut node);
    send(&mut node, search_ok("node-1", fwd_s.request_id));
    assert_eq!(recv_search(&mut away).request_id, 1);

    send(&mut away, probe_req("node-1", 2));
    let fwd_p = recv_fwd_probe(&mut node);
    send(&mut node, probe_ok("node-1", fwd_p.request_id));
    assert_eq!(recv_probe(&mut away).request_id, 2);

    send(&mut away, clone_start("node-1", 3));
    let fwd_c = recv_fwd_start(&mut node);
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Started, None),
    );
    assert_eq!(recv_event(&mut away).state, RepoCloneState::Started as i32);
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Progress, Some(40)),
    );
    assert_eq!(recv_event(&mut away).state, RepoCloneState::Progress as i32);
    send(
        &mut node,
        clone_ev("node-1", fwd_c.request_id, RepoCloneState::Done, None),
    );
    assert_eq!(recv_event(&mut away).state, RepoCloneState::Done as i32);

    assert_eq!(
        version_before,
        sqlite_data_version(&db_path),
        "expected zero SQLite writes"
    );

    // Home disconnect notifies open search, probe, and running clone with Unavailable.
    send(&mut away, search_req("node-1", 51, "open"));
    send(&mut away, probe_req("node-1", 52));
    send(&mut away, clone_start("node-1", 53));
    let _ = recv_fwd_start(&mut node);
    drop(node);

    let sr = recv_search(&mut away);
    assert_eq!((sr.request_id, sr.status), (51, RepoSearchStatus::Unavailable as i32));
    let pr = recv_probe(&mut away);
    assert_eq!(
        (pr.request_id, pr.outcome),
        (52, RepoCloneProbeOutcome::Unavailable as i32)
    );
    let ce = recv_event(&mut away);
    assert_eq!(
        (ce.request_id, ce.state, ce.refusal),
        (53, RepoCloneState::Refused as i32, RepoCloneRefusal::Unavailable as i32)
    );
}
