use std::time::Instant;

use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncAgentUpdateWait, SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind};

use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};
use crate::app::HorizonApp;
use crate::app::agent_updates::UpdateWait;

fn displayed_wait(app: &HorizonApp, id: PanelId) -> Option<UpdateWait> {
    app.agent_update_wait(app.board.panel(id).expect("panel"))
}

#[test]
fn home_catalog_publishes_agent_update_wait_and_changes_fingerprint_only_on_change() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.ensure_workspace();
    let mut panel = Panel::from_content(
        PanelId(101),
        ws,
        PanelKind::Claude,
        PanelContent::Browser(Box::new(BrowserPanelState::inert())),
    );
    panel.local_id = "p-claude".into();
    app.board.panels.push(panel);
    app.board
        .workspace_mut(ws)
        .expect("workspace")
        .panels
        .push(PanelId(101));

    let t0 = Instant::now();
    let wait_of = |catalog: &horizon_core::sync::SyncNodeCatalog| {
        catalog
            .panels
            .iter()
            .find(|reg| reg.summary.panel_id == "p-claude")
            .expect("panel")
            .summary
            .agent_update_wait
    };

    // Initially no update waits: publishes None (0) and steady state publishes nothing.
    let initial = app.next_sync_catalog_at(t0).expect("initial catalog");
    assert_eq!(wait_of(&initial), SyncAgentUpdateWait::None as i32);
    assert!(app.next_sync_catalog_at(t0).is_none());

    // Setting a wait changes the fingerprint and publishes once.
    app.agent_updates
        .set_wait_for_test(PanelId(101), Some(UpdateWait::Working));
    assert_eq!(displayed_wait(&app, PanelId(101)), Some(UpdateWait::Working));
    let working = app.next_sync_catalog_at(t0).expect("working wait republishes");
    assert_eq!(wait_of(&working), SyncAgentUpdateWait::Working as i32);
    assert!(app.next_sync_catalog_at(t0).is_none(), "steady state publishes nothing");

    // Changing the reason changes the fingerprint and publishes once.
    app.agent_updates
        .set_wait_for_test(PanelId(101), Some(UpdateWait::BackgroundWork));
    let bg = app.next_sync_catalog_at(t0).expect("background wait republishes");
    assert_eq!(wait_of(&bg), SyncAgentUpdateWait::BackgroundWork as i32);
    assert!(app.next_sync_catalog_at(t0).is_none());

    // Clearing the wait changes the fingerprint and publishes None (0).
    app.agent_updates.set_wait_for_test(PanelId(101), None);
    assert_eq!(displayed_wait(&app, PanelId(101)), None);
    let cleared = app.next_sync_catalog_at(t0).expect("cleared wait republishes");
    assert_eq!(wait_of(&cleared), SyncAgentUpdateWait::None as i32);
    assert!(app.next_sync_catalog_at(t0).is_none());
}

#[test]
fn away_device_keeps_agent_update_wait_for_mirror_panel_and_clears_when_none() {
    let (tmp, mut app) = test_app();
    // Even with restart_updated_agents off on the away device, it keeps the home's hint.
    app.template_config.features.restart_updated_agents = false;
    attach_stub_subscriber(&mut app, &tmp, "d-away");

    let rect = ([20.0, 60.0], [520.0, 340.0]);
    let summary_with = |rev: u64, wait: i32| {
        let mut panel = mk_panel(("studio", "w1", "agent-1"), "Claude", SyncPanelKind::Claude, 0, rect);
        panel.agent_update_wait = wait;
        SyncBoardSummary {
            store_id: "s1".into(),
            board_rev: rev,
            nodes: vec![mk_node("studio", "Studio", true)],
            workspaces: vec![mk_ws("studio", "w1", "Work", 0, [0.0, 0.0], 0)],
            panels: vec![panel],
            machines: Vec::new(),
            agent_models: Vec::new(),
        }
    };

    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary_with(1, SyncAgentUpdateWait::NeedsYou as i32),
        &mut app.board,
        &wake
    ));
    let mirror_pid = app
        .sync
        .panels
        .get(&("studio".into(), "agent-1".into()))
        .expect("mirror panel")
        .0;
    assert_eq!(displayed_wait(&app, mirror_pid), Some(UpdateWait::NeedsYou));

    // Updated reason propagates to the mirror panel.
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary_with(2, SyncAgentUpdateWait::Focused as i32),
        &mut app.board,
        &wake
    ));
    assert_eq!(displayed_wait(&app, mirror_pid), Some(UpdateWait::Focused));

    // Unknown wire values map to None.
    assert!(
        app.sync
            .reconcile(&app.template_config, &summary_with(3, 99), &mut app.board, &wake)
    );
    assert_eq!(displayed_wait(&app, mirror_pid), None);

    // Explicit None clears the wait.
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary_with(4, SyncAgentUpdateWait::IdleTooShort as i32),
        &mut app.board,
        &wake
    ));
    assert_eq!(displayed_wait(&app, mirror_pid), Some(UpdateWait::IdleTooShort));
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary_with(5, SyncAgentUpdateWait::None as i32),
        &mut app.board,
        &wake
    ));
    assert_eq!(displayed_wait(&app, mirror_pid), None);
}
