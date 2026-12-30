//! The older blocks of a device that got only the end of a conversation come as history pages
//! (SYNC-244).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument, SentPictures};
use horizon_sync_protocol::{
    AssembledConversationHistoryPage, ConversationHistoryOutcome, ConversationHistoryPageReassembler,
    ConversationHistoryRequest, ConversationPictureOutcome, ConversationPictureRequest, ConversationSubscribe,
    ConversationTail, EnvelopePayload, find_embed_index_in_block,
};

use super::own_uploads::picture;
use super::{NODE_ID, spawn_claude_terminal, spawn_transcript, transcript_rows, wait_for_full_document};
use crate::Terminal;
use crate::conversation_assets::PanelConversationAssetSource;
use crate::sync::conversation::{CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher};
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "tide-table";
const TAIL_DEVICE: u64 = 7;
const COMPLETE_DEVICE: u64 = 8;
const TAIL_BYTES: u32 = 4 * 1024;

struct Home {
    publisher: ConversationPublisher,
    reg: SyncPanelRegistration,
    wake: crate::RepaintHook,
    now: Instant,
}

impl Home {
    fn new(term: &Terminal) -> Self {
        Self {
            publisher: ConversationPublisher::default(),
            reg: SyncPanelRegistration::new(
                PANEL,
                "harbour",
                "Tides",
                SyncPanelKind::Claude,
                Some(term.sync_handle()),
            ),
            wake: Arc::new(|| {}),
            now: Instant::now(),
        }
    }

    fn document(&mut self, device: u64, max_bytes: Option<u32>) -> (ConversationDocument, u64, bool) {
        let request = ConversationSubscribe {
            node_id: NODE_ID.into(),
            panel_id: PANEL.into(),
            subscriber_id: device,
            tail: max_bytes.map(|max_bytes| ConversationTail {
                max_bytes,
                first_line: 0,
            }),
            ..ConversationSubscribe::default()
        };
        assert_eq!(self.publisher.handle_subscribe(NODE_ID, &request, &[&self.reg]), []);
        let (document, header) =
            wait_for_full_document(&mut self.publisher, &self.reg, &self.wake, &mut self.now, device);
        (document, header.stream_epoch, header.has_more_above)
    }

    /// The page above `before_line` and the size of its messages.
    fn page(&mut self, epoch: u64, before_line: u64) -> (AssembledConversationHistoryPage, usize) {
        let request = ConversationHistoryRequest {
            node_id: NODE_ID.into(),
            panel_id: PANEL.into(),
            subscriber_id: TAIL_DEVICE,
            request_id: before_line + 1,
            stream_epoch: epoch,
            before_line,
        };
        let mut messages = self.publisher.handle_history_request(NODE_ID, &request);
        let mut reassembler = ConversationHistoryPageReassembler::new();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut bytes = 0;
        loop {
            self.now += CONVERSATION_MIN_UPDATE_INTERVAL;
            messages.extend(self.publisher.step(NODE_ID, &[&self.reg], &self.wake, self.now).0);
            for message in messages.drain(..) {
                bytes += message.encoded_len();
                if let EnvelopePayload::ConversationHistoryPage(page) = message
                    && let Some(page) = reassembler.push(page).expect("a valid page")
                {
                    return (page, bytes);
                }
            }
            assert!(Instant::now() < deadline, "no page");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// `turns` with no row above the live tail (80), and with rows above it (450).
#[test]
fn sync_tail_pages_give_all_older_blocks_one_time() {
    for (turns, more_above_the_live_tail) in [(80, false), (450, true)] {
        let dir = tempfile::tempdir().expect("directory");
        let mut term = spawn_claude_terminal(dir.path(), turns);
        let mut home = Home::new(&term);
        let (complete, _, complete_has_more) = home.document(COMPLETE_DEVICE, None);
        assert_eq!(complete_has_more, more_above_the_live_tail);
        let (short, epoch, has_more) = home.document(TAIL_DEVICE, Some(TAIL_BYTES));
        assert!(has_more && short.blocks.len() < complete.blocks.len());
        assert!(complete.blocks.ends_with(&short.blocks));

        let mut blocks = short.blocks;
        loop {
            let before_line = blocks[0].id.line();
            let (page, bytes) = home.page(epoch, before_line);
            assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);
            // A page from above the live tail has its usual size.
            assert!(
                before_line <= complete.blocks[0].id.line() || bytes < TAIL_BYTES as usize + 512,
                "a page of {bytes} bytes"
            );
            assert!(page.blocks.last().is_some_and(|last| last.id.line() < before_line));
            blocks.splice(0..0, page.blocks);
            if !page.has_more_above {
                break;
            }
            assert!(page.unloaded_older_rows > 0);
        }
        assert!(blocks.is_sorted_by(|older, newer| older.id < newer.id));
        assert!(blocks.ends_with(&complete.blocks));
        assert_eq!(transcript_rows(&blocks), (4..4 * (turns + 1)).collect::<Vec<_>>());
        assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
    }
}

#[test]
fn sync_tail_refuses_a_page_that_has_blocks_of_the_tail() {
    let dir = tempfile::tempdir().expect("directory");
    let mut term = spawn_claude_terminal(dir.path(), 80);
    let mut home = Home::new(&term);
    let (short, epoch, _) = home.document(TAIL_DEVICE, Some(TAIL_BYTES));
    let (page, _) = home.page(epoch, short.blocks[1].id.line());
    assert_eq!(page.outcome, ConversationHistoryOutcome::Unavailable);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn sync_tail_opens_a_left_out_picture_only_after_its_page() {
    let dir = tempfile::tempdir().expect("directory");
    let file = dir.path().join("chart.png");
    image::RgbaImage::from_pixel(3, 5, image::Rgba([6, 48, 96, 255]))
        .save(&file)
        .expect("picture");
    let mut transcript = "❯ [Image #1] first\r\n\r\n".to_owned();
    for turn in 0..60 {
        let _ = write!(transcript, "⏺ Reply {turn} {}\r\n\r\n", "tide ".repeat(20));
    }
    let mut term = spawn_transcript(dir.path(), transcript, 1_000);
    let mut home = Home::new(&term);
    home.reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_owned()), Vec::new());
    let mut sent = SentPictures::default();
    sent.push("[Image #1] first", vec![file.display().to_string()]);
    home.reg.conversation_assets.sent_pictures = Some(Arc::new(sent));
    let (complete, _, _) = home.document(COMPLETE_DEVICE, None);
    let asset = AssetRef::new(file.display().to_string());
    let (line, index) = (complete.blocks.iter())
        .find_map(|block| find_embed_index_in_block(block, &asset).map(|index| (block.id.line(), index)))
        .expect("the picture is in the live tail");
    let (short, epoch, _) = home.document(TAIL_DEVICE, Some(TAIL_BYTES));
    assert!(short.blocks[0].id.line() > line);

    let request = |subscriber_id| ConversationPictureRequest {
        node_id: NODE_ID.into(),
        panel_id: PANEL.into(),
        subscriber_id,
        request_id: 50,
        stream_epoch: epoch,
        revision: short.revision,
        block_id: line,
        embed_index: index,
        max_side: 128,
    };
    let outcome = |home: &mut Home, device| picture(&mut home.publisher, &home.reg, &request(device));
    let (ok, not_found) = (
        ConversationPictureOutcome::Ok as i32,
        ConversationPictureOutcome::NotFound as i32,
    );
    assert_eq!(outcome(&mut home, TAIL_DEVICE), not_found);
    assert_eq!(outcome(&mut home, COMPLETE_DEVICE), ok);
    let mut before_line = short.blocks[0].id.line();
    while before_line > line {
        assert_eq!(outcome(&mut home, TAIL_DEVICE), not_found);
        before_line = home.page(epoch, before_line).0.blocks[0].id.line();
    }
    assert_eq!(outcome(&mut home, TAIL_DEVICE), ok);
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}
