//! Rows that the Codex program prints between the turns. The program writes
//! them, not the agent, so they are not text of a reply (CONV-106).

use super::LineFormatState;
use super::agy_rows::activity_label;
use super::agy_screen::COMPACTION_ROW;
use super::codex_queue::is_terminal_note;
use crate::model::AgentKind;
use crate::reader::agent_common::{TranscriptBuilder, has_bold_text};
use crate::reader::claude::history::CONVERSATION_COMPACTED_LABEL;
use crate::reader::common::trim_spaces;
use crate::reader::input::{CellAttributes, ReaderLimits, TerminalColor, TerminalLine};
use crate::reader::raw::{RawBlock, RawBlockContent};

use crate::reader::timing::{is_codex_timestamp_token, is_duration_token};
use crate::reader::wrap::WrapInfo;

/// The most rows that a wrapped interruption row continues on.
const MAX_CONTINUATION_ROWS: usize = 3;
/// The most rows of one review row. The start row holds the instruction of
/// the person, so the row can wrap many times in a narrow terminal.
const MAX_REVIEW_ROWS: usize = 16;

const INTERRUPTED_PREFIX: &str = "■ Conversation interrupted";
const INTERRUPTED_LABEL: &str = "Conversation interrupted";
const COMPACTED_ROW: &str = "• Context compacted";
const IMPORTED_ROW: &str = "• <EXTERNAL SESSION IMPORTED>";
const IMPORTED_LABEL: &str = "External session imported";
const PLAN_TITLE_ROW: &str = "• Proposed Plan";
const PLAN_LABEL: &str = "Proposed plan";
/// The indent of the clock row that ends a restored turn.
const CLOCK_ROW_INDENT: &str = "  ";

const REVIEW_STARTED_PREFIX: &str = ">> Code review started";
const REVIEW_FINISHED_PREFIX: &str = "<< Code review finished";
/// The indent of the startup tip and of the rows that it wraps to.
const TIP_INDENT: &str = "  ";

/// A boundary row of the program, with the count of terminal rows that
/// the row and its wrapped continuation take.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BoundaryRow {
    pub label: String,
    pub rows: usize,
}

/// Read the boundary row that starts at `idx`, if there is one.
///
/// An interruption row and a review row start in the first column with the
/// fixed first words of the program. Text of the agent and of the person
/// never starts there: Codex puts a marker in the first column or indents
/// the text. The compaction row has the marker of a reply, so only the row
/// with exactly the words of the program counts, alone or with a duration.
/// The row that marks an imported session must have exactly its words.
pub(super) fn codex_boundary_row(plain_slice: &[String], idx: usize, body_end: usize) -> Option<BoundaryRow> {
    let plain = plain_slice.get(idx)?;
    if plain == IMPORTED_ROW {
        return Some(BoundaryRow {
            label: IMPORTED_LABEL.to_owned(),
            rows: 1,
        });
    }
    if has_prefix_words(plain, INTERRUPTED_PREFIX) {
        let continuation = plain_slice[idx + 1..body_end.max(idx + 1)]
            .iter()
            .take(MAX_CONTINUATION_ROWS)
            .take_while(|row| is_interruption_continuation(row))
            .count();
        return Some(BoundaryRow {
            label: INTERRUPTED_LABEL.to_owned(),
            rows: 1 + continuation,
        });
    }
    if is_compacted_row(plain) {
        return Some(BoundaryRow {
            label: CONVERSATION_COMPACTED_LABEL.to_owned(),
            rows: 1,
        });
    }
    review_boundary_row(plain_slice, idx, body_end, REVIEW_STARTED_PREFIX, "<<")
        .or_else(|| review_boundary_row(plain_slice, idx, body_end, REVIEW_FINISHED_PREFIX, ">>"))
}

/// Codex 0.180 adds the time that the work took: `• Context compacted · 49s`.
fn is_compacted_row(plain: &str) -> bool {
    plain.strip_prefix(COMPACTED_ROW).is_some_and(|tail| {
        tail.is_empty()
            || tail
                .strip_prefix(" · ")
                .or_else(|| tail.strip_prefix(" • "))
                .is_some_and(is_duration_token)
    })
}

/// Codex wraps the interruption row at a word and starts the next row in the
/// first column, or with an indent after a terminal reflow. A row that
/// starts with a word and not with a marker continues the sentence.
fn is_interruption_continuation(row: &str) -> bool {
    trim_spaces(row).starts_with(|ch: char| ch.is_alphanumeric() || ch == '/')
}

/// The title that Codex puts above a plan has the marker of a reply. It
/// counts only in bold and alone in its paragraph, as the program prints it.
fn plan_title_row(
    plain_slice: &[String],
    terminal_line: &TerminalLine,
    idx: usize,
    body_end: usize,
) -> Option<BoundaryRow> {
    let alone = idx + 1 >= body_end || plain_slice.get(idx + 1).is_none_or(String::is_empty);
    (plain_slice.get(idx)? == PLAN_TITLE_ROW && alone && is_bold_after_marker(terminal_line)).then(|| BoundaryRow {
        label: PLAN_LABEL.to_owned(),
        rows: 1,
    })
}

/// Return `true` when each word after the two-cell marker of a reply is bold.
fn is_bold_after_marker(line: &TerminalLine) -> bool {
    let Some((words_start, _)) = line.text.char_indices().nth(2) else {
        return false;
    };
    let mut saw_word = false;
    for run in line.runs.iter().filter(|run| run.end > words_start) {
        let Some(slice) = line.text.get(run.start.max(words_start)..run.end) else {
            return false;
        };
        if slice.chars().any(|ch| !ch.is_whitespace()) {
            if !run.attributes.contains(CellAttributes::BOLD) {
                return false;
            }
            saw_word = true;
        }
    }
    saw_word
}

/// A restored turn ends with a dim row that holds only the time when the
/// turn ended, when Codex has no duration for it: `  3:00 PM`,
/// `  Dec 11 at 3:01 PM` or `  Jun 14, 2025 at 15:02`. The caller examines
/// that the row is dim and has an empty row on each side.
fn is_restored_clock_row(plain: &str) -> bool {
    plain
        .strip_prefix(CLOCK_ROW_INDENT)
        .is_some_and(|rest| !rest.starts_with(' ') && is_codex_timestamp_token(trim_spaces(rest)))
}

/// A dim row alone in its paragraph that the program shows below a turn: the
/// clock row of a restored turn, or the note about the background terminals
/// that still run after an interruption. The caller examines the style and
/// the empty rows.
pub(super) fn is_dim_note_row(plain: &str) -> bool {
    is_restored_clock_row(plain) || plain.strip_prefix(CLOCK_ROW_INDENT).is_some_and(is_terminal_note)
}

/// A row that Codex writes into the history below a tool call: a warning, such
/// as a usage notice, in bold, or the answer to a permission request with a
/// mark in a color. It starts in the first column. Codex indents the output of
/// a tool.
pub(super) fn is_history_notice(plain: &str, line: &TerminalLine) -> bool {
    let is_answer = plain.starts_with("✗ ") || plain.starts_with("✔ ");
    let has_color = line
        .runs
        .first()
        .is_some_and(|run| run.fg != TerminalColor::DefaultForeground);
    (plain.starts_with("⚠ ") && has_bold_text(line)) || (is_answer && has_color)
}

fn has_prefix_words(plain: &str, prefix: &str) -> bool {
    plain
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.starts_with(|ch: char| ch.is_alphanumeric()))
}

fn review_boundary_row(
    plain_slice: &[String],
    idx: usize,
    body_end: usize,
    prefix: &str,
    close: &str,
) -> Option<BoundaryRow> {
    if !has_prefix_words(&plain_slice[idx], prefix) {
        return None;
    }
    let mut label = String::new();
    for (offset, row) in plain_slice[idx..body_end.max(idx + 1)]
        .iter()
        .take(MAX_REVIEW_ROWS)
        .enumerate()
    {
        let text = trim_spaces(row);
        if text.is_empty() {
            return None;
        }
        if !label.is_empty() {
            label.push(' ');
        }
        label.push_str(text);
        if let Some(body) = label.strip_suffix(close) {
            let body = trim_spaces(body.get(3..).unwrap_or_default());
            return Some(BoundaryRow {
                label: body.to_owned(),
                rows: offset + 1,
            });
        }
    }
    None
}

impl LineFormatState<'_, '_> {
    /// Turn the boundary row that starts at `idx` into a divider.
    /// Return `true` when the row was one.
    pub(super) fn take_boundary_row(
        &mut self,
        plain_slice: &[String],
        terminal_line: &TerminalLine,
        idx: usize,
        body_end: usize,
        line_no: u64,
    ) -> bool {
        let row = match self.kind {
            AgentKind::Codex => codex_boundary_row(plain_slice, idx, body_end)
                .or_else(|| plan_title_row(plain_slice, terminal_line, idx, body_end)),
            // `agy_screen` proved this row and wrote it.
            AgentKind::Agy if plain_slice[idx] == COMPACTION_ROW => Some(BoundaryRow {
                label: CONVERSATION_COMPACTED_LABEL.to_owned(),
                rows: 1,
            }),
            AgentKind::Agy => activity_label(
                &plain_slice[..body_end],
                idx,
                terminal_line,
                self.builder.active.as_ref(),
            )
            .map(|label| BoundaryRow { label, rows: 1 }),
            _ => None,
        };
        let Some(row) = row else {
            return false;
        };
        push_boundary_divider(&mut self.builder, row.label, line_no);
        self.person_band_bg = None;
        self.tool_has_rail = false;
        self.boundary_rows_end = idx + row.rows;
        true
    }
}

/// End the open block and add a quiet divider for a boundary row.
pub(super) fn push_boundary_divider(builder: &mut TranscriptBuilder<'_, '_>, label: String, line_no: u64) {
    builder.flush();
    builder.saw_marker = true;
    if builder.blocks.len() < ReaderLimits::MAX_BLOCKS {
        builder.blocks.push(RawBlock {
            id: line_no,
            content: RawBlockContent::Divider(label),
        });
    }
}

/// Remove the startup tip that Codex shows below its banner, with the rows
/// that the tip wraps to. The banner can show again later in the terminal,
/// when the person starts the program again, so each banner counts. The rows
/// that continue the tip have the indent of the tip and no word that marks
/// them, so only their place below the tip identifies them.
pub(super) fn clear_codex_startup_tips(plain_slice: &mut [String], body_end: usize, wrap: &WrapInfo) {
    let mut in_fence = false;
    let mut idx = 0;
    while idx < body_end {
        let trimmed = trim_spaces(&plain_slice[idx]);
        if !wrap.is_wrapped(idx) && (trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
            in_fence = !in_fence;
        } else if !in_fence && is_codex_banner_header(trimmed) {
            idx = clear_tip_below_banner(plain_slice, idx + 1, body_end);
            continue;
        }
        idx += 1;
    }
}

fn is_codex_banner_header(trimmed: &str) -> bool {
    trimmed
        .trim_start_matches(['│', ' '])
        .to_lowercase()
        .starts_with(">_ openai codex")
}

/// Go below the banner rows to the tip and clear it. Return the first row
/// that the caller must examine.
fn clear_tip_below_banner(plain_slice: &mut [String], start: usize, body_end: usize) -> usize {
    let mut idx = start;
    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() || trimmed.starts_with(['│', '╰']) || is_banner_path_row(plain) {
            idx += 1;
        } else if idx > start && !plain_slice[idx - 1].is_empty() && is_banner_setting_row(plain) {
            plain_slice[idx].clear();
            idx += 1;
        } else if is_tip_row(plain) {
            while idx < body_end && is_tip_paragraph_row(&plain_slice[idx]) {
                plain_slice[idx].clear();
                idx += 1;
            }
            return idx;
        } else {
            return idx;
        }
    }
    idx
}

fn is_tip_row(plain: &str) -> bool {
    plain
        .strip_prefix(TIP_INDENT)
        .is_some_and(|text| text.starts_with("Tip: "))
}

fn is_tip_paragraph_row(plain: &str) -> bool {
    plain
        .strip_prefix(TIP_INDENT)
        .is_some_and(|text| !text.starts_with(' ') && !text.is_empty())
}

/// A setting that the banner shows directly below its path, for example
/// `  permissions: YOLO mode`. The first text of a reply has an empty row
/// above it.
fn is_banner_setting_row(plain: &str) -> bool {
    plain
        .strip_prefix(TIP_INDENT)
        .and_then(|text| text.split_once(": "))
        .is_some_and(|(label, value)| {
            !label.is_empty() && label.bytes().all(|b| b.is_ascii_lowercase()) && !value.is_empty()
        })
}

fn is_banner_path_row(plain: &str) -> bool {
    let trimmed = trim_spaces(plain);
    plain.starts_with(TIP_INDENT) && (trimmed.starts_with('/') || trimmed.starts_with('~')) && !trimmed.contains(' ')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn boundary_rows_need_the_fixed_first_words_in_the_first_column() {
        let lines = rows(&[
            "■ Conversation interrupted - tell the model what to do differently.",
            "■ Conversation interruptedly",
            "■ stream disconnected before completion",
            "  ■ Conversation interrupted - an indented row",
            ">> Code review started: draft <<",
            ">> Code review started: draft",
            "",
            "<< Code review finished >>",
            ">> a quote of the person <<",
            "• Context compacted",
            "• Context compacted in the last step",
            "• <EXTERNAL SESSION IMPORTED>",
            "• <EXTERNAL SESSION IMPORTED> into this thread",
            "  • <EXTERNAL SESSION IMPORTED>",
            "• Context compacted · 49s",
            "• Context compacted • 1m 05s",
            "• Context compacted · twice",
            "• Context compacted · 49s ago",
        ]);
        let label = |idx: usize| codex_boundary_row(&lines, idx, lines.len()).map(|row| row.label);
        assert_eq!(label(0).as_deref(), Some("Conversation interrupted"));
        assert_eq!(label(1), None);
        assert_eq!(label(2), None);
        assert_eq!(label(3), None);
        assert_eq!(label(4).as_deref(), Some("Code review started: draft"));
        assert_eq!(label(5), None, "a start row that does not close is not a boundary");
        assert_eq!(label(7).as_deref(), Some("Code review finished"));
        assert_eq!(label(8), None);
        assert_eq!(label(9).as_deref(), Some("Conversation compacted"));
        assert_eq!(label(10), None);
        assert_eq!(label(11).as_deref(), Some("External session imported"));
        assert_eq!(label(12), None);
        assert_eq!(label(13), None);
        assert_eq!(label(14).as_deref(), Some("Conversation compacted"));
        assert_eq!(label(15).as_deref(), Some("Conversation compacted"));
        assert_eq!(label(16), None);
        assert_eq!(label(17), None);
    }

    #[test]
    fn restored_clock_row_has_the_indent_of_the_program_and_only_a_time() {
        for row in ["  3:00 PM", "  15:02", "  Dec 11 at 3:01 PM", "  Jun 14, 2025 at 15:02"] {
            assert!(is_restored_clock_row(row), "{row}");
        }
        for row in [
            "3:00 PM",
            "   3:00 PM",
            "  at 3:00 PM",
            "  Dec 11 at 3:01 PM today",
            "  Dec 32 at 3:01 PM",
            "  25:00",
            "  Meet at 3:00 PM",
        ] {
            assert!(!is_restored_clock_row(row), "{row}");
        }
    }

    #[test]
    fn wrapped_interruption_row_takes_its_continuation_rows() {
        let lines = rows(&[
            "■ Conversation interrupted - tell the model what to do",
            "differently. Something went wrong? Hit `/feedback` to",
            "  report the issue.",
            "",
            "  not a part of the row",
        ]);
        assert_eq!(
            codex_boundary_row(&lines, 0, lines.len()),
            Some(BoundaryRow {
                label: "Conversation interrupted".to_owned(),
                rows: 3,
            })
        );
    }

    #[test]
    fn tip_is_removed_only_below_a_banner() {
        let mut lines = rows(&[
            "",
            "  >_ OpenAI Codex (v0.177.0)",
            "     /home/demo",
            "",
            "  Tip: one",
            "  two",
            "",
            "  three",
            "  Tip: four",
            "  five",
        ]);
        let len = lines.len();
        clear_codex_startup_tips(&mut lines, len, &WrapInfo::default());
        assert_eq!(lines[4..], ["", "", "", "  three", "  Tip: four", "  five"]);
    }
}
