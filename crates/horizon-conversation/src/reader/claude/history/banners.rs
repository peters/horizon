//! Claude Code startup/redrawn banner stripping, start-screen notice chrome
//! removal, `/clear` and `/compact` session dividers, and local command echo /
//! orphaned result cleanup.

use crate::reader::common::{
    LocalCommandEcho, classify_local_command_echo, is_banner_line, match_local_command_model_result_prefix,
    parse_status, parse_tool_call, trim_spaces, update_fence,
};
use crate::reader::input::{CellAttributes, TerminalColor, TerminalLine};
use crate::reader::layout::collapsed_tool;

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
    let (banner_notice_end, mut redrawn_banner_starts) =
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
    let fallback_compact_divider_idx =
        strip_compact_echoes(plain_slice, terminal_slice, start, body_end, has_compacted_notice);

    // Record the first non-empty body line before paired echo hiding so that
    // an ANSI-proved result row cut at the very top of the parse window is not
    // misclassified as a mid-body Ink redraw orphan.
    let first_non_empty_before_echo_hide = (start..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty());

    // Hide paired local command echoes + their immediate result rows first
    // using the full recorded Claude ANSI style signature. Paired echoes are
    // ordinary conversation flow and never mark a redraw seam; plain (unstyled)
    // recordings are left untouched.
    hide_proved_claude_local_command_echoes(plain_slice, terminal_slice, start, body_end);

    let orphaned_local_command_results = strip_orphaned_local_command_results(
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
    }
}

fn strip_claude_banners_and_notices(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    body_end: usize,
) -> (Vec<bool>, Vec<usize>) {
    let mut banner_notice_end = vec![false; body_end];
    let mut redrawn_banner_starts = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_prose = false;
    let mut saw_conversation_marker = false;
    let mut idx = 0usize;

    while idx < body_end {
        let plain = &plain_slice[idx];
        let trimmed = trim_spaces(plain);
        let fence_before = in_fence;
        update_fence(&mut in_fence, trimmed);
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
            }
            continue;
        }

        if let Some(notice_end) =
            try_strip_standalone_start_notices(plain_slice, terminal_slice, idx, body_end, saw_conversation_marker)
        {
            if saw_conversation_marker {
                redrawn_banner_starts.push(idx);
            }
            in_prose = false;
            idx = notice_end;
            continue;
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
        if saw_conversation_marker && terminal_slice[idx].has_ansi() {
            redrawn_banner_starts.push(idx);
        }
        in_prose = false;
        idx = clear_contiguous_banner_block(plain_slice, terminal_slice, idx, body_end, !saw_conversation_marker);

        // Clear proved start-screen notice chrome immediately following the
        // banner, before the first conversation marker.
        idx = strip_banner_notices(plain_slice, terminal_slice, idx, body_end);
        let mark = idx.saturating_sub(1);
        if mark < body_end {
            banner_notice_end[mark] = true;
        }
    }

    (banner_notice_end, redrawn_banner_starts)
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
) -> Option<usize> {
    if !is_ansi_proved_start_notice_entry(plain_slice, terminal_slice, idx, body_end) {
        return None;
    }
    let notice_end = scan_banner_notices_end(plain_slice, terminal_slice, idx, body_end);
    if notice_end <= idx {
        return None;
    }
    if saw_conversation_marker
        && !next_non_empty_is_proved_person_prompt(plain_slice, terminal_slice, notice_end, body_end)
    {
        return None;
    }
    for line in &mut plain_slice[idx..notice_end] {
        line.clear();
    }
    Some(notice_end)
}

fn clear_contiguous_banner_block(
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

fn next_non_empty_is_proved_person_prompt(
    plain_slice: &[String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
) -> bool {
    let Some(next_idx) = (start..body_end).find(|&j| !trim_spaces(&plain_slice[j]).is_empty()) else {
        return false;
    };
    is_proved_claude_person_prompt_line(&plain_slice[next_idx], &terminal_slice[next_idx])
}

/// Return `true` when `plain` + `terminal_line` match a recorded Claude Code
/// person input-echo row: column-0 `❯ ` with non-empty text and the prompt
/// echo background band (`bg != DefaultBackground`, recorded as `RGB(55,55,55)`
/// or `Ansi(237)`), with muted or default foreground on `❯`.
fn is_proved_claude_person_prompt_line(plain: &str, terminal_line: &TerminalLine) -> bool {
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(rest) = plain.strip_prefix("❯ ").or_else(|| plain.strip_prefix("❯\u{00A0}")) else {
        return false;
    };
    if trim_spaces(rest).is_empty() {
        return false;
    }
    run_at_byte(terminal_line, 0).is_some_and(|run| {
        run.bg != TerminalColor::DefaultBackground
            && (run.fg == TerminalColor::DefaultForeground || is_muted_fg(run.fg, run.attributes))
    })
}

fn is_proved_claude_local_command_echo(plain: &str, terminal_line: &TerminalLine) -> Option<LocalCommandEcho> {
    if !is_proved_claude_person_prompt_line(plain, terminal_line) {
        return None;
    }
    classify_local_command_echo(plain)
}

fn update_tool_call_state(in_tool_call: &mut bool, plain: &str) {
    if plain.starts_with("❯ ") || plain.starts_with("❯\u{00A0}") || parse_status(plain).is_some() {
        *in_tool_call = false;
        return;
    }
    if let Some(rest) = plain.strip_prefix("● ").or_else(|| plain.strip_prefix("⏺ ")) {
        *in_tool_call = parse_tool_call(rest).is_some();
        return;
    }
    if collapsed_tool(plain).is_some() {
        *in_tool_call = true;
    }
}

/// Hide paired Claude Code local command echoes (`❯ /model`, `❯ /status`, etc.)
/// and their immediate proved result rows.
///
/// Requires the full recorded ANSI style signature on both the command echo row
/// (column-0 `❯` with prompt-echo background band) and the result row directly
/// below, with no tool header between. Plain (unstyled) recordings are left
/// untouched, and paired echoes never mark a redraw seam.
fn hide_proved_claude_local_command_echoes(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
) {
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_tool_call = false;
    let mut row = start;
    while row < body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[row]));
        if in_fence != fence_before || in_fence.is_some() {
            row += 1;
            continue;
        }
        update_tool_call_state(&mut in_tool_call, &plain_slice[row]);
        if in_tool_call {
            row += 1;
            continue;
        }
        let Some(cmd_kind) = is_proved_claude_local_command_echo(&plain_slice[row], &terminal_slice[row]) else {
            row += 1;
            continue;
        };
        let search_start = row + 1;
        let search_end = body_end.min(search_start + 2);
        let answer_row = (search_start..search_end)
            .find(|&i| !trim_spaces(&plain_slice[i]).is_empty())
            .filter(|&i| {
                is_proved_local_command_result(&plain_slice[i], &terminal_slice[i])
                    || is_proved_local_command_dismissed_result(&plain_slice[i], &terminal_slice[i])
            });

        if matches!(cmd_kind, LocalCommandEcho::BareOverlay) && answer_row.is_none() {
            row += 1;
            continue;
        }

        plain_slice[row].clear();
        row = search_start;
        let Some(answer_row) = answer_row else {
            continue;
        };
        plain_slice[answer_row].clear();
        row = answer_row + 1;
    }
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
) -> Option<usize> {
    let mut fallback_idx = None;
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
        idx = scan;
    }
    fallback_idx
}

/// Strip proved unpaired local command result rows (`  ⎿  Kept model as ...`,
/// `  ⎿  Set model to ...`, `  ⎿  Set effort level to ...`) that remain after
/// paired local command echo hiding.
///
/// Rows inside code fences, rows under a tool header (`● ToolName(...)`), and
/// plain (unstyled) rows are never stripped. A stripped row is recorded as a
/// redraw seam only when it appeared *after* earlier non-empty body content in
/// the parse window AND the next non-empty line in the original terminal slice
/// is a proved Claude person prompt row (column-0 `❯` with prompt-echo
/// background band, which neither agent prose nor tool output can produce).
fn strip_orphaned_local_command_results(
    plain_slice: &mut [String],
    terminal_slice: &[TerminalLine],
    start: usize,
    body_end: usize,
    first_non_empty_before_echo_hide: Option<usize>,
) -> Vec<usize> {
    let mut cleared_seams = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_tool_call = false;
    for idx in start..body_end {
        let fence_before = in_fence;
        update_fence(&mut in_fence, trim_spaces(&plain_slice[idx]));
        if in_fence != fence_before || in_fence.is_some() {
            continue;
        }
        update_tool_call_state(&mut in_tool_call, &plain_slice[idx]);
        if in_tool_call || !is_proved_local_command_result(&plain_slice[idx], &terminal_slice[idx]) {
            continue;
        }
        plain_slice[idx].clear();
        let followed_by_person_prompt = ((idx + 1)..body_end)
            .find(|&j| !trim_spaces(&terminal_slice[j].text).is_empty())
            .is_some_and(|j| {
                let raw_plain = terminal_slice[j].text.trim_end_matches([' ', '\t', '\r', '\u{00A0}']);
                is_proved_claude_person_prompt_line(raw_plain, &terminal_slice[j])
            });
        if first_non_empty_before_echo_hide.is_some_and(|first| first < idx) && followed_by_person_prompt {
            cleared_seams.push(idx);
        }
    }
    cleared_seams
}

/// Return `true` when `color` is a non-muted chromatic accent foreground color
/// (recorded on Claude Code local command values as `RGB(177, 185, 249)`).
/// Rejects `DefaultForeground`, muted greys (e.g. `RGB(153, 153, 153)`), and
/// near-achromatic greys/white/black.
fn is_claude_accent_fg(color: TerminalColor) -> bool {
    match color {
        TerminalColor::Rgb(r, g, b) => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            max.saturating_sub(min) >= 20
        }
        TerminalColor::DefaultForeground | TerminalColor::DefaultBackground | TerminalColor::Ansi(_) => false,
    }
}

/// Positively match the full recorded Claude Code style signature for a local
/// command model/effort confirmation row:
/// - `terminal_line.has_ansi()` is true (plain recordings never match)
/// - exact `"  ⎿ \u{00A0}"` prefix (2 leading spaces, `⎿`, space, NBSP)
/// - `⎿` at byte 2 has muted foreground (`RGB(153,153,153)`), default bg, no bold/italic
/// - prefix (`Set model to `, `Kept model as `, `Set effort level to `) has every
///   visible run in `DefaultForeground`, default bg, empty attributes
/// - value immediately after prefix starts with a chromatic non-muted accent
///   foreground (`RGB(177,185,249)`), default bg, empty attributes
/// - all remaining visible runs use either `DefaultForeground` or accent
///   foreground, default bg, and empty attributes.
fn is_proved_local_command_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    const HOOK_PREFIX: &str = "  ⎿ \u{00A0}";
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(body) = plain.strip_prefix(HOOK_PREFIX) else {
        return false;
    };
    let Some(hook_run) = run_at_byte(terminal_line, 2) else {
        return false;
    };
    if !is_muted_fg(hook_run.fg, hook_run.attributes)
        || hook_run.bg != TerminalColor::DefaultBackground
        || hook_run
            .attributes
            .intersects(CellAttributes::BOLD | CellAttributes::ITALIC)
    {
        return false;
    }
    let Some(prefix) = match_local_command_model_result_prefix(body) else {
        return false;
    };
    let prefix_start = HOOK_PREFIX.len();
    let value_start = prefix_start + prefix.len();
    if value_start >= plain.len() {
        return false;
    }
    if !all_visible_runs_match(terminal_line, prefix_start, value_start, |run| {
        run.fg == TerminalColor::DefaultForeground
            && run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
    }) {
        return false;
    }
    let Some(value_run) = run_at_byte(terminal_line, value_start) else {
        return false;
    };
    if !is_claude_accent_fg(value_run.fg)
        || value_run.bg != TerminalColor::DefaultBackground
        || !value_run.attributes.is_empty()
    {
        return false;
    }
    all_visible_runs_match(terminal_line, value_start, plain.len(), |run| {
        run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
            && (run.fg == TerminalColor::DefaultForeground || is_claude_accent_fg(run.fg))
    })
}

/// Positively match the full recorded Claude Code style signature for a
/// `<Name> dialog dismissed` local command result row.
fn is_proved_local_command_dismissed_result(plain: &str, terminal_line: &TerminalLine) -> bool {
    const HOOK_PREFIX: &str = "  ⎿ \u{00A0}";
    if !terminal_line.has_ansi() {
        return false;
    }
    let Some(body) = plain.strip_prefix(HOOK_PREFIX) else {
        return false;
    };
    if !body.to_lowercase().ends_with("dialog dismissed") {
        return false;
    }
    let Some(hook_run) = run_at_byte(terminal_line, 2) else {
        return false;
    };
    if !is_muted_fg(hook_run.fg, hook_run.attributes)
        || hook_run.bg != TerminalColor::DefaultBackground
        || hook_run
            .attributes
            .intersects(CellAttributes::BOLD | CellAttributes::ITALIC)
    {
        return false;
    }
    all_visible_runs_match(terminal_line, HOOK_PREFIX.len(), plain.len(), |run| {
        run.fg == TerminalColor::DefaultForeground
            && run.bg == TerminalColor::DefaultBackground
            && run.attributes.is_empty()
    })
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
