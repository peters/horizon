//! Detection of the Claude Code row markers: person, agent, tool, result and status rows.

use super::ClaudeMarker;
use super::parse_result_hook;
use crate::reader::common::{parse_tool_call, trim_spaces};
use crate::reader::live_status::{parse_claude_completed_status, parse_claude_live_status};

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
        if let Some((name, arg, closed)) = parse_tool_call(rest) {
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
