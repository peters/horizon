//! Single three-column composer key-handling table for every [`PanelAgentState`]
//! and [`ComposerKeyClass`].
//!
//! Each cell specifies:
//! 1. **Terminal write** ([`ComposerKeyWrite`]): whether bytes are written to the
//!    panel PTY, refused with an inline reason, or ignored.
//! 2. **Consume** (`bool`): whether the composer consumes the input event before
//!    it reaches the text field.
//! 3. **May change draft** (`bool`): whether the input is permitted to modify the
//!    composer draft text.
//!
//! Both [`super::composer::plan_forwarded_key`] and the UI composer key handler
//! derive their behavior from [`plan_composer_key_rule`], so write planning,
//! event consumption, and draft mutation cannot drift apart.

use horizon_conversation::{AgentKind, ForwardedKey, PermissionPromptForm, QuestionCardForm, QuestionFocus};

use super::composer::PanelAgentState;

/// Key or input class arriving at a focused composer (with IME inactive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComposerKeyClass {
    /// Plain `Enter` when the draft is non-empty (or the Send button).
    SubmitText,
    /// `Shift+Enter` when the draft is empty or whitespace-only.
    ShiftEnterEmpty,
    /// Active option key (`1`..`9` on a question card, or a prompt option's own
    /// key on a parsed permission prompt) when the draft is empty or
    /// whitespace-only.
    OptionKey,
    /// Plain `Esc` when the draft is empty or whitespace-only.
    Esc,
    /// Plain `Ctrl+C` (no text selection) when the draft is empty or
    /// whitespace-only.
    CtrlC,
    /// `Shift+Tab` when the draft is empty or whitespace-only.
    ShiftTab,
    /// Plain `Tab` when the draft is empty or whitespace-only.
    Tab,
    /// `ArrowLeft` or `ArrowRight` when the draft is empty or whitespace-only.
    ArrowLeftRight,
    /// Plain `Enter` when the draft is empty or whitespace-only.
    EnterEmpty,
    /// Plain `Space` when the draft is empty or whitespace-only.
    SpaceEmpty,
    /// `ArrowUp` or `ArrowDown` when the draft is empty or whitespace-only.
    ArrowUpDown,
    /// Whitespace-only text or paste when the draft is empty or whitespace-only.
    WhitespaceOnlyInput,
    /// Printable non-whitespace text, non-whitespace paste, Backspace/Delete,
    /// or editing an already non-empty draft.
    DraftEdit,
}

impl ComposerKeyClass {
    /// Every [`ComposerKeyClass`] variant in table order.
    pub const ALL: [Self; 13] = [
        Self::SubmitText,
        Self::ShiftEnterEmpty,
        Self::OptionKey,
        Self::Esc,
        Self::CtrlC,
        Self::ShiftTab,
        Self::Tab,
        Self::ArrowLeftRight,
        Self::EnterEmpty,
        Self::SpaceEmpty,
        Self::ArrowUpDown,
        Self::WhitespaceOnlyInput,
        Self::DraftEdit,
    ];

    /// Map a [`ForwardedKey`] to its [`ComposerKeyClass`].
    #[must_use]
    pub const fn from_forwarded(key: ForwardedKey) -> Self {
        match key {
            ForwardedKey::Esc => Self::Esc,
            ForwardedKey::CtrlC => Self::CtrlC,
            ForwardedKey::ShiftTab => Self::ShiftTab,
            ForwardedKey::Tab => Self::Tab,
            ForwardedKey::ArrowLeft | ForwardedKey::ArrowRight => Self::ArrowLeftRight,
            ForwardedKey::Enter => Self::EnterEmpty,
            ForwardedKey::Space => Self::SpaceEmpty,
            ForwardedKey::ArrowUp | ForwardedKey::ArrowDown => Self::ArrowUpDown,
        }
    }
}

/// Column 1 of the composer key table: whether the key writes to the panel PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComposerKeyWrite {
    /// Writes the planned bytes for this key or submission to the panel PTY.
    Write,
    /// Refuses the submission with [`PanelAgentState::send_blocked_error`] and
    /// writes nothing to the PTY.
    Refuse,
    /// Writes nothing to the PTY.
    NoWrite,
}

/// Complete three-column rule for one `(ComposerKeyClass, PanelAgentState)` cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComposerKeyRule {
    /// Column 1: terminal write outcome.
    pub terminal_write: ComposerKeyWrite,
    /// Column 2: whether the composer consumes the input event before `TextEdit`.
    pub consume: bool,
    /// Column 3: whether the input may change the draft text.
    pub may_change_draft: bool,
}

impl ComposerKeyRule {
    const fn new(terminal_write: ComposerKeyWrite, consume: bool, may_change_draft: bool) -> Self {
        Self {
            terminal_write,
            consume,
            may_change_draft,
        }
    }
}

/// Single exhaustive three-column table for every `(ComposerKeyClass, PanelAgentState)`.
///
/// Column 1 (`terminal_write`) matches the PTY write table.
/// Column 2 (`consume`) drives every event consumption decision in the composer widget.
/// Column 3 (`may_change_draft`) states whether the input may mutate the draft.
#[must_use]
pub const fn plan_composer_key_rule(key: ComposerKeyClass, state: PanelAgentState) -> ComposerKeyRule {
    match state {
        PanelAgentState::WaitingForInput => rule_waiting_for_input(key),
        PanelAgentState::Working => rule_working(key),
        PanelAgentState::PermissionOpen(form) => rule_permission_open(key, form),
        PanelAgentState::OverlayOpen => rule_overlay_open(key),
        PanelAgentState::QuestionOpen(form) => rule_question_open(key, form),
        PanelAgentState::Starting | PanelAgentState::Exited => rule_inactive(key),
        PanelAgentState::AlternateScreen => rule_alternate_screen(key),
    }
}

/// The rule for Enter on a draft, for an agent of a known kind. A working agent
/// that keeps a new message gets the rule of a waiting agent.
#[must_use]
pub const fn plan_composer_submit_rule(state: PanelAgentState, kind: Option<AgentKind>) -> ComposerKeyRule {
    if state.takes_message_while_working(kind) {
        return rule_waiting_for_input(ComposerKeyClass::SubmitText);
    }
    plan_composer_key_rule(ComposerKeyClass::SubmitText, state)
}

const fn rule_waiting_for_input(key: ComposerKeyClass) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Write, true, true),
        ComposerKeyClass::ShiftEnterEmpty => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, true),
        ComposerKeyClass::Esc | ComposerKeyClass::CtrlC | ComposerKeyClass::ShiftTab => {
            ComposerKeyRule::new(ComposerKeyWrite::Write, true, false)
        }
        ComposerKeyClass::OptionKey
        | ComposerKeyClass::Tab
        | ComposerKeyClass::SpaceEmpty
        | ComposerKeyClass::ArrowUpDown
        | ComposerKeyClass::WhitespaceOnlyInput
        | ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true),
        ComposerKeyClass::ArrowLeftRight | ComposerKeyClass::EnterEmpty => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, false)
        }
    }
}

const fn rule_working(key: ComposerKeyClass) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
        ComposerKeyClass::ShiftEnterEmpty => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, true),
        ComposerKeyClass::Esc | ComposerKeyClass::CtrlC | ComposerKeyClass::ShiftTab => {
            ComposerKeyRule::new(ComposerKeyWrite::Write, true, false)
        }
        ComposerKeyClass::OptionKey
        | ComposerKeyClass::Tab
        | ComposerKeyClass::SpaceEmpty
        | ComposerKeyClass::ArrowUpDown
        | ComposerKeyClass::WhitespaceOnlyInput
        | ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true),
        ComposerKeyClass::ArrowLeftRight | ComposerKeyClass::EnterEmpty => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, false)
        }
    }
}

const fn rule_permission_open(key: ComposerKeyClass, form: PermissionPromptForm) -> ComposerKeyRule {
    match form {
        PermissionPromptForm::Parsed { .. } => match key {
            ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
            ComposerKeyClass::OptionKey | ComposerKeyClass::Esc | ComposerKeyClass::CtrlC => {
                ComposerKeyRule::new(ComposerKeyWrite::Write, true, false)
            }
            ComposerKeyClass::ShiftEnterEmpty
            | ComposerKeyClass::ShiftTab
            | ComposerKeyClass::Tab
            | ComposerKeyClass::ArrowLeftRight
            | ComposerKeyClass::EnterEmpty
            | ComposerKeyClass::SpaceEmpty
            | ComposerKeyClass::ArrowUpDown
            | ComposerKeyClass::WhitespaceOnlyInput => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false),
            ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true),
        },
        PermissionPromptForm::Unknown => match key {
            ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
            ComposerKeyClass::Esc | ComposerKeyClass::CtrlC => {
                ComposerKeyRule::new(ComposerKeyWrite::Write, true, false)
            }
            ComposerKeyClass::ShiftEnterEmpty
            | ComposerKeyClass::ShiftTab
            | ComposerKeyClass::Tab
            | ComposerKeyClass::ArrowLeftRight
            | ComposerKeyClass::EnterEmpty
            | ComposerKeyClass::SpaceEmpty
            | ComposerKeyClass::ArrowUpDown
            | ComposerKeyClass::WhitespaceOnlyInput => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false),
            ComposerKeyClass::OptionKey | ComposerKeyClass::DraftEdit => {
                ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true)
            }
        },
    }
}

const fn rule_overlay_open(key: ComposerKeyClass) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
        ComposerKeyClass::Esc | ComposerKeyClass::CtrlC => ComposerKeyRule::new(ComposerKeyWrite::Write, true, false),
        ComposerKeyClass::ShiftEnterEmpty
        | ComposerKeyClass::ShiftTab
        | ComposerKeyClass::Tab
        | ComposerKeyClass::ArrowLeftRight
        | ComposerKeyClass::EnterEmpty
        | ComposerKeyClass::SpaceEmpty
        | ComposerKeyClass::ArrowUpDown
        | ComposerKeyClass::WhitespaceOnlyInput => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false),
        ComposerKeyClass::OptionKey | ComposerKeyClass::DraftEdit => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true)
        }
    }
}

const fn rule_question_open(key: ComposerKeyClass, form: QuestionCardForm) -> ComposerKeyRule {
    match form {
        QuestionCardForm::SingleSelect {
            tab_count, has_cursor, ..
        } => rule_structured_question(key, form.accepts_free_text(), tab_count, false, has_cursor),
        QuestionCardForm::MultiSelect {
            tab_count,
            has_cursor,
            focus,
            ..
        } => {
            // Space ticks the option under the cursor. On the other rows it is
            // text or a button press.
            let on_option = matches!(focus, QuestionFocus::Choice);
            let enter_submits = has_cursor || !on_option;
            rule_structured_question(key, form.accepts_free_text(), tab_count, on_option, enter_submits)
        }
        QuestionCardForm::Review {
            tab_count, has_cursor, ..
        } => rule_structured_question(key, false, tab_count, false, has_cursor),
        QuestionCardForm::Queued => rule_waiting_for_input(key),
        QuestionCardForm::Fallback => match key {
            ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
            ComposerKeyClass::Esc | ComposerKeyClass::CtrlC => {
                ComposerKeyRule::new(ComposerKeyWrite::Write, true, false)
            }
            ComposerKeyClass::ShiftEnterEmpty
            | ComposerKeyClass::ShiftTab
            | ComposerKeyClass::Tab
            | ComposerKeyClass::ArrowLeftRight
            | ComposerKeyClass::EnterEmpty
            | ComposerKeyClass::SpaceEmpty
            | ComposerKeyClass::ArrowUpDown
            | ComposerKeyClass::WhitespaceOnlyInput => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false),
            ComposerKeyClass::OptionKey | ComposerKeyClass::DraftEdit => {
                ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true)
            }
        },
    }
}

const fn rule_structured_question(
    key: ComposerKeyClass,
    accepts_free_text: bool,
    tab_count: usize,
    space_writes: bool,
    has_cursor: bool,
) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => {
            if accepts_free_text {
                ComposerKeyRule::new(ComposerKeyWrite::Write, true, true)
            } else {
                ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false)
            }
        }
        ComposerKeyClass::OptionKey
        | ComposerKeyClass::Esc
        | ComposerKeyClass::CtrlC
        | ComposerKeyClass::ShiftTab
        | ComposerKeyClass::ArrowUpDown => ComposerKeyRule::new(ComposerKeyWrite::Write, true, false),
        ComposerKeyClass::EnterEmpty => {
            let write = if has_cursor {
                ComposerKeyWrite::Write
            } else {
                ComposerKeyWrite::NoWrite
            };
            ComposerKeyRule::new(write, true, false)
        }
        ComposerKeyClass::Tab | ComposerKeyClass::ArrowLeftRight => {
            let write = if tab_count > 1 {
                ComposerKeyWrite::Write
            } else {
                ComposerKeyWrite::NoWrite
            };
            ComposerKeyRule::new(write, true, false)
        }
        ComposerKeyClass::SpaceEmpty => {
            let write = if space_writes {
                ComposerKeyWrite::Write
            } else {
                ComposerKeyWrite::NoWrite
            };
            ComposerKeyRule::new(write, true, false)
        }
        ComposerKeyClass::ShiftEnterEmpty | ComposerKeyClass::WhitespaceOnlyInput => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false)
        }
        ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true),
    }
}

const fn rule_inactive(key: ComposerKeyClass) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
        ComposerKeyClass::ShiftEnterEmpty
        | ComposerKeyClass::OptionKey
        | ComposerKeyClass::Esc
        | ComposerKeyClass::CtrlC
        | ComposerKeyClass::ShiftTab
        | ComposerKeyClass::Tab
        | ComposerKeyClass::ArrowLeftRight
        | ComposerKeyClass::EnterEmpty
        | ComposerKeyClass::SpaceEmpty
        | ComposerKeyClass::ArrowUpDown
        | ComposerKeyClass::WhitespaceOnlyInput
        | ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false),
    }
}

const fn rule_alternate_screen(key: ComposerKeyClass) -> ComposerKeyRule {
    match key {
        ComposerKeyClass::SubmitText => ComposerKeyRule::new(ComposerKeyWrite::Refuse, true, false),
        ComposerKeyClass::ShiftEnterEmpty => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, true),
        ComposerKeyClass::Esc | ComposerKeyClass::CtrlC | ComposerKeyClass::ShiftTab => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, true, false)
        }
        ComposerKeyClass::OptionKey
        | ComposerKeyClass::Tab
        | ComposerKeyClass::SpaceEmpty
        | ComposerKeyClass::ArrowUpDown
        | ComposerKeyClass::WhitespaceOnlyInput
        | ComposerKeyClass::DraftEdit => ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, true),
        ComposerKeyClass::ArrowLeftRight | ComposerKeyClass::EnterEmpty => {
            ComposerKeyRule::new(ComposerKeyWrite::NoWrite, false, false)
        }
    }
}
