use std::time::{Duration, Instant};

use horizon_core::agent_work::AgentBrief;
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind};

use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};

#[test]
fn home_catalog_fingerprint_changes_with_brief_and_throttles_brief_only_updates() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let mut panel = Panel::from_content(
        PanelId(701),
        ws,
        PanelKind::Claude,
        PanelContent::Browser(Box::new(BrowserPanelState::inert())),
    );
    panel.local_id = "p-brief-1".into();
    app.board.panels.push(panel);

    let t0 = Instant::now();
    let initial = app.next_sync_catalog_at(t0).expect("initial catalog");
    assert_eq!(initial.panels[0].summary.brief_goal, "");

    // First brief publishes immediately.
    app.attention.set_brief_for_test(
        "p-brief-1",
        AgentBrief {
            goal: "Ship brief".into(),
            now: "Edit catalog.rs".into(),
            result: String::new(),
        },
    );
    let first = app
        .next_sync_catalog_at(t0 + Duration::from_millis(100))
        .expect("first brief publishes");
    assert_eq!(first.panels[0].summary.brief_goal, "Ship brief");
    assert_eq!(first.panels[0].summary.brief_now, "Edit catalog.rs");

    // Rapid brief-only update within 2 s is throttled.
    app.attention.set_brief_for_test(
        "p-brief-1",
        AgentBrief {
            goal: "Ship brief".into(),
            now: "Bash cargo test".into(),
            result: String::new(),
        },
    );
    assert!(
        app.next_sync_catalog_at(t0 + Duration::from_millis(900)).is_none(),
        "brief-only update within 2 s must be throttled"
    );

    // Once 2 s elapse after the last brief publish, the new brief publishes.
    let second = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_150))
        .expect("brief publishes after 2 s throttle");
    assert_eq!(second.panels[0].summary.brief_now, "Bash cargo test");
}

#[test]
fn away_mirror_panel_exposes_synced_brief() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "d-brief");

    let mut rp = mk_panel(
        ("studio", "w1", "agent-1"),
        "Claude",
        SyncPanelKind::Claude,
        0,
        ([20.0, 60.0], [520.0, 340.0]),
    );
    rp.brief_goal = "Ship brief".into();
    rp.brief_now = "Edit catalog.rs".into();
    rp.brief_result = String::new();
    let sum = SyncBoardSummary {
        store_id: "s1".into(),
        board_rev: 1,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Work", 0, [0.0, 0.0], 0)],
        panels: vec![rp],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let pid = app
        .sync
        .panels
        .get(&("studio".into(), "agent-1".into()))
        .expect("mirror panel")
        .0;
    let panel = app.board.panel(pid).expect("panel");
    let brief = app.panel_brief(panel).expect("synced brief");
    assert_eq!(brief.goal, "Ship brief");
    assert_eq!(brief.now, "Edit catalog.rs");
    assert_eq!(brief.result, "");
}
