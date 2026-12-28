//! Bounded per-session RAM-only outbound queue for `conversation-pictures-v1`.
//!
//! Separates relayed picture chunks from `SessionSlot::control_queue` so unrelated control
//! traffic can never silently drop picture data or terminal error chunks, while keeping
//! per-session RAM strictly bounded.

use std::collections::VecDeque;

use horizon_sync_protocol::{CONVERSATION_PICTURE_MAX_BYTES, ConversationPictureChunk, EnvelopePayload, SyncEnvelope};

/// Maximum queued `Ok` data chunks per away session.
pub(crate) const MAX_PICTURE_OUTBOUND_DATA_CHUNKS: usize = 12;

/// Maximum cumulative payload bytes of queued `Ok` data chunks per away session (3 MiB).
pub(crate) const MAX_PICTURE_OUTBOUND_DATA_BYTES: usize = 2 * CONVERSATION_PICTURE_MAX_BYTES;

/// Maximum queued terminal error chunks for active relays per away session.
///
/// Every accepted relay reserves one slot against `active_relays_for_session + terminal_error_len()`,
/// so an active relay's terminal error is always guaranteed a place without unbounded growth.
pub(crate) const MAX_PICTURE_TERMINAL_ERRORS_PER_SESSION: usize = 64;

/// Maximum queued error chunks for immediately rejected requests per away session.
pub(crate) const MAX_PICTURE_REJECT_ERRORS_PER_SESSION: usize = 64;

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

/// Per-session bounded outbound queue for `ConversationPictureChunk` frames.
pub(crate) struct PictureOutboundQueue {
    max_data_chunks: usize,
    max_data_bytes: usize,
    max_reject_errors: usize,
    terminal_errors: VecDeque<ConversationPictureChunk>,
    reject_errors: VecDeque<ConversationPictureChunk>,
    data_chunks: VecDeque<ConversationPictureChunk>,
    data_bytes: usize,
}

impl Default for PictureOutboundQueue {
    fn default() -> Self {
        Self {
            max_data_chunks: MAX_PICTURE_OUTBOUND_DATA_CHUNKS,
            max_data_bytes: MAX_PICTURE_OUTBOUND_DATA_BYTES,
            max_reject_errors: MAX_PICTURE_REJECT_ERRORS_PER_SESSION,
            terminal_errors: VecDeque::new(),
            reject_errors: VecDeque::new(),
            data_chunks: VecDeque::new(),
            data_bytes: 0,
        }
    }
}

impl PictureOutboundQueue {
    #[cfg(test)]
    pub(crate) fn with_limits(max_data_chunks: usize, max_data_bytes: usize, max_reject_errors: usize) -> Self {
        Self {
            max_data_chunks,
            max_data_bytes,
            max_reject_errors,
            ..Self::default()
        }
    }

    pub(crate) fn has_outbound(&self) -> bool {
        !self.terminal_errors.is_empty() || !self.reject_errors.is_empty() || !self.data_chunks.is_empty()
    }

    pub(crate) fn terminal_error_len(&self) -> usize {
        self.terminal_errors.len()
    }

    pub(crate) fn has_data_headroom(&self) -> bool {
        self.data_chunks.len() < self.max_data_chunks && self.data_bytes < self.max_data_bytes
    }

    pub(crate) fn data_bytes(&self) -> usize {
        self.data_bytes
    }

    pub(crate) fn can_accept_data_chunk(&self, payload_bytes: usize) -> bool {
        self.data_chunks.len() < self.max_data_chunks
            && self.data_bytes.saturating_add(payload_bytes) <= self.max_data_bytes
    }

    pub(crate) fn try_enqueue_data_chunk(&mut self, chunk: ConversationPictureChunk) -> bool {
        let bytes = chunk.data.len();
        if !self.can_accept_data_chunk(bytes) {
            return false;
        }
        self.data_bytes = self.data_bytes.saturating_add(bytes);
        self.data_chunks.push_back(chunk);
        true
    }

    /// Drop any unsent `Ok` data chunks for `client_request_id` and enqueue its guaranteed
    /// terminal error chunk ahead of data chunks.
    pub(crate) fn enqueue_relay_terminal_error(&mut self, chunk: ConversationPictureChunk) {
        self.drop_request_data_chunks(chunk.request_id);
        self.terminal_errors.push_back(chunk);
    }

    /// Enqueue an error chunk for an immediately rejected request (no active relay created).
    /// Returns `false` if the bounded reject-error lane is full.
    pub(crate) fn try_enqueue_reject_error(&mut self, chunk: ConversationPictureChunk) -> bool {
        if self.reject_errors.len() >= self.max_reject_errors {
            return false;
        }
        self.reject_errors.push_back(chunk);
        true
    }

    pub(crate) fn drop_request_data_chunks(&mut self, client_request_id: u64) {
        let mut removed_bytes = 0usize;
        self.data_chunks.retain(|chunk| {
            if chunk.request_id == client_request_id {
                removed_bytes = removed_bytes.saturating_add(chunk.data.len());
                false
            } else {
                true
            }
        });
        self.data_bytes = self.data_bytes.saturating_sub(removed_bytes);
    }

    pub(crate) fn drop_panel_data_chunks(&mut self, node_id: &str, panel_id: &str) {
        let mut removed_bytes = 0usize;
        self.data_chunks.retain(|chunk| {
            if chunk.node_id == node_id && chunk.panel_id == panel_id {
                removed_bytes = removed_bytes.saturating_add(chunk.data.len());
                false
            } else {
                true
            }
        });
        self.data_bytes = self.data_bytes.saturating_sub(removed_bytes);
    }

    pub(crate) fn clear(&mut self) {
        self.terminal_errors.clear();
        self.reject_errors.clear();
        self.data_chunks.clear();
        self.data_bytes = 0;
    }

    pub(crate) fn drain_outbound(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) {
        let mut drained = 0usize;
        while drained < max {
            if let Some(chunk) = self.terminal_errors.pop_front() {
                out.push(env_of(EnvelopePayload::ConversationPictureChunk(chunk)));
                drained += 1;
            } else if let Some(chunk) = self.reject_errors.pop_front() {
                out.push(env_of(EnvelopePayload::ConversationPictureChunk(chunk)));
                drained += 1;
            } else if let Some(chunk) = self.data_chunks.pop_front() {
                self.data_bytes = self.data_bytes.saturating_sub(chunk.data.len());
                out.push(env_of(EnvelopePayload::ConversationPictureChunk(chunk)));
                drained += 1;
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{
        ConversationPictureFormat, ConversationPictureOutcome, conversation_picture_error_chunk,
    };

    use super::*;

    fn ok_chunk(req_id: u64, seq: u32, last: bool, size: usize) -> ConversationPictureChunk {
        ConversationPictureChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: req_id,
            subscriber_id: 0,
            seq,
            data: vec![0xAB; size],
            last,
            total_bytes: u32::try_from(size).unwrap_or(1),
            original_width: 100,
            original_height: 100,
            encoded_width: 100,
            encoded_height: 100,
            format: ConversationPictureFormat::Png as i32,
            outcome: ConversationPictureOutcome::Ok as i32,
        }
    }

    #[test]
    fn data_lane_bounds_and_terminal_error_replaces_unsent_request_chunks() {
        let mut q = PictureOutboundQueue::with_limits(2, 100, 2);
        assert!(q.try_enqueue_data_chunk(ok_chunk(10, 0, false, 40)));
        assert!(q.try_enqueue_data_chunk(ok_chunk(10, 1, false, 40)));
        assert!(!q.try_enqueue_data_chunk(ok_chunk(10, 2, true, 10)));

        q.enqueue_relay_terminal_error(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            10,
            0,
            ConversationPictureOutcome::Busy,
        ));
        assert!(q.can_accept_data_chunk(100));

        let mut out = Vec::new();
        q.drain_outbound(8, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0].payload,
            Some(EnvelopePayload::ConversationPictureChunk(c))
                if c.request_id == 10 && c.outcome == ConversationPictureOutcome::Busy as i32 && c.last
        ));
    }

    #[test]
    fn reject_lane_respects_bound_and_drains_after_terminal_errors() {
        let mut q = PictureOutboundQueue::with_limits(4, 400, 2);
        assert!(q.try_enqueue_reject_error(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            1,
            0,
            ConversationPictureOutcome::NotAllowed,
        )));
        assert!(q.try_enqueue_reject_error(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            2,
            0,
            ConversationPictureOutcome::Busy,
        )));
        assert!(!q.try_enqueue_reject_error(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            3,
            0,
            ConversationPictureOutcome::Busy,
        )));
        q.enqueue_relay_terminal_error(conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            9,
            0,
            ConversationPictureOutcome::NotFound,
        ));

        let mut out = Vec::new();
        q.drain_outbound(8, &mut out);
        assert_eq!(out.len(), 3);
        let ids: Vec<u64> = out
            .iter()
            .filter_map(|e| match &e.payload {
                Some(EnvelopePayload::ConversationPictureChunk(c)) => Some(c.request_id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec![9, 1, 2]);
    }
}
