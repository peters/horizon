mod stream;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_NETWORK_SHARE_V1, DeviceRole, EnvelopePayload, MAX_NETWORK_SHARE_STREAMS, MAX_NETWORK_STREAM_DATA_BYTES,
    NETWORK_STREAM_CONNECT_TIMEOUT_MS, NETWORK_STREAM_INITIAL_WINDOW_BYTES, NetworkCidr, NetworkShareOffer,
    NetworkStreamClose, NetworkStreamData, NetworkStreamOpen, NetworkStreamOutcome, NetworkStreamResult,
    NetworkStreamWindow, ProtocolValidationError, SyncEnvelope, host_allowed_by_cidrs, parse_private_cidr,
    validate_network_stream_host,
};

use crate::server::{HubState, SharedHub};
use crate::session::MAX_NETWORK_CONTROL_QUEUE;

pub use self::stream::{NetworkStream, NetworkStreamOpenError};
use self::stream::{StreamRx, StreamTx};

const MAX_CONTROL_FRAMES_PER_STEP: usize = 16;
const MAX_DATA_FRAMES_PER_STEP: usize = 8;

/// Snapshot of the currently active away-device network share, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkShareStatus {
    pub device_id: String,
    pub device_label: String,
    pub network_label: String,
    pub cidrs: Vec<String>,
    pub open_streams: usize,
    pub bytes_to_device: u64,
    pub bytes_from_device: u64,
}

enum StreamPhase {
    Opening {
        started_at: Instant,
        reply: mpsc::SyncSender<NetworkStreamOutcome>,
    },
    Open,
}

struct StreamEntry {
    host: String,
    port: u16,
    phase: StreamPhase,
    hub_send_window: u32,
    device_send_window: u32,
    rx: Arc<StreamRx>,
    tx: Arc<StreamTx>,
    bytes_to_device: u64,
    bytes_from_device: u64,
}

impl StreamEntry {
    fn close_local_handles(&mut self) {
        self.rx.mark_closed();
        self.tx.mark_closed();
    }
}

struct ActiveShare {
    generation: u64,
    conn_id: u64,
    device_id: String,
    device_label: String,
    network_label: String,
    cidrs: Vec<NetworkCidr>,
    cidr_strings: Vec<String>,
    next_stream_id: u64,
    streams: HashMap<u64, StreamEntry>,
    round_robin_cursor: u64,
    total_bytes_to_device: u64,
    total_bytes_from_device: u64,
}

impl ActiveShare {
    fn alloc_stream_id(&mut self) -> u64 {
        loop {
            let id = self.next_stream_id.max(1);
            self.next_stream_id = id.wrapping_add(1).max(1);
            if !self.streams.contains_key(&id) {
                return id;
            }
        }
    }

    fn status(&self) -> NetworkShareStatus {
        let open_streams = self
            .streams
            .values()
            .filter(|s| matches!(s.phase, StreamPhase::Open))
            .count();
        NetworkShareStatus {
            device_id: self.device_id.clone(),
            device_label: self.device_label.clone(),
            network_label: self.network_label.clone(),
            cidrs: self.cidr_strings.clone(),
            open_streams,
            bytes_to_device: self.total_bytes_to_device,
            bytes_from_device: self.total_bytes_from_device,
        }
    }
}

/// RAM-only hub state for the single active away-device network share and its relayed TCP streams.
pub(crate) struct NetworkShareState {
    next_generation: u64,
    /// Never reset: a frame for a stream of an earlier share on the same session must not match
    /// a stream of a later share.
    next_stream_id: u64,
    active: Option<ActiveShare>,
}

impl Default for NetworkShareState {
    fn default() -> Self {
        Self {
            next_generation: 1,
            next_stream_id: 1,
            active: None,
        }
    }
}

impl NetworkShareState {
    pub(crate) fn status(&self) -> Option<NetworkShareStatus> {
        self.active.as_ref().map(ActiveShare::status)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndShareSignal {
    Silent,
    CloseStreamsOnly,
    CloseStreamsAndNotifyInactive,
}

pub(crate) fn handle_network_share_offer(st: &mut HubState, cid: u64, offer: NetworkShareOffer) -> bool {
    let Some(slot) = st.sessions.get(&cid) else {
        return false;
    };
    if slot.role != DeviceRole::Full
        || slot.node_id.is_some()
        || !slot.capabilities.contains(CAPABILITY_NETWORK_SHARE_V1)
    {
        return false;
    }
    let device_id = slot.device_id.clone();
    let device_label = slot.display_name.clone();

    if !offer.active {
        if st.network_share.active.as_ref().is_some_and(|s| s.conn_id == cid) {
            end_active_share(st, "device_stopped", EndShareSignal::Silent);
        }
        return true;
    }

    if offer.cidrs.is_empty() {
        return false;
    }
    let mut parsed_cidrs = Vec::with_capacity(offer.cidrs.len());
    let mut cidr_strings = Vec::with_capacity(offer.cidrs.len());
    for raw in &offer.cidrs {
        let Ok(cidr) = parse_private_cidr(raw) else {
            return false;
        };
        let text = cidr.to_string();
        if !cidr_strings.contains(&text) {
            parsed_cidrs.push(cidr);
            cidr_strings.push(text);
        }
    }

    if let Some(prev) = st.network_share.active.as_ref() {
        let signal = if prev.conn_id == cid {
            EndShareSignal::CloseStreamsOnly
        } else {
            EndShareSignal::CloseStreamsAndNotifyInactive
        };
        end_active_share(st, "replaced", signal);
    }

    let generation = st.network_share.next_generation.max(1);
    st.network_share.next_generation = generation.wrapping_add(1).max(1);

    tracing::info!(
        device_id = %device_id,
        label = %offer.label,
        cidrs = ?cidr_strings,
        "network share started"
    );

    st.network_share.active = Some(ActiveShare {
        generation,
        conn_id: cid,
        device_id,
        device_label,
        network_label: offer.label,
        cidrs: parsed_cidrs,
        cidr_strings,
        next_stream_id: st.network_share.next_stream_id.max(1),
        streams: HashMap::new(),
        round_robin_cursor: 0,
        total_bytes_to_device: 0,
        total_bytes_from_device: 0,
    });
    true
}

pub(crate) fn handle_network_stream_result(st: &mut HubState, cid: u64, result: NetworkStreamResult) -> bool {
    let Some(share) = st.network_share.active.as_mut() else {
        return true;
    };
    if share.conn_id != cid {
        return true;
    }
    let outcome = NetworkStreamOutcome::try_from(result.outcome).unwrap_or(NetworkStreamOutcome::Unspecified);
    let Some(entry) = share.streams.get_mut(&result.stream_id) else {
        return true;
    };

    if matches!(entry.phase, StreamPhase::Open) {
        if let Some(mut removed) = share.streams.remove(&result.stream_id) {
            removed.close_local_handles();
            log_stream_closed(result.stream_id, &removed, "duplicate_result");
            let _ = queue_stream_close(st, cid, result.stream_id);
        }
        return true;
    }

    if outcome == NetworkStreamOutcome::Opened {
        let prev = std::mem::replace(&mut entry.phase, StreamPhase::Open);
        if let StreamPhase::Opening { reply, .. } = prev {
            let _ = reply.try_send(NetworkStreamOutcome::Opened);
        }
    } else if let Some(mut removed) = share.streams.remove(&result.stream_id) {
        removed.close_local_handles();
        log_stream_closed(result.stream_id, &removed, outcome_name(outcome));
        if let StreamPhase::Opening { reply, .. } = removed.phase {
            let _ = reply.try_send(outcome);
        }
    }
    true
}

pub(crate) fn handle_network_stream_data(st: &mut HubState, cid: u64, data: &NetworkStreamData) -> bool {
    let Some(share) = st.network_share.active.as_mut() else {
        return true;
    };
    if share.conn_id != cid {
        return true;
    }
    let Some(entry) = share.streams.get_mut(&data.stream_id) else {
        return true;
    };
    let len = data.data.len();
    let len_u32 = u32::try_from(len).unwrap_or(u32::MAX);
    if !matches!(entry.phase, StreamPhase::Open) || len_u32 > entry.device_send_window {
        if let Some(mut removed) = share.streams.remove(&data.stream_id) {
            removed.close_local_handles();
            log_stream_closed(data.stream_id, &removed, "window_or_state_violation");
            let _ = queue_stream_close(st, cid, data.stream_id);
        }
        return true;
    }
    entry.device_send_window -= len_u32;
    let len_u64 = len as u64;
    entry.bytes_from_device = entry.bytes_from_device.saturating_add(len_u64);
    share.total_bytes_from_device = share.total_bytes_from_device.saturating_add(len_u64);
    entry.rx.push_bytes(&data.data);
    true
}

pub(crate) fn handle_network_stream_window(st: &mut HubState, cid: u64, window: NetworkStreamWindow) -> bool {
    let Some(share) = st.network_share.active.as_mut() else {
        return true;
    };
    if share.conn_id != cid {
        return true;
    }
    let Some(entry) = share.streams.get_mut(&window.stream_id) else {
        return true;
    };
    if !matches!(entry.phase, StreamPhase::Open) {
        return true;
    }
    entry.hub_send_window = entry
        .hub_send_window
        .saturating_add(window.credit_bytes)
        .min(NETWORK_STREAM_INITIAL_WINDOW_BYTES);
    true
}

pub(crate) fn handle_network_stream_close(st: &mut HubState, cid: u64, close: NetworkStreamClose) -> bool {
    let Some(share) = st.network_share.active.as_mut() else {
        return true;
    };
    if share.conn_id != cid {
        return true;
    }
    if let Some(mut removed) = share.streams.remove(&close.stream_id) {
        removed.close_local_handles();
        log_stream_closed(close.stream_id, &removed, "remote_close");
        if let StreamPhase::Opening { reply, .. } = removed.phase {
            let _ = reply.try_send(NetworkStreamOutcome::Failed);
        }
    }
    true
}

pub(crate) fn collect_network_share_outbound(st: &mut HubState, cid: u64, out: &mut Vec<SyncEnvelope>) {
    if let Some(slot) = st.sessions.get_mut(&cid) {
        for _ in 0..MAX_CONTROL_FRAMES_PER_STEP {
            let Some(payload) = slot.network_control.pop_front() else {
                break;
            };
            out.push(SyncEnvelope { payload: Some(payload) });
        }
    }

    let Some(share) = st.network_share.active.as_mut() else {
        return;
    };
    if share.conn_id != cid || share.streams.is_empty() {
        return;
    }

    let mut open_ids: Vec<u64> = share
        .streams
        .iter()
        .filter_map(|(&id, s)| matches!(s.phase, StreamPhase::Open).then_some(id))
        .collect();
    if open_ids.is_empty() {
        return;
    }
    open_ids.sort_unstable();
    let start_idx = open_ids.partition_point(|&id| id <= share.round_robin_cursor);
    open_ids.rotate_left(start_idx);

    let mut sent_data_frames = 0usize;
    let mut finished_streams = Vec::new();
    let mut last_served = share.round_robin_cursor;

    while sent_data_frames < MAX_DATA_FRAMES_PER_STEP {
        let mut progressed = false;
        for &stream_id in &open_ids {
            if sent_data_frames >= MAX_DATA_FRAMES_PER_STEP {
                break;
            }
            let Some(entry) = share.streams.get_mut(&stream_id) else {
                continue;
            };
            let max_bytes = (entry.hub_send_window as usize).min(MAX_NETWORK_STREAM_DATA_BYTES);
            let (chunk, drain_done) = entry.tx.pop_chunk(max_bytes);
            if !chunk.is_empty() {
                let len = chunk.len();
                let len_u32 = u32::try_from(len).unwrap_or(u32::MAX);
                entry.hub_send_window = entry.hub_send_window.saturating_sub(len_u32);
                entry.bytes_to_device = entry.bytes_to_device.saturating_add(len as u64);
                share.total_bytes_to_device = share.total_bytes_to_device.saturating_add(len as u64);
                out.push(SyncEnvelope {
                    payload: Some(EnvelopePayload::NetworkStreamData(NetworkStreamData {
                        stream_id,
                        data: chunk,
                    })),
                });
                sent_data_frames += 1;
                last_served = stream_id;
                progressed = true;
            }
            if drain_done && !finished_streams.contains(&stream_id) {
                finished_streams.push(stream_id);
            }
        }
        if !progressed {
            break;
        }
    }
    share.round_robin_cursor = last_served;

    for stream_id in finished_streams {
        if let Some(mut removed) = share.streams.remove(&stream_id) {
            removed.close_local_handles();
            log_stream_closed(stream_id, &removed, "local_close");
            out.push(SyncEnvelope {
                payload: Some(EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id })),
            });
        }
    }
}

pub(crate) fn open_network_stream(
    shared: &Arc<SharedHub>,
    host: &str,
    port: u16,
) -> Result<NetworkStream, NetworkStreamOpenError> {
    validate_network_stream_host(host)?;
    if port == 0 {
        return Err(NetworkStreamOpenError::InvalidTarget(
            ProtocolValidationError::InvalidPayload("network_stream_open.port"),
        ));
    }

    let (share_gen, stream_id, rx, tx, reply_rx) = {
        let mut st = shared.lock();
        let Some(share) = st.network_share.active.as_mut() else {
            return Err(NetworkStreamOpenError::NoActiveShare);
        };
        if !host_allowed_by_cidrs(host, &share.cidrs) {
            return Err(NetworkStreamOpenError::RefusedScope);
        }
        if share.streams.len() >= MAX_NETWORK_SHARE_STREAMS {
            return Err(NetworkStreamOpenError::StreamLimit);
        }
        let conn_id = share.conn_id;
        let share_gen = share.generation;
        let stream_id = share.alloc_stream_id();
        let rx = Arc::new(StreamRx::new());
        let tx = Arc::new(StreamTx::new());
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        share.streams.insert(
            stream_id,
            StreamEntry {
                host: host.to_string(),
                port,
                phase: StreamPhase::Opening {
                    started_at: Instant::now(),
                    reply: reply_tx,
                },
                hub_send_window: NETWORK_STREAM_INITIAL_WINDOW_BYTES,
                device_send_window: NETWORK_STREAM_INITIAL_WINDOW_BYTES,
                rx: Arc::clone(&rx),
                tx: Arc::clone(&tx),
                bytes_to_device: 0,
                bytes_from_device: 0,
            },
        );
        if !push_network_control_or_overflow(
            &mut st,
            conn_id,
            EnvelopePayload::NetworkStreamOpen(NetworkStreamOpen {
                stream_id,
                host: host.to_string(),
                port: u32::from(port),
            }),
        ) {
            return Err(NetworkStreamOpenError::ShareClosed);
        }
        (share_gen, stream_id, rx, tx, reply_rx)
    };

    let timeout = Duration::from_millis(NETWORK_STREAM_CONNECT_TIMEOUT_MS);
    match reply_rx.recv_timeout(timeout) {
        Ok(NetworkStreamOutcome::Opened) => Ok(NetworkStream::new(Arc::clone(shared), share_gen, stream_id, rx, tx)),
        Ok(outcome) => Err(NetworkStreamOpenError::Outcome(outcome)),
        Err(RecvTimeoutError::Disconnected) => Err(NetworkStreamOpenError::ShareClosed),
        Err(RecvTimeoutError::Timeout) => {
            let mut st = shared.lock();
            if let Some(share) = st.network_share.active.as_mut()
                && share.generation == share_gen
                && let Some(mut removed) = share.streams.remove(&stream_id)
            {
                let conn_id = share.conn_id;
                removed.close_local_handles();
                log_stream_closed(stream_id, &removed, "connect_timeout");
                let _ = queue_stream_close(&mut st, conn_id, stream_id);
            }
            Err(NetworkStreamOpenError::Outcome(NetworkStreamOutcome::Timeout))
        }
    }
}

pub(crate) fn sweep_expired_network_streams(st: &mut HubState, now: Instant) {
    let limit = Duration::from_millis(NETWORK_STREAM_CONNECT_TIMEOUT_MS);
    let Some(share) = st.network_share.active.as_ref() else {
        return;
    };
    let conn_id = share.conn_id;
    let expired: Vec<u64> = share
        .streams
        .iter()
        .filter_map(|(&id, entry)| match entry.phase {
            StreamPhase::Opening { started_at, .. } if now.saturating_duration_since(started_at) >= limit => Some(id),
            _ => None,
        })
        .collect();
    for stream_id in expired {
        let removed = st
            .network_share
            .active
            .as_mut()
            .filter(|s| s.conn_id == conn_id)
            .and_then(|s| s.streams.remove(&stream_id));
        if let Some(mut removed) = removed {
            removed.close_local_handles();
            log_stream_closed(stream_id, &removed, "connect_timeout");
            if let StreamPhase::Opening { reply, .. } = removed.phase {
                let _ = reply.try_send(NetworkStreamOutcome::Timeout);
            }
            if !queue_stream_close(st, conn_id, stream_id) {
                break;
            }
        }
    }
}

pub(crate) fn stop_network_share_locked(st: &mut HubState, reason: &'static str) -> bool {
    if st.network_share.active.is_some() {
        end_active_share(st, reason, EndShareSignal::CloseStreamsAndNotifyInactive);
        true
    } else {
        false
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    if st.network_share.active.as_ref().is_some_and(|s| s.conn_id == conn_id) {
        end_active_share(st, "session_closed", EndShareSignal::Silent);
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    if st
        .network_share
        .active
        .as_ref()
        .is_some_and(|s| s.device_id == device_id)
    {
        end_active_share(st, "device_revoked", EndShareSignal::Silent);
    }
}

pub(super) fn grant_device_window(shared: &Arc<SharedHub>, share_gen: u64, stream_id: u64, credit_bytes: u32) {
    let mut st = shared.lock();
    let Some(share) = st.network_share.active.as_mut() else {
        return;
    };
    if share.generation != share_gen {
        return;
    }
    let Some(entry) = share.streams.get_mut(&stream_id) else {
        return;
    };
    if !matches!(entry.phase, StreamPhase::Open) {
        return;
    }
    entry.device_send_window = entry
        .device_send_window
        .saturating_add(credit_bytes)
        .min(NETWORK_STREAM_INITIAL_WINDOW_BYTES);
    let conn_id = share.conn_id;
    let _ = push_network_control_or_overflow(
        &mut st,
        conn_id,
        EnvelopePayload::NetworkStreamWindow(NetworkStreamWindow {
            stream_id,
            credit_bytes,
        }),
    );
}

pub(super) fn local_close_stream(shared: &Arc<SharedHub>, share_gen: u64, stream_id: u64) {
    let mut st = shared.lock();
    let Some(share) = st.network_share.active.as_mut() else {
        return;
    };
    if share.generation != share_gen {
        return;
    }
    let conn_id = share.conn_id;
    if let Some(mut removed) = share.streams.remove(&stream_id) {
        removed.close_local_handles();
        log_stream_closed(stream_id, &removed, "local_close");
        let _ = queue_stream_close(&mut st, conn_id, stream_id);
    }
}

fn end_active_share(st: &mut HubState, reason: &'static str, signal: EndShareSignal) {
    let Some(share) = st.network_share.active.take() else {
        return;
    };
    st.network_share.next_stream_id = share.next_stream_id;
    tracing::info!(
        device_id = %share.device_id,
        label = %share.network_label,
        cidrs = ?share.cidr_strings,
        reason,
        "network share ended"
    );
    let mut send_to_device = signal != EndShareSignal::Silent;
    for (stream_id, mut entry) in share.streams {
        entry.close_local_handles();
        log_stream_closed(stream_id, &entry, reason);
        if send_to_device && !queue_stream_close(st, share.conn_id, stream_id) {
            send_to_device = false;
        }
    }
    if signal == EndShareSignal::CloseStreamsAndNotifyInactive && send_to_device {
        let _ = push_network_control_or_overflow(
            st,
            share.conn_id,
            EnvelopePayload::NetworkShareOffer(NetworkShareOffer {
                active: false,
                label: String::new(),
                cidrs: Vec::new(),
            }),
        );
    }
}

fn push_network_control_or_overflow(st: &mut HubState, conn_id: u64, payload: EnvelopePayload) -> bool {
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return false;
    };
    if slot.push_network_control(payload) {
        return true;
    }
    let device_id = slot.device_id.clone();
    slot.disconnect.store(true, Ordering::Release);
    slot.wake();
    tracing::warn!(
        conn_id,
        device_id = %device_id,
        queue_limit = MAX_NETWORK_CONTROL_QUEUE,
        "network share control queue overflowed; ending share and disconnecting session"
    );
    if st.network_share.active.as_ref().is_some_and(|s| s.conn_id == conn_id) {
        end_active_share(st, "control_overflow", EndShareSignal::Silent);
    }
    false
}

fn queue_stream_close(st: &mut HubState, conn_id: u64, stream_id: u64) -> bool {
    push_network_control_or_overflow(
        st,
        conn_id,
        EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id }),
    )
}

fn log_stream_closed(stream_id: u64, entry: &StreamEntry, outcome: &'static str) {
    tracing::debug!(
        stream_id,
        host = %entry.host,
        port = entry.port,
        outcome,
        bytes_to_device = entry.bytes_to_device,
        bytes_from_device = entry.bytes_from_device,
        "network stream closed"
    );
}

const fn outcome_name(outcome: NetworkStreamOutcome) -> &'static str {
    match outcome {
        NetworkStreamOutcome::Unspecified => "unspecified",
        NetworkStreamOutcome::Opened => "opened",
        NetworkStreamOutcome::RefusedScope => "refused_scope",
        NetworkStreamOutcome::Unreachable => "unreachable",
        NetworkStreamOutcome::Timeout => "timeout",
        NetworkStreamOutcome::Limit => "limit",
        NetworkStreamOutcome::Failed => "failed",
    }
}

#[cfg(test)]
mod tests;
