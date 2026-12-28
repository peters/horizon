use std::time::{Duration, Instant};

use horizon_core::agent_work::sync_why::{AgentLane, AgentLaneState, AgentWhy};
use horizon_core::stories::{
    LivePanelFacts, LoosePanelInfo, PanelStoryFacts, RevisionCounter, STORY_EXIT_FLUSH_TIMEOUT, StoryActionHandle,
    StoryAgentPreset, StoryEvent, StoryFeedState, StoryRecorder, StoryUiJob, StoryUiOutcome,
};
use horizon_core::sync::{SyncNodeCatalog, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig};
use horizon_core::{BackgroundWork, PanelKind};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    AgentModelCatalog, AgentModelOption, Attention as ProtoAttention, CAPABILITY_FOLDER_LIST_V1, CAPABILITY_STORIES_V1,
    CAPABILITY_STORY_ACTIONS_V1, DeviceRole, EnvelopePayload, FolderListOutcome, FolderListReply, FolderListRequest,
    Hello, MAX_CAPABILITIES, PROTOCOL_VERSION, PanelKind as ProtoPanelKind, StoryActionHandOver, StoryActionKind,
    StoryActionMakeFromPanel, StoryActionReply, StoryActionRequest, StoryActionSettings, StoryActionStart,
    StoryActionStatus, StoryListReply, StoryListRequest, StoryListStatus, StorySettings, StoryState as ProtoStoryState,
    SyncEnvelope, Welcome, WorkspaceSummary, decode_and_sanitize_envelope, encode_envelope,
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
    connect_away_with_role(url, token, dev_id, DeviceRole::Full, capabilities)
}

fn connect_away_with_role(
    url: &str,
    token: &str,
    dev_id: &str,
    role: DeviceRole,
    capabilities: &[&str],
) -> (ClientWs, Welcome) {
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
        role: role as i32,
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
    let hub = std::sync::Arc::new(start_hub(&hub_cfg).expect("start hub"));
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

fn send_story_action_async(ws: &mut ClientWs, req: StoryActionRequest) {
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::StoryActionRequest(req)),
    })
    .expect("encode action");
    ws.send(Message::Binary(bytes.into())).expect("send action");
}

fn read_story_action_reply(ws: &mut ClientWs, request_id: u64) -> StoryActionReply {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for StoryActionReply");
        let msg = ws.read().expect("read frame");
        let Message::Binary(data) = msg else { continue };
        let env = decode_and_sanitize_envelope(&data).expect("decode");
        if let Some(EnvelopePayload::StoryActionReply(reply)) = env.payload
            && reply.request_id == request_id
        {
            return reply;
        }
    }
}

fn ask_folder_list(ws: &mut ClientWs, node_id: &str, request_id: u64, path: &str) -> FolderListReply {
    let bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::FolderListRequest(FolderListRequest {
            node_id: node_id.to_owned(),
            request_id,
            path: path.to_owned(),
            ..FolderListRequest::default()
        })),
    })
    .expect("encode folder list");
    ws.send(Message::Binary(bytes.into())).expect("send folder list");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for FolderListReply");
        let msg = ws.read().expect("read frame");
        let Message::Binary(data) = msg else { continue };
        let env = decode_and_sanitize_envelope(&data).expect("decode");
        if let Some(EnvelopePayload::FolderListReply(reply)) = env.payload
            && reply.request_id == request_id
        {
            return reply;
        }
    }
}

fn start_action_publisher(
    hub: &std::sync::Arc<horizon_hub::HubHandle>,
    url: &str,
    token: &str,
    home_dir: std::path::PathBuf,
    feed: Option<horizon_core::stories::StoryFeed>,
    actions: Option<StoryActionHandle>,
) -> SyncPublisher {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-home", "node-home", "Synthetic Home");
    cfg.poll_interval = Duration::from_millis(15);
    cfg.folder_list_home_dir = Some(home_dir);
    cfg.story_feed = feed;
    cfg.story_actions = actions;
    cfg.static_agent_models = Some(vec![AgentModelCatalog {
        node_id: "node-home".into(),
        kind: ProtoPanelKind::Claude as i32,
        models: vec![AgentModelOption {
            id: "opus".into(),
            label: "Opus".into(),
            efforts: vec!["high".into()],
            default_effort: "high".into(),
            ..AgentModelOption::default()
        }],
        ..AgentModelCatalog::default()
    }]);
    let hub_fl = std::sync::Arc::clone(hub);
    cfg.folder_list_session_lookup = Some(std::sync::Arc::new(move |id| hub_fl.folder_list_relay_session(id)));
    let hub_sa = std::sync::Arc::clone(hub);
    cfg.story_action_session_lookup = Some(std::sync::Arc::new(move |id| hub_sa.story_action_relay_session(id)));
    let hub_active = std::sync::Arc::clone(hub);
    cfg.session_active_lookup = Some(std::sync::Arc::new(move |cid| hub_active.session_active(cid)));
    let publisher = SyncPublisher::start(cfg).expect("start publisher");
    wait_online(&publisher);
    publisher
}

fn start_seeded_action_publisher(
    hub: &std::sync::Arc<horizon_hub::HubHandle>,
    url: &str,
    tok_node: &str,
    home_dir: &std::path::Path,
    work_str: &str,
    rec: &StoryRecorder,
    handle: &StoryActionHandle,
) -> SyncPublisher {
    handle.publish_presets(vec![StoryAgentPreset {
        kind: PanelKind::Claude,
        name: "Claude Code".into(),
        command: Some("claude".into()),
        args: vec!["--model".into(), "haiku".into()],
    }]);
    let publisher = start_action_publisher(
        hub,
        url,
        tok_node,
        home_dir.to_path_buf(),
        Some(rec.feed()),
        Some(handle.clone()),
    );
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![WorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            cwd: work_str.to_owned(),
            ..Default::default()
        }],
        panels: vec![SyncPanelRegistration::new(
            "panel-loose-1",
            "ws-1",
            "Scratch",
            ProtoPanelKind::Claude,
            None,
        )],
        ..Default::default()
    });
    publisher
}

fn drive_one_ui_open(handle: &StoryActionHandle, panel_id: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(job) = handle.take_ui_jobs().into_iter().next() {
            match job {
                StoryUiJob::OpenPanel { job_id, .. } => {
                    handle.complete_ui_job(StoryUiOutcome::PanelOpened {
                        job_id,
                        result: Ok(panel_id.to_owned()),
                    });
                    return true;
                }
                StoryUiJob::LookupLoosePanel { job_id, panel_id: pid } => {
                    let info = (pid == "panel-loose-1").then(|| LoosePanelInfo {
                        panel_id: pid,
                        title: "Scratch Agent".into(),
                        words: "Check flaky test".into(),
                        agent: "claude".into(),
                        session_id: "sess-loose".into(),
                        folder: String::new(),
                    });
                    handle.complete_ui_job(StoryUiOutcome::LoosePanel { job_id, info });
                    return true;
                }
            }
        }
        std::thread::yield_now();
    }
    false
}

fn make_start_req(
    req_id: u64,
    action_id: [u8; 16],
    cwd: &str,
    agent: ProtoPanelKind,
    model: &str,
) -> StoryActionRequest {
    StoryActionRequest {
        node_id: "node-home".into(),
        request_id: req_id,
        action_id: action_id.to_vec(),
        action: Some(StoryActionKind::Start(StoryActionStart {
            words: "Build example/board".into(),
            workspace_id: "ws-1".into(),
            cwd: cwd.to_owned(),
            settings: Some(StorySettings {
                agent: agent as i32,
                model: model.to_owned(),
                effort: if model.is_empty() { String::new() } else { "high".into() },
                speed: "normal".into(),
                may_merge: true,
                runpod_usd: 25,
                may_install_phone: false,
                may_restart_home: false,
            }),
        })),
    }
}

fn start_status(
    ws: &mut ClientWs,
    req_id: u64,
    id: [u8; 16],
    cwd: &str,
    agent: ProtoPanelKind,
    model: &str,
) -> StoryActionStatus {
    send_story_action_async(ws, make_start_req(req_id, id, cwd, agent, model));
    read_story_action_reply(ws, req_id).status()
}

fn verify_concurrent_and_repeat_start(
    ws_full: &mut ClientWs,
    ws_full_2: &mut ClientWs,
    handle1: &StoryActionHandle,
    listed_str: &str,
    dup_id: [u8; 16],
) -> StoryActionReply {
    send_story_action_async(
        ws_full,
        make_start_req(7, dup_id, listed_str, ProtoPanelKind::Claude, "opus"),
    );
    let job_deadline = Instant::now() + Duration::from_secs(3);
    let first_job = loop {
        if let Some(job) = handle1.take_ui_jobs().into_iter().next() {
            break job;
        }
        assert!(Instant::now() < job_deadline, "timed out waiting for OpenPanel UI job");
        std::thread::yield_now();
    };
    send_story_action_async(
        ws_full_2,
        make_start_req(70, dup_id, listed_str, ProtoPanelKind::Claude, "opus"),
    );
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        handle1.take_ui_jobs().is_empty(),
        "concurrent equal request must attach, not start twice"
    );
    let StoryUiJob::OpenPanel { job_id, .. } = first_job else {
        panic!("expected OpenPanel job");
    };
    handle1.complete_ui_job(StoryUiOutcome::PanelOpened {
        job_id,
        result: Ok("panel-started-1".to_owned()),
    });
    let first_ok = read_story_action_reply(ws_full, 7);
    let concurrent_ok = read_story_action_reply(ws_full_2, 70);
    assert_eq!(first_ok.status(), StoryActionStatus::Ok);
    assert_eq!(concurrent_ok.status(), StoryActionStatus::Ok);
    assert_eq!(concurrent_ok.story_id, first_ok.story_id);
    assert_eq!(concurrent_ok.panel_id, "panel-started-1");

    send_story_action_async(
        ws_full,
        make_start_req(8, dup_id, listed_str, ProtoPanelKind::Claude, "opus"),
    );
    let repeated = read_story_action_reply(ws_full, 8);
    assert_eq!(repeated.status(), StoryActionStatus::Ok);
    assert_eq!(repeated.story_id, first_ok.story_id);
    assert_eq!(repeated.panel_id, "panel-started-1");
    assert!(handle1.take_ui_jobs().is_empty(), "repeat must not open a second panel");
    first_ok
}

fn verify_action_error_statuses(
    ws_full: &mut ClientWs,
    ws_view: &mut ClientWs,
    feed: &horizon_core::stories::StoryFeed,
    work_str: &str,
    outside_str: &str,
) {
    assert_eq!(
        start_status(ws_view, 1, [1; 16], work_str, ProtoPanelKind::Claude, "opus"),
        StoryActionStatus::RoleDenied
    );
    assert_eq!(
        start_status(ws_full, 2, [2; 16], work_str, ProtoPanelKind::Claude, "opus"),
        StoryActionStatus::Loading
    );
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(feed.state(), StoryFeedState::Ready(_)) {
        assert!(Instant::now() < ready_deadline);
        std::thread::yield_now();
    }
    assert_eq!(
        start_status(ws_full, 3, [3; 16], outside_str, ProtoPanelKind::Claude, "opus"),
        StoryActionStatus::BadFolder
    );
    assert_eq!(
        start_status(ws_full, 4, [4; 16], work_str, ProtoPanelKind::Codex, ""),
        StoryActionStatus::AgentMissing
    );
    assert_eq!(
        start_status(ws_full, 5, [5; 16], work_str, ProtoPanelKind::Claude, "unknown"),
        StoryActionStatus::Invalid
    );
}

#[test]
fn sync_stories_actions_end_to_end_statuses_dedup_rate_and_restart() {
    let tmp = TempDir::new().expect("tempdir");
    let home_dir = tmp.path().join("home");
    let work_dir = home_dir.join("work");
    let listed_dir = home_dir.join("listed");
    let outside_dir = tmp.path().join("outside");
    for dir in [&work_dir, &listed_dir, &outside_dir] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }

    let stories_path = tmp.path().join("stories.sqlite");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = std::sync::Arc::new(start_hub(&hub_cfg).expect("start hub"));
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_full = issue_tok(&hub, "dev-full", "Away Full", DeviceRole::Full, "");
    let tok_full_2 = issue_tok(&hub, "dev-full-2", "Away Full 2", DeviceRole::Full, "");
    let tok_view = issue_tok(&hub, "dev-view", "Away View", DeviceRole::ViewAndApprove, "");

    let bg1 = BackgroundWork::new();
    let mut rec1 = StoryRecorder::new(stories_path.clone(), bg1.clone());
    let handle1 = rec1.action_handle();
    let work_str = work_dir.to_string_lossy().into_owned();
    let outside_str = outside_dir.to_string_lossy().into_owned();
    let mut pub1 = start_seeded_action_publisher(&hub, &url, &tok_node, &home_dir, &work_str, &rec1, &handle1);

    let (mut ws_full, welcome_full) = connect_away(
        &url,
        &tok_full,
        "dev-full",
        &[
            CAPABILITY_STORIES_V1,
            CAPABILITY_STORY_ACTIONS_V1,
            CAPABILITY_FOLDER_LIST_V1,
        ],
    );
    assert!(
        welcome_full
            .capabilities
            .iter()
            .any(|c| c == CAPABILITY_STORY_ACTIONS_V1)
    );
    let (mut ws_view, _) = connect_away_with_role(
        &url,
        &tok_view,
        "dev-view",
        DeviceRole::ViewAndApprove,
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
    );

    verify_action_error_statuses(&mut ws_full, &mut ws_view, &rec1.feed(), &work_str, &outside_str);

    let fl_reply = ask_folder_list(&mut ws_full, "node-home", 6, &home_dir.to_string_lossy());
    assert_eq!(fl_reply.outcome(), FolderListOutcome::Ok);
    let granted_listed_str = std::path::Path::new(&fl_reply.path)
        .join("listed")
        .to_string_lossy()
        .into_owned();
    let dup_id = [6_u8; 16];
    let (mut ws_full_2, _) = connect_away(
        &url,
        &tok_full_2,
        "dev-full-2",
        &[CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1],
    );
    let first_ok =
        verify_concurrent_and_repeat_start(&mut ws_full, &mut ws_full_2, &handle1, &granted_listed_str, dup_id);
    let _ = ws_full_2.close(None);

    verify_settings_handover_and_make(&mut ws_full, &handle1, &first_ok.story_id);
    verify_not_sent_keeps_words(&mut ws_full, &handle1, &rec1.feed(), &bg1, &first_ok.story_id);
    let mut ws_full = verify_grant_expires_on_reconnect(ws_full, &url, &tok_full, &granted_listed_str);

    assert!(pub1.shutdown(Duration::from_secs(2)));
    assert!(rec1.shutdown(STORY_EXIT_FLUSH_TIMEOUT));

    verify_actions_after_home_restart(
        &hub,
        (&url, &tok_node),
        (home_dir, stories_path),
        &mut ws_full,
        (&first_ok.story_id, dup_id),
    );

    let _ = ws_full.close(None);
    let _ = ws_view.close(None);
    if let Ok(owned_hub) = std::sync::Arc::try_unwrap(hub) {
        owned_hub.stop();
    }
}

fn verify_not_sent_keeps_words(
    ws_full: &mut ClientWs,
    handle: &StoryActionHandle,
    feed: &horizon_core::stories::StoryFeed,
    bg: &BackgroundWork,
    story_id: &str,
) {
    handle.mark_note_not_sent("panel-handover-2", 99_999);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        bg.force_gates_due();
        if let StoryFeedState::Ready(snap) = feed.state()
            && snap
                .rows
                .iter()
                .any(|r| r.id == story_id && r.waits == horizon_core::stories::NOTE_NOT_SENT_WAITS)
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for NOT_SENT snapshot");
        std::thread::yield_now();
    }
    let list = ask_stories(ws_full, "node-home", 90, 0);
    let row = list
        .rows
        .iter()
        .find(|r| r.id == story_id)
        .expect("story row after NOT_SENT");
    assert_eq!(row.waits, horizon_core::stories::NOTE_NOT_SENT_WAITS);
    assert_eq!(row.words, "Build example/board");
    assert_eq!(row.newest_words, "Finish docs");
}

fn verify_grant_expires_on_reconnect(
    mut ws_full: ClientWs,
    url: &str,
    tok_full: &str,
    granted_listed_str: &str,
) -> ClientWs {
    let _ = ws_full.close(None);
    drop(ws_full);
    let (mut reconnected, _) = connect_away(
        url,
        tok_full,
        "dev-full",
        &[
            CAPABILITY_STORIES_V1,
            CAPABILITY_STORY_ACTIONS_V1,
            CAPABILITY_FOLDER_LIST_V1,
        ],
    );
    assert_eq!(
        start_status(
            &mut reconnected,
            91,
            [91; 16],
            granted_listed_str,
            ProtoPanelKind::Claude,
            "opus",
        ),
        StoryActionStatus::BadFolder
    );
    reconnected
}

fn verify_settings_handover_and_make(ws_full: &mut ClientWs, handle1: &StoryActionHandle, story_id: &str) {
    send_story_action_async(
        ws_full,
        StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 9,
            action_id: [9; 16].to_vec(),
            action: Some(StoryActionKind::Settings(StoryActionSettings {
                story_id: story_id.to_owned(),
                settings: Some(StorySettings {
                    agent: ProtoPanelKind::Claude as i32,
                    model: "opus".into(),
                    effort: "high".into(),
                    speed: "normal".into(),
                    may_merge: false,
                    runpod_usd: 100,
                    may_install_phone: true,
                    may_restart_home: false,
                }),
            })),
        },
    );
    assert_eq!(read_story_action_reply(ws_full, 9).status(), StoryActionStatus::Ok);

    send_story_action_async(
        ws_full,
        StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 10,
            action_id: [10; 16].to_vec(),
            action: Some(StoryActionKind::Settings(StoryActionSettings {
                story_id: "missing-story".into(),
                settings: Some(StorySettings::default()),
            })),
        },
    );
    assert_eq!(
        read_story_action_reply(ws_full, 10).status(),
        StoryActionStatus::NotFound
    );

    send_story_action_async(
        ws_full,
        StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 11,
            action_id: [11; 16].to_vec(),
            action: Some(StoryActionKind::MakeFromPanel(StoryActionMakeFromPanel {
                panel_id: "panel-loose-1".into(),
            })),
        },
    );
    assert!(drive_one_ui_open(handle1, ""));
    let made = read_story_action_reply(ws_full, 11);
    assert_eq!(made.status(), StoryActionStatus::Ok);
    assert_eq!(made.panel_id, "panel-loose-1");

    send_story_action_async(
        ws_full,
        StoryActionRequest {
            node_id: "node-home".into(),
            request_id: 12,
            action_id: [12; 16].to_vec(),
            action: Some(StoryActionKind::HandOver(StoryActionHandOver {
                story_id: story_id.to_owned(),
                piece_id: String::new(),
                step: "Write docs".into(),
                words: "Finish docs".into(),
                settings: None,
            })),
        },
    );
    assert!(drive_one_ui_open(handle1, "panel-handover-2"));
    let handed = read_story_action_reply(ws_full, 12);
    assert_eq!(handed.status(), StoryActionStatus::Ok);
    assert_eq!(handed.story_id, story_id);
    assert_eq!(handed.panel_id, "panel-handover-2");
}

fn verify_actions_after_home_restart(
    hub: &std::sync::Arc<horizon_hub::HubHandle>,
    (url, tok_node): (&str, &str),
    (home_dir, stories_path): (std::path::PathBuf, std::path::PathBuf),
    ws_full: &mut ClientWs,
    (story_id, started_action_id): (&str, [u8; 16]),
) {
    let bg2 = BackgroundWork::new();
    let mut rec2 = StoryRecorder::new(stories_path, bg2);
    let handle2 = rec2.action_handle();
    let mut pub2 = start_action_publisher(hub, url, tok_node, home_dir, Some(rec2.feed()), Some(handle2.clone()));

    let deadline = Instant::now() + Duration::from_secs(5);
    while handle2.waiting_notes().len() != 1 {
        assert!(Instant::now() < deadline, "waiting note must reload after restart");
        std::thread::yield_now();
    }
    let _ = ask_stories(ws_full, "node-home", 13, 0);
    while !matches!(rec2.feed().state(), StoryFeedState::Ready(_)) {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    send_story_action_async(
        ws_full,
        make_start_req(14, started_action_id, "", ProtoPanelKind::Claude, "opus"),
    );
    let after_restart = read_story_action_reply(ws_full, 14);
    assert_eq!(after_restart.status(), StoryActionStatus::Ok);
    assert_eq!(after_restart.story_id, story_id);
    assert_eq!(after_restart.panel_id, "panel-started-1");

    assert!(pub2.shutdown(Duration::from_secs(2)));
    assert!(rec2.shutdown(STORY_EXIT_FLUSH_TIMEOUT));
}
