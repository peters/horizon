//! Hook prompts use the ordinary outbox. Decisions proved by the home screen are single-use.

use std::sync::atomic::{AtomicU64, Ordering};

use horizon_sync_protocol::{
    Attention, ClientInputPayload, DEFAULT_INPUT_TTL_MS, DeviceRole, PanelKind, PromptDecision,
};

use super::{PubResult, SubscriberMem, SyncError, SyncSubscriber, enqueue_locked, expire_records, now_ms};
use crate::sync::SyncPromptAction;
use crate::{SYNC_PROMPT_LABEL_PERMISSION, TitlePermission};

impl SubscriberMem {
    pub(super) fn note_live_board(&mut self) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.live_board_session
            .get_or_insert_with(|| NEXT.fetch_add(1, Ordering::Relaxed));
    }

    pub(super) fn screen_prompt_connection(&self, node: &str, panel: &str, id: &str) -> Option<u64> {
        let board = self.core.3.as_ref()?;
        if self.core.0
            && matches!(self.granted_role, Some(DeviceRole::Full | DeviceRole::ViewAndApprove))
            && TitlePermission::recognizes_id(id)
            && board.nodes.iter().any(|n| n.node_id == node && n.online)
            && board.panels.iter().any(|p| {
                p.node_id == node
                    && p.panel_id == panel
                    && p.kind == PanelKind::Codex as i32
                    && p.attention == Attention::NeedsYou as i32
                    && p.active_prompt_label == SYNC_PROMPT_LABEL_PERMISSION
                    && p.active_prompt_id == id
            })
        {
            return self.live_board_session;
        }
        None
    }

    pub(super) fn input_pending(&self, node: &str, panel: &str) -> bool {
        self.outbox
            .2
            .iter()
            .any(|r| r.target_node_id == node && r.target_panel_id == panel && r.outcome.is_none())
    }
}

impl SyncSubscriber {
    /// # Errors
    /// Returns an error when the prompt requires the live screen path,
    /// validation fails, the role is insufficient or the outbox is full.
    pub fn send_prompt_action(&self, node_id: &str, panel_id: &str, action: SyncPromptAction) -> PubResult<u64> {
        self.enqueue_input(
            node_id,
            panel_id,
            ClientInputPayload::PromptAction(action),
            DEFAULT_INPUT_TTL_MS,
        )
    }

    /// A cached board or a former connection cannot authorize a click.
    #[must_use]
    pub fn screen_prompt_connection(&self, node: &str, panel: &str, id: &str) -> Option<u64> {
        self.0.lock().screen_prompt_connection(node, panel, id)
    }

    /// # Errors
    /// Returns an error when this connection cannot send this exact decision.
    pub fn send_screen_decision(
        &self,
        node: &str,
        panel: &str,
        action: SyncPromptAction,
        connection: u64,
    ) -> PubResult<u64> {
        let mut mem = self.0.lock();
        expire_records(&mut mem.outbox.2, now_ms());
        if !matches!(action.decision(), PromptDecision::Approve | PromptDecision::Reject)
            || mem.screen_prompt_connection(node, panel, &action.prompt_id) != Some(connection)
            || mem.input_pending(node, panel)
        {
            return Err(SyncError::PromptUnavailable);
        }
        enqueue_locked(
            &self.0,
            mem,
            (node, panel),
            ClientInputPayload::PromptAction(action),
            TitlePermission::MAX_AGE_MS,
            Some(connection),
        )
    }
}
