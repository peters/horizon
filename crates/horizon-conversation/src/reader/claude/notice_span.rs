//! Claude Code program notice spans in the conversation body.
//!
//! A program notice span is a group of rows that the program writes between
//! the messages: a hook result, an unknown command status, a collapsed
//! message notification, or the wait for background work. No speaker wrote
//! these rows, so they must not reach a person block or an agent block
//! (`CONV-108`).
//!
//! A recap needs a complete, styled span between blank rows (`CONV-115`).
//! The other notices use these position and style rules:
//! - It starts at column 0 with `∷ ` where the glyph cell has a foreground
//!   color and each visible cell of the text is italic, with a fully muted
//!   `› Message from ` row, or with a fully muted `✻ Waiting for ` row that
//!   names background work.
//! - It continues on each subsequent row that is indented by two or more
//!   spaces and has no visible cell in the default upright text style.
//! - It ends at the first empty row or the first row that is not such a
//!   continuation.

use super::ClaudeBodyCtx;
use crate::reader::claude::history::{all_visible_runs_match, is_muted_fg, leading_spaces, run_at_byte};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::live_status::is_completed_summary_text;

const NOTICE_GLYPH_PREFIX: &str = "∷ ";
const COMPACTED_NOTICE_PREFIX: &str = "∷ Conversation compacted";
const MESSAGE_NOTICE_PREFIX: &str = "› Message from ";
const WAITING_NOTICE_PREFIX: &str = "✻ Waiting for ";
const RECAP_SYMBOL: &str = "※ ";
const RECAP_PREFIX: &str = "※ recap: ";
const RECAP_INDENT: &str = "  ";
/// The program ends a recap with this hint. A wide terminal shows the whole
/// recap on one row, and then only the hint proves that the row is complete.
const RECAP_END: &str = " (turn off recaps in /config)";
const MIN_CONTINUATION_INDENT: usize = 2;

/// Tracks whether the body scan is inside a program notice span.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClaudeNoticeSpan {
    open: bool,
}

impl ClaudeNoticeSpan {
    /// Return the next row after a proved notice. A recap must pass
    /// the complete check before the reader skips its first row.
    pub(super) fn consume(
        &mut self,
        rows: &[TerminalLine],
        idx: usize,
        ctx: &ClaudeBodyCtx<'_>,
        in_fence: bool,
        status: Option<usize>,
    ) -> Option<usize> {
        let line = &rows[idx];
        let plain = &ctx.plain_slice[idx];
        if plain.is_empty() || in_fence || !line.has_ansi() {
            self.open = false;
            return None;
        }
        if self.open && is_notice_continuation_row(plain, line) {
            return Some(idx + 1);
        }
        self.open = false;
        if ctx.colors.wrap.is_wrapped(idx) {
            return None;
        }
        if is_glyph_notice_start(plain, line)
            || is_message_notice_start(plain, line)
            || is_waiting_notice_start(plain, line)
        {
            self.open = true;
            return Some(idx + 1);
        }
        recap_end(rows, idx, status)
    }
}

/// Continuations cannot start another scan, even if the closing blank is missing.
fn recap_end(rows: &[TerminalLine], idx: usize, status: Option<usize>) -> Option<usize> {
    let line = &rows[idx];
    if !line.text.starts_with(RECAP_PREFIX) {
        return None;
    }
    let previous = idx.checked_sub(2)?;
    let summary = &rows[previous];
    if status != Some(previous)
        || !is_completed_summary_text(summary.text.strip_prefix("✻ ")?)
        || !recap_style(summary, 0, summary.text.trim_end().len(), CellAttributes::NONE)
        || !rows[idx - 1].text.trim().is_empty()
        || !recap_style(line, 0, RECAP_SYMBOL.len(), CellAttributes::NONE)
        || !recap_style(line, RECAP_SYMBOL.len(), RECAP_PREFIX.len(), CellAttributes::BOLD)
        || !recap_body(line, RECAP_PREFIX.len())
    {
        return None;
    }
    for (next, row) in rows.iter().enumerate().skip(idx + 1) {
        if row.text.trim().is_empty() {
            return (next > idx + 1 || line.text.trim_end().ends_with(RECAP_END)).then_some(next);
        }
        if !row.text.starts_with(RECAP_INDENT) || !recap_body(row, RECAP_INDENT.len()) {
            return None;
        }
    }
    None
}

fn recap_body(line: &TerminalLine, start: usize) -> bool {
    let end = line.text.trim_end().len();
    !line.text[start..].starts_with(char::is_whitespace) && recap_style(line, start, end, CellAttributes::ITALIC)
}

fn recap_style(line: &TerminalLine, start: usize, end: usize, attributes: CellAttributes) -> bool {
    !line.has_links()
        && line.runs.last().is_some_and(|run| run.end >= end)
        && all_visible_runs_match(line, start, end, |run| {
            run.attributes == attributes
                && run.bg == TerminalColor::DefaultBackground
                && is_muted_fg(run.fg, run.attributes)
        })
}

/// Column-0 `∷ ` row with a colored glyph cell and an all-italic text.
///
/// The compacted notice is not part of this rule: the reader shows it as a
/// divider.
fn is_glyph_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with(NOTICE_GLYPH_PREFIX) || plain.starts_with(COMPACTED_NOTICE_PREFIX) {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if glyph_run.bg != TerminalColor::DefaultBackground || !has_program_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    all_visible_runs_match(terminal_line, NOTICE_GLYPH_PREFIX.len(), plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && run.bg == TerminalColor::DefaultBackground
    })
}

/// Column-0 `› Message from ` row whose visible cells are all muted.
fn is_message_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    plain.starts_with(MESSAGE_NOTICE_PREFIX) && is_muted_row(plain, terminal_line)
}

/// Column-0 row that takes the place of the time summary while background work
/// still runs, for example `✻ Waiting for 1 background agent to finish`.
///
/// It is not a status of the turn: the agent accepts a new message. A row with
/// an ellipsis is the live status of a running turn, so it is not this row.
fn is_waiting_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    plain
        .strip_prefix(WAITING_NOTICE_PREFIX)
        .is_some_and(|rest| rest.split_whitespace().any(|word| word == "background") && !rest.contains('…'))
        && is_muted_row(plain, terminal_line)
}

/// Each visible cell is muted on the default background.
fn is_muted_row(plain: &str, terminal_line: &TerminalLine) -> bool {
    all_visible_runs_match(terminal_line, 0, plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground && is_muted_fg(run.fg, run.attributes)
    })
}

/// Indented row with no visible cell in the default upright text style.
fn is_notice_continuation_row(plain: &str, terminal_line: &TerminalLine) -> bool {
    leading_spaces(plain) >= MIN_CONTINUATION_INDENT
        && all_visible_runs_match(terminal_line, 0, plain.len(), |run| {
            run.bg == TerminalColor::DefaultBackground
                && (run.attributes.contains(CellAttributes::ITALIC) || has_program_fg(run.fg, run.attributes))
        })
}

/// A foreground that the program sets for its own rows: muted, or any color
/// other than the default text color.
fn has_program_fg(fg: TerminalColor, attributes: CellAttributes) -> bool {
    is_muted_fg(fg, attributes) || fg != TerminalColor::DefaultForeground
}
