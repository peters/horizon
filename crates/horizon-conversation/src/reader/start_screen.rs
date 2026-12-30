//! Whether the screen shows an agent that is ready for its first message.
//!
//! A start screen has no conversation form, but a sign-in, a trust question, an error and a plain program have none
//! either. Only a positive proof lets a caller show an empty conversation instead of the terminal.

use std::ops::Range;

use crate::model::AgentKind;
use crate::reader::agent_common::codex::locate_codex_composer_span;
use crate::reader::claude::input_box_span;
use crate::reader::common::{is_border, trim_right};
use crate::reader::input::{ReaderLimits, TerminalLine, TerminalLines, clamp_utf8};
use crate::reader::input_field::AgentInputField;

/// Claude Code and Agy: rows below the lower border of the field. An open menu of Agy is longer.
const MAX_ROWS_BELOW_RULED_FIELD: usize = 3;
/// Codex: footer rows below the box.
const MAX_ROWS_BELOW_CODEX_BOX: usize = 4;

const PROBLEM_MARKERS: [&str; 8] = [
    "do you trust",
    "sign in",
    "log in",
    "api key",
    "error:",
    "failed to",
    "command not found",
    "permission denied",
];

/// What a screen without a conversation form proves about the start of an agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StartScreen {
    /// No proof. The terminal can hold a question, an error or a program that the reader does not know.
    #[default]
    Other,
    /// The field for the first message is on the screen and is empty.
    Empty,
    /// The same screen, but the field holds text and was not seen empty before.
    Typed,
    /// The field was empty, and it now holds text. The first message goes through this state.
    EmptyThenTyped,
}

impl StartScreen {
    /// Join this read with the previous read of the same program.
    #[must_use]
    pub const fn after(self, previous: Self) -> Self {
        match (self, previous) {
            (Self::Typed, Self::Empty | Self::EmptyThenTyped) => Self::EmptyThenTyped,
            _ => self,
        }
    }

    /// Whether an empty conversation is a correct picture of this screen.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Empty | Self::EmptyThenTyped)
    }
}

/// Examine the current screen of a document without a conversation form. `screen_start` is the first logical row on
/// the screen, and `field` is the input field that the same read found.
///
/// Grok always gives [`StartScreen::Other`]: it draws its start in the full screen. The reader knows no input field
/// of `OpenCode`, `KiloCode` and `Pi`.
#[must_use]
pub fn read_start_screen(
    kind: AgentKind,
    input: &TerminalLines,
    screen_start: usize,
    field: &AgentInputField,
) -> StartScreen {
    let found = match field {
        AgentInputField::Unavailable => return StartScreen::Other,
        AgentInputField::Empty => StartScreen::Empty,
        AgentInputField::NonEmpty { .. } => StartScreen::Typed,
    };
    // Rows above the input can hold messages.
    if input.clipped_start() {
        return StartScreen::Other;
    }
    let screen = input.lines.get(screen_start..).unwrap_or_default();
    let rows: Vec<String> = screen
        .iter()
        .map(|line| trim_right(clamp_utf8(&line.text, ReaderLimits::MAX_LINE_BYTES)))
        .collect();
    let field_rows = match kind {
        AgentKind::Claude => claude_field(&rows, screen),
        AgentKind::Codex => codex_field(&rows, screen),
        AgentKind::Agy => agy_field(&rows),
        AgentKind::Grok | AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi => None,
    };
    match field_rows {
        Some(field_rows) if !has_problem_row(&rows, &field_rows) => found,
        _ => StartScreen::Other,
    }
}

fn claude_field(rows: &[String], screen: &[TerminalLine]) -> Option<Range<usize>> {
    let (upper, lower) = input_box_span(rows, screen)?;
    (count_text_rows(&rows[lower + 1..]) <= MAX_ROWS_BELOW_RULED_FIELD).then_some(upper + 1..lower)
}

fn codex_field(rows: &[String], screen: &[TerminalLine]) -> Option<Range<usize>> {
    let span = locate_codex_composer_span(screen, rows)?;
    let below = &rows[span.box_end..];
    let only_footer = below.iter().all(|row| row.is_empty() || row.starts_with("  "));
    (only_footer && count_text_rows(below) <= MAX_ROWS_BELOW_CODEX_BOX).then_some(span.prompt_idx..span.content_end)
}

/// Agy draws an open menu below its empty field, with the same sign at the selected row.
fn agy_field(rows: &[String]) -> Option<Range<usize>> {
    let prompt = rows.iter().rposition(|row| row.trim_start().starts_with('>'))?;
    let end = prompt + rows[prompt..].iter().position(|row| is_border(row))?;
    let below_upper_border = prompt.checked_sub(1).is_some_and(|above| is_border(&rows[above]));
    (below_upper_border && count_text_rows(&rows[end + 1..]) <= MAX_ROWS_BELOW_RULED_FIELD).then_some(prompt..end)
}

fn count_text_rows(rows: &[String]) -> usize {
    rows.iter().filter(|row| !row.is_empty()).count()
}

fn has_problem_row(rows: &[String], field: &Range<usize>) -> bool {
    rows.iter()
        .enumerate()
        .any(|(index, row)| !field.contains(&index) && is_problem_row(row.trim_start()))
}

fn is_problem_row(row: &str) -> bool {
    if ["1. ", "2. ", "❯ 1.", "› 1.", "> 1."]
        .iter()
        .any(|start| row.starts_with(start))
    {
        return true;
    }
    let lower = row.to_lowercase();
    PROBLEM_MARKERS.iter().any(|marker| lower.contains(marker))
}
