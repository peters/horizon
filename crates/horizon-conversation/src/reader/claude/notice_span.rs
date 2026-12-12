//! Claude Code program notice spans in the conversation body.
//!
//! A program notice span is a group of rows that the program writes between
//! the messages: a hook result, an unknown command status, or a collapsed
//! message notification. No speaker wrote these rows, so they must not reach
//! a person block or an agent block (`CONV-108`).
//!
//! The span is recognised by position and style, never by its words:
//! - It starts at column 0 with `∷ ` where the glyph cell has a foreground
//!   color and each visible cell of the text is italic, or with a fully muted
//!   `› Message from ` row.
//! - It continues on each subsequent row that is indented by two or more
//!   spaces and has no visible cell in the default upright text style.
//! - It ends at the first empty row or the first row that is not such a
//!   continuation.

use crate::reader::claude::history::{all_visible_runs_match, is_muted_fg, leading_spaces, run_at_byte};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};

const NOTICE_GLYPH_PREFIX: &str = "∷ ";
const COMPACTED_NOTICE_PREFIX: &str = "∷ Conversation compacted";
const MESSAGE_NOTICE_PREFIX: &str = "› Message from ";
const MIN_CONTINUATION_INDENT: usize = 2;

/// Tracks whether the body scan is inside a program notice span.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClaudeNoticeSpan {
    open: bool,
}

impl ClaudeNoticeSpan {
    /// Return `true` when this row is part of a program notice span and must
    /// be kept out of every conversation block.
    ///
    /// `in_fence` is `true` while the active block has an open code fence and
    /// `soft_wrapped` is `true` when the row continues the previous terminal
    /// row; a span never starts in either state.
    pub(crate) fn consume(
        &mut self,
        plain: &str,
        terminal_line: &TerminalLine,
        in_fence: bool,
        soft_wrapped: bool,
    ) -> bool {
        if plain.is_empty() || in_fence || !terminal_line.has_ansi() {
            self.open = false;
            return false;
        }
        if self.open && is_notice_continuation_row(plain, terminal_line) {
            return true;
        }
        self.open = !soft_wrapped
            && (is_glyph_notice_start(plain, terminal_line) || is_message_notice_start(plain, terminal_line));
        self.open
    }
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
    plain.starts_with(MESSAGE_NOTICE_PREFIX)
        && all_visible_runs_match(terminal_line, 0, plain.len(), |run| {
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
