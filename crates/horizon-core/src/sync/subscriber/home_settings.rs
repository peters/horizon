//! One non-replayable call on the current subscriber connection. Never use the input outbox.
use super::{SubRun, SubscriberMem, SyncSubscriber, send_payload};
use crate::sync::home_settings::HomeSettingsEdit;
use horizon_sync_protocol::{
    CAPABILITY_HOME_SETTINGS_V1, DeviceRole, EnvelopePayload, HomeSettingsOutcome as Outcome, HomeSettingsReply,
    HomeSettingsRequest, HomeSettingsSnapshot as Snapshot,
};
use std::net::{IpAddr, SocketAddr};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};
use std::time::{Duration, Instant};

const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HomeSettingsError {
    #[error("Home is offline. Reconnect to edit settings. Nothing is queued on this device.")]
    Offline,
    #[error("Full access is required to view or change home settings.")]
    Denied,
    #[error("This home does not offer remote settings. Update the home and connect directly.")]
    Unsupported,
    #[error("Connect directly over Tailscale or loopback without network simulation to edit settings.")]
    Network,
    #[error("The connection changed. Reopen Settings to select the current home.")]
    Changed,
    #[error("The home is busy. Close Settings on the home and try again.")]
    Busy,
    #[error("Settings changed on the home. Reload before editing.")]
    Stale,
    #[error("The home refused this change. Check the name and value.")]
    Invalid,
    #[error("The result is unknown. Reload to check what the home saved.")]
    Failed,
}

type Response = Result<Snapshot, HomeSettingsError>;

pub struct HomeSettingsPending {
    rx: Receiver<Response>,
    started: Instant,
}

impl HomeSettingsPending {
    #[must_use]
    pub fn poll(&self) -> Option<Response> {
        match self.rx.try_recv() {
            Ok(reply) => Some(reply),
            Err(TryRecvError::Empty) if self.started.elapsed() < REPLY_TIMEOUT => None,
            Err(_) => Some(Err(HomeSettingsError::Failed)),
        }
    }
}

struct Outbound {
    node_id: String,
    revision: u64,
    key: Vec<u8>,
    edit: HomeSettingsEdit,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Client {
    session: u64,
    url: String,
    supported: bool,
    private_link: bool,
    last_id: u64,
    outbound: Option<Outbound>,
    pending: Option<(Instant, SyncSender<Response>)>,
}

fn private_peer(peer: SocketAddr) -> bool {
    match peer.ip().to_canonical() {
        ip if ip.is_loopback() => true,
        IpAddr::V4(ip) => matches!(ip.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(ip) => ip.segments().starts_with(&[0xfd7a, 0x115c, 0xa1e0]),
    }
}

impl Client {
    pub(super) fn connect(&mut self, url: &str, caps: &[String], peer: Option<SocketAddr>, simulated: bool) {
        *self = Self {
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            url: url.to_owned(),
            supported: caps.iter().any(|c| c == CAPABILITY_HOME_SETTINGS_V1),
            private_link: !simulated && peer.is_some_and(private_peer),
            ..Self::default()
        };
    }

    pub(super) const fn has_outbound(&self) -> bool {
        self.outbound.is_some()
    }

    pub(super) fn receive(&mut self, reply: HomeSettingsReply) -> bool {
        // A late reply after a timeout belongs to the old request. Never apply it to a reload.
        if reply.request_id < self.last_id {
            return true;
        }
        if reply.request_id != self.last_id || self.outbound.is_some() {
            return false;
        }
        let Some((_, tx)) = self.pending.take() else {
            return false;
        };
        let result = match reply.outcome() {
            Outcome::Ok => reply.snapshot.ok_or(HomeSettingsError::Failed),
            Outcome::Busy => Err(HomeSettingsError::Busy),
            Outcome::Stale => Err(HomeSettingsError::Stale),
            Outcome::Invalid => Err(HomeSettingsError::Invalid),
            _ => Err(HomeSettingsError::Failed),
        };
        let _ = tx.try_send(result);
        true
    }
}

fn live_node(m: &SubscriberMem) -> Result<&str, HomeSettingsError> {
    if !m.core.0 {
        return Err(HomeSettingsError::Offline);
    }
    if m.granted_role != Some(DeviceRole::Full) {
        return Err(HomeSettingsError::Denied);
    }
    if !m.settings.supported {
        return Err(HomeSettingsError::Unsupported);
    }
    if !m.settings.private_link {
        return Err(HomeSettingsError::Network);
    }
    let mut online = m.core.3.iter().flat_map(|b| &b.nodes).filter(|n| n.online);
    let node = online.next().ok_or(HomeSettingsError::Offline)?;
    if online.next().is_some() {
        return Err(HomeSettingsError::Unsupported);
    }
    Ok(&node.node_id)
}

impl SyncSubscriber {
    /// # Errors
    /// Requires a live, full-access session to the selected home, including its endpoint.
    pub fn home_settings_session(&self, url: &str) -> Result<u64, HomeSettingsError> {
        let m = self.0.lock();
        live_node(&m)?;
        if m.settings.url != url {
            return Err(HomeSettingsError::Changed);
        }
        Ok(m.settings.session)
    }

    /// # Errors
    /// A disconnect or a new connection invalidates the session. A second request cannot replace a write.
    pub fn request_home_settings(
        &self,
        session: u64,
        snapshot: Option<&Snapshot>,
        edit: HomeSettingsEdit,
    ) -> Result<HomeSettingsPending, HomeSettingsError> {
        let mut m = self.0.lock();
        let node_id = live_node(&m)?.to_string();
        let c = &mut m.settings;
        if c.session != session {
            return Err(HomeSettingsError::Changed);
        }
        if c.pending
            .as_ref()
            .is_some_and(|(started, _)| started.elapsed() < REPLY_TIMEOUT)
        {
            return Err(HomeSettingsError::Busy);
        }
        let (revision, key) = match (&edit, snapshot) {
            (HomeSettingsEdit::AppDecision { .. }, Some(s))
                if s.tests.is_none_or(|t| {
                    t.version != horizon_sync_protocol::HOME_TEST_CONNECTIONS_VERSION || !t.can_review
                }) =>
            {
                return Err(HomeSettingsError::Unsupported);
            }
            (HomeSettingsEdit::CheckTests, Some(s))
                if s.tests.is_none_or(|t| {
                    t.version != horizon_sync_protocol::HOME_TEST_CONNECTIONS_VERSION || !t.can_check
                }) =>
            {
                return Err(HomeSettingsError::Unsupported);
            }
            (HomeSettingsEdit::Tests { source, .. }, Some(s))
                if s.tests.is_none_or(|tests| {
                    tests.version != horizon_sync_protocol::HOME_TEST_CONNECTIONS_VERSION
                        || (matches!(source, crate::sync::home_settings::TestSource::Remember(_))
                            && !tests.can_remember)
                }) =>
            {
                return Err(HomeSettingsError::Unsupported);
            }
            (HomeSettingsEdit::Inspect, _) => (0, Vec::new()),
            (_, Some(s)) => (s.revision, s.public_key.clone()),
            _ => return Err(HomeSettingsError::Stale),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let started = Instant::now();
        c.last_id = c.last_id.checked_add(1).ok_or(HomeSettingsError::Failed)?;
        c.outbound = Some(Outbound {
            node_id,
            revision,
            key,
            edit,
            started,
        });
        c.pending = Some((started, tx));
        self.0.wake(m);
        Ok(HomeSettingsPending { rx, started })
    }
}

pub(super) fn flush(ctx: &mut SubRun<'_>) -> Result<bool, ()> {
    let (item, request_id) = {
        let mut m = ctx.2.lock();
        let Some(item) = m.settings.outbound.take() else {
            return Ok(false);
        };
        (item, m.settings.last_id)
    };
    let request = HomeSettingsRequest {
        request_id,
        node_id: item.node_id,
        revision: item.revision,
        action: item.edit.seal(item.revision, &item.key).ok(),
    };
    let mut m = ctx.2.lock();
    if m.settings.last_id != request_id {
        return Ok(false);
    }
    if request.validate().is_err()
        || item.started.elapsed() >= Duration::from_secs(5)
        || live_node(&m) != Ok(request.node_id.as_str())
    {
        if let Some((_, tx)) = m.settings.pending.take() {
            let _ = tx.try_send(Err(HomeSettingsError::Invalid));
        }
        return Ok(false);
    }
    drop(m);
    send_payload(ctx.0, EnvelopePayload::HomeSettingsRequest(request)).map_err(|_| ())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_home_settings_never_use_public_or_simulated_links() {
        let mut client = Client::default();
        for (addr, simulated, allowed) in [
            ("127.0.0.1:42", false, true),
            ("[::1]:42", false, true),
            ("100.64.0.10:42", false, true),
            ("[fd7a:115c:a1e0::1]:42", false, true),
            ("192.0.2.1:42", false, false),
            ("127.0.0.1:42", true, false),
        ] {
            client.connect(
                "",
                &[CAPABILITY_HOME_SETTINGS_V1.to_owned()],
                addr.parse().ok(),
                simulated,
            );
            assert_eq!(client.private_link, allowed);
        }
    }

    #[test]
    fn sync_home_settings_late_reply_cannot_acknowledge_a_reload() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut client = Client {
            last_id: 2,
            pending: Some((Instant::now(), tx)),
            ..Client::default()
        };
        let mut reply = HomeSettingsReply {
            request_id: 1,
            outcome: Outcome::Busy as i32,
            snapshot: None,
        };
        assert!(client.receive(reply.clone()));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
        reply.request_id = 2;
        assert!(client.receive(reply));
        assert_eq!(rx.try_recv().expect("current reply"), Err(HomeSettingsError::Busy));
    }
}
