//! Claude Code startup/redrawn banner stripping, start-screen notice chrome
//! removal, `/clear` and `/compact` session dividers, and local command echo /
//! orphaned result cleanup.

use crate::reader::common::{classify_local_command_echo, is_banner_line, parse_status, trim_spaces, update_fence};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

use super::local_commands::{
    hide_proved_claude_local_command_echoes, is_proved_claude_person_prompt_line, strip_orphaned_local_command_results,
};
use super::{
    all_visible_runs_match, is_block_drawing_char, is_muted_fg, leading_spaces, marker_opens_prose, run_at_byte,
    starts_with_col0_claude_marker, starts_with_list_or_box,
};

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
    /// Line indices where a proved redrawn startup banner or redraw notice
    /// cut-in started mid-body, closing any prior active block and marking a
    /// redraw seam.
    pub redrawn_banner_starts: Vec<usize>,
    /// Line indices where a mid-body orphaned local command result row (an
    /// ANSI-proved model/effort confirmation with no paired local command above
    /// it and with prior conversation content in the window) was cleared.
    pub orphaned_local_command_results: Vec<usize>,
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
    /// Earliest proved local command echo line near `body_end` whose result
    /// pairing, wrapped continuation, or `is_inside_claude_agent_turn` boundary
    /// check could still be decided by lines appended after `body_end`.
    pub pending_local_command_start: Option<usize>,
    /// Earliest candidate orphaned local command result row (model/effort or
    /// dismissed/cancelled hook remnant) followed only by blank lines through
    /// `body_end`, so a future proved `❯` prompt could trigger stripping or
    /// redraw-seam marking.
    pub pending_orphan_result_start: Option<usize>,
    /// Earliest mid-body standalone ANSI start-screen notice block followed
    /// only by blank lines through `body_end`, so a future proved `❯` prompt
    /// could trigger stripping and redraw-seam marking.
    pub pending_start_notice_start: Option<usize>,
    /// Whether the first non-empty line of the body slice is a local slash
    /// command echo (meaning a tail splice at this line could miss an active
    /// `in_tool_call` state from before the slice).
    pub starts_with_local_command_echo: bool,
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

    #[must_use]
    pub(crate) fn is_orphaned_local_command_result(&self, idx: usize) -> bool {
        self.orphaned_local_command_results.binary_search(&idx).is_ok()
    }
}

/// Strip Claude Code startup/redrawn banners and their start-screen notices,
/// locate any `/clear` or `/compact` boundaries paired with a startup banner,
/// hide paired local command echoes using the shared command definition, and
/// clear orphaned local command results.
pub(crate) fn preprocess_claude_history(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> ClaudeHistoryPrepass {
    let BannerStripResult {
        banner_notice_end,
        mut redrawn_banner_starts,
        open_fence_start,
        trailing_banner_start,
        pending_start_notice_start,
    } = strip_claude_banners_and_notices(plain_slice, terminal_slice, body_end);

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

    // Record the first non-empty body line before paired echo hiding so that
    // an ANSI-proved result row cut at the very top of the parse window is not
    // misclassified as a mid-body Ink redraw orphan.
    let first_non_empty_before_echo_hide = (start..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
    let starts_with_local_command_echo =
        first_non_empty_before_echo_hide.is_some_and(|j| classify_local_command_echo(&plain_slice[j]).is_some());

    // Hide paired local command echoes + their immediate result rows first
    // using the full recorded Claude ANSI style signature. Paired echoes are
    // ordinary conversation flow and never mark a redraw seam; plain (unstyled)
    // recordings are left untouched.
    let pending_local_command_start =
        hide_proved_claude_local_command_echoes(plain_slice, terminal_slice, start, body_end);

    let (orphaned_local_command_results, pending_orphan_result_start) = strip_orphaned_local_command_results(
        plain_slice,
        terminal_slice,
        start,
        body_end,
        first_non_empty_before_echo_hide,
    );

    ClaudeHistoryPrepass {
        clear_divider_idx,
        compacted_divider_indices,
        redrawn_banner_starts,
        orphaned_local_command_results,
        fallback_compact_divider_idx,
        open_fence_start,
        trailing_banner_start,
        pending_compact_echo_start,
        pending_local_command_start,
        pending_orphan_result_start,
        pending_start_notice_start,
        starts_with_local_command_echo,
    }
}

struct BannerStripResult {
    banner_notice_end: Vec<bool>,
    redrawn_banner_starts: Vec<usize>,
    open_fence_start: Option<usize>,
    trailing_banner_start: Option<usize>,
    pending_start_notice_start: Option<usize>,
}

fn strip_claude_banners_and_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> BannerStripResult {
    let mut banner_notice_end = vec![false; body_end];
    let mut redrawn_banner_starts = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut open_fence_start: Option<usize> = None;
    let mut last_banner_span: Option<(usize, usize)> = None;
    let mut pending_start_notice_start: Option<usize> = None;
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
            if saw_conversation_marker && terminal_slice[idx].has_ansi() {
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

        match try_strip_standalone_start_notices(plain_slice, terminal_slice, idx, body_end, saw_conversation_marker) {
            StandaloneNoticeOutcome::Stripped(notice_end) => {
                if saw_conversation_marker {
                    redrawn_banner_starts.push(idx);
                }
                in_prose = false;
                idx = notice_end;
                continue;
            }
            StandaloneNoticeOutcome::PendingAtTail => {
                pending_start_notice_start = Some(pending_start_notice_start.map_or(idx, |cur| cur.min(idx)));
            }
            StandaloneNoticeOutcome::None => {}
        }

        if !is_proved_claude_banner_header(
            &plain_slice[idx],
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
        if saw_conversation_marker && terminal_slice[idx].has_ansi() {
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

    BannerStripResult {
        banner_notice_end,
        redrawn_banner_starts,
        open_fence_start,
        trailing_banner_start,
        pending_start_notice_start,
    }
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

enum StandaloneNoticeOutcome {
    None,
    PendingAtTail,
    Stripped(usize),
}

/// Strip an ANSI-proved start-screen notice block without a preceding 3-line
/// logo banner (when the logo scrolled off the top of a long session before
/// the first marker, or when an Ink resize/overlay redraw cuts in at the
/// notices right before a column-0 `❯ ` prompt).
fn try_strip_standalone_start_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
    saw_conversation_marker: bool,
) -> StandaloneNoticeOutcome {
    if !is_ansi_proved_start_notice_entry(plain_slice, terminal_slice, idx, body_end) {
        return StandaloneNoticeOutcome::None;
    }
    let notice_end = scan_banner_notices_end(plain_slice, terminal_slice, idx, body_end);
    if notice_end <= idx {
        return StandaloneNoticeOutcome::None;
    }
    if saw_conversation_marker {
        let next_non_empty = (notice_end..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());
        let Some(next_idx) = next_non_empty else {
            return StandaloneNoticeOutcome::PendingAtTail;
        };
        if !is_proved_claude_person_prompt_line(&plain_slice[next_idx], &terminal_slice[next_idx]) {
            return StandaloneNoticeOutcome::None;
        }
    }
    for line in &mut plain_slice[idx..notice_end] {
        line.clear();
    }
    StandaloneNoticeOutcome::Stripped(notice_end)
}

fn is_ansi_proved_start_notice_entry(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    idx: usize,
    body_end: usize,
) -> bool {
    let plain = &plain_slice[idx];
    let terminal_line = &terminal_slice[idx];
    if !terminal_line.has_ansi() {
        return false;
    }
    if is_proved_mcp_warning_notice(plain, terminal_line)
        || is_proved_auto_mode_notice_start(plain, terminal_line)
        || is_proved_hidden_notice_count_line(plain, terminal_line)
    {
        return true;
    }
    let trimmed = trim_spaces(plain);
    if leading_spaces(plain) == 2 && !starts_with_list_or_box(trimmed) {
        let followed_by_hidden = ((idx + 1)..body_end.min(idx + 3)).any(|j| {
            terminal_slice[j].has_ansi() && is_proved_hidden_notice_count_line(&plain_slice[j], &terminal_slice[j])
        });
        if followed_by_hidden || is_proved_indented_update_notice_ansi(plain, terminal_line) {
            return true;
        }
    }
    false
}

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

fn is_proved_indented_update_notice_ansi(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() || leading_spaces(plain) != 2 {
        return false;
    }
    let trimmed = &plain[2..];
    if starts_with_list_or_box(trimmed) {
        return false;
    }
    let lower = trimmed.to_lowercase();
    lower.ends_with("switch with /model.")
        && plain
            .rfind("/model")
            .and_then(|pos| run_at_byte(terminal_line, pos))
            .is_some_and(|run| run.fg != TerminalColor::DefaultForeground)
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

fn scan_banner_notices_end(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    mut idx: usize,
    body_end: usize,
) -> usize {
    let mut last_matched = idx;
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
        if is_proved_auto_mode_notice_start(plain, &terminal_slice[idx]) {
            idx += 1;
            last_matched = idx;
            while idx < body_end && is_proved_auto_mode_notice_cont(&plain_slice[idx], &terminal_slice[idx]) {
                idx += 1;
                last_matched = idx;
            }
            continue;
        }
        if is_proved_mcp_warning_notice(plain, &terminal_slice[idx])
            || is_proved_hidden_notice_count_line(plain, &terminal_slice[idx])
        {
            idx += 1;
            last_matched = idx;
            continue;
        }
        if leading_spaces(plain) == 2 && !starts_with_list_or_box(trimmed) {
            let followed_by_hidden = ((idx + 1)..body_end.min(idx + 3))
                .any(|j| is_proved_hidden_notice_count_line(&plain_slice[j], &terminal_slice[j]));
            if followed_by_hidden || is_proved_indented_update_notice(plain, &terminal_slice[idx]) {
                idx += 1;
                last_matched = idx;
                continue;
            }
        }
        break;
    }
    last_matched
}

fn strip_banner_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
) -> usize {
    let end = scan_banner_notices_end(plain_slice, terminal_slice, start, body_end);
    for line in &mut plain_slice[start..end] {
        line.clear();
    }
    end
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

fn strip_compact_echoes(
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
