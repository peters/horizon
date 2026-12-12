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
