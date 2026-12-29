use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookEvent, PromptDetail, TurnLedger, TurnState};
use horizon_core::sync::{SyncAgentUpdateWait, SyncAttention, SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelView, SYNC_PROMPT_LABEL_INPUT, Terminal};

use super::super::prompt::format_prompt_detail_tooltip;
use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};
use crate::app::HorizonApp;
use crate::app::agent_updates::UpdateWait;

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

fn add_agent_panel(app: &mut HorizonApp, local_id: &str) -> PanelId {
    let ws = app.board.create_workspace("Work");
    let id = PanelId(702);
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 100);
    let mut panel = Panel::from_content(id, ws, PanelKind::Claude, PanelContent::Terminal(term));
    panel.local_id = local_id.into();
    panel.set_view(PanelView::Terminal);
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("workspace").add_panel(id);
    id
}

#[test]
fn home_catalog_publishes_throttles_and_clears_prompt_detail() {
    let (_tmp, mut app) = test_app();
    add_agent_panel(&mut app, "p-prompt-1");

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
fn failed_turn_keeps_attention_without_a_local_or_synced_prompt() {
    let (_tmp, mut app) = test_app();
    let local_id = "p-failure";
    let id = add_agent_panel(&mut app, local_id);
    let mut ledger = TurnLedger::default();
    ledger.apply(&hook_event("UserPromptSubmit", "pr-1", None, None), 1_000);
    ledger.apply(
        &hook_event("PermissionRequest", "pr-1", Some("Bash"), Some("tu-1")),
        1_100,
    );
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_100);
    app.attention.set_prompt_detail_for_test(
        local_id,
        PromptDetail {
            detail: "cargo test".into(),
            tool: "Bash".into(),
            harmless: true,
        },
    );
    app.agent_updates.set_wait_for_test(id, Some(UpdateWait::NeedsYou));
    let now = Instant::now();
    let before = app.next_sync_catalog_at(now).expect("permission");
    let request = &before.panels[0];
    let prompt = request.active_prompt.as_ref().expect("permission prompt");
    assert_eq!(
        app.panel_prompt_state(id).expect("local permission").prompt_id,
        prompt.prompt_id
    );
    assert!(request.summary.prompt_harmless);
    assert_eq!(request.summary.agent_update_wait, SyncAgentUpdateWait::NeedsYou as i32);

    // Both states show Needs you. The earlier detail is still in the worker cache.
    ledger.apply(&hook_event("StopFailure", "pr-1", None, None), 1_200);
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_200);
    let after = app
        .next_sync_catalog_at(now)
        .expect("prompt end bypasses the detail throttle");
    let failed = &after.panels[0];
    assert_eq!(failed.summary.attention, SyncAttention::NeedsYou as i32);
    assert_eq!(failed.summary.attention_updated_at_ms, 1_200);
    assert!(failed.active_prompt.is_none());
    assert!(failed.prompt_menu.is_none());
    assert_eq!(failed.summary.prompt_detail, "");
    assert_eq!(failed.summary.prompt_tool, "");
    assert!(!failed.summary.prompt_harmless);
    assert!(app.panel_prompt_state(id).is_none());
    assert_eq!(app.agent_updates.wait_for(id), Some(UpdateWait::NeedsYou));
    assert_eq!(app.agent_update_wait(app.board.panel(id).expect("panel")), None);
    assert_eq!(failed.summary.agent_update_wait, SyncAgentUpdateWait::None as i32);
    assert!(app.next_sync_catalog_at(now).is_none());
    assert!(app.note_attention_look(local_id));
    let seen = app.next_sync_catalog_at(now).expect("seen");
    assert_eq!(seen.panels[0].summary.attention, SyncAttention::Idle as i32);
    assert!(seen.panels[0].active_prompt.is_none());

    ledger.apply(&hook_event("UserPromptSubmit", "pr-2", None, None), 1_300);
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_300);
    let retry = app.next_sync_catalog_at(now).expect("next turn");
    assert_eq!(retry.panels[0].summary.attention, SyncAttention::Working as i32);
    assert_eq!(
        retry.panels[0].summary.agent_update_wait,
        SyncAgentUpdateWait::None as i32
    );
    assert!(retry.panels[0].active_prompt.is_none());

    app.attention.set_prompt_detail_for_test(
        local_id,
        PromptDetail {
            detail: "Which color?".into(),
            tool: "Elicitation".into(),
            harmless: false,
        },
    );
    ledger.apply(&hook_event("Elicitation", "pr-2", None, Some("tu-2")), 1_400);
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_400);
    let next = app.next_sync_catalog_at(now).expect("real question");
    let question = next.panels[0].active_prompt.as_ref().expect("question");
    assert_ne!(question.prompt_id, prompt.prompt_id);
    assert_eq!(next.panels[0].summary.prompt_detail, "Which color?");
    assert!(!next.panels[0].summary.prompt_harmless);
    assert_eq!(question.label, horizon_core::SYNC_PROMPT_LABEL_QUESTION);
    assert_eq!(
        next.panels[0].summary.agent_update_wait,
        SyncAgentUpdateWait::NeedsYou as i32
    );
    assert_eq!(
        app.panel_prompt_state(id).expect("local question").prompt_id,
        question.prompt_id
    );
}

#[test]
fn a_blocked_turn_without_a_cause_or_id_differs_from_a_failure_at_the_same_time() {
    let (_tmp, mut app) = test_app();
    let local_id = "p-failure";
    let id = add_agent_panel(&mut app, local_id);
    let mut ledger = TurnLedger::default();
    ledger.session_id = "session".into();
    ledger.updated_at_millis = 1_000;
    ledger.state = TurnState::Working;
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_000);
    ledger.updated_at_millis = 1_100;
    ledger.state = TurnState::Failed;
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_100);
    let failed = app.next_sync_catalog().expect("unseen failure");
    assert_eq!(failed.panels[0].summary.attention, SyncAttention::NeedsYou as i32);
    assert!(failed.panels[0].active_prompt.is_none());
    assert!(app.panel_prompt_state(id).is_none());

    ledger.state = TurnState::Blocked;
    app.attention
        .board_mut_for_test()
        .observe_ledger(local_id, &ledger, 1_100);
    let blocked = app.next_sync_catalog().expect("only prompt availability changed");
    let prompt = blocked.panels[0].active_prompt.as_ref().expect("generic prompt");
    assert_eq!(prompt.label, SYNC_PROMPT_LABEL_INPUT);
    assert_eq!(
        app.panel_prompt_state(id).expect("local reply").prompt_id,
        prompt.prompt_id
    );
    assert!(app.next_sync_catalog().is_none());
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
    rp.attention = SyncAttention::NeedsYou as i32;
    rp.active_prompt_id = "prompt:agent-1:1".into();
    rp.active_prompt_label = "Approve agent action?".into();
    rp.prompt_detail = "cargo test -p horizon-core".into();
    rp.prompt_tool = "Bash".into();
    rp.prompt_harmless = true;
    let mut sum = SyncBoardSummary {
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

    assert!(app.panel_prompt_state(pid).is_some());
    sum.board_rev += 1;
    sum.panels[0].active_prompt_id.clear();
    sum.panels[0].active_prompt_label.clear();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    let remote = app.sync.remote_state(pid).expect("same panel after failure");
    assert_eq!(remote.attention, horizon_core::Attention::NeedsYou);
    assert_eq!(remote.prompt_detail, "");
    assert_eq!(remote.prompt_tool, "");
    assert!(!remote.prompt_harmless);
    assert!(app.panel_prompt_state(pid).is_none());
    assert_eq!(app.panel_prompt_bar_height(pid), 0.0);

    // Multi-line question with numbered options keeps all option lines in the away tooltip.
    let menu = "Pick target\n1. main\n2. staging\n3. release\n4. hotfix\n5. canary";
    assert_eq!(
        format_prompt_detail_tooltip("AskUserQuestion", menu).as_deref(),
        Some("AskUserQuestion: Pick target\n1. main\n2. staging\n3. release\n4. hotfix\n5. canary")
    );
}
