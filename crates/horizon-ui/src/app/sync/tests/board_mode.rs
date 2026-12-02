use horizon_core::sync::SyncPanelKind;
use horizon_core::{PanelKind, RuntimeState};

use super::super::board_mode::BoardViewMode;
use super::super::*;
use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws};
use crate::app::test_support::test_app;

#[test]
fn mirror_workspace_keeps_exact_home_name_and_color_without_device_suffix() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "sync04");
    let wake = app.output_wake.clone();
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces: vec![mk_ws("rig-home", "w-alpha", "Alpha", 0, [0.0, 0.0], 4)],
        panels: vec![mk_panel(
            ("rig-home", "w-alpha", "p1"),
            "shell",
            SyncPanelKind::Shell,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        )],
    };

    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let ws_id = *app
        .sync
        .ws_map
        .get(&("rig-home".into(), "w-alpha".into()))
        .expect("mirror workspace");
    let ws = app.board.workspace(ws_id).expect("workspace");
    assert_eq!(ws.name, "Alpha", "SYNC-04: no device suffix on mirror workspace name");
    assert_eq!(ws.color_idx, 4, "SYNC-04: preserve home workspace color");
}

#[test]
fn home_vs_local_board_mode_isolates_workspaces_and_preserves_local_state() {
    use crate::test_egui::DiscardTextures;
    use egui::epaint::Shape;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    let local_panel = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                name: Some("local-dev".into()),
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".into()),
                ..horizon_core::PanelOptions::default()
            },
            local_ws,
        )
        .expect("local panel");
    app.board.focus(local_panel);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert!(app.is_workspace_visible_in_board_mode(local_ws));
    assert!(!app.sync_board_switcher_visible());

    attach_stub_subscriber(&mut app, &tmp, "sync09");
    let wake = app.output_wake.clone();
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces: vec![mk_ws("rig-home", "w-mike", "Mike", 0, [0.0, 0.0], 3)],
        panels: vec![mk_panel(
            ("rig-home", "w-mike", "p-tick"),
            "ticker",
            SyncPanelKind::Shell,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        )],
    };
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum);

    // Sync auto-switches to the home board; local workspaces stay intact but out of view.
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-home".into()));
    let mike_ws = *app
        .sync
        .ws_map
        .get(&("rig-home".into(), "w-mike".into()))
        .expect("mike ws");
    assert!(app.is_workspace_visible_in_board_mode(mike_ws));
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    assert!(app.sync_board_switcher_visible());

    // Local workspace is untouched on the board and preserved in RuntimeState (mirrors excluded).
    let saved = RuntimeState::from_board_with_detached_workspaces(
        &app.board,
        app.window_config.clone(),
        app.canvas_view,
        Vec::new(),
    );
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(saved.workspaces[0].name, "Local Notes");

    let render_sidebar_texts = |app: &mut HorizonApp| -> Vec<String> {
        let run = |app: &mut HorizonApp| {
            let input = crate::app::test_support::raw_input([1200.0, 800.0], None);
            ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
        };
        let _ = run(app);
        run(app)
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    };
    let home_texts = render_sidebar_texts(&mut app);
    assert!(home_texts.iter().any(|t| t == "Mike"));
    assert!(!home_texts.iter().any(|t| t == "Local Notes"));

    // Switching manually to Local shows ONLY local workspaces and persists across reconciles.
    app.switch_board_view_mode(&ctx, BoardViewMode::Local);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert!(app.is_workspace_visible_in_board_mode(local_ws));
    assert!(!app.is_workspace_visible_in_board_mode(mike_ws));
    assert_eq!(app.board.active_workspace, Some(local_ws));
    let local_texts = render_sidebar_texts(&mut app);
    assert!(local_texts.iter().any(|t| t == "Local Notes"));
    assert!(!local_texts.iter().any(|t| t == "Mike"));

    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum);
    assert_eq!(
        app.board_view_mode(),
        &BoardViewMode::Local,
        "manual switch to Local must persist across reconciles"
    );

    // Switching back to Home restores the remote board cleanly.
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("rig-home".into()));
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-home".into()));
    assert!(app.is_workspace_visible_in_board_mode(mike_ws));
    assert!(!app.is_workspace_visible_in_board_mode(local_ws));
    assert_eq!(app.board.active_workspace, Some(mike_ws));
}
