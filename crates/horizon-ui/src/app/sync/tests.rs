mod activity_order;
mod away_screens;
mod board_mode;
mod brief;
mod context;
mod control_states;
mod home_health;
mod home_recovery;
mod home_screens;
mod home_switch;
mod lifecycle;
mod ownership;
mod popover_route;
mod pr_links;
mod prompt_detail;
mod unsupported_kind;
mod update_wait;

use super::*;
use crate::app::test_support::test_app;
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncNodeSummary, SyncPanelKind, SyncPanelSummary, SyncWorkspaceSummary};
use horizon_core::{
    DevicePanelState, DeviceViewTarget, Panel, PanelContent, PanelId, PanelKind, SYNC_PLACEHOLDER_MESSAGE, Terminal,
    WorkspaceLayout,
};

type BoardLayoutSnap = Vec<(String, [f32; 2], Vec<(String, [f32; 2], [f32; 2])>)>;

fn attach_stub_subscriber(app: &mut HorizonApp, tmp: &tempfile::TempDir, name: &str) {
    let u = "ws://127.0.0.1:9/sync";
    let a = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let s_cfg = SyncSubscriberConfig::new(
        u,
        a,
        tmp.path().join(format!("{name}.db")),
        name,
        "L",
        SyncDeviceRole::Full,
    );
    app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));
}

fn mk_node(id: &str, name: &str, online: bool) -> SyncNodeSummary {
    SyncNodeSummary {
        node_id: id.into(),
        display_name: name.into(),
        color_idx: 0,
        online,
        last_seen_ms: 1_000,
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..SyncNodeSummary::default()
    }
}

fn mk_ws(node: &str, id: &str, name: &str, sort_order: u32, pos: [f32; 2], color_idx: u32) -> SyncWorkspaceSummary {
    SyncWorkspaceSummary {
        node_id: node.into(),
        workspace_id: id.into(),
        name: name.into(),
        color_idx,
        position_x: pos[0],
        position_y: pos[1],
        sort_order,
        ..Default::default()
    }
}

fn mk_panel(
    ids: (&str, &str, &str),
    name: &str,
    kind: SyncPanelKind,
    sort_order: u32,
    rect: ([f32; 2], [f32; 2]),
) -> SyncPanelSummary {
    SyncPanelSummary {
        node_id: ids.0.into(),
        workspace_id: ids.1.into(),
        panel_id: ids.2.into(),
        name: name.into(),
        kind: kind as i32,
        position_x: rect.0[0],
        position_y: rect.0[1],
        width: rect.1[0],
        height: rect.1[1],
        sort_order,
        ..Default::default()
    }
}

fn add_local_terminal(
    app: &mut HorizonApp,
    ws_id: WorkspaceId,
    id: u64,
    local_id: &str,
    name: &str,
    rect: ([f32; 2], [f32; 2]),
) -> PanelId {
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 1_000);
    let pid = PanelId(id);
    let mut panel = Panel::from_content(pid, ws_id, PanelKind::Command, PanelContent::Terminal(term));
    panel.local_id = local_id.into();
    let _ = panel.rename(name);
    panel.move_to(rect.0);
    panel.resize_layout(rect.1);
    app.board.panels.push(panel);
    app.board.workspace_mut(ws_id).expect("ws").add_panel(pid);
    pid
}

fn add_local_device(
    app: &mut HorizonApp,
    ws_id: WorkspaceId,
    id: u64,
    local_id: &str,
    name: &str,
    rect: ([f32; 2], [f32; 2]),
) -> PanelId {
    let target = DeviceViewTarget::parse("127.0.0.1:5900").expect("target");
    let pid = PanelId(id);
    let mut panel = Panel::from_content(
        pid,
        ws_id,
        PanelKind::Device,
        PanelContent::Device(DevicePanelState::new(target)),
    );
    panel.local_id = local_id.into();
    let _ = panel.rename(name);
    panel.move_to(rect.0);
    panel.resize_layout(rect.1);
    app.board.panels.push(panel);
    app.board.workspace_mut(ws_id).expect("ws").add_panel(pid);
    pid
}

fn board_layout_snapshot(board: &Board) -> BoardLayoutSnap {
    board
        .workspaces
        .iter()
        .map(|w| {
            let panels = w
                .panels
                .iter()
                .filter_map(|pid| board.panel(*pid))
                .map(|p| (p.title.clone(), p.layout.position, p.layout.size))
                .collect();
            (w.name.clone(), w.position, panels)
        })
        .collect()
}

fn rig_board_summary(
    rev: u64,
    zeta_pos: [f32; 2],
    colors_rect: ([f32; 2], [f32; 2]),
    swapped: bool,
) -> SyncBoardSummary {
    let (c_ord, s_ord) = if swapped { (1, 0) } else { (0, 1) };
    SyncBoardSummary {
        store_id: "store-rig".into(),
        board_rev: rev,
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        workspaces: vec![
            mk_ws("rig-home", "ws-m", "Mike", 2, [1_500.0, 0.0], 1),
            mk_ws("rig-home", "ws-empty", "Empty", 3, [2_500.0, 0.0], 4),
            mk_ws("rig-home", "ws-z", "Zeta", 0, zeta_pos, 3),
            mk_ws("rig-home", "ws-a", "Alpha", 1, [0.0, 800.0], 0),
        ],
        panels: vec![
            mk_panel(
                ("rig-home", "ws-z", "p-a-scroll"),
                "scroll",
                SyncPanelKind::Command,
                s_ord,
                ([940.0, 60.0], [420.0, 600.0]),
            ),
            mk_panel(
                ("rig-home", "ws-z", "p-z-colors"),
                "colors",
                SyncPanelKind::Command,
                c_ord,
                colors_rect,
            ),
            mk_panel(
                ("rig-home", "ws-a", "p-b-input"),
                "bash-input",
                SyncPanelKind::Shell,
                0,
                ([20.0, 860.0], [700.0, 360.0]),
            ),
            mk_panel(
                ("rig-home", "ws-m", "p-m-tick"),
                "ticker",
                SyncPanelKind::Command,
                0,
                ([1_520.0, 60.0], [400.0, 200.0]),
            ),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
    }
}

#[test]
fn sync_worker_never_stalls_ui_and_direct_board_close_dismisses_mirror_and_prunes_removed_workspace() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    assert!(app.sync_toolbar_visible() && !app.poll_sync(&ctx, false) && app.sync.worker.0.is_none());
    app.sync.flags[3] = true;
    assert!(!app.poll_sync(&ctx, false) && app.sync.worker.0.is_none());
    app.sync.flags[3] = false;
    app.template_config.sync.hub_url = "ws://127.0.0.1:9/sync".into();
    let ((h_tx, h_rx), (s_tx, s_rx)) = (channel::<()>(), channel::<()>());
    let rel = std::thread::spawn(move || _ = (s_rx.recv_timeout(Duration::from_secs(10)), h_tx.send(())));
    assert!(app.sync.send_op(Some(&ctx), CtrlOp::HoldUntil(h_rx)));
    let t0 = Instant::now();
    let _ = app.poll_sync(&ctx, false);
    let (dt, busy, g1) = (t0.elapsed(), app.sync.flags[0], app.sync.cfg_gen.2);
    app.sync.dispatch_configure(&app.template_config.clone(), None, &ctx);
    let _ = s_tx.send(());
    rel.join().expect("join");
    assert!(dt < Duration::from_secs(2) && busy && app.sync.cfg_gen.2 == g1 + 1);

    attach_stub_subscriber(&mut app, &tmp, "d");
    let mut sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Build", 0, [0.0, 0.0], 0)],
        panels: vec![mk_panel(
            ("studio", "w1", "p1"),
            "shell",
            SyncPanelKind::Shell,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        )],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!((app.board.workspaces.len(), app.board.panels.len()), (1, 1));
    app.board.close_panel(app.board.panels[0].id);
    let _ = app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake);
    assert!(app.board.panels.is_empty());
    assert_eq!(app.board.workspaces.len(), 1);
    assert!(app.sync.dismissed.contains(&("studio".into(), "p1".into())));

    sum.workspaces.clear();
    sum.panels.clear();
    sum.board_rev = 2;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert!(app.board.workspaces.is_empty());
}

#[test]
fn synced_browser_panel_reconciles_watches_by_visibility_and_falls_back_on_unmatched_host() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "d2");

    let local_ws = app.board.create_workspace("Local");
    let mut local_br = BrowserPanelState::inert();
    local_br.url = Some("https://example.com/local".into());
    local_br.title = "Local Page".into();
    let mut local_panel = Panel::from_content(
        PanelId(500),
        local_ws,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(local_br)),
    );
    local_panel.local_id = "local-br-1".into();
    app.board.panels.push(local_panel);
    app.board.workspace_mut(local_ws).expect("ws").add_panel(PanelId(500));
    let cat = app.next_sync_catalog().expect("catalog");
    let pub_br = cat
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "local-br-1")
        .expect("pub br");
    assert!(pub_br.browser.is_some());
    assert_eq!(
        pub_br.summary.browser_meta.as_ref().map(|m| m.url.as_str()),
        Some("https://example.com/local")
    );

    let mut rp = mk_panel(
        ("studio", "w1", "br-remote"),
        "Remote",
        SyncPanelKind::Browser,
        0,
        ([20.0, 60.0], [800.0, 500.0]),
    );
    rp.browser_meta = Some(horizon_core::sync::SyncBrowserPanelMeta {
        url: "https://example.com/remote".into(),
        page_title: "Remote".into(),
        loading: false,
        viewport_width: 1_280,
        viewport_height: 720,
        can_go_back: false,
        can_go_forward: false,
        browser_host_ref: Some(horizon_core::sync::SyncBrowserHostRef {
            ssh_target: "untrusted@other-host".into(),
            profile: "work".into(),
            page_id: "page-9".into(),
        }),
        engine: 0,
        available_engines: Vec::new(),
        viewport_control: 0,
        handoff: None,
    });
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Web", 0, [0.0, 0.0], 0)],
        panels: vec![rp],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let mir_id = app
        .sync
        .panels
        .get(&("studio".into(), "br-remote".into()))
        .expect("mir")
        .0;
    let mir_panel = app.board.panel(mir_id).expect("panel");
    assert!(mir_panel.transient && mir_panel.kind == PanelKind::Browser);
    assert!(mir_panel.browser().is_some_and(BrowserPanelState::is_sync_mirror));
    assert!(!mir_panel.browser().is_some_and(BrowserPanelState::is_remote_host));

    app.sync_visible_and_paged_mirrors();
    assert!(app.sync.browser_watches.is_empty());
    app.panel_screen_rects.insert(
        mir_id,
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
    );
    app.sync_visible_and_paged_mirrors();
    assert_eq!(app.sync.browser_watches.len(), 1);
    assert_eq!(
        (
            app.sync.browser_watches[0].max_width,
            app.sync.browser_watches[0].max_height
        ),
        (800, 496)
    );
    app.panel_screen_rects.remove(&mir_id);
    app.sync_visible_and_paged_mirrors();
    assert!(app.sync.browser_watches.is_empty() && app.sync.visible.is_empty());
}

#[test]
fn matching_browser_host_ref_stays_on_sync_mirror_without_colliding_on_panel_actor() {
    let (tmp, mut app) = test_app();
    app.template_config.browser_host.ssh_target = Some("peters@browser-vm.invalid".into());
    app.template_config.browser_host.profile = Some("work".into());
    attach_stub_subscriber(&mut app, &tmp, "d3");

    let make_summary = |online: bool, rev: u64, panel_id: &str| {
        let mut rp = mk_panel(
            ("studio", "w1", panel_id),
            "App",
            SyncPanelKind::Browser,
            0,
            ([20.0, 60.0], [800.0, 500.0]),
        );
        rp.browser_meta = Some(horizon_core::sync::SyncBrowserPanelMeta {
            url: "https://example.com/app".into(),
            page_title: "App".into(),
            loading: false,
            viewport_width: 1_280,
            viewport_height: 720,
            can_go_back: false,
            can_go_forward: false,
            browser_host_ref: Some(horizon_core::sync::SyncBrowserHostRef {
                ssh_target: "peters@browser-vm.invalid".into(),
                profile: "work".into(),
                page_id: "page-1".into(),
            }),
            engine: 0,
            available_engines: Vec::new(),
            viewport_control: 0,
            handoff: None,
        });
        SyncBoardSummary {
            store_id: "s1".into(),
            board_rev: rev,
            nodes: vec![mk_node("studio", "Studio", online)],
            workspaces: vec![mk_ws("studio", "w1", "Web", 0, [0.0, 0.0], 0)],
            panels: vec![rp],
            machines: Vec::new(),
            agent_models: Vec::new(),
        }
    };
    let wake = app.output_wake.clone();

    for (online, rev, panel_id) in [(true, 1, "br-online"), (false, 2, "br-offline")] {
        let sum = make_summary(online, rev, panel_id);
        assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
        let pid = app
            .sync
            .panels
            .get(&("studio".into(), panel_id.into()))
            .expect("mirror")
            .0;
        let panel = app.board.panel(pid).expect("panel");
        assert!(panel.browser().is_some_and(BrowserPanelState::is_sync_mirror));
        assert!(!panel.browser().is_some_and(BrowserPanelState::is_remote_host));

        app.panel_screen_rects.insert(
            pid,
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 496.0)),
        );
        app.sync_visible_and_paged_mirrors();
        assert!(app.sync.visible.is_empty() && app.sync.browser_watches.len() == 1);
        app.panel_screen_rects.remove(&pid);
    }
}

#[test]
fn catalog_publishes_empty_workspaces_order_layout_and_device_panels_excluding_transient() {
    let (_tmp, mut app) = test_app();
    let ws_zeta = app.board.create_workspace_at("Zeta", [0.0, 0.0]);
    let ws_alpha = app.board.create_workspace_at("Alpha", [0.0, 800.0]);
    let ws_mike = app.board.create_workspace_at("Mike", [1_500.0, 0.0]);
    let _ws_empty = app.board.create_workspace_at("Empty", [2_500.0, 40.0]);
    let ws_remote_empty = app.board.create_workspace_at("RemoteEmpty", [3_500.0, 40.0]);
    app.board.workspace_mut(ws_remote_empty).expect("ws").transient = true;

    add_local_terminal(&mut app, ws_zeta, 10, "p-z-2", "colors", ([20.0, 60.0], [900.0, 420.0]));
    add_local_terminal(
        &mut app,
        ws_zeta,
        11,
        "p-z-1",
        "scroll",
        ([940.0, 60.0], [420.0, 600.0]),
    );
    add_local_device(
        &mut app,
        ws_mike,
        12,
        "p-vnc",
        "lab-vnc",
        ([1_520.0, 60.0], [640.0, 480.0]),
    );
    add_local_terminal(
        &mut app,
        ws_alpha,
        13,
        "p-a-1",
        "bash-input",
        ([20.0, 860.0], [700.0, 360.0]),
    );

    let cat1 = app.next_sync_catalog().expect("initial catalog");
    assert_eq!(
        cat1.workspaces
            .iter()
            .map(|w| (w.name.as_str(), w.sort_order, [w.position_x, w.position_y]))
            .collect::<Vec<_>>(),
        vec![
            ("Zeta", 0, [0.0, 0.0]),
            ("Alpha", 1, [0.0, 800.0]),
            ("Mike", 2, [1_500.0, 0.0]),
            ("Empty", 3, [2_500.0, 40.0]),
        ]
    );
    assert_eq!(
        cat1.panels
            .iter()
            .map(|p| (
                p.summary.name.as_str(),
                p.summary.kind,
                p.summary.sort_order,
                [p.summary.position_x, p.summary.position_y],
                [p.summary.width, p.summary.height],
            ))
            .collect::<Vec<_>>(),
        vec![
            ("colors", SyncPanelKind::Command as i32, 0, [20.0, 60.0], [900.0, 420.0]),
            (
                "scroll",
                SyncPanelKind::Command as i32,
                1,
                [940.0, 60.0],
                [420.0, 600.0]
            ),
            (
                "bash-input",
                SyncPanelKind::Command as i32,
                0,
                [20.0, 860.0],
                [700.0, 360.0]
            ),
            (
                "lab-vnc",
                SyncPanelKind::Device as i32,
                0,
                [1_520.0, 60.0],
                [640.0, 480.0]
            ),
        ]
    );
    assert!(app.next_sync_catalog().is_none());
}

#[test]
fn catalog_fingerprint_triggers_republish_on_layout_resize_reorder_and_workspace_move() {
    let (_tmp, mut app) = test_app();
    let ws_zeta = app.board.create_workspace_at("Zeta", [0.0, 0.0]);
    let ws_empty = app.board.create_workspace_at("Empty", [2_500.0, 40.0]);
    let p_colors = add_local_terminal(&mut app, ws_zeta, 10, "p-z-2", "colors", ([20.0, 60.0], [900.0, 420.0]));
    let p_scroll = add_local_terminal(
        &mut app,
        ws_zeta,
        11,
        "p-z-1",
        "scroll",
        ([940.0, 60.0], [420.0, 600.0]),
    );
    assert!(app.next_sync_catalog().is_some());

    app.board.arrange_workspace(ws_zeta, WorkspaceLayout::Rows);
    let cat_rows = app.next_sync_catalog().expect("republish after Rows");
    let rows_pos: Vec<[f32; 2]> = cat_rows
        .panels
        .iter()
        .map(|p| [p.summary.position_x, p.summary.position_y])
        .collect();
    assert_ne!(rows_pos, vec![[20.0, 60.0], [940.0, 60.0]]);

    assert!(app.board.resize_panel(p_colors, [777.0, 555.0]));
    let cat_resize = app.next_sync_catalog().expect("republish after resize");
    let c_sum = &cat_resize
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "p-z-2")
        .expect("colors")
        .summary;
    assert_eq!([c_sum.width, c_sum.height], [777.0, 555.0]);

    app.board.workspace_mut(ws_zeta).expect("ws").panels = vec![p_scroll, p_colors];
    let cat_reorder = app.next_sync_catalog().expect("republish after panel reorder");
    let z_order: Vec<(&str, u32)> = cat_reorder
        .panels
        .iter()
        .map(|p| (p.summary.name.as_str(), p.summary.sort_order))
        .collect();
    assert_eq!(z_order, vec![("scroll", 0), ("colors", 1)]);

    app.board.workspace_mut(ws_empty).expect("ws").position = [3_100.0, 220.0];
    let cat_ws_move = app.next_sync_catalog().expect("republish after ws move");
    let empty_ws = cat_ws_move
        .workspaces
        .iter()
        .find(|w| w.name == "Empty")
        .expect("empty");
    assert_eq!([empty_ws.position_x, empty_ws.position_y], [3_100.0, 220.0]);
}

#[test]
fn reconcile_preserves_order_full_layout_live_updates_and_restart_determinism() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-order");

    let sum1 = rig_board_summary(1, [0.0, 0.0], ([20.0, 60.0], [900.0, 420.0]), false);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum1, &mut app.board, &wake));

    let snap1 = board_layout_snapshot(&app.board);
    assert_eq!(
        snap1,
        vec![
            (
                "Zeta".into(),
                [0.0, 0.0],
                vec![
                    ("colors".into(), [20.0, 60.0], [900.0, 420.0]),
                    ("scroll".into(), [940.0, 60.0], [420.0, 600.0]),
                ],
            ),
            (
                "Alpha".into(),
                [0.0, 800.0],
                vec![("bash-input".into(), [20.0, 860.0], [700.0, 360.0])],
            ),
            (
                "Mike".into(),
                [1_500.0, 0.0],
                vec![("ticker".into(), [1_520.0, 60.0], [400.0, 200.0])],
            ),
            ("Empty".into(), [2_500.0, 0.0], vec![]),
        ]
    );

    let sum2 = rig_board_summary(2, [40.0, 120.0], ([60.0, 180.0], [640.0, 500.0]), true);
    assert!(app.sync.reconcile(&app.template_config, &sum2, &mut app.board, &wake));
    let snap2 = board_layout_snapshot(&app.board);
    assert_eq!(snap2[0].1, [40.0, 120.0]);
    assert_eq!(
        snap2[0].2,
        vec![
            ("scroll".into(), [940.0, 60.0], [420.0, 600.0]),
            ("colors".into(), [60.0, 180.0], [640.0, 500.0]),
        ]
    );

    let (tmp2, mut restarted) = test_app();
    attach_stub_subscriber(&mut restarted, &tmp2, "away-restart");
    let wake2 = restarted.output_wake.clone();
    assert!(
        restarted
            .sync
            .reconcile(&restarted.template_config, &sum2, &mut restarted.board, &wake2)
    );
    assert_eq!(board_layout_snapshot(&restarted.board), snap2);
}

#[test]
fn reconcile_creates_and_renders_placeholders_for_non_terminal_non_browser_panels() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-placeholder");

    let sum = SyncBoardSummary {
        store_id: "store-ph".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        workspaces: vec![mk_ws("rig-home", "ws-1", "Lab", 0, [0.0, 0.0], 2)],
        panels: vec![
            mk_panel(
                ("rig-home", "ws-1", "p-vnc"),
                "Pi VNC",
                SyncPanelKind::Device,
                0,
                ([20.0, 60.0], [640.0, 480.0]),
            ),
            mk_panel(
                ("rig-home", "ws-1", "p-fut"),
                "Notes",
                SyncPanelKind::Unspecified,
                1,
                ([680.0, 60.0], [500.0, 400.0]),
            ),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.board.panels.len(), 2);

    let vnc_id = app
        .sync
        .panels
        .get(&("rig-home".into(), "p-vnc".into()))
        .expect("vnc")
        .0;
    let fut_id = app
        .sync
        .panels
        .get(&("rig-home".into(), "p-fut".into()))
        .expect("fut")
        .0;
    let vnc = app.board.panel(vnc_id).expect("vnc panel");
    assert!(vnc.transient && vnc.kind == PanelKind::Device && vnc.terminal().is_none() && vnc.device().is_none());
    let vnc_ph = vnc.sync_placeholder().expect("vnc placeholder");
    assert_eq!(
        (vnc_ph.kind_label.as_str(), vnc_ph.message.as_str()),
        ("Device", SYNC_PLACEHOLDER_MESSAGE)
    );

    let fut = app.board.panel(fut_id).expect("fut panel");
    assert!(fut.transient && fut.terminal().is_none());
    let fut_ph = fut.sync_placeholder().expect("fut placeholder");
    assert_eq!(
        (fut_ph.kind_label.as_str(), fut_ph.message.as_str()),
        ("Unknown", SYNC_PLACEHOLDER_MESSAGE)
    );

    app.sync_visible_and_paged_mirrors();
    assert!(app.sync.visible.is_empty() && app.sync.browser_watches.is_empty());

    let ctx = Context::default();
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::Vec2::new(1_400.0, 900.0),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(raw, |ui| {
        app.render_panels(ui);
    });
    output.textures_delta.clear();
}

#[test]
fn reconcile_home_panel_close_removes_panel_and_preserves_live_empty_workspace() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-close");
    let wake = app.output_wake.clone();

    let mut sum = SyncBoardSummary {
        store_id: "store-close".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        workspaces: vec![mk_ws("rig-home", "ws-z", "Zeta", 0, [0.0, 0.0], 1)],
        panels: vec![
            mk_panel(
                ("rig-home", "ws-z", "p1"),
                "colors",
                SyncPanelKind::Command,
                0,
                ([20.0, 60.0], [900.0, 420.0]),
            ),
            mk_panel(
                ("rig-home", "ws-z", "p2"),
                "scroll",
                SyncPanelKind::Command,
                1,
                ([940.0, 60.0], [420.0, 600.0]),
            ),
        ],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!((app.board.workspaces.len(), app.board.panels.len()), (1, 2));

    sum.panels.retain(|p| p.panel_id != "p2");
    sum.board_rev = 2;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!((app.board.workspaces.len(), app.board.panels.len()), (1, 1));
    assert_eq!(app.board.panels[0].title, "colors");

    sum.panels.clear();
    sum.board_rev = 3;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!((app.board.workspaces.len(), app.board.panels.len()), (1, 0));
    assert!(app.board.workspaces[0].transient);

    assert!(!app.sync.reap_closed(&mut app.board));
    assert_eq!(app.board.workspaces.len(), 1);

    sum.workspaces.clear();
    sum.board_rev = 4;
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert!(app.board.workspaces.is_empty());
}

#[test]
fn sync_draft_edits_identity_live_preserves_zero_idle_and_starts_dual_runtime_from_single_token() {
    let ctx = Context::default();
    let (tmp, mut app) = test_app();
    app.sync.cfg_gen.0 = tmp.path().join(".horizon");

    app.sync.draft.node_id = "bad space".into();
    app.apply_sync_draft_and_connect(&ctx);
    assert!(app.sync.status_error.is_some());
    assert!(app.template_config.sync.node_id.is_empty());
    assert!(app.sync.worker.0.is_none());

    app.sync.draft.hub_url.clear();
    app.sync.draft.node_id = "studio-box".into();
    app.sync.draft.device_id = "dev-studio-1".into();
    app.apply_sync_draft_and_connect(&ctx);
    assert!(app.sync.status_error.is_none());
    assert_eq!(app.template_config.sync.node_id, "studio-box");
    assert_eq!(app.template_config.sync.device_id, "dev-studio-1");
    assert!(app.sync.worker.0.is_none());
    let has_sync_files = std::fs::read_dir(&app.sync.cfg_gen.0)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("sync-"));
    assert!(!has_sync_files);

    app.sync.draft.hub_url = "ws://127.0.0.1:9/sync".into();
    app.sync.draft.node_id = "studio-box-2".into();
    app.sync.draft.device_id = "dev-studio-2".into();
    let gen_before = app.sync.cfg_gen.2;
    app.apply_sync_draft_and_connect(&ctx);
    assert!(app.sync.status_error.is_none());
    assert_eq!(app.template_config.sync.node_id, "studio-box-2");
    assert_eq!(app.template_config.sync.device_id, "dev-studio-2");
    assert_eq!(app.sync.cfg_gen.2, gen_before + 1);
    assert!(app.sync.flags[0]);
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));

    let root = tmp.path().join("dual-home");
    Config::write_sync_token(&root, false, "tok_0123456789abcdef0123456789abcdef").expect("write token");
    let cfg = Config {
        sync: SyncConfig {
            hub_url: "ws://127.0.0.1:9/sync".into(),
            node_id: "dual-node".into(),
            device_id: "dev-dual".into(),
            ..SyncConfig::default()
        },
        ..Config::default()
    };
    let ((publisher, subscriber), has_tok, err, pinned) = start_pair(&root, &cfg, None);
    assert!(has_tok && err.is_none() && pinned.is_none());
    assert!(publisher.is_none() && subscriber.is_some());
    stop_old_pair((publisher, subscriber));

    let legacy_cfg = Config {
        sync: SyncConfig {
            hub_url: "ws://127.0.0.1:9/sync".into(),
            ..SyncConfig::default()
        },
        ..Config::default()
    };
    let (expected_legacy_node, expected_legacy_dev) = legacy_cfg.sync.legacy_default_identity();
    let ((legacy_publisher, legacy_subscriber), leg_has_tok, leg_err, leg_pinned) =
        start_pair(&root, &legacy_cfg, None);
    assert!(leg_has_tok && leg_err.is_none());
    assert!(legacy_publisher.is_none() && legacy_subscriber.is_some());
    assert_eq!(leg_pinned, Some((expected_legacy_node, expected_legacy_dev.clone())));
    assert!(root.join(format!("sync-cache-{expected_legacy_dev}.sqlite")).exists());
    stop_old_pair((legacy_publisher, legacy_subscriber));

    let mut pub_only = cfg.clone();
    pub_only.sync.subscribe_remote = false;
    let ((only_publisher, only_subscriber), only_has_tok, only_err, only_pinned) = start_pair(&root, &pub_only, None);
    assert!(only_has_tok && only_err.is_none() && only_pinned.is_none());
    assert!(only_publisher.is_some() && only_subscriber.is_none());
    stop_old_pair((only_publisher, only_subscriber));

    let cfg_generation = app.sync.cfg_gen.2;
    assert!(app.sync.send_op(
        Some(&ctx),
        CtrlOp::StartFallbackPublisher(cfg_generation, root, Box::new(cfg))
    ));
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.sync.pub_sub.0.is_none() && Instant::now() < deadline {
        app.sync.drain_events();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(app.sync.pub_sub.0.is_some());
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn sync_toolbar_and_popover_surface_refused_connection_errors() {
    use super::ui::popover::popover_sync_status;
    use super::ui::toolbar::toolbar_sync_presentation;
    use super::ui::{SyncStatusInput, SyncVisualState};

    let status = |busy, configured, online, live_nodes, has_rows, error| SyncStatusInput {
        busy,
        configured,
        online,
        live_nodes,
        has_rows,
        error,
    };
    assert_eq!(
        toolbar_sync_presentation(status(false, false, false, 0, false, None)),
        (SyncVisualState::Offline, "Sync".into())
    );
    assert_eq!(
        toolbar_sync_presentation(status(false, true, false, 0, false, Some("HTTP error: 401"))),
        (SyncVisualState::Error, "Sync · Error".into())
    );
    assert_eq!(
        toolbar_sync_presentation(status(false, true, true, 1, true, Some("identity_mismatch"))),
        (SyncVisualState::Error, "Sync · Error".into())
    );
    assert_eq!(
        toolbar_sync_presentation(status(true, true, false, 0, false, Some("err"))),
        (SyncVisualState::Connecting, "Sync…".into())
    );
    assert_eq!(
        toolbar_sync_presentation(status(false, true, true, 2, true, None)),
        (SyncVisualState::Online, "Sync · 2".into())
    );
    assert_eq!(
        popover_sync_status(status(false, true, false, 0, false, Some("HTTP error: 401"))),
        (SyncVisualState::Error, "Error")
    );
    assert_eq!(
        popover_sync_status(status(false, true, true, 0, false, None)),
        (SyncVisualState::Online, "Connected")
    );

    let (tmp, mut app) = test_app();
    let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let closed_addr = closed_listener.local_addr().expect("addr");
    drop(closed_listener);
    let url = format!("ws://{closed_addr}/sync");
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let mut s_cfg = SyncSubscriberConfig::new(
        &url,
        auth,
        tmp.path().join("err.db"),
        "d-err",
        "Err",
        SyncDeviceRole::Full,
    );
    (s_cfg.reconnect_min, s_cfg.reconnect_max, s_cfg.poll_interval) = (
        Duration::from_millis(40),
        Duration::from_millis(120),
        Duration::from_millis(15),
    );
    app.sync.pub_sub.1 = Some(SyncSubscriber::start(s_cfg).expect("sub"));
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.sync.active_error().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(app.sync.active_error().is_some());
    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}

#[test]
fn synced_terminal_mirror_uses_summary_dimensions_and_scrollback_meter() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "d4");

    let mut rp = mk_panel(
        ("studio", "w1", "wide-term"),
        "wide",
        SyncPanelKind::Shell,
        0,
        ([20.0, 60.0], [520.0, 340.0]),
    );
    (rp.rows, rp.cols, rp.epoch) = (71, 273, 1);
    (rp.scrollback_limit, rp.history_lines) = (24_000, 2_968);
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Build", 0, [0.0, 0.0], 0)],
        panels: vec![rp],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let pid = app
        .sync
        .panels
        .get(&("studio".into(), "wide-term".into()))
        .expect("mirror panel")
        .0;
    let term = app.board.panel(pid).expect("panel").terminal().expect("terminal");
    assert!(term.is_synced_mirror());
    assert_eq!((term.rows(), term.cols()), (71, 273));
    assert_eq!(term.history_meter_counts(), (2_968, 24_000));

    app.board.panel_mut(pid).expect("panel").resize(17, 61, 8, 16);
    let term = app.board.panel(pid).expect("panel").terminal().expect("terminal");
    assert_eq!((term.rows(), term.cols()), (71, 273));
}

#[test]
fn catalog_conversation_assets_skip_dot_fallback_and_republish_on_attach() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let pid = app
        .board
        .create_panel(
            horizon_core::PanelOptions {
                name: Some("Agent".into()),
                kind: PanelKind::Claude,
                ..horizon_core::PanelOptions::default()
            },
            ws,
        )
        .expect("create panel");
    app.board.panel_mut(pid).expect("panel").launch_cwd = None;

    let cat1 = app.next_sync_catalog().expect("initial catalog");
    let reg1 = cat1.panels.iter().find(|p| p.summary.name == "Agent").expect("agent");
    assert_eq!(reg1.file_working_dir, Some(std::path::PathBuf::from(".")));
    assert!(reg1.conversation_assets.allow_local_resolution);
    assert_eq!(reg1.conversation_assets.launch_cwd, None);
    assert!(reg1.conversation_assets.attached_files.is_empty());

    let attached = std::path::PathBuf::from("/home/demo/attached/shot.png");
    app.board
        .panel_mut(pid)
        .expect("panel")
        .record_attached_file(attached.clone());
    let cat2 = app
        .next_sync_catalog()
        .expect("republish catalog when attached_files changes");
    let reg2 = cat2.panels.iter().find(|p| p.summary.name == "Agent").expect("agent");
    assert_eq!(reg2.conversation_assets.attached_files, vec![attached]);
}
