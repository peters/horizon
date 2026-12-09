//! RAM-only hub relay for `conversation-pictures-v1`.
//!
//! Enforces frame direction, capability isolation, active conversation subscription,
//! per-device in-flight/request-rate/byte-rate limits, request ID rewriting, and
//! automatic cancellation toward the home node on leave, disconnect, or revocation.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CONVERSATION_PICTURE_MAX_BYTES, CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE,
    CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE, CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW,
    CONVERSATION_PICTURE_RATE_WINDOW_SECS, CONVERSATION_PICTURE_REQUEST_TIMEOUT_SECS, ConversationPictureCancel,
    ConversationPictureChunk, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, has_conversation_pictures_capabilities,
};

use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;

struct ActivePictureRelay {
    relay_request_id: u64,
    client_conn_id: u64,
    client_device_id: String,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    expected_seq: u32,
    bytes_relayed: usize,
    started_at: Instant,
}

/// RAM-only per-hub relay state for `conversation-pictures-v1`.
pub(crate) struct ConversationPictureRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActivePictureRelay>,
    by_client_key: HashMap<(u64, u64), u64>,
    in_flight_per_device: HashMap<String, usize>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    byte_windows: HashMap<String, (Instant, usize)>,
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
}

fn node_supports_conversation_pictures(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&conn_id)?;
    if slot.disconnect.load(Ordering::Acquire) || !has_conversation_pictures_capabilities(&slot.capabilities) {
        return None;
    }
    Some(conn_id)
}

fn send_error_to_client(
    st: &mut HubState,
    cid: u64,
    node_id: String,
    panel_id: String,
    request_id: u64,
    outcome: ConversationPictureOutcome,
) {
    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.push_control(EnvelopePayload::ConversationPictureChunk(
            conversation_picture_error_chunk(node_id, panel_id, request_id, 0, outcome),
        ));
    }
}

fn send_cancel_to_node(st: &mut HubState, relay: &ActivePictureRelay) {
    let Some(node_cid) = node_supports_conversation_pictures(st, &relay.node_id) else {
        return;
    };
    if let Some(node_slot) = st.sessions.get_mut(&node_cid) {
        let _ = node_slot.try_push_control(EnvelopePayload::ConversationPictureCancel(ConversationPictureCancel {
            node_id: relay.node_id.clone(),
            panel_id: relay.panel_id.clone(),
            request_id: relay.relay_request_id,
            subscriber_id: relay.client_conn_id,
        }));
    }
}

/// Handle an inbound `ConversationPictureRequest` from an away session.
pub(crate) fn handle_conversation_picture_request(
    st: &mut HubState,
    cid: u64,
    mut req: ConversationPictureRequest,
    now: Instant,
) -> bool {
    sweep_expired_picture_relays(st, now);

    let (device_id, client_capable, is_subscribed) = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        let key = (req.node_id.clone(), req.panel_id.clone());
        (
            slot.device_id.clone(),
            has_conversation_pictures_capabilities(&slot.capabilities),
            slot.conversation.has_subscription(&key),
        )
    };

    if !client_capable || !is_subscribed {
        send_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            req.request_id,
            ConversationPictureOutcome::NotAllowed,
        );
        return true;
    }

    let Some(node_cid) = node_supports_conversation_pictures(st, &req.node_id) else {
        let outcome = if st.active_node_conn.contains_key(&req.node_id) {
            ConversationPictureOutcome::NotAllowed
        } else {
            ConversationPictureOutcome::NotFound
        };
        send_error_to_client(st, cid, req.node_id, req.panel_id, req.request_id, outcome);
        return true;
    };

    if st
        .conversations
        .pictures
        .by_client_key
        .contains_key(&(cid, req.request_id))
        || st.conversations.pictures.device_in_flight(&device_id) >= CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE
        || !st.conversations.pictures.check_and_record_rate(&device_id, now)
    {
        send_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            req.request_id,
            ConversationPictureOutcome::Busy,
        );
        return true;
    }

    let client_request_id = req.request_id;
    let relay_id = st.conversations.pictures.alloc_relay_id();
    req.request_id = relay_id;
    req.subscriber_id = cid;

    let queued = st
        .sessions
        .get_mut(&node_cid)
        .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationPictureRequest(req.clone())));
    if !queued {
        send_error_to_client(
            st,
            cid,
            req.node_id,
            req.panel_id,
            client_request_id,
            ConversationPictureOutcome::Busy,
        );
        return true;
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
    let outcome =
        ConversationPictureOutcome::try_from(chunk.outcome).unwrap_or(ConversationPictureOutcome::Unspecified);

    if outcome == ConversationPictureOutcome::Ok {
        let expected_seq = relay.expected_seq;
        let next_bytes = relay.bytes_relayed.saturating_add(chunk.data.len());
        if chunk.seq != expected_seq || next_bytes > CONVERSATION_PICTURE_MAX_BYTES {
            if let Some(removed) = st.conversations.pictures.remove_relay(relay_id) {
                send_cancel_to_node(st, &removed);
            }
            send_error_to_client(
                st,
                client_cid,
                chunk.node_id,
                chunk.panel_id,
                client_req_id,
                ConversationPictureOutcome::TooLarge,
            );
            return true;
        }
        if !st
            .conversations
            .pictures
            .check_and_record_bytes(&client_dev, chunk.data.len(), now)
        {
            if let Some(removed) = st.conversations.pictures.remove_relay(relay_id) {
                send_cancel_to_node(st, &removed);
            }
            send_error_to_client(
                st,
                client_cid,
                chunk.node_id,
                chunk.panel_id,
                client_req_id,
                ConversationPictureOutcome::Busy,
            );
            return true;
        }
        if let Some(relay_mut) = st.conversations.pictures.by_relay_id.get_mut(&relay_id) {
            relay_mut.expected_seq = relay_mut.expected_seq.saturating_add(1);
            relay_mut.bytes_relayed = next_bytes;
        }
    }

    let is_last = chunk.last || outcome != ConversationPictureOutcome::Ok;
    if is_last {
        let _ = st.conversations.pictures.remove_relay(relay_id);
    }

    chunk.request_id = client_req_id;
    chunk.subscriber_id = 0;
    if let Some(client_slot) = st.sessions.get_mut(&client_cid) {
        client_slot.push_control(EnvelopePayload::ConversationPictureChunk(chunk));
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
    if let Some(&relay_id) = st.conversations.pictures.by_client_key.get(&(cid, cancel.request_id))
        && let Some(removed) = st.conversations.pictures.remove_relay(relay_id)
    {
        send_cancel_to_node(st, &removed);
    }
    true
}

pub(crate) fn on_node_disconnect_pictures(st: &mut HubState, node_id: &str) {
    let relay_ids: Vec<u64> = st
        .conversations
        .pictures
        .by_relay_id
        .iter()
        .filter_map(|(&id, r)| (r.node_id == node_id).then_some(id))
        .collect();
    for id in relay_ids {
        if let Some(removed) = st.conversations.pictures.remove_relay(id) {
            send_error_to_client(
                st,
                removed.client_conn_id,
                removed.node_id,
                removed.panel_id,
                removed.client_request_id,
                ConversationPictureOutcome::NotFound,
            );
        }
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
        if let Some(removed) = st.conversations.pictures.remove_relay(id) {
            send_cancel_to_node(st, &removed);
        }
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
        if let Some(removed) = st.conversations.pictures.remove_relay(id) {
            send_cancel_to_node(st, &removed);
        }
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
        if let Some(removed) = st.conversations.pictures.remove_relay(id) {
            send_cancel_to_node(st, &removed);
        }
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
        if let Some(removed) = st.conversations.pictures.remove_relay(id) {
            send_cancel_to_node(st, &removed);
            send_error_to_client(
                st,
                removed.client_conn_id,
                removed.node_id,
                removed.panel_id,
                removed.client_request_id,
                ConversationPictureOutcome::Busy,
            );
        }
    }
}
