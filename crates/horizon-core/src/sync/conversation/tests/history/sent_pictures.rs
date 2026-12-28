//! Pictures of messages that show only `[Image #n]`, in the live document and in an older page.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, ConversationDocument, SentPictures};
use horizon_sync_protocol::{
    ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload, find_embed_index_in_block,
};

use super::wait_for_full_document;
use super::{NODE_ID, request_page, spawn_transcript, subscribe, wait_for_assembled_page};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::sync::conversation::ConversationPublisher;
use crate::sync::{SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "sent-pictures";
const READER: u64 = 42;

fn sent(messages: &[(&str, Option<&Path>)]) -> Arc<SentPictures> {
    let mut sent = SentPictures::default();
    for (text, path) in messages {
        sent.push(text, path.iter().map(|path| path.display().to_string()).collect());
    }
    Arc::new(sent)
}

fn save_picture(path: &Path) {
    image::RgbaImage::from_pixel(3, 5, image::Rgba([6, 48, 96, 255]))
        .save(path)
        .expect("picture");
}

fn line_of(document: &ConversationDocument, path: &Path) -> Option<(u64, u32)> {
    let asset = AssetRef::new(path.display().to_string());
    (document.blocks.iter())
        .find_map(|block| find_embed_index_in_block(block, &asset).map(|index| (block.id.line(), index)))
}

struct Reader {
    publisher: ConversationPublisher,
    reg: SyncPanelRegistration,
    wake: crate::RepaintHook,
    now: Instant,
}

impl Reader {
    fn new(reg: SyncPanelRegistration) -> Self {
        let mut publisher = ConversationPublisher::default();
        subscribe(&mut publisher, &reg, PANEL, READER);
        Self {
            publisher,
            reg,
            wake: Arc::new(|| {}),
            now: Instant::now(),
        }
    }

    fn picture_outcome(&mut self, epoch: u64, revision: u64, (block_id, embed_index): (u64, u32)) -> i32 {
        let request = ConversationPictureRequest {
            node_id: NODE_ID.into(),
            panel_id: PANEL.into(),
            subscriber_id: READER,
            request_id: 50,
            stream_epoch: epoch,
            revision,
            block_id,
            embed_index,
            max_side: 128,
        };
        let mut frames: Vec<EnvelopePayload> = self
            .publisher
            .handle_picture_request(NODE_ID, &request, &[&self.reg], None)
            .into_iter()
            .collect();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            for frame in frames {
                if let EnvelopePayload::ConversationPictureChunk(chunk) = frame {
                    return chunk.outcome;
                }
            }
            assert!(Instant::now() < deadline, "no picture reply");
            std::thread::sleep(Duration::from_millis(2));
            frames = (self.publisher)
                .step(NODE_ID, &[&self.reg], &self.wake, Instant::now())
                .0;
        }
    }
}

#[test]
fn a_sent_picture_comes_when_the_log_names_it_and_keeps_the_access_check() {
    let dir = tempfile::tempdir().expect("working directory");
    let private = tempfile::tempdir().expect("another directory");
    let (allowed, blocked) = (dir.path().join("a.png"), private.path().join("b.png"));
    save_picture(&allowed);
    save_picture(&blocked);
    let transcript = "❯ [Image #1] first\r\n\r\n⏺ Seen.\r\n\r\n❯ [Image #2] second\r\n\r\n⏺ Seen too.\r\n\r\n";
    let term = spawn_transcript(dir.path(), transcript.to_owned(), 1_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Tides", SyncPanelKind::Claude, Some(term.sync_handle()));
    reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_owned()), Vec::new());
    let mut reader = Reader::new(reg);
    let (before, _) = wait_for_full_document(
        &mut reader.publisher,
        &reader.reg,
        &reader.wake,
        &mut reader.now,
        READER,
    );
    assert_eq!(line_of(&before, &allowed), None);

    reader.reg.conversation_assets.sent_pictures = Some(sent(&[
        ("[Image #1] first", Some(&allowed)),
        ("[Image #2] second", Some(&blocked)),
    ]));
    // The terminal stays the same. A new reader gets the document that has the cards.
    let deadline = Instant::now() + Duration::from_secs(10);
    let (document, header) = loop {
        let _ = (reader.publisher).step(NODE_ID, &[&reader.reg], &reader.wake, reader.now);
        subscribe(&mut reader.publisher, &reader.reg, PANEL, READER);
        let (document, header) = wait_for_full_document(
            &mut reader.publisher,
            &reader.reg,
            &reader.wake,
            &mut reader.now,
            READER,
        );
        if line_of(&document, &allowed).is_some() {
            break (document, header);
        }
        assert!(Instant::now() < deadline, "the pictures did not come");
    };
    assert!(document.revision > before.revision);
    let place = line_of(&document, &allowed).expect("allowed card");
    let outcome = reader.picture_outcome(header.stream_epoch, document.revision, place);
    assert_eq!(outcome, ConversationPictureOutcome::Ok as i32);
    // The log names a file, but it does not give access to it.
    let place = line_of(&document, &blocked).expect("blocked card");
    let outcome = reader.picture_outcome(header.stream_epoch, document.revision, place);
    assert_ne!(outcome, ConversationPictureOutcome::Ok as i32);
}

#[test]
fn an_older_page_has_the_pictures_of_its_messages() {
    let dir = tempfile::tempdir().expect("working directory");
    let picture = dir.path().join("a.png");
    save_picture(&picture);
    // The log has each message of the screen. The long replies move the first one to an older page.
    let later: Vec<String> = (1..=200).map(|turn| format!("Harbour turn {turn:04}")).collect();
    let reply = "  Channel A: 1.42 m.\r\n".repeat(20);
    let mut transcript = "❯ [Image #1] old one\r\n\r\n⏺ Seen.\r\n\r\n".to_owned();
    transcript.extend((later.iter()).map(|text| format!("❯ {text}\r\n\r\n⏺ Nominal.\r\n{reply}\r\n")));
    let term = spawn_transcript(dir.path(), transcript, 20_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Tides", SyncPanelKind::Claude, Some(term.sync_handle()));
    // An older page gives only a picture that the person attached to this panel.
    reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_owned()), vec![picture.clone()]);
    let mut messages = vec![("[Image #1] old one", Some(picture.as_path()))];
    messages.extend(later.iter().map(|text| (text.as_str(), None)));
    reg.conversation_assets.sent_pictures = Some(sent(&messages));
    let mut reader = Reader::new(reg);
    let (tail, header) = wait_for_full_document(
        &mut reader.publisher,
        &reader.reg,
        &reader.wake,
        &mut reader.now,
        READER,
    );
    assert_eq!(
        line_of(&tail, &picture),
        None,
        "the live document must not have the message"
    );
    let mut before = tail.blocks[0].id.line();
    let asset = AssetRef::new(picture.display().to_string());
    let place = (1..=12).find_map(|id| {
        request_page(&mut reader.publisher, PANEL, id, header.stream_epoch, before);
        let page = wait_for_assembled_page(&mut reader.publisher, &reader.reg, &reader.wake, &mut reader.now);
        before = page.blocks[0].id.line();
        (page.blocks.iter())
            .find_map(|block| find_embed_index_in_block(block, &asset).map(|index| (block.id.line(), index)))
    });
    let place = place.expect("the oldest page has the card");
    let outcome = reader.picture_outcome(header.stream_epoch, tail.revision, place);
    assert_eq!(outcome, ConversationPictureOutcome::Ok as i32);
}
