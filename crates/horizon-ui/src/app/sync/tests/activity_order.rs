use std::time::Instant;

use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, WorkspaceActivityGroup};

use super::super::board_mode::BoardViewMode;
use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};
use crate::app::HorizonApp;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// A full minute, so the relative ages in the tests are exact.
const NOW: i64 = 1_800_000_000_000;

fn ms(millis: i64) -> u64 {
    u64::try_from(millis).expect("positive time")
}

#[test]
fn home_catalog_publishes_panel_activity_rounded_up_to_a_minute() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let launched = NOW - HOUR + 12_345;
    for (id, kind, local_id) in [
        (801, PanelKind::Claude, "p-agent"),
        (802, PanelKind::Browser, "p-browser"),
    ] {
        let mut panel = Panel::from_content(
            PanelId(id),
            ws,
            kind,
            PanelContent::Browser(Box::new(BrowserPanelState::inert())),
        );
        panel.local_id = local_id.into();
        panel.launched_at_millis = launched;
        app.board.panels.push(panel);
        app.board.workspace_mut(ws).expect("workspace").panels.push(PanelId(id));
    }

    let t0 = Instant::now();
    let catalog = app.next_sync_catalog_at(t0).expect("initial catalog");
    let time_of = |panel_id: &str| {
        catalog
            .panels
            .iter()
            .find(|reg| reg.summary.panel_id == panel_id)
            .unwrap_or_else(|| panic!("missing {panel_id}"))
            .summary
            .last_activity_at_ms
    };
    assert_eq!(time_of("p-agent"), ms(NOW - HOUR + MINUTE));
    assert_eq!(time_of("p-browser"), 0, "a quiet browser panel has no activity time");

    // Unchanged activity does not publish again.
    assert!(app.next_sync_catalog_at(t0).is_none());
}

/// Makes an away device with the two mirror workspaces of one home. `local_launch` gives the
/// local start times of the mirror panels: they are different on each away device.
fn away_device(
    name: &str,
    home_activity: [u64; 2],
    local_launch: [i64; 2],
) -> (tempfile::TempDir, HorizonApp, Vec<String>) {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, name);

    let rect = ([20.0, 60.0], [520.0, 340.0]);
    let mut first = mk_panel(("studio", "w1", "agent-1"), "Claude", SyncPanelKind::Claude, 0, rect);
    first.last_activity_at_ms = home_activity[0];
    let mut second = mk_panel(("studio", "w2", "agent-2"), "Claude", SyncPanelKind::Claude, 0, rect);
    second.last_activity_at_ms = home_activity[1];
    let summary = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![
            mk_ws("studio", "w1", "Alpha", 0, [0.0, 0.0], 0),
            mk_ws("studio", "w2", "Beta", 1, [900.0, 0.0], 1),
        ],
        panels: vec![first, second],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(
        app.sync
            .reconcile(&app.template_config, &summary, &mut app.board, &wake)
    );

    for (remote_id, launched_at_millis) in ["agent-1", "agent-2"].into_iter().zip(local_launch) {
        let pid = app
            .sync
            .panels
            .get(&("studio".into(), remote_id.into()))
            .expect("mirror panel")
            .0;
        app.board.panel_mut(pid).expect("panel").launched_at_millis = launched_at_millis;
    }

    let ctx = egui::Context::default();
    app.switch_board_view_mode(&ctx, BoardViewMode::RemoteNode("studio".into()));
    app.refresh_sidebar_rows(Instant::now());
    app.refresh_workspace_order_at(&ctx, NOW);
    let order = app
        .sidebar_chrome
        .order
        .groups()
        .iter()
        .flat_map(|bucket| bucket.workspaces.iter())
        .map(|id| app.board.workspace(*id).expect("workspace").name.clone())
        .collect();
    (tmp, app, order)
}

#[test]
fn away_devices_order_mirror_workspaces_by_home_activity_not_local_start_time() {
    // On the home, Beta was active 5 minutes ago and Alpha 3 hours ago.
    let home_activity = [ms(NOW - 3 * HOUR), ms(NOW - 5 * MINUTE)];
    // The laptop connected a minute ago, and the desktop two hours ago, in another order.
    let (_laptop_tmp, laptop, laptop_order) = away_device("d-laptop", home_activity, [NOW - MINUTE, NOW - 2 * MINUTE]);
    let (_desktop_tmp, desktop, desktop_order) =
        away_device("d-desktop", home_activity, [NOW - 2 * HOUR, NOW - 4 * HOUR]);

    assert_eq!(laptop_order.len(), 2);
    assert_eq!(laptop_order, desktop_order, "each away device shows the same order");
    assert!(
        laptop_order[0].contains("Beta"),
        "newest home activity first: {laptop_order:?}"
    );
    for app in [&laptop, &desktop] {
        let groups: Vec<_> = app.sidebar_chrome.order.groups().iter().map(|b| b.group).collect();
        assert_eq!(
            groups,
            [WorkspaceActivityGroup::ActiveNow, WorkspaceActivityGroup::EarlierToday]
        );
    }
}

#[test]
fn away_device_keeps_local_activity_when_the_home_publishes_no_activity_time() {
    // An older home sends no activity time: the away device uses its own times as before.
    let (_tmp, _app, order) = away_device("d-old-home", [0, 0], [NOW - MINUTE, NOW - 2 * HOUR]);
    assert_eq!(order.len(), 2);
    assert!(order[0].contains("Alpha"), "local times decide: {order:?}");
}
