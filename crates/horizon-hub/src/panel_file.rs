use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Instant;

use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_FETCH_V1, DeviceRole, EnvelopePayload, MAX_PANEL_FILE_BYTES, PanelFileChunk,
    PanelFileChunkAck, PanelFileOutcome, PanelFileRequest, detect_allowed_panel_file_media_type,
    is_allowed_panel_file_media_type, panel_file_terminal_chunk,
};

use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;

struct ActivePanelFileRelay {
    relay_request_id: u64,
    client_conn_id: u64,
    client_device_id: String,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    expected_seq: u32,
    awaiting_ack: bool,
    bytes_relayed: u64,
    declared_total_size: Option<u64>,
    declared_media_type: Option<String>,
    started_at: Instant,
    last_activity: Instant,
}

/// RAM-only relay state for in-flight panel file transfers.
///
/// The hub never writes file bytes to SQLite and never caches completed files.
/// Each active device may hold at most one transfer with 1-in-flight chunk pacing.
pub(crate) struct PanelFileRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActivePanelFileRelay>,
    by_device: HashMap<String, u64>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
}

impl Default for PanelFileRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            by_relay_id: HashMap::new(),
            by_device: HashMap::new(),
            rate_windows: HashMap::new(),
        }
    }
}

impl PanelFileRelayState {
    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.by_relay_id.contains_key(&id) {
                return id;
            }
        }
    }

    fn check_and_record_rate(
        &mut self,
        device_id: &str,
        now: Instant,
        window: std::time::Duration,
        max_requests: usize,
    ) -> bool {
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

    fn remove_relay(&mut self, relay_id: u64) -> Option<ActivePanelFileRelay> {
        let relay = self.by_relay_id.remove(&relay_id)?;
        if self.by_device.get(&relay.client_device_id) == Some(&relay_id) {
            self.by_device.remove(&relay.client_device_id);
        }
        Some(relay)
    }
}

pub(crate) fn handle_panel_file_request(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    role: DeviceRole,
    owned: Option<&str>,
    req: PanelFileRequest,
    now: Instant,
) -> bool {
    if owned.is_some() {
        return false;
    }
    if role != DeviceRole::Full {
        push_terminal_to_client(
            st,
            cid,
            &req.node_id,
            &req.panel_id,
            req.request_id,
            PanelFileOutcome::Refused,
        );
        return true;
    }
    if st.panel_files.by_device.contains_key(dev_id) {
        push_terminal_to_client(
            st,
            cid,
            &req.node_id,
            &req.panel_id,
            req.request_id,
            PanelFileOutcome::RateLimited,
        );
        return true;
    }
    let (window, max_reqs) = (
        st.config.panel_file_rate_window,
        st.config.panel_file_max_requests_per_window,
    );
    if !st.panel_files.check_and_record_rate(dev_id, now, window, max_reqs) {
        push_terminal_to_client(
            st,
            cid,
            &req.node_id,
            &req.panel_id,
            req.request_id,
            PanelFileOutcome::RateLimited,
        );
        return true;
    }
    let Some(&owner_cid) = st.active_node_conn.get(&req.node_id) else {
        push_terminal_to_client(
            st,
            cid,
            &req.node_id,
            &req.panel_id,
            req.request_id,
            PanelFileOutcome::Unavailable,
        );
        return true;
    };
    let node_ready = st.sessions.get(&owner_cid).is_some_and(|slot| {
        !slot.disconnect.load(Ordering::Acquire) && slot.capabilities.contains(CAPABILITY_PANEL_FILE_FETCH_V1)
    });
    if !node_ready {
        push_terminal_to_client(
            st,
            cid,
            &req.node_id,
            &req.panel_id,
            req.request_id,
            PanelFileOutcome::Unavailable,
        );
        return true;
    }

    let relay_id = st.panel_files.alloc_relay_id();
    let relay = ActivePanelFileRelay {
        relay_request_id: relay_id,
        client_conn_id: cid,
        client_device_id: dev_id.to_string(),
        client_request_id: req.request_id,
        node_id: req.node_id.clone(),
        panel_id: req.panel_id.clone(),
        expected_seq: 0,
        awaiting_ack: false,
        bytes_relayed: 0,
        declared_total_size: None,
        declared_media_type: None,
        started_at: now,
        last_activity: now,
    };
    st.panel_files.by_device.insert(dev_id.to_string(), relay_id);
    st.panel_files.by_relay_id.insert(relay_id, relay);
    if let Some(owner_slot) = st.sessions.get_mut(&owner_cid) {
        owner_slot.push_control(EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: req.node_id,
            panel_id: req.panel_id,
            request_id: relay_id,
            path: req.path,
        }));
    }
    true
}

pub(crate) fn handle_panel_file_chunk(
    st: &mut HubState,
    owned: Option<&str>,
    mut chunk: PanelFileChunk,
    now: Instant,
) -> bool {
    if owned != Some(chunk.node_id.as_str()) {
        return false;
    }
    let relay_id = chunk.request_id;
    let Some(relay) = st.panel_files.by_relay_id.get_mut(&relay_id) else {
        return true;
    };
    if relay.node_id != chunk.node_id || relay.panel_id != chunk.panel_id {
        return true;
    }
    let client_cid = relay.client_conn_id;
    let client_req_id = relay.client_request_id;
    let outcome = PanelFileOutcome::try_from(chunk.outcome).unwrap_or(PanelFileOutcome::Unspecified);
    let is_ok = outcome == PanelFileOutcome::Ok;

    if is_ok {
        let valid_seq = !relay.awaiting_ack && chunk.seq == relay.expected_seq;
        let next_bytes = relay.bytes_relayed.saturating_add(chunk.data.len() as u64);
        let declared = *relay.declared_total_size.get_or_insert(chunk.total_size);
        let size_ok = chunk.total_size == declared
            && declared <= MAX_PANEL_FILE_BYTES
            && next_bytes <= declared
            && (!chunk.last || next_bytes == declared);
        let declared_media = relay
            .declared_media_type
            .get_or_insert_with(|| chunk.media_type.clone());
        let media_ok = is_allowed_panel_file_media_type(&chunk.media_type)
            && *declared_media == chunk.media_type
            && (chunk.seq != 0 || detect_allowed_panel_file_media_type(&chunk.data) == Some(chunk.media_type.as_str()));
        if !valid_seq || !size_ok || !media_ok {
            let _ = st.panel_files.remove_relay(relay_id);
            push_terminal_to_client(
                st,
                client_cid,
                &chunk.node_id,
                &chunk.panel_id,
                client_req_id,
                PanelFileOutcome::Unavailable,
            );
            return true;
        }
        relay.bytes_relayed = next_bytes;
        relay.expected_seq = relay.expected_seq.saturating_add(1);
        relay.awaiting_ack = !chunk.last;
        relay.last_activity = now;
    } else if relay.awaiting_ack {
        // Node aborted while client had not yet acknowledged prior chunk; still forward terminal refusal.
        relay.awaiting_ack = false;
    }

    let finished = !is_ok || chunk.last;
    if finished {
        let _ = st.panel_files.remove_relay(relay_id);
    }

    chunk.request_id = client_req_id;
    if let Some(client_slot) = st.sessions.get_mut(&client_cid) {
        if is_ok {
            client_slot.pending_file_chunk = Some(chunk);
        } else {
            client_slot.pending_file_chunk = None;
            client_slot.push_control(EnvelopePayload::PanelFileChunk(chunk));
        }
    } else {
        let _ = st.panel_files.remove_relay(relay_id);
    }
    true
}

pub(crate) fn handle_panel_file_chunk_ack(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    ack: &PanelFileChunkAck,
    now: Instant,
) -> bool {
    let Some(&relay_id) = st.panel_files.by_device.get(dev_id) else {
        return true;
    };
    let forward = {
        let Some(relay) = st.panel_files.by_relay_id.get_mut(&relay_id) else {
            return true;
        };
        let matches = relay.client_conn_id == cid
            && relay.client_request_id == ack.request_id
            && relay.node_id == ack.node_id
            && relay.panel_id == ack.panel_id
            && relay.awaiting_ack
            && ack.seq.saturating_add(1) == relay.expected_seq;
        if !matches {
            return true;
        }
        relay.awaiting_ack = false;
        relay.last_activity = now;
        (relay.node_id.clone(), relay.panel_id.clone(), relay.relay_request_id)
    };
    if let Some(&owner_cid) = st.active_node_conn.get(&forward.0)
        && let Some(owner_slot) = st.sessions.get_mut(&owner_cid)
    {
        owner_slot.push_control(EnvelopePayload::PanelFileChunkAck(PanelFileChunkAck {
            node_id: forward.0,
            panel_id: forward.1,
            request_id: forward.2,
            seq: ack.seq,
        }));
    }
    true
}

pub(crate) fn sweep_expired_panel_files(st: &mut HubState, now: Instant) {
    let idle_limit = st.config.panel_file_timeout;
    let total_limit = idle_limit.saturating_mul(4).max(idle_limit);
    let expired: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| {
            now.saturating_duration_since(relay.last_activity) >= idle_limit
                || now.saturating_duration_since(relay.started_at) >= total_limit
        })
        .map(|(&id, _)| id)
        .collect();
    for relay_id in expired {
        if let Some(relay) = st.panel_files.remove_relay(relay_id) {
            push_terminal_to_client(
                st,
                relay.client_conn_id,
                &relay.node_id,
                &relay.panel_id,
                relay.client_request_id,
                PanelFileOutcome::TimedOut,
            );
        }
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    let owned: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.client_conn_id == conn_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in owned {
        let _ = st.panel_files.remove_relay(relay_id);
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    if let Some(relay_id) = st.panel_files.by_device.get(device_id).copied() {
        let _ = st.panel_files.remove_relay(relay_id);
    }
    st.panel_files.rate_windows.remove(device_id);
}

pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    let affected: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.node_id == node_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in affected {
        if let Some(relay) = st.panel_files.remove_relay(relay_id) {
            push_terminal_to_client(
                st,
                relay.client_conn_id,
                &relay.node_id,
                &relay.panel_id,
                relay.client_request_id,
                PanelFileOutcome::Unavailable,
            );
        }
    }
}

fn push_terminal_to_client(
    st: &mut HubState,
    client_cid: u64,
    node_id: &str,
    panel_id: &str,
    request_id: u64,
    outcome: PanelFileOutcome,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        slot.pending_file_chunk = None;
        slot.push_control(EnvelopePayload::PanelFileChunk(panel_file_terminal_chunk(
            node_id, panel_id, request_id, outcome, "",
        )));
    }
}
