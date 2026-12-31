//! Why a session of the hub ended. The value is for the log only: no decision of the hub reads it.

use std::sync::atomic::Ordering;

use super::SessionSlot;

/// The first cause that the hub saw. Each name is a fixed word, so the log gets no text of a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionEnd {
    /// The peer sent a WebSocket close.
    ClosedByPeer,
    /// The connection failed or ended without a close.
    ConnectionLost,
    /// No byte of the peer arrived in the silence limit.
    Silent,
    /// The peer accepted no byte in the write limit although bytes waited.
    WriteStalled,
    /// The hub refused a frame of the peer.
    Refused,
    /// A newer connection of the same client run or of the same node took its place.
    Replaced,
    /// The device was revoked, or a pairing code replaced its token.
    AccessEnded,
    /// The queue for the peer was full.
    QueueFull,
    /// The hub could not make a frame for the peer.
    InternalError,
    /// The hub stops.
    HubStopped,
}

impl SessionEnd {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ClosedByPeer => "closed_by_peer",
            Self::ConnectionLost => "connection_lost",
            Self::Silent => "silent",
            Self::WriteStalled => "write_stalled",
            Self::Refused => "refused",
            Self::Replaced => "replaced",
            Self::AccessEnded => "access_ended",
            Self::QueueFull => "queue_full",
            Self::InternalError => "internal_error",
            Self::HubStopped => "hub_stopped",
        }
    }
}

impl SessionSlot {
    /// Tells the thread of this session to end it. The first cause stays.
    pub(crate) fn end(&mut self, cause: SessionEnd) {
        self.end_cause.get_or_insert(cause);
        self.disconnect.store(true, Ordering::Release);
        self.wake();
    }
}

/// Call it one time for each session that `log_connected` wrote, when the hub removes the session.
pub(super) fn log_ended(slot: &SessionSlot) {
    let duration_ms = u64::try_from(slot.connected_at.elapsed().as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        device_id = %slot.device_id,
        role = ?slot.role,
        node_id = slot.node_id.as_deref().unwrap_or(""),
        client_software = %slot.client.software,
        client_version = %slot.client.version,
        reason = slot.end_cause.map_or("unknown", SessionEnd::as_str),
        duration_ms,
        "sync session ended"
    );
}
