//! Visible guidance, refusal, hint, and placeholder planning for the
//! conversation composer across every [`PanelAgentState`].

use horizon_conversation::{AgentKind, PermissionPromptForm, QuestionCardForm};

use super::composer::PanelAgentState;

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

/// Outcome of the user's most recent send or composer action attempt in the
/// current `(agent_state, draft)` context.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComposerLastSendResult {
    /// No refusal is active (initial state, after a successful send, after a
    /// draft change, or after a panel state transition).
    #[default]
    None,
    /// The user attempted to send (Enter or the Send button) and the send was
    /// refused in the current state. Never shown when the draft is empty.
    RefusedSend,
    /// An explicit non-send composer action (attachment limit/size, draft
    /// length overflow, or model switch) was refused.
    RefusedAction,
}

/// Complete set of visible guidance and status messages across the active card,
/// inline refusal slot, action-row hint, and input placeholder for one state.
///
/// Produced by [`plan_composer_messages`] so no two visible strings repeat each
/// other. At most one guidance or refusal message is visible at once, but a
/// question card keeps its key help beside a refused action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ComposerVisibleMessages {
    /// Guidance or warning line rendered inside the active permission or question card.
    pub card_notice: Option<(&'static str, CardNoticeTone)>,
    /// Whether the red inline refusal/error line in the composer is shown.
    /// When `true`, it replaces the action-row hint, and the card notice unless
    /// a question card shows its key help beside a refused action.
    pub show_inline_refusal: bool,
    /// Guidance for the action row. A busy editor can show it just above the buttons.
    pub action_row_hint: Option<&'static str>,
    /// Input field placeholder (visible only when the draft is empty).
    pub placeholder: &'static str,
}

/// Decide every visible guidance, refusal, hint, and placeholder string for
/// `(state, kind, has_non_whitespace_draft, last_send_result)` in one exhaustive match.
///
/// Invariants:
/// - At most one of `card_notice`, `show_inline_refusal`, and `action_row_hint`
///   is active in any state, with one exception: an open question keeps its
///   `card_notice` beside a [`ComposerLastSendResult::RefusedAction`]. The card
///   then has the same height before and after the refusal of an answer.
/// - With [`ComposerLastSendResult::None`], `show_inline_refusal` is `false`
///   in every state.
/// - With [`ComposerLastSendResult::RefusedSend`], `show_inline_refusal` is
///   `true` only when `has_non_whitespace_draft` is `true` and `state` is
///   neither [`PanelAgentState::Starting`] nor [`PanelAgentState::Exited`];
///   with an empty field there is never a send refusal in any state.
/// - When `show_inline_refusal` is `true`, the inline refusal replaces
///   `action_row_hint` and, outside that exception, `card_notice`.
/// - When a permission or question card is open with non-whitespace draft text
///   and no active refusal, the single notice lives on the card next to the
///   option keys it explains, and the composer action row shows no duplicate.
#[must_use]
pub const fn plan_composer_messages(
    state: PanelAgentState,
    kind: Option<AgentKind>,
    has_non_whitespace_draft: bool,
    last_send_result: ComposerLastSendResult,
) -> ComposerVisibleMessages {
    let placeholder = state.composer_placeholder(kind);
    let show_inline_refusal = match last_send_result {
        ComposerLastSendResult::None => false,
        ComposerLastSendResult::RefusedSend => {
            has_non_whitespace_draft && !matches!(state, PanelAgentState::Starting | PanelAgentState::Exited)
        }
        ComposerLastSendResult::RefusedAction => !matches!(state, PanelAgentState::Starting | PanelAgentState::Exited),
    };
    if show_inline_refusal {
        let card_notice = match (state, last_send_result) {
            (PanelAgentState::QuestionOpen(form), ComposerLastSendResult::RefusedAction) => {
                question_card_messages(form, has_non_whitespace_draft).0
            }
            _ => None,
        };
        return ComposerVisibleMessages {
            card_notice,
            show_inline_refusal: true,
            action_row_hint: None,
            placeholder,
        };
    }

    let (card_notice, action_row_hint) = match state {
        PanelAgentState::WaitingForInput => (None, Some(SEND_HINT)),
        PanelAgentState::Working if has_non_whitespace_draft && state.takes_message_while_working(kind) => {
            (None, Some("Agent is working · Enter sends"))
        }
        PanelAgentState::Working if has_non_whitespace_draft => (None, Some("Not queued · Support unknown")),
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
        PanelAgentState::Starting | PanelAgentState::Exited => (None, None),
        PanelAgentState::AlternateScreen => (None, Some("Open Terminal view to interact")),
    };

    ComposerVisibleMessages {
        card_notice,
        show_inline_refusal: false,
        action_row_hint,
        placeholder,
    }
}

const SEND_HINT: &str = "Enter sends · Shift+Enter for a new line";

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
        QuestionCardForm::Queued => (None, Some(SEND_HINT)),
        QuestionCardForm::Fallback => (None, Some("Open Terminal view to respond · Esc cancels")),
    }
}
