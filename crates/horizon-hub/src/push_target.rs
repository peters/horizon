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

/// Per-session outbound reply and coalesced state broadcast slot.
pub(crate) struct PushTargetSlot {
    waker: Arc<mio::Waker>,
    pending: Option<(Instant, Receiver<PushAlertState>)>,
    broadcast: Option<PushAlertState>,
}

impl PushTargetSlot {
    pub(crate) const fn new(waker: Arc<mio::Waker>) -> Self {
        Self {
            waker,
            pending: None,
            broadcast: None,
        }
    }

    pub(crate) fn set_broadcast(&mut self, state: PushAlertState) {
        self.broadcast = Some(state);
        let _ = self.waker.wake();
    }

    pub(crate) fn take_outbound(&mut self) -> Option<PushAlertState> {
        if let Some((started, rx)) = self.pending.as_ref() {
            match rx.try_recv() {
                Ok(state) => {
                    self.pending = None;
                    return Some(state);
                }
                Err(TryRecvError::Empty) if started.elapsed() < REPLY_WAIT_TIMEOUT => {}
                Err(_) => {
                    self.pending = None;
                }
            }
        }
        self.broadcast.take()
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
    if !allowed(slot) {
        return;
    }
    let (reply, rx) = mpsc::sync_channel(1);
    let call = PushTargetCall {
        request: PushTargetRequest::Snapshot {
            node_id: local_node.clone(),
        },
        reply,
        disconnected: Arc::clone(&slot.disconnect),
        waker: Arc::clone(&slot.push_target.waker),
        started: Instant::now(),
    };
    if tx.try_send(call).is_ok() {
        slot.push_target.pending = Some((Instant::now(), rx));
    }
}

pub(crate) fn dispatch(st: &mut HubState, conn_id: u64, request: PushTargetRequest) -> bool {
    let Some((local_node, tx)) = st.config.push_target.as_ref() else {
        return false;
    };
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return false;
    };
    if !allowed(slot) || request.node_id() != local_node || slot.push_target.pending.is_some() {
        return false;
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
        slot.push_target.pending = Some((started, rx));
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
}
