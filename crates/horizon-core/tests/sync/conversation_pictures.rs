//! End-to-end integration tests for `conversation-pictures-v1` over the in-process hub transport.

use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    ConversationPictureFetchRequest, ConversationPictureResult, PanelFilePolicy, PanelUploadFile,
    RemoteConversationStatus, SyncDeviceRole, SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration,
    SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Terminal, TerminalSpawnOptions};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, CONVERSATION_PICTURE_MAX_SIDE,
    ConversationPictureFormat, ConversationPictureOutcome, find_block_embed_by_index, find_embed_index_in_block,
};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use tempfile::tempdir;

fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: [u8; 4]) {
    let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(rgba)));
    let mut bytes = Cursor::new(Vec::new());
    img.write_to(&mut bytes, ImageFormat::Png).expect("encode png");
    std::fs::write(path, bytes.into_inner()).expect("write png");
}

fn wait_until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(val) = check() {
            return val;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for condition");
}

fn spawn_terminal_with_claude_picture(cwd: &std::path::Path, rel_path: &str) -> Terminal {
    let script = format!(
        "printf '❯ show the chart\\r\\n\\r\\n● Here is the chart:\\r\\n› [image] {rel_path} (12 KB)\\r\\n'; sleep 30"
    );
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: Some(cwd.to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 4_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn terminal")
}

#[test]
fn sync_conversation_pictures_end_to_end_home_to_away_and_capability_fallback() {
    let dir = tempdir().expect("dir");
    let work_dir = dir.path().join("work");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let pic_path = work_dir.join("chart.png");
    write_png(&pic_path, 2_000, 1_000, [40, 150, 220, 255]);

    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let ws_url = format!("ws://{}/sync", hub.local_addr());

    let home_tok = hub.with_store(|s| {
        s.issue_device("home-1", "Home", SyncDeviceRole::Full, "node-1", unix_now_ms())
            .expect("issue home")
            .bearer_token
            .to_string()
    });
    let away_tok = hub.with_store(|s| {
        s.issue_device("away-1", "Away", SyncDeviceRole::ViewAndApprove, "", unix_now_ms())
            .expect("issue away")
            .bearer_token
            .to_string()
    });

    let mut term = spawn_terminal_with_claude_picture(&work_dir, "chart.png");
    let handle = term.sync_handle();
    wait_until(Duration::from_secs(5), || {
        let _ = term.process_events();
        handle.contains_output_text("chart.png").then_some(())
    });

    let mut pub_cfg = SyncPublisherConfig::new(&ws_url, &home_tok, "home-1", "node-1", "Home");
    pub_cfg.poll_interval = Duration::from_millis(15);
    pub_cfg.enable_conversation_sync = true;
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");

    let mut reg = SyncPanelRegistration::new(
        "panel-1",
        "ws-1",
        "Claude",
        SyncPanelKind::Claude,
        Some(term.sync_handle()),
    );
    reg.conversation_assets =
        horizon_core::conversation_assets::PanelConversationAssetSource::local(Some(work_dir.clone()), Vec::new());
    let catalog = SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "node-1".into(),
            workspace_id: "ws-1".into(),
            name: "Work".into(),
            cwd: work_dir.to_string_lossy().into_owned(),
            ..SyncWorkspaceSummary::default()
        }],
        panels: vec![reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    };
    publisher.set_catalog(catalog);

    let mut sub_cfg = SyncSubscriberConfig::new(
        &ws_url,
        SyncSubscriberAuth::bearer(&away_tok),
        dir.path().join("away-cache.sqlite"),
        "away-1",
        "Away",
        SyncDeviceRole::ViewAndApprove,
    );
    sub_cfg.poll_interval = Duration::from_millis(15);
    sub_cfg.enable_conversation_sync = true;
    let subscriber = SyncSubscriber::start(sub_cfg).expect("start subscriber");

    wait_until(Duration::from_secs(5), || {
        subscriber.hub_supports_conversation_pictures().then_some(())
    });
    subscriber.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
    }]);

    // Wait for the synchronized ConversationDocument WITH probed original pixel dimensions (2000x1000).
    let (stream_epoch, revision, block_id, embed_index) = wait_until(Duration::from_secs(10), || {
        let snap = subscriber.remote_conversation("node-1", "panel-1")?;
        let RemoteConversationStatus::Document(doc) = snap.status else {
            return None;
        };
        for block in &doc.blocks {
            if let Some(idx) = find_embed_index_in_block(block, &horizon_conversation::AssetRef::new("chart.png"))
                && let Some(embed) = find_block_embed_by_index(block, idx)
                && embed.width == 2_000
                && embed.height == 1_000
            {
                return Some((snap.stream_epoch, doc.revision, block.id.line(), idx));
            }
        }
        None
    });

    let client = subscriber.conversation_picture_client();
    assert_picture_delivery_and_miss(&client, stream_epoch, revision, block_id, embed_index);

    drop(subscriber);
    assert_capability_fallback_without_pictures(dir.path());
    drop(publisher);
}

fn assert_picture_delivery_and_miss(
    client: &horizon_core::sync::ConversationPictureClientHandle,
    stream_epoch: u64,
    revision: u64,
    block_id: u64,
    embed_index: u32,
) {
    let (tx, rx) = mpsc::channel();
    let req_id = client
        .request(
            ConversationPictureFetchRequest {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                stream_epoch,
                revision,
                block_id,
                embed_index,
                max_side: 0,
            },
            1,
            tx,
            None,
        )
        .expect("request accepted");

    let delivery = rx.recv_timeout(Duration::from_secs(10)).expect("picture delivered");
    assert_eq!(delivery.request_id, req_id);
    match delivery.result {
        ConversationPictureResult::Ready {
            original_size,
            encoded_size,
            format,
            total_bytes,
            bytes,
        } => {
            assert_eq!(original_size, [2_000, 1_000]);
            assert_eq!(encoded_size, [CONVERSATION_PICTURE_MAX_SIDE, 800]);
            assert_eq!(format, ConversationPictureFormat::Jpeg);
            assert_eq!(bytes.len(), total_bytes as usize);
            let decoded = horizon_core::picture::decode_preview(&bytes, CONVERSATION_PICTURE_MAX_SIDE)
                .expect("decode delivered picture");
            assert_eq!(decoded.size, [CONVERSATION_PICTURE_MAX_SIDE, 800]);
        }
        other @ (ConversationPictureResult::Failed(_) | ConversationPictureResult::Aborted(_)) => {
            panic!("expected Ready picture, got {other:?}")
        }
    }

    let (tx2, rx2) = mpsc::channel();
    let _ = client
        .request(
            ConversationPictureFetchRequest {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                stream_epoch,
                revision,
                block_id,
                embed_index: 5,
                max_side: 0,
            },
            2,
            tx2,
            None,
        )
        .expect("request sent");
    let miss = rx2.recv_timeout(Duration::from_secs(5)).expect("miss reply");
    assert_eq!(
        miss.result,
        ConversationPictureResult::Failed(ConversationPictureOutcome::NotFound)
    );
}

fn assert_capability_fallback_without_pictures(dir: &std::path::Path) {
    let mut legacy_hub_cfg = HubConfig::loopback_default(dir.join("old-hub.sqlite"));
    legacy_hub_cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    legacy_hub_cfg.welcome_capabilities_override = Some(vec![
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
    ]);
    let legacy_hub = start_hub(&legacy_hub_cfg).expect("start old hub");
    let legacy_away_tok = legacy_hub.with_store(|s| {
        s.issue_device("away-old", "Away", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue")
            .bearer_token
            .to_string()
    });
    let legacy_ws_url = format!("ws://{}/sync", legacy_hub.local_addr());
    let mut away_cfg = SyncSubscriberConfig::new(
        &legacy_ws_url,
        SyncSubscriberAuth::bearer(&legacy_away_tok),
        dir.join("old-away.sqlite"),
        "away-old",
        "Away",
        SyncDeviceRole::Full,
    );
    away_cfg.poll_interval = Duration::from_millis(15);
    away_cfg.enable_conversation_sync = true;
    let away_client = SyncSubscriber::start(away_cfg).expect("start old sub");
    wait_until(Duration::from_secs(5), || {
        away_client.hub_supports_conversation().then_some(())
    });
    assert!(!away_client.hub_supports_conversation_pictures());
    let (tx3, _rx3) = mpsc::channel();
    assert!(
        away_client
            .conversation_picture_client()
            .request(
                ConversationPictureFetchRequest {
                    node_id: "node-1".into(),
                    panel_id: "panel-1".into(),
                    stream_epoch: 1,
                    revision: 1,
                    block_id: 1,
                    embed_index: 0,
                    max_side: 0,
                },
                3,
                tx3,
                None,
            )
            .is_none()
    );
    drop(away_client);
}

fn spawn_terminal_accepting_quoted_person_path(cwd: &std::path::Path) -> Terminal {
    spawn_script(
        cwd,
        concat!(
            "stty -echo; printf 'READY\\r\\n'; ",
            "IFS= read -r p; ",
            "printf '\\033[2J\\033[H❯ '\\''%s'\\'' inspect this upload\\r\\n\\r\\n● Checking it now.\\r\\n' \"$p\"; ",
            "sleep 30"
        ),
    )
}

/// An agent that makes a picture in the worktree of another repository, after a `cd` in its command.
fn spawn_terminal_with_picture_in_other_worktree(cwd: &std::path::Path) -> Terminal {
    spawn_script(
        cwd,
        concat!(
            "printf '❯ make the chart READY\\r\\n\\r\\n",
            "● Bash(cd ~/repo-b-wt/task; scripts/make.sh .work/out.png)\\r\\n  ⎿  ok\\r\\n\\r\\n● Done.\\r\\n'; ",
            "sleep 30"
        ),
    )
}

fn spawn_script(cwd: &std::path::Path, script: &str) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: Some(cwd.to_path_buf()),
        rows: 40,
        cols: 240,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 4_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn interactive terminal")
}

struct AwayUploadPictureFixture {
    dir: tempfile::TempDir,
    _hub: horizon_hub::HubHandle,
    local_png: std::path::PathBuf,
    term1: Terminal,
    term2: Terminal,
    publisher: SyncPublisher,
    subscriber: SyncSubscriber,
}

fn start_away_upload_picture_fixture(spawn: fn(&std::path::Path) -> Terminal) -> AwayUploadPictureFixture {
    let dir = tempdir().expect("dir");
    let home_dir = dir.path().join("home");
    let temp_dir = dir.path().join("tmp");
    let work_dir = dir.path().join("work");
    let away_dir = dir.path().join("away");
    for d in [&home_dir, &temp_dir, &work_dir, &away_dir] {
        std::fs::create_dir_all(d).expect("mkdir");
    }
    let local_png = away_dir.join("tide-capture.png");
    write_png(&local_png, 320, 200, [48, 168, 120, 255]);

    let mut cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&cfg).expect("start hub");
    let ws_url = format!("ws://{}/sync", hub.local_addr());

    let home_tok = hub.with_store(|s| {
        s.issue_device("home-1", "Home", SyncDeviceRole::Full, "node-1", unix_now_ms())
            .expect("issue home")
            .bearer_token
            .to_string()
    });
    let away_tok = hub.with_store(|s| {
        s.issue_device("away-1", "Away", SyncDeviceRole::Full, "", unix_now_ms())
            .expect("issue away")
            .bearer_token
            .to_string()
    });

    let mut term1 = spawn(&work_dir);
    let mut term2 = spawn(&work_dir);
    let (handle1, handle2) = (term1.sync_handle(), term2.sync_handle());
    wait_until(Duration::from_secs(5), || {
        let _ = term1.process_events();
        let _ = term2.process_events();
        (handle1.contains_output_text("READY") && handle2.contains_output_text("READY")).then_some(())
    });

    let mut pub_cfg = SyncPublisherConfig::new(&ws_url, &home_tok, "home-1", "node-1", "Home");
    pub_cfg.poll_interval = Duration::from_millis(15);
    pub_cfg.enable_conversation_sync = true;
    pub_cfg.allow_panel_file_fetch = true;
    pub_cfg.panel_file_policy = Some(PanelFilePolicy::new(Some(home_dir), Some(temp_dir)));
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");

    let make_reg = |panel_id: &str, name: &str, handle| {
        let mut reg = SyncPanelRegistration::new(panel_id, "ws-1", name, SyncPanelKind::Claude, Some(handle));
        reg.file_working_dir = Some(work_dir.clone());
        // Deliberately leave `attached_files` empty and `panel_upload` unset so the
        // publisher derives each panel's own upload scope from its `PanelFilePolicy`.
        reg.conversation_assets =
            horizon_core::conversation_assets::PanelConversationAssetSource::local(Some(work_dir.clone()), Vec::new());
        reg
    };
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            node_id: "node-1".into(),
            workspace_id: "ws-1".into(),
            name: "tide-pool".into(),
            cwd: work_dir.to_string_lossy().into_owned(),
            ..SyncWorkspaceSummary::default()
        }],
        panels: vec![
            make_reg("panel-1", "Claude 1", term1.sync_handle()),
            make_reg("panel-2", "Claude 2", term2.sync_handle()),
        ],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });

    let mut sub_cfg = SyncSubscriberConfig::new(
        &ws_url,
        SyncSubscriberAuth::bearer(&away_tok),
        dir.path().join("away-cache.sqlite"),
        "away-1",
        "Away",
        SyncDeviceRole::Full,
    );
    sub_cfg.poll_interval = Duration::from_millis(15);
    sub_cfg.enable_conversation_sync = true;
    let subscriber = SyncSubscriber::start(sub_cfg).expect("start subscriber");
    wait_until(Duration::from_secs(5), || {
        let has_panels = subscriber.board_summary().is_some_and(|summary| {
            summary
                .panels
                .iter()
                .any(|p| p.node_id == "node-1" && p.panel_id == "panel-1")
                && summary
                    .panels
                    .iter()
                    .any(|p| p.node_id == "node-1" && p.panel_id == "panel-2")
        });
        (subscriber.is_online()
            && subscriber.supports_panel_file_fetch()
            && subscriber.hub_supports_conversation_pictures()
            && has_panels)
            .then_some(())
    });

    AwayUploadPictureFixture {
        dir,
        _hub: hub,
        local_png,
        term1,
        term2,
        publisher,
        subscriber,
    }
}

fn wait_for_person_embed(
    subscriber: &SyncSubscriber,
    term: &mut Terminal,
    panel_id: &str,
    asset: &horizon_conversation::AssetRef,
    expected_stamp: Option<(u32, u32)>,
) -> (u64, u64, u64, u32) {
    wait_until(Duration::from_secs(10), || {
        let _ = term.process_events();
        let snap = subscriber.remote_conversation("node-1", panel_id)?;
        let RemoteConversationStatus::Document(doc) = snap.status else {
            return None;
        };
        for block in &doc.blocks {
            if matches!(block.body, horizon_conversation::BlockBody::Person(_))
                && let Some(idx) = find_embed_index_in_block(block, asset)
                && let Some(embed) = find_block_embed_by_index(block, idx)
            {
                if let Some((w, h)) = expected_stamp {
                    if embed.width != w || embed.height != h {
                        continue;
                    }
                } else {
                    assert_eq!((embed.width, embed.height), (0, 0), "{panel_id} must not stamp upload");
                }
                return Some((snap.stream_epoch, doc.revision, block.id.line(), idx));
            }
        }
        None
    })
}

fn fetch_conversation_picture(
    client: &horizon_core::sync::ConversationPictureClientHandle,
    panel_id: &str,
    coords: (u64, u64, u64, u32),
    priority: u64,
) -> ConversationPictureResult {
    let (stream_epoch, revision, block_id, embed_index) = coords;
    let (tx, rx) = mpsc::channel();
    let _ = client
        .request(
            ConversationPictureFetchRequest {
                node_id: "node-1".into(),
                panel_id: panel_id.into(),
                stream_epoch,
                revision,
                block_id,
                embed_index,
                max_side: 0,
            },
            priority,
            tx,
            None,
        )
        .expect("request picture");
    rx.recv_timeout(Duration::from_secs(10)).expect("picture reply").result
}

#[test]
fn sync_conversation_pictures_away_uploaded_quoted_person_message_serves_own_and_refuses_other_panel() {
    let mut fx = start_away_upload_picture_fixture(spawn_terminal_accepting_quoted_person_path);

    // Upload a synthetic PNG from the away device to panel-1's private upload folder.
    let upload_file = PanelUploadFile::open(&fx.local_png, true).expect("open synthetic png");
    let upload = fx
        .subscriber
        .upload_panel_file("node-1", "panel-1", upload_file)
        .expect("start upload");
    let saved_path = upload.recv_timeout(Duration::from_secs(5)).expect("upload saved path");
    assert!(
        std::path::Path::new(&saved_path).is_file(),
        "uploaded file must exist on home: {saved_path}"
    );

    // Emit the quoted person message form produced by an away device composer on both panels.
    let input_line = format!("{saved_path}\n");
    fx.term1.write_input(input_line.as_bytes());
    fx.term2.write_input(input_line.as_bytes());
    let (handle1, handle2) = (fx.term1.sync_handle(), fx.term2.sync_handle());
    wait_until(Duration::from_secs(5), || {
        let _ = fx.term1.process_events();
        let _ = fx.term2.process_events();
        (handle1.contains_output_text(&saved_path) && handle2.contains_output_text(&saved_path)).then_some(())
    });

    fx.subscriber.set_conversation_subscriptions(vec![
        SyncPanelRef {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
        },
        SyncPanelRef {
            node_id: "node-1".into(),
            panel_id: "panel-2".into(),
        },
    ]);

    let asset = horizon_conversation::AssetRef::new(saved_path);
    let client = fx.subscriber.conversation_picture_client();

    // Panel 1 must parse the quoted person embed, stamp its 320x200 original dimensions, and serve it.
    let coords1 = wait_for_person_embed(&fx.subscriber, &mut fx.term1, "panel-1", &asset, Some((320, 200)));
    match fetch_conversation_picture(&client, "panel-1", coords1, 1) {
        ConversationPictureResult::Ready {
            original_size,
            encoded_size,
            bytes,
            ..
        } => {
            assert_eq!(original_size, [320, 200]);
            assert_eq!(encoded_size, [320, 200]);
            let decoded = horizon_core::picture::decode_preview(&bytes, CONVERSATION_PICTURE_MAX_SIDE)
                .expect("decode delivered upload");
            assert_eq!(decoded.size, [320, 200]);
        }
        other @ (ConversationPictureResult::Failed(_) | ConversationPictureResult::Aborted(_)) => {
            panic!("expected Ready for own upload on panel-1, got {other:?}")
        }
    }

    // Panel 2 references panel-1's uploaded path in its own document and must be refused with NotAllowed.
    let coords2 = wait_for_person_embed(&fx.subscriber, &mut fx.term2, "panel-2", &asset, None);
    assert_eq!(
        fetch_conversation_picture(&client, "panel-2", coords2, 2),
        ConversationPictureResult::Failed(ConversationPictureOutcome::NotAllowed)
    );

    assert!(fx.subscriber.shutdown(Duration::from_secs(2)));
    assert!(fx.publisher.shutdown(Duration::from_secs(2)));
}

#[test]
fn sync_conversation_picture_in_another_worktree_loads_and_opens_as_the_original() {
    let mut fx = start_away_upload_picture_fixture(spawn_terminal_with_picture_in_other_worktree);
    let work = fx.dir.path().join("home/repo-b-wt/task/.work");
    std::fs::create_dir_all(&work).expect("worktree");
    write_png(&work.join("out.png"), 320, 200, [48, 168, 120, 255]);
    write_png(&work.join("other.png"), 320, 200, [48, 168, 120, 255]);
    fx.subscriber.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
    }]);

    let path = "~/repo-b-wt/task/.work/out.png";
    assert!(
        !fx.term1.sync_handle().contains_output_text(path),
        "only the document has the joined path"
    );
    let asset = horizon_conversation::AssetRef::new(path);
    let coords = wait_until(Duration::from_secs(10), || {
        let _ = fx.term1.process_events();
        let snap = fx.subscriber.remote_conversation("node-1", "panel-1")?;
        let RemoteConversationStatus::Document(doc) = snap.status else {
            return None;
        };
        doc.blocks.iter().find_map(|block| {
            let index = find_embed_index_in_block(block, &asset)?;
            Some((snap.stream_epoch, doc.revision, block.id.line(), index))
        })
    });
    let client = fx.subscriber.conversation_picture_client();
    match fetch_conversation_picture(&client, "panel-1", coords, 1) {
        ConversationPictureResult::Ready { original_size, .. } => assert_eq!(original_size, [320, 200]),
        other @ (ConversationPictureResult::Failed(_) | ConversationPictureResult::Aborted(_)) => {
            panic!("expected Ready, got {other:?}")
        }
    }

    let fetch = |path: &str| {
        let handle = fx
            .subscriber
            .request_panel_file("node-1", "panel-1", path)
            .expect("request original");
        wait_until(Duration::from_secs(10), || handle.try_recv())
    };
    let original = fetch(path).expect("the original opens");
    assert_eq!(original.bytes, std::fs::read(work.join("out.png")).expect("picture"));
    assert_eq!(
        fetch("~/repo-b-wt/task/.work/other.png").expect_err("the panel never named this file"),
        horizon_core::sync::PanelFileFetchError::Refused
    );

    assert!(fx.subscriber.shutdown(Duration::from_secs(2)));
    assert!(fx.publisher.shutdown(Duration::from_secs(2)));
}
