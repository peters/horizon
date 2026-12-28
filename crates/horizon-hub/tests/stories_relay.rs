use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_V1,
    CAPABILITY_DIRECT_DESKTOP_V1, CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_INPUT_STATUS_RECONCILE_V1,
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, CAPABILITY_PULL_REQUESTS_V1,
    CAPABILITY_REPO_CLONE_V1, CAPABILITY_STORIES_V1, DeviceRole, EnvelopePayload, Hello, MAX_CAPABILITIES,
    MAX_WELCOME_CAPABILITIES, PROTOCOL_VERSION, PanelKind, Ping, Pong, PullRequestListReply, PullRequestListRequest,
    PullRequestListStatus, StoryAgent, StoryListReply, StoryListRequest, StoryListStatus, StoryRow, StoryState,
    SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope, story_list_error_reply,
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

    fn connect_with(
        &self,
        dev: &str,
        node: &str,
        role: DeviceRole,
        capabilities: &[&str],
        known_store_id: &str,
    ) -> (ClientWs, Welcome) {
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
            known_store_id: known_store_id.into(),
            ..Default::default()
        };
        send(&mut ws, EnvelopePayload::Hello(hello));
        let welcome = recv(&mut ws, |p| match p {
            EnvelopePayload::Welcome(w) => Some(w),
            _ => None,
        });
        (ws, welcome)
    }

    fn join(&self, dev: &str, node: &str, role: DeviceRole, capability: &str) -> ClientWs {
        self.connect_with(dev, node, role, &[capability], "").0
    }

    fn home(&self) -> ClientWs {
        let (ws, welcome) = self.connect_with("dev-node", NODE, DeviceRole::Full, &[CAPABILITY_STORIES_V1], "");
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
        ws
    }

    fn away(&self, dev: &str) -> ClientWs {
        let (ws, welcome) = self.connect_with(dev, "", DeviceRole::Full, &[CAPABILITY_STORIES_V1], "");
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
        ws
    }
}

fn send(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv<T>(ws: &mut ClientWs, mut pick: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let payload = decode_and_sanitize_envelope(&bytes).expect("decode").payload;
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

fn ask(ws: &mut ClientWs, node_id: &str, request_id: u64, known_revision: u64) {
    send(
        ws,
        EnvelopePayload::StoryListRequest(StoryListRequest {
            node_id: node_id.into(),
            request_id,
            known_revision,
        }),
    );
}

fn recv_ask(ws: &mut ClientWs) -> StoryListRequest {
    recv(ws, |p| match p {
        EnvelopePayload::StoryListRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_reply(ws: &mut ClientWs) -> StoryListReply {
    recv(ws, |p| match p {
        EnvelopePayload::StoryListReply(reply) => Some(reply),
        _ => None,
    })
}

fn assert_refused(ws: &mut ClientWs, node_id: &str, request_id: u64, status: StoryListStatus) {
    assert_eq!(recv_reply(ws), story_list_error_reply(node_id, request_id, status));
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
        EnvelopePayload::StoryListRequest(req) => panic!("home received {req:?}"),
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

fn answer(request_id: u64) -> StoryListReply {
    StoryListReply {
        node_id: NODE.into(),
        request_id,
        status: StoryListStatus::Ok as i32,
        rows: vec![StoryRow {
            id: "story-1".into(),
            title: "Ship stories wire".into(),
            words: "Build the protocol and hub relay.".into(),
            state: StoryState::Working as i32,
            updated_ms: 300,
            place: "board".into(),
            agents: vec![StoryAgent {
                panel_id: "panel-1".into(),
                agent: PanelKind::Claude as i32,
                is_live: true,
                ..Default::default()
            }],
            ..Default::default()
        }],
        truncated: false,
        revision: 77,
        unchanged: false,
        home_now_ms: 400,
        loose: Vec::new(),
    }
}

#[test]
fn sync_stories_hub_relays_per_device_without_store_writes() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away_a = fx.away("away-a");
    let mut away_b = fx.away("away-b");
    let store = rusqlite::Connection::open(fx.tmp.path().join("hub.sqlite")).expect("open sqlite");
    let version = || -> i64 {
        store
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .expect("data_version")
    };
    let before = version();

    // Both devices use the same request ID. The hub keeps them apart and preserves `known_revision`.
    ask(&mut away_a, NODE, 5, 0);
    let relayed_a = recv_ask(&mut home);
    assert_eq!(relayed_a.known_revision, 0);
    ask(&mut away_b, NODE, 5, 77);
    let relayed_b = recv_ask(&mut home);
    assert_eq!(relayed_b.known_revision, 77);
    assert_ne!(relayed_a.request_id, relayed_b.request_id);

    let unchanged = StoryListReply {
        node_id: NODE.into(),
        request_id: relayed_b.request_id,
        status: StoryListStatus::Ok as i32,
        rows: Vec::new(),
        truncated: false,
        revision: 77,
        unchanged: true,
        home_now_ms: 401,
        loose: Vec::new(),
    };
    send(&mut home, EnvelopePayload::StoryListReply(unchanged.clone()));
    send(&mut home, EnvelopePayload::StoryListReply(answer(relayed_a.request_id)));
    assert_eq!(
        recv_reply(&mut away_b),
        StoryListReply {
            request_id: 5,
            ..unchanged
        }
    );
    assert_eq!(recv_reply(&mut away_a), answer(5));

    // A second answer to the same request has no route.
    send(&mut home, EnvelopePayload::StoryListReply(answer(relayed_a.request_id)));
    ask(&mut away_a, NODE, 6, 0);
    let relayed = recv_ask(&mut home);
    send(&mut home, EnvelopePayload::StoryListReply(answer(relayed.request_id)));
    assert_eq!(recv_reply(&mut away_a).request_id, 6);
    assert_eq!(version(), before, "the relay wrote to the store");
}

#[test]
fn sync_stories_hub_relays_beside_pull_request_list() {
    let fx = Fixture::start(|_| {});
    let both = &[CAPABILITY_PULL_REQUESTS_V1, CAPABILITY_STORIES_V1];
    let (mut home, _) = fx.connect_with("dev-node", NODE, DeviceRole::Full, both, "");
    let (mut away, _) = fx.connect_with("away", "", DeviceRole::Full, both, "");

    send(
        &mut away,
        EnvelopePayload::PullRequestListRequest(PullRequestListRequest {
            node_id: NODE.into(),
            request_id: 5,
        }),
    );
    let pr_req = recv(&mut home, |p| match p {
        EnvelopePayload::PullRequestListRequest(r) => Some(r),
        _ => None,
    });
    ask(&mut away, NODE, 5, 10);
    let story_req = recv_ask(&mut home);
    assert_ne!(pr_req.request_id, story_req.request_id);

    send(&mut home, EnvelopePayload::StoryListReply(answer(story_req.request_id)));
    assert_eq!(recv_reply(&mut away), answer(5));

    let pr_reply = PullRequestListReply {
        node_id: NODE.into(),
        request_id: pr_req.request_id,
        status: PullRequestListStatus::Ok as i32,
        rows: Vec::new(),
        truncated: false,
    };
    send(&mut home, EnvelopePayload::PullRequestListReply(pr_reply));
    let got_pr = recv(&mut away, |p| match p {
        EnvelopePayload::PullRequestListReply(r) => Some(r),
        _ => None,
    });
    assert_eq!(got_pr.request_id, 5);
}

#[test]
fn sync_stories_hub_refuses_role_capability_and_absent_home() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut old_home = fx.join("dev-old", "node-old", DeviceRole::Full, CAPABILITY_REPO_CLONE_V1);
    let mut viewer = fx.join("viewer", "", DeviceRole::ViewAndApprove, CAPABILITY_STORIES_V1);
    let mut old_away = fx.join("old-away", "", DeviceRole::Full, CAPABILITY_REPO_CLONE_V1);
    let mut away = fx.away("away");

    ask(&mut viewer, NODE, 1, 0);
    assert_refused(&mut viewer, NODE, 1, StoryListStatus::RoleDenied);
    ask(&mut old_away, NODE, 2, 0);
    assert_refused(&mut old_away, NODE, 2, StoryListStatus::Unavailable);
    ask(&mut away, "node-old", 3, 0);
    assert_refused(&mut away, "node-old", 3, StoryListStatus::Unavailable);
    ask(&mut away, "node-absent", 4, 0);
    assert_refused(&mut away, "node-absent", 4, StoryListStatus::Unavailable);
    assert_no_request(&mut home);
    assert_no_request(&mut old_home);

    // A home disconnect ends the open request.
    ask(&mut away, NODE, 6, 0);
    let _ = recv_ask(&mut home);
    drop(home);
    assert_refused(&mut away, NODE, 6, StoryListStatus::Unavailable);
}

#[test]
fn sync_stories_hub_rejects_wrong_direction() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away");

    send(&mut away, EnvelopePayload::StoryListReply(answer(1)));
    assert_policy_violation(&mut away);

    let mut foreign = answer(1);
    foreign.node_id = "node-2".into();
    send(&mut home, EnvelopePayload::StoryListReply(foreign));
    assert_policy_violation(&mut home);

    let mut home_requester = fx.join("dev-3", "node-3", DeviceRole::Full, CAPABILITY_STORIES_V1);
    ask(&mut home_requester, "node-3", 1, 0);
    assert_policy_violation(&mut home_requester);
}

#[test]
fn sync_stories_hub_replaces_times_out_and_limits_rate() {
    let fx = Fixture::start(|cfg| {
        cfg.flush_interval = Duration::from_millis(25);
        cfg.repo_search_timeout = Duration::from_millis(400);
        cfg.repo_clone_rate_window = Duration::from_secs(60);
        cfg.repo_clone_max_requests_per_window = 3;
    });
    let mut home = fx.home();
    let mut away = fx.away("away");

    // Newer request replaces older one; late reply to older one is dropped.
    ask(&mut away, NODE, 1, 0);
    let first = recv_ask(&mut home);
    ask(&mut away, NODE, 2, 0);
    let second = recv_ask(&mut home);
    for req in [first, second] {
        send(&mut home, EnvelopePayload::StoryListReply(answer(req.request_id)));
    }
    assert_eq!(recv_reply(&mut away).request_id, 2);

    // Unanswered request expires with UNAVAILABLE.
    ask(&mut away, NODE, 3, 0);
    let _ = recv_ask(&mut home);
    assert_refused(&mut away, NODE, 3, StoryListStatus::Unavailable);

    // Rate limit refuses the 4th request without forwarding to the home.
    ask(&mut away, NODE, 4, 0);
    assert_refused(&mut away, NODE, 4, StoryListStatus::Unavailable);
    assert_no_request(&mut home);
}

#[test]
fn sync_stories_hub_welcome_capabilities_for_old_and_new_peers() {
    let fx = Fixture::start(|_| {});
    let (_, probe) = fx.connect_with("probe", "", DeviceRole::Full, &[], "");
    let store_id = probe.store_id.clone();

    let all_existing = [
        CAPABILITY_INPUT_STATUS_RECONCILE_V1,
        CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1,
        CAPABILITY_PANEL_FILE_TRANSFER_V1,
        CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1,
        CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1,
        CAPABILITY_PANEL_FILE_DISCARD_V1,
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_CONVERSATION_FILES_V1,
        CAPABILITY_DIRECT_DESKTOP_V1,
        CAPABILITY_GITHUB_REFERENCES_V1,
    ];
    let (_old_ws, old_welcome) = fx.connect_with("old-node", "node-old", DeviceRole::Full, &all_existing, &store_id);
    assert!(old_welcome.capabilities.len() <= MAX_CAPABILITIES);
    assert!(!old_welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));

    let mut with_stories = all_existing.to_vec();
    with_stories.push(CAPABILITY_STORIES_V1);
    let (_new_ws, new_welcome) = fx.connect_with("new-node", "node-new", DeviceRole::Full, &with_stories, &store_id);
    assert!(new_welcome.capabilities.len() > MAX_CAPABILITIES);
    assert!(new_welcome.capabilities.len() <= MAX_WELCOME_CAPABILITIES);
    assert!(
        new_welcome
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_DIRECT_DESKTOP_V1)
    );
    assert!(
        new_welcome
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_GITHUB_REFERENCES_V1)
    );
    assert!(new_welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn sync_stories_hub_logs_no_folder_or_story_text() {
    let buffer = LogBuffer::default();
    let writer_buf = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer_buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away-log");
    let mut viewer = fx.join("viewer-log", "", DeviceRole::ViewAndApprove, CAPABILITY_STORIES_V1);

    // Trigger both a relayed reply with text/place and a refused request that logs an error.
    ask(&mut away, NODE, 1, 0);
    let relayed = recv_ask(&mut home);
    let mut reply = answer(relayed.request_id);
    reply.rows[0].title = "SecretTitleMarker99".into();
    reply.rows[0].words = "PrivateWordsMarker99".into();
    reply.rows[0].place = "SecretFolderMarker99".into();
    send(&mut home, EnvelopePayload::StoryListReply(reply));
    let _ = recv_reply(&mut away);

    ask(&mut viewer, NODE, 2, 0);
    assert_refused(&mut viewer, NODE, 2, StoryListStatus::RoleDenied);

    let logs =
        String::from_utf8_lossy(&buffer.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).into_owned();
    assert!(!logs.contains("SecretTitleMarker99"));
    assert!(!logs.contains("PrivateWordsMarker99"));
    assert!(!logs.contains("SecretFolderMarker99"));
}
