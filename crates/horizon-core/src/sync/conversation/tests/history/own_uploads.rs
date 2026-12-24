//! An agent panel shows its own uploads after the agent wraps their paths.

use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload, find_block_embed_by_index,
};

use super::super::super::ConversationPublisher;
use super::{NODE_ID, spawn_transcript, subscribe, wait_for_full_document, wait_for_guess};
use crate::conversation_assets::{PanelConversationAssetSource, PanelUploadScope};
use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};
use crate::sync::{PanelFilePolicy, SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "83f77a4f-bf13-4248-b3d8-916c1920f930";
const OTHER_PANEL: &str = "0d9b3f4e-5a51-4c55-9d2c-2b1f8f6f0a11";
const READER: u64 = 77;
const NAME: &str = "dadbf845-9847-4fa3-89ed-56978bb0a13f.png";

pub(super) fn picture(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    req: &ConversationPictureRequest,
) -> i32 {
    if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) =
        publisher.handle_picture_request(NODE_ID, req, &[reg], None)
    {
        return chunk.outcome;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let wake: crate::RepaintHook = Arc::new(|| {});
        let (frames, _) = publisher.step(NODE_ID, &[reg], &wake, Instant::now());
        for payload in frames {
            if let EnvelopePayload::ConversationPictureChunk(chunk) = payload {
                return chunk.outcome;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no picture reply");
}

/// Claude Code breaks a long row into rows of `cols` cells and indents each further row.
fn rows(first: &str, rest: &str, text: &str, cols: usize) -> String {
    let mut out = String::new();
    let mut row = String::from(first);
    for ch in text.chars() {
        if row.chars().count() == cols {
            out.push_str(&row);
            out.push_str("\r\n");
            row = String::from(rest);
        }
        row.push(ch);
    }
    out.push_str(&row);
    out.push_str("\r\n");
    out
}

fn save_picture(folder: &Path) -> PathBuf {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .expect("folder");
    let file = folder.join(NAME);
    image::RgbaImage::from_pixel(4, 5, image::Rgba([6, 48, 96, 255]))
        .save(&file)
        .expect("picture");
    file
}

#[test]
fn sync_own_uploads_in_wrapped_claude_rows_are_served_and_other_uploads_stay_closed() {
    let root = tempfile::tempdir().expect("root");
    let home = root.path().join("reader");
    let cwd = home.join("work");
    fs::create_dir_all(&cwd).expect("cwd");
    let uploads = upload_root(&home, None);
    let node = uploads.join(node_folder(NODE_ID).expect("node"));
    let own = save_picture(&node.join(panel_folder(NODE_ID, PANEL).expect("panel")));
    let other = save_picture(&node.join(panel_folder(NODE_ID, OTHER_PANEL).expect("other panel")));
    let state = save_picture(&home.join(".cache/horizon/other"));
    let own_from_home = format!("~/{}", own.strip_prefix(&home).expect("below home").display());

    let mut transcript = String::from("\u{276f} Earlier question\r\n\r\n\u{25cf} Earlier answer.\r\n\r\n");
    transcript.push_str(&rows(
        "\u{276f} ",
        "  ",
        &format!("'{}' why does it say that?", own.display()),
        100,
    ));
    transcript.push_str("\r\n");
    transcript.push_str(&rows("\u{25cf} Read(", "  ", &format!("{own_from_home})"), 100));
    transcript.push_str("  \u{23bf}  Read image (12KB)\r\n\r\n");
    transcript.push_str(&rows("\u{25cf} Reading ", "  ", &own_from_home, 100));
    transcript.push_str(&rows("  \u{23bf}  ", "     ", &own_from_home, 100));
    transcript.push_str("\r\n");
    let closed = format!("'{}' '{}' and these?", other.display(), state.display());
    transcript.push_str(&rows("\u{276f} ", "  ", &closed, 100));
    transcript.push_str("\r\n\u{25cf} Done.\r\n");

    let mut term = spawn_transcript(&cwd, transcript, 2_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Claude", SyncPanelKind::Claude, Some(term.sync_handle()));
    let scope = PanelUploadScope::new(Some(uploads), Some(home.clone()), NODE_ID, PANEL);
    reg.conversation_assets = PanelConversationAssetSource::local(Some(cwd), Vec::new()).with_panel_upload(scope);
    let mut publisher = ConversationPublisher::default();
    publisher.set_upload_policy(PanelFilePolicy::new(Some(home), None));
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    subscribe(&mut publisher, &reg, PANEL, READER);
    let (_, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, READER);
    let doc = wait_for_guess(&mut publisher, &reg, &wake, &mut now, &own_from_home);

    let mut outcomes = Vec::new();
    for block in &doc.blocks {
        let mut index = 0;
        while let Some(embed) = find_block_embed_by_index(block, index) {
            let req = ConversationPictureRequest {
                node_id: NODE_ID.into(),
                panel_id: PANEL.into(),
                subscriber_id: READER,
                request_id: u64::try_from(outcomes.len()).expect("count") + 1,
                stream_epoch: header.stream_epoch,
                revision: doc.revision,
                block_id: block.id.line(),
                embed_index: index,
                max_side: 128,
            };
            let outcome = picture(&mut publisher, &reg, &req);
            outcomes.push((embed.asset.clone(), outcome));
            index += 1;
        }
    }
    let ok = ConversationPictureOutcome::Ok as i32;
    let no_access = ConversationPictureOutcome::NotAllowed as i32;
    // The state path is not an upload, so the reader keeps a row break in
    // it when a long temporary folder makes it wrap. It stays closed either way.
    let (state_asset, state_outcome) = outcomes.pop().expect("state picture");
    assert_eq!(state_outcome, no_access);
    let state_text: String = state_asset.as_str().split_whitespace().collect();
    assert_eq!(state_text, state.to_string_lossy());
    let asset = |path: &Path| AssetRef::new(path.to_string_lossy());
    assert_eq!(
        outcomes,
        [
            (asset(&own), ok),
            (AssetRef::new(own_from_home.as_str()), ok),
            (AssetRef::new(own_from_home.as_str()), ok),
            (asset(&other), no_access),
        ]
    );
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}
