//! A message that goes to the home of a mirrored panel as one input with its Enter, and what follows its result
//! (SYNC-204). A message can reach the agent two times only when it goes out again without a proof that nothing was
//! typed. So only the two results with that proof send it again, and only one time.

use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::{ComposerAction, ComposerDraft};
use horizon_core::sync::{SyncDeviceRole, SyncInputDispatch, SyncSubmitResult, SyncSubscriber};
use horizon_core::{PanelId, follow_up_steps};

use super::dispatch::{Dispatched, OutgoingMessage, native_paste_pending};
use super::offline::OFFLINE_DRAFT_NOTICE;
use super::{ComposerPtyWrite, HorizonApp, QUEUED, live_panel_agent_state_from_board};
use crate::conversation_composer::delivery::{OneInputMessage, refusal_text};

const UNKNOWN: &str = "Delivery unknown. Check the terminal before sending again.";
const NOT_SENT: &str = "The message was not sent. Check the terminal, then send it again.";

impl HorizonApp {
    /// `None`: nothing was sent, and the message goes as two inputs.
    pub(super) fn send_as_one_input(
        &mut self,
        write: &ComposerPtyWrite<'_>,
        message: OutgoingMessage<'_>,
    ) -> Option<Dispatched> {
        // An answer to a question can need more keys than the Enter, and the home types a text into no open form.
        let ordinary = write.agent_state.can_send_to(Some(message.kind)) && write.agent_state != QUEUED;
        if !ordinary || !matches!(write.action, ComposerAction::Submit { .. }) {
            return None;
        }
        let terminal = self.board.panel(write.panel_id)?.terminal()?.instance_id();
        let views = &self.panel_render_caches.conversation_views;
        // A view that returns to its message can show the end and still leave it.
        let to_end = views
            .get(&write.panel_id)
            .is_some_and(|view| !view.is_following_tail() || view.is_returning());
        let composer = self
            .panel_render_caches
            .conversation_composers
            .get_mut(&write.panel_id)?;
        let (node, panel) = self.sync.remote_panel_key(write.panel_id)?;
        let sub = self.sync.subscriber()?;
        let dispatch =
            if write.agent_state == horizon_core::PanelAgentState::Working && sub.home_queues_working_messages() {
                sub.submit_message_while_working(&node, &panel, write.bytes)?
            } else {
                sub.submit_message(&node, &panel, write.bytes)?
            };
        Some(match dispatch {
            SyncInputDispatch::Refused => Dispatched::No,
            SyncInputDispatch::Untracked => Dispatched::WithEnter,
            SyncInputDispatch::Tracked(receipt) => {
                let message = OneInputMessage {
                    receipt,
                    node,
                    panel,
                    paste: write.bytes.to_vec(),
                    enter: message.enter.clone(),
                    kind: message.kind,
                    draft: message.draft.clone(),
                    since: write.now,
                    to_end,
                };
                composer.deliveries.begin_one_input(terminal, message);
                Dispatched::WithEnter
            }
        })
    }

    /// Act on each message that has its result, also when its panel is not drawn.
    pub(super) fn settle_one_input_messages(&mut self, ctx: &Context, now: Instant) {
        let subscriber = self.sync.subscriber();
        let mut settled = Vec::new();
        let mut oldest: Option<Instant> = None;
        for (panel_id, composer) in &mut self.panel_render_caches.conversation_composers {
            if composer.deliveries.oldest_one_input().is_none() {
                continue;
            }
            let results = composer.deliveries.settle_one_input(now, |message| {
                subscriber.map_or(SyncSubmitResult::Unknown, |sub| {
                    sub.submit_result(&message.receipt, &message.node, &message.panel)
                })
            });
            settled.extend(
                results
                    .into_iter()
                    .map(|(message, result)| (*panel_id, message, result)),
            );
            oldest = oldest.into_iter().chain(composer.deliveries.oldest_one_input()).min();
        }
        if let Some(since) = oldest {
            // The subscriber wakes the window for each result, but not for the end of the life of a message.
            let left = (since + SyncSubscriber::submit_life()).saturating_duration_since(now);
            ctx.request_repaint_after(left.max(Duration::from_secs(1)));
        }
        for (panel_id, message, result) in settled {
            self.end_one_input_message(ctx, panel_id, message, &result, now);
            ctx.request_repaint();
        }
    }

    pub(in crate::app) fn end_one_input_message(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        message: OneInputMessage,
        result: &SyncSubmitResult,
        now: Instant,
    ) {
        match result {
            SyncSubmitResult::Delivered if message.to_end => self.show_sent_message(panel_id),
            SyncSubmitResult::Pending | SyncSubmitResult::Delivered => {}
            SyncSubmitResult::NotTyped(reason) => {
                self.give_back(ctx, panel_id, message.draft, &refusal_text(reason));
            }
            SyncSubmitResult::TwoInputs => self.send_as_two_inputs(ctx, panel_id, message, now),
            SyncSubmitResult::NotSubmitted(reason) => self.show_submit_error(panel_id, &not_submitted(reason)),
            SyncSubmitResult::Unknown => self.show_submit_error(panel_id, UNKNOWN),
        }
    }

    /// The home typed nothing and cannot submit this message. The panel can have changed since the Send, so each
    /// check of a Send applies again.
    fn send_as_two_inputs(&mut self, ctx: &Context, panel_id: PanelId, message: OneInputMessage, now: Instant) {
        if !self.home_online_now(&message.node) {
            self.give_back(ctx, panel_id, message.draft, OFFLINE_DRAFT_NOTICE);
            return;
        }
        let state = live_panel_agent_state_from_board(&self.board, &self.sync, panel_id, now)
            .filter(|state| state.can_send_to(Some(message.kind)) && *state != QUEUED);
        let same_panel = self
            .sync
            .remote_panel_key(panel_id)
            .is_some_and(|(node, panel)| node == message.node && panel == message.panel);
        let next_in_line = self.sync.subscriber().is_some_and(|sub| {
            sub.role() == SyncDeviceRole::Full && !sub.input_sent_after(&message.receipt, &message.node, &message.panel)
        });
        let free =
            !self.has_pending_model_switch(panel_id) && !self.delayed_composer_writes.has_pending_for_panel(panel_id);
        let Some(state) = state.filter(|_| same_panel && next_in_line && free) else {
            self.give_back(ctx, panel_id, message.draft, NOT_SENT);
            return;
        };
        if !self.send_mirrored_paste(panel_id, &message.paste, &message.draft) {
            let refusal = self.sync.subscriber().and_then(SyncSubscriber::last_input_error);
            self.give_back(ctx, panel_id, message.draft, &not_sent(refusal.as_deref()));
            return;
        }
        if message.to_end {
            self.show_sent_message(panel_id);
        }
        let action = ComposerAction::Submit {
            text: message.draft.text.clone(),
            attachments: Vec::new(),
        };
        let steps = follow_up_steps(&action, message.kind, state, message.enter);
        self.delayed_composer_writes
            .schedule_steps(panel_id, now, steps, Some(message.draft));
        if let Some(delay) = self.delayed_composer_writes.next_due_delay(now) {
            ctx.request_repaint_after(delay);
        }
    }

    /// What the connection knows, not the copy of the window. A result can come at the start of a new connection,
    /// when that copy still says that the home is offline. The hub sends the board before it sends a result.
    fn home_online_now(&self, node: &str) -> bool {
        let board = self.sync.subscriber().and_then(SyncSubscriber::board_summary);
        board.is_some_and(|board| board.nodes.iter().any(|home| home.node_id == node && home.online))
    }

    pub(super) fn show_sent_message(&mut self, panel_id: PanelId) {
        if let Some(view) = self.panel_render_caches.conversation_views.get_mut(&panel_id) {
            view.note_navigation();
            if !view.is_following_tail() {
                view.animate_to_latest();
            }
        }
    }

    fn give_back(&mut self, ctx: &Context, panel_id: PanelId, draft: ComposerDraft, reason: &str) {
        let pasting = native_paste_pending(ctx, panel_id);
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.keep_after_canceled_enter(ctx, pasting, draft);
            composer.set_submit_error(reason);
        }
    }

    pub(super) fn show_submit_error(&mut self, panel_id: PanelId, text: &str) {
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.set_submit_error(text);
        }
    }
}

/// The reason comes from the home without a final period, and it can be empty.
fn not_submitted(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    if reason.is_empty() {
        return "Not submitted. Check the terminal before sending again.".to_owned();
    }
    format!(
        "Not submitted: {}. Check the terminal before sending again.",
        refusal_text(reason)
    )
}

/// `refusal` is the reason of this device, which has no final period, for example a full outbox.
fn not_sent(refusal: Option<&str>) -> String {
    let Some(refusal) = refusal else {
        return NOT_SENT.to_owned();
    };
    format!(
        "The message was not sent: {}. Check the terminal, then send it again.",
        refusal_text(refusal)
    )
}
