//! Single-source view-selection and composer send gate for Horizon-started
//! model switches (`CONV-83`).

use horizon_conversation::{ComposerAction, ComposerError, ForwardedKey};

use super::composer::PanelAgentState;

/// View-selection state and composer send gate derived from the raw
/// [`PanelAgentState`] and whether a Horizon-started model switch is pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModelSwitchComposerGate {
    /// Coerced state for Conversation view selection and card visibility:
    /// while a model switch is pending, transient `OverlayOpen` and
    /// `PermissionOpen` prompts from the agent's `/model` dialog coerce to
    /// `WaitingForInput` so Conversation view stays in place.
    pub view_state: PanelAgentState,
    /// Whether the composer send gate blocks user-originated writes because a
    /// Horizon-started model switch is pending.
    pub block_composer_writes: bool,
}

impl ModelSwitchComposerGate {
    /// Derive both the view-selection state and the composer send gate from
    /// one `(raw_state, model_change_pending)` pair.
    #[must_use]
    pub const fn derive(raw_state: PanelAgentState, model_change_pending: bool) -> Self {
        let view_state = if model_change_pending
            && matches!(
                raw_state,
                PanelAgentState::OverlayOpen | PanelAgentState::PermissionOpen(_)
            ) {
            PanelAgentState::WaitingForInput
        } else {
            raw_state
        };
        Self {
            view_state,
            block_composer_writes: model_change_pending,
        }
    }

    /// Typed refusal returned by the gate when a composer write is blocked.
    #[must_use]
    pub const fn refusal(self) -> Option<ComposerError> {
        if self.block_composer_writes {
            Some(ComposerError::ModelSwitchInFlight)
        } else {
            None
        }
    }

    /// Whether `action` is permitted to write to the PTY through this gate.
    ///
    /// While a Horizon-started model switch is pending, only Stop
    /// (`ComposerAction::Interrupt`, or `Esc`/`Ctrl+C` while the raw state is
    /// `Working`) keeps its existing cancellation meaning from `CONV-58` and
    /// `SYNC-70`. Every other PTY-writing composer action is blocked.
    #[must_use]
    pub const fn allows_action_write(self, action: &ComposerAction, raw_state: PanelAgentState) -> bool {
        if !self.block_composer_writes {
            return true;
        }
        matches!(raw_state, PanelAgentState::Working)
            && matches!(
                action,
                ComposerAction::Interrupt | ComposerAction::ForwardKey(ForwardedKey::Esc | ForwardedKey::CtrlC)
            )
    }
}
