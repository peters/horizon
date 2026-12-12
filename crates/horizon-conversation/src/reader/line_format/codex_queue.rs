//! CONV-127. Only the complete group immediately above a live Codex input
//! box can open a waiting card. Work backwards from the key hint. Leave a
//! cut preview, a different queue and the opened form to the usual reader.

use crate::model::DocumentLimits;
use crate::reader::agent_common::TranscriptBuilder;
use crate::reader::agent_common::codex::locate_codex_composer_span;
use crate::reader::common::ActiveBlock;
use crate::reader::input::{ReaderLimits, TerminalLine};
use crate::reader::raw::{RawBlock, RawBlockContent, RawQuestionState};
use crate::reader::timing::is_duration_token;

/// The whole group must fit in the mutable part of the Codex tail.
const TAIL_ROWS: usize = 80;

/// An incomplete preview can still become a long, valid queue. Keep it
/// mutable without replaying twice as many rows for ordinary replies.
pub(super) fn tail_margin(body: &[String]) -> usize {
    if body[body.len().saturating_sub(TAIL_ROWS)..]
        .iter()
        .any(|row| row.starts_with("? "))
    {
        TAIL_ROWS
    } else {
        40
    }
}

pub(super) struct WaitingGroup {
    pub start: usize,
    questions: Vec<String>,
    seconds_left: Option<u16>,
}

impl WaitingGroup {
    pub fn read(terminal: &[TerminalLine], lines: &[String], end: usize) -> Option<Self> {
        let [.., header, count, hint] = lines.get(..end)? else {
            return None;
        };
        if hint != "    shift+← to answer"
            || header != "• Queued follow-up inputs"
            || locate_codex_composer_span(terminal, lines)?.box_start != end
        {
            return None;
        }
        let (count, seconds_left) = parse_count(count)?;
        let base = end.saturating_sub(TAIL_ROWS);
        let mut rows = &lines[base..end - 3];
        let mut preview = take_paragraph(&mut rows)?;
        if let [status] = preview
            && is_working(status, lines.get(end)?)
        {
            preview = take_paragraph(&mut rows)?;
        }

        let mut questions = Vec::with_capacity(count);
        for index in 0..count {
            if index > 0 {
                preview = take_paragraph(&mut rows)?;
            }
            if preview.first()?.starts_with("  • ") {
                if !is_choice_list(preview) {
                    return None;
                }
                preview = take_paragraph(&mut rows)?;
            }
            questions.push(question_text(preview)?);
        }
        let start = base + rows.len();
        // A further preview or its choices contradict the count. At a cut
        // boundary the start of the group cannot be proved.
        let before = take_paragraph(&mut rows)?;
        if before
            .first()
            .is_some_and(|row| row.starts_with("? ") || row.starts_with("  • "))
        {
            return None;
        }
        questions.reverse();
        Some(Self {
            start,
            questions,
            seconds_left,
        })
    }

    /// The forward pass knows whether the preceding marker is a turn,
    /// including a submitted person band, or part of a tool or code fence.
    pub fn follows_turn(builder: &TranscriptBuilder<'_, '_>, base: u64) -> bool {
        builder.saw_marker
            && builder.blocks.len() + usize::from(builder.active.is_some()) < ReaderLimits::MAX_BLOCKS
            && match &builder.active {
                Some(ActiveBlock::Prose { in_fence: None, .. }) => {
                    builder.active_start_line().is_some_and(|line| line >= base)
                }
                None => matches!(
                    builder.blocks.last().map(|b| &b.content),
                    Some(RawBlockContent::Person { .. })
                ),
                _ => false,
            }
    }

    pub fn append(&self, builder: &mut TranscriptBuilder<'_, '_>, base: u64) {
        builder.flush();
        builder.latest_status = None;
        builder.blocks.push(RawBlock {
            id: base.saturating_add(self.start as u64),
            content: RawBlockContent::Question(RawQuestionState::Queued {
                questions: self.questions.clone(),
                seconds_left: self.seconds_left,
            }),
        });
    }
}

fn parse_count(row: &str) -> Option<(usize, Option<u16>)> {
    let row = row.strip_prefix("  ? ")?;
    let (label, seconds_left) = if let Some((label, timer)) = row.split_once(" · ") {
        (label, Some(decimal(timer.strip_suffix('s')?)?))
    } else {
        (row, None)
    };
    let (digits, unit) = label.split_once(' ')?;
    let count = usize::from(decimal(digits)?);
    let expected = if count == 1 { "question" } else { "questions" };
    (count > 0 && count <= DocumentLimits::MAX_QUESTION_TABS && unit == expected).then_some((count, seconds_left))
}

fn decimal(value: &str) -> Option<u16> {
    if !value.bytes().all(|b| b.is_ascii_digit()) || (value.len() > 1 && value.starts_with('0')) {
        return None;
    }
    value.parse().ok()
}

fn is_working(row: &str, input_rule: &str) -> bool {
    const HINT: &str = "esc to interrupt)";
    let Some((duration, hint)) = row
        .strip_prefix(['•', '◦'])
        .and_then(|text| text.strip_prefix(" Working ("))
        .and_then(|text| text.split_once(" • "))
    else {
        return false;
    };
    if !is_duration_token(duration) {
        return false;
    }
    // Narrow terminals shorten the status to the width of the box.
    hint == HINT
        || hint.strip_suffix('…').is_some_and(|visible| {
            visible.starts_with("esc to ")
                && visible.len() < HINT.len()
                && HINT.starts_with(visible)
                && input_rule.chars().all(|ch| ch == '─')
                && row.chars().count() == input_rule.chars().count()
        })
}

/// Each preview, choice list and status line ends in a blank separator.
fn take_paragraph<'a>(rows: &mut &'a [String]) -> Option<&'a [String]> {
    let (gap, body) = rows.split_last()?;
    if !gap.is_empty() {
        return None;
    }
    let start = body.iter().rposition(String::is_empty).map_or(0, |i| i + 1);
    let (before, paragraph) = body.split_at(start);
    *rows = before;
    (!paragraph.is_empty()).then_some(paragraph)
}

fn is_choice_list(rows: &[String]) -> bool {
    rows.iter().all(|row| {
        row.strip_prefix("  • ")
            .or_else(|| row.strip_prefix("    "))
            .is_some_and(|text| !text.trim().is_empty())
    })
}

fn question_text(rows: &[String]) -> Option<String> {
    let (first, rest) = rows.split_first()?;
    let text = first.strip_prefix("? ")?;
    if text.trim().is_empty() || text.len() > ReaderLimits::MAX_TEXT_BYTES {
        return None;
    }
    let mut question = text.to_owned();
    for row in rest {
        let part = row.strip_prefix("  ")?;
        if part.is_empty()
            || part.starts_with([' ', '•', '└', '↳'])
            || question.len() + 1 + part.len() > ReaderLimits::MAX_TEXT_BYTES
        {
            return None;
        }
        question.push(' ');
        question.push_str(part);
    }
    Some(question)
}
