use std::collections::{HashMap, HashSet, VecDeque};

use horizon_sync_protocol::{
    ConversationDelta, ConversationFallback, ConversationFull, EnvelopePayload, MAX_CONVERSATION_FULL_BYTES,
    MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, SyncEnvelope, join_conversation_deltas,
};
use prost::Message as _;

pub(crate) type PanelKey = (String, String);

/// Maximum queued deltas buffered per `(receiver session, panel)`. The hub joins each later delta
/// with the last one that waits.
///
/// Keeping this well below [`MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION`] prevents one
/// noisy panel from filling the session queue or starving other panels.
pub(crate) const MAX_CONVERSATION_DELTAS_PER_PANEL: usize = 8;

/// Maximum queued conversation data frames (`ConversationFull` chunks and `ConversationDelta`)
/// across all panels of one away session: room for 32 documents in the smallest chunks. The
/// byte limit below bounds the memory.
pub(crate) const MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION: usize =
    MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION * MAX_CONVERSATION_FULL_CHUNKS as usize;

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

impl QueuedDelta {
    fn new(msg: ConversationDelta) -> Self {
        let bytes = msg.encoded_len();
        Self { msg, bytes }
    }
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
        /// Later changes were dropped. The hub asks for a new document after the last chunk.
        resync_after: bool,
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
/// - A delta without room is joined with the last waiting delta of its panel. A waiting delta has
///   not begun to go out, so the receiver gets one delta with the same result.
/// - Deltas or full chunks are dropped only for the overflowing panel itself, and only by
///   transitioning that panel to `NeedsResync`, never silently and never by evicting another
///   panel. That occurs when a delta does not continue the chain of its panel, when the joined
///   delta is too large for one message, or when the session has no room for it.
/// - A complete document that began to go out goes out to its end. Changes that do not fit
///   after it move the panel to `NeedsResync` when the last chunk is gone, not before.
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
                resync_after: false,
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
        let limits = self.limits;
        let totals = (&mut self.total_frames, &mut self.total_bytes);
        match self.panels.get_mut(key) {
            Some(PanelOutbound::NeedsResync { .. }) => false,
            Some(PanelOutbound::Fallback(_)) => self.transition_to_needs_resync(key),
            Some(PanelOutbound::Full {
                stream_epoch,
                revision,
                chunk_count,
                next_expected_chunk,
                trailing_deltas,
                resync_after,
                ..
            }) => {
                if *resync_after {
                    return false;
                }
                let expected_base = trailing_deltas.back().map_or(*revision, |d| d.msg.revision);
                if *next_expected_chunk < *chunk_count
                    || *stream_epoch != msg.stream_epoch
                    || msg.base_revision != expected_base
                    || !push_or_join(trailing_deltas, msg, limits, totals)
                {
                    return self.resync_after_begun_full(key);
                }
                self.schedule_ready_back(key.clone());
                false
            }
            Some(PanelOutbound::Deltas(deltas)) => {
                let continuous = deltas
                    .back()
                    .is_none_or(|d| d.msg.stream_epoch == msg.stream_epoch && d.msg.revision == msg.base_revision);
                if !continuous || !push_or_join(deltas, msg, limits, totals) {
                    return self.transition_to_needs_resync(key);
                }
                self.schedule_ready_back(key.clone());
                false
            }
            None => {
                let mut deltas = VecDeque::with_capacity(1);
                if self.panels.len() >= limits.panels || !push_or_join(&mut deltas, msg, limits, totals) {
                    return self.transition_to_needs_resync(key);
                }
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
            } else if matches!(state, PanelOutbound::Full { resync_after: true, .. }) {
                let _ = self.transition_to_needs_resync(&key);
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

    /// A change for the document of `key` is lost. A slow receiver needs more time for a large
    /// document than a busy home needs for the next loss, so a document that began is completed
    /// first. If it was dropped instead, that receiver would never get a complete one.
    fn resync_after_begun_full(&mut self, key: &PanelKey) -> bool {
        if let Some(PanelOutbound::Full {
            chunk_count,
            next_expected_chunk,
            chunks,
            trailing_deltas,
            resync_after,
            ..
        }) = self.panels.get_mut(key)
            && *next_expected_chunk >= *chunk_count
            && !chunks.is_empty()
            && chunks.len() < *chunk_count as usize
        {
            *resync_after = true;
            let dropped = std::mem::take(trailing_deltas);
            self.total_frames = self.total_frames.saturating_sub(dropped.len());
            self.total_bytes = self
                .total_bytes
                .saturating_sub(dropped.iter().map(|delta| delta.bytes).sum());
            return false;
        }
        self.transition_to_needs_resync(key)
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

/// Puts `msg` after the `waiting` deltas that it continues. Without room it is joined with the last
/// one. `totals` are the frames and bytes of the session.
///
/// Returns `false` when there is no room for a joined delta either. The last waiting delta can be
/// gone then, so the caller must ask for a complete document.
fn push_or_join(
    waiting: &mut VecDeque<QueuedDelta>,
    msg: ConversationDelta,
    limits: OutboundLimits,
    (frames, bytes): (&mut usize, &mut usize),
) -> bool {
    let mut next = QueuedDelta::new(msg);
    if waiting.len() >= limits.deltas_per_panel
        || *frames >= limits.frames
        || bytes.saturating_add(next.bytes) > limits.bytes
    {
        let Some(last) = waiting.pop_back() else {
            return false;
        };
        *frames = frames.saturating_sub(1);
        *bytes = bytes.saturating_sub(last.bytes);
        let Some(joined) = join_conversation_deltas(last.msg, next.msg) else {
            return false;
        };
        next = QueuedDelta::new(joined);
        if bytes.saturating_add(next.bytes) > limits.bytes {
            return false;
        }
    }
    *frames = frames.saturating_add(1);
    *bytes = bytes.saturating_add(next.bytes);
    waiting.push_back(next);
    true
}

#[cfg(test)]
mod tests;
