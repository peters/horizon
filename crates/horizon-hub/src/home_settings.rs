//! Private, one-at-a-time settings calls from an authenticated away session to its embedded home.
//! No request uses the durable input lane. Drop the reply with the connection that requested it.
use horizon_sync_protocol::{
    CAPABILITY_HOME_SETTINGS_V1 as CAP, DeviceRole, EnvelopePayload, HomeSettingsOutcome as Outcome, HomeSettingsReply,
    HomeSettingsRequest, HomeSettingsSnapshot,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};
use std::time::{Duration, Instant};

use crate::{is_internal_home_publisher, server::HubState, session::SessionSlot};

pub struct HomeSettingsCall {
    request: HomeSettingsRequest,
    reply: SyncSender<HomeSettingsReply>,
    disconnected: Arc<AtomicBool>,
    waker: Arc<mio::Waker>,
    started: Instant,
}

impl HomeSettingsCall {
    #[must_use]
    pub const fn request(&self) -> &HomeSettingsRequest {
        &self.request
    }

    #[must_use]
    pub fn active(&self) -> bool {
        !self.remaining().is_zero()
    }

    /// Includes time spent waiting for the settings worker.
    #[must_use]
    pub fn remaining(&self) -> Duration {
        if self.disconnected.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            Duration::from_secs(10).saturating_sub(self.started.elapsed())
        }
    }

    pub fn finish(self, result: Result<HomeSettingsSnapshot, Outcome>) {
        if self.disconnected.load(Ordering::Acquire) {
            return;
        }
        let (snapshot, outcome) = match result {
            Ok(snapshot) => (Some(snapshot), Outcome::Ok),
            Err(error) => (None, error),
        };
        let _ = self.reply.try_send(HomeSettingsReply {
            request_id: self.request.request_id,
            snapshot,
            outcome: outcome as i32,
        });
        let _ = self.waker.wake();
    }
}

pub(crate) struct SettingsSlot {
    waker: Arc<mio::Waker>,
    pending: Option<(Instant, Receiver<HomeSettingsReply>)>,
    last_id: u64,
}

impl SettingsSlot {
    pub(crate) const fn new(waker: Arc<mio::Waker>) -> Self {
        Self {
            waker,
            pending: None,
            last_id: 0,
        }
    }

    pub(crate) fn take_reply(&mut self) -> Option<HomeSettingsReply> {
        let (started, rx) = self.pending.as_ref()?;
        let reply = match rx.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) if started.elapsed() < Duration::from_secs(12) => return None,
            Err(_) => refused(self.last_id, Outcome::Failed),
        };
        self.pending = None;
        Some(reply)
    }
}

fn allowed(slot: &SessionSlot) -> bool {
    slot.role == DeviceRole::Full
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

fn refused(request_id: u64, outcome: Outcome) -> HomeSettingsReply {
    HomeSettingsReply {
        request_id,
        outcome: outcome as i32,
        snapshot: None,
    }
}

pub(crate) fn dispatch(st: &mut HubState, conn_id: u64, request: HomeSettingsRequest) -> bool {
    let Some((local_node, tx)) = st.config.home_settings.as_ref() else {
        return false;
    };
    let online = st
        .active_node_conn
        .get(local_node)
        .and_then(|id| st.sessions.get(id))
        .is_some_and(|node| is_internal_home_publisher(&node.device_id) && !node.disconnect.load(Ordering::Acquire));
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return false;
    };
    if !allowed(slot)
        || request.node_id != *local_node
        || request.request_id <= slot.settings.last_id
        || slot.settings.pending.is_some()
    {
        return false;
    }
    let id = request.request_id;
    slot.settings.last_id = id;
    if !online {
        return slot.try_push_control(EnvelopePayload::HomeSettingsReply(refused(id, Outcome::Busy)));
    }
    let (reply, rx) = mpsc::sync_channel(1);
    let started = Instant::now();
    let call = HomeSettingsCall {
        request,
        reply,
        disconnected: Arc::clone(&slot.disconnect),
        waker: Arc::clone(&slot.settings.waker),
        started,
    };
    if tx.try_send(call).is_err() {
        return slot.try_push_control(EnvelopePayload::HomeSettingsReply(refused(id, Outcome::Busy)));
    }
    slot.settings.pending = Some((started, rx));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceInfo, auth::AuthenticatedDevice, session::SessionClientInfo};

    #[test]
    fn sync_home_settings_reply_budget_starts_on_receipt() {
        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
        let call = HomeSettingsCall {
            request: HomeSettingsRequest::default(),
            reply: mpsc::sync_channel(1).0,
            disconnected: Arc::new(AtomicBool::new(false)),
            waker,
            started: Instant::now().checked_sub(Duration::from_secs(8)).expect("call start"),
        };
        assert!(call.active());
        assert!(call.remaining() <= Duration::from_secs(2));
        call.disconnected.store(true, Ordering::Release);
        assert_eq!(call.remaining(), Duration::ZERO);
    }

    #[test]
    fn sync_home_settings_require_a_full_subscriber_with_no_node_grant() {
        let auth = AuthenticatedDevice {
            info: DeviceInfo {
                device_id: "away".into(),
                display_name: "Test".into(),
                role: DeviceRole::Full,
                node_id: String::new(),
                created_at_ms: 1,
                revoked_at_ms: None,
                last_seen_ms: 1,
            },
            token_sha256: [0; 32],
        };
        let poll = mio::Poll::new().expect("poll");
        let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
        let mut slot = SessionSlot::new(
            &auth,
            "Test".into(),
            None,
            [CAP.into()].into(),
            SessionClientInfo::unknown(),
            Arc::new(AtomicBool::new(false)),
            waker,
        );
        let mut caps = Vec::new();
        negotiate(&mut slot, &mut caps, true);
        assert_eq!(caps, [CAP]);
        slot.has_node_grant = true;
        assert!(!allowed(&slot));
        slot.has_node_grant = false;
        slot.node_id = Some("node".into());
        assert!(!allowed(&slot));
        slot.node_id = None;
        slot.role = DeviceRole::ViewAndApprove;
        assert!(!allowed(&slot));
        slot.role = DeviceRole::Full;
        caps.clear();
        negotiate(&mut slot, &mut caps, false);
        assert!(!allowed(&slot) && caps.is_empty());
    }
}
