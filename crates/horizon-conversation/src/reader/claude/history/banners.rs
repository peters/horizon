//! Claude Code startup/redrawn banner stripping, start-screen notice chrome
//! removal, and `/clear` and `/compact` session dividers.

use crate::reader::common::{is_banner_line, parse_status, trim_spaces, update_fence};
use crate::reader::input::{TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::notices::{is_proved_compacted_notice_line, strip_banner_notices, strip_compact_echoes};
use super::{is_block_drawing_char, leading_spaces, marker_opens_prose, run_at_byte, starts_with_col0_claude_marker};

/// Label emitted for a `/clear` session boundary divider.
pub(crate) const CONVERSATION_CLEARED_LABEL: &str = "Conversation cleared";
/// Label emitted for a `/compact` session boundary divider.
pub(crate) const CONVERSATION_COMPACTED_LABEL: &str = "Conversation compacted";

/// Result of pre-scanning Claude Code session chrome and `/clear` / `/compact`
/// boundaries over `plain_slice[..body_end]`.
pub(crate) struct ClaudeHistoryPrepass {
    /// If `/clear` followed a redrawn startup banner, the index of that
    /// `❯ /clear` line. Lines before it belong to the cleared session.
    pub clear_divider_idx: Option<usize>,
    /// Line indices of proved `∷ Conversation compacted` notices that appeared
    /// at column 0 with muted/italic cells immediately after a redrawn banner.
    pub compacted_divider_indices: Vec<usize>,
    /// Line indices where a proved redrawn startup banner started mid-body,
    /// closing any prior active block.
    pub redrawn_banner_starts: Vec<usize>,
    /// Line index of a `❯ /compact` command echo whose `⎿ Compacted...`
    /// result should become a divider (only when no `∷ Conversation compacted`
    /// notice already appeared in the window).
    pub fallback_compact_divider_idx: Option<usize>,
    /// Line index where an unclosed code fence opened during banner scanning
    /// (if a fence remained open through `body_end`).
    pub open_fence_start: Option<usize>,
    /// Earliest line index of a stripped banner whose notice tail reached
    /// `body_end` (with only blank lines after it), so a future `/clear` or
    /// `∷ Conversation compacted` line could pair with it.
    pub trailing_banner_start: Option<usize>,
    /// Earliest `❯ /compact` line near `body_end` that could still pair with a
    /// `⎿ Compacted...` line appended after `body_end`.
    pub pending_compact_echo_start: Option<usize>,
}

impl ClaudeHistoryPrepass {
    #[must_use]
    pub(crate) fn is_compacted_divider(&self, idx: usize) -> bool {
        self.compacted_divider_indices.binary_search(&idx).is_ok()
    }

    #[must_use]
    pub(crate) fn is_redrawn_banner_start(&self, idx: usize) -> bool {
        self.redrawn_banner_starts.binary_search(&idx).is_ok()
    }
}

/// Strip Claude Code startup/redrawn banners and their immediately following
/// start-screen notices, locate any `/clear` or `/compact` boundaries paired
/// with a startup banner, and hide proved `/compact` command echoes.
pub(crate) fn preprocess_claude_history(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> ClaudeHistoryPrepass {
    let (banner_notice_end, mut redrawn_banner_starts, open_fence_start, trailing_banner_start) =
        strip_claude_banners_and_notices(plain_slice, terminal_slice, body_end);

    // Locate the latest standalone `❯ /clear` at column 0 immediately preceded
    // by a stripped Claude Code startup banner (only blank lines between them).
    let clear_divider_idx = find_latest_clear_after_banner(plain_slice, terminal_slice, body_end, &banner_notice_end);
    if let Some(clear_idx) = clear_divider_idx {
        for line in &mut plain_slice[..=clear_idx] {
            line.clear();
        }
    }

    let start = clear_divider_idx.map_or(0, |i| i + 1);
    redrawn_banner_starts.retain(|&i| i >= start);

    // Locate proved `∷ Conversation compacted` notices (column 0, muted/italic
    // cells, immediately after a stripped redrawn banner).
    let compacted_divider_indices =
        find_compacted_dividers_after_banner(plain_slice, terminal_slice, start, body_end, &banner_notice_end);
    let has_compacted_notice = !compacted_divider_indices.is_empty();
    let (fallback_compact_divider_idx, pending_compact_echo_start) =
        strip_compact_echoes(plain_slice, terminal_slice, start, body_end, has_compacted_notice);

    ClaudeHistoryPrepass {
        clear_divider_idx,
        compacted_divider_indices,
        redrawn_banner_starts,
        fallback_compact_divider_idx,
        open_fence_start,
        trailing_banner_start,
        pending_compact_echo_start,
    }
}

fn strip_claude_banners_and_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> (Vec<bool>, Vec<usize>, Option<usize>, Option<usize>) {
    let mut banner_notice_end = vec![false; body_end];
    let mut redrawn_banner_starts = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut open_fence_start: Option<usize> = None;
    let mut last_banner_span: Option<(usize, usize)> = None;
    let mut in_prose = false;
    let mut saw_conversation_marker = false;
    let mut idx = 0usize;

    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        let fence_before = in_fence;
        update_fence(&mut in_fence, trimmed);
        if in_fence != fence_before {
            open_fence_start = if in_fence.is_some() { Some(idx) } else { None };
        }
        if in_fence != fence_before || in_fence.is_some() || trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if starts_with_col0_claude_marker(plain) {
            saw_conversation_marker = true;
            in_prose = marker_opens_prose(plain, plain_slice, idx, body_end);
            idx += 1;
            continue;
        }
        if parse_status(plain).is_some() || collapsed_tool(plain).is_some() {
            saw_conversation_marker = true;
            in_prose = false;
            idx += 1;
            continue;
        }

        // Boxed startup banner at column 0 (`╭...╮` or `┌...┐`).
        if !in_prose
            && (plain.starts_with('╭') || plain.starts_with('┌'))
            && let Some(close) = find_claude_banner_box_close(plain_slice, idx, body_end)
        {
            let banner_start = idx;
            if saw_conversation_marker {
                redrawn_banner_starts.push(idx);
            }
            for line in &mut plain_slice[idx..=close] {
                line.clear();
            }
            in_prose = false;
            idx = strip_banner_notices(plain_slice, terminal_slice, close + 1, body_end);
            let mark = idx.saturating_sub(1);
            if mark < body_end {
                banner_notice_end[mark] = true;
                last_banner_span = Some((banner_start, mark));
            }
            continue;
        }

        if !is_proved_claude_banner_header(
            plain,
            &terminal_slice[idx],
            plain_slice.get(idx + 1).map(String::as_str),
            !saw_conversation_marker,
        ) {
            idx += 1;
            continue;
        }

        // Clear the contiguous banner block (including consecutive redrawn
        // banners such as after `/clear`).
        let banner_start = idx;
        if saw_conversation_marker {
            redrawn_banner_starts.push(idx);
        }
        in_prose = false;
        idx = clear_plain_banner_run(plain_slice, terminal_slice, idx, body_end, !saw_conversation_marker);

        // Clear proved start-screen notice chrome immediately following the
        // banner, before the first conversation marker.
        idx = strip_banner_notices(plain_slice, terminal_slice, idx, body_end);
        let mark = idx.saturating_sub(1);
        if mark < body_end {
            banner_notice_end[mark] = true;
            last_banner_span = Some((banner_start, mark));
        }
    }

    let trailing_banner_start = last_banner_span.and_then(|(start_idx, mark)| {
        let only_blanks_after = ((mark + 1)..body_end).all(|j| trim_spaces(&plain_slice[j]).is_empty());
        only_blanks_after.then_some(start_idx)
    });

    (
        banner_notice_end,
        redrawn_banner_starts,
        open_fence_start,
        trailing_banner_start,
    )
}

fn clear_plain_banner_run(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
    is_leading_preamble: bool,
) -> usize {
    plain_slice[idx].clear();
    idx += 1;
    while idx < body_end {
        let next_plain = &plain_slice[idx];
        let next = trim_spaces(next_plain);
        if next.is_empty() || starts_with_col0_claude_marker(next_plain) || leading_spaces(next_plain) > 1 {
            break;
        }
        if is_proved_claude_banner_header(
            next_plain,
            &terminal_slice[idx],
            plain_slice.get(idx + 1).map(String::as_str),
            is_leading_preamble,
        ) || is_banner_line(next)
            || next.to_lowercase().starts_with("tip:")
        {
            plain_slice[idx].clear();
            idx += 1;
        } else {
            break;
        }
    }
    idx
}

fn is_proved_claude_banner_header(
    plain: &str,
    terminal_line: &TerminalLine,
    next_plain: Option<&str>,
    is_leading_preamble: bool,
) -> bool {
    let indent = leading_spaces(plain);
    if indent > 1 || starts_with_col0_claude_marker(plain) {
        return false;
    }
    let trimmed = trim_spaces(plain);
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_lowercase();

    // Modern 3-line block-drawing logo banner (` ▐▛███▛█   Claude Code v...`).
    if trimmed.chars().any(is_block_drawing_char) && lower.contains("claude code") {
        if terminal_line.has_ansi() {
            let styled_logo = plain
                .char_indices()
                .find(|&(_, ch)| is_block_drawing_char(ch))
                .and_then(|(byte_idx, _)| run_at_byte(terminal_line, byte_idx))
                .is_some_and(|run| run.fg != TerminalColor::DefaultForeground);
            if styled_logo {
                return true;
            }
        }
        // Plain-text (non-ANSI) leading banner capture (e.g. c21): require the
        // column-0 second logo row immediately below.
        if is_leading_preamble
            && next_plain.is_some_and(|next| !next.starts_with(' ') && next.chars().any(is_block_drawing_char))
        {
            return true;
        }
        return false;
    }

    // Legacy plain banner headers only at column 0 before any conversation turn,
    // or at column 0 when immediately followed by a column-0 banner line (such
    // as `/help for help, /status for your current setup`).
    if indent == 0
        && (lower.starts_with("welcome to claude")
            || lower.starts_with("✻ welcome to claude")
            || lower.starts_with("claude code v"))
    {
        return is_leading_preamble
            || next_plain.is_some_and(|next| !next.starts_with(' ') && is_banner_line(trim_spaces(next)));
    }
    false
}

fn find_claude_banner_box_close(plain_slice: &[String], open_idx: usize, body_end: usize) -> Option<usize> {
    let limit = body_end.min(open_idx + 12);
    let close =
        ((open_idx + 1)..limit).find(|&j| plain_slice[j].starts_with('╰') || plain_slice[j].starts_with('└'))?;
    let has_header = ((open_idx + 1)..close).any(|j| {
        let inner = plain_slice[j]
            .trim_start_matches(['│', '┃', ' '])
            .trim_end_matches(['│', '┃', ' '])
            .to_lowercase();
        inner.starts_with("welcome to claude")
            || inner.starts_with("✻ welcome to claude")
            || inner.starts_with("claude code v")
            || inner.contains("/help for help")
    });
    has_header.then_some(close)
}

fn find_latest_clear_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
    banner_notice_end: &[bool],
) -> Option<usize> {
    let mut latest = None;
    let mut in_fence: Option<(char, usize)> = None;
    for idx in 0..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before
            || in_fence.is_some()
            || !is_proved_standalone_clear_command(&plain_slice[idx], &terminal_slice[idx])
        {
            continue;
        }
        if immediately_follows_banner(plain_slice, idx, banner_notice_end) {
            latest = Some(idx);
        }
    }
    latest
}

fn find_compacted_dividers_after_banner(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    banner_notice_end: &[bool],
) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    for idx in start..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            continue;
        }
        if is_proved_compacted_notice_line(&plain_slice[idx], &terminal_slice[idx])
            && immediately_follows_banner(plain_slice, idx, banner_notice_end)
        {
            indices.push(idx);
        }
    }
    indices
}

fn immediately_follows_banner(plain_slice: &[String], idx: usize, banner_notice_end: &[bool]) -> bool {
    let mut scan = idx;
    while scan > 0 {
        scan -= 1;
        if banner_notice_end[scan] {
            return true;
        }
        if !trim_spaces(&plain_slice[scan]).is_empty() {
            return false;
        }
    }
    false
}

fn is_proved_standalone_clear_command(line: &str, terminal_line: &TerminalLine) -> bool {
    let Some(rest) = line.strip_prefix("❯ ").or_else(|| line.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest) != "/clear" {
        return false;
    }
    !terminal_line.has_ansi()
        || run_at_byte(terminal_line, 0)
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground || run.bg != TerminalColor::DefaultBackground)
}
