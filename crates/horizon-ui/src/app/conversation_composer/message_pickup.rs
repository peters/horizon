//! An agent takes its waiting messages between two steps of a turn (`SYNC-255`): what the app thread does for a hook.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::Context;
use horizon_conversation::{AgentInputField, ComposerAction};
use horizon_core::message_pickup::{PickupAnswer, PickupCarrier, PickupDesk};
use horizon_core::{
    Panel, PanelAgentState, PanelId, QueuedBatch, StopPromptRecovery, Terminal, active_permission, active_question,
    check_input_field_for_composer_send, follow_up_steps, plan_message_submit,
};

use super::HorizonApp;

/// The hook waits a little more than a second, so the home looks again soon.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// The requests of the hooks, and the panels whose hook waits for the Enter of its messages.
#[derive(Default)]
pub(in crate::app) struct MessagePickups {
    pub(in crate::app) desk: PickupDesk,
    typing: Vec<(PanelId, String)>,
}

impl MessagePickups {
    /// Listen for the hooks of the home at `home_root`. A request wakes the app.
    pub(in crate::app) fn serve(&self, home_root: PathBuf, ctx: &Context) {
        let ctx = ctx.clone();
        self.desk.serve(home_root, move || ctx.request_repaint());
    }
}

impl HorizonApp {
    /// Give the messages of the `queued` panels to each agent whose hook waits for them.
    pub(super) fn poll_message_pickups(&mut self, ctx: &Context, queued: &[PanelId], now: Instant) {
        self.end_typed_pickups();
        let panels = queued.iter().filter_map(|id| self.board.panel(*id));
        let waiting: HashSet<String> = panels.map(|panel| panel.local_id.clone()).collect();
        self.message_pickups.desk.set_waiting(waiting);
        for &panel_id in queued {
            let Some(panel) = self.board.panel(panel_id) else {
                continue;
            };
            let (desk, local_id) = (&self.message_pickups.desk, &panel.local_id);
            if desk.asks_between_steps(local_id)
                && let Some(queue) = panel.message_queue()
            {
                queue.note_asked_between_steps();
            }
            let Some(carrier) = desk.open_request(local_id, now) else {
                continue;
            };
            if !self.takes_message_between_steps(panel_id, now) {
                ctx.request_repaint_after(LOOK_AGAIN);
                continue;
            }
            self.give_messages_to_hook(ctx, panel_id, carrier, now);
        }
    }

    /// The Enter of these messages is written, or it was canceled: their hooks end.
    fn end_typed_pickups(&mut self) {
        let writes = &self.delayed_composer_writes;
        let desk = &self.message_pickups.desk;
        self.message_pickups.typing.retain(|(panel_id, local_id)| {
            let typing = writes.has_pending_for_panel(*panel_id);
            if !typing {
                desk.finish(local_id, PickupAnswer::Typed);
            }
            typing
        });
    }

    /// Whether the agent of `panel_id` works, and nothing else of a person or of Horizon is on its way to it.
    fn takes_message_between_steps(&self, panel_id: PanelId, now: Instant) -> bool {
        let Some(panel) = self.board.panel(panel_id) else {
            return false;
        };
        self.live_panel_agent_state(panel_id, now) == Some(PanelAgentState::Working)
            && agent_field_is_empty(panel)
            && !panel.stop_guard().is_enter_submit_blocked(now)
            && self.stop_quiet_time(panel_id, now).is_none()
            && !self.home_queue_drains.is_sending_now(panel_id, now)
            && !self.delayed_composer_writes.has_pending_for_panel(panel_id)
            && !self.has_pending_model_switch(panel_id)
            && !self.pending_clears.contains_key(&panel_id)
            && !self
                .stop_prompt_recoveries
                .get(&panel_id)
                .is_some_and(StopPromptRecovery::is_clearing)
    }

    fn give_messages_to_hook(&mut self, ctx: &Context, panel_id: PanelId, carrier: PickupCarrier, now: Instant) {
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return;
        };
        let (Some(queue), local_id) = (panel.message_queue().cloned(), panel.local_id.clone()) else {
            return;
        };
        let Some(batch) = queue.waiting_batch() else {
            return;
        };
        let desk = &self.message_pickups.desk;
        if !desk.begin(&local_id) {
            return;
        }
        match carrier {
            PickupCarrier::Hook => desk.hand_over(&local_id, queue, batch.ids, batch.text),
            PickupCarrier::Typed => {
                if self.type_between_steps(ctx, panel_id, batch, now) {
                    self.message_pickups.typing.push((panel_id, local_id));
                } else {
                    self.message_pickups.desk.finish(&local_id, PickupAnswer::Nothing);
                }
            }
        }
        ctx.request_repaint();
    }

    /// Type `batch` into a working agent. Its Enter follows as for each message. Returns whether the text went out.
    fn type_between_steps(&mut self, ctx: &Context, panel_id: PanelId, batch: QueuedBatch, now: Instant) -> bool {
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return false;
        };
        let (Some(kind), Some(terminal)) = (panel.kind.conversation_agent_kind(), panel.terminal()) else {
            return false;
        };
        let plan = plan_message_submit(
            &batch.text,
            &[],
            Some(kind),
            PanelAgentState::WaitingForInput,
            terminal.mode().contains(TermMode::BRACKETED_PASTE),
            &AgentInputField::Empty,
            false,
        );
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                tracing::warn!(%error, "waiting messages do not fit between two steps; they wait for the end");
                return false;
            }
        };
        if !panel.take_queued_batch(&batch.ids) {
            return false;
        }
        panel.write_input(&plan.initial);
        if let Some(follow_up) = plan.follow_up {
            let action = ComposerAction::Submit {
                text: batch.text,
                attachments: Vec::new(),
            };
            let steps = follow_up_steps(&action, kind, PanelAgentState::Working, follow_up);
            self.delayed_composer_writes
                .schedule_steps(panel_id, now, steps, batch.local_draft);
            if let Some(delay) = self.delayed_composer_writes.next_due_delay(now) {
                ctx.request_repaint_after(delay);
            }
        }
        true
    }
}

/// Whether the field of a working agent is empty and its screen shows no question and no permission.
fn agent_field_is_empty(panel: &Panel) -> bool {
    let Some(terminal) = panel.terminal() else {
        return false;
    };
    if terminal.reported_turn().is_some() {
        return !Terminal::agent_field_has_text(terminal);
    }
    let Some(doc) = panel.conversation().current() else {
        return false;
    };
    active_permission(Some(&doc)).is_none()
        && active_question(Some(&doc)).is_none()
        && check_input_field_for_composer_send(PanelAgentState::Working, panel.conversation().input_field(), false)
            .is_ok()
}
