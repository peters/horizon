use std::collections::{HashMap, HashSet, VecDeque};

use horizon_sync_protocol::{
    ConversationDelta, ConversationFallback, ConversationFull, EnvelopePayload, MAX_CONVERSATION_FULL_BYTES,
    MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, SyncEnvelope,
};
use prost::Message as _;

pub(crate) type PanelKey = (String, String);

/// Maximum queued deltas buffered per `(receiver session, panel)` before the hub drops
/// that panel's queued deltas and requests a fresh `ConversationFull` from the home.
///
/// Keeping this well below [`MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION`] prevents one
/// noisy panel from filling the session queue or starving other panels.
pub(crate) const MAX_CONVERSATION_DELTAS_PER_PANEL: usize = 8;

/// Maximum queued conversation data frames (`ConversationFull` chunks and `ConversationDelta`)
/// across all panels of one away session.
pub(crate) const MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION: usize = MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION;

/// Maximum cumulative encoded bytes of queued conversation data frames across all panels of
/// one away session.
pub(crate) const MAX_CONVERSATION_OUTBOUND_BYTES_PER_SESSION: usize = MAX_CONVERSATION_FULL_BYTES;

/// Maximum tracked panel entries (active data, pending resync, or terminal fallback) per
/// away session. Covers all `64` subscribed panels plus up to `64` pending `PanelClosed` or
/// rejected-subscribe fallbacks.
pub(crate) const MAX_CONVERSATION_OUTBOUND_PANELS_PER_SESSION: usize = MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE * 2;

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

struct QueuedChunk {
    msg: ConversationFull,
    bytes: usize,
}

struct QueuedDelta {
    msg: ConversationDelta,
    bytes: usize,
}

enum PanelOutbound {
    /// Newest terminal fallback state; replaces all queued data for this panel and is never evicted.
    Fallback(ConversationFallback),
    /// Latest full document (single- or multi-chunk) and any continuous deltas after it.
    Full {
        stream_epoch: u64,
        revision: u64,
        chunk_count: u32,
        next_expected_chunk: u32,
        chunks: VecDeque<QueuedChunk>,
        trailing_deltas: VecDeque<QueuedDelta>,
    },
    /// Continuous delta chain for this panel.
    Deltas(VecDeque<QueuedDelta>),
    /// Buffered data for this panel was dropped on overflow; hub must request a full document
    /// from the home once for this episode as soon as there is room.
    NeedsResync { resync_sent: bool },
}

impl PanelOutbound {
    fn usage(&self) -> (usize, usize) {
        match self {
            Self::Fallback(_) | Self::NeedsResync { .. } => (0, 0),
            Self::Full {
                chunks,
                trailing_deltas,
                ..
            } => {
                let frames = chunks.len() + trailing_deltas.len();
                let bytes = chunks.iter().map(|c| c.bytes).sum::<usize>()
                    + trailing_deltas.iter().map(|d| d.bytes).sum::<usize>();
                (frames, bytes)
            }
            Self::Deltas(deltas) => (deltas.len(), deltas.iter().map(|d| d.bytes).sum()),
        }
    }

    fn has_ready_frame(&self) -> bool {
        match self {
            Self::Fallback(_) => true,
            Self::Full {
                chunks,
                trailing_deltas,
                ..
            } => !chunks.is_empty() || !trailing_deltas.is_empty(),
            Self::Deltas(deltas) => !deltas.is_empty(),
            Self::NeedsResync { .. } => false,
        }
    }

    fn is_done_after_drain(&self) -> bool {
        match self {
            Self::Fallback(_) => true,
            Self::Full {
                chunk_count,
                next_expected_chunk,
                chunks,
                trailing_deltas,
                ..
            } => chunks.is_empty() && trailing_deltas.is_empty() && *next_expected_chunk >= *chunk_count,
            Self::Deltas(deltas) => deltas.is_empty(),
            Self::NeedsResync { .. } => false,
        }
    }
}

#[derive(Clone, Copy)]
struct OutboundLimits {
    deltas_per_panel: usize,
    frames: usize,
    bytes: usize,
    panels: usize,
}

impl Default for OutboundLimits {
    fn default() -> Self {
        Self {
            deltas_per_panel: MAX_CONVERSATION_DELTAS_PER_PANEL,
            frames: MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION,
            bytes: MAX_CONVERSATION_OUTBOUND_BYTES_PER_SESSION,
            panels: MAX_CONVERSATION_OUTBOUND_PANELS_PER_SESSION,
        }
    }
}

/// Loss-free-by-construction per-(receiver, panel) outbound conversation queue.
///
/// Invariants:
/// - Terminal `ConversationFallback` entries replace all queued state for their panel and are
///   never evicted by overflow from any panel.
/// - A new `ConversationFull` (`chunk_index == 0`) replaces older full chunks, deltas,
///   fallbacks, or resync markers for that panel.
/// - Deltas or full chunks are dropped only for the overflowing panel itself, and only by
///   transitioning that panel to `NeedsResync`, never silently and never by evicting another
///   panel.
/// - Total queued data frames, encoded bytes, and tracked panels stay within `limits`.
#[derive(Default)]
pub(crate) struct ConversationOutboundQueue {
    limits: OutboundLimits,
    panels: HashMap<PanelKey, PanelOutbound>,
    ready_order: VecDeque<PanelKey>,
    in_ready: HashSet<PanelKey>,
    total_frames: usize,
    total_bytes: usize,
    pending_resyncs: usize,
}

impl ConversationOutboundQueue {
    #[cfg(test)]
    pub(crate) fn with_limits(deltas_per_panel: usize, frames: usize, bytes: usize, panels: usize) -> Self {
        Self {
            limits: OutboundLimits {
                deltas_per_panel,
                frames,
                bytes,
                panels,
            },
            ..Self::default()
        }
    }

    pub(crate) fn has_outbound(&self) -> bool {
        !self.ready_order.is_empty()
    }

    pub(crate) fn has_pending_resyncs(&self) -> bool {
        self.pending_resyncs > 0
    }

    pub(crate) fn has_resync_headroom(&self) -> bool {
        self.total_frames < self.limits.frames && self.total_bytes < self.limits.bytes
    }

    #[cfg(test)]
    pub(crate) fn total_frames(&self) -> usize {
        self.total_frames
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(crate) fn panel_count(&self) -> usize {
        self.panels.len()
    }

    #[cfg(test)]
    pub(crate) fn is_needs_resync(&self, key: &PanelKey) -> bool {
        matches!(self.panels.get(key), Some(PanelOutbound::NeedsResync { .. }))
    }

    pub(crate) fn clear(&mut self) {
        self.panels.clear();
        self.ready_order.clear();
        self.in_ready.clear();
        self.total_frames = 0;
        self.total_bytes = 0;
        self.pending_resyncs = 0;
    }

    /// Remove all queued state for `key` (used on explicit unsubscribe or before a client resync).
    pub(crate) fn drop_panel(&mut self, key: &PanelKey) {
        if let Some(prev) = self.panels.remove(key) {
            self.subtract_state(&prev);
        }
        self.remove_from_ready(key);
    }

    /// Queue a terminal `ConversationFallback` for `key`.
    ///
    /// Replaces any prior state for `key` and never evicts another panel. When `guaranteed` is
    /// `true` (an active subscription or a catalog prune for a previously subscribed panel), the
    /// fallback is always inserted; otherwise (rejected subscribe for an unknown panel) it is
    /// bounded to half of `max_panels` so unsubscribed fallbacks can never crowd out subscribed
    /// panels.
    pub(crate) fn enqueue_fallback(&mut self, key: PanelKey, msg: ConversationFallback, guaranteed: bool) {
        let unsubscribed_cap = (self.limits.panels / 2).max(1);
        if !guaranteed && !self.panels.contains_key(&key) && self.panels.len() >= unsubscribed_cap {
            return;
        }
        if let Some(prev) = self.panels.remove(&key) {
            self.subtract_state(&prev);
        }
        self.panels.insert(key.clone(), PanelOutbound::Fallback(msg));
        self.schedule_ready_front(key);
    }

    /// Queue a `ConversationFull` chunk for `key`.
    ///
    /// Returns `true` if `key` transitioned into `NeedsResync { resync_sent: false }` and the
    /// caller should attempt to flush a `ConversationResync` to the home node.
    pub(crate) fn enqueue_full(&mut self, key: &PanelKey, msg: ConversationFull) -> bool {
        let bytes = msg.encoded_len();
        if msg.chunk_index == 0 {
            return self.enqueue_full_start(key, msg, bytes);
        }
        self.enqueue_full_continuation(key, msg, bytes)
    }

    fn enqueue_full_start(&mut self, key: &PanelKey, msg: ConversationFull, bytes: usize) -> bool {
        let (old_frames, old_bytes) = self.panels.get(key).map_or((0, 0), PanelOutbound::usage);
        let new_frames = self.total_frames.saturating_sub(old_frames).saturating_add(1);
        let new_bytes = self.total_bytes.saturating_sub(old_bytes).saturating_add(bytes);
        if new_frames > self.limits.frames || new_bytes > self.limits.bytes {
            return self.transition_to_needs_resync(key);
        }
        if !self.panels.contains_key(key) && self.panels.len() >= self.limits.panels {
            return false;
        }
        if let Some(prev) = self.panels.remove(key) {
            self.subtract_state(&prev);
        }
        let stream_epoch = msg.stream_epoch;
        let revision = msg.revision;
        let chunk_count = msg.chunk_count;
        let mut chunks = VecDeque::with_capacity(1);
        chunks.push_back(QueuedChunk { msg, bytes });
        self.total_frames = self.total_frames.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.panels.insert(
            key.clone(),
            PanelOutbound::Full {
                stream_epoch,
                revision,
                chunk_count,
                next_expected_chunk: 1,
                chunks,
                trailing_deltas: VecDeque::new(),
            },
        );
        self.schedule_ready_back(key.clone());
        false
    }

    fn enqueue_full_continuation(&mut self, key: &PanelKey, msg: ConversationFull, bytes: usize) -> bool {
        let matches_active = matches!(
            self.panels.get(key),
            Some(PanelOutbound::Full {
                stream_epoch,
                revision,
                chunk_count,
                next_expected_chunk,
                trailing_deltas,
                ..
            }) if *stream_epoch == msg.stream_epoch
                && *revision == msg.revision
                && *chunk_count == msg.chunk_count
                && *next_expected_chunk == msg.chunk_index
                && trailing_deltas.is_empty()
        );
        if !matches_active {
            if matches!(self.panels.get(key), Some(PanelOutbound::NeedsResync { .. })) {
                return false;
            }
            return self.transition_to_needs_resync(key);
        }
        let fits = self.total_frames.saturating_add(1) <= self.limits.frames
            && self.total_bytes.saturating_add(bytes) <= self.limits.bytes
            && matches!(
                self.panels.get(key),
                Some(PanelOutbound::Full { chunks, .. }) if chunks.len() < MAX_CONVERSATION_FULL_CHUNKS as usize
            );
        if !fits {
            return self.transition_to_needs_resync(key);
        }
        if let Some(PanelOutbound::Full {
            next_expected_chunk,
            chunks,
            ..
        }) = self.panels.get_mut(key)
        {
            chunks.push_back(QueuedChunk { msg, bytes });
            *next_expected_chunk = next_expected_chunk.saturating_add(1);
            self.total_frames = self.total_frames.saturating_add(1);
            self.total_bytes = self.total_bytes.saturating_add(bytes);
            self.schedule_ready_back(key.clone());
        }
        false
    }

    /// Queue a `ConversationDelta` for `key`.
    ///
    /// Returns `true` if `key` transitioned into `NeedsResync { resync_sent: false }` and the
    /// caller should attempt to flush a `ConversationResync` to the home node.
    pub(crate) fn enqueue_delta(&mut self, key: &PanelKey, msg: ConversationDelta) -> bool {
        let bytes = msg.encoded_len();
        let fits_session = self.total_frames.saturating_add(1) <= self.limits.frames
            && self.total_bytes.saturating_add(bytes) <= self.limits.bytes;

        match self.panels.get_mut(key) {
            Some(PanelOutbound::NeedsResync { .. }) => false,
            Some(PanelOutbound::Fallback(_)) => self.transition_to_needs_resync(key),
            Some(PanelOutbound::Full {
                stream_epoch,
                revision,
                chunk_count,
                next_expected_chunk,
                trailing_deltas,
                ..
            }) => {
                let expected_base = trailing_deltas.back().map_or(*revision, |d| d.msg.revision);
                if *next_expected_chunk < *chunk_count
                    || *stream_epoch != msg.stream_epoch
                    || msg.base_revision != expected_base
                    || trailing_deltas.len() >= self.limits.deltas_per_panel
                    || !fits_session
                {
                    return self.transition_to_needs_resync(key);
                }
                trailing_deltas.push_back(QueuedDelta { msg, bytes });
                self.total_frames = self.total_frames.saturating_add(1);
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                self.schedule_ready_back(key.clone());
                false
            }
            Some(PanelOutbound::Deltas(deltas)) => {
                let continuous = deltas
                    .back()
                    .is_none_or(|d| d.msg.stream_epoch == msg.stream_epoch && d.msg.revision == msg.base_revision);
                if !continuous || deltas.len() >= self.limits.deltas_per_panel || !fits_session {
                    return self.transition_to_needs_resync(key);
                }
                deltas.push_back(QueuedDelta { msg, bytes });
                self.total_frames = self.total_frames.saturating_add(1);
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                self.schedule_ready_back(key.clone());
                false
            }
            None => {
                if !fits_session || self.panels.len() >= self.limits.panels {
                    return self.transition_to_needs_resync(key);
                }
                let mut deltas = VecDeque::with_capacity(1);
                deltas.push_back(QueuedDelta { msg, bytes });
                self.total_frames = self.total_frames.saturating_add(1);
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                self.panels.insert(key.clone(), PanelOutbound::Deltas(deltas));
                self.schedule_ready_back(key.clone());
                false
            }
        }
    }

    /// Explicitly mark `key` as needing a resync (for example when forwarding a client resync
    /// to the home failed because the home control queue was full).
    pub(crate) fn mark_needs_resync(&mut self, key: &PanelKey) {
        let _ = self.transition_to_needs_resync(key);
    }

    /// Return keys currently in `NeedsResync { resync_sent: false }`.
    pub(crate) fn pending_resync_keys(&self) -> Vec<PanelKey> {
        self.panels
            .iter()
            .filter_map(|(k, v)| match v {
                PanelOutbound::NeedsResync { resync_sent: false } => Some(k.clone()),
                _ => None,
            })
            .collect()
    }

    /// Record that a `ConversationResync` was sent to the home for `key`.
    pub(crate) fn mark_resync_sent(&mut self, key: &PanelKey) {
        if let Some(PanelOutbound::NeedsResync { resync_sent }) = self.panels.get_mut(key)
            && !*resync_sent
        {
            *resync_sent = true;
            self.pending_resyncs = self.pending_resyncs.saturating_sub(1);
        }
    }

    /// Clear incomplete multi-chunk fulls for `node_id` when that home node disconnects,
    /// returning affected panel keys so their tracked revision resets to `0`.
    pub(crate) fn on_node_disconnect(&mut self, node_id: &str) -> Vec<PanelKey> {
        let incomplete: Vec<PanelKey> = self
            .panels
            .iter()
            .filter_map(|(k, v)| match v {
                PanelOutbound::Full {
                    chunk_count,
                    next_expected_chunk,
                    ..
                } if k.0 == node_id && *next_expected_chunk < *chunk_count => Some(k.clone()),
                _ => None,
            })
            .collect();
        for key in &incomplete {
            let _ = self.transition_to_needs_resync(key);
        }
        incomplete
    }

    /// Drain up to `max` frames in fair round-robin order across panels (with fallbacks
    /// scheduled ahead of data frames).
    ///
    /// Returns `(key, stream_epoch, completed_revision)` tuples for delivered frames so the caller
    /// can update the last delivered `(stream_epoch, revision)` per subscription.
    pub(crate) fn drain_outbound(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) -> Vec<(PanelKey, u64, u64)> {
        let mut delivered_revs = Vec::new();
        for _ in 0..max {
            let Some(key) = self.ready_order.pop_front() else {
                break;
            };
            self.in_ready.remove(&key);
            let Some(mut state) = self.panels.remove(&key) else {
                continue;
            };
            if let PanelOutbound::Fallback(fb) = state {
                out.push(env_of(EnvelopePayload::ConversationFallback(fb)));
                continue;
            }
            let emitted = self.pop_one_data_frame(&key, &mut state, out, &mut delivered_revs);
            if !emitted {
                if !state.is_done_after_drain() {
                    self.panels.insert(key, state);
                }
                continue;
            }
            if state.has_ready_frame() {
                self.panels.insert(key.clone(), state);
                self.schedule_ready_back(key);
            } else if !state.is_done_after_drain() {
                self.panels.insert(key, state);
            }
        }
        delivered_revs
    }

    fn pop_one_data_frame(
        &mut self,
        key: &PanelKey,
        state: &mut PanelOutbound,
        out: &mut Vec<SyncEnvelope>,
        delivered_revs: &mut Vec<(PanelKey, u64, u64)>,
    ) -> bool {
        match state {
            PanelOutbound::Fallback(_) | PanelOutbound::NeedsResync { .. } => false,
            PanelOutbound::Full {
                chunks,
                trailing_deltas,
                ..
            } => {
                if let Some(chunk) = chunks.pop_front() {
                    self.total_frames = self.total_frames.saturating_sub(1);
                    self.total_bytes = self.total_bytes.saturating_sub(chunk.bytes);
                    if chunk.msg.chunk_index + 1 == chunk.msg.chunk_count {
                        delivered_revs.push((key.clone(), chunk.msg.stream_epoch, chunk.msg.revision));
                    }
                    out.push(env_of(EnvelopePayload::ConversationFull(chunk.msg)));
                    true
                } else if let Some(delta) = trailing_deltas.pop_front() {
                    self.total_frames = self.total_frames.saturating_sub(1);
                    self.total_bytes = self.total_bytes.saturating_sub(delta.bytes);
                    delivered_revs.push((key.clone(), delta.msg.stream_epoch, delta.msg.revision));
                    out.push(env_of(EnvelopePayload::ConversationDelta(delta.msg)));
                    true
                } else {
                    false
                }
            }
            PanelOutbound::Deltas(deltas) => {
                if let Some(delta) = deltas.pop_front() {
                    self.total_frames = self.total_frames.saturating_sub(1);
                    self.total_bytes = self.total_bytes.saturating_sub(delta.bytes);
                    delivered_revs.push((key.clone(), delta.msg.stream_epoch, delta.msg.revision));
                    out.push(env_of(EnvelopePayload::ConversationDelta(delta.msg)));
                    true
                } else {
                    false
                }
            }
        }
    }

    fn transition_to_needs_resync(&mut self, key: &PanelKey) -> bool {
        if let Some(prev) = self.panels.remove(key) {
            self.subtract_state(&prev);
        }
        self.remove_from_ready(key);
        if self.panels.len() < self.limits.panels {
            self.panels
                .insert(key.clone(), PanelOutbound::NeedsResync { resync_sent: false });
            self.pending_resyncs = self.pending_resyncs.saturating_add(1);
            true
        } else {
            false
        }
    }

    fn subtract_state(&mut self, state: &PanelOutbound) {
        let (frames, bytes) = state.usage();
        self.total_frames = self.total_frames.saturating_sub(frames);
        self.total_bytes = self.total_bytes.saturating_sub(bytes);
        if matches!(state, PanelOutbound::NeedsResync { resync_sent: false }) {
            self.pending_resyncs = self.pending_resyncs.saturating_sub(1);
        }
    }

    fn schedule_ready_front(&mut self, key: PanelKey) {
        if self.in_ready.insert(key.clone()) {
            self.ready_order.push_front(key);
        } else {
            self.ready_order.retain(|k| k != &key);
            self.ready_order.push_front(key);
        }
    }

    fn schedule_ready_back(&mut self, key: PanelKey) {
        if self.in_ready.insert(key.clone()) {
            self.ready_order.push_back(key);
        }
    }

    fn remove_from_ready(&mut self, key: &PanelKey) {
        if self.in_ready.remove(key) {
            self.ready_order.retain(|k| k != key);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use horizon_sync_protocol::{
        ConversationBlock, ConversationBlockKind, ConversationDelta, ConversationFallback, ConversationFallbackReason,
        ConversationFull, ConversationInline, ConversationNode, ConversationNodeKind, EnvelopePayload,
    };

    use super::*;

    fn mk_key(panel: &str) -> PanelKey {
        ("node-1".into(), panel.into())
    }

    fn mk_full(panel: &str, rev: u64, text: &str) -> ConversationFull {
        ConversationFull {
            node_id: "node-1".into(),
            panel_id: panel.into(),
            subscriber_id: 0,
            revision: rev,
            chunk_index: 0,
            chunk_count: 1,
            has_conversation_form: true,
            blocks: vec![ConversationBlock {
                id: 1,
                kind: ConversationBlockKind::Agent as i32,
                nodes: vec![ConversationNode {
                    kind: ConversationNodeKind::Paragraph as i32,
                    inlines: vec![ConversationInline {
                        text: text.into(),
                        style_bits: 0,
                        link: None,
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            status: None,
            stream_epoch: 1,
            agent_sent_files: Vec::new(),
            ..Default::default()
        }
    }

    fn mk_delta(panel: &str, base: u64, rev: u64) -> ConversationDelta {
        ConversationDelta {
            node_id: "node-1".into(),
            panel_id: panel.into(),
            subscriber_id: 0,
            base_revision: base,
            revision: rev,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 1,
            agent_sent_files: None,
            ..Default::default()
        }
    }

    fn mk_fallback(panel: &str, reason: ConversationFallbackReason) -> ConversationFallback {
        ConversationFallback {
            node_id: "node-1".into(),
            panel_id: panel.into(),
            subscriber_id: 0,
            reason: reason as i32,
            stream_epoch: 0,
            approval_open: false,
        }
    }

    #[test]
    fn noisy_panel_overflow_preserves_idle_panel_delta_and_panel_closed() {
        let mut q = ConversationOutboundQueue::default();
        let key_a = mk_key("panel-a");
        let key_b = mk_key("panel-b");
        let key_c = mk_key("panel-c");

        q.enqueue_fallback(
            key_a.clone(),
            mk_fallback("panel-a", ConversationFallbackReason::PanelClosed),
            true,
        );
        assert!(!q.enqueue_delta(&key_c, mk_delta("panel-c", 1, 2)));

        let mut resync_triggers = 0usize;
        for rev in 1..=60u64 {
            if q.enqueue_delta(&key_b, mk_delta("panel-b", rev, rev + 1)) {
                resync_triggers += 1;
                q.mark_resync_sent(&key_b);
            }
        }
        assert_eq!(resync_triggers, 1, "noisy panel must trigger exactly one resync");
        assert!(q.is_needs_resync(&key_b));
        assert!(q.total_frames() <= MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION);
        assert!(q.total_bytes() <= MAX_CONVERSATION_OUTBOUND_BYTES_PER_SESSION);

        let mut out = Vec::new();
        q.drain_outbound(64, &mut out);
        assert!(out.iter().any(|e| matches!(
            &e.payload,
            Some(EnvelopePayload::ConversationFallback(f))
                if f.panel_id == "panel-a" && f.reason == ConversationFallbackReason::PanelClosed as i32
        )));
        assert!(out.iter().any(|e| matches!(
            &e.payload,
            Some(EnvelopePayload::ConversationDelta(d))
                if d.panel_id == "panel-c" && d.base_revision == 1 && d.revision == 2
        )));
    }

    #[test]
    fn full_replaces_older_full_and_deltas_and_fallback_replaces_everything() {
        let mut q = ConversationOutboundQueue::default();
        let key = mk_key("panel-1");

        assert!(!q.enqueue_full(&key, mk_full("panel-1", 1, "first")));
        assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 1, 2)));
        assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 2, 3)));
        assert_eq!(q.total_frames(), 3);

        // Newer full replaces older full + deltas.
        assert!(!q.enqueue_full(&key, mk_full("panel-1", 10, "tenth")));
        assert_eq!(q.total_frames(), 1);

        // Fallback replaces the full and frees its frames/bytes.
        q.enqueue_fallback(
            key.clone(),
            mk_fallback("panel-1", ConversationFallbackReason::AlternateScreen),
            true,
        );
        assert_eq!(q.total_frames(), 0);
        assert_eq!(q.total_bytes(), 0);

        let mut out = Vec::new();
        q.drain_outbound(8, &mut out);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0].payload,
            Some(EnvelopePayload::ConversationFallback(f))
                if f.reason == ConversationFallbackReason::AlternateScreen as i32
        ));
    }

    #[test]
    fn outbound_never_compares_revisions_across_stream_epochs() {
        let mut q = ConversationOutboundQueue::default();
        let key = mk_key("panel-1");

        let mut full_e1 = mk_full("panel-1", 5, "epoch 1");
        full_e1.stream_epoch = 100;
        assert!(!q.enqueue_full(&key, full_e1));

        // Delta with matching base_revision (5) but DIFFERENT stream_epoch (200) must trigger NeedsResync.
        let mut cross_epoch_delta = mk_delta("panel-1", 5, 6);
        cross_epoch_delta.stream_epoch = 200;
        assert!(q.enqueue_delta(&key, cross_epoch_delta));
        assert!(q.is_needs_resync(&key));

        // Fresh full of epoch 200 clears NeedsResync and starts a new chain.
        let mut full_e2 = mk_full("panel-1", 1, "epoch 2");
        full_e2.stream_epoch = 200;
        assert!(!q.enqueue_full(&key, full_e2));
        assert!(!q.is_needs_resync(&key));

        // Multi-chunk continuation with mismatched stream_epoch must also trigger NeedsResync.
        let mut c0 = mk_full("panel-1", 2, "chunk 0");
        c0.stream_epoch = 300;
        c0.chunk_count = 2;
        c0.chunk_index = 0;
        assert!(!q.enqueue_full(&key, c0));

        let mut c1_wrong_epoch = mk_full("panel-1", 2, "chunk 1");
        c1_wrong_epoch.stream_epoch = 301;
        c1_wrong_epoch.chunk_count = 2;
        c1_wrong_epoch.chunk_index = 1;
        assert!(q.enqueue_full(&key, c1_wrong_epoch));
        assert!(q.is_needs_resync(&key));
    }

    /// Deterministic PRNG (xorshift64*) for reproducible property tests.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn gen_range(&mut self, upper: usize) -> usize {
            usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PanelModel {
        Doc(u64),
        Fallback(i32),
        Closed,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ReceiverModel {
        Empty,
        Doc(u64),
        Fallback(i32),
        Closed,
        GapDetected,
    }

    fn apply_drained_frames(out: Vec<SyncEnvelope>, receiver: &mut HashMap<PanelKey, ReceiverModel>) {
        for env in out {
            match env.payload {
                Some(EnvelopePayload::ConversationFull(f)) => {
                    receiver.insert((f.node_id, f.panel_id), ReceiverModel::Doc(f.revision));
                }
                Some(EnvelopePayload::ConversationDelta(d)) => {
                    let k = (d.node_id, d.panel_id);
                    let next = match receiver.get(&k).copied() {
                        Some(ReceiverModel::Doc(r)) if r == d.base_revision => ReceiverModel::Doc(d.revision),
                        _ => ReceiverModel::GapDetected,
                    };
                    receiver.insert(k, next);
                }
                Some(EnvelopePayload::ConversationFallback(fb)) => {
                    let k = (fb.node_id, fb.panel_id);
                    let next = if fb.reason == ConversationFallbackReason::PanelClosed as i32 {
                        ReceiverModel::Closed
                    } else {
                        ReceiverModel::Fallback(fb.reason)
                    };
                    receiver.insert(k, next);
                }
                _ => {}
            }
        }
    }

    fn flush_resyncs_to_home(
        q: &mut ConversationOutboundQueue,
        subscribed: &HashSet<PanelKey>,
        pending: &mut Vec<PanelKey>,
    ) {
        if !q.has_resync_headroom() {
            return;
        }
        for k in q.pending_resync_keys() {
            if subscribed.contains(&k) {
                q.mark_resync_sent(&k);
                pending.push(k);
            }
        }
    }

    fn answer_home_resync(
        q: &mut ConversationOutboundQueue,
        home: &HashMap<PanelKey, PanelModel>,
        subscribed: &HashSet<PanelKey>,
        rk: &PanelKey,
    ) {
        if !subscribed.contains(rk) {
            return;
        }
        match home.get(rk).copied() {
            Some(PanelModel::Doc(revision)) => {
                let _ = q.enqueue_full(rk, mk_full(&rk.1, revision, "resync"));
            }
            Some(PanelModel::Fallback(reason)) => {
                let r = ConversationFallbackReason::try_from(reason).unwrap_or(ConversationFallbackReason::Unavailable);
                q.enqueue_fallback(rk.clone(), mk_fallback(&rk.1, r), true);
            }
            _ => {}
        }
    }

    fn assert_final_invariant(
        seed: u64,
        q: &ConversationOutboundQueue,
        panel_names: &[String],
        home: &HashMap<PanelKey, PanelModel>,
        receiver: &HashMap<PanelKey, ReceiverModel>,
    ) {
        for name in panel_names {
            let k = mk_key(name);
            let h = home.get(&k).copied().expect("home state");
            let r = receiver.get(&k).copied().expect("receiver state");
            assert_ne!(r, ReceiverModel::GapDetected, "seed {seed}, panel {name}: silent gap");
            let matches = match (h, r) {
                (PanelModel::Doc(hr), ReceiverModel::Doc(rr)) => hr == rr,
                (PanelModel::Fallback(hf), ReceiverModel::Fallback(rf)) => hf == rf,
                (PanelModel::Closed, ReceiverModel::Closed) => true,
                _ => q.is_needs_resync(&k),
            };
            assert!(
                matches,
                "seed {seed}, panel {name}: home={h:?}, recv={r:?}, needs_resync={}",
                q.is_needs_resync(&k)
            );
        }
    }

    fn run_property_seed(seed: u64) {
        const MAX_DELTAS: usize = 4;
        const MAX_FRAMES: usize = 10;
        const MAX_BYTES: usize = 2_048;
        const MAX_PANELS: usize = 16;

        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut q = ConversationOutboundQueue::with_limits(MAX_DELTAS, MAX_FRAMES, MAX_BYTES, MAX_PANELS);
        let panel_names: Vec<String> = (0..6).map(|i| format!("panel-{i}")).collect();

        let mut home: HashMap<PanelKey, PanelModel> = HashMap::new();
        let mut receiver: HashMap<PanelKey, ReceiverModel> = HashMap::new();
        let mut subscribed: HashSet<PanelKey> = HashSet::new();
        let mut home_pending_resyncs: Vec<PanelKey> = Vec::new();
        let mut next_rev: HashMap<PanelKey, u64> = HashMap::new();

        for name in &panel_names {
            let k = mk_key(name);
            subscribed.insert(k.clone());
            next_rev.insert(k.clone(), 1);
            home.insert(k.clone(), PanelModel::Doc(1));
            let _ = q.enqueue_full(&k, mk_full(name, 1, "init"));
            receiver.insert(k, ReceiverModel::Empty);
        }

        for _step in 0..200 {
            assert!(q.total_frames() <= MAX_FRAMES, "seed {seed}: frame bound exceeded");
            assert!(q.total_bytes() <= MAX_BYTES, "seed {seed}: byte bound exceeded");
            assert!(q.panel_count() <= MAX_PANELS, "seed {seed}: panel bound exceeded");

            let action = rng.gen_range(10);
            let name = &panel_names[rng.gen_range(panel_names.len())];
            let k = mk_key(name);
            match action {
                0..=4 if subscribed.contains(&k) => {
                    if let Some(PanelModel::Doc(cur)) = home.get(&k).copied() {
                        let next = cur + 1;
                        home.insert(k.clone(), PanelModel::Doc(next));
                        next_rev.insert(k.clone(), next);
                        if q.enqueue_delta(&k, mk_delta(name, cur, next)) {
                            flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
                        }
                    }
                }
                5 if subscribed.contains(&k) => {
                    let revision = next_rev.get(&k).copied().unwrap_or(0) + 1;
                    next_rev.insert(k.clone(), revision);
                    home.insert(k.clone(), PanelModel::Doc(revision));
                    let _ = q.enqueue_full(&k, mk_full(name, revision, "full"));
                }
                6 if subscribed.contains(&k) => {
                    let reason = ConversationFallbackReason::AlternateScreen;
                    home.insert(k.clone(), PanelModel::Fallback(reason as i32));
                    q.enqueue_fallback(k.clone(), mk_fallback(name, reason), true);
                }
                7 if subscribed.contains(&k) => {
                    subscribed.remove(&k);
                    home.insert(k.clone(), PanelModel::Closed);
                    q.enqueue_fallback(
                        k.clone(),
                        mk_fallback(name, ConversationFallbackReason::PanelClosed),
                        true,
                    );
                }
                8 => {
                    let mut out = Vec::new();
                    q.drain_outbound(1 + rng.gen_range(4), &mut out);
                    apply_drained_frames(out, &mut receiver);
                    flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
                }
                _ => {
                    if let Some(rk) = home_pending_resyncs.pop() {
                        answer_home_resync(&mut q, &home, &subscribed, &rk);
                    }
                }
            }
        }

        for _round in 0..32 {
            let mut out = Vec::new();
            q.drain_outbound(64, &mut out);
            apply_drained_frames(out, &mut receiver);
            flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
            let to_answer = std::mem::take(&mut home_pending_resyncs);
            if to_answer.is_empty() && !q.has_outbound() {
                break;
            }
            for rk in to_answer {
                answer_home_resync(&mut q, &home, &subscribed, &rk);
            }
        }

        assert!(q.total_frames() <= MAX_FRAMES);
        assert!(q.total_bytes() <= MAX_BYTES);
        assert!(q.panel_count() <= MAX_PANELS);
        assert_final_invariant(seed, &q, &panel_names, &home, &receiver);
    }

    #[test]
    fn property_random_interleavings_never_lose_state_silently_and_respect_bounds() {
        for seed in 1..=24u64 {
            run_property_seed(seed);
        }
    }

    fn mk_chunk(panel: &str, epoch: u64, rev: u64, idx: u32, count: u32, text: &str) -> ConversationFull {
        let mut msg = mk_full(panel, rev, text);
        msg.stream_epoch = epoch;
        msg.chunk_index = idx;
        msg.chunk_count = count;
        msg
    }

    #[test]
    fn full_restart_never_delivers_old_assembly_chunk_after_new_chunk_zero() {
        let key = mk_key("panel-1");

        // 1. Queued old chunks (c0, c1) are dropped when chunk 0 of a new assembly arrives
        //    (same (epoch, rev), lower rev, higher rev, or new epoch).
        for &(new_ep, new_rev, label) in &[
            (100u64, 4u64, "same"),
            (100, 3, "lower"),
            (100, 5, "higher"),
            (200, 1, "new-epoch"),
        ] {
            let mut q = ConversationOutboundQueue::default();
            assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
            assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "old-c1")));
            assert_eq!(q.total_frames(), 2);

            assert!(!q.enqueue_full(&key, mk_chunk("panel-1", new_ep, new_rev, 0, 3, label)));
            assert_eq!(q.total_frames(), 1, "{label}: old queued chunks must be dropped");

            let mut out = Vec::new();
            q.drain_outbound(8, &mut out);
            assert_eq!(out.len(), 1, "{label}: only new chunk 0 may be delivered");
            assert!(matches!(
                &out[0].payload,
                Some(EnvelopePayload::ConversationFull(f))
                    if f.stream_epoch == new_ep && f.revision == new_rev && f.chunk_index == 0
            ));
        }

        // 2. Old chunk 0 already drained, new chunk 0 arrives, then late old chunk 1 arrives:
        //    hub must never deliver old chunk 1 after new chunk 0.
        let mut q = ConversationOutboundQueue::default();
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
        let mut out = Vec::new();
        q.drain_outbound(1, &mut out);
        assert_eq!(out.len(), 1);

        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 5, 0, 3, "new-c0")));
        assert!(
            q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "late-old-c1")),
            "late old chunk 1 must trigger NeedsResync instead of being queued after new chunk 0"
        );
        assert!(q.is_needs_resync(&key));
        out.clear();
        q.drain_outbound(8, &mut out);
        assert!(out.is_empty(), "old chunk 1 must never be delivered after new chunk 0");

        // 3. Old chunk 0 drained, single-chunk new full drained, then late old chunk 1 arrives.
        let mut q = ConversationOutboundQueue::default();
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
        out.clear();
        q.drain_outbound(1, &mut out);
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 5, 0, 1, "new-single")));
        out.clear();
        q.drain_outbound(1, &mut out);
        assert_eq!(out.len(), 1);
        assert!(q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "late-old-c1")));
        assert!(q.is_needs_resync(&key));
        out.clear();
        q.drain_outbound(8, &mut out);
        assert!(out.is_empty());
    }
}
