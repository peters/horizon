//! RAM-only hub relay for `conversation-pictures-v1`.
//!
//! # Relay lifecycle invariant
//!
//! 1. **Single terminal outcome:** every accepted relay in `by_relay_id` ends in exactly one
//!    terminal outcome: either a final `Ok` chunk (`last == true`) queued to the away session,
//!    a typed terminal error chunk (`outcome != Ok`) queued to the away session with guaranteed
//!    space, or a moot end because the away device cancelled, unsubscribed, disconnected, or
//!    was revoked.
//! 2. **Count only queued chunks:** `expected_seq`, `bytes_relayed`, and `remove_relay` on `last`
//!    advance only after the chunk is actually queued in the away session's `PictureOutboundQueue`.
//! 3. **Explicit back-pressure, zero silent drops:** picture chunks use each away session's
//!    bounded `PictureOutboundQueue` instead of sharing `SessionSlot::control_queue`. When the
//!    data lane cannot fit an inbound `Ok` chunk, the hub ends the relay, drops its unsent data
//!    chunks, sends or defers `ConversationPictureCancel` to the home, and queues a guaranteed
//!    `Busy` terminal chunk. Every accepted relay reserves one slot against
//!    `MAX_PICTURE_TERMINAL_ERRORS_PER_SESSION`, so its terminal error always fits. If the
//!    bounded reject-error lane overflows on repeated immediately rejected requests, the hub
//!    closes the away session instead of dropping an error chunk.
//! 4. **Complete teardown on leave:** every path that removes a subscription, panel, stream
//!    epoch, away session, home node, or device ends affected relays, frees in-flight slots,
//!    and notifies the peer (deferring `ConversationPictureCancel` if the home control queue is
//!    full).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CONVERSATION_PICTURE_MAX_BYTES, CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE, CONVERSATION_PICTURE_MAX_CHUNKS,
    CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE, CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW,
    CONVERSATION_PICTURE_RATE_WINDOW_SECS, CONVERSATION_PICTURE_REQUEST_TIMEOUT_SECS, ConversationPictureCancel,
    ConversationPictureChunk, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, has_conversation_pictures_capabilities,
};

use super::picture_outbound::MAX_PICTURE_TERMINAL_ERRORS_PER_SESSION;
use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;

const MAX_PENDING_PICTURE_CANCELS: usize = MAX_REGISTERED_DEVICES * CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE;

struct ActivePictureRelay {
    relay_request_id: u64,
    client_conn_id: u64,
    client_device_id: String,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    expected_seq: u32,
    bytes_relayed: usize,
    started_at: Instant,
}

struct PendingPictureCancel {
    node: String,
    panel: String,
    relay_request: u64,
    subscriber: u64,
}

/// RAM-only per-hub relay state for `conversation-pictures-v1`.
pub(crate) struct ConversationPictureRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActivePictureRelay>,
    by_client_key: HashMap<(u64, u64), u64>,
    in_flight_per_device: HashMap<String, usize>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    byte_windows: HashMap<String, (Instant, usize)>,
    pending_cancels: VecDeque<PendingPictureCancel>,
    pending_cancel_ids: HashSet<u64>,
}

impl Default for ConversationPictureRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            by_relay_id: HashMap::new(),
            by_client_key: HashMap::new(),
            in_flight_per_device: HashMap::new(),
            rate_windows: HashMap::new(),
            byte_windows: HashMap::new(),
            pending_cancels: VecDeque::new(),
            pending_cancel_ids: HashSet::new(),
        }
    }
}

impl ConversationPictureRelayState {
    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.by_relay_id.contains_key(&id) {
                return id;
            }
        }
    }

    fn device_in_flight(&self, device_id: &str) -> usize {
        self.in_flight_per_device.get(device_id).copied().unwrap_or(0)
    }

    fn session_in_flight(&self, cid: u64) -> usize {
        self.by_relay_id.values().filter(|r| r.client_conn_id == cid).count()
    }

    fn inc_in_flight(&mut self, device_id: &str) {
        let count = self.in_flight_per_device.entry(device_id.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn dec_in_flight(&mut self, device_id: &str) {
        if let Some(count) = self.in_flight_per_device.get_mut(device_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.in_flight_per_device.remove(device_id);
            }
        }
    }

    fn check_and_record_rate(&mut self, device_id: &str, now: Instant) -> bool {
        let window = Duration::from_secs(CONVERSATION_PICTURE_RATE_WINDOW_SECS);
        self.rate_windows.retain(|_, hits| {
            while hits
                .front()
                .is_some_and(|&t| now.saturating_duration_since(t) >= window)
            {
                hits.pop_front();
            }
            !hits.is_empty()
        });
        if !self.rate_windows.contains_key(device_id) && self.rate_windows.len() >= MAX_REGISTERED_DEVICES {
            return false;
        }
        let hits = self.rate_windows.entry(device_id.to_owned()).or_default();
        if hits.len() >= CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW {
            return false;
        }
        hits.push_back(now);
        true
    }

    fn check_and_record_bytes(&mut self, device_id: &str, bytes: usize, now: Instant) -> bool {
        let one_sec = Duration::from_secs(1);
        self.byte_windows
            .retain(|_, (start, _)| now.saturating_duration_since(*start) < one_sec);
        if !self.byte_windows.contains_key(device_id) && self.byte_windows.len() >= MAX_REGISTERED_DEVICES {
            return false;
        }
        let entry = self.byte_windows.entry(device_id.to_owned()).or_insert((now, 0));
        if now.saturating_duration_since(entry.0) >= one_sec {
            *entry = (now, 0);
        }
        if entry.1.saturating_add(bytes) > CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE {
            return false;
        }
        entry.1 = entry.1.saturating_add(bytes);
        true
    }

    fn remove_relay(&mut self, relay_id: u64) -> Option<ActivePictureRelay> {
        let relay = self.by_relay_id.remove(&relay_id)?;
        self.by_client_key
            .remove(&(relay.client_conn_id, relay.client_request_id));
        self.dec_in_flight(&relay.client_device_id);
        Some(relay)
    }

    fn remove_device_buckets(&mut self, device_id: &str) {
        self.in_flight_per_device.remove(device_id);
        self.rate_windows.remove(device_id);
        self.byte_windows.remove(device_id);
    }

    fn defer_cancel(&mut self, cancel: PendingPictureCancel) {
        if self.pending_cancels.len() >= MAX_PENDING_PICTURE_CANCELS {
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
    pub(crate) fn active_relay_count(&self) -> usize {
        self.by_relay_id.len()
    }
}

fn node_supports_conversation_pictures(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&conn_id)?;
    if slot.disconnect.load(Ordering::Acquire) || !has_conversation_pictures_capabilities(&slot.capabilities) {
        return None;
    }
    Some(conn_id)
}

/// Queue an error chunk for an immediately rejected request (no active relay created).
/// Returns `false` if the away session's bounded reject-error lane is full, signalling
/// the caller to close the away session rather than dropping the error silently.
fn send_reject_error_to_client(
    st: &mut HubState,
    cid: u64,
    node_id: String,
    panel_id: String,
    request_id: u64,
    outcome: ConversationPictureOutcome,
) -> bool {
    let Some(slot) = st.sessions.get_mut(&cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire) {
        return true;
    }
    let queued = slot
        .conversation
        .pictures
        .try_enqueue_reject_error(conversation_picture_error_chunk(
            node_id, panel_id, request_id, 0, outcome,
        ));
    if queued {
        slot.wake();
    }
    queued
}

fn send_or_defer_cancel_to_node(st: &mut HubState, relay: &ActivePictureRelay) {
    let Some(node_cid) = node_supports_conversation_pictures(st, &relay.node_id) else {
        return;
    };
    let queued = st.sessions.get_mut(&node_cid).is_some_and(|node_slot| {
        node_slot.try_push_control(EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
            node_id: relay.node_id.clone(),
            panel_id: relay.panel_id.clone(),
            request_id: relay.relay_request_id,
            subscriber_id: relay.client_conn_id,
        }))
    });
    if !queued {
        st.conversations.pictures.defer_cancel(PendingPictureCancel {
            node: relay.node_id.clone(),
            panel: relay.panel_id.clone(),
            relay_request: relay.relay_request_id,
            subscriber: relay.client_conn_id,
        });
    }
}

/// End an active relay, optionally notify the home, and enqueue a guaranteed terminal error
/// chunk for the away session (dropping any unsent `Ok` data chunks for that request).
fn end_relay_with_error(st: &mut HubState, relay_id: u64, outcome: ConversationPictureOutcome, cancel_home: bool) {
    let Some(removed) = st.conversations.pictures.remove_relay(relay_id) else {
        return;
    };
    if cancel_home {
        send_or_defer_cancel_to_node(st, &removed);
    }
    if let Some(slot) = st.sessions.get_mut(&removed.client_conn_id)
        && !slot.disconnect.load(Ordering::Acquire)
    {
        slot.conversation
            .pictures
            .enqueue_relay_terminal_error(conversation_picture_error_chunk(
                removed.node_id,
                removed.panel_id,
                removed.client_request_id,
                0,
                outcome,
            ));
        slot.wake();
    }
}

/// End an active relay whose away outcome is moot (away cancel, unsubscribe, disconnect, or
/// revocation), dropping any unsent data chunks and sending or deferring a cancel to the home.
fn end_relay_moot(st: &mut HubState, relay_id: u64) {
    let Some(removed) = st.conversations.pictures.remove_relay(relay_id) else {
        return;
    };
    if let Some(slot) = st.sessions.get_mut(&removed.client_conn_id) {
        slot.conversation
            .pictures
            .drop_request_data_chunks(removed.client_request_id);
    }
    send_or_defer_cancel_to_node(st, &removed);
}

/// Flush any deferred `ConversationPictureCancel` frames toward `node_id`.
pub(crate) fn flush_pending_picture_cancels(st: &mut HubState, node_id: &str) {
    let Some(target_conn) = node_supports_conversation_pictures(st, node_id) else {
        return;
    };
    let mut deferred_remaining = VecDeque::new();
    while let Some(item) = st.conversations.pictures.pending_cancels.pop_front() {
        if item.node != node_id {
            deferred_remaining.push_back(item);
            continue;
        }
        let queued = st.sessions.get_mut(&target_conn).is_some_and(|node_slot| {
            node_slot.try_push_control(EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
                node_id: item.node.clone(),
                panel_id: item.panel.clone(),
                request_id: item.relay_request,
                subscriber_id: item.subscriber,
            }))
        });
        if queued {
            st.conversations.pictures.pending_cancel_ids.remove(&item.relay_request);
        } else {
            deferred_remaining.push_back(item);
            break;
        }
    }
    while let Some(item) = st.conversations.pictures.pending_cancels.pop_front() {
        deferred_remaining.push_back(item);
    }
    st.conversations.pictures.pending_cancels = deferred_remaining;
}

/// Handle an inbound `ConversationPictureRequest` from an away session.
pub(crate) fn handle_conversation_picture_request(
    st: &mut HubState,
    cid: u64,
    mut req: ConversationPictureRequest,
    now: Instant,
) -> bool {
    sweep_expired_picture_relays(st, now);

    let (device_id, client_capable, is_subscribed, session_has_terminal_room, session_has_data_room) = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        let key = (req.node_id.clone(), req.panel_id.clone());
        let reserved = st
            .conversations
            .pictures
            .session_in_flight(cid)
            .saturating_add(slot.conversation.pictures.terminal_error_len());
        (
            slot.device_id.clone(),
            has_conversation_pictures_capabilities(&slot.capabilities),
            slot.conversation.has_subscription(&key),
            reserved < MAX_PICTURE_TERMINAL_ERRORS_PER_SESSION,
            slot.conversation.pictures.has_data_headroom(),
        )
    };

    if !client_capable || !is_subscribed {
        return send_reject_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            req.request_id,
            ConversationPictureOutcome::NotAllowed,
        );
    }

    let Some(node_cid) = node_supports_conversation_pictures(st, &req.node_id) else {
        let outcome = if st.active_node_conn.contains_key(&req.node_id) {
            ConversationPictureOutcome::NotAllowed
        } else {
            ConversationPictureOutcome::NotFound
        };
        return send_reject_error_to_client(st, cid, req.node_id, req.panel_id, req.request_id, outcome);
    };

    if st
        .conversations
        .pictures
        .by_client_key
        .contains_key(&(cid, req.request_id))
        || st.conversations.pictures.device_in_flight(&device_id) >= CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE
        || !session_has_terminal_room
        || !session_has_data_room
        || !st.conversations.pictures.check_and_record_rate(&device_id, now)
    {
        return send_reject_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            req.request_id,
            ConversationPictureOutcome::Busy,
        );
    }

    let client_request_id = req.request_id;
    let stream_epoch = req.stream_epoch;
    let relay_id = st.conversations.pictures.alloc_relay_id();
    req.request_id = relay_id;
    req.subscriber_id = cid;

    let queued = st
        .sessions
        .get_mut(&node_cid)
        .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationPictureRequest(req.clone())));
    if !queued {
        return send_reject_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            client_request_id,
            ConversationPictureOutcome::Busy,
        );
    }

    st.conversations.pictures.inc_in_flight(&device_id);
    st.conversations
        .pictures
        .by_client_key
        .insert((cid, client_request_id), relay_id);
    st.conversations.pictures.by_relay_id.insert(
        relay_id,
        ActivePictureRelay {
            relay_request_id: relay_id,
            client_conn_id: cid,
            client_device_id: device_id,
            client_request_id,
            node_id: req.node_id,
            panel_id: req.panel_id,
            stream_epoch,
            expected_seq: 0,
            bytes_relayed: 0,
            started_at: now,
        },
    );
    true
}

/// Handle an inbound `ConversationPictureChunk` from a home node.
pub(crate) fn handle_conversation_picture_chunk(
    st: &mut HubState,
    owned: Option<&str>,
    mut chunk: ConversationPictureChunk,
    now: Instant,
) -> bool {
    let Some(node_id) = owned else {
        return false;
    };
    if chunk.node_id != node_id {
        return false;
    }
    let Some(relay) = st.conversations.pictures.by_relay_id.get(&chunk.request_id) else {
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
    let client_dev = relay.client_device_id.clone();
    let expected_seq = relay.expected_seq;
    let next_bytes = relay.bytes_relayed.saturating_add(chunk.data.len());
    let outcome =
        ConversationPictureOutcome::try_from(chunk.outcome).unwrap_or(ConversationPictureOutcome::Unspecified);

    if outcome != ConversationPictureOutcome::Ok {
        let terminal = if outcome == ConversationPictureOutcome::Unspecified {
            ConversationPictureOutcome::NotFound
        } else {
            outcome
        };
        end_relay_with_error(st, relay_id, terminal, false);
        return true;
    }

    let invalid_seq_or_size = chunk.seq != expected_seq
        || next_bytes > CONVERSATION_PICTURE_MAX_BYTES
        || (!chunk.last && chunk.seq.saturating_add(1) >= CONVERSATION_PICTURE_MAX_CHUNKS);
    if invalid_seq_or_size {
        end_relay_with_error(st, relay_id, ConversationPictureOutcome::TooLarge, true);
        return true;
    }

    let client_state = st.sessions.get(&client_cid).map(|slot| {
        (
            !slot.disconnect.load(Ordering::Acquire),
            slot.conversation.pictures.can_accept_data_chunk(chunk.data.len()),
        )
    });
    match client_state {
        None | Some((false, _)) => {
            end_relay_moot(st, relay_id);
            return true;
        }
        Some((true, false)) => {
            end_relay_with_error(st, relay_id, ConversationPictureOutcome::Busy, true);
            return true;
        }
        Some((true, true)) => {}
    }

    if !st
        .conversations
        .pictures
        .check_and_record_bytes(&client_dev, chunk.data.len(), now)
    {
        end_relay_with_error(st, relay_id, ConversationPictureOutcome::Busy, true);
        return true;
    }

    let is_last = chunk.last;
    chunk.request_id = client_req_id;
    chunk.subscriber_id = 0;
    let queued = st.sessions.get_mut(&client_cid).is_some_and(|client_slot| {
        let ok = client_slot.conversation.pictures.try_enqueue_data_chunk(chunk);
        if ok {
            client_slot.wake();
        }
        ok
    });
    if !queued {
        end_relay_with_error(st, relay_id, ConversationPictureOutcome::Busy, true);
        return true;
    }

    if is_last {
        let _ = st.conversations.pictures.remove_relay(relay_id);
    } else if let Some(relay_mut) = st.conversations.pictures.by_relay_id.get_mut(&relay_id) {
        relay_mut.expected_seq = relay_mut.expected_seq.saturating_add(1);
        relay_mut.bytes_relayed = next_bytes;
    }
    true
}

/// Handle an inbound `ConversationPictureCancel` from an away session.
pub(crate) fn handle_conversation_picture_cancel(
    st: &mut HubState,
    cid: u64,
    cancel: &ConversationPictureCancel,
) -> bool {
    if st.sessions.get(&cid).is_some_and(|slot| slot.node_id.is_some()) {
        return false;
    }
    if let Some(&relay_id) = st.conversations.pictures.by_client_key.get(&(cid, cancel.request_id)) {
        end_relay_moot(st, relay_id);
    }
    true
}

pub(crate) fn on_node_disconnect_pictures(st: &mut HubState, node_id: &str) {
    st.conversations.pictures.clear_pending_cancels_for_node(node_id);
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.node_id == node_id).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationPictureOutcome::NotFound, false);
    }
}

pub(crate) fn on_client_disconnect_pictures(st: &mut HubState, cid: u64) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.client_conn_id == cid).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
}

pub(crate) fn on_panel_unsubscribed_pictures(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            (r.client_conn_id == cid && r.node_id == node_id && r.panel_id == panel_id).then_some(id)
        })
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.conversation.pictures.drop_panel_data_chunks(node_id, panel_id);
    }
}

/// End all active picture relays for `(cid, node_id, panel_id)` when the home closes the panel
/// or transitions it to a fallback, cancelling on the home and delivering `NotFound` to the
/// away session.
pub(crate) fn on_panel_closed_pictures(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            (r.client_conn_id == cid && r.node_id == node_id && r.panel_id == panel_id).then_some(id)
        })
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationPictureOutcome::NotFound, true);
    }
}

/// Belt-and-suspenders sweep during catalog pruning: end any active picture relay whose target
/// panel is no longer present in `st.panel_heads`.
pub(crate) fn prune_orphan_picture_relays(st: &mut HubState) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (!st.panel_heads.contains_key(&(r.node_id.clone(), r.panel_id.clone()))).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationPictureOutcome::NotFound, true);
    }
}

/// End any active picture relays for `(cid, node_id, panel_id)` targeting an older stream epoch.
pub(crate) fn on_panel_epoch_changed_pictures(
    st: &mut HubState,
    cid: u64,
    node_id: &str,
    panel_id: &str,
    new_epoch: u64,
) {
    if new_epoch == 0 {
        return;
    }
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| {
            (r.client_conn_id == cid && r.node_id == node_id && r.panel_id == panel_id && r.stream_epoch != new_epoch)
                .then_some(id)
        })
        .collect();
    for id in relay_ids {
        end_relay_with_error(st, id, ConversationPictureOutcome::NotFound, true);
    }
}

pub(crate) fn on_device_revoked_pictures(st: &mut HubState, dev_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.client_device_id == dev_id).then_some(id))
        .collect();
    for id in relay_ids {
        end_relay_moot(st, id);
    }
    st.conversations.pictures.remove_device_buckets(dev_id);
}

pub(crate) fn sweep_expired_picture_relays(st: &mut HubState, now: Instant) {
    let timeout = Duration::from_secs(CONVERSATION_PICTURE_REQUEST_TIMEOUT_SECS);
    let expired: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (now.saturating_duration_since(r.started_at) >= timeout).then_some(id))
        .collect();
    for id in expired {
        end_relay_with_error(st, id, ConversationPictureOutcome::Busy, true);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use horizon_sync_protocol::{
        CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1,
        CONVERSATION_PICTURE_CHUNK_BYTES, ConversationPictureFormat, ConversationSubscribe, DeviceRole, Ping,
        SyncEnvelope,
    };

    use super::*;
    use crate::auth::{AuthRateLimiter, AuthenticatedDevice};
    use crate::browser::BrowserFrameCache;
    use crate::conversation::{ConversationRelayState, handle_conversation_subscribe, on_client_disconnect};
    use crate::device::DeviceFrameCache;
    use crate::folder_list::FolderListRelayState;
    use crate::network_share::NetworkShareState;
    use crate::panel_file::PanelFileRelayState;
    use crate::session::SessionSlot;
    use crate::store::PanelHead;
    use crate::{DeviceInfo, HubConfig, HubStore};

    fn pic_caps() -> HashSet<String> {
        [
            CAPABILITY_CONVERSATION_V1.to_owned(),
            CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
            CAPABILITY_CONVERSATION_PICTURES_V1.to_owned(),
        ]
        .into_iter()
        .collect()
    }

    fn make_slot(device_id: &str, node_id: Option<&str>, caps: HashSet<String>) -> (SessionSlot, mio::Poll) {
        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
        let auth = AuthenticatedDevice {
            info: DeviceInfo {
                device_id: device_id.into(),
                display_name: device_id.into(),
                role: DeviceRole::Full,
                node_id: node_id.unwrap_or_default().into(),
                created_at_ms: 1,
                revoked_at_ms: None,
                last_seen_ms: 1,
            },
            token_sha256: [0u8; 32],
        };
        let slot = SessionSlot::new(
            &auth,
            device_id.into(),
            node_id.map(str::to_owned),
            caps,
            crate::session::SessionClientInfo::unknown(),
            Arc::new(AtomicBool::new(false)),
            waker,
        );
        (slot, poll)
    }

    fn make_hub_state() -> (tempfile::TempDir, HubState, mio::Poll, mio::Poll) {
        let dir = tempfile::tempdir().expect("dir");
        let cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
        let store = HubStore::open(&cfg.db_path).expect("store");
        let (node_slot, node_poll) = make_slot("home-dev", Some("node-1"), pic_caps());
        let (away_slot, away_poll) = make_slot("away-dev", None, pic_caps());
        let mut sessions = HashMap::new();
        sessions.insert(1, node_slot);
        sessions.insert(2, away_slot);
        let mut active_node_conn = HashMap::new();
        active_node_conn.insert("node-1".into(), 1);
        let mut panel_heads = HashMap::new();
        panel_heads.insert(("node-1".into(), "panel-1".into()), PanelHead::default());
        let mut st = HubState {
            store,
            limiter: AuthRateLimiter::default(),
            config: cfg,
            next_conn_id: 3,
            sessions,
            active_node_conn,
            panel_heads,
            staged_logs: Vec::new(),
            staged_screens: HashMap::new(),
            browser_frames: BrowserFrameCache::default(),
            browser_demands: HashMap::new(),
            browser_key_frames: HashMap::new(),
            device_frames: DeviceFrameCache::default(),
            device_demands: HashMap::new(),
            device_key_frames: HashMap::new(),
            panel_files: PanelFileRelayState::default(),
            folder_lists: FolderListRelayState::default(),
            repo_clones: crate::repo_clone::RepoCloneRelayState::default(),
            network_share: NetworkShareState::default(),
            conversations: ConversationRelayState::default(),
        };
        assert!(handle_conversation_subscribe(
            &mut st,
            2,
            ConversationSubscribe {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                last_revision: 0,
                subscriber_id: 0,
                stream_epoch: 1,
            },
            Instant::now(),
        ));
        // Drain the forwarded subscribe from the home control_queue.
        st.sessions.get_mut(&1).expect("node").control_queue.clear();
        (dir, st, node_poll, away_poll)
    }

    fn req(id: u64) -> ConversationPictureRequest {
        ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: id,
            subscriber_id: 0,
            stream_epoch: 1,
            revision: 1,
            block_id: 1,
            embed_index: 0,
            max_side: 0,
        }
    }

    fn drain_away_chunks(st: &mut HubState) -> Vec<ConversationPictureChunk> {
        let mut out: Vec<SyncEnvelope> = Vec::new();
        st.sessions
            .get_mut(&2)
            .expect("away")
            .conversation
            .pictures
            .drain_outbound(128, &mut out);
        out.into_iter()
            .filter_map(|e| match e.payload {
                Some(EnvelopePayload::ConversationPictureChunk(c)) => Some(c),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sweep_expired_picture_relays_cancels_home_frees_slot_and_sends_busy() {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        let t0 = Instant::now();
        assert!(handle_conversation_picture_request(&mut st, 2, req(10), t0));
        assert_eq!(st.conversations.pictures.active_relay_count(), 1);
        assert_eq!(st.conversations.pictures.device_in_flight("away-dev"), 1);
        st.sessions.get_mut(&1).expect("node").control_queue.clear();

        // 14 s: still active.
        sweep_expired_picture_relays(
            &mut st,
            t0 + Duration::from_secs(CONVERSATION_PICTURE_REQUEST_TIMEOUT_SECS - 1),
        );
        assert_eq!(st.conversations.pictures.active_relay_count(), 1);

        // 15 s: evicted, home gets cancel, away gets guaranteed Busy.
        sweep_expired_picture_relays(
            &mut st,
            t0 + Duration::from_secs(CONVERSATION_PICTURE_REQUEST_TIMEOUT_SECS),
        );
        assert_eq!(st.conversations.pictures.active_relay_count(), 0);
        assert_eq!(st.conversations.pictures.device_in_flight("away-dev"), 0);
        assert!(matches!(
            st.sessions.get(&1).expect("node").control_queue.front(),
            Some(SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationPictureCancel(c))
            }) if c.panel_id == "panel-1"
        ));
        let chunks = drain_away_chunks(&mut st);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].request_id, 10);
        assert_eq!(chunks[0].outcome, ConversationPictureOutcome::Busy as i32);
        assert!(chunks[0].last);
    }

    #[test]
    fn deferred_picture_cancel_flushes_once_home_control_queue_drains() {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        let t0 = Instant::now();
        assert!(handle_conversation_picture_request(&mut st, 2, req(20), t0));
        let relay_id = *st.conversations.pictures.by_client_key.get(&(2, 20)).expect("relay");

        // Fill home's control_queue so the cancel cannot fit immediately.
        let node = st.sessions.get_mut(&1).expect("node");
        while node.try_push_control(EnvelopePayload::Ping(Ping { seq: 1, sent_at_ms: 1 })) {}

        assert!(handle_conversation_picture_cancel(
            &mut st,
            2,
            &ConversationPictureCancel {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: 20,
                subscriber_id: 0,
            }
        ));
        assert_eq!(st.conversations.pictures.active_relay_count(), 0);
        assert!(st.conversations.pictures.has_pending_cancels());

        // Drain home's control_queue and flush deferred cancels.
        st.sessions.get_mut(&1).expect("node").control_queue.clear();
        flush_pending_picture_cancels(&mut st, "node-1");
        assert!(!st.conversations.pictures.has_pending_cancels());
        assert!(matches!(
            st.sessions.get(&1).expect("node").control_queue.front(),
            Some(SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationPictureCancel(c))
            }) if c.request_id == relay_id
        ));
    }

    #[test]
    fn client_disconnect_with_empty_subscriptions_still_cancels_active_relays() {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        let t0 = Instant::now();
        assert!(handle_conversation_picture_request(&mut st, 2, req(30), t0));
        st.sessions.get_mut(&1).expect("node").control_queue.clear();

        // Simulate unregister_session when take_subscriptions() returned empty.
        on_client_disconnect(&mut st, 2, "away-dev", Vec::new());
        assert_eq!(st.conversations.pictures.active_relay_count(), 0);
        assert_eq!(st.conversations.pictures.device_in_flight("away-dev"), 0);
        assert!(matches!(
            st.sessions.get(&1).expect("node").control_queue.front(),
            Some(SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationPictureCancel(_))
            })
        ));
    }

    #[test]
    fn byte_rate_limit_cancels_home_sends_busy_and_frees_slot() {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        let t0 = Instant::now();

        // Relay 16 * 256 KiB = 4 MiB in 1 second across 4 requests (4 chunks each), draining away
        // after each request so PictureOutboundQueue does not fill first.
        for req_id in 1..=4u64 {
            assert!(handle_conversation_picture_request(&mut st, 2, req(req_id), t0));
            let relay_id = *st
                .conversations
                .pictures
                .by_client_key
                .get(&(2, req_id))
                .expect("relay");
            for seq in 0..4u32 {
                assert!(handle_conversation_picture_chunk(
                    &mut st,
                    Some("node-1"),
                    ConversationPictureChunk {
                        node_id: "node-1".into(),
                        panel_id: "panel-1".into(),
                        request_id: relay_id,
                        subscriber_id: 2,
                        seq,
                        data: vec![0x11; CONVERSATION_PICTURE_CHUNK_BYTES],
                        last: seq == 3,
                        total_bytes: u32::try_from(CONVERSATION_PICTURE_CHUNK_BYTES * 4).expect("u32"),
                        original_width: 100,
                        original_height: 100,
                        encoded_width: 100,
                        encoded_height: 100,
                        format: ConversationPictureFormat::Png as i32,
                        outcome: ConversationPictureOutcome::Ok as i32,
                    },
                    t0,
                ));
            }
            let _ = drain_away_chunks(&mut st);
        }

        // 5th request in the same second: its first chunk exceeds 4 MiB/s -> Busy + cancel.
        assert!(handle_conversation_picture_request(&mut st, 2, req(5), t0));
        let relay_id = *st.conversations.pictures.by_client_key.get(&(2, 5)).expect("relay");
        st.sessions.get_mut(&1).expect("node").control_queue.clear();
        assert!(handle_conversation_picture_chunk(
            &mut st,
            Some("node-1"),
            ConversationPictureChunk {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: relay_id,
                subscriber_id: 2,
                seq: 0,
                data: vec![0x22; 1024],
                last: true,
                total_bytes: 1024,
                original_width: 100,
                original_height: 100,
                encoded_width: 100,
                encoded_height: 100,
                format: ConversationPictureFormat::Png as i32,
                outcome: ConversationPictureOutcome::Ok as i32,
            },
            t0,
        ));
        assert_eq!(st.conversations.pictures.active_relay_count(), 0);
        assert!(matches!(
            st.sessions.get(&1).expect("node").control_queue.front(),
            Some(SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationPictureCancel(c))
            }) if c.request_id == relay_id
        ));
        let chunks = drain_away_chunks(&mut st);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].request_id, 5);
        assert_eq!(chunks[0].outcome, ConversationPictureOutcome::Busy as i32);
    }

    #[test]
    fn reject_error_lane_overflow_closes_away_session_instead_of_silent_drop() {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        let t0 = Instant::now();
        // Send 64 unsubscribed requests without draining -> all 64 queued as NotAllowed.
        for req_id in 1..=64u64 {
            let mut bad = req(req_id);
            bad.panel_id = "panel-unsubscribed".into();
            assert!(handle_conversation_picture_request(&mut st, 2, bad, t0));
        }
        // 65th rejected request overflows the bounded reject lane -> returns false (close session).
        let mut bad = req(65);
        bad.panel_id = "panel-unsubscribed".into();
        assert!(!handle_conversation_picture_request(&mut st, 2, bad, t0));
    }
}
