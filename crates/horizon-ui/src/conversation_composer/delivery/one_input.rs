//! The messages that went to a home as one input with their Enter (SYNC-204).
//! They keep the panel that they were sent to, because a result can arrive when the panel is not drawn.

use std::time::Instant;

use horizon_conversation::{AgentKind, ComposerDraft, DelayedWrite};
use horizon_core::sync::{SyncInputReceipt, SyncSubmitResult};

use super::{CONFIRM_FOR, Deliveries, KEEP_WARNING, MAX_MESSAGES, SendingNotice};

#[derive(Clone)]
pub(crate) struct OneInputMessage {
    pub receipt: SyncInputReceipt,
    pub node: String,
    pub panel: String,
    /// The two inputs of this message, for a home that cannot submit it.
    pub paste: Vec<u8>,
    pub enter: DelayedWrite,
    pub kind: AgentKind,
    pub draft: ComposerDraft,
    pub since: Instant,
    /// The view goes to the end when the home delivered this message (CONV-299).
    pub to_end: bool,
}

impl OneInputMessage {
    pub(super) fn notice(&self) -> SendingNotice {
        SendingNotice::local(&self.draft)
    }
}

impl Deliveries {
    pub(crate) fn begin_one_input(&mut self, terminal: u64, message: OneInputMessage) {
        self.use_terminal(terminal);
        if self.one_input.len() == MAX_MESSAGES {
            self.one_input.pop_front();
            self.warning_until = Some(message.since + KEEP_WARNING);
        }
        self.one_input.push_back(message);
    }

    /// The person moved the view after the Send, so no result moves it again.
    pub(crate) fn keep_view(&mut self) {
        for message in &mut self.one_input {
            message.to_end = false;
        }
    }

    /// Take each message that has its result.
    pub(crate) fn settle_one_input(
        &mut self,
        now: Instant,
        result: impl Fn(&OneInputMessage) -> SyncSubmitResult,
    ) -> Vec<(OneInputMessage, SyncSubmitResult)> {
        let mut settled = Vec::new();
        for message in std::mem::take(&mut self.one_input) {
            let result = result(&message);
            if result == SyncSubmitResult::Pending {
                self.one_input.push_back(message);
                continue;
            }
            if result == SyncSubmitResult::Delivered {
                self.confirmed_until = Some(now + CONFIRM_FOR);
            }
            settled.push((message, result));
        }
        settled
    }

    /// When the oldest message without a result was sent.
    pub(crate) fn oldest_one_input(&self) -> Option<Instant> {
        self.one_input.front().map(|message| message.since)
    }
}
