use std::time::{Duration, Instant};

use horizon_core::agent_work::AgentContextUse;
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind};

use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};

const END_MS: u64 = 1_796_904_300_000;

#[test]
fn home_catalog_publishes_the_context_use_of_an_agent_panel_and_each_change_after_the_turn() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let mut panel = Panel::from_content(
        PanelId(711),
        ws,
        PanelKind::Claude,
        PanelContent::Browser(Box::new(BrowserPanelState::inert())),
    );
    panel.local_id = "p-context-1".into();
    app.board.panels.push(panel);

    let t0 = Instant::now();
    let initial = app.next_sync_catalog_at(t0).expect("initial catalog");
    assert_eq!(initial.panels[0].summary.agent_context_tokens, 0);
    assert_eq!(initial.panels[0].summary.agent_cache_expires_at_ms, 0);

    app.attention.set_context_use_for_test(
        "p-context-1",
        AgentContextUse {
            context_tokens: 230_677,
            cache_expires_at_ms: Some(END_MS),
        },
    );
    let first = app
        .next_sync_catalog_at(t0 + Duration::from_millis(100))
        .expect("the first context publishes");
    assert_eq!(first.panels[0].summary.agent_context_tokens, 230_677);
    assert_eq!(first.panels[0].summary.agent_cache_expires_at_ms, END_MS);
    assert!(
        app.next_sync_catalog_at(t0 + Duration::from_millis(200)).is_none(),
        "an unchanged context causes no publication"
    );

    // The panel does not work, so the next value goes out at once, also without a cache time.
    app.attention.set_context_use_for_test(
        "p-context-1",
        AgentContextUse {
            context_tokens: 46_965,
            cache_expires_at_ms: None,
        },
    );
    let compacted = app
        .next_sync_catalog_at(t0 + Duration::from_millis(300))
        .expect("a compaction publishes");
    assert_eq!(compacted.panels[0].summary.agent_context_tokens, 46_965);
    assert_eq!(compacted.panels[0].summary.agent_cache_expires_at_ms, 0);
}

#[test]
fn away_mirror_panel_shows_the_context_readout_that_the_home_published() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "d-context");

    let panel = |tokens: u64, end: u64| {
        let mut rp = mk_panel(
            ("studio", "w1", "agent-1"),
            "Claude",
            SyncPanelKind::Claude,
            0,
            ([20.0, 60.0], [520.0, 340.0]),
        );
        rp.agent_context_tokens = tokens;
        rp.agent_cache_expires_at_ms = end;
        rp
    };
    let summary = |board_rev: u64, rp| SyncBoardSummary {
        store_id: "s1".into(),
        board_rev,
        nodes: vec![mk_node("studio", "Studio", true)],
        workspaces: vec![mk_ws("studio", "w1", "Work", 0, [0.0, 0.0], 0)],
        panels: vec![rp],
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary(1, panel(230_677, END_MS)),
        &mut app.board,
        &wake
    ));
    let pid = app
        .sync
        .panels
        .get(&("studio".into(), "agent-1".into()))
        .expect("mirror panel")
        .0;

    let readout = app
        .sync
        .remote_state(pid)
        .and_then(|remote| remote.context.clone())
        .expect("readout");
    let warm = readout.chip(END_MS - 1);
    assert_eq!((warm.text, warm.cold), ("231k", false));
    let cold = readout.chip(END_MS);
    assert_eq!((cold.text, cold.cold), ("231k cold", true));
    assert_eq!(
        readout.details_value(END_MS + 12 * 60_000),
        "231k tokens, prompt cache ended 12 min ago"
    );

    // A home that stops sending the size removes the readout.
    assert!(app.sync.reconcile(
        &app.template_config,
        &summary(2, panel(0, END_MS)),
        &mut app.board,
        &wake
    ));
    assert!(
        app.sync
            .remote_state(pid)
            .is_some_and(|remote| remote.context.is_none())
    );
}
