//! Local panel enqueueing, interrupt clearing, and FIFO draining of the shared
//! home message queue (`SYNC-247`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::Context;
use horizon_conversation::{AgentInputField, AgentKind, ComposerAction, ComposerDraft};
use horizon_core::sync::SyncSubscriber;
use horizon_core::{
    AgentStatus, CONVERSATION_MIN_BUILD_INTERVAL, Panel, PanelAgentState, PanelId, PanelMessageQueueHandle,
    QueueGateVerdict, QueuedPanelMessage, StopPromptRecovery, Terminal, active_permission, active_question,
    active_status_text, check_input_field_for_composer_send, follow_up_steps, plan_message_submit,
    strip_bracketed_paste,
};

use super::HorizonApp;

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
                .is_some_and(|queue| !queue.is_empty())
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

    pub(super) fn clear_local_home_queue_on_interrupt(&mut self, ctx: &Context, panel_id: PanelId) {
        self.home_queue_drains.remove(panel_id);
        if self.sync.is_mirror_panel(panel_id) {
            return;
        }
        let cleared = self
            .board
            .panel_mut(panel_id)
            .map(Panel::take_queued_messages)
            .unwrap_or_default();
        if let Some(first_draft) = cleared.into_iter().find_map(|item| item.local_draft) {
            self.keep_unwritten_draft(ctx, panel_id, Some(first_draft));
        }
    }

    #[must_use]
    pub(in crate::app) fn has_pending_home_message_queues(&self) -> bool {
        self.board
            .panels
            .iter()
            .any(|panel| panel.message_queue().is_some_and(|queue| !queue.is_empty()))
    }

    /// Drain one FIFO message per eligible idle local panel from [`PanelMessageQueueHandle`].
    pub(in crate::app) fn poll_home_message_queues_at(&mut self, ctx: &Context, now: Instant) {
        let board = &self.board;
        self.home_queue_drains
            .retain_panels(|panel_id| board.panel(panel_id).is_some());
        let mut queued_panels = Vec::new();
        for panel in &self.board.panels {
            if !self.sync.is_mirror_panel(panel.id) && panel.message_queue().is_some_and(|queue| !queue.is_empty()) {
                queued_panels.push(panel.id);
            }
        }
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

    fn ready_home_queue_front(
        &self,
        panel_id: PanelId,
        now: Instant,
    ) -> Option<(AgentKind, bool, AgentInputField, QueuedPanelMessage)> {
        let panel = self.board.panel(panel_id)?;
        let kind = panel.kind.conversation_agent_kind()?;
        if panel.stop_guard().is_enter_submit_blocked(now) || panel.detect_agent_status() == AgentStatus::Working {
            return None;
        }
        let doc = panel.conversation().current().filter(|d| d.has_conversation_form)?;
        if active_permission(Some(&doc)).is_some()
            || active_question(Some(&doc)).is_some()
            || active_status_text(Some(&doc)).is_some()
        {
            return None;
        }
        let input_field = panel.conversation().input_field().clone();
        check_input_field_for_composer_send(PanelAgentState::WaitingForInput, &input_field, false).ok()?;
        let bracketed_paste = panel
            .terminal()
            .is_some_and(|terminal| terminal.mode().contains(TermMode::BRACKETED_PASTE));
        let front = panel.message_queue().and_then(PanelMessageQueueHandle::peek_front)?;
        Some((kind, bracketed_paste, input_field, front))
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

        let Some((kind, bracketed_paste, input_field, front)) = self.ready_home_queue_front(panel_id, now) else {
            return;
        };

        match plan_message_submit(
            &front.text,
            &front.attachments,
            Some(kind),
            PanelAgentState::WaitingForInput,
            bracketed_paste,
            &input_field,
            false,
        ) {
            Err(err) => {
                let popped = self
                    .board
                    .panel_mut(panel_id)
                    .and_then(|panel| panel.pop_queued_message_if(front.id));
                if let Some(item) = popped {
                    let action = ComposerAction::Submit {
                        text: item.text,
                        attachments: item.attachments,
                    };
                    self.handle_refused_composer_action(
                        panel_id,
                        &action,
                        PanelAgentState::WaitingForInput,
                        item.local_draft,
                        err,
                    );
                }
                ctx.request_repaint();
            }
            Ok(plan) => {
                let Some(panel) = self.board.panel_mut(panel_id) else {
                    return;
                };
                let Some(item) = panel.pop_queued_message_if(front.id) else {
                    return;
                };
                let generation_at_send = panel.terminal().map_or(0, Terminal::content_generation);
                panel.write_input(&plan.initial);
                let sent_text = String::from_utf8_lossy(&strip_bracketed_paste(&plan.initial)).into_owned();
                self.stop_prompt_recoveries
                    .entry(panel_id)
                    .or_default()
                    .note_composer_submit(sent_text, item.local_draft.clone());
                if let Some(follow_up) = plan.follow_up {
                    let action = ComposerAction::Submit {
                        text: item.text,
                        attachments: item.attachments,
                    };
                    let steps = follow_up_steps(&action, kind, PanelAgentState::WaitingForInput, follow_up);
                    self.delayed_composer_writes
                        .schedule_steps(panel_id, now, steps, item.local_draft);
                    if let Some(delay) = self.delayed_composer_writes.next_due_delay(now) {
                        ctx.request_repaint_after(delay);
                    }
                }
                self.home_queue_drains.record_sent(panel_id, generation_at_send, now);
                ctx.request_repaint();
            }
        }
    }
}
