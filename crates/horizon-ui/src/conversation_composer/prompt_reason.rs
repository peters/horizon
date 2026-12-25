//! A reason that names an open prompt of the home ends with that prompt.

use horizon_conversation::{AgentState, ComposerError};
use horizon_core::PanelAgentState;

use super::{ComposerLastSendResult, ComposerWidgetState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ComposerInlineRefusal {
    pub(super) message: String,
    pub(super) kind: ComposerLastSendResult,
    pub(super) recorded_in_state: Option<PanelAgentState>,
    /// The reason names an open prompt, and the home withdrew its conversation while the reason was there.
    pub(super) prompt_seen: bool,
}

impl ComposerWidgetState {
    /// The home withdrew its conversation, as it does while a prompt is open.
    pub(crate) fn note_prompt_at_home(&mut self) {
        if self.home_offline() {
            return;
        }
        if let Some(refusal) = self.submit_error.as_mut() {
            refusal.prompt_seen = refusal.prompt_seen || ComposerError::is_open_prompt_text(&refusal.message);
        }
    }

    /// The home sends its conversation, and `state` comes from it.
    ///
    /// Only a conversation after a withdrawal shows that the prompt closed. While the prompt is open, the state of the
    /// panel is the one of an agent that waits, and a refusal can arrive before the withdrawal.
    pub(crate) fn end_reason_of_closed_prompt(&mut self, state: PanelAgentState) {
        if !self.home_offline() && state.composer_agent_state() != AgentState::Asking {
            self.submit_error.take_if(|refusal| refusal.prompt_seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::QuestionCardForm;

    use super::*;

    fn refused(offline: Option<&'static str>) -> ComposerWidgetState {
        let mut state = ComposerWidgetState::default();
        state.update_submit_hold(offline, false);
        state.set_submit_error(ComposerError::PermissionRequiresChoice.to_string());
        state
    }

    #[test]
    fn prompt_reason_stays_while_the_conversation_asks_a_question() {
        let mut state = refused(None);
        state.note_prompt_at_home();
        state.end_reason_of_closed_prompt(PanelAgentState::QuestionOpen(QuestionCardForm::Queued));
        assert!(state.submit_error().is_some());
        state.end_reason_of_closed_prompt(PanelAgentState::WaitingForInput);
        assert_eq!(state.submit_error(), None);
    }

    #[test]
    fn prompt_reason_needs_a_home_that_is_online_for_both_signals() {
        let mut state = refused(Some("offline"));
        state.note_prompt_at_home();
        state.update_submit_hold(None, false);
        state.end_reason_of_closed_prompt(PanelAgentState::Working);
        assert!(state.submit_error().is_some());

        state.note_prompt_at_home();
        state.update_submit_hold(Some("offline"), false);
        state.end_reason_of_closed_prompt(PanelAgentState::Working);
        assert!(state.submit_error().is_some());
    }
}
