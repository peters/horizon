//! A home of an older version can still publish a panel of an agent that this device no longer supports.

use super::*;

#[test]
fn a_panel_of_a_removed_agent_on_an_older_home_shows_a_placeholder_beside_the_other_panels() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "away-older-home");
    let rect = ([20.0, 60.0], [640.0, 480.0]);
    let mut panels = vec![mk_panel(("rig-home", "ws-1", "p-pi"), "Pi", SyncPanelKind::Pi, 0, rect)];
    for (panel_id, raw, sort_order) in [("p-first", 5, 1), ("p-second", 7, 2)] {
        panels.push(SyncPanelSummary {
            kind: raw,
            ..mk_panel(
                ("rig-home", "ws-1", panel_id),
                "Old agent",
                SyncPanelKind::Unspecified,
                sort_order,
                rect,
            )
        });
    }
    let sum = SyncBoardSummary {
        store_id: "store-older-home".into(),
        board_rev: 1,
        nodes: vec![mk_node("rig-home", "rig-home", true)],
        workspaces: vec![mk_ws("rig-home", "ws-1", "Lab", 0, [0.0, 0.0], 3)],
        panels,
        machines: Vec::new(),
        agent_models: Vec::new(),
    };
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    assert_eq!(app.board.panels.len(), 3);

    let panel = |id: &str| {
        let panel_id = app.sync.panels[&("rig-home".to_owned(), id.to_owned())].0;
        app.board.panel(panel_id).expect("panel")
    };
    assert!(panel("p-pi").terminal().is_some(), "the other panel keeps its mirror");
    for id in ["p-first", "p-second"] {
        let old = panel(id);
        assert!(old.transient && old.terminal().is_none());
        assert_eq!(old.title, "Old agent");
        assert!(!old.kind.is_agent(), "no agent control applies to {id}");
        let placeholder = old.sync_placeholder().expect("placeholder");
        assert_eq!(
            (placeholder.kind_label.as_str(), placeholder.message.as_str()),
            ("Unknown", SYNC_PLACEHOLDER_MESSAGE)
        );
    }
}
