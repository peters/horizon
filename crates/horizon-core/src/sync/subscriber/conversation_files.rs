//! Subscriber adapter for `conversation-files-v1`.
//!
//! Wires [`ConversationFileClientState`] into [`SyncSubscriber`] with capability and role gating.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::DocumentLimits;
use horizon_sync_protocol::{
    ConversationFileChunk, DeviceRole, EnvelopePayload, conversation_files_usable_on_connection, validate_sync_id,
};

use super::conversation_file_client::{
    ConversationFileClientState, ConversationFileFetchError, ConversationFileFetchHandle, ConversationFileFetchRequest,
    ConversationFileWake,
};
use super::{SubRun, SyncSubscriber};

#[derive(Default)]
pub(super) struct ConversationFileSubState {
    supported: bool,
    client: ConversationFileClientState,
}

impl ConversationFileSubState {
    pub(super) fn supported(&self) -> bool {
        self.supported
    }

    pub(super) fn connected(&mut self, local_enabled: bool, caps: &[String]) {
        self.client.fail_all(ConversationFileFetchError::Disconnected);
        self.supported = conversation_files_usable_on_connection(local_enabled, caps);
    }

    pub(super) fn disconnected(&mut self) {
        self.supported = false;
        self.client.fail_all(ConversationFileFetchError::Disconnected);
    }

    pub(super) fn enqueue(
        &mut self,
        req: ConversationFileFetchRequest,
        wake_io: Option<ConversationFileWake>,
    ) -> Result<ConversationFileFetchHandle, ConversationFileFetchError> {
        self.client.enqueue(req, wake_io)
    }

    pub(super) fn has_pending_outbound(&self, now: Instant) -> bool {
        self.supported && self.client.has_pending_outbound(now)
    }

    pub(super) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        if !self.supported {
            return None;
        }
        self.client.next_timeout_wait(now)
    }

    pub(super) fn take_outbound(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        if !self.supported {
            return Vec::new();
        }
        self.client.take_outbound(now)
    }

    pub(super) fn apply_chunk(&mut self, chunk: ConversationFileChunk, now: Instant) {
        self.client.on_chunk(chunk, now);
    }

    pub(super) fn on_panel_unsubscribed(&mut self, node_id: &str, panel_id: &str) {
        self.client.on_panel_unsubscribed(node_id, panel_id);
    }
}

impl SyncSubscriber {
    /// Returns `true` when the active connection negotiated `conversation-files-v1` (with
    /// `conversation-v1` and `conversation-epoch-v1`) and this device holds `DeviceRole::Full`.
    #[must_use]
    pub fn supports_conversation_files(&self, node_id: &str) -> bool {
        if validate_sync_id(node_id, "node_id").is_err() {
            return false;
        }
        let st = self.0.lock();
        if !st.core.0 || !st.conversation.files_supported() {
            return false;
        }
        st.granted_role.unwrap_or(self.0.0.1) == DeviceRole::Full
    }

    /// Request one agent-sent file from a home panel conversation by document position.
    ///
    /// Never blocks the UI thread and never sends a wire frame when offline, unsupported, or
    /// role-denied.
    ///
    /// # Errors
    /// Returns [`ConversationFileFetchError::Protocol`] for a request that the wire rules refuse
    /// (an invalid id, a zero `stream_epoch`, `revision` or `max_bytes`, or an `embed_index`
    /// above the limit), `Offline`, `Unsupported` or `RoleDenied` when the connection cannot
    /// carry the request, and `Busy` when the queue of 8 waiting requests is full.
    pub fn request_conversation_file(
        &self,
        req: ConversationFileFetchRequest,
    ) -> Result<ConversationFileFetchHandle, ConversationFileFetchError> {
        if validate_sync_id(&req.node_id, "node_id").is_err()
            || validate_sync_id(&req.panel_id, "panel_id").is_err()
            || req.stream_epoch == 0
            || req.revision == 0
            || (req.embed_index as usize) >= DocumentLimits::MAX_EMBEDS_PER_BLOCK
            || req.max_bytes == 0
        {
            return Err(ConversationFileFetchError::Protocol);
        }
        let mut st = self.0.lock();
        if !st.core.0 {
            return Err(ConversationFileFetchError::Offline);
        }
        if !st.conversation.files_supported() {
            return Err(ConversationFileFetchError::Unsupported);
        }
        let eff_role = st.granted_role.unwrap_or(self.0.0.1);
        if eff_role != DeviceRole::Full {
            return Err(ConversationFileFetchError::RoleDenied);
        }
        let wake_ref = Arc::downgrade(&self.0);
        let wake: ConversationFileWake = Arc::new(move || {
            if let Some(sh) = wake_ref.upgrade() {
                sh.wake_io();
            }
        });
        let handle = st.conversation.enqueue_file(req, Some(wake))?;
        self.0.wake(st);
        Ok(handle)
    }
}

pub(super) fn apply_conversation_file_chunk(ctx: &mut SubRun<'_>, chunk: ConversationFileChunk) -> bool {
    ctx.2.lock().conversation.apply_file_chunk(chunk, Instant::now());
    true
}
