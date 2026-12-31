//! Pure model-picker decision function and catalog/chip matching rules for Conversation view.
//!
//! This module has no UI dependencies and performs no I/O:
//! - [`decide_model_switch`] maps `(agent kind, panel state, card open, draft present, requested model)` to
//!   a validated [`ModelSwitchPlan`], [`ModelSwitchDecision::Unchanged`], or [`ModelSwitchDecision::Refuse`]
//!   with zero bytes. Every match over [`AgentKind`], [`PanelAgentState`], [`PermissionPromptForm`], and
//!   [`QuestionCardForm`] is exhaustive with no wildcard fallthrough arms.
//! - [`model_switch_state_refusal`] and [`model_switch_step_state_allowed`] share the same state rules with
//!   the popup banner and delayed-step runner so no step can fire after a state transition.
//! - [`current_label`], [`effective_selection`], [`chip_state`], and [`row_action`] consume [`AgentModelCatalog`].

use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, ComposerError, PermissionPromptForm, QuestionCardForm};
use horizon_sync_protocol::{
    AgentModelCatalog, AgentModelOption, MAX_AGENT_BADGE_CHARS, MAX_AGENT_MODEL_EFFORTS, MAX_AGENT_MODELS,
    MAX_LABEL_CHARS, PanelKind as SyncPanelKind,
};

use crate::agent_work::AgentModelInUse;
use crate::sync::{
    ModelSwitchPlan, SwitchRefusal, plan_claude_effort_switch, plan_model_switch, plan_pi_effort_switch, prefix_chars,
};

use super::composer::PanelAgentState;

/// Duration to keep showing a freshly delivered model change while waiting for
/// the agent screen or transcript to catch up.
pub const MODEL_CHANGE_SETTLE_WINDOW: Duration = Duration::from_secs(10);
/// Duration to show a model change failure tint on the chip.
pub const MODEL_CHANGE_FAILURE_WINDOW: Duration = Duration::from_secs(4);
/// Maximum Unicode scalar values inspected from a screen or combined model label.
pub const MAX_MODEL_LABEL_MATCH_CHARS: usize = 512;
/// Maximum Unicode scalar values inspected or formatted from a catalog label or effort name.
pub const MAX_CATALOG_LABEL_CHARS: usize = MAX_LABEL_CHARS;
/// Hover reason shown when the model catalog has not loaded yet.
pub const MODEL_CATALOG_UNAVAILABLE_REASON: &str = "Model list is not ready yet.";
/// Hover reason shown when an away device has view-only access.
pub const MODEL_READ_ONLY_REASON: &str = "View-only access; cannot change the model.";
/// Hover reason shown for agent kinds that do not support Horizon's model picker.
pub const MODEL_UNSUPPORTED_REASON: &str = "Current model (use Terminal view to change)";

/// Outcome of clicking the composer model chip: one total function of composer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelChipClickState {
    /// Horizon's anchored model picker can open on click (zero PTY bytes).
    CanOpen,
    /// The chip is drawn disabled with a plain hover reason and click does nothing.
    Disabled(&'static str),
}

impl ModelChipClickState {
    /// Whether clicking the chip opens Horizon's model picker.
    #[must_use]
    pub const fn can_open(self) -> bool {
        matches!(self, Self::CanOpen)
    }

    /// Plain hover reason when disabled, or `None` when the picker can open.
    #[must_use]
    pub const fn disabled_reason(self) -> Option<&'static str> {
        match self {
            Self::CanOpen => None,
            Self::Disabled(reason) => Some(reason),
        }
    }
}

/// Whether `kind` supports Horizon's catalog-backed model picker.
#[must_use]
pub const fn agent_kind_supports_model_picker(kind: AgentKind) -> bool {
    match kind {
        AgentKind::Claude | AgentKind::Codex | AgentKind::Agy | AgentKind::Pi => true,
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Grok => false,
    }
}

/// Pure total decision for whether the composer model chip can open Horizon's
/// model picker or must be drawn disabled with a plain reason. Clicks never
/// write `/model` to the PTY as a fallback.
#[must_use]
pub const fn model_chip_click_state(
    kind: Option<AgentKind>,
    state: PanelAgentState,
    card_open: bool,
    has_catalog: bool,
    read_only_remote: bool,
) -> ModelChipClickState {
    let Some(kind) = kind else {
        return ModelChipClickState::Disabled(MODEL_UNSUPPORTED_REASON);
    };
    if !agent_kind_supports_model_picker(kind) {
        return ModelChipClickState::Disabled(MODEL_UNSUPPORTED_REASON);
    }
    if read_only_remote {
        return ModelChipClickState::Disabled(MODEL_READ_ONLY_REASON);
    }
    if let Some(refusal) = model_switch_state_refusal(state, card_open) {
        return ModelChipClickState::Disabled(refusal.message());
    }
    if !has_catalog {
        return ModelChipClickState::Disabled(MODEL_CATALOG_UNAVAILABLE_REASON);
    }
    ModelChipClickState::CanOpen
}

/// Requested model, effort, catalog, and panel runtime context for
/// [`decide_model_switch`].
#[derive(Clone, Debug, PartialEq)]
pub struct ModelPickerRequest<'a> {
    /// Home-driven catalog for this panel's agent kind, if loaded.
    pub catalog: Option<&'a AgentModelCatalog>,
    /// Requested catalog model ID.
    pub model_id: &'a str,
    /// Requested effort level ID (empty keeps current or uses the model default).
    pub effort: &'a str,
    /// Currently active catalog model ID, if known.
    pub current_model_id: Option<&'a str>,
    /// Currently active effort level ID, if known.
    pub current_effort: Option<&'a str>,
    /// Whether a model switch is already running on this panel.
    pub switch_in_flight: bool,
    /// Whether Stop prompt recovery is currently clearing the agent's input field.
    pub clearing_stopped_prompt: bool,
}

/// Complete pure input to [`decide_model_switch`].
#[derive(Clone, Debug, PartialEq)]
pub struct ModelSwitchInput<'a> {
    /// Agent program kind of the panel.
    pub kind: AgentKind,
    /// Effective [`PanelAgentState`] of the panel.
    pub state: PanelAgentState,
    /// Whether any permission card, question card, or agent overlay is open.
    pub card_open: bool,
    /// Whether the conversation composer currently holds draft text or attachments.
    /// A composer draft never blocks model switching and always survives untouched.
    pub draft_present: bool,
    /// Requested model, catalog, and terminal input context.
    pub request: ModelPickerRequest<'a>,
}

/// Typed reason why a model switch was refused with zero PTY bytes written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelSwitchRefusal {
    /// The agent is actively running a turn.
    AgentBusy,
    /// A parsed permission prompt is open.
    PermissionOpen,
    /// An unrecognized prompt is open.
    UnknownPromptOpen,
    /// An interactive agent overlay/menu is open.
    OverlayOpen,
    /// A question card is open.
    QuestionOpen,
    /// A card or overlay is open (explicit guard).
    CardOpen,
    /// The agent program has not started yet.
    AgentStarting,
    /// The agent process has exited.
    AgentExited,
    /// A full-screen program is using the terminal's alternate screen buffer.
    AlternateScreenActive,
    /// Stop prompt recovery is clearing the agent's terminal input field.
    StopClearInProgress,
    /// The agent's own terminal input field holds foreign text.
    TerminalInputNotEmpty,
    /// Another model change is already running for this panel.
    SwitchInFlight,
    /// This agent kind does not support model switching from the picker.
    UnsupportedAgent,
    /// The requested model is not offered by the loaded catalog.
    UnknownModel,
    /// The requested effort level is not offered by the requested model.
    UnknownEffort,
}

impl ModelSwitchRefusal {
    /// Plain user-facing explanation shown inline in the composer or popup.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::AgentBusy => "Wait for the agent to finish before changing the model.",
            Self::PermissionOpen => "Respond to the permission prompt before changing the model.",
            Self::UnknownPromptOpen => "Unrecognized prompt; switch to Terminal view to respond.",
            Self::OverlayOpen => "Close the agent menu before changing the model.",
            Self::QuestionOpen => "Answer the open question before changing the model.",
            Self::CardOpen => "Finish the open prompt before changing the model.",
            Self::AgentStarting => "Starting the agent.",
            Self::AgentExited => "This agent ended.",
            Self::AlternateScreenActive => "A full-screen program is active; switch to Terminal view to interact.",
            Self::StopClearInProgress => "Clearing the stopped prompt from the terminal; try again in a moment.",
            Self::TerminalInputNotEmpty => {
                "The agent's terminal input has unsent text; switch to Terminal view to clear it."
            }
            Self::SwitchInFlight => "A model change for this agent is already running.",
            Self::UnsupportedAgent => "Model switching is not supported for this agent.",
            Self::UnknownModel => "The agent does not offer this model.",
            Self::UnknownEffort => "This model does not offer the requested effort level.",
        }
    }

    /// Whether the agent is not done: it works, it asks a person, or its terminal is not ready for a request.
    #[must_use]
    pub const fn is_agent_not_done(self) -> bool {
        self.is_state_bound() && !matches!(self, Self::AgentExited | Self::TerminalInputNotEmpty)
    }

    /// Whether this refusal is caused by a transient panel state and should
    /// clear automatically when the panel leaves that state.
    #[must_use]
    pub const fn is_state_bound(self) -> bool {
        match self {
            Self::AgentBusy
            | Self::PermissionOpen
            | Self::UnknownPromptOpen
            | Self::OverlayOpen
            | Self::QuestionOpen
            | Self::CardOpen
            | Self::AgentStarting
            | Self::AgentExited
            | Self::AlternateScreenActive
            | Self::StopClearInProgress
            | Self::TerminalInputNotEmpty => true,
            Self::SwitchInFlight | Self::UnsupportedAgent | Self::UnknownModel | Self::UnknownEffort => false,
        }
    }

    /// Map a refusal to the corresponding [`ComposerError`] when one applies.
    #[must_use]
    pub const fn to_composer_error(self) -> Option<ComposerError> {
        match self {
            Self::AgentBusy => Some(ComposerError::AgentBusy),
            Self::PermissionOpen => Some(ComposerError::PermissionRequiresChoice),
            Self::UnknownPromptOpen => Some(ComposerError::UnknownPromptRequiresTerminal),
            Self::OverlayOpen => Some(ComposerError::OverlayRequiresTerminal),
            Self::QuestionOpen | Self::CardOpen => Some(ComposerError::QuestionRequiresChoice),
            Self::AgentStarting => Some(ComposerError::AgentStarting),
            Self::AgentExited => Some(ComposerError::AgentExited),
            Self::AlternateScreenActive => Some(ComposerError::AlternateScreenActive),
            Self::StopClearInProgress => Some(ComposerError::StopClearInProgress),
            Self::TerminalInputNotEmpty => Some(ComposerError::TerminalInputNotEmpty),
            Self::SwitchInFlight => Some(ComposerError::ModelSwitchInFlight),
            Self::UnsupportedAgent | Self::UnknownModel | Self::UnknownEffort => None,
        }
    }
}

/// Outcome of [`decide_model_switch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSwitchDecision {
    /// Execute `plan` through the single guarded composer write path.
    /// `preserve_draft` reflects whether a composer draft was present and must
    /// remain untouched.
    Switch {
        plan: ModelSwitchPlan,
        preserve_draft: bool,
    },
    /// The requested model and effort are already active; write zero bytes.
    Unchanged { preserve_draft: bool },
    /// Refuse with a typed reason; write zero bytes and preserve any draft.
    Refuse {
        reason: ModelSwitchRefusal,
        preserve_draft: bool,
    },
}

pub use super::model_switch_gate::ModelSwitchComposerGate;

/// Exhaustive state guard for model switching: returns `None` only when the
/// panel is [`PanelAgentState::WaitingForInput`] with `card_open == false`.
#[must_use]
pub const fn model_switch_state_refusal(state: PanelAgentState, card_open: bool) -> Option<ModelSwitchRefusal> {
    match state {
        PanelAgentState::WaitingForInput => {
            if card_open {
                Some(ModelSwitchRefusal::CardOpen)
            } else {
                None
            }
        }
        PanelAgentState::Working => Some(ModelSwitchRefusal::AgentBusy),
        PanelAgentState::PermissionOpen(form) => match form {
            PermissionPromptForm::Parsed { .. } => Some(ModelSwitchRefusal::PermissionOpen),
            PermissionPromptForm::Unknown => Some(ModelSwitchRefusal::UnknownPromptOpen),
        },
        PanelAgentState::OverlayOpen => Some(ModelSwitchRefusal::OverlayOpen),
        PanelAgentState::QuestionOpen(form) => match form {
            QuestionCardForm::SingleSelect { .. }
            | QuestionCardForm::MultiSelect { .. }
            | QuestionCardForm::Review { .. }
            | QuestionCardForm::Queued
            | QuestionCardForm::Fallback => Some(ModelSwitchRefusal::QuestionOpen),
        },
        PanelAgentState::Starting => Some(ModelSwitchRefusal::AgentStarting),
        PanelAgentState::Exited => Some(ModelSwitchRefusal::AgentExited),
        PanelAgentState::AlternateScreen => Some(ModelSwitchRefusal::AlternateScreenActive),
    }
}

/// Validate whether an in-flight model switch step may write bytes in `state`.
///
/// Ordinary command steps (`confirming_question == false`) require
/// [`PanelAgentState::WaitingForInput`]. Confirmation answers to Claude Code's
/// `Switch model?` dialog (`confirming_question == true`) accept either
/// `WaitingForInput` (simple stand-in without a conversation prompt card) or
/// `PermissionOpen(Parsed)` (live Claude Code dialog).
///
/// # Errors
/// Returns the matching [`ModelSwitchRefusal`] when `state` does not permit the
/// step to write bytes.
pub const fn model_switch_step_state_allowed(
    state: PanelAgentState,
    confirming_question: bool,
) -> Result<(), ModelSwitchRefusal> {
    match state {
        PanelAgentState::WaitingForInput => Ok(()),
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. }) if confirming_question => Ok(()),
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. }) => Err(ModelSwitchRefusal::PermissionOpen),
        PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown) => Err(ModelSwitchRefusal::UnknownPromptOpen),
        PanelAgentState::Working => Err(ModelSwitchRefusal::AgentBusy),
        PanelAgentState::OverlayOpen => Err(ModelSwitchRefusal::OverlayOpen),
        PanelAgentState::QuestionOpen(form) => match form {
            QuestionCardForm::SingleSelect { .. }
            | QuestionCardForm::MultiSelect { .. }
            | QuestionCardForm::Review { .. }
            | QuestionCardForm::Queued
            | QuestionCardForm::Fallback => Err(ModelSwitchRefusal::QuestionOpen),
        },
        PanelAgentState::Starting => Err(ModelSwitchRefusal::AgentStarting),
        PanelAgentState::Exited => Err(ModelSwitchRefusal::AgentExited),
        PanelAgentState::AlternateScreen => Err(ModelSwitchRefusal::AlternateScreenActive),
    }
}

/// Single pure total decision function for changing an agent's model or effort
/// from the conversation composer model picker.
///
/// Exhaustive over all seven [`AgentKind`] variants, all [`PanelAgentState`]
/// variants (including every [`PermissionPromptForm`] and [`QuestionCardForm`]),
/// `card_open`, `draft_present`, terminal input-field state, and catalog
/// membership. A composer draft never blocks switching and always survives.
#[must_use]
pub fn decide_model_switch(input: &ModelSwitchInput<'_>) -> ModelSwitchDecision {
    let preserve_draft = input.draft_present;
    let sync_kind = match input.kind {
        AgentKind::Claude => SyncPanelKind::Claude,
        AgentKind::Codex => SyncPanelKind::Codex,
        AgentKind::Agy => SyncPanelKind::Agy,
        AgentKind::Pi => SyncPanelKind::Pi,
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Grok => {
            return ModelSwitchDecision::Refuse {
                reason: ModelSwitchRefusal::UnsupportedAgent,
                preserve_draft,
            };
        }
    };

    if input.request.switch_in_flight {
        return ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::SwitchInFlight,
            preserve_draft,
        };
    }

    if let Some(reason) = model_switch_state_refusal(input.state, input.card_open) {
        return ModelSwitchDecision::Refuse { reason, preserve_draft };
    }

    let req = &input.request;
    let Some(model) = req
        .catalog
        .filter(|cat| cat.kind == sync_kind as i32)
        .and_then(|cat| cat.models.iter().find(|opt| opt.id == req.model_id))
    else {
        return ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::UnknownModel,
            preserve_draft,
        };
    };

    if !req.effort.is_empty() && !model.efforts.iter().any(|e| e == req.effort) {
        return ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::UnknownEffort,
            preserve_draft,
        };
    }

    let same_model = req.current_model_id == Some(req.model_id);
    let same_effort = req.effort.is_empty()
        || req
            .current_effort
            .is_some_and(|cur| cur.eq_ignore_ascii_case(req.effort));
    if same_model && same_effort {
        return ModelSwitchDecision::Unchanged { preserve_draft };
    }

    if req.clearing_stopped_prompt {
        return ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::StopClearInProgress,
            preserve_draft,
        };
    }

    let planned = if input.kind == AgentKind::Claude && same_model && !req.effort.is_empty() {
        plan_claude_effort_switch(req.catalog, req.model_id, req.effort)
    } else if input.kind == AgentKind::Pi && same_model && !req.effort.is_empty() {
        plan_pi_effort_switch(req.catalog, req.model_id, req.effort)
    } else {
        plan_model_switch(sync_kind, req.catalog, req.model_id, req.effort)
    };

    match planned {
        Ok(plan) => ModelSwitchDecision::Switch { plan, preserve_draft },
        Err(refusal) => {
            let reason = match refusal {
                SwitchRefusal::UnsupportedAgent => ModelSwitchRefusal::UnsupportedAgent,
                SwitchRefusal::UnknownModel => ModelSwitchRefusal::UnknownModel,
                SwitchRefusal::UnknownEffort => ModelSwitchRefusal::UnknownEffort,
            };
            ModelSwitchDecision::Refuse { reason, preserve_draft }
        }
    }
}

/// Effective model ID and effort level matched against a catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSelection {
    pub model_id: Option<String>,
    pub effort: Option<String>,
}

/// Display state of the composer model chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChipState {
    pub model: String,
    pub effort: Option<String>,
    pub is_pending: bool,
    pub is_failed: bool,
}

/// Lifecycle of a local desktop model change initiated from the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelChangeState {
    Pending {
        model_id: String,
        effort: String,
    },
    Done {
        model_id: String,
        effort: String,
        finished_at: Instant,
    },
    Kept {
        model_id: String,
        effort: String,
    },
    Failed {
        detail: String,
        failed_at: Instant,
    },
}

impl ModelChangeState {
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    #[must_use]
    pub fn is_failed_at(&self, now: Instant) -> bool {
        matches!(
            self,
            Self::Failed { failed_at, .. } if now.saturating_duration_since(*failed_at) < MODEL_CHANGE_FAILURE_WINDOW
        )
    }

    #[must_use]
    pub fn failure_detail_at(&self, now: Instant) -> Option<&str> {
        match self {
            Self::Failed { detail, failed_at }
                if now.saturating_duration_since(*failed_at) < MODEL_CHANGE_FAILURE_WINDOW =>
            {
                Some(detail.as_str())
            }
            _ => None,
        }
    }
}

/// One effort choice shown on the Effort page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortChoice {
    pub id: String,
    pub label: String,
    pub badge: String,
    pub badge_warning: bool,
}

/// Action taken when a person activates a model row in the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelRowAction {
    /// Current model is unknown and this option offers more than one effort:
    /// open the Effort sub-page for this model.
    ChooseEffort(String),
    /// Dispatch the choice through [`decide_model_switch`] (or close if unchanged).
    Send {
        model_id: String,
        effort: String,
        unchanged: bool,
    },
}

/// Main models (`more == false`) in catalog order.
#[must_use]
pub fn main_models(catalog: &AgentModelCatalog) -> Vec<&AgentModelOption> {
    catalog
        .models
        .iter()
        .take(MAX_AGENT_MODELS)
        .filter(|opt| !opt.more)
        .collect()
}

/// Further models (`more == true`) in catalog order.
#[must_use]
pub fn more_models(catalog: &AgentModelCatalog) -> Vec<&AgentModelOption> {
    catalog
        .models
        .iter()
        .take(MAX_AGENT_MODELS)
        .filter(|opt| opt.more)
        .collect()
}

/// Display name of a catalog option (`label` if non-empty, else `id`), bounded
/// to [`MAX_CATALOG_LABEL_CHARS`] Unicode scalar values.
#[must_use]
pub fn option_name(option: &AgentModelOption) -> &str {
    let raw = if option.label.is_empty() {
        &option.id
    } else {
        &option.label
    };
    prefix_chars(raw, MAX_CATALOG_LABEL_CHARS)
}

/// Human-readable fallback name for an effort level ID, bounded to
/// [`MAX_CATALOG_LABEL_CHARS`] Unicode scalar values.
#[must_use]
pub fn plain_effort_name(level: &str) -> String {
    let bounded = prefix_chars(level, MAX_CATALOG_LABEL_CHARS);
    if bounded.eq_ignore_ascii_case("xhigh") {
        return "Extra".to_owned();
    }
    let mut chars = bounded.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(bounded.len());
    out.extend(first.to_uppercase());
    for ch in chars {
        out.extend(ch.to_lowercase());
    }
    out
}

/// Effort choices for `option` in catalog order, with catalog labels and badges.
#[must_use]
pub fn effort_choices(option: &AgentModelOption) -> Vec<EffortChoice> {
    option
        .efforts
        .iter()
        .take(MAX_AGENT_MODEL_EFFORTS)
        .map(|level| {
            if let Some(named) = option
                .effort_options
                .iter()
                .take(MAX_AGENT_MODEL_EFFORTS)
                .find(|opt| opt.id == *level)
            {
                EffortChoice {
                    id: level.clone(),
                    label: if named.label.is_empty() {
                        plain_effort_name(level)
                    } else {
                        prefix_chars(&named.label, MAX_CATALOG_LABEL_CHARS).to_owned()
                    },
                    badge: prefix_chars(&named.badge, MAX_AGENT_BADGE_CHARS).to_owned(),
                    badge_warning: named.badge_warning,
                }
            } else {
                EffortChoice {
                    id: level.clone(),
                    label: plain_effort_name(level),
                    badge: String::new(),
                    badge_warning: false,
                }
            }
        })
        .collect()
}

/// Display label for `level` on `option`, falling back to [`plain_effort_name`].
#[must_use]
pub fn effort_name(level: &str, option: Option<&AgentModelOption>) -> String {
    option
        .and_then(|opt| {
            let matched_id = opt
                .efforts
                .iter()
                .take(MAX_AGENT_MODEL_EFFORTS)
                .find(|e| e.eq_ignore_ascii_case(level))?;
            let named = opt
                .effort_options
                .iter()
                .take(MAX_AGENT_MODEL_EFFORTS)
                .find(|choice| choice.id == *matched_id && !choice.label.is_empty());
            Some(match named {
                Some(choice) => prefix_chars(&choice.label, MAX_CATALOG_LABEL_CHARS).to_owned(),
                None => plain_effort_name(matched_id),
            })
        })
        .unwrap_or_else(|| plain_effort_name(level))
}

/// Pick the effort to send when switching to `option` from `current_effort`.
#[must_use]
pub fn effort_for_model_change(option: &AgentModelOption, current_effort: Option<&str>) -> String {
    if let Some(current) = current_effort
        && let Some(matched) = option
            .efforts
            .iter()
            .take(MAX_AGENT_MODEL_EFFORTS)
            .find(|e| e.eq_ignore_ascii_case(current))
    {
        return matched.clone();
    }
    if !option.default_effort.is_empty() {
        return option.default_effort.clone();
    }
    String::new()
}

/// Decide what activating `option` does given `current` selection.
#[must_use]
pub fn row_action(option: &AgentModelOption, current: &ModelSelection) -> ModelRowAction {
    if current.model_id.is_none() {
        if option.efforts.len() > 1 {
            return ModelRowAction::ChooseEffort(option.id.clone());
        }
        return ModelRowAction::Send {
            model_id: option.id.clone(),
            effort: option.efforts.first().cloned().unwrap_or_default(),
            unchanged: false,
        };
    }
    let effort = effort_for_model_change(option, current.effort.as_deref());
    let unchanged = current.model_id.as_deref() == Some(option.id.as_str());
    ModelRowAction::Send {
        model_id: option.id.clone(),
        effort,
        unchanged,
    }
}

/// Match a screen or combined model label against `catalog` by longest
/// case-insensitive prefix on option `label` or `id` (falling back to a whole
/// catalog `id` token match, then an unambiguous `provider/<id>` suffix), then
/// match an effort level as a whole word in the remaining text.
#[must_use]
pub fn match_current_label(label: Option<&str>, catalog: &AgentModelCatalog) -> ModelSelection {
    let Some(raw) = label
        .map(|s| prefix_chars(s, MAX_MODEL_LABEL_MATCH_CHARS).trim())
        .filter(|s| !s.is_empty())
    else {
        return ModelSelection::default();
    };
    let lower = raw.to_lowercase();
    let mut best: Option<(&AgentModelOption, usize, &str)> = None;
    for option in catalog.models.iter().take(MAX_AGENT_MODELS) {
        for candidate in [option.label.as_str(), option.id.as_str()] {
            let trimmed = prefix_chars(candidate, MAX_CATALOG_LABEL_CHARS).trim();
            if trimmed.is_empty() {
                continue;
            }
            let cand_lower = trimmed.to_lowercase();
            let cand_chars = cand_lower.chars().count();
            if let Some(rest) = prefix_word_remainder(&lower, &cand_lower)
                && best.is_none_or(|(_, len, _)| cand_chars > len)
            {
                best = Some((option, cand_chars, rest));
            }
        }
    }
    if best.is_none() {
        for option in catalog.models.iter().take(MAX_AGENT_MODELS) {
            let id_trimmed = prefix_chars(&option.id, MAX_CATALOG_LABEL_CHARS).trim();
            if id_trimmed.is_empty() {
                continue;
            }
            let id_lower = id_trimmed.to_lowercase();
            let id_chars = id_lower.chars().count();
            if let Some(end) = find_whole_token_end(&lower, &id_lower)
                && let Some(rest) = lower.get(end..)
                && best.is_none_or(|(_, len, _)| id_chars > len)
            {
                best = Some((option, id_chars, rest));
            }
        }
    }
    if best.is_none() {
        let mut ambiguous = false;
        for option in catalog.models.iter().take(MAX_AGENT_MODELS) {
            let Some((_, bare)) = prefix_chars(&option.id, MAX_CATALOG_LABEL_CHARS).trim().split_once('/') else {
                continue;
            };
            let bare_lower = bare.trim().to_lowercase();
            let bare_chars = bare_lower.chars().count();
            if let Some(rest) = prefix_word_remainder(&lower, &bare_lower) {
                match best {
                    Some((prev, len, _)) if bare_chars == len && prev.id != option.id => ambiguous = true,
                    None => best = Some((option, bare_chars, rest)),
                    Some((_, len, _)) if bare_chars > len => {
                        ambiguous = false;
                        best = Some((option, bare_chars, rest));
                    }
                    Some(_) => {}
                }
            }
        }
        if ambiguous {
            best = None;
        }
    }
    let Some((option, _, remainder)) = best else {
        return ModelSelection::default();
    };
    let effort = option
        .efforts
        .iter()
        .take(MAX_AGENT_MODEL_EFFORTS)
        .find(|level| {
            let level_lower = prefix_chars(level, MAX_CATALOG_LABEL_CHARS).to_lowercase();
            contains_whole_word(remainder, &level_lower)
                || option
                    .effort_options
                    .iter()
                    .take(MAX_AGENT_MODEL_EFFORTS)
                    .find(|e| e.id == **level && !e.label.is_empty())
                    .is_some_and(|e| {
                        let label_lower = prefix_chars(&e.label, MAX_CATALOG_LABEL_CHARS).trim().to_lowercase();
                        contains_whole_word(remainder, &label_lower)
                    })
        })
        .cloned();
    ModelSelection {
        model_id: Some(option.id.clone()),
        effort,
    }
}

fn prefix_word_remainder<'a>(haystack: &'a str, needle: &str) -> Option<&'a str> {
    if needle.is_empty() {
        return None;
    }
    let rest = haystack.strip_prefix(needle)?;
    rest.chars().next().is_none_or(|c| !c.is_alphanumeric()).then_some(rest)
}

pub(super) fn find_whole_token_end(haystack: &str, needle: &str) -> Option<usize> {
    find_whole_bounded_end(haystack, needle, is_model_token_char)
}

fn is_model_token_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.')
}

pub(super) fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    find_whole_bounded_end(haystack, needle, char::is_alphanumeric).is_some()
}

/// Linear-time whole-match search strictly on UTF-8 character boundaries.
/// Never slices `haystack` with byte arithmetic; uses a stack buffer for needles
/// up to `3 * MAX_CATALOG_LABEL_CHARS` scalar values (covering any bounded label
/// even after Unicode case folding) and falls back to heap storage for longer
/// needles.
fn find_whole_bounded_end(haystack: &str, needle: &str, is_inner: impl Fn(char) -> bool) -> Option<usize> {
    const STACK_CAP: usize = MAX_CATALOG_LABEL_CHARS * 3;
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut stack_chars = ['\0'; STACK_CAP];
    let mut needle_iter = needle.chars().peekable();
    let mut len = 0usize;
    for slot in &mut stack_chars {
        let Some(ch) = needle_iter.next() else {
            break;
        };
        *slot = ch;
        len += 1;
    }
    if needle_iter.peek().is_none() {
        let mut stack_lps = [0usize; STACK_CAP];
        let needle_slice = stack_chars.get(..len)?;
        let lps_slice = stack_lps.get_mut(..len)?;
        return kmp_whole_bounded_end(haystack, needle_slice, lps_slice, is_inner);
    }
    let mut heap_chars = Vec::with_capacity(len.saturating_add(16));
    if let Some(prefix) = stack_chars.get(..len) {
        heap_chars.extend_from_slice(prefix);
    }
    heap_chars.extend(needle_iter);
    let mut heap_lps = vec![0usize; heap_chars.len()];
    kmp_whole_bounded_end(haystack, &heap_chars, &mut heap_lps, is_inner)
}

fn kmp_whole_bounded_end(
    haystack: &str,
    needle: &[char],
    lps: &mut [usize],
    is_inner: impl Fn(char) -> bool,
) -> Option<usize> {
    let needle_len = needle.len();
    if needle_len == 0 || lps.len() < needle_len {
        return None;
    }
    let mut prefix = 0usize;
    for idx in 1..needle_len {
        let ch = needle[idx];
        while prefix > 0 && ch != needle[prefix] {
            prefix = lps[prefix - 1];
        }
        if ch == needle[prefix] {
            prefix += 1;
        }
        lps[idx] = prefix;
    }

    let mut lead = haystack.char_indices().peekable();
    let mut lag = haystack.chars();
    let mut seen_chars = 0usize;
    let mut prev_is_inner = false;
    let mut matched = 0usize;

    while let Some((_, ch)) = lead.next() {
        if seen_chars >= needle_len {
            prev_is_inner = lag.next().is_some_and(&is_inner);
        }
        seen_chars += 1;

        while matched > 0 && ch != needle[matched] {
            matched = lps[matched - 1];
        }
        if ch == needle[matched] {
            matched += 1;
        }
        if matched == needle_len {
            let left_ok = !prev_is_inner;
            let right_ok = lead.peek().is_none_or(|&(_, next_ch)| !is_inner(next_ch));
            if left_ok && right_ok {
                let end = lead.peek().map_or(haystack.len(), |&(next_idx, _)| next_idx);
                return Some(end);
            }
            matched = lps[matched - 1];
        }
    }
    None
}

/// Combine the live screen label (`extract_model_info`) with the transcript's
/// last-request model (`AgentModelInUse`).
///
/// The live screen is primary because it reflects `/model` and `/effort`
/// confirmations immediately before the next API turn runs. The transcript
/// value fills in only when:
/// 1. the screen carries no model label (for example after a long session's
///    startup banner scrolls out of the 2,000-line reader window), or
/// 2. the screen matches the same catalog model ID without naming an effort
///    level and the transcript holds a valid effort for that model.
///
/// A proved screen model is never overwritten by a stale transcript value.
#[must_use]
pub fn current_label(
    screen: Option<&str>,
    in_use: Option<&AgentModelInUse>,
    catalog: Option<&AgentModelCatalog>,
) -> Option<String> {
    let screen = screen
        .map(|s| prefix_chars(s, MAX_MODEL_LABEL_MATCH_CHARS).trim())
        .filter(|s| !s.is_empty());
    let Some(in_use) = in_use.filter(|m| !m.model.is_empty()) else {
        return screen.map(str::to_owned);
    };
    let option = catalog.and_then(|cat| {
        cat.models
            .iter()
            .take(MAX_AGENT_MODELS)
            .find(|opt| opt.id == in_use.model)
    });
    let model_name = option.map_or_else(
        || prefix_chars(in_use.model.as_str(), MAX_CATALOG_LABEL_CHARS),
        option_name,
    );
    let effort_str = prefix_chars(in_use.effort.as_str(), MAX_CATALOG_LABEL_CHARS);
    let last_request = if effort_str.is_empty() {
        model_name.to_owned()
    } else {
        format!("{model_name} · {effort_str}")
    };
    let Some(screen_str) = screen else {
        return Some(last_request);
    };
    if let Some(cat) = catalog {
        let shown = match_current_label(Some(screen_str), cat);
        if shown.effort.is_none() && shown.model_id.as_deref() == Some(in_use.model.as_str()) && !effort_str.is_empty()
        {
            return Some(format!("{screen_str} · {effort_str}"));
        }
    }
    Some(screen_str.to_owned())
}

/// Effective model and effort for the chip and picker: screen/transcript match
/// first, overridden by a pending or settling change, or a kept fallback when
/// neither screen nor transcript names a model yet.
#[must_use]
pub fn effective_selection(
    screen_label: Option<&str>,
    change: Option<&ModelChangeState>,
    catalog: &AgentModelCatalog,
    now: Instant,
) -> ModelSelection {
    let shown = match_current_label(screen_label, catalog);
    match change {
        Some(ModelChangeState::Pending { model_id, effort }) => ModelSelection {
            model_id: Some(model_id.clone()),
            effort: if effort.is_empty() {
                shown.effort
            } else {
                Some(effort.clone())
            },
        },
        Some(ModelChangeState::Done {
            model_id,
            effort,
            finished_at,
        }) if now.saturating_duration_since(*finished_at) < MODEL_CHANGE_SETTLE_WINDOW
            && (shown.model_id.as_deref() != Some(model_id.as_str())
                || (!effort.is_empty()
                    && !shown.effort.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(effort)))) =>
        {
            ModelSelection {
                model_id: Some(model_id.clone()),
                effort: (!effort.is_empty()).then(|| effort.clone()),
            }
        }
        Some(ModelChangeState::Kept { model_id, effort }) if shown.model_id.is_none() => ModelSelection {
            model_id: Some(model_id.clone()),
            effort: (!effort.is_empty()).then(|| effort.clone()),
        },
        _ => shown,
    }
}

/// Compute the model chip state for the composer. Returns `None` when no
/// catalog model matches (caller falls back to screen label or `"Model"`).
#[must_use]
pub fn chip_state(
    screen_label: Option<&str>,
    change: Option<&ModelChangeState>,
    catalog: Option<&AgentModelCatalog>,
    now: Instant,
) -> Option<ModelChipState> {
    let cat = catalog?;
    let current = effective_selection(screen_label, change, cat, now);
    let id = current.model_id.as_deref()?;
    let option = cat.models.iter().take(MAX_AGENT_MODELS).find(|opt| opt.id == id)?;
    let effort = current.effort.as_deref().and_then(|level| {
        option
            .efforts
            .iter()
            .take(MAX_AGENT_MODEL_EFFORTS)
            .any(|e| e.eq_ignore_ascii_case(level))
            .then(|| effort_name(level, Some(option)))
    });
    Some(ModelChipState {
        model: option_name(option).to_owned(),
        effort,
        is_pending: change.is_some_and(ModelChangeState::is_pending),
        is_failed: change.is_some_and(|c| c.is_failed_at(now)),
    })
}
