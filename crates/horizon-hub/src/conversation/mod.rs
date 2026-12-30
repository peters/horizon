mod files;
mod history;
mod outbound;
mod picture_outbound;
mod pictures;

pub(crate) use self::files::{
    ConversationFileRelayState, FileOutboundQueue, handle_conversation_file_cancel, handle_conversation_file_chunk,
    handle_conversation_file_chunk_ack, handle_conversation_file_request, sweep_expired_file_relays,
};
pub(crate) use self::history::{
    ConversationHistoryRelayState, handle_conversation_history_page, handle_conversation_history_request,
};
pub(crate) use self::pictures::{
    ConversationPictureRelayState, handle_conversation_picture_cancel, handle_conversation_picture_chunk,
    handle_conversation_picture_request, sweep_expired_picture_relays,
};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_RESUME_V1, CONVERSATION_CONTROL_RATE_WINDOW_SECS, ConversationDelta, ConversationFallback,
    ConversationFallbackReason, ConversationFull, ConversationResync, ConversationSubscribe, ConversationTail,
    ConversationUnsubscribe, EnvelopePayload, MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, SyncEnvelope, has_conversation_epoch_capabilities,
};

use self::outbound::{ConversationOutboundQueue, PanelKey};
use self::picture_outbound::PictureOutboundQueue;
use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;

#[derive(Clone, Copy, Default)]
struct SubscriptionEntry {
    stream_epoch: u64,
    last_revision: u64,
    tail: Option<ConversationTail>,
    needs_home_subscribe: bool,
}

impl SubscriptionEntry {
    /// The away device holds this revision. A cursor of a tail is only valid with the first line
    /// of that tail, which the hub does not read from the document. So the hub keeps no such
    /// cursor, and the home answers a replay with a new tail.
    fn advance(&mut self, stream_epoch: u64, last_revision: u64) {
        (self.stream_epoch, self.last_revision) = if self.tail.is_some() {
            (0, 0)
        } else {
            (stream_epoch, last_revision)
        };
    }

    fn subscribe(&self, node_id: &str, panel_id: &str, subscriber_id: u64) -> EnvelopePayload {
        EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            last_revision: self.last_revision,
            subscriber_id,
            stream_epoch: self.stream_epoch,
            tail: self.tail,
        })
    }
}

/// Hub-wide RAM-only per-device conversation limits and deferred node control queue.
///
/// Mirrors [`crate::folder_list::FolderListRelayState`] and [`crate::panel_file::PanelFileRelayState`]:
/// subscription counts and control rate limits are tracked per authenticated `device_id` across all
/// of that device's sessions, and zero conversation state is written to SQLite.
#[derive(Default)]
pub(crate) struct ConversationRelayState {
    subscriptions_per_device: HashMap<String, usize>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    pending_unsubscribes: VecDeque<(String, String, u64)>,
    pending_unsub_set: HashSet<(String, String, u64)>,
    pub(crate) pictures: ConversationPictureRelayState,
    pub(crate) files: ConversationFileRelayState,
    pub(crate) history: ConversationHistoryRelayState,
    #[cfg(any(test, feature = "test-support"))]
    received_frames: usize,
    #[cfg(any(test, feature = "test-support"))]
    received_home_frames: usize,
}

impl ConversationRelayState {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn record_inbound_frame(&mut self, from_home: bool) {
        self.received_frames = self.received_frames.saturating_add(1);
        if from_home {
            self.received_home_frames = self.received_home_frames.saturating_add(1);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn received_frame_count(&self) -> usize {
        self.received_frames
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn received_home_frame_count(&self) -> usize {
        self.received_home_frames
    }

    pub(crate) fn device_subscription_count(&self, device_id: &str) -> usize {
        self.subscriptions_per_device.get(device_id).copied().unwrap_or(0)
    }

    fn record_subscribe(&mut self, device_id: &str) {
        let entry = self.subscriptions_per_device.entry(device_id.to_owned()).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    fn record_unsubscribe(&mut self, device_id: &str, count: usize) {
        if count == 0 {
            return;
        }
        if let Some(entry) = self.subscriptions_per_device.get_mut(device_id) {
            *entry = entry.saturating_sub(count);
            if *entry == 0 {
                self.subscriptions_per_device.remove(device_id);
            }
        }
    }

    fn remove_device(&mut self, device_id: &str) {
        self.subscriptions_per_device.remove(device_id);
        self.rate_windows.remove(device_id);
    }

    fn check_and_record_rate(&mut self, device_id: &str, now: Instant) -> bool {
        let window = Duration::from_secs(CONVERSATION_CONTROL_RATE_WINDOW_SECS);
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
        if hits.len() >= MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW {
            return false;
        }
        hits.push_back(now);
        true
    }

    fn defer_unsubscribe(&mut self, node_id: String, panel_id: String, subscriber_id: u64) {
        let item = (node_id, panel_id, subscriber_id);
        if self.pending_unsub_set.insert(item.clone()) {
            self.pending_unsubscribes.push_back(item);
        }
    }

    fn clear_deferred_unsubscribes_for_node(&mut self, node_id: &str) {
        self.pending_unsubscribes.retain(|item| {
            if item.0 == node_id {
                self.pending_unsub_set.remove(item);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn has_pending_unsubscribes(&self) -> bool {
        !self.pending_unsubscribes.is_empty()
    }
}

/// Per-session RAM-only conversation subscription map and loss-free bounded outbound state.
///
/// The hub writes zero conversation state to SQLite.
#[derive(Default)]
pub(crate) struct ConversationSlotState {
    subscriptions: HashMap<PanelKey, SubscriptionEntry>,
    outbound: ConversationOutboundQueue,
    pub(crate) pictures: PictureOutboundQueue,
    pub(crate) files: FileOutboundQueue,
}

impl ConversationSlotState {
    pub(crate) fn has_outbound(&self) -> bool {
        self.outbound.has_outbound() || self.pictures.has_outbound() || self.files.has_outbound()
    }

    pub(crate) fn has_subscription(&self, key: &PanelKey) -> bool {
        self.subscriptions.contains_key(key)
    }

    pub(crate) fn has_pending_resyncs(&self) -> bool {
        self.outbound.has_pending_resyncs()
    }

    pub(crate) fn has_pending_home_subscribes(&self) -> bool {
        self.subscriptions.values().any(|e| e.needs_home_subscribe)
    }

    /// Documents and changes. Pictures and files have queues of their own.
    pub(crate) fn drain_text(&mut self, max: usize, out: &mut Vec<SyncEnvelope>) {
        let delivered = self.outbound.drain_outbound(max, out);
        for (key, epoch, rev) in delivered {
            if let Some(entry) = self.subscriptions.get_mut(&key) {
                entry.advance(epoch, rev);
            }
        }
    }

    pub(crate) fn take_subscriptions(&mut self) -> Vec<PanelKey> {
        self.outbound.clear();
        self.pictures.clear();
        self.files.clear();
        self.subscriptions.drain().map(|(k, _)| k).collect()
    }
}

fn node_supports_conversation(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&conn_id)?;
    if slot.disconnect.load(Ordering::Acquire) || !has_conversation_epoch_capabilities(&slot.capabilities) {
        return None;
    }
    Some(conn_id)
}

fn node_answers_each_cursor(st: &HubState, node_cid: u64) -> bool {
    st.sessions
        .get(&node_cid)
        .is_some_and(|slot| slot.capabilities.contains(CAPABILITY_CONVERSATION_RESUME_V1))
}

fn push_fallback_to_client(
    st: &mut HubState,
    cid: u64,
    node_id: String,
    panel_id: String,
    reason: ConversationFallbackReason,
    guaranteed: bool,
) {
    if let Some(slot) = st.sessions.get_mut(&cid) {
        let key = (node_id.clone(), panel_id.clone());
        if let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
            entry.stream_epoch = 0;
            entry.last_revision = 0;
        }
        slot.conversation.outbound.enqueue_fallback(
            key,
            ConversationFallback {
                node_id,
                panel_id,
                subscriber_id: 0,
                reason: reason as i32,
                stream_epoch: 0,
                approval_open: false,
                start_page: false,
            },
            guaranteed,
        );
        slot.wake();
    }
}

fn send_or_defer_unsubscribe(st: &mut HubState, node_id: String, panel_id: String, subscriber_id: u64) {
    let Some(target_conn) = node_supports_conversation(st, &node_id) else {
        return;
    };
    let queued = st.sessions.get_mut(&target_conn).is_some_and(|node_slot| {
        node_slot.try_push_control(EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
            node_id: node_id.clone(),
            panel_id: panel_id.clone(),
            subscriber_id,
        }))
    });
    if !queued {
        st.conversations.defer_unsubscribe(node_id, panel_id, subscriber_id);
    }
}

/// Flush pending `ConversationResync` signals for one away session when its outbound queue
/// has headroom and the owning home node's control queue has room.
pub(crate) fn flush_pending_resyncs_for_session(st: &mut HubState, cid: u64) {
    let candidates: Vec<PanelKey> = {
        let Some(slot) = st.sessions.get(&cid) else {
            return;
        };
        if slot.node_id.is_some()
            || slot.disconnect.load(Ordering::Acquire)
            || !has_conversation_epoch_capabilities(&slot.capabilities)
            || !slot.conversation.outbound.has_pending_resyncs()
            || !slot.conversation.outbound.has_resync_headroom()
        {
            return;
        }
        slot.conversation
            .outbound
            .pending_resync_keys()
            .into_iter()
            .filter(|k| slot.conversation.subscriptions.contains_key(k))
            .collect()
    };

    for key in candidates {
        let Some(node_cid) = node_supports_conversation(st, &key.0) else {
            continue;
        };
        let queued = st.sessions.get_mut(&node_cid).is_some_and(|node_slot| {
            node_slot.try_push_control(EnvelopePayload::ConversationResync(ConversationResync {
                node_id: key.0.clone(),
                panel_id: key.1.clone(),
                last_revision: 0,
                subscriber_id: cid,
                stream_epoch: 0,
            }))
        });
        if queued && let Some(slot) = st.sessions.get_mut(&cid) {
            slot.conversation.outbound.mark_resync_sent(&key);
            if let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
                entry.stream_epoch = 0;
                entry.last_revision = 0;
            }
        }
    }
}

/// Flush deferred conversation control frames (unsubscribes, subscribes, resyncs) toward `node_id`.
pub(crate) fn flush_pending_node_control(st: &mut HubState, node_id: &str) {
    let Some(target_conn) = node_supports_conversation(st, node_id) else {
        return;
    };

    // 1. Drain deferred unsubscribes for this node first so the home stops streaming stale sessions.
    let mut deferred_remaining = VecDeque::new();
    while let Some(item) = st.conversations.pending_unsubscribes.pop_front() {
        if item.0 != node_id {
            deferred_remaining.push_back(item);
            continue;
        }
        let queued = st.sessions.get_mut(&target_conn).is_some_and(|node_slot| {
            node_slot.try_push_control(EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
                node_id: item.0.clone(),
                panel_id: item.1.clone(),
                subscriber_id: item.2,
            }))
        });
        if queued {
            st.conversations.pending_unsub_set.remove(&item);
        } else {
            deferred_remaining.push_back(item);
            break;
        }
    }
    while let Some(item) = st.conversations.pending_unsubscribes.pop_front() {
        deferred_remaining.push_back(item);
    }
    st.conversations.pending_unsubscribes = deferred_remaining;

    // 1b. Drain deferred picture and file cancels for this node ahead of new subscribes.
    pictures::flush_pending_picture_cancels(st, node_id);
    files::flush_pending_file_cancels(st, node_id);

    // 2. Flush any deferred ConversationSubscribe entries for this node.
    let mut pending_subs: Vec<(u64, PanelKey, SubscriptionEntry)> = Vec::new();
    for (&cid, slot) in &st.sessions {
        if slot.node_id.is_some()
            || slot.disconnect.load(Ordering::Acquire)
            || !has_conversation_epoch_capabilities(&slot.capabilities)
        {
            continue;
        }
        for (key, entry) in &slot.conversation.subscriptions {
            if key.0 == node_id && entry.needs_home_subscribe {
                pending_subs.push((cid, key.clone(), *entry));
            }
        }
    }
    for (cid, key, entry) in pending_subs {
        let queued = st
            .sessions
            .get_mut(&target_conn)
            .is_some_and(|node_slot| node_slot.try_push_control(entry.subscribe(&key.0, &key.1, cid)));
        if queued {
            if let Some(slot) = st.sessions.get_mut(&cid)
                && let Some(entry) = slot.conversation.subscriptions.get_mut(&key)
            {
                entry.needs_home_subscribe = false;
            }
        } else {
            return;
        }
    }

    // 3. Flush any pending resyncs for sessions subscribed to this node.
    let cids: Vec<u64> = st
        .sessions
        .iter()
        .filter_map(|(&cid, slot)| (slot.node_id.is_none() && slot.conversation.has_pending_resyncs()).then_some(cid))
        .collect();
    for cid in cids {
        flush_pending_resyncs_for_session(st, cid);
    }
}

/// Periodic sweep called from `flush_and_distribute` to retry any conversation control frames
/// that were deferred while a node's control queue was full.
pub(crate) fn flush_all_pending_conversation_control(st: &mut HubState) {
    let any_pending = st.conversations.has_pending_unsubscribes()
        || st.conversations.pictures.has_pending_cancels()
        || st.conversations.files.has_pending_cancels()
        || st.sessions.values().any(|s| {
            s.node_id.is_none()
                && (s.conversation.has_pending_resyncs() || s.conversation.has_pending_home_subscribes())
        });
    if !any_pending {
        return;
    }
    let node_ids: Vec<String> = st.active_node_conn.keys().cloned().collect();
    for nid in node_ids {
        flush_pending_node_control(st, &nid);
    }
}

pub(crate) fn handle_conversation_subscribe(
    st: &mut HubState,
    cid: u64,
    mut sub: ConversationSubscribe,
    now: Instant,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(false);
    let key = (sub.node_id.clone(), sub.panel_id.clone());
    let (dev_id, is_existing) = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !has_conversation_epoch_capabilities(&slot.capabilities) {
            return true;
        }
        (
            slot.device_id.clone(),
            slot.conversation.subscriptions.contains_key(&key),
        )
    };

    if !st.conversations.check_and_record_rate(&dev_id, now) {
        return true;
    }
    if !is_existing && st.conversations.device_subscription_count(&dev_id) >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE
    {
        return true;
    }
    let allowed = is_existing || st.panel_heads.contains_key(&key);
    if !allowed {
        push_fallback_to_client(
            st,
            cid,
            sub.node_id,
            sub.panel_id,
            ConversationFallbackReason::PanelClosed,
            false,
        );
        return true;
    }

    if !is_existing {
        st.conversations.record_subscribe(&dev_id);
    }

    let mut needs_home_subscribe = false;
    if let Some(node_cid) = node_supports_conversation(st, &sub.node_id) {
        sub.subscriber_id = cid;
        if !node_answers_each_cursor(st, node_cid) {
            // This home sends nothing when the cursor is current. The hub told the away device
            // that a cursor gets an answer, so ask this home for a full.
            (sub.stream_epoch, sub.last_revision) = (0, 0);
        }
        let queued = st
            .sessions
            .get_mut(&node_cid)
            .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationSubscribe(sub.clone())));
        needs_home_subscribe = !queued;
    } else if st.active_node_conn.contains_key(&sub.node_id) {
        // Home node is online without `conversation-v1`: never forward unknown frames to it.
        push_fallback_to_client(
            st,
            cid,
            sub.node_id.clone(),
            sub.panel_id.clone(),
            ConversationFallbackReason::Unavailable,
            true,
        );
    }

    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.conversation.subscriptions.insert(
            key,
            SubscriptionEntry {
                stream_epoch: sub.stream_epoch,
                last_revision: sub.last_revision,
                tail: sub.tail,
                needs_home_subscribe,
            },
        );
    }
    pictures::on_panel_epoch_changed_pictures(st, cid, &sub.node_id, &sub.panel_id, sub.stream_epoch);
    history::on_panel_epoch_changed_history(st, cid, &sub.node_id, &sub.panel_id, sub.stream_epoch);
    true
}

pub(crate) fn handle_conversation_unsubscribe(
    st: &mut HubState,
    cid: u64,
    unsub: ConversationUnsubscribe,
    now: Instant,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(false);
    let key = (unsub.node_id.clone(), unsub.panel_id.clone());
    let dev_id = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        slot.device_id.clone()
    };
    if !st.conversations.check_and_record_rate(&dev_id, now) {
        return true;
    }
    let removed = if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.conversation.outbound.drop_panel(&key);
        slot.conversation.subscriptions.remove(&key).is_some()
    } else {
        false
    };
    if removed {
        st.conversations.record_unsubscribe(&dev_id, 1);
        pictures::on_panel_unsubscribed_pictures(st, cid, &unsub.node_id, &unsub.panel_id);
        files::on_panel_unsubscribed_files(st, cid, &unsub.node_id, &unsub.panel_id);
        history::on_panel_unsubscribed_history(st, cid, &unsub.node_id, &unsub.panel_id);
        send_or_defer_unsubscribe(st, unsub.node_id, unsub.panel_id, cid);
    }
    true
}

pub(crate) fn handle_conversation_resync(
    st: &mut HubState,
    cid: u64,
    mut resync: ConversationResync,
    now: Instant,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(false);
    let key = (resync.node_id.clone(), resync.panel_id.clone());
    let dev_id = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !has_conversation_epoch_capabilities(&slot.capabilities) {
            return true;
        }
        slot.device_id.clone()
    };
    if !st.conversations.check_and_record_rate(&dev_id, now) {
        return true;
    }
    let subscribed = if let Some(slot) = st.sessions.get_mut(&cid) {
        if let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
            entry.advance(resync.stream_epoch, resync.last_revision);
            slot.conversation.outbound.drop_panel(&key);
            true
        } else {
            false
        }
    } else {
        false
    };
    if !subscribed {
        return true;
    }
    pictures::on_panel_epoch_changed_pictures(st, cid, &resync.node_id, &resync.panel_id, resync.stream_epoch);
    history::on_panel_epoch_changed_history(st, cid, &resync.node_id, &resync.panel_id, resync.stream_epoch);

    if let Some(node_cid) = node_supports_conversation(st, &resync.node_id) {
        resync.subscriber_id = cid;
        let queued = st
            .sessions
            .get_mut(&node_cid)
            .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationResync(resync)));
        if !queued && let Some(slot) = st.sessions.get_mut(&cid) {
            slot.conversation.outbound.mark_needs_resync(&key);
        }
    } else if st.active_node_conn.contains_key(&resync.node_id) {
        push_fallback_to_client(
            st,
            cid,
            resync.node_id,
            resync.panel_id,
            ConversationFallbackReason::Unavailable,
            true,
        );
    }
    true
}

pub(crate) fn handle_conversation_full(st: &mut HubState, owned: Option<&str>, mut msg: ConversationFull) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(owned.is_some());
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let target_cid = msg.subscriber_id;
    let stream_epoch = msg.stream_epoch;
    let needs_resync = {
        let Some(slot) = st.sessions.get_mut(&target_cid) else {
            return true;
        };
        if slot.disconnect.load(Ordering::Acquire)
            || !has_conversation_epoch_capabilities(&slot.capabilities)
            || !slot.conversation.subscriptions.contains_key(&key)
        {
            return true;
        }
        msg.subscriber_id = 0;
        let resync = slot.conversation.outbound.enqueue_full(&key, msg);
        if resync && let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
            entry.stream_epoch = 0;
            entry.last_revision = 0;
        }
        slot.wake();
        resync
    };
    pictures::on_panel_epoch_changed_pictures(st, target_cid, &key.0, &key.1, stream_epoch);
    history::on_panel_epoch_changed_history(st, target_cid, &key.0, &key.1, stream_epoch);
    if needs_resync {
        flush_pending_resyncs_for_session(st, target_cid);
    }
    true
}

pub(crate) fn handle_conversation_delta(st: &mut HubState, owned: Option<&str>, mut msg: ConversationDelta) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(owned.is_some());
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    if !st.panel_heads.contains_key(&key) {
        return true;
    }
    let target_cid = msg.subscriber_id;
    let stream_epoch = msg.stream_epoch;
    let needs_resync = {
        let Some(slot) = st.sessions.get_mut(&target_cid) else {
            return true;
        };
        if slot.disconnect.load(Ordering::Acquire)
            || !has_conversation_epoch_capabilities(&slot.capabilities)
            || !slot.conversation.subscriptions.contains_key(&key)
        {
            return true;
        }
        msg.subscriber_id = 0;
        let resync = slot.conversation.outbound.enqueue_delta(&key, msg);
        if resync && let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
            entry.stream_epoch = 0;
            entry.last_revision = 0;
        }
        slot.wake();
        resync
    };
    pictures::on_panel_epoch_changed_pictures(st, target_cid, &key.0, &key.1, stream_epoch);
    history::on_panel_epoch_changed_history(st, target_cid, &key.0, &key.1, stream_epoch);
    if needs_resync {
        flush_pending_resyncs_for_session(st, target_cid);
    }
    true
}

pub(crate) fn handle_conversation_fallback(
    st: &mut HubState,
    owned: Option<&str>,
    mut msg: ConversationFallback,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(owned.is_some());
    if owned != Some(msg.node_id.as_str()) {
        return false;
    }
    let key = (msg.node_id.clone(), msg.panel_id.clone());
    let target_cid = msg.subscriber_id;
    let Some(slot) = st.sessions.get_mut(&target_cid) else {
        return true;
    };
    if slot.disconnect.load(Ordering::Acquire)
        || !has_conversation_epoch_capabilities(&slot.capabilities)
        || !slot.conversation.subscriptions.contains_key(&key)
    {
        return true;
    }
    msg.subscriber_id = 0;
    if let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
        entry.stream_epoch = 0;
        entry.last_revision = 0;
    }
    slot.conversation.outbound.enqueue_fallback(key.clone(), msg, true);
    slot.wake();
    pictures::on_panel_closed_pictures(st, target_cid, &key.0, &key.1);
    files::on_panel_closed_files(st, target_cid, &key.0, &key.1);
    history::on_panel_closed_history(st, target_cid, &key.0, &key.1);
    true
}

pub(crate) fn sync_node_conversation_subscriptions(st: &mut HubState, node_id: &str) {
    let mut active: Vec<(u64, String, SubscriptionEntry)> = Vec::new();
    for (&cid, slot) in &st.sessions {
        if slot.node_id.is_some()
            || slot.disconnect.load(Ordering::Acquire)
            || !has_conversation_epoch_capabilities(&slot.capabilities)
        {
            continue;
        }
        for ((nid, pid), entry) in &slot.conversation.subscriptions {
            if nid == node_id {
                active.push((cid, pid.clone(), *entry));
            }
        }
    }
    if active.is_empty() {
        return;
    }
    if let Some(node_cid) = node_supports_conversation(st, node_id) {
        for (cid, panel_id, entry) in active {
            let queued = st
                .sessions
                .get_mut(&node_cid)
                .is_some_and(|node_slot| node_slot.try_push_control(entry.subscribe(node_id, &panel_id, cid)));
            if let Some(slot) = st.sessions.get_mut(&cid)
                && let Some(entry) = slot.conversation.subscriptions.get_mut(&(node_id.to_owned(), panel_id))
            {
                entry.needs_home_subscribe = !queued;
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
                true,
            );
        }
    }
}

pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    pictures::on_node_disconnect_pictures(st, node_id);
    files::on_node_disconnect_files(st, node_id);
    history::on_node_disconnect_history(st, node_id);
    st.conversations.clear_deferred_unsubscribes_for_node(node_id);
    for slot in st.sessions.values_mut() {
        if slot.node_id.is_some() {
            continue;
        }
        let reset_keys = slot.conversation.outbound.on_node_disconnect(node_id);
        for key in reset_keys {
            if let Some(entry) = slot.conversation.subscriptions.get_mut(&key) {
                entry.stream_epoch = 0;
                entry.last_revision = 0;
            }
        }
        for (key, entry) in &mut slot.conversation.subscriptions {
            if key.0 == node_id {
                entry.needs_home_subscribe = false;
            }
        }
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, cid: u64, device_id: &str, subs: Vec<PanelKey>) {
    pictures::on_client_disconnect_pictures(st, cid);
    files::on_client_disconnect_files(st, cid);
    history::on_client_disconnect_history(st, cid);
    st.conversations.record_unsubscribe(device_id, subs.len());
    for (node_id, panel_id) in subs {
        send_or_defer_unsubscribe(st, node_id, panel_id, cid);
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, dev_id: &str) {
    pictures::on_device_revoked_pictures(st, dev_id);
    files::on_device_revoked_files(st, dev_id);
    history::on_device_revoked_history(st, dev_id);
    st.conversations.remove_device(dev_id);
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
        for (node_id, panel_id) in subs {
            send_or_defer_unsubscribe(st, node_id, panel_id, cid);
        }
    }
}

pub(crate) fn prune_conversation_state(st: &mut HubState) {
    let mut closed: Vec<(u64, String, PanelKey)> = Vec::new();
    for (&cid, slot) in &mut st.sessions {
        if slot.node_id.is_some() {
            continue;
        }
        let dev_id = slot.device_id.clone();
        slot.conversation.subscriptions.retain(|key, _| {
            if st.panel_heads.contains_key(key) {
                true
            } else {
                closed.push((cid, dev_id.clone(), key.clone()));
                false
            }
        });
    }
    for (cid, dev_id, (node_id, panel_id)) in closed {
        st.conversations.record_unsubscribe(&dev_id, 1);
        pictures::on_panel_closed_pictures(st, cid, &node_id, &panel_id);
        files::on_panel_closed_files(st, cid, &node_id, &panel_id);
        history::on_panel_closed_history(st, cid, &node_id, &panel_id);
        push_fallback_to_client(
            st,
            cid,
            node_id,
            panel_id,
            ConversationFallbackReason::PanelClosed,
            true,
        );
    }
    pictures::prune_orphan_picture_relays(st);
    files::prune_orphan_file_relays(st);
    history::prune_orphan_history_relays(st);
}
