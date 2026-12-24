//! Away-side `conversation-pictures-v1` request queue and bounded chunk reassembler.
//!
//! # Model
//!
//! - **Owner.** [`ConversationPictureSubState`] is owned by `ConversationSubState` inside
//!   `SyncSubscriber`. One subscriber holds all wire state for every remote conversation panel.
//! - **Request identity.** Every accepted request receives a strictly increasing `request_id`
//!   (non-zero, never reused while in flight) paired with the caller's `correlation_id`,
//!   `(node_id, panel_id)`, `stream_epoch`, and monotonic `requested_at`.
//! - **Single acceptor.** [`ConversationPictureSubState::apply_chunk`] is the only place that
//!   accepts or drops an inbound `ConversationPictureChunk`.
//!
//! # Stated limits
//!
//! - In-flight wire requests per subscriber: [`CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE`]
//!   (`4`), bounding chunk assembly RAM to `4 * 1_572_864` bytes (`6 MiB`).
//! - Queued outbound picture frames (requests and cancels): [`MAX_OUTBOUND_PICTURE_FRAMES`] (`64`).
//! - Idle limit on the away side: [`CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT`] (`100 s`) without an
//!   accepted part. An accepted part of any picture starts it again for each waiting request,
//!   because the parts of all pictures arrive one after the other on the same connection.
//! - Total limit on the away side: [`CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT`] (`20 min`) from the
//!   request. No part moves it, so a peer that sends small parts cannot hold a request forever.
//! - Per-chunk bounds (re-checked on untrusted input): `seq < CONVERSATION_PICTURE_MAX_CHUNKS`
//!   (`6`), `data.len() <= CONVERSATION_PICTURE_CHUNK_BYTES` (`262_144`),
//!   `1..=CONVERSATION_PICTURE_MAX_BYTES` (`1_572_864`), `original_size` within
//!   `1..=CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE` (`16_384`) and
//!   `CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS` (`64M`), `encoded_size` within
//!   `1..=CONVERSATION_PICTURE_MAX_SIDE` (`1_600`), and `format` in `{Png, Jpeg}`.
//!
//! # What is compared with "current"
//!
//! | Inbound or local event | Stale when | What drops or aborts it |
//! |---|---|---|
//! | `ConversationPictureChunk` | `request_id` not in `in_flight` (late, duplicate, cancelled, timed out, or already finished) | `apply_chunk` returns without mutating state |
//! | `ConversationPictureChunk` | `node_id` or `panel_id` differs from the pending request | `apply_chunk` returns without mutating state |
//! | `ConversationPictureChunk` | Out-of-order `seq`, header mismatch, size/bounds violation, or `last` mismatch | Removes from `in_flight`, queues `ConversationPictureCancel`, delivers `Failed(NotAPicture)` |
//! | In-flight request | Session disconnects or reconnects | `connected` / `disconnected` bumps `session_epoch`, clears `outbound`, aborts all with `Aborted(Disconnected)` |
//! | In-flight request | Panel unsubscribes (`set_desired` drops it) | `on_panel_unsubscribed` queues cancel and aborts with `Aborted(Unsubscribed)` |
//! | In-flight request | Panel `stream_epoch` changes or enters `Fallback` | `on_panel_epoch_changed` / `on_panel_fallback` queues cancel and aborts with `Aborted(PanelReset)` |
//! | In-flight request | No part of any picture is accepted within `CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT`, or the picture is not complete within `CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT` | `expire_timed_out` queues cancel and aborts with `Aborted(TimedOut)` |

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CONVERSATION_PICTURE_CHUNK_BYTES, CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS,
    CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS, CONVERSATION_PICTURE_MAX_BYTES, CONVERSATION_PICTURE_MAX_CHUNKS,
    CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE, CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS,
    CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE, CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureCancel,
    ConversationPictureChunk, ConversationPictureFormat, ConversationPictureOutcome, ConversationPictureRequest,
    EnvelopePayload, conversation_pictures_usable_on_connection,
};

use super::{SharedSub, SyncSubscriber};
use crate::panel::conversation::RepaintHook;

/// Maximum queued outbound picture frames (requests plus cancels) per subscriber.
pub const MAX_OUTBOUND_PICTURE_FRAMES: usize = 64;

/// Maximum number of capacity-waiter repaint hooks retained while the
/// per-subscriber in-flight limit (`4`) or outbound queue (`64`) is full.
const MAX_CAPACITY_WAITERS: usize = 64;

/// Reason an away `conversation-pictures-v1` request was not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationPictureRequestRefusal {
    /// The device-wide in-flight picture limit (`4`) or outbound frame queue
    /// (`64`) is full now and will have room once an active request finishes,
    /// cancels, or drains.
    CapacityFull,
    /// The connected home or hub does not support `conversation-pictures-v1`.
    UnsupportedByHome,
    /// The panel stream epoch or document revision is not ready (`0`).
    StreamNotReady,
}

/// Maximum time without an accepted picture part before an away subscriber aborts a waiting
/// request and sends `ConversationPictureCancel`. The limit of the hub is longer.
pub const CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT: Duration =
    Duration::from_secs(CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS);

/// Maximum time from a picture request to its last part, also while parts arrive.
pub const CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT: Duration =
    Duration::from_secs(CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS);

/// Parameters for requesting one conversation picture embed by document identity (never a path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationPictureFetchRequest {
    pub node_id: String,
    pub panel_id: String,
    pub stream_epoch: u64,
    pub revision: u64,
    pub block_id: u64,
    pub embed_index: u32,
    pub max_side: u32,
}

/// Reason a picture request was aborted locally on the away device without a terminal home verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationPictureAbortReason {
    Disconnected,
    Unsubscribed,
    PanelReset,
    TimedOut,
}

/// Completed, failed, or locally aborted picture payload delivered to an away client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConversationPictureResult {
    Ready {
        original_size: [u32; 2],
        encoded_size: [u32; 2],
        format: ConversationPictureFormat,
        total_bytes: u32,
        bytes: Vec<u8>,
    },
    Failed(ConversationPictureOutcome),
    Aborted(ConversationPictureAbortReason),
}

/// Delivery envelope sent back over the caller's channel when a picture request finishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationPictureDelivery {
    pub request_id: u64,
    pub correlation_id: u64,
    pub result: ConversationPictureResult,
}

struct PendingPictureAssembly {
    correlation_id: u64,
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    requested_at: Instant,
    last_part_at: Instant,
    expected_seq: u32,
    total_bytes: Option<u32>,
    original_size: Option<[u32; 2]>,
    encoded_size: Option<[u32; 2]>,
    format: Option<ConversationPictureFormat>,
    buf: Vec<u8>,
    reply_tx: Sender<ConversationPictureDelivery>,
    wake: Option<RepaintHook>,
}

impl PendingPictureAssembly {
    /// The earlier end of the idle limit and the total limit.
    fn deadline(&self) -> Instant {
        (self.last_part_at + CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT)
            .min(self.requested_at + CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT)
    }

    fn finish(self, request_id: u64, result: ConversationPictureResult) {
        let _ = self.reply_tx.send(ConversationPictureDelivery {
            request_id,
            correlation_id: self.correlation_id,
            result,
        });
        if let Some(wake) = self.wake {
            wake();
        }
    }
}

/// Bounded per-subscriber state for `conversation-pictures-v1`.
pub(super) struct ConversationPictureSubState {
    supported: bool,
    session_epoch: u64,
    next_request_id: u64,
    outbound: VecDeque<EnvelopePayload>,
    in_flight: HashMap<u64, PendingPictureAssembly>,
    capacity_waiters: Vec<RepaintHook>,
}

impl Default for ConversationPictureSubState {
    fn default() -> Self {
        Self {
            supported: false,
            session_epoch: 0,
            next_request_id: 1,
            outbound: VecDeque::new(),
            in_flight: HashMap::new(),
            capacity_waiters: Vec::new(),
        }
    }
}

impl ConversationPictureSubState {
    pub(super) fn supported(&self) -> bool {
        self.supported
    }

    pub(super) fn session_epoch(&self) -> u64 {
        self.session_epoch
    }

    pub(super) fn has_pending_work(&self, now: Instant) -> bool {
        (self.supported && !self.outbound.is_empty()) || self.in_flight.values().any(|p| now >= p.deadline())
    }

    pub(super) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        self.in_flight
            .values()
            .map(|p| p.deadline().saturating_duration_since(now))
            .min()
    }

    pub(super) fn connected(&mut self, local_enabled: bool, caps: &[String]) {
        self.session_epoch = self.session_epoch.saturating_add(1);
        self.supported = conversation_pictures_usable_on_connection(local_enabled, caps);
        self.outbound.clear();
        self.abort_all_in_flight(ConversationPictureAbortReason::Disconnected);
        self.notify_capacity_waiters();
    }

    pub(super) fn disconnected(&mut self) {
        self.session_epoch = self.session_epoch.saturating_add(1);
        self.supported = false;
        self.outbound.clear();
        self.abort_all_in_flight(ConversationPictureAbortReason::Disconnected);
        self.notify_capacity_waiters();
    }

    pub(super) fn on_panel_unsubscribed(&mut self, node_id: &str, panel_id: &str) {
        self.abort_matching(
            |p| p.node_id == node_id && p.panel_id == panel_id,
            ConversationPictureAbortReason::Unsubscribed,
        );
    }

    pub(super) fn on_panel_epoch_changed(&mut self, node_id: &str, panel_id: &str, new_epoch: u64) {
        self.abort_matching(
            |p| p.node_id == node_id && p.panel_id == panel_id && p.stream_epoch != new_epoch,
            ConversationPictureAbortReason::PanelReset,
        );
    }

    pub(super) fn on_panel_fallback(&mut self, node_id: &str, panel_id: &str) {
        self.abort_matching(
            |p| p.node_id == node_id && p.panel_id == panel_id,
            ConversationPictureAbortReason::PanelReset,
        );
    }

    pub(super) fn expire_timed_out(&mut self, now: Instant) {
        self.abort_matching(|p| now >= p.deadline(), ConversationPictureAbortReason::TimedOut);
    }

    pub(super) fn try_request(
        &mut self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
        now: Instant,
    ) -> Result<u64, ConversationPictureRequestRefusal> {
        if !self.supported {
            return Err(ConversationPictureRequestRefusal::UnsupportedByHome);
        }
        if req.stream_epoch == 0 || req.revision == 0 {
            return Err(ConversationPictureRequestRefusal::StreamNotReady);
        }
        if self.in_flight.len() >= CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE
            || self.outbound.len() >= MAX_OUTBOUND_PICTURE_FRAMES
        {
            if let Some(hook) = wake
                && self.capacity_waiters.len() < MAX_CAPACITY_WAITERS
            {
                self.capacity_waiters.push(hook);
            }
            return Err(ConversationPictureRequestRefusal::CapacityFull);
        }
        let request_id = self.alloc_request_id();
        self.in_flight.insert(
            request_id,
            PendingPictureAssembly {
                correlation_id,
                node_id: req.node_id.clone(),
                panel_id: req.panel_id.clone(),
                stream_epoch: req.stream_epoch,
                requested_at: now,
                last_part_at: now,
                expected_seq: 0,
                total_bytes: None,
                original_size: None,
                encoded_size: None,
                format: None,
                buf: Vec::new(),
                reply_tx,
                wake,
            },
        );
        self.outbound.push_back(EnvelopePayload::ConversationPictureRequest(
            ConversationPictureRequest {
                node_id: req.node_id,
                panel_id: req.panel_id,
                request_id,
                subscriber_id: 0,
                stream_epoch: req.stream_epoch,
                revision: req.revision,
                block_id: req.block_id,
                embed_index: req.embed_index,
                max_side: req.max_side.min(CONVERSATION_PICTURE_MAX_SIDE),
            },
        ));
        Ok(request_id)
    }

    #[cfg(test)]
    pub(super) fn request(
        &mut self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
        now: Instant,
    ) -> Option<u64> {
        self.try_request(req, correlation_id, reply_tx, wake, now).ok()
    }

    pub(super) fn cancel(&mut self, request_id: u64) -> bool {
        let Some(pending) = self.in_flight.remove(&request_id) else {
            return false;
        };
        self.enqueue_cancel(pending.node_id, pending.panel_id, request_id);
        self.notify_capacity_waiters();
        true
    }

    pub(super) fn take_outbound(&mut self) -> Vec<EnvelopePayload> {
        let was_full = self.outbound.len() >= MAX_OUTBOUND_PICTURE_FRAMES;
        if !self.supported {
            self.outbound.clear();
            if was_full {
                self.notify_capacity_waiters();
            }
            return Vec::new();
        }
        let drained = self.outbound.drain(..).collect();
        if was_full {
            self.notify_capacity_waiters();
        }
        drained
    }

    /// Single acceptor for inbound `ConversationPictureChunk` frames.
    pub(super) fn apply_chunk(&mut self, chunk: &ConversationPictureChunk, now: Instant) {
        let req_id = chunk.request_id;
        let Some(pending) = self.in_flight.get_mut(&req_id) else {
            return;
        };
        if pending.node_id != chunk.node_id || pending.panel_id != chunk.panel_id {
            return;
        }

        let outcome =
            ConversationPictureOutcome::try_from(chunk.outcome).unwrap_or(ConversationPictureOutcome::Unspecified);
        if outcome != ConversationPictureOutcome::Ok {
            if let Some(done) = self.in_flight.remove(&req_id) {
                done.finish(req_id, ConversationPictureResult::Failed(outcome));
                self.notify_capacity_waiters();
            }
            return;
        }

        if !validate_and_append_chunk(pending, chunk) {
            if let Some(done) = self.in_flight.remove(&req_id) {
                let node_id = done.node_id.clone();
                let panel_id = done.panel_id.clone();
                self.enqueue_cancel(node_id, panel_id, req_id);
                done.finish(
                    req_id,
                    ConversationPictureResult::Failed(ConversationPictureOutcome::NotAPicture),
                );
                self.notify_capacity_waiters();
            }
            return;
        }

        // The pictures share one connection, so a request behind this one still makes progress.
        for waiting in self.in_flight.values_mut() {
            waiting.last_part_at = now;
        }

        if chunk.last
            && let Some(done) = self.in_flight.remove(&req_id)
        {
            finish_assembled_picture(req_id, done);
            self.notify_capacity_waiters();
        }
    }

    fn notify_capacity_waiters(&mut self) {
        for wake in self.capacity_waiters.drain(..) {
            wake();
        }
    }

    fn enqueue_cancel(&mut self, node_id: String, panel_id: String, request_id: u64) {
        if self.supported && self.outbound.len() < MAX_OUTBOUND_PICTURE_FRAMES {
            self.outbound
                .push_back(EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
                    node_id,
                    panel_id,
                    request_id,
                    subscriber_id: 0,
                }));
        }
    }

    fn abort_matching(
        &mut self,
        predicate: impl Fn(&PendingPictureAssembly) -> bool,
        reason: ConversationPictureAbortReason,
    ) {
        let mut ids: Vec<u64> = self
            .in_flight
            .iter()
            .filter_map(|(&id, p)| predicate(p).then_some(id))
            .collect();
        ids.sort_unstable();
        let removed_any = !ids.is_empty();
        for id in ids {
            if let Some(pending) = self.in_flight.remove(&id) {
                let node_id = pending.node_id.clone();
                let panel_id = pending.panel_id.clone();
                self.enqueue_cancel(node_id, panel_id, id);
                pending.finish(id, ConversationPictureResult::Aborted(reason));
            }
        }
        if removed_any {
            self.notify_capacity_waiters();
        }
    }

    fn abort_all_in_flight(&mut self, reason: ConversationPictureAbortReason) {
        let mut ids: Vec<u64> = self.in_flight.keys().copied().collect();
        ids.sort_unstable();
        let removed_any = !ids.is_empty();
        for id in ids {
            if let Some(pending) = self.in_flight.remove(&id) {
                pending.finish(id, ConversationPictureResult::Aborted(reason));
            }
        }
        if removed_any {
            self.notify_capacity_waiters();
        }
    }

    fn alloc_request_id(&mut self) -> u64 {
        loop {
            let id = self.next_request_id.max(1);
            self.next_request_id = id.wrapping_add(1).max(1);
            if !self.in_flight.contains_key(&id) {
                return id;
            }
        }
    }
}

fn validate_and_append_chunk(pending: &mut PendingPictureAssembly, chunk: &ConversationPictureChunk) -> bool {
    let format = ConversationPictureFormat::try_from(chunk.format).unwrap_or(ConversationPictureFormat::Unspecified);
    let orig = [chunk.original_width, chunk.original_height];
    let enc = [chunk.encoded_width, chunk.encoded_height];

    let valid_format = matches!(format, ConversationPictureFormat::Png | ConversationPictureFormat::Jpeg);
    let valid_orig = valid_original_dims(orig);
    let valid_enc =
        enc[0] > 0 && enc[1] > 0 && enc[0] <= CONVERSATION_PICTURE_MAX_SIDE && enc[1] <= CONVERSATION_PICTURE_MAX_SIDE;
    let valid_seq = chunk.seq == pending.expected_seq && chunk.seq < CONVERSATION_PICTURE_MAX_CHUNKS;
    let valid_chunk_len = chunk.data.len() <= CONVERSATION_PICTURE_CHUNK_BYTES;
    let valid_total = chunk.total_bytes > 0 && (chunk.total_bytes as usize) <= CONVERSATION_PICTURE_MAX_BYTES;
    let header_ok = match (
        pending.total_bytes,
        pending.original_size,
        pending.encoded_size,
        pending.format,
    ) {
        (None, None, None, None) => {
            pending.total_bytes = Some(chunk.total_bytes);
            pending.original_size = Some(orig);
            pending.encoded_size = Some(enc);
            pending.format = Some(format);
            true
        }
        (Some(tb), Some(po), Some(pe), Some(pf)) => tb == chunk.total_bytes && po == orig && pe == enc && pf == format,
        _ => false,
    };

    let next_len = pending.buf.len().saturating_add(chunk.data.len());
    let total_usize = chunk.total_bytes as usize;
    let valid_progress = if chunk.last {
        next_len == total_usize
    } else {
        chunk.seq.saturating_add(1) < CONVERSATION_PICTURE_MAX_CHUNKS
            && !chunk.data.is_empty()
            && next_len < total_usize
    };

    if !valid_format
        || !valid_orig
        || !valid_enc
        || !valid_seq
        || !valid_chunk_len
        || !valid_total
        || !header_ok
        || !valid_progress
    {
        return false;
    }

    pending.buf.extend_from_slice(&chunk.data);
    pending.expected_seq = pending.expected_seq.saturating_add(1);
    true
}

fn finish_assembled_picture(req_id: u64, done: PendingPictureAssembly) {
    let expected_total = done.total_bytes.unwrap_or(0);
    if done.buf.len() == expected_total as usize
        && let (Some(original_size), Some(encoded_size), Some(fmt)) =
            (done.original_size, done.encoded_size, done.format)
    {
        let correlation_id = done.correlation_id;
        let bytes = done.buf;
        let reply_tx = done.reply_tx;
        let wake = done.wake;
        let _ = reply_tx.send(ConversationPictureDelivery {
            request_id: req_id,
            correlation_id,
            result: ConversationPictureResult::Ready {
                original_size,
                encoded_size,
                format: fmt,
                total_bytes: expected_total,
                bytes,
            },
        });
        if let Some(wake) = wake {
            wake();
        }
    } else {
        done.finish(
            req_id,
            ConversationPictureResult::Failed(ConversationPictureOutcome::NotAPicture),
        );
    }
}

fn valid_original_dims(dims: [u32; 2]) -> bool {
    dims[0] > 0
        && dims[1] > 0
        && dims[0] <= CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE
        && dims[1] <= CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE
        && u64::from(dims[0]).saturating_mul(u64::from(dims[1])) <= CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS
}

/// Cloneable handle for requesting and cancelling `conversation-pictures-v1` embeds
/// from an active [`SyncSubscriber`].
#[derive(Clone)]
pub struct ConversationPictureClientHandle(Arc<SharedSub>);

impl ConversationPictureClientHandle {
    /// Whether `conversation-pictures-v1` is negotiated on the current connection.
    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.0.lock().conversation.pictures_supported()
    }

    /// Monotonic session epoch bumped on every subscriber connect and disconnect.
    #[must_use]
    pub fn session_epoch(&self) -> u64 {
        self.0.lock().conversation.pictures_session_epoch()
    }

    /// Whether this handle targets the same underlying [`SyncSubscriber`] instance.
    #[must_use]
    pub fn same_subscriber(&self, sub: &SyncSubscriber) -> bool {
        Arc::ptr_eq(&self.0, &sub.0)
    }

    /// Request one conversation picture embed by document identity, returning a
    /// typed refusal class when the request could not be queued.
    ///
    /// # Errors
    ///
    /// Returns [`ConversationPictureRequestRefusal::CapacityFull`] when the
    /// per-subscriber in-flight limit (`4`) or outbound queue (`64`) is full,
    /// [`ConversationPictureRequestRefusal::UnsupportedByHome`] when
    /// `conversation-pictures-v1` is not negotiated, or
    /// [`ConversationPictureRequestRefusal::StreamNotReady`] when `stream_epoch`
    /// or `revision` is `0`.
    pub fn try_request(
        &self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
    ) -> Result<u64, ConversationPictureRequestRefusal> {
        let mut guard = self.0.lock();
        let res = guard
            .conversation
            .try_request_picture(req, correlation_id, reply_tx, wake, Instant::now());
        if res.is_ok() {
            self.0.wake(guard);
        }
        res
    }

    /// Request one conversation picture embed by document identity. Returns `None` when
    /// `conversation-pictures-v1` is not negotiated or the per-subscriber in-flight cap is full.
    #[must_use]
    pub fn request(
        &self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
    ) -> Option<u64> {
        self.try_request(req, correlation_id, reply_tx, wake).ok()
    }

    /// Cancel an in-flight picture request.
    pub fn cancel(&self, request_id: u64) {
        let mut guard = self.0.lock();
        if guard.conversation.cancel_picture(request_id) {
            self.0.wake(guard);
        }
    }
}

impl SyncSubscriber {
    /// Whether `conversation-pictures-v1` is usable on the current connection.
    #[must_use]
    pub fn hub_supports_conversation_pictures(&self) -> bool {
        self.0.lock().conversation.pictures_supported()
    }

    /// Cloneable handle for requesting conversation picture embeds off the UI thread.
    #[must_use]
    pub fn conversation_picture_client(&self) -> ConversationPictureClientHandle {
        ConversationPictureClientHandle(Arc::clone(&self.0))
    }
}

pub mod entry_state;
pub use self::entry_state::{
    AwayPictureBoxSource, AwayPictureContent, AwayPictureContentAction, AwayPictureContentEvent,
    AwayPictureContentTransition, transition as away_picture_content_transition,
};

#[cfg(test)]
mod tests;
