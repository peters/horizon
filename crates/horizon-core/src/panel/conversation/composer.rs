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
    AgentKind, AgentState, AssetRef, BRACKETED_PASTE_END, BRACKETED_PASTE_START, BlockBody, ComposerAction,
    ComposerError, ConversationDocument, ForwardedKey, Question, QuestionCardForm, StatusLine, TerminalWritePlan,
    plan_submit_bytes,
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
            Self::QuestionOpen(_) => AgentState::Asking,
            Self::WaitingForInput | Self::Exited | Self::AlternateScreen => AgentState::Idle,
        }
    }

    /// Whether the underlying agent process is still running.
    #[must_use]
    pub const fn is_live(self) -> bool {
        match self {
            Self::Exited => false,
            Self::WaitingForInput | Self::Working | Self::QuestionOpen(_) | Self::AlternateScreen => true,
        }
    }

    /// Whether this state accepts a free-text prompt submission from the composer.
    #[must_use]
    pub const fn accepts_free_text(self) -> bool {
        match self {
            Self::WaitingForInput => true,
            Self::QuestionOpen(form) => form.accepts_free_text(),
            Self::Working | Self::Exited | Self::AlternateScreen => false,
        }
    }

    /// Whether a composer prompt submission is allowed in this state.
    #[must_use]
    pub const fn can_send(self) -> bool {
        self.accepts_free_text()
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
        }
    }

    /// Fallback status label used when the document carries no status line of its own.
    #[must_use]
    pub const fn status_label(self) -> Option<&'static str> {
        match self {
            Self::Exited => Some("This agent ended."),
            Self::QuestionOpen(_) => Some("Waiting for your answer"),
            Self::Working => Some("Working…"),
            Self::WaitingForInput | Self::AlternateScreen => None,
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

/// Derive the panel's [`PanelAgentState`] from its conversation document and
/// terminal lifecycle flags.
///
/// Precedence:
/// 1. Exited process -> [`PanelAgentState::Exited`]
/// 2. Alternate screen active -> [`PanelAgentState::AlternateScreen`]
/// 3. Trailing [`BlockBody::Question`] block -> [`PanelAgentState::QuestionOpen`]
/// 4. Active status line on the document -> [`PanelAgentState::Working`]
/// 5. Otherwise -> [`PanelAgentState::WaitingForInput`]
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
        PanelAgentState::Working | PanelAgentState::QuestionOpen(_) => match kind {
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
    };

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

fn strip_bracketed_paste(bytes: &[u8]) -> Vec<u8> {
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

/// Plan the terminal bytes for forwarding an empty-field control key in `state`.
#[must_use]
pub fn plan_forwarded_key(key: ForwardedKey, state: PanelAgentState) -> ComposerWriteOutcome {
    let allow = match state {
        PanelAgentState::Exited | PanelAgentState::AlternateScreen => false,
        PanelAgentState::WaitingForInput | PanelAgentState::Working => match key {
            ForwardedKey::Esc | ForwardedKey::CtrlC | ForwardedKey::ShiftTab => true,
            ForwardedKey::Tab
            | ForwardedKey::Enter
            | ForwardedKey::Space
            | ForwardedKey::ArrowUp
            | ForwardedKey::ArrowDown
            | ForwardedKey::ArrowLeft
            | ForwardedKey::ArrowRight => false,
        },
        PanelAgentState::QuestionOpen(form) => match form {
            QuestionCardForm::SingleSelect { tab_count, .. } | QuestionCardForm::Review { tab_count, .. } => {
                match key {
                    ForwardedKey::Esc
                    | ForwardedKey::CtrlC
                    | ForwardedKey::ShiftTab
                    | ForwardedKey::Enter
                    | ForwardedKey::ArrowUp
                    | ForwardedKey::ArrowDown => true,
                    ForwardedKey::Tab | ForwardedKey::ArrowLeft | ForwardedKey::ArrowRight => tab_count > 1,
                    ForwardedKey::Space => false,
                }
            }
            QuestionCardForm::MultiSelect { tab_count, .. } => match key {
                ForwardedKey::Esc
                | ForwardedKey::CtrlC
                | ForwardedKey::ShiftTab
                | ForwardedKey::Enter
                | ForwardedKey::Space
                | ForwardedKey::ArrowUp
                | ForwardedKey::ArrowDown => true,
                ForwardedKey::Tab | ForwardedKey::ArrowLeft | ForwardedKey::ArrowRight => tab_count > 1,
            },
            QuestionCardForm::Fallback => match key {
                ForwardedKey::Esc | ForwardedKey::CtrlC => true,
                ForwardedKey::ShiftTab
                | ForwardedKey::Tab
                | ForwardedKey::Enter
                | ForwardedKey::Space
                | ForwardedKey::ArrowUp
                | ForwardedKey::ArrowDown
                | ForwardedKey::ArrowLeft
                | ForwardedKey::ArrowRight => false,
            },
        },
    };
    if allow {
        ComposerWriteOutcome::Write(TerminalWritePlan {
            initial: key.terminal_bytes().to_vec(),
            follow_up: None,
        })
    } else {
        ComposerWriteOutcome::NoWrite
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
    match action {
        ComposerAction::Submit { text, attachments } => {
            match plan_panel_submit(text, attachments, state, bracketed_paste_enabled) {
                Ok(plan) => ComposerWriteOutcome::Write(plan),
                Err(err) => ComposerWriteOutcome::Refused(err),
            }
        }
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
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SubmitQuestion => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_submit_bytes(form) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::SkipQuestion => match state {
            PanelAgentState::QuestionOpen(form) => match plan_question_skip_bytes(form) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            },
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => ComposerWriteOutcome::NoWrite,
        },
        ComposerAction::InsertNewline
        | ComposerAction::AttachImage(_)
        | ComposerAction::RemoveAttachment { .. }
        | ComposerAction::HistoryPrev
        | ComposerAction::HistoryNext => ComposerWriteOutcome::NoWrite,
    }
}
