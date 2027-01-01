//! Edit, Delete and "Send now" for the messages that wait for the agent (CONV-356).
//!
//! A panel of this computer changes its own queue. A mirrored panel asks its home and waits for the answer, so a
//! message never goes to the agent while a person edits it.

use std::time::Instant;

use egui::Context;
use horizon_conversation::ComposerDraft;
use horizon_core::PanelId;
use horizon_core::sync::{
    SyncBoardActionKind, SyncInputOutcome, SyncInputRecord, SyncMessageQueueAction, SyncMessageQueueOperation,
};

use super::HorizonApp;
use super::dispatch::native_paste_pending;
use crate::conversation_composer::waiting::{WaitingAction, WaitingRequest};

const FIELD_IN_USE: &str = "The message field is in use. Send or delete what is there first.";
const ALREADY_SENT: &str = "This message already went to the agent.";
const NO_ANSWER: &str = "The home did not answer. Try again.";

/// A reason of the home starts with a small letter and has no full stop.
fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{}.", first.to_uppercase(), chars.as_str())
    })
}

impl HorizonApp {
    pub(super) fn run_waiting_message_actions(&mut self, ctx: &Context, now: Instant) {
        let composers = &mut self.panel_render_caches.conversation_composers;
        let mut clicked = Vec::new();
        let mut asked = false;
        for (panel_id, composer) in composers.iter_mut() {
            clicked.extend(composer.waiting.clicked.take().map(|action| (*panel_id, action)));
            asked |= !composer.waiting.requests.is_empty();
        }
        if asked {
            self.settle_waiting_requests(ctx, now);
        }
        for (panel_id, action) in clicked {
            if let Err(reason) = self.run_waiting_message_action(ctx, panel_id, action, now)
                && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id)
            {
                composer.waiting.tell(reason, now);
            }
            ctx.request_repaint();
        }
    }

    fn run_waiting_message_action(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        action: WaitingAction,
        now: Instant,
    ) -> Result<(), String> {
        let composers = &self.panel_render_caches.conversation_composers;
        let composer = composers.get(&panel_id).ok_or(NO_ANSWER)?;
        let edits = matches!(action, WaitingAction::Edit(_));
        if edits && !composer.field_is_free() {
            return Err(FIELD_IN_USE.into());
        }
        if let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id) {
            let edit = edits.then(|| composer.waiting.draft_of(action.message_id())).flatten();
            return self.ask_home_about_message(panel_id, &node_id, remote_panel_id, action, edit);
        }
        if let WaitingAction::SendNow(_) = action {
            return self.send_home_queue_now(ctx, panel_id, now).map_err(sentence);
        }
        let removed = self
            .board
            .panel_mut(panel_id)
            .and_then(|panel| panel.remove_queued_message_by_id(action.message_id()))
            .ok_or(ALREADY_SENT)?;
        if edits && let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.restore_draft_if_empty(removed.local_draft.unwrap_or_else(|| text_draft(removed.text)));
            composer.request_focus();
        }
        Ok(())
    }

    fn ask_home_about_message(
        &mut self,
        panel_id: PanelId,
        node_id: &str,
        remote_panel_id: String,
        action: WaitingAction,
        edit: Option<ComposerDraft>,
    ) -> Result<(), String> {
        let operation = match action {
            WaitingAction::Edit(_) | WaitingAction::Delete(_) => SyncMessageQueueOperation::Delete,
            WaitingAction::SendNow(_) => SyncMessageQueueOperation::SendNow,
        };
        let request = SyncBoardActionKind::MessageQueue(SyncMessageQueueAction {
            panel_id: remote_panel_id,
            operation: operation as i32,
            message_id: action.message_id(),
        });
        let input_seq = self.send_sync_board_action_seq(node_id, request).ok_or(NO_ANSWER)?;
        if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
            composer.waiting.requests.push(WaitingRequest {
                input_seq,
                action,
                edit,
            });
        }
        Ok(())
    }

    fn settle_waiting_requests(&mut self, ctx: &Context, now: Instant) {
        let records = self
            .sync
            .subscriber()
            .map_or_else(Vec::new, horizon_core::sync::SyncSubscriber::input_records);
        for (panel_id, composer) in &mut self.panel_render_caches.conversation_composers {
            let requests = std::mem::take(&mut composer.waiting.requests);
            for request in requests {
                let record = records.iter().find(|record| record.input_seq == request.input_seq);
                if record.is_some_and(|record| record.outcome.is_none()) {
                    composer.waiting.requests.push(request);
                    continue;
                }
                let id = request.action.message_id();
                let delivered = record.is_some_and(|record| record.outcome == Some(SyncInputOutcome::Delivered));
                // Without an answer the home can still have done the action. Then the text of an Edit must not be lost,
                // and there is nothing to try again.
                let lost = record.is_none_or(|record| record.outcome == Some(SyncInputOutcome::Expired))
                    && !composer.waiting.stands_in_queue(id);
                if delivered {
                    if !matches!(request.action, WaitingAction::SendNow(_)) {
                        composer.waiting.hide(id);
                    }
                } else if !lost {
                    composer.waiting.tell(failure(record), now);
                }
                if let Some(draft) = request.edit.filter(|_| delivered || lost) {
                    composer.keep_after_canceled_enter(ctx, native_paste_pending(ctx, *panel_id), draft);
                    composer.request_focus();
                }
                ctx.request_repaint();
            }
        }
    }
}

fn failure(record: Option<&SyncInputRecord>) -> String {
    match record {
        Some(record) if record.outcome == Some(SyncInputOutcome::PromptStale) => ALREADY_SENT.into(),
        Some(record) if record.outcome == Some(SyncInputOutcome::Refused) && !record.detail.is_empty() => {
            sentence(&record.detail)
        }
        _ => NO_ANSWER.into(),
    }
}

fn text_draft(text: String) -> ComposerDraft {
    let mut draft = ComposerDraft::new();
    let _ = draft.set_text(text);
    draft
}
