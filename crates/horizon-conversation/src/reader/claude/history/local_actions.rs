//! Local actions on the Claude Code prompt band (CONV-114). Classify the
//! result with the echo before orphan model confirmations are considered.

use crate::model::PERSON_SHELL_TOOL_NAME;
use crate::reader::common::{is_border, parse_status, trim_spaces};
use crate::reader::input::{TerminalColor, TerminalLine};

use super::super::{ClaudeMarker, detect_marker_at};
use super::local_command_wrap::is_indented_result_continuation_line;
use super::local_commands::{
    CLAUDE_LOCAL_HOOK_PREFIX, has_control_result_style, has_proved_muted_hook_glyph,
    is_proved_claude_person_prompt_line,
};
use super::{
    ClaudeHistoryPrepass, ClaudeLinePosition, ClaudeLinePositions, all_visible_runs_match, is_claude_accent_fg,
    run_at_byte, starts_with_col0_claude_marker,
};

enum Control<'a> {
    Rename(&'a str),
    RemoteControl,
}

fn control(plain: &str) -> Option<Control<'_>> {
    let command = plain.strip_prefix("❯ ").or_else(|| plain.strip_prefix("❯\u{a0}"))?;
    if command == "/remote-control" {
        return Some(Control::RemoteControl);
    }
    let name = trim_spaces(command.strip_prefix("/rename ")?);
    (!name.is_empty()).then_some(Control::Rename(name))
}

pub(super) fn is_control_echo(plain: &str) -> bool {
    control(plain).is_some()
}

fn shell_argument(plain: &str) -> Option<&str> {
    let command = trim_spaces(plain.strip_prefix("! ").or_else(|| plain.strip_prefix("!\u{a0}"))?);
    (!command.is_empty()).then_some(command)
}

fn has_shell_band(line: &TerminalLine) -> bool {
    run_at_byte(line, 0).is_some_and(|marker| {
        is_claude_accent_fg(marker.fg)
            && marker.bg != TerminalColor::DefaultBackground
            && all_visible_runs_match(line, 0, line.text.len(), |run| run.bg == marker.bg)
    })
}

fn ends_prompt(next: &str) -> bool {
    next.is_empty()
        || (!next.starts_with(' ') && starts_with_col0_claude_marker(next))
        || shell_argument(next).is_some()
        || is_border(next)
        || parse_status(next).is_some()
}

fn result_body(plain: &str) -> Option<&str> {
    let body = plain
        .strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)
        .or_else(|| plain.strip_prefix("  ⎿  "))?;
    (!trim_spaces(body).is_empty()).then_some(body)
}

pub(super) enum LocalAction {
    Control { end: usize },
    Shell,
}

pub(super) fn local_action_at(
    lines: &[String],
    terminal: &[TerminalLine],
    idx: usize,
    styled: bool,
) -> Option<LocalAction> {
    let echo = &lines[idx];
    let result = idx + 1;
    if shell_argument(echo).is_some() {
        result_body(lines.get(result)?)?;
        if styled && (!has_shell_band(&terminal[idx]) || !has_proved_muted_hook_glyph(&terminal[result])) {
            return None;
        }
        return Some(LocalAction::Shell);
    }

    let command = control(echo)?;
    if styled && !is_proved_claude_person_prompt_line(echo, &terminal[idx]) {
        return None;
    }
    let Some(body) = lines.get(result).and_then(|line| result_body(line)) else {
        return (matches!(command, Control::RemoteControl) && lines.get(result).is_none_or(|next| ends_prompt(next)))
            .then_some(LocalAction::Control { end: result });
    };
    if styled {
        let end = lines[result].len();
        if !has_control_result_style(&terminal[result], end - body.len()..end) {
            return None;
        }
    } else if let Control::Rename(name) = command {
        let confirmed = body
            .strip_prefix("Session renamed to: ")
            .or_else(|| body.strip_prefix("Session renamed to "))?;
        if confirmed != name {
            return None;
        }
    }

    let mut end = result + 1;
    while end < lines.len() && is_indented_result_continuation_line(&lines[end], &terminal[end], styled) {
        end += 1;
    }
    Some(LocalAction::Control { end })
}

pub(super) fn prepare_local_actions(
    lines: &mut [String],
    positions: &ClaudeLinePositions,
    start: usize,
    end: usize,
) -> Vec<usize> {
    let mut shells = Vec::new();
    for (idx, line) in lines.iter_mut().enumerate().take(end).skip(start) {
        match positions.at(idx) {
            ClaudeLinePosition::LocalControl => line.clear(),
            ClaudeLinePosition::ShellCommand => shells.push(idx),
            _ => {}
        }
    }
    shells
}

impl ClaudeHistoryPrepass {
    pub(in crate::reader::claude) fn body_marker(
        &self,
        idx: usize,
        plain: &str,
        in_fence: bool,
        allow_live_status: bool,
    ) -> Option<ClaudeMarker> {
        if in_fence && is_control_echo(plain) {
            return None;
        }
        if !in_fence && !self.shell_rows.is_empty() {
            if let Some(arg) = shell_argument(plain)
                && self.shell_rows.binary_search(&idx).is_ok()
            {
                return Some(ClaudeMarker::Tool {
                    name: PERSON_SHELL_TOOL_NAME.to_owned(),
                    arg: arg.to_owned(),
                    closed: true,
                });
            }
            // The second cell of hook padding can be a non-breaking space.
            if let Some(body) = plain.strip_prefix(CLAUDE_LOCAL_HOOK_PREFIX)
                && idx > 0
                && self.shell_rows.binary_search(&(idx - 1)).is_ok()
            {
                return Some(ClaudeMarker::Result {
                    plain: body.to_owned(),
                    prefix_len: CLAUDE_LOCAL_HOOK_PREFIX.len(),
                });
            }
        }
        detect_marker_at(plain, !in_fence, !in_fence, allow_live_status)
    }
}
