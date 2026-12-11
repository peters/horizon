//! RAM-only hub relay for `conversation-history-v1` (`ConversationHistoryRequest`
//! and `ConversationHistoryPage`).

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Instant;

use horizon_sync_protocol::{
    ConversationHistoryOutcome, ConversationHistoryPage, ConversationHistoryRequest, EnvelopePayload,
    conversation_history_error_page, has_conversation_history_capabilities,
};

use super::outbound::PanelKey;
use crate::server::HubState;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveHistoryRequest {
    request_id: u64,
    stream_epoch: u64,
    next_chunk_index: u32,
    chunk_count: Option<u32>,
}

/// RAM-only per-hub relay state for `conversation-history-v1`.
///
/// Tracks at most one active pending history request per `(client_conn_id, node_id, panel_id)`
/// identified by `(request_id, stream_epoch)`. Any late, duplicated, or stale page whose
/// `(request_id, stream_epoch)` or chunk sequence does not match the active slot is dropped at
/// the hub and can never replace or be delivered as the next request's page.
#[derive(Default)]
pub(crate) struct ConversationHistoryRelayState {
    pending: HashMap<(u64, PanelKey), ActiveHistoryRequest>,
}

fn node_supports_conversation_history(st: &HubState, node_id: &str) -> Option<u64> {
    let &conn_id = st.active_node_conn.get(node_id)?;
    let node_slot = st.sessions.get(&conn_id)?;
    if node_slot.disconnect.load(Ordering::Acquire) {
        return None;
    }
    has_conversation_history_capabilities(&node_slot.capabilities).then_some(conn_id)
}

fn push_unavailable_to_away(st: &mut HubState, cid: u64, req: &ConversationHistoryRequest) {
    let page = conversation_history_error_page(
        &req.node_id,
        &req.panel_id,
        0,
        req.request_id,
        req.stream_epoch,
        req.before_line,
        ConversationHistoryOutcome::Unavailable,
    );
    if let Some(slot) = st.sessions.get_mut(&cid) {
        let _ = slot.try_push_control(EnvelopePayload::ConversationHistoryPage(page));
    }
}

pub(crate) fn handle_conversation_history_request(
    st: &mut HubState,
    cid: u64,
    mut req: ConversationHistoryRequest,
    now: Instant,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(false);
    let key = (req.node_id.clone(), req.panel_id.clone());
    let dev_id = {
        let Some(slot) = st.sessions.get(&cid) else {
            return true;
        };
        if slot.node_id.is_some() {
            return false;
        }
        if !has_conversation_history_capabilities(&slot.capabilities) {
            return true;
        }
        if !slot.conversation.subscriptions.contains_key(&key) {
            push_unavailable_to_away(st, cid, &req);
            return true;
        }
        slot.device_id.clone()
    };
    if !st.conversations.check_and_record_rate(&dev_id, now) {
        push_unavailable_to_away(st, cid, &req);
        return true;
    }
    let Some(node_cid) = node_supports_conversation_history(st, &req.node_id) else {
        push_unavailable_to_away(st, cid, &req);
        return true;
    };
    req.subscriber_id = cid;
    let request_id = req.request_id;
    let stream_epoch = req.stream_epoch;
    let queued = st
        .sessions
        .get_mut(&node_cid)
        .is_some_and(|node_slot| node_slot.try_push_control(EnvelopePayload::ConversationHistoryRequest(req.clone())));
    if queued {
        st.conversations.history.pending.insert(
            (cid, key),
            ActiveHistoryRequest {
                request_id,
                stream_epoch,
                next_chunk_index: 0,
                chunk_count: None,
            },
        );
    } else {
        push_unavailable_to_away(st, cid, &req);
    }
    true
}

pub(crate) fn handle_conversation_history_page(
    st: &mut HubState,
    owned: Option<&str>,
    mut page: ConversationHistoryPage,
) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    st.conversations.record_inbound_frame(owned.is_some());
    if owned != Some(page.node_id.as_str()) {
        return false;
    }
    let key = (page.node_id.clone(), page.panel_id.clone());
    let target_cid = page.subscriber_id;
    let session_eligible = st.sessions.get(&target_cid).is_some_and(|slot| {
        !slot.disconnect.load(Ordering::Acquire)
            && has_conversation_history_capabilities(&slot.capabilities)
            && slot.conversation.subscriptions.contains_key(&key)
    });
    if !session_eligible {
        st.conversations.history.pending.remove(&(target_cid, key));
        return true;
    }
    let pending_key = (target_cid, key);
    let Some(active) = st.conversations.history.pending.get_mut(&pending_key) else {
        return true;
    };
    if active.request_id != page.request_id || active.stream_epoch != page.stream_epoch {
        return true;
    }
    let is_ok = page.outcome == ConversationHistoryOutcome::Ok as i32;
    let finished = if is_ok {
        if page.chunk_count == 0
            || page.chunk_index != active.next_chunk_index
            || active.chunk_count.is_some_and(|count| count != page.chunk_count)
        {
            return true;
        }
        active.chunk_count = Some(page.chunk_count);
        active.next_chunk_index = active.next_chunk_index.saturating_add(1);
        active.next_chunk_index >= page.chunk_count
    } else {
        if active.next_chunk_index != 0 {
            st.conversations.history.pending.remove(&pending_key);
            return true;
        }
        true
    };
    if finished {
        st.conversations.history.pending.remove(&pending_key);
    }
    page.subscriber_id = 0;
    if let Some(slot) = st.sessions.get_mut(&target_cid) {
        let _ = slot.try_push_control(EnvelopePayload::ConversationHistoryPage(page));
    }
    true
}

pub(crate) fn on_panel_epoch_changed_history(
    st: &mut HubState,
    cid: u64,
    node_id: &str,
    panel_id: &str,
    new_epoch: u64,
) {
    if new_epoch == 0 {
        return;
    }
    let key = (cid, (node_id.to_owned(), panel_id.to_owned()));
    if st
        .conversations
        .history
        .pending
        .get(&key)
        .is_some_and(|active| active.stream_epoch != new_epoch)
    {
        st.conversations.history.pending.remove(&key);
    }
}

pub(crate) fn on_panel_unsubscribed_history(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    st.conversations
        .history
        .pending
        .remove(&(cid, (node_id.to_owned(), panel_id.to_owned())));
}

pub(crate) fn on_panel_closed_history(st: &mut HubState, cid: u64, node_id: &str, panel_id: &str) {
    st.conversations
        .history
        .pending
        .remove(&(cid, (node_id.to_owned(), panel_id.to_owned())));
}

pub(crate) fn on_node_disconnect_history(st: &mut HubState, node_id: &str) {
    st.conversations
        .history
        .pending
        .retain(|(_, (nid, _)), _| nid != node_id);
}

pub(crate) fn on_client_disconnect_history(st: &mut HubState, cid: u64) {
    st.conversations
        .history
        .pending
        .retain(|(entry_cid, _), _| *entry_cid != cid);
}

pub(crate) fn on_device_revoked_history(st: &mut HubState, dev_id: &str) {
    let sessions = &st.sessions;
    st.conversations
        .history
        .pending
        .retain(|(entry_cid, _), _| sessions.get(entry_cid).is_some_and(|slot| slot.device_id != dev_id));
}

pub(crate) fn prune_orphan_history_relays(st: &mut HubState) {
    let sessions = &st.sessions;
    st.conversations
        .history
        .pending
        .retain(|(entry_cid, _), _| sessions.contains_key(entry_cid));
}
