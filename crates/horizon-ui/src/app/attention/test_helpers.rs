use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use horizon_conversation::LaneSummary;
use horizon_core::AttentionBoard;
use horizon_core::agent_work::{AgentBrief, AgentContextUse, AgentNotice, PromptDetail};

use super::super::panel_chrome::context_readouts;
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

    pub(in crate::app) fn set_prompt_detail_for_test(&mut self, panel: &str, detail: PromptDetail) {
        if detail.is_empty() {
            self.prompt_details.remove(panel);
        } else {
            self.prompt_details.insert(panel.to_owned(), detail);
        }
    }

    pub(in crate::app) fn set_agent_notices(&mut self, notices: HashMap<String, Arc<Vec<AgentNotice>>>) {
        self.agent_notices = notices;
    }

    pub(in crate::app) fn set_logged_lane_for_test(&mut self, panel: &str, lane: Option<LaneSummary>) {
        self.lanes = lane
            .into_iter()
            .map(|lane| (panel.to_owned(), Arc::new(lane)))
            .collect();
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
