//! Pure composer state derivation, terminal write planning, and delayed-Enter
//! scheduling for agent panels in Conversation view.
//!
//! This module has no UI dependencies and performs no I/O: callers feed it
//! panel conversation state and [`ComposerAction`]s and apply the returned
//! [`TerminalWritePlan`] bytes to the panel's PTY.
//!
//! Every PTY write from the composer is decided by one total function,
//! [`plan_composer_action`], using exhaustive matches over [`PanelAgentState`],
//! [`QuestionCardForm`], [`AgentKind`], and [`ComposerAction`] with no wildcard
//! fallthrough arms.

use horizon_conversation::{
    AgentInputField, AgentKind, AgentState, AssetRef, BRACKETED_PASTE_END, BRACKETED_PASTE_START, BlockBody,
    ComposerAction, ComposerError, ConversationDocument, DocumentLimits, ForwardedKey, PermissionPrompt,
    PermissionPromptForm, PermissionPromptKind, Question, QuestionCardForm, StatusLine, TerminalWritePlan,
    model_command_for_agent, plan_submit_bytes,
};

pub use super::composer_keys::{ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite, plan_composer_key_rule};
pub use super::stop_recovery::{
    MAX_CLEAR_PRESSES_PER_ROUND, MAX_CLEAR_ROUNDS, STOP_CLEAR_BYTE, STOP_CLEAR_OBSERVE_STEP,
    STOP_RESTORE_OBSERVE_WINDOW, StopPromptRecovery, StopRecoveryStep, check_input_field_for_composer_send,
    clear_bytes_for_lines, clear_presses_for_lines, field_text_is_sent_prefix, field_text_matches_sent,
};
pub use super::write_machine::{
    CheckedWriteSequence, CheckedWriteStep, DelayedTerminalWrites, DelayedWriteDecision, DueDelayedWrite,
    ExpectedPanelStates, StepAdvanceOutcome, validate_delayed_submit_write, validate_step,
};

/// Derived runtime state of an agent panel for composer rules and chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelAgentState {
    /// The agent is alive and waiting for a new prompt.
    WaitingForInput,
    /// The agent is actively running a turn.
    Working,
    /// The agent is presenting an interactive question or review card of this exact form.
    QuestionOpen(QuestionCardForm),
    /// The agent is waiting on a permission or approval prompt of this exact form.
    PermissionOpen(PermissionPromptForm),
    /// The agent is showing an interactive menu or dialog of its own UI that
    /// the conversation view does not model (for example `/model` or `/status`).
    OverlayOpen,
    /// The agent process has exited.
    Exited,
    /// A full-screen program is using the terminal's alternate screen buffer.
    AlternateScreen,
}

impl PanelAgentState {
    /// Map this panel state to the composer widget's [`AgentState`].
    #[must_use]
    pub const fn composer_agent_state(self) -> AgentState {
        match self {
            Self::Working => AgentState::Working,
            Self::QuestionOpen(_) | Self::PermissionOpen(_) | Self::OverlayOpen => AgentState::Asking,
            Self::WaitingForInput | Self::Exited | Self::AlternateScreen => AgentState::Idle,
        }
    }

    /// Whether the underlying agent process is still running.
    #[must_use]
    pub const fn is_live(self) -> bool {
        match self {
            Self::Exited => false,
            Self::WaitingForInput
            | Self::Working
            | Self::QuestionOpen(_)
            | Self::PermissionOpen(_)
            | Self::OverlayOpen
            | Self::AlternateScreen => true,
        }
    }

    /// Whether this state accepts a free-text prompt submission from the composer.
    #[must_use]
    pub const fn accepts_free_text(self) -> bool {
        match self {
            Self::WaitingForInput => true,
            Self::QuestionOpen(form) => form.accepts_free_text(),
            Self::PermissionOpen(_) | Self::OverlayOpen | Self::Working | Self::Exited | Self::AlternateScreen => false,
        }
    }

    /// Whether a composer prompt submission is allowed in this state.
    #[must_use]
    pub const fn can_send(self) -> bool {
        self.accepts_free_text()
    }

    /// Whether the composer slash-command popup may open in this state.
    ///
    /// Exhaustive over every [`PanelAgentState`]: the popup only opens while
    /// the agent is waiting for a new prompt and stays closed while the agent
    /// is working, showing a question or permission prompt, on the alternate
    /// screen, or exited.
    #[must_use]
    pub const fn allows_slash_popup(self) -> bool {
        match self {
            Self::WaitingForInput => true,
            Self::Working
            | Self::QuestionOpen(_)
            | Self::PermissionOpen(_)
            | Self::OverlayOpen
            | Self::Exited
            | Self::AlternateScreen => false,
        }
    }

    /// Whether the composer model control may emit a model-picker command in
    /// this state.
    ///
    /// Exhaustive over every [`PanelAgentState`]: the model control is active
    /// only while the agent is waiting for a new prompt and is disabled while
    /// working, showing a question or permission prompt, on the alternate
    /// screen, or exited.
    #[must_use]
    pub const fn allows_model_control(self) -> bool {
        match self {
            Self::WaitingForInput => true,
            Self::Working
            | Self::QuestionOpen(_)
            | Self::PermissionOpen(_)
            | Self::OverlayOpen
            | Self::Exited
            | Self::AlternateScreen => false,
        }
    }

    /// Typed refusal error when free-text submission is blocked in this state.
    #[must_use]
    pub const fn send_blocked_error(self) -> Option<ComposerError> {
        match self {
            Self::WaitingForInput => None,
            Self::Working => Some(ComposerError::AgentBusy),
            Self::Exited => Some(ComposerError::AgentExited),
            Self::AlternateScreen => Some(ComposerError::AlternateScreenActive),
            Self::QuestionOpen(form) => {
                if form.accepts_free_text() {
                    None
                } else {
                    Some(ComposerError::QuestionRequiresChoice)
                }
            }
            Self::PermissionOpen(form) => match form {
                PermissionPromptForm::Parsed { .. } => Some(ComposerError::PermissionRequiresChoice),
                PermissionPromptForm::Unknown => Some(ComposerError::UnknownPromptRequiresTerminal),
            },
            Self::OverlayOpen => Some(ComposerError::OverlayRequiresTerminal),
        }
    }

    /// Fallback status label used when the document carries no status line of its own.
    #[must_use]
    pub const fn status_label(self) -> Option<&'static str> {
        match self {
            Self::Exited => Some("This agent ended."),
            Self::QuestionOpen(_) => Some("Waiting for your answer"),
            Self::PermissionOpen(PermissionPromptForm::Parsed { .. }) => Some("Waiting for permission"),
            Self::PermissionOpen(PermissionPromptForm::Unknown) => {
                Some("Unrecognized prompt; open Terminal view to respond")
            }
            Self::OverlayOpen => Some("Agent menu open; open Terminal view to interact"),
            Self::Working => Some("Working…"),
            Self::WaitingForInput | Self::AlternateScreen => None,
        }
    }

    /// Whether this state accepts single-key option selection when the draft is
    /// empty or whitespace-only.
    #[must_use]
    pub const fn has_option_keys(self) -> bool {
        match self {
            Self::PermissionOpen(PermissionPromptForm::Parsed { .. })
            | Self::QuestionOpen(
                QuestionCardForm::SingleSelect { .. }
                | QuestionCardForm::MultiSelect { .. }
                | QuestionCardForm::Review { .. },
            ) => true,
            Self::PermissionOpen(PermissionPromptForm::Unknown)
            | Self::OverlayOpen
            | Self::QuestionOpen(QuestionCardForm::Fallback)
            | Self::WaitingForInput
            | Self::Working
            | Self::Exited
            | Self::AlternateScreen => false,
        }
    }

    /// Default composer input placeholder for this state.
    ///
    /// Distinct from every card notice and action-row hint produced by
    /// [`plan_composer_messages`] so no two visible strings repeat the same
    /// instruction.
    #[must_use]
    pub const fn composer_placeholder(self) -> &'static str {
        match self {
            Self::WaitingForInput => "Message the agent",
            Self::Working => "Draft next message",
            Self::PermissionOpen(form) => match form {
                PermissionPromptForm::Parsed { .. } => "Waiting for permission",
                PermissionPromptForm::Unknown => "Prompt not recognized",
            },
            Self::OverlayOpen => "Agent menu active",
            Self::QuestionOpen(form) => match form {
                QuestionCardForm::SingleSelect { .. } | QuestionCardForm::MultiSelect { .. } => {
                    if form.accepts_free_text() {
                        "Or write your own answer"
                    } else {
                        "Waiting for your answer"
                    }
                }
                QuestionCardForm::Review { .. } | QuestionCardForm::Fallback => "Waiting for your answer",
            },
            Self::Exited => "This agent ended.",
            Self::AlternateScreen => "Full-screen program active",
        }
    }
}

/// Visual tone for a guidance line rendered inside a permission or question card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardNoticeTone {
    /// Subtle dim helper line.
    Subtle,
    /// Soft body copy for read-only instructions.
    Body,
    /// Warning accent (for example, option keys paused while draft has text).
    Warning,
}

/// Complete set of visible guidance and status messages across the active card,
/// inline refusal slot, action-row hint, and input placeholder for one state.
///
/// Produced by [`plan_composer_messages`] so at most one guidance or refusal
/// message is visible at once and no two visible strings repeat each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerVisibleMessages {
    /// Guidance or warning line rendered inside the active permission or question card.
    pub card_notice: Option<(&'static str, CardNoticeTone)>,
    /// Whether the red inline refusal/error line in the composer is shown.
    /// When `true`, it replaces any card notice and action-row hint.
    pub show_inline_refusal: bool,
    /// Keyboard hint rendered in the composer's bottom action row.
    pub action_row_hint: Option<&'static str>,
    /// Input field placeholder (visible only when the draft is empty).
    pub placeholder: &'static str,
}

/// Decide every visible guidance, refusal, hint, and placeholder string for
/// `(state, has_non_whitespace_draft, refusal_active)` in one exhaustive match.
///
/// Invariants:
/// - At most one of `card_notice`, `show_inline_refusal`, and `action_row_hint`
///   is active in any state.
/// - When `refusal_active` is `true` (right after a refused Enter/Send or
///   validation error), the red inline refusal replaces both `card_notice` and
///   `action_row_hint`.
/// - When a permission or question card is open with non-whitespace draft text
///   and no active refusal, the single notice lives on the card next to the
///   option keys it explains, and the composer action row shows no duplicate.
#[must_use]
pub const fn plan_composer_messages(
    state: PanelAgentState,
    has_non_whitespace_draft: bool,
    refusal_active: bool,
) -> ComposerVisibleMessages {
    let placeholder = state.composer_placeholder();
    if refusal_active {
        return ComposerVisibleMessages {
            card_notice: None,
            show_inline_refusal: !matches!(state, PanelAgentState::Exited),
            action_row_hint: None,
            placeholder,
        };
    }

    let (card_notice, action_row_hint) = match state {
        PanelAgentState::WaitingForInput => (
            None,
            if has_non_whitespace_draft {
                None
            } else {
                Some("Enter sends · Shift+Enter for a new line")
            },
        ),
        PanelAgentState::Working => (None, Some("Agent is working · Esc interrupts")),
        PanelAgentState::PermissionOpen(form) => match form {
            PermissionPromptForm::Parsed { .. } => {
                if has_non_whitespace_draft {
                    (
                        Some((
                            "Option keys off while draft has text · clear draft to use keys or click an option",
                            CardNoticeTone::Warning,
                        )),
                        None,
                    )
                } else {
                    (None, Some("Choose an option above · Esc cancels"))
                }
            }
            PermissionPromptForm::Unknown => (
                Some(("Open Terminal view to respond to this prompt.", CardNoticeTone::Body)),
                None,
            ),
        },
        PanelAgentState::OverlayOpen => (
            Some((
                "The agent shows a menu. Open Terminal view to interact, or press Esc to close.",
                CardNoticeTone::Body,
            )),
            None,
        ),
        PanelAgentState::QuestionOpen(form) => question_card_messages(form, has_non_whitespace_draft),
        PanelAgentState::Exited => (None, None),
        PanelAgentState::AlternateScreen => (None, Some("Open Terminal view to interact")),
    };

    ComposerVisibleMessages {
        card_notice,
        show_inline_refusal: false,
        action_row_hint,
        placeholder,
    }
}

const fn question_card_messages(
    form: QuestionCardForm,
    has_non_whitespace_draft: bool,
) -> (Option<(&'static str, CardNoticeTone)>, Option<&'static str>) {
    match form {
        QuestionCardForm::SingleSelect {
            tab_count, has_cursor, ..
        } => {
            if has_non_whitespace_draft {
                let msg = if form.accepts_free_text() {
                    "Option keys off while draft has text · Enter sends · clear draft to use keys"
                } else {
                    "Option keys off while draft has text · clear draft to use keys or click an option"
                };
                (Some((msg, CardNoticeTone::Warning)), None)
            } else {
                let has_tabs = tab_count > 1;
                let msg = match (has_cursor, has_tabs, form.accepts_free_text()) {
                    (true, true, true) => {
                        "Enter to select · ↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel"
                    }
                    (true, true, false) => "Enter to select · ↑/↓ to navigate · ←/→ to switch · Esc to cancel",
                    (true, false, true) => "Enter to select · ↑/↓ to navigate · Type to answer · Esc to cancel",
                    (true, false, false) => "Enter to select · ↑/↓ to navigate · Esc to cancel",
                    (false, true, true) => "↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel",
                    (false, true, false) => "↑/↓ to navigate · ←/→ to switch · Esc to cancel",
                    (false, false, true) => "↑/↓ to navigate · Type to answer · Esc to cancel",
                    (false, false, false) => "↑/↓ to navigate · Esc to cancel",
                };
                (Some((msg, CardNoticeTone::Subtle)), None)
            }
        }
        QuestionCardForm::MultiSelect {
            tab_count, has_cursor, ..
        } => {
            if has_non_whitespace_draft {
                let msg = if form.accepts_free_text() {
                    "Option keys off while draft has text · Enter sends · clear draft to use keys"
                } else {
                    "Option keys off while draft has text · clear draft to use keys or click an option"
                };
                (Some((msg, CardNoticeTone::Warning)), None)
            } else {
                let has_tabs = tab_count > 1;
                let msg = match (has_cursor, has_tabs, form.accepts_free_text()) {
                    (true, true, true) => {
                        "Space to toggle · Enter to submit · ↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel"
                    }
                    (true, true, false) => {
                        "Space to toggle · Enter to submit · ↑/↓ to navigate · ←/→ to switch · Esc to cancel"
                    }
                    (true, false, true) => {
                        "Space to toggle · Enter to submit · ↑/↓ to navigate · Type to answer · Esc to cancel"
                    }
                    (true, false, false) => "Space to toggle · Enter to submit · ↑/↓ to navigate · Esc to cancel",
                    (false, true, true) => {
                        "Space to toggle · ↑/↓ to navigate · ←/→ to switch · Type to answer · Esc to cancel"
                    }
                    (false, true, false) => "Space to toggle · ↑/↓ to navigate · ←/→ to switch · Esc to cancel",
                    (false, false, true) => "Space to toggle · ↑/↓ to navigate · Type to answer · Esc to cancel",
                    (false, false, false) => "Space to toggle · ↑/↓ to navigate · Esc to cancel",
                };
                (Some((msg, CardNoticeTone::Subtle)), None)
            }
        }
        QuestionCardForm::Review {
            tab_count, has_cursor, ..
        } => {
            if has_non_whitespace_draft {
                (
                    Some((
                        "Option keys off while draft has text · clear draft to use keys or click an option",
                        CardNoticeTone::Warning,
                    )),
                    None,
                )
            } else {
                let msg = match (has_cursor, tab_count > 1) {
                    (true, true) => "Enter to select · ↑/↓ to navigate · ←/→ to switch · Esc to cancel",
                    (true, false) => "Enter to select · ↑/↓ to navigate · Esc to cancel",
                    (false, true) => "↑/↓ to navigate · ←/→ to switch · Esc to cancel",
                    (false, false) => "↑/↓ to navigate · Esc to cancel",
                };
                (Some((msg, CardNoticeTone::Subtle)), None)
            }
        }
        QuestionCardForm::Fallback => (None, Some("Open Terminal view to respond · Esc cancels")),
    }
}

/// Return the trailing active [`Question`] block from `doc`, if one is open.
#[must_use]
pub fn active_question(doc: Option<&ConversationDocument>) -> Option<&Question> {
    match doc?.blocks.last()?.body {
        BlockBody::Question(ref question) => Some(question),
        _ => None,
    }
}

/// Return the trailing active [`PermissionPrompt`] from `doc`, if one is open.
#[must_use]
pub fn active_permission(doc: Option<&ConversationDocument>) -> Option<&PermissionPrompt> {
    doc?.permission_prompt.as_ref()
}

/// Derive the panel's [`PanelAgentState`] from its conversation document and
/// terminal lifecycle flags.
///
/// Precedence:
/// 1. Exited process -> [`PanelAgentState::Exited`]
/// 2. Alternate screen active -> [`PanelAgentState::AlternateScreen`]
/// 3. Trailing [`PermissionPrompt`] -> [`PanelAgentState::PermissionOpen`]
/// 4. Trailing [`BlockBody::Question`] block -> [`PanelAgentState::QuestionOpen`]
/// 5. Active status line on the document -> [`PanelAgentState::Working`]
/// 6. Otherwise -> [`PanelAgentState::WaitingForInput`]
#[must_use]
pub fn derive_agent_state(
    doc: Option<&ConversationDocument>,
    process_alive: bool,
    alternate_screen: bool,
) -> PanelAgentState {
    if !process_alive {
        return PanelAgentState::Exited;
    }
    if alternate_screen {
        return PanelAgentState::AlternateScreen;
    }
    if let Some(prompt) = active_permission(doc) {
        if prompt.kind == PermissionPromptKind::AgentOverlay {
            return PanelAgentState::OverlayOpen;
        }
        return PanelAgentState::PermissionOpen(PermissionPromptForm::from_prompt(prompt));
    }
    if let Some(question) = active_question(doc) {
        return PanelAgentState::QuestionOpen(QuestionCardForm::from_question(question));
    }
    if doc
        .and_then(|d| d.status.as_ref())
        .is_some_and(StatusLine::is_active_work)
    {
        return PanelAgentState::Working;
    }
    PanelAgentState::WaitingForInput
}

/// Exact interrupt bytes to send when the user clicks Stop for `kind` in `state`.
#[must_use]
pub const fn interrupt_bytes_for_agent(kind: AgentKind, state: PanelAgentState) -> &'static [u8] {
    match state {
        PanelAgentState::Exited | PanelAgentState::AlternateScreen => b"",
        PanelAgentState::Working
        | PanelAgentState::QuestionOpen(_)
        | PanelAgentState::PermissionOpen(_)
        | PanelAgentState::OverlayOpen => match kind {
            AgentKind::Claude
            | AgentKind::Codex
            | AgentKind::OpenCode
            | AgentKind::Agy
            | AgentKind::KiloCode
            | AgentKind::Pi => b"\x1b",
            AgentKind::Grok => b"\x03",
        },
        PanelAgentState::WaitingForInput => b"\x03",
    }
}

/// Plan the exact terminal writes for a composer prompt submission.
///
/// Uses [`plan_submit_bytes`] for sanitization, attachment-path formatting, and
/// `PROMPT_SUBMIT_ENTER_DELAY`, strips the outer bracketed-paste delimiters
/// when the terminal does not currently have bracketed-paste mode enabled, and
/// prepends the reader-proven `"Type something"` option digit when answering a
/// free-text question card.
///
/// Never produces a write plan (and never produces a delayed `\r`) unless
/// `state` accepts free text.
///
/// # Errors
///
/// Returns [`ComposerError::AgentExited`], [`ComposerError::AgentBusy`],
/// [`ComposerError::AlternateScreenActive`], or
/// [`ComposerError::QuestionRequiresChoice`] when `state` does not accept free
/// text, or any validation error from [`plan_submit_bytes`].
pub fn plan_panel_submit(
    text: &str,
    attachments: &[AssetRef],
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
) -> Result<TerminalWritePlan, ComposerError> {
    plan_panel_submit_with_input_field(
        text,
        attachments,
        state,
        bracketed_paste_enabled,
        &AgentInputField::Unavailable,
        false,
    )
}

/// Plan the exact terminal writes for a composer prompt submission, enforcing
/// the shared non-empty terminal input-field guard via
/// [`check_input_field_for_composer_send`].
///
/// # Errors
///
/// Returns [`ComposerError::StopClearInProgress`] or
/// [`ComposerError::TerminalInputNotEmpty`] when the agent's terminal input
/// field is non-empty or being cleared, or any state/validation error from
/// [`plan_panel_submit`].
pub fn plan_panel_submit_with_input_field(
    text: &str,
    attachments: &[AssetRef],
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> Result<TerminalWritePlan, ComposerError> {
    let prefix_digit = match state {
        PanelAgentState::Exited => return Err(ComposerError::AgentExited),
        PanelAgentState::Working => return Err(ComposerError::AgentBusy),
        PanelAgentState::AlternateScreen => return Err(ComposerError::AlternateScreenActive),
        PanelAgentState::WaitingForInput => None,
        PanelAgentState::QuestionOpen(form) => match form {
            QuestionCardForm::SingleSelect { .. } | QuestionCardForm::MultiSelect { .. } => {
                let Some(digit) = form.free_text_digit() else {
                    return Err(ComposerError::QuestionRequiresChoice);
                };
                Some(digit)
            }
            QuestionCardForm::Review { .. } | QuestionCardForm::Fallback => {
                return Err(ComposerError::QuestionRequiresChoice);
            }
        },
        PanelAgentState::PermissionOpen(form) => match form {
            PermissionPromptForm::Parsed { .. } => return Err(ComposerError::PermissionRequiresChoice),
            PermissionPromptForm::Unknown => return Err(ComposerError::UnknownPromptRequiresTerminal),
        },
        PanelAgentState::OverlayOpen => return Err(ComposerError::OverlayRequiresTerminal),
    };

    check_input_field_for_composer_send(state, input_field, clearing_stopped_prompt)?;

    let mut plan = plan_submit_bytes(text, attachments)?;
    if !bracketed_paste_enabled {
        plan.initial = strip_bracketed_paste(&plan.initial);
    }

    if let Some(digit) = prefix_digit {
        let mut prefixed = Vec::with_capacity(1 + plan.initial.len());
        prefixed.push(digit);
        prefixed.extend_from_slice(&plan.initial);
        plan.initial = prefixed;
    }

    Ok(plan)
}

/// Strip outer bracketed-paste delimiters (`ESC[200~` .. `ESC[201~`) if
/// present, returning the raw payload bytes.
#[must_use]
pub fn strip_bracketed_paste(bytes: &[u8]) -> Vec<u8> {
    let inner = bytes
        .strip_prefix(BRACKETED_PASTE_START)
        .and_then(|rest| rest.strip_suffix(BRACKETED_PASTE_END))
        .unwrap_or(bytes);
    inner.to_vec()
}

/// Plan the terminal bytes for selecting or toggling zero-based `option` on an
/// active [`QuestionCardForm`].
#[must_use]
pub fn plan_question_option_bytes(form: QuestionCardForm, option: usize) -> Option<TerminalWritePlan> {
    let digit = form.option_digit(option)?;
    Some(TerminalWritePlan {
        initial: vec![digit],
        follow_up: None,
    })
}

/// Plan the terminal bytes for choosing zero-based `option` on an active
/// permission prompt.
#[must_use]
pub fn plan_permission_option_bytes(
    form: PermissionPromptForm,
    prompt: Option<&PermissionPrompt>,
    option: usize,
) -> Option<TerminalWritePlan> {
    match form {
        PermissionPromptForm::Unknown => None,
        PermissionPromptForm::Parsed { .. } => {
            if let Some(prompt) = prompt {
                if prompt.kind == PermissionPromptKind::Unknown {
                    return None;
                }
                let opt = prompt.options.get(option)?;
                if opt.send_bytes.is_empty() || opt.send_bytes.len() > DocumentLimits::MAX_PERMISSION_SEND_BYTES {
                    return None;
                }
                return Some(TerminalWritePlan {
                    initial: opt.send_bytes.clone(),
                    follow_up: None,
                });
            }
            let digit = form.option_digit(option)?;
            Some(TerminalWritePlan {
                initial: vec![digit],
                follow_up: None,
            })
        }
    }
}

/// Plan the terminal bytes for clicking **Submit** on a multi-select question card.
#[must_use]
pub fn plan_question_submit_bytes(form: QuestionCardForm) -> Option<TerminalWritePlan> {
    match form {
        QuestionCardForm::MultiSelect { .. } => Some(TerminalWritePlan {
            initial: b"\r".to_vec(),
            follow_up: None,
        }),
        QuestionCardForm::SingleSelect { .. } | QuestionCardForm::Review { .. } | QuestionCardForm::Fallback => None,
    }
}

/// Plan the terminal bytes for clicking **Skip** on a multi-select question card.
#[must_use]
pub fn plan_question_skip_bytes(form: QuestionCardForm) -> Option<TerminalWritePlan> {
    match form {
        QuestionCardForm::MultiSelect { tab_count, .. } => {
            let bytes = if tab_count > 1 {
                b"\t".to_vec()
            } else {
                b"\x1b".to_vec()
            };
            Some(TerminalWritePlan {
                initial: bytes,
                follow_up: None,
            })
        }
        QuestionCardForm::SingleSelect { .. } | QuestionCardForm::Review { .. } | QuestionCardForm::Fallback => None,
    }
}

/// Plan the terminal bytes (`Left` or `Right` arrow keys) for clicking tab
/// `target` on an active multi-question card whose active tab is proved by the
/// terminal's styling.
#[must_use]
pub fn plan_question_tab_switch_bytes(form: QuestionCardForm, target: usize) -> Option<TerminalWritePlan> {
    let (tab_count, active_tab) = match form {
        QuestionCardForm::SingleSelect {
            tab_count, active_tab, ..
        }
        | QuestionCardForm::MultiSelect {
            tab_count, active_tab, ..
        }
        | QuestionCardForm::Review {
            tab_count, active_tab, ..
        } => (tab_count, active_tab),
        QuestionCardForm::Fallback => return None,
    };
    if tab_count <= 1 || target >= tab_count {
        return None;
    }
    let current = active_tab?;
    if current > tab_count || target == current {
        return None;
    }
    let (step_bytes, steps) = if target < current {
        (ForwardedKey::ArrowLeft.terminal_bytes(), current - target)
    } else {
        (ForwardedKey::ArrowRight.terminal_bytes(), target - current)
    };
    let mut initial = Vec::with_capacity(step_bytes.len() * steps);
    for _ in 0..steps {
        initial.extend_from_slice(step_bytes);
    }
    Some(TerminalWritePlan {
        initial,
        follow_up: None,
    })
}

/// Plan the terminal bytes for forwarding an empty-field control key in `state`.
///
/// Derived directly from [`plan_composer_key_rule`] so terminal writes, event
/// consumption, and draft-change rules share one source of truth.
#[must_use]
pub fn plan_forwarded_key(key: ForwardedKey, state: PanelAgentState) -> ComposerWriteOutcome {
    match plan_composer_key_rule(ComposerKeyClass::from_forwarded(key), state).terminal_write {
        ComposerKeyWrite::Write => ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: key.terminal_bytes().to_vec(),
            follow_up: None,
        }),
        ComposerKeyWrite::Refuse | ComposerKeyWrite::NoWrite => ComposerWriteOutcome::NoWrite,
    }
}

/// Plan the terminal bytes for opening the agent's own model picker from the
/// composer model control.
///
/// Exhaustive over [`PanelAgentState`]: writes only when `state` is
/// [`PanelAgentState::WaitingForInput`] and `kind` has a recorded model command
/// in [`model_command_for_agent`]. Refuses with a typed reason while the agent
/// is working, showing a question or permission prompt, on the alternate
/// screen, or exited, and emits [`ComposerWriteOutcome::NoWrite`] for kinds
/// without a recorded model command.
#[must_use]
pub fn plan_model_picker_write(
    kind: AgentKind,
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
) -> ComposerWriteOutcome {
    let Some(command) = model_command_for_agent(kind) else {
        return ComposerWriteOutcome::NoWrite;
    };
    match state {
        PanelAgentState::WaitingForInput => match plan_panel_submit(command, &[], state, bracketed_paste_enabled) {
            Ok(plan) => ComposerWriteOutcome::Write(plan),
            Err(err) => ComposerWriteOutcome::Refused(err),
        },
        PanelAgentState::Working => ComposerWriteOutcome::Refused(ComposerError::AgentBusy),
        PanelAgentState::QuestionOpen(_) => ComposerWriteOutcome::Refused(ComposerError::QuestionRequiresChoice),
        PanelAgentState::PermissionOpen(PermissionPromptForm::Parsed { .. }) => {
            ComposerWriteOutcome::Refused(ComposerError::PermissionRequiresChoice)
        }
        PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown) => {
            ComposerWriteOutcome::Refused(ComposerError::UnknownPromptRequiresTerminal)
        }
        PanelAgentState::OverlayOpen => ComposerWriteOutcome::Refused(ComposerError::OverlayRequiresTerminal),
        PanelAgentState::Exited => ComposerWriteOutcome::Refused(ComposerError::AgentExited),
        PanelAgentState::AlternateScreen => ComposerWriteOutcome::Refused(ComposerError::AlternateScreenActive),
    }
}

/// Outcome of translating one [`ComposerAction`] into terminal bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerWriteOutcome {
    /// Write these bytes (and schedule any delayed follow-up) to the panel PTY.
    Write(TerminalWritePlan),
    /// The action was refused by the current state; keep the draft and display the reason.
    Refused(ComposerError),
    /// The action requires no PTY write (for example local UI or attachment handling).
    NoWrite,
}

/// Total decision function that translates any [`ComposerAction`] for an agent
/// panel into either a [`TerminalWritePlan`], a typed refusal with a user-facing
/// reason, or [`ComposerWriteOutcome::NoWrite`].
#[must_use]
pub fn plan_composer_action(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
) -> ComposerWriteOutcome {
    plan_composer_action_with_prompt(action, kind, state, None, bracketed_paste_enabled)
}

/// Total decision function with the active [`PermissionPrompt`] supplied so
/// permission option clicks and keys emit the exact recorded option bytes.
#[must_use]
pub fn plan_composer_action_with_prompt(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
    bracketed_paste_enabled: bool,
) -> ComposerWriteOutcome {
    plan_composer_action_with_context(
        action,
        kind,
        state,
        active_prompt,
        bracketed_paste_enabled,
        &AgentInputField::Unavailable,
        false,
    )
}

/// Total decision function with the active [`PermissionPrompt`], the reader's
/// live [`AgentInputField`], and whether a Stop restored-prompt clear is in
/// progress.
#[must_use]
pub fn plan_composer_action_with_context(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
    bracketed_paste_enabled: bool,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> ComposerWriteOutcome {
    match action {
        ComposerAction::Submit { text, attachments } => match plan_panel_submit_with_input_field(
            text,
            attachments,
            state,
            bracketed_paste_enabled,
            input_field,
            clearing_stopped_prompt,
        ) {
            Ok(plan) => ComposerWriteOutcome::Write(plan),
            Err(err) => ComposerWriteOutcome::Refused(err),
        },
        ComposerAction::Interrupt => {
            let bytes = interrupt_bytes_for_agent(kind, state);
            if bytes.is_empty() {
                ComposerWriteOutcome::NoWrite
            } else {
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: bytes.to_vec(),
                    follow_up: None,
                })
            }
        }
        ComposerAction::ForwardKey(key) => plan_forwarded_key(*key, state),
        ComposerAction::AnswerQuestion { option } => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_option_bytes(form, *option) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::PermissionOpen(form) => match plan_permission_option_bytes(form, active_prompt, *option) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::OverlayOpen
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::AnswerPermission { option } => match state {
            PanelAgentState::PermissionOpen(form) => match plan_permission_option_bytes(form, active_prompt, *option) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::QuestionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SubmitQuestion => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_submit_bytes(form) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SkipQuestion => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_skip_bytes(form) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SwitchQuestionTab { tab } => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_tab_switch_bytes(form, *tab) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::OpenModelPicker => plan_model_picker_write(kind, state, bracketed_paste_enabled),
        ComposerAction::SwitchToTerminal
        | ComposerAction::InsertNewline
        | ComposerAction::AttachImage(_)
        | ComposerAction::RemoveAttachment { .. }
        | ComposerAction::HistoryPrev
        | ComposerAction::HistoryNext => ComposerWriteOutcome::NoWrite,
    }
}

/// Classification of an inbound away-device terminal input for home-side
/// permission-prompt validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteTerminalInputKind {
    /// A composer free-text submission: a bracketed paste (`ESC[200~`), a
    /// continuation chunk of an in-flight or refused bracketed paste, the
    /// paired follow-up Enter (`\r`) of a paste, or `PromptDecision::ReplyText`.
    ComposerSubmit,
    /// Direct terminal input: option digits, bare Enter not paired with a
    /// paste, Escape, arrow keys, or characters typed in the terminal mirror.
    DirectTerminalInput,
}

/// Validate whether an away device may deliver `kind` to a home agent panel in
/// `state`.
///
/// While a permission prompt is open (`PermissionOpen`), composer free-text
/// submissions (`RemoteTerminalInputKind::ComposerSubmit`) are refused with
/// the same [`ComposerError`] as a local composer refusal so a stale away
/// composer cannot paste free text or confirm the default option with its
/// delayed Enter. Direct terminal input (`DirectTerminalInput`: option keys,
/// bare Enter not paired with a paste, Escape, arrow keys, and terminal
/// typing) passes unchanged.
///
/// # Errors
///
/// Returns [`ComposerError::PermissionRequiresChoice`] or
/// [`ComposerError::UnknownPromptRequiresTerminal`] when `kind` is
/// [`RemoteTerminalInputKind::ComposerSubmit`] and a permission prompt is open.
pub const fn validate_remote_raw_bytes(
    state: PanelAgentState,
    kind: RemoteTerminalInputKind,
) -> Result<(), ComposerError> {
    validate_remote_raw_bytes_with_input_field(state, kind, &AgentInputField::Unavailable, false)
}

/// Validate whether an away device may deliver `kind` to a home agent panel in
/// `state`, enforcing the shared non-empty terminal input-field guard via
/// [`check_input_field_for_composer_send`].
///
/// # Errors
///
/// Returns the matching [`ComposerError`] when `kind` is
/// [`RemoteTerminalInputKind::ComposerSubmit`] and a permission prompt or
/// overlay is open, a Stop clear pass is running, or the agent's terminal
/// input field already contains text.
pub const fn validate_remote_raw_bytes_with_input_field(
    state: PanelAgentState,
    kind: RemoteTerminalInputKind,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> Result<(), ComposerError> {
    match kind {
        RemoteTerminalInputKind::DirectTerminalInput => Ok(()),
        RemoteTerminalInputKind::ComposerSubmit => match state {
            PanelAgentState::WaitingForInput => {
                check_input_field_for_composer_send(state, input_field, clearing_stopped_prompt)
            }
            PanelAgentState::Working
            | PanelAgentState::QuestionOpen(_)
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => Ok(()),
            PanelAgentState::PermissionOpen(form) => match form {
                PermissionPromptForm::Parsed { .. } => Err(ComposerError::PermissionRequiresChoice),
                PermissionPromptForm::Unknown => Err(ComposerError::UnknownPromptRequiresTerminal),
            },
            PanelAgentState::OverlayOpen => Err(ComposerError::OverlayRequiresTerminal),
        },
    }
}
