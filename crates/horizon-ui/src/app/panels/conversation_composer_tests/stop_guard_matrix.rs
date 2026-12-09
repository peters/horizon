//! Exhaustive table-driven tests for the unified per-panel `StopEpisodeGuard`
//! across all seven `AgentKind`s, every interactive audit-table input path,
//! every interrupt-like key/encoding, and every timing phase (inside window,
//! after window, next episode).

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AgentKind, ComposerAction, ForwardedKey, PermissionPromptForm, QuestionCardForm};
use horizon_core::{AgentStatus, PanelAgentState, PanelKind, PanelView, STOP_POST_COOLDOWN};

use super::{add_capturing_panel, app_with_flag, frame, key_press, take_writes, wait_for_doc};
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
        PanelAgentState::Exited | PanelAgentState::AlternateScreen => b"",
    }
}

/// Interactive input paths from the Stop-guard audit table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuditPath {
    ComposerKeyDispatch,
    ComposerStopControl,
    ConversationTerminalHandler,
    TerminalViewHandler,
    QuestionCardOpen,
    PermissionOrOverlayOpen,
}

const ALL_AUDIT_PATHS: [AuditPath; 6] = [
    AuditPath::ComposerKeyDispatch,
    AuditPath::ComposerStopControl,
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
    NextEpisode,
}

const ALL_TIMING_PHASES: [TimingPhase; 3] = [
    TimingPhase::InsideWindow,
    TimingPhase::AfterWindow,
    TimingPhase::NextEpisode,
];

fn key_applies_to_path(path: AuditPath, key: InterruptKey) -> bool {
    match (path, key) {
        (AuditPath::ComposerStopControl, InterruptKey::StopControl)
        | (
            AuditPath::ComposerKeyDispatch | AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen,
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

fn expected_pty_bytes(kind: AgentKind, path: AuditPath, key: InterruptKey, phase: TimingPhase) -> Vec<u8> {
    match phase {
        TimingPhase::InsideWindow => match path {
            AuditPath::ComposerKeyDispatch
            | AuditPath::ComposerStopControl
            | AuditPath::ConversationTerminalHandler
            | AuditPath::TerminalViewHandler => Vec::new(),
            AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => match key {
                InterruptKey::StopControl => expected_stop_control_bytes(kind, PanelAgentState::OverlayOpen).to_vec(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
                    b"\x03".to_vec()
                }
            },
        },
        TimingPhase::AfterWindow => match path {
            AuditPath::ComposerStopControl => {
                expected_stop_control_bytes(kind, PanelAgentState::WaitingForInput).to_vec()
            }
            AuditPath::ComposerKeyDispatch | AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => {
                match key {
                    InterruptKey::StopControl => Vec::new(),
                    InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                    InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
                        b"\x03".to_vec()
                    }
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
        TimingPhase::NextEpisode => match path {
            AuditPath::ComposerStopControl => expected_stop_control_bytes(kind, PanelAgentState::Working).to_vec(),
            AuditPath::ComposerKeyDispatch => match key {
                InterruptKey::StopControl => Vec::new(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => {
                    expected_stop_control_bytes(kind, PanelAgentState::Working).to_vec()
                }
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
                    b"\x03".to_vec()
                }
            },
            AuditPath::QuestionCardOpen | AuditPath::PermissionOrOverlayOpen => match key {
                InterruptKey::StopControl => Vec::new(),
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => b"\x1b".to_vec(),
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
                    b"\x03".to_vec()
                }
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
        TimingPhase::NextEpisode => {
            let action = match key {
                InterruptKey::StopControl => return,
                InterruptKey::EscLegacy | InterruptKey::EscKittyPressRelease => ComposerAction::Interrupt,
                InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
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
        InterruptKey::CtrlCLegacy | InterruptKey::CtrlCKittyPressRelease | InterruptKey::CtrlCCopyEvent => {
            ComposerAction::ForwardKey(ForwardedKey::CtrlC)
        }
    };
    app.execute_composer_actions(ctx, panel_id, vec![action], state);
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
                TimingPhase::NextEpisode => PanelAgentState::Working,
            };
            app.execute_composer_actions(ctx, panel_id, vec![ComposerAction::Interrupt], state);
        }
        AuditPath::ComposerKeyDispatch => dispatch_composer_key_cell(ctx, app, panel_id, key, phase),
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
                    // Reset guard and start a fresh Stop episode at t0.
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

                    // Agent returns to idle at +130 ms (before the 600 ms window ends).
                    let t_idle = t0 + Duration::from_millis(130);
                    let _ = app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().observe(
                        PanelAgentState::WaitingForInput,
                        AgentStatus::Idle,
                        None,
                        t_idle,
                    );

                    // Advance deterministic clock to the tested timing phase.
                    let t_check = match phase {
                        TimingPhase::InsideWindow => t0 + Duration::from_millis(300),
                        TimingPhase::AfterWindow => t0 + STOP_POST_COOLDOWN + Duration::from_millis(10),
                        TimingPhase::NextEpisode => {
                            let t_next = t0 + STOP_POST_COOLDOWN + Duration::from_millis(100);
                            let _ = app.board.panel_mut(panel_id).expect("panel").stop_guard_mut().observe(
                                PanelAgentState::Working,
                                AgentStatus::Working,
                                Some("Working…"),
                                t_next,
                            );
                            t_next
                        }
                    };
                    set_test_stop_guard_now(&ctx, Some(t_check));
                    let _ = take_writes(&writes);

                    dispatch_cell(&ctx, &mut app, panel_id, path, key, phase);
                    let actual: Vec<u8> = take_writes(&writes).into_iter().flatten().collect();
                    let expected = expected_pty_bytes(kind, path, key, phase);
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
        //    Ctrl+C copies locally and writes 0 bytes to the PTY.
        let _ = frame(&ctx, &mut app, vec![Event::Text("tide table".to_owned())]);
        let _ = frame(&ctx, &mut app, vec![key_press(Key::A, Modifiers::CTRL)]);
        let _ = take_writes(&writes);
        let _ = frame(&ctx, &mut app, plain_ctrl_c_copy_events());
        assert!(
            take_writes(&writes).is_empty(),
            "{kind:?}: Ctrl+C with a composer selection outside window must copy locally and write 0 bytes"
        );
    }

    set_test_stop_guard_now(&ctx, None);
}
