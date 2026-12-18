//! The key that opens the question form of Codex for an away device (CONV-127).
//!
//! Codex can hold questions and show only their count. An away device then has no question text and must
//! not answer. It can ask the home to open the form. The home presses the key only when the live terminal
//! shows the count notice at this moment, so a cached document on the device cannot authorize a key. The
//! key opens the form and never answers a question.

use horizon_conversation::{AgentKind, BlockBody};
use horizon_sync_protocol::{ClientInput, InputOutcome};

use crate::panel::conversation::composer::OPEN_QUEUED_QUESTIONS;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::agent_kind_from_sync_panel;

/// The longest time between the tap and the key. The hub normalizes future timestamps. A client with a
/// longer TTL still gets only this window, including time spent in a model hold.
pub(super) const MAX_AGE_MS: u64 = 5_000;

/// Press the opening key when `panel` is a Codex panel whose live terminal ends with the notice for
/// exactly `count` waiting questions.
pub(super) fn open(
    input: &ClientInput,
    now_ms: u64,
    busy: bool,
    count: u32,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
) -> InputOutcome {
    if input.created_at_ms == 0 || !matches!(now_ms.checked_sub(input.created_at_ms), Some(age) if age <= MAX_AGE_MS) {
        return InputOutcome::Expired;
    }
    let (Some(panel), Some(terminal)) = (panel, terminal) else {
        return InputOutcome::TargetMissing;
    };
    if busy || agent_kind_from_sync_panel(panel.summary.kind) != Some(AgentKind::Codex) {
        return InputOutcome::Refused;
    }
    if waiting_count(terminal) != Some(count) {
        return InputOutcome::PromptStale;
    }
    if terminal.write_input(OPEN_QUEUED_QUESTIONS) {
        InputOutcome::Delivered
    } else {
        InputOutcome::TargetMissing
    }
}

/// The count of the notice that ends the conversation in the live terminal, read now.
fn waiting_count(terminal: &crate::SyncTerminalHandle) -> Option<u32> {
    let mut tracker = crate::ConversationScrollTracker::default();
    let snapshot = terminal.extract_conversation_snapshot(&mut tracker);
    if snapshot.is_alternate_screen() {
        return None;
    }
    let lines = snapshot.into_terminal_lines();
    let document = horizon_conversation::document::build(AgentKind::Codex, &lines, None);
    match document.blocks.last()?.body {
        BlockBody::QuestionsWaiting(count) => Some(u32::from(count)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
