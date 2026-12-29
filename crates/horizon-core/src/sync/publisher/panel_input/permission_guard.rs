//! The home check of **Allow** and **Deny** from an away device (SYNC-28). The buttons of a hook prompt stay on the
//! away screen until the next hook arrives, so the home takes the key from the live terminal.

use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, PromptDecision};

use crate::attention::TitleAnswer;
use crate::sync::{SyncPanelRegistration, SyncPromptAction};
use crate::{PermissionDecision, SyncTerminalHandle, TitlePermission, live_permission_key};

/// Answer an unhooked title permission prompt on the live terminal.
pub(super) fn screen_decision(
    input: &ClientInput,
    now_ms: u64,
    busy: bool,
    action: &SyncPromptAction,
    permission: &TitlePermission,
    terminal: &SyncTerminalHandle,
) -> InputOutcome {
    // The hub normalizes future timestamps. A client with a longer TTL
    // still gets only this window, including time spent in a model hold.
    let age_ok = now_ms
        .checked_sub(input.created_at_ms)
        .is_some_and(|age| age <= u64::from(TitlePermission::MAX_AGE_MS));
    if input.created_at_ms == 0 || !age_ok {
        return InputOutcome::Expired;
    }
    if busy {
        return InputOutcome::Refused;
    }
    let choice = match action.decision() {
        PromptDecision::Approve => b'1',
        PromptDecision::Reject => permission.refusal,
        _ => return InputOutcome::Refused,
    };
    match permission.answer_remote(&action.prompt_id, choice, terminal) {
        TitleAnswer::Sent => InputOutcome::Delivered,
        TitleAnswer::Stale => InputOutcome::PromptStale,
        TitleAnswer::NoProcess => InputOutcome::TargetMissing,
    }
}

/// The key for the live prompt, or the reason of a refusal. `None` when the input is not such a decision.
pub(super) fn key(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
) -> Option<Result<Vec<u8>, String>> {
    let Some(ClientInputPayload::PromptAction(action)) = &input.payload else {
        return None;
    };
    let decision = match action.decision() {
        PromptDecision::Approve => PermissionDecision::Allow,
        PromptDecision::Reject => PermissionDecision::Deny,
        _ => return None,
    };
    let panel = panel?;
    // A question or a generic wait has no buttons and no bytes.
    if panel.current_prompt()?.approve_bytes.is_empty() {
        return None;
    }
    let kind = crate::sync::conversation::agent_kind_from_sync_panel(panel.summary.kind)?;
    Some(live_permission_key(kind, terminal?, panel.prompt_menu, decision).map_err(str::to_owned))
}
