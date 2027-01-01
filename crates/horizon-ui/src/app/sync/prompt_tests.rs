use egui::{Pos2, Rect, Vec2};
use horizon_core::agent_work::{BlockedCause, TurnLedger, TurnState};
use horizon_core::sync::{
    SyncAgentTurn, SyncAttention, SyncBoardSummary, SyncDeviceRole, SyncNodeSummary, SyncPanelKind, SyncPanelSummary,
    SyncPromptAction, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{Attention, Panel, PanelContent, PanelId, PanelKind, ReportedTurn, Terminal};

use super::VIEW_AND_APPROVE_NOTICE;
use crate::app::HorizonApp;
use crate::app::panels::conversation_body::turn_above_field;
use crate::app::test_support::test_app;
use crate::primary_selection::PrimarySelectionPaste;
use crate::test_egui::DiscardTextures;

fn start_test_subscriber(tmp: &tempfile::TempDir, name: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let auth = SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef");
    let cfg = SyncSubscriberConfig::new(
        "ws://127.0.0.1:9/sync",
        auth,
        tmp.path().join(format!("{name}.sqlite")),
        name,
        "Away",
        role,
    );
    SyncSubscriber::start(cfg).expect("subscriber")
}

fn remote_panel(
    node_id: &str,
    ws_id: &str,
    panel_id: &str,
    name: &str,
    kind: SyncPanelKind,
    attention: SyncAttention,
    updated_at_ms: u64,
) -> SyncPanelSummary {
    let mut p = SyncPanelSummary::default();
    (p.node_id, p.workspace_id, p.panel_id) = (node_id.into(), ws_id.into(), panel_id.into());
    (p.name, p.kind, p.attention, p.attention_updated_at_ms) =
        (name.into(), kind as i32, attention as i32, updated_at_ms);
    p
}

fn summary_with_panels(panels: Vec<SyncPanelSummary>, rev: u64) -> SyncBoardSummary {
    let mut node = SyncNodeSummary::default();
    (node.node_id, node.display_name, node.online) = ("studio".into(), "Studio".into(), true);
    let mut ws = SyncWorkspaceSummary::default();
    (ws.node_id, ws.workspace_id, ws.name) = ("studio".into(), "ws-1".into(), "Agents".into());
    let mut sum = SyncBoardSummary::default();
    (sum.store_id, sum.board_rev, sum.nodes, sum.workspaces, sum.panels) =
        ("store-1".into(), rev, vec![node], vec![ws], panels);
    sum
}

fn sample_mirrored_agent_panels() -> Vec<SyncPanelSummary> {
    let mut p_needs = remote_panel(
        "studio",
        "ws-1",
        "p-claude",
        "Fix sync",
        SyncPanelKind::Claude,
        SyncAttention::NeedsYou,
        1_700_000_000,
    );
    p_needs.active_prompt_id = "prompt:p-claude:1700000000".into();
    p_needs.active_prompt_label = "Approve agent action?".into();
    let p_work = remote_panel(
        "studio",
        "ws-1",
        "p-codex",
        "Refactor hub",
        SyncPanelKind::Codex,
        SyncAttention::Working,
        1_700_005_000,
    );
    let p_done = remote_panel(
        "studio",
        "ws-1",
        "p-pi",
        "Write tests",
        SyncPanelKind::Pi,
        SyncAttention::Done,
        1_700_010_000,
    );
    let p_shell = remote_panel(
        "studio",
        "ws-1",
        "p-shell",
        "Shell",
        SyncPanelKind::Shell,
        SyncAttention::Idle,
        0,
    );
    vec![p_needs, p_work, p_done, p_shell]
}

#[test]
fn publisher_catalog_emits_attention_timestamp_and_active_prompt_for_needs_you_agent() {
    let (_tmp, mut app) = test_app();
    let ws = app.board.create_workspace("Work");
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 100);
    let mut panel = Panel::from_content(PanelId(400), ws, PanelKind::Claude, PanelContent::Terminal(term));
    panel.local_id = "claude-local-1".into();
    panel.transient = false;
    app.board.panels.push(panel);
    app.board.workspace_mut(ws).expect("ws").add_panel(PanelId(400));

    let mut ledger = TurnLedger::default();
    ledger.session_id = "sess-1".into();
    ledger.prompt_id = Some("turn-1".into());
    ledger.state = TurnState::Blocked;
    ledger.updated_at_millis = 1_700_000_123;
    ledger.state_changed_at_millis = 1_700_000_123;
    ledger.blocked_cause = Some(BlockedCause::Permission);
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("claude-local-1", &ledger, 1_700_000_200);

    let cat = app.next_sync_catalog().expect("catalog");
    let reg = cat
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "claude-local-1")
        .expect("published agent panel");
    assert_eq!(reg.summary.attention, SyncAttention::NeedsYou as i32);
    assert_eq!(reg.summary.attention_updated_at_ms, 1_700_000_123);
    let prompt = reg.active_prompt.as_ref().expect("active prompt");
    assert_eq!(prompt.prompt_id, "prompt:claude-local-1:1700000123:0");
    assert_eq!(prompt.label, "Approve agent action?");
    assert_eq!(prompt.approve_bytes, b"1");
    assert_eq!(prompt.reject_bytes, b"\x1b");

    // Moving back to Working clears active_prompt and emits a fresh catalog.
    let mut working = ledger;
    working.state = TurnState::Working;
    working.updated_at_millis = 1_700_000_500;
    working.state_changed_at_millis = 1_700_000_500;
    working.blocked_cause = None;
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("claude-local-1", &working, 1_700_000_600);
    let cat2 = app.next_sync_catalog().expect("updated catalog");
    let reg2 = cat2
        .panels
        .iter()
        .find(|p| p.summary.panel_id == "claude-local-1")
        .expect("published agent panel");
    assert_eq!(reg2.summary.attention, SyncAttention::Working as i32);
    assert_eq!(reg2.summary.attention_updated_at_ms, 1_700_000_500);
    assert!(reg2.active_prompt.is_none());
}

#[test]
fn mirrored_agent_panels_populate_workspaces_sidebar_and_attention_badges() {
    let ctx = egui::Context::default();
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, "sub-workspaces", SyncDeviceRole::Full));

    let mut panels = sample_mirrored_agent_panels();
    let sum = summary_with_panels(panels.clone(), 1);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync_board_mode_after_reconcile(&ctx, "away", &sum);

    let id_of = |pid: &str| app.sync.panels.get(&("studio".into(), pid.into())).expect("mirror").0;
    let (id_claude, id_codex, id_pi, id_shell) = (id_of("p-claude"), id_of("p-codex"), id_of("p-pi"), id_of("p-shell"));

    assert_eq!(
        app.panel_attention_of(app.board.panel(id_claude).expect("claude")),
        Attention::NeedsYou
    );
    assert_eq!(
        app.panel_attention_of(app.board.panel(id_codex).expect("codex")),
        Attention::Working
    );
    assert_eq!(
        app.panel_attention_of(app.board.panel(id_pi).expect("pi")),
        Attention::Done
    );
    assert_eq!(
        app.panel_attention_of(app.board.panel(id_shell).expect("shell")),
        Attention::Idle
    );

    let ws_id = app.board.panel(id_claude).expect("claude").workspace_id;
    assert!(app.is_workspace_visible_in_board_mode(ws_id));
    let ws_panels = &app.board.workspace(ws_id).expect("workspace").panels;
    assert!(ws_panels.contains(&id_claude));
    assert!(ws_panels.contains(&id_codex));
    assert!(ws_panels.contains(&id_pi));

    let rows = app.read_sidebar_rows();
    let ws_row = rows.get(&ws_id).expect("workspace row");
    assert_eq!(ws_row.attention, Attention::NeedsYou);
    assert_eq!((ws_row.waiting.needs_you, ws_row.waiting.done), (1, 1));

    let targets = app.attention_targets();
    assert!(
        targets
            .iter()
            .any(|t| t.panel == id_claude && t.attention == Attention::NeedsYou)
    );
    assert!(
        targets
            .iter()
            .any(|t| t.panel == id_pi && t.attention == Attention::Done)
    );

    // Transition Claude from NeedsYou -> Idle and confirm Workspaces sidebar badges update.
    panels[0].attention = SyncAttention::Idle as i32;
    panels[0].active_prompt_id.clear();
    panels[0].active_prompt_label.clear();
    let sum2 = summary_with_panels(panels, 2);
    let ver_before = app.sync.remote_attention_version();
    assert!(app.sync.reconcile(&app.template_config, &sum2, &mut app.board, &wake));
    assert!(app.sync.remote_attention_version() > ver_before);
    assert_eq!(
        app.panel_attention_of(app.board.panel(id_claude).expect("claude")),
        Attention::Idle
    );
    let rows_after = app.read_sidebar_rows();
    let ws_row_after = rows_after.get(&ws_id).expect("workspace row");
    assert_eq!(ws_row_after.attention, Attention::Done);
    assert_eq!((ws_row_after.waiting.needs_you, ws_row_after.waiting.done), (0, 1));

    // Switching to Local board mode hides remote mirror workspaces and panels from the sidebar.
    app.sync.board_mode.mode = super::super::board_mode::BoardViewMode::Local;
    app.refresh_workspace_order_at(&ctx, 1_700_070_000);
    assert!(!app.is_workspace_visible_in_board_mode(ws_id));
    assert!(
        !app.sidebar_chrome
            .order
            .groups()
            .iter()
            .any(|bucket| bucket.workspaces.contains(&ws_id))
    );
}

#[test]
fn remote_mirror_blocked_cause_matches_only_known_publisher_labels() {
    use super::RemoteMirrorState;
    use horizon_core::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION};

    let state_with_label = |label: &str| RemoteMirrorState {
        attention: Attention::NeedsYou,
        active_prompt_label: label.to_owned(),
        ..RemoteMirrorState::default()
    };
    assert_eq!(
        state_with_label(SYNC_PROMPT_LABEL_PERMISSION).blocked_cause(),
        Some(BlockedCause::Permission)
    );
    assert_eq!(
        state_with_label(SYNC_PROMPT_LABEL_QUESTION).blocked_cause(),
        Some(BlockedCause::Question)
    );
    assert_eq!(state_with_label(SYNC_PROMPT_LABEL_INPUT).blocked_cause(), None);
    assert_eq!(state_with_label("Custom untrusted prompt").blocked_cause(), None);
}

#[test]
fn detached_mirror_workspace_tracks_visibility_reaps_close_and_checks_casting() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, "sub-detached", SyncDeviceRole::Full));
    let p = remote_panel(
        "studio",
        "ws-1",
        "p-det",
        "Remote Build",
        SyncPanelKind::Shell,
        SyncAttention::Idle,
        0,
    );
    let sum = summary_with_panels(vec![p], 1);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let mir_id = app.sync.panels.get(&("studio".into(), "p-det".into())).expect("mir").0;
    let ws_id = app.board.panel(mir_id).expect("panel").workspace_id;
    let ws_local = app.board.workspace(ws_id).expect("ws").local_id.clone();

    // While attached, mirror is visible when present in root screen rects.
    app.panel_screen_rects.insert(
        mir_id,
        Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(600.0, 360.0)),
    );
    app.sync_visible_and_paged_mirrors();
    assert_eq!(app.sync.visible.len(), 1);

    // Detach the mirror workspace: visibility tracks the detached viewport's panel_screen_rects.
    app.detach_workspace(ws_id);
    app.panel_screen_rects.remove(&mir_id);
    app.detached_workspaces
        .get_mut(&ws_local)
        .expect("detached")
        .panel_screen_rects
        .insert(
            mir_id,
            Rect::from_min_size(Pos2::new(20.0, 40.0), Vec2::new(600.0, 360.0)),
        );
    app.sync_visible_and_paged_mirrors();
    assert_eq!(app.sync.visible.len(), 1);
    assert_eq!(app.sync.visible[0].panel_id, "p-det");

    #[cfg(target_os = "linux")]
    {
        let ctx = egui::Context::default();
        let panel_local = app.board.panel(mir_id).expect("panel").local_id.clone();
        let err = app
            .cast_source_rect(
                ws_id,
                &horizon_core::browser::manifest::cast::CastSource::Panel { id: panel_local },
                &ctx,
            )
            .expect_err("detached mirror panel cannot cast directly");
        assert!(err.contains("main Horizon window"));
    }

    // Closing the mirror panel from the detached window dismisses it, removes its stale detached
    // screen rect, and drops it from sync.visible while preserving the remote empty workspace (SYNC-01).
    app.board.close_panel(mir_id);
    assert!(app.reap_closed_sync_mirrors());
    assert!(app.sync.dismissed.contains(&("studio".into(), "p-det".into())));
    assert!(app.sync.visible.is_empty());
    assert!(
        !app.detached_workspaces
            .get(&ws_local)
            .expect("detached")
            .panel_screen_rects
            .contains_key(&mir_id)
    );

    // When the home workstation removes that workspace, reconcile + prune removes the detached entry.
    let mut empty_sum = summary_with_panels(Vec::new(), 2);
    empty_sum.workspaces.clear();
    assert!(
        app.sync
            .reconcile(&app.template_config, &empty_sum, &mut app.board, &wake)
    );
    app.prune_stale_detached_sync_workspaces();
    assert!(app.board.workspace(ws_id).is_none());
    assert!(!app.detached_workspaces.contains_key(&ws_local));
}

#[test]
fn view_and_approve_mirror_blocks_terminal_input_with_notice_while_allowing_prompt_actions() {
    let ctx = egui::Context::default();
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(
        &tmp,
        "sub-view-approve",
        SyncDeviceRole::ViewAndApprove,
    ));
    let mut p = remote_panel(
        "studio",
        "ws-1",
        "p-agent",
        "Claude",
        SyncPanelKind::Claude,
        SyncAttention::NeedsYou,
        1_700_000_000,
    );
    p.active_prompt_id = "prompt-approve-99".into();
    p.active_prompt_label = "Approve agent action?".into();
    let sum = summary_with_panels(vec![p], 1);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));

    let mir_id = app
        .sync
        .panels
        .get(&("studio".into(), "p-agent".into()))
        .expect("mir")
        .0;
    assert!(app.sync.is_mirror_input_blocked(mir_id));

    assert!(!app.paste_native_text_into_terminal(mir_id, "echo nope", false));
    assert_eq!(
        app.sync.notice.as_ref().map(|(msg, _)| msg.as_str()),
        Some(VIEW_AND_APPROVE_NOTICE)
    );
    app.sync.notice = None;
    app.deliver_primary_paste(
        &ctx,
        &PrimarySelectionPaste {
            panel_id: mir_id,
            text: "middle paste".into(),
        },
    );
    assert_eq!(
        app.sync.notice.as_ref().map(|(msg, _)| msg.as_str()),
        Some(VIEW_AND_APPROVE_NOTICE)
    );

    let _ = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = app.render_sync_prompt_bar(ui, mir_id, true);
            });
        })
        .discard_textures();
    app.dispatch_sync_prompt_action(
        "studio",
        "p-agent",
        SyncPromptAction::approve("prompt-approve-99"),
        &ctx,
    );
    let recs = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    assert_eq!(recs.len(), 1);
    assert_eq!(
        (recs[0].target_node_id.as_str(), recs[0].target_panel_id.as_str()),
        ("studio", "p-agent")
    );
}

fn collect_shape_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::epaint::Shape::Vec(children) => {
            for child in children {
                collect_shape_texts(child, out);
            }
        }
        _ => {}
    }
}

fn render_prompt_bar_texts(app: &mut HorizonApp, panel_id: PanelId) -> Vec<String> {
    let ctx = egui::Context::default();
    let output = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = app.render_sync_prompt_bar(ui, panel_id, true);
            });
        })
        .discard_textures();
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut texts);
    }
    texts
}

#[test]
fn prompt_bar_shows_approve_reject_only_for_permission_prompts_and_keeps_reply_for_all() {
    use horizon_core::{SYNC_PROMPT_LABEL_INPUT, SYNC_PROMPT_LABEL_PERMISSION, SYNC_PROMPT_LABEL_QUESTION};

    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(
        &tmp,
        "sub-prompt-bar",
        SyncDeviceRole::ViewAndApprove,
    ));
    let wake = app.output_wake.clone();

    let mut p = remote_panel(
        "studio",
        "ws-1",
        "p-agent",
        "Claude",
        SyncPanelKind::Claude,
        SyncAttention::NeedsYou,
        1_700_000_001,
    );
    p.active_prompt_id = "prompt:p-agent:1".into();
    p.active_prompt_label = SYNC_PROMPT_LABEL_PERMISSION.into();
    let sum_perm = summary_with_panels(vec![p.clone()], 1);
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_perm, &mut app.board, &wake)
    );
    let mir_id = app
        .sync
        .panels
        .get(&("studio".into(), "p-agent".into()))
        .expect("mir")
        .0;

    let perm_texts = render_prompt_bar_texts(&mut app, mir_id);
    assert!(perm_texts.iter().any(|t| t == "Allow"));
    assert!(perm_texts.iter().any(|t| t == "Deny"));
    assert!(!perm_texts.iter().any(|t| t == "Send"));

    // Question prompt omits Allow/Deny and keeps Reply + Send.
    p.active_prompt_id = "prompt:p-agent:2".into();
    p.active_prompt_label = SYNC_PROMPT_LABEL_QUESTION.into();
    let sum_question = summary_with_panels(vec![p.clone()], 2);
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_question, &mut app.board, &wake)
    );
    let question_texts = render_prompt_bar_texts(&mut app, mir_id);
    assert!(!question_texts.iter().any(|t| t == "Allow"));
    assert!(!question_texts.iter().any(|t| t == "Deny"));
    assert!(question_texts.iter().any(|t| t == "Send"));

    // Generic input prompt (cause == None) also omits Allow/Deny and keeps Reply + Send.
    p.active_prompt_id = "prompt:p-agent:3".into();
    p.active_prompt_label = SYNC_PROMPT_LABEL_INPUT.into();
    let sum_generic = summary_with_panels(vec![p], 3);
    assert!(
        app.sync
            .reconcile(&app.template_config, &sum_generic, &mut app.board, &wake)
    );
    let generic_texts = render_prompt_bar_texts(&mut app, mir_id);
    assert!(!generic_texts.iter().any(|t| t == "Allow"));
    assert!(!generic_texts.iter().any(|t| t == "Deny"));
    assert!(generic_texts.iter().any(|t| t == "Send"));
}

#[test]
fn an_agent_that_asks_on_its_own_full_screen_gets_no_prompt_bar() {
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, "sub-own-screen", SyncDeviceRole::Full));
    let wake = app.output_wake.clone();
    let mut p = remote_panel(
        "studio",
        "ws-1",
        "p-grok",
        "Grok",
        SyncPanelKind::Grok,
        SyncAttention::NeedsYou,
        1_700_000_001,
    );
    p.active_prompt_id = "prompt:p-grok:1".into();
    p.active_prompt_label = horizon_core::SYNC_PROMPT_LABEL_PERMISSION.into();
    let summary = summary_with_panels(vec![p], 1);
    assert!(
        app.sync
            .reconcile(&app.template_config, &summary, &mut app.board, &wake)
    );
    let id = app.sync.panels[&("studio".into(), "p-grok".into())].0;
    assert!(app.panel_prompt_state(id).is_some(), "a question in the usual rows");

    let terminal = app.board.panel(id).and_then(Panel::terminal).expect("mirror");
    let mut state = horizon_core::sync::SyncPanelMirrorState::new("studio", "p-grok");
    let mut snap = horizon_core::sync::SyncScreenSnapshot::default();
    (snap.node_id, snap.panel_id, snap.epoch, snap.screen_rev) = ("studio".into(), "p-grok".into(), 1, 1);
    (snap.rows, snap.cols, snap.lines) = (24, 80, vec!["3 Yes, proceed".to_owned()]);
    snap.input_modes = 1 << 8; // INPUT_MODE_ALT_SCREEN
    let _ = state.apply_screen_snapshot(&snap);
    let mirror = terminal.sync_mirror_for_test().expect("handle of the mirror");
    assert!(mirror.apply_mirror_state(&state));
    assert!(app.panel_prompt_state(id).is_none(), "its own screen");
}

#[test]
fn a_mirror_has_the_turn_of_a_full_screen_agent_only_from_a_home_that_reports_it() {
    for (role, reported, expected) in [
        (SyncDeviceRole::Full, SyncAgentTurn::Asks, Some(ReportedTurn::Asks)),
        (SyncDeviceRole::Full, SyncAgentTurn::Unspecified, None),
        // This device cannot type in the terminal, so it has no field below it.
        (SyncDeviceRole::ViewAndApprove, SyncAgentTurn::Asks, None),
    ] {
        let (tmp, mut app) = test_app();
        app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, "sub-turn", role));
        let wake = app.output_wake.clone();
        let mut panel = remote_panel(
            "studio",
            "ws-1",
            "p-grok",
            "Grok",
            SyncPanelKind::Grok,
            SyncAttention::Idle,
            1,
        );
        panel.agent_turn = reported as i32;
        let summary = summary_with_panels(vec![panel], 1);
        app.sync
            .reconcile(&app.template_config, &summary, &mut app.board, &wake);
        let id = app.sync.panels[&("studio".into(), "p-grok".into())].0;
        let panel = app.board.panel(id).expect("mirror");
        assert_eq!(turn_above_field(panel, &app.sync), expected, "{role:?} {reported:?}");
    }
}

fn run_panel_frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<egui::Event>) {
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        events,
        ..egui::RawInput::default()
    };
    let _ = ctx
        .run_ui(raw, |ui| {
            let frame_events = ui.ctx().input(|input| input.events.clone());
            app.terminal_keyboard_events = app.terminal_events_for_viewport(ui.ctx(), &frame_events);
            app.render_panels(ui.ctx());
        })
        .discard_textures();
}

fn enter_key_event() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn assert_prompt_reply_enter_does_not_leak_to_terminal(role: SyncDeviceRole) {
    use horizon_core::SYNC_PROMPT_LABEL_QUESTION;

    let ctx = egui::Context::default();
    let (tmp, mut app) = test_app();
    let sub_name = match role {
        SyncDeviceRole::Full => "sub-enter-full",
        _ => "sub-enter-view-approve",
    };
    app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, sub_name, role));

    let mut panel = remote_panel(
        "studio",
        "ws-1",
        "p-agent",
        "Claude",
        SyncPanelKind::Claude,
        SyncAttention::NeedsYou,
        1_700_000_001,
    );
    (panel.position_x, panel.position_y, panel.width, panel.height) = (40.0, 40.0, 520.0, 360.0);
    panel.active_prompt_id = "prompt:p-agent:enter".into();
    panel.active_prompt_label = SYNC_PROMPT_LABEL_QUESTION.into();
    let sum = summary_with_panels(vec![panel], 1);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync_board_mode_after_reconcile(&ctx, "away", &sum);
    app.canvas_view = horizon_core::CanvasViewState::default();

    let mir_id = app
        .sync
        .panels
        .get(&("studio".into(), "p-agent".into()))
        .expect("mir")
        .0;
    app.board.focus(mir_id);
    app.sync.prompt_replies.insert(mir_id, "horizon-core".into());

    // Frame 1 lays out the panel and Reply TextEdit; frame 2 activates focus in Reply.
    run_panel_frame(&ctx, &mut app, Vec::new());
    assert!(
        app.panel_screen_rects.contains_key(&mir_id),
        "mirror panel must render in canvas_rect"
    );
    let reply_id = egui::Id::unique(("sync_prompt_reply", mir_id.0));
    ctx.memory_mut(|memory| memory.request_focus(reply_id));
    run_panel_frame(&ctx, &mut app, Vec::new());
    assert!(ctx.memory(|memory| memory.has_focus(reply_id)));

    // Frame 3 submits Reply via Enter: TextEdit surrenders focus, sends ReplyText,
    // and must NOT leak Enter into the mirror terminal on the same frame.
    run_panel_frame(&ctx, &mut app, vec![enter_key_event()]);
    assert_eq!(app.sync.prompt_replies.get(&mir_id).map(String::as_str), Some(""));
    assert!(app.terminal_keyboard_events.is_empty());
    assert!(
        app.sync.notice.is_none(),
        "Enter submit in prompt bar must not trigger a notice: {:?}",
        app.sync.notice
    );
    let recs = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    assert_eq!(recs.len(), 1, "expected only the ReplyText prompt action, no raw Enter");
    assert_eq!(
        (recs[0].target_node_id.as_str(), recs[0].target_panel_id.as_str()),
        ("studio", "p-agent")
    );

    // Frame 4 confirms a subsequent unfocused Enter DOES reach the terminal body.
    run_panel_frame(&ctx, &mut app, vec![enter_key_event()]);
    let recs_after = app.sync.pub_sub.1.as_ref().expect("sub").input_records();
    if role == SyncDeviceRole::Full {
        assert_eq!(
            recs_after.len(),
            2,
            "unfocused Enter in Full mode should write raw CR (board.focused={:?}, mem_focused={:?}, events_left={:?}, notice={:?})",
            app.board.focused,
            ctx.memory(egui::Memory::focused),
            app.terminal_keyboard_events.len(),
            app.sync.notice
        );
        assert!(app.sync.notice.is_none());
    } else {
        assert_eq!(
            recs_after.len(),
            1,
            "unfocused Enter in View & approve mode must stay blocked"
        );
        assert_eq!(
            app.sync.notice.as_ref().map(|(msg, _)| msg.as_str()),
            Some(VIEW_AND_APPROVE_NOTICE)
        );
    }
}

#[test]
fn prompt_bar_enter_submit_does_not_leak_raw_enter_or_blocked_notice() {
    assert_prompt_reply_enter_does_not_leak_to_terminal(SyncDeviceRole::Full);
    assert_prompt_reply_enter_does_not_leak_to_terminal(SyncDeviceRole::ViewAndApprove);
}

fn render_panels_texts(ctx: &egui::Context, app: &mut HorizonApp) -> Vec<String> {
    let mut output = None;
    for _ in 0..2 {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..egui::RawInput::default()
        };
        output = Some(
            ctx.run_ui(raw, |ui| {
                app.render_panels(ui.ctx());
            })
            .discard_textures(),
        );
    }
    let output = output.expect("panel frame ran");
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect_shape_texts(&clipped.shape, &mut texts);
    }
    texts
}

fn local_hook_event(
    prompt_id: &str,
    event_name: &str,
    tool_name: Option<&str>,
    tool_use_id: Option<&str>,
) -> horizon_core::agent_work::HookEvent {
    horizon_core::agent_work::HookEvent {
        session_id: "sess-local-1".into(),
        prompt_id: Some(prompt_id.into()),
        hook_event_name: event_name.into(),
        tool_name: tool_name.map(str::to_owned),
        tool_use_id: tool_use_id.map(str::to_owned),
        ..horizon_core::agent_work::HookEvent::default()
    }
}

#[test]
fn headless_local_panel_renders_goal_line_and_permission_prompt_bar_and_question_reply() {
    use horizon_core::agent_work::{AgentBrief, PromptDetail, TurnLedger};

    let ctx = egui::Context::default();
    let (_tmp, mut app) = test_app();
    app.canvas_view = horizon_core::CanvasViewState::default();
    let ws = app.board.create_workspace("demo");
    let (term, _) = Terminal::spawn_synced_mirror(24, 80, 100);
    let mut panel = Panel::from_content(PanelId(901), ws, PanelKind::Claude, PanelContent::Terminal(term));
    panel.local_id = "local-agent-1".into();
    panel.layout.position = [260.0, 80.0];
    panel.layout.size = [560.0, 360.0];
    app.board.panels.push(panel);
    if let Some(workspace) = app.board.workspace_mut(ws) {
        workspace.panels.push(PanelId(901));
    }

    app.attention.set_brief_for_test(
        "local-agent-1",
        AgentBrief {
            goal: "Away devices reconnect after a home restart".into(),
            now: "Runs migration".into(),
            result: String::new(),
        },
    );
    let mut ledger = TurnLedger::default();
    ledger.apply(&local_hook_event("pr-1", "UserPromptSubmit", None, None), 1_000);
    ledger.apply(
        &local_hook_event("pr-1", "PermissionRequest", Some("Bash"), Some("tu-1")),
        1_200,
    );
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("local-agent-1", &ledger, 1_200);
    app.attention.set_prompt_detail_for_test(
        "local-agent-1",
        PromptDetail {
            detail: "horizon home migrate --to 14".into(),
            tool: "Bash".into(),
            harmless: false,
        },
    );

    let texts = render_panels_texts(&ctx, &mut app);
    assert!(texts.iter().any(|t| t == "Goal"), "texts={texts:?}");
    assert!(texts.iter().any(|t| t.contains("Away devices reconnect")));
    assert!(texts.iter().any(|t| t.contains("horizon home migrate --to 14")));
    assert!(texts.iter().any(|t| t == "Deny"));
    assert!(texts.iter().any(|t| t == "Allow"));
    assert!(!texts.iter().any(|t| t == "Send"));

    // Verify shared byte resolution for local permission prompt.
    let state = app.panel_prompt_state(PanelId(901)).expect("local prompt state");
    let local_prompt = match state.target {
        crate::app::panels::PromptDispatchTarget::Local(prompt) => prompt,
        crate::app::panels::PromptDispatchTarget::Remote { .. } => panic!("expected local prompt target"),
    };
    assert_eq!(
        local_prompt.resolve_action_bytes(&SyncPromptAction::approve(&state.prompt_id)),
        Some(b"1".to_vec())
    );
    assert_eq!(
        local_prompt.resolve_action_bytes(&SyncPromptAction::reject(&state.prompt_id)),
        Some(b"\x1b".to_vec())
    );

    // Switch local panel to a Question prompt: Allow/Deny disappear and Send shows.
    let mut question_ledger = TurnLedger::default();
    question_ledger.apply(&local_hook_event("pr-2", "UserPromptSubmit", None, None), 2_000);
    question_ledger.apply(&local_hook_event("pr-2", "Elicitation", None, None), 2_100);
    let _ = app
        .attention
        .board_mut_for_test()
        .observe_ledger("local-agent-1", &question_ledger, 2_100);
    let q_texts = render_panels_texts(&ctx, &mut app);
    assert!(!q_texts.iter().any(|t| t == "Allow"));
    assert!(!q_texts.iter().any(|t| t == "Deny"));
    assert!(q_texts.iter().any(|t| t == "Send"));
}

#[test]
fn headless_away_mirror_panel_renders_goal_line_and_prompt_bar() {
    let ctx = egui::Context::default();
    let (tmp, mut app) = test_app();
    app.sync.pub_sub.1 = Some(start_test_subscriber(&tmp, "sub-mirror-brief", SyncDeviceRole::Full));
    let mut p = remote_panel(
        "studio",
        "ws-1",
        "p-agent",
        "Fix sync reconnect",
        SyncPanelKind::Claude,
        SyncAttention::NeedsYou,
        1_700_000_001,
    );
    p.position_x = 260.0;
    p.position_y = 80.0;
    p.width = 560.0;
    p.height = 360.0;
    p.brief_goal = "Away devices reconnect after a home restart".into();
    p.brief_now = "Runs migration".into();
    p.active_prompt_id = "prompt:p-agent:1".into();
    p.active_prompt_label = horizon_core::SYNC_PROMPT_LABEL_PERMISSION.into();
    p.prompt_detail = "Run the migration on the test home now?".into();
    p.prompt_tool = "Bash".into();
    let sum = summary_with_panels(vec![p], 1);
    let wake = app.output_wake.clone();
    assert!(app.sync.reconcile(&app.template_config, &sum, &mut app.board, &wake));
    app.sync_board_mode_after_reconcile(&ctx, "away", &sum);
    app.canvas_view = horizon_core::CanvasViewState::default();

    let texts = render_panels_texts(&ctx, &mut app);
    assert!(texts.iter().any(|t| t == "Goal"), "texts={texts:?}");
    assert!(texts.iter().any(|t| t.contains("Away devices reconnect")));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Run the migration on the test home now?"))
    );
    assert!(texts.iter().any(|t| t == "Deny"));
    assert!(texts.iter().any(|t| t == "Allow"));
}

#[test]
fn a_wide_link_word_ends_with_an_ellipsis_inside_its_head_slot() {
    use super::{CachedSyncLink, SyncLinkTargets};
    use crate::app::panel_chrome::LINKED_MAX_TEXT_WIDTH;

    let ctx = egui::Context::default();
    ctx.set_fonts(crate::app::bootstrap::configure_fonts());
    for word in [
        "DOCUMENTATION MAIN BRANCH PREVIEW",
        "\u{6587}\u{6863}\u{9884}\u{89c8}\u{4e3b}\u{5206}\u{652f}\u{6587}\u{6863}\u{9884}\u{89c8}\u{4e3b}\u{5206}\u{652f}",
    ] {
        let mut link = CachedSyncLink {
            targets: SyncLinkTargets::Owner(PanelId(1)),
            word: word.to_owned(),
            label: format!("\u{2190} {word}"),
            tooltip: String::new(),
            cached_galley: None,
        };
        let mut galley = None;
        let _ = ctx
            .run_ui(egui::RawInput::default(), |ui| {
                galley = Some(link.word_galley(ui.painter(), egui::Color32::WHITE, 1.0));
            })
            .discard_textures();
        let galley = galley.expect("one frame");
        assert!(galley.size().x <= LINKED_MAX_TEXT_WIDTH, "{word}: {}", galley.size().x);
        assert!(galley.elided, "{word} must be shortened");
    }
}
