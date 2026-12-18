//! The digit that answers the open question form of Codex for an away device (CONV-128).
//!
//! The home sends an open form that it reads completely as a question card with the listed choices.
//! An away device shows that card and asks the home to choose one. The card on the device can be old:
//! Codex opens the next question by itself after an answer, and a digit then answers that question.
//! The home therefore reads the live terminal at the moment of the request and writes the digit only
//! when the open form has the digest of the card that the device shows. On a difference it writes
//! nothing, and the next document shows the live question.

use horizon_conversation::{AgentKind, BlockBody, Question, QuestionCardForm};
use horizon_sync_protocol::{AnswerOpenQuestion, ClientInput, InputOutcome};
use sha2::{Digest as _, Sha256};

use super::waiting_questions::MAX_AGE_MS;
use crate::panel::conversation::composer::plan_question_option_bytes;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::agent_kind_from_sync_panel;

const DIGEST_DOMAIN: &[u8] = b"horizon-open-question-v1\0";

/// Write the digit of `answer.option` when `panel` is a Codex panel whose live terminal ends with
/// the open form that `answer.digest` names.
pub(super) fn answer(
    input: &ClientInput,
    now_ms: u64,
    busy: bool,
    answer: &AnswerOpenQuestion,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
) -> InputOutcome {
    if input.created_at_ms == 0 || !matches!(now_ms.checked_sub(input.created_at_ms), Some(age) if age <= MAX_AGE_MS) {
        return InputOutcome::Expired;
    }
    let (Some(panel), Some(terminal)) = (panel, terminal) else {
        return InputOutcome::TargetMissing;
    };
    if busy || agent_kind_from_sync_panel(panel.summary.kind) != Some(AgentKind::Codex) {
        return InputOutcome::Refused;
    }
    let Some(plan) = live_plan(terminal, answer) else {
        return InputOutcome::PromptStale;
    };
    if terminal.write_input(&plan) {
        InputOutcome::Delivered
    } else {
        InputOutcome::TargetMissing
    }
}

/// The bytes for the choice when the form that ends the conversation in the live terminal, read
/// now, is the form of the request.
fn live_plan(terminal: &crate::SyncTerminalHandle, answer: &AnswerOpenQuestion) -> Option<Vec<u8>> {
    let mut tracker = crate::ConversationScrollTracker::default();
    let snapshot = terminal.extract_conversation_snapshot(&mut tracker);
    if snapshot.is_alternate_screen() {
        return None;
    }
    let lines = snapshot.into_terminal_lines();
    let document = horizon_conversation::document::build(AgentKind::Codex, &lines, None);
    let BlockBody::Question(question) = &document.blocks.last()?.body else {
        return None;
    };
    let form = QuestionCardForm::from_question(question);
    // Only the open form of Codex is a single choice list with a selection and no typed answer.
    // The card of a question that still waits in the queue has no choice to write.
    if document.permission_prompt.is_some()
        || !matches!(
            form,
            QuestionCardForm::SingleSelect {
                free_text_option: None,
                tab_count: 0,
                has_cursor: true,
                ..
            }
        )
        || open_question_digest(question)[..] != answer.digest[..]
    {
        return None;
    }
    let option = usize::try_from(answer.option).ok()?.checked_sub(1)?;
    let plan = plan_question_option_bytes(form, option)?;
    plan.follow_up.is_none().then_some(plan.initial)
}

/// The digest that an away device sends for the question card that it shows. The protocol file
/// gives the encoding.
pub(super) fn open_question_digest(question: &Question) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(DIGEST_DOMAIN);
    let mut field = |text: &str| {
        // A document bounds each text far below `u32::MAX` bytes.
        hasher.update(u32::try_from(text.len()).unwrap_or(u32::MAX).to_be_bytes());
        hasher.update(text.as_bytes());
    };
    field(&question.title);
    field(question.prompt.as_deref().unwrap_or_default());
    for option in &question.options {
        field(&option.label);
    }
    hasher.finalize().into()
}

#[cfg(test)]
mod tests;
