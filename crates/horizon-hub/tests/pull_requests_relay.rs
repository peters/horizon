use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_PULL_REQUEST_PICTURES_V1, CAPABILITY_PULL_REQUESTS_V1,
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, GithubItem, GithubItemState, GithubReferenceFound,
    GithubReferenceReply, GithubReferenceRequest, GithubReferenceStatus, GithubReferenceTarget, Hello,
    PROTOCOL_VERSION, Ping, Pong, PullRequestChecks, PullRequestListReply, PullRequestListRequest,
    PullRequestListStatus, PullRequestMerge, PullRequestPictureReply, PullRequestPictureRequest,
    PullRequestPictureStatus, PullRequestReach, PullRequestReview, PullRequestRow, PullRequestState, SyncEnvelope,
    decode_and_sanitize_envelope, decode_envelope, encode_envelope, github_reference_error_reply,
    pull_request_list_error_reply, pull_request_picture_error_reply,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type ClientWs = WebSocket<MaybeTlsStream<TcpStream>>;
const WAIT: Duration = Duration::from_secs(3);
const NODE: &str = "node-1";

struct Fixture {
    hub: HubHandle,
    addr: SocketAddr,
    tmp: TempDir,
}

impl Fixture {
    fn start(change: impl FnOnce(&mut HubConfig)) -> Self {
        let tmp = TempDir::new().expect("tmp");
        let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
        change(&mut cfg);
        let hub = start_hub(&cfg).expect("hub");
        let addr = hub.local_addr();
        Self { hub, addr, tmp }
    }

    fn join(&self, dev: &str, node: &str, role: DeviceRole, capability: &str) -> ClientWs {
        self.join_with(dev, node, role, &[capability])
    }

    fn join_with(&self, dev: &str, node: &str, role: DeviceRole, capabilities: &[&str]) -> ClientWs {
        let token = self.hub.with_store(|s| {
            s.issue_device(dev, dev, role, node, unix_now_ms())
                .expect("issue")
                .bearer_token
                .to_string()
        });
        let req = build_bearer_ws_request(&format!("ws://{}/sync", self.addr), &token).expect("req");
        let (mut ws, _) = tungstenite::connect(req).expect("connect");
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(Duration::from_millis(20)))
                .expect("read timeout");
        }
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: dev.into(),
            node_id: node.into(),
            display_name: dev.into(),
            role: role as i32,
            capabilities: ["line_log_v2"].iter().chain(capabilities).map(|&c| c.into()).collect(),
            ..Default::default()
        };
        send(&mut ws, EnvelopePayload::Hello(hello));
        let welcome = recv(&mut ws, |p| match p {
            EnvelopePayload::Welcome(w) => Some(w),
            _ => None,
        });
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_PULL_REQUESTS_V1));
        ws
    }

    fn home(&self) -> ClientWs {
        self.join("dev-node", NODE, DeviceRole::Full, CAPABILITY_PULL_REQUESTS_V1)
    }

    fn away(&self, dev: &str) -> ClientWs {
        self.join(dev, "", DeviceRole::Full, CAPABILITY_PULL_REQUESTS_V1)
    }
}

fn send(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv_with<T>(
    ws: &mut ClientWs,
    decode: impl Fn(&[u8]) -> Result<SyncEnvelope, horizon_sync_protocol::WireCodecError>,
    mut pick: impl FnMut(EnvelopePayload) -> Option<T>,
) -> T {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode(&bytes).expect("decode").payload;
                match payload.expect("payload") {
                    EnvelopePayload::Ping(Ping { seq, sent_at_ms, .. }) => {
                        send(
                            ws,
                            EnvelopePayload::Pong(Pong {
                                seq,
                                sent_at_ms,
                                node_health: Vec::new(),
                            }),
                        );
                    }
                    other => {
                        if let Some(found) = pick(other) {
                            return found;
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => panic!("socket closed: {e}"),
        }
    }
    panic!("no matching payload in {WAIT:?}");
}

fn recv<T>(ws: &mut ClientWs, pick: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    recv_with(ws, decode_and_sanitize_envelope, pick)
}

fn recv_raw_reply(ws: &mut ClientWs) -> PullRequestListReply {
    recv_with(ws, decode_envelope, |p| match p {
        EnvelopePayload::PullRequestListReply(reply) => Some(reply),
        _ => None,
    })
}

fn ask(ws: &mut ClientWs, node_id: &str, request_id: u64) {
    let request = PullRequestListRequest {
        node_id: node_id.into(),
        request_id,
    };
    send(ws, EnvelopePayload::PullRequestListRequest(request));
}

fn recv_ask(ws: &mut ClientWs) -> PullRequestListRequest {
    recv(ws, |p| match p {
        EnvelopePayload::PullRequestListRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_reply(ws: &mut ClientWs) -> PullRequestListReply {
    recv(ws, |p| match p {
        EnvelopePayload::PullRequestListReply(reply) => Some(reply),
        _ => None,
    })
}

fn assert_refused(ws: &mut ClientWs, node_id: &str, request_id: u64, status: PullRequestListStatus) {
    let expected = pull_request_list_error_reply(node_id, request_id, status);
    assert_eq!(recv_reply(ws), expected);
}

fn assert_no_request(ws: &mut ClientWs) {
    send(
        ws,
        EnvelopePayload::Ping(Ping {
            seq: 99,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    recv(ws, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == 99 => Some(()),
        EnvelopePayload::PullRequestListRequest(req) => panic!("home received {req:?}"),
        _ => None,
    });
}

fn assert_policy_violation(ws: &mut ClientWs) {
    let code = recv(ws, |p| match p {
        EnvelopePayload::Error(e) => Some(e.code),
        _ => None,
    });
    assert_eq!(code, "policy_violation");
}

fn answer(request_id: u64) -> PullRequestListReply {
    PullRequestListReply {
        node_id: NODE.into(),
        request_id,
        status: PullRequestListStatus::Ok as i32,
        rows: vec![PullRequestRow {
            repository: "acme/parking-web".into(),
            number: 7,
            title: "Fix the gate".into(),
            head_branch: "fix/gate".into(),
            state: PullRequestState::Open as i32,
            checks: PullRequestChecks::Pending as i32,
            review: PullRequestReview::Required as i32,
            updated_ms: 300,
            finished_ms: 0,
            summary: "The gate opens again.".into(),
            has_picture: true,
            merge: PullRequestMerge::Conflict as i32,
            panel_id: "panel-7".into(),
            reach: PullRequestReach::Unspecified as i32,
            test_build: String::new(),
        }],
        truncated: true,
    }
}

#[test]
fn sync_pull_requests_hub_relays_per_device_without_store_writes() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away_a = fx.away("away-a");
    let mut away_b = fx.away("away-b");
    std::thread::sleep(Duration::from_millis(80));
    let store = rusqlite::Connection::open(fx.tmp.path().join("hub.sqlite")).expect("open sqlite");
    let version = || -> i64 {
        store
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .expect("data_version")
    };
    let before = version();

    // Both devices use the same request ID. The hub keeps them apart.
    ask(&mut away_a, NODE, 5);
    let relayed_a = recv_ask(&mut home);
    ask(&mut away_b, NODE, 5);
    let relayed_b = recv_ask(&mut home);
    assert_ne!(relayed_a.request_id, relayed_b.request_id);
    let loading = pull_request_list_error_reply(NODE, relayed_b.request_id, PullRequestListStatus::Loading);
    send(&mut home, EnvelopePayload::PullRequestListReply(loading));
    let full = answer(relayed_a.request_id);
    send(&mut home, EnvelopePayload::PullRequestListReply(full));
    assert_refused(&mut away_b, NODE, 5, PullRequestListStatus::Loading);
    assert_eq!(recv_reply(&mut away_a), answer(5));

    // A second answer to the same request has no route.
    let late = answer(relayed_a.request_id);
    send(&mut home, EnvelopePayload::PullRequestListReply(late));
    ask(&mut away_a, NODE, 6);
    let relayed = recv_ask(&mut home);
    send(
        &mut home,
        EnvelopePayload::PullRequestListReply(answer(relayed.request_id)),
    );
    assert_eq!(recv_reply(&mut away_a).request_id, 6);
    assert_eq!(version(), before, "the relay wrote to the store");
}

#[test]
fn sync_pull_requests_hub_refuses_role_capability_and_absent_home() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut old_home = fx.join("dev-old", "node-old", DeviceRole::Full, CAPABILITY_REPO_CLONE_V1);
    let mut viewer = fx.join("viewer", "", DeviceRole::ViewAndApprove, CAPABILITY_PULL_REQUESTS_V1);
    let mut old_away = fx.join("old-away", "", DeviceRole::Full, CAPABILITY_REPO_CLONE_V1);
    let mut away = fx.away("away");

    ask(&mut viewer, NODE, 1);
    assert_refused(&mut viewer, NODE, 1, PullRequestListStatus::RoleDenied);
    ask(&mut old_away, NODE, 2);
    assert_refused(&mut old_away, NODE, 2, PullRequestListStatus::Unavailable);
    ask(&mut away, "node-old", 3);
    assert_refused(&mut away, "node-old", 3, PullRequestListStatus::Unavailable);
    ask(&mut away, "node-absent", 4);
    assert_refused(&mut away, "node-absent", 4, PullRequestListStatus::Unavailable);
    assert_no_request(&mut home);
    assert_no_request(&mut old_home);

    // A home disconnect ends the open request.
    ask(&mut away, NODE, 6);
    let _ = recv_ask(&mut home);
    drop(home);
    assert_refused(&mut away, NODE, 6, PullRequestListStatus::Unavailable);
}

#[test]
fn sync_pull_requests_hub_rejects_wrong_direction() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away");
    send(&mut away, EnvelopePayload::PullRequestListReply(answer(1)));
    assert_policy_violation(&mut away);

    let mut foreign = answer(1);
    foreign.node_id = "node-2".into();
    send(&mut home, EnvelopePayload::PullRequestListReply(foreign));
    assert_policy_violation(&mut home);

    let mut home = fx.join("dev-3", "node-3", DeviceRole::Full, CAPABILITY_PULL_REQUESTS_V1);
    ask(&mut home, "node-3", 1);
    assert_policy_violation(&mut home);
}

#[test]
fn sync_pull_requests_hub_replaces_times_out_and_limits_rate() {
    let fx = Fixture::start(|cfg| {
        cfg.flush_interval = Duration::from_millis(25);
        cfg.repo_search_timeout = Duration::from_millis(400);
        cfg.repo_clone_rate_window = Duration::from_secs(60);
        cfg.repo_clone_max_requests_per_window = 3;
    });
    let mut home = fx.home();
    let mut away = fx.away("away");

    // The newer request replaces the older one. The late answer to the older one is dropped.
    ask(&mut away, NODE, 1);
    let first = recv_ask(&mut home);
    ask(&mut away, NODE, 2);
    let second = recv_ask(&mut home);
    for request in [first, second] {
        send(
            &mut home,
            EnvelopePayload::PullRequestListReply(answer(request.request_id)),
        );
    }
    assert_eq!(recv_reply(&mut away).request_id, 2);

    ask(&mut away, NODE, 3);
    let _ = recv_ask(&mut home);
    assert_refused(&mut away, NODE, 3, PullRequestListStatus::Unavailable);

    ask(&mut away, NODE, 4);
    assert_refused(&mut away, NODE, 4, PullRequestListStatus::Unavailable);
    assert_no_request(&mut home);
}

fn ask_picture(ws: &mut ClientWs, request_id: u64) {
    let request = PullRequestPictureRequest {
        node_id: NODE.into(),
        request_id,
        repository: "acme/parking-web".into(),
        number: 7,
    };
    send(ws, EnvelopePayload::PullRequestPictureRequest(request));
}

fn recv_picture_ask(ws: &mut ClientWs) -> PullRequestPictureRequest {
    recv(ws, |p| match p {
        EnvelopePayload::PullRequestPictureRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_picture(ws: &mut ClientWs) -> PullRequestPictureReply {
    recv(ws, |p| match p {
        EnvelopePayload::PullRequestPictureReply(reply) => Some(reply),
        _ => None,
    })
}

fn picture(request_id: u64) -> PullRequestPictureReply {
    PullRequestPictureReply {
        node_id: NODE.into(),
        request_id,
        status: PullRequestPictureStatus::Ok as i32,
        jpeg: vec![0xff, 0xd8, 0xff, 0xe0],
    }
}

#[test]
fn sync_pull_requests_hub_relays_a_picture_beside_an_open_list_request() {
    let fx = Fixture::start(|_| {});
    let both = &[CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_PULL_REQUEST_PICTURES_V1];
    let mut home = fx.join_with("dev-node", NODE, DeviceRole::Full, both);
    let mut away = fx.join_with("away", "", DeviceRole::Full, both);

    ask(&mut away, NODE, 5);
    let list = recv_ask(&mut home);
    ask_picture(&mut away, 5);
    let relayed = recv_picture_ask(&mut home);
    assert_ne!(relayed.request_id, list.request_id);
    assert_eq!((relayed.repository.as_str(), relayed.number), ("acme/parking-web", 7));
    send(
        &mut home,
        EnvelopePayload::PullRequestPictureReply(picture(relayed.request_id)),
    );
    assert_eq!(recv_picture(&mut away), picture(5));
    send(
        &mut home,
        EnvelopePayload::PullRequestListReply(answer(list.request_id)),
    );
    assert_eq!(recv_reply(&mut away), answer(5));

    // A home disconnect ends the open request.
    ask_picture(&mut away, 6);
    let _ = recv_picture_ask(&mut home);
    drop(home);
    let gone = pull_request_picture_error_reply(NODE, 6, PullRequestPictureStatus::Unavailable);
    assert_eq!(recv_picture(&mut away), gone);
}

#[test]
fn sync_pull_requests_hub_refuses_a_picture_by_role_capability_and_direction() {
    let fx = Fixture::start(|_| {});
    let pictures = CAPABILITY_PULL_REQUEST_PICTURES_V1;
    // This home lists pull requests, but does not send pictures.
    let mut home = fx.home();
    let mut viewer = fx.join("viewer", "", DeviceRole::ViewAndApprove, pictures);
    let mut away = fx.join("away", "", DeviceRole::Full, pictures);

    for (ws, status) in [
        (&mut viewer, PullRequestPictureStatus::RoleDenied),
        (&mut away, PullRequestPictureStatus::Unavailable),
    ] {
        ask_picture(ws, 1);
        assert_eq!(recv_picture(ws), pull_request_picture_error_reply(NODE, 1, status));
    }
    send(
        &mut home,
        EnvelopePayload::Ping(Ping {
            seq: 98,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    recv(&mut home, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == 98 => Some(()),
        EnvelopePayload::PullRequestPictureRequest(req) => panic!("home received {req:?}"),
        _ => None,
    });

    send(&mut away, EnvelopePayload::PullRequestPictureReply(picture(1)));
    assert_policy_violation(&mut away);
}

fn ask_reference(ws: &mut ClientWs, request_id: u64) {
    let req = GithubReferenceRequest {
        node_id: NODE.into(),
        request_id,
        repository: "acme/parking-web".into(),
        target: Some(GithubReferenceTarget::Number(7)),
    };
    send(ws, EnvelopePayload::GithubReferenceRequest(req));
}

fn recv_reference_ask(ws: &mut ClientWs) -> GithubReferenceRequest {
    recv(ws, |p| match p {
        EnvelopePayload::GithubReferenceRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_reference(ws: &mut ClientWs) -> GithubReferenceReply {
    recv(ws, |p| match p {
        EnvelopePayload::GithubReferenceReply(reply) => Some(reply),
        _ => None,
    })
}

fn issue(request_id: u64) -> GithubReferenceReply {
    let item = GithubItem {
        repository: "acme/parking-web".into(),
        title: "The gate stays open".into(),
        summary: String::new(),
        state: GithubItemState::Open as i32,
        updated_ms: 1,
    };
    GithubReferenceReply {
        found: Some(GithubReferenceFound::Item(item)),
        ..github_reference_error_reply(NODE, request_id, GithubReferenceStatus::Ok)
    }
}

#[test]
fn sync_github_references_hub_relays_per_device_beside_an_open_list_request() {
    let fx = Fixture::start(|_| {});
    let both = &[CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_GITHUB_REFERENCES_V1];
    let mut home = fx.join_with("dev-node", NODE, DeviceRole::Full, both);
    let mut away = fx.join_with("away", "", DeviceRole::Full, both);
    let mut other = fx.join_with("other", "", DeviceRole::Full, both);

    ask(&mut away, NODE, 5);
    let list = recv_ask(&mut home);
    ask_reference(&mut away, 5);
    let first = recv_reference_ask(&mut home);
    ask_reference(&mut other, 5);
    let second = recv_reference_ask(&mut home);
    assert_ne!(first.request_id, list.request_id);
    assert_ne!(first.request_id, second.request_id);
    assert_eq!(first.target, Some(GithubReferenceTarget::Number(7)));

    send(
        &mut home,
        EnvelopePayload::GithubReferenceReply(issue(first.request_id)),
    );
    assert_eq!(recv_reference(&mut away), issue(5));
    let missing = |id| github_reference_error_reply(NODE, id, GithubReferenceStatus::NotFound);
    send(
        &mut home,
        EnvelopePayload::GithubReferenceReply(missing(second.request_id)),
    );
    assert_eq!(recv_reference(&mut other), missing(5));
    send(
        &mut home,
        EnvelopePayload::PullRequestListReply(answer(list.request_id)),
    );
    assert_eq!(recv_reply(&mut away), answer(5));

    // A home disconnect ends the open request.
    ask_reference(&mut away, 6);
    let _ = recv_reference_ask(&mut home);
    drop(home);
    let gone = github_reference_error_reply(NODE, 6, GithubReferenceStatus::Unavailable);
    assert_eq!(recv_reference(&mut away), gone);
}

#[test]
fn sync_github_references_hub_refuses_by_role_capability_and_direction() {
    let fx = Fixture::start(|_| {});
    let references = CAPABILITY_GITHUB_REFERENCES_V1;
    // This home lists pull requests, but does not look up one item.
    let mut home = fx.home();
    let mut viewer = fx.join("viewer", "", DeviceRole::ViewAndApprove, references);
    let mut away = fx.join("away", "", DeviceRole::Full, references);

    for (ws, status) in [
        (&mut viewer, GithubReferenceStatus::RoleDenied),
        (&mut away, GithubReferenceStatus::Unavailable),
    ] {
        ask_reference(ws, 1);
        assert_eq!(recv_reference(ws), github_reference_error_reply(NODE, 1, status));
    }
    send(
        &mut home,
        EnvelopePayload::Ping(Ping {
            seq: 98,
            sent_at_ms: 0,
            node_health: None,
        }),
    );
    recv(&mut home, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == 98 => Some(()),
        EnvelopePayload::GithubReferenceRequest(req) => panic!("home received {req:?}"),
        _ => None,
    });

    send(&mut away, EnvelopePayload::GithubReferenceReply(issue(1)));
    assert_policy_violation(&mut away);
}

#[test]
fn sync_pull_requests_hub_relays_panel_id_and_clears_invalid_panel_id() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away");

    ask(&mut away, NODE, 11);
    let first = recv_ask(&mut home);
    send(
        &mut home,
        EnvelopePayload::PullRequestListReply(answer(first.request_id)),
    );
    let ok = recv_raw_reply(&mut away);
    assert_eq!(ok.rows.len(), 1);
    assert_eq!(ok.rows[0].panel_id, "panel-7");

    ask(&mut away, NODE, 12);
    let second = recv_ask(&mut home);
    let mut bad = answer(second.request_id);
    bad.rows[0].panel_id = "bad panel id".into();
    send(&mut home, EnvelopePayload::PullRequestListReply(bad));
    let sanitized = recv_raw_reply(&mut away);
    assert_eq!(sanitized.rows.len(), 1);
    assert!(sanitized.rows[0].panel_id.is_empty());
    assert_eq!(sanitized.rows[0].number, 7);
}

#[test]
fn sync_pull_requests_hub_relays_reach_and_cleans_bad_values() {
    fn pairs(rows: &[PullRequestRow]) -> Vec<(PullRequestReach, &str)> {
        rows.iter().map(|r| (r.reach(), r.test_build.as_str())).collect()
    }

    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away");
    let merged = |number, reach: i32, test_build: &str| PullRequestRow {
        repository: "example/app".into(),
        number,
        state: PullRequestState::Merged as i32,
        finished_ms: 200,
        merge: PullRequestMerge::None as i32,
        reach,
        test_build: test_build.into(),
        ..answer(0).rows.remove(0)
    };
    let send_rows = |home: &mut ClientWs, away: &mut ClientWs, id, rows| {
        ask(away, NODE, id);
        let req = recv_ask(home);
        let reply = PullRequestListReply {
            node_id: NODE.into(),
            request_id: req.request_id,
            status: PullRequestListStatus::Ok as i32,
            rows,
            truncated: false,
        };
        send(home, EnvelopePayload::PullRequestListReply(reply));
        recv_raw_reply(away).rows
    };

    let relayed = send_rows(
        &mut home,
        &mut away,
        21,
        vec![
            merged(1, PullRequestReach::InTestBuild as i32, "1.2.3-rc1"),
            merged(2, PullRequestReach::OnHome as i32, ""),
        ],
    );
    assert_eq!(
        pairs(&relayed),
        [
            (PullRequestReach::InTestBuild, "1.2.3-rc1"),
            (PullRequestReach::OnHome, ""),
        ]
    );

    let mut open_dirty = answer(0).rows.remove(0);
    open_dirty.reach = PullRequestReach::OnHome as i32;
    open_dirty.test_build = "42".into();
    let cleaned = send_rows(
        &mut home,
        &mut away,
        22,
        vec![
            open_dirty,
            merged(3, PullRequestReach::InTestBuild as i32, "bad build!"),
            merged(4, PullRequestReach::WaitsForHome as i32, "42"),
            merged(5, 99, "42"),
        ],
    );
    assert_eq!(
        pairs(&cleaned),
        [
            (PullRequestReach::Unspecified, ""),
            (PullRequestReach::Unspecified, ""),
            (PullRequestReach::WaitsForHome, ""),
            (PullRequestReach::Unspecified, ""),
        ]
    );
}
