//! Claude Code start-screen notice chrome and `/compact` echo helpers.

use crate::reader::common::{trim_spaces, update_fence};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};

use super::{
    all_visible_runs_match, is_muted_fg, leading_spaces, run_at_byte, starts_with_col0_claude_marker,
    starts_with_list_or_box,
};

/// Return `true` when `plain` + `terminal_line` match Claude Code's proved
/// `∷ Conversation compacted` divider line: column 0, muted `∷` glyph, and
/// italic muted body text.
#[must_use]
pub(crate) fn is_proved_compacted_notice_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if !is_muted_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    let body_start = "∷ ".len();
    all_visible_runs_match(terminal_line, body_start, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

/// Return `true` when `plain` + `terminal_line` match the muted indented path
/// continuation line right below a proved `∷ Conversation compacted` divider.
#[must_use]
pub(crate) fn is_proved_compacted_saved_path_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("  Earlier messages are saved in ") {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
}

/// Return `true` when `trimmed` is a `<N> more notice[s] hidden (ctrl+o to expand)` line.
#[must_use]
pub(crate) fn is_hidden_notice_count_line(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let rest = &trimmed[digits..];
    rest == " more notice hidden (ctrl+o to expand)" || rest == " more notices hidden (ctrl+o to expand)"
}

/// Return `true` when `plain` + `terminal_line` match a proved banner-attached
/// notice line (used by both history stripping and `model_info` banner-to-`/clear`
/// adjacency checks).
#[must_use]
pub(crate) fn is_banner_notice_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    if is_proved_hidden_notice_count_line(plain, terminal_line) {
        return true;
    }
    if is_proved_mcp_warning_notice(plain, terminal_line) {
        return true;
    }
    if is_proved_auto_mode_notice_start(plain, terminal_line) {
        return true;
    }
    is_proved_indented_update_notice(plain, terminal_line)
}

fn is_proved_hidden_notice_count_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if !is_hidden_notice_count_line(trimmed) {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_mcp_warning_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("⚠ ") || !plain.contains("· run /") {
        return false;
    }
    run_at_byte(terminal_line, 0).is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
}

fn is_proved_auto_mode_notice_start(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !plain.starts_with("∷ ") || plain.starts_with("∷ Conversation compacted") {
        return false;
    }
    let Some(glyph_run) = run_at_byte(terminal_line, 0) else {
        return false;
    };
    if !is_muted_fg(glyph_run.fg, glyph_run.attributes) {
        return false;
    }
    all_visible_runs_match(terminal_line, "∷ ".len(), plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn is_proved_auto_mode_notice_cont(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 || starts_with_col0_claude_marker(plain) {
        return false;
    }
    all_visible_runs_match(terminal_line, 2, plain.len(), |run| {
        run.attributes.contains(CellAttributes::ITALIC) && is_muted_fg(run.fg, run.attributes)
    })
}

fn is_proved_indented_update_notice(plain: &str, terminal_line: &TerminalLine) -> bool {
    if leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if starts_with_list_or_box(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    if lower.ends_with("switch with /model.") {
        return !terminal_line.has_ansi()
            || plain
                .rfind("/model")
                .and_then(|pos| run_at_byte(terminal_line, pos))
                .is_some_and(|run| run.fg != TerminalColor::DefaultForeground);
    }
    lower.contains("of your weekly limit") || lower.contains("· run /mcp")
}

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
        // `⚠ N MCP servers need authentication · run /mcp`
        if is_proved_mcp_warning_notice(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // `<N> more notice(s) hidden (ctrl+o to expand)`
        if is_proved_hidden_notice_count_line(plain, &terminal_slice[idx]) {
            plain_slice[idx].clear();
            idx += 1;
            last_cleared = idx;
            continue;
        }
        // Indented notice line immediately above `<N> more notice(s) hidden`
        // or matching a recorded banner notice suffix.
        if leading_spaces(plain) == 2 && !starts_with_list_or_box(trimmed) {
            let followed_by_hidden = ((idx + 1)..body_end.min(idx + 3))
                .any(|j| is_proved_hidden_notice_count_line(&plain_slice[j], &terminal_slice[j]));
            if followed_by_hidden || is_proved_indented_update_notice(plain, &terminal_slice[idx]) {
                plain_slice[idx].clear();
                idx += 1;
                last_cleared = idx;
                continue;
            }
        }
        break;
    }
    last_cleared
}

pub(super) fn strip_compact_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    has_compacted_notice: bool,
) -> (Option<usize>, Option<usize>) {
    let mut fallback_idx = None;
    let mut pending_compact_echo_start: Option<usize> = None;
    let mut in_fence: Option<(char, usize)> = None;
    let mut idx = start;
    while idx < body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            idx += 1;
            continue;
        }
        let plain = &plain_slice[idx];
        let is_compact_cmd = plain
            .strip_prefix("❯ ")
            .or_else(|| plain.strip_prefix("❯\u{00A0}"))
            .is_some_and(|rest| trim_spaces(rest) == "/compact")
            && run_at_byte(&terminal_slice[idx], 0).is_some_and(|run| {
                run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground
            });
        if !is_compact_cmd {
            idx += 1;
            continue;
        }
        let next_non_empty = ((idx + 1)..body_end.min(idx + 3)).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(res_idx) = next_non_empty else {
            if idx + 3 > body_end {
                pending_compact_echo_start = Some(pending_compact_echo_start.map_or(idx, |cur| cur.min(idx)));
            }
            idx += 1;
            continue;
        };
        if !is_proved_compact_result_line(&plain_slice[res_idx], &terminal_slice[res_idx]) {
            idx += 1;
            continue;
        }
        plain_slice[idx].clear();
        if !has_compacted_notice {
            fallback_idx = Some(idx);
        }
        let mut scan = res_idx;
        while scan < body_end && is_proved_compact_hook_line(&plain_slice[scan], &terminal_slice[scan]) {
            plain_slice[scan].clear();
            scan += 1;
        }
        if scan >= body_end {
            pending_compact_echo_start = Some(pending_compact_echo_start.map_or(idx, |cur| cur.min(idx)));
        }
        idx = scan;
    }
    (fallback_idx, pending_compact_echo_start)
}

fn is_proved_compact_hook_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    let indent = leading_spaces(plain);
    if indent > 2 {
        return false;
    }
    let rest = &plain[indent..];
    if !rest.starts_with('⎿') {
        return false;
    }
    run_at_byte(terminal_line, indent).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}

fn is_proved_compact_result_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !is_proved_compact_hook_line(plain, terminal_line) {
        return false;
    }
    let Some(pos) = plain.find("Compacted") else {
        return false;
    };
    let before = trim_spaces(&plain[leading_spaces(plain) + '⎿'.len_utf8()..pos]);
    if !before.is_empty() {
        return false;
    }
    run_at_byte(terminal_line, pos).is_some_and(|run| is_muted_fg(run.fg, run.attributes))
}
