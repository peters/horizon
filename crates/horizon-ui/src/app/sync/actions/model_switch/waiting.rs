//! A model change that waits until the agent is done (`SYNC-194`).
//!
//! The rule of when to start, try again and end is [`WaitingModelChange`]. This file tells it what the agent does, holds
//! the terminal input of away devices back during a try, and starts the try as a normal model change job.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    PanelInputHold, PanelInputHoldState, SyncAgentModelWait, SyncAgentModelWaitState, SyncInputOutcome,
    SyncSetAgentModelAction,
};
use horizon_core::{
    AgentStatus, AgentTurn, Attention, ModelSwitchDecision, ModelSwitchEnd, ModelSwitchRefusal, ModelWaitPhase,
    PanelAgentState, PanelId, WaitingModelChange, active_permission, active_question,
};

use super::{AgentReadiness, Failure, Origin, TICK, panel_missing, state_failure};
use crate::app::HorizonApp;
use crate::app::sync::SyncController;

pub(in crate::app) type AwayInputHold = Box<dyn FnOnce() -> Option<PanelInputHold> + Send>;

/// How often the home looks at an agent whose change waits, when no output of the agent wakes it.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// The commands of a waiting change go out only after [`HorizonApp::advance_wait`] saw an idle agent, and an accepted
/// change needs a valid model and level only.
const READY_AGENT: AgentReadiness = AgentReadiness {
    state: PanelAgentState::WaitingForInput,
    card_open: false,
    clearing_stopped_prompt: false,
};

/// The newest change of each agent that waited, or still waits, for its agent. It lives in memory only: after a restart
/// of the home nobody knows if the person still wants the change, so it is gone.
#[derive(Default)]
pub(in crate::app::sync) struct ModelWaits {
    entries: HashMap<PanelId, WaitEntry>,
    last_id: u64,
}

struct WaitEntry {
    change: WaitingModelChange,
    /// Holds the input of away devices back, from the moment that a try is due until its job owns it.
    hold: Option<PanelInputHold>,
}

impl ModelWaits {
    /// The state that the summary of the panel shows to each device.
    pub(in crate::app::sync) fn published(&self, panel_id: PanelId) -> Option<SyncAgentModelWait> {
        let change = &self.entries.get(&panel_id)?.change;
        let (state, detail) = match change.phase() {
            ModelWaitPhase::Waiting => (SyncAgentModelWaitState::Waiting, ""),
            ModelWaitPhase::Changing => (SyncAgentModelWaitState::Changing, ""),
            ModelWaitPhase::Done => (SyncAgentModelWaitState::Done, ""),
            ModelWaitPhase::Failed(detail) => (SyncAgentModelWaitState::Failed, detail.as_str()),
            ModelWaitPhase::Kept => (SyncAgentModelWaitState::Kept, ""),
        };
        Some(SyncAgentModelWait {
            model_id: change.model_id().to_owned(),
            effort: change.effort().to_owned(),
            state: state as i32,
            detail: detail.to_owned(),
            change_id: change.change_id(),
        })
    }

    pub(in crate::app::sync) fn hash_published(&self, panel_id: PanelId, hasher: &mut impl Hasher) {
        self.entries
            .get(&panel_id)
            .map(|entry| (entry.change.change_id(), entry.change.phase()))
            .hash(hasher);
    }

    pub(super) fn forget(&mut self, panel_id: PanelId) {
        self.entries.remove(&panel_id);
    }

    /// End the change of a try that a person stopped. A change that waits stays.
    pub(super) fn fail_try(&mut self, panel_id: PanelId, detail: &str) {
        if let Some(entry) = self.entries.get_mut(&panel_id)
            && *entry.change.phase() == ModelWaitPhase::Changing
        {
            entry.change.fail(detail);
        }
    }

    /// The agent got a key of the try of `change_id`.
    pub(super) fn mark_typed(&mut self, panel_id: PanelId, change_id: u64) {
        if let Some(change) = self.tried(panel_id, change_id) {
            change.mark_typed();
        }
    }

    /// Take in the end of the try of `change_id`.
    pub(super) fn end_try(&mut self, panel_id: PanelId, change_id: u64, end: ModelSwitchEnd, now: Instant) {
        if let Some(change) = self.tried(panel_id, change_id) {
            change.end_try(end, now);
        }
    }

    /// The change whose try runs. The person can have chosen again, or stopped the try, before its end.
    fn tried(&mut self, panel_id: PanelId, change_id: u64) -> Option<&mut WaitingModelChange> {
        let change = &mut self.entries.get_mut(&panel_id)?.change;
        (change.change_id() == change_id && change.is_trying()).then_some(change)
    }

    /// Mark that the model in use is the newest choice. A change that runs or is done is not undone by it.
    fn keep_current(&mut self, panel_id: PanelId) {
        if let Some(entry) = self.entries.get_mut(&panel_id)
            && !matches!(entry.change.phase(), ModelWaitPhase::Changing | ModelWaitPhase::Done)
        {
            entry.change.keep_current();
            entry.hold = None;
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn phase(&self, panel_id: PanelId) -> Option<&ModelWaitPhase> {
        self.entries.get(&panel_id).map(|entry| entry.change.phase())
    }

    pub(super) fn replace(&mut self, panel_id: PanelId, model_id: &str, effort: &str) {
        // The clock makes the id new after a restart of the home, and the last id keeps it new within one millisecond.
        let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or_default();
        self.last_id = now_ms.max(self.last_id + 1);
        self.entries.insert(
            panel_id,
            WaitEntry {
                change: WaitingModelChange::new(self.last_id, model_id, effort),
                hold: None,
            },
        );
    }
}

impl HorizonApp {
    /// Answer `SET_AGENT_MODEL_WAIT_WHEN_DONE`: change the model of an idle agent now, or keep the change until the agent
    /// is done. The change replaces an earlier one of this agent that waits.
    pub(super) fn change_model_when_done(
        &mut self,
        origin: Origin,
        panel_id: PanelId,
        action: &SyncSetAgentModelAction,
        now: Instant,
    ) -> Option<Failure> {
        let (model_id, effort) = (&action.model_id, &action.effort);
        let Some(turn) = self.agent_turn_on_screen(panel_id, now) else {
            return Some(panel_missing());
        };
        if turn == AgentTurn::Ended {
            return Some(state_failure(ModelSwitchRefusal::AgentExited));
        }
        if let ModelSwitchDecision::Refuse { reason, .. } =
            self.decide_remote_change(panel_id, model_id, effort, READY_AGENT)
        {
            return Some(state_failure(reason));
        }
        let is_waiting = self.sync.model_waits.phase(panel_id) == Some(&ModelWaitPhase::Waiting);
        if turn == AgentTurn::Idle && !is_waiting && self.sync.model_switches.is_empty() {
            return self.change_model_now(origin, panel_id, action, now);
        }
        if self.uses_model(panel_id, model_id, effort) {
            self.sync.model_waits.keep_current(panel_id);
            return Some((SyncInputOutcome::Delivered, String::new()));
        }
        self.sync.model_waits.replace(panel_id, model_id, effort);
        Some((SyncInputOutcome::Waiting, String::new()))
    }

    /// Answer `SET_AGENT_MODEL_WAIT_KEEP_CURRENT`: remove the change that waits. Nothing is typed.
    pub(super) fn keep_current_model(&mut self, panel_id: PanelId) -> Failure {
        // The keys of a change can be on their way to the agent, also of a change that never waited.
        if self.sync.has_active_model_switch(panel_id) {
            return state_failure(ModelSwitchRefusal::SwitchInFlight);
        }
        match self.sync.model_waits.phase(panel_id) {
            Some(ModelWaitPhase::Changing) => return state_failure(ModelSwitchRefusal::SwitchInFlight),
            Some(ModelWaitPhase::Done) => {
                return (SyncInputOutcome::Refused, "the model is already changed".to_owned());
            }
            Some(ModelWaitPhase::Waiting) => self.sync.model_waits.keep_current(panel_id),
            // The model in use stays already. A failure stays visible, because its command can have changed the model.
            Some(ModelWaitPhase::Failed(_) | ModelWaitPhase::Kept) | None => {}
        }
        (SyncInputOutcome::Delivered, String::new())
    }

    /// Take back the try of a waiting change that typed nothing yet, so that the person can still decide. The change
    /// waits again.
    pub(super) fn withdraw_waited_try(&mut self, panel_id: PanelId) {
        let jobs = self.sync.model_switches.len();
        self.sync
            .model_switches
            .retain(|job| job.panel_id != panel_id || job.typed || !matches!(job.origin, Origin::Waited { .. }));
        if self.sync.model_switches.len() < jobs
            && let Some(entry) = self.sync.model_waits.entries.get_mut(&panel_id)
        {
            entry.change.withdraw_try();
        }
    }

    /// Look at each agent whose change waits, and start the change of each agent that is done.
    pub(super) fn advance_model_waits(&mut self, ctx: Option<&Context>, now: Instant) {
        if self.sync.model_waits.is_empty() {
            return;
        }
        let panels: Vec<PanelId> = self.sync.model_waits.entries.keys().copied().collect();
        for panel_id in panels {
            let Some(mut entry) = self.sync.model_waits.entries.remove(&panel_id) else {
                continue;
            };
            if self.advance_wait(panel_id, &mut entry, now) {
                self.sync.model_waits.entries.insert(panel_id, entry);
            }
        }
        let waits = self.sync.model_waits.entries.values();
        let next_look = waits
            .filter_map(|entry| match (entry.change.is_waiting(), &entry.hold) {
                (true, Some(_)) => Some(TICK),
                (true, None) => Some(LOOK_AGAIN),
                (false, _) => entry.change.done_time_left(now),
            })
            .min();
        if let (Some(ctx), Some(next_look)) = (ctx, next_look) {
            ctx.request_repaint_after(next_look);
        }
    }

    /// Advance one change. Returns whether the home keeps it.
    fn advance_wait(&mut self, panel_id: PanelId, entry: &mut WaitEntry, now: Instant) -> bool {
        match entry.change.phase() {
            ModelWaitPhase::Waiting => {}
            ModelWaitPhase::Done => {
                let Some(turn) = self.agent_turn(panel_id, now) else {
                    return false;
                };
                let in_use = self.model_in_use(panel_id);
                let names_new_model = in_use.as_ref().is_some_and(|in_use| {
                    is_same_model(
                        (&in_use.model, &in_use.effort),
                        (entry.change.model_id(), entry.change.effort()),
                    )
                });
                return !(entry.change.is_used(turn, names_new_model, now) && in_use.is_some());
            }
            ModelWaitPhase::Changing | ModelWaitPhase::Failed(_) | ModelWaitPhase::Kept => {
                return self.board.panel(panel_id).is_some();
            }
        }
        let Some(turn) = self.agent_turn_on_screen(panel_id, now) else {
            return false;
        };
        // One job at a time: agents of one kind share a settings file, and a job of this agent types already.
        if !entry.change.is_due(turn, now) || !self.sync.model_switches.is_empty() {
            entry.hold = None;
            return true;
        }
        match entry.hold.as_ref().map(PanelInputHold::state) {
            Some(PanelInputHoldState::Waiting) => {}
            Some(PanelInputHoldState::Active) => {
                if let Some(hold) = entry.hold.take() {
                    self.start_waited_change(panel_id, &mut entry.change, hold, now);
                }
            }
            Some(PanelInputHoldState::Ended) | None => entry.hold = self.hold_away_input(panel_id),
        }
        true
    }

    fn start_waited_change(
        &mut self,
        panel_id: PanelId,
        change: &mut WaitingModelChange,
        hold: PanelInputHold,
        now: Instant,
    ) {
        let (model_id, effort) = (change.model_id().to_owned(), change.effort().to_owned());
        let refused = |reason, detail: String| ModelSwitchEnd::Refused {
            reason,
            typed: false,
            detail,
        };
        let refusal = match self.decide_remote_change(panel_id, &model_id, &effort, READY_AGENT) {
            ModelSwitchDecision::Switch { plan, .. } => {
                let origin = Origin::Waited {
                    change_id: change.change_id(),
                    hold,
                };
                self.enqueue_planned_model_switch(origin, panel_id, &model_id, &effort, plan, now)
                    .map(|(_, detail)| refused(None, detail))
            }
            ModelSwitchDecision::Unchanged { .. } => Some(ModelSwitchEnd::Delivered),
            ModelSwitchDecision::Refuse { reason, .. } => Some(refused(Some(reason), reason.message().to_owned())),
        };
        match refusal {
            Some(end) => change.end_try(end, now),
            None => change.start(),
        }
    }

    /// What the agent of the panel does, from the state that the home knows; `None` when the panel is closed.
    fn agent_turn(&self, panel_id: PanelId, now: Instant) -> Option<AgentTurn> {
        let panel = self.board.panel(panel_id)?;
        let state = self.live_panel_agent_state(panel_id, now)?;
        if panel.child_exited() || state == PanelAgentState::Exited {
            return Some(AgentTurn::Ended);
        }
        let document = panel.conversation().current();
        let is_open = state != PanelAgentState::WaitingForInput
            || active_permission(document.as_deref()).is_some()
            || active_question(document.as_deref()).is_some()
            || self.is_clearing_stopped_prompt(panel_id)
            || self.is_clearing_context(panel_id)
            || self.delayed_composer_writes.has_pending_for_panel(panel_id)
            || self.panel_attention_of(panel) == Attention::Working;
        Some(if is_open { AgentTurn::Open } else { AgentTurn::Idle })
    }

    /// The same, with a look at the terminal of an agent that seems idle: its screen can be ahead of the known state.
    fn agent_turn_on_screen(&self, panel_id: PanelId, now: Instant) -> Option<AgentTurn> {
        let turn = self.agent_turn(panel_id, now)?;
        let shows_work =
            turn == AgentTurn::Idle && self.board.panel(panel_id)?.detect_agent_status() == AgentStatus::Working;
        Some(if shows_work { AgentTurn::Open } else { turn })
    }

    fn uses_model(&self, panel_id: PanelId, model_id: &str, effort: &str) -> bool {
        // The agent names a new model only after a request with it, so a completed change knows better.
        let changed = self.sync.model_waits.entries.get(&panel_id).map(|entry| &entry.change);
        let (model, current_effort) = match changed.filter(|change| *change.phase() == ModelWaitPhase::Done) {
            Some(change) => (change.model_id().to_owned(), change.effort().to_owned()),
            None => match self.model_in_use(panel_id) {
                Some(in_use) => (in_use.model, in_use.effort),
                None => return false,
            },
        };
        is_same_model((&model, &current_effort), (model_id, effort))
    }

    fn model_in_use(&self, panel_id: PanelId) -> Option<horizon_core::agent_work::AgentModelInUse> {
        self.effective_panel_model_for_publish(self.board.panel(panel_id)?)
    }

    pub(in crate::app) fn has_active_model_wait(&self, panel_id: PanelId) -> bool {
        self.sync
            .model_waits
            .entries
            .get(&panel_id)
            .is_some_and(|entry| matches!(entry.change.phase(), ModelWaitPhase::Waiting | ModelWaitPhase::Changing))
    }

    fn hold_away_input(&self, panel_id: PanelId) -> Option<PanelInputHold> {
        let local_id = &self.board.panel(panel_id)?.local_id;
        match &self.sync.home_service {
            // A lock that is taken is free again on a later frame.
            Some(home) => home.try_lock().ok()?.hold_panel_input(local_id),
            None => Some(self.sync.pub_sub.0.as_ref()?.hold_panel_input(local_id)),
        }
    }
}

impl SyncController {
    /// How a worker holds the input of away devices to `local_id` back. The call can wait for the lock of the home. It
    /// gives `None` when no away device can type.
    pub(in crate::app) fn away_input_hold(&self, local_id: String) -> AwayInputHold {
        if let Some(home) = &self.home_service {
            let home = Arc::clone(home);
            return Box::new(move || {
                let home = home.lock().unwrap_or_else(PoisonError::into_inner);
                home.hold_panel_input(&local_id)
            });
        }
        let hold = self
            .pub_sub
            .0
            .as_ref()
            .map(|publisher| publisher.hold_panel_input(&local_id));
        Box::new(move || hold)
    }
}

/// Whether the model and level in use are the chosen ones. A choice without a level is about the model only.
fn is_same_model(in_use: (&str, &str), chosen: (&str, &str)) -> bool {
    in_use.0 == chosen.0 && (chosen.1.is_empty() || in_use.1.eq_ignore_ascii_case(chosen.1))
}
