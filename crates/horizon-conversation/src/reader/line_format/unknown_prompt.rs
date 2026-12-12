//! Body end for the Codex question form, which shows in the fallback card.

use crate::model::{PermissionPrompt, PermissionPromptKind};

const SUBMIT_HINTS: [&str; 2] = ["enter to submit answer", "enter to submit all"];

/// The fallback card shows the lines of a Codex question form, so the body
/// ends above the header of that form and the lines are not agent text too.
/// The cut needs proof: the header `Question <n>/<m> (<k> unanswered)` below
/// the last message marker, and a submit hint in the last lines of the
/// prompt, below the last blank line. A prompt that the reader only guesses keeps its
/// lines in the body, because the guess can be text of the reply.
pub(super) fn body_end_above_question_form(
    plain_slice: &[String],
    body_end: usize,
    trailing_permission: Option<&(usize, PermissionPrompt)>,
) -> usize {
    let Some((prompt_start, _)) =
        trailing_permission.filter(|(_, prompt)| prompt.kind == PermissionPromptKind::Unknown)
    else {
        return body_end;
    };
    // The form is below the last marker of a message, so an older header in
    // an earlier message is not a proof for the prompt at the end.
    let Some(header_idx) = (0..body_end.min(plain_slice.len()))
        .rev()
        .take_while(|&i| !is_message_marker(&plain_slice[i]))
        .find(|&i| is_question_header(&plain_slice[i]))
    else {
        return body_end;
    };
    // The key hints are the last lines of the form, with no blank line
    // between them and the end.
    let Some(last_text) = plain_slice.iter().rposition(|line| !line.trim().is_empty()) else {
        return body_end;
    };
    let footer_start = plain_slice[..last_text]
        .iter()
        .rposition(|line| line.trim().is_empty())
        .map_or(0, |blank| blank + 1);
    let hint_start = footer_start.max(header_idx + 1).max(*prompt_start);
    let has_submit_hint = plain_slice
        .iter()
        .skip(hint_start)
        .any(|line| SUBMIT_HINTS.iter().any(|hint| line.contains(hint)));
    if !has_submit_hint {
        return body_end;
    }
    plain_slice[..header_idx]
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(body_end, |i| i + 1)
}

/// A person or agent marker at the start of the line. The selected option
/// of the form has the same sign, but it is indented.
fn is_message_marker(line: &str) -> bool {
    line.starts_with("\u{203a} ") || line.starts_with("\u{2022} ")
}

/// `Question <n>/<m> (<k> unanswered)`, alone on its line.
fn is_question_header(line: &str) -> bool {
    let Some(rest) = line.trim().strip_prefix("Question ") else {
        return false;
    };
    let Some((position, rest)) = rest.split_once(" (") else {
        return false;
    };
    let Some((index, total)) = position.split_once('/') else {
        return false;
    };
    let Some(unanswered) = rest.strip_suffix(" unanswered)") else {
        return false;
    };
    [index, total, unanswered].iter().all(|number| is_number(number))
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::is_question_header;

    #[test]
    fn header_needs_the_exact_form() {
        assert!(is_question_header("  Question 1/1 (1 unanswered)"));
        assert!(is_question_header("Question 2/12 (0 unanswered)"));
        assert!(!is_question_header("  Question 1/1 (1 unanswered) follows."));
        assert!(!is_question_header("  Question 1 (1 unanswered)"));
        assert!(!is_question_header("  Question a/b (c unanswered)"));
        assert!(!is_question_header("• Question 1/1 (1 unanswered)"));
    }
}
