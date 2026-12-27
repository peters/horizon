//! The one rule for a composer whose home is offline: nothing goes out, and nothing waits for the return.

use std::time::Instant;

use egui::Context;
use horizon_conversation::ComposerAction;
use horizon_core::{ClearContextRefusal, MODEL_READ_ONLY_REASON, PanelAgentState, PanelId};

use super::super::HorizonApp;
use super::super::sync::{PanelKey, SyncController};

pub(super) const OFFLINE_DRAFT_NOTICE: &str = "Draft not queued. Send it when connected.";

impl SyncController {
    pub(in crate::app) fn offline_draft_notice(
        &self,
        panel_id: PanelId,
        key: Option<&PanelKey>,
    ) -> Option<&'static str> {
        let offline = match key {
            Some((node, _)) => !self.home_node_reachable(node),
            None => self.is_mirror_panel(panel_id),
        };
        offline.then_some(OFFLINE_DRAFT_NOTICE)
    }

    pub(super) fn composer_offline(&self, panel_id: PanelId) -> bool {
        self.offline_draft_notice(panel_id, self.remote_panel_key(panel_id).as_ref())
            .is_some()
    }
}

impl HorizonApp {
    /// An answer or a Stop would wait for the link and then act on a later screen. A message and a model choice give
    /// a notice.
    pub(super) fn drop_offline_composer_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        now: Instant,
    ) {
        match action {
            ComposerAction::Submit { .. } => {
                let draft = self.take_submitted_draft(panel_id);
                self.handle_refused_composer_action(panel_id, action, agent_state, draft, OFFLINE_DRAFT_NOTICE);
            }
            ComposerAction::SelectModel { .. } => {
                self.record_model_switch_refusal(ctx, panel_id, MODEL_READ_ONLY_REASON, None, now);
            }
            ComposerAction::ClearContext => {
                self.show_submit_error(panel_id, ClearContextRefusal::HomeOffline.message());
            }
            _ => {}
        }
    }
}
