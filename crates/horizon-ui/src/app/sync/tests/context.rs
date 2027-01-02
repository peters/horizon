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

#[test]
fn agy_session_context_reaches_the_home_catalog_and_the_away_readout() {
    let (temp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let mut panel = Panel::from_content(
        PanelId(712),
        ws,
        PanelKind::Agy,
        PanelContent::Browser(Box::new(BrowserPanelState::inert())),
    );
    panel.local_id = "p-agy".into();
    panel.set_session_binding(Some(horizon_core::AgentSessionBinding::new(
        PanelKind::Agy,
        "main".into(),
        None,
        None,
        None,
    )));
    app.board.panels.push(panel);

    let logs = temp
        .path()
        .join(".gemini/antigravity-cli/brain/main/.system_generated/logs");
    std::fs::create_dir_all(&logs).expect("log directory");
    let request = serde_json::json!({
        "type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","step_index":2,
        "model":"gemini-4-neon-high","input_tokens":1003,"cache_read_tokens":230_000,
        "tool_calls":[{"name":"run_command","args":{"CommandLine":"gh pr create --fill"}}]
    });
    let result = serde_json::json!({
        "type":"GENERIC","source":"MODEL","status":"DONE","step_index":3,"exit_code":0,
        "content":"Command exited with code 0.\nCommand output:\nhttps://github.com/example/garden/pull/42\n"
    });
    std::fs::write(logs.join("transcript_full.jsonl"), format!("{request}\n{result}\n")).expect("log");

    let ctx = egui::Context::default();
    app.refresh_attention(&ctx);
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.attention.reads() {
        assert!(Instant::now() < deadline, "the session read must complete");
        app.apply_attention_reads(&ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
    let links = app
        .attention
        .linked_pull_requests()
        .get("p-agy")
        .expect("PR for the same panel");
    assert_eq!(links.len(), 1);
    let pr = &links.entries()[0];
    assert_eq!((pr.repository.as_str(), pr.number), ("example/garden", 42));

    let catalog = app.next_sync_catalog_at(Instant::now()).expect("home catalog");
    let summary = &catalog.panels[0].summary;
    assert_eq!(summary.agent_model, "gemini-4-neon");
    assert_eq!(summary.agent_effort, "high");
    assert_eq!(summary.agent_context_tokens, 231_003);
    assert_eq!(summary.agent_cache_expires_at_ms, 0);

    let remote = super::super::RemoteMirrorState::from_summary(summary);
    let model = remote.model_in_use.expect("away model");
    assert_eq!(model.model, "gemini-4-neon");
    assert_eq!(model.effort, "high");
    let readout = remote.context.expect("away context");
    let chip = readout.chip(END_MS);
    assert_eq!((chip.text, chip.cold), ("231k", false));
    assert_eq!(readout.details_value(END_MS), "231k tokens");
}
