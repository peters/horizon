//! Home-side runner of `SetAgentModelAction`: it types the agent's own model command into the panel, waits for the
//! agent's confirmation line, then puts the agent's saved default back. Every wait is a deadline that the frame loop
//! checks, and every file read or write runs on a worker thread, so the UI thread never blocks.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::{AgentKind, ComposerAction, ConversationDocument};
use horizon_core::agent_work::AgentModelInUse;
use horizon_core::sync::{
    Confirmation, ModelSwitchPlan, SavedSettings, ScreenTally, SwitchStep, SyncAgentModelCatalog, SyncBoardActionKind,
    SyncDeviceRole, SyncInputOutcome, SyncInputRecord, SyncPanelKind, SyncSetAgentModelAction,
};
use horizon_core::{
    AgentStatus, Config, MODEL_READ_ONLY_REASON, ModelChangeState, ModelPickerRequest, ModelSwitchDecision,
    ModelSwitchInput, ModelSwitchRefusal, PanelAgentState, PanelId, active_permission, active_question, current_label,
    decide_model_switch, match_current_label, model_switch_state_refusal, model_switch_step_state_allowed,
};

use crate::app::HorizonApp;
use crate::app::conversation_composer::ComposerPtyWrite;
use crate::app::sync::SyncController;
use crate::terminal_widget::stop_guard_now;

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
        self.cfg_gen.1 = Some(cfg.sync.fingerprint());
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

const SCREEN_LINES: usize = 40;
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(50);

pub(in crate::app::sync) struct ModelSwitchJob {
    device_id: String,
    input_seq: u64,
    panel_id: PanelId,
    model_id: String,
    effort: String,
    /// Present for local desktop picker switches; `None` for remote sync actions.
    is_local: bool,
    /// The settings file that the job puts back; one job at a time may hold it.
    settings_path: Option<PathBuf>,
    steps: std::vec::IntoIter<SwitchStep>,
    /// The answers on the screen before the first key of the next command, for the `Confirm` step of that command.
    baseline: Option<ScreenTally>,
    state: JobState,
}

enum JobState {
    Capturing(Receiver<std::io::Result<SavedSettings>>, Instant),
    Ready(Option<SavedSettings>),
    Pausing(Instant, Option<SavedSettings>),
    Confirming(PendingConfirm),
    /// Putting the saved settings back, then ending with `Delivered`, or with the failure that came before.
    Restoring(Receiver<std::io::Result<()>>, Instant, Option<Failure>),
}

type Failure = (SyncInputOutcome, String);

struct PendingConfirm {
    before: ScreenTally,
    step: Confirmation,
    /// Whether the job already answered the agent's question, so that it never answers twice.
    answered: bool,
    deadline: Instant,
    saved: Option<SavedSettings>,
}

/// What one state of a job gives: the next state now, the same or a later state on a later frame, or the end.
enum Flow {
    Next(JobState),
    Wait(JobState),
    Done(SyncInputOutcome, String),
}

/// The last screen lines of a panel.
enum Screen {
    Gone,
    Busy,
    Text(String),
}

enum Progress {
    Waiting,
    Done(SyncInputOutcome, String),
}

struct FinishedModelSwitch {
    device_id: String,
    input_seq: u64,
    panel_id: PanelId,
    local_request: Option<(String, String)>,
    outcome: SyncInputOutcome,
    detail: String,
}

impl ModelSwitchJob {
    pub(in crate::app::sync) const fn panel_id(&self) -> PanelId {
        self.panel_id
    }

    /// A job before its first step, with the settings that it must put back.
    #[cfg(test)]
    pub(super) fn ready_for_test(panel_id: PanelId, saved: SavedSettings, steps: Vec<SwitchStep>) -> Self {
        Self {
            device_id: "away-1".into(),
            input_seq: 1,
            panel_id,
            model_id: "sonnet".into(),
            effort: String::new(),
            is_local: false,
            settings_path: None,
            steps: steps.into_iter(),
            baseline: None,
            state: JobState::Ready(Some(saved)),
        }
    }

    /// The number of steps after the answer that the job waits for; `None` when it does not wait for an answer.
    #[cfg(test)]
    pub(super) fn steps_after_answer(&self) -> Option<usize> {
        matches!(self.state, JobState::Confirming(_)).then(|| self.steps.len())
    }

    /// A job that waits for a confirmation, with the settings that it must put back.
    #[cfg(test)]
    pub(super) fn confirming_for_test(
        panel_id: PanelId,
        saved: SavedSettings,
        step: Confirmation,
        deadline: Instant,
    ) -> Self {
        let mut job = Self::ready_for_test(panel_id, saved.clone(), Vec::new());
        job.state = JobState::Confirming(PendingConfirm {
            before: ScreenTally::default(),
            step,
            answered: false,
            deadline,
            saved: Some(saved),
        });
        job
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

    /// Start a local desktop model change whose [`ModelSwitchPlan`] has already
    /// been approved by [`decide_model_switch`].
    pub(in crate::app) fn start_planned_local_model_switch(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
        plan: ModelSwitchPlan,
        now: Instant,
    ) {
        let refusal = self.enqueue_planned_model_switch(String::new(), 0, panel_id, model_id, effort, true, plan, now);
        if let Some((_, detail)) = refusal {
            self.sync.local_model_changes.insert(
                panel_id,
                ModelChangeState::Failed {
                    detail: detail.clone(),
                    failed_at: now,
                },
            );
            if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.set_submit_error(detail);
            }
        } else {
            self.delayed_composer_writes.cancel_panel(panel_id);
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
            self.advance_model_switches(ctx);
        }
        ctx.request_repaint();
    }

    /// Cancel any in-flight model switch for `panel_id` (for example after Stop).
    ///
    /// If keys have already been sent and a settings backup is held, the job
    /// transitions directly into restoring the backup so no further keys are
    /// written and the saved default is still put back.
    pub(in crate::app) fn cancel_model_switch_for_panel(&mut self, panel_id: PanelId, now: Instant) {
        if self
            .sync
            .local_model_changes
            .get(&panel_id)
            .is_some_and(ModelChangeState::is_pending)
        {
            self.sync.local_model_changes.remove(&panel_id);
        }
        let mut remote_cancelled = Vec::new();
        let mut jobs = std::mem::take(&mut self.sync.model_switches);
        jobs.retain_mut(|job| {
            if job.panel_id != panel_id {
                return true;
            }
            job.steps = Vec::new().into_iter();
            let failure = (SyncInputOutcome::Refused, "model change cancelled by stop".to_owned());
            let prev = std::mem::replace(&mut job.state, JobState::Ready(None));
            match prev {
                JobState::Restoring(rx, deadline, existing_failure) => {
                    job.state = JobState::Restoring(rx, deadline, existing_failure.or(Some(failure)));
                    true
                }
                JobState::Pausing(_, Some(saved))
                | JobState::Ready(Some(saved))
                | JobState::Confirming(PendingConfirm { saved: Some(saved), .. }) => {
                    match start_restore(saved, Some(failure), now) {
                        Flow::Next(state) | Flow::Wait(state) => {
                            job.state = state;
                            true
                        }
                        Flow::Done(outcome, detail) => {
                            if !job.is_local {
                                remote_cancelled.push((job.device_id.clone(), job.input_seq, outcome, detail));
                            }
                            false
                        }
                    }
                }
                JobState::Capturing(..)
                | JobState::Pausing(_, None)
                | JobState::Ready(None)
                | JobState::Confirming(PendingConfirm { saved: None, .. }) => {
                    if !job.is_local {
                        remote_cancelled.push((job.device_id.clone(), job.input_seq, failure.0, failure.1));
                    }
                    false
                }
            }
        });
        self.sync.model_switches = jobs;
        for (device_id, input_seq, outcome, detail) in remote_cancelled {
            self.complete_inbound_board_action(device_id, input_seq, outcome, detail);
        }
    }

    /// Start a remote-sync model change, or return the refusal outcome at once.
    pub(super) fn start_model_switch(
        &mut self,
        device_id: &str,
        input_seq: u64,
        action: &SyncSetAgentModelAction,
    ) -> Option<(SyncInputOutcome, String)> {
        let Some(panel_id) = self.resolve_local_home_panel(&action.panel_id) else {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        };
        let now = Instant::now();
        let Some(mut state) = self.live_panel_agent_state(panel_id, now) else {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        };
        let Some((panel_kind, kind, current_doc, input_field, detected_working)) =
            self.board.panel(panel_id).map(|panel| {
                (
                    panel.kind,
                    panel.kind.conversation_agent_kind(),
                    panel.conversation().current(),
                    panel.conversation().input_field().clone(),
                    panel.detect_agent_status() == AgentStatus::Working,
                )
            })
        else {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        };
        if state == PanelAgentState::WaitingForInput && detected_working {
            state = PanelAgentState::Working;
        }
        let Some(kind) = kind else {
            return Some((
                SyncInputOutcome::Refused,
                ModelSwitchRefusal::UnsupportedAgent.message().to_owned(),
            ));
        };
        let sync_kind = Config::to_sync_panel_kind(panel_kind);
        let catalog = self.sync.agent_model_catalog(sync_kind);
        let card_open =
            active_permission(current_doc.as_deref()).is_some() || active_question(current_doc.as_deref()).is_some();
        let clearing_stopped = self
            .stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(horizon_core::StopPromptRecovery::is_clearing);
        let decision = decide_model_switch(&ModelSwitchInput {
            kind,
            state,
            card_open,
            draft_present: false,
            request: ModelPickerRequest {
                catalog: catalog.as_ref(),
                model_id: &action.model_id,
                effort: &action.effort,
                current_model_id: None,
                current_effort: None,
                switch_in_flight: self.sync.has_active_model_switch(panel_id),
                input_field: &input_field,
                clearing_stopped_prompt: clearing_stopped,
            },
        });
        match decision {
            ModelSwitchDecision::Switch { plan, .. } => self.enqueue_planned_model_switch(
                device_id.to_string(),
                input_seq,
                panel_id,
                &action.model_id,
                &action.effort,
                false,
                plan,
                now,
            ),
            ModelSwitchDecision::Unchanged { .. } => Some((SyncInputOutcome::Delivered, String::new())),
            ModelSwitchDecision::Refuse { reason, .. } => {
                Some((SyncInputOutcome::Refused, reason.message().to_owned()))
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "planned model switch enqueue takes transport ids, panel, request, locality, plan, and clock"
    )]
    fn enqueue_planned_model_switch(
        &mut self,
        device_id: String,
        input_seq: u64,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
        is_local: bool,
        plan: ModelSwitchPlan,
        now: Instant,
    ) -> Option<(SyncInputOutcome, String)> {
        let refuse = |detail: &str| Some((SyncInputOutcome::Refused, detail.to_string()));
        if self.sync.has_active_model_switch(panel_id) {
            return refuse(ModelSwitchRefusal::SwitchInFlight.message());
        }
        if self.board.panel(panel_id).is_none() {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        }
        let settings_path = plan.settings.as_ref().map(|file| file.path().to_path_buf());
        if settings_path.is_some()
            && self
                .sync
                .model_switches
                .iter()
                .any(|job| job.settings_path == settings_path)
        {
            // Panels of one agent kind share a settings file: an overlapping change would save the other change's
            // model and put it back as the default.
            return refuse("a model change for another agent of this kind is still running");
        }
        let state = match plan.settings {
            Some(file) => {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let spawned = std::thread::Builder::new()
                    .name("agent-settings-capture".into())
                    .spawn(move || {
                        let _ = tx.send(file.capture());
                    });
                if spawned.is_err() {
                    return refuse("the home could not read the agent settings");
                }
                JobState::Capturing(rx, now + SETTINGS_TIMEOUT)
            }
            None => JobState::Ready(None),
        };
        self.sync.model_switches.push(ModelSwitchJob {
            device_id,
            input_seq,
            panel_id,
            model_id: model_id.to_owned(),
            effort: effort.to_owned(),
            is_local,
            settings_path,
            steps: plan.steps.into_iter(),
            baseline: None,
            state,
        });
        None
    }

    /// Advance each running model change by the steps whose time has come. Returns whether a job finished.
    pub(in crate::app) fn advance_model_switches(&mut self, ctx: &Context) -> bool {
        if self.sync.model_switches.is_empty() {
            return false;
        }
        let now = stop_guard_now(ctx);
        let finished = self.step_model_switches_internal(Some(ctx), now);
        if !self.sync.model_switches.is_empty() {
            ctx.request_repaint_after(TICK);
        }
        let any = !finished.is_empty();
        for item in finished {
            if let Some((model_id, effort)) = item.local_request {
                if item.outcome == SyncInputOutcome::Delivered {
                    self.sync.local_model_changes.insert(
                        item.panel_id,
                        ModelChangeState::Done {
                            model_id,
                            effort,
                            finished_at: now,
                        },
                    );
                } else {
                    let detail = if item.detail.is_empty() {
                        "Model change was refused.".to_owned()
                    } else {
                        item.detail
                    };
                    self.sync.local_model_changes.insert(
                        item.panel_id,
                        ModelChangeState::Failed {
                            detail: detail.clone(),
                            failed_at: now,
                        },
                    );
                    if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&item.panel_id) {
                        composer.set_submit_error(detail);
                    }
                }
            } else {
                self.complete_inbound_board_action(item.device_id, item.input_seq, item.outcome, item.detail);
            }
        }
        any
    }

    /// Advance each job to `now` and return the jobs that finished, with their outcome.
    #[cfg(test)]
    pub(in crate::app) fn step_model_switches(&mut self, now: Instant) -> Vec<(String, u64, SyncInputOutcome, String)> {
        self.step_model_switches_internal(None, now)
            .into_iter()
            .map(|item| (item.device_id, item.input_seq, item.outcome, item.detail))
            .collect()
    }

    fn step_model_switches_internal(&mut self, ctx: Option<&Context>, now: Instant) -> Vec<FinishedModelSwitch> {
        let mut finished = Vec::new();
        let mut jobs = std::mem::take(&mut self.sync.model_switches);
        jobs.retain_mut(|job| match self.advance_job(ctx, job, now) {
            Progress::Waiting => true,
            Progress::Done(outcome, detail) => {
                finished.push(FinishedModelSwitch {
                    device_id: job.device_id.clone(),
                    input_seq: job.input_seq,
                    panel_id: job.panel_id,
                    local_request: job.is_local.then(|| (job.model_id.clone(), job.effort.clone())),
                    outcome,
                    detail,
                });
                false
            }
        });
        self.sync.model_switches = jobs;
        finished
    }

    fn advance_job(&mut self, ctx: Option<&Context>, job: &mut ModelSwitchJob, now: Instant) -> Progress {
        loop {
            let state = std::mem::replace(&mut job.state, JobState::Ready(None));
            let flow = match state {
                JobState::Capturing(rx, deadline) => poll_capture(rx, deadline, now),
                JobState::Pausing(until, saved) if now < until => Flow::Wait(JobState::Pausing(until, saved)),
                JobState::Pausing(_, saved) => Flow::Next(JobState::Ready(saved)),
                JobState::Confirming(pending) => self.poll_confirm(ctx, job, pending, now),
                JobState::Restoring(rx, deadline, failure) => poll_restore(rx, deadline, failure, now),
                JobState::Ready(saved) if job.baseline.is_none() => self.take_baseline(job, saved, now),
                JobState::Ready(saved) => self.run_next_step(ctx, job, saved, now),
            };
            match flow {
                Flow::Next(state) => job.state = state,
                Flow::Wait(state) => {
                    job.state = state;
                    return Progress::Waiting;
                }
                Flow::Done(outcome, detail) => return Progress::Done(outcome, detail),
            }
        }
    }

    /// Count the answers for the next `Confirm` step before the first key of its command, so that an older answer on
    /// the screen does not count. Each command needs its own count: the answer to one command changes the next one.
    fn take_baseline(&self, job: &mut ModelSwitchJob, saved: Option<SavedSettings>, now: Instant) -> Flow {
        let next = job.steps.as_slice().iter().find_map(|step| match step {
            SwitchStep::Confirm(confirmation) => Some(confirmation),
            _ => None,
        });
        job.baseline = Some(match next {
            None => ScreenTally::default(),
            Some(confirmation) => match self.panel_screen(job.panel_id) {
                Screen::Gone => return fail_after_keys(saved, closed_failure(), now),
                Screen::Busy => return Flow::Wait(JobState::Ready(saved)),
                Screen::Text(text) => confirmation.tally(&text),
            },
        });
        Flow::Next(JobState::Ready(saved))
    }

    fn run_next_step(
        &mut self,
        ctx: Option<&Context>,
        job: &mut ModelSwitchJob,
        saved: Option<SavedSettings>,
        now: Instant,
    ) -> Flow {
        match job.steps.next() {
            Some(SwitchStep::Send(bytes)) => {
                let Some(live_state) = self.live_panel_agent_state(job.panel_id, now) else {
                    return fail_after_keys(saved, closed_failure(), now);
                };
                if let Err(reason) = model_switch_step_state_allowed(live_state, false) {
                    return fail_after_keys(saved, (SyncInputOutcome::Refused, reason.message().into()), now);
                }
                let current_doc = self.board.panel(job.panel_id).and_then(|p| p.conversation().current());
                let action = ComposerAction::SelectModel {
                    model_id: job.model_id.clone(),
                    effort: job.effort.clone(),
                };
                if !self.write_composer_pty_bytes(
                    ctx,
                    &ComposerPtyWrite {
                        panel_id: job.panel_id,
                        action: &action,
                        agent_state: live_state,
                        bytes: &bytes,
                        current_doc: current_doc.as_deref(),
                        now,
                    },
                ) {
                    return fail_after_keys(
                        saved,
                        (SyncInputOutcome::Refused, "model change write was blocked".into()),
                        now,
                    );
                }
                Flow::Next(JobState::Ready(saved))
            }
            Some(SwitchStep::Pause(wait)) => Flow::Next(JobState::Pausing(now + wait, saved)),
            Some(SwitchStep::Confirm(step)) => {
                let before = job.baseline.take().unwrap_or_default();
                let deadline = now + step.timeout;
                Flow::Next(JobState::Confirming(PendingConfirm {
                    before,
                    step,
                    answered: false,
                    deadline,
                    saved,
                }))
            }
            None => match saved {
                Some(saved) => start_restore(saved, None, now),
                None => Flow::Done(SyncInputOutcome::Delivered, String::new()),
            },
        }
    }

    fn poll_confirm(
        &mut self,
        ctx: Option<&Context>,
        job: &ModelSwitchJob,
        mut pending: PendingConfirm,
        now: Instant,
    ) -> Flow {
        let panel_id = job.panel_id;
        let text = match self.panel_screen(panel_id) {
            Screen::Gone => return fail_after_keys(pending.saved, closed_failure(), now),
            Screen::Busy => None,
            Screen::Text(text) => Some(text),
        };
        if let Some(text) = text {
            let tally = pending.step.tally(&text);
            if tally.confirmed > pending.before.confirmed {
                return Flow::Next(JobState::Ready(pending.saved));
            }
            if let Some(rejection) = pending
                .step
                .rejection
                .filter(|_| tally.rejected > pending.before.rejected)
            {
                return fail_after_keys(pending.saved, (SyncInputOutcome::Refused, rejection.detail.into()), now);
            }
            if !pending.answered
                && let Some(keys) = pending.step.question_keys(&text)
            {
                let Some(live_state) = self.live_panel_agent_state(panel_id, now) else {
                    return fail_after_keys(pending.saved, closed_failure(), now);
                };
                if let Err(reason) = model_switch_step_state_allowed(live_state, true) {
                    return fail_after_keys(pending.saved, (SyncInputOutcome::Refused, reason.message().into()), now);
                }
                let current_doc = self.board.panel(panel_id).and_then(|p| p.conversation().current());
                let action = ComposerAction::SelectModel {
                    model_id: job.model_id.clone(),
                    effort: job.effort.clone(),
                };
                if !self.write_composer_pty_bytes(
                    ctx,
                    &ComposerPtyWrite {
                        panel_id,
                        action: &action,
                        agent_state: live_state,
                        bytes: keys,
                        current_doc: current_doc.as_deref(),
                        now,
                    },
                ) {
                    return fail_after_keys(
                        pending.saved,
                        (
                            SyncInputOutcome::Refused,
                            "model change confirmation was blocked".into(),
                        ),
                        now,
                    );
                }
                pending.answered = true;
                pending.deadline = now + pending.step.timeout;
                return Flow::Wait(JobState::Confirming(pending));
            }
        }
        if now >= pending.deadline {
            return fail_after_keys(
                pending.saved,
                (SyncInputOutcome::Refused, "the agent did not confirm the change".into()),
                now,
            );
        }
        Flow::Wait(JobState::Confirming(pending))
    }

    fn panel_screen(&self, panel_id: PanelId) -> Screen {
        let Some(panel) = self.board.panel(panel_id) else {
            return Screen::Gone;
        };
        match panel.terminal().and_then(|t| t.try_last_lines_text(SCREEN_LINES)) {
            Some(text) => Screen::Text(text),
            None => Screen::Busy,
        }
    }
}

fn poll_capture(rx: Receiver<std::io::Result<SavedSettings>>, deadline: Instant, now: Instant) -> Flow {
    match rx.try_recv() {
        Ok(Ok(saved)) => Flow::Next(JobState::Ready(Some(saved))),
        Ok(Err(_)) | Err(TryRecvError::Disconnected) => refused("the home could not read the agent settings"),
        Err(TryRecvError::Empty) if now < deadline => Flow::Wait(JobState::Capturing(rx, deadline)),
        Err(TryRecvError::Empty) => refused("the agent settings did not answer in time"),
    }
}

/// After a key went to the agent, a failure still puts the saved settings back before the job ends, so that a
/// half-done change never becomes the default for new sessions.
fn fail_after_keys(saved: Option<SavedSettings>, failure: Failure, now: Instant) -> Flow {
    match saved {
        Some(saved) => start_restore(saved, Some(failure), now),
        None => Flow::Done(failure.0, failure.1),
    }
}

fn start_restore(saved: SavedSettings, failure: Option<Failure>, now: Instant) -> Flow {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("agent-settings-restore".into())
        .spawn(move || {
            let _ = tx.send(saved.restore());
        });
    match spawned {
        Ok(_) => Flow::Next(JobState::Restoring(rx, now + SETTINGS_TIMEOUT, failure)),
        Err(_) => restore_failed(failure),
    }
}

fn poll_restore(rx: Receiver<std::io::Result<()>>, deadline: Instant, failure: Option<Failure>, now: Instant) -> Flow {
    match rx.try_recv() {
        Ok(Ok(())) => match failure {
            Some((outcome, detail)) => Flow::Done(outcome, detail),
            None => Flow::Done(SyncInputOutcome::Delivered, String::new()),
        },
        Err(TryRecvError::Empty) if now < deadline => Flow::Wait(JobState::Restoring(rx, deadline, failure)),
        Ok(Err(_)) | Err(_) => restore_failed(failure),
    }
}

fn restore_failed(failure: Option<Failure>) -> Flow {
    const NOT_PUT_BACK: &str = "the agent default could not be put back";
    match failure {
        Some((outcome, detail)) => Flow::Done(outcome, format!("{detail}; {NOT_PUT_BACK}")),
        None => refused(&format!("the model changed, but {NOT_PUT_BACK}")),
    }
}

fn closed_failure() -> Failure {
    (SyncInputOutcome::TargetMissing, "panel closed on home".into())
}

fn refused(detail: &str) -> Flow {
    Flow::Done(SyncInputOutcome::Refused, detail.to_string())
}
