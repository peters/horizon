use crate::{Board, CanvasViewState, PanelKind, RuntimeState, WindowConfig};

#[test]
fn feature_disabled_board_roundtrip_preserves_opaque_clouds_and_empty_workspaces() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("must-not-spawn");
    let opaque = serde_json::json!([
        {"issue": 1, "workspace": "cloud-space", "panels": ["cloud-member"], "remote": {"id": "worker-id", "revision": "pinned", "future_state": {"preserve": true}}, "unknown_field": [1,2,3]},
        {"issue": 2, "workspace": "empty-cloud-space", "panels": [], "remote": {"id": "empty-worker"}}
    ]);
    let mut state: RuntimeState = serde_json::from_value(serde_json::json!({
        "cloud_groups": opaque,
        "workspaces": [
            {"local_id": "cloud-space", "name": "Cloud", "panels": [{"local_id": "cloud-member", "name": "Remote session", "kind": PanelKind::Shell, "command": "/bin/sh", "args": ["-c", "touch \"$1\"", "fixture", marker]}]},
            {"local_id": "empty-cloud-space", "name": "Empty cloud", "panels": []}
        ]
    })).unwrap();
    for _ in 0..2 {
        let mut board = Board::from_runtime_state(&state).unwrap();
        board.remove_empty_workspaces();
        assert_eq!(board.workspaces.len(), 2);
        assert_eq!(board.panels.len(), 1);
        assert!(board.restart_panel(board.panels[0].id).is_err());
        let placeholder = board.panels[0].terminal().unwrap().last_lines_text(30);
        assert!(placeholder.contains("Cloud workspaces are retired in Horizon."));
        assert!(placeholder.contains("Remote processes continue independently on the worker."));
        assert!(placeholder.contains("You can close this panel."));
        assert!(
            !marker.exists(),
            "feature-disabled restore must not launch a cloud command"
        );
        state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
        let value = serde_json::to_value(&state).unwrap();
        assert_eq!(value["cloud_groups"], opaque);
        assert_eq!(value["workspaces"][0]["panels"][0]["local_id"], "cloud-member");
        state = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    }
}

#[test]
fn legacy_no_cloud_state_writes_a_compatible_empty_array() {
    let state: RuntimeState = serde_json::from_str("{}").unwrap();
    assert_eq!(
        serde_json::to_value(state).unwrap()["cloud_groups"],
        serde_json::json!([])
    );
}

#[test]
fn disabled_cloud_membership_survives_remove_and_move_requests() {
    let state: RuntimeState = serde_json::from_value(serde_json::json!({
        "cloud_groups": [{"workspace":"cloud", "panels":["member"], "remote":{}}],
        "workspaces":[
            {"local_id":"cloud", "panels":[{"local_id":"member", "kind":PanelKind::Shell}]},
            {"local_id":"local", "panels":[{"local_id":"ordinary", "kind":PanelKind::Shell, "command":"/bin/true"}]}
        ]
    }))
    .unwrap();
    let mut board = Board::from_runtime_state(&state).unwrap();
    let cloud = board.workspace_id_by_local_id("cloud").unwrap();
    let local = board.workspace_id_by_local_id("local").unwrap();
    let member = board.panels.iter().find(|p| p.local_id == "member").unwrap().id;
    let ordinary = board.panels.iter().find(|p| p.local_id == "ordinary").unwrap().id;
    board.remove_workspace(cloud);
    assert!(board.workspace(cloud).is_some());
    board.assign_panel_to_workspace(member, local);
    board.assign_panel_to_workspace(ordinary, cloud);
    assert_eq!(board.panel(member).unwrap().workspace_id, cloud);
    assert_eq!(board.panel(ordinary).unwrap().workspace_id, local);
    board.remove_workspace(local);
    assert!(board.workspace(local).is_some(), "only a cloud destination remains");
    let next = board.create_workspace("Other local");
    board.assign_panel_to_workspace(ordinary, next);
    assert_eq!(board.panel(ordinary).unwrap().workspace_id, next);
    board.assign_panel_to_workspace(ordinary, local);
    board.remove_workspace(local);
    assert!(board.workspace(local).is_none());
    assert_eq!(board.panel(ordinary).unwrap().workspace_id, next);
    board.active_workspace = Some(cloud);
    assert_eq!(board.ensure_local_workspace("Fallback"), next);
}

#[test]
fn retired_cloud_workspaces_can_be_removed_and_stay_gone_across_restart() {
    let state: RuntimeState = serde_json::from_value(serde_json::json!({
        "cloud_groups": [
            {"workspace": "cloud-with-panel", "panels": ["member"], "remote": {"id": "w1"}},
            {"workspace": "empty-cloud", "panels": [], "remote": {"id": "w2"}}
        ],
        "workspaces": [
            {"local_id": "cloud-with-panel", "name": "Cloud 1", "panels": [{"local_id": "member", "kind": PanelKind::Shell}]},
            {"local_id": "empty-cloud", "name": "Cloud 2", "panels": []},
            {"local_id": "local", "name": "Local", "panels": [{"local_id": "ordinary", "kind": PanelKind::Shell, "command": "/bin/true"}]}
        ]
    }))
    .unwrap();
    let mut board = Board::from_runtime_state(&state).unwrap();
    let cloud_with_panel = board.workspace_id_by_local_id("cloud-with-panel").unwrap();
    let empty_cloud = board.workspace_id_by_local_id("empty-cloud").unwrap();
    let local = board.workspace_id_by_local_id("local").unwrap();
    let member = board.panels.iter().find(|p| p.local_id == "member").unwrap().id;

    // An already-empty legacy cloud workspace can be removed immediately.
    assert!(board.can_remove_empty_workspace(empty_cloud));
    assert!(board.remove_empty_workspace(empty_cloud));
    assert!(board.workspace(empty_cloud).is_none());

    // Closing the inert cloud panel lets the workspace be removed as empty too.
    assert!(!board.can_remove_empty_workspace(cloud_with_panel));
    board.close_panel(member);
    assert!(board.can_remove_empty_workspace(cloud_with_panel));
    assert!(board.remove_empty_workspace(cloud_with_panel));
    assert!(board.workspace(cloud_with_panel).is_none());
    assert_eq!(board.workspaces.len(), 1);
    assert_eq!(board.workspaces[0].id, local);

    // Persisting and restoring keeps both retired cloud workspaces gone.
    let saved = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    let encoded = serde_json::to_value(&saved).unwrap();
    assert_eq!(encoded["cloud_groups"], serde_json::json!([]));
    let restored = Board::from_runtime_state(&saved).unwrap();
    assert_eq!(restored.workspaces.len(), 1);
    assert_eq!(restored.workspaces[0].local_id, "local");
}

#[test]
fn remove_workspace_drops_an_empty_legacy_cloud_workspace() {
    let state: RuntimeState = serde_json::from_value(serde_json::json!({
        "cloud_groups": [{"workspace": "empty-cloud", "panels": [], "remote": {"id": "w2"}}],
        "workspaces": [
            {"local_id": "empty-cloud", "name": "Empty Cloud", "panels": []},
            {"local_id": "local", "name": "Local", "panels": []}
        ]
    }))
    .unwrap();
    let mut board = Board::from_runtime_state(&state).unwrap();
    let empty_cloud = board.workspace_id_by_local_id("empty-cloud").unwrap();
    board.remove_workspace(empty_cloud);
    assert!(board.workspace(empty_cloud).is_none());
    let saved = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    assert_eq!(
        serde_json::to_value(&saved).unwrap()["cloud_groups"],
        serde_json::json!([])
    );
}
