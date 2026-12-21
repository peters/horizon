//! Private `push-target-v1` routing between authenticated away sessions and the embedded home.
//! Leaves the durable input lane untouched and drops replies when a session disconnects.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    request: PushTargetRequest,
    reply: SyncSender<PushAlertState>,
    disconnected: Arc<AtomicBool>,
    waker: Arc<mio::Waker>,
    started: Instant,
}

impl PushTargetCall {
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
        let _ = self.reply.try_send(state);
        let _ = self.waker.wake();
    }
}

/// Per-session outbound reply, initial snapshot, and coalesced state broadcast slot.
pub(crate) struct PushTargetSlot {
    waker: Arc<mio::Waker>,
    pending_call: Option<(Instant, Receiver<PushAlertState>)>,
    snapshot_pending: Option<(Instant, Receiver<PushAlertState>)>,
    snapshot_needed: bool,
    snapshot_retry_after: Option<Instant>,
    broadcast: Option<PushAlertState>,
    last_state: Option<PushAlertState>,
    resend_last: bool,
}

impl PushTargetSlot {
    pub(crate) const fn new(waker: Arc<mio::Waker>) -> Self {
        Self {
            waker,
            pending_call: None,
            snapshot_pending: None,
            snapshot_needed: false,
            snapshot_retry_after: None,
            broadcast: None,
            last_state: None,
            resend_last: false,
        }
    }

    pub(crate) fn set_broadcast(&mut self, state: PushAlertState) {
        self.snapshot_needed = false;
        self.snapshot_retry_after = None;
        self.resend_last = false;
        self.last_state = Some(state.clone());
        self.broadcast = Some(state);
        let _ = self.waker.wake();
    }

    pub(crate) fn request_resend_last(&mut self) {
        if self.last_state.is_some() {
            self.resend_last = true;
            let _ = self.waker.wake();
        }
    }

    pub(crate) fn take_outbound(&mut self) -> Option<PushAlertState> {
        if let Some(state) = take_slot(&mut self.pending_call) {
            self.snapshot_pending = None;
            self.snapshot_needed = false;
            self.resend_last = false;
            self.last_state = Some(state.clone());
            return Some(state);
        }
        if let Some(state) = self.broadcast.take() {
            self.snapshot_pending = None;
            self.snapshot_needed = false;
            self.resend_last = false;
            self.last_state = Some(state.clone());
            return Some(state);
        }
        if let Some(state) = take_slot(&mut self.snapshot_pending) {
            self.snapshot_needed = false;
            self.resend_last = false;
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

fn take_slot(slot: &mut Option<(Instant, Receiver<PushAlertState>)>) -> Option<PushAlertState> {
    let (started, rx) = slot.as_ref()?;
    match rx.try_recv() {
        Ok(state) => {
            *slot = None;
            Some(state)
        }
        Err(TryRecvError::Empty) if started.elapsed() < REPLY_WAIT_TIMEOUT => None,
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
    let call = PushTargetCall {
        request: PushTargetRequest::Snapshot {
            node_id: local_node.to_owned(),
        },
        reply,
        disconnected: Arc::clone(&slot.disconnect),
        waker: Arc::clone(&slot.push_target.waker),
        started: Instant::now(),
    };
    match tx.try_send(call) {
        Ok(()) => {
            slot.push_target.snapshot_pending = Some((Instant::now(), rx));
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
    if slot.push_target.pending_call.is_some() {
        tracing::debug!(device_id = %slot.device_id, "push-target request skipped while previous call is pending");
        slot.push_target.request_resend_last();
        return true;
    }
    let (reply, rx) = mpsc::sync_channel(1);
    let started = Instant::now();
    let call = PushTargetCall {
        request,
        reply,
        disconnected: Arc::clone(&slot.disconnect),
        waker: Arc::clone(&slot.push_target.waker),
        started,
    };
    if tx.try_send(call).is_ok() {
        slot.push_target.pending_call = Some((started, rx));
    } else {
        tracing::warn!(device_id = %slot.device_id, "push-target channel full or closed; dropping call");
        slot.push_target.request_resend_last();
    }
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

pub(crate) fn wrap_state(state: PushAlertState) -> EnvelopePayload {
    EnvelopePayload::PushAlertState(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceInfo, auth::AuthenticatedDevice, session::SessionClientInfo};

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
            request: PushTargetRequest::Snapshot { node_id: "home".into() },
            reply: tx,
            disconnected: Arc::clone(&slot.disconnect),
            waker: Arc::clone(&slot.push_target.waker),
            started: Instant::now(),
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
    fn connect_snapshot_does_not_block_register_and_busy_or_full_stay_connected() {
        let (tx, rx) = mpsc::sync_channel(1);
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
        assert!(slot.push_target.pending_call.is_some());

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

        // A second client call while the first is pending stays inside PushTargetSlot; when the
        // first reply arrives before draining, the stale resend_last copy is dropped.
        assert!(dispatch_slot(&mut slot, "home", &tx, reg.clone()));
        assert!(dispatch_slot(&mut slot, "home", &tx, reg.clone()));
        assert!(slot.control_queue.is_empty());
        assert!(slot.push_target.resend_last);
        let in_flight = rx.try_recv().expect("register call queued");
        let fresh = PushAlertState {
            node_id: "home".into(),
            target_configured: false,
            ..Default::default()
        };
        in_flight.finish(fresh.clone());
        assert_eq!(slot.push_target.take_outbound(), Some(fresh));
        assert_eq!(slot.push_target.take_outbound(), None);
        assert!(!slot.push_target.resend_last);

        // When the bounded channel is full, dispatch keeps the session open, clears pending_call,
        // and schedules resend_last inside PushTargetSlot (not control_queue).
        let (filler_tx, _filler_rx) = mpsc::sync_channel(1);
        let filler_call = PushTargetCall {
            request: reg.clone(),
            reply: filler_tx,
            disconnected: Arc::new(AtomicBool::new(false)),
            waker: Arc::clone(&slot.push_target.waker),
            started: Instant::now(),
        };
        tx.try_send(filler_call).expect("fill channel");
        assert!(dispatch_slot(&mut slot, "home", &tx, reg));
        assert!(slot.push_target.pending_call.is_none());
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
            request: PushTargetRequest::Snapshot { node_id: "home".into() },
            reply: filler_tx,
            disconnected: Arc::new(AtomicBool::new(false)),
            waker: Arc::clone(&slot.push_target.waker),
            started: Instant::now(),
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
