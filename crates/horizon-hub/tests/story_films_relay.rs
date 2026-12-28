use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_PULL_REQUEST_PICTURES_V1, CAPABILITY_STORIES_V1, CAPABILITY_STORY_FILMS_V1, DeviceRole, EnvelopePayload,
    Hello, MAX_STORY_FILM_CHUNK_BYTES, PROTOCOL_VERSION, Ping, Pong, PullRequestPictureReply,
    PullRequestPictureRequest, PullRequestPictureStatus, STORY_FILM_MIME_MP4, STORY_FILM_SHA256_BYTES, StoryFilmFace,
    StoryFilmReply, StoryFilmRequest, StoryFilmStatus, StoryListReply, StoryListRequest, StoryListStatus, SyncEnvelope,
    Welcome, decode_and_sanitize_envelope, encode_envelope, story_film_error_reply,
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

    fn connect_with(&self, dev: &str, node: &str, role: DeviceRole, capabilities: &[&str]) -> (ClientWs, Welcome) {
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
        (ws, welcome)
    }

    fn home(&self) -> ClientWs {
        let (ws, welcome) = self.connect_with(
            "dev-node",
            NODE,
            DeviceRole::Full,
            &[
                CAPABILITY_STORIES_V1,
                CAPABILITY_STORY_FILMS_V1,
                CAPABILITY_PULL_REQUEST_PICTURES_V1,
            ],
        );
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORY_FILMS_V1));
        ws
    }

    fn away(&self, dev: &str) -> ClientWs {
        let (ws, welcome) = self.connect_with(
            dev,
            "",
            DeviceRole::Full,
            &[
                CAPABILITY_STORIES_V1,
                CAPABILITY_STORY_FILMS_V1,
                CAPABILITY_PULL_REQUEST_PICTURES_V1,
            ],
        );
        assert!(welcome.capabilities.iter().any(|c| c == CAPABILITY_STORY_FILMS_V1));
        ws
    }
}

fn send(ws: &mut ClientWs, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv<T>(ws: &mut ClientWs, mut pick: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        match ws.read() {
            Ok(Message::Binary(bytes)) => {
                let env = decode_and_sanitize_envelope(&bytes).expect("decode");
                if let Some(found) = env.payload.and_then(&mut pick) {
                    return found;
                }
            }
            Ok(Message::Close(_)) => panic!("socket closed while waiting"),
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(err) => panic!("read failed: {err}"),
        }
    }
    panic!("timed out waiting for frame");
}

fn expect_policy_violation(ws: &mut ClientWs) {
    let code = recv(ws, |p| match p {
        EnvelopePayload::Error(err) => Some(err.code),
        _ => None,
    });
    assert_eq!(code, "policy_violation");
}

fn ask_film(ws: &mut ClientWs, node_id: &str, request_id: u64, film_key: &str, offset: u64, known_sha256: Vec<u8>) {
    send(
        ws,
        EnvelopePayload::StoryFilmRequest(StoryFilmRequest {
            node_id: node_id.into(),
            request_id,
            film_key: film_key.into(),
            face: StoryFilmFace::Unspecified as i32,
            offset,
            known_sha256,
        }),
    );
}

fn recv_film_ask(ws: &mut ClientWs) -> StoryFilmRequest {
    recv(ws, |p| match p {
        EnvelopePayload::StoryFilmRequest(req) => Some(req),
        _ => None,
    })
}

fn recv_film_reply(ws: &mut ClientWs) -> StoryFilmReply {
    recv(ws, |p| match p {
        EnvelopePayload::StoryFilmReply(reply) => Some(reply),
        _ => None,
    })
}

fn assert_film_refused(ws: &mut ClientWs, node_id: &str, request_id: u64, status: StoryFilmStatus) {
    assert_eq!(recv_film_reply(ws), story_film_error_reply(node_id, request_id, status));
}

fn assert_home_saw_no_film_request(home: &mut ClientWs) {
    send(
        home,
        EnvelopePayload::Ping(Ping {
            seq: 99,
            sent_at_ms: 1,
            node_health: None,
        }),
    );
    let pong = recv(home, |p| match p {
        EnvelopePayload::Pong(pong) if pong.seq == 99 => Some(pong),
        EnvelopePayload::StoryFilmRequest(req) => panic!("home received {req:?}"),
        _ => None,
    });
    assert_eq!(pong.seq, 99);
}

fn chunk_reply(request_id: u64, total_bytes: u64, offset: u64, data: Vec<u8>, hash_byte: u8) -> StoryFilmReply {
    StoryFilmReply {
        node_id: NODE.into(),
        request_id,
        status: StoryFilmStatus::Ok as i32,
        total_bytes,
        offset,
        data,
        sha256: vec![hash_byte; STORY_FILM_SHA256_BYTES],
        mime: STORY_FILM_MIME_MP4.into(),
        width: 1280,
        height: 720,
        duration_ms: 2_500,
    }
}

#[test]
fn sync_story_films_hub_relays_chunks_for_two_devices_without_store_writes() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut dev_a = fx.away("dev-a");
    let mut dev_b = fx.away("dev-b");

    // Settle initial handshake writes before checking zero-write relay.
    send(
        &mut home,
        EnvelopePayload::Ping(Ping {
            seq: 1,
            sent_at_ms: 1,
            node_health: None,
        }),
    );
    recv(&mut home, |p| match p {
        EnvelopePayload::Pong(Pong { seq: 1, .. }) => Some(()),
        _ => None,
    });

    let db_path = fx.tmp.path().join("hub.sqlite");
    let observer = rusqlite::Connection::open(&db_path).expect("open observer");
    let before: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .expect("before");

    // Two devices use the same request_id = 5 simultaneously.
    ask_film(&mut dev_a, NODE, 5, "0123456789abcdef0123456789abcdef", 0, Vec::new());
    let ask_a = recv_film_ask(&mut home);
    ask_film(
        &mut dev_b,
        NODE,
        5,
        "fedcba9876543210fedcba9876543210",
        MAX_STORY_FILM_CHUNK_BYTES as u64,
        vec![0xBB; STORY_FILM_SHA256_BYTES],
    );
    let ask_b = recv_film_ask(&mut home);
    assert_ne!(ask_a.request_id, ask_b.request_id);

    let full_chunk = vec![0xAA; MAX_STORY_FILM_CHUNK_BYTES];
    let tail_chunk = vec![0xBB; 1024];
    let total = (MAX_STORY_FILM_CHUNK_BYTES + 1024) as u64;
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(chunk_reply(
            ask_b.request_id,
            total,
            MAX_STORY_FILM_CHUNK_BYTES as u64,
            tail_chunk.clone(),
            0xBB,
        )),
    );
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(chunk_reply(ask_a.request_id, total, 0, full_chunk.clone(), 0xAA)),
    );

    let answer_a = recv_film_reply(&mut dev_a);
    assert_eq!(answer_a.request_id, 5);
    assert_eq!(answer_a.offset, 0);
    assert_eq!(answer_a.data.len(), MAX_STORY_FILM_CHUNK_BYTES);
    assert_eq!(answer_a.sha256, vec![0xAA; STORY_FILM_SHA256_BYTES]);

    let answer_b = recv_film_reply(&mut dev_b);
    assert_eq!(answer_b.request_id, 5);
    assert_eq!(answer_b.offset, MAX_STORY_FILM_CHUNK_BYTES as u64);
    assert_eq!(answer_b.data, tail_chunk);

    // Every non-OK status relays cleanly too.
    for (idx, status) in [
        StoryFilmStatus::Loading,
        StoryFilmStatus::NotFound,
        StoryFilmStatus::TooLarge,
        StoryFilmStatus::Unsupported,
        StoryFilmStatus::Changed,
    ]
    .into_iter()
    .enumerate()
    {
        let id = 10 + idx as u64;
        ask_film(&mut dev_a, NODE, id, "0123456789abcdef0123456789abcdef", 0, Vec::new());
        let relayed = recv_film_ask(&mut home);
        send(
            &mut home,
            EnvelopePayload::StoryFilmReply(story_film_error_reply(NODE, relayed.request_id, status)),
        );
        assert_film_refused(&mut dev_a, NODE, id, status);
    }

    let after: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .expect("after");
    assert_eq!(before, after, "story film relay must perform zero SQLite writes");
}

#[test]
fn sync_story_films_hub_coexists_with_story_list_and_pr_picture() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("dev-away");

    // Open all three requests at once from the same away device.
    send(
        &mut away,
        EnvelopePayload::StoryListRequest(StoryListRequest {
            node_id: NODE.into(),
            request_id: 1,
            known_revision: 0,
        }),
    );
    send(
        &mut away,
        EnvelopePayload::PullRequestPictureRequest(PullRequestPictureRequest {
            node_id: NODE.into(),
            request_id: 2,
            repository: "example/board".into(),
            number: 12,
        }),
    );
    ask_film(&mut away, NODE, 3, "0123456789abcdef0123456789abcdef", 0, Vec::new());

    let story_req = recv(&mut home, |p| match p {
        EnvelopePayload::StoryListRequest(r) => Some(r),
        _ => None,
    });
    let pic_req = recv(&mut home, |p| match p {
        EnvelopePayload::PullRequestPictureRequest(r) => Some(r),
        _ => None,
    });
    let film_req = recv_film_ask(&mut home);

    // Reply in reverse order: film first, then picture, then story list.
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(chunk_reply(film_req.request_id, 512, 0, vec![0x55; 512], 0x55)),
    );
    send(
        &mut home,
        EnvelopePayload::PullRequestPictureReply(PullRequestPictureReply {
            node_id: NODE.into(),
            request_id: pic_req.request_id,
            status: PullRequestPictureStatus::Ok as i32,
            jpeg: vec![0xFF, 0xD8, 0xFF, 0xE0],
        }),
    );
    send(
        &mut home,
        EnvelopePayload::StoryListReply(StoryListReply {
            node_id: NODE.into(),
            request_id: story_req.request_id,
            status: StoryListStatus::Ok as i32,
            rows: Vec::new(),
            truncated: false,
            revision: 7,
            unchanged: false,
            home_now_ms: 1_700_000_000_000,
            loose: Vec::new(),
        }),
    );

    // The hub sends a part of a film after each other frame that waits, so the order of the answers is not fixed.
    let mut answers = BTreeSet::new();
    recv(&mut away, |p| {
        answers.insert(match p {
            EnvelopePayload::StoryFilmReply(r) if r.status() == StoryFilmStatus::Ok => ("film", r.request_id),
            EnvelopePayload::PullRequestPictureReply(r) => ("picture", r.request_id),
            EnvelopePayload::StoryListReply(r) => ("list", r.request_id),
            _ => return None,
        });
        (answers.len() == 3).then_some(())
    });
    assert_eq!(answers, BTreeSet::from([("film", 3), ("picture", 2), ("list", 1)]));
}

#[test]
fn sync_story_films_hub_refuses_role_capability_and_absent_home() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let (mut old_home, _) = fx.connect_with("dev-node-old", "node-old", DeviceRole::Full, &[CAPABILITY_STORIES_V1]);
    let (mut viewer, _) = fx.connect_with(
        "dev-view",
        "",
        DeviceRole::ViewAndApprove,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_FILMS_V1],
    );
    let (mut old_away, _) = fx.connect_with("dev-old", "", DeviceRole::Full, &[CAPABILITY_STORIES_V1]);
    let mut away = fx.away("dev-away");

    ask_film(&mut viewer, NODE, 1, "0123456789abcdef0123456789abcdef", 0, Vec::new());
    assert_film_refused(&mut viewer, NODE, 1, StoryFilmStatus::RoleDenied);

    ask_film(
        &mut old_away,
        NODE,
        2,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    assert_film_refused(&mut old_away, NODE, 2, StoryFilmStatus::Unavailable);

    ask_film(
        &mut away,
        "node-old",
        3,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    assert_film_refused(&mut away, "node-old", 3, StoryFilmStatus::Unavailable);

    ask_film(
        &mut away,
        "node-absent",
        4,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    assert_film_refused(&mut away, "node-absent", 4, StoryFilmStatus::Unavailable);

    assert_home_saw_no_film_request(&mut home);
    assert_home_saw_no_film_request(&mut old_home);

    // Home disconnects mid-flight -> pending request gets UNAVAILABLE.
    ask_film(&mut away, NODE, 5, "0123456789abcdef0123456789abcdef", 0, Vec::new());
    let _ = recv_film_ask(&mut home);
    drop(home);
    assert_film_refused(&mut away, NODE, 5, StoryFilmStatus::Unavailable);
}

#[test]
fn sync_story_films_hub_rejects_wrong_direction_and_foreign_node() {
    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("dev-away");

    send(
        &mut away,
        EnvelopePayload::StoryFilmReply(story_film_error_reply(NODE, 1, StoryFilmStatus::NotFound)),
    );
    expect_policy_violation(&mut away);

    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(story_film_error_reply("other-node", 1, StoryFilmStatus::NotFound)),
    );
    expect_policy_violation(&mut home);

    let (mut home2, _) = fx.connect_with(
        "dev-node-2",
        "node-2",
        DeviceRole::Full,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_FILMS_V1],
    );
    ask_film(
        &mut home2,
        "node-2",
        1,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    expect_policy_violation(&mut home2);
}

fn exercise_quitter_disconnect(home: &mut ClientWs, mut quitter: ClientWs) {
    ask_film(&mut quitter, NODE, 1, "0123456789abcdef0123456789abcdef", 0, Vec::new());
    let req_q = recv_film_ask(home);
    send(
        home,
        EnvelopePayload::StoryFilmReply(chunk_reply(
            req_q.request_id,
            512 * 1024,
            0,
            vec![0x11; 256 * 1024],
            0x11,
        )),
    );
    let _ = recv_film_reply(&mut quitter);
    ask_film(
        &mut quitter,
        NODE,
        2,
        "0123456789abcdef0123456789abcdef",
        256 * 1024,
        vec![0x11; STORY_FILM_SHA256_BYTES],
    );
    let orphan_req = recv_film_ask(home);
    drop(quitter);
    send(
        home,
        EnvelopePayload::StoryFilmReply(chunk_reply(
            orphan_req.request_id,
            512 * 1024,
            256 * 1024,
            vec![0x11; 256 * 1024],
            0x11,
        )),
    );
}

#[test]
fn sync_story_films_hub_stops_in_middle_replaces_times_out_and_limits_rate() {
    let fx = Fixture::start(|cfg| {
        cfg.repo_search_timeout = Duration::from_millis(120);
        cfg.story_film_rate_window = Duration::from_secs(60);
        cfg.story_film_max_requests_per_window = 3;
    });
    let mut home = fx.home();
    let quitter = fx.away("dev-quitter");
    let mut survivor = fx.away("dev-survivor");

    exercise_quitter_disconnect(&mut home, quitter);

    // Survivor replaces req 1 with req 2, times out on req 3, and hits rate limit on req 4.
    ask_film(
        &mut survivor,
        NODE,
        1,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    let first = recv_film_ask(&mut home);
    ask_film(
        &mut survivor,
        NODE,
        2,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    let second = recv_film_ask(&mut home);
    // Late reply for replaced request 1 is dropped; reply for request 2 arrives.
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(story_film_error_reply(
            NODE,
            first.request_id,
            StoryFilmStatus::NotFound,
        )),
    );
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(chunk_reply(second.request_id, 64, 0, vec![0x33; 64], 0x33)),
    );
    let got = recv_film_reply(&mut survivor);
    assert_eq!(got.request_id, 2);
    assert_eq!(got.status(), StoryFilmStatus::Ok);

    // Request 3 goes unanswered -> times out with UNAVAILABLE.
    ask_film(
        &mut survivor,
        NODE,
        3,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    let _unanswered = recv_film_ask(&mut home);
    assert_film_refused(&mut survivor, NODE, 3, StoryFilmStatus::Unavailable);

    // Request 4 exceeds rate limit (3/window) -> immediate UNAVAILABLE, home sees nothing.
    ask_film(
        &mut survivor,
        NODE,
        4,
        "0123456789abcdef0123456789abcdef",
        0,
        Vec::new(),
    );
    assert_film_refused(&mut survivor, NODE, 4, StoryFilmStatus::Unavailable);
    assert_home_saw_no_film_request(&mut home);

    // Film rate limit does NOT block StoryListRequest (separate rate bucket).
    send(
        &mut survivor,
        EnvelopePayload::StoryListRequest(StoryListRequest {
            node_id: NODE.into(),
            request_id: 99,
            known_revision: 0,
        }),
    );
    let list_req = recv(&mut home, |p| match p {
        EnvelopePayload::StoryListRequest(r) => Some(r),
        _ => None,
    });
    assert_eq!(list_req.node_id, NODE);
}

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn sync_story_films_hub_logs_no_film_key() {
    let logs = LogBuf::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let fx = Fixture::start(|_| {});
    let mut home = fx.home();
    let mut away = fx.away("dev-away");
    let secret_key = "a1b2c3d4e5f60718293a4b5c6d7e8f90";

    ask_film(&mut away, NODE, 1, secret_key, 0, Vec::new());
    let req = recv_film_ask(&mut home);
    send(
        &mut home,
        EnvelopePayload::StoryFilmReply(story_film_error_reply(NODE, req.request_id, StoryFilmStatus::TooLarge)),
    );
    assert_film_refused(&mut away, NODE, 1, StoryFilmStatus::TooLarge);

    let text = String::from_utf8_lossy(&logs.0.lock().expect("lock")).into_owned();
    assert!(!text.contains(secret_key), "film_key leaked into hub logs: {text}");
}
