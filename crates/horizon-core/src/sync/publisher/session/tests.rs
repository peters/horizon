use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_V1,
    ConversationFileChunk, ConversationFileOutcome, EnvelopePayload, Welcome, decode_and_sanitize_envelope,
};
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

use super::super::{PublisherRuntime, SessionCtx, Ws};
use super::{handle_conversation_inbound, publish_conversation_step};
use crate::sync::conversation::sent_file_fixture;
use crate::sync::{PublisherSlot, SyncNodeCatalog, SyncPublisherConfig};
use crate::terminal::SyncWakeFn;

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
        WebSocket::from_raw_socket(home, Role::Client, None),
        WebSocket::from_raw_socket(hub, Role::Server, None),
    )
}

fn file_chunks_written_by_home(mut hub: WebSocket<TcpStream>) -> Vec<ConversationFileChunk> {
    hub.get_ref()
        .set_read_timeout(Some(STEP_DEADLINE))
        .expect("read timeout");
    let mut chunks = Vec::new();
    // The home end is closed, so the read ends with an error after the last frame.
    while let Ok(message) = hub.read() {
        let Message::Binary(bytes) = message else { continue };
        let envelope = decode_and_sanitize_envelope(&bytes).expect("home sends valid envelopes");
        if let Some(EnvelopePayload::ConversationFileChunk(chunk)) = envelope.payload {
            chunks.push(chunk);
        }
    }
    chunks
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
