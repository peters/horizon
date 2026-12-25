//! The home check of **Allow** and **Deny** from an away device (SYNC-28). The buttons of a hook prompt stay on the
//! away screen until the next hook arrives, so the home takes the key from the live terminal.

use horizon_sync_protocol::{ClientInput, ClientInputPayload, PromptDecision};

use crate::sync::SyncPanelRegistration;
use crate::{PermissionDecision, live_permission_key};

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
