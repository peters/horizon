//! Detection of the Claude Code row markers: person, agent, tool, result and status rows.

use super::blank_marker::is_known_tool_name;
use super::tool_paint::{call_row_paint, has_tool_marker};
use super::{ClaudeMarker, is_result_hook, parse_result_hook};
use crate::reader::common::{parse_tool_call, trim_spaces};
use crate::reader::input::TerminalLine;
use crate::reader::live_status::{parse_claude_completed_status, parse_claude_live_status};
use crate::reader::program_notices::strip_program_key_hint_suffix;

#[must_use]
pub(crate) fn detect_marker(plain: &str, allow_result: bool) -> Option<ClaudeMarker> {
    detect_marker_at(plain, allow_result, true, true)
}

#[must_use]
pub(super) fn detect_marker_at(
    plain: &str,
    allow_result: bool,
    allow_completed_status: bool,
    allow_live_status: bool,
) -> Option<ClaudeMarker> {
    if let Some(rest) = plain.strip_prefix("❯ ").or_else(|| plain.strip_prefix("❯\u{00A0}")) {
        let body = trim_spaces(rest);
        return if body.is_empty() {
            None
        } else {
            Some(ClaudeMarker::Person(body.to_owned()))
        };
    }
    // The marker arrives before the first word of a reply.
    if matches!(plain, "●" | "⏺") {
        return Some(ClaudeMarker::Agent(String::new()));
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        if let Some((name, arg, closed)) = parse_call_label(rest) {
            return Some(ClaudeMarker::Tool { name, arg, closed });
        }
        let trimmed = trim_spaces(rest);
        return if trimmed.is_empty() {
            None
        } else {
            Some(ClaudeMarker::Agent(trimmed.to_owned()))
        };
    }
    if allow_result && let Some(cut) = parse_result_hook(plain) {
        return Some(ClaudeMarker::Result {
            plain: cut.body.to_owned(),
            prefix_len: cut.cut,
        });
    }
    if allow_completed_status && let Some(status) = parse_claude_completed_status(plain) {
        return Some(ClaudeMarker::Status {
            symbol: status.symbol,
            text: status.text,
        });
    }
    if allow_live_status && let Some(status) = parse_claude_live_status(plain) {
        return Some(ClaudeMarker::Status {
            symbol: status.symbol,
            text: status.text,
        });
    }
    None
}

/// Parse the label of a tool row: `Name(argument)`, or
/// `<server> - <tool> (MCP)(argument)` for a tool of an MCP server (CONV-317).
#[must_use]
pub(super) fn parse_call_label(text: &str) -> Option<(String, String, bool)> {
    parse_tool_call(text).or_else(|| parse_mcp_call(text))
}

fn parse_mcp_call(text: &str) -> Option<(String, String, bool)> {
    let (label, rest) = trim_spaces(text).split_once(" (MCP)(")?;
    let argument = rest.strip_suffix(')');
    label.contains(" - ").then(|| {
        (
            format!("{label} (MCP)"),
            argument.unwrap_or(rest).to_owned(),
            argument.is_some(),
        )
    })
}

/// Change a tool marker into an agent marker when its row is the first row of a
/// reply, for example `● build_order() now returns the total.` (CONV-230).
/// `rows` starts with the marker row, and `line` is that row on the terminal.
#[must_use]
pub(super) fn settle_call_marker(marker: ClaudeMarker, rows: &[String], line: &TerminalLine) -> ClaudeMarker {
    if matches!(marker, ClaudeMarker::Tool { .. })
        && is_reply_that_starts_with_call(rows, line)
        && let Some(text) = rows.first().and_then(|row| marker_text(row))
    {
        return ClaudeMarker::Agent(trim_spaces(text).to_owned());
    }
    marker
}

/// Return `true` when the first of `rows` is the marker row of a tool call and
/// not the first row of a reply. `line` is that row on the terminal.
#[must_use]
pub(crate) fn is_tool_call_row(rows: &[String], line: &TerminalLine) -> bool {
    rows.first()
        .and_then(|row| marker_text(row))
        .is_some_and(|text| parse_call_label(text).is_some())
        && !is_reply_that_starts_with_call(rows, line)
}

/// Return `true` when a marker row that reads as a tool label is reply text.
///
/// The paint of the row decides. A row without paint, for example restored
/// text, is a reply only when more text follows the end of the call and
/// nothing shows a tool: no known name and no result below. The label of an MCP
/// call is ordinary words, so only the marker of a tool proves it.
fn is_reply_that_starts_with_call(rows: &[String], line: &TerminalLine) -> bool {
    // A marker that the reader put back is already proved to be a tool.
    let Some(text) = marker_text(&line.text) else {
        return false;
    };
    if parse_mcp_call(text).is_some() {
        return !has_tool_marker(line);
    }
    call_row_paint(line).map_or_else(|| has_text_after_call(rows), |is_tool| !is_tool)
}

/// Return `true` for a row with a tool label, also in the blank frame of its marker.
#[must_use]
pub(super) fn is_call_row(row: &str) -> bool {
    marker_text(row)
        .or_else(|| row.strip_prefix("  "))
        .is_some_and(|text| parse_call_label(text).is_some())
}

fn marker_text(row: &str) -> Option<&str> {
    row.strip_prefix("● ").or_else(|| row.strip_prefix("⏺ "))
}

fn has_text_after_call(rows: &[String]) -> bool {
    let Some((first, below)) = rows.split_first() else {
        return false;
    };
    let Some(call) = marker_text(first).map(|text| strip_program_key_hint_suffix(text, None)) else {
        return false;
    };
    if parse_tool_call(call).is_none_or(|(name, ..)| is_known_tool_name(&name)) {
        return false;
    }
    let below = || below.iter().take_while(|row| row.starts_with(' '));
    if below().any(|row| is_result_hook(row)) {
        return false;
    }
    let mut depth = 0_usize;
    let mut text = std::iter::once(call)
        .chain(below().map(String::as_str))
        .flat_map(str::chars);
    let call_ends = text.any(|ch| {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        ch == ')' && depth == 0
    });
    call_ends && text.any(|ch| !ch.is_whitespace())
}
