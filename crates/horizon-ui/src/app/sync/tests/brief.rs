use std::time::{Duration, Instant};

use horizon_core::agent_work::{AgentBrief, HookEvent, TurnLedger};
use horizon_core::browser::BrowserPanelState;
use horizon_core::sync::{SyncAttention, SyncBoardSummary, SyncPanelKind};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind};

use super::{attach_stub_subscriber, mk_node, mk_panel, mk_ws, test_app};

fn stop_event(prompt_id: &str, background_tasks: u32) -> HookEvent {
    HookEvent {
        session_id: "sess-bg-1".into(),
        prompt_id: Some(prompt_id.into()),
        hook_event_name: "Stop".into(),
        background_tasks: Some(background_tasks),
        ..HookEvent::default()
    }
}

fn prompt_event(prompt_id: &str) -> HookEvent {
    HookEvent {
        session_id: "sess-bg-1".into(),
        prompt_id: Some(prompt_id.into()),
        hook_event_name: "UserPromptSubmit".into(),
        ..HookEvent::default()
    }
}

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

fn claude_panel_app(local_id: &str) -> (tempfile::TempDir, crate::app::HorizonApp) {
    let (tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let mut panel = Panel::from_content(
        PanelId(702),
        ws,
        PanelKind::Claude,
        PanelContent::Browser(Box::new(BrowserPanelState::inert())),
    );
    panel.local_id = local_id.into();
    app.board.panels.push(panel);
    (tmp, app)
}

fn observe_event(app: &mut crate::app::HorizonApp, ledger: &mut TurnLedger, event: &HookEvent, at_ms: i64) -> bool {
    ledger.apply(event, at_ms);
    app.attention
        .board_mut_for_test()
        .observe_ledger("p-bg-1", ledger, at_ms)
}

#[test]
fn home_catalog_publishes_background_job_count_in_brief_now_and_republishes_on_change() {
    let (_tmp, mut app) = claude_panel_app("p-bg-1");
    let mut ledger = TurnLedger::default();
    let _ = observe_event(&mut app, &mut ledger, &prompt_event("pr-1"), 1_000);
    let _ = observe_event(&mut app, &mut ledger, &stop_event("pr-1", 0), 1_100);

    let t0 = Instant::now();
    // Zero background jobs and non-Background attention leave brief_now empty.
    let zero = app.next_sync_catalog_at(t0).expect("initial catalog");
    assert_eq!(zero.panels[0].summary.attention, SyncAttention::Done as i32);
    assert_eq!(zero.panels[0].summary.brief_now, "");

    // One background job with empty brief_now publishes "1 background job" without storing it in session brief.
    assert!(observe_event(&mut app, &mut ledger, &stop_event("pr-1", 1), 1_200));
    let one = app
        .next_sync_catalog_at(t0 + Duration::from_millis(100))
        .expect("one job catalog");
    assert_eq!(one.panels[0].summary.attention, SyncAttention::Background as i32);
    assert_eq!(one.panels[0].summary.brief_now, "1 background job");
    assert_eq!(app.attention.brief("p-bg-1"), None);
    assert_eq!(app.panel_brief(&app.board.panels[0]), None);

    // Three background jobs with a session brief whose now is empty preserves goal and result.
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: String::new(),
            result: "Started checks".into(),
        },
    );
    assert!(observe_event(&mut app, &mut ledger, &stop_event("pr-1", 3), 1_300));
    let three = app
        .next_sync_catalog_at(t0 + Duration::from_millis(200))
        .expect("three jobs catalog");
    assert_eq!(three.panels[0].summary.brief_goal, "Check tide offsets");
    assert_eq!(three.panels[0].summary.brief_now, "3 background jobs");
    assert_eq!(three.panels[0].summary.brief_result, "Started checks");
    assert_eq!(
        app.panel_brief(&app.board.panels[0]).map(|brief| brief.now.as_str()),
        Some(""),
        "desktop session brief keeps empty now"
    );

    // Count drops from 3 to 2 within the 2 s brief throttle window and republishes immediately.
    assert!(observe_event(&mut app, &mut ledger, &stop_event("pr-1", 2), 1_400));
    let two = app
        .next_sync_catalog_at(t0 + Duration::from_millis(300))
        .expect("republish immediately when background job count changes from 3 to 2");
    assert_eq!(two.panels[0].summary.brief_now, "2 background jobs");
    assert!(
        app.next_sync_catalog_at(t0 + Duration::from_millis(400)).is_none(),
        "unchanged count does not republish"
    );

    // An existing brief_now stays even while Background with 2 jobs.
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: "Edit buoy.rs".into(),
            result: String::new(),
        },
    );
    let with_now = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_500))
        .expect("existing brief_now publishes after throttle");
    assert_eq!(with_now.panels[0].summary.brief_now, "Edit buoy.rs");

    // Clearing brief_now restores the count, and leaving Background clears it immediately.
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: String::new(),
            result: "Started checks".into(),
        },
    );
    let restored = app
        .next_sync_catalog_at(t0 + Duration::from_millis(4_600))
        .expect("restored background job count");
    assert_eq!(restored.panels[0].summary.brief_now, "2 background jobs");

    assert!(observe_event(&mut app, &mut ledger, &prompt_event("pr-2"), 1_500));
    let working = app
        .next_sync_catalog_at(t0 + Duration::from_millis(4_700))
        .expect("leaving Background clears background job count immediately");
    assert_eq!(working.panels[0].summary.attention, SyncAttention::Working as i32);
    assert_eq!(working.panels[0].summary.brief_now, "");
}

#[test]
fn entering_background_within_brief_throttle_publishes_job_count_in_same_pass() {
    let (_tmp, mut app) = claude_panel_app("p-bg-1");
    let mut ledger = TurnLedger::default();
    let _ = observe_event(&mut app, &mut ledger, &prompt_event("pr-1"), 1_000);
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: "Run tide checks".into(),
            result: String::new(),
        },
    );

    let t0 = Instant::now();
    let working = app.next_sync_catalog_at(t0).expect("working catalog");
    assert_eq!(working.panels[0].summary.attention, SyncAttention::Working as i32);
    assert_eq!(working.panels[0].summary.brief_now, "Run tide checks");

    // Enter Background less than 2 s after the last brief publish, with an empty current `now`.
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: String::new(),
            result: "Started checks".into(),
        },
    );
    assert!(observe_event(&mut app, &mut ledger, &stop_event("pr-1", 2), 1_200));
    let background = app
        .next_sync_catalog_at(t0 + Duration::from_millis(200))
        .expect("background catalog publishes in the same pass");
    assert_eq!(background.panels[0].summary.attention, SyncAttention::Background as i32);
    assert_eq!(background.panels[0].summary.brief_goal, "Check tide offsets");
    assert_eq!(background.panels[0].summary.brief_now, "2 background jobs");
    assert_eq!(background.panels[0].summary.brief_result, "Started checks");

    // Same when the session brief becomes empty right as the panel enters Background.
    assert!(observe_event(&mut app, &mut ledger, &prompt_event("pr-2"), 1_300));
    app.attention.set_brief_for_test(
        "p-bg-1",
        AgentBrief {
            goal: "Check tide offsets".into(),
            now: "Build buoy".into(),
            result: String::new(),
        },
    );
    let working2 = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_300))
        .expect("second working catalog");
    assert_eq!(working2.panels[0].summary.brief_now, "Build buoy");

    app.attention.set_brief_for_test("p-bg-1", AgentBrief::default());
    assert!(observe_event(&mut app, &mut ledger, &stop_event("pr-2", 2), 1_400));
    let background2 = app
        .next_sync_catalog_at(t0 + Duration::from_millis(2_500))
        .expect("background catalog with empty brief publishes in the same pass");
    assert_eq!(
        background2.panels[0].summary.attention,
        SyncAttention::Background as i32
    );
    assert_eq!(background2.panels[0].summary.brief_goal, "");
    assert_eq!(background2.panels[0].summary.brief_now, "2 background jobs");
}
