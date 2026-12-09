//! Banner-attached Claude Code notice stripping across single and wrapped rows.

use crate::reader::common::trim_spaces;
use crate::reader::input::{TerminalColor, TerminalLine};

use super::history::{
    all_visible_runs_match, is_hidden_notice_count_line, is_muted_fg, is_proved_auto_mode_notice_cont,
    is_proved_auto_mode_notice_start, is_proved_compacted_notice_line, is_proved_hidden_notice_count_line,
    is_proved_indented_update_notice, is_proved_mcp_warning_notice, leading_spaces, run_at_byte,
    starts_with_col0_claude_marker, starts_with_list_or_box,
};

pub(super) fn strip_banner_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
) -> usize {
    let mut last_cleared = idx;
    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if starts_with_col0_claude_marker(plain) || is_proved_compacted_notice_line(plain, &terminal_slice[idx]) {
            break;
        }
        // `∷ Auto mode ...` system notice and its italic muted continuation lines.
        if is_proved_auto_mode_notice_start(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            while idx < body_end && is_proved_auto_mode_notice_cont(&plain_slice[idx], &terminal_slice[idx]) {
                plain_slice[idx].clear();
                idx += 1;
                last_cleared = idx;
            }
            continue;
        }
        // `⚠ N MCP servers need authentication · run /mcp` (single or wrapped).
        if let Some(mcp_end) = proved_mcp_warning_notice_end(plain_slice, terminal_slice, idx, body_end) {
            for line in &mut plain_slice[idx..mcp_end] {
                line.clear();
            }
            idx = mcp_end;
            last_cleared = idx;
            continue;
        }
        // `<N> more notice(s) hidden (ctrl+o to expand)` (single or wrapped).
        if let Some(hidden_end) = proved_hidden_notice_count_end(plain_slice, terminal_slice, idx, body_end) {
            for line in &mut plain_slice[idx..hidden_end] {
                line.clear();
            }
            idx = hidden_end;
            last_cleared = idx;
            continue;
        }
        // Indented notice block immediately above `<N> more notice(s) hidden`
        // or matching a recorded banner notice suffix (single or wrapped).
        if leading_spaces(plain) == 2 && !starts_with_list_or_box(trimmed) {
            let run_end = indented_notice_run_end(plain_slice, terminal_slice, idx, body_end);
            let followed_by_hidden = (run_end..body_end.min(run_end + 2))
                .any(|j| proved_hidden_notice_count_end(plain_slice, terminal_slice, j, body_end).is_some());
            if followed_by_hidden || is_proved_indented_update_notice_span(plain_slice, terminal_slice, idx, run_end) {
                for line in &mut plain_slice[idx..run_end] {
                    line.clear();
                }
                idx = run_end;
                last_cleared = idx;
                continue;
            }
        }
        break;
    }
    last_cleared
}

fn proved_mcp_warning_notice_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> Option<usize> {
    if is_proved_mcp_warning_notice(&plain_slice[idx], &terminal_slice[idx]) {
        return Some(idx + 1);
    }
    if !plain_slice[idx].starts_with("⚠ ")
        || !run_at_byte(&terminal_slice[idx], 0).is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
    {
        return None;
    }
    let limit = body_end.min(idx + 4);
    let mut joined = trim_spaces(&plain_slice[idx]).to_owned();
    let mut end = idx + 1;
    while end < limit {
        let next = &plain_slice[end];
        if leading_spaces(next) != 2 || trim_spaces(next).is_empty() || starts_with_col0_claude_marker(next) {
            break;
        }
        joined.push(' ');
        joined.push_str(trim_spaces(next));
        end += 1;
        if joined.contains("· run /") {
            return Some(end);
        }
    }
    None
}

fn proved_hidden_notice_count_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> Option<usize> {
    if idx >= body_end {
        return None;
    }
    if is_proved_hidden_notice_count_line(&plain_slice[idx], &terminal_slice[idx]) {
        return Some(idx + 1);
    }
    if leading_spaces(&plain_slice[idx]) != 2
        || !all_visible_runs_match(&terminal_slice[idx], 2, plain_slice[idx].len(), |run| {
            is_muted_fg(run.fg, run.attributes)
        })
    {
        return None;
    }
    let limit = body_end.min(idx + 3);
    let mut joined = trim_spaces(&plain_slice[idx]).to_owned();
    let mut end = idx + 1;
    while end < limit {
        let next = &plain_slice[end];
        if leading_spaces(next) != 2
            || trim_spaces(next).is_empty()
            || !all_visible_runs_match(&terminal_slice[end], 2, next.len(), |run| {
                is_muted_fg(run.fg, run.attributes)
            })
        {
            break;
        }
        joined.push(' ');
        joined.push_str(trim_spaces(next));
        end += 1;
        if is_hidden_notice_count_line(&joined) {
            return Some(end);
        }
    }
    None
}

fn indented_notice_run_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> usize {
    let limit = body_end.min(idx + 8);
    let mut end = idx + 1;
    while end < limit {
        let next = &plain_slice[end];
        let trimmed = trim_spaces(next);
        if trimmed.is_empty()
            || leading_spaces(next) != 2
            || starts_with_list_or_box(trimmed)
            || proved_hidden_notice_count_end(plain_slice, terminal_slice, end, body_end).is_some()
        {
            break;
        }
        end += 1;
    }
    end
}

fn is_proved_indented_update_notice_span(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    start: usize,
    end: usize,
) -> bool {
    if start + 1 == end {
        return is_proved_indented_update_notice(&plain_slice[start], &terminal_slice[start]);
    }
    let joined: String = plain_slice[start..end]
        .iter()
        .map(|line| trim_spaces(line))
        .collect::<Vec<_>>()
        .join(" ");
    let lower = joined.to_lowercase();
    if lower.ends_with("switch with /model.") {
        return (start..end).any(|j| {
            let line = &plain_slice[j];
            let term = &terminal_slice[j];
            !term.has_ansi()
                || line
                    .rfind("/model")
                    .and_then(|pos| run_at_byte(term, pos))
                    .is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
        });
    }
    lower.contains("of your weekly limit") || lower.contains("· run /mcp")
}
