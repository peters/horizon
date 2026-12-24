//! An agent works in the worktree of another repository and names its pictures there.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationPictureOutcome, ConversationPictureRequest, find_block_embed_by_index, for_each_block_embed,
};

use super::super::super::ConversationPublisher;
use super::own_uploads::picture;
use super::{NODE_ID, published_guesses, spawn_transcript, subscribe, wait_for_full_document, wait_for_guess};
use crate::Terminal;
use crate::conversation_assets::PanelConversationAssetSource;
use crate::sync::panel_file::document::PanelDocumentPaths;
use crate::sync::{PanelFilePolicy, SyncPanelKind, SyncPanelRegistration};

const PANEL: &str = "panel-1";
const READER: u64 = 91;
const TRANSCRIPT: &str = "\u{276f} '~/repo-b-wt/task/person.png' compare it with this\r\n\r\n\
    \u{25cf} Bash(cd ~/repo-b-wt/task; scripts/make.sh .work/out.png)\r\n  \u{23bf}  ok\r\n\r\n\
    \u{25cf} Bash(cd ~/repo-b-wt/task; open gone.png)\r\n  \u{23bf}  ok\r\n\r\n\
    \u{25cf} Bash(cd ~/repo-b-wt/task; open link.png)\r\n  \u{23bf}  ok\r\n\r\n\
    \u{25cf} Bash(cd ~/.ssh; open key.png)\r\n  \u{23bf}  ok\r\n\r\n\
    \u{25cf} Done.\r\n\r\n\
    \x20 ![text](~/repo-b-wt/task/.work/text.png)\r\n\r\n\
    \x20 ![gone](~/repo-b-wt/task/gone.png)\r\n\r\n\
    \x20 ![link](~/repo-b-wt/task/link.png)\r\n\r\n\
    \x20 ![key](~/.ssh/key.png)\r\n";
/// The only picture of a tool call that the reader can open.
const GUESS: &str = "~/repo-b-wt/task/.work/out.png";

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    cwd: PathBuf,
    term: Terminal,
    reg: SyncPanelRegistration,
    publisher: ConversationPublisher,
}

fn save(path: &Path) {
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    image::RgbaImage::from_pixel(4, 5, image::Rgba([6, 48, 96, 255]))
        .save(path)
        .expect("picture");
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let home = root.path().join("home");
    let cwd = home.join("repo-a");
    fs::create_dir_all(&cwd).expect("cwd");
    let task = home.join("repo-b-wt/task");
    save(&task.join(".work/out.png"));
    save(&task.join(".work/text.png"));
    save(&task.join("person.png"));
    save(&home.join(".ssh/key.png"));
    save(&root.path().join("outside/chart.png"));
    std::os::unix::fs::symlink(root.path().join("outside/chart.png"), task.join("link.png")).expect("symlink");

    let term = spawn_transcript(&cwd, TRANSCRIPT.into(), 2_000);
    let mut reg = SyncPanelRegistration::new(PANEL, "ws", "Claude", SyncPanelKind::Claude, Some(term.sync_handle()));
    reg.conversation_assets = PanelConversationAssetSource::local(Some(cwd.clone()), Vec::new());
    reg.file_working_dir = Some(cwd.clone());
    let mut publisher = ConversationPublisher::default();
    publisher.set_upload_policy(PanelFilePolicy::new(Some(home.clone()), None));
    publisher.set_files_allowed(true);
    Fixture {
        _root: root,
        home,
        cwd,
        term,
        reg,
        publisher,
    }
}

/// Request each picture of the document that a reader gets, and give the outcome for each path.
///
/// With `guess`, wait first until the home published this picture of a tool call.
fn outcomes(fx: &mut Fixture, guess: Option<&str>) -> HashMap<String, i32> {
    let wake: crate::RepaintHook = Arc::new(|| {});
    let mut now = Instant::now();
    subscribe(&mut fx.publisher, &fx.reg, PANEL, READER);
    let (doc, header) = wait_for_full_document(&mut fx.publisher, &fx.reg, &wake, &mut now, READER);
    let doc = match guess {
        Some(path) => wait_for_guess(&mut fx.publisher, &fx.reg, &wake, &mut now, path),
        None => Arc::new(doc),
    };
    let mut out = HashMap::new();
    for block in &doc.blocks {
        let mut index = 0;
        while let Some(embed) = find_block_embed_by_index(block, index) {
            let request = ConversationPictureRequest {
                node_id: NODE_ID.into(),
                panel_id: PANEL.into(),
                subscriber_id: READER,
                request_id: u64::try_from(out.len()).expect("count") + 1,
                stream_epoch: header.stream_epoch,
                revision: doc.revision,
                block_id: block.id.line(),
                embed_index: index,
                max_side: 128,
            };
            let outcome = picture(&mut fx.publisher, &fx.reg, &request);
            out.insert(embed.asset.as_str().to_string(), outcome);
            index += 1;
        }
    }
    assert!(fx.term.shutdown_with_timeout(Duration::from_secs(2)));
    out
}

#[test]
fn sync_pictures_in_another_worktree_load_from_the_places_of_the_file_preview() {
    let mut fx = fixture();
    let outcomes = outcomes(&mut fx, Some(GUESS));
    let expect = |path: &str, outcome: ConversationPictureOutcome| {
        assert_eq!(outcomes.get(path), Some(&(outcome as i32)), "{path} in {outcomes:?}");
    };
    expect(GUESS, ConversationPictureOutcome::Ok);
    expect("~/repo-b-wt/task/.work/text.png", ConversationPictureOutcome::Ok);
    expect("~/repo-b-wt/task/gone.png", ConversationPictureOutcome::NotFound);
    expect("~/repo-b-wt/task/link.png", ConversationPictureOutcome::NotAllowed);
    expect("~/.ssh/key.png", ConversationPictureOutcome::NotAllowed);

    // The tool calls also name the lost and the closed pictures. The home publishes none of them.
    let document = fx.publisher.current_document(PANEL).expect("current document");
    assert_eq!(published_guesses(&document), [GUESS]);
}

#[test]
fn sync_pictures_in_another_worktree_stay_closed_without_the_setting_or_a_local_folder() {
    let mut setting_off = fixture();
    setting_off.publisher.set_files_allowed(false);
    let mut other_computer = fixture();
    other_computer.reg.file_working_dir = None;
    let mut mirror = fixture();
    mirror.reg.conversation_assets = PanelConversationAssetSource::disallowed();
    for (name, fx) in [
        ("setting off", &mut setting_off),
        ("other computer", &mut other_computer),
        ("mirror", &mut mirror),
    ] {
        let outcomes = outcomes(fx, None);
        assert_eq!(
            outcomes.get("~/repo-b-wt/task/.work/text.png"),
            Some(&(ConversationPictureOutcome::NotAllowed as i32)),
            "{name}: {outcomes:?}"
        );
        let document = fx.publisher.current_document(PANEL).expect("current document");
        assert_eq!(published_guesses(&document), Vec::<String>::new(), "{name}");
    }
}

#[test]
fn sync_the_document_names_the_joined_path_of_an_agent_and_no_path_of_the_person() {
    let mut fx = fixture();
    outcomes(&mut fx, Some(GUESS));
    let document = fx.publisher.current_document(PANEL).expect("current document");
    let mut all = Vec::new();
    for block in &document.blocks {
        for_each_block_embed(block, |_, embed| all.push(embed.asset.as_str().to_string()));
    }
    assert!(
        all.iter().any(|path| path == "~/repo-b-wt/task/person.png"),
        "the person block must hold its picture: {all:?}"
    );

    let paths = PanelDocumentPaths {
        document,
        cwd: fx.cwd.clone(),
    };
    let home = Some(fx.home.as_path());
    let full = fx.home.join("repo-b-wt/task/.work/out.png");
    assert!(paths.names("~/repo-b-wt/task/.work/out.png", home));
    assert!(paths.names(&full.to_string_lossy(), home));
    for path in [
        "~/repo-b-wt/task/person.png",
        "~/repo-b-wt/task/.work/other.png",
        "~/repo-b-wt/task",
        ".work/out.png",
        "~",
        "",
    ] {
        assert!(!paths.names(path, home), "{path:?}");
    }
    assert!(fx.publisher.current_document("panel-2").is_none());
}
