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
        machines: Vec::new(),
        agent_models: Vec::new(),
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
        machines: Vec::new(),
        agent_models: Vec::new(),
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

#[test]
fn creating_local_workspace_in_home_mode_switches_to_local_and_stays_visible() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "sync09-create-ws");
    let wake = app.output_wake.clone();
    let make_sum = |rev: u64| SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: rev,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces: vec![mk_ws("rig-home", "w-mike", "Mike", 0, [0.0, 0.0], 3)],
        panels: vec![mk_panel(
            ("rig-home", "w-mike", "p-tick"),
            "ticker",
            SyncPanelKind::Shell,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        )],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };

    let sum1 = make_sum(1);
    assert!(app.sync.reconcile(&app.template_config, &sum1, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum1.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum1);
    let mike_ws = *app
        .sync
        .ws_map
        .get(&("rig-home".into(), "w-mike".into()))
        .expect("mike ws");
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-home".into()));

    // 1. Creating a local workspace via sidebar/create_workspace_visible switches to Local and stays visible.
    let ws1 = app.create_workspace_visible(&ctx, "Scratch");
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert!(app.is_workspace_visible_in_board_mode(ws1));
    assert!(!app.is_workspace_visible_in_board_mode(mike_ws));
    assert_eq!(app.board.active_workspace, Some(ws1));

    let sum2 = make_sum(2);
    let _ = app.sync.reconcile(&app.template_config, &sum2, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum2.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum2);
    assert_eq!(
        app.board_view_mode(),
        &BoardViewMode::Local,
        "summary poll must not yank newly created local workspace back to Home"
    );
    assert_eq!(app.board.active_workspace, Some(ws1));
    assert!(app.is_workspace_visible_in_board_mode(ws1));

    // 2. Switching back to Home restores Mike, and create_workspace_at_visible switches to Local cleanly too.
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("rig-home".into()));
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-home".into()));
    assert_eq!(app.board.active_workspace, Some(mike_ws));

    let ws2 = app.create_workspace_at_visible(&ctx, "Canvas Local", [600.0, 200.0]);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert!(app.is_workspace_visible_in_board_mode(ws2));
    assert_eq!(app.board.active_workspace, Some(ws2));

    let sum3 = make_sum(3);
    let _ = app.sync.reconcile(&app.template_config, &sum3, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum3.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum3);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert_eq!(app.board.active_workspace, Some(ws2));
}

fn two_workspace_home(rev: u64, ids: [&str; 2], beta: [f32; 2]) -> SyncBoardSummary {
    SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: rev,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces: vec![
            mk_ws("rig-home", ids[0], "Alpha", 0, [0.0, 0.0], 1),
            mk_ws("rig-home", ids[1], "Beta", 1, beta, 2),
        ],
        panels: vec![
            mk_panel(
                ("rig-home", ids[0], "p-alpha"),
                "alpha",
                SyncPanelKind::Shell,
                0,
                ([20.0, 60.0], [520.0, 340.0]),
            ),
            mk_panel(
                ("rig-home", ids[1], "p-beta"),
                "beta",
                SyncPanelKind::Shell,
                0,
                ([beta[0] + 20.0, beta[1] + 60.0], [520.0, 340.0]),
            ),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

fn show_home_board(app: &mut HorizonApp, ctx: &Context, sum: &SyncBoardSummary) {
    let wake = app.output_wake.clone();
    let _ = app.sync.reconcile(&app.template_config, sum, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum.clone());
    app.sync_board_mode_after_reconcile(ctx, "dev-away", sum);
}

#[test]
fn home_board_opens_on_the_saved_view_after_a_restart() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "view-run-1");
    show_home_board(
        &mut app,
        &ctx,
        &two_workspace_home(1, ["w-alpha", "w-beta"], [6000.0, 2000.0]),
    );
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-home".into()));
    let local_view = app.sync.board_mode.local_view.expect("local view").camera;

    // The person pans to the second workspace, far from the first one.
    let canvas_rect = app.canvas_rect(&ctx);
    assert!(canvas_rect.is_positive());
    let center = canvas_rect.center();
    app.canvas_view.align_canvas_point_to_screen(
        [canvas_rect.min.x, canvas_rect.min.y],
        [6300.0, 2200.0],
        [center.x, center.y],
    );
    let beta_panel = app.sync.panels[&("rig-home".to_string(), "p-beta".to_string())].0;
    app.board.focus(beta_panel);
    app.note_canvas_viewport(&ctx);
    let views = app.board_views_for_save();
    let home = views.home("rig-home").expect("home view");
    assert_eq!(home.anchor.as_deref(), Some("w-beta"));
    assert_eq!(home.focused_panel.as_deref(), Some("p-beta"));
    assert_eq!(
        app.local_canvas_view_for_save(&views),
        local_view,
        "the raw view of the session stays the view of the local board"
    );

    // The next run: the home restarted, so its workspaces have new ids, and it moved the second one.
    let (tmp, mut app) = test_app();
    app.arm_view_restore(&RuntimeState {
        board_views: views,
        ..RuntimeState::default()
    });
    attach_stub_subscriber(&mut app, &tmp, "view-run-2");
    let moved = two_workspace_home(1, ["w-alpha-2", "w-beta-2"], [9000.0, 500.0]);
    show_home_board(&mut app, &ctx, &moved);

    let shown = app.screen_to_canvas(canvas_rect, center);
    assert!(
        (shown - egui::pos2(9300.0, 700.0)).length() < 0.5,
        "the view follows the workspace: {shown:?}"
    );
    let beta_ws = app.sync.ws_map[&("rig-home".to_string(), "w-beta-2".to_string())];
    assert_eq!(app.board.active_workspace, Some(beta_ws));
    let beta_panel = app.sync.panels[&("rig-home".to_string(), "p-beta".to_string())].0;
    assert_eq!(app.board.focused, Some(beta_panel));

    // A later snapshot does not move a view that the person changed.
    let panned = horizon_core::CanvasViewState::new([-120.0, 80.0], 0.75);
    app.canvas_view = panned;
    show_home_board(
        &mut app,
        &ctx,
        &two_workspace_home(2, ["w-alpha-2", "w-beta-2"], [9000.0, 500.0]),
    );
    assert_eq!(app.canvas_view, panned);
}

#[test]
fn home_board_without_the_saved_workspace_never_opens_on_an_empty_area() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "gone-run-1");
    show_home_board(
        &mut app,
        &ctx,
        &two_workspace_home(1, ["w-alpha", "w-beta"], [6000.0, 2000.0]),
    );
    let canvas_rect = app.canvas_rect(&ctx);
    let center = canvas_rect.center();
    app.canvas_view.align_canvas_point_to_screen(
        [canvas_rect.min.x, canvas_rect.min.y],
        [6300.0, 2200.0],
        [center.x, center.y],
    );
    app.note_canvas_viewport(&ctx);
    let views = app.board_views_for_save();

    let (tmp, mut app) = test_app();
    app.arm_view_restore(&RuntimeState {
        board_views: views,
        ..RuntimeState::default()
    });
    attach_stub_subscriber(&mut app, &tmp, "gone-run-2");
    let mut without_beta = two_workspace_home(1, ["w-alpha", "w-beta"], [6000.0, 2000.0]);
    without_beta.workspaces.truncate(1);
    without_beta.panels.truncate(1);
    show_home_board(&mut app, &ctx, &without_beta);

    let alpha_ws = app.sync.ws_map[&("rig-home".to_string(), "w-alpha".to_string())];
    assert!(app.workspace_intersects_viewport(&ctx, alpha_ws));
    let (pos, size) = app.workspace_focus_frame(alpha_ws).expect("frame");
    let shown = app.screen_to_canvas(canvas_rect, center);
    assert!(
        (shown - (pos + size * 0.5)).length() < 0.5,
        "the view fits the workspace that is left: {shown:?}"
    );
}

/// A run that saved its view on the second workspace, and a next run that
/// opened the board of the offline cache on that view.
fn app_on_the_cached_home_board(ctx: &Context, name: &str) -> (tempfile::TempDir, HorizonApp) {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, &format!("{name}-1"));
    let board = two_workspace_home(1, ["w-alpha", "w-beta"], [6000.0, 2000.0]);
    show_home_board(&mut app, ctx, &board);
    let canvas_rect = app.canvas_rect(ctx);
    let center = canvas_rect.center();
    app.canvas_view.align_canvas_point_to_screen(
        [canvas_rect.min.x, canvas_rect.min.y],
        [6300.0, 2200.0],
        [center.x, center.y],
    );
    app.note_canvas_viewport(ctx);
    let views = app.board_views_for_save();

    let (tmp, mut app) = test_app();
    app.arm_view_restore(&RuntimeState {
        board_views: views,
        ..RuntimeState::default()
    });
    attach_stub_subscriber(&mut app, &tmp, &format!("{name}-2"));
    let mut cached = board;
    cached.nodes[0].online = false;
    show_home_board(&mut app, ctx, &cached);
    let beta_ws = app.sync.ws_map[&("rig-home".to_string(), "w-beta".to_string())];
    assert!(app.workspace_intersects_viewport(ctx, beta_ws));
    (tmp, app)
}

fn home_without_beta(rev: u64) -> SyncBoardSummary {
    let mut board = two_workspace_home(rev, ["w-alpha", "w-beta"], [6000.0, 2000.0]);
    board.workspaces.truncate(1);
    board.panels.truncate(1);
    board
}

#[test]
fn live_board_without_the_cached_workspace_moves_the_view_to_a_workspace() {
    let ctx = Context::default();
    let (_tmp, mut app) = app_on_the_cached_home_board(&ctx, "late");

    // The home closed the second workspace while this device was off.
    show_home_board(&mut app, &ctx, &home_without_beta(2));

    let alpha_ws = app.sync.ws_map[&("rig-home".to_string(), "w-alpha".to_string())];
    assert!(app.workspace_intersects_viewport(&ctx, alpha_ws));
    assert_eq!(app.board.active_workspace, Some(alpha_ws));

    // The restore is done: a later board keeps the view.
    let settled = app.canvas_view;
    show_home_board(
        &mut app,
        &ctx,
        &two_workspace_home(3, ["w-alpha", "w-beta"], [900.0, 4000.0]),
    );
    assert_eq!(app.canvas_view, settled);
}

#[test]
fn a_pan_on_the_cached_board_keeps_the_view_when_the_live_board_comes() {
    let ctx = Context::default();
    let (_tmp, mut app) = app_on_the_cached_home_board(&ctx, "pan");

    let panned = horizon_core::CanvasViewState::new([-4000.0, -900.0], 0.8);
    app.canvas_view = panned;
    show_home_board(&mut app, &ctx, &home_without_beta(2));

    assert_eq!(app.canvas_view, panned);
}

fn three_workspace_home(online: bool, with_gamma: bool) -> SyncBoardSummary {
    let places = [
        ("alpha", [0.0, 0.0]),
        ("beta", [3000.0, 0.0]),
        ("gamma", [6000.0, 2000.0]),
    ];
    let kept = &places[..if with_gamma { 3 } else { 2 }];
    let mut board = two_workspace_home(1, ["w-alpha", "w-beta"], [3000.0, 0.0]);
    board.nodes[0].online = online;
    board.workspaces = (0u32..)
        .zip(kept)
        .map(|(order, (name, position))| mk_ws("rig-home", &format!("w-{name}"), name, order, *position, order))
        .collect();
    board.panels = kept
        .iter()
        .map(|(name, [x, y])| {
            mk_panel(
                ("rig-home", &format!("w-{name}"), &format!("p-{name}")),
                name,
                SyncPanelKind::Shell,
                0,
                ([x + 20.0, y + 60.0], [520.0, 340.0]),
            )
        })
        .collect();
    board
}

#[test]
fn live_board_without_the_cached_workspace_selects_the_nearest_one_not_the_first() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "nearest-1");
    show_home_board(&mut app, &ctx, &three_workspace_home(true, true));
    let canvas_rect = app.canvas_rect(&ctx);
    let center = canvas_rect.center();
    app.canvas_view.align_canvas_point_to_screen(
        [canvas_rect.min.x, canvas_rect.min.y],
        [6300.0, 2200.0],
        [center.x, center.y],
    );
    let gamma_panel = app.sync.panels[&("rig-home".to_string(), "p-gamma".to_string())].0;
    app.board.focus(gamma_panel);
    app.note_canvas_viewport(&ctx);
    let views = app.board_views_for_save();

    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    app.arm_view_restore(&RuntimeState {
        board_views: views,
        ..RuntimeState::default()
    });
    attach_stub_subscriber(&mut app, &tmp, "nearest-2");
    show_home_board(&mut app, &ctx, &three_workspace_home(false, true));
    let gamma_ws = app.sync.ws_map[&("rig-home".to_string(), "w-gamma".to_string())];
    assert_eq!(app.board.active_workspace, Some(gamma_ws));

    // The newest panel of the board is a local one. When the home workspace
    // of the selection goes, the selection thus falls back to a workspace
    // that is not of the home.
    app.board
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
    let gamma_panel = app.sync.panels[&("rig-home".to_string(), "p-gamma".to_string())].0;
    app.board.focus(gamma_panel);
    assert_eq!(app.board.active_workspace, Some(gamma_ws));

    show_home_board(&mut app, &ctx, &three_workspace_home(true, false));

    let beta_ws = app.sync.ws_map[&("rig-home".to_string(), "w-beta".to_string())];
    let alpha_ws = app.sync.ws_map[&("rig-home".to_string(), "w-alpha".to_string())];
    assert_eq!(app.board.active_workspace, Some(beta_ws), "the nearest workspace");
    assert!(app.workspace_intersects_viewport(&ctx, beta_ws));
    assert!(!app.workspace_intersects_viewport(&ctx, alpha_ws));
    let beta_panel = app.sync.panels[&("rig-home".to_string(), "p-beta".to_string())].0;
    assert_eq!(app.board.focused, Some(beta_panel));
}

#[test]
fn a_finished_home_clone_selects_the_workspace_that_the_home_made() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "clone-ws");
    let mut sum = two_workspace_home(1, ["w-alpha", "w-beta"], [900.0, 0.0]);
    sum.workspaces[1].cwd = "/home/demo/github/billing-api".into();
    show_home_board(&mut app, &ctx, &sum);
    let alpha = app.sync.ws_map[&("rig-home".to_string(), "w-alpha".to_string())];
    let beta = app.sync.ws_map[&("rig-home".to_string(), "w-beta".to_string())];
    app.board.active_workspace = Some(alpha);
    let workspaces = app.board.workspaces.len();

    let folder = std::path::Path::new("/home/demo/github/billing-api");
    assert!(app.select_remote_workspace_in_folder(&ctx, "rig-home", folder));
    assert_eq!(app.board.active_workspace, Some(beta));
    assert_eq!(
        app.board.workspaces.len(),
        workspaces,
        "no second workspace for the folder"
    );

    // No workspace has this folder, and another home is not the active board.
    assert!(!app.select_remote_workspace_in_folder(&ctx, "rig-home", std::path::Path::new("/home/demo/other")));
    assert!(!app.select_remote_workspace_in_folder(&ctx, "other-home", folder));
}

#[test]
fn creating_workspace_on_local_board_keeps_zoom_and_pans_into_view() {
    use crate::test_egui::DiscardTextures;

    let ctx = Context::default();
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(600.0, 400.0),
                )),
                ..Default::default()
            },
            |_| {},
        )
        .discard_textures();
    let (_tmp, mut app) = test_app();
    for index in 0u16..20 {
        let x = f32::from(index) * 640.0;
        let _ = app.board.create_workspace_at(&format!("WS-{index:02}"), [x, 40.0]);
    }
    app.canvas_view.set_zoom(0.85);
    let zoom_before = app.canvas_view.zoom;

    let created = app.create_workspace_visible(&ctx, "Workspace 21");
    assert!((app.canvas_view.zoom - zoom_before).abs() <= f32::EPSILON);
    assert_eq!(app.board.active_workspace, Some(created));
    if let Some(target) = app.pan_target.take() {
        app.canvas_view.set_pan_offset([target.x, target.y]);
    }
    assert!(
        app.workspace_intersects_viewport(&ctx, created),
        "created local workspace must be visible in the viewport"
    );

    // Creating a workspace with a panel on a narrow viewport also preserves zoom.
    app.execute_dir_picker_result(&ctx, None, crate::dir_picker::DirPickerPurpose::WorkspaceFolder);
    assert!((app.canvas_view.zoom - zoom_before).abs() <= f32::EPSILON);
    let second = app.board.active_workspace.expect("second workspace active");
    if let Some(target) = app.pan_target.take() {
        app.canvas_view.set_pan_offset([target.x, target.y]);
    }
    assert!(
        app.workspace_intersects_viewport(&ctx, second),
        "created folder workspace must be visible in the viewport"
    );
}

#[test]
fn creating_workspace_on_home_board_keeps_zoom_and_pans_when_home_echoes_back() {
    use crate::test_egui::DiscardTextures;

    let ctx = Context::default();
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(1400.0, 900.0),
                )),
                ..Default::default()
            },
            |_| {},
        )
        .discard_textures();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "home-create-zoom");
    app.template_config
        .sync
        .set_device_role(horizon_core::sync::SyncDeviceRole::Full);

    let mut workspaces = Vec::new();
    let mut panels = Vec::new();
    for index in 0u16..20 {
        let x = f32::from(index) * 640.0;
        let ws_id = format!("w-{index:02}");
        workspaces.push(mk_ws(
            "rig-home",
            &ws_id,
            &format!("HomeWS-{index:02}"),
            u32::from(index),
            [x, 40.0],
            u32::from(index % 6),
        ));
        panels.push(mk_panel(
            ("rig-home", &ws_id, &format!("p-{index:02}")),
            &format!("sh-{index:02}"),
            SyncPanelKind::Shell,
            0,
            ([x + 20.0, 60.0], [520.0, 340.0]),
        ));
    }
    let sum1 = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces: workspaces.clone(),
        panels: panels.clone(),
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    show_home_board(&mut app, &ctx, &sum1);
    app.canvas_view.set_zoom(1.25);
    let zoom_before = app.canvas_view.zoom;

    app.create_workspace_on_home("rig-home", None);
    assert!((app.canvas_view.zoom - zoom_before).abs() <= f32::EPSILON);

    workspaces.push(mk_ws("rig-home", "w-20", "Workspace 21", 20, [12_800.0, 40.0], 2));
    let sum2 = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 2,
        nodes: vec![mk_node("rig-home", "Home Studio", true)],
        workspaces,
        panels,
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    show_home_board(&mut app, &ctx, &sum2);

    let created = app.sync.ws_map[&("rig-home".to_string(), "w-20".to_string())];
    assert!((app.canvas_view.zoom - zoom_before).abs() <= f32::EPSILON);
    assert_eq!(app.board.active_workspace, Some(created));
    if let Some(target) = app.pan_target.take() {
        app.canvas_view.set_pan_offset([target.x, target.y]);
    }
    assert!(
        app.workspace_intersects_viewport(&ctx, created),
        "new home workspace must be visible in the viewport after echo"
    );
}
