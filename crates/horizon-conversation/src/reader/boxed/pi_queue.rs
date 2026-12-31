//! Read and strip the pending steering and follow-up queue rows that Pi 1.x
//! renders directly above its ruled composer box.

use crate::model::{AgentKind, DocumentLimits};
use crate::reader::agent_common::{full_row_band_bg, pi_composer_span};
use crate::reader::common::{pending_preview, trim_spaces};
use crate::reader::input::TerminalLine;

const PI_STEERING_PREFIX: &str = " Steering: ";
const PI_FOLLOW_UP_PREFIX: &str = " Follow-up: ";
const PI_DEQUEUE_PREFIX: &str = " ↳ ";

/// Extract Pi's trailing terminal-queued message rows above a live Pi composer,
/// returning `(trimmed_body_end, queued_previews)` when present.
#[must_use]
pub(super) fn extract_pi_queued_tail(
    kind: AgentKind,
    terminal_slice: &[TerminalLine],
    plain_slice: &[String],
    body_end: usize,
) -> Option<(usize, Vec<String>)> {
    if kind != AgentKind::Pi || body_end == 0 || pi_composer_span(terminal_slice, plain_slice).is_none() {
        return None;
    }
    let cut = trim_blank_end(plain_slice, body_end);
    if cut < 2 {
        return None;
    }
    let hint_idx = cut - 1;
    if full_row_band_bg(&terminal_slice[hint_idx]).is_some() || !is_pi_dequeue_hint(&plain_slice[hint_idx]) {
        return None;
    }

    let mut entries = Vec::new();
    let mut start = hint_idx;
    while start > 0 {
        let row_idx = start - 1;
        if full_row_band_bg(&terminal_slice[row_idx]).is_some() {
            break;
        }
        let Some(body) = parse_pi_queued_row(&plain_slice[row_idx]) else {
            break;
        };
        entries.push(pending_preview(body, false));
        start = row_idx;
    }
    if entries.is_empty() || (start > 0 && !plain_slice[start - 1].is_empty()) {
        return None;
    }
    entries.reverse();
    entries.truncate(DocumentLimits::MAX_QUEUED_PREVIEWS);
    Some((trim_blank_end(plain_slice, start), entries))
}

fn is_pi_dequeue_hint(row: &str) -> bool {
    let Some(rest) = row.strip_prefix(PI_DEQUEUE_PREFIX) else {
        return false;
    };
    let trimmed = trim_spaces(rest);
    !trimmed.is_empty() && (trimmed.contains("to edit") || trimmed.ends_with('…') || trimmed.ends_with("..."))
}

fn parse_pi_queued_row(row: &str) -> Option<&str> {
    let rest = row
        .strip_prefix(PI_STEERING_PREFIX)
        .or_else(|| row.strip_prefix(PI_FOLLOW_UP_PREFIX))?;
    let trimmed = trim_spaces(rest);
    (!trimmed.is_empty()).then_some(trimmed)
}

fn trim_blank_end(lines: &[String], mut end: usize) -> usize {
    while end > 0 && lines[end - 1].is_empty() {
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::input::TerminalLines;
    use crate::reader::read;

    #[test]
    fn pi_pending_steering_and_follow_up_rows_populate_queued_previews_without_leaking_into_reply() {
        let raw = concat!(
            "\x1b[48;2;52;53;65m First prompt                                   \x1b[0m\n",
            "\x1b[48;2;52;53;65m                                                \x1b[0m\n",
            "Working through the first task.\n",
            "\n",
            "⠋ Working...\n",
            "\n",
            "\x1b[2m Steering: Check the edge cases too\x1b[0m\n",
            "\x1b[2m Follow-up: Run the regression tests afterwards\x1b[0m\n",
            "\x1b[2m ↳ alt+up to edit all queued messages\x1b[0m\n",
            "────────────────────────────────────────────────\n",
            " \n",
            "────────────────────────────────────────────────\n",
            "~/work/demo (main)\n",
            "0.0%/200k (auto)           (demo) pi-reasoner • medium\n",
        );
        let input = TerminalLines::from_raw_lines(0, raw.lines());
        let doc = read(AgentKind::Pi, &input);
        assert!(doc.has_conversation_form);
        assert_eq!(
            doc.queued_previews,
            vec![
                "Check the edge cases too".to_owned(),
                "Run the regression tests afterwards".to_owned(),
            ]
        );
        assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), Some("Working..."));
        for block in &doc.blocks {
            let debug = format!("{block:?}");
            assert!(!debug.contains("Steering:"), "leaked steering row: {debug}");
            assert!(!debug.contains("Follow-up:"), "leaked follow-up row: {debug}");
            assert!(!debug.contains("to edit all queued"), "leaked dequeue hint: {debug}");
        }
    }

    #[test]
    fn pi_reply_prose_mentioning_steering_without_spacer_or_composer_stays_in_reply() {
        let raw = concat!(
            "\x1b[48;2;52;53;65m Explain the labels                             \x1b[0m\n",
            "\x1b[48;2;52;53;65m                                                \x1b[0m\n",
            "The pending area prints:\n",
            " Steering: example\n",
            " ↳ alt+up to edit all queued messages\n",
            "────────────────────────────────────────────────\n",
            " \n",
            "────────────────────────────────────────────────\n",
        );
        let input = TerminalLines::from_raw_lines(0, raw.lines());
        let doc = read(AgentKind::Pi, &input);
        assert!(doc.queued_previews.is_empty(), "{doc:?}");
    }
}
