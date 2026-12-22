//! Keys for a multi-select question form, which depend on the row of the cursor.
//!
//! Enter toggles the option under the cursor. It sends the answer only on the
//! last row (`Submit` or `Next`). A digit, Tab and the arrows work only while
//! the cursor is on an option. On the free-text row a digit is text.
//!
//! The form reads each key of one write in turn, so the keys that move the
//! cursor and the key that acts go to the terminal together. No other write can
//! come between them.

use horizon_conversation::{ForwardedKey, QuestionCardForm, TerminalWritePlan};

use super::composer::PanelAgentState;

/// Rows below the last option: the free-text row and the row that sends.
const ROWS_BELOW_OPTIONS: usize = 2;

/// Rows from the cursor down to the row that sends a multi-select answer.
fn submit_steps(form: QuestionCardForm) -> Option<usize> {
    match form {
        QuestionCardForm::MultiSelect { submit_steps, .. } => submit_steps.map(usize::from),
        QuestionCardForm::SingleSelect { .. }
        | QuestionCardForm::Review { .. }
        | QuestionCardForm::Queued
        | QuestionCardForm::Fallback => None,
    }
}

/// `keys`, after the arrows that move the cursor from the last two rows of a
/// multi-select form to its last option.
pub(super) fn from_option_row(form: QuestionCardForm, keys: &[u8]) -> Vec<u8> {
    let steps = submit_steps(form).map_or(0, |steps| ROWS_BELOW_OPTIONS.saturating_sub(steps));
    let mut bytes = ForwardedKey::ArrowUp.terminal_bytes().repeat(steps);
    bytes.extend_from_slice(keys);
    bytes
}

/// Bytes that send a multi-select answer from the row of the cursor. A form
/// without a proved row gets Enter alone.
fn send_answer_bytes(form: QuestionCardForm) -> Vec<u8> {
    let mut bytes = ForwardedKey::ArrowDown
        .terminal_bytes()
        .repeat(submit_steps(form).unwrap_or(0));
    bytes.extend_from_slice(ForwardedKey::Enter.terminal_bytes());
    bytes
}

/// Plan the terminal bytes for clicking **Submit** on a multi-select question card.
#[must_use]
pub fn plan_question_submit_bytes(form: QuestionCardForm) -> Option<TerminalWritePlan> {
    matches!(form, QuestionCardForm::MultiSelect { .. }).then(|| TerminalWritePlan {
        initial: send_answer_bytes(form),
        follow_up: None,
    })
}

/// Bytes for `key` from the empty text field. On a multi-select card, Enter
/// sends the answer as **Submit** does, and the tab keys work from each row.
pub(super) fn forwarded_key_bytes(key: ForwardedKey, state: PanelAgentState) -> Vec<u8> {
    match (key, state) {
        (ForwardedKey::Enter, PanelAgentState::QuestionOpen(form @ QuestionCardForm::MultiSelect { .. })) => {
            send_answer_bytes(form)
        }
        (
            ForwardedKey::Tab | ForwardedKey::ArrowLeft | ForwardedKey::ArrowRight,
            PanelAgentState::QuestionOpen(form),
        ) => from_option_row(form, key.terminal_bytes()),
        _ => key.terminal_bytes().to_vec(),
    }
}
