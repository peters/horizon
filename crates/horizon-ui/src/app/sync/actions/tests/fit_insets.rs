use super::{
    Context, SyncAttention, SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncPanelKind, SyncPanelSummary,
    SyncWorkspaceSummary, mk_sub, test_app,
};
use crate::app::panels::{PanelBodyInsets, panel_body_size_for_panel_size};
use crate::terminal_widget::viewport_for_available_space;

#[test]
fn away_fit_request_and_inset_transitions_use_inset_body_rows() {
    let ctx = Context::default();
    ctx.begin_pass(egui::RawInput::default());
    let mut init_out = ctx.end_pass();
    init_out.textures_delta.clear();

    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, "away-fit-insets.db", SyncDeviceRole::Full));

    let make_summary = |rev: u64, waiting: bool| {
        let mut node = SyncNodeSummary::default();
        (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
        let mut rws = SyncWorkspaceSummary::default();
        (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
        let mut rpn = SyncPanelSummary::default();
        (rpn.node_id, rpn.workspace_id, rpn.panel_id, rpn.name) =
            ("home-node".into(), "ws-home".into(), "p-agent".into(), "Agent".into());
        rpn.kind = SyncPanelKind::Claude as i32;
        rpn.width = 560.0;
        rpn.height = 380.0;
        rpn.brief_goal = "Away devices reconnect cleanly".into();
        if waiting {
            rpn.attention = SyncAttention::NeedsYou as i32;
            rpn.active_prompt_id = "prompt:p-agent:1".into();
            rpn.active_prompt_label = horizon_core::SYNC_PROMPT_LABEL_PERMISSION.into();
            rpn.prompt_detail = "Run migration?".into();
            rpn.prompt_tool = "Bash".into();
        }
        SyncBoardSummary {
            store_id: "store-1".into(),
            board_rev: rev,
            nodes: vec![node],
            workspaces: vec![rws],
            panels: vec![rpn],
            machines: Vec::new(),
            agent_models: Vec::new(),
        }
    };

    let wake = app.output_wake.clone();
    assert!(
        app.sync
            .reconcile(&app.template_config, &make_summary(1, false), &mut app.board, &wake)
    );
    let mirror_pid = app.board.panels[0].id;
    let panel_size = egui::Vec2::from(app.board.panel(mirror_pid).expect("mirror").layout.size);
    let goal_insets = app.panel_body_insets(app.board.panel(mirror_pid).expect("mirror"));
    assert!(goal_insets.goal_height > 0.0);
    assert!((goal_insets.prompt_bar_height).abs() <= f32::EPSILON);

    let has_row2 = app.panel_has_row2(app.board.panel(mirror_pid).expect("mirror"));
    let full_vp = viewport_for_available_space(
        &ctx,
        panel_body_size_for_panel_size(panel_size, has_row2, PanelBodyInsets::ZERO, 1.0),
    );
    let goal_vp = viewport_for_available_space(
        &ctx,
        panel_body_size_for_panel_size(panel_size, has_row2, goal_insets, 1.0),
    );
    assert!(goal_vp.rows < full_vp.rows);

    // Fit to this device requests the inset body rows, not the full-height rows.
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    let lease = app.sync.away_fitted_panels.get(&mirror_pid).expect("active fit lease");
    assert_eq!((lease.rows, lease.cols), (goal_vp.rows, goal_vp.cols));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 1);

    // When a prompt bar appears while fitted, the fit lease updates once to the shorter body.
    assert!(
        app.sync
            .reconcile(&app.template_config, &make_summary(2, true), &mut app.board, &wake)
    );
    let waiting_insets = app.panel_body_insets(app.board.panel(mirror_pid).expect("mirror"));
    assert!(waiting_insets.prompt_bar_height > 0.0);
    let waiting_vp = viewport_for_available_space(
        &ctx,
        panel_body_size_for_panel_size(panel_size, has_row2, waiting_insets, 1.0),
    );
    assert!(waiting_vp.rows < goal_vp.rows);

    app.sync_away_fit_lease_for_insets(&ctx, mirror_pid, panel_size, waiting_insets);
    let lease = app.sync.away_fitted_panels.get(&mirror_pid).expect("updated fit lease");
    assert_eq!((lease.rows, lease.cols), (waiting_vp.rows, waiting_vp.cols));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 2);

    // Repeating with unchanged insets sends no extra FitPanel action.
    app.sync_away_fit_lease_for_insets(&ctx, mirror_pid, panel_size, waiting_insets);
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 2);

    // When the prompt bar clears, the fit lease reclaims the rows once.
    assert!(
        app.sync
            .reconcile(&app.template_config, &make_summary(3, false), &mut app.board, &wake)
    );
    let cleared_insets = app.panel_body_insets(app.board.panel(mirror_pid).expect("mirror"));
    app.sync_away_fit_lease_for_insets(&ctx, mirror_pid, panel_size, cleared_insets);
    let lease = app
        .sync
        .away_fitted_panels
        .get(&mirror_pid)
        .expect("restored fit lease");
    assert_eq!((lease.rows, lease.cols), (goal_vp.rows, goal_vp.cols));
    assert_eq!(app.sync.pub_sub.1.as_ref().expect("sub").input_records().len(), 3);
}

fn shell_mirror_summary() -> SyncBoardSummary {
    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("home-node".into(), "Home".into(), true);
    let mut rws = SyncWorkspaceSummary::default();
    (rws.node_id, rws.workspace_id, rws.name) = ("home-node".into(), "ws-home".into(), "Work".into());
    let mut rpn = SyncPanelSummary::default();
    (rpn.node_id, rpn.workspace_id, rpn.panel_id, rpn.name) =
        ("home-node".into(), "ws-home".into(), "p-shell".into(), "Shell".into());
    rpn.kind = SyncPanelKind::Shell as i32;
    rpn.width = 640.0;
    rpn.height = 420.0;
    SyncBoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        nodes: vec![node],
        workspaces: vec![rws],
        panels: vec![rpn],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

#[test]
fn away_fit_lease_grid_is_independent_of_canvas_zoom() {
    use crate::app::sync::board_mode::BoardViewMode;
    use crate::test_egui::DiscardTextures as _;

    let ctx = Context::default();
    let canvas_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(1600.0, 1000.0));
    let _ = ctx
        .run_ui(
            egui::RawInput {
                screen_rect: Some(canvas_rect),
                time: Some(0.5),
                ..egui::RawInput::default()
            },
            |_| {},
        )
        .discard_textures();

    let (tmp, mut app) = test_app();
    app.template_config.features.zoom_text_boost = true;
    app.sync.pub_sub.1 = Some(mk_sub(&tmp, "away-fit-zoom.db", SyncDeviceRole::Full));

    let wake = app.output_wake.clone();
    assert!(
        app.sync
            .reconcile(&app.template_config, &shell_mirror_summary(), &mut app.board, &wake)
    );
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("home-node".into()));
    app.canvas_view = horizon_core::CanvasViewState {
        zoom: 1.0,
        pan_offset: [0.0, 0.0],
    };
    let mirror_pid = app.board.panels[0].id;
    app.board.panel_mut(mirror_pid).expect("mirror").layout.position = [40.0, 40.0];

    let render_at = |app: &mut crate::app::HorizonApp, time: f64| {
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(canvas_rect),
                    time: Some(time),
                    ..egui::RawInput::default()
                },
                |ui| app.render_panels(ui.ctx()),
            )
            .discard_textures();
    };

    // Fit the mirrored panel at zoom 1.0 and render once.
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    render_at(&mut app, 1.00);
    assert!(
        app.panel_screen_rects.contains_key(&mirror_pid),
        "mirror panel must render on canvas"
    );

    let lease_at_100 = app
        .sync
        .away_fitted_panels
        .get(&mirror_pid)
        .map(|lease| (lease.rows, lease.cols))
        .expect("active fit lease at zoom 1.0");
    let sent_before_zoom = app.sync.pub_sub.1.as_ref().expect("sub").input_records().len();
    assert_eq!(sent_before_zoom, 1);

    // Zoom out to 0.57 with zoom_text_boost enabled and run frames past the 200 ms settle window.
    app.canvas_view.zoom = 0.57;
    assert!(app.panel_chrome_boost() > 1.4);
    for t in [1.05, 1.15, 1.40, 1.60] {
        render_at(&mut app, t);
    }

    let sent_after_zoom = app.sync.pub_sub.1.as_ref().expect("sub").input_records().len();
    assert_eq!(
        sent_after_zoom, sent_before_zoom,
        "canvas zoom must not send a new FitPanel action"
    );
    let lease_after_zoom = app
        .sync
        .away_fitted_panels
        .get(&mirror_pid)
        .map(|lease| (lease.rows, lease.cols))
        .expect("active fit lease after zoom");
    assert_eq!(
        lease_after_zoom, lease_at_100,
        "fit lease grid must stay unchanged after canvas zoom"
    );

    // Toggling Fit off and back on at zoom 0.57 requests the same grid as at zoom 1.0.
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    assert!(!app.sync.away_fitted_panels.contains_key(&mirror_pid));
    assert!(app.toggle_sync_panel_fit(&ctx, mirror_pid));
    let lease_reacquired_at_057 = app
        .sync
        .away_fitted_panels
        .get(&mirror_pid)
        .map(|lease| (lease.rows, lease.cols))
        .expect("reacquired fit lease at zoom 0.57");
    assert_eq!(
        lease_reacquired_at_057, lease_at_100,
        "toggling Fit at zoom 0.57 must request the same grid as at zoom 1.0"
    );
}
