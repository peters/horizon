use std::time::Duration;

use horizon_core::AttentionBoard;
use horizon_core::agent_work::{
    AgentBrief, AgentContextUse, AgentModelInUse, PromptDetail, SessionHelpers, SessionPullRequests, TokenTotals,
};

use super::super::panel_chrome::{HelpersReadout, context_readouts};
use super::AttentionState;

impl AttentionState {
    pub(in crate::app) fn set_brief_for_test(&mut self, panel: &str, brief: AgentBrief) {
        if brief.is_empty() {
            self.briefs.remove(panel);
        } else {
            self.briefs.insert(panel.to_owned(), brief);
        }
    }

    pub(in crate::app) fn set_context_use_for_test(&mut self, panel: &str, context: AgentContextUse) {
        self.git_facts.entry(panel.to_owned()).or_default().context_use = Some(context);
        self.context_readouts = context_readouts(&self.git_facts);
    }

    pub(in crate::app) fn set_model_in_use_for_test(&mut self, panel: &str, model: AgentModelInUse) {
        self.git_facts.entry(panel.to_owned()).or_default().model_in_use = Some(model);
    }

    pub(in crate::app) fn set_session_tokens_for_test(
        &mut self,
        panel: &str,
        tokens: Option<TokenTotals>,
        tokens_complete: bool,
    ) {
        let entry = self.git_facts.entry(panel.to_owned()).or_default();
        entry.tokens = tokens;
        entry.tokens_complete = tokens_complete;
    }

    pub(in crate::app) fn set_pull_requests_for_test(&mut self, panel: &str, pull_requests: SessionPullRequests) {
        self.git_facts.entry(panel.to_owned()).or_default().pull_requests = pull_requests;
    }

    pub(in crate::app) fn set_helpers_for_test(&mut self, panel: &str, helpers: &SessionHelpers) {
        self.helpers.insert(panel.to_owned(), helpers.clone());
        if let Some(readout) = HelpersReadout::from_session_helpers(helpers) {
            self.helpers_readouts.insert(panel.to_owned(), readout);
        } else {
            self.helpers_readouts.remove(panel);
        }
    }

    pub(in crate::app) fn set_prompt_detail_for_test(&mut self, panel: &str, detail: PromptDetail) {
        if detail.is_empty() {
            self.prompt_details.remove(panel);
        } else {
            self.prompt_details.insert(panel.to_owned(), detail);
        }
    }

    pub(in crate::app) fn board_mut_for_test(&mut self) -> &mut AttentionBoard {
        self.version = self.version.wrapping_add(1);
        &mut self.states
    }

    pub(in crate::app) fn wait_until_idle(&self, timeout: Duration) -> bool {
        self.worker
            .as_ref()
            .is_none_or(|worker| worker.wait_until_idle(timeout))
    }

    pub(in crate::app) fn has_pending_settle(&self) -> bool {
        self.states.has_pending_settle()
    }
}
