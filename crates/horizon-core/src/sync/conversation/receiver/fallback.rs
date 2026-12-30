//! The state of a mirrored panel for which its home sends no conversation.

use std::sync::Arc;

use horizon_sync_protocol::{ConversationFallback, ConversationFallbackReason};

use super::{RemoteConversationState, RemoteConversationStatus, pieces};

impl RemoteConversationState {
    /// Record a fallback state from the home or hub.
    pub fn apply_fallback(&mut self, reason: ConversationFallbackReason) {
        self.clear_partial_full();
        self.stream_epoch = None;
        self.total_embeds = 0;
        self.needs_resync = false;
        self.forget_older_pages();
        self.tail_has_more_above = false;
        self.tail_unloaded_older_rows = 0;
        self.tail_loaded_rows = 0;
        self.has_more_above = false;
        self.unloaded_older_rows = 0;
        self.history_generation = self.history_generation.saturating_add(1);
        self.unobserved_since = None;
        self.returned = false;
        self.approval_open = false;
        self.prompt_suggestion = None;
        self.run_pieces = pieces::RunPieces::default();
        self.status = RemoteConversationStatus::Fallback(reason);
    }

    /// Apply a validated fallback for a subscribed panel. A start page becomes a document without
    /// blocks and without a conversation form, as the source of a local panel gives it.
    pub(in crate::sync) fn apply_wire_fallback(&mut self, msg: &ConversationFallback) {
        let reason = ConversationFallbackReason::try_from(msg.reason).ok();
        self.apply_fallback(reason.unwrap_or(ConversationFallbackReason::Unavailable));
        self.approval_open = msg.approval_open && reason == Some(ConversationFallbackReason::Unavailable);
        if msg.start_page && reason == Some(ConversationFallbackReason::NoConversationForm) {
            // An empty document keeps the view in Conversation. It has no stream epoch, so the first
            // turn comes as a full document, as after each other fallback.
            self.status = RemoteConversationStatus::Document(Arc::default());
        }
    }
}
