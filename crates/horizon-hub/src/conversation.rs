use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_V1, CONVERSATION_CONTROL_RATE_WINDOW_SECS, ConversationDelta, ConversationFallback,
    ConversationFallbackReason, ConversationFull, ConversationResync, ConversationSubscribe, ConversationUnsubscribe,
    EnvelopePayload, MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW, MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, SyncEnvelope,
};

use crate::server::HubState;

pub(crate) type PanelKey = (String, String);

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

/// Per-session RAM-only conversation subscription and bounded outbound queue state.
///
/// The hub writes zero conversation state to SQLite.
#[derive(Default)]
pub(crate) struct ConversationSlotState {
    subscriptions: HashMap<PanelKey, u64>,
    outbound: VecDeque<SyncEnvelope>,
    control_hits: VecDeque<Instant>,
}

impl ConversationSlotState {
    pub(crate) fn has_outbound(&self) -> bool {
        !self.outbound.is_empty()
    }

    pub(crate) fn drain_outbound(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) {
        for _ in 0..max {
            let Some(env) = self.outbound.pop_front() else {
                break;
            };
            out.push(env);
        }
    }

    pub(crate) fn take_subscriptions(&mut self) -> Vec<PanelKey> {
        self.outbound.clear();
        self.subscriptions.drain().map(|(k, _)| k).collect()
    }

    fn check_control_rate(&mut self, now: Instant) -> bool {
        let window = Duration::from_secs(CONVERSATION_CONTROL_RATE_WINDOW_SECS);
        while self
            .control_hits
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) >= window)
        {
            self.control_hits.pop_front();
        }
        if self.control_hits.len() >= MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW {
            return false;
        }
        self.control_hits.push_back(now);
        true
    }

    fn enqueue_outbound(&mut self, key: &PanelKey, payload: EnvelopePayload) {
        if self.outbound.len() >= MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION {
            // Drop older queued deltas or full chunks for this panel first so slow receivers
            // stay strictly bounded and recover via resync on the resulting revision gap.
            self.outbound
                .retain(|env| !matches_panel_data(env.payload.as_ref(), key));
            if self.outbound.len() >= MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION {
                self.outbound.pop_front();
            }
        }
        self.outbound.push_back(env_of(payload));
    }

    fn drop_panel_outbound(&mut self, key: &PanelKey) {
        self.outbound
            .retain(|env| !matches_panel_any(env.payload.as_ref(), key));
    }
}

fn matches_panel_data(payload: Option<&EnvelopePayload>, key: &PanelKey) -> bool {
    match payload {
        Some(EnvelopePayload::ConversationFull(m)) => m.node_id == key.0 && m.panel_id == key.1,
        Some(EnvelopePayload::ConversationDelta(m)) => m.node_id == key.0 && m.panel_id == key.1,
        _ => false,
    }
}

fn matches_panel_any(payload: Option<&EnvelopePayload>, key: &PanelKey) -> bool {
    matches_panel_data(payload, key)
        || matches!(
            payload,
            Some(EnvelopePayload::ConversationFallback(m)) if m.node_id == key.0 && m.panel_id == key.1
        )
}

fn node_supports_conversation(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&conn_id)?;
    if slot.disconnect.load(Ordering::Acquire) || !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1) {
        return None;
    }
    Some(conn_id)
}

fn push_fallback_to_client(
    st: &mut HubState,
    cid: u64,
    node_id: String,
    panel_id: String,
    reason: ConversationFallbackReason,
) {
    if let Some(slot) = st.sessions.get_mut(&cid) {
        let key = (node_id.clone(), panel_id.clone());
        slot.conversation.enqueue_outbound(
            &key,
            EnvelopePayload::ConversationFallback(ConversationFallback {
                node_id,
                panel_id,
                subscriber_id: 0,
                reason: reason as i32,
            }),
        );
        slot.wake();
    }
}

pub(crate) fn handle_conversation_subscribe(
    st: &mut HubState,
    cid: u64,
    mut sub: ConversationSubscribe,
    now: Instant,
) -> bool {
    let key = (sub.node_id.clone(), sub.panel_id.clone());
    let allowed = {
        let Some(slot) = st.sessions.get_mut(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1) {
            return true;
        }
        if !slot.conversation.check_control_rate(now) {
            return true;
        }
        let is_existing = slot.conversation.subscriptions.contains_key(&key);
        if !is_existing && slot.conversation.subscriptions.len() >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE {
            return true;
        }
        is_existing || st.panel_heads.contains_key(&key)
    };

    if !allowed {
        push_fallback_to_client(
            st,
            cid,
            sub.node_id,
            sub.panel_id,
            ConversationFallbackReason::PanelClosed,
        );
        return true;
    }

    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.conversation.subscriptions.insert(key.clone(), sub.last_revision);
    }

    if let Some(node_cid) = node_supports_conversation(st, &sub.node_id) {
        sub.subscriber_id = cid;
        if let Some(node_slot) = st.sessions.get_mut(&node_cid) {
            node_slot.push_control(EnvelopePayload::ConversationSubscribe(sub));
        }
    } else if st.active_node_conn.contains_key(&sub.node_id) {
        // Home node is online without `conversation-v1`: never forward unknown frames to it.
        push_fallback_to_client(
            st,
            cid,
            sub.node_id,
            sub.panel_id,
            ConversationFallbackReason::Unavailable,
        );
    }
    true
}

pub(crate) fn handle_conversation_unsubscribe(
    st: &mut HubState,
    cid: u64,
    mut unsub: ConversationUnsubscribe,
    now: Instant,
) -> bool {
    let key = (unsub.node_id.clone(), unsub.panel_id.clone());
    let removed = {
        let Some(slot) = st.sessions.get_mut(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !slot.conversation.check_control_rate(now) {
            return true;
        }
        slot.conversation.drop_panel_outbound(&key);
        slot.conversation.subscriptions.remove(&key).is_some()
    };

    if removed && let Some(node_cid) = node_supports_conversation(st, &unsub.node_id) {
        unsub.subscriber_id = cid;
        if let Some(node_slot) = st.sessions.get_mut(&node_cid) {
            node_slot.push_control(EnvelopePayload::ConversationUnsubscribe(unsub));
        }
    }
    true
}

pub(crate) fn handle_conversation_resync(
    st: &mut HubState,
    cid: u64,
    mut resync: ConversationResync,
    now: Instant,
) -> bool {
    let key = (resync.node_id.clone(), resync.panel_id.clone());
    let subscribed = {
        let Some(slot) = st.sessions.get_mut(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1) {
            return true;
        }
        if !slot.conversation.check_control_rate(now) {
            return true;
        }
        if let Some(rev) = slot.conversation.subscriptions.get_mut(&key) {
            *rev = resync.last_revision;
            true
        } else {
            false
        }
    };

    if !subscribed {
        return true;
    }

    if let Some(node_cid) = node_supports_conversation(st, &resync.node_id) {
        resync.subscriber_id = cid;
        if let Some(node_slot) = st.sessions.get_mut(&node_cid) {
            node_slot.push_control(EnvelopePayload::ConversationResync(resync));
        }
    } else if st.active_node_conn.contains_key(&resync.node_id) {
        push_fallback_to_client(
            st,
            cid,
            resync.node_id,
            resync.panel_id,
            ConversationFallbackReason::Unavailable,
        );
    }
    true
}

pub(crate) fn handle_conversation_full(st: &mut HubState, owned: Option<&str>, mut msg: ConversationFull) -> bool {
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let target_cid = msg.subscriber_id;
    let Some(slot) = st.sessions.get_mut(&target_cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire)
        || !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1)
        || !slot.conversation.subscriptions.contains_key(&key)
    {
        return true;
    }
    if msg.chunk_index + 1 == msg.chunk_count {
        slot.conversation.subscriptions.insert(key.clone(), msg.revision);
    }
    msg.subscriber_id = 0;
    slot.conversation
        .enqueue_outbound(&key, EnvelopePayload::ConversationFull(msg));
    slot.wake();
    true
}

pub(crate) fn handle_conversation_delta(st: &mut HubState, owned: Option<&str>, mut msg: ConversationDelta) -> bool {
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let target_cid = msg.subscriber_id;
    let Some(slot) = st.sessions.get_mut(&target_cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire)
        || !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1)
        || !slot.conversation.subscriptions.contains_key(&key)
    {
        return true;
    }
    slot.conversation.subscriptions.insert(key.clone(), msg.revision);
    msg.subscriber_id = 0;
    slot.conversation
        .enqueue_outbound(&key, EnvelopePayload::ConversationDelta(msg));
    slot.wake();
    true
}

pub(crate) fn handle_conversation_fallback(
    st: &mut HubState,
    owned: Option<&str>,
    mut msg: ConversationFallback,
) -> bool {
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    let target_cid = msg.subscriber_id;
    let Some(slot) = st.sessions.get_mut(&target_cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire)
        || !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1)
        || !slot.conversation.subscriptions.contains_key(&key)
    {
        return true;
    }
    msg.subscriber_id = 0;
    slot.conversation
        .enqueue_outbound(&key, EnvelopePayload::ConversationFallback(msg));
    slot.wake();
    true
}

pub(crate) fn sync_node_conversation_subscriptions(st: &mut HubState, node_id: &str) {
    let mut active: Vec<(u64, String, u64)> = Vec::new();
    for (&cid, slot) in &st.sessions {
        if slot.node_id.is_some()
            || slot.disconnect.load(Ordering::Acquire)
            || !slot.capabilities.contains(CAPABILITY_CONVERSATION_V1)
        {
            continue;
        }
        for ((nid, pid), &last_rev) in &slot.conversation.subscriptions {
            if nid == node_id {
                active.push((cid, pid.clone(), last_rev));
            }
        }
    }
    if active.is_empty() {
        return;
    }
    if let Some(node_cid) = node_supports_conversation(st, node_id) {
        if let Some(node_slot) = st.sessions.get_mut(&node_cid) {
            for (cid, panel_id, last_revision) in active {
                node_slot.push_control(EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
                    node_id: node_id.to_owned(),
                    panel_id,
                    last_revision,
                    subscriber_id: cid,
                }));
            }
        }
    } else {
        for (cid, panel_id, _) in active {
            push_fallback_to_client(
                st,
                cid,
                node_id.to_owned(),
                panel_id,
                ConversationFallbackReason::Unavailable,
            );
        }
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, cid: u64, subs: Vec<PanelKey>) {
    for (node_id, panel_id) in subs {
        if let Some(node_cid) = node_supports_conversation(st, &node_id)
            && let Some(node_slot) = st.sessions.get_mut(&node_cid)
        {
            node_slot.push_control(EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
                node_id,
                panel_id,
                subscriber_id: cid,
            }));
        }
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, dev_id: &str) {
    let mut revoked_subs: Vec<(u64, Vec<PanelKey>)> = Vec::new();
    for (&cid, slot) in &mut st.sessions {
        if slot.device_id == dev_id {
            let subs = slot.conversation.take_subscriptions();
            if !subs.is_empty() {
                revoked_subs.push((cid, subs));
            }
        }
    }
    for (cid, subs) in revoked_subs {
        on_client_disconnect(st, cid, subs);
    }
}

pub(crate) fn prune_conversation_state(st: &mut HubState) {
    let mut closed: Vec<(u64, PanelKey)> = Vec::new();
    for (&cid, slot) in &mut st.sessions {
        if slot.node_id.is_some() {
            continue;
        }
        slot.conversation.subscriptions.retain(|key, _| {
            if st.panel_heads.contains_key(key) {
                true
            } else {
                closed.push((cid, key.clone()));
                false
            }
        });
    }
    for (cid, (node_id, panel_id)) in closed {
        push_fallback_to_client(st, cid, node_id, panel_id, ConversationFallbackReason::PanelClosed);
    }
}
