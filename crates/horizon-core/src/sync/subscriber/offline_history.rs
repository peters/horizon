//! A disconnected view may read a document from the same subscription it already painted.
//! Neither this lookup nor its session number allows input, requests or downloads.

use std::sync::atomic::Ordering;

use horizon_sync_protocol::{Attention, DeviceRole};

use super::{SubscriberMem, SyncConnectionFailure, SyncSubscriber};
use crate::sync::{RemoteConversationSnapshot, RemoteConversationStatus};

impl SubscriberMem {
    pub(super) fn invalidate_offline_history_on_failure(&mut self) {
        if !matches!(self.last_failure, None | Some(SyncConnectionFailure::Unreachable)) {
            // A retry can clear the error. Only another live board may restore its identity.
            self.live_board_session = None;
        }
    }

    fn offline_history(
        &self,
        node: &str,
        panel: &str,
        session: u64,
        role: DeviceRole,
    ) -> Option<RemoteConversationSnapshot> {
        if self.core.0
            || self.live_board_session != Some(session)
            || self.granted_role != Some(role)
            || !matches!(self.last_failure, None | Some(SyncConnectionFailure::Unreachable))
        {
            return None;
        }
        let board = self.core.3.as_ref()?;
        // A home that stops reports itself offline before its hub closes the link. The node keeps its
        // panels then, so only its absence is a removal.
        if !board.nodes.iter().any(|n| n.node_id == node)
            || !board
                .panels
                .iter()
                .any(|p| p.node_id == node && p.panel_id == panel && p.attention != Attention::Exited as i32)
        {
            return None;
        }
        let snap = self.conversation.snapshot(node, panel)?;
        if snap.needs_resync || !matches!(snap.status, RemoteConversationStatus::Document(_)) {
            return None;
        }
        Some(snap)
    }
}

impl SyncSubscriber {
    /// Identifies a live board that supplies conversation pages. A new connection gets a fresh ID.
    #[must_use]
    pub fn live_history_session(&self) -> Option<(u64, DeviceRole)> {
        let state = self.0.lock();
        let role = state.granted_role?;
        if self.0.2.load(Ordering::Acquire)
            || !state.core.0
            || !state.conversation.history_supported()
            || !matches!(role, DeviceRole::Full | DeviceRole::ViewAndApprove)
        {
            return None;
        }
        Some((state.live_board_session?, role))
    }

    /// A read-only candidate for an interrupted frame. The view must match the exact
    /// document it painted on this session before using any of the text.
    #[must_use]
    pub fn offline_conversation_history(
        &self,
        node: &str,
        panel: &str,
        session: u64,
        role: DeviceRole,
    ) -> Option<RemoteConversationSnapshot> {
        let state = self.0.lock();
        if self.0.2.load(Ordering::Acquire) {
            return None;
        }
        state.offline_history(node, panel, session, role)
    }
}
