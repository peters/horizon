use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::AssetRef;
use horizon_core::conversation_assets::{ConversationAssetRoots, PanelConversationAssetSource};
use horizon_core::sync::{
    ConversationPictureDelivery, ConversationPictureResult, RemoteConversationStatus, SyncDeviceRole, SyncHomeConfig,
    SyncHomeService, SyncNodeCatalog, SyncPanelKind, SyncPanelRef, SyncPanelRegistration, SyncSubscriber,
    SyncSubscriberAuth, SyncSubscriberConfig,
};
use horizon_core::{PanelId, Terminal, TerminalSpawnOptions};

use super::super::tests::{draw, png, settle, shows, state};
use super::super::{Failure, HOME_OFFLINE, PreviewState};
use super::{HomePicture, PicturePreviewRequest, SmallerCopy, smaller_copy_note};
use crate::app::HorizonApp;
use crate::app::sync::file_download::find_embed;
use crate::app::sync::file_upload::tests::{mirror_agent_panel, stub_subscriber};
use crate::app::test_support::test_app;

const NODE: &str = "home-dev";
const PANEL: &str = "p-agent";

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// A terminal on the home that shows an agent reply with one picture.
fn agent_terminal(folder: &Path, picture: &Path) -> Terminal {
    let script = format!(
        "printf '❯ show the chart\\r\\n\\r\\n● Here is the chart:\\r\\n› [image] {} (12 KB)\\r\\n'; sleep 60",
        picture.display()
    );
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script],
        cwd: Some(folder.to_path_buf()),
        rows: 40,
        cols: 400,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 2_000,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("terminal")
}

fn subscriber(home: &SyncHomeService, folder: &Path) -> SyncSubscriber {
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        folder.join("away.sqlite"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (cfg.poll_interval, cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    cfg.enable_conversation_sync = true;
    SyncSubscriber::start(cfg).expect("subscriber")
}

/// The picture as the click on its card names it, when the document with its size arrived.
fn arrived_picture(sub: &SyncSubscriber, asset: &AssetRef) -> Option<HomePicture> {
    let snapshot = sub.remote_conversation(NODE, PANEL)?;
    let RemoteConversationStatus::Document(doc) = &snapshot.status else {
        return None;
    };
    doc.blocks.iter().find_map(|block| {
        let (embed_index, embed) = find_embed(doc, block.id, asset)?;
        (embed.width > 0).then(|| HomePicture {
            asset: asset.clone(),
            stream_epoch: snapshot.stream_epoch,
            revision: doc.revision,
            block_id: block.id.line(),
            embed_index,
        })
    })
}

fn preview_size(app: &HorizonApp) -> [u32; 2] {
    match state(app) {
        Some(PreviewState::Ready(ready)) => ready.picture_size.expect("picture size"),
        Some(PreviewState::Failed(Failure::Other(text))) => panic!("the preview failed: {text}"),
        _ => panic!("the preview is not ready"),
    }
}

#[test]
fn sync_conversation_picture_shows_the_smaller_copy_and_then_the_original_of_a_live_home() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let folder = tmp.path().join("work");
    std::fs::create_dir_all(&folder).expect("folder");
    let picture = folder.join("chart.png");
    std::fs::write(&picture, png(2_000, 1_000)).expect("picture");

    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), NODE, "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    home_cfg.enable_conversation_sync = true;
    let mut home = SyncHomeService::start(home_cfg).expect("home");
    let mut terminal = agent_terminal(&folder, &picture);
    let handle = terminal.sync_handle();
    wait_until("the terminal shows the path", || {
        let _ = terminal.process_events();
        handle.contains_output_text(&picture.to_string_lossy()).then_some(())
    });
    let mut panel = SyncPanelRegistration::new(PANEL, "ws-1", "Agent", SyncPanelKind::Claude, Some(handle));
    panel.conversation_assets = PanelConversationAssetSource::local(Some(folder.clone()), Vec::new());
    home.set_catalog(SyncNodeCatalog {
        workspaces: Vec::new(),
        panels: vec![panel],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });

    let sub = subscriber(&home, tmp.path());
    wait_until("the home sends pictures and files", || {
        (sub.supports_panel_file_fetch() && sub.hub_supports_conversation_pictures() && home.is_online()).then_some(())
    });
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
    }]);
    let asset = AssetRef::new(picture.to_string_lossy().into_owned());
    let clicked = wait_until("the document with the picture", || arrived_picture(&sub, &asset));
    app.sync.pub_sub.1 = Some(sub);
    let mirror = mirror_agent_panel(&mut app, NODE);

    // Panel files are off on a new home: the window shows the copy of the picture card and says why.
    app.open_picture_preview(&ctx, mirror, PicturePreviewRequest::Home(clicked.clone()));
    assert!(matches!(state(&app), Some(PreviewState::Getting(_))));
    settle(&mut app, &ctx);
    assert_eq!(preview_size(&app), [1_600, 800]);
    let texts = draw(&mut app, &ctx);
    assert!(shows(&texts, "Smaller copy of a 2000 × 1000 picture."), "{texts:?}");
    assert!(shows(&texts, "sync.allow_panel_file_fetch"), "{texts:?}");

    // With panel files on, the same click shows the original.
    home.set_allow_panel_file_fetch(true);
    app.open_picture_preview(&ctx, mirror, PicturePreviewRequest::Home(clicked.clone()));
    settle(&mut app, &ctx);
    assert_eq!(preview_size(&app), [2_000, 1_000]);
    assert!(!shows(&draw(&mut app, &ctx), "Smaller copy"));

    // A picture that is not in the document gives the cause of the missing original.
    home.set_allow_panel_file_fetch(false);
    let missing = HomePicture {
        embed_index: 9,
        ..clicked
    };
    app.open_picture_preview(&ctx, mirror, PicturePreviewRequest::Home(missing));
    settle(&mut app, &ctx);
    assert!(matches!(state(&app), Some(PreviewState::Failed(_))));
    assert!(shows(&draw(&mut app, &ctx), "sync.allow_panel_file_fetch"));
    home.stop(Duration::from_secs(2));
}

fn clicked_picture() -> HomePicture {
    HomePicture {
        asset: AssetRef::new("/home/user/project/chart.png"),
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
    }
}

#[test]
fn sync_conversation_picture_of_an_offline_home_says_why_and_a_local_panel_gets_no_home_request() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    app.open_picture_preview(&ctx, PanelId(7), PicturePreviewRequest::Home(clicked_picture()));
    assert!(state(&app).is_none(), "a panel without a home has no home picture");

    app.sync.pub_sub.1 = Some(stub_subscriber(&tmp, SyncDeviceRole::Full));
    let mirror = mirror_agent_panel(&mut app, "studio");
    app.open_picture_preview(&ctx, mirror, PicturePreviewRequest::Home(clicked_picture()));
    assert!(matches!(state(&app), Some(PreviewState::Failed(Failure::Other(text))) if text == HOME_OFFLINE));
}

#[test]
fn a_local_conversation_picture_opens_with_the_folders_of_its_panel_only() {
    let (tmp, mut app) = test_app();
    let ctx = Context::default();
    let (inside, outside) = (tmp.path().join("work"), tmp.path().join("other"));
    for folder in [&inside, &outside] {
        std::fs::create_dir_all(folder).expect("folder");
        std::fs::write(folder.join("chart.png"), png(64, 32)).expect("picture");
    }
    let panel = crate::app::sync::file_open::tests::local_shell_panel(&mut app);
    let roots = ConversationAssetRoots {
        panel_cwd: Some(inside),
        max_bytes: horizon_core::conversation_assets::MAX_CONVERSATION_ASSET_BYTES,
        ..ConversationAssetRoots::default()
    };
    let mut open = |asset: &str| {
        let asset = AssetRef::new(asset);
        let roots = roots.clone();
        app.open_picture_preview(&ctx, panel, PicturePreviewRequest::Local { asset, roots });
        settle(&mut app, &ctx);
        draw(&mut app, &ctx)
    };

    // The name is relative to the folder of the panel, as the agent wrote it.
    let texts = open("chart.png");
    assert!(shows(&texts, "64 × 32"), "{texts:?}");
    let refused = open("../other/chart.png");
    assert!(!shows(&refused, "64 × 32"), "{refused:?}");
    assert!(matches!(state(&app), Some(PreviewState::Failed(_))));
}

#[test]
fn a_smaller_copy_names_its_cause_only_when_the_home_reduced_it() {
    let (tmp, _app) = test_app();
    let sub = stub_subscriber(&tmp, SyncDeviceRole::Full);
    let smaller = SmallerCopy {
        client: sub.conversation_picture_client(),
        request: super::ConversationPictureFetchRequest {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            stream_epoch: 1,
            revision: 1,
            block_id: 1,
            embed_index: 0,
            max_side: super::CONVERSATION_PICTURE_MAX_SIDE,
        },
        path: "/home/user/project/chart.png".into(),
        note: None,
    };
    let bytes = png(64, 32);
    for (original_size, expected) in [
        ([64, 32], None),
        ([640, 320], Some(smaller_copy_note([640, 320], &Failure::Refused))),
    ] {
        let (tx, reply) = channel();
        let mut fetch = smaller.fetch(Failure::Refused);
        fetch.pending = Some((9, reply));
        assert!(fetch.poll().is_none(), "the request waits");
        tx.send(ConversationPictureDelivery {
            request_id: 9,
            correlation_id: 0,
            result: ConversationPictureResult::Ready {
                original_size,
                encoded_size: [64, 32],
                format: super::SyncConversationPictureFormat::Png,
                total_bytes: u32::try_from(bytes.len()).expect("length"),
                bytes: bytes.clone(),
            },
        })
        .expect("delivery");
        let Some(Ok(arrived)) = fetch.poll() else {
            panic!("the copy did not arrive");
        };
        assert_eq!(
            (arrived.file.media_type.as_str(), arrived.file.bytes),
            ("image/png", bytes.clone())
        );
        assert_eq!(arrived.note, expected);
    }

    // A request that ends without a reply gives the cause of the missing original.
    let (tx, reply) = channel();
    let mut fetch = smaller.fetch(Failure::Other("The home is busy.".into()));
    fetch.pending = Some((9, reply));
    drop(tx);
    assert!(matches!(fetch.poll(), Some(Err(Failure::Other(text))) if text == "The home is busy."));
}
