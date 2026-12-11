//! Exhaustive table-driven tests for the per-panel `StopGuard` across all
//! seven `AgentKind`s, every interactive audit-table input path, every
//! interrupt-like key/encoding, and every timing phase (inside the Stop
//! window, after it with an idle agent, after it with a working agent).

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AgentKind, ComposerAction, ForwardedKey, PermissionPromptForm, QuestionCardForm};
use horizon_core::sync::{SyncAgentModelCatalog, SyncAgentModelOption};
use horizon_core::{AgentStatus, Config, PanelAgentState, PanelKind, PanelView, STOP_POST_COOLDOWN};

use super::{add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_doc};
use crate::conversation_composer::copy_event_forwards_ctrl_c;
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

fn decode_fixture(raw: &str) -> Vec<u8> {
    let mut bytes = b"\x1b[?2004h\x1b[2J\x1b[H".to_vec();
    bytes.extend_from_slice(raw.replace("\\x1b", "\x1b").replace('\n', "\r\n").as_bytes());
    bytes
}

fn idle_fixture_for(kind: AgentKind) -> &'static str {
    match kind {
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
    }
}

fn expected_stop_control_bytes(kind: AgentKind, state: PanelAgentState) -> &'static [u8] {
    match state {
        PanelAgentState::WaitingForInput => b"\x03",
        PanelAgentState::Working
        | PanelAgentState::QuestionOpen(_)
        | PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen => match kind {
            AgentKind::Claude
            | AgentKind::Codex
            | AgentKind::OpenCode
            | AgentKind::Agy
            | AgentKind::KiloCode
            | AgentKind::Pi => b"\x1b",
            AgentKind::Grok => b"\x03",
        },
        PanelAgentState::Starting | PanelAgentState::Exited | PanelAgentState::AlternateScreen => b"",
    }
}

/// Interactive input paths from the Stop-guard audit table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuditPath {
    ComposerKeyDispatch,
    ComposerStopControl,
    ModelPickerOpen,
    ConversationTerminalHandler,
    TerminalViewHandler,
    QuestionCardOpen,
    PermissionOrOverlayOpen,
}

const ALL_AUDIT_PATHS: [AuditPath; 7] = [
    AuditPath::ComposerKeyDispatch,
    AuditPath::ComposerStopControl,
    AuditPath::ModelPickerOpen,
    AuditPath::ConversationTerminalHandler,
    AuditPath::TerminalViewHandler,
    AuditPath::QuestionCardOpen,
    AuditPath::PermissionOrOverlayOpen,
];

/// Interrupt-like keys and encodings checked across every path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InterruptKey {
    StopControl,
    EscLegacy,
    EscKittyPressRelease,
    CtrlCLegacy,
    CtrlCKittyPressRelease,
    CtrlCCopyEvent,
}

const ALL_INTERRUPT_KEYS: [InterruptKey; 6] = [
    InterruptKey::StopControl,
    InterruptKey::EscLegacy,
    InterruptKey::EscKittyPressRelease,
    InterruptKey::CtrlCLegacy,
    InterruptKey::CtrlCKittyPressRelease,
    InterruptKey::CtrlCCopyEvent,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimingPhase {
    InsideWindow,
    AfterWindow,
    AfterWindowWorking,
}

const ALL_TIMING_PHASES: [TimingPhase; 3] = [
    TimingPhase::InsideWindow,
    TimingPhase::AfterWindow,
    TimingPhase::AfterWindowWorking,
];

fn key_applies_to_path(path: AuditPath, key: InterruptKey) -> bool {
    match (path, key) {
        (AuditPath::ComposerStopControl, InterruptKey::StopControl)
        | (
            AuditPath::ComposerKeyDispatch
            | AuditPath::ModelPickerOpen
            | AuditPath::QuestionCardOpen
            | AuditPath::PermissionOrOverlayOpen,
            InterruptKey::EscLegacy
            | InterruptKey::EscKittyPressRelease
            | InterruptKey::CtrlCLegacy
            | InterruptKey::CtrlCKittyPressRelease
            | InterruptKey::CtrlCCopyEvent,
        )
        | (
            AuditPath::ConversationTerminalHandler | AuditPath::TerminalViewHandler,
            InterruptKey::EscLegacy
            | InterruptKey::EscKittyPressRelease
            | InterruptKey::CtrlCLegacy
            | InterruptKey::CtrlCKittyPressRelease,
        ) => true,
        (AuditPath::ComposerStopControl, _)
        | (_, InterruptKey::StopControl)
        | (AuditPath::ConversationTerminalHandler | AuditPath::TerminalViewHandler, InterruptKey::CtrlCCopyEvent) => {
            false
        }
    }
}

fn key_release(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: false,
        repeat: false,
        modifiers,
    }
}

fn plain_ctrl_c_copy_events() -> Vec<Event> {
    vec![Event::ModifiersChanged(Modifiers::CTRL), Event::Copy]
}

fn set_kitty_mode(app: &mut crate::app::HorizonApp, panel_id: horizon_core::PanelId, enabled: bool) {
    let seq: &[u8] = if enabled { b"\x1b[=3u" } else { b"\x1b[=0u" };
    app.board
        .panel(panel_id)
        .expect("panel")
        .terminal()
        .expect("terminal")
        .feed_static_bytes(seq);
}

fn expected_ctrl_c_copy_event_bytes(copy_event_is_ctrl_c: bool) -> Vec<u8> {
    if copy_event_is_ctrl_c {
        b"\x03".to_vec()
    } else {
        Vec::new()
    }
}

fn expected_pty_bytes(
    kind: AgentKind,
    path: AuditPath,
    key: InterruptKey,
    phase: TimingPhase,
    copy_event_is_ctrl_c: bool,
) -> Vec<u8> {
    match phase {
        TimingPhase::InsideWindow => match path {
            AuditPath::ComposerKeyDispatch
            | AuditPath::ComposerStopControl
            | AuditPath::ModelPickerOpen
            | AuditPath::ConversationTerminalHandler
            | AuditPath::TerminalViewHandler => Vec::new(),
            AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => match key {
                InterruptKey::StopControl => expected_stop_control_bytes(kind, PanelAgentState::OverlayOpen).to_vec(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => b"\x03".to_vec(),
                InterruptKey::CtrlCCopyEvent => expected_ctrl_c_copy_event_bytes(copy_event_is_ctrl_c),
            },
        },
        TimingPhase::AfterWindow => match path {
            AuditPath::ModelPickerOpen => Vec::new(),
            AuditPath::ComposerStopControl => {
                expected_stop_control_bytes(kind, PanelAgentState::WaitingForInput).to_vec()
            }
            AuditPath::ComposerKeyDispatch | AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => {
                match key {
                    InterruptKey::StopControl => Vec::new(),
                    InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                    InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => b"\x03".to_vec(),
                    InterruptKey::CtrlCCopyEvent => expected_ctrl_c_copy_event_bytes(copy_event_is_ctrl_c),
                }
            }
            AuditPath::ConversationTerminalHandler | AuditPath::TerminalViewHandler => match key {
                InterruptKey::StopControl | InterruptKey::CtrlCCopyEvent => Vec::new(),
                InterruptKey::EscLegacy => b"\x1b".to_vec(),
                InterruptKey::EscKittyPressRelease => b"\x1b[27u\x1b[27;1:3u".to_vec(),
                InterruptKey::CtrlCLegacy => b"\x03".to_vec(),
                InterruptKey::CtrlCKittyPressRelease => b"\x1b[99;5u\x1b[99;5:3u".to_vec(),
            },
        },
        TimingPhase::AfterWindowWorking => match path {
            AuditPath::ModelPickerOpen => Vec::new(),
            AuditPath::ComposerStopControl => expected_stop_control_bytes(kind, PanelAgentState::Working).to_vec(),
            AuditPath::ComposerKeyDispatch => match key {
                InterruptKey::StopControl => Vec::new(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => {
                    expected_stop_control_bytes(kind, PanelAgentState::Working).to_vec()
                }
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => b"\x03".to_vec(),
                InterruptKey::CtrlCCopyEvent => expected_ctrl_c_copy_event_bytes(copy_event_is_ctrl_c),
            },
            AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => match key {
                InterruptKey::StopControl => Vec::new(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => b"\x03".to_vec(),
                InterruptKey::CtrlCCopyEvent => expected_ctrl_c_copy_event_bytes(copy_event_is_ctrl_c),
            },
            AuditPath::ConversationTerminalHandler | AuditPath::TerminalViewHandler => match key {
                InterruptKey::StopControl | InterruptKey::CtrlCCopyEvent => Vec::new(),
                InterruptKey::EscLegacy => b"\x1b".to_vec(),
                InterruptKey::EscKittyPressRelease => b"\x1b[27u\x1b[27;1:3u".to_vec(),
                InterruptKey::CtrlCLegacy => b"\x03".to_vec(),
                InterruptKey::CtrlCKittyPressRelease => b"\x1b[99;5u\x1b[99;5:3u".to_vec(),
            },
        },
    }
}

fn dispatch_composer_key_cell(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    key: InterruptKey,
    phase: TimingPhase,
) {
    app.board
        .panel_mut(panel_id)
        .expect("panel")
        .set_view(PanelView::Conversation);
    app.sync_composer_focus_for_view(ctx, panel_id, PanelView::Conversation);
    let _ = frame(ctx, app, Vec::new());

    match phase {
        TimingPhase::InsideWindow | TimingPhase::AfterWindow => {
            let events = match key {
                InterruptKey::StopControl => Vec::new(),
                InterruptKey::EscLegacy => vec![key_press(Key::Escape, Modifiers::NONE)],
                InterruptKey::EscKittyPressRelease => vec![
                    key_press(Key::Escape, Modifiers::NONE),
                    key_release(Key::Escape, Modifiers::NONE),
                ],
                InterruptKey::CtrlCLegacy => vec![key_press(Key::C, Modifiers::CTRL)],
                InterruptKey::CtrlCKittyPressRelease => {
                    vec![key_press(Key::C, Modifiers::CTRL), key_release(Key::C, Modifiers::CTRL)]
                }
                InterruptKey::CtrlCCopyEvent => plain_ctrl_c_copy_events(),
            };
            let _ = frame(ctx, app, events);
        }
        TimingPhase::AfterWindowWorking => {
            let action = match key {
                InterruptKey::StopControl => return,
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => ComposerAction::Interrupt,
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => {
                    ComposerAction::ForwardKey(ForwardedKey::CtrlC)
                }
                InterruptKey::CtrlCCopyEvent => {
                    if !copy_event_forwards_ctrl_c(ctx.os()) {
                        return;
                    }
                    ComposerAction::ForwardKey(ForwardedKey::CtrlC)
                }
            };
            app.execute_composer_actions(ctx, panel_id, vec![action], PanelAgentState::Working);
        }
    }
}

fn dispatch_card_or_overlay_cell(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    key: InterruptKey,
    state: PanelAgentState,
) {
    let action = match key {
        InterruptKey::StopControl => return,
        InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => ComposerAction::ForwardKey(ForwardedKey::Esc),
        InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease => {
            ComposerAction::ForwardKey(ForwardedKey::CtrlC)
        }
        InterruptKey::CtrlCCopyEvent => {
            if !copy_event_forwards_ctrl_c(ctx.os()) {
                return;
            }
            ComposerAction::ForwardKey(ForwardedKey::CtrlC)
        }
    };
    app.execute_composer_actions(ctx, panel_id, vec![action], state);
}

fn dispatch_model_picker_open_cell(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    key: InterruptKey,
    phase: TimingPhase,
) {
    let panel_kind = app.board.panel(panel_id).expect("panel").kind;
    let sync_kind = Config::to_sync_panel_kind(panel_kind) as i32;
    if !app.sync.test_agent_catalogs.iter().any(|c| c.kind == sync_kind) {
        app.sync.test_agent_catalogs.push(SyncAgentModelCatalog {
            node_id: String::new(),
            kind: sync_kind,
            fetched_at_ms: 1,
            models: vec![
                SyncAgentModelOption {
                    id: "model-alpha".into(),
                    label: "Alpha".into(),
                    ..SyncAgentModelOption::default()
                },
                SyncAgentModelOption {
                    id: "model-beta".into(),
                    label: "Beta".into(),
                    ..SyncAgentModelOption::default()
                },
            ],
        });
    }
    if let Some(panel) = app.board.panel_mut(panel_id) {
        panel.set_view(PanelView::Conversation);
        panel.set_agent_status(if phase == TimingPhase::AfterWindowWorking {
            AgentStatus::Working
        } else {
            AgentStatus::Idle
        });
    }
    app.sync_composer_focus_for_view(ctx, panel_id, PanelView::Conversation);
    let _ = frame(ctx, app, Vec::new());
    app.panel_render_caches
        .conversation_composers
        .entry(panel_id)
        .or_default()
        .open_model_picker_for_test();
    // Render one frame with the popup open (even with focus surrendered from
    // the text field) so `picker_was_open` and `last_popup_rect` are active.
    if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
        composer.release_focus(ctx);
    }
    let _ = frame(ctx, app, Vec::new());
    let live_state = app.live_panel_agent_state(panel_id, crate::terminal_widget::stop_guard_now(ctx));
    let picker_can_open = panel_kind
        .conversation_agent_kind()
        .is_some_and(horizon_core::agent_kind_supports_model_picker)
        && live_state == Some(PanelAgentState::WaitingForInput);
    if !picker_can_open {
        assert!(
            !app.panel_render_caches
                .conversation_composers
                .get(&panel_id)
                .is_some_and(crate::conversation_composer::ComposerWidgetState::model_picker_open),
            "model picker must stay closed for unsupported kind or non-idle state ({panel_kind:?}, {live_state:?})"
        );
        return;
    }
    assert!(
        app.panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(crate::conversation_composer::ComposerWidgetState::model_picker_open),
        "model picker must be open before dispatching {key:?}"
    );

    let events = match key {
        InterruptKey::StopControl => Vec::new(),
        InterruptKey::EscLegacy => vec![key_press(Key::Escape, Modifiers::NONE)],
        InterruptKey::EscKittyPressRelease => vec![
            key_press(Key::Escape, Modifiers::NONE),
            key_release(Key::Escape, Modifiers::NONE),
        ],
        InterruptKey::CtrlCLegacy => vec![key_press(Key::C, Modifiers::CTRL)],
        InterruptKey::CtrlCKittyPressRelease => {
            vec![key_press(Key::C, Modifiers::CTRL), key_release(Key::C, Modifiers::CTRL)]
        }
        InterruptKey::CtrlCCopyEvent => plain_ctrl_c_copy_events(),
    };
    let _ = frame(ctx, app, events);

    if matches!(key, InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease) {
        let composer = app
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .expect("composer state");
        assert!(
            !composer.model_picker_open(),
            "{key:?} must close the open model picker"
        );
        assert!(
            composer.has_focus(ctx),
            "{key:?} closing the model picker must return keyboard focus to the composer"
        );
    } else if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
        composer.close_model_picker_for_test();
    }
    if let Some(panel) = app.board.panel_mut(panel_id) {
        panel.set_agent_status(AgentStatus::Idle);
    }
}

fn dispatch_cell(
    ctx: &egui::Context,
    app: &mut crate::app::HorizonApp,
    panel_id: horizon_core::PanelId,
    path: AuditPath,
    key: InterruptKey,
    phase: TimingPhase,
) {
    let kitty = matches!(
        key,
        InterruptKey::EscKittyPressRelease | InterruptKey::CtrlCKittyPressRelease
    );
    set_kitty_mode(app, panel_id, kitty);

    match path {
        AuditPath::ComposerStopControl => {
            let state = match phase {
                TimingPhase::InsideWindow | TimingPhase::AfterWindow => PanelAgentState::WaitingForInput,
                TimingPhase::AfterWindowWorking => PanelAgentState::Working,
            };
            app.execute_composer_actions(ctx, panel_id, vec![ComposerAction::Interrupt], state);
        }
        AuditPath::ComposerKeyDispatch => dispatch_composer_key_cell(ctx, app, panel_id, key, phase),
        AuditPath::ModelPickerOpen => dispatch_model_picker_open_cell(ctx, app, panel_id, key, phase),
        AuditPath::ConversationTerminalHandler => {
            app.board
                .panel_mut(panel_id)
                .expect("panel")
                .set_view(PanelView::Conversation);
            if let Some(composer) = app.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.release_focus(ctx);
            }
            let _ = frame(ctx, app, Vec::new());
            send_terminal_key_events(ctx, app, key);
        }
        AuditPath::TerminalViewHandler => {
            app.board
                .panel_mut(panel_id)
                .expect("panel")
                .set_view(PanelView::Terminal);
            app.sync_composer_focus_for_view(ctx, panel_id, PanelView::Terminal);
            let _ = frame(ctx, app, Vec::new());
            send_terminal_key_events(ctx, app, key);
        }
        AuditPath::QuestionCardOpen => {
            dispatch_card_or_overlay_cell(
                ctx,
                app,
                panel_id,
                key,
                PanelAgentState::QuestionOpen(QuestionCardForm::Fallback),
            );
        }
        AuditPath::PermissionOrOverlayOpen => {
            dispatch_card_or_overlay_cell(
                ctx,
                app,
                panel_id,
                key,
                PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown),
            );
        }
    }
}

fn send_terminal_key_events(ctx: &egui::Context, app: &mut crate::app::HorizonApp, key: InterruptKey) {
    match key {
        InterruptKey::StopControl | InterruptKey::CtrlCCopyEvent => {}
        InterruptKey::EscLegacy => {
            let _ = frame(ctx, app, vec![key_press(Key::Escape, Modifiers::NONE)]);
        }
        InterruptKey::EscKittyPressRelease => {
            let _ = frame(
                ctx,
                app,
                vec![
                    key_press(Key::Escape, Modifiers::NONE),
                    key_release(Key::Escape, Modifiers::NONE),
                ],
            );
        }
        InterruptKey::CtrlCLegacy => {
            let _ = frame(ctx, app, vec![key_press(Key::C, Modifiers::CTRL)]);
        }
        InterruptKey::CtrlCKittyPressRelease => {
            let _ = frame(
                ctx,
                app,
                vec![key_press(Key::C, Modifiers::CTRL), key_release(Key::C, Modifiers::CTRL)],
            );
        }
    }
}

#[test]
fn all_seven_agent_kinds_x_audit_paths_x_interrupt_keys_match_stop_guard_matrix() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let base_t0 = Instant::now();

    for (kind_idx, kind) in ALL_AGENT_KINDS.into_iter().enumerate() {
        let panel_kind = panel_kind_for(kind);
        let replay = decode_fixture(idle_fixture_for(kind));
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            panel_kind,
            &replay,
            [40.0 + f32::from(u16::try_from(kind_idx).unwrap_or(0)) * 20.0, 40.0],
            [820.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        app.sync_composer_focus_for_view(&ctx, panel_id, PanelView::Conversation);
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = take_writes(&writes);

        for path in ALL_AUDIT_PATHS {
            for key in ALL_INTERRUPT_KEYS {
                if !key_applies_to_path(path, key) {
                    continue;
                }
                for phase in ALL_TIMING_PHASES {
                    // Forget the last Stop and send a new Stop at t0.
                    let t0 = base_t0 + Duration::from_secs(10);
                    set_test_stop_guard_now(&ctx, Some(t0));
                    app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().reset();
                    app.board
                        .panel_mut(panel_id)
                        .expect("panel")
                        .set_view(PanelView::Conversation);
                    app.execute_composer_actions(
                        &ctx,
                        panel_id,
                        vec![ComposerAction::Interrupt],
                        PanelAgentState::Working,
                    );
                    let initial_written: Vec<u8> = take_writes(&writes).into_iter().flatten().collect();
                    assert_eq!(
                        initial_written,
                        expected_stop_control_bytes(kind, PanelAgentState::Working),
                        "{kind:?} / {path:?} / {key:?} / {phase:?}: initial Stop bytes mismatch"
                    );

                    // Advance the deterministic clock to the tested timing
                    // phase. The guard needs no other step between the keys.
                    let t_check = match phase {
                        TimingPhase::InsideWindow => t0 + Duration::from_millis(300),
                        TimingPhase::AfterWindow => t0 + STOP_POST_COOLDOWN,
                        TimingPhase::AfterWindowWorking => t0 + STOP_POST_COOLDOWN + Duration::from_millis(100),
                    };
                    set_test_stop_guard_now(&ctx, Some(t_check));
                    let _ = take_writes(&writes);

                    dispatch_cell(&ctx, &mut app, panel_id, path, key, phase);
                    let actual: Vec<u8> = take_writes(&writes).into_iter().flatten().collect();
                    let expected = expected_pty_bytes(kind, path, key, phase, copy_event_forwards_ctrl_c(ctx.os()));
                    assert_eq!(
                        actual, expected,
                        "mismatch for kind={kind:?} path={path:?} key={key:?} phase={phase:?}"
                    );
                }
            }
        }
    }

    set_test_stop_guard_now(&ctx, None);
}

#[test]
fn ctrl_c_outside_window_copies_selection_and_forwards_when_empty_for_all_seven_kinds() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let t_outside = Instant::now() + Duration::from_secs(60);
    set_test_stop_guard_now(&ctx, Some(t_outside));

    for (kind_idx, kind) in ALL_AGENT_KINDS.into_iter().enumerate() {
        let panel_kind = panel_kind_for(kind);
        let replay = decode_fixture(idle_fixture_for(kind));
        let (panel_id, writes) = add_capturing_panel(
            &mut app,
            panel_kind,
            &replay,
            [40.0 + f32::from(u16::try_from(kind_idx).unwrap_or(0)) * 20.0, 40.0],
            [820.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        app.sync_composer_focus_for_view(&ctx, panel_id, PanelView::Conversation);
        let _ = frame(&ctx, &mut app, Vec::new());
        let _ = take_writes(&writes);

        // 1. Outside the window with an empty composer: Ctrl+C forwards 0x03.
        let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
        assert_eq!(
            take_writes(&writes),
            vec![b"\x03".to_vec()],
            "{kind:?}: Ctrl+C in empty composer outside window must forward 0x03"
        );

        // 2. Outside the window with text and a selection in the composer:
        //    the platform copy shortcut copies locally and writes 0 bytes, and
        //    plain Ctrl+C with a selection also writes 0 bytes to the PTY.
        let copy_event_is_ctrl_c = copy_event_forwards_ctrl_c(ctx.os());
        let select_all_mods = if copy_event_is_ctrl_c {
            Modifiers::CTRL | Modifiers::COMMAND
        } else {
            Modifiers::MAC_CMD | Modifiers::COMMAND
        };
        let _ = frame(&ctx, &mut app, vec![Event::Text("tide table".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::A, select_all_mods)]);
        let _ = take_writes(&writes);
        let copy_events = if copy_event_is_ctrl_c {
            plain_ctrl_c_copy_events()
        } else {
            vec![Event::ModifiersChanged(select_all_mods), Event::Copy]
        };
        let copy_output = frame(&ctx, &mut app, copy_events);
        assert!(
            take_writes(&writes).is_empty(),
            "{kind:?}: copy with a composer selection outside window must copy locally and write 0 bytes"
        );
        assert!(
            copy_output
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == "tide table")),
            "{kind:?}: copy with a composer selection outside window must copy the selected text"
        );
        let _ = frame(&ctx, &mut app, vec![key_press(Key::C, Modifiers::CTRL)]);
        assert!(
            take_writes(&writes).is_empty(),
            "{kind:?}: Ctrl+C with a composer selection outside window must write 0 bytes"
        );
    }

    set_test_stop_guard_now(&ctx, None);
}
