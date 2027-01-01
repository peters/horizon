//! The messages that wait on this home, as its devices read and change them (`SYNC-250`).

use std::sync::Arc;
use std::time::Instant;

use egui::Context;
use horizon_core::sync::{
    SyncInputOutcome, SyncMessageQueueAction, SyncMessageQueueOperation, SyncPanelMessageQueue, SyncQueuedPanelMessage,
    limit_queued_text,
};
use horizon_core::{Panel, PanelId, PanelMessageQueueHandle};

use super::{HorizonApp, SyncController};
use crate::app::panel_chrome::view_toggle::UnsentCount;

const MESSAGE_LEFT: &str = "this message already went to the agent";

/// The messages that wait in `panel` of this computer.
fn local_message_queue(panel: &Panel) -> Option<SyncPanelMessageQueue> {
    let queue = panel.message_queue().filter(|queue| !queue.is_empty())?;
    let messages = queue.entries().into_iter().map(|item| SyncQueuedPanelMessage {
        message_id: item.id,
        text: item.text,
        text_cut: false,
        file_count: u32::try_from(item.attachments.len()).unwrap_or(u32::MAX),
        kept: item.kept,
    });
    Some(SyncPanelMessageQueue {
        messages: messages.collect(),
        between_steps: queue.goes_between_steps(),
    })
}

/// The messages of `panel` for the summary of this home. `budget` is the text that the summary still takes.
pub(super) fn published_message_queue(panel: &Panel, budget: &mut usize) -> Option<SyncPanelMessageQueue> {
    let mut published = local_message_queue(panel)?;
    limit_queued_text(&mut published, budget);
    Some(published)
}

pub(super) fn message_queue_revision(panel: &Panel) -> u64 {
    panel.message_queue().map_or(0, PanelMessageQueueHandle::revision)
}

impl SyncController {
    /// The messages that wait for the agent of `panel`, on this computer or on the home that it mirrors.
    pub(in crate::app) fn waiting_messages(&self, panel: &Panel) -> Option<Arc<SyncPanelMessageQueue>> {
        if self.is_mirror_panel(panel.id) {
            self.remote_state(panel.id)?.message_queue.clone()
        } else {
            local_message_queue(panel).map(Arc::new)
        }
    }
}

impl HorizonApp {
    pub(in crate::app) fn unsent_count(&self, panel_id: PanelId) -> UnsentCount {
        if let Some(remote) = self.sync.remote_state(panel_id) {
            let messages = remote.message_queue.as_ref().map_or(&[][..], |queue| &queue.messages);
            return UnsentCount {
                messages: messages.len(),
                all_kept: messages.iter().all(|message| message.kept),
            };
        }
        let queue = self.board.panel(panel_id).and_then(Panel::message_queue);
        queue.map_or_else(UnsentCount::default, |queue| UnsentCount {
            messages: queue.len(),
            all_kept: !queue.has_waiting(),
        })
    }

    pub(super) fn exec_message_queue(
        &mut self,
        ctx: &Context,
        a: &SyncMessageQueueAction,
        now: Instant,
    ) -> (SyncInputOutcome, String) {
        let Some(panel_id) = self.resolve_local_home_panel(&a.panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let Some(panel) = self.board.panel_mut(panel_id) else {
            return (SyncInputOutcome::TargetMissing, "panel not found".into());
        };
        let has_message = panel
            .message_queue()
            .is_some_and(|queue| queue.entries().iter().any(|item| item.id == a.message_id));
        if !has_message {
            return (SyncInputOutcome::PromptStale, MESSAGE_LEFT.into());
        }
        match SyncMessageQueueOperation::try_from(a.operation) {
            Ok(SyncMessageQueueOperation::Delete) => {
                let _ = panel.remove_queued_message_by_id(a.message_id);
                (SyncInputOutcome::Delivered, String::new())
            }
            Ok(SyncMessageQueueOperation::SendNow) => match self.send_home_queue_now(ctx, panel_id, now) {
                Ok(()) => (SyncInputOutcome::Delivered, String::new()),
                Err(reason) => (SyncInputOutcome::Refused, reason.into()),
            },
            Ok(SyncMessageQueueOperation::Unspecified) | Err(_) => {
                (SyncInputOutcome::Refused, "unknown change of the message queue".into())
            }
        }
    }
}
