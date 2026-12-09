//! Tests for the Stop control while working: visible with or without a draft,
//! Escape interrupts without losing a draft, exact interrupt bytes per agent
//! kind, and panel working-status fallback.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};
use horizon_conversation::{AgentKind, AgentState, ComposerAction, ConversationDocument};
use horizon_core::{
    AgentStatus, ComposerWriteOutcome, PanelAgentState, derive_agent_state_with_status, plan_composer_action,
};

use super::super::{ComposerProps, ComposerWidgetState};
use super::{key_event, key_release, run_frame};

fn click_at(pos: Pos2) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
        events: vec![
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
        ],
        ..RawInput::default()
    }
}

#[test]
fn stop_button_is_visible_and_clickable_while_working_with_empty_or_draft_composer() {
    for draft_text in ["", "first line\nsecond line\nthird line"] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        if !draft_text.is_empty() {
            state.draft.set_text(draft_text).expect("valid draft");
        }
        let mut props = ComposerProps::new("stop_working");
        props.agent_kind = Some(AgentKind::Claude);
        props.agent_state = AgentState::Working;

        let first = run_frame(&ctx, RawInput::default(), &mut state, &props);
        assert!(
            first.stop_button_visible,
            "Stop button must be visible while working (draft={draft_text:?})"
        );
        let stop_rect = first.primary_button_rect.expect("stop button rect");

        let clicked = run_frame(&ctx, click_at(stop_rect.center()), &mut state, &props);
        assert_eq!(clicked.actions, vec![ComposerAction::Interrupt]);
        assert_eq!(state.draft.text, draft_text, "clicking Stop must preserve draft text");
    }
}

#[test]
fn escape_interrupts_while_working_even_when_composer_holds_draft() {
    for draft_text in ["", "keep this draft while stopping"] {
        let ctx = egui::Context::default();
        let mut state = ComposerWidgetState::new();
        if !draft_text.is_empty() {
            state.draft.set_text(draft_text).expect("valid draft");
        }
        let mut props = ComposerProps::new("esc_working");
        props.agent_kind = Some(AgentKind::Codex);
        props.agent_state = AgentState::Working;

        let warm = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            ..RawInput::default()
        };
        let _ = run_frame(&ctx, warm.clone(), &mut state, &props);
        let _ = run_frame(&ctx, warm, &mut state, &props);
        let input = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 420.0))),
            events: vec![
                key_event(Key::Escape, Modifiers::NONE),
                key_release(Key::Escape, Modifiers::NONE),
            ],
            ..RawInput::default()
        };
        let out = run_frame(&ctx, input, &mut state, &props);
        assert_eq!(
            out.actions,
            vec![ComposerAction::Interrupt],
            "Esc must emit Interrupt while working (draft={draft_text:?})"
        );
        assert_eq!(state.draft.text, draft_text, "Esc while working must keep draft intact");
    }
}

#[test]
fn interrupt_sends_exact_bytes_per_agent_kind() {
    let cases = [
        (AgentKind::Claude, b"\x1b".as_slice()),
        (AgentKind::Codex, b"\x1b".as_slice()),
        (AgentKind::OpenCode, b"\x1b".as_slice()),
        (AgentKind::Agy, b"\x1b".as_slice()),
        (AgentKind::KiloCode, b"\x1b".as_slice()),
        (AgentKind::Pi, b"\x1b".as_slice()),
        (AgentKind::Grok, b"\x03".as_slice()),
    ];
    for (kind, expected) in cases {
        let outcome = plan_composer_action(&ComposerAction::Interrupt, kind, PanelAgentState::Working, true);
        match outcome {
            ComposerWriteOutcome::Write(plan) => {
                assert_eq!(plan.initial.as_slice(), expected, "wrong stop bytes for {kind:?}");
                assert!(plan.follow_up.is_none());
            }
            other => panic!("expected Write for {kind:?}, got {other:?}"),
        }
    }
}

#[test]
fn derive_agent_state_with_status_upgrades_idle_doc_when_panel_is_working() {
    let doc = ConversationDocument {
        revision: 1,
        blocks: Vec::new(),
        status: None,
        permission_prompt: None,
        has_conversation_form: true,
        agent_sent_files: Vec::new(),
    };
    assert_eq!(
        derive_agent_state_with_status(Some(&doc), true, false, AgentStatus::Working),
        PanelAgentState::Working
    );
    assert_eq!(
        derive_agent_state_with_status(Some(&doc), true, false, AgentStatus::Idle),
        PanelAgentState::WaitingForInput
    );
    assert_eq!(
        derive_agent_state_with_status(Some(&doc), false, false, AgentStatus::Working),
        PanelAgentState::Exited
    );
}
