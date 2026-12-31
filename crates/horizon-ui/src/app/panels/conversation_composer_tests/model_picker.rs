//! Integration tests for the conversation composer model picker inside
//! `HorizonApp`: generated `AgentKind × PanelAgentState` execution matrix,
//! single guarded write path, draft survival, unchanged-model zero-byte path,
//! Claude effort-only switching, mid-flight state-transition abort, Stop
//! cancelling an in-flight switch, and Esc / click-outside dismissal with zero
//! PTY bytes written.

mod access;
mod live_line;

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use horizon_conversation::{AgentKind, ComposerAction, PermissionPromptForm, QuestionCardForm, QuestionFocus};
use horizon_core::sync::{AgentSettingsFile, SwitchStep, SyncAgentModelCatalog, SyncAgentModelOption, SyncPanelKind};
use horizon_core::{
    AgentStatus, Config, ModelChangeState, ModelPickerRequest, ModelSwitchDecision, ModelSwitchInput,
    ModelSwitchRefusal, PanelAgentState, PanelKind, PanelView, decide_model_switch,
};

use super::{IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_doc};
use crate::terminal_widget::set_test_stop_guard_now;

const ALL_AGENT_KINDS: [AgentKind; 7] = [
    AgentKind::Claude,
    AgentKind::Codex,
    AgentKind::OpenCode,
    AgentKind::Agy,
    AgentKind::KiloCode,
    AgentKind::Pi,
    AgentKind::Grok,
];

fn decode_idle_fixture(kind: AgentKind) -> Vec<u8> {
    let raw = match kind {
        AgentKind::Claude => {
            include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c20-claude-layout.txt")
        }
        AgentKind::Codex => include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex.txt"),
        AgentKind::OpenCode => {
            include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-opencode.txt")
        }
        AgentKind::Agy => include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-agy.txt"),
        AgentKind::KiloCode => include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-kilo.txt"),
        AgentKind::Pi => include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-pi-dark.txt"),
        AgentKind::Grok => include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-grok.txt"),
    };
    let idle = raw.replace("• Working (4s • esc to interrupt)\n", "");
    let mut bytes = b"\x1b[?2004h\x1b[2J\x1b[H".to_vec();
    bytes.extend_from_slice(
        idle.replace("\\x1b", "\x1b")
            .replace("\\x20", " ")
            .replace('\n', "\r\n")
            .as_bytes(),
    );
    bytes
}

fn panel_kind_for(kind: AgentKind) -> PanelKind {
    match kind {
        AgentKind::Claude => PanelKind::Claude,
        AgentKind::Codex => PanelKind::Codex,
        AgentKind::OpenCode => PanelKind::OpenCode,
        AgentKind::Agy => PanelKind::Agy,
        AgentKind::KiloCode => PanelKind::KiloCode,
        AgentKind::Pi => PanelKind::Pi,
        AgentKind::Grok => PanelKind::Grok,
    }
}

pub(super) fn catalog_for(kind: PanelKind) -> SyncAgentModelCatalog {
    let sync_kind = Config::to_sync_panel_kind(kind);
    match sync_kind {
        SyncPanelKind::Claude => SyncAgentModelCatalog {
            node_id: String::new(),
            kind: sync_kind as i32,
            fetched_at_ms: 1,
            models: vec![
                SyncAgentModelOption {
                    id: "claude-opus-5-5".into(),
                    label: "Opus 5.5".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
                SyncAgentModelOption {
                    id: "claude-sonnet-5-5".into(),
                    label: "Sonnet 5.5".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
            ],
        },
        SyncPanelKind::Codex => SyncAgentModelCatalog {
            node_id: String::new(),
            kind: sync_kind as i32,
            fetched_at_ms: 1,
            models: vec![
                SyncAgentModelOption {
                    id: "gpt-5.4".into(),
                    label: "GPT-5.4".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
                SyncAgentModelOption {
                    id: "gpt-5.4-mini".into(),
                    label: "GPT-5.4 Mini".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_effort: "medium".into(),
                    ..SyncAgentModelOption::default()
                },
            ],
        },
        _ => SyncAgentModelCatalog {
            node_id: String::new(),
            kind: sync_kind as i32,
            fetched_at_ms: 1,
            models: vec![SyncAgentModelOption {
                id: "model-alpha".into(),
                label: "Alpha".into(),
                efforts: vec!["low".into(), "high".into()],
                default_effort: "low".into(),
                ..SyncAgentModelOption::default()
            }],
        },
    }
}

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

fn blocked_panel_states() -> [(PanelAgentState, ModelSwitchRefusal); 8] {
    [
        (PanelAgentState::Working, ModelSwitchRefusal::AgentBusy),
        (
            PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed {
                option_count: 2,
                has_default: true,
            }),
            ModelSwitchRefusal::PermissionOpen,
        ),
        (
            PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            ModelSwitchRefusal::UnknownPromptOpen,
        ),
        (PanelAgentState::OverlayOpen, ModelSwitchRefusal::OverlayOpen),
        (
            PanelAgentState::QuestionOpen(QuestionCardForm::SingleSelect {
                option_count: 2,
                tab_count: 1,
                has_cursor: true,
                free_text_option: None,
                active_tab: None,
                focus: QuestionFocus::Choice,
            }),
            ModelSwitchRefusal::QuestionOpen,
        ),
        (PanelAgentState::Starting, ModelSwitchRefusal::AgentStarting),
        (PanelAgentState::Exited, ModelSwitchRefusal::AgentExited),
        (
            PanelAgentState::AlternateScreen,
            ModelSwitchRefusal::AlternateScreenActive,
        ),
    ]
}

fn assert_select_model_matrix_for_kind(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    idx: usize,
    kind: AgentKind,
    t0: Instant,
) {
    let panel_kind = panel_kind_for(kind);
    let catalog = catalog_for(panel_kind);
    let target_model = catalog.models[0].id.clone();
    let target_effort = catalog.models[0].efforts[0].clone();
    app.sync.test_agent_catalogs = vec![catalog];

    let replay = decode_idle_fixture(kind);
    let (panel_id, writes) = add_capturing_panel(
        app,
        panel_kind,
        &replay,
        [40.0 + f32::from(u16::try_from(idx).unwrap_or(0)) * 20.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(ctx, app, panel_id);
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .draft
        .set_text("keep my unsent prompt")
        .expect("set draft");
    let _ = take_writes(&writes);
    let supported = matches!(
        kind,
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Pi
    );

    for (state, expected_refusal) in blocked_panel_states() {
        app.execute_composer_actions(
            ctx,
            panel_id,
            vec![ComposerAction::SelectModel {
                model_id: target_model.clone(),
                effort: target_effort.clone(),
            }],
            state,
        );
        assert!(
            take_writes(&writes).is_empty(),
            "{kind:?} in {state:?}: must write 0 bytes"
        );
        assert!(!app.sync.has_active_model_switch(panel_id));
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer");
        assert_eq!(composer.draft.text, "keep my unsent prompt");
        let expected_msg = if supported {
            expected_refusal.message()
        } else {
            ModelSwitchRefusal::UnsupportedAgent.message()
        };
        assert_eq!(composer.submit_error(), Some(expected_msg));
    }

    app.execute_composer_actions(
        ctx,
        panel_id,
        vec![ComposerAction::SelectModel {
            model_id: target_model,
            effort: target_effort,
        }],
        PanelAgentState::WaitingForInput,
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, "keep my unsent prompt");
    if supported {
        assert!(
            app.sync.has_active_model_switch(panel_id),
            "{kind:?} WaitingForInput: must enqueue model switch job"
        );
        if kind == AgentKind::Codex {
            assert!(take_writes(&writes).is_empty(), "the live input line comes first");
            let (first_written, typed_at) = wait_for_first_keys(app, &writes, t0);
            assert_eq!(first_written, b"\x15/model gpt-5.4 --reasoning=low");
            let _ = app.step_model_switches(typed_at + Duration::from_millis(1_100));
            let enter_written: Vec<u8> = take_writes(&writes).into_iter().flatten().collect();
            assert_eq!(enter_written, b"\r");
        }
        app.cancel_model_switch_for_panel(panel_id, t0);
    } else {
        assert!(take_writes(&writes).is_empty());
        assert_eq!(
            composer.submit_error(),
            Some(ModelSwitchRefusal::UnsupportedAgent.message())
        );
    }
}

#[test]
fn select_model_matrix_over_all_seven_agent_kinds_and_panel_states_preserves_draft_and_guards_writes() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    for (idx, kind) in ALL_AGENT_KINDS.into_iter().enumerate() {
        assert_select_model_matrix_for_kind(&ctx, &mut app, idx, kind, t0);
    }
    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn selecting_already_active_model_writes_zero_bytes_and_keeps_draft() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    app.sync.test_agent_catalogs = vec![catalog_for(PanelKind::Claude)];

    let replay = b"\x1b[?2004h\xe2\x9d\xaf /model opus\r\n  \xe2\x8e\xbf  Set model to Opus 5.5\r\n\xe2\x9d\xaf /effort medium\r\n  \xe2\x8e\xbf  Set effort level to medium\r\n\xe2\x9d\xaf Check tide\r\n\r\n\xe2\x8f\xba Done.\r\n\xe2\x9d\xaf \r\n";
    let (panel_id, writes) = add_capturing_panel(&mut app, PanelKind::Claude, replay, [40.0, 40.0], [820.0, 560.0]);
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    assert_eq!(
        app.board
            .panel(panel_id)
            .and_then(|p| p.conversation().model_info())
            .map(horizon_conversation::ModelInfo::display_label)
            .as_deref(),
        Some("Opus 5.5 · medium"),
        "live screen reader must extract the active model and effort"
    );
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .draft
        .set_text("draft before unchanged select")
        .expect("set draft");
    let _ = take_writes(&writes);

    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::SelectModel {
            model_id: "claude-opus-5-5".into(),
            effort: "medium".into(),
        }],
        PanelAgentState::WaitingForInput,
    );

    assert!(take_writes(&writes).is_empty(), "unchanged model must write 0 bytes");
    assert!(!app.sync.has_active_model_switch(panel_id));
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert_eq!(composer.draft.text, "draft before unchanged select");
    assert!(composer.submit_error().is_none());
}

/// Step the change until its first keys, because a worker reads the live input line before them. The clock runs from
/// `start`. Gives the keys and their time.
fn wait_for_first_keys(
    app: &mut crate::app::HorizonApp,
    writes: &super::CapturedWrites,
    start: Instant,
) -> (Vec<u8>, Instant) {
    let began = Instant::now();
    loop {
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "timed out waiting for the first keys"
        );
        let now = start + began.elapsed();
        let _ = app.step_model_switches(now);
        let bytes = take_writes(writes).concat();
        if !bytes.is_empty() {
            return (bytes, now);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn claude_effort_only_switch_writes_effort_command_without_model_and_restores_settings() {
    let (tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    let catalog = catalog_for(PanelKind::Claude);
    app.sync.test_agent_catalogs = vec![catalog.clone()];

    let settings_path = tmp.path().join("claude-settings.json");
    let original = "{\n  \"model\": \"opus\",\n  \"effortLevel\": \"medium\"\n}\n";
    std::fs::write(&settings_path, original).expect("write temp settings");

    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = take_writes(&writes);

    let decision = decide_model_switch(&ModelSwitchInput {
        kind: AgentKind::Claude,
        state: PanelAgentState::WaitingForInput,
        card_open: false,
        draft_present: true,
        request: ModelPickerRequest {
            catalog: Some(&catalog),
            model_id: "claude-opus-5-5",
            effort: "high",
            current_model_id: Some("claude-opus-5-5"),
            current_effort: Some("medium"),
            switch_in_flight: false,
            clearing_stopped_prompt: false,
        },
    });
    let ModelSwitchDecision::Switch { mut plan, .. } = decision else {
        panic!("expected Switch decision, got {decision:?}");
    };
    assert!(
        !plan
            .steps
            .iter()
            .any(|step| matches!(step, SwitchStep::Send(b) if b.starts_with(b"/model"))),
        "effort-only plan must not send /model"
    );
    plan.settings = Some(AgentSettingsFile::new(
        settings_path.clone(),
        &["model", "modelSettings", "effortLevel"],
    ));

    app.start_planned_local_model_switch(&ctx, panel_id, "claude-opus-5-5", "high", plan, t0);
    let (first_written, typed_at) = wait_for_first_keys(&mut app, &writes, t0);
    assert_eq!(first_written, b"\x15/effort high");
    let _ = app.step_model_switches(typed_at + Duration::from_millis(500));
    assert_eq!(take_writes(&writes).into_iter().flatten().collect::<Vec<u8>>(), b"\x1b");
    let _ = app.step_model_switches(typed_at + Duration::from_millis(700));
    assert_eq!(take_writes(&writes).into_iter().flatten().collect::<Vec<u8>>(), b"\r");

    std::fs::write(&settings_path, "{\"model\": \"opus\", \"effortLevel\": \"high\"}").expect("simulate claude write");
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(b"Set effort level to high\r\n");

    let restore_deadline = Instant::now() + Duration::from_secs(5);
    let mut finished = Vec::new();
    while finished.is_empty() {
        assert!(Instant::now() < restore_deadline, "timed out waiting for restore");
        finished = app.step_model_switches(typed_at + Duration::from_millis(800));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(finished[0].2, horizon_core::sync::SyncInputOutcome::Delivered);
    assert_eq!(
        std::fs::read_to_string(&settings_path).expect("read restored settings"),
        original,
        "saved Claude settings must be restored after confirmation"
    );
    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn mid_flight_working_transition_and_stop_abort_delayed_model_switch_enter() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t0 = Instant::now();
    set_test_stop_guard_now(&ctx, Some(t0));
    app.sync.test_agent_catalogs = vec![catalog_for(PanelKind::Codex)];

    let codex_replay = decode_idle_fixture(AgentKind::Codex);
    let (panel_id, writes) =
        add_capturing_panel(&mut app, PanelKind::Codex, &codex_replay, [40.0, 40.0], [820.0, 560.0]);
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    let _ = take_writes(&writes);

    // Case 1: Panel becomes Working during Codex's 1 s pause before `\r`.
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::SelectModel {
            model_id: "gpt-5.4-mini".into(),
            effort: "low".into(),
        }],
        PanelAgentState::WaitingForInput,
    );
    let (initial, typed_at) = wait_for_first_keys(&mut app, &writes, t0);
    assert_eq!(initial, b"\x15/model gpt-5.4-mini --reasoning=low");
    assert!(app.sync.has_active_model_switch(panel_id));

    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_agent_status(AgentStatus::Working);
    set_test_stop_guard_now(&ctx, Some(typed_at + Duration::from_millis(1_100)));
    assert!(app.advance_model_switches(&ctx));
    assert!(
        take_writes(&writes).is_empty(),
        "delayed CR must not fire after panel transitions to Working"
    );
    assert!(!app.sync.has_active_model_switch(panel_id));
    assert!(matches!(
        app.sync.local_model_changes.get(&panel_id),
        Some(ModelChangeState::Failed { .. })
    ));

    // Case 2: Pressing Stop cancels an in-flight model switch before delayed `\r`.
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_agent_status(AgentStatus::Idle);
    let t1 = t0 + Duration::from_secs(10);
    set_test_stop_guard_now(&ctx, Some(t1));
    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::SelectModel {
            model_id: "gpt-5.4-mini".into(),
            effort: "low".into(),
        }],
        PanelAgentState::WaitingForInput,
    );
    let (initial, typed_at) = wait_for_first_keys(&mut app, &writes, t1);
    assert_eq!(initial, b"\x15/model gpt-5.4-mini --reasoning=low");
    assert!(app.sync.has_active_model_switch(panel_id));

    app.execute_composer_actions(
        &ctx,
        panel_id,
        vec![ComposerAction::Interrupt],
        PanelAgentState::Working,
    );
    assert!(
        !app.sync.has_active_model_switch(panel_id),
        "Interrupt must cancel any in-flight model switch job"
    );
    let _ = take_writes(&writes);
    let _ = app.step_model_switches(typed_at + Duration::from_secs(2));
    assert!(
        take_writes(&writes).is_empty(),
        "cancelled model switch must write zero bytes after Stop"
    );

    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn dismissing_model_picker_with_esc_or_outside_click_writes_zero_pty_bytes_and_returns_focus() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    app.sync.test_agent_catalogs = vec![catalog_for(PanelKind::Claude)];

    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Conversation);
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .draft
        .set_text("preserve across dismiss")
        .expect("set draft");
    app.sync_composer_focus_for_view(&ctx, panel_id, PanelView::Conversation);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);

    // Open picker and verify its Area renders in Order::Tooltip (strictly above
    // a focused panel's Order::Foreground layer) so dragging or focusing the
    // panel can never bury the popup behind the panel.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .open_model_picker_for_test();
    let _ = frame(&ctx, &mut app, Vec::new());
    let expected_popup_id = egui::Id::unique((format!("panel_{}", panel_id.0), "conversation_model_picker_popup"));
    let expected_layer = egui::LayerId::new(egui::Order::Tooltip, expected_popup_id);
    assert!(
        ctx.memory(|mem| mem.areas().visible_layer_ids().contains(&expected_layer)),
        "open model picker must render on Order::Tooltip strictly above focused panels"
    );
    let _ = frame(&ctx, &mut app, vec![key_press(Key::Escape, Modifiers::NONE)]);
    assert!(take_writes(&writes).is_empty(), "Esc dismissal must write 0 PTY bytes");
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert!(!composer.model_picker_open());
    assert!(composer.has_focus(&ctx));
    assert_eq!(composer.draft.text, "preserve across dismiss");

    // Open picker and dismiss by clicking outside the popup.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .open_model_picker_for_test();
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = frame(&ctx, &mut app, click_events(pos2(10.0, 10.0)));
    assert!(
        take_writes(&writes).is_empty(),
        "outside-click dismissal must write 0 PTY bytes"
    );
    let composer = app
        .panel_render_caches
        .conversation_composers
        .get(&panel_id)
        .expect("composer");
    assert!(!composer.model_picker_open());
    assert!(composer.has_focus(&ctx));
    assert_eq!(composer.draft.text, "preserve across dismiss");
}

#[test]
fn opening_model_picker_writes_zero_bytes_and_in_flight_switch_keeps_conversation_view() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    app.sync.test_agent_catalogs = vec![catalog_for(PanelKind::Claude)];
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [20.0, 20.0],
        [720.0, 520.0],
    );
    app.board.focus(panel_id);
    wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);

    // Click the model chip -> opens Horizon's picker and writes zero bytes to the PTY.
    let chip_rect = app.panel_render_caches.conversation_composers[&panel_id]
        .last_model_chip_screen_rect()
        .expect("model chip screen rect");
    let _ = frame(&ctx, &mut app, click_events(chip_rect.center()));
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id].model_picker_open(),
        "clicking chip with catalog must open Horizon's model picker"
    );
    assert!(
        take_writes(&writes).is_empty(),
        "opening Horizon's model picker must write zero PTY bytes"
    );

    // Start a Horizon-initiated model switch (Pending) and feed a Claude overlay menu frame:
    // Conversation view must stay in place and not switch to Terminal view.
    app.sync.local_model_changes.insert(
        panel_id,
        ModelChangeState::Pending {
            model_id: "claude-sonnet-5-5".into(),
            effort: "medium".into(),
        },
    );
    let overlay_fixture =
        include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-status-overlay.txt");
    let mut overlay_bytes = b"\x1b[?2004h\x1b[2J\x1b[H".to_vec();
    overlay_bytes.extend_from_slice(overlay_fixture.replace('\n', "\r\n").as_bytes());
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(&overlay_bytes);
    wait_for_doc(&ctx, &mut app, panel_id);
    let _ = frame(&ctx, &mut app, Vec::new());

    assert_eq!(
        app.board.panel(panel_id).expect("panel").effective_view(true),
        PanelView::Conversation,
        "Horizon-initiated model switch must keep Conversation view in place"
    );
}

#[test]
fn home_catalog_publishes_live_screen_model_before_first_transcript_turn() {
    let (_home_tmp, home_ctx, mut home_app) = app_with_flag(true);
    home_app.sync.test_agent_catalogs = vec![catalog_for(PanelKind::Claude)];
    let banner_screen = concat!(
        "\x1b[?2004h\r\n",
        " ▐▛███▛█   Claude Code v2.1.337\r\n",
        "▝▜██████▀  Opus 5.5 with high effort · Claude Ultra\r\n",
        " ▝▝   ▝▝   /home/demo/tide-pool\r\n\r\n",
        "\u{276f} Check tide.\r\n\r\n",
        "\u{23fa} Ready.\r\n\r\n",
        "────────────────────────────────────────────────────\r\n",
        "\u{276f}\u{00A0}\r\n",
        "────────────────────────────────────────────────────\r\n",
    )
    .as_bytes();
    let (home_pid, _) = add_capturing_panel(
        &mut home_app,
        PanelKind::Claude,
        banner_screen,
        [20.0, 20.0],
        [720.0, 520.0],
    );
    wait_for_doc(&home_ctx, &mut home_app, home_pid);
    let published = home_app
        .next_sync_catalog_at(Instant::now())
        .expect("home catalog publishes live screen model");
    assert_eq!(published.panels[0].summary.agent_model, "claude-opus-5-5");
    assert_eq!(published.panels[0].summary.agent_effort, "high");
}
