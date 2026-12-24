//! An agent panel shows its own uploads after the agent wraps their paths.

use std::fmt::Write as _;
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
use super::{NODE_ID, spawn_transcript_grid, subscribe, wait_for_full_document, wait_for_guess};
use crate::conversation_assets::{PanelConversationAssetSource, PanelUploadScope};
use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};
use crate::sync::{PanelFilePolicy, SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "83f77a4f-bf13-4248-b3d8-916c1920f930";
const OTHER_PANEL: &str = "0d9b3f4e-5a51-4c55-9d2c-2b1f8f6f0a11";
const READER: u64 = 77;
const NAME: &str = "dadbf845-9847-4fa3-89ed-56978bb0a13f.png";
/// The cells of a person turn before its first path.
const BEFORE_PATH: usize = "> '".len();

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

/// The files of one home: an upload to the panel, an upload to another panel, and a picture that is
/// no upload.
struct Files {
    home: PathBuf,
    cwd: PathBuf,
    uploads: PathBuf,
    own: PathBuf,
    other: PathBuf,
    state: PathBuf,
}

impl Files {
    fn new(root: &Path) -> Self {
        let home = root.join("reader");
        let cwd = home.join("work");
        fs::create_dir_all(&cwd).expect("cwd");
        let uploads = upload_root(&home, None);
        let node = uploads.join(node_folder(NODE_ID).expect("node"));
        Self {
            own: save_picture(&node.join(panel_folder(NODE_ID, PANEL).expect("panel"))),
            other: save_picture(&node.join(panel_folder(NODE_ID, OTHER_PANEL).expect("other panel"))),
            state: save_picture(&home.join(".cache/horizon/other")),
            home,
            cwd,
            uploads,
        }
    }

    fn own_from_home(&self) -> String {
        format!("~/{}", self.own.strip_prefix(&self.home).expect("below home").display())
    }

    /// The least row width that shows an upload of a person turn: the row holds the home and the
    /// first two cells below it. In a narrower row the first break is in the home or directly
    /// below it. The reader keeps that break, because the home can have a real space (`CONV-32`).
    fn least_row_width(&self) -> usize {
        BEFORE_PATH + self.home.to_string_lossy().chars().count() + 2
    }

    /// Row widths that put the first row break of a person turn into each part of the upload path
    /// below the home, and one width without a break in the path. They come from the length of the
    /// home, so the temporary folder of the computer does not move a break.
    fn row_widths(&self) -> Vec<usize> {
        let mut end = self.home.to_string_lossy().chars().count();
        let mut widths = vec![self.least_row_width()];
        for part in self.own.strip_prefix(&self.home).expect("below home") {
            let part = part.to_string_lossy().chars().count();
            widths.push(BEFORE_PATH + end + 1 + part / 2);
            end += 1 + part;
        }
        // The last three cells of the name: a break in the file extension.
        widths.push(BEFORE_PATH + end - 2);
        widths.push(BEFORE_PATH + end + 1);
        widths
    }

    fn transcript(&self, cols: usize) -> String {
        let own_from_home = self.own_from_home();
        let mut out = String::from("\u{276f} Earlier question\r\n\r\n\u{25cf} Earlier answer.\r\n\r\n");
        let question = format!("'{}' why does it say that?", self.own.display());
        out.push_str(&rows("\u{276f} ", "  ", &question, cols));
        out.push_str("\r\n");
        out.push_str(&rows("\u{25cf} Read(", "  ", &format!("{own_from_home})"), cols));
        out.push_str("  \u{23bf}  Read image (12KB)\r\n\r\n");
        out.push_str(&rows("\u{25cf} Reading ", "  ", &own_from_home, cols));
        out.push_str(&rows("  \u{23bf}  ", "     ", &own_from_home, cols));
        // In one row, so its exact path is asked for.
        let state = self.state.display();
        let _ = write!(out, "\r\n\u{276f} '{state}'\r\n\r\n\u{25cf} Done.\r\n\r\n");
        // Wrapped: the reader keeps a row break in the state path, because it is not an upload.
        let closed = format!("'{}' '{state}' and these?", self.other.display());
        out.push_str(&rows("\u{276f} ", "  ", &closed, cols));
        out.push_str("\r\n\u{25cf} Done.\r\n");
        out
    }

    /// Asks for each picture of the document as an away device does, in the order of the document.
    fn outcomes(&self, cols: usize) -> Vec<(AssetRef, i32)> {
        // Wider than each unwrapped row, so only the breaks of the agent are in the transcript.
        let grid = self.state.to_string_lossy().chars().count().max(cols) + 20;
        let grid = u16::try_from(grid).expect("terminal width");
        let mut term = spawn_transcript_grid(&self.cwd, self.transcript(cols), 2_000, 40, grid);
        let mut reg =
            SyncPanelRegistration::new(PANEL, "ws", "Claude", SyncPanelKind::Claude, Some(term.sync_handle()));
        let scope = PanelUploadScope::new(Some(self.uploads.clone()), Some(self.home.clone()), NODE_ID, PANEL);
        reg.conversation_assets =
            PanelConversationAssetSource::local(Some(self.cwd.clone()), Vec::new()).with_panel_upload(scope);
        let mut publisher = ConversationPublisher::default();
        publisher.set_upload_policy(PanelFilePolicy::new(Some(self.home.clone()), None));
        let wake: crate::RepaintHook = Arc::new(|| {});
        let mut now = Instant::now();
        subscribe(&mut publisher, &reg, PANEL, READER);
        let (_, header) = wait_for_full_document(&mut publisher, &reg, &wake, &mut now, READER);
        let doc = wait_for_guess(&mut publisher, &reg, &wake, &mut now, &self.own_from_home());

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
        assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
        outcomes
    }
}

#[test]
fn sync_own_uploads_in_wrapped_claude_rows_are_served_and_other_uploads_stay_closed() {
    let root = tempfile::tempdir().expect("root");
    let ok = ConversationPictureOutcome::Ok as i32;
    let no_access = ConversationPictureOutcome::NotAllowed as i32;
    let asset = |path: &Path| AssetRef::new(path.to_string_lossy());
    // A short and a long home: the result does not depend on the length of a path.
    for folder in ["a".to_owned(), "a".repeat(90)] {
        let files = Files::new(&root.path().join(folder));
        let own_from_home = AssetRef::new(files.own_from_home());
        for cols in files.row_widths() {
            let mut outcomes = files.outcomes(cols);
            let wrapped_state = outcomes.split_off(outcomes.len().min(5));
            assert_eq!(
                outcomes,
                [
                    (asset(&files.own), ok),
                    (own_from_home.clone(), ok),
                    (own_from_home.clone(), ok),
                    (asset(&files.state), no_access),
                    (asset(&files.other), no_access),
                ],
                "rows of {cols} cells, home {}",
                files.home.display()
            );
            assert!(
                wrapped_state.iter().all(|(_, outcome)| *outcome != ok),
                "rows of {cols} cells: {wrapped_state:?}"
            );
        }
        // One cell less: the upload of the person turn stays closed, and only the tool rows show it.
        let cols = files.least_row_width() - 1;
        let mut served = files.outcomes(cols);
        served.retain(|(_, outcome)| *outcome == ok);
        assert_eq!(
            served,
            [(own_from_home.clone(), ok), (own_from_home, ok)],
            "rows of {cols} cells"
        );
    }
}
