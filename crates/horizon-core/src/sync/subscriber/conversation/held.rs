//! Conversations of panels that left the screen, for a return on the same connection.
//!
//! A held conversation has no subscription. When its panel comes back, the subscription names the
//! held revision, and the home answers with the difference. The home decides what is current: held
//! text is never an answer to it. A new connection, a panel that is not live on the board, and
//! each limit below end the held state. The panel then starts with a full document.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{Attention, BoardSummary, MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE};

use super::super::PanelKey;
use crate::sync::conversation::RemoteConversationState;

/// Time that a held conversation stays. The home keeps the other side for the same time.
const MAX_HELD_AGE: Duration = Duration::from_mins(30);

/// Limit for all held conversations together. The oldest one goes first.
pub(super) const MAX_HELD_BYTES: usize = 16 * 1024 * 1024;

/// Limit for the number of held conversations. The oldest one goes first.
pub(super) const MAX_HELD_PANELS: usize = MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE;

struct HeldConversation {
    key: PanelKey,
    state: RemoteConversationState,
    bytes: usize,
    expires: Instant,
}

/// The held conversations, oldest first.
#[derive(Default)]
pub(super) struct HeldConversations(VecDeque<HeldConversation>);

impl HeldConversations {
    /// Hold a conversation that a later subscription can continue. Drop each other state.
    pub(super) fn hold(&mut self, key: PanelKey, mut state: RemoteConversationState, now: Instant) {
        self.0.retain(|held| held.key != key && now < held.expires);
        let Some(bytes) = state.prepare_to_hold() else {
            return;
        };
        self.0.push_back(HeldConversation {
            key,
            state,
            bytes,
            expires: now + MAX_HELD_AGE,
        });
        while self.0.len() > MAX_HELD_PANELS || self.bytes() > MAX_HELD_BYTES {
            self.0.pop_front();
        }
    }

    /// Give the held conversation of a panel back, one time.
    pub(super) fn take(&mut self, key: &PanelKey, now: Instant) -> Option<RemoteConversationState> {
        self.0.retain(|held| now < held.expires);
        let index = self.0.iter().position(|held| held.key == *key)?;
        self.0.remove(index).map(|held| held.state)
    }

    /// Keep only the panels that `board` lists as live on a home that is online.
    pub(super) fn retain_live(&mut self, board: &BoardSummary, now: Instant) {
        self.0.retain(|held| {
            let (node, panel) = &held.key;
            now < held.expires
                && board.nodes.iter().any(|n| n.node_id == *node && n.online)
                && board
                    .panels
                    .iter()
                    .any(|p| p.node_id == *node && p.panel_id == *panel && p.attention != Attention::Exited as i32)
        });
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn bytes(&self) -> usize {
        self.0.iter().map(|held| held.bytes).sum()
    }

    /// Number and bytes of the held conversations.
    #[cfg(test)]
    pub(super) fn held(&self) -> (usize, usize) {
        (self.0.len(), self.bytes())
    }

    /// Let `by` pass for the held conversations.
    #[cfg(test)]
    pub(super) fn age(&mut self, by: Duration) {
        for held in &mut self.0 {
            held.expires -= by;
        }
    }
}
