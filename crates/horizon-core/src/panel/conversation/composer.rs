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
    is_slash_command, plan_submit_bytes,
};

use super::source::AgentProcessLife;
use crate::agents::AgentStatus;

pub(crate) const OPEN_QUEUED_QUESTIONS: &[u8] = b"\x1b[1;2D";

pub use super::composer_keys::{
    ComposerKeyClass, ComposerKeyRule, ComposerKeyWrite, plan_composer_key_rule, plan_composer_submit_rule,
};
pub use super::composer_messages::{
    CardNoticeTone, ComposerLastSendResult, ComposerVisibleMessages, plan_composer_messages,
};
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
    /// No agent program has been observed yet (starting, restoring,
    /// restarting, connecting, or waiting for a home's first state).
    Starting,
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
            Self::WaitingForInput | Self::Starting | Self::Exited | Self::AlternateScreen => AgentState::Idle,
        }
    }

    /// Whether the underlying agent process is observed as running.
    #[must_use]
    pub const fn is_live(self) -> bool {
        match self {
            Self::Starting | Self::Exited => false,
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
            Self::PermissionOpen(_)
            | Self::OverlayOpen
            | Self::Working
            | Self::Starting
            | Self::Exited
            | Self::AlternateScreen => false,
        }
    }

    /// Whether a composer prompt submission is allowed in this state.
    #[must_use]
    pub const fn can_send(self) -> bool {
        self.accepts_free_text()
    }

    /// Whether the composer may send a message to an agent of `kind` in this
    /// state. A working agent takes one only if a live check proved it
    /// ([`AgentKind::accepts_message_while_working`]).
    #[must_use]
    pub const fn can_send_to(self, kind: Option<AgentKind>) -> bool {
        self.can_send() || self.takes_message_while_working(kind)
    }

    /// Whether this is a working agent of a kind that keeps a new message.
    #[must_use]
    pub const fn takes_message_while_working(self, kind: Option<AgentKind>) -> bool {
        match (self, kind) {
            (Self::Working, Some(kind)) => kind.accepts_message_while_working(),
            _ => false,
        }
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
            | Self::Starting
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
            | Self::Starting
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
            Self::Starting => Some(ComposerError::AgentStarting),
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
            Self::Starting => Some("Starting the agent"),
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
            | Self::QuestionOpen(QuestionCardForm::Queued | QuestionCardForm::Fallback)
            | Self::WaitingForInput
            | Self::Working
            | Self::Starting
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
    pub const fn composer_placeholder(self, kind: Option<AgentKind>) -> &'static str {
        if self.takes_message_while_working(kind) {
            return "Message the agent";
        }
        match self {
            Self::WaitingForInput | Self::QuestionOpen(QuestionCardForm::Queued) => "Message the agent",
            Self::Working => "Draft next message",
            Self::PermissionOpen(form) => match form {
                PermissionPromptForm::Parsed { .. } => "Waiting for permission",
                PermissionPromptForm::Unknown => "Prompt not recognized",
            },
            Self::OverlayOpen => "Agent menu active",
            Self::QuestionOpen(
                form @ (QuestionCardForm::SingleSelect { .. } | QuestionCardForm::MultiSelect { .. }),
            ) => {
                if form.accepts_free_text() {
                    "Or write your own answer"
                } else {
                    "Waiting for your answer"
                }
            }
            Self::QuestionOpen(QuestionCardForm::Review { .. } | QuestionCardForm::Fallback) => {
                "Waiting for your answer"
            }
            Self::Starting => "Starting the agent",
            Self::Exited => "This agent ended.",
            Self::AlternateScreen => "Full-screen program active",
        }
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
/// terminal lifecycle state.
///
/// Precedence:
/// 1. Not started yet -> [`PanelAgentState::Starting`]
/// 2. Exited process -> [`PanelAgentState::Exited`]
/// 3. Alternate screen active -> [`PanelAgentState::AlternateScreen`]
/// 4. Trailing [`PermissionPrompt`] -> [`PanelAgentState::PermissionOpen`]
/// 5. Trailing [`BlockBody::Question`] block -> [`PanelAgentState::QuestionOpen`]
/// 6. Active status line on the document -> [`PanelAgentState::Working`]
/// 7. Otherwise -> [`PanelAgentState::WaitingForInput`]
#[must_use]
pub fn derive_agent_state(
    doc: Option<&ConversationDocument>,
    process_life: AgentProcessLife,
    alternate_screen: bool,
) -> PanelAgentState {
    match process_life {
        AgentProcessLife::NotStarted => return PanelAgentState::Starting,
        AgentProcessLife::Ended => return PanelAgentState::Exited,
        AgentProcessLife::Alive => {}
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

/// Derive the panel's [`PanelAgentState`], also honoring the panel's live
/// terminal working indicator ([`AgentStatus::Working`]) when no higher-precedence
/// state (exited, alternate screen, permission, overlay, or question) is active
/// and the document does not carry a completed turn summary.
#[must_use]
pub fn derive_agent_state_with_status(
    doc: Option<&ConversationDocument>,
    process_life: AgentProcessLife,
    alternate_screen: bool,
    panel_status: AgentStatus,
) -> PanelAgentState {
    let base = derive_agent_state(doc, process_life, alternate_screen);
    let has_completed_summary = doc
        .and_then(|d| d.status.as_ref())
        .is_some_and(StatusLine::is_completed_summary);
    if base == PanelAgentState::WaitingForInput && !has_completed_summary && panel_status == AgentStatus::Working {
        PanelAgentState::Working
    } else {
        base
    }
}

/// Exact interrupt bytes to send when the user clicks Stop for `kind` in `state`.
#[must_use]
pub const fn interrupt_bytes_for_agent(kind: AgentKind, state: PanelAgentState) -> &'static [u8] {
    match state {
        PanelAgentState::Starting | PanelAgentState::Exited | PanelAgentState::AlternateScreen => b"",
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
    plan_message_submit(
        text,
        attachments,
        None,
        state,
        bracketed_paste_enabled,
        input_field,
        clearing_stopped_prompt,
    )
}

/// Like [`plan_panel_submit_with_input_field`] for an agent of a known `kind`.
///
/// A working agent takes the message when
/// [`AgentKind::accepts_message_while_working`] says so. A slash command waits:
/// Codex drops one that arrives during a turn, and others open a dialog.
///
/// # Errors
///
/// Returns [`ComposerError::CommandWhileWorking`] for a slash command to a
/// working agent, or any error of [`plan_panel_submit_with_input_field`].
pub fn plan_message_submit(
    text: &str,
    attachments: &[AssetRef],
    kind: Option<AgentKind>,
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> Result<TerminalWritePlan, ComposerError> {
    let prefix_digit = match state {
        PanelAgentState::Starting => return Err(ComposerError::AgentStarting),
        PanelAgentState::Exited => return Err(ComposerError::AgentExited),
        PanelAgentState::Working if !state.takes_message_while_working(kind) => return Err(ComposerError::AgentBusy),
        PanelAgentState::Working if attachments.is_empty() && is_slash_command(text) => {
            return Err(ComposerError::CommandWhileWorking);
        }
        PanelAgentState::Working => None,
        PanelAgentState::AlternateScreen => return Err(ComposerError::AlternateScreenActive),
        PanelAgentState::WaitingForInput => None,
        PanelAgentState::QuestionOpen(form) => match form {
            QuestionCardForm::Queued => None,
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
        QuestionCardForm::SingleSelect { .. }
        | QuestionCardForm::Review { .. }
        | QuestionCardForm::Queued
        | QuestionCardForm::Fallback => None,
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
        QuestionCardForm::SingleSelect { .. }
        | QuestionCardForm::Review { .. }
        | QuestionCardForm::Queued
        | QuestionCardForm::Fallback => None,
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
        QuestionCardForm::Queued | QuestionCardForm::Fallback => return None,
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

fn plan_answer_question_outcome(
    option: usize,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
) -> ComposerWriteOutcome {
    match state {
        PanelAgentState::QuestionOpen(form) => {
            plan_question_option_bytes(form, option).map_or(ComposerWriteOutcome::NoWrite, ComposerWriteOutcome::Write)
        }
        PanelAgentState::PermissionOpen(form) => plan_permission_option_bytes(form, active_prompt, option)
            .map_or(ComposerWriteOutcome::NoWrite, ComposerWriteOutcome::Write),
        PanelAgentState::WaitingForInput
        | PanelAgentState::Working
        | PanelAgentState::OverlayOpen
        | PanelAgentState::Starting
        | PanelAgentState::Exited
        | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
    }
}

fn plan_answer_permission_outcome(
    option: usize,
    state: PanelAgentState,
    active_prompt: Option<&PermissionPrompt>,
) -> ComposerWriteOutcome {
    match state {
        PanelAgentState::PermissionOpen(form) => plan_permission_option_bytes(form, active_prompt, option)
            .map_or(ComposerWriteOutcome::NoWrite, ComposerWriteOutcome::Write),
        PanelAgentState::WaitingForInput
        | PanelAgentState::Working
        | PanelAgentState::QuestionOpen(_)
        | PanelAgentState::OverlayOpen
        | PanelAgentState::Starting
        | PanelAgentState::Exited
        | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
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
/// live [`AgentInputField`], whether a Stop restored-prompt clear is in
/// progress, and the Horizon model-switch send gate.
#[expect(
    clippy::too_many_arguments,
    reason = "composer action gate needs action, kind, state, pending flag, prompt, paste mode, input field, and stop-clear flag"
)]
#[must_use]
pub fn plan_composer_action_with_gate(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    model_change_pending: bool,
    active_prompt: Option<&PermissionPrompt>,
    bracketed_paste_enabled: bool,
    input_field: &AgentInputField,
    clearing_stopped_prompt: bool,
) -> ComposerWriteOutcome {
    let gate = super::model_picker::ModelSwitchComposerGate::derive(state, model_change_pending);
    if !gate.allows_action_write(action, state) {
        return match action {
            ComposerAction::Submit { .. } | ComposerAction::SelectModel { .. } => {
                ComposerWriteOutcome::Refused(ComposerError::ModelSwitchInFlight)
            }
            ComposerAction::Interrupt
            | ComposerAction::ForwardKey(_)
            | ComposerAction::OpenQueuedQuestions
            | ComposerAction::AnswerQuestion { .. }
            | ComposerAction::AnswerPermission { .. }
            | ComposerAction::SubmitQuestion
            | ComposerAction::SkipQuestion
            | ComposerAction::SwitchQuestionTab { .. }
            | ComposerAction::OpenModelPicker
            | ComposerAction::SwitchToTerminal
            | ComposerAction::InsertNewline
            | ComposerAction::AttachImage(_)
            | ComposerAction::RemoveAttachment { .. }
            | ComposerAction::HistoryPrev
            | ComposerAction::HistoryNext => ComposerWriteOutcome::NoWrite,
        };
    }
    plan_composer_action_with_context(
        action,
        kind,
        state,
        active_prompt,
        bracketed_paste_enabled,
        input_field,
        clearing_stopped_prompt,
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
        ComposerAction::Submit { text, attachments } => match plan_message_submit(
            text,
            attachments,
            Some(kind),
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
        ComposerAction::OpenQueuedQuestions => {
            if kind == AgentKind::Codex
                && state == PanelAgentState::QuestionOpen(QuestionCardForm::Queued)
                && active_prompt.is_none()
                && !clearing_stopped_prompt
            {
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: OPEN_QUEUED_QUESTIONS.to_vec(),
                    follow_up: None,
                })
            } else {
                ComposerWriteOutcome::NoWrite
            }
        }
        ComposerAction::AnswerQuestion { option } => plan_answer_question_outcome(*option, state, active_prompt),
        ComposerAction::AnswerPermission { option } => plan_answer_permission_outcome(*option, state, active_prompt),
        ComposerAction::SubmitQuestion => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_submit_bytes(form) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Starting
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
            | PanelAgentState::Starting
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
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SelectModel { .. } => plan_select_model_outcome(state),
        ComposerAction::OpenModelPicker
        | ComposerAction::SwitchToTerminal
        | ComposerAction::InsertNewline
        | ComposerAction::AttachImage(_)
        | ComposerAction::RemoveAttachment { .. }
        | ComposerAction::HistoryPrev
        | ComposerAction::HistoryNext => ComposerWriteOutcome::NoWrite,
    }
}

fn plan_select_model_outcome(state: PanelAgentState) -> ComposerWriteOutcome {
    super::model_picker::model_switch_state_refusal(state, false)
        .and_then(super::model_picker::ModelSwitchRefusal::to_composer_error)
        .map_or(ComposerWriteOutcome::NoWrite, ComposerWriteOutcome::Refused)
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
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => {
                check_input_field_for_composer_send(state, input_field, clearing_stopped_prompt)
            }
            PanelAgentState::Starting => Err(ComposerError::AgentStarting),
            PanelAgentState::QuestionOpen(_) | PanelAgentState::Exited | PanelAgentState::AlternateScreen => Ok(()),
            PanelAgentState::PermissionOpen(form) => match form {
                PermissionPromptForm::Parsed { .. } => Err(ComposerError::PermissionRequiresChoice),
                PermissionPromptForm::Unknown => Err(ComposerError::UnknownPromptRequiresTerminal),
            },
            PanelAgentState::OverlayOpen => Err(ComposerError::OverlayRequiresTerminal),
        },
    }
}
