use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument, StatusLine};
use horizon_sync_protocol::{
    ConversationFileChunk, ConversationFileOutcome, ConversationFileRequest, ConversationHistoryOutcome,
    ConversationPictureOutcome, ConversationPictureRequest, ConversationUnsubscribe, EnvelopePayload,
    find_embed_index_in_block,
};

use super::super::{CONVERSATION_MIN_UPDATE_INTERVAL, SyntheticPanelState};
use super::{
    NODE_ID, claude_turns, request_page, spawn_transcript, subscribe, wait_for_assembled_page, wait_for_full_document,
};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::sync::conversation::ConversationPublisher;
use crate::sync::{PanelFilePolicy, SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "older-files";
const READER: u64 = 42;

fn fetch(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    request: &ConversationFileRequest,
    now: Instant,
) -> ConversationFileChunk {
    if let Some(EnvelopePayload::ConversationFileChunk(chunk)) =
        publisher.handle_file_request(NODE_ID, request, &[reg], None, now)
    {
        return chunk;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for payload in publisher.poll_file_transfers_for_test(now) {
            if let EnvelopePayload::ConversationFileChunk(chunk) = payload {
                return chunk;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no file reply");
}

fn read_picture(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    file: &ConversationFileRequest,
) -> i32 {
    let request = ConversationPictureRequest {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        subscriber_id: file.subscriber_id,
        request_id: 50,
        stream_epoch: file.stream_epoch,
        revision: file.revision,
        block_id: file.block_id,
        embed_index: 0,
        max_side: 128,
    };
    if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) =
        publisher.handle_picture_request(NODE_ID, &request, &[reg], None)
    {
        return chunk.outcome;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let wake: crate::RepaintHook = Arc::new(|| {});
        let (frames, _) = publisher.step(NODE_ID, &[reg], &wake, Instant::now());
        for payload in frames {
            if let EnvelopePayload::ConversationPictureChunk(chunk) = payload {
                assert!(chunk.last);
                assert_eq!((chunk.original_width, chunk.original_height), (3, 5));
                let image = image::load_from_memory(&chunk.data).expect("decoded older picture");
                assert_eq!((image.width(), image.height()), (3, 5));
                return chunk.outcome;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no picture reply");
}

fn request_older_pdf(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
    tail: &ConversationDocument,
    epoch: u64,
) -> ConversationFileRequest {
    assert_eq!(tail.agent_sent_files, Vec::<AssetRef>::new());
    let mut before = tail.blocks[0].id.line();
    let mut found = None;
    for id in 1..=8 {
        let immediate = request_page(publisher, PANEL, id, epoch, before);
        assert_eq!(immediate, Vec::<EnvelopePayload>::new());
        let page = wait_for_assembled_page(publisher, reg, wake, now);
        assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);
        before = page.blocks[0].id.line();
        let asset = AssetRef::new("tide.pdf");
        found = page
            .blocks
            .iter()
            .find_map(|block| find_embed_index_in_block(block, &asset).map(|index| (block.id.line(), index)));
        if found.is_some() || !page.has_more_above {
            break;
        }
    }
    let (line, index) = found.expect("older page contains the PDF");
    assert_eq!(index, 1, "picture precedes document");
    ConversationFileRequest {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        stream_epoch: epoch,
        revision: tail.revision,
        block_id: line,
        embed_index: index,
        subscriber_id: READER,
        request_id: 30,
        max_bytes: 4096,
    }
}

#[test]
fn sync_history_sent_files_require_a_matching_page_for_this_subscriber() {
    // All the old output exists before the first subscription. The original turn
    // has never been in a live revision of this publisher.
    let dir = tempfile::tempdir().expect("working directory");
    let pdf = b"%PDF-1.4\nolder page";
    fs::write(dir.path().join("tide.pdf"), pdf).expect("document");
    image::RgbaImage::from_pixel(3, 5, image::Rgba([6, 48, 96, 255]))
        .save(dir.path().join("tide.png"))
        .expect("picture");
    let path = dir.path().display();
    let transcript = format!(
        "❯ Check the tide.\r\n\r\n⏺ Sent both.\r\n\r\n\
         ⏺ \x1b[36m\x1b]8;;file://{path}/tide.png\x1b\\› [image] tide.png (80 bytes)\x1b]8;;\x1b\\\x1b[0m \
         \x1b[36m\x1b]8;;file://{path}/tide.pdf\x1b\\› [file] tide.pdf (19 bytes)\x1b]8;;\x1b\\\x1b[0m\r\n\r\n{}",
        claude_turns(1..=600)
    );
    let mut term = spawn_transcript(dir.path(), transcript, 20_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Tides", SyncPanelKind::Claude, Some(term.sync_handle()));
    reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_owned()), Vec::new());
    let mut publisher = ConversationPublisher::default();
    publisher.set_upload_policy(PanelFilePolicy::new(
        Some(dir.path().to_owned()),
        Some(dir.path().to_owned()),
    ));
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    subscribe(&mut publisher, &reg, PANEL, READER);
    let (tail, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, READER);
    assert!(header.has_more_above);
    let request = request_older_pdf(&mut publisher, &reg, &wake, &mut now, &tail, header.stream_epoch);
    let chunk = fetch(&mut publisher, &reg, &request, now);
    assert_eq!(chunk.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(chunk.data, pdf);
    assert!(chunk.last);
    assert_eq!(
        read_picture(&mut publisher, &reg, &request),
        ConversationPictureOutcome::Ok as i32
    );

    subscribe(&mut publisher, &reg, PANEL, 43);
    let _ = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 43);
    let other = ConversationFileRequest {
        subscriber_id: 43,
        request_id: 31,
        ..request.clone()
    };
    assert_eq!(
        fetch(&mut publisher, &reg, &other, now).outcome,
        ConversationFileOutcome::NotFound as i32
    );
    assert_eq!(
        read_picture(&mut publisher, &reg, &other),
        ConversationPictureOutcome::NotFound as i32
    );
    let wrong = ConversationFileRequest {
        embed_index: 2,
        request_id: 32,
        ..request.clone()
    };
    assert_eq!(
        fetch(&mut publisher, &reg, &wrong, now).outcome,
        ConversationFileOutcome::NotFound as i32
    );
    let stale = ConversationFileRequest {
        revision: request.revision + 1,
        request_id: 33,
        ..request.clone()
    };
    assert_eq!(
        fetch(&mut publisher, &reg, &stale, now).outcome,
        ConversationFileOutcome::NotFound as i32
    );

    check_streaming_reader(&mut publisher, &reg, &mut now, tail, &request, pdf);

    publisher.handle_unsubscribe(
        NODE_ID,
        &ConversationUnsubscribe {
            node_id: NODE_ID.into(),
            panel_id: PANEL.into(),
            subscriber_id: READER,
        },
    );
    subscribe(&mut publisher, &reg, PANEL, READER);
    let _ = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, READER);
    let again = ConversationFileRequest {
        request_id: 34,
        ..request
    };
    assert_eq!(
        fetch(&mut publisher, &reg, &again, now).outcome,
        ConversationFileOutcome::NotFound as i32
    );
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

fn check_streaming_reader(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    now: &mut Instant,
    mut tail: ConversationDocument,
    request: &ConversationFileRequest,
    pdf: &[u8],
) {
    let mut advance = |publisher: &mut ConversationPublisher, when| {
        tail.revision += 1;
        tail.status = Some(StatusLine {
            text: format!("Working {}", tail.revision),
        });
        let live = HashMap::from([(PANEL.to_owned(), SyntheticPanelState::Doc(Arc::new(tail.clone())))]);
        publisher.step_synthetic(NODE_ID, &live, when).0
    };

    // The request left the reader before the next update arrived.
    *now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let sent = advance(publisher, *now);
    assert!(
        sent.iter()
            .any(|frame| matches!(frame, EnvelopePayload::ConversationDelta(d)
        if d.subscriber_id == READER && d.revision == request.revision + 1 && d.has_more_above))
    );
    let mut in_transit = request.clone();
    in_transit.request_id = 35;
    assert_eq!(fetch(publisher, reg, &in_transit, *now).data, pdf);
    assert_eq!(
        read_picture(publisher, reg, &in_transit),
        ConversationPictureOutcome::Ok as i32
    );

    // One build was coalesced before the next send. The reader still holds the previous revision.
    assert_eq!(advance(publisher, *now), Vec::<EnvelopePayload>::new());
    in_transit.request_id += 1;
    in_transit.revision += 1;
    assert_eq!(fetch(publisher, reg, &in_transit, *now).data, pdf);

    *now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let sent = advance(publisher, *now);
    assert!(
        sent.iter()
            .any(|frame| matches!(frame, EnvelopePayload::ConversationDelta(d)
        if d.subscriber_id == READER && d.revision == request.revision + 3))
    );
    in_transit.request_id += 1;
    in_transit.revision += 1;
    assert_eq!(
        fetch(publisher, reg, &in_transit, *now).outcome,
        ConversationFileOutcome::NotFound as i32
    );
}
