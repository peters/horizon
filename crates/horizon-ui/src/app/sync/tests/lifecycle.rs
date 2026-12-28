use super::super::*;
use super::{add_local_device, attach_stub_subscriber, mk_node, mk_panel, mk_ws};
use crate::app::test_support::test_app;
use horizon_core::PanelContent;
use horizon_core::sync::SyncPanelKind;

#[test]
fn home_stop_and_restart_preserves_active_workspace_and_viewport() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "sync32");
    let wake = app.output_wake.clone();

    let make_sum = |rev: u64, online: bool, prefix: &str| SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: rev,
        machines: Vec::new(),
        nodes: vec![mk_node("rig-home", "rig-home", online)],
        workspaces: vec![
            mk_ws("rig-home", &format!("{prefix}w1"), "Zeta", 0, [0.0, 0.0], 0),
            mk_ws("rig-home", &format!("{prefix}w2"), "Alpha", 1, [0.0, 800.0], 1),
            mk_ws("rig-home", &format!("{prefix}w3"), "Mike", 2, [1_500.0, 0.0], 2),
        ],
        panels: vec![
            mk_panel(
                ("rig-home", &format!("{prefix}w1"), &format!("{prefix}p1")),
                "colors",
                SyncPanelKind::Shell,
                0,
                ([20.0, 60.0], [520.0, 340.0]),
            ),
            mk_panel(
                ("rig-home", &format!("{prefix}w2"), &format!("{prefix}p2")),
                "bash",
                SyncPanelKind::Shell,
                0,
                ([20.0, 860.0], [520.0, 340.0]),
            ),
            mk_panel(
                ("rig-home", &format!("{prefix}w3"), &format!("{prefix}p3")),
                "ticker",
                SyncPanelKind::Shell,
                0,
                ([1_520.0, 60.0], [400.0, 200.0]),
            ),
        ],
        agent_models: Vec::new(),
    };

    let sum_online = make_sum(1, true, "");
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_online, &mut app.board, &wake)
    );
    app.sync.cached_summary = Some(sum_online.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum_online);

    let mike_ws = *app.sync.ws_map.get(&("rig-home".into(), "w3".into())).expect("mike ws");
    let mike_pos = app.board.workspace(mike_ws).expect("mike").position;
    app.board.focus_workspace(mike_ws);
    let _ = app.align_initial_view_to_workspace(&ctx, mike_ws);
    app.capture_current_board_mode_view();
    let saved_camera = app.canvas_view;

    // 1. Home stops -> offline, active workspace & camera stay intact.
    let sum_offline = make_sum(2, false, "");
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_offline, &mut app.board, &wake)
    );
    app.sync.cached_summary = Some(sum_offline.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum_offline);
    assert_eq!(app.board.active_workspace, Some(mike_ws));
    assert_eq!(app.canvas_view, saved_camera);

    // 2. Home restarts with fresh UUIDs -> Mike is rebound in place!
    let sum_restarted = make_sum(3, true, "new-");
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_restarted, &mut app.board, &wake)
    );
    app.sync.cached_summary = Some(sum_restarted.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum_restarted);

    let mike_ws_after = *app
        .sync
        .ws_map
        .get(&("rig-home".into(), "new-w3".into()))
        .expect("rebound mike ws");
    assert_eq!(mike_ws_after, mike_ws, "Mike keeps its WorkspaceId across restart");
    assert_eq!(app.board.active_workspace, Some(mike_ws));
    assert_eq!(app.board.workspace(mike_ws).expect("mike").position, mike_pos);
    assert_eq!(app.canvas_view, saved_camera);

    // 3. Intermediate empty catalog followed by fresh UUIDs restores Mike & camera cleanly.
    let sum_empty = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 4,
        machines: Vec::new(),
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        workspaces: Vec::new(),
        panels: Vec::new(),
        agent_models: Vec::new(),
    };
    let _ = app
        .sync
        .reconcile(&app.template_config, &sum_empty, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum_empty.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum_empty);

    let sum_v3 = make_sum(5, true, "v3-");
    assert!(app.sync.reconcile(&app.template_config, &sum_v3, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum_v3.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum_v3);

    let active_ws = app.board.active_workspace.expect("active ws restored");
    let active = app.board.workspace(active_ws).expect("ws");
    assert_eq!(active.name, "Mike");
    assert_eq!(active.position, mike_pos);
    assert!(app.workspace_intersects_viewport(&ctx, active_ws));
}

fn start_test_sub(path: PathBuf) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let mut cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        auth,
        path,
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    cfg.poll_interval = Duration::from_millis(15);
    cfg.reconnect_min = Duration::from_millis(50);
    cfg.reconnect_max = Duration::from_millis(100);
    SyncSubscriber::start(cfg).expect("sub")
}

#[test]
fn dismissed_mirrors_persist_across_restart_and_reopen_from_ui() {
    let ctx = Context::default();
    let (tmp, mut app1) = test_app();
    let db = tmp.path().join("sync34.db");
    app1.sync.pub_sub.1 = Some(start_test_sub(db.clone()));

    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "Home", true)],
        machines: Vec::new(),
        workspaces: vec![mk_ws("rig-home", "w-mike", "Mike", 0, [0.0, 0.0], 2)],
        panels: vec![
            mk_panel(
                ("rig-home", "w-mike", "p-tick"),
                "ticker",
                SyncPanelKind::Shell,
                0,
                ([20.0, 60.0], [400.0, 200.0]),
            ),
            mk_panel(
                ("rig-home", "w-mike", "p-scroll"),
                "scroll",
                SyncPanelKind::Shell,
                1,
                ([440.0, 60.0], [400.0, 200.0]),
            ),
        ],
        agent_models: Vec::new(),
    };
    let wake1 = app1.output_wake.clone();
    assert!(
        app1.sync
            .reconcile(&app1.template_config, &sum, &mut app1.board, &wake1)
    );
    app1.sync.cached_summary = Some(sum.clone());

    let ticker_pid = app1
        .sync
        .panels
        .get(&("rig-home".into(), "p-tick".into()))
        .expect("ticker")
        .0;
    app1.close_panel(ticker_pid);
    assert!(app1.sync.reap_closed(&mut app1.board));
    assert!(app1.sync.dismissed.contains(&("rig-home".into(), "p-tick".into())));
    assert!(
        app1.sync
            .pub_sub
            .1
            .as_mut()
            .expect("sub")
            .shutdown(Duration::from_secs(2))
    );
    drop(app1);

    // Full away-device restart on the same SQLite cache keeps ticker dismissed.
    let (_tmp2, mut app2) = test_app();
    app2.sync.pub_sub.1 = Some(start_test_sub(db.clone()));
    let wake2 = app2.output_wake.clone();
    assert!(
        app2.sync
            .reconcile(&app2.template_config, &sum, &mut app2.board, &wake2)
    );
    app2.sync.cached_summary = Some(sum.clone());

    assert!(!app2.sync.panels.contains_key(&("rig-home".into(), "p-tick".into())));
    assert!(app2.sync.panels.contains_key(&("rig-home".into(), "p-scroll".into())));
    let rows = app2.sync.dismissed_mirror_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].panel_name, "ticker");
    assert_eq!(rows[0].workspace_name, "Mike");

    // Reopen ticker via UI action -> reappears immediately and stays open after restart.
    app2.reopen_dismissed_mirror("rig-home", "p-tick", &ctx);
    assert!(app2.sync.panels.contains_key(&("rig-home".into(), "p-tick".into())));
    assert!(app2.sync.dismissed_mirror_rows().is_empty());
    assert!(
        app2.sync
            .pub_sub
            .1
            .as_mut()
            .expect("sub2")
            .shutdown(Duration::from_secs(2))
    );
    drop(app2);

    let (_tmp3, mut app3) = test_app();
    app3.sync.pub_sub.1 = Some(start_test_sub(db));
    let wake3 = app3.output_wake.clone();
    assert!(
        app3.sync
            .reconcile(&app3.template_config, &sum, &mut app3.board, &wake3)
    );
    assert!(app3.sync.panels.contains_key(&("rig-home".into(), "p-tick".into())));
    assert!(app3.sync.panels.contains_key(&("rig-home".into(), "p-scroll".into())));
}

#[test]
fn sidebar_close_of_a_mirror_on_a_full_device_without_its_home_hides_it_here() {
    // The stub subscriber never connects, so the home cannot get a close now.
    let (app, tmp) = click_sidebar_close_on_mirror(SyncDeviceRole::Full);

    assert_eq!(
        app.board.panels.len(),
        1,
        "SYNC-33: the close works while the home is away"
    );
    assert!(app.sync.dismissed.contains(&("rig-home".into(), "p-ticker".into())));
    let sub = app.sync.pub_sub.1.as_ref().expect("sub");
    assert_eq!(sub.dismissed_panels(), vec![("rig-home".into(), "p-ticker".into())]);
    assert!(
        sub.input_records().is_empty(),
        "SYNC-78: no close waits for an offline home"
    );
    drop(tmp);
}

#[test]
fn sidebar_close_of_a_mirror_on_a_view_only_device_hides_it_here() {
    let (app, tmp) = click_sidebar_close_on_mirror(SyncDeviceRole::ViewAndApprove);

    assert_eq!(app.board.panels.len(), 1, "SYNC-33: sidebar close must close mirror");
    assert!(app.sync.dismissed.contains(&("rig-home".into(), "p-ticker".into())));
    let sub = app.sync.pub_sub.1.as_ref().expect("sub");
    assert_eq!(sub.dismissed_panels(), vec![("rig-home".into(), "p-ticker".into())]);
    assert!(sub.input_records().is_empty(), "a view-only device sends no close");
    drop(tmp);
}

fn click_sidebar_close_on_mirror(role: SyncDeviceRole) -> (HorizonApp, tempfile::TempDir) {
    use crate::test_egui::DiscardTextures;
    use egui::epaint::Shape;

    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "sync33-sidebar");
    app.template_config.sync.set_device_role(role);
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        machines: Vec::new(),
        workspaces: vec![mk_ws("rig-home", "w-mike", "Mike", 0, [0.0, 0.0], 2)],
        panels: vec![
            mk_panel(
                ("rig-home", "w-mike", "p-keep"),
                "keep",
                SyncPanelKind::Shell,
                0,
                ([20.0, 60.0], [400.0, 200.0]),
            ),
            mk_panel(
                ("rig-home", "w-mike", "p-ticker"),
                "ticker",
                SyncPanelKind::Shell,
                1,
                ([440.0, 60.0], [400.0, 200.0]),
            ),
        ],
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync.cached_summary = Some(sum.clone());

    let ctx = Context::default();
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum);
    let run = |app: &mut HorizonApp, events: Vec<egui::Event>| {
        let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    };
    let click_at = |pos: egui::Pos2| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let text_center = |output: &egui::FullOutput, target: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == target => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
            .expect(target)
    };

    run(&mut app, Vec::new());
    let output = run(&mut app, Vec::new());
    let ticker_pos = text_center(&output, "ticker");
    run(&mut app, click_at(ticker_pos));
    let output = run(&mut app, Vec::new());
    let ticker_pos = text_center(&output, "ticker");
    let ticker_close_pos = egui::pos2(crate::app::SIDEBAR_WIDTH - 21.0, ticker_pos.y);
    run(&mut app, click_at(ticker_close_pos));
    let _ = app.sync.reap_closed(&mut app.board);
    (app, tmp)
}

#[test]
fn board_mode_reconcile_does_not_hijack_local_selection_other_node_or_manual_pan() {
    use super::super::board_mode::BoardViewMode;

    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    let local_ws = app.board.create_workspace("Local Notes");
    attach_stub_subscriber(&mut app, &tmp, "sync32-no-hijack");
    let wake = app.output_wake.clone();

    let make_sum = |rev: u64| SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: rev,
        machines: Vec::new(),
        nodes: vec![
            mk_node("rig-home", "rig-home", true),
            mk_node("rig-other", "rig-other", true),
        ],
        workspaces: vec![
            mk_ws("rig-home", "w-mike", "Mike", 0, [0.0, 0.0], 2),
            mk_ws("rig-other", "w-other", "Other", 0, [1_200.0, 0.0], 3),
        ],
        panels: vec![
            mk_panel(
                ("rig-home", "w-mike", "p1"),
                "ticker",
                SyncPanelKind::Shell,
                0,
                ([20.0, 60.0], [400.0, 200.0]),
            ),
            mk_panel(
                ("rig-other", "w-other", "p2"),
                "logs",
                SyncPanelKind::Shell,
                0,
                ([1_220.0, 60.0], [400.0, 200.0]),
            ),
        ],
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
    let other_ws = *app
        .sync
        .ws_map
        .get(&("rig-other".into(), "w-other".into()))
        .expect("other ws");
    app.board.focus_workspace(mike_ws);
    app.capture_current_board_mode_view();

    // 1. Panning away from the active remote workspace stays panned across subsequent polls.
    app.canvas_view.pan_offset = [-9_000.0, -9_000.0];
    let panned_camera = app.canvas_view;
    let sum2 = make_sum(2);
    app.capture_current_board_mode_view();
    let _ = app.sync.reconcile(&app.template_config, &sum2, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum2.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum2);
    assert_eq!(app.board.active_workspace, Some(mike_ws));
    assert_eq!(app.canvas_view, panned_camera);

    // 2. Switching to Local board stays in Local across subsequent polls.
    app.switch_board_view_mode(&ctx, BoardViewMode::Local);
    let sum3 = make_sum(3);
    let _ = app.sync.reconcile(&app.template_config, &sum3, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum3.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum3);
    assert_eq!(app.board_view_mode(), &BoardViewMode::Local);
    assert_eq!(app.board.active_workspace, Some(local_ws));

    // 3. Switching to another remote node stays on that node across subsequent polls.
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("rig-other".into()));
    let sum4 = make_sum(4);
    let _ = app.sync.reconcile(&app.template_config, &sum4, &mut app.board, &wake);
    app.sync.cached_summary = Some(sum4.clone());
    app.sync_board_mode_after_reconcile(&ctx, "dev-away", &sum4);
    assert_eq!(app.board_view_mode(), &BoardViewMode::RemoteNode("rig-other".into()));
    assert_eq!(app.board.active_workspace, Some(other_ws));
}

#[test]
fn reconcile_prunes_stale_dismissed_panels_for_online_nodes_only() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "sync34-prune-ui");
    let wake = app.output_wake.clone();

    app.sync.dismissed.insert(("rig-home".into(), "p-live".into()));
    app.sync.dismissed.insert(("rig-home".into(), "p-gone".into()));
    app.sync.dismissed.insert(("rig-offline".into(), "p-off".into()));
    app.sync.dismissed_hydrated = true;

    let empty_online = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        machines: Vec::new(),
        nodes: vec![
            mk_node("rig-home", "rig-home", true),
            mk_node("rig-offline", "rig-offline", false),
        ],
        workspaces: Vec::new(),
        panels: Vec::new(),
        agent_models: Vec::new(),
    };
    let _ = app
        .sync
        .reconcile(&app.template_config, &empty_online, &mut app.board, &wake);
    assert_eq!(
        app.sync.dismissed.len(),
        3,
        "online empty-catalog restart must preserve dismissed panels"
    );

    let mut sum = empty_online;
    sum.board_rev = 2;
    sum.workspaces = vec![mk_ws("rig-home", "w1", "Zeta", 0, [0.0, 0.0], 0)];
    sum.panels = vec![mk_panel(
        ("rig-home", "w1", "p-live"),
        "live",
        SyncPanelKind::Shell,
        0,
        ([20.0, 60.0], [400.0, 200.0]),
    )];
    let _ = app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake);

    assert!(app.sync.dismissed.contains(&("rig-home".into(), "p-live".into())));
    assert!(
        !app.sync.dismissed.contains(&("rig-home".into(), "p-gone".into())),
        "stale dismissed key on online node must be pruned"
    );
    assert!(
        app.sync.dismissed.contains(&("rig-offline".into(), "p-off".into())),
        "dismissed key on offline node must be retained"
    );
}

#[test]
fn synced_device_catalog_publishes_non_secret_meta_and_republishes_on_ui_state_change() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Lab");
    let pid = add_local_device(
        &mut app,
        ws,
        600,
        "local-vnc-1",
        "Lab VNC",
        ([20.0, 60.0], [640.0, 480.0]),
    );
    if let Some(PanelContent::Device(dev)) = app.board.panel_mut(pid).map(|p| &mut p.content) {
        dev.ssh_tunnel = Some(horizon_core::SshConnection {
            host: "secret-jump.internal".into(),
            user: Some("secret-user".into()),
            ..Default::default()
        });
    }

    let cat1 = app.next_sync_catalog().expect("initial device catalog");
    let pub_dev = cat1
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-vnc-1")
        .expect("pub dev");
    assert!(pub_dev.device.is_some());
    let meta1 = pub_dev.summary.device_meta.as_ref().expect("device meta");
    assert!(!meta1.connected && !meta1.view_only);
    assert!(!meta1.desktop_name.contains("127.0.0.1") && !meta1.desktop_name.contains("secret-jump"));

    // Updating local DeviceUiState connection status must trigger catalog republish.
    app.panel_render_caches
        .device_ui_state
        .insert(pid, crate::device_widget::DeviceUiState::connected_fixture("owner"));
    let cat2 = app.next_sync_catalog().expect("republish after connect");
    let meta2 = cat2
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-vnc-1")
        .and_then(|p| p.summary.device_meta.as_ref())
        .expect("connected meta");
    assert!(meta2.connected);
    assert!(app.next_sync_catalog().is_none());
}

#[test]
fn headless_tick_and_undrawn_pass_publish_device_connected_and_detach_on_disconnect() {
    let (_tmp, mut app) = test_app();
    let ctx = Context::default();
    let ws = app.board.create_workspace("Lab");
    let pid = add_local_device(
        &mut app,
        ws,
        601,
        "local-vnc-headless",
        "Lab VNC",
        ([20.0, 60.0], [640.0, 480.0]),
    );
    let bridge = Arc::clone(app.board.panel(pid).and_then(|p| p.device()).expect("device").bridge());
    let connecting = crate::device_widget::DeviceUiState::connecting_attached_fixture(
        app.board.panel(pid).and_then(|p| p.device()).expect("device"),
    );
    app.panel_render_caches.device_ui_state.insert(pid, connecting);
    assert!(!app.panel_render_caches.device_ui_state[&pid].sync_connected());
    assert!(bridge.is_live());

    let cat0 = app.next_sync_catalog().expect("initial device catalog");
    let meta0 = cat0
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-vnc-headless")
        .and_then(|p| p.summary.device_meta.as_ref())
        .expect("initial meta");
    assert!(!meta0.connected);
    assert!(app.next_sync_catalog().is_none());

    // Headless tick advances Connecting -> Connected without drawing a frame,
    // changing the catalog fingerprint so next_sync_catalog republishes connected = true.
    let _ = app.step_headless_tick(&ctx);
    assert!(app.panel_render_caches.device_ui_state[&pid].sync_connected());
    assert!(bridge.is_live());
    let cat1 = app.next_sync_catalog().expect("republish after headless connect");
    let meta1 = cat1
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-vnc-headless")
        .and_then(|p| p.summary.device_meta.as_ref())
        .expect("connected meta");
    assert!(meta1.connected);
    assert_eq!((meta1.framebuffer_width, meta1.framebuffer_height), (4, 4));
    assert!(app.next_sync_catalog().is_none());

    // Disconnecting during a headless tick flips connected back to false and detaches the bridge.
    app.panel_render_caches.device_ui_state[&pid].push_session_disconnected_for_test("server closed");
    let _ = app.step_headless_tick(&ctx);
    assert!(!app.panel_render_caches.device_ui_state[&pid].sync_connected());
    assert!(!bridge.is_live());
    let cat2 = app.next_sync_catalog().expect("republish after headless disconnect");
    let meta2 = cat2
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-vnc-headless")
        .and_then(|p| p.summary.device_meta.as_ref())
        .expect("disconnected meta");
    assert!(!meta2.connected);
    assert!(app.next_sync_catalog().is_none());

    // Hidden or minimized window (logic_pass) follows the same transitions.
    #[cfg(unix)]
    {
        use crate::test_egui::DiscardTextures as _;

        let connecting_again = crate::device_widget::DeviceUiState::connecting_attached_fixture(
            app.board.panel(pid).and_then(|p| p.device()).expect("device"),
        );
        app.panel_render_caches.device_ui_state.insert(pid, connecting_again);
        assert!(bridge.is_live());

        // Prime undrawn tracking as if a frame ran before the window was hidden.
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    time: Some(1.0),
                    ..egui::RawInput::default()
                },
                |ui| app.undrawn.note_frame(ui.ctx()),
            )
            .discard_textures();
        crate::app::undrawn::tests::run_logic_pass(&ctx, &mut app);
        assert!(app.panel_render_caches.device_ui_state[&pid].sync_connected());
        let cat3 = app.next_sync_catalog().expect("republish after undrawn connect");
        let meta3 = cat3
            .panels
            .iter()
            .find(|p| p.summary.panel_id == "local-vnc-headless")
            .and_then(|p| p.summary.device_meta.as_ref())
            .expect("undrawn connected meta");
        assert!(meta3.connected);

        app.panel_render_caches.device_ui_state[&pid].push_session_stopped_for_test();
        crate::app::undrawn::tests::run_logic_pass(&ctx, &mut app);
        assert!(!app.panel_render_caches.device_ui_state[&pid].sync_connected());
        assert!(!bridge.is_live());
        let cat4 = app.next_sync_catalog().expect("republish after undrawn stop");
        let meta4 = cat4
            .panels
            .iter()
            .find(|p| p.summary.panel_id == "local-vnc-headless")
            .and_then(|p| p.summary.device_meta.as_ref())
            .expect("undrawn stopped meta");
        assert!(!meta4.connected);
    }
}

fn start_live_home_and_attach_subscriber(app: &mut HorizonApp, tmp: &tempfile::TempDir) -> SyncHomeService {
    let mut home_cfg =
        horizon_core::sync::SyncHomeConfig::new(tmp.path().join("home-dev"), "home-dev", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let home = SyncHomeService::start(home_cfg).expect("start home");
    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let url = home.loopback_ws_url();
    let mut s_cfg = SyncSubscriberConfig::new(
        &url,
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away-dev.db"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (s_cfg.poll_interval, s_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(s_cfg).expect("sub");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sub.hub_supports_device_frames() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for hub_supports_device_frames"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    app.sync.pub_sub.1 = Some(sub);
    home
}

#[test]
fn synced_device_panel_reconciles_upgrades_placeholder_and_watches_by_visibility() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "dev-ph");

    let mut rp = mk_panel(
        ("studio", "w1", "vnc-remote"),
        "Lab Desktop",
        SyncPanelKind::Device,
        0,
        ([20.0, 60.0], [800.0, 500.0]),
    );
    rp.device_meta = Some(horizon_core::sync::SyncDevicePanelMeta {
        framebuffer_width: 1_280,
        framebuffer_height: 720,
        connected: true,
        desktop_name: "Lab Desktop".into(),
        desktop_control: false,
        view_only: false,
    });
    let mut sum = SyncBoardSummary {
        store_id: "store-dev".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Lab", 0, [0.0, 0.0], 0)],
        panels: vec![rp],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();

    // Without hub `device-frames-v1` capability, reconcile keeps safe placeholder fallback.
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let mir_id = app
        .sync
        .panels
        .get(&("studio".into(), "vnc-remote".into()))
        .expect("mir")
        .0;
    assert!(app.board.panel(mir_id).expect("p").sync_placeholder().is_some());

    // Connect subscriber to a live SyncHomeService that advertises `device-frames-v1`.
    let mut home = start_live_home_and_attach_subscriber(&mut app, &tmp);

    // Next reconcile upgrades placeholder in place to DevicePanelState::synced_mirror.
    sum.board_rev = 2;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let dev = app
        .board
        .panel(mir_id)
        .expect("panel")
        .device()
        .expect("upgraded device");
    let mirror = dev.sync_mirror().expect("sync mirror");
    assert!(dev.is_sync_mirror() && !mirror.interactive_enabled() && mirror.meta().is_some_and(|m| m.connected));

    // Off-screen sends 0 DeviceWatch targets and stays out of terminal SetSubscription.
    app.sync_visible_and_paged_mirrors();
    assert!(app.sync.device_watches.is_empty() && app.sync.visible.is_empty());

    // Visible unfocused sends 1 quantized DeviceWatch target at 4 FPS / q55.
    app.board.focused = None;
    app.panel_screen_rects.insert(
        mir_id,
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
    );
    app.sync_visible_and_paged_mirrors();
    assert_eq!(app.sync.device_watches.len(), 1);
    assert!(app.sync.visible.is_empty());
    let w = &app.sync.device_watches[0];
    assert_eq!((w.max_width, w.max_height, w.max_fps, w.quality), (800, 496, 4, 55));

    // Focused bumps to 10 FPS / q75; off-screen clears watches.
    app.board.focus(mir_id);
    app.sync_visible_and_paged_mirrors();
    assert_eq!(
        (app.sync.device_watches[0].max_fps, app.sync.device_watches[0].quality),
        (10, 75)
    );
    app.panel_screen_rects.remove(&mir_id);
    app.sync_visible_and_paged_mirrors();
    assert!(app.sync.device_watches.is_empty());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
    home.stop(Duration::from_secs(2));
}

#[test]
fn a_saved_home_start_reopens_hidden_mirrors_on_a_full_device_only() {
    use horizon_core::sync::{SavedHome, SyncRole};

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let mut cfg = Config::default();
    cfg.sync.enabled = true;
    cfg.sync
        .upsert_home(SavedHome {
            id: "studio-home".into(),
            name: "Studio".into(),
            address: "127.0.0.1:9".into(),
            role: SyncRole::ViewAndApprove,
            paired_at_ms: 1_000,
            last_used_ms: 2_000,
        })
        .expect("save the home");
    assert!(cfg.sync.select_active_home("studio-home", 3_000));
    cfg.sync.mode = SyncMode::Away;
    Config::write_home_sync_token(root, "studio-home", "tok_studio_0123456789abcdef0123456789abc").expect("token");

    let start = |cfg: &Config| {
        let ((_, sub), _, err, _) = away_ctrl::start_away_configured_pair(root, cfg);
        assert_eq!(err, None);
        sub.expect("subscriber")
    };
    let hidden = vec![("studio".to_string(), "p-1".to_string())];
    let stop = Duration::from_secs(2);

    let mut view = start(&cfg);
    assert!(view.dismiss_panel("studio", "p-1"));
    assert!(view.shutdown(stop));
    let mut view = start(&cfg);
    assert_eq!(
        view.dismissed_panels(),
        hidden,
        "SYNC-33: a view-only device keeps the mirror hidden"
    );
    assert!(view.shutdown(stop));

    cfg.sync.active_home_mut().expect("active home").role = SyncRole::Full;
    let mut full = start(&cfg);
    assert!(
        full.dismissed_panels().is_empty(),
        "SYNC-78: a full access device with a saved home shows the hidden mirror again"
    );
    assert!(full.shutdown(stop));

    cfg.sync.active_home_mut().expect("active home").role = SyncRole::ViewAndApprove;
    let mut view = start(&cfg);
    assert!(view.dismissed_panels().is_empty(), "the reopen is saved in the cache");
    assert!(view.shutdown(stop));
}
