use std::time::Duration;

use egui::Context;
use horizon_core::sync::SyncCreateWorkspaceAction;

use crate::app::test_support::test_app;

#[test]
fn sync_repo_clone_headless_home_creates_workspace_and_records_recent_folder() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let cloned_dir = tmp.path().join("cloned-parking-web");
    std::fs::create_dir_all(&cloned_dir).expect("create cloned dir");
    let recent_path = tmp.path().join("recent-folders.json");
    app.recent_folders.set_storage_path(Some(recent_path));
    app.active_session = Some(crate::app::ActiveSession {
        session_id: "headless-home".into(),
        lease: None,
        lease_answers: Vec::new(),
        lease_written: false,
        last_lease_refresh: None,
        persistent: true,
    });

    let ws_local_id = app
        .create_synced_workspace(
            &ctx,
            &SyncCreateWorkspaceAction {
                name: "Parking Web".into(),
                cwd: cloned_dir.to_string_lossy().into_owned(),
                color_idx: 3,
            },
        )
        .expect("workspace local_id");
    assert!(!ws_local_id.is_empty());

    let _ = app.step_headless_tick(&ctx);

    let ws = app
        .board
        .workspaces
        .iter()
        .find(|w| w.local_id == ws_local_id)
        .expect("created workspace on board");
    assert_eq!(ws.name, "Parking Web");
    assert_eq!(ws.color_idx, 3);
    assert_eq!(ws.cwd.as_deref(), Some(cloned_dir.as_path()));

    assert!(app.recent_folders.flush(Duration::from_secs(2)));
    let snapshot_rx = app.recent_folders.request_snapshot(None);
    let recents = snapshot_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("recent folders snapshot");
    assert!(
        recents.iter().any(|item| item.entry.path == cloned_dir),
        "cloned folder must be recorded in recent folders"
    );

    let catalog = app.next_sync_catalog().expect("published catalog");
    let published_ws = catalog
        .workspaces
        .iter()
        .find(|w| w.workspace_id == ws_local_id)
        .expect("workspace in sync catalog");
    assert_eq!(published_ws.name, "Parking Web");
    assert_eq!(published_ws.color_idx, 3);
    assert_eq!(published_ws.cwd, cloned_dir.to_string_lossy());
}
