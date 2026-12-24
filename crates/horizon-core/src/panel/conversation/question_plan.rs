//! Terminal keys that answer an open question card, for each agent.
//!
//! The same key means something else on each row of the terminal form
//! ([`QuestionFocus`]) and for each agent. A plan therefore names the row that
//! must have the cursor before an Enter goes out, and the Enter waits until the
//! terminal shows that row. Without that proof there is no Enter: a wrong
//! answer is worse than a card that stays open.

use std::time::Duration;

use horizon_conversation::{
    AgentKind, ComposerAction, ComposerError, DelayedWrite, ForwardedKey, PROMPT_SUBMIT_ENTER_DELAY, QuestionCardForm,
    QuestionFocus, SUBMIT_ENTER_BYTES, TerminalWritePlan,
};

use super::composer::{ComposerWriteOutcome, PanelAgentState};
use super::write_machine::{CheckedWriteStep, ExpectedPanelStates};

/// Time for the terminal to paint the row that a key moved to. The Enter waits
/// longer when the row does not show yet.
const ROW_MOVE_DELAY: Duration = Duration::from_millis(60);

const TAB: &[u8] = b"\t";

/// Keys that move the cursor from the own-answer row to the option above it.
/// On that row a digit or a side arrow is part of the typed answer.
fn leave_own_answer(form: QuestionCardForm) -> Vec<u8> {
    match form.focus() {
        QuestionFocus::OwnAnswer => ForwardedKey::ArrowUp.terminal_bytes().to_vec(),
        QuestionFocus::Choice | QuestionFocus::Submit => Vec::new(),
    }
}

/// Plan the terminal bytes for selecting or toggling zero-based `option` on an
/// active [`QuestionCardForm`].
#[must_use]
pub fn plan_question_option_bytes(form: QuestionCardForm, option: usize) -> Option<TerminalWritePlan> {
    let digit = form.option_digit(option)?;
    let mut initial = leave_own_answer(form);
    initial.push(digit);
    Some(TerminalWritePlan {
        initial,
        follow_up: None,
    })
}

/// Why **Submit** of `form` sends no key, or `None` when it can go out.
///
/// agy takes Enter without a tick as an empty answer. Claude Code shows its
/// review page first, which says that the question has no answer.
#[must_use]
pub const fn question_submit_refusal(kind: AgentKind, form: QuestionCardForm) -> Option<ComposerError> {
    match (kind, form) {
        (AgentKind::Agy, QuestionCardForm::MultiSelect { is_answered: false, .. }) => {
            Some(ComposerError::QuestionHasNoAnswer)
        }
        _ => None,
    }
}

/// Why **Skip** of `form` sends no key, or `None` when it can go out.
///
/// The key that goes to the next page keeps the ticks as the answer, in agy
/// and in Claude Code. Escape leaves the whole form without an answer.
#[must_use]
pub const fn question_skip_refusal(kind: AgentKind, form: QuestionCardForm) -> Option<ComposerError> {
    match form {
        QuestionCardForm::MultiSelect { is_answered: true, .. } if skip_goes_on(kind, form) => {
            Some(ComposerError::QuestionHasAnswer)
        }
        _ => None,
    }
}

/// Whether **Skip** goes to the next page of the form. Otherwise it is Escape.
const fn skip_goes_on(kind: AgentKind, form: QuestionCardForm) -> bool {
    let QuestionCardForm::MultiSelect {
        tab_count, active_tab, ..
    } = form
    else {
        return false;
    };
    match (kind, active_tab) {
        (AgentKind::Claude, _) => tab_count > 1,
        (AgentKind::Agy, Some(tab)) => tab + 1 < tab_count,
        _ => false,
    }
}

/// Plan the terminal bytes for **Submit** on a multi-select question card.
///
/// Claude Code: Enter on an option ticks it, so Tab goes to the `Submit` row
/// first. In a form with several questions, Tab on an option row goes to the
/// next question, or to the review page after the last one. agy: Enter on an
/// option row submits.
#[must_use]
pub fn plan_question_submit_bytes(kind: AgentKind, form: QuestionCardForm) -> ComposerWriteOutcome {
    let QuestionCardForm::MultiSelect { tab_count, .. } = form else {
        return ComposerWriteOutcome::NoWrite;
    };
    if let Some(reason) = question_submit_refusal(kind, form) {
        return ComposerWriteOutcome::Refused(reason);
    }
    let focus = form.focus();
    match kind {
        AgentKind::Claude => match focus {
            QuestionFocus::Submit => write_now(SUBMIT_ENTER_BYTES),
            QuestionFocus::Choice if tab_count > 1 => write_now(TAB),
            QuestionFocus::Choice | QuestionFocus::OwnAnswer => write_then_enter(TAB),
        },
        AgentKind::Agy => match focus {
            QuestionFocus::OwnAnswer => write_then_enter(ForwardedKey::ArrowUp.terminal_bytes()),
            QuestionFocus::Choice | QuestionFocus::Submit => write_now(SUBMIT_ENTER_BYTES),
        },
        AgentKind::Codex | AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => {
            ComposerWriteOutcome::Refused(ComposerError::UnknownPromptRequiresTerminal)
        }
    }
}

/// Plan the terminal bytes for **Skip** on a multi-select question card: the
/// next question of the form, or Escape when there is no next question.
#[must_use]
pub fn plan_question_skip_bytes(kind: AgentKind, form: QuestionCardForm) -> ComposerWriteOutcome {
    if !matches!(form, QuestionCardForm::MultiSelect { .. }) {
        return ComposerWriteOutcome::NoWrite;
    }
    if let Some(reason) = question_skip_refusal(kind, form) {
        return ComposerWriteOutcome::Refused(reason);
    }
    if !skip_goes_on(kind, form) {
        return write_now(ForwardedKey::Esc.terminal_bytes());
    }
    match kind {
        AgentKind::Claude => plan_question_submit_bytes(kind, form),
        _ => write_now(ForwardedKey::ArrowRight.terminal_bytes()),
    }
}

/// Whether `action` sends keys to the question that is open in `state`. Keys of
/// an earlier answer that are still on their way must arrive first.
#[must_use]
pub const fn answers_question(action: &ComposerAction, state: PanelAgentState) -> bool {
    matches!(state, PanelAgentState::QuestionOpen(_))
        && match action {
            ComposerAction::AnswerQuestion { .. }
            | ComposerAction::SubmitQuestion
            | ComposerAction::SkipQuestion
            | ComposerAction::SwitchQuestionTab { .. } => true,
            ComposerAction::ForwardKey(key) => !matches!(key, ForwardedKey::Esc | ForwardedKey::CtrlC),
            _ => false,
        }
}

/// Whether `action` sends keys to the question or the permission that is open in
/// `state`. After an answer such an action waits for the next painted card.
#[must_use]
pub const fn answers_card(action: &ComposerAction, state: PanelAgentState) -> bool {
    match state {
        PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => false,
        PanelAgentState::QuestionOpen(_) => {
            matches!(action, ComposerAction::Submit { .. }) || answers_question(action, state)
        }
        PanelAgentState::PermissionOpen(_) => match action {
            ComposerAction::AnswerPermission { .. } | ComposerAction::AnswerQuestion { .. } => true,
            ComposerAction::ForwardKey(key) => !matches!(key, ForwardedKey::Esc | ForwardedKey::CtrlC),
            _ => false,
        },
        _ => false,
    }
}

/// Whether the agent leaves the card that is open in `state` when it takes the
/// keys of `action`. A tick, an arrow and a change of tab stay on the form.
#[must_use]
pub const fn completes_card(action: &ComposerAction, state: PanelAgentState) -> bool {
    let ticks = matches!(
        state,
        PanelAgentState::QuestionOpen(QuestionCardForm::MultiSelect { .. })
    );
    answers_card(action, state)
        && match action {
            ComposerAction::AnswerQuestion { .. } | ComposerAction::ForwardKey(ForwardedKey::Space) => !ticks,
            ComposerAction::ForwardKey(key) => matches!(key, ForwardedKey::Enter),
            ComposerAction::SwitchQuestionTab { .. } => false,
            _ => true,
        }
}

/// Checked steps for the delayed `write` of `action`, planned in `state` for an
/// agent of `kind`.
#[must_use]
pub fn follow_up_steps(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    write: DelayedWrite,
) -> Vec<CheckedWriteStep> {
    // Codex chooses the option under the cursor with Enter, so the cursor must
    // be on the person's own answer.
    if let (AgentKind::Codex, PanelAgentState::QuestionOpen(form @ QuestionCardForm::SingleSelect { .. })) =
        (kind, state)
    {
        let row = QuestionFocus::OwnAnswer;
        return vec![step(write, ExpectedPanelStates::QuestionRow { form, row })];
    }
    let PanelAgentState::QuestionOpen(form @ QuestionCardForm::MultiSelect { .. }) = state else {
        return vec![step(write, ExpectedPanelStates::for_message_enter(state, kind))];
    };
    let row = match kind {
        AgentKind::Claude => QuestionFocus::Submit,
        AgentKind::Agy
        | AgentKind::Codex
        | AgentKind::OpenCode
        | AgentKind::KiloCode
        | AgentKind::Pi
        | AgentKind::Grok => QuestionFocus::Choice,
    };
    let enter_on_row = ExpectedPanelStates::QuestionRow { form, row };
    match (action, kind) {
        // Enter on the typed answer only ticks it. Go to the Submit row first.
        (ComposerAction::Submit { .. }, AgentKind::Claude) => vec![
            CheckedWriteStep {
                delay: write.delay,
                bytes: TAB.to_vec(),
                expected_states: ExpectedPanelStates::for_submit_enter(state),
            },
            CheckedWriteStep {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: write.bytes,
                expected_states: enter_on_row,
            },
        ],
        (ComposerAction::Submit { .. }, _) => vec![step(write, ExpectedPanelStates::for_submit_enter(state))],
        _ => vec![step(write, enter_on_row)],
    }
}

fn step(write: DelayedWrite, expected_states: ExpectedPanelStates) -> CheckedWriteStep {
    CheckedWriteStep {
        delay: write.delay,
        bytes: write.bytes,
        expected_states,
    }
}

fn write_now(bytes: &[u8]) -> ComposerWriteOutcome {
    ComposerWriteOutcome::Write(TerminalWritePlan {
        initial: bytes.to_vec(),
        follow_up: None,
    })
}

fn write_then_enter(bytes: &[u8]) -> ComposerWriteOutcome {
    ComposerWriteOutcome::Write(TerminalWritePlan {
        initial: bytes.to_vec(),
        follow_up: Some(DelayedWrite {
            delay: ROW_MOVE_DELAY,
            bytes: SUBMIT_ENTER_BYTES.to_vec(),
        }),
    })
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
    let mut initial = leave_own_answer(form);
    initial.reserve(step_bytes.len() * steps);
    for _ in 0..steps {
        initial.extend_from_slice(step_bytes);
    }
    Some(TerminalWritePlan {
        initial,
        follow_up: None,
    })
}
