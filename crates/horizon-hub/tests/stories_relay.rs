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
    CAPABILITY_REPO_CLONE_V1, CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1, DeviceRole, EnvelopePayload, Hello,
    MAX_CAPABILITIES, MAX_WELCOME_CAPABILITIES, PROTOCOL_VERSION, PanelKind, Ping, Pong, PullRequestListReply,
    PullRequestListRequest, PullRequestListStatus, StoryActionKind, StoryActionReply, StoryActionRequest,
    StoryActionStart, StoryActionStatus, StoryAgent, StoryListReply, StoryListRequest, StoryListStatus, StoryRow,
    StorySettings, StoryState, SyncEnvelope, Welcome, decode_and_sanitize_envelope, encode_envelope,
    split_hello_capabilities, story_list_error_reply,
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

    fn connect_token(
        &self,
        token: &str,
        dev: &str,
        node: &str,
        role: DeviceRole,
        capabilities: &[&str],
        known_store_id: &str,
    ) -> (ClientWs, Welcome) {
        let req = build_bearer_ws_request(&format!("ws://{}/sync", self.addr), token).expect("req");
        let (mut ws, _) = tungstenite::connect(req).expect("connect");
        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
            s.set_read_timeout(Some(Duration::from_millis(20)))
                .expect("read timeout");
        }
        let all_caps: Vec<String> = ["line_log_v2"].iter().chain(capabilities).map(|&c| c.into()).collect();
        let (first_caps, more_caps) = split_hello_capabilities(all_caps);
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: dev.into(),
            node_id: node.into(),
            display_name: dev.into(),
            role: role as i32,
            capabilities: first_caps,
            more_capabilities: more_caps,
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
        self.connect_token(&token, dev, node, role, capabilities, known_store_id)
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

    fn away_with_actions(&self, dev: &str) -> ClientWs {
        let (ws, welcome) = self.connect_with(
            dev,
            "",
            DeviceRole::Full,
            &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
            "",
        );
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORY_ACTIONS_V1));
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

fn send_action(ws: &mut ClientWs, node_id: &str, request_id: u64, action_id: Vec<u8>, words: &str, runpod_usd: u32) {
    send(
        ws,
        EnvelopePayload::StoryActionRequest(StoryActionRequest {
            node_id: node_id.into(),
            request_id,
            action_id,
            action: Some(StoryActionKind::Start(StoryActionStart {
                words: words.into(),
                workspace_id: String::new(),
                cwd: "/example/board".into(),
                settings: Some(StorySettings {
                    agent: PanelKind::Claude as i32,
                    runpod_usd,
                    ..Default::default()
                }),
            })),
        }),
    );
}

fn recv_action_req(ws: &mut ClientWs) -> StoryActionRequest {
    recv(ws, |payload| match payload {
        EnvelopePayload::StoryActionRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_action_reply(ws: &mut ClientWs) -> StoryActionReply {
    recv(ws, |payload| match payload {
        EnvelopePayload::StoryActionReply(reply) => Some(reply),
        _ => None,
    })
}

fn assert_invalid_and_denied_actions(home: &mut ClientWs, away: &mut ClientWs, viewer: &mut ClientWs, id_a: &[u8]) {
    // INVALID requests are refused before the relay; home receives nothing.
    send_action(away, NODE, 1, vec![0x11_u8; 8], "hello", 0);
    let inv_len = recv_action_reply(away);
    assert_eq!(inv_len.status, StoryActionStatus::Invalid as i32);
    assert!(inv_len.action_id.is_empty());

    send_action(away, NODE, 2, id_a.to_vec(), "", 0);
    let inv_words = recv_action_reply(away);
    assert_eq!(inv_words.status, StoryActionStatus::Invalid as i32);
    assert_eq!(inv_words.action_id, id_a);

    send_action(away, NODE, 3, id_a.to_vec(), "hello", 1_001);
    let inv_usd = recv_action_reply(away);
    assert_eq!(inv_usd.status, StoryActionStatus::Invalid as i32);
    assert_no_request(home);

    // View & approve gets ROLE_DENIED; home receives nothing.
    send_action(viewer, NODE, 4, id_a.to_vec(), "hello", 0);
    let denied = recv_action_reply(viewer);
    assert_eq!(denied.status, StoryActionStatus::RoleDenied as i32);
    assert_eq!(denied.action_id, id_a);
    assert_no_request(home);
}

#[test]
fn sync_stories_hub_relays_actions_checks_invalid_before_relay_and_never_resends() {
    let fx = Fixture::start(|_| {});
    let home_token = fx.hub.with_store(|s| {
        s.issue_device("dev-node", "dev-node", DeviceRole::Full, NODE, unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    });
    let (mut home, home_welcome) = fx.connect_token(
        &home_token,
        "dev-node",
        NODE,
        DeviceRole::Full,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
        "",
    );
    assert!(
        home_welcome
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_STORY_ACTIONS_V1)
    );
    let mut away_a = fx.away_with_actions("away-act-a");
    let mut away_b = fx.away_with_actions("away-act-b");
    let (mut viewer, _) = fx.connect_with(
        "viewer-act",
        "",
        DeviceRole::ViewAndApprove,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
        "",
    );

    let id_a = vec![0x11_u8; 16];
    let id_b = vec![0x22_u8; 16];
    assert_invalid_and_denied_actions(&mut home, &mut away_a, &mut viewer, &id_a);

    // Two devices with the same request_id each get their own reply, and HubHandle exposes session lookup.
    let store = rusqlite::Connection::open(fx.tmp.path().join("hub.sqlite")).expect("open sqlite");
    let data_version = || -> i64 {
        store
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .expect("data_version")
    };
    let before_writes = data_version();
    send_action(&mut away_a, NODE, 7, id_a.clone(), "Task A", 10);
    send_action(&mut away_b, NODE, 7, id_b.clone(), "Task B", 20);
    let req_1 = recv_action_req(&mut home);
    let req_2 = recv_action_req(&mut home);
    assert_ne!(req_1.request_id, req_2.request_id);
    let sess_1 = fx.hub.story_action_relay_session(req_1.request_id);
    let sess_2 = fx.hub.story_action_relay_session(req_2.request_id);
    assert!(sess_1.is_some() && sess_2.is_some());
    assert_ne!(sess_1, sess_2);

    for req in [req_1, req_2] {
        let label = if req.action_id == id_a { "a" } else { "b" };
        send(
            &mut home,
            EnvelopePayload::StoryActionReply(StoryActionReply {
                node_id: NODE.into(),
                request_id: req.request_id,
                action_id: req.action_id,
                status: StoryActionStatus::Ok as i32,
                story_id: format!("story-{label}"),
                panel_id: format!("panel-{label}"),
            }),
        );
    }
    let rep_a = recv_action_reply(&mut away_a);
    let rep_b = recv_action_reply(&mut away_b);
    assert_eq!(
        (rep_a.request_id, rep_a.story_id.as_str(), rep_a.panel_id.as_str()),
        (7, "story-a", "panel-a")
    );
    assert_eq!(
        (rep_b.request_id, rep_b.story_id.as_str(), rep_b.panel_id.as_str()),
        (7, "story-b", "panel-b")
    );
    assert_eq!(data_version(), before_writes, "actions stay in RAM only");

    // If the home disconnects mid-action, the device receives UNAVAILABLE and a reconnected home never receives it again.
    send_action(&mut away_a, NODE, 8, id_a.clone(), "Dropped action", 0);
    let _in_flight = recv_action_req(&mut home);
    let _ = home.close(None);
    drop(home);
    let dropped = recv_action_reply(&mut away_a);
    assert_eq!(dropped.request_id, 8);
    assert_eq!(dropped.status, StoryActionStatus::Unavailable as i32);
    assert_eq!(dropped.action_id, id_a);

    let (mut home_reconnected, _) = fx.connect_token(
        &home_token,
        "dev-node",
        NODE,
        DeviceRole::Full,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
        "",
    );
    assert_no_request(&mut home_reconnected);
}

#[test]
fn sync_stories_hub_gates_actions_on_story_actions_v1_capability() {
    let fx = Fixture::start(|_| {});
    // A home with only `stories-v1` (like an earlier home without actions) still answers story lists,
    // while `StoryActionRequest` from an action-capable away device receives UNAVAILABLE.
    let mut stories_only_home = fx.home();
    let mut away_actions = fx.away_with_actions("away-act");
    let id = vec![0x44_u8; 16];

    send_action(&mut away_actions, NODE, 1, id.clone(), "Try action", 0);
    let no_home_cap = recv_action_reply(&mut away_actions);
    assert_eq!(no_home_cap.status, StoryActionStatus::Unavailable as i32);
    assert_eq!(no_home_cap.action_id, id);
    assert_no_request(&mut stories_only_home);

    // An away device that names `story-actions-v1` WITHOUT `stories-v1` does not receive it in Welcome
    // and gets UNAVAILABLE even when the home supports both.
    let (mut actions_home, _) = fx.connect_with(
        "dev-node-2",
        "node-2",
        DeviceRole::Full,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
        "",
    );
    let (mut actions_only_away, ao_welcome) = fx.connect_with(
        "away-actions-only",
        "",
        DeviceRole::Full,
        &[CAPABILITY_STORY_ACTIONS_V1],
        "",
    );
    assert!(!ao_welcome.capabilities.iter().any(|c| c == CAPABILITY_STORY_ACTIONS_V1));
    send_action(&mut actions_only_away, "node-2", 2, id.clone(), "Missing stories-v1", 0);
    let missing_stories = recv_action_reply(&mut actions_only_away);
    assert_eq!(missing_stories.status, StoryActionStatus::Unavailable as i32);
    assert_no_request(&mut actions_home);

    // An away device with only `stories-v1` (no `story-actions-v1`) receives UNAVAILABLE.
    let mut stories_only_away = fx.away("away-stories-only");
    send_action(&mut stories_only_away, "node-2", 3, id, "Missing actions cap", 0);
    let missing_actions = recv_action_reply(&mut stories_only_away);
    assert_eq!(missing_actions.status, StoryActionStatus::Unavailable as i32);
    assert_no_request(&mut actions_home);
}

#[test]
fn sync_stories_hub_rejects_wrong_direction_actions() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("away-dir-act");

    // Node sending StoryActionRequest -> policy_violation.
    send_action(&mut home, NODE, 1, vec![0x33_u8; 16], "illegal", 0);
    assert_policy_violation(&mut home);

    // Away sending StoryActionReply -> policy_violation.
    send(
        &mut away,
        EnvelopePayload::StoryActionReply(StoryActionReply {
            node_id: NODE.into(),
            request_id: 1,
            action_id: vec![0x33_u8; 16],
            status: StoryActionStatus::Ok as i32,
            story_id: "s".into(),
            panel_id: "p".into(),
        }),
    );
    assert_policy_violation(&mut away);
}
