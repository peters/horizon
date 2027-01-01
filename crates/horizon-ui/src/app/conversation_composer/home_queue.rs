//! Local panel enqueueing, Stop, "Send now" and draining of the shared home
//! message queue (`SYNC-247`, `CONV-355`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::Context;
use horizon_conversation::{
    AgentInputField, AgentKind, ComposerAction, ComposerDraft, ComposerError, TerminalWritePlan,
};
use horizon_core::sync::SyncSubscriber;
use horizon_core::{
    AgentStatus, CONVERSATION_MIN_BUILD_INTERVAL, InterruptPath, Panel, PanelAgentState, PanelId,
    PanelMessageQueueHandle, QueueGateVerdict, QueuedBatch, ReportedTurn, STOP_POST_COOLDOWN, StopPromptRecovery,
    Terminal, active_permission, active_question, active_status_text, check_input_field_for_composer_send,
    follow_up_steps, plan_message_submit, strip_bracketed_paste,
};

use super::HorizonApp;
use crate::app::panels::conversation_body::screen_agent_state_from_board;

const NOTHING_WAITS: &str = "no message waits any more";
const NOT_RUNNING: &str = "the agent does not run now";
const ANSWER_FIRST: &str = "the agent waits for an answer; answer it first";
const CLOSE_MENU_FIRST: &str = "a menu is open in the agent; close it first";
const FIELD_HAS_TEXT: &str = "the message field of the agent has text; send or delete that text first";

impl HorizonApp {
    /// Whether `panel_id`'s home supports holding ordinary messages sent while an agent works.
    #[must_use]
    pub(in crate::app) fn working_queue_supported_for_panel(&self, panel_id: PanelId) -> bool {
        #[cfg(test)]
        if self
            .panel_render_caches
            .conversation_composers
            .get(&panel_id)
            .is_some_and(|composer| composer.test_disable_working_queue)
        {
            return false;
        }
        if self.sync.is_mirror_panel(panel_id) {
            return self
                .sync
                .subscriber()
                .is_some_and(SyncSubscriber::home_queues_working_messages);
        }
        true
    }

    /// As [`Self::live_panel_agent_state`], from the screen alone: a full-screen agent takes no command of Horizon.
    pub(in crate::app) fn screen_agent_state(&self, panel_id: PanelId, now: Instant) -> Option<PanelAgentState> {
        screen_agent_state_from_board(&self.board, &self.sync, panel_id, now)
    }

    /// The turn of a local agent that draws its own full screen, from its own reports (`SYNC-252`).
    fn reported_turn(&self, panel_id: PanelId) -> Option<ReportedTurn> {
        self.board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .and_then(Terminal::reported_turn)
    }

    /// Whether a local composer submission should enter [`PanelMessageQueueHandle`]
    /// instead of writing directly to the PTY.
    #[must_use]
    pub(super) fn should_enqueue_in_local_home_queue(&self, panel_id: PanelId, agent_state: PanelAgentState) -> bool {
        if self.sync.is_mirror_panel(panel_id) || !self.working_queue_supported_for_panel(panel_id) {
            return false;
        }
        if agent_state == PanelAgentState::Working {
            return true;
        }
        agent_state == PanelAgentState::WaitingForInput
            && self
                .board
                .panel(panel_id)
                .and_then(Panel::message_queue)
                .is_some_and(PanelMessageQueueHandle::has_waiting)
    }

    pub(super) fn enqueue_local_home_message(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: &ComposerAction,
        agent_state: PanelAgentState,
        submitted_draft: Option<ComposerDraft>,
    ) {
        let ComposerAction::Submit { text, attachments } = action else {
            return;
        };
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return;
        };
        for asset in attachments {
            panel.record_attached_file(PathBuf::from(asset.as_str()));
        }
        match panel.enqueue_home_message(text.clone(), attachments.clone(), submitted_draft.clone()) {
            Ok(_) => {
                self.forget_older_input(panel_id);
                self.show_sent_message(panel_id);
                ctx.request_repaint();
            }
            Err(err) => {
                self.handle_refused_composer_action(panel_id, action, agent_state, submitted_draft, err.detail());
            }
        }
    }

    /// A Stop on this computer went to the agent: its messages stay and wait for the person. The home does this for
    /// a mirrored panel.
    pub(super) fn keep_local_home_queue_after_stop(
        &mut self,
        panel_id: PanelId,
        kind: AgentKind,
        agent_state: PanelAgentState,
        path: Option<InterruptPath>,
    ) {
        // The same key to an open card or menu is another command.
        if path == Some(InterruptPath::CardOrOverlay) {
            return;
        }
        self.home_queue_drains.remove(panel_id);
        if self.sync.is_mirror_panel(panel_id) {
            return;
        }
        let Some(terminal) = self.board.panel(panel_id).and_then(Panel::terminal) else {
            return;
        };
        terminal.message_queue().keep_all();
        if agent_state == PanelAgentState::Working {
            terminal.finish_stop(kind);
        }
    }

    /// Send each message of `panel_id` now: the agent stops what it does, and then it gets all of them as one text.
    ///
    /// # Errors
    ///
    /// Returns what the person reads when the messages stay where they are.
    pub(in crate::app) fn send_home_queue_now(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        now: Instant,
    ) -> Result<(), &'static str> {
        let panel = self.board.panel(panel_id).ok_or(NOTHING_WAITS)?;
        let queue = panel.message_queue().cloned().filter(|queue| !queue.is_empty());
        let queue = queue.ok_or(NOTHING_WAITS)?;
        let field = panel.conversation().input_field().clone();
        let state = self.live_panel_agent_state(panel_id, now).ok_or(NOT_RUNNING)?;
        let reported = self.reported_turn(panel_id);
        match state {
            PanelAgentState::Working | PanelAgentState::WaitingForInput => {}
            PanelAgentState::QuestionOpen(_) | PanelAgentState::PermissionOpen(_) => return Err(ANSWER_FIRST),
            PanelAgentState::OverlayOpen if reported == Some(ReportedTurn::Asks) => return Err(ANSWER_FIRST),
            PanelAgentState::OverlayOpen | PanelAgentState::AlternateScreen => return Err(CLOSE_MENU_FIRST),
            PanelAgentState::Starting | PanelAgentState::Exited => return Err(NOT_RUNNING),
        }
        let typed_text = reported.is_some() && panel.terminal().is_some_and(Terminal::agent_field_has_text);
        if typed_text || check_input_field_for_composer_send(state, &field, false).is_err() {
            return Err(FIELD_HAS_TEXT);
        }
        // A second key a moment after a Stop opens a menu in some agents.
        let stops_already = queue.away_stop_quiet_time(now).is_some();
        if state == PanelAgentState::Working && !stops_already {
            self.execute_pty_composer_action(ctx, panel_id, &ComposerAction::Interrupt, state, now);
            // The agent can put the stopped prompt back into its field. It stays there, and the messages follow it.
            if let Some(recovery) = self.stop_prompt_recoveries.get_mut(&panel_id) {
                recovery.cancel();
            }
            let typed = self
                .board
                .panel(panel_id)
                .and_then(Panel::terminal)
                .map(Terminal::input_count);
            self.home_queue_drains
                .note_send_now(panel_id, typed.unwrap_or_default(), now);
        }
        queue.release_all();
        ctx.request_repaint();
        Ok(())
    }

    #[must_use]
    pub(in crate::app) fn has_pending_home_message_queues(&self) -> bool {
        self.board
            .panels
            .iter()
            .any(|panel| panel.message_queue().is_some_and(PanelMessageQueueHandle::has_waiting))
    }

    /// Send the waiting messages of each local panel whose agent waits for input, together as one text.
    pub(in crate::app) fn poll_home_message_queues_at(&mut self, ctx: &Context, now: Instant) {
        let board = &self.board;
        self.home_queue_drains
            .retain_panels(|panel_id| board.panel(panel_id).is_some());
        let mut queued_panels = Vec::new();
        for panel in &self.board.panels {
            if !self.sync.is_mirror_panel(panel.id)
                && panel.message_queue().is_some_and(PanelMessageQueueHandle::has_waiting)
            {
                queued_panels.push(panel.id);
            }
        }
        self.poll_message_pickups(ctx, &queued_panels, now);
        if queued_panels.is_empty() {
            if !self.home_queue_drains.is_empty() {
                for panel_id in self.home_queue_drains.gated_panels() {
                    let live_state = self.live_panel_agent_state(panel_id, now);
                    self.home_queue_drains
                        .settle_empty_queue_gate(panel_id, live_state, now);
                }
            }
            return;
        }

        for panel_id in queued_panels {
            self.poll_single_panel_home_queue(ctx, panel_id, now);
        }
    }

    fn settle_panel_for_home_queue(&mut self, ctx: &Context, panel_id: PanelId, now: Instant) -> bool {
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return false;
        };
        if let Some(terminal) = panel.terminal().filter(|terminal| terminal.reported_turn().is_some()) {
            // No document says more than the report of a full-screen agent. An Enter without a turn ends with no event.
            if let Some(left) = terminal.turn_report_wait() {
                ctx.request_repaint_after(left);
            }
            return true;
        }
        if !panel.conversation().has_repaint_hook() {
            let wake_ctx = ctx.clone();
            panel
                .conversation_mut()
                .set_repaint_hook(Some(Arc::new(move || wake_ctx.request_repaint())));
        }
        let detected = panel.detect_agent_status();
        panel.set_agent_status(detected);
        panel.update_conversation_at(&self.conversation_worker, true, true, now);
        let _ = panel.sync_home_message_queue();
        if panel.conversation_is_settled() {
            true
        } else {
            let delay = panel
                .conversation()
                .next_rebuild_delay(now)
                .unwrap_or(CONVERSATION_MIN_BUILD_INTERVAL)
                .max(Duration::from_millis(16));
            ctx.request_repaint_after(delay);
            false
        }
    }

    /// The bytes of the waiting messages for an agent that takes them now.
    fn ready_home_queue_batch(
        &self,
        panel_id: PanelId,
        now: Instant,
    ) -> Option<(AgentKind, QueuedBatch, Result<TerminalWritePlan, ComposerError>)> {
        let panel = self.board.panel(panel_id)?;
        let kind = panel.kind.conversation_agent_kind()?;
        if panel.stop_guard().is_enter_submit_blocked(now) {
            return None;
        }
        let terminal = panel.terminal()?;
        let separator = match terminal.reported_turn() {
            Some(ReportedTurn::Rests) if !terminal.agent_field_has_text() => "",
            Some(_) => return None,
            None => self.separator_from_field(panel, terminal, now)?,
        };
        let batch = terminal.message_queue().waiting_batch()?;
        let text = format!("{separator}{}", batch.text);
        let plan = plan_message_submit(
            &text,
            &[],
            Some(kind),
            PanelAgentState::WaitingForInput,
            terminal.mode().contains(TermMode::BRACKETED_PASTE),
            &AgentInputField::Empty,
            false,
        );
        Some((kind, batch, plan))
    }

    /// What goes between the text in the field of an agent and the waiting messages, or `None` while the document of the
    /// agent shows that it takes no message now.
    fn separator_from_field(&self, panel: &Panel, terminal: &Terminal, now: Instant) -> Option<&'static str> {
        if panel.detect_agent_status() == AgentStatus::Working {
            return None;
        }
        let doc = panel.conversation().current().filter(|d| d.has_conversation_form)?;
        if active_permission(Some(&doc)).is_some()
            || active_question(Some(&doc)).is_some()
            || active_status_text(Some(&doc)).is_some()
        {
            return None;
        }
        if !panel.conversation().input_field().is_non_empty() {
            return Some("");
        }
        self.home_queue_drains
            .field_holds_stopped_prompt(panel.id, terminal.input_count(), now)
            .then_some("\n\n")
    }

    /// How long a Stop a moment ago still keeps the messages out. A key too soon after it can cancel the Stop.
    pub(super) fn stop_quiet_time(&self, panel_id: PanelId, now: Instant) -> Option<Duration> {
        let panel = self.board.panel(panel_id)?;
        let local = panel.stop_guard().last_stop_at().and_then(|at| {
            STOP_POST_COOLDOWN
                .checked_sub(now.saturating_duration_since(at))
                .filter(|left| !left.is_zero())
        });
        local.max(panel.message_queue()?.away_stop_quiet_time(now))
    }

    fn poll_single_panel_home_queue(&mut self, ctx: &Context, panel_id: PanelId, now: Instant) {
        if !self.settle_panel_for_home_queue(ctx, panel_id, now) {
            return;
        }

        let live_state = self.live_panel_agent_state(panel_id, now);
        let cur_gen = self
            .board
            .panel(panel_id)
            .and_then(Panel::terminal)
            .map_or(0, Terminal::content_generation);
        if let QueueGateVerdict::Hold { repaint_after } = self
            .home_queue_drains
            .check_panel_gate(panel_id, live_state, cur_gen, now)
        {
            if let Some(delay) = repaint_after {
                ctx.request_repaint_after(delay);
            }
            return;
        }

        if live_state != Some(PanelAgentState::WaitingForInput)
            || self.delayed_composer_writes.has_pending_for_panel(panel_id)
            || self.has_pending_model_switch(panel_id)
            || self.has_active_model_wait(panel_id)
            || self.pending_clears.contains_key(&panel_id)
            || self
                .stop_prompt_recoveries
                .get(&panel_id)
                .is_some_and(StopPromptRecovery::is_clearing)
        {
            return;
        }

        if let Some(left) = self.stop_quiet_time(panel_id, now) {
            ctx.request_repaint_after(left);
            return;
        }

        let Some((kind, batch, plan)) = self.ready_home_queue_batch(panel_id, now) else {
            return;
        };
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return;
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                tracing::warn!(%error, "queued messages did not go out; they wait for the person");
                if let Some(queue) = panel.message_queue() {
                    queue.keep_all();
                }
                return;
            }
        };
        if !panel.take_queued_batch(&batch.ids) {
            return;
        }
        let generation_at_send = panel.terminal().map_or(0, Terminal::content_generation);
        panel.write_input(&plan.initial);
        let sent_text = String::from_utf8_lossy(&strip_bracketed_paste(&plan.initial)).into_owned();
        self.stop_prompt_recoveries
            .entry(panel_id)
            .or_default()
            .note_composer_submit(sent_text, batch.local_draft.clone());
        if let Some(follow_up) = plan.follow_up {
            let action = ComposerAction::Submit {
                text: batch.text,
                attachments: Vec::new(),
            };
            let steps = follow_up_steps(&action, kind, PanelAgentState::WaitingForInput, follow_up);
            self.delayed_composer_writes
                .schedule_steps(panel_id, now, steps, batch.local_draft);
            if let Some(delay) = self.delayed_composer_writes.next_due_delay(now) {
                ctx.request_repaint_after(delay);
            }
        }
        self.home_queue_drains.record_sent(panel_id, generation_at_send, now);
        ctx.request_repaint();
    }
}
