use std::collections::HashMap;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_V1, ClientInput,
    ClientInputPayload, ConversationFileChunk, ConversationFileOutcome, EnvelopePayload, InputOutcome, PanelKind, Ping,
    PromptAction, PromptDecision, PullRequestListReply, PullRequestListRequest, PullRequestListStatus, Welcome,
    decode_and_sanitize_envelope,
};
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

use super::super::{PublisherRuntime, SessionCtx, Ws};
use super::{handle_conversation_inbound, publish_conversation_step};
use crate::sync::conversation::sent_file_fixture;
use crate::sync::ws_poll::SyncStream;
use crate::sync::ws_poll::parts::{deliver, deliver_during_the_next_read, hub_frame};
use crate::sync::{PublisherSlot, SyncActivePrompt, SyncNodeCatalog, SyncPanelRegistration, SyncPublisherConfig};
use crate::terminal::SyncWakeFn;
use crate::{Terminal, TerminalSpawnOptions};

const STEP_DEADLINE: Duration = Duration::from_secs(5);

struct FileRequestRun {
    /// Opens and transfers that the home holds directly after the request.
    accepted: usize,
    /// File chunks that the home wrote to the hub connection.
    chunks: Vec<ConversationFileChunk>,
    contents: &'static [u8],
}

fn socket_pair() -> (Ws, WebSocket<TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let home = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
    let (hub, _) = listener.accept().expect("accept");
    (
        WebSocket::from_raw_socket(SyncStream::new(home), Role::Client, None),
        WebSocket::from_raw_socket(hub, Role::Server, None),
    )
}

fn written_by_home<T>(mut hub: WebSocket<TcpStream>, wanted: impl Fn(EnvelopePayload) -> Option<T>) -> Vec<T> {
    hub.get_ref()
        .set_read_timeout(Some(STEP_DEADLINE))
        .expect("read timeout");
    let mut found = Vec::new();
    // The home end is closed, so the read ends with an error after the last frame.
    while let Ok(message) = hub.read() {
        let Message::Binary(bytes) = message else { continue };
        let envelope = decode_and_sanitize_envelope(&bytes).expect("home sends valid envelopes");
        found.extend(envelope.payload.and_then(&wanted));
    }
    found
}

fn file_chunks_written_by_home(hub: WebSocket<TcpStream>) -> Vec<ConversationFileChunk> {
    written_by_home(hub, |payload| match payload {
        EnvelopePayload::ConversationFileChunk(chunk) => Some(chunk),
        _ => None,
    })
}

fn results_written_by_home(hub: WebSocket<TcpStream>) -> Vec<(u64, InputOutcome)> {
    written_by_home(hub, |payload| match payload {
        EnvelopePayload::InputStatus(status) => Some((status.input_seq, status.outcome())),
        _ => None,
    })
}

/// Run one valid file request through the session of a home whose hub sent `capabilities` in `Welcome`.
fn deliver_file_request(capabilities: &[&str]) -> FileRequestRun {
    let fixture = sent_file_fixture();
    let contents = fixture.contents;
    let registration = fixture.registration;
    let mut cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
    cfg.enable_conversation_sync = true;
    let slot = PublisherSlot::default();
    *slot.catalog_lock() = Some(SyncNodeCatalog {
        panels: vec![registration.clone()],
        ..SyncNodeCatalog::default()
    });
    let welcome = Welcome {
        store_id: "store-1".into(),
        capabilities: capabilities.iter().map(|cap| (*cap).to_owned()).collect(),
        ..Welcome::default()
    };
    let mut rt = PublisherRuntime::default();
    // `on_welcome` resets the conversation publisher, so the subscribed fixture goes in after it.
    rt.on_welcome(&welcome, cfg.enable_conversation_sync);
    rt.conversation = fixture.publisher;
    let sync_wake: SyncWakeFn = Arc::new(|| {});
    let (mut home, hub) = socket_pair();

    let mut ctx = SessionCtx {
        ws: &mut home,
        cfg: &cfg,
        slot: &slot,
        rt: &mut rt,
        sync_wake: &sync_wake,
    };
    let request = EnvelopePayload::ConversationFileRequest(fixture.request);
    assert!(handle_conversation_inbound(&mut ctx, &request));
    let accepted = ctx.rt.conversation.pending_file_open_count() + ctx.rt.conversation.active_file_transfer_count();

    let deadline = Instant::now() + STEP_DEADLINE;
    loop {
        let mut next_wake = None;
        assert!(publish_conversation_step(
            &mut ctx,
            &[&registration],
            Instant::now(),
            &mut next_wake
        ));
        if ctx.rt.conversation.pending_file_open_count() == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "the file open did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(home);
    FileRequestRun {
        accepted,
        chunks: file_chunks_written_by_home(hub),
        contents,
    }
}

#[test]
fn sync_conversation_file_request_needs_the_hub_capability() {
    let conversation_only = [CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1];
    let old_hub = deliver_file_request(&conversation_only);
    assert_eq!(
        old_hub.accepted, 0,
        "a hub without the capability must not start an open"
    );
    assert!(
        old_hub.chunks.is_empty(),
        "a hub without the capability must get no ConversationFileChunk"
    );

    let with_files = [
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_CONVERSATION_FILES_V1,
    ];
    let new_hub = deliver_file_request(&with_files);
    assert_eq!(
        new_hub.accepted, 1,
        "the same request starts one open with the capability"
    );
    assert_eq!(new_hub.chunks.len(), 1);
    let chunk = &new_hub.chunks[0];
    assert_eq!(chunk.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(chunk.data, new_hub.contents);
    assert!(chunk.last);
}

#[test]
fn sync_conversation_history_request_needs_the_hub_capability() {
    use horizon_sync_protocol::{
        CAPABILITY_CONVERSATION_HISTORY_V1, ConversationHistoryOutcome, ConversationHistoryRequest,
    };

    let run = |caps: &[&str]| -> Vec<horizon_sync_protocol::ConversationHistoryPage> {
        let (mut home, mut hub) = socket_pair();
        let mut cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
        cfg.enable_conversation_sync = true;
        let slot = PublisherSlot::default();
        let mut rt = PublisherRuntime::default();
        let welcome = Welcome {
            store_id: "store-1".into(),
            capabilities: caps.iter().map(|cap| (*cap).to_owned()).collect(),
            ..Welcome::default()
        };
        rt.on_welcome(&welcome, cfg.enable_conversation_sync);
        let sync_wake: SyncWakeFn = Arc::new(|| {});
        let mut ctx = SessionCtx {
            ws: &mut home,
            cfg: &cfg,
            slot: &slot,
            rt: &mut rt,
            sync_wake: &sync_wake,
        };
        let req = EnvelopePayload::ConversationHistoryRequest(ConversationHistoryRequest {
            node_id: cfg.node_id.clone(),
            panel_id: "p-missing".into(),
            subscriber_id: 7,
            request_id: 1,
            stream_epoch: 1,
            before_line: 100,
        });
        assert!(handle_conversation_inbound(&mut ctx, &req));
        drop(home);
        let mut pages = Vec::new();
        while let Ok(Message::Binary(bytes)) = hub.read() {
            if let Ok(env) = decode_and_sanitize_envelope(&bytes)
                && let Some(EnvelopePayload::ConversationHistoryPage(page)) = env.payload
            {
                pages.push(page);
            }
        }
        pages
    };

    let without = run(&[CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1]);
    assert!(
        without.is_empty(),
        "a hub without conversation-history-v1 must get no ConversationHistoryPage"
    );

    let with = run(&[
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_CONVERSATION_HISTORY_V1,
    ]);
    assert_eq!(with.len(), 1);
    assert_eq!(with[0].outcome, ConversationHistoryOutcome::Unavailable as i32);
}

#[test]
fn sync_part_of_a_message_that_arrives_during_a_read_is_a_sign_of_life_of_the_hub() {
    let cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
    let slot = PublisherSlot::default();
    let mut rt = PublisherRuntime::default();
    let sync_wake: SyncWakeFn = Arc::new(|| {});
    let (mut home, hub) = socket_pair();
    let mut ctx = SessionCtx {
        ws: &mut home,
        cfg: &cfg,
        slot: &slot,
        rt: &mut rt,
        sync_wake: &sync_wake,
    };
    let long_ago = Instant::now().checked_sub(STEP_DEADLINE).expect("uptime");
    let mut last_rx = long_ago;

    deliver_during_the_next_read(hub.get_ref(), ctx.ws, &[0x82]);
    assert_eq!(ctx.read_inbound_step(&mut last_rx), (true, true));
    assert!(last_rx > long_ago, "the part arrived before the read took it");

    last_rx = long_ago;
    assert_eq!(ctx.read_inbound_step(&mut last_rx), (true, true));
    assert_eq!(last_rx, long_ago, "the same part must not count again");
}

#[test]
fn sync_part_of_a_message_is_a_sign_of_life_of_the_hub_one_time() {
    let cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
    let slot = PublisherSlot::default();
    let mut rt = PublisherRuntime::default();
    let sync_wake: SyncWakeFn = Arc::new(|| {});
    let (mut home, mut hub) = socket_pair();
    let mut ctx = SessionCtx {
        ws: &mut home,
        cfg: &cfg,
        slot: &slot,
        rt: &mut rt,
        sync_wake: &sync_wake,
    };
    let frame = hub_frame(EnvelopePayload::Ping(Ping {
        seq: 7,
        sent_at_ms: 9,
        node_health: None,
    }));
    let (first, rest) = frame.split_at(4);
    let long_ago = Instant::now().checked_sub(STEP_DEADLINE).expect("uptime");
    let mut last_rx = long_ago;

    deliver(hub.get_mut(), ctx.ws, first);
    assert_eq!(ctx.read_inbound_step(&mut last_rx), (true, true));
    assert!(
        last_rx > long_ago,
        "the part must renew the time of the last sign of life"
    );

    last_rx = long_ago;
    assert_eq!(ctx.read_inbound_step(&mut last_rx), (true, true));
    assert_eq!(last_rx, long_ago, "the same part must not count again");

    deliver(hub.get_mut(), ctx.ws, rest);
    assert_eq!(ctx.read_inbound_step(&mut last_rx), (true, true));
    assert!(last_rx > long_ago);
    drop(home);
    let pongs = written_by_home(hub, |payload| match payload {
        EnvelopePayload::Pong(pong) => Some(pong.seq),
        _ => None,
    });
    assert_eq!(pongs, [7]);
}

/// The hub sends an input without a result again after each reconnect of the home. The home types it one time, and the
/// one result reaches the hub although the link was down when the Enter went out.
#[test]
fn sync_text_with_its_enter_is_typed_once_and_has_one_result_across_a_reconnect() {
    for is_link_down_at_enter in [false, true] {
        let terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "exec sleep 30".into()],
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 100,
            window_id: 9,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("spawn");
        let handle = terminal.sync_handle();
        let mut panel = SyncPanelRegistration::new("p1", "w1", "shell", PanelKind::Shell, Some(handle.clone()));
        panel.active_prompt = Some(SyncActivePrompt {
            prompt_id: "prompt:p1:1".into(),
            label: "Continue?".into(),
            approve_bytes: b"yes\r".to_vec(),
            reject_bytes: b"no\r".to_vec(),
        });
        let reply = ClientInput {
            device_id: "away-1".into(),
            input_seq: 7,
            target_node_id: "home-1".into(),
            target_panel_id: "p1".into(),
            created_at_ms: super::super::now_ms(),
            payload: Some(ClientInputPayload::PromptAction(PromptAction {
                prompt_id: "prompt:p1:1".into(),
                decision: PromptDecision::Approve as i32,
                reply_text: String::new(),
            })),
            ..Default::default()
        };
        let cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
        let slot = PublisherSlot::default();
        *slot.catalog_lock() = Some(SyncNodeCatalog {
            panels: vec![panel],
            ..SyncNodeCatalog::default()
        });
        let mut rt = PublisherRuntime::default();
        let sync_wake: SyncWakeFn = Arc::new(|| {});
        let after_enter = Instant::now() + Duration::from_secs(1);
        let one_result = [(7, InputOutcome::Delivered)];

        let (mut home, hub) = socket_pair();
        let mut ctx = SessionCtx {
            ws: &mut home,
            cfg: &cfg,
            slot: &slot,
            rt: &mut rt,
            sync_wake: &sync_wake,
        };
        assert!(ctx.handle_client_input(reply.clone()));
        assert!(ctx.handle_client_input(reply.clone()));
        assert_eq!(handle.input_count(), 1, "the repeat types nothing");
        if is_link_down_at_enter {
            drop(home);
            assert!(results_written_by_home(hub).is_empty(), "no result before the Enter");
            assert_eq!(rt.finish_due_enters(after_enter, &slot).len(), 1);
        } else {
            assert!(ctx.finish_due_enters(after_enter));
            drop(home);
            assert_eq!(results_written_by_home(hub), one_result);
        }
        assert_eq!(handle.input_count(), 2, "the text and its Enter");

        let (mut home, hub) = socket_pair();
        let mut ctx = SessionCtx {
            ws: &mut home,
            cfg: &cfg,
            slot: &slot,
            rt: &mut rt,
            sync_wake: &sync_wake,
        };
        assert!(ctx.handle_client_input(reply));
        assert!(ctx.finish_due_enters(after_enter));
        drop(home);
        assert_eq!(
            results_written_by_home(hub),
            one_result,
            "the repeat gets the kept result"
        );
        assert_eq!(handle.input_count(), 2);
    }
}

fn fake_gh_pull_request_list_script(dir: &std::path::Path) -> std::path::PathBuf {
    use crate::sync::repo_clone_node::tests::write_executable_script;

    let response = serde_json::json!({
        "data": {
            "viewer": {
                "open": {
                    "pageInfo": { "hasNextPage": false },
                    "nodes": [
                        {
                            "repository": { "nameWithOwner": "example/board" },
                            "number": 42,
                            "title": "Linked work",
                            "headRefName": "feat/linked",
                            "state": "OPEN",
                            "isDraft": false,
                            "reviewDecision": null,
                            "updatedAt": "2026-04-10T10:00:00Z",
                            "closedAt": null,
                            "body": "Links the active agent panel.",
                            "statusCheckRollup": null
                        },
                        {
                            "repository": { "nameWithOwner": "example/board" },
                            "number": 99,
                            "title": "Unpublished panel work",
                            "headRefName": "feat/hidden",
                            "state": "OPEN",
                            "isDraft": false,
                            "reviewDecision": null,
                            "updatedAt": "2026-04-10T09:00:00Z",
                            "closedAt": null,
                            "body": "Linked only by an unpublished panel.",
                            "statusCheckRollup": null
                        }
                    ]
                },
                "finished": {
                    "pageInfo": { "hasNextPage": false },
                    "nodes": []
                }
            }
        }
    });
    std::fs::write(dir.join("out"), response.to_string()).expect("write response");
    let script = format!("#!/bin/sh\ncat \"{}/out\"\n", dir.display());
    write_executable_script(dir, "gh", &script)
}

#[test]
fn sync_pull_requests_session_attaches_panel_id_only_for_published_linked_panels() {
    use crate::agent_work::{LinkedPullRequest, SessionLinkedPullRequests};
    use crate::sync::pull_requests_node::PullRequestsNodeService;

    let dir = tempfile::TempDir::new().expect("tempdir");
    let gh_path = fake_gh_pull_request_list_script(dir.path());

    let cfg = SyncPublisherConfig::new("ws://127.0.0.1:1", "token", "device-1", "home-1", "Home");
    let slot = PublisherSlot::default();
    *slot.catalog_lock() = Some(SyncNodeCatalog {
        panels: vec![SyncPanelRegistration::new(
            "panel-claude",
            "ws-1",
            "Claude",
            PanelKind::Claude,
            None,
        )],
        ..SyncNodeCatalog::default()
    });
    let mut published_links = SessionLinkedPullRequests::default();
    published_links.record(LinkedPullRequest {
        repository: "Example/Board".into(),
        number: 42,
        linked_at_ms: Some(1_000),
    });
    let mut hidden_links = SessionLinkedPullRequests::default();
    hidden_links.record(LinkedPullRequest {
        repository: "example/board".into(),
        number: 99,
        linked_at_ms: Some(500),
    });
    *slot
        .linked_pull_requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(HashMap::from([
        ("panel-claude".to_owned(), published_links),
        ("panel-unpublished".to_owned(), hidden_links),
    ]));

    let mut rt = PublisherRuntime {
        pull_requests: PullRequestsNodeService::new(Some(gh_path)),
        ..PublisherRuntime::default()
    };
    let sync_wake: SyncWakeFn = Arc::new(|| {});
    let (mut home, mut hub) = socket_pair();
    hub.get_ref()
        .set_read_timeout(Some(STEP_DEADLINE))
        .expect("read timeout");

    let mut ctx = SessionCtx {
        ws: &mut home,
        cfg: &cfg,
        slot: &slot,
        rt: &mut rt,
        sync_wake: &sync_wake,
    };

    let ask_once =
        |ctx: &mut SessionCtx<'_>, hub: &mut WebSocket<TcpStream>, request_id: u64| -> PullRequestListReply {
            let req = PullRequestListRequest {
                node_id: ctx.cfg.node_id.clone(),
                request_id,
            };
            assert!(super::handle_pull_requests(
                ctx,
                EnvelopePayload::PullRequestListRequest(req)
            ));
            loop {
                let Message::Binary(bytes) = hub.read().expect("reply frame") else {
                    continue;
                };
                let env = decode_and_sanitize_envelope(&bytes).expect("valid reply");
                if let Some(EnvelopePayload::PullRequestListReply(reply)) = env.payload {
                    return reply;
                }
            }
        };

    let deadline = Instant::now() + STEP_DEADLINE;
    let first = loop {
        let reply = ask_once(&mut ctx, &mut hub, 1);
        if reply.status() != PullRequestListStatus::Loading {
            break reply;
        }
        assert!(Instant::now() < deadline, "stand-in gh call did not finish");
        std::thread::yield_now();
    };
    assert_eq!(first.status(), PullRequestListStatus::Ok);
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.rows[0].number, 42);
    assert_eq!(first.rows[0].panel_id, "panel-claude");
    assert_eq!(first.rows[1].number, 99);
    assert!(
        first.rows[1].panel_id.is_empty(),
        "unpublished panel must not appear in panel_id"
    );

    *slot
        .linked_pull_requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::default();
    let without_links = ask_once(&mut ctx, &mut hub, 2);
    assert_eq!(without_links.status(), PullRequestListStatus::Ok);
    assert_eq!(without_links.rows.len(), 2);
    assert!(without_links.rows.iter().all(|row| row.panel_id.is_empty()));
}
