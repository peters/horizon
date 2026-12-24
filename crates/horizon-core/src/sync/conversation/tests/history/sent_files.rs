use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument, StatusLine};
use horizon_sync_protocol::{
    ConversationFileChunk, ConversationFileOutcome, ConversationFileRequest, ConversationHistoryOutcome,
    ConversationPictureOutcome, ConversationPictureRequest, ConversationUnsubscribe, EnvelopePayload,
    find_embed_index_in_block,
};

use super::super::{CONVERSATION_MIN_UPDATE_INTERVAL, SyntheticPanelState, text_block};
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
    read_picture_at(publisher, reg, file, 0)
}

fn read_picture_at(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    file: &ConversationFileRequest,
    index: u32,
) -> i32 {
    let request = ConversationPictureRequest {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        subscriber_id: file.subscriber_id,
        request_id: 50,
        stream_epoch: file.stream_epoch,
        revision: file.revision,
        block_id: file.block_id,
        embed_index: index,
        max_side: 128,
    };
    if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) =
        publisher.handle_picture_request(NODE_ID, &request, &[reg], None)
    {
        assert_eq!(chunk.data, Vec::<u8>::new());
        return chunk.outcome;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let wake: crate::RepaintHook = Arc::new(|| {});
        let (frames, _) = publisher.step(NODE_ID, &[reg], &wake, Instant::now());
        for payload in frames {
            if let EnvelopePayload::ConversationPictureChunk(chunk) = payload {
                assert!(chunk.last);
                if chunk.outcome != ConversationPictureOutcome::Ok as i32 {
                    assert_eq!(chunk.data, Vec::<u8>::new());
                    return chunk.outcome;
                }
                let expected = (3 + index, 5);
                assert_eq!((chunk.original_width, chunk.original_height), expected);
                let image = image::load_from_memory(&chunk.data).expect("decoded older picture");
                assert_eq!((image.width(), image.height()), expected);
                return chunk.outcome;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no picture reply");
}

fn request_older_embed(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::RepaintHook,
    now: &mut Instant,
    tail: &ConversationDocument,
    epoch: u64,
    asset: &AssetRef,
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
        found = page
            .blocks
            .iter()
            .find_map(|block| find_embed_index_in_block(block, asset).map(|index| (block.id.line(), index)));
        if found.is_some() || !page.has_more_above {
            break;
        }
    }
    let (line, index) = found.expect("older page contains the embed");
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
    let request = request_older_embed(
        &mut publisher,
        &reg,
        &wake,
        &mut now,
        &tail,
        header.stream_epoch,
        &AssetRef::new("tide.pdf"),
    );
    assert_eq!(request.embed_index, 1, "picture precedes document");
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

fn uploaded_path(home: &std::path::Path, panel: &str) -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt as _;

    use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};

    let folder = upload_root(home, None)
        .join(node_folder(NODE_ID).expect("node"))
        .join(panel_folder(NODE_ID, panel).expect("panel"));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .expect("private uploads");
    folder.join("11111111-1111-4111-8111-111111111111.png")
}

#[test]
fn sync_history_attached_pictures_require_a_page_and_current_panel_access() {
    let dir = tempfile::tempdir().expect("working directory");
    let paths = [
        dir.path().join("red.png"),
        dir.path().join("green.png"),
        uploaded_path(dir.path(), PANEL),
        uploaded_path(dir.path(), "other"),
    ];
    // Distinct widths catch a request that always returns the first picture.
    for (width, path) in (3..).zip(&paths) {
        image::RgbaImage::from_pixel(width, 5, image::Rgba([6, 48, 96, 255]))
            .save(path)
            .expect("picture");
    }
    let names = paths.each_ref().map(|path| format!("'{}'", path.display())).join(" ");
    let mut transcript = format!("› Forecast?\r\n\r\n• Clear.\r\n\r\n› {names}\r\n\r\n• Photos.\r\n");
    for i in 1..=700 {
        let _ = write!(transcript, "\r\n› Turn {i}?\r\n\r\n• Yes {i}.\r\n");
    }
    let mut term = spawn_transcript(dir.path(), transcript, 20_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Tides", SyncPanelKind::Codex, Some(term.sync_handle()));
    // Even listing the other panel's file as an attachment must not grant access.
    let attached = vec![paths[0].clone(), paths[1].clone(), paths[3].clone()];
    reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_owned()), attached);
    let mut publisher = ConversationPublisher::default();
    publisher.set_upload_policy(PanelFilePolicy::new(Some(dir.path().to_owned()), None));
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    subscribe(&mut publisher, &reg, PANEL, READER);
    let (tail, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, READER);
    assert!(header.has_more_above);
    let asset = AssetRef::new(paths[0].to_string_lossy());
    let request = request_older_embed(
        &mut publisher,
        &reg,
        &wake,
        &mut now,
        &tail,
        header.stream_epoch,
        &asset,
    );
    assert_eq!(request.embed_index, 0);
    for index in 0..3 {
        assert_eq!(
            read_picture_at(&mut publisher, &reg, &request, index),
            ConversationPictureOutcome::Ok as i32
        );
    }
    assert_eq!(
        read_picture_at(&mut publisher, &reg, &request, 3),
        ConversationPictureOutcome::NotAllowed as i32
    );
    assert_eq!(
        read_picture_at(&mut publisher, &reg, &request, 4),
        ConversationPictureOutcome::NotFound as i32
    );
    assert_eq!(
        fetch(&mut publisher, &reg, &request, now).outcome,
        ConversationFileOutcome::NotFound as i32
    );

    subscribe(&mut publisher, &reg, PANEL, 43);
    let _ = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, 43);
    let other = ConversationFileRequest {
        subscriber_id: 43,
        ..request.clone()
    };
    assert_eq!(
        read_picture(&mut publisher, &reg, &other),
        ConversationPictureOutcome::NotFound as i32
    );
    let stale = ConversationFileRequest {
        stream_epoch: request.stream_epoch + 1,
        ..request.clone()
    };
    assert_eq!(
        read_picture(&mut publisher, &reg, &stale),
        ConversationPictureOutcome::NotFound as i32
    );

    // An earlier request has warmed the cache. Neither that nor the launch directory suffices.
    reg.conversation_assets.attached_files.clear();
    assert_eq!(
        read_picture(&mut publisher, &reg, &request),
        ConversationPictureOutcome::NotAllowed as i32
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

    // A long answer goes out in parts. The reader asks while it shows the first of them.
    let end = tail.blocks.last().map_or(0, |block| block.id.line());
    tail.blocks
        .extend((1..=20).map(|at| text_block(end + at, &"x".repeat(1_000))));
    tail.revision += 1;
    let live = HashMap::from([(PANEL.to_owned(), SyntheticPanelState::Doc(Arc::new(tail)))]);
    *now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (sent, _) = publisher.step_synthetic(NODE_ID, &live, *now);
    let parts: Vec<u64> = sent
        .iter()
        .filter_map(|frame| match frame {
            EnvelopePayload::ConversationDelta(delta) if delta.subscriber_id == READER => Some(delta.revision),
            _ => None,
        })
        .collect();
    assert!(parts.len() > 1, "{parts:?}");
    for revision in parts {
        in_transit.request_id += 1;
        in_transit.revision = revision;
        assert_eq!(fetch(publisher, reg, &in_transit, *now).data, pdf);
    }
}
