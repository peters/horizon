//! Private `push-target-v1` routing between authenticated away sessions and the embedded home.
//! Leaves the durable input lane untouched and drops replies when a session disconnects.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_PUSH_TARGET_V1 as CAP, DeviceRole, EnvelopePayload, PushAlertCommand, PushAlertState, PushTargetClear,
    PushTargetRegister,
};

use crate::{is_internal_home_publisher, server::HubState, session::SessionSlot};

const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const REPLY_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const SNAPSHOT_RETRY_BACKOFF: Duration = Duration::from_secs(1);
const MAX_PENDING_PUSH_CALLS: usize = 16;

/// Request forwarded from an authenticated away device to the embedded home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushTargetRequest {
    Register(PushTargetRegister),
    Clear(PushTargetClear),
    Command(PushAlertCommand),
    Snapshot { node_id: String },
}

impl PushTargetRequest {
    #[must_use]
    pub fn node_id(&self) -> &str {
        match self {
            Self::Register(r) => &r.node_id,
            Self::Clear(c) => &c.node_id,
            Self::Command(c) => &c.node_id,
            Self::Snapshot { node_id } => node_id,
        }
    }
}

/// Bounded call delivered to the embedded home over `HubConfig::push_target`.
pub struct PushTargetCall {
    device_id: String,
    request: PushTargetRequest,
    reply: SyncSender<(u64, PushAlertState)>,
    disconnected: Arc<AtomicBool>,
    waker: Arc<mio::Waker>,
    started: Instant,
    state_seq: Arc<AtomicU64>,
}

impl PushTargetCall {
    /// Device of the authenticated session that made the call, never an id from the request.
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    #[must_use]
    pub const fn request(&self) -> &PushTargetRequest {
        &self.request
    }

    #[must_use]
    pub fn active(&self) -> bool {
        !self.remaining().is_zero()
    }

    #[must_use]
    pub fn remaining(&self) -> Duration {
        if self.disconnected.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            CALL_TIMEOUT.saturating_sub(self.started.elapsed())
        }
    }

    /// Sends the updated authoritative state back to the requesting session if still open.
    pub fn finish(self, state: PushAlertState) {
        if self.disconnected.load(Ordering::Acquire) {
            return;
        }
        let seq = self.state_seq.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        let _ = self.reply.try_send((seq, state));
        let _ = self.waker.wake();
    }
}

struct PendingCall {
    started: Instant,
    rx: Receiver<(u64, PushAlertState)>,
}

/// Per-session bounded call queue, initial snapshot, and monotonic state broadcast slot.
pub(crate) struct PushTargetSlot {
    waker: Arc<mio::Waker>,
    state_seq: Arc<AtomicU64>,
    pending_calls: VecDeque<PendingCall>,
    queued_requests: VecDeque<(Instant, PushTargetRequest)>,
    snapshot_pending: Option<PendingCall>,
    snapshot_needed: bool,
    snapshot_retry_after: Option<Instant>,
    broadcast: Option<(u64, PushAlertState)>,
    last_state: Option<PushAlertState>,
    last_delivered_seq: u64,
    resend_last: bool,
}

impl PushTargetSlot {
    pub(crate) fn new(waker: Arc<mio::Waker>) -> Self {
        Self {
            waker,
            state_seq: Arc::new(AtomicU64::new(0)),
            pending_calls: VecDeque::new(),
            queued_requests: VecDeque::new(),
            snapshot_pending: None,
            snapshot_needed: false,
            snapshot_retry_after: None,
            broadcast: None,
            last_state: None,
            last_delivered_seq: 0,
            resend_last: false,
        }
    }

    fn in_flight_count(&self) -> usize {
        self.pending_calls.len() + self.queued_requests.len()
    }

    fn next_seq(&self) -> u64 {
        self.state_seq.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }

    pub(crate) fn set_broadcast(&mut self, state: PushAlertState) {
        let seq = self.next_seq();
        self.snapshot_needed = false;
        self.snapshot_retry_after = None;
        self.resend_last = false;
        self.last_state = Some(state.clone());
        self.broadcast = Some((seq, state));
        let _ = self.waker.wake();
    }

    pub(crate) fn request_resend_last(&mut self) {
        if self.last_state.is_some() {
            self.resend_last = true;
            let _ = self.waker.wake();
        }
    }

    pub(crate) fn take_outbound(&mut self) -> Option<PushAlertState> {
        let mut best: Option<(u64, PushAlertState)> = None;
        let last_delivered = self.last_delivered_seq;
        let mut consider = |candidate: (u64, PushAlertState)| {
            if candidate.0 > last_delivered && best.as_ref().is_none_or(|(seq, _)| candidate.0 > *seq) {
                best = Some(candidate);
            }
        };

        while let Some(front) = self.pending_calls.front() {
            match front.rx.try_recv() {
                Ok(item) => {
                    let _ = self.pending_calls.pop_front();
                    consider(item);
                }
                Err(TryRecvError::Empty) if front.started.elapsed() < REPLY_WAIT_TIMEOUT => break,
                Err(_) => {
                    let _ = self.pending_calls.pop_front();
                }
            }
        }

        if let Some(item) = self.broadcast.take() {
            consider(item);
        }

        if let Some(item) = take_slot(&mut self.snapshot_pending) {
            consider(item);
        }

        if let Some((seq, state)) = best {
            self.snapshot_pending = None;
            self.snapshot_needed = false;
            self.snapshot_retry_after = None;
            self.resend_last = false;
            self.last_delivered_seq = seq;
            self.last_state = Some(state.clone());
            return Some(state);
        }

        if self.resend_last {
            self.resend_last = false;
            return self.last_state.clone();
        }
        None
    }
}

fn take_slot(slot: &mut Option<PendingCall>) -> Option<(u64, PushAlertState)> {
    let pending = slot.as_ref()?;
    match pending.rx.try_recv() {
        Ok(item) => {
            *slot = None;
            Some(item)
        }
        Err(TryRecvError::Empty) if pending.started.elapsed() < REPLY_WAIT_TIMEOUT => None,
        Err(_) => {
            *slot = None;
            None
        }
    }
}

/// Both `Full` and `ViewAndApprove` away devices may manage push alerts; publishers may not.
pub(crate) fn allowed(slot: &SessionSlot) -> bool {
    matches!(slot.role, DeviceRole::Full | DeviceRole::ViewAndApprove)
        && slot.node_id.is_none()
        && !slot.has_node_grant
        && !is_internal_home_publisher(&slot.device_id)
        && slot.capabilities.contains(CAP)
}

/// Away devices with a session of a person. A session with only this capability refreshes push state,
/// so it does not show that a person is present.
pub(crate) fn present_device_ids(st: &HubState) -> Vec<String> {
    let mut ids: Vec<String> = st
        .sessions
        .values()
        .filter(|slot| shows_presence(slot))
        .map(|slot| slot.device_id.clone())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn shows_presence(slot: &SessionSlot) -> bool {
    let only_push_state = slot.capabilities.len() == 1 && slot.capabilities.contains(CAP);
    !slot.disconnect.load(Ordering::Acquire) && !is_internal_home_publisher(&slot.device_id) && !only_push_state
}

pub(crate) fn negotiate(slot: &mut SessionSlot, caps: &mut Vec<String>, embedded: bool) {
    if embedded && allowed(slot) {
        caps.push(CAP.into());
    } else {
        slot.capabilities.remove(CAP);
    }
}

pub(crate) fn request_initial_snapshot(st: &mut HubState, conn_id: u64) {
    let Some((local_node, tx)) = st.config.push_target.as_ref() else {
        return;
    };
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    request_snapshot_slot(slot, local_node, tx);
}

pub(crate) fn retry_snapshot_if_needed(
    slot: &mut SessionSlot,
    push_target: Option<&(String, mpsc::SyncSender<PushTargetCall>)>,
) {
    let Some((local_node, tx)) = push_target else {
        return;
    };
    pump_queued_calls(slot, tx);
    if slot.push_target.snapshot_needed
        && slot.push_target.snapshot_pending.is_none()
        && slot.push_target.last_state.is_none()
        && slot
            .push_target
            .snapshot_retry_after
            .is_none_or(|at| Instant::now() >= at)
    {
        request_snapshot_slot(slot, local_node, tx);
    }
}

fn request_snapshot_slot(slot: &mut SessionSlot, local_node: &str, tx: &mpsc::SyncSender<PushTargetCall>) {
    if !allowed(slot) {
        return;
    }
    let (reply, rx) = mpsc::sync_channel(1);
    let started = Instant::now();
    let call = PushTargetCall {
        device_id: slot.device_id.clone(),
        request: PushTargetRequest::Snapshot {
            node_id: local_node.to_owned(),
        },
        reply,
        disconnected: Arc::clone(&slot.disconnect),
        waker: Arc::clone(&slot.push_target.waker),
        started,
        state_seq: Arc::clone(&slot.push_target.state_seq),
    };
    match tx.try_send(call) {
        Ok(()) => {
            slot.push_target.snapshot_pending = Some(PendingCall { started, rx });
            slot.push_target.snapshot_needed = false;
            slot.push_target.snapshot_retry_after = None;
        }
        Err(mpsc::TrySendError::Full(_)) => {
            if !slot.push_target.snapshot_needed {
                tracing::warn!(device_id = %slot.device_id, "push-target channel full; will retry initial snapshot");
            }
            slot.push_target.snapshot_needed = true;
            slot.push_target.snapshot_retry_after = Some(Instant::now() + SNAPSHOT_RETRY_BACKOFF);
        }
        Err(mpsc::TrySendError::Disconnected(_)) => {
            tracing::warn!(device_id = %slot.device_id, "push-target channel closed; stopping initial snapshot retries");
            slot.push_target.snapshot_needed = false;
            slot.push_target.snapshot_retry_after = None;
        }
    }
}

fn pump_queued_calls(slot: &mut SessionSlot, tx: &mpsc::SyncSender<PushTargetCall>) {
    while let Some((queued_at, _)) = slot.push_target.queued_requests.front() {
        if queued_at.elapsed() >= CALL_TIMEOUT {
            let _ = slot.push_target.queued_requests.pop_front();
            slot.push_target.request_resend_last();
            continue;
        }
        let Some((queued_at, request)) = slot.push_target.queued_requests.pop_front() else {
            break;
        };
        let (reply, rx) = mpsc::sync_channel(1);
        let started = Instant::now();
        let call = PushTargetCall {
            device_id: slot.device_id.clone(),
            request,
            reply,
            disconnected: Arc::clone(&slot.disconnect),
            waker: Arc::clone(&slot.push_target.waker),
            started,
            state_seq: Arc::clone(&slot.push_target.state_seq),
        };
        match tx.try_send(call) {
            Ok(()) => {
                slot.push_target.pending_calls.push_back(PendingCall { started, rx });
            }
            Err(mpsc::TrySendError::Full(call)) => {
                slot.push_target.queued_requests.push_front((queued_at, call.request));
                break;
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                tracing::warn!(device_id = %slot.device_id, "push-target channel closed; dropping queued calls");
                slot.push_target.queued_requests.clear();
                slot.push_target.request_resend_last();
                break;
            }
        }
    }
}

pub(crate) fn dispatch(st: &mut HubState, conn_id: u64, request: PushTargetRequest) -> bool {
    let Some((local_node, tx)) = st.config.push_target.as_ref() else {
        return false;
    };
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return false;
    };
    dispatch_slot(slot, local_node, tx, request)
}

fn dispatch_slot(
    slot: &mut SessionSlot,
    local_node: &str,
    tx: &mpsc::SyncSender<PushTargetCall>,
    request: PushTargetRequest,
) -> bool {
    if !allowed(slot) || request.node_id() != local_node {
        return false;
    }
    pump_queued_calls(slot, tx);
    if slot.push_target.in_flight_count() >= MAX_PENDING_PUSH_CALLS {
        tracing::debug!(
            device_id = %slot.device_id,
            "push-target bounded call queue full; requesting state resend"
        );
        slot.push_target.request_resend_last();
        return true;
    }
    slot.push_target.queued_requests.push_back((Instant::now(), request));
    pump_queued_calls(slot, tx);
    true
}

pub(crate) fn broadcast(st: &mut HubState, state: &PushAlertState) -> usize {
    let mut delivered = 0;
    for slot in st.sessions.values_mut() {
        if allowed(slot) {
            slot.push_target.set_broadcast(state.clone());
            delivered += 1;
        }
    }
    delivered
}

/// Only the owner of the push target gets its own device ID. Each other device gets an empty value.
pub(crate) fn wrap_state(mut state: PushAlertState, receiver_device_id: &str) -> EnvelopePayload {
    if state.target_device_id != receiver_device_id {
        state.target_device_id.clear();
    }
    EnvelopePayload::PushAlertState(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceInfo, auth::AuthenticatedDevice, session::SessionClientInfo};
    use horizon_sync_protocol::{PushAlertCommandKind, PushSnoozeScopeKind};

    fn test_slot(role: DeviceRole, device_id: &str) -> SessionSlot {
        let auth = AuthenticatedDevice {
            info: DeviceInfo {
                device_id: device_id.into(),
                display_name: "Away".into(),
                role,
                node_id: String::new(),
                created_at_ms: 1,
                revoked_at_ms: None,
                last_seen_ms: 1,
            },
            token_sha256: [0; 32],
        };
        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
        SessionSlot::new(
            &auth,
            "Away".into(),
            None,
            [CAP.into()].into(),
            SessionClientInfo::unknown(),
            Arc::new(AtomicBool::new(false)),
            waker,
        )
    }

    fn cmd_req(req_id: &str) -> PushTargetRequest {
        PushTargetRequest::Command(PushAlertCommand {
            node_id: "home".into(),
            request_id: req_id.into(),
            kind: PushAlertCommandKind::Wake as i32,
            scope_kind: PushSnoozeScopeKind::Home as i32,
            scope_id: String::new(),
            until_unix_secs: 0,
            repository: String::new(),
            number: 0,
        })
    }

    #[test]
    fn push_target_policy_allows_both_away_roles_and_refuses_publishers() {
        for role in [DeviceRole::Full, DeviceRole::ViewAndApprove] {
            let mut slot = test_slot(role, "away-1");
            let mut caps = Vec::new();
            negotiate(&mut slot, &mut caps, true);
            assert_eq!(caps, [CAP]);
            assert!(allowed(&slot));
        }

        let mut granted = test_slot(DeviceRole::Full, "away-2");
        granted.has_node_grant = true;
        assert!(!allowed(&granted));

        let mut publisher = test_slot(DeviceRole::Full, "node-1");
        publisher.node_id = Some("home".into());
        assert!(!allowed(&publisher));

        let mut disabled = test_slot(DeviceRole::Full, "away-3");
        let mut caps = Vec::new();
        negotiate(&mut disabled, &mut caps, false);
        assert!(caps.is_empty());
        assert!(!allowed(&disabled));
    }

    #[test]
    fn push_target_call_drops_after_disconnect_and_coalesces_broadcast() {
        let mut slot = test_slot(DeviceRole::ViewAndApprove, "away-1");
        let (tx, rx) = mpsc::sync_channel(1);
        let call = PushTargetCall {
            device_id: slot.device_id.clone(),
            request: PushTargetRequest::Snapshot { node_id: "home".into() },
            reply: tx,
            disconnected: Arc::clone(&slot.disconnect),
            waker: Arc::clone(&slot.push_target.waker),
            started: Instant::now(),
            state_seq: Arc::clone(&slot.push_target.state_seq),
        };
        assert!(call.active());
        slot.disconnect.store(true, Ordering::Release);
        call.finish(PushAlertState::default());
        assert!(rx.try_recv().is_err());

        let first = PushAlertState {
            node_id: "home".into(),
            target_configured: false,
            ..Default::default()
        };
        let second = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            ..Default::default()
        };
        slot.push_target.set_broadcast(first);
        slot.push_target.set_broadcast(second.clone());
        assert_eq!(slot.push_target.take_outbound(), Some(second));
        assert_eq!(slot.push_target.take_outbound(), None);
    }

    #[test]
    fn pipelined_burst_delivers_all_calls_in_order_and_bounds_queue_at_cap() {
        // Capacity-1 channel proves queued_requests buffers bursts without dropping and preserves order.
        let (tx, rx) = mpsc::sync_channel(1);
        let mut slot = test_slot(DeviceRole::Full, "away-1");
        let r1 = PushTargetRequest::Clear(PushTargetClear { node_id: "home".into() });
        let r2 = cmd_req("req-1");
        let r3 = cmd_req("req-2");
        assert!(dispatch_slot(&mut slot, "home", &tx, r1.clone()));
        assert!(dispatch_slot(&mut slot, "home", &tx, r2.clone()));
        assert!(dispatch_slot(&mut slot, "home", &tx, r3.clone()));
        assert_eq!(slot.push_target.pending_calls.len(), 1);
        assert_eq!(slot.push_target.queued_requests.len(), 2);

        let cfg = ("home".to_owned(), tx.clone());
        let mut seen = Vec::new();
        for idx in 1..=3 {
            let call = rx.try_recv().expect("next pipelined call");
            seen.push(call.request().clone());
            call.finish(PushAlertState {
                node_id: "home".into(),
                acked_request_ids: vec![format!("ack-{idx}")],
                ..Default::default()
            });
            retry_snapshot_if_needed(&mut slot, Some(&cfg));
            let reply = slot.push_target.take_outbound().expect("reply");
            assert_eq!(reply.acked_request_ids, vec![format!("ack-{idx}")]);
        }
        assert_eq!(seen, vec![r1, r2, r3]);
        assert_eq!(slot.push_target.in_flight_count(), 0);

        // Filling all MAX_PENDING_PUSH_CALLS slots succeeds; the 17th triggers resend_last without disconnecting.
        let (wide_tx, _wide_rx) = mpsc::sync_channel(MAX_PENDING_PUSH_CALLS);
        for idx in 0..MAX_PENDING_PUSH_CALLS {
            assert!(dispatch_slot(&mut slot, "home", &wide_tx, cmd_req(&format!("b-{idx}"))));
        }
        assert_eq!(slot.push_target.in_flight_count(), MAX_PENDING_PUSH_CALLS);
        assert!(!slot.push_target.resend_last);
        assert!(dispatch_slot(&mut slot, "home", &wide_tx, cmd_req("overflow")));
        assert_eq!(slot.push_target.in_flight_count(), MAX_PENDING_PUSH_CALLS);
        assert!(slot.push_target.resend_last);
        assert!(slot.control_queue.is_empty());
        assert!(slot.push_target.take_outbound().is_some());
        assert_eq!(slot.push_target.take_outbound(), None);
    }

    #[test]
    fn broadcast_before_inflight_call_reply_is_not_delivered_after_newer_reply() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut slot = test_slot(DeviceRole::Full, "away-1");
        assert!(dispatch_slot(&mut slot, "home", &tx, cmd_req("req-1")));
        let call = rx.try_recv().expect("call");

        // Broadcast arrives while the call is still in flight.
        let stale_broadcast = PushAlertState {
            node_id: "home".into(),
            target_configured: false,
            ..Default::default()
        };
        slot.push_target.set_broadcast(stale_broadcast);

        // Call finishes after the broadcast with newer authoritative state.
        let newer_reply = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            acked_request_ids: vec!["req-1".into()],
            ..Default::default()
        };
        call.finish(newer_reply.clone());

        // take_outbound delivers only the newer reply and never replays the stale broadcast afterward.
        assert_eq!(slot.push_target.take_outbound(), Some(newer_reply));
        assert_eq!(slot.push_target.take_outbound(), None);

        // Conversely, a broadcast produced AFTER a call reply finishes wins over the older reply.
        assert!(dispatch_slot(&mut slot, "home", &tx, cmd_req("req-2")));
        let call2 = rx.try_recv().expect("call2");
        let earlier_reply = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            acked_request_ids: vec!["req-1".into(), "req-2".into()],
            ..Default::default()
        };
        call2.finish(earlier_reply);
        let newer_broadcast = PushAlertState {
            node_id: "home".into(),
            target_configured: false,
            acked_request_ids: vec!["req-1".into(), "req-2".into()],
            ..Default::default()
        };
        slot.push_target.set_broadcast(newer_broadcast.clone());
        assert_eq!(slot.push_target.take_outbound(), Some(newer_broadcast));
        assert_eq!(slot.push_target.take_outbound(), None);
    }

    #[test]
    fn connect_snapshot_does_not_block_register_and_closed_channel_stays_connected() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mut slot = test_slot(DeviceRole::Full, "away-1");
        let cached = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            ..Default::default()
        };
        slot.push_target.last_state = Some(cached);

        // Initial snapshot uses its own slot, so an immediate register succeeds without disconnecting.
        request_snapshot_slot(&mut slot, "home", &tx);
        let snap_call = rx.try_recv().expect("snapshot call queued");
        let reg = PushTargetRequest::Clear(PushTargetClear { node_id: "home".into() });
        assert!(dispatch_slot(&mut slot, "home", &tx, reg.clone()));
        assert_eq!(slot.push_target.pending_calls.len(), 1);

        // When both replies arrive before draining, the newer register reply drops the stale snapshot.
        let reg_call_first = rx.try_recv().expect("register call queued");
        snap_call.finish(PushAlertState {
            node_id: "home".into(),
            target_configured: false,
            ..Default::default()
        });
        let newer_state = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            ..Default::default()
        };
        reg_call_first.finish(newer_state.clone());
        assert_eq!(slot.push_target.take_outbound(), Some(newer_state.clone()));
        assert_eq!(slot.push_target.take_outbound(), None);
        assert_eq!(slot.push_target.last_state, Some(newer_state));

        // When the channel is closed, dispatch keeps the session open and schedules resend_last.
        let (closed_tx, closed_rx) = mpsc::sync_channel(1);
        drop(closed_rx);
        assert!(dispatch_slot(&mut slot, "home", &closed_tx, reg));
        assert_eq!(slot.push_target.in_flight_count(), 0);
        assert!(slot.control_queue.is_empty());
        assert!(slot.push_target.take_outbound().is_some());
        assert_eq!(slot.push_target.take_outbound(), None);
    }

    #[test]
    fn initial_snapshot_retries_after_full_channel() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut slot = test_slot(DeviceRole::ViewAndApprove, "away-2");
        let (filler_tx, _filler_rx) = mpsc::sync_channel(1);
        tx.try_send(PushTargetCall {
            device_id: "away-1".into(),
            request: PushTargetRequest::Snapshot { node_id: "home".into() },
            reply: filler_tx,
            disconnected: Arc::new(AtomicBool::new(false)),
            waker: Arc::clone(&slot.push_target.waker),
            started: Instant::now(),
            state_seq: Arc::new(AtomicU64::new(0)),
        })
        .expect("fill channel");

        // Initial snapshot fails when channel is full and schedules a backed-off retry.
        request_snapshot_slot(&mut slot, "home", &tx);
        assert!(slot.push_target.snapshot_pending.is_none());
        assert!(slot.push_target.snapshot_needed);
        assert!(slot.push_target.snapshot_retry_after.is_some());

        // Before backoff elapses, retry_snapshot_if_needed does not hit the channel again.
        let _ = rx.try_recv().expect("drain filler");
        let cfg = ("home".to_owned(), tx);
        retry_snapshot_if_needed(&mut slot, Some(&cfg));
        assert!(slot.push_target.snapshot_pending.is_none());

        // Once backoff expires and space is open, retry succeeds and clears the flags.
        slot.push_target.snapshot_retry_after = Some(Instant::now());
        retry_snapshot_if_needed(&mut slot, Some(&cfg));
        assert!(slot.push_target.snapshot_pending.is_some());
        assert!(!slot.push_target.snapshot_needed);
        assert!(slot.push_target.snapshot_retry_after.is_none());
        let retried = rx.try_recv().expect("retried snapshot");
        let snap = PushAlertState {
            node_id: "home".into(),
            target_configured: true,
            ..Default::default()
        };
        retried.finish(snap.clone());
        assert_eq!(slot.push_target.take_outbound(), Some(snap.clone()));
        assert_eq!(slot.push_target.last_state, Some(snap));

        // Closed channel stops snapshot retries permanently instead of looping.
        let (closed_tx, closed_rx) = mpsc::sync_channel(1);
        drop(closed_rx);
        let mut closed_slot = test_slot(DeviceRole::Full, "away-3");
        request_snapshot_slot(&mut closed_slot, "home", &closed_tx);
        assert!(!closed_slot.push_target.snapshot_needed);
        assert!(closed_slot.push_target.snapshot_retry_after.is_none());
    }
}
