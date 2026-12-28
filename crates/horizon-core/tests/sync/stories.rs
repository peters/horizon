use std::time::{Duration, Instant};

use horizon_core::agent_work::sync_why::{AgentLane, AgentLaneState, AgentWhy};
use horizon_core::stories::{
    LivePanelFacts, PanelStoryFacts, RevisionCounter, STORY_EXIT_FLUSH_TIMEOUT, StoryEvent, StoryFeedState,
    StoryRecorder,
};
use horizon_core::sync::{SyncPublisher, SyncPublisherConfig};
use horizon_core::{BackgroundWork, PanelKind};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    Attention as ProtoAttention, CAPABILITY_STORIES_V1, DeviceRole, EnvelopePayload, Hello, MAX_CAPABILITIES,
    PROTOCOL_VERSION, StoryListReply, StoryListRequest, StoryListStatus, StoryState as ProtoStoryState, SyncEnvelope,
    Welcome, decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

type ClientWs = WebSocket<MaybeTlsStream<std::net::TcpStream>>;

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue device token")
            .bearer_token
            .to_string()
    })
}

fn connect_away(url: &str, token: &str, dev_id: &str, capabilities: &[&str]) -> (ClientWs, Welcome) {
    let mut req = url.into_client_request().expect("request");
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().expect("auth header"));
    let (mut ws, _) = tungstenite::connect(req).expect("connect away");
    if let MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        tcp.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        tcp.set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write timeout");
    }
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: dev_id.to_owned(),
        display_name: dev_id.to_owned(),
        role: DeviceRole::Full as i32,
        capabilities: capabilities.iter().map(|c| (*c).to_owned()).collect(),
        ..Hello::default()
    };
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello)),
    })
    .expect("encode hello");
    ws.send(Message::Binary(bytes.into())).expect("send hello");

    let welcome = loop {
        let msg = ws.read().expect("read welcome");
        let Message::Binary(data) = msg else { continue };
        let env = decode_and_sanitize_envelope(&data).expect("decode welcome");
        if let Some(EnvelopePayload::Welcome(w)) = env.payload {
            break w;
        }
    };
    (ws, welcome)
}

fn ask_stories(ws: &mut ClientWs, node_id: &str, request_id: u64, known_revision: u64) -> StoryListReply {
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::StoryListRequest(StoryListRequest {
            node_id: node_id.to_owned(),
            request_id,
            known_revision,
        })),
    })
    .expect("encode story list request");
    ws.send(Message::Binary(bytes.into())).expect("send story list request");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for StoryListReply");
        let msg = ws.read().expect("read frame");
        let Message::Binary(data) = msg else { continue };
        let env = decode_and_sanitize_envelope(&data).expect("decode envelope");
        if let Some(EnvelopePayload::StoryListReply(reply)) = env.payload
            && reply.request_id == request_id
        {
            return reply;
        }
    }
}

fn wait_online(publisher: &SyncPublisher) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !publisher.is_online() {
        assert!(Instant::now() < deadline, "publisher did not come online");
        std::thread::yield_now();
    }
}

fn start_publisher(
    url: &str,
    token: &str,
    node_id: &str,
    feed: Option<horizon_core::stories::StoryFeed>,
) -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-home", node_id, "Synthetic Home");
    cfg.poll_interval = Duration::from_millis(15);
    cfg.story_feed = feed;
    let publisher = SyncPublisher::start(cfg).expect("start publisher");
    wait_online(&publisher);
    publisher
}

fn seed_home_story_and_live_panels(recorder: &mut StoryRecorder, bg: &BackgroundWork) {
    let feed = recorder.feed();
    recorder.send(StoryEvent::PanelObserved(Box::new(PanelStoryFacts {
        panel: "panel-story".to_owned(),
        agent: "claude".to_owned(),
        session_id: "sess-e2e-1".to_owned(),
        folder: "/home/person/work/example-board".to_owned(),
        why: Some(AgentWhy {
            first_ask: "Ship stories over sync".to_owned(),
            newest_ask: "Ship stories over sync".to_owned(),
            ask_count: 1,
            lane: Some(AgentLane {
                slug: "stories-home".to_owned(),
                state: AgentLaneState::Working as i32,
                title: "Home story list".to_owned(),
                steps: Vec::new(),
                next: "Test through hub".to_owned(),
                waits: String::new(),
                stale: false,
            }),
        }),
        now_ms: 10_000,
    })));
    recorder.send(StoryEvent::LivePanels(vec![
        LivePanelFacts {
            panel: "panel-story".to_owned(),
            name: "Main agent".to_owned(),
            kind: PanelKind::Claude,
            session_id: "sess-e2e-1".to_owned(),
            attention: ProtoAttention::NeedsYou,
            context_tokens: 33_000,
            model: "claude-sonnet-4-6".to_owned(),
            effort: "high".to_owned(),
            helpers: Vec::new(),
            helpers_complete: true,
            updated_ms: 60_000,
        },
        LivePanelFacts {
            panel: "panel-loose".to_owned(),
            name: "Scratch codex".to_owned(),
            kind: PanelKind::Codex,
            session_id: String::new(),
            attention: ProtoAttention::Idle,
            context_tokens: 0,
            model: String::new(),
            effort: String::new(),
            helpers: Vec::new(),
            helpers_complete: false,
            updated_ms: 60_000,
        },
    ]));
    bg.force_gates_due();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let StoryFeedState::Ready(snap) = feed.state()
            && snap.rows.len() == 1
            && snap.rows[0].state() == ProtoStoryState::NeedsYou
            && snap.loose.len() == 1
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for worker snapshot");
        std::thread::yield_now();
    }
}

fn verify_restarted_home_and_no_feed(
    url: &str,
    tok_node: &str,
    stories_path: std::path::PathBuf,
    ws_new: &mut ClientWs,
    prior_revision: u64,
    req_id: &mut u64,
) {
    let bg2 = BackgroundWork::new();
    let mut recorder2 =
        StoryRecorder::with_limits_and_revisions(stories_path, bg2, 32, 100, RevisionCounter::from_seed(987_654));
    let feed2 = recorder2.feed();
    let mut publisher2 = start_publisher(url, tok_node, "node-home", Some(feed2.clone()));

    *req_id += 1;
    let loading_reply = ask_stories(ws_new, "node-home", *req_id, prior_revision);
    assert_eq!(
        loading_reply.status(),
        StoryListStatus::Loading,
        "first request to a restarted home should get LOADING"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(feed2.state(), StoryFeedState::Ready(_)) {
        assert!(Instant::now() < deadline, "timed out waiting for restarted home feed");
        std::thread::yield_now();
    }

    *req_id += 1;
    let after_restart = ask_stories(ws_new, "node-home", *req_id, prior_revision);
    assert_eq!(after_restart.status(), StoryListStatus::Ok);
    assert!(!after_restart.unchanged);
    assert_ne!(
        after_restart.revision, prior_revision,
        "restarted home must start at a different revision"
    );
    assert_eq!(after_restart.rows.len(), 1);
    assert_eq!(after_restart.rows[0].title, "Home story list");
    assert!(
        after_restart.rows[0].agents[0].panel_id.is_empty(),
        "closed panel stays in the story list with empty panel_id"
    );

    assert!(publisher2.shutdown(Duration::from_secs(2)));
    assert!(recorder2.shutdown(STORY_EXIT_FLUSH_TIMEOUT));

    let mut publisher_no_feed = start_publisher(url, tok_node, "node-home", None);
    *req_id += 1;
    let no_feed_reply = ask_stories(ws_new, "node-home", *req_id, 0);
    assert_eq!(no_feed_reply.status(), StoryListStatus::Unavailable);
    assert!(publisher_no_feed.shutdown(Duration::from_secs(2)));
}

#[test]
fn sync_stories_end_to_end_through_hub_publisher_and_service() {
    let tmp = TempDir::new().expect("tempdir");
    let stories_path = tmp.path().join("stories.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_new = issue_tok(&hub, "dev-new", "New Away", DeviceRole::Full, "");
    let tok_old = issue_tok(&hub, "dev-old", "Old Away", DeviceRole::Full, "");

    let bg1 = BackgroundWork::new();
    let mut recorder1 = StoryRecorder::with_limits_and_revisions(
        stories_path.clone(),
        bg1.clone(),
        32,
        100,
        RevisionCounter::from_seed(12_345),
    );
    let mut publisher1 = start_publisher(&url, &tok_node, "node-home", Some(recorder1.feed()));

    let (mut ws_new, welcome_new) = connect_away(&url, &tok_new, "dev-new", &[CAPABILITY_STORIES_V1]);
    assert!(welcome_new.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));

    let (mut ws_old, welcome_old) = connect_away(&url, &tok_old, "dev-old", &["line_log_v2"]);
    assert!(!welcome_old.capabilities.iter().any(|c| c == CAPABILITY_STORIES_V1));
    assert!(welcome_old.capabilities.len() <= MAX_CAPABILITIES);

    let old_reply = ask_stories(&mut ws_old, "node-home", 1, 0);
    assert_eq!(old_reply.status(), StoryListStatus::Unavailable);
    assert!(old_reply.rows.is_empty());

    seed_home_story_and_live_panels(&mut recorder1, &bg1);

    let mut req_id = 11_u64;
    let first_ok = ask_stories(&mut ws_new, "node-home", req_id, 0);
    assert_eq!(first_ok.status(), StoryListStatus::Ok);
    assert_eq!(first_ok.rows.len(), 1);
    assert_eq!(first_ok.rows[0].state(), ProtoStoryState::NeedsYou);
    assert_eq!(first_ok.loose.len(), 1);
    assert!(first_ok.revision > 0);
    assert!(first_ok.home_now_ms > 0);
    assert!(!first_ok.unchanged);
    assert_eq!(first_ok.rows[0].title, "Home story list");
    assert_eq!(first_ok.rows[0].place, "example-board");
    assert_eq!(first_ok.rows[0].agents[0].panel_id, "panel-story");
    assert_eq!(first_ok.rows[0].agents[0].context_tokens, 33_000);
    assert_eq!(first_ok.loose[0].panel_id, "panel-loose");

    req_id += 1;
    let unchanged = ask_stories(&mut ws_new, "node-home", req_id, first_ok.revision);
    assert_eq!(unchanged.status(), StoryListStatus::Ok);
    assert!(unchanged.unchanged);
    assert_eq!(unchanged.revision, first_ok.revision);
    assert!(unchanged.rows.is_empty());
    assert!(unchanged.loose.is_empty());

    recorder1.send(StoryEvent::PanelClosed {
        panel: "panel-story".to_owned(),
        ended_ms: 20_000,
    });
    assert!(publisher1.shutdown(Duration::from_secs(2)));
    assert!(recorder1.shutdown(STORY_EXIT_FLUSH_TIMEOUT));

    verify_restarted_home_and_no_feed(
        &url,
        &tok_node,
        stories_path,
        &mut ws_new,
        first_ok.revision,
        &mut req_id,
    );

    let _ = ws_new.close(None);
    let _ = ws_old.close(None);
    hub.stop();
}
