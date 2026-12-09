//! Home-side runner of `SetAgentModelAction`: it types the agent's own model command into the panel, waits for the
//! agent's confirmation line, then puts the agent's saved default back. Every wait is a deadline that the frame loop
//! checks, and every file read or write runs on a worker thread, so the UI thread never blocks.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::sync::{
    Confirmation, SavedSettings, ScreenTally, SwitchStep, SyncInputOutcome, SyncSetAgentModelAction, plan_model_switch,
};
use horizon_core::{AgentStatus, Config, PanelId};

use crate::app::HorizonApp;
use crate::conversation_composer::model_picker_rules::ModelChangeState;

const SCREEN_LINES: usize = 40;
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(50);

pub(in crate::app::sync) struct ModelSwitchJob {
    device_id: String,
    input_seq: u64,
    panel_id: PanelId,
    /// Present for local desktop picker switches (`(model_id, effort)`); `None` for remote sync actions.
    local_request: Option<(String, String)>,
    /// The settings file that the job puts back; one job at a time may hold it.
    settings_path: Option<PathBuf>,
    steps: std::vec::IntoIter<SwitchStep>,
    /// The confirmation and rejection lines on the screen before the first key, one tally for each `Confirm` step.
    baselines: Option<VecDeque<ScreenTally>>,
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
    /// A job that waits for a confirmation, with the settings that it must put back.
    #[cfg(test)]
    pub(super) fn confirming_for_test(
        panel_id: PanelId,
        saved: SavedSettings,
        step: Confirmation,
        deadline: Instant,
    ) -> Self {
        Self {
            device_id: "away-1".into(),
            input_seq: 1,
            panel_id,
            local_request: None,
            settings_path: None,
            steps: Vec::new().into_iter(),
            baselines: Some(VecDeque::new()),
            state: JobState::Confirming(PendingConfirm {
                before: ScreenTally::default(),
                step,
                answered: false,
                deadline,
                saved: Some(saved),
            }),
        }
    }
}

impl HorizonApp {
    /// Start a local desktop model change initiated from the conversation composer picker.
    pub(in crate::app) fn start_local_model_switch(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
    ) {
        let refusal = self.enqueue_model_switch(
            String::new(),
            0,
            panel_id,
            model_id,
            effort,
            Some((model_id.to_owned(), effort.to_owned())),
        );
        if let Some((_, detail)) = refusal {
            self.sync.local_model_changes.insert(
                panel_id,
                ModelChangeState::Failed {
                    detail: detail.clone(),
                    failed_at: Instant::now(),
                },
            );
            if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.set_submit_error(detail);
            }
        } else {
            self.sync.local_model_changes.insert(
                panel_id,
                ModelChangeState::Pending {
                    model_id: model_id.to_owned(),
                    effort: effort.to_owned(),
                },
            );
            self.advance_model_switches(ctx);
        }
        ctx.request_repaint();
    }

    /// Start a model change, or return the refusal outcome at once.
    pub(super) fn start_model_switch(
        &mut self,
        device_id: &str,
        input_seq: u64,
        action: &SyncSetAgentModelAction,
    ) -> Option<(SyncInputOutcome, String)> {
        let Some(panel_id) = self.resolve_local_home_panel(&action.panel_id) else {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        };
        self.enqueue_model_switch(
            device_id.to_string(),
            input_seq,
            panel_id,
            &action.model_id,
            &action.effort,
            None,
        )
    }

    fn enqueue_model_switch(
        &mut self,
        device_id: String,
        input_seq: u64,
        panel_id: PanelId,
        model_id: &str,
        effort: &str,
        local_request: Option<(String, String)>,
    ) -> Option<(SyncInputOutcome, String)> {
        let refuse = |detail: &str| Some((SyncInputOutcome::Refused, detail.to_string()));
        if self.sync.model_switches.iter().any(|job| job.panel_id == panel_id) {
            return refuse("a model change for this agent is still running");
        }
        let Some(panel) = self.board.panel(panel_id) else {
            return Some((SyncInputOutcome::TargetMissing, "panel not found on home".into()));
        };
        if panel.detect_agent_status() == AgentStatus::Working {
            return refuse("the agent is working; change the model when it is idle");
        }
        let kind = Config::to_sync_panel_kind(panel.kind);
        let catalog = self.sync.agent_model_catalog(kind);
        let plan = match plan_model_switch(kind, catalog.as_ref(), model_id, effort) {
            Ok(plan) => plan,
            Err(refusal) => return refuse(refusal.detail()),
        };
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
                JobState::Capturing(rx, Instant::now() + SETTINGS_TIMEOUT)
            }
            None => JobState::Ready(None),
        };
        self.sync.model_switches.push(ModelSwitchJob {
            device_id,
            input_seq,
            panel_id,
            local_request,
            settings_path,
            steps: plan.steps.into_iter(),
            baselines: None,
            state,
        });
        None
    }

    /// Advance each running model change by the steps whose time has come. Returns whether a job finished.
    pub(in crate::app) fn advance_model_switches(&mut self, ctx: &Context) -> bool {
        if self.sync.model_switches.is_empty() {
            return false;
        }
        let finished = self.step_model_switches_internal(Instant::now());
        if !self.sync.model_switches.is_empty() {
            ctx.request_repaint_after(TICK);
        }
        let any = !finished.is_empty();
        let now = Instant::now();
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
    pub(super) fn step_model_switches(&mut self, now: Instant) -> Vec<(String, u64, SyncInputOutcome, String)> {
        self.step_model_switches_internal(now)
            .into_iter()
            .map(|item| (item.device_id, item.input_seq, item.outcome, item.detail))
            .collect()
    }

    fn step_model_switches_internal(&mut self, now: Instant) -> Vec<FinishedModelSwitch> {
        let mut finished = Vec::new();
        let mut jobs = std::mem::take(&mut self.sync.model_switches);
        jobs.retain_mut(|job| match self.advance_job(job, now) {
            Progress::Waiting => true,
            Progress::Done(outcome, detail) => {
                finished.push(FinishedModelSwitch {
                    device_id: job.device_id.clone(),
                    input_seq: job.input_seq,
                    panel_id: job.panel_id,
                    local_request: job.local_request.take(),
                    outcome,
                    detail,
                });
                false
            }
        });
        self.sync.model_switches = jobs;
        finished
    }

    fn advance_job(&mut self, job: &mut ModelSwitchJob, now: Instant) -> Progress {
        loop {
            let state = std::mem::replace(&mut job.state, JobState::Ready(None));
            let flow = match state {
                JobState::Capturing(rx, deadline) => poll_capture(rx, deadline, now),
                JobState::Pausing(until, saved) if now < until => Flow::Wait(JobState::Pausing(until, saved)),
                JobState::Pausing(_, saved) => Flow::Next(JobState::Ready(saved)),
                JobState::Confirming(pending) => self.poll_confirm(job.panel_id, pending, now),
                JobState::Restoring(rx, deadline, failure) => poll_restore(rx, deadline, failure, now),
                JobState::Ready(saved) if job.baselines.is_none() => self.take_baselines(job, saved),
                JobState::Ready(saved) => self.run_next_step(job, saved, now),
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

    /// Count the confirmation lines of each `Confirm` step before the first key, so that an older confirmation on
    /// the screen does not count.
    fn take_baselines(&self, job: &mut ModelSwitchJob, saved: Option<SavedSettings>) -> Flow {
        let text = match self.panel_screen(job.panel_id) {
            Screen::Gone => return panel_closed(),
            Screen::Busy => return Flow::Wait(JobState::Ready(saved)),
            Screen::Text(text) => text,
        };
        let counts = job.steps.as_slice().iter().filter_map(|step| match step {
            SwitchStep::Confirm(confirmation) => Some(confirmation.tally(&text)),
            _ => None,
        });
        job.baselines = Some(counts.collect());
        Flow::Next(JobState::Ready(saved))
    }

    fn run_next_step(&mut self, job: &mut ModelSwitchJob, saved: Option<SavedSettings>, now: Instant) -> Flow {
        match job.steps.next() {
            Some(SwitchStep::Send(bytes)) => {
                let Some(panel) = self.board.panel_mut(job.panel_id) else {
                    return fail_after_keys(saved, closed_failure(), now);
                };
                panel.write_input(&bytes);
                Flow::Next(JobState::Ready(saved))
            }
            Some(SwitchStep::Pause(wait)) => Flow::Next(JobState::Pausing(now + wait, saved)),
            Some(SwitchStep::Confirm(step)) => {
                let before = job.baselines.as_mut().and_then(VecDeque::pop_front).unwrap_or_default();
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

    fn poll_confirm(&mut self, panel_id: PanelId, mut pending: PendingConfirm, now: Instant) -> Flow {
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
                && let Some(panel) = self.board.panel_mut(panel_id)
            {
                panel.write_input(keys);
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

fn panel_closed() -> Flow {
    Flow::Done(SyncInputOutcome::TargetMissing, "panel closed on home".into())
}

fn refused(detail: &str) -> Flow {
    Flow::Done(SyncInputOutcome::Refused, detail.to_string())
}
