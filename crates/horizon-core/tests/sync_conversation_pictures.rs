//! End-to-end integration tests for `conversation-pictures-v1` over the in-process hub transport.

use std::io::Cursor;
use std::net::SocketAddr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_core::sync::{
    ConversationPictureFetchRequest, ConversationPictureResult, RemoteConversationStatus, SyncDeviceRole,
    SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration, SyncPublisher, SyncPublisherConfig,
    SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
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
