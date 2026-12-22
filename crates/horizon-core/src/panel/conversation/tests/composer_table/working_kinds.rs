//! Which agents take a message during a turn, and what still withholds its Enter.

use horizon_conversation::{AgentKind, ComposerAction, ComposerError, PermissionPromptForm, QuestionCardForm};

use crate::panel::conversation::composer::{
    ComposerWriteOutcome, ExpectedPanelStates, PanelAgentState, plan_composer_action_with_prompt,
};

pub(super) fn plan_in_waiting_state(action: &ComposerAction) -> ComposerWriteOutcome {
    plan_composer_action_with_prompt(action, AgentKind::Claude, PanelAgentState::WaitingForInput, None, true)
}

pub(super) fn assert_working_submit_per_kind(message: &ComposerAction, state: PanelAgentState, label: &str) {
    let command = ComposerAction::Submit {
        text: "/compact now".to_owned(),
        attachments: Vec::new(),
    };
    let path = ComposerAction::Submit {
        text: "/srv/notes.txt is ready".to_owned(),
        attachments: Vec::new(),
    };
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
        for action in [message, &path] {
            assert_eq!(
                plan_composer_action_with_prompt(action, kind, state, None, true),
                plan_in_waiting_state(action),
                "{kind:?} takes a message while it works in {label}"
            );
        }
        assert_eq!(
            plan_composer_action_with_prompt(&command, kind, state, None, true),
            ComposerWriteOutcome::Refused(ComposerError::CommandWhileWorking),
            "{kind:?} gets no command while it works in {label}"
        );
    }
    for kind in [AgentKind::OpenCode, AgentKind::KiloCode, AgentKind::Pi, AgentKind::Grok] {
        for action in [message, &command] {
            assert_eq!(
                plan_composer_action_with_prompt(action, kind, state, None, true),
                ComposerWriteOutcome::Refused(ComposerError::AgentBusy),
                "{kind:?} is not checked in {label}"
            );
        }
    }
}

#[test]
fn an_enter_for_a_queueing_agent_waits_out_only_the_turn() {
    use PanelAgentState::{
        AlternateScreen, Exited, OverlayOpen, PermissionOpen, QuestionOpen, Starting, WaitingForInput, Working,
    };
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
        for initial in [WaitingForInput, Working] {
            let expected = ExpectedPanelStates::for_message_enter(initial, kind);
            assert!(
                expected.matches(WaitingForInput) && expected.matches(Working),
                "{kind:?}"
            );
            for blocked in [
                PermissionOpen(PermissionPromptForm::Unknown),
                QuestionOpen(QuestionCardForm::Fallback),
                QuestionOpen(QuestionCardForm::Queued),
                OverlayOpen,
                Starting,
                Exited,
                AlternateScreen,
            ] {
                assert!(
                    !expected.matches(blocked),
                    "{kind:?} must withhold Enter in {blocked:?}"
                );
            }
        }
    }
    for kind in [AgentKind::OpenCode, AgentKind::KiloCode, AgentKind::Pi, AgentKind::Grok] {
        assert!(
            !ExpectedPanelStates::for_message_enter(WaitingForInput, kind).matches(Working),
            "{kind:?} is not checked"
        );
    }
}
