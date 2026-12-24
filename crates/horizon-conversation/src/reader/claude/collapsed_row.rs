//! Collapsed tool rows of Claude Code that show the marker glyph.
//!
//! While a collapsed tool group works, Claude Code shows its summary row
//! (`Calling <server>… (ctrl+o to expand)`, `Reading 2 files… (ctrl+o to
//! expand)`) with a blinking marker glyph. The completed row has two spaces in
//! place of the glyph. The row is a tool call in each of these frames, so it
//! keeps its kind and its block id until the group completes.

use super::ClaudeMarker;
use super::history::{all_visible_runs_match, is_muted_fg, run_at_byte};
use super::tool_paint::is_bold_tool_row;
use crate::reader::input::TerminalLine;
use crate::reader::layout::{COLLAPSED_TOOL_VERBS, collapsed_tool};

const EXPAND_HINT: &str = "(ctrl+o to expand)";

/// Change an agent marker into a tool marker when its row is a collapsed tool
/// summary.
///
/// A row without the glyph (the blank frame of the blinking marker) follows
/// the rule of a completed collapsed row. A row with the glyph must also have
/// the style of the program, because a reply can contain the same words.
#[must_use]
pub(super) fn promote_collapsed_tool_row(
    marker: ClaudeMarker,
    plain: &str,
    terminal_line: &TerminalLine,
) -> ClaudeMarker {
    let ClaudeMarker::Agent(text) = &marker else {
        return marker;
    };
    let has_glyph = plain.starts_with('●') || plain.starts_with('⏺');
    let Some((name, arg)) = collapsed_tool(text) else {
        if has_glyph && is_bold_tool_row(terminal_line) {
            return ClaudeMarker::Tool {
                name: text.clone(),
                arg: String::new(),
                closed: true,
            };
        }
        return marker;
    };
    if has_glyph && !has_program_row_style(plain, terminal_line) {
        return marker;
    }
    ClaudeMarker::Tool {
        name,
        arg,
        closed: true,
    }
}

/// Return `true` for the verb of a tool group that still works, such as
/// `Reading` in `Reading 2 files…`. A completed group has a verb in the past
/// tense.
#[must_use]
pub(crate) fn is_working_group_verb(name: &str) -> bool {
    name.ends_with("ing") && COLLAPSED_TOOL_VERBS.contains(&name)
}

/// Return `true` for a collapsed row without the glyph that is not a row of the
/// tool result above it: a result row has a deeper indent, and the program
/// gives the key hint the muted color.
#[must_use]
pub(super) fn is_program_row_below_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    plain
        .strip_prefix("  ")
        .is_some_and(|rest| !rest.starts_with([' ', '⎿']))
        && has_muted_hint(plain, terminal_line)
}

/// Return `true` when the marker glyph or the complete key hint is muted.
/// Claude Code gives the text of a reply and its marker the prose color.
fn has_program_row_style(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    if run_at_byte(terminal_line, 0).is_some_and(|run| is_muted_fg(run.fg, run.attributes)) {
        return true;
    }
    has_muted_hint(plain, terminal_line)
}

fn has_muted_hint(plain: &str, terminal_line: &TerminalLine) -> bool {
    terminal_line.has_ansi()
        && plain.rfind(EXPAND_HINT).is_some_and(|hint_start| {
            all_visible_runs_match(terminal_line, hint_start, hint_start + EXPAND_HINT.len(), |run| {
                is_muted_fg(run.fg, run.attributes)
            })
        })
}
