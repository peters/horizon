//! Away-side streaming client engine for `conversation-files-v1`.
//!
//! Enforces strict client-side validation of every inbound chunk, consumer-driven
//! stop-and-wait acknowledgement (at most two chunks in memory at a time), a bounded
//! queue of 8 waiting requests behind 1 active transfer, and injected-clock idle (45 s)
//! and total (30 min) timeouts. Performs zero file I/O.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunk, ConversationFileChunkAck, ConversationFileOutcome,
    ConversationFileRequest, EnvelopePayload, MAX_CONVERSATION_FILE_BYTES, MAX_CONVERSATION_FILE_CHUNK_BYTES,
    MAX_CONVERSATION_FILE_CHUNKS, MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES,
};
use thiserror::Error;

/// Maximum waiting requests queued behind the single active conversation file transfer.
pub const CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY: usize = 8;

/// Maximum idle duration without progress before the away client cancels a transfer (45 s).
pub const CONVERSATION_FILE_CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(45);

/// Maximum total duration of one conversation file transfer on the away client (30 min).
pub const CONVERSATION_FILE_CLIENT_TOTAL_TIMEOUT: Duration = Duration::from_mins(30);

/// Callback used to wake the subscriber I/O thread after consumer ack or cancel.
pub type ConversationFileWake = Arc<dyn Fn() + Send + Sync>;

/// Document-addressed request for one agent-sent file over `conversation-files-v1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationFileFetchRequest {
    pub node_id: String,
    pub panel_id: String,
    pub stream_epoch: u64,
    pub revision: u64,
    pub block_id: u64,
    pub embed_index: u32,
    pub max_bytes: u64,
}

/// Typed failure returned when a conversation sent-file transfer cannot start or complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ConversationFileFetchError {
    #[error("conversation file transfer is not supported on this connection")]
    Unsupported,
    #[error("device role does not allow conversation file transfer")]
    RoleDenied,
    #[error("sync subscriber is offline")]
    Offline,
    #[error("conversation file transfer queue is full")]
    Busy,
    #[error("conversation file transfer was not allowed")]
    NotAllowed,
    #[error("conversation file was not found")]
    NotFound,
    #[error("embed is not an agent-sent file")]
    NotASentFile,
    #[error("home refused the conversation file")]
    Refused,
    #[error("conversation file is too large ({total_size} bytes)")]
    TooLarge { total_size: u64 },
    #[error("conversation file transfer is unavailable")]
    Unavailable,
    #[error("conversation file transfer was rate limited")]
    RateLimited,
    #[error("conversation file transfer timed out")]
    TimedOut,
    #[error("conversation file transfer disconnected")]
    Disconnected,
    #[error("conversation file transfer protocol error")]
    Protocol,
    #[error("conversation file transfer was cancelled")]
    Cancelled,
}

/// Ordered stream event delivered by [`ConversationFileFetchHandle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationFileEvent {
    Started { total_size: u64 },
    Chunk(Vec<u8>),
    Finished,
    Failed(ConversationFileFetchError),
}

enum QueuedEvent {
    Started { total_size: u64 },
    Chunk { seq: u32, data: Vec<u8>, needs_ack: bool },
    Finished,
    Failed(ConversationFileFetchError),
}

#[derive(Default)]
struct FetchProgress {
    received: AtomicU64,
    total: AtomicU64,
}

#[derive(Default)]
struct ChannelState {
    events: VecDeque<QueuedEvent>,
    pending_ack_seq: Option<u32>,
    cancelled: bool,
    closed: bool,
}

struct TransferChannel {
    state: Mutex<ChannelState>,
    condvar: Condvar,
    wake_io: Option<ConversationFileWake>,
}

impl TransferChannel {
    fn new(wake_io: Option<ConversationFileWake>) -> Self {
        Self {
            state: Mutex::new(ChannelState::default()),
            condvar: Condvar::new(),
            wake_io,
        }
    }

    fn wake(&self) {
        if let Some(wake) = &self.wake_io {
            wake();
        }
    }

    fn push_event(&self, event: QueuedEvent, close: bool) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.closed {
            return;
        }
        st.events.push_back(event);
        if close {
            st.closed = true;
        }
        self.condvar.notify_all();
    }

    fn fail(&self, err: ConversationFileFetchError) {
        let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if st.closed {
            return;
        }
        st.events.clear();
        st.events.push_back(QueuedEvent::Failed(err));
        st.closed = true;
        self.condvar.notify_all();
    }

    fn cancel(&self) {
        let should_wake = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let was_cancelled = st.cancelled;
            st.cancelled = true;
            if !st.closed {
                st.events.clear();
                st.events
                    .push_back(QueuedEvent::Failed(ConversationFileFetchError::Cancelled));
                st.closed = true;
                self.condvar.notify_all();
            }
            !was_cancelled
        };
        if should_wake {
            self.wake();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).cancelled
    }

    fn has_pending_action(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        st.cancelled || st.pending_ack_seq.is_some()
    }

    fn take_pending_ack(&self) -> Option<u32> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending_ack_seq
            .take()
    }

    fn pop_event_locked(st: &mut ChannelState) -> Option<(ConversationFileEvent, bool)> {
        let queued = st.events.pop_front()?;
        let (event, wake_for_ack) = match queued {
            QueuedEvent::Started { total_size } => (ConversationFileEvent::Started { total_size }, false),
            QueuedEvent::Chunk { seq, data, needs_ack } => {
                if needs_ack && !st.cancelled {
                    st.pending_ack_seq = Some(seq);
                    (ConversationFileEvent::Chunk(data), true)
                } else {
                    (ConversationFileEvent::Chunk(data), false)
                }
            }
            QueuedEvent::Finished => (ConversationFileEvent::Finished, false),
            QueuedEvent::Failed(err) => (ConversationFileEvent::Failed(err), false),
        };
        Some((event, wake_for_ack))
    }

    fn try_recv(&self) -> Option<ConversationFileEvent> {
        let (event, wake_for_ack) = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            Self::pop_event_locked(&mut st)?
        };
        if wake_for_ack {
            self.wake();
        }
        Some(event)
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<ConversationFileEvent> {
        let deadline = Instant::now() + timeout;
        let (event, wake_for_ack) = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(item) = Self::pop_event_locked(&mut st) {
                    break item;
                }
                if st.closed {
                    return None;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return None;
                }
                let (next_st, wait_res) = self
                    .condvar
                    .wait_timeout(st, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                st = next_st;
                if wait_res.timed_out() && st.events.is_empty() {
                    return None;
                }
            }
        };
        if wake_for_ack {
            self.wake();
        }
        Some(event)
    }
}

/// Consumer handle for one conversation sent-file transfer.
///
/// Dropping this handle cancels the transfer and sends `ConversationFileCancel` if it is active
/// on the wire. `try_recv`, `progress`, `cancel`, and `Drop` never block; call `recv_timeout`
/// only on a worker or test thread, never on the UI thread.
pub struct ConversationFileFetchHandle {
    request_id: u64,
    progress: Arc<FetchProgress>,
    channel: Arc<TransferChannel>,
}

impl ConversationFileFetchHandle {
    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Bytes received so far and declared total size (`(0, 0)` before `Started`).
    #[must_use]
    pub fn progress(&self) -> (u64, u64) {
        (
            self.progress.received.load(Ordering::Acquire),
            self.progress.total.load(Ordering::Acquire),
        )
    }

    /// Non-blocking poll for the next stream event. Taking a non-final `Chunk` releases its ack.
    #[must_use]
    pub fn try_recv(&self) -> Option<ConversationFileEvent> {
        self.channel.try_recv()
    }

    /// Wait up to `timeout` for the next stream event. Never call on the UI thread.
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<ConversationFileEvent> {
        self.channel.recv_timeout(timeout)
    }

    /// Cancel the transfer without blocking. Sends `ConversationFileCancel` if active on the wire.
    pub fn cancel(&self) {
        self.channel.cancel();
    }
}

impl Drop for ConversationFileFetchHandle {
    fn drop(&mut self) {
        self.channel.cancel();
    }
}

struct QueuedTransfer {
    request_id: u64,
    req: ConversationFileFetchRequest,
    progress: Arc<FetchProgress>,
    channel: Arc<TransferChannel>,
}

struct ActiveTransfer {
    request_id: u64,
    node_id: String,
    panel_id: String,
    effective_max_bytes: u64,
    expected_seq: u32,
    awaiting_consumer_ack: Option<u32>,
    bytes_received: u64,
    declared_total_size: Option<u64>,
    started_at: Instant,
    last_activity: Instant,
    progress: Arc<FetchProgress>,
    channel: Arc<TransferChannel>,
}

/// Pure state machine for the away-side `conversation-files-v1` client engine.
pub(crate) struct ConversationFileClientState {
    next_request_id: u64,
    active: Option<ActiveTransfer>,
    queue: VecDeque<QueuedTransfer>,
    pending_wire_cancels: VecDeque<ConversationFileCancel>,
    idle_timeout: Duration,
    total_timeout: Duration,
}

impl Default for ConversationFileClientState {
    fn default() -> Self {
        Self::with_timeouts(
            CONVERSATION_FILE_CLIENT_IDLE_TIMEOUT,
            CONVERSATION_FILE_CLIENT_TOTAL_TIMEOUT,
        )
    }
}

impl ConversationFileClientState {
    pub(crate) fn with_timeouts(idle_timeout: Duration, total_timeout: Duration) -> Self {
        Self {
            next_request_id: 1,
            active: None,
            queue: VecDeque::new(),
            pending_wire_cancels: VecDeque::new(),
            idle_timeout,
            total_timeout,
        }
    }

    fn alloc_request_id(&mut self) -> u64 {
        let id = self.next_request_id.max(1);
        self.next_request_id = id.wrapping_add(1).max(1);
        id
    }

    fn prune_cancelled_queue(&mut self) {
        self.queue.retain(|q| !q.channel.is_cancelled());
    }

    /// Enqueue a new request behind any active transfer (queue capacity 8).
    pub(crate) fn enqueue(
        &mut self,
        req: ConversationFileFetchRequest,
        wake_io: Option<ConversationFileWake>,
    ) -> Result<ConversationFileFetchHandle, ConversationFileFetchError> {
        self.prune_cancelled_queue();
        if self.active.is_some() && self.queue.len() >= CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY {
            return Err(ConversationFileFetchError::Busy);
        }
        if self.active.is_none() && self.queue.len() > CONVERSATION_FILE_CLIENT_QUEUE_CAPACITY {
            return Err(ConversationFileFetchError::Busy);
        }
        let request_id = self.alloc_request_id();
        let progress = Arc::new(FetchProgress::default());
        let channel = Arc::new(TransferChannel::new(wake_io));
        self.queue.push_back(QueuedTransfer {
            request_id,
            req,
            progress: Arc::clone(&progress),
            channel: Arc::clone(&channel),
        });
        Ok(ConversationFileFetchHandle {
            request_id,
            progress,
            channel,
        })
    }

    pub(crate) fn has_pending_outbound(&self, now: Instant) -> bool {
        if !self.pending_wire_cancels.is_empty() {
            return true;
        }
        if let Some(active) = &self.active {
            if active.channel.has_pending_action() {
                return true;
            }
            if now.saturating_duration_since(active.last_activity) >= self.idle_timeout
                || now.saturating_duration_since(active.started_at) >= self.total_timeout
            {
                return true;
            }
            false
        } else {
            !self.queue.is_empty()
        }
    }

    pub(crate) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        let active = self.active.as_ref()?;
        let idle_at = active.last_activity + self.idle_timeout;
        let total_at = active.started_at + self.total_timeout;
        let deadline = idle_at.min(total_at);
        Some(deadline.saturating_duration_since(now))
    }

    /// Sweep timeouts, process consumer cancels and acks, promote the next queued request,
    /// and return all outbound wire frames to send.
    pub(crate) fn take_outbound(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        let mut out = Vec::new();

        // 1. Check active transfer for cancel, timeout, or consumer-released ack.
        if let Some(active) = self.active.as_mut() {
            if active.channel.is_cancelled() {
                let cancelled = self.active.take();
                if let Some(a) = cancelled {
                    self.pending_wire_cancels.push_back(ConversationFileCancel {
                        node_id: a.node_id,
                        panel_id: a.panel_id,
                        request_id: a.request_id,
                        subscriber_id: 0,
                    });
                }
            } else if now.saturating_duration_since(active.last_activity) >= self.idle_timeout
                || now.saturating_duration_since(active.started_at) >= self.total_timeout
            {
                let expired = self.active.take();
                if let Some(a) = expired {
                    a.channel.fail(ConversationFileFetchError::TimedOut);
                    self.pending_wire_cancels.push_back(ConversationFileCancel {
                        node_id: a.node_id,
                        panel_id: a.panel_id,
                        request_id: a.request_id,
                        subscriber_id: 0,
                    });
                }
            } else if let Some(ack_seq) = active.channel.take_pending_ack()
                && active.awaiting_consumer_ack == Some(ack_seq)
            {
                active.awaiting_consumer_ack = None;
                active.expected_seq = active.expected_seq.saturating_add(1);
                active.last_activity = now;
                out.push(EnvelopePayload::ConversationFileChunkAck(ConversationFileChunkAck {
                    node_id: active.node_id.clone(),
                    panel_id: active.panel_id.clone(),
                    request_id: active.request_id,
                    subscriber_id: 0,
                    seq: ack_seq,
                }));
            }
        }

        // 2. Drain any pending wire cancels ahead of new requests.
        while let Some(cancel) = self.pending_wire_cancels.pop_front() {
            out.push(EnvelopePayload::ConversationFileCancel(cancel));
        }

        // 3. Promote next non-cancelled queued request if no transfer is active.
        if self.active.is_none() {
            self.prune_cancelled_queue();
            if let Some(next) = self.queue.pop_front() {
                let effective_max_bytes = next.req.max_bytes.min(MAX_CONVERSATION_FILE_BYTES);
                let wire_req = ConversationFileRequest {
                    node_id: next.req.node_id.clone(),
                    panel_id: next.req.panel_id.clone(),
                    request_id: next.request_id,
                    subscriber_id: 0,
                    stream_epoch: next.req.stream_epoch,
                    revision: next.req.revision,
                    block_id: next.req.block_id,
                    embed_index: next.req.embed_index,
                    max_bytes: next.req.max_bytes,
                };
                self.active = Some(ActiveTransfer {
                    request_id: next.request_id,
                    node_id: next.req.node_id,
                    panel_id: next.req.panel_id,
                    effective_max_bytes,
                    expected_seq: 0,
                    awaiting_consumer_ack: None,
                    bytes_received: 0,
                    declared_total_size: None,
                    started_at: now,
                    last_activity: now,
                    progress: next.progress,
                    channel: next.channel,
                });
                out.push(EnvelopePayload::ConversationFileRequest(wire_req));
            }
        }

        out
    }

    fn abort_active_protocol(&mut self) {
        if let Some(a) = self.active.take() {
            a.channel.fail(ConversationFileFetchError::Protocol);
            self.pending_wire_cancels.push_back(ConversationFileCancel {
                node_id: a.node_id,
                panel_id: a.panel_id,
                request_id: a.request_id,
                subscriber_id: 0,
            });
        }
    }

    /// Process an inbound `ConversationFileChunk` from the hub/home.
    pub(crate) fn on_chunk(&mut self, chunk: ConversationFileChunk, now: Instant) {
        let matches = self.active.as_ref().is_some_and(|a| {
            a.request_id == chunk.request_id && a.node_id == chunk.node_id && a.panel_id == chunk.panel_id
        });
        if !matches {
            return;
        }
        if self.active.as_ref().is_some_and(|a| a.channel.is_cancelled()) {
            if let Some(a) = self.active.take() {
                self.pending_wire_cancels.push_back(ConversationFileCancel {
                    node_id: a.node_id,
                    panel_id: a.panel_id,
                    request_id: a.request_id,
                    subscriber_id: 0,
                });
            }
            return;
        }

        let Ok(outcome) = ConversationFileOutcome::try_from(chunk.outcome) else {
            self.abort_active_protocol();
            return;
        };
        if outcome == ConversationFileOutcome::Unspecified {
            self.abort_active_protocol();
            return;
        }

        if outcome != ConversationFileOutcome::Ok {
            let valid_error_shape = chunk.seq == 0
                && chunk.last
                && chunk.data.is_empty()
                && if outcome == ConversationFileOutcome::TooLarge {
                    chunk.total_size <= MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES
                } else {
                    chunk.total_size == 0
                };
            if !valid_error_shape {
                self.abort_active_protocol();
                return;
            }
            let err = map_outcome_to_error(outcome, chunk.total_size);
            if let Some(a) = self.active.take() {
                a.channel.fail(err);
            }
            return;
        }

        self.apply_ok_chunk(chunk, now);
    }

    fn apply_ok_chunk(&mut self, chunk: ConversationFileChunk, now: Instant) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if active.awaiting_consumer_ack.is_some()
            || chunk.seq != active.expected_seq
            || chunk.seq >= MAX_CONVERSATION_FILE_CHUNKS
            || chunk.data.len() > MAX_CONVERSATION_FILE_CHUNK_BYTES
        {
            self.abort_active_protocol();
            return;
        }

        if chunk.total_size == 0 {
            if chunk.seq != 0 || !chunk.last || !chunk.data.is_empty() || active.declared_total_size.is_some() {
                self.abort_active_protocol();
                return;
            }
            active.progress.total.store(0, Ordering::Release);
            active.progress.received.store(0, Ordering::Release);
            active.channel.push_event(QueuedEvent::Started { total_size: 0 }, false);
            active.channel.push_event(QueuedEvent::Finished, true);
            self.active = None;
            return;
        }

        if chunk.data.is_empty()
            || chunk.total_size > active.effective_max_bytes
            || active.declared_total_size.is_some_and(|prev| prev != chunk.total_size)
        {
            self.abort_active_protocol();
            return;
        }
        let Some(next_received) = active.bytes_received.checked_add(chunk.data.len() as u64) else {
            self.abort_active_protocol();
            return;
        };
        if next_received > chunk.total_size || chunk.last != (next_received == chunk.total_size) {
            self.abort_active_protocol();
            return;
        }
        if !chunk.last && chunk.seq.saturating_add(1) >= MAX_CONVERSATION_FILE_CHUNKS {
            self.abort_active_protocol();
            return;
        }

        active.progress.total.store(chunk.total_size, Ordering::Release);
        active.progress.received.store(next_received, Ordering::Release);
        if chunk.seq == 0 {
            active.channel.push_event(
                QueuedEvent::Started {
                    total_size: chunk.total_size,
                },
                false,
            );
        }
        active.channel.push_event(
            QueuedEvent::Chunk {
                seq: chunk.seq,
                data: chunk.data,
                needs_ack: !chunk.last,
            },
            false,
        );
        if chunk.last {
            active.channel.push_event(QueuedEvent::Finished, true);
            self.active = None;
        } else {
            active.declared_total_size = Some(chunk.total_size);
            active.bytes_received = next_received;
            active.awaiting_consumer_ack = Some(chunk.seq);
            active.last_activity = now;
        }
    }

    pub(crate) fn on_panel_unsubscribed(&mut self, node_id: &str, panel_id: &str) {
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.node_id == node_id && a.panel_id == panel_id)
            && let Some(a) = self.active.take()
        {
            a.channel.fail(ConversationFileFetchError::Cancelled);
            self.pending_wire_cancels.push_back(ConversationFileCancel {
                node_id: a.node_id,
                panel_id: a.panel_id,
                request_id: a.request_id,
                subscriber_id: 0,
            });
        }
        let mut remaining = VecDeque::new();
        while let Some(q) = self.queue.pop_front() {
            if q.req.node_id == node_id && q.req.panel_id == panel_id {
                q.channel.fail(ConversationFileFetchError::Cancelled);
            } else {
                remaining.push_back(q);
            }
        }
        self.queue = remaining;
    }

    pub(crate) fn fail_all(&mut self, err: ConversationFileFetchError) {
        self.pending_wire_cancels.clear();
        if let Some(a) = self.active.take() {
            a.channel.fail(err);
        }
        while let Some(q) = self.queue.pop_front() {
            q.channel.fail(err);
        }
    }
}

fn map_outcome_to_error(outcome: ConversationFileOutcome, total_size: u64) -> ConversationFileFetchError {
    match outcome {
        ConversationFileOutcome::NotAllowed => ConversationFileFetchError::NotAllowed,
        ConversationFileOutcome::NotFound => ConversationFileFetchError::NotFound,
        ConversationFileOutcome::NotASentFile => ConversationFileFetchError::NotASentFile,
        ConversationFileOutcome::Refused => ConversationFileFetchError::Refused,
        ConversationFileOutcome::TooLarge => ConversationFileFetchError::TooLarge { total_size },
        ConversationFileOutcome::Unavailable => ConversationFileFetchError::Unavailable,
        ConversationFileOutcome::RateLimited => ConversationFileFetchError::RateLimited,
        ConversationFileOutcome::TimedOut => ConversationFileFetchError::TimedOut,
        ConversationFileOutcome::Unspecified | ConversationFileOutcome::Ok => ConversationFileFetchError::Protocol,
    }
}

#[cfg(test)]
#[path = "conversation_file_client_tests.rs"]
mod tests;
