//! Reply to a plain-text agent question (`SYNC-239`).
//!
//! A device names the question that the person read by its `question_id`. The home reads the live terminal directly
//! before it types and checks that the agent waits for input, no prompt is open, and the live document yields the
//! same question identifier. Otherwise nothing is typed and the outcome is [`InputOutcome::PromptStale`].
//!
//! Once checked, the reply travels the same paste-and-Enter path as a submitted message (`SYNC-183`), with one extra
//! space at the end of an unfolded paste whose last word starts with `@`, `/`, `$`, or `#` so the cursor does not
//! hold open an agent completion list.

use std::time::Instant;

use horizon_conversation::composer::{BRACKETED_PASTE_END, BRACKETED_PASTE_START};
use horizon_conversation::derive_lane_summary;
use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome};

use super::text_submit::{self, SubmitPurpose, last_word_opens_list};
use super::{HeldPanelInputs, PanelInputEvaluation};
use crate::agent_work::sync_why::plain_question_id;
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::sync::{SyncActivePrompt, SyncPanelRegistration};
use crate::{PanelAgentState, SYNC_PROMPT_LABEL_INPUT};

pub(super) const QUESTION_STALE: &str = "the agent went on or asks something else; nothing was typed";

/// Answer the plain-text question named by `input`, or return `None` when `input` is not a `QuestionReply`.
pub(super) fn evaluate(
    input: &ClientInput,
    basic: InputOutcome,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> Option<PanelInputEvaluation> {
    let Some(ClientInputPayload::QuestionReply(reply)) = &input.payload else {
        return None;
    };
    if basic != InputOutcome::Delivered {
        return Some(PanelInputEvaluation::bare(basic));
    }
    let purpose = SubmitPurpose::QuestionReply {
        question_id: &reply.question_id,
        text: &reply.text,
    };
    Some(text_submit::type_submitted(input, purpose, panel, now_ms, held, now))
}

/// Whether `screen` and `prompt` show an idle agent with no active prompt and the expected plain-text question.
pub(super) fn screen_matches_question(
    screen: &LiveAgentScreen,
    prompt: Option<&SyncActivePrompt>,
    expected_id: &str,
) -> bool {
    if screen.state != PanelAgentState::WaitingForInput {
        return false;
    }
    if prompt.is_some_and(|active| active.label != SYNC_PROMPT_LABEL_INPUT) {
        return false;
    }
    let Some(document) = screen.document.as_ref() else {
        return false;
    };
    let Some(lane) = derive_lane_summary(document) else {
        return false;
    };
    let Some(question) = lane.question.as_deref() else {
        return false;
    };
    plain_question_id(&lane.slug, question) == expected_id
}

/// Wrap `text` in a bracketed paste for a question reply. Adds one trailing space when the paste stays unfolded and
/// its last word starts with `@`, `/`, `$`, or `#` so the agent does not keep a completion list open at Enter.
pub(super) fn build_reply_paste(
    text: &str,
    max_unfolded_chars: usize,
    max_unfolded_line_breaks: usize,
) -> Option<(Vec<u8>, String)> {
    if text.trim().is_empty() || text.contains('\x1b') {
        return None;
    }
    let add_space = last_word_opens_list(text.trim())
        && !text.ends_with(char::is_whitespace)
        && text.chars().count() <= max_unfolded_chars
        && text.matches('\n').count() <= max_unfolded_line_breaks;
    let mut paste_text = String::with_capacity(text.len() + usize::from(add_space));
    paste_text.push_str(text);
    if add_space {
        paste_text.push(' ');
    }
    let mut bytes = Vec::with_capacity(BRACKETED_PASTE_START.len() + paste_text.len() + BRACKETED_PASTE_END.len());
    bytes.extend_from_slice(BRACKETED_PASTE_START);
    bytes.extend_from_slice(paste_text.as_bytes());
    bytes.extend_from_slice(BRACKETED_PASTE_END);
    Some((bytes, paste_text))
}
