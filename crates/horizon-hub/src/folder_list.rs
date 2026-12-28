use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, DeviceRole, EnvelopePayload, FolderListOutcome, FolderListReply, FolderListRequest,
    folder_list_error_reply,
};

use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;
use crate::session::SessionClientInfo;

struct ActiveFolderListRelay {
    client_conn_id: u64,
    client_device_id: String,
    client_info: SessionClientInfo,
    client_request_id: u64,
    node_id: String,
    started_at: Instant,
}

/// RAM-only relay state for in-flight folder listing requests.
///
/// The hub writes zero folder listing state to SQLite. Each connected Full-access
/// away device may hold at most one in-flight request within its rate window.
pub(crate) struct FolderListRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActiveFolderListRelay>,
    by_device: HashMap<String, u64>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
}

impl Default for FolderListRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            by_relay_id: HashMap::new(),
            by_device: HashMap::new(),
            rate_windows: HashMap::new(),
        }
    }
}

impl FolderListRelayState {
    pub(crate) fn relay_session(&self, relay_request_id: u64) -> Option<(u64, String)> {
        let relay = self.by_relay_id.get(&relay_request_id)?;
        Some((relay.client_conn_id, relay.client_device_id.clone()))
    }

    pub(crate) fn permits_queued(&self, payload: Option<&EnvelopePayload>) -> bool {
        match payload {
            Some(EnvelopePayload::FolderListRequest(req)) => self
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|relay| relay.node_id == req.node_id),
            _ => true,
        }
    }

    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.by_relay_id.contains_key(&id) {
                return id;
            }
        }
    }

    fn check_and_record_rate(&mut self, device_id: &str, now: Instant, window: Duration, max_requests: usize) -> bool {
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
        let hits = self.rate_windows.entry(device_id.to_string()).or_default();
        if hits.len() >= max_requests {
            return false;
        }
        hits.push_back(now);
        true
    }

    fn remove_relay(&mut self, relay_id: u64) -> Option<ActiveFolderListRelay> {
        let relay = self.by_relay_id.remove(&relay_id)?;
        if self.by_device.get(&relay.client_device_id) == Some(&relay_id) {
            self.by_device.remove(&relay.client_device_id);
        }
        Some(relay)
    }
}

pub(crate) fn handle_folder_list_request(
    st: &mut HubState,
    cid: u64,
    mut req: FolderListRequest,
    now: Instant,
) -> bool {
    let Some(peer) = st.sessions.get(&cid) else {
        return true;
    };
    if peer.node_id.is_some() {
        return false;
    }
    if peer.role != DeviceRole::Full {
        push_error_to_client(st, cid, &req.node_id, req.request_id, FolderListOutcome::RoleDenied);
        return true;
    }
    let dev_id = peer.device_id.clone();
    let client_info = peer.client.clone();
    if st.folder_lists.by_device.contains_key(&dev_id)
        || !st.folder_lists.check_and_record_rate(
            &dev_id,
            now,
            st.config.folder_list_rate_window,
            st.config.folder_list_max_requests_per_window,
        )
    {
        push_error_to_client(st, cid, &req.node_id, req.request_id, FolderListOutcome::Unavailable);
        return true;
    }
    let Some(&owner_cid) = st.active_node_conn.get(&req.node_id) else {
        push_error_to_client(st, cid, &req.node_id, req.request_id, FolderListOutcome::Unavailable);
        return true;
    };
    let node_ready = st
        .sessions
        .get(&owner_cid)
        .is_some_and(|s| !s.disconnect.load(Ordering::Acquire) && s.capabilities.contains(CAPABILITY_FOLDER_LIST_V1));
    if !node_ready {
        push_error_to_client(st, cid, &req.node_id, req.request_id, FolderListOutcome::Unavailable);
        return true;
    }

    let relay_id = st.folder_lists.alloc_relay_id();
    let relay = ActiveFolderListRelay {
        client_conn_id: cid,
        client_device_id: dev_id.clone(),
        client_info,
        client_request_id: req.request_id,
        node_id: req.node_id.clone(),
        started_at: now,
    };
    st.folder_lists.by_device.insert(dev_id, relay_id);
    st.folder_lists.by_relay_id.insert(relay_id, relay);
    req.request_id = relay_id;
    if let Some(owner_slot) = st.sessions.get_mut(&owner_cid) {
        owner_slot.push_control(EnvelopePayload::FolderListRequest(req));
    } else {
        let _ = st.folder_lists.remove_relay(relay_id);
    }
    true
}

pub(crate) fn handle_folder_list_reply(st: &mut HubState, owned: Option<&str>, mut reply: FolderListReply) -> bool {
    if owned != Some(reply.node_id.as_str()) {
        return false;
    }
    let relay_id = reply.request_id;
    let matches_node = st
        .folder_lists
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|relay| relay.node_id == reply.node_id);
    if !matches_node {
        return true;
    }
    let Some(relay) = st.folder_lists.remove_relay(relay_id) else {
        return true;
    };
    let outcome = FolderListOutcome::try_from(reply.outcome).unwrap_or(FolderListOutcome::Unspecified);
    if outcome != FolderListOutcome::Ok {
        log_folder_list_failure(
            &relay.client_device_id,
            &relay.client_info,
            &reply.node_id,
            relay.client_request_id,
            outcome,
        );
    }
    reply.request_id = relay.client_request_id;
    if let Some(client_slot) = st.sessions.get_mut(&relay.client_conn_id) {
        client_slot.push_control(EnvelopePayload::FolderListReply(reply));
    }
    true
}

pub(crate) fn sweep_expired_folder_lists(st: &mut HubState, now: Instant) {
    let limit = st.config.folder_list_timeout;
    let expired: Vec<u64> = st
        .folder_lists
        .by_relay_id
        .iter()
        .filter(|(_, relay)| now.saturating_duration_since(relay.started_at) >= limit)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in expired {
        if let Some(relay) = st.folder_lists.remove_relay(relay_id) {
            push_error_to_client(
                st,
                relay.client_conn_id,
                &relay.node_id,
                relay.client_request_id,
                FolderListOutcome::Unavailable,
            );
        }
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    let owned: Vec<u64> = st
        .folder_lists
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.client_conn_id == conn_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in owned {
        let _ = st.folder_lists.remove_relay(relay_id);
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    if let Some(relay_id) = st.folder_lists.by_device.get(device_id).copied() {
        let _ = st.folder_lists.remove_relay(relay_id);
    }
    st.folder_lists.rate_windows.remove(device_id);
}

pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    let affected: Vec<u64> = st
        .folder_lists
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.node_id == node_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in affected {
        if let Some(relay) = st.folder_lists.remove_relay(relay_id) {
            push_error_to_client(
                st,
                relay.client_conn_id,
                &relay.node_id,
                relay.client_request_id,
                FolderListOutcome::Unavailable,
            );
        }
    }
}

fn push_error_to_client(
    st: &mut HubState,
    client_cid: u64,
    node_id: &str,
    request_id: u64,
    outcome: FolderListOutcome,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_folder_list_failure(&slot.device_id, &slot.client, node_id, request_id, outcome);
        slot.push_control(EnvelopePayload::FolderListReply(folder_list_error_reply(
            node_id, request_id, outcome, "",
        )));
    }
}

fn log_folder_list_failure(
    device_id: &str,
    client: &SessionClientInfo,
    node_id: &str,
    request_id: u64,
    outcome: FolderListOutcome,
) {
    tracing::info!(
        device_id = %device_id,
        client_software = %client.software,
        client_version = %client.version,
        node_id = %node_id,
        request_id,
        outcome = ?outcome,
        "folder list request failed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_folder_list_queued_request_expires_with_its_route() {
        let req = FolderListRequest {
            node_id: "node".into(),
            request_id: 7,
            path: String::new(),
            show_hidden: false,
        };
        let payload = EnvelopePayload::FolderListRequest(req);
        let mut state = FolderListRelayState::default();
        assert!(!state.permits_queued(Some(&payload)));
        state.by_relay_id.insert(
            7,
            ActiveFolderListRelay {
                client_conn_id: 1,
                client_device_id: "away".into(),
                client_info: SessionClientInfo::unknown(),
                client_request_id: 2,
                node_id: "node".into(),
                started_at: Instant::now(),
            },
        );
        assert!(state.permits_queued(Some(&payload)));
        state.remove_relay(7);
        assert!(!state.permits_queued(Some(&payload)));
    }
}
