//! Regression tests for `CONV-83`: while a Horizon-started model switch is
//! pending, the composer writes zero PTY bytes / sends zero away messages
//! across overlay and permission fixtures on both local and away panels,
//! preserves the draft with one typed refusal reason, and restores the raw
//! permission card and normal submit in the same frame when the switch ends.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use horizon_conversation::{ComposerAction, ForwardedKey};
use horizon_core::sync::{
    SyncAgentModelCatalog, SyncAgentModelOption, SyncBoardSummary, SyncDeviceRole, SyncHomeConfig, SyncHomeService,
    SyncInputOutcome, SyncInputRecord, SyncNodeCatalog, SyncNodeSummary, SyncPanelKind, SyncPanelRegistration,
    SyncPanelSummary, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_core::{ModelChangeState, PanelAgentState, PanelId, PanelKind, PanelView};
use tempfile::TempDir;

use super::{IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_doc};

fn click_events(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]
}

const OVERLAY_FIXTURE: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-status-overlay.txt");
const PERMISSION_FIXTURE: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c27-claude-perm-bash-open.txt");
const EXPECTED_REFUSAL_TEXT: &str = "A model change for this agent is already running.";

fn fixture_bytes(text: &str) -> Vec<u8> {
    let mut bytes = b"\x1b[?2004h\x1b[2J\x1b[H".to_vec();
    bytes.extend_from_slice(text.replace("\\x1b", "\x1b").replace('\n', "\r\n").as_bytes());
    bytes
}

fn wait_for_local_doc_condition(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: PanelId,
    label: &str,
    predicate: impl Fn(&horizon_conversation::ConversationDocument) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = frame(ctx, app, Vec::new());
        if let Some(panel) = app.board.panel(panel_id)
            && let Some(doc) = panel.conversation().current()
            && predicate(&doc)
        {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for local doc: {label}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub(super) fn claude_catalog(node_id: &str) -> SyncAgentModelCatalog {
    SyncAgentModelCatalog {
        node_id: node_id.to_owned(),
        kind: SyncPanelKind::Claude as i32,
        models: vec![
            SyncAgentModelOption {
                id: "claude-opus-5-5".into(),
                label: "Opus 5.5".into(),
                description: "Deep reasoning".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "high".into(),
                ..SyncAgentModelOption::default()
            },
            SyncAgentModelOption {
                id: "claude-sonnet-5-5".into(),
                label: "Sonnet 5.5".into(),
                description: "Balanced".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
                default_effort: "medium".into(),
                ..SyncAgentModelOption::default()
            },
        ],
        ..SyncAgentModelCatalog::default()
    }
}

fn drawn_texts(full: &egui::FullOutput) -> Vec<String> {
    let mut out = Vec::new();
    for clipped in &full.shapes {
        collect_shape_texts(&clipped.shape, &mut out);
    }
    out
}

fn collect_shape_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
    match shape {
        egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::epaint::Shape::Vec(shapes) => {
            for child in shapes {
                collect_shape_texts(child, out);
            }
        }
        _ => {}
    }
}

fn assert_local_pending_blocks_all_composer_writes(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: PanelId,
    writes: &super::CapturedWrites,
    raw_state: PanelAgentState,
    label: &str,
) {
    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Conversation,
        "{label}: Conversation view must stay in place while model switch is pending"
    );

    let draft_text = "keep this unsent draft";
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .draft
        .set_text(draft_text)
        .expect("set draft");
    let _ = frame(ctx, app, Vec::new());
    let _ = take_writes(writes);

    // 1. Plain Enter with draft writes zero bytes, preserves draft, shows refusal.
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(
        take_writes(writes).is_empty(),
        "{label}: Enter during Pending must write 0 PTY bytes"
    );
    {
        let composer = &app.panel_render_caches.conversation_composers[&panel_id];
        assert_eq!(composer.draft.text, draft_text, "{label}: Enter must preserve draft");
        assert_eq!(
            composer.submit_error(),
            Some(EXPECTED_REFUSAL_TEXT),
            "{label}: Enter must show ModelSwitchInFlight refusal"
        );
    }

    // 2. Clicking the Send button writes zero bytes and preserves draft.
    if let Some(send_rect) = app.panel_render_caches.conversation_composers[&panel_id].last_send_button_screen_rect() {
        let _ = frame(ctx, app, click_events(send_rect.center()));
        assert!(
            take_writes(writes).is_empty(),
            "{label}: Send click during Pending must write 0 PTY bytes"
        );
        assert_eq!(
            app.panel_render_caches.conversation_composers[&panel_id].draft.text, draft_text,
            "{label}: Send click must preserve draft"
        );
    }

    // 3. Direct Submit, ForwardKey, AnswerPermission, AnswerQuestion, and second SelectModel
    // through execute_composer_actions each write zero bytes and preserve draft.
    for action in [
        ComposerAction::Submit {
            text: draft_text.to_owned(),
            attachments: Vec::new(),
        },
        ComposerAction::ForwardKey(ForwardedKey::Esc),
        ComposerAction::ForwardKey(ForwardedKey::CtrlC),
        ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
        ComposerAction::ForwardKey(ForwardedKey::Tab),
        ComposerAction::AnswerPermission { option: 0 },
        ComposerAction::AnswerQuestion { option: 0 },
        ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
        },
    ] {
        app.execute_composer_actions(ctx, panel_id, vec![action.clone()], raw_state);
        assert!(
            take_writes(writes).is_empty(),
            "{label}: {action:?} during Pending must write 0 PTY bytes"
        );
        assert_eq!(
            app.panel_render_caches.conversation_composers[&panel_id].draft.text, draft_text,
            "{label}: {action:?} must preserve draft"
        );
    }

    // 4. Slash accept, forwarded keys, permission-card key, and unfocused paste.
    assert_local_pending_slash_keys_and_paste(ctx, app, panel_id, writes, label);
}

fn assert_local_pending_slash_keys_and_paste(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: PanelId,
    writes: &super::CapturedWrites,
    label: &str,
) {
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .set_text("/help")
        .expect("set slash draft");
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(
        take_writes(writes).is_empty(),
        "{label}: slash Enter during Pending must write 0 PTY bytes"
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&panel_id].draft.text, "/help",
        "{label}: slash Enter must leave draft unchanged"
    );

    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .text
        .clear();
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(
        ctx,
        app,
        vec![
            key_press(Key::Escape, Modifiers::NONE),
            key_press(Key::Tab, Modifiers::SHIFT),
            key_press(Key::Num1, Modifiers::NONE),
            Event::Text("1".into()),
        ],
    );
    let step5_writes = take_writes(writes);
    assert!(
        step5_writes.is_empty(),
        "{label}: forwarded keys and permission-card key during Pending must write 0 PTY bytes, got {step5_writes:?}"
    );

    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
    let _ = frame(ctx, app, vec![Event::Paste("pasted while pending".into())]);
    assert!(
        take_writes(writes).is_empty(),
        "{label}: paste during Pending must write 0 PTY bytes"
    );
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .request_focus();
    let _ = frame(ctx, app, Vec::new());
}

#[test]
fn pending_model_switch_refuses_local_composer_writes_across_overlay_and_permission_and_recovers() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    app.sync.test_agent_catalogs = vec![claude_catalog("local")];

    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 20.0],
        [820.0, 620.0],
    );
    app.board.focus(panel_id);
    wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);

    // Mark a Horizon-started model switch as Pending.
    app.sync.local_model_changes.insert(
        panel_id,
        ModelChangeState::Pending {
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
        },
    );

    // Phase A: Overlay fixture while Pending.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&fixture_bytes(OVERLAY_FIXTURE));
    wait_for_local_doc_condition(&ctx, &mut app, panel_id, "local overlay prompt", |doc| {
        doc.permission_prompt
            .as_ref()
            .is_some_and(|p| p.kind == horizon_conversation::PermissionPromptKind::AgentOverlay)
    });
    assert_local_pending_blocks_all_composer_writes(
        &ctx,
        &mut app,
        panel_id,
        &writes,
        PanelAgentState::OverlayOpen,
        "local overlay",
    );

    // Phase B: Real permission fixture while Pending.
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&fixture_bytes(PERMISSION_FIXTURE));
    wait_for_local_doc_condition(&ctx, &mut app, panel_id, "local permission prompt", |doc| {
        doc.permission_prompt
            .as_ref()
            .is_some_and(|p| p.kind != horizon_conversation::PermissionPromptKind::AgentOverlay)
    });
    let pending_perm_frame = frame(&ctx, &mut app, Vec::new());
    assert!(
        !drawn_texts(&pending_perm_frame)
            .iter()
            .any(|text| text.contains("Yes, and don't ask again")),
        "permission card must stay hidden while model switch is pending"
    );
    assert_local_pending_blocks_all_composer_writes(
        &ctx,
        &mut app,
        panel_id,
        &writes,
        PanelAgentState::PermissionOpen(horizon_conversation::PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        }),
        "local permission",
    );

    // Phase C & D: Switch ends -> permission card appears same frame, then idle submit works.
    assert_local_recovers_after_switch(&ctx, &mut app, panel_id, &writes);
}

fn assert_local_recovers_after_switch(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: PanelId,
    writes: &super::CapturedWrites,
) {
    app.sync.local_model_changes.insert(
        panel_id,
        ModelChangeState::Done {
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
            finished_at: Instant::now(),
        },
    );
    let recovered_perm_frame = frame(ctx, app, Vec::new());
    let perm_texts = drawn_texts(&recovered_perm_frame);
    assert!(
        perm_texts
            .iter()
            .any(|text| text.contains("Bash") || text.contains("Yes") || text.contains("Allow")),
        "real permission card must appear in the same frame when the switch ends; got: {perm_texts:?}"
    );

    let mut idle_bytes = b"\x1b[2J\x1b[H".to_vec();
    idle_bytes.extend_from_slice(IDLE_CLAUDE_TRANSCRIPT);
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&idle_bytes);
    wait_for_local_doc_condition(ctx, app, panel_id, "local idle after perm", |doc| {
        doc.permission_prompt.is_none()
    });
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .draft
        .set_text("ready after switch")
        .expect("set draft");
    let _ = frame(ctx, app, Vec::new());
    let _ = take_writes(writes);
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let written: Vec<u8> = take_writes(writes).into_iter().flatten().collect();
    assert_eq!(
        written, b"\x1b[200~ready after switch\x1b[201~",
        "submit must succeed once model switch ends and agent is idle"
    );
}

fn start_away_sync_fixture(tmp: &TempDir) -> (SyncHomeService, SyncSubscriber, SyncBoardSummary) {
    let mut home_cfg = SyncHomeConfig::new(tmp.path().join("home"), "home-node", "Home").with_port(0);
    (home_cfg.poll_interval, home_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let home = SyncHomeService::start(home_cfg).expect("start home");

    let ws = SyncWorkspaceSummary {
        node_id: "home-node".into(),
        workspace_id: "ws-1".into(),
        name: "tide-pool".into(),
        color_idx: 0,
        position_x: 0.0,
        position_y: 40.0,
        layout: 0,
        sort_order: 0,
        cwd: String::new(),
        origin_label: String::new(),
    };
    home.set_catalog(SyncNodeCatalog {
        workspaces: vec![ws.clone()],
        panels: vec![SyncPanelRegistration::new(
            "remote-claude-1",
            "ws-1",
            "Agent 1",
            SyncPanelKind::Claude,
            None,
        )],
        ..SyncNodeCatalog::default()
    });

    let code = home.create_code(SyncDeviceRole::Full).expect("code");
    let mut s_cfg = SyncSubscriberConfig::new(
        &home.loopback_ws_url(),
        SyncSubscriberAuth::pairing_code(code.code()),
        tmp.path().join("away.db"),
        "dev-away",
        "Away",
        SyncDeviceRole::Full,
    );
    (s_cfg.poll_interval, s_cfg.reconnect_min) = (Duration::from_millis(15), Duration::from_millis(40));
    let sub = SyncSubscriber::start(s_cfg).expect("sub");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sub.is_online() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for away subscriber online"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let summary = SyncBoardSummary {
        board_rev: 1,
        nodes: vec![SyncNodeSummary {
            node_id: "home-node".into(),
            display_name: "Home".into(),
            online: true,
            ..SyncNodeSummary::default()
        }],
        workspaces: vec![ws],
        panels: vec![SyncPanelSummary {
            node_id: "home-node".into(),
            panel_id: "remote-claude-1".into(),
            workspace_id: "ws-1".into(),
            title: "Agent 1".into(),
            kind: SyncPanelKind::Claude as i32,
            position_x: 20.0,
            position_y: 20.0,
            width: 820.0,
            height: 620.0,
            agent_model: "claude-opus-5-5".into(),
            agent_effort: "high".into(),
            ..SyncPanelSummary::default()
        }],
        agent_models: vec![claude_catalog("home-node")],
        ..SyncBoardSummary::default()
    };

    (home, sub, summary)
}

#[test]
fn pending_model_switch_refuses_away_composer_writes_across_overlay_and_permission_and_recovers() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    // Initialize sync config hash once before attaching the live loopback subscriber.
    let _ = frame(&ctx, &mut app, Vec::new());
    let sync_tmp = TempDir::new().expect("sync tmp");
    let (home, sub, summary) = start_away_sync_fixture(&sync_tmp);

    app.sync
        .attach_test_subscriber(&app.template_config, sub, summary.clone());
    let _ = app
        .sync
        .reconcile(&app.template_config, &summary, &mut app.board, &app.output_wake);
    let away_pid = app.board.panels.last().expect("away mirror panel").id;
    let away_ws = app.board.panel(away_pid).expect("away mirror panel").workspace_id;
    app.switch_board_view_mode(&ctx, crate::app::sync::BoardViewMode::RemoteNode("home-node".into()));
    app.board.active_workspace = Some(away_ws);
    app.board.focus(away_pid);
    app.board
        .panel(away_pid)
        .expect("away panel")
        .terminal()
        .expect("mirror terminal")
        .feed_static_bytes(IDLE_CLAUDE_TRANSCRIPT);
    wait_for_local_doc_condition(&ctx, &mut app, away_pid, "away initial idle", |doc| {
        doc.permission_prompt.is_none()
    });

    let sent_before = app.sync.subscriber().expect("sub").input_records().len();

    // Mark an away Horizon-started model switch as Pending.
    app.sync
        .insert_pending_away_model_switch_for_test(away_pid, 99, "claude-sonnet-5-5", "medium");

    assert_away_pending_overlay(&ctx, &mut app, away_pid, sent_before);
    assert_away_pending_permission(&ctx, &mut app, away_pid, sent_before);
    assert_away_recovers_after_switch(&ctx, &mut app, away_pid, sent_before);

    drop(app.sync.take_test_subscriber());
    drop(home);
}

fn assert_away_pending_overlay(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    away_pid: PanelId,
    sent_before: usize,
) {
    // Phase A: Overlay fixture on away mirror while away switch is Pending.
    app.board
        .panel(away_pid)
        .expect("away panel")
        .terminal()
        .expect("mirror terminal")
        .feed_static_bytes(&fixture_bytes(OVERLAY_FIXTURE));
    wait_for_local_doc_condition(ctx, app, away_pid, "away overlay prompt", |doc| {
        doc.permission_prompt
            .as_ref()
            .is_some_and(|p| p.kind == horizon_conversation::PermissionPromptKind::AgentOverlay)
    });

    let draft_text = "away draft stays untouched";
    app.panel_render_caches
        .conversation_composers
        .entry(away_pid)
        .or_default()
        .draft
        .set_text(draft_text)
        .expect("set draft");
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        app.sync.subscriber().expect("sub").input_records().len(),
        sent_before,
        "away overlay: Enter during Pending must send 0 away messages"
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&away_pid].draft.text,
        draft_text
    );
    assert_eq!(
        app.panel_render_caches.conversation_composers[&away_pid].submit_error(),
        Some(EXPECTED_REFUSAL_TEXT)
    );

    for action in [
        ComposerAction::Submit {
            text: draft_text.to_owned(),
            attachments: Vec::new(),
        },
        ComposerAction::ForwardKey(ForwardedKey::Esc),
        ComposerAction::ForwardKey(ForwardedKey::CtrlC),
        ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
        ComposerAction::AnswerPermission { option: 0 },
        ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "high".into(),
        },
    ] {
        app.execute_composer_actions(ctx, away_pid, vec![action.clone()], PanelAgentState::OverlayOpen);
        assert_eq!(
            app.sync.subscriber().expect("sub").input_records().len(),
            sent_before,
            "away overlay: {action:?} during Pending must send 0 away messages"
        );
    }

    // Phase B: Real permission fixture on away mirror while away switch is Pending.
}

fn assert_away_pending_permission(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    away_pid: PanelId,
    sent_before: usize,
) {
    app.board
        .panel(away_pid)
        .expect("away panel")
        .terminal()
        .expect("mirror terminal")
        .feed_static_bytes(&fixture_bytes(PERMISSION_FIXTURE));
    wait_for_local_doc_condition(ctx, app, away_pid, "away permission prompt", |doc| {
        doc.permission_prompt
            .as_ref()
            .is_some_and(|p| p.kind != horizon_conversation::PermissionPromptKind::AgentOverlay)
    });
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::CTRL)]);
    let _ = frame(ctx, app, vec![Event::Paste("away paste".into())]);
    app.panel_render_caches
        .conversation_composers
        .get_mut(&away_pid)
        .expect("composer")
        .request_focus();
    app.panel_render_caches
        .conversation_composers
        .get_mut(&away_pid)
        .expect("composer")
        .draft
        .set_text("/help")
        .expect("set slash");
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        app.panel_render_caches.conversation_composers[&away_pid].draft.text,
        "/help"
    );
    app.panel_render_caches
        .conversation_composers
        .get_mut(&away_pid)
        .expect("composer")
        .draft
        .text
        .clear();
    let _ = frame(
        ctx,
        app,
        vec![key_press(Key::Num1, Modifiers::NONE), Event::Text("1".into())],
    );
    assert_eq!(
        app.sync.subscriber().expect("sub").input_records().len(),
        sent_before,
        "away permission: Enter, paste, slash accept, and permission-card key during Pending must send 0 away messages"
    );
}

fn assert_away_recovers_after_switch(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    away_pid: PanelId,
    sent_before: usize,
) {
    // Phase C: Away switch settles -> permission card appears in the same frame.
    let delivered = SyncInputRecord {
        input_seq: 99,
        outcome: Some(SyncInputOutcome::Delivered),
        ..SyncInputRecord::default()
    };
    assert!(app.reconcile_away_model_switches(&[delivered], Instant::now()));
    let recovered_perm = frame(ctx, app, Vec::new());
    let perm_texts = drawn_texts(&recovered_perm);
    assert!(
        perm_texts
            .iter()
            .any(|text| text.contains("Bash") || text.contains("Yes") || text.contains("Allow")),
        "away permission card must appear in the same frame when switch settles; got: {perm_texts:?}"
    );

    // Phase D: Home returns to idle -> away submit succeeds and sends over sync.
    let mut idle_bytes = b"\x1b[2J\x1b[H".to_vec();
    idle_bytes.extend_from_slice(IDLE_CLAUDE_TRANSCRIPT);
    app.board
        .panel(away_pid)
        .expect("away panel")
        .terminal()
        .expect("mirror terminal")
        .feed_static_bytes(&idle_bytes);
    wait_for_local_doc_condition(ctx, app, away_pid, "away idle after perm", |doc| {
        doc.permission_prompt.is_none()
    });
    app.panel_render_caches
        .conversation_composers
        .get_mut(&away_pid)
        .expect("composer")
        .draft
        .set_text("away submit after switch")
        .expect("set draft");
    let _ = frame(ctx, app, Vec::new());
    let _ = frame(ctx, app, vec![key_press(Key::Enter, Modifiers::NONE)]);
    assert!(
        app.sync.subscriber().expect("sub").input_records().len() > sent_before,
        "away submit must send over sync after model switch settles and panel is idle"
    );
}
