//! Home-side runner of `SetAgentModelAction`: it types the agent's own model command into the panel, waits for the
//! agent's confirmation line, then puts the agent's saved default back. Every wait is a deadline that the frame loop
//! checks, and every file read or write runs on a worker thread, so the UI thread never blocks.

mod away;
mod live_line;
mod settings;
mod waiting;

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::ComposerAction;
use horizon_core::sync::{
    Confirmation, ModelSwitchPlan, PanelInputHold, PanelInputHoldState, SavedSettings, ScreenTally, SwitchStep,
    SyncInputOutcome, SyncSetAgentModelAction, SyncSetAgentModelWait,
};
use horizon_core::{
    AgentStatus, ClearContextRefusal, Config, ModelChangeState, ModelPickerRequest, ModelSwitchDecision,
    ModelSwitchEnd, ModelSwitchInput, ModelSwitchRefusal, PanelAgentState, PanelId, active_permission, active_question,
    decide_model_switch, model_switch_step_state_allowed,
};

use crate::app::HorizonApp;
use crate::app::conversation_composer::ComposerPtyWrite;
use crate::terminal_widget::stop_guard_now;

pub(in crate::app::sync) use away::PendingAwayModelSwitch;
use live_line::LineRead;
use settings::poll_capture;
pub(in crate::app::sync) use waiting::ModelWaits;

const SCREEN_LINES: usize = 40;
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(50);
const CANCELLED: &str = "model change cancelled by stop";

pub(in crate::app::sync) struct ModelSwitchJob {
    origin: Origin,
    panel_id: PanelId,
    model_id: String,
    effort: String,
    /// The live input line must still be read before the first key.
    reads_line: bool,
    /// Whether a key of the change went to the agent. Until then the job leaves the settings file alone.
    typed: bool,
    /// The state of the agent that stopped the job before a key. A change that waits can try again after it.
    refusal: Option<ModelSwitchRefusal>,
    /// The settings file that the job puts back; one job at a time may hold it.
    settings_path: Option<PathBuf>,
    steps: std::vec::IntoIter<SwitchStep>,
    /// The answers on the screen before the first key of the next command, for the `Confirm` step of that command.
    baseline: Option<ScreenTally>,
    state: JobState,
}

/// Who asked for the change, and thus who hears how it ended.
enum Origin {
    /// The model picker of this desktop.
    Local,
    /// An away device whose input stays open until the job ends.
    Remote {
        device_id: String,
        input_seq: u64,
        /// The change waits when the agent turns out to be at work.
        when_done: bool,
    },
    /// A change that waited for the agent. The hold keeps the input of away devices out of the command.
    Waited { change_id: u64, hold: PanelInputHold },
}

enum JobState {
    Capturing(Receiver<std::io::Result<SavedSettings>>, Instant),
    Ready(Option<SavedSettings>),
    /// Nothing is typed yet: the live input line of the agent is being read.
    ReadingLine(LineRead),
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
    job: ModelSwitchJob,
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
            origin: Origin::Remote {
                device_id: "away-1".into(),
                input_seq: 1,
                when_done: false,
            },
            panel_id,
            model_id: "sonnet".into(),
            effort: String::new(),
            reads_line: false,
            typed: false,
            refusal: None,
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
        job.typed = true;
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
        let refusal = self.enqueue_planned_model_switch(Origin::Local, panel_id, model_id, effort, plan, now);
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
    /// written and the saved default is still put back. Without a key it ends.
    /// A change that still waits for the agent stays: Stop is one more way for the agent to be done.
    pub(in crate::app) fn cancel_model_switch_for_panel(&mut self, panel_id: PanelId, now: Instant) {
        if self
            .sync
            .local_model_changes
            .get(&panel_id)
            .is_some_and(ModelChangeState::is_pending)
        {
            self.sync.local_model_changes.remove(&panel_id);
        }
        self.withdraw_waited_try(panel_id);
        self.sync.model_waits.fail_try(panel_id, CANCELLED);
        let mut remote_cancelled = Vec::new();
        let mut jobs = std::mem::take(&mut self.sync.model_switches);
        jobs.retain_mut(|job| {
            if job.panel_id != panel_id {
                return true;
            }
            job.steps = Vec::new().into_iter();
            let failure = (SyncInputOutcome::Refused, CANCELLED.to_owned());
            let flow = match std::mem::replace(&mut job.state, JobState::Ready(None)) {
                JobState::Restoring(rx, deadline, earlier) => {
                    Flow::Wait(JobState::Restoring(rx, deadline, earlier.or(Some(failure))))
                }
                JobState::Pausing(_, saved)
                | JobState::Ready(saved)
                | JobState::Confirming(PendingConfirm { saved, .. }) => job.fail(saved, failure, now),
                JobState::Capturing(..) | JobState::ReadingLine(_) => job.fail(None, failure, now),
            };
            match flow {
                Flow::Next(state) | Flow::Wait(state) => {
                    job.state = state;
                    true
                }
                Flow::Done(outcome, detail) => {
                    if let Origin::Remote {
                        device_id, input_seq, ..
                    } = &job.origin
                    {
                        let (device_id, input_seq) = (device_id.clone(), *input_seq);
                        let (outcome, detail) = self.wait_instead(job).unwrap_or((outcome, detail));
                        remote_cancelled.push((device_id, input_seq, outcome, detail));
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

    /// Take in the model change of an away device: return its answer, or `None` when the answer comes with the end of
    /// the job.
    pub(super) fn start_model_switch(
        &mut self,
        device_id: &str,
        input_seq: u64,
        action: &SyncSetAgentModelAction,
    ) -> Option<Failure> {
        let now = Instant::now();
        let Some(panel_id) = self.resolve_local_home_panel(&action.panel_id) else {
            return Some(panel_missing());
        };
        let origin = Origin::Remote {
            device_id: device_id.to_owned(),
            input_seq,
            when_done: action.wait == SyncSetAgentModelWait::WhenDone as i32,
        };
        self.withdraw_waited_try(panel_id);
        match SyncSetAgentModelWait::try_from(action.wait) {
            Ok(SyncSetAgentModelWait::Now) => self.change_model_now(origin, panel_id, action, now),
            Ok(SyncSetAgentModelWait::WhenDone) => self.change_model_when_done(origin, panel_id, action, now),
            Ok(SyncSetAgentModelWait::KeepCurrent) => Some(self.keep_current_model(panel_id)),
            Err(_) => Some((
                SyncInputOutcome::Refused,
                "this home does not know this kind of model change".into(),
            )),
        }
    }

    fn change_model_now(
        &mut self,
        origin: Origin,
        panel_id: PanelId,
        action: &SyncSetAgentModelAction,
        now: Instant,
    ) -> Option<Failure> {
        let Some(mut state) = self.live_panel_agent_state(panel_id, now) else {
            return Some(panel_missing());
        };
        let Some(panel) = self.board.panel(panel_id) else {
            return Some(panel_missing());
        };
        if state == PanelAgentState::WaitingForInput && panel.detect_agent_status() == AgentStatus::Working {
            state = PanelAgentState::Working;
        }
        let document = panel.conversation().current();
        let readiness = AgentReadiness {
            state,
            card_open: active_permission(document.as_deref()).is_some()
                || active_question(document.as_deref()).is_some(),
            clearing_stopped_prompt: self.is_clearing_stopped_prompt(panel_id),
        };
        match self.decide_remote_change(panel_id, &action.model_id, &action.effort, readiness) {
            ModelSwitchDecision::Switch { plan, .. } => {
                self.enqueue_planned_model_switch(origin, panel_id, &action.model_id, &action.effort, plan, now)
            }
            ModelSwitchDecision::Unchanged { .. } => Some((SyncInputOutcome::Delivered, String::new())),
            ModelSwitchDecision::Refuse { reason, .. } => Some(state_failure(reason)),
        }
    }

    fn is_clearing_stopped_prompt(&self, panel_id: PanelId) -> bool {
        self.stop_prompt_recoveries
            .get(&panel_id)
            .is_some_and(horizon_core::StopPromptRecovery::is_clearing)
    }

    /// Whether the change is valid for the agent of the panel in the state of `readiness`, and its commands.
    fn decide_remote_change(
        &self,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
        readiness: AgentReadiness,
    ) -> ModelSwitchDecision {
        let agent = self
            .board
            .panel(panel_id)
            .and_then(|panel| Some((panel.kind, panel.kind.conversation_agent_kind()?)));
        let Some((panel_kind, kind)) = agent else {
            return ModelSwitchDecision::Refuse {
                reason: ModelSwitchRefusal::UnsupportedAgent,
                preserve_draft: true,
            };
        };
        let catalog = self.sync.agent_model_catalog(Config::to_sync_panel_kind(panel_kind));
        let active_pi_model = (kind == horizon_conversation::AgentKind::Pi && !effort.is_empty())
            .then(|| self.board.panel(panel_id))
            .flatten()
            .and_then(|panel| self.effective_panel_model_for_publish(panel))
            .map(|in_use| in_use.model);
        decide_model_switch(&ModelSwitchInput {
            kind,
            state: readiness.state,
            card_open: readiness.card_open,
            draft_present: false,
            request: ModelPickerRequest {
                catalog: catalog.as_ref(),
                model_id,
                effort,
                current_model_id: active_pi_model.as_deref(),
                current_effort: None,
                switch_in_flight: self.sync.has_active_model_switch(panel_id),
                clearing_stopped_prompt: readiness.clearing_stopped_prompt,
            },
        })
    }

    fn enqueue_planned_model_switch(
        &mut self,
        origin: Origin,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
        plan: ModelSwitchPlan,
        now: Instant,
    ) -> Option<(SyncInputOutcome, String)> {
        let refuse = |detail: &str| Some((SyncInputOutcome::Refused, detail.to_string()));
        if self.sync.has_active_model_switch(panel_id) {
            return refuse(ModelSwitchRefusal::SwitchInFlight.message());
        }
        if self.board.panel(panel_id).is_none() {
            return Some(panel_missing());
        }
        if self.is_clearing_context(panel_id) {
            return refuse(ClearContextRefusal::AlreadyRunning.message());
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
        if !matches!(origin, Origin::Waited { .. }) {
            // The newest choice of a person replaces an earlier one that waited.
            self.sync.model_waits.forget(panel_id);
        }
        self.sync.model_switches.push(ModelSwitchJob {
            reads_line: true,
            origin,
            panel_id,
            model_id: model_id.to_owned(),
            effort: effort.to_owned(),
            typed: false,
            refusal: None,
            settings_path,
            steps: plan.steps.into_iter(),
            baseline: None,
            state,
        });
        None
    }

    /// Advance each model change that waits or runs. Returns whether a job finished.
    pub(in crate::app) fn advance_model_switches(&mut self, ctx: &Context) -> bool {
        if self.sync.model_switches.is_empty() && self.sync.model_waits.is_empty() {
            return false;
        }
        self.advance_model_changes(Some(ctx), stop_guard_now(ctx))
    }

    pub(super) fn advance_model_changes(&mut self, ctx: Option<&Context>, now: Instant) -> bool {
        self.advance_model_waits(ctx, now);
        let finished = self.step_model_jobs(ctx, now);
        if let Some(ctx) = ctx.filter(|_| !self.sync.model_switches.is_empty()) {
            ctx.request_repaint_after(TICK);
        }
        let any = !finished.is_empty();
        for item in finished {
            self.settle_model_switch(item, now);
        }
        any
    }

    /// How a job ended, for the one that asked for the change. The known state of an agent can be older than its live
    /// screen, so the job of an idle agent can find an agent at work.
    fn answer_of_job(&mut self, finished: &FinishedModelSwitch) -> Failure {
        let FinishedModelSwitch { job, outcome, detail } = finished;
        let is_at_work = job.refusal.is_some_and(ModelSwitchRefusal::is_agent_not_done);
        is_at_work
            .then(|| self.wait_instead(job))
            .flatten()
            .unwrap_or_else(|| (*outcome, detail.clone()))
    }

    /// Let the change of a job that typed nothing wait for the agent, when the person agreed to that.
    fn wait_instead(&mut self, job: &ModelSwitchJob) -> Option<Failure> {
        if job.typed || !matches!(job.origin, Origin::Remote { when_done: true, .. }) {
            return None;
        }
        self.sync.model_waits.replace(job.panel_id, &job.model_id, &job.effort);
        Some((SyncInputOutcome::Waiting, String::new()))
    }

    /// Tell the one that asked for the change how its job ended.
    fn settle_model_switch(&mut self, finished: FinishedModelSwitch, now: Instant) {
        let (outcome, detail) = self.answer_of_job(&finished);
        let job = finished.job;
        match job.origin {
            Origin::Remote {
                device_id, input_seq, ..
            } => {
                self.complete_inbound_board_action(device_id, input_seq, outcome, detail);
            }
            Origin::Waited { change_id, hold } => {
                let end = if outcome == SyncInputOutcome::Delivered {
                    ModelSwitchEnd::Delivered
                } else {
                    ModelSwitchEnd::Refused {
                        reason: job.refusal,
                        typed: job.typed,
                        detail,
                    }
                };
                self.sync.model_waits.end_try(job.panel_id, change_id, end, now);
                // The settings are back, so the input of away devices can go on.
                drop(hold);
            }
            Origin::Local if outcome == SyncInputOutcome::Delivered => {
                self.sync.local_model_changes.insert(
                    job.panel_id,
                    ModelChangeState::Done {
                        model_id: job.model_id,
                        effort: job.effort,
                        finished_at: now,
                    },
                );
            }
            Origin::Local => {
                let detail = if detail.is_empty() {
                    "Model change was refused.".to_owned()
                } else {
                    detail
                };
                self.sync.local_model_changes.insert(
                    job.panel_id,
                    ModelChangeState::Failed {
                        detail: detail.clone(),
                        failed_at: now,
                    },
                );
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&job.panel_id) {
                    composer.set_submit_error(detail);
                }
            }
        }
    }

    /// Advance each job to `now` and return the jobs that finished: the away device with its input, and the outcome.
    #[cfg(test)]
    pub(in crate::app) fn step_model_switches(&mut self, now: Instant) -> Vec<(String, u64, SyncInputOutcome, String)> {
        let mut answers = Vec::new();
        for item in self.step_model_jobs(None, now) {
            let (outcome, detail) = self.answer_of_job(&item);
            answers.push(match item.job.origin {
                Origin::Remote {
                    device_id, input_seq, ..
                } => (device_id, input_seq, outcome, detail),
                Origin::Local | Origin::Waited { .. } => (String::new(), 0, outcome, detail),
            });
        }
        answers
    }

    fn step_model_jobs(&mut self, ctx: Option<&Context>, now: Instant) -> Vec<FinishedModelSwitch> {
        let mut finished = Vec::new();
        let mut running = Vec::new();
        for mut job in std::mem::take(&mut self.sync.model_switches) {
            match self.advance_job(ctx, &mut job, now) {
                Progress::Waiting => running.push(job),
                Progress::Done(outcome, detail) => finished.push(FinishedModelSwitch { job, outcome, detail }),
            }
        }
        self.sync.model_switches = running;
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
                JobState::Restoring(rx, deadline, failure) => job.poll_restore(rx, deadline, failure, now),
                JobState::Ready(saved) if job.reads_line => {
                    Flow::Next(JobState::ReadingLine(LineRead::new(saved, now)))
                }
                JobState::ReadingLine(read) => self.poll_line(ctx, job, read, now),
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
                Screen::Gone => return job.fail(saved, closed_failure(), now),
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
            Some(SwitchStep::Send(bytes)) => match self.type_change_keys(ctx, job, &bytes, ChangeKeys::Command, now) {
                Ok(()) => Flow::Next(JobState::Ready(saved)),
                Err(failure) => job.fail(saved, failure, now),
            },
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
                Some(saved) => job.start_restore(saved, None, now),
                None => Flow::Done(SyncInputOutcome::Delivered, String::new()),
            },
        }
    }

    fn poll_confirm(
        &mut self,
        ctx: Option<&Context>,
        job: &mut ModelSwitchJob,
        mut pending: PendingConfirm,
        now: Instant,
    ) -> Flow {
        let text = match self.panel_screen(job.panel_id) {
            Screen::Gone => return job.fail(pending.saved, closed_failure(), now),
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
                return job.fail(pending.saved, (SyncInputOutcome::Refused, rejection.detail.into()), now);
            }
            if !pending.answered
                && let Some(keys) = pending.step.question_keys(&text)
            {
                if let Err(failure) = self.type_change_keys(ctx, job, keys, ChangeKeys::Answer, now) {
                    return job.fail(pending.saved, failure, now);
                }
                pending.answered = true;
                pending.deadline = now + pending.step.timeout;
                return Flow::Wait(JobState::Confirming(pending));
            }
        }
        if now >= pending.deadline {
            return job.fail(
                pending.saved,
                (SyncInputOutcome::Refused, "the agent did not confirm the change".into()),
                now,
            );
        }
        Flow::Wait(JobState::Confirming(pending))
    }

    /// Write keys of the change to the agent, after a last look at its state.
    fn type_change_keys(
        &mut self,
        ctx: Option<&Context>,
        job: &mut ModelSwitchJob,
        bytes: &[u8],
        keys: ChangeKeys,
        now: Instant,
    ) -> Result<(), Failure> {
        let agent_state = self
            .live_panel_agent_state(job.panel_id, now)
            .ok_or_else(closed_failure)?;
        if let Err(reason) = model_switch_step_state_allowed(agent_state, keys == ChangeKeys::Answer) {
            job.refusal = Some(reason);
            return Err(state_failure(reason));
        }
        let document = self
            .board
            .panel(job.panel_id)
            .and_then(|panel| panel.conversation().current());
        let action = ComposerAction::SelectModel {
            model_id: job.model_id.clone(),
            effort: job.effort.clone(),
        };
        let write = ComposerPtyWrite {
            panel_id: job.panel_id,
            action: &action,
            agent_state,
            bytes,
            current_doc: document.as_deref(),
            now,
        };
        // Without the hold, input of an away device could stand in the middle of the command.
        let lost_hold =
            matches!(&job.origin, Origin::Waited { hold, .. } if hold.state() != PanelInputHoldState::Active);
        if lost_hold || !self.write_composer_pty_bytes(ctx, &write) {
            let detail = match keys {
                ChangeKeys::Command => "model change write was blocked",
                ChangeKeys::Answer => "model change confirmation was blocked",
            };
            return Err((SyncInputOutcome::Refused, detail.to_owned()));
        }
        job.typed = true;
        if let Origin::Waited { change_id, .. } = &job.origin {
            self.sync.model_waits.mark_typed(job.panel_id, *change_id);
        }
        Ok(())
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

/// The state of an agent, as the rule for a model change reads it.
#[derive(Clone, Copy)]
struct AgentReadiness {
    state: PanelAgentState,
    card_open: bool,
    clearing_stopped_prompt: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChangeKeys {
    Command,
    /// The answer to the question of the agent about the command.
    Answer,
}

fn state_failure(reason: ModelSwitchRefusal) -> Failure {
    (SyncInputOutcome::Refused, reason.message().to_owned())
}

fn panel_missing() -> Failure {
    (SyncInputOutcome::TargetMissing, "panel not found on home".into())
}

fn closed_failure() -> Failure {
    (SyncInputOutcome::TargetMissing, "panel closed on home".into())
}

fn refused(detail: &str) -> Flow {
    Flow::Done(SyncInputOutcome::Refused, detail.to_string())
}
