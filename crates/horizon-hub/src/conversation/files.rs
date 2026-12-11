//! RAM-only hub relay for `conversation-files-v1`.
//!
//! # Relay lifecycle invariant
//!
//! 1. **RAM-only, no paths:** the hub never writes file bytes to disk and never logs a file name
//!    or path (the wire messages carry document identity only).
//! 2. **Bounded state and pacing:** each away device holds at most one active sent-file transfer
//!    and at most 20 requests per 60 seconds using counters separate from panel file fetch and
//!    conversation pictures. The hub holds at most one `Ok` data chunk per active transfer and
//!    relays the next chunk only after the owning away device acknowledges the chunk in flight.
//! 3. **Complete teardown:** disconnect of either side, device revocation, unsubscribe, removed
//!    panel, idle timeout (30 s), or total timeout (30 min) frees the device slot and every map
//!    entry, sending the matching end (`ConversationFileCancel` to the home, terminal error chunk
//!    to a live away device).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationFileCancel, ConversationFileChunk, ConversationFileChunkAck, ConversationFileOutcome,
    ConversationFileRequest, DeviceRole, EnvelopePayload, MAX_CONVERSATION_FILE_BYTES,
    MAX_CONVERSATION_FILE_CHUNK_BYTES, MAX_CONVERSATION_FILE_CHUNKS, MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES,
    SyncEnvelope, conversation_file_error_chunk, has_conversation_files_capabilities,
};

use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;

/// Maximum concurrent sent-file transfers per away device.
pub(crate) const MAX_CONVERSATION_FILES_IN_FLIGHT_PER_DEVICE: usize = 1;

/// Sliding window for per-device sent-file request rate limiting (60 s).
pub(crate) const CONVERSATION_FILE_RATE_WINDOW: Duration = Duration::from_secs(60);

/// Maximum sent-file requests per away device within [`CONVERSATION_FILE_RATE_WINDOW`].
pub(crate) const CONVERSATION_FILE_MAX_REQUESTS_PER_WINDOW: usize = 20;

/// Maximum idle time between chunks or between a chunk and its ack (30 s).
pub(crate) const CONVERSATION_FILE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum total lifetime of a single sent-file transfer on the hub (30 min).
pub(crate) const CONVERSATION_FILE_TOTAL_TIMEOUT: Duration = Duration::from_mins(30);

const MAX_FILE_TERMINAL_ERRORS_PER_SESSION: usize = 64;
const MAX_FILE_REJECT_ERRORS_PER_SESSION: usize = 64;
const MAX_PENDING_FILE_CANCELS: usize = MAX_REGISTERED_DEVICES * MAX_CONVERSATION_FILES_IN_FLIGHT_PER_DEVICE;

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

/// Per-session bounded RAM-only outbound queue for `ConversationFileChunk` frames.
///
/// Holds at most one in-flight `Ok` data chunk per session alongside bounded error queues so
/// unrelated `control_queue` traffic cannot silently drop transfer data or terminal errors.
#[derive(Default)]
pub(crate) struct FileOutboundQueue {
    terminal_errors: VecDeque<ConversationFileChunk>,
    reject_errors: VecDeque<ConversationFileChunk>,
    pending_data: Option<ConversationFileChunk>,
}

impl FileOutboundQueue {
    pub(crate) fn has_outbound(&self) -> bool {
        !self.terminal_errors.is_empty() || !self.reject_errors.is_empty() || self.pending_data.is_some()
    }

    pub(crate) fn terminal_error_len(&self) -> usize {
        self.terminal_errors.len()
    }

    /// True while a data chunk still waits for the session writer.
    pub(crate) fn has_pending_data(&self) -> bool {
        self.pending_data.is_some()
    }

    /// Store the one data chunk in flight. `check_begin_preconditions` starts no transfer while
    /// the slot is in use, so this never replaces the chunk of another transfer.
    pub(crate) fn set_data_chunk(&mut self, chunk: ConversationFileChunk) {
        self.pending_data = Some(chunk);
    }

    pub(crate) fn enqueue_terminal_error(&mut self, chunk: ConversationFileChunk) {
        self.drop_request_data(chunk.request_id);
        self.terminal_errors.push_back(chunk);
    }

    pub(crate) fn try_enqueue_reject_error(&mut self, chunk: ConversationFileChunk) -> bool {
        if self.reject_errors.len() >= MAX_FILE_REJECT_ERRORS_PER_SESSION {
            return false;
        }
        self.reject_errors.push_back(chunk);
        true
    }

    pub(crate) fn drop_request_data(&mut self, client_request_id: u64) {
        if self
            .pending_data
            .as_ref()
            .is_some_and(|chunk| chunk.request_id == client_request_id)
        {
            self.pending_data = None;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.terminal_errors.clear();
        self.reject_errors.clear();
        self.pending_data = None;
    }

    pub(crate) fn drain_outbound(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) {
        let mut drained = 0usize;
        while drained < max {
            if let Some(chunk) = self.terminal_errors.pop_front() {
                out.push(env_of(EnvelopePayload::ConversationFileChunk(chunk)));
                drained += 1;
            } else if let Some(chunk) = self.reject_errors.pop_front() {
                out.push(env_of(EnvelopePayload::ConversationFileChunk(chunk)));
                drained += 1;
            } else if let Some(chunk) = self.pending_data.take() {
                out.push(env_of(EnvelopePayload::ConversationFileChunk(chunk)));
                drained += 1;
            } else {
                break;
            }
        }
    }
}

struct ActiveFileRelay {
    relay_request_id: u64,
    client_conn_id: u64,
    client_device_id: String,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    max_bytes: u64,
    expected_seq: u32,
    awaiting_ack: bool,
    bytes_relayed: u64,
    declared_total_size: Option<u64>,
    started_at: Instant,
    last_activity: Instant,
}

struct PendingFileCancel {
    node: String,
    panel: String,
    relay_request: u64,
    subscriber: u64,
}

/// RAM-only per-hub relay state for `conversation-files-v1`.
pub(crate) struct ConversationFileRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActiveFileRelay>,
    by_client_key: HashMap<(u64, u64), u64>,
    by_device: HashMap<String, u64>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    pending_cancels: VecDeque<PendingFileCancel>,
    pending_cancel_ids: HashSet<u64>,
}

impl Default for ConversationFileRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            by_relay_id: HashMap::new(),
            by_client_key: HashMap::new(),
            by_device: HashMap::new(),
            rate_windows: HashMap::new(),
            pending_cancels: VecDeque::new(),
            pending_cancel_ids: HashSet::new(),
        }
    }
}

impl ConversationFileRelayState {
    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.by_relay_id.contains_key(&id) {
                return id;
            }
        }
    }

    fn check_and_record_rate(&mut self, device_id: &str, now: Instant) -> bool {
        self.rate_windows.retain(|_, hits| {
            while hits
                .front()
                .is_some_and(|&t| now.saturating_duration_since(t) >= CONVERSATION_FILE_RATE_WINDOW)
            {
                hits.pop_front();
            }
            !hits.is_empty()
        });
        if !self.rate_windows.contains_key(device_id) && self.rate_windows.len() >= MAX_REGISTERED_DEVICES {
            return false;
        }
        let hits = self.rate_windows.entry(device_id.to_owned()).or_default();
        if hits.len() >= CONVERSATION_FILE_MAX_REQUESTS_PER_WINDOW {
            return false;
        }
        hits.push_back(now);
        true
    }

    fn remove_relay(&mut self, relay_id: u64) -> Option<ActiveFileRelay> {
        let relay = self.by_relay_id.remove(&relay_id)?;
        self.by_client_key
            .remove(&(relay.client_conn_id, relay.client_request_id));
        if self.by_device.get(&relay.client_device_id) == Some(&relay_id) {
            self.by_device.remove(&relay.client_device_id);
        }
        Some(relay)
    }

    fn remove_device_buckets(&mut self, device_id: &str) {
        self.by_device.remove(device_id);
        self.rate_windows.remove(device_id);
    }

    fn defer_cancel(&mut self, cancel: PendingFileCancel) {
        if self.pending_cancels.len() >= MAX_PENDING_FILE_CANCELS {
            return;
        }
        if self.pending_cancel_ids.insert(cancel.relay_request) {
            self.pending_cancels.push_back(cancel);
        }
    }

    fn clear_pending_cancels_for_node(&mut self, node_id: &str) {
        self.pending_cancels.retain(|item| {
            if item.node == node_id {
                self.pending_cancel_ids.remove(&item.relay_request);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn has_pending_cancels(&self) -> bool {
        !self.pending_cancels.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn active_counts(&self) -> (usize, usize, usize) {
        (self.by_relay_id.len(), self.by_client_key.len(), self.by_device.len())
    }
}

fn node_supports_conversation_files(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&conn_id)?;
    if slot.disconnect.load(Ordering::Acquire) || !has_conversation_files_capabilities(&slot.capabilities) {
        return None;
    }
    Some(conn_id)
}

fn send_reject_error_to_client(
    st: &mut HubState,
    cid: u64,
    node_id: String,
    panel_id: String,
    request_id: u64,
    outcome: ConversationFileOutcome,
) -> bool {
    let Some(slot) = st.sessions.get_mut(&cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire) {
        return true;
    }
    let queued = slot
        .conversation
        .files
        .try_enqueue_reject_error(conversation_file_error_chunk(node_id, panel_id, request_id, 0, outcome));
    if queued {
        slot.wake();
    }
    queued
}

fn send_or_defer_cancel_to_node(st: &mut HubState, relay: &ActiveFileRelay) {
    let Some(node_cid) = node_supports_conversation_files(st, &relay.node_id) else {
        return;
    };
    let queued = st.sessions.get_mut(&node_cid).is_some_and(|node_slot| {
        node_slot.try_push_control(EnvelopePayload::ConversationFileCancel(ConversationFileCancel {
            node_id: relay.node_id.clone(),
            panel_id: relay.panel_id.clone(),
            request_id: relay.relay_request_id,
            subscriber_id: relay.client_conn_id,
        }))
    });
    if !queued {
        st.conversations.files.defer_cancel(PendingFileCancel {
            node: relay.node_id.clone(),
            panel: relay.panel_id.clone(),
            relay_request: relay.relay_request_id,
            subscriber: relay.client_conn_id,
        });
    }
}

fn end_relay_with_chunk(st: &mut HubState, relay_id: u64, chunk: ConversationFileChunk, cancel_home: bool) {
    let Some(removed) = st.conversations.files.remove_relay(relay_id) else {
        return;
    };
    if cancel_home {
        send_or_defer_cancel_to_node(st, &removed);
    }
    if let Some(slot) = st.sessions.get_mut(&removed.client_conn_id)
        && !slot.disconnect.load(Ordering::Acquire)
    {
        slot.conversation.files.enqueue_terminal_error(chunk);
        slot.wake();
    }
}

fn end_relay_with_error(st: &mut HubState, relay_id: u64, outcome: ConversationFileOutcome, cancel_home: bool) {
    let Some(removed) = st.conversations.files.remove_relay(relay_id) else {
        return;
    };
    if cancel_home {
        send_or_defer_cancel_to_node(st, &removed);
    }
    if let Some(slot) = st.sessions.get_mut(&removed.client_conn_id)
        && !slot.disconnect.load(Ordering::Acquire)
    {
        slot.conversation
            .files
            .enqueue_terminal_error(conversation_file_error_chunk(
                removed.node_id,
                removed.panel_id,
                removed.client_request_id,
                0,
                outcome,
            ));
        slot.wake();
    }
}

fn end_relay_moot(st: &mut HubState, relay_id: u64) {
    let Some(removed) = st.conversations.files.remove_relay(relay_id) else {
        return;
    };
    if let Some(slot) = st.sessions.get_mut(&removed.client_conn_id) {
        slot.conversation.files.drop_request_data(removed.client_request_id);
    }
    send_or_defer_cancel_to_node(st, &removed);
}

/// Flush any deferred `ConversationFileCancel` frames toward `node_id`.
pub(crate) fn flush_pending_file_cancels(st: &mut HubState, node_id: &str) {
    let Some(target_conn) = node_supports_conversation_files(st, node_id) else {
        return;
    };
    let mut deferred_remaining = VecDeque::new();
    while let Some(item) = st.conversations.files.pending_cancels.pop_front() {
        if item.node != node_id {
            deferred_remaining.push_back(item);
            continue;
        }
        let queued = st.sessions.get_mut(&target_conn).is_some_and(|node_slot| {
            node_slot.try_push_control(EnvelopePayload::ConversationFileCancel(ConversationFileCancel {
                node_id: item.node.clone(),
                panel_id: item.panel.clone(),
                request_id: item.relay_request,
                subscriber_id: item.subscriber,
            }))
        });
        if queued {
            st.conversations.files.pending_cancel_ids.remove(&item.relay_request);
        } else {
            deferred_remaining.push_back(item);
            break;
        }
    }
    while let Some(item) = st.conversations.files.pending_cancels.pop_front() {
        deferred_remaining.push_back(item);
    }
    st.conversations.files.pending_cancels = deferred_remaining;
}

fn check_begin_preconditions(
    st: &mut HubState,
    cid: u64,
    req: &ConversationFileRequest,
    now: Instant,
) -> Result<(String, u64), ConversationFileOutcome> {
    let Some(slot) = st.sessions.get(&cid) else {
        return Err(ConversationFileOutcome::Unavailable);
    };
    let key = (req.node_id.clone(), req.panel_id.clone());
    let is_node = slot.node_id.is_some();
    let role = slot.role;
    let device_id = slot.device_id.clone();
    let client_capable = has_conversation_files_capabilities(&slot.capabilities);
    let is_subscribed = slot.conversation.has_subscription(&key);
    let has_terminal_room = slot.conversation.files.terminal_error_len() < MAX_FILE_TERMINAL_ERRORS_PER_SESSION;
    let chunk_waits_for_writer = slot.conversation.files.has_pending_data();

    // 1. Away device session with Full access role.
    if is_node || role != DeviceRole::Full {
        return Err(ConversationFileOutcome::NotAllowed);
    }
    // 2. Away device declared conversation-files-v1.
    if !client_capable {
        return Err(ConversationFileOutcome::Unavailable);
    }
    // 3. Away device is subscribed to the conversation of that panel on that home.
    if !is_subscribed {
        return Err(ConversationFileOutcome::NotAllowed);
    }
    // 4. Per-device single slot and 20 requests / 60 s rate window. The last chunk of an ended
    //    transfer holds the slot until the session writer takes it.
    if !has_terminal_room
        || chunk_waits_for_writer
        || st.conversations.files.by_device.contains_key(&device_id)
        || !st.conversations.files.check_and_record_rate(&device_id, now)
    {
        return Err(ConversationFileOutcome::RateLimited);
    }
    // 5. Owner home is connected and declared conversation-files-v1.
    let owner_conn = node_supports_conversation_files(st, &req.node_id).ok_or(ConversationFileOutcome::Unavailable)?;
    Ok((device_id, owner_conn))
}

/// Handle an inbound `ConversationFileRequest`.
///
/// Enforces the five `begin` checks in exact order:
/// 1. Away device session (not a node session) with `DeviceRole::Full`, else `NotAllowed`.
/// 2. Away device declared `conversation-files-v1`, else `Unavailable`.
/// 3. Away device is subscribed to the panel conversation on that home, else `NotAllowed`.
/// 4. At most 1 active transfer and 20 requests per 60 s per away device, else `RateLimited`.
///    A last chunk that still waits for the session writer counts as an active transfer.
/// 5. Owner home is connected and declared `conversation-files-v1`, else `Unavailable`.
pub(crate) fn handle_conversation_file_request(
    st: &mut HubState,
    cid: u64,
    mut req: ConversationFileRequest,
    now: Instant,
) -> bool {
    sweep_expired_file_relays(st, now);
    if !st.sessions.contains_key(&cid) {
        return true;
    }
    let (device_id, owner_conn) = match check_begin_preconditions(st, cid, &req, now) {
        Ok(ok) => ok,
        Err(outcome) => {
            return send_reject_error_to_client(st, cid, req.node_id, req.panel_id, req.request_id, outcome);
        }
    };

    let client_request_id = req.request_id;
    let effective_max_bytes = req.max_bytes.min(MAX_CONVERSATION_FILE_BYTES);
    let relay_id = st.conversations.files.alloc_relay_id();
    req.request_id = relay_id;
    req.subscriber_id = cid;

    let queued = st
        .sessions
        .get_mut(&owner_conn)
        .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationFileRequest(req.clone())));
    if !queued {
        return send_reject_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            client_request_id,
            ConversationFileOutcome::Unavailable,
        );
    }

    st.conversations.files.by_device.insert(device_id.clone(), relay_id);
    st.conversations
        .files
        .by_client_key
        .insert((cid, client_request_id), relay_id);
    st.conversations.files.by_relay_id.insert(
        relay_id,
        ActiveFileRelay {
            relay_request_id: relay_id,
            client_conn_id: cid,
            client_device_id: device_id,
            client_request_id,
            node_id: req.node_id,
            panel_id: req.panel_id,
            max_bytes: effective_max_bytes,
            expected_seq: 0,
            awaiting_ack: false,
            bytes_relayed: 0,
            declared_total_size: None,
            started_at: now,
            last_activity: now,
        },
    );
    true
}

fn validate_ok_chunk_progress(relay: &ActiveFileRelay, chunk: &ConversationFileChunk) -> Option<u64> {
    if relay.awaiting_ack
        || chunk.seq != relay.expected_seq
        || chunk.seq >= MAX_CONVERSATION_FILE_CHUNKS
        || chunk.data.len() > MAX_CONVERSATION_FILE_CHUNK_BYTES
    {
        return None;
    }
    if chunk.total_size == 0 {
        return (chunk.seq == 0 && chunk.last && chunk.data.is_empty() && relay.declared_total_size.is_none())
            .then_some(0);
    }
    if chunk.data.is_empty()
        || chunk.total_size > relay.max_bytes
        || relay.declared_total_size.is_some_and(|prev| prev != chunk.total_size)
    {
        return None;
    }
    let next = relay.bytes_relayed.checked_add(chunk.data.len() as u64)?;
    if next > chunk.total_size || chunk.last != (next == chunk.total_size) {
        return None;
    }
    if !chunk.last && chunk.seq.saturating_add(1) >= MAX_CONVERSATION_FILE_CHUNKS {
        return None;
    }
    Some(next)
}

/// Handle an inbound `ConversationFileChunk` from a home node.
///
/// Returns `false` (closing the home session with a protocol error) if the home violates pacing,
/// sequence order, chunk size, `total_size`, `last` placement, or empty-file rules.
pub(crate) fn handle_conversation_file_chunk(
    st: &mut HubState,
    owned: Option<&str>,
    mut chunk: ConversationFileChunk,
    now: Instant,
) -> bool {
    let Some(node_id) = owned else {
        return false;
    };
    if chunk.node_id != node_id {
        return false;
    }
    let Some(relay) = st.conversations.files.by_relay_id.get(&chunk.request_id) else {
        return true;
    };
    if relay.node_id != chunk.node_id
        || relay.panel_id != chunk.panel_id
        || (chunk.subscriber_id != 0 && relay.client_conn_id != chunk.subscriber_id)
    {
        return true;
    }

    let relay_id = chunk.request_id;
    let client_cid = relay.client_conn_id;
    let client_req_id = relay.client_request_id;

    let Ok(outcome) = ConversationFileOutcome::try_from(chunk.outcome) else {
        end_relay_with_error(st, relay_id, ConversationFileOutcome::Refused, false);
        return false;
    };
    if outcome == ConversationFileOutcome::Unspecified {
        end_relay_with_error(st, relay_id, ConversationFileOutcome::Refused, false);
        return false;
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
            end_relay_with_error(st, relay_id, ConversationFileOutcome::Refused, false);
            return false;
        }
        chunk.request_id = client_req_id;
        chunk.subscriber_id = 0;
        end_relay_with_chunk(st, relay_id, chunk, false);
        return true;
    }

    let Some(next_bytes) = validate_ok_chunk_progress(relay, &chunk) else {
        end_relay_with_error(st, relay_id, ConversationFileOutcome::Refused, false);
        return false;
    };

    let client_alive = st
        .sessions
        .get(&client_cid)
        .is_some_and(|slot| !slot.disconnect.load(Ordering::Acquire));
    if !client_alive {
        end_relay_moot(st, relay_id);
        return true;
    }

    let is_last = chunk.last;
    let total_size = chunk.total_size;
    chunk.request_id = client_req_id;
    chunk.subscriber_id = 0;
    if let Some(client_slot) = st.sessions.get_mut(&client_cid) {
        client_slot.conversation.files.set_data_chunk(chunk);
        client_slot.wake();
    }

    if is_last {
        let _ = st.conversations.files.remove_relay(relay_id);
    } else if let Some(relay_mut) = st.conversations.files.by_relay_id.get_mut(&relay_id) {
        relay_mut.declared_total_size = Some(total_size);
        relay_mut.bytes_relayed = next_bytes;
        relay_mut.awaiting_ack = true;
        relay_mut.last_activity = now;
    }
    true
}

/// Handle an inbound `ConversationFileChunkAck` from an away session.
pub(crate) fn handle_conversation_file_chunk_ack(
    st: &mut HubState,
    cid: u64,
    mut ack: ConversationFileChunkAck,
    now: Instant,
) -> bool {
    if st.sessions.get(&cid).is_some_and(|slot| slot.node_id.is_some()) {
        return false;
    }
    let Some(&relay_id) = st.conversations.files.by_client_key.get(&(cid, ack.request_id)) else {
        return true;
    };
    let Some(relay) = st.conversations.files.by_relay_id.get(&relay_id) else {
        return true;
    };
    if relay.client_conn_id != cid
        || relay.node_id != ack.node_id
        || relay.panel_id != ack.panel_id
        || !relay.awaiting_ack
        || ack.seq != relay.expected_seq
    {
        return true;
    }

    let node_id = relay.node_id.clone();
    let Some(owner_conn) = node_supports_conversation_files(st, &node_id) else {
        end_relay_with_error(st, relay_id, ConversationFileOutcome::Unavailable, false);
        return true;
    };

    ack.request_id = relay_id;
    ack.subscriber_id = cid;
    let queued = st
        .sessions
        .get_mut(&owner_conn)
        .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationFileChunkAck(ack)));
    if !queued {
        end_relay_with_error(st, relay_id, ConversationFileOutcome::Unavailable, true);
        return true;
    }

    if let Some(relay_mut) = st.conversations.files.by_relay_id.get_mut(&relay_id) {
        relay_mut.awaiting_ack = false;
        relay_mut.expected_seq = relay_mut.expected_seq.saturating_add(1);
        relay_mut.last_activity = now;
    }
    true
}

/// Handle an inbound `ConversationFileCancel` from an away session.
pub(crate) fn handle_conversation_file_cancel(st: &mut HubState, cid: u64, cancel: &ConversationFileCancel) -> bool {
    if st.sessions.get(&cid).is_some_and(|slot| slot.node_id.is_some()) {
        return false;
    }
    let Some(&relay_id) = st.conversations.files.by_client_key.get(&(cid, cancel.request_id)) else {
        // The transfer ended on the hub, but its last chunk can still wait for the writer.
        if let Some(slot) = st.sessions.get_mut(&cid) {
            slot.conversation.files.drop_request_data(cancel.request_id);
        }
        return true;
    };
    let matches = st
        .conversations
        .files
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|r| r.client_conn_id == cid && r.node_id == cancel.node_id && r.panel_id == cancel.panel_id);
    if matches {
        end_relay_moot(st, relay_id);
    }
    true
}

pub(crate) fn on_node_disconnect_files(st: &mut HubState, node_id: &str) {
    st.conversations.files.clear_pending_cancels_for_node(node_id);
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.node_id == node_id).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationFileOutcome::Unavailable, false);
    }
}

pub(crate) fn on_client_disconnect_files(st: &mut HubState, cid: u64) {
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.client_conn_id == cid).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
}

pub(crate) fn on_panel_unsubscribed_files(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            (r.client_conn_id == cid && r.node_id == node_id && r.panel_id == panel_id).then_some(id)
        })
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
}

pub(crate) fn on_panel_closed_files(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            (r.client_conn_id == cid && r.node_id == node_id && r.panel_id == panel_id).then_some(id)
        })
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationFileOutcome::Unavailable, true);
    }
}

pub(crate) fn prune_orphan_file_relays(st: &mut HubState) {
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (!st.panel_heads.contains_key(&(r.node_id.clone(), r.panel_id.clone()))).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationFileOutcome::Unavailable, true);
    }
}

pub(crate) fn on_device_revoked_files(st: &mut HubState, dev_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.client_device_id == dev_id).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
    st.conversations.files.remove_device_buckets(dev_id);
}

pub(crate) fn sweep_expired_file_relays(st: &mut HubState, now: Instant) {
    let expired: Vec<u64> = st
        .conversations
        .files
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            let idle = now.saturating_duration_since(r.last_activity) >= CONVERSATION_FILE_IDLE_TIMEOUT;
            let total = now.saturating_duration_since(r.started_at) >= CONVERSATION_FILE_TOTAL_TIMEOUT;
            (idle || total).then_some(id)
        })
        .collect();
    for id in expired {
        end_relay_with_error(st, id, ConversationFileOutcome::TimedOut, true);
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
