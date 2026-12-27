//! **Clear context** of the composer (CONV-335), from the confirm to the result.
//!
//! The command goes out one time for each confirm. On this computer a worker types it with [`ClearContextJob`]. On an
//! away device it is one input with its Enter, and the home checks the field. Nothing here touches the draft, and
//! nothing here sends the command again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::{
    AgentKind, BRACKETED_PASTE_END, BRACKETED_PASTE_START, ComposerAction, ConversationDocument,
    clear_command_for_agent,
};
use horizon_core::sync::{
    PanelInputHold, PanelInputHoldState, SyncInputDispatch, SyncInputReceipt, SyncSubmitResult, SyncSubscriber,
};
use horizon_core::{
    BackgroundWork, ClearContextEnd, ClearContextJob, ClearContextRefusal, ClearContextUnsent, ModelSwitchRefusal,
    PanelAgentState, PanelId, WorkSource, active_permission, active_question, clear_context_state_refusal,
    clear_holds_interrupt,
};

use super::super::HorizonApp;
use super::ComposerPtyWrite;
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::refusal_text;

const STOP_WITHOUT_EFFECT: &str = "The agent clears its context. Stop has no effect now.";
const UNKNOWN: &str = "Delivery unknown. Check the terminal before clearing the context again.";

/// A command that is on its way. The end of this record stops the job before its next write.
pub(in crate::app) enum PendingClear {
    Local(LocalClear),
    Away(AwayClear),
}

pub(in crate::app) struct LocalClear {
    end: Receiver<ClearContextEnd>,
    stop: Arc<AtomicBool>,
    _work: BackgroundWork,
}

impl Drop for LocalClear {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub(in crate::app) struct AwayClear {
    receipt: SyncInputReceipt,
    node: String,
    panel: String,
    since: Instant,
}

/// The panel at the moment of the confirm.
pub(super) struct ClearRequest<'a> {
    pub panel_id: PanelId,
    pub kind: AgentKind,
    pub bracketed_paste: bool,
    pub state: PanelAgentState,
    pub document: Option<&'a ConversationDocument>,
    pub clearing_stopped: bool,
    pub now: Instant,
}

impl HorizonApp {
    pub(in crate::app) fn is_clearing_context(&self, panel_id: PanelId) -> bool {
        self.pending_clears.contains_key(&panel_id)
    }

    /// Act on the confirm of the button, and refuse what would mix with a command that is on its way. A Stop and an
    /// answer still go out: a prompt can open first, and then the command gets no Enter. `false`: go on with `action`.
    pub(super) fn take_clear_context_action(
        &mut self,
        ctx: &Context,
        action: &ComposerAction,
        request: &ClearRequest<'_>,
    ) -> bool {
        let panel_id = request.panel_id;
        let running = ClearContextRefusal::AlreadyRunning.message();
        match action {
            ComposerAction::ClearContext => {
                if let Err(reason) = self.start_clear_context(ctx, request) {
                    self.show_clear_refusal(panel_id, &reason, request.state);
                }
                ctx.request_repaint();
                true
            }
            ComposerAction::Submit { .. } if self.is_clearing_context(panel_id) => {
                let draft = self.take_submitted_draft(panel_id);
                self.handle_refused_composer_action(panel_id, action, request.state, draft, running);
                true
            }
            ComposerAction::SelectModel { .. } if self.is_clearing_context(panel_id) => {
                self.record_model_switch_refusal(ctx, panel_id, running, None, request.now);
                true
            }
            _ => false,
        }
    }

    fn start_clear_context(&mut self, ctx: &Context, request: &ClearRequest<'_>) -> Result<(), StartRefusal> {
        let panel_id = request.panel_id;
        let command = clear_command_for_agent(request.kind).ok_or(ClearContextRefusal::UnsupportedAgent)?;
        let remote = self.sync.remote_panel_key(panel_id);
        if remote
            .as_ref()
            .is_some_and(|(node, _)| self.sync.is_remote_model_read_only(node))
        {
            return Err(ClearContextRefusal::ReadOnly.into());
        }
        if self.is_clearing_context(panel_id) {
            return Err(ClearContextRefusal::AlreadyRunning.into());
        }
        if self.has_pending_model_switch(panel_id) {
            return Err(ClearContextRefusal::ModelChangeRunning.into());
        }
        let card_open = active_permission(request.document).is_some() || active_question(request.document).is_some();
        if let Some(reason) = clear_context_state_refusal(request.state, card_open) {
            return Err(reason.into());
        }
        if request.clearing_stopped {
            return Err(ClearContextRefusal::NotWaiting(ModelSwitchRefusal::StopClearInProgress).into());
        }
        let message_on_its_way = self.delayed_composer_writes.has_pending_for_panel(panel_id)
            || self
                .panel_render_caches
                .conversation_composers
                .get(&panel_id)
                .is_some_and(|composer| {
                    composer.deliveries.waiting() || composer.deliveries.oldest_one_input().is_some()
                });
        if message_on_its_way {
            return Err(ClearContextRefusal::MessageOnItsWay.into());
        }
        let pending = match remote {
            Some((node, panel)) => PendingClear::Away(self.send_clear_command(node, panel, command, request)?),
            None => PendingClear::Local(self.start_local_clear(ctx, panel_id, request.kind)?),
        };
        self.pending_clears.insert(panel_id, pending);
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.clear_submit_error();
            composer.set_clear_running(true);
        }
        Ok(())
    }

    fn start_local_clear(
        &self,
        ctx: &Context,
        panel_id: PanelId,
        kind: AgentKind,
    ) -> Result<LocalClear, ClearContextRefusal> {
        let panel = self.board.panel(panel_id);
        let Some((terminal, local_id)) =
            panel.and_then(|panel| Some((panel.terminal()?.sync_handle(), panel.local_id.clone())))
        else {
            return Err(ClearContextRefusal::NotWaiting(ModelSwitchRefusal::AgentExited));
        };
        let hold_away_input = self.sync.away_input_hold(local_id);
        let stop = Arc::new(AtomicBool::new(false));
        let work = BackgroundWork::new();
        let (tx, end) = sync_channel(1);
        let (job_stop, ctx) = (Arc::clone(&stop), ctx.clone());
        work.spawn(WorkSource::Sync, "agent-clear-context", move |ticket| {
            let job = ClearContextJob {
                kind,
                terminal,
                is_alone: is_alone(hold_away_input()),
                stop: job_stop,
            };
            let end = job.run();
            ticket.finish(|| tx.send(end).is_ok(), || ctx.request_repaint());
        })
        .map_err(|error| {
            tracing::warn!(%error, "no thread for the clear command");
            ClearContextRefusal::Stopped
        })?;
        Ok(LocalClear { end, stop, _work: work })
    }

    /// Queue the command as one input. There is no way with two inputs: a text of somebody could come between them.
    fn send_clear_command(
        &self,
        node: String,
        panel: String,
        command: &str,
        request: &ClearRequest<'_>,
    ) -> Result<AwayClear, StartRefusal> {
        let subscriber = self.sync.subscriber().ok_or(ClearContextRefusal::HomeOffline)?;
        // The home takes one input only as a paste, so it gets nothing when the program takes no paste.
        if !request.bracketed_paste {
            return Err(ClearContextRefusal::HomeCannotClear.into());
        }
        let paste = [BRACKETED_PASTE_START, command.as_bytes(), BRACKETED_PASTE_END].concat();
        match subscriber.submit_message(&node, &panel, &paste) {
            Some(SyncInputDispatch::Tracked(receipt)) => Ok(AwayClear {
                receipt,
                node,
                panel,
                since: request.now,
            }),
            Some(SyncInputDispatch::Refused) => Err(StartRefusal::NotQueued(subscriber.last_input_error())),
            Some(SyncInputDispatch::Untracked) => Err(StartRefusal::Untracked),
            None => Err(ClearContextRefusal::HomeCannotClear.into()),
        }
    }

    /// Show each result, also when its panel is not drawn.
    pub(super) fn settle_clear_contexts(&mut self, ctx: &Context, now: Instant) {
        if self.pending_clears.is_empty() {
            return;
        }
        let (board, subscriber) = (&self.board, self.sync.subscriber());
        let mut ended = Vec::new();
        let mut oldest_away: Option<Instant> = None;
        self.pending_clears.retain(|panel_id, pending| {
            if board.panel(*panel_id).is_none() {
                return false;
            }
            let ended_now = match pending {
                PendingClear::Local(job) => job.poll(),
                PendingClear::Away(input) => input.poll(subscriber, now),
            };
            if let Some(error) = ended_now {
                ended.push((*panel_id, error));
                return false;
            }
            if let PendingClear::Away(input) = pending {
                oldest_away = oldest_away.into_iter().chain([input.since]).min();
            }
            true
        });
        if let Some(since) = oldest_away {
            // The subscriber wakes the window for a result, but not for the end of the life of an input.
            let left = (since + SyncSubscriber::submit_life()).saturating_duration_since(now);
            ctx.request_repaint_after(left.max(Duration::from_secs(1)));
        }
        for (panel_id, error) in ended {
            if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                composer.set_clear_running(false);
                match error.0 {
                    Some(error) => composer.set_submit_error(error),
                    None => {
                        composer.note_clear_sent(now);
                        composer.clear_submit_error();
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    /// Whether Stop and its keys must write nothing, because the agent clears its context or soon does. A job on this
    /// computer ends and takes its command back. Everything else runs to its end.
    pub(super) fn clear_keeps_interrupt_out(&mut self, write: &ComposerPtyWrite<'_>) -> bool {
        self.stop_clear_context(write.panel_id);
        let pending = self.pending_clears.get(&write.panel_id);
        let is_local = matches!(pending, Some(PendingClear::Local(_)));
        let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&write.panel_id) else {
            return pending.is_some();
        };
        if pending.is_none() && !clear_holds_interrupt(write.current_doc, composer.clear_sent_at(), write.now) {
            return false;
        }
        if !is_local {
            composer.set_state_submit_error(STOP_WITHOUT_EFFECT, write.agent_state);
        }
        true
    }

    /// The person pressed Stop. The job ends before its next write, and its result still shows. An input that left
    /// this device cannot come back.
    pub(in crate::app) fn stop_clear_context(&self, panel_id: PanelId) {
        if let Some(PendingClear::Local(job)) = self.pending_clears.get(&panel_id) {
            job.stop.store(true, Ordering::Release);
        }
    }

    /// The panel closes or starts again, so nobody waits for the result.
    pub(in crate::app) fn forget_clear_context(&mut self, panel_id: PanelId) {
        if self.pending_clears.remove(&panel_id).is_some()
            && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
        {
            composer.set_clear_running(false);
        }
    }

    fn show_clear_refusal(&mut self, panel_id: PanelId, refusal: &StartRefusal, state: PanelAgentState) {
        let composers = &mut self.panel_render_caches.conversation_composers;
        let Some(composer) = composers.get_mut(&panel_id) else {
            return;
        };
        match refusal {
            StartRefusal::Reason(reason) => show_reason(composer, *reason, state),
            StartRefusal::NotQueued(error) => composer.set_submit_error(not_cleared(error.as_deref().unwrap_or(""))),
            StartRefusal::Untracked => composer.set_submit_error(UNKNOWN),
        }
    }
}

fn show_reason(composer: &mut ComposerWidgetState, reason: ClearContextRefusal, state: PanelAgentState) {
    if reason.is_state_bound() {
        composer.set_state_submit_error(reason.message(), state);
    } else {
        composer.set_submit_error(reason.message());
    }
}

enum StartRefusal {
    Reason(ClearContextRefusal),
    /// This device could not queue the input, for this reason.
    NotQueued(Option<String>),
    Untracked,
}

impl From<ClearContextRefusal> for StartRefusal {
    fn from(reason: ClearContextRefusal) -> Self {
        Self::Reason(reason)
    }
}

/// Whether the input of away devices waits. `None`: no away device can type.
fn is_alone(hold: Option<PanelInputHold>) -> Box<dyn Fn() -> bool + Send> {
    match hold {
        Some(hold) => Box::new(move || hold.state() == PanelInputHoldState::Active),
        None => Box::new(|| true),
    }
}

/// The text for the person, or `None` when the command and its Enter went out.
struct Ended(Option<String>);

impl LocalClear {
    fn poll(&self) -> Option<Ended> {
        let end = match self.end.try_recv() {
            Ok(end) => end,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => ClearContextEnd::Unsent(ClearContextUnsent::Stopped),
        };
        Some(Ended(end.message().map(str::to_owned)))
    }
}

impl AwayClear {
    fn poll(&self, subscriber: Option<&SyncSubscriber>, now: Instant) -> Option<Ended> {
        let result = subscriber.map_or(SyncSubmitResult::Unknown, |sub| {
            sub.submit_result(&self.receipt, &self.node, &self.panel)
        });
        Some(Ended(match result {
            SyncSubmitResult::Pending if now.saturating_duration_since(self.since) <= SyncSubscriber::submit_life() => {
                return None;
            }
            SyncSubmitResult::Delivered => None,
            SyncSubmitResult::NotTyped(reason) => Some(not_cleared(&reason)),
            // Nothing was typed. Two inputs could join the command with another text.
            SyncSubmitResult::TwoInputs => Some(ClearContextRefusal::HomeCannotClear.message().to_owned()),
            SyncSubmitResult::NotSubmitted(reason) => Some(not_submitted(&reason)),
            SyncSubmitResult::Pending | SyncSubmitResult::Unknown => Some(UNKNOWN.to_owned()),
        }))
    }
}

/// A reason of a device can be a sentence or a part of one, and it can be empty.
fn not_cleared(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    if reason.is_empty() {
        return ClearContextRefusal::Stopped.message().to_owned();
    }
    format!("The context was not cleared: {}.", refusal_text(reason))
}

fn not_submitted(reason: &str) -> String {
    format!("{} Check the terminal input.", not_cleared(reason))
}
