//! Pure model-picker decision function and catalog/chip matching rules for the
//! Conversation view composer.
//!
//! This module has no UI dependencies and performs no I/O:
//! - [`decide_model_switch`] is the single total decision function mapping
//!   `(agent kind, panel state, card open, draft present, requested model)` to
//!   either a validated [`ModelSwitchPlan`] (exact bytes, pauses, confirmations,
//!   and optional settings file), [`ModelSwitchDecision::Unchanged`] (zero
//!   bytes), or [`ModelSwitchDecision::Refuse`] with a typed user-facing reason
//!   (zero bytes). Every match over [`AgentKind`], [`PanelAgentState`],
//!   [`PermissionPromptForm`], and [`QuestionCardForm`] is exhaustive with no
//!   wildcard fallthrough arms.
//! - [`model_switch_state_refusal`] and [`model_switch_step_state_allowed`]
//!   share the same state rules with the popup banner and the delayed-step
//!   runner so no step can fire after a state transition.
//! - Chip and selection helpers ([`current_label`], [`effective_selection`],
//!   [`chip_state`], [`row_action`]) consume the home-driven
//!   [`AgentModelCatalog`] without hard-coding model names.

use std::time::{Duration, Instant};

use horizon_conversation::{AgentInputField, AgentKind, ComposerError, PermissionPromptForm, QuestionCardForm};
use horizon_sync_protocol::{AgentModelCatalog, AgentModelOption, PanelKind as SyncPanelKind};

use crate::agent_work::AgentModelInUse;
use crate::sync::{ModelSwitchPlan, SwitchRefusal, plan_claude_effort_switch, plan_model_switch};

use super::composer::PanelAgentState;
use super::stop_recovery::check_input_field_for_composer_send;

/// Duration to keep showing a freshly delivered model change while waiting for
/// the agent screen or transcript to catch up.
pub const MODEL_CHANGE_SETTLE_WINDOW: Duration = Duration::from_secs(10);
/// Duration to show a model change failure tint on the chip.
pub const MODEL_CHANGE_FAILURE_WINDOW: Duration = Duration::from_secs(4);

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
    /// Live observation of the agent's own terminal input field.
    pub input_field: &'a AgentInputField,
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
            Self::QuestionOpen => "Answer the question card before changing the model.",
            Self::CardOpen => "Finish the open card before changing the model.",
            Self::AgentExited => "This agent ended.",
            Self::AlternateScreenActive => "A full-screen program is active; switch to Terminal view to interact.",
            Self::StopClearInProgress => "Clearing the stopped prompt from the terminal; try again in a moment.",
            Self::TerminalInputNotEmpty => {
                "The terminal input field is not empty; clear it in Terminal view before changing the model."
            }
            Self::SwitchInFlight => "A model change for this agent is already running.",
            Self::UnsupportedAgent => "Model switching is not supported for this agent.",
            Self::UnknownModel => "The agent does not offer this model.",
            Self::UnknownEffort => "This model does not offer the requested effort level.",
        }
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
            Self::AgentExited => Some(ComposerError::AgentExited),
            Self::AlternateScreenActive => Some(ComposerError::AlternateScreenActive),
            Self::StopClearInProgress => Some(ComposerError::StopClearInProgress),
            Self::TerminalInputNotEmpty => Some(ComposerError::TerminalInputNotEmpty),
            Self::SwitchInFlight | Self::UnsupportedAgent | Self::UnknownModel | Self::UnknownEffort => None,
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
            | QuestionCardForm::Fallback => Some(ModelSwitchRefusal::QuestionOpen),
        },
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
            | QuestionCardForm::Fallback => Err(ModelSwitchRefusal::QuestionOpen),
        },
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
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => {
            return ModelSwitchDecision::Refuse {
                reason: ModelSwitchRefusal::UnsupportedAgent,
                preserve_draft,
            };
        }
    };

    if let Some(reason) = model_switch_state_refusal(input.state, input.card_open) {
        return ModelSwitchDecision::Refuse { reason, preserve_draft };
    }

    if input.request.switch_in_flight {
        return ModelSwitchDecision::Refuse {
            reason: ModelSwitchRefusal::SwitchInFlight,
            preserve_draft,
        };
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

    if let Err(err) = check_input_field_for_composer_send(input.state, req.input_field, req.clearing_stopped_prompt) {
        let reason = if err == ComposerError::StopClearInProgress {
            ModelSwitchRefusal::StopClearInProgress
        } else {
            ModelSwitchRefusal::TerminalInputNotEmpty
        };
        return ModelSwitchDecision::Refuse { reason, preserve_draft };
    }

    let planned = if input.kind == AgentKind::Claude && same_model && !req.effort.is_empty() {
        plan_claude_effort_switch(req.catalog, req.model_id, req.effort)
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
    catalog.models.iter().filter(|opt| !opt.more).collect()
}

/// Further models (`more == true`) in catalog order.
#[must_use]
pub fn more_models(catalog: &AgentModelCatalog) -> Vec<&AgentModelOption> {
    catalog.models.iter().filter(|opt| opt.more).collect()
}

/// Display name of a catalog option (`label` if non-empty, else `id`).
#[must_use]
pub fn option_name(option: &AgentModelOption) -> &str {
    if option.label.is_empty() {
        &option.id
    } else {
        &option.label
    }
}

/// Human-readable fallback name for an effort level ID.
#[must_use]
pub fn plain_effort_name(level: &str) -> String {
    if level.eq_ignore_ascii_case("xhigh") {
        return "Extra".to_owned();
    }
    let mut chars = level.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(&chars.as_str().to_ascii_lowercase());
            out
        }
        None => String::new(),
    }
}

/// Effort choices for `option` in catalog order, with catalog labels and badges.
#[must_use]
pub fn effort_choices(option: &AgentModelOption) -> Vec<EffortChoice> {
    option
        .efforts
        .iter()
        .map(|level| {
            if let Some(named) = option.effort_options.iter().find(|opt| opt.id == *level) {
                EffortChoice {
                    id: level.clone(),
                    label: if named.label.is_empty() {
                        plain_effort_name(level)
                    } else {
                        named.label.clone()
                    },
                    badge: named.badge.clone(),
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
            effort_choices(opt)
                .into_iter()
                .find(|choice| choice.id.eq_ignore_ascii_case(level))
                .map(|choice| choice.label)
        })
        .unwrap_or_else(|| plain_effort_name(level))
}

/// Pick the effort to send when switching to `option` from `current_effort`.
#[must_use]
pub fn effort_for_model_change(option: &AgentModelOption, current_effort: Option<&str>) -> String {
    if let Some(current) = current_effort
        && let Some(matched) = option.efforts.iter().find(|e| e.eq_ignore_ascii_case(current))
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
/// catalog `id` token match for parenthesized confirmation lines), then match
/// an effort level as a whole word in the remaining text.
#[must_use]
pub fn match_current_label(label: Option<&str>, catalog: &AgentModelCatalog) -> ModelSelection {
    let Some(raw) = label.map(str::trim).filter(|s| !s.is_empty()) else {
        return ModelSelection::default();
    };
    let lower = raw.to_ascii_lowercase();
    let mut best: Option<(&AgentModelOption, usize, usize)> = None;
    for option in &catalog.models {
        for candidate in [option.label.as_str(), option.id.as_str()] {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cand_lower = trimmed.to_ascii_lowercase();
            if prefix_word_match(&lower, &cand_lower) && best.is_none_or(|(_, len, _)| cand_lower.len() > len) {
                best = Some((option, cand_lower.len(), cand_lower.len()));
            }
        }
    }
    if best.is_none() {
        for option in &catalog.models {
            let id_lower = option.id.trim().to_ascii_lowercase();
            if !id_lower.is_empty()
                && let Some(end) = find_whole_token_end(&lower, &id_lower)
                && best.is_none_or(|(_, len, _)| id_lower.len() > len)
            {
                best = Some((option, id_lower.len(), end));
            }
        }
    }
    let Some((option, _, remainder_start)) = best else {
        return ModelSelection::default();
    };
    let remainder = &lower[remainder_start..];
    let effort = option
        .efforts
        .iter()
        .find(|level| {
            let level_lower = level.to_ascii_lowercase();
            contains_whole_word(remainder, &level_lower)
                || option
                    .effort_options
                    .iter()
                    .find(|e| e.id == **level && !e.label.is_empty())
                    .is_some_and(|e| contains_whole_word(remainder, &e.label.to_ascii_lowercase()))
        })
        .cloned();
    ModelSelection {
        model_id: Some(option.id.clone()),
        effort,
    }
}

fn prefix_word_match(haystack: &str, needle: &str) -> bool {
    let Some(rest) = haystack.strip_prefix(needle) else {
        return false;
    };
    rest.is_empty() || rest.chars().next().is_some_and(|c| !c.is_alphanumeric())
}

fn find_whole_token_end(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let abs = start + offset;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !is_model_token_byte(bytes[abs - 1]);
        let right_ok = end == bytes.len() || !is_model_token_byte(bytes[end]);
        if left_ok && right_ok {
            return Some(end);
        }
        start = abs + 1;
    }
    None
}

const fn is_model_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let abs = start + offset;
        let end = abs + needle.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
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
    let screen = screen.map(str::trim).filter(|s| !s.is_empty());
    let Some(in_use) = in_use.filter(|m| !m.model.is_empty()) else {
        return screen.map(str::to_owned);
    };
    let option = catalog.and_then(|cat| cat.models.iter().find(|opt| opt.id == in_use.model));
    let model_name = option.map_or(in_use.model.as_str(), option_name);
    let last_request = if in_use.effort.is_empty() {
        model_name.to_owned()
    } else {
        format!("{model_name} · {}", in_use.effort)
    };
    let Some(screen_str) = screen else {
        return Some(last_request);
    };
    if let Some(cat) = catalog {
        let shown = match_current_label(Some(screen_str), cat);
        if shown.effort.is_none()
            && shown.model_id.as_deref() == Some(in_use.model.as_str())
            && !in_use.effort.is_empty()
        {
            return Some(format!("{screen_str} · {}", in_use.effort));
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
    let option = cat.models.iter().find(|opt| opt.id == id)?;
    let effort = current.effort.as_deref().and_then(|level| {
        option
            .efforts
            .iter()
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
