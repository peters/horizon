mod discard;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, DeviceRole, EnvelopePayload,
    MAX_PANEL_FILE_BYTES, PANEL_FILE_UPLOAD_WINDOW, PanelFileChunk, PanelFileChunkAck, PanelFileDiscardOutcome,
    PanelFileOutcome, PanelFileRequest, PanelFileUploadReply, PanelUploadProgress, detect_panel_file_fetch_media_type,
    is_allowed_panel_file_video_media_type, is_panel_file_fetch_media_type, panel_file_terminal_chunk, upload_reply,
};

/// Minimum total transfer lifetime allowed for an active panel file upload (2 hours).
const MIN_UPLOAD_TOTAL_LIMIT: Duration = Duration::from_hours(2);

use self::discard::{
    abandon_relay_on_client_gone, notify_node_upload_abandoned, resolve_pending_upload_cancel,
    send_discard_reply_to_client,
};
pub(crate) use self::discard::{handle_discard, handle_discard_reply};
use crate::MAX_REGISTERED_DEVICES;
use crate::server::HubState;
use crate::session::SessionClientInfo;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileOperation {
    Fetch,
    Preview,
    Upload,
}

impl FileOperation {
    const fn label(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Preview => "preview",
            Self::Upload => "upload",
        }
    }
}

struct PendingUploadCancel {
    client_discard: Option<(u64, u64)>,
    requested_at: Instant,
}

struct ActivePanelFileRelay {
    operation: FileOperation,
    allow_video: bool,
    upload: PanelUploadProgress,
    relay_request_id: u64,
    client_conn_id: u64,
    client_device_id: String,
    client_info: SessionClientInfo,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    expected_seq: u32,
    awaiting_ack: bool,
    upload_window: usize,
    node_upload_window: usize,
    upload_acked_seq: u32,
    upload_in_flight_to_node: usize,
    upload_queued_for_node: VecDeque<PanelFileChunk>,
    pending_cancel: Option<PendingUploadCancel>,
    bytes_relayed: u64,
    declared_total_size: Option<u64>,
    declared_media_type: Option<String>,
    started_at: Instant,
    last_activity: Instant,
}

impl ActivePanelFileRelay {
    fn final_chunk_forwarded(&self) -> bool {
        self.operation == FileOperation::Upload
            && self.upload.next_seq > 0
            && self.upload.received == self.upload.total
            && self.upload_queued_for_node.is_empty()
            && self.upload_in_flight_to_node > 0
    }
}

struct ActivePanelFileDiscard {
    client_conn_id: Option<u64>,
    client_device_id: String,
    client_info: SessionClientInfo,
    client_request_id: u64,
    node_id: String,
    panel_id: String,
    started_at: Instant,
}

/// RAM-only relay state for in-flight panel file transfers and discards.
///
/// The hub never writes file bytes to SQLite and never caches completed files.
/// Each active device may hold at most one transfer with 1-in-flight chunk pacing.
pub(crate) struct PanelFileRelayState {
    next_relay_id: u64,
    by_relay_id: HashMap<u64, ActivePanelFileRelay>,
    by_device: HashMap<String, u64>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    discards_by_relay_id: HashMap<u64, ActivePanelFileDiscard>,
    discard_rate_windows: HashMap<String, VecDeque<Instant>>,
}

impl Default for PanelFileRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            by_relay_id: HashMap::new(),
            by_device: HashMap::new(),
            rate_windows: HashMap::new(),
            discards_by_relay_id: HashMap::new(),
            discard_rate_windows: HashMap::new(),
        }
    }
}

impl PanelFileRelayState {
    pub(crate) fn relay_client(&self, relay_id: u64) -> Option<(String, String)> {
        self.by_relay_id.get(&relay_id).map(|r| r.client_info.as_pair())
    }

    pub(crate) fn permits_queued(&self, payload: Option<&EnvelopePayload>) -> bool {
        match payload {
            Some(EnvelopePayload::PanelFileUpload(c)) => self.by_relay_id.get(&c.request_id).is_some_and(|r| {
                r.operation == FileOperation::Upload
                    && r.upload_in_flight_to_node > 0
                    && r.node_id == c.node_id
                    && r.panel_id == c.panel_id
            }),
            Some(EnvelopePayload::PanelFilePreview(r)) => self.by_relay_id.contains_key(&r.request_id),
            Some(EnvelopePayload::PanelFileDiscard(d)) => self.discards_by_relay_id.contains_key(&d.request_id),
            _ => true,
        }
    }

    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.by_relay_id.contains_key(&id) && !self.discards_by_relay_id.contains_key(&id) {
                return id;
            }
        }
    }

    fn check_and_record_rate(
        windows: &mut HashMap<String, VecDeque<Instant>>,
        device_id: &str,
        now: Instant,
        window: std::time::Duration,
        max_requests: usize,
    ) -> bool {
        windows.retain(|_, hits| {
            while hits
                .front()
                .is_some_and(|&t| now.saturating_duration_since(t) >= window)
            {
                hits.pop_front();
            }
            !hits.is_empty()
        });
        if !windows.contains_key(device_id) && windows.len() >= MAX_REGISTERED_DEVICES {
            return false;
        }
        let hits = windows.entry(device_id.to_string()).or_default();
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

fn begin_transfer(
    st: &mut HubState,
    cid: u64,
    req: &PanelFileRequest,
    operation: FileOperation,
    now: Instant,
) -> Result<(u64, u64), PanelFileOutcome> {
    let peer = st.sessions.get(&cid).ok_or(PanelFileOutcome::Unavailable)?;
    if peer.role != DeviceRole::Full || peer.node_id.is_some() {
        return Err(PanelFileOutcome::Refused);
    }
    let capability = if operation == FileOperation::Fetch {
        CAPABILITY_PANEL_FILE_FETCH_V1
    } else {
        if !peer.capabilities.contains(CAPABILITY_PANEL_FILE_TRANSFER_V1) {
            return Err(PanelFileOutcome::Unavailable);
        }
        CAPABILITY_PANEL_FILE_TRANSFER_V1
    };
    let client_has_window =
        operation == FileOperation::Upload && peer.capabilities.contains(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1);
    let client_has_any =
        operation == FileOperation::Upload && peer.capabilities.contains(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1);
    let client_info = peer.client.clone();
    let dev_id = peer.device_id.as_str();
    if st.panel_files.by_device.contains_key(dev_id)
        || !PanelFileRelayState::check_and_record_rate(
            &mut st.panel_files.rate_windows,
            dev_id,
            now,
            st.config.panel_file_rate_window,
            st.config.panel_file_max_requests_per_window,
        )
    {
        return Err(PanelFileOutcome::RateLimited);
    }
    let owner_cid = *st
        .active_node_conn
        .get(&req.node_id)
        .ok_or(PanelFileOutcome::Unavailable)?;
    let owner_session = st
        .sessions
        .get(&owner_cid)
        .filter(|s| !s.disconnect.load(Ordering::Acquire) && s.capabilities.contains(capability))
        .ok_or(PanelFileOutcome::Unavailable)?;
    let node_has_window = operation == FileOperation::Upload
        && owner_session
            .capabilities
            .contains(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1);
    let node_has_any =
        operation == FileOperation::Upload && owner_session.capabilities.contains(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1);
    let allow_video = operation != FileOperation::Upload
        && peer.capabilities.contains(CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1)
        && owner_session
            .capabilities
            .contains(CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1);
    let relay_id = st.panel_files.alloc_relay_id();
    let relay = ActivePanelFileRelay {
        operation,
        allow_video,
        upload: PanelUploadProgress::new(client_has_any && node_has_any),
        relay_request_id: relay_id,
        client_conn_id: cid,
        client_device_id: dev_id.to_string(),
        client_info,
        client_request_id: req.request_id,
        node_id: req.node_id.clone(),
        panel_id: req.panel_id.clone(),
        expected_seq: 0,
        awaiting_ack: false,
        upload_window: if client_has_window { PANEL_FILE_UPLOAD_WINDOW } else { 1 },
        node_upload_window: if node_has_window { PANEL_FILE_UPLOAD_WINDOW } else { 1 },
        upload_acked_seq: 0,
        upload_in_flight_to_node: 0,
        upload_queued_for_node: VecDeque::new(),
        pending_cancel: None,
        bytes_relayed: 0,
        declared_total_size: None,
        declared_media_type: None,
        started_at: now,
        last_activity: now,
    };
    st.panel_files.by_device.insert(dev_id.to_string(), relay_id);
    st.panel_files.by_relay_id.insert(relay_id, relay);
    Ok((relay_id, owner_cid))
}

pub(crate) fn handle_panel_file_request(
    st: &mut HubState,
    cid: u64,
    mut req: PanelFileRequest,
    operation: FileOperation,
    now: Instant,
) -> bool {
    match begin_transfer(st, cid, &req, operation, now) {
        Ok((relay_id, owner)) => {
            req.request_id = relay_id;
            if let Some(slot) = st.sessions.get_mut(&owner) {
                slot.push_control(if operation == FileOperation::Preview {
                    EnvelopePayload::PanelFilePreview(req)
                } else {
                    EnvelopePayload::PanelFileRequest(req)
                });
            }
        }
        Err(outcome) => {
            log_session_panel_file_failure(
                st,
                cid,
                &req.node_id,
                &req.panel_id,
                req.request_id,
                operation.label(),
                outcome,
            );
            push_terminal_to_client(st, cid, &req.node_id, &req.panel_id, req.request_id, outcome);
        }
    }
    true
}

pub(crate) fn handle_upload(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    mut chunk: PanelFileChunk,
    now: Instant,
) -> bool {
    let route = if chunk.seq == 0 {
        let request = PanelFileRequest {
            node_id: chunk.node_id.clone(),
            panel_id: chunk.panel_id.clone(),
            request_id: chunk.request_id,
            path: String::new(),
        };
        begin_transfer(st, cid, &request, FileOperation::Upload, now)
    } else {
        st.panel_files
            .by_device
            .get(dev_id)
            .copied()
            .zip(st.active_node_conn.get(&chunk.node_id).copied())
            .ok_or(PanelFileOutcome::Unavailable)
    };
    let result = route.and_then(|(id, owner)| {
        let relay = st
            .panel_files
            .by_relay_id
            .get_mut(&id)
            .ok_or(PanelFileOutcome::Unavailable)?;
        if relay.operation != FileOperation::Upload
            || relay.client_conn_id != cid
            || relay.client_request_id != chunk.request_id
            || relay.node_id != chunk.node_id
            || relay.panel_id != chunk.panel_id
        {
            return Err(PanelFileOutcome::Refused);
        }
        let unacked =
            usize::try_from(relay.upload.next_seq.saturating_sub(relay.upload_acked_seq)).unwrap_or(usize::MAX);
        if unacked >= relay.upload_window || relay.upload.accept(&chunk).is_err() {
            st.panel_files.remove_relay(id);
            return Err(PanelFileOutcome::Refused);
        }
        relay.last_activity = now;
        chunk.request_id = id;
        let forward = if relay.upload_in_flight_to_node < relay.node_upload_window {
            relay.upload_in_flight_to_node = relay.upload_in_flight_to_node.saturating_add(1);
            Some(chunk.clone())
        } else {
            relay.upload_queued_for_node.push_back(chunk.clone());
            None
        };
        Ok((owner, forward))
    });
    match result {
        Ok((owner, Some(forwarded))) => {
            if let Some(slot) = st.sessions.get_mut(&owner) {
                slot.push_control(EnvelopePayload::PanelFileUpload(forwarded));
            }
        }
        Ok((_, None)) => {}
        Err(outcome) => {
            log_session_panel_file_failure(
                st,
                cid,
                &chunk.node_id,
                &chunk.panel_id,
                chunk.request_id,
                FileOperation::Upload.label(),
                outcome,
            );
            if let Some(slot) = st.sessions.get_mut(&cid) {
                slot.push_control(EnvelopePayload::PanelFileUploadReply(upload_reply(
                    &chunk,
                    outcome,
                    String::new(),
                )));
            }
        }
    }
    true
}

pub(crate) fn handle_upload_reply(st: &mut HubState, cid: u64, mut reply: PanelFileUploadReply, now: Instant) -> bool {
    if st.active_node_conn.get(&reply.node_id) != Some(&cid) {
        return false;
    }
    let id = reply.request_id;
    let Some(relay) = st.panel_files.by_relay_id.get_mut(&id) else {
        return true;
    };
    if relay.operation != FileOperation::Upload
        || relay.node_id != reply.node_id
        || relay.panel_id != reply.panel_id
        || relay.upload_in_flight_to_node == 0
        || reply.seq != relay.upload_acked_seq
    {
        return true;
    }
    let complete =
        reply.seq.checked_add(1) == Some(relay.upload.next_seq) && relay.upload.total == relay.upload.received;
    if reply.outcome == PanelFileOutcome::Ok as i32 && complete == reply.saved_path.is_empty() {
        reply.outcome = PanelFileOutcome::Unavailable as i32;
        reply.saved_path.clear();
    }
    let client = relay.client_conn_id;
    reply.request_id = relay.client_request_id;
    relay.upload_acked_seq = relay.upload_acked_seq.saturating_add(1);
    relay.upload_in_flight_to_node = relay.upload_in_flight_to_node.saturating_sub(1);
    relay.last_activity = now;
    let done = complete || reply.outcome != PanelFileOutcome::Ok as i32;
    if reply.outcome != PanelFileOutcome::Ok as i32 {
        let outcome = PanelFileOutcome::try_from(reply.outcome).unwrap_or(PanelFileOutcome::Unspecified);
        log_panel_file_failure(
            &relay.client_device_id,
            &relay.client_info,
            &reply.node_id,
            &reply.panel_id,
            reply.request_id,
            FileOperation::Upload.label(),
            outcome,
        );
    }
    if relay.pending_cancel.is_some() {
        if done && let Some(relay) = st.panel_files.remove_relay(id) {
            resolve_pending_upload_cancel(st, cid, relay, &reply);
        }
        return true;
    }
    let mut next_for_node = Vec::new();
    if done {
        st.panel_files.remove_relay(id);
    } else {
        while relay.upload_in_flight_to_node < relay.node_upload_window {
            let Some(queued) = relay.upload_queued_for_node.pop_front() else {
                break;
            };
            relay.upload_in_flight_to_node = relay.upload_in_flight_to_node.saturating_add(1);
            next_for_node.push(queued);
        }
    }
    if !next_for_node.is_empty()
        && let Some(slot) = st.sessions.get_mut(&cid)
    {
        for queued in next_for_node {
            slot.push_control(EnvelopePayload::PanelFileUpload(queued));
        }
    }
    if let Some(slot) = st.sessions.get_mut(&client) {
        slot.push_control(EnvelopePayload::PanelFileUploadReply(reply));
    }
    true
}

fn fail_panel_file_chunk_relay(
    st: &mut HubState,
    relay_id: u64,
    client_cid: u64,
    client_req_id: u64,
    chunk: &PanelFileChunk,
    outcome: PanelFileOutcome,
) {
    let removed = st.panel_files.remove_relay(relay_id);
    if let Some(ref r) = removed {
        log_panel_file_failure(
            &r.client_device_id,
            &r.client_info,
            &chunk.node_id,
            &chunk.panel_id,
            client_req_id,
            r.operation.label(),
            outcome,
        );
    }
    push_terminal_to_client(st, client_cid, &chunk.node_id, &chunk.panel_id, client_req_id, outcome);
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
    if relay.operation == FileOperation::Upload || relay.node_id != chunk.node_id || relay.panel_id != chunk.panel_id {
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
        if !relay.allow_video && is_allowed_panel_file_video_media_type(&chunk.media_type) {
            fail_panel_file_chunk_relay(
                st,
                relay_id,
                client_cid,
                client_req_id,
                &chunk,
                PanelFileOutcome::Refused,
            );
            return true;
        }
        let media_ok = is_panel_file_fetch_media_type(&chunk.media_type, relay.allow_video)
            && *declared_media == chunk.media_type
            && (chunk.seq != 0
                || detect_panel_file_fetch_media_type(&chunk.data, relay.allow_video)
                    == Some(chunk.media_type.as_str()));
        if !valid_seq || !size_ok || !media_ok {
            fail_panel_file_chunk_relay(
                st,
                relay_id,
                client_cid,
                client_req_id,
                &chunk,
                PanelFileOutcome::Unavailable,
            );
            return true;
        }
        relay.bytes_relayed = next_bytes;
        relay.expected_seq = relay.expected_seq.saturating_add(1);
        relay.awaiting_ack = !chunk.last;
        relay.last_activity = now;
    } else {
        log_panel_file_failure(
            &relay.client_device_id,
            &relay.client_info,
            &chunk.node_id,
            &chunk.panel_id,
            client_req_id,
            relay.operation.label(),
            outcome,
        );
        if relay.awaiting_ack {
            // Node aborted while client had not yet acknowledged prior chunk; still forward terminal refusal.
            relay.awaiting_ack = false;
        }
    }

    let finished = !is_ok || chunk.last;
    if finished {
        let _ = st.panel_files.remove_relay(relay_id);
    }

    chunk.request_id = client_req_id;
    if let Some(client_slot) = st.sessions.get_mut(&client_cid) {
        if is_ok {
            client_slot.pending_file_chunk = Some(chunk);
            client_slot.wake();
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
        let matches = relay.operation != FileOperation::Upload
            && relay.client_conn_id == cid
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
    let base_total_limit = idle_limit.saturating_mul(4).max(idle_limit);
    let upload_total_limit = base_total_limit.max(MIN_UPLOAD_TOTAL_LIMIT);
    let expired: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| {
            let total_limit = if relay.operation == FileOperation::Upload {
                upload_total_limit
            } else {
                base_total_limit
            };
            now.saturating_duration_since(relay.last_activity) >= idle_limit
                || now.saturating_duration_since(relay.started_at) >= total_limit
                || relay
                    .pending_cancel
                    .as_ref()
                    .is_some_and(|c| now.saturating_duration_since(c.requested_at) >= idle_limit)
        })
        .map(|(&id, _)| id)
        .collect();
    for relay_id in expired {
        if let Some(relay) = st.panel_files.remove_relay(relay_id) {
            if let Some(cancel) = relay.pending_cancel {
                if let Some((client_cid, client_req_id)) = cancel.client_discard {
                    send_discard_reply_to_client(
                        st,
                        client_cid,
                        relay.node_id,
                        relay.panel_id,
                        client_req_id,
                        PanelFileDiscardOutcome::TimedOut,
                    );
                }
            } else {
                notify_node_upload_abandoned(st, &relay, now);
                finish_interrupted(st, relay, PanelFileOutcome::TimedOut);
            }
        }
    }
    let expired_discards: Vec<u64> = st
        .panel_files
        .discards_by_relay_id
        .iter()
        .filter(|(_, d)| now.saturating_duration_since(d.started_at) >= idle_limit)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in expired_discards {
        if let Some(d) = st.panel_files.discards_by_relay_id.remove(&relay_id)
            && let Some(client) = d.client_conn_id
        {
            send_discard_reply_to_client(
                st,
                client,
                d.node_id,
                d.panel_id,
                d.client_request_id,
                PanelFileDiscardOutcome::TimedOut,
            );
        }
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    let now = Instant::now();
    let owned: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.client_conn_id == conn_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in owned {
        abandon_relay_on_client_gone(st, relay_id, now);
    }
    for d in st.panel_files.discards_by_relay_id.values_mut() {
        if d.client_conn_id == Some(conn_id) {
            d.client_conn_id = None;
            d.client_device_id.clear();
        }
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    let now = Instant::now();
    let owned: Vec<u64> = st
        .panel_files
        .by_relay_id
        .iter()
        .filter(|(_, relay)| relay.client_device_id == device_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in owned {
        abandon_relay_on_client_gone(st, relay_id, now);
    }
    st.panel_files.rate_windows.remove(device_id);
    for d in st.panel_files.discards_by_relay_id.values_mut() {
        if d.client_device_id == device_id {
            d.client_conn_id = None;
            d.client_device_id.clear();
        }
    }
    st.panel_files.discard_rate_windows.remove(device_id);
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
            if let Some(cancel) = relay.pending_cancel {
                if let Some((client_cid, client_req_id)) = cancel.client_discard {
                    send_discard_reply_to_client(
                        st,
                        client_cid,
                        relay.node_id,
                        relay.panel_id,
                        client_req_id,
                        PanelFileDiscardOutcome::Unavailable,
                    );
                }
            } else {
                finish_interrupted(st, relay, PanelFileOutcome::Unavailable);
            }
        }
    }
    let affected_discards: Vec<u64> = st
        .panel_files
        .discards_by_relay_id
        .iter()
        .filter(|(_, d)| d.node_id == node_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in affected_discards {
        if let Some(d) = st.panel_files.discards_by_relay_id.remove(&relay_id)
            && let Some(client) = d.client_conn_id
        {
            send_discard_reply_to_client(
                st,
                client,
                d.node_id,
                d.panel_id,
                d.client_request_id,
                PanelFileDiscardOutcome::Unavailable,
            );
        }
    }
}

fn finish_interrupted(st: &mut HubState, relay: ActivePanelFileRelay, outcome: PanelFileOutcome) {
    log_panel_file_failure(
        &relay.client_device_id,
        &relay.client_info,
        &relay.node_id,
        &relay.panel_id,
        relay.client_request_id,
        relay.operation.label(),
        outcome,
    );
    if relay.operation == FileOperation::Upload {
        if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
            slot.push_control(EnvelopePayload::PanelFileUploadReply(PanelFileUploadReply {
                node_id: relay.node_id,
                panel_id: relay.panel_id,
                request_id: relay.client_request_id,
                seq: relay.upload.next_seq.saturating_sub(1),
                outcome: outcome as i32,
                saved_path: String::new(),
            }));
        }
    } else {
        push_terminal_to_client(
            st,
            relay.client_conn_id,
            &relay.node_id,
            &relay.panel_id,
            relay.client_request_id,
            outcome,
        );
    }
}

fn log_session_panel_file_failure(
    st: &HubState,
    client_cid: u64,
    node_id: &str,
    panel_id: &str,
    request_id: u64,
    operation: &'static str,
    outcome: PanelFileOutcome,
) {
    if let Some(slot) = st.sessions.get(&client_cid) {
        log_panel_file_failure(
            &slot.device_id,
            &slot.client,
            node_id,
            panel_id,
            request_id,
            operation,
            outcome,
        );
    }
}

fn log_panel_file_failure(
    device_id: &str,
    client: &SessionClientInfo,
    node_id: &str,
    panel_id: &str,
    request_id: u64,
    operation: &'static str,
    outcome: PanelFileOutcome,
) {
    tracing::info!(
        device_id = %device_id,
        client_software = %client.software,
        client_version = %client.version,
        node_id = %node_id,
        panel_id = %panel_id,
        request_id,
        operation,
        outcome = ?outcome,
        "panel file request failed"
    );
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
        if slot
            .pending_file_chunk
            .as_ref()
            .is_some_and(|c| c.request_id == request_id && c.node_id == node_id && c.panel_id == panel_id)
        {
            slot.pending_file_chunk = None;
        }
        slot.push_control(EnvelopePayload::PanelFileChunk(panel_file_terminal_chunk(
            node_id, panel_id, request_id, outcome, "",
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_upload_queued_chunk_expires_with_its_route() {
        let chunk = PanelFileChunk {
            node_id: "node".into(),
            panel_id: "panel".into(),
            request_id: 7,
            ..Default::default()
        };
        let payload = EnvelopePayload::PanelFileUpload(chunk);
        let now = Instant::now();
        let mut state = PanelFileRelayState::default();
        let route = ActivePanelFileRelay {
            operation: FileOperation::Upload,
            allow_video: false,
            upload: PanelUploadProgress::default(),
            relay_request_id: 7,
            client_conn_id: 1,
            client_device_id: "away".into(),
            client_info: SessionClientInfo::unknown(),
            client_request_id: 2,
            node_id: "node".into(),
            panel_id: "panel".into(),
            expected_seq: 0,
            awaiting_ack: true,
            upload_window: 1,
            node_upload_window: 1,
            upload_acked_seq: 0,
            upload_in_flight_to_node: 1,
            upload_queued_for_node: VecDeque::new(),
            pending_cancel: None,
            bytes_relayed: 0,
            declared_total_size: None,
            declared_media_type: None,
            started_at: now,
            last_activity: now,
        };
        assert!(!state.permits_queued(Some(&payload)));
        state.by_relay_id.insert(7, route);
        assert!(state.permits_queued(Some(&payload)));
        state.remove_relay(7);
        assert!(!state.permits_queued(Some(&payload)));
    }
}
