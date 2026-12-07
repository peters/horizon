use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookEvent, PromptDetail, TurnLedger};
use horizon_core::sync::{SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, Terminal};

use super::super::prompt::format_prompt_detail_tooltip;
use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};

fn hook_event(event_name: &str, prompt_id: &str, tool_name: Option<&str>, tool_use_id: Option<&str>) -> HookEvent {
    HookEvent {
        session_id: "sess-prompt-1".into(),
        prompt_id: Some(prompt_id.into()),
        hook_event_name: event_name.into(),
        tool_name: tool_name.map(str::to_owned),
        tool_use_id: tool_use_id.map(str::to_owned),
        ..HookEvent::default()
    }
}

#[test]
fn home_catalog_publishes_throttles_and_clears_prompt_detail() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 100);
    let mut panel = Panel::from_content(PanelId(702), ws, PanelKind::Claude, PanelContent::Terminal(term));
    panel.local_id = "p-prompt-1".into();
    app.board.panels.push(panel);

    let mut ledger = TurnLedger::default();
    ledger.apply(&hook_event("UserPromptSubmit", "pr-1", None, None), 1_000);
    ledger.apply(&hook_event("PreToolUse", "pr-1", Some("Bash"), Some("tu-1")), 1_100);
    ledger.apply(
        &hook_event("PermissionRequest", "pr-1", Some("Bash"), Some("tu-1")),
        1_200,
    );
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("p-prompt-1", &ledger, 1_200);
    app.attention.set_prompt_detail_for_test(
        "p-prompt-1",
        PromptDetail {
            detail: "cargo test -p horizon-core".into(),
            tool: "Bash".into(),
            harmless: true,
        },
    );

    let t0 = Instant::now();
    let first = app.next_sync_catalog_at(t0).expect("initial prompt catalog");
    assert!(first.panels[0].active_prompt.is_some());
    assert_eq!(first.panels[0].summary.prompt_detail, "cargo test -p horizon-core");
    assert_eq!(first.panels[0].summary.prompt_tool, "Bash");
    assert!(first.panels[0].summary.prompt_harmless);

    // Rapid detail-only update within 2 s is throttled.
    app.attention.set_prompt_detail_for_test(
        "p-prompt-1",
        PromptDetail {
            detail: "git push origin main".into(),
            tool: "Bash".into(),
            harmless: false,
        },
    );
    assert!(
        app.next_sync_catalog_at(t0 + Duration::from_millis(800)).is_none(),
        "detail-only update within 2 s must be throttled"
    );

    // Once 2 s elapse, the updated prompt detail publishes.
    let second = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_100))
        .expect("prompt detail publishes after 2 s throttle");
    assert_eq!(second.panels[0].summary.prompt_detail, "git push origin main");
    assert_eq!(second.panels[0].summary.prompt_tool, "Bash");
    assert!(!second.panels[0].summary.prompt_harmless);

    // When the prompt ends (PostToolUse -> Working), prompt detail clears immediately.
    ledger.apply(&hook_event("PostToolUse", "pr-1", Some("Bash"), Some("tu-1")), 2_000);
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("p-prompt-1", &ledger, 2_000);
    let cleared = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_200))
        .expect("prompt end publishes immediately");
    assert!(cleared.panels[0].active_prompt.is_none());
    assert_eq!(cleared.panels[0].summary.prompt_detail, "");
    assert_eq!(cleared.panels[0].summary.prompt_tool, "");
    assert!(!cleared.panels[0].summary.prompt_harmless);
}

#[test]
fn away_mirror_panel_stores_synced_prompt_detail_and_formats_tooltip() {
    let (tmp, mut app) = test_app();
    attach_stub_subscriber(&mut app, &tmp, "d-prompt");

    let mut rp = mk_panel(
        ("studio", "w1", "agent-1"),
        "Claude",
        SyncPanelKind::Claude,
        0,
        ([20.0, 60.0], [520.0, 340.0]),
    );
    rp.active_prompt_id = "prompt:agent-1:1".into();
    rp.active_prompt_label = "Approve agent action?".into();
    rp.prompt_detail = "cargo test -p horizon-core".into();
    rp.prompt_tool = "Bash".into();
    rp.prompt_harmless = true;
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
    let remote = app.sync.remote_state(pid).expect("remote state");
    assert_eq!(remote.prompt_detail, "cargo test -p horizon-core");
    assert_eq!(remote.prompt_tool, "Bash");
    assert!(remote.prompt_harmless);
    assert_eq!(
        format_prompt_detail_tooltip(&remote.prompt_tool, &remote.prompt_detail).as_deref(),
        Some("Bash: cargo test -p horizon-core")
    );

    // Multi-line question with numbered options keeps all option lines in the away tooltip.
    let menu = "Pick target\n1. main\n2. staging\n3. release\n4. hotfix\n5. canary";
    assert_eq!(
        format_prompt_detail_tooltip("AskUserQuestion", menu).as_deref(),
        Some("AskUserQuestion: Pick target\n1. main\n2. staging\n3. release\n4. hotfix\n5. canary")
    );
}
