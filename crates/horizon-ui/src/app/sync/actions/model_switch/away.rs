//! The away side of a model change: it sends `SetAgentModelAction` to the home and settles the answer.

use std::time::Instant;

use egui::Context;
use horizon_conversation::{AgentKind, ConversationDocument};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::sync::{
    SyncAgentModelCatalog, SyncBoardActionKind, SyncDeviceRole, SyncInputOutcome, SyncInputRecord, SyncPanelKind,
    SyncSetAgentModelAction,
};
use horizon_core::{
    Config, MODEL_READ_ONLY_REASON, ModelChangeState, ModelSwitchRefusal, PanelAgentState, PanelId, active_permission,
    active_question, current_label, match_current_label, model_switch_state_refusal,
};

use crate::app::HorizonApp;
use crate::app::sync::SyncController;

/// An in-flight `SetAgentModelAction` sent from this away device to a home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app::sync) struct PendingAwayModelSwitch {
    pub(in crate::app::sync) input_seq: u64,
    pub(in crate::app::sync) model_id: String,
    pub(in crate::app::sync) effort: String,
}

impl SyncController {
    /// Home-published model catalog for `node_id` and `kind` from the latest
    /// `BoardSummary.agent_models`, or `None` when absent or empty.
    pub(in crate::app) fn remote_agent_model_catalog(
        &self,
        node_id: &str,
        kind: SyncPanelKind,
    ) -> Option<SyncAgentModelCatalog> {
        self.cached_summary
            .as_ref()?
            .agent_models
            .iter()
            .find(|cat| cat.node_id == node_id && cat.kind == kind as i32 && !cat.models.is_empty())
            .cloned()
    }

    /// Last known model and effort that the home published for mirrored `panel_id`.
    pub(in crate::app) fn remote_model_in_use(&self, panel_id: PanelId) -> Option<AgentModelInUse> {
        self.remote_state
            .get(&panel_id)
            .and_then(|remote| remote.model_in_use.clone())
    }

    /// Whether an away device cannot send `SetAgentModelAction` to `node_id`
    /// because its role is not Full access or the home is unreachable.
    pub(in crate::app) fn is_remote_model_read_only(&self, node_id: &str) -> bool {
        self.pub_sub
            .1
            .as_ref()
            .is_none_or(|sub| sub.role() != SyncDeviceRole::Full)
            || !self.home_node_reachable(node_id)
    }

    /// Whether this away device is waiting on an in-flight `SetAgentModelAction`
    /// for `panel_id`.
    pub(in crate::app) fn has_active_away_model_switch(&self, panel_id: PanelId) -> bool {
        self.away_model_switches.contains_key(&panel_id)
    }

    #[cfg(test)]
    pub(in crate::app) fn attach_test_subscriber(
        &mut self,
        cfg: &Config,
        sub: horizon_core::sync::SyncSubscriber,
        summary: horizon_core::sync::SyncBoardSummary,
    ) {
        self.cfg_gen.1 = Some(cfg.sync_runtime_fingerprint());
        self.cfg_gen.2 = self.cfg_gen.2.wrapping_add(1);
        self.flags[0] = false;
        self.pub_sub.1 = Some(sub);
        self.cached_summary = Some(summary);
    }

    #[cfg(test)]
    pub(in crate::app) fn take_test_subscriber(&mut self) -> Option<horizon_core::sync::SyncSubscriber> {
        self.pub_sub.1.take()
    }

    #[cfg(test)]
    pub(in crate::app) fn insert_pending_away_model_switch_for_test(
        &mut self,
        panel_id: PanelId,
        input_seq: u64,
        model_id: &str,
        effort: &str,
    ) {
        self.away_model_switches.insert(
            panel_id,
            PendingAwayModelSwitch {
                input_seq,
                model_id: model_id.to_owned(),
                effort: effort.to_owned(),
            },
        );
        self.local_model_changes.insert(
            panel_id,
            ModelChangeState::Pending {
                model_id: model_id.to_owned(),
                effort: effort.to_owned(),
            },
        );
    }
}

impl HorizonApp {
    /// Whether a Horizon-started model switch (local job, away request, or
    /// pending chip state) is currently in flight for `panel_id`.
    pub(in crate::app) fn has_pending_model_switch(&self, panel_id: PanelId) -> bool {
        self.sync
            .local_model_changes
            .get(&panel_id)
            .is_some_and(ModelChangeState::is_pending)
            || self.sync.has_active_model_switch(panel_id)
            || self.sync.has_active_away_model_switch(panel_id)
    }

    /// Send a `SetAgentModelAction` from an away panel's conversation composer
    /// to the owning home, validating role, reachability, state, and catalog
    /// before touching the wire.
    #[expect(
        clippy::too_many_arguments,
        reason = "remote model switch needs context, panel ids, kind, live state, requested model/effort, doc, and clock"
    )]
    pub(in crate::app) fn execute_remote_select_model_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        node_id: &str,
        remote_panel_id: &str,
        kind: AgentKind,
        agent_state: PanelAgentState,
        model_id: &str,
        effort: &str,
        current_doc: Option<&ConversationDocument>,
        now: Instant,
    ) {
        let Some(panel_kind) = self.board.panel(panel_id).map(|p| p.kind) else {
            return;
        };
        if !horizon_core::agent_kind_supports_model_picker(kind) {
            self.record_model_switch_refusal(ctx, panel_id, ModelSwitchRefusal::UnsupportedAgent.message(), None, now);
            return;
        }
        if self.sync.is_remote_model_read_only(node_id) {
            self.record_model_switch_refusal(ctx, panel_id, MODEL_READ_ONLY_REASON, None, now);
            return;
        }
        if self.has_pending_model_switch(panel_id) {
            self.record_model_switch_refusal(ctx, panel_id, ModelSwitchRefusal::SwitchInFlight.message(), None, now);
            return;
        }
        let card_open = active_permission(current_doc).is_some() || active_question(current_doc).is_some();
        if let Some(reason) = model_switch_state_refusal(agent_state, card_open) {
            let bound = reason.is_state_bound().then_some(agent_state);
            self.record_model_switch_refusal(ctx, panel_id, reason.message(), bound, now);
            return;
        }
        let sync_kind = Config::to_sync_panel_kind(panel_kind);
        let Some(catalog) = self.sync.remote_agent_model_catalog(node_id, sync_kind) else {
            self.record_model_switch_refusal(ctx, panel_id, ModelSwitchRefusal::UnknownModel.message(), None, now);
            return;
        };
        let Some(option) = catalog.models.iter().find(|opt| opt.id == model_id) else {
            self.record_model_switch_refusal(ctx, panel_id, ModelSwitchRefusal::UnknownModel.message(), None, now);
            return;
        };
        if !effort.is_empty() && !option.efforts.iter().any(|e| e == effort) {
            self.record_model_switch_refusal(ctx, panel_id, ModelSwitchRefusal::UnknownEffort.message(), None, now);
            return;
        }
        let model_in_use = self.sync.remote_model_in_use(panel_id);
        let combined = current_label(None, model_in_use.as_ref(), Some(&catalog));
        let current = match_current_label(combined.as_deref(), &catalog);
        let same_model = current.model_id.as_deref() == Some(model_id);
        let same_effort = effort.is_empty()
            || current
                .effort
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(effort));
        if same_model && same_effort {
            if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.clear_submit_error();
            }
            ctx.request_repaint();
            return;
        }
        let action = SyncBoardActionKind::SetAgentModel(SyncSetAgentModelAction {
            panel_id: remote_panel_id.to_owned(),
            model_id: model_id.to_owned(),
            effort: effort.to_owned(),
            ..Default::default()
        });
        let Some(input_seq) = self.send_sync_board_action_seq(node_id, action) else {
            self.record_model_switch_refusal(
                ctx,
                panel_id,
                "This device could not send the model change request.",
                None,
                now,
            );
            return;
        };
        self.delayed_composer_writes.cancel_panel(panel_id);
        self.sync.away_model_switches.insert(
            panel_id,
            PendingAwayModelSwitch {
                input_seq,
                model_id: model_id.to_owned(),
                effort: effort.to_owned(),
            },
        );
        self.sync.local_model_changes.insert(
            panel_id,
            ModelChangeState::Pending {
                model_id: model_id.to_owned(),
                effort: effort.to_owned(),
            },
        );
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.clear_submit_error();
        }
        ctx.request_repaint();
    }

    pub(in crate::app) fn record_model_switch_refusal(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        message: &str,
        bound_state: Option<PanelAgentState>,
        now: Instant,
    ) {
        let keep_pending = self
            .sync
            .local_model_changes
            .get(&panel_id)
            .is_some_and(ModelChangeState::is_pending);
        if !keep_pending {
            self.sync.local_model_changes.insert(
                panel_id,
                ModelChangeState::Failed {
                    detail: message.to_owned(),
                    failed_at: now,
                },
            );
        }
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            if let Some(state) = bound_state {
                composer.set_state_submit_error(message, state);
            } else {
                composer.set_submit_error(message);
            }
        }
        ctx.request_repaint();
    }

    /// Reconcile settled away `SetAgentModelAction` records from the subscriber.
    pub(in crate::app) fn reconcile_away_model_switches(&mut self, recs: &[SyncInputRecord], now: Instant) -> bool {
        if self.sync.away_model_switches.is_empty() {
            return false;
        }
        let mut settled: Vec<(PanelId, PendingAwayModelSwitch, SyncInputOutcome, String)> = Vec::new();
        for (&panel_id, pending) in &self.sync.away_model_switches {
            if let Some((outcome, detail)) = recs
                .iter()
                .filter(|rec| rec.input_seq == pending.input_seq)
                .find_map(|rec| Some((rec.outcome?, rec.detail.clone())))
            {
                settled.push((panel_id, pending.clone(), outcome, detail));
            }
        }
        if settled.is_empty() {
            return false;
        }
        for (panel_id, pending, outcome, detail) in settled {
            self.sync.away_model_switches.remove(&panel_id);
            if outcome == SyncInputOutcome::Delivered {
                self.sync.local_model_changes.insert(
                    panel_id,
                    ModelChangeState::Done {
                        model_id: pending.model_id,
                        effort: pending.effort,
                        finished_at: now,
                    },
                );
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.clear_submit_error();
                }
            } else {
                let message = if detail.is_empty() {
                    "Model change was refused.".to_owned()
                } else {
                    detail
                };
                self.sync.local_model_changes.insert(
                    panel_id,
                    ModelChangeState::Failed {
                        detail: message.clone(),
                        failed_at: now,
                    },
                );
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.set_submit_error(message);
                }
            }
        }
        true
    }
}
