use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_conversation::{
    AgentKind, AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Node,
};
use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunk, ConversationFileChunkAck, ConversationFileOutcome,
    ConversationFileRequest, ConversationUnsubscribe, EnvelopePayload, MAX_CONVERSATION_FILE_BYTES,
    MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES, PanelKind as SyncPanelKind,
};
use tempfile::TempDir;

use super::super::{ConversationPublisher, PanelConversationState, SubscriberSendState};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::panel::conversation::RepaintHook;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::files::{
    CONVERSATION_FILE_IDLE_TIMEOUT, CONVERSATION_FILE_TOTAL_TIMEOUT, ConversationFilePolicy,
    MAX_CONVERSATION_FILE_TRANSFERS, refused_canonical_path_group, uid_matches,
};
use crate::{PanelId, Terminal};

#[path = "files_part_size_tests.rs"]
mod part_size;

const NODE: &str = "home-1";
const PANEL: &str = "panel-1";
const SUB: u64 = 7;

fn make_reg(launch_cwd: Option<PathBuf>) -> SyncPanelRegistration {
    let terminal = Terminal::new_static(24, 80, 200, false, b"", false);
    let summary = horizon_sync_protocol::PanelSummary {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        workspace_id: "ws-1".into(),
        name: "Agent".into(),
        kind: SyncPanelKind::Claude as i32,
        ..Default::default()
    };
    SyncPanelRegistration {
        summary,
        terminal: Some(terminal.sync_handle()),
        browser: None,
        device: None,
        direct_desktop: None,
        active_prompt: None,
        title_permission: None,
        prompt_menu: None,
        file_working_dir: launch_cwd.clone(),
        conversation_assets: PanelConversationAssetSource::local(launch_cwd, Vec::new()),
    }
}

fn make_doc(revision: u64, embeds: Vec<Embed>, sent_files: Vec<AssetRef>) -> Arc<ConversationDocument> {
    let nodes = embeds.into_iter().map(Node::Embed).collect();
    Arc::new(ConversationDocument {
        revision,
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(nodes),
        }],
        agent_sent_files: sent_files,
        ..ConversationDocument::default()
    })
}

fn sent_file_embed(asset: &str, kind: EmbedKind) -> Embed {
    Embed {
        kind,
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: "1 KB".into(),
    }
}

fn other_file_kind() -> EmbedKind {
    EmbedKind::Other("file".into())
}

fn make_publisher_with_doc(
    home_dir: &Path,
    chunk_bytes: usize,
    docs: Vec<Arc<ConversationDocument>>,
) -> (ConversationPublisher, u64) {
    let mut publisher = ConversationPublisher::default();
    publisher.set_file_policy_for_test(
        ConversationFilePolicy::from_env()
            .with_home_dir(Some(home_dir.to_path_buf()))
            .with_chunk_bytes(chunk_bytes),
    );
    let mut state = PanelConversationState::new(PanelId(1), AgentKind::Claude, 1);
    state.subscribers.insert(SUB, SubscriberSendState::default());
    for doc in docs {
        state.record_source_document(doc, None, None);
    }
    let epoch = state.stream_epoch;
    publisher.panels.insert(PANEL.into(), state);
    publisher.panel_order.push_back(PANEL.into());
    publisher.subscriptions_per_subscriber.insert(SUB, 1);
    (publisher, epoch)
}

fn request_msg(
    epoch: u64,
    revision: u64,
    block_id: u64,
    embed_index: u32,
    request_id: u64,
    max_bytes: u64,
) -> ConversationFileRequest {
    ConversationFileRequest {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id,
        subscriber_id: SUB,
        stream_epoch: epoch,
        revision,
        block_id,
        embed_index,
        max_bytes,
    }
}

fn submit_and_wait_first_chunk(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    req: &ConversationFileRequest,
    now: Instant,
) -> ConversationFileChunk {
    let notified = Arc::new(AtomicBool::new(false));
    let notified_clone = Arc::clone(&notified);
    let wake: RepaintHook = Arc::new(move || notified_clone.store(true, Ordering::Release));
    if let Some(EnvelopePayload::ConversationFileChunk(chunk)) =
        publisher.handle_file_request(NODE, req, &[reg], Some(wake), now)
    {
        return chunk;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let out = publisher.poll_file_transfers_for_test(now);
        for payload in out {
            if let EnvelopePayload::ConversationFileChunk(chunk) = payload {
                return chunk;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for first ConversationFileChunk");
}

#[test]
fn sync_conversation_file_happy_one_chunk_and_exact_max_bytes() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    let bytes = b"hello tide-pool report";
    fs::write(work.join("report.txt"), bytes).expect("write");

    let doc = make_doc(
        1,
        vec![sent_file_embed("report.txt", other_file_kind())],
        vec![AssetRef::new("report.txt")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![doc]);
    let reg = make_reg(Some(work));
    let now = Instant::now();

    let chunk = submit_and_wait_first_chunk(
        &mut publisher,
        &reg,
        &request_msg(epoch, 1, 10, 0, 1, bytes.len() as u64),
        now,
    );
    assert_eq!(chunk.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(chunk.seq, 0);
    assert!(chunk.last);
    assert_eq!(chunk.total_size, bytes.len() as u64);
    assert_eq!(chunk.data, bytes);
    assert_eq!(publisher.active_file_transfer_count(), 0);
}

#[test]
fn sync_conversation_file_multi_chunk_stop_and_wait_and_picture_as_sent_file() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    let bytes: Vec<u8> = (0u8..250).collect();
    fs::write(work.join("diagram.png"), &bytes).expect("write");

    // Picture embed that was explicitly sent as a file: served by conversation-files-v1.
    let doc = make_doc(
        1,
        vec![sent_file_embed("diagram.png", EmbedKind::Image)],
        vec![AssetRef::new("diagram.png")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc]);
    let reg = make_reg(Some(work));
    let t0 = Instant::now();

    let c0 = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 2, 1024), t0);
    assert_eq!(c0.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(c0.seq, 0);
    assert!(!c0.last);
    assert_eq!(c0.total_size, 250);
    assert_eq!(c0.data.len(), 100);
    assert_eq!(publisher.active_file_transfer_count(), 1);

    // Without an ack, polling emits no further chunks.
    assert!(
        publisher
            .poll_file_transfers_for_test(t0 + Duration::from_secs(1))
            .is_empty()
    );

    // Wrong ack seq and unknown request id do nothing.
    let wrong_seq = ConversationFileChunkAck {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: 2,
        subscriber_id: SUB,
        seq: 1,
    };
    assert!(
        publisher
            .handle_file_chunk_ack(NODE, &wrong_seq, t0 + Duration::from_secs(1))
            .is_none()
    );
    let unknown_req = ConversationFileChunkAck {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: 999,
        subscriber_id: SUB,
        seq: 0,
    };
    assert!(
        publisher
            .handle_file_chunk_ack(NODE, &unknown_req, t0 + Duration::from_secs(1))
            .is_none()
    );

    // Valid ack 0 -> chunk 1.
    let ack0 = ConversationFileChunkAck {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: 2,
        subscriber_id: SUB,
        seq: 0,
    };
    let Some(EnvelopePayload::ConversationFileChunk(c1)) =
        publisher.handle_file_chunk_ack(NODE, &ack0, t0 + Duration::from_secs(2))
    else {
        panic!("expected chunk 1");
    };
    assert_eq!(c1.seq, 1);
    assert!(!c1.last);
    assert_eq!(c1.data.len(), 100);

    // Valid ack 1 -> chunk 2 (last) and handle closes.
    let ack1 = ConversationFileChunkAck { seq: 1, ..ack0 };
    let Some(EnvelopePayload::ConversationFileChunk(c2)) =
        publisher.handle_file_chunk_ack(NODE, &ack1, t0 + Duration::from_secs(3))
    else {
        panic!("expected chunk 2");
    };
    assert_eq!(c2.seq, 2);
    assert!(c2.last);
    assert_eq!(c2.data.len(), 50);
    assert_eq!(publisher.active_file_transfer_count(), 0);

    let mut collected = Vec::new();
    collected.extend_from_slice(&c0.data);
    collected.extend_from_slice(&c1.data);
    collected.extend_from_slice(&c2.data);
    assert_eq!(collected, bytes);
}

#[test]
fn sync_conversation_file_refusals_document_identity_and_history() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    fs::write(work.join("old.txt"), b"old-rev").expect("write old");
    fs::write(work.join("pic.png"), b"not-sent-pic").expect("write pic");

    let doc1 = make_doc(
        1,
        vec![sent_file_embed("old.txt", other_file_kind())],
        vec![AssetRef::new("old.txt")],
    );
    let doc2 = make_doc(
        2,
        vec![sent_file_embed("pic.png", EmbedKind::Image)],
        Vec::new(), // markdown picture, not in agent_sent_files
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![doc1, doc2]);
    let reg = make_reg(Some(work));
    let now = Instant::now();

    // Not subscribed -> NOT_ALLOWED.
    let mut unsub_req = request_msg(epoch, 1, 10, 0, 10, 1024);
    unsub_req.subscriber_id = 999;
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &unsub_req, now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotAllowed as i32);

    // Wrong epoch -> NOT_FOUND.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch ^ 1, 1, 10, 0, 11, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotFound as i32);

    // Unknown revision -> NOT_FOUND.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 99, 10, 0, 12, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotFound as i32);

    // Revision still in history (rev 1) -> served!
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 13, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(c.data, b"old-rev");

    // Unknown block -> NOT_FOUND.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 2, 999, 0, 14, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotFound as i32);

    // Embed index out of range -> NOT_FOUND.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 2, 10, 1, 15, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotFound as i32);

    // Embed not in agent_sent_files (markdown picture) -> NOT_A_SENT_FILE.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 2, 10, 0, 16, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotASentFile as i32);
}

#[test]
fn sync_conversation_file_refuse_list_names_the_group_of_a_canonical_path() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).expect("home");
    let canon_home = fs::canonicalize(&home).expect("canonical home");

    let group = |rel: &str, home_dir: Option<&Path>| refused_canonical_path_group(&canon_home.join(rel), home_dir);
    assert_eq!(group(".ssh/id_test", Some(&home)), Some("keys"));
    assert_eq!(
        group(".cache/horizon/uploads/a.bin", Some(&home)),
        Some("horizon_state")
    );
    assert_eq!(
        group(".horizon-panel-files/panel-1/a.bin", Some(&home)),
        Some("horizon_state")
    );
    assert_eq!(group("work/a.bin", Some(&home)), None);
    assert_eq!(group(".notes/id_test", Some(&home)), None);
    // A path outside the home folder is not in the scope of the list.
    assert_eq!(
        refused_canonical_path_group(Path::new("/srv/out/a.bin"), Some(&home)),
        None
    );
}

#[test]
fn sync_conversation_file_refusals_filesystem_refuse_list_owner_and_sizes() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("work");
    let ssh_dir = home.join(".ssh");
    let folder = work.join("sub");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&ssh_dir).expect("ssh");
    fs::create_dir_all(&folder).expect("sub");
    let notes_dir = home.join(".notes");
    fs::create_dir_all(&notes_dir).expect("notes");

    fs::write(ssh_dir.join("id_test"), b"secret-key").expect("write ssh");
    fs::write(notes_dir.join("id_test"), b"plain-note").expect("write note");
    fs::write(work.join("empty.txt"), b"").expect("write empty");
    fs::write(work.join("medium.bin"), vec![0xAA; 200]).expect("write medium");
    let huge_path = work.join("huge.bin");
    let huge_file = File::create(&huge_path).expect("create huge");
    huge_file
        .set_len(MAX_CONVERSATION_FILE_BYTES + 4096)
        .expect("set_len sparse");

    #[cfg(unix)]
    std::os::unix::fs::symlink("../.ssh/id_test", work.join("link_to_ssh")).expect("symlink");

    let assets = [
        "missing.txt",
        "work/sub",
        "work/link_to_ssh",
        ".ssh/id_test",
        "work/empty.txt",
        "work/medium.bin",
        "work/huge.bin",
        ".notes/id_test",
    ];
    let embeds: Vec<Embed> = assets.iter().map(|a| sent_file_embed(a, other_file_kind())).collect();
    let sent: Vec<AssetRef> = assets.iter().map(|a| AssetRef::new(*a)).collect();
    let doc = make_doc(1, embeds, sent);

    // Launch cwd = home so relative symlink work/link_to_ssh -> ../.ssh/id_test stays inside cwd
    // and is specifically caught by the canonical-path refuse-list check.
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![doc.clone()]);
    let reg = make_reg(Some(home.clone()));
    let now = Instant::now();

    // Missing file -> NOT_FOUND, with no data and no size.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 20, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::NotFound as i32);
    assert!(c.data.is_empty());
    assert_eq!(c.total_size, 0);
    assert!(c.last);

    // Folder -> REFUSED.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 1, 21, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Refused as i32);

    // Symlink to file below refuse list -> REFUSED.
    #[cfg(unix)]
    {
        let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 2, 22, 1024), now);
        assert_eq!(c.outcome, ConversationFileOutcome::Refused as i32);
    }

    // File below refuse list named directly -> REFUSED.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 3, 23, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Refused as i32);

    // Control: the same file name in a hidden folder that the refuse list does not name -> OK.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 7, 28, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(c.data, b"plain-note");
    assert!(c.last);

    // Empty file -> OK as one frame with no bytes, and no transfer stays open.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 4, 24, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!((c.seq, c.last, c.total_size), (0, true, 0));
    assert!(c.data.is_empty());
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // File above request max_bytes -> TOO_LARGE with real size.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 5, 25, 100), now);
    assert_eq!(c.outcome, ConversationFileOutcome::TooLarge as i32);
    assert_eq!(c.total_size, 200);

    // File above hard limit -> TOO_LARGE with total_size clamped to MAX_CONVERSATION_FILE_BYTES + 1.
    let c = submit_and_wait_first_chunk(
        &mut publisher,
        &reg,
        &request_msg(epoch, 1, 10, 6, 26, MAX_CONVERSATION_FILE_BYTES),
        now,
    );
    assert_eq!(c.outcome, ConversationFileOutcome::TooLarge as i32);
    assert_eq!(c.total_size, MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES);

    // Owner check: comparison function and real file with mismatched expected_uid -> REFUSED.
    assert!(uid_matches(1000, 1000));
    assert!(!uid_matches(1000, 1001));
    let other_uid = ConversationFilePolicy::from_env().expected_uid.wrapping_add(1);
    publisher.set_file_policy_for_test(
        ConversationFilePolicy::from_env()
            .with_home_dir(Some(home))
            .with_expected_uid(other_uid),
    );
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 5, 27, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Refused as i32);
}

#[test]
fn sync_conversation_file_serves_the_own_upload_and_refuses_other_horizon_state() {
    use std::os::unix::fs::DirBuilderExt as _;

    use crate::conversation_assets::PanelUploadScope;
    use crate::sync::panel_upload::{node_folder, panel_folder, upload_root};

    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("work");
    fs::create_dir_all(&work).expect("work");
    let uploads = upload_root(&home, None);
    let name = "11111111-1111-4111-8111-111111111111.png";
    let node = uploads.join(node_folder(NODE).expect("node"));
    let files = [
        (node.join(panel_folder(NODE, PANEL).expect("panel")), b"own".as_slice()),
        (
            node.join(panel_folder(NODE, "panel-2").expect("other panel")),
            b"other".as_slice(),
        ),
        (home.join(".cache/horizon/other"), b"state".as_slice()),
    ];
    let mut assets = Vec::new();
    for (folder, data) in &files {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)
            .expect("folder");
        fs::write(folder.join(name), data).expect("write");
        assets.push(folder.join(name).display().to_string());
    }
    let embeds = assets.iter().map(|a| sent_file_embed(a, other_file_kind())).collect();
    let sent = assets.iter().map(|a| AssetRef::new(a.as_str())).collect();
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![make_doc(1, embeds, sent)]);
    let mut reg = make_reg(Some(work));
    let scope = PanelUploadScope::new(Some(uploads), Some(home.clone()), NODE, PANEL);
    reg.conversation_assets = reg.conversation_assets.with_panel_upload(scope);
    let now = Instant::now();

    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 40, 1024), now);
    assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(c.data, b"own");
    for (index, request_id) in [(1, 41), (2, 42)] {
        let c = submit_and_wait_first_chunk(
            &mut publisher,
            &reg,
            &request_msg(epoch, 1, 10, index, request_id, 1024),
            now,
        );
        assert_eq!(c.outcome, ConversationFileOutcome::Refused as i32, "embed {index}");
        assert!(c.data.is_empty());
    }
}

#[test]
fn sync_conversation_file_serves_the_kept_copy_of_a_moved_picture() {
    use std::collections::HashMap;

    use crate::agent_work::AgentSentPicture;
    use crate::conversation_assets::{PanelUploadScope, SentPictureKeeper};
    use crate::sync::PanelFilePolicy;

    let tmp = TempDir::new().expect("tempdir");
    let home = fs::canonicalize(tmp.path()).expect("canonical").join("home");
    let (work, task) = (home.join("tide-pool"), home.join("reef-wt/task"));
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&task).expect("task");
    let path = task.join("chart.png");
    image::RgbaImage::new(8, 6).save(&path).expect("picture");
    let original = fs::read(&path).expect("original");

    let sent = AgentSentPicture {
        call: "call-1".to_owned(),
        path: path.clone(),
    };
    SentPictureKeeper::for_home(Some(&home)).pass(&HashMap::from([(PANEL.to_owned(), Arc::new(vec![sent]))]));
    fs::rename(&task, home.join("archive")).expect("move");

    let name = path.display().to_string();
    let policy = PanelFilePolicy::new(Some(home.clone()), None);
    for (panel, outcome) in [
        ("panel-2", ConversationFileOutcome::NotFound),
        (PANEL, ConversationFileOutcome::Ok),
    ] {
        let doc = make_doc(
            1,
            vec![sent_file_embed(&name, EmbedKind::Image)],
            vec![AssetRef::new(name.as_str())],
        );
        let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![doc]);
        let mut reg = make_reg(Some(work.clone()));
        let scope = PanelUploadScope::from_policy(&policy, NODE, panel);
        reg.conversation_assets = reg.conversation_assets.with_panel_upload(scope);
        let request = request_msg(epoch, 1, 10, 0, 43, 64 * 1024);
        let chunk = submit_and_wait_first_chunk(&mut publisher, &reg, &request, Instant::now());
        assert_eq!(chunk.outcome, outcome as i32, "{panel}");
        let expected = if panel == PANEL { original.as_slice() } else { &[] };
        assert_eq!(chunk.data, expected, "{panel}");
    }
}

#[test]
fn sync_conversation_file_idle_and_total_timeouts_end_transfer() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    fs::write(work.join("stream.bin"), vec![0x55; 300]).expect("write");

    let doc = make_doc(
        1,
        vec![sent_file_embed("stream.bin", other_file_kind())],
        vec![AssetRef::new("stream.bin")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc]);
    let reg = make_reg(Some(work.clone()));
    let t0 = Instant::now();

    // Idle timeout (30 s) ends the transfer with TIMED_OUT and closes the handle.
    let _ = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 2, 1024), t0);
    assert_eq!(publisher.active_file_transfer_count(), 1);
    let expired = publisher.poll_file_transfers_for_test(t0 + CONVERSATION_FILE_IDLE_TIMEOUT);
    assert_eq!(expired.len(), 1);
    assert!(matches!(
        &expired[0],
        EnvelopePayload::ConversationFileChunk(ch)
            if ch.outcome == ConversationFileOutcome::TimedOut as i32 && ch.last
    ));
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Total lifetime limit (30 min) ends the transfer even with steady activity inside idle timeout.
    fs::write(work.join("long.bin"), vec![0x66; 10_000]).expect("write long");
    let long_doc = make_doc(
        1,
        vec![sent_file_embed("long.bin", other_file_kind())],
        vec![AssetRef::new("long.bin")],
    );
    let (mut long_pub, long_epoch) = make_publisher_with_doc(&home, 100, vec![long_doc]);
    let _ = submit_and_wait_first_chunk(&mut long_pub, &reg, &request_msg(long_epoch, 1, 10, 0, 3, 20_000), t0);
    let mut seq = 0u32;
    let mut now = t0;
    while now + Duration::from_secs(25) < t0 + CONVERSATION_FILE_TOTAL_TIMEOUT {
        now += Duration::from_secs(25);
        let ack = ConversationFileChunkAck {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            request_id: 3,
            subscriber_id: SUB,
            seq,
        };
        let Some(EnvelopePayload::ConversationFileChunk(ch)) = long_pub.handle_file_chunk_ack(NODE, &ack, now) else {
            panic!("expected chunk for seq {seq}");
        };
        assert_eq!(ch.outcome, ConversationFileOutcome::Ok as i32);
        seq += 1;
    }
    assert_eq!(long_pub.active_file_transfer_count(), 1);
    let expired = long_pub.poll_file_transfers_for_test(t0 + CONVERSATION_FILE_TOTAL_TIMEOUT);
    assert_eq!(expired.len(), 1);
    assert!(matches!(
        &expired[0],
        EnvelopePayload::ConversationFileChunk(ch)
            if ch.outcome == ConversationFileOutcome::TimedOut as i32 && ch.last
    ));
    assert_eq!(long_pub.active_file_transfer_count(), 0);
}

#[test]
fn sync_conversation_file_lifecycle_cancel_unsubscribe_reset_epoch_and_rate_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    fs::write(work.join("stream.bin"), vec![0x55; 300]).expect("write");

    let doc = make_doc(
        1,
        vec![sent_file_embed("stream.bin", other_file_kind())],
        vec![AssetRef::new("stream.bin")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc.clone()]);
    let reg = make_reg(Some(work));
    let t0 = Instant::now();

    // Cancel closes the handle.
    let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 1, 1024), t0);
    assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32);
    assert_eq!(publisher.active_file_transfer_count(), 1);
    publisher.handle_file_cancel(
        NODE,
        &ConversationFileCancel {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            request_id: 1,
            subscriber_id: SUB,
        },
    );
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Unsubscribe closes the handle.
    let _ = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 4, 1024), t0);
    assert_eq!(publisher.active_file_transfer_count(), 1);
    publisher.handle_unsubscribe(
        NODE,
        &ConversationUnsubscribe {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            subscriber_id: SUB,
        },
    );
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Re-register panel for session end (reset), panel close, epoch change, and 9th transfer rate limit.
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc.clone()]);
    let _ = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 5, 1024), t0);
    assert_eq!(publisher.active_file_transfer_count(), 1);
    publisher.reset();
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Panel close (prune_missing) closes the handle.
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc.clone()]);
    let _ = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 6, 1024), t0);
    let _ = publisher.prune_missing(NODE, &HashSet::new());
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Epoch change closes the handle on step.
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc.clone()]);
    let _ = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 7, 1024), t0);
    assert_eq!(publisher.active_file_transfer_count(), 1);
    publisher.reset_panel_chain_synthetic(PANEL);
    let wake: RepaintHook = Arc::new(|| {});
    let _ = publisher.step(NODE, &[&reg], &wake, t0 + Duration::from_secs(1));
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // Ninth concurrent transfer is RATE_LIMITED.
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc]);
    for i in 1..=(MAX_CONVERSATION_FILE_TRANSFERS as u64) {
        let c = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, i, 1024), t0);
        assert_eq!(c.outcome, ConversationFileOutcome::Ok as i32, "transfer {i}");
    }
    assert_eq!(publisher.active_file_transfer_count(), MAX_CONVERSATION_FILE_TRANSFERS);
    let ninth = submit_and_wait_first_chunk(
        &mut publisher,
        &reg,
        &request_msg(epoch, 1, 10, 0, (MAX_CONVERSATION_FILE_TRANSFERS as u64) + 1, 1024),
        t0,
    );
    assert_eq!(ninth.outcome, ConversationFileOutcome::RateLimited as i32);
    assert!(ninth.last);
}

#[test]
fn sync_conversation_file_truncation_or_growth_between_chunks_returns_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");

    // 1. Truncated between chunk 0 and chunk 1 -> REFUSED (never a last OK chunk of wrong size).
    let trunc_path = work.join("trunc.bin");
    fs::write(&trunc_path, vec![0x11; 250]).expect("write trunc");
    let doc = make_doc(
        1,
        vec![sent_file_embed("trunc.bin", other_file_kind())],
        vec![AssetRef::new("trunc.bin")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc]);
    let reg = make_reg(Some(work.clone()));
    let t0 = Instant::now();

    let c0 = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 1, 1024), t0);
    assert_eq!(c0.outcome, ConversationFileOutcome::Ok as i32);
    assert!(!c0.last);

    OpenOptions::new()
        .write(true)
        .open(&trunc_path)
        .expect("open trunc")
        .set_len(120)
        .expect("truncate");

    let ack0 = ConversationFileChunkAck {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        request_id: 1,
        subscriber_id: SUB,
        seq: 0,
    };
    let Some(EnvelopePayload::ConversationFileChunk(c1)) =
        publisher.handle_file_chunk_ack(NODE, &ack0, t0 + Duration::from_secs(1))
    else {
        panic!("expected refusal chunk on truncation");
    };
    assert_eq!(c1.outcome, ConversationFileOutcome::Refused as i32);
    assert!(c1.last);
    assert!(c1.data.is_empty());
    assert_eq!(publisher.active_file_transfer_count(), 0);

    // 2. Grown between chunk 0 and chunk 1 -> REFUSED (never a last OK chunk of wrong size).
    let grow_path = work.join("grow.bin");
    fs::write(&grow_path, vec![0x22; 200]).expect("write grow");
    let doc = make_doc(
        1,
        vec![sent_file_embed("grow.bin", other_file_kind())],
        vec![AssetRef::new("grow.bin")],
    );
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 100, vec![doc]);
    let c0 = submit_and_wait_first_chunk(&mut publisher, &reg, &request_msg(epoch, 1, 10, 0, 2, 1024), t0);
    assert_eq!(c0.outcome, ConversationFileOutcome::Ok as i32);
    assert!(!c0.last);

    let mut f = OpenOptions::new().append(true).open(&grow_path).expect("open grow");
    f.write_all(b"extra-bytes").expect("append");
    drop(f);

    let ack0 = ConversationFileChunkAck { request_id: 2, ..ack0 };
    let Some(EnvelopePayload::ConversationFileChunk(c1)) =
        publisher.handle_file_chunk_ack(NODE, &ack0, t0 + Duration::from_secs(1))
    else {
        panic!("expected refusal chunk on growth");
    };
    assert_eq!(c1.outcome, ConversationFileOutcome::Refused as i32);
    assert!(c1.last);
    assert!(c1.data.is_empty());
    assert_eq!(publisher.active_file_transfer_count(), 0);
}

/// One subscribed panel whose newest document sends `report.txt`, with a request that the home accepts.
pub(crate) struct SentFileFixture {
    pub(crate) publisher: ConversationPublisher,
    pub(crate) registration: SyncPanelRegistration,
    pub(crate) request: ConversationFileRequest,
    pub(crate) contents: &'static [u8],
    _home: TempDir,
}

pub(crate) fn sent_file_fixture() -> SentFileFixture {
    const CONTENTS: &[u8] = b"data";
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path().join("home");
    let work = home.join("tide-pool");
    fs::create_dir_all(&work).expect("work");
    fs::write(work.join("report.txt"), CONTENTS).expect("write");

    let doc = make_doc(
        1,
        vec![sent_file_embed("report.txt", other_file_kind())],
        vec![AssetRef::new("report.txt")],
    );
    let registration = make_reg(Some(work));
    let (mut publisher, epoch) = make_publisher_with_doc(&home, 1024, vec![doc]);
    // A publisher step starts a new stream when the terminal of a panel changes, which ends its transfers.
    if let (Some(state), Some(terminal)) = (publisher.panels.get_mut(PANEL), &registration.terminal) {
        state.term_id = terminal.output_wake.instance_id();
    }
    SentFileFixture {
        publisher,
        registration,
        request: request_msg(epoch, 1, 10, 0, 1, 1024),
        contents: CONTENTS,
        _home: tmp,
    }
}

#[test]
fn sync_conversation_file_home_sends_no_chunk_without_a_request() {
    let mut fixture = sent_file_fixture();
    let wake: RepaintHook = Arc::new(|| {});
    let (out, _) = fixture
        .publisher
        .step(NODE, &[&fixture.registration], &wake, Instant::now());
    assert!(
        !out.iter()
            .any(|p| matches!(p, EnvelopePayload::ConversationFileChunk(_))),
        "home must never emit ConversationFileChunk without a request"
    );
    assert_eq!(fixture.publisher.pending_file_open_count(), 0);
}
